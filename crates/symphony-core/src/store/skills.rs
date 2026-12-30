use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use rusqlite::{params, OptionalExtension};
use uuid::Uuid;

use crate::crypto::sha256_hex;
use crate::domain::{
    McpServerRecord, NodeId, ToolInvocationRecord, WorkspaceMemory, WorkspaceMemorySyncBundle,
    WorkspaceMemorySyncDigest, WorkspaceMemorySyncRecord,
};
use crate::error::{Result, SymphonyError};

use super::{parse_dt, parse_uuid, SymphonyStore};

/// Normalizes a virtual workspace memory path (e.g. `"/plans//auth.md/"` -> `"plans/auth.md"`).
///
/// Backwards-compatible with legacy flat keys (`"build-cmd"` -> `"build-cmd"`). Rejects empty
/// paths, control characters, and `.` / `..` traversal segments.
pub fn normalize_memory_path(raw: &str) -> std::result::Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("memory path must not be empty".to_string());
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err("memory path must not contain control characters".to_string());
    }
    let unified = trimmed.replace('\\', "/");
    let mut segments: Vec<&str> = Vec::new();
    for seg in unified.split('/') {
        let seg = seg.trim();
        if seg.is_empty() {
            continue;
        }
        if seg == "." || seg == ".." {
            return Err("memory path must not contain '.' or '..' segments".to_string());
        }
        segments.push(seg);
    }
    if segments.is_empty() {
        return Err("memory path must not be empty".to_string());
    }
    Ok(segments.join("/"))
}

/// Normalizes a folder prefix for `memories` `list`/`search` scoping.
///
/// Returns `Ok(None)` for empty, `"."`, or `"/"` (root scope), or `Ok(Some(normalized))`
/// otherwise.
pub fn normalize_memory_prefix(raw: &str) -> std::result::Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == "/" || trimmed == "\\" {
        return Ok(None);
    }
    normalize_memory_path(trimmed).map(Some)
}

/// Returns true when `key` equals `prefix` or lies inside the virtual directory `prefix/`.
pub fn memory_path_matches_prefix(key: &str, prefix: &str) -> bool {
    key == prefix
        || (key.len() > prefix.len()
            && key.as_bytes()[prefix.len()] == b'/'
            && key.starts_with(prefix))
}

