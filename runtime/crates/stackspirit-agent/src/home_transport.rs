//! The unified Home transport bridge.
//!
//! One saved Home connection (StackSpirit Relay or SSH) is shared by Desktop, CLI and MCP. The
//! bridge listens on an ephemeral `127.0.0.1` port on this machine and pipes every authenticated
//! connection to `127.0.0.1:<opencode_port>` on Home, where `opencode serve` listens on loopback
//! only. It is a byte pipe, so full HTTP, SSE streaming, `/abort`, permission replies and
//! multipart image uploads pass through unchanged.
//!
//! Guarantees:
//!
//! * Loopback only on both ends: a non-loopback bind or Home host is refused, and a non-loopback
//!   peer is dropped. No wildcard or public listener is ever opened.
//! * Token authenticated: the first request of a connection must carry
//!   [`HOME_BRIDGE_TOKEN_HEADER`]; without it nothing is dialed. The header is stripped before
//!   the request reaches Home, so Home never sees a second credential.
//! * No extra inbound VPS port: SSH uses `-W` channels over one multiplexed control master; Relay
//!   uses its own already-open outbound channel.
//! * Clean teardown and reconnect: closing the bridge or a stale connection after sleep/wake only
//!   closes channels. Nothing is ever sent to Home's `opencode serve`. A dropped channel is
//!   redialed on the next client connection, and an SSE client resumes with `Last-Event-ID`.

use std::collections::HashMap;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use stackspirit_protocol::{
    HOME_BRIDGE_TOKEN_HEADER, HomeBridgeHealth, HomeBridgeInfo, HomeTransportKind, is_loopback_literal,
};

use crate::error::AgentError;

/// File the bridge publishes (mode 0600) so Desktop, CLI and MCP share one bridge.
pub const HOME_BRIDGE_FILE: &str = "home-bridge.json";
/// Largest request head the bridge buffers before it refuses the connection.
pub const MAX_HEAD_BYTES: usize = 32 * 1024;
/// How long a client has to send its first request head.
pub const HEAD_TIMEOUT: Duration = Duration::from_secs(10);
/// Dial attempts per client connection before the client sees `502`.
pub const DIAL_ATTEMPTS: u32 = 3;
/// A monitor tick that arrives this much later than expected means the machine slept.
pub const WAKE_GAP: Duration = Duration::from_secs(10);
/// Interval of the sleep/wake monitor.
pub const WAKE_TICK: Duration = Duration::from_secs(1);

/// One open duplex channel to `127.0.0.1:<port>` on Home.
pub struct HomeChannel {
    /// Bytes from Home.
    pub reader: Box<dyn Read + Send>,
    /// Bytes to Home.
    pub writer: Box<dyn Write + Send>,
    /// Releases the channel and unblocks a pending read. Must not touch Home's services.
    pub closer: Box<dyn FnOnce() + Send>,
}

/// Opens channels to Home's loopback. Implemented for SSH, Relay and plain loopback TCP.
pub trait HomeDialer: Send + Sync {
    /// The transport this dialer represents.
    fn kind(&self) -> HomeTransportKind;
    /// Opens one new channel to `127.0.0.1:remote_port` on Home.
    fn dial(&self, remote_port: u16) -> Result<HomeChannel, AgentError>;
    /// Releases shared resources (an SSH control master) when the bridge closes.
    fn shutdown(&self) {}
}

fn require_loopback(host: &str, what: &str) -> Result<(), AgentError> {
    if is_loopback_literal(host) {
        Ok(())
    } else {
        Err(AgentError::Config(format!(
            "{what} must be a loopback address, not `{host}`"
        )))
    }
}

/// The saved SSH connection: `ssh -W` channels multiplexed over one `ControlMaster`.
#[derive(Debug, Clone)]
pub struct SshDialer {
    target: String,
    binary: String,
    control_dir: PathBuf,
    remote_host: String,
}

