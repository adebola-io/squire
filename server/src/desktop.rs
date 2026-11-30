use crate::{
    browser::{BrowserSetting, BrowserSettingsError},
    connections, local_open, marketplace, personalization, plugins, roots,
    settings::Settings,
    state::AppState,
    util::{html_escape, json_error},
};
use anyhow::{anyhow, bail, ensure, Context};
use axum::{
    extract::ws::{Message, WebSocketUpgrade},
    extract::{DefaultBodyLimit, Multipart, Path, Query, Request, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{any, get, post},
    Extension, Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Arc};
use tokio::{io::AsyncWriteExt, sync::broadcast::error::RecvError};

/// Where [`router`] is mounted.
pub(crate) const ROUTE_PREFIX: &str = "/desktop";
/// The OAuth redirect route registered with MCP authorization servers.
pub(crate) const MCP_OAUTH_CALLBACK_ROUTE: &str = "/plugins/mcp/oauth/callback";
/// Set by a controller on every request it forwards to a paired computer: the
/// address, as the person's browser reaches it, at which the controller
/// forwards back to that computer. A sign-in the target starts must come back
/// there, because the pending authorization lives on the target.
const CALLBACK_BASE: HeaderName = HeaderName::from_static("x-squire-callback-base");
const PROXY_REFUSED: HeaderName = HeaderName::from_static("x-squire-proxy-refused");
const PLUGIN_UPLOAD_BODY_LIMIT_BYTES: usize = 256 * 1024 * 1024;
const MAX_PLUGIN_UPLOADS: usize = 45;
const MAX_PLUGIN_ZIP_COMPRESSED_BYTES: u64 = 128 * 1024 * 1024;
const MAX_PLUGIN_REQUEST_COMPRESSED_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PluginView<'a> {
    id: &'a str,
    name: &'a str,
    version: Option<&'a str>,
    description: &'a str,
    theme_color: &'a str,
    runtime: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    marketplace: Option<&'a plugins::MarketplaceProvenance>,
    /// Whether this HTTP MCP server supports OAuth authorization.
    oauth: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    connection: Option<plugins::ConnectionKind>,
    enabled: bool,
    secrets: &'a [plugins::PluginSecretManifest],
    actions: Vec<PluginActionView<'a>>,
    events: Vec<crate::mcp_events::PluginEventSummary>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PluginActionView<'a> {
    id: &'a str,
    name: &'a str,
    description: &'a str,
    args: Vec<&'a str>,
    mutative: bool,
    enabled: bool,
}

#[derive(Deserialize)]
struct PathBody {
    path: String,
}

