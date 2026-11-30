//! `squire action` CLI subcommand: invokes and inspects Plugin Actions over
//! Squire's loopback `/internal/action` bridge.

use serde_json::{json, Value};
use std::io::{self, Read, Write};

const OUTSIDE_SESSION_ERROR: &str = "squire action can only run inside a Squire shell session.";

const USAGE: &str = "\
USAGE:
    squire action <plugin.action> [json | -]
    squire action list [plugin]
    squire action search <keywords...>
    squire action help <plugin.action>
    squire action <plugin.action> --help

When [json] is omitted or `-`, arguments are read as a JSON object from stdin
(empty stdin defaults to `{}`).";

#[derive(Debug, PartialEq, Eq)]
enum ParsedCommand {
    Usage { to_stderr: bool },
    Run(ActionCommand),
}

#[derive(Debug, PartialEq, Eq)]
enum ActionCommand {
    List { plugin: Option<String> },
    Search { keywords: Vec<String> },
    Help { target: String },
    Invoke { action: String, arg: Option<String> },
}

fn parse_args(args: &[String]) -> Result<ParsedCommand, String> {
    let Some(first) = args.first().map(String::as_str) else {
        return Ok(ParsedCommand::Usage { to_stderr: true });
    };
    match first {
        "-h" | "--help" => Ok(ParsedCommand::Usage { to_stderr: false }),
        "list" if args.len() <= 2 => Ok(ParsedCommand::Run(ActionCommand::List {
            plugin: args.get(1).cloned(),
        })),
        "list" => Err("Usage: squire action list [plugin]".into()),
        "search" if args.len() >= 2 => Ok(ParsedCommand::Run(ActionCommand::Search {
            keywords: args[1..].to_vec(),
        })),
        "search" => Err("Usage: squire action search <keywords...>".into()),
        "help" if args.len() == 2 => Ok(ParsedCommand::Run(ActionCommand::Help {
            target: args[1].clone(),
        })),
        "help" => Err("Usage: squire action help <plugin.action>".into()),
        action if args.get(1).is_some_and(|a| a == "--help" || a == "-h") => {
            if args.len() > 2 {
                return Err(format!("Usage: squire action {action} --help"));
            }
            Ok(ParsedCommand::Run(ActionCommand::Help {
                target: action.to_string(),
            }))
        }
        action if args.len() <= 2 => Ok(ParsedCommand::Run(ActionCommand::Invoke {
            action: action.to_string(),
            arg: args.get(1).cloned(),
        })),
        action => Err(format!("Usage: squire action {action} [json | -]")),
    }
}

fn read_action_args(inline: Option<&str>, stdin: &mut dyn Read) -> Result<Value, String> {
    let raw = match inline {
        Some(arg) if arg != "-" => arg.to_string(),
        _ => {
            let mut buf = String::new();
            stdin
                .read_to_string(&mut buf)
                .map_err(|e| format!("Failed to read stdin: {e}"))?;
            if buf.trim().is_empty() {
                return Ok(json!({}));
            }
            buf
        }
    };
    let parsed: Value =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid JSON arguments: {e}"))?;
    if !parsed.is_object() {
        return Err("Action arguments must be a JSON object.".into());
    }
    Ok(parsed)
}

pub fn run(args: &[String]) -> i32 {
    let url = std::env::var("SQUIRE_ACTION_URL").ok();
    let token = std::env::var("SQUIRE_ACTION_TOKEN").ok();
    let cwd = std::env::current_dir()
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    run_with_io(
        args,
        url.as_deref(),
        token.as_deref(),
        cwd.as_deref(),
        &mut io::stdin().lock(),
        &mut io::stdout().lock(),
        &mut io::stderr().lock(),
    )
}

fn run_with_io(
    args: &[String],
    action_url: Option<&str>,
    action_token: Option<&str>,
    cwd: Option<&str>,
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let cmd = match parse_args(args) {
        Ok(ParsedCommand::Usage { to_stderr: true }) => {
            let _ = writeln!(stderr, "{USAGE}");
            return 2;
        }
        Ok(ParsedCommand::Usage { to_stderr: false }) => {
            let _ = writeln!(stdout, "{USAGE}");
            return 0;
        }
        Ok(ParsedCommand::Run(cmd)) => cmd,
        Err(msg) => {
            let _ = writeln!(stderr, "{msg}");
            return 2;
        }
    };
    let (Some(url), Some(token)) = (
        action_url.filter(|s| !s.is_empty()),
        action_token.filter(|s| !s.is_empty()),
    ) else {
        let _ = writeln!(stderr, "{OUTSIDE_SESSION_ERROR}");
        return 2;
    };
    match crate::cli::runtime() {
        Ok(rt) => rt.block_on(execute(cmd, url, token, cwd, stdin, stdout, stderr)),
        Err(e) => {
            let _ = writeln!(stderr, "Failed to initialize runtime: {e}");
            1
        }
    }
}

