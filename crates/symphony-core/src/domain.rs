use std::fmt;
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{Result, SymphonyError};

/// Unique identifier for a node in the Symphony LAN mesh (e.g. `node_macos_arm64`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NodeId(String);

impl NodeId {
    pub fn new(raw: impl Into<String>) -> Result<Self> {
        let s = raw.into();
        if s.is_empty() || s.len() > 64 {
            return Err(SymphonyError::Validation(
                "node_id must be between 1 and 64 characters".into(),
            ));
        }
        if !s
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(SymphonyError::Validation(
                "node_id may only contain ASCII alphanumeric, '_', or '-' characters".into(),
            ));
        }
        Ok(Self(s))
    }

    pub fn generate(prefix: &str) -> Self {
        let sanitized: String = prefix
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .take(24)
            .collect();
        let short = &Uuid::new_v4().simple().to_string()[..8];
        Self(format!("node_{sanitized}_{short}"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Target operating system families supported by Symphony.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OsFamily {
    Macos,
    Linux,
    Android,
}

impl OsFamily {
    pub fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::Macos
        }
        #[cfg(target_os = "android")]
        {
            Self::Android
        }
        #[cfg(not(any(target_os = "macos", target_os = "android")))]
        {
            Self::Linux
        }
    }
}

/// CPU architectures targeted across desktop and mobile hardware.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CpuArch {
    Arm64,
    X86_64,
}

impl CpuArch {
    pub fn current() -> Self {
        #[cfg(target_arch = "aarch64")]
        {
            Self::Arm64
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            Self::X86_64
        }
    }
}

/// Target OS + architecture platforms in the Symphony matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlatformTarget {
    #[serde(rename = "macos")]
    Macos,
    #[serde(rename = "linux_x86_64")]
    LinuxX86_64,
    #[serde(rename = "linux_arm64")]
    LinuxArm64,
    #[serde(rename = "android")]
    Android,
}

/// Per-peer sharing and sync boundary enforced independently by each device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerSyncScope {
    /// Strict compute + LAN GGUF model cache only (no workspaces, chats, automations, memories, permissions, or custom catalog).
    ComputeOnly,
    /// Full compute + workspaces, chats, automations, memories, permissions, and custom catalog sync.
    #[default]
    ComputeAndWorkspaces,
}

impl PeerSyncScope {
    pub fn allows_workspaces(self) -> bool {
        matches!(self, Self::ComputeAndWorkspaces)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ComputeOnly => "compute_only",
            Self::ComputeAndWorkspaces => "compute_and_workspaces",
        }
    }

    pub fn from_db_str(raw: &str) -> Self {
        match raw.trim() {
            "compute_only" => Self::ComputeOnly,
            _ => Self::ComputeAndWorkspaces,
        }
    }
}

impl PlatformTarget {
    pub fn current() -> Self {
        Self::from_os_arch(OsFamily::current(), CpuArch::current())
    }

    pub fn from_os_arch(os: OsFamily, arch: CpuArch) -> Self {
        match (os, arch) {
            (OsFamily::Macos, _) => Self::Macos,
            (OsFamily::Android, _) => Self::Android,
            (OsFamily::Linux, CpuArch::Arm64) => Self::LinuxArm64,
            (OsFamily::Linux, CpuArch::X86_64) => Self::LinuxX86_64,
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            Self::Macos => "macOS",
            Self::LinuxX86_64 => "Linux (x86_64)",
            Self::LinuxArm64 => "Linux (arm64)",
            Self::Android => "Android",
        }
    }

    /// Returns the default capability set for a platform target.
    /// Per PLAN.md §4.3, `code_exec` is disabled by default and must be explicitly opted in.
    pub fn default_capabilities(self) -> Vec<NodeCapability> {
        match self {
            Self::Macos | Self::LinuxX86_64 | Self::LinuxArm64 => {
                vec![NodeCapability::Inference, NodeCapability::LanModelCache]
            }
            Self::Android => vec![NodeCapability::Inference],
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Macos => "macos",
            Self::LinuxX86_64 => "linux_x86_64",
            Self::LinuxArm64 => "linux_arm64",
            Self::Android => "android",
        }
    }

    pub fn from_str_opt(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "macos" => Some(Self::Macos),
            "linux_x86_64" => Some(Self::LinuxX86_64),
            "linux_arm64" => Some(Self::LinuxArm64),
            "android" => Some(Self::Android),
            _ => None,
        }
    }

    /// Whether this platform is permitted to opt into `code_exec` by default policy.
    pub fn supports_code_exec_host(self) -> bool {
        matches!(self, Self::Macos | Self::LinuxX86_64 | Self::LinuxArm64)
    }

    /// Whether this platform is an orchestrating device (desktop/laptop) allowed to clone Git repos
    /// and host full read/write Agent workspaces.
    /// Mobile devices (Android) can still register read-only SAF document folders for Chat & Plan.
    pub fn can_create_projects(self) -> bool {
        !matches!(self, Self::Android)
    }

    /// Whether this platform can register a local folder workspace (POSIX folder on desktop,
    /// or scoped read-only SAF folder on Android).
    pub fn can_register_local_folder(self) -> bool {
        true
    }

    /// Stability bonus in `[0.0, 1.0]` used during Conductor election.
    pub fn stability_factor(self, on_ac: bool) -> f64 {
        let base = match self {
            Self::Macos | Self::LinuxX86_64 => 1.0,
            Self::LinuxArm64 => 0.85,
            Self::Android => 0.25,
        };
        if on_ac {
            base
        } else {
            base * 0.5
        }
    }
}

/// Local inference backend used by `llama-server` (or Android JNI `llama.cpp`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InferenceBackend {
    Metal,
    Cuda,
    Vulkan,
    Npu,
    CpuNeon,
}

/// Controls the reasoning/thinking depth for thinking-capable models
/// (local Jinja templates via `llama-server --jinja` / Android JNI, and external API providers).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThinkingLevel {
    /// Let the loaded model's chat template or provider default decide.
    #[default]
    Auto,
    /// Disable thinking/reasoning blocks (`enable_thinking: false` or `reasoning_effort: "none"`).
    Off,
    /// Enable thinking on binary-toggle models (`enable_thinking: true`).
    On,
    /// Minimal reasoning effort (`reasoning_effort: "minimal"`).
    Minimal,
    /// Light, concise reasoning (`reasoning_effort: "low"`).
    Low,
    /// Balanced reasoning depth (`reasoning_effort: "medium"`).
    Medium,
    /// Deep reasoning (`reasoning_effort: "high"`).
    High,
    /// Extra-high reasoning effort (`reasoning_effort: "xhigh"`).
    Xhigh,
    /// Maximum reasoning effort (`reasoning_effort: "max"`).
    Max,
}

