//! Loopback and simulated-disconnect integration tests of the unified Home transport bridge.
//! "Home" is an in-process HTTP server on `127.0.0.1` standing in for `opencode serve`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use stackspirit_agent::AgentError;
use stackspirit_agent::{
    BridgeOptions, HOME_BRIDGE_FILE, HomeBridge, HomeBridgeFile, HomeChannel, HomeDialer, HomeTransport,
    LoopbackDialer, RelayChannelOpener, SshDialer, gap_indicates_wake, listening_addrs_for_port,
};
use stackspirit_protocol::{HOME_BRIDGE_TOKEN_HEADER, HomeBridgeHealth, HomeTransportKind};

#[derive(Default)]
struct HomeState {
    aborted: AtomicBool,
    connections: AtomicUsize,
    seen_headers: Mutex<Vec<String>>,
    sse_streams: AtomicUsize,
}

struct FakeHome {
    port: u16,
    state: Arc<HomeState>,
    stop: Arc<AtomicBool>,
}

impl FakeHome {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(HomeState::default());
        let stop = Arc::new(AtomicBool::new(false));
        let (s, st) = (Arc::clone(&state), Arc::clone(&stop));
        thread::spawn(move || {
            for conn in listener.incoming() {
                if st.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(conn) = conn else { continue };
                s.connections.fetch_add(1, Ordering::SeqCst);
                let s = Arc::clone(&s);
                thread::spawn(move || handle(conn, &s));
            }
        });
        Self { port, state, stop }
    }
}

impl Drop for FakeHome {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

fn handle(conn: TcpStream, state: &HomeState) {
    let mut reader = BufReader::new(conn.try_clone().unwrap());
    let mut out = conn;
    let mut request = String::new();
    if reader.read_line(&mut request).unwrap_or(0) == 0 {
        return;
    }
    let mut length = 0_usize;
    let mut last_event_id = 0_u64;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let line = line.trim_end().to_owned();
        if line.is_empty() {
            break;
        }
        state.seen_headers.lock().unwrap().push(line.to_ascii_lowercase());
        if let Some((name, value)) = line.split_once(':') {
            match name.to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().unwrap(),
                "last-event-id" => last_event_id = value.trim().parse().unwrap(),
                _ => {}
            }
        }
    }
    let path = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
    if path == "/event" {
        out.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n")
            .unwrap();
        state.sse_streams.fetch_add(1, Ordering::SeqCst);
        let mut id = last_event_id;
        loop {
            if state.aborted.load(Ordering::SeqCst) {
                let _ = out.write_all(b"event: aborted\ndata: {}\n\n");
                return;
            }
            id += 1;
            if out
                .write_all(format!("id: {id}\ndata: tick{id}\n\n").as_bytes())
                .is_err()
            {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
    let mut body = vec![0_u8; length];
    reader.read_exact(&mut body).unwrap();
    let reply = if path.ends_with("/abort") {
        state.aborted.store(true, Ordering::SeqCst);
        "aborted".to_owned()
    } else if path.ends_with("/permissions/p1") {
        format!("permission:{}", String::from_utf8_lossy(&body))
    } else {
        hex::encode(Sha256::digest(&body))
    };
    let _ = write!(
        out,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
        reply.len()
    );
}

fn bridge_to(home: &FakeHome, dialer: Arc<dyn HomeDialer>) -> HomeBridge {
    HomeTransport::new(dialer)
        .bridge(
            home.port,
            BridgeOptions {
                dial_backoff: Duration::from_millis(10),
                wake_monitor: false,
                ..BridgeOptions::default()
            },
        )
        .unwrap()
}

fn plain_bridge(home: &FakeHome) -> HomeBridge {
    bridge_to(home, Arc::new(LoopbackDialer::new(HomeTransportKind::Ssh)))
}

fn send(bridge: &HomeBridge, method: &str, path: &str, extra: &str, body: &[u8], token: Option<&str>) -> Vec<u8> {
    let mut conn = TcpStream::connect(bridge.local_addr()).unwrap();
    conn.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let token_line = token.map_or(String::new(), |t| format!("{HOME_BRIDGE_TOKEN_HEADER}: {t}\r\n"));
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: x\r\n{token_line}{extra}Content-Length: {}\r\n\r\n",
        body.len()
    );
    conn.write_all(head.as_bytes()).unwrap();
    conn.write_all(body).unwrap();
    let mut out = Vec::new();
    let _ = conn.read_to_end(&mut out);
    out
}

fn body_of(response: &[u8]) -> &[u8] {
    let at = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    &response[at..]
}

struct Sse {
    reader: BufReader<TcpStream>,
}

impl Sse {
    fn open(bridge: &HomeBridge, last_id: Option<u64>) -> Self {
        let mut conn = TcpStream::connect(bridge.local_addr()).unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let last = last_id.map_or(String::new(), |id| format!("Last-Event-ID: {id}\r\n"));
        write!(
            conn,
            "GET /event HTTP/1.1\r\nHost: x\r\n{HOME_BRIDGE_TOKEN_HEADER}: {}\r\n{last}\r\n",
            bridge.token()
        )
        .unwrap();
        let mut reader = BufReader::new(conn);
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
        }
        Self { reader }
    }

    /// Next event as (id, event-name), or `None` when the stream ended.
    fn next(&mut self) -> Option<(Option<u64>, String)> {
        let (mut id, mut name) = (None, String::from("message"));
        let mut any = false;
        loop {
            let mut line = String::new();
            match self.reader.read_line(&mut line) {
                Ok(0) | Err(_) => return None,
                Ok(_) => {}
            }
            let line = line.trim_end();
            if line.is_empty() {
                if any {
                    return Some((id, name));
                }
                continue;
            }
            any = true;
            if let Some(v) = line.strip_prefix("id: ") {
                id = v.parse().ok();
            } else if let Some(v) = line.strip_prefix("event: ") {
                name = v.to_owned();
            }
        }
    }
}

fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
    let start = Instant::now();
    while !cond() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out waiting for {what}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn http_roundtrip_strips_token_and_requires_it() {
    let home = FakeHome::start();
    let bridge = plain_bridge(&home);
    let reply = send(
        &bridge,
        "POST",
        "/session/s1/permissions/p1",
        "",
        b"allow",
        Some(bridge.token()),
    );
    assert_eq!(body_of(&reply), b"permission:allow");
    let headers = home.state.seen_headers.lock().unwrap().clone();
    assert!(
        !headers.iter().any(|h| h.contains(HOME_BRIDGE_TOKEN_HEADER)),
        "{headers:?}"
    );

    let before = home.state.connections.load(Ordering::SeqCst);
    let denied = send(&bridge, "GET", "/event", "", b"", None);
    assert!(String::from_utf8_lossy(&denied).starts_with("HTTP/1.1 401"));
    let wrong = send(&bridge, "GET", "/event", "", b"", Some("nope"));
    assert!(String::from_utf8_lossy(&wrong).starts_with("HTTP/1.1 401"));
    assert_eq!(
        home.state.connections.load(Ordering::SeqCst),
        before,
        "unauthenticated reach Home"
    );
}

#[test]
fn binary_image_payload_survives_byte_for_byte() {
    let home = FakeHome::start();
    let bridge = plain_bridge(&home);
    let mut payload: Vec<u8> = (0..=255_u8).cycle().take(2 * 1024 * 1024 + 7).collect();
    // A multipart envelope around PNG-like bytes, including CRLF runs inside the body.
    let mut multipart = b"--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.png\"\r\nContent-Type: image/png\r\n\r\n\x89PNG\r\n\x1a\n\r\n\r\n".to_vec();
    multipart.append(&mut payload);
    multipart.extend_from_slice(b"\r\n--b--\r\n");
    let reply = send(
        &bridge,
        "POST",
        "/session/s1/message",
        "Content-Type: multipart/form-data; boundary=b\r\n",
        &multipart,
        Some(bridge.token()),
    );
    assert_eq!(body_of(&reply), hex::encode(Sha256::digest(&multipart)).as_bytes());
}

#[test]
fn sse_streams_incrementally_and_abort_stops_the_turn() {
    let home = FakeHome::start();
    let bridge = plain_bridge(&home);
    let mut sse = Sse::open(&bridge, None);
    let first = sse.next().unwrap();
    assert_eq!(first.0, Some(1));
    // Abort on a second, concurrent connection while the stream is still open.
    let reply = send(&bridge, "POST", "/session/s1/abort", "", b"", Some(bridge.token()));
    assert_eq!(body_of(&reply), b"aborted");
    let mut last = first;
    while let Some(event) = sse.next() {
        if event.1 == "aborted" {
            return;
        }
        assert!(event.0 > last.0, "ids must be ordered");
        last = event;
    }
    panic!("stream ended without the aborted event");
}

/// Dials through to Home but remembers every channel so the test can sever them.
struct Severable {
    inner: LoopbackDialer,
    streams: Mutex<Vec<TcpStream>>,
    fail_next: AtomicUsize,
}

impl HomeDialer for Severable {
    fn kind(&self) -> HomeTransportKind {
        HomeTransportKind::Relay
    }
    fn dial(&self, port: u16) -> Result<HomeChannel, AgentError> {
        if self.fail_next.load(Ordering::SeqCst) > 0 {
            self.fail_next.fetch_sub(1, Ordering::SeqCst);
            return Err(AgentError::Transport("simulated outage".to_owned()));
        }
        let channel = self.inner.dial(port)?;
        Ok(channel)
    }
}