#[derive(Deserialize)]
struct PageQuery {
    limit: usize,
    before: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConnectionPageQuery {
    limit: usize,
    before_last_activity_at: Option<String>,
    before_id: Option<String>,
    #[serde(default)]
    q: String,
}

impl ConnectionPageQuery {
    fn cursor(&self) -> Result<Option<(&str, &str)>, Response> {
        match (
            self.before_last_activity_at.as_deref(),
            self.before_id.as_deref(),
        ) {
            (Some(time), Some(id)) => Ok(Some((time, id))),
            (None, None) => Ok(None),
            _ => Err(json_error(
                StatusCode::BAD_REQUEST,
                "Both cursor fields are required",
            )),
        }
    }
}

#[derive(Deserialize)]
struct ConnectionSearchQuery {
    #[serde(default)]
    q: String,
}

#[derive(Deserialize)]
struct BrowseWorkspaceQuery {
    path: Option<String>,
}

#[derive(Deserialize)]
struct EnabledBody {
    enabled: bool,
}

#[derive(Deserialize)]
struct BulkDeleteBody {
    confirmation: String,
}

#[derive(Deserialize)]
struct SecretBody {
    value: String,
}

#[derive(Deserialize)]
struct BrowserSettingsQuery {
    /// Detect installed browsers again instead of using the cached list.
    #[serde(default)]
    refresh: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CompletePairingBody {
    device_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MarketplaceInstallRequest {
    id: String,
    version: String,
    artifact_sha256: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MarketplaceMcpConnectRequest {
    id: String,
    #[serde(default)]
    credentials: HashMap<String, String>,
    #[serde(default)]
    executable_path: Option<String>,
    #[serde(default)]
    oauth: plugins::DirectMcpOAuthOptions,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ConnectionStatusBody {
    attempt_id: String,
}

#[derive(Deserialize)]
struct PluginIconQuery {
    /// `light` or `dark`; anything else (or absent) serves the primary icon.
    variant: Option<String>,
}

impl PluginIconQuery {
    fn scheme(&self) -> Option<plugins::IconScheme> {
        self.variant.as_deref().and_then(plugins::IconScheme::parse)
    }
}

#[derive(Deserialize)]
pub(crate) struct McpOAuthCallbackQuery {
    code: Option<String>,
    state: Option<String>,
    iss: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

fn ok_json(value: impl Serialize) -> Response {
    Json(value).into_response()
}

fn json_result<T: Serialize>(result: anyhow::Result<T>) -> Response {
    match result {
        Ok(value) => ok_json(value),
        Err(error) => json_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{error:#}")),
    }
}

fn json_status_result<T: Serialize>(result: anyhow::Result<T>, status: StatusCode) -> Response {
    match result {
        Ok(value) => ok_json(value),
        Err(error) => json_error(status, format!("{error:#}")),
    }
}

fn option_result<T: Serialize>(result: anyhow::Result<Option<T>>, missing: &str) -> Response {
    match result {
        Ok(Some(value)) => ok_json(value),
        Ok(None) => json_error(StatusCode::NOT_FOUND, missing),
        Err(error) => json_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

/// A refused hosted call: revocation is a state change the client should
/// re-read, not a gateway failure to retry.
fn hosted_result<T: Serialize>(result: anyhow::Result<T>, fallback: StatusCode) -> Response {
    match result {
        Ok(value) => ok_json(value),
        Err(error) => {
            let status = if error.downcast_ref::<crate::account::Revoked>().is_some() {
                StatusCode::CONFLICT
            } else {
                fallback
            };
            json_error(status, format!("{error:#}"))
        }
    }
}

fn plugin_result<T: Serialize>(result: anyhow::Result<T>) -> Response {
    match result {
        Ok(value) => ok_json(value),
        Err(error) => plugin_error(error),
    }
}

/// Answers a Plugin mutation with the same view the listing uses.
fn updated_plugin_result(result: anyhow::Result<plugins::IndexedPlugin>) -> Response {
    match result {
        Ok(plugin) => ok_json(plugin_view(&plugin)),
        Err(error) => plugin_error(error),
    }
}

fn plugin_error(error: anyhow::Error) -> Response {
    let message = format!("{error:#}");
    let status = if ["Plugin `", "Action `", "Secret `", "Service `"]
        .iter()
        .any(|prefix| message.starts_with(prefix))
    {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    };
    json_error(status, message)
}

// Mutations can wait for a cancelled WASM invocation to release plugin files.
// Keep those waits off the runtime workers that drive invocation completion.
async fn blocking_operation<T: Send + 'static>(
    operation: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> anyhow::Result<T> {
    tokio::task::spawn_blocking(operation).await?
}

fn settings_response(state: &AppState, saved: &Settings) -> Value {
    let settings = serde_json::to_value(saved).expect("Settings must serialize");
    let current = serde_json::to_value(&state.config.settings).expect("Settings must serialize");
    json!({
        "settings": settings,
        "restartRequired": settings != current,
    })
}

/// Merge only existing keys, rejecting unknown fields and nested replacements.
/// Writable roots are deliberately enumerated in `update_settings`.
fn merge_settings_patch(current: &mut Value, patch: &Value) -> Result<(), String> {
    let changes = patch
        .as_object()
        .ok_or("Settings changes must be an object")?;
    let target = current
        .as_object_mut()
        .ok_or("Settings must be an object")?;
    for (key, value) in changes {
        let existing = target
            .get_mut(key)
            .ok_or_else(|| format!("Unknown setting: {key}"))?;
        if existing.is_object() {
            merge_settings_patch(existing, value)?;
        } else {
            *existing = value.clone();
        }
    }
    Ok(())
}

async fn update_settings(State(state): State<AppState>, Json(patch): Json<Value>) -> Response {
    let Some(changes) = patch.as_object() else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Settings changes must be an object",
        );
    };
    if let Some(key) = changes
        .keys()
        .find(|key| !matches!(key.as_str(), "ports" | "limits"))
    {
        return json_error(
            StatusCode::BAD_REQUEST,
            format!("Setting is not editable: {key}"),
        );
    }

    let _guard = state.settings_write_lock.lock().unwrap();
    let mut saved = match Settings::load(&state.config.storage) {
        Ok(saved) => saved,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    };
    let mut merged = serde_json::to_value(&saved).expect("Settings must serialize");
    if let Err(error) = merge_settings_patch(&mut merged, &patch) {
        return json_error(StatusCode::BAD_REQUEST, error);
    }
    saved = match serde_json::from_value(merged) {
        Ok(settings) => settings,
        Err(error) => return json_error(StatusCode::BAD_REQUEST, error),
    };
    if let Err(error) = saved.save(&state.config.storage) {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, error);
    }
    ok_json(settings_response(&state, &saved))
}

fn invalid_personalization(field: Option<&str>, message: &str) -> Response {
    let mut fields = serde_json::Map::new();
    if let Some(field) = field {
        fields.insert(field.to_owned(), json!(message));
    }
    (
        StatusCode::BAD_REQUEST,
        Json(json!({
            "code": "invalid_personalization",
            "message": message,
            "fields": fields,
        })),
    )
        .into_response()
}

fn parse_personalization_update(body: Value) -> Result<personalization::Personalization, Response> {
    let preset = body
        .get("preset")
        .and_then(Value::as_str)
        .and_then(personalization::Preset::from_id)
        .ok_or_else(|| invalid_personalization(Some("preset"), "Choose a valid response style."))?;
    let instructions = body
        .get("instructions")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            invalid_personalization(Some("instructions"), "Custom instructions must be text.")
        })?;
    if instructions.chars().count() > personalization::MAX_INSTRUCTIONS {
        let message = format!(
            "Custom instructions cannot exceed {} characters.",
            personalization::MAX_INSTRUCTIONS
        );
        return Err(invalid_personalization(Some("instructions"), &message));
    }
    Ok(personalization::Personalization {
        preset,
        instructions: instructions.to_owned(),
    })
}

async fn update_personalization(
    State(state): State<AppState>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(body)) = body else {
        return invalid_personalization(None, "Invalid personalization request.");
    };
    let value = match parse_personalization_update(body) {
        Ok(value) => value,
        Err(response) => return response,
    };
    json_result(personalization::save(&state.store, &value).map(|()| value))
}

async fn change_browser_settings(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let action = match body.get("action").and_then(Value::as_str) {
        Some("open") => BrowserSetting::Open,
        Some("select") => BrowserSetting::Select,
        Some("reset") => BrowserSetting::Reset,
        _ => {
            return browser_settings_response(Err(BrowserSettingsError {
                code: "invalid_argument".into(),
                message: "Unknown browser setting.".into(),
            }))
        }
    };
    browser_settings_response(state.browser.settings_action(action, &body).await)
}

fn browser_settings_response(result: Result<Value, BrowserSettingsError>) -> Response {
    match result {
        Ok(value) => ok_json(value),
        Err(error) => {
            let status = match error.code.as_str() {
                "confirmation_required" => StatusCode::CONFLICT,
                "browser_unavailable" | "window_unavailable" | "runtime_lost" => {
                    StatusCode::SERVICE_UNAVAILABLE
                }
                "browser_capacity_reached" => StatusCode::TOO_MANY_REQUESTS,
                "invalid_argument" => StatusCode::BAD_REQUEST,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            };
            (status, Json(error)).into_response()
        }
    }
}

pub fn router(state: AppState) -> Router<AppState> {
    shared_routes()
        .merge(local_only_routes())
        .fallback(desktop_not_found)
        .route_layer(middleware::from_fn_with_state(
            state,
            require_desktop_request,
        ))
}

/// The same desktop API for a paired controller, reached through the tunnel.
/// The local Host and Origin guard stays on the local listener, and the
/// local-only route groups are absent, so asking for them finds no route.
/// `allow_direct_offer` is true ONLY on the relay tunnel router so direct QUIC
/// sessions cannot recursively spawn additional UDP endpoints.
pub(crate) fn tunnel_router(
    state: AppState,
    controller: crate::remote::pairing_string::PublicKey,
    cancel: tokio_util::sync::CancellationToken,
    allow_direct_offer: bool,
) -> Router {
    let mut router = Router::new()
        .nest(ROUTE_PREFIX, shared_routes().fallback(desktop_not_found))
        .route(
            "/attachments/:hash",
            get(crate::attachments::paired_attachment),
        )
        .fallback(desktop_not_found);
    if allow_direct_offer {
        router = router.route(
            crate::remote::direct::DIRECT_OFFER_PATH,
            post(crate::remote::direct::handle_offer),
        );
    }
    #[cfg(unix)]
    let router = router.route(crate::remote::SSH_PATH, get(crate::remote::ssh::upgrade));
    let direct_busy = Arc::new(std::sync::atomic::AtomicBool::new(false));
    router
        .layer(middleware::from_fn_with_state(
            (controller, cancel, direct_busy),
            mark_tunnelled,
        ))
        .layer(crate::http::compression_layer())
        .with_state(state)
}

/// Marks a request that came from a paired controller, with the address its
/// controller gave for coming back here. Only the tunnel sets this, so a
/// browser's own `x-squire-callback-base` on the local listener means nothing.
#[derive(Clone)]
pub(crate) struct Tunnelled {
    callback_base: Option<String>,
    pub(crate) controller: crate::remote::pairing_string::PublicKey,
    pub(crate) cancel: tokio_util::sync::CancellationToken,
    pub(crate) direct_busy: Arc<std::sync::atomic::AtomicBool>,
}

async fn mark_tunnelled(
    State((controller, cancel, direct_busy)): State<(
        crate::remote::pairing_string::PublicKey,
        tokio_util::sync::CancellationToken,
        Arc<std::sync::atomic::AtomicBool>,
    )>,
    mut request: Request,
    next: Next,
) -> Response {
    let callback_base = request
        .headers_mut()
        .remove(CALLBACK_BASE)
        .and_then(|value| value.to_str().ok().map(str::to_owned));
    request.extensions_mut().insert(Tunnelled {
        callback_base,
        controller,
        cancel,
        direct_busy,
    });
    next.run(request).await
}

/// State that belongs to this installation alone: the account, turning Remote
/// Access on or off (the tunnel rides on it), pairing, onboarding, and the
/// executable and sign-in an ACP provider runs with.
fn local_only_routes() -> Router<AppState> {
    let router = Router::new()
        .route(
            "/onboarding",
            get(|State(s): State<AppState>| async move {
                json_result(
                    crate::first_run::onboarding_pending(&s)
                        .map(|pending| json!({ "pending": pending })),
                )
            })
            .post(|State(s): State<AppState>| async move {
                json_result(
                    crate::first_run::complete_onboarding(&s)
                        .map(|()| json!({ "pending": false })),
                )
            }),
        )
        .route(
            "/account",
            get(|State(s): State<AppState>| async move { json_result(s.account.status().await) }),
        )
        .route(
            "/account/connect",
            post(|State(s): State<AppState>| async move {
                json_status_result(s.account.connect().await, StatusCode::BAD_REQUEST)
            }),
        )
        .route(
            "/account/verify",
            post(|State(s): State<AppState>| async move {
                hosted_result(
                    s.account
                        .access_token()
                        .await
                        .map(|_| json!({ "authorized": true })),
                    StatusCode::BAD_GATEWAY,
                )
            }),
        )
        .route(
            "/account/profile",
            get(|State(s): State<AppState>| async move {
                hosted_result(s.account.profile().await, StatusCode::BAD_GATEWAY)
            }),
        )
        .route(
            "/account/disconnect",
            post(|State(s): State<AppState>| async move {
                json_result(s.account.disconnect().await)
            }),
        )
        .route(
            "/update",
            get(|State(s): State<AppState>| async move { Json(s.update.status()) }),
        )
        .route(
            "/update/check",
            post(|State(s): State<AppState>| async move {
                hosted_result(s.update.check().await, StatusCode::BAD_GATEWAY)
            }),
        )
        .route(
            "/update/apply",
            post(|State(s): State<AppState>| async move {
                json_status_result(
                    s.update.apply(s.config.storage.squire_home.clone()).await,
                    StatusCode::BAD_REQUEST,
                )
            }),
        )
        .route("/remote/identity", get(crate::remote::pairing::identity))
        .route("/remote/invitations", post(crate::remote::pairing::invite))
        .route("/remote/pair", post(crate::remote::pairing::accept))
        .route("/remote/devices", get(crate::remote::pairing::list))
        .route("/remote/unpair", post(crate::remote::pairing::unpair))
        .route(
            "/remote/apps",
            get(|State(s): State<AppState>| async move {
                hosted_result(s.remote.apps().await, StatusCode::BAD_GATEWAY)
            }),
        )
        .route(
            "/remote/set-enabled",
            post(
                |State(s): State<AppState>, Json(b): Json<EnabledBody>| async move {
                    hosted_result(
                        s.remote.set_enabled(&s, b.enabled).await,
                        StatusCode::BAD_REQUEST,
                    )
                },
            ),
        )
        .route(
            "/remote/account-devices",
            get(|State(s): State<AppState>| async move {
                hosted_result(
                    s.remote
                        .account_devices()
                        .await
                        .map(|devices| json!({ "devices": devices })),
                    StatusCode::BAD_GATEWAY,
                )
            }),
        )
        .route("/remote/complete-pairing", post(remote_complete_pairing))
        .route("/remote/proxy/:device/*path", any(remote_proxy))
        // The index of every paired computer: this computer's own, so no
        // controller may reach it.
        .route("/remote/index/devices", get(crate::remote::index::devices))
        .route(
            "/remote/index/conversations",
            get(crate::remote::index::conversations),
        )
        .route("/remote/index/threads", get(crate::remote::index::threads))
        .route(
            "/remote/index/routines",
            get(crate::remote::index::routines),
        )
        .route("/remote/index/refresh", post(crate::remote::index::refresh))
        .merge(crate::acp::http::settings_router());
    #[cfg(unix)]
    let router = router.merge(crate::remote::ssh::local_routes());
    #[cfg(not(unix))]
    let router = router
        .route(
            "/remote/ssh/settings",
            get(|| async { Json(json!({ "supported": false, "enabled": false })) }),
        )
        .route(
            "/remote/ssh/sessions",
            get(|| async { Json(json!({ "sessions": [] })) }),
        );
    router
}

/// Everything a paired controller may also reach: settings, workspaces,
/// plugins, connections and conversations.
fn shared_routes() -> Router<AppState> {
    Router::new()
        .route("/ping", get(|| async { StatusCode::NO_CONTENT }))
        // Shared because a sign-in started from a controller finishes on the
        // computer that holds it, forwarded there by the controller.
        .route(MCP_OAUTH_CALLBACK_ROUTE, get(mcp_oauth_callback))
        // This computer's Remote Access state, shown to a controller that is
        // looking at it. Turning it off stays local: the tunnel rides on it.
        .route(
            "/remote",
            get(|State(s): State<AppState>| async move { json_result(s.remote.status().await) }),
        )
        // The model provider sign-in of the computer whose agent uses it. The
        // device-code flow finishes in whichever browser the person has.
        .route(
            "/chatgpt/status",
            get(|State(s): State<AppState>| async move {
                json_result(s.agent.chatgpt().map(|auth| auth.status()))
            }),
        )
        .route("/chatgpt/start", post(chatgpt_start))
        .route("/chatgpt/signout", post(chatgpt_signout))
        .route(
            "/settings",
            get(|State(s): State<AppState>| async move {
                json_result(
                    Settings::load(&s.config.storage).map(|saved| settings_response(&s, &saved)),
                )
            })
            .post(update_settings),
        )
        .route(
            "/personalization",
            get(|State(s): State<AppState>| async move {
                json_result(personalization::load(&s.store))
            })
            .put(update_personalization),
        )
        .route(
            "/browser",
            get(
                |State(s): State<AppState>, Query(q): Query<BrowserSettingsQuery>| async move {
                    browser_settings_response(
                        s.browser
                            .settings_action(BrowserSetting::Read, &json!({ "refresh": q.refresh }))
                            .await,
                    )
                },
            )
            .post(change_browser_settings),
        )
        .merge(crate::browser_viewer::router())
        .route("/events", get(events))
        // What a controller follows to keep its index of this computer current.
        .route("/sync/changes", get(crate::sync::changes))
        .route(
            "/workspaces",
            get(|State(s): State<AppState>| async move { json_result(roots::list(&s)) }),
        )
        .route(
            "/workspaces/add",
            post(|State(s): State<AppState>, Json(b): Json<PathBody>| async move {
                json_result(roots::add(&s, &b.path))
            }),
        )
        .route(
            "/workspaces/toggle",
            post(toggle_workspace),
        )
        .route(
            "/workspaces/remove",
            post(|State(s): State<AppState>, Json(b): Json<PathBody>| async move {
                json_result(roots::remove(&s, &b.path))
            }),
        )
        .route(
            "/workspaces/reveal",
            post(|Json(b): Json<PathBody>| async move {
                json_result(local_open::reveal(std::path::Path::new(&b.path)).map(|()| json!(true)))
            }),
        )
        .route(
            "/workspaces/browse",
            get(|Query(q): Query<BrowseWorkspaceQuery>| async move {
                json_result(roots::browse(q.path.as_deref()))
            }),
        )
        .route(
            "/files/open",
            post(|State(s): State<AppState>, Json(b): Json<PathBody>| async move {
                json_status_result(local_open::open(&s, &b.path), StatusCode::BAD_REQUEST)
            }),
        )
        .route(
            "/plugins",
            get(|State(s): State<AppState>| async move {
                json_result(plugins::catalog(&s).map(|catalog| {
                    let plugins: Vec<_> = catalog.index.plugins.iter().map(plugin_view).collect();
                    json!({ "plugins": plugins })
                }))
            }),
        )
        .route(
            "/plugins/marketplace",
            get(|State(s): State<AppState>| async move {
                json_result(marketplace::desktop_snapshot(&s))
            }),
        )
        .route(
            "/plugins/marketplace/refresh",
            post(|State(s): State<AppState>| async move {
                marketplace::refresh(&s).await;
                json_result(marketplace::desktop_snapshot(&s))
            }),
        )
        .route("/plugins/marketplace/icons/:id", get(marketplace_icon))
        .route(
            "/plugins/marketplace/install",
            post(
                |State(s): State<AppState>, Json(r): Json<MarketplaceInstallRequest>| async move {
                    queue_marketplace_wasm(s, r, false)
                },
            ),
        )
        .route(
            "/plugins/marketplace/update",
            post(
                |State(s): State<AppState>, Json(r): Json<MarketplaceInstallRequest>| async move {
                    queue_marketplace_wasm(s, r, true)
                },
            ),
        )
        .route(
            "/plugins/marketplace/mcp/connect",
            post(connect_marketplace_mcp),
        )
        .route(
            "/plugins/marketplace/mcp/candidates/:id/install",
            post(install_marketplace_mcp),
        )
        .route(
            "/plugins/marketplace/operations",
            get(|State(s): State<AppState>| async move { Json(s.marketplace_operations.list()) }),
        )
        .route(
            "/plugins/marketplace/operations/:id/cancel",
            post(|State(s): State<AppState>, Path(id): Path<String>| async move {
                match s.marketplace_operations.cancel(&id) {
                    Some(op) => ok_json(op),
                    None => StatusCode::NOT_FOUND.into_response(),
                }
            }),
        )
        .route("/plugins/delete-all", post(delete_all_plugins))
        .route("/plugins/mcp/connect", post(connect_mcp))
        .route("/plugins/:id/mcp/authorize", post(authorize_mcp_plugin))
        .route(
            "/plugins/:id/connection",
            get(|State(s): State<AppState>, Path(id): Path<String>| async move {
                plugin_result(crate::plugin_connections::get_status(&s, &id).await)
            }),
        )
        .route(
            "/plugins/:id/connection/start",
            post(|State(s): State<AppState>, Path(id): Path<String>| async move {
                plugin_result(crate::plugin_connections::start(&s, &id).await)
            }),
        )
        .route(
            "/plugins/:id/connection/status",
            post(
                |State(s): State<AppState>,
                 Path(id): Path<String>,
                 Json(b): Json<ConnectionStatusBody>| async move {
                    plugin_result(crate::plugin_connections::poll(&s, &id, &b.attempt_id).await)
                },
            ),
        )
        .route(
            "/plugins/:id/connection/disconnect",
            post(|State(s): State<AppState>, Path(id): Path<String>| async move {
                plugin_result(crate::plugin_connections::disconnect(&s, &id).await)
            }),
        )
        .route(
            "/plugins/mcp/candidates/:id/install",
            post(
                |State(s): State<AppState>,
                 Path(id): Path<String>,
                 Json(r): Json<plugins::DirectMcpInstallRequest>| async move {
                    updated_plugin_result(plugins::install_mcp_candidate(&s, &id, r).await)
                },
            ),
        )
        .route(
            "/plugins/mcp/candidates/:id/cancel",
            post(|State(s): State<AppState>, Path(id): Path<String>| async move {
                ok_json(plugins::cancel_mcp_candidate(&s, &id))
            }),
        )
        .route(
            "/plugins/mcp/candidates/:id/status",
            get(|State(s): State<AppState>, Path(id): Path<String>| async move {
                json_result(plugins::mcp_candidate_status(&s, &id))
            }),
        )
        // Package previews are read in the browser from the zip itself, so the
        // archive is uploaded once, at install.
        .route(
            "/plugins/import",
            post(import_plugins).layer(DefaultBodyLimit::max(PLUGIN_UPLOAD_BODY_LIMIT_BYTES)),
        )
        .route(
            "/plugins/:id/set-enabled",
            post(
                |State(s): State<AppState>, Path(id): Path<String>, Json(b): Json<EnabledBody>| async move {
                    updated_plugin_result(
                        blocking_operation(move || plugins::set_plugin_enabled(&s, &id, b.enabled))
                            .await,
                    )
                },
            ),
        )
        .route(
            "/plugins/:id/actions/:name/set-enabled",
            post(
                |State(s): State<AppState>,
                 Path((id, name)): Path<(String, String)>,
                 Json(b): Json<EnabledBody>| async move {
                    updated_plugin_result(
                        blocking_operation(move || {
                            plugins::set_action_enabled(&s, &id, &name, b.enabled)
                        })
                        .await,
                    )
                },
            ),
        )
        .route(
            "/plugins/:id/delete",
            post(|State(s): State<AppState>, Path(id): Path<String>| async move {
                plugin_result(
                    blocking_operation(move || plugins::delete_plugin(&s, &id).map(|()| json!(true)))
                        .await,
                )
            }),
        )
        .route(
            "/plugins/:id/state/clear",
            post(|State(s): State<AppState>, Path(id): Path<String>| async move {
                plugin_result(
                    blocking_operation(move || {
                        plugins::clear_plugin_state(&s, &id).map(|()| json!(true))
                    })
                    .await,
                )
            }),
        )
        .route("/plugins/:id/icon", get(plugin_icon))
        .route(
            "/plugins/:id/secrets",
            get(|State(s): State<AppState>, Path(id): Path<String>| async move {
                plugin_result(plugins::list_plugin_secrets(&s, &id))
            }),
        )
        .route(
            "/plugins/:id/secrets/:name",
            post(
                |State(s): State<AppState>,
                 Path((id, name)): Path<(String, String)>,
                 Json(b): Json<SecretBody>| async move {
                    plugin_result(plugins::set_plugin_secret(&s, &id, &name, &b.value))
                },
            ),
        )
        .route(
            "/plugins/:id/secrets/:name/delete",
            post(
                |State(s): State<AppState>, Path((id, name)): Path<(String, String)>| async move {
                    plugin_result(plugins::delete_plugin_secret(&s, &id, &name))
                },
            ),
        )
        .route(
            "/plugins/:id/secrets/delete-all",
            post(|State(s): State<AppState>, Path(id): Path<String>| async move {
                plugin_result(plugins::delete_all_plugin_secrets(&s, &id))
            }),
        )
        .route(
            "/connections",
            get(
                |State(s): State<AppState>, Query(q): Query<ConnectionSearchQuery>| async move {
                    json_result(connections::list_connection_clients(&s, &q.q))
                },
            ),
        )
        .route("/connections/threads", get(connection_all_threads))
        .route("/connections/:client/threads", get(connection_threads))
        .route(
            "/threads/:id",
            get(|State(s): State<AppState>, Path(id): Path<String>| async move {
                option_result(connections::thread_info(&s, &id), "Missing connection thread")
            }),
        )
        .route(
            "/threads/:id/calls",
            get(
                |State(s): State<AppState>, Path(id): Path<String>, Query(q): Query<PageQuery>| async move {
                    json_result(connections::list_calls(&s, &id, q.limit, q.before.as_deref()))
                },
            ),
        )
        .route(
            "/thread-calls/:id",
            get(|State(s): State<AppState>, Path(id): Path<String>| async move {
                option_result(connections::entry(&s, &id), "Missing activity entry")
            }),
        )
        .route("/threads/delete-all", post(delete_all_threads))
        .route(
            "/threads/:id/delete",
            post(|State(s): State<AppState>, Path(id): Path<String>| async move {
                json_result(
                    blocking_operation(move || {
                        connections::delete_thread(&s, &id).map(|()| json!(true))
                    })
                    .await,
                )
            }),
        )
        .merge(crate::conversations::http::router())
        .merge(crate::routines::http::router())
        .merge(crate::notifications::router())
        .merge(crate::acp::http::status_router())
}

async fn desktop_not_found() -> Response {
    json_error(StatusCode::NOT_FOUND, "not_found")
}

/// Completes a pairing this computer started, then pins the picked computer's
/// key so later sessions need no secret.
async fn remote_complete_pairing(
    State(state): State<AppState>,
    Json(body): Json<CompletePairingBody>,
) -> Response {
    let listed = state.remote.account_devices().await.ok();
    let named = listed
        .as_ref()
        .and_then(|devices| devices.iter().find(|device| device.id == body.device_id))
        .map(|device| (device.name.clone(), device.kind.clone()));
    match state.proxy.pair(&body.device_id, named).await {
        Ok(result) => {
            state.pairing.announce();
            ok_json(result)
        }
        Err(error) => {
            tracing::warn!(device = %body.device_id, "Completing a pairing failed: {error}");
            json_error(StatusCode::BAD_GATEWAY, error.sentence())
        }
    }
}

/// Forwards one request to a paired computer over its tunnel: any method the
/// target serves, with streamed bodies in both directions.
async fn remote_proxy(
    State(state): State<AppState>,
    Path((device, path)): Path<(String, String)>,
    mut request: Request,
) -> Response {
    let query = request
        .uri()
        .query()
        .map(|query| format!("?{query}"))
        .unwrap_or_default();
    let target = format!("/{path}{query}");
    if !state.ssh_token.admits(request.headers()) {
        return json_error(
            StatusCode::FORBIDDEN,
            "Only the account running Squire on this computer can open SSH through it",
        );
    }
    // The token proves something to this computer alone and never travels on.
    request
        .headers_mut()
        .remove(crate::remote::SSH_TOKEN_HEADER);
    let base = request_origin(request.headers(), &state.config)
        .ok()
        .and_then(|origin| proxied_base(origin, &device));
    match base {
        Some(base) => request.headers_mut().insert(CALLBACK_BASE, base),
        None => request.headers_mut().remove(CALLBACK_BASE),
    };
    match state.proxy.forward(&device, target, request).await {
        Ok(mut response) => {
            // This marker is reserved for failures of our proxy, not for
            // HTTP responses returned by the paired computer itself.
            response.headers_mut().remove(&PROXY_REFUSED);
            response
        }
        Err(error) => {
            tracing::warn!(%device, "Paired proxy failed: {error}");
            // The computer itself may answer 502 too, so the refusal is named
            // by a header of our own (plan 041, section 4).
            let mut response = json_error(error.status(), error.sentence());
            response
                .headers_mut()
                .insert(PROXY_REFUSED, HeaderValue::from_static("1"));
            response
        }
    }
}

/// `origin` followed by this listener's proxy route for `device`, which the
/// browser can load and this computer forwards to that device.
fn proxied_base(mut origin: url::Url, device: &str) -> Option<HeaderValue> {
    origin.path_segments_mut().ok()?.clear().extend([
        ROUTE_PREFIX.trim_start_matches('/'),
        "remote",
        "proxy",
        device,
    ]);
    HeaderValue::from_str(origin.as_str()).ok()
}

async fn chatgpt_start(State(state): State<AppState>) -> Response {
    let auth = match state.agent.chatgpt() {
        Ok(auth) => auth,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    };
    json_status_result(
        auth.start().map(|()| json!({"started": true})),
        StatusCode::BAD_REQUEST,
    )
}

async fn chatgpt_signout(State(state): State<AppState>) -> Response {
    let result = async {
        state.agent.chatgpt()?.sign_out().await?;
        Ok(json!({"signedOut": true}))
    }
    .await;
    json_result(result)
}

/// The local window's own events, and a paired controller's view of them.
///
/// A local socket also says whether its window is visible, which is what keeps
/// the index of paired computers running (plan 041, section 3). A tunnelled
/// socket is another computer's window, so it neither counts as a local viewer
/// nor ever receives this computer's own index events.
async fn events(
    State(state): State<AppState>,
    tunnelled: Option<Extension<Tunnelled>>,
    ws: WebSocketUpgrade,
) -> Response {
    let index_hidden = tunnelled.is_some();
    let mut viewer = tunnelled
        .is_none()
        .then(|| crate::remote::index::Viewer::new(state.local_viewers.clone()));
    ws.on_upgrade(move |mut socket| async move {
        let mut events = state.desktop_events.subscribe();
        loop {
            let event = tokio::select! {
                event = events.recv() => event,
                message = socket.recv() => {
                    match message {
                        Some(Ok(Message::Text(text))) => {
                            if let (Some(visible), Some(viewer)) = (visibility(&text), viewer.as_mut()) {
                                viewer.set(visible);
                            }
                        }
                        // Closed or failed, which withdraws this window's count.
                        None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                        Some(Ok(_)) => {}
                    }
                    continue;
                }
            };
            let batch = match event {
                Ok(event) => vec![event],
                Err(RecvError::Lagged(_)) => AppState::resync_events().to_vec(),
                Err(RecvError::Closed) => break,
            };
            for event in batch {
                // Pairing is not transitive: what this computer knows about its
                // own paired computers stays here.
                if index_hidden && crate::sync::is_index_event(&event) {
                    continue;
                }
                if !matches!(
                    tokio::time::timeout(
                        std::time::Duration::from_secs(5),
                        socket.send(Message::Text(event.to_string()))
                    )
                    .await,
                    Ok(Ok(()))
                ) {
                    return;
                }
            }
        }
    })
}

/// The one message the events socket reads from its client: whether the window
/// is visible. It is the first thing the web sends when the socket opens.
fn visibility(text: &str) -> Option<bool> {
    if !text.contains("visibility") {
        return None;
    }
    let value: Value = serde_json::from_str(text).ok()?;
    (value.get("type").and_then(Value::as_str) == Some("visibility"))
        .then(|| value.get("visible").and_then(Value::as_bool))
        .flatten()
}

async fn toggle_workspace(State(state): State<AppState>, Json(body): Json<PathBody>) -> Response {
    json_result(roots::list(&state).and_then(|roots| {
        let enabled = roots
            .into_iter()
            .find(|root| root.path == body.path)
            .map(|root| root.enabled)
            .context("Root not found")?;
        roots::set_enabled(&state, &body.path, !enabled)
    }))
}

async fn marketplace_icon(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<PluginIconQuery>,
) -> Response {
    match marketplace::icon(&state, &id, query.scheme()).await {
        Ok((mime, bytes)) => (
            [
                (header::CONTENT_TYPE, mime),
                (header::CACHE_CONTROL, "private, max-age=60"),
            ],
            bytes,
        )
            .into_response(),
        Err(error) => {
            tracing::warn!(%error, %id, "Marketplace icon unavailable");
            StatusCode::NOT_FOUND.into_response()
        }
    }
}

fn queue_marketplace_wasm(
    state: AppState,
    request: MarketplaceInstallRequest,
    update: bool,
) -> Response {
    let intent = match marketplace::wasm_install_intent(
        &state,
        &request.id,
        &request.version,
        &request.artifact_sha256,
        update,
    ) {
        Ok(intent) => intent,
        Err(error) => return json_error(StatusCode::BAD_REQUEST, error),
    };
    let queued_state = state.clone();
    json_result(
        state
            .marketplace_operations
            .enqueue(request.id, move |context| {
                marketplace::change_wasm(queued_state, intent, context)
            }),
    )
}

async fn connect_marketplace_mcp(
    State(state): State<AppState>,
    headers: HeaderMap,
    tunnelled: Option<Extension<Tunnelled>>,
    Json(request): Json<MarketplaceMcpConnectRequest>,
) -> Response {
    let redirect_uri = match mcp_oauth_callback_url(&headers, &state, tunnelled) {
        Ok(uri) => uri,
        Err(error) => return json_error(StatusCode::BAD_REQUEST, error),
    };
    json_result(
        marketplace::connect_mcp(
            &state,
            &request.id,
            request.credentials,
            request.oauth,
            request.executable_path,
            redirect_uri,
        )
        .await,
    )
}

async fn install_marketplace_mcp(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    let candidate = match plugins::claim_marketplace_mcp_candidate(&state, &id) {
        Ok(candidate) => candidate,
        Err(error) => return json_error(StatusCode::BAD_REQUEST, error),
    };
    let queued_state = state.clone();
    json_result(
        state
            .marketplace_operations
            .enqueue(candidate.manifest().id.clone(), move |context| {
                marketplace::install_mcp(queued_state, candidate, context)
            }),
    )
}

async fn import_plugins(State(state): State<AppState>, multipart: Multipart) -> Response {
    match plugin_uploads(&state, multipart).await {
        Ok((uploads, credentials)) => {
            json_result(plugins::import_plugin_zips(&state, uploads, credentials).await)
        }
        Err(error) => json_error(StatusCode::BAD_REQUEST, error),
    }
}

async fn connect_mcp(
    State(state): State<AppState>,
    headers: HeaderMap,
    tunnelled: Option<Extension<Tunnelled>>,
    Json(request): Json<plugins::DirectMcpConnectRequest>,
) -> Response {
    let redirect_uri = match mcp_oauth_callback_url(&headers, &state, tunnelled) {
        Ok(uri) => uri,
        Err(error) => return json_error(StatusCode::BAD_REQUEST, error),
    };
    json_result(plugins::connect_mcp_candidate(&state, request, redirect_uri).await)
}

async fn authorize_mcp_plugin(
    State(state): State<AppState>,
    headers: HeaderMap,
    tunnelled: Option<Extension<Tunnelled>>,
    Path(id): Path<String>,
) -> Response {
    let redirect_uri = match mcp_oauth_callback_url(&headers, &state, tunnelled) {
        Ok(uri) => uri,
        Err(error) => return json_error(StatusCode::BAD_REQUEST, error),
    };
    plugin_result(plugins::authorize_mcp_plugin(&state, &id, redirect_uri).await)
}

async fn mcp_oauth_callback(
    State(state): State<AppState>,
    Query(query): Query<McpOAuthCallbackQuery>,
) -> Response {
    let result: anyhow::Result<()> = async {
        let csrf_state = query
            .state
            .as_deref()
            .context("MCP OAuth callback is missing state")?;
        let candidate = plugins::mcp_oauth_candidate_for_state(&state, csrf_state)?;
        if let Some(error) = query.error {
            let suffix = query
                .error_description
                .as_deref()
                .map(|description| format!(": {description}"))
                .unwrap_or_default();
            let message = format!("MCP OAuth failed: {error}{suffix}");
            plugins::fail_mcp_oauth(&state, &candidate, csrf_state, message.clone())?;
            bail!("{message}");
        }
        let code = query
            .code
            .as_deref()
            .context("MCP OAuth callback is missing code or state")?;
        plugins::complete_mcp_oauth(&state, &candidate, code, csrf_state, query.iss.as_deref())
            .await
    }
    .await;
    let (title, detail, close_script) = match result {
        Ok(()) => (
            "MCP authorization complete",
            "You can return to Squire.".to_string(),
            "<script>setTimeout(()=>window.close(),800)</script>",
        ),
        Err(error) => ("MCP authorization failed", format!("{error:#}"), ""),
    };
    let html = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>{title}</title><body><h1>{title}</h1><p>{}</p>{close_script}</body>",
        html_escape(&detail)
    );
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response()
}

fn plugin_view(plugin: &plugins::IndexedPlugin) -> PluginView<'_> {
    let (runtime, oauth) = match &plugin.runtime {
        plugins::IndexedRuntime::Wasm => ("wasm", false),
        plugins::IndexedRuntime::Mcp(runtime) => (
            "mcp",
            matches!(runtime.mcp, plugins::McpConfig::StreamableHttp { .. }),
        ),
    };
    PluginView {
        id: &plugin.id,
        name: &plugin.name,
        version: plugin.version.as_deref(),
        description: &plugin.description,
        theme_color: &plugin.theme_color,
        runtime,
        marketplace: plugin.marketplace.as_ref(),
        oauth,
        connection: plugin
            .connection
            .as_ref()
            .map(plugins::PluginConnection::kind),
        enabled: plugin.enabled,
        secrets: &plugin.secrets,
        actions: plugin
            .actions
            .iter()
            .map(|action| PluginActionView {
                id: &action.id,
                name: &action.name,
                description: &action.description,
                args: plugins::action_arg_names(action),
                mutative: action.mutative,
                enabled: action.enabled,
            })
            .collect(),
        events: plugin
            .events
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(|event| {
                crate::mcp_events::PluginEventSummary::from_definition(
                    matches!(plugin.runtime, plugins::IndexedRuntime::Mcp(_)),
                    event,
                )
            })
            .collect(),
    }
}

fn confirm_delete(body: &BulkDeleteBody) -> Result<(), Response> {
    (body.confirmation == "DELETE")
        .then_some(())
        .ok_or_else(|| json_error(StatusCode::BAD_REQUEST, "Type DELETE to confirm"))
}

async fn delete_all_plugins(
    State(state): State<AppState>,
    Json(body): Json<BulkDeleteBody>,
) -> Response {
    if let Err(response) = confirm_delete(&body) {
        return response;
    }
    plugin_result(
        blocking_operation(move || {
            plugins::delete_all_plugins(&state).map(|deleted| json!({ "deleted": deleted }))
        })
        .await,
    )
}

async fn delete_all_threads(
    State(state): State<AppState>,
    Json(body): Json<BulkDeleteBody>,
) -> Response {
    if let Err(response) = confirm_delete(&body) {
        return response;
    }
    json_result(
        blocking_operation(move || {
            connections::delete_all_threads(&state).map(|deleted| json!({ "deleted": deleted }))
        })
        .await,
    )
}

async fn plugin_icon(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<PluginIconQuery>,
) -> Response {
    match plugins::plugin_icon_asset(&state, &id, query.scheme()) {
        Ok((bytes, mime_type)) => (
            [
                ("content-type", mime_type),
                (
                    "content-security-policy",
                    "default-src 'none'; img-src data:; style-src 'unsafe-inline'; sandbox",
                ),
                ("x-content-type-options", "nosniff"),
            ],
            bytes,
        )
            .into_response(),
        Err(error) => plugin_error(error),
    }
}

/// Secret values entered for each upload, keyed by upload file name.
type PluginCredentials = HashMap<String, HashMap<String, String>>;

async fn plugin_uploads(
    state: &AppState,
    mut multipart: Multipart,
) -> anyhow::Result<(Vec<plugins::PluginZipUpload>, PluginCredentials)> {
    let mut uploads: Vec<plugins::PluginZipUpload> = Vec::new();
    let mut credentials = PluginCredentials::new();
    let mut request_bytes = 0u64;
    let plugins_dir = state.config.storage.plugins_dir();
    let import_dir = plugins_dir.join(".imports");
    crate::util::create_private_dir(&import_dir)?;
    ensure!(
        dunce::canonicalize(&import_dir)?.starts_with(dunce::canonicalize(&plugins_dir)?),
        "Plugin import directory escapes Plugin storage"
    );
    while let Some(mut field) = multipart.next_field().await? {
        if field.name() == Some("credentials") && field.file_name().is_none() {
            credentials = serde_json::from_str(&field.text().await?)
                .map_err(|error| anyhow!("invalid Plugin credentials payload: {error}"))?;
            continue;
        }
        ensure!(
            uploads.len() < MAX_PLUGIN_UPLOADS,
            "a Plugin import request may contain at most {MAX_PLUGIN_UPLOADS} uploads"
        );
        let file_name = field
            .file_name()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or("plugin.zip")
            .to_string();
        // Credentials are keyed by file name, so names must be unique.
        ensure!(
            !uploads.iter().any(|upload| upload.file_name == file_name),
            "duplicate Plugin upload `{file_name}`"
        );
        let named_file = tempfile::Builder::new()
            .prefix("upload-")
            .suffix(".zip")
            .tempfile_in(&import_dir)?;
        let mut file = tokio::fs::File::from_std(named_file.reopen()?);
        let mut compressed_bytes = 0u64;
        while let Some(chunk) = field.chunk().await? {
            let bytes = chunk.len() as u64;
            compressed_bytes += bytes;
            request_bytes += bytes;
            ensure!(
                compressed_bytes <= MAX_PLUGIN_ZIP_COMPRESSED_BYTES,
                "Plugin zip exceeds {MAX_PLUGIN_ZIP_COMPRESSED_BYTES} compressed bytes"
            );
            ensure!(
                request_bytes <= MAX_PLUGIN_REQUEST_COMPRESSED_BYTES,
                "Plugin import request exceeds {MAX_PLUGIN_REQUEST_COMPRESSED_BYTES} compressed bytes"
            );
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        drop(file);
        let (_, path) = named_file.keep()?;
        uploads.push(plugins::PluginZipUpload {
            file_name,
            path,
            compressed_bytes,
        });
    }
    ensure!(!uploads.is_empty(), "at least one Plugin zip is required");
    Ok((uploads, credentials))
}

async fn connection_all_threads(
    State(state): State<AppState>,
    Query(query): Query<ConnectionPageQuery>,
) -> Response {
    match query.cursor() {
        Ok(before) => json_result(connections::list_all_threads(
            &state,
            query.limit,
            before,
            &query.q,
        )),
        Err(response) => response,
    }
}

async fn connection_threads(
    State(state): State<AppState>,
    Path(client): Path<String>,
    Query(query): Query<ConnectionPageQuery>,
) -> Response {
    match query.cursor() {
        Ok(before) => json_result(connections::list_threads(
            &state,
            &client,
            query.limit,
            before,
            &query.q,
        )),
        Err(response) => response,
    }
}

async fn require_desktop_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Request,
    next: Next,
) -> Response {
    if let Some(rejection) = reject_foreign(&headers, &state.config) {
        return rejection;
    }
    if request.method() == axum::http::Method::POST && !valid_content_type(&headers) {
        return json_error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "invalid_content_type");
    }
    next.run(request).await
}