impl ThinkingLevel {
    /// Parses an optional string (`"auto"`, `"off"`/`"none"`, `"on"`, `"minimal"`, `"low"`,
    /// `"medium"`, `"high"`, `"xhigh"`, `"max"`). Unknown or missing values fall back to `Auto`.
    pub fn from_opt_str(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("off" | "none" | "disabled") => Self::Off,
            Some("on" | "enabled" | "true") => Self::On,
            Some("minimal" | "min") => Self::Minimal,
            Some("low") => Self::Low,
            Some("medium" | "med" | "balanced") => Self::Medium,
            Some("high" | "deep") => Self::High,
            Some("xhigh" | "x-high" | "extra_high" | "extra-high") => Self::Xhigh,
            Some("max") => Self::Max,
            _ => Self::Auto,
        }
    }

    /// Parses a `llama.cpp` `chat_template_caps.reasoning_effort_levels` entry into a `ThinkingLevel`.
    pub fn from_llama_effort_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "none" => Some(Self::Off),
            "minimal" => Some(Self::Minimal),
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "xhigh" => Some(Self::Xhigh),
            "max" => Some(Self::Max),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Off => "off",
            Self::On => "on",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }

    /// Returns true if this level represents a discrete reasoning-effort tier (rather than `Auto`/`Off`/`On`).
    pub fn is_effort_tier(self) -> bool {
        matches!(
            self,
            Self::Minimal | Self::Low | Self::Medium | Self::High | Self::Xhigh | Self::Max
        )
    }

    /// Returns the Jinja `chat_template_kwargs.enable_thinking` override, or `None` for `Auto`.
    pub fn enable_thinking(self) -> Option<bool> {
        match self {
            Self::Auto => None,
            Self::Off => Some(false),
            Self::On
            | Self::Minimal
            | Self::Low
            | Self::Medium
            | Self::High
            | Self::Xhigh
            | Self::Max => Some(true),
        }
    }

    /// Returns the OpenAI / `llama-server` `reasoning_effort` value, or `None` for `Auto`/`On`.
    pub fn reasoning_effort(self) -> Option<&'static str> {
        match self {
            Self::Auto | Self::On => None,
            Self::Off => Some("none"),
            Self::Minimal => Some("minimal"),
            Self::Low => Some("low"),
            Self::Medium => Some("medium"),
            Self::High => Some("high"),
            Self::Xhigh => Some("xhigh"),
            Self::Max => Some("max"),
        }
    }

    /// Returns the `llama-server` `reasoning_budget` token cap (`-1` unrestricted, `0` disabled),
    /// or `None` for `Auto`.
    pub fn reasoning_budget(self) -> Option<i32> {
        match self {
            Self::Auto => None,
            Self::Off => Some(0),
            Self::On => Some(-1),
            Self::Minimal => Some(256),
            Self::Low => Some(512),
            Self::Medium => Some(2048),
            Self::High | Self::Xhigh | Self::Max => Some(-1),
        }
    }

    /// Resolves this requested level against a model's natively supported non-`Auto` levels.
    /// - If `supported` is `None` (unprobed), returns `self`.
    /// - If `supported` is `Some([])` (non-thinking model), returns `ThinkingLevel::Auto`.
    /// - If `self` is in `supported`, returns `self`.
    /// - If the model only supports binary `[Off, On]` and an effort tier was requested, maps to `On`.
    /// - Otherwise falls back to `ThinkingLevel::Auto`.
    pub fn resolve_for_supported(self, supported: Option<&[ThinkingLevel]>) -> Self {
        if self == Self::Auto {
            return Self::Auto;
        }
        let Some(levels) = supported else {
            return self;
        };
        if levels.is_empty() {
            return Self::Auto;
        }
        if levels.contains(&self) {
            return self;
        }
        if self.is_effort_tier() && levels.contains(&Self::On) {
            return Self::On;
        }
        Self::Auto
    }
}

/// How `llama-server` binaries are resolved on macOS and Linux hosts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum LlamaServerSource {
    /// Prefer Symphony's bundled `llama-server` binary (inside the macOS `.app` bundle or
    /// Linux Flatpak `/app/bin/llama-server`), falling back to Symphony-managed or system `PATH`
    /// binaries when running unbundled (e.g. local dev builds).
    #[default]
    Bundled,
    /// Discover `llama-server` from system `PATH` (e.g. Homebrew `/opt/homebrew/bin/llama-server`)
    /// or an explicit binary override path, falling back to bundled or Symphony-managed binaries.
    SystemPreferred { explicit_path: Option<PathBuf> },
    /// Always use a pinned, SHA-256 verified binary managed inside Symphony's app data directory.
    SymphonyManaged { version_tag: String },
}

/// KV-cache quantization profile for local `llama-server` inference.
///
/// - `Balanced`: `--cache-type-k q8_0 --cache-type-v q8_0` (default; matched K/V types required by
///   `ggml-metal` Flash Attention, avoiding silent CPU attention fallback on macOS).
/// - `Compact`: `--cache-type-k q4_0 --cache-type-v q4_0` (~45% less KV RAM for larger contexts).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KvCacheQuant {
    #[default]
    Balanced,
    Compact,
}

impl KvCacheQuant {
    pub fn cache_type_k(self) -> &'static str {
        match self {
            Self::Balanced => "q8_0",
            Self::Compact => "q4_0",
        }
    }

    pub fn cache_type_v(self) -> &'static str {
        match self {
            Self::Balanced => "q8_0",
            Self::Compact => "q4_0",
        }
    }
}

/// GPU offload policy for desktop `llama-server` (`-ngl`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum GpuOffloadMode {
    /// Let `llama-server` use `-ngl auto` (`--fit`) to offload all layers and spill overflow cleanly.
    #[default]
    Auto,
    /// Force CPU-only execution (`-ngl 0`).
    CpuOnly,
    /// Pin an explicit GPU layer count (`-ngl <layers>`), bypassing automatic `--fit`.
    Custom { layers: u32 },
}

/// Flash Attention setting for desktop `llama-server` (`--flash-attn`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlashAttentionMode {
    #[default]
    Auto,
    On,
    Off,
}

impl FlashAttentionMode {
    pub fn as_cli_value(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::On => "on",
            Self::Off => "off",
        }
    }
}

/// Speculative decoding setting for desktop `llama-server` (`--spec-type`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeculativeDecodingMode {
    /// Automatically enable `draft-mtp` (when bundled) or `ngram-mod` on GPU backends.
    #[default]
    Auto,
    /// Disable speculative decoding flags.
    Off,
}

/// Hardware accelerator preference for Android `LiteRT-LM`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AndroidAcceleratorPreference {
    /// Try NPU first, then fall back to GPU and CPU (XNNPACK).
    #[default]
    Auto,
    /// Pin execution to the GPU delegate.
    Gpu,
    /// Pin execution to CPU (XNNPACK).
    Cpu,
}

impl AndroidAcceleratorPreference {
    pub fn as_jni_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Gpu => "gpu",
            Self::Cpu => "cpu",
        }
    }
}

/// Flags managed exclusively by Symphony's `LlamaServerSupervisor` that cannot be overridden
/// via user-supplied `extra_args`.
pub const MANAGED_LLAMA_SERVER_FLAGS: &[&str] = &[
    "--model",
    "-m",
    "--host",
    "--port",
    "--parallel",
    "-np",
    "--no-webui",
    "--ctx-size",
    "-c",
    "--mmproj",
];

/// Validates and sanitizes user-supplied extra `llama-server` CLI arguments, rejecting any
/// Symphony-managed flags that could break loopback isolation, port allocation, or preemption.
pub fn validate_llama_extra_args(args: &[String]) -> std::result::Result<Vec<String>, String> {
    let mut cleaned = Vec::with_capacity(args.len());
    let mut blocked = Vec::new();
    for raw in args {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let flag = trimmed.split('=').next().unwrap_or(trimmed);
        if MANAGED_LLAMA_SERVER_FLAGS.contains(&flag) {
            if !blocked.iter().any(|b| b == flag) {
                blocked.push(flag.to_string());
            }
        } else {
            cleaned.push(trimmed.to_string());
        }
    }
    if !blocked.is_empty() {
        return Err(format!(
            "cannot override Symphony-managed llama-server flag(s): {}",
            blocked.join(", ")
        ));
    }
    Ok(cleaned)
}

/// Device- and runtime-wide local inference engine settings persisted in `NodeConfig`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InferenceEngineConfig {
    /// Desktop `llama-server` GPU offload policy (`-ngl`).
    #[serde(default)]
    pub gpu_offload: GpuOffloadMode,
    /// Optional explicit CPU thread cap (`--threads` on desktop, XNNPACK threads on Android).
    /// `None` uses hardware-aware automatic sizing.
    #[serde(default)]
    pub cpu_threads: Option<u32>,
    /// Desktop `llama-server` Flash Attention mode (`--flash-attn`).
    #[serde(default)]
    pub flash_attention: FlashAttentionMode,
    /// Desktop `llama-server` speculative decoding mode (`--spec-type`).
    #[serde(default)]
    pub speculative_decoding: SpeculativeDecodingMode,
    /// Optional user-supplied extra CLI arguments appended to `llama-server`.
    #[serde(default)]
    pub extra_args: Vec<String>,
    /// Android `LiteRT-LM` hardware accelerator preference.
    #[serde(default)]
    pub android_accelerator: AndroidAcceleratorPreference,
}

/// Optional per-model inference overrides persisted in `NodeConfig`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInferenceOverride {
    /// Desktop override for `--no-mmproj-offload` on multimodal models (`Some(true)` keeps the
    /// vision projector in host RAM; `Some(false)` forces GPU offload; `None` = automatic).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_mmproj_offload: Option<bool>,
    /// Desktop per-model speculative decoding override (`None` = inherit runtime default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speculative_decoding: Option<SpeculativeDecodingMode>,
}

