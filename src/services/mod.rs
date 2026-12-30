pub mod appicons;
pub mod audio;
pub mod bluetooth;
pub mod mpris;
pub mod network;
pub mod notifications;
pub mod sys;
pub mod tray;

use std::process::{Command, Stdio};

/// Run a helper command with a stable (C) locale and capture its stdout.
/// Returns None when the command fails to start or exits non-zero.
pub(crate) fn run(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}
