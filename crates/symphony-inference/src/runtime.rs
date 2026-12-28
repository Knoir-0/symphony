use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use symphony_core::config::{NodeConfig, SymphonyPaths};
use symphony_core::domain::{
    validate_llama_extra_args, AgentMessage, ChatAttachmentInput, CustomCatalogEntry,
    CustomModelFormat, Goal, GoalStatus, IdlePolicyConfig, InferenceEngineConfig, InstalledModel,
    KvCacheQuant, LlamaServerSource, MessageRole, ModelInferenceOverride, PlatformTarget,
    ThinkingLevel,
};
use symphony_core::protocol::YieldEvent;
use symphony_core::{Result, SymphonyError, SymphonyStore};
use symphony_idle::{
    create_platform_idle_monitor, BoxFuture, HostActivitySnapshot, IdlePreemptionEngine,
    IdleRuntimeStatus, ModelLifecycleController, OverridableIdleMonitor, PlatformIdleMonitor,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::catalog::{
    curated_gguf_catalog, find_catalog_entry, CatalogModelView, CustomCatalogModelView,
};
use crate::downloader::{CustomModelDownloadRequest, DownloadProgress, GgufDownloadManager};
use crate::profiler::{profile_local_hardware, HardwareProfile};
use crate::supervisor::{
    ChatCompletionOptions, ChatCompletionOutput, ChatMessageInput, LlamaLaunchTuning,
    LlamaServerSupervisor, SupervisorState, SupervisorStatus, ToolChatCompletionOutput,
};
use crate::tool_parser::AgentChatMessage;
use crate::{resolve_llama_server_binary, ResolvedLlamaBinary};

pub const DEFAULT_SYSTEM_PROMPT: &str = "You are Symphony, a fast, privacy-preserving local software engineering assistant running 100% locally on the user's hardware. Provide clear, accurate, concise answers and clean code.";

pub const DEFAULT_CHAT_TITLE: &str = "New Chat";

pub const CHAT_TITLE_SYSTEM_PROMPT: &str = "Generate a concise 3 to 6 word title summarizing the user's message. Respond with ONLY the title in plain text — no quotation marks, no markdown, no prefixes, and no trailing punctuation.";

/// Returns `true` when `title` is empty or the default placeholder `"New Chat"` (case-insensitive).
pub fn is_default_chat_title(title: &str) -> bool {
    let trimmed = title.trim();
    trimmed.is_empty() || trimmed.eq_ignore_ascii_case(DEFAULT_CHAT_TITLE)
}

/// Builds a compact LLM prompt asking for a short chat title summarizing `user_prompt`.
pub fn build_chat_title_messages(user_prompt: &str) -> Vec<ChatMessageInput> {
    let trimmed = user_prompt.trim();
    let clipped: String = if trimmed.chars().count() > 1_200 {
        let mut s: String = trimmed.chars().take(1_200).collect();
        s.push('…');
        s
    } else {
        trimmed.to_string()
    };
    vec![
        ChatMessageInput::text("system", CHAT_TITLE_SYSTEM_PROMPT),
        ChatMessageInput::text("user", clipped),
    ]
}

/// Strips `<think>...</think>` reasoning blocks, markdown/quote wrappers, prefixes, and excess length
/// from an LLM-generated chat title, returning `None` if nothing usable remains.
pub fn sanitize_chat_title(raw: &str) -> Option<String> {
    // Remove `<think>...</think>` blocks (and any unclosed trailing `<think>...`).
    let mut cleaned = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find("<think>") {
        cleaned.push_str(&rest[..start]);
        let after = &rest[start + "<think>".len()..];
        if let Some(end) = after.find("</think>") {
            rest = &after[end + "</think>".len()..];
        } else {
            rest = "";
            break;
        }
    }
    cleaned.push_str(rest);

    // Take the first non-empty line.
    let first_line = cleaned
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;

    let mut title = first_line.to_string();

    // Strip leading markdown heading / list markers.
    title = title
        .trim_start_matches(['#', '-', '*', '•', '>', ' '])
        .trim()
        .to_string();

    // Strip common LLM prefixes like "Title: " or "Summary: ".
    for prefix in ["title:", "summary:", "chat title:"] {
        if title.len() >= prefix.len() && title[..prefix.len()].eq_ignore_ascii_case(prefix) {
            title = title[prefix.len()..].trim().to_string();
        }
    }

    // Strip wrapping markdown bold, quote characters, and trailing sentence punctuation.
    loop {
        let before = title.clone();
        title = title
            .trim_end_matches(['.', ':', ';', ','])
            .trim()
            .to_string();
        if title.starts_with("**") && title.ends_with("**") && title.len() > 4 {
            title = title[2..title.len() - 2].trim().to_string();
        }
        title = title
            .trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '“' | '”' | '‘' | '’'))
            .trim()
            .to_string();
        if title == before {
            break;
        }
    }

    // Collapse consecutive whitespace.
    let collapsed: String = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if is_default_chat_title(&collapsed) {
        return None;
    }

    // Cap length at 64 chars cleanly.
    const MAX_CHARS: usize = 64;
    if collapsed.chars().count() > MAX_CHARS {
        let mut truncated: String = collapsed.chars().take(MAX_CHARS - 1).collect();
        if let Some(last_space) = truncated.rfind(' ') {
            if last_space > MAX_CHARS / 2 {
                truncated.truncate(last_space);
            }
        }
        truncated.push('…');
        Some(truncated)
    } else {
        Some(collapsed)
    }
}

/// Derives a clean, readable chat title directly from `prompt` when no LLM title summarizer
/// is available (e.g., cloud-provider chat with no warm on-device model).
///
/// Prefers the first meaningful line/sentence and truncates cleanly on a word boundary.
pub fn fallback_chat_title_from_prompt(prompt: &str) -> Option<String> {
    const MAX_CHARS: usize = 60;
    const MIN_SENTENCE_CHARS: usize = 12;

    // Pick the first non-empty line that isn't a markdown code fence delimiter.
    let first_line = prompt
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("```") && !line.starts_with("~~~"))?;

    // Strip leading markdown heading / list / blockquote markers and collapse whitespace.
    let stripped = first_line.trim_start_matches(['#', '-', '*', '•', '>', ' ']);
    let collapsed: String = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }

    // If a complete first sentence ends within [MIN_SENTENCE_CHARS, MAX_CHARS], prefer it.
    let chars: Vec<char> = collapsed.chars().collect();
    let mut candidate = None;
    for (idx, &ch) in chars.iter().enumerate() {
        let len_incl = idx + 1;
        if len_incl > MAX_CHARS {
            break;
        }
        let followed_by_space = chars.get(idx + 1).is_some_and(|c| c.is_whitespace());
        if followed_by_space && matches!(ch, '.' | '!' | '?') && len_incl >= MIN_SENTENCE_CHARS {
            let slice_len = if ch == '.' { idx } else { len_incl };
            candidate = Some(chars[..slice_len].iter().collect::<String>());
            break;
        }
    }

    let mut title = if let Some(sentence) = candidate {
        sentence
    } else if chars.len() > MAX_CHARS {
        let mut cut = MAX_CHARS - 1;
        if let Some(last_space) = chars[..cut].iter().rposition(|c| c.is_whitespace()) {
            if last_space > MAX_CHARS / 2 {
                cut = last_space;
            }
        }
        let mut truncated: String = chars[..cut].iter().collect();
        truncated = truncated
            .trim_end_matches(|c: char| {
                c.is_whitespace()
                    || matches!(
                        c,
                        '-' | '—' | '–' | ':' | ';' | ',' | '.' | '(' | '[' | '{' | '/' | '\\'
                    )
            })
            .to_string();
        if truncated.is_empty() {
            return None;
        }
        truncated.push('…');
        truncated
    } else {
        collapsed
    };

    // Strip wrapping markdown bold, quotes, and trailing sentence punctuation (keeping `?`, `!`, `…`).
    loop {
        let before = title.clone();
        title = title
            .trim_end_matches(['.', ':', ';', ','])
            .trim()
            .to_string();
        if title.starts_with("**") && title.ends_with("**") && title.len() > 4 {
            title = title[2..title.len() - 2].trim().to_string();
        }
        title = title
            .trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '“' | '”' | '‘' | '’'))
            .trim()
            .to_string();
        if title == before {
            break;
        }
    }

    if is_default_chat_title(&title) {
        None
    } else {
        Some(title)
    }
}

/// Returns `true` for architectures with Sliding Window Attention or hybrid linear/GQA layers
/// (Gemma 4 / Nemotron Bolt E4B, Qwen 3.5/3.8/4, Ornith 1.5, Qwen3-Coder-Next, gpt-oss, Inkling)
/// whose KV cache grows much more slowly with sequence length than pure full-attention transformers.
pub fn is_lean_kv_architecture(model_id: &str, file_path: &str) -> bool {
    let id = model_id.to_ascii_lowercase();
    let fp = file_path.to_ascii_lowercase();
    let hay = |needle: &str| id.contains(needle) || fp.contains(needle);
    hay("gemma-4")
        || hay("gemma4")
        || hay("nemotron-3.5-bolt-e4b")
        || hay("qwen3.5")
        || hay("qwen3_5")
        || hay("qwen3.8")
        || hay("qwen3_8")
        || hay("qwen4")
        || hay("qwen-4")
        || hay("ornith-1.5")
        || hay("qwen3-coder-next")
        || hay("gpt-oss")
        || hay("inkling")
}

/// Conservatively estimates KV-cache memory (in MiB) for `model` at `ctx_tokens` under `kv_quant`.
pub fn estimate_kv_cache_mib(
    model: &InstalledModel,
    ctx_tokens: u32,
    kv_quant: KvCacheQuant,
) -> u64 {
    let lean = is_lean_kv_architecture(&model.model_id, &model.file_path);
    // Conservative KiB per token at Balanced (`q8_0` K / `q4_0` V).
    let kib_per_tok: u64 = if lean {
        match model.param_billions {
            0..=4 => 16,
            5..=14 => 28,
            15..=36 => 48,
            _ => 64,
        }
    } else {
        match model.param_billions {
            0..=4 => 32,
            5..=14 => 64,
            15..=36 => 96,
            _ => 128,
        }
    };
    let balanced_mib = ((ctx_tokens as u64).saturating_mul(kib_per_tok)) / 1_024;
    let scaled = match kv_quant {
        KvCacheQuant::Balanced => balanced_mib,
        KvCacheQuant::Compact => (balanced_mib.saturating_mul(65)) / 100,
    };
    scaled.max(64)
}

/// Computes the effective `--ctx-size` for a model on the local host when no explicit override
/// was supplied, using the default `Balanced` KV-cache quantization profile.
pub fn effective_context_for_hardware(
    hardware: &HardwareProfile,
    model: &InstalledModel,
    context_override: Option<u32>,
) -> Option<u32> {
    effective_context_for_hardware_with_quant(
        hardware,
        model,
        context_override,
        KvCacheQuant::Balanced,
    )
}