impl ModelInferenceOverride {
    pub fn is_empty(&self) -> bool {
        self.no_mmproj_offload.is_none() && self.speculative_decoding.is_none()
    }
}

/// Node preemption & idle compute lifecycle states (PLAN.md §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum NodeLifecycleState {
    ActiveUser,
    IdleEligible,
    ModelWarm,
    Computing,
    Yielding,
}

impl NodeLifecycleState {
    /// Validates whether transitioning from `self` to `next` conforms to the §5 state machine.
    pub fn can_transition_to(self, next: Self) -> bool {
        if self == next {
            return true;
        }
        matches!(
            (self, next),
            (Self::ActiveUser, Self::IdleEligible)
                | (Self::IdleEligible, Self::ActiveUser)
                | (Self::IdleEligible, Self::ModelWarm)
                | (Self::IdleEligible, Self::Computing)
                | (Self::ModelWarm, Self::Computing)
                | (Self::ModelWarm, Self::ActiveUser)
                | (Self::ModelWarm, Self::IdleEligible)
                | (Self::Computing, Self::IdleEligible)
                | (Self::Computing, Self::ModelWarm)
                | (Self::Computing, Self::Yielding)
                | (Self::Yielding, Self::ActiveUser)
        )
    }

    pub fn transition_to(self, next: Self) -> Result<Self> {
        if self.can_transition_to(next) {
            Ok(next)
        } else {
            Err(SymphonyError::InvalidStateTransition {
                from: format!("{self:?}"),
                to: format!("{next:?}"),
            })
        }
    }

    pub fn is_available_for_work(self) -> bool {
        matches!(self, Self::IdleEligible | Self::ModelWarm)
    }
}

/// Trigger that caused an idle worker node to preempt active inference (`<500ms` contract).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum YieldReason {
    UserInput,
    ScreenOn,
    GameStarted,
    Unplugged,
    ThermalSpike,
    MemoryPressure,
    ManualPause,
    OutsideSchedule,
}

fn default_schedule_start_hour() -> u8 {
    9
}

fn default_schedule_end_hour() -> u8 {
    17
}

fn default_schedule_days() -> Vec<u8> {
    vec![1, 2, 3, 4, 5]
}

fn default_max_silicon_temp_celsius() -> f32 {
    95.0
}

fn default_max_gpu_temp_celsius() -> f32 {
    85.0
}

fn default_screen_guard() -> bool {
    true
}

/// Policy for proactively loading and keeping the default model warm in memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum KeepModelWarmMode {
    /// Follow the node's sharing rules (warm on power or battery when eligible).
    On,
    /// Keep the model warm only while plugged in (AC power).
    #[default]
    Powered,
    /// Never pre-warm; unload weights unless actively running a task.
    Off,
}

impl KeepModelWarmMode {
    /// Returns whether the model is allowed to warm / stay warm given AC power state.
    pub fn allows_warm(self, on_ac: bool) -> bool {
        match self {
            Self::On => true,
            Self::Powered => on_ac,
            Self::Off => false,
        }
    }

    pub fn is_enabled(self) -> bool {
        !matches!(self, Self::Off)
    }
}

impl<'de> Deserialize<'de> for KeepModelWarmMode {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct KeepModelWarmVisitor;

        impl<'de> serde::de::Visitor<'de> for KeepModelWarmVisitor {
            type Value = KeepModelWarmMode;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("one of \"on\", \"powered\", \"off\", or a legacy boolean")
            }

            fn visit_bool<E>(self, v: bool) -> std::result::Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Ok(if v {
                    KeepModelWarmMode::Powered
                } else {
                    KeepModelWarmMode::Off
                })
            }

            fn visit_str<E>(self, v: &str) -> std::result::Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                match v {
                    "on" => Ok(KeepModelWarmMode::On),
                    "powered" => Ok(KeepModelWarmMode::Powered),
                    "off" => Ok(KeepModelWarmMode::Off),
                    other => Err(E::unknown_variant(other, &["on", "powered", "off"])),
                }
            }
        }

        deserializer.deserialize_any(KeepModelWarmVisitor)
    }
}

/// Per-node configurable guardrails for contributing idle compute (PLAN.md §5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdlePolicyConfig {
    pub share_enabled: bool,
    pub idle_delay_secs: u64,
    pub require_ac_power: bool,
    pub min_battery_pct_when_unplugged: u8,
    pub max_battery_temp_celsius: f32,
    /// Maximum sustained CPU/SoC silicon temperature (`°C`) before triggering thermal cooldown.
    #[serde(default = "default_max_silicon_temp_celsius")]
    pub max_silicon_temp_celsius: f32,
    /// Maximum sustained discrete/integrated GPU temperature (`°C`) before triggering thermal cooldown.
    #[serde(default = "default_max_gpu_temp_celsius")]
    pub max_gpu_temp_celsius: f32,
    pub game_guard: bool,
    /// Automatically stop/pause tasks when the device screen wakes (tied to Idle mode on Android).
    #[serde(default = "default_screen_guard")]
    pub screen_guard: bool,
    #[serde(default)]
    pub keep_model_warm: KeepModelWarmMode,
    /// Allow sharing compute even while the user is actively using this device (dedicated node mode).
    #[serde(default)]
    pub share_while_active: bool,
    /// Optional temporary pause / snooze expiration (Unix epoch seconds). Auto-resumes once passed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_until_epoch_secs: Option<u64>,
    /// Optional local time-of-day sharing window (`0..=23` hours) and days of the week (`0=Sun..=6=Sat`).
    #[serde(default)]
    pub schedule_enabled: bool,
    #[serde(default = "default_schedule_start_hour")]
    pub schedule_start_hour: u8,
    #[serde(default = "default_schedule_end_hour")]
    pub schedule_end_hour: u8,
    #[serde(default = "default_schedule_days")]
    pub schedule_days: Vec<u8>,
    /// Optional voluntary token-rate cap (`tok/s`) for quiet/balanced fan control.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tok_per_sec: Option<f32>,
}

impl IdlePolicyConfig {
    pub fn is_snoozed_at(&self, now_epoch_secs: u64) -> bool {
        self.paused_until_epoch_secs
            .is_some_and(|until| now_epoch_secs < until)
    }

    pub fn is_within_schedule_hour(&self, local_hour: u8) -> bool {
        if !self.schedule_enabled {
            return true;
        }
        let start = self.schedule_start_hour % 24;
        let end = self.schedule_end_hour % 24;
        let h = local_hour % 24;
        if start == end {
            true
        } else if start < end {
            h >= start && h < end
        } else {
            h >= start || h < end
        }
    }

    /// Returns whether `(local_weekday, local_hour)` falls within the configured sharing schedule,
    /// where `local_weekday` is `0 = Sunday ..= 6 = Saturday` and `local_hour` is `0..=23`.
    /// Overnight windows (`start > end`) attribute post-midnight hours (`h < end`) to the
    /// preceding weekday on which the window began.
    pub fn is_within_schedule(&self, local_weekday: u8, local_hour: u8) -> bool {
        if !self.schedule_enabled {
            return true;
        }
        let day = local_weekday % 7;
        let start = self.schedule_start_hour % 24;
        let end = self.schedule_end_hour % 24;
        let h = local_hour % 24;
        if start == end {
            self.schedule_days.contains(&day)
        } else if start < end {
            self.schedule_days.contains(&day) && h >= start && h < end
        } else if h >= start {
            self.schedule_days.contains(&day)
        } else if h < end {
            let prev_day = (day + 6) % 7;
            self.schedule_days.contains(&prev_day)
        } else {
            false
        }
    }

