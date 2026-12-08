//! Project binding of the app-side session, and the `doctor` report.
//!
//! The orchestrator's project checkout (from the node path map) is the app's working directory
//! and the directory of its native session. This module verifies and repairs the second part
//! and reports both as safe facts. Nothing here prints a token, a socket path or a key.

use std::os::unix::net::UnixStream;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use super::*;
use crate::session_discovery;

/// Private file that carries a pending re-home note from the start worker to the client.
pub const ORCHESTRATOR_REHOME_FILE: &str = "native-rehome.json";

/// Mirror lag, in seconds, above which the doctor says what to check.
const MIRROR_LAG_WARN_SECS: u64 = 120;

/// The app-side session changed because the recorded one did not live in the checkout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeRehome {
    /// Previously recorded native session id, when there was one.
    pub from: Option<String>,
    /// Native session id now bound to the project checkout.
    pub to: String,
    /// Project whose checkout the session now lives in.
    pub project: String,
}

impl NativeRehome {
    /// The durable-log note text. It names ids and the project, never a path.
    pub fn note_text(&self) -> String {
        match &self.from {
            Some(from) => format!(
                "re-homed the app session: {from} did not live in the {} checkout, now using {}",
                self.project, self.to
            ),
            None => format!("bound a new app session {} in the {} checkout", self.to, self.project),
        }
    }
}

/// Safe facts about one orchestrator's workspace and home access.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OrchestratorDoctor {
    /// Orchestrator name.
    pub name: String,
    /// Bound project, or `None` for a project-less orchestrator.
    pub project: Option<String>,
    /// Whether the mapped checkout exists. `None` without a project.
    pub checkout_present: Option<bool>,
    /// Whether the recorded working directory is the mapped checkout. `None` without a project.
    pub working_dir_matches_checkout: Option<bool>,
    /// Whether an app-side session id is known.
    pub native_session_id_present: bool,
    /// Whether that session's recorded directory is the checkout. `None` without a project;
    /// `false` also covers "could not be verified".
    pub native_session_directory_matches_checkout: Option<bool>,
    /// Whether the MCP command in `opencode.json` resolves on this node. `None` for apps
    /// without an `opencode.json`.
    pub mcp_command_resolves: Option<bool>,
    /// Whether the agent socket accepts a connection.
    pub agent_socket_reachable: bool,
    /// Whether a paired surface is bound.
    pub surface_bound: bool,
    /// Seconds since the bridge last recorded an event, when it ever did.
    pub last_event_age_secs: Option<u64>,
    /// Whether this node mirrors the orchestrator's turns to the home: an opencode app with a
    /// paired surface and a wired bridge.
    pub mirror_enabled: bool,
    /// Seconds the home is behind the local mirror: `0` when caught up, otherwise the time
    /// since it last accepted a frame. `None` when the mirror is not enabled.
    pub mirror_lag_secs: Option<u64>,
}

impl OrchestratorDoctor {
    /// What to fix, one plain sentence per problem; empty when everything checks out.
    pub fn fixes(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.project.is_some() {
            if self.checkout_present == Some(false) {
                out.push("the project has no checkout on this node: map it with `stackspirit agent paths add --project <checkout> --allow <path>`".to_owned());
            }
            if self.working_dir_matches_checkout == Some(false) {
                out.push(
                    "the app's working directory is not the project checkout: run `orchestrator resume` to re-bind it"
                        .to_owned(),
                );
            }
            if self.native_session_directory_matches_checkout == Some(false) {
                out.push("the app session is not in the project checkout (or could not be verified): resume the orchestrator to re-home it".to_owned());
            }
        }
        if !self.native_session_id_present {
            out.push("no app session is known yet: start or resume the orchestrator and send one message".to_owned());
        }
        if self.mcp_command_resolves == Some(false) {
            out.push("the MCP command in opencode.json is not installed on this node: install `stackspirit` (or `stackspirit`) on PATH, then resume".to_owned());
        }
        if !self.agent_socket_reachable {
            out.push("the agent socket is not reachable: start `stackspirit agent run`".to_owned());
        }
        if !self.surface_bound {
            out.push("no surface is paired: pair a surface for this orchestrator".to_owned());
        }
        if self.mirror_lag_secs.is_some_and(|lag| lag > MIRROR_LAG_WARN_SECS) {
            out.push("the home is behind the local mirror: check `stackspirit agent doctor` and the connection to the home; nothing is lost, frames are spooled".to_owned());
        }
        out
    }
}

