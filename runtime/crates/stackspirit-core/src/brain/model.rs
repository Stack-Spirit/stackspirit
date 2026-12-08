//! The Brain / Hindsight model: one `provider/model` id from the same OpenCode model picker the
//! chat and the default worker/orchestrator models use, synced into the `hindsight-embed`
//! profile with zero manual `hindsight-embed configure`.
//!
//! Two layers:
//!
//! * **Direct** — providers with a standalone endpoint and API key (OpenCode Zen, DeepSeek,
//!   Gemini, OpenAI, Anthropic, OpenRouter, Groq, Ollama) are written straight into
//!   `~/.hindsight` for full API speed.
//! * **Warm session** — an OpenCode-managed model without a raw key points Hindsight at the
//!   loopback OpenAI-compatible [`shim`](super::shim) backed by a tool-less session on the
//!   already-running `opencode serve` daemon.
//!
//! Key values are read from the process environment only to be written into the 0600 profile;
//! they are never returned, logged or placed in a report (only the env var *name* is).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{brains_root, io_error};
use crate::deps::Deps;
use crate::error::CoreError;

/// The model OpenCode ships free through Zen; the default when nothing else is chosen.
pub const DEFAULT_BRAIN_MODEL: &str = "opencode/big-pickle";

/// First line of every file StackSpirit writes under `~/.hindsight`.
pub const MANAGED_MARKER: &str = "# managed-by: stackspirit (brain model sync)";

/// Name of the Hindsight profile StackSpirit owns.
pub const PROFILE_NAME: &str = "stackspirit";

/// What the Brain does about the semantic graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum BrainModelChoice {
    /// Hindsight runs on `model` (`provider/model`, as the OpenCode picker names it).
    Hindsight {
        /// `provider/model`.
        model: String,
    },
    /// The user opted out of any provider: hot tier and local index only, no semantic graph.
    LocalOnly,
}

/// A parsed `provider/model` id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRef {
    /// Provider id (`opencode`, `deepseek`, ...).
    pub provider: String,
    /// Model id within the provider.
    pub model: String,
}

impl ModelRef {
    /// Parses `provider/model`; the model part may itself contain `/` (OpenRouter).
    pub fn parse(text: &str) -> Result<Self, CoreError> {
        let text = text.trim();
        let text = text.split('#').next().unwrap_or(text);
        match text.split_once('/') {
            Some((provider, model))
                if !provider.is_empty()
                    && !model.is_empty()
                    && provider
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                    && !model.chars().any(char::is_whitespace) =>
            {
                Ok(Self {
                    provider: provider.to_ascii_lowercase(),
                    model: model.to_owned(),
                })
            }
            _ => Err(CoreError::Invalid(format!(
                "invalid Brain model `{text}`: use `provider/model` from the OpenCode model picker"
            ))),
        }
    }
}

/// How one provider is wired into Hindsight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderWiring {
    /// Provider id as the OpenCode picker names it.
    pub id: &'static str,
    /// `HINDSIGHT_API_LLM_PROVIDER` value.
    pub hindsight_provider: &'static str,
    /// `HINDSIGHT_API_LLM_BASE_URL`, when the provider is OpenAI-compatible at a custom URL.
    pub base_url: Option<&'static str>,
    /// Environment variable holding the key; `None` for a keyless local provider.
    pub key_env: Option<&'static str>,
}

/// Providers with a direct endpoint, in documentation order.
pub const DIRECT_PROVIDERS: &[ProviderWiring] = &[
    ProviderWiring {
        id: "opencode",
        hindsight_provider: "openai",
        base_url: Some("https://opencode.ai/zen/v1"),
        key_env: Some("OPENCODE_API_KEY"),
    },
    ProviderWiring {
        id: "deepseek",
        hindsight_provider: "openai",
        base_url: Some("https://api.deepseek.com/v1"),
        key_env: Some("DEEPSEEK_API_KEY"),
    },
    ProviderWiring {
        id: "google",
        hindsight_provider: "gemini",
        base_url: None,
        key_env: Some("GEMINI_API_KEY"),
    },
    ProviderWiring {
        id: "openai",
        hindsight_provider: "openai",
        base_url: None,
        key_env: Some("OPENAI_API_KEY"),
    },
    ProviderWiring {
        id: "anthropic",
        hindsight_provider: "anthropic",
        base_url: None,
        key_env: Some("ANTHROPIC_API_KEY"),
    },
    ProviderWiring {
        id: "openrouter",
        hindsight_provider: "openai",
        base_url: Some("https://openrouter.ai/api/v1"),
        key_env: Some("OPENROUTER_API_KEY"),
    },
    ProviderWiring {
        id: "groq",
        hindsight_provider: "groq",
        base_url: None,
        key_env: Some("GROQ_API_KEY"),
    },
    ProviderWiring {
        id: "ollama",
        hindsight_provider: "ollama",
        base_url: Some("http://127.0.0.1:11434/v1"),
        key_env: None,
    },
];

