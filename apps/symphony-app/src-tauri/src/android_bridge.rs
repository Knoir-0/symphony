//! Rust <-> Kotlin JNI bridge for Android 12+ (`arm64-v8a`) Foreground Service,
//! `BatteryManager`/`PowerManager` telemetry interrupts, `WakeLock`/`WifiLock` coordination,
//! and hardware-backed `AndroidKeyStore` AES-256-GCM secret storage (`PLAN.md` §4.2, §5, Phase 5).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

use base64::Engine;
use jni::objects::{GlobalRef, JClass, JObject, JString, JValue};
use jni::sys::{jboolean, jint, jlong};
use jni::{JNIEnv, JavaVM};
use serde::{Deserialize, Serialize};
use symphony_core::config::set_platform_data_root;
use symphony_core::crypto::{register_platform_secret_store, SecretStore};
use symphony_core::domain::{
    AndroidAcceleratorPreference, IdlePolicyConfig, InferenceBackend, InstalledModel,
    NodeLifecycleState, ThinkingLevel, YieldReason,
};
use symphony_core::{Result, SymphonyError};
use symphony_exec::{register_saf_workspace_provider, SafWorkspaceProvider};
#[cfg(target_os = "android")]
use symphony_idle::IdleTransitionEvent;
use symphony_idle::{
    get_android_bridge_state, push_android_bridge_state, update_android_bridge_state,
    AndroidForegroundServiceState,
};
use symphony_inference::{
    register_embedded_driver, ChatCompletionOutput, ChatMessageInput, DownloadState,
    EmbeddedLlamaDriver, LocalInferenceRuntime,
};
use symphony_mesh::MeshManager;
use tokio_util::sync::CancellationToken;

struct JvmBridgeHandles {
    vm: JavaVM,
    bridge_class: GlobalRef,
    litert_class: Option<GlobalRef>,
    keystore_obj: GlobalRef,
}

#[derive(Debug, Default, Clone)]
struct AndroidNotificationRuntimeCache {
    online_peers_count: usize,
    loaded_model_name: Option<String>,
}

#[derive(Debug, Serialize)]
struct AndroidNotificationSyncPayload {
    share_enabled: bool,
    share_while_active: bool,
    screen_guard: bool,
    require_ac_power: bool,
    min_battery_pct_when_unplugged: u8,
    max_battery_temp_celsius: f32,
    schedule_enabled: bool,
    schedule_start_hour: u8,
    schedule_end_hour: u8,
    schedule_days: Vec<u8>,
    lifecycle_state: NodeLifecycleState,
    is_serving_peer: bool,
    is_active_local: bool,
    thermal_throttled: bool,
    throttle_target_tok_per_sec: Option<f32>,
    thermal_cooldown_remaining_secs: u64,
    online_peers_count: usize,
    loaded_model_name: Option<String>,
    status_line: Option<String>,
}

static JVM_HANDLES: OnceLock<JvmBridgeHandles> = OnceLock::new();
static EMBEDDED_RUNTIME_HOOK: OnceLock<RwLock<Option<LocalInferenceRuntime>>> = OnceLock::new();
static EMBEDDED_MESH_HOOK: OnceLock<RwLock<Option<MeshManager>>> = OnceLock::new();
static NOTIFICATION_CACHE: OnceLock<RwLock<AndroidNotificationRuntimeCache>> = OnceLock::new();
static KOTLIN_POLICY_SYNCED: AtomicBool = AtomicBool::new(false);
static APP_IN_FOREGROUND: AtomicBool = AtomicBool::new(true);

fn runtime_hook_cell() -> &'static RwLock<Option<LocalInferenceRuntime>> {
    EMBEDDED_RUNTIME_HOOK.get_or_init(|| RwLock::new(None))
}

fn mesh_hook_cell() -> &'static RwLock<Option<MeshManager>> {
    EMBEDDED_MESH_HOOK.get_or_init(|| RwLock::new(None))
}

fn notification_cache_cell() -> &'static RwLock<AndroidNotificationRuntimeCache> {
    NOTIFICATION_CACHE.get_or_init(|| RwLock::new(AndroidNotificationRuntimeCache::default()))
}

/// Returns true when the Android Foreground Service should stay alive: either Share Compute is
/// enabled, or an on-device local inference / model download is actively running.
pub fn should_run_android_foreground_service(
    runtime: &LocalInferenceRuntime,
    policy: &IdlePolicyConfig,
) -> bool {
    if policy.share_enabled || runtime.has_active_local_inference() {
        return true;
    }
    runtime.downloader().list_downloads().iter().any(|d| {
        matches!(
            d.state,
            DownloadState::ResolvingMetadata
                | DownloadState::Downloading
                | DownloadState::VerifyingSha256
        )
    })
}

/// Reconciles Android Foreground Service state and background mesh suspension against current
/// foreground visibility, sharing policy, and active local work.
pub fn reconcile_android_power_state(runtime: &LocalInferenceRuntime) {
    let Ok(cfg) = runtime.node_config() else {
        return;
    };
    let policy = cfg.idle_policy;
    let should_run_fgs = should_run_android_foreground_service(runtime, &policy);
    let is_computing =
        policy.share_enabled && runtime.idle_status().state == NodeLifecycleState::Computing;
    let _ = sync_kotlin_foreground_service(should_run_fgs, is_computing, &policy, "");

    let in_foreground = APP_IN_FOREGROUND.load(Ordering::Acquire);
    let suspend_mesh = !in_foreground && !should_run_fgs;
    if let Ok(guard) = mesh_hook_cell().read() {
        if let Some(ref mesh) = *guard {
            mesh.set_background_suspended(suspend_mesh);
        }
    }
}

/// Registers the active `MeshManager` so Android notification actions can immediately
/// propagate sharing-mode changes to paired peers and keep online peer counts synced.
pub fn attach_embedded_mesh_hook(mesh: MeshManager) {
    if let Ok(mut guard) = mesh_hook_cell().write() {
        *guard = Some(mesh.clone());
    }
    #[cfg(target_os = "android")]
    {
        if let Ok(rt_guard) = runtime_hook_cell().read() {
            if let Some(ref rt) = *rt_guard {
                if let Ok(cfg) = rt.node_config() {
                    let should_run_fgs =
                        should_run_android_foreground_service(rt, &cfg.idle_policy);
                    let in_foreground = APP_IN_FOREGROUND.load(Ordering::Acquire);
                    mesh.set_background_suspended(!in_foreground && !should_run_fgs);
                }
            }
        }
    }
}

/// Updates cached peer/model metadata surfaced in the Android foreground notification.
pub fn update_android_notification_runtime_cache(
    online_peers_count: usize,
    loaded_model_name: Option<String>,
) {
    if let Ok(mut guard) = notification_cache_cell().write() {
        guard.online_peers_count = online_peers_count;
        guard.loaded_model_name = loaded_model_name.filter(|s| !s.trim().is_empty());
    }
}

fn build_notification_sync_json(
    is_computing_override: Option<bool>,
    policy: &IdlePolicyConfig,
    status_line: &str,
) -> String {
    let (
        lifecycle_state,
        is_serving_peer,
        is_active_local,
        thermal_throttled,
        throttle_target_tok_per_sec,
        thermal_cooldown_remaining_secs,
    ) = if let Ok(guard) = runtime_hook_cell().read() {
        if let Some(ref rt) = *guard {
            let idle = rt.idle_status();
            let serving = is_computing_override
                .unwrap_or(policy.share_enabled && idle.state == NodeLifecycleState::Computing);
            (
                idle.state,
                serving,
                rt.has_active_local_inference(),
                idle.thermal_throttled,
                idle.throttle_target_tok_per_sec,
                idle.thermal_cooldown_remaining_secs,
            )
        } else {
            let serving = is_computing_override.unwrap_or(false) && policy.share_enabled;
            (
                if serving {
                    NodeLifecycleState::Computing
                } else {
                    NodeLifecycleState::ActiveUser
                },
                serving,
                false,
                false,
                None,
                0,
            )
        }
    } else {
        let serving = is_computing_override.unwrap_or(false) && policy.share_enabled;
        (
            if serving {
                NodeLifecycleState::Computing
            } else {
                NodeLifecycleState::ActiveUser
            },
            serving,
            false,
            false,
            None,
            0,
        )
    };

    let cache = notification_cache_cell()
        .read()
        .map(|g| g.clone())
        .unwrap_or_default();

    let payload = AndroidNotificationSyncPayload {
        share_enabled: policy.share_enabled,
        share_while_active: policy.share_while_active,
        screen_guard: policy.screen_guard,
        require_ac_power: policy.require_ac_power,
        min_battery_pct_when_unplugged: policy.min_battery_pct_when_unplugged,
        max_battery_temp_celsius: policy.max_battery_temp_celsius,
        schedule_enabled: policy.schedule_enabled,
        schedule_start_hour: policy.schedule_start_hour,
        schedule_end_hour: policy.schedule_end_hour,
        schedule_days: policy.schedule_days.clone(),
        lifecycle_state,
        is_serving_peer,
        is_active_local,
        thermal_throttled,
        throttle_target_tok_per_sec,
        thermal_cooldown_remaining_secs,
        online_peers_count: cache.online_peers_count,
        loaded_model_name: cache.loaded_model_name,
        status_line: (!status_line.trim().is_empty()).then(|| status_line.to_string()),
    };

    serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string())
}

