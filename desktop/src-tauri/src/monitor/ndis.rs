use super::{AppState, Event, Journal};
use chrono::DateTime;
use std::{
    collections::VecDeque,
    sync::{Arc, Weak},
    time::Duration,
};

fn parse(xml: &str, guid: &str) -> Result<Vec<Event>, String> {
    let doc = roxmltree::Document::parse(xml.trim_start_matches('\u{feff}'))
        .map_err(|e| e.to_string())?;
    let mut result = Vec::new();
    for node in doc.descendants().filter(|n| n.has_tag_name("Event")) {
        let field = |key: &str| {
            node.descendants()
                .find(|n| n.has_tag_name("Data") && n.attribute("Name") == Some(key))
                .and_then(|n| n.text())
        };
        if !field("IfGuid").is_some_and(|id| id.eq_ignore_ascii_case(guid)) {
            continue;
        }
        let time = node
            .descendants()
            .find(|n| n.has_tag_name("TimeCreated"))
            .and_then(|n| n.attribute("SystemTime"))
            .and_then(|v| DateTime::parse_from_rfc3339(v).ok());
        let record = node
            .descendants()
            .find(|n| n.has_tag_name("EventRecordID"))
            .and_then(|n| n.text())
            .and_then(|v| v.parse::<u64>().ok());
        if let (Some(time), Some(record)) = (time, record) {
            result.push(Event {
                time: time.timestamp().max(0) as u64,
                kind: "NDIS 10400".into(),
                detail: format!(
                    "Windows reset card {} · record #{} · reason {} · count {}",
                    field("AdapterName").unwrap_or("USB"),
                    record,
                    field("ResetReason").unwrap_or("?"),
                    field("ResetCount").unwrap_or("?")
                ),
            });
        }
    }
    Ok(result)
}

async fn read(id: &str) -> Result<Vec<Event>, String> {
    let root = std::env::var_os("SystemRoot").ok_or("Thiếu SystemRoot")?;
    let exe = std::path::PathBuf::from(root).join("System32/wevtutil.exe");
    let output=tokio::time::timeout(Duration::from_secs(6),tokio::process::Command::new(exe)
        .args(["qe","System","/q:*[System[Provider[@Name='Microsoft-Windows-NDIS'] and EventID=10400 and TimeCreated[timediff(@SystemTime) <= 86400000]]]","/rd:true","/c:32","/f:xml","/e:Events","/uni:true"])
        .kill_on_drop(true).creation_flags(0x08000000).output()).await.map_err(|_|"Windows Event Log hết thời gian chờ")?.map_err(|e|e.to_string())?;
    if !output.status.success() {
        return Err(format!("wevtutil {}", output.status));
    }
    let utf16: Vec<_> = output
        .stdout
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    parse(&String::from_utf16(&utf16).map_err(|e| e.to_string())?, id)
}

pub(super) fn start(state: Weak<AppState>, journal: Arc<Journal>) {
    tauri::async_runtime::spawn(async move {
        let mut recent = VecDeque::new();
        loop {
            let Some(app) = state.upgrade() else { break };
            let id = app
                .session
                .lock()
                .ok()
                .map(|s| s.config().usb_id)
                .unwrap_or_default();
            drop(app);
            if !id.is_empty() {
                let result = read(&id).await;
                let mut log = journal.0.lock().unwrap_or_else(|e| e.into_inner());
                match result {
                    Ok(events) => {
                        log.last.remove("Đọc NDIS");
                        for e in events.into_iter().rev() {
                            if recent.contains(&e) {
                                continue;
                            }
                            if !log.entries.contains(&e) {
                                log.add(e.time, &e.kind, e.detail.clone());
                            }
                            if recent.len() >= 64 {
                                recent.pop_front();
                            }
                            recent.push_back(e);
                        }
                    }
                    Err(e) => log.transition("Đọc NDIS", format!("Chưa đọc được log driver: {e}")),
                }
            }
            tokio::time::sleep(Duration::from_secs(90)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reset_time_and_guid_come_from_windows_event() {
        let xml = r#"<Events><Event><System><TimeCreated SystemTime="2026-12-02T02:47:21.8059133Z"/><EventRecordID>123</EventRecordID></System><EventData><Data Name="IfGuid">{ABC}</Data><Data Name="ResetCount">3</Data></EventData></Event></Events>"#;
        assert!(parse(xml, "{other}").unwrap().is_empty());
        let events = parse(xml, "{abc}").unwrap();
        assert_eq!(events[0].time, 1796179641);
        assert!(events[0].detail.contains("record #123"));
    }
}
