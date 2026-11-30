use super::{auth, runtime, text, Client};
use crate::remote::pairing_string::Invitation;
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::io::{self, IsTerminal};

const USAGE: &str = "Usage: squire remote status|invite|list|enable|disable\n       \
    squire remote pair [--allow-ssh]\n       \
    squire remote unpair <name>\n       \
    squire remote ssh-allow|ssh-deny|ssh-setup";
const NO_SSH_HERE: &str = "SSH into this computer needs macOS or Linux.";
const SSH_ALLOWED: &str = "SSH: paired devices can open SSH sessions here";
const SSH_DENIED: &str = "SSH: off, and any open sessions were ended";
const NO_SERVICE: &str = "Couldn't keep Squire running as a service, so it runs until this \
    computer restarts";
const NO_STRING: &str = "The server did not return a pairing string";
const PAIRED: &str = "Paired";
const ALREADY: &str = "Already paired";
const CONTROLLERS: &str = "Can control this device";
const TARGETS: &str = "Controlled by this device";
const NONE: &str = "No paired devices";
const NOT_SIGNED_IN: &str = "Not signed in. Run `squire auth login`.";
const SIGN_IN_FIRST: &str = "Sign in to your Squire account first.";
const STOPPED: &str = "Stopped before signing in. Run the command again when you're ready.";
const NOT_REGISTERED: &str = "Saved the pairing, but couldn't register this computer with your \
    Squire account, so your other computer can't find it yet. Check the connection and run \
    `squire remote pair` again with the same string.";

enum Command<'a> {
    Status,
    Invite,
    List,
    Enable,
    Disable,
    /// A pairing string already read and checked.
    Pair {
        value: String,
        allow_ssh: bool,
    },
    Unpair(&'a str),
    AllowSsh(bool),
    /// What OpenSSH runs as its ProxyCommand; not for people.
    SshProxy(&'a str),
}

impl Command<'_> {
    /// Commands that need Squire running here, starting it if it is not.
    fn starts_squire(&self) -> bool {
        self.sets_up() || matches!(self, Command::SshProxy(_))
    }

    /// Commands that set this computer up, which needs the account signed in.
    fn sets_up(&self) -> bool {
        matches!(
            self,
            Command::Pair { .. } | Command::Enable | Command::Invite
        )
    }
}

pub fn run(args: &[String]) -> Result<()> {
    let _ = dotenvy::dotenv();
    // The whole command and any pairing string are checked before Squire is
    // started or anything is signed in or changed.
    let command = match args {
        [command] if command == "status" => Command::Status,
        [command] if command == "invite" => Command::Invite,
        [command] if command == "list" => Command::List,
        [command] if command == "enable" => Command::Enable,
        [command] if command == "disable" => Command::Disable,
        [command, flags @ ..] if command == "pair" && matches!(flags, [] | [_]) => {
            let allow_ssh = match flags {
                [] => false,
                [flag] if flag == "--allow-ssh" => true,
                _ => bail!(USAGE),
            };
            anyhow::ensure!(!allow_ssh || cfg!(unix), NO_SSH_HERE);
            Command::Pair {
                value: read_pairing_string()?,
                allow_ssh,
            }
        }
        [command, selector] if command == "unpair" => Command::Unpair(selector),
        [command] if command == "ssh-allow" || command == "ssh-deny" => {
            anyhow::ensure!(cfg!(unix), NO_SSH_HERE);
            Command::AllowSsh(command == "ssh-allow")
        }
        [command, host] if command == "ssh-proxy" => Command::SshProxy(host),
        // Writes configuration only: Squire need not be running.
        [command] if command == "ssh-setup" => return crate::cli::ssh_cli::setup(),
        _ => bail!(USAGE),
    };
    let is_ssh_proxy = matches!(command, Command::SshProxy(_));
    let rt = runtime()?;
    let result = rt.block_on(async {
        let client = if matches!(command, Command::Pair { .. }) {
            keep_running().await?
        } else if command.starts_squire() {
            Client::open_or_start().await?
        } else {
            Client::open()?
        };
        if command.sets_up() {
            ensure_signed_in(&client).await?;
        }
        match command {
            Command::Status => status(&client).await,
            Command::Invite => invite(&client).await,
            Command::List => list(&client).await,
            Command::Enable => set_access(&client, true).await,
            Command::Disable => set_access(&client, false).await,
            Command::Pair { value, allow_ssh } => pair(&client, &value, allow_ssh).await,
            Command::Unpair(selector) => unpair(&client, selector).await,
            Command::AllowSsh(allowed) => allow_ssh(&client, allowed).await,
            Command::SshProxy(host) => crate::cli::ssh_cli::proxy(&client, host).await,
        }
    });
    if is_ssh_proxy {
        // `tokio::io::stdin()` uses a blocking OS thread that can stay blocked
        // in `ReadFile` on Windows after the remote end closes; do not let
        // `Runtime::drop` hang process exit waiting for stdin.
        rt.shutdown_background();
    }
    result
}