/// Registers the active `LocalInferenceRuntime` so notification action buttons (`Idle` / `Always On` /
/// `Turn Off` / `Stop Task`) and emergency `ACTION_SCREEN_ON` / `onTrimMemory` broadcasts can preempt
/// immediately. On Android, also observes `IdleEngine` lifecycle transitions and periodic runtime
/// telemetry so the foreground notification stays synchronized in real time.
pub fn attach_embedded_runtime_hook(runtime: LocalInferenceRuntime) {
    if let Ok(mut guard) = runtime_hook_cell().write() {
        *guard = Some(runtime.clone());
    }
    #[cfg(target_os = "android")]
    {
        reconcile_android_power_state(&runtime);
        let rt_for_listener = runtime;
        tauri::async_runtime::spawn(async move {
            let mut rx = rt_for_listener.ensure_idle_engine().subscribe();
            // Coarse 30s refresh for peer count / loaded model in the foreground notification;
            // skipped entirely when the FGS is stopped or Share Compute is off.
            let mut ticker = tokio::time::interval(Duration::from_secs(30));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut last_pushed_json: Option<String> = None;

            loop {
                let is_computing_override = tokio::select! {
                    recv = rx.recv() => {
                        match recv {
                            Ok(IdleTransitionEvent::StateChanged { to, .. }) => {
                                Some(to == NodeLifecycleState::Computing)
                            }
                            Ok(IdleTransitionEvent::Preempted { .. }) => Some(false),
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => None,
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        }
                    }
                    _ = ticker.tick() => {
                        let fgs = get_android_bridge_state();
                        if !fgs.service_running {
                            continue;
                        }
                        if let Ok(cfg) = rt_for_listener.node_config() {
                            if !should_run_android_foreground_service(&rt_for_listener, &cfg.idle_policy) {
                                reconcile_android_power_state(&rt_for_listener);
                                last_pushed_json = None;
                                continue;
                            }
                        }
                        let mesh_opt = mesh_hook_cell().read().ok().and_then(|g| g.clone());
                        if let Some(mesh) = mesh_opt {
                            if !mesh.is_background_suspended() {
                                if let Ok(fleet) = mesh.fleet_overview().await {
                                    let online = fleet.paired_peers.iter().filter(|p| p.online).count();
                                    let sup = rt_for_listener.supervisor().status().await;
                                    let model_name = sup.loaded_model_name.or(sup.loaded_model_id);
                                    update_android_notification_runtime_cache(online, model_name);
                                }
                            }
                        }
                        None
                    }
                };

                let fgs = get_android_bridge_state();
                if !fgs.service_running {
                    continue;
                }
                if let Ok(cfg) = rt_for_listener.node_config() {
                    if !should_run_android_foreground_service(&rt_for_listener, &cfg.idle_policy) {
                        reconcile_android_power_state(&rt_for_listener);
                        last_pushed_json = None;
                        continue;
                    }
                    let state_json = build_notification_sync_json(
                        is_computing_override.map(|c| cfg.idle_policy.share_enabled && c),
                        &cfg.idle_policy,
                        "",
                    );
                    if last_pushed_json.as_deref() != Some(state_json.as_str()) {
                        let _ = push_kotlin_foreground_service_json(
                            true,
                            &state_json,
                            &cfg.idle_policy,
                        );
                        last_pushed_json = Some(state_json);
                    }
                }
            }
        });
    }
}

/// Hardware-backed `AndroidKeyStore` `SecretStore` delegating AES-256-GCM wrap/unwrap to Kotlin's
/// `dev.knoir.symphony.SymphonyKeystoreStore`.
struct AndroidKeystoreSecretStore;

impl SecretStore for AndroidKeystoreSecretStore {
    fn put_secret(&self, key: &str, value: &[u8]) -> Result<()> {
        let Some(handles) = JVM_HANDLES.get() else {
            return Err(SymphonyError::Crypto(
                "Android JVM bridge not attached".into(),
            ));
        };
        let mut env = handles
            .vm
            .attach_current_thread()
            .map_err(|e| SymphonyError::Crypto(format!("JNI attach failed: {e}")))?;

        let b64 = base64::engine::general_purpose::STANDARD.encode(value);
        let j_key = env
            .new_string(key)
            .map_err(|e| SymphonyError::Crypto(e.to_string()))?;
        let j_b64 = env
            .new_string(&b64)
            .map_err(|e| SymphonyError::Crypto(e.to_string()))?;

        let ok = env
            .call_method(
                handles.keystore_obj.as_obj(),
                "putSecretBase64",
                "(Ljava/lang/String;Ljava/lang/String;)Z",
                &[JValue::Object(&j_key), JValue::Object(&j_b64)],
            )
            .and_then(|v| v.z())
            .map_err(|e| SymphonyError::Crypto(format!("AndroidKeyStore put failed: {e}")))?;

        if !ok {
            return Err(SymphonyError::Crypto(
                "AndroidKeyStore rejected secret write".into(),
            ));
        }
        Ok(())
    }