/// Maximum safe context window (in tokens) for Android devices based on total and usable RAM.
///
/// LiteRT-LM allocates unquantized GPU/NPU KV caches plus accelerator scratch buffers, so Android
/// caps are intentionally more conservative than desktop `llama.cpp` quantized-KV tiers to prevent
/// `lmkd` kills and GPU driver OOM reboots:
/// - `< 12 GB` RAM: up to `8K` (`8_192`)
/// - `12 GB` tier (`>= 12_000 MB` total, `>= 3_500 MB` usable): up to `16K` (`16_384`)
/// - `16+ GB` flagship/tablet tier (`>= 15_000 MB` total, `>= 6_000 MB` usable): up to `32K` (`32_768`)
pub fn android_max_context_for_ram(total_ram_mb: u64, usable_mem_mb: u64) -> u32 {
    if total_ram_mb >= 15_000 && usable_mem_mb >= 6_000 {
        32_768
    } else if total_ram_mb >= 12_000 && usable_mem_mb >= 3_500 {
        16_384
    } else {
        8_192
    }
}

/// Computes the effective `--ctx-size` for a model on the local host:
/// - Honors explicit `context_override` directly.
/// - Caps downward on `LinuxArm64` (`8K`), tight-RAM Android devices (`4K–8K`), and `<= 4 GiB`
///   discrete GPUs (`8K–16K`) to prevent OOM.
/// - Scales upward automatically on high-RAM desktop hosts (up to `128K`–`256K`) and high-RAM
///   Android devices (up to `16K`–`32K`) when usable memory leaves comfortable KV-cache headroom.
pub fn effective_context_for_hardware_with_quant(
    hardware: &HardwareProfile,
    model: &InstalledModel,
    context_override: Option<u32>,
    kv_quant: KvCacheQuant,
) -> Option<u32> {
    if let Some(c) = context_override {
        return Some(c);
    }
    let resident_bytes = crate::catalog::find_catalog_entry(&model.model_id)
        .map(|entry| entry.effective_resident_bytes())
        .unwrap_or(model.size_bytes);
    let model_mb = resident_bytes / (1024 * 1024);

    if hardware.platform == PlatformTarget::LinuxArm64 {
        return Some(model.recommended_context.min(8_192));
    }
    if hardware.platform == PlatformTarget::Android {
        let max_ctx = android_max_context_for_ram(hardware.total_ram_mb, hardware.usable_mem_mb);
        // Tight-RAM Android devices: cap downward to 4K when model + OS safety buffer exceeds
        // usable memory so LiteRT-LM GPU/NPU KV allocation does not trigger `lmkd` or reboots.
        if model_mb.saturating_add(1_536) > hardware.usable_mem_mb {
            let safe_cap = model.recommended_context.min(4_096);
            return (safe_cap < model.recommended_context).then_some(safe_cap);
        }
        if model.recommended_context > max_ctx {
            return Some(max_ctx);
        }
        if model.recommended_context < 8_192 {
            return None;
        }
        // LiteRT-LM uses unquantized KV caches + GPU/NPU scratch buffers (~2.5x llama.cpp Q8/Q4),
        // so require at least 2 GiB OS/runtime headroom before scaling above recommended_context.
        let headroom_mb = hardware
            .usable_mem_mb
            .saturating_sub(model_mb)
            .saturating_sub(2_048);
        if headroom_mb < 1_024 {
            return None;
        }
        let kv_budget_mb = (headroom_mb.saturating_mul(45)) / 100;
        for &tier in &[32_768u32, 16_384] {
            let litert_kv_mib =
                (estimate_kv_cache_mib(model, tier, kv_quant).saturating_mul(5)) / 2;
            if tier <= max_ctx && tier > model.recommended_context && litert_kv_mib <= kv_budget_mb
            {
                return Some(tier);
            }
        }
        return None;
    }
    if hardware
        .discrete_vram_mb
        .is_some_and(|vram_mb| vram_mb <= 4_096)
    {
        let cap = if model_mb >= 2_048 { 8_192 } else { 16_384 };
        return Some(model.recommended_context.min(cap));
    }

    // Desktop Auto up-scaling when the host has generous memory headroom after model weights
    // and a 2 GiB safety buffer for compute scratch / runtime overhead.
    let headroom_mb = hardware
        .usable_mem_mb
        .saturating_sub(model_mb)
        .saturating_sub(2_048);
    if headroom_mb < 4_096 {
        return None;
    }

    let kv_budget_mb = (headroom_mb.saturating_mul(60)) / 100;
    let lean = is_lean_kv_architecture(&model.model_id, &model.file_path);
    let candidates: &[u32] = if lean {
        &[262_144, 131_072, 65_536]
    } else {
        &[131_072, 65_536]
    };

    candidates.iter().copied().find(|&tier| {
        tier > model.recommended_context
            && estimate_kv_cache_mib(model, tier, kv_quant) <= kv_budget_mb
    })
}

/// Computes a conservative `--cache-ram` ceiling (in MiB) for `llama-server`'s in-RAM prompt
/// cache based on available host memory after reserving model weights and OS/KV headroom.
/// Returns `0` on memory-constrained hosts (`LinuxArm64` or `< 2 GiB` headroom) to avoid swap
/// thrashing, and caps at `4096 MiB` on high-RAM desktops.
pub fn effective_cache_ram_mib(hardware: &HardwareProfile, model: &InstalledModel) -> u32 {
    effective_cache_ram_mib_for_context(
        hardware,
        model,
        model.recommended_context,
        KvCacheQuant::Balanced,
    )
}

/// Context-aware `--cache-ram` ceiling (in MiB) that accounts for the active KV-cache footprint
/// so large context windows (`>= 128K`) do not compete with a multi-GiB prompt cache on unified
/// memory hosts.
pub fn effective_cache_ram_mib_for_context(
    hardware: &HardwareProfile,
    model: &InstalledModel,
    ctx_tokens: u32,
    kv_quant: KvCacheQuant,
) -> u32 {
    if hardware.platform == PlatformTarget::LinuxArm64 {
        return 0;
    }
    let resident_bytes = crate::catalog::find_catalog_entry(&model.model_id)
        .map(|entry| entry.effective_resident_bytes())
        .unwrap_or(model.size_bytes);
    let model_mb = resident_bytes / (1024 * 1024);
    let extra_kv_mb = if ctx_tokens > 65_536 {
        estimate_kv_cache_mib(model, ctx_tokens, kv_quant)
    } else {
        0
    };
    let headroom_mb = hardware
        .total_ram_mb
        .saturating_sub(model_mb)
        .saturating_sub(4_096)
        .saturating_sub(extra_kv_mb);
    if headroom_mb < 2_048 {
        return 0;
    }
    ((headroom_mb / 4).clamp(512, 4_096)) as u32
}

/// Computes hardware-aware `llama-server` launch flags for `model` on `hardware` using default
/// context length and `Balanced` KV-cache quantization.
pub fn effective_launch_tuning(
    hardware: &HardwareProfile,
    backend: symphony_core::domain::InferenceBackend,
    model: &InstalledModel,
) -> LlamaLaunchTuning {
    effective_launch_tuning_with_options(
        hardware,
        backend,
        model,
        model.recommended_context,
        KvCacheQuant::Balanced,
    )
}

/// Computes hardware-aware `llama-server` launch flags for `model` on `hardware` with an explicit
/// resolved context length and KV-cache quantization profile.
pub fn effective_launch_tuning_with_options(
    hardware: &HardwareProfile,
    backend: symphony_core::domain::InferenceBackend,
    model: &InstalledModel,
    ctx_tokens: u32,
    kv_quant: KvCacheQuant,
) -> LlamaLaunchTuning {
    let cache_ram_mib = Some(effective_cache_ram_mib_for_context(
        hardware, model, ctx_tokens, kv_quant,
    ));
    // Only stream Per-Layer Embeddings / Engram tables lazily from SSD via CPU when the full
    // un-offloaded model plus active KV cache does not comfortably fit in usable memory with
    // ~2 GiB compute/runtime headroom.
    let full_size_bytes = crate::catalog::find_catalog_entry(&model.model_id)
        .map(|entry| entry.size_bytes)
        .unwrap_or(model.size_bytes);
    let full_model_mb = full_size_bytes / (1024 * 1024);
    let kv_mb = estimate_kv_cache_mib(model, ctx_tokens, kv_quant);
    let ssd_ple_offload =
        full_model_mb.saturating_add(kv_mb).saturating_add(2_048) > hardware.usable_mem_mb;

    // On constrained discrete GPUs (<= 4 GiB VRAM, or when model + KV leaves < 2.5 GiB for
    // prompt-processing compute scratch buffers), halve `--ubatch-size` to 512 so large-vocab
    // models (e.g. Gemma 4 12B on a 10 GiB RTX 3080) do not OOM allocating `pp` buffers.
    let tight_discrete_vram = hardware.discrete_vram_mb.is_some_and(|vram_mb| {
        vram_mb <= 4_096
            || full_model_mb.saturating_add(kv_mb).saturating_add(2_560) > hardware.usable_mem_mb
    });
    let ubatch_size = if backend == symphony_core::domain::InferenceBackend::CpuNeon {
        None
    } else if tight_discrete_vram {
        Some(512)
    } else {
        Some(1_024)
    };

    // On <= 8 GiB discrete GPUs, keep mmproj in host RAM so the 640 MB–2 GB vision projector
    // does not crowd LLM layers out of VRAM.
    let no_mmproj_offload = hardware
        .discrete_vram_mb
        .is_some_and(|vram_mb| vram_mb <= 8_192);

    LlamaLaunchTuning {
        cache_ram_mib,
        ubatch_size,
        ssd_ple_offload,
        no_mmproj_offload,
        load_mmproj: false,
        kv_cache_quant: kv_quant,
        ..LlamaLaunchTuning::default()
    }
}

/// Combined snapshot of hardware sizing, curated GGUF catalog, custom catalog, installed models, and active downloads.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelsInventorySnapshot {
    pub hardware: HardwareProfile,
    pub catalog: Vec<CatalogModelView>,
    #[serde(default)]
    pub custom_catalog: Vec<CustomCatalogModelView>,
    pub installed: Vec<InstalledModel>,
    pub downloads: Vec<DownloadProgress>,
    pub supervisor: SupervisorStatus,
    pub llama_server: Option<ResolvedLlamaBinary>,
    /// Persisted user context-window override (`None` = hardware-aware Auto).
    #[serde(default)]
    pub context_length_override: Option<u32>,
    /// Persisted per-model context-window overrides (`model_id -> tokens`).
    #[serde(default)]
    pub model_context_overrides: BTreeMap<String, u32>,
    /// Host-computed effective context windows (`model_id -> tokens`) for each installed model.
    #[serde(default)]
    pub model_effective_contexts: BTreeMap<String, u32>,
    /// Persisted KV-cache quantization profile (`balanced` or `compact`).
    #[serde(default)]
    pub kv_cache_quant: KvCacheQuant,
    /// Persisted device/engine-level inference settings (`llama-server` / `LiteRT-LM`).
    #[serde(default)]
    pub inference_engine: InferenceEngineConfig,
    /// Persisted `llama-server` binary discovery source (`SystemPreferred` vs `SymphonyManaged`).
    #[serde(default)]
    pub llama_server_source: LlamaServerSource,
    /// Persisted per-model inference overrides (`model_id -> override`).
    #[serde(default)]
    pub model_inference_overrides: BTreeMap<String, ModelInferenceOverride>,
}

