//! The `stackspirit` binary: the StackSpirit name for the exact same CLI as `stackspirit`.
//!
//! It runs the identical library entrypoint, so commands, flags and JSON output match `stackspirit`.

#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    let mut io = stackspirit_cli::RealIo::new();
    let code = stackspirit_cli::run(std::env::args().collect(), &mut io);
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