/// A computer others control is only useful while Squire runs, so pairing
/// keeps it running as a service, unless it already runs some other way.
async fn keep_running() -> Result<Client> {
    if let Some(client) = Client::running().await {
        return Ok(client);
    }
    match crate::service::install() {
        Ok(()) => Client::started().await,
        Err(error) => {
            eprintln!("{NO_SERVICE}: {error:#}");
            Client::open_or_start().await
        }
    }
}

/// The pairing string from the terminal or a pipe, refused here when it is
/// empty, damaged or expired.
fn read_pairing_string() -> Result<String> {
    let value = if io::stdin().is_terminal() {
        rpassword::prompt_password("Paste the pairing string: ")?
    } else {
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        line
    };
    let value = value.trim().to_owned();
    Invitation::decode(&value, chrono::Utc::now().timestamp())?;
    Ok(value)
}

/// Runs the account sign-in first when this installation isn't signed in.
async fn ensure_signed_in(client: &Client) -> Result<()> {
    let account = client.get("account").await?;
    if text(&account, "/state") == "connected" {
        return Ok(());
    }
    println!("{SIGN_IN_FIRST}");
    if !auth::approve(client).await? {
        bail!(STOPPED);
    }
    Ok(())
}

async fn status(client: &Client) -> Result<()> {
    let identity = client.get("remote/identity").await?;
    let access = client.get("remote").await?;
    println!("{}", text(&identity, "/name"));
    let signed_in = access.get("accountConnected").and_then(Value::as_bool);
    if signed_in != Some(true) {
        println!("{NOT_SIGNED_IN}");
        return Ok(());
    }
    println!("Remote Access: {}", access_word(&access));
    Ok(())
}

async fn invite(client: &Client) -> Result<()> {
    let value = client.post("remote/invitations", json!({})).await?;
    let string = value.get("pairingString").and_then(Value::as_str);
    println!("{}", string.context(NO_STRING)?);
    Ok(())
}

/// Pairs, then turns on what being controlled needs: Remote Access, which
/// the other computer reaches this one through, and SSH when asked.
async fn pair(client: &Client, value: &str, ssh: bool) -> Result<()> {
    let body = json!({ "pairingString": value });
    let value = client.post("remote/pair", body).await?;
    // Saved here is not enough: the other computer finds this one through the
    // account, so an unregistered pairing is not working yet.
    if value.get("registered").and_then(Value::as_bool) != Some(true) {
        bail!(NOT_REGISTERED);
    }
    let changed = value.get("changed").and_then(Value::as_bool);
    println!(
        "{}",
        if changed == Some(false) {
            ALREADY
        } else {
            PAIRED
        }
    );
    let access = client.get("remote").await?;
    if access.get("enabled").and_then(Value::as_bool) != Some(true) {
        set_access(client, true).await?;
    }
    if ssh {
        allow_ssh(client, true).await?;
        let identity = client.get("remote/identity").await?;
        println!(
            "From the other computer, connect with: squire ssh {}",
            crate::cli::ssh_cli::slug(text(&identity, "/name"))
        );
    }
    Ok(())
}