impl SshDialer {
    /// Builds a dialer for the saved ssh `target`; `control_dir` holds the control socket.
    pub fn new(target: impl Into<String>, control_dir: impl Into<PathBuf>) -> Result<Self, AgentError> {
        let target = target.into();
        if target.trim().is_empty() || target.starts_with('-') || target.chars().any(char::is_whitespace) {
            return Err(AgentError::Config("ssh target is empty or unsafe".to_owned()));
        }
        Ok(Self {
            target,
            binary: "ssh".to_owned(),
            control_dir: control_dir.into(),
            remote_host: "127.0.0.1".to_owned(),
        })
    }

    /// Uses an explicit ssh binary (tests and unusual installs).
    pub fn with_binary(mut self, binary: impl Into<String>) -> Self {
        self.binary = binary.into();
        self
    }

    /// Overrides the Home-side host; anything but a loopback literal is refused.
    pub fn with_remote_host(mut self, host: impl Into<String>) -> Result<Self, AgentError> {
        let host = host.into();
        require_loopback(&host, "ssh forward host")?;
        self.remote_host = host;
        Ok(self)
    }

    fn control_path(&self) -> String {
        self.control_dir.join("cm-%C").display().to_string()
    }

    fn base_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        for option in [
            "BatchMode=yes".to_owned(),
            "ControlMaster=auto".to_owned(),
            format!("ControlPath={}", self.control_path()),
            "ControlPersist=60".to_owned(),
            "ServerAliveInterval=15".to_owned(),
            "ServerAliveCountMax=3".to_owned(),
            "ExitOnForwardFailure=yes".to_owned(),
            "ClearAllForwardings=yes".to_owned(),
        ] {
            args.push("-o".to_owned());
            args.push(option);
        }
        args
    }

    /// The ssh argv of one channel to `remote_port`, without running it.
    pub fn argv(&self, remote_port: u16) -> Vec<String> {
        let mut args = vec!["-T".to_owned()];
        args.extend(self.base_args());
        args.push("-W".to_owned());
        args.push(format!("{}:{remote_port}", self.remote_host));
        args.push(self.target.clone());
        args
    }

    /// The ssh argv that asks the control master to exit. It ends the connection only.
    pub fn exit_argv(&self) -> Vec<String> {
        let mut args = self.base_args();
        args.push("-O".to_owned());
        args.push("exit".to_owned());
        args.push(self.target.clone());
        args
    }
}

impl HomeDialer for SshDialer {
    fn kind(&self) -> HomeTransportKind {
        HomeTransportKind::Ssh
    }

    fn dial(&self, remote_port: u16) -> Result<HomeChannel, AgentError> {
        require_loopback(&self.remote_host, "ssh forward host")?;
        if !self.control_dir.is_dir() {
            fs::create_dir_all(&self.control_dir)?;
        }
        fs::set_permissions(&self.control_dir, fs::Permissions::from_mode(0o700))?;
        let mut child = Command::new(&self.binary)
            .args(self.argv(remote_port))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map_err(|error| AgentError::Transport(format!("cannot run {}: {error}", self.binary)))?;
        let writer = child
            .stdin
            .take()
            .ok_or_else(|| AgentError::Transport("ssh has no stdin".to_owned()))?;
        let reader = child
            .stdout
            .take()
            .ok_or_else(|| AgentError::Transport("ssh has no stdout".to_owned()))?;
        Ok(HomeChannel {
            reader: Box::new(reader),
            writer: Box::new(writer),
            closer: Box::new(move || reap(child)),
        })
    }

