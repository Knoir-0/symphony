use chrono::{DateTime, Utc};
use rusqlite::{params, OptionalExtension};
use uuid::Uuid;

use crate::domain::{
    Automation, AutomationRun, AutomationRunStatus, AutomationTriggerSource, ThinkingLevel,
};
use crate::error::Result;
use crate::schedule::AutomationSchedule;

use super::{from_json_enum, parse_dt, parse_uuid, to_json_enum, SymphonyStore};

impl SymphonyStore {
    pub fn insert_automation(&self, auto: &Automation) -> Result<()> {
        let guard = self.lock()?;
        let schedule_json = serde_json::to_string(&auto.schedule)?;
        let thinking_str = to_json_enum(auto.thinking_level)?;
        let last_status_str = auto.last_run_status.map(to_json_enum).transpose()?;
        guard.execute(
            "INSERT INTO automations (
                id, name, prompt, workspace_id, agent_mode, thinking_level,
                model_id, target_node_id, schedule_json, enabled,
                next_run_at, last_run_at, last_run_status, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                auto.id.to_string(),
                &auto.name,
                &auto.prompt,
                auto.workspace_id.map(|id| id.to_string()),
                &auto.agent_mode,
                thinking_str,
                &auto.model_id,
                &auto.target_node_id,
                schedule_json,
                if auto.enabled { 1i64 } else { 0i64 },
                auto.next_run_at.map(|dt| dt.to_rfc3339()),
                auto.last_run_at.map(|dt| dt.to_rfc3339()),
                last_status_str,
                auto.created_at.to_rfc3339(),
                auto.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn update_automation(&self, auto: &Automation) -> Result<bool> {
        let guard = self.lock()?;
        let schedule_json = serde_json::to_string(&auto.schedule)?;
        let thinking_str = to_json_enum(auto.thinking_level)?;
        let last_status_str = auto.last_run_status.map(to_json_enum).transpose()?;
        let affected = guard.execute(
            "UPDATE automations
             SET name = ?2,
                 prompt = ?3,
                 workspace_id = ?4,
                 agent_mode = ?5,
                 thinking_level = ?6,
                 model_id = ?7,
                 target_node_id = ?8,
                 schedule_json = ?9,
                 enabled = ?10,
                 next_run_at = ?11,
                 last_run_at = ?12,
                 last_run_status = ?13,
                 updated_at = ?14
             WHERE id = ?1",
            params![
                auto.id.to_string(),
                &auto.name,
                &auto.prompt,
                auto.workspace_id.map(|id| id.to_string()),
                &auto.agent_mode,
                thinking_str,
                &auto.model_id,
                &auto.target_node_id,
                schedule_json,
                if auto.enabled { 1i64 } else { 0i64 },
                auto.next_run_at.map(|dt| dt.to_rfc3339()),
                auto.last_run_at.map(|dt| dt.to_rfc3339()),
                last_status_str,
                auto.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(affected > 0)
    }

    pub fn get_automation(&self, id: Uuid) -> Result<Option<Automation>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT id, name, prompt, workspace_id, agent_mode, thinking_level,
                    model_id, target_node_id, schedule_json, enabled,
                    next_run_at, last_run_at, last_run_status, created_at, updated_at
             FROM automations
             WHERE id = ?1",
        )?;
        let item = stmt
            .query_row(params![id.to_string()], map_automation_row)
            .optional()?;
        Ok(item)
    }

    pub fn list_automations(&self) -> Result<Vec<Automation>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT id, name, prompt, workspace_id, agent_mode, thinking_level,
                    model_id, target_node_id, schedule_json, enabled,
                    next_run_at, last_run_at, last_run_status, created_at, updated_at
             FROM automations
             ORDER BY enabled DESC, created_at DESC",
        )?;
        let rows = stmt
            .query_map([], map_automation_row)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn list_due_automations(&self, now: DateTime<Utc>) -> Result<Vec<Automation>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT id, name, prompt, workspace_id, agent_mode, thinking_level,
                    model_id, target_node_id, schedule_json, enabled,
                    next_run_at, last_run_at, last_run_status, created_at, updated_at
             FROM automations
             WHERE enabled = 1 AND next_run_at IS NOT NULL AND next_run_at <= ?1
             ORDER BY next_run_at ASC",
        )?;
        let rows = stmt
            .query_map(params![now.to_rfc3339()], map_automation_row)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn set_automation_enabled(
        &self,
        id: Uuid,
        enabled: bool,
        next_run_at: Option<DateTime<Utc>>,
    ) -> Result<Option<Automation>> {
        {
            let guard = self.lock()?;
            let affected = guard.execute(
                "UPDATE automations
                 SET enabled = ?2, next_run_at = ?3, updated_at = ?4
                 WHERE id = ?1",
                params![
                    id.to_string(),
                    if enabled { 1i64 } else { 0i64 },
                    next_run_at.map(|dt| dt.to_rfc3339()),
                    Utc::now().to_rfc3339(),
                ],
            )?;
            if affected == 0 {
                return Ok(None);
            }
        }
        self.get_automation(id)
    }