/// Result of a persisted local chat turn.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatTurnResponse {
    pub goal_id: Uuid,
    pub user_message: AgentMessage,
    pub assistant_message: AgentMessage,
    pub tokens_generated: u32,
    pub tok_per_sec: f32,
    pub model_id: String,
    #[serde(default)]
    pub routed_node_id: Option<String>,
    #[serde(default)]
    pub routed_display_name: Option<String>,
}

/// Result of executing a preemptible inference subtask on an idle worker node (`PLAN.md` §5 & §6.2).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum PreemptibleCompletionOutcome {
    Completed(ChatCompletionOutput),
    Yielded(YieldEvent),
}

/// Result of executing a structured multi-turn, tool-aware preemptible subtask on an idle worker node.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum PreemptibleToolCompletionOutcome {
    Completed(ToolChatCompletionOutput),
    Yielded(YieldEvent),
}

/// RAII guard that unregisters a chat goal's cancellation token when its turn finishes.
pub struct GoalTurnGuard {
    cancels: Arc<Mutex<HashMap<Uuid, (u64, CancellationToken)>>>,
    goal_id: Uuid,
    seq: u64,
}

impl Drop for GoalTurnGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.cancels.lock() {
            if guard
                .get(&self.goal_id)
                .is_some_and(|(seq, _)| *seq == self.seq)
            {
                guard.remove(&self.goal_id);
            }
        }
    }
}

/// Unified local inference coordinator shared by `symphony-daemon` and `symphony-app` fallback mode.
#[derive(Clone)]
pub struct LocalInferenceRuntime {
    paths: SymphonyPaths,
    store: SymphonyStore,
    hardware: HardwareProfile,
    downloader: GgufDownloadManager,
    supervisor: LlamaServerSupervisor,
    node_config: Arc<Mutex<NodeConfig>>,
    idle_monitor: Arc<OverridableIdleMonitor>,
    idle_engine: Arc<OnceLock<IdlePreemptionEngine>>,
    idle_poll_interval: Duration,
    goal_cancels: Arc<Mutex<HashMap<Uuid, (u64, CancellationToken)>>>,
    next_cancel_seq: Arc<AtomicU64>,
}

struct RuntimeLifecycleBridge {
    runtime: LocalInferenceRuntime,
}

impl ModelLifecycleController for RuntimeLifecycleBridge {
    fn has_warm_model(&self) -> bool {
        self.runtime.supervisor.status_snapshot_sync().state == SupervisorState::Ready
    }

    fn can_warm_model(&self) -> bool {
        self.runtime.resolve_llama_binary().is_some()
            && self
                .runtime
                .store
                .list_installed_models()
                .map(|m| !m.is_empty())
                .unwrap_or(false)
    }

    fn has_active_local_inference(&self) -> bool {
        self.runtime.has_active_local_inference()
    }

    fn warm_default_model(&self) -> BoxFuture<'_, Result<Option<String>>> {
        Box::pin(async move {
            if self.has_active_local_inference() {
                return Ok(None);
            }
            self.runtime.ensure_model_ready(None).await?;
            Ok(self.runtime.supervisor.status().await.loaded_model_id)
        })
    }

    fn abort_and_evict(&self, unload_weights: bool) -> BoxFuture<'_, Result<u32>> {
        Box::pin(async move {
            let started = Instant::now();
            self.runtime.supervisor.abort_active_generation();
            if unload_weights {
                let _ = self.runtime.supervisor.unload_model().await;
            }
            Ok(started.elapsed().as_millis() as u32)
        })
    }

    fn on_throttle_target_changed(&self, target_tps: Option<f32>) {
        self.runtime.supervisor.set_thermal_throttle_tps(target_tps);
    }
}

impl LocalInferenceRuntime {
    pub fn new(
        paths: SymphonyPaths,
        store: SymphonyStore,
        node_config: NodeConfig,
    ) -> Result<Self> {
        Self::with_idle_monitor(
            paths,
            store,
            node_config,
            create_platform_idle_monitor(),
            Duration::from_millis(150),
        )
    }

    pub fn with_idle_monitor(
        paths: SymphonyPaths,
        store: SymphonyStore,
        node_config: NodeConfig,
        idle_monitor: Arc<OverridableIdleMonitor>,
        idle_poll_interval: Duration,
    ) -> Result<Self> {
        let mut hardware = profile_local_hardware();
        hardware.platform = node_config.platform;
        if hardware.platform == PlatformTarget::Android
            && !matches!(
                hardware.recommended_backend,
                symphony_core::domain::InferenceBackend::Npu
                    | symphony_core::domain::InferenceBackend::Vulkan
                    | symphony_core::domain::InferenceBackend::CpuNeon
            )
        {
            hardware.recommended_backend = symphony_core::domain::InferenceBackend::Npu;
        }
        if hardware.platform == PlatformTarget::LinuxArm64
            && !matches!(
                hardware.recommended_backend,
                symphony_core::domain::InferenceBackend::CpuNeon
                    | symphony_core::domain::InferenceBackend::Vulkan
            )
        {
            hardware.recommended_backend = symphony_core::domain::InferenceBackend::CpuNeon;
            hardware.gpu_name = "Linux ARM64 NEON CPU".to_string();
        }
        let downloader = GgufDownloadManager::new(paths.clone(), store.clone())?;
        let llama_pid_file = paths.data_dir.join("llama-server.pid");
        LlamaServerSupervisor::reap_stale_pid_file(&llama_pid_file);
        let mut supervisor =
            LlamaServerSupervisor::new(hardware.recommended_backend)?.with_pid_file(llama_pid_file);
        if let Some(jni_engine) =
            crate::jni_backend::InProcessLlamaEngine::try_initialize_for_host(&hardware)
        {
            hardware.recommended_backend =
                jni_engine.resolved_binary_descriptor().recommended_backend;
            supervisor = supervisor.with_embedded_jni(jni_engine);
        }
        Ok(Self {
            paths,
            store,
            hardware,
            downloader,
            supervisor,
            node_config: Arc::new(Mutex::new(node_config)),
            idle_monitor,
            idle_engine: Arc::new(OnceLock::new()),
            idle_poll_interval,
            goal_cancels: Arc::new(Mutex::new(HashMap::new())),
            next_cancel_seq: Arc::new(AtomicU64::new(1)),
        })
    }

    pub fn paths(&self) -> &SymphonyPaths {
        &self.paths
    }

    pub fn store(&self) -> &SymphonyStore {
        &self.store
    }

    pub fn hardware_profile(&self) -> &HardwareProfile {
        &self.hardware
    }

    pub fn downloader(&self) -> &GgufDownloadManager {
        &self.downloader
    }

    pub fn supervisor(&self) -> &LlamaServerSupervisor {
        &self.supervisor
    }

    pub fn idle_monitor(&self) -> &Arc<OverridableIdleMonitor> {
        &self.idle_monitor
    }

    /// Lazily starts (or returns) the `<500ms` `IdlePreemptionEngine`. Must be called within a Tokio runtime.
    pub fn ensure_idle_engine(&self) -> IdlePreemptionEngine {
        self.idle_engine
            .get_or_init(|| {
                let cfg = self.node_config().unwrap_or_else(|_| {
                    NodeConfig::default_for_local_host("Symphony Node", self.hardware.platform)
                });
                let monitor: Arc<dyn PlatformIdleMonitor> = self.idle_monitor.clone();
                let controller: Arc<dyn ModelLifecycleController> =
                    Arc::new(RuntimeLifecycleBridge {
                        runtime: self.clone(),
                    });
                IdlePreemptionEngine::start(
                    cfg.node_id,
                    cfg.platform,
                    cfg.idle_policy,
                    monitor,
                    controller,
                    self.idle_poll_interval,
                )
            })
            .clone()
    }

    pub fn idle_status(&self) -> IdleRuntimeStatus {
        if let Some(engine) = self.idle_engine.get() {
            return engine.status();
        }
        let cfg = self.node_config().unwrap_or_else(|_| {
            NodeConfig::default_for_local_host("Symphony Node", self.hardware.platform)
        });
        let mut snap = self.idle_monitor.sample().unwrap_or_default();
        snap.power.thermal = symphony_idle::effective_thermal_status(&cfg.idle_policy, &snap);
        let (eligible, blocking) =
            match symphony_idle::evaluate_idle_guardrails(&cfg.idle_policy, &snap) {
                Ok(true) => (true, None),
                Ok(false) => (false, Some(symphony_core::domain::YieldReason::UserInput)),
                Err(r) => (false, Some(r)),
            };
        let thermal_cap = symphony_idle::evaluate_thermal_throttle_tok_per_sec(
            cfg.platform,
            &cfg.idle_policy,
            &snap,
        );
        let throttle_target_tok_per_sec = symphony_idle::evaluate_effective_tok_per_sec_cap(
            cfg.platform,
            &cfg.idle_policy,
            &snap,
        );
        IdleRuntimeStatus {
            state: if eligible {
                symphony_core::domain::NodeLifecycleState::IdleEligible
            } else {
                symphony_core::domain::NodeLifecycleState::ActiveUser
            },
            snapshot: snap,
            policy: cfg.idle_policy,
            idle_eligible_now: eligible,
            blocking_reason: blocking,
            active_lease_id: None,
            last_yield_event: None,
            thermal_cooldown_remaining_secs: 0,
            thermal_throttled: thermal_cap.is_some(),
            throttle_target_tok_per_sec,
        }
    }

    pub fn set_idle_override_snapshot(&self, snap: Option<HostActivitySnapshot>) {
        self.idle_monitor.set_memory_override(snap);
    }

    pub fn shutdown_idle_engine(&self) {
        if let Some(engine) = self.idle_engine.get() {
            engine.shutdown();
        }
    }

    pub fn update_idle_policy(&self, mut policy: IdlePolicyConfig) -> Result<IdlePolicyConfig> {
        let updated = self.update_node_config(|cfg| {
            policy.screen_guard = !policy.share_while_active;
            if matches!(
                cfg.platform,
                PlatformTarget::LinuxX86_64 | PlatformTarget::LinuxArm64
            ) {
                policy.game_guard = true;
            }
            cfg.idle_policy = policy;
        })?;
        Ok(updated.idle_policy)
    }

    pub fn node_config(&self) -> Result<NodeConfig> {
        self.node_config
            .lock()
            .map(|c| c.clone())
            .map_err(|_| SymphonyError::Validation("node config mutex poisoned".into()))
    }

    pub fn set_share_enabled(&self, enabled: bool) -> Result<bool> {
        let updated = self.update_node_config(|cfg| {
            cfg.idle_policy.share_enabled = enabled;
        })?;
        Ok(updated.idle_policy.share_enabled)
    }

    pub fn code_exec_enabled(&self) -> bool {
        self.node_config()
            .map(|c| {
                c.capabilities
                    .contains(&symphony_core::domain::NodeCapability::CodeExec)
            })
            .unwrap_or(false)
    }

