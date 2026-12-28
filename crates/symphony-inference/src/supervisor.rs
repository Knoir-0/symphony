use std::collections::{BTreeMap, VecDeque};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use symphony_core::domain::{
    smooth_tok_per_sec, AndroidAcceleratorPreference, FlashAttentionMode, GpuOffloadMode,
    InferenceBackend, InstalledModel, KvCacheQuant, SpeculativeDecodingMode, ThinkingLevel,
};
use symphony_core::{Result, SymphonyError};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};

use crate::jni_backend::InProcessLlamaEngine;
use crate::tool_parser::{
    parse_xml_tool_calls, AgentChatMessage, ContentPart, MessageContent, ToolCallRequest,
    MALFORMED_TOOL_ARGS_ERROR_KEY,
};

/// Operational state of the local `llama-server` child process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupervisorState {
    Stopped,
    Starting,
    Ready,
    Error,
}

/// Snapshot of the supervised `llama-server` instance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SupervisorStatus {
    pub state: SupervisorState,
    pub loaded_model_id: Option<String>,
    pub loaded_model_name: Option<String>,
    pub endpoint: Option<String>,
    pub pid: Option<u32>,
    pub backend: InferenceBackend,
    pub context_length: Option<u32>,
    pub last_tok_per_sec: Option<f32>,
    pub last_error: Option<String>,
    #[serde(default)]
    pub supports_vision: bool,
    #[serde(default)]
    pub supports_audio: bool,
    /// Probed or catalog-seeded natively supported non-`Auto` thinking levels for the loaded model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_levels: Option<Vec<ThinkingLevel>>,
    /// Human-readable effective launch command (`llama-server`) or resolved engine config (`LiteRT-LM`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_launch_command: Option<String>,
}

impl SupervisorStatus {
    pub fn stopped(backend: InferenceBackend) -> Self {
        Self {
            state: SupervisorState::Stopped,
            loaded_model_id: None,
            loaded_model_name: None,
            endpoint: None,
            pid: None,
            backend,
            context_length: None,
            last_tok_per_sec: None,
            last_error: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: None,
            effective_launch_command: None,
        }
    }
}

/// Single chat message formatted for `llama-server` `/v1/chat/completions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessageInput {
    pub role: String,
    pub content: MessageContent,
}

impl ChatMessageInput {
    pub fn text(role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: MessageContent::Text(content.into()),
        }
    }
}

/// Hardware- and workload-aware launch tuning passed to `llama-server` or `LiteRT-LM`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlamaLaunchTuning {
    /// Optional `--cache-ram` ceiling in MiB.
    pub cache_ram_mib: Option<u32>,
    /// Physical micro-batch size (`--ubatch-size`). `None` uses `1024` on GPU backends and
    /// `llama-server`'s default (`512`) on `CpuNeon`.
    pub ubatch_size: Option<u32>,
    /// When `true` and the model supports SSD PLE/Engram offload (`per_layer_token_embd`),
    /// stream `per_layer_token_embd` lazily via CPU/mmap instead of pinning it in GPU memory.
    pub ssd_ple_offload: bool,
    /// When `true` and an `--mmproj` file is loaded, pass `--no-mmproj-offload` so the vision
    /// projector stays in host RAM instead of crowding LLM layers out of constrained VRAM.
    pub no_mmproj_offload: bool,
    /// When `true` and the model has an on-disk `--mmproj` file, pass `--mmproj` to
    /// `llama-server`. Defaults to `false` so text-only sessions save 0.6–2 GB RAM/VRAM and
    /// keep `--cache-reuse 256` active; [`LlamaServerSupervisor`] transparently hot-reloads with
    /// `load_mmproj = true` on the first turn containing image/audio media.
    pub load_mmproj: bool,
    /// KV-cache quantization profile (`Balanced`: `q8_0`/`q4_0`, `Compact`: `q4_0`/`q4_0`).
    pub kv_cache_quant: KvCacheQuant,
    /// Desktop GPU offload policy (`-ngl`).
    pub gpu_offload: GpuOffloadMode,
    /// Optional explicit CPU thread cap (`--threads` on desktop, XNNPACK threads on Android).
    pub cpu_threads: Option<u32>,
    /// Desktop Flash Attention mode (`--flash-attn`).
    pub flash_attention: FlashAttentionMode,
    /// Desktop speculative decoding mode (`--spec-type`).
    pub speculative_decoding: SpeculativeDecodingMode,
    /// Validated user-supplied extra CLI arguments appended to `llama-server`.
    pub extra_args: Vec<String>,
    /// Android `LiteRT-LM` accelerator preference.
    pub android_accelerator: AndroidAcceleratorPreference,
}

impl Default for LlamaLaunchTuning {
    fn default() -> Self {
        Self {
            cache_ram_mib: None,
            ubatch_size: None,
            ssd_ple_offload: true,
            no_mmproj_offload: false,
            load_mmproj: false,
            kv_cache_quant: KvCacheQuant::Balanced,
            gpu_offload: GpuOffloadMode::Auto,
            cpu_threads: None,
            flash_attention: FlashAttentionMode::Auto,
            speculative_decoding: SpeculativeDecodingMode::Auto,
            extra_args: Vec::new(),
            android_accelerator: AndroidAcceleratorPreference::Auto,
        }
    }
}

/// Optional parameters controlling a chat completion / inference turn.
#[derive(Debug, Clone, Default)]
pub struct ChatCompletionOptions {
    pub model_id_hint: Option<String>,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
    pub thinking_level: Option<ThinkingLevel>,
    /// Optional cap on reasoning/thought tokens before forcing a transition to the visible answer
    /// (applied natively on Android NDK/JNI and via `reasoning_budget` on `llama-server`).
    pub thought_budget_tokens: Option<u32>,
    /// Explicit `cache_prompt` override for `llama-server` (`/v1/chat/completions`).
    /// Set `Some(false)` for one-shot auxiliary prompts (e.g. title summarization) so they never
    /// evict the active conversation's KV cache.
    pub cache_prompt: Option<bool>,
    pub cancel_token: Option<CancellationToken>,
}

impl ChatCompletionOptions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_model_hint(mut self, model_id_hint: Option<String>) -> Self {
        self.model_id_hint = model_id_hint;
        self
    }

    pub fn with_temperature(mut self, temperature: Option<f32>) -> Self {
        self.temperature = temperature;
        self
    }

    pub fn with_max_tokens(mut self, max_tokens: Option<u32>) -> Self {
        self.max_tokens = max_tokens;
        self
    }

    pub fn with_thinking(mut self, thinking_level: Option<ThinkingLevel>) -> Self {
        self.thinking_level = thinking_level;
        self
    }

    pub fn with_thought_budget(mut self, thought_budget_tokens: Option<u32>) -> Self {
        self.thought_budget_tokens = thought_budget_tokens;
        self
    }

    pub fn with_cache_prompt(mut self, cache_prompt: bool) -> Self {
        self.cache_prompt = Some(cache_prompt);
        self
    }

    pub fn with_cache_prompt_opt(mut self, cache_prompt: Option<bool>) -> Self {
        self.cache_prompt = cache_prompt;
        self
    }

    pub fn with_cancel(mut self, cancel_token: Option<CancellationToken>) -> Self {
        self.cancel_token = cancel_token;
        self
    }
}

/// Completed assistant response along with token throughput and prefill telemetry.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChatCompletionOutput {
    pub content: String,
    pub tokens_generated: u32,
    pub tok_per_sec: f32,
    pub model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_prompt_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefill_ms: Option<u64>,
    #[serde(default)]
    pub truncated: bool,
}

/// Completed assistant response supporting native OpenAI `tool_calls` and XML fallback tool calls.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolChatCompletionOutput {
    pub content: String,
    #[serde(default)]
    pub tool_calls: Vec<ToolCallRequest>,
    pub tokens_generated: u32,
    pub tok_per_sec: f32,
    pub model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_prompt_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefill_ms: Option<u64>,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Clone)]
struct LoadedServerSpec {
    llama_server_bin: PathBuf,
    backend: InferenceBackend,
    model: InstalledModel,
    context_override: Option<u32>,
    tuning: LlamaLaunchTuning,
    mmproj_loaded: bool,
}

struct RunningProcess {
    child: Child,
    port: u16,
    model_id: String,
    model_name: String,
    context_length: u32,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    spec: LoadedServerSpec,
}

/// Supervises a child `llama-server` process (Metal on macOS, CUDA/Vulkan on Linux) or an
/// in-process NDK/JNI `llama.cpp` engine (`libsymphony_llama_jni.so` on Android `arm64-v8a`)
/// with health-check readiness, crash recovery diagnostics, `<500ms` eviction, thermal pacing, and SSE streaming.
#[derive(Clone)]
pub struct LlamaServerSupervisor {
    proc_lock: Arc<tokio::sync::Mutex<Option<RunningProcess>>>,
    load_lock: Arc<tokio::sync::Mutex<()>>,
    generation_lock: Arc<tokio::sync::Mutex<()>>,
    status_snapshot: Arc<Mutex<SupervisorStatus>>,
    active_generation_cancel: Arc<Mutex<Option<CancellationToken>>>,
    throttle_rate_tps: Arc<Mutex<Option<f32>>>,
    embedded_jni: Option<InProcessLlamaEngine>,
    http_client: reqwest::Client,
    startup_timeout: Duration,
    pid_file: Option<PathBuf>,
}

impl LlamaServerSupervisor {
    pub fn new(default_backend: InferenceBackend) -> Result<Self> {
        let http_client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .build()
            .map_err(|e| SymphonyError::Network(e.to_string()))?;

        Ok(Self {
            proc_lock: Arc::new(tokio::sync::Mutex::new(None)),
            load_lock: Arc::new(tokio::sync::Mutex::new(())),
            generation_lock: Arc::new(tokio::sync::Mutex::new(())),
            status_snapshot: Arc::new(Mutex::new(SupervisorStatus::stopped(default_backend))),
            active_generation_cancel: Arc::new(Mutex::new(None)),
            throttle_rate_tps: Arc::new(Mutex::new(None)),
            embedded_jni: None,
            http_client,
            startup_timeout: Duration::from_secs(90),
            pid_file: None,
        })
    }

    pub fn with_pid_file(mut self, path: PathBuf) -> Self {
        self.pid_file = Some(path);
        self
    }

