//! Self-update checking and in-place binary replacement against Squire's
//! hosted release bucket (`{service_url}/download`).
//!
//! Checks `GET {base}/latest`, compares versions with `semver`, downloads the
//! platform archive (`squire-<target>.tar.gz` or `.zip`), verifies its SHA-256
//! against `<asset>.sha256`, stages and swaps the executable atomically, and
//! restarts Squire (through the installed background service when active, or
//! by spawning the new binary with `--restart-wait` and shutting down cleanly).

use anyhow::{anyhow, bail, Context, Result};
use futures_util::StreamExt;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{broadcast, watch};
use url::Url;

const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
const STARTUP_CHECK_DELAY: Duration = Duration::from_secs(5);
const BACKGROUND_CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const DOWNLOAD_URL_VAR: &str = "SQUIRE_DOWNLOAD_URL";
const TARGET: &str = env!("SQUIRE_TARGET");
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateState {
    Idle,
    Checking,
    Downloading,
    Installing,
    Restarting,
    RestartRequired,
    Failed,
}

impl UpdateState {
    fn is_busy(self) -> bool {
        matches!(
            self,
            Self::Downloading | Self::Installing | Self::Restarting
        )
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    pub current_version: String,
    pub latest_version: Option<String>,
    pub update_available: bool,
    pub can_update: bool,
    pub state: UpdateState,
    pub percent: Option<u8>,
    pub error: Option<String>,
    pub checked_at: Option<String>,
}

pub struct UpdateManager {
    download_base: String,
    http: reqwest::Client,
    desktop_events: broadcast::Sender<Arc<str>>,
    status: Mutex<UpdateStatus>,
}

impl UpdateManager {
    pub fn new(service_url: &Url, desktop_events: broadcast::Sender<Arc<str>>) -> Result<Self> {
        let download_base = resolve_download_base(service_url);
        let http = reqwest::Client::builder()
            .user_agent(format!("squire/{CURRENT_VERSION}"))
            .build()
            .context("creating update HTTP client")?;
        let status = UpdateStatus {
            current_version: CURRENT_VERSION.to_string(),
            latest_version: None,
            update_available: false,
            can_update: installed_executable().is_ok(),
            state: UpdateState::Idle,
            percent: None,
            error: None,
            checked_at: None,
        };
        Ok(Self {
            download_base,
            http,
            desktop_events,
            status: Mutex::new(status),
        })
    }

