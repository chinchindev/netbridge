use crate::{
    service::AppState,
    stability::{Rates, Report, Retry},
};
mod availability;
pub mod incident;
mod ndis;
mod socket_history;
use netbridge::{
    adapters::{self, Adapter},
    config::Config,
    network_monitor::{self, Endpoint},
    traffic::Connection,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    net::{Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::State;

#[derive(Clone, Deserialize, Serialize, PartialEq)]
pub struct Event {
    time: u64,
    kind: String,
    detail: String,
}
#[derive(Default)]
struct Log {
    entries: VecDeque<Event>,
    last: HashMap<String, String>,
    seen: HashSet<u64>,
    revision: u64,
    rates: Rates,
    disk_warning: Option<String>,
}
#[derive(Default)]
pub struct Journal(Mutex<Log>, Mutex<availability::Archive>);
impl Journal {
    pub fn save_availability(&self) {
        self.1.lock().unwrap_or_else(|e| e.into_inner()).save();
    }
}
#[derive(Serialize)]
pub struct StabilityReport {
    rows: Vec<availability::Summary>,
    warning: Option<String>,
}
#[tauri::command]
pub fn stability_report(
    journal: State<'_, Arc<Journal>>,
    days: u64,
) -> Result<StabilityReport, String> {
    if !matches!(days, 1 | 7) {
        return Err("Chọn 24 giờ hoặc 7 ngày".into());
    }
    let archive = journal.1.lock().map_err(|_| "History lock")?;
    Ok(StabilityReport {
        rows: archive.report(now(), days),
        warning: archive.warning.clone(),
    })
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
impl Log {
    fn add(&mut self, time: u64, kind: &str, detail: String) {
        netbridge::network_trace::record(
            "monitor.event",
            serde_json::json!({"time":time,"kind":kind,"detail":detail}),
        );
        self.revision = self.revision.wrapping_add(1);
        let position = self.entries.partition_point(|e| e.time <= time);
        self.entries.insert(
            position,
            Event {
                time,
                kind: kind.into(),
                detail: detail.chars().take(512).collect(),
            },
        );
        if self.entries.len() > 200 {
            self.entries.pop_front();
        }
    }
    fn transition(&mut self, kind: &str, value: String) {
        if self.last.get(kind) == Some(&value) {
            return;
        }
        self.last.insert(kind.into(), value.clone());
        self.add(now(), kind, value);
    }
    fn observe(&mut self, proxy: String, usb: String, rows: &[Connection]) {
        self.transition("Proxy Windows", proxy);
        self.transition("USB / IPv4", usb);
        let mut current = HashSet::new();
        for row in rows.iter().rev().filter(|r| {
            matches!(r.stage.as_str(), "DNS" | "TCP" | "adapter" | "tunnel")
                && r.result != "closed"
                && !r.result.is_empty()
                && r.result != "session stopped"
        }) {
            current.insert(row.id);
            if !self.seen.contains(&row.id) {
                self.add(
                    row.started.saturating_add((row.elapsed_ms / 1000) as u64),
                    &row.stage,
                    format!(
                        "#{} · {}:{} · {} · nguồn {} · {} ms · {}",
                        row.id,
                        row.host,
                        row.port,
                        row.route.map_or("?", |r| match r {
                            netbridge::policy::Route::Usb => "USB",
                            netbridge::policy::Route::Lan => "LAN",
                            netbridge::policy::Route::System => "Windows",
                        }),
                        if row.source.is_empty() {
                            "?"
                        } else {
                            &row.source
                        },
                        row.elapsed_ms,
                        row.result
                    ),
                );
            }
        }
        self.seen = current;
    }
}
type Target = Arc<(String, String)>;

#[tauri::command]
pub fn open_trace_folder(state: State<'_, Arc<AppState>>) -> Result<(), String> {
    state
        .session
        .lock()
        .map_err(|_| "Session lock")?
        .ensure_live()?;
    let path = netbridge::config::data_dir().join("trace");
    if !path.is_dir() {
        return Err("Thư mục trace chưa sẵn sàng.".into());
    }
    let root = std::env::var_os("SystemRoot").ok_or("Thiếu SystemRoot")?;
    std::process::Command::new(std::path::PathBuf::from(root).join("explorer.exe"))
        .arg(path)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub async fn set_usb_reconnect(
    state: State<'_, Arc<AppState>>,
    enabled: bool,
) -> Result<bool, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut s = state.session.lock().map_err(|_| "Session lock")?;
        if !enabled {
            netbridge::network_trace::record(
                "usb.reconnect_setting",
                serde_json::json!({"enabled":false,"origin":"user"}),
            );
            s.reconnect = None;
            return Ok(false);
        }
        s.ensure_ready()?;
        if !matches!(s.view().kind.as_str(), "active" | "degraded") {
            return Err("Bật phân luồng trước khi bật tự nối lại.".into());
        }
        let cfg = s.config();
        let ids = netbridge::usb_identity::read();
        let owner = ids
            .serial(&cfg.usb_id)
            .ok_or("Chưa xác định được điện thoại của card USB trong profile.")?;
        let serial = netbridge::devices::list(&cfg.adb_path)
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|p| p.usb && p.state == "device" && p.serial.eq_ignore_ascii_case(owner))
            .ok_or("Điện thoại của card chưa sẵn sàng qua ADB.")?
            .serial;
        if !adapters::enumerate()
            .map_err(|e| e.to_string())?
            .iter()
            .any(|a| a.id == cfg.usb_id && a.is_usb_network())
        {
            return Err("Cần card USB đang có IPv4 để bật tự nối lại.".into());
        }
        netbridge::network_trace::record(
            "usb.reconnect_setting",
            serde_json::json!({"enabled":true,"origin":"user","adapter":cfg.usb_id}),
        );
        s.reconnect = Some(Arc::new((cfg.usb_id, serial)));
        Ok(true)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn recover(
    app: &AppState,
    target: &Target,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<String, String> {
    let validate = |s: &crate::service::Session| {
        if cancel.load(std::sync::atomic::Ordering::SeqCst)
            || !s.reconnect.as_ref().is_some_and(|t| Arc::ptr_eq(t, target))
            || s.config().usb_id != target.0
            || !matches!(s.view().kind.as_str(), "active" | "degraded")
        {
            return Err("Phiên hoặc card đã thay đổi. Đã dừng lần thử.".to_owned());
        }
        Ok(())
    };
    let adb = {
        let s = app.session.lock().map_err(|_| "Session lock")?;
        validate(&s)?;
        s.config().adb_path
    };
    let online = || {
        adapters::enumerate()
            .map(|v| v.iter().any(|a| a.id == target.0))
            .map_err(|e| e.to_string())
    };
    if online()? {
        return Ok("IPv4 đã trở lại.".into());
    }
    if netbridge::devices::usb_state(&adb, &target.1)
        .map_err(|_| "Chưa đọc được tethering qua ADB của điện thoại đã ghép.")?
        .enabled
    {
        return Ok("Tethering đang bật. Đang chờ Windows cấp lại IPv4.".into());
    }
    let s = app.session.lock().map_err(|_| "Session lock")?;
    validate(&s)?;
    if online()? {
        return Ok("IPv4 đã trở lại.".into());
    }
    netbridge::network_trace::record(
        "usb.tether_request",
        serde_json::json!({"origin":"recovery","enable":true,"adapter":target.0}),
    );
    netbridge::devices::set_tether(&adb, &target.1, true)
        .map_err(|_| "Điện thoại chưa xác nhận bật lại tethering.".to_owned())
}

fn read_history(path: &std::path::Path) -> std::io::Result<VecDeque<Event>> {
    use std::io::{Error, ErrorKind};
    let bytes = match netbridge::storage::read_limited(path, 1024 * 1024) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(VecDeque::new()),
        other => other?,
    };
    let mut events: Vec<Event> = serde_json::from_slice(&bytes).map_err(Error::other)?;
    events.sort_by_key(|e| e.time);
    Ok(events
        .into_iter()
        .rev()
        .take(200)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect())
}

pub fn start_history(state: Arc<AppState>, journal: Arc<Journal>) {
    if state.session.lock().map_or(true, |s| s.preview) {
        return;
    }
    let directory = netbridge::config::data_dir();
    *journal.1.lock().unwrap_or_else(|e| e.into_inner()) =
        availability::Archive::open(directory.join(availability::FILE));
    let trace_start = netbridge::network_trace::start(directory.join("trace"));
    let path = directory.join("network-history.json");
    let writable = {
        let mut log = journal.0.lock().unwrap_or_else(|e| e.into_inner());
        let writable = match read_history(&path) {
            Ok(entries) => {
                log.entries = entries;
                true
            }
            Err(e) => {
                log.disk_warning = Some(format!(
                    "Chưa đọc được network-history.json. Nhật ký mới chỉ giữ trong phiên: {e}"
                ));
                false
            }
        };
        log.add(
            now(),
            "NetBridge",
            format!("Mở phiên {}", env!("CARGO_PKG_VERSION")),
        );
        let trace_detail = match trace_start {
            Ok(()) => r"Trace chi tiết: %LOCALAPPDATA%\NetBridge\trace\current.jsonl".to_owned(),
            Err(error) => format!("Không khởi động được trace: {error}"),
        };
        log.add(now(), "NetBridge", trace_detail);
        writable
    };
    ndis::start(Arc::downgrade(&state), journal.clone());
    let state = Arc::downgrade(&state);
    std::thread::spawn(move || {
        let start = Instant::now();
        let mut last_write = None;
        let mut written = 0;
        let mut write_interval = Duration::from_secs(5);
        let mut target: Option<Target> = None;
        let mut retry = Retry::default();
        let mut lost: Option<(String, Instant)> = None;
        let mut last_rejected = 0;
        let mut tables: HashMap<&'static str, socket_history::Table> = HashMap::new();
        let mut table_error = None;
        let (verified_tx, verified_rx) =
            std::sync::mpsc::channel::<(u64, Option<u64>, bool, u64, String)>();
        let (presence_tx, presence_rx) = std::sync::mpsc::channel::<(u64, Option<bool>)>();
        let mut presence_ticket = 0u64;
        let mut seeing_phone = false;
        let mut presence_due = None;
        let mut authorized = None;
        let mut last_save = None;
        let mut return_checks = availability::ReturnChecks::default();
        let mut verification_key = None;
        let mut generation = 0u64;
        let mut last_check: Option<Instant> = None;
        let mut checking = false;
        loop {
            let Some(app) = state.upgrade() else { break };
            let (cfg, view, traffic, armed) = {
                let mut s = app.session.lock().unwrap_or_else(|e| e.into_inner());
                let cfg = s.config();
                let view = s.view();
                if s.reconnect.as_ref().is_some_and(|t| t.0 != cfg.usb_id) {
                    s.reconnect = None
                }
                (cfg, view, s.traffic.clone(), s.reconnect.clone())
            };
            let id = cfg.usb_id.clone();
            let cards = adapters::enumerate();
            let card = cards
                .as_ref()
                .ok()
                .and_then(|list| list.iter().find(|a| a.id == id));
            let usb = match (&cards, card) {
                (_, _) if id.is_empty() => "Chưa chọn card USB".into(),
                (_, Some(a)) => format!(
                    "{} · {} · gateway {}",
                    a.name,
                    a.ip,
                    a.gateway.map_or_else(|| "—".into(), |g| g.to_string())
                ),
                (Err(e), _) => format!("Không đọc được card: {e}"),
                _ => "Card đã chọn mất kết nối hoặc chưa có IPv4".into(),
            };
            let stamp = now();
            {
                let mut archive = journal.1.lock().unwrap_or_else(|e| e.into_inner());
                archive.sample(stamp, cards.as_deref().ok());
                if last_save.is_none_or(|t: Instant| t.elapsed() >= Duration::from_secs(60)) {
                    archive.save();
                    last_save = Some(Instant::now());
                }
            }
            let elapsed = start.elapsed();
            let counters = network_monitor::interfaces();
            let inventory = network_monitor::sample_socket_tables(|name, rows| {
                tables.entry(name).or_default().sample(name, rows)
            });
            let error = inventory.err().map(|e| e.to_string());
            if error != table_error {
                netbridge::network_trace::record(
                    "windows.sample_status",
                    serde_json::json!({"table":"processes","error":error}),
                );
                table_error = error;
            }
            let traffic = traffic.snapshot();
            {
                let mut log = journal.0.lock().unwrap_or_else(|e| e.into_inner());
                log.observe(view.label, usb, &traffic.rows);
                log.rates.observe(
                    elapsed.as_millis() as u64,
                    counters.as_deref().unwrap_or_default(),
                );
                if lost.as_ref().is_some_and(|(old, _)| old != &id) {
                    lost = None
                }
                if cards.is_ok() && !id.is_empty() {
                    if card.is_none() {
                        lost.get_or_insert_with(|| (id.clone(), Instant::now()));
                    } else if let Some((_, since)) = lost.take() {
                        log.add(
                            now(),
                            "USB / IPv4",
                            format!(
                                "IPv4 đã trở lại sau {} giây quan sát.",
                                since.elapsed().as_secs()
                            ),
                        );
                    }
                }
                if traffic.rejected > last_rejected {
                    log.add(
                        now(),
                        "Proxy quá tải",
                        format!(
                            "Từ chối thêm {} kết nối · {} đang mở",
                            traffic.rejected - last_rejected,
                            traffic.active
                        ),
                    );
                }
                last_rejected = traffic.rejected;
            }
            let same = match (&armed, &target) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            };
            if !same {
                retry = Retry::default();
                target = armed.clone();
                let detail = if armed.is_some() {
                    "Đã bật cho điện thoại đã ghép"
                } else {
                    "Đã tắt cho phiên này"
                };
                journal.0.lock().unwrap_or_else(|e| e.into_inner()).add(
                    now(),
                    "Tự nối lại",
                    detail.into(),
                );
            }
            let eligible = armed.is_some()
                && cards.is_ok()
                && matches!(view.kind.as_str(), "active" | "degraded");
            let selected = cfg
                .check_targets
                .iter()
                .find(|t| cfg.select(&t.host) == netbridge::policy::Route::Usb);
            let (host, port) = selected
                .map(|t| (t.host.as_str(), t.port))
                .unwrap_or(("speed.cloudflare.com", 443));
            let key = card
                .filter(|_| eligible)
                .map(|a| (a.id.clone(), a.ip, host.to_owned(), port));
            if !same || verification_key != key {
                generation = generation.wrapping_add(1);
                last_check = None;
                verification_key = key.clone();
                let label = if key.is_some() {
                    "Đã có IPv4 · chờ kiểm tra đích"
                } else if armed.is_some() {
                    "Chờ card và phiên sẵn sàng"
                } else {
                    "Đã dừng kiểm tra nền"
                };
                journal
                    .0
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .transition("Xác minh đường USB", label.into());
            }
            if let Ok((ticket, returned, ok, finished, detail)) = verified_rx.try_recv() {
                checking = false;
                if ticket == generation && key.is_some() {
                    if ok {
                        let mut archive = journal.1.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(since) = returned {
                            archive.reached(&id, since, finished, &format!("{host}:{port}"));
                        }
                    }
                    journal
                        .0
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .transition("Xác minh đường USB", detail);
                }
            }
            if !checking && last_check.is_none_or(|t| t.elapsed() >= Duration::from_secs(90)) {
                if let Some(a) = card.filter(|_| key.is_some()).cloned() {
                    let name = host.to_owned();
                    let ticket = generation;
                    let tx = verified_tx.clone();
                    let returned = journal
                        .1
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .waiting_since(&id);
                    checking = true;
                    last_check = Some(Instant::now());
                    tauri::async_runtime::spawn(async move {
                        let result = usb_target_probe(&a, &name, port).await;
                        let ok = result.is_ok();
                        let detail = format!(
                            "{}:{port} · {} ({}) · {}",
                            name,
                            a.name,
                            a.ip,
                            result.unwrap_or_else(|e| e)
                        );
                        let _ = tx.send((ticket, returned, ok, now(), detail));
                    });
                }
            }
            if let Ok(list) = &cards {
                let mut archive = journal.1.lock().unwrap_or_else(|e| e.into_inner());
                return_checks.observe(&mut archive, list, &cfg, eligible, elapsed.as_secs());
            }
            let missing = eligible && card.is_none();
            if !same || !missing {
                presence_ticket = presence_ticket.wrapping_add(1);
                authorized = None;
                presence_due = None;
            }
            let mut just_verified = false;
            if let Ok((ticket, result)) = presence_rx.try_recv() {
                seeing_phone = false;
                if missing && ticket == presence_ticket {
                    authorized = result;
                    just_verified = result == Some(true);
                    if let Some(present) = result {
                        if retry.presence(present) {
                            journal.0.lock().unwrap_or_else(|e| e.into_inner()).add(
                                now(),
                                "ADB / USB",
                                "Điện thoại đã ghép quay lại, đã cấp lại lượt thử.".into(),
                            );
                        }
                    }
                }
            }
            let due = eligible && retry.due(elapsed.as_secs(), card.is_some());
            if missing
                && !seeing_phone
                && presence_due.is_none_or(|t: Instant| t.elapsed() >= Duration::from_secs(12))
            {
                let target = armed.as_ref().expect("eligible recovery").clone();
                let adb = cfg.adb_path.clone();
                let tx = presence_tx.clone();
                let ticket = presence_ticket;
                seeing_phone = true;
                presence_due = Some(Instant::now());
                std::thread::spawn(move || {
                    let result = netbridge::devices::list(&adb).ok().map(|devices| {
                        devices.iter().any(|d| {
                            d.usb && d.state == "device" && d.serial.eq_ignore_ascii_case(&target.1)
                        })
                    });
                    let _ = tx.send((ticket, result));
                });
            }
            let mut phase = if armed.is_none() {
                "Đã tắt"
            } else if cards.is_err() {
                "Tạm chờ vì chưa đọc được card"
            } else if !eligible {
                "Tạm chờ vì proxy Windows chưa sẵn sàng"
            } else if missing && authorized != Some(true) {
                if authorized == Some(false) {
                    "Chờ đúng điện thoại qua ADB, giữ lượt thử"
                } else {
                    "Đang xác minh điện thoại qua ADB"
                }
            } else {
                retry.phase(elapsed.as_secs(), card.is_some())
            };
            if let Some(target) = armed.filter(|_| due && just_verified) {
                if let Ok((job, cancel)) = app.begin_job("usb-recovery") {
                    let attempt = retry.attempt(elapsed.as_secs());
                    phase = retry.phase(elapsed.as_secs(), false);
                    netbridge::network_trace::record(
                        "usb.retry",
                        serde_json::json!({"job":job,"attempt":attempt,"adapter":target.0}),
                    );
                    let journal = journal.clone();
                    let app = app.clone();
                    journal.0.lock().unwrap_or_else(|e| e.into_inner()).add(
                        now(),
                        "Tự nối lại",
                        format!("Lần {attempt}/3 · kiểm tra tethering"),
                    );
                    std::thread::spawn(move || {
                        let result = recover(&app, &target, &cancel);
                        netbridge::network_trace::record(
                            "usb.retry_result",
                            serde_json::json!({"job":job,"attempt":attempt,"ok":result.is_ok(),"detail":match &result{Ok(v)|Err(v)=>v}}),
                        );
                        let mut message = match &result {
                            Ok(s) | Err(s) => s.clone(),
                        };
                        if attempt == 3 {
                            message.push_str(" Đã dùng hết 3 lần thử cho đợt mất kết nối này.");
                        }
                        journal.0.lock().unwrap_or_else(|e| e.into_inner()).add(
                            now(),
                            "Tự nối lại",
                            message,
                        );
                        app.finish(job, result.map(|_| ()));
                    });
                } else {
                    phase = "Chờ tác vụ đang chạy hoặc phiên sẵn sàng";
                }
            }
            journal
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .transition("Trạng thái tự nối lại", phase.to_owned());
            if writable && last_write.is_none_or(|t: Instant| t.elapsed() >= write_interval) {
                let pending = {
                    let log = journal.0.lock().unwrap_or_else(|e| e.into_inner());
                    (written != log.revision).then(|| (log.revision, log.entries.clone()))
                };
                if let Some((rev, events)) = pending {
                    last_write = Some(Instant::now());
                    let result = serde_json::to_vec(&events)
                        .map_err(std::io::Error::other)
                        .and_then(|bytes| netbridge::storage::atomic_write(&path, &bytes));
                    let mut log = journal.0.lock().unwrap_or_else(|e| e.into_inner());
                    match result {
                        Ok(()) => {
                            written = rev;
                            log.disk_warning = None;
                            write_interval = Duration::from_secs(5)
                        }
                        Err(e) => {
                            log.disk_warning = Some(format!("Chưa lưu được nhật ký: {e}"));
                            write_interval = Duration::from_secs(60)
                        }
                    }
                }
            }
            drop(app);
            std::thread::sleep(Duration::from_secs(2));
        }
    });
}
fn card_for<'a>(
    ip: std::net::IpAddr,
    indices: &HashMap<std::net::IpAddr, Option<u32>>,
    cards: &'a [Adapter],
) -> Option<&'a Adapter> {
    let index = indices.get(&ip).copied().flatten()?;
    cards.iter().find(|a| a.index == index)
}
fn route_name(config: &Config, a: &Adapter) -> String {
    if a.id == config.usb_id {
        format!("USB · {}", a.name)
    } else if a.id == config.lan_id {
        format!("LAN · {}", a.name)
    } else {
        a.name.clone()
    }
}
fn describe(
    rows: &mut [Endpoint],
    cards: &[Adapter],
    cfg: &Config,
    port: Option<u16>,
    tunnels: &[Connection],
    indices: &HashMap<std::net::IpAddr, Option<u32>>,
) {
    let active: HashMap<_, _> = tunnels
        .iter()
        .filter(|r| r.result.is_empty())
        .filter_map(|r| Some((r.peer?, r)))
        .collect();
    // Verify that Windows attributes the reverse half of this loopback socket to this instance.
    let accepted: HashSet<_> = rows
        .iter()
        .filter(|e| e.pid == std::process::id() && e.state == "ESTABLISHED")
        .filter_map(|e| Some((e.local.clone(), e.remote.clone()?)))
        .collect();
    for e in rows {
        let Some(remote) = e.remote.as_ref().and_then(|r| r.parse::<SocketAddr>().ok()) else {
            continue;
        };
        let Ok(local) = e.local.parse::<SocketAddr>() else {
            continue;
        };
        if remote.ip().is_loopback() {
            if remote.ip() != Ipv4Addr::LOCALHOST || Some(remote.port()) != port {
                e.path = "Nội bộ máy".into();
                continue;
            }
            e.path = "NetBridge → chưa xác định".into();
            if let Some(r) = active.get(&local).filter(|_| {
                e.state == "ESTABLISHED"
                    && accepted.contains(&(remote.to_string(), local.to_string()))
            }) {
                if let Some(a) = r
                    .source
                    .parse()
                    .ok()
                    .and_then(|ip| card_for(ip, indices, cards))
                {
                    e.path = format!("NetBridge → {}", route_name(cfg, a));
                }
                let rule = r
                    .rule
                    .map_or_else(|| "mặc định".into(), |n| format!("quy tắc #{n}"));
                e.evidence = format!(
                    "Tunnel #{} · {}:{} · {} · {} · IP nguồn {}",
                    r.id,
                    r.host,
                    r.port,
                    rule,
                    r.stage,
                    if r.source.is_empty() {
                        "chưa có"
                    } else {
                        &r.source
                    }
                );
            }
        } else if let Some(a) = card_for(local.ip(), indices, cards) {
            e.path = format!("Trực tiếp → {}", route_name(cfg, a));
            e.evidence = format!("IP nguồn TCP {} khớp card {}", local.ip(), a.name);
        } else {
            e.path = "Chưa xác định".into();
        }
    }
}

