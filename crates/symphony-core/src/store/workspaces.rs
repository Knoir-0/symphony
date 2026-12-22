use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use uuid::Uuid;

use crate::domain::{NodeId, PlatformTarget, RegisteredWorkspace};
use crate::error::Result;

use super::{append_event_tx, parse_dt, parse_uuid, SymphonyStore};

impl SymphonyStore {
    pub fn register_workspace(
        &self,
        name: impl Into<String>,
        root_path: impl Into<String>,
        default_branch: impl Into<String>,
    ) -> Result<RegisteredWorkspace> {
        self.register_workspace_with_meta(name, root_path, default_branch, None, None, None)
    }

    pub fn register_workspace_with_meta(
        &self,
        name: impl Into<String>,
        root_path: impl Into<String>,
        default_branch: impl Into<String>,
        test_command: Option<String>,
        owner_node_id: Option<NodeId>,
        owner_display_name: Option<String>,
    ) -> Result<RegisteredWorkspace> {
        self.register_workspace_with_platform(
            name,
            root_path,
            default_branch,
            test_command,
            owner_node_id,
            owner_display_name,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn register_workspace_with_platform(
        &self,
        name: impl Into<String>,
        root_path: impl Into<String>,
        default_branch: impl Into<String>,
        test_command: Option<String>,
        owner_node_id: Option<NodeId>,
        owner_display_name: Option<String>,
        owner_platform: Option<PlatformTarget>,
    ) -> Result<RegisteredWorkspace> {
        let ws = RegisteredWorkspace {
            id: Uuid::now_v7(),
            name: name.into(),
            root_path: root_path.into(),
            default_branch: default_branch.into(),
            test_command: test_command
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            owner_node_id,
            owner_display_name,
            owner_platform,
            created_at: Utc::now(),
        };
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        let owner_str = ws.owner_node_id.as_ref().map(|n| n.as_str());
        let platform_str = ws.owner_platform.map(PlatformTarget::as_str);
        let existing_id: Option<String> = tx
            .query_row(
                "SELECT id FROM workspaces WHERE root_path = ?1 AND owner_node_id IS ?2",
                params![&ws.root_path, owner_str],
                |row| row.get(0),
            )
            .optional()?;

        let target_id = if let Some(existing) = existing_id {
            tx.execute(
                "UPDATE workspaces SET
                    name = ?2,
                    default_branch = ?3,
                    test_command = COALESCE(?4, test_command),
                    owner_node_id = COALESCE(?5, owner_node_id),
                    owner_display_name = COALESCE(?6, owner_display_name),
                    owner_platform = COALESCE(?7, owner_platform)
                 WHERE id = ?1",
                params![
                    &existing,
                    &ws.name,
                    &ws.default_branch,
                    &ws.test_command,
                    owner_str,
                    &ws.owner_display_name,
                    platform_str,
                ],
            )?;
            existing
        } else {
            let new_id = ws.id.to_string();
            tx.execute(
                "INSERT INTO workspaces (
                    id, name, root_path, default_branch, test_command,
                    owner_node_id, owner_display_name, owner_platform, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    &new_id,
                    &ws.name,
                    &ws.root_path,
                    &ws.default_branch,
                    &ws.test_command,
                    owner_str,
                    &ws.owner_display_name,
                    platform_str,
                    ws.created_at.to_rfc3339(),
                ],
            )?;
            new_id
        };
        let saved: RegisteredWorkspace = tx.query_row(
            "SELECT id, name, root_path, default_branch, test_command, owner_node_id, owner_display_name, owner_platform, created_at
             FROM workspaces WHERE id = ?1",
            params![&target_id],
            map_workspace_row,
        )?;
        append_event_tx(
            &tx,
            "workspace.registered",
            &saved.id.to_string(),
            &serde_json::to_value(&saved)?,
        )?;
        tx.commit()?;
        Ok(saved)
    }

    pub fn upsert_workspace_record(&self, ws: &RegisteredWorkspace) -> Result<()> {
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        let owner_str = ws.owner_node_id.as_ref().map(|n| n.as_str());
        let platform_str = ws.owner_platform.map(PlatformTarget::as_str);
        // Avoid UNIQUE(owner_node_id, root_path) collision for the same owner without deleting other peers' workspaces.
        tx.execute(
            "DELETE FROM workspaces WHERE root_path = ?1 AND owner_node_id IS ?2 AND id != ?3",
            params![&ws.root_path, owner_str, ws.id.to_string()],
        )?;
        tx.execute(
            "INSERT INTO workspaces (
                id, name, root_path, default_branch, test_command,
                owner_node_id, owner_display_name, owner_platform, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                root_path = excluded.root_path,
                default_branch = excluded.default_branch,
                test_command = excluded.test_command,
                owner_node_id = excluded.owner_node_id,
                owner_display_name = excluded.owner_display_name,
                owner_platform = COALESCE(excluded.owner_platform, workspaces.owner_platform)",
            params![
                ws.id.to_string(),
                &ws.name,
                &ws.root_path,
                &ws.default_branch,
                &ws.test_command,
                owner_str,
                &ws.owner_display_name,
                platform_str,
                ws.created_at.to_rfc3339(),
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Removes stale synced workspaces belonging to `owner_node_id` that are no longer present in `keep_ids`.
    pub fn prune_peer_workspaces(
        &self,
        owner_node_id: &NodeId,
        keep_ids: &[Uuid],
    ) -> Result<usize> {
        let keep_set: std::collections::HashSet<String> =
            keep_ids.iter().map(|id| id.to_string()).collect();
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        let existing_ids: Vec<String> = {
            let mut stmt = tx.prepare("SELECT id FROM workspaces WHERE owner_node_id = ?1")?;
            let rows = stmt.query_map(params![owner_node_id.as_str()], |row| row.get(0))?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };
        let mut removed = 0usize;
        for id in existing_ids {
            if !keep_set.contains(&id) {
                tx.execute("DELETE FROM workspaces WHERE id = ?1", params![&id])?;
                append_event_tx(
                    &tx,
                    "workspace.removed",
                    &id,
                    &serde_json::json!({ "workspace_id": id }),
                )?;
                removed += 1;
            }
        }
        tx.commit()?;
        Ok(removed)
    }

    pub fn get_workspace(&self, workspace_id: Uuid) -> Result<Option<RegisteredWorkspace>> {
        let guard = self.lock()?;
        let row = guard
            .query_row(
                "SELECT id, name, root_path, default_branch, test_command, owner_node_id, owner_display_name, owner_platform, created_at
                 FROM workspaces WHERE id = ?1",
                params![workspace_id.to_string()],
                map_workspace_row,
            )
            .optional()?;
        Ok(row)
    }

    pub fn remove_workspace(&self, workspace_id: Uuid) -> Result<Option<RegisteredWorkspace>> {
        let existing = self.get_workspace(workspace_id)?;
        if existing.is_none() {
            return Ok(None);
        }
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        tx.execute(
            "DELETE FROM workspaces WHERE id = ?1",
            params![workspace_id.to_string()],
        )?;
        append_event_tx(
            &tx,
            "workspace.removed",
            &workspace_id.to_string(),
            &serde_json::json!({ "workspace_id": workspace_id }),
        )?;
        tx.commit()?;
        Ok(existing)
    }

    pub fn list_workspaces(&self) -> Result<Vec<RegisteredWorkspace>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT id, name, root_path, default_branch, test_command, owner_node_id, owner_display_name, owner_platform, created_at
             FROM workspaces ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map([], map_workspace_row)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }
}

pub(super) fn map_workspace_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RegisteredWorkspace> {
    let owner_node: Option<String> = row.get(5)?;
    let owner_platform_raw: Option<String> = row.get(7)?;
    Ok(RegisteredWorkspace {
        id: parse_uuid(&row.get::<_, String>(0)?),
        name: row.get(1)?,
        root_path: row.get(2)?,
        default_branch: row.get(3)?,
        test_command: row.get(4)?,
        owner_node_id: owner_node.and_then(|s| NodeId::new(s).ok()),
        owner_display_name: row.get(6)?,
        owner_platform: owner_platform_raw
            .as_deref()
            .and_then(PlatformTarget::from_str_opt),
        created_at: parse_dt(&row.get::<_, String>(8)?),
    })
}