    pub fn status(&self) -> UpdateStatus {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn emit(&self, snapshot: &UpdateStatus) {
        if self.desktop_events.receiver_count() > 0 {
            let payload = serde_json::json!({
                "type": "update.status",
                "status": snapshot,
            })
            .to_string();
            let _ = self.desktop_events.send(Arc::from(payload));
        }
    }

    fn update_status(&self, mutate: impl FnOnce(&mut UpdateStatus)) -> UpdateStatus {
        let snapshot = {
            let mut guard = self.status.lock().unwrap_or_else(|e| e.into_inner());
            mutate(&mut guard);
            guard.clone()
        };
        self.emit(&snapshot);
        snapshot
    }

    /// Queries `{base}/latest` and refreshes the cached update status.
    /// Does not interrupt an in-progress download, install, or restart.
    pub async fn check(&self) -> Result<UpdateStatus> {
        let checking = {
            let mut guard = self.status.lock().unwrap_or_else(|e| e.into_inner());
            if guard.state.is_busy() || guard.state == UpdateState::RestartRequired {
                return Ok(guard.clone());
            }
            guard.state = UpdateState::Checking;
            guard.error = None;
            guard.percent = None;
            guard.clone()
        };
        self.emit(&checking);

        match fetch_latest_version(&self.http, &self.download_base).await {
            Ok(latest) => {
                let available = is_newer_version(CURRENT_VERSION, &latest);
                let checked_at = chrono::Utc::now().to_rfc3339();
                Ok(self.update_status(|s| {
                    s.latest_version = Some(latest);
                    s.update_available = available;
                    s.state = UpdateState::Idle;
                    s.percent = None;
                    s.error = None;
                    s.checked_at = Some(checked_at);
                }))
            }
            Err(error) => {
                let message = format!("{error:#}");
                self.update_status(|s| {
                    s.state = UpdateState::Failed;
                    s.percent = None;
                    s.error = Some(message.clone());
                });
                Err(error)
            }
        }
    }

    /// Quietly checks for updates in the background on startup and periodically.
    pub fn spawn_background_checks(self: Arc<Self>, mut shutdown: watch::Receiver<bool>) {
        tokio::spawn(async move {
            tokio::select! {
                _ = tokio::time::sleep(STARTUP_CHECK_DELAY) => {}
                _ = wait_shutdown(&mut shutdown) => return,
            }
            loop {
                if let Err(error) = self.check_silently().await {
                    tracing::debug!(%error, "Background update check skipped");
                }
                tokio::select! {
                    _ = tokio::time::sleep(BACKGROUND_CHECK_INTERVAL) => {}
                    _ = wait_shutdown(&mut shutdown) => return,
                }
            }
        });
    }

    async fn check_silently(&self) -> Result<()> {
        let state = self.status().state;
        if state.is_busy() || state == UpdateState::RestartRequired {
            return Ok(());
        }
        let latest = fetch_latest_version(&self.http, &self.download_base).await?;
        let available = is_newer_version(CURRENT_VERSION, &latest);
        let checked_at = chrono::Utc::now().to_rfc3339();
        self.update_status(|s| {
            if s.state.is_busy() || s.state == UpdateState::RestartRequired {
                return;
            }
            s.latest_version = Some(latest);
            s.update_available = available;
            s.checked_at = Some(checked_at);
            if s.state == UpdateState::Failed {
                s.state = UpdateState::Idle;
                s.error = None;
            }
        });
        Ok(())
    }

    /// Starts downloading, verifying, installing, and restarting into the latest
    /// release. Returns immediately once the update task is accepted.
    pub async fn apply(self: &Arc<Self>, squire_home: PathBuf) -> Result<UpdateStatus> {
        let exe = installed_executable()?;
        let current = self.status();
        if current.state.is_busy() {
            return Ok(current);
        }
        // If the new binary is already installed on disk and only the restart
        // failed previously, retry the restart without re-downloading.
        if current.state == UpdateState::RestartRequired {
            let version = current.latest_version.clone().unwrap_or_default();
            let accepted = self.update_status(|s| {
                s.state = UpdateState::Restarting;
                s.percent = None;
                s.error = None;
            });
            let manager = Arc::clone(self);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(350)).await;
                if let Err(error) = restart_after_update(&exe, &squire_home) {
                    tracing::warn!(%error, "Self-update restart failed");
                    manager.update_status(|s| {
                        s.state = UpdateState::RestartRequired;
                        s.percent = None;
                        s.error = Some(restart_required_message(&version, &error));
                    });
                }
            });
            return Ok(accepted);
        }

        let latest = fetch_latest_version(&self.http, &self.download_base).await?;
        let checked_at = chrono::Utc::now().to_rfc3339();
        if !is_newer_version(CURRENT_VERSION, &latest) {
            return Ok(self.update_status(|s| {
                s.latest_version = Some(latest);
                s.update_available = false;
                s.state = UpdateState::Idle;
                s.percent = None;
                s.error = None;
                s.checked_at = Some(checked_at);
            }));
        }

        let accepted = self.update_status(|s| {
            s.latest_version = Some(latest.clone());
            s.update_available = true;
            s.state = UpdateState::Downloading;
            s.percent = Some(0);
            s.error = None;
            s.checked_at = Some(checked_at);
        });

        let manager = Arc::clone(self);
        tokio::spawn(async move {
            manager.run_apply(&exe, &latest, &squire_home).await;
        });

        Ok(accepted)
    }

    async fn run_apply(&self, exe: &Path, version: &str, squire_home: &Path) {
        let mut last_percent = 0u8;
        let archive =
            match download_and_verify(&self.http, &self.download_base, version, |percent| {
                if percent != last_percent {
                    last_percent = percent;
                    self.update_status(|s| {
                        s.state = UpdateState::Downloading;
                        s.percent = Some(percent);
                    });
                }
            })
            .await
            {
                Ok(archive) => archive,
                Err(error) => {
                    tracing::warn!(%error, "Self-update download failed");
                    self.update_status(|s| {
                        s.state = UpdateState::Failed;
                        s.percent = None;
                        s.error = Some(format!("{error:#}"));
                    });
                    return;
                }
            };

        self.update_status(|s| {
            s.state = UpdateState::Installing;
            s.percent = None;
        });

        let exe_owned = exe.to_path_buf();
        let installed = tokio::task::spawn_blocking(move || install_archive(&archive, &exe_owned))
            .await
            .context("update install task panicked")
            .and_then(|res| res);
        if let Err(error) = installed {
            tracing::warn!(%error, "Self-update install failed");
            self.update_status(|s| {
                s.state = UpdateState::Failed;
                s.percent = None;
                s.error = Some(format!("{error:#}"));
            });
            return;
        }

        self.update_status(|s| {
            s.state = UpdateState::Restarting;
            s.percent = None;
            s.error = None;
        });

        // Give the WebSocket event and HTTP responses a moment to reach the browser
        // before restarting the server process.
        tokio::time::sleep(Duration::from_millis(350)).await;
        if let Err(error) = restart_after_update(exe, squire_home) {
            tracing::warn!(%error, "Self-update restart failed");
            self.update_status(|s| {
                s.state = UpdateState::RestartRequired;
                s.percent = None;
                s.error = Some(restart_required_message(version, &error));
            });
        }
    }
}