#[test]
fn sse_resumes_after_simulated_disconnect_without_touching_home() {
    let home = FakeHome::start();
    let dialer = Arc::new(Severable {
        inner: LoopbackDialer::new(HomeTransportKind::Relay),
        streams: Mutex::new(Vec::new()),
        fail_next: AtomicUsize::new(0),
    });
    let bridge = bridge_to(&home, dialer.clone());
    assert_eq!(bridge.info().transport, HomeTransportKind::Relay);
    let mut sse = Sse::open(&bridge, None);
    let mut last = 0;
    for _ in 0..3 {
        last = sse.next().unwrap().0.unwrap();
    }
    wait_for("connected", || bridge.health() == HomeBridgeHealth::Connected);
    // The Home link drops (outage): the next two dials fail, then the link is back.
    dialer.fail_next.store(2, Ordering::SeqCst);
    bridge.notify_wake();
    assert_eq!(bridge.health(), HomeBridgeHealth::Reconnecting);
    while sse.next().is_some() {}
    let home_connections = home.state.connections.load(Ordering::SeqCst);
    // Client reconnects with Last-Event-ID through the same bridge; retries absorb the outage.
    let mut resumed = Sse::open(&bridge, Some(last));
    let next = resumed.next().unwrap().0.unwrap();
    assert!(next > last, "resume must continue after {last}, got {next}");
    assert!(home.state.connections.load(Ordering::SeqCst) > home_connections);
    assert_eq!(bridge.health(), HomeBridgeHealth::Connected);
    let _ = dialer.streams.lock().unwrap().len();
}

#[test]
fn dial_failure_returns_bad_gateway_then_recovers() {
    let home = FakeHome::start();
    let dialer = Arc::new(Severable {
        inner: LoopbackDialer::new(HomeTransportKind::Ssh),
        streams: Mutex::new(Vec::new()),
        fail_next: AtomicUsize::new(100),
    });
    let bridge = bridge_to(&home, dialer.clone());
    let reply = send(&bridge, "POST", "/session/s1/abort", "", b"", Some(bridge.token()));
    assert!(String::from_utf8_lossy(&reply).starts_with("HTTP/1.1 502"));
    assert_eq!(bridge.health(), HomeBridgeHealth::Reconnecting);
    dialer.fail_next.store(0, Ordering::SeqCst);
    let reply = send(&bridge, "POST", "/session/s1/abort", "", b"", Some(bridge.token()));
    assert_eq!(body_of(&reply), b"aborted");
}

#[test]
fn teardown_closes_bridge_but_leaves_home_running() {
    let home = FakeHome::start();
    let bridge = plain_bridge(&home);
    let addr = bridge.local_addr();
    let mut sse = Sse::open(&bridge, None);
    sse.next().unwrap();
    bridge.close();
    while sse.next().is_some() {}
    assert!(TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_err());
    // Home's server is untouched and still serves direct connections.
    let mut direct = TcpStream::connect(("127.0.0.1", home.port)).unwrap();
    direct
        .write_all(b"POST /session/s1/permissions/p1 HTTP/1.1\r\nContent-Length: 2\r\n\r\nok")
        .unwrap();
    direct.shutdown(Shutdown::Write).unwrap();
    let mut out = String::new();
    direct.read_to_string(&mut out).unwrap();
    assert!(out.ends_with("permission:ok"), "{out}");
    assert!(!home.state.aborted.load(Ordering::SeqCst));
}

#[test]
fn only_loopback_is_ever_bound() {
    let home = FakeHome::start();
    for ip in [
        IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED),
        "192.168.1.10".parse().unwrap(),
    ] {
        let result = HomeTransport::new(Arc::new(LoopbackDialer::new(HomeTransportKind::Ssh))).bridge(
            home.port,
            BridgeOptions {
                bind_ip: ip,
                ..BridgeOptions::default()
            },
        );
        assert!(result.is_err(), "{ip} must be refused");
    }
    let bridge = plain_bridge(&home);
    assert!(bridge.local_addr().ip().is_loopback());
    assert_ne!(bridge.local_addr().port(), 0);
    assert!(bridge.info().local_addr.starts_with("127.0.0.1:"));
    if let Ok(table) = std::fs::read_to_string("/proc/net/tcp") {
        let listeners = listening_addrs_for_port(&table, bridge.local_addr().port());
        assert!(!listeners.is_empty());
        assert!(listeners.iter().all(|a| a.starts_with("0100007F:")), "{listeners:?}");
    }
    if let Ok(table) = std::fs::read_to_string("/proc/net/tcp6") {
        assert!(listening_addrs_for_port(&table, bridge.local_addr().port()).is_empty());
    }
}

