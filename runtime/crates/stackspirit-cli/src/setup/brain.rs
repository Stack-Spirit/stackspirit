//! The Brain / Hindsight model step of `stackspirit setup`.
//!
//! The model is chosen with the same OpenCode model picker as chat and the default worker and
//! orchestrator models (default: OpenCode's free Zen model); the Hindsight profile is synced
//! automatically, so there is no manual `hindsight-embed configure`. The Local-Only Brain is the
//! explicit opt-out.

use super::{SetupHandoff, SetupPhase};

/// The setup phase and hand-off that select the Brain model and sync Hindsight.
///
/// `transit` wraps an argv for the target (SSH hop) exactly as `build_plan` does for its other
/// phases. Pass `local_only` to record the opt-out instead of syncing a provider.
pub fn brain_phase(
    stackspirit_bin: &str,
    stackspirit_home: &str,
    model: Option<&str>,
    local_only: bool,
    transit: &dyn Fn(Vec<String>) -> Vec<String>,
) -> (SetupPhase, SetupHandoff) {
    let base = |tail: &[&str]| {
        let mut argv = vec![
            stackspirit_bin.to_owned(),
            "--home".to_owned(),
            stackspirit_home.to_owned(),
            "brain".to_owned(),
        ];
        argv.extend(tail.iter().map(|part| (*part).to_owned()));
        transit(argv)
    };
    let select = if local_only {
        base(&["model", "local-only"])
    } else if let Some(model) = model {
        base(&["model", "set", model])
    } else {
        base(&["model", "default"])
    };
    let mut commands = vec![select];
    if !local_only {
        commands.push(base(&["doctor", "--repair"]));
    }
    let phase = SetupPhase {
        id: "brain".to_owned(),
        title: if local_only {
            "Use the Local-Only Brain (no semantic graph)".to_owned()
        } else {
            "Select the Brain (Hindsight) model and sync its profile".to_owned()
        },
        commands,
        files: vec![
            format!("{stackspirit_home}/brains/model.json"),
            "~/.hindsight/profiles/stackspirit.env".to_owned(),
        ],
        requires: if local_only {
            Vec::new()
        } else {
            vec!["network".to_owned()]
        },
        idempotent: true,
    };
    let handoff = SetupHandoff {
        phase: "brain".to_owned(),
        kind: "owner-answer".to_owned(),
        prompt: "Offer the owner the Brain model choice: any model from the OpenCode model picker \
                 (`stackspirit brain model set provider/model`), the default free OpenCode model, or the \
                 Local-Only Brain (`stackspirit brain model local-only`: hot tier and local index only, no \
                 semantic graph)."
            .to_owned(),
    };
    (phase, handoff)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ssh(argv: Vec<String>) -> Vec<String> {
        let mut out = vec!["ssh".to_owned(), "home".to_owned()];
        out.extend(argv);
        out
    }

    #[test]
    fn default_phase_selects_the_default_model_then_repairs() {
        let (phase, handoff) = brain_phase("stackspirit", "/h", None, false, &ssh);
        assert_eq!(phase.id, "brain");
        assert!(phase.commands[0].ends_with(&["model".to_owned(), "default".to_owned()]));
        assert!(phase.commands[1].ends_with(&["doctor".to_owned(), "--repair".to_owned()]));
        assert!(handoff.prompt.contains("Local-Only"));
    }

    #[test]
    fn explicit_model_and_local_only_are_distinct() {
        let (set, _) = brain_phase("stackspirit", "/h", Some("deepseek/deepseek-chat"), false, &ssh);
        assert!(set.commands[0].contains(&"deepseek/deepseek-chat".to_owned()));
        let (local, _) = brain_phase("stackspirit", "/h", None, true, &ssh);
        assert_eq!(local.commands.len(), 1);
        assert!(local.commands[0].contains(&"local-only".to_owned()));
        assert!(local.requires.is_empty());
    }
}
