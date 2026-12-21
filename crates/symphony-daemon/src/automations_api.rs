use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use symphony_core::domain::{AutomationRun, AutomationTriggerSource, UpsertAutomationRequest};
use symphony_core::SymphonyError;
use uuid::Uuid;

use crate::http_api::{DaemonHttpState, DeleteResponse};
use crate::scheduler::AutomationView;

type ApiResult<T> = std::result::Result<Json<T>, (StatusCode, Json<Value>)>;

fn map_err(err: SymphonyError) -> (StatusCode, Json<Value>) {
    let status = match &err {
        SymphonyError::NotFound(_) => StatusCode::NOT_FOUND,
        SymphonyError::Validation(_) => StatusCode::BAD_REQUEST,
        SymphonyError::Network(_) => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    let msg = err.to_string();
    if status.is_server_error() {
        tracing::error!(status = status.as_u16(), "{msg}");
    } else {
        tracing::warn!(status = status.as_u16(), "{msg}");
    }
    (status, Json(serde_json::json!({ "error": msg })))
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ToggleAutomationRequest {
    pub enabled: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CancelAutomationResponse {
    pub cancelled: bool,
}

#[derive(Debug, Deserialize)]
pub struct ListRunsQuery {
    #[serde(default)]
    pub limit: Option<usize>,
}

pub async fn handle_list_automations(
    State(st): State<Arc<DaemonHttpState>>,
) -> ApiResult<Vec<AutomationView>> {
    let items = st.scheduler.list_automations().map_err(map_err)?;
    Ok(Json(items))
}

pub async fn handle_get_automation(
    State(st): State<Arc<DaemonHttpState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<AutomationView> {
    let item = st
        .scheduler
        .get_automation(id)
        .map_err(map_err)?
        .ok_or_else(|| {
            map_err(SymphonyError::NotFound(format!(
                "automation {id} not found"
            )))
        })?;
    Ok(Json(item))
}

pub async fn handle_create_automation(
    State(st): State<Arc<DaemonHttpState>>,
    Json(req): Json<UpsertAutomationRequest>,
) -> ApiResult<AutomationView> {
    let created = st.scheduler.create_automation(req).map_err(map_err)?;
    Ok(Json(created))
}

pub async fn handle_update_automation(
    State(st): State<Arc<DaemonHttpState>>,
    Path(id): Path<Uuid>,
    Json(req): Json<UpsertAutomationRequest>,
) -> ApiResult<AutomationView> {
    let updated = st.scheduler.update_automation(id, req).map_err(map_err)?;
    Ok(Json(updated))
}

pub async fn handle_toggle_automation(
    State(st): State<Arc<DaemonHttpState>>,
    Path(id): Path<Uuid>,
    Json(req): Json<ToggleAutomationRequest>,
) -> ApiResult<AutomationView> {
    let updated = st
        .scheduler
        .toggle_automation(id, req.enabled)
        .map_err(map_err)?;
    Ok(Json(updated))
}

pub async fn handle_delete_automation(
    State(st): State<Arc<DaemonHttpState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<DeleteResponse> {
    let deleted = st.scheduler.delete_automation(id).await.map_err(map_err)?;
    Ok(Json(DeleteResponse { deleted }))
}

pub async fn handle_run_automation(
    State(st): State<Arc<DaemonHttpState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<AutomationRun> {
    let run = st
        .scheduler
        .trigger_automation(id, AutomationTriggerSource::Manual)
        .await
        .map_err(map_err)?;
    Ok(Json(run))
}

pub async fn handle_cancel_automation(
    State(st): State<Arc<DaemonHttpState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<CancelAutomationResponse> {
    let cancelled = st
        .scheduler
        .cancel_automation_run(id)
        .await
        .map_err(map_err)?;
    Ok(Json(CancelAutomationResponse { cancelled }))
}

pub async fn handle_list_automation_runs(
    State(st): State<Arc<DaemonHttpState>>,
    Path(id): Path<Uuid>,
    Query(q): Query<ListRunsQuery>,
) -> ApiResult<Vec<AutomationRun>> {
    let runs = st
        .scheduler
        .list_runs(Some(id), q.limit.unwrap_or(50))
        .map_err(map_err)?;
    Ok(Json(runs))
}

pub async fn handle_list_all_automation_runs(
    State(st): State<Arc<DaemonHttpState>>,
    Query(q): Query<ListRunsQuery>,
) -> ApiResult<Vec<AutomationRun>> {
    let runs = st
        .scheduler
        .list_runs(None, q.limit.unwrap_or(50))
        .map_err(map_err)?;
    Ok(Json(runs))
}