    fn shutdown(&self) {
        let _ = Command::new(&self.binary)
            .args(self.exit_argv())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn reap(mut child: Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Opens a raw loopback channel through an already-paired StackSpirit Relay session.
pub trait RelayChannelOpener: Send + Sync {
    /// Opens one multiplexed channel to `127.0.0.1:remote_port` on Home.
    fn open_channel(&self, remote_port: u16) -> Result<HomeChannel, AgentError>;
}

/// The Relay transport: no inbound VPS port and no SSH key.
pub struct RelayDialer {
    opener: Box<dyn RelayChannelOpener>,
}

impl RelayDialer {
    /// Wraps a paired relay session's channel opener.
    pub fn new(opener: Box<dyn RelayChannelOpener>) -> Self {
        Self { opener }
    }
}

impl HomeDialer for RelayDialer {
    fn kind(&self) -> HomeTransportKind {
        HomeTransportKind::Relay
    }

    fn dial(&self, remote_port: u16) -> Result<HomeChannel, AgentError> {
        self.opener.open_channel(remote_port)
    }
}

/// A dialer that connects straight to a loopback address. Used when Home is this machine's own
/// loopback (for example an SSH forward already in place) and by the integration tests.
#[derive(Debug, Clone)]
pub struct LoopbackDialer {
    host: IpAddr,
    kind: HomeTransportKind,
}

impl LoopbackDialer {
    /// Builds a dialer to `127.0.0.1`.
    pub fn new(kind: HomeTransportKind) -> Self {
        Self {
            host: IpAddr::V4(Ipv4Addr::LOCALHOST),
            kind,
        }
    }
}

impl HomeDialer for LoopbackDialer {
    fn kind(&self) -> HomeTransportKind {
        self.kind
    }

    fn dial(&self, remote_port: u16) -> Result<HomeChannel, AgentError> {
        let addr = SocketAddr::new(self.host, remote_port);
        let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
        let _ = stream.set_nodelay(true);
        let reader = stream.try_clone()?;
        let writer = stream.try_clone()?;
        Ok(HomeChannel {
            reader: Box::new(reader),
            writer: Box::new(writer),
            closer: Box::new(move || {
                let _ = stream.shutdown(Shutdown::Both);
            }),
        })
    }
}

/// Selects the transport from the saved Home connection.
pub struct HomeTransport {
    dialer: Arc<dyn HomeDialer>,
}

impl HomeTransport {
    /// Wraps any dialer.
    pub fn new(dialer: Arc<dyn HomeDialer>) -> Self {
        Self { dialer }
    }

    /// The saved SSH connection, multiplexed through `control_dir`.
    pub fn ssh(target: &str, control_dir: &Path) -> Result<Self, AgentError> {
        Ok(Self::new(Arc::new(SshDialer::new(target, control_dir)?)))
    }

    /// The Relay pairing.
    pub fn relay(opener: Box<dyn RelayChannelOpener>) -> Self {
        Self::new(Arc::new(RelayDialer::new(opener)))
    }

    /// Which transport carries the bridge.
    pub fn kind(&self) -> HomeTransportKind {
        self.dialer.kind()
    }

    /// Starts the loopback bridge to Home's `opencode serve` on `remote_port`.
    pub fn bridge(&self, remote_port: u16, options: BridgeOptions) -> Result<HomeBridge, AgentError> {
        HomeBridge::start(Arc::clone(&self.dialer), remote_port, options)
    }
}

/// Options of [`HomeBridge::start`].
#[derive(Debug, Clone)]
pub struct BridgeOptions {
    /// Local bind address; only a loopback literal is accepted.
    pub bind_ip: IpAddr,
    /// Delay before the first redial; it doubles per attempt.
    pub dial_backoff: Duration,
    /// Run the sleep/wake monitor.
    pub wake_monitor: bool,
}

impl Default for BridgeOptions {
    fn default() -> Self {
        Self {
            bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            dial_backoff: Duration::from_millis(100),
            wake_monitor: true,
        }
    }
}

struct Active {
    local: TcpStream,
    release: Arc<dyn Fn() + Send + Sync>,
}

struct Shared {
    dialer: Arc<dyn HomeDialer>,
    remote_port: u16,
    token: String,
    backoff: Duration,
    closed: AtomicBool,
    next_id: AtomicU64,
    connected: AtomicBool,
    active: Mutex<HashMap<u64, Active>>,
}

/// A running loopback bridge. Dropping it closes the listener and every channel.
pub struct HomeBridge {
    shared: Arc<Shared>,
    local_addr: SocketAddr,
    threads: Vec<JoinHandle<()>>,
}

impl HomeBridge {
    fn start(dialer: Arc<dyn HomeDialer>, remote_port: u16, options: BridgeOptions) -> Result<Self, AgentError> {
        if !options.bind_ip.is_loopback() {
            return Err(AgentError::Config(format!(
                "bridge bind address must be loopback, not `{}`",
                options.bind_ip
            )));
        }
        if remote_port == 0 {
            return Err(AgentError::Config("opencode port must not be 0".to_owned()));
        }
        let listener = TcpListener::bind(SocketAddr::new(options.bind_ip, 0))?;
        let local_addr = listener.local_addr()?;
        if !local_addr.ip().is_loopback() {
            return Err(AgentError::Config("bridge bound a non-loopback address".to_owned()));
        }
        let mut token_bytes = [0_u8; 32];
        OsRng.fill_bytes(&mut token_bytes);
        let shared = Arc::new(Shared {
            dialer,
            remote_port,
            token: hex::encode(token_bytes),
            backoff: options.dial_backoff,
            closed: AtomicBool::new(false),
            next_id: AtomicU64::new(1),
            connected: AtomicBool::new(false),
            active: Mutex::new(HashMap::new()),
        });
        let mut threads = Vec::new();
        let accept_shared = Arc::clone(&shared);
        threads.push(thread::spawn(move || accept_loop(&listener, &accept_shared)));
        if options.wake_monitor {
            let monitor_shared = Arc::clone(&shared);
            threads.push(thread::spawn(move || wake_monitor(&monitor_shared)));
        }
        Ok(Self {
            shared,
            local_addr,
            threads,
        })
    }

    /// The `127.0.0.1:<ephemeral>` address clients connect to.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// The bridge token. Treat it as a secret; never log it.
    pub fn token(&self) -> &str {
        &self.shared.token
    }

    /// Public, secret-free description of the bridge.
    pub fn info(&self) -> HomeBridgeInfo {
        HomeBridgeInfo {
            transport: self.shared.dialer.kind(),
            local_addr: self.local_addr.to_string(),
            remote_port: self.shared.remote_port,
        }
    }

    /// Current connection health.
    pub fn health(&self) -> HomeBridgeHealth {
        if self.shared.closed.load(Ordering::SeqCst) {
            HomeBridgeHealth::Closed
        } else if self.shared.connected.load(Ordering::SeqCst) {
            HomeBridgeHealth::Connected
        } else {
            HomeBridgeHealth::Reconnecting
        }
    }

    /// Number of client connections currently piped to Home.
    pub fn active_connections(&self) -> usize {
        self.shared.active.lock().map(|map| map.len()).unwrap_or(0)
    }

    /// Drops every open channel after a laptop wake. Clients reconnect through the same bridge;
    /// Home's `opencode serve` is not contacted.
    pub fn notify_wake(&self) {
        self.shared.connected.store(false, Ordering::SeqCst);
        reset_active(&self.shared);
    }

    /// Writes the 0600 discovery file other surfaces read to share this bridge.
    pub fn publish(&self, dir: &Path) -> Result<PathBuf, AgentError> {
        let file = HomeBridgeFile {
            info: self.info(),
            token: self.shared.token.clone(),
        };
        write_private(&dir.join(HOME_BRIDGE_FILE), &serde_json::to_vec_pretty(&file)?)
    }

    /// Closes the listener and all channels, then waits for the worker threads.
    pub fn close(mut self) {
        self.close_inner();
    }

    fn close_inner(&mut self) {
        if self.shared.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        // Unblock the accept loop; the connection is dropped by it.
        let _ = TcpStream::connect_timeout(&self.local_addr, Duration::from_secs(1));
        reset_active(&self.shared);
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
        self.shared.dialer.shutdown();
    }
}

impl Drop for HomeBridge {
    fn drop(&mut self) {
        self.close_inner();
    }
}

impl std::fmt::Debug for HomeBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HomeBridge")
            .field("local_addr", &self.local_addr)
            .field("remote_port", &self.shared.remote_port)
            .finish_non_exhaustive()
    }
}

/// The discovery file: [`HomeBridgeInfo`] plus the bridge token.
#[derive(Clone, Serialize, Deserialize)]
pub struct HomeBridgeFile {
    /// Where and how to connect.
    #[serde(flatten)]
    pub info: HomeBridgeInfo,
    /// Token for [`HOME_BRIDGE_TOKEN_HEADER`].
    pub token: String,
}

impl std::fmt::Debug for HomeBridgeFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HomeBridgeFile")
            .field("info", &self.info)
            .field("token", &"<redacted>")
            .finish()
    }
}

