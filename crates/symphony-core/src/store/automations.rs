use chrono::{DateTime, Utc};
use rusqlite::{params, OptionalExtension};
use uuid::Uuid;

use crate::domain::{
    Automation, AutomationRun, AutomationRunStatus, AutomationSyncBundle, AutomationSyncDigest,
    AutomationTriggerSource, ThinkingLevel,
};
use crate::error::Result;
use crate::permissions::TrustProfile;
use crate::schedule::AutomationSchedule;

use super::{from_json_enum, parse_dt, parse_uuid, to_json_enum, SymphonyStore};

const AUTOMATION_SELECT_COLS: &str = "id, name, prompt, workspace_id, agent_mode, thinking_level,
                    model_id, owner_node_id, target_node_id, schedule_json, enabled,
                    next_run_at, last_run_at, last_run_status, created_at, updated_at,
                    trust_profile, approval_timeout_secs";

impl SymphonyStore {
    pub fn insert_automation(&self, auto: &Automation) -> Result<()> {
        let guard = self.lock()?;
        let schedule_json = serde_json::to_string(&auto.schedule)?;
        let thinking_str = to_json_enum(auto.thinking_level)?;
        let last_status_str = auto.last_run_status.map(to_json_enum).transpose()?;
        let trust_profile_str = auto.trust_profile.map(to_json_enum).transpose()?;
        guard.execute(
            "INSERT INTO automations (
                id, name, prompt, workspace_id, agent_mode, thinking_level,
                model_id, owner_node_id, target_node_id, schedule_json, enabled,
                next_run_at, last_run_at, last_run_status, created_at, updated_at,
                trust_profile, approval_timeout_secs
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
            params![
                auto.id.to_string(),
                &auto.name,
                &auto.prompt,
                auto.workspace_id.map(|id| id.to_string()),
                &auto.agent_mode,
                thinking_str,
                &auto.model_id,
                &auto.owner_node_id,
                &auto.target_node_id,
                schedule_json,
                if auto.enabled { 1i64 } else { 0i64 },
                auto.next_run_at.map(|dt| dt.to_rfc3339()),
                auto.last_run_at.map(|dt| dt.to_rfc3339()),
                last_status_str,
                auto.created_at.to_rfc3339(),
                auto.updated_at.to_rfc3339(),
                trust_profile_str,
                auto.approval_timeout_secs.map(|v| v as i64),
            ],
        )?;
        Ok(())
    }

    pub fn update_automation(&self, auto: &Automation) -> Result<bool> {
        let guard = self.lock()?;
        let schedule_json = serde_json::to_string(&auto.schedule)?;
        let thinking_str = to_json_enum(auto.thinking_level)?;
        let last_status_str = auto.last_run_status.map(to_json_enum).transpose()?;
        let trust_profile_str = auto.trust_profile.map(to_json_enum).transpose()?;
        let affected = guard.execute(
            "UPDATE automations
             SET name = ?2,
                 prompt = ?3,
                 workspace_id = ?4,
                 agent_mode = ?5,
                 thinking_level = ?6,
                 model_id = ?7,
                 owner_node_id = ?8,
                 target_node_id = ?9,
                 schedule_json = ?10,
                 enabled = ?11,
                 next_run_at = ?12,
                 last_run_at = ?13,
                 last_run_status = ?14,
                 updated_at = ?15,
                 trust_profile = ?16,
                 approval_timeout_secs = ?17
             WHERE id = ?1",
            params![
                auto.id.to_string(),
                &auto.name,
                &auto.prompt,
                auto.workspace_id.map(|id| id.to_string()),
                &auto.agent_mode,
                thinking_str,
                &auto.model_id,
                &auto.owner_node_id,
                &auto.target_node_id,
                schedule_json,
                if auto.enabled { 1i64 } else { 0i64 },
                auto.next_run_at.map(|dt| dt.to_rfc3339()),
                auto.last_run_at.map(|dt| dt.to_rfc3339()),
                last_status_str,
                auto.updated_at.to_rfc3339(),
                trust_profile_str,
                auto.approval_timeout_secs.map(|v| v as i64),
            ],
        )?;
        Ok(affected > 0)
    }

