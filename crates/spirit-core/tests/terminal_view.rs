//! Terminal viewer: sanitizing, bounds, argv safety. Hermetic: `FakeCommandRunner` only.

use std::sync::Arc;

use spirit_core::ssh::command::CommandOutput;
use spirit_core::ssh::{FakeCommandRunner, SshOptions, SshRemote, SshTarget};
use spirit_core::terminal::{TerminalViewer, sanitize_terminal, validate_target};

fn viewer(responses: Vec<CommandOutput>) -> (Arc<FakeCommandRunner>, TerminalViewer) {
    let fake = Arc::new(FakeCommandRunner::new(responses));
    let target = SshTarget::new("owner", "192.0.2.10", 22).unwrap();
    let remote = SshRemote::new(fake.clone(), target, SshOptions::new("/tmp/known_hosts"));
    (fake, TerminalViewer::new(remote))
}

fn failed() -> CommandOutput {
    let mut o = CommandOutput::ok("");
    o.status = 1;
    o
}

#[test]
fn keeps_sgr_and_strips_everything_else() {
    let input = "\x1b[1;32mok\x1b[0m \x1b[2J\x1b[H\x1b]0;title\x07x\x1b[?1049hy\x07\r\nz\x1bc";
    assert_eq!(sanitize_terminal(input), "\x1b[1;32mok\x1b[0m xy\nz");
}

#[test]
fn rejects_unsafe_targets() {
    for bad in ["", "-x", "a b", "a;b", "a$(b)", "../x", "a:b"] {
        assert!(validate_target(bad).is_err(), "{bad}");
    }
    assert!(validate_target("01JCF5WQ8ZK3M2V7N4P6R8T0AB").is_ok());
}

#[tokio::test]
async fn reads_pane_read_only_with_quoted_exact_target() {
    let (fake, v) = viewer(vec![CommandOutput::ok("\x1b[31mhello\x1b[0m\n\n")]);
    let snap = v.read("abc123", Some(99_999)).await.unwrap();
    assert_eq!(snap.text, "\x1b[31mhello\x1b[0m");
    assert_eq!(snap.lines, 1);
    let remote_cmd = fake.last_call().unwrap().args.last().cloned().unwrap();
    assert!(remote_cmd.contains("capture-pane"));
    assert!(remote_cmd.contains("=stackspirit-abc123:"));
    assert!(remote_cmd.contains("-2000"), "{remote_cmd}");
    assert!(!remote_cmd.contains("send-keys"));
}

#[tokio::test]
async fn falls_back_to_bare_id_then_not_found() {
    let (fake, v) = viewer(vec![failed(), CommandOutput::ok("hi")]);
    assert_eq!(v.read("abc", None).await.unwrap().text, "hi");
    assert_eq!(fake.call_count(), 2);

    let (_, v) = viewer(vec![failed(), failed()]);
    let err = v.read("abc", None).await.unwrap_err();
    assert_eq!(err.code.as_str(), "not_found");
}

#[tokio::test]
async fn bounds_the_returned_tail() {
    let big = "line of text\n".repeat(40_000);
    let (_, v) = viewer(vec![CommandOutput::ok(big)]);
    let snap = v.read("abc", None).await.unwrap();
    assert!(snap.truncated);
    assert!(snap.text.chars().count() <= 256 * 1024);
}

#[tokio::test]
async fn invalid_session_never_reaches_ssh() {
    let (fake, v) = viewer(vec![]);
    assert!(v.read("a;rm -rf /", None).await.is_err());
    assert_eq!(fake.call_count(), 0);
}
