//! Background automation scheduler and execution coordinator for Symphony.
//!
//! Periodically evaluates enabled [`Automation`] records in [`symphony_core::SymphonyStore`],
//! triggers due runs through [`MeshManager`] (creating a dedicated Orchestrate chat session per
//! run), prevents overlapping executions of the same automation, and broadcasts live
//! [`AutomationEvent`] updates for the UI.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use symphony_core::domain::{
    ActiveAutomationRunSnapshot, Automation, AutomationRun, AutomationRunStatus,
    AutomationTriggerSource, UpsertAutomationRequest,
};
use symphony_core::schedule::{compute_next_run_at, validate_schedule};
use symphony_core::{Result, SymphonyError};
use symphony_inference::LocalInferenceRuntime;
use symphony_mesh::{
    AutomationSyncDelegate, BoxAutomationFuture, MeshManager, SendChatTurnRequest,
};
use tokio::sync::{broadcast, Notify};
use tracing::{error, info, warn};
use uuid::Uuid;

const SCHEDULER_MAX_SLEEP_SECS: u64 = 3600;
const OUTPUT_PREVIEW_MAX_CHARS: usize = 420;

/// API/UI projection of an [`Automation`] enriched with live in-flight execution state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationView {
    #[serde(flatten)]
    pub automation: Automation,
    pub is_running: bool,
    pub active_run_id: Option<Uuid>,
    pub active_goal_id: Option<Uuid>,
}

/// Real-time event emitted whenever an automation or run changes state.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AutomationEvent {
    AutomationChanged {
        automation_id: Uuid,
    },
    AutomationDeleted {
        automation_id: Uuid,
    },
    RunStarted {
        automation_id: Uuid,
        run_id: Uuid,
        goal_id: Option<Uuid>,
    },
    RunFinished {
        automation_id: Uuid,
        run_id: Uuid,
        goal_id: Option<Uuid>,
        status: AutomationRunStatus,
    },
}

#[derive(Debug, Clone)]
struct ActiveRunHandle {
    run_id: Uuid,
    goal_id: Option<Uuid>,
    started_at: DateTime<Utc>,
    cancelled: bool,
}

struct SchedulerInner {
    runtime: LocalInferenceRuntime,
    mesh: MeshManager,
    active_runs: Mutex<HashMap<Uuid, ActiveRunHandle>>,
    events_tx: broadcast::Sender<AutomationEvent>,
    wake_notify: Notify,
    shutdown_notify: Notify,
}

/// Cloneable handle to the Symphony background [`AutomationScheduler`].
#[derive(Clone)]
pub struct AutomationScheduler {
    inner: Arc<SchedulerInner>,
}

impl AutomationScheduler {
    /// Starts the background scheduler loop and cleans up any stale `running` runs left by
    /// a previous crash or unclean shutdown.
    pub fn start(runtime: LocalInferenceRuntime, mesh: MeshManager) -> Self {
        let local_node_id = runtime
            .node_config()
            .map(|c| c.node_id.as_str().to_string())
            .unwrap_or_default();
        if !local_node_id.is_empty() {
            if let Ok(backfilled) = runtime
                .store()
                .backfill_missing_automation_owners(&local_node_id)
            {
                if backfilled > 0 {
                    info!(
                        backfilled,
                        owner_node_id = %local_node_id,
                        "backfilled missing owner_node_id on legacy automations"
                    );
                }
            }
        }
        if let Ok(cleaned) = runtime
            .store()
            .mark_stale_running_automation_runs_failed(&local_node_id)
        {
            if cleaned > 0 {
                warn!(
                    cleaned,
                    "marked stale running automation runs as failed on startup"
                );
            }
        }

        let (events_tx, _) = broadcast::channel(128);
        let inner = Arc::new(SchedulerInner {
            runtime,
            mesh: mesh.clone(),
            active_runs: Mutex::new(HashMap::new()),
            events_tx,
            wake_notify: Notify::new(),
            shutdown_notify: Notify::new(),
        });

        let sched = Self { inner };
        mesh.set_automation_delegate(Arc::new(sched.clone()));
        let loop_sched = sched.clone();
        tokio::spawn(async move {
            loop_sched.run_loop().await;
        });

        sched
    }

    fn local_node_id(&self) -> String {
        self.inner
            .runtime
            .node_config()
            .map(|c| c.node_id.as_str().to_string())
            .unwrap_or_default()
    }