impl HomeBridgeFile {
    /// Reads the discovery file; a file that is group or world accessible is refused.
    pub fn read(dir: &Path) -> Result<Self, AgentError> {
        let path = dir.join(HOME_BRIDGE_FILE);
        let mode = fs::metadata(&path)?.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(AgentError::Config(format!(
                "{HOME_BRIDGE_FILE} is mode {mode:03o}; it must be 0600"
            )));
        }
        let file: Self = serde_json::from_slice(&fs::read(&path)?)?;
        require_loopback(
            file.info.local_addr.rsplit_once(':').map_or("", |(host, _)| host),
            "bridge address",
        )?;
        Ok(file)
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<PathBuf, AgentError> {
    let tmp = path.with_extension("tmp");
    let _ = fs::remove_file(&tmp);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&tmp, path)?;
    Ok(path.to_path_buf())
}

fn reset_active(shared: &Shared) {
    if let Ok(map) = shared.active.lock() {
        for active in map.values() {
            let _ = active.local.shutdown(Shutdown::Both);
            (active.release)();
        }
    }
}

/// True when a monitor tick arrived so late that the machine must have slept.
pub fn gap_indicates_wake(expected: Duration, observed: Duration) -> bool {
    observed >= expected + WAKE_GAP
}

fn wake_monitor(shared: &Arc<Shared>) {
    let mut last = SystemTime::now();
    while !shared.closed.load(Ordering::SeqCst) {
        thread::sleep(WAKE_TICK);
        let now = SystemTime::now();
        let gap = now.duration_since(last).unwrap_or_default();
        last = now;
        if gap_indicates_wake(WAKE_TICK, gap) {
            shared.connected.store(false, Ordering::SeqCst);
            reset_active(shared);
        }
    }
}