    /// Opts a primary dev host (`MacBook` / `LinuxLaptop`) into or out of `code_exec` (`PLAN.md` §4.3).
    pub fn set_code_exec_enabled(&self, enabled: bool) -> Result<bool> {
        let cfg = self.node_config()?;
        if enabled && !cfg.platform.supports_code_exec_host() {
            return Err(SymphonyError::Validation(format!(
                "device class {:?} cannot enable code_exec host tools by Symphony security policy",
                cfg.platform
            )));
        }
        let updated = self.update_node_config(|c| {
            let cap = symphony_core::domain::NodeCapability::CodeExec;
            if enabled {
                if !c.capabilities.contains(&cap) {
                    c.capabilities.push(cap);
                }
            } else {
                c.capabilities.retain(|x| *x != cap);
            }
        })?;
        Ok(updated
            .capabilities
            .contains(&symphony_core::domain::NodeCapability::CodeExec))
    }

    pub fn update_node_config<F>(&self, mutator: F) -> Result<NodeConfig>
    where
        F: FnOnce(&mut NodeConfig),
    {
        let mut guard = self
            .node_config
            .lock()
            .map_err(|_| SymphonyError::Validation("node config mutex poisoned".into()))?;
        mutator(&mut guard);
        guard.save(&self.paths)?;
        let cloned = guard.clone();
        drop(guard);
        if let Some(engine) = self.idle_engine.get() {
            engine.update_policy(cloned.idle_policy.clone());
        }
        Ok(cloned)
    }

    pub fn resolve_llama_binary(&self) -> Option<ResolvedLlamaBinary> {
        if let Some(jni_engine) = self.supervisor.embedded_jni() {
            return Some(jni_engine.resolved_binary_descriptor());
        }
        let cfg = self.node_config().ok()?;
        let mut resolved = resolve_llama_server_binary(&cfg.llama_server_source, &self.paths)?;
        resolved.recommended_backend = self.hardware.recommended_backend;
        Some(resolved)
    }

    pub fn sync_thermal_throttle(&self) {
        let st = self.idle_status();
        self.supervisor
            .set_thermal_throttle_tps(st.throttle_target_tok_per_sec);
    }