    fn spawn_broadcast_bundle(&self, automation_id: Uuid) {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let mesh = self.inner.mesh.clone();
            handle.spawn(async move {
                mesh.broadcast_automation_bundle(automation_id).await;
            });
        }
    }

    /// Subscribes to live [`AutomationEvent`] broadcasts.
    pub fn subscribe_events(&self) -> broadcast::Receiver<AutomationEvent> {
        self.inner.events_tx.subscribe()
    }

    /// Signals the background scheduler loop to terminate.
    pub fn shutdown(&self) {
        self.inner.shutdown_notify.notify_waiters();
    }

    async fn run_loop(self) {
        self.dispatch_due_automations().await;

        loop {
            let next_wait = self.next_sleep_duration();
            if let Some(wait_dur) = next_wait {
                tokio::select! {
                    _ = self.inner.shutdown_notify.notified() => {
                        info!("automation scheduler loop shutting down");
                        break;
                    }
                    _ = tokio::time::sleep(wait_dur) => {
                        self.dispatch_due_automations().await;
                    }
                    _ = self.inner.wake_notify.notified() => {
                        self.dispatch_due_automations().await;
                    }
                }
            } else {
                tokio::select! {
                    _ = self.inner.shutdown_notify.notified() => {
                        info!("automation scheduler loop shutting down");
                        break;
                    }
                    _ = self.inner.wake_notify.notified() => {
                        self.dispatch_due_automations().await;
                    }
                }
            }
        }
    }

    fn next_sleep_duration(&self) -> Option<Duration> {
        let local_node_id = self.local_node_id();
        if local_node_id.is_empty() {
            return None;
        }
        let automations = match self.inner.runtime.store().list_automations() {
            Ok(list) => list,
            Err(e) => {
                warn!(error = %e, "failed querying automations for next wake time");
                return Some(Duration::from_secs(60));
            }
        };
        let earliest = automations
            .into_iter()
            .filter(|a| a.enabled && a.owner_node_id == local_node_id)
            .filter_map(|a| a.next_run_at)
            .min()?;

        let now = Utc::now();
        if earliest <= now {
            Some(Duration::from_secs(1))
        } else {
            let delta = (earliest - now).to_std().unwrap_or(Duration::from_secs(1));
            Some(
                delta
                    .max(Duration::from_secs(1))
                    .min(Duration::from_secs(SCHEDULER_MAX_SLEEP_SECS)),
            )
        }
    }

    async fn dispatch_due_automations(&self) {
        let local_node_id = self.local_node_id();
        if local_node_id.is_empty() {
            return;
        }
        let now = Utc::now();
        let due = match self
            .inner
            .runtime
            .store()
            .list_due_automations(now, &local_node_id)
        {
            Ok(list) => list,
            Err(e) => {
                warn!(error = %e, "failed querying due automations");
                return;
            }
        };

        for auto in due {
            if self.is_running(auto.id) {
                continue;
            }
            if let Err(e) = self
                .trigger_local_automation_only(auto.id, AutomationTriggerSource::Schedule)
                .await
            {
                warn!(
                    automation_id = %auto.id,
                    name = %auto.name,
                    error = %e,
                    "failed dispatching scheduled automation"
                );
            }
        }
    }

    fn is_running(&self, automation_id: Uuid) -> bool {
        let local = self
            .inner
            .active_runs
            .lock()
            .map(|m| m.contains_key(&automation_id))
            .unwrap_or(false);
        if local {
            return true;
        }
        self.inner
            .mesh
            .remote_active_automation_runs()
            .iter()
            .any(|r| r.automation_id == automation_id)
    }

    fn enrich(&self, automation: Automation) -> AutomationView {
        let local_active = self
            .inner
            .active_runs
            .lock()
            .ok()
            .and_then(|m| m.get(&automation.id).cloned());
        if let Some(active) = local_active {
            return AutomationView {
                automation,
                is_running: true,
                active_run_id: Some(active.run_id),
                active_goal_id: active.goal_id,
            };
        }
        let remote_active = self
            .inner
            .mesh
            .remote_active_automation_runs()
            .into_iter()
            .find(|r| r.automation_id == automation.id);
        AutomationView {
            automation,
            is_running: remote_active.is_some(),
            active_run_id: remote_active.as_ref().map(|a| a.run_id),
            active_goal_id: remote_active.and_then(|a| a.goal_id),
        }
    }

    pub fn list_automations(&self) -> Result<Vec<AutomationView>> {
        let items = self.inner.runtime.store().list_automations()?;
        Ok(items.into_iter().map(|a| self.enrich(a)).collect())
    }

    pub fn get_automation(&self, id: Uuid) -> Result<Option<AutomationView>> {
        let item = self.inner.runtime.store().get_automation(id)?;
        Ok(item.map(|a| self.enrich(a)))
    }

    pub fn create_automation(&self, req: UpsertAutomationRequest) -> Result<AutomationView> {
        let normalized = normalize_upsert_request(req)?;
        let now = Utc::now();
        let next_run_at = if normalized.enabled {
            Some(compute_next_run_at(&normalized.schedule, now)?)
        } else {
            None
        };

        let owner_node_id = normalized
            .owner_node_id
            .or(normalized.target_node_id)
            .unwrap_or_else(|| self.local_node_id());

        let automation = Automation {
            id: Uuid::now_v7(),
            name: normalized.name,
            prompt: normalized.prompt,
            workspace_id: normalized.workspace_id,
            agent_mode: normalized.agent_mode,
            thinking_level: normalized.thinking_level,
            model_id: normalized.model_id,
            owner_node_id: owner_node_id.clone(),
            target_node_id: Some(owner_node_id),
            schedule: normalized.schedule,
            enabled: normalized.enabled,
            trust_profile: normalized.trust_profile,
            approval_timeout_secs: normalized.approval_timeout_secs,
            next_run_at,
            last_run_at: None,
            last_run_status: None,
            created_at: now,
            updated_at: now,
        };

        self.inner.runtime.store().insert_automation(&automation)?;
        let _ = self
            .inner
            .events_tx
            .send(AutomationEvent::AutomationChanged {
                automation_id: automation.id,
            });
        self.spawn_broadcast_bundle(automation.id);
        self.inner.wake_notify.notify_one();
        Ok(self.enrich(automation))
    }

    pub fn update_automation(
        &self,
        id: Uuid,
        req: UpsertAutomationRequest,
    ) -> Result<AutomationView> {
        let existing = self
            .inner
            .runtime
            .store()
            .get_automation(id)?
            .ok_or_else(|| SymphonyError::NotFound(format!("automation {id} not found")))?;

        let normalized = normalize_upsert_request(req)?;
        let now = Utc::now();
        let next_run_at = if normalized.enabled {
            Some(compute_next_run_at(&normalized.schedule, now)?)
        } else {
            None
        };

        let owner_node_id = normalized
            .owner_node_id
            .or(normalized.target_node_id)
            .unwrap_or_else(|| {
                if existing.owner_node_id.trim().is_empty() {
                    self.local_node_id()
                } else {
                    existing.owner_node_id.clone()
                }
            });

        let updated = Automation {
            id: existing.id,
            name: normalized.name,
            prompt: normalized.prompt,
            workspace_id: normalized.workspace_id,
            agent_mode: normalized.agent_mode,
            thinking_level: normalized.thinking_level,
            model_id: normalized.model_id,
            owner_node_id: owner_node_id.clone(),
            target_node_id: Some(owner_node_id),
            schedule: normalized.schedule,
            enabled: normalized.enabled,
            trust_profile: normalized.trust_profile,
            approval_timeout_secs: normalized.approval_timeout_secs,
            next_run_at,
            last_run_at: existing.last_run_at,
            last_run_status: existing.last_run_status,
            created_at: existing.created_at,
            updated_at: now,
        };

        self.inner.runtime.store().update_automation(&updated)?;
        let _ = self
            .inner
            .events_tx
            .send(AutomationEvent::AutomationChanged {
                automation_id: updated.id,
            });
        self.spawn_broadcast_bundle(updated.id);
        self.inner.wake_notify.notify_one();
        Ok(self.enrich(updated))
    }

    pub fn toggle_automation(&self, id: Uuid, enabled: bool) -> Result<AutomationView> {
        let existing = self
            .inner
            .runtime
            .store()
            .get_automation(id)?
            .ok_or_else(|| SymphonyError::NotFound(format!("automation {id} not found")))?;

        let next_run_at = if enabled {
            Some(compute_next_run_at(&existing.schedule, Utc::now())?)
        } else {
            None
        };

        let updated = self
            .inner
            .runtime
            .store()
            .set_automation_enabled(id, enabled, next_run_at)?
            .ok_or_else(|| SymphonyError::NotFound(format!("automation {id} not found")))?;

        let _ = self
            .inner
            .events_tx
            .send(AutomationEvent::AutomationChanged { automation_id: id });
        self.spawn_broadcast_bundle(id);
        if enabled {
            self.inner.wake_notify.notify_one();
        }
        Ok(self.enrich(updated))
    }

    pub async fn delete_automation(&self, id: Uuid) -> Result<bool> {
        let _ = self.cancel_automation_run(id).await;
        let deleted = self.inner.runtime.store().delete_automation(id)?;
        if deleted {
            let _ = self
                .inner
                .events_tx
                .send(AutomationEvent::AutomationDeleted { automation_id: id });
        }
        self.inner.mesh.broadcast_automation_deleted(id).await;
        Ok(deleted)
    }

    pub fn list_runs(
        &self,
        automation_id: Option<Uuid>,
        limit: usize,
    ) -> Result<Vec<AutomationRun>> {
        self.inner
            .runtime
            .store()
            .list_automation_runs(automation_id, limit)
    }

    /// Triggers an immediate execution of `automation_id` (scheduled or manual).
    /// If the automation is owned by a remote mesh peer, manual runs are forwarded to the owner
    /// over mTLS (returning an error if the owner is offline).
    pub async fn trigger_automation(
        &self,
        automation_id: Uuid,
        trigger: AutomationTriggerSource,
    ) -> Result<AutomationRun> {
        let automation = self
            .inner
            .runtime
            .store()
            .get_automation(automation_id)?
            .ok_or_else(|| {
                SymphonyError::NotFound(format!("automation {automation_id} not found"))
            })?;

        let local_node_id = self.local_node_id();
        let owner_node_id = if automation.owner_node_id.trim().is_empty() {
            local_node_id.clone()
        } else {
            automation.owner_node_id.clone()
        };

        if owner_node_id != local_node_id {
            if trigger == AutomationTriggerSource::Schedule {
                return Err(SymphonyError::Validation(format!(
                    "automation '{}' is owned by '{}' and cannot be scheduled locally",
                    automation.name, owner_node_id
                )));
            }
            let run = self
                .inner
                .mesh
                .remote_trigger_automation(&owner_node_id, automation_id)
                .await?;
            let _ = self.inner.events_tx.send(AutomationEvent::RunStarted {
                automation_id,
                run_id: run.id,
                goal_id: run.goal_id,
            });
            return Ok(run);
        }

        self.trigger_local_automation_only(automation_id, trigger)
            .await
    }

    async fn trigger_local_automation_only(
        &self,
        automation_id: Uuid,
        trigger: AutomationTriggerSource,
    ) -> Result<AutomationRun> {
        let automation = self
            .inner
            .runtime
            .store()
            .get_automation(automation_id)?
            .ok_or_else(|| {
                SymphonyError::NotFound(format!("automation {automation_id} not found"))
            })?;

        let local_node_id = self.local_node_id();
        if !automation.owner_node_id.trim().is_empty() && automation.owner_node_id != local_node_id
        {
            return Err(SymphonyError::Validation(format!(
                "automation '{}' is owned by '{}', not this node",
                automation.name, automation.owner_node_id
            )));
        }

        let now = Utc::now();
        let run_id = Uuid::now_v7();
        {
            let mut guard =
                self.inner.active_runs.lock().map_err(|_| {
                    SymphonyError::Orchestration("active runs mutex poisoned".into())
                })?;
            if guard.contains_key(&automation_id) {
                return Err(SymphonyError::Validation(format!(
                    "automation '{}' is already running",
                    automation.name
                )));
            }
            guard.insert(
                automation_id,
                ActiveRunHandle {
                    run_id,
                    goal_id: None,
                    started_at: now,
                    cancelled: false,
                },
            );
        }

        // Advance `next_run_at` immediately for scheduled fires so long runs never double-trigger.
        if trigger == AutomationTriggerSource::Schedule && automation.enabled {
            if let Ok(next_at) = compute_next_run_at(&automation.schedule, now) {
                let _ = self.inner.runtime.store().update_automation_run_state(
                    automation_id,
                    Some(next_at),
                    None,
                    None,
                );
            }
        }

        // Create a dedicated Orchestrate chat session for this run.
        let stamp = Local::now().format("%b %d, %H:%M");
        let session_title = format!("{} · {}", automation.name, stamp);
        let goal = match self
            .inner
            .mesh
            .create_chat_session(automation.workspace_id, Some(session_title))
            .await
        {
            Ok(g) => g,
            Err(e) => {
                if let Ok(mut guard) = self.inner.active_runs.lock() {
                    guard.remove(&automation_id);
                }
                return Err(e);
            }
        };

        if let Ok(mut guard) = self.inner.active_runs.lock() {
            if let Some(entry) = guard.get_mut(&automation_id) {
                entry.goal_id = Some(goal.id);
            }
        }

        let run = AutomationRun {
            id: run_id,
            automation_id,
            goal_id: Some(goal.id),
            trigger,
            status: AutomationRunStatus::Running,
            output_preview: None,
            error_text: None,
            tool_calls_count: 0,
            started_at: now,
            ended_at: None,
        };

        if let Err(e) = self.inner.runtime.store().insert_automation_run(&run) {
            if let Ok(mut guard) = self.inner.active_runs.lock() {
                guard.remove(&automation_id);
            }
            return Err(e);
        }

        let _ = self.inner.events_tx.send(AutomationEvent::RunStarted {
            automation_id,
            run_id,
            goal_id: Some(goal.id),
        });
        self.inner.mesh.broadcast_active_automation_runs().await;
        self.inner
            .mesh
            .broadcast_automation_bundle(automation_id)
            .await;

        let inner = self.inner.clone();
        let goal_id = goal.id;
        let execution_node_id = if automation.owner_node_id.trim().is_empty() {
            local_node_id
        } else {
            automation.owner_node_id.clone()
        };
        tokio::spawn(async move {
            let mcp = inner.mesh.mcp_manager().clone();
            let req = SendChatTurnRequest {
                goal_id,
                content: automation.prompt.clone(),
                attachments: Vec::new(),
                model_id: automation.model_id.clone(),
                target_node_id: Some(execution_node_id),
                agent_mode: Some(automation.agent_mode.clone()),
                thinking_level: Some(automation.thinking_level),
                trust_profile_override: automation.trust_profile,
                approval_timeout_secs: Some(automation.approval_timeout_secs.unwrap_or(300)),
            };

            let turn_res = inner.mesh.send_chat_turn(req, Some(&mcp), None).await;
            let was_cancelled = inner
                .active_runs
                .lock()
                .ok()
                .and_then(|mut m| m.remove(&automation_id))
                .map(|h| h.cancelled)
                .unwrap_or(false);

            let tool_calls_count = inner
                .runtime
                .store()
                .list_tool_invocations_for_goal(goal_id)
                .map(|v| {
                    v.iter()
                        .filter(|t| t.tool_name != symphony_orchestrator::SESSION_CONTEXT_TOOL_NAME)
                        .count() as u32
                })
                .unwrap_or(0);

            let (final_status, output_preview, error_text) = if was_cancelled {
                (
                    AutomationRunStatus::Cancelled,
                    None,
                    Some("Cancelled by user".into()),
                )
            } else {
                match turn_res {
                    Ok(resp) => {
                        let preview = format_output_preview(&resp.assistant_message.content);
                        (AutomationRunStatus::Succeeded, Some(preview), None)
                    }
                    Err(e) => {
                        error!(
                            automation_id = %automation_id,
                            run_id = %run_id,
                            goal_id = %goal_id,
                            "Automation run failed: {e}"
                        );
                        (
                            AutomationRunStatus::Failed,
                            None,
                            Some(truncate_preview(&e.to_string())),
                        )
                    }
                }
            };

            let ended_at = Utc::now();
            let _ = inner.runtime.store().finish_automation_run(
                run_id,
                final_status,
                output_preview,
                error_text,
                tool_calls_count,
                ended_at,
            );
            let _ = inner.runtime.store().update_automation_run_state(
                automation_id,
                None,
                Some(ended_at),
                Some(final_status),
            );
            let _ = inner.events_tx.send(AutomationEvent::RunFinished {
                automation_id,
                run_id,
                goal_id: Some(goal_id),
                status: final_status,
            });
            inner.mesh.broadcast_active_automation_runs().await;
            inner.mesh.broadcast_automation_bundle(automation_id).await;
        });

        Ok(run)
    }

    async fn cancel_local_automation_only(&self, automation_id: Uuid) -> Result<bool> {
        let goal_id = {
            let mut guard =
                self.inner.active_runs.lock().map_err(|_| {
                    SymphonyError::Orchestration("active runs mutex poisoned".into())
                })?;
            match guard.get_mut(&automation_id) {
                Some(handle) => {
                    handle.cancelled = true;
                    handle.goal_id
                }
                None => return Ok(false),
            }
        };

        if let Some(gid) = goal_id {
            let _ = self.inner.mesh.abort_chat_for_goal(Some(gid)).await;
        }
        Ok(true)
    }

    /// Cancels an in-flight automation run, forwarding to the owning peer if owned remotely.
    pub async fn cancel_automation_run(&self, automation_id: Uuid) -> Result<bool> {
        if self.cancel_local_automation_only(automation_id).await? {
            return Ok(true);
        }
        let Some(automation) = self.inner.runtime.store().get_automation(automation_id)? else {
            return Ok(false);
        };
        let local_node_id = self.local_node_id();
        if !automation.owner_node_id.trim().is_empty() && automation.owner_node_id != local_node_id
        {
            return self
                .inner
                .mesh
                .remote_cancel_automation(&automation.owner_node_id, automation_id)
                .await;
        }
        Ok(false)
    }
}