#[derive(Serialize)]
pub struct MonitorView {
    #[serde(flatten)]
    snapshot: network_monitor::Snapshot,
    events: Vec<Event>,
    usb_verification: Option<String>,
    reports: HashMap<String, Report>,
    reconnect: bool,
    targets: Vec<String>,
}
const DEFAULT_TARGET: &str = "speed.cloudflare.com:443 · Cloudflare";
fn target_names(cfg: &Config) -> Vec<String> {
    let mut result: Vec<_> = cfg
        .check_targets
        .iter()
        .map(|t| format!("{}:{} · {}", t.host, t.port, t.name))
        .collect();
    if !result.iter().any(|name| name == DEFAULT_TARGET) {
        result.push(DEFAULT_TARGET.into());
    }
    result
}
#[tauri::command]
pub async fn network_monitor(
    state: State<'_, Arc<AppState>>,
    journal: State<'_, Arc<Journal>>,
) -> Result<MonitorView, String> {
    let (cfg, port, traffic, reconnect) = {
        let s = state.session.lock().map_err(|_| "Session lock")?;
        (
            s.config(),
            s.listener_port(),
            s.traffic.clone(),
            s.reconnect.is_some(),
        )
    };
    let (events, reports, disk_warning, usb_verification) = {
        let log = journal.0.lock().map_err(|_| "Journal lock")?;
        (
            log.entries.iter().rev().cloned().collect(),
            log.rates.reports.clone(),
            log.disk_warning.clone(),
            log.last.get("Xác minh đường USB").cloned(),
        )
    };
    tauri::async_runtime::spawn_blocking(move || {
        let mut snapshot = network_monitor::snapshot();
        snapshot.warnings.extend(disk_warning);
        snapshot
            .warnings
            .extend(netbridge::network_trace::warning());
        let cards = adapters::enumerate().unwrap_or_else(|e| {
            snapshot.warnings.push(e.to_string());
            Vec::new()
        });
        let indices = network_monitor::address_indices().unwrap_or_else(|e| {
            snapshot.warnings.push(e.to_string());
            HashMap::new()
        });
        describe(
            &mut snapshot.endpoints,
            &cards,
            &cfg,
            port,
            &traffic.snapshot().rows,
            &indices,
        );
        let targets = target_names(&cfg);
        MonitorView {
            snapshot,
            usb_verification,
            events,
            reports,
            reconnect,
            targets,
        }
    })
    .await
    .map_err(|e| e.to_string())
}