/// Looks up the direct wiring for a provider id (`gemini` is accepted for `google`).
pub fn wiring_for(provider: &str) -> Option<&'static ProviderWiring> {
    let provider = if provider == "gemini" { "google" } else { provider };
    DIRECT_PROVIDERS.iter().find(|wiring| wiring.id == provider)
}

/// Where a Hindsight profile got its LLM from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "layer", rename_all = "snake_case")]
pub enum SyncLayer {
    /// Provider endpoint and key written directly.
    Direct {
        /// Provider id.
        provider: String,
        /// Name (never value) of the env var the key came from; `None` for keyless Ollama.
        key_env: Option<String>,
    },
    /// Loopback shim over a warm `opencode serve` session.
    WarmSession {
        /// Loopback `/v1` URL of the shim.
        shim_url: String,
    },
}

/// The result of one profile sync.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SyncOutcome {
    /// `provider/model` that is now active.
    pub model: String,
    /// Which layer was used.
    pub layer: SyncLayer,
    /// Files written (paths only).
    pub files: Vec<String>,
}

/// The shim endpoint a warm-session sync points Hindsight at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShimEndpoint {
    /// Loopback base URL, e.g. `http://127.0.0.1:41800/v1`.
    pub base_url: String,
    /// Bearer token the shim accepts (random, per install; loopback only).
    pub token: String,
}

/// Path of the persisted choice.
pub fn config_path(deps: &Deps) -> PathBuf {
    brains_root(&deps.paths).join("model.json")
}

/// Path of the shim endpoint file the shim writes when it starts.
pub fn shim_endpoint_path(deps: &Deps) -> PathBuf {
    brains_root(&deps.paths).join("shim.json")
}

/// Reads the saved choice, if any.
pub fn read_choice(deps: &Deps) -> Result<Option<BrainModelChoice>, CoreError> {
    let path = config_path(deps);
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|error| CoreError::Invalid(format!("{}: {error}", path.display()))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_error(&path, error)),
    }
}

/// Saves the choice.
pub fn write_choice(deps: &Deps, choice: &BrainModelChoice) -> Result<(), CoreError> {
    let text = serde_json::to_string_pretty(choice).map_err(|error| CoreError::Invalid(error.to_string()))?;
    let path = config_path(deps);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, format!("{text}\n")).map_err(|error| io_error(&tmp, error))?;
    std::fs::rename(&tmp, &path).map_err(|error| io_error(&path, error))
}

/// Reads the shim endpoint written by a running shim.
pub fn read_shim_endpoint(deps: &Deps) -> Option<ShimEndpoint> {
    let text = std::fs::read_to_string(shim_endpoint_path(deps)).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some(ShimEndpoint {
        base_url: value.get("base_url")?.as_str()?.to_owned(),
        token: value.get("token")?.as_str()?.to_owned(),
    })
}

/// Picks the default model from the models the OpenCode picker lists: the first free/included
/// one (Zen), else [`DEFAULT_BRAIN_MODEL`]. `available` holds `provider/model` ids.
pub fn default_model(available: &[String]) -> String {
    available
        .iter()
        .find(|id| id.starts_with("opencode/"))
        .cloned()
        .unwrap_or_else(|| DEFAULT_BRAIN_MODEL.to_owned())
}

/// Resolves a key value; the default reads the process environment.
pub type KeyLookup<'a> = &'a dyn Fn(&str) -> Option<String>;

/// The process-environment [`KeyLookup`].
pub fn env_key(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.trim().is_empty())
}

/// Resolves a provider key from the process environment, then the StackSpirit secrets vault.
///
/// Callers look up by secret *name*; a vault read failure or an invalid name is treated as
/// "not available" and never surfaces a value or file contents.
pub fn env_or_vault_key(deps: &Deps, name: &str) -> Option<String> {
    if let Some(value) = env_key(name) {
        return Some(value);
    }
    let secret = stackspirit_protocol::SecretName::parse(name).ok()?;
    crate::vault::read_value_for_exec(deps, &secret)
        .ok()
        .flatten()
        .filter(|value| !value.trim().is_empty())
}

fn profile_files(hindsight_dir: &Path) -> (PathBuf, PathBuf) {
    (
        hindsight_dir.join("profiles").join(format!("{PROFILE_NAME}.env")),
        hindsight_dir.join("embed"),
    )
}

