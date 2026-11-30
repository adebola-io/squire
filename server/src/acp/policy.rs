//! Runtime resolution and the isolation that confines an Antigravity agent to
//! Squire's tools.
//!
//! Sign-in state persists in `<squire_home>/acp/providers/<id>/app-data`. Each
//! launch gets an ephemeral `TempDir` under `<squire_home>/acp/sessions/` with
//! its agent definition and MCP config (holding a per-session bearer token);
//! it is removed on drop and swept on startup.
//!
//! The boundary has three layers: the agent definition grants no native
//! tools; the isolated `settings.json` denies every native action and allows
//! only the `squire` MCP server; and the client rejects every permission
//! request the agent still makes.

use super::{
    mcp_bridge,
    types::{AcpRuntimeConfig, AdapterInfo, ResolvedRuntime, RuntimeKind, API_KEY_ENV},
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Map};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
use tempfile::TempDir;

/// The first Antigravity release that runs with only the tools its agent
/// definition and settings grant.
const MIN_ANTIGRAVITY: semver::Version = semver::Version::new(1, 5, 0);

/// Name of the app-data directory inside each session's `--gemini-dir`; it
/// links to the persistent one so sign-in survives across sessions.
const APP_DATA_DIR: &str = "squire-acp";

pub struct PreparedLaunch {
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: PathBuf,
    /// Removed when the launched client is dropped.
    pub session_dir: TempDir,
}

/// Where the agent reaches this session's Squire MCP route.
pub struct McpEndpoint<'a> {
    pub url: &'a str,
    pub token: &'a str,
}

/// Removes session directories left behind by an unclean exit.
pub fn sweep_stale_sessions(squire_home: &Path) {
    let Ok(entries) = fs::read_dir(squire_home.join("acp").join("sessions")) else {
        return;
    };
    for entry in entries.flatten() {
        let _ = fs::remove_dir_all(entry.path());
    }
}

/// What Squire runs: the configured command if there is one, otherwise the
/// Antigravity CLI it finds, as `agy acp`. `None` when neither exists.
pub fn resolve_runtime(cfg: &AcpRuntimeConfig) -> Result<Option<ResolvedRuntime>> {
    let Some(command) = cfg.command.as_deref() else {
        return Ok(find_executable_on_path("agy").map(|path| ResolvedRuntime {
            kind: RuntimeKind::Detected,
            command: path.to_string_lossy().into_owned(),
            args: vec!["acp".into()],
        }));
    };
    let path = find_executable_on_path(command).with_context(|| {
        format!("Squire can't find `{command}`. Check the command under Advanced, or clear it.")
    })?;
    Ok(Some(ResolvedRuntime {
        kind: RuntimeKind::Custom,
        command: path.to_string_lossy().into_owned(),
        args: cfg.args.clone(),
    }))
}

fn resolve_executable_candidate(candidate: PathBuf) -> Option<PathBuf> {
    if is_executable_file(&candidate) {
        return Some(candidate);
    }
    #[cfg(windows)]
    {
        // Check Windows executable extensions so an extensionless POSIX shim
        // installed beside `agy.exe`/`agy.cmd` (e.g. by npm) is never chosen.
        for ext in [".exe", ".cmd", ".bat"] {
            let mut with_ext = candidate.as_os_str().to_os_string();
            with_ext.push(ext);
            let path = PathBuf::from(with_ext);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

/// The executable `name` refers to: a path when it has more than one
/// component, otherwise the first match on PATH or where the Antigravity
/// installer and other user-level installers put programs.
pub fn find_executable_on_path(name: &str) -> Option<PathBuf> {
    let given = Path::new(name);
    if given.components().count() > 1 {
        return resolve_executable_candidate(given.to_path_buf());
    }
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    if let Ok(home) = crate::util::home_dir() {
        dirs.extend([
            home.join(".local/bin"),
            home.join(".cargo/bin"),
            home.join("bin"),
        ]);
    }
    #[cfg(target_os = "macos")]
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    #[cfg(windows)]
    dirs.extend(
        std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("agy").join("bin")),
    );

    dirs.into_iter()
        .find_map(|dir| resolve_executable_candidate(dir.join(name)))
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(windows)]
    {
        if !meta.is_file() {
            return false;
        }
        path.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                ext.eq_ignore_ascii_case("exe")
                    || ext.eq_ignore_ascii_case("cmd")
                    || ext.eq_ignore_ascii_case("bat")
                    || ext.eq_ignore_ascii_case("com")
            })
    }
    #[cfg(not(any(unix, windows)))]
    {
        meta.is_file()
    }
}

