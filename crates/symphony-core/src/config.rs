use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

use crate::domain::{
    IdlePolicyConfig, InferenceEngineConfig, KvCacheQuant, LlamaServerSource,
    ModelInferenceOverride, NodeCapability, NodeId, PlatformTarget,
};
use crate::error::{Result, SymphonyError};
use crate::protocol::{DEFAULT_DAEMON_PORT, DEFAULT_MESH_PORT};

static PLATFORM_DATA_ROOT: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();

fn platform_root_cell() -> &'static RwLock<Option<PathBuf>> {
    PLATFORM_DATA_ROOT.get_or_init(|| RwLock::new(None))
}

/// Registers an explicit platform application data directory (used on Android where `$HOME` is unset
/// inside the app sandbox and paths come from `Context.getFilesDir()` / Tauri `app_data_dir()`).
pub fn set_platform_data_root(root: impl AsRef<Path>) {
    if let Ok(mut guard) = platform_root_cell().write() {
        *guard = Some(root.as_ref().to_path_buf());
    }
}

/// Returns any explicitly registered platform data directory.
pub fn platform_data_root() -> Option<PathBuf> {
    platform_root_cell().read().ok().and_then(|g| g.clone())
}

/// Canonical filesystem layout for Symphony's local state, models, and certificates.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SymphonyPaths {
    pub data_dir: PathBuf,
    pub config_dir: PathBuf,
    pub db_path: PathBuf,
    pub models_dir: PathBuf,
    pub bin_dir: PathBuf,
    pub certs_dir: PathBuf,
    pub worktrees_dir: PathBuf,
    pub logs_dir: PathBuf,
    #[serde(default)]
    pub attachments_dir: PathBuf,
    pub node_config_path: PathBuf,
}

impl SymphonyPaths {
    /// Resolves standard OS application directories (`~/Library/Application Support/dev.symphony.symphony` on macOS,
    /// `~/.local/share/symphony` on Linux, `<filesDir>` on Android), honoring `SYMPHONY_DATA_ROOT` when set.
    pub fn discover() -> Result<Self> {
        if let Ok(override_root) = std::env::var("SYMPHONY_DATA_ROOT") {
            let trimmed = override_root.trim();
            if !trimmed.is_empty() {
                return Ok(Self::from_root(trimmed));
            }
        }
        if let Some(platform_root) = platform_data_root() {
            return Ok(Self::from_root(platform_root));
        }
        if let Some(proj) = ProjectDirs::from("dev", "symphony", "symphony") {
            return Ok(Self::from_roots(
                proj.data_local_dir().to_path_buf(),
                proj.config_dir().to_path_buf(),
            ));
        }
        #[cfg(target_os = "android")]
        {
            for candidate in [
                "/data/user/0/dev.knoir.symphony/files",
                "/data/data/dev.knoir.symphony/files",
            ] {
                let p = PathBuf::from(candidate);
                if p.exists() || std::fs::create_dir_all(&p).is_ok() {
                    return Ok(Self::from_root(p));
                }
            }
        }
        Err(SymphonyError::Validation(
            "unable to determine user home/data directory".into(),
        ))
    }

    /// Creates a `SymphonyPaths` rooted inside an explicit directory (ideal for tests or portable mode).
    pub fn from_root(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref().to_path_buf();
        Self::from_roots(root.join("data"), root.join("config"))
    }

    fn from_roots(data_dir: PathBuf, config_dir: PathBuf) -> Self {
        Self {
            db_path: data_dir.join("symphony.db"),
            models_dir: data_dir.join("models"),
            bin_dir: data_dir.join("bin"),
            certs_dir: config_dir.join("certs"),
            worktrees_dir: data_dir.join("worktrees"),
            logs_dir: data_dir.join("logs"),
            attachments_dir: data_dir.join("attachments"),
            node_config_path: config_dir.join("node_config.json"),
            data_dir,
            config_dir,
        }
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        for dir in [
            &self.data_dir,
            &self.config_dir,
            &self.models_dir,
            &self.bin_dir,
            &self.certs_dir,
            &self.worktrees_dir,
            &self.logs_dir,
            &self.attachments_dir,
        ] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }

    /// Returns the content-addressed path for an attachment blob identified by its 64-hex SHA-256.
    pub fn attachment_blob_path(&self, sha256: &str) -> Result<PathBuf> {
        let trimmed = sha256.trim().to_ascii_lowercase();
        if trimmed.len() != 64 || !trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(SymphonyError::Validation(
                "attachment sha256 must be a 64-character hex digest".into(),
            ));
        }
        Ok(self.attachments_dir.join(trimmed))
    }

    /// Persists raw attachment bytes into the content-addressed attachments directory and returns
    /// the lowercase hex SHA-256 digest.
    pub fn write_attachment_blob(&self, bytes: &[u8]) -> Result<String> {
        use sha2::{Digest, Sha256};
        std::fs::create_dir_all(&self.attachments_dir)?;
        let digest = hex::encode(Sha256::digest(bytes));
        let path = self.attachments_dir.join(&digest);
        if !path.is_file() {
            std::fs::write(&path, bytes)?;
        }
        Ok(digest)
    }

    /// Returns the local-only file path for optional web search provider settings & API keys.
    pub fn web_search_config_path(&self) -> PathBuf {
        self.config_dir.join("web_search.json")
    }

    /// Reads raw attachment bytes by 64-hex SHA-256 digest if present locally.
    pub fn read_attachment_blob(&self, sha256: &str) -> Result<Option<Vec<u8>>> {
        let path = self.attachment_blob_path(sha256)?;
        if !path.is_file() {
            return Ok(None);
        }
        Ok(Some(std::fs::read(path)?))
    }
}

fn default_daemon_port() -> u16 {
    DEFAULT_DAEMON_PORT
}

fn default_true() -> bool {
    true
}

/// Binary outcome scope for chat turn and scheduled automation OS notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationOutcomeScope {
    /// Notify on both completed and failed runs/turns.
    #[default]
    All,
    /// Notify only on failures/errors.
    FailuresOnly,
}

/// Per-device OS notification preferences (local-only; never synced across mesh peers).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationConfig {
    /// Master opt-in switch (defaults to `false`).
    #[serde(default)]
    pub enabled: bool,
    /// Notify when an agent pauses for a permission approval or clarifying question.
    #[serde(default = "default_true")]
    pub needs_input: bool,
    /// Notify when an interactive Orchestrate chat turn finishes or fails.
    #[serde(default = "default_true")]
    pub chat_turns: bool,
    /// Whether chat turn notifications fire for completed+failed (`all`) or failures only (`failures_only`).
    #[serde(default)]
    pub chat_turns_scope: NotificationOutcomeScope,
    /// Notify when a scheduled automation run finishes or fails.
    #[serde(default = "default_true")]
    pub automations: bool,
    /// Whether scheduled automation notifications fire for completed+failed (`all`) or failures only (`failures_only`).
    #[serde(default)]
    pub automations_scope: NotificationOutcomeScope,
    /// Notify when a local model download completes or fails.
    #[serde(default = "default_true")]
    pub model_downloads: bool,
}

impl Default for NotificationConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            needs_input: true,
            chat_turns: true,
            chat_turns_scope: NotificationOutcomeScope::All,
            automations: true,
            automations_scope: NotificationOutcomeScope::All,
            model_downloads: true,
        }
    }
}