    pub fn default_for_platform(platform: PlatformTarget) -> Self {
        match platform {
            PlatformTarget::Android => Self {
                share_enabled: true,
                idle_delay_secs: 60,
                require_ac_power: true,
                min_battery_pct_when_unplugged: 80,
                max_battery_temp_celsius: 40.0,
                max_silicon_temp_celsius: 80.0,
                max_gpu_temp_celsius: 80.0,
                game_guard: false,
                screen_guard: true,
                keep_model_warm: KeepModelWarmMode::Off,
                share_while_active: false,
                paused_until_epoch_secs: None,
                schedule_enabled: false,
                schedule_start_hour: default_schedule_start_hour(),
                schedule_end_hour: default_schedule_end_hour(),
                schedule_days: default_schedule_days(),
                max_tok_per_sec: None,
            },
            PlatformTarget::LinuxArm64 => Self {
                share_enabled: true,
                idle_delay_secs: 60,
                require_ac_power: true,
                min_battery_pct_when_unplugged: 80,
                max_battery_temp_celsius: 42.0,
                max_silicon_temp_celsius: 82.0,
                max_gpu_temp_celsius: 82.0,
                game_guard: true,
                screen_guard: true,
                keep_model_warm: KeepModelWarmMode::Powered,
                share_while_active: false,
                paused_until_epoch_secs: None,
                schedule_enabled: false,
                schedule_start_hour: default_schedule_start_hour(),
                schedule_end_hour: default_schedule_end_hour(),
                schedule_days: default_schedule_days(),
                max_tok_per_sec: None,
            },
            PlatformTarget::LinuxX86_64 => Self {
                share_enabled: true,
                idle_delay_secs: 300,
                require_ac_power: true,
                min_battery_pct_when_unplugged: 80,
                max_battery_temp_celsius: 42.0,
                max_silicon_temp_celsius: 95.0,
                max_gpu_temp_celsius: 85.0,
                game_guard: true,
                screen_guard: true,
                keep_model_warm: KeepModelWarmMode::Powered,
                share_while_active: false,
                paused_until_epoch_secs: None,
                schedule_enabled: false,
                schedule_start_hour: default_schedule_start_hour(),
                schedule_end_hour: default_schedule_end_hour(),
                schedule_days: default_schedule_days(),
                max_tok_per_sec: None,
            },
            PlatformTarget::Macos => Self {
                share_enabled: true,
                idle_delay_secs: 300,
                require_ac_power: true,
                min_battery_pct_when_unplugged: 80,
                max_battery_temp_celsius: 42.0,
                max_silicon_temp_celsius: 95.0,
                max_gpu_temp_celsius: 85.0,
                game_guard: false,
                screen_guard: true,
                keep_model_warm: KeepModelWarmMode::Powered,
                share_while_active: false,
                paused_until_epoch_secs: None,
                schedule_enabled: false,
                schedule_start_hour: default_schedule_start_hour(),
                schedule_end_hour: default_schedule_end_hour(),
                schedule_days: default_schedule_days(),
                max_tok_per_sec: None,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThermalStatus {
    Nominal,
    Fair,
    Serious,
    Critical,
}

impl ThermalStatus {
    pub fn severity(self) -> u8 {
        match self {
            Self::Nominal => 0,
            Self::Fair => 1,
            Self::Serious => 2,
            Self::Critical => 3,
        }
    }

    pub fn max_severity(self, other: Self) -> Self {
        if other.severity() > self.severity() {
            other
        } else {
            self
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PowerTelemetry {
    pub on_ac: bool,
    pub battery_pct: u8,
    pub thermal: ThermalStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_temp_c: Option<f32>,
    /// Current CPU/SoC package silicon temperature (`°C`), when exposed by OS sensors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub silicon_temp_c: Option<f32>,
    /// Current discrete/integrated GPU temperature (`°C`), when exposed by OS or driver telemetry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_temp_c: Option<f32>,
}

impl PowerTelemetry {
    /// Returns the peak measured silicon temperature (`°C`) across CPU/SoC and GPU sensors.
    pub fn peak_silicon_temp_c(&self) -> Option<f32> {
        match (self.silicon_temp_c, self.gpu_temp_c) {
            (Some(cpu), Some(gpu)) => Some(cpu.max(gpu)),
            (Some(cpu), None) => Some(cpu),
            (None, Some(gpu)) => Some(gpu),
            (None, None) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComputeTelemetry {
    pub share_enabled: bool,
    pub loaded_model: Option<String>,
    pub param_billions: u16,
    pub context_length: u32,
    pub bench_tok_per_sec: f32,
    pub free_mem_mb: u64,
    #[serde(default)]
    pub supports_vision: bool,
    #[serde(default)]
    pub supports_audio: bool,
}

/// Exponential moving average smoothing factor for live `tok/s` telemetry updates.
/// Keeps advertised throughput responsive to sustained shifts while preventing a single
/// transient slowdown (e.g. OS background throttling or a short turn) from pinning a peer.
pub const TOK_PER_SEC_EMA_ALPHA: f32 = 0.35;

/// Blends a freshly observed `tok/s` `sample` into an optional `previous` smoothed rate using an
/// exponential moving average (`alpha = 0.35`). Invalid (`<= 0` or non-finite) samples leave the
/// previous valid rate intact.
pub fn smooth_tok_per_sec(previous: Option<f32>, sample: f32) -> f32 {
    let valid_prev = previous.filter(|v| v.is_finite() && *v > 0.0);
    if !sample.is_finite() || sample <= 0.0 {
        return valid_prev.unwrap_or(0.0);
    }
    match valid_prev {
        Some(prev) => prev * (1.0 - TOK_PER_SEC_EMA_ALPHA) + sample * TOK_PER_SEC_EMA_ALPHA,
        None => sample,
    }
}

/// Persisted empirical runtime profile observed for a `(node_id, model_id)` pair across
/// delegated subtasks. Enables the Conductor to treat newly paired/uncalibrated peers
/// cautiously and make data-driven routing/sizing decisions across all workspaces.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeerModelProfile {
    pub node_id: NodeId,
    pub model_id: String,
    pub completed_turns: u32,
    pub yield_count: u32,
    pub truncation_count: u32,
    pub error_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ema_decode_tok_per_sec: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ema_prefill_ms: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ema_prefill_tok_per_sec: Option<f32>,
    pub last_updated_at: DateTime<Utc>,
}

impl PeerModelProfile {
    /// Total observed attempts (completed + yielded + errored).
    pub fn total_attempts(&self) -> u32 {
        self.completed_turns
            .saturating_add(self.yield_count)
            .saturating_add(self.error_count)
    }

    /// Fraction of observed attempts that yielded or failed (`0.0..=1.0`).
    pub fn disruption_rate(&self) -> f32 {
        let total = self.total_attempts();
        if total == 0 {
            return 0.0;
        }
        (self.yield_count.saturating_add(self.error_count) as f32) / (total as f32)
    }

    /// Fraction of completed turns that hit output/context truncation (`0.0..=1.0`).
    pub fn truncation_rate(&self) -> f32 {
        if self.completed_turns == 0 {
            return 0.0;
        }
        (self.truncation_count as f32) / (self.completed_turns as f32)
    }
}

/// Outcome sample recorded after a remote worker subtask turn finishes, yields, or fails.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PeerModelTurnSample {
    Completed {
        decode_tok_per_sec: Option<f32>,
        prefill_ms: Option<u64>,
        prompt_tokens: Option<u32>,
        truncated: bool,
    },
    Yielded,
    Errored,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeCapability {
    Inference,
    CodeExec,
    LanModelCache,
}

/// Capability manifest advertised by a node *after* mutual TLS authentication (PLAN.md §4.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CapabilityManifest {
    pub node_id: NodeId,
    pub display_name: String,
    pub os: OsFamily,
    pub arch: CpuArch,
    pub state: NodeLifecycleState,
    pub power: PowerTelemetry,
    pub compute: ComputeTelemetry,
    pub capabilities: Vec<NodeCapability>,
}

impl CapabilityManifest {
    pub fn has_capability(&self, cap: NodeCapability) -> bool {
        self.capabilities.contains(&cap)
    }
}

/// Model parameter tiers mapped to Symphony agent roles (PLAN.md §6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelTier {
    /// 1.5B–8B models (Android / low-memory Linux arm64 / small background tasks)
    Small,
    /// 7B–14B models (mid-range macOS and Linux hosts)
    Medium,
    /// 24B–70B models (high-memory macOS unified memory / dGPU Linux workstations)
    Large,
}

impl ModelTier {
    pub fn from_param_billions(params_b: u16) -> Self {
        if params_b >= 24 {
            Self::Large
        } else if params_b >= 9 {
            Self::Medium
        } else {
            Self::Small
        }
    }

    pub fn normalized_score(self) -> f64 {
        match self {
            Self::Small => 0.25,
            Self::Medium => 0.60,
            Self::Large => 1.00,
        }
    }
}

/// Weights for automatic Conductor election (PLAN.md §6.1).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ConductorWeights {
    pub model_tier: f64,
    pub context_size: f64,
    pub tok_per_sec: f64,
    pub stability_bonus: f64,
}

impl Default for ConductorWeights {
    fn default() -> Self {
        Self {
            model_tier: 45.0,
            context_size: 20.0,
            tok_per_sec: 15.0,
            stability_bonus: 20.0,
        }
    }
}

/// Computed Conductor score for a candidate node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConductorScore {
    pub node_id: NodeId,
    pub total_score: f64,
}

impl ConductorScore {
    /// Evaluates the PLAN.md §6.1 Conductor election score:
    /// `Score = w1 * ModelTier + w2 * ContextSize + w3 * TokPerSec + w4 * StabilityBonus`
    pub fn evaluate(
        manifest: &CapabilityManifest,
        platform: PlatformTarget,
        weights: &ConductorWeights,
    ) -> Option<Self> {
        if !manifest.compute.share_enabled || !manifest.has_capability(NodeCapability::Inference) {
            return None;
        }
        if manifest.compute.loaded_model.is_none() && manifest.compute.param_billions == 0 {
            return None;
        }
        if matches!(
            manifest.power.thermal,
            ThermalStatus::Serious | ThermalStatus::Critical
        ) {
            return None;
        }
        if manifest.state == NodeLifecycleState::Yielding {
            return None;
        }
        // Preemptible mobile & Linux arm64 worker nodes only join active inference routing when idle.
        if matches!(
            platform,
            PlatformTarget::LinuxArm64 | PlatformTarget::Android
        ) && manifest.state == NodeLifecycleState::ActiveUser
        {
            return None;
        }

        let tier_norm =
            ModelTier::from_param_billions(manifest.compute.param_billions).normalized_score();
        let ctx_norm = (manifest.compute.context_length as f64 / 65_536.0).clamp(0.0, 1.0);
        let tps_norm = (manifest.compute.bench_tok_per_sec as f64 / 60.0).clamp(0.0, 1.0);
        let stability_norm = platform.stability_factor(manifest.power.on_ac);

        let total_score = (weights.model_tier * tier_norm)
            + (weights.context_size * ctx_norm)
            + (weights.tok_per_sec * tps_norm)
            + (weights.stability_bonus * stability_norm);

        Some(Self {
            node_id: manifest.node_id.clone(),
            total_score,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    Idle,
    Queued,
    Planning,
    Running,
    ReadyForReview,
    Merged,
    Discarded,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Goal {
    pub id: Uuid,
    pub workspace_id: Option<Uuid>,
    pub title: String,
    pub prompt: String,
    pub status: GoalStatus,
    pub worktree_path: Option<String>,
    pub branch_name: Option<String>,
    pub conductor_node_id: Option<NodeId>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub last_read_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub is_unread: bool,
    #[serde(default)]
    pub last_mode: Option<String>,
    #[serde(default)]
    pub last_model_id: Option<String>,
    #[serde(default)]
    pub last_thinking_level: Option<String>,
    #[serde(default)]
    pub last_target_node_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    Ready,
    Leased,
    YieldedRequeued,
    Completed,
    Failed,
}

/// Compact, self-contained context packet tailored for smaller 3B–14B idle workers (PLAN.md §6.4).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskPacket {
    pub instructions: String,
    pub target_files: Vec<String>,
    pub interfaces_summary: String,
    pub constraints: Vec<String>,
    pub acceptance_checks: Vec<String>,
    pub max_context_tokens: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskNode {
    pub id: Uuid,
    pub goal_id: Uuid,
    pub parent_task_id: Option<Uuid>,
    pub title: String,
    pub status: TaskStatus,
    pub depends_on: Vec<Uuid>,
    pub packet: TaskPacket,
    pub assigned_node_id: Option<NodeId>,
    pub retry_count: u32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaseStatus {
    Active,
    Completed,
    Yielded,
    Expired,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskLease {
    pub id: Uuid,
    pub task_id: Uuid,
    pub worker_node_id: NodeId,
    pub status: LeaseStatus,
    pub acquired_at: DateTime<Utc>,
    pub heartbeat_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub released_reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Running,
    Succeeded,
    AbortedOnYield,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskRun {
    pub id: Uuid,
    pub task_id: Uuid,
    pub lease_id: Uuid,
    pub worker_node_id: NodeId,
    pub model_id: String,
    pub status: RunStatus,
    pub tokens_generated: u32,
    pub tok_per_sec: Option<f32>,
    pub partial_output: Option<String>,
    pub error_text: Option<String>,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    User,
    Conductor,
    Worker,
    System,
}

/// Maximum number of attachments permitted on a single chat turn.
pub const MAX_CHAT_ATTACHMENTS_PER_TURN: usize = 6;
/// Maximum decoded byte size for a single text/code file attachment (256 KiB).
pub const MAX_TEXT_ATTACHMENT_BYTES: usize = 256 * 1024;
/// Maximum decoded byte size for a single image or audio attachment (10 MiB).
pub const MAX_MEDIA_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    Text,
    Image,
    Audio,
}

impl AttachmentKind {
    /// Classifies a file attachment by MIME type and/or filename extension.
    pub fn classify(mime_type: &str, filename: &str) -> Self {
        let mime = mime_type.trim().to_ascii_lowercase();
        if mime.starts_with("image/") {
            return Self::Image;
        }
        if mime.starts_with("audio/") {
            return Self::Audio;
        }
        let lower_name = filename.trim().to_ascii_lowercase();
        if [".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp"]
            .iter()
            .any(|ext| lower_name.ends_with(ext))
        {
            return Self::Image;
        }
        if [".wav", ".mp3", ".ogg", ".flac", ".m4a", ".webm"]
            .iter()
            .any(|ext| lower_name.ends_with(ext))
        {
            return Self::Audio;
        }
        Self::Text
    }
}

/// Persisted metadata for a file or media attachment included on an [`AgentMessage`].
/// Raw binary content is stored content-addressed on disk under `attachments/<sha256>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatAttachment {
    pub id: Uuid,
    pub filename: String,
    pub mime_type: String,
    pub kind: AttachmentKind,
    pub size_bytes: u64,
    pub sha256: String,
    /// Optional short text preview (for text/code attachments) so synced threads can inspect context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_preview: Option<String>,
}

/// Incoming attachment payload supplied by the UI or API when sending a chat turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatAttachmentInput {
    pub filename: String,
    pub mime_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<AttachmentKind>,
    /// UTF-8 text content for `AttachmentKind::Text` attachments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_content: Option<String>,
    /// Standard base64-encoded raw bytes (without `data:` prefix) for `Image`/`Audio` (or binary fallback).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_base64: Option<String>,
}

impl ChatAttachmentInput {
    pub fn resolved_kind(&self) -> AttachmentKind {
        self.kind
            .unwrap_or_else(|| AttachmentKind::classify(&self.mime_type, &self.filename))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentMessage {
    pub id: Uuid,
    pub goal_id: Uuid,
    pub task_id: Option<Uuid>,
    pub sender_role: MessageRole,
    pub sender_node_id: Option<NodeId>,
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<ChatAttachment>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    UnifiedDiff,
    TestReport,
    SummaryBrief,
    LogExcerpt,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Artifact {
    pub id: Uuid,
    pub goal_id: Uuid,
    pub task_id: Option<Uuid>,
    pub kind: ArtifactKind,
    pub title: String,
    pub uri_or_path: Option<String>,
    pub sha256: Option<String>,
    pub content_preview: String,
    pub created_at: DateTime<Utc>,
}

/// Explicitly registered project folder (Git repository or desktop folder on orchestrating
/// hosts, or a read-only SAF document tree on Android).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegisteredWorkspace {
    pub id: Uuid,
    pub name: String,
    pub root_path: String,
    pub default_branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_node_id: Option<NodeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_platform: Option<PlatformTarget>,
    pub created_at: DateTime<Utc>,
}

impl RegisteredWorkspace {
    /// Returns `true` when this workspace is hosted on an Android device (or backed by an Android
    /// SAF `content://` tree URI). Android-hosted workspaces support Chat, Plan, and a scoped
    /// Agent mode limited to SAF file operations (no shell, git, MCP, or autonomous coding goals).
    pub fn is_android_hosted(&self) -> bool {
        self.owner_platform == Some(PlatformTarget::Android)
            || self.root_path.starts_with("content://")
    }
}

/// Option presented on a structured agent question (`ask_user`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Lifecycle state of a blocking question queued by an agent for the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionStatus {
    Pending,
    Answered,
    Dismissed,
}

/// Input payload when an agent queues a structured question for the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalQuestionInput {
    pub question: String,
    #[serde(default)]
    pub multi_select: bool,
    #[serde(default)]
    pub options: Vec<QuestionOption>,
}

/// Persisted blocking question queued by an agent on a goal/conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalQuestion {
    pub id: Uuid,
    pub goal_id: Uuid,
    pub batch_id: Uuid,
    pub sort_order: i32,
    pub question: String,
    #[serde(default)]
    pub multi_select: bool,
    #[serde(default)]
    pub options: Vec<QuestionOption>,
    pub status: QuestionStatus,
    #[serde(default)]
    pub selected_options: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_answer: Option<String>,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_at: Option<DateTime<Utc>>,
}

/// Answer submitted by the user for a single queued question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalQuestionAnswerInput {
    pub question_id: Uuid,
    #[serde(default)]
    pub selected_options: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_answer: Option<String>,
}

/// Persisted canonical LLM chat transcript for a goal so follow-up turns, interjections,
/// and app restarts replay the exact prior prompt prefix (including `<turn_context>`,
/// `reasoning_content`, and tool call/result turns) without dropping context or busting KV cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalTranscriptRecord {
    pub goal_id: Uuid,
    pub last_persisted_msg_count: usize,
    pub last_persisted_msg_id: Option<Uuid>,
    pub read_only: bool,
    pub include_media: bool,
    pub transcript_json: String,
    pub updated_at: DateTime<Utc>,
}

/// Complete hydrated state of an autonomous coding goal (Task DAG, leases, runs, messages, tool invocations, questions, and review artifacts).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GoalDetailBundle {
    pub goal: Goal,
    pub workspace: Option<RegisteredWorkspace>,
    pub tasks: Vec<TaskNode>,
    pub leases: Vec<TaskLease>,
    pub runs: Vec<TaskRun>,
    pub messages: Vec<AgentMessage>,
    pub artifacts: Vec<Artifact>,
    #[serde(default)]
    pub tool_invocations: Vec<ToolInvocationRecord>,
    #[serde(default)]
    pub questions: Vec<GoalQuestion>,
    #[serde(default)]
    pub permission_approvals: Vec<crate::permissions::PermissionApproval>,
    #[serde(default)]
    pub checkpoints: Vec<ChangeCheckpoint>,
}

/// Hardware compatibility badge displayed in the Models Library (PLAN.md §8.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HardwareFitBadge {
    Fast,
    Balanced,
    TooLarge,
}

/// Additional GGUF shard downloaded alongside a primary split-GGUF model
/// (for example, Qwen4's SSD-offloadable Per-Layer N-gram Embedding / engram shard).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelShardSpec {
    pub filename: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub download_url: String,
}

/// GGUF model catalog entry for local & LAN-cached model management (PLAN.md §7).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelCatalogEntry {
    pub model_id: String,
    pub display_name: String,
    pub quantization: String,
    pub param_billions: u16,
    /// Total on-disk size in bytes across the primary GGUF and any extra shards.
    pub size_bytes: u64,
    pub sha256: String,
    pub recommended_context: u32,
    pub download_url: String,
    /// Optional resident RAM footprint in bytes when large lookup shards (such as Qwen4 engram
    /// tables) are streamed lazily from SSD via `mmap` + `--lazy-mode`. Defaults to `size_bytes`.
    #[serde(default)]
    pub resident_size_bytes: Option<u64>,
    /// Optional explicit filename for the primary GGUF (used for split GGUFs whose sibling
    /// shards follow `llama.cpp`'s `*-00001-of-0000N.gguf` naming convention).
    #[serde(default)]
    pub primary_filename: Option<String>,
    /// Optional additional GGUF shards downloaded alongside the primary file.
    #[serde(default)]
    pub extra_shards: Vec<ModelShardSpec>,
    /// Optional multimodal projector (`--mmproj`) GGUF enabling native vision/audio input in `llama-server`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mmproj: Option<ModelShardSpec>,
    /// Whether this model supports native image input when loaded with its `mmproj` projector.
    #[serde(default)]
    pub supports_vision: bool,
    /// Whether this model supports native audio input when loaded with its `mmproj` projector.
    #[serde(default)]
    pub supports_audio: bool,
    /// Natively supported non-`Auto` thinking levels (`Some([])` = non-thinking, `None` = unknown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_levels: Option<Vec<ThinkingLevel>>,
}

impl ModelCatalogEntry {
    /// Bytes expected to remain resident in RAM/VRAM during inference (excluding SSD-lazy shards).
    pub fn effective_resident_bytes(&self) -> u64 {
        self.resident_size_bytes.unwrap_or(self.size_bytes)
    }

    pub fn evaluate_fit(&self, usable_mem_mb: u64) -> HardwareFitBadge {
        let model_mb = self.effective_resident_bytes() / (1024 * 1024);
        // Reserve KV-cache + compute-buffer headroom scaled to model footprint:
        // compact <= 3 GiB models (e.g. 2B-4B quants with q8_0 KV cache and capped context)
        // need ~512 MiB, while larger models reserve a full 1,024 MiB.
        let kv_headroom_mb = if model_mb <= 3_072 { 512 } else { 1_024 };
        if model_mb + kv_headroom_mb > usable_mem_mb {
            HardwareFitBadge::TooLarge
        } else if model_mb * 2 <= usable_mem_mb {
            HardwareFitBadge::Fast
        } else {
            HardwareFitBadge::Balanced
        }
    }
}

/// Artifact format for a mesh-synced custom model catalog entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomModelFormat {
    Gguf,
    LiteRt,
}

impl CustomModelFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Gguf => "gguf",
            Self::LiteRt => "lite_rt",
        }
    }

    pub fn from_db(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "lite_rt" | "litert" | "litertlm" | "task" => Self::LiteRt,
            _ => Self::Gguf,
        }
    }

    pub fn infer_from_hint(hint: &str) -> Self {
        let lower = hint.trim().to_ascii_lowercase();
        if lower.ends_with(".litertlm") || lower.ends_with(".task") {
            Self::LiteRt
        } else {
            Self::Gguf
        }
    }

    pub fn is_compatible_with(&self, platform: PlatformTarget) -> bool {
        match platform {
            PlatformTarget::Android => matches!(self, Self::LiteRt),
            PlatformTarget::Macos | PlatformTarget::LinuxX86_64 | PlatformTarget::LinuxArm64 => {
                matches!(self, Self::Gguf)
            }
        }
    }
}

