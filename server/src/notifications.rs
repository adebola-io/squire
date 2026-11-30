//! Routine notifications: persisted in `notifications`, broadcast over
//! `/desktop/events`, and shown as an OS alert when no Squire window is visible.
use crate::{
    state::AppState,
    util::{format_timestamp, json_error, now_ms},
};
use anyhow::Result;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use rusqlite::params;
use serde::Serialize;
use serde_json::json;
use std::sync::Arc;

crate::text_enum! {
    /// `notifications.kind` values Routines writes.
    pub enum NotificationKind {
        RoutineRunFinished = "routine_run_finished",
        RoutineRunFailed = "routine_run_failed",
        RoutineNeedsAttention = "routine_needs_attention",
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationRecord {
    pub id: String,
    pub kind: NotificationKind,
    pub routine_id: String,
    /// The run's conversation; absent when the routine could not start a run.
    pub conversation_id: Option<String>,
    pub title: String,
    pub body: Option<String>,
    pub created_at: String,
}

pub fn router() -> Router<AppState> {
    Router::new().route("/notifications/:id/read", post(read_one_handler))
}

async fn read_one_handler(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let Ok(nid) = id.parse::<i64>() else {
        return json_error(StatusCode::BAD_REQUEST, "Invalid notification id");
    };
    match mark_read(&state, nid) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(error) => json_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{error:#}")),
    }
}

/// Persists a notification about a routine run, broadcasts it, and dispatches a
/// best-effort native OS notification when no local Squire window is visible.
pub fn notify_routine(
    state: &AppState,
    kind: NotificationKind,
    routine_id: i64,
    conversation_id: Option<i64>,
    title: &str,
    body: Option<&str>,
) -> Result<()> {
    let title = title.to_owned();
    let body = body.map(str::to_owned);
    let now = now_ms();
    let record = state.store.write_blocking(move |db| {
        db.execute(
            "INSERT INTO notifications(kind, subject_kind, subject_id, title, body, created_at) \
             VALUES (?1, 'routine', ?2, ?3, ?4, ?5)",
            params![kind.as_str(), routine_id, title, body, now],
        )?;
        Ok(NotificationRecord {
            id: db.last_insert_rowid().to_string(),
            kind,
            routine_id: routine_id.to_string(),
            conversation_id: conversation_id.map(|id| id.to_string()),
            title,
            body,
            created_at: format_timestamp(now),
        })
    })?;

    if state.desktop_events.receiver_count() > 0 {
        let payload = json!({
            "type": "notification.created",
            "notification": record,
        });
        let _ = state.desktop_events.send(Arc::from(payload.to_string()));
    }

    if *state.local_viewers.borrow() == 0 && os_notifications_enabled() {
        let store = state.store.clone();
        let id: i64 = record.id.parse()?;
        tokio::spawn(async move {
            let body = record.body.unwrap_or_default();
            if send_os_notification(&record.title, &body).await {
                let shown_at = now_ms();
                let _ = store.write_blocking(move |db| {
                    db.execute(
                        "UPDATE notifications SET os_shown_at = ?2 WHERE id = ?1",
                        params![id, shown_at],
                    )?;
                    Ok(())
                });
            }
        });
    }
    Ok(())
}

pub fn mark_read(state: &AppState, id: i64) -> Result<()> {
    let now = now_ms();
    state.store.write_blocking(move |db| {
        db.execute(
            "UPDATE notifications SET read_at = COALESCE(read_at, ?2) WHERE id = ?1",
            params![id, now],
        )?;
        Ok(())
    })
}

fn os_notifications_enabled() -> bool {
    std::env::var("SQUIRE_DISABLE_OS_NOTIFICATIONS")
        .map(|v| v != "1" && !v.eq_ignore_ascii_case("true"))
        .unwrap_or(true)
}

async fn send_os_notification(title: &str, body: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        let script = r#"on run argv
            set notifTitle to item 1 of argv
            set notifBody to item 2 of argv
            display notification notifBody with title notifTitle subtitle "Squire"
        end run"#;
        let mut cmd = tokio::process::Command::new("osascript");
        cmd.arg("-e").arg(script).arg("--").arg(title).arg(body);
        run_notifier(cmd).await
    }
    #[cfg(target_os = "linux")]
    {
        // Absent or without a session bus on headless servers: that is a
        // quiet `false`, not output in Squire's terminal or service log.
        let mut cmd = tokio::process::Command::new("notify-send");
        cmd.arg("--app-name=Squire").arg("--").arg(title).arg(body);
        run_notifier(cmd).await
    }
    #[cfg(target_os = "windows")]
    {
        let script = r#"
$ErrorActionPreference = 'SilentlyContinue'
[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null
[Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime] | Out-Null
$xml = New-Object Windows.Data.Xml.Dom.XmlDocument
$xml.LoadXml('<toast><visual><binding template="ToastGeneric"><text/><text/></binding></visual></toast>')
$nodes = $xml.GetElementsByTagName('text')
$nodes.Item(0).AppendChild($xml.CreateTextNode($env:SQUIRE_NOTIF_TITLE)) | Out-Null
$nodes.Item(1).AppendChild($xml.CreateTextNode($env:SQUIRE_NOTIF_BODY)) | Out-Null
$toast = New-Object Windows.UI.Notifications.ToastNotification $xml
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('Squire').Show($toast)
"#;
        let mut cmd = tokio::process::Command::new("powershell");
        // Without this, every notification flashes a console window when
        // Squire runs without one (the tray app or a service).
        crate::util::hide_console(cmd.as_std_mut());
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("SQUIRE_NOTIF_TITLE", title)
            .env("SQUIRE_NOTIF_BODY", body);
        run_notifier(cmd).await
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = (title, body);
        false
    }
}

/// Runs a notifier with no inherited output, killed if it hangs (a stalled
/// session bus, say), reporting whether it succeeded.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
async fn run_notifier(mut cmd: tokio::process::Command) -> bool {
    use std::process::Stdio;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    matches!(
        tokio::time::timeout(std::time::Duration::from_secs(10), cmd.status()).await,
        Ok(Ok(status)) if status.success()
    )
}
