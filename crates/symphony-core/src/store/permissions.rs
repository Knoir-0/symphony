use chrono::{DateTime, Utc};
use rusqlite::{params, OptionalExtension};
use uuid::Uuid;

use crate::error::{Result, SymphonyError};
use crate::permissions::{
    PermissionApproval, PermissionApprovalInput, PermissionApprovalStatus, PermissionDecision,
    PermissionMatcher, PermissionRule, PermissionRuleInput, PermissionScopeLevel, TrustProfile,
    TrustProfileState,
};

use super::{from_json_enum, to_json_enum, SymphonyStore};

impl SymphonyStore {
    /// Creates or updates a persisted global or workspace-scoped permission rule.
    pub fn upsert_permission_rule(&self, input: &PermissionRuleInput) -> Result<PermissionRule> {
        match input.scope {
            PermissionScopeLevel::Global => {
                if input.workspace_id.is_some() {
                    return Err(SymphonyError::Validation(
                        "global permission rule cannot specify a workspace_id".into(),
                    ));
                }
            }
            PermissionScopeLevel::Workspace => {
                if input.workspace_id.is_none() {
                    return Err(SymphonyError::Validation(
                        "workspace permission rule requires a workspace_id".into(),
                    ));
                }
            }
            PermissionScopeLevel::Session | PermissionScopeLevel::Once => {
                return Err(SymphonyError::Validation(
                    "only global and workspace permission rules can be persisted in SQLite".into(),
                ));
            }
        }

        let now = Utc::now();
        let id = input.id.unwrap_or_else(Uuid::new_v4);
        let scope_str = to_json_enum(input.scope)?;
        let decision_str = to_json_enum(input.decision)?;
        let matcher_json = serde_json::to_string(&input.matcher)?;
        let ws_str = input.workspace_id.map(|w| w.to_string());
        let desc = input
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let guard = self.lock()?;
        let existing_created_at: Option<String> = guard
            .query_row(
                "SELECT created_at FROM permission_rules WHERE id = ?1",
                params![id.to_string()],
                |r| r.get(0),
            )
            .optional()?;

        let created_at = existing_created_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or(now);

        guard.execute(
            "INSERT INTO permission_rules (
                id, scope, workspace_id, matcher_json, decision, description, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                scope = excluded.scope,
                workspace_id = excluded.workspace_id,
                matcher_json = excluded.matcher_json,
                decision = excluded.decision,
                description = excluded.description,
                updated_at = excluded.updated_at",
            params![
                id.to_string(),
                scope_str,
                ws_str,
                matcher_json,
                decision_str,
                desc,
                created_at.to_rfc3339(),
                now.to_rfc3339(),
            ],
        )?;

        Ok(PermissionRule {
            id,
            scope: input.scope,
            workspace_id: input.workspace_id,
            matcher: input.matcher.clone(),
            decision: input.decision,
            description: desc,
            created_at,
            updated_at: now,
        })
    }

    /// Lists persisted permission rules. When `workspace_id` is `Some`, returns both global rules
    /// and rules scoped to that workspace; when `None`, returns global rules only.
    pub fn list_permission_rules(&self, workspace_id: Option<Uuid>) -> Result<Vec<PermissionRule>> {
        let guard = self.lock()?;
        let mut out = Vec::new();
        if let Some(ws_id) = workspace_id {
            let mut stmt = guard.prepare(
                "SELECT id, scope, workspace_id, matcher_json, decision, description, created_at, updated_at
                 FROM permission_rules
                 WHERE scope = 'global' OR (scope = 'workspace' AND workspace_id = ?1)
                 ORDER BY CASE scope WHEN 'workspace' THEN 0 ELSE 1 END, created_at ASC",
            )?;
            let rows = stmt.query_map(params![ws_id.to_string()], map_permission_rule_row)?;
            for row in rows {
                out.push(row?);
            }
        } else {
            let mut stmt = guard.prepare(
                "SELECT id, scope, workspace_id, matcher_json, decision, description, created_at, updated_at
                 FROM permission_rules
                 WHERE scope = 'global'
                 ORDER BY created_at ASC",
            )?;
            let rows = stmt.query_map([], map_permission_rule_row)?;
            for row in rows {
                out.push(row?);
            }
        }
        Ok(out)
    }

