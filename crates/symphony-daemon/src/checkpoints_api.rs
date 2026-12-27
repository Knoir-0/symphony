use std::path::Path;
use std::sync::Arc;

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use symphony_core::domain::{
    ChangeCheckpoint, CheckpointFileStatus, CheckpointStatus, UndoCheckpointResult,
    UndoCheckpointScope, UndoConflictEntry,
};
use symphony_core::{Result, SymphonyError, SymphonyStore};
use symphony_exec::{
    checkpoint_store_dir, get_checkpoint_file_diff, undo_checkpoint_commits, GitUndoOutcome,
    UndoTargetCommit,
};
use uuid::Uuid;

use crate::http_api::DaemonHttpState;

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

#[derive(Debug, Serialize, Deserialize)]
pub struct CheckpointDiffResponse {
    pub checkpoint_id: Uuid,
    pub file_path: String,
    pub commit_sha: String,
    pub diff: String,
}

/// Fetches the unified diff for a specific file inside a [`ChangeCheckpoint`].
pub fn load_checkpoint_file_diff(
    store: &SymphonyStore,
    data_dir: &Path,
    checkpoint_id: Uuid,
    file_path: &str,
) -> Result<CheckpointDiffResponse> {
    let cp = store
        .get_change_checkpoint(checkpoint_id)?
        .ok_or_else(|| SymphonyError::NotFound(format!("checkpoint {checkpoint_id} not found")))?;
    let store_git_dir = checkpoint_store_dir(data_dir, cp.workspace_id);
    let diff = get_checkpoint_file_diff(
        &store_git_dir,
        Path::new(&cp.worktree_path),
        &cp.commit_sha,
        cp.parent_sha.as_deref(),
        file_path,
    )?;
    Ok(CheckpointDiffResponse {
        checkpoint_id: cp.id,
        file_path: file_path.to_string(),
        commit_sha: cp.commit_sha,
        diff,
    })
}

/// Executes a conflict-aware selective undo for a Run, Turn, single Agent Checkpoint, or single File.
pub fn execute_selective_undo(
    store: &SymphonyStore,
    data_dir: &Path,
    scope: UndoCheckpointScope,
) -> Result<UndoCheckpointResult> {
    match scope {
        UndoCheckpointScope::Run { run_id } => {
            let mut cps = store.list_change_checkpoints_for_run(run_id)?;
            cps.retain(|c| c.status != CheckpointStatus::Reverted);
            if cps.is_empty() {
                return Err(SymphonyError::Validation(
                    "no active checkpoints remaining for this automation run".into(),
                ));
            }
            cps.reverse(); // reverse chronological order
            undo_checkpoint_batch(
                store,
                data_dir,
                &cps,
                None,
                &format!("[symphony] Revert automation run {run_id}"),
            )
        }
        UndoCheckpointScope::Turn {
            goal_id,
            turn_message_id,
        } => {
            let mut cps = store.list_change_checkpoints_for_turn(goal_id, turn_message_id)?;
            cps.retain(|c| c.status != CheckpointStatus::Reverted);
            if cps.is_empty() {
                return Err(SymphonyError::Validation(
                    "no active checkpoints remaining for this turn".into(),
                ));
            }
            cps.reverse();
            undo_checkpoint_batch(
                store,
                data_dir,
                &cps,
                None,
                &format!("[symphony] Revert turn {turn_message_id}"),
            )
        }
        UndoCheckpointScope::Checkpoint { checkpoint_id } => {
            let cp = store.get_change_checkpoint(checkpoint_id)?.ok_or_else(|| {
                SymphonyError::NotFound(format!("checkpoint {checkpoint_id} not found"))
            })?;
            if cp.status == CheckpointStatus::Reverted {
                return Err(SymphonyError::Validation(
                    "checkpoint is already reverted".into(),
                ));
            }
            let msg = format!(
                "[symphony] Revert {} ({})",
                cp.agent_label,
                &cp.commit_sha[..7.min(cp.commit_sha.len())]
            );
            undo_checkpoint_batch(store, data_dir, &[cp], None, &msg)
        }
        UndoCheckpointScope::File {
            checkpoint_id,
            file_path,
        } => {
            let cp = store.get_change_checkpoint(checkpoint_id)?.ok_or_else(|| {
                SymphonyError::NotFound(format!("checkpoint {checkpoint_id} not found"))
            })?;
            let file_entry = cp
                .files
                .iter()
                .find(|f| f.file_path == file_path)
                .ok_or_else(|| {
                    SymphonyError::NotFound(format!(
                        "file '{file_path}' not found in checkpoint {checkpoint_id}"
                    ))
                })?;
            if file_entry.status == CheckpointFileStatus::Reverted {
                return Err(SymphonyError::Validation(format!(
                    "file '{file_path}' is already reverted in this checkpoint"
                )));
            }
            let msg = format!(
                "[symphony] Revert {} from {} ({})",
                file_path,
                cp.agent_label,
                &cp.commit_sha[..7.min(cp.commit_sha.len())]
            );
            undo_checkpoint_batch(store, data_dir, &[cp], Some(file_path), &msg)
        }
    }
}