/// Persistent per-node configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeConfig {
    pub node_id: NodeId,
    pub display_name: String,
    pub platform: PlatformTarget,
    pub mesh_port: u16,
    #[serde(default = "default_daemon_port")]
    pub daemon_port: u16,
    pub capabilities: Vec<NodeCapability>,
    pub idle_policy: IdlePolicyConfig,
    pub llama_server_source: LlamaServerSource,
    #[serde(default)]
    pub preferred_model_id: Option<String>,
    /// Optional explicit context window override (in tokens) for local inference.
    /// `None` enables hardware-aware automatic context sizing.
    #[serde(default)]
    pub context_length_override: Option<u32>,
    /// Optional per-model context window overrides (`model_id -> tokens`).
    /// Takes precedence over `context_length_override` when loading a matching model.
    #[serde(default)]
    pub model_context_overrides: BTreeMap<String, u32>,
    /// KV-cache quantization profile for local `llama-server` inference (`Balanced` vs `Compact`).
    #[serde(default)]
    pub kv_cache_quant: KvCacheQuant,
    /// Device/engine-level local inference settings (`llama-server` on desktop, `LiteRT-LM` on Android).
    #[serde(default)]
    pub inference_engine: InferenceEngineConfig,
    /// Optional per-model inference overrides (`model_id -> override`).
    #[serde(default)]
    pub model_inference_overrides: BTreeMap<String, ModelInferenceOverride>,
    pub static_peers: Vec<String>,
    /// Opt-in flag to expose outbound internet tool (`web`).
    /// Disabled by default to preserve strict local-only privacy.
    #[serde(default)]
    pub allow_web_tools: bool,
    /// Opt-in flag to allow agents to push branches (`git_push`) and open PRs (`create_pull_request`).
    /// Disabled by default so human approval happens in the Review Queue.
    #[serde(default)]
    pub allow_git_push: bool,
    /// Per-device OS notification preferences (local-only; opt-in and disabled by default).
    #[serde(default)]
    pub notifications: NotificationConfig,
}

impl NodeConfig {
    pub fn default_for_local_host(
        display_name: impl Into<String>,
        platform: PlatformTarget,
    ) -> Self {
        let display_name = display_name.into();
        let node_id = NodeId::generate(&display_name);
        Self {
            node_id,
            display_name,
            platform,
            mesh_port: DEFAULT_MESH_PORT,
            daemon_port: DEFAULT_DAEMON_PORT,
            capabilities: platform.default_capabilities(),
            idle_policy: IdlePolicyConfig::default_for_platform(platform),
            llama_server_source: LlamaServerSource::default(),
            preferred_model_id: None,
            context_length_override: None,
            model_context_overrides: BTreeMap::new(),
            kv_cache_quant: KvCacheQuant::default(),
            inference_engine: InferenceEngineConfig::default(),
            model_inference_overrides: BTreeMap::new(),
            static_peers: Vec::new(),
            allow_web_tools: false,
            allow_git_push: false,
            notifications: NotificationConfig::default(),
        }
    }

    /// Loads `node_config.json` from `paths` if present, otherwise initializes and persists a new config.
    pub fn load_or_init(
        paths: &SymphonyPaths,
        default_display_name: impl Into<String>,
        platform: PlatformTarget,
    ) -> Result<Self> {
        if paths.node_config_path.is_file() {
            let raw = std::fs::read_to_string(&paths.node_config_path)?;
            if let Ok(cfg) = serde_json::from_str::<Self>(&raw) {
                return Ok(cfg);
            }
        }
        let cfg = Self::default_for_local_host(default_display_name, platform);
        cfg.save(paths)?;
        Ok(cfg)
    }

    pub fn save(&self, paths: &SymphonyPaths) -> Result<()> {
        if let Some(parent) = paths.node_config_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let payload = serde_json::to_string_pretty(self)?;
        std::fs::write(&paths.node_config_path, payload)?;
        Ok(())
    }
}

/// Local-only optional web search provider URLs & API keys.
/// Persisted in `config_dir/web_search.json` (0600 on Unix) and never synced over the mTLS mesh.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebSearchConfig {
    #[serde(default)]
    pub searxng_url: Option<String>,
    #[serde(default)]
    pub brave_api_key: Option<String>,
    #[serde(default)]
    pub github_token: Option<String>,
    #[serde(default)]
    pub stackexchange_key: Option<String>,
}

/// Partial update payload for [`WebSearchConfig`].
/// - `None`: leave existing saved value unchanged.
/// - `Some("")` (or whitespace-only): clear saved value.
/// - `Some(val)`: save trimmed value.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebSearchConfigUpdate {
    #[serde(default)]
    pub searxng_url: Option<String>,
    #[serde(default)]
    pub brave_api_key: Option<String>,
    #[serde(default)]
    pub github_token: Option<String>,
    #[serde(default)]
    pub stackexchange_key: Option<String>,
}

