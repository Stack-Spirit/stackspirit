//! Durable identity and reaping of orchestrator app processes.
//!
//! Every app is spawned with `STACKSPIRIT_ORCHESTRATOR=<name>` and
//! `STACKSPIRIT_AGENT_HOME=<state dir>` in its environment, in its own process group. A process
//! is attributed to this agent home only by reading those two variables (`/proc/<pid>/environ`
//! on Linux, `ps -Eww` on macOS; see [`process_markers`]) and matching both markers; a command line is never a criterion, and the desktop's `opencode serve --service`
//! carries no marker, so it can never be a candidate.

use serde::Serialize;

use super::*;

/// Environment variable naming the orchestrator an app process belongs to.
pub const ORCHESTRATOR_MARKER_ENV: &str = "STACKSPIRIT_ORCHESTRATOR";
/// Environment variable naming the agent state directory that owns an app process.
pub const AGENT_HOME_MARKER_ENV: &str = "STACKSPIRIT_AGENT_HOME";

/// Clock ticks per second used by `/proc/<pid>/stat` (the Linux default on every supported arch).
#[cfg(target_os = "linux")]
const CLOCK_TICKS: f64 = 100.0;

/// One live process carrying this agent home's marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkedProcess {
    /// Orchestrator name from the marker.
    pub name: String,
    /// Process id.
    pub pid: u32,
    /// Process group id.
    pub pgid: u32,
    /// Seconds since the process started.
    pub age_secs: u64,
}

/// Why a marked process is an orphan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OrphanReason {
    /// No `host.json` (or no recorded pid) claims this orchestrator.
    NoHostClaim,
    /// `host.json` records a pid that is not alive.
    HostPidDead,
    /// `host.json` records a different live process group.
    ClaimedByOther,
}

impl OrphanReason {
    /// Stable text form.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoHostClaim => "no_host_claim",
            Self::HostPidDead => "host_pid_dead",
            Self::ClaimedByOther => "claimed_by_other_process",
        }
    }
}

/// A marked process no live `host.json` claims. Safe fields only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OrphanApp {
    /// Orchestrator name.
    pub name: String,
    /// Process id.
    pub pid: u32,
    /// Seconds since the process started.
    pub age_secs: u64,
    /// Why it is an orphan.
    pub reason: OrphanReason,
    #[serde(skip)]
    pub(crate) pgid: u32,
}

/// The two marker variables read from one process's environment. Nothing else is kept.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcMarkers {
    /// Value of `STACKSPIRIT_ORCHESTRATOR`, when set.
    pub orchestrator: Option<String>,
    /// Value of `STACKSPIRIT_AGENT_HOME`, when set.
    pub agent_home: Option<String>,
}

/// One live process as the probe reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcEntry {
    /// Process id.
    pub pid: u32,
    /// Parent process id.
    pub ppid: u32,
    /// Process group id.
    pub pgid: u32,
    /// Whether the process is a zombie or exited.
    pub dead: bool,
    /// Seconds since the process started.
    pub age_secs: u64,
    /// Whether `--service` is one of its arguments (the desktop engine).
    pub service: bool,
    /// The two markers, when the environment could be read.
    pub markers: Option<ProcMarkers>,
}

/// Reads the process table. The real implementation is [`SystemProbe`]; tests inject a fake so
/// the adopt/reap logic is hermetic on every platform.
pub trait ProcessProbe: Send + Sync {
    /// Lists live processes with their markers.
    fn list(&self) -> Vec<ProcEntry>;
    /// TCP ports `pid` listens on, best effort (empty when unknown).
    fn listening_ports(&self, _pid: u32) -> Vec<u16> {
        Vec::new()
    }
}

/// The platform process table: `/proc` on Linux, `ps` on macOS, empty elsewhere.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemProbe;

/// Returns whether this platform can prove process ownership from the environment marker.
pub fn ownership_provable() -> bool {
    process_markers(std::process::id()).is_some()
}

