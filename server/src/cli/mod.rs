//! Loopback plumbing shared by `squire action`, `squire auth`, `squire remote` and `squire ssh`.
pub mod action;
pub mod auth;
pub mod remote;
pub mod ssh_cli;

use crate::{settings::Settings, storage::StoragePaths};
use anyhow::{bail, Context, Result};
use reqwest::Method;
use serde_json::Value;
use std::{
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const NOT_RUNNING: &str = "Squire isn't running. Start it and try again.";
/// How long a background start may take before the command gives up on it.
const START_WAIT: Duration = Duration::from_secs(60);
const BAD_SETTINGS: &str = "Could not read this profile's settings";
const NOT_REACHED: &str = "Couldn't reach Squire. Try again.";
const FAILED: &str = "Something went wrong. Try again.";

pub fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
}

pub struct Client {
    port: u16,
    http: reqwest::Client,
}

impl Client {
    pub fn open() -> Result<Self> {
        let paths = StoragePaths::resolve()?;
        let bytes = std::fs::read(paths.settings()).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => anyhow::anyhow!(NOT_RUNNING),
            _ => anyhow::anyhow!(BAD_SETTINGS),
        })?;
        let settings: Settings = serde_json::from_slice(&bytes).context(BAD_SETTINGS)?;
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            port: settings.ports.web.get(),
            http,
        })
    }

    /// The running Squire, started in the background first when it isn't
    /// running, so a setup command works straight after installing.
    pub async fn open_or_start() -> Result<Self> {
        if let Some(client) = Self::running().await {
            return Ok(client);
        }
        start_in_background()?;
        eprintln!(
            "Started Squire in the background (log: {})",
            log()?.display()
        );
        Self::started().await
    }

    /// The Squire that is starting, once it answers.
    pub async fn started() -> Result<Self> {
        let deadline = Instant::now() + START_WAIT;
        loop {
            if let Some(client) = Self::running().await {
                return Ok(client);
            }
            if Instant::now() >= deadline {
                bail!(
                    "Squire didn't start within a minute. See {}",
                    log()?.display()
                );
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// This profile's Squire, if it answers.
    pub async fn running() -> Option<Self> {
        let client = Self::open().ok()?;
        let url = format!("http://127.0.0.1:{}/desktop/ping", client.port);
        let response = client
            .http
            .get(url)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .ok()?;
        response.status().is_success().then_some(client)
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}/desktop/{path}", self.port)
    }

    pub async fn get(&self, path: &str) -> Result<Value> {
        self.send(Method::GET, path, None).await
    }

    pub async fn post(&self, path: &str, body: Value) -> Result<Value> {
        self.send(Method::POST, path, Some(body)).await
    }

    async fn send(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value> {
        let mut request = self
            .http
            .request(method, self.url(path))
            .timeout(Duration::from_secs(30));
        if let Some(body) = &body {
            request = request.json(body);
        }
        let response = request.send().await.map_err(|error| {
            if error.is_connect() {
                anyhow::anyhow!(NOT_RUNNING)
            } else {
                anyhow::anyhow!(NOT_REACHED)
            }
        })?;
        let status = response.status();
        let value: Value = response.json().await.context(FAILED)?;
        if !status.is_success() {
            let error = value.get("error").and_then(Value::as_str);
            bail!("{}", error.unwrap_or(FAILED));
        }
        Ok(value)
    }
}

fn log() -> Result<std::path::PathBuf> {
    Ok(StoragePaths::resolve()?.log_dir().join("squire.log"))
}

/// Runs this same `squire` with no browser, detached from the terminal so it
/// keeps running after the command (and the terminal) ends. It logs to its
/// own file, so its output is not needed here.
fn start_in_background() -> Result<()> {
    let executable = std::env::current_exe().context("Could not find the squire executable")?;
    let mut command = Command::new(executable);
    command
        .arg("--no-browser")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Its own process group: closing the terminal does not stop it.
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    command.spawn().context("Could not start Squire")?;
    Ok(())
}

pub fn text<'a>(value: &'a Value, path: &str) -> &'a str {
    value.pointer(path).and_then(Value::as_str).unwrap_or("")
}

/// Gracefully stops a running Squire instance for the current `SQUIRE_HOME` by
/// dropping its local `stop` marker file and waiting for `store.lock` to clear.
pub fn stop() -> Result<i32> {
    if crate::service::is_service_running() {
        bail!(
            "Squire is running as a background service. Run `squire service uninstall` to stop \
             and remove it."
        );
    }
    let paths = StoragePaths::resolve()?;
    if !crate::store::home_in_use(&paths)? {
        println!("Squire is not running.");
        return Ok(0);
    }
    let stop_file = paths.squire_home.join("stop");
    std::fs::write(&stop_file, "").with_context(|| format!("writing {}", stop_file.display()))?;
    let deadline = Instant::now() + Duration::from_secs(25);
    while Instant::now() < deadline {
        if !crate::store::home_in_use(&paths).unwrap_or(true) {
            let _ = std::fs::remove_file(&stop_file);
            println!("Stopped Squire.");
            return Ok(0);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let _ = std::fs::remove_file(&stop_file);
    bail!(
        "Squire did not stop within 25 seconds. If it is managed as a background service, \
         run `squire service uninstall`."
    )
}
