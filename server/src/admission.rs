use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, Mutex},
};

#[derive(Clone)]
pub struct Admission {
    counts: Arc<Mutex<Counts>>,
    per_ip: u32,
    total: u32,
}

#[derive(Default)]
struct Counts {
    total: u32,
    pending: HashMap<IpAddr, u32>,
}

impl Admission {
    pub fn new(per_ip: u32, total: u32) -> Self {
        Self {
            counts: Default::default(),
            per_ip,
            total,
        }
    }

    pub fn reserve(&self, ip: IpAddr) -> Option<Permit> {
        let ip = crate::throttle::ip_key(ip);
        let mut counts = self.counts.lock().unwrap();
        if counts.total >= self.total
            || counts.pending.get(&ip).copied().unwrap_or(0) >= self.per_ip
        {
            return None;
        }
        counts.total += 1;
        *counts.pending.entry(ip).or_default() += 1;
        Some(Permit {
            counts: self.counts.clone(),
            pending: Some(ip),
        })
    }
}

pub struct Permit {
    counts: Arc<Mutex<Counts>>,
    pending: Option<IpAddr>,
}

impl Permit {
    pub fn welcome(&mut self) {
        if let Some(ip) = self.pending.take() {
            let mut counts = self.counts.lock().unwrap();
            let count = counts.pending.get_mut(&ip).unwrap();
            *count -= 1;
            if *count == 0 {
                counts.pending.remove(&ip);
            }
        }
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.welcome();
        self.counts.lock().unwrap().total -= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_and_reclamation() {
        let admission = Admission::new(1, 2);
        let ip = "2001:db8::1".parse().unwrap();
        let same = "2001:db8::2".parse().unwrap();
        let other = "2001:db8:0:1::1".parse().unwrap();
        let mut first = admission.reserve(ip).unwrap();
        assert!(admission.reserve(same).is_none());
        first.welcome();
        let second = admission.reserve(same).unwrap();
        assert!(admission.reserve(other).is_none());
        drop(first);
        assert!(admission.reserve(other).is_some());
        drop(second);
        assert!(admission.reserve(ip).is_some());
    }
}