    /// Backfills any legacy rows created before mesh sync that have an empty `owner_node_id`.
    pub fn backfill_missing_automation_owners(&self, local_node_id: &str) -> Result<usize> {
        let guard = self.lock()?;
        let affected = guard.execute(
            "UPDATE automations
             SET owner_node_id = CASE
                     WHEN target_node_id IS NOT NULL AND trim(target_node_id) != ''
                     THEN target_node_id
                     ELSE ?1
                 END,
                 target_node_id = CASE
                     WHEN target_node_id IS NOT NULL AND trim(target_node_id) != ''
                     THEN target_node_id
                     ELSE ?1
                 END
             WHERE trim(COALESCE(owner_node_id, '')) = ''",
            params![local_node_id],
        )?;
        Ok(affected)
    }

    pub fn get_automation(&self, id: Uuid) -> Result<Option<Automation>> {
        let guard = self.lock()?;
        let sql = format!("SELECT {AUTOMATION_SELECT_COLS} FROM automations WHERE id = ?1");
        let mut stmt = guard.prepare(&sql)?;
        let item = stmt
            .query_row(params![id.to_string()], map_automation_row)
            .optional()?;
        Ok(item)
    }

    pub fn list_automations(&self) -> Result<Vec<Automation>> {
        let guard = self.lock()?;
        let sql = format!(
            "SELECT {AUTOMATION_SELECT_COLS} FROM automations ORDER BY enabled DESC, created_at DESC"
        );
        let mut stmt = guard.prepare(&sql)?;
        let rows = stmt
            .query_map([], map_automation_row)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Lists due enabled automations owned by `owner_node_id` so only the owning device fires them.
    pub fn list_due_automations(
        &self,
        now: DateTime<Utc>,
        owner_node_id: &str,
    ) -> Result<Vec<Automation>> {
        let guard = self.lock()?;
        let sql = format!(
            "SELECT {AUTOMATION_SELECT_COLS}
             FROM automations
             WHERE enabled = 1
               AND next_run_at IS NOT NULL
               AND next_run_at <= ?1
               AND owner_node_id = ?2
             ORDER BY next_run_at ASC"
        );
        let mut stmt = guard.prepare(&sql)?;
        let rows = stmt
            .query_map(params![now.to_rfc3339(), owner_node_id], map_automation_row)?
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
        let id_str = id.to_string();
        guard.execute(
            "INSERT INTO deleted_automations (automation_id, deleted_at)
             VALUES (?1, ?2)
             ON CONFLICT(automation_id) DO UPDATE SET deleted_at = excluded.deleted_at",
            params![&id_str, Utc::now().to_rfc3339()],
        )?;
        let affected = guard.execute("DELETE FROM automations WHERE id = ?1", params![&id_str])?;
        Ok(affected > 0)
    }

    pub fn is_automation_deleted(&self, id: Uuid) -> Result<bool> {
        let guard = self.lock()?;
        let found: Option<i64> = guard
            .query_row(
                "SELECT 1 FROM deleted_automations WHERE automation_id = ?1",
                params![id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    pub fn list_deleted_automation_ids(&self) -> Result<Vec<Uuid>> {
        let guard = self.lock()?;
        let mut stmt = guard
            .prepare("SELECT automation_id FROM deleted_automations ORDER BY deleted_at DESC")?;
        let rows = stmt
            .query_map([], |row| Ok(parse_uuid(&row.get::<_, String>(0)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn list_automation_digests(&self) -> Result<Vec<AutomationSyncDigest>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT a.id,
                    a.updated_at,
                    COUNT(r.id) AS run_count,
                    MAX(COALESCE(r.ended_at, r.started_at)) AS latest_run_activity_at
             FROM automations a
             LEFT JOIN automation_runs r ON r.automation_id = a.id
             GROUP BY a.id
             ORDER BY a.updated_at DESC",
        )?;
        let rows = stmt
            .query_map([], |row| {
                let id_raw: String = row.get(0)?;
                let updated_raw: String = row.get(1)?;
                let run_count: i64 = row.get(2)?;
                let latest_raw: Option<String> = row.get(3)?;
                Ok(AutomationSyncDigest {
                    automation_id: parse_uuid(&id_raw),
                    updated_at: parse_dt(&updated_raw),
                    run_count: run_count.max(0) as usize,
                    latest_run_activity_at: latest_raw.as_deref().map(parse_dt),
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_automation_bundle(&self, id: Uuid) -> Result<Option<AutomationSyncBundle>> {
        let Some(automation) = self.get_automation(id)? else {
            return Ok(None);
        };
        let workspace = match automation.workspace_id {
            Some(ws_id) => self.get_workspace(ws_id)?,
            None => None,
        };
        let runs = self.list_automation_runs(Some(id), 50)?;
        let mut checkpoints = Vec::new();
        for r in &runs {
            if let Ok(mut run_cps) = self.list_change_checkpoints_for_run(r.id) {
                checkpoints.append(&mut run_cps);
            }
        }
        Ok(Some(AutomationSyncBundle {
            automation,
            workspace,
            runs,
            checkpoints,
        }))
    }

    /// Merges a synced [`AutomationSyncBundle`] from a mesh peer using last-write-wins on
    /// `automations.updated_at` and upserting newer `automation_runs`, respecting tombstones.
    /// Returns `Ok(true)` if any local row was inserted or updated.
    pub fn sync_automation_bundle(&self, bundle: &AutomationSyncBundle) -> Result<bool> {
        if self.is_automation_deleted(bundle.automation.id)? {
            return Ok(false);
        }
        if let Some(ref ws) = bundle.workspace {
            self.upsert_workspace_record(ws)?;
        }

        let mut guard = self.lock()?;
        let tx = guard.transaction()?;

        let a = &bundle.automation;
        let is_tombstoned: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM deleted_automations WHERE automation_id = ?1",
                params![a.id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        if is_tombstoned.is_some() {
            return Ok(false);
        }

        let valid_workspace_id = match a.workspace_id {
            Some(ws_id) => {
                let exists: Option<i64> = tx
                    .query_row(
                        "SELECT 1 FROM workspaces WHERE id = ?1",
                        params![ws_id.to_string()],
                        |row| row.get(0),
                    )
                    .optional()?;
                if exists.is_some() {
                    Some(ws_id.to_string())
                } else {
                    None
                }
            }
            None => None,
        };

        let existing_updated: Option<DateTime<Utc>> = tx
            .query_row(
                "SELECT updated_at FROM automations WHERE id = ?1",
                params![a.id.to_string()],
                |row| Ok(parse_dt(&row.get::<_, String>(0)?)),
            )
            .optional()?;

        let mut changed = false;
        let schedule_json = serde_json::to_string(&a.schedule)?;
        let thinking_str = to_json_enum(a.thinking_level)?;
        let last_status_str = a.last_run_status.map(to_json_enum).transpose()?;
        let trust_profile_str = a.trust_profile.map(to_json_enum).transpose()?;

        match existing_updated {
            None => {
                tx.execute(
                    "INSERT INTO automations (
                        id, name, prompt, workspace_id, agent_mode, thinking_level,
                        model_id, owner_node_id, target_node_id, schedule_json, enabled,
                        next_run_at, last_run_at, last_run_status, created_at, updated_at,
                        trust_profile, approval_timeout_secs
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
                    params![
                        a.id.to_string(),
                        &a.name,
                        &a.prompt,
                        valid_workspace_id,
                        &a.agent_mode,
                        thinking_str,
                        &a.model_id,
                        &a.owner_node_id,
                        &a.target_node_id,
                        schedule_json,
                        if a.enabled { 1i64 } else { 0i64 },
                        a.next_run_at.map(|dt| dt.to_rfc3339()),
                        a.last_run_at.map(|dt| dt.to_rfc3339()),
                        last_status_str,
                        a.created_at.to_rfc3339(),
                        a.updated_at.to_rfc3339(),
                        trust_profile_str,
                        a.approval_timeout_secs.map(|v| v as i64),
                    ],
                )?;
                changed = true;
            }
            Some(local_ts) if a.updated_at > local_ts => {
                let clear_workspace = a.workspace_id.is_none();
                tx.execute(
                    "UPDATE automations
                     SET name = ?2,
                         prompt = ?3,
                         workspace_id = CASE WHEN ?18 = 1 THEN NULL ELSE COALESCE(?4, workspace_id) END,
                         agent_mode = ?5,
                         thinking_level = ?6,
                         model_id = ?7,
                         owner_node_id = ?8,
                         target_node_id = ?9,
                         schedule_json = ?10,
                         enabled = ?11,
                         next_run_at = ?12,
                         last_run_at = COALESCE(?13, last_run_at),
                         last_run_status = COALESCE(?14, last_run_status),
                         updated_at = ?15,
                         trust_profile = ?16,
                         approval_timeout_secs = ?17
                     WHERE id = ?1",
                    params![
                        a.id.to_string(),
                        &a.name,
                        &a.prompt,
                        valid_workspace_id,
                        &a.agent_mode,
                        thinking_str,
                        &a.model_id,
                        &a.owner_node_id,
                        &a.target_node_id,
                        schedule_json,
                        if a.enabled { 1i64 } else { 0i64 },
                        a.next_run_at.map(|dt| dt.to_rfc3339()),
                        a.last_run_at.map(|dt| dt.to_rfc3339()),
                        last_status_str,
                        a.updated_at.to_rfc3339(),
                        trust_profile_str,
                        a.approval_timeout_secs.map(|v| v as i64),
                        if clear_workspace { 1i64 } else { 0i64 },
                    ],
                )?;
                changed = true;
            }
            Some(_) => {}
        }

        for run in &bundle.runs {
            if run.automation_id != a.id {
                continue;
            }
            let valid_goal_id = match run.goal_id {
                Some(gid) => {
                    let exists: Option<i64> = tx
                        .query_row(
                            "SELECT 1 FROM goals WHERE id = ?1",
                            params![gid.to_string()],
                            |row| row.get(0),
                        )
                        .optional()?;
                    if exists.is_some() {
                        Some(gid.to_string())
                    } else {
                        None
                    }
                }
                None => None,
            };

            let trigger_str = to_json_enum(run.trigger)?;
            let status_str = to_json_enum(run.status)?;
            let existing_run: Option<(Option<String>, Option<String>)> = tx
                .query_row(
                    "SELECT ended_at, goal_id FROM automation_runs WHERE id = ?1",
                    params![run.id.to_string()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;

            match existing_run {
                None => {
                    tx.execute(
                        "INSERT INTO automation_runs (
                            id, automation_id, goal_id, trigger_source, status,
                            output_preview, error_text, tool_calls_count, started_at, ended_at
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                        params![
                            run.id.to_string(),
                            run.automation_id.to_string(),
                            valid_goal_id,
                            trigger_str,
                            status_str,
                            &run.output_preview,
                            &run.error_text,
                            run.tool_calls_count as i64,
                            run.started_at.to_rfc3339(),
                            run.ended_at.map(|dt| dt.to_rfc3339()),
                        ],
                    )?;
                    changed = true;
                }
                Some((local_ended, local_goal_id)) => {
                    let should_update = (local_ended.is_none() && run.ended_at.is_some())
                        || (local_goal_id.is_none() && valid_goal_id.is_some());
                    if should_update {
                        tx.execute(
                            "UPDATE automation_runs
                             SET goal_id = COALESCE(?2, goal_id),
                                 status = CASE WHEN ended_at IS NULL THEN ?3 ELSE status END,
                                 output_preview = CASE WHEN ended_at IS NULL THEN COALESCE(?4, output_preview) ELSE output_preview END,
                                 error_text = CASE WHEN ended_at IS NULL THEN COALESCE(?5, error_text) ELSE error_text END,
                                 tool_calls_count = CASE WHEN ended_at IS NULL THEN MAX(tool_calls_count, ?6) ELSE tool_calls_count END,
                                 ended_at = COALESCE(ended_at, ?7)
                             WHERE id = ?1",
                            params![
                                run.id.to_string(),
                                valid_goal_id,
                                status_str,
                                &run.output_preview,
                                &run.error_text,
                                run.tool_calls_count as i64,
                                run.ended_at.map(|dt| dt.to_rfc3339()),
                            ],
                        )?;
                        changed = true;
                    }
                }
            }
        }

        for cp in &bundle.checkpoints {
            if super::checkpoints::upsert_change_checkpoint_in_tx(&tx, cp)? {
                changed = true;
            }
        }

        tx.commit()?;
        Ok(changed)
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

    pub fn get_automation_run_by_goal_id(&self, goal_id: Uuid) -> Result<Option<AutomationRun>> {
        let guard = self.lock()?;
        let row = guard
            .query_row(
                "SELECT id, automation_id, goal_id, trigger_source, status,
                        output_preview, error_text, tool_calls_count, started_at, ended_at
                 FROM automation_runs
                 WHERE goal_id = ?1
                 ORDER BY started_at DESC
                 LIMIT 1",
                params![goal_id.to_string()],
                map_automation_run_row,
            )
            .optional()?;
        Ok(row)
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

    /// Marks stale local `running` runs as failed on daemon restart.
    /// Scoped to automations owned by `local_node_id` so synced remote runs are untouched.
    pub fn mark_stale_running_automation_runs_failed(&self, local_node_id: &str) -> Result<usize> {
        let guard = self.lock()?;
        let now = Utc::now().to_rfc3339();
        let affected = guard.execute(
            "UPDATE automation_runs
             SET status = 'failed',
                 error_text = COALESCE(error_text, 'Interrupted when daemon restarted'),
                 ended_at = COALESCE(ended_at, ?1)
             WHERE status = 'running'
               AND automation_id IN (
                   SELECT id FROM automations
                   WHERE owner_node_id = ?2 OR trim(COALESCE(owner_node_id, '')) = ''
               )",
            params![now, local_node_id],
        )?;
        Ok(affected)
    }
}

pub(super) fn map_automation_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Automation> {
    let ws_raw: Option<String> = row.get(3)?;
    let thinking_raw: String = row.get(5)?;
    let owner_node_id: String = row.get(7)?;
    let target_node_id: Option<String> = row.get(8)?;
    let schedule_raw: String = row.get(9)?;
    let next_raw: Option<String> = row.get(11)?;
    let last_raw: Option<String> = row.get(12)?;
    let last_status_raw: Option<String> = row.get(13)?;
    let trust_profile_raw: Option<String> = row.get(16)?;
    let approval_timeout_i64: Option<i64> = row.get(17)?;

    let schedule: AutomationSchedule = serde_json::from_str(&schedule_raw).unwrap_or_default();
    let thinking_level =
        from_json_enum::<ThinkingLevel>(&thinking_raw).unwrap_or(ThinkingLevel::Auto);
    let last_run_status = last_status_raw
        .as_deref()
        .and_then(|raw| from_json_enum::<AutomationRunStatus>(raw).ok());
    let trust_profile = trust_profile_raw
        .as_deref()
        .and_then(|raw| from_json_enum::<TrustProfile>(raw).ok());
    let approval_timeout_secs = approval_timeout_i64.map(|v| v.max(0) as u64);

    Ok(Automation {
        id: parse_uuid(&row.get::<_, String>(0)?),
        name: row.get(1)?,
        prompt: row.get(2)?,
        workspace_id: ws_raw.as_deref().map(parse_uuid),
        agent_mode: row.get(4)?,
        thinking_level,
        model_id: row.get(6)?,
        owner_node_id,
        target_node_id,
        schedule,
        enabled: row.get::<_, i64>(10)? != 0,
        trust_profile,
        approval_timeout_secs,
        next_run_at: next_raw.as_deref().map(parse_dt),
        last_run_at: last_raw.as_deref().map(parse_dt),
        last_run_status,
        created_at: parse_dt(&row.get::<_, String>(14)?),
        updated_at: parse_dt(&row.get::<_, String>(15)?),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_automation_bundle_clears_workspace_id_and_backfills_run_goal_id() {
        let store_a = SymphonyStore::open_in_memory().unwrap();
        let store_b = SymphonyStore::open_in_memory().unwrap();

        let ws = store_a
            .register_workspace("demo", "/tmp/demo-auto-sync", "main")
            .unwrap();
        let goal = store_a
            .create_goal(Some(ws.id), "Run thread", "Check status", None)
            .unwrap();

        let now = Utc::now();
        let mut auto = Automation {
            id: Uuid::now_v7(),
            name: "Daily check".into(),
            prompt: "Summarize repo".into(),
            workspace_id: Some(ws.id),
            agent_mode: "agent".into(),
            thinking_level: ThinkingLevel::Auto,
            model_id: None,
            owner_node_id: "node_a".into(),
            target_node_id: Some("node_a".into()),
            schedule: AutomationSchedule::Interval {
                every_minutes: 60,
                start_at: None,
            },
            enabled: true,
            trust_profile: None,
            approval_timeout_secs: None,
            next_run_at: Some(now),
            last_run_at: Some(now),
            last_run_status: Some(AutomationRunStatus::Succeeded),
            created_at: now,
            updated_at: now,
        };
        store_a.insert_automation(&auto).unwrap();
        let run = AutomationRun {
            id: Uuid::now_v7(),
            automation_id: auto.id,
            goal_id: Some(goal.id),
            trigger: AutomationTriggerSource::Manual,
            status: AutomationRunStatus::Succeeded,
            output_preview: Some("done".into()),
            error_text: None,
            tool_calls_count: 1,
            started_at: now,
            ended_at: Some(now),
        };
        store_a.insert_automation_run(&run).unwrap();

        // Sync automation bundle before goal exists on B -> run inserts with goal_id = None.
        let bundle1 = store_a.get_automation_bundle(auto.id).unwrap().unwrap();
        assert!(store_b.sync_automation_bundle(&bundle1).unwrap());
        assert_eq!(
            store_b
                .get_automation(auto.id)
                .unwrap()
                .unwrap()
                .workspace_id,
            Some(ws.id)
        );
        assert_eq!(
            store_b.list_automation_runs(Some(auto.id), 10).unwrap()[0].goal_id,
            None
        );

        // Once the goal syncs to B, re-syncing the automation bundle backfills run.goal_id.
        let goal_bundle = store_a.get_goal_bundle(goal.id).unwrap().unwrap();
        store_b.sync_goal_bundle(&goal_bundle).unwrap();
        assert!(store_b.sync_automation_bundle(&bundle1).unwrap());
        assert_eq!(
            store_b.list_automation_runs(Some(auto.id), 10).unwrap()[0].goal_id,
            Some(goal.id)
        );

        // Clearing workspace_id (Project -> General Chat) on A propagates as None on B.
        auto.workspace_id = None;
        auto.updated_at = now + chrono::Duration::seconds(5);
        store_a.update_automation(&auto).unwrap();
        let bundle2 = store_a.get_automation_bundle(auto.id).unwrap().unwrap();
        assert!(store_b.sync_automation_bundle(&bundle2).unwrap());
        assert_eq!(
            store_b
                .get_automation(auto.id)
                .unwrap()
                .unwrap()
                .workspace_id,
            None
        );
    }
}