fn restart_required_message(version: &str, error: &anyhow::Error) -> String {
    if version.is_empty() {
        format!("Update installed — restart Squire to finish ({error:#})")
    } else {
        format!("Installed v{version} — restart Squire to finish ({error:#})")
    }
}

/// Runs `squire update [--check]` from the CLI.
pub fn run_cli(args: &[String]) -> Result<i32> {
    let mut check_only = false;
    for arg in args {
        match arg.as_str() {
            "--check" => check_only = true,
            "-h" | "--help" => {
                println!("Check for and install Squire updates.");
                println!();
                println!("USAGE:");
                println!("    squire update           Download, install, and restart into the latest release");
                println!("    squire update --check   Print whether a newer release is available");
                return Ok(0);
            }
            other => {
                eprintln!("error: unknown argument `{other}`");
                return Ok(2);
            }
        }
    }

    let config = crate::config::Config::load()?;
    let download_base = resolve_download_base(&config.service_url);
    let http = reqwest::Client::builder()
        .user_agent(format!("squire/{CURRENT_VERSION}"))
        .build()?;
    let runtime = crate::cli::runtime()?;
    let latest = runtime.block_on(fetch_latest_version(&http, &download_base))?;
    if !is_newer_version(CURRENT_VERSION, &latest) {
        println!("Squire v{CURRENT_VERSION} is already up to date.");
        return Ok(0);
    }
    if check_only {
        println!("Update available: v{CURRENT_VERSION} -> v{latest}");
        return Ok(0);
    }

    let exe = installed_executable()?;
    println!("Updating Squire v{CURRENT_VERSION} -> v{latest} ({TARGET})...");
    let archive = runtime.block_on(download_and_verify(&http, &download_base, &latest, |_| {}))?;
    install_archive(&archive, &exe)?;
    println!("Installed Squire v{latest} to {}", exe.display());

    if crate::service::is_service_running() {
        crate::service::restart()?;
        println!("Restarted the Squire background service on v{latest}.");
    } else if crate::store::home_in_use(&config.storage)? {
        restart_standalone(&exe, &config.storage.squire_home)?;
        println!("Restarting the running Squire instance on v{latest}.");
    }
    Ok(0)
}

