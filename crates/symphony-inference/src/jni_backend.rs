//! In-process embedded inference engine for Android 12+ (`arm64-v8a`) powered by Google LiteRT-LM
//! (`NPU -> GPU -> CPU/XNNPACK` hardware delegation via Kotlin/JNI bridge).
//!
//! Avoids Android SELinux `W^X` / app-data child-process execution blocks by running LiteRT-LM
//! directly inside the Foreground Service address space, with `<500ms` atomic decode-loop
//! cancellation, immediate RAM weight eviction on user wake, mobile RAM ceiling enforcement
//! (`2–4 GB` safe ceiling), and thermal token-rate throttling.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use symphony_core::domain::{
    smooth_tok_per_sec, AndroidAcceleratorPreference, InferenceBackend, InstalledModel,
    PlatformTarget, ThinkingLevel,
};
use symphony_core::{Result, SymphonyError};
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

use crate::profiler::HardwareProfile;
use crate::supervisor::{
    sampling_preset_for_model, ChatCompletionOutput, ChatMessageInput, SupervisorState,
    SupervisorStatus,
};
use crate::ResolvedLlamaBinary;

pub const IN_PROCESS_JNI_SENTINEL_PATH: &str = "in-process://litert-lm";

static REGISTERED_EMBEDDED_DRIVER: OnceLock<RwLock<Option<Arc<dyn EmbeddedLlamaDriver>>>> =
    OnceLock::new();

/// Registers the platform-provided in-process inference driver (e.g. Android LiteRT-LM over JNI)
/// before `LocalInferenceRuntime` initializes.
pub fn register_embedded_driver(driver: Arc<dyn EmbeddedLlamaDriver>) {
    let cell = REGISTERED_EMBEDDED_DRIVER.get_or_init(|| RwLock::new(None));
    if let Ok(mut guard) = cell.write() {
        *guard = Some(driver);
    }
}

fn get_registered_embedded_driver() -> Option<Arc<dyn EmbeddedLlamaDriver>> {
    REGISTERED_EMBEDDED_DRIVER
        .get()
        .and_then(|cell| cell.read().ok())
        .and_then(|guard| guard.clone())
}

/// Pluggable driver trait for in-process mobile execution (Google LiteRT-LM on Android APKs,
/// or deterministic embedded drivers in cross-platform soak/unit tests).
pub trait EmbeddedLlamaDriver: Send + Sync {
    fn backend_kind(&self) -> InferenceBackend;
    fn backend_description(&self) -> String;
    /// Returns `true` when this driver only emits canned/stubbed responses (test/soak harness)
    /// rather than executing real GGUF token decode.
    fn is_mock_stub(&self) -> bool {
        false
    }
    fn load_model(
        &self,
        model: &InstalledModel,
        context_length: u32,
        gpu_layers: u32,
        cpu_threads: u32,
    ) -> Result<()>;
    /// Extended model loader supporting an explicit hardware accelerator preference (e.g. Android
    /// LiteRT-LM `Auto` / `Gpu` / `Cpu`). Defaults to [`Self::load_model`].
    fn load_model_with_accelerator(
        &self,
        model: &InstalledModel,
        context_length: u32,
        gpu_layers: u32,
        cpu_threads: u32,
        _accelerator: AndroidAcceleratorPreference,
    ) -> Result<()> {
        self.load_model(model, context_length, gpu_layers, cpu_threads)
    }
    fn unload_model(&self) -> Result<()>;
    fn abort_active_decode(&self);
    /// Dynamically updates the active per-token pacing interval mid-generation (0 / `None`
    /// removes pacing) so thermal throttling can engage or relax before hitting a hard yield.
    fn set_live_min_token_interval(&self, _interval: Option<Duration>) {}
    fn is_loaded(&self) -> bool;
    /// Returns the actual context window (in tokens) active in the native driver after load,
    /// allowing drivers that step down `maxNumTokens` (e.g. LiteRT-LM NPU compiled KV limits)
    /// to report the true resolved context length.
    fn loaded_context_length(&self) -> Option<u32> {
        None
    }
    /// Formats `messages` using the loaded GGUF's embedded chat template when supported by the
    /// native driver. Returns `None` to fall back to [`format_prompt_for_model`].
    fn format_chat_messages(
        &self,
        _model_id: &str,
        _messages: &[ChatMessageInput],
        _thinking_level: Option<ThinkingLevel>,
    ) -> Option<String> {
        None
    }
    #[allow(clippy::too_many_arguments)]
    fn generate_streaming(
        &self,
        prompt: &str,
        model_id: &str,
        temperature: f32,
        max_tokens: u32,
        min_token_interval: Option<Duration>,
        cancel: CancellationToken,
        on_delta: &mut (dyn FnMut(&str) + Send),
    ) -> Result<ChatCompletionOutput>;