/// Mesh-synced custom model entry (custom URL or LAN-shared local GGUF/LiteRT file).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomCatalogEntry {
    pub id: String,
    pub display_name: String,
    pub format: CustomModelFormat,
    /// Optional download URL. `None` for local-file-only imports shared via LAN cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    /// Lowercase hex SHA-256 of the model artifact.
    #[serde(default)]
    pub sha256: String,
    /// File size in bytes (`0` if unknown before first download).
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default)]
    pub quantization: String,
    #[serde(default)]
    pub param_billions: u16,
    #[serde(default)]
    pub recommended_context: u32,
    #[serde(default)]
    pub added_by_node_id: String,
    #[serde(default)]
    pub added_by_node_name: String,
    pub updated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<DateTime<Utc>>,
}

impl CustomCatalogEntry {
    pub fn evaluate_fit(&self, usable_mem_mb: u64) -> HardwareFitBadge {
        if self.size_bytes == 0 {
            return HardwareFitBadge::Balanced;
        }
        let model_mb = self.size_bytes / (1024 * 1024);
        let kv_headroom_mb = if model_mb <= 3_072 { 512 } else { 1_024 };
        if model_mb + kv_headroom_mb > usable_mem_mb {
            HardwareFitBadge::TooLarge
        } else if model_mb * 2 <= usable_mem_mb {
            HardwareFitBadge::Fast
        } else {
            HardwareFitBadge::Balanced
        }
    }

