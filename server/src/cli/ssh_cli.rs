//! `squire ssh`, OpenSSH's ProxyCommand, and one-time, cross-platform SSH
//! host configuration.
use super::{runtime, Client};
use crate::{
    remote::{SshToken, SSH_PATH, SSH_PROTOCOL, SSH_TOKEN_HEADER},
    storage::StoragePaths,
};
use anyhow::{bail, Context, Result};
use reqwest::{header, StatusCode};
use serde_json::Value;
use std::{
    fs, io,
    io::Write,
    path::{Path, PathBuf},
};
use tokio::io::{copy, AsyncWriteExt};

/// SSH host names for paired devices: `<device>.squire`.
const HOST_SUFFIX: &str = ".squire";
const USAGE: &str = "Usage: squire ssh <device> [ssh options or command]";
const NO_SSH: &str = "Couldn't run ssh. Install OpenSSH's client and try again.";

/// The SSH host name for a device called `name`, as typed after `squire ssh`.
pub(crate) fn slug(name: &str) -> String {
    let mut value = String::new();
    for character in name.chars() {
        if character.is_ascii_alphanumeric() {
            value.push(character.to_ascii_lowercase());
        } else if (character == '-' || character == ' ')
            && !value.ends_with('-')
            && !value.is_empty()
        {
            value.push('-');
        }
    }
    let value = value.trim_matches('-');
    if value.is_empty() {
        "device".to_owned()
    } else {
        value.to_owned()
    }
}

/// Resolve names against *local* pinned pairings, never against the hosted
/// account API. The proxy independently checks the device's pinned identity.
async fn find_device(client: &Client, host: &str) -> Result<(String, String)> {
    let lower = host.to_ascii_lowercase();
    let selector = lower.strip_suffix(HOST_SUFFIX).unwrap_or(&lower);
    let value = client.get("remote/devices").await?;
    let mut matches = value
        .get("targets")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|target| Some((target.get("id")?.as_str()?, target.get("name")?.as_str()?)))
        .filter(|(id, name)| {
            id.eq_ignore_ascii_case(selector)
                || name.eq_ignore_ascii_case(selector)
                || slug(name) == selector
        });
    let (id, name) = matches
        .next()
        .context("No paired device matches that name or ID")?;
    if matches.next().is_some() {
        bail!("More than one paired device has that name. Use its device ID.");
    }
    Ok((id.to_owned(), name.to_owned()))
}

/// `squire ssh <device> [ssh arguments]`: OpenSSH to a paired device, with
/// nothing to configure first. Arguments after the device go to `ssh`, which
/// reads options there too (`squire ssh my-server -L 3000:localhost:3000`).
pub fn run(args: &[String]) -> Result<i32> {
    let [device, rest @ ..] = args else {
        bail!(USAGE);
    };
    // The ID is the host OpenSSH sees: it is unambiguous, and a name may hold
    // characters OpenSSH refuses in a host name.
    let (id, _) = runtime()?
        .block_on(async { find_device(&Client::open_or_start().await?, device).await })?;
    let mut ssh = std::process::Command::new("ssh");
    for (key, value) in options(&std::env::current_exe()?) {
        ssh.arg("-o").arg(format!("{key}={value}"));
    }
    ssh.arg(id).args(rest);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Becoming ssh hands it the terminal and its signals.
        Err(anyhow::Error::new(ssh.exec()).context(NO_SSH))
    }
    #[cfg(windows)]
    {
        use windows::Win32::System::Console::{
            SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_C_EVENT,
        };
        unsafe extern "system" fn ignore_ctrl_c(ctrl_type: u32) -> windows::core::BOOL {
            windows::core::BOOL::from(ctrl_type == CTRL_C_EVENT || ctrl_type == CTRL_BREAK_EVENT)
        }
        // Ignore Ctrl+C in the parent wrapper while OpenSSH owns the console so
        // interrupting a remote command does not kill `squire ssh` prematurely.
        let installed = unsafe { SetConsoleCtrlHandler(Some(ignore_ctrl_c), true).is_ok() };
        let status = ssh.status().context(NO_SSH);
        if installed {
            let _ = unsafe { SetConsoleCtrlHandler(Some(ignore_ctrl_c), false) };
        }
        Ok(status?.code().unwrap_or(1))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let status = ssh.status().context(NO_SSH)?;
        Ok(status.code().unwrap_or(1))
    }
}

