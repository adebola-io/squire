//! Runtime resolution and the isolation that confines an ACP agent to
//! Squire's tools.
//!
//! Antigravity reads its isolation from an ephemeral `TempDir` under
//! `<squire_home>/acp/sessions/`, holding its agent definition and MCP config
//! (with a per-session bearer token); the directory is removed on drop and
//! swept on startup. Sign-in state persists in
//! `<squire_home>/acp/providers/<id>/app-data`.
//!
//! Claude Code is isolated by the session request instead: Squire's MCP
//! server, a system prompt and an options block that disables every built-in
//! tool (see `acp::client::session_meta`). It keeps no runtime files of ours.
//!
//! The boundary has three layers: the agent is granted no native tools; the
//! session allows only the `squire` MCP server; and the client rejects every
//! permission request the agent still makes.
//!
//! One exception: Antigravity passes a tool's image to its model only when it
//! is a few kilobytes; a larger one is saved under its `brain` folder and the
//! model gets the path. So Antigravity keeps its `view_file` tool, and the
//! client approves reads of those saved files alone (`acp::client`). Since
//! Antigravity reads files in its working folder without asking, it starts in
//! an empty folder of its own (`antigravity_workdir`).

use super::{
    mcp_bridge,
    types::{
        AcpDriver, AcpRuntimeConfig, AdapterInfo, ResolvedRuntime, RuntimeKind, SignInCommand,
        API_KEY_ENV,
    },
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Map};
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs,
    path::{Path, PathBuf},
};
use tempfile::TempDir;

/// The first Antigravity release that runs with only the tools its agent
/// definition and settings grant.
const MIN_ANTIGRAVITY: semver::Version = semver::Version::new(1, 5, 0);

/// The adapter's package name, which it reports as its `agentInfo` name.
pub const CLAUDE_ADAPTER_PACKAGE: &str = "@agentclientprotocol/claude-agent-acp";

/// The first adapter release Squire is tested against. The adapter is at 0.x,
/// where any release may change behavior, so the supported range pins the
/// minor version.
pub const CLAUDE_ADAPTER_MIN: semver::Version = semver::Version::new(0, 113, 0);

/// The first adapter release Squire has not been tested against. Widening the
/// range means rerunning the plan's verification checks on the new version.
pub const CLAUDE_ADAPTER_NEXT_UNTESTED: semver::Version = semver::Version::new(0, 114, 0);

/// The executable the adapter installs as, for both install styles.
const CLAUDE_ADAPTER_BIN: &str = "claude-agent-acp";

/// Name of the app-data directory inside each session's `--gemini-dir`; it
/// links to the persistent one so sign-in survives across sessions.
const APP_DATA_DIR: &str = "squire-acp";

/// Claude Code's own default cap on an MCP tool result is 25,000 tokens.
/// Squire's inline tool output budgets fit well inside this, with room for a
/// long read or shell result.
const MAX_MCP_OUTPUT_TOKENS: &str = "50000";

/// Variables that would outrank the user's Claude subscription login, or put
/// the session's MCP bearer token on a command line. The subscription pays
/// only when none of these is present (plan 048, D8).
const CLAUDE_ENV_REMOVED: &[&str] = &[
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_API_KEY",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "ANTHROPIC_PROFILE",
    "ANTHROPIC_FEDERATION_RULE_ID",
    "ANTHROPIC_ORGANIZATION_ID",
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CODE_EXECUTABLE",
];

pub struct PreparedLaunch {
    pub driver: AcpDriver,
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// Variables removed from the environment the child would inherit.
    pub env_remove: Vec<String>,
    pub cwd: PathBuf,
    /// Removed when the launched client is dropped.
    pub session_dir: Option<TempDir>,
    /// Where Antigravity saves the tool images too large to pass to its
    /// model; the only place its own reads are approved.
    pub media_dir: Option<PathBuf>,
}