    pub fn to_model_catalog_entry(&self) -> ModelCatalogEntry {
        let ext = match self.format {
            CustomModelFormat::LiteRt => "litertlm",
            CustomModelFormat::Gguf => "gguf",
        };
        ModelCatalogEntry {
            model_id: self.id.clone(),
            display_name: self.display_name.clone(),
            quantization: if self.quantization.trim().is_empty() {
                "CUSTOM".to_string()
            } else {
                self.quantization.clone()
            },
            param_billions: self.param_billions,
            size_bytes: self.size_bytes,
            sha256: self.sha256.clone(),
            recommended_context: if self.recommended_context == 0 {
                16_384
            } else {
                self.recommended_context
            },
            download_url: self.source_url.clone().unwrap_or_default(),
            resident_size_bytes: None,
            primary_filename: Some(format!("{}.{ext}", self.id)),
            extra_shards: Vec::new(),
            mmproj: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: None,
        }
    }
}

/// Locally installed and SHA-256 verified GGUF model tracked in `SymphonyStore`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstalledModel {
    pub model_id: String,
    pub display_name: String,
    pub file_path: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub quantization: String,
    pub param_billions: u16,
    pub recommended_context: u32,
    pub source_url: Option<String>,
    pub bench_tok_per_sec: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mmproj_path: Option<String>,
    #[serde(default)]
    pub supports_vision: bool,
    #[serde(default)]
    pub supports_audio: bool,
    /// Probed or catalog-seeded natively supported non-`Auto` thinking levels (`Some([])` = non-thinking, `None` = unprobed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_levels: Option<Vec<ThinkingLevel>>,
    pub installed_at: DateTime<Utc>,
}

