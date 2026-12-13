//! Background automation scheduler and execution coordinator for Symphony.
//!
//! Periodically evaluates enabled [`Automation`] records in [`symphony_core::SymphonyStore`],
//! triggers due runs through [`MeshManager`] (creating a dedicated Orchestrate chat session per
//! run), prevents overlapping executions of the same automation, and broadcasts live
//! [`AutomationEvent`] updates for the UI.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{Local, Utc};
use serde::{Deserialize, Serialize};
use symphony_core::domain::{
    Automation, AutomationRun, AutomationRunStatus, AutomationTriggerSource,
    UpsertAutomationRequest,
};
use symphony_core::schedule::{compute_next_run_at, validate_schedule};
use symphony_core::{Result, SymphonyError};
use symphony_inference::LocalInferenceRuntime;
use symphony_mesh::{MeshManager, SendChatTurnRequest};
use tokio::sync::{broadcast, Notify};
use tracing::{error, info, warn};
use uuid::Uuid;

const SCHEDULER_TICK_SECS: u64 = 15;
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
        if let Ok(cleaned) = runtime.store().mark_stale_running_automation_runs_failed() {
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
            mesh,
            active_runs: Mutex::new(HashMap::new()),
            events_tx,
            wake_notify: Notify::new(),
            shutdown_notify: Notify::new(),
        });

        let sched = Self { inner };
        let loop_sched = sched.clone();
        tokio::spawn(async move {
            loop_sched.run_loop().await;
        });

        sched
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
        let mut interval = tokio::time::interval(Duration::from_secs(SCHEDULER_TICK_SECS));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                _ = self.inner.shutdown_notify.notified() => {
                    info!("automation scheduler loop shutting down");
                    break;
                }
                _ = interval.tick() => {
                    self.dispatch_due_automations().await;
                }
                _ = self.inner.wake_notify.notified() => {
                    self.dispatch_due_automations().await;
                }
            }
        }
    }

    async fn dispatch_due_automations(&self) {
        let now = Utc::now();
        let due = match self.inner.runtime.store().list_due_automations(now) {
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
                .trigger_automation(auto.id, AutomationTriggerSource::Schedule)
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
        self.inner
            .active_runs
            .lock()
            .map(|m| m.contains_key(&automation_id))
            .unwrap_or(false)
    }

    fn enrich(&self, automation: Automation) -> AutomationView {
        let active = self
            .inner
            .active_runs
            .lock()
            .ok()
            .and_then(|m| m.get(&automation.id).cloned());
        AutomationView {
            automation,
            is_running: active.is_some(),
            active_run_id: active.as_ref().map(|a| a.run_id),
            active_goal_id: active.and_then(|a| a.goal_id),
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

        let automation = Automation {
            id: Uuid::now_v7(),
            name: normalized.name,
            prompt: normalized.prompt,
            workspace_id: normalized.workspace_id,
            agent_mode: normalized.agent_mode,
            thinking_level: normalized.thinking_level,
            model_id: normalized.model_id,
            target_node_id: normalized.target_node_id,
            schedule: normalized.schedule,
            enabled: normalized.enabled,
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

        let updated = Automation {
            id: existing.id,
            name: normalized.name,
            prompt: normalized.prompt,
            workspace_id: normalized.workspace_id,
            agent_mode: normalized.agent_mode,
            thinking_level: normalized.thinking_level,
            model_id: normalized.model_id,
            target_node_id: normalized.target_node_id,
            schedule: normalized.schedule,
            enabled: normalized.enabled,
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
                    cancelled: false,
                },
            );
        }

        // Advance `next_run_at` immediately for scheduled fires so long runs never double-trigger.
        let now = Utc::now();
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

        let inner = self.inner.clone();
        let goal_id = goal.id;
        tokio::spawn(async move {
            let mcp = inner.mesh.mcp_manager().clone();
            let req = SendChatTurnRequest {
                goal_id,
                content: automation.prompt.clone(),
                attachments: Vec::new(),
                model_id: automation.model_id.clone(),
                target_node_id: automation.target_node_id.clone(),
                agent_mode: Some(automation.agent_mode.clone()),
                thinking_level: Some(automation.thinking_level),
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
                .map(|v| v.len() as u32)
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
                        let preview = truncate_preview(&resp.assistant_message.content);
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
        });

        Ok(run)
    }

    /// Cancels an in-flight automation run, if any.
    pub async fn cancel_automation_run(&self, automation_id: Uuid) -> Result<bool> {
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
    req.target_node_id = req
        .target_node_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    validate_schedule(&req.schedule)?;
    Ok(req)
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
