//! `<500ms` Fast-Yield Preemption State Machine & Model Warm/Evict Coordinator (`PLAN.md` §5).

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use symphony_core::domain::{
    IdlePolicyConfig, NodeId, NodeLifecycleState, PlatformTarget, ThermalStatus, YieldReason,
};
use symphony_core::protocol::YieldEvent;
use symphony_core::{Result, SymphonyError};
use tokio::sync::{broadcast, watch, Notify};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::android::{current_epoch_ms, subscribe_android_sensor_interrupts};
use crate::{
    effective_thermal_status, evaluate_active_preemption_with_debounce,
    evaluate_effective_tok_per_sec_cap_with_debounce, evaluate_idle_guardrails_with_debounce,
    evaluate_thermal_throttle_tok_per_sec_with_debounce, is_debounceable_silicon_spike,
    is_within_thermal_cooldown_hysteresis, HostActivitySnapshot, PlatformIdleMonitor,
};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

const DEFAULT_THERMAL_COOLDOWN_SECS: u64 = 30;
const DEFAULT_THERMAL_SPIKE_DEBOUNCE_SECS: u64 = 8;

fn configured_thermal_cooldown_duration() -> Duration {
    if let Ok(raw) = std::env::var("SYMPHONY_THERMAL_COOLDOWN_SECS") {
        if let Ok(secs) = raw.trim().parse::<f64>() {
            if secs >= 0.0 {
                return Duration::from_secs_f64(secs);
            }
        }
    }
    Duration::from_secs(DEFAULT_THERMAL_COOLDOWN_SECS)
}

fn configured_thermal_spike_debounce_duration() -> Duration {
    if let Ok(raw) = std::env::var("SYMPHONY_THERMAL_SPIKE_DEBOUNCE_SECS") {
        if let Ok(secs) = raw.trim().parse::<f64>() {
            if secs >= 0.0 {
                return Duration::from_secs_f64(secs);
            }
        }
    }
    Duration::from_secs(DEFAULT_THERMAL_SPIKE_DEBOUNCE_SECS)
}

/// Interface implemented by `LocalInferenceRuntime` so `IdlePreemptionEngine` can warm models on AC idle
/// and abort/unload `llama-server` within `<500ms` when a user wakes the device or launches a game.
pub trait ModelLifecycleController: Send + Sync {
    fn has_warm_model(&self) -> bool;
    fn can_warm_model(&self) -> bool;
    /// Returns `true` while the local host is actively running a foreground chat or Orchestrate
    /// turn against the local model. Idle preemption transitions out of `ModelWarm` so no new
    /// *remote* idle leases are accepted, without killing `llama-server` under the local user.
    fn has_active_local_inference(&self) -> bool {
        false
    }
    fn warm_default_model(&self) -> BoxFuture<'_, Result<Option<String>>>;
    fn abort_and_evict(&self, unload_weights: bool) -> BoxFuture<'_, Result<u32>>;
    /// Called whenever the live proactive thermal/speed token-rate cap changes (including
    /// mid-turn while `Computing`) so inference backends can smoothly pace down before
    /// crossing a hard thermal yield ceiling.
    fn on_throttle_target_changed(&self, _target_tps: Option<f32>) {}
}

/// Lifecycle transition or preemption event broadcast to `MeshManager` and UI listeners.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IdleTransitionEvent {
    StateChanged {
        from: NodeLifecycleState,
        to: NodeLifecycleState,
        snapshot: HostActivitySnapshot,
    },
    Preempted {
        event: YieldEvent,
    },
}

/// Snapshot of local idle telemetry, lifecycle state, guardrails, and most recent fast-yield event.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdleRuntimeStatus {
    pub state: NodeLifecycleState,
    pub snapshot: HostActivitySnapshot,
    pub policy: IdlePolicyConfig,
    pub idle_eligible_now: bool,
    pub blocking_reason: Option<YieldReason>,
    pub active_lease_id: Option<Uuid>,
    pub last_yield_event: Option<YieldEvent>,
    #[serde(default)]
    pub thermal_cooldown_remaining_secs: u64,
    #[serde(default)]
    pub thermal_throttled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub throttle_target_tok_per_sec: Option<f32>,
}

/// Handle held by an active inference subtask so token progress is tracked and `<500ms` preemption cancels immediately.
#[derive(Clone)]
pub struct PreemptionHandle {
    pub task_id: Uuid,
    pub lease_id: Uuid,
    cancel_token: CancellationToken,
    yield_rx: watch::Receiver<Option<YieldEvent>>,
    progress: Arc<Mutex<(u32, String)>>,
}

impl PreemptionHandle {
    pub fn cancellation_token(&self) -> CancellationToken {
        self.cancel_token.clone()
    }

    pub fn is_preempted(&self) -> bool {
        self.cancel_token.is_cancelled()
    }

    pub fn record_delta(&self, delta: &str) {
        if delta.is_empty() {
            return;
        }
        if let Ok(mut guard) = self.progress.lock() {
            guard.0 = guard.0.saturating_add(1);
            // Bound partial output buffer to 64 KiB so yield events stay compact on the wire.
            if guard.1.len() < 65_536 {
                guard.1.push_str(delta);
            }
        }
    }