    /// Deletes a persisted permission rule by ID. Returns `true` if a row was removed.
    pub fn delete_permission_rule(&self, rule_id: Uuid) -> Result<bool> {
        let guard = self.lock()?;
        let changed = guard.execute(
            "DELETE FROM permission_rules WHERE id = ?1",
            params![rule_id.to_string()],
        )?;
        Ok(changed > 0)
    }

    /// Records a new pending permission approval request for a paused goal/chat turn.
    pub fn insert_permission_approval(
        &self,
        goal_id: Uuid,
        input: &PermissionApprovalInput,
    ) -> Result<PermissionApproval> {
        let now = Utc::now();
        let id = Uuid::new_v4();
        let args_json = serde_json::to_string(&input.arguments)?;
        let suggested_json = input
            .suggested_rule
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;

        let guard = self.lock()?;
        guard.execute(
            "INSERT INTO permission_approvals (
                id, goal_id, call_id, tool_name, arguments_json, summary, reason,
                suggested_rule_json, status, created_at, resolved_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'pending', ?9, NULL)",
            params![
                id.to_string(),
                goal_id.to_string(),
                input.call_id,
                input.tool_name,
                args_json,
                input.summary,
                input.reason,
                suggested_json,
                now.to_rfc3339(),
            ],
        )?;

