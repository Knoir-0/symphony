use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use uuid::Uuid;

use crate::domain::{
    ChangeCheckpoint, ChangeCheckpointFile, CheckpointFileStatus, CheckpointStatus,
};
use crate::error::Result;

use super::{from_json_enum, parse_dt, parse_uuid, to_json_enum, SymphonyStore};

impl SymphonyStore {
    /// Persists a new [`ChangeCheckpoint`] and its per-file rows atomically.
    pub fn insert_change_checkpoint(&self, cp: &ChangeCheckpoint) -> Result<()> {
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        tx.execute(
            "INSERT INTO change_checkpoints (
                id, workspace_id, goal_id, run_id, turn_message_id,
                agent_role, agent_label, branch_name, worktree_path,
                commit_sha, parent_sha, summary, status, reverted_by_sha,
                created_at, reverted_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                cp.id.to_string(),
                cp.workspace_id.to_string(),
                cp.goal_id.to_string(),
                cp.run_id.map(|u| u.to_string()),
                cp.turn_message_id.map(|u| u.to_string()),
                &cp.agent_role,
                &cp.agent_label,
                &cp.branch_name,
                &cp.worktree_path,
                &cp.commit_sha,
                &cp.parent_sha,
                &cp.summary,
                to_json_enum(cp.status)?,
                &cp.reverted_by_sha,
                cp.created_at.to_rfc3339(),
                cp.reverted_at.map(|dt| dt.to_rfc3339()),
            ],
        )?;
        for file in &cp.files {
            tx.execute(
                "INSERT INTO change_checkpoint_files (
                    checkpoint_id, file_path, additions, deletions, status, reverted_by_sha
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    cp.id.to_string(),
                    &file.file_path,
                    file.additions as i64,
                    file.deletions as i64,
                    to_json_enum(file.status)?,
                    &file.reverted_by_sha,
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Associates all unlinked checkpoints for `goal_id` (created during an in-flight turn)
    /// with the final assistant `turn_message_id` (and optional `run_id`).
    pub fn bind_checkpoints_to_turn(
        &self,
        checkpoint_ids: &[Uuid],
        turn_message_id: Option<Uuid>,
        run_id: Option<Uuid>,
    ) -> Result<()> {
        if checkpoint_ids.is_empty() {
            return Ok(());
        }
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        for id in checkpoint_ids {
            if let Some(msg_id) = turn_message_id {
                tx.execute(
                    "UPDATE change_checkpoints SET turn_message_id = ?1 WHERE id = ?2",
                    params![msg_id.to_string(), id.to_string()],
                )?;
            }
            if let Some(rid) = run_id {
                tx.execute(
                    "UPDATE change_checkpoints SET run_id = ?1 WHERE id = ?2",
                    params![rid.to_string(), id.to_string()],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Fetches a single [`ChangeCheckpoint`] with its files.
    pub fn get_change_checkpoint(&self, id: Uuid) -> Result<Option<ChangeCheckpoint>> {
        let guard = self.lock()?;
        let row = guard
            .query_row(
                "SELECT id, workspace_id, goal_id, run_id, turn_message_id,
                        agent_role, agent_label, branch_name, worktree_path,
                        commit_sha, parent_sha, summary, status, reverted_by_sha,
                        created_at, reverted_at
                 FROM change_checkpoints
                 WHERE id = ?1",
                params![id.to_string()],
                decode_checkpoint_row,
            )
            .optional()?;
        let Some(mut cp) = row else {
            return Ok(None);
        };
        cp.files = load_checkpoint_files(&guard, cp.id)?;
        Ok(Some(cp))
    }

    /// Looks up a checkpoint by its Git commit SHA (full or prefix match).
    pub fn find_change_checkpoint_by_commit(
        &self,
        commit_sha: &str,
    ) -> Result<Option<ChangeCheckpoint>> {
        let trimmed = commit_sha.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let guard = self.lock()?;
        let row = guard
            .query_row(
                "SELECT id, workspace_id, goal_id, run_id, turn_message_id,
                        agent_role, agent_label, branch_name, worktree_path,
                        commit_sha, parent_sha, summary, status, reverted_by_sha,
                        created_at, reverted_at
                 FROM change_checkpoints
                 WHERE commit_sha = ?1 OR commit_sha LIKE ?2
                 ORDER BY created_at DESC
                 LIMIT 1",
                params![trimmed, format!("{trimmed}%")],
                decode_checkpoint_row,
            )
            .optional()?;
        let Some(mut cp) = row else {
            return Ok(None);
        };
        cp.files = load_checkpoint_files(&guard, cp.id)?;
        Ok(Some(cp))
    }

    /// Lists all checkpoints recorded for an Orchestrate thread (`goal_id`), oldest first.
    pub fn list_change_checkpoints_for_goal(&self, goal_id: Uuid) -> Result<Vec<ChangeCheckpoint>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT id, workspace_id, goal_id, run_id, turn_message_id,
                    agent_role, agent_label, branch_name, worktree_path,
                    commit_sha, parent_sha, summary, status, reverted_by_sha,
                    created_at, reverted_at
             FROM change_checkpoints
             WHERE goal_id = ?1
             ORDER BY created_at ASC",
        )?;
        let mut items: Vec<ChangeCheckpoint> = stmt
            .query_map(params![goal_id.to_string()], decode_checkpoint_row)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(stmt);
        for cp in &mut items {
            cp.files = load_checkpoint_files(&guard, cp.id)?;
        }
        Ok(items)
    }

    /// Lists all checkpoints recorded for a specific [`AutomationRun`] (`run_id`), oldest first.
    pub fn list_change_checkpoints_for_run(&self, run_id: Uuid) -> Result<Vec<ChangeCheckpoint>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT id, workspace_id, goal_id, run_id, turn_message_id,
                    agent_role, agent_label, branch_name, worktree_path,
                    commit_sha, parent_sha, summary, status, reverted_by_sha,
                    created_at, reverted_at
             FROM change_checkpoints
             WHERE run_id = ?1
             ORDER BY created_at ASC",
        )?;
        let mut items: Vec<ChangeCheckpoint> = stmt
            .query_map(params![run_id.to_string()], decode_checkpoint_row)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(stmt);
        for cp in &mut items {
            cp.files = load_checkpoint_files(&guard, cp.id)?;
        }
        Ok(items)
    }

    /// Lists all checkpoints for a specific Orchestrate assistant turn (`goal_id` + `turn_message_id`).
    pub fn list_change_checkpoints_for_turn(
        &self,
        goal_id: Uuid,
        turn_message_id: Uuid,
    ) -> Result<Vec<ChangeCheckpoint>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT id, workspace_id, goal_id, run_id, turn_message_id,
                    agent_role, agent_label, branch_name, worktree_path,
                    commit_sha, parent_sha, summary, status, reverted_by_sha,
                    created_at, reverted_at
             FROM change_checkpoints
             WHERE goal_id = ?1 AND turn_message_id = ?2
             ORDER BY created_at ASC",
        )?;
        let mut items: Vec<ChangeCheckpoint> = stmt
            .query_map(
                params![goal_id.to_string(), turn_message_id.to_string()],
                decode_checkpoint_row,
            )?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(stmt);
        for cp in &mut items {
            cp.files = load_checkpoint_files(&guard, cp.id)?;
        }
        Ok(items)
    }