    pub fn progress_snapshot(&self) -> (u32, Option<String>) {
        if let Ok(guard) = self.progress.lock() {
            let partial = (!guard.1.is_empty()).then(|| guard.1.clone());
            (guard.0, partial)
        } else {
            (0, None)
        }
    }

    /// Waits briefly if cancellation just fired so the finalized `YieldEvent` (including `abort_latency_ms`) is read.
    pub async fn take_yield_event(&mut self) -> Option<YieldEvent> {
        if let Some(ev) = self.yield_rx.borrow().clone() {
            return Some(ev);
        }
        if !self.cancel_token.is_cancelled() {
            return None;
        }
        let _ = tokio::time::timeout(Duration::from_millis(350), self.yield_rx.changed()).await;
        self.yield_rx.borrow().clone()
    }
}

struct ActiveLeaseSlot {
    task_id: Uuid,
    lease_id: Uuid,
    cancel_token: CancellationToken,
    yield_tx: watch::Sender<Option<YieldEvent>>,
    progress: Arc<Mutex<(u32, String)>>,
}

struct EngineState {
    lifecycle: NodeLifecycleState,
    prev_snapshot: Option<HostActivitySnapshot>,
    last_snapshot: HostActivitySnapshot,
    policy: IdlePolicyConfig,
    active_lease: Option<ActiveLeaseSlot>,
    last_yield_event: Option<YieldEvent>,
    warming_in_flight: bool,
    /// True when the currently loaded model was proactively warmed by this idle engine
    /// (as opposed to manually loaded by the user in Models/Orchestrate).
    warmed_by_idle_engine: bool,
    thermal_cooldown_until: Option<Instant>,
    thermal_recovery_pending: bool,
    thermal_cooldown_duration: Duration,
    thermal_spike_since: Option<Instant>,
    thermal_spike_debounce_duration: Duration,
    last_notified_throttle_tps: Option<Option<f32>>,
}

impl EngineState {
    fn is_silicon_spike_debounced(&self, snap: &HostActivitySnapshot, now: Instant) -> bool {
        if self.thermal_cooldown_until.is_some() || self.thermal_recovery_pending {
            return false;
        }
        if !is_debounceable_silicon_spike(&self.policy, snap) {
            return false;
        }
        match self.thermal_spike_since {
            Some(since) => {
                now.saturating_duration_since(since) < self.thermal_spike_debounce_duration
            }
            None => !self.thermal_spike_debounce_duration.is_zero(),
        }
    }
}

struct EngineInner {
    node_id: NodeId,
    platform: PlatformTarget,
    monitor: Arc<dyn PlatformIdleMonitor>,
    controller: Arc<dyn ModelLifecycleController>,
    state: RwLock<EngineState>,
    events_tx: broadcast::Sender<IdleTransitionEvent>,
    wakeup: Notify,
    shutdown: CancellationToken,
}

/// High-frequency (`75ms` active / `250ms` idle) preemption engine implementing `PLAN.md` §5.
#[derive(Clone)]
pub struct IdlePreemptionEngine {
    inner: Arc<EngineInner>,
}

impl IdlePreemptionEngine {
    pub fn start(
        node_id: NodeId,
        platform: PlatformTarget,
        initial_policy: IdlePolicyConfig,
        monitor: Arc<dyn PlatformIdleMonitor>,
        controller: Arc<dyn ModelLifecycleController>,
        poll_interval: Duration,
    ) -> Self {
        let mut initial_snap = monitor.sample().unwrap_or_default();
        let cooldown_dur = configured_thermal_cooldown_duration();
        let debounce_dur = configured_thermal_spike_debounce_duration();
        let now = Instant::now();
        let initial_debounced = !debounce_dur.is_zero()
            && is_debounceable_silicon_spike(&initial_policy, &initial_snap);
        initial_snap.power.thermal = if initial_debounced {
            ThermalStatus::Fair
        } else {
            effective_thermal_status(&initial_policy, &initial_snap)
        };
        let initial_guardrail = evaluate_idle_guardrails_with_debounce(
            &initial_policy,
            &initial_snap,
            initial_debounced,
        );
        let initial_lifecycle = match initial_guardrail {
            Ok(true) => {
                if controller.has_warm_model() {
                    NodeLifecycleState::ModelWarm
                } else {
                    NodeLifecycleState::IdleEligible
                }
            }
            _ => NodeLifecycleState::ActiveUser,
        };

        let (events_tx, _) = broadcast::channel(128);
        let shutdown = CancellationToken::new();

        let initial_thermal_spike = initial_guardrail == Err(YieldReason::ThermalSpike);
        let initial_cooldown_until = initial_thermal_spike.then(|| now + cooldown_dur);
        let initial_spike_since = initial_debounced.then_some(now);

        let inner = Arc::new(EngineInner {
            node_id,
            platform,
            monitor,
            controller,
            state: RwLock::new(EngineState {
                lifecycle: initial_lifecycle,
                prev_snapshot: None,
                last_snapshot: initial_snap,
                policy: initial_policy,
                active_lease: None,
                last_yield_event: None,
                warming_in_flight: false,
                warmed_by_idle_engine: false,
                thermal_cooldown_until: initial_cooldown_until,
                thermal_recovery_pending: initial_thermal_spike,
                thermal_cooldown_duration: cooldown_dur,
                thermal_spike_since: initial_spike_since,
                thermal_spike_debounce_duration: debounce_dur,
                last_notified_throttle_tps: None,
            }),
            events_tx,
            wakeup: Notify::new(),
            shutdown: shutdown.clone(),
        });

        let engine = Self { inner };
        let bg_engine = engine.clone();
        tokio::spawn(async move {
            let mut android_irq_rx = subscribe_android_sensor_interrupts();
            // Run an initial evaluation immediately (e.g. to trigger `keep_model_warm` if starting already idle).
            bg_engine.evaluate_tick().await;

            loop {
                let wait_dur_opt = if cfg!(target_os = "android")
                    && bg_engine.inner.platform == PlatformTarget::Android
                {
                    bg_engine.compute_android_event_driven_wait()
                } else if matches!(
                    bg_engine.current_state(),
                    NodeLifecycleState::Computing | NodeLifecycleState::ModelWarm
                ) {
                    Some(poll_interval.min(Duration::from_millis(75)))
                } else {
                    Some(poll_interval)
                };

                if let Some(wait_dur) = wait_dur_opt {
                    tokio::select! {
                        _ = shutdown.cancelled() => break,
                        _ = bg_engine.inner.wakeup.notified() => {
                            bg_engine.evaluate_tick().await;
                        }
                        recv = android_irq_rx.recv() => {
                            if !matches!(recv, Err(broadcast::error::RecvError::Closed)) {
                                bg_engine.evaluate_tick().await;
                            }
                        }
                        _ = tokio::time::sleep(wait_dur) => {
                            bg_engine.evaluate_tick().await;
                        }
                    }
                } else {
                    tokio::select! {
                        _ = shutdown.cancelled() => break,
                        _ = bg_engine.inner.wakeup.notified() => {
                            bg_engine.evaluate_tick().await;
                        }
                        recv = android_irq_rx.recv() => {
                            if !matches!(recv, Err(broadcast::error::RecvError::Closed)) {
                                bg_engine.evaluate_tick().await;
                            }
                        }
                    }
                }
            }
        });

        engine
    }

