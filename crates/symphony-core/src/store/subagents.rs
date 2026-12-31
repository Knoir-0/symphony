use chrono::{DateTime, Utc};
use rusqlite::{params, OptionalExtension};
use uuid::Uuid;

use crate::domain::{SubagentMode, SubagentRun, SubagentStatus, SubagentToolStep};
use crate::error::Result;

use super::{from_json_enum, parse_dt, parse_uuid, to_json_enum, SymphonyStore};

impl SymphonyStore {
    /// Persists a newly started subagent run attached to `parent_goal_id`.
    pub fn insert_subagent_run(&self, run: &SubagentRun) -> Result<()> {
        let mode_str = to_json_enum(run.mode)?;
        let status_str = to_json_enum(run.status)?;
        let modified_json = serde_json::to_string(&run.modified_files)?;
        let trace_json = serde_json::to_string(&run.trace)?;
        let guard = self.lock()?;
        guard.execute(
            "INSERT INTO subagent_runs (
                id, parent_goal_id, role, task, mode, route_label, node_id, model_id,
                status, turns_used, tokens_generated, duration_ms, summary_output,
                modified_files_json, trace_json, created_at, completed_at
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                ?9, ?10, ?11, ?12, ?13,
                ?14, ?15, ?16, ?17
             )",
            params![
                run.id,
                run.parent_goal_id.to_string(),
                run.role,
                run.task,
                mode_str,
                run.route_label,
                run.node_id,
                run.model_id,
                status_str,
                run.turns_used as i64,
                run.tokens_generated as i64,
                run.duration_ms as i64,
                run.summary_output,
                modified_json,
                trace_json,
                run.created_at.to_rfc3339(),
                run.completed_at.map(|dt| dt.to_rfc3339()),
            ],
        )?;
        Ok(())
    }

    /// Updates live progress (status, turns, duration, trace steps, modified files) for an active subagent run.
    #[allow(clippy::too_many_arguments)]
    pub fn update_subagent_progress(
        &self,
        subagent_id: &str,
        status: SubagentStatus,
        turns_used: u32,
        duration_ms: u64,
        trace: &[SubagentToolStep],
        modified_files: &[String],
    ) -> Result<()> {
        let status_str = to_json_enum(status)?;
        let trace_json = serde_json::to_string(trace)?;
        let modified_json = serde_json::to_string(modified_files)?;
        let guard = self.lock()?;
        guard.execute(
            "UPDATE subagent_runs
             SET status = ?2, turns_used = ?3, duration_ms = ?4, trace_json = ?5, modified_files_json = ?6
             WHERE id = ?1",
            params![
                subagent_id,
                status_str,
                turns_used as i64,
                duration_ms as i64,
                trace_json,
                modified_json,
            ],
        )?;
        Ok(())
    }

    /// Marks a subagent run terminal (`Succeeded`, `Failed`, or `Cancelled`) with final metrics & output.
    #[allow(clippy::too_many_arguments)]
    pub fn complete_subagent_run(
        &self,
        subagent_id: &str,
        status: SubagentStatus,
        turns_used: u32,
        tokens_generated: u32,
        duration_ms: u64,
        summary_output: Option<&str>,
        modified_files: &[String],
        trace: &[SubagentToolStep],
    ) -> Result<()> {
        let status_str = to_json_enum(status)?;
        let modified_json = serde_json::to_string(modified_files)?;
        let trace_json = serde_json::to_string(trace)?;
        let now = Utc::now().to_rfc3339();
        let guard = self.lock()?;
        guard.execute(
            "UPDATE subagent_runs
             SET status = ?2,
                 turns_used = ?3,
                 tokens_generated = ?4,
                 duration_ms = ?5,
                 summary_output = ?6,
                 modified_files_json = ?7,
                 trace_json = ?8,
                 completed_at = ?9
             WHERE id = ?1",
            params![
                subagent_id,
                status_str,
                turns_used as i64,
                tokens_generated as i64,
                duration_ms as i64,
                summary_output,
                modified_json,
                trace_json,
                now,
            ],
        )?;
        Ok(())
    }

    /// Fetches a single subagent run by ID.
    pub fn get_subagent_run(&self, subagent_id: &str) -> Result<Option<SubagentRun>> {
        let guard = self.lock()?;
        let row = guard
            .query_row(
                "SELECT id, parent_goal_id, role, task, mode, route_label, node_id, model_id,
                        status, turns_used, tokens_generated, duration_ms, summary_output,
                        modified_files_json, trace_json, created_at, completed_at
                 FROM subagent_runs
                 WHERE id = ?1",
                params![subagent_id],
                map_subagent_run_row,
            )
            .optional()?;
        Ok(row)
    }

    /// Lists all subagent runs belonging to `parent_goal_id` in chronological order.
    pub fn list_subagent_runs(&self, parent_goal_id: Uuid) -> Result<Vec<SubagentRun>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT id, parent_goal_id, role, task, mode, route_label, node_id, model_id,
                    status, turns_used, tokens_generated, duration_ms, summary_output,
                    modified_files_json, trace_json, created_at, completed_at
             FROM subagent_runs
             WHERE parent_goal_id = ?1
             ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map(params![parent_goal_id.to_string()], map_subagent_run_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Upserts a subagent run record (used when syncing `GoalDetailBundle` across LAN peers).
    pub fn upsert_subagent_run(&self, run: &SubagentRun) -> Result<()> {
        let guard = self.lock()?;
        upsert_subagent_run_conn(&guard, run)
    }
}