/// Sanitized status view of [`WebSearchConfig`] for Settings UI & local HTTP API.
/// Never exposes raw secret tokens; returns masked hints and whether values come from env vars.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebSearchConfigStatus {
    pub searxng_url: Option<String>,
    pub searxng_from_env: bool,
    pub brave_api_key_set: bool,
    pub brave_api_key_hint: Option<String>,
    pub brave_from_env: bool,
    pub github_token_set: bool,
    pub github_token_hint: Option<String>,
    pub github_from_env: bool,
    pub stackexchange_key_set: bool,
    pub stackexchange_key_hint: Option<String>,
    pub stackexchange_from_env: bool,
}

fn non_empty_trimmed(opt: Option<&str>) -> Option<String> {
    opt.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn env_non_empty(var: &str) -> Option<String> {
    std::env::var(var)
        .ok()
        .as_deref()
        .and_then(|s| non_empty_trimmed(Some(s)))
}

fn mask_secret_hint(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    if chars.len() <= 6 {
        return "••••••".to_string();
    }
    let tail: String = chars[chars.len() - 4..].iter().collect();
    if chars.len() >= 12 {
        let head: String = chars[..4].iter().collect();
        format!("{head}••••{tail}")
    } else {
        format!("••••{tail}")
    }
}

fn apply_optional_field(slot: &mut Option<String>, update: Option<String>) {
    if let Some(val) = update {
        let trimmed = val.trim();
        if trimmed.is_empty() {
            *slot = None;
        } else {
            *slot = Some(trimmed.to_string());
        }
    }
}

impl WebSearchConfig {
    /// Loads saved `web_search.json` if present; returns empty default if absent or unreadable.
    pub fn load(paths: &SymphonyPaths) -> Self {
        let path = paths.web_search_config_path();
        if path.is_file() {
            if let Ok(raw) = std::fs::read_to_string(&path) {
                if let Ok(cfg) = serde_json::from_str::<Self>(&raw) {
                    return cfg;
                }
            }
        }
        Self::default()
    }

    /// Saves `web_search.json` with restrictive `0600` permissions on Unix platforms.
    pub fn save(&self, paths: &SymphonyPaths) -> Result<()> {
        let path = paths.web_search_config_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let payload = serde_json::to_string_pretty(self)?;
        std::fs::write(&path, payload)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    /// Applies a partial update in place.
    pub fn apply_update(&mut self, update: WebSearchConfigUpdate) {
        apply_optional_field(&mut self.searxng_url, update.searxng_url);
        apply_optional_field(&mut self.brave_api_key, update.brave_api_key);
        apply_optional_field(&mut self.github_token, update.github_token);
        apply_optional_field(&mut self.stackexchange_key, update.stackexchange_key);
    }

    /// Loads saved config (via [`SymphonyPaths::discover`]) overlaid with environment variable fallbacks.
    pub fn load_effective() -> Self {
        let saved = SymphonyPaths::discover()
            .map(|p| Self::load(&p))
            .unwrap_or_default();
        saved.with_env_fallbacks()
    }

    /// Fills any unset fields from standard `SYMPHONY_*` (and `GITHUB_TOKEN`) environment variables.
    pub fn with_env_fallbacks(&self) -> Self {
        Self {
            searxng_url: non_empty_trimmed(self.searxng_url.as_deref())
                .or_else(|| env_non_empty("SYMPHONY_SEARXNG_URL")),
            brave_api_key: non_empty_trimmed(self.brave_api_key.as_deref())
                .or_else(|| env_non_empty("SYMPHONY_BRAVE_API_KEY")),
            github_token: non_empty_trimmed(self.github_token.as_deref())
                .or_else(|| env_non_empty("SYMPHONY_GITHUB_TOKEN"))
                .or_else(|| env_non_empty("GITHUB_TOKEN")),
            stackexchange_key: non_empty_trimmed(self.stackexchange_key.as_deref())
                .or_else(|| env_non_empty("SYMPHONY_STACKEXCHANGE_KEY")),
        }
    }

    /// Builds a sanitized UI/API status snapshot without exposing raw secrets.
    pub fn to_status(&self) -> WebSearchConfigStatus {
        let saved_searxng = non_empty_trimmed(self.searxng_url.as_deref());
        let env_searxng = env_non_empty("SYMPHONY_SEARXNG_URL");
        let (searxng_url, searxng_from_env) = match saved_searxng {
            Some(v) => (Some(v), false),
            None => (env_searxng.clone(), env_searxng.is_some()),
        };

        let saved_brave = non_empty_trimmed(self.brave_api_key.as_deref());
        let env_brave = env_non_empty("SYMPHONY_BRAVE_API_KEY");
        let (brave_effective, brave_from_env) = match saved_brave {
            Some(v) => (Some(v), false),
            None => (env_brave.clone(), env_brave.is_some()),
        };

        let saved_gh = non_empty_trimmed(self.github_token.as_deref());
        let env_gh =
            env_non_empty("SYMPHONY_GITHUB_TOKEN").or_else(|| env_non_empty("GITHUB_TOKEN"));
        let (gh_effective, github_from_env) = match saved_gh {
            Some(v) => (Some(v), false),
            None => (env_gh.clone(), env_gh.is_some()),
        };

        let saved_se = non_empty_trimmed(self.stackexchange_key.as_deref());
        let env_se = env_non_empty("SYMPHONY_STACKEXCHANGE_KEY");
        let (se_effective, stackexchange_from_env) = match saved_se {
            Some(v) => (Some(v), false),
            None => (env_se.clone(), env_se.is_some()),
        };

        WebSearchConfigStatus {
            searxng_url,
            searxng_from_env,
            brave_api_key_set: brave_effective.is_some(),
            brave_api_key_hint: brave_effective.as_deref().map(mask_secret_hint),
            brave_from_env,
            github_token_set: gh_effective.is_some(),
            github_token_hint: gh_effective.as_deref().map(mask_secret_hint),
            github_from_env,
            stackexchange_key_set: se_effective.is_some(),
            stackexchange_key_hint: se_effective.as_deref().map(mask_secret_hint),
            stackexchange_from_env,
        }
    }
}

/// Trims, unquotes, collapses whitespace, and caps a candidate device display name.
pub fn sanitize_display_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches(|c| c == '"' || c == '\'').trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return None;
    }
    let capped: String = normalized.chars().take(64).collect();
    Some(capped)
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "android"))]
fn run_short_command(program: &str, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new(program)
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    sanitize_display_name(&stdout)
}

