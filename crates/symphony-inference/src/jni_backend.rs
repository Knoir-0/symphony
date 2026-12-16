//! In-process NDK/JNI `llama.cpp` inference engine for Android 12+ (`arm64-v8a`, Vulkan / ARM NEON)
//! (`PLAN.md` §2 & Phase 5 item 3).
//!
//! Avoids Android SELinux `W^X` / app-data child-process execution blocks by running `llama.cpp`
//! directly inside the Foreground Service address space via `libsymphony_llama_jni.so` C-ABI/JNI,
//! with `<500ms` atomic decode-loop cancellation, immediate RAM weight eviction on user wake,
//! mobile RAM ceiling enforcement (`2–4 GB` safe ceiling), and thermal token-rate throttling.

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_float, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use symphony_core::domain::{
    smooth_tok_per_sec, InferenceBackend, InstalledModel, PlatformTarget, ThinkingLevel,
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

pub const IN_PROCESS_JNI_SENTINEL_PATH: &str = "in-process://libsymphony_llama_jni";

type TokenStreamCallback = unsafe extern "C" fn(*const c_char, *mut c_void);

type FnProbeBackend = unsafe extern "C" fn(*mut c_char, usize) -> i32;
type FnIsRealInference = unsafe extern "C" fn() -> i32;
type FnLoadModel = unsafe extern "C" fn(*const c_char, u32, u32, u32, *mut c_char, usize) -> i32;
type FnUnloadModel = unsafe extern "C" fn() -> i32;
type FnAbort = unsafe extern "C" fn();
type FnSetMinTokenInterval = unsafe extern "C" fn(u32);
type FnIsLoaded = unsafe extern "C" fn() -> i32;
type FnFormatChat = unsafe extern "C" fn(
    *const *const c_char,
    *const *const c_char,
    usize,
    i32,
    *mut c_char,
    usize,
) -> i32;
type FnGenerateStream = unsafe extern "C" fn(
    *const c_char,
    c_float,
    u32,
    u32,
    TokenStreamCallback,
    *mut c_void,
    *mut u32,
    *mut c_float,
    *mut c_char,
    usize,
) -> i32;
type FnGenerateStreamEx = unsafe extern "C" fn(
    *const c_char,
    c_float,
    u32,
    u32,
    u32,
    TokenStreamCallback,
    *mut c_void,
    *mut u32,
    *mut u64,
    *mut u32,
    *mut c_float,
    *mut i32,
    *mut c_char,
    usize,
) -> i32;

/// Pluggable driver trait for in-process `llama.cpp` execution (NDK `libsymphony_llama_jni.so`
/// in production Android APKs, or deterministic embedded drivers in cross-platform soak tests).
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
    fn unload_model(&self) -> Result<()>;
    fn abort_active_decode(&self);
    /// Dynamically updates the active per-token pacing interval mid-generation (0 / `None`
    /// removes pacing) so thermal throttling can engage or relax before hitting a hard yield.
    fn set_live_min_token_interval(&self, _interval: Option<Duration>) {}
    fn is_loaded(&self) -> bool;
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
}

/// Dynamic C-ABI binder to `libsymphony_llama_jni.so` (or `.dylib` on macOS test hosts) loaded via `dlopen`.
pub struct DynamicNdkLlamaDriver {
    _handle: usize,
    fn_load: FnLoadModel,
    fn_unload: FnUnloadModel,
    fn_abort: FnAbort,
    fn_set_min_token_interval: Option<FnSetMinTokenInterval>,
    fn_is_loaded: FnIsLoaded,
    fn_format_chat: Option<FnFormatChat>,
    fn_generate: FnGenerateStream,
    fn_generate_ex: Option<FnGenerateStreamEx>,
    detected_backend: InferenceBackend,
    gpu_label: String,
    has_real_inference: bool,
}

// Safety: Function pointers resolved from a resident shared library (`RTLD_NODELETE` / process lifetime)
// synchronize internal state inside `libsymphony_llama_jni` via C++ `std::mutex` and `std::atomic<bool>`.
unsafe impl Send for DynamicNdkLlamaDriver {}
unsafe impl Sync for DynamicNdkLlamaDriver {}

