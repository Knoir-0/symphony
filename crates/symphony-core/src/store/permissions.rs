use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use rusqlite::{params, OptionalExtension};
use uuid::Uuid;

use crate::crypto::sha256_hex;
use crate::domain::NodeId;
use crate::error::{Result, SymphonyError};
use crate::permissions::{
    PermissionApproval, PermissionApprovalInput, PermissionApprovalStatus, PermissionDecision,
    PermissionMatcher, PermissionRule, PermissionRuleInput, PermissionRuleSyncRecord,
    PermissionScopeLevel, PermissionSyncBundle, PermissionSyncDigest, TrustProfile,
    TrustProfileState, TrustProfileSyncRecord,
};

use super::{from_json_enum, parse_dt, parse_uuid, to_json_enum, SymphonyStore};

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
                id, scope, workspace_id, matcher_json, decision, description, created_at, updated_at, deleted_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL)
             ON CONFLICT(id) DO UPDATE SET
                scope = excluded.scope,
                workspace_id = excluded.workspace_id,
                matcher_json = excluded.matcher_json,
                decision = excluded.decision,
                description = excluded.description,
                updated_at = excluded.updated_at,
                deleted_at = NULL",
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

    /// Fetches a single active (non-deleted) permission rule by ID.
    pub fn get_permission_rule(&self, rule_id: Uuid) -> Result<Option<PermissionRule>> {
        let guard = self.lock()?;
        let row = guard
            .query_row(
                "SELECT id, scope, workspace_id, matcher_json, decision, description, created_at, updated_at
                 FROM permission_rules
                 WHERE id = ?1 AND deleted_at IS NULL",
                params![rule_id.to_string()],
                map_permission_rule_row,
            )
            .optional()?;
        Ok(row)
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
                 WHERE deleted_at IS NULL
                   AND (scope = 'global' OR (scope = 'workspace' AND workspace_id = ?1))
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
                 WHERE deleted_at IS NULL AND scope = 'global'
                 ORDER BY created_at ASC",
            )?;
            let rows = stmt.query_map([], map_permission_rule_row)?;
            for row in rows {
                out.push(row?);
            }
        }
        Ok(out)
    }

    /// Soft-deletes a persisted permission rule by ID (recording a tombstone for mesh sync).
    /// Returns `true` if an active row was removed.
    pub fn delete_permission_rule(&self, rule_id: Uuid) -> Result<bool> {
        let now = Utc::now().to_rfc3339();
        let guard = self.lock()?;
        let changed = guard.execute(
            "UPDATE permission_rules
             SET deleted_at = ?2, updated_at = ?2
             WHERE id = ?1 AND deleted_at IS NULL",
            params![rule_id.to_string(), now],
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
                suggested_rule_json, status, created_at, resolved_at, subagent_id, subagent_role
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'pending', ?9, NULL, ?10, ?11)",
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
                input.subagent_id,
                input.subagent_role,
            ],
        )?;
        guard.execute(
            "UPDATE goals SET updated_at = ?1 WHERE id = ?2",
            params![now.to_rfc3339(), goal_id.to_string()],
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
            subagent_id: input.subagent_id.clone(),
            subagent_role: input.subagent_role.clone(),
        })
    }

    /// Fetches a single permission approval record by ID.
    pub fn get_permission_approval(&self, approval_id: Uuid) -> Result<Option<PermissionApproval>> {
        let guard = self.lock()?;
        let row = guard
            .query_row(
                "SELECT id, goal_id, call_id, tool_name, arguments_json, summary, reason,
                        suggested_rule_json, status, created_at, resolved_at, subagent_id, subagent_role
                 FROM permission_approvals
                 WHERE id = ?1",
                params![approval_id.to_string()],
                map_permission_approval_row,
            )
            .optional()?;
        Ok(row)
    }

    /// Lists permission approval requests for a goal (ordered chronologically).
    pub fn list_permission_approvals(&self, goal_id: Uuid) -> Result<Vec<PermissionApproval>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT id, goal_id, call_id, tool_name, arguments_json, summary, reason,
                    suggested_rule_json, status, created_at, resolved_at, subagent_id, subagent_role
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
                    suggested_rule_json, status, created_at, resolved_at, subagent_id, subagent_role
             FROM permission_approvals
             WHERE id = ?1",
            params![approval_id.to_string()],
            map_permission_approval_row,
        )?;
        guard.execute(
            "UPDATE goals SET updated_at = ?1 WHERE id = ?2",
            params![now.to_rfc3339(), rec.goal_id.to_string()],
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
        if updated > 0 {
            guard.execute(
                "UPDATE goals SET updated_at = ?1 WHERE id = ?2",
                params![now.to_rfc3339(), goal_id.to_string()],
            )?;
        }
        Ok(updated)
    }

    /// Reads the persisted global trust profile and optional workspace override, returning
    /// the resolved effective profile (defaulting to [`TrustProfile::Strict`]).
    pub fn get_trust_profile(&self, workspace_id: Option<Uuid>) -> Result<TrustProfileState> {
        let guard = self.lock()?;
        let global_raw: Option<String> = guard
            .query_row(
                "SELECT profile FROM permission_trust_profiles
                 WHERE scope_key = 'global' AND deleted_at IS NULL",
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
                    "SELECT profile FROM permission_trust_profiles
                     WHERE scope_key = ?1 AND deleted_at IS NULL",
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
        let now_str = now.to_rfc3339();
        {
            let guard = self.lock()?;
            match (workspace_id, profile) {
                (None, Some(prof)) => {
                    let prof_str = to_json_enum(prof)?;
                    guard.execute(
                        "INSERT INTO permission_trust_profiles (scope_key, workspace_id, profile, updated_at, deleted_at)
                         VALUES ('global', NULL, ?1, ?2, NULL)
                         ON CONFLICT(scope_key) DO UPDATE SET
                            profile = excluded.profile,
                            updated_at = excluded.updated_at,
                            deleted_at = NULL",
                        params![prof_str, &now_str],
                    )?;
                }
                (None, None) => {
                    let default_str = to_json_enum(TrustProfile::Strict)?;
                    guard.execute(
                        "INSERT INTO permission_trust_profiles (scope_key, workspace_id, profile, updated_at, deleted_at)
                         VALUES ('global', NULL, ?1, ?2, ?2)
                         ON CONFLICT(scope_key) DO UPDATE SET
                            profile = excluded.profile,
                            updated_at = excluded.updated_at,
                            deleted_at = excluded.deleted_at",
                        params![default_str, &now_str],
                    )?;
                }
                (Some(ws_id), Some(prof)) => {
                    let ws_key = format!("workspace:{ws_id}");
                    let prof_str = to_json_enum(prof)?;
                    guard.execute(
                        "INSERT INTO permission_trust_profiles (scope_key, workspace_id, profile, updated_at, deleted_at)
                         VALUES (?1, ?2, ?3, ?4, NULL)
                         ON CONFLICT(scope_key) DO UPDATE SET
                            workspace_id = excluded.workspace_id,
                            profile = excluded.profile,
                            updated_at = excluded.updated_at,
                            deleted_at = NULL",
                        params![ws_key, ws_id.to_string(), prof_str, &now_str],
                    )?;
                }
                (Some(ws_id), None) => {
                    let ws_key = format!("workspace:{ws_id}");
                    let default_str = to_json_enum(TrustProfile::Strict)?;
                    guard.execute(
                        "INSERT INTO permission_trust_profiles (scope_key, workspace_id, profile, updated_at, deleted_at)
                         VALUES (?1, ?2, ?3, ?4, ?4)
                         ON CONFLICT(scope_key) DO UPDATE SET
                            workspace_id = excluded.workspace_id,
                            updated_at = excluded.updated_at,
                            deleted_at = excluded.deleted_at",
                        params![ws_key, ws_id.to_string(), default_str, &now_str],
                    )?;
                }
            }
        }
        self.get_trust_profile(workspace_id)
    }

    /// Computes compact per-scope permission sync digests (`workspace_id == None` for Global,
    /// `Some(ws_id)` for each workspace that has rules or a trust profile record).
    pub fn list_permission_sync_digests(&self) -> Result<Vec<PermissionSyncDigest>> {
        let guard = self.lock()?;

        // Group entries by scope (`None` = global, `Some(ws_id)` = workspace).
        // Each entry is `(sort_key, updated_at, hash_line)`.
        type DigestEntry = (String, DateTime<Utc>, String);
        let mut grouped: BTreeMap<Option<Uuid>, Vec<DigestEntry>> = BTreeMap::new();

        {
            let mut stmt = guard.prepare(
                "SELECT id, scope, workspace_id, updated_at, deleted_at
                 FROM permission_rules
                 ORDER BY id ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                let id_str: String = row.get(0)?;
                let scope_str: String = row.get(1)?;
                let ws_str: Option<String> = row.get(2)?;
                let updated_str: String = row.get(3)?;
                let deleted_str: Option<String> = row.get(4)?;
                Ok((id_str, scope_str, ws_str, updated_str, deleted_str))
            })?;
            for row in rows {
                let (id_str, scope_str, ws_str, updated_str, deleted_str) = row?;
                let ws_id = if scope_str == "workspace" {
                    ws_str
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .map(parse_uuid)
                } else {
                    None
                };
                if scope_str == "workspace" && ws_id.is_none() {
                    continue;
                }
                let updated_at = parse_dt(&updated_str);
                let deleted_at = deleted_str.as_deref().map(parse_dt);
                let line = format!(
                    "rule\0{}\0{}\0{}\n",
                    id_str,
                    updated_at.to_rfc3339(),
                    deleted_at.map(|d| d.to_rfc3339()).unwrap_or_default()
                );
                grouped
                    .entry(ws_id)
                    .or_default()
                    .push((format!("r:{id_str}"), updated_at, line));
            }
        }

        {
            let mut stmt = guard.prepare(
                "SELECT scope_key, workspace_id, profile, updated_at, deleted_at
                 FROM permission_trust_profiles
                 ORDER BY scope_key ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                let scope_key: String = row.get(0)?;
                let ws_str: Option<String> = row.get(1)?;
                let profile: String = row.get(2)?;
                let updated_str: String = row.get(3)?;
                let deleted_str: Option<String> = row.get(4)?;
                Ok((scope_key, ws_str, profile, updated_str, deleted_str))
            })?;
            for row in rows {
                let (scope_key, ws_str, profile, updated_str, deleted_str) = row?;
                let ws_id = if scope_key == "global" {
                    None
                } else if let Some(s) = ws_str.as_deref().filter(|s| !s.trim().is_empty()) {
                    Some(parse_uuid(s))
                } else {
                    continue;
                };
                let updated_at = parse_dt(&updated_str);
                let deleted_at = deleted_str.as_deref().map(parse_dt);
                let line = format!(
                    "profile\0{}\0{}\0{}\0{}\n",
                    scope_key,
                    profile,
                    updated_at.to_rfc3339(),
                    deleted_at.map(|d| d.to_rfc3339()).unwrap_or_default()
                );
                grouped.entry(ws_id).or_default().push((
                    format!("p:{scope_key}"),
                    updated_at,
                    line,
                ));
            }
        }

        let mut digests = Vec::with_capacity(grouped.len());
        for (workspace_id, mut entries) in grouped {
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            let mut latest_updated_at = entries[0].1;
            let mut hash_input = String::new();
            for (_, updated_at, line) in &entries {
                if *updated_at > latest_updated_at {
                    latest_updated_at = *updated_at;
                }
                hash_input.push_str(line);
            }
            digests.push(PermissionSyncDigest {
                workspace_id,
                record_count: entries.len(),
                latest_updated_at,
                digest_hash: sha256_hex(hash_input.as_bytes()),
            });
        }
        Ok(digests)
    }

    /// Builds a self-contained [`PermissionSyncBundle`] for either Global (`workspace_id == None`)
    /// or a specific workspace (`workspace_id == Some(ws_id)`).
    pub fn get_permission_sync_bundle(
        &self,
        workspace_id: Option<Uuid>,
    ) -> Result<Option<PermissionSyncBundle>> {
        let workspace = match workspace_id {
            Some(ws_id) => self.get_workspace(ws_id)?,
            None => None,
        };

        let guard = self.lock()?;
        let mut rules = Vec::new();
        if let Some(ws_id) = workspace_id {
            let mut stmt = guard.prepare(
                "SELECT id, scope, workspace_id, matcher_json, decision, description,
                        created_at, updated_at, deleted_at
                 FROM permission_rules
                 WHERE scope = 'workspace' AND workspace_id = ?1
                 ORDER BY id ASC",
            )?;
            let rows = stmt.query_map(params![ws_id.to_string()], map_permission_rule_sync_row)?;
            for row in rows {
                rules.push(row?);
            }
        } else {
            let mut stmt = guard.prepare(
                "SELECT id, scope, workspace_id, matcher_json, decision, description,
                        created_at, updated_at, deleted_at
                 FROM permission_rules
                 WHERE scope = 'global'
                 ORDER BY id ASC",
            )?;
            let rows = stmt.query_map([], map_permission_rule_sync_row)?;
            for row in rows {
                rules.push(row?);
            }
        }

        let scope_key = match workspace_id {
            Some(ws_id) => format!("workspace:{ws_id}"),
            None => "global".to_string(),
        };
        let trust_profile = guard
            .query_row(
                "SELECT scope_key, workspace_id, profile, updated_at, deleted_at
                 FROM permission_trust_profiles
                 WHERE scope_key = ?1",
                params![scope_key],
                map_trust_profile_sync_row,
            )
            .optional()?;

        if workspace.is_none() && rules.is_empty() && trust_profile.is_none() {
            return Ok(None);
        }

        Ok(Some(PermissionSyncBundle {
            workspace_id,
            workspace,
            rules,
            trust_profile,
        }))
    }

    /// Merges a remote [`PermissionSyncBundle`] into local SQLite using Last-Write-Wins by
    /// `updated_at` (with soft-delete tombstones).
    ///
    /// For workspace-scoped bundles (`bundle.workspace_id == Some(ws_id)`), enforces strict
    /// **workspace owner-only** authority: `sender_node_id` must match the workspace's
    /// `owner_node_id`, and a remote peer can never overwrite a locally owned workspace.
    ///
    /// For global bundles (`bundle.workspace_id == None`), merges bidirectionally via LWW.
    /// Returns the number of local rows inserted or updated.
    pub fn merge_remote_permissions(
        &self,
        bundle: &PermissionSyncBundle,
        sender_node_id: Option<&NodeId>,
        local_node_id: Option<&NodeId>,
    ) -> Result<usize> {
        if let Some(ws_id) = bundle.workspace_id {
            let sender = sender_node_id.ok_or_else(|| {
                SymphonyError::Validation(
                    "workspace permission sync requires an authenticated sender node_id".into(),
                )
            })?;

            let existing_ws = self.get_workspace(ws_id)?;
            if let Some(ref local_ws) = existing_ws {
                // Never allow a remote peer to overwrite permissions for a locally owned workspace.
                let owned_locally = match (&local_ws.owner_node_id, local_node_id) {
                    (None, _) => true,
                    (Some(owner), Some(local)) => owner == local,
                    _ => false,
                };
                if owned_locally {
                    return Err(SymphonyError::Validation(format!(
                        "refusing remote permission update for locally owned workspace {ws_id}"
                    )));
                }
                if local_ws.owner_node_id.as_ref() != Some(sender) {
                    return Err(SymphonyError::Validation(format!(
                        "only the workspace owner can push permissions for workspace {ws_id}"
                    )));
                }
            } else if let Some(ref remote_ws) = bundle.workspace {
                if remote_ws.id != ws_id {
                    return Err(SymphonyError::Validation(
                        "bundle workspace metadata does not match bundle workspace_id".into(),
                    ));
                }
                if remote_ws.owner_node_id.as_ref() != Some(sender) {
                    return Err(SymphonyError::Validation(format!(
                        "only the workspace owner can push permissions for workspace {ws_id}"
                    )));
                }
                if local_node_id.is_some_and(|local| local == sender) {
                    return Err(SymphonyError::Validation(format!(
                        "refusing remote permission update spoofing local node for workspace {ws_id}"
                    )));
                }
                let _ = self.upsert_workspace_record(remote_ws);
            } else {
                return Err(SymphonyError::Validation(format!(
                    "cannot verify owner for unknown workspace {ws_id}"
                )));
            }

            if self.get_workspace(ws_id)?.is_none() {
                return Ok(0);
            }
        }

        if bundle.rules.is_empty() && bundle.trust_profile.is_none() {
            return Ok(0);
        }

        let expected_scope = if bundle.workspace_id.is_some() {
            PermissionScopeLevel::Workspace
        } else {
            PermissionScopeLevel::Global
        };
        let expected_scope_key = match bundle.workspace_id {
            Some(ws_id) => format!("workspace:{ws_id}"),
            None => "global".to_string(),
        };

        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        let mut merged = 0usize;

        for rec in &bundle.rules {
            if rec.scope != expected_scope || rec.workspace_id != bundle.workspace_id {
                continue;
            }
            let existing_updated: Option<DateTime<Utc>> = tx
                .query_row(
                    "SELECT updated_at FROM permission_rules WHERE id = ?1",
                    params![rec.id.to_string()],
                    |row| Ok(parse_dt(&row.get::<_, String>(0)?)),
                )
                .optional()?;

            let should_apply = match existing_updated {
                None => true,
                Some(local_ts) => rec.updated_at > local_ts,
            };

            if should_apply {
                let scope_str = to_json_enum(rec.scope)?;
                let decision_str = to_json_enum(rec.decision)?;
                let matcher_json = serde_json::to_string(&rec.matcher)?;
                let ws_str = rec.workspace_id.map(|w| w.to_string());
                let desc = rec
                    .description
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                let deleted_str = rec.deleted_at.map(|dt| dt.to_rfc3339());

                tx.execute(
                    "INSERT INTO permission_rules (
                        id, scope, workspace_id, matcher_json, decision, description,
                        created_at, updated_at, deleted_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                     ON CONFLICT(id) DO UPDATE SET
                        scope = excluded.scope,
                        workspace_id = excluded.workspace_id,
                        matcher_json = excluded.matcher_json,
                        decision = excluded.decision,
                        description = excluded.description,
                        updated_at = excluded.updated_at,
                        deleted_at = excluded.deleted_at",
                    params![
                        rec.id.to_string(),
                        scope_str,
                        ws_str,
                        matcher_json,
                        decision_str,
                        desc,
                        rec.created_at.to_rfc3339(),
                        rec.updated_at.to_rfc3339(),
                        deleted_str,
                    ],
                )?;
                merged += 1;
            }
        }

        if let Some(ref tp) = bundle.trust_profile {
            if tp.scope_key == expected_scope_key && tp.workspace_id == bundle.workspace_id {
                let existing_updated: Option<DateTime<Utc>> = tx
                    .query_row(
                        "SELECT updated_at FROM permission_trust_profiles WHERE scope_key = ?1",
                        params![&tp.scope_key],
                        |row| Ok(parse_dt(&row.get::<_, String>(0)?)),
                    )
                    .optional()?;

                let should_apply = match existing_updated {
                    None => true,
                    Some(local_ts) => tp.updated_at > local_ts,
                };

                if should_apply {
                    let prof_str = to_json_enum(tp.profile)?;
                    let ws_str = tp.workspace_id.map(|w| w.to_string());
                    let deleted_str = tp.deleted_at.map(|dt| dt.to_rfc3339());
                    tx.execute(
                        "INSERT INTO permission_trust_profiles (
                            scope_key, workspace_id, profile, updated_at, deleted_at
                         ) VALUES (?1, ?2, ?3, ?4, ?5)
                         ON CONFLICT(scope_key) DO UPDATE SET
                            workspace_id = excluded.workspace_id,
                            profile = excluded.profile,
                            updated_at = excluded.updated_at,
                            deleted_at = excluded.deleted_at",
                        params![
                            &tp.scope_key,
                            ws_str,
                            prof_str,
                            tp.updated_at.to_rfc3339(),
                            deleted_str,
                        ],
                    )?;
                    merged += 1;
                }
            }
        }

        tx.commit()?;
        Ok(merged)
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