pub(super) fn upsert_subagent_run_conn(
    conn: &rusqlite::Connection,
    run: &SubagentRun,
) -> Result<()> {
    let mode_str = to_json_enum(run.mode)?;
    let status_str = to_json_enum(run.status)?;
    let modified_json = serde_json::to_string(&run.modified_files)?;
    let trace_json = serde_json::to_string(&run.trace)?;
    conn.execute(
        "INSERT INTO subagent_runs (
            id, parent_goal_id, role, task, mode, route_label, node_id, model_id,
            status, turns_used, tokens_generated, duration_ms, summary_output,
            modified_files_json, trace_json, created_at, completed_at
         ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
            ?9, ?10, ?11, ?12, ?13,
            ?14, ?15, ?16, ?17
         )
         ON CONFLICT(id) DO UPDATE SET
            status = excluded.status,
            turns_used = excluded.turns_used,
            tokens_generated = excluded.tokens_generated,
            duration_ms = excluded.duration_ms,
            summary_output = excluded.summary_output,
            modified_files_json = excluded.modified_files_json,
            trace_json = excluded.trace_json,
            completed_at = excluded.completed_at",
        params![
            run.id,
            run.parent_goal_id.to_string(),
            run.role,
            run.task,
            mode_str,
            run.route_label,
            run.node_id,
            run.model_id,
            status_str,
            run.turns_used as i64,
            run.tokens_generated as i64,
            run.duration_ms as i64,
            run.summary_output,
            modified_json,
            trace_json,
            run.created_at.to_rfc3339(),
            run.completed_at.map(|dt| dt.to_rfc3339()),
        ],
    )?;
    Ok(())
}

fn map_subagent_run_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SubagentRun> {
    let id: String = row.get(0)?;
    let parent_goal_str: String = row.get(1)?;
    let role: String = row.get(2)?;
    let task: String = row.get(3)?;
    let mode_str: String = row.get(4)?;
    let route_label: String = row.get(5)?;
    let node_id: Option<String> = row.get(6)?;
    let model_id: Option<String> = row.get(7)?;
    let status_str: String = row.get(8)?;
    let turns_used: i64 = row.get(9)?;
    let tokens_generated: i64 = row.get(10)?;
    let duration_ms: i64 = row.get(11)?;
    let summary_output: Option<String> = row.get(12)?;
    let modified_json: String = row.get(13)?;
    let trace_json: String = row.get(14)?;
    let created_str: String = row.get(15)?;
    let completed_str: Option<String> = row.get(16)?;

    let mode: SubagentMode = from_json_enum(&mode_str).unwrap_or(SubagentMode::ReadOnly);
    let status: SubagentStatus = from_json_enum(&status_str).unwrap_or(SubagentStatus::Failed);
    let modified_files: Vec<String> = serde_json::from_str(&modified_json).unwrap_or_default();
    let trace: Vec<SubagentToolStep> = serde_json::from_str(&trace_json).unwrap_or_default();
    let created_at: DateTime<Utc> = parse_dt(&created_str);
    let completed_at: Option<DateTime<Utc>> = completed_str.as_deref().map(parse_dt);

    Ok(SubagentRun {
        id,
        parent_goal_id: parse_uuid(&parent_goal_str),
        role,
        task,
        mode,
        route_label,
        node_id,
        model_id,
        status,
        turns_used: turns_used.max(0) as u32,
        tokens_generated: tokens_generated.max(0) as u32,
        duration_ms: duration_ms.max(0) as u64,
        summary_output,
        modified_files,
        trace,
        created_at,
        completed_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subagent_runs_crud_and_cascade_work() {
        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("demo", "/tmp/demo", "main")
            .unwrap();
        let goal = store
            .create_goal(Some(ws.id), "Parent Goal", "Prompt", None)
            .unwrap();

        let run = SubagentRun {
            id: "sa-1".into(),
            parent_goal_id: goal.id,
            role: "codebase-researcher".into(),
            task: "Inspect tls.rs".into(),
            mode: SubagentMode::ReadOnly,
            route_label: "Mac Studio · LAN".into(),
            node_id: Some("node_mac_1".into()),
            model_id: Some("qwen3-32b".into()),
            status: SubagentStatus::Running,
            turns_used: 1,
            tokens_generated: 0,
            duration_ms: 250,
            summary_output: None,
            modified_files: vec![],
            trace: vec![SubagentToolStep {
                tool_name: "file".into(),
                args_summary: "read tls.rs".into(),
                status: "ok".into(),
                duration_ms: Some(18),
            }],
            created_at: Utc::now(),
            completed_at: None,
        };
        store.insert_subagent_run(&run).unwrap();

        let listed = store.list_subagent_runs(goal.id).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].role, "codebase-researcher");
        assert_eq!(listed[0].status, SubagentStatus::Running);

        store
            .complete_subagent_run(
                "sa-1",
                SubagentStatus::Succeeded,
                3,
                412,
                2_400,
                Some("Mapped 4 error paths."),
                &[],
                &run.trace,
            )
            .unwrap();

        let loaded = store.get_subagent_run("sa-1").unwrap().unwrap();
        assert_eq!(loaded.status, SubagentStatus::Succeeded);
        assert_eq!(loaded.turns_used, 3);
        assert_eq!(loaded.tokens_generated, 412);
        assert_eq!(
            loaded.summary_output.as_deref(),
            Some("Mapped 4 error paths.")
        );
        assert!(loaded.completed_at.is_some());
    }
}
