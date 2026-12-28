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

const USERNAME_WINDOW: Duration = Duration::from_secs(15 * 60);
const IP_WINDOW: Duration = Duration::from_secs(60);
const IP_LIMIT: usize = 30;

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