    /// Terminates any orphaned `llama-server` process recorded in `pid_file` from a prior crashed
    /// or forcibly killed run, verifying the PID still belongs to `llama-server` before signaling.
    pub fn reap_stale_pid_file(pid_file: &Path) {
        let Ok(raw) = std::fs::read_to_string(pid_file) else {
            return;
        };
        let _ = std::fs::remove_file(pid_file);
        let Ok(pid) = raw.trim().parse::<u32>() else {
            return;
        };
        if pid <= 1 {
            return;
        }
        #[cfg(unix)]
        {
            let is_llama = std::process::Command::new("ps")
                .args(["-p", &pid.to_string(), "-o", "args="])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).to_ascii_lowercase())
                .is_some_and(|cmd| cmd.contains("llama-server"));
            if !is_llama {
                return;
            }
            warn!(
                pid,
                "reaping orphaned llama-server process from previous run"
            );
            let _ = std::process::Command::new("kill")
                .args(["-TERM", &pid.to_string()])
                .status();
            std::thread::sleep(Duration::from_millis(200));
            let still_alive = std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .status()
                .is_ok_and(|s| s.success());
            if still_alive {
                let _ = std::process::Command::new("kill")
                    .args(["-KILL", &pid.to_string()])
                    .status();
            }
        }
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/F"])
                .status();
        }
    }

    fn write_pid_file(&self, pid: Option<u32>) {
        if let (Some(ref path), Some(pid)) = (&self.pid_file, pid) {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(path, pid.to_string());
        }
    }

    fn remove_pid_file(&self) {
        if let Some(ref path) = self.pid_file {
            let _ = std::fs::remove_file(path);
        }
    }

    pub fn with_embedded_jni(mut self, engine: InProcessLlamaEngine) -> Self {
        self.embedded_jni = Some(engine);
        self
    }

    pub fn embedded_jni(&self) -> Option<&InProcessLlamaEngine> {
        self.embedded_jni.as_ref()
    }

    pub fn set_thermal_throttle_tps(&self, target_tps: Option<f32>) {
        let clamped = target_tps.filter(|&v| v.is_finite() && v > 0.5);
        if let Ok(mut guard) = self.throttle_rate_tps.lock() {
            *guard = clamped;
        }
        if let Some(ref jni) = self.embedded_jni {
            jni.set_thermal_throttle_tps(clamped);
        }
    }

    pub fn current_thermal_throttle_tps(&self) -> Option<f32> {
        self.throttle_rate_tps.lock().ok().and_then(|g| *g)
    }

    pub fn with_startup_timeout(mut self, timeout: Duration) -> Self {
        self.startup_timeout = timeout;
        self
    }

    /// Returns the latest status snapshot, refreshing crash state if the child exited unexpectedly.
    pub async fn status(&self) -> SupervisorStatus {
        if let Some(ref jni) = self.embedded_jni {
            return jni.status();
        }
        let mut guard = self.proc_lock.lock().await;
        if let Some(proc_state) = guard.as_mut() {
            if let Ok(Some(exit_status)) = proc_state.child.try_wait() {
                let tail = join_stderr_tail(&proc_state.stderr_tail);
                let msg = if tail.is_empty() {
                    format!("llama-server exited unexpectedly with {exit_status}")
                } else {
                    format!("llama-server exited ({exit_status}): {tail}")
                };
                error!(model_id = %proc_state.model_id, "{msg}");
                *guard = None;
                self.mutate_status(|s| {
                    s.state = SupervisorState::Error;
                    s.pid = None;
                    s.endpoint = None;
                    s.last_error = Some(msg);
                });
            }
        }
        self.status_snapshot_sync()
    }

    pub fn status_snapshot_sync(&self) -> SupervisorStatus {
        if let Some(ref jni) = self.embedded_jni {
            return jni.status();
        }
        self.status_snapshot
            .lock()
            .map(|s| s.clone())
            .unwrap_or_else(|_| SupervisorStatus::stopped(InferenceBackend::Metal))
    }

    /// Returns `true` when a completion request currently holds the local inference lock.
    pub fn is_generation_in_flight(&self) -> bool {
        if let Some(ref jni) = self.embedded_jni {
            return jni.is_generation_in_flight();
        }
        self.generation_lock.try_lock().is_err()
    }

    /// Cancels any in-flight `/v1/chat/completions` or NDK/JNI token stream immediately.
    pub fn abort_active_generation(&self) -> bool {
        if let Some(ref jni) = self.embedded_jni {
            return jni.abort_active_generation();
        }
        if let Ok(mut guard) = self.active_generation_cancel.lock() {
            if let Some(token) = guard.take() {
                token.cancel();
                return true;
            }
        }
        false
    }

    /// Spawns (or hot-swaps) `llama-server` (or loads via NDK/JNI on Android) for `model`.
    pub async fn load_model(
        &self,
        llama_server_bin: &Path,
        backend: InferenceBackend,
        model: &InstalledModel,
        context_override: Option<u32>,
    ) -> Result<SupervisorStatus> {
        self.load_model_with_cache_ram(llama_server_bin, backend, model, context_override, None)
            .await
    }

    /// Spawns (or hot-swaps) `llama-server` (or loads via NDK/JNI on Android) for `model` with an
    /// optional hardware-sized `--cache-ram` ceiling (in MiB).
    pub async fn load_model_with_cache_ram(
        &self,
        llama_server_bin: &Path,
        backend: InferenceBackend,
        model: &InstalledModel,
        context_override: Option<u32>,
        cache_ram_mib: Option<u32>,
    ) -> Result<SupervisorStatus> {
        self.load_model_with_tuning(
            llama_server_bin,
            backend,
            model,
            context_override,
            LlamaLaunchTuning {
                cache_ram_mib,
                ..LlamaLaunchTuning::default()
            },
        )
        .await
    }

    /// Spawns (or hot-swaps) `llama-server` (or loads via NDK/JNI on Android) for `model` with
    /// explicit hardware-aware launch tuning.
    pub async fn load_model_with_tuning(
        &self,
        llama_server_bin: &Path,
        backend: InferenceBackend,
        model: &InstalledModel,
        context_override: Option<u32>,
        tuning: LlamaLaunchTuning,
    ) -> Result<SupervisorStatus> {
        self.load_model_inner(
            llama_server_bin,
            backend,
            model,
            context_override,
            tuning,
            false,
        )
        .await
    }

    /// Loads `model` only if no model is currently `Ready` once `load_lock` is acquired.
    /// Used by background warm-up and default `ensure_model_ready(None)` so a racing load of a
    /// different explicitly requested model is never unloaded and replaced.
    pub async fn load_model_if_unloaded(
        &self,
        llama_server_bin: &Path,
        backend: InferenceBackend,
        model: &InstalledModel,
        context_override: Option<u32>,
        cache_ram_mib: Option<u32>,
    ) -> Result<SupervisorStatus> {
        self.load_model_if_unloaded_with_tuning(
            llama_server_bin,
            backend,
            model,
            context_override,
            LlamaLaunchTuning {
                cache_ram_mib,
                ..LlamaLaunchTuning::default()
            },
        )
        .await
    }

    /// Loads `model` with explicit hardware-aware tuning only if no model is currently `Ready`
    /// once `load_lock` is acquired.
    pub async fn load_model_if_unloaded_with_tuning(
        &self,
        llama_server_bin: &Path,
        backend: InferenceBackend,
        model: &InstalledModel,
        context_override: Option<u32>,
        tuning: LlamaLaunchTuning,
    ) -> Result<SupervisorStatus> {
        self.load_model_inner(
            llama_server_bin,
            backend,
            model,
            context_override,
            tuning,
            true,
        )
        .await
    }

    async fn load_model_inner(
        &self,
        llama_server_bin: &Path,
        backend: InferenceBackend,
        model: &InstalledModel,
        context_override: Option<u32>,
        tuning: LlamaLaunchTuning,
        only_if_unloaded: bool,
    ) -> Result<SupervisorStatus> {
        if let Some(ref jni) = self.embedded_jni {
            let _load_guard = self.load_lock.lock().await;
            if only_if_unloaded {
                let current = jni.status();
                if current.state == SupervisorState::Ready {
                    return Ok(current);
                }
            }
            return jni
                .load_model_with_options(
                    model,
                    context_override,
                    tuning.android_accelerator,
                    tuning.cpu_threads,
                )
                .await;
        }
        if !llama_server_bin.is_file() {
            return Err(SymphonyError::NotFound(format!(
                "llama-server executable not found at {}",
                llama_server_bin.display()
            )));
        }
        let model_path = Path::new(&model.file_path);
        if !model_path.is_file() {
            return Err(SymphonyError::NotFound(format!(
                "GGUF model file missing on disk: {}",
                model.file_path
            )));
        }

        // Serialize concurrent `load_model` / `ensure_model_ready` calls so two callers racing during
        // cold start never kill each other's `llama-server` mid-boot; the second caller reuses the
        // ready process as soon as the first finishes.
        let _load_guard = self.load_lock.lock().await;

        let ctx_len = context_override
            .unwrap_or(model.recommended_context)
            .clamp(2_048, 262_144);

        // If the exact model is already loaded and healthy (or any model is ready for a
        // non-destructive warm-up / default ensure), reuse the warm process unless the caller
        // explicitly requested `--mmproj`, a different context length, or a different KV-cache
        // quantization profile.
        {
            let current = self.status().await;
            let (already_loaded_mmproj, same_tuning, same_bin) = {
                let guard = self.proc_lock.lock().await;
                (
                    guard.as_ref().is_some_and(|p| p.spec.mmproj_loaded),
                    guard.as_ref().is_some_and(|p| {
                        let mut prev = p.spec.tuning.clone();
                        prev.load_mmproj = tuning.load_mmproj;
                        prev == tuning
                    }),
                    guard
                        .as_ref()
                        .is_some_and(|p| p.spec.llama_server_bin == llama_server_bin),
                )
            };
            let needs_mmproj_upgrade = tuning.load_mmproj
                && !already_loaded_mmproj
                && model
                    .mmproj_path
                    .as_deref()
                    .map(Path::new)
                    .is_some_and(Path::is_file);
            let same_model_and_config = current.loaded_model_id.as_deref()
                == Some(model.model_id.as_str())
                && current.context_length == Some(ctx_len)
                && same_tuning
                && same_bin;
            if current.state == SupervisorState::Ready
                && !needs_mmproj_upgrade
                && (only_if_unloaded || same_model_and_config)
            {
                return Ok(current);
            }
        }

        self.unload_model().await?;

        let port = allocate_loopback_port()?;
        let endpoint = format!("http://127.0.0.1:{port}");
        let gpu_layers: String = match tuning.gpu_offload {
            GpuOffloadMode::CpuOnly => "0".to_string(),
            GpuOffloadMode::Custom { layers } => layers.min(999).to_string(),
            GpuOffloadMode::Auto => match backend {
                // Use `auto` on GPU backends so `llama-server`'s built-in `--fit` can offload all
                // layers when they fit and gracefully spill overflow layers if VRAM + compute buffers
                // are tight (passing an explicit integer like `999` disables `--fit`).
                InferenceBackend::Metal
                | InferenceBackend::Cuda
                | InferenceBackend::Vulkan
                | InferenceBackend::Npu => "auto".to_string(),
                InferenceBackend::CpuNeon => "0".to_string(),
            },
        };
        let effective_cpu_only = backend == InferenceBackend::CpuNeon
            || matches!(tuning.gpu_offload, GpuOffloadMode::CpuOnly);

        let available_mmproj = model
            .mmproj_path
            .as_deref()
            .map(Path::new)
            .filter(|p| p.is_file())
            .map(Path::to_path_buf);
        let active_mmproj = if tuning.load_mmproj {
            available_mmproj.clone()
        } else {
            None
        };
        // Report vision/audio capability whenever a valid projector is present on disk so UI
        // attachment pickers and LAN peer routing stay enabled even while `--mmproj` is deferred.
        let supports_vision = available_mmproj.is_some() && model.supports_vision;
        let supports_audio = available_mmproj.is_some() && model.supports_audio;

        self.mutate_status(|s| {
            s.state = SupervisorState::Starting;
            s.backend = backend;
            s.loaded_model_id = Some(model.model_id.clone());
            s.loaded_model_name = Some(model.display_name.clone());
            s.endpoint = Some(endpoint.clone());
            s.context_length = Some(ctx_len);
            s.last_error = None;
            s.supports_vision = supports_vision;
            s.supports_audio = supports_audio;
            s.thinking_levels = model.thinking_levels.clone();
        });

        let mut launch_args: Vec<String> = vec![
            "--model".into(),
            model.file_path.clone(),
            "--host".into(),
            "127.0.0.1".into(),
            "--port".into(),
            port.to_string(),
            "--ctx-size".into(),
            ctx_len.to_string(),
            "--parallel".into(),
            "1".into(),
            "-ngl".into(),
            gpu_layers,
            "--flash-attn".into(),
            tuning.flash_attention.as_cli_value().into(),
            "--cache-type-k".into(),
            tuning.kv_cache_quant.cache_type_k().into(),
            "--cache-type-v".into(),
            tuning.kv_cache_quant.cache_type_v().into(),
            "--no-webui".into(),
            "--no-warmup".into(),
            "--jinja".into(),
        ];

        let effective_ubatch = tuning
            .ubatch_size
            .or_else(|| (!effective_cpu_only).then_some(1_024));
        if let Some(ubatch) = effective_ubatch {
            launch_args.push("--ubatch-size".into());
            launch_args.push(ubatch.to_string());
        }

        if let Some(ref mmproj) = active_mmproj {
            launch_args.push("--mmproj".into());
            launch_args.push(mmproj.to_string_lossy().into_owned());
            if tuning.no_mmproj_offload {
                launch_args.push("--no-mmproj-offload".into());
            }
        } else {
            // Enable KV-shift chunk reuse for text-only models so mechanical compaction or minor
            // mid-prompt edits can salvage matching KV suffixes (`llama-server` auto-disables this
            // cleanly on architectures whose memory cannot shift, e.g. SWA/recurrent layers).
            launch_args.push("--cache-reuse".into());
            launch_args.push("256".into());
        }

        if let Some(cache_ram) = tuning.cache_ram_mib {
            launch_args.push("--cache-ram".into());
            launch_args.push(cache_ram.to_string());
        }

        // Models with large Per-Layer Embeddings (PLE) / N-gram Engram lookup tables
        // (Qwen4 MoE ~20.5B engram shard; Gemma 4 E2B/E4B ~1.3–1.6 GB PLE table) keep
        // `per_layer_token_embd` CPU/mmap-mapped and lazy-streamed from SSD when the full
        // model does not comfortably fit in usable GPU/unified memory.
        if tuning.ssd_ple_offload && supports_ssd_ple_offload(&model.model_id, &model.file_path) {
            launch_args.extend([
                "--load-mode".into(),
                "mmap".into(),
                "--lazy-mode".into(),
                "on".into(),
                "-ot".into(),
                "per_layer_token_embd=CPU".into(),
            ]);
        }

        // Zero-download speculative decoding on GPU backends:
        // - Models with an embedded Multi-Token Prediction (MTP) head (e.g. Qwen4-35B-A3B)
        //   use `draft-mtp` (~1.4x–2x decode throughput).
        // - Other models use `ngram-mod` to draft repeated code/tool tokens from prompt context
        //   with zero extra weights (`llama-server` auto-skips if unsupported by the model).
        if !effective_cpu_only && tuning.speculative_decoding == SpeculativeDecodingMode::Auto {
            if supports_bundled_mtp(&model.model_id, &model.file_path) {
                launch_args.extend([
                    "--spec-type".into(),
                    "draft-mtp".into(),
                    "--spec-draft-n-max".into(),
                    "2".into(),
                ]);
            } else {
                launch_args.extend(["--spec-type".into(), "ngram-mod".into()]);
            }
        }

        if let Some(threads) = tuning.cpu_threads.filter(|&t| t > 0) {
            launch_args.push("--threads".into());
            launch_args.push(threads.clamp(1, 64).to_string());
        } else if effective_cpu_only {
            let neon_threads = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .clamp(1, 16);
            launch_args.push("--threads".into());
            launch_args.push(neon_threads.to_string());
        }

        for extra in &tuning.extra_args {
            let trimmed = extra.trim();
            if !trimmed.is_empty() {
                launch_args.push(trimmed.to_string());
            }
        }

        let effective_cmd_preview = format!(
            "{} {}",
            llama_server_bin.display(),
            launch_args
                .iter()
                .map(|a| {
                    if a.contains(' ') {
                        format!("\"{a}\"")
                    } else {
                        a.clone()
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        );

        let mut cmd = Command::new(llama_server_bin);
        cmd.args(&launch_args);

        self.mutate_status(|s| {
            s.effective_launch_command = Some(effective_cmd_preview);
        });

        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        #[cfg(target_os = "linux")]
        unsafe {
            cmd.pre_exec(|| {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }

        let mut child = cmd.spawn().map_err(|e| {
            let err_msg = format!("failed spawning llama-server: {e}");
            error!(model_id = %model.model_id, "{err_msg}");
            self.mutate_status(|s| {
                s.state = SupervisorState::Error;
                s.last_error = Some(err_msg.clone());
            });
            SymphonyError::Inference(err_msg)
        })?;

        let pid = child.id();
        self.write_pid_file(pid);
        let stderr_tail: Arc<Mutex<VecDeque<String>>> =
            Arc::new(Mutex::new(VecDeque::with_capacity(40)));
        if let Some(stderr) = child.stderr.take() {
            let tail_clone = stderr_tail.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Ok(mut buf) = tail_clone.lock() {
                        if buf.len() >= 40 {
                            buf.pop_front();
                        }
                        buf.push_back(line);
                    }
                }
            });
        }

        self.mutate_status(|s| {
            s.pid = pid;
        });

        {
            let mut guard = self.proc_lock.lock().await;
            *guard = Some(RunningProcess {
                child,
                port,
                model_id: model.model_id.clone(),
                model_name: model.display_name.clone(),
                context_length: ctx_len,
                stderr_tail: stderr_tail.clone(),
                spec: LoadedServerSpec {
                    llama_server_bin: llama_server_bin.to_path_buf(),
                    backend,
                    model: model.clone(),
                    context_override,
                    tuning,
                    mmproj_loaded: active_mmproj.is_some(),
                },
            });
        }

        // Poll `/health` until `200 OK` or early process exit / timeout.
        let health_url = format!("{endpoint}/health");
        let deadline = Instant::now() + self.startup_timeout;

        loop {
            {
                let mut guard = self.proc_lock.lock().await;
                if let Some(proc_state) = guard.as_mut() {
                    if let Ok(Some(exit)) = proc_state.child.try_wait() {
                        let tail = join_stderr_tail(&proc_state.stderr_tail);
                        let err_msg =
                            format!("llama-server exited during model startup ({exit}): {tail}");
                        error!(model_id = %model.model_id, "{err_msg}");
                        *guard = None;
                        self.mutate_status(|s| {
                            s.state = SupervisorState::Error;
                            s.pid = None;
                            s.endpoint = None;
                            s.last_error = Some(err_msg.clone());
                        });
                        return Err(SymphonyError::Inference(err_msg));
                    }
                } else {
                    return Err(SymphonyError::Inference(
                        "llama-server process was stopped while starting".into(),
                    ));
                }
            }

            if let Ok(resp) = self
                .http_client
                .get(&health_url)
                .timeout(Duration::from_millis(600))
                .send()
                .await
            {
                if resp.status().is_success() {
                    let probed_thinking = self.probe_thinking_levels(&endpoint).await;
                    self.mutate_status(|s| {
                        s.state = SupervisorState::Ready;
                        s.last_tok_per_sec = model.bench_tok_per_sec.or(s.last_tok_per_sec);
                        s.last_error = None;
                        if let Some(levels) = probed_thinking {
                            s.thinking_levels = Some(levels);
                        }
                    });
                    info!(
                        model_id = %model.model_id,
                        endpoint = %endpoint,
                        ?backend,
                        "llama-server ready"
                    );
                    return Ok(self.status_snapshot_sync());
                }
            }

            if Instant::now() >= deadline {
                let tail = join_stderr_tail(&stderr_tail);
                let _ = self.unload_model().await;
                let err_msg =
                    format!("timed out waiting for llama-server /health readiness ({tail})");
                error!(model_id = %model.model_id, "{err_msg}");
                self.mutate_status(|s| {
                    s.state = SupervisorState::Error;
                    s.last_error = Some(err_msg.clone());
                });
                return Err(SymphonyError::Inference(err_msg));
            }

            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    }

    /// Stops `llama-server` (or unloads NDK/JNI weights) and releases RAM/VRAM within `<500ms`.
    /// Queries `GET {endpoint}/props` on a ready `llama-server` to detect the loaded model's
    /// native thinking/reasoning capabilities from `chat_template_caps` and `chat_template`.
    async fn probe_thinking_levels(&self, endpoint: &str) -> Option<Vec<ThinkingLevel>> {
        let props_url = format!("{endpoint}/props");
        let resp = self
            .http_client
            .get(&props_url)
            .timeout(Duration::from_millis(1500))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let body: serde_json::Value = resp.json().await.ok()?;
        parse_thinking_levels_from_props(&body)
    }

    pub async fn unload_model(&self) -> Result<SupervisorStatus> {
        if let Some(ref jni) = self.embedded_jni {
            return jni.unload_model().await;
        }
        self.abort_active_generation();
        let running = {
            let mut guard = self.proc_lock.lock().await;
            guard.take()
        };

        if let Some(mut proc_state) = running {
            #[cfg(unix)]
            if let Some(pid) = proc_state.child.id() {
                let _ = std::process::Command::new("kill")
                    .args(["-TERM", &pid.to_string()])
                    .status();
            }

            let graceful =
                tokio::time::timeout(Duration::from_millis(250), proc_state.child.wait()).await;

            if graceful.is_err() {
                warn!(
                    model_id = %proc_state.model_id,
                    port = proc_state.port,
                    "llama-server exceeded 250ms SIGTERM grace; sending SIGKILL"
                );
                let _ = proc_state.child.kill().await;
                let _ = proc_state.child.wait().await;
            }
            let _ = (&proc_state.model_name, proc_state.context_length);
        }

        self.remove_pid_file();
        self.mutate_status(|s| {
            s.state = SupervisorState::Stopped;
            s.loaded_model_id = None;
            s.loaded_model_name = None;
            s.endpoint = None;
            s.pid = None;
            s.context_length = None;
            s.last_error = None;
            s.supports_vision = false;
            s.supports_audio = false;
            s.thinking_levels = None;
            s.effective_launch_command = None;
        });

        Ok(self.status_snapshot_sync())
    }

    /// If `needs_media` is `true` and the currently running `llama-server` was started text-only
    /// despite the loaded model having an on-disk `--mmproj`, transparently hot-reloads the same
    /// model with `load_mmproj = true`.
    async fn ensure_mmproj_loaded_if_needed(&self, needs_media: bool) -> Result<()> {
        if !needs_media {
            return Ok(());
        }
        let upgrade_spec = {
            let guard = self.proc_lock.lock().await;
            guard.as_ref().and_then(|proc_state| {
                if proc_state.spec.mmproj_loaded {
                    return None;
                }
                let has_mmproj_file = proc_state
                    .spec
                    .model
                    .mmproj_path
                    .as_deref()
                    .map(Path::new)
                    .is_some_and(Path::is_file);
                if has_mmproj_file {
                    Some(proc_state.spec.clone())
                } else {
                    None
                }
            })
        };
        if let Some(mut spec) = upgrade_spec {
            info!(
                model_id = %spec.model.model_id,
                "lazily reloading llama-server with --mmproj for multimodal turn"
            );
            spec.tuning.load_mmproj = true;
            self.load_model_inner(
                &spec.llama_server_bin,
                spec.backend,
                &spec.model,
                spec.context_override,
                spec.tuning,
                false,
            )
            .await?;
        }
        Ok(())
    }

    /// Streams chat completion tokens from `llama-server` (`/v1/chat/completions`),
    /// honoring optional `temperature`, `max_tokens`, `thinking_level`, and `<500ms` preemption `cancel_token`.
    pub async fn stream_chat_completion<F>(
        &self,
        messages: &[ChatMessageInput],
        opts: ChatCompletionOptions,
        on_delta: F,
    ) -> Result<ChatCompletionOutput>
    where
        F: FnMut(&str) + Send,
    {
        self.stream_chat_completion_inner(
            messages,
            opts.temperature,
            opts.max_tokens,
            opts.thinking_level,
            opts.thought_budget_tokens,
            opts.cache_prompt,
            opts.cancel_token,
            on_delta,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn stream_chat_completion_inner<F>(
        &self,
        messages: &[ChatMessageInput],
        temperature: Option<f32>,
        max_tokens: Option<u32>,
        thinking_level: Option<ThinkingLevel>,
        thought_budget_tokens: Option<u32>,
        cache_prompt: Option<bool>,
        external_cancel: Option<CancellationToken>,
        mut on_delta: F,
    ) -> Result<ChatCompletionOutput>
    where
        F: FnMut(&str) + Send,
    {
        let throttle_tps = self.current_thermal_throttle_tps();
        if let Some(ref jni) = self.embedded_jni {
            return jni
                .stream_chat_completion_cancellable_with_options(
                    messages,
                    temperature,
                    max_tokens,
                    thinking_level,
                    thought_budget_tokens,
                    cache_prompt,
                    throttle_tps,
                    external_cancel,
                    on_delta,
                )
                .await;
        }
        // Serialize concurrent subtasks dispatched to the same single-slot local model while still
        // allowing `external_cancel` / `abort_active_generation()` to preempt immediately (<500ms).
        let ext_token = external_cancel.unwrap_or_default();
        let _gen_permit = tokio::select! {
            _ = ext_token.cancelled() => {
                let fallback_model_id = self
                    .status_snapshot_sync()
                    .loaded_model_id
                    .unwrap_or_else(|| "local-model".to_string());
                return Ok(ChatCompletionOutput {
                    model_id: fallback_model_id,
                    ..Default::default()
                });
            }
            permit = self.generation_lock.lock() => permit,
        };

        let needs_media = messages.iter().any(|m| m.content.has_media());
        if needs_media {
            tokio::select! {
                biased;
                _ = ext_token.cancelled() => {
                    let fallback_model_id = self
                        .status_snapshot_sync()
                        .loaded_model_id
                        .unwrap_or_else(|| "local-model".to_string());
                    return Ok(ChatCompletionOutput {
                        model_id: fallback_model_id,
                        ..Default::default()
                    });
                }
                res = self.ensure_mmproj_loaded_if_needed(true) => res?,
            }
        }

        let current = self.status().await;
        if current.state != SupervisorState::Ready {
            return Err(SymphonyError::Inference(
                "no local model is currently loaded in llama-server".into(),
            ));
        }
        let endpoint = current
            .endpoint
            .ok_or_else(|| SymphonyError::Inference("missing llama-server endpoint".into()))?;
        let model_id = current
            .loaded_model_id
            .unwrap_or_else(|| "local-model".to_string());

        let cancel_token = CancellationToken::new();
        if let Ok(mut guard) = self.active_generation_cancel.lock() {
            *guard = Some(cancel_token.clone());
        }

        let url = format!("{endpoint}/v1/chat/completions");
        let mut body = serde_json::json!({
            "model": model_id,
            "messages": messages,
            "stream": true,
            "stream_options": { "include_usage": true },
        });
        apply_sampling_preset(&mut body, &model_id, temperature, thinking_level, false);
        if let Some(limit) = max_tokens {
            if let Some(obj) = body.as_object_mut() {
                obj.insert("max_tokens".to_string(), serde_json::json!(limit));
            }
        }
        if let Some(cache) = cache_prompt {
            if let Some(obj) = body.as_object_mut() {
                obj.insert("cache_prompt".to_string(), serde_json::json!(cache));
            }
        }
        let supported_thinking = current.thinking_levels.as_deref();
        apply_thinking_level_for_model(&mut body, thinking_level, supported_thinking);
        apply_thought_budget_override(&mut body, thought_budget_tokens);

        let started = Instant::now();
        let send_fut = self.http_client.post(&url).json(&body).send();
        let resp_res = tokio::select! {
            _ = cancel_token.cancelled() => {
                if let Ok(mut guard) = self.active_generation_cancel.lock() {
                    *guard = None;
                }
                return Ok(ChatCompletionOutput {
                    model_id,
                    ..Default::default()
                });
            }
            _ = ext_token.cancelled() => {
                if let Ok(mut guard) = self.active_generation_cancel.lock() {
                    *guard = None;
                }
                return Ok(ChatCompletionOutput {
                    model_id,
                    ..Default::default()
                });
            }
            r = send_fut => r,
        };
        let resp = resp_res.map_err(|e| {
            let msg = format!("llama-server request failed: {e}");
            error!(model_id = %model_id, "{msg}");
            SymphonyError::Network(msg)
        })?;

        if !resp.status().is_success() {
            let status_code = resp.status().as_u16();
            let err_body = resp.text().await.unwrap_or_default();
            let msg = format!("llama-server HTTP {status_code}: {err_body}");
            error!(model_id = %model_id, status = status_code, "{msg}");
            return Err(SymphonyError::Inference(msg));
        }

        let mut full_content = String::new();
        let mut token_pieces: u32 = 0;
        let mut server_reported_tps: Option<f32> = None;
        let mut prompt_tokens: Option<u32> = None;
        let mut cached_prompt_tokens: Option<u32> = None;
        let mut prefill_ms: Option<u64> = None;
        let mut truncated = false;
        let mut sse_buffer = String::new();
        let mut reasoning_bridge = ReasoningStreamBridge::default();
        let mut byte_stream = resp.bytes_stream();

        loop {
            tokio::select! {
                _ = cancel_token.cancelled() => {
                    break;
                }
                _ = ext_token.cancelled() => {
                    break;
                }
                maybe_chunk = byte_stream.next() => {
                    match maybe_chunk {
                        Some(Ok(bytes)) => {
                            sse_buffer.push_str(&String::from_utf8_lossy(&bytes));
                            while let Some(newline_idx) = sse_buffer.find('\n') {
                                let line = sse_buffer[..newline_idx].trim().to_string();
                                sse_buffer.drain(..=newline_idx);
                                if line.is_empty() {
                                    continue;
                                }
                                if let Some(data_str) = line.strip_prefix("data:") {
                                    let payload = data_str.trim();
                                    if payload == "[DONE]" {
                                        continue;
                                    }
                                    if let Ok(json_val) = serde_json::from_str::<serde_json::Value>(payload) {
                                        if let Some(reasoning) = json_val
                                            .pointer("/choices/0/delta/reasoning_content")
                                            .and_then(|v| v.as_str())
                                        {
                                            if !reasoning.is_empty() {
                                                let emitted = reasoning_bridge.push_reasoning(reasoning);
                                                full_content.push_str(&emitted);
                                                token_pieces += 1;
                                                on_delta(&emitted);
                                                if let Some(cap_tps) = self.current_thermal_throttle_tps() {
                                                    let pace_dur = Duration::from_secs_f32((1.0 / cap_tps).clamp(0.005, 0.5));
                                                    tokio::select! {
                                                        _ = cancel_token.cancelled() => break,
                                                        _ = ext_token.cancelled() => break,
                                                        _ = tokio::time::sleep(pace_dur) => {}
                                                    }
                                                }
                                            }
                                        }
                                        if let Some(delta) = json_val
                                            .pointer("/choices/0/delta/content")
                                            .and_then(|v| v.as_str())
                                        {
                                            if !delta.is_empty() {
                                                let emitted = reasoning_bridge.push_content(delta);
                                                full_content.push_str(&emitted);
                                                token_pieces += 1;
                                                on_delta(&emitted);
                                                if let Some(cap_tps) = self.current_thermal_throttle_tps() {
                                                    let pace_dur = Duration::from_secs_f32((1.0 / cap_tps).clamp(0.005, 0.5));
                                                    tokio::select! {
                                                        _ = cancel_token.cancelled() => break,
                                                        _ = ext_token.cancelled() => break,
                                                        _ = tokio::time::sleep(pace_dur) => {}
                                                    }
                                                }
                                            }
                                        }
                                        if let Some(tps) = json_val
                                            .pointer("/timings/predicted_per_second")
                                            .and_then(|v| v.as_f64())
                                        {
                                            if tps > 0.0 {
                                                server_reported_tps = Some(tps as f32);
                                            }
                                        }
                                        if let Some(predicted_n) = json_val
                                            .pointer("/timings/predicted_n")
                                            .and_then(|v| v.as_u64())
                                        {
                                            if predicted_n > 0 {
                                                token_pieces = predicted_n as u32;
                                            }
                                        }
                                        if let Some(cache_n) = json_val
                                            .pointer("/timings/cache_n")
                                            .and_then(|v| v.as_u64())
                                        {
                                            let c = cache_n.min(u32::MAX as u64) as u32;
                                            cached_prompt_tokens = Some(
                                                cached_prompt_tokens.map_or(c, |prev| prev.max(c)),
                                            );
                                        }
                                        if let Some(total_prompt) =
                                            extract_total_prompt_tokens(&json_val)
                                        {
                                            prompt_tokens = Some(
                                                prompt_tokens
                                                    .map_or(total_prompt, |prev| prev.max(total_prompt)),
                                            );
                                        }
                                        if let Some(p_ms) = json_val
                                            .pointer("/timings/prompt_ms")
                                            .and_then(|v| v.as_f64())
                                        {
                                            if p_ms.is_finite() && p_ms > 0.0 {
                                                prefill_ms = Some(p_ms.round() as u64);
                                            }
                                        }
                                        if json_val
                                            .pointer("/choices/0/finish_reason")
                                            .and_then(|v| v.as_str())
                                            == Some("length")
                                        {
                                            truncated = true;
                                        }
                                    }
                                }
                            }
                        }
                        Some(Err(err)) => {
                            let msg = format!("SSE stream interrupted: {err}");
                            error!(model_id = %model_id, "{msg}");
                            return Err(SymphonyError::Network(msg));
                        }
                        None => break,
                    }
                }
            }
        }

        if let Some(closing) = reasoning_bridge.finish() {
            full_content.push_str(closing);
            on_delta(closing);
        }

        if let Ok(mut guard) = self.active_generation_cancel.lock() {
            *guard = None;
        }

        let elapsed_secs = started.elapsed().as_secs_f32().max(0.02);
        let estimated_tokens = token_pieces.max((full_content.len() as u32) / 4).max(1);
        let wall_tps = estimated_tokens as f32 / elapsed_secs;
        let active_cap = self.current_thermal_throttle_tps().or(throttle_tps);
        let tok_per_sec = if let Some(cap) = active_cap {
            wall_tps.min(cap)
        } else {
            server_reported_tps.unwrap_or(wall_tps)
        };

        if estimated_tokens > 0 && tok_per_sec > 0.0 {
            self.mutate_status(|s| {
                s.last_tok_per_sec = Some(smooth_tok_per_sec(s.last_tok_per_sec, tok_per_sec));
            });
        }

        if let Some(pt) = prompt_tokens.filter(|&p| p > 0) {
            let cached = cached_prompt_tokens.unwrap_or(0);
            let hit_pct = (cached as f64 / pt as f64) * 100.0;
            debug!(
                model_id = %model_id,
                prompt_tokens = pt,
                cached_prompt_tokens = cached,
                cache_hit_pct = format_args!("{hit_pct:.1}%"),
                prefill_ms = ?prefill_ms,
                "llama-server KV cache telemetry"
            );
        }

        Ok(ChatCompletionOutput {
            content: full_content,
            tokens_generated: estimated_tokens,
            tok_per_sec,
            model_id,
            prompt_tokens,
            cached_prompt_tokens,
            prefill_ms,
            truncated,
        })
    }

    /// Streams a chat completion with dual-mode tool calling:
    /// 1. Sends OpenAI-compatible `tools` JSON to `llama-server --jinja` and accumulates streamed `delta.tool_calls`.
    /// 2. Automatically falls back to parsing `<tool_call>` XML tags for 3B–8B local models or Android JNI.
    pub async fn stream_chat_completion_with_tools<F>(
        &self,
        messages: &[AgentChatMessage],
        tools: Option<&[serde_json::Value]>,
        opts: ChatCompletionOptions,
        mut on_delta: F,
    ) -> Result<ToolChatCompletionOutput>
    where
        F: FnMut(&str) + Send,
    {
        let temperature = opts.temperature;
        let max_tokens = opts.max_tokens;
        let thinking_level = opts.thinking_level;
        let thought_budget_tokens = opts.thought_budget_tokens;
        let cache_prompt = opts.cache_prompt;
        let external_cancel = opts.cancel_token;
        let throttle_tps = self.current_thermal_throttle_tps();
        if let Some(ref jni) = self.embedded_jni {
            let flat_msgs = flatten_messages_for_jni_with_xml_tools(messages, tools);
            let out = jni
                .stream_chat_completion_cancellable_with_options(
                    &flat_msgs,
                    temperature,
                    max_tokens,
                    thinking_level,
                    thought_budget_tokens,
                    cache_prompt,
                    throttle_tps,
                    external_cancel,
                    on_delta,
                )
                .await?;
            let tool_calls = parse_xml_tool_calls(&out.content);
            return Ok(ToolChatCompletionOutput {
                content: out.content,
                tool_calls,
                tokens_generated: out.tokens_generated,
                tok_per_sec: out.tok_per_sec,
                model_id: out.model_id,
                prompt_tokens: out.prompt_tokens,
                cached_prompt_tokens: out.cached_prompt_tokens,
                prefill_ms: out.prefill_ms,
                truncated: out.truncated,
            });
        }

        let ext_token = external_cancel.unwrap_or_default();
        let _gen_permit = tokio::select! {
            _ = ext_token.cancelled() => {
                let fallback_model_id = self
                    .status_snapshot_sync()
                    .loaded_model_id
                    .unwrap_or_else(|| "local-model".to_string());
                return Ok(ToolChatCompletionOutput {
                    model_id: fallback_model_id,
                    ..Default::default()
                });
            }
            permit = self.generation_lock.lock() => permit,
        };

        let needs_media = agent_messages_have_media(messages);
        if needs_media {
            tokio::select! {
                biased;
                _ = ext_token.cancelled() => {
                    let fallback_model_id = self
                        .status_snapshot_sync()
                        .loaded_model_id
                        .unwrap_or_else(|| "local-model".to_string());
                    return Ok(ToolChatCompletionOutput {
                        model_id: fallback_model_id,
                        ..Default::default()
                    });
                }
                res = self.ensure_mmproj_loaded_if_needed(true) => res?,
            }
        }

        let current = self.status().await;
        if current.state != SupervisorState::Ready {
            return Err(SymphonyError::Inference(
                "no local model is currently loaded in llama-server".into(),
            ));
        }
        let endpoint = current
            .endpoint
            .ok_or_else(|| SymphonyError::Inference("missing llama-server endpoint".into()))?;
        let model_id = current
            .loaded_model_id
            .unwrap_or_else(|| "local-model".to_string());

        let cancel_token = CancellationToken::new();
        if let Ok(mut guard) = self.active_generation_cancel.lock() {
            *guard = Some(cancel_token.clone());
        }

        let url = format!("{endpoint}/v1/chat/completions");
        let mut body = serde_json::json!({
            "model": model_id,
            "messages": messages,
            "stream": true,
            "stream_options": { "include_usage": true },
        });
        apply_sampling_preset(&mut body, &model_id, temperature, thinking_level, true);
        let effective_max_tokens =
            max_tokens.unwrap_or_else(|| default_tool_turn_max_tokens(current.context_length));
        if let Some(obj) = body.as_object_mut() {
            obj.insert(
                "max_tokens".to_string(),
                serde_json::json!(effective_max_tokens),
            );
            if let Some(cache) = cache_prompt {
                obj.insert("cache_prompt".to_string(), serde_json::json!(cache));
            }
        }
        if let Some(tool_defs) = tools {
            if !tool_defs.is_empty() {
                body["tools"] = serde_json::Value::Array(tool_defs.to_vec());
                body["tool_choice"] = serde_json::Value::String("auto".into());
            }
        }
        let supported_thinking = current.thinking_levels.as_deref();
        apply_thinking_level_for_model(&mut body, thinking_level, supported_thinking);
        apply_thought_budget_override(&mut body, thought_budget_tokens);

        let started = Instant::now();
        let send_fut = self.http_client.post(&url).json(&body).send();
        let resp_res = tokio::select! {
            _ = cancel_token.cancelled() => {
                if let Ok(mut guard) = self.active_generation_cancel.lock() {
                    *guard = None;
                }
                return Ok(ToolChatCompletionOutput {
                    model_id,
                    ..Default::default()
                });
            }
            _ = ext_token.cancelled() => {
                if let Ok(mut guard) = self.active_generation_cancel.lock() {
                    *guard = None;
                }
                return Ok(ToolChatCompletionOutput {
                    model_id,
                    ..Default::default()
                });
            }
            r = send_fut => r,
        };
        let resp = resp_res.map_err(|e| {
            let msg = format!("llama-server request failed: {e}");
            error!(model_id = %model_id, "{msg}");
            SymphonyError::Network(msg)
        })?;

        if !resp.status().is_success() {
            let status_code = resp.status().as_u16();
            let err_body = resp.text().await.unwrap_or_default();
            let msg = format!("llama-server HTTP {status_code}: {err_body}");
            error!(model_id = %model_id, status = status_code, "{msg}");
            return Err(SymphonyError::Inference(msg));
        }

        let mut full_content = String::new();
        let mut token_pieces: u32 = 0;
        let mut server_reported_tps: Option<f32> = None;
        let mut prompt_tokens: Option<u32> = None;
        let mut cached_prompt_tokens: Option<u32> = None;
        let mut prefill_ms: Option<u64> = None;
        let mut truncated = false;
        let mut sse_buffer = String::new();
        let mut reasoning_bridge = ReasoningStreamBridge::default();
        let mut byte_stream = resp.bytes_stream();
        // Accumulate chunked OpenAI `delta.tool_calls` by index:
        // (id, name, raw_args_json, aborted_reason, last_repeat_check_len)
        let mut partial_calls: BTreeMap<usize, (String, String, String, Option<String>, usize)> =
            BTreeMap::new();
        let mut last_content_repeat_check_len: usize = 0;
        let mut runaway_stream_aborted = false;

        'sse: loop {
            tokio::select! {
                _ = cancel_token.cancelled() => break,
                _ = ext_token.cancelled() => break,
                maybe_chunk = byte_stream.next() => {
                    match maybe_chunk {
                        Some(Ok(bytes)) => {
                            sse_buffer.push_str(&String::from_utf8_lossy(&bytes));
                            while let Some(newline_idx) = sse_buffer.find('\n') {
                                let line = sse_buffer[..newline_idx].trim().to_string();
                                sse_buffer.drain(..=newline_idx);
                                if line.is_empty() {
                                    continue;
                                }
                                if let Some(data_str) = line.strip_prefix("data:") {
                                    let payload = data_str.trim();
                                    if payload == "[DONE]" {
                                        continue;
                                    }
                                    if let Ok(json_val) = serde_json::from_str::<serde_json::Value>(payload) {
                                        if let Some(reasoning) = json_val
                                            .pointer("/choices/0/delta/reasoning_content")
                                            .and_then(|v| v.as_str())
                                        {
                                            if !reasoning.is_empty() {
                                                let emitted = reasoning_bridge.push_reasoning(reasoning);
                                                full_content.push_str(&emitted);
                                                token_pieces += 1;
                                                on_delta(&emitted);
                                                if let Some(cap_tps) = self.current_thermal_throttle_tps() {
                                                    let pace_dur = Duration::from_secs_f32((1.0 / cap_tps).clamp(0.005, 0.5));
                                                    tokio::select! {
                                                        _ = cancel_token.cancelled() => break 'sse,
                                                        _ = ext_token.cancelled() => break 'sse,
                                                        _ = tokio::time::sleep(pace_dur) => {}
                                                    }
                                                }
                                            }
                                        }
                                        if let Some(delta) = json_val
                                            .pointer("/choices/0/delta/content")
                                            .and_then(|v| v.as_str())
                                        {
                                            if !delta.is_empty() {
                                                let emitted = reasoning_bridge.push_content(delta);
                                                full_content.push_str(&emitted);
                                                token_pieces += 1;
                                                on_delta(&emitted);
                                                if let Some(cap_tps) = self.current_thermal_throttle_tps() {
                                                    let pace_dur = Duration::from_secs_f32((1.0 / cap_tps).clamp(0.005, 0.5));
                                                    tokio::select! {
                                                        _ = cancel_token.cancelled() => break 'sse,
                                                        _ = ext_token.cancelled() => break 'sse,
                                                        _ = tokio::time::sleep(pace_dur) => {}
                                                    }
                                                }
                                            }
                                        }
                                        if full_content.len() >= 4_096
                                            && full_content.len() >= last_content_repeat_check_len + 1_024
                                        {
                                            last_content_repeat_check_len = full_content.len();
                                            if has_degenerate_repetition(&full_content, 1_024) {
                                                warn!(
                                                    model_id = %model_id,
                                                    content_bytes = full_content.len(),
                                                    "aborting runaway repetition loop in streamed assistant content"
                                                );
                                                runaway_stream_aborted = true;
                                                break 'sse;
                                            }
                                        }
                                        if let Some(tc_arr) = json_val
                                            .pointer("/choices/0/delta/tool_calls")
                                            .and_then(|v| v.as_array())
                                        {
                                            if let Some(closing) = reasoning_bridge.finish() {
                                                full_content.push_str(closing);
                                                on_delta(closing);
                                            }
                                            for tc in tc_arr {
                                                let idx = tc.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                                                let entry = partial_calls.entry(idx).or_insert_with(|| {
                                                    (
                                                        format!("call_{}", idx + 1),
                                                        String::new(),
                                                        String::new(),
                                                        None,
                                                        0,
                                                    )
                                                });
                                                if let Some(id) = tc.get("id").and_then(|v| v.as_str()) {
                                                    if !id.is_empty() {
                                                        entry.0 = id.to_string();
                                                    }
                                                }
                                                if let Some(fname) = tc.pointer("/function/name").and_then(|v| v.as_str()) {
                                                    entry.1.push_str(fname);
                                                }
                                                if let Some(fargs) = tc.pointer("/function/arguments").and_then(|v| v.as_str()) {
                                                    entry.2.push_str(fargs);
                                                    token_pieces += 1;

                                                    let arg_limit = tool_call_args_byte_limit(&entry.1);
                                                    if entry.2.len() > arg_limit {
                                                        let reason = format!(
                                                            "tool call arguments for '{}' exceeded {arg_limit}-byte safety limit (aborted runaway generation); re-issue with concise valid JSON",
                                                            entry.1.trim()
                                                        );
                                                        warn!(
                                                            model_id = %model_id,
                                                            tool = %entry.1.trim(),
                                                            args_bytes = entry.2.len(),
                                                            arg_limit,
                                                            "aborting oversized streamed tool call arguments"
                                                        );
                                                        entry.3 = Some(reason);
                                                        runaway_stream_aborted = true;
                                                        break 'sse;
                                                    }
                                                    if entry.2.len() >= 1_024
                                                        && entry.2.len() >= entry.4 + 256
                                                    {
                                                        entry.4 = entry.2.len();
                                                        if has_degenerate_repetition(&entry.2, 768) {
                                                            let reason = format!(
                                                                "detected runaway repetition loop in tool call arguments for '{}'; re-issue with valid JSON",
                                                                entry.1.trim()
                                                            );
                                                            warn!(
                                                                model_id = %model_id,
                                                                tool = %entry.1.trim(),
                                                                args_bytes = entry.2.len(),
                                                                "aborting repetitive streamed tool call arguments"
                                                            );
                                                            entry.3 = Some(reason);
                                                            runaway_stream_aborted = true;
                                                            break 'sse;
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        if let Some(tps) = json_val
                                            .pointer("/timings/predicted_per_second")
                                            .and_then(|v| v.as_f64())
                                        {
                                            if tps > 0.0 {
                                                server_reported_tps = Some(tps as f32);
                                            }
                                        }
                                        if let Some(predicted_n) = json_val
                                            .pointer("/timings/predicted_n")
                                            .and_then(|v| v.as_u64())
                                        {
                                            if predicted_n > 0 {
                                                token_pieces = predicted_n as u32;
                                            }
                                        }
                                        if let Some(cache_n) = json_val
                                            .pointer("/timings/cache_n")
                                            .and_then(|v| v.as_u64())
                                        {
                                            let c = cache_n.min(u32::MAX as u64) as u32;
                                            cached_prompt_tokens = Some(
                                                cached_prompt_tokens.map_or(c, |prev| prev.max(c)),
                                            );
                                        }
                                        if let Some(total_prompt) =
                                            extract_total_prompt_tokens(&json_val)
                                        {
                                            prompt_tokens = Some(
                                                prompt_tokens
                                                    .map_or(total_prompt, |prev| prev.max(total_prompt)),
                                            );
                                        }
                                        if let Some(p_ms) = json_val
                                            .pointer("/timings/prompt_ms")
                                            .and_then(|v| v.as_f64())
                                        {
                                            if p_ms.is_finite() && p_ms > 0.0 {
                                                prefill_ms = Some(p_ms.round() as u64);
                                            }
                                        }
                                        if json_val
                                            .pointer("/choices/0/finish_reason")
                                            .and_then(|v| v.as_str())
                                            == Some("length")
                                        {
                                            truncated = true;
                                        }
                                    }
                                }
                            }
                        }
                        Some(Err(err)) => {
                            let msg = format!("SSE stream interrupted: {err}");
                            error!(model_id = %model_id, "{msg}");
                            return Err(SymphonyError::Network(msg));
                        }
                        None => break,
                    }
                }
            }
        }

        if let Some(closing) = reasoning_bridge.finish() {
            full_content.push_str(closing);
            on_delta(closing);
        }

        let was_cancelled = cancel_token.is_cancelled() || ext_token.is_cancelled();
        if let Ok(mut guard) = self.active_generation_cancel.lock() {
            *guard = None;
        }

        let mut tool_calls: Vec<ToolCallRequest> = if was_cancelled {
            Vec::new()
        } else {
            partial_calls
                .into_values()
                .filter(|(_, name, _, _, _)| !name.trim().is_empty())
                .map(|(id, name, raw_args, aborted_reason, _)| {
                    finalize_streamed_tool_call(id, name, &raw_args, aborted_reason)
                })
                .collect()
        };

        // Fallback to XML / Gemma 4 tool-call parsing if the model emitted text tool calls instead of JSON.
        if !was_cancelled && !runaway_stream_aborted && tool_calls.is_empty() {
            tool_calls = parse_xml_tool_calls(&full_content);
        }

        let elapsed_secs = started.elapsed().as_secs_f32().max(0.02);
        let estimated_tokens = token_pieces.max((full_content.len() as u32) / 4).max(1);
        let wall_tps = estimated_tokens as f32 / elapsed_secs;
        let active_cap = self.current_thermal_throttle_tps().or(throttle_tps);
        let tok_per_sec = if let Some(cap) = active_cap {
            wall_tps.min(cap)
        } else {
            server_reported_tps.unwrap_or(wall_tps)
        };

        if estimated_tokens > 0 && tok_per_sec > 0.0 {
            self.mutate_status(|s| {
                s.last_tok_per_sec = Some(smooth_tok_per_sec(s.last_tok_per_sec, tok_per_sec));
            });
        }

        if let Some(pt) = prompt_tokens.filter(|&p| p > 0) {
            let cached = cached_prompt_tokens.unwrap_or(0);
            let hit_pct = (cached as f64 / pt as f64) * 100.0;
            debug!(
                model_id = %model_id,
                prompt_tokens = pt,
                cached_prompt_tokens = cached,
                cache_hit_pct = format_args!("{hit_pct:.1}%"),
                prefill_ms = ?prefill_ms,
                "llama-server tool-turn KV cache telemetry"
            );
        }

        Ok(ToolChatCompletionOutput {
            content: full_content,
            tool_calls,
            tokens_generated: estimated_tokens,
            tok_per_sec,
            model_id,
            prompt_tokens,
            cached_prompt_tokens,
            prefill_ms,
            truncated,
        })
    }

    fn mutate_status(&self, f: impl FnOnce(&mut SupervisorStatus)) {
        if let Ok(mut guard) = self.status_snapshot.lock() {
            f(&mut guard);
        }
    }
}

/// Injects `llama-server` reasoning/thinking parameters (`chat_template_kwargs.enable_thinking`,
/// `reasoning_effort`, and `reasoning_budget`) into a `/v1/chat/completions` JSON payload.
/// Leaves `body` unchanged when `level` is `None` or `Some(ThinkingLevel::Auto)`.
/// Applies an explicit caller thought-token cap to a `llama-server` request body without
/// loosening an already-stricter budget (e.g., `ThinkingLevel::Off` keeps `0`, while
/// `ThinkingLevel::Low`'s `512` tightens to `384` when `thought_budget_tokens = Some(384)`).
pub fn apply_thought_budget_override(
    body: &mut serde_json::Value,
    thought_budget_tokens: Option<u32>,
) {
    let Some(budget) = thought_budget_tokens.filter(|&b| b > 0) else {
        return;
    };
    let Some(obj) = body.as_object_mut() else {
        return;
    };
    let should_replace = match obj.get("reasoning_budget").and_then(|v| v.as_i64()) {
        None => true,
        Some(existing) if existing < 0 => true,
        Some(existing) if existing > i64::from(budget) => true,
        Some(_) => false,
    };
    if should_replace {
        obj.insert("reasoning_budget".to_string(), serde_json::json!(budget));
    }
}

/// Parses `llama-server`'s `GET /props` response to determine the loaded model's natively
/// supported non-`Auto` thinking levels:
/// 1. If `chat_template_caps.supports_reasoning_effort` is true and `reasoning_effort_levels`
///    is non-empty, returns those exact mapped levels in order.
/// 2. Else if the Jinja chat template supports `enable_thinking`, returns `[Off, On]`.
/// 3. Else if `chat_template_caps` or `chat_template` is present in `/props`, returns `[]`.
/// 4. Otherwise returns `None` (older `llama-server` without template capability reporting).
pub fn parse_thinking_levels_from_props(props: &serde_json::Value) -> Option<Vec<ThinkingLevel>> {
    let caps = props.get("chat_template_caps");
    if let Some(caps_obj) = caps.and_then(|v| v.as_object()) {
        let supports_effort = caps_obj
            .get("supports_reasoning_effort")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if supports_effort {
            if let Some(arr) = caps_obj
                .get("reasoning_effort_levels")
                .and_then(|v| v.as_array())
            {
                let mut levels = Vec::new();
                for item in arr {
                    if let Some(raw) = item.as_str() {
                        if let Some(lvl) = ThinkingLevel::from_llama_effort_str(raw) {
                            if !levels.contains(&lvl) {
                                levels.push(lvl);
                            }
                        }
                    }
                }
                if !levels.is_empty() {
                    return Some(levels);
                }
            }
        }
        if caps_obj
            .get("supports_enable_thinking")
            .and_then(|v| v.as_bool())
            == Some(true)
        {
            return Some(vec![ThinkingLevel::Off, ThinkingLevel::On]);
        }
    }

    let tmpl_default = props.get("chat_template").and_then(|v| v.as_str());
    let tmpl_tools = props.get("chat_template_tool_use").and_then(|v| v.as_str());
    if tmpl_default.is_some_and(|t| t.contains("enable_thinking"))
        || tmpl_tools.is_some_and(|t| t.contains("enable_thinking"))
    {
        return Some(vec![ThinkingLevel::Off, ThinkingLevel::On]);
    }

    if caps.is_some() || tmpl_default.is_some() {
        return Some(Vec::new());
    }

    None
}

pub fn apply_thinking_level(body: &mut serde_json::Value, level: Option<ThinkingLevel>) {
    apply_thinking_level_for_model(body, level, None);
}

/// Injects `llama-server` reasoning/thinking parameters strictly matching the loaded model's
/// natively supported capabilities:
/// - Effort-capable models: sends `reasoning_effort` only.
/// - Binary-toggle models (`[Off, On]`): sends `chat_template_kwargs.enable_thinking` (plus
///   `reasoning_budget: 0` when `Off` to suppress stray `<think>` tags).
/// - Non-thinking models (`Some([])`) or `Auto`: leaves `body` unchanged.
/// - Unprobed models (`None`): falls back to sending `enable_thinking`, `reasoning_effort`,
///   and `reasoning_budget`.
pub fn apply_thinking_level_for_model(
    body: &mut serde_json::Value,
    level: Option<ThinkingLevel>,
    supported: Option<&[ThinkingLevel]>,
) {
    let Some(level) = level else {
        return;
    };
    let effective = level.resolve_for_supported(supported);
    if effective == ThinkingLevel::Auto {
        return;
    }
    let Some(obj) = body.as_object_mut() else {
        return;
    };

    match supported {
        Some([]) => {}
        Some(levels) if levels.iter().any(|l| l.is_effort_tier()) => {
            if let Some(effort) = effective.reasoning_effort() {
                obj.insert("reasoning_effort".to_string(), serde_json::json!(effort));
            }
        }
        Some(_) => {
            if let Some(enable) = effective.enable_thinking() {
                obj.insert(
                    "chat_template_kwargs".to_string(),
                    serde_json::json!({ "enable_thinking": enable }),
                );
            }
            if effective == ThinkingLevel::Off {
                obj.insert("reasoning_budget".to_string(), serde_json::json!(0));
            }
        }
        None => {
            if let Some(enable) = effective.enable_thinking() {
                obj.insert(
                    "chat_template_kwargs".to_string(),
                    serde_json::json!({ "enable_thinking": enable }),
                );
            }
            if let Some(effort) = effective.reasoning_effort() {
                obj.insert("reasoning_effort".to_string(), serde_json::json!(effort));
            }
            if let Some(budget) = effective.reasoning_budget() {
                obj.insert("reasoning_budget".to_string(), serde_json::json!(budget));
            }
        }
    }
}

/// Bridges `llama-server` OpenAI `delta.reasoning_content` SSE chunks into inline
/// `<think>...</think>` blocks so downstream consumers (desktop, mobile, and remote SSE)
/// display live reasoning progress without breaking existing text/markdown transports.
#[derive(Debug, Default)]
pub struct ReasoningStreamBridge {
    in_reasoning: bool,
}

impl ReasoningStreamBridge {
    pub fn push_reasoning(&mut self, chunk: &str) -> String {
        if !self.in_reasoning {
            self.in_reasoning = true;
            format!("<think>{chunk}")
        } else {
            chunk.to_string()
        }
    }

    pub fn push_content(&mut self, chunk: &str) -> String {
        if self.in_reasoning {
            self.in_reasoning = false;
            format!("</think>\n\n{chunk}")
        } else {
            chunk.to_string()
        }
    }

    pub fn finish(&mut self) -> Option<&'static str> {
        if self.in_reasoning {
            self.in_reasoning = false;
            Some("</think>\n\n")
        } else {
            None
        }
    }
}

/// Model- and mode-aware sampling parameters for `llama-server` `/v1/chat/completions`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SamplingPreset {
    pub temperature: f64,
    pub top_p: Option<f64>,
    pub top_k: Option<u32>,
    pub min_p: Option<f64>,
    pub presence_penalty: Option<f64>,
    pub repeat_penalty: Option<f64>,
}

/// Returns recommended sampling parameters for the loaded model family and thinking mode.
pub fn sampling_preset_for_model(
    model_id: &str,
    thinking_level: Option<ThinkingLevel>,
    is_tool_call: bool,
) -> SamplingPreset {
    let id = model_id.to_ascii_lowercase();
    let thinking_off = matches!(thinking_level, Some(ThinkingLevel::Off));

    if id.contains("qwen3-coder") || id.contains("qwen-3-coder") {
        return SamplingPreset {
            temperature: 0.7,
            top_p: Some(0.8),
            top_k: Some(20),
            min_p: Some(0.0),
            presence_penalty: None,
            repeat_penalty: Some(1.0),
        };
    }

    if id.contains("qwen4")
        || id.contains("qwen-4")
        || id.contains("qwen3.8")
        || id.contains("qwen3.5")
        || id.contains("ornith-1.5")
    {
        if thinking_off {
            // Qwen hybrid models in non-thinking mode benefit from `presence_penalty: 1.5`
            // to prevent repetition loops on 4-bit GGUFs.
            return SamplingPreset {
                temperature: 0.7,
                top_p: Some(0.8),
                top_k: Some(20),
                min_p: Some(0.0),
                presence_penalty: Some(1.5),
                repeat_penalty: Some(1.0),
            };
        }
        return SamplingPreset {
            temperature: 1.0,
            top_p: Some(0.95),
            top_k: Some(20),
            min_p: Some(0.0),
            presence_penalty: Some(0.0),
            repeat_penalty: Some(1.0),
        };
    }

    if id.contains("gemma-4") || id.contains("gemma4") || id.contains("nemotron-3.5-bolt-e4b") {
        return SamplingPreset {
            temperature: 1.0,
            top_p: Some(0.95),
            top_k: Some(64),
            min_p: None,
            presence_penalty: None,
            repeat_penalty: None,
        };
    }

    if id.contains("flint") {
        return SamplingPreset {
            temperature: 1.0,
            top_p: Some(0.95),
            top_k: Some(20),
            min_p: None,
            presence_penalty: None,
            repeat_penalty: None,
        };
    }

    if id.contains("gpt-oss") {
        return SamplingPreset {
            temperature: 1.0,
            top_p: Some(1.0),
            top_k: Some(0),
            min_p: None,
            presence_penalty: None,
            repeat_penalty: None,
        };
    }

    if id.contains("devstral") {
        return SamplingPreset {
            temperature: 0.15,
            top_p: None,
            top_k: None,
            min_p: None,
            presence_penalty: None,
            repeat_penalty: None,
        };
    }

    SamplingPreset {
        temperature: if is_tool_call { 0.2 } else { 0.3 },
        top_p: None,
        top_k: None,
        min_p: None,
        presence_penalty: None,
        repeat_penalty: None,
    }
}

/// Applies model- and mode-aware sampling parameters to a `/v1/chat/completions` payload,
/// honoring an explicit caller `temperature_override` when supplied.
pub fn apply_sampling_preset(
    body: &mut serde_json::Value,
    model_id: &str,
    temperature_override: Option<f32>,
    thinking_level: Option<ThinkingLevel>,
    is_tool_call: bool,
) {
    let Some(obj) = body.as_object_mut() else {
        return;
    };
    let preset = sampling_preset_for_model(model_id, thinking_level, is_tool_call);
    let temp = temperature_override
        .map(f64::from)
        .unwrap_or(preset.temperature);
    obj.insert("temperature".to_string(), serde_json::json!(temp));
    if let Some(top_p) = preset.top_p {
        obj.insert("top_p".to_string(), serde_json::json!(top_p));
    }
    if let Some(top_k) = preset.top_k {
        obj.insert("top_k".to_string(), serde_json::json!(top_k));
    }
    if let Some(min_p) = preset.min_p {
        obj.insert("min_p".to_string(), serde_json::json!(min_p));
    }
    if let Some(pp) = preset.presence_penalty {
        obj.insert("presence_penalty".to_string(), serde_json::json!(pp));
    }
    if let Some(rp) = preset.repeat_penalty {
        obj.insert("repeat_penalty".to_string(), serde_json::json!(rp));
    }
}

/// Returns `true` for models whose primary GGUF bundles an integrated Multi-Token Prediction
/// (MTP) head that `llama-server --spec-type draft-mtp` can run without a separate draft file.
pub(crate) fn supports_bundled_mtp(model_id: &str, file_path: &str) -> bool {
    let id = model_id.to_ascii_lowercase();
    let path = file_path.to_ascii_lowercase();
    id.contains("qwen4") || path.contains("qwen4")
}

/// Returns `true` for architectures with large Per-Layer Embeddings (PLE) or N-gram Engram
/// lookup tables (`per_layer_token_embd`) that can be lazily mmap-streamed from SSD via CPU.
pub(crate) fn supports_ssd_ple_offload(model_id: &str, file_path: &str) -> bool {
    let id = model_id.to_ascii_lowercase();
    let path = file_path.to_ascii_lowercase();
    let matches_any = |needle: &str| id.contains(needle) || path.contains(needle);
    matches_any("qwen4")
        || matches_any("qwen3.8-flash-next")
        || matches_any("qwen3_8-flash-next")
        || matches_any("gemma-4-e2b")
        || matches_any("gemma4-e2b")
        || matches_any("gemma-4-e4b")
        || matches_any("gemma4-e4b")
        || matches_any("nemotron-3.5-bolt-e4b")
}

fn allocate_loopback_port() -> Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    Ok(port)
}

fn join_stderr_tail(buf: &Arc<Mutex<VecDeque<String>>>) -> String {
    buf.lock()
        .map(|q| {
            q.iter()
                .rev()
                .take(6)
                .cloned()
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join(" | ")
        })
        .unwrap_or_default()
}

/// Formats OpenAI-schema `tools` JSON definitions into compact XML `<tool_call>` instructions
/// for Android JNI workers, which parse XML tool calls instead of passing native `--jinja` JSON tools.
pub(crate) fn format_openai_tools_as_xml_guide(tools: &[serde_json::Value]) -> String {
    let mut out = String::from(
        "You have access to tools. To call a tool, emit an XML block with valid JSON arguments:\n\
         <tool_call name=\"tool_name\">{\"param\": \"value\"}</tool_call>\n\
         You may emit multiple <tool_call> blocks in one turn. Wait for tool results before giving your final answer.\n\n\
         Available Tools:\n",
    );
    for tool in tools {
        let Some(func) = tool.get("function") else {
            continue;
        };
        let Some(name) = func.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let desc = func
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let props = func
            .get("parameters")
            .and_then(|p| p.get("properties"))
            .and_then(|p| p.as_object())
            .map(|m| m.keys().map(String::as_str).collect::<Vec<_>>().join(", "))
            .unwrap_or_default();
        out.push_str(&format!("- `{name}` ({props}): {desc}\n"));
    }
    out
}

/// Flattens structured `AgentChatMessage` history for the Android JNI backend and injects an XML
/// `<tool_call>` guide when `tools` are provided and not already described in the system prompt.
pub(crate) fn flatten_messages_for_jni_with_xml_tools(
    messages: &[AgentChatMessage],
    tools: Option<&[serde_json::Value]>,
) -> Vec<ChatMessageInput> {
    let mut flat_msgs: Vec<ChatMessageInput> = messages
        .iter()
        .map(|m| {
            let role = if m.role == "tool" {
                "user".to_string()
            } else {
                m.role.clone()
            };
            let content = if m.role == "tool" {
                let raw = m.to_message_content().as_text_lossy();
                let formatted = match m.tool_call_id.as_deref().filter(|id| !id.is_empty()) {
                    Some(id) => format!("[Tool Result ({id})]\n{raw}"),
                    None => format!("[Tool Result]\n{raw}"),
                };
                MessageContent::Text(formatted)
            } else if m.role == "assistant" {
                if let Some(ref calls) = m.tool_calls {
                    let mut text = m.to_message_content().as_text_lossy();
                    if !calls.is_empty()
                        && !text.contains("<tool_call")
                        && !text.contains("<|tool_call>")
                    {
                        for c in calls {
                            let Some(func) = c.get("function") else {
                                continue;
                            };
                            let Some(name) = func.get("name").and_then(|v| v.as_str()) else {
                                continue;
                            };
                            let args = func
                                .get("arguments")
                                .and_then(|v| v.as_str())
                                .unwrap_or("{}");
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str(&format!(
                                "<tool_call name=\"{name}\">{args}</tool_call>"
                            ));
                        }
                    }
                    MessageContent::Text(text)
                } else {
                    m.to_message_content()
                }
            } else {
                m.to_message_content()
            };
            ChatMessageInput { role, content }
        })
        .collect();

    if let Some(tool_defs) = tools.filter(|t| !t.is_empty()) {
        let already_has_xml_guide = flat_msgs
            .iter()
            .any(|m| m.role == "system" && m.content.as_text_lossy().contains("<tool_call"));
        if !already_has_xml_guide {
            let guide = format_openai_tools_as_xml_guide(tool_defs);
            if let Some(sys) = flat_msgs.iter_mut().find(|m| m.role == "system") {
                let existing = sys.content.as_text_lossy();
                let merged = if existing.is_empty() {
                    guide
                } else {
                    format!("{existing}\n\n{guide}")
                };
                sys.content = MessageContent::Text(merged);
            } else {
                flat_msgs.insert(0, ChatMessageInput::text("system", guide));
            }
        }
    }

    flat_msgs
}

/// Default per-turn generation cap for tool-calling completions when the caller did not specify
/// `ChatCompletionOptions::max_tokens`, preventing a single turn from looping across an entire
/// 64K+ context window.
pub(crate) fn default_tool_turn_max_tokens(context_length: Option<u32>) -> u32 {
    context_length
        .filter(|&c| c > 0)
        .map(|c| (c / 2).clamp(4_096, 16_384))
        .unwrap_or(8_192)
}

/// Extracts the full prompt token count (cached prefix + uncached suffix) from a `llama-server`
/// or OpenAI-compatible SSE chunk.
///
/// Prefers `/usage/prompt_tokens` (exact total prompt length when `stream_options.include_usage`
/// is honored) and falls back to `/timings/cache_n + /timings/prompt_n` because `llama-server`'s
/// `timings.prompt_n` only counts newly evaluated uncached tokens.
pub(crate) fn extract_total_prompt_tokens(json_val: &serde_json::Value) -> Option<u32> {
    if let Some(usage_prompt) = json_val
        .pointer("/usage/prompt_tokens")
        .and_then(|v| v.as_u64())
        .filter(|&n| n > 0)
    {
        return u32::try_from(usage_prompt).ok();
    }
    let cache_n = json_val
        .pointer("/timings/cache_n")
        .and_then(|v| v.as_u64());
    let prompt_n = json_val
        .pointer("/timings/prompt_n")
        .and_then(|v| v.as_u64());
    if cache_n.is_some() || prompt_n.is_some() {
        let total = cache_n.unwrap_or(0).saturating_add(prompt_n.unwrap_or(0));
        if total > 0 {
            return u32::try_from(total).ok();
        }
    }
    None
}

/// Byte ceiling for a single streamed OpenAI tool call's raw JSON `arguments` payload.
/// Bulk write/delegation tools get 128 KiB; compact query/navigation tools get 16 KiB.
pub(crate) fn tool_call_args_byte_limit(tool_name: &str) -> usize {
    let name = tool_name.trim();
    if matches!(
        name,
        "file" | "write_file" | "edit_file" | "delegate_subtasks" | "compact_context" | "memory"
    ) || name.starts_with("mcp__")
    {
        131_072
    } else {
        16_384
    }
}

/// Detects degenerate periodic repetition over the trailing `min_repeat_bytes` bytes of a
/// streamed generation (periods 1..=128 bytes repeated consecutively across the entire window).
pub(crate) fn has_degenerate_repetition(text: &str, min_repeat_bytes: usize) -> bool {
    let bytes = text.as_bytes();
    if min_repeat_bytes < 16 || bytes.len() < min_repeat_bytes {
        return false;
    }
    let tail = &bytes[bytes.len() - min_repeat_bytes..];
    let max_period = 128usize.min(min_repeat_bytes / 4);
    for period in 1..=max_period {
        if tail[period..].iter().zip(tail.iter()).all(|(a, b)| a == b) {
            return true;
        }
    }
    false
}

fn agent_messages_have_media(messages: &[AgentChatMessage]) -> bool {
    messages.iter().any(|m| {
        m.content_parts.as_ref().is_some_and(|parts| {
            parts.iter().any(|p| {
                matches!(
                    p,
                    ContentPart::ImageUrl { .. } | ContentPart::InputAudio { .. }
                )
            })
        })
    })
}

/// Finalizes a streamed OpenAI tool call, surfacing runaway-guard aborts or JSON syntax errors
/// via [`MALFORMED_TOOL_ARGS_ERROR_KEY`] instead of silently collapsing broken JSON into `{}`.
pub(crate) fn finalize_streamed_tool_call(
    id: String,
    name: String,
    raw_args: &str,
    aborted_reason: Option<String>,
) -> ToolCallRequest {
    let clean_name = name.trim().to_string();
    if let Some(reason) = aborted_reason {
        return ToolCallRequest {
            id,
            name: clean_name,
            arguments: serde_json::json!({ MALFORMED_TOOL_ARGS_ERROR_KEY: reason }),
            thought_signature: None,
        };
    }
    let trimmed = raw_args.trim();
    if trimmed.is_empty() {
        return ToolCallRequest {
            id,
            name: clean_name,
            arguments: serde_json::json!({}),
            thought_signature: None,
        };
    }
    let arguments = match serde_json::from_str::<serde_json::Value>(trimmed) {
        Ok(val) if val.is_object() => val,
        Ok(_) => serde_json::json!({
            MALFORMED_TOOL_ARGS_ERROR_KEY: format!(
                "tool call arguments for '{clean_name}' must be a JSON object; re-issue the tool call with valid JSON"
            )
        }),
        Err(err) => {
            warn!(
                tool = %clean_name,
                args_bytes = trimmed.len(),
                error = %err,
                "malformed JSON in streamed tool call arguments"
            );
            serde_json::json!({
                MALFORMED_TOOL_ARGS_ERROR_KEY: format!(
                    "malformed JSON in tool call arguments for '{clean_name}': {err}. Re-issue the tool call with valid JSON."
                )
            })
        }
    };
    ToolCallRequest {
        id,
        name: clean_name,
        arguments,
        thought_signature: None,
    }
}

#[cfg(test)]
mod jni_tool_prompt_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn jni_tool_flattening_injects_xml_guide_once_and_preserves_tool_turns() {
        let tools = vec![json!({
            "type": "function",
            "function": {
                "name": "write_file",
                "description": "Write a file to disk.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "content": { "type": "string" }
                    }
                }
            }
        })];

        let msgs = vec![
            AgentChatMessage::system("You are a Coder subagent."),
            AgentChatMessage::user("Create index.html"),
            AgentChatMessage::tool_result("call_1", "ok"),
        ];

        let flat = flatten_messages_for_jni_with_xml_tools(&msgs, Some(&tools));
        assert_eq!(flat.len(), 3);
        let sys_text = flat[0].content.as_text_lossy();
        assert!(sys_text.contains("You are a Coder subagent."));
        assert!(sys_text.contains("<tool_call name=\"tool_name\">"));
        assert!(sys_text.contains("`write_file`"));
        assert_eq!(flat[2].role, "user");
        assert!(flat[2]
            .content
            .as_text_lossy()
            .contains("[Tool Result (call_1)]"));

        // Must not duplicate XML guide if system prompt already includes `<tool_call`.
        let preguided = vec![
            AgentChatMessage::system("Base prompt.\n<tool_call name=\"x\">{}</tool_call>"),
            AgentChatMessage::user("hi"),
        ];
        let flat_pre = flatten_messages_for_jni_with_xml_tools(&preguided, Some(&tools));
        assert_eq!(
            flat_pre[0]
                .content
                .as_text_lossy()
                .matches("<tool_call")
                .count(),
            1
        );
    }

    #[test]
    fn tool_stream_guards_cap_tokens_detect_repetition_and_surface_malformed_json() {
        assert_eq!(default_tool_turn_max_tokens(Some(65_536)), 16_384);
        assert_eq!(default_tool_turn_max_tokens(Some(8_192)), 4_096);
        assert_eq!(default_tool_turn_max_tokens(None), 8_192);

        assert_eq!(tool_call_args_byte_limit("grep_search"), 16_384);
        assert_eq!(tool_call_args_byte_limit("file"), 131_072);
        assert_eq!(tool_call_args_byte_limit("write_file"), 131_072);
        assert_eq!(tool_call_args_byte_limit("delegate_subtasks"), 131_072);

        let looping = r#","query":"ENEMY""#.repeat(60);
        assert!(has_degenerate_repetition(&looping, 768));
        let normal = (0..60)
            .map(|i| format!("line_{i}: const value_{i} = compute({i});\n"))
            .collect::<String>();
        assert!(!has_degenerate_repetition(&normal, 768));

        let empty_ok = finalize_streamed_tool_call("c1".into(), "get_mesh_status".into(), "", None);
        assert!(empty_ok.malformed_args_error().is_none());
        assert_eq!(empty_ok.arguments, json!({}));

        let valid_ok = finalize_streamed_tool_call(
            "c2".into(),
            "grep_search".into(),
            r#"{"query":"vx:"}"#,
            None,
        );
        assert!(valid_ok.malformed_args_error().is_none());
        assert_eq!(valid_ok.arguments["query"], "vx:");

        let malformed = finalize_streamed_tool_call(
            "c3".into(),
            "grep_search".into(),
            r#"{"query":"ENEMY", broken"#,
            None,
        );
        assert!(malformed
            .malformed_args_error()
            .is_some_and(|e| e.contains("malformed JSON")));

        let aborted = finalize_streamed_tool_call(
            "c4".into(),
            "grep_search".into(),
            &looping,
            Some("detected runaway repetition loop".into()),
        );
        assert_eq!(
            aborted.malformed_args_error(),
            Some("detected runaway repetition loop")
        );
    }

    #[test]
    fn extract_total_prompt_tokens_prefers_usage_and_sums_kv_cache_plus_prompt() {
        // Prefer usage.prompt_tokens even when timings.prompt_n only reports uncached delta.
        let both = json!({
            "usage": { "prompt_tokens": 58_420, "completion_tokens": 120 },
            "timings": { "cache_n": 56_000, "prompt_n": 2_420 }
        });
        assert_eq!(extract_total_prompt_tokens(&both), Some(58_420));

        // When usage is omitted, sum timings.cache_n + timings.prompt_n.
        let cached_timings = json!({
            "timings": { "cache_n": 48_000, "prompt_n": 1_500 }
        });
        assert_eq!(extract_total_prompt_tokens(&cached_timings), Some(49_500));

        // 100% cache hit (prompt_n == 0, cache_n > 0) still reports full prompt length.
        let full_cache_hit = json!({
            "timings": { "cache_n": 32_000, "prompt_n": 0 }
        });
        assert_eq!(extract_total_prompt_tokens(&full_cache_hit), Some(32_000));

        // Cold uncached turn (no cache_n field) falls back to prompt_n.
        let uncached = json!({
            "timings": { "prompt_n": 4_096 }
        });
        assert_eq!(extract_total_prompt_tokens(&uncached), Some(4_096));

        // Absent or zero counts return None.
        assert_eq!(extract_total_prompt_tokens(&json!({})), None);
        assert_eq!(
            extract_total_prompt_tokens(&json!({"timings": {"cache_n": 0, "prompt_n": 0}})),
            None
        );
    }
}
