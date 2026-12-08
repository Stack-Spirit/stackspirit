//! The chat/takeover affordance states the right continuity sentence per harness.

use spirit_core::harnesses::{
    ContinuityAffordance, ContinuityLevel, HarnessContinuity, builtin_harnesses,
    mcp_client_continuity,
};

fn builtin_tiers(id: &str) -> Vec<HarnessContinuity> {
    builtin_harnesses()
        .into_iter()
        .find(|manifest| manifest.id == id)
        .expect("built-in")
        .continuity
}

#[test]
fn opencode_continues_natively() {
    let a = ContinuityAffordance::for_tiers(&builtin_tiers("opencode"));
    assert_eq!(a.level, ContinuityLevel::Native);
    assert_eq!(a.label, "Continues natively");
}

#[test]
fn claude_code_continues_natively() {
    let a = ContinuityAffordance::for_tiers(&builtin_tiers("claude-code"));
    assert_eq!(a.level, ContinuityLevel::Native);
    assert_eq!(a.label, "Continues natively");
}

#[test]
fn claude_desktop_continues_with_context_never_natively() {
    let tiers = mcp_client_continuity("claude-desktop");
    assert_eq!(tiers, [HarnessContinuity::McpBridge]);
    let a = ContinuityAffordance::for_tiers(&tiers);
    assert_eq!(a.level, ContinuityLevel::WithContext);
    assert_eq!(a.label, "Continues with context");
}

#[test]
fn capsule_only_harness_starts_a_new_conversation() {
    let a = ContinuityAffordance::for_tiers(&builtin_tiers("goose"));
    assert_eq!(a.level, ContinuityLevel::NewWithContext);
    assert_eq!(a.label, "New conversation with context");
}

#[test]
fn no_tier_is_display_only() {
    let a = ContinuityAffordance::for_tiers(&[]);
    assert_eq!(a.level, ContinuityLevel::DisplayOnly);
    assert_eq!(a.label, "History only");
    assert!(mcp_client_continuity("unknown-client").is_empty());
}

#[test]
fn only_native_resume_may_claim_native() {
    use HarnessContinuity::{CapsuleSeed, McpBridge, TranscriptRead};
    for tiers in [
        vec![TranscriptRead],
        vec![McpBridge],
        vec![CapsuleSeed],
        vec![TranscriptRead, CapsuleSeed, McpBridge],
    ] {
        assert_ne!(
            ContinuityAffordance::for_tiers(&tiers).level,
            ContinuityLevel::Native
        );
    }
}
