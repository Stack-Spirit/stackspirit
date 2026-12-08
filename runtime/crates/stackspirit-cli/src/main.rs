//! The `stackspirit` binary.
//!
//! Everything except argument wiring lives in `stackspirit-cli`'s library so commands are tested
//! in-process. Spec: `docs/design/crates/stackspirit-cli.md` §1.

#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    let mut io = stackspirit_cli::RealIo::new();
    let code = stackspirit_cli::run(std::env::args().collect(), &mut io);
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