impl DynamicNdkLlamaDriver {
    /// Opens `libsymphony_llama_jni` from an explicit path or standard Android/OS dynamic linker search paths.
    pub fn open(explicit_lib_path: Option<&Path>) -> Result<Self> {
        let mut candidates: Vec<String> = Vec::new();
        if let Some(p) = explicit_lib_path {
            candidates.push(p.display().to_string());
        }
        if let Ok(env_lib) = std::env::var("SYMPHONY_ANDROID_JNI_LIB") {
            let trimmed = env_lib.trim();
            if !trimmed.is_empty() {
                candidates.push(trimmed.to_string());
            }
        }
        candidates.push("libsymphony_llama_jni.so".to_string());
        #[cfg(target_os = "macos")]
        candidates.push("libsymphony_llama_jni.dylib".to_string());

        let mut loaded_handle: *mut c_void = std::ptr::null_mut();
        for cand in &candidates {
            if let Ok(c_str) = CString::new(cand.as_str()) {
                let handle =
                    unsafe { libc::dlopen(c_str.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
                if !handle.is_null() {
                    loaded_handle = handle;
                    break;
                }
            }
        }

        // Also check `RTLD_DEFAULT` in case Kotlin `System.loadLibrary("symphony_llama_jni")` already loaded symbols globally.
        let lookup_handle = if loaded_handle.is_null() {
            libc::RTLD_DEFAULT
        } else {
            loaded_handle
        };

        unsafe {
            let fn_probe: FnProbeBackend =
                resolve_sym(lookup_handle, b"symphony_ndk_llama_probe_backend\0")?;
            let fn_load: FnLoadModel =
                resolve_sym(lookup_handle, b"symphony_ndk_llama_load_model\0")?;
            let fn_unload: FnUnloadModel =
                resolve_sym(lookup_handle, b"symphony_ndk_llama_unload_model\0")?;
            let fn_abort: FnAbort = resolve_sym(lookup_handle, b"symphony_ndk_llama_abort\0")?;
            let fn_set_min_token_interval: Option<FnSetMinTokenInterval> = resolve_sym(
                lookup_handle,
                b"symphony_ndk_llama_set_min_token_interval_us\0",
            )
            .ok();
            let fn_is_loaded: FnIsLoaded =
                resolve_sym(lookup_handle, b"symphony_ndk_llama_is_loaded\0")?;
            let fn_format_chat: Option<FnFormatChat> =
                resolve_sym(lookup_handle, b"symphony_ndk_llama_format_chat\0").ok();
            let fn_generate: FnGenerateStream =
                resolve_sym(lookup_handle, b"symphony_ndk_llama_generate_stream\0")?;
            let fn_generate_ex: Option<FnGenerateStreamEx> =
                resolve_sym(lookup_handle, b"symphony_ndk_llama_generate_stream_ex\0").ok();
            let has_real_inference = resolve_sym::<FnIsRealInference>(
                lookup_handle,
                b"symphony_ndk_llama_is_real_inference\0",
            )
            .map(|f| f() != 0)
            .unwrap_or(false);

            let mut gpu_buf = vec![0u8; 128];
            let backend_code = fn_probe(gpu_buf.as_mut_ptr() as *mut c_char, gpu_buf.len());
            let gpu_label = c_buf_to_string(&gpu_buf);
            let detected_backend = if backend_code == 1 {
                InferenceBackend::Vulkan
            } else {
                InferenceBackend::CpuNeon
            };

            Ok(Self {
                _handle: loaded_handle as usize,
                fn_load,
                fn_unload,
                fn_abort,
                fn_set_min_token_interval,
                fn_is_loaded,
                fn_format_chat,
                fn_generate,
                fn_generate_ex,
                detected_backend,
                gpu_label: if gpu_label.is_empty() {
                    match detected_backend {
                        InferenceBackend::Vulkan => "Android Vulkan 1.1+ GPU".into(),
                        _ => "ARM64 NEON SIMD".into(),
                    }
                } else {
                    gpu_label
                },
                has_real_inference,
            })
        }
    }
}

unsafe fn resolve_sym<T: Copy>(handle: *mut c_void, symbol_with_nul: &[u8]) -> Result<T> {
    let ptr = libc::dlsym(handle, symbol_with_nul.as_ptr() as *const c_char);
    if ptr.is_null() {
        let name =
            String::from_utf8_lossy(&symbol_with_nul[..symbol_with_nul.len().saturating_sub(1)]);
        return Err(SymphonyError::NotFound(format!(
            "NDK JNI symbol '{name}' not found in libsymphony_llama_jni"
        )));
    }
    Ok(std::mem::transmute_copy(&ptr))
}

fn c_buf_to_string(buf: &[u8]) -> String {
    let nul_pos = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..nul_pos]).trim().to_string()
}