/// Constructs an OAuth callback the person's browser can load. Locally that is
/// the origin that initiated the connection. Through a tunnel it is the
/// controller's forwarding address for this computer, since the browser runs
/// on the controller and the pending authorization lives here.
fn mcp_oauth_callback_url(
    headers: &HeaderMap,
    state: &AppState,
    tunnelled: Option<Extension<Tunnelled>>,
) -> anyhow::Result<String> {
    let base = match tunnelled {
        Some(Extension(Tunnelled { callback_base, .. })) => {
            let base = callback_base.context(
                "The computer controlling this one didn't say where to finish the sign-in. \
                 Update Squire there and try again.",
            )?;
            let url = url::Url::parse(&base).context("Invalid MCP OAuth callback base")?;
            ensure!(
                matches!(url.scheme(), "http" | "https")
                    && url.query().is_none()
                    && url.fragment().is_none(),
                "Invalid MCP OAuth callback base"
            );
            base.trim_end_matches('/').to_owned()
        }
        None => request_origin(headers, &state.config)?
            .origin()
            .ascii_serialization(),
    };
    Ok(format!("{base}{ROUTE_PREFIX}{MCP_OAUTH_CALLBACK_ROUTE}"))
}

fn is_loopback(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

/// The origin a local request came from, as the browser sees it. The desktop
/// request guard has already validated both Host and Origin against the user's
/// allowed hosts. Browser Origin preserves the scheme and port of an HTTPS
/// reverse proxy; requests without Origin use their validated Host.
fn request_origin(headers: &HeaderMap, config: &crate::config::Config) -> anyhow::Result<url::Url> {
    let origin = if let Some(value) = headers.get(header::ORIGIN) {
        let value = value.to_str().context("Invalid MCP OAuth request origin")?;
        let url = url::Url::parse(value).context("Invalid MCP OAuth request origin")?;
        ensure!(
            url.origin().ascii_serialization() == value,
            "MCP OAuth request origin must be an origin URL"
        );
        url
    } else {
        let authority = headers
            .get(header::HOST)
            .and_then(|value| value.to_str().ok())
            .context("MCP OAuth request is missing Host")?;
        let (host, _) = split_host_port(authority).context("Invalid MCP OAuth Host")?;
        let scheme = if is_loopback(host) { "http" } else { "https" };
        url::Url::parse(&format!("{scheme}://{authority}"))?
    };
    let host = origin
        .host_str()
        .context("MCP OAuth origin is missing a host")?;
    let loopback = is_loopback(host);
    ensure!(
        origin.scheme() == "https" || (origin.scheme() == "http" && loopback),
        "MCP OAuth callbacks require HTTPS outside localhost"
    );
    ensure!(
        (loopback && valid_origin(headers, config.web_port, &config.allowed_hosts))
            || allowed_host(&config.allowed_hosts, host),
        "MCP OAuth callback host is not allowed"
    );
    Ok(origin)
}

/// The local listener has no login, so every request must come through a
/// loopback Host (no DNS rebinding) or one the person listed in
/// `allowedHosts`, and, when a browser names an origin, from the Squire UI
/// itself rather than another site.
pub(crate) fn reject_foreign(
    headers: &HeaderMap,
    config: &crate::config::Config,
) -> Option<Response> {
    let (port, allowed) = (config.web_port, config.allowed_hosts.as_slice());
    if !valid_host(headers, port, allowed) {
        return Some(json_error(StatusCode::FORBIDDEN, "invalid_host"));
    }
    if !valid_origin(headers, port, allowed) {
        return Some(json_error(StatusCode::FORBIDDEN, "invalid_origin"));
    }
    None
}

/// A host listed in `allowedHosts`: the person's own proxy in front of this
/// machine. Any port, because the proxy chooses the port it serves on.
fn allowed_host(allowed: &[String], host: &str) -> bool {
    allowed.iter().any(|name| name.eq_ignore_ascii_case(host))
}

// A second Vite listener is supported only in debug builds for disposable local profiles.
fn dev_web_port() -> Option<u16> {
    if !cfg!(debug_assertions) {
        return None;
    }
    std::env::var("SQUIRE_DEV_WEB_PORT")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|value| *value != 0)
}

