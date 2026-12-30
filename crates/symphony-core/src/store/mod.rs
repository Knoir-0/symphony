mod automations;
mod checkpoints;
mod goals;
mod migrations;
mod models;
mod notifications;
mod peers;
mod permissions;
mod providers;
mod skills;
pub use skills::{memory_path_matches_prefix, normalize_memory_path, normalize_memory_prefix};
mod tasks;
mod workspaces;

use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::{CapabilityManifest, NodeId, PeerSyncScope};
use crate::error::{Result, SymphonyError};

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
    #[serde(default)]
    pub sync_scope: PeerSyncScope,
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

        migrations::run_migrations(&conn)?;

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

    pub(super) fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| SymphonyError::Validation("SQLite connection mutex poisoned".into()))
    }
}

pub(super) fn append_event_tx(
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

pub(super) fn to_json_enum<T: Serialize>(val: T) -> Result<String> {
    match serde_json::to_value(val)? {
        serde_json::Value::String(s) => Ok(s),
        other => Ok(other.to_string()),
    }
}

pub(super) fn from_json_enum<T: for<'de> Deserialize<'de>>(raw: &str) -> Result<T> {
    Ok(serde_json::from_value(serde_json::Value::String(
        raw.to_string(),
    ))?)
}

pub(super) fn parse_uuid(s: &str) -> Uuid {
    Uuid::parse_str(s).unwrap_or_else(|_| Uuid::nil())
}

pub(super) fn parse_dt(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

#[cfg(test)]
mod workspace_sync_tests {
    use chrono::Duration;

    use crate::domain::{
        Automation, AutomationRun, AutomationRunStatus, AutomationTriggerSource,
        RegisteredWorkspace, ThinkingLevel,
    };
    use crate::schedule::AutomationSchedule;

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
            owner_platform: None,
            created_at: Utc::now(),
        };
        store.upsert_workspace_record(&remote_ws).unwrap();

        let all = store.list_workspaces().unwrap();
        assert_eq!(
            all.len(),
            2,
            "same root_path on different owners must coexist"
        );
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
            owner_node_id: "node-local".into(),
            target_node_id: Some("node-local".into()),
            schedule: AutomationSchedule::Interval {
                every_minutes: 30,
                start_at: None,
            },
            enabled: true,
            trust_profile: None,
            approval_timeout_secs: None,
            next_run_at: Some(now - Duration::minutes(1)),
            last_run_at: None,
            last_run_status: None,
            created_at: now,
            updated_at: now,
        };
        store.insert_automation(&auto).unwrap();

        let due = store.list_due_automations(now, "node-local").unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, auto.id);
        assert!(store
            .list_due_automations(now, "node-other")
            .unwrap()
            .is_empty());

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
        let cleaned = store
            .mark_stale_running_automation_runs_failed("node-local")
            .unwrap();
        assert_eq!(cleaned, 1);

        let runs = store.list_automation_runs(Some(auto.id), 10).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, AutomationRunStatus::Failed);
        assert!(runs[0].error_text.is_some());

        // Deleting the automation cascades runs, records tombstone, and preserves the linked Orchestrate goal.
        assert!(store.delete_automation(auto.id).unwrap());
        assert!(store.is_automation_deleted(auto.id).unwrap());
        assert!(store
            .list_automation_runs(Some(auto.id), 10)
            .unwrap()
            .is_empty());
        assert!(store.get_goal(goal.id).unwrap().is_some());
    }

    #[test]
    fn automation_sync_bundle_lww_runs_and_tombstones() {
        let store_a = SymphonyStore::open_in_memory().unwrap();
        let store_b = SymphonyStore::open_in_memory().unwrap();
        let ws = store_a
            .register_workspace("sync-repo", "/tmp/sync-repo", "main")
            .unwrap();

        let t0 = Utc::now();
        let auto_id = Uuid::now_v7();
        let mut auto = Automation {
            id: auto_id,
            name: "Nightly Audit".into(),
            prompt: "Audit repo".into(),
            workspace_id: Some(ws.id),
            agent_mode: "agent".into(),
            thinking_level: ThinkingLevel::Auto,
            model_id: None,
            owner_node_id: "node-a".into(),
            target_node_id: Some("node-a".into()),
            schedule: AutomationSchedule::Daily {
                hour: 2,
                minute: 0,
                start_at: None,
            },
            enabled: true,
            trust_profile: None,
            approval_timeout_secs: None,
            next_run_at: Some(t0 + Duration::hours(1)),
            last_run_at: None,
            last_run_status: None,
            created_at: t0,
            updated_at: t0,
        };
        store_a.insert_automation(&auto).unwrap();
        let run = AutomationRun {
            id: Uuid::now_v7(),
            automation_id: auto_id,
            goal_id: None,
            trigger: AutomationTriggerSource::Schedule,
            status: AutomationRunStatus::Running,
            output_preview: None,
            error_text: None,
            tool_calls_count: 0,
            started_at: t0,
            ended_at: None,
        };
        store_a.insert_automation_run(&run).unwrap();

        let bundle1 = store_a.get_automation_bundle(auto_id).unwrap().unwrap();
        assert!(store_b.sync_automation_bundle(&bundle1).unwrap());
        let synced_b = store_b.get_automation(auto_id).unwrap().unwrap();
        assert_eq!(synced_b.name, "Nightly Audit");
        assert_eq!(synced_b.owner_node_id, "node-a");
        assert_eq!(
            store_b
                .list_automation_runs(Some(auto_id), 10)
                .unwrap()
                .len(),
            1
        );

        // Stale update from older timestamp should not overwrite newer edit.
        auto.name = "Updated on B".into();
        auto.updated_at = t0 + Duration::seconds(30);
        store_b.update_automation(&auto).unwrap();
        assert!(!store_b.sync_automation_bundle(&bundle1).unwrap());
        assert_eq!(
            store_b.get_automation(auto_id).unwrap().unwrap().name,
            "Updated on B"
        );

        // Finishing the run on A should still merge into B even if A's automation row is older.
        store_a
            .finish_automation_run(
                run.id,
                AutomationRunStatus::Succeeded,
                Some("All checks passed".into()),
                None,
                3,
                t0 + Duration::seconds(20),
            )
            .unwrap();
        let bundle2 = store_a.get_automation_bundle(auto_id).unwrap().unwrap();
        assert!(store_b.sync_automation_bundle(&bundle2).unwrap());
        let runs_b = store_b.list_automation_runs(Some(auto_id), 10).unwrap();
        assert_eq!(runs_b[0].status, AutomationRunStatus::Succeeded);
        assert_eq!(
            runs_b[0].output_preview.as_deref(),
            Some("All checks passed")
        );

        // Tombstone prevents resurrection.
        assert!(store_b.delete_automation(auto_id).unwrap());
        assert!(!store_b.sync_automation_bundle(&bundle2).unwrap());
        assert!(store_b.get_automation(auto_id).unwrap().is_none());
    }

    #[test]
    fn peer_model_profiles_track_ema_decode_prefill_yields_and_truncations() {
        use crate::domain::{smooth_tok_per_sec, PeerModelTurnSample};

        let store = SymphonyStore::open_in_memory().unwrap();
        let node = NodeId::new("node_android_prof1").unwrap();
        assert!(store
            .get_peer_model_profile(&node, "gemma-4-e4b")
            .unwrap()
            .is_none());

        let p1 = store
            .record_peer_model_turn(
                &node,
                "gemma-4-e4b",
                PeerModelTurnSample::Completed {
                    decode_tok_per_sec: Some(6.8),
                    prefill_ms: Some(90_000),
                    prompt_tokens: Some(1_800),
                    truncated: false,
                },
            )
            .unwrap();
        assert_eq!(p1.completed_turns, 1);
        assert_eq!(p1.truncation_count, 0);
        assert!((p1.ema_decode_tok_per_sec.unwrap() - 6.8).abs() < 0.01);
        assert!((p1.ema_prefill_ms.unwrap() - 90_000.0).abs() < 0.5);
        assert!((p1.ema_prefill_tok_per_sec.unwrap() - 20.0).abs() < 0.1);

        let p2 = store
            .record_peer_model_turn(
                &node,
                "gemma-4-e4b",
                PeerModelTurnSample::Completed {
                    decode_tok_per_sec: Some(3.3),
                    prefill_ms: Some(96_000),
                    prompt_tokens: Some(1_920),
                    truncated: true,
                },
            )
            .unwrap();
        assert_eq!(p2.completed_turns, 2);
        assert_eq!(p2.truncation_count, 1);
        assert!((p2.truncation_rate() - 0.5).abs() < 0.001);
        let expected_tps = smooth_tok_per_sec(Some(6.8), 3.3);
        assert!((p2.ema_decode_tok_per_sec.unwrap() - expected_tps).abs() < 0.01);

        let p3 = store
            .record_peer_model_turn(&node, "gemma-4-e4b", PeerModelTurnSample::Yielded)
            .unwrap();
        let p4 = store
            .record_peer_model_turn(&node, "gemma-4-e4b", PeerModelTurnSample::Errored)
            .unwrap();
        assert_eq!(p3.yield_count, 1);
        assert_eq!(p4.error_count, 1);
        assert_eq!(p4.total_attempts(), 4);
        assert!((p4.disruption_rate() - 0.5).abs() < 0.001);

        let all = store.list_peer_model_profiles().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].node_id, node);
    }
}