    /// Computes the next timer deadline on Android where all OS sensor transitions
    /// (`ACTION_SCREEN_ON/OFF`, `ACTION_BATTERY_CHANGED`, `OnThermalStatusChangedListener`,
    /// `onTrimMemory`) are delivered via `android_irq_rx` interrupts.
    ///
    /// Returns `None` when the engine can park completely with zero periodic wakeups until
    /// an OS interrupt or policy update arrives.
    pub fn compute_android_event_driven_wait(&self) -> Option<Duration> {
        let guard = self.inner.state.read().ok()?;
        let now = Instant::now();
        let mut next_wait: Option<Duration> = None;

        fn consider(next_wait: &mut Option<Duration>, d: Duration) {
            let clamped = d.max(Duration::from_millis(50));
            *next_wait = Some(match *next_wait {
                Some(cur) => cur.min(clamped),
                None => clamped,
            });
        }

        if let Some(until) = guard.thermal_cooldown_until {
            consider(&mut next_wait, until.saturating_duration_since(now));
        }
        if let Some(since) = guard.thermal_spike_since {
            let target = since + guard.thermal_spike_debounce_duration;
            consider(&mut next_wait, target.saturating_duration_since(now));
        }

        if !guard.policy.share_enabled
            && guard.lifecycle == NodeLifecycleState::ActiveUser
            && next_wait.is_none()
        {
            return None;
        }

        if let Some(paused_until) = guard.policy.paused_until_epoch_secs {
            let now_secs = current_epoch_ms() / 1000;
            if paused_until > now_secs {
                consider(&mut next_wait, Duration::from_secs(paused_until - now_secs));
            }
        }

        if guard.policy.share_enabled
            && !guard.policy.share_while_active
            && !guard.last_snapshot.screen_interactive
            && guard.last_snapshot.user_idle_secs < guard.policy.idle_delay_secs
        {
            let rem = guard
                .policy
                .idle_delay_secs
                .saturating_sub(guard.last_snapshot.user_idle_secs);
            consider(&mut next_wait, Duration::from_secs(rem.max(1)));
        }

        if guard.policy.share_enabled && guard.policy.schedule_enabled {
            consider(&mut next_wait, Duration::from_secs(60));
        }

        if next_wait.is_none()
            && matches!(
                guard.lifecycle,
                NodeLifecycleState::Computing
                    | NodeLifecycleState::ModelWarm
                    | NodeLifecycleState::IdleEligible
            )
        {
            // Gentle 60s safety heartbeat while active/eligible; instant preemption comes from `android_irq_rx`.
            next_wait = Some(Duration::from_secs(60));
        }

        next_wait
    }

    pub fn shutdown(&self) {
        self.inner.shutdown.cancel();
    }

    pub fn subscribe(&self) -> broadcast::Receiver<IdleTransitionEvent> {
        self.inner.events_tx.subscribe()
    }

    pub fn current_state(&self) -> NodeLifecycleState {
        self.inner
            .state
            .read()
            .map(|g| g.lifecycle)
            .unwrap_or(NodeLifecycleState::ActiveUser)
    }

    pub fn latest_snapshot(&self) -> HostActivitySnapshot {
        self.inner
            .state
            .read()
            .map(|g| g.last_snapshot.clone())
            .unwrap_or_default()
    }

