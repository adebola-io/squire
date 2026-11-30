//! Desktop API routes for ACP provider profiles (`/desktop/acp/:id/...`).

use super::types::UpdateAcpConfigInput;
use crate::{state::AppState, util::json_error};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;

/// Reading and re-checking the provider, which a paired controller may do too.
pub fn status_router() -> Router<AppState> {
    Router::new()
        .route("/acp/:id/status", get(status))
        .route("/acp/:id/probe", post(probe))
}

/// Changing what this computer launches and how it signs in. These choose an
/// executable to run and credentials to use, so only this computer may.
pub fn settings_router() -> Router<AppState> {
    Router::new()
        .route("/acp/:id/config", post(update_config))
        .route("/acp/:id/install", post(install))
        .route("/acp/:id/authenticate", post(authenticate))
        .route("/acp/:id/logout", post(logout))
}

fn unknown_profile(state: &AppState, id: &str) -> Option<Response> {
    (!state.agent.is_acp_profile(id))
        .then(|| json_error(StatusCode::NOT_FOUND, "ACP provider not found"))
}

fn respond<T: serde::Serialize>(result: anyhow::Result<T>) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(error) => json_error(StatusCode::BAD_REQUEST, format!("{error:#}")),
    }
}

/// Also the moment to check a provider this computer has not checked yet:
/// someone is looking at it.
async fn status(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    if let Some(response) = unknown_profile(&state, &id) {
        return response;
    }
    if !state.acp.has_probe(&id) {
        super::spawn_probe(&state, &id);
    }
    respond(state.acp.status_view(&id))
}

async fn probe(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    if let Some(response) = unknown_profile(&state, &id) {
        return response;
    }
    state.acp.probe(&state, &id).await;
    respond(state.acp.status_view(&id))
}

async fn update_config(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<UpdateAcpConfigInput>,
) -> Response {
    if let Some(response) = unknown_profile(&state, &id) {
        return response;
    }
    respond(state.acp.update_config(&state, &id, input).await)
}

async fn install(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    if let Some(response) = unknown_profile(&state, &id) {
        return response;
    }
    respond(state.acp.install(&state, &id).await)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuthBody {
    method_id: String,
    api_key: Option<String>,
}

async fn authenticate(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<AuthBody>,
) -> Response {
    if let Some(response) = unknown_profile(&state, &id) {
        return response;
    }
    respond(
        state
            .acp
            .authenticate(&state, &id, &body.method_id, body.api_key)
            .await,
    )
}

async fn logout(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    if let Some(response) = unknown_profile(&state, &id) {
        return response;
    }
    respond(state.acp.logout(&state, &id).await)
}