    pub async fn models_inventory(&self) -> Result<ModelsInventorySnapshot> {
        let raw_installed = self.store.list_installed_models()?;
        let mut installed = Vec::with_capacity(raw_installed.len());
        for mut m in raw_installed {
            if Path::new(&m.file_path).is_file() {
                if m.thinking_levels.is_none() {
                    if let Some(cat) = find_catalog_entry(&m.model_id) {
                        m.thinking_levels = cat.thinking_levels;
                    }
                }
                installed.push(m);
            } else {
                let _ = self.store.remove_installed_model(&m.model_id);
            }
        }

        let installed_ids: HashSet<&str> = installed.iter().map(|m| m.model_id.as_str()).collect();
        let installed_shas: HashSet<String> = installed
            .iter()
            .map(|m| m.sha256.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();

        let (
            context_length_override,
            model_context_overrides,
            kv_cache_quant,
            inference_engine,
            llama_server_source,
            model_inference_overrides,
        ) = self
            .node_config()
            .map(|c| {
                (
                    c.context_length_override,
                    c.model_context_overrides,
                    c.kv_cache_quant,
                    c.inference_engine,
                    c.llama_server_source,
                    c.model_inference_overrides,
                )
            })
            .unwrap_or_else(|_| {
                (
                    None,
                    BTreeMap::new(),
                    KvCacheQuant::Balanced,
                    InferenceEngineConfig::default(),
                    LlamaServerSource::default(),
                    BTreeMap::new(),
                )
            });

        let model_effective_contexts: BTreeMap<String, u32> = installed
            .iter()
            .map(|m| (m.model_id.clone(), self.resolve_effective_context(m)))
            .collect();

        let catalog = curated_gguf_catalog()
            .into_iter()
            .map(|entry| {
                let fit_badge = entry.evaluate_fit(self.hardware.usable_mem_mb);
                let is_installed = installed_ids.contains(entry.model_id.as_str());
                let lan_peers = self.downloader.peers_having_sha256(&entry.sha256);
                let synthetic = InstalledModel {
                    model_id: entry.model_id.clone(),
                    display_name: entry.display_name.clone(),
                    file_path: entry
                        .primary_filename
                        .clone()
                        .unwrap_or_else(|| entry.model_id.clone()),
                    size_bytes: entry.size_bytes,
                    sha256: entry.sha256.clone(),
                    quantization: entry.quantization.clone(),
                    param_billions: entry.param_billions,
                    recommended_context: entry.recommended_context,
                    source_url: Some(entry.download_url.clone()),
                    bench_tok_per_sec: None,
                    mmproj_path: None,
                    supports_vision: entry.supports_vision,
                    supports_audio: entry.supports_audio,
                    thinking_levels: entry.thinking_levels.clone(),
                    installed_at: Utc::now(),
                };
                let effective_context = Some(self.resolve_effective_context(&synthetic));
                CatalogModelView {
                    entry,
                    fit_badge,
                    is_installed,
                    lan_peers,
                    effective_context,
                }
            })
            .collect();

        let custom_catalog = self
            .store
            .list_custom_catalog_entries(false)
            .unwrap_or_default()
            .into_iter()
            .map(|entry| {
                let fit_badge = entry.evaluate_fit(self.hardware.usable_mem_mb);
                let sha_lower = entry.sha256.trim().to_ascii_lowercase();
                let is_installed = installed_ids.contains(entry.id.as_str())
                    || (!sha_lower.is_empty() && installed_shas.contains(&sha_lower));
                let is_compatible = entry.format.is_compatible_with(self.hardware.platform);
                let lan_peers = if sha_lower.is_empty() {
                    Vec::new()
                } else {
                    self.downloader.peers_having_sha256(&sha_lower)
                };
                CustomCatalogModelView {
                    entry,
                    fit_badge,
                    is_installed,
                    is_compatible,
                    lan_peers,
                }
            })
            .collect();

        let downloads = self.downloader.list_downloads();
        let supervisor = self.supervisor.status().await;
        let llama_server = self.resolve_llama_binary();

        Ok(ModelsInventorySnapshot {
            hardware: self.hardware.clone(),
            catalog,
            custom_catalog,
            installed,
            downloads,
            supervisor,
            llama_server,
            context_length_override,
            model_context_overrides,
            model_effective_contexts,
            kv_cache_quant,
            inference_engine,
            llama_server_source,
            model_inference_overrides,
        })
    }

    pub fn start_catalog_download(&self, model_id: &str) -> Result<DownloadProgress> {
        let entry = find_catalog_entry(model_id).ok_or_else(|| {
            SymphonyError::NotFound(format!("catalog model '{model_id}' not found"))
        })?;
        self.downloader.spawn_catalog_download(entry)
    }

    pub async fn start_custom_download(
        &self,
        req: CustomModelDownloadRequest,
    ) -> Result<DownloadProgress> {
        let entry = self.downloader.resolve_custom_download_entry(req).await?;
        let (node_id, node_name) = self
            .node_config()
            .map(|c| (c.node_id.as_str().to_string(), c.display_name))
            .unwrap_or_default();
        let custom_entry = CustomCatalogEntry {
            id: entry.model_id.clone(),
            display_name: entry.display_name.clone(),
            format: CustomModelFormat::infer_from_hint(&entry.download_url),
            source_url: Some(entry.download_url.clone()),
            sha256: entry.sha256.clone(),
            size_bytes: entry.size_bytes,
            quantization: entry.quantization.clone(),
            param_billions: entry.param_billions,
            recommended_context: entry.recommended_context,
            added_by_node_id: node_id,
            added_by_node_name: node_name,
            updated_at: Utc::now(),
            deleted_at: None,
        };
        let _ = self.store.upsert_custom_catalog_entry(&custom_entry);
        self.downloader.spawn_catalog_download(entry)
    }

    pub fn start_custom_catalog_download(&self, entry_id: &str) -> Result<DownloadProgress> {
        let entry = self
            .store
            .get_custom_catalog_entry(entry_id)?
            .filter(|e| e.deleted_at.is_none())
            .ok_or_else(|| {
                SymphonyError::NotFound(format!("custom catalog model '{entry_id}' not found"))
            })?;
        if !entry.format.is_compatible_with(self.hardware.platform) {
            return Err(SymphonyError::Validation(format!(
                "Model '{}' uses {} format which is not compatible with this device.",
                entry.display_name,
                entry.format.as_str()
            )));
        }
        self.downloader
            .spawn_catalog_download(entry.to_model_catalog_entry())
    }

    pub fn delete_custom_catalog_entry(&self, entry_id: &str) -> Result<bool> {
        self.store.delete_custom_catalog_entry(entry_id)
    }

    pub fn cancel_download(&self, model_id: &str) -> bool {
        self.downloader.cancel_download(model_id)
    }

    pub async fn import_local_gguf(
        &self,
        path: PathBuf,
        display_name: Option<String>,
    ) -> Result<InstalledModel> {
        let installed = self
            .downloader
            .import_local_gguf(path, display_name)
            .await?;
        let (node_id, node_name) = self
            .node_config()
            .map(|c| (c.node_id.as_str().to_string(), c.display_name))
            .unwrap_or_default();
        let custom_entry = CustomCatalogEntry {
            id: installed.model_id.clone(),
            display_name: installed.display_name.clone(),
            format: CustomModelFormat::infer_from_hint(&installed.file_path),
            source_url: installed.source_url.clone(),
            sha256: installed.sha256.clone(),
            size_bytes: installed.size_bytes,
            quantization: installed.quantization.clone(),
            param_billions: installed.param_billions,
            recommended_context: installed.recommended_context,
            added_by_node_id: node_id,
            added_by_node_name: node_name,
            updated_at: Utc::now(),
            deleted_at: None,
        };
        let _ = self.store.upsert_custom_catalog_entry(&custom_entry);
        Ok(installed)
    }

    pub async fn delete_installed_model(&self, model_id: &str) -> Result<bool> {
        let sup = self.supervisor.status().await;
        if sup.loaded_model_id.as_deref() == Some(model_id) {
            let _ = self.supervisor.unload_model().await;
        }

        let Some(removed) = self.store.remove_installed_model(model_id)? else {
            return Ok(false);
        };

        // Only unlink files on disk if they live inside Symphony's managed `models_dir`.
        let file_path = Path::new(&removed.file_path);
        if let Ok(canon_models_dir) = self.paths.models_dir.canonicalize() {
            if let Ok(canon_file) = file_path.canonicalize() {
                if canon_file.starts_with(&canon_models_dir) {
                    let _ = tokio::fs::remove_file(&canon_file).await;
                }
            }
            if let Some(ref mmproj_str) = removed.mmproj_path {
                if let Ok(canon_mm) = Path::new(mmproj_str).canonicalize() {
                    if canon_mm.starts_with(&canon_models_dir) {
                        let _ = tokio::fs::remove_file(&canon_mm).await;
                    }
                }
            }
            if let Some(entry) = find_catalog_entry(&removed.model_id) {
                for shard in entry.extra_shards {
                    let shard_path = self.paths.models_dir.join(&shard.filename);
                    if let Ok(canon_shard) = shard_path.canonicalize() {
                        if canon_shard.starts_with(&canon_models_dir) {
                            let _ = tokio::fs::remove_file(&canon_shard).await;
                        }
                    }
                }
            }
        }
        Ok(true)
    }

    /// Resolves the effective context window (in tokens) that `model` will boot with on this host,
    /// honoring per-model override -> global runtime override -> hardware-aware Auto + platform clamp.
    pub fn resolve_effective_context(&self, model: &InstalledModel) -> u32 {
        let (model_ctx_override, cfg_ctx_override, kv_quant) = self
            .node_config()
            .map(|c| {
                (
                    c.model_context_overrides.get(&model.model_id).copied(),
                    c.context_length_override,
                    c.kv_cache_quant,
                )
            })
            .unwrap_or((None, None, KvCacheQuant::Balanced));
        let requested_ctx = model_ctx_override.or(cfg_ctx_override);
        let raw = effective_context_for_hardware_with_quant(
            &self.hardware,
            model,
            requested_ctx,
            kv_quant,
        )
        .unwrap_or(model.recommended_context);
        let max_ctx = if self.hardware.platform == PlatformTarget::Android {
            android_max_context_for_ram(self.hardware.total_ram_mb, self.hardware.usable_mem_mb)
        } else {
            262_144
        };
        raw.clamp(2_048, max_ctx)
    }

    pub async fn load_model(
        &self,
        model_id: &str,
        context_override: Option<u32>,
    ) -> Result<SupervisorStatus> {
        self.load_model_inner(model_id, context_override, false)
            .await
    }

    async fn load_model_inner(
        &self,
        model_id: &str,
        context_override: Option<u32>,
        only_if_unloaded: bool,
    ) -> Result<SupervisorStatus> {
        let model = self
            .store
            .get_installed_model(model_id)?
            .ok_or_else(|| SymphonyError::NotFound(format!("installed model '{model_id}'")))?;

        let llama_bin = self.resolve_llama_binary().ok_or_else(|| {
            if self.hardware.platform == PlatformTarget::Android {
                SymphonyError::NotFound(
                    "Local on-device Android llama.cpp inference is not bundled in this build. Route execution to Auto or a paired desktop host instead.".into(),
                )
            } else {
                SymphonyError::NotFound(
                    "llama-server executable not found in PATH or Symphony bin directory. Install llama.cpp (e.g. `brew install llama.cpp` on macOS or build/install `llama-server` on Linux).".into(),
                )
            }
        })?;

        let (model_ctx_override, cfg_ctx_override, kv_quant, engine_cfg, model_override) = self
            .node_config()
            .map(|c| {
                (
                    c.model_context_overrides.get(&model.model_id).copied(),
                    c.context_length_override,
                    c.kv_cache_quant,
                    c.inference_engine,
                    c.model_inference_overrides
                        .get(&model.model_id)
                        .cloned()
                        .unwrap_or_default(),
                )
            })
            .unwrap_or_else(|_| {
                (
                    None,
                    None,
                    KvCacheQuant::Balanced,
                    InferenceEngineConfig::default(),
                    ModelInferenceOverride::default(),
                )
            });
        let requested_ctx = context_override.or(model_ctx_override).or(cfg_ctx_override);
        let effective_ctx = effective_context_for_hardware_with_quant(
            &self.hardware,
            &model,
            requested_ctx,
            kv_quant,
        );
        let resolved_ctx = effective_ctx.unwrap_or(model.recommended_context);
        let mut launch_tuning = effective_launch_tuning_with_options(
            &self.hardware,
            llama_bin.recommended_backend,
            &model,
            resolved_ctx,
            kv_quant,
        );
        launch_tuning.gpu_offload = engine_cfg.gpu_offload;
        launch_tuning.cpu_threads = engine_cfg.cpu_threads;
        launch_tuning.flash_attention = engine_cfg.flash_attention;
        launch_tuning.speculative_decoding = model_override
            .speculative_decoding
            .unwrap_or(engine_cfg.speculative_decoding);
        launch_tuning.extra_args = engine_cfg.extra_args;
        launch_tuning.android_accelerator = engine_cfg.android_accelerator;
        if let Some(no_mmproj_offload) = model_override.no_mmproj_offload {
            launch_tuning.no_mmproj_offload = no_mmproj_offload;
        }

        let status = if only_if_unloaded {
            self.supervisor
                .load_model_if_unloaded_with_tuning(
                    &llama_bin.path,
                    llama_bin.recommended_backend,
                    &model,
                    effective_ctx,
                    launch_tuning,
                )
                .await?
        } else {
            self.supervisor
                .load_model_with_tuning(
                    &llama_bin.path,
                    llama_bin.recommended_backend,
                    &model,
                    effective_ctx,
                    launch_tuning,
                )
                .await?
        };

        if status.loaded_model_id.as_deref() == Some(model.model_id.as_str()) {
            if let Some(ref levels) = status.thinking_levels {
                let _ = self
                    .store
                    .update_model_thinking_levels(&model.model_id, levels);
            }

            if let Ok(mut guard) = self.node_config.lock() {
                guard.preferred_model_id = Some(model.model_id.clone());
                let _ = guard.save(&self.paths);
            }
        }

        Ok(status)
    }

    pub async fn unload_model(&self) -> Result<SupervisorStatus> {
        self.supervisor.unload_model().await
    }

    /// Returns `true` when a local chat turn, model startup, or raw generation stream is active.
    pub fn is_inference_busy(&self) -> bool {
        let has_active_goal_turn = self
            .goal_cancels
            .lock()
            .map(|g| !g.is_empty())
            .unwrap_or(false);
        let is_starting = self.supervisor.status_snapshot_sync().state == SupervisorState::Starting;
        has_active_goal_turn || is_starting || self.supervisor.is_generation_in_flight()
    }

    fn sanitize_context_override(&self, context_length: Option<u32>) -> Option<u32> {
        context_length.filter(|&c| c > 0).map(|c| {
            let max_ctx = if self.hardware.platform == PlatformTarget::Android {
                android_max_context_for_ram(self.hardware.total_ram_mb, self.hardware.usable_mem_mb)
            } else {
                262_144
            };
            c.clamp(2_048, max_ctx)
        })
    }

    /// Persists local inference context-window and KV-cache quantization preferences.
    /// Reloads the active local model only when idle so in-flight generations are never aborted.
    pub async fn update_inference_settings(
        &self,
        context_length_override: Option<u32>,
        kv_cache_quant: KvCacheQuant,
    ) -> Result<SupervisorStatus> {
        let sanitized_ctx = self.sanitize_context_override(context_length_override);

        self.update_node_config(|cfg| {
            cfg.context_length_override = sanitized_ctx;
            cfg.kv_cache_quant = kv_cache_quant;
        })?;

        let current = self.supervisor.status().await;
        if current.state == SupervisorState::Ready && !self.is_inference_busy() {
            if let Some(model_id) = current.loaded_model_id.as_deref() {
                return self.load_model(model_id, None).await;
            }
        }
        Ok(current)
    }

    /// Persists or clears a per-model context-window override without loading or swapping models.
    /// If `model_id` is already the active loaded model and inference is idle, reloads it cleanly.
    pub async fn set_model_context_override(
        &self,
        model_id: &str,
        context_length: Option<u32>,
    ) -> Result<SupervisorStatus> {
        let trimmed = model_id.trim();
        if trimmed.is_empty() {
            return Err(SymphonyError::Validation(
                "model_id must not be empty".into(),
            ));
        }
        let sanitized_ctx = self.sanitize_context_override(context_length);

        self.update_node_config(|cfg| {
            if let Some(ctx) = sanitized_ctx {
                cfg.model_context_overrides.insert(trimmed.to_string(), ctx);
            } else {
                cfg.model_context_overrides.remove(trimmed);
            }
        })?;

        let current = self.supervisor.status().await;
        if current.state == SupervisorState::Ready
            && current.loaded_model_id.as_deref() == Some(trimmed)
            && !self.is_inference_busy()
        {
            return self.load_model(trimmed, None).await;
        }
        Ok(current)
    }

    /// Persists device/engine-level inference settings (`llama-server` / `LiteRT-LM`) and optional
    /// `llama_server_source`. Validates `extra_args` against Symphony-managed flags and reloads
    /// the active local model only when idle.
    pub async fn update_engine_config(
        &self,
        mut engine: InferenceEngineConfig,
        llama_server_source: Option<LlamaServerSource>,
    ) -> Result<SupervisorStatus> {
        engine.extra_args =
            validate_llama_extra_args(&engine.extra_args).map_err(SymphonyError::Validation)?;
        let max_threads = if self.hardware.platform == PlatformTarget::Android {
            8
        } else {
            64
        };
        engine.cpu_threads = engine
            .cpu_threads
            .filter(|&t| t > 0)
            .map(|t| t.clamp(1, max_threads));

        if let Some(LlamaServerSource::SystemPreferred {
            explicit_path: Some(ref p),
        }) = llama_server_source
        {
            if !p.as_os_str().is_empty() && !p.is_file() {
                return Err(SymphonyError::Validation(format!(
                    "custom llama-server binary not found at {}",
                    p.display()
                )));
            }
        }

        self.update_node_config(|cfg| {
            cfg.inference_engine = engine;
            if let Some(source) = llama_server_source {
                cfg.llama_server_source = source;
            }
        })?;

        let current = self.supervisor.status().await;
        if current.state == SupervisorState::Ready && !self.is_inference_busy() {
            if let Some(model_id) = current.loaded_model_id.as_deref() {
                return self.load_model(model_id, None).await;
            }
        }
        Ok(current)
    }

    /// Persists or clears per-model inference overrides (`no_mmproj_offload`, `speculative_decoding`).
    /// Reloads the active model only if it matches `model_id` and inference is idle.
    pub async fn set_model_inference_override(
        &self,
        model_id: &str,
        override_cfg: Option<ModelInferenceOverride>,
    ) -> Result<SupervisorStatus> {
        let trimmed = model_id.trim();
        if trimmed.is_empty() {
            return Err(SymphonyError::Validation(
                "model_id must not be empty".into(),
            ));
        }

        self.update_node_config(|cfg| match override_cfg {
            Some(ov) if !ov.is_empty() => {
                cfg.model_inference_overrides
                    .insert(trimmed.to_string(), ov);
            }
            _ => {
                cfg.model_inference_overrides.remove(trimmed);
            }
        })?;

        let current = self.supervisor.status().await;
        if current.state == SupervisorState::Ready
            && current.loaded_model_id.as_deref() == Some(trimmed)
            && !self.is_inference_busy()
        {
            return self.load_model(trimmed, None).await;
        }
        Ok(current)
    }

    /// Registers a per-goal cancellation token for an in-flight chat or agent turn.
    /// Dropping the returned [`GoalTurnGuard`] automatically unregisters the token.
    pub fn begin_goal_turn(&self, goal_id: Uuid) -> (CancellationToken, GoalTurnGuard) {
        let token = CancellationToken::new();
        let seq = self.next_cancel_seq.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut guard) = self.goal_cancels.lock() {
            guard.insert(goal_id, (seq, token.clone()));
        }
        (
            token,
            GoalTurnGuard {
                cancels: Arc::clone(&self.goal_cancels),
                goal_id,
                seq,
            },
        )
    }

    /// Cancels only the in-flight generation associated with `goal_id`, leaving other concurrent
    /// chat sessions untouched.
    pub fn abort_goal_generation(&self, goal_id: Uuid) -> bool {
        let token = self
            .goal_cancels
            .lock()
            .ok()
            .and_then(|guard| guard.get(&goal_id).map(|(_, tok)| tok.clone()));
        if let Some(tok) = token {
            tok.cancel();
            true
        } else {
            false
        }
    }

