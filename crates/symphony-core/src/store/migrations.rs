use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};

use crate::error::Result;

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

const MIGRATION_0010_PEER_MODEL_PROFILES: &str = r#"
CREATE TABLE IF NOT EXISTS peer_model_profiles (
    node_id TEXT NOT NULL,
    model_id TEXT NOT NULL,
    completed_turns INTEGER NOT NULL DEFAULT 0,
    yield_count INTEGER NOT NULL DEFAULT 0,
    truncation_count INTEGER NOT NULL DEFAULT 0,
    error_count INTEGER NOT NULL DEFAULT 0,
    ema_decode_tok_per_sec REAL,
    ema_prefill_ms REAL,
    ema_prefill_tok_per_sec REAL,
    last_updated_at TEXT NOT NULL,
    PRIMARY KEY (node_id, model_id)
);
CREATE INDEX IF NOT EXISTS idx_peer_model_profiles_node
    ON peer_model_profiles (node_id, last_updated_at DESC);
"#;

const MIGRATION_0011_EXTERNAL_PROVIDERS: &str = r#"
CREATE TABLE IF NOT EXISTS external_providers (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    preset TEXT NOT NULL,
    protocol TEXT NOT NULL,
    base_url TEXT NOT NULL,
    key_mask TEXT,
    has_api_key INTEGER NOT NULL DEFAULT 0,
    enabled INTEGER NOT NULL DEFAULT 1,
    status TEXT NOT NULL DEFAULT 'untested',
    last_error TEXT,
    latency_ms INTEGER,
    models_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS external_provider_policy (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    routing_mode TEXT NOT NULL DEFAULT 'explicit',
    confirm_workspace_files INTEGER NOT NULL DEFAULT 1,
    share_with_lan INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL
);
"#;

struct Migration {
    version: i64,
    sql: &'static str,
    disable_foreign_keys: bool,
}

const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        sql: MIGRATION_0001_INITIAL,
        disable_foreign_keys: false,
    },
    Migration {
        version: 2,
        sql: MIGRATION_0002_INSTALLED_MODELS,
        disable_foreign_keys: false,
    },
    Migration {
        version: 3,
        sql: MIGRATION_0003_REVOKED_PEERS,
        disable_foreign_keys: false,
    },
    Migration {
        version: 4,
        sql: MIGRATION_0004_ORCHESTRATOR_WORKSPACES,
        disable_foreign_keys: false,
    },
    Migration {
        version: 5,
        sql: MIGRATION_0005_SKILLS_AND_TOOLS,
        disable_foreign_keys: false,
    },
    Migration {
        version: 6,
        sql: MIGRATION_0006_WORKSPACE_OWNER_SCOPE,
        disable_foreign_keys: true,
    },
    Migration {
        version: 7,
        sql: MIGRATION_0007_DELETED_GOAL_TOMBSTONES,
        disable_foreign_keys: false,
    },
    Migration {
        version: 8,
        sql: MIGRATION_0008_MULTIMODAL_AND_ATTACHMENTS,
        disable_foreign_keys: false,
    },
    Migration {
        version: 9,
        sql: MIGRATION_0009_AUTOMATIONS,
        disable_foreign_keys: false,
    },
    Migration {
        version: 10,
        sql: MIGRATION_0010_PEER_MODEL_PROFILES,
        disable_foreign_keys: false,
    },
    Migration {
        version: 11,
        sql: MIGRATION_0011_EXTERNAL_PROVIDERS,
        disable_foreign_keys: false,
    },
];

pub(super) fn run_migrations(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            applied_at TEXT NOT NULL
        );",
    )?;

    for migration in MIGRATIONS {
        let applied: Option<i64> = conn
            .query_row(
                "SELECT version FROM schema_migrations WHERE version = ?1",
                params![migration.version],
                |row| row.get(0),
            )
            .optional()?;

        if applied.is_none() {
            if migration.disable_foreign_keys {
                conn.pragma_update(None, "foreign_keys", "OFF")?;
                let mig_res = conn.execute_batch(migration.sql);
                let _ = conn.pragma_update(None, "foreign_keys", "ON");
                mig_res?;
            } else {
                conn.execute_batch(migration.sql)?;
            }
            conn.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
                params![migration.version, Utc::now().to_rfc3339()],
            )?;
        }
    }

    Ok(())
}