/// Whether `runtime` is the Antigravity CLI run as `agy acp`, the one entry
/// point that honours the isolated agent definition and settings.
pub fn is_confinable(runtime: &ResolvedRuntime) -> bool {
    let name = Path::new(&runtime.command)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(name.as_str(), "agy" | "agy.exe" | "agy.cmd" | "agy.bat")
        && runtime.args.first().is_some_and(|a| a == "acp")
}

/// Confirms from its `initialize` response that the program is an Antigravity
/// recent enough to be confined. Anything unidentified is refused. The `Ok`
/// text names the version.
pub fn verify_adapter(adapter: &AdapterInfo) -> Result<String, String> {
    let name = adapter.name.as_deref().unwrap_or("an unnamed program");
    if !name.to_ascii_lowercase().contains("antigravity") {
        return Err(format!("This program says it's `{name}`, not Antigravity."));
    }
    let Some(version) = adapter.version.as_deref() else {
        return Err("Squire couldn't tell which version of Antigravity this is.".into());
    };
    let Ok(parsed) = semver::Version::parse(version.trim_start_matches('v')) else {
        return Err(format!(
            "Squire doesn't recognize Antigravity version `{version}`."
        ));
    };
    if parsed < MIN_ANTIGRAVITY {
        return Err(format!(
            "Antigravity {version} is too old. Squire needs {MIN_ANTIGRAVITY} or later."
        ));
    }
    Ok(format!("Antigravity {version}"))
}

/// Lays out an isolated launch of `runtime`. With `mcp`, the agent sees that
/// session's Squire tools; without it (probing, sign-in), it sees no tools.
pub fn prepare_launch(
    squire_home: &Path,
    profile_id: &str,
    runtime: &ResolvedRuntime,
    api_key: Option<&str>,
    cwd: &Path,
    mcp: Option<McpEndpoint<'_>>,
) -> Result<PreparedLaunch> {
    ensure!(
        is_confinable(runtime),
        "Squire can only run the Antigravity CLI, as `agy acp`. `{}` isn't that; check the command under Advanced.",
        runtime.command
    );
    let app_dir = squire_home
        .join("acp")
        .join("providers")
        .join(profile_id)
        .join("app-data");
    fs::create_dir_all(&app_dir)?;
    write_isolated_settings(&app_dir)?;

    let sessions_root = squire_home.join("acp").join("sessions");
    fs::create_dir_all(&sessions_root)?;
    let session_dir = TempDir::new_in(&sessions_root)?;
    let gemini_dir = session_dir.path().join("gemini");
    let config_dir = gemini_dir.join("config");
    let agents_dir = config_dir.join("agents");
    fs::create_dir_all(&agents_dir)?;
    link_app_data_dir(&app_dir, &gemini_dir.join(APP_DATA_DIR))?;
    fs::write(agents_dir.join("squire.md"), agent_definition())?;

    let mut servers = Map::new();
    if let Some(mcp) = mcp {
        let tools: Map<_, _> = mcp_bridge::tool_names()
            .into_iter()
            .map(|tool| (tool.to_string(), json!({ "eager": true })))
            .collect();
        servers.insert(
            "squire".into(),
            json!({
                "serverUrl": mcp.url,
                "headers": { "Authorization": format!("Bearer {}", mcp.token) },
                "tools": tools,
            }),
        );
    }
    fs::write(
        config_dir.join("mcp_config.json"),
        serde_json::to_vec_pretty(&json!({ "mcpServers": servers }))?,
    )?;

    let mut args = runtime.args.clone();
    args.extend([
        "--gemini-dir".to_string(),
        gemini_dir.to_string_lossy().into_owned(),
        "--app-data-dir".to_string(),
        APP_DATA_DIR.to_string(),
        "--disable-telemetry".to_string(),
        "--agent".to_string(),
        "squire".to_string(),
        "--include-default-customizations=false".to_string(),
    ]);
    Ok(PreparedLaunch {
        command: PathBuf::from(&runtime.command),
        args,
        env: api_key
            .map(|key| (API_KEY_ENV.to_string(), key.to_string()))
            .into_iter()
            .collect(),
        cwd: cwd.to_path_buf(),
        session_dir,
    })
}

