use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use axum::body::Bytes;
use tokio::time::Instant;
use uuid::Uuid;

pub(super) const QUEUE_MAX_EVENTS: usize = 1024;
pub(super) const QUEUE_MAX_BYTES: usize = 4 * 1024 * 1024;
const OVERFLOW_WINDOW: Duration = Duration::from_secs(60);
const RESNAPSHOT_INTERVAL: Duration = Duration::from_secs(10);
const REQUESTS_PER_SEC: f64 = 10.0;
const BURST: f64 = 30.0;

#[derive(PartialEq, Eq)]
pub(super) enum SessionState {
    Snapshotting,
    Live,
}

pub(super) struct OutboundItem {
    pub xid: u64,
    pub routing: super::snapshot::Audience,
    pub encoded: Bytes,
}

pub(super) struct Overflow;

pub(super) struct Backpressure {
    state: SessionState,
    queue: VecDeque<OutboundItem>,
    encoded_bytes: usize,
    overflow_strikes: u8,
    strike_window: Option<Instant>,
    last_resnapshot: Option<Instant>,
}

impl Backpressure {
    pub fn new() -> Self {
        Self {
            state: SessionState::Snapshotting,
            queue: VecDeque::new(),
            encoded_bytes: 0,
            overflow_strikes: 0,
            strike_window: None,
            last_resnapshot: None,
        }
    }

    pub fn push(&mut self, item: OutboundItem) -> Result<(), Overflow> {
        if self.queue.len() >= QUEUE_MAX_EVENTS
            || self.encoded_bytes + item.encoded.len() > QUEUE_MAX_BYTES
        {
            return Err(Overflow);
        }
        self.encoded_bytes += item.encoded.len();
        self.queue.push_back(item);
        Ok(())
    }

    pub fn pop(&mut self) -> Option<OutboundItem> {
        let item = self.queue.pop_front()?;
        self.encoded_bytes -= item.encoded.len();
        Some(item)
    }

    pub fn has_live_events(&self) -> bool {
        self.state == SessionState::Live && !self.queue.is_empty()
    }

    pub fn snapshotting(&self) -> bool {
        self.state == SessionState::Snapshotting
    }

    pub fn enter_snapshot(&mut self) {
        self.queue.clear();
        self.encoded_bytes = 0;
        self.state = SessionState::Snapshotting;
    }

    pub fn finish_snapshot(&mut self) {
        self.state = SessionState::Live;
    }

    pub fn on_overflow(&mut self) {
        self.reset_strike_window();
        self.strike_window = Some(Instant::now());
        self.overflow_strikes = self.overflow_strikes.saturating_add(1);
        self.enter_snapshot();
    }

    pub fn should_close_slow_consumer(&self) -> bool {
        self.overflow_strikes >= 2
    }

    pub fn record_resnapshot_started(&mut self) -> Result<(), u64> {
        if let Some(last) = self.last_resnapshot {
            let remaining = RESNAPSHOT_INTERVAL.saturating_sub(last.elapsed());
            if !remaining.is_zero() {
                return Err(remaining.as_nanos().div_ceil(1_000_000) as u64);
            }
        }
        self.last_resnapshot = Some(Instant::now());
        self.enter_snapshot();
        Ok(())
    }

    fn reset_strike_window(&mut self) {
        if self
            .strike_window
            .is_some_and(|start| start.elapsed() >= OVERFLOW_WINDOW)
        {
            self.overflow_strikes = 0;
            self.strike_window = None;
        }
    }
}

struct Bucket {
    tokens: f64,
    updated: Instant,
}

#[derive(Default)]
pub(super) struct RequestLimiter {
    accounts: HashMap<Uuid, Bucket>,
}

impl RequestLimiter {
    pub fn allow(&mut self, account: Uuid) -> bool {
        let now = Instant::now();
        // An idle bucket would have replenished completely.
        self.accounts.retain(|_, bucket| {
            now.duration_since(bucket.updated).as_secs_f64() < BURST / REQUESTS_PER_SEC
        });
        let bucket = self.accounts.entry(account).or_insert(Bucket {
            tokens: BURST,
            updated: now,
        });
        bucket.tokens = (bucket.tokens
            + now.duration_since(bucket.updated).as_secs_f64() * REQUESTS_PER_SEC)
            .min(BURST);
        bucket.updated = now;
        if bucket.tokens < 1.0 {
            return false;
        }
        bucket.tokens -= 1.0;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(bytes: usize) -> OutboundItem {
        OutboundItem {
            xid: 1,
            routing: crate::chat::snapshot::Audience::Missing,
            encoded: vec![0; bytes].into(),
        }
    }

    #[test]
    fn queue_count_and_byte_boundaries() {
        let mut coordinator = Backpressure::new();
        for _ in 0..QUEUE_MAX_EVENTS {
            assert!(coordinator.push(item(1)).is_ok());
        }
        assert!(coordinator.push(item(1)).is_err());
        assert!(!coordinator.has_live_events());
        coordinator.finish_snapshot();
        assert!(coordinator.has_live_events());
        assert!(coordinator.pop().is_some());
        assert!(coordinator.push(item(1)).is_ok());

        coordinator.enter_snapshot();
        assert!(coordinator.push(item(QUEUE_MAX_BYTES)).is_ok());
        assert!(coordinator.push(item(1)).is_err());
        assert!(coordinator.pop().is_some());
        assert!(coordinator.push(item(QUEUE_MAX_BYTES + 1)).is_err());
        assert!(coordinator.push(item(QUEUE_MAX_BYTES)).is_ok());
        coordinator.on_overflow();
        assert!(coordinator.pop().is_none());
        assert!(coordinator.push(item(QUEUE_MAX_BYTES)).is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn overflow_quiet_window_and_server_resync() {
        let mut coordinator = Backpressure::new();
        coordinator.on_overflow();
        assert!(!coordinator.should_close_slow_consumer());
        coordinator.enter_snapshot();
        assert!(!coordinator.should_close_slow_consumer());
        tokio::time::advance(Duration::from_secs(59)).await;
        coordinator.on_overflow();
        assert!(coordinator.should_close_slow_consumer());

        tokio::time::advance(OVERFLOW_WINDOW).await;
        coordinator.on_overflow();
        assert!(!coordinator.should_close_slow_consumer());
    }

    #[tokio::test(start_paused = true)]
    async fn resnapshot_coalescing_and_rate() {
        let mut coordinator = Backpressure::new();
        assert_eq!(coordinator.record_resnapshot_started(), Ok(()));
        assert_eq!(coordinator.record_resnapshot_started(), Err(10000));
        coordinator.finish_snapshot();
        tokio::time::advance(Duration::from_millis(9999)).await;
        assert_eq!(coordinator.record_resnapshot_started(), Err(1));
        tokio::time::advance(Duration::from_millis(1)).await;
        assert_eq!(coordinator.record_resnapshot_started(), Ok(()));
    }

    #[tokio::test(start_paused = true)]
    async fn account_rate_refills_and_is_independent() {
        let mut limiter = RequestLimiter::default();
        let account = Uuid::now_v7();
        for _ in 0..30 {
            assert!(limiter.allow(account));
        }
        assert!(!limiter.allow(account));
        assert!(limiter.allow(Uuid::now_v7()));
        tokio::time::advance(Duration::from_millis(100)).await;
        assert!(limiter.allow(account));
        assert!(!limiter.allow(account));
        tokio::time::advance(Duration::from_secs(3)).await;
        for _ in 0..30 {
            assert!(limiter.allow(account));
        }
        assert!(!limiter.allow(account));
    }
}