fn undo_checkpoint_batch(
    store: &SymphonyStore,
    data_dir: &Path,
    checkpoints: &[ChangeCheckpoint],
    single_file: Option<String>,
    commit_message: &str,
) -> Result<UndoCheckpointResult> {
    let first = checkpoints
        .first()
        .ok_or_else(|| SymphonyError::Validation("no checkpoints to undo".into()))?;
    let worktree_path = first.worktree_path.as_str();
    let store_git_dir = checkpoint_store_dir(data_dir, first.workspace_id);

    let mut targets = Vec::with_capacity(checkpoints.len());
    for cp in checkpoints {
        let active_files: Vec<String> = match &single_file {
            Some(path) => vec![path.clone()],
            None => cp
                .files
                .iter()
                .filter(|f| f.status == CheckpointFileStatus::Active)
                .map(|f| f.file_path.clone())
                .collect(),
        };
        if active_files.is_empty() {
            continue;
        }
        targets.push(UndoTargetCommit {
            checkpoint_id: cp.id,
            commit_sha: cp.commit_sha.clone(),
            parent_sha: cp.parent_sha.clone(),
            file_paths: Some(active_files),
        });
    }

    if targets.is_empty() {
        return Err(SymphonyError::Validation(
            "no active file changes remain to undo".into(),
        ));
    }

    match undo_checkpoint_commits(
        &store_git_dir,
        Path::new(worktree_path),
        &targets,
        commit_message,
    )? {
        GitUndoOutcome::Reverted {
            revert_commit_sha,
            reverted_files,
        } => {
            let mut reverted_checkpoint_ids = Vec::new();
            for t in &targets {
                if let Some(ref single) = single_file {
                    store.mark_change_checkpoint_file_reverted(
                        t.checkpoint_id,
                        single,
                        &revert_commit_sha,
                    )?;
                } else {
                    store.mark_change_checkpoint_reverted(t.checkpoint_id, &revert_commit_sha)?;
                }
                reverted_checkpoint_ids.push(t.checkpoint_id);
            }
            let short_sha = &revert_commit_sha[..7.min(revert_commit_sha.len())];
            Ok(UndoCheckpointResult {
                reverted: true,
                revert_commit_sha: Some(revert_commit_sha.clone()),
                reverted_checkpoint_ids,
                reverted_files,
                conflicts: Vec::new(),
                message: format!("Reverted cleanly ({short_sha})"),
            })
        }
        GitUndoOutcome::Conflict { conflicts, detail } => {
            let enriched: Vec<UndoConflictEntry> = conflicts
                .into_iter()
                .map(|c| {
                    let matched = store
                        .find_change_checkpoint_by_commit(&c.conflicting_commit_sha)
                        .ok()
                        .flatten();
                    UndoConflictEntry {
                        file_path: c.file_path,
                        conflicting_commit_sha: c.conflicting_commit_sha,
                        conflicting_checkpoint_id: matched.as_ref().map(|m| m.id),
                        conflicting_agent_label: matched.as_ref().map(|m| m.agent_label.clone()),
                        conflicting_run_id: matched.as_ref().and_then(|m| m.run_id),
                        conflicting_summary: matched.map(|m| m.summary),
                    }
                })
                .collect();
            Ok(UndoCheckpointResult {
                reverted: false,
                revert_commit_sha: None,
                reverted_checkpoint_ids: Vec::new(),
                reverted_files: Vec::new(),
                conflicts: enriched,
                message: format!(
                    "Cannot cleanly undo because a later change edited overlapping lines ({detail})"
                ),
            })
        }
    }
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
    let store = st.runtime.store().clone();
    let data_dir = st.runtime.paths().data_dir.clone();
    let file_path = query.file_path;
    let res = tokio::task::spawn_blocking(move || {
        load_checkpoint_file_diff(&store, &data_dir, checkpoint_id, &file_path)
    })
    .await
    .map_err(|e| map_err(SymphonyError::Exec(format!("diff task panicked: {e}"))))?
    .map_err(map_err)?;
    Ok(Json(res))
}

pub async fn handle_undo_checkpoint(
    State(st): State<Arc<DaemonHttpState>>,
    Json(scope): Json<UndoCheckpointScope>,
) -> ApiResult<UndoCheckpointResult> {
    let store = st.runtime.store().clone();
    let data_dir = st.runtime.paths().data_dir.clone();
    let res = tokio::task::spawn_blocking(move || execute_selective_undo(&store, &data_dir, scope))
        .await
        .map_err(|e| map_err(SymphonyError::Exec(format!("undo task panicked: {e}"))))?
        .map_err(map_err)?;
    Ok(Json(res))
}