/// Reads `STACKSPIRIT_ORCHESTRATOR` and `STACKSPIRIT_AGENT_HOME` of `pid`.
///
/// Linux reads `/proc/<pid>/environ`; macOS parses `ps -Eww -p <pid>`; any other platform, an
/// exited process or one owned by another user returns `None`. Only the two named variables
/// are extracted; the rest of the environment is never kept or logged.
pub fn process_markers(pid: u32) -> Option<ProcMarkers> {
    #[cfg(target_os = "linux")]
    {
        let environ = fs::read(format!("/proc/{pid}/environ")).ok()?;
        Some(ProcMarkers {
            orchestrator: parse_environ(&environ, ORCHESTRATOR_MARKER_ENV),
            agent_home: parse_environ(&environ, AGENT_HOME_MARKER_ENV),
        })
    }
    #[cfg(target_os = "macos")]
    {
        let output = Command::new("ps")
            .args(["-Eww", "-o", "command=", "-p", &pid.to_string()])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        if text.trim().is_empty() {
            return None;
        }
        Some(markers_from_ps(&text))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}

#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_environ(bytes: &[u8], key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    bytes.split(|byte| *byte == 0).find_map(|entry| {
        let text = std::str::from_utf8(entry).ok()?;
        text.strip_prefix(&prefix).map(str::to_owned)
    })
}

/// Extracts `key=value` from a `ps -E` line (command, then the environment, space separated).
///
/// The environment follows the arguments, so the last occurrence wins. A value runs to the
/// next ` NAME=` token, which keeps a path with spaces whole; a value that still cannot be
/// delimited simply fails the later exact home match, never matches the wrong home.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn parse_ps_env(line: &str, key: &str) -> Option<String> {
    let needle = format!(" {key}=");
    let at = line.rfind(&needle)? + needle.len();
    let rest = &line[at..];
    let mut end = rest.len();
    let bytes = rest.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte != b' ' {
            continue;
        }
        let tail = &rest[index + 1..];
        let name_len = tail
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
            .count();
        if name_len > 0 && tail.as_bytes().get(name_len) == Some(&b'=') && !tail.as_bytes()[0].is_ascii_digit() {
            end = index;
            break;
        }
    }
    let value = rest[..end].trim_end();
    (!value.is_empty()).then(|| value.to_owned())
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn markers_from_ps(line: &str) -> ProcMarkers {
    let padded = format!(" {line}");
    ProcMarkers {
        orchestrator: parse_ps_env(&padded, ORCHESTRATOR_MARKER_ENV),
        agent_home: parse_ps_env(&padded, AGENT_HOME_MARKER_ENV),
    }
}

/// Parses `ps` elapsed time (`[[dd-]hh:]mm:ss`) into seconds.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn parse_etime(text: &str) -> Option<u64> {
    let (days, clock) = match text.split_once('-') {
        Some((days, clock)) => (days.parse::<u64>().ok()?, clock),
        None => (0, text),
    };
    let mut total = 0u64;
    let mut parts = 0;
    for part in clock.split(':') {
        total = total * 60 + part.parse::<u64>().ok()?;
        parts += 1;
    }
    (1..=3).contains(&parts).then_some(days * 86_400 + total)
}

/// Parses one `ps -Eww -axo pid=,ppid=,pgid=,stat=,etime=,command=` row.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn parse_ps_row(line: &str) -> Option<ProcEntry> {
    let mut rest = line.trim_start();
    let mut fields = [""; 5];
    for slot in &mut fields {
        let end = rest.find(char::is_whitespace)?;
        *slot = &rest[..end];
        rest = rest[end..].trim_start();
    }
    let [pid, ppid, pgid, state, etime] = fields;
    Some(ProcEntry {
        pid: pid.parse().ok()?,
        ppid: ppid.parse().ok()?,
        pgid: pgid.parse().ok()?,
        dead: state.starts_with('Z') || state.starts_with('X'),
        age_secs: parse_etime(etime).unwrap_or(0),
        service: rest.split_whitespace().any(|arg| arg == "--service"),
        markers: Some(markers_from_ps(rest)),
    })
}

impl ProcessProbe for SystemProbe {
    fn list(&self) -> Vec<ProcEntry> {
        #[cfg(target_os = "linux")]
        {
            let Ok(entries) = fs::read_dir("/proc") else {
                return Vec::new();
            };
            let mut out = Vec::new();
            for entry in entries.flatten() {
                let Some(pid) = entry.file_name().to_str().and_then(|text| text.parse::<u32>().ok()) else {
                    continue;
                };
                let Some((state, ppid, pgid, start)) = read_stat(pid) else {
                    continue;
                };
                let service = fs::read(format!("/proc/{pid}/cmdline"))
                    .is_ok_and(|cmdline| cmdline.split(|byte| *byte == 0).any(|arg| arg == b"--service"));
                out.push(ProcEntry {
                    pid,
                    ppid,
                    pgid,
                    dead: state == 'Z' || state == 'X',
                    age_secs: age_of(start),
                    service,
                    markers: process_markers(pid),
                });
            }
            out
        }
        #[cfg(target_os = "macos")]
        {
            let Ok(output) = Command::new("ps")
                .args(["-Eww", "-axo", "pid=,ppid=,pgid=,stat=,etime=,command="])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
            else {
                return Vec::new();
            };
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter_map(parse_ps_row)
                .collect()
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            Vec::new()
        }
    }

