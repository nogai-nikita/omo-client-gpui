//! Notifications in macOS when this runs from a terminal.

use std::process::{Command, Stdio};

use anyhow::{Context as _, Result, ensure};

/// Shows a notification. This goes through a system tool, because macOS only lets
/// apps in a bundle show their own. This blocks.
pub fn show(title: &str, text: &str) -> Result<()> {
    let output = Command::new("osascript")
        .args(["-e", "on run argv"])
        .args([
            "-e",
            "display notification (item 2 of argv) with title (item 1 of argv)",
        ])
        .args(["-e", "end run", "--", title, text])
        .stdin(Stdio::null())
        .output()
        .context("could not start osascript")?;
    let problem = String::from_utf8_lossy(&output.stderr);
    ensure!(output.status.success(), "{}", problem.trim());
    Ok(())
}