    /// Looks up the [`AutomationRun`] id associated with `goal_id`, if this thread belongs to an automation run.
    pub fn find_automation_run_id_by_goal(&self, goal_id: Uuid) -> Result<Option<Uuid>> {
        let guard = self.lock()?;
        let row: Option<String> = guard
            .query_row(
                "SELECT id FROM automation_runs WHERE goal_id = ?1 ORDER BY started_at DESC LIMIT 1",
                params![goal_id.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        Ok(row.as_deref().map(parse_uuid))
    }

    /// Marks an entire checkpoint (and all of its active files) as reverted.
    pub fn mark_change_checkpoint_reverted(
        &self,
        checkpoint_id: Uuid,
        revert_commit_sha: &str,
    ) -> Result<()> {
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        let now = Utc::now().to_rfc3339();
        tx.execute(
            "UPDATE change_checkpoints
             SET status = ?1, reverted_by_sha = ?2, reverted_at = ?3
             WHERE id = ?4",
            params![
                to_json_enum(CheckpointStatus::Reverted)?,
                revert_commit_sha,
                now,
                checkpoint_id.to_string(),
            ],
        )?;
        tx.execute(
            "UPDATE change_checkpoint_files
             SET status = ?1, reverted_by_sha = COALESCE(reverted_by_sha, ?2)
             WHERE checkpoint_id = ?3",
            params![
                to_json_enum(CheckpointFileStatus::Reverted)?,
                revert_commit_sha,
                checkpoint_id.to_string(),
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Marks a single file inside a checkpoint as reverted, automatically updating the
    /// parent checkpoint's status to `partially_reverted` or `reverted`.
    pub fn mark_change_checkpoint_file_reverted(
        &self,
        checkpoint_id: Uuid,
        file_path: &str,
        revert_commit_sha: &str,
    ) -> Result<()> {
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        tx.execute(
            "UPDATE change_checkpoint_files
             SET status = ?1, reverted_by_sha = ?2
             WHERE checkpoint_id = ?3 AND file_path = ?4",
            params![
                to_json_enum(CheckpointFileStatus::Reverted)?,
                revert_commit_sha,
                checkpoint_id.to_string(),
                file_path,
            ],
        )?;
        let active_remaining: i64 = tx.query_row(
            "SELECT COUNT(*) FROM change_checkpoint_files
             WHERE checkpoint_id = ?1 AND status = 'active'",
            params![checkpoint_id.to_string()],
            |r| r.get(0),
        )?;
        let new_status = if active_remaining == 0 {
            CheckpointStatus::Reverted
        } else {
            CheckpointStatus::PartiallyReverted
        };
        let reverted_at = if active_remaining == 0 {
            Some(Utc::now().to_rfc3339())
        } else {
            None
        };
        tx.execute(
            "UPDATE change_checkpoints
             SET status = ?1,
                 reverted_by_sha = CASE WHEN ?2 = 'reverted' THEN ?3 ELSE reverted_by_sha END,
                 reverted_at = COALESCE(?4, reverted_at)
             WHERE id = ?5",
            params![
                to_json_enum(new_status)?,
                to_json_enum(new_status)?,
                revert_commit_sha,
                reverted_at,
                checkpoint_id.to_string(),
            ],
        )?;
        tx.commit()?;
        Ok(())
    }
}

fn load_checkpoint_files(
    conn: &rusqlite::Connection,
    checkpoint_id: Uuid,
) -> Result<Vec<ChangeCheckpointFile>> {
    let mut stmt = conn.prepare(
        "SELECT checkpoint_id, file_path, additions, deletions, status, reverted_by_sha
         FROM change_checkpoint_files
         WHERE checkpoint_id = ?1
         ORDER BY file_path ASC",
    )?;
    let files = stmt
        .query_map(params![checkpoint_id.to_string()], |row| {
            let cp_id_str: String = row.get(0)?;
            let status_str: String = row.get(4)?;
            Ok(ChangeCheckpointFile {
                checkpoint_id: parse_uuid(&cp_id_str),
                file_path: row.get(1)?,
                additions: row.get::<_, i64>(2)?.max(0) as u32,
                deletions: row.get::<_, i64>(3)?.max(0) as u32,
                status: from_json_enum(&status_str).unwrap_or_default(),
                reverted_by_sha: row.get(5)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(files)
}

fn decode_checkpoint_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ChangeCheckpoint> {
    let id_str: String = row.get(0)?;
    let ws_str: String = row.get(1)?;
    let goal_str: String = row.get(2)?;
    let run_str: Option<String> = row.get(3)?;
    let turn_str: Option<String> = row.get(4)?;
    let status_str: String = row.get(12)?;
    let created_str: String = row.get(14)?;
    let reverted_str: Option<String> = row.get(15)?;

    Ok(ChangeCheckpoint {
        id: parse_uuid(&id_str),
        workspace_id: parse_uuid(&ws_str),
        goal_id: parse_uuid(&goal_str),
        run_id: run_str.as_deref().map(parse_uuid),
        turn_message_id: turn_str.as_deref().map(parse_uuid),
        agent_role: row.get(5)?,
        agent_label: row.get(6)?,
        branch_name: row.get(7)?,
        worktree_path: row.get(8)?,
        commit_sha: row.get(9)?,
        parent_sha: row.get(10)?,
        summary: row.get(11)?,
        status: from_json_enum(&status_str).unwrap_or_default(),
        reverted_by_sha: row.get(13)?,
        created_at: parse_dt(&created_str),
        reverted_at: reverted_str.as_deref().map(parse_dt),
        files: Vec::new(),
    })
}