async fn post_json(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    body: &Value,
    stderr: &mut dyn Write,
) -> Result<Value, i32> {
    let resp = client
        .post(url)
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .json(body)
        .send()
        .await
        .map_err(|e| {
            let msg = if e.is_connect() {
                crate::cli::NOT_RUNNING
            } else {
                "Failed to reach Squire action bridge."
            };
            let _ = writeln!(stderr, "{msg}");
            2
        })?;
    let status = resp.status();
    let payload: Value = resp.json().await.map_err(|e| {
        let _ = writeln!(stderr, "Invalid response from Squire ({status}): {e}");
        1
    })?;
    if !status.is_success() {
        let msg = payload
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("Action failed.");
        let _ = writeln!(stderr, "{msg}");
        if let Some(sig) = payload
            .get("signature")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            let _ = writeln!(stderr, "Expected args: {sig}");
        }
        return Err(1);
    }
    Ok(payload)
}

async fn execute(
    command: ActionCommand,
    action_url: &str,
    token: &str,
    cwd: Option<&str>,
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let client = match reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(stderr, "Failed to build HTTP client: {e}");
            return 1;
        }
    };
    let base = action_url.trim_end_matches('/');
    let query_url = format!("{base}/query");

    let query_body = match command {
        ActionCommand::List { plugin } => json!({ "op": "list", "target": plugin }),
        ActionCommand::Search { keywords } => json!({ "op": "search", "keywords": keywords }),
        ActionCommand::Help { target } => json!({ "op": "help", "target": target }),
        ActionCommand::Invoke { action, arg } => {
            let parsed_args = match read_action_args(arg.as_deref(), stdin) {
                Ok(v) => v,
                Err(error) => {
                    let _ = writeln!(stderr, "{error}");
                    let mut sink = io::sink();
                    if let Ok(resp) = post_json(
                        &client,
                        &query_url,
                        token,
                        &json!({ "op": "signature", "target": action }),
                        &mut sink,
                    )
                    .await
                    {
                        if let Some(sig) = resp
                            .get("signature")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            let _ = writeln!(stderr, "Expected args: {sig}");
                        }
                    }
                    return 1;
                }
            };
            let mut body = json!({ "action": action, "args": parsed_args });
            if let Some(cwd) = cwd.filter(|c| !c.is_empty()) {
                body["cwd"] = Value::String(cwd.to_string());
            }
            let payload = match post_json(&client, base, token, &body, stderr).await {
                Ok(p) => p,
                Err(code) => return code,
            };
            let structured = payload
                .get("structuredContent")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if let Err(e) = serde_json::to_string(&structured).map(|line| {
                let _ = writeln!(stdout, "{line}");
            }) {
                let _ = writeln!(stderr, "Failed to serialize action result: {e}");
                return 1;
            }
            if let Some(dropped) = payload
                .get("droppedAttachments")
                .and_then(Value::as_array)
                .filter(|a| !a.is_empty())
            {
                let names: Vec<&str> = dropped.iter().filter_map(Value::as_str).collect();
                let list = names.join(", ");
                match payload.get("droppedReason").and_then(Value::as_str) {
                    Some("attachment_limit") => {
                        let _ = writeln!(
                            stderr,
                            "Warning: shell call reached the maximum of {} attachments; dropped: {list}",
                            crate::connections::MAX_ATTACHMENTS
                        );
                    }
                    Some("parent_ended") => {
                        let _ = writeln!(
                            stderr,
                            "Warning: parent shell call already ended; dropped attachments: {list}"
                        );
                    }
                    _ => {
                        let _ = writeln!(stderr, "Warning: dropped attachments: {list}");
                    }
                }
            }
            return 0;
        }
    };

    let payload = match post_json(&client, &query_url, token, &query_body, stderr).await {
        Ok(p) => p,
        Err(code) => return code,
    };
    if let Some(text) = payload.get("text").and_then(Value::as_str) {
        let _ = write!(stdout, "{text}");
        if !text.is_empty() && !text.ends_with('\n') {
            let _ = writeln!(stdout);
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{http::StatusCode, response::IntoResponse, routing::post, Json, Router};
    use std::io::Cursor;
    use tokio::net::TcpListener;

    #[test]
    fn parse_args_and_stdin_variants() {
        assert_eq!(
            parse_args(&["list".into()]).unwrap(),
            ParsedCommand::Run(ActionCommand::List { plugin: None })
        );
        assert_eq!(
            parse_args(&["list".into(), "gmail".into()]).unwrap(),
            ParsedCommand::Run(ActionCommand::List {
                plugin: Some("gmail".into())
            })
        );
        assert_eq!(
            parse_args(&["search".into(), "a".into(), "b".into()]).unwrap(),
            ParsedCommand::Run(ActionCommand::Search {
                keywords: vec!["a".into(), "b".into()]
            })
        );
        assert_eq!(
            parse_args(&["help".into(), "g.s".into()]).unwrap(),
            ParsedCommand::Run(ActionCommand::Help {
                target: "g.s".into()
            })
        );
        assert_eq!(
            parse_args(&["g.s".into(), "--help".into()]).unwrap(),
            ParsedCommand::Run(ActionCommand::Help {
                target: "g.s".into()
            })
        );
        assert!(parse_args(&["search".into()]).is_err());

        assert_eq!(
            read_action_args(None, &mut Cursor::new(b"")).unwrap(),
            json!({})
        );
        assert_eq!(
            read_action_args(None, &mut Cursor::new(b"{\"q\":\"hi\"}\n")).unwrap(),
            json!({ "q": "hi" })
        );
        assert_eq!(
            read_action_args(Some("-"), &mut Cursor::new(b"{\"a\":1}")).unwrap(),
            json!({ "a": 1 })
        );
        assert_eq!(
            read_action_args(Some("{\"k\":\"v\"}"), &mut Cursor::new(b"x")).unwrap(),
            json!({ "k": "v" })
        );
        assert!(read_action_args(None, &mut Cursor::new(b"[1,2]")).is_err());

        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(
            run_with_io(
                &["list".into()],
                None,
                None,
                None,
                &mut Cursor::new(b""),
                &mut out,
                &mut err
            ),
            2
        );
        assert!(String::from_utf8_lossy(&err).contains("Squire shell session"));
    }

    #[tokio::test]
    async fn cli_roundtrips_invoke_cwd_query_and_validation_signature() {
        let app = Router::new()
            .route(
                "/internal/action",
                post(|Json(body): Json<Value>| async move {
                    if body["action"] == "bad.args" {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({ "error": "Invalid arguments for `bad.args`: missing query", "signature": "{ query:string! }" })),
                        )
                            .into_response();
                    }
                    (StatusCode::OK, Json(json!({ "structuredContent": { "echo": body["args"], "cwd": body["cwd"] } }))).into_response()
                }),
            )
            .route(
                "/internal/action/query",
                post(|Json(body): Json<Value>| async move {
                    match body["op"].as_str() {
                        Some("list") => Json(json!({ "text": "gmail (2 actions)\n" })).into_response(),
                        Some("search") => Json(json!({ "text": "gmail.search  Search mail\n" })).into_response(),
                        Some("help") => Json(json!({ "text": "gmail.search\nargs: { query:string! }\n" })).into_response(),
                        Some("signature") => Json(json!({ "signature": "{ query:string! }" })).into_response(),
                        _ => (StatusCode::BAD_REQUEST, Json(json!({ "error": "bad op" }))).into_response(),
                    }
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/internal/action", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        // Inline JSON + cwd.
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = execute(
            ActionCommand::Invoke {
                action: "cargo.check".into(),
                arg: Some(r#"{"all":true}"#.into()),
            },
            &url,
            "tok",
            Some("/repo"),
            &mut Cursor::new(b""),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(code, 0);
        assert_eq!(
            serde_json::from_slice::<Value>(&out).unwrap(),
            json!({ "echo": { "all": true }, "cwd": "/repo" })
        );

        // Stdin heredoc / pipe.
        out.clear();
        let code = execute(
            ActionCommand::Invoke {
                action: "gmail.send".into(),
                arg: None,
            },
            &url,
            "tok",
            None,
            &mut Cursor::new(b"{\"subject\":\"hi\"}\n"),
            &mut out,
            &mut err,
        )
        .await;
        assert_eq!(code, 0);
        assert_eq!(
            serde_json::from_slice::<Value>(&out).unwrap()["echo"],
            json!({ "subject": "hi" })
        );

        // Validation error & local invalid JSON both print signature and exit 1.
        for (action, arg) in [("bad.args", "{}"), ("gmail.search", "{bad")] {
            err.clear();
            let code = execute(
                ActionCommand::Invoke {
                    action: action.into(),
                    arg: Some(arg.into()),
                },
                &url,
                "tok",
                None,
                &mut Cursor::new(b""),
                &mut Vec::new(),
                &mut err,
            )
            .await;
            assert_eq!(code, 1);
            assert!(String::from_utf8(err.clone())
                .unwrap()
                .contains("Expected args: { query:string! }"));
        }

        // list / search / help.
        for (cmd, expected) in [
            (ActionCommand::List { plugin: None }, "gmail (2 actions)"),
            (
                ActionCommand::Search {
                    keywords: vec!["email".into()],
                },
                "gmail.search  Search mail",
            ),
            (
                ActionCommand::Help {
                    target: "gmail.search".into(),
                },
                "{ query:string! }",
            ),
        ] {
            out.clear();
            assert_eq!(
                execute(
                    cmd,
                    &url,
                    "tok",
                    None,
                    &mut Cursor::new(b""),
                    &mut out,
                    &mut Vec::new()
                )
                .await,
                0
            );
            assert!(String::from_utf8(out.clone()).unwrap().contains(expected));
        }

        server.abort();
    }
}