        Ok(PermissionApproval {
            id,
            goal_id,
            call_id: input.call_id.clone(),
            tool_name: input.tool_name.clone(),
            arguments: input.arguments.clone(),
            summary: input.summary.clone(),
            reason: input.reason.clone(),
            suggested_rule: input.suggested_rule.clone(),
            status: PermissionApprovalStatus::Pending,
            created_at: now,
            resolved_at: None,
        })
    }

    /// Lists permission approval requests for a goal (ordered chronologically).
    pub fn list_permission_approvals(&self, goal_id: Uuid) -> Result<Vec<PermissionApproval>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT id, goal_id, call_id, tool_name, arguments_json, summary, reason,
                    suggested_rule_json, status, created_at, resolved_at
             FROM permission_approvals
             WHERE goal_id = ?1
             ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map(params![goal_id.to_string()], map_permission_approval_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Returns goal IDs that currently have at least one pending permission approval.
    pub fn list_pending_approval_goal_ids(&self) -> Result<Vec<Uuid>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT DISTINCT goal_id FROM permission_approvals WHERE status = 'pending'",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            if let Ok(id) = Uuid::parse_str(&row?) {
                out.push(id);
            }
        }
        Ok(out)
    }

    /// Resolves a pending permission approval request and returns the updated record.
    pub fn resolve_permission_approval(
        &self,
        approval_id: Uuid,
        status: PermissionApprovalStatus,
    ) -> Result<PermissionApproval> {
        if status == PermissionApprovalStatus::Pending {
            return Err(SymphonyError::Validation(
                "cannot resolve a permission approval back to 'pending'".into(),
            ));
        }
        let now = Utc::now();
        let status_str = to_json_enum(status)?;
        let guard = self.lock()?;
        let updated = guard.execute(
            "UPDATE permission_approvals
             SET status = ?1, resolved_at = ?2
             WHERE id = ?3 AND status = 'pending'",
            params![status_str, now.to_rfc3339(), approval_id.to_string()],
        )?;
        if updated == 0 {
            return Err(SymphonyError::NotFound(format!(
                "pending permission approval {approval_id} not found"
            )));
        }
        let rec = guard.query_row(
            "SELECT id, goal_id, call_id, tool_name, arguments_json, summary, reason,
                    suggested_rule_json, status, created_at, resolved_at
             FROM permission_approvals
             WHERE id = ?1",
            params![approval_id.to_string()],
            map_permission_approval_row,
        )?;
        Ok(rec)
    }

    /// Marks any still-pending permission approvals for a goal as `denied` (e.g. when the
    /// active turn is cancelled or finishes while waiting on approval) and returns the count.
    pub fn dismiss_pending_permission_approvals(&self, goal_id: Uuid) -> Result<usize> {
        let now = Utc::now();
        let status_str = to_json_enum(PermissionApprovalStatus::Denied)?;
        let guard = self.lock()?;
        let updated = guard.execute(
            "UPDATE permission_approvals
             SET status = ?1, resolved_at = ?2
             WHERE goal_id = ?3 AND status = 'pending'",
            params![status_str, now.to_rfc3339(), goal_id.to_string()],
        )?;
        Ok(updated)
    }

    /// Reads the persisted global trust profile and optional workspace override, returning
    /// the resolved effective profile (defaulting to [`TrustProfile::Strict`]).
    pub fn get_trust_profile(&self, workspace_id: Option<Uuid>) -> Result<TrustProfileState> {
        let guard = self.lock()?;
        let global_raw: Option<String> = guard
            .query_row(
                "SELECT profile FROM permission_trust_profiles WHERE scope_key = 'global'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let global_profile = match global_raw {
            Some(raw) => from_json_enum(&raw)?,
            None => TrustProfile::Strict,
        };

        let workspace_profile = if let Some(ws_id) = workspace_id {
            let ws_key = format!("workspace:{ws_id}");
            let ws_raw: Option<String> = guard
                .query_row(
                    "SELECT profile FROM permission_trust_profiles WHERE scope_key = ?1",
                    params![ws_key],
                    |r| r.get(0),
                )
                .optional()?;
            match ws_raw {
                Some(raw) => Some(from_json_enum(&raw)?),
                None => None,
            }
        } else {
            None
        };

        let effective_profile = workspace_profile.unwrap_or(global_profile);
        Ok(TrustProfileState {
            global_profile,
            workspace_profile,
            effective_profile,
        })
    }

    /// Sets or clears the trust profile for the global default (`workspace_id == None`) or a
    /// specific workspace (`workspace_id == Some(ws_id)`). Passing `profile == None` clears
    /// a workspace override (reverting to Global) or resets Global to `Strict`.
    pub fn set_trust_profile(
        &self,
        workspace_id: Option<Uuid>,
        profile: Option<TrustProfile>,
    ) -> Result<TrustProfileState> {
        let now = Utc::now();
        {
            let guard = self.lock()?;
            match (workspace_id, profile) {
                (None, Some(prof)) => {
                    let prof_str = to_json_enum(prof)?;
                    guard.execute(
                        "INSERT INTO permission_trust_profiles (scope_key, workspace_id, profile, updated_at)
                         VALUES ('global', NULL, ?1, ?2)
                         ON CONFLICT(scope_key) DO UPDATE SET
                            profile = excluded.profile,
                            updated_at = excluded.updated_at",
                        params![prof_str, now.to_rfc3339()],
                    )?;
                }
                (None, None) => {
                    guard.execute(
                        "DELETE FROM permission_trust_profiles WHERE scope_key = 'global'",
                        [],
                    )?;
                }
                (Some(ws_id), Some(prof)) => {
                    let ws_key = format!("workspace:{ws_id}");
                    let prof_str = to_json_enum(prof)?;
                    guard.execute(
                        "INSERT INTO permission_trust_profiles (scope_key, workspace_id, profile, updated_at)
                         VALUES (?1, ?2, ?3, ?4)
                         ON CONFLICT(scope_key) DO UPDATE SET
                            workspace_id = excluded.workspace_id,
                            profile = excluded.profile,
                            updated_at = excluded.updated_at",
                        params![ws_key, ws_id.to_string(), prof_str, now.to_rfc3339()],
                    )?;
                }
                (Some(ws_id), None) => {
                    let ws_key = format!("workspace:{ws_id}");
                    guard.execute(
                        "DELETE FROM permission_trust_profiles WHERE scope_key = ?1",
                        params![ws_key],
                    )?;
                }
            }
        }
        self.get_trust_profile(workspace_id)
    }
}

fn map_permission_rule_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PermissionRule> {
    let id_str: String = row.get(0)?;
    let scope_str: String = row.get(1)?;
    let ws_str: Option<String> = row.get(2)?;
    let matcher_json: String = row.get(3)?;
    let decision_str: String = row.get(4)?;
    let description: Option<String> = row.get(5)?;
    let created_str: String = row.get(6)?;
    let updated_str: String = row.get(7)?;

    let id = Uuid::parse_str(&id_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let scope: PermissionScopeLevel = from_json_enum(&scope_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let workspace_id = match ws_str {
        Some(s) if !s.trim().is_empty() => Some(Uuid::parse_str(&s).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(e))
        })?),
        _ => None,
    };
    let matcher: PermissionMatcher = serde_json::from_str(&matcher_json).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let decision: PermissionDecision = from_json_enum(&decision_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let created_at = DateTime::parse_from_rfc3339(&created_str)
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, Box::new(e))
        })?
        .with_timezone(&Utc);
    let updated_at = DateTime::parse_from_rfc3339(&updated_str)
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Text, Box::new(e))
        })?
        .with_timezone(&Utc);

    Ok(PermissionRule {
        id,
        scope,
        workspace_id,
        matcher,
        decision,
        description,
        created_at,
        updated_at,
    })
}