    /// Extended streaming decode supporting an optional reasoning/thought-token budget cap.
    /// Defaults to calling [`Self::generate_streaming`].
    #[allow(clippy::too_many_arguments)]
    fn generate_streaming_with_budget(
        &self,
        prompt: &str,
        model_id: &str,
        temperature: f32,
        max_tokens: u32,
        _thought_budget_tokens: Option<u32>,
        min_token_interval: Option<Duration>,
        cancel: CancellationToken,
        on_delta: &mut (dyn FnMut(&str) + Send),
    ) -> Result<ChatCompletionOutput> {
        self.generate_streaming(
            prompt,
            model_id,
            temperature,
            max_tokens,
            min_token_interval,
            cancel,
            on_delta,
        )
    }

    /// Structured multi-turn chat streaming entrypoint. Backends with native conversation/template
    /// APIs (such as LiteRT-LM) can override this directly; other drivers default to formatting
    /// `messages` into a single prompt and calling [`Self::generate_streaming_with_budget`].
    #[allow(clippy::too_many_arguments)]
    fn generate_chat_streaming(
        &self,
        messages: &[ChatMessageInput],
        model_id: &str,
        temperature: f32,
        max_tokens: u32,
        thinking_level: Option<ThinkingLevel>,
        thought_budget_tokens: Option<u32>,
        _cache_prompt: Option<bool>,
        min_token_interval: Option<Duration>,
        cancel: CancellationToken,
        on_delta: &mut (dyn FnMut(&str) + Send),
    ) -> Result<ChatCompletionOutput> {
        let prompt = self
            .format_chat_messages(model_id, messages, thinking_level)
            .unwrap_or_else(|| format_prompt_for_model(model_id, messages, thinking_level));
        self.generate_streaming_with_budget(
            &prompt,
            model_id,
            temperature,
            max_tokens,
            thought_budget_tokens,
            min_token_interval,
            cancel,
            on_delta,
        )
    }
}

/// Built-in fallback embedded driver used when `SYMPHONY_ANDROID_JNI_MOCK=1`
/// or in lightweight unit/soak tests without Android LiteRT-LM runtime.
pub struct FallbackEmbeddedLlamaDriver {
    loaded_path: Mutex<Option<PathBuf>>,
    abort_flag: AtomicBool,
    live_min_interval_us: AtomicU32,
    backend: InferenceBackend,
    token_delay: Duration,
}

impl FallbackEmbeddedLlamaDriver {
    pub fn new(backend: InferenceBackend, token_delay: Duration) -> Self {
        Self {
            loaded_path: Mutex::new(None),
            abort_flag: AtomicBool::new(false),
            live_min_interval_us: AtomicU32::new(0),
            backend,
            token_delay,
        }
    }
}

impl EmbeddedLlamaDriver for FallbackEmbeddedLlamaDriver {
    fn backend_kind(&self) -> InferenceBackend {
        self.backend
    }

    fn backend_description(&self) -> String {
        match self.backend {
            InferenceBackend::Npu => "Android LiteRT-LM NPU Embedded Engine".into(),
            InferenceBackend::Vulkan => "Android LiteRT-LM GPU Embedded Engine".into(),
            _ => "Android LiteRT-LM CPU Embedded Engine".into(),
        }
    }

    fn is_mock_stub(&self) -> bool {
        true
    }