fn render_env(model: &str, provider: &str, base_url: Option<&str>, key: Option<&str>) -> String {
    let mut out = format!("{MANAGED_MARKER}\n");
    out.push_str(&format!("HINDSIGHT_API_LLM_PROVIDER={provider}\n"));
    out.push_str(&format!("HINDSIGHT_API_LLM_MODEL={model}\n"));
    if let Some(url) = base_url {
        out.push_str(&format!("HINDSIGHT_API_LLM_BASE_URL={url}\n"));
    }
    if let Some(key) = key {
        out.push_str(&format!("HINDSIGHT_API_LLM_API_KEY={key}\n"));
    }
    out
}

fn write_private(path: &Path, text: &str) -> Result<(), CoreError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
    }
    let tmp = path.with_extension("env.tmp");
    std::fs::write(&tmp, text).map_err(|error| io_error(&tmp, error))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))
            .map_err(|error| io_error(&tmp, error))?;
    }
    std::fs::rename(&tmp, path).map_err(|error| io_error(path, error))
}

/// True when `path` is absent or carries [`MANAGED_MARKER`] (so StackSpirit may overwrite it).
fn is_ours(path: &Path) -> bool {
    match std::fs::read_to_string(path) {
        Ok(text) => text.starts_with(MANAGED_MARKER),
        Err(_) => !path.exists(),
    }
}

/// Writes the Hindsight profile for `model`.
///
/// Direct providers need their key (`keys`); an OpenCode model with no key — or any provider
/// without direct wiring — uses the warm-session shim, which needs `shim`. A hand-made
/// `~/.hindsight/embed` is never overwritten.
pub fn sync_profile(
    hindsight_dir: &Path,
    model: &ModelRef,
    keys: KeyLookup<'_>,
    shim: Option<&ShimEndpoint>,
) -> Result<SyncOutcome, CoreError> {
    let (profile, active) = profile_files(hindsight_dir);
    let id = format!("{}/{}", model.provider, model.model);
    let direct = wiring_for(&model.provider).and_then(|wiring| match wiring.key_env {
        None => Some((wiring, None)),
        Some(name) => keys(name).map(|value| (wiring, Some(value))),
    });
    let (text, layer) = match direct {
        Some((wiring, key)) => (
            render_env(&model.model, wiring.hindsight_provider, wiring.base_url, key.as_deref()),
            SyncLayer::Direct {
                provider: wiring.id.to_owned(),
                key_env: wiring.key_env.map(str::to_owned),
            },
        ),
        None => {
            let shim = shim.ok_or_else(|| {
                CoreError::Invalid(format!(
                    "`{id}` has no standalone API key: start the warm-session shim (`stackspirit brain shim`) \
                     or set the provider key"
                ))
            })?;
            (
                render_env(&id, "openai", Some(&shim.base_url), Some(&shim.token)),
                SyncLayer::WarmSession {
                    shim_url: shim.base_url.clone(),
                },
            )
        }
    };
    write_private(&profile, &text)?;
    let mut files = vec![profile.display().to_string()];
    if is_ours(&active) {
        write_private(&active, &text)?;
        files.push(active.display().to_string());
    }
    Ok(SyncOutcome {
        model: id,
        layer,
        files,
    })
}

/// Removes the profile files StackSpirit wrote (Local-Only opt-out). Hand-made files stay.
pub fn clear_profile(hindsight_dir: &Path) -> Result<Vec<String>, CoreError> {
    let (profile, active) = profile_files(hindsight_dir);
    let mut removed = Vec::new();
    for path in [profile, active] {
        if path.is_file() && is_ours(&path) {
            std::fs::remove_file(&path).map_err(|error| io_error(&path, error))?;
            removed.push(path.display().to_string());
        }
    }
    Ok(removed)
}

/// Saves `choice` and syncs the Hindsight profile to it. `Local-Only` removes the managed profile.
pub fn apply_choice(
    deps: &Deps,
    hindsight_dir: &Path,
    choice: &BrainModelChoice,
    keys: KeyLookup<'_>,
) -> Result<Option<SyncOutcome>, CoreError> {
    let outcome = match choice {
        BrainModelChoice::LocalOnly => {
            clear_profile(hindsight_dir)?;
            None
        }
        BrainModelChoice::Hindsight { model } => {
            let model = ModelRef::parse(model)?;
            let shim = read_shim_endpoint(deps);
            Some(sync_profile(hindsight_dir, &model, keys, shim.as_ref())?)
        }
    };
    write_choice(deps, choice)?;
    Ok(outcome)
}