fn resolve_download_base(service_url: &Url) -> String {
    if let Ok(override_url) = env::var(DOWNLOAD_URL_VAR) {
        let trimmed = override_url.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    format!("{}/download", service_url.as_str().trim_end_matches('/'))
}

async fn wait_shutdown(shutdown: &mut watch::Receiver<bool>) {
    while !*shutdown.borrow() && shutdown.changed().await.is_ok() {}
}

/// Returns the running executable when it is an installed `squire` binary
/// whose parent directory is writable. Rejects `cargo run` dev binaries
/// (`squire-server`) and read-only install directories so self-update never
/// fails mid-way or overwrites a build artifact.
fn installed_executable() -> Result<PathBuf> {
    let exe = env::current_exe().context("finding the squire executable")?;
    let exe = dunce::canonicalize(&exe).unwrap_or(exe);
    let expected = if cfg!(windows) {
        "squire.exe"
    } else {
        "squire"
    };
    let file_name = exe
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if !file_name.eq_ignore_ascii_case(expected) {
        bail!("Self-update is only available for installed Squire binaries.");
    }
    let parent = exe
        .parent()
        .context("installed Squire binary has no parent directory")?;
    let probe = tempfile::Builder::new()
        .prefix(".squire-update-check-")
        .tempfile_in(parent)
        .with_context(|| format!("install directory {} is not writable", parent.display()))?;
    drop(probe);
    Ok(exe)
}

fn normalize_version(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let parsed = semver::Version::parse(trimmed)
        .with_context(|| format!("invalid release version `{}`", raw.trim()))?;
    Ok(parsed.to_string())
}

fn is_newer_version(current: &str, latest: &str) -> bool {
    match (
        semver::Version::parse(current.trim_start_matches(['v', 'V'])),
        semver::Version::parse(latest.trim_start_matches(['v', 'V'])),
    ) {
        (Ok(cur), Ok(lat)) => lat > cur,
        _ => false,
    }
}

async fn fetch_latest_version(http: &reqwest::Client, download_base: &str) -> Result<String> {
    let url = format!("{download_base}/latest");
    let response = http
        .get(&url)
        .timeout(CHECK_TIMEOUT)
        .send()
        .await
        .with_context(|| format!("could not reach {url}"))?;
    if !response.status().is_success() {
        bail!(
            "update check failed with HTTP {}",
            response.status().as_u16()
        );
    }
    let body = response
        .text()
        .await
        .context("reading latest release version")?;
    normalize_version(&body)
}

fn asset_name() -> String {
    let ext = if cfg!(windows) { "zip" } else { "tar.gz" };
    format!("squire-{TARGET}.{ext}")
}

struct DownloadedArchive {
    _dir: tempfile::TempDir,
    path: PathBuf,
}

async fn download_and_verify(
    http: &reqwest::Client,
    download_base: &str,
    version: &str,
    mut on_progress: impl FnMut(u8),
) -> Result<DownloadedArchive> {
    let asset = asset_name();
    let tag = format!("v{version}");
    let archive_url = format!("{download_base}/{tag}/{asset}");
    let sha_url = format!("{archive_url}.sha256");

    let sha_response = http
        .get(&sha_url)
        .timeout(CHECK_TIMEOUT)
        .send()
        .await
        .with_context(|| format!("could not download checksum for {tag}"))?;
    if !sha_response.status().is_success() {
        bail!(
            "release {tag} is not available for {TARGET} (HTTP {})",
            sha_response.status().as_u16()
        );
    }
    let sha_text = sha_response.text().await.context("reading checksum file")?;
    let expected_sha = sha_text
        .split_whitespace()
        .next()
        .map(str::to_ascii_lowercase)
        .filter(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .context("invalid checksum file from release server")?;

    let response = http
        .get(&archive_url)
        .timeout(DOWNLOAD_TIMEOUT)
        .send()
        .await
        .with_context(|| format!("could not download Squire {tag} for {TARGET}"))?;
    if !response.status().is_success() {
        bail!(
            "could not download Squire {tag} for {TARGET} (HTTP {})",
            response.status().as_u16()
        );
    }
    let total = response.content_length();
    let dir = tempfile::tempdir().context("creating temporary download directory")?;
    let path = dir.path().join(&asset);
    let mut file =
        fs::File::create(&path).with_context(|| format!("creating {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut downloaded = 0u64;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.context("reading release download stream")?;
        file.write_all(&bytes)
            .with_context(|| format!("writing {}", path.display()))?;
        hasher.update(&bytes);
        downloaded += bytes.len() as u64;
        if let Some(total) = total.filter(|&len| len > 0) {
            let pct = ((downloaded.saturating_mul(100)) / total).min(100) as u8;
            on_progress(pct);
        }
    }
    file.flush()?;
    drop(file);

    let actual_sha = format!("{:x}", hasher.finalize());
    if actual_sha != expected_sha {
        bail!("the downloaded update failed checksum verification; try again");
    }
    on_progress(100);
    Ok(DownloadedArchive { _dir: dir, path })
}

#[cfg(not(windows))]
fn install_archive(archive: &DownloadedArchive, exe: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let install_dir = exe
        .parent()
        .context("installed binary has no parent directory")?;
    let file = fs::File::open(&archive.path)
        .with_context(|| format!("opening {}", archive.path.display()))?;
    let decoder = flate2::read::GzDecoder::new(file);
    let mut tar = tar::Archive::new(decoder);

    let staged = install_dir.join("squire.new");
    let _ = fs::remove_file(&staged);
    let mut found = false;
    for entry in tar.entries().context("reading release archive")? {
        let mut entry = entry.context("reading release archive entry")?;
        let entry_path = entry.path().context("reading archive entry path")?;
        let name = entry_path.file_name().and_then(|n| n.to_str());
        if name == Some("squire") {
            let mut out = fs::File::create(&staged)
                .with_context(|| format!("staging {}", staged.display()))?;
            std::io::copy(&mut entry, &mut out).context("extracting squire binary")?;
            out.flush()?;
            found = true;
            break;
        }
    }
    if !found {
        let _ = fs::remove_file(&staged);
        bail!("the release archive did not contain the squire executable");
    }

    fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))
        .with_context(|| format!("setting permissions on {}", staged.display()))?;

    // Smoke-check the downloaded binary before replacing the working one.
    let probe = Command::new(&staged)
        .arg("--version")
        .stdin(Stdio::null())
        .output();
    if !probe.is_ok_and(|out| out.status.success()) {
        let _ = fs::remove_file(&staged);
        bail!("the downloaded Squire binary for {TARGET} could not run on this system");
    }

    fs::rename(&staged, exe).map_err(|error| {
        let _ = fs::remove_file(&staged);
        anyhow!("replacing {}: {error}", exe.display())
    })?;
    Ok(())
}

#[cfg(windows)]
fn install_archive(archive: &DownloadedArchive, exe: &Path) -> Result<()> {
    let install_dir = exe
        .parent()
        .context("installed binary has no parent directory")?;
    let file = fs::File::open(&archive.path)
        .with_context(|| format!("opening {}", archive.path.display()))?;
    let mut zip = zip::ZipArchive::new(file).context("reading Windows release zip")?;

    let staged = install_dir.join("squire.new.exe");
    let _ = fs::remove_file(&staged);
    let mut found_exe = false;
    let mut staged_busybox: Option<PathBuf> = None;

    for idx in 0..zip.len() {
        let mut entry = zip.by_index(idx).context("reading release zip entry")?;
        let name = Path::new(entry.name())
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        match name.as_str() {
            "squire.exe" => {
                let mut out = fs::File::create(&staged)
                    .with_context(|| format!("staging {}", staged.display()))?;
                std::io::copy(&mut entry, &mut out).context("extracting squire.exe")?;
                out.flush()?;
                found_exe = true;
            }
            "busybox.exe" => {
                let bb_staged = install_dir.join("busybox.new.exe");
                let mut out = fs::File::create(&bb_staged)
                    .with_context(|| format!("staging {}", bb_staged.display()))?;
                std::io::copy(&mut entry, &mut out).context("extracting busybox.exe")?;
                out.flush()?;
                staged_busybox = Some(bb_staged);
            }
            "busybox-license.txt" => {
                let license = install_dir.join("BUSYBOX-LICENSE.txt");
                if let Ok(mut out) = fs::File::create(&license) {
                    let _ = std::io::copy(&mut entry, &mut out);
                }
            }
            _ => {}
        }
    }
    if !found_exe {
        let _ = fs::remove_file(&staged);
        if let Some(bb) = staged_busybox {
            let _ = fs::remove_file(bb);
        }
        bail!("the release archive did not contain squire.exe");
    }

    // Clean stale previous binaries if unlocked, then rename the running binary aside.
    if let Ok(entries) = fs::read_dir(install_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name.starts_with("squire.old") && name.ends_with(".exe") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    let mut old = install_dir.join("squire.old.exe");
    if old.exists() {
        old = install_dir.join(format!("squire.old-{}.exe", uuid::Uuid::new_v4().simple()));
    }
    crate::util::rename_with_retry(exe, &old)
        .with_context(|| format!("moving current {} aside", exe.display()))?;
    if let Err(error) = crate::util::rename_with_retry(&staged, exe) {
        let _ = crate::util::rename_with_retry(&old, exe);
        let _ = fs::remove_file(&staged);
        return Err(error).with_context(|| format!("installing {}", exe.display()));
    }
    if let Some(bb_staged) = staged_busybox {
        let bb_dest = install_dir.join("busybox.exe");
        let _ = crate::util::rename_with_retry(&bb_staged, &bb_dest);
    }
    Ok(())
}

fn restart_after_update(exe: &Path, squire_home: &Path) -> Result<()> {
    if crate::service::is_service_running() {
        // Restarting the service spawns the new binary and stops this process.
        crate::service::restart()?;
        return Ok(());
    }
    restart_standalone(exe, squire_home)
}

fn restart_standalone(exe: &Path, squire_home: &Path) -> Result<()> {
    let logs_dir = squire_home.join("logs");
    let _ = fs::create_dir_all(&logs_dir);
    let log_file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(logs_dir.join("restart.log"))
        .ok();
    let (stdout, stderr) = match log_file {
        Some(file) => match file.try_clone() {
            Ok(err_file) => (Stdio::from(file), Stdio::from(err_file)),
            Err(_) => (Stdio::null(), Stdio::from(file)),
        },
        None => (Stdio::null(), Stdio::null()),
    };

    let mut command = Command::new(exe);
    command
        .args(["--no-browser", "--restart-wait"])
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    command
        .spawn()
        .with_context(|| format!("launching updated {}", exe.display()))?;

    // Ask the currently running server to shut down gracefully so the new
    // binary waiting on the home lock can take over cleanly.
    fs::write(squire_home.join("stop"), b"").context("signaling running Squire to stop")?;
    Ok(())
}