    pub fn status(&self) -> IdleRuntimeStatus {
        let Ok(guard) = self.inner.state.read() else {
            let snap = HostActivitySnapshot::default();
            let policy = IdlePolicyConfig::default_for_platform(self.inner.platform);
            return IdleRuntimeStatus {
                state: NodeLifecycleState::ActiveUser,
                snapshot: snap,
                policy,
                idle_eligible_now: false,
                blocking_reason: None,
                active_lease_id: None,
                last_yield_event: None,
                thermal_cooldown_remaining_secs: 0,
                thermal_throttled: false,
                throttle_target_tok_per_sec: None,
            };
        };

        let now = Instant::now();
        let cooldown_remaining = guard
            .thermal_cooldown_until
            .and_then(|until| until.checked_duration_since(now))
            .map(|d| d.as_secs().max(1))
            .unwrap_or(0);
        let hysteresis_blocked = guard.thermal_recovery_pending
            && !is_within_thermal_cooldown_hysteresis(&guard.policy, &guard.last_snapshot);
        let silicon_debounced = guard.is_silicon_spike_debounced(&guard.last_snapshot, now);

        let (idle_eligible_now, blocking_reason) = if cooldown_remaining > 0 || hysteresis_blocked {
            (false, Some(YieldReason::ThermalSpike))
        } else {
            match evaluate_idle_guardrails_with_debounce(
                &guard.policy,
                &guard.last_snapshot,
                silicon_debounced,
            ) {
                Ok(true) => (true, None),
                Ok(false) => (false, Some(YieldReason::UserInput)),
                Err(reason) => (false, Some(reason)),
            }
        };

        let thermal_cap = if cooldown_remaining > 0 || hysteresis_blocked {
            None
        } else {
            evaluate_thermal_throttle_tok_per_sec_with_debounce(
                self.inner.platform,
                &guard.policy,
                &guard.last_snapshot,
                silicon_debounced,
            )
        };
        let throttle_target_tok_per_sec = evaluate_effective_tok_per_sec_cap_with_debounce(
            self.inner.platform,
            &guard.policy,
            &guard.last_snapshot,
            silicon_debounced && cooldown_remaining == 0 && !hysteresis_blocked,
        );

        IdleRuntimeStatus {
            state: guard.lifecycle,
            snapshot: guard.last_snapshot.clone(),
            policy: guard.policy.clone(),
            idle_eligible_now,
            blocking_reason,
            active_lease_id: guard.active_lease.as_ref().map(|l| l.lease_id),
            last_yield_event: guard.last_yield_event.clone(),
            thermal_cooldown_remaining_secs: cooldown_remaining,
            thermal_throttled: thermal_cap.is_some(),
            throttle_target_tok_per_sec,
        }
    }

    /// Updates the device's `IdlePolicyConfig` and wakes the preemption watcher immediately (`<500ms` reaction).
    pub fn update_policy(&self, policy: IdlePolicyConfig) {
        if let Ok(mut guard) = self.inner.state.write() {
            let raised_ceiling = policy.max_silicon_temp_celsius
                > guard.policy.max_silicon_temp_celsius
                || policy.max_gpu_temp_celsius > guard.policy.max_gpu_temp_celsius
                || policy.max_battery_temp_celsius > guard.policy.max_battery_temp_celsius;
            guard.policy = policy;
            if raised_ceiling {
                guard.thermal_cooldown_until = None;
                guard.thermal_recovery_pending = false;
                guard.thermal_spike_since = None;
            }
            guard.last_snapshot.power.thermal =
                effective_thermal_status(&guard.policy, &guard.last_snapshot);
        }
        self.inner.wakeup.notify_one();
    }

    /// Overrides the automatic thermal cooldown duration (useful in tests and custom safety profiles).
    pub fn set_thermal_cooldown_duration(&self, duration: Duration) {
        if let Ok(mut guard) = self.inner.state.write() {
            guard.thermal_cooldown_duration = duration;
        }
        self.inner.wakeup.notify_one();
    }

    /// Overrides the sustained silicon thermal spike debounce duration (useful in tests and custom safety profiles).
    pub fn set_thermal_spike_debounce_duration(&self, duration: Duration) {
        if let Ok(mut guard) = self.inner.state.write() {
            guard.thermal_spike_debounce_duration = duration;
        }
        self.inner.wakeup.notify_one();
    }

    /// Notifies the preemption watcher to sample host sensors immediately (`<10ms` interrupt path).
    pub fn notify_sensor_interrupt(&self) {
        self.inner.wakeup.notify_one();
    }

    /// Synchronously cancels the active subtask's `PreemptionHandle` without clearing `active_lease`.
    ///
    /// Called by urgent OS interrupt hooks (such as Android `ACTION_SCREEN_ON` / `onTrimMemory`)
    /// *before* aborting the inference backend so the active subtask is guaranteed to observe
    /// `handle.is_preempted() == true`, wait for the finalized `YieldEvent`, and avoid racing
    /// `finish_computing` against `execute_preemption`.
    pub fn cancel_active_lease_sync(&self) -> bool {
        let cancelled = if let Ok(guard) = self.inner.state.read() {
            if let Some(ref slot) = guard.active_lease {
                slot.cancel_token.cancel();
                true
            } else {
                false
            }
        } else {
            false
        };
        if cancelled {
            self.inner.wakeup.notify_one();
        }
        cancelled
    }