    fn listening_ports(&self, pid: u32) -> Vec<u16> {
        let Ok(output) = Command::new("lsof")
            .args(["-nP", "-a", "-p", &pid.to_string(), "-iTCP", "-sTCP:LISTEN", "-Fn"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        else {
            return Vec::new();
        };
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| line.strip_prefix('n'))
            .filter_map(|name| name.rsplit_once(':')?.1.parse().ok())
            .collect()
    }
}

/// Parses `(state, ppid, pgid, starttime)` from `/proc/<pid>/stat`.
#[cfg(target_os = "linux")]
fn read_stat(pid: u32) -> Option<(char, u32, u32, u64)> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = stat.get(stat.rfind(')')? + 1..)?;
    let mut fields = rest.split_whitespace();
    let state = fields.next()?.chars().next()?;
    let ppid = fields.next()?.parse().ok()?;
    let pgid = fields.next()?.parse().ok()?;
    // Fields 6..=21 follow pgid; starttime is field 22 overall.
    let start = fields.nth(16)?.parse().ok()?;
    Some((state, ppid, pgid, start))
}

/// Returns whether `pid` is a zombie (exited, not yet reaped). Zombies count as dead.
pub(crate) fn is_zombie(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        read_stat(pid).is_some_and(|(state, ..)| state == 'Z' || state == 'X')
    }
    #[cfg(not(target_os = "linux"))]
    {
        Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .is_ok_and(|output| {
                let text = String::from_utf8_lossy(&output.stdout);
                text.trim().starts_with(['Z', 'X'])
            })
    }
}

#[cfg(target_os = "linux")]
fn age_of(start_ticks: u64) -> u64 {
    let up = fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|text| text.split_whitespace().next()?.parse::<f64>().ok())
        .unwrap_or(0.0);
    let started = start_ticks as f64 / CLOCK_TICKS;
    (up - started).max(0.0) as u64
}

/// The caller's ancestors and own group: never a reap target, even when they carry the marker
/// (an AI running `reap` from inside an orchestrator app inherits it).
fn protected_pids(table: &[ProcEntry]) -> (Vec<u32>, Option<u32>) {
    let mut pids = Vec::new();
    let mut pid = std::process::id();
    while pid > 1 && !pids.contains(&pid) {
        pids.push(pid);
        match table.iter().find(|entry| entry.pid == pid) {
            Some(entry) => pid = entry.ppid,
            None => break,
        }
    }
    (pids, own_process_group())
}

