use std::sync::Arc;

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use serde_json::Value;
use symphony_core::domain::{
    ChangeCheckpoint, CheckpointDiffResponse, UndoCheckpointResult, UndoCheckpointScope,
};
use symphony_core::SymphonyError;
use uuid::Uuid;

use crate::http_api::DaemonHttpState;

pub use symphony_mesh::checkpoints::{
    execute_local_selective_undo as execute_selective_undo,
    load_local_checkpoint_file_diff as load_checkpoint_file_diff,
};

type ApiResult<T> = std::result::Result<Json<T>, (StatusCode, Json<Value>)>;

fn map_err(err: SymphonyError) -> (StatusCode, Json<Value>) {
    let status = match &err {
        SymphonyError::NotFound(_) => StatusCode::NOT_FOUND,
        SymphonyError::Validation(_) => StatusCode::BAD_REQUEST,
        SymphonyError::Network(_) => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    let msg = err.to_string();
    (status, Json(serde_json::json!({ "error": msg })))
}

#[derive(Debug, Deserialize)]
pub struct ListCheckpointsQuery {
    #[serde(default)]
    pub goal_id: Option<Uuid>,
    #[serde(default)]
    pub run_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
pub struct CheckpointDiffQuery {
    pub file_path: String,
}

pub async fn handle_list_checkpoints(
    State(st): State<Arc<DaemonHttpState>>,
    Query(query): Query<ListCheckpointsQuery>,
) -> ApiResult<Vec<ChangeCheckpoint>> {
    let store = st.runtime.store();
    let items = if let Some(run_id) = query.run_id {
        store
            .list_change_checkpoints_for_run(run_id)
            .map_err(map_err)?
    } else if let Some(goal_id) = query.goal_id {
        store
            .list_change_checkpoints_for_goal(goal_id)
            .map_err(map_err)?
    } else {
        return Err(map_err(SymphonyError::Validation(
            "provide either goal_id or run_id query parameter".into(),
        )));
    };
    Ok(Json(items))
}

pub async fn handle_get_checkpoint_diff(
    State(st): State<Arc<DaemonHttpState>>,
    AxumPath(checkpoint_id): AxumPath<Uuid>,
    Query(query): Query<CheckpointDiffQuery>,
) -> ApiResult<CheckpointDiffResponse> {
    let res = st
        .mesh
        .get_checkpoint_file_diff(checkpoint_id, query.file_path)
        .await
        .map_err(map_err)?;
    Ok(Json(res))
}

pub async fn handle_undo_checkpoint(
    State(st): State<Arc<DaemonHttpState>>,
    Json(scope): Json<UndoCheckpointScope>,
) -> ApiResult<UndoCheckpointResult> {
    let res = st
        .mesh
        .undo_change_checkpoint(scope)
        .await
        .map_err(map_err)?;
    Ok(Json(res))
}
