// `stackspirit plugin` tests. Included as a lib unit-test module (the root manifest lists
// test targets explicitly), so it uses only `stackspirit_cli::BufferIo` and `run`.

use std::path::PathBuf;

use stackspirit_cli::BufferIo;
use tempfile::TempDir;

const SURFACE: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

fn plugin(args: &[&str]) -> (i32, String, String) {
    let mut argv = vec!["stackspirit".to_owned()];
    argv.extend(args.iter().map(|arg| (*arg).to_owned()));
    let mut io = BufferIo::new("");
    let code = stackspirit_cli::run(argv, &mut io);
    (code, io.stdout(), io.stderr())
}

fn bundle_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../plugins/antigravity")
}

#[test]
fn install_writes_the_bundle_and_never_touches_the_client_config() {
    let home = TempDir::new().unwrap();
    let dir = home.path().join("p");
    let (code, out, _) = plugin(&[
        "plugin",
        "install",
        "antigravity",
        "--surface",
        SURFACE,
        "--agent-socket",
        "/tmp/a.sock",
        "--dir",
        dir.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{out}");
    for name in ["plugin.json", "README.md", "mcp_config.snippet.json", "icon.svg", "icon.png"] {
        assert!(dir.join(name).is_file(), "{name}");
    }
    for name in ["icon.svg", "icon.png"] {
        assert_eq!(
            std::fs::read(dir.join(name)).unwrap(),
            std::fs::read(bundle_dir().join(name)).unwrap(),
            "{name} differs from the repo bundle"
        );
    }
    let snippet = std::fs::read_to_string(dir.join("mcp_config.snippet.json")).unwrap();
    let value: serde_json::Value = serde_json::from_str(&snippet).unwrap();
    assert_eq!(value["mcpServers"]["stackspirit"]["args"][2], "/tmp/a.sock");
    assert_eq!(value["mcpServers"]["stackspirit"]["args"][4], SURFACE);
    assert!(out.contains("Not edited: ~/.gemini/config/mcp_config.json"), "{out}");
    let lower = snippet.to_ascii_lowercase();
    for forbidden in ["token", "secret", "password", "api_key"] {
        assert!(!lower.contains(forbidden), "{forbidden}");
    }
}

#[test]
fn dry_run_writes_nothing_and_differing_files_need_force() {
    let home = TempDir::new().unwrap();
    let dir = home.path().join("p");
    let d = dir.to_str().unwrap();
    let (code, out, _) = plugin(&["plugin", "install", "antigravity", "--dir", d, "--dry-run"]);
    assert_eq!(code, 0);
    assert!(out.contains("create") && !dir.exists(), "{out}");

    assert_eq!(plugin(&["plugin", "install", "antigravity", "--dir", d]).0, 0);
    std::fs::write(dir.join("plugin.json"), "{}").unwrap();
    let (code, _, err) = plugin(&["plugin", "install", "antigravity", "--dir", d]);
    assert_eq!(code, 1);
    assert!(err.contains("--force"), "{err}");
    assert_eq!(std::fs::read_to_string(dir.join("plugin.json")).unwrap(), "{}");
    assert_eq!(
        plugin(&["plugin", "install", "antigravity", "--dir", d, "--force"]).0,
        0
    );
    assert_ne!(std::fs::read_to_string(dir.join("plugin.json")).unwrap(), "{}");
}

#[test]
fn rejects_unknown_plugin_and_bad_surface() {
    let home = TempDir::new().unwrap();
    let d = home.path().to_str().unwrap();
    assert_ne!(plugin(&["plugin", "install", "nope", "--dir", d]).0, 0);
    assert_ne!(
        plugin(&["plugin", "install", "antigravity", "--surface", "x", "--dir", d]).0,
        0
    );
    let (code, out, _) = plugin(&["plugin", "list"]);
    assert_eq!((code, out.trim()), (0, "antigravity"));
}

#[test]
fn repo_bundle_matches_the_embedded_one() {
    let home = TempDir::new().unwrap();
    let dir = home.path().join("p");
    assert_eq!(
        plugin(&["plugin", "install", "antigravity", "--dir", dir.to_str().unwrap()]).0,
        0
    );
    for name in ["plugin.json", "README.md", "mcp_config.snippet.json"] {
        assert_eq!(
            std::fs::read_to_string(dir.join(name)).unwrap(),
            std::fs::read_to_string(bundle_dir().join(name)).unwrap(),
            "{name} drifted from plugins/antigravity"
        );
    }
    for name in ["icon.svg", "icon.png"] {
        assert_eq!(
            std::fs::read(dir.join(name)).unwrap(),
            std::fs::read(bundle_dir().join(name)).unwrap(),
            "{name} drifted from plugins/antigravity"
        );
    }
}
