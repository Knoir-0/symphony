use chrono::{DateTime, Utc};
use rusqlite::{params, OptionalExtension};
use uuid::Uuid;

use crate::domain::{
    AgentMessage, Artifact, ArtifactKind, ChatAttachment, Goal, GoalDetailBundle, GoalQuestion,
    GoalQuestionAnswerInput, GoalQuestionInput, GoalStatus, GoalTranscriptRecord, MessageRole,
    NodeId, QuestionOption, QuestionStatus,
};
use crate::error::{Result, SymphonyError};

use super::{
    append_event_tx, from_json_enum, parse_dt, parse_uuid, to_json_enum, DomainEventRecord,
    SymphonyStore,
};

pub type ChatDigestRow = (Uuid, DateTime<Utc>, usize, Option<DateTime<Utc>>);

struct GoalReadCandidate {
    goal_id: Uuid,
    updated_at: DateTime<Utc>,
    existing_read: Option<DateTime<Utc>>,
    latest_assistant: Option<DateTime<Utc>>,
    latest_msg: Option<DateTime<Utc>>,
}

impl SymphonyStore {
    pub fn create_goal(
        &self,
        workspace_id: Option<Uuid>,
        title: impl Into<String>,
        prompt: impl Into<String>,
        conductor_node_id: Option<NodeId>,
    ) -> Result<Goal> {
        let now = Utc::now();
        let goal = Goal {
            id: Uuid::now_v7(),
            workspace_id,
            title: title.into(),
            prompt: prompt.into(),
            status: GoalStatus::Queued,
            worktree_path: None,
            branch_name: None,
            conductor_node_id,
            created_at: now,
            updated_at: now,
            last_read_at: Some(now),
            is_unread: false,
            last_mode: None,
            last_model_id: None,
            last_thinking_level: None,
            last_target_node_id: None,
        };

        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        tx.execute(
            "INSERT INTO goals (
                id, workspace_id, title, prompt, status,
                worktree_path, branch_name, conductor_node_id, created_at, updated_at, last_read_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                goal.id.to_string(),
                goal.workspace_id.map(|u| u.to_string()),
                &goal.title,
                &goal.prompt,
                to_json_enum(goal.status)?,
                &goal.worktree_path,
                &goal.branch_name,
                goal.conductor_node_id.as_ref().map(|n| n.as_str()),
                goal.created_at.to_rfc3339(),
                goal.updated_at.to_rfc3339(),
                goal.last_read_at.map(|ts| ts.to_rfc3339()),
            ],
        )?;
        append_event_tx(
            &tx,
            "goal.created",
            &goal.id.to_string(),
            &serde_json::to_value(&goal)?,
        )?;
        tx.commit()?;
        Ok(goal)
    }

    pub fn update_goal_status(&self, goal_id: Uuid, status: GoalStatus) -> Result<()> {
        let now = Utc::now();
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        let changed = tx.execute(
            "UPDATE goals SET status = ?1, updated_at = ?2 WHERE id = ?3",
            params![to_json_enum(status)?, now.to_rfc3339(), goal_id.to_string()],
        )?;
        if changed == 0 {
            return Err(SymphonyError::NotFound(format!("goal {goal_id}")));
        }
        append_event_tx(
            &tx,
            "goal.status_changed",
            &goal_id.to_string(),
            &serde_json::json!({ "goal_id": goal_id, "status": status }),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn get_goal(&self, goal_id: Uuid) -> Result<Option<Goal>> {
        let guard = self.lock()?;
        let goal = guard
            .query_row(
                "SELECT g.id, g.workspace_id, g.title, g.prompt, g.status, g.worktree_path,
                        g.branch_name, g.conductor_node_id, g.created_at, g.updated_at,
                        g.last_read_at,
                        (SELECT m.created_at FROM messages m
                         WHERE m.goal_id = g.id AND m.sender_role IN ('conductor', 'worker')
                         ORDER BY julianday(m.created_at) DESC, m.id DESC
                         LIMIT 1),
                        g.last_mode, g.last_model_id, g.last_thinking_level, g.last_target_node_id
                 FROM goals g WHERE g.id = ?1",
                params![goal_id.to_string()],
                map_goal_row,
            )
            .optional()?;
        Ok(goal)
    }

    pub fn list_goals(&self) -> Result<Vec<Goal>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT g.id, g.workspace_id, g.title, g.prompt, g.status, g.worktree_path,
                    g.branch_name, g.conductor_node_id, g.created_at, g.updated_at,
                    g.last_read_at,
                    (SELECT m.created_at FROM messages m
                     WHERE m.goal_id = g.id AND m.sender_role IN ('conductor', 'worker')
                     ORDER BY julianday(m.created_at) DESC, m.id DESC
                     LIMIT 1),
                    g.last_mode, g.last_model_id, g.last_thinking_level, g.last_target_node_id
             FROM goals g ORDER BY g.created_at DESC",
        )?;
        let rows = stmt.query_map([], map_goal_row)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn list_chat_goals(&self) -> Result<Vec<Goal>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT g.id, g.workspace_id, g.title, g.prompt, g.status, g.worktree_path,
                    g.branch_name, g.conductor_node_id, g.created_at, g.updated_at,
                    g.last_read_at,
                    (SELECT m.created_at FROM messages m
                     WHERE m.goal_id = g.id AND m.sender_role IN ('conductor', 'worker')
                     ORDER BY julianday(m.created_at) DESC, m.id DESC
                     LIMIT 1),
                    g.last_mode, g.last_model_id, g.last_thinking_level, g.last_target_node_id
             FROM goals g WHERE g.workspace_id IS NULL ORDER BY g.created_at DESC",
        )?;
        let rows = stmt.query_map([], map_goal_row)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    /// Marks `goal_id` as read by advancing `last_read_at` to at least `max(now, updated_at, latest_message_at)`
    /// so clock skew between peers can never leave a freshly-read chat marked unread.
    /// Does not modify `goals.updated_at`.
    pub fn mark_goal_read(&self, goal_id: Uuid) -> Result<Option<DateTime<Utc>>> {
        let now = Utc::now();
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        let existing: Option<(String, Option<String>, Option<String>)> = tx
            .query_row(
                "SELECT g.updated_at, g.last_read_at,
                        (SELECT m.created_at FROM messages m
                         WHERE m.goal_id = g.id
                         ORDER BY julianday(m.created_at) DESC, m.id DESC
                         LIMIT 1)
                 FROM goals g WHERE g.id = ?1",
                params![goal_id.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((updated_raw, last_read_raw, latest_msg_raw)) = existing else {
            return Ok(None);
        };
        let updated_at = parse_dt(&updated_raw);
        let existing_read = last_read_raw.as_deref().map(parse_dt);
        let latest_msg = latest_msg_raw.as_deref().map(parse_dt);
        let target_read = [Some(now), existing_read, Some(updated_at), latest_msg]
            .into_iter()
            .flatten()
            .max()
            .unwrap_or(now);

        if existing_read.map_or(true, |cur| target_read > cur) {
            tx.execute(
                "UPDATE goals SET last_read_at = ?1 WHERE id = ?2",
                params![target_read.to_rfc3339(), goal_id.to_string()],
            )?;
            tx.commit()?;
        }
        Ok(Some(target_read))
    }

    /// Marks all currently unread goals as read in a single transaction, returning the updated
    /// `(goal_id, last_read_at)` pairs for mesh broadcast.
    pub fn mark_all_goals_read(&self) -> Result<Vec<(Uuid, DateTime<Utc>)>> {
        let now = Utc::now();
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        let rows: Vec<GoalReadCandidate> = {
            let mut stmt = tx.prepare(
                "SELECT g.id, g.updated_at, g.last_read_at,
                        (SELECT m.created_at FROM messages m
                         WHERE m.goal_id = g.id AND m.sender_role IN ('conductor', 'worker')
                         ORDER BY julianday(m.created_at) DESC, m.id DESC
                         LIMIT 1),
                        (SELECT m.created_at FROM messages m
                         WHERE m.goal_id = g.id
                         ORDER BY julianday(m.created_at) DESC, m.id DESC
                         LIMIT 1)
                 FROM goals g",
            )?;
            let mapped = stmt.query_map([], |row| {
                Ok(GoalReadCandidate {
                    goal_id: parse_uuid(&row.get::<_, String>(0)?),
                    updated_at: parse_dt(&row.get::<_, String>(1)?),
                    existing_read: row.get::<_, Option<String>>(2)?.as_deref().map(parse_dt),
                    latest_assistant: row.get::<_, Option<String>>(3)?.as_deref().map(parse_dt),
                    latest_msg: row.get::<_, Option<String>>(4)?.as_deref().map(parse_dt),
                })
            })?;
            mapped.collect::<std::result::Result<Vec<_>, _>>()?
        };

        let mut updated = Vec::new();
        for row in rows {
            let is_unread = match (row.latest_assistant, row.existing_read) {
                (Some(latest), Some(read_at)) => latest > read_at,
                (Some(_), None) => true,
                (None, _) => false,
            };
            if !is_unread {
                continue;
            }
            let target_read = [
                Some(now),
                row.existing_read,
                Some(row.updated_at),
                row.latest_assistant,
                row.latest_msg,
            ]
            .into_iter()
            .flatten()
            .max()
            .unwrap_or(now);
            tx.execute(
                "UPDATE goals SET last_read_at = ?1 WHERE id = ?2",
                params![target_read.to_rfc3339(), row.goal_id.to_string()],
            )?;
            updated.push((row.goal_id, target_read));
        }
        tx.commit()?;
        Ok(updated)
    }

    /// Monotonically advances `last_read_at` for `goal_id` when a peer reports a newer read timestamp.
    /// Returns `true` if local `last_read_at` was advanced.
    pub fn merge_goal_read_state(
        &self,
        goal_id: Uuid,
        remote_last_read_at: DateTime<Utc>,
    ) -> Result<bool> {
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        let existing: Option<Option<String>> = tx
            .query_row(
                "SELECT last_read_at FROM goals WHERE id = ?1",
                params![goal_id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        let Some(existing_raw) = existing else {
            return Ok(false);
        };
        let existing_dt = existing_raw.as_deref().map(parse_dt);
        if existing_dt.is_some_and(|cur| cur >= remote_last_read_at) {
            return Ok(false);
        }
        tx.execute(
            "UPDATE goals SET last_read_at = ?1 WHERE id = ?2",
            params![remote_last_read_at.to_rfc3339(), goal_id.to_string()],
        )?;
        tx.commit()?;
        Ok(true)
    }

    pub fn set_goal_worktree(
        &self,
        goal_id: Uuid,
        worktree_path: Option<&str>,
        branch_name: Option<&str>,
    ) -> Result<()> {
        let now = Utc::now();
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        let changed = tx.execute(
            "UPDATE goals SET worktree_path = ?1, branch_name = ?2, updated_at = ?3 WHERE id = ?4",
            params![
                worktree_path,
                branch_name,
                now.to_rfc3339(),
                goal_id.to_string(),
            ],
        )?;
        if changed == 0 {
            return Err(SymphonyError::NotFound(format!("goal {goal_id}")));
        }
        append_event_tx(
            &tx,
            "goal.worktree_updated",
            &goal_id.to_string(),
            &serde_json::json!({
                "goal_id": goal_id,
                "worktree_path": worktree_path,
                "branch_name": branch_name,
            }),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn set_goal_conductor(&self, goal_id: Uuid, conductor_node_id: &NodeId) -> Result<()> {
        let now = Utc::now();
        let guard = self.lock()?;
        guard.execute(
            "UPDATE goals SET conductor_node_id = ?1, updated_at = ?2 WHERE id = ?3",
            params![
                conductor_node_id.as_str(),
                now.to_rfc3339(),
                goal_id.to_string(),
            ],
        )?;
        Ok(())
    }

    pub fn update_goal_prompt(&self, goal_id: Uuid, prompt: &str) -> Result<()> {
        let now = Utc::now();
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        tx.execute(
            "UPDATE goals SET prompt = ?1, updated_at = ?2 WHERE id = ?3",
            params![prompt, now.to_rfc3339(), goal_id.to_string()],
        )?;
        append_event_tx(
            &tx,
            "goal.prompt_updated",
            &goal_id.to_string(),
            &serde_json::json!({ "goal_id": goal_id, "prompt": prompt }),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn update_goal_title(&self, goal_id: Uuid, title: &str) -> Result<()> {
        let now = Utc::now();
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        let changed = tx.execute(
            "UPDATE goals SET title = ?1, updated_at = ?2 WHERE id = ?3",
            params![title, now.to_rfc3339(), goal_id.to_string()],
        )?;
        if changed == 0 {
            return Err(SymphonyError::NotFound(format!("goal {goal_id}")));
        }
        append_event_tx(
            &tx,
            "goal.title_updated",
            &goal_id.to_string(),
            &serde_json::json!({ "goal_id": goal_id, "title": title }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Persists the last-used composer settings (mode, model, thinking level, target node) for a chat goal.
    /// Any `None` argument leaves the existing stored column unchanged.
    pub fn update_goal_preferences(
        &self,
        goal_id: Uuid,
        last_mode: Option<&str>,
        last_model_id: Option<&str>,
        last_thinking_level: Option<&str>,
        last_target_node_id: Option<&str>,
    ) -> Result<()> {
        let clean = |v: Option<&str>| {
            v.map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let mode = clean(last_mode);
        let model = clean(last_model_id);
        let thinking = clean(last_thinking_level);
        let target = clean(last_target_node_id);
        if mode.is_none() && model.is_none() && thinking.is_none() && target.is_none() {
            return Ok(());
        }
        let now = Utc::now();
        let guard = self.lock()?;
        guard.execute(
            "UPDATE goals SET
                last_mode = COALESCE(?1, last_mode),
                last_model_id = COALESCE(?2, last_model_id),
                last_thinking_level = COALESCE(?3, last_thinking_level),
                last_target_node_id = COALESCE(?4, last_target_node_id),
                updated_at = ?5
             WHERE id = ?6",
            params![
                mode,
                model,
                thinking,
                target,
                now.to_rfc3339(),
                goal_id.to_string(),
            ],
        )?;
        Ok(())
    }

    pub fn delete_goal(&self, goal_id: Uuid) -> Result<bool> {
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        let now = Utc::now().to_rfc3339();
        let deleted = tx.execute(
            "DELETE FROM goals WHERE id = ?1",
            params![goal_id.to_string()],
        )?;
        tx.execute(
            "INSERT INTO deleted_goals (goal_id, deleted_at)
             VALUES (?1, ?2)
             ON CONFLICT(goal_id) DO UPDATE SET deleted_at = excluded.deleted_at",
            params![goal_id.to_string(), &now],
        )?;
        if deleted > 0 {
            append_event_tx(
                &tx,
                "goal.deleted",
                &goal_id.to_string(),
                &serde_json::json!({ "goal_id": goal_id }),
            )?;
        }
        tx.commit()?;
        Ok(deleted > 0)
    }

    pub fn is_goal_deleted(&self, goal_id: Uuid) -> Result<bool> {
        let guard = self.lock()?;
        let exists: Option<i64> = guard
            .query_row(
                "SELECT 1 FROM deleted_goals WHERE goal_id = ?1",
                params![goal_id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(exists.is_some())
    }

    pub fn list_deleted_goal_ids(&self) -> Result<Vec<Uuid>> {
        let guard = self.lock()?;
        let mut stmt =
            guard.prepare("SELECT goal_id FROM deleted_goals ORDER BY deleted_at DESC")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            let raw = row?;
            if let Ok(id) = Uuid::parse_str(&raw) {
                out.push(id);
            }
        }
        Ok(out)
    }

    pub fn append_message(
        &self,
        goal_id: Uuid,
        task_id: Option<Uuid>,
        sender_role: MessageRole,
        sender_node_id: Option<NodeId>,
        content: impl Into<String>,
    ) -> Result<AgentMessage> {
        self.append_message_with_attachments(
            goal_id,
            task_id,
            sender_role,
            sender_node_id,
            content,
            Vec::new(),
        )
    }

    pub fn append_message_with_attachments(
        &self,
        goal_id: Uuid,
        task_id: Option<Uuid>,
        sender_role: MessageRole,
        sender_node_id: Option<NodeId>,
        content: impl Into<String>,
        attachments: Vec<ChatAttachment>,
    ) -> Result<AgentMessage> {
        let msg = AgentMessage {
            id: Uuid::now_v7(),
            goal_id,
            task_id,
            sender_role,
            sender_node_id,
            content: content.into(),
            attachments,
            created_at: Utc::now(),
        };
        let attachments_json = serde_json::to_string(&msg.attachments)?;
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        tx.execute(
            "INSERT INTO messages (id, goal_id, task_id, sender_role, sender_node_id, content, created_at, attachments_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                msg.id.to_string(),
                msg.goal_id.to_string(),
                msg.task_id.map(|u| u.to_string()),
                to_json_enum(msg.sender_role)?,
                msg.sender_node_id.as_ref().map(|n| n.as_str()),
                &msg.content,
                msg.created_at.to_rfc3339(),
                attachments_json,
            ],
        )?;
        tx.execute(
            "UPDATE goals SET updated_at = ?1 WHERE id = ?2",
            params![msg.created_at.to_rfc3339(), msg.goal_id.to_string()],
        )?;
        append_event_tx(
            &tx,
            "message.appended",
            &msg.goal_id.to_string(),
            &serde_json::to_value(&msg)?,
        )?;
        tx.commit()?;
        Ok(msg)
    }

    pub fn list_messages_for_goal(&self, goal_id: Uuid) -> Result<Vec<AgentMessage>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT id, goal_id, task_id, sender_role, sender_node_id, content, created_at, attachments_json
             FROM messages WHERE goal_id = ?1 ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map(params![goal_id.to_string()], |row| {
            let role_s: String = row.get(3)?;
            let sender_node: Option<String> = row.get(4)?;
            let attachments_raw: String = row.get::<_, Option<String>>(7)?.unwrap_or_default();
            let attachments: Vec<ChatAttachment> =
                serde_json::from_str(&attachments_raw).unwrap_or_default();
            Ok(AgentMessage {
                id: parse_uuid(&row.get::<_, String>(0)?),
                goal_id: parse_uuid(&row.get::<_, String>(1)?),
                task_id: row.get::<_, Option<String>>(2)?.as_deref().map(parse_uuid),
                sender_role: from_json_enum(&role_s).unwrap_or(MessageRole::System),
                sender_node_id: sender_node.and_then(|s| NodeId::new(s).ok()),
                content: row.get(5)?,
                attachments,
                created_at: parse_dt(&row.get::<_, String>(6)?),
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    /// Returns lightweight `(goal_id, updated_at, message_count, last_read_at)` summaries for all
    /// goals/chats to drive network-wide bidirectional chat synchronization across paired peers.
    pub fn list_chat_digests(&self) -> Result<Vec<ChatDigestRow>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT g.id, g.updated_at, COUNT(m.id), g.last_read_at
             FROM goals g
             LEFT JOIN messages m ON m.goal_id = g.id
             GROUP BY g.id
             ORDER BY g.updated_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            let id = parse_uuid(&row.get::<_, String>(0)?);
            let updated_at = parse_dt(&row.get::<_, String>(1)?);
            let count: i64 = row.get(2)?;
            let last_read_at = row.get::<_, Option<String>>(3)?.as_deref().map(parse_dt);
            Ok((id, updated_at, count.max(0) as usize, last_read_at))
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_artifact(
        &self,
        goal_id: Uuid,
        task_id: Option<Uuid>,
        kind: ArtifactKind,
        title: impl Into<String>,
        uri_or_path: Option<String>,
        sha256: Option<String>,
        content_preview: impl Into<String>,
    ) -> Result<Artifact> {
        let artifact = Artifact {
            id: Uuid::now_v7(),
            goal_id,
            task_id,
            kind,
            title: title.into(),
            uri_or_path,
            sha256,
            content_preview: content_preview.into(),
            created_at: Utc::now(),
        };
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        tx.execute(
            "INSERT INTO artifacts (
                id, goal_id, task_id, kind, title, uri_or_path, sha256, content_preview, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                artifact.id.to_string(),
                artifact.goal_id.to_string(),
                artifact.task_id.map(|u| u.to_string()),
                to_json_enum(artifact.kind)?,
                &artifact.title,
                &artifact.uri_or_path,
                &artifact.sha256,
                &artifact.content_preview,
                artifact.created_at.to_rfc3339(),
            ],
        )?;
        append_event_tx(
            &tx,
            "artifact.created",
            &artifact.goal_id.to_string(),
            &serde_json::to_value(&artifact)?,
        )?;
        tx.commit()?;
        Ok(artifact)
    }

    pub fn list_artifacts_for_goal(&self, goal_id: Uuid) -> Result<Vec<Artifact>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT id, goal_id, task_id, kind, title, uri_or_path, sha256, content_preview, created_at
             FROM artifacts WHERE goal_id = ?1 ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map(params![goal_id.to_string()], |row| {
            let kind_s: String = row.get(3)?;
            Ok(Artifact {
                id: parse_uuid(&row.get::<_, String>(0)?),
                goal_id: parse_uuid(&row.get::<_, String>(1)?),
                task_id: row.get::<_, Option<String>>(2)?.as_deref().map(parse_uuid),
                kind: from_json_enum(&kind_s).unwrap_or(ArtifactKind::SummaryBrief),
                title: row.get(4)?,
                uri_or_path: row.get(5)?,
                sha256: row.get(6)?,
                content_preview: row.get(7)?,
                created_at: parse_dt(&row.get::<_, String>(8)?),
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    /// Reads domain events with `seq > after_seq` for incremental Conductor/Peer replication.
    pub fn list_events_since(&self, after_seq: i64, limit: u32) -> Result<Vec<DomainEventRecord>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT seq, event_type, aggregate_id, payload_json, created_at
             FROM domain_events
             WHERE seq > ?1
             ORDER BY seq ASC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![after_seq, limit], |row| {
            let payload_s: String = row.get(3)?;
            Ok(DomainEventRecord {
                seq: row.get(0)?,
                event_type: row.get(1)?,
                aggregate_id: row.get(2)?,
                payload: serde_json::from_str(&payload_s).unwrap_or(serde_json::Value::Null),
                created_at: parse_dt(&row.get::<_, String>(4)?),
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn get_goal_bundle(&self, goal_id: Uuid) -> Result<Option<GoalDetailBundle>> {
        let Some(goal) = self.get_goal(goal_id)? else {
            return Ok(None);
        };
        let workspace = match goal.workspace_id {
            Some(ws_id) => self.get_workspace(ws_id)?,
            None => None,
        };
        let tasks = self.list_tasks_for_goal(goal_id)?;
        let leases = self.list_leases_for_goal(goal_id)?;
        let runs = self.list_runs_for_goal(goal_id)?;
        let messages = self.list_messages_for_goal(goal_id)?;
        let artifacts = self.list_artifacts_for_goal(goal_id)?;
        let tool_invocations = self.list_tool_invocations_for_goal(goal_id)?;
        let questions = self.list_questions_for_goal(goal_id)?;
        let permission_approvals = self.list_permission_approvals(goal_id)?;
        let checkpoints = self.list_change_checkpoints_for_goal(goal_id)?;
        let subagents = self.list_subagent_runs(goal_id)?;
        Ok(Some(GoalDetailBundle {
            goal,
            workspace,
            tasks,
            leases,
            runs,
            messages,
            artifacts,
            tool_invocations,
            questions,
            permission_approvals,
            checkpoints,
            subagents,
        }))
    }

    /// Inserts a batch of blocking questions queued by an agent for `goal_id`.
    pub fn insert_goal_questions(
        &self,
        goal_id: Uuid,
        inputs: &[GoalQuestionInput],
    ) -> Result<Vec<GoalQuestion>> {
        if inputs.is_empty() {
            return Ok(Vec::new());
        }
        let now = Utc::now();
        let batch_id = Uuid::now_v7();
        let mut created = Vec::with_capacity(inputs.len());
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        for (idx, input) in inputs.iter().enumerate() {
            let q = GoalQuestion {
                id: Uuid::now_v7(),
                goal_id,
                batch_id,
                sort_order: idx as i32,
                question: input.question.trim().to_string(),
                multi_select: input.multi_select,
                options: input.options.clone(),
                status: QuestionStatus::Pending,
                selected_options: Vec::new(),
                custom_answer: None,
                created_at: now,
                answered_at: None,
            };
            let options_json = serde_json::to_string(&q.options)?;
            tx.execute(
                "INSERT INTO goal_questions (
                    id, goal_id, batch_id, sort_order, question, multi_select,
                    options_json, status, selected_options_json, custom_answer,
                    created_at, answered_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, '[]', NULL, ?9, NULL)",
                params![
                    q.id.to_string(),
                    q.goal_id.to_string(),
                    q.batch_id.to_string(),
                    q.sort_order,
                    &q.question,
                    if q.multi_select { 1i64 } else { 0i64 },
                    options_json,
                    to_json_enum(q.status)?,
                    q.created_at.to_rfc3339(),
                ],
            )?;
            created.push(q);
        }
        tx.execute(
            "UPDATE goals SET updated_at = ?1 WHERE id = ?2",
            params![now.to_rfc3339(), goal_id.to_string()],
        )?;
        append_event_tx(
            &tx,
            "goal.questions_queued",
            &goal_id.to_string(),
            &serde_json::json!({
                "goal_id": goal_id,
                "batch_id": batch_id,
                "count": created.len(),
            }),
        )?;
        tx.commit()?;
        Ok(created)
    }

    pub fn list_questions_for_goal(&self, goal_id: Uuid) -> Result<Vec<GoalQuestion>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT id, goal_id, batch_id, sort_order, question, multi_select,
                    options_json, status, selected_options_json, custom_answer,
                    created_at, answered_at
             FROM goal_questions
             WHERE goal_id = ?1
             ORDER BY created_at ASC, sort_order ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![goal_id.to_string()], map_goal_question_row)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn list_pending_question_goal_ids(&self) -> Result<Vec<Uuid>> {
        let guard = self.lock()?;
        let mut stmt = guard
            .prepare("SELECT DISTINCT goal_id FROM goal_questions WHERE status = 'pending'")?;
        let rows = stmt.query_map([], |row| {
            let raw: String = row.get(0)?;
            Ok(parse_uuid(&raw))
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    /// Marks the supplied questions on `goal_id` as answered and persists the user's selections/text.
    pub fn answer_goal_questions(
        &self,
        goal_id: Uuid,
        answers: &[GoalQuestionAnswerInput],
    ) -> Result<Vec<GoalQuestion>> {
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let answered_status = to_json_enum(QuestionStatus::Answered)?;
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        for ans in answers {
            let selected_json = serde_json::to_string(&ans.selected_options)?;
            let custom = ans
                .custom_answer
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            tx.execute(
                "UPDATE goal_questions
                 SET status = ?1,
                     selected_options_json = ?2,
                     custom_answer = ?3,
                     answered_at = ?4
                 WHERE id = ?5 AND goal_id = ?6",
                params![
                    &answered_status,
                    selected_json,
                    custom,
                    &now_str,
                    ans.question_id.to_string(),
                    goal_id.to_string(),
                ],
            )?;
        }
        tx.execute(
            "UPDATE goals SET updated_at = ?1 WHERE id = ?2",
            params![&now_str, goal_id.to_string()],
        )?;
        append_event_tx(
            &tx,
            "goal.questions_answered",
            &goal_id.to_string(),
            &serde_json::json!({
                "goal_id": goal_id,
                "count": answers.len(),
            }),
        )?;
        tx.commit()?;
        drop(guard);
        self.list_questions_for_goal(goal_id)
    }

    /// Dismisses all currently pending questions on `goal_id`.
    pub fn dismiss_goal_questions(&self, goal_id: Uuid) -> Result<usize> {
        let now_str = Utc::now().to_rfc3339();
        let dismissed_status = to_json_enum(QuestionStatus::Dismissed)?;
        let pending_status = to_json_enum(QuestionStatus::Pending)?;
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        let changed = tx.execute(
            "UPDATE goal_questions
             SET status = ?1, answered_at = ?2
             WHERE goal_id = ?3 AND status = ?4",
            params![
                dismissed_status,
                now_str,
                goal_id.to_string(),
                pending_status,
            ],
        )?;
        if changed > 0 {
            tx.execute(
                "UPDATE goals SET updated_at = ?1 WHERE id = ?2",
                params![&now_str, goal_id.to_string()],
            )?;
            append_event_tx(
                &tx,
                "goal.questions_dismissed",
                &goal_id.to_string(),
                &serde_json::json!({
                    "goal_id": goal_id,
                    "count": changed,
                }),
            )?;
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Upserts a complete `GoalDetailBundle` replicated from the active Conductor so any paired device
    /// can inspect the live Task DAG, messages, test reports, and unified diffs offline or across failovers.
    pub fn sync_goal_bundle(&self, bundle: &GoalDetailBundle) -> Result<()> {
        if self.is_goal_deleted(bundle.goal.id)? {
            return Ok(());
        }
        if let Some(ref ws) = bundle.workspace {
            self.upsert_workspace_record(ws)?;
        }
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;

        let g = &bundle.goal;
        let is_tombstoned: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM deleted_goals WHERE goal_id = ?1",
                params![g.id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        if is_tombstoned.is_some() {
            return Ok(());
        }
        let existing_last_read: Option<DateTime<Utc>> = tx
            .query_row(
                "SELECT last_read_at FROM goals WHERE id = ?1",
                params![g.id.to_string()],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
            .as_deref()
            .map(parse_dt);
        let merged_last_read = match (existing_last_read, g.last_read_at) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        tx.execute(
            "INSERT INTO goals (
                id, workspace_id, title, prompt, status,
                worktree_path, branch_name, conductor_node_id, created_at, updated_at, last_read_at,
                last_mode, last_model_id, last_thinking_level, last_target_node_id
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
             ON CONFLICT(id) DO UPDATE SET
                workspace_id = COALESCE(excluded.workspace_id, goals.workspace_id),
                title = CASE
                    WHEN lower(trim(excluded.title)) IN ('', 'new chat')
                         AND lower(trim(goals.title)) NOT IN ('', 'new chat')
                    THEN goals.title
                    ELSE excluded.title
                END,
                prompt = excluded.prompt,
                status = excluded.status,
                worktree_path = excluded.worktree_path,
                branch_name = excluded.branch_name,
                conductor_node_id = excluded.conductor_node_id,
                last_mode = CASE
                    WHEN excluded.updated_at >= goals.updated_at
                    THEN COALESCE(excluded.last_mode, goals.last_mode)
                    ELSE COALESCE(goals.last_mode, excluded.last_mode)
                END,
                last_model_id = CASE
                    WHEN excluded.updated_at >= goals.updated_at
                    THEN COALESCE(excluded.last_model_id, goals.last_model_id)
                    ELSE COALESCE(goals.last_model_id, excluded.last_model_id)
                END,
                last_thinking_level = CASE
                    WHEN excluded.updated_at >= goals.updated_at
                    THEN COALESCE(excluded.last_thinking_level, goals.last_thinking_level)
                    ELSE COALESCE(goals.last_thinking_level, excluded.last_thinking_level)
                END,
                last_target_node_id = CASE
                    WHEN excluded.updated_at >= goals.updated_at
                    THEN COALESCE(excluded.last_target_node_id, goals.last_target_node_id)
                    ELSE COALESCE(goals.last_target_node_id, excluded.last_target_node_id)
                END,
                updated_at = CASE
                    WHEN excluded.updated_at > goals.updated_at THEN excluded.updated_at
                    ELSE goals.updated_at
                END,
                last_read_at = excluded.last_read_at",
            params![
                g.id.to_string(),
                g.workspace_id.map(|u| u.to_string()),
                &g.title,
                &g.prompt,
                to_json_enum(g.status)?,
                &g.worktree_path,
                &g.branch_name,
                g.conductor_node_id.as_ref().map(|n| n.as_str()),
                g.created_at.to_rfc3339(),
                g.updated_at.to_rfc3339(),
                merged_last_read.map(|ts| ts.to_rfc3339()),
                &g.last_mode,
                &g.last_model_id,
                &g.last_thinking_level,
                &g.last_target_node_id,
            ],
        )?;

        for t in &bundle.tasks {
            tx.execute(
                "INSERT INTO tasks (
                    id, goal_id, parent_task_id, title, status,
                    depends_on_json, packet_json, assigned_node_id, retry_count, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT(id) DO UPDATE SET
                    status = excluded.status,
                    depends_on_json = excluded.depends_on_json,
                    packet_json = excluded.packet_json,
                    assigned_node_id = excluded.assigned_node_id,
                    retry_count = excluded.retry_count,
                    updated_at = excluded.updated_at",
                params![
                    t.id.to_string(),
                    t.goal_id.to_string(),
                    t.parent_task_id.map(|u| u.to_string()),
                    &t.title,
                    to_json_enum(t.status)?,
                    serde_json::to_string(&t.depends_on)?,
                    serde_json::to_string(&t.packet)?,
                    t.assigned_node_id.as_ref().map(|n| n.as_str()),
                    t.retry_count,
                    t.created_at.to_rfc3339(),
                    t.updated_at.to_rfc3339(),
                ],
            )?;
        }

        for l in &bundle.leases {
            tx.execute(
                "INSERT INTO leases (
                    id, task_id, worker_node_id, status, acquired_at, heartbeat_at, expires_at, released_reason
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(id) DO UPDATE SET
                    status = excluded.status,
                    heartbeat_at = excluded.heartbeat_at,
                    expires_at = excluded.expires_at,
                    released_reason = excluded.released_reason",
                params![
                    l.id.to_string(),
                    l.task_id.to_string(),
                    l.worker_node_id.as_str(),
                    to_json_enum(l.status)?,
                    l.acquired_at.to_rfc3339(),
                    l.heartbeat_at.to_rfc3339(),
                    l.expires_at.to_rfc3339(),
                    &l.released_reason,
                ],
            )?;
        }

        for r in &bundle.runs {
            tx.execute(
                "INSERT INTO runs (
                    id, task_id, lease_id, worker_node_id, model_id, status,
                    tokens_generated, tok_per_sec, partial_output, error_text, started_at, ended_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT(id) DO UPDATE SET
                    status = excluded.status,
                    tokens_generated = excluded.tokens_generated,
                    tok_per_sec = excluded.tok_per_sec,
                    partial_output = excluded.partial_output,
                    error_text = excluded.error_text,
                    ended_at = excluded.ended_at",
                params![
                    r.id.to_string(),
                    r.task_id.to_string(),
                    r.lease_id.to_string(),
                    r.worker_node_id.as_str(),
                    &r.model_id,
                    to_json_enum(r.status)?,
                    r.tokens_generated,
                    r.tok_per_sec,
                    &r.partial_output,
                    &r.error_text,
                    r.started_at.to_rfc3339(),
                    r.ended_at.map(|dt| dt.to_rfc3339()),
                ],
            )?;
        }

        for m in &bundle.messages {
            let attachments_json = serde_json::to_string(&m.attachments)?;
            tx.execute(
                "INSERT OR IGNORE INTO messages (
                    id, goal_id, task_id, sender_role, sender_node_id, content, created_at, attachments_json
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    m.id.to_string(),
                    m.goal_id.to_string(),
                    m.task_id.map(|u| u.to_string()),
                    to_json_enum(m.sender_role)?,
                    m.sender_node_id.as_ref().map(|n| n.as_str()),
                    &m.content,
                    m.created_at.to_rfc3339(),
                    attachments_json,
                ],
            )?;
        }

        for a in &bundle.artifacts {
            tx.execute(
                "INSERT INTO artifacts (
                    id, goal_id, task_id, kind, title, uri_or_path, sha256, content_preview, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(id) DO UPDATE SET
                    title = excluded.title,
                    uri_or_path = excluded.uri_or_path,
                    sha256 = excluded.sha256,
                    content_preview = excluded.content_preview",
                params![
                    a.id.to_string(),
                    a.goal_id.to_string(),
                    a.task_id.map(|u| u.to_string()),
                    to_json_enum(a.kind)?,
                    &a.title,
                    &a.uri_or_path,
                    &a.sha256,
                    &a.content_preview,
                    a.created_at.to_rfc3339(),
                ],
            )?;
        }

        for t in &bundle.tool_invocations {
            tx.execute(
                "INSERT OR IGNORE INTO tool_invocations (
                    id, goal_id, task_id, tool_name, arguments_json, output_preview,
                    success, duration_ms, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    t.id.to_string(),
                    t.goal_id.to_string(),
                    t.task_id.map(|u| u.to_string()),
                    &t.tool_name,
                    &t.arguments_json,
                    &t.output_preview,
                    if t.success { 1i64 } else { 0i64 },
                    t.duration_ms as i64,
                    t.created_at.to_rfc3339(),
                ],
            )?;
        }

        for q in &bundle.questions {
            let options_json = serde_json::to_string(&q.options)?;
            let selected_json = serde_json::to_string(&q.selected_options)?;
            let status_s = to_json_enum(q.status)?;
            tx.execute(
                "INSERT INTO goal_questions (
                    id, goal_id, batch_id, sort_order, question, multi_select,
                    options_json, status, selected_options_json, custom_answer,
                    created_at, answered_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT(id) DO UPDATE SET
                    status = CASE
                        WHEN excluded.status != 'pending' THEN excluded.status
                        ELSE goal_questions.status
                    END,
                    selected_options_json = CASE
                        WHEN excluded.status != 'pending' THEN excluded.selected_options_json
                        ELSE goal_questions.selected_options_json
                    END,
                    custom_answer = CASE
                        WHEN excluded.status != 'pending' THEN excluded.custom_answer
                        ELSE goal_questions.custom_answer
                    END,
                    answered_at = CASE
                        WHEN excluded.status != 'pending' THEN excluded.answered_at
                        ELSE goal_questions.answered_at
                    END",
                params![
                    q.id.to_string(),
                    q.goal_id.to_string(),
                    q.batch_id.to_string(),
                    q.sort_order,
                    &q.question,
                    if q.multi_select { 1i64 } else { 0i64 },
                    options_json,
                    status_s,
                    selected_json,
                    &q.custom_answer,
                    q.created_at.to_rfc3339(),
                    q.answered_at.map(|dt| dt.to_rfc3339()),
                ],
            )?;
        }

        for a in &bundle.permission_approvals {
            let args_json = serde_json::to_string(&a.arguments)?;
            let suggested_json = a
                .suggested_rule
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?;
            let status_s = to_json_enum(a.status)?;
            tx.execute(
                "INSERT INTO permission_approvals (
                    id, goal_id, call_id, tool_name, arguments_json, summary, reason,
                    suggested_rule_json, status, created_at, resolved_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT(id) DO UPDATE SET
                    status = CASE
                        WHEN permission_approvals.status = 'pending' AND excluded.status != 'pending'
                        THEN excluded.status
                        ELSE permission_approvals.status
                    END,
                    resolved_at = CASE
                        WHEN permission_approvals.status = 'pending' AND excluded.status != 'pending'
                        THEN COALESCE(excluded.resolved_at, permission_approvals.resolved_at)
                        ELSE permission_approvals.resolved_at
                    END",
                params![
                    a.id.to_string(),
                    a.goal_id.to_string(),
                    &a.call_id,
                    &a.tool_name,
                    args_json,
                    &a.summary,
                    &a.reason,
                    suggested_json,
                    status_s,
                    a.created_at.to_rfc3339(),
                    a.resolved_at.map(|dt| dt.to_rfc3339()),
                ],
            )?;
        }

        for cp in &bundle.checkpoints {
            let _ = super::checkpoints::upsert_change_checkpoint_in_tx(&tx, cp)?;
        }

        for sa in &bundle.subagents {
            super::subagents::upsert_subagent_run_conn(&tx, sa)?;
        }

        tx.commit()?;
        Ok(())
    }
}

pub(super) fn map_goal_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Goal> {
    let status_s: String = row.get(4)?;
    let conductor: Option<String> = row.get(7)?;
    let last_read_at = row.get::<_, Option<String>>(10)?.as_deref().map(parse_dt);
    let latest_assistant_at = row.get::<_, Option<String>>(11)?.as_deref().map(parse_dt);
    let is_unread = match (latest_assistant_at, last_read_at) {
        (Some(latest), Some(read_at)) => latest > read_at,
        (Some(_), None) => true,
        (None, _) => false,
    };
    Ok(Goal {
        id: parse_uuid(&row.get::<_, String>(0)?),
        workspace_id: row.get::<_, Option<String>>(1)?.as_deref().map(parse_uuid),
        title: row.get(2)?,
        prompt: row.get(3)?,
        status: from_json_enum(&status_s).unwrap_or(GoalStatus::Queued),
        worktree_path: row.get(5)?,
        branch_name: row.get(6)?,
        conductor_node_id: conductor.and_then(|s| NodeId::new(s).ok()),
        created_at: parse_dt(&row.get::<_, String>(8)?),
        updated_at: parse_dt(&row.get::<_, String>(9)?),
        last_read_at,
        is_unread,
        last_mode: row.get(12)?,
        last_model_id: row.get(13)?,
        last_thinking_level: row.get(14)?,
        last_target_node_id: row.get(15)?,
    })
}

fn map_goal_question_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<GoalQuestion> {
    let options_raw: String = row.get(6)?;
    let status_raw: String = row.get(7)?;
    let selected_raw: String = row.get(8)?;
    let answered_raw: Option<String> = row.get(11)?;
    Ok(GoalQuestion {
        id: parse_uuid(&row.get::<_, String>(0)?),
        goal_id: parse_uuid(&row.get::<_, String>(1)?),
        batch_id: parse_uuid(&row.get::<_, String>(2)?),
        sort_order: row.get(3)?,
        question: row.get(4)?,
        multi_select: row.get::<_, i64>(5)? != 0,
        options: serde_json::from_str::<Vec<QuestionOption>>(&options_raw).unwrap_or_default(),
        status: from_json_enum(&status_raw).unwrap_or(QuestionStatus::Pending),
        selected_options: serde_json::from_str::<Vec<String>>(&selected_raw).unwrap_or_default(),
        custom_answer: row.get(9)?,
        created_at: parse_dt(&row.get::<_, String>(10)?),
        answered_at: answered_raw.as_deref().map(parse_dt),
    })
}

impl SymphonyStore {
    /// Persists or updates the canonical non-system LLM transcript for `goal_id`.
    /// Silently ignores foreign-key failures if the goal was deleted concurrently.
    pub fn upsert_goal_transcript(&self, rec: &GoalTranscriptRecord) -> Result<()> {
        let conn = self.lock()?;
        let goal_exists: bool = conn
            .query_row(
                "SELECT 1 FROM goals WHERE id = ?1",
                params![rec.goal_id.to_string()],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !goal_exists {
            return Ok(());
        }
        conn.execute(
            "INSERT INTO goal_transcripts (
                goal_id, last_persisted_msg_count, last_persisted_msg_id,
                read_only, include_media, transcript_json, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(goal_id) DO UPDATE SET
                last_persisted_msg_count = excluded.last_persisted_msg_count,
                last_persisted_msg_id = excluded.last_persisted_msg_id,
                read_only = excluded.read_only,
                include_media = excluded.include_media,
                transcript_json = excluded.transcript_json,
                updated_at = excluded.updated_at",
            params![
                rec.goal_id.to_string(),
                rec.last_persisted_msg_count as i64,
                rec.last_persisted_msg_id.map(|id| id.to_string()),
                if rec.read_only { 1i64 } else { 0i64 },
                if rec.include_media { 1i64 } else { 0i64 },
                &rec.transcript_json,
                rec.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    /// Loads the persisted canonical LLM transcript for `goal_id`, if present.
    pub fn get_goal_transcript(&self, goal_id: Uuid) -> Result<Option<GoalTranscriptRecord>> {
        let conn = self.lock()?;
        let row = conn
            .query_row(
                "SELECT goal_id, last_persisted_msg_count, last_persisted_msg_id,
                        read_only, include_media, transcript_json, updated_at
                 FROM goal_transcripts
                 WHERE goal_id = ?1",
                params![goal_id.to_string()],
                |row| {
                    let count_i64: i64 = row.get(1)?;
                    let last_id_raw: Option<String> = row.get(2)?;
                    Ok(GoalTranscriptRecord {
                        goal_id: parse_uuid(&row.get::<_, String>(0)?),
                        last_persisted_msg_count: count_i64.max(0) as usize,
                        last_persisted_msg_id: last_id_raw.as_deref().map(parse_uuid),
                        read_only: row.get::<_, i64>(3)? != 0,
                        include_media: row.get::<_, i64>(4)? != 0,
                        transcript_json: row.get(5)?,
                        updated_at: parse_dt(&row.get::<_, String>(6)?),
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    /// Removes the persisted canonical LLM transcript for `goal_id`.
    pub fn delete_goal_transcript(&self, goal_id: Uuid) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "DELETE FROM goal_transcripts WHERE goal_id = ?1",
            params![goal_id.to_string()],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goal_questions_crud_and_bundle_sync_roundtrip() {
        let store = SymphonyStore::open_in_memory().unwrap();
        let goal = store
            .create_goal(None, "Clarify feature", "build it", None)
            .unwrap();

        let created = store
            .insert_goal_questions(
                goal.id,
                &[
                    GoalQuestionInput {
                        question: "Target platforms?".into(),
                        multi_select: true,
                        options: vec![
                            QuestionOption {
                                label: "macOS".into(),
                                description: Some("Apple Silicon".into()),
                            },
                            QuestionOption {
                                label: "Linux".into(),
                                description: None,
                            },
                        ],
                    },
                    GoalQuestionInput {
                        question: "Any naming preference?".into(),
                        multi_select: false,
                        options: vec![],
                    },
                ],
            )
            .unwrap();
        assert_eq!(created.len(), 2);
        assert_eq!(
            store.list_pending_question_goal_ids().unwrap(),
            vec![goal.id]
        );

        let bundle = store.get_goal_bundle(goal.id).unwrap().unwrap();
        assert_eq!(bundle.questions.len(), 2);
        assert_eq!(bundle.questions[0].status, QuestionStatus::Pending);

        // Sync pending questions into a peer store.
        let peer_store = SymphonyStore::open_in_memory().unwrap();
        peer_store.sync_goal_bundle(&bundle).unwrap();
        assert_eq!(
            peer_store.list_pending_question_goal_ids().unwrap(),
            vec![goal.id]
        );

        // Answer questions on primary and verify sync updates peer state.
        let answered = store
            .answer_goal_questions(
                goal.id,
                &[
                    GoalQuestionAnswerInput {
                        question_id: created[0].id,
                        selected_options: vec!["macOS".into(), "Linux".into()],
                        custom_answer: None,
                    },
                    GoalQuestionAnswerInput {
                        question_id: created[1].id,
                        selected_options: vec![],
                        custom_answer: Some("Symphony Queue".into()),
                    },
                ],
            )
            .unwrap();
        assert!(answered
            .iter()
            .all(|q| q.status == QuestionStatus::Answered));
        assert!(store.list_pending_question_goal_ids().unwrap().is_empty());

        let answered_bundle = store.get_goal_bundle(goal.id).unwrap().unwrap();
        peer_store.sync_goal_bundle(&answered_bundle).unwrap();
        let peer_questions = peer_store.list_questions_for_goal(goal.id).unwrap();
        assert_eq!(peer_questions[0].selected_options, vec!["macOS", "Linux"]);
        assert_eq!(
            peer_questions[1].custom_answer.as_deref(),
            Some("Symphony Queue")
        );
        assert!(peer_store
            .list_pending_question_goal_ids()
            .unwrap()
            .is_empty());

        // Dismiss a new pending batch.
        store
            .insert_goal_questions(
                goal.id,
                &[GoalQuestionInput {
                    question: "Optional follow-up?".into(),
                    multi_select: false,
                    options: vec![],
                }],
            )
            .unwrap();
        assert_eq!(store.dismiss_goal_questions(goal.id).unwrap(), 1);
        assert!(store.list_pending_question_goal_ids().unwrap().is_empty());
    }

    #[test]
    fn goal_bundle_syncs_permission_approvals_monotonically_and_bumps_updated_at() {
        use crate::permissions::{
            PermissionApprovalInput, PermissionApprovalStatus, PermissionMatcher,
        };

        let store_a = SymphonyStore::open_in_memory().unwrap();
        let store_b = SymphonyStore::open_in_memory().unwrap();

        let goal = store_a
            .create_goal(None, "Approve edit", "edit file", None)
            .unwrap();
        let initial_updated = goal.updated_at;

        std::thread::sleep(std::time::Duration::from_millis(5));
        let approval = store_a
            .insert_permission_approval(
                goal.id,
                &PermissionApprovalInput {
                    call_id: "call_1".into(),
                    tool_name: "web".into(),
                    arguments: serde_json::json!({ "action": "fetch", "url": "https://docs.rs" }),
                    summary: "web fetch: https://docs.rs".into(),
                    reason: "Web fetch requires approval".into(),
                    suggested_rule: Some(PermissionMatcher::Web {
                        actions: vec![crate::permissions::WebAction::Fetch],
                        domain_glob: Some("docs.rs".into()),
                    }),
                    subagent_id: None,
                    subagent_role: None,
                },
            )
            .unwrap();

        let after_insert = store_a.get_goal(goal.id).unwrap().unwrap().updated_at;
        assert!(after_insert > initial_updated);

        // Sync pending approval to peer B.
        let pending_bundle = store_a.get_goal_bundle(goal.id).unwrap().unwrap();
        assert_eq!(pending_bundle.permission_approvals.len(), 1);
        store_b.sync_goal_bundle(&pending_bundle).unwrap();
        assert_eq!(
            store_b.list_pending_approval_goal_ids().unwrap(),
            vec![goal.id]
        );

        // Resolve on A, sync to B, and verify a stale pending bundle never regresses B.
        std::thread::sleep(std::time::Duration::from_millis(5));
        store_a
            .resolve_permission_approval(approval.id, PermissionApprovalStatus::ApprovedOnce)
            .unwrap();
        let after_resolve = store_a.get_goal(goal.id).unwrap().unwrap().updated_at;
        assert!(after_resolve > after_insert);

        let resolved_bundle = store_a.get_goal_bundle(goal.id).unwrap().unwrap();
        store_b.sync_goal_bundle(&resolved_bundle).unwrap();
        assert!(store_b.list_pending_approval_goal_ids().unwrap().is_empty());
        assert_eq!(
            store_b
                .get_permission_approval(approval.id)
                .unwrap()
                .unwrap()
                .status,
            PermissionApprovalStatus::ApprovedOnce
        );

        // Re-applying stale pending bundle must not revert resolved status back to pending.
        store_b.sync_goal_bundle(&pending_bundle).unwrap();
        assert_eq!(
            store_b
                .get_permission_approval(approval.id)
                .unwrap()
                .unwrap()
                .status,
            PermissionApprovalStatus::ApprovedOnce
        );

        // Dismissing questions also bumps goals.updated_at for offline reconciliation.
        std::thread::sleep(std::time::Duration::from_millis(5));
        store_a
            .insert_goal_questions(
                goal.id,
                &[GoalQuestionInput {
                    question: "Proceed?".into(),
                    multi_select: false,
                    options: vec![],
                }],
            )
            .unwrap();
        let after_q = store_a.get_goal(goal.id).unwrap().unwrap().updated_at;
        assert!(after_q > after_resolve);

        std::thread::sleep(std::time::Duration::from_millis(5));
        assert_eq!(store_a.dismiss_goal_questions(goal.id).unwrap(), 1);
        let after_dismiss = store_a.get_goal(goal.id).unwrap().unwrap().updated_at;
        assert!(after_dismiss > after_q);
    }

    #[test]
    fn goal_transcript_upsert_get_delete_and_cascade() {
        let store = SymphonyStore::open_in_memory().unwrap();
        let goal = store
            .create_goal(None, "Transcript test", "hello", None)
            .unwrap();
        let last_msg_id = Uuid::now_v7();
        let rec = GoalTranscriptRecord {
            goal_id: goal.id,
            last_persisted_msg_count: 3,
            last_persisted_msg_id: Some(last_msg_id),
            read_only: false,
            include_media: true,
            transcript_json: r#"[{"role":"user","content":"hi"},{"role":"assistant","reasoning_content":"thinking"}]"#.into(),
            updated_at: Utc::now(),
        };

        store.upsert_goal_transcript(&rec).unwrap();
        let loaded = store.get_goal_transcript(goal.id).unwrap().unwrap();
        assert_eq!(loaded.goal_id, goal.id);
        assert_eq!(loaded.last_persisted_msg_count, 3);
        assert_eq!(loaded.last_persisted_msg_id, Some(last_msg_id));
        assert!(!loaded.read_only);
        assert!(loaded.include_media);
        assert_eq!(loaded.transcript_json, rec.transcript_json);

        // Upsert updates existing row in place.
        let mut updated = rec.clone();
        updated.last_persisted_msg_count = 4;
        store.upsert_goal_transcript(&updated).unwrap();
        assert_eq!(
            store
                .get_goal_transcript(goal.id)
                .unwrap()
                .unwrap()
                .last_persisted_msg_count,
            4
        );

        // Deleting the goal cascades to goal_transcripts.
        store.delete_goal(goal.id).unwrap();
        assert!(store.get_goal_transcript(goal.id).unwrap().is_none());

        // Upserting for a non-existent goal is a safe no-op.
        store.upsert_goal_transcript(&updated).unwrap();
        assert!(store.get_goal_transcript(goal.id).unwrap().is_none());
    }

    #[test]
    fn goal_read_state_tracking_mark_read_and_monotonic_merge() {
        let store_a = SymphonyStore::open_in_memory().unwrap();
        let store_b = SymphonyStore::open_in_memory().unwrap();

        let goal = store_a
            .create_goal(None, "Read state test", "hello", None)
            .unwrap();
        assert!(!goal.is_unread, "newly created goal should start read");
        assert!(goal.last_read_at.is_some());

        // User messages alone do not make a goal unread.
        std::thread::sleep(std::time::Duration::from_millis(5));
        store_a
            .append_message(goal.id, None, MessageRole::User, None, "Hi there")
            .unwrap();
        assert!(!store_a.get_goal(goal.id).unwrap().unwrap().is_unread);

        // Assistant message marks the goal unread.
        std::thread::sleep(std::time::Duration::from_millis(5));
        store_a
            .append_message(goal.id, None, MessageRole::Conductor, None, "Hello back!")
            .unwrap();
        let unread_goal = store_a.get_goal(goal.id).unwrap().unwrap();
        assert!(unread_goal.is_unread);
        let updated_before_read = unread_goal.updated_at;

        // Replicate bundle to store_b: store_b also sees it unread.
        let bundle = store_a.get_goal_bundle(goal.id).unwrap().unwrap();
        store_b.sync_goal_bundle(&bundle).unwrap();
        assert!(store_b.get_goal(goal.id).unwrap().unwrap().is_unread);

        // Marking read on store_b clears unread without modifying updated_at.
        std::thread::sleep(std::time::Duration::from_millis(5));
        let read_ts = store_b.mark_goal_read(goal.id).unwrap().unwrap();
        let read_goal_b = store_b.get_goal(goal.id).unwrap().unwrap();
        assert!(!read_goal_b.is_unread);
        assert_eq!(read_goal_b.updated_at, updated_before_read);
        assert_eq!(read_goal_b.last_read_at, Some(read_ts));

        // Merging newer read_ts into store_a advances store_a and clears unread.
        assert!(store_a.merge_goal_read_state(goal.id, read_ts).unwrap());
        assert!(!store_a.get_goal(goal.id).unwrap().unwrap().is_unread);

        // Merging an older timestamp is a no-op and never un-reads the goal.
        let older_ts = read_ts - chrono::Duration::seconds(60);
        assert!(!store_a.merge_goal_read_state(goal.id, older_ts).unwrap());
        assert!(!store_a.get_goal(goal.id).unwrap().unwrap().is_unread);

        // Re-syncing an older bundle from before read_ts also preserves monotonic last_read_at.
        store_b.sync_goal_bundle(&bundle).unwrap();
        assert!(!store_b.get_goal(goal.id).unwrap().unwrap().is_unread);

        // mark_all_goals_read clears multiple unread goals in one call.
        let goal2 = store_a
            .create_goal(None, "Second chat", "yo", None)
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        store_a
            .append_message(goal.id, None, MessageRole::Conductor, None, "Follow-up 1")
            .unwrap();
        store_a
            .append_message(goal2.id, None, MessageRole::Worker, None, "Follow-up 2")
            .unwrap();
        assert!(store_a.get_goal(goal.id).unwrap().unwrap().is_unread);
        assert!(store_a.get_goal(goal2.id).unwrap().unwrap().is_unread);

        let cleared = store_a.mark_all_goals_read().unwrap();
        assert_eq!(cleared.len(), 2);
        assert!(!store_a.get_goal(goal.id).unwrap().unwrap().is_unread);
        assert!(!store_a.get_goal(goal2.id).unwrap().unwrap().is_unread);
    }

    #[test]
    fn goal_preferences_persist_and_sync_across_peers() {
        let store_a = SymphonyStore::open_in_memory().unwrap();
        let store_b = SymphonyStore::open_in_memory().unwrap();

        let goal = store_a
            .create_goal(None, "Pref sync test", "hello", None)
            .unwrap();
        assert_eq!(goal.last_mode, None);
        assert_eq!(goal.last_model_id, None);
        assert_eq!(goal.last_thinking_level, None);
        assert_eq!(goal.last_target_node_id, None);

        store_a
            .update_goal_preferences(
                goal.id,
                Some("plan"),
                Some("qwen3-coder-30b"),
                Some("medium"),
                Some("node-mac-studio"),
            )
            .unwrap();
        let updated_a = store_a.get_goal(goal.id).unwrap().unwrap();
        assert_eq!(updated_a.last_mode.as_deref(), Some("plan"));
        assert_eq!(updated_a.last_model_id.as_deref(), Some("qwen3-coder-30b"));
        assert_eq!(updated_a.last_thinking_level.as_deref(), Some("medium"));
        assert_eq!(
            updated_a.last_target_node_id.as_deref(),
            Some("node-mac-studio")
        );

        // Sync to peer B.
        let bundle_1 = store_a.get_goal_bundle(goal.id).unwrap().unwrap();
        store_b.sync_goal_bundle(&bundle_1).unwrap();
        let synced_b = store_b.get_goal(goal.id).unwrap().unwrap();
        assert_eq!(synced_b.last_mode.as_deref(), Some("plan"));
        assert_eq!(synced_b.last_model_id.as_deref(), Some("qwen3-coder-30b"));
        assert_eq!(synced_b.last_thinking_level.as_deref(), Some("medium"));
        assert_eq!(
            synced_b.last_target_node_id.as_deref(),
            Some("node-mac-studio")
        );

        // Newer turn on peer B switches back to "agent" and "auto" target.
        std::thread::sleep(std::time::Duration::from_millis(5));
        store_b
            .update_goal_preferences(goal.id, Some("agent"), None, Some("off"), Some("auto"))
            .unwrap();
        let bundle_2 = store_b.get_goal_bundle(goal.id).unwrap().unwrap();
        store_a.sync_goal_bundle(&bundle_2).unwrap();
        let updated_a2 = store_a.get_goal(goal.id).unwrap().unwrap();
        assert_eq!(updated_a2.last_mode.as_deref(), Some("agent"));
        assert_eq!(updated_a2.last_model_id.as_deref(), Some("qwen3-coder-30b"));
        assert_eq!(updated_a2.last_thinking_level.as_deref(), Some("off"));
        assert_eq!(updated_a2.last_target_node_id.as_deref(), Some("auto"));

        // Older bundle arriving late does not clobber newer preferences.
        store_a.sync_goal_bundle(&bundle_1).unwrap();
        let after_stale = store_a.get_goal(goal.id).unwrap().unwrap();
        assert_eq!(after_stale.last_mode.as_deref(), Some("agent"));
        assert_eq!(after_stale.last_thinking_level.as_deref(), Some("off"));
        assert_eq!(after_stale.last_target_node_id.as_deref(), Some("auto"));
    }
}