    fn get_secret(&self, key: &str) -> Result<Option<Vec<u8>>> {
        let Some(handles) = JVM_HANDLES.get() else {
            return Ok(None);
        };
        let mut env = handles
            .vm
            .attach_current_thread()
            .map_err(|e| SymphonyError::Crypto(format!("JNI attach failed: {e}")))?;

        let j_key = env
            .new_string(key)
            .map_err(|e| SymphonyError::Crypto(e.to_string()))?;

        let ret = env
            .call_method(
                handles.keystore_obj.as_obj(),
                "getSecretBase64",
                "(Ljava/lang/String;)Ljava/lang/String;",
                &[JValue::Object(&j_key)],
            )
            .and_then(|v| v.l())
            .map_err(|e| SymphonyError::Crypto(format!("AndroidKeyStore get failed: {e}")))?;

        if ret.is_null() {
            return Ok(None);
        }
        let j_str = JString::from(ret);
        let raw_b64: String = env
            .get_string(&j_str)
            .map_err(|e| SymphonyError::Crypto(e.to_string()))?
            .into();
        if raw_b64.trim().is_empty() {
            return Ok(None);
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(raw_b64.trim())
            .map_err(|e| SymphonyError::Crypto(format!("invalid KeyStore base64: {e}")))?;
        Ok(Some(bytes))
    }

    fn delete_secret(&self, key: &str) -> Result<()> {
        let Some(handles) = JVM_HANDLES.get() else {
            return Ok(());
        };
        let mut env = handles
            .vm
            .attach_current_thread()
            .map_err(|e| SymphonyError::Crypto(format!("JNI attach failed: {e}")))?;

        let j_key = env
            .new_string(key)
            .map_err(|e| SymphonyError::Crypto(e.to_string()))?;
        let _ = env.call_method(
            handles.keystore_obj.as_obj(),
            "deleteSecret",
            "(Ljava/lang/String;)Z",
            &[JValue::Object(&j_key)],
        );
        Ok(())
    }
}

fn push_kotlin_foreground_service_json(
    service_enabled: bool,
    state_json: &str,
    policy: &IdlePolicyConfig,
) -> AndroidForegroundServiceState {
    if let Some(handles) = JVM_HANDLES.get() {
        if let Ok(mut env) = handles.vm.attach_current_thread() {
            if let Ok(j_json) = env.new_string(state_json) {
                let cls: &JClass<'_> = handles.bridge_class.as_obj().into();
                if env
                    .call_static_method(
                        cls,
                        "onRustSyncServiceStateJson",
                        "(ZLjava/lang/String;)V",
                        &[
                            JValue::Bool(jboolean::from(service_enabled)),
                            JValue::Object(&j_json),
                        ],
                    )
                    .is_ok()
                {
                    KOTLIN_POLICY_SYNCED.store(true, Ordering::Release);
                }
            }
        }
        return get_android_bridge_state();
    }

    // Non-JVM fallback (used in desktop browser/Tauri previews or pre-JVM attach).
    update_android_bridge_state(|st| {
        st.service_running = service_enabled;
        st.notification_visible = service_enabled;
        if !service_enabled || !policy.share_enabled {
            st.wake_lock_held = false;
            st.wifi_lock_held = false;
            st.multicast_lock_held = false;
        }
    })
}

/// Notifies Kotlin's `SymphonyNativeBridge` to start/update or stop `SymphonyMeshForegroundService`
/// and synchronize `WakeLock` / `WifiLock` / persistent notification state.
pub fn sync_kotlin_foreground_service(
    service_enabled: bool,
    is_computing: bool,
    policy: &IdlePolicyConfig,
    status_line: &str,
) -> AndroidForegroundServiceState {
    let state_json = build_notification_sync_json(Some(is_computing), policy, status_line);
    push_kotlin_foreground_service_json(service_enabled, &state_json, policy)
}

/// Launches Android's system `ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS` opt-in dialog (`PLAN.md` §10).
pub fn launch_android_battery_exemption_prompt() -> bool {
    let Some(handles) = JVM_HANDLES.get() else {
        return false;
    };
    let Ok(mut env) = handles.vm.attach_current_thread() else {
        return false;
    };
    let cls: &JClass<'_> = handles.bridge_class.as_obj().into();
    env.call_static_method(cls, "requestBatteryOptimizationExemption", "()Z", &[])
        .and_then(|v| v.z())
        .unwrap_or(false)
}

/// Launches Android's system browser (`Intent.ACTION_VIEW`) for an external `http`/`https` URL.
pub fn open_android_external_url(url: &str) -> Result<()> {
    let handles = JVM_HANDLES
        .get()
        .ok_or_else(|| SymphonyError::Validation("Android JVM bridge not attached".into()))?;
    let mut env = handles
        .vm
        .attach_current_thread()
        .map_err(|e| SymphonyError::Validation(format!("JNI attach failed: {e}")))?;
    let j_url = env
        .new_string(url)
        .map_err(|e| SymphonyError::Validation(format!("JNI string failed: {e}")))?;
    let cls: &JClass<'_> = handles.bridge_class.as_obj().into();
    let opened = env
        .call_static_method(
            cls,
            "openExternalUrl",
            "(Ljava/lang/String;)Z",
            &[JValue::Object(&j_url)],
        )
        .and_then(|v| v.z())
        .map_err(|e| SymphonyError::Validation(format!("openExternalUrl JNI failed: {e}")))?;
    if opened {
        Ok(())
    } else {
        Err(SymphonyError::Validation(
            "Android could not open an external browser for this link.".into(),
        ))
    }
}

/// Opens Android's Storage Access Framework document picker for a `.litertlm` / `.task` file,
/// copies the selected file into app-private `models/` storage, and returns its local path.
/// Returns `Ok(None)` when the user cancels the picker.
pub fn pick_android_local_model_file() -> Result<Option<String>> {
    let handles = JVM_HANDLES
        .get()
        .ok_or_else(|| SymphonyError::Inference("Android JVM bridge not attached".into()))?;
    let mut env = handles
        .vm
        .attach_current_thread()
        .map_err(|e| SymphonyError::Inference(format!("JNI attach failed: {e}")))?;
    let cls: &JClass<'_> = handles.bridge_class.as_obj().into();
    let ret = env
        .call_static_method(cls, "pickLocalModelFile", "()Ljava/lang/String;", &[])
        .and_then(|v| v.l())
        .map_err(|e| SymphonyError::Inference(format!("pickLocalModelFile JNI failed: {e}")))?;
    if ret.is_null() {
        return Ok(None);
    }
    let jstr = JString::from(ret);
    let raw: String = env
        .get_string(&jstr)
        .map_err(|e| SymphonyError::Inference(e.to_string()))?
        .into();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if let Some(err_msg) = trimmed.strip_prefix("ERR:") {
        return Err(SymphonyError::Validation(err_msg.trim().to_string()));
    }
    Ok(Some(trimmed.to_string()))
}

/// Opens Android's Storage Access Framework folder picker (`ACTION_OPEN_DOCUMENT_TREE`),
/// persists read-only permission, and returns the selected `content://` tree URI.
/// Returns `Ok(None)` when the user cancels the picker.
#[cfg(target_os = "android")]
pub fn pick_android_saf_folder() -> Result<Option<String>> {
    let handles = JVM_HANDLES
        .get()
        .ok_or_else(|| SymphonyError::Validation("Android JVM bridge not attached".into()))?;
    let mut env = handles
        .vm
        .attach_current_thread()
        .map_err(|e| SymphonyError::Validation(format!("JNI attach failed: {e}")))?;
    let cls: &JClass<'_> = handles.bridge_class.as_obj().into();
    let ret = env
        .call_static_method(cls, "pickScopedFolder", "()Ljava/lang/String;", &[])
        .and_then(|v| v.l())
        .map_err(|e| SymphonyError::Validation(format!("pickScopedFolder JNI failed: {e}")))?;
    if ret.is_null() {
        return Ok(None);
    }
    let jstr = JString::from(ret);
    let raw: String = env
        .get_string(&jstr)
        .map_err(|e| SymphonyError::Validation(e.to_string()))?
        .into();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if let Some(err_msg) = trimmed.strip_prefix("ERR:") {
        return Err(SymphonyError::Validation(err_msg.trim().to_string()));
    }
    Ok(Some(trimmed.to_string()))
}

struct AndroidSafWorkspaceProvider;

impl AndroidSafWorkspaceProvider {
    fn parse_bridge_result(raw: String) -> Result<String> {
        if let Some(err_msg) = raw.strip_prefix("ERR:") {
            Err(SymphonyError::Validation(err_msg.trim().to_string()))
        } else {
            Ok(raw)
        }
    }
}

impl SafWorkspaceProvider for AndroidSafWorkspaceProvider {
    fn folder_display_name(&self, tree_uri: &str) -> Option<String> {
        let handles = JVM_HANDLES.get()?;
        let mut env = handles.vm.attach_current_thread().ok()?;
        let j_uri = env.new_string(tree_uri).ok()?;
        let cls: &JClass<'_> = handles.bridge_class.as_obj().into();
        let ret = env
            .call_static_method(
                cls,
                "safFolderDisplayName",
                "(Ljava/lang/String;)Ljava/lang/String;",
                &[JValue::Object(&j_uri)],
            )
            .and_then(|v| v.l())
            .ok()?;
        if ret.is_null() {
            return None;
        }
        let jstr = JString::from(ret);
        let raw: String = env.get_string(&jstr).ok()?.into();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }

    fn list_dir(&self, tree_uri: &str, rel_path: &str, max_depth: usize) -> Result<String> {
        let handles = JVM_HANDLES
            .get()
            .ok_or_else(|| SymphonyError::Validation("Android JVM bridge not attached".into()))?;
        let mut env = handles
            .vm
            .attach_current_thread()
            .map_err(|e| SymphonyError::Validation(format!("JNI attach failed: {e}")))?;
        let j_uri = env
            .new_string(tree_uri)
            .map_err(|e| SymphonyError::Validation(e.to_string()))?;
        let j_rel = env
            .new_string(rel_path)
            .map_err(|e| SymphonyError::Validation(e.to_string()))?;
        let cls: &JClass<'_> = handles.bridge_class.as_obj().into();
        let ret = env
            .call_static_method(
                cls,
                "safListDir",
                "(Ljava/lang/String;Ljava/lang/String;I)Ljava/lang/String;",
                &[
                    JValue::Object(&j_uri),
                    JValue::Object(&j_rel),
                    JValue::Int(max_depth as jint),
                ],
            )
            .and_then(|v| v.l())
            .map_err(|e| SymphonyError::Validation(format!("safListDir JNI failed: {e}")))?;
        if ret.is_null() {
            return Err(SymphonyError::Validation(
                "Android SAF listDir returned null".into(),
            ));
        }
        let jstr = JString::from(ret);
        let raw: String = env
            .get_string(&jstr)
            .map_err(|e| SymphonyError::Validation(e.to_string()))?
            .into();
        Self::parse_bridge_result(raw)
    }

