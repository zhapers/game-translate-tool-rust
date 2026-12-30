mod core;
mod help_text;
mod original;
mod units;

use std::ffi::OsString;
use std::process::ExitCode;

fn main() -> ExitCode {
    original::report_fallbacks();
    let argv: Vec<OsString> = std::env::args_os().collect();
    if std::env::var_os("RUST_ANYTHING_MODE").is_none_or(|mode| mode != "old") {
        if let Some(code) = units::run(&argv) {
            return code;
        }
    }
    original::run(&argv[1..])
}
