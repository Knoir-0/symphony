use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};

use crate::error::Result;

/// Idempotent base schema (`CREATE TABLE IF NOT EXISTS` / `CREATE INDEX IF NOT EXISTS`).
/// Squashed pre-1.0 schema (legacy databases already record versions `1..=12` in
/// `schema_migrations`); add new numbered entries to `MIGRATIONS` starting at version 14.
const MIGRATION_0001_INITIAL: &str = r#"
CREATE TABLE IF NOT EXISTS mesh_peers (
    node_id TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    cert_sha256 TEXT NOT NULL,
    endpoint TEXT,
    manifest_json TEXT,
    sync_scope TEXT NOT NULL DEFAULT 'compute_and_workspaces',
    last_seen_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS workspaces (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    root_path TEXT NOT NULL,
    default_branch TEXT NOT NULL,
    created_at TEXT NOT NULL,
    test_command TEXT,
    owner_node_id TEXT,
    owner_display_name TEXT,
    owner_platform TEXT,
    UNIQUE(owner_node_id, root_path)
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
    updated_at TEXT NOT NULL,
    last_read_at TEXT,
    last_mode TEXT,
    last_model_id TEXT,
    last_thinking_level TEXT,
    last_target_node_id TEXT
);
CREATE INDEX IF NOT EXISTS idx_goals_status ON goals(status, updated_at DESC);

CREATE TABLE IF NOT EXISTS tasks (
    id TEXT PRIMARY KEY,
    goal_id TEXT NOT NULL REFERENCES goals(id) ON DELETE CASCADE,
    parent_task_id TEXT REFERENCES tasks(id) ON DELETE SET NULL,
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
    attachments_json TEXT NOT NULL DEFAULT '[]',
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
    mmproj_path TEXT,
    supports_vision INTEGER NOT NULL DEFAULT 0,
    supports_audio INTEGER NOT NULL DEFAULT 0,
    thinking_levels_json TEXT,
    installed_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_installed_models_sha256 ON installed_models(sha256);

CREATE TABLE IF NOT EXISTS custom_catalog_entries (
    id TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    format TEXT NOT NULL,
    source_url TEXT,
    sha256 TEXT NOT NULL DEFAULT '',
    size_bytes INTEGER NOT NULL DEFAULT 0,
    quantization TEXT NOT NULL DEFAULT 'CUSTOM',
    param_billions INTEGER NOT NULL DEFAULT 0,
    recommended_context INTEGER NOT NULL DEFAULT 16384,
    added_by_node_id TEXT NOT NULL DEFAULT '',
    added_by_node_name TEXT NOT NULL DEFAULT '',
    updated_at TEXT NOT NULL,
    deleted_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_custom_catalog_sha256 ON custom_catalog_entries(sha256);
CREATE INDEX IF NOT EXISTS idx_custom_catalog_updated ON custom_catalog_entries(updated_at DESC);

CREATE TABLE IF NOT EXISTS revoked_peer_certs (
    cert_sha256 TEXT PRIMARY KEY,
    node_id TEXT NOT NULL,
    revoked_at TEXT NOT NULL
);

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
    deleted_at TEXT,
    UNIQUE(workspace_id, key)
);
CREATE INDEX IF NOT EXISTS idx_workspace_memories_ws ON workspace_memories(workspace_id, updated_at DESC);

CREATE TABLE IF NOT EXISTS mcp_servers (
    name TEXT PRIMARY KEY,
    transport_json TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS deleted_goals (
    goal_id TEXT PRIMARY KEY,
    deleted_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS deleted_automations (
    automation_id TEXT PRIMARY KEY,
    deleted_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS automations (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    prompt TEXT NOT NULL,
    workspace_id TEXT REFERENCES workspaces(id) ON DELETE SET NULL,
    agent_mode TEXT NOT NULL DEFAULT 'agent',
    thinking_level TEXT NOT NULL DEFAULT 'auto',
    model_id TEXT,
    owner_node_id TEXT NOT NULL DEFAULT '',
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

CREATE TABLE IF NOT EXISTS goal_questions (
    id TEXT PRIMARY KEY,
    goal_id TEXT NOT NULL REFERENCES goals(id) ON DELETE CASCADE,
    batch_id TEXT NOT NULL,
    sort_order INTEGER NOT NULL DEFAULT 0,
    question TEXT NOT NULL,
    multi_select INTEGER NOT NULL DEFAULT 0,
    options_json TEXT NOT NULL DEFAULT '[]',
    status TEXT NOT NULL DEFAULT 'pending',
    selected_options_json TEXT NOT NULL DEFAULT '[]',
    custom_answer TEXT,
    created_at TEXT NOT NULL,
    answered_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_goal_questions_goal_status
    ON goal_questions(goal_id, status, created_at, sort_order);

CREATE TABLE IF NOT EXISTS permission_rules (
    id TEXT PRIMARY KEY,
    scope TEXT NOT NULL,
    workspace_id TEXT REFERENCES workspaces(id) ON DELETE CASCADE,
    matcher_json TEXT NOT NULL,
    decision TEXT NOT NULL,
    description TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_permission_rules_scope_ws
    ON permission_rules(scope, workspace_id, created_at);

CREATE TABLE IF NOT EXISTS permission_approvals (
    id TEXT PRIMARY KEY,
    goal_id TEXT NOT NULL REFERENCES goals(id) ON DELETE CASCADE,
    call_id TEXT NOT NULL,
    tool_name TEXT NOT NULL,
    arguments_json TEXT NOT NULL,
    summary TEXT NOT NULL,
    reason TEXT NOT NULL,
    suggested_rule_json TEXT,
    status TEXT NOT NULL DEFAULT 'pending',
    created_at TEXT NOT NULL,
    resolved_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_permission_approvals_goal_status
    ON permission_approvals(goal_id, status, created_at);

CREATE TABLE IF NOT EXISTS permission_trust_profiles (
    scope_key TEXT PRIMARY KEY,
    workspace_id TEXT REFERENCES workspaces(id) ON DELETE CASCADE,
    profile TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT
);
"#;

struct Migration {
    version: i64,
    sql: &'static str,
    disable_foreign_keys: bool,
}

const MIGRATION_0013_CHANGE_CHECKPOINTS: &str = r#"
CREATE TABLE IF NOT EXISTS change_checkpoints (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    goal_id TEXT NOT NULL REFERENCES goals(id) ON DELETE CASCADE,
    run_id TEXT REFERENCES automation_runs(id) ON DELETE SET NULL,
    turn_message_id TEXT,
    agent_role TEXT NOT NULL,
    agent_label TEXT NOT NULL,
    branch_name TEXT NOT NULL,
    worktree_path TEXT NOT NULL,
    commit_sha TEXT NOT NULL,
    parent_sha TEXT,
    summary TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'active',
    reverted_by_sha TEXT,
    created_at TEXT NOT NULL,
    reverted_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_change_checkpoints_goal
    ON change_checkpoints(goal_id, created_at ASC);
CREATE INDEX IF NOT EXISTS idx_change_checkpoints_run
    ON change_checkpoints(run_id, created_at ASC);
CREATE INDEX IF NOT EXISTS idx_change_checkpoints_commit
    ON change_checkpoints(commit_sha);

CREATE TABLE IF NOT EXISTS change_checkpoint_files (
    checkpoint_id TEXT NOT NULL REFERENCES change_checkpoints(id) ON DELETE CASCADE,
    file_path TEXT NOT NULL,
    additions INTEGER NOT NULL DEFAULT 0,
    deletions INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL DEFAULT 'active',
    reverted_by_sha TEXT,
    PRIMARY KEY (checkpoint_id, file_path)
);
CREATE INDEX IF NOT EXISTS idx_change_checkpoint_files_cp
    ON change_checkpoint_files(checkpoint_id);
"#;

const MIGRATION_0014_GOAL_TRANSCRIPTS: &str = r#"
CREATE TABLE IF NOT EXISTS goal_transcripts (
    goal_id TEXT PRIMARY KEY REFERENCES goals(id) ON DELETE CASCADE,
    last_persisted_msg_count INTEGER NOT NULL,
    last_persisted_msg_id TEXT,
    read_only INTEGER NOT NULL DEFAULT 0,
    include_media INTEGER NOT NULL DEFAULT 0,
    transcript_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
"#;

const MIGRATION_0015_SUBAGENT_RUNS: &str = r#"
CREATE TABLE IF NOT EXISTS subagent_runs (
    id TEXT PRIMARY KEY,
    parent_goal_id TEXT NOT NULL REFERENCES goals(id) ON DELETE CASCADE,
    role TEXT NOT NULL,
    task TEXT NOT NULL,
    mode TEXT NOT NULL,
    route_label TEXT NOT NULL,
    node_id TEXT,
    model_id TEXT,
    status TEXT NOT NULL DEFAULT 'running',
    turns_used INTEGER NOT NULL DEFAULT 0,
    tokens_generated INTEGER NOT NULL DEFAULT 0,
    duration_ms INTEGER NOT NULL DEFAULT 0,
    summary_output TEXT,
    modified_files_json TEXT NOT NULL DEFAULT '[]',
    trace_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL,
    completed_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_subagent_runs_goal
    ON subagent_runs(parent_goal_id, created_at ASC);
"#;

const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 13,
        sql: MIGRATION_0013_CHANGE_CHECKPOINTS,
        disable_foreign_keys: false,
    },
    Migration {
        version: 14,
        sql: MIGRATION_0014_GOAL_TRANSCRIPTS,
        disable_foreign_keys: false,
    },
    Migration {
        version: 15,
        sql: MIGRATION_0015_SUBAGENT_RUNS,
        disable_foreign_keys: false,
    },
    // Pre-existing databases that already recorded an earlier version 15 skipped
    // MIGRATION_0015_SUBAGENT_RUNS; re-run the idempotent DDL as version 16.
    Migration {
        version: 16,
        sql: MIGRATION_0015_SUBAGENT_RUNS,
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

    // Always ensure the idempotent base schema exists.
    conn.execute_batch(MIGRATION_0001_INITIAL)?;
    conn.execute(
        "INSERT OR IGNORE INTO schema_migrations (version, applied_at) VALUES (1, ?1)",
        params![Utc::now().to_rfc3339()],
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

    // Ensure additive columns exist on pre-existing databases.
    ensure_column_exists(conn, "installed_models", "thinking_levels_json", "TEXT")?;
    ensure_column_exists(
        conn,
        "automations",
        "owner_node_id",
        "TEXT NOT NULL DEFAULT ''",
    )?;
    ensure_column_exists(conn, "automations", "trust_profile", "TEXT")?;
    ensure_column_exists(conn, "automations", "approval_timeout_secs", "INTEGER")?;
    ensure_column_exists(conn, "workspaces", "owner_platform", "TEXT")?;
    ensure_column_exists(conn, "workspace_memories", "deleted_at", "TEXT")?;
    ensure_column_exists(conn, "permission_rules", "deleted_at", "TEXT")?;
    ensure_column_exists(conn, "permission_trust_profiles", "deleted_at", "TEXT")?;
    ensure_column_exists(
        conn,
        "mesh_peers",
        "sync_scope",
        "TEXT NOT NULL DEFAULT 'compute_and_workspaces'",
    )?;
    if ensure_column_exists(conn, "goals", "last_read_at", "TEXT")? {
        conn.execute(
            "UPDATE goals SET last_read_at = updated_at WHERE last_read_at IS NULL",
            [],
        )?;
    }
    ensure_column_exists(conn, "goals", "last_mode", "TEXT")?;
    ensure_column_exists(conn, "goals", "last_model_id", "TEXT")?;
    ensure_column_exists(conn, "goals", "last_thinking_level", "TEXT")?;
    ensure_column_exists(conn, "goals", "last_target_node_id", "TEXT")?;
    ensure_column_exists(conn, "permission_approvals", "subagent_id", "TEXT")?;
    ensure_column_exists(conn, "permission_approvals", "subagent_role", "TEXT")?;

    // Clean up legacy unused tables/columns on pre-existing databases.
    conn.execute_batch(
        "DROP INDEX IF EXISTS idx_conversation_memories_goal;
         DROP TABLE IF EXISTS conversation_memories;",
    )?;
    drop_column_if_exists(conn, "tasks", "role")?;
    purge_legacy_removed_tool_permissions(conn)?;

    Ok(())
}

fn table_exists(conn: &Connection, table: &str) -> Result<bool> {
    let exists: Option<String> = conn
        .query_row(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?1",
            params![table],
            |row| row.get(0),
        )
        .optional()?;
    Ok(exists.is_some())
}

fn is_legacy_removed_matcher_json(raw: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|v| {
            v.get("kind")
                .and_then(|k| k.as_str())
                .map(|s| matches!(s, "shell" | "git"))
        })
        .unwrap_or(false)
}

fn is_legacy_removed_tool_name(name: &str) -> bool {
    matches!(
        name,
        "run_shell" | "git" | "git_read" | "git_commit" | "git_remote"
    )
}

/// Removes legacy `"kind": "shell"` / `"kind": "git"` permission rules and clears/denies legacy
/// shell/git approval metadata on pre-existing databases so strict `PermissionMatcher`
/// deserialization never fails after `run_shell` and `git` tool removal.
fn purge_legacy_removed_tool_permissions(conn: &Connection) -> Result<()> {
    if table_exists(conn, "permission_rules")? {
        let legacy_ids: Vec<String> = {
            let mut stmt = conn.prepare("SELECT id, matcher_json FROM permission_rules")?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            let mut ids = Vec::new();
            for row in rows {
                let (id, matcher_json) = row?;
                if is_legacy_removed_matcher_json(&matcher_json) {
                    ids.push(id);
                }
            }
            ids
        };
        for id in legacy_ids {
            conn.execute("DELETE FROM permission_rules WHERE id = ?1", params![id])?;
        }
    }

    if table_exists(conn, "permission_approvals")? {
        let approvals: Vec<(String, String, String, Option<String>)> = {
            let mut stmt = conn.prepare(
                "SELECT id, tool_name, status, suggested_rule_json FROM permission_approvals",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            out
        };
        let now = Utc::now().to_rfc3339();
        for (id, tool_name, status, suggested_json) in approvals {
            let clear_suggested = suggested_json
                .as_deref()
                .is_some_and(is_legacy_removed_matcher_json);
            let deny_pending_removed =
                is_legacy_removed_tool_name(&tool_name) && status == "pending";
            if clear_suggested && deny_pending_removed {
                conn.execute(
                    "UPDATE permission_approvals
                     SET suggested_rule_json = NULL, status = 'denied', resolved_at = COALESCE(resolved_at, ?1)
                     WHERE id = ?2",
                    params![now, id],
                )?;
            } else if clear_suggested {
                conn.execute(
                    "UPDATE permission_approvals SET suggested_rule_json = NULL WHERE id = ?1",
                    params![id],
                )?;
            } else if deny_pending_removed {
                conn.execute(
                    "UPDATE permission_approvals
                     SET status = 'denied', resolved_at = COALESCE(resolved_at, ?1)
                     WHERE id = ?2",
                    params![now, id],
                )?;
            }
        }
    }

    Ok(())
}

fn drop_column_if_exists(conn: &Connection, table: &str, column: &str) -> Result<()> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = stmt.query([])?;
    let mut found = false;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name.eq_ignore_ascii_case(column) {
            found = true;
            break;
        }
    }
    drop(rows);
    drop(stmt);
    if found {
        conn.execute(&format!("ALTER TABLE {table} DROP COLUMN {column}"), [])?;
    }
    Ok(())
}

fn ensure_column_exists(
    conn: &Connection,
    table: &str,
    column: &str,
    col_type: &str,
) -> Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = stmt.query([])?;
    let mut found = false;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name.eq_ignore_ascii_case(column) {
            found = true;
            break;
        }
    }
    drop(rows);
    drop(stmt);
    if !found {
        conn.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {column} {col_type}"),
            [],
        )?;
        return Ok(true);
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_change_checkpoints_on_legacy_db_with_versions_1_to_12() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE schema_migrations (
                version INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );",
        )
        .unwrap();
        for v in 1..=12_i64 {
            conn.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, '2026-12-12T00:00:00Z')",
                params![v],
            )
            .unwrap();
        }

        run_migrations(&conn).unwrap();

        let tables: Vec<String> = {
            let mut stmt = conn
                .prepare(
                    "SELECT name FROM sqlite_master WHERE type = 'table' AND name IN ('change_checkpoints', 'change_checkpoint_files') ORDER BY name",
                )
                .unwrap();
            stmt.query_map([], |row| row.get(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect()
        };
        assert_eq!(
            tables,
            vec!["change_checkpoint_files", "change_checkpoints"]
        );
    }

    #[test]
    fn purges_legacy_shell_and_git_permission_rules_and_approvals() {
        let conn = Connection::open_in_memory().unwrap();
        run_migrations(&conn).unwrap();

        let now = "2026-12-12T00:00:00Z";
        conn.execute(
            "INSERT INTO goals (id, title, prompt, status, created_at, updated_at)
             VALUES (?1, 'Goal', 'Desc', 'queued', ?2, ?2)",
            params!["00000000-0000-0000-0000-000000000010", now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO permission_rules (id, scope, workspace_id, matcher_json, decision, description, created_at, updated_at)
             VALUES (?1, 'global', NULL, ?2, 'allow', 'legacy shell', ?3, ?3)",
            params![
                "00000000-0000-0000-0000-000000000001",
                r#"{"kind":"shell","command_prefix":"cargo test"}"#,
                now
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO permission_rules (id, scope, workspace_id, matcher_json, decision, description, created_at, updated_at)
             VALUES (?1, 'global', NULL, ?2, 'allow', 'keep file rule', ?3, ?3)",
            params![
                "00000000-0000-0000-0000-000000000002",
                r#"{"kind":"file","actions":["read"],"glob":"**"}"#,
                now
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO permission_rules (id, scope, workspace_id, matcher_json, decision, description, created_at, updated_at)
             VALUES (?1, 'global', NULL, ?2, 'allow', 'legacy git', ?3, ?3)",
            params![
                "00000000-0000-0000-0000-000000000004",
                r#"{"kind":"git","actions":["status"]}"#,
                now
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO permission_approvals (id, goal_id, call_id, tool_name, arguments_json, summary, reason, suggested_rule_json, status, created_at)
             VALUES (?1, ?2, 'call_1', 'run_shell', '{\"command\":\"cargo test\"}', 'Run shell', 'ask', ?3, 'pending', ?4)",
            params![
                "00000000-0000-0000-0000-000000000003",
                "00000000-0000-0000-0000-000000000010",
                r#"{"kind":"shell","command_prefix":"cargo test"}"#,
                now
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO permission_approvals (id, goal_id, call_id, tool_name, arguments_json, summary, reason, suggested_rule_json, status, created_at)
             VALUES (?1, ?2, 'call_2', 'git', '{\"action\":\"push\"}', 'git push', 'ask', ?3, 'pending', ?4)",
            params![
                "00000000-0000-0000-0000-000000000005",
                "00000000-0000-0000-0000-000000000010",
                r#"{"kind":"git","actions":["push"],"target_glob":"origin"}"#,
                now
            ],
        )
        .unwrap();

        // Re-running migrations on the pre-existing DB must purge legacy shell and git rows.
        run_migrations(&conn).unwrap();

        let remaining_rule_ids: Vec<String> = {
            let mut stmt = conn
                .prepare("SELECT id FROM permission_rules ORDER BY id")
                .unwrap();
            stmt.query_map([], |row| row.get(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect()
        };
        assert_eq!(
            remaining_rule_ids,
            vec!["00000000-0000-0000-0000-000000000002"]
        );

        for approval_id in [
            "00000000-0000-0000-0000-000000000003",
            "00000000-0000-0000-0000-000000000005",
        ] {
            let (status, suggested, resolved): (String, Option<String>, Option<String>) = conn
                .query_row(
                    "SELECT status, suggested_rule_json, resolved_at FROM permission_approvals WHERE id = ?1",
                    params![approval_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .unwrap();
            assert_eq!(status, "denied");
            assert!(suggested.is_none());
            assert!(resolved.is_some());
        }
    }

    #[test]
    fn migration_16_creates_subagent_runs_when_version_15_already_recorded() {
        let conn = Connection::open_in_memory().unwrap();
        run_migrations(&conn).unwrap();

        // Simulate a pre-existing DB that already had an older version 15 recorded
        // without the `subagent_runs` table and without version 16 applied yet.
        conn.execute_batch("DROP TABLE subagent_runs;").unwrap();
        conn.execute("DELETE FROM schema_migrations WHERE version >= 16", [])
            .unwrap();

        run_migrations(&conn).unwrap();

        let table_exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'subagent_runs'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(table_exists, 1);

        let v16_recorded: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM schema_migrations WHERE version = 16",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(v16_recorded, 1);
    }
}
