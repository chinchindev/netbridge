//! Bounded, local metadata trace. Network workers never wait for disk I/O.
use serde::Serialize;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, SyncSender, TrySendError},
        Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const FILE_BYTES: u64 = 8 * 1024 * 1024;
const ARCHIVES: usize = 3;
static SINK: OnceLock<Sink> = OnceLock::new();

struct Sink {
    tx: SyncSender<Message>,
    status: Arc<Status>,
}
#[derive(Default)]
struct Status {
    missed: AtomicU64,
    error: Mutex<Option<String>>,
}
enum Message {
    Line(u64, &'static str, serde_json::Value),
    Marker(u64, SyncSender<io::Result<()>>),
    Flush(SyncSender<io::Result<()>>),
}
fn millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn start(directory: PathBuf) -> io::Result<()> {
    let (tx, rx) = mpsc::sync_channel(4096);
    let status = Arc::new(Status::default());
    let sink = Sink {
        tx,
        status: status.clone(),
    };
    thread::Builder::new().name("network-trace".into()).spawn(move ||{
        let mut files=Files::new(directory,FILE_BYTES);
        let run=crate::storage::stamp();
        let mut sequence=0;
        let mut reported=0;
        let mut retry=None;
        let mut write=|files:&mut Files,time,event,data:serde_json::Value|->io::Result<()>{
            sequence+=1;
            let mut line=serde_json::to_vec(&serde_json::json!({"time_ms":time,"run":run,"seq":sequence,"event":event,"data":data}))?;
            line.push(b'\n');
            files.append(&line)
        };
        while let Ok(msg)=rx.recv(){
            let pending=status.missed.load(Ordering::Relaxed);
            let res=match msg{
                Message::Line(time,event,data)=>{
                    if retry.is_some_and(|at:Instant|at.elapsed()<Duration::from_secs(2)){
                        status.missed.fetch_add(1,Ordering::Relaxed);continue
                    }
                    let gap=if pending>reported{
                        write(&mut files,millis(),"trace.gap",serde_json::json!({"missed":pending-reported})).map(|_|reported=pending)
                    }else{Ok(())};
                    gap.and_then(|_|write(&mut files,time,event,data))
                }
                Message::Marker(time,done)=>{
                    let result=write(&mut files,time,"incident.mark",serde_json::json!({})).and_then(|_|files.sync());
                    if result.is_err(){files.file=None;}
                    let _=done.send(result);continue
                }
                Message::Flush(done)=>{
                    let result=if pending>reported{
                        write(&mut files,millis(),"trace.gap",serde_json::json!({"missed":pending-reported})).map(|_|reported=pending)
                    }else{Ok(())}.and_then(|_|files.sync());
                    let _=done.send(result);continue
                }
            };
            match res{
                Err(e)=>{
                    status.missed.fetch_add(1,Ordering::Relaxed);
                    *status.error.lock().unwrap_or_else(|e|e.into_inner())=Some(e.to_string());
                    retry=Some(Instant::now());
                    files.file=None;
                }
                Ok(()) if retry.take().is_some()=>*status.error.lock().unwrap_or_else(|e|e.into_inner())=None,
                _=>{}
            }
        }
    })?;
    SINK.set(sink)
        .map_err(|_| io::Error::other("Trace already started"))
}

pub fn record(event: &'static str, data: impl Serialize) {
    let Some(s) = SINK.get() else { return };
    let value = serde_json::to_value(data);
    if !value.is_ok_and(|v| s.tx.try_send(Message::Line(millis(), event, v)).is_ok()) {
        s.status.missed.fetch_add(1, Ordering::Relaxed);
    }
}
pub fn warning() -> Option<String> {
    let s = SINK.get()?;
    let missed = s.status.missed.load(Ordering::Relaxed);
    let error = s
        .status
        .error
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    match (missed, error) {
        (_, Some(e)) => Some(format!(
            "Trace chưa ghi được. Đã thiếu {missed} sự kiện: {e}"
        )),
        (0, None) => None,
        _ => Some(format!(
            "Trace đã thiếu {missed} sự kiện trong phiên. Xem trace.gap trong file JSONL."
        )),
    }
}
pub fn mark_incident(time: u64) -> io::Result<()> {
    let sink = SINK
        .get()
        .ok_or_else(|| io::Error::other("Trace chưa sẵn sàng"))?;
    acknowledged(sink, |done| Message::Marker(time, done))
}
pub fn flush() -> io::Result<()> {
    let Some(s) = SINK.get() else { return Ok(()) };
    acknowledged(s, Message::Flush)
}
fn acknowledged(
    s: &Sink,
    message: impl FnOnce(SyncSender<io::Result<()>>) -> Message,
) -> io::Result<()> {
    let (done, rx) = mpsc::sync_channel(1);
    let mut msg = message(done);
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        match s.tx.try_send(msg) {
            Ok(()) => break,
            Err(TrySendError::Full(m)) if Instant::now() < until => {
                msg = m;
                thread::sleep(Duration::from_millis(5));
            }
            _ => return Err(io::Error::other("Trace queue unavailable")),
        }
    }
    rx.recv_timeout(until.saturating_duration_since(Instant::now()))
        .map_err(io::Error::other)?
}