/// Best-effort OS-native detection of a human-friendly device display name.
/// Falls back to `platform.display_label()` if no OS name is available.
pub fn detect_system_display_name(platform: PlatformTarget) -> String {
    #[cfg(target_os = "macos")]
    {
        for (cmd, args) in [
            ("scutil", &["--get", "ComputerName"][..]),
            ("scutil", &["--get", "LocalHostName"][..]),
            ("hostname", &["-s"][..]),
        ] {
            if let Some(name) = run_short_command(cmd, args) {
                return name;
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        if let Ok(content) = std::fs::read_to_string("/etc/machine-info") {
            for line in content.lines() {
                if let Some(val) = line.trim().strip_prefix("PRETTY_HOSTNAME=") {
                    if let Some(name) = sanitize_display_name(val) {
                        return name;
                    }
                }
            }
        }
        if let Some(name) = run_short_command("hostnamectl", &["--pretty"]) {
            return name;
        }
        if let Ok(raw) = std::fs::read_to_string("/etc/hostname") {
            if let Some(name) = sanitize_display_name(&raw) {
                return name;
            }
        }
        if let Some(name) = run_short_command("hostname", &["-s"]) {
            return name;
        }
    }

    #[cfg(target_os = "android")]
    {
        for prop in [
            "ro.product.marketname",
            "ro.product.vendor.marketname",
            "ro.product.model",
            "ro.product.device",
        ] {
            if let Some(name) = run_short_command("getprop", &[prop]) {
                return name;
            }
        }
    }

    platform.display_label().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_display_name_handles_quotes_whitespace_and_length() {
        assert_eq!(sanitize_display_name("   "), None);
        assert_eq!(
            sanitize_display_name("  \"Alex's   MacBook  Pro\" \n"),
            Some("Alex's MacBook Pro".to_string())
        );
        let long = "a".repeat(100);
        assert_eq!(sanitize_display_name(&long).unwrap().len(), 64);
    }

    #[test]
    fn detect_system_display_name_is_non_empty() {
        let name = detect_system_display_name(PlatformTarget::Macos);
        assert!(!name.trim().is_empty());
    }

    #[test]
    fn web_search_config_roundtrip_and_partial_update() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = SymphonyPaths::from_root(tmp.path());
        let mut cfg = WebSearchConfig::load(&paths);
        assert_eq!(cfg, WebSearchConfig::default());

        cfg.apply_update(WebSearchConfigUpdate {
            searxng_url: Some(" https://search.local/ ".into()),
            brave_api_key: Some("BSA1234567890abcd".into()),
            github_token: Some("ghp_1234567890wxyz".into()),
            stackexchange_key: None,
        });
        cfg.save(&paths).expect("save web_search.json");

        let reloaded = WebSearchConfig::load(&paths);
        assert_eq!(
            reloaded.searxng_url.as_deref(),
            Some("https://search.local/")
        );
        assert_eq!(reloaded.brave_api_key.as_deref(), Some("BSA1234567890abcd"));
        assert_eq!(reloaded.github_token.as_deref(), Some("ghp_1234567890wxyz"));
        assert_eq!(reloaded.stackexchange_key, None);

        let status = reloaded.to_status();
        assert!(status.brave_api_key_set);
        assert_eq!(status.brave_api_key_hint.as_deref(), Some("BSA1••••abcd"));
        assert!(status.github_token_set);
        assert_eq!(status.github_token_hint.as_deref(), Some("ghp_••••wxyz"));

        // Partial update: clear brave_api_key, preserve github_token
        let mut updated = reloaded;
        updated.apply_update(WebSearchConfigUpdate {
            brave_api_key: Some("   ".into()),
            ..Default::default()
        });
        assert_eq!(updated.brave_api_key, None);
        assert_eq!(updated.github_token.as_deref(), Some("ghp_1234567890wxyz"));
    }

    #[test]
    fn notification_config_defaults_opt_in_and_backward_compatible() {
        let def = NotificationConfig::default();
        assert!(!def.enabled);
        assert!(def.needs_input);
        assert!(def.chat_turns);
        assert_eq!(def.chat_turns_scope, NotificationOutcomeScope::All);
        assert!(def.automations);
        assert_eq!(def.automations_scope, NotificationOutcomeScope::All);
        assert!(def.model_downloads);

        // Legacy node_config.json without `notifications` field deserializes with defaults.
        let mut cfg = NodeConfig::default_for_local_host("Test Mac", PlatformTarget::Macos);
        let mut json_val = serde_json::to_value(&cfg).expect("serialize NodeConfig");
        json_val.as_object_mut().unwrap().remove("notifications");
        let parsed: NodeConfig = serde_json::from_value(json_val).expect("deserialize legacy");
        assert_eq!(parsed.notifications, NotificationConfig::default());

        // Roundtrip binary scope (`failures_only`).
        cfg.notifications.enabled = true;
        cfg.notifications.chat_turns_scope = NotificationOutcomeScope::FailuresOnly;
        cfg.notifications.automations_scope = NotificationOutcomeScope::FailuresOnly;
        let roundtrip: NodeConfig =
            serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert!(roundtrip.notifications.enabled);
        assert_eq!(
            roundtrip.notifications.chat_turns_scope,
            NotificationOutcomeScope::FailuresOnly
        );
        assert_eq!(
            roundtrip.notifications.automations_scope,
            NotificationOutcomeScope::FailuresOnly
        );
    }
}
