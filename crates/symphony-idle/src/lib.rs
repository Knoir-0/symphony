//! `symphony-idle` — OS-specific idle, power, thermal, and game process guards
//! plus the `<500ms` fast-yield preemption state machine (`PLAN.md` §5 & Phase 3).

pub mod android;
pub mod engine;
pub mod linux;
pub mod macos;

use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use chrono::{Datelike, Local, Timelike, Utc};
use serde::{Deserialize, Serialize};
use symphony_core::domain::{
    IdlePolicyConfig, PlatformTarget, PowerTelemetry, ThermalStatus, YieldReason,
};
use symphony_core::Result;

pub use android::{
    current_epoch_ms, get_android_bridge_state, map_android_thermal_status,
    push_android_bridge_state, should_hold_android_idle_locks,
    should_hold_android_idle_locks_for_policy, should_hold_android_idle_locks_with_guard,
    snapshot_from_android_bridge, subscribe_android_sensor_interrupts, update_android_bridge_state,
    AndroidForegroundServiceState, AndroidIdleMonitor, ANDROID_THERMAL_STATUS_CRITICAL,
    ANDROID_THERMAL_STATUS_EMERGENCY, ANDROID_THERMAL_STATUS_LIGHT,
    ANDROID_THERMAL_STATUS_MODERATE, ANDROID_THERMAL_STATUS_NONE, ANDROID_THERMAL_STATUS_SEVERE,
    ANDROID_THERMAL_STATUS_SHUTDOWN,
};
pub use engine::{
    BoxFuture, IdlePreemptionEngine, IdleRuntimeStatus, IdleTransitionEvent,
    ModelLifecycleController, PreemptionHandle,
};
pub use linux::{
    classify_arm_soc_temp_celsius, classify_game_process, classify_gpu_temp_celsius,
    classify_silicon_temp_celsius, compute_headless_pts_idle_secs,
    detect_active_steam_or_gamescope_game, parse_linux_psi_full_avg10,
    parse_logind_session_properties, parse_nvidia_smi_temps, parse_steam_registry_running_app_id,
    parse_upower_dump, read_proc_memory_status, read_sysfs_power_supply,
    read_sysfs_thermal_reading, read_sysfs_thermal_status, LinuxIdleMonitor, LinuxSensorPaths,
    LinuxThermalReading,
};
#[cfg(target_os = "macos")]
pub use macos::{query_iokit_hid_idle_secs, query_iops_power, MacosIdleMonitor};

/// Environment variable pointing to an optional JSON file containing a `HostActivitySnapshot`
/// override for deterministic multi-daemon E2E preemption verification.
pub const IDLE_OVERRIDE_ENV_VAR: &str = "SYMPHONY_IDLE_OVERRIDE_PATH";

/// Point-in-time host sensor snapshot consumed by the idle preemption state machine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostActivitySnapshot {
    pub user_idle_secs: u64,
    pub screen_interactive: bool,
    pub active_game_detected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_game_label: Option<String>,
    #[serde(default)]
    pub memory_pressure: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_mem_mb: Option<u64>,
    pub power: PowerTelemetry,
}

impl Default for HostActivitySnapshot {
    fn default() -> Self {
        Self {
            user_idle_secs: 0,
            screen_interactive: true,
            active_game_detected: false,
            active_game_label: None,
            memory_pressure: false,
            free_mem_mb: None,
            power: PowerTelemetry {
                on_ac: true,
                battery_pct: 100,
                thermal: ThermalStatus::Nominal,
                battery_temp_c: None,
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
        }
    }
}

/// Emergency silicon temperature cutoff (`°C`) that bypasses sustained-spike debouncing.
pub const SILICON_EMERGENCY_CUTOFF_CELSIUS: f32 = 100.0;

/// Margin (`°C`) below `policy.max_silicon_temp_celsius` where proactive silicon pacing (`Fair`) begins.
pub const SILICON_THROTTLE_APPROACH_MARGIN_CELSIUS: f32 = 5.0;

/// Hysteresis margin (`°C`) below `policy.max_silicon_temp_celsius` required before exiting silicon thermal cooldown.
pub const SILICON_COOLDOWN_HYSTERESIS_CELSIUS: f32 = 3.0;

/// Classifies a measured CPU/GPU silicon temperature against the user's configured silicon ceiling.
pub fn classify_silicon_temp_for_ceiling(temp_c: f32, max_silicon_temp_c: f32) -> ThermalStatus {
    let critical_c = (max_silicon_temp_c + 5.0).min(SILICON_EMERGENCY_CUTOFF_CELSIUS);
    if temp_c >= critical_c {
        ThermalStatus::Critical
    } else if temp_c >= max_silicon_temp_c {
        ThermalStatus::Serious
    } else if temp_c >= (max_silicon_temp_c - SILICON_THROTTLE_APPROACH_MARGIN_CELSIUS) {
        ThermalStatus::Fair
    } else {
        ThermalStatus::Nominal
    }
}

/// Computes the effective `ThermalStatus` for a snapshot under `policy`.
/// When raw CPU or GPU silicon temperatures are available, evaluates each against its own
/// configured ceiling (`max_silicon_temp_celsius` for CPU/SoC, `max_gpu_temp_celsius` for GPU)
/// and returns the higher severity; otherwise uses the OS-provided `snapshot.power.thermal`.
pub fn effective_thermal_status(
    policy: &IdlePolicyConfig,
    snapshot: &HostActivitySnapshot,
) -> ThermalStatus {
    let cpu_status = snapshot
        .power
        .silicon_temp_c
        .map(|c| classify_silicon_temp_for_ceiling(c, policy.max_silicon_temp_celsius));
    let gpu_status = snapshot
        .power
        .gpu_temp_c
        .map(|g| classify_silicon_temp_for_ceiling(g, policy.max_gpu_temp_celsius));
    match (cpu_status, gpu_status) {
        (Some(c), Some(g)) => c.max_severity(g),
        (Some(c), None) => c,
        (None, Some(g)) => g,
        (None, None) => snapshot.power.thermal,
    }
}

/// Returns `true` when a thermal spike comes solely from a non-critical CPU or GPU silicon
/// excursion (`ceiling <= temp < critical`) while battery thermals remain safe,
/// making it eligible for the sustained-spike debounce window so fans have time to ramp up.
pub fn is_debounceable_silicon_spike(
    policy: &IdlePolicyConfig,
    snapshot: &HostActivitySnapshot,
) -> bool {
    if snapshot
        .power
        .battery_temp_c
        .is_some_and(|t| t > policy.max_battery_temp_celsius)
    {
        return false;
    }
    if snapshot.power.silicon_temp_c.is_none() && snapshot.power.gpu_temp_c.is_none() {
        return false;
    }
    effective_thermal_status(policy, snapshot) == ThermalStatus::Serious
}

/// Evaluates whether a node satisfies all user-configured guardrails to enter `IDLE_ELIGIBLE`,
/// or returns the immediate `YieldReason` if a hard guardrail is violated.
pub fn evaluate_idle_guardrails(
    policy: &IdlePolicyConfig,
    snapshot: &HostActivitySnapshot,
) -> std::result::Result<bool, YieldReason> {
    let now_epoch_secs = Utc::now().timestamp().max(0) as u64;
    let local_now = Local::now();
    let local_weekday = local_now.weekday().num_days_from_sunday() as u8;
    let local_hour = local_now.hour() as u8;
    evaluate_idle_guardrails_at_with_debounce(
        policy,
        snapshot,
        now_epoch_secs,
        local_weekday,
        local_hour,
        false,
    )
}

/// Variant of [`evaluate_idle_guardrails`] that optionally defers non-critical silicon spikes
/// while within the sustained-spike debounce grace window.
pub fn evaluate_idle_guardrails_with_debounce(
    policy: &IdlePolicyConfig,
    snapshot: &HostActivitySnapshot,
    silicon_spike_debounced: bool,
) -> std::result::Result<bool, YieldReason> {
    let now_epoch_secs = Utc::now().timestamp().max(0) as u64;
    let local_now = Local::now();
    let local_weekday = local_now.weekday().num_days_from_sunday() as u8;
    let local_hour = local_now.hour() as u8;
    evaluate_idle_guardrails_at_with_debounce(
        policy,
        snapshot,
        now_epoch_secs,
        local_weekday,
        local_hour,
        silicon_spike_debounced,
    )
}

/// Deterministic variant of [`evaluate_idle_guardrails`] accepting explicit wall-clock timestamps
/// for unit tests and schedule/snooze verification.
pub fn evaluate_idle_guardrails_at(
    policy: &IdlePolicyConfig,
    snapshot: &HostActivitySnapshot,
    now_epoch_secs: u64,
    local_hour: u8,
) -> std::result::Result<bool, YieldReason> {
    evaluate_idle_guardrails_at_with_debounce(
        policy,
        snapshot,
        now_epoch_secs,
        1,
        local_hour,
        false,
    )
}

/// Deterministic variant of [`evaluate_idle_guardrails`] accepting explicit weekday (`0=Sun..=6=Sat`)
/// and local hour (`0..=23`) for schedule verification.
pub fn evaluate_idle_guardrails_at_day(
    policy: &IdlePolicyConfig,
    snapshot: &HostActivitySnapshot,
    now_epoch_secs: u64,
    local_weekday: u8,
    local_hour: u8,
) -> std::result::Result<bool, YieldReason> {
    evaluate_idle_guardrails_at_with_debounce(
        policy,
        snapshot,
        now_epoch_secs,
        local_weekday,
        local_hour,
        false,
    )
}

fn evaluate_idle_guardrails_at_with_debounce(
    policy: &IdlePolicyConfig,
    snapshot: &HostActivitySnapshot,
    now_epoch_secs: u64,
    local_weekday: u8,
    local_hour: u8,
    silicon_spike_debounced: bool,
) -> std::result::Result<bool, YieldReason> {
    if !policy.share_enabled || policy.is_snoozed_at(now_epoch_secs) {
        return Err(YieldReason::ManualPause);
    }
    if !policy.is_within_schedule(local_weekday, local_hour) {
        return Err(YieldReason::OutsideSchedule);
    }
    if snapshot.active_game_detected {
        return Err(YieldReason::GameStarted);
    }
    if snapshot.memory_pressure {
        return Err(YieldReason::MemoryPressure);
    }
    if let Some(temp_c) = snapshot.power.battery_temp_c {
        if temp_c > policy.max_battery_temp_celsius {
            return Err(YieldReason::ThermalSpike);
        }
    }
    let thermal = effective_thermal_status(policy, snapshot);
    let suppress_silicon_serious =
        silicon_spike_debounced && is_debounceable_silicon_spike(policy, snapshot);
    if matches!(thermal, ThermalStatus::Critical)
        || (matches!(thermal, ThermalStatus::Serious) && !suppress_silicon_serious)
    {
        return Err(YieldReason::ThermalSpike);
    }
    if !snapshot.power.on_ac {
        if policy.require_ac_power
            || snapshot.power.battery_pct < policy.min_battery_pct_when_unplugged
        {
            return Err(YieldReason::Unplugged);
        }
    }
    if !policy.share_while_active && snapshot.user_idle_secs < policy.idle_delay_secs {
        return Ok(false);
    }
    Ok(true)
}

/// Evaluates whether an already-idle or computing node (`IDLE_ELIGIBLE`, `MODEL_WARM`, `COMPUTING`)
/// must immediately yield (`<500ms`), distinguishing `ScreenOn` and `UserInput` wake interrupts.
pub fn evaluate_active_preemption(
    policy: &IdlePolicyConfig,
    previous: Option<&HostActivitySnapshot>,
    current: &HostActivitySnapshot,
) -> Option<YieldReason> {
    evaluate_active_preemption_with_debounce(policy, previous, current, false)
}

/// Variant of [`evaluate_active_preemption`] honoring the sustained-spike debounce window for
/// non-critical silicon temperature excursions.
pub fn evaluate_active_preemption_with_debounce(
    policy: &IdlePolicyConfig,
    previous: Option<&HostActivitySnapshot>,
    current: &HostActivitySnapshot,
    silicon_spike_debounced: bool,
) -> Option<YieldReason> {
    match evaluate_idle_guardrails_with_debounce(policy, current, silicon_spike_debounced) {
        Err(hard_reason) => return Some(hard_reason),
        Ok(false) => {
            if !policy.share_while_active
                && previous.is_some_and(|prev| !prev.screen_interactive)
                && current.screen_interactive
            {
                return Some(YieldReason::ScreenOn);
            }
            return Some(YieldReason::UserInput);
        }
        Ok(true) => {}
    }

    // In dedicated (`share_while_active`) mode, user keyboard/mouse/screen wake events do not
    // preempt remote tasks; hard safety guardrails above still preempt immediately.
    if policy.share_while_active {
        return None;
    }

    // Even if `idle_delay_secs == 0`, detect fresh user wake events (`screen_interactive` turning on
    // or `user_idle_secs` resetting downward due to keyboard/mouse/controller input).
    if let Some(prev) = previous {
        let screen_just_woke = !prev.screen_interactive && current.screen_interactive;
        if screen_just_woke {
            return Some(YieldReason::ScreenOn);
        }
        if prev.user_idle_secs >= 5 && current.user_idle_secs + 2 < prev.user_idle_secs {
            return Some(YieldReason::UserInput);
        }
    }

    None
}

/// Trait implemented by platform-native activity monitors (`IOKit` on macOS,
/// `logind`/`UPower`/`gamescope` on Linux, `PowerManager`/`BatteryManager` on Android).
pub trait PlatformIdleMonitor: Send + Sync {
    fn sample(&self) -> Result<HostActivitySnapshot>;
}

/// Wraps a native `PlatformIdleMonitor` with optional in-memory or `SYMPHONY_IDLE_OVERRIDE_PATH`
/// JSON sensor overrides for deterministic multi-node preemption tests.
pub struct OverridableIdleMonitor {
    inner: Arc<dyn PlatformIdleMonitor>,
    override_file: Option<PathBuf>,
    memory_override: RwLock<Option<HostActivitySnapshot>>,
}

impl OverridableIdleMonitor {
    pub fn new(inner: Arc<dyn PlatformIdleMonitor>) -> Self {
        let override_file = std::env::var(IDLE_OVERRIDE_ENV_VAR)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        Self {
            inner,
            override_file,
            memory_override: RwLock::new(None),
        }
    }