#[derive(Serialize)]
pub struct Step {
    label: &'static str,
    status: &'static str,
    detail: String,
}
fn step(label: &'static str, status: &'static str, detail: impl Into<String>) -> Step {
    Step {
        label,
        status,
        detail: detail.into(),
    }
}
/// Test the saved route on a single TCP socket. TLS uses the original hostname and native trust.
#[tauri::command]
pub async fn website_check(
    state: State<'_, Arc<AppState>>,
    host: String,
    port: Option<u16>,
    tls: Option<bool>,
) -> Result<Vec<Step>, String> {
    let cfg = {
        let s = state.session.lock().map_err(|_| "Session lock")?;
        s.ensure_ready()?;
        s.config()
    };
    let tls = tls.unwrap_or(true);
    inspect_website(&cfg, &host, port.unwrap_or(if tls { 443 } else { 80 }), tls).await
}
async fn inspect_website(
    cfg: &Config,
    host: &str,
    port: u16,
    tls: bool,
) -> Result<Vec<Step>, String> {
    if port == 0 {
        return Err("Cổng phải từ 1 đến 65535.".into());
    }
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if !netbridge::policy::valid_host(&host) {
        return Err("Nhập hostname hoặc IPv4 hợp lệ.".into());
    }
    let route = cfg.select(&host);
    let rule = cfg
        .rules
        .iter()
        .position(|r| netbridge::policy::matches(&r.pattern, &host));
    let path = match route {
        netbridge::policy::Route::Usb => "USB",
        netbridge::policy::Route::Lan => "LAN",
        netbridge::policy::Route::System => "Windows",
    };
    let mut steps = vec![step(
        "Quy tắc đã lưu",
        "ok",
        format!(
            "{host}:{port} · {path} · {}",
            rule.map_or("mặc định".into(), |i| format!("quy tắc #{}", i + 1))
        ),
    )];
    let mut stage = String::from("DNS");
    let mut adapter = String::new();
    let resolved = netbridge::dial::resolve_route(cfg, &host, port, route, |s, a| {
        stage = s.to_owned();
        if let Some(a) = a {
            adapter = a.into()
        }
    })
    .await;
    let (ips, source) = match resolved {
        Ok(pair) => pair,
        Err(e) => {
            steps.push(step(
                if stage == "adapter" {
                    "Card mạng"
                } else {
                    "DNS"
                },
                "fail",
                e.to_string(),
            ));
            return Ok(steps);
        }
    };
    if ips.is_empty() {
        steps.push(step("DNS", "fail", "Đích chưa có địa chỉ IPv4"));
        return Ok(steps);
    }
    steps.push(step(
        if host.parse::<Ipv4Addr>().is_ok() {
            "IPv4 đích"
        } else {
            "DNS"
        },
        "ok",
        ips.iter()
            .take(8)
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", "),
    ));
    let socket = match netbridge::dial::connect_resolved(&ips, port, source).await {
        Ok(s) => s,
        Err(e) => {
            steps.push(step("TCP", "fail", e.to_string()));
            return Ok(steps);
        }
    };
    let local = socket.local_addr().map_err(|e| e.to_string())?;
    if adapter.is_empty() {
        adapter = adapters::enumerate()
            .unwrap_or_default()
            .into_iter()
            .find(|a| local.ip() == a.ip)
            .map_or("Windows".into(), |a| a.name);
    }
    steps.push(step(
        "TCP",
        "ok",
        format!(
            "{adapter} · nguồn {local} → {}",
            socket.peer_addr().map_err(|e| e.to_string())?
        ),
    ));
    if !tls {
        return Ok(steps);
    }
    let connector = tokio_native_tls::native_tls::TlsConnector::new().map_err(|e| e.to_string())?;
    let connector = tokio_native_tls::TlsConnector::from(connector);
    steps.push(
        match tokio::time::timeout(Duration::from_secs(8), connector.connect(&host, socket)).await {
            Ok(Ok(_)) => step(
                "TLS",
                "ok",
                format!("Windows xác minh chứng chỉ cho {host}"),
            ),
            Ok(Err(e)) => step("TLS", "fail", e.to_string()),
            Err(_) => step("TLS", "fail", "Hết thời gian chờ bắt tay TLS"),
        },
    );
    Ok(steps)
}
#[tauri::command]
pub async fn usb_health(
    state: State<'_, Arc<AppState>>,
    journal: State<'_, Arc<Journal>>,
    target: Option<String>,
) -> Result<Vec<Step>, String> {
    let cfg = {
        let s = state.session.lock().map_err(|_| "Session lock")?;
        if s.preview {
            return Err("Chỉ kiểm tra được ở phiên chạy thực.".into());
        }
        s.config()
    };
    let steps = inspect_health(cfg, target).await?;
    let mut log = journal.0.lock().map_err(|_| "Journal lock")?;
    for s in &steps {
        log.transition(
            s.label,
            format!(
                "{} · {}",
                match s.status {
                    "ok" => "Đạt",
                    "fail" => "Lỗi",
                    _ => "Chưa rõ",
                },
                s.detail
            ),
        );
    }
    Ok(steps)
}

