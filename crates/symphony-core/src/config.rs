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
}