struct CallbackTrampolineCtx<'a> {
    on_delta: &'a mut (dyn FnMut(&str) + Send),
}

unsafe extern "C" fn token_stream_trampoline(piece_ptr: *const c_char, user_data: *mut c_void) {
    if piece_ptr.is_null() || user_data.is_null() {
        return;
    }
    let c_str = CStr::from_ptr(piece_ptr);
    if let Ok(piece) = c_str.to_str() {
        if !piece.is_empty() {
            let ctx = &mut *(user_data as *mut CallbackTrampolineCtx<'_>);
            (ctx.on_delta)(piece);
        }
    }
}

impl EmbeddedLlamaDriver for DynamicNdkLlamaDriver {
    fn backend_kind(&self) -> InferenceBackend {
        self.detected_backend
    }

    fn backend_description(&self) -> String {
        self.gpu_label.clone()
    }

    fn is_mock_stub(&self) -> bool {
        !self.has_real_inference
    }

    fn load_model(
        &self,
        model: &InstalledModel,
        context_length: u32,
        gpu_layers: u32,
        cpu_threads: u32,
    ) -> Result<()> {
        let c_path = CString::new(model.file_path.as_str())
            .map_err(|_| SymphonyError::Validation("invalid NUL in GGUF model path".into()))?;
        let mut err_buf = vec![0u8; 512];
        let rc = unsafe {
            (self.fn_load)(
                c_path.as_ptr(),
                context_length,
                gpu_layers,
                cpu_threads,
                err_buf.as_mut_ptr() as *mut c_char,
                err_buf.len(),
            )
        };
        if rc != 0 {
            let detail = c_buf_to_string(&err_buf);
            return Err(SymphonyError::Inference(if detail.is_empty() {
                format!("NDK llama.cpp load_model failed with code {rc}")
            } else {
                detail
            }));
        }
        Ok(())
    }

    fn unload_model(&self) -> Result<()> {
        let rc = unsafe { (self.fn_unload)() };
        if rc != 0 {
            return Err(SymphonyError::Inference(format!(
                "NDK llama.cpp unload_model returned {rc}"
            )));
        }
        Ok(())
    }

    fn abort_active_decode(&self) {
        unsafe {
            (self.fn_abort)();
        }
    }

    fn set_live_min_token_interval(&self, interval: Option<Duration>) {
        if let Some(f) = self.fn_set_min_token_interval {
            let us = interval
                .map(|d| d.as_micros().min(u32::MAX as u128) as u32)
                .unwrap_or(0);
            unsafe {
                f(us);
            }
        }
    }

    fn is_loaded(&self) -> bool {
        unsafe { (self.fn_is_loaded)() != 0 }
    }

    fn format_chat_messages(
        &self,
        model_id: &str,
        messages: &[ChatMessageInput],
        thinking_level: Option<ThinkingLevel>,
    ) -> Option<String> {
        let fn_format = self.fn_format_chat?;
        let id = model_id.to_ascii_lowercase();
        // Keep Gemma 4 on the specialized Rust formatter so `<|think|>` / `<|channel>thought`
        // controls and multi-turn KV-cache prefix reuse stay exact.
        if id.contains("gemma-4") || id.contains("gemma4") || messages.is_empty() {
            return None;
        }
        let mut c_roles: Vec<CString> = Vec::with_capacity(messages.len());
        let mut c_contents: Vec<CString> = Vec::with_capacity(messages.len());
        let mut total_chars: usize = 0;
        for msg in messages {
            let role = msg.role.trim();
            let content = msg.content.as_text_lossy();
            total_chars = total_chars.saturating_add(content.len()).saturating_add(32);
            c_roles.push(CString::new(role).ok()?);
            c_contents.push(CString::new(content.trim()).ok()?);
        }
        let role_ptrs: Vec<*const c_char> = c_roles.iter().map(|s| s.as_ptr()).collect();
        let content_ptrs: Vec<*const c_char> = c_contents.iter().map(|s| s.as_ptr()).collect();

        let mut buf_len = (total_chars.saturating_mul(2)).max(2_048);
        let mut buf = vec![0u8; buf_len];
        let mut needed = unsafe {
            fn_format(
                role_ptrs.as_ptr(),
                content_ptrs.as_ptr(),
                messages.len(),
                1,
                buf.as_mut_ptr() as *mut c_char,
                buf.len(),
            )
        };
        if needed <= 0 {
            return None;
        }
        if (needed as usize) >= buf_len {
            buf_len = (needed as usize).saturating_add(64);
            buf.resize(buf_len, 0);
            needed = unsafe {
                fn_format(
                    role_ptrs.as_ptr(),
                    content_ptrs.as_ptr(),
                    messages.len(),
                    1,
                    buf.as_mut_ptr() as *mut c_char,
                    buf.len(),
                )
            };
            if needed <= 0 || (needed as usize) >= buf.len() {
                return None;
            }
        }
        let mut formatted = String::from_utf8_lossy(&buf[..(needed as usize)]).into_owned();
        if formatted.is_empty() {
            return None;
        }
        // Apply `<think>` prefill hints for ChatML/Qwen/DeepSeek models that still use native
        // templates when the caller explicitly requested thinking on/off.
        if let Some(enable) = thinking_level.and_then(|l| l.enable_thinking()) {
            let is_think_tag_family = id.contains("qwen")
                || id.contains("deepseek")
                || id.contains("qwq")
                || id.contains("r1");
            if is_think_tag_family {
                if !enable && !formatted.ends_with("</think>\n\n") {
                    formatted.push_str("<think>\n\n</think>\n\n");
                } else if enable && !formatted.ends_with("<think>\n") {
                    formatted.push_str("<think>\n");
                }
            }
        }
        Some(formatted)
    }

    fn generate_streaming(
        &self,
        prompt: &str,
        model_id: &str,
        temperature: f32,
        max_tokens: u32,
        min_token_interval: Option<Duration>,
        cancel: CancellationToken,
        on_delta: &mut (dyn FnMut(&str) + Send),
    ) -> Result<ChatCompletionOutput> {
        self.generate_streaming_with_budget(
            prompt,
            model_id,
            temperature,
            max_tokens,
            None,
            min_token_interval,
            cancel,
            on_delta,
        )
    }

    fn generate_streaming_with_budget(
        &self,
        prompt: &str,
        model_id: &str,
        temperature: f32,
        max_tokens: u32,
        thought_budget_tokens: Option<u32>,
        min_token_interval: Option<Duration>,
        cancel: CancellationToken,
        on_delta: &mut (dyn FnMut(&str) + Send),
    ) -> Result<ChatCompletionOutput> {
        let c_prompt = CString::new(prompt)
            .map_err(|_| SymphonyError::Validation("prompt contains interior NUL byte".into()))?;
        let interval_us = min_token_interval
            .map(|d| d.as_micros().min(u32::MAX as u128) as u32)
            .unwrap_or(0);
        let thought_budget = thought_budget_tokens.unwrap_or(0);

        // Bridge Tokio's `CancellationToken` to the C++ atomic decode abort flag (`<500ms` contract).
        let fn_abort = self.fn_abort;
        let finished = Arc::new(AtomicBool::new(false));
        let finished_guard = finished.clone();
        let cancel_clone = cancel.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                cancel_clone.cancelled().await;
                if !finished_guard.load(Ordering::Acquire) {
                    unsafe {
                        fn_abort();
                    }
                }
            });
        }

        let mut full_content = String::new();
        let mut out_prompt_tokens: u32 = 0;
        let mut out_prefill_ms: u64 = 0;
        let mut out_tokens: u32 = 0;
        let mut out_tps: c_float = 0.0;
        let mut out_truncated: i32 = 0;
        let mut err_buf = vec![0u8; 512];

        let mut forwarding = |piece: &str| {
            full_content.push_str(piece);
            on_delta(piece);
        };
        let mut cb_ctx = CallbackTrampolineCtx {
            on_delta: &mut forwarding,
        };

        let rc = unsafe {
            if let Some(fn_ex) = self.fn_generate_ex {
                fn_ex(
                    c_prompt.as_ptr(),
                    temperature,
                    max_tokens,
                    interval_us,
                    thought_budget,
                    token_stream_trampoline,
                    (&mut cb_ctx as *mut CallbackTrampolineCtx<'_>) as *mut c_void,
                    &mut out_prompt_tokens,
                    &mut out_prefill_ms,
                    &mut out_tokens,
                    &mut out_tps,
                    &mut out_truncated,
                    err_buf.as_mut_ptr() as *mut c_char,
                    err_buf.len(),
                )
            } else {
                (self.fn_generate)(
                    c_prompt.as_ptr(),
                    temperature,
                    max_tokens,
                    interval_us,
                    token_stream_trampoline,
                    (&mut cb_ctx as *mut CallbackTrampolineCtx<'_>) as *mut c_void,
                    &mut out_tokens,
                    &mut out_tps,
                    err_buf.as_mut_ptr() as *mut c_char,
                    err_buf.len(),
                )
            }
        };
        finished.store(true, Ordering::Release);

        // `rc == 1` denotes cooperative abort via `symphony_ndk_llama_abort()` (`<500ms` fast-yield).
        // If `cancel` was NOT triggered by Rust, the abort came out-of-band (e.g. Kotlin emergency
        // eviction) and must NEVER be reported as a clean `Ok` completion with empty/truncated output.
        if rc == 1 && !cancel.is_cancelled() {
            return Err(SymphonyError::Preempted {
                reason: "Android NDK llama.cpp decode aborted natively".into(),
            });
        }
        if rc != 0 && rc != 1 {
            let detail = c_buf_to_string(&err_buf);
            return Err(SymphonyError::Inference(if detail.is_empty() {
                format!("NDK llama.cpp decode failed with code {rc}")
            } else {
                detail
            }));
        }

        let effective_tps = if out_tokens > 0 && out_tps.is_finite() && out_tps > 0.0 {
            out_tps
        } else {
            0.0
        };
        Ok(ChatCompletionOutput {
            content: full_content,
            tokens_generated: out_tokens,
            tok_per_sec: effective_tps,
            model_id: model_id.to_string(),
            prompt_tokens: (out_prompt_tokens > 0).then_some(out_prompt_tokens),
            prefill_ms: (out_prefill_ms > 0).then_some(out_prefill_ms),
            truncated: out_truncated != 0,
        })
    }
}