    /// Returns `true` while a local user-initiated chat/Orchestrate turn or model load is active
    /// on this node, so idle-sharing guardrails do not evict or cancel foreground on-device chat.
    pub fn has_active_local_inference(&self) -> bool {
        let has_active_goal_turn = self
            .goal_cancels
            .lock()
            .map(|g| !g.is_empty())
            .unwrap_or(false);
        let is_starting = self.supervisor.status_snapshot_sync().state == SupervisorState::Starting;
        has_active_goal_turn || is_starting || self.supervisor.is_generation_in_flight()
    }

    /// Aborts only the active supervisor/embedded decode stream without cancelling unrelated
    /// local user `goal_cancels` tokens (used when preempting an idle-shared worker subtask).
    pub fn abort_supervisor_generation(&self) -> bool {
        self.supervisor.abort_active_generation()
    }

    pub fn abort_generation(&self) -> bool {
        let mut aborted_any = false;
        if let Ok(guard) = self.goal_cancels.lock() {
            for (_, tok) in guard.values() {
                tok.cancel();
                aborted_any = true;
            }
        }
        self.supervisor.abort_active_generation() || aborted_any
    }

    /// Synchronously marks any active preemptible subtask lease as cancelled on `IdlePreemptionEngine`
    /// so urgent OS interrupts (e.g. Android screen wake) never race `finish_computing` and swallow
    /// the `YieldEvent`.
    pub fn mark_active_subtask_preempted_sync(&self) -> bool {
        self.idle_engine
            .get()
            .map(|engine| engine.cancel_active_lease_sync())
            .unwrap_or(false)
    }

    pub fn list_chat_sessions(&self) -> Result<Vec<Goal>> {
        self.store.list_goals()
    }

    pub fn create_chat_session(&self, title: Option<String>) -> Result<Goal> {
        self.create_chat_session_in_workspace(None, title)
    }