#[test]
fn ssh_dialer_uses_one_multiplexed_loopback_channel_and_no_listener() {
    let dir = tempfile::tempdir().unwrap();
    let dialer = SshDialer::new("me@home", dir.path().join("cm")).unwrap();
    let argv = dialer.argv(4096);
    let joined = argv.join(" ");
    assert!(joined.contains("-W 127.0.0.1:4096"), "{joined}");
    assert!(
        joined.contains("ControlMaster=auto") && joined.contains("ControlPersist="),
        "{joined}"
    );
    assert!(joined.contains("ClearAllForwardings=yes"), "{joined}");
    assert!(!argv.iter().any(|a| a == "-L" || a == "-R" || a == "-D"), "{joined}");
    assert_eq!(argv.last().unwrap(), "me@home");
    assert!(dialer.exit_argv().join(" ").contains("-O exit"));
    assert!(dialer.clone().with_remote_host("0.0.0.0").is_err());
    assert!(dialer.clone().with_remote_host("example.com").is_err());
    assert!(dialer.clone().with_remote_host("::1").is_ok());
    assert!(SshDialer::new("-oProxyCommand=x", dir.path()).is_err());
    assert!(SshDialer::new("a b", dir.path()).is_err());
    assert_eq!(
        HomeTransport::ssh("me@home", dir.path()).unwrap().kind(),
        HomeTransportKind::Ssh
    );
}

#[test]
fn ssh_dialer_pipes_through_a_fake_ssh_binary() {
    // A stand-in for `ssh -W`: a script that connects stdio to the loopback port using bash.
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("fake-ssh");
    std::fs::write(
        &script,
        "#!/usr/bin/env bash\nwhile [ $# -gt 0 ] && [ \"$1\" != \"-W\" ]; do shift; done\n[ $# -gt 0 ] || exit 0\nhp=\"$2\"\nexec 3<>\"/dev/tcp/${hp%:*}/${hp#*:}\"\ncat <&0 >&3 &\ncat <&3\nkill $! 2>/dev/null\nexit 0\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let home = FakeHome::start();
    let dialer = SshDialer::new("me@home", dir.path().join("cm"))
        .unwrap()
        .with_binary(script.display().to_string());
    let bridge = bridge_to(&home, Arc::new(dialer));
    assert_eq!(bridge.info().transport, HomeTransportKind::Ssh);
    let reply = send(
        &bridge,
        "POST",
        "/session/s1/permissions/p1",
        "",
        b"deny",
        Some(bridge.token()),
    );
    assert_eq!(body_of(&reply), b"permission:deny");
    let mut sse = Sse::open(&bridge, None);
    assert_eq!(sse.next().unwrap().0, Some(1));
    bridge.close();
}

struct FakeRelay(AtomicUsize);

impl RelayChannelOpener for FakeRelay {
    fn open_channel(&self, port: u16) -> Result<HomeChannel, AgentError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        LoopbackDialer::new(HomeTransportKind::Relay).dial(port)
    }
}

#[test]
fn relay_transport_selected_when_paired_via_relay() {
    let home = FakeHome::start();
    let transport = HomeTransport::relay(Box::new(FakeRelay(AtomicUsize::new(0))));
    assert_eq!(transport.kind(), HomeTransportKind::Relay);
    let bridge = transport
        .bridge(
            home.port,
            BridgeOptions {
                wake_monitor: false,
                ..BridgeOptions::default()
            },
        )
        .unwrap();
    let reply = send(&bridge, "POST", "/session/s1/abort", "", b"", Some(bridge.token()));
    assert_eq!(body_of(&reply), b"aborted");
}

#[test]
fn publish_writes_a_private_discovery_file_shared_by_surfaces() {
    let home = FakeHome::start();
    let bridge = plain_bridge(&home);
    let dir = tempfile::tempdir().unwrap();
    let path = bridge.publish(dir.path()).unwrap();
    assert_eq!(path.file_name().unwrap(), HOME_BRIDGE_FILE);
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    let file = HomeBridgeFile::read(dir.path()).unwrap();
    assert_eq!(file.info, bridge.info());
    assert_eq!(file.token, bridge.token());
    assert!(!format!("{file:?}").contains(bridge.token()));
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(HomeBridgeFile::read(dir.path()).is_err());
}

#[test]
fn sleep_gap_detection() {
    let tick = Duration::from_secs(1);
    assert!(!gap_indicates_wake(tick, Duration::from_millis(1200)));
    assert!(gap_indicates_wake(tick, Duration::from_secs(60)));
}