    /// Forces an immediate sensor sample and state-machine tick.
    pub async fn refresh_now(&self) -> IdleRuntimeStatus {
        self.evaluate_tick().await;
        self.status()
    }

    /// Transitions an idle node (`IDLE_ELIGIBLE` or `MODEL_WARM`) into `COMPUTING` for a leased subtask.
    pub fn begin_computing(&self, task_id: Uuid, lease_id: Uuid) -> Result<PreemptionHandle> {
        let mut guard = self
            .inner
            .state
            .write()
            .map_err(|_| SymphonyError::Validation("idle engine lock poisoned".into()))?;

        // Enforce active thermal cooldown pause + hysteresis before accepting new work.
        let now = Instant::now();
        let cooldown_active = guard
            .thermal_cooldown_until
            .is_some_and(|until| now < until);
        let hysteresis_blocked = guard.thermal_recovery_pending
            && !is_within_thermal_cooldown_hysteresis(&guard.policy, &guard.last_snapshot);
        if cooldown_active || hysteresis_blocked {
            return Err(SymphonyError::Preempted {
                reason: format!("{:?}", YieldReason::ThermalSpike),
            });
        }

        let silicon_debounced = guard.is_silicon_spike_debounced(&guard.last_snapshot, now);
        // Re-check guardrails right before accepting work.
        match evaluate_idle_guardrails_with_debounce(
            &guard.policy,
            &guard.last_snapshot,
            silicon_debounced,
        ) {
            Ok(true) => {}
            Ok(false) => {
                return Err(SymphonyError::Preempted {
                    reason: format!("{:?}", YieldReason::UserInput),
                });
            }
            Err(reason) => {
                if reason == YieldReason::ThermalSpike {
                    guard.thermal_cooldown_until = Some(now + guard.thermal_cooldown_duration);
                    guard.thermal_recovery_pending = true;
                    guard.thermal_spike_since = None;
                }
                return Err(SymphonyError::Preempted {
                    reason: format!("{reason:?}"),
                });
            }
        }

        if guard.lifecycle == NodeLifecycleState::ActiveUser {
            // Freshly satisfied guardrails before background tick ran.
            guard.lifecycle = guard
                .lifecycle
                .transition_to(NodeLifecycleState::IdleEligible)?;
        }

        if !guard.lifecycle.is_available_for_work() {
            return Err(SymphonyError::Validation(format!(
                "node is currently in {:?} and cannot accept new idle subtask",
                guard.lifecycle
            )));
        }

        let prev_state = guard.lifecycle;
        let next_state = prev_state.transition_to(NodeLifecycleState::Computing)?;
        guard.lifecycle = next_state;

        let cancel_token = CancellationToken::new();
        let (yield_tx, yield_rx) = watch::channel(None);
        let progress = Arc::new(Mutex::new((0u32, String::new())));

        guard.active_lease = Some(ActiveLeaseSlot {
            task_id,
            lease_id,
            cancel_token: cancel_token.clone(),
            yield_tx,
            progress: progress.clone(),
        });

        let snap = guard.last_snapshot.clone();
        drop(guard);

        let _ = self
            .inner
            .events_tx
            .send(IdleTransitionEvent::StateChanged {
                from: prev_state,
                to: next_state,
                snapshot: snap,
            });
        self.inner.wakeup.notify_one();

        Ok(PreemptionHandle {
            task_id,
            lease_id,
            cancel_token,
            yield_rx,
            progress,
        })
    }

    /// Completes an active `COMPUTING` lease cleanly (if not already preempted), returning to
    /// `MODEL_WARM` (when `keep_model_warm` is enabled) or unloading back to `IDLE_ELIGIBLE`.
    pub async fn finish_computing(&self, lease_id: Uuid) {
        let should_unload_after = {
            let Ok(mut guard) = self.inner.state.write() else {
                return;
            };
            let matches_lease = guard
                .active_lease
                .as_ref()
                .is_some_and(|l| l.lease_id == lease_id);
            if !matches_lease {
                return;
            }
            guard.active_lease = None;
            if guard.lifecycle != NodeLifecycleState::Computing {
                return;
            }
            !guard
                .policy
                .keep_model_warm
                .allows_warm(guard.last_snapshot.power.on_ac)
        };

        if should_unload_after {
            let _ = self.inner.controller.abort_and_evict(true).await;
        }

        let warm_now = self.inner.controller.has_warm_model();
        let mut transition = None;
        if let Ok(mut guard) = self.inner.state.write() {
            if guard.lifecycle == NodeLifecycleState::Computing {
                let target = if warm_now {
                    NodeLifecycleState::ModelWarm
                } else {
                    NodeLifecycleState::IdleEligible
                };
                if let Ok(next) = guard.lifecycle.transition_to(target) {
                    let from = guard.lifecycle;
                    guard.lifecycle = next;
                    transition = Some((from, next, guard.last_snapshot.clone()));
                }
            }
        }

        if let Some((from, to, snapshot)) = transition {
            let _ = self
                .inner
                .events_tx
                .send(IdleTransitionEvent::StateChanged { from, to, snapshot });
        }
    }

