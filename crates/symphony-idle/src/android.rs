//! Android 12+ (`arm64-v8a`) Foreground Service telemetry bridge, `BatteryManager` /
//! `PowerManager` / `ThermalStatus` mapper, and strict `WakeLock` / `WifiLock` guard (`PLAN.md` §2, §5, §10).

use std::path::Path;
use std::sync::{OnceLock, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use symphony_core::domain::{IdlePolicyConfig, PowerTelemetry, ThermalStatus};
use symphony_core::Result;
use tokio::sync::broadcast;

use crate::linux::{read_proc_memory_status, read_sysfs_power_supply};
use crate::{HostActivitySnapshot, PlatformIdleMonitor};

/// Android `PowerManager.THERMAL_STATUS_*` integer constants (`API 29+`).
pub const ANDROID_THERMAL_STATUS_NONE: i32 = 0;
pub const ANDROID_THERMAL_STATUS_LIGHT: i32 = 1;
pub const ANDROID_THERMAL_STATUS_MODERATE: i32 = 2;
pub const ANDROID_THERMAL_STATUS_SEVERE: i32 = 3;
pub const ANDROID_THERMAL_STATUS_CRITICAL: i32 = 4;
pub const ANDROID_THERMAL_STATUS_EMERGENCY: i32 = 5;
pub const ANDROID_THERMAL_STATUS_SHUTDOWN: i32 = 6;

/// Live state pushed by the Kotlin `SymphonyMeshForegroundService` via JNI (`PLAN.md` Phase 5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AndroidForegroundServiceState {
    pub bridge_connected: bool,
    pub service_running: bool,
    pub notification_visible: bool,
    pub wake_lock_held: bool,
    pub wifi_lock_held: bool,
    pub multicast_lock_held: bool,
    pub ignoring_battery_optimizations: bool,
    pub notifications_permission_granted: bool,
    pub screen_interactive: bool,
    pub screen_off_since_epoch_ms: Option<u64>,
    pub on_ac_charging: bool,
    pub battery_pct: u8,
    pub battery_temp_c: f32,
    pub os_thermal_status: i32,
    pub free_mem_mb: u64,
    pub memory_pressure: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jni_llama_backend: Option<String>,
    pub updated_at_epoch_ms: u64,
}

impl Default for AndroidForegroundServiceState {
    fn default() -> Self {
        Self {
            bridge_connected: false,
            service_running: false,
            notification_visible: false,
            wake_lock_held: false,
            wifi_lock_held: false,
            multicast_lock_held: false,
            ignoring_battery_optimizations: false,
            notifications_permission_granted: false,
            screen_interactive: true,
            screen_off_since_epoch_ms: None,
            on_ac_charging: false,
            battery_pct: 85,
            battery_temp_c: 31.0,
            os_thermal_status: ANDROID_THERMAL_STATUS_NONE,
            free_mem_mb: 3_072,
            memory_pressure: false,
            jni_llama_backend: None,
            updated_at_epoch_ms: current_epoch_ms(),
        }
    }
}

struct BridgeGlobals {
    state: RwLock<AndroidForegroundServiceState>,
    interrupt_tx: broadcast::Sender<()>,
}

static ANDROID_BRIDGE: OnceLock<BridgeGlobals> = OnceLock::new();

fn bridge_globals() -> &'static BridgeGlobals {
    ANDROID_BRIDGE.get_or_init(|| {
        let (interrupt_tx, _) = broadcast::channel(64);
        BridgeGlobals {
            state: RwLock::new(AndroidForegroundServiceState::default()),
            interrupt_tx,
        }
    })
}

/// Maps `android.os.PowerManager.THERMAL_STATUS_*` codes into Symphony's canonical `ThermalStatus`.
pub fn map_android_thermal_status(code: i32) -> ThermalStatus {
    match code {
        c if c <= ANDROID_THERMAL_STATUS_LIGHT => ThermalStatus::Nominal,
        ANDROID_THERMAL_STATUS_MODERATE => ThermalStatus::Fair,
        ANDROID_THERMAL_STATUS_SEVERE => ThermalStatus::Serious,
        _ => ThermalStatus::Critical,
    }
}