    pub fn create_chat_session_in_workspace(
        &self,
        workspace_id: Option<Uuid>,
        title: Option<String>,
    ) -> Result<Goal> {
        let cfg = self.node_config()?;
        let clean_title = title
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "New Chat".to_string());
        let goal =
            self.store
                .create_goal(workspace_id, &clean_title, &clean_title, Some(cfg.node_id))?;
        let _ = self.store.update_goal_status(goal.id, GoalStatus::Idle);
        Ok(self.store.get_goal(goal.id)?.unwrap_or(goal))
    }

    pub fn delete_chat_session(&self, goal_id: Uuid) -> Result<bool> {
        self.store.delete_goal(goal_id)
    }

    pub fn list_chat_messages(&self, goal_id: Uuid) -> Result<Vec<AgentMessage>> {
        self.store.list_messages_for_goal(goal_id)
    }

    /// Sends a user prompt (with optional multimodal attachments) to the local `llama-server`
    /// (auto-loading a preferred/installed model if needed), streams tokens through `on_delta`,
    /// and persists both messages in SQLite WAL.
    pub async fn send_chat_turn<F>(
        &self,
        goal_id: Uuid,
        content: &str,
        attachments: &[ChatAttachmentInput],
        opts: ChatCompletionOptions,
        on_delta: F,
    ) -> Result<ChatTurnResponse>
    where
        F: FnMut(&str) + Send,
    {
        let model_id_hint = opts.model_id_hint;
        let thinking_level = opts.thinking_level;
        let external_cancel = opts.cancel_token;
        let trimmed = content.trim();
        if trimmed.is_empty() && attachments.is_empty() {
            return Err(SymphonyError::Validation(
                "chat prompt cannot be empty".into(),
            ));
        }

        // Ensure goal exists.
        if self.store.get_goal(goal_id)?.is_none() {
            return Err(SymphonyError::NotFound(format!("chat session {goal_id}")));
        }

        let (cancel_token, _cancel_guard) = match external_cancel {
            Some(tok) => (tok, None),
            None => {
                let (tok, guard) = self.begin_goal_turn(goal_id);
                (tok, Some(guard))
            }
        };
        if cancel_token.is_cancelled() {
            return Err(SymphonyError::Inference("generation cancelled".into()));
        }

        // Ensure a model is loaded in `llama-server` (or hot-swap if `model_id_hint` differs).
        tokio::select! {
            biased;
            _ = cancel_token.cancelled() => {
                return Err(SymphonyError::Inference("generation cancelled".into()));
            }
            res = self.ensure_model_ready(model_id_hint.as_deref()) => res?,
        }
        let sup_status = self.supervisor.status().await;
        let (needs_vision, needs_audio) =
            crate::attachments::required_modalities_for_inputs(attachments);
        if needs_vision && !sup_status.supports_vision {
            return Err(SymphonyError::Validation(
                "The loaded model does not have vision (mmproj) enabled. Download its vision projector in Models or choose a vision-capable model/peer.".into(),
            ));
        }
        if needs_audio && !sup_status.supports_audio {
            return Err(SymphonyError::Validation(
                "The loaded model does not support audio input. Select an audio-capable model (e.g. Gemma 4 E2B/E4B) with its projector installed.".into(),
            ));
        }

        let persisted_attachments =
            crate::attachments::persist_chat_attachments(&self.paths, attachments)?;

        let cfg = self.node_config()?;
        let user_msg = self.store.append_message_with_attachments(
            goal_id,
            None,
            MessageRole::User,
            Some(cfg.node_id.clone()),
            trimmed,
            persisted_attachments,
        )?;

        let history = self.store.list_messages_for_goal(goal_id)?;
        let mut llm_messages = Vec::with_capacity(history.len() + 1);
        llm_messages.push(ChatMessageInput::text("system", DEFAULT_SYSTEM_PROMPT));
        for m in history {
            let role = match m.sender_role {
                MessageRole::User => "user",
                MessageRole::Conductor | MessageRole::Worker => "assistant",
                MessageRole::System => "system",
            };
            if role == "assistant" {
                if let Some(last) = llm_messages
                    .last_mut()
                    .filter(|msg| msg.role == "assistant")
                {
                    last.content.push_text_paragraph(&m.content);
                    continue;
                }
            }
            let include_media = sup_status.supports_vision || sup_status.supports_audio;
            let msg_content = crate::attachments::build_message_content_with_attachments(
                &self.paths,
                &m.content,
                &m.attachments,
                include_media,
            )?;
            llm_messages.push(ChatMessageInput {
                role: role.to_string(),
                content: msg_content,
            });
        }

        self.sync_thermal_throttle();
        let completion = self
            .supervisor
            .stream_chat_completion(
                &llm_messages,
                ChatCompletionOptions::new()
                    .with_thinking(thinking_level)
                    .with_cancel(Some(cancel_token.clone())),
                on_delta,
            )
            .await?;

        if cancel_token.is_cancelled() && completion.content.trim().is_empty() {
            return Err(SymphonyError::Inference("generation cancelled".into()));
        }

        let _ = self
            .store
            .update_model_benchmark(&completion.model_id, completion.tok_per_sec);

        let assistant_msg = self.store.append_message(
            goal_id,
            None,
            MessageRole::Conductor,
            Some(cfg.node_id.clone()),
            &completion.content,
        )?;

        Ok(ChatTurnResponse {
            goal_id,
            user_message: user_msg,
            assistant_message: assistant_msg,
            tokens_generated: completion.tokens_generated,
            tok_per_sec: completion.tok_per_sec,
            model_id: completion.model_id,
            routed_node_id: Some(cfg.node_id.to_string()),
            routed_display_name: Some(cfg.display_name),
        })
    }

    /// Uses the local LLM to generate a concise 3–6 word chat title summarizing `prompt`.
    pub async fn summarize_chat_title(
        &self,
        prompt: &str,
        model_id_hint: Option<String>,
    ) -> Result<Option<String>> {
        let trimmed = prompt.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        self.ensure_model_ready(model_id_hint.as_deref()).await?;
        let messages = build_chat_title_messages(trimmed);
        self.sync_thermal_throttle();
        let completion = self
            .supervisor
            .stream_chat_completion(
                &messages,
                ChatCompletionOptions::new()
                    .with_temperature(Some(0.2))
                    .with_max_tokens(Some(64))
                    .with_thinking(Some(ThinkingLevel::Off))
                    .with_cache_prompt(false),
                |_| {},
            )
            .await?;
        Ok(sanitize_chat_title(&completion.content))
    }

    /// Ensures a GGUF model is warm in the supervised `llama-server`, auto-loading the requested,
    /// preferred, or most recently installed model on demand.
    pub async fn ensure_model_ready(&self, model_id_hint: Option<&str>) -> Result<()> {
        let current_sup = self.supervisor.status().await;
        if let Some(requested_id) = model_id_hint {
            if current_sup.state != SupervisorState::Ready
                || current_sup.loaded_model_id.as_deref() != Some(requested_id)
            {
                self.load_model(requested_id, None).await?;
            }
            return Ok(());
        }

        if current_sup.state != SupervisorState::Ready {
            let preferred = self.node_config().ok().and_then(|c| c.preferred_model_id);
            let installed = self.store.list_installed_models()?;
            let chosen = preferred
                .and_then(|pid| {
                    installed
                        .iter()
                        .find(|m| m.model_id == pid)
                        .map(|m| m.model_id.clone())
                })
                .or_else(|| installed.first().map(|m| m.model_id.clone()))
                .ok_or_else(|| {
                    SymphonyError::Validation(
                        "No GGUF model is installed yet. Open Models Library to download or import a model first.".into(),
                    )
                })?;
            self.load_model_inner(&chosen, None, true).await?;
        }
        Ok(())
    }

    /// Serves a streaming chat completion requested by an authenticated remote LAN mesh peer over mTLS 1.3.
    pub async fn stream_ephemeral_chat_for_peer<F>(
        &self,
        messages: &[ChatMessageInput],
        opts: ChatCompletionOptions,
        on_delta: F,
    ) -> Result<ChatCompletionOutput>
    where
        F: FnMut(&str) + Send,
    {
        let cfg = self.node_config()?;
        if !cfg.idle_policy.share_enabled {
            return Err(SymphonyError::Validation(
                "Peer node currently has 'Share Idle Compute' paused".into(),
            ));
        }
        if messages.is_empty() {
            return Err(SymphonyError::Validation(
                "remote chat messages list cannot be empty".into(),
            ));
        }

        self.ensure_model_ready(opts.model_id_hint.as_deref())
            .await?;
        self.sync_thermal_throttle();
        let completion = self
            .supervisor
            .stream_chat_completion(messages, opts, on_delta)
            .await?;
        let _ = self
            .store
            .update_model_benchmark(&completion.model_id, completion.tok_per_sec);
        Ok(completion)
    }

    /// Serves a streaming tool-aware multi-turn chat completion requested by an authenticated
    /// remote LAN mesh peer over mTLS 1.3.
    pub async fn stream_ephemeral_chat_with_tools_for_peer<F>(
        &self,
        messages: &[AgentChatMessage],
        tools: Option<&[serde_json::Value]>,
        opts: ChatCompletionOptions,
        on_delta: F,
    ) -> Result<ToolChatCompletionOutput>
    where
        F: FnMut(&str) + Send,
    {
        let cfg = self.node_config()?;
        if !cfg.idle_policy.share_enabled {
            return Err(SymphonyError::Validation(
                "Peer node currently has 'Share Idle Compute' paused".into(),
            ));
        }
        if messages.is_empty() {
            return Err(SymphonyError::Validation(
                "remote chat messages list cannot be empty".into(),
            ));
        }

        self.ensure_model_ready(opts.model_id_hint.as_deref())
            .await?;
        self.sync_thermal_throttle();
        let completion = self
            .supervisor
            .stream_chat_completion_with_tools(messages, tools, opts, on_delta)
            .await?;
        let _ = self
            .store
            .update_model_benchmark(&completion.model_id, completion.tok_per_sec);
        Ok(completion)
    }

    /// Executes a preemptible inference subtask on an idle worker node (`PLAN.md` §5 & §6.2):
    /// - Enforces idle, power, thermal, and handheld game guardrails before accepting the lease;
    /// - Streams tokens while monitoring host sensors every `<75ms`;
    /// - On user wake, unplug, thermal spike, or game launch, aborts generation + unloads VRAM/RAM in `<500ms`
    ///   and returns `PreemptibleCompletionOutcome::Yielded(YieldEvent)` with partial output.
    pub async fn execute_preemptible_subtask<F>(
        &self,
        task_id: Uuid,
        lease_id: Uuid,
        messages: &[ChatMessageInput],
        opts: ChatCompletionOptions,
        mut on_delta: F,
    ) -> Result<PreemptibleCompletionOutcome>
    where
        F: FnMut(&str) + Send,
    {
        let model_id_hint = opts.model_id_hint;
        let temperature = opts.temperature;
        let max_tokens = opts.max_tokens;
        let thinking_level = opts.thinking_level;
        let thought_budget_tokens = opts.thought_budget_tokens;
        let client_cancel = opts.cancel_token;
        if messages.is_empty() {
            return Err(SymphonyError::Validation(
                "subtask messages list cannot be empty".into(),
            ));
        }

        let engine = self.ensure_idle_engine();
        let _ = engine.refresh_now().await;
        let mut handle = engine.begin_computing(task_id, lease_id)?;
        let preempt_tok = handle.cancellation_token();
        let client_tok = client_cancel.unwrap_or_default();
        let combined_tok = tokio_util::sync::CancellationToken::new();
        {
            let p = preempt_tok.clone();
            let c = client_tok.clone();
            let out_tok = combined_tok.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = p.cancelled() => out_tok.cancel(),
                    _ = c.cancelled() => out_tok.cancel(),
                    _ = out_tok.cancelled() => {}
                }
            });
        }

        // Load or reuse warm model while honoring `<500ms` preemption even during cold-start!
        let ready_res = tokio::select! {
            _ = preempt_tok.cancelled() => {
                let ev = self.resolve_yield_event(&mut handle, &engine, task_id, lease_id).await;
                return Ok(PreemptibleCompletionOutcome::Yielded(ev));
            }
            _ = client_tok.cancelled() => {
                combined_tok.cancel();
                engine.finish_computing(lease_id).await;
                return Err(SymphonyError::Network("conductor disconnected during model warmup".into()));
            }
            r = self.ensure_model_ready(model_id_hint.as_deref()) => r,
        };

        if let Err(err) = ready_res {
            combined_tok.cancel();
            if handle.is_preempted() {
                let ev = self
                    .resolve_yield_event(&mut handle, &engine, task_id, lease_id)
                    .await;
                return Ok(PreemptibleCompletionOutcome::Yielded(ev));
            }
            engine.finish_computing(lease_id).await;
            return Err(err);
        }

        self.sync_thermal_throttle();
        let stream_res = self
            .supervisor
            .stream_chat_completion(
                messages,
                ChatCompletionOptions::new()
                    .with_temperature(temperature)
                    .with_max_tokens(max_tokens)
                    .with_thinking(thinking_level)
                    .with_thought_budget(thought_budget_tokens)
                    .with_cancel(Some(combined_tok.clone())),
                |delta| {
                    handle.record_delta(delta);
                    on_delta(delta);
                },
            )
            .await;
        combined_tok.cancel();

        if handle.is_preempted() {
            let ev = self
                .resolve_yield_event(&mut handle, &engine, task_id, lease_id)
                .await;
            return Ok(PreemptibleCompletionOutcome::Yielded(ev));
        }
        if client_tok.is_cancelled() {
            engine.finish_computing(lease_id).await;
            return Err(SymphonyError::Network(
                "conductor disconnected during subtask decode".into(),
            ));
        }

        match stream_res {
            Ok(out) => {
                engine.finish_computing(lease_id).await;
                if out.tokens_generated > 0 && out.tok_per_sec > 0.0 {
                    let _ = self
                        .store
                        .update_model_benchmark(&out.model_id, out.tok_per_sec);
                }
                Ok(PreemptibleCompletionOutcome::Completed(out))
            }
            Err(err) => {
                if let Some(ev) = handle.take_yield_event().await {
                    return Ok(PreemptibleCompletionOutcome::Yielded(ev));
                }
                engine.finish_computing(lease_id).await;
                Err(err)
            }
        }
    }

    /// Executes a structured multi-turn, tool-aware inference subtask (`AgentChatMessage` + optional
    /// OpenAI `tools` JSON) while enforcing the exact same `<500ms` fast-yield preemption contract
    /// and on-demand model warmup as [`Self::execute_preemptible_subtask`].
    pub async fn execute_preemptible_subtask_with_tools<F>(
        &self,
        task_id: Uuid,
        lease_id: Uuid,
        messages: &[AgentChatMessage],
        tools: Option<&[serde_json::Value]>,
        opts: ChatCompletionOptions,
        mut on_delta: F,
    ) -> Result<PreemptibleToolCompletionOutcome>
    where
        F: FnMut(&str) + Send,
    {
        let model_id_hint = opts.model_id_hint;
        let temperature = opts.temperature;
        let max_tokens = opts.max_tokens;
        let thinking_level = opts.thinking_level;
        let thought_budget_tokens = opts.thought_budget_tokens;
        let client_cancel = opts.cancel_token;
        if messages.is_empty() {
            return Err(SymphonyError::Validation(
                "subtask messages list cannot be empty".into(),
            ));
        }

        let engine = self.ensure_idle_engine();
        let _ = engine.refresh_now().await;
        let mut handle = engine.begin_computing(task_id, lease_id)?;
        let preempt_tok = handle.cancellation_token();
        let client_tok = client_cancel.unwrap_or_default();
        let combined_tok = tokio_util::sync::CancellationToken::new();
        {
            let p = preempt_tok.clone();
            let c = client_tok.clone();
            let out_tok = combined_tok.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = p.cancelled() => out_tok.cancel(),
                    _ = c.cancelled() => out_tok.cancel(),
                    _ = out_tok.cancelled() => {}
                }
            });
        }

        let ready_res = tokio::select! {
            _ = preempt_tok.cancelled() => {
                let ev = self.resolve_yield_event(&mut handle, &engine, task_id, lease_id).await;
                return Ok(PreemptibleToolCompletionOutcome::Yielded(ev));
            }
            _ = client_tok.cancelled() => {
                combined_tok.cancel();
                engine.finish_computing(lease_id).await;
                return Err(SymphonyError::Network("conductor disconnected during model warmup".into()));
            }
            r = self.ensure_model_ready(model_id_hint.as_deref()) => r,
        };

        if let Err(err) = ready_res {
            combined_tok.cancel();
            if handle.is_preempted() {
                let ev = self
                    .resolve_yield_event(&mut handle, &engine, task_id, lease_id)
                    .await;
                return Ok(PreemptibleToolCompletionOutcome::Yielded(ev));
            }
            engine.finish_computing(lease_id).await;
            return Err(err);
        }

        self.sync_thermal_throttle();
        let stream_res = self
            .supervisor
            .stream_chat_completion_with_tools(
                messages,
                tools,
                ChatCompletionOptions::new()
                    .with_temperature(temperature)
                    .with_max_tokens(max_tokens)
                    .with_thinking(thinking_level)
                    .with_thought_budget(thought_budget_tokens)
                    .with_cancel(Some(combined_tok.clone())),
                |delta| {
                    handle.record_delta(delta);
                    on_delta(delta);
                },
            )
            .await;
        combined_tok.cancel();

        if handle.is_preempted() {
            let ev = self
                .resolve_yield_event(&mut handle, &engine, task_id, lease_id)
                .await;
            return Ok(PreemptibleToolCompletionOutcome::Yielded(ev));
        }
        if client_tok.is_cancelled() {
            engine.finish_computing(lease_id).await;
            return Err(SymphonyError::Network(
                "conductor disconnected during subtask decode".into(),
            ));
        }

        match stream_res {
            Ok(out) => {
                engine.finish_computing(lease_id).await;
                if out.tokens_generated > 0 && out.tok_per_sec > 0.0 {
                    let _ = self
                        .store
                        .update_model_benchmark(&out.model_id, out.tok_per_sec);
                }
                Ok(PreemptibleToolCompletionOutcome::Completed(out))
            }
            Err(err) => {
                if let Some(ev) = handle.take_yield_event().await {
                    return Ok(PreemptibleToolCompletionOutcome::Yielded(ev));
                }
                engine.finish_computing(lease_id).await;
                Err(err)
            }
        }
    }

    async fn resolve_yield_event(
        &self,
        handle: &mut symphony_idle::PreemptionHandle,
        engine: &IdlePreemptionEngine,
        task_id: Uuid,
        lease_id: Uuid,
    ) -> YieldEvent {
        if let Some(ev) = handle.take_yield_event().await {
            return ev;
        }
        // Fallback: if `cancel_token` fired synchronously before `execute_preemption` finished,
        // synthesize a canonical `YieldEvent` so the caller always receives `Yielded` (never `Completed`).
        let (generated_tokens, partial_output) = handle.progress_snapshot();
        let status = engine.status();
        let reason = status
            .blocking_reason
            .unwrap_or(symphony_core::domain::YieldReason::ScreenOn);
        let worker_node_id = self
            .node_config()
            .map(|c| c.node_id)
            .unwrap_or_else(|_| symphony_core::domain::NodeId::new("node_local").unwrap());
        engine.finish_computing(lease_id).await;
        YieldEvent {
            task_id,
            lease_id,
            worker_node_id,
            reason,
            generated_tokens,
            partial_output,
            abort_latency_ms: 0,
            occurred_at: chrono::Utc::now(),
        }
    }

    /// Serves a remote peer chat request, automatically applying the `<500ms` idle preemption contract
    /// when `game_guard` is active or when running on `Linux (arm64)` / `Android` worker nodes.
    pub async fn stream_peer_chat_preemptible<F>(
        &self,
        messages: &[ChatMessageInput],
        opts: ChatCompletionOptions,
        on_delta: F,
    ) -> Result<PreemptibleCompletionOutcome>
    where
        F: FnMut(&str) + Send,
    {
        let cfg = self.node_config()?;
        if cfg.idle_policy.game_guard
            || matches!(
                cfg.platform,
                PlatformTarget::LinuxX86_64 | PlatformTarget::LinuxArm64 | PlatformTarget::Android
            )
        {
            return self
                .execute_preemptible_subtask(
                    Uuid::new_v4(),
                    Uuid::new_v4(),
                    messages,
                    opts,
                    on_delta,
                )
                .await;
        }

        let out = self
            .stream_ephemeral_chat_for_peer(messages, opts, on_delta)
            .await?;
        Ok(PreemptibleCompletionOutcome::Completed(out))
    }

    /// Serves a remote peer tool-aware chat completion, applying `<500ms` idle preemption when
    /// `game_guard` is active or on `Linux (arm64)` / `Android` workers.
    pub async fn stream_peer_chat_with_tools_preemptible<F>(
        &self,
        messages: &[AgentChatMessage],
        tools: Option<&[serde_json::Value]>,
        opts: ChatCompletionOptions,
        on_delta: F,
    ) -> Result<PreemptibleToolCompletionOutcome>
    where
        F: FnMut(&str) + Send,
    {
        let cfg = self.node_config()?;
        if cfg.idle_policy.game_guard
            || matches!(
                cfg.platform,
                PlatformTarget::LinuxX86_64 | PlatformTarget::LinuxArm64 | PlatformTarget::Android
            )
        {
            return self
                .execute_preemptible_subtask_with_tools(
                    Uuid::new_v4(),
                    Uuid::new_v4(),
                    messages,
                    tools,
                    opts,
                    on_delta,
                )
                .await;
        }

        let out = self
            .stream_ephemeral_chat_with_tools_for_peer(messages, tools, opts, on_delta)
            .await?;
        Ok(PreemptibleToolCompletionOutcome::Completed(out))
    }

    // -------------------------------------------------------------------------
    // External AI Providers (local-only credentials + opt-in inference routing)
    // -------------------------------------------------------------------------

    fn provider_secret_store(&self) -> Result<symphony_core::crypto::FileSecretStore> {
        symphony_core::crypto::FileSecretStore::new(self.paths.config_dir.join("provider_keys"))
    }

    fn provider_secret_key(provider_id: &str) -> String {
        format!("ext_provider_{provider_id}")
    }

    fn load_provider_api_key(&self, provider_id: &str) -> Result<Option<String>> {
        use symphony_core::crypto::SecretStore;
        let store = self.provider_secret_store()?;
        let Some(bytes) = store.get_secret(&Self::provider_secret_key(provider_id))? else {
            return Ok(None);
        };
        let key = String::from_utf8(bytes).map_err(|_| {
            SymphonyError::Crypto("stored external provider API key is not valid UTF-8".into())
        })?;
        let trimmed = key.trim().to_string();
        if trimmed.is_empty() {
            Ok(None)
        } else {
            Ok(Some(trimmed))
        }
    }

    pub fn list_external_providers(
        &self,
    ) -> Result<Vec<symphony_core::domain::ExternalProviderConfig>> {
        self.store.list_external_providers()
    }

    pub fn get_external_provider(
        &self,
        id: &str,
    ) -> Result<Option<symphony_core::domain::ExternalProviderConfig>> {
        self.store.get_external_provider(id)
    }

    pub fn upsert_external_provider(
        &self,
        req: symphony_core::domain::UpsertExternalProviderRequest,
    ) -> Result<symphony_core::domain::ExternalProviderConfig> {
        use symphony_core::crypto::SecretStore;
        use symphony_core::domain::{mask_api_key, ExternalProviderConfig, ExternalProviderStatus};

        let name = req.name.trim().to_string();
        if name.is_empty() {
            return Err(SymphonyError::Validation(
                "provider name must not be empty".into(),
            ));
        }
        let base_url = crate::providers::normalize_base_url(&req.base_url)?;
        let now = chrono::Utc::now();

        let existing = match req.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => self.store.get_external_provider(id)?,
            None => None,
        };

        let id = if let Some(ref ex) = existing {
            ex.id.clone()
        } else if let Some(explicit) = req.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            crate::providers::slugify_provider_id(explicit)
        } else {
            let base_slug = crate::providers::slugify_provider_id(&name);
            if self.store.get_external_provider(&base_slug)?.is_none() {
                base_slug
            } else {
                format!("{base_slug}-{}", &Uuid::new_v4().simple().to_string()[..4])
            }
        };

        let secrets = self.provider_secret_store()?;
        let secret_key_name = Self::provider_secret_key(&id);
        let (has_api_key, key_mask) = if req.clear_api_key {
            secrets.delete_secret(&secret_key_name)?;
            (false, None)
        } else if let Some(raw_key) = req
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
        {
            secrets.put_secret(&secret_key_name, raw_key.as_bytes())?;
            (true, Some(mask_api_key(raw_key)))
        } else if let Some(ref ex) = existing {
            (ex.has_api_key, ex.key_mask.clone())
        } else {
            (false, None)
        };

        let status = if !req.enabled {
            ExternalProviderStatus::Disabled
        } else if let Some(ref ex) = existing {
            if ex.base_url != base_url
                || req.api_key.is_some()
                || req.clear_api_key
                || ex.status == ExternalProviderStatus::Disabled
            {
                ExternalProviderStatus::Untested
            } else {
                ex.status
            }
        } else {
            ExternalProviderStatus::Untested
        };

        let config = ExternalProviderConfig {
            id,
            name,
            preset: req.preset.trim().to_string(),
            protocol: req.protocol,
            base_url,
            key_mask,
            has_api_key,
            enabled: req.enabled,
            status,
            last_error: if status == ExternalProviderStatus::Error {
                existing.as_ref().and_then(|e| e.last_error.clone())
            } else {
                None
            },
            latency_ms: existing.as_ref().and_then(|e| e.latency_ms),
            models: req.models,
            created_at: existing.as_ref().map(|e| e.created_at).unwrap_or(now),
            updated_at: now,
        };

        self.store.upsert_external_provider(&config)?;
        Ok(config)
    }

    pub fn delete_external_provider(&self, id: &str) -> Result<bool> {
        use symphony_core::crypto::SecretStore;
        let secrets = self.provider_secret_store()?;
        let _ = secrets.delete_secret(&Self::provider_secret_key(id));
        self.store.delete_external_provider(id)
    }

    pub fn set_external_provider_enabled(
        &self,
        id: &str,
        enabled: bool,
    ) -> Result<Option<symphony_core::domain::ExternalProviderConfig>> {
        self.store.set_external_provider_enabled(id, enabled)
    }

    pub async fn test_external_provider(
        &self,
        id: &str,
    ) -> Result<(
        symphony_core::domain::ExternalProviderTestResult,
        Option<symphony_core::domain::ExternalProviderConfig>,
    )> {
        use symphony_core::domain::ExternalProviderStatus;

        let Some(provider) = self.store.get_external_provider(id)? else {
            return Err(SymphonyError::NotFound(format!("external provider {id}")));
        };
        let api_key = self.load_provider_api_key(id)?;
        let result = crate::providers::test_provider_connection(
            provider.protocol,
            &provider.base_url,
            api_key.as_deref(),
        )
        .await;

        let updated = self.store.update_external_provider_health(
            id,
            if result.ok {
                ExternalProviderStatus::Connected
            } else {
                ExternalProviderStatus::Error
            },
            Some(result.latency_ms),
            result.error.clone(),
            if result.ok && !result.discovered_models.is_empty() {
                Some(result.discovered_models.clone())
            } else {
                None
            },
        )?;
        Ok((result, updated))
    }

    pub async fn test_external_provider_draft(
        &self,
        protocol: symphony_core::domain::ExternalProviderProtocol,
        base_url: &str,
        api_key: Option<&str>,
        existing_provider_id: Option<&str>,
    ) -> Result<symphony_core::domain::ExternalProviderTestResult> {
        let resolved_key = match api_key.map(str::trim).filter(|k| !k.is_empty()) {
            Some(k) => Some(k.to_string()),
            None => match existing_provider_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(id) => self.load_provider_api_key(id)?,
                None => None,
            },
        };
        Ok(
            crate::providers::test_provider_connection(protocol, base_url, resolved_key.as_deref())
                .await,
        )
    }

    pub fn get_external_provider_policy(
        &self,
    ) -> Result<symphony_core::domain::ExternalProviderPolicy> {
        self.store.get_external_provider_policy()
    }

    pub fn set_external_provider_policy(
        &self,
        policy: symphony_core::domain::ExternalProviderPolicy,
    ) -> Result<symphony_core::domain::ExternalProviderPolicy> {
        self.store.set_external_provider_policy(&policy)?;
        Ok(policy)
    }

    /// Streams a chat completion (with optional tool definitions) through a configured external provider.
    pub async fn stream_external_provider_chat<F>(
        &self,
        provider_id: &str,
        upstream_model: &str,
        messages: &[AgentChatMessage],
        tools: &[serde_json::Value],
        opts: &ChatCompletionOptions,
        on_delta: F,
    ) -> Result<ToolChatCompletionOutput>
    where
        F: FnMut(&str),
    {
        let Some(provider) = self.store.get_external_provider(provider_id)? else {
            return Err(SymphonyError::NotFound(format!(
                "external provider '{provider_id}'"
            )));
        };
        if !provider.enabled {
            return Err(SymphonyError::Validation(format!(
                "external provider '{}' is currently disabled",
                provider.name
            )));
        }
        let api_key = self.load_provider_api_key(provider_id)?;
        let res = crate::providers::stream_provider_chat(
            &provider,
            api_key.as_deref(),
            upstream_model,
            messages,
            tools,
            opts,
            on_delta,
        )
        .await;
        if let Err(ref err) = res {
            if crate::providers::is_model_unavailable_error(err) {
                let _ = self
                    .store
                    .mark_external_provider_model_unavailable(provider_id, upstream_model);
                let store = self.store.clone();
                let pid = provider_id.to_string();
                let proto = provider.protocol;
                let base_url = provider.base_url.clone();
                let key = api_key;
                tokio::spawn(async move {
                    let result = crate::providers::test_provider_connection(
                        proto,
                        &base_url,
                        key.as_deref(),
                    )
                    .await;
                    if result.ok && !result.discovered_models.is_empty() {
                        let _ = store.update_external_provider_health(
                            &pid,
                            symphony_core::domain::ExternalProviderStatus::Connected,
                            Some(result.latency_ms),
                            None,
                            Some(result.discovered_models),
                        );
                    }
                });
            }
        }
        res
    }

    /// Generates a concise chat session title using an external AI provider.
    pub async fn summarize_chat_title_via_external_provider(
        &self,
        provider_id: &str,
        upstream_model: &str,
        user_prompt: &str,
    ) -> Result<Option<String>> {
        let msgs: Vec<AgentChatMessage> = build_chat_title_messages(user_prompt)
            .into_iter()
            .map(|m| AgentChatMessage {
                role: m.role,
                content: Some(m.content.as_text_lossy()),
                content_parts: None,
                reasoning_content: None,
                tool_call_id: None,
                tool_calls: None,
            })
            .collect();
        let opts = ChatCompletionOptions::new()
            .with_temperature(Some(0.2))
            .with_max_tokens(Some(64))
            .with_thinking(Some(ThinkingLevel::Off));
        let out = self
            .stream_external_provider_chat(provider_id, upstream_model, &msgs, &[], &opts, |_| {})
            .await?;
        Ok(sanitize_chat_title(&out.content))
    }
}