fn map_permission_approval_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PermissionApproval> {
    let id_str: String = row.get(0)?;
    let goal_str: String = row.get(1)?;
    let call_id: String = row.get(2)?;
    let tool_name: String = row.get(3)?;
    let args_json: String = row.get(4)?;
    let summary: String = row.get(5)?;
    let reason: String = row.get(6)?;
    let suggested_json: Option<String> = row.get(7)?;
    let status_str: String = row.get(8)?;
    let created_str: String = row.get(9)?;
    let resolved_str: Option<String> = row.get(10)?;

    let id = Uuid::parse_str(&id_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let goal_id = Uuid::parse_str(&goal_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let arguments = serde_json::from_str(&args_json).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let suggested_rule = match suggested_json {
        Some(s) if !s.trim().is_empty() => Some(serde_json::from_str(&s).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Text, Box::new(e))
        })?),
        _ => None,
    };
    let status: PermissionApprovalStatus = from_json_enum(&status_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let created_at = DateTime::parse_from_rfc3339(&created_str)
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(9, rusqlite::types::Type::Text, Box::new(e))
        })?
        .with_timezone(&Utc);
    let resolved_at = match resolved_str {
        Some(s) if !s.trim().is_empty() => Some(
            DateTime::parse_from_rfc3339(&s)
                .map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        10,
                        rusqlite::types::Type::Text,
                        Box::new(e),
                    )
                })?
                .with_timezone(&Utc),
        ),
        _ => None,
    };

    Ok(PermissionApproval {
        id,
        goal_id,
        call_id,
        tool_name,
        arguments,
        summary,
        reason,
        suggested_rule,
        status,
        created_at,
        resolved_at,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn permission_rules_and_approvals_crud_roundtrip() {
        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("demo", "/tmp/demo", "main")
            .unwrap();

        let global_rule = store
            .upsert_permission_rule(&PermissionRuleInput {
                id: None,
                scope: PermissionScopeLevel::Global,
                workspace_id: None,
                matcher: PermissionMatcher::Shell {
                    pattern: "cargo test *".into(),
                },
                decision: PermissionDecision::Allow,
                description: Some("Allow cargo test globally".into()),
            })
            .unwrap();

        let ws_rule = store
            .upsert_permission_rule(&PermissionRuleInput {
                id: None,
                scope: PermissionScopeLevel::Workspace,
                workspace_id: Some(ws.id),
                matcher: PermissionMatcher::Shell {
                    pattern: "npm run lint *".into(),
                },
                decision: PermissionDecision::Allow,
                description: None,
            })
            .unwrap();

        let combined = store.list_permission_rules(Some(ws.id)).unwrap();
        assert_eq!(combined.len(), 2);
        // Workspace rules are listed first.
        assert_eq!(combined[0].id, ws_rule.id);
        assert_eq!(combined[1].id, global_rule.id);

        assert!(store.delete_permission_rule(ws_rule.id).unwrap());
        assert_eq!(store.list_permission_rules(Some(ws.id)).unwrap().len(), 1);

        // Approval CRUD
        let goal = store
            .create_goal(Some(ws.id), "Test goal", "Run deploy", None)
            .unwrap();

        let approval = store
            .insert_permission_approval(
                goal.id,
                &PermissionApprovalInput {
                    call_id: "call_1".into(),
                    tool_name: "run_shell".into(),
                    arguments: json!({"command": "git push origin main"}),
                    summary: "run_shell: git push origin main".into(),
                    reason: "requires approval".into(),
                    suggested_rule: Some(PermissionMatcher::Shell {
                        pattern: "git push *".into(),
                    }),
                },
            )
            .unwrap();

        assert_eq!(
            store.list_pending_approval_goal_ids().unwrap(),
            vec![goal.id]
        );
        assert_eq!(store.list_permission_approvals(goal.id).unwrap().len(), 1);

        let resolved = store
            .resolve_permission_approval(approval.id, PermissionApprovalStatus::ApprovedOnce)
            .unwrap();
        assert_eq!(resolved.status, PermissionApprovalStatus::ApprovedOnce);
        assert!(resolved.resolved_at.is_some());
        assert!(store.list_pending_approval_goal_ids().unwrap().is_empty());
    }

    #[test]
    fn trust_profile_global_and_workspace_inheritance_roundtrip() {
        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("demo", "/tmp/demo", "main")
            .unwrap();

        // Defaults to Strict
        let initial = store.get_trust_profile(Some(ws.id)).unwrap();
        assert_eq!(initial.global_profile, TrustProfile::Strict);
        assert_eq!(initial.workspace_profile, None);
        assert_eq!(initial.effective_profile, TrustProfile::Strict);

        // Setting Global updates effective for inheriting workspaces
        let after_global = store
            .set_trust_profile(None, Some(TrustProfile::StandardDev))
            .unwrap();
        assert_eq!(after_global.global_profile, TrustProfile::StandardDev);
        let ws_inherited = store.get_trust_profile(Some(ws.id)).unwrap();
        assert_eq!(ws_inherited.global_profile, TrustProfile::StandardDev);
        assert_eq!(ws_inherited.workspace_profile, None);
        assert_eq!(ws_inherited.effective_profile, TrustProfile::StandardDev);

        // Setting workspace override takes precedence
        let ws_overridden = store
            .set_trust_profile(Some(ws.id), Some(TrustProfile::Trusted))
            .unwrap();
        assert_eq!(ws_overridden.global_profile, TrustProfile::StandardDev);
        assert_eq!(ws_overridden.workspace_profile, Some(TrustProfile::Trusted));
        assert_eq!(ws_overridden.effective_profile, TrustProfile::Trusted);

        // Changing Global must NOT overwrite an existing workspace override
        let _ = store
            .set_trust_profile(None, Some(TrustProfile::Strict))
            .unwrap();
        let ws_after_global = store.get_trust_profile(Some(ws.id)).unwrap();
        assert_eq!(ws_after_global.global_profile, TrustProfile::Strict);
        assert_eq!(
            ws_after_global.workspace_profile,
            Some(TrustProfile::Trusted)
        );
        assert_eq!(ws_after_global.effective_profile, TrustProfile::Trusted);

        // Clearing workspace override reverts to current Global
        let ws_reset = store.set_trust_profile(Some(ws.id), None).unwrap();
        assert_eq!(ws_reset.workspace_profile, None);
        assert_eq!(ws_reset.effective_profile, TrustProfile::Strict);
    }

    #[test]
    fn dismiss_pending_permission_approvals_clears_only_pending() {
        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("demo", "/tmp/demo", "main")
            .unwrap();
        let goal = store
            .create_goal(Some(ws.id), "Test", "Prompt", None)
            .unwrap();
        let a1 = store
            .insert_permission_approval(
                goal.id,
                &PermissionApprovalInput {
                    call_id: "call_1".into(),
                    tool_name: "run_shell".into(),
                    arguments: serde_json::json!({ "command": "echo hi" }),
                    summary: "run_shell: echo hi".into(),
                    reason: "needs approval".into(),
                    suggested_rule: None,
                },
            )
            .unwrap();
        let a2 = store
            .insert_permission_approval(
                goal.id,
                &PermissionApprovalInput {
                    call_id: "call_2".into(),
                    tool_name: "run_shell".into(),
                    arguments: serde_json::json!({ "command": "echo bye" }),
                    summary: "run_shell: echo bye".into(),
                    reason: "needs approval".into(),
                    suggested_rule: None,
                },
            )
            .unwrap();
        store
            .resolve_permission_approval(a1.id, PermissionApprovalStatus::ApprovedOnce)
            .unwrap();

        let dismissed = store.dismiss_pending_permission_approvals(goal.id).unwrap();
        assert_eq!(dismissed, 1);
        assert!(store.list_pending_approval_goal_ids().unwrap().is_empty());

        let all = store.list_permission_approvals(goal.id).unwrap();
        assert_eq!(
            all.iter().find(|a| a.id == a1.id).unwrap().status,
            PermissionApprovalStatus::ApprovedOnce
        );
        assert_eq!(
            all.iter().find(|a| a.id == a2.id).unwrap().status,
            PermissionApprovalStatus::Denied
        );
    }
}
