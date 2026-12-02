use netbridge::network_monitor::Interface;
use serde::Serialize;
use std::collections::HashMap;

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    name: String,
    received: u64,
    sent: u64,
    millis: u64,
    peak_down: f64,
    peak_up: f64,
    #[serde(skip)]
    last_seen: u64,
}

#[derive(Default)]
pub struct Rates {
    pub reports: HashMap<String, Report>,
    previous: HashMap<String, (u64, u64, u64)>,
}
impl Rates {
    pub fn observe(&mut self, ms: u64, rows: &[Interface]) {
        let previous = std::mem::take(&mut self.previous);
        for a in rows {
            let (Ok(rx), Ok(tx)) = (a.received.parse::<u64>(), a.sent.parse::<u64>()) else {
                continue;
            };
            if self.reports.len() >= 128 && !self.reports.contains_key(&a.id) {
                if let Some(id) = self
                    .reports
                    .iter()
                    .min_by_key(|(_, r)| r.last_seen)
                    .map(|(k, _)| k.clone())
                {
                    self.reports.remove(&id);
                }
            }
            let r = self.reports.entry(a.id.clone()).or_default();
            r.name.clone_from(&a.name);
            r.last_seen = ms;
            self.previous.insert(a.id.clone(), (ms, rx, tx));
            let Some(&(old_ms, old_rx, old_tx)) = previous.get(&a.id) else {
                continue;
            };
            let dt = ms.saturating_sub(old_ms);
            let (Some(down), Some(up)) = (rx.checked_sub(old_rx), tx.checked_sub(old_tx)) else {
                continue;
            };
            if !(1..=10000).contains(&dt) {
                continue;
            }
            r.millis += dt;
            r.received = r.received.saturating_add(down);
            r.sent = r.sent.saturating_add(up);
            r.peak_down = r.peak_down.max(down as f64 * 1000.0 / dt as f64);
            r.peak_up = r.peak_up.max(up as f64 * 1000.0 / dt as f64);
        }
    }
}

#[derive(Default)]
pub struct Retry {
    missing: Option<u64>,
    healthy: Option<u64>,
    attempts: usize,
    next: u64,
    authorized: Option<bool>,
}
impl Retry {
    pub fn presence(&mut self, present: bool) -> bool {
        let returned = self.authorized == Some(false) && present;
        if returned {
            self.attempts = 0;
            self.next = 0;
        }
        self.authorized = Some(present);
        returned
    }
    pub fn due(&mut self, seconds: u64, online: bool) -> bool {
        if online {
            self.missing = None;
            if seconds.saturating_sub(*self.healthy.get_or_insert(seconds)) >= 15 {
                self.attempts = 0;
                self.next = 0;
                self.authorized = None;
            }
            return false;
        }
        self.healthy = None;
        seconds.saturating_sub(*self.missing.get_or_insert(seconds)) >= 8
            && seconds >= self.next
            && self.attempts < 3
    }
    pub fn phase(&self, seconds: u64, online: bool) -> &'static str {
        if online {
            if self.attempts > 0 {
                "IPv4 đã trở lại, đang chờ xác nhận ổn định"
            } else {
                "Đang theo dõi IPv4"
            }
        } else if self.attempts >= 3 {
            "Đã hết 3 lần thử, chờ IPv4 hoặc điện thoại đã ghép quay lại"
        } else if self
            .missing
            .is_some_and(|at| seconds.saturating_sub(at) < 8)
        {
            "Mất IPv4, chờ Windows phục hồi trong 8 giây"
        } else if seconds < self.next {
            if self.attempts == 1 {
                "Chờ ít nhất 30 giây trước lần thử 2"
            } else {
                "Chờ ít nhất 90 giây trước lần thử 3"
            }
        } else {
            "Đến hạn kiểm tra tethering"
        }
    }
    pub fn attempt(&mut self, seconds: u64) -> usize {
        self.attempts += 1;
        self.next = seconds + if self.attempts == 1 { 30 } else { 90 };
        self.attempts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn counters(rx: u64, tx: u64) -> Interface {
        Interface {
            id: "usb".into(),
            name: "Samsung".into(),
            received: rx.to_string(),
            sent: tx.to_string(),
        }
    }
    #[test]
    fn only_observed_return_resets_exhausted_budget() {
        let mut retry = Retry::default();
        retry.presence(true);
        retry.due(0, false);
        for sec in [8, 38, 128] {
            assert!(retry.due(sec, false));
            retry.attempt(sec);
        }
        assert!(!retry.presence(true));
        assert!(!retry.due(600, false));
        assert!(!retry.presence(false));
        assert!(retry.presence(true));
        assert!(retry.due(601, false));
        retry.attempt(601);
        assert!(!retry.presence(true));
        assert!(!retry.due(605, false));
    }
    #[test]
    fn throughput_excludes_resets_sleep_and_missing_samples() {
        let mut rates = Rates::default();
        for (ms, rx, tx) in [
            (0, 100, 5),
            (2000, 2100, 205),
            (3000, 5100, 305),
            (5000, 2, 1),
            (30000, 10000, 10000),
        ] {
            rates.observe(ms, &[counters(rx, tx)]);
        }
        rates.observe(32000, &[]);
        rates.observe(34000, &[counters(20000, 50000)]);
        let r = &rates.reports["usb"];
        assert_eq!((r.received, r.sent, r.millis), (5000, 300, 3000));
        assert_eq!(r.peak_down, 3000.0);
    }
    #[test]
    fn recovery_waits_backs_off_and_rearms_only_when_stable() {
        let mut retry = Retry::default();
        assert!(!retry.due(10, false));
        assert!(!retry.due(17, false));
        assert!(retry.due(18, false));
        retry.attempt(18);
        assert!(!retry.due(20, true));
        assert!(!retry.due(23, false));
        assert!(!retry.due(47, false));
        assert!(retry.due(48, false));
        retry.attempt(48);
        assert!(retry.due(138, false));
        retry.attempt(138);
        assert!(!retry.due(500, false));
        retry.due(501, true);
        retry.due(516, true);
        assert!(!retry.due(517, false));
        assert!(retry.due(525, false));
    }
}
