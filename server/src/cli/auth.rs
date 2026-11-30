use super::{runtime, text, Client};
use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::time::Duration;

const USAGE: &str = "Usage: squire auth login|status|logout";
const POLL: Duration = Duration::from_secs(2);
const WAITING: &str = "Waiting for approval in your browser (Ctrl-C stops waiting)";
const STOPPED: &str = "Stopped waiting; the approval can still be finished in the browser";
const NOT_SIGNED_IN: &str = "Not signed in";

pub fn run(args: &[String]) -> Result<()> {
    let _ = dotenvy::dotenv();
    runtime()?.block_on(async {
        match args {
            [command] if command == "login" => {
                sign_in(&Client::open_or_start().await?).await?;
                Ok(())
            }
            [command] if command == "status" => status(&Client::open()?).await,
            [command] if command == "logout" => logout(&Client::open()?).await,
            _ => bail!(USAGE),
        }
    })
}

/// Signs this installation in, or says it already is. False when the person
/// stopped waiting for the approval.
async fn sign_in(client: &Client) -> Result<bool> {
    let status = client.get("account").await?;
    if text(&status, "/state") == "connected" {
        println!("{}", greeting(client, "Already signed in").await);
        return Ok(true);
    }
    approve(client).await
}

/// Starts a sign-in on an installation known not to be signed in and waits
/// for its approval in the browser. False when the person stopped waiting.
pub(crate) async fn approve(client: &Client) -> Result<bool> {
    let started = client.post("account/connect", json!({})).await?;
    println!(
        "Approve this sign-in at:\n{}",
        text(&started, "/approvalUrl")
    );
    println!("Code:\n{}", text(&started, "/userCode"));
    println!("{WAITING}");
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                println!("{STOPPED}");
                return Ok(false);
            }
            _ = tokio::time::sleep(POLL) => {}
        }
        let status = client.get("account").await?;
        match text(&status, "/state") {
            "awaitingApproval" => {}
            "connected" => {
                println!("{}", greeting(client, "Signed in").await);
                return Ok(true);
            }
            _ => return Err(failure(&status)),
        }
    }
}

async fn status(client: &Client) -> Result<()> {
    let status = client.get("account").await?;
    match text(&status, "/state") {
        "connected" => println!("{}", greeting(client, "Signed in").await),
        "awaitingApproval" => {
            println!("Waiting for approval at {}", text(&status, "/approvalUrl"));
            println!("Code: {}", text(&status, "/userCode"));
        }
        _ => println!("{NOT_SIGNED_IN}"),
    }
    Ok(())
}

async fn logout(client: &Client) -> Result<()> {
    let value = client.post("account/disconnect", json!({})).await?;
    println!("Signed out");
    if let Some(warning) = value.get("warning").and_then(Value::as_str) {
        println!("{warning}");
    }
    Ok(())
}

/// A profile read can fail while the account is fine, so it is not an error.
async fn who(client: &Client) -> Option<String> {
    let profile = client.get("account/profile").await.ok()?;
    let name = text(&profile, "/name");
    let email = text(&profile, "/email");
    if name.is_empty() || email.is_empty() {
        return None;
    }
    Some(format!("{name} <{email}>"))
}

async fn greeting(client: &Client, lead: &str) -> String {
    match who(client).await {
        Some(who) => format!("{lead} as {who}"),
        None => lead.to_owned(),
    }
}

/// The server's explanation, or a plain fallback when it gave none.
fn failure(status: &Value) -> anyhow::Error {
    let message = status
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("The sign-in did not complete")
        .to_owned();
    anyhow::anyhow!(message)
}