/// Everything a driver needs to lay out a launch.
pub struct LaunchContext<'a> {
    pub driver: AcpDriver,
    pub squire_home: &'a Path,
    pub profile_id: &'a str,
    pub runtime: &'a ResolvedRuntime,
    pub api_key: Option<&'a str>,
    pub cwd: &'a Path,
    pub mcp: Option<McpEndpoint<'a>>,
    /// Squire's own PATH, which on Unix is the login shell's.
    pub command_path: &'a OsStr,
    /// The directory of Squire's embedded Node.js, for a runtime that needs
    /// one (`needs_node`).
    pub node_dir: Option<&'a Path>,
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
/// runtime the driver looks for. `None` when neither exists.
pub fn resolve_runtime(
    driver: AcpDriver,
    cfg: &AcpRuntimeConfig,
    command_path: &OsStr,
) -> Result<Option<ResolvedRuntime>> {
    let Some(command) = cfg.command.as_deref() else {
        return Ok(match driver {
            AcpDriver::Antigravity => find_executable_on_path("agy").map(|path| ResolvedRuntime {
                kind: RuntimeKind::Detected,
                command: path.to_string_lossy().into_owned(),
                args: vec!["acp".into()],
            }),
            AcpDriver::ClaudeAgent => {
                find_claude_adapter(command_path).map(|path| ResolvedRuntime {
                    kind: RuntimeKind::Detected,
                    command: path.to_string_lossy().into_owned(),
                    args: Vec::new(),
                })
            }
        });
    };
    let found = match driver {
        AcpDriver::Antigravity => find_executable_on_path(command),
        AcpDriver::ClaudeAgent => find_on_command_path(command, command_path),
    };
    let path = found.with_context(|| {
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

/// The directories user-level installers and package managers put programs in,
/// beyond PATH.
fn user_program_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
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
    dirs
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
    dirs.extend(user_program_dirs());
    dirs.into_iter()
        .find_map(|dir| resolve_executable_candidate(dir.join(name)))
}

/// The adapter the user installed, looked for where their own shell and then
/// Squire's process would find it. An install visible in the user's login
/// shell — under nvm or Homebrew Node, say — is found without a command.
fn find_claude_adapter(command_path: &OsStr) -> Option<PathBuf> {
    find_on_command_path(CLAUDE_ADAPTER_BIN, command_path)
}

/// `name` as the user's own shell would resolve it: a path as given, or a bare
/// name looked up on `command_path` first, then where Squire's process looks.
fn find_on_command_path(name: &str, command_path: &OsStr) -> Option<PathBuf> {
    if Path::new(name).components().count() > 1 {
        return find_executable_on_path(name);
    }
    std::env::split_paths(command_path)
        .find_map(|dir| resolve_executable_candidate(dir.join(name)))
        .or_else(|| find_executable_on_path(name))
}

/// Whether `command` runs on Node.js: an npm install of the adapter is a
/// `#!/usr/bin/env node` script, or on Windows a `.cmd` shim. The standalone
/// archive's executable carries its own runtime.
pub fn needs_node(command: &Path) -> bool {
    let shim = command
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ["cmd", "bat", "ps1"]
                .iter()
                .any(|s| ext.eq_ignore_ascii_case(s))
        });
    if shim {
        return true;
    }
    let mut start = [0u8; 2];
    fs::File::open(command)
        .and_then(|mut file| std::io::Read::read_exact(&mut file, &mut start))
        .is_ok_and(|()| &start == b"#!")
}

/// The commands that sign in to Claude Code from a terminal, with the
/// adapter's path quoted for this computer's shell (PowerShell on Windows).
/// `--cli` makes the adapter run its Claude CLI with the rest of the
/// arguments; the methods match the adapter's `src/auth-methods.ts`.
pub fn claude_sign_in_commands(runtime: &ResolvedRuntime) -> Vec<SignInCommand> {
    [("claudeai", "--claudeai"), ("console", "--console")]
        .into_iter()
        .map(|(method, flag)| {
            let mut words = vec![runtime.command.as_str()];
            words.extend(runtime.args.iter().map(String::as_str));
            words.extend(["--cli", "auth", "login", flag]);
            SignInCommand {
                method,
                command: shell_command(&words),
            }
        })
        .collect()
}

