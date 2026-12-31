use std::{
    collections::{HashMap, VecDeque},
    net::{IpAddr, Ipv6Addr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use tokio::sync::Semaphore;
use uuid::Uuid;

const USERNAME_WINDOW: Duration = Duration::from_secs(15 * 60);
const IP_WINDOW: Duration = Duration::from_secs(60);
const IP_LIMIT: usize = 30;

const DIRECT_LOOKUP_WINDOW: Duration = Duration::from_secs(60);
const DIRECT_LOOKUP_LIMIT: usize = 10;
const DIRECT_LOOKUP_ACCOUNTS: usize = 4096;

#[derive(Default)]
pub struct DirectLookupLimiter {
    buckets: Mutex<HashMap<Uuid, VecDeque<Instant>>>,
}

impl DirectLookupLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn check_and_consume(&self, actor: Uuid, tokens: usize) -> Result<(), u64> {
        if tokens == 0 {
            return Ok(());
        }
        if tokens > DIRECT_LOOKUP_LIMIT {
            return Err(DIRECT_LOOKUP_WINDOW.as_millis() as u64);
        }
        let mut buckets = self.buckets.lock().unwrap();
        let now = Instant::now();
        buckets.retain(|_, attempts| {
            attempts
                .back()
                .is_some_and(|last| now.duration_since(*last) < DIRECT_LOOKUP_WINDOW)
        });
        if !buckets.contains_key(&actor) && buckets.len() >= DIRECT_LOOKUP_ACCOUNTS {
            let expires = buckets
                .values()
                .filter_map(|attempts| attempts.back())
                .min()
                .expect("full map")
                .to_owned()
                + DIRECT_LOOKUP_WINDOW;
            return Err(expires
                .saturating_duration_since(now)
                .as_nanos()
                .div_ceil(1_000_000) as u64);
        }
        let attempts = buckets.entry(actor).or_default();
        while attempts
            .front()
            .is_some_and(|instant| now.duration_since(*instant) >= DIRECT_LOOKUP_WINDOW)
        {
            attempts.pop_front();
        }
        let total = attempts.len() + tokens;
        if total > DIRECT_LOOKUP_LIMIT {
            // The excess number of oldest attempts must expire before the whole batch fits.
            let expires = attempts[total - DIRECT_LOOKUP_LIMIT - 1] + DIRECT_LOOKUP_WINDOW;
            let remaining = expires.saturating_duration_since(now);
            return Err(remaining.as_nanos().div_ceil(1_000_000) as u64);
        }
        attempts.extend(std::iter::repeat_n(now, tokens));
        Ok(())
    }
}

/// A token bucket owned by one established connection.
pub struct MarkReadLimiter {
    tokens: f64,
    updated: Instant,
}

impl MarkReadLimiter {
    const RATE: f64 = 20.0;
    const BURST: f64 = 40.0;

    pub fn new() -> Self {
        Self {
            tokens: Self::BURST,
            updated: Instant::now(),
        }
    }

    pub fn check_and_consume(&mut self) -> Result<(), u64> {
        let now = Instant::now();
        self.tokens = (self.tokens + now.duration_since(self.updated).as_secs_f64() * Self::RATE)
            .min(Self::BURST);
        self.updated = now;
        if self.tokens < 1.0 {
            return Err(((1.0 - self.tokens) / Self::RATE * 1000.0).ceil() as u64);
        }
        self.tokens -= 1.0;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HashGateError {
    Busy,
    Join,
}

/// Holds a waiter slot for the duration of a semaphore wait. Dropping the
/// guard (e.g. when the caller cancels the await) releases the slot so the
/// waiter count cannot leak.
struct WaiterGuard {
    waiters: Arc<AtomicUsize>,
}

impl Drop for WaiterGuard {
    fn drop(&mut self) {
        self.waiters.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Clone)]
pub struct HashGate {
    semaphore: Arc<Semaphore>,
    waiters: Arc<AtomicUsize>,
    max_waiters: usize,
}

impl HashGate {
    pub fn new(max_concurrent: usize, max_waiters: usize) -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(max_concurrent.max(1))),
            waiters: Arc::new(AtomicUsize::new(0)),
            max_waiters,
        }
    }

    pub async fn run<F, T>(&self, work: F) -> Result<T, HashGateError>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        let permit = match self.semaphore.clone().try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => {
                let waiting = self.waiters.fetch_add(1, Ordering::SeqCst);
                if waiting >= self.max_waiters {
                    self.waiters.fetch_sub(1, Ordering::SeqCst);
                    return Err(HashGateError::Busy);
                }

                let _guard = WaiterGuard {
                    waiters: Arc::clone(&self.waiters),
                };
                let acquired = tokio::time::timeout(
                    Duration::from_secs(5),
                    self.semaphore.clone().acquire_owned(),
                )
                .await;
                // We are about to account the wait ourselves; disarm the guard
                // so it does not double-decrement. If the await is cancelled
                // first, the guard drops and releases the slot.
                std::mem::forget(_guard);
                self.waiters.fetch_sub(1, Ordering::SeqCst);

                match acquired {
                    Ok(Ok(permit)) => permit,
                    Ok(Err(_)) | Err(_) => return Err(HashGateError::Busy),
                }
            }
        };

        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            work()
        })
        .await
        .map_err(|_| HashGateError::Join)
    }
}

