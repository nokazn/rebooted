use std::process::Command;

use crate::error::{Error, Result};

#[cfg(target_os = "macos")]
fn primary_command() -> Command {
    // osascript does not require sudo, unlike `shutdown`
    let mut command = Command::new("osascript");
    command.args(["-e", "tell application \"System Events\" to restart"]);
    command
}

#[cfg(target_os = "linux")]
fn primary_command() -> Command {
    let mut command = Command::new("systemctl");
    command.arg("reboot");
    command
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
compile_error!("Unsupported OS: macOS or Linux required");

pub fn reboot() -> Result<()> {
    let mut primary = primary_command();
    if primary.status().is_ok_and(|s| s.success()) {
        return Ok(());
    }

    let reason = match Command::new("shutdown").args(["-r", "now"]).status() {
        Ok(s) if s.success() => return Ok(()),
        Ok(s) => s.to_string(),
        Err(e) => e.to_string(),
    };
    Err(Error::RebootFailed(format!(
        "both {} and shutdown failed ({reason})",
        primary.get_program().display()
    )))
}