async fn allow_ssh(client: &Client, allowed: bool) -> Result<()> {
    client
        .post("remote/ssh/settings", json!({ "enabled": allowed }))
        .await?;
    println!("{}", if allowed { SSH_ALLOWED } else { SSH_DENIED });
    Ok(())
}

async fn unpair(client: &Client, selector: &str) -> Result<()> {
    let name = match_name(client, selector).await;
    let body = json!({ "selector": selector });
    client.post("remote/unpair", body).await?;
    println!("Removed {}", name.as_deref().unwrap_or("the device"));
    Ok(())
}

async fn list(client: &Client) -> Result<()> {
    let value = client.get("remote/devices").await?;
    let mut controllers = entries(&value, "/controllers");
    controllers.extend(entries(&value, "/pendingPairings"));
    let groups = [
        (CONTROLLERS, controllers),
        (TARGETS, entries(&value, "/targets")),
    ];
    if groups.iter().all(|(_, group)| group.is_empty()) {
        println!("{NONE}");
        return Ok(());
    }
    let every: Vec<&Entry> = groups.iter().flat_map(|(_, group)| group).collect();
    for (heading, group) in groups.iter().filter(|(_, group)| !group.is_empty()) {
        println!("{heading}");
        for entry in group {
            println!("  {}", entry.label(&every));
        }
    }
    Ok(())
}

async fn set_access(client: &Client, enabled: bool) -> Result<()> {
    let body = json!({ "enabled": enabled });
    let value = client.post("remote/set-enabled", body).await?;
    println!("Remote Access: {}", access_word(&value));
    Ok(())
}

fn access_word(status: &Value) -> &'static str {
    let on = status.get("enabled").and_then(Value::as_bool);
    if on != Some(true) {
        return "Off";
    }
    match text(status, "/state") {
        "connected" => "On",
        _ => "Connecting",
    }
}

struct Entry {
    name: String,
    fingerprint: String,
}

impl Entry {
    /// A fingerprint appears only when the name alone would be ambiguous.
    fn label(&self, every: &[&Entry]) -> String {
        let sharing = every
            .iter()
            .filter(|other| same_name(&other.name, &self.name));
        if sharing.count() > 1 {
            format!("{} ({})", self.name, self.fingerprint)
        } else {
            self.name.clone()
        }
    }
}

fn same_name(left: &str, right: &str) -> bool {
    left.trim().eq_ignore_ascii_case(right.trim())
}

fn entries(status: &Value, path: &str) -> Vec<Entry> {
    let list = status.pointer(path).and_then(Value::as_array);
    list.map(|list| {
        list.iter()
            .map(|entry| Entry {
                name: text(entry, "/name").to_owned(),
                fingerprint: text(entry, "/fingerprint").to_owned(),
            })
            .collect()
    })
    .unwrap_or_default()
}

async fn match_name(client: &Client, selector: &str) -> Option<String> {
    let value = client.get("remote/devices").await.ok()?;
    let wanted = selector.trim();
    let compact = wanted.replace('-', "");
    for path in ["/controllers", "/pendingPairings", "/targets"] {
        let found = entries(&value, path).into_iter().find(|entry| {
            let by_name = same_name(&entry.name, wanted);
            let by_fingerprint = entry.fingerprint.eq_ignore_ascii_case(wanted)
                || entry
                    .fingerprint
                    .replace('-', "")
                    .eq_ignore_ascii_case(&compact);
            by_name || by_fingerprint
        });
        if let Some(entry) = found {
            return Some(entry.name);
        }
    }
    None
}
