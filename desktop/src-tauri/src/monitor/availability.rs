use netbridge::{adapters::Adapter, storage};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
    path::PathBuf,
};

const DAY: u64 = 86_400;
const MAX_BYTES: usize = 32 * 1024 * 1024;
pub const FILE: &str = "adapter-stability.json";

#[derive(Serialize, Deserialize)]
struct Span {
    start: u64,
    end: u64,
    up: bool,
    // Set only when consecutive successful samples witnessed a transition.
    edge: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tcp: Option<(u64, String)>,
}
#[derive(Default, Serialize, Deserialize)]
struct Card {
    name: String,
    spans: VecDeque<Span>,
}
#[derive(Default)]
pub struct Archive {
    cards: HashMap<String, Card>,
    // Session-local continuity: never bridge a restart or a failed enumeration.
    live: HashSet<String>,
    last: Option<u64>,
    path: Option<PathBuf>,
    dirty: bool,
    pub warning: Option<String>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    id: String,
    name: String,
    losses: u64,
    observed_secs: u64,
    longest_secs: u64,
    tcp_secs: Option<u64>,
    tcp_target: Option<String>,
}
impl Archive {
    pub fn open(path: PathBuf) -> Self {
        let mut history = Self::default();
        let result = storage::read_limited(&path, MAX_BYTES)
            .and_then(|raw| serde_json::from_slice(&raw).map_err(io::Error::other));
        match result {
            Ok(cards) => history.cards = cards,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                history.warning = Some(format!(
                    "Không đọc được lịch sử độ ổn định, chỉ giữ dữ liệu phiên này: {e}"
                ));
                return history;
            }
        }
        history.path = Some(path);
        history
    }
    pub fn sample(&mut self, time: u64, cards: Option<&[Adapter]>) {
        let Some(cards) = cards else {
            self.live.clear();
            self.last = None;
            return;
        };
        let continuous = self.last.is_some_and(|t| time >= t && time - t <= 10);
        if !continuous {
            self.live.clear();
        }
        self.last = Some(time);
        let online: HashMap<_, _> = cards
            .iter()
            .map(|a| (a.id.as_str(), a.name.as_str()))
            .collect();
        let cutoff = time.saturating_sub(7 * DAY);
        // An adapter seen during this run remains observable when its IPv4 disappears.
        let previous = std::mem::take(&mut self.live);
        self.live = previous.clone();
        self.live.extend(online.keys().map(|id| (*id).to_owned()));
        for id in &self.live {
            let card = self.cards.entry(id.clone()).or_default();
            let name = online.get(id.as_str());
            if let Some(name) = name {
                card.name = (*name).to_owned();
            }
            let up = name.is_some();
            let edge = if let Some(span) = card.spans.back_mut().filter(|_| previous.contains(id)) {
                span.end = time;
                if span.up == up {
                    continue;
                }
                true
            } else {
                false
            };
            card.spans.push_back(Span {
                start: time,
                end: time,
                up,
                edge,
                tcp: None,
            });
        }
        self.cards.retain(|_, card| {
            while card.spans.front().is_some_and(|s| s.end < cutoff) {
                card.spans.pop_front();
            }
            !card.spans.is_empty()
        });
        self.dirty = true;
    }
    pub fn waiting_since(&self, id: &str) -> Option<u64> {
        if !self.live.contains(id) {
            return None;
        }
        self.cards
            .get(id)?
            .spans
            .back()
            .filter(|s| s.up && s.edge && s.tcp.is_none())
            .map(|s| s.start)
    }
    pub fn reached(&mut self, id: &str, returned: u64, at: u64, target: &str) {
        if self.waiting_since(id) != Some(returned) || at < returned {
            return;
        }
        if let Some(span) = self
            .cards
            .get_mut(id)
            .and_then(|card| card.spans.back_mut())
        {
            span.tcp = Some((at, target.to_owned()));
            self.dirty = true;
        }
    }
    pub fn save(&mut self) {
        let Some(path) = self.path.as_ref().filter(|_| self.dirty) else {
            return;
        };
        let result = serde_json::to_vec(&self.cards)
            .map_err(io::Error::other)
            .and_then(|bytes| {
                if bytes.len() > MAX_BYTES {
                    return Err(io::Error::other("Lịch sử vượt giới hạn dung lượng"));
                }
                storage::atomic_write(path, &bytes)
            });
        match result {
            Ok(()) => {
                self.dirty = false;
                self.warning = None
            }
            Err(e) => self.warning = Some(format!("Chưa lưu được báo cáo độ ổn định: {e}")),
        }
    }
    pub fn report(&self, end: u64, days: u64) -> Vec<Summary> {
        let start = end.saturating_sub(days * DAY);
        let mut rows = Vec::new();
        for (id, card) in &self.cards {
            let mut row = Summary {
                id: id.clone(),
                name: card.name.clone(),
                losses: 0,
                observed_secs: 0,
                longest_secs: 0,
                tcp_secs: None,
                tcp_target: None,
            };
            let mut seen = false;
            for span in card
                .spans
                .iter()
                .filter(|s| s.end >= start && s.start <= end)
            {
                seen = true;
                let seconds = span.end.min(end).saturating_sub(span.start.max(start));
                row.observed_secs += seconds;
                if !span.up {
                    row.longest_secs = row.longest_secs.max(seconds);
                    if span.edge && span.start >= start {
                        row.losses += 1;
                    }
                }
                if let Some((at, target)) = &span.tcp {
                    if (start..=end).contains(at) {
                        row.tcp_secs = Some(at.saturating_sub(span.start));
                        row.tcp_target = Some(target.clone());
                    }
                }
            }
            if seen {
                rows.push(row);
            }
        }
        rows.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        rows
    }
}