    fn find_files(&self, tree_uri: &str, pattern: &str, max_results: usize) -> Result<String> {
        let handles = JVM_HANDLES
            .get()
            .ok_or_else(|| SymphonyError::Validation("Android JVM bridge not attached".into()))?;
        let mut env = handles
            .vm
            .attach_current_thread()
            .map_err(|e| SymphonyError::Validation(format!("JNI attach failed: {e}")))?;
        let j_uri = env
            .new_string(tree_uri)
            .map_err(|e| SymphonyError::Validation(e.to_string()))?;
        let j_pat = env
            .new_string(pattern)
            .map_err(|e| SymphonyError::Validation(e.to_string()))?;
        let cls: &JClass<'_> = handles.bridge_class.as_obj().into();
        let ret = env
            .call_static_method(
                cls,
                "safFindFiles",
                "(Ljava/lang/String;Ljava/lang/String;I)Ljava/lang/String;",
                &[
                    JValue::Object(&j_uri),
                    JValue::Object(&j_pat),
                    JValue::Int(max_results as jint),
                ],
            )
            .and_then(|v| v.l())
            .map_err(|e| SymphonyError::Validation(format!("safFindFiles JNI failed: {e}")))?;
        if ret.is_null() {
            return Err(SymphonyError::Validation(
                "Android SAF findFiles returned null".into(),
            ));
        }
        let jstr = JString::from(ret);
        let raw: String = env
            .get_string(&jstr)
            .map_err(|e| SymphonyError::Validation(e.to_string()))?
            .into();
        Self::parse_bridge_result(raw)
    }

    fn read_file_bytes(&self, tree_uri: &str, rel_path: &str, max_bytes: usize) -> Result<Vec<u8>> {
        let handles = JVM_HANDLES
            .get()
            .ok_or_else(|| SymphonyError::Validation("Android JVM bridge not attached".into()))?;
        let mut env = handles
            .vm
            .attach_current_thread()
            .map_err(|e| SymphonyError::Validation(format!("JNI attach failed: {e}")))?;
        let j_uri = env
            .new_string(tree_uri)
            .map_err(|e| SymphonyError::Validation(e.to_string()))?;
        let j_rel = env
            .new_string(rel_path)
            .map_err(|e| SymphonyError::Validation(e.to_string()))?;
        let cls: &JClass<'_> = handles.bridge_class.as_obj().into();
        let ret = env
            .call_static_method(
                cls,
                "safReadFileBase64",
                "(Ljava/lang/String;Ljava/lang/String;I)Ljava/lang/String;",
                &[
                    JValue::Object(&j_uri),
                    JValue::Object(&j_rel),
                    JValue::Int(max_bytes as jint),
                ],
            )
            .and_then(|v| v.l())
            .map_err(|e| SymphonyError::Validation(format!("safReadFileBase64 JNI failed: {e}")))?;
        if ret.is_null() {
            return Err(SymphonyError::Validation(
                "Android SAF readFile returned null".into(),
            ));
        }
        let jstr = JString::from(ret);
        let raw: String = env
            .get_string(&jstr)
            .map_err(|e| SymphonyError::Validation(e.to_string()))?
            .into();
        if let Some(err_msg) = raw.strip_prefix("ERR:") {
            return Err(SymphonyError::Validation(err_msg.trim().to_string()));
        }
        let b64 = raw.strip_prefix("OK:").unwrap_or(&raw);
        base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .map_err(|e| SymphonyError::Validation(format!("invalid SAF base64 payload: {e}")))
    }

    fn grep_search(
        &self,
        tree_uri: &str,
        query: &str,
        path_filter: Option<&str>,
        file_glob: Option<&str>,
        context_lines: usize,
        case_sensitive: bool,
        max_matches: usize,
    ) -> Result<String> {
        let handles = JVM_HANDLES
            .get()
            .ok_or_else(|| SymphonyError::Validation("Android JVM bridge not attached".into()))?;
        let mut env = handles
            .vm
            .attach_current_thread()
            .map_err(|e| SymphonyError::Validation(format!("JNI attach failed: {e}")))?;
        let j_uri = env
            .new_string(tree_uri)
            .map_err(|e| SymphonyError::Validation(e.to_string()))?;
        let j_query = env
            .new_string(query)
            .map_err(|e| SymphonyError::Validation(e.to_string()))?;
        let j_path = env
            .new_string(path_filter.unwrap_or(""))
            .map_err(|e| SymphonyError::Validation(e.to_string()))?;
        let j_glob = env
            .new_string(file_glob.unwrap_or(""))
            .map_err(|e| SymphonyError::Validation(e.to_string()))?;
        let cls: &JClass<'_> = handles.bridge_class.as_obj().into();
        let ret = env
            .call_static_method(
                cls,
                "safGrepSearch",
                "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;IZI)Ljava/lang/String;",
                &[
                    JValue::Object(&j_uri),
                    JValue::Object(&j_query),
                    JValue::Object(&j_path),
                    JValue::Object(&j_glob),
                    JValue::Int(context_lines as jint),
                    JValue::Bool(jboolean::from(case_sensitive)),
                    JValue::Int(max_matches as jint),
                ],
            )
            .and_then(|v| v.l())
            .map_err(|e| SymphonyError::Validation(format!("safGrepSearch JNI failed: {e}")))?;
        if ret.is_null() {
            return Err(SymphonyError::Validation(
                "Android SAF grepSearch returned null".into(),
            ));
        }
        let jstr = JString::from(ret);
        let raw: String = env
            .get_string(&jstr)
            .map_err(|e| SymphonyError::Validation(e.to_string()))?
            .into();
        Self::parse_bridge_result(raw)
    }

    fn write_file_bytes(&self, tree_uri: &str, rel_path: &str, content: &[u8]) -> Result<()> {
        let handles = JVM_HANDLES
            .get()
            .ok_or_else(|| SymphonyError::Validation("Android JVM bridge not attached".into()))?;
        let mut env = handles
            .vm
            .attach_current_thread()
            .map_err(|e| SymphonyError::Validation(format!("JNI attach failed: {e}")))?;
        let b64 = base64::engine::general_purpose::STANDARD.encode(content);
        let j_uri = env
            .new_string(tree_uri)
            .map_err(|e| SymphonyError::Validation(e.to_string()))?;
        let j_rel = env
            .new_string(rel_path)
            .map_err(|e| SymphonyError::Validation(e.to_string()))?;
        let j_b64 = env
            .new_string(&b64)
            .map_err(|e| SymphonyError::Validation(e.to_string()))?;
        let cls: &JClass<'_> = handles.bridge_class.as_obj().into();
        let ret = env
            .call_static_method(
                cls,
                "safWriteFileBase64",
                "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
                &[
                    JValue::Object(&j_uri),
                    JValue::Object(&j_rel),
                    JValue::Object(&j_b64),
                ],
            )
            .and_then(|v| v.l())
            .map_err(|e| {
                SymphonyError::Validation(format!("safWriteFileBase64 JNI failed: {e}"))
            })?;
        if ret.is_null() {
            return Err(SymphonyError::Validation(
                "Android SAF writeFile returned null".into(),
            ));
        }
        let jstr = JString::from(ret);
        let raw: String = env
            .get_string(&jstr)
            .map_err(|e| SymphonyError::Validation(e.to_string()))?
            .into();
        Self::parse_bridge_result(raw).map(|_| ())
    }

    fn delete_file(&self, tree_uri: &str, rel_path: &str) -> Result<()> {
        let handles = JVM_HANDLES
            .get()
            .ok_or_else(|| SymphonyError::Validation("Android JVM bridge not attached".into()))?;
        let mut env = handles
            .vm
            .attach_current_thread()
            .map_err(|e| SymphonyError::Validation(format!("JNI attach failed: {e}")))?;
        let j_uri = env
            .new_string(tree_uri)
            .map_err(|e| SymphonyError::Validation(e.to_string()))?;
        let j_rel = env
            .new_string(rel_path)
            .map_err(|e| SymphonyError::Validation(e.to_string()))?;
        let cls: &JClass<'_> = handles.bridge_class.as_obj().into();
        let ret = env
            .call_static_method(
                cls,
                "safDeleteFile",
                "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
                &[JValue::Object(&j_uri), JValue::Object(&j_rel)],
            )
            .and_then(|v| v.l())
            .map_err(|e| SymphonyError::Validation(format!("safDeleteFile JNI failed: {e}")))?;
        if ret.is_null() {
            return Err(SymphonyError::Validation(
                "Android SAF deleteFile returned null".into(),
            ));
        }
        let jstr = JString::from(ret);
        let raw: String = env
            .get_string(&jstr)
            .map_err(|e| SymphonyError::Validation(e.to_string()))?
            .into();
        Self::parse_bridge_result(raw).map(|_| ())
    }