impl OrchestratorHost {
    /// Returns the node's checkout for `project`, read from the agent's path map.
    pub fn project_checkout(&self, project: &ProjectName) -> Option<PathBuf> {
        let config = AgentConfig::load(&self.state_dir).ok()?;
        config.path_map(project).map(|map| PathBuf::from(&map.local_root))
    }

    /// Loopback port and `Authorization` header of a live opencode host.
    pub(super) fn loopback_access(&self, config: &OrchestratorConfig) -> Option<(u16, String)> {
        let service_json = config.service_json.as_deref()?;
        let service = read_service_endpoint(Path::new(service_json)).ok().flatten()?;
        let port = url_port(&service.url).filter(|_| is_loopback_url(&service.url))?;
        let header = format!(
            "Basic {}",
            crate::bridge::base64_encode(format!("{}:{}", service.auth.username, service.auth.password).as_bytes())
        );
        Some((port, header))
    }

    fn recorded_native_session(&self, name: &str, config: &OrchestratorConfig) -> Option<String> {
        config
            .service_json
            .as_deref()
            .and_then(|path| read_service_endpoint(Path::new(path)).ok().flatten())
            .and_then(|service| service.native_session_id)
            .filter(|id| !id.trim().is_empty())
            .or_else(|| read_native_session_id(&self.state_dir, name).ok().flatten())
    }

    /// Makes sure a live project-bound opencode host's native session lives in the checkout.
    ///
    /// The recorded session is kept only when its directory is the checkout. Otherwise the
    /// latest session already in the checkout is reused, else a new one is created there.
    /// The new id is written to `native-session.json` and a [`NativeRehome`] is queued for the
    /// durable log. `Ok(None)` means nothing changed: no project, not opencode, the list
    /// could not be read, or the recorded session was already right.
    pub fn bind_native_session(&self, name: &str) -> Result<Option<NativeRehome>, OrchestratorError> {
        validate_name(name)?;
        let Some(config) = self.config(name)? else {
            return Ok(None);
        };
        let (Some(project), true) = (config.project.clone(), config.app == OrchestratorApp::Opencode) else {
            return Ok(None);
        };
        let Some(checkout) = config.working_dir.as_deref().map(PathBuf::from) else {
            return Ok(None);
        };
        let Some((port, header)) = self.loopback_access(&config) else {
            return Ok(None);
        };
        let recorded = self.recorded_native_session(name, &config);
        if let Some(id) = recorded.as_deref() {
            match session_discovery::session_directory(port, Some(&header), id) {
                Ok(Some(dir)) if session_discovery::directory_matches(&dir, &checkout) => {
                    let _ = write_native_session_file(&Self::native_session_path(&self.state_dir, name)?, id);
                    return Ok(None);
                }
                Ok(_) => {}
                // The list could not be read: nothing can be said, so nothing is replaced.
                Err(()) => return Ok(None),
            }
        }
        let target = match session_discovery::discover_native_session_in(port, Some(&header), &checkout) {
            Ok(Some(found)) => found,
            Ok(None) => match session_discovery::create_native_session(port, Some(&header), &checkout, name) {
                Some(created) => created,
                None => return Ok(None),
            },
            Err(()) => return Ok(None),
        };
        if recorded.as_deref() == Some(target.as_str()) {
            return Ok(None);
        }
        write_native_session_file(&Self::native_session_path(&self.state_dir, name)?, &target)
            .map_err(|_| config_error("the local native session hint could not be written"))?;
        let rehome = NativeRehome {
            from: recorded,
            to: target,
            project: project.to_string(),
        };
        let bytes = serde_json::to_vec(&rehome).map_err(|_| config_error("the re-home note could not be encoded"))?;
        write_atomic_private(
            &Self::dir(&self.state_dir, name)?.join(ORCHESTRATOR_REHOME_FILE),
            &bytes,
        )
        .map_err(|_| config_error("the re-home note could not be written"))?;
        Ok(Some(rehome))
    }