    /// Triggers immediate `<500ms` preemption for `reason` (used both by sensor interrupts and explicit yield RPCs).
    pub async fn trigger_immediate_yield(&self, reason: YieldReason) -> Option<YieldEvent> {
        let snap = self
            .inner
            .monitor
            .sample()
            .unwrap_or_else(|_| self.latest_snapshot());
        self.execute_preemption(reason, snap).await
    }

    async fn evaluate_tick(&self) {
        let Ok(mut snap) = self.inner.monitor.sample() else {
            return;
        };

        enum TickAction {
            None,
            TransitionOnly {
                from: NodeLifecycleState,
                to: NodeLifecycleState,
                snapshot: HostActivitySnapshot,
            },
            TransitionAndWarm {
                from: NodeLifecycleState,
                to: NodeLifecycleState,
                snapshot: HostActivitySnapshot,
            },
            WarmOnly,
            EvictWarmWeights {
                from: NodeLifecycleState,
                to: NodeLifecycleState,
                snapshot: HostActivitySnapshot,
                reason: YieldReason,
                unload: bool,
            },
            PreemptComputing {
                reason: YieldReason,
                snapshot: HostActivitySnapshot,
            },
        }

        let has_warm = self.inner.controller.has_warm_model();
        let can_warm = self.inner.controller.can_warm_model();

        let (action, throttle_update) = {
            let Ok(mut guard) = self.inner.state.write() else {
                return;
            };
            let prev_snap = guard.prev_snapshot.clone();
            let now = Instant::now();

            // Update sustained-spike debounce state for non-critical silicon excursions.
            let silicon_debounced = if guard.thermal_cooldown_until.is_none()
                && !guard.thermal_recovery_pending
                && is_debounceable_silicon_spike(&guard.policy, &snap)
            {
                let since = *guard.thermal_spike_since.get_or_insert(now);
                now.saturating_duration_since(since) < guard.thermal_spike_debounce_duration
            } else {
                if matches!(
                    effective_thermal_status(&guard.policy, &snap),
                    ThermalStatus::Nominal | ThermalStatus::Fair
                ) {
                    guard.thermal_spike_since = None;
                }
                false
            };

            // Normalize snapshot thermal status against the active policy ceiling so telemetry,
            // Conductor election, and UI stay in sync (keeping `Fair` while a brief spike debounces).
            snap.power.thermal = if silicon_debounced {
                ThermalStatus::Fair
            } else {
                effective_thermal_status(&guard.policy, &snap)
            };

            guard.prev_snapshot = Some(guard.last_snapshot.clone());
            guard.last_snapshot = snap.clone();

            if evaluate_idle_guardrails_with_debounce(&guard.policy, &snap, silicon_debounced)
                == Err(YieldReason::ThermalSpike)
            {
                guard.thermal_cooldown_until = Some(now + guard.thermal_cooldown_duration);
                guard.thermal_recovery_pending = true;
                guard.thermal_spike_since = None;
            } else {
                let timer_done = guard
                    .thermal_cooldown_until
                    .map_or(true, |until| now >= until);
                if timer_done {
                    guard.thermal_cooldown_until = None;
                }
                if timer_done && is_within_thermal_cooldown_hysteresis(&guard.policy, &snap) {
                    guard.thermal_recovery_pending = false;
                }
            }
            let thermal_hold =
                guard.thermal_cooldown_until.is_some() || guard.thermal_recovery_pending;
            let effective_throttle_tps = evaluate_effective_tok_per_sec_cap_with_debounce(
                self.inner.platform,
                &guard.policy,
                &snap,
                silicon_debounced && !thermal_hold,
            );
            let throttle_update =
                if guard.last_notified_throttle_tps != Some(effective_throttle_tps) {
                    guard.last_notified_throttle_tps = Some(effective_throttle_tps);
                    Some(effective_throttle_tps)
                } else {
                    None
                };

            let action = match guard.lifecycle {
                NodeLifecycleState::ActiveUser => {
                    if !thermal_hold
                        && evaluate_idle_guardrails_with_debounce(
                            &guard.policy,
                            &snap,
                            silicon_debounced,
                        ) == Ok(true)
                    {
                        let from = guard.lifecycle;
                        let mut to = NodeLifecycleState::IdleEligible;
                        if has_warm {
                            to = NodeLifecycleState::ModelWarm;
                        }
                        guard.lifecycle = to;
                        let should_warm = !has_warm
                            && guard.policy.keep_model_warm.allows_warm(snap.power.on_ac)
                            && can_warm
                            && !guard.warming_in_flight
                            && !self.inner.controller.has_active_local_inference();
                        if should_warm {
                            guard.warming_in_flight = true;
                            TickAction::TransitionAndWarm {
                                from,
                                to,
                                snapshot: snap,
                            }
                        } else {
                            TickAction::TransitionOnly {
                                from,
                                to,
                                snapshot: snap,
                            }
                        }
                    } else {
                        TickAction::None
                    }
                }
                NodeLifecycleState::IdleEligible => {
                    if let Some(_reason) = evaluate_active_preemption_with_debounce(
                        &guard.policy,
                        prev_snap.as_ref(),
                        &snap,
                        silicon_debounced,
                    ) {
                        let from = guard.lifecycle;
                        let to = NodeLifecycleState::ActiveUser;
                        guard.lifecycle = to;
                        TickAction::TransitionOnly {
                            from,
                            to,
                            snapshot: snap,
                        }
                    } else if has_warm {
                        let from = guard.lifecycle;
                        let to = NodeLifecycleState::ModelWarm;
                        guard.lifecycle = to;
                        TickAction::TransitionOnly {
                            from,
                            to,
                            snapshot: snap,
                        }
                    } else if guard.policy.keep_model_warm.allows_warm(snap.power.on_ac)
                        && can_warm
                        && !guard.warming_in_flight
                        && !self.inner.controller.has_active_local_inference()
                    {
                        guard.warming_in_flight = true;
                        TickAction::WarmOnly
                    } else {
                        TickAction::None
                    }
                }
                NodeLifecycleState::ModelWarm => {
                    if let Some(reason) = evaluate_active_preemption_with_debounce(
                        &guard.policy,
                        prev_snap.as_ref(),
                        &snap,
                        silicon_debounced,
                    ) {
                        let from = guard.lifecycle;
                        let to = NodeLifecycleState::ActiveUser;
                        guard.lifecycle = to;
                        let local_active = self.inner.controller.has_active_local_inference();
                        let unload = !local_active
                            && self.should_unload_weights_on_exit(
                                &guard.policy,
                                reason,
                                snap.power.on_ac,
                            );
                        if local_active {
                            debug!(
                                ?reason,
                                "deferring warm weight eviction while local chat/Orchestrate inference is active"
                            );
                        }
                        TickAction::EvictWarmWeights {
                            from,
                            to,
                            snapshot: snap,
                            reason,
                            unload,
                        }
                    } else if guard.warmed_by_idle_engine
                        && !guard.policy.keep_model_warm.allows_warm(snap.power.on_ac)
                        && !self.inner.controller.has_active_local_inference()
                    {
                        let from = guard.lifecycle;
                        let to = NodeLifecycleState::IdleEligible;
                        guard.lifecycle = to;
                        guard.warmed_by_idle_engine = false;
                        let reason = if snap.power.on_ac {
                            YieldReason::ManualPause
                        } else {
                            YieldReason::Unplugged
                        };
                        TickAction::EvictWarmWeights {
                            from,
                            to,
                            snapshot: snap,
                            reason,
                            unload: true,
                        }
                    } else if !has_warm {
                        let from = guard.lifecycle;
                        let to = NodeLifecycleState::IdleEligible;
                        guard.lifecycle = to;
                        guard.warmed_by_idle_engine = false;
                        TickAction::TransitionOnly {
                            from,
                            to,
                            snapshot: snap,
                        }
                    } else {
                        TickAction::None
                    }
                }
                NodeLifecycleState::Computing => {
                    if let Some(reason) = evaluate_active_preemption_with_debounce(
                        &guard.policy,
                        prev_snap.as_ref(),
                        &snap,
                        silicon_debounced,
                    ) {
                        TickAction::PreemptComputing {
                            reason,
                            snapshot: snap,
                        }
                    } else {
                        TickAction::None
                    }
                }
                NodeLifecycleState::Yielding => TickAction::None,
            };
            (action, throttle_update)
        };

        if let Some(target_tps) = throttle_update {
            self.inner.controller.on_throttle_target_changed(target_tps);
        }

        match action {
            TickAction::None => {}
            TickAction::TransitionOnly { from, to, snapshot } => {
                debug!(?from, ?to, "idle lifecycle state changed");
                let _ = self
                    .inner
                    .events_tx
                    .send(IdleTransitionEvent::StateChanged { from, to, snapshot });
            }
            TickAction::TransitionAndWarm { from, to, snapshot } => {
                let _ = self
                    .inner
                    .events_tx
                    .send(IdleTransitionEvent::StateChanged { from, to, snapshot });
                self.spawn_background_warmup();
            }
            TickAction::WarmOnly => {
                self.spawn_background_warmup();
            }
            TickAction::EvictWarmWeights {
                from,
                to,
                snapshot,
                reason,
                unload,
            } => {
                if unload {
                    info!(
                        ?reason,
                        platform = ?self.inner.platform,
                        "unloading warm model weights on user return / guardrail exit"
                    );
                    let _ = self.inner.controller.abort_and_evict(true).await;
                }
                let _ = self
                    .inner
                    .events_tx
                    .send(IdleTransitionEvent::StateChanged { from, to, snapshot });
            }
            TickAction::PreemptComputing { reason, snapshot } => {
                let _ = self.execute_preemption(reason, snapshot).await;
            }
        }
    }