async fn usb_target_probe(a: &Adapter, host: &str, port: u16) -> Result<String, String> {
    let ips = netbridge::dns::resolve(host, a)
        .await
        .map_err(|e| format!("DNS lỗi · {e}"))?;
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        netbridge::dial::connect_resolved(&ips, port, Some(a.ip)),
    )
    .await;
    match result {
        Ok(Ok(socket)) => Ok(format!(
            "TCP thành công · {}",
            socket.peer_addr().map_err(|e| e.to_string())?
        )),
        Ok(Err(e)) => Err(format!("TCP lỗi · {e}")),
        Err(_) => Err("TCP hết thời gian chờ".into()),
    }
}
async fn inspect_health(cfg: Config, target: Option<String>) -> Result<Vec<Step>, String> {
    let selected = match target.as_deref() {
        None | Some(DEFAULT_TARGET) => netbridge::config::CheckTarget {
            name: "Cloudflare".into(),
            host: "speed.cloudflare.com".into(),
            port: 443,
        },
        Some(key) => cfg
            .check_targets
            .iter()
            .find(|t| format!("{}:{} · {}", t.host, t.port, t.name) == key)
            .ok_or("Đích đã thay đổi. Chọn lại đích.")?
            .clone(),
    };
    let (mut steps, card) = tauri::async_runtime::spawn_blocking(move || {
        let card = adapters::enumerate()
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|a| a.id == cfg.usb_id);
        let ids = netbridge::usb_identity::read();
        let phone = ids.serial(&cfg.usb_id).and_then(|serial| {
            netbridge::devices::list(&cfg.adb_path)
                .ok()?
                .into_iter()
                .find(|p| p.usb && p.state == "device" && p.serial.eq_ignore_ascii_case(serial))
        });
        let tether = match phone {
            Some(p) => match netbridge::devices::usb_state(&cfg.adb_path, &p.serial) {
                Ok(s) if s.service_verified() => step(
                    "Điện thoại",
                    if s.enabled { "ok" } else { "fail" },
                    format!(
                        "{} · {}",
                        p.model,
                        if s.enabled {
                            "Android xác nhận chia sẻ USB"
                        } else {
                            "Chia sẻ USB đã tắt"
                        }
                    ),
                ),
                Ok(s) => step(
                    "Điện thoại",
                    "unknown",
                    format!(
                        "{} · USB {} · chưa xác minh dịch vụ tethering",
                        p.model, s.functions
                    ),
                ),
                Err(e) => step("Điện thoại", "unknown", e.to_string()),
            },
            None => step(
                "Điện thoại",
                "unknown",
                "Chưa ghép được thiết bị ADB đã cấp quyền với card trong profile",
            ),
        };
        let ip = match &card {
            Some(a) => step("IPv4", "ok", format!("{} · {}", a.name, a.ip)),
            None => step(
                "IPv4",
                "fail",
                "Card USB trong profile chưa có IPv4 hoặc chưa được chọn",
            ),
        };
        let gateway = match card.as_ref().and_then(|a| a.gateway.map(|gw| (a.ip, gw))) {
            Some((src, gw)) => match network_monitor::gateway_echo(src, gw) {
                Ok(ms) => step("Gateway", "ok", format!("{gw} · {ms} ms")),
                Err(e) => step(
                    "Gateway",
                    "fail",
                    format!("{gw} · ICMP chưa thành công: {e}"),
                ),
            },
            None => step("Gateway", "unknown", "Chưa có gateway IPv4 trên card USB"),
        };
        Ok::<_, String>((vec![tether, ip, gateway], card))
    })
    .await
    .map_err(|e| e.to_string())??;
    let t = selected;
    let target = match card {
        Some(a) => {
            let (status, msg) = match usb_target_probe(&a, &t.host, t.port).await {
                Ok(msg) => ("ok", msg),
                Err(e) => ("fail", e),
            };
            step(
                "Đích qua USB",
                status,
                format!("{}:{} · {} · nguồn {}", t.host, t.port, msg, a.ip),
            )
        }
        _ => step("Đích qua USB", "unknown", "Chưa có IP nguồn"),
    };
    steps.push(target);
    Ok(steps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use netbridge::traffic::Traffic;
    #[tokio::test]
    async fn tcp_success_is_preserved_when_tls_handshake_fails() {
        use tokio::io::AsyncWriteExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            stream.write_all(b"not a TLS server").await.unwrap();
        });
        let steps = inspect_website(&Config::default(), "127.0.0.1", port, true)
            .await
            .unwrap();
        server.await.unwrap();
        assert!(steps.iter().any(|s| s.label == "TCP" && s.status == "ok"));
        assert!(steps.iter().any(|s| s.label == "TLS" && s.status == "fail"));
    }
    #[tokio::test]
    async fn http_checks_the_requested_port_without_sending_application_data() {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut byte = [0; 1];
            tokio::time::timeout(Duration::from_secs(3), socket.read(&mut byte))
                .await
                .unwrap()
                .unwrap()
        });
        let steps = inspect_website(&Config::default(), "127.0.0.1", port, false)
            .await
            .unwrap();
        assert_eq!(server.await.unwrap(), 0);
        assert!(steps.iter().any(|s| s.label == "TCP" && s.status == "ok"));
        assert!(steps.iter().all(|s| s.label != "TLS"));
    }
    #[test]
    #[ignore = "explicit read-only DNS/TCP/TLS probe using the saved configuration"]
    fn verify_live_saved_website() {
        let cfg = Config::load(&netbridge::config::data_dir().join("config.json")).unwrap();
        let host = std::env::var("NETBRIDGE_QA_WEBSITE").unwrap();
        let steps =
            tauri::async_runtime::block_on(inspect_website(&cfg, &host, 443, true)).unwrap();
        for s in &steps {
            println!("{} {} {}", s.label, s.status, s.detail);
        }
        assert!(
            steps.iter().any(|s| s.label == "TLS" && s.status == "ok"),
            "Website verification stopped before TLS succeeded"
        );
    }
    #[test]
    #[ignore = "explicit read-only check on the configured USB adapter"]
    fn verify_live_selected_usb() {
        let cfg = Config::load(&netbridge::config::data_dir().join("config.json")).unwrap();
        let card = adapters::enumerate()
            .unwrap()
            .into_iter()
            .find(|a| a.id == cfg.usb_id)
            .expect("Configured USB adapter is offline");
        let detail =
            tauri::async_runtime::block_on(usb_target_probe(&card, "speed.cloudflare.com", 443))
                .unwrap();
        println!("USB {detail}");
    }
    #[test]
    fn attributes_only_live_matching_peers_and_known_interface_addresses() {
        let card = Adapter {
            id: "usb".into(),
            name: "Ethernet 4".into(),
            description: "".into(),
            index: 4,
            ip: "192.0.2.4".parse().unwrap(),
            gateway: None,
            dns: vec![],
            if_type: 6,
        };
        let cfg = Config {
            usb_id: "usb".into(),
            ..Config::default()
        };
        let traffic = Traffic::default();
        let trace = traffic.begin();
        trace.update(|r| {
            r.peer = Some("127.0.0.1:51000".parse().unwrap());
            r.source = card.ip.to_string();
            r.host = "example.test".into();
            r.port = 443;
        });
        let endpoint = |local: &str, remote: &str| Endpoint {
            pid: 123,
            process: "app".into(),
            app: "app".into(),
            local: local.into(),
            remote: Some(remote.into()),
            state: "ESTABLISHED",
            path: String::new(),
            evidence: String::new(),
        };
        let rows = [
            endpoint("127.0.0.1:51000", "127.0.0.1:17890"),
            endpoint("127.0.0.1:51001", "127.0.0.1:17890"),
            endpoint("[2001:db8::4]:50000", "[2001:db8::2]:443"),
        ];
        let mut rows = rows.to_vec();
        let mut reverse = endpoint("127.0.0.1:17890", "127.0.0.1:51000");
        reverse.pid = std::process::id();
        rows.push(reverse);
        let indices = HashMap::from([
            (card.ip.into(), Some(4)),
            ("2001:db8::4".parse().unwrap(), Some(4)),
        ]);
        let cards = [card];
        describe(
            &mut rows,
            &cards,
            &cfg,
            Some(17890),
            &traffic.snapshot().rows,
            &indices,
        );
        assert!(rows[0].path.contains("USB"));
        assert!(rows[0].evidence.contains("example.test"));
        assert!(rows[1].path.contains("chưa xác định"));
        assert!(rows[2].path.contains("Trực tiếp → USB"));
        drop(trace);
        rows[0].evidence.clear();
        describe(
            &mut rows,
            &cards,
            &cfg,
            Some(17890),
            &traffic.snapshot().rows,
            &indices,
        );
        assert!(rows[0].path.contains("chưa xác định"));
    }
    #[test]
    fn timeline_deduplicates_samples_and_tunnel_failures() {
        let traffic = Traffic::default();
        let t = traffic.begin();
        t.update(|r| {
            r.stage = "DNS".into();
            r.result = "timeout".into();
        });
        drop(t);
        let rows = traffic.snapshot().rows;
        let mut log = Log::default();
        for _ in 0..3 {
            log.observe("on".into(), "USB 1".into(), &rows);
        }
        assert_eq!(log.entries.len(), 3);
        log.observe("off".into(), "USB 1".into(), &rows);
        assert_eq!(log.entries.len(), 4);
    }
    #[test]
    fn persisted_history_retains_latest_and_orders_backfilled_driver_resets() {
        let mut log = Log::default();
        for t in 1..=205 {
            log.add(t, "USB", t.to_string());
        }
        log.add(1, "NDIS", "old".into());
        log.add(180, "NDIS", "recent".into());
        let path = std::env::temp_dir().join(format!(
            "netbridge-journal-{}.json",
            netbridge::storage::stamp()
        ));
        netbridge::storage::atomic_write(&path, &serde_json::to_vec(&log.entries).unwrap())
            .unwrap();
        let saved = read_history(&path).unwrap();
        assert_eq!(saved.len(), 200);
        assert_eq!(saved.back().unwrap().time, 205);
        assert!(saved.iter().any(|e| e.detail == "recent"));
        assert!(!saved.iter().any(|e| e.detail == "old"));
        assert!(saved.iter().map(|e| e.time).is_sorted());
    }
    #[test]
    #[ignore = "requires local USB profile and an explicit diagnostic request"]
    fn inspect_configured_usb_path() {
        let cfg = Config::load(&netbridge::config::data_dir().join("config.json")).unwrap();
        let steps = tauri::async_runtime::block_on(inspect_health(cfg, None)).unwrap();
        for s in &steps {
            println!("{}: {} ({})", s.label, s.status, s.detail);
        }
        assert_eq!(steps.len(), 4);
    }
}
