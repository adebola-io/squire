//! Desktop HTTP routes for Routines, mounted under `/desktop`.
use super::{
    emit_routine_updated, events_runtime, schedule, store,
    types::{
        CreateRoutineInput, RoutineBatchEdit, RoutineRecord, RoutineState, RoutineTab, TriggerInput,
    },
};
use crate::{
    conversations::{http::respond, StoreError},
    state::AppState,
};
use axum::{
    extract::{Path, Query, State},
    response::Response,
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::json;

const MAX_PAGE_SIZE: usize = 200;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/routines", get(list).post(create))
        .route("/routines/event-sources", get(event_sources))
        .route(
            "/routines/event-sources/:plugin_id/values",
            get(event_filter_values),
        )
        .route("/routines/triggers/describe", post(describe_trigger))
        .route("/routines/:id", get(detail))
        .route("/routines/:id/update", post(update))
        .route("/routines/:id/run", post(run_now))
        .route("/routines/:id/pause", post(pause))
        .route("/routines/:id/resume", post(resume))
        .route("/routines/:id/archive", post(archive))
        .route("/routines/:id/unarchive", post(unarchive))
        .route("/routines/:id/delete", post(delete))
        .route("/conversations/:id/runs", get(conversation_runs))
}

fn row_id(raw: &str) -> anyhow::Result<i64> {
    raw.parse().map_err(|_| StoreError::NotFound.into())
}

/// Responds with the changed routine after broadcasting it and nudging the scheduler.
fn changed(state: &AppState, result: anyhow::Result<RoutineRecord>) -> Response {
    if let Ok(routine) = &result {
        if let Ok(id) = row_id(&routine.id) {
            emit_routine_updated(state, id);
        }
        state.routines.nudge();
    }
    respond(result)
}

#[derive(Deserialize)]
struct ListQuery {
    #[serde(default = "default_tab")]
    tab: RoutineTab,
    #[serde(default)]
    q: String,
    #[serde(default = "default_limit")]
    limit: usize,
    #[serde(default)]
    offset: usize,
}

fn default_tab() -> RoutineTab {
    RoutineTab::Active
}

fn default_limit() -> usize {
    100
}

async fn list(State(state): State<AppState>, Query(query): Query<ListQuery>) -> Response {
    respond(store::list_routines(
        &state,
        query.tab,
        &query.q,
        query.limit.clamp(1, MAX_PAGE_SIZE),
        query.offset,
    ))
}

async fn event_sources(State(state): State<AppState>) -> Response {
    respond(events_runtime::list_event_sources(&state).await)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FilterValuesQuery {
    event_type: String,
    field: String,
}

async fn event_filter_values(
    State(state): State<AppState>,
    Path(plugin_id): Path<String>,
    Query(query): Query<FilterValuesQuery>,
) -> Response {
    respond(
        events_runtime::list_filter_values(&state, &plugin_id, &query.event_type, &query.field)
            .await
            .map(|values| json!({ "values": values })),
    )
}

/// The canonical summary of an unsaved trigger, or why saving it would fail.
async fn describe_trigger(
    State(state): State<AppState>,
    Json(mut body): Json<TriggerInput>,
) -> Response {
    respond(
        store::validate_trigger(&state, &mut body)
            .map(|_| json!({ "summary": schedule::describe(&body.spec) })),
    )
}

async fn create(State(state): State<AppState>, Json(body): Json<CreateRoutineInput>) -> Response {
    changed(&state, store::create_routine(&state, body))
}

async fn detail(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    respond(row_id(&id).and_then(|id| {
        store::load_routine(&state, id, true)?.ok_or_else(|| StoreError::NotFound.into())
    }))
}

/// Applies every field and trigger change from the routine sheet at once.
async fn update(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<RoutineBatchEdit>,
) -> Response {
    changed(
        &state,
        row_id(&id).and_then(|id| store::apply_routine_edits(&state, id, body)),
    )
}

async fn run_now(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    changed(
        &state,
        row_id(&id).and_then(|id| store::record_run_now(&state, id)),
    )
}

async fn pause(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    changed(
        &state,
        row_id(&id).and_then(|id| store::set_state(&state, id, RoutineState::Paused)),
    )
}

async fn resume(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    changed(
        &state,
        row_id(&id).and_then(|id| store::set_state(&state, id, RoutineState::Active)),
    )
}

async fn archive(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    changed(
        &state,
        row_id(&id).and_then(|id| store::set_state(&state, id, RoutineState::Archived)),
    )
}

async fn unarchive(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    changed(
        &state,
        row_id(&id).and_then(|id| store::set_state(&state, id, RoutineState::Active)),
    )
}

async fn delete(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let result = row_id(&id).and_then(|rid| {
        store::delete_routine(&state, rid)?;
        emit_routine_updated(&state, rid);
        state.routines.nudge();
        Ok(json!({ "deleted": true }))
    });
    respond(result)
}

#[derive(Deserialize)]
struct RunsQuery {
    #[serde(default = "default_runs_limit")]
    limit: usize,
}

fn default_runs_limit() -> usize {
    50
}

async fn conversation_runs(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<RunsQuery>,
) -> Response {
    respond(
        store::list_conversation_runs(&state, &id, query.limit).map(|runs| json!({ "runs": runs })),
    )
}