    /// Reads and removes the pending re-home note, when one is queued.
    pub fn take_native_rehome(&self, name: &str) -> Option<NativeRehome> {
        let path = Self::dir(&self.state_dir, name).ok()?.join(ORCHESTRATOR_REHOME_FILE);
        let rehome = serde_json::from_slice(&fs::read(&path).ok()?).ok();
        let _ = fs::remove_file(&path);
        rehome
    }

    /// Reports safe facts about one orchestrator. It never starts, stops or changes anything.
    pub fn doctor(&self, name: &str) -> Result<OrchestratorDoctor, OrchestratorError> {
        validate_name(name)?;
        let config = self.config(name)?.ok_or_else(|| {
            OrchestratorError::new(
                "not_found",
                format!("there is no local record for orchestrator {name}"),
                false,
            )
        })?;
        let checkout = config
            .project
            .as_ref()
            .and_then(|project| self.project_checkout(project));
        let has_project = config.project.is_some();
        let checkout_present = has_project.then(|| checkout.as_deref().is_some_and(Path::is_dir));
        let working_dir_matches_checkout =
            has_project.then(|| match (config.working_dir.as_deref(), checkout.as_deref()) {
                (Some(working), Some(checkout)) => {
                    let working = Path::new(working);
                    working == checkout
                        || matches!((fs::canonicalize(working), fs::canonicalize(checkout)), (Ok(a), Ok(b)) if a == b)
                }
                _ => false,
            });
        let native = self.recorded_native_session(name, &config);
        let directory_matches = has_project.then(|| {
            let (Some(id), Some(checkout), Some((port, header))) =
                (native.as_deref(), checkout.as_deref(), self.loopback_access(&config))
            else {
                return false;
            };
            matches!(
                session_discovery::session_directory(port, Some(&header), id),
                Ok(Some(dir)) if session_discovery::directory_matches(&dir, checkout)
            )
        });
        let dir = Self::dir(&self.state_dir, name)?;
        let mcp_command_resolves = (config.app == OrchestratorApp::Opencode).then(|| {
            let first = fs::read(dir.join(ORCHESTRATOR_OPENCODE_FILE))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                .and_then(|value| {
                    value
                        .get("mcp")?
                        .as_object()?
                        .values()
                        .find_map(|server| server.get("command")?.get(0)?.as_str().map(str::to_owned))
                });
            first.is_some_and(|program| {
                let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
                    .map(|path| std::env::split_paths(&path).collect())
                    .unwrap_or_default();
                dirs.extend(app_search_dirs(std::env::var_os("HOME").as_deref().map(Path::new)));
                if program.contains('/') {
                    is_executable_file(Path::new(&program))
                } else {
                    dirs.iter().any(|dir| is_executable_file(&dir.join(&program)))
                }
            })
        });
        let agent_socket_reachable = UnixStream::connect(self.state_dir.join(AGENT_SOCKET_FILE)).is_ok();
        let binding = self.resolve_current_binding(name).ok().flatten();
        let last_event_age_secs = binding.as_ref().and_then(|binding| {
            let mirror = self
                .state_dir
                .join(crate::bridge::BRIDGE_DIR)
                .join(&binding.surface.0)
                .join(crate::bridge::MIRROR_FILE);
            let modified = fs::metadata(mirror).and_then(|meta| meta.modified()).ok()?;
            SystemTime::now().duration_since(modified).ok().map(|age| age.as_secs())
        });
        let mirror = binding
            .as_ref()
            .filter(|_| config.app == OrchestratorApp::Opencode)
            .and_then(|binding| crate::bridge::mirror_status(&self.state_dir, &binding.surface));
        Ok(OrchestratorDoctor {
            name: name.to_owned(),
            project: config.project.as_ref().map(ToString::to_string),
            checkout_present,
            working_dir_matches_checkout,
            native_session_id_present: native.is_some(),
            native_session_directory_matches_checkout: directory_matches,
            mcp_command_resolves,
            agent_socket_reachable,
            surface_bound: binding.is_some(),
            last_event_age_secs,
            mirror_enabled: mirror.is_some(),
            mirror_lag_secs: mirror.map(|status| status.lag_secs),
        })
    }
}
