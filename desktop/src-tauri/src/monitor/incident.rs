use super::AppState;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, BufRead, BufReader, Read},
    path::Path,
    sync::Arc,
};
use tauri::State;

#[derive(Deserialize)]
struct Record {
    time_ms: u64,
    run: String,
    seq: u64,
    event: String,
    data: Value,
}
#[derive(Serialize)]
pub struct Item {
    time: u64,
    kind: String,
    detail: String,
}
#[derive(Serialize)]
pub struct Review {
    highlights: Vec<Item>,
    #[serde(rename = "highlightsOmitted")]
    highlights_omitted: usize,
    rows: Vec<Item>,
    omitted: usize,
    skipped: usize,
}

fn is_teams(name: &str) -> bool {
    ["ms-teams.exe", "teams.exe", "msteams.exe"]
        .iter()
        .any(|s| s.eq_ignore_ascii_case(name))
}
fn field<'a>(d: &'a Value, key: &str) -> &'a str {
    d[key].as_str().unwrap_or("")
}
type Peer = (String, String);
type Tunnel = (String, u64);

#[derive(Default)]
struct Connections {
    run: String,
    peers: HashMap<Peer, u64>,
    ids: HashMap<u64, Peer>,
    teams: HashSet<Tunnel>,
}
impl Connections {
    fn observe(&mut self, r: &Record) {
        if self.run != r.run {
            self.run.clone_from(&r.run);
            self.peers.clear();
            self.ids.clear();
        }
        let d = &r.data;
        let id = d["id"].as_u64();
        match r.event.as_str() {
            "proxy.accept" => {
                if let (Some(id), Some(peer), Some(port)) =
                    (id, d["peer"].as_str(), d["listener"].as_u64())
                {
                    let key = (peer.to_owned(), format!("127.0.0.1:{port}"));
                    if let Some(old) = self.peers.insert(key.clone(), id) {
                        self.ids.remove(&old);
                    }
                    self.ids.insert(id, key);
                }
            }
            "proxy.close" => {
                if let Some(key) = id.and_then(|id| self.ids.remove(&id)) {
                    self.peers.remove(&key);
                }
            }
            "windows.baseline" | "windows.observed" | "windows.state"
                if field(d, "state") == "ESTABLISHED" && is_teams(field(d, "app")) =>
            {
                let key = (field(d, "local").to_owned(), field(d, "remote").to_owned());
                if let Some(id) = self.peers.get(&key) {
                    self.teams.insert((r.run.clone(), *id));
                }
            }
            _ => {}
        }
    }
}
fn display(r: &Record) -> String {
    let d = &r.data;
    if r.event.starts_with("windows.") {
        return format!(
            "{} · PID {} · {} {} → {} · {} {}",
            field(d, "app"),
            d["pid"],
            field(d, "table"),
            field(d, "local"),
            field(d, "remote"),
            field(d, "previous"),
            field(d, "state")
        );
    }
    if r.event == "monitor.event" {
        return format!("{} · {}", field(d, "kind"), field(d, "detail"));
    }
    let mut parts = vec![];
    for k in [
        "id",
        "host",
        "port",
        "route",
        "stage",
        "result",
        "side",
        "operation",
        "error",
        "detail",
        "attempt",
        "origin",
        "job",
        "ok",
        "peer",
        "local",
        "remote",
        "sent",
        "received",
        "elapsedMs",
        "missed",
    ] {
        if let Some(v) = d.get(k).filter(|v| !v.is_null()) {
            let value = v
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| v.to_string());
            if !value.is_empty() {
                parts.push(format!("{k}={value}"));
            }
        }
    }
    parts.join(" · ")
}
fn highlight(r: &Record) -> Option<(&str, String)> {
    let d = &r.data;
    match r.event.as_str() {
        "incident.mark" => Some(("Đánh dấu mất kết nối", "Người dùng ghi nhận sự cố".into())),
        "monitor.event"
            if matches!(
                field(d, "kind"),
                "NDIS 10400"
                    | "USB / IPv4"
                    | "Xác minh đường USB"
                    | "Trạng thái tự nối lại"
                    | "Proxy Windows"
                    | "ADB / USB"
            ) =>
        {
            Some((field(d, "kind"), field(d, "detail").into()))
        }
        "usb.retry" => Some(("Thử nối lại", format!("Lần {}", d["attempt"]))),
        "usb.retry_result" => Some(("Kết quả nối lại", field(d, "detail").into())),
        "routing.stop_requested" => Some(("Yêu cầu dừng phân luồng", field(d, "origin").into())),
        "trace.gap" => Some(("Thiếu dữ liệu trace", format!("{} sự kiện", d["missed"]))),
        _ => None,
    }
}
fn read_review(dir: &Path, center: u64, teams_only: bool) -> io::Result<Review> {
    let start = center.saturating_sub(300_000);
    let end = center.saturating_add(300_000);
    let mut skipped = 0;
    let mut connections = Connections::default();
    let mut candidates = Vec::new();
    let mut highlights = Vec::new();
    let mut last_seq = HashMap::<String, u64>::new();
    for file in [
        "previous-3.jsonl",
        "previous-2.jsonl",
        "previous-1.jsonl",
        "current.jsonl",
    ] {
        let f = match File::open(dir.join(file)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            other => other?,
        };
        let size = f.metadata()?.len().min(8 * 1024 * 1024);
        let reader = BufReader::new(f.take(size));
        for line in reader.lines() {
            let line = line?;
            let Ok(r) = serde_json::from_str::<Record>(&line) else {
                skipped += 1;
                continue;
            };
            let seq = last_seq.entry(r.run.clone()).or_default();
            if r.seq <= *seq {
                continue;
            }
            *seq = r.seq;
            connections.observe(&r);
            let t = if r.event == "monitor.event" {
                r.data["time"]
                    .as_u64()
                    .filter(|&second| second != r.time_ms / 1000)
                    .map(|s| s.saturating_mul(1000))
                    .unwrap_or(r.time_ms)
            } else {
                r.time_ms
            };
            if !(start..=end).contains(&t) {
                continue;
            }
            if let Some((kind, detail)) = highlight(&r) {
                highlights.push((
                    r.event != "incident.mark",
                    Item {
                        time: t,
                        kind: kind.into(),
                        detail,
                    },
                ));
                continue;
            }
            let related = if r.event.starts_with("proxy.") {
                r.data["id"].as_u64().map(|id| (r.run.clone(), id))
            } else {
                None
            };
            if teams_only && related.is_none() {
                let context = r.event.starts_with("usb.")
                    || r.event.starts_with("routing.")
                    || r.event == "trace.gap"
                    || (r.event == "monitor.event"
                        && !matches!(field(&r.data, "kind"), "DNS" | "TCP" | "tunnel" | "adapter"));
                if !(context || r.event.starts_with("windows.") && is_teams(field(&r.data, "app")))
                {
                    continue;
                }
            }
            candidates.push((
                related,
                Item {
                    time: t,
                    kind: r.event.clone(),
                    detail: display(&r),
                },
            ));
        }
    }
    let mut rows: Vec<_> = candidates
        .into_iter()
        .filter(|(id, _)| {
            !teams_only || id.as_ref().is_none_or(|id| connections.teams.contains(id))
        })
        .map(|(_, r)| r)
        .collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r.time));
    let omitted = rows.len().saturating_sub(300);
    rows.truncate(300);
    highlights.sort_by_key(|(other, item)| (*other, item.time.abs_diff(center)));
    let highlights_omitted = highlights.len().saturating_sub(120);
    highlights.truncate(120);
    let mut highlights: Vec<_> = highlights.into_iter().map(|(_, i)| i).collect();
    highlights.sort_by_key(|i| i.time);
    Ok(Review {
        highlights,
        highlights_omitted,
        rows,
        omitted,
        skipped,
    })
}
#[tauri::command]
pub async fn mark_incident(state: State<'_, Arc<AppState>>, time: u64) -> Result<(), String> {
    state
        .session
        .lock()
        .map_err(|_| "Session lock")?
        .ensure_live()?;
    tauri::async_runtime::spawn_blocking(move || netbridge::network_trace::mark_incident(time))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}