fn allowed_loopback_port(candidate: u16, port: u16) -> bool {
    // Vite serves the local dev UI on 4295 and proxies desktop requests.
    candidate == port || candidate == 4295 || dev_web_port() == Some(candidate)
}

fn valid_host(headers: &HeaderMap, port: u16, allowed: &[String]) -> bool {
    headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .and_then(split_host_port)
        .is_some_and(|(host, candidate_port)| {
            (is_loopback(host)
                && candidate_port.is_some_and(|value| allowed_loopback_port(value, port)))
                || allowed_host(allowed, host)
        })
}

fn split_host_port(authority: &str) -> Option<(&str, Option<u16>)> {
    if let Some(authority) = authority.strip_prefix('[') {
        let (host, suffix) = authority.split_once(']')?;
        return if suffix.is_empty() {
            Some((host, None))
        } else {
            Some((host, Some(suffix.strip_prefix(':')?.parse().ok()?)))
        };
    }
    match authority.rsplit_once(':') {
        Some((host, port)) => Some((host, Some(port.parse().ok()?))),
        None if !authority.is_empty() => Some((authority, None)),
        None => None,
    }
}

fn valid_content_type(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value.starts_with("application/json") || value.starts_with("multipart/form-data")
        })
}

fn valid_origin(headers: &HeaderMap, port: u16, allowed: &[String]) -> bool {
    headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .is_none_or(|origin| {
            url::Url::parse(origin).is_ok_and(|url| {
                let Some(host) = url.host_str() else {
                    return false;
                };
                let local = url.scheme() == "http"
                    && matches!(host, "127.0.0.1" | "localhost")
                    && url.origin().ascii_serialization() == origin
                    && url
                        .port_or_known_default()
                        .is_some_and(|candidate| allowed_loopback_port(candidate, port));
                local || (matches!(url.scheme(), "http" | "https") && allowed_host(allowed, host))
            })
        })
}