    fn load_model(
        &self,
        model: &InstalledModel,
        _context_length: u32,
        _gpu_layers: u32,
        _cpu_threads: u32,
    ) -> Result<()> {
        let p = PathBuf::from(&model.file_path);
        if !p.is_file() {
            return Err(SymphonyError::NotFound(format!(
                "GGUF file missing on disk: {}",
                model.file_path
            )));
        }
        self.abort_flag.store(false, Ordering::Release);
        if let Ok(mut guard) = self.loaded_path.lock() {
            *guard = Some(p);
        }
        Ok(())
    }

    fn unload_model(&self) -> Result<()> {
        self.abort_flag.store(true, Ordering::Release);
        if let Ok(mut guard) = self.loaded_path.lock() {
            *guard = None;
        }
        Ok(())
    }

    fn abort_active_decode(&self) {
        self.abort_flag.store(true, Ordering::Release);
    }

    fn set_live_min_token_interval(&self, interval: Option<Duration>) {
        let us = interval
            .map(|d| d.as_micros().min(u32::MAX as u128) as u32)
            .unwrap_or(0);
        self.live_min_interval_us.store(us, Ordering::Release);
    }

    fn is_loaded(&self) -> bool {
        self.loaded_path
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false)
    }

    fn generate_streaming(
        &self,
        prompt: &str,
        model_id: &str,
        _temperature: f32,
        max_tokens: u32,
        min_token_interval: Option<Duration>,
        cancel: CancellationToken,
        on_delta: &mut (dyn FnMut(&str) + Send),
    ) -> Result<ChatCompletionOutput> {
        if !self.is_loaded() {
            return Err(SymphonyError::Inference(
                "no GGUF model loaded in embedded JNI runtime".into(),
            ));
        }
        self.abort_flag.store(false, Ordering::Release);
        let init_us = min_token_interval
            .map(|d| d.as_micros().min(u32::MAX as u128) as u32)
            .unwrap_or(0);
        self.live_min_interval_us.store(init_us, Ordering::Release);

        let reply = synthesize_small_worker_reply(prompt);
        let pieces: Vec<&str> = reply.split_inclusive(' ').collect();
        let total_pieces = pieces.len() as u32;
        let started = Instant::now();
        let mut full = String::new();
        let mut emitted: u32 = 0;
        let mut truncated = false;

        for piece in pieces {
            if cancel.is_cancelled() || self.abort_flag.load(Ordering::Acquire) {
                break;
            }
            if max_tokens > 0 && emitted >= max_tokens {
                truncated = total_pieces > max_tokens;
                break;
            }
            full.push_str(piece);
            emitted += 1;
            on_delta(piece);
            let live_us = self.live_min_interval_us.load(Ordering::Acquire);
            let step_sleep = if live_us > 0 {
                Duration::from_micros(live_us as u64).max(self.token_delay)
            } else {
                self.token_delay
            };
            if !step_sleep.is_zero() {
                std::thread::sleep(step_sleep);
            }
        }

        let elapsed = started.elapsed().as_secs_f32().max(0.005);
        let tps = (emitted.max(1) as f32) / elapsed;
        let est_prompt_tokens = ((prompt.len() as u32) / 4).max(1);
        Ok(ChatCompletionOutput {
            content: full,
            tokens_generated: emitted.max(1),
            tok_per_sec: tps,
            model_id: model_id.to_string(),
            prompt_tokens: Some(est_prompt_tokens),
            cached_prompt_tokens: None,
            prefill_ms: Some(1),
            truncated,
        })
    }
}

fn synthesize_small_worker_reply(prompt: &str) -> String {
    if prompt.contains("Role: Researcher")
        || prompt.contains("Summarize")
        || prompt.contains("summarize")
    {
        "Android Small-Tier Researcher Brief: Inspected target module interfaces, identified token refresh entrypoints, and distilled compact test invariants for Coder wave.".to_string()
    } else {
        "Android NDK/JNI Small Worker ready on local mTLS mesh.".to_string()
    }
}

