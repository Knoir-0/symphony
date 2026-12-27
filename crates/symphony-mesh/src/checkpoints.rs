//! Isolated checkpoint diff inspection and conflict-aware selective undo,
//! with automatic mTLS 1.3 forwarding to the workspace-owning peer for remote/Android clients.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use symphony_core::domain::{
    ChangeCheckpoint, CheckpointDiffResponse, CheckpointFileStatus, CheckpointStatus, NodeId,
    UndoCheckpointResult, UndoCheckpointScope, UndoConflictEntry,
};
use symphony_core::{Result, SymphonyError, SymphonyStore};
use symphony_exec::{
    checkpoint_store_dir, get_checkpoint_file_diff, undo_checkpoint_commits,
    validate_confined_checkpoint_path, GitUndoOutcome, UndoTargetCommit,
};
use uuid::Uuid;

use crate::transport::format_reqwest_error;
use crate::{build_mtls_http_client, MeshManager};

/// Fetches the unified diff for a specific file inside a locally-owned [`ChangeCheckpoint`].
pub fn load_local_checkpoint_file_diff(
    store: &SymphonyStore,
    data_dir: &Path,
    checkpoint_id: Uuid,
    file_path: &str,
) -> Result<CheckpointDiffResponse> {
    let cp = store
        .get_change_checkpoint(checkpoint_id)?
        .ok_or_else(|| SymphonyError::NotFound(format!("checkpoint {checkpoint_id} not found")))?;
    let clean_path = validate_confined_checkpoint_path(Path::new(&cp.worktree_path), file_path)?;
    if !cp.files.iter().any(|f| f.file_path == clean_path) {
        return Err(SymphonyError::NotFound(format!(
            "file '{clean_path}' not found in checkpoint {checkpoint_id}"
        )));
    }
    let store_git_dir = checkpoint_store_dir(data_dir, cp.workspace_id);
    let diff = get_checkpoint_file_diff(
        &store_git_dir,
        Path::new(&cp.worktree_path),
        &cp.commit_sha,
        cp.parent_sha.as_deref(),
        &clean_path,
    )?;
    Ok(CheckpointDiffResponse {
        checkpoint_id: cp.id,
        file_path: clean_path,
        commit_sha: cp.commit_sha,
        diff,
    })
}