    fn spawn_background_warmup(&self) {
        let engine = self.clone();
        tokio::spawn(async move {
            let res = engine.inner.controller.warm_default_model().await;
            let mut transitioned = None;
            let mut evict_after_race = false;

            {
                if let Ok(mut guard) = engine.inner.state.write() {
                    guard.warming_in_flight = false;
                    match res {
                        Ok(Some(_model_id)) => {
                            let warm_allowed = guard
                                .policy
                                .keep_model_warm
                                .allows_warm(guard.last_snapshot.power.on_ac);
                            if guard.lifecycle == NodeLifecycleState::IdleEligible && warm_allowed {
                                guard.lifecycle = NodeLifecycleState::ModelWarm;
                                guard.warmed_by_idle_engine = true;
                                transitioned = Some((
                                    NodeLifecycleState::IdleEligible,
                                    NodeLifecycleState::ModelWarm,
                                    guard.last_snapshot.clone(),
                                ));
                            } else if !engine.inner.controller.has_active_local_inference()
                                && (!warm_allowed
                                    || (guard.lifecycle == NodeLifecycleState::ActiveUser
                                        && engine.should_unload_weights_on_exit(
                                            &guard.policy,
                                            YieldReason::UserInput,
                                            guard.last_snapshot.power.on_ac,
                                        )))
                            {
                                evict_after_race = true;
                            }
                        }
                        Ok(None) => {}
                        Err(err) => {
                            warn!(error = %err, "background idle model warm-up failed");
                        }
                    }
                }
            }

            if evict_after_race {
                let _ = engine.inner.controller.abort_and_evict(true).await;
                return;
            }

            if let Some((from, to, snapshot)) = transitioned {
                let _ = engine
                    .inner
                    .events_tx
                    .send(IdleTransitionEvent::StateChanged { from, to, snapshot });
            }
        });
    }

