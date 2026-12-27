use symphony_core::domain::{ChangeCheckpoint, UndoCheckpointResult, UndoCheckpointScope};
use symphony_daemon::checkpoints_api::{
    execute_selective_undo, load_checkpoint_file_diff, CheckpointDiffResponse,
};
use tauri::State;
use uuid::Uuid;

use crate::commands::log_cmd_err;
use crate::AppCoreState;

#[tauri::command]
pub async fn list_change_checkpoints(
    goal_id: Option<String>,
    run_id: Option<String>,
    state: State<'_, AppCoreState>,
) -> Result<Vec<ChangeCheckpoint>, String> {
    let store = state.embedded_runtime.store();
    if let Some(rid) = run_id.filter(|s| !s.trim().is_empty()) {
        let parsed = Uuid::parse_str(&rid).map_err(|e| format!("invalid run UUID: {e}"))?;
        store
            .list_change_checkpoints_for_run(parsed)
            .map_err(|e| log_cmd_err("symphony_app::checkpoints", e))
    } else if let Some(gid) = goal_id.filter(|s| !s.trim().is_empty()) {
        let parsed = Uuid::parse_str(&gid).map_err(|e| format!("invalid goal UUID: {e}"))?;
        store
            .list_change_checkpoints_for_goal(parsed)
            .map_err(|e| log_cmd_err("symphony_app::checkpoints", e))
    } else {
        Err("provide either goal_id or run_id".to_string())
    }
}

#[tauri::command]
pub async fn get_checkpoint_file_diff(
    checkpoint_id: String,
    file_path: String,
    state: State<'_, AppCoreState>,
) -> Result<CheckpointDiffResponse, String> {
    let parsed =
        Uuid::parse_str(&checkpoint_id).map_err(|e| format!("invalid checkpoint UUID: {e}"))?;
    let store = state.embedded_runtime.store().clone();
    let data_dir = state.embedded_runtime.paths().data_dir.clone();
    tokio::task::spawn_blocking(move || {
        load_checkpoint_file_diff(&store, &data_dir, parsed, &file_path)
    })
    .await
    .map_err(|e| {
        log_cmd_err(
            "symphony_app::checkpoints",
            format!("diff task failed: {e}"),
        )
    })?
    .map_err(|e| log_cmd_err("symphony_app::checkpoints", e))
}

#[tauri::command]
pub async fn undo_change_checkpoint(
    scope: UndoCheckpointScope,
    state: State<'_, AppCoreState>,
) -> Result<UndoCheckpointResult, String> {
    let store = state.embedded_runtime.store().clone();
    let data_dir = state.embedded_runtime.paths().data_dir.clone();
    tokio::task::spawn_blocking(move || execute_selective_undo(&store, &data_dir, scope))
        .await
        .map_err(|e| {
            log_cmd_err(
                "symphony_app::checkpoints",
                format!("undo task failed: {e}"),
            )
        })?
        .map_err(|e| log_cmd_err("symphony_app::checkpoints", e))
}