impl SymphonyStore {
    /// Persists an audited record of an agent tool invocation for UI traces and debugging.
    #[allow(clippy::too_many_arguments)]
    pub fn record_tool_invocation(
        &self,
        goal_id: Uuid,
        task_id: Option<Uuid>,
        tool_name: &str,
        arguments_json: &str,
        output_preview: &str,
        success: bool,
        duration_ms: u64,
    ) -> Result<ToolInvocationRecord> {
        let preview_cap = if tool_name == "delegate_subtasks" {
            32_000
        } else {
            4_000
        };
        let rec = ToolInvocationRecord {
            id: Uuid::now_v7(),
            goal_id,
            task_id,
            tool_name: tool_name.to_string(),
            arguments_json: arguments_json.to_string(),
            output_preview: output_preview.chars().take(preview_cap).collect(),
            success,
            duration_ms,
            created_at: Utc::now(),
        };
        let guard = self.lock()?;
        guard.execute(
            "INSERT INTO tool_invocations (
                id, goal_id, task_id, tool_name, arguments_json, output_preview,
                success, duration_ms, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                rec.id.to_string(),
                rec.goal_id.to_string(),
                rec.task_id.map(|u| u.to_string()),
                &rec.tool_name,
                &rec.arguments_json,
                &rec.output_preview,
                if rec.success { 1i64 } else { 0i64 },
                rec.duration_ms as i64,
                rec.created_at.to_rfc3339(),
            ],
        )?;
        let _ = guard.execute(
            "UPDATE goals SET updated_at = ?2 WHERE id = ?1",
            params![rec.goal_id.to_string(), rec.created_at.to_rfc3339()],
        );
        Ok(rec)
    }

    pub fn list_tool_invocations_for_goal(
        &self,
        goal_id: Uuid,
    ) -> Result<Vec<ToolInvocationRecord>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT id, goal_id, task_id, tool_name, arguments_json, output_preview,
                    success, duration_ms, created_at
             FROM tool_invocations
             WHERE goal_id = ?1
             ORDER BY created_at ASC",
        )?;
        let rows = stmt
            .query_map(params![goal_id.to_string()], |row| {
                Ok(ToolInvocationRecord {
                    id: parse_uuid(&row.get::<_, String>(0)?),
                    goal_id: parse_uuid(&row.get::<_, String>(1)?),
                    task_id: row.get::<_, Option<String>>(2)?.as_deref().map(parse_uuid),
                    tool_name: row.get(3)?,
                    arguments_json: row.get(4)?,
                    output_preview: row.get(5)?,
                    success: row.get::<_, i64>(6)? != 0,
                    duration_ms: row.get::<_, i64>(7)?.max(0) as u64,
                    created_at: parse_dt(&row.get::<_, String>(8)?),
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Saves or updates a workspace memory note keyed by `(workspace_id, key)`.
    pub fn upsert_workspace_memory(
        &self,
        workspace_id: Uuid,
        key: &str,
        content: &str,
        tags: Vec<String>,
    ) -> Result<WorkspaceMemory> {
        let now = Utc::now();
        let trimmed_key = normalize_memory_path(key).map_err(SymphonyError::Validation)?;
        let trimmed_content = content.trim().to_string();
        let tags_json = serde_json::to_string(&tags)?;
        let guard = self.lock()?;
        let new_id = Uuid::now_v7();
        guard.execute(
            "INSERT INTO workspace_memories (id, workspace_id, key, content, tags_json, updated_at, deleted_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)
             ON CONFLICT(workspace_id, key) DO UPDATE SET
                content = excluded.content,
                tags_json = excluded.tags_json,
                updated_at = excluded.updated_at,
                deleted_at = NULL",
            params![
                new_id.to_string(),
                workspace_id.to_string(),
                &trimmed_key,
                &trimmed_content,
                tags_json,
                now.to_rfc3339(),
            ],
        )?;
        let stored_id: Uuid = guard
            .query_row(
                "SELECT id FROM workspace_memories WHERE workspace_id = ?1 AND key = ?2",
                params![workspace_id.to_string(), &trimmed_key],
                |row| Ok(parse_uuid(&row.get::<_, String>(0)?)),
            )
            .unwrap_or(new_id);
        Ok(WorkspaceMemory {
            id: stored_id,
            workspace_id,
            key: trimmed_key,
            content: trimmed_content,
            tags,
            updated_at: now,
        })
    }

    pub fn get_workspace_memory_by_key(
        &self,
        workspace_id: Uuid,
        key: &str,
    ) -> Result<Option<WorkspaceMemory>> {
        let lookup_key = match normalize_memory_path(key) {
            Ok(k) => k,
            Err(_) => return Ok(None),
        };
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT id, workspace_id, key, content, tags_json, updated_at
             FROM workspace_memories
             WHERE workspace_id = ?1 AND key = ?2 AND deleted_at IS NULL",
        )?;
        let row = stmt
            .query_row(params![workspace_id.to_string(), &lookup_key], |row| {
                let tags_s: String = row.get(4)?;
                Ok(WorkspaceMemory {
                    id: parse_uuid(&row.get::<_, String>(0)?),
                    workspace_id: parse_uuid(&row.get::<_, String>(1)?),
                    key: row.get(2)?,
                    content: row.get(3)?,
                    tags: serde_json::from_str(&tags_s).unwrap_or_default(),
                    updated_at: parse_dt(&row.get::<_, String>(5)?),
                })
            })
            .optional()?;
        Ok(row)
    }

    pub fn list_workspace_memories(
        &self,
        workspace_id: Uuid,
        query: Option<&str>,
    ) -> Result<Vec<WorkspaceMemory>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT id, workspace_id, key, content, tags_json, updated_at
             FROM workspace_memories
             WHERE workspace_id = ?1 AND deleted_at IS NULL
             ORDER BY updated_at DESC",
        )?;
        let mut rows = stmt
            .query_map(params![workspace_id.to_string()], |row| {
                let tags_s: String = row.get(4)?;
                Ok(WorkspaceMemory {
                    id: parse_uuid(&row.get::<_, String>(0)?),
                    workspace_id: parse_uuid(&row.get::<_, String>(1)?),
                    key: row.get(2)?,
                    content: row.get(3)?,
                    tags: serde_json::from_str(&tags_s).unwrap_or_default(),
                    updated_at: parse_dt(&row.get::<_, String>(5)?),
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        if let Some(q) = query.map(str::trim).filter(|s| !s.is_empty()) {
            let ql = q.to_ascii_lowercase();
            rows.retain(|m| {
                m.key.to_ascii_lowercase().contains(&ql)
                    || m.content.to_ascii_lowercase().contains(&ql)
                    || m.tags.iter().any(|t| t.to_ascii_lowercase().contains(&ql))
            });
        }
        Ok(rows)
    }

    pub fn delete_workspace_memory(&self, memory_id: Uuid) -> Result<bool> {
        let now = Utc::now().to_rfc3339();
        let guard = self.lock()?;
        let affected = guard.execute(
            "UPDATE workspace_memories
             SET deleted_at = ?2, updated_at = ?2
             WHERE id = ?1 AND deleted_at IS NULL",
            params![memory_id.to_string(), now],
        )?;
        Ok(affected > 0)
    }

    pub fn delete_workspace_memory_by_key(&self, workspace_id: Uuid, key: &str) -> Result<bool> {
        let lookup_key = match normalize_memory_path(key) {
            Ok(k) => k,
            Err(_) => return Ok(false),
        };
        let now = Utc::now().to_rfc3339();
        let guard = self.lock()?;
        let affected = guard.execute(
            "UPDATE workspace_memories
             SET deleted_at = ?3, updated_at = ?3
             WHERE workspace_id = ?1 AND key = ?2 AND deleted_at IS NULL",
            params![workspace_id.to_string(), &lookup_key, now],
        )?;
        Ok(affected > 0)
    }

    /// Atomically moves/renames a workspace memory file from `from_key` to `to_key`.
    ///
    /// Soft-deletes the source key and upserts the destination key within a single SQLite
    /// transaction so mesh replication propagates the rename cleanly via tombstone + upsert.
    /// Returns `Ok(None)` if `from_key` does not exist.
    pub fn move_workspace_memory(
        &self,
        workspace_id: Uuid,
        from_key: &str,
        to_key: &str,
    ) -> Result<Option<WorkspaceMemory>> {
        let from_norm = normalize_memory_path(from_key).map_err(SymphonyError::Validation)?;
        let to_norm = normalize_memory_path(to_key).map_err(SymphonyError::Validation)?;
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let ws_s = workspace_id.to_string();

        let mut guard = self.lock()?;
        let tx = guard.transaction()?;

        let existing: Option<WorkspaceMemory> = tx
            .query_row(
                "SELECT id, workspace_id, key, content, tags_json, updated_at
                 FROM workspace_memories
                 WHERE workspace_id = ?1 AND key = ?2 AND deleted_at IS NULL",
                params![&ws_s, &from_norm],
                |row| {
                    let tags_s: String = row.get(4)?;
                    Ok(WorkspaceMemory {
                        id: parse_uuid(&row.get::<_, String>(0)?),
                        workspace_id: parse_uuid(&row.get::<_, String>(1)?),
                        key: row.get(2)?,
                        content: row.get(3)?,
                        tags: serde_json::from_str(&tags_s).unwrap_or_default(),
                        updated_at: parse_dt(&row.get::<_, String>(5)?),
                    })
                },
            )
            .optional()?;

        let Some(existing) = existing else {
            return Ok(None);
        };

        if from_norm == to_norm {
            return Ok(Some(existing));
        }

        let tags_json = serde_json::to_string(&existing.tags)?;
        let new_id = Uuid::now_v7();
        tx.execute(
            "INSERT INTO workspace_memories (id, workspace_id, key, content, tags_json, updated_at, deleted_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)
             ON CONFLICT(workspace_id, key) DO UPDATE SET
                content = excluded.content,
                tags_json = excluded.tags_json,
                updated_at = excluded.updated_at,
                deleted_at = NULL",
            params![
                new_id.to_string(),
                &ws_s,
                &to_norm,
                &existing.content,
                &tags_json,
                &now_s,
            ],
        )?;
        tx.execute(
            "UPDATE workspace_memories
             SET deleted_at = ?3, updated_at = ?3
             WHERE workspace_id = ?1 AND key = ?2 AND deleted_at IS NULL",
            params![&ws_s, &from_norm, &now_s],
        )?;

        let stored_id: Uuid = tx
            .query_row(
                "SELECT id FROM workspace_memories WHERE workspace_id = ?1 AND key = ?2",
                params![&ws_s, &to_norm],
                |row| Ok(parse_uuid(&row.get::<_, String>(0)?)),
            )
            .unwrap_or(new_id);

        tx.commit()?;

        Ok(Some(WorkspaceMemory {
            id: stored_id,
            workspace_id,
            key: to_norm,
            content: existing.content,
            tags: existing.tags,
            updated_at: now,
        }))
    }

    /// Atomically copies a workspace memory file from `from_key` to `to_key`, leaving `from_key`
    /// intact. Returns `Ok(None)` if `from_key` does not exist.
    pub fn copy_workspace_memory(
        &self,
        workspace_id: Uuid,
        from_key: &str,
        to_key: &str,
    ) -> Result<Option<WorkspaceMemory>> {
        let from_norm = normalize_memory_path(from_key).map_err(SymphonyError::Validation)?;
        let to_norm = normalize_memory_path(to_key).map_err(SymphonyError::Validation)?;
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let ws_s = workspace_id.to_string();

        let mut guard = self.lock()?;
        let tx = guard.transaction()?;

        let existing: Option<WorkspaceMemory> = tx
            .query_row(
                "SELECT id, workspace_id, key, content, tags_json, updated_at
                 FROM workspace_memories
                 WHERE workspace_id = ?1 AND key = ?2 AND deleted_at IS NULL",
                params![&ws_s, &from_norm],
                |row| {
                    let tags_s: String = row.get(4)?;
                    Ok(WorkspaceMemory {
                        id: parse_uuid(&row.get::<_, String>(0)?),
                        workspace_id: parse_uuid(&row.get::<_, String>(1)?),
                        key: row.get(2)?,
                        content: row.get(3)?,
                        tags: serde_json::from_str(&tags_s).unwrap_or_default(),
                        updated_at: parse_dt(&row.get::<_, String>(5)?),
                    })
                },
            )
            .optional()?;

        let Some(existing) = existing else {
            return Ok(None);
        };

        if from_norm == to_norm {
            return Ok(Some(existing));
        }

        let tags_json = serde_json::to_string(&existing.tags)?;
        let new_id = Uuid::now_v7();
        tx.execute(
            "INSERT INTO workspace_memories (id, workspace_id, key, content, tags_json, updated_at, deleted_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)
             ON CONFLICT(workspace_id, key) DO UPDATE SET
                content = excluded.content,
                tags_json = excluded.tags_json,
                updated_at = excluded.updated_at,
                deleted_at = NULL",
            params![
                new_id.to_string(),
                &ws_s,
                &to_norm,
                &existing.content,
                &tags_json,
                &now_s,
            ],
        )?;

        let stored_id: Uuid = tx
            .query_row(
                "SELECT id FROM workspace_memories WHERE workspace_id = ?1 AND key = ?2",
                params![&ws_s, &to_norm],
                |row| Ok(parse_uuid(&row.get::<_, String>(0)?)),
            )
            .unwrap_or(new_id);

        tx.commit()?;

        Ok(Some(WorkspaceMemory {
            id: stored_id,
            workspace_id,
            key: to_norm,
            content: existing.content,
            tags: existing.tags,
            updated_at: now,
        }))
    }

    pub fn clear_workspace_memories(&self, workspace_id: Uuid) -> Result<usize> {
        let now = Utc::now().to_rfc3339();
        let guard = self.lock()?;
        let affected = guard.execute(
            "UPDATE workspace_memories
             SET deleted_at = ?2, updated_at = ?2
             WHERE workspace_id = ?1 AND deleted_at IS NULL",
            params![workspace_id.to_string(), now],
        )?;
        Ok(affected)
    }

    /// Computes compact per-workspace memory sync digests (covering both live notes and tombstones).
    pub fn list_workspace_memory_digests(&self) -> Result<Vec<WorkspaceMemorySyncDigest>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT workspace_id, key, updated_at, deleted_at
             FROM workspace_memories
             ORDER BY workspace_id ASC, key ASC",
        )?;
        let rows = stmt
            .query_map([], |row| {
                let ws_id = parse_uuid(&row.get::<_, String>(0)?);
                let key: String = row.get(1)?;
                let updated_at = parse_dt(&row.get::<_, String>(2)?);
                let deleted_at = row.get::<_, Option<String>>(3)?.as_deref().map(parse_dt);
                Ok((ws_id, key, updated_at, deleted_at))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        type DigestEntry = (String, DateTime<Utc>, Option<DateTime<Utc>>);
        let mut grouped: BTreeMap<Uuid, Vec<DigestEntry>> = BTreeMap::new();
        for (ws_id, key, updated_at, deleted_at) in rows {
            grouped
                .entry(ws_id)
                .or_default()
                .push((key, updated_at, deleted_at));
        }

        let mut digests = Vec::with_capacity(grouped.len());
        for (workspace_id, entries) in grouped {
            let mut latest_updated_at = entries[0].1;
            let mut hash_input = String::new();
            for (key, updated_at, deleted_at) in &entries {
                if *updated_at > latest_updated_at {
                    latest_updated_at = *updated_at;
                }
                hash_input.push_str(key);
                hash_input.push('\0');
                hash_input.push_str(&updated_at.to_rfc3339());
                hash_input.push('\0');
                if let Some(dt) = deleted_at {
                    hash_input.push_str(&dt.to_rfc3339());
                }
                hash_input.push('\n');
            }
            digests.push(WorkspaceMemorySyncDigest {
                workspace_id,
                record_count: entries.len(),
                latest_updated_at,
                digest_hash: sha256_hex(hash_input.as_bytes()),
            });
        }
        Ok(digests)
    }

    /// Lists all workspace memory sync records (including soft-delete tombstones) for `workspace_id`.
    pub fn list_workspace_memory_sync_records(
        &self,
        workspace_id: Uuid,
    ) -> Result<Vec<WorkspaceMemorySyncRecord>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT id, workspace_id, key, content, tags_json, updated_at, deleted_at
             FROM workspace_memories
             WHERE workspace_id = ?1
             ORDER BY key ASC",
        )?;
        let rows = stmt
            .query_map(params![workspace_id.to_string()], |row| {
                let tags_s: String = row.get(4)?;
                Ok(WorkspaceMemorySyncRecord {
                    id: parse_uuid(&row.get::<_, String>(0)?),
                    workspace_id: parse_uuid(&row.get::<_, String>(1)?),
                    key: row.get(2)?,
                    content: row.get(3)?,
                    tags: serde_json::from_str(&tags_s).unwrap_or_default(),
                    updated_at: parse_dt(&row.get::<_, String>(5)?),
                    deleted_at: row.get::<_, Option<String>>(6)?.as_deref().map(parse_dt),
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Builds a self-contained [`WorkspaceMemorySyncBundle`] for `workspace_id`.
    pub fn get_workspace_memory_bundle(
        &self,
        workspace_id: Uuid,
    ) -> Result<Option<WorkspaceMemorySyncBundle>> {
        let workspace = self.get_workspace(workspace_id)?;
        let records = self.list_workspace_memory_sync_records(workspace_id)?;
        if workspace.is_none() && records.is_empty() {
            return Ok(None);
        }
        Ok(Some(WorkspaceMemorySyncBundle {
            workspace_id,
            workspace,
            records,
        }))
    }

    /// Merges remote workspace memory records using Last-Write-Wins on `(workspace_id, key)` by
    /// `updated_at` (propagating soft-delete tombstones and resurrections).
    /// Returns the number of local rows inserted or updated.
    pub fn merge_remote_workspace_memories(
        &self,
        bundle: &WorkspaceMemorySyncBundle,
        local_node_id: Option<&NodeId>,
    ) -> Result<usize> {
        if bundle.records.is_empty() {
            return Ok(0);
        }

        // Ensure the parent workspace exists locally before inserting memories, without overwriting
        // or resurrecting a locally owned project.
        if self.get_workspace(bundle.workspace_id)?.is_none() {
            if let Some(ref ws) = bundle.workspace {
                let owned_locally = local_node_id
                    .is_some_and(|local_id| ws.owner_node_id.as_ref() == Some(local_id));
                if !owned_locally && ws.id == bundle.workspace_id {
                    let _ = self.upsert_workspace_record(ws);
                }
            }
        }
        if self.get_workspace(bundle.workspace_id)?.is_none() {
            return Ok(0);
        }

        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        let mut merged = 0usize;
        let ws_id_str = bundle.workspace_id.to_string();

        for rec in &bundle.records {
            let trimmed_key = rec.key.trim();
            if trimmed_key.is_empty() || rec.workspace_id != bundle.workspace_id {
                continue;
            }
            let existing_updated: Option<DateTime<Utc>> = tx
                .query_row(
                    "SELECT updated_at FROM workspace_memories
                     WHERE workspace_id = ?1 AND key = ?2",
                    params![&ws_id_str, trimmed_key],
                    |row| Ok(parse_dt(&row.get::<_, String>(0)?)),
                )
                .optional()?;

            let should_apply = match existing_updated {
                None => true,
                Some(local_ts) => rec.updated_at > local_ts,
            };

            if should_apply {
                let tags_json = serde_json::to_string(&rec.tags)?;
                let deleted_str = rec.deleted_at.map(|dt| dt.to_rfc3339());
                // Avoid PK collision if a different key somehow shares `rec.id`.
                let id_conflict: Option<String> = tx
                    .query_row(
                        "SELECT key FROM workspace_memories WHERE id = ?1",
                        params![rec.id.to_string()],
                        |row| row.get(0),
                    )
                    .optional()?;
                let insert_id = if id_conflict.as_deref().is_some_and(|k| k != trimmed_key) {
                    Uuid::now_v7()
                } else {
                    rec.id
                };

                tx.execute(
                    "INSERT INTO workspace_memories (
                        id, workspace_id, key, content, tags_json, updated_at, deleted_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                     ON CONFLICT(workspace_id, key) DO UPDATE SET
                        content = excluded.content,
                        tags_json = excluded.tags_json,
                        updated_at = excluded.updated_at,
                        deleted_at = excluded.deleted_at",
                    params![
                        insert_id.to_string(),
                        &ws_id_str,
                        trimmed_key,
                        rec.content.trim(),
                        tags_json,
                        rec.updated_at.to_rfc3339(),
                        deleted_str,
                    ],
                )?;
                merged += 1;
            }
        }

        tx.commit()?;
        Ok(merged)
    }

    /// Upserts an MCP server configuration in SQLite.
    pub fn upsert_mcp_server(
        &self,
        name: &str,
        transport_json: &str,
        enabled: bool,
    ) -> Result<McpServerRecord> {
        let rec = McpServerRecord {
            name: name.trim().to_string(),
            transport_json: transport_json.to_string(),
            enabled,
            updated_at: Utc::now(),
        };
        let guard = self.lock()?;
        guard.execute(
            "INSERT INTO mcp_servers (name, transport_json, enabled, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(name) DO UPDATE SET
                transport_json = excluded.transport_json,
                enabled = excluded.enabled,
                updated_at = excluded.updated_at",
            params![
                &rec.name,
                &rec.transport_json,
                if rec.enabled { 1i64 } else { 0i64 },
                rec.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(rec)
    }

    pub fn list_mcp_servers(&self) -> Result<Vec<McpServerRecord>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT name, transport_json, enabled, updated_at
             FROM mcp_servers
             ORDER BY name ASC",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(McpServerRecord {
                    name: row.get(0)?,
                    transport_json: row.get(1)?,
                    enabled: row.get::<_, i64>(2)? != 0,
                    updated_at: parse_dt(&row.get::<_, String>(3)?),
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn delete_mcp_server(&self, name: &str) -> Result<bool> {
        let guard = self.lock()?;
        let affected = guard.execute(
            "DELETE FROM mcp_servers WHERE name = ?1",
            params![name.trim()],
        )?;
        Ok(affected > 0)
    }

    // -------------------------------------------------------------------------
    // Automations & Automation Runs
    // -------------------------------------------------------------------------
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_memory_crud_and_clear() {
        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("demo", "/tmp/demo", "main")
            .unwrap();

        let saved = store
            .upsert_workspace_memory(ws.id, "k1", "v1", vec!["tag".into()])
            .unwrap();
        assert_eq!(saved.key, "k1");

        // Upsert updates existing key in place
        store
            .upsert_workspace_memory(ws.id, "k1", "v1-updated", vec!["tag".into()])
            .unwrap();
        store
            .upsert_workspace_memory(ws.id, "k2", "v2", vec![])
            .unwrap();

        assert_eq!(store.list_workspace_memories(ws.id, None).unwrap().len(), 2);
        let fetched = store
            .get_workspace_memory_by_key(ws.id, "k1")
            .unwrap()
            .unwrap();
        assert_eq!(fetched.content, "v1-updated");
        assert!(store
            .get_workspace_memory_by_key(ws.id, "missing")
            .unwrap()
            .is_none());
        let filtered = store
            .list_workspace_memories(ws.id, Some("updated"))
            .unwrap();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].key, "k1");

        assert!(store.delete_workspace_memory_by_key(ws.id, "k2").unwrap());
        assert_eq!(store.list_workspace_memories(ws.id, None).unwrap().len(), 1);

        assert_eq!(store.clear_workspace_memories(ws.id).unwrap(), 1);
        assert!(store
            .list_workspace_memories(ws.id, None)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn memory_path_normalization_prefix_matching_and_atomic_move() {
        assert_eq!(
            normalize_memory_path(" /plans//auth-refresh.md/ ").unwrap(),
            "plans/auth-refresh.md"
        );
        assert_eq!(
            normalize_memory_path(r"designs\ui\modal.html").unwrap(),
            "designs/ui/modal.html"
        );
        assert_eq!(normalize_memory_path("build-cmd").unwrap(), "build-cmd");
        assert!(normalize_memory_path("").is_err());
        assert!(normalize_memory_path("/").is_err());
        assert!(normalize_memory_path("plans/../secret").is_err());
        assert!(normalize_memory_path("plans/./draft").is_err());

        assert_eq!(normalize_memory_prefix("").unwrap(), None);
        assert_eq!(normalize_memory_prefix("/").unwrap(), None);
        assert_eq!(normalize_memory_prefix(".").unwrap(), None);
        assert_eq!(
            normalize_memory_prefix("/plans/").unwrap(),
            Some("plans".to_string())
        );

        assert!(memory_path_matches_prefix("plans/auth.md", "plans"));
        assert!(memory_path_matches_prefix("plans", "plans"));
        assert!(!memory_path_matches_prefix("plans-old/auth.md", "plans"));

        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("demo", "/tmp/demo", "main")
            .unwrap();
        store
            .upsert_workspace_memory(ws.id, "/plans//auth.md", "step 1", vec!["plan".into()])
            .unwrap();
        let moved = store
            .move_workspace_memory(ws.id, "plans/auth.md", "/context/auth-decision.md")
            .unwrap()
            .expect("source exists");
        assert_eq!(moved.key, "context/auth-decision.md");
        assert_eq!(moved.content, "step 1");
        assert_eq!(moved.tags, vec!["plan".to_string()]);
        assert!(store
            .get_workspace_memory_by_key(ws.id, "plans/auth.md")
            .unwrap()
            .is_none());
        assert!(store
            .get_workspace_memory_by_key(ws.id, "context/auth-decision.md")
            .unwrap()
            .is_some());

        // Tombstone is preserved in sync records so peers observe the move cleanly.
        let sync_records = store.list_workspace_memory_sync_records(ws.id).unwrap();
        assert!(sync_records
            .iter()
            .any(|r| r.key == "plans/auth.md" && r.deleted_at.is_some()));
        assert!(sync_records
            .iter()
            .any(|r| r.key == "context/auth-decision.md" && r.deleted_at.is_none()));

        // Moving missing key returns Ok(None)
        assert!(store
            .move_workspace_memory(ws.id, "plans/missing.md", "context/x.md")
            .unwrap()
            .is_none());

        // Copy duplicates content + tags while preserving source
        let copied = store
            .copy_workspace_memory(ws.id, "context/auth-decision.md", "reports/auth-copy.md")
            .unwrap()
            .expect("copy source exists");
        assert_eq!(copied.key, "reports/auth-copy.md");
        assert_eq!(copied.content, "step 1");
        assert_eq!(copied.tags, vec!["plan".to_string()]);
        assert!(store
            .get_workspace_memory_by_key(ws.id, "context/auth-decision.md")
            .unwrap()
            .is_some());
        assert!(store
            .copy_workspace_memory(ws.id, "missing.md", "reports/nope.md")
            .unwrap()
            .is_none());
    }

    #[test]
    fn workspace_memory_sync_merge_tombstones_and_resurrection() {
        let store_a = SymphonyStore::open_in_memory().unwrap();
        let store_b = SymphonyStore::open_in_memory().unwrap();

        let owner_a = NodeId::new("node-a").unwrap();
        let ws = store_a
            .register_workspace_with_meta(
                "demo",
                "/tmp/demo",
                "main",
                None,
                Some(owner_a.clone()),
                Some("Host A".into()),
            )
            .unwrap();

        let t1 = Utc::now() - chrono::Duration::seconds(30);
        let t2 = Utc::now() - chrono::Duration::seconds(20);
        let t3 = Utc::now() - chrono::Duration::seconds(10);

        // Initial seed on A, merged into B (which does not yet have `ws` registered).
        let bundle_1 = WorkspaceMemorySyncBundle {
            workspace_id: ws.id,
            workspace: Some(ws.clone()),
            records: vec![
                WorkspaceMemorySyncRecord {
                    id: Uuid::now_v7(),
                    workspace_id: ws.id,
                    key: "conventions".into(),
                    content: "Use rustfmt".into(),
                    tags: vec!["style".into()],
                    updated_at: t1,
                    deleted_at: None,
                },
                WorkspaceMemorySyncRecord {
                    id: Uuid::now_v7(),
                    workspace_id: ws.id,
                    key: "ports".into(),
                    content: "8080".into(),
                    tags: vec![],
                    updated_at: t1,
                    deleted_at: None,
                },
            ],
        };
        assert_eq!(
            store_a
                .merge_remote_workspace_memories(&bundle_1, Some(&owner_a))
                .unwrap(),
            2
        );
        assert_eq!(
            store_b
                .merge_remote_workspace_memories(&bundle_1, None)
                .unwrap(),
            2
        );
        assert_eq!(
            store_a.list_workspace_memory_digests().unwrap()[0].digest_hash,
            store_b.list_workspace_memory_digests().unwrap()[0].digest_hash
        );

        // B deletes "ports" at t2, while A updates "conventions" at t2.
        let b_delete = WorkspaceMemorySyncBundle {
            workspace_id: ws.id,
            workspace: None,
            records: vec![WorkspaceMemorySyncRecord {
                id: Uuid::now_v7(),
                workspace_id: ws.id,
                key: "ports".into(),
                content: "8080".into(),
                tags: vec![],
                updated_at: t2,
                deleted_at: Some(t2),
            }],
        };
        assert_eq!(
            store_b
                .merge_remote_workspace_memories(&b_delete, None)
                .unwrap(),
            1
        );
        assert!(store_b
            .get_workspace_memory_by_key(ws.id, "ports")
            .unwrap()
            .is_none());

        // Merge B's tombstone into A -> "ports" becomes hidden on A too.
        let bundle_from_b = store_b.get_workspace_memory_bundle(ws.id).unwrap().unwrap();
        assert_eq!(
            store_a
                .merge_remote_workspace_memories(&bundle_from_b, Some(&owner_a))
                .unwrap(),
            1
        );
        assert!(store_a
            .get_workspace_memory_by_key(ws.id, "ports")
            .unwrap()
            .is_none());

        // Resurrect "ports" at t3 > t2 on A and sync back to B.
        let resurrect = WorkspaceMemorySyncBundle {
            workspace_id: ws.id,
            workspace: None,
            records: vec![WorkspaceMemorySyncRecord {
                id: Uuid::now_v7(),
                workspace_id: ws.id,
                key: "ports".into(),
                content: "9090".into(),
                tags: vec!["net".into()],
                updated_at: t3,
                deleted_at: None,
            }],
        };
        assert_eq!(
            store_a
                .merge_remote_workspace_memories(&resurrect, Some(&owner_a))
                .unwrap(),
            1
        );
        assert_eq!(
            store_b
                .merge_remote_workspace_memories(&resurrect, None)
                .unwrap(),
            1
        );
        let revived = store_b
            .get_workspace_memory_by_key(ws.id, "ports")
            .unwrap()
            .unwrap();
        assert_eq!(revived.content, "9090");
        assert_eq!(revived.tags, vec!["net".to_string()]);
    }
}