/// Formats OpenAI-style `ChatMessageInput` turns into ChatML (`<|im_start|>...<|im_end|>`) for Qwen/Llama GGUFs.
pub fn format_chatml_prompt(messages: &[ChatMessageInput]) -> String {
    let mut out = String::new();
    for msg in messages {
        out.push_str("<|im_start|>");
        out.push_str(msg.role.trim());
        out.push('\n');
        let text = msg.content.as_text_lossy();
        out.push_str(text.trim());
        out.push_str("<|im_end|>\n");
    }
    out.push_str("<|im_start|>assistant\n");
    out
}

/// Formats `ChatMessageInput` turns using the loaded model family's native chat template
/// (Gemma 4 `<|turn>...<turn|>` with `<|think|>` / `<|channel>thought` controls, or ChatML
/// `<|im_start|>...<|im_end|>` with `<think>` controls for Qwen / generic GGUFs).
pub fn format_prompt_for_model(
    model_id: &str,
    messages: &[ChatMessageInput],
    thinking_level: Option<ThinkingLevel>,
) -> String {
    let id = model_id.to_ascii_lowercase();
    let is_gemma4 = id.contains("gemma-4") || id.contains("gemma4");
    let enable_thinking = thinking_level.and_then(|l| l.enable_thinking());

    if is_gemma4 {
        let mut out = String::new();
        let mut injected_think = false;
        let want_think = enable_thinking == Some(true);

        for msg in messages {
            let role = match msg.role.trim() {
                "assistant" => "model",
                other => other,
            };
            out.push_str("<|turn>");
            out.push_str(role);
            out.push('\n');
            if role == "system" && want_think && !injected_think {
                out.push_str("<|think|>\n");
                injected_think = true;
            }
            let text = msg.content.as_text_lossy();
            let trimmed = text.trim();
            // Mirror the empty thought-channel prefill on prior assistant turns when thinking is
            // disabled so Turn 2+ reuses Turn 1's entire KV-cache prefix (including assistant
            // tokens) instead of re-prefilling from `<|turn>model\n`.
            if role == "model"
                && !want_think
                && !trimmed.starts_with("<|channel>thought")
                && !trimmed.contains("<channel|>")
            {
                out.push_str("<|channel>thought\n<channel|>");
            }
            out.push_str(trimmed);
            out.push_str("<turn|>\n");
        }

        if want_think && !injected_think {
            let mut prefix = String::from("<|turn>system\n<|think|><turn|>\n");
            prefix.push_str(&out);
            out = prefix;
        }

        out.push_str("<|turn>model\n");
        if !want_think {
            out.push_str("<|channel>thought\n<channel|>");
        }
        return out;
    }

    let mut out = String::new();
    for msg in messages {
        let role = msg.role.trim();
        out.push_str("<|im_start|>");
        out.push_str(role);
        out.push('\n');
        let text = msg.content.as_text_lossy();
        let trimmed = text.trim();
        if role == "assistant"
            && enable_thinking == Some(false)
            && !trimmed.starts_with("<think>")
            && !trimmed.contains("</think>")
        {
            out.push_str("<think>\n\n</think>\n\n");
        }
        out.push_str(trimmed);
        out.push_str("<|im_end|>\n");
    }
    out.push_str("<|im_start|>assistant\n");
    match enable_thinking {
        Some(false) => out.push_str("<think>\n\n</think>\n\n"),
        Some(true) => out.push_str("<think>\n"),
        None => {}
    }
    out
}

/// Default per-turn generation cap for embedded NDK/JNI completions when the caller did not
/// specify `max_tokens`. Scales with the loaded context window (`ctx / 2`, clamped to
/// `1_024..=8_192`) so an 8K mobile context gets 4,096 output tokens instead of cutting off at 1,024.
pub(crate) fn default_jni_max_tokens(context_length: Option<u32>) -> u32 {
    context_length
        .filter(|&c| c > 0)
        .map(|c| (c / 2).clamp(1_024, 8_192))
        .unwrap_or(2_048)
}

/// High-level in-process supervisor mirroring `LlamaServerSupervisor` semantics for Android NDK/JNI.
#[derive(Clone)]
pub struct InProcessLlamaEngine {
    driver: Arc<dyn EmbeddedLlamaDriver>,
    load_lock: Arc<tokio::sync::Mutex<()>>,
    generation_lock: Arc<tokio::sync::Mutex<()>>,
    status_snapshot: Arc<Mutex<SupervisorStatus>>,
    active_cancel: Arc<Mutex<Option<CancellationToken>>>,
    total_ram_mb: u64,
    usable_mem_mb: u64,
    cpu_cores: usize,
    platform: PlatformTarget,
}