    fn move_file(&self, tree_uri: &str, src_rel_path: &str, dest_rel_path: &str) -> Result<()> {
        let handles = JVM_HANDLES
            .get()
            .ok_or_else(|| SymphonyError::Validation("Android JVM bridge not attached".into()))?;
        let mut env = handles
            .vm
            .attach_current_thread()
            .map_err(|e| SymphonyError::Validation(format!("JNI attach failed: {e}")))?;
        let j_uri = env
            .new_string(tree_uri)
            .map_err(|e| SymphonyError::Validation(e.to_string()))?;
        let j_src = env
            .new_string(src_rel_path)
            .map_err(|e| SymphonyError::Validation(e.to_string()))?;
        let j_dest = env
            .new_string(dest_rel_path)
            .map_err(|e| SymphonyError::Validation(e.to_string()))?;
        let cls: &JClass<'_> = handles.bridge_class.as_obj().into();
        let ret = env
            .call_static_method(
                cls,
                "safMoveFile",
                "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
                &[
                    JValue::Object(&j_uri),
                    JValue::Object(&j_src),
                    JValue::Object(&j_dest),
                ],
            )
            .and_then(|v| v.l())
            .map_err(|e| SymphonyError::Validation(format!("safMoveFile JNI failed: {e}")))?;
        if ret.is_null() {
            return Err(SymphonyError::Validation(
                "Android SAF moveFile returned null".into(),
            ));
        }
        let jstr = JString::from(ret);
        let raw: String = env
            .get_string(&jstr)
            .map_err(|e| SymphonyError::Validation(e.to_string()))?
            .into();
        Self::parse_bridge_result(raw).map(|_| ())
    }
}

// ============================================================================
// Exported JNI Entrypoints (`dev.knoir.symphony.SymphonyNativeBridge`)
// ============================================================================

#[no_mangle]
pub extern "system" fn Java_dev_knoir_symphony_SymphonyNativeBridge_nativeRegisterAppContext(
    mut env: JNIEnv<'_>,
    bridge_class: JClass<'_>,
    files_dir: JString<'_>,
    keystore_store: JObject<'_>,
) {
    if let Ok(dir_rs) = env.get_string(&files_dir) {
        let dir_str: String = dir_rs.into();
        if !dir_str.trim().is_empty() {
            set_platform_data_root(dir_str.trim());
        }
    }

    if let (Ok(vm), Ok(cls_ref), Ok(ks_ref)) = (
        env.get_java_vm(),
        env.new_global_ref(bridge_class),
        env.new_global_ref(keystore_store),
    ) {
        let litert_class = env
            .find_class("dev/knoir/symphony/LiteRtLmEngine")
            .ok()
            .and_then(|c| env.new_global_ref(c).ok());
        let has_litert = litert_class.is_some();
        let _ = JVM_HANDLES.set(JvmBridgeHandles {
            vm,
            bridge_class: cls_ref,
            litert_class,
            keystore_obj: ks_ref,
        });
        register_platform_secret_store(Arc::new(AndroidKeystoreSecretStore), "android_keystore");
        register_saf_workspace_provider(Arc::new(AndroidSafWorkspaceProvider));
        if has_litert {
            register_embedded_driver(Arc::new(AndroidLiteRtDriver));
        }
    }
}

// ============================================================================
// Android LiteRT-LM Embedded Driver (`dev.knoir.symphony.LiteRtLmEngine`)
// ============================================================================

struct LiteRtCallbackSlot {
    cancel: CancellationToken,
    full_content: String,
    /// Raw pointer to the caller's `on_delta` closure; only valid while this slot is registered
    /// inside `ACTIVE_LITERT_CALLBACKS` (removed under the mutex before the caller returns).
    on_delta_ptr: *mut (dyn FnMut(&str) + Send),
}

// SAFETY: `LiteRtCallbackSlot` is only accessed while holding `ACTIVE_LITERT_CALLBACKS` mutex,
// and the pointed-to `on_delta` closure is `Send` and lives until the slot is removed.
unsafe impl Send for LiteRtCallbackSlot {}

static NEXT_CALLBACK_HANDLE: AtomicI64 = AtomicI64::new(1);
static ACTIVE_LITERT_CALLBACKS: OnceLock<Mutex<HashMap<i64, LiteRtCallbackSlot>>> = OnceLock::new();

fn callback_registry() -> &'static Mutex<HashMap<i64, LiteRtCallbackSlot>> {
    ACTIVE_LITERT_CALLBACKS.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Debug, Deserialize)]
struct LiteRtStreamResult {
    ok: bool,
    #[serde(default)]
    tokens: u32,
    #[serde(default)]
    tok_per_sec: f32,
    #[serde(default)]
    aborted: bool,
    #[serde(default)]
    error: Option<String>,
}

struct AndroidLiteRtDriver;

impl AndroidLiteRtDriver {
    fn litert_handles() -> Result<(&'static JavaVM, &'static GlobalRef)> {
        let handles = JVM_HANDLES
            .get()
            .ok_or_else(|| SymphonyError::Inference("Android JVM bridge not attached".into()))?;
        let litert = handles.litert_class.as_ref().ok_or_else(|| {
            SymphonyError::Inference("LiteRtLmEngine Kotlin class not available".into())
        })?;
        Ok((&handles.vm, litert))
    }

    fn probe_tag_raw(&self) -> String {
        let Ok((vm, cls_ref)) = Self::litert_handles() else {
            return "npu:LiteRT-LM".into();
        };
        let Ok(mut env) = vm.attach_current_thread() else {
            return "npu:LiteRT-LM".into();
        };
        let cls: &JClass<'_> = cls_ref.as_obj().into();
        let Ok(val) = env.call_static_method(cls, "probeBackendTag", "()Ljava/lang/String;", &[])
        else {
            return "npu:LiteRT-LM".into();
        };
        let Ok(obj) = val.l() else {
            return "npu:LiteRT-LM".into();
        };
        if obj.is_null() {
            return "npu:LiteRT-LM".into();
        }
        let jstr = JString::from(obj);
        env.get_string(&jstr)
            .map(|s| s.into())
            .unwrap_or_else(|_| "npu:LiteRT-LM".into())
    }
}

impl EmbeddedLlamaDriver for AndroidLiteRtDriver {
    fn backend_kind(&self) -> InferenceBackend {
        let raw = self.probe_tag_raw();
        let kind = raw.split(':').next().unwrap_or("npu");
        if kind.eq_ignore_ascii_case("npu") {
            InferenceBackend::Npu
        } else if kind.eq_ignore_ascii_case("vulkan") || kind.eq_ignore_ascii_case("gpu") {
            InferenceBackend::Vulkan
        } else {
            InferenceBackend::CpuNeon
        }
    }