    pub fn with_override_file(inner: Arc<dyn PlatformIdleMonitor>, file: Option<PathBuf>) -> Self {
        Self {
            inner,
            override_file: file,
            memory_override: RwLock::new(None),
        }
    }

    pub fn set_memory_override(&self, snap: Option<HostActivitySnapshot>) {
        if let Ok(mut guard) = self.memory_override.write() {
            *guard = snap;
        }
    }
}

impl PlatformIdleMonitor for OverridableIdleMonitor {
    fn sample(&self) -> Result<HostActivitySnapshot> {
        if let Ok(guard) = self.memory_override.read() {
            if let Some(ref snap) = *guard {
                return Ok(snap.clone());
            }
        }
        if let Some(ref path) = self.override_file {
            if let Ok(raw) = std::fs::read_to_string(path) {
                if let Ok(snap) = serde_json::from_str::<HostActivitySnapshot>(&raw) {
                    return Ok(snap);
                }
            }
        }
        self.inner.sample()
    }
}

/// Hysteresis margin (`°C`) required below `policy.max_battery_temp_celsius` before exiting
/// an automatic thermal cooldown pause (`PLAN.md` §10 thermal safety hardening).
pub const THERMAL_COOLDOWN_HYSTERESIS_CELSIUS: f32 = 1.5;

/// Margin (`°C`) below `policy.max_battery_temp_celsius` where proactive token-rate throttling engages.
pub const THERMAL_THROTTLE_APPROACH_MARGIN_CELSIUS: f32 = 2.5;

/// Evaluates whether a node that previously hit a `ThermalSpike` has cooled safely past the
/// hysteresis thresholds (`max_battery_temp_celsius - 1.5°C`, `max_silicon_temp_celsius - 3.0°C`,
/// and `max_gpu_temp_celsius - 3.0°C`).
pub fn is_within_thermal_cooldown_hysteresis(
    policy: &IdlePolicyConfig,
    snapshot: &HostActivitySnapshot,
) -> bool {
    let thermal = effective_thermal_status(policy, snapshot);
    if matches!(thermal, ThermalStatus::Serious | ThermalStatus::Critical) {
        return false;
    }
    if let Some(cpu_c) = snapshot.power.silicon_temp_c {
        if cpu_c > (policy.max_silicon_temp_celsius - SILICON_COOLDOWN_HYSTERESIS_CELSIUS) {
            return false;
        }
    }
    if let Some(gpu_c) = snapshot.power.gpu_temp_c {
        if gpu_c > (policy.max_gpu_temp_celsius - SILICON_COOLDOWN_HYSTERESIS_CELSIUS) {
            return false;
        }
    }
    if let Some(temp_c) = snapshot.power.battery_temp_c {
        if temp_c > (policy.max_battery_temp_celsius - THERMAL_COOLDOWN_HYSTERESIS_CELSIUS) {
            return false;
        }
    }
    true
}

/// Computes an optional proactive token-rate cap (`tok/s`) when a device enters a warm thermal zone
/// (`ThermalStatus::Fair` or battery within `2.5°C` of `max_battery_temp_celsius`, e.g. `37.5°C–40.0°C`
/// on Android), shedding sustained GPU/NPU heat during overnight runs (`PLAN.md` §10).
pub fn evaluate_thermal_throttle_tok_per_sec(
    platform: PlatformTarget,
    policy: &IdlePolicyConfig,
    snapshot: &HostActivitySnapshot,
) -> Option<f32> {
    evaluate_thermal_throttle_tok_per_sec_with_debounce(platform, policy, snapshot, false)
}

/// Variant of [`evaluate_thermal_throttle_tok_per_sec`] that also engages proactive pacing while
/// a non-critical silicon excursion is inside its sustained-spike debounce window.
pub fn evaluate_thermal_throttle_tok_per_sec_with_debounce(
    platform: PlatformTarget,
    policy: &IdlePolicyConfig,
    snapshot: &HostActivitySnapshot,
    silicon_spike_debounced: bool,
) -> Option<f32> {
    let thermal = effective_thermal_status(policy, snapshot);
    let debounced_silicon =
        silicon_spike_debounced && is_debounceable_silicon_spike(policy, snapshot);
    if matches!(thermal, ThermalStatus::Critical)
        || (matches!(thermal, ThermalStatus::Serious) && !debounced_silicon)
    {
        return None;
    }
    let warm_battery = snapshot.power.battery_temp_c.is_some_and(|t| {
        t >= (policy.max_battery_temp_celsius - THERMAL_THROTTLE_APPROACH_MARGIN_CELSIUS)
            && t <= policy.max_battery_temp_celsius
    });
    if thermal != ThermalStatus::Fair && !warm_battery && !debounced_silicon {
        return None;
    }

    let target_tps = match platform {
        PlatformTarget::Android => 8.0,
        PlatformTarget::LinuxArm64 => 10.0,
        PlatformTarget::Macos | PlatformTarget::LinuxX86_64 => 20.0,
    };
    Some(target_tps)
}

/// Combines automatic thermal pacing with any voluntary user-configured fan/speed cap (`max_tok_per_sec`),
/// returning the stricter (lower) `tok/s` ceiling.
pub fn evaluate_effective_tok_per_sec_cap(
    platform: PlatformTarget,
    policy: &IdlePolicyConfig,
    snapshot: &HostActivitySnapshot,
) -> Option<f32> {
    evaluate_effective_tok_per_sec_cap_with_debounce(platform, policy, snapshot, false)
}

/// Debounce-aware variant of [`evaluate_effective_tok_per_sec_cap`].
pub fn evaluate_effective_tok_per_sec_cap_with_debounce(
    platform: PlatformTarget,
    policy: &IdlePolicyConfig,
    snapshot: &HostActivitySnapshot,
    silicon_spike_debounced: bool,
) -> Option<f32> {
    let thermal_cap = evaluate_thermal_throttle_tok_per_sec_with_debounce(
        platform,
        policy,
        snapshot,
        silicon_spike_debounced,
    );
    let user_cap = policy.max_tok_per_sec.filter(|v| v.is_finite() && *v > 0.0);
    match (thermal_cap, user_cap) {
        (Some(t), Some(u)) => Some(t.min(u)),
        (Some(t), None) => Some(t),
        (None, Some(u)) => Some(u),
        (None, None) => None,
    }
}

/// Constructs the native OS `OverridableIdleMonitor` for the current platform.
pub fn create_platform_idle_monitor() -> Arc<OverridableIdleMonitor> {
    #[cfg(target_os = "macos")]
    let native: Arc<dyn PlatformIdleMonitor> = Arc::new(macos::MacosIdleMonitor::new());

    #[cfg(target_os = "android")]
    let native: Arc<dyn PlatformIdleMonitor> = Arc::new(android::AndroidIdleMonitor::new());

    #[cfg(not(any(target_os = "macos", target_os = "android")))]
    let native: Arc<dyn PlatformIdleMonitor> = Arc::new(LinuxIdleMonitor::default());

    Arc::new(OverridableIdleMonitor::new(native))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::time::{Duration, Instant};

    use symphony_core::domain::{KeepModelWarmMode, NodeId, NodeLifecycleState, PlatformTarget};
    use uuid::Uuid;

    use super::*;

    struct MockController {
        warm: AtomicBool,
        evict_calls: AtomicU32,
        unload_calls: AtomicU32,
    }

    impl MockController {
        fn new(initially_warm: bool) -> Self {
            Self {
                warm: AtomicBool::new(initially_warm),
                evict_calls: AtomicU32::new(0),
                unload_calls: AtomicU32::new(0),
            }
        }
    }

    impl ModelLifecycleController for MockController {
        fn has_warm_model(&self) -> bool {
            self.warm.load(Ordering::SeqCst)
        }

        fn can_warm_model(&self) -> bool {
            true
        }

        fn warm_default_model(&self) -> BoxFuture<'_, Result<Option<String>>> {
            Box::pin(async move {
                self.warm.store(true, Ordering::SeqCst);
                Ok(Some("qwen2.5-coder-7b-q4_k_m".to_string()))
            })
        }

        fn abort_and_evict(&self, unload_weights: bool) -> BoxFuture<'_, Result<u32>> {
            Box::pin(async move {
                self.evict_calls.fetch_add(1, Ordering::SeqCst);
                if unload_weights {
                    self.unload_calls.fetch_add(1, Ordering::SeqCst);
                    self.warm.store(false, Ordering::SeqCst);
                }
                Ok(12)
            })
        }
    }

    struct StaticMonitor(HostActivitySnapshot);
    impl PlatformIdleMonitor for StaticMonitor {
        fn sample(&self) -> Result<HostActivitySnapshot> {
            Ok(self.0.clone())
        }
    }

    #[test]
    fn guardrails_trigger_fast_yield_on_game_launch_thermal_memory_and_unplug() {
        let policy = IdlePolicyConfig::default_for_platform(PlatformTarget::LinuxX86_64);
        let mut snap = HostActivitySnapshot {
            user_idle_secs: 400,
            screen_interactive: false,
            active_game_detected: false,
            active_game_label: None,
            memory_pressure: false,
            free_mem_mb: Some(9_600),
            power: PowerTelemetry {
                on_ac: true,
                battery_pct: 95,
                thermal: ThermalStatus::Nominal,
                battery_temp_c: Some(36.0),
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
        };
        assert_eq!(evaluate_idle_guardrails(&policy, &snap), Ok(true));

        snap.active_game_detected = true;
        assert_eq!(
            evaluate_idle_guardrails(&policy, &snap),
            Err(YieldReason::GameStarted)
        );

        // Game Process Guard is permanently enforced whenever a game is detected, even if `game_guard` is false.
        let mut guard_off_policy = policy.clone();
        guard_off_policy.game_guard = false;
        snap.active_game_detected = true;
        assert_eq!(
            evaluate_idle_guardrails(&guard_off_policy, &snap),
            Err(YieldReason::GameStarted)
        );

        snap.active_game_detected = false;
        snap.memory_pressure = true;
        assert_eq!(
            evaluate_idle_guardrails(&policy, &snap),
            Err(YieldReason::MemoryPressure)
        );

        snap.memory_pressure = false;
        snap.power.battery_temp_c = Some(46.5);
        assert_eq!(
            evaluate_idle_guardrails(&policy, &snap),
            Err(YieldReason::ThermalSpike)
        );

        snap.power.battery_temp_c = Some(35.0);
        snap.power.on_ac = false;
        assert_eq!(
            evaluate_idle_guardrails(&policy, &snap),
            Err(YieldReason::Unplugged)
        );
    }

    #[test]
    fn linux_sysfs_procfs_and_gamescope_guards_parse_accurately() {
        let tmp = tempfile::tempdir().unwrap();
        let sys_ps = tmp.path().join("sys/class/power_supply");
        let sys_th = tmp.path().join("sys/class/thermal");
        let sys_hw = tmp.path().join("sys/class/hwmon");
        let sys_drm = tmp.path().join("sys/class/drm");
        let proc_dir = tmp.path().join("proc");
        let reg_vdf = tmp.path().join("registry.vdf");

        // 1. Mock Steam Deck USB-C PD dock (`ucsi-source-psy`) + battery (`BAT1`)
        std::fs::create_dir_all(sys_ps.join("ucsi-source-psy-0")).unwrap();
        std::fs::write(sys_ps.join("ucsi-source-psy-0/type"), "USB_PD\n").unwrap();
        std::fs::write(sys_ps.join("ucsi-source-psy-0/online"), "1\n").unwrap();

        std::fs::create_dir_all(sys_ps.join("BAT1")).unwrap();
        std::fs::write(sys_ps.join("BAT1/type"), "Battery\n").unwrap();
        std::fs::write(sys_ps.join("BAT1/capacity"), "92\n").unwrap();
        std::fs::write(sys_ps.join("BAT1/status"), "Not charging\n").unwrap();
        std::fs::write(sys_ps.join("BAT1/temp"), "345\n").unwrap();

        let (on_ac, pct, temp) = read_sysfs_power_supply(&sys_ps).unwrap();
        assert!(on_ac);
        assert_eq!(pct, 92);
        assert_eq!(temp, Some(34.5));

        // 2. Mock x86_64 laptop/APU thermal zone (`68.0°C` Nominal -> `91.0°C` Fair -> `96.0°C` Serious)
        std::fs::create_dir_all(sys_th.join("thermal_zone0")).unwrap();
        std::fs::write(sys_th.join("thermal_zone0/temp"), "68000\n").unwrap();
        assert_eq!(
            read_sysfs_thermal_status(&sys_th, &sys_hw),
            ThermalStatus::Nominal
        );
        std::fs::write(sys_th.join("thermal_zone0/temp"), "88000\n").unwrap();
        assert_eq!(
            read_sysfs_thermal_status(&sys_th, &sys_hw),
            ThermalStatus::Nominal
        );
        std::fs::write(sys_th.join("thermal_zone0/temp"), "91000\n").unwrap();
        assert_eq!(
            read_sysfs_thermal_status(&sys_th, &sys_hw),
            ThermalStatus::Fair
        );
        std::fs::write(sys_th.join("thermal_zone0/temp"), "96000\n").unwrap();
        assert_eq!(
            read_sysfs_thermal_status(&sys_th, &sys_hw),
            ThermalStatus::Serious
        );

        // 3. Mock `/proc/meminfo` (16 GB Steam Deck APU with 10.5 GB available)
        std::fs::create_dir_all(&proc_dir).unwrap();
        std::fs::write(
            proc_dir.join("meminfo"),
            "MemTotal:       16384000 kB\nMemAvailable:   10752000 kB\n",
        )
        .unwrap();
        let (avail_mb, mem_pressure) = read_proc_memory_status(&proc_dir);
        assert_eq!(avail_mb, Some(10_500));
        assert!(!mem_pressure);

        // 4. Idle SteamOS Gaming Mode (`AppId=769` Steam Big Picture shell) must NOT trigger game guard!
        std::fs::write(
            &reg_vdf,
            "\"Registry\"\n{\n\t\"RunningAppID\"\t\t\"0\"\n}\n",
        )
        .unwrap();
        std::fs::create_dir_all(proc_dir.join("1100")).unwrap();
        std::fs::write(proc_dir.join("1100/comm"), "gamescope\n").unwrap();
        std::fs::write(
            proc_dir.join("1100/cmdline"),
            b"gamescope\0-e\0--\0steam -gamepadui\0",
        )
        .unwrap();
        assert_eq!(
            detect_active_steam_or_gamescope_game(&proc_dir, std::slice::from_ref(&reg_vdf)),
            None
        );

        // 5. Launching Hades II (`reaper SteamLaunch AppId=1145350`) immediately triggers game guard!
        std::fs::create_dir_all(proc_dir.join("2450")).unwrap();
        std::fs::write(proc_dir.join("2450/comm"), "reaper\n").unwrap();
        std::fs::write(
            proc_dir.join("2450/cmdline"),
            b"reaper\0SteamLaunch\0AppId=1145350\0--\0/home/deck/.steam/proton\0",
        )
        .unwrap();
        assert_eq!(
            detect_active_steam_or_gamescope_game(&proc_dir, std::slice::from_ref(&reg_vdf)),
            Some("Steam AppId 1145350".to_string())
        );

        // 6. Verify `logind` and `UPower` output parsers
        let logind = "IdleHint=yes\nIdleSinceHintMonotonic=100000000\nLockedHint=yes\n";
        assert_eq!(
            parse_logind_session_properties(logind, 460_000_000),
            Some((360, false))
        );
        let upower = "  on-battery: no\n  percentage: 88%\n";
        assert_eq!(parse_upower_dump(upower), Some((true, 88)));

        let _ = sys_drm;
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_iokit_monitor_samples_live_host_telemetry_fast() {
        let monitor = create_platform_idle_monitor();
        let started = Instant::now();
        let snap = monitor.sample().expect("macOS IOKit sample succeeds");
        assert!(
            started.elapsed() < Duration::from_millis(50),
            "IOKit FFI sensor sample should be sub-50ms"
        );
        assert!(snap.power.battery_pct <= 100);
        assert!(snap.free_mem_mb.unwrap_or(0) >= 512);
    }

    #[tokio::test]
    async fn preemption_engine_warms_on_idle_and_yields_under_500ms_on_game_start() {
        let base = Arc::new(StaticMonitor(HostActivitySnapshot {
            user_idle_secs: 10,
            screen_interactive: true,
            active_game_detected: false,
            active_game_label: None,
            memory_pressure: false,
            free_mem_mb: Some(9_200),
            power: PowerTelemetry {
                on_ac: true,
                battery_pct: 100,
                thermal: ThermalStatus::Nominal,
                battery_temp_c: Some(34.0),
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
        }));
        let monitor = Arc::new(OverridableIdleMonitor::new(base));
        let controller = Arc::new(MockController::new(false));
        let policy = IdlePolicyConfig::default_for_platform(PlatformTarget::LinuxX86_64);

        let engine = IdlePreemptionEngine::start(
            NodeId::new("node_linux_x86_worker").unwrap(),
            PlatformTarget::LinuxX86_64,
            policy,
            monitor.clone(),
            controller.clone(),
            Duration::from_millis(30),
        );

        assert_eq!(engine.current_state(), NodeLifecycleState::ActiveUser);

        // 1. Linux x86_64 host sits docked & idle for 6 minutes -> `IDLE_ELIGIBLE` -> `MODEL_WARM`!
        monitor.set_memory_override(Some(HostActivitySnapshot {
            user_idle_secs: 360,
            screen_interactive: false,
            active_game_detected: false,
            active_game_label: None,
            memory_pressure: false,
            free_mem_mb: Some(9_200),
            power: PowerTelemetry {
                on_ac: true,
                battery_pct: 100,
                thermal: ThermalStatus::Nominal,
                battery_temp_c: Some(34.0),
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
        }));

        let warm_deadline = Instant::now() + Duration::from_millis(400);
        while Instant::now() < warm_deadline {
            if engine.current_state() == NodeLifecycleState::ModelWarm {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(engine.current_state(), NodeLifecycleState::ModelWarm);
        assert!(controller.has_warm_model());

        // 2. Conductor dispatches a subtask -> `COMPUTING`
        let task_id = Uuid::new_v4();
        let lease_id = Uuid::new_v4();
        let mut handle = engine.begin_computing(task_id, lease_id).unwrap();
        assert_eq!(engine.current_state(), NodeLifecycleState::Computing);
        handle.record_delta("fn test_oauth_refresh() {\n");
        handle.record_delta("    assert!(true);\n");

        // 3. User launches a Steam game! Verify `<500ms` abort + VRAM unload + `ACTIVE_USER`!
        let wake_t0 = Instant::now();
        monitor.set_memory_override(Some(HostActivitySnapshot {
            user_idle_secs: 0,
            screen_interactive: true,
            active_game_detected: true,
            active_game_label: Some("Steam AppId 1091500".into()),
            memory_pressure: false,
            free_mem_mb: Some(9_200),
            power: PowerTelemetry {
                on_ac: true,
                battery_pct: 100,
                thermal: ThermalStatus::Nominal,
                battery_temp_c: Some(35.0),
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
        }));

        tokio::time::timeout(
            Duration::from_millis(450),
            handle.cancellation_token().cancelled(),
        )
        .await
        .expect("preemption cancellation fired well under 500ms");

        let yield_ev = handle
            .take_yield_event()
            .await
            .expect("YieldEvent recorded");
        let total_wall_ms = wake_t0.elapsed().as_millis();

        assert!(
            total_wall_ms < 500,
            "end-to-end sensor-to-eviction took {total_wall_ms}ms (must be <500ms)"
        );
        assert_eq!(yield_ev.reason, YieldReason::GameStarted);
        assert_eq!(yield_ev.generated_tokens, 2);
        assert!(yield_ev
            .partial_output
            .as_deref()
            .unwrap_or("")
            .contains("test_oauth_refresh"));
        assert!(yield_ev.abort_latency_ms < 500);
        assert_eq!(engine.current_state(), NodeLifecycleState::ActiveUser);
        assert!(
            !controller.has_warm_model(),
            "Linux host must unload weights on game yield"
        );
        assert!(controller.unload_calls.load(Ordering::SeqCst) >= 1);

        engine.shutdown();
    }

    #[tokio::test]
    async fn android_locks_thermal_throttling_and_cooldown_hysteresis_enforce_mobile_safety() {
        let policy = IdlePolicyConfig::default_for_platform(PlatformTarget::Android);
        assert_eq!(policy.idle_delay_secs, 60);
        assert_eq!(policy.max_battery_temp_celsius, 40.0);
        assert!(policy.require_ac_power);
        assert_eq!(policy.keep_model_warm, KeepModelWarmMode::Off);

        let now_ms = current_epoch_ms();
        let mut fgs = AndroidForegroundServiceState {
            bridge_connected: true,
            service_running: true,
            notification_visible: true,
            wake_lock_held: true,
            wifi_lock_held: true,
            multicast_lock_held: true,
            ignoring_battery_optimizations: true,
            notifications_permission_granted: true,
            screen_interactive: false,
            screen_off_since_epoch_ms: Some(now_ms.saturating_sub(90_000)),
            on_ac_charging: true,
            battery_pct: 88,
            battery_temp_c: 34.0,
            os_thermal_status: ANDROID_THERMAL_STATUS_NONE,
            free_mem_mb: 3_200,
            memory_pressure: false,
            jni_llama_backend: Some("vulkan".into()),
            updated_at_epoch_ms: now_ms,
        };

        // 1. Verify strict WakeLock/WifiLock rule: ONLY charging + screen off + safe temp when Screen Guard is enabled!
        assert!(should_hold_android_idle_locks(true, &fgs, 40.0));
        fgs.screen_interactive = true;
        assert!(!should_hold_android_idle_locks(true, &fgs, 40.0));
        // When Screen Guard is turned off, charging + safe temp can still hold locks while screen is on.
        assert!(should_hold_android_idle_locks_with_guard(
            true, &fgs, 40.0, false
        ));
        fgs.screen_interactive = false;
        fgs.on_ac_charging = false;
        assert!(!should_hold_android_idle_locks(true, &fgs, 40.0));
        // When the user explicitly disables `require_ac_power` and battery >= min_battery_pct_when_unplugged,
        // Android idle locks & loaded weights must stay active on battery (matching `evaluate_idle_guardrails`).
        let mut battery_policy = policy.clone();
        battery_policy.require_ac_power = false;
        battery_policy.min_battery_pct_when_unplugged = 80;
        fgs.battery_pct = 95;
        assert!(should_hold_android_idle_locks_for_policy(
            &battery_policy,
            &fgs
        ));
        fgs.battery_pct = 70;
        assert!(!should_hold_android_idle_locks_for_policy(
            &battery_policy,
            &fgs
        ));
        fgs.battery_pct = 95;
        fgs.screen_interactive = true;
        assert!(!should_hold_android_idle_locks_for_policy(
            &battery_policy,
            &fgs
        ));
        battery_policy.share_while_active = true;
        assert!(should_hold_android_idle_locks_for_policy(
            &battery_policy,
            &fgs
        ));
        fgs.screen_interactive = false;
        fgs.battery_pct = 88;
        fgs.on_ac_charging = true;
        fgs.battery_temp_c = 40.6;
        assert!(!should_hold_android_idle_locks(true, &fgs, 40.0));
        fgs.battery_temp_c = 38.2;
        assert!(should_hold_android_idle_locks(true, &fgs, 40.0));

        // 2. Verify proactive token-rate throttling at 38.2°C (within 2.5°C of 40.0°C ceiling)
        let warm_snap = snapshot_from_android_bridge(&fgs, now_ms);
        assert_eq!(warm_snap.user_idle_secs, 90);
        assert_eq!(
            evaluate_thermal_throttle_tok_per_sec(PlatformTarget::Android, &policy, &warm_snap),
            Some(8.0)
        );

        // 3. Start preemption engine on Android and verify thermal spike -> <500ms yield -> cooldown + hysteresis
        let base = Arc::new(StaticMonitor(warm_snap.clone()));
        let monitor = Arc::new(OverridableIdleMonitor::new(base));
        let controller = Arc::new(MockController::new(true));
        let engine = IdlePreemptionEngine::start(
            NodeId::new("node_android_arm64").unwrap(),
            PlatformTarget::Android,
            policy.clone(),
            monitor.clone(),
            controller.clone(),
            Duration::from_millis(25),
        );
        engine.set_thermal_cooldown_duration(Duration::from_millis(120));

        let init_status = engine.refresh_now().await;
        assert!(init_status.idle_eligible_now);
        assert!(init_status.thermal_throttled);
        assert_eq!(init_status.throttle_target_tok_per_sec, Some(8.0));

        let mut handle = engine
            .begin_computing(Uuid::new_v4(), Uuid::new_v4())
            .expect("Android phone accepts small subtask");
        handle.record_delta("Summary brief line 1\n");

        // Battery crosses 40.0°C hard ceiling -> immediate yield + RAM unload + cooldown pause!
        let mut hot_snap = warm_snap.clone();
        hot_snap.power.battery_temp_c = Some(41.2);
        monitor.set_memory_override(Some(hot_snap));
        engine.notify_sensor_interrupt();

        tokio::time::timeout(
            Duration::from_millis(300),
            handle.cancellation_token().cancelled(),
        )
        .await
        .expect("Android thermal spike preempts <300ms");

        let y = handle.take_yield_event().await.expect("yield event");
        assert_eq!(y.reason, YieldReason::ThermalSpike);
        assert!(
            !controller.has_warm_model(),
            "Android unloads weights immediately"
        );

        // Wait past cooldown timer (150ms), but keep battery at 39.2°C (above 38.5°C hysteresis): must remain blocked!
        let mut warm_hysteresis_snap = warm_snap.clone();
        warm_hysteresis_snap.power.battery_temp_c = Some(39.2);
        monitor.set_memory_override(Some(warm_hysteresis_snap));
        tokio::time::sleep(Duration::from_millis(150)).await;
        let blocked_status = engine.refresh_now().await;
        assert!(!blocked_status.idle_eligible_now);
        assert_eq!(
            blocked_status.blocking_reason,
            Some(YieldReason::ThermalSpike)
        );
        assert!(engine
            .begin_computing(Uuid::new_v4(), Uuid::new_v4())
            .is_err());

        // Cool battery down to 37.8°C (<= 38.5°C hysteresis): automatically recovers to IDLE_ELIGIBLE!
        let mut cooled_snap = warm_snap;
        cooled_snap.power.battery_temp_c = Some(37.8);
        monitor.set_memory_override(Some(cooled_snap));
        let recovered = engine.refresh_now().await;
        assert!(recovered.idle_eligible_now);
        assert_eq!(recovered.state, NodeLifecycleState::IdleEligible);

        engine.shutdown();
    }

    #[test]
    fn linux_arm64_soc_thermal_curve_and_headless_pts_idle_work() {
        use std::time::SystemTime;

        let tmp = tempfile::tempdir().unwrap();
        let sys_th = tmp.path().join("sys/class/thermal");
        let sys_hw = tmp.path().join("sys/class/hwmon");
        let dev_pts = tmp.path().join("dev/pts");
        std::fs::create_dir_all(sys_th.join("thermal_zone0")).unwrap();
        std::fs::create_dir_all(&sys_hw).unwrap();
        std::fs::create_dir_all(&dev_pts).unwrap();

        // Linux arm64 SoC `cpu-thermal` zone uses 80°C throttle guardrails:
        // 58°C -> Nominal, 73°C -> Fair (10 tok/s pacing), 79.5°C -> Serious (fast-yield before 80°C throttle).
        std::fs::write(sys_th.join("thermal_zone0/type"), "cpu-thermal\n").unwrap();
        std::fs::write(sys_th.join("thermal_zone0/temp"), "58000\n").unwrap();
        assert_eq!(
            read_sysfs_thermal_status(&sys_th, &sys_hw),
            ThermalStatus::Nominal
        );

        std::fs::write(sys_th.join("thermal_zone0/temp"), "73000\n").unwrap();
        assert_eq!(
            read_sysfs_thermal_status(&sys_th, &sys_hw),
            ThermalStatus::Fair
        );
        let arm64_policy = IdlePolicyConfig::default_for_platform(PlatformTarget::LinuxArm64);
        let fair_snap = HostActivitySnapshot {
            user_idle_secs: 180,
            screen_interactive: false,
            active_game_detected: false,
            active_game_label: None,
            memory_pressure: false,
            free_mem_mb: Some(6_100),
            power: PowerTelemetry {
                on_ac: true,
                battery_pct: 100,
                thermal: ThermalStatus::Fair,
                battery_temp_c: None,
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
        };
        assert_eq!(
            evaluate_thermal_throttle_tok_per_sec(
                PlatformTarget::LinuxArm64,
                &arm64_policy,
                &fair_snap
            ),
            Some(10.0)
        );

        std::fs::write(sys_th.join("thermal_zone0/temp"), "79500\n").unwrap();
        assert_eq!(
            read_sysfs_thermal_status(&sys_th, &sys_hw),
            ThermalStatus::Serious
        );

        // Headless Linux `/dev/pts`:
        // 1) No active SSH PTYs -> uses uptime and `screen_interactive = false`
        std::fs::write(dev_pts.join("ptmx"), "").unwrap();
        let now = SystemTime::now();
        assert_eq!(
            compute_headless_pts_idle_secs(&dev_pts, 420, now),
            (420, false)
        );

        // 2) Active SSH PTY `/dev/pts/0` modified just now -> idle drops to ~0s!
        std::fs::write(dev_pts.join("0"), "ssh").unwrap();
        let (ssh_idle, ssh_interactive) =
            compute_headless_pts_idle_secs(&dev_pts, 420, SystemTime::now());
        assert!(ssh_idle <= 2);
        assert!(!ssh_interactive);

        // 3) Future timestamp +90s after last SSH keystroke -> `user_idle_secs >= 90` (>= 60s arm64 policy)!
        let (aged_idle, _) = compute_headless_pts_idle_secs(
            &dev_pts,
            510,
            SystemTime::now() + Duration::from_secs(90),
        );
        assert!(aged_idle >= 89);
    }

    #[test]
    fn extended_sharing_controls_dedicated_snooze_schedule_and_speed_cap() {
        let mut policy = IdlePolicyConfig::default_for_platform(PlatformTarget::Macos);
        let active_snap = HostActivitySnapshot {
            user_idle_secs: 5,
            screen_interactive: true,
            active_game_detected: false,
            active_game_label: None,
            memory_pressure: false,
            free_mem_mb: Some(16_384),
            power: PowerTelemetry {
                on_ac: true,
                battery_pct: 100,
                thermal: ThermalStatus::Nominal,
                battery_temp_c: Some(34.0),
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
        };

        // 1) Dedicated (`share_while_active`) mode stays eligible even at 5s idle and does not preempt on wake.
        assert_eq!(
            evaluate_idle_guardrails_at(&policy, &active_snap, 1_000, 14),
            Ok(false)
        );
        policy.share_while_active = true;
        assert_eq!(
            evaluate_idle_guardrails_at(&policy, &active_snap, 1_000, 14),
            Ok(true)
        );
        let prev_idle = HostActivitySnapshot {
            user_idle_secs: 120,
            screen_interactive: false,
            ..active_snap.clone()
        };
        assert_eq!(
            evaluate_active_preemption(&policy, Some(&prev_idle), &active_snap),
            None
        );

        // 2) Snooze (`paused_until_epoch_secs`) pauses until expiration, then auto-resumes.
        policy.paused_until_epoch_secs = Some(2_000);
        assert_eq!(
            evaluate_idle_guardrails_at(&policy, &active_snap, 1_500, 14),
            Err(YieldReason::ManualPause)
        );
        assert_eq!(
            evaluate_idle_guardrails_at(&policy, &active_snap, 2_000, 14),
            Ok(true)
        );
        policy.paused_until_epoch_secs = None;

        // 3) Default schedule is local work hours (Mon–Fri, 09:00..17:00) when enabled.
        assert_eq!(policy.schedule_start_hour, 9);
        assert_eq!(policy.schedule_end_hour, 17);
        assert_eq!(policy.schedule_days, vec![1, 2, 3, 4, 5]);
        assert_eq!(policy.max_battery_temp_celsius, 42.0);
        assert_eq!(policy.max_gpu_temp_celsius, 85.0);

        policy.schedule_enabled = true;
        // Wednesday 10:00 -> allowed
        assert_eq!(
            evaluate_idle_guardrails_at_day(&policy, &active_snap, 1_000, 3, 10),
            Ok(true)
        );
        // Wednesday 18:00 -> outside 9–5 -> blocked
        assert_eq!(
            evaluate_idle_guardrails_at_day(&policy, &active_snap, 1_000, 3, 18),
            Err(YieldReason::OutsideSchedule)
        );
        // Saturday 11:00 -> weekend -> blocked
        assert_eq!(
            evaluate_idle_guardrails_at_day(&policy, &active_snap, 1_000, 6, 11),
            Err(YieldReason::OutsideSchedule)
        );

        // 3a) Quiet hours / overnight schedule (22:00..07:00 daily) wraps midnight cleanly.
        policy.schedule_start_hour = 22;
        policy.schedule_end_hour = 7;
        policy.schedule_days = vec![0, 1, 2, 3, 4, 5, 6];
        assert_eq!(
            evaluate_idle_guardrails_at(&policy, &active_snap, 1_000, 23),
            Ok(true)
        );
        assert_eq!(
            evaluate_idle_guardrails_at(&policy, &active_snap, 1_000, 3),
            Ok(true)
        );
        assert_eq!(
            evaluate_idle_guardrails_at(&policy, &active_snap, 1_000, 14),
            Err(YieldReason::OutsideSchedule)
        );

        // 3b) Weekday schedule (Mon–Fri) respects day selection and overnight carryover into Saturday morning.
        policy.schedule_days = vec![1, 2, 3, 4, 5];
        // Friday 23:00 -> allowed
        assert_eq!(
            evaluate_idle_guardrails_at_day(&policy, &active_snap, 1_000, 5, 23),
            Ok(true)
        );
        // Saturday 03:00 -> carryover from Friday night -> allowed
        assert_eq!(
            evaluate_idle_guardrails_at_day(&policy, &active_snap, 1_000, 6, 3),
            Ok(true)
        );
        // Saturday 23:00 -> Saturday not selected -> blocked
        assert_eq!(
            evaluate_idle_guardrails_at_day(&policy, &active_snap, 1_000, 6, 23),
            Err(YieldReason::OutsideSchedule)
        );
        // Sunday 03:00 -> carryover from Saturday night (not selected) -> blocked
        assert_eq!(
            evaluate_idle_guardrails_at_day(&policy, &active_snap, 1_000, 0, 3),
            Err(YieldReason::OutsideSchedule)
        );
        // Monday 03:00 -> carryover from Sunday night (not selected) -> blocked
        assert_eq!(
            evaluate_idle_guardrails_at_day(&policy, &active_snap, 1_000, 1, 3),
            Err(YieldReason::OutsideSchedule)
        );
        // Empty schedule_days -> blocked
        policy.schedule_days = vec![];
        assert_eq!(
            evaluate_idle_guardrails_at_day(&policy, &active_snap, 1_000, 1, 23),
            Err(YieldReason::OutsideSchedule)
        );
        policy.schedule_days = vec![0, 1, 2, 3, 4, 5, 6];

        // 4) Voluntary speed cap combines with thermal throttle using the stricter (minimum) ceiling.
        policy.max_tok_per_sec = Some(12.0);
        assert_eq!(
            evaluate_effective_tok_per_sec_cap(PlatformTarget::Macos, &policy, &active_snap),
            Some(12.0)
        );
        let warm_snap = HostActivitySnapshot {
            power: PowerTelemetry {
                thermal: ThermalStatus::Fair,
                ..active_snap.power.clone()
            },
            ..active_snap
        };
        // Thermal throttle on macOS is 20.0 tok/s, user quiet cap is 12.0 -> picks 12.0.
        assert_eq!(
            evaluate_effective_tok_per_sec_cap(PlatformTarget::Macos, &policy, &warm_snap),
            Some(12.0)
        );
        // If user cap is 30.0 tok/s and thermal throttle is 20.0 -> picks 20.0.
        policy.max_tok_per_sec = Some(30.0);
        assert_eq!(
            evaluate_effective_tok_per_sec_cap(PlatformTarget::Macos, &policy, &warm_snap),
            Some(20.0)
        );
    }

    #[test]
    fn linux_sensor_filtering_prefers_cpu_package_and_tracks_gpu_temps() {
        let tmp = tempfile::tempdir().unwrap();
        let sys_th = tmp.path().join("sys/class/thermal");
        let sys_hw = tmp.path().join("sys/class/hwmon");

        // Noisy peripheral thermal zones that must NOT trip silicon thermal guardrails:
        std::fs::create_dir_all(sys_th.join("thermal_zone0")).unwrap();
        std::fs::write(sys_th.join("thermal_zone0/type"), "iwlwifi_1\n").unwrap();
        std::fs::write(sys_th.join("thermal_zone0/temp"), "97000\n").unwrap();

        std::fs::create_dir_all(sys_th.join("thermal_zone1")).unwrap();
        std::fs::write(sys_th.join("thermal_zone1/type"), "INT3400 Thermal\n").unwrap();
        std::fs::write(sys_th.join("thermal_zone1/temp"), "20000\n").unwrap();

        // Noisy NVMe hwmon must be ignored:
        std::fs::create_dir_all(sys_hw.join("hwmon1")).unwrap();
        std::fs::write(sys_hw.join("hwmon1/name"), "nvme\n").unwrap();
        std::fs::write(sys_hw.join("hwmon1/temp1_input"), "96000\n").unwrap();

        // Intel `coretemp`: Package id 0 at 78°C, single transient Core 2 spike at 96°C -> prefers Package id 0!
        std::fs::create_dir_all(sys_hw.join("hwmon2")).unwrap();
        std::fs::write(sys_hw.join("hwmon2/name"), "coretemp\n").unwrap();
        std::fs::write(sys_hw.join("hwmon2/temp1_label"), "Package id 0\n").unwrap();
        std::fs::write(sys_hw.join("hwmon2/temp1_input"), "78000\n").unwrap();
        std::fs::write(sys_hw.join("hwmon2/temp2_label"), "Core 2\n").unwrap();
        std::fs::write(sys_hw.join("hwmon2/temp2_input"), "96000\n").unwrap();

        // Discrete GPU hwmon (`amdgpu`) reports 62°C edge temp separately as `gpu_temp_c`
        std::fs::create_dir_all(sys_hw.join("hwmon3")).unwrap();
        std::fs::write(sys_hw.join("hwmon3/name"), "amdgpu\n").unwrap();
        std::fs::write(sys_hw.join("hwmon3/temp1_label"), "edge\n").unwrap();
        std::fs::write(sys_hw.join("hwmon3/temp1_input"), "62000\n").unwrap();

        let reading = read_sysfs_thermal_reading(&sys_th, &sys_hw);
        assert!(!reading.is_arm_soc);
        assert_eq!(reading.silicon_temp_c, Some(78.0));
        assert_eq!(reading.gpu_temp_c, Some(62.0));
        assert_eq!(reading.status, ThermalStatus::Nominal);

        // NVIDIA `nvidia-smi` multi-GPU parser picks highest valid GPU temp
        assert_eq!(parse_nvidia_smi_temps("57\n64\n"), Some(64.0));
        assert_eq!(parse_nvidia_smi_temps("N/A\n"), None);
    }

    #[tokio::test]
    async fn silicon_ceiling_debounces_transient_spikes_and_respects_custom_limit() {
        let mut policy = IdlePolicyConfig::default_for_platform(PlatformTarget::LinuxX86_64);
        assert_eq!(policy.max_silicon_temp_celsius, 95.0);
        policy.share_while_active = true;

        let make_snap = |cpu_c: f32, gpu_c: f32| HostActivitySnapshot {
            user_idle_secs: 400,
            screen_interactive: false,
            active_game_detected: false,
            active_game_label: None,
            memory_pressure: false,
            free_mem_mb: Some(12_000),
            power: PowerTelemetry {
                on_ac: true,
                battery_pct: 100,
                thermal: ThermalStatus::Nominal,
                battery_temp_c: None,
                silicon_temp_c: Some(cpu_c),
                gpu_temp_c: Some(gpu_c),
            },
        };

        // 1. Laptop cruising at 88°C CPU / 65°C GPU stays Nominal & unthrottled under 95°C ceiling!
        let base = Arc::new(StaticMonitor(make_snap(88.0, 65.0)));
        let monitor = Arc::new(OverridableIdleMonitor::new(base));
        let controller = Arc::new(MockController::new(true));
        let engine = IdlePreemptionEngine::start(
            NodeId::new("node_hot_laptop").unwrap(),
            PlatformTarget::LinuxX86_64,
            policy.clone(),
            monitor.clone(),
            controller.clone(),
            Duration::from_millis(20),
        );
        engine.set_thermal_spike_debounce_duration(Duration::from_millis(160));
        engine.set_thermal_cooldown_duration(Duration::from_millis(120));

        let cruise = engine.refresh_now().await;
        assert!(cruise.idle_eligible_now);
        assert!(!cruise.thermal_throttled);
        assert_eq!(cruise.snapshot.power.thermal, ThermalStatus::Nominal);

        let handle = engine
            .begin_computing(Uuid::new_v4(), Uuid::new_v4())
            .expect("laptop accepts work at 88°C");

        // 2. Transient Turbo Boost spike to 96°C (<100°C emergency): debounced! Must pace instead of aborting.
        monitor.set_memory_override(Some(make_snap(96.0, 68.0)));
        let spiking = engine.refresh_now().await;
        assert!(
            !handle.is_preempted(),
            "brief spike must not abort inference"
        );
        assert!(
            spiking.thermal_throttled,
            "debounced spike engages proactive pacing"
        );
        assert_eq!(spiking.throttle_target_tok_per_sec, Some(20.0));
        assert_eq!(spiking.snapshot.power.thermal, ThermalStatus::Fair);

        // 3. Fans spin up and cool CPU back to 87°C before debounce expires -> inference continues!
        monitor.set_memory_override(Some(make_snap(87.0, 66.0)));
        let settled = engine.refresh_now().await;
        assert!(!handle.is_preempted());
        assert!(!settled.thermal_throttled);

        // 4. Sustained excursion at 96°C past debounce window (160ms) -> aborts & enters cooldown!
        monitor.set_memory_override(Some(make_snap(96.0, 70.0)));
        let _ = engine.refresh_now().await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let _ = engine.refresh_now().await;

        tokio::time::timeout(
            Duration::from_millis(300),
            handle.cancellation_token().cancelled(),
        )
        .await
        .expect("sustained spike past debounce window aborts inference");

        let blocked = engine.status();
        assert!(!blocked.idle_eligible_now);
        assert_eq!(blocked.blocking_reason, Some(YieldReason::ThermalSpike));

        // 5. Waiting out cooldown at 93°C (above 95 - 3 = 92°C hysteresis) stays blocked;
        //    raising silicon ceiling to 99°C immediately clears cooldown and resumes!
        monitor.set_memory_override(Some(make_snap(93.0, 68.0)));
        tokio::time::sleep(Duration::from_millis(140)).await;
        let still_hot = engine.refresh_now().await;
        assert!(!still_hot.idle_eligible_now);

        policy.max_silicon_temp_celsius = 99.0;
        engine.update_policy(policy.clone());
        let recovered = engine.refresh_now().await;
        assert!(recovered.idle_eligible_now);
        assert_eq!(recovered.snapshot.power.thermal, ThermalStatus::Nominal);

        // 6. Emergency TjMax hit (>= 100°C) bypasses debounce and aborts immediately!
        let handle2 = engine
            .begin_computing(Uuid::new_v4(), Uuid::new_v4())
            .expect("accepts new job after raising ceiling");
        monitor.set_memory_override(Some(make_snap(100.5, 72.0)));
        engine.notify_sensor_interrupt();
        tokio::time::timeout(
            Duration::from_millis(200),
            handle2.cancellation_token().cancelled(),
        )
        .await
        .expect("emergency >=100°C cutoff bypasses debounce immediately");

        // 7. Discrete GPU ceiling (85°C default) protects GPUs independently of the 95°C CPU ceiling!
        let mut gpu_policy = IdlePolicyConfig::default_for_platform(PlatformTarget::LinuxX86_64);
        assert_eq!(gpu_policy.max_silicon_temp_celsius, 95.0);
        assert_eq!(gpu_policy.max_gpu_temp_celsius, 85.0);
        assert_eq!(gpu_policy.max_battery_temp_celsius, 42.0);
        gpu_policy.share_while_active = true;

        // CPU cool (68°C), GPU warm (81°C >= 85 - 5) -> Fair + proactive pacing!
        let gpu_warm = make_snap(68.0, 81.0);
        assert_eq!(
            effective_thermal_status(&gpu_policy, &gpu_warm),
            ThermalStatus::Fair
        );
        assert_eq!(
            evaluate_thermal_throttle_tok_per_sec(
                PlatformTarget::LinuxX86_64,
                &gpu_policy,
                &gpu_warm
            ),
            Some(20.0)
        );
        // GPU at 86°C (>= 85°C soft ceiling) -> Serious & debounceable; hysteresis requires <= 82°C.
        let gpu_hot = make_snap(68.0, 86.0);
        assert_eq!(
            effective_thermal_status(&gpu_policy, &gpu_hot),
            ThermalStatus::Serious
        );
        assert!(is_debounceable_silicon_spike(&gpu_policy, &gpu_hot));
        assert!(!is_within_thermal_cooldown_hysteresis(
            &gpu_policy,
            &make_snap(68.0, 83.0)
        ));
        assert!(is_within_thermal_cooldown_hysteresis(
            &gpu_policy,
            &make_snap(68.0, 81.5)
        ));
        // GPU at 90.5°C (>= 90°C emergency cutoff) -> Critical & NOT debounceable.
        let gpu_crit = make_snap(68.0, 90.5);
        assert_eq!(
            effective_thermal_status(&gpu_policy, &gpu_crit),
            ThermalStatus::Critical
        );
        assert!(!is_debounceable_silicon_spike(&gpu_policy, &gpu_crit));

        engine.shutdown();
    }

    #[tokio::test]
    async fn idle_engine_defers_warm_eviction_while_local_inference_is_active() {
        struct LocalActiveController {
            warm: AtomicBool,
            local_active: AtomicBool,
            unload_calls: AtomicU32,
        }

        impl ModelLifecycleController for LocalActiveController {
            fn has_warm_model(&self) -> bool {
                self.warm.load(Ordering::SeqCst)
            }
            fn can_warm_model(&self) -> bool {
                true
            }
            fn has_active_local_inference(&self) -> bool {
                self.local_active.load(Ordering::SeqCst)
            }
            fn warm_default_model(&self) -> BoxFuture<'_, Result<Option<String>>> {
                Box::pin(async move {
                    self.warm.store(true, Ordering::SeqCst);
                    Ok(Some("qwen4-35b".to_string()))
                })
            }
            fn abort_and_evict(&self, unload_weights: bool) -> BoxFuture<'_, Result<u32>> {
                Box::pin(async move {
                    if unload_weights {
                        self.unload_calls.fetch_add(1, Ordering::SeqCst);
                        self.warm.store(false, Ordering::SeqCst);
                    }
                    Ok(5)
                })
            }
        }

        let mut policy = IdlePolicyConfig::default_for_platform(PlatformTarget::Macos);
        policy.share_enabled = true;
        policy.keep_model_warm = KeepModelWarmMode::Powered;
        policy.share_while_active = true;

        let base = Arc::new(StaticMonitor(HostActivitySnapshot {
            user_idle_secs: 0,
            screen_interactive: true,
            active_game_detected: false,
            active_game_label: None,
            memory_pressure: false,
            free_mem_mb: Some(12_000),
            power: PowerTelemetry {
                on_ac: true,
                battery_pct: 100,
                thermal: ThermalStatus::Nominal,
                battery_temp_c: Some(34.0),
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
        }));
        let monitor = Arc::new(OverridableIdleMonitor::new(base));
        let controller = Arc::new(LocalActiveController {
            warm: AtomicBool::new(true),
            local_active: AtomicBool::new(true),
            unload_calls: AtomicU32::new(0),
        });

        let engine = IdlePreemptionEngine::start(
            NodeId::new("node_macos_local_active").unwrap(),
            PlatformTarget::Macos,
            policy,
            monitor.clone(),
            controller.clone(),
            Duration::from_millis(25),
        );

        let st_initial = engine.refresh_now().await;
        assert_eq!(st_initial.state, NodeLifecycleState::ModelWarm);

        // Transient MemoryPressure while local Orchestrate is active: must transition to ActiveUser
        // (blocking new remote leases) WITHOUT unloading llama-server!
        monitor.set_memory_override(Some(HostActivitySnapshot {
            user_idle_secs: 0,
            screen_interactive: true,
            active_game_detected: false,
            active_game_label: None,
            memory_pressure: true,
            free_mem_mb: Some(1_024),
            power: PowerTelemetry {
                on_ac: true,
                battery_pct: 100,
                thermal: ThermalStatus::Nominal,
                battery_temp_c: Some(34.0),
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
        }));
        let st_pressure = engine.refresh_now().await;
        assert_eq!(st_pressure.state, NodeLifecycleState::ActiveUser);
        assert_eq!(controller.unload_calls.load(Ordering::SeqCst), 0);
        assert!(controller.has_warm_model());

        // Once local inference finishes and node returns to ModelWarm, MemoryPressure DOES evict!
        monitor.set_memory_override(None);
        controller.local_active.store(false, Ordering::SeqCst);
        let st_recovered = engine.refresh_now().await;
        assert_eq!(st_recovered.state, NodeLifecycleState::ModelWarm);

        monitor.set_memory_override(Some(HostActivitySnapshot {
            user_idle_secs: 0,
            screen_interactive: true,
            active_game_detected: false,
            active_game_label: None,
            memory_pressure: true,
            free_mem_mb: Some(1_024),
            power: PowerTelemetry {
                on_ac: true,
                battery_pct: 100,
                thermal: ThermalStatus::Nominal,
                battery_temp_c: Some(34.0),
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
        }));
        let st_evicted = engine.refresh_now().await;
        assert_eq!(st_evicted.state, NodeLifecycleState::ActiveUser);
        assert_eq!(controller.unload_calls.load(Ordering::SeqCst), 1);
        assert!(!controller.has_warm_model());

        engine.shutdown();
    }

    #[tokio::test]
    async fn idle_engine_notifies_mid_turn_thermal_throttle_while_computing() {
        use std::sync::Mutex;

        struct ThrottleTrackingController {
            warm: AtomicBool,
            throttle_updates: Mutex<Vec<Option<f32>>>,
        }

        impl ModelLifecycleController for ThrottleTrackingController {
            fn has_warm_model(&self) -> bool {
                self.warm.load(Ordering::SeqCst)
            }
            fn can_warm_model(&self) -> bool {
                true
            }
            fn warm_default_model(&self) -> BoxFuture<'_, symphony_core::Result<Option<String>>> {
                self.warm.store(true, Ordering::SeqCst);
                Box::pin(async { Ok(Some("gemma-4-e4b".into())) })
            }
            fn abort_and_evict(&self, unload: bool) -> BoxFuture<'_, symphony_core::Result<u32>> {
                if unload {
                    self.warm.store(false, Ordering::SeqCst);
                }
                Box::pin(async { Ok(12) })
            }
            fn on_throttle_target_changed(&self, target_tps: Option<f32>) {
                self.throttle_updates.lock().unwrap().push(target_tps);
            }
        }

        let make_android_snap = |temp_c: f32, thermal: ThermalStatus| HostActivitySnapshot {
            user_idle_secs: 600,
            screen_interactive: false,
            active_game_detected: false,
            active_game_label: None,
            memory_pressure: false,
            free_mem_mb: Some(4_096),
            power: PowerTelemetry {
                on_ac: true,
                battery_pct: 90,
                thermal,
                battery_temp_c: Some(temp_c),
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
        };

        let policy = IdlePolicyConfig::default_for_platform(PlatformTarget::Android);
        let base = Arc::new(StaticMonitor(make_android_snap(
            33.7,
            ThermalStatus::Nominal,
        )));
        let monitor = Arc::new(OverridableIdleMonitor::new(base));
        let controller = Arc::new(ThrottleTrackingController {
            warm: AtomicBool::new(true),
            throttle_updates: Mutex::new(Vec::new()),
        });

        let engine = IdlePreemptionEngine::start(
            NodeId::new("node_android_throttle_live").unwrap(),
            PlatformTarget::Android,
            policy,
            monitor.clone(),
            controller.clone(),
            Duration::from_millis(25),
        );

        let st0 = engine.refresh_now().await;
        assert_eq!(st0.state, NodeLifecycleState::ModelWarm);
        assert_eq!(st0.throttle_target_tok_per_sec, None);

        // Start computing while cool (Nominal 33.7C).
        let handle = engine
            .begin_computing(uuid::Uuid::new_v4(), uuid::Uuid::new_v4())
            .expect("begin computing");
        assert!(!handle.is_preempted());

        // Phone warms into the 37.5C..40.0C approach band mid-turn -> must notify 8.0 tok/s without preempting!
        monitor.set_memory_override(Some(make_android_snap(38.4, ThermalStatus::Fair)));
        let st_warm = engine.refresh_now().await;
        assert_eq!(st_warm.state, NodeLifecycleState::Computing);
        assert!(!handle.is_preempted());
        assert_eq!(st_warm.throttle_target_tok_per_sec, Some(8.0));

        // Phone cools back down to 34.5C mid-turn -> must notify None (unthrottled).
        monitor.set_memory_override(Some(make_android_snap(34.5, ThermalStatus::Nominal)));
        let st_cool = engine.refresh_now().await;
        assert_eq!(st_cool.state, NodeLifecycleState::Computing);
        assert_eq!(st_cool.throttle_target_tok_per_sec, None);

        let updates = controller.throttle_updates.lock().unwrap().clone();
        assert!(
            updates.contains(&Some(8.0)),
            "expected mid-turn throttle callback Some(8.0), got: {updates:?}"
        );
        assert_eq!(
            updates.last(),
            Some(&None),
            "expected throttle callback to clear back to None when cooled, got: {updates:?}"
        );

        engine.finish_computing(handle.lease_id).await;
        engine.shutdown();
    }

    #[tokio::test]
    async fn keep_model_warm_skips_background_warmup_while_local_inference_active() {
        struct WarmTrackingController {
            warm: AtomicBool,
            local_active: AtomicBool,
            warm_calls: AtomicU32,
        }

        impl ModelLifecycleController for WarmTrackingController {
            fn has_warm_model(&self) -> bool {
                self.warm.load(Ordering::SeqCst)
            }
            fn can_warm_model(&self) -> bool {
                true
            }
            fn has_active_local_inference(&self) -> bool {
                self.local_active.load(Ordering::SeqCst)
            }
            fn warm_default_model(&self) -> BoxFuture<'_, Result<Option<String>>> {
                Box::pin(async move {
                    self.warm_calls.fetch_add(1, Ordering::SeqCst);
                    self.warm.store(true, Ordering::SeqCst);
                    Ok(Some("preferred-q4".to_string()))
                })
            }
            fn abort_and_evict(&self, unload_weights: bool) -> BoxFuture<'_, Result<u32>> {
                Box::pin(async move {
                    if unload_weights {
                        self.warm.store(false, Ordering::SeqCst);
                    }
                    Ok(1)
                })
            }
        }

        let mut policy = IdlePolicyConfig::default_for_platform(PlatformTarget::Macos);
        policy.share_enabled = true;
        policy.keep_model_warm = KeepModelWarmMode::Powered;
        policy.share_while_active = true;

        let base = Arc::new(StaticMonitor(HostActivitySnapshot {
            user_idle_secs: 0,
            screen_interactive: true,
            active_game_detected: false,
            active_game_label: None,
            memory_pressure: false,
            free_mem_mb: Some(12_000),
            power: PowerTelemetry {
                on_ac: true,
                battery_pct: 100,
                thermal: ThermalStatus::Nominal,
                battery_temp_c: Some(34.0),
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
        }));
        let monitor = Arc::new(OverridableIdleMonitor::new(base));
        let controller = Arc::new(WarmTrackingController {
            warm: AtomicBool::new(false),
            local_active: AtomicBool::new(true),
            warm_calls: AtomicU32::new(0),
        });

        let engine = IdlePreemptionEngine::start(
            NodeId::new("node_macos_warm_guard").unwrap(),
            PlatformTarget::Macos,
            policy,
            monitor,
            controller.clone(),
            Duration::from_millis(25),
        );

        // First tick transitions ActiveUser -> IdleEligible; second tick evaluates IdleEligible.
        // Neither may trigger background warm-up while local inference / model boot is active.
        let st1 = engine.refresh_now().await;
        assert_eq!(st1.state, NodeLifecycleState::IdleEligible);
        let st2 = engine.refresh_now().await;
        assert_eq!(st2.state, NodeLifecycleState::IdleEligible);
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(
            controller.warm_calls.load(Ordering::SeqCst),
            0,
            "keep_model_warm must not warm default model while local inference/boot is active"
        );

        // Once local inference finishes and no model is warm, background warm-up proceeds.
        controller.local_active.store(false, Ordering::SeqCst);
        let _ = engine.refresh_now().await;
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(controller.warm_calls.load(Ordering::SeqCst), 1);
        assert_eq!(engine.status().state, NodeLifecycleState::ModelWarm);

        engine.shutdown();
    }

    #[tokio::test]
    async fn keep_model_warm_modes_on_powered_and_off() {
        use symphony_core::domain::KeepModelWarmMode;

        struct SimpleWarmController {
            warm: AtomicBool,
            warm_calls: AtomicU32,
            evict_calls: AtomicU32,
        }

        impl ModelLifecycleController for SimpleWarmController {
            fn has_warm_model(&self) -> bool {
                self.warm.load(Ordering::SeqCst)
            }
            fn can_warm_model(&self) -> bool {
                true
            }
            fn warm_default_model(&self) -> BoxFuture<'_, Result<Option<String>>> {
                Box::pin(async move {
                    self.warm_calls.fetch_add(1, Ordering::SeqCst);
                    self.warm.store(true, Ordering::SeqCst);
                    Ok(Some("default-q4".to_string()))
                })
            }
            fn abort_and_evict(&self, unload_weights: bool) -> BoxFuture<'_, Result<u32>> {
                Box::pin(async move {
                    if unload_weights {
                        self.warm.store(false, Ordering::SeqCst);
                        self.evict_calls.fetch_add(1, Ordering::SeqCst);
                    }
                    Ok(1)
                })
            }
        }

        let mut policy = IdlePolicyConfig::default_for_platform(PlatformTarget::Macos);
        policy.share_enabled = true;
        policy.require_ac_power = false;
        policy.min_battery_pct_when_unplugged = 50;
        policy.idle_delay_secs = 60;
        policy.keep_model_warm = KeepModelWarmMode::Powered;

        let battery_snap = HostActivitySnapshot {
            user_idle_secs: 120,
            screen_interactive: false,
            active_game_detected: false,
            active_game_label: None,
            memory_pressure: false,
            free_mem_mb: Some(12_000),
            power: PowerTelemetry {
                on_ac: false,
                battery_pct: 90,
                thermal: ThermalStatus::Nominal,
                battery_temp_c: Some(33.0),
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
        };
        let mut ac_snap = battery_snap.clone();
        ac_snap.power.on_ac = true;

        let base = Arc::new(StaticMonitor(battery_snap.clone()));
        let monitor = Arc::new(OverridableIdleMonitor::new(base));
        let controller = Arc::new(SimpleWarmController {
            warm: AtomicBool::new(false),
            warm_calls: AtomicU32::new(0),
            evict_calls: AtomicU32::new(0),
        });

        let engine = IdlePreemptionEngine::start(
            NodeId::new("node_macos_warm_modes").unwrap(),
            PlatformTarget::Macos,
            policy.clone(),
            monitor.clone(),
            controller.clone(),
            Duration::from_millis(25),
        );

        // 1. Powered + battery: eligible to share, but must NOT pre-warm.
        let st = engine.refresh_now().await;
        assert_eq!(st.state, NodeLifecycleState::IdleEligible);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(controller.warm_calls.load(Ordering::SeqCst), 0);

        // 2. Switch to On on battery: follows sharing eligibility and pre-warms.
        policy.keep_model_warm = KeepModelWarmMode::On;
        engine.update_policy(policy.clone());
        let _ = engine.refresh_now().await;
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(controller.warm_calls.load(Ordering::SeqCst), 1);
        assert_eq!(engine.status().state, NodeLifecycleState::ModelWarm);

        // 3. Switch back to Powered while still on battery: evicts warm weights -> IdleEligible.
        policy.keep_model_warm = KeepModelWarmMode::Powered;
        engine.update_policy(policy.clone());
        let st = engine.refresh_now().await;
        assert_eq!(st.state, NodeLifecycleState::IdleEligible);
        assert!(!controller.has_warm_model());
        assert_eq!(controller.evict_calls.load(Ordering::SeqCst), 1);

        // 4. Plug in while Powered: warms up.
        monitor.set_memory_override(Some(ac_snap));
        let _ = engine.refresh_now().await;
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(controller.warm_calls.load(Ordering::SeqCst), 2);
        assert_eq!(engine.status().state, NodeLifecycleState::ModelWarm);

        // 5. Switch to Off while on AC: evicts warm weights and does not re-warm.
        policy.keep_model_warm = KeepModelWarmMode::Off;
        engine.update_policy(policy);
        let st = engine.refresh_now().await;
        assert_eq!(st.state, NodeLifecycleState::IdleEligible);
        assert!(!controller.has_warm_model());
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(controller.warm_calls.load(Ordering::SeqCst), 2);

        engine.shutdown();
    }
}
