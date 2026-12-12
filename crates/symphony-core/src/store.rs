use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::{
    AgentMessage, AgentRole, Artifact, ArtifactKind, Automation, AutomationRun,
    AutomationRunStatus, AutomationTriggerSource, CapabilityManifest, ChatAttachment, Goal,
    GoalDetailBundle, GoalStatus, InstalledModel, LeaseStatus, McpServerRecord, MessageRole,
    NodeId, RegisteredWorkspace, RunStatus, TaskLease, TaskNode, TaskPacket, TaskRun, TaskStatus,
    ThinkingLevel, ToolInvocationRecord, WorkspaceMemory, YieldReason,
};
use crate::error::{Result, SymphonyError};
use crate::schedule::AutomationSchedule;

const MIGRATION_0001_INITIAL: &str = r#"
CREATE TABLE IF NOT EXISTS mesh_peers (
    node_id TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    cert_sha256 TEXT NOT NULL,
    endpoint TEXT,
    manifest_json TEXT,
    last_seen_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS workspaces (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    root_path TEXT NOT NULL UNIQUE,
    default_branch TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS goals (
    id TEXT PRIMARY KEY,
    workspace_id TEXT REFERENCES workspaces(id) ON DELETE SET NULL,
    title TEXT NOT NULL,
    prompt TEXT NOT NULL,
    status TEXT NOT NULL,
    worktree_path TEXT,
    branch_name TEXT,
    conductor_node_id TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_goals_status ON goals(status, updated_at DESC);

CREATE TABLE IF NOT EXISTS tasks (
    id TEXT PRIMARY KEY,
    goal_id TEXT NOT NULL REFERENCES goals(id) ON DELETE CASCADE,
    parent_task_id TEXT REFERENCES tasks(id) ON DELETE SET NULL,
    role TEXT NOT NULL,
    title TEXT NOT NULL,
    status TEXT NOT NULL,
    depends_on_json TEXT NOT NULL,
    packet_json TEXT NOT NULL,
    assigned_node_id TEXT,
    retry_count INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_tasks_goal_status ON tasks(goal_id, status);

CREATE TABLE IF NOT EXISTS leases (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    worker_node_id TEXT NOT NULL,
    status TEXT NOT NULL,
    acquired_at TEXT NOT NULL,
    heartbeat_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    released_reason TEXT
);
CREATE INDEX IF NOT EXISTS idx_leases_task_status ON leases(task_id, status);

CREATE TABLE IF NOT EXISTS runs (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    lease_id TEXT NOT NULL REFERENCES leases(id) ON DELETE CASCADE,
    worker_node_id TEXT NOT NULL,
    model_id TEXT NOT NULL,
    status TEXT NOT NULL,
    tokens_generated INTEGER NOT NULL DEFAULT 0,
    tok_per_sec REAL,
    partial_output TEXT,
    error_text TEXT,
    started_at TEXT NOT NULL,
    ended_at TEXT
);

CREATE TABLE IF NOT EXISTS messages (
    id TEXT PRIMARY KEY,
    goal_id TEXT NOT NULL REFERENCES goals(id) ON DELETE CASCADE,
    task_id TEXT REFERENCES tasks(id) ON DELETE SET NULL,
    sender_role TEXT NOT NULL,
    sender_node_id TEXT,
    content TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_messages_goal_created ON messages(goal_id, created_at ASC);

CREATE TABLE IF NOT EXISTS artifacts (
    id TEXT PRIMARY KEY,
    goal_id TEXT NOT NULL REFERENCES goals(id) ON DELETE CASCADE,
    task_id TEXT REFERENCES tasks(id) ON DELETE SET NULL,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    uri_or_path TEXT,
    sha256 TEXT,
    content_preview TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_artifacts_goal ON artifacts(goal_id, created_at ASC);

CREATE TABLE IF NOT EXISTS domain_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    event_type TEXT NOT NULL,
    aggregate_id TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);
"#;

const MIGRATION_0002_INSTALLED_MODELS: &str = r#"
CREATE TABLE IF NOT EXISTS installed_models (
    model_id TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    file_path TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    sha256 TEXT NOT NULL,
    quantization TEXT NOT NULL,
    param_billions INTEGER NOT NULL,
    recommended_context INTEGER NOT NULL,
    source_url TEXT,
    bench_tok_per_sec REAL,
    installed_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_installed_models_sha256 ON installed_models(sha256);
"#;

const MIGRATION_0003_REVOKED_PEERS: &str = r#"
CREATE TABLE IF NOT EXISTS revoked_peer_certs (
    cert_sha256 TEXT PRIMARY KEY,
    node_id TEXT NOT NULL,
    revoked_at TEXT NOT NULL
);
"#;

const MIGRATION_0004_ORCHESTRATOR_WORKSPACES: &str = r#"
ALTER TABLE workspaces ADD COLUMN test_command TEXT;
ALTER TABLE workspaces ADD COLUMN owner_node_id TEXT;
ALTER TABLE workspaces ADD COLUMN owner_display_name TEXT;
"#;

const MIGRATION_0005_SKILLS_AND_TOOLS: &str = r#"
CREATE TABLE IF NOT EXISTS tool_invocations (
    id TEXT PRIMARY KEY,
    goal_id TEXT NOT NULL REFERENCES goals(id) ON DELETE CASCADE,
    task_id TEXT REFERENCES tasks(id) ON DELETE SET NULL,
    tool_name TEXT NOT NULL,
    arguments_json TEXT NOT NULL,
    output_preview TEXT NOT NULL,
    success INTEGER NOT NULL,
    duration_ms INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_tool_invocations_goal ON tool_invocations(goal_id, created_at ASC);

CREATE TABLE IF NOT EXISTS workspace_memories (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    content TEXT NOT NULL,
    tags_json TEXT NOT NULL DEFAULT '[]',
    updated_at TEXT NOT NULL,
    UNIQUE(workspace_id, key)
);
CREATE INDEX IF NOT EXISTS idx_workspace_memories_ws ON workspace_memories(workspace_id, updated_at DESC);

CREATE TABLE IF NOT EXISTS mcp_servers (
    name TEXT PRIMARY KEY,
    transport_json TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    updated_at TEXT NOT NULL
);
"#;

const MIGRATION_0006_WORKSPACE_OWNER_SCOPE: &str = r#"
BEGIN IMMEDIATE;
CREATE TABLE workspaces_v6 (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    root_path TEXT NOT NULL,
    default_branch TEXT NOT NULL,
    created_at TEXT NOT NULL,
    test_command TEXT,
    owner_node_id TEXT,
    owner_display_name TEXT,
    UNIQUE(owner_node_id, root_path)
);
INSERT INTO workspaces_v6 (
    id, name, root_path, default_branch, created_at,
    test_command, owner_node_id, owner_display_name
)
SELECT
    id, name, root_path, default_branch, created_at,
    test_command, owner_node_id, owner_display_name
FROM workspaces;
DROP TABLE workspaces;
ALTER TABLE workspaces_v6 RENAME TO workspaces;
COMMIT;
"#;

const MIGRATION_0007_DELETED_GOAL_TOMBSTONES: &str = r#"
CREATE TABLE IF NOT EXISTS deleted_goals (
    goal_id TEXT PRIMARY KEY,
    deleted_at TEXT NOT NULL
);
INSERT OR IGNORE INTO deleted_goals (goal_id, deleted_at)
SELECT aggregate_id, MAX(created_at)
FROM domain_events
WHERE event_type = 'goal.deleted'
  AND aggregate_id NOT IN (SELECT id FROM goals)
GROUP BY aggregate_id;
"#;

const MIGRATION_0008_MULTIMODAL_AND_ATTACHMENTS: &str = r#"
ALTER TABLE installed_models ADD COLUMN mmproj_path TEXT;
ALTER TABLE installed_models ADD COLUMN supports_vision INTEGER NOT NULL DEFAULT 0;
ALTER TABLE installed_models ADD COLUMN supports_audio INTEGER NOT NULL DEFAULT 0;
ALTER TABLE messages ADD COLUMN attachments_json TEXT NOT NULL DEFAULT '[]';
"#;

const MIGRATION_0009_AUTOMATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS automations (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    prompt TEXT NOT NULL,
    workspace_id TEXT REFERENCES workspaces(id) ON DELETE SET NULL,
    agent_mode TEXT NOT NULL DEFAULT 'agent',
    thinking_level TEXT NOT NULL DEFAULT 'auto',
    model_id TEXT,
    target_node_id TEXT,
    schedule_json TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    next_run_at TEXT,
    last_run_at TEXT,
    last_run_status TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_automations_due
    ON automations (enabled, next_run_at);

CREATE TABLE IF NOT EXISTS automation_runs (
    id TEXT PRIMARY KEY,
    automation_id TEXT NOT NULL REFERENCES automations(id) ON DELETE CASCADE,
    goal_id TEXT REFERENCES goals(id) ON DELETE SET NULL,
    trigger_source TEXT NOT NULL,
    status TEXT NOT NULL,
    output_preview TEXT,
    error_text TEXT,
    tool_calls_count INTEGER NOT NULL DEFAULT 0,
    started_at TEXT NOT NULL,
    ended_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_automation_runs_auto_started
    ON automation_runs (automation_id, started_at DESC);
"#;

/// Append-only domain event entry used to sync Task DAG state across Conductor failovers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DomainEventRecord {
    pub seq: i64,
    pub event_type: String,
    pub aggregate_id: String,
    pub payload: serde_json::Value,
    pub created_at: DateTime<Utc>,
}

/// Paired mesh peer record stored locally in SQLite.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PairedPeerRecord {
    pub node_id: NodeId,
    pub display_name: String,
    pub cert_sha256: String,
    pub endpoint: Option<String>,
    pub last_manifest: Option<CapabilityManifest>,
    pub last_seen_at: DateTime<Utc>,
}

/// Thread-safe, event-sourced SQLite WAL persistence store for Symphony (PLAN.md §6.4).
#[derive(Clone)]
pub struct SymphonyStore {
    conn: Arc<Mutex<Connection>>,
}

impl SymphonyStore {
    /// Opens (or initializes) an on-disk SQLite database with WAL mode enabled.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        if let Some(parent) = path.as_ref().parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)?;
        Self::init_connection(conn)
    }

    /// Opens an isolated in-memory SQLite database (useful for tests and ephemeral simulations).
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init_connection(conn)
    }

    fn init_connection(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_millis(5_000))?;

        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                version INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );",
        )?;

        let applied: Option<i64> = conn
            .query_row(
                "SELECT version FROM schema_migrations WHERE version = 1",
                [],
                |row| row.get(0),
            )
            .optional()?;

        if applied.is_none() {
            conn.execute_batch(MIGRATION_0001_INITIAL)?;
            conn.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (1, ?1)",
                params![Utc::now().to_rfc3339()],
            )?;
        }

        let applied_v2: Option<i64> = conn
            .query_row(
                "SELECT version FROM schema_migrations WHERE version = 2",
                [],
                |row| row.get(0),
            )
            .optional()?;

        if applied_v2.is_none() {
            conn.execute_batch(MIGRATION_0002_INSTALLED_MODELS)?;
            conn.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (2, ?1)",
                params![Utc::now().to_rfc3339()],
            )?;
        }

        let applied_v3: Option<i64> = conn
            .query_row(
                "SELECT version FROM schema_migrations WHERE version = 3",
                [],
                |row| row.get(0),
            )
            .optional()?;

        if applied_v3.is_none() {
            conn.execute_batch(MIGRATION_0003_REVOKED_PEERS)?;
            conn.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (3, ?1)",
                params![Utc::now().to_rfc3339()],
            )?;
        }

        let applied_v4: Option<i64> = conn
            .query_row(
                "SELECT version FROM schema_migrations WHERE version = 4",
                [],
                |row| row.get(0),
            )
            .optional()?;

        if applied_v4.is_none() {
            conn.execute_batch(MIGRATION_0004_ORCHESTRATOR_WORKSPACES)?;
            conn.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (4, ?1)",
                params![Utc::now().to_rfc3339()],
            )?;
        }

        let applied_v5: Option<i64> = conn
            .query_row(
                "SELECT version FROM schema_migrations WHERE version = 5",
                [],
                |row| row.get(0),
            )
            .optional()?;

        if applied_v5.is_none() {
            conn.execute_batch(MIGRATION_0005_SKILLS_AND_TOOLS)?;
            conn.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (5, ?1)",
                params![Utc::now().to_rfc3339()],
            )?;
        }

        let applied_v6: Option<i64> = conn
            .query_row(
                "SELECT version FROM schema_migrations WHERE version = 6",
                [],
                |row| row.get(0),
            )
            .optional()?;

        if applied_v6.is_none() {
            conn.pragma_update(None, "foreign_keys", "OFF")?;
            let mig_res = conn.execute_batch(MIGRATION_0006_WORKSPACE_OWNER_SCOPE);
            let _ = conn.pragma_update(None, "foreign_keys", "ON");
            mig_res?;
            conn.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (6, ?1)",
                params![Utc::now().to_rfc3339()],
            )?;
        }

        let applied_v7: Option<i64> = conn
            .query_row(
                "SELECT version FROM schema_migrations WHERE version = 7",
                [],
                |row| row.get(0),
            )
            .optional()?;

        if applied_v7.is_none() {
            conn.execute_batch(MIGRATION_0007_DELETED_GOAL_TOMBSTONES)?;
            conn.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (7, ?1)",
                params![Utc::now().to_rfc3339()],
            )?;
        }

        let applied_v8: Option<i64> = conn
            .query_row(
                "SELECT version FROM schema_migrations WHERE version = 8",
                [],
                |row| row.get(0),
            )
            .optional()?;

        if applied_v8.is_none() {
            conn.execute_batch(MIGRATION_0008_MULTIMODAL_AND_ATTACHMENTS)?;
            conn.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (8, ?1)",
                params![Utc::now().to_rfc3339()],
            )?;
        }

        let applied_v9: Option<i64> = conn
            .query_row(
                "SELECT version FROM schema_migrations WHERE version = 9",
                [],
                |row| row.get(0),
            )
            .optional()?;

        if applied_v9.is_none() {
            conn.execute_batch(MIGRATION_0009_AUTOMATIONS)?;
            conn.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (9, ?1)",
                params![Utc::now().to_rfc3339()],
            )?;
        }

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// Returns the active SQLite `journal_mode` (e.g. `"wal"` for on-disk stores).
    pub fn journal_mode(&self) -> Result<String> {
        let guard = self.lock()?;
        let mode: String = guard.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
        Ok(mode.to_lowercase())
    }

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
            created_at: Utc::now(),
        };
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        let owner_str = ws.owner_node_id.as_ref().map(|n| n.as_str());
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
                    owner_display_name = COALESCE(?6, owner_display_name)
                 WHERE id = ?1",
                params![
                    &existing,
                    &ws.name,
                    &ws.default_branch,
                    &ws.test_command,
                    owner_str,
                    &ws.owner_display_name,
                ],
            )?;
            existing
        } else {
            let new_id = ws.id.to_string();
            tx.execute(
                "INSERT INTO workspaces (
                    id, name, root_path, default_branch, test_command,
                    owner_node_id, owner_display_name, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    &new_id,
                    &ws.name,
                    &ws.root_path,
                    &ws.default_branch,
                    &ws.test_command,
                    owner_str,
                    &ws.owner_display_name,
                    ws.created_at.to_rfc3339(),
                ],
            )?;
            new_id
        };
        let saved: RegisteredWorkspace = tx.query_row(
            "SELECT id, name, root_path, default_branch, test_command, owner_node_id, owner_display_name, created_at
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
        // Avoid UNIQUE(owner_node_id, root_path) collision for the same owner without deleting other peers' workspaces.
        tx.execute(
            "DELETE FROM workspaces WHERE root_path = ?1 AND owner_node_id IS ?2 AND id != ?3",
            params![&ws.root_path, owner_str, ws.id.to_string()],
        )?;
        tx.execute(
            "INSERT INTO workspaces (
                id, name, root_path, default_branch, test_command,
                owner_node_id, owner_display_name, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                root_path = excluded.root_path,
                default_branch = excluded.default_branch,
                test_command = excluded.test_command,
                owner_node_id = excluded.owner_node_id,
                owner_display_name = excluded.owner_display_name",
            params![
                ws.id.to_string(),
                &ws.name,
                &ws.root_path,
                &ws.default_branch,
                &ws.test_command,
                owner_str,
                &ws.owner_display_name,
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
            let mut stmt = tx.prepare(
                "SELECT id FROM workspaces WHERE owner_node_id = ?1",
            )?;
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
                "SELECT id, name, root_path, default_branch, test_command, owner_node_id, owner_display_name, created_at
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
            "SELECT id, name, root_path, default_branch, test_command, owner_node_id, owner_display_name, created_at
             FROM workspaces ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map([], map_workspace_row)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn upsert_peer(&self, peer: &PairedPeerRecord) -> Result<()> {
        let manifest_json = peer
            .last_manifest
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        tx.execute(
            "INSERT INTO mesh_peers (node_id, display_name, cert_sha256, endpoint, manifest_json, last_seen_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(node_id) DO UPDATE SET
                 display_name = excluded.display_name,
                 cert_sha256 = excluded.cert_sha256,
                 endpoint = COALESCE(excluded.endpoint, mesh_peers.endpoint),
                 manifest_json = COALESCE(excluded.manifest_json, mesh_peers.manifest_json),
                 last_seen_at = excluded.last_seen_at",
            params![
                peer.node_id.as_str(),
                &peer.display_name,
                &peer.cert_sha256,
                &peer.endpoint,
                &manifest_json,
                peer.last_seen_at.to_rfc3339(),
            ],
        )?;
        tx.execute(
            "DELETE FROM revoked_peer_certs WHERE cert_sha256 = ?1",
            params![&peer.cert_sha256],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn get_peer(&self, node_id: &NodeId) -> Result<Option<PairedPeerRecord>> {
        let guard = self.lock()?;
        let row = guard
            .query_row(
                "SELECT node_id, display_name, cert_sha256, endpoint, manifest_json, last_seen_at
                 FROM mesh_peers WHERE node_id = ?1",
                params![node_id.as_str()],
                |row| {
                    let node_str: String = row.get(0)?;
                    let manifest_str: Option<String> = row.get(4)?;
                    let last_manifest = manifest_str
                        .as_deref()
                        .and_then(|s| serde_json::from_str::<CapabilityManifest>(s).ok());
                    Ok(PairedPeerRecord {
                        node_id: NodeId::new(node_str)
                            .unwrap_or_else(|_| NodeId::generate("invalid")),
                        display_name: row.get(1)?,
                        cert_sha256: row.get(2)?,
                        endpoint: row.get(3)?,
                        last_manifest,
                        last_seen_at: parse_dt(&row.get::<_, String>(5)?),
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn remove_peer(&self, node_id: &NodeId) -> Result<Option<PairedPeerRecord>> {
        let existing = self.get_peer(node_id)?;
        let Some(ref peer) = existing else {
            return Ok(None);
        };
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        tx.execute(
            "DELETE FROM mesh_peers WHERE node_id = ?1",
            params![node_id.as_str()],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO revoked_peer_certs (cert_sha256, node_id, revoked_at)
             VALUES (?1, ?2, ?3)",
            params![
                &peer.cert_sha256,
                peer.node_id.as_str(),
                Utc::now().to_rfc3339()
            ],
        )?;
        append_event_tx(
            &tx,
            "mesh.peer_removed",
            peer.node_id.as_str(),
            &serde_json::json!({
                "node_id": peer.node_id,
                "cert_sha256": peer.cert_sha256,
            }),
        )?;
        tx.commit()?;
        Ok(existing)
    }

    pub fn is_cert_revoked(&self, cert_sha256: &str) -> Result<bool> {
        let guard = self.lock()?;
        let hit: Option<String> = guard
            .query_row(
                "SELECT cert_sha256 FROM revoked_peer_certs WHERE cert_sha256 = ?1",
                params![cert_sha256],
                |r| r.get(0),
            )
            .optional()?;
        Ok(hit.is_some())
    }

    pub fn list_peers(&self) -> Result<Vec<PairedPeerRecord>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT node_id, display_name, cert_sha256, endpoint, manifest_json, last_seen_at
             FROM mesh_peers ORDER BY display_name ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let node_str: String = row.get(0)?;
            let manifest_str: Option<String> = row.get(4)?;
            let last_manifest = manifest_str
                .as_deref()
                .and_then(|s| serde_json::from_str::<CapabilityManifest>(s).ok());
            Ok(PairedPeerRecord {
                node_id: NodeId::new(node_str).unwrap_or_else(|_| NodeId::generate("invalid")),
                display_name: row.get(1)?,
                cert_sha256: row.get(2)?,
                endpoint: row.get(3)?,
                last_manifest,
                last_seen_at: parse_dt(&row.get::<_, String>(5)?),
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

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
        };

        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        tx.execute(
            "INSERT INTO goals (
                id, workspace_id, title, prompt, status,
                worktree_path, branch_name, conductor_node_id, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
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
            params![
                to_json_enum(status)?,
                now.to_rfc3339(),
                goal_id.to_string()
            ],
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
                "SELECT id, workspace_id, title, prompt, status, worktree_path,
                        branch_name, conductor_node_id, created_at, updated_at
                 FROM goals WHERE id = ?1",
                params![goal_id.to_string()],
                map_goal_row,
            )
            .optional()?;
        Ok(goal)
    }

    pub fn list_goals(&self) -> Result<Vec<Goal>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT id, workspace_id, title, prompt, status, worktree_path,
                    branch_name, conductor_node_id, created_at, updated_at
             FROM goals ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], map_goal_row)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn list_chat_goals(&self) -> Result<Vec<Goal>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT id, workspace_id, title, prompt, status, worktree_path,
                    branch_name, conductor_node_id, created_at, updated_at
             FROM goals WHERE workspace_id IS NULL ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], map_goal_row)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn list_coding_goals(&self) -> Result<Vec<Goal>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT id, workspace_id, title, prompt, status, worktree_path,
                    branch_name, conductor_node_id, created_at, updated_at
             FROM goals WHERE workspace_id IS NOT NULL ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], map_goal_row)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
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
        let mut stmt = guard.prepare(
            "SELECT goal_id FROM deleted_goals ORDER BY deleted_at DESC",
        )?;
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

    pub fn upsert_installed_model(&self, model: &InstalledModel) -> Result<()> {
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        tx.execute(
            "INSERT INTO installed_models (
                model_id, display_name, file_path, size_bytes, sha256,
                quantization, param_billions, recommended_context, source_url,
                bench_tok_per_sec, installed_at, mmproj_path, supports_vision, supports_audio
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT(model_id) DO UPDATE SET
                display_name = excluded.display_name,
                file_path = excluded.file_path,
                size_bytes = excluded.size_bytes,
                sha256 = excluded.sha256,
                quantization = excluded.quantization,
                param_billions = excluded.param_billions,
                recommended_context = excluded.recommended_context,
                source_url = excluded.source_url,
                bench_tok_per_sec = COALESCE(excluded.bench_tok_per_sec, installed_models.bench_tok_per_sec),
                installed_at = excluded.installed_at,
                mmproj_path = COALESCE(excluded.mmproj_path, installed_models.mmproj_path),
                supports_vision = excluded.supports_vision,
                supports_audio = excluded.supports_audio",
            params![
                &model.model_id,
                &model.display_name,
                &model.file_path,
                model.size_bytes as i64,
                &model.sha256,
                &model.quantization,
                model.param_billions,
                model.recommended_context,
                &model.source_url,
                model.bench_tok_per_sec,
                model.installed_at.to_rfc3339(),
                &model.mmproj_path,
                if model.supports_vision { 1i64 } else { 0i64 },
                if model.supports_audio { 1i64 } else { 0i64 },
            ],
        )?;
        append_event_tx(
            &tx,
            "model.installed",
            &model.model_id,
            &serde_json::to_value(model)?,
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn get_installed_model(&self, model_id: &str) -> Result<Option<InstalledModel>> {
        let guard = self.lock()?;
        let row = guard
            .query_row(
                "SELECT model_id, display_name, file_path, size_bytes, sha256,
                        quantization, param_billions, recommended_context, source_url,
                        bench_tok_per_sec, installed_at, mmproj_path, supports_vision, supports_audio
                 FROM installed_models WHERE model_id = ?1",
                params![model_id],
                map_installed_model_row,
            )
            .optional()?;
        Ok(row)
    }

    pub fn get_installed_model_by_sha256(&self, sha256: &str) -> Result<Option<InstalledModel>> {
        let normalized = sha256.trim().to_ascii_lowercase();
        let guard = self.lock()?;
        let row = guard
            .query_row(
                "SELECT model_id, display_name, file_path, size_bytes, sha256,
                        quantization, param_billions, recommended_context, source_url,
                        bench_tok_per_sec, installed_at, mmproj_path, supports_vision, supports_audio
                 FROM installed_models WHERE lower(sha256) = ?1 LIMIT 1",
                params![normalized],
                map_installed_model_row,
            )
            .optional()?;
        Ok(row)
    }

    pub fn list_installed_models(&self) -> Result<Vec<InstalledModel>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT model_id, display_name, file_path, size_bytes, sha256,
                    quantization, param_billions, recommended_context, source_url,
                    bench_tok_per_sec, installed_at, mmproj_path, supports_vision, supports_audio
             FROM installed_models ORDER BY installed_at DESC",
        )?;
        let rows = stmt.query_map([], map_installed_model_row)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn update_model_benchmark(&self, model_id: &str, bench_tok_per_sec: f32) -> Result<()> {
        let guard = self.lock()?;
        guard.execute(
            "UPDATE installed_models SET bench_tok_per_sec = ?1 WHERE model_id = ?2",
            params![bench_tok_per_sec, model_id],
        )?;
        Ok(())
    }

    pub fn remove_installed_model(&self, model_id: &str) -> Result<Option<InstalledModel>> {
        let existing = self.get_installed_model(model_id)?;
        if existing.is_none() {
            return Ok(None);
        }
        let mut guard = self.lock()?;
        let tx = guard.transaction()?;
        tx.execute(
            "DELETE FROM installed_models WHERE model_id = ?1",
            params![model_id],
        )?;
        append_event_tx(
            &tx,
            "model.removed",
            model_id,
            &serde_json::json!({ "model_id": model_id }),
        )?;
        tx.commit()?;
        Ok(existing)
    }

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
            .ok_or_else(|| {
                SymphonyError::NotFound(format!("active lease {lease_id} not found"))
            })?;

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

    /// Returns lightweight `(goal_id, updated_at, message_count)` summaries for all goals/chats
    /// to drive network-wide bidirectional chat synchronization across paired peers.
    pub fn list_chat_digests(&self) -> Result<Vec<(Uuid, DateTime<Utc>, usize)>> {
        let guard = self.lock()?;
        let mut stmt = guard.prepare(
            "SELECT g.id, g.updated_at, COUNT(m.id)
             FROM goals g
             LEFT JOIN messages m ON m.goal_id = g.id
             GROUP BY g.id
             ORDER BY g.updated_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            let id = parse_uuid(&row.get::<_, String>(0)?);
            let updated_at = parse_dt(&row.get::<_, String>(1)?);
            let count: i64 = row.get(2)?;
            Ok((id, updated_at, count.max(0) as usize))
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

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
            if requeue { "task.requeued_on_error" } else { "task.failed" },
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
        Ok(Some(GoalDetailBundle {
            goal,
            workspace,
            tasks,
            leases,
            runs,
            messages,
            artifacts,
            tool_invocations,
        }))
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
        tx.execute(
            "INSERT INTO goals (
                id, workspace_id, title, prompt, status,
                worktree_path, branch_name, conductor_node_id, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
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
                updated_at = CASE
                    WHEN excluded.updated_at > goals.updated_at THEN excluded.updated_at
                    ELSE goals.updated_at
                END",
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
            ],
        )?;

        for t in &bundle.tasks {
            tx.execute(
                "INSERT INTO tasks (
                    id, goal_id, parent_task_id, role, title, status,
                    depends_on_json, packet_json, assigned_node_id, retry_count, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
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
                    to_json_enum(t.role)?,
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

        tx.commit()?;
        Ok(())
    }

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
        let rec = ToolInvocationRecord {
            id: Uuid::now_v7(),
            goal_id,
            task_id,
            tool_name: tool_name.to_string(),
            arguments_json: arguments_json.to_string(),
            output_preview: output_preview.chars().take(4_000).collect(),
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

    pub fn list_tool_invocations_for_goal(&self, goal_id: Uuid) -> Result<Vec<ToolInvocationRecord>> {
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

    pub fn insert_automation(&self, auto: &Automation) -> Result<()> {
        let guard = self.lock()?;
        let schedule_json = serde_json::to_string(&auto.schedule)?;
        let thinking_str = to_json_enum(auto.thinking_level)?;
        let last_status_str = auto
            .last_run_status
            .map(to_json_enum)
            .transpose()?;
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
        let last_status_str = auto
            .last_run_status
            .map(to_json_enum)
            .transpose()?;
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
                .query_map(params![auto_id.to_string(), clamped], map_automation_run_row)?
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

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| SymphonyError::Validation("SQLite connection mutex poisoned".into()))
    }
}

fn append_event_tx(
    tx: &rusqlite::Transaction<'_>,
    event_type: &str,
    aggregate_id: &str,
    payload: &serde_json::Value,
) -> Result<()> {
    tx.execute(
        "INSERT INTO domain_events (event_type, aggregate_id, payload_json, created_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![
            event_type,
            aggregate_id,
            serde_json::to_string(payload)?,
            Utc::now().to_rfc3339(),
        ],
    )?;
    Ok(())
}

fn map_workspace_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RegisteredWorkspace> {
    let owner_node: Option<String> = row.get(5)?;
    Ok(RegisteredWorkspace {
        id: parse_uuid(&row.get::<_, String>(0)?),
        name: row.get(1)?,
        root_path: row.get(2)?,
        default_branch: row.get(3)?,
        test_command: row.get(4)?,
        owner_node_id: owner_node.and_then(|s| NodeId::new(s).ok()),
        owner_display_name: row.get(6)?,
        created_at: parse_dt(&row.get::<_, String>(7)?),
    })
}

fn map_task_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskNode> {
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

fn map_goal_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Goal> {
    let status_s: String = row.get(4)?;
    let conductor: Option<String> = row.get(7)?;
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
    })
}

fn map_installed_model_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<InstalledModel> {
    let size_i64: i64 = row.get(3)?;
    let supports_vision: i64 = row.get::<_, Option<i64>>(12)?.unwrap_or(0);
    let supports_audio: i64 = row.get::<_, Option<i64>>(13)?.unwrap_or(0);
    Ok(InstalledModel {
        model_id: row.get(0)?,
        display_name: row.get(1)?,
        file_path: row.get(2)?,
        size_bytes: size_i64.max(0) as u64,
        sha256: row.get(4)?,
        quantization: row.get(5)?,
        param_billions: row.get(6)?,
        recommended_context: row.get(7)?,
        source_url: row.get(8)?,
        bench_tok_per_sec: row.get(9)?,
        mmproj_path: row.get(11)?,
        supports_vision: supports_vision != 0,
        supports_audio: supports_audio != 0,
        installed_at: parse_dt(&row.get::<_, String>(10)?),
    })
}

fn map_automation_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Automation> {
    let ws_raw: Option<String> = row.get(3)?;
    let thinking_raw: String = row.get(5)?;
    let schedule_raw: String = row.get(8)?;
    let next_raw: Option<String> = row.get(10)?;
    let last_raw: Option<String> = row.get(11)?;
    let last_status_raw: Option<String> = row.get(12)?;

    let schedule: AutomationSchedule =
        serde_json::from_str(&schedule_raw).unwrap_or_default();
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

fn to_json_enum<T: Serialize>(val: T) -> Result<String> {
    match serde_json::to_value(val)? {
        serde_json::Value::String(s) => Ok(s),
        other => Ok(other.to_string()),
    }
}

fn from_json_enum<T: for<'de> Deserialize<'de>>(raw: &str) -> Result<T> {
    Ok(serde_json::from_value(serde_json::Value::String(
        raw.to_string(),
    ))?)
}

fn parse_uuid(s: &str) -> Uuid {
    Uuid::parse_str(s).unwrap_or_else(|_| Uuid::nil())
}

fn parse_dt(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

#[cfg(test)]
mod workspace_sync_tests {
    use super::*;

    #[test]
    fn same_root_path_across_different_owners_coexists_and_prunes_cleanly() {
        let store = SymphonyStore::open_in_memory().unwrap();
        let mac_id = NodeId::new("node_macos_11111111").unwrap();
        let linux_id = NodeId::new("node_linux_22222222").unwrap();

        let local_ws = store
            .register_workspace_with_meta(
                "symphony",
                "/shared/path/symphony",
                "main",
                None,
                Some(mac_id.clone()),
                Some("MacBook".into()),
            )
            .unwrap();

        let remote_ws = RegisteredWorkspace {
            id: Uuid::now_v7(),
            name: "symphony".into(),
            root_path: "/shared/path/symphony".into(),
            default_branch: "main".into(),
            test_command: None,
            owner_node_id: Some(linux_id.clone()),
            owner_display_name: Some("Linux Workstation".into()),
            created_at: Utc::now(),
        };
        store.upsert_workspace_record(&remote_ws).unwrap();

        let all = store.list_workspaces().unwrap();
        assert_eq!(all.len(), 2, "same root_path on different owners must coexist");
        assert!(all.iter().any(|w| w.id == local_ws.id));
        assert!(all.iter().any(|w| w.id == remote_ws.id));

        // Pruning remote peer's workspaces with empty keep_ids removes only remote_ws
        let pruned = store.prune_peer_workspaces(&linux_id, &[]).unwrap();
        assert_eq!(pruned, 1);

        let remaining = store.list_workspaces().unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, local_ws.id);
    }

    #[test]
    fn update_goal_title_replaces_default_title() {
        let store = SymphonyStore::open_in_memory().unwrap();
        let goal = store
            .create_goal(None, "New Chat", "New Chat", None)
            .unwrap();
        assert_eq!(goal.title, "New Chat");

        store
            .update_goal_title(goal.id, "Fix Rust Lifetime Error")
            .unwrap();
        let reloaded = store.get_goal(goal.id).unwrap().unwrap();
        assert_eq!(reloaded.title, "Fix Rust Lifetime Error");
    }

    #[test]
    fn deleted_goal_tombstone_blocks_bundle_resurrection() {
        let store = SymphonyStore::open_in_memory().unwrap();
        let goal = store
            .create_goal(None, "Temporary Chat", "Temporary Chat", None)
            .unwrap();
        let bundle = store.get_goal_bundle(goal.id).unwrap().unwrap();

        assert!(store.delete_goal(goal.id).unwrap());
        assert!(store.get_goal(goal.id).unwrap().is_none());
        assert!(store.is_goal_deleted(goal.id).unwrap());
        assert!(store.list_deleted_goal_ids().unwrap().contains(&goal.id));

        // Re-syncing the same bundle from a stale peer must NOT resurrect the deleted goal.
        store.sync_goal_bundle(&bundle).unwrap();
        assert!(store.get_goal(goal.id).unwrap().is_none());
    }

    #[test]
    fn automations_crud_due_queries_runs_and_stale_recovery() {
        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("demo-repo", "/tmp/demo-repo", "main")
            .unwrap();
        let goal = store
            .create_goal(Some(ws.id), "Daily Check · Run 1", "Run tests", None)
            .unwrap();

        let now = Utc::now();
        let auto = Automation {
            id: Uuid::now_v7(),
            name: "Daily Check".into(),
            prompt: "Run cargo test".into(),
            workspace_id: Some(ws.id),
            agent_mode: "agent".into(),
            thinking_level: ThinkingLevel::Auto,
            model_id: None,
            target_node_id: None,
            schedule: AutomationSchedule::Interval { every_minutes: 30 },
            enabled: true,
            next_run_at: Some(now - Duration::minutes(1)),
            last_run_at: None,
            last_run_status: None,
            created_at: now,
            updated_at: now,
        };
        store.insert_automation(&auto).unwrap();

        let due = store.list_due_automations(now).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, auto.id);

        let run = AutomationRun {
            id: Uuid::now_v7(),
            automation_id: auto.id,
            goal_id: Some(goal.id),
            trigger: AutomationTriggerSource::Schedule,
            status: AutomationRunStatus::Running,
            output_preview: None,
            error_text: None,
            tool_calls_count: 0,
            started_at: now,
            ended_at: None,
        };
        store.insert_automation_run(&run).unwrap();

        // Simulate daemon restart while a run was still in-flight.
        let cleaned = store.mark_stale_running_automation_runs_failed().unwrap();
        assert_eq!(cleaned, 1);

        let runs = store.list_automation_runs(Some(auto.id), 10).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, AutomationRunStatus::Failed);
        assert!(runs[0].error_text.is_some());

        // Deleting the automation cascades runs, but preserves the linked Orchestrate goal.
        assert!(store.delete_automation(auto.id).unwrap());
        assert!(store.list_automation_runs(Some(auto.id), 10).unwrap().is_empty());
        assert!(store.get_goal(goal.id).unwrap().is_some());
    }
}