fn accept_loop(listener: &TcpListener, shared: &Arc<Shared>) {
    for incoming in listener.incoming() {
        if shared.closed.load(Ordering::SeqCst) {
            break;
        }
        let Ok(stream) = incoming else { continue };
        match stream.peer_addr() {
            Ok(peer) if peer.ip().is_loopback() => {}
            _ => continue,
        }
        let shared = Arc::clone(shared);
        thread::spawn(move || serve(stream, &shared));
    }
}

fn find_head_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0_u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

enum Head {
    Ok(Vec<u8>),
    Unauthorized,
    Malformed,
}

/// Validates the token header and returns the head with that header removed.
fn authenticate_head(head: &[u8], token: &str) -> Head {
    let Ok(text) = std::str::from_utf8(head) else {
        return Head::Malformed;
    };
    let mut out = String::with_capacity(text.len());
    let mut authenticated = false;
    for (index, line) in text.split_inclusive("\r\n").enumerate() {
        if index > 0
            && let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case(HOME_BRIDGE_TOKEN_HEADER)
        {
            if ct_eq(value.trim().as_bytes(), token.as_bytes()) {
                authenticated = true;
            }
            continue;
        }
        out.push_str(line);
    }
    if authenticated {
        Head::Ok(out.into_bytes())
    } else {
        Head::Unauthorized
    }
}

fn respond(local: &mut TcpStream, status: &str) {
    let body = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let _ = local.write_all(body.as_bytes());
    let _ = local.shutdown(Shutdown::Both);
}

