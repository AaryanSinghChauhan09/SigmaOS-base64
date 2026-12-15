#![forbid(unsafe_code)]
use sigmaos_base64::{run, BaseKind};
use std::process::ExitCode;

fn main() -> ExitCode {
    let code = run(BaseKind::Base64, false, "base64");
    ExitCode::from(code as u8)
}