fn shell_command(words: &[&str]) -> String {
    let plain = |word: &str| {
        !word.is_empty()
            && word
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c))
    };
    if cfg!(windows) {
        let quoted: Vec<String> = words
            .iter()
            .map(|word| {
                if plain(word) {
                    word.to_string()
                } else {
                    format!("'{}'", word.replace('\'', "''"))
                }
            })
            .collect();
        // PowerShell runs a quoted command only through the call operator.
        format!("& {}", quoted.join(" "))
    } else {
        words
            .iter()
            .map(|word| {
                if plain(word) {
                    word.to_string()
                } else {
                    format!("'{}'", word.replace('\'', "'\\''"))
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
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

/// Confirms from its `initialize` response that the program is the runtime
/// this driver expects and recent enough to be confined. Anything
/// unidentified is refused. The `Ok` text names the version.
pub fn verify_adapter(driver: AcpDriver, adapter: &AdapterInfo) -> Result<String, String> {
    match driver {
        AcpDriver::Antigravity => verify_antigravity(adapter),
        AcpDriver::ClaudeAgent => verify_claude_agent(adapter),
    }
}

fn verify_antigravity(adapter: &AdapterInfo) -> Result<String, String> {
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

fn verify_claude_agent(adapter: &AdapterInfo) -> Result<String, String> {
    let name = adapter.name.as_deref().unwrap_or("an unnamed program");
    if name != CLAUDE_ADAPTER_PACKAGE {
        return Err(format!(
            "This program says it's `{name}`, not `{CLAUDE_ADAPTER_PACKAGE}`."
        ));
    }
    let Some(version) = adapter.version.as_deref() else {
        return Err(
            "Squire couldn't tell which version of the Claude Code adapter this is.".into(),
        );
    };
    let Ok(parsed) = semver::Version::parse(version.trim_start_matches('v')) else {
        return Err(format!(
            "Squire doesn't recognize Claude Code adapter version `{version}`."
        ));
    };
    if parsed < CLAUDE_ADAPTER_MIN || parsed >= CLAUDE_ADAPTER_NEXT_UNTESTED {
        return Err(format!(
            "The Claude Code adapter {version} is outside the range Squire supports, \
             {CLAUDE_ADAPTER_MIN} up to {CLAUDE_ADAPTER_NEXT_UNTESTED}. {}",
            install_hint()
        ));
    }
    let caps = adapter.capabilities;
    if !caps.http_mcp || !caps.system_prompt {
        return Err(format!(
            "The Claude Code adapter {version} doesn't offer the session features Squire needs \
             (an HTTP MCP server and a system prompt). {}",
            install_hint()
        ));
    }
    Ok(format!("Claude Code adapter {version}"))
}

/// Both install styles of the supported adapter version, for the status the
/// user sees when no adapter is found.
pub fn install_hint() -> String {
    format!(
        "Install it with `npm install -g {CLAUDE_ADAPTER_PACKAGE}@~{}.{}`, or unpack the \
         standalone archive from https://github.com/agentclientprotocol/claude-agent-acp/releases \
         into a folder and link its `{CLAUDE_ADAPTER_BIN}` into ~/.local/bin.",
        CLAUDE_ADAPTER_MIN.major, CLAUDE_ADAPTER_MIN.minor
    )
}

/// Lays out a launch of `ctx.runtime`. Antigravity gets an isolated session
/// directory; with `mcp`, the agent sees that session's Squire tools, and
/// without it (probing, sign-in), it sees no tools.
pub fn prepare_launch(ctx: &LaunchContext<'_>) -> Result<PreparedLaunch> {
    match ctx.driver {
        AcpDriver::Antigravity => prepare_antigravity(ctx),
        AcpDriver::ClaudeAgent => prepare_claude_agent(ctx),
    }
}

fn prepare_antigravity(ctx: &LaunchContext<'_>) -> Result<PreparedLaunch> {
    ensure!(
        is_confinable(ctx.runtime),
        "Squire can only run the Antigravity CLI, as `agy acp`. `{}` isn't that; check the command under Advanced.",
        ctx.runtime.command
    );
    let app_dir = ctx
        .squire_home
        .join("acp")
        .join("providers")
        .join(ctx.profile_id)
        .join("app-data");
    fs::create_dir_all(&app_dir)?;
    write_isolated_settings(&app_dir)?;

    let sessions_root = ctx.squire_home.join("acp").join("sessions");
    fs::create_dir_all(&sessions_root)?;
    let session_dir = TempDir::new_in(&sessions_root)?;
    let gemini_dir = session_dir.path().join("gemini");
    let config_dir = gemini_dir.join("config");
    let agents_dir = config_dir.join("agents");
    fs::create_dir_all(&agents_dir)?;
    link_app_data_dir(&app_dir, &gemini_dir.join(APP_DATA_DIR))?;
    fs::write(agents_dir.join("squire.md"), agent_definition())?;

    let mut servers = Map::new();
    if let Some(mcp) = &ctx.mcp {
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

    let mut args = ctx.runtime.args.clone();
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
        driver: AcpDriver::Antigravity,
        command: PathBuf::from(&ctx.runtime.command),
        args,
        env: ctx
            .api_key
            .map(|key| (API_KEY_ENV.to_string(), key.to_string()))
            .into_iter()
            .collect(),
        env_remove: Vec::new(),
        cwd: ctx.cwd.to_path_buf(),
        session_dir: Some(session_dir),
        media_dir: Some(app_dir.join("brain")),
    })
}

/// Antigravity's working folder: empty, and its own. Antigravity reads files
/// in its working folder without asking, even with reads denied, so it must
/// not start in one of the user's.
pub fn antigravity_workdir(squire_home: &Path, profile_id: &str) -> Result<PathBuf> {
    let dir = squire_home
        .join("acp")
        .join("providers")
        .join(profile_id)
        .join("workdir");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// The adapter is a `#!/usr/bin/env node` script when installed with npm, so
/// its PATH starts with its own directory, then the user's PATH, then the
/// Node.js Squire ships when it needs one. The Claude CLI it runs comes from
/// its own package.
fn prepare_claude_agent(ctx: &LaunchContext<'_>) -> Result<PreparedLaunch> {
    let command = PathBuf::from(&ctx.runtime.command);
    let mut dirs: Vec<PathBuf> = command
        .parent()
        .map(Path::to_path_buf)
        .into_iter()
        .collect();
    dirs.extend(std::env::split_paths(ctx.command_path));
    dirs.extend(ctx.node_dir.map(Path::to_path_buf));
    let env: BTreeMap<String, String> = [
        // ACP v1: the adapter's v2 preview is not supported yet.
        ("CLAUDE_AGENT_ACP_PROTOCOL".to_string(), "v1".to_string()),
        (
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".to_string(),
            "1".to_string(),
        ),
        (
            "MAX_MCP_OUTPUT_TOKENS".to_string(),
            MAX_MCP_OUTPUT_TOKENS.to_string(),
        ),
        ("PATH".to_string(), join_paths(dirs)?),
    ]
    .into_iter()
    .collect();
    Ok(PreparedLaunch {
        driver: AcpDriver::ClaudeAgent,
        command,
        args: ctx.runtime.args.clone(),
        env,
        env_remove: CLAUDE_ENV_REMOVED
            .iter()
            .map(|name| name.to_string())
            .collect(),
        cwd: ctx.cwd.to_path_buf(),
        session_dir: None,
        media_dir: None,
    })
}

/// A PATH line from `dirs`, keeping the first of any duplicates.
fn join_paths(dirs: Vec<PathBuf>) -> Result<String> {
    let mut unique: Vec<PathBuf> = Vec::with_capacity(dirs.len());
    for dir in dirs {
        if !dir.as_os_str().is_empty() && !unique.contains(&dir) {
            unique.push(dir);
        }
    }
    let joined: OsString =
        std::env::join_paths(&unique).context("PATH has an unusable directory")?;
    Ok(joined.to_string_lossy().into_owned())
}

/// The same behaviour the native prompt uses, so the two cannot drift apart.
const SHARED_BEHAVIOUR: &str = concat!(
    include_str!("../../../prompts/system.md"),
    "\n\n",
    include_str!("../../../prompts/rich-markdown.md")
);

/// What every Squire ACP agent is told, whoever runs it: Antigravity as its
/// agent definition body, Claude Code as an appended system prompt.
pub fn agent_prompt() -> String {
    let tools = mcp_bridge::tool_names()
        .iter()
        .map(|tool| format!("`{tool}`"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut prompt = format!(
        "You are running inside Squire. You can act only through the tools of the `squire` MCP \
         server: {tools}. Terminal commands and Plugin Actions run through Squire's `shell` tool so \
         every call is recorded in the transcript and stops on Stop. Do not use a private local \
         shell, editor, or external MCP server.\n\n\
         Call `{}` once, before your first other tool call, to learn the user's workspace \
         roots, installed skills, Plugin Actions and preferences. Its `personalization` field, \
         when present, holds the preferences the user set themselves in Settings.\n\n",
        mcp_bridge::BOOTSTRAP_TOOL
    );
    prompt.push_str(SHARED_BEHAVIOUR);
    prompt
}

/// What Antigravity is told about the one native tool it keeps.
const OFFLOADED_MEDIA: &str =
    "\n\n`view_file` is only for opening a file that a tool result reports as \
     `[Resource offloaded to file://…]`, which is how Antigravity hands over images too large \
     to show inline. Open that path to see the image. For any other file, use Squire's tools \
     (`read_files`, or `vision.view_image` for images); `view_file` will be refused anywhere \
     else.\n";

/// Antigravity's agent definition: the same prompt, behind the front matter
/// that keeps its native tools off, but for `view_file`, and Squire's MCP
/// server on.
fn agent_definition() -> String {
    let mut definition = "---\n\
         name: squire\n\
         description: Squire-hosted agent restricted to Squire MCP tools.\n\
         tools: [view_file]\n\
         inheritMcp: true\n\
         mainAgent: true\n\
         subagent: false\n\
         ---\n\n"
        .to_string();
    definition.push_str(&agent_prompt());
    definition.push_str(OFFLOADED_MEDIA);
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
pub fn resolve_working_dir(state: &crate::state::AppState) -> Result<PathBuf> {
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
        for (name, version) in [
            (Some("Antigravity ACP"), Some("v1.5.0")),
            (Some("Antigravity ACP"), Some("1.4.12")),
            (Some("Antigravity ACP"), None),
            (Some("Antigravity ACP"), Some("nightly")),
            (Some("Other Agent"), Some("9.0.0")),
            (None, Some("9.0.0")),
        ] {
            assert_eq!(
                verify_adapter(AcpDriver::Antigravity, &adapter(name, version)).is_ok(),
                version == Some("v1.5.0"),
                "{name:?} {version:?}"
            );
        }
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
        let error = prepare_launch(&LaunchContext {
            driver: AcpDriver::Antigravity,
            squire_home: home.path(),
            profile_id: ANTIGRAVITY,
            runtime: &runtime("/bin/sh", &["-c", "true"]),
            api_key: None,
            cwd: home.path(),
            mcp: None,
            command_path: OsStr::new(""),
            node_dir: None,
        })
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
        let resolved = resolve_runtime(
            AcpDriver::Antigravity,
            &configured(&agy.to_string_lossy(), &["acp"]),
            OsStr::new(""),
        )
        .unwrap()
        .expect("the configured command");
        assert_eq!(resolved.kind, RuntimeKind::Custom);
        assert_eq!(resolved.args, ["acp"]);
    }

    #[test]
    fn a_configured_command_that_is_gone_is_reported() {
        let error = resolve_runtime(
            AcpDriver::Antigravity,
            &configured("/definitely/not/here/agy", &["acp"]),
            OsStr::new(""),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("Advanced"), "{error}");
    }
}
