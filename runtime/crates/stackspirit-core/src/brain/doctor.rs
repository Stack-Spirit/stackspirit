//! `stackspirit brain doctor`: is Hindsight active, and the one-command repair.

use std::path::{Path, PathBuf};

use serde::Serialize;

use super::model::{self, BrainModelChoice, KeyLookup, ModelRef, SyncOutcome};
use super::service::Brain;
use super::sidecar::{Sidecar, env_home};
use crate::error::CoreError;

/// One doctor check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DoctorCheck {
    /// Stable check name.
    pub name: String,
    /// Whether it passed.
    pub ok: bool,
    /// Human detail (never a secret).
    pub detail: String,
}

/// The doctor result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DoctorReport {
    /// `hindsight` (active), `local_only` (opted out) or `degraded` (fail-open to the local index).
    pub status: String,
    /// The saved Brain model choice, as text (`provider/model` or `local-only`).
    pub model: Option<String>,
    /// Every check.
    pub checks: Vec<DoctorCheck>,
    /// The single command that repairs the failures, when any.
    pub repair: Option<String>,
    /// What `--repair` did, when it ran.
    pub repaired: Vec<String>,
}

fn check(name: &str, ok: bool, detail: impl Into<String>) -> DoctorCheck {
    DoctorCheck {
        name: name.to_owned(),
        ok,
        detail: detail.into(),
    }
}

fn shim_listening(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://127.0.0.1:") else {
        return false;
    };
    let port = rest.split('/').next().and_then(|p| p.parse::<u16>().ok());
    port.is_some_and(|port| {
        std::net::TcpStream::connect_timeout(
            &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
            std::time::Duration::from_millis(500),
        )
        .is_ok()
    })
}

impl Brain<'_> {
    /// Diagnoses Hindsight; with `repair`, installs what is missing and re-syncs the profile.
    pub fn doctor(&self, repair: bool, keys: KeyLookup<'_>) -> Result<DoctorReport, CoreError> {
        let dir = env_home().map(|home| home.join(".hindsight"));
        self.doctor_in(dir.as_deref(), repair, keys)
    }

    /// [`Self::doctor`] with an explicit `~/.hindsight` directory (hermetic tests).
    pub fn doctor_in(
        &self,
        hindsight_dir: Option<&Path>,
        repair: bool,
        keys: KeyLookup<'_>,
    ) -> Result<DoctorReport, CoreError> {
        let mut repaired = Vec::new();
        let choice = model::read_choice(self.deps())?;
        if matches!(choice, Some(BrainModelChoice::LocalOnly)) {
            return Ok(DoctorReport {
                status: "local_only".to_owned(),
                model: Some("local-only".to_owned()),
                checks: vec![check(
                    "mode",
                    true,
                    "Local-Only Brain: hot tier and local index, no semantic graph (opted out)",
                )],
                repair: None,
                repaired,
            });
        }
        let sidecar = Sidecar::new(self.deps());
        if repair && (!sidecar.state().is_installed() || !sidecar.cli_available()) {
            match sidecar.install() {
                Ok(_) => repaired.push("installed hindsight-embed and hindsight-cli".to_owned()),
                Err(error) => repaired.push(format!("install failed: {}", error.0)),
            }
        }
        let wanted = match &choice {
            Some(BrainModelChoice::Hindsight { model }) => Some(model.clone()),
            _ => None,
        };
        if repair && let Some(dir) = hindsight_dir {
            let model = wanted.clone().unwrap_or_else(|| model::DEFAULT_BRAIN_MODEL.to_owned());
            match self.apply_model(dir, &model, keys) {
                Ok(outcome) => repaired.push(format!("synced the Hindsight profile to {}", outcome.model)),
                Err(error) => repaired.push(format!("profile sync failed: {error}")),
            }
        }
        let mut checks = Vec::new();
        let installed = sidecar.state();
        checks.push(check(
            "hindsight-embed",
            installed.is_installed(),
            match &installed {
                super::sidecar::HindsightState::Installed { version } => version.clone(),
                super::sidecar::HindsightState::NotInstalled => "not installed".to_owned(),
            },
        ));
        checks.push(check("hindsight-cli", sidecar.cli_available(), "the `hindsight` CLI"));
        let model_now = model::read_choice(self.deps())?;
        checks.push(check(
            "brain-model",
            matches!(model_now, Some(BrainModelChoice::Hindsight { .. })),
            match &model_now {
                Some(BrainModelChoice::Hindsight { model }) => model.clone(),
                _ => "no Brain model selected".to_owned(),
            },
        ));
        let profile = hindsight_dir.map(|dir| dir.join("profiles").join(format!("{}.env", model::PROFILE_NAME)));
        let profile_text = profile.as_ref().and_then(|path| std::fs::read_to_string(path).ok());
        checks.push(check(
            "profile",
            profile_text.is_some() || sidecar.profile_configured(),
            if profile_text.is_some() {
                "StackSpirit-managed Hindsight profile present".to_owned()
            } else {
                "no managed profile".to_owned()
            },
        ));
        if let Some(text) = &profile_text
            && let Some(url) = text
                .lines()
                .find_map(|line| line.strip_prefix("HINDSIGHT_API_LLM_BASE_URL="))
            && url.starts_with("http://127.0.0.1:")
        {
            let up = shim_listening(url);
            checks.push(check(
                "warm-session-shim",
                up,
                if up {
                    format!("listening at {url}")
                } else {
                    "not listening: run `stackspirit brain shim`".to_owned()
                },
            ));
        }
        let ok = checks.iter().all(|c| c.ok);
        Ok(DoctorReport {
            status: if ok { "hindsight" } else { "degraded" }.to_owned(),
            model: model_now.map(|choice| match choice {
                BrainModelChoice::Hindsight { model } => model,
                BrainModelChoice::LocalOnly => "local-only".to_owned(),
            }),
            repair: (!ok).then(|| "stackspirit brain doctor --repair".to_owned()),
            checks,
            repaired,
        })
    }

    /// Selects `model` (`provider/model`), saves the choice and syncs the Hindsight profile.
    pub fn apply_model(
        &self,
        hindsight_dir: &Path,
        model: &str,
        keys: KeyLookup<'_>,
    ) -> Result<SyncOutcome, CoreError> {
        let parsed = ModelRef::parse(model)?;
        let choice = BrainModelChoice::Hindsight {
            model: format!("{}/{}", parsed.provider, parsed.model),
        };
        model::apply_choice(self.deps(), hindsight_dir, &choice, keys)?
            .ok_or_else(|| CoreError::Invalid("model sync produced no profile".to_owned()))
    }

    /// Opts out of any provider: Local-Only Brain.
    pub fn use_local_only(&self, hindsight_dir: &Path) -> Result<(), CoreError> {
        model::apply_choice(self.deps(), hindsight_dir, &BrainModelChoice::LocalOnly, &|_| None).map(|_| ())
    }

    /// The `~/.hindsight` directory for the process home.
    pub fn default_hindsight_dir() -> Option<PathBuf> {
        env_home().map(|home| home.join(".hindsight"))
    }
}