    fn backend_description(&self) -> String {
        let raw = self.probe_tag_raw();
        raw.split_once(':')
            .map(|(_, v)| v.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or("LiteRT-LM")
            .to_string()
    }

    fn load_model(
        &self,
        model: &InstalledModel,
        context_length: u32,
        gpu_layers: u32,
        cpu_threads: u32,
    ) -> Result<()> {
        self.load_model_with_accelerator(
            model,
            context_length,
            gpu_layers,
            cpu_threads,
            AndroidAcceleratorPreference::Auto,
        )
    }

    fn load_model_with_accelerator(
        &self,
        model: &InstalledModel,
        context_length: u32,
        _gpu_layers: u32,
        cpu_threads: u32,
        accelerator: AndroidAcceleratorPreference,
    ) -> Result<()> {
        let (vm, cls_ref) = Self::litert_handles()?;
        let mut env = vm
            .attach_current_thread()
            .map_err(|e| SymphonyError::Inference(format!("JNI attach failed: {e}")))?;
        let j_path = env
            .new_string(&model.file_path)
            .map_err(|e| SymphonyError::Inference(e.to_string()))?;
        let j_accel = env
            .new_string(accelerator.as_jni_str())
            .map_err(|e| SymphonyError::Inference(e.to_string()))?;
        let cls: &JClass<'_> = cls_ref.as_obj().into();
        let ret = env
            .call_static_method(
                cls,
                "loadModel",
                "(Ljava/lang/String;IILjava/lang/String;)Ljava/lang/String;",
                &[
                    JValue::Object(&j_path),
                    JValue::Int(context_length as jint),
                    JValue::Int(cpu_threads as jint),
                    JValue::Object(&j_accel),
                ],
            )
            .and_then(|v| v.l())
            .map_err(|e| {
                SymphonyError::Inference(format!("LiteRT-LM loadModel JNI failed: {e}"))
            })?;
        if !ret.is_null() {
            let j_err = JString::from(ret);
            let err_msg: String = env
                .get_string(&j_err)
                .map_err(|e| SymphonyError::Inference(e.to_string()))?
                .into();
            if !err_msg.trim().is_empty() {
                return Err(SymphonyError::Inference(err_msg));
            }
        }
        Ok(())
    }

    fn unload_model(&self) -> Result<()> {
        let (vm, cls_ref) = Self::litert_handles()?;
        let mut env = vm
            .attach_current_thread()
            .map_err(|e| SymphonyError::Inference(format!("JNI attach failed: {e}")))?;
        let cls: &JClass<'_> = cls_ref.as_obj().into();
        let _ = env.call_static_method(cls, "unloadModel", "()Z", &[]);
        Ok(())
    }

    fn abort_active_decode(&self) {
        if let Ok((vm, cls_ref)) = Self::litert_handles() {
            if let Ok(mut env) = vm.attach_current_thread() {
                let cls: &JClass<'_> = cls_ref.as_obj().into();
                let _ = env.call_static_method(cls, "abortActiveDecode", "()V", &[]);
            }
        }
    }

    fn set_live_min_token_interval(&self, interval: Option<Duration>) {
        if let Ok((vm, cls_ref)) = Self::litert_handles() {
            if let Ok(mut env) = vm.attach_current_thread() {
                let cls: &JClass<'_> = cls_ref.as_obj().into();
                let ms = interval.map(|d| d.as_millis() as jlong).unwrap_or(0);
                let _ = env.call_static_method(
                    cls,
                    "setLiveMinTokenIntervalMs",
                    "(J)V",
                    &[JValue::Long(ms)],
                );
            }
        }
    }

    fn is_loaded(&self) -> bool {
        let Ok((vm, cls_ref)) = Self::litert_handles() else {
            return false;
        };
        let Ok(mut env) = vm.attach_current_thread() else {
            return false;
        };
        let cls: &JClass<'_> = cls_ref.as_obj().into();
        env.call_static_method(cls, "isModelLoaded", "()Z", &[])
            .and_then(|v| v.z())
            .unwrap_or(false)
    }

    fn loaded_context_length(&self) -> Option<u32> {
        let (vm, cls_ref) = Self::litert_handles().ok()?;
        let mut env = vm.attach_current_thread().ok()?;
        let cls: &JClass<'_> = cls_ref.as_obj().into();
        let val = env
            .call_static_method(cls, "loadedContextLength", "()I", &[])
            .and_then(|v| v.i())
            .ok()?;
        (val > 0).then_some(val as u32)
    }

    fn generate_streaming(
        &self,
        prompt: &str,
        model_id: &str,
        temperature: f32,
        _max_tokens: u32,
        min_token_interval: Option<Duration>,
        cancel: CancellationToken,
        on_delta: &mut (dyn FnMut(&str) + Send),
    ) -> Result<ChatCompletionOutput> {
        let (vm, cls_ref) = Self::litert_handles()?;
        let mut env = vm
            .attach_current_thread()
            .map_err(|e| SymphonyError::Inference(format!("JNI attach failed: {e}")))?;

        let handle = NEXT_CALLBACK_HANDLE.fetch_add(1, Ordering::Relaxed);
        // SAFETY: `on_delta` outlives the synchronous `call_static_method` below and the slot is
        // removed from `callback_registry()` under its mutex before this function returns.
        let on_delta_ptr: *mut (dyn FnMut(&str) + Send) = unsafe {
            std::mem::transmute::<*mut (dyn FnMut(&str) + Send + '_), *mut (dyn FnMut(&str) + Send)>(
                on_delta as *mut _,
            )
        };
        let user_cancelled = cancel.is_cancelled();
        if let Ok(mut reg) = callback_registry().lock() {
            reg.insert(
                handle,
                LiteRtCallbackSlot {
                    cancel: cancel.clone(),
                    full_content: String::new(),
                    on_delta_ptr,
                },
            );
        }

        let j_prompt = env
            .new_string(prompt)
            .map_err(|e| SymphonyError::Inference(e.to_string()))?;
        let interval_ms = min_token_interval
            .map(|d| d.as_millis() as jlong)
            .unwrap_or(0);
        let cls: &JClass<'_> = cls_ref.as_obj().into();
        let call_res = env.call_static_method(
            cls,
            "generatePromptStreaming",
            "(Ljava/lang/String;FJJ)Ljava/lang/String;",
            &[
                JValue::Object(&j_prompt),
                JValue::Float(temperature),
                JValue::Long(interval_ms),
                JValue::Long(handle),
            ],
        );

        let full_content = callback_registry()
            .lock()
            .ok()
            .and_then(|mut reg| reg.remove(&handle))
            .map(|slot| slot.full_content)
            .unwrap_or_default();

        parse_litert_stream_result(
            &mut env,
            call_res,
            full_content,
            model_id,
            _max_tokens,
            user_cancelled || cancel.is_cancelled(),
        )
    }

    fn generate_chat_streaming(
        &self,
        messages: &[ChatMessageInput],
        model_id: &str,
        temperature: f32,
        max_tokens: u32,
        thinking_level: Option<ThinkingLevel>,
        thought_budget_tokens: Option<u32>,
        cache_prompt: Option<bool>,
        min_token_interval: Option<Duration>,
        cancel: CancellationToken,
        on_delta: &mut (dyn FnMut(&str) + Send),
    ) -> Result<ChatCompletionOutput> {
        let (vm, cls_ref) = Self::litert_handles()?;
        let mut env = vm
            .attach_current_thread()
            .map_err(|e| SymphonyError::Inference(format!("JNI attach failed: {e}")))?;

        let serialized_messages: Vec<serde_json::Value> = messages
            .iter()
            .map(|m| {
                serde_json::json!({
                    "role": m.role,
                    "content": m.content.as_text_lossy(),
                })
            })
            .collect();
        let messages_json = serde_json::to_string(&serialized_messages)
            .map_err(|e| SymphonyError::Inference(format!("serialize messages failed: {e}")))?;

        let thinking_mode: jint = match thinking_level {
            None | Some(ThinkingLevel::Auto) => -1,
            Some(ThinkingLevel::Off) => 0,
            Some(_) => 1,
        };
        let budget: jint = thought_budget_tokens.unwrap_or(0) as jint;
        let interval_ms = min_token_interval
            .map(|d| d.as_millis() as jlong)
            .unwrap_or(0);

        let handle = NEXT_CALLBACK_HANDLE.fetch_add(1, Ordering::Relaxed);
        // SAFETY: `on_delta` outlives the synchronous `call_static_method` below and the slot is
        // removed from `callback_registry()` under its mutex before this function returns.
        let on_delta_ptr: *mut (dyn FnMut(&str) + Send) = unsafe {
            std::mem::transmute::<*mut (dyn FnMut(&str) + Send + '_), *mut (dyn FnMut(&str) + Send)>(
                on_delta as *mut _,
            )
        };
        if let Ok(mut reg) = callback_registry().lock() {
            reg.insert(
                handle,
                LiteRtCallbackSlot {
                    cancel: cancel.clone(),
                    full_content: String::new(),
                    on_delta_ptr,
                },
            );
        }

        let j_msgs = env
            .new_string(&messages_json)
            .map_err(|e| SymphonyError::Inference(e.to_string()))?;
        let cache_conversation = cache_prompt.unwrap_or(true);
        let cls: &JClass<'_> = cls_ref.as_obj().into();
        let call_res = env.call_static_method(
            cls,
            "generateChatStreaming",
            "(Ljava/lang/String;FIIIJJZ)Ljava/lang/String;",
            &[
                JValue::Object(&j_msgs),
                JValue::Float(temperature),
                JValue::Int(max_tokens as jint),
                JValue::Int(thinking_mode),
                JValue::Int(budget),
                JValue::Long(interval_ms),
                JValue::Long(handle),
                JValue::Bool(jboolean::from(cache_conversation)),
            ],
        );

        let full_content = callback_registry()
            .lock()
            .ok()
            .and_then(|mut reg| reg.remove(&handle))
            .map(|slot| slot.full_content)
            .unwrap_or_default();

        parse_litert_stream_result(
            &mut env,
            call_res,
            full_content,
            model_id,
            max_tokens,
            cancel.is_cancelled(),
        )
    }
}

fn parse_litert_stream_result(
    env: &mut JNIEnv<'_>,
    call_res: jni::errors::Result<jni::objects::JValueOwned<'_>>,
    full_content: String,
    model_id: &str,
    max_tokens: u32,
    user_cancelled: bool,
) -> Result<ChatCompletionOutput> {
    let obj = call_res
        .and_then(|v| v.l())
        .map_err(|e| SymphonyError::Inference(format!("LiteRT-LM generate JNI failed: {e}")))?;
    if obj.is_null() {
        return Err(SymphonyError::Inference(
            "LiteRT-LM returned null generation response".into(),
        ));
    }
    let jstr = JString::from(obj);
    let raw: String = env
        .get_string(&jstr)
        .map_err(|e| SymphonyError::Inference(e.to_string()))?
        .into();
    let parsed: LiteRtStreamResult = serde_json::from_str(&raw).map_err(|e| {
        SymphonyError::Inference(format!("invalid LiteRT-LM result JSON: {e} ({raw})"))
    })?;
    if !parsed.ok && !parsed.aborted {
        return Err(SymphonyError::Inference(
            parsed
                .error
                .unwrap_or_else(|| "LiteRT-LM generation failed".into()),
        ));
    }
    if parsed.aborted && !user_cancelled {
        return Err(SymphonyError::Inference(parsed.error.unwrap_or_else(|| {
            "Android LiteRT-LM decode was interrupted before completion (memory pressure or preemption)".into()
        })));
    }
    let tps = if parsed.tok_per_sec.is_finite() && parsed.tok_per_sec > 0.0 {
        parsed.tok_per_sec
    } else {
        0.0
    };
    let truncated = !parsed.aborted && max_tokens > 0 && parsed.tokens >= max_tokens;
    Ok(ChatCompletionOutput {
        content: full_content,
        tokens_generated: parsed.tokens,
        tok_per_sec: tps,
        model_id: model_id.to_string(),
        prompt_tokens: None,
        cached_prompt_tokens: None,
        prefill_ms: None,
        truncated,
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_knoir_symphony_SymphonyNativeBridge_nativeOnLiteRtToken(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    callback_handle: jlong,
    token_delta: JString<'_>,
) {
    let Ok(raw) = env.get_string(&token_delta) else {
        return;
    };
    let delta: String = raw.into();
    if delta.is_empty() {
        return;
    }
    let mut should_abort = false;
    if let Ok(mut reg) = callback_registry().lock() {
        if let Some(slot) = reg.get_mut(&callback_handle) {
            if slot.cancel.is_cancelled() {
                should_abort = true;
            } else {
                slot.full_content.push_str(&delta);
                // SAFETY: `slot` is held under `callback_registry()` mutex, guaranteeing the
                // caller frame owning `on_delta_ptr` cannot return while this callback runs.
                unsafe {
                    (*slot.on_delta_ptr)(&delta);
                }
            }
        }
    }
    if should_abort {
        AndroidLiteRtDriver.abort_active_decode();
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_knoir_symphony_SymphonyNativeBridge_nativePushTelemetryJson(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    telemetry_json: JString<'_>,
) -> jboolean {
    let Ok(raw) = env.get_string(&telemetry_json) else {
        return 0;
    };
    let json_str: String = raw.into();
    let Ok(parsed) = serde_json::from_str::<AndroidForegroundServiceState>(&json_str) else {
        return 0;
    };

    let policy = runtime_hook_cell()
        .read()
        .ok()
        .and_then(|guard| guard.as_ref().and_then(|rt| rt.node_config().ok()))
        .map(|cfg| cfg.idle_policy);
    let share_while_active = policy
        .as_ref()
        .map(|p| p.share_while_active)
        .unwrap_or(false);
    let max_battery_temp_c = policy
        .as_ref()
        .map(|p| p.max_battery_temp_celsius)
        .unwrap_or(40.0);
    let require_ac_power = policy.as_ref().map(|p| p.require_ac_power).unwrap_or(true);
    let min_battery_pct = policy
        .as_ref()
        .map(|p| p.min_battery_pct_when_unplugged)
        .unwrap_or(80);

    let memory_pressure = parsed.memory_pressure;
    let emergency_reason = if memory_pressure {
        Some(YieldReason::MemoryPressure)
    } else if parsed.battery_temp_c > max_battery_temp_c || parsed.os_thermal_status >= 3 {
        Some(YieldReason::ThermalSpike)
    } else if !parsed.on_ac_charging && (require_ac_power || parsed.battery_pct < min_battery_pct) {
        Some(YieldReason::Unplugged)
    } else if parsed.screen_interactive && !share_while_active {
        Some(YieldReason::ScreenOn)
    } else {
        None
    };

    push_android_bridge_state(parsed);

    // If the foreground service started before Rust attached its runtime hook, push the
    // persisted `IdlePolicyConfig` to Kotlin immediately so lock discipline matches `node_config`.
    if !KOTLIN_POLICY_SYNCED.load(Ordering::Acquire) {
        if let Some(rt_clone) = runtime_hook_cell().read().ok().and_then(|g| g.clone()) {
            tauri::async_runtime::spawn(async move {
                reconcile_android_power_state(&rt_clone);
            });
        }
    }

    let mut should_evict_weights = memory_pressure;
    if let Some(reason) = emergency_reason {
        if let Ok(guard) = runtime_hook_cell().read() {
            if let Some(ref rt) = *guard {
                // 1. Synchronously mark any active idle-shared PreemptionHandle cancelled BEFORE
                //    aborting decode so `execute_preemptible_subtask` emits `Yielded` instead of
                //    racing `finish_computing`. Only abort when an idle-shared subtask is actually
                //    active so foreground on-device chat is never cancelled by idle guardrails.
                let preempted_subtask = rt.mark_active_subtask_preempted_sync();
                if preempted_subtask {
                    should_evict_weights = true;
                    let rt_clone = rt.clone();
                    tauri::async_runtime::spawn(async move {
                        let engine = rt_clone.ensure_idle_engine();
                        let _ = engine.trigger_immediate_yield(reason).await;
                    });
                    let _ = rt.abort_supervisor_generation();
                } else if rt.idle_status().state == NodeLifecycleState::ModelWarm
                    && !rt.has_active_local_inference()
                {
                    should_evict_weights = true;
                }
            }
        }
    }

    jboolean::from(should_evict_weights)
}

fn apply_sharing_mode_from_notification(rt: &LocalInferenceRuntime, mode: &str) -> bool {
    let mut should_evict_weights = false;
    let Ok(cfg) = rt.node_config() else {
        return false;
    };
    let mut next_policy = cfg.idle_policy;
    match mode {
        "on" => {
            next_policy.share_enabled = true;
            next_policy.share_while_active = true;
            next_policy.screen_guard = false;
            next_policy.paused_until_epoch_secs = None;
        }
        "idle" => {
            next_policy.share_enabled = true;
            next_policy.share_while_active = false;
            next_policy.screen_guard = true;
            next_policy.paused_until_epoch_secs = None;
        }
        "off" => {
            next_policy.share_enabled = false;
            next_policy.paused_until_epoch_secs = None;
        }
        _ => return false,
    }

    let updated = rt.update_idle_policy(next_policy).ok();
    if mode == "off" {
        let preempted_subtask = rt.mark_active_subtask_preempted_sync();
        if preempted_subtask {
            should_evict_weights = true;
            let rt_clone = rt.clone();
            tauri::async_runtime::spawn(async move {
                let engine = rt_clone.ensure_idle_engine();
                let _ = engine
                    .trigger_immediate_yield(YieldReason::ManualPause)
                    .await;
            });
            let _ = rt.abort_supervisor_generation();
        } else if rt.idle_status().state == NodeLifecycleState::ModelWarm
            && !rt.has_active_local_inference()
        {
            should_evict_weights = true;
        }
    }

    let rt_refresh = rt.clone();
    let mesh_opt = mesh_hook_cell().read().ok().and_then(|g| g.clone());
    tauri::async_runtime::spawn(async move {
        let _ = rt_refresh.ensure_idle_engine().refresh_now().await;
        if let Some(mesh) = mesh_opt {
            if updated.as_ref().map(|p| p.share_enabled).unwrap_or(false) {
                mesh.set_background_suspended(false);
            }
            let _ = mesh.sync_peers_now().await;
        }
        reconcile_android_power_state(&rt_refresh);
    });

    should_evict_weights
}

#[no_mangle]
pub extern "system" fn Java_dev_knoir_symphony_SymphonyNativeBridge_nativeSetSharingModeFromNotification(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    mode: JString<'_>,
) -> jboolean {
    let Ok(raw) = env.get_string(&mode) else {
        return 0;
    };
    let mode_str: String = raw.into();
    let normalized = mode_str.trim().to_ascii_lowercase();
    let mut should_evict_weights = false;
    if let Ok(guard) = runtime_hook_cell().read() {
        if let Some(ref rt) = *guard {
            should_evict_weights = apply_sharing_mode_from_notification(rt, &normalized);
        }
    }
    jboolean::from(should_evict_weights)
}

#[no_mangle]
pub extern "system" fn Java_dev_knoir_symphony_SymphonyNativeBridge_nativeSetShareEnabledFromNotification(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    enabled: jboolean,
) -> jboolean {
    let share_on = enabled != 0;
    let mut should_evict_weights = false;
    if let Ok(guard) = runtime_hook_cell().read() {
        if let Some(ref rt) = *guard {
            let mode = if !share_on {
                "off"
            } else if rt
                .node_config()
                .map(|c| c.idle_policy.share_while_active)
                .unwrap_or(false)
            {
                "on"
            } else {
                "idle"
            };
            should_evict_weights = apply_sharing_mode_from_notification(rt, mode);
        }
    }
    jboolean::from(should_evict_weights)
}

#[no_mangle]
pub extern "system" fn Java_dev_knoir_symphony_SymphonyNativeBridge_nativeSetAppForeground(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    in_foreground: jboolean,
) {
    let fg = in_foreground != 0;
    APP_IN_FOREGROUND.store(fg, Ordering::Release);
    if let Some(app) = crate::notifications::global_app_handle() {
        use tauri::Manager;
        if let Some(state) = app.try_state::<crate::AppCoreState>() {
            state.notification_hub.set_window_focused(fg);
        }
    }
    if let Ok(guard) = runtime_hook_cell().read() {
        if let Some(ref rt) = *guard {
            let rt_clone = rt.clone();
            tauri::async_runtime::spawn(async move {
                reconcile_android_power_state(&rt_clone);
            });
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_knoir_symphony_SymphonyNativeBridge_nativeHandleNotificationAction(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    action_id: JString<'_>,
    os_tag: JString<'_>,
    notification_id: JString<'_>,
    deep_link_json: JString<'_>,
    approval_id: JString<'_>,
) {
    let read_opt = |env: &mut JNIEnv<'_>, s: &JString<'_>| -> Option<String> {
        if s.is_null() {
            return None;
        }
        env.get_string(s)
            .ok()
            .map(|js| js.to_string_lossy().into_owned())
            .filter(|v| !v.is_empty())
    };
    let Some(action) = read_opt(&mut env, &action_id) else {
        return;
    };
    let Some(tag) = read_opt(&mut env, &os_tag) else {
        return;
    };
    let notif_id = read_opt(&mut env, &notification_id);
    let deep_link = read_opt(&mut env, &deep_link_json);
    let approval = read_opt(&mut env, &approval_id);

    crate::notifications::handle_os_notification_callback(
        crate::notifications::OsNotificationCallback {
            action_id: action,
            os_tag: tag,
            notification_id: notif_id,
            deep_link_json: deep_link,
            approval_id: approval,
        },
    );
}

#[cfg(target_os = "android")]
pub fn ensure_android_alert_channels() {
    let Some(handles) = JVM_HANDLES.get() else {
        return;
    };
    let Ok(mut env) = handles.vm.attach_current_thread() else {
        return;
    };
    let bridge_cls: &JClass<'_> = handles.bridge_class.as_obj().into();
    let _ = env.call_static_method(bridge_cls, "ensureAlertChannels", "()V", &[]);
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
}

#[cfg(target_os = "android")]
pub fn are_android_notifications_enabled() -> bool {
    let Some(handles) = JVM_HANDLES.get() else {
        return false;
    };
    let Ok(mut env) = handles.vm.attach_current_thread() else {
        return false;
    };
    let bridge_cls: &JClass<'_> = handles.bridge_class.as_obj().into();
    let res = env
        .call_static_method(bridge_cls, "areNotificationsEnabled", "()Z", &[])
        .and_then(|v| v.z())
        .unwrap_or(false);
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
        return false;
    }
    res
}

#[cfg(target_os = "android")]
pub fn request_android_notification_permission() {
    let Some(handles) = JVM_HANDLES.get() else {
        return;
    };
    let Ok(mut env) = handles.vm.attach_current_thread() else {
        return;
    };
    let bridge_cls: &JClass<'_> = handles.bridge_class.as_obj().into();
    let _ = env.call_static_method(bridge_cls, "requestNotificationPermission", "()V", &[]);
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
}

#[cfg(target_os = "android")]
pub fn open_android_notification_settings() -> std::result::Result<(), String> {
    let Some(handles) = JVM_HANDLES.get() else {
        return Err("Android bridge not initialized".into());
    };
    let mut env = handles
        .vm
        .attach_current_thread()
        .map_err(|e| format!("failed to attach JVM thread: {e}"))?;
    let bridge_cls: &JClass<'_> = handles.bridge_class.as_obj().into();
    let ok = env
        .call_static_method(bridge_cls, "openNotificationSettings", "()Z", &[])
        .and_then(|v| v.z())
        .unwrap_or(false);
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
        return Err("Android notification settings launch threw an exception".into());
    }
    if ok {
        Ok(())
    } else {
        Err("Unable to open Android notification settings".into())
    }
}

#[cfg(target_os = "android")]
pub fn dispatch_android_alert_notification(payload_json: &str) {
    let Some(handles) = JVM_HANDLES.get() else {
        return;
    };
    let Ok(mut env) = handles.vm.attach_current_thread() else {
        return;
    };
    let Ok(j_json) = env.new_string(payload_json) else {
        return;
    };
    let bridge_cls: &JClass<'_> = handles.bridge_class.as_obj().into();
    let _ = env.call_static_method(
        bridge_cls,
        "dispatchAlertNotification",
        "(Ljava/lang/String;)V",
        &[JValue::Object(&JObject::from(j_json))],
    );
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
}

#[cfg(target_os = "android")]
pub fn dismiss_android_alert_notification(os_tag: &str) {
    let Some(handles) = JVM_HANDLES.get() else {
        return;
    };
    let Ok(mut env) = handles.vm.attach_current_thread() else {
        return;
    };
    let Ok(j_tag) = env.new_string(os_tag) else {
        return;
    };
    let bridge_cls: &JClass<'_> = handles.bridge_class.as_obj().into();
    let _ = env.call_static_method(
        bridge_cls,
        "dismissAlertNotification",
        "(Ljava/lang/String;)V",
        &[JValue::Object(&JObject::from(j_tag))],
    );
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_knoir_symphony_SymphonyNativeBridge_nativeTriggerEmergencyYield(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
) -> jboolean {
    let mut should_evict_weights = false;
    if let Ok(guard) = runtime_hook_cell().read() {
        if let Some(ref rt) = *guard {
            let preempted_subtask = rt.mark_active_subtask_preempted_sync();
            let mesh_opt = mesh_hook_cell().read().ok().and_then(|g| g.clone());
            if preempted_subtask {
                should_evict_weights = true;
                let rt_clone = rt.clone();
                tauri::async_runtime::spawn(async move {
                    let engine = rt_clone.ensure_idle_engine();
                    let _ = engine
                        .trigger_immediate_yield(YieldReason::ManualPause)
                        .await;
                    if let Some(mesh) = mesh_opt {
                        let _ = mesh.sync_peers_now().await;
                    }
                    reconcile_android_power_state(&rt_clone);
                });
                let _ = rt.abort_supervisor_generation();
            } else if rt.idle_status().state == NodeLifecycleState::ModelWarm
                && !rt.has_active_local_inference()
            {
                should_evict_weights = true;
            }
        }
    }
    jboolean::from(should_evict_weights)
}

#[cfg(test)]
mod tests {
    use super::*;
    use symphony_core::domain::PlatformTarget;

    #[test]
    fn notification_sync_json_includes_policy_schedule_and_cached_runtime_fields() {
        update_android_notification_runtime_cache(3, Some("Gemma 4 E2B".to_string()));
        let mut policy = IdlePolicyConfig::default_for_platform(PlatformTarget::Android);
        policy.share_enabled = true;
        policy.share_while_active = true;
        policy.screen_guard = false;
        policy.schedule_enabled = true;
        policy.schedule_start_hour = 22;
        policy.schedule_end_hour = 6;
        policy.schedule_days = vec![1, 2, 3, 4, 5];

        let raw = build_notification_sync_json(Some(true), &policy, "");
        let parsed: serde_json::Value = serde_json::from_str(&raw).expect("valid JSON");

        assert_eq!(parsed["share_enabled"], true);
        assert_eq!(parsed["share_while_active"], true);
        assert_eq!(parsed["screen_guard"], false);
        assert_eq!(parsed["schedule_enabled"], true);
        assert_eq!(parsed["schedule_start_hour"], 22);
        assert_eq!(parsed["schedule_end_hour"], 6);
        assert_eq!(parsed["is_serving_peer"], true);
        assert_eq!(parsed["online_peers_count"], 3);
        assert_eq!(parsed["loaded_model_name"], "Gemma 4 E2B");
    }
}