/// Audited record of a single agent tool call executed during a Goal or Workspace Chat session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolInvocationRecord {
    pub id: Uuid,
    pub goal_id: Uuid,
    pub task_id: Option<Uuid>,
    pub tool_name: String,
    pub arguments_json: String,
    pub output_preview: String,
    pub success: bool,
    pub duration_ms: u64,
    pub created_at: DateTime<Utc>,
}

/// Persistent technical memory / convention learned by agents for a specific workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceMemory {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub key: String,
    pub content: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub updated_at: DateTime<Utc>,
}

/// Full workspace memory record exchanged during mesh replication (including soft-delete tombstones).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceMemorySyncRecord {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub key: String,
    pub content: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub deleted_at: Option<DateTime<Utc>>,
}

/// Compact per-workspace digest exchanged in mesh announcements to reconcile workspace memories.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceMemorySyncDigest {
    pub workspace_id: Uuid,
    pub record_count: usize,
    pub latest_updated_at: DateTime<Utc>,
    pub digest_hash: String,
}

/// Self-contained replication bundle for syncing a workspace's memories across the mesh.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceMemorySyncBundle {
    pub workspace_id: Uuid,
    #[serde(default)]
    pub workspace: Option<RegisteredWorkspace>,
    #[serde(default)]
    pub records: Vec<WorkspaceMemorySyncRecord>,
}

/// Persisted Model Context Protocol (MCP) server registration stored in SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerRecord {
    pub name: String,
    pub transport_json: String,
    pub enabled: bool,
    pub updated_at: DateTime<Utc>,
}

/// Execution outcome for an [`AutomationRun`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutomationRunStatus {
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

/// How an [`AutomationRun`] was initiated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutomationTriggerSource {
    Schedule,
    Manual,
}

/// Scheduled or on-demand recurring agent automation persisted in SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Automation {
    pub id: Uuid,
    pub name: String,
    pub prompt: String,
    pub workspace_id: Option<Uuid>,
    /// `"chat"`, `"plan"`, or `"agent"` (default `"agent"`).
    pub agent_mode: String,
    pub thinking_level: ThinkingLevel,
    pub model_id: Option<String>,
    /// Single owning mesh node that evaluates the schedule and executes inference.
    #[serde(default)]
    pub owner_node_id: String,
    /// Legacy alias synced with `owner_node_id` for inference routing compatibility.
    pub target_node_id: Option<String>,
    pub schedule: crate::schedule::AutomationSchedule,
    pub enabled: bool,
    /// Optional trust profile override pinned to this automation (`None` inherits workspace).
    #[serde(default)]
    pub trust_profile: Option<crate::permissions::TrustProfile>,
    /// Optional approval wait timeout in seconds (`None` = default 300s, `Some(0)` = auto-deny immediately).
    #[serde(default)]
    pub approval_timeout_secs: Option<u64>,
    pub next_run_at: Option<DateTime<Utc>>,
    pub last_run_at: Option<DateTime<Utc>>,
    pub last_run_status: Option<AutomationRunStatus>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Single execution record for an [`Automation`], linked to its dedicated Orchestrate thread (`goal_id`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationRun {
    pub id: Uuid,
    pub automation_id: Uuid,
    pub goal_id: Option<Uuid>,
    pub trigger: AutomationTriggerSource,
    pub status: AutomationRunStatus,
    pub output_preview: Option<String>,
    pub error_text: Option<String>,
    pub tool_calls_count: u32,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
}

/// Request payload to create or update an [`Automation`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpsertAutomationRequest {
    pub name: String,
    pub prompt: String,
    #[serde(default)]
    pub workspace_id: Option<Uuid>,
    #[serde(default = "default_automation_agent_mode")]
    pub agent_mode: String,
    #[serde(default)]
    pub thinking_level: ThinkingLevel,
    #[serde(default)]
    pub model_id: Option<String>,
    /// Owning mesh node that runs the schedule and inference.
    #[serde(default)]
    pub owner_node_id: Option<String>,
    #[serde(default)]
    pub target_node_id: Option<String>,
    pub schedule: crate::schedule::AutomationSchedule,
    #[serde(default = "default_automation_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub trust_profile: Option<crate::permissions::TrustProfile>,
    #[serde(default)]
    pub approval_timeout_secs: Option<u64>,
}

/// Self-contained replication bundle for syncing an [`Automation`] and its run history across the mesh.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationSyncBundle {
    pub automation: Automation,
    #[serde(default)]
    pub workspace: Option<RegisteredWorkspace>,
    #[serde(default)]
    pub runs: Vec<AutomationRun>,
    #[serde(default)]
    pub checkpoints: Vec<ChangeCheckpoint>,
}

/// Compact digest exchanged in mesh peer announcements to reconcile [`Automation`] records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationSyncDigest {
    pub automation_id: Uuid,
    pub updated_at: DateTime<Utc>,
    pub run_count: usize,
    #[serde(default)]
    pub latest_run_activity_at: Option<DateTime<Utc>>,
}

/// Live in-flight automation run advertised by its owning mesh node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveAutomationRunSnapshot {
    pub automation_id: Uuid,
    pub run_id: Uuid,
    pub goal_id: Option<Uuid>,
    pub owner_node_id: String,
    pub started_at: DateTime<Utc>,
}

fn default_automation_agent_mode() -> String {
    "agent".into()
}

fn default_automation_enabled() -> bool {
    true
}

/// Prefix used in `model_id` strings to identify an external AI provider model:
/// `provider:<provider_id>:<upstream_model_id>`.
pub const EXTERNAL_MODEL_PREFIX: &str = "provider:";

/// Prefix used in `model_id` strings to identify a LAN-proxied external AI provider model hosted
/// by a paired peer: `peer_provider:<peer_node_id>:<provider_id>:<upstream_model_id>`.
pub const PEER_EXTERNAL_MODEL_PREFIX: &str = "peer_provider:";

/// Formats a canonical external model identifier for Orchestrate/Automations routing.
pub fn format_external_model_id(provider_id: &str, model_id: &str) -> String {
    format!("{EXTERNAL_MODEL_PREFIX}{provider_id}:{model_id}")
}

/// Parses `provider:<provider_id>:<upstream_model_id>` into `(provider_id, upstream_model_id)`.
pub fn parse_external_model_id(raw: &str) -> Option<(&str, &str)> {
    let rest = raw.strip_prefix(EXTERNAL_MODEL_PREFIX)?;
    let (provider_id, model_id) = rest.split_once(':')?;
    if provider_id.is_empty() || model_id.is_empty() {
        return None;
    }
    Some((provider_id, model_id))
}