struct Files {
    dir: PathBuf,
    file: Option<File>,
    size: u64,
    limit: u64,
}
impl Files {
    fn new(dir: PathBuf, limit: u64) -> Self {
        Self {
            dir,
            file: None,
            size: 0,
            limit,
        }
    }
    fn current(&self) -> PathBuf {
        self.dir.join("current.jsonl")
    }
    fn archive(&self, n: usize) -> PathBuf {
        self.dir.join(format!("previous-{n}.jsonl"))
    }
    fn open(&mut self) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .read(true)
            .open(self.current())?;
        self.size = f.metadata()?.len();
        // A crash may leave a partial JSON line. Keep complete preceding records.
        if self.size > 0 {
            let mut end = self.size;
            let mut buf = [0u8; 4096];
            while end > 0 {
                let n = end.min(buf.len() as u64) as usize;
                end -= n as u64;
                f.seek(SeekFrom::Start(end))?;
                f.read_exact(&mut buf[..n])?;
                if let Some(i) = buf[..n].iter().rposition(|&c| c == b'\n') {
                    end += i as u64 + 1;
                    break;
                }
            }
            if end != self.size {
                f.set_len(end)?;
                self.size = end;
            }
        }
        f.seek(SeekFrom::End(0))?;
        self.file = Some(f);
        Ok(())
    }
    fn append(&mut self, line: &[u8]) -> io::Result<()> {
        if self.file.is_none() {
            self.open()?
        }
        if self.size > 0 && self.size + line.len() as u64 > self.limit {
            self.file.take();
            for n in (1..=ARCHIVES).rev() {
                let from = if n == 1 {
                    self.current()
                } else {
                    self.archive(n - 1)
                };
                match fs::rename(from, self.archive(n)) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    result => result?,
                }
            }
            self.open()?;
        }
        self.file.as_mut().unwrap().write_all(line)?;
        self.size += line.len() as u64;
        Ok(())
    }
    fn sync(&self) -> io::Result<()> {
        self.file.as_ref().map_or(Ok(()), File::sync_data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rotates_across_runs_and_repairs_incomplete_tail() {
        let dir = std::env::temp_dir().join(crate::storage::stamp());
        let mut f = Files::new(dir.clone(), 4);
        for i in 1..=6 {
            f.append(format!("{i:03}\n").as_bytes()).unwrap();
        }
        drop(f);
        OpenOptions::new()
            .append(true)
            .open(dir.join("current.jsonl"))
            .unwrap()
            .write_all(b"{")
            .unwrap();
        let mut f = Files::new(dir.clone(), 4);
        f.append(b"007\n").unwrap();
        for (file, expected) in [
            ("current.jsonl", "007"),
            ("previous-1.jsonl", "006"),
            ("previous-2.jsonl", "005"),
            ("previous-3.jsonl", "004"),
        ] {
            assert_eq!(fs::read_to_string(dir.join(file)).unwrap().trim(), expected);
        }
        assert_eq!(fs::read_dir(dir).unwrap().count(), 4);
    }
}
