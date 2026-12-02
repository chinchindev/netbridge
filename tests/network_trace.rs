use netbridge::{config::Config, network_trace, proxy::Server};
use serde_json::Value;
use std::{
    fs,
    io::{Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    sync::{Arc, RwLock},
    thread,
    time::Duration,
};

#[test]
fn short_http_tunnel_records_the_lifecycle_without_the_request_contents() {
    let dir = std::env::temp_dir().join(netbridge::storage::stamp());
    network_trace::start(dir.clone()).unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = upstream.local_addr().unwrap().port();
    let worker = thread::spawn(move || {
        let (mut socket, _) = upstream.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut request = vec![];
        socket.read_to_end(&mut request).unwrap();
        socket.write_all(b"PRIVATE-BODY").unwrap();
    });
    let config = Config {
        port: 0,
        rules: vec![],
        ..Default::default()
    };
    let mut server =
        Server::start_monitored(Arc::new(RwLock::new(config)), Default::default()).unwrap();
    let mut client = TcpStream::connect(("127.0.0.1", server.port)).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(client,"GET http://127.0.0.1:{port}/private?secret=PRIVATE-QUERY HTTP/1.1\r\nCookie: PRIVATE-COOKIE\r\n\r\n").unwrap();
    client.shutdown(Shutdown::Write).unwrap();
    let mut reply = String::new();
    client.read_to_string(&mut reply).unwrap();
    assert_eq!(reply, "PRIVATE-BODY");
    worker.join().unwrap();

    // Keep both socket halves open until the server itself ends the second tunnel.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut active = TcpStream::connect(("127.0.0.1", server.port)).unwrap();
    active
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        active,
        "CONNECT {} HTTP/1.1\r\n\r\n",
        listener.local_addr().unwrap()
    )
    .unwrap();
    let mut header = [0u8; b"HTTP/1.1 200 Connection Established\r\n\r\n".len()];
    active.read_exact(&mut header).unwrap();
    assert_eq!(&header, b"HTTP/1.1 200 Connection Established\r\n\r\n");
    server.stop();
    network_trace::mark_incident(1_800_000_001_123).unwrap();
    let marked = fs::read_to_string(dir.join("current.jsonl")).unwrap();
    assert!(marked.lines().any(|line| {
        let v: Value = serde_json::from_str(line).unwrap();
        v["event"] == "incident.mark" && v["time_ms"] == 1_800_000_001_123_u64
    }));
    network_trace::flush().unwrap();
    let text = fs::read_to_string(dir.join("current.jsonl")).unwrap();
    assert!(!text.contains("PRIVATE-"));
    let events: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let proxy: Vec<_> = events.iter().filter(|e| e["data"]["id"].is_u64()).collect();
    assert_eq!(proxy.first().unwrap()["event"], "proxy.accept");
    let id = &proxy[0]["data"]["id"];
    let stopped = proxy
        .iter()
        .find(|e| e["event"] == "proxy.close" && &e["data"]["id"] != id)
        .unwrap();
    assert_eq!(stopped["data"]["result"], "session stopped");
    let proxy: Vec<_> = proxy.iter().filter(|e| &e["data"]["id"] == id).collect();
    assert!(proxy
        .iter()
        .any(|e| e["event"] == "proxy.stage" && e["data"]["stage"] == "DNS"));
    assert!(proxy
        .iter()
        .any(|e| e["event"] == "proxy.eof" && e["data"]["side"] == "client"));
    assert!(proxy
        .iter()
        .any(|e| e["event"] == "proxy.eof" && e["data"]["side"] == "upstream"));
    let last = proxy.last().unwrap();
    assert_eq!(last["event"], "proxy.close");
    assert_eq!(last["data"]["received"], 12);
    assert_eq!(last["data"]["result"], "closed");
}