/// The OpenSSH options for paired devices. The pinned Noise peer
/// authenticates the host, not SSH's unauthenticated host key, so known
/// hosts are neither checked nor recorded.
fn options(executable: &Path) -> [(&'static str, String); 5] {
    [
        (
            "ProxyCommand",
            format!("{} remote ssh-proxy %h", quoted(&portable_path(executable))),
        ),
        ("StrictHostKeyChecking", "no".to_owned()),
        (
            "UserKnownHostsFile",
            if cfg!(windows) { "NUL" } else { "/dev/null" }.to_owned(),
        ),
        ("PreferredAuthentications", "none".to_owned()),
        ("LogLevel", "ERROR".to_owned()),
    ]
}

/// ProxyCommand: stdout contains exclusively SSH protocol bytes.
pub async fn proxy(client: &Client, device: &str) -> Result<()> {
    let (id, name) = find_device(client, device).await?;
    let token = SshToken::read(&StoragePaths::resolve()?.squire_home)?;
    let response = client
        .http
        .get(client.url(&format!("remote/proxy/{id}{SSH_PATH}")))
        .header(header::CONNECTION, "Upgrade")
        .header(header::UPGRADE, SSH_PROTOCOL)
        .header(SSH_TOKEN_HEADER, token)
        .send()
        .await
        .with_context(|| format!("Could not connect to {name}"))?;
    if response.status() != StatusCode::SWITCHING_PROTOCOLS {
        let status = response.status();
        let raw = response.bytes().await?;
        let message = serde_json::from_slice::<Value>(&raw)
            .ok()
            .and_then(|value| {
                value
                    .get("error")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| format!("Connection refused ({status})"));
        bail!("{name}: {message}");
    }
    let socket = response.upgrade().await?;
    let (mut receiver, mut sender) = tokio::io::split(socket);
    let from_ssh = async {
        let mut stdin = tokio::io::stdin();
        copy(&mut stdin, &mut sender).await?;
        sender.shutdown().await?;
        Ok::<(), io::Error>(())
    };
    let to_ssh = async {
        let mut stdout = tokio::io::stdout();
        copy(&mut receiver, &mut stdout).await?;
        stdout.flush().await?;
        Ok::<(), io::Error>(())
    };
    // SSH may close its input before the target has sent the final output.
    // Do not return until the target's output has been copied.
    tokio::pin!(to_ssh);
    tokio::select! {
        result = &mut to_ssh => result?,
        result = from_ssh => {
            result?;
            to_ssh.await?;
        }
    };
    Ok(())
}

fn portable_path(path: &Path) -> String {
    let path = path.to_string_lossy();
    #[cfg(windows)]
    {
        path.replace('\\', "/")
    }
    #[cfg(not(windows))]
    {
        path.into_owned()
    }
}

fn quoted(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Atomically replace `path` with an owner-only file, writing through a
/// dotfiles-managed symlink rather than over it.
fn write_secure(path: &Path, content: &str) -> Result<()> {
    let target = match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => fs::canonicalize(path)
            .with_context(|| format!("Cannot resolve SSH config symlink {}", path.display()))?,
        Ok(_) => path.to_path_buf(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => path.to_path_buf(),
        Err(error) => return Err(error.into()),
    };
    let parent = target
        .parent()
        .context("No parent directory for SSH configuration")?;
    let mut directory = fs::DirBuilder::new();
    directory.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut directory, 0o700);
    directory.create(parent)?;
    // Temporary files are created owner-only.
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(content.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(&target)?;
    Ok(())
}

/// Replace Squire's stanza, leaving all other SSH configuration intact.
fn replace_block(text: &str, block: &str) -> String {
    let start = format!("# squire:start *{HOST_SUFFIX}");
    let end = format!("# squire:end *{HOST_SUFFIX}");
    let mut lines: Vec<&str> = text.lines().collect();
    if let Some(first) = lines.iter().position(|line| line.trim() == start) {
        if let Some(length) = lines[first..].iter().position(|line| line.trim() == end) {
            lines.drain(first..=first + length);
        }
    }
    let mut updated = lines.join("\n");
    if !updated.is_empty() {
        updated.push('\n');
    }
    format!("{updated}{start}\n{block}\n{end}\n")
}

/// Understand an existing Include even when it is written using ~/ or quotes.
fn contains_include(text: &str, config: &Path, home: &Path) -> bool {
    text.lines().any(|line| {
        let line = line.trim();
        if line.starts_with('#') {
            return false;
        }
        let Some((directive, path)) = line.split_once(char::is_whitespace) else {
            return false;
        };
        if !directive.eq_ignore_ascii_case("Include") {
            return false;
        }
        let path = path.trim().trim_matches('"');
        let expanded = if let Some(rest) = path.strip_prefix("~/") {
            home.join(rest)
        } else {
            PathBuf::from(path)
        };
        expanded == config
    })
}

fn read_or_empty(path: &Path) -> Result<String> {
    match fs::read_to_string(path) {
        Ok(value) => Ok(value),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(error.into()),
    }
}

/// One-time configuration. No device-specific lookup or live target required.
pub fn setup() -> Result<()> {
    let config = StoragePaths::resolve()?
        .squire_home
        .join("ssh")
        .join("config");
    // These options apply only to *.squire.
    let mut block = format!("Host *{HOST_SUFFIX}");
    for (key, value) in options(&std::env::current_exe()?) {
        block.push_str(&format!("\n  {key} {value}"));
    }
    write_secure(&config, &replace_block(&read_or_empty(&config)?, &block))?;

    let user_home = crate::util::home_dir()?;
    let user_config = user_home.join(".ssh").join("config");
    let old = read_or_empty(&user_config)?;
    if !contains_include(&old, &config, &user_home) {
        let include = format!("Include {}", quoted(&portable_path(&config)));
        write_secure(&user_config, &(include + "\n" + &old))?;
    }
    println!("ssh, scp, sftp and editors can now reach paired devices:");
    println!("  ssh <device-name>{HOST_SUFFIX}");
    println!("  zed ssh://<device-name>{HOST_SUFFIX}/");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_drop_punctuation_and_name_non_ascii_devices_generically() {
        assert_eq!(slug("Mac's MacBook Pro"), "macs-macbook-pro");
        assert_eq!(slug("  Alice's Linux \"VM\" "), "alices-linux-vm");
        assert_eq!(slug("東京"), "device");
    }

    #[test]
    fn setup_replaces_only_its_own_stanza_and_is_idempotent() {
        let old = "Host personal\n  HostName personal.example\n# squire:start *.squire\nHost *.squire\n  User old\n# squire:end *.squire\nHost another\n  HostName another.example\n";
        let block = "Host *.squire\n  ProxyCommand /usr/bin/squire remote ssh-proxy %h";
        let updated = replace_block(old, block);
        assert!(updated.contains("Host personal\n  HostName personal.example\n"));
        assert!(updated.contains("Host another\n  HostName another.example\n"));
        assert!(!updated.contains("User old"));
        assert_eq!(updated.matches("# squire:start *.squire").count(), 1);
        assert_eq!(replace_block(&updated, block), updated);
    }

    #[test]
    fn include_recognizes_explicit_and_home_paths() {
        let home = Path::new("/Users/example");
        let config = home.join(".squire/ssh/config");
        assert!(contains_include(
            "Include ~/.squire/ssh/config\n",
            &config,
            home
        ));
        assert!(contains_include(
            "Include \"/Users/example/.squire/ssh/config\"\n",
            &config,
            home
        ));
        assert!(!contains_include(
            "# Include ~/.squire/ssh/config\n",
            &config,
            home
        ));
    }

    #[cfg(unix)]
    #[test]
    fn updates_the_target_of_a_symlink_not_the_symlink() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let config = temp.path().join("real-config");
        fs::write(&config, "before")?;
        let link = temp.path().join("config");
        std::os::unix::fs::symlink(&config, &link)?;
        write_secure(&link, "after")?;
        assert!(fs::symlink_metadata(&link)?.file_type().is_symlink());
        assert_eq!(fs::read_to_string(&config)?, "after");
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn windows_proxy_command_path_uses_forward_slashes() {
        let path = Path::new(r"C:\Program Files\Squire\squire.exe");
        assert_eq!(
            quoted(&portable_path(path)),
            "\"C:/Program Files/Squire/squire.exe\""
        );
    }
}
