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
        touch_checkpoint_parents_in_tx(&tx, checkpoint_id, &now)?;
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
        let now_str = Utc::now().to_rfc3339();
        let reverted_at = if active_remaining == 0 {
            Some(now_str.clone())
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
        touch_checkpoint_parents_in_tx(&tx, checkpoint_id, &now_str)?;
        tx.commit()?;
        Ok(())
    }

    /// Resolves the owning `automation_id` for a given `automation_runs.id`.
    pub fn find_automation_id_by_run_id(&self, run_id: Uuid) -> Result<Option<Uuid>> {
        let guard = self.lock()?;
        let id_str: Option<String> = guard
            .query_row(
                "SELECT automation_id FROM automation_runs WHERE id = ?1",
                params![run_id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(id_str.as_deref().map(parse_uuid))
    }
}

/// Bumps `goals.updated_at` (and `automations.updated_at` when linked to an automation run)
/// so mesh sync digests (`ChatSyncDigest` / `AutomationSyncDigest`) detect checkpoint reverts
/// after offline peers reconnect.
fn touch_checkpoint_parents_in_tx(
    tx: &rusqlite::Transaction<'_>,
    checkpoint_id: Uuid,
    now_rfc3339: &str,
) -> Result<()> {
    let parent: Option<(String, Option<String>)> = tx
        .query_row(
            "SELECT goal_id, run_id FROM change_checkpoints WHERE id = ?1",
            params![checkpoint_id.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((goal_id, run_id)) = parent {
        tx.execute(
            "UPDATE goals SET updated_at = ?1 WHERE id = ?2",
            params![now_rfc3339, goal_id],
        )?;
        if let Some(rid) = run_id {
            tx.execute(
                "UPDATE automations
                 SET updated_at = ?1
                 WHERE id IN (SELECT automation_id FROM automation_runs WHERE id = ?2)",
                params![now_rfc3339, rid],
            )?;
        }
    }
    Ok(())
}

/// Idempotently upserts a synced [`ChangeCheckpoint`] and its file rows inside an active
/// SQLite transaction (used by `sync_goal_bundle` and `sync_automation_bundle`).
///
/// Validates FK presence (`workspace_id`, `goal_id`, optional `run_id`) so out-of-order
/// bundle sync never triggers foreign-key errors, and merges revert statuses monotonically.
pub(super) fn upsert_change_checkpoint_in_tx(
    tx: &rusqlite::Transaction<'_>,
    cp: &ChangeCheckpoint,
) -> Result<bool> {
    let ws_exists: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM workspaces WHERE id = ?1",
            params![cp.workspace_id.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    if ws_exists.is_none() {
        return Ok(false);
    }

    let goal_exists: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM goals WHERE id = ?1",
            params![cp.goal_id.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    if goal_exists.is_none() {
        return Ok(false);
    }

    let valid_run_id = match cp.run_id {
        Some(rid) => {
            let run_exists: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM automation_runs WHERE id = ?1",
                    params![rid.to_string()],
                    |row| row.get(0),
                )
                .optional()?;
            run_exists.map(|_| rid.to_string())
        }
        None => None,
    };

    let status_s = to_json_enum(cp.status)?;
    let rows = tx.execute(
        "INSERT INTO change_checkpoints (
            id, workspace_id, goal_id, run_id, turn_message_id,
            agent_role, agent_label, branch_name, worktree_path,
            commit_sha, parent_sha, summary, status, reverted_by_sha,
            created_at, reverted_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
        ON CONFLICT(id) DO UPDATE SET
            run_id = COALESCE(excluded.run_id, change_checkpoints.run_id),
            turn_message_id = COALESCE(excluded.turn_message_id, change_checkpoints.turn_message_id),
            status = CASE
                WHEN change_checkpoints.status = 'reverted' THEN 'reverted'
                WHEN excluded.status = 'reverted' THEN 'reverted'
                WHEN excluded.status = 'partially_reverted' THEN 'partially_reverted'
                ELSE change_checkpoints.status
            END,
            reverted_by_sha = COALESCE(excluded.reverted_by_sha, change_checkpoints.reverted_by_sha),
            reverted_at = COALESCE(excluded.reverted_at, change_checkpoints.reverted_at)",
        params![
            cp.id.to_string(),
            cp.workspace_id.to_string(),
            cp.goal_id.to_string(),
            valid_run_id,
            cp.turn_message_id.map(|u| u.to_string()),
            &cp.agent_role,
            &cp.agent_label,
            &cp.branch_name,
            &cp.worktree_path,
            &cp.commit_sha,
            &cp.parent_sha,
            &cp.summary,
            status_s,
            &cp.reverted_by_sha,
            cp.created_at.to_rfc3339(),
            cp.reverted_at.map(|dt| dt.to_rfc3339()),
        ],
    )?;

    for file in &cp.files {
        let f_status = to_json_enum(file.status)?;
        tx.execute(
            "INSERT INTO change_checkpoint_files (
                checkpoint_id, file_path, additions, deletions, status, reverted_by_sha
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            ON CONFLICT(checkpoint_id, file_path) DO UPDATE SET
                status = CASE
                    WHEN change_checkpoint_files.status = 'reverted' OR excluded.status = 'reverted'
                    THEN 'reverted'
                    ELSE change_checkpoint_files.status
                END,
                reverted_by_sha = COALESCE(excluded.reverted_by_sha, change_checkpoint_files.reverted_by_sha)",
            params![
                cp.id.to_string(),
                &file.file_path,
                file.additions as i64,
                file.deletions as i64,
                f_status,
                &file.reverted_by_sha,
            ],
        )?;
    }

    Ok(rows > 0)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        Automation, AutomationRun, AutomationRunStatus, AutomationTriggerSource, ThinkingLevel,
    };
    use crate::schedule::AutomationSchedule;

    #[test]
    fn goal_and_automation_bundles_sync_checkpoints_and_reverts_monotonically() {
        let store_a = SymphonyStore::open_in_memory().unwrap();
        let store_b = SymphonyStore::open_in_memory().unwrap();

        let ws = store_a
            .register_workspace("demo", "/tmp/demo", "main")
            .unwrap();
        let goal = store_a
            .create_goal(Some(ws.id), "Chat", "Fix bug", None)
            .unwrap();
        let now = Utc::now();
        let auto = Automation {
            id: Uuid::now_v7(),
            name: "Nightly".into(),
            prompt: "Run checks".into(),
            workspace_id: Some(ws.id),
            agent_mode: "agent".into(),
            thinking_level: ThinkingLevel::Auto,
            model_id: None,
            owner_node_id: "node_a".into(),
            target_node_id: None,
            schedule: AutomationSchedule::Interval {
                every_minutes: 60,
                start_at: None,
            },
            enabled: true,
            next_run_at: Some(now),
            last_run_at: None,
            last_run_status: None,
            created_at: now,
            updated_at: now,
            trust_profile: None,
            approval_timeout_secs: None,
        };
        store_a.insert_automation(&auto).unwrap();
        let run = AutomationRun {
            id: Uuid::now_v7(),
            automation_id: auto.id,
            goal_id: Some(goal.id),
            trigger: AutomationTriggerSource::Manual,
            status: AutomationRunStatus::Succeeded,
            output_preview: Some("ok".into()),
            error_text: None,
            tool_calls_count: 1,
            started_at: now,
            ended_at: Some(now),
        };
        store_a.insert_automation_run(&run).unwrap();

        let cp_id = Uuid::now_v7();
        let cp = ChangeCheckpoint {
            id: cp_id,
            workspace_id: ws.id,
            goal_id: goal.id,
            run_id: Some(run.id),
            turn_message_id: None,
            agent_role: "conductor".into(),
            agent_label: "Main Agent".into(),
            branch_name: "internal".into(),
            worktree_path: "/tmp/demo".into(),
            commit_sha: "abc1234".into(),
            parent_sha: Some("0000000".into()),
            summary: "Fix bug".into(),
            status: CheckpointStatus::Active,
            reverted_by_sha: None,
            created_at: now,
            reverted_at: None,
            files: vec![ChangeCheckpointFile {
                checkpoint_id: cp_id,
                file_path: "src/lib.rs".into(),
                additions: 5,
                deletions: 2,
                status: CheckpointFileStatus::Active,
                reverted_by_sha: None,
            }],
        };
        store_a.insert_change_checkpoint(&cp).unwrap();

        // Sync goal bundle then automation bundle to peer B.
        let goal_bundle = store_a.get_goal_bundle(goal.id).unwrap().unwrap();
        assert_eq!(goal_bundle.checkpoints.len(), 1);
        store_b.sync_goal_bundle(&goal_bundle).unwrap();

        let auto_bundle = store_a.get_automation_bundle(auto.id).unwrap().unwrap();
        assert_eq!(auto_bundle.checkpoints.len(), 1);
        store_b.sync_automation_bundle(&auto_bundle).unwrap();

        let synced = store_b.list_change_checkpoints_for_run(run.id).unwrap();
        assert_eq!(synced.len(), 1);
        assert_eq!(synced[0].status, CheckpointStatus::Active);

        let goal_before_revert = store_a.get_goal(goal.id).unwrap().unwrap().updated_at;
        let auto_before_revert = store_a.get_automation(auto.id).unwrap().unwrap().updated_at;
        std::thread::sleep(std::time::Duration::from_millis(5));

        // Revert on A and re-sync — peer B transitions monotonically to Reverted
        // and parent updated_at timestamps advance so offline peers detect the change.
        store_a
            .mark_change_checkpoint_reverted(cp_id, "rev9999")
            .unwrap();
        assert!(store_a.get_goal(goal.id).unwrap().unwrap().updated_at > goal_before_revert);
        assert!(store_a.get_automation(auto.id).unwrap().unwrap().updated_at > auto_before_revert);

        let updated_bundle = store_a.get_goal_bundle(goal.id).unwrap().unwrap();
        store_b.sync_goal_bundle(&updated_bundle).unwrap();

        let after = store_b.get_change_checkpoint(cp_id).unwrap().unwrap();
        assert_eq!(after.status, CheckpointStatus::Reverted);
        assert_eq!(after.reverted_by_sha.as_deref(), Some("rev9999"));
        assert_eq!(after.files[0].status, CheckpointFileStatus::Reverted);
    }
}