fn same_home(value: &str, state_dir: &Path) -> bool {
    let left = Path::new(value);
    if left == state_dir {
        return true;
    }
    match (fs::canonicalize(left), fs::canonicalize(state_dir)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

impl OrchestratorHost {
    /// Lists every live process whose environment names this agent home and an orchestrator.
    ///
    /// Processes whose environment cannot be read (other users, exited) are skipped. A process
    /// with `--service` in its command line is never returned, as a second guard.
    pub fn scan_marked(&self) -> Vec<MarkedProcess> {
        let table = self.probe.list();
        let (protected, own_group) = protected_pids(&table);
        let mut found = Vec::new();
        let mut service_groups: Vec<u32> = Vec::new();
        for entry in &table {
            if !valid_pid(entry.pid) || protected.contains(&entry.pid) {
                continue;
            }
            let Some(markers) = &entry.markers else {
                continue;
            };
            let (Some(name), Some(home)) = (&markers.orchestrator, &markers.agent_home) else {
                continue;
            };
            if validate_name(name).is_err() || !same_home(home, &self.state_dir) {
                continue;
            }
            if entry.dead || own_group == Some(entry.pgid) {
                continue;
            }
            if entry.service {
                service_groups.push(entry.pgid);
                continue;
            }
            found.push(MarkedProcess {
                name: name.clone(),
                pid: entry.pid,
                pgid: entry.pgid,
                age_secs: entry.age_secs,
            });
        }
        // A `--service` process makes its whole group off limits (its children inherit the env).
        found.retain(|process| !service_groups.contains(&process.pgid));
        found.sort_by_key(|process| process.pid);
        found
    }

    /// The marked process of `name` that listens on the port `service.json` records, if any.
    pub(crate) fn find_by_port<'a>(&self, name: &str, marked: &'a [MarkedProcess]) -> Option<&'a MarkedProcess> {
        let config = self.config(name).ok().flatten()?;
        let service_json = config.service_json?;
        let port = read_service_endpoint(Path::new(&service_json))
            .ok()
            .flatten()
            .and_then(|endpoint| url_port(&endpoint.url))?;
        marked
            .iter()
            .filter(|process| process.name == name)
            .find(|process| self.probe.listening_ports(process.pid).contains(&port))
    }

    /// Keeps the process group `keep_pgid` of `name` and terminates every other marked group of
    /// the same name, then queues one session-log note naming the kept and removed pids.
    ///
    /// Only processes carrying both of this home's markers are in `marked`, so the desktop
    /// `--service` engine and unrelated processes are never candidates. Returns the removed pids.
    pub(crate) fn remove_duplicates(&self, name: &str, keep_pgid: u32, marked: &[MarkedProcess]) -> Vec<u32> {
        let doomed: Vec<(u32, u32)> = marked
            .iter()
            .filter(|process| process.name == name && process.pgid != keep_pgid)
            .map(|process| (process.pid, process.pgid))
            .collect();
        if doomed.is_empty() {
            return Vec::new();
        }
        let kept = marked
            .iter()
            .filter(|process| process.name == name && process.pgid == keep_pgid)
            .map(|process| process.pid)
            .min();
        let gone = self.terminate_marked(&doomed);
        if !gone.is_empty() {
            let kept = kept.map_or_else(|| keep_pgid.to_string(), |pid| pid.to_string());
            let removed: Vec<String> = gone.iter().map(u32::to_string).collect();
            let text = format!(
                "duplicate app process for orchestrator {name}: kept pid {kept}, removed pid {}",
                removed.join(", ")
            );
            self.pending_notes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push((name.to_owned(), text));
        }
        gone
    }

    /// Lists marked processes that no live `host.json` claim covers.
    pub fn scan_orphans(&self) -> Vec<OrphanApp> {
        let mut groups: Vec<MarkedProcess> = Vec::new();
        // One row per process group: children (a shell's `sleep`) inherit the marker.
        for process in self.scan_marked() {
            if !groups.iter().any(|seen| seen.pgid == process.pgid) {
                groups.push(process);
            }
        }
        groups
            .into_iter()
            .filter_map(|process| {
                let claim = self
                    .state(&process.name)
                    .ok()
                    .flatten()
                    .and_then(|state| state.pid.map(|pid| (pid, state.pgid.unwrap_or(pid))));
                let reason = match claim {
                    None => OrphanReason::NoHostClaim,
                    Some((pid, pgid)) if pid == process.pid || pgid == process.pgid => {
                        if process_alive(pid) {
                            return None;
                        }
                        OrphanReason::HostPidDead
                    }
                    Some((pid, _)) if !process_alive(pid) => OrphanReason::HostPidDead,
                    Some(_) => OrphanReason::ClaimedByOther,
                };
                Some(OrphanApp {
                    name: process.name,
                    pid: process.pid,
                    age_secs: process.age_secs,
                    reason,
                    pgid: process.pgid,
                })
            })
            .collect()
    }

    /// Terminates the given marked processes: group TERM when the process leads a marked
    /// group, a plain TERM otherwise, then KILL after the grace, with a bounded confirmation.
    /// Returns the pids that are confirmed gone.
    fn terminate_marked(&self, targets: &[(u32, u32)]) -> Vec<u32> {
        let leaders: Vec<u32> = targets
            .iter()
            .filter(|(pid, pgid)| pid == pgid)
            .map(|(pid, _)| *pid)
            .collect();
        let own_group = own_process_group();
        let send = |signal: &str| {
            for (pid, pgid) in targets {
                if leaders.contains(pgid) && own_group != Some(*pgid) {
                    let _ = signal_group(*pgid, signal);
                } else {
                    let _ = signal_pid(*pid, signal);
                }
            }
        };
        send("-TERM");
        let deadline = Instant::now() + self.stop_grace;
        while Instant::now() < deadline && targets.iter().any(|(pid, _)| process_alive(*pid)) {
            thread::sleep(Duration::from_millis(10));
        }
        if targets.iter().any(|(pid, _)| process_alive(*pid)) {
            send("-KILL");
            let deadline = Instant::now() + stop_kill_wait();
            while Instant::now() < deadline && targets.iter().any(|(pid, _)| process_alive(*pid)) {
                thread::sleep(Duration::from_millis(10));
            }
        }
        targets
            .iter()
            .map(|(pid, _)| *pid)
            .filter(|pid| !process_alive(*pid))
            .collect()
    }

    /// Kills every live process carrying the marker of `name` for this home. Returns the pids
    /// that were found and are confirmed gone.
    pub fn reap_marked(&self, name: &str) -> Vec<u32> {
        let targets: Vec<(u32, u32)> = self
            .scan_marked()
            .into_iter()
            .filter(|process| process.name == name)
            .map(|process| (process.pid, process.pgid))
            .collect();
        if targets.is_empty() {
            return Vec::new();
        }
        self.terminate_marked(&targets)
    }

    /// Kills the given orphans (from [`OrchestratorHost::scan_orphans`]). Returns those gone.
    pub fn reap_orphans_now(&self, orphans: &[OrphanApp]) -> Vec<OrphanApp> {
        let targets: Vec<(u32, u32)> = orphans.iter().map(|orphan| (orphan.pid, orphan.pgid)).collect();
        let gone = self.terminate_marked(&targets);
        orphans
            .iter()
            .filter(|orphan| gone.contains(&orphan.pid))
            .cloned()
            .collect()
    }

    /// Reconciles at agent startup: terminates every marked process with no live claim.
    pub fn reap_orphans(&self) -> Vec<OrphanApp> {
        let orphans = self.scan_orphans();
        if orphans.is_empty() {
            return orphans;
        }
        self.reap_orphans_now(&orphans)
    }

    /// Kills every marked process of this home, claimed or not (agent shutdown, revoke).
    pub(crate) fn reap_all_marked(&self) {
        let targets: Vec<(u32, u32)> = self
            .scan_marked()
            .into_iter()
            .map(|process| (process.pid, process.pgid))
            .collect();
        if !targets.is_empty() {
            self.terminate_marked(&targets);
        }
    }
}

