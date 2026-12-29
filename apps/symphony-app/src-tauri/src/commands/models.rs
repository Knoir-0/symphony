use std::path::PathBuf;

use symphony_core::domain::{
    InferenceEngineConfig, InstalledModel, KvCacheQuant, LlamaServerSource, ModelInferenceOverride,
};
use symphony_inference::{
    CustomModelDownloadRequest, DownloadProgress, ModelsInventorySnapshot, SupervisorStatus,
};
use tauri::State;

use crate::commands::log_cmd_err;
use crate::AppCoreState;

#[tauri::command]
pub async fn get_models_inventory(
    state: State<'_, AppCoreState>,
) -> Result<ModelsInventorySnapshot, String> {
    let _ = state.ensure_embedded_mesh().await;
    state
        .embedded_runtime
        .models_inventory()
        .await
        .map_err(|e| log_cmd_err("symphony_app::models", e))
}

#[tauri::command]
pub async fn start_catalog_model_download(
    model_id: String,
    state: State<'_, AppCoreState>,
) -> Result<DownloadProgress, String> {
    let _ = state.ensure_embedded_mesh().await;
    let progress = state
        .embedded_runtime
        .start_catalog_download(&model_id)
        .map_err(|e| log_cmd_err("symphony_app::models", e))?;
    if cfg!(target_os = "android") {
        crate::android_bridge::reconcile_android_power_state(&state.embedded_runtime);
    }
    Ok(progress)
}

#[tauri::command]
pub async fn start_custom_model_download(
    req: CustomModelDownloadRequest,
    state: State<'_, AppCoreState>,
) -> Result<DownloadProgress, String> {
    let mesh = state.ensure_embedded_mesh().await.ok();
    let progress = state
        .embedded_runtime
        .start_custom_download(req)
        .await
        .map_err(|e| log_cmd_err("symphony_app::models", e))?;
    if let Some(mesh) = mesh {
        tokio::spawn(async move {
            let _ = mesh.sync_peers_now().await;
        });
    }
    if cfg!(target_os = "android") {
        crate::android_bridge::reconcile_android_power_state(&state.embedded_runtime);
    }
    Ok(progress)
}

#[tauri::command]
pub async fn start_custom_catalog_download(
    entry_id: String,
    state: State<'_, AppCoreState>,
) -> Result<DownloadProgress, String> {
    let _ = state.ensure_embedded_mesh().await;
    let progress = state
        .embedded_runtime
        .start_custom_catalog_download(&entry_id)
        .map_err(|e| log_cmd_err("symphony_app::models", e))?;
    if cfg!(target_os = "android") {
        crate::android_bridge::reconcile_android_power_state(&state.embedded_runtime);
    }
    Ok(progress)
}

#[tauri::command]
pub async fn delete_custom_catalog_entry(
    entry_id: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    let mesh = state.ensure_embedded_mesh().await.ok();
    let deleted = state
        .embedded_runtime
        .delete_custom_catalog_entry(&entry_id)
        .map_err(|e| log_cmd_err("symphony_app::models", e))?;
    if deleted {
        if let Some(mesh) = mesh {
            tokio::spawn(async move {
                let _ = mesh.sync_peers_now().await;
            });
        }
    }
    Ok(deleted)
}

#[tauri::command]
pub async fn cancel_model_download(
    model_id: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    Ok(state.embedded_runtime.cancel_download(&model_id))
}

#[tauri::command]
pub async fn import_local_gguf(
    path: String,
    display_name: Option<String>,
    state: State<'_, AppCoreState>,
) -> Result<InstalledModel, String> {
    let mesh = state.ensure_embedded_mesh().await.ok();
    let installed = state
        .embedded_runtime
        .import_local_gguf(PathBuf::from(path), display_name)
        .await
        .map_err(|e| log_cmd_err("symphony_app::models", e))?;
    if let Some(mesh) = mesh {
        tokio::spawn(async move {
            let _ = mesh.sync_peers_now().await;
        });
    }
    Ok(installed)
}

#[tauri::command]
pub async fn pick_local_model_file() -> Result<Option<String>, String> {
    #[cfg(target_os = "android")]
    {
        tokio::task::spawn_blocking(crate::android_bridge::pick_android_local_model_file)
            .await
            .map_err(|e| {
                log_cmd_err(
                    "symphony_app::models",
                    format!("file picker join error: {e}"),
                )
            })?
            .map_err(|e| log_cmd_err("symphony_app::models", e))
    }
    #[cfg(not(target_os = "android"))]
    {
        Err("Native model file picker is only available on Android; enter a local .gguf path directly.".to_string())
    }
}

#[tauri::command]
pub async fn delete_installed_model(
    model_id: String,
    state: State<'_, AppCoreState>,
) -> Result<bool, String> {
    state
        .embedded_runtime
        .delete_installed_model(&model_id)
        .await
        .map_err(|e| log_cmd_err("symphony_app::models", e))
}

#[tauri::command]
pub async fn load_local_model(
    model_id: String,
    context_length: Option<u32>,
    state: State<'_, AppCoreState>,
) -> Result<SupervisorStatus, String> {
    state
        .embedded_runtime
        .load_model(&model_id, context_length)
        .await
        .map_err(|e| log_cmd_err("symphony_app::models", e))
}

#[tauri::command]
pub async fn unload_local_model(
    state: State<'_, AppCoreState>,
) -> Result<SupervisorStatus, String> {
    state
        .embedded_runtime
        .unload_model()
        .await
        .map_err(|e| log_cmd_err("symphony_app::models", e))
}

#[tauri::command]
pub async fn update_inference_settings(
    context_length_override: Option<u32>,
    kv_cache_quant: KvCacheQuant,
    state: State<'_, AppCoreState>,
) -> Result<SupervisorStatus, String> {
    state
        .embedded_runtime
        .update_inference_settings(context_length_override, kv_cache_quant)
        .await
        .map_err(|e| log_cmd_err("symphony_app::models", e))
}

#[tauri::command]
pub async fn set_model_context_override(
    model_id: String,
    context_length: Option<u32>,
    state: State<'_, AppCoreState>,
) -> Result<SupervisorStatus, String> {
    state
        .embedded_runtime
        .set_model_context_override(&model_id, context_length)
        .await
        .map_err(|e| log_cmd_err("symphony_app::models", e))
}

#[tauri::command]
pub async fn update_engine_config(
    engine: InferenceEngineConfig,
    llama_server_source: Option<LlamaServerSource>,
    state: State<'_, AppCoreState>,
) -> Result<SupervisorStatus, String> {
    state
        .embedded_runtime
        .update_engine_config(engine, llama_server_source)
        .await
        .map_err(|e| log_cmd_err("symphony_app::models", e))
}

#[tauri::command]
pub async fn set_model_inference_override(
    model_id: String,
    override_cfg: Option<ModelInferenceOverride>,
    state: State<'_, AppCoreState>,
) -> Result<SupervisorStatus, String> {
    state
        .embedded_runtime
        .set_model_inference_override(&model_id, override_cfg)
        .await
        .map_err(|e| log_cmd_err("symphony_app::models", e))
}
