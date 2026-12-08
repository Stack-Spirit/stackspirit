//! Take over / resume / release command building and reply parsing. Hermetic.

use spirit_core::terminal::{HandoffAction, handoff_argv, handoff_local_spec, parse_handoff};

#[test]
fn builds_the_documented_commands() {
    for (action, word) in [
        (HandoffAction::TakeOver, "takeover"),
        (HandoffAction::Resume, "resume"),
        (HandoffAction::Release, "release"),
    ] {
        assert_eq!(
            handoff_argv(action, "abc-1").unwrap(),
            ["stackspirit", "terminal", word, "abc-1", "--json"]
        );
    }
    assert!(handoff_local_spec(HandoffAction::Resume, "abc").is_ok());
}

#[test]
fn rejects_hostile_session_ids() {
    for bad in ["", "-x", "a b", "a;b", "$(x)"] {
        assert!(handoff_argv(HandoffAction::TakeOver, bad).is_err(), "{bad}");
    }
}

#[test]
fn parses_window_and_release_replies() {
    let reply = br#"{"session_id":"s1","slot_index":null,"window_index":5,"mode":"interactive","overflow":true,"program":"claude"}"#;
    let parsed = parse_handoff(reply).unwrap();
    assert!(parsed.overflow && parsed.slot_index.is_none());
    assert_eq!(parsed.window_index, Some(5));
    let release = parse_handoff(br#"{"session_id":"s1","ingested":3,"note":null}"#).unwrap();
    assert_eq!(release.ingested, 3);
    assert!(parse_handoff(b"nope").is_err());
}