fn signal_pid(pid: u32, signal: &str) -> Result<(), AgentError> {
    if !valid_pid(pid) {
        return Err(AgentError::Config("refusing to signal an invalid process".to_owned()));
    }
    Command::new("kill")
        .arg(signal)
        .arg(pid.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ps_env_parsing_keeps_a_path_with_spaces_and_the_last_occurrence() {
        let line = "/bin/opencode serve STACKSPIRIT_ORCHESTRATOR=global \
                    STACKSPIRIT_AGENT_HOME=/Users/me/Library/Application Support/stackspirit PATH=/usr/bin HOME=/Users/me";
        let markers = markers_from_ps(line);
        assert_eq!(markers.orchestrator.as_deref(), Some("global"));
        assert_eq!(
            markers.agent_home.as_deref(),
            Some("/Users/me/Library/Application Support/stackspirit")
        );
        let spoof = "x STACKSPIRIT_ORCHESTRATOR=fake STACKSPIRIT_ORCHESTRATOR=real";
        assert_eq!(markers_from_ps(spoof).orchestrator.as_deref(), Some("real"));
        assert_eq!(markers_from_ps("opencode serve PATH=/bin"), ProcMarkers::default());
        // A longer name that merely ends with the key is not the marker.
        assert_eq!(markers_from_ps("x XSTACKSPIRIT_ORCHESTRATOR=a").orchestrator, None);
    }

    #[test]
    fn ps_rows_and_elapsed_time_parse() {
        assert_eq!(parse_etime("05:07"), Some(307));
        assert_eq!(parse_etime("01:02:03"), Some(3723));
        assert_eq!(parse_etime("2-00:00:01"), Some(172_801));
        assert_eq!(parse_etime("bad"), None);
        let row =
            parse_ps_row("  412   1  412 Ss  10:00 opencode serve --service STACKSPIRIT_ORCHESTRATOR=g").expect("row");
        assert_eq!((row.pid, row.ppid, row.pgid, row.age_secs), (412, 1, 412, 600));
        assert!(row.service && !row.dead);
        let zombie = parse_ps_row("9 1 9 Z+ 00:01 (sh)").expect("row");
        assert!(zombie.dead);
    }
}
