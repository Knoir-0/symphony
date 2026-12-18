use chrono::Utc;
use rusqlite::params;
use uuid::Uuid;

use crate::domain::{ConversationMemory, McpServerRecord, ToolInvocationRecord, WorkspaceMemory};
use crate::error::Result;

use super::{parse_dt, parse_uuid, SymphonyStore};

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
        let mem = WorkspaceMemory {
            id: Uuid::now_v7(),
            workspace_id,
            key: key.trim().to_string(),
            content: content.trim().to_string(),
            tags,
            updated_at: now,
        };
        let tags_json = serde_json::to_string(&mem.tags)?;
        let guard = self.lock()?;
        guard.execute(
            "INSERT INTO workspace_memories (id, workspace_id, key, content, tags_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(workspace_id, key) DO UPDATE SET
                content = excluded.content,
                tags_json = excluded.tags_json,
                updated_at = excluded.updated_at",
            params![
                mem.id.to_string(),
                mem.workspace_id.to_string(),
                &mem.key,
                &mem.content,
                tags_json,
                mem.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(mem)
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
             WHERE workspace_id = ?1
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
        let guard = self.lock()?;
        let affected = guard.execute(
            "DELETE FROM workspace_memories WHERE id = ?1",
            params![memory_id.to_string()],
        )?;
        Ok(affected > 0)
    }

    pub fn delete_workspace_memory_by_key(&self, workspace_id: Uuid, key: &str) -> Result<bool> {
        let guard = self.lock()?;
        let affected = guard.execute(
            "DELETE FROM workspace_memories WHERE workspace_id = ?1 AND key = ?2",
            params![workspace_id.to_string(), key.trim()],
        )?;
        Ok(affected > 0)
    }

    pub fn clear_workspace_memories(&self, workspace_id: Uuid) -> Result<usize> {
        let guard = self.lock()?;
        let affected = guard.execute(
            "DELETE FROM workspace_memories WHERE workspace_id = ?1",
            params![workspace_id.to_string()],
        )?;
        Ok(affected)
    }

    /// Saves or updates a conversation working-memory note keyed by `(goal_id, key)`.
    pub fn upsert_conversation_memory(
        &self,
        goal_id: Uuid,
        key: &str,
        content: &str,
        tags: Vec<String>,
    ) -> Result<ConversationMemory> {
        let now = Utc::now();
        let mem = ConversationMemory {
            id: Uuid::now_v7(),
            goal_id,
            key: key.trim().to_string(),
            content: content.trim().to_string(),
            tags,
            updated_at: now,
        };
        let tags_json = serde_json::to_string(&mem.tags)?;
        let guard = self.lock()?;
        guard.execute(
            "INSERT INTO conversation_memories (id, goal_id, key, content, tags_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(goal_id, key) DO UPDATE SET
                content = excluded.content,
                tags_json = excluded.tags_json,
                updated_at = excluded.updated_at",
            params![
                mem.id.to_string(),
                mem.goal_id.to_string(),
                &mem.key,
                &mem.content,
                tags_json,
                mem.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(mem)
    }

    pub fn list_conversation_memories(
        &self,
        goal_id: Uuid,
        query: Option<&str>,
    ) -> Result<Vec<ConversationMemory>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT id, goal_id, key, content, tags_json, updated_at
             FROM conversation_memories
             WHERE goal_id = ?1
             ORDER BY updated_at DESC",
        )?;
        let mut rows = stmt
            .query_map(params![goal_id.to_string()], |row| {
                let tags_s: String = row.get(4)?;
                Ok(ConversationMemory {
                    id: parse_uuid(&row.get::<_, String>(0)?),
                    goal_id: parse_uuid(&row.get::<_, String>(1)?),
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

    pub fn delete_conversation_memory(&self, memory_id: Uuid) -> Result<bool> {
        let guard = self.lock()?;
        let affected = guard.execute(
            "DELETE FROM conversation_memories WHERE id = ?1",
            params![memory_id.to_string()],
        )?;
        Ok(affected > 0)
    }

    pub fn delete_conversation_memory_by_key(&self, goal_id: Uuid, key: &str) -> Result<bool> {
        let guard = self.lock()?;
        let affected = guard.execute(
            "DELETE FROM conversation_memories WHERE goal_id = ?1 AND key = ?2",
            params![goal_id.to_string(), key.trim()],
        )?;
        Ok(affected > 0)
    }

    pub fn clear_conversation_memories(&self, goal_id: Uuid) -> Result<usize> {
        let guard = self.lock()?;
        let affected = guard.execute(
            "DELETE FROM conversation_memories WHERE goal_id = ?1",
            params![goal_id.to_string()],
        )?;
        Ok(affected)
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
    fn conversation_memory_crud_and_cascade_delete() {
        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("demo", "/tmp/demo", "main")
            .unwrap();
        let goal = store
            .create_goal(Some(ws.id), "Chat", "Test working memory", None)
            .unwrap();

        let saved = store
            .upsert_conversation_memory(goal.id, "active-plan", "Step 1 done", vec!["plan".into()])
            .unwrap();
        assert_eq!(saved.key, "active-plan");

        // Upsert updates existing key in place
        store
            .upsert_conversation_memory(goal.id, "active-plan", "Step 2 done", vec!["plan".into()])
            .unwrap();
        store
            .upsert_conversation_memory(goal.id, "open-bug", "Null deref in parser", vec![])
            .unwrap();

        let all = store.list_conversation_memories(goal.id, None).unwrap();
        assert_eq!(all.len(), 2);
        let filtered = store
            .list_conversation_memories(goal.id, Some("Step 2"))
            .unwrap();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].key, "active-plan");

        assert!(store
            .delete_conversation_memory_by_key(goal.id, "open-bug")
            .unwrap());
        assert_eq!(
            store
                .list_conversation_memories(goal.id, None)
                .unwrap()
                .len(),
            1
        );

        // Cascade delete when chat session / goal is deleted
        assert!(store.delete_goal(goal.id).unwrap());
        assert!(store
            .list_conversation_memories(goal.id, None)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn clear_workspace_and_conversation_memories() {
        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("demo", "/tmp/demo", "main")
            .unwrap();
        let goal = store
            .create_goal(Some(ws.id), "Chat", "Clear test", None)
            .unwrap();

        store
            .upsert_workspace_memory(ws.id, "k1", "v1", vec![])
            .unwrap();
        store
            .upsert_workspace_memory(ws.id, "k2", "v2", vec![])
            .unwrap();
        store
            .upsert_conversation_memory(goal.id, "c1", "cv1", vec![])
            .unwrap();

        assert_eq!(store.clear_conversation_memories(goal.id).unwrap(), 1);
        assert!(store
            .list_conversation_memories(goal.id, None)
            .unwrap()
            .is_empty());
        // Workspace memories remain untouched
        assert_eq!(store.list_workspace_memories(ws.id, None).unwrap().len(), 2);

        assert_eq!(store.clear_workspace_memories(ws.id).unwrap(), 2);
        assert!(store
            .list_workspace_memories(ws.id, None)
            .unwrap()
            .is_empty());
    }
}