/// Built-in fallback ARM NEON / CPU embedded driver used when `SYMPHONY_ANDROID_JNI_MOCK=1`
/// or in lightweight unit/soak tests without native `.so` compilation.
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
            InferenceBackend::Vulkan => "Android Vulkan Embedded Engine".into(),
            _ => "Android ARM64 NEON Embedded Engine".into(),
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
            usable_mem_mb: hw.usable_mem_mb,
            cpu_cores: hw.cpu_cores,
            platform: hw.platform,
        }
    }

    /// Attempts to initialize the Android NDK `libsymphony_llama_jni` engine if running on Android
    /// or when `SYMPHONY_ANDROID_JNI_LIB` / `SYMPHONY_ANDROID_JNI_MOCK` is explicitly configured.
    pub fn try_initialize_for_host(hw: &HardwareProfile) -> Option<Self> {
        let explicit_lib = std::env::var("SYMPHONY_ANDROID_JNI_LIB")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let force_mock = std::env::var("SYMPHONY_ANDROID_JNI_MOCK")
            .ok()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));

        if !cfg!(target_os = "android") && explicit_lib.is_none() && !force_mock {
            return None;
        }

        if let Some(ref lib_path) = explicit_lib {
            match DynamicNdkLlamaDriver::open(Some(lib_path)) {
                Ok(drv) => {
                    info!(
                        lib = %lib_path.display(),
                        backend = ?drv.backend_kind(),
                        gpu = %drv.backend_description(),
                        "initialized NDK/JNI llama.cpp shared library driver"
                    );
                    return Some(Self::new(Arc::new(drv), hw));
                }
                Err(err) => {
                    warn!(error = %err, "failed opening explicit SYMPHONY_ANDROID_JNI_LIB");
                }
            }
        }

        #[cfg(target_os = "android")]
        if !force_mock {
            match DynamicNdkLlamaDriver::open(None) {
                Ok(drv) if !drv.is_mock_stub() => {
                    info!(
                        backend = ?drv.backend_kind(),
                        gpu = %drv.backend_description(),
                        "initialized Android NDK/JNI llama.cpp driver"
                    );
                    return Some(Self::new(Arc::new(drv), hw));
                }
                Ok(_) => {
                    warn!(
                        "libsymphony_llama_jni.so was built without native llama.cpp inference; disabling local Android inference so chat routes to paired mesh hosts"
                    );
                }
                Err(err) => {
                    warn!(
                        error = %err,
                        "libsymphony_llama_jni.so not available; disabling local Android inference so chat routes to paired mesh hosts"
                    );
                }
            }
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
        // Enforce mobile memory safety ceiling (`PLAN.md` §7: 2–4 GB safe ceiling / 1.5B–4B tier on Android),
        // using resident RAM footprint for SSD-PLE models (e.g. Gemma 4 E2B/E4B) whose lookup tables stream via mmap.
        if self.platform == PlatformTarget::Android {
            let resident_bytes = crate::catalog::find_catalog_entry(&model.model_id)
                .map(|entry| entry.effective_resident_bytes())
                .unwrap_or(model.size_bytes);
            let model_mb = resident_bytes / (1024 * 1024);
            let max_safe_mb = self.usable_mem_mb.saturating_add(512);
            if model_mb > max_safe_mb || model.param_billions > 8 {
                let msg = format!(
                    "model '{}' ({}B, {} MB resident) exceeds Android safe memory ceiling ({} MB usable; 1.5B–4B Small tier recommended)",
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

        {
            let curr = self.status();
            if curr.state == SupervisorState::Ready
                && curr.loaded_model_id.as_deref() == Some(model.model_id.as_str())
                && self.driver.is_loaded()
            {
                return Ok(curr);
            }
        }

        let _ = self.unload_model().await;

        let max_ctx = if self.platform == PlatformTarget::Android {
            8_192
        } else {
            32_768
        };
        let ctx_len = context_override
            .unwrap_or(model.recommended_context)
            .clamp(2_048, max_ctx);
        let backend = self.driver.backend_kind();
        let gpu_layers = if backend == InferenceBackend::Vulkan {
            99
        } else {
            0
        };
        // Keep Android decode threads within the typical 4-core performance cluster so screen-off
        // cpusets never oversubscribe `ggml_barrier` spin loops (C++ clamps further to live cpuset).
        let threads = if self.platform == PlatformTarget::Android {
            self.cpu_cores.clamp(2, 4)
        } else {
            self.cpu_cores.clamp(2, 6)
        } as u32;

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
            s.last_error = None;
        });

        let driver = self.driver.clone();
        let model_cloned = model.clone();
        let load_res = tokio::task::spawn_blocking(move || {
            driver.load_model(&model_cloned, ctx_len, gpu_layers, threads)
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

        self.mutate_status(|s| {
            s.state = SupervisorState::Ready;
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
                "no local GGUF model is loaded in NDK/JNI llama.cpp engine".into(),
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

        let prompt = self
            .driver
            .format_chat_messages(&model_id, messages, thinking_level)
            .unwrap_or_else(|| format_prompt_for_model(&model_id, messages, thinking_level));
        let min_interval = max_tok_per_sec
            .filter(|&tps| tps > 0.5)
            .map(|tps| Duration::from_secs_f32(1.0 / tps));

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let driver = self.driver.clone();
        let model_id_clone = model_id.clone();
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
            driver.generate_streaming_with_budget(
                &prompt,
                &model_id_clone,
                temp,
                effective_max_tokens,
                effective_thought_budget,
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
