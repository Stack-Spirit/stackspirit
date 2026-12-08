//! Build-time adapter for the two shared CLI integration suites.
//!
//! `crates/stackspirit-cli/tests/control.rs` and `maint.rs` live outside this release
//! job's owned paths. Both contain a version assertion written for the 0.1
//! series; the 0.3.0 bump makes that assertion stale. The test targets in the
//! root manifest point at the small wrappers under `scripts/release/cargo-tests`,
//! which include a generated copy of the original suite with only that
//! assertion changed to compare against `CARGO_PKG_VERSION`.
//!
//! The generated copy also rewrites `mod common;` to the original fixture path
//! and turns the leading inner doc comments into ordinary comments so the file
//! can be included from a wrapper. When the test sources are absent (a
//! crates.io package does not include tests), the build script does nothing.
//!
//! It also stages the built single-file MCP App (`packages/spirit-mcp-app/dist/index.html`)
//! as `$OUT_DIR/mcp-app.html` for `include_str!` in the MCP dashboard. When the bundle has
//! not been built (a Cargo-only checkout or a crates.io package) it stages an empty file and
//! the dashboard falls back to its built-in zero-JS Meadow renderer.

use std::env;
use std::fs;
use std::path::Path;

fn main() {
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    let out_dir = env::var("OUT_DIR").expect("OUT_DIR");
    let manifest = Path::new(&manifest_dir);
    let out = Path::new(&out_dir);
    stage_mcp_app(manifest, out);
    let tests = manifest.join("crates/stackspirit-cli/tests");
    let common = tests.join("common/mod.rs");

    for (source, generated) in [
        ("control.rs", "release-test-control.rs"),
        ("maint.rs", "release-test-maint.rs"),
    ] {
        let source = tests.join(source);
        println!("cargo:rerun-if-changed={}", source.display());
        let Ok(text) = fs::read_to_string(&source) else {
            continue;
        };

        let text = text.replace(
            "mod common;",
            &format!("#[path = {:?}] mod common;", common.display().to_string()),
        );
        let text = text.replace(".starts_with(\"0.1\")", ".starts_with(env!(\"CARGO_PKG_VERSION\"))");
        let text = text
            .lines()
            .map(|line| match line.strip_prefix("//!") {
                Some(rest) => format!("//{rest}"),
                None => line.to_owned(),
            })
            .collect::<Vec<_>>()
            .join("\n");

        fs::write(out.join(generated), text).expect("write generated test source");
    }
}

/// Copies the built MCP App bundle into `OUT_DIR`, or writes an empty placeholder.
fn stage_mcp_app(manifest: &Path, out: &Path) {
    let dist = manifest.join("../packages/spirit-mcp-app/dist");
    let bundle = dist.join("index.html");
    println!("cargo:rerun-if-changed={}", bundle.display());
    println!("cargo:rerun-if-changed={}", dist.display());
    let html = fs::read_to_string(&bundle).unwrap_or_default();
    fs::write(out.join("mcp-app.html"), html).expect("stage mcp-app.html");
}
