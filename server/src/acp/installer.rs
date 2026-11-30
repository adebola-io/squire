//! One-click install of the Antigravity CLI with Google's official installer,
//! the same script its docs give for a terminal. It puts `agy` in
//! `~/.local/bin` (Windows: `%LOCALAPPDATA%\agy\bin`), adds that to PATH, and
//! upgrades an existing install in place.

use anyhow::{ensure, Context, Result};
use std::{
    process::Stdio,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio::process::Command;

#[cfg(not(windows))]
const INSTALLER_URL: &str = "https://antigravity.google/cli/install.sh";
#[cfg(windows)]
const INSTALLER_URL: &str = "https://antigravity.google/cli/install.ps1";
const INSTALL_TIMEOUT: Duration = Duration::from_secs(600);
/// How much of the installer's output a failure reports.
const OUTPUT_TAIL_LINES: usize = 12;

/// Whether Google publishes an installer for this platform.
pub fn can_install() -> bool {
    cfg!(any(target_os = "macos", target_os = "linux", windows))
}

pub struct CliInstaller {
    http: reqwest::Client,
    running: tokio::sync::Mutex<()>,
    installing: AtomicBool,
}

impl CliInstaller {
    pub fn new() -> Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(60))
                .user_agent("squire-antigravity-installer")
                .build()?,
            running: tokio::sync::Mutex::new(()),
            installing: AtomicBool::new(false),
        })
    }

    pub fn installing(&self) -> bool {
        self.installing.load(Ordering::Relaxed)
    }

    /// Installs or upgrades `agy`; `on_change` runs as the install starts and ends.
    pub async fn install(&self, on_change: impl Fn()) -> Result<()> {
        ensure!(
            can_install(),
            "Antigravity has no installer for this platform."
        );
        let Ok(_running) = self.running.try_lock() else {
            anyhow::bail!("Antigravity is already being installed.");
        };
        self.installing.store(true, Ordering::Relaxed);
        on_change();
        let result = self.run_installer().await;
        self.installing.store(false, Ordering::Relaxed);
        on_change();
        result
    }

    async fn run_installer(&self) -> Result<()> {
        let script = self
            .http
            .get(INSTALLER_URL)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .context("Couldn't download the Antigravity installer")?
            .text()
            .await
            .context("Couldn't download the Antigravity installer")?;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(if cfg!(windows) {
            "install.ps1"
        } else {
            "install.sh"
        });
        if cfg!(windows) {
            // Windows PowerShell 5.1 parses BOM-less `.ps1` files as ANSI.
            std::fs::write(&path, format!("\u{FEFF}{script}"))?;
        } else {
            std::fs::write(&path, script)?;
        }

        let mut command = if cfg!(windows) {
            let mut command = Command::new("powershell");
            command.args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ]);
            command
        } else {
            Command::new("bash")
        };
        command
            .arg(&path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        crate::util::hide_console(command.as_std_mut());
        let output = tokio::time::timeout(INSTALL_TIMEOUT, command.output())
            .await
            .context("The Antigravity installer took longer than 10 minutes and was stopped.")?
            .context("Couldn't start the Antigravity installer")?;
        ensure!(
            output.status.success(),
            "The Antigravity installer failed:\n{}",
            output_tail(&output)
        );
        Ok(())
    }
}

fn output_tail(output: &std::process::Output) -> String {
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    lines[lines.len().saturating_sub(OUTPUT_TAIL_LINES)..].join("\n")
}