/// Evaluates whether the Kotlin Foreground Service is permitted to hold `PARTIAL_WAKE_LOCK`,
/// `WIFI_MODE_FULL_LOW_LATENCY`, and `MulticastLock` (`PLAN.md` Phase 5 item 2:
/// *"only when charging + screen off"* when Screen Guard is enabled, and within thermal/memory safety limits).
pub fn should_hold_android_idle_locks(
    share_enabled: bool,
    state: &AndroidForegroundServiceState,
    max_battery_temp_c: f32,
) -> bool {
    should_hold_android_idle_locks_with_guard(share_enabled, state, max_battery_temp_c, true)
}

/// Variant of [`should_hold_android_idle_locks`] that maps `screen_guard` onto `Idle` vs `On`
/// (`share_while_active = !screen_guard`).
pub fn should_hold_android_idle_locks_with_guard(
    share_enabled: bool,
    state: &AndroidForegroundServiceState,
    max_battery_temp_c: f32,
    screen_guard: bool,
) -> bool {
    let mut policy =
        IdlePolicyConfig::default_for_platform(symphony_core::domain::PlatformTarget::Android);
    policy.share_enabled = share_enabled;
    policy.max_battery_temp_celsius = max_battery_temp_c;
    policy.screen_guard = screen_guard;
    policy.share_while_active = !screen_guard;
    should_hold_android_idle_locks_for_policy(&policy, state)
}

/// Evaluates whether the Android Foreground Service is permitted to hold idle locks and keep
/// local weights loaded under the full `IdlePolicyConfig` (respecting `require_ac_power`,
/// `min_battery_pct_when_unplugged`, `share_while_active` — where `Idle` enforces screen-off
/// and `On` allows screen-on — thermal, and memory).
pub fn should_hold_android_idle_locks_for_policy(
    policy: &IdlePolicyConfig,
    state: &AndroidForegroundServiceState,
) -> bool {
    if !policy.share_enabled || state.memory_pressure {
        return false;
    }
    if !state.on_ac_charging
        && (policy.require_ac_power || state.battery_pct < policy.min_battery_pct_when_unplugged)
    {
        return false;
    }
    if !policy.share_while_active && state.screen_interactive {
        return false;
    }
    if state.battery_temp_c > policy.max_battery_temp_celsius {
        return false;
    }
    !matches!(
        map_android_thermal_status(state.os_thermal_status),
        ThermalStatus::Serious | ThermalStatus::Critical
    )
}

/// Converts a pushed `AndroidForegroundServiceState` into a `HostActivitySnapshot` at `now_epoch_ms`.
pub fn snapshot_from_android_bridge(
    state: &AndroidForegroundServiceState,
    now_epoch_ms: u64,
) -> HostActivitySnapshot {
    let user_idle_secs = if state.screen_interactive {
        0
    } else if let Some(since_ms) = state.screen_off_since_epoch_ms {
        now_epoch_ms.saturating_sub(since_ms) / 1000
    } else {
        0
    };

    HostActivitySnapshot {
        user_idle_secs,
        screen_interactive: state.screen_interactive,
        active_game_detected: false,
        active_game_label: None,
        memory_pressure: state.memory_pressure,
        free_mem_mb: Some(state.free_mem_mb),
        power: PowerTelemetry {
            on_ac: state.on_ac_charging,
            battery_pct: state.battery_pct.min(100),
            thermal: map_android_thermal_status(state.os_thermal_status),
            battery_temp_c: Some(state.battery_temp_c),
            silicon_temp_c: None,
            gpu_temp_c: None,
        },
    }
}