/// The same behaviour the native prompt uses, so the two cannot drift apart.
const SHARED_BEHAVIOUR: &str = concat!(
    include_str!("../../../prompts/system.md"),
    "\n\n",
    include_str!("../../../prompts/rich-markdown.md")
);

fn agent_definition() -> String {
    let tools = mcp_bridge::tool_names()
        .iter()
        .map(|tool| format!("`{tool}`"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut definition = format!(
        "---\n\
         name: squire\n\
         description: Squire-hosted agent restricted to Squire MCP tools.\n\
         tools: []\n\
         inheritMcp: true\n\
         mainAgent: true\n\
         subagent: false\n\
         ---\n\n\
         You are running inside Squire. You can act only through the tools of the `squire` MCP \
         server: {tools}. Terminal commands and Plugin Actions run through Squire's `shell` tool so \
         every call is recorded in the transcript and stops on Stop. Do not use a private local \
         shell, editor, or external MCP server.\n\n\
         Call `{}` once, before your first other tool call, to learn the user's workspace \
         roots, installed skills, Plugin Actions and preferences. Its `personalization` field, \
         when present, holds the preferences the user set themselves in Settings.\n\n",
        mcp_bridge::BOOTSTRAP_TOOL
    );
    definition.push_str(SHARED_BEHAVIOUR);
    definition
}

/// Antigravity evaluates Deny > Ask > Allow. Every native action is denied
/// outright so commands run through Squire's `shell` (which appears in the
/// transcript with its owner and stops on Stop) rather than the agent's
/// private shell. Squire's MCP server is allowed, yet Antigravity still asks before
/// each of its calls; the client approves those and refuses every other
/// request. Without the allow rule an approved call still fails.
/// `request-review` keeps unlisted actions asking instead of letting
/// `always-proceed` run them unchecked.
fn write_isolated_settings(app_dir: &Path) -> Result<()> {
    let settings = json!({
        "toolPermission": "request-review",
        "permissions": {
            "allow": ["mcp(squire/*)"],
            "deny": [
                "command(*)",
                "unsandboxed(*)",
                "read_file(*)",
                "write_file(*)",
                "read_url(*)",
                "execute_url(*)",
                "download_url(*)"
            ]
        }
    });
    fs::write(
        app_dir.join("settings.json"),
        serde_json::to_vec_pretty(&settings)?,
    )?;
    Ok(())
}

fn link_app_data_dir(target: &Path, link: &Path) -> Result<()> {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link)?;
    #[cfg(windows)]
    {
        // Prefer an NTFS directory junction, which works for standard Windows
        // users without Administrator privileges or Developer Mode. Pass paths
        // via environment variables to PowerShell so `%` or special characters
        // in user profile paths are never expanded or misparsed. Fall back to
        // `symlink_dir` (e.g. on non-NTFS volumes).
        let mut command = std::process::Command::new("powershell.exe");
        crate::util::hide_console(&mut command);
        let junction_ok = command
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "New-Item -ItemType Junction -Path $env:SQUIRE_JUNCTION_LINK -Target $env:SQUIRE_JUNCTION_TARGET | Out-Null",
            ])
            .env("SQUIRE_JUNCTION_LINK", link)
            .env("SQUIRE_JUNCTION_TARGET", target)
            .output()
            .is_ok_and(|out| out.status.success() && link.exists());
        if !junction_ok {
            anyhow::Context::context(
                std::os::windows::fs::symlink_dir(target, link),
                "Windows refused the link that keeps Antigravity's sign-in between chats; turn on Developer Mode to allow it",
            )?;
        }
    }
    Ok(())
}