/// Executes a conflict-aware selective undo against the local node's isolated checkpoint store.
pub fn execute_local_selective_undo(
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
            let clean_path =
                validate_confined_checkpoint_path(Path::new(&cp.worktree_path), &file_path)?;
            let file_entry = cp
                .files
                .iter()
                .find(|f| f.file_path == clean_path)
                .ok_or_else(|| {
                    SymphonyError::NotFound(format!(
                        "file '{clean_path}' not found in checkpoint {checkpoint_id}"
                    ))
                })?;
            if file_entry.status == CheckpointFileStatus::Reverted {
                return Err(SymphonyError::Validation(format!(
                    "file '{clean_path}' is already reverted in this checkpoint"
                )));
            }
            let msg = format!(
                "[symphony] Revert {} from {} ({})",
                clean_path,
                cp.agent_label,
                &cp.commit_sha[..7.min(cp.commit_sha.len())]
            );
            undo_checkpoint_batch(store, data_dir, &[cp], Some(clean_path), &msg)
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

impl MeshManager {
    fn resolve_remote_owner_for_workspace(&self, workspace_id: Uuid) -> Result<Option<NodeId>> {
        let local_id = self.inner.runtime.node_config()?.node_id;
        let ws = self.inner.runtime.store().get_workspace(workspace_id)?;
        Ok(ws
            .and_then(|w| w.owner_node_id)
            .filter(|owner| *owner != local_id))
    }

    fn resolve_scope_workspace_and_affected(
        &self,
        scope: &UndoCheckpointScope,
    ) -> Result<(Option<Uuid>, Vec<Uuid>, Vec<Uuid>)> {
        let store = self.inner.runtime.store();
        let cps = match scope {
            UndoCheckpointScope::Run { run_id } => {
                store.list_change_checkpoints_for_run(*run_id)?
            }
            UndoCheckpointScope::Turn {
                goal_id,
                turn_message_id,
            } => store.list_change_checkpoints_for_turn(*goal_id, *turn_message_id)?,
            UndoCheckpointScope::Checkpoint { checkpoint_id }
            | UndoCheckpointScope::File { checkpoint_id, .. } => store
                .get_change_checkpoint(*checkpoint_id)?
                .into_iter()
                .collect(),
        };
        let ws_id = cps.first().map(|c| c.workspace_id);
        let goal_ids: BTreeSet<Uuid> = cps.iter().map(|c| c.goal_id).collect();
        let run_ids: BTreeSet<Uuid> = cps.iter().filter_map(|c| c.run_id).collect();
        Ok((
            ws_id,
            goal_ids.into_iter().collect(),
            run_ids.into_iter().collect(),
        ))
    }

    async fn resolve_peer_addr(&self, owner_id: &NodeId) -> Result<SocketAddr> {
        let mut peer_addr = self
            .inner
            .live_peers
            .read()
            .ok()
            .and_then(|g| g.get(owner_id).filter(|p| p.online).map(|p| p.endpoint));
        if peer_addr.is_none() {
            let _ = self.sync_peers_now().await;
            peer_addr = self
                .inner
                .live_peers
                .read()
                .ok()
                .and_then(|g| g.get(owner_id).filter(|p| p.online).map(|p| p.endpoint));
        }
        peer_addr.ok_or_else(|| {
            SymphonyError::Network(format!("workspace host '{owner_id}' is currently offline"))
        })
    }

    /// Fetches a checkpoint file diff — locally when the workspace lives on this node, or
    /// forwarded over mTLS 1.3 (`GET /mesh/v1/checkpoints/:id/diff`) when owned by a paired peer.
    pub async fn get_checkpoint_file_diff(
        &self,
        checkpoint_id: Uuid,
        file_path: String,
    ) -> Result<CheckpointDiffResponse> {
        let store = self.inner.runtime.store().clone();
        let cp = store.get_change_checkpoint(checkpoint_id)?.ok_or_else(|| {
            SymphonyError::NotFound(format!("checkpoint {checkpoint_id} not found"))
        })?;

        if let Some(owner_id) = self.resolve_remote_owner_for_workspace(cp.workspace_id)? {
            let peer_addr = self.resolve_peer_addr(&owner_id).await?;
            let ident = self.inner.current_identity()?;
            let (client, base_url) = build_mtls_http_client(&ident, Some(&owner_id), peer_addr)?;
            let resp = client
                .get(format!(
                    "{base_url}/mesh/v1/checkpoints/{checkpoint_id}/diff"
                ))
                .query(&[("file_path", file_path.as_str())])
                .timeout(Duration::from_secs(20))
                .send()
                .await
                .map_err(|e| {
                    SymphonyError::Network(format!(
                        "remote checkpoint diff request to '{owner_id}' failed: {}",
                        format_reqwest_error(&e)
                    ))
                })?;
            if !resp.status().is_success() {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                return Err(SymphonyError::Exec(format!(
                    "remote checkpoint diff failed (HTTP {status}): {body}"
                )));
            }
            return resp.json::<CheckpointDiffResponse>().await.map_err(|e| {
                SymphonyError::Network(format!("invalid remote checkpoint diff response: {e}"))
            });
        }

        let data_dir = self.inner.runtime.paths().data_dir.clone();
        tokio::task::spawn_blocking(move || {
            load_local_checkpoint_file_diff(&store, &data_dir, checkpoint_id, &file_path)
        })
        .await
        .map_err(|e| SymphonyError::Exec(format!("diff task panicked: {e}")))?
    }

    /// Executes a conflict-aware selective undo — locally when the workspace lives on this node
    /// (broadcasting updated goal/automation bundles across the mesh on success), or forwarded
    /// over mTLS 1.3 (`POST /mesh/v1/checkpoints/undo`) to the workspace-owning peer.
    pub async fn undo_change_checkpoint(
        &self,
        scope: UndoCheckpointScope,
    ) -> Result<UndoCheckpointResult> {
        let (ws_id, goal_ids, run_ids) = self.resolve_scope_workspace_and_affected(&scope)?;

        if let Some(ws_id) = ws_id {
            if let Some(owner_id) = self.resolve_remote_owner_for_workspace(ws_id)? {
                let peer_addr = self.resolve_peer_addr(&owner_id).await?;
                let ident = self.inner.current_identity()?;
                let (client, base_url) =
                    build_mtls_http_client(&ident, Some(&owner_id), peer_addr)?;
                let resp = client
                    .post(format!("{base_url}/mesh/v1/checkpoints/undo"))
                    .json(&scope)
                    .timeout(Duration::from_secs(30))
                    .send()
                    .await
                    .map_err(|e| {
                        SymphonyError::Network(format!(
                            "remote checkpoint undo request to '{owner_id}' failed: {}",
                            format_reqwest_error(&e)
                        ))
                    })?;
                if !resp.status().is_success() {
                    let status = resp.status();
                    let body = resp.text().await.unwrap_or_default();
                    return Err(SymphonyError::Exec(format!(
                        "remote checkpoint undo failed (HTTP {status}): {body}"
                    )));
                }
                let result = resp.json::<UndoCheckpointResult>().await.map_err(|e| {
                    SymphonyError::Network(format!("invalid remote checkpoint undo response: {e}"))
                })?;

                // Mirror the reverted status locally right away so UI updates immediately even
                // before the peer's follow-up bundle broadcast arrives.
                if result.reverted {
                    if let Some(rev_sha) = result.revert_commit_sha.as_deref() {
                        let store = self.inner.runtime.store();
                        match &scope {
                            UndoCheckpointScope::File {
                                checkpoint_id,
                                file_path,
                            } => {
                                let _ = store.mark_change_checkpoint_file_reverted(
                                    *checkpoint_id,
                                    file_path,
                                    rev_sha,
                                );
                            }
                            _ => {
                                for cp_id in &result.reverted_checkpoint_ids {
                                    let _ = store.mark_change_checkpoint_reverted(*cp_id, rev_sha);
                                }
                            }
                        }
                    }
                }
                return Ok(result);
            }
        }

        let store = self.inner.runtime.store().clone();
        let data_dir = self.inner.runtime.paths().data_dir.clone();
        let result = tokio::task::spawn_blocking(move || {
            execute_local_selective_undo(&store, &data_dir, scope)
        })
        .await
        .map_err(|e| SymphonyError::Exec(format!("undo task panicked: {e}")))??;

        if result.reverted {
            for gid in goal_ids {
                self.broadcast_goal_bundle(gid).await;
            }
            let mut auto_ids = BTreeSet::new();
            for rid in run_ids {
                if let Ok(Some(aid)) = self.inner.runtime.store().find_automation_id_by_run_id(rid)
                {
                    auto_ids.insert(aid);
                }
            }
            for aid in auto_ids {
                self.broadcast_automation_bundle(aid).await;
            }
        }

        Ok(result)
    }
}