/// Formats a canonical LAN-proxied external model identifier routed through a paired peer.
pub fn format_peer_external_model_id(
    peer_node_id: &str,
    provider_id: &str,
    model_id: &str,
) -> String {
    format!("{PEER_EXTERNAL_MODEL_PREFIX}{peer_node_id}:{provider_id}:{model_id}")
}

/// Parses `peer_provider:<peer_node_id>:<provider_id>:<upstream_model_id>` into
/// `(peer_node_id, provider_id, upstream_model_id)`.
pub fn parse_peer_external_model_id(raw: &str) -> Option<(&str, &str, &str)> {
    let rest = raw.strip_prefix(PEER_EXTERNAL_MODEL_PREFIX)?;
    let (peer_node_id, after_peer) = rest.split_once(':')?;
    let (provider_id, model_id) = after_peer.split_once(':')?;
    if peer_node_id.is_empty() || provider_id.is_empty() || model_id.is_empty() {
        return None;
    }
    Some((peer_node_id, provider_id, model_id))
}

/// Masks a raw API key for safe display in UI and logs without exposing secret material.
pub fn mask_api_key(raw: &str) -> String {
    let trimmed = raw.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        return "••••".to_string();
    }
    let prefix_len = if chars.len() >= 14 { 6 } else { 3 };
    let prefix: String = chars[..prefix_len].iter().collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    format!("{prefix}•••{suffix}")
}

/// Wire protocol family spoken by an external AI provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalProviderProtocol {
    Anthropic,
    Gemini,
    OpenAiCompatible,
}

/// Last known connectivity status for an external AI provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ExternalProviderStatus {
    #[default]
    Untested,
    Connected,
    Error,
    Disabled,
}

/// Single model exposed by an external AI provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalProviderModel {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub context_length: Option<u32>,
    #[serde(default = "default_provider_model_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub supports_vision: bool,
    #[serde(default = "default_provider_model_supports_tools")]
    pub supports_tools: bool,
    #[serde(default)]
    pub supports_reasoning: bool,
    /// Natively supported non-`Auto` thinking levels (`Some([])` = non-thinking, `None` = unknown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_levels: Option<Vec<ThinkingLevel>>,
    #[serde(default = "default_provider_model_available")]
    pub available: bool,
}

fn default_provider_model_enabled() -> bool {
    true
}

fn default_provider_model_supports_tools() -> bool {
    true
}

fn default_provider_model_available() -> bool {
    true
}

/// Metadata-only summary of an external AI provider shared with paired LAN peers when
/// [`ExternalProviderPolicy::share_with_lan`] is enabled.
///
/// Intentionally omits API keys, key masks, base URLs, and error strings so secrets never leave
/// the host device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedExternalProvider {
    pub id: String,
    pub name: String,
    pub protocol: ExternalProviderProtocol,
    #[serde(default)]
    pub latency_ms: Option<u64>,
    #[serde(default)]
    pub models: Vec<ExternalProviderModel>,
}

impl SharedExternalProvider {
    /// Builds a shareable metadata summary from a local provider config if enabled and exposing
    /// at least one enabled, available model.
    pub fn from_config(cfg: &ExternalProviderConfig) -> Option<Self> {
        if !cfg.enabled {
            return None;
        }
        let models: Vec<ExternalProviderModel> = cfg
            .models
            .iter()
            .filter(|m| m.enabled && m.available)
            .cloned()
            .collect();
        if models.is_empty() {
            return None;
        }
        Some(Self {
            id: cfg.id.clone(),
            name: cfg.name.clone(),
            protocol: cfg.protocol,
            latency_ms: cfg.latency_ms,
            models,
        })
    }
}

/// Persisted external AI provider configuration (secrets are stored out-of-band in `SecretStore`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalProviderConfig {
    pub id: String,
    pub name: String,
    pub preset: String,
    pub protocol: ExternalProviderProtocol,
    pub base_url: String,
    #[serde(default)]
    pub key_mask: Option<String>,
    #[serde(default)]
    pub has_api_key: bool,
    pub enabled: bool,
    pub status: ExternalProviderStatus,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub latency_ms: Option<u64>,
    #[serde(default)]
    pub models: Vec<ExternalProviderModel>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Request payload to create or update an external AI provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpsertExternalProviderRequest {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default = "default_provider_preset")]
    pub preset: String,
    pub protocol: ExternalProviderProtocol,
    pub base_url: String,
    /// When `Some(non-empty)`, writes/replaces the API key in the local secret store.
    /// When `None`, preserves any existing stored key on update.
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub clear_api_key: bool,
    #[serde(default = "default_provider_model_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub models: Vec<ExternalProviderModel>,
}

fn default_provider_preset() -> String {
    "custom".into()
}

/// Live connectivity & model discovery result for an external AI provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalProviderTestResult {
    pub ok: bool,
    pub latency_ms: u64,
    #[serde(default)]
    pub discovered_models: Vec<ExternalProviderModel>,
    #[serde(default)]
    pub error: Option<String>,
}

/// Local-first routing policy for external AI providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ExternalProviderRoutingMode {
    #[default]
    Explicit,
    Fallback,
}

/// Guardrail preferences for external AI providers (persisted locally, never synced over LAN).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalProviderPolicy {
    #[serde(default)]
    pub routing_mode: ExternalProviderRoutingMode,
    #[serde(default = "default_confirm_workspace_files")]
    pub confirm_workspace_files: bool,
    #[serde(default)]
    pub share_with_lan: bool,
}

fn default_confirm_workspace_files() -> bool {
    true
}

impl Default for ExternalProviderPolicy {
    fn default() -> Self {
        Self {
            routing_mode: ExternalProviderRoutingMode::Explicit,
            confirm_workspace_files: true,
            share_with_lan: false,
        }
    }
}

/// Lifecycle state of an atomic Git checkpoint created by an agent or subagent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointStatus {
    #[default]
    Active,
    PartiallyReverted,
    Reverted,
}

/// Lifecycle state of an individual file inside a [`ChangeCheckpoint`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointFileStatus {
    #[default]
    Active,
    Reverted,
}

/// Per-file diff metadata and revert state belonging to a [`ChangeCheckpoint`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeCheckpointFile {
    pub checkpoint_id: Uuid,
    pub file_path: String,
    pub additions: u32,
    pub deletions: u32,
    #[serde(default)]
    pub status: CheckpointFileStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverted_by_sha: Option<String>,
}

/// Atomic Git commit checkpoint created for a main agent turn or delegated subagent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeCheckpoint {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub goal_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_message_id: Option<Uuid>,
    /// `"conductor"` or `"subagent"`.
    pub agent_role: String,
    pub agent_label: String,
    pub branch_name: String,
    pub worktree_path: String,
    pub commit_sha: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_sha: Option<String>,
    pub summary: String,
    #[serde(default)]
    pub status: CheckpointStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverted_by_sha: Option<String>,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverted_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub files: Vec<ChangeCheckpointFile>,
}

/// Target granularity for a selective undo operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UndoCheckpointScope {
    Run {
        run_id: Uuid,
    },
    Turn {
        goal_id: Uuid,
        turn_message_id: Uuid,
    },
    Checkpoint {
        checkpoint_id: Uuid,
    },
    File {
        checkpoint_id: Uuid,
        file_path: String,
    },
}

/// Details of a later commit that overlaps lines being undone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoConflictEntry {
    pub file_path: String,
    pub conflicting_commit_sha: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflicting_checkpoint_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflicting_agent_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflicting_run_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflicting_summary: Option<String>,
}

/// Unified diff payload for a single file inside a [`ChangeCheckpoint`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointDiffResponse {
    pub checkpoint_id: Uuid,
    pub file_path: String,
    pub commit_sha: String,
    pub diff: String,
}

/// Outcome of a selective undo request (clean revert or conflict report with zero mutations).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoCheckpointResult {
    pub reverted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revert_commit_sha: Option<String>,
    #[serde(default)]
    pub reverted_checkpoint_ids: Vec<Uuid>,
    #[serde(default)]
    pub reverted_files: Vec<String>,
    #[serde(default)]
    pub conflicts: Vec<UndoConflictEntry>,
    pub message: String,
}
