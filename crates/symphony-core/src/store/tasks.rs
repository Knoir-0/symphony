use chrono::{DateTime, Duration, Utc};
use rusqlite::{params, OptionalExtension};
use uuid::Uuid;

use crate::domain::{
    AgentRole, LeaseStatus, NodeId, RunStatus, TaskLease, TaskNode, TaskPacket, TaskRun,
    TaskStatus, YieldReason,
};
use crate::error::{Result, SymphonyError};

use super::{append_event_tx, from_json_enum, parse_dt, parse_uuid, to_json_enum, SymphonyStore};

impl SymphonyStore {
    pub fn create_task(
        &self,
        goal_id: Uuid,
        parent_task_id: Option<Uuid>,
        role: AgentRole,
        title: impl Into<String>,
        depends_on: Vec<Uuid>,
        packet: TaskPacket,
    ) -> Result<TaskNode> {
        let now = Utc::now();
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;

        let all_deps_completed = if depends_on.is_empty() {
            true
        } else {
            let mut all_ok = true;
            for dep_id in &depends_on {
                let dep_status: Option<String> = tx
                    .query_row(
                        "SELECT status FROM tasks WHERE id = ?1",
                        params![dep_id.to_string()],
                        |r| r.get(0),
                    )
                    .optional()?;
                if dep_status.as_deref() != Some("completed") {
                    all_ok = false;
                    break;
                }
            }
            all_ok
        };

        let initial_status = if all_deps_completed {
            TaskStatus::Ready
        } else {
            TaskStatus::Pending
        };
        let task = TaskNode {
            id: Uuid::now_v7(),
            goal_id,
            parent_task_id,
            role,
            title: title.into(),
            status: initial_status,
            depends_on,
            packet,
            assigned_node_id: None,
            retry_count: 0,
            created_at: now,
            updated_at: now,
        };
        tx.execute(
            "INSERT INTO tasks (
                id, goal_id, parent_task_id, role, title, status,
                depends_on_json, packet_json, assigned_node_id, retry_count, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                task.id.to_string(),
                task.goal_id.to_string(),
                task.parent_task_id.map(|u| u.to_string()),
                to_json_enum(task.role)?,
                &task.title,
                to_json_enum(task.status)?,
                serde_json::to_string(&task.depends_on)?,
                serde_json::to_string(&task.packet)?,
                task.assigned_node_id.as_ref().map(|n| n.as_str()),
                task.retry_count,
                task.created_at.to_rfc3339(),
                task.updated_at.to_rfc3339(),
            ],
        )?;
        append_event_tx(
            &tx,
            "task.created",
            &task.id.to_string(),
            &serde_json::to_value(&task)?,
        )?;
        tx.commit()?;
        Ok(task)
    }

    pub fn list_tasks_for_goal(&self, goal_id: Uuid) -> Result<Vec<TaskNode>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT id, goal_id, parent_task_id, role, title, status,
                    depends_on_json, packet_json, assigned_node_id, retry_count, created_at, updated_at
             FROM tasks WHERE goal_id = ?1 ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map(params![goal_id.to_string()], |row| {
            let role_s: String = row.get(3)?;
            let status_s: String = row.get(5)?;
            let deps_s: String = row.get(6)?;
            let packet_s: String = row.get(7)?;
            let assigned: Option<String> = row.get(8)?;
            Ok(TaskNode {
                id: parse_uuid(&row.get::<_, String>(0)?),
                goal_id: parse_uuid(&row.get::<_, String>(1)?),
                parent_task_id: row.get::<_, Option<String>>(2)?.as_deref().map(parse_uuid),
                role: from_json_enum(&role_s).unwrap_or(AgentRole::Coder),
                title: row.get(4)?,
                status: from_json_enum(&status_s).unwrap_or(TaskStatus::Pending),
                depends_on: serde_json::from_str(&deps_s).unwrap_or_default(),
                packet: serde_json::from_str(&packet_s).unwrap_or_default(),
                assigned_node_id: assigned.and_then(|s| NodeId::new(s).ok()),
                retry_count: row.get(9)?,
                created_at: parse_dt(&row.get::<_, String>(10)?),
                updated_at: parse_dt(&row.get::<_, String>(11)?),
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    /// Atomically leases a `Ready` or `YieldedRequeued` task to `worker_node_id`.
    pub fn acquire_task_lease(
        &self,
        task_id: Uuid,
        worker_node_id: &NodeId,
        ttl_secs: i64,
    ) -> Result<TaskLease> {
        let now = Utc::now();
        let lease = TaskLease {
            id: Uuid::now_v7(),
            task_id,
            worker_node_id: worker_node_id.clone(),
            status: LeaseStatus::Active,
            acquired_at: now,
            heartbeat_at: now,
            expires_at: now + Duration::seconds(ttl_secs),
            released_reason: None,
        };

        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        let updated = tx.execute(
            "UPDATE tasks
             SET status = ?1, assigned_node_id = ?2, updated_at = ?3
             WHERE id = ?4 AND status IN ('ready', 'yielded_requeued')",
            params![
                to_json_enum(TaskStatus::Leased)?,
                worker_node_id.as_str(),
                now.to_rfc3339(),
                task_id.to_string(),
            ],
        )?;
        if updated == 0 {
            return Err(SymphonyError::Validation(format!(
                "task {task_id} is not available for leasing"
            )));
        }

        tx.execute(
            "INSERT INTO leases (
                id, task_id, worker_node_id, status, acquired_at, heartbeat_at, expires_at, released_reason
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL)",
            params![
                lease.id.to_string(),
                lease.task_id.to_string(),
                lease.worker_node_id.as_str(),
                to_json_enum(lease.status)?,
                lease.acquired_at.to_rfc3339(),
                lease.heartbeat_at.to_rfc3339(),
                lease.expires_at.to_rfc3339(),
            ],
        )?;
        append_event_tx(
            &tx,
            "task.leased",
            &task_id.to_string(),
            &serde_json::to_value(&lease)?,
        )?;
        tx.commit()?;
        Ok(lease)
    }

    /// Atomically releases an active lease on worker fast-yield (`<500ms` preemption)
    /// and re-queues the subtask for immediate dispatch to another idle node.
    pub fn yield_task_lease(&self, lease_id: Uuid, reason: YieldReason) -> Result<()> {
        let now = Utc::now();
        let reason_str = to_json_enum(reason)?;

        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        let task_id_str: String = tx
            .query_row(
                "SELECT task_id FROM leases WHERE id = ?1 AND status = 'active'",
                params![lease_id.to_string()],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| SymphonyError::NotFound(format!("active lease {lease_id} not found")))?;

        tx.execute(
            "UPDATE leases SET status = ?1, heartbeat_at = ?2, released_reason = ?3 WHERE id = ?4",
            params![
                to_json_enum(LeaseStatus::Yielded)?,
                now.to_rfc3339(),
                &reason_str,
                lease_id.to_string(),
            ],
        )?;

        tx.execute(
            "UPDATE tasks
             SET status = ?1, assigned_node_id = NULL, retry_count = retry_count + 1, updated_at = ?2
             WHERE id = ?3",
            params![
                to_json_enum(TaskStatus::YieldedRequeued)?,
                now.to_rfc3339(),
                &task_id_str,
            ],
        )?;

        append_event_tx(
            &tx,
            "task.yielded",
            &task_id_str,
            &serde_json::json!({
                "lease_id": lease_id,
                "task_id": task_id_str,
                "reason": reason,
            }),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn record_run_start(
        &self,
        task_id: Uuid,
        lease_id: Uuid,
        worker_node_id: &NodeId,
        model_id: impl Into<String>,
    ) -> Result<TaskRun> {
        let run = TaskRun {
            id: Uuid::now_v7(),
            task_id,
            lease_id,
            worker_node_id: worker_node_id.clone(),
            model_id: model_id.into(),
            status: RunStatus::Running,
            tokens_generated: 0,
            tok_per_sec: None,
            partial_output: None,
            error_text: None,
            started_at: Utc::now(),
            ended_at: None,
        };
        let guard = self.lock()?;
        guard.execute(
            "INSERT INTO runs (
                id, task_id, lease_id, worker_node_id, model_id, status,
                tokens_generated, tok_per_sec, partial_output, error_text, started_at, ended_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, NULL, NULL, NULL, ?7, NULL)",
            params![
                run.id.to_string(),
                run.task_id.to_string(),
                run.lease_id.to_string(),
                run.worker_node_id.as_str(),
                &run.model_id,
                to_json_enum(run.status)?,
                run.started_at.to_rfc3339(),
            ],
        )?;
        Ok(run)
    }

    pub fn get_task(&self, task_id: Uuid) -> Result<Option<TaskNode>> {
        let guard = self.lock()?;
        let row = guard
            .query_row(
                "SELECT id, goal_id, parent_task_id, role, title, status,
                        depends_on_json, packet_json, assigned_node_id, retry_count, created_at, updated_at
                 FROM tasks WHERE id = ?1",
                params![task_id.to_string()],
                map_task_row,
            )
            .optional()?;
        Ok(row)
    }

    pub fn update_task_packet(&self, task_id: Uuid, packet: &TaskPacket) -> Result<()> {
        let now = Utc::now();
        let guard = self.lock()?;
        guard.execute(
            "UPDATE tasks SET packet_json = ?1, updated_at = ?2 WHERE id = ?3",
            params![
                serde_json::to_string(packet)?,
                now.to_rfc3339(),
                task_id.to_string(),
            ],
        )?;
        Ok(())
    }

    /// Marks an active lease + run as completed, updates the task to `Completed`, and atomically
    /// promotes any downstream `Pending` tasks in the same goal whose `depends_on` are all `Completed`
    /// into `Ready` status!
    pub fn complete_task_lease(
        &self,
        lease_id: Uuid,
        run_id: Uuid,
        tokens_generated: u32,
        tok_per_sec: f32,
        output: &str,
    ) -> Result<Vec<TaskNode>> {
        let now = Utc::now();
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;

        let (task_id_str, goal_id_str): (String, String) = tx
            .query_row(
                "SELECT t.id, t.goal_id
                 FROM leases l
                 JOIN tasks t ON t.id = l.task_id
                 WHERE l.id = ?1",
                params![lease_id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| SymphonyError::NotFound(format!("lease {lease_id} not found")))?;

        tx.execute(
            "UPDATE leases SET status = ?1, heartbeat_at = ?2 WHERE id = ?3",
            params![
                to_json_enum(LeaseStatus::Completed)?,
                now.to_rfc3339(),
                lease_id.to_string(),
            ],
        )?;

        tx.execute(
            "UPDATE runs
             SET status = ?1, tokens_generated = ?2, tok_per_sec = ?3,
                 partial_output = ?4, ended_at = ?5
             WHERE id = ?6",
            params![
                to_json_enum(RunStatus::Succeeded)?,
                tokens_generated,
                tok_per_sec,
                output,
                now.to_rfc3339(),
                run_id.to_string(),
            ],
        )?;

        tx.execute(
            "UPDATE tasks SET status = ?1, updated_at = ?2 WHERE id = ?3",
            params![
                to_json_enum(TaskStatus::Completed)?,
                now.to_rfc3339(),
                &task_id_str,
            ],
        )?;

        // Promote any `pending` tasks in this goal whose `depends_on` tasks are all `completed`.
        let all_tasks: Vec<TaskNode> = {
            let mut stmt = tx.prepare(
                "SELECT id, goal_id, parent_task_id, role, title, status,
                        depends_on_json, packet_json, assigned_node_id, retry_count, created_at, updated_at
                 FROM tasks WHERE goal_id = ?1 ORDER BY created_at ASC",
            )?;
            let rows = stmt.query_map(params![&goal_id_str], map_task_row)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };

        let completed_ids: std::collections::HashSet<Uuid> = all_tasks
            .iter()
            .filter(|t| t.status == TaskStatus::Completed)
            .map(|t| t.id)
            .collect();

        let mut unlocked = Vec::new();
        for mut candidate in all_tasks {
            if candidate.status == TaskStatus::Pending
                && candidate
                    .depends_on
                    .iter()
                    .all(|dep| completed_ids.contains(dep))
            {
                tx.execute(
                    "UPDATE tasks SET status = ?1, updated_at = ?2 WHERE id = ?3",
                    params![
                        to_json_enum(TaskStatus::Ready)?,
                        now.to_rfc3339(),
                        candidate.id.to_string(),
                    ],
                )?;
                candidate.status = TaskStatus::Ready;
                candidate.updated_at = now;
                unlocked.push(candidate);
            }
        }

        append_event_tx(
            &tx,
            "task.completed",
            &task_id_str,
            &serde_json::json!({
                "task_id": task_id_str,
                "lease_id": lease_id,
                "run_id": run_id,
                "tokens_generated": tokens_generated,
                "tok_per_sec": tok_per_sec,
                "unlocked_task_ids": unlocked.iter().map(|t| t.id).collect::<Vec<_>>(),
            }),
        )?;

        tx.commit()?;
        Ok(unlocked)
    }

    /// Completes an intermediate ReAct turn's lease & run while keeping the `TaskNode` in
    /// `TaskStatus::Ready` so subsequent tool-loop turns on the same task can acquire a fresh lease.
    pub fn complete_turn_lease_keep_ready(
        &self,
        lease_id: Uuid,
        run_id: Uuid,
        tokens_generated: u32,
        tok_per_sec: f32,
        output: &str,
    ) -> Result<()> {
        let now = Utc::now();
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;

        let task_id_str: String = tx
            .query_row(
                "SELECT task_id FROM leases WHERE id = ?1",
                params![lease_id.to_string()],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| SymphonyError::NotFound(format!("lease {lease_id} not found")))?;

        tx.execute(
            "UPDATE leases SET status = ?1, heartbeat_at = ?2 WHERE id = ?3",
            params![
                to_json_enum(LeaseStatus::Completed)?,
                now.to_rfc3339(),
                lease_id.to_string(),
            ],
        )?;

        tx.execute(
            "UPDATE runs
             SET status = ?1, tokens_generated = ?2, tok_per_sec = ?3,
                 partial_output = ?4, ended_at = ?5
             WHERE id = ?6",
            params![
                to_json_enum(RunStatus::Succeeded)?,
                tokens_generated,
                tok_per_sec,
                output,
                now.to_rfc3339(),
                run_id.to_string(),
            ],
        )?;

        tx.execute(
            "UPDATE tasks SET status = ?1, updated_at = ?2 WHERE id = ?3",
            params![
                to_json_enum(TaskStatus::Ready)?,
                now.to_rfc3339(),
                &task_id_str,
            ],
        )?;

        tx.commit()?;
        Ok(())
    }

    pub fn record_run_yield(
        &self,
        run_id: Uuid,
        tokens_generated: u32,
        partial_output: Option<&str>,
        reason: YieldReason,
    ) -> Result<()> {
        let now = Utc::now();
        let guard = self.lock()?;
        guard.execute(
            "UPDATE runs
             SET status = ?1, tokens_generated = ?2, partial_output = ?3,
                 error_text = ?4, ended_at = ?5
             WHERE id = ?6",
            params![
                to_json_enum(RunStatus::AbortedOnYield)?,
                tokens_generated,
                partial_output,
                format!("yielded ({reason:?})"),
                now.to_rfc3339(),
                run_id.to_string(),
            ],
        )?;
        Ok(())
    }

    pub fn fail_task_lease(
        &self,
        lease_id: Uuid,
        run_id: Option<Uuid>,
        error_text: &str,
        requeue: bool,
    ) -> Result<()> {
        let now = Utc::now();
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;

        let task_id_str: String = tx
            .query_row(
                "SELECT task_id FROM leases WHERE id = ?1",
                params![lease_id.to_string()],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| SymphonyError::NotFound(format!("lease {lease_id} not found")))?;

        tx.execute(
            "UPDATE leases SET status = ?1, heartbeat_at = ?2, released_reason = ?3 WHERE id = ?4",
            params![
                to_json_enum(LeaseStatus::Expired)?,
                now.to_rfc3339(),
                error_text,
                lease_id.to_string(),
            ],
        )?;

        if let Some(rid) = run_id {
            tx.execute(
                "UPDATE runs SET status = ?1, error_text = ?2, ended_at = ?3 WHERE id = ?4",
                params![
                    to_json_enum(RunStatus::Failed)?,
                    error_text,
                    now.to_rfc3339(),
                    rid.to_string(),
                ],
            )?;
        }

        let next_status = if requeue {
            TaskStatus::YieldedRequeued
        } else {
            TaskStatus::Failed
        };
        tx.execute(
            "UPDATE tasks
             SET status = ?1, assigned_node_id = NULL, retry_count = retry_count + 1, updated_at = ?2
             WHERE id = ?3",
            params![
                to_json_enum(next_status)?,
                now.to_rfc3339(),
                &task_id_str,
            ],
        )?;

        append_event_tx(
            &tx,
            if requeue {
                "task.requeued_on_error"
            } else {
                "task.failed"
            },
            &task_id_str,
            &serde_json::json!({
                "task_id": task_id_str,
                "lease_id": lease_id,
                "error": error_text,
                "requeue": requeue,
            }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Sweeps expired `Active` leases and re-queues stuck `Leased` tasks so Conductor failover recovers cleanly.
    pub fn reclaim_expired_leases(&self, now: DateTime<Utc>) -> Result<usize> {
        let now_str = now.to_rfc3339();
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;

        let expired: Vec<(String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT id, task_id FROM leases WHERE status = 'active' AND expires_at <= ?1",
            )?;
            let rows = stmt.query_map(params![&now_str], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };

        for (lease_id, task_id) in &expired {
            tx.execute(
                "UPDATE leases SET status = ?1, released_reason = 'lease_expired' WHERE id = ?2",
                params![to_json_enum(LeaseStatus::Expired)?, lease_id],
            )?;
            tx.execute(
                "UPDATE tasks
                 SET status = ?1, assigned_node_id = NULL, retry_count = retry_count + 1, updated_at = ?2
                 WHERE id = ?3 AND status = 'leased'",
                params![to_json_enum(TaskStatus::YieldedRequeued)?, &now_str, task_id],
            )?;
        }

        tx.commit()?;
        Ok(expired.len())
    }

    pub fn list_leases_for_goal(&self, goal_id: Uuid) -> Result<Vec<TaskLease>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT l.id, l.task_id, l.worker_node_id, l.status,
                    l.acquired_at, l.heartbeat_at, l.expires_at, l.released_reason
             FROM leases l
             JOIN tasks t ON t.id = l.task_id
             WHERE t.goal_id = ?1
             ORDER BY l.acquired_at ASC",
        )?;
        let rows = stmt.query_map(params![goal_id.to_string()], |row| {
            let worker_s: String = row.get(2)?;
            let status_s: String = row.get(3)?;
            Ok(TaskLease {
                id: parse_uuid(&row.get::<_, String>(0)?),
                task_id: parse_uuid(&row.get::<_, String>(1)?),
                worker_node_id: NodeId::new(worker_s)
                    .unwrap_or_else(|_| NodeId::generate("worker")),
                status: from_json_enum(&status_s).unwrap_or(LeaseStatus::Active),
                acquired_at: parse_dt(&row.get::<_, String>(4)?),
                heartbeat_at: parse_dt(&row.get::<_, String>(5)?),
                expires_at: parse_dt(&row.get::<_, String>(6)?),
                released_reason: row.get(7)?,
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn list_runs_for_goal(&self, goal_id: Uuid) -> Result<Vec<TaskRun>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT r.id, r.task_id, r.lease_id, r.worker_node_id, r.model_id, r.status,
                    r.tokens_generated, r.tok_per_sec, r.partial_output, r.error_text,
                    r.started_at, r.ended_at
             FROM runs r
             JOIN tasks t ON t.id = r.task_id
             WHERE t.goal_id = ?1
             ORDER BY r.started_at ASC",
        )?;
        let rows = stmt.query_map(params![goal_id.to_string()], |row| {
            let worker_s: String = row.get(3)?;
            let status_s: String = row.get(5)?;
            Ok(TaskRun {
                id: parse_uuid(&row.get::<_, String>(0)?),
                task_id: parse_uuid(&row.get::<_, String>(1)?),
                lease_id: parse_uuid(&row.get::<_, String>(2)?),
                worker_node_id: NodeId::new(worker_s)
                    .unwrap_or_else(|_| NodeId::generate("worker")),
                model_id: row.get(4)?,
                status: from_json_enum(&status_s).unwrap_or(RunStatus::Running),
                tokens_generated: row.get(6)?,
                tok_per_sec: row.get(7)?,
                partial_output: row.get(8)?,
                error_text: row.get(9)?,
                started_at: parse_dt(&row.get::<_, String>(10)?),
                ended_at: row.get::<_, Option<String>>(11)?.as_deref().map(parse_dt),
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }
}

pub(super) fn map_task_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskNode> {
    let role_s: String = row.get(3)?;
    let status_s: String = row.get(5)?;
    let deps_s: String = row.get(6)?;
    let packet_s: String = row.get(7)?;
    let assigned: Option<String> = row.get(8)?;
    Ok(TaskNode {
        id: parse_uuid(&row.get::<_, String>(0)?),
        goal_id: parse_uuid(&row.get::<_, String>(1)?),
        parent_task_id: row.get::<_, Option<String>>(2)?.as_deref().map(parse_uuid),
        role: from_json_enum(&role_s).unwrap_or(AgentRole::Coder),
        title: row.get(4)?,
        status: from_json_enum(&status_s).unwrap_or(TaskStatus::Pending),
        depends_on: serde_json::from_str(&deps_s).unwrap_or_default(),
        packet: serde_json::from_str(&packet_s).unwrap_or_default(),
        assigned_node_id: assigned.and_then(|s| NodeId::new(s).ok()),
        retry_count: row.get(9)?,
        created_at: parse_dt(&row.get::<_, String>(10)?),
        updated_at: parse_dt(&row.get::<_, String>(11)?),
    })
}