/// Atomically updates the Android Foreground Service telemetry snapshot and immediately wakes
/// `IdlePreemptionEngine` (`<10ms` interrupt reaction on `ACTION_SCREEN_ON`, unplug, or thermal spike).
pub fn push_android_bridge_state(mut next: AndroidForegroundServiceState) {
    let now_ms = current_epoch_ms();
    next.bridge_connected = true;
    next.updated_at_epoch_ms = now_ms;

    let globals = bridge_globals();
    if let Ok(mut guard) = globals.state.write() {
        // Preserve monotonic `screen_off_since_epoch_ms` across battery/thermal broadcasts while screen stays off.
        if next.screen_interactive {
            next.screen_off_since_epoch_ms = None;
        } else if next.screen_off_since_epoch_ms.is_none() {
            next.screen_off_since_epoch_ms = guard.screen_off_since_epoch_ms.or(Some(now_ms));
        }
        *guard = next;
    }
    let _ = globals.interrupt_tx.send(());
}

/// Mutates fields of the current `AndroidForegroundServiceState` in place and fires a sensor interrupt.
pub fn update_android_bridge_state<F>(mutator: F) -> AndroidForegroundServiceState
where
    F: FnOnce(&mut AndroidForegroundServiceState),
{
    let now_ms = current_epoch_ms();
    let globals = bridge_globals();
    let snapshot = if let Ok(mut guard) = globals.state.write() {
        let was_interactive = guard.screen_interactive;
        mutator(&mut guard);
        guard.bridge_connected = true;
        guard.updated_at_epoch_ms = now_ms;
        if guard.screen_interactive {
            guard.screen_off_since_epoch_ms = None;
        } else if was_interactive && guard.screen_off_since_epoch_ms.is_none() {
            guard.screen_off_since_epoch_ms = Some(now_ms);
        } else if guard.screen_off_since_epoch_ms.is_none() {
            guard.screen_off_since_epoch_ms = Some(now_ms);
        }
        guard.clone()
    } else {
        AndroidForegroundServiceState::default()
    };
    let _ = globals.interrupt_tx.send(());
    snapshot
}

/// Returns the most recent `AndroidForegroundServiceState`.
pub fn get_android_bridge_state() -> AndroidForegroundServiceState {
    bridge_globals()
        .state
        .read()
        .map(|g| g.clone())
        .unwrap_or_default()
}

/// Subscribes to instant Android OS broadcast/thermal interrupts (`ACTION_SCREEN_ON`, unplug, thermal).
pub fn subscribe_android_sensor_interrupts() -> broadcast::Receiver<()> {
    bridge_globals().interrupt_tx.subscribe()
}

/// Platform activity monitor for Android 12+ (`arm64-v8a`).
#[derive(Debug, Default)]
pub struct AndroidIdleMonitor;

impl AndroidIdleMonitor {
    pub fn new() -> Self {
        Self
    }
}

impl PlatformIdleMonitor for AndroidIdleMonitor {
    fn sample(&self) -> Result<HostActivitySnapshot> {
        let state = get_android_bridge_state();
        if state.bridge_connected {
            return Ok(snapshot_from_android_bridge(&state, current_epoch_ms()));
        }

        // Pre-JNI fallback using Android `/proc/meminfo` + `/sys/class/power_supply` if accessible.
        let (free_mem_mb, memory_pressure) = read_proc_memory_status(Path::new("/proc"));
        let (on_ac, battery_pct, battery_temp_c) = read_sysfs_power_supply(Path::new(
            "/sys/class/power_supply",
        ))
        .unwrap_or((false, 80, Some(32.0)));

        Ok(HostActivitySnapshot {
            user_idle_secs: 0,
            screen_interactive: true,
            active_game_detected: false,
            active_game_label: None,
            memory_pressure,
            free_mem_mb,
            power: PowerTelemetry {
                on_ac,
                battery_pct,
                thermal: ThermalStatus::Nominal,
                battery_temp_c,
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
        })
    }
}

pub fn current_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