/// The directory an agent works in: the configured one, else the first
/// workspace root, else the home directory.
pub fn resolve_working_dir(
    state: &crate::state::AppState,
    configured: Option<&str>,
) -> Result<PathBuf> {
    if let Some(dir) = configured {
        let path = PathBuf::from(dir);
        ensure!(
            path.is_dir(),
            "The working directory `{dir}` set for Antigravity does not exist."
        );
        return Ok(path);
    }
    let first_root = crate::roots::list(state)?
        .into_iter()
        .map(|root| PathBuf::from(root.path))
        .find(|path| path.is_dir());
    match first_root {
        Some(root) => Ok(root),
        None => crate::util::home_dir(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acp::types::{AcpCapabilities, ANTIGRAVITY};

    fn adapter(name: Option<&str>, version: Option<&str>) -> AdapterInfo {
        AdapterInfo {
            name: name.map(str::to_string),
            version: version.map(str::to_string),
            capabilities: AcpCapabilities::default(),
            auth_methods: Vec::new(),
        }
    }

    fn runtime(command: &str, args: &[&str]) -> ResolvedRuntime {
        ResolvedRuntime {
            kind: RuntimeKind::Custom,
            command: command.into(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
        }
    }

    #[test]
    fn only_a_recent_antigravity_that_reports_its_version_is_verified() {
        assert!(verify_adapter(&adapter(Some("Antigravity ACP"), Some("v1.5.0"))).is_ok());
        assert!(verify_adapter(&adapter(Some("Antigravity ACP"), Some("1.4.12"))).is_err());
        assert!(verify_adapter(&adapter(Some("Antigravity ACP"), None)).is_err());
        assert!(verify_adapter(&adapter(Some("Antigravity ACP"), Some("nightly"))).is_err());
        assert!(verify_adapter(&adapter(Some("Other Agent"), Some("9.0.0"))).is_err());
        assert!(verify_adapter(&adapter(None, Some("9.0.0"))).is_err());
    }

    #[test]
    fn only_the_antigravity_cli_can_be_confined() {
        assert!(is_confinable(&runtime("/usr/local/bin/agy", &["acp"])));
        // The registry's standalone server rejects the isolation flags and exits.
        assert!(!is_confinable(&runtime("/opt/agy_acp_server.par", &[])));
        assert!(!is_confinable(&runtime("/usr/local/bin/agy", &[])));
        assert!(!is_confinable(&runtime(
            "/usr/local/bin/agy",
            &["chat", "acp"]
        )));
        assert!(!is_confinable(&runtime("/bin/sh", &["acp"])));
    }

    #[test]
    fn launching_refuses_what_it_cannot_confine() {
        let home = tempfile::tempdir().unwrap();
        let error = prepare_launch(
            home.path(),
            ANTIGRAVITY,
            &runtime("/bin/sh", &["-c", "true"]),
            None,
            home.path(),
            None,
        )
        .err()
        .expect("a shell is refused");
        assert!(error.to_string().contains("agy acp"), "{error}");
    }

    #[test]
    fn isolated_settings_deny_every_native_action_and_allow_only_squire() {
        let dir = tempfile::tempdir().unwrap();
        write_isolated_settings(dir.path()).unwrap();
        let settings: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.path().join("settings.json")).unwrap()).unwrap();
        assert_eq!(settings["toolPermission"], "request-review");
        assert_eq!(settings["permissions"]["allow"], json!(["mcp(squire/*)"]));
        let deny = settings["permissions"]["deny"].as_array().unwrap();
        for action in [
            "command",
            "unsandboxed",
            "read_file",
            "write_file",
            "read_url",
            "execute_url",
        ] {
            assert!(
                deny.contains(&json!(format!("{action}(*)"))),
                "{action} is not denied"
            );
        }
    }

    fn configured(command: &str, args: &[&str]) -> AcpRuntimeConfig {
        AcpRuntimeConfig {
            command: Some(command.into()),
            args: args.iter().map(|arg| arg.to_string()).collect(),
            ..AcpRuntimeConfig::default_for(ANTIGRAVITY)
        }
    }

    #[test]
    fn a_configured_command_runs_with_its_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let agy = dir.path().join("agy");
        fs::write(&agy, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&agy, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let resolved = resolve_runtime(&configured(&agy.to_string_lossy(), &["acp"]))
            .unwrap()
            .expect("the configured command");
        assert_eq!(resolved.kind, RuntimeKind::Custom);
        assert_eq!(resolved.args, ["acp"]);
    }

    #[test]
    fn a_configured_command_that_is_gone_is_reported() {
        let error = resolve_runtime(&configured("/definitely/not/here/agy", &["acp"]))
            .unwrap_err()
            .to_string();
        assert!(error.contains("Advanced"), "{error}");
    }
}