    async fn execute_preemption(
        &self,
        reason: YieldReason,
        snapshot: HostActivitySnapshot,
    ) -> Option<YieldEvent> {
        let started = Instant::now();

        let (lease_slot, unload_weights) = {
            let Ok(mut guard) = self.inner.state.write() else {
                return None;
            };
            guard.last_snapshot = snapshot.clone();
            if guard.lifecycle != NodeLifecycleState::Computing {
                return None;
            }
            let Ok(yielding) = guard.lifecycle.transition_to(NodeLifecycleState::Yielding) else {
                return None;
            };
            guard.lifecycle = yielding;
            let slot = guard.active_lease.take();
            let unload =
                self.should_unload_weights_on_exit(&guard.policy, reason, snapshot.power.on_ac);
            (slot, unload)
        };

        let _ = self
            .inner
            .events_tx
            .send(IdleTransitionEvent::StateChanged {
                from: NodeLifecycleState::Computing,
                to: NodeLifecycleState::Yielding,
                snapshot: snapshot.clone(),
            });

        // 1. Fire cancellation token immediately so SSE token loop exits in microseconds.
        if let Some(ref slot) = lease_slot {
            slot.cancel_token.cancel();
        }

        // 2. Abort `llama-server` stream and unload VRAM/RAM weights if required (`<500ms` contract).
        let controller_ms = self
            .inner
            .controller
            .abort_and_evict(unload_weights)
            .await
            .unwrap_or(0);

        let wall_ms = started.elapsed().as_millis() as u32;
        let abort_latency_ms = wall_ms.max(controller_ms);

        let (task_id, lease_id, generated_tokens, partial_output) =
            if let Some(ref slot) = lease_slot {
                let (toks, partial) = slot
                    .progress
                    .lock()
                    .map(|g| (g.0, (!g.1.is_empty()).then(|| g.1.clone())))
                    .unwrap_or((0, None));
                (slot.task_id, slot.lease_id, toks, partial)
            } else {
                (Uuid::nil(), Uuid::nil(), 0, None)
            };

        let yield_event = YieldEvent {
            task_id,
            lease_id,
            worker_node_id: self.inner.node_id.clone(),
            reason,
            generated_tokens,
            partial_output,
            abort_latency_ms,
            occurred_at: Utc::now(),
        };

        if let Some(slot) = lease_slot {
            let _ = slot.yield_tx.send(Some(yield_event.clone()));
        }

        if let Ok(mut guard) = self.inner.state.write() {
            if reason == YieldReason::ThermalSpike {
                guard.thermal_cooldown_until =
                    Some(Instant::now() + guard.thermal_cooldown_duration);
                guard.thermal_recovery_pending = true;
            }
            guard.last_yield_event = Some(yield_event.clone());
            if guard.lifecycle == NodeLifecycleState::Yielding {
                guard.lifecycle = NodeLifecycleState::ActiveUser;
            }
        }

        info!(
            worker = %self.inner.node_id,
            ?reason,
            abort_latency_ms,
            generated_tokens,
            unloaded_weights = unload_weights,
            "fast-yield preemption completed (<500ms contract)"
        );

        let _ = self.inner.events_tx.send(IdleTransitionEvent::Preempted {
            event: yield_event.clone(),
        });
        let _ = self
            .inner
            .events_tx
            .send(IdleTransitionEvent::StateChanged {
                from: NodeLifecycleState::Yielding,
                to: NodeLifecycleState::ActiveUser,
                snapshot,
            });

        Some(yield_event)
    }

    fn should_unload_weights_on_exit(
        &self,
        policy: &IdlePolicyConfig,
        reason: YieldReason,
        on_ac: bool,
    ) -> bool {
        // Per PLAN.md §5.3: memory-constrained nodes (Linux arm64, Android) ALWAYS
        // unload weights immediately on yield/wake so the user gets 100% of RAM/VRAM back.
        if matches!(
            self.inner.platform,
            PlatformTarget::LinuxArm64 | PlatformTarget::Android
        ) {
            return true;
        }
        if !policy.keep_model_warm.allows_warm(on_ac) {
            return true;
        }
        matches!(
            reason,
            YieldReason::GameStarted | YieldReason::MemoryPressure | YieldReason::ThermalSpike
        )
    }
}