fn read_head(local: &mut TcpStream) -> Option<(Vec<u8>, Vec<u8>)> {
    let _ = local.set_read_timeout(Some(HEAD_TIMEOUT));
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        if let Some(end) = find_head_end(&buf) {
            let rest = buf.split_off(end);
            return Some((buf, rest));
        }
        if buf.len() > MAX_HEAD_BYTES {
            return None;
        }
        match local.read(&mut chunk) {
            Ok(0) | Err(_) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
}

fn dial_with_retry(shared: &Shared) -> Option<HomeChannel> {
    let mut delay = shared.backoff;
    for attempt in 0..DIAL_ATTEMPTS {
        if shared.closed.load(Ordering::SeqCst) {
            return None;
        }
        match shared.dialer.dial(shared.remote_port) {
            Ok(channel) => {
                shared.connected.store(true, Ordering::SeqCst);
                return Some(channel);
            }
            Err(_) => {
                shared.connected.store(false, Ordering::SeqCst);
                if attempt + 1 < DIAL_ATTEMPTS {
                    thread::sleep(delay);
                    delay = delay.saturating_mul(2);
                }
            }
        }
    }
    None
}

fn serve(mut local: TcpStream, shared: &Arc<Shared>) {
    let _ = local.set_nodelay(true);
    let Some((head, rest)) = read_head(&mut local) else {
        respond(&mut local, "400 Bad Request");
        return;
    };
    let head = match authenticate_head(&head, &shared.token) {
        Head::Ok(head) => head,
        Head::Unauthorized => return respond(&mut local, "401 Unauthorized"),
        Head::Malformed => return respond(&mut local, "400 Bad Request"),
    };
    let Some(channel) = dial_with_retry(shared) else {
        return respond(&mut local, "502 Bad Gateway");
    };
    let _ = local.set_read_timeout(None);
    let HomeChannel {
        mut reader,
        mut writer,
        closer,
    } = channel;
    let closer = Arc::new(Mutex::new(Some(closer)));
    let release: Arc<dyn Fn() + Send + Sync> = {
        let closer = Arc::clone(&closer);
        Arc::new(move || {
            if let Some(close) = closer.lock().ok().and_then(|mut slot| slot.take()) {
                close();
            }
        })
    };
    let id = shared.next_id.fetch_add(1, Ordering::SeqCst);
    let Ok(registered) = local.try_clone() else {
        release();
        return;
    };
    if let Ok(mut map) = shared.active.lock() {
        map.insert(
            id,
            Active {
                local: registered,
                release: Arc::clone(&release),
            },
        );
    }
    if shared.closed.load(Ordering::SeqCst) {
        let _ = local.shutdown(Shutdown::Both);
    }

    let upstream = local.try_clone().ok().map(|mut from_client| {
        let release = Arc::clone(&release);
        thread::spawn(move || {
            let mut sent = writer.write_all(&head).is_ok() && (rest.is_empty() || writer.write_all(&rest).is_ok());
            let _ = writer.flush();
            let mut chunk = vec![0_u8; 16 * 1024];
            while sent {
                match from_client.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        sent = writer.write_all(&chunk[..n]).is_ok() && writer.flush().is_ok();
                    }
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            // Client finished sending (or failed): closing the write side tells Home the
            // request ended without cutting a response that is still streaming back.
            drop(writer);
            if !sent {
                release();
            }
        })
    });

    let mut chunk = vec![0_u8; 16 * 1024];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if local.write_all(&chunk[..n]).is_err() || local.flush().is_err() {
                    break;
                }
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    let _ = local.shutdown(Shutdown::Both);
    release();
    if let Some(handle) = upstream {
        let _ = handle.join();
    }
    if let Ok(mut map) = shared.active.lock() {
        map.remove(&id);
    }
}

/// Reads `/proc/net/tcp{,6}` style text and returns the local addresses listening on `port`.
/// Used by tests to prove no non-loopback listener exists.
pub fn listening_addrs_for_port(proc_net: &str, port: u16) -> Vec<String> {
    let want = format!(":{port:04X}");
    proc_net
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let local = fields.nth(1)?;
            let state = fields.nth(1)?;
            (state == "0A" && local.ends_with(&want)).then(|| local.to_owned())
        })
        .collect()
}