    pub fn update_automation_run_state(
        &self,
        id: Uuid,
        next_run_at: Option<DateTime<Utc>>,
        last_run_at: Option<DateTime<Utc>>,
        last_run_status: Option<AutomationRunStatus>,
    ) -> Result<()> {
        let guard = self.lock()?;
        let status_str = last_run_status.map(to_json_enum).transpose()?;
        guard.execute(
            "UPDATE automations
             SET next_run_at = COALESCE(?2, next_run_at),
                 last_run_at = COALESCE(?3, last_run_at),
                 last_run_status = COALESCE(?4, last_run_status),
                 updated_at = ?5
             WHERE id = ?1",
            params![
                id.to_string(),
                next_run_at.map(|dt| dt.to_rfc3339()),
                last_run_at.map(|dt| dt.to_rfc3339()),
                status_str,
                Utc::now().to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn delete_automation(&self, id: Uuid) -> Result<bool> {
        let guard = self.lock()?;
        let affected = guard.execute(
            "DELETE FROM automations WHERE id = ?1",
            params![id.to_string()],
        )?;
        Ok(affected > 0)
    }

    pub fn insert_automation_run(&self, run: &AutomationRun) -> Result<()> {
        let guard = self.lock()?;
        let trigger_str = to_json_enum(run.trigger)?;
        let status_str = to_json_enum(run.status)?;
        guard.execute(
            "INSERT INTO automation_runs (
                id, automation_id, goal_id, trigger_source, status,
                output_preview, error_text, tool_calls_count, started_at, ended_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                run.id.to_string(),
                run.automation_id.to_string(),
                run.goal_id.map(|id| id.to_string()),
                trigger_str,
                status_str,
                &run.output_preview,
                &run.error_text,
                run.tool_calls_count as i64,
                run.started_at.to_rfc3339(),
                run.ended_at.map(|dt| dt.to_rfc3339()),
            ],
        )?;
        Ok(())
    }

    pub fn finish_automation_run(
        &self,
        run_id: Uuid,
        status: AutomationRunStatus,
        output_preview: Option<String>,
        error_text: Option<String>,
        tool_calls_count: u32,
        ended_at: DateTime<Utc>,
    ) -> Result<bool> {
        let guard = self.lock()?;
        let status_str = to_json_enum(status)?;
        let affected = guard.execute(
            "UPDATE automation_runs
             SET status = ?2,
                 output_preview = ?3,
                 error_text = ?4,
                 tool_calls_count = ?5,
                 ended_at = ?6
             WHERE id = ?1",
            params![
                run_id.to_string(),
                status_str,
                output_preview,
                error_text,
                tool_calls_count as i64,
                ended_at.to_rfc3339(),
            ],
        )?;
        Ok(affected > 0)
    }

    pub fn list_automation_runs(
        &self,
        automation_id: Option<Uuid>,
        limit: usize,
    ) -> Result<Vec<AutomationRun>> {
        let guard = self.lock()?;
        let clamped = limit.clamp(1, 200) as i64;
        if let Some(auto_id) = automation_id {
            let mut stmt = guard.prepare(
                "SELECT id, automation_id, goal_id, trigger_source, status,
                        output_preview, error_text, tool_calls_count, started_at, ended_at
                 FROM automation_runs
                 WHERE automation_id = ?1
                 ORDER BY started_at DESC
                 LIMIT ?2",
            )?;
            let rows = stmt
                .query_map(
                    params![auto_id.to_string(), clamped],
                    map_automation_run_row,
                )?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        } else {
            let mut stmt = guard.prepare(
                "SELECT id, automation_id, goal_id, trigger_source, status,
                        output_preview, error_text, tool_calls_count, started_at, ended_at
                 FROM automation_runs
                 ORDER BY started_at DESC
                 LIMIT ?1",
            )?;
            let rows = stmt
                .query_map(params![clamped], map_automation_run_row)?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        }
    }

    pub fn mark_stale_running_automation_runs_failed(&self) -> Result<usize> {
        let guard = self.lock()?;
        let now = Utc::now().to_rfc3339();
        let affected = guard.execute(
            "UPDATE automation_runs
             SET status = 'failed',
                 error_text = COALESCE(error_text, 'Interrupted when daemon restarted'),
                 ended_at = COALESCE(ended_at, ?1)
             WHERE status = 'running'",
            params![now],
        )?;
        Ok(affected)
    }
}

pub(super) fn map_automation_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Automation> {
    let ws_raw: Option<String> = row.get(3)?;
    let thinking_raw: String = row.get(5)?;
    let schedule_raw: String = row.get(8)?;
    let next_raw: Option<String> = row.get(10)?;
    let last_raw: Option<String> = row.get(11)?;
    let last_status_raw: Option<String> = row.get(12)?;

    let schedule: AutomationSchedule = serde_json::from_str(&schedule_raw).unwrap_or_default();
    let thinking_level =
        from_json_enum::<ThinkingLevel>(&thinking_raw).unwrap_or(ThinkingLevel::Auto);
    let last_run_status = last_status_raw
        .as_deref()
        .and_then(|raw| from_json_enum::<AutomationRunStatus>(raw).ok());

    Ok(Automation {
        id: parse_uuid(&row.get::<_, String>(0)?),
        name: row.get(1)?,
        prompt: row.get(2)?,
        workspace_id: ws_raw.as_deref().map(parse_uuid),
        agent_mode: row.get(4)?,
        thinking_level,
        model_id: row.get(6)?,
        target_node_id: row.get(7)?,
        schedule,
        enabled: row.get::<_, i64>(9)? != 0,
        next_run_at: next_raw.as_deref().map(parse_dt),
        last_run_at: last_raw.as_deref().map(parse_dt),
        last_run_status,
        created_at: parse_dt(&row.get::<_, String>(13)?),
        updated_at: parse_dt(&row.get::<_, String>(14)?),
    })
}

fn map_automation_run_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AutomationRun> {
    let goal_raw: Option<String> = row.get(2)?;
    let trigger_raw: String = row.get(3)?;
    let status_raw: String = row.get(4)?;
    let tool_calls_i64: i64 = row.get(7)?;
    let ended_raw: Option<String> = row.get(9)?;

    Ok(AutomationRun {
        id: parse_uuid(&row.get::<_, String>(0)?),
        automation_id: parse_uuid(&row.get::<_, String>(1)?),
        goal_id: goal_raw.as_deref().map(parse_uuid),
        trigger: from_json_enum(&trigger_raw).unwrap_or(AutomationTriggerSource::Manual),
        status: from_json_enum(&status_raw).unwrap_or(AutomationRunStatus::Failed),
        output_preview: row.get(5)?,
        error_text: row.get(6)?,
        tool_calls_count: tool_calls_i64.max(0) as u32,
        started_at: parse_dt(&row.get::<_, String>(8)?),
        ended_at: ended_raw.as_deref().map(parse_dt),
    })
}