struct CheckResult {
    id: String,
    source: std::net::Ipv4Addr,
    since: u64,
    at: u64,
    target: String,
    ok: bool,
}
pub(super) struct ReturnChecks {
    tx: std::sync::mpsc::Sender<CheckResult>,
    rx: std::sync::mpsc::Receiver<CheckResult>,
    running: HashSet<String>,
    last: HashMap<String, (u64, u64)>,
}
impl Default for ReturnChecks {
    fn default() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        Self {
            tx,
            rx,
            running: HashSet::new(),
            last: HashMap::new(),
        }
    }
}
impl ReturnChecks {
    pub fn observe(
        &mut self,
        archive: &mut Archive,
        cards: &[Adapter],
        cfg: &netbridge::config::Config,
        armed_usb: bool,
        elapsed: u64,
    ) {
        use netbridge::policy::Route;
        while let Ok(result) = self.rx.try_recv() {
            self.running.remove(&result.id);
            if result.ok
                && cards
                    .iter()
                    .any(|a| a.id == result.id && a.ip == result.source)
            {
                archive.reached(&result.id, result.since, result.at, &result.target);
            }
        }
        self.last
            .retain(|id, _| archive.waiting_since(id).is_some());
        for a in cards {
            if self.running.len() >= 2 {
                break;
            }
            let Some(since) = archive.waiting_since(&a.id) else {
                continue;
            };
            if (armed_usb && a.id == cfg.usb_id) || self.running.contains(&a.id) {
                continue;
            }
            if self
                .last
                .get(&a.id)
                .is_some_and(|&(s, t)| s == since && elapsed.saturating_sub(t) < 90)
            {
                continue;
            }
            // Private configured names are probed only on their configured LAN/USB.
            let route = if a.id == cfg.lan_id {
                Some(Route::Lan)
            } else if a.id == cfg.usb_id {
                Some(Route::Usb)
            } else {
                None
            };
            let (host, port) = cfg
                .check_targets
                .iter()
                .find(|t| Some(cfg.select(&t.host)) == route)
                .map(|t| (t.host.clone(), t.port))
                .unwrap_or_else(|| ("speed.cloudflare.com".into(), 443));
            self.running.insert(a.id.clone());
            self.last.insert(a.id.clone(), (since, elapsed));
            let a = a.clone();
            let tx = self.tx.clone();
            tauri::async_runtime::spawn(async move {
                let result = super::usb_target_probe(&a, &host, port).await;
                let target = format!("{host}:{port}");
                netbridge::network_trace::record(
                    "adapter.return_check",
                    serde_json::json!({"adapter":a.name,"target":target,"ok":result.is_ok(),"detail":match &result{Ok(v)|Err(v)=>v}}),
                );
                let _ = tx.send(CheckResult {
                    id: a.id,
                    source: a.ip,
                    since,
                    at: super::now(),
                    target,
                    ok: result.is_ok(),
                });
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn card() -> Adapter {
        Adapter {
            id: "adapter".into(),
            name: "Ethernet".into(),
            description: String::new(),
            ip: "192.0.2.2".parse().unwrap(),
            index: 1,
            gateway: None,
            dns: vec![],
            if_type: 6,
        }
    }
    #[test]
    fn rolling_report_clips_edges_and_does_not_bridge_restarts_or_sleep() {
        let path = std::env::temp_dir().join(storage::stamp()).join(FILE);
        let mut a = Archive::open(path.clone());
        let t = 8 * DAY;
        let up = [card()];
        for (offset, rows) in [(0, &up[..]), (4, &[][..]), (8, &[]), (11, &up), (16, &up)] {
            a.sample(t + offset, Some(rows));
        }
        a.reached("adapter", t + 11, t + 15, "test:443");
        a.save();
        let mut b = Archive::open(path);
        b.sample(t + 500, Some(&up));
        b.sample(t + 510, Some(&up));
        b.sample(t + 800, Some(&[]));
        let report = b.report(t + DAY + 6, 1);
        let r = &report[0];
        assert_eq!(
            (r.observed_secs, r.losses, r.longest_secs, r.tcp_secs),
            (20, 0, 5, Some(4))
        );
        let r = &b.report(t + DAY + 6, 7)[0];
        assert_eq!((r.losses, r.longest_secs), (1, 7));
        assert!(b.report(t + 8 * DAY, 7).is_empty());
    }
    #[test]
    fn unknown_samples_do_not_count_losses_or_accept_stale_tcp() {
        let mut a = Archive::default();
        let up = [card()];
        a.sample(5, Some(&up));
        a.sample(7, None);
        a.sample(9, Some(&[]));
        a.sample(11, Some(&up));
        a.sample(12, Some(&[]));
        a.sample(14, Some(&up));
        a.reached("adapter", 11, 15, "old");
        assert_eq!(a.waiting_since("adapter"), Some(14));
        assert_eq!(a.report(16, 1)[0].losses, 1);
    }
}