fn map_permission_rule_sync_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<PermissionRuleSyncRecord> {
    let base = map_permission_rule_row(row)?;
    let deleted_str: Option<String> = row.get(8)?;
    let deleted_at = match deleted_str {
        Some(s) if !s.trim().is_empty() => Some(
            DateTime::parse_from_rfc3339(&s)
                .map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        8,
                        rusqlite::types::Type::Text,
                        Box::new(e),
                    )
                })?
                .with_timezone(&Utc),
        ),
        _ => None,
    };
    Ok(PermissionRuleSyncRecord {
        id: base.id,
        scope: base.scope,
        workspace_id: base.workspace_id,
        matcher: base.matcher,
        decision: base.decision,
        description: base.description,
        created_at: base.created_at,
        updated_at: base.updated_at,
        deleted_at,
    })
}

fn map_trust_profile_sync_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TrustProfileSyncRecord> {
    let scope_key: String = row.get(0)?;
    let ws_str: Option<String> = row.get(1)?;
    let profile_str: String = row.get(2)?;
    let updated_str: String = row.get(3)?;
    let deleted_str: Option<String> = row.get(4)?;

    let workspace_id = match ws_str {
        Some(s) if !s.trim().is_empty() => Some(Uuid::parse_str(&s).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(e))
        })?),
        _ => None,
    };
    let profile: TrustProfile = from_json_enum(&profile_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let updated_at = DateTime::parse_from_rfc3339(&updated_str)
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(e))
        })?
        .with_timezone(&Utc);
    let deleted_at = match deleted_str {
        Some(s) if !s.trim().is_empty() => Some(
            DateTime::parse_from_rfc3339(&s)
                .map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        4,
                        rusqlite::types::Type::Text,
                        Box::new(e),
                    )
                })?
                .with_timezone(&Utc),
        ),
        _ => None,
    };

    Ok(TrustProfileSyncRecord {
        scope_key,
        workspace_id,
        profile,
        updated_at,
        deleted_at,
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
    let subagent_id: Option<String> = row.get(11).unwrap_or(None);
    let subagent_role: Option<String> = row.get(12).unwrap_or(None);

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
        subagent_id,
        subagent_role,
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
                matcher: PermissionMatcher::Web {
                    actions: vec![crate::permissions::WebAction::Fetch],
                    domain_glob: Some("docs.rs".into()),
                },
                decision: PermissionDecision::Allow,
                description: Some("Allow docs.rs globally".into()),
            })
            .unwrap();

        let ws_rule = store
            .upsert_permission_rule(&PermissionRuleInput {
                id: None,
                scope: PermissionScopeLevel::Workspace,
                workspace_id: Some(ws.id),
                matcher: PermissionMatcher::File {
                    actions: vec![crate::permissions::FileAction::Delete],
                    glob: "tmp/**".into(),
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
                    tool_name: "web".into(),
                    arguments: json!({"action": "fetch", "url": "https://example.com"}),
                    summary: "web fetch: https://example.com".into(),
                    reason: "requires approval".into(),
                    suggested_rule: Some(PermissionMatcher::Web {
                        actions: vec![crate::permissions::WebAction::Fetch],
                        domain_glob: Some("example.com".into()),
                    }),
                    subagent_id: None,
                    subagent_role: None,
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

        // Subagent-tagged approval round-trip
        let sa_approval = store
            .insert_permission_approval(
                goal.id,
                &PermissionApprovalInput {
                    call_id: "call_sa_1".into(),
                    tool_name: "run_command".into(),
                    arguments: json!({"argv": ["cargo", "test"]}),
                    summary: "run_command: cargo test".into(),
                    reason: "requires approval".into(),
                    suggested_rule: None,
                    subagent_id: Some("sa-abc12345".into()),
                    subagent_role: Some("test-writer".into()),
                },
            )
            .unwrap();
        assert_eq!(sa_approval.subagent_id.as_deref(), Some("sa-abc12345"));
        assert_eq!(sa_approval.subagent_role.as_deref(), Some("test-writer"));
        let fetched_sa = store
            .get_permission_approval(sa_approval.id)
            .unwrap()
            .unwrap();
        assert_eq!(fetched_sa.subagent_id.as_deref(), Some("sa-abc12345"));
        assert_eq!(fetched_sa.subagent_role.as_deref(), Some("test-writer"));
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
                    tool_name: "web".into(),
                    arguments: serde_json::json!({ "action": "fetch", "url": "https://a.example" }),
                    summary: "web fetch: https://a.example".into(),
                    reason: "needs approval".into(),
                    suggested_rule: None,
                    subagent_id: None,
                    subagent_role: None,
                },
            )
            .unwrap();
        let a2 = store
            .insert_permission_approval(
                goal.id,
                &PermissionApprovalInput {
                    call_id: "call_2".into(),
                    tool_name: "web".into(),
                    arguments: serde_json::json!({ "action": "fetch", "url": "https://b.example" }),
                    summary: "web fetch: https://b.example".into(),
                    reason: "needs approval".into(),
                    suggested_rule: None,
                    subagent_id: None,
                    subagent_role: None,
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

    #[test]
    fn permission_sync_merge_lww_tombstones_and_owner_enforcement() {
        let store_a = SymphonyStore::open_in_memory().unwrap();
        let store_b = SymphonyStore::open_in_memory().unwrap();
        let owner_a = NodeId::new("node-owner-a").unwrap();
        let peer_b = NodeId::new("node-peer-b").unwrap();
        let rogue_c = NodeId::new("node-rogue-c").unwrap();

        let mut ws = store_a
            .register_workspace("sync-proj", "/tmp/sync-proj", "main")
            .unwrap();
        ws.owner_node_id = Some(owner_a.clone());
        ws.owner_display_name = Some("MacBook".into());
        store_a.upsert_workspace_record(&ws).unwrap();

        // Owner A creates workspace rule + override + global rule + global profile
        let ws_rule = store_a
            .upsert_permission_rule(&PermissionRuleInput {
                id: None,
                scope: PermissionScopeLevel::Workspace,
                workspace_id: Some(ws.id),
                matcher: PermissionMatcher::File {
                    actions: vec![crate::permissions::FileAction::Delete],
                    glob: "tmp/**".into(),
                },
                decision: PermissionDecision::Allow,
                description: Some("Allow deleting tmp files".into()),
            })
            .unwrap();
        store_a
            .set_trust_profile(Some(ws.id), Some(TrustProfile::Trusted))
            .unwrap();
        let global_rule = store_a
            .upsert_permission_rule(&PermissionRuleInput {
                id: None,
                scope: PermissionScopeLevel::Global,
                workspace_id: None,
                matcher: PermissionMatcher::Web {
                    actions: vec![crate::permissions::WebAction::Search],
                    domain_glob: None,
                },
                decision: PermissionDecision::Allow,
                description: None,
            })
            .unwrap();
        store_a
            .set_trust_profile(None, Some(TrustProfile::StandardDev))
            .unwrap();

        // Peer B merges Owner A's workspace bundle -> succeeds
        let ws_bundle = store_a
            .get_permission_sync_bundle(Some(ws.id))
            .unwrap()
            .unwrap();
        assert_eq!(
            store_b
                .merge_remote_permissions(&ws_bundle, Some(&owner_a), Some(&peer_b))
                .unwrap(),
            2
        );
        assert_eq!(store_b.list_permission_rules(Some(ws.id)).unwrap().len(), 1);
        assert_eq!(
            store_b
                .get_trust_profile(Some(ws.id))
                .unwrap()
                .workspace_profile,
            Some(TrustProfile::Trusted)
        );

        // Unauthorized sender (rogue_c) cannot push workspace permissions to Peer B
        assert!(store_b
            .merge_remote_permissions(&ws_bundle, Some(&rogue_c), Some(&peer_b))
            .is_err());

        // Remote peer cannot overwrite Owner A's own workspace permissions
        assert!(store_a
            .merge_remote_permissions(&ws_bundle, Some(&peer_b), Some(&owner_a))
            .is_err());

        // Global bundle syncs bidirectionally
        let global_bundle = store_a.get_permission_sync_bundle(None).unwrap().unwrap();
        assert_eq!(
            store_b
                .merge_remote_permissions(&global_bundle, Some(&owner_a), Some(&peer_b))
                .unwrap(),
            2
        );
        assert_eq!(store_b.list_permission_rules(None).unwrap().len(), 1);
        assert_eq!(
            store_b.get_trust_profile(None).unwrap().global_profile,
            TrustProfile::StandardDev
        );

        // Soft-delete workspace rule & reset workspace profile on Owner A -> tombstones propagate
        assert!(store_a.delete_permission_rule(ws_rule.id).unwrap());
        store_a.set_trust_profile(Some(ws.id), None).unwrap();
        let ws_tombstone_bundle = store_a
            .get_permission_sync_bundle(Some(ws.id))
            .unwrap()
            .unwrap();
        assert_eq!(
            store_b
                .merge_remote_permissions(&ws_tombstone_bundle, Some(&owner_a), Some(&peer_b))
                .unwrap(),
            2
        );
        // Only the global rule remains when listing for ws.id on Peer B
        let remaining = store_b.list_permission_rules(Some(ws.id)).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, global_rule.id);
        assert_eq!(
            store_b
                .get_trust_profile(Some(ws.id))
                .unwrap()
                .workspace_profile,
            None
        );
    }
}