impl AutomationSyncDelegate for AutomationScheduler {
    fn active_local_runs(&self) -> Vec<ActiveAutomationRunSnapshot> {
        let owner_node_id = self.local_node_id();
        self.inner
            .active_runs
            .lock()
            .map(|guard| {
                guard
                    .iter()
                    .map(|(automation_id, handle)| ActiveAutomationRunSnapshot {
                        automation_id: *automation_id,
                        run_id: handle.run_id,
                        goal_id: handle.goal_id,
                        owner_node_id: owner_node_id.clone(),
                        started_at: handle.started_at,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn trigger_local_automation(
        &self,
        automation_id: Uuid,
        trigger: AutomationTriggerSource,
    ) -> BoxAutomationFuture<AutomationRun> {
        let sched = self.clone();
        Box::pin(async move {
            sched
                .trigger_local_automation_only(automation_id, trigger)
                .await
        })
    }

    fn cancel_local_automation(&self, automation_id: Uuid) -> BoxAutomationFuture<bool> {
        let sched = self.clone();
        Box::pin(async move { sched.cancel_local_automation_only(automation_id).await })
    }

    fn notify_automation_synced(&self, automation_id: Uuid) {
        let _ = self
            .inner
            .events_tx
            .send(AutomationEvent::AutomationChanged { automation_id });
        self.inner.wake_notify.notify_one();
    }

    fn notify_automation_deleted(&self, automation_id: Uuid) {
        let _ = self
            .inner
            .events_tx
            .send(AutomationEvent::AutomationDeleted { automation_id });
    }
}

fn normalize_upsert_request(mut req: UpsertAutomationRequest) -> Result<UpsertAutomationRequest> {
    req.name = req.name.trim().to_string();
    req.prompt = req.prompt.trim().to_string();
    if req.name.is_empty() {
        return Err(SymphonyError::Validation(
            "automation name cannot be empty".into(),
        ));
    }
    if req.prompt.is_empty() {
        return Err(SymphonyError::Validation(
            "automation prompt cannot be empty".into(),
        ));
    }
    let mode = req.agent_mode.trim().to_ascii_lowercase();
    req.agent_mode = match mode.as_str() {
        "chat" | "plan" | "agent" => mode,
        "" => "agent".into(),
        other => {
            return Err(SymphonyError::Validation(format!(
                "invalid agent_mode '{other}'; expected 'chat', 'plan', or 'agent'"
            )))
        }
    };
    req.model_id = req
        .model_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    req.owner_node_id = req
        .owner_node_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    req.target_node_id = req
        .target_node_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    validate_schedule(&req.schedule)?;
    Ok(req)
}

fn format_output_preview(raw: &str) -> String {
    let visible = symphony_orchestrator::strip_think_blocks(raw);
    truncate_preview(if visible.trim().is_empty() {
        raw
    } else {
        &visible
    })
}

fn truncate_preview(raw: &str) -> String {
    let trimmed = raw.trim();
    let mut chars = trimmed.chars();
    let collected: String = chars.by_ref().take(OUTPUT_PREVIEW_MAX_CHARS).collect();
    if chars.next().is_some() {
        format!("{collected}…")
    } else {
        collected
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_output_preview_strips_think_blocks() {
        let raw = "<think>long internal chain of thought that should not appear</think>\n\nImplemented FR9 blur handling.";
        assert_eq!(format_output_preview(raw), "Implemented FR9 blur handling.");
    }
}
