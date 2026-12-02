use super::Endpoint;
use netbridge::network_trace::record;
use std::{collections::HashMap, io};

#[derive(Default)]
pub(super) struct Table {
    rows: HashMap<(u32, String, Option<String>), Endpoint>,
    initialized: bool,
    error: Option<String>,
}
impl Table {
    pub fn sample(&mut self, table: &str, rows: io::Result<Vec<Endpoint>>) {
        self.observe(rows,|event,row,previous|{
            record(event,serde_json::json!({"table":table,"pid":row.pid,"process":row.process,"app":row.app,
                "local":row.local,"remote":row.remote,"state":row.state,"previous":previous}));
        },|error|record("windows.sample_status",serde_json::json!({"table":table,"error":error})));
    }
    fn observe(
        &mut self,
        rows: io::Result<Vec<Endpoint>>,
        mut emit: impl FnMut(&'static str, &Endpoint, Option<&str>),
        mut status: impl FnMut(Option<&str>),
    ) {
        let rows = match rows {
            Ok(rows) => {
                if self.error.take().is_some() {
                    status(None)
                }
                rows
            }
            Err(e) => {
                let e = e.to_string();
                if self.error.as_ref() != Some(&e) {
                    status(Some(&e));
                    self.error = Some(e)
                }
                return;
            }
        };
        let mut next = HashMap::with_capacity(rows.len());
        for row in rows {
            let key = (row.pid, row.local.clone(), row.remote.clone());
            if next.contains_key(&key) {
                continue;
            }
            match self.rows.remove(&key) {
                None => emit(
                    if self.initialized {
                        "windows.observed"
                    } else {
                        "windows.baseline"
                    },
                    &row,
                    None,
                ),
                Some(old) if old.state != row.state => emit("windows.state", &row, Some(old.state)),
                _ => {}
            }
            next.insert(key, row);
        }
        for row in self.rows.values() {
            emit("windows.disappeared", row, None);
        }
        self.rows = next;
        self.initialized = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_reads_and_duplicates_do_not_generate_disconnects() {
        let mut t = Table::default();
        let row = |state| Endpoint {
            pid: 12,
            process: "teams.exe".into(),
            app: "Teams".into(),
            local: "127.0.0.1:3".into(),
            remote: None,
            state,
            path: String::new(),
            evidence: String::new(),
        };
        let mut events = Vec::new();
        for sample in [
            Ok(vec![row("ESTABLISHED"), row("ESTABLISHED")]),
            Err(io::Error::other("busy")),
            Ok(vec![row("CLOSE_WAIT")]),
            Ok(vec![]),
            Ok(vec![row("LISTEN")]),
        ] {
            t.observe(sample, |e, _, _| events.push(e), |_| {});
        }
        assert_eq!(
            events,
            [
                "windows.baseline",
                "windows.state",
                "windows.disappeared",
                "windows.observed"
            ]
        );
    }
}