#[tauri::command]
pub async fn incident_review(
    state: State<'_, Arc<AppState>>,
    center: u64,
    teams_only: bool,
) -> Result<Review, String> {
    state
        .session
        .lock()
        .map_err(|_| "Session lock")?
        .ensure_live()?;
    tauri::async_runtime::spawn_blocking(move || {
        read_review(
            &netbridge::config::data_dir().join("trace"),
            center,
            teams_only,
        )
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn highlights_survive_a_busy_socket_window() {
        let dir = std::env::temp_dir().join(netbridge::storage::stamp());
        std::fs::create_dir(&dir).unwrap();
        let mut lines = String::new();
        let mut line = |seq: u64, kind: &str, data: Value| {
            lines.push_str(&serde_json::json!({"run":"one","seq":seq,"time_ms":1000000+seq,"event":kind,"data":data}).to_string());
            lines.push('\n');
        };
        line(1, "incident.mark", serde_json::json!({}));
        line(
            2,
            "monitor.event",
            serde_json::json!({"kind":"NDIS 10400","time":980,"detail":"reset"}),
        );
        for seq in 3..503 {
            line(
                seq,
                "windows.observed",
                serde_json::json!({"app":"other","state":"TIME_WAIT"}),
            );
        }
        std::fs::write(dir.join("current.jsonl"), lines).unwrap();
        let all = read_review(&dir, 1000001, false).unwrap();
        assert_eq!((all.rows.len(), all.omitted), (300, 200));
        assert_eq!(
            all.highlights
                .iter()
                .map(|i| i.kind.as_str())
                .collect::<Vec<_>>(),
            ["NDIS 10400", "Đánh dấu mất kết nối"]
        );
        let teams = read_review(&dir, 1000001, true).unwrap();
        assert!(teams.rows.is_empty());
        assert_eq!(teams.highlights.len(), 2);
    }
    #[test]
    fn replays_rotated_teams_tunnel_but_excludes_reused_port_and_other_runs() {
        let dir = std::env::temp_dir().join(netbridge::storage::stamp());
        std::fs::create_dir(&dir).unwrap();
        let rec = |seq, run, event, data| {
            serde_json::json!({"seq":seq,"run":run,"time_ms":900000,"event":event,"data":data})
                .to_string()
                + "\n"
        };
        let accept = |id| serde_json::json!({"id":id,"peer":"127.0.0.1:12000","listener":17890});
        let established = serde_json::json!({"app":"ms-teams.exe","state":"ESTABLISHED","local":"127.0.0.1:12000","remote":"127.0.0.1:17890"});
        std::fs::write(
            dir.join("previous-1.jsonl"),
            rec(1, "a", "proxy.accept", accept(19)) + &rec(2, "a", "windows.observed", established),
        )
        .unwrap();
        std::fs::write(
            dir.join("current.jsonl"),
            rec(3, "a", "proxy.close", serde_json::json!({"id":19}))
                + &rec(4, "a", "proxy.accept", accept(20))
                + &rec(1, "b", "proxy.accept", accept(19))
                + "partial",
        )
        .unwrap();
        let result = read_review(&dir, 900000, true).unwrap();
        assert_eq!((result.rows.len(), result.skipped), (3, 1));
        assert_eq!(read_review(&dir, 1, true).unwrap().rows.len(), 0);
    }
}