impl InProcessLlamaEngine {
    pub fn new(driver: Arc<dyn EmbeddedLlamaDriver>, hw: &HardwareProfile) -> Self {
        let backend = driver.backend_kind();
        Self {
            driver,
            load_lock: Arc::new(tokio::sync::Mutex::new(())),
            generation_lock: Arc::new(tokio::sync::Mutex::new(())),
            status_snapshot: Arc::new(Mutex::new(SupervisorStatus::stopped(backend))),
            active_cancel: Arc::new(Mutex::new(None)),
            total_ram_mb: hw.total_ram_mb,
            usable_mem_mb: hw.usable_mem_mb,
            cpu_cores: hw.cpu_cores,
            platform: hw.platform,
        }
    }

    /// Attempts to initialize the in-process Android LiteRT-LM engine (via the registered
    /// platform driver) or the mock driver when `SYMPHONY_ANDROID_JNI_MOCK=1` is set.
    pub fn try_initialize_for_host(hw: &HardwareProfile) -> Option<Self> {
        let force_mock = std::env::var("SYMPHONY_ANDROID_JNI_MOCK")
            .ok()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));

        if !force_mock {
            if let Some(driver) = get_registered_embedded_driver() {
                info!(
                    backend = ?driver.backend_kind(),
                    description = %driver.backend_description(),
                    "initialized registered in-process embedded inference driver"
                );
                return Some(Self::new(driver, hw));
            }
        }

        if !cfg!(target_os = "android") && !force_mock {
            return None;
        }

        if force_mock {
            let delay_ms = std::env::var("SYMPHONY_ANDROID_JNI_TOKEN_DELAY_MS")
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(12);
            let fallback = FallbackEmbeddedLlamaDriver::new(
                hw.recommended_backend,
                Duration::from_millis(delay_ms),
            );
            return Some(Self::new(Arc::new(fallback), hw));
        }

        #[cfg(target_os = "android")]
        warn!(
            "Android LiteRT-LM driver not registered yet; disabling local Android inference so chat routes to paired mesh hosts"
        );

        None
    }

    pub fn resolved_binary_descriptor(&self) -> ResolvedLlamaBinary {
        ResolvedLlamaBinary {
            path: PathBuf::from(IN_PROCESS_JNI_SENTINEL_PATH),
            is_managed: true,
            recommended_backend: self.driver.backend_kind(),
        }
    }

    pub fn status(&self) -> SupervisorStatus {
        let mut snap = self
            .status_snapshot
            .lock()
            .map(|s| s.clone())
            .unwrap_or_else(|_| SupervisorStatus::stopped(self.driver.backend_kind()));
        // Reconcile out-of-band native C++ weight unloads (e.g. Kotlin `LlamaJniBridge.emergencyAbortAndUnload()`)
        // so Rust never reports stale `Ready` state when no GGUF weights are actually loaded.
        if snap.state == SupervisorState::Ready && !self.driver.is_loaded() {
            snap.state = SupervisorState::Stopped;
            snap.loaded_model_id = None;
            snap.loaded_model_name = None;
            snap.endpoint = None;
            snap.pid = None;
            snap.context_length = None;
            if let Ok(mut guard) = self.status_snapshot.lock() {
                if guard.state == SupervisorState::Ready {
                    *guard = snap.clone();
                }
            }
        }
        snap
    }

    pub fn is_generation_in_flight(&self) -> bool {
        self.generation_lock.try_lock().is_err()
    }

    pub fn abort_active_generation(&self) -> bool {
        self.driver.abort_active_decode();
        if let Ok(mut guard) = self.active_cancel.lock() {
            if let Some(tok) = guard.take() {
                tok.cancel();
                return true;
            }
        }
        false
    }

    /// Dynamically updates the active thermal token-rate cap inside the embedded NDK/JNI
    /// decode loop so pacing can engage or relax mid-turn without aborting generation.
    pub fn set_thermal_throttle_tps(&self, target_tps: Option<f32>) {
        let interval = target_tps
            .filter(|&tps| tps.is_finite() && tps > 0.5)
            .map(|tps| Duration::from_secs_f32(1.0 / tps));
        self.driver.set_live_min_token_interval(interval);
    }

    pub async fn load_model(
        &self,
        model: &InstalledModel,
        context_override: Option<u32>,
    ) -> Result<SupervisorStatus> {
        self.load_model_with_options(
            model,
            context_override,
            AndroidAcceleratorPreference::Auto,
            None,
        )
        .await
    }

    pub async fn load_model_with_options(
        &self,
        model: &InstalledModel,
        context_override: Option<u32>,
        accelerator: AndroidAcceleratorPreference,
        cpu_threads_override: Option<u32>,
    ) -> Result<SupervisorStatus> {
        // Enforce mobile memory safety ceiling (`PLAN.md` §7: 2–4 GB safe ceiling / 1.5B–4B tier on Android),
        // using resident RAM footprint for SSD-PLE models (e.g. Gemma 4 E2B/E4B) whose lookup tables stream via mmap.
        if self.platform == PlatformTarget::Android {
            let resident_bytes = crate::catalog::find_catalog_entry(&model.model_id)
                .map(|entry| entry.effective_resident_bytes())
                .unwrap_or(model.size_bytes);
            let model_mb = resident_bytes / (1024 * 1024);
            let max_safe_mb = self.usable_mem_mb.saturating_add(512);
            if model_mb > max_safe_mb {
                let msg = format!(
                    "model '{}' ({}B, {} MB resident) exceeds Android safe memory ceiling ({} MB usable)",
                    model.display_name, model.param_billions, model_mb, self.usable_mem_mb
                );
                warn!(model_id = %model.model_id, "{msg}");
                self.mutate_status(|s| {
                    s.state = SupervisorState::Error;
                    s.last_error = Some(msg.clone());
                });
                return Err(SymphonyError::Validation(msg));
            }
        }

        let _load_guard = self.load_lock.lock().await;

        let max_ctx = if self.platform == PlatformTarget::Android {
            crate::runtime::android_max_context_for_ram(self.total_ram_mb, self.usable_mem_mb)
        } else {
            32_768
        };
        let ctx_len = context_override
            .unwrap_or(model.recommended_context)
            .clamp(2_048, max_ctx);

        let threads = if let Some(explicit) = cpu_threads_override.filter(|&t| t > 0) {
            explicit.clamp(1, 8)
        } else if self.platform == PlatformTarget::Android {
            self.cpu_cores.clamp(2, 4) as u32
        } else {
            self.cpu_cores.clamp(2, 6) as u32
        };

        let effective_preview = serde_json::json!({
            "engine": "LiteRT-LM (in-process)",
            "model": model.model_id,
            "accelerator": accelerator.as_jni_str(),
            "maxNumTokens": ctx_len,
            "cpuThreads": threads,
        })
        .to_string();

        {
            let curr = self.status();
            if curr.state == SupervisorState::Ready
                && curr.loaded_model_id.as_deref() == Some(model.model_id.as_str())
                && curr.context_length == Some(ctx_len)
                && curr.effective_launch_command.as_deref() == Some(effective_preview.as_str())
                && self.driver.is_loaded()
            {
                return Ok(curr);
            }
        }

        let _ = self.unload_model().await;
        let backend = self.driver.backend_kind();
        let gpu_layers = if backend == InferenceBackend::Vulkan {
            99
        } else {
            0
        };

        let prev_model_id = self.status().loaded_model_id;
        let same_model = prev_model_id.as_deref() == Some(model.model_id.as_str());

        self.mutate_status(|s| {
            s.state = SupervisorState::Starting;
            s.backend = backend;
            s.loaded_model_id = Some(model.model_id.clone());
            s.loaded_model_name = Some(model.display_name.clone());
            s.endpoint = Some(IN_PROCESS_JNI_SENTINEL_PATH.to_string());
            s.pid = Some(std::process::id());
            s.context_length = Some(ctx_len);
            if !same_model {
                s.last_tok_per_sec = None;
            }
            s.thinking_levels = model.thinking_levels.clone();
            s.effective_launch_command = Some(effective_preview);
            s.last_error = None;
        });

        let driver = self.driver.clone();
        let model_cloned = model.clone();
        let load_res = tokio::task::spawn_blocking(move || {
            driver.load_model_with_accelerator(
                &model_cloned,
                ctx_len,
                gpu_layers,
                threads,
                accelerator,
            )
        })
        .await
        .map_err(|e| SymphonyError::Inference(format!("JNI load_model join error: {e}")))?;

        if let Err(err) = load_res {
            error!(model_id = %model.model_id, "JNI model load failed: {err}");
            self.mutate_status(|s| {
                s.state = SupervisorState::Error;
                s.endpoint = None;
                s.pid = None;
                s.last_error = Some(err.to_string());
            });
            return Err(err);
        }

        let active_backend = self.driver.backend_kind();
        let resolved_ctx_len = self
            .driver
            .loaded_context_length()
            .filter(|&c| c > 0)
            .unwrap_or(ctx_len);
        self.mutate_status(|s| {
            s.state = SupervisorState::Ready;
            s.backend = active_backend;
            s.context_length = Some(resolved_ctx_len);
            s.last_tok_per_sec = model.bench_tok_per_sec.or(s.last_tok_per_sec);
            s.last_error = None;
        });

        Ok(self.status())
    }

    pub async fn unload_model(&self) -> Result<SupervisorStatus> {
        self.abort_active_generation();
        let driver = self.driver.clone();
        let _ = tokio::task::spawn_blocking(move || driver.unload_model()).await;

        self.mutate_status(|s| {
            s.state = SupervisorState::Stopped;
            s.loaded_model_id = None;
            s.loaded_model_name = None;
            s.endpoint = None;
            s.pid = None;
            s.context_length = None;
            s.thinking_levels = None;
            s.last_error = None;
        });
        Ok(self.status())
    }

    pub async fn stream_chat_completion_cancellable<F>(
        &self,
        messages: &[ChatMessageInput],
        temperature: Option<f32>,
        max_tok_per_sec: Option<f32>,
        external_cancel: Option<CancellationToken>,
        on_delta: F,
    ) -> Result<ChatCompletionOutput>
    where
        F: FnMut(&str) + Send,
    {
        self.stream_chat_completion_cancellable_with_thinking(
            messages,
            temperature,
            None,
            None,
            max_tok_per_sec,
            external_cancel,
            on_delta,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn stream_chat_completion_cancellable_with_thinking<F>(
        &self,
        messages: &[ChatMessageInput],
        temperature: Option<f32>,
        max_tokens: Option<u32>,
        thinking_level: Option<ThinkingLevel>,
        max_tok_per_sec: Option<f32>,
        external_cancel: Option<CancellationToken>,
        on_delta: F,
    ) -> Result<ChatCompletionOutput>
    where
        F: FnMut(&str) + Send,
    {
        self.stream_chat_completion_cancellable_with_options(
            messages,
            temperature,
            max_tokens,
            thinking_level,
            None,
            None,
            max_tok_per_sec,
            external_cancel,
            on_delta,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn stream_chat_completion_cancellable_with_options<F>(
        &self,
        messages: &[ChatMessageInput],
        temperature: Option<f32>,
        max_tokens: Option<u32>,
        thinking_level: Option<ThinkingLevel>,
        thought_budget_tokens: Option<u32>,
        cache_prompt: Option<bool>,
        max_tok_per_sec: Option<f32>,
        external_cancel: Option<CancellationToken>,
        mut on_delta: F,
    ) -> Result<ChatCompletionOutput>
    where
        F: FnMut(&str) + Send,
    {
        if messages.iter().any(|m| m.content.has_media()) {
            return Err(SymphonyError::Validation(
                "Local Android NDK inference does not support image or audio attachments yet. Route this turn to a vision-capable desktop peer on your mesh.".into(),
            ));
        }
        let ext = external_cancel.unwrap_or_default();
        let _gen_permit = tokio::select! {
            _ = ext.cancelled() => {
                let fallback_id = self
                    .status()
                    .loaded_model_id
                    .unwrap_or_else(|| "android-jni-model".into());
                return Ok(ChatCompletionOutput {
                    model_id: fallback_id,
                    ..Default::default()
                });
            }
            permit = self.generation_lock.lock() => permit,
        };

        let curr = self.status();
        if curr.state != SupervisorState::Ready || !self.driver.is_loaded() {
            return Err(SymphonyError::Inference(
                "no local model is loaded in Android LiteRT-LM engine".into(),
            ));
        }
        let model_id = curr
            .loaded_model_id
            .unwrap_or_else(|| "android-jni-model".into());

        let local_cancel = CancellationToken::new();
        if let Ok(mut guard) = self.active_cancel.lock() {
            *guard = Some(local_cancel.clone());
        }

        let combined_cancel = CancellationToken::new();
        let cc1 = combined_cancel.clone();
        let lc = local_cancel.clone();
        let driver_for_cancel = self.driver.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = lc.cancelled() => {
                    driver_for_cancel.abort_active_decode();
                    cc1.cancel();
                }
                _ = ext.cancelled() => {
                    driver_for_cancel.abort_active_decode();
                    cc1.cancel();
                }
            }
        });

        let min_interval = max_tok_per_sec
            .filter(|&tps| tps > 0.5)
            .map(|tps| Duration::from_secs_f32(1.0 / tps));

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let driver = self.driver.clone();
        let model_id_clone = model_id.clone();
        let messages_owned: Vec<ChatMessageInput> = messages.to_vec();
        let temp = temperature.unwrap_or_else(|| {
            sampling_preset_for_model(&model_id, thinking_level, false).temperature as f32
        });
        let effective_max_tokens = max_tokens
            .filter(|&limit| limit > 0)
            .unwrap_or_else(|| default_jni_max_tokens(curr.context_length));
        let effective_thought_budget = thought_budget_tokens.filter(|&b| b > 0).or_else(|| {
            thinking_level
                .and_then(|level| level.reasoning_budget())
                .and_then(|b| (b > 0).then_some(b as u32))
        });
        let gen_cancel = combined_cancel.clone();

        let blocking_fut = tokio::task::spawn_blocking(move || {
            let mut push = |piece: &str| {
                let _ = tx.send(piece.to_string());
            };
            driver.generate_chat_streaming(
                &messages_owned,
                &model_id_clone,
                temp,
                effective_max_tokens,
                thinking_level,
                effective_thought_budget,
                cache_prompt,
                min_interval,
                gen_cancel,
                &mut push,
            )
        });

        tokio::pin!(blocking_fut);
        let mut final_res: Option<Result<ChatCompletionOutput>> = None;

        loop {
            tokio::select! {
                maybe_piece = rx.recv() => {
                    if let Some(piece) = maybe_piece {
                        on_delta(&piece);
                    } else if final_res.is_some() {
                        break;
                    }
                }
                join_res = &mut blocking_fut, if final_res.is_none() => {
                    final_res = Some(
                        join_res.map_err(|e| SymphonyError::Inference(format!("JNI decode join error: {e}")))?
                    );
                    rx.close();
                }
            }
        }

        while let Ok(piece) = rx.try_recv() {
            on_delta(&piece);
        }

        if let Ok(mut guard) = self.active_cancel.lock() {
            *guard = None;
        }

        let out = final_res.unwrap_or_else(|| {
            Err(SymphonyError::Inference(
                "JNI decode terminated without output".into(),
            ))
        })?;

        if out.tokens_generated > 0 && out.tok_per_sec > 0.0 {
            self.mutate_status(|s| {
                s.last_tok_per_sec = Some(smooth_tok_per_sec(s.last_tok_per_sec, out.tok_per_sec));
            });
        }

        Ok(out)
    }

    fn mutate_status(&self, f: impl FnOnce(&mut SupervisorStatus)) {
        if let Ok(mut guard) = self.status_snapshot.lock() {
            f(&mut guard);
        }
    }
}