pub struct Throttle {
    limit: usize,
    state: Mutex<ThrottleState>,
}

struct ThrottleState {
    usernames: HashMap<String, UsernameEntry>,
    ips: HashMap<IpAddr, IpEntry>,
}

struct UsernameEntry {
    failures: VecDeque<Instant>,
    last_seen: Instant,
}

struct IpEntry {
    attempts: VecDeque<Instant>,
    last_seen: Instant,
}

impl Throttle {
    pub fn new(capacity: usize) -> Self {
        Self {
            limit: capacity.max(1),
            state: Mutex::new(ThrottleState {
                usernames: HashMap::new(),
                ips: HashMap::new(),
            }),
        }
    }

    pub fn username_delay(&self, username: &str) -> Duration {
        let now = Instant::now();
        let mut state = self.state.lock().unwrap();
        let Some(entry) = state.usernames.get_mut(username) else {
            return Duration::ZERO;
        };

        while entry
            .failures
            .front()
            .is_some_and(|instant| now.duration_since(*instant) >= USERNAME_WINDOW)
        {
            entry.failures.pop_front();
        }

        let failures = entry.failures.len();
        if failures < 5 {
            return Duration::ZERO;
        }

        let exponent = (failures - 5).min(6) as u32;
        let seconds = (1u64 << exponent).min(60);
        Duration::from_secs(seconds)
    }

    pub fn record_username_failure(&self, username: &str) {
        let now = Instant::now();
        let mut state = self.state.lock().unwrap();

        if !state.usernames.contains_key(username)
            && state.usernames.len() >= self.limit
            && let Some(oldest) = state
                .usernames
                .iter()
                .min_by_key(|(_, entry)| entry.last_seen)
                .map(|(key, _)| key.clone())
        {
            state.usernames.remove(&oldest);
        }

        let entry = state
            .usernames
            .entry(username.to_owned())
            .or_insert_with(|| UsernameEntry {
                failures: VecDeque::new(),
                last_seen: now,
            });

        while entry
            .failures
            .front()
            .is_some_and(|instant| now.duration_since(*instant) >= USERNAME_WINDOW)
        {
            entry.failures.pop_front();
        }

        entry.failures.push_back(now);
        entry.last_seen = now;
    }

    pub fn record_username_success(&self, username: &str) {
        self.state.lock().unwrap().usernames.remove(username);
    }

    pub fn check_ip(&self, ip: IpAddr) -> Result<(), u64> {
        let key = ip_key(ip);
        let now = Instant::now();
        let mut state = self.state.lock().unwrap();

        if !state.ips.contains_key(&key)
            && state.ips.len() >= self.limit
            && let Some(oldest) = state
                .ips
                .iter()
                .min_by_key(|(_, entry)| entry.last_seen)
                .map(|(key, _)| *key)
        {
            state.ips.remove(&oldest);
        }

        let entry = state.ips.entry(key).or_insert_with(|| IpEntry {
            attempts: VecDeque::new(),
            last_seen: now,
        });

        while entry
            .attempts
            .front()
            .is_some_and(|instant| now.duration_since(*instant) >= IP_WINDOW)
        {
            entry.attempts.pop_front();
        }

        if entry.attempts.len() >= IP_LIMIT {
            let oldest = *entry.attempts.front().expect("checked length");
            let elapsed = now.duration_since(oldest);
            let retry_after = IP_WINDOW.saturating_sub(elapsed).as_secs().max(1);
            entry.last_seen = now;
            return Err(retry_after);
        }

        entry.attempts.push_back(now);
        entry.last_seen = now;
        Ok(())
    }

    pub fn spawn_sweeper(self: Arc<Self>) {
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(60));
            loop {
                ticker.tick().await;
                self.sweep();
            }
        });
    }

    fn sweep(&self) {
        let now = Instant::now();
        let mut state = self.state.lock().unwrap();
        state
            .usernames
            .retain(|_, entry| now.duration_since(entry.last_seen) < USERNAME_WINDOW);
        state
            .ips
            .retain(|_, entry| now.duration_since(entry.last_seen) < USERNAME_WINDOW);
    }
}

pub(crate) fn ip_key(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(address) => {
            let mut octets = address.octets();
            octets[8..].fill(0);
            IpAddr::V6(Ipv6Addr::from(octets))
        }
        IpAddr::V4(_) => ip,
    }
}

#[cfg(test)]
mod direct_lookup_tests {
    use super::*;

    #[test]
    fn atomic_batch_and_account_isolation() {
        let limiter = DirectLookupLimiter::new();
        let actor = Uuid::now_v7();
        assert_eq!(limiter.check_and_consume(actor, 0), Ok(()));
        assert!(limiter.buckets.lock().unwrap().is_empty());
        assert_eq!(limiter.check_and_consume(actor, 8), Ok(()));
        assert!(limiter.check_and_consume(actor, 3).is_err());
        assert_eq!(limiter.check_and_consume(actor, 2), Ok(()));
        assert!(limiter.check_and_consume(actor, 1).is_err());
        assert_eq!(limiter.check_and_consume(Uuid::now_v7(), 10), Ok(()));
        assert!(limiter.check_and_consume(actor, usize::MAX).is_err());
    }

    #[test]
    fn sliding_window_and_batch_retry() {
        let limiter = DirectLookupLimiter::new();
        let actor = Uuid::now_v7();
        let now = Instant::now();
        limiter.buckets.lock().unwrap().insert(
            actor,
            VecDeque::from([
                now - Duration::from_secs(60),
                now - Duration::from_secs(50),
                now - Duration::from_secs(30),
                now,
            ]),
        );
        let retry = limiter.check_and_consume(actor, 9).unwrap_err();
        assert!((29_000..=30_000).contains(&retry));
        assert_eq!(limiter.check_and_consume(actor, 7), Ok(()));
    }

    #[test]
    fn preserves_active_buckets_at_capacity() {
        let limiter = DirectLookupLimiter::new();
        let oldest = Uuid::now_v7();
        let now = Instant::now();
        {
            let mut buckets = limiter.buckets.lock().unwrap();
            buckets.insert(oldest, VecDeque::from([now - Duration::from_secs(1)]));
            for _ in 1..DIRECT_LOOKUP_ACCOUNTS {
                buckets.insert(Uuid::now_v7(), VecDeque::from([now]));
            }
        }
        assert!(limiter.check_and_consume(Uuid::now_v7(), 1).is_err());
        assert_eq!(limiter.check_and_consume(oldest, 9), Ok(()));
        assert!(limiter.check_and_consume(oldest, 1).is_err());
        let buckets = limiter.buckets.lock().unwrap();
        assert_eq!(buckets.len(), DIRECT_LOOKUP_ACCOUNTS);
        assert_eq!(buckets[&oldest].len(), 10);
    }
}
