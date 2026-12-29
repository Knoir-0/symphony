use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use reqwest::header::{CONTENT_LENGTH, ETAG, RANGE};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use symphony_core::config::SymphonyPaths;
use symphony_core::domain::{InstalledModel, ModelCatalogEntry};
use symphony_core::{Result, SymphonyError, SymphonyStore};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

/// Lifecycle state of an active or completed GGUF model download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadState {
    ResolvingMetadata,
    Downloading,
    VerifyingSha256,
    Completed,
    Failed,
    Cancelled,
}

/// Real-time progress snapshot for a GGUF download.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadProgress {
    pub model_id: String,
    pub display_name: String,
    pub state: DownloadState,
    pub bytes_downloaded: u64,
    pub total_bytes: Option<u64>,
    pub speed_bps: u64,
    pub expected_sha256: Option<String>,
    #[serde(default)]
    pub source_peer: Option<String>,
    pub error: Option<String>,
    pub updated_at: DateTime<Utc>,
}

/// Candidate LAN peer capable of serving a verified GGUF blob over mTLS 1.3 (`PLAN.md` §7).
#[derive(Clone)]
pub struct LanBlobCandidate {
    pub peer_node_id: String,
    pub peer_display_name: String,
    pub blob_url: String,
    pub mtls_client: reqwest::Client,
}

/// Pluggable provider allowing `symphony-mesh` to satisfy GGUF downloads from paired LAN peers
/// before falling back to Hugging Face / internet downloads.
pub trait LanBlobSource: Send + Sync {
    fn peers_having_sha256(&self, sha256: &str) -> Vec<String>;
    fn resolve_lan_candidates(&self, sha256: &str) -> Vec<LanBlobCandidate>;
}

/// Parameters for downloading a custom Hugging Face (or direct HTTPS) GGUF file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomModelDownloadRequest {
    pub url: String,
    pub display_name: Option<String>,
    pub expected_sha256: Option<String>,
    pub quantization: Option<String>,
    pub param_billions: Option<u16>,
    pub recommended_context: Option<u32>,
    #[serde(default)]
    pub mmproj_url: Option<String>,
}

/// Remote LFS metadata discovered prior to downloading a custom GGUF URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteGgufMetadata {
    pub normalized_url: String,
    pub sha256: String,
    pub size_bytes: Option<u64>,
}

/// Validates whether `candidate` is a canonical 64-character hexadecimal SHA-256 digest.
pub fn is_valid_sha256_hex(candidate: &str) -> bool {
    let trimmed = candidate.trim();
    trimmed.len() == 64 && trimmed.chars().all(|c| c.is_ascii_hexdigit())
}

/// Validates that a model file path or URL has a supported extension for the given target platform:
/// - Android (`is_android = true`): `.litertlm` or `.task` (Google LiteRT-LM)
/// - Desktop (`is_android = false`): `.gguf` (`llama.cpp`)
pub fn validate_model_file_extension_for_target(path_or_url: &str, is_android: bool) -> Result<()> {
    let trimmed = path_or_url.trim();
    let without_fragment = trimmed.split('#').next().unwrap_or(trimmed);
    let without_query = without_fragment
        .split('?')
        .next()
        .unwrap_or(without_fragment);
    let filename = without_query
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(without_query)
        .to_ascii_lowercase();

    if is_android {
        if filename.ends_with(".litertlm") || filename.ends_with(".task") {
            return Ok(());
        }
        return Err(SymphonyError::Validation(
            "Unsupported model format for Android LiteRT-LM: expected a .litertlm or .task file (GGUF files cannot be loaded on Android)."
                .into(),
        ));
    }

    if filename.ends_with(".gguf") {
        return Ok(());
    }
    Err(SymphonyError::Validation(
        "Unsupported model format for desktop llama.cpp: expected a .gguf file (.litertlm and .task files are only supported on Android)."
            .into(),
    ))
}

/// Validates that a model file path or URL has a supported extension for the active host platform.
pub fn validate_model_file_extension(path_or_url: &str) -> Result<()> {
    validate_model_file_extension_for_target(path_or_url, cfg!(target_os = "android"))
}

/// Normalizes Hugging Face `/blob/` web URLs into direct `/resolve/` download URLs.
pub fn normalize_gguf_url(raw_url: &str) -> String {
    let trimmed = raw_url.trim();
    if (trimmed.starts_with("https://huggingface.co/")
        || trimmed.starts_with("http://huggingface.co/"))
        && trimmed.contains("/blob/")
    {
        return trimmed.replacen("/blob/", "/resolve/", 1);
    }
    trimmed.to_string()
}

/// Derives a sanitized `model_id` and human-readable metadata from a GGUF filename/URL.
pub fn infer_model_details_from_url(url: &str) -> (String, String, String, u16) {
    let without_query = url.split('?').next().unwrap_or(url);
    let filename = without_query
        .rsplit('/')
        .next()
        .unwrap_or("custom-model.gguf");
    let lower_filename = filename.to_ascii_lowercase();
    let is_litert = lower_filename.ends_with(".litertlm") || lower_filename.ends_with(".task");
    let stem = filename
        .strip_suffix(".gguf")
        .or_else(|| filename.strip_suffix(".GGUF"))
        .or_else(|| filename.strip_suffix(".litertlm"))
        .or_else(|| filename.strip_suffix(".LITERTLM"))
        .or_else(|| filename.strip_suffix(".task"))
        .or_else(|| filename.strip_suffix(".TASK"))
        .unwrap_or(filename);

    let model_id: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    let model_id = if model_id.is_empty() {
        "custom-gguf-model".to_string()
    } else {
        model_id
    };

    let upper = stem.to_ascii_uppercase();
    let quantization = [
        "Q4_K_M", "Q4_K_S", "Q5_K_M", "Q5_K_S", "Q6_K", "Q8_0", "IQ4_XS", "Q4_0", "F16",
    ]
    .into_iter()
    .find(|q| upper.contains(q))
    .unwrap_or(if is_litert { "LiteRT-LM" } else { "GGUF" })
    .to_string();

    let param_billions = extract_param_billions(&upper).unwrap_or(7);
    let display_name = stem.replace(['_', '-'], " ");

    (model_id, display_name, quantization, param_billions)
}

fn extract_param_billions(upper_stem: &str) -> Option<u16> {
    for token in upper_stem.split(|c: char| !c.is_ascii_alphanumeric() && c != '.') {
        if let Some(num_str) = token.strip_suffix('B') {
            if let Ok(val) = num_str.parse::<f32>() {
                if (0.5..=200.0).contains(&val) {
                    return Some(val.round().max(1.0) as u16);
                }
            }
        }
    }
    None
}

fn clean_etag_value(raw: &str) -> String {
    let s = raw.trim();
    let s = s.strip_prefix("W/").unwrap_or(s).trim();
    s.trim_matches('"').trim().to_ascii_lowercase()
}

/// Resolves the authoritative SHA-256 digest and byte size for a GGUF URL:
/// 1. Uses `explicit_sha256` if provided (validating 64-hex format).
/// 2. Issues a non-redirecting `HEAD` request to inspect Hugging Face LFS `X-Linked-ETag` / `ETag`
///    and `X-Linked-Size` / `Content-Length`.
/// 3. Falls back to the Hugging Face `/api/models/<org>/<repo>/paths-info/<rev>` endpoint if needed.
pub async fn resolve_remote_gguf_metadata(
    raw_url: &str,
    explicit_sha256: Option<&str>,
) -> Result<RemoteGgufMetadata> {
    let normalized_url = normalize_gguf_url(raw_url);
    if !normalized_url.starts_with("http://") && !normalized_url.starts_with("https://") {
        return Err(SymphonyError::Validation(
            "GGUF download URL must begin with https:// or http://".into(),
        ));
    }

    let provided_hash = explicit_sha256
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase());

    if let Some(ref h) = provided_hash {
        if !is_valid_sha256_hex(h) {
            return Err(SymphonyError::Validation(
                "expected SHA-256 must be a 64-character hexadecimal string".into(),
            ));
        }
    }

    let no_redirect_client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("symphony-inference/0.1")
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| SymphonyError::Network(e.to_string()))?;

    let mut discovered_hash: Option<String> = None;
    let mut discovered_size: Option<u64> = None;

    if let Ok(resp) = no_redirect_client.head(&normalized_url).send().await {
        let headers = resp.headers();
        for header_name in ["x-linked-etag", ETAG.as_str(), "x-checksum-sha256"] {
            if let Some(val) = headers.get(header_name).and_then(|v| v.to_str().ok()) {
                let candidate = clean_etag_value(val);
                if is_valid_sha256_hex(&candidate) {
                    discovered_hash = Some(candidate);
                    break;
                }
            }
        }
        for size_header in ["x-linked-size", CONTENT_LENGTH.as_str()] {
            if let Some(val) = headers.get(size_header).and_then(|v| v.to_str().ok()) {
                if let Ok(sz) = val.trim().parse::<u64>() {
                    if sz > 0 {
                        discovered_size = Some(sz);
                        break;
                    }
                }
            }
        }
    }

    // Secondary fallback for Hugging Face URLs via the paths-info JSON API.
    if discovered_hash.is_none() && provided_hash.is_none() {
        if let Some((api_url, repo_path)) = parse_hf_paths_info_endpoint(&normalized_url) {
            let api_client = reqwest::Client::builder()
                .user_agent("symphony-inference/0.1")
                .timeout(std::time::Duration::from_secs(15))
                .build()
                .map_err(|e| SymphonyError::Network(e.to_string()))?;
            if let Ok(resp) = api_client
                .post(&api_url)
                .json(&serde_json::json!({ "paths": [repo_path] }))
                .send()
                .await
            {
                if let Ok(items) = resp.json::<Vec<serde_json::Value>>().await {
                    if let Some(first) = items.first() {
                        if let Some(oid) = first
                            .pointer("/lfs/oid")
                            .and_then(|v| v.as_str())
                            .or_else(|| first.get("oid").and_then(|v| v.as_str()))
                        {
                            let cleaned = clean_etag_value(oid);
                            if is_valid_sha256_hex(&cleaned) {
                                discovered_hash = Some(cleaned);
                            }
                        }
                        if discovered_size.is_none() {
                            discovered_size = first
                                .pointer("/lfs/size")
                                .and_then(|v| v.as_u64())
                                .or_else(|| first.get("size").and_then(|v| v.as_u64()));
                        }
                    }
                }
            }
        }
    }

    let final_sha256 = match (provided_hash, discovered_hash) {
        (Some(explicit), Some(remote)) if explicit != remote => {
            return Err(SymphonyError::Validation(format!(
                "provided SHA-256 ({explicit}) does not match remote LFS SHA-256 ({remote})"
            )));
        }
        (Some(explicit), _) => explicit,
        (None, Some(remote)) => remote,
        (None, None) => {
            return Err(SymphonyError::Validation(
                "could not auto-resolve SHA-256 from remote headers; please provide the 64-character SHA-256 digest".into(),
            ));
        }
    };

    Ok(RemoteGgufMetadata {
        normalized_url,
        sha256: final_sha256,
        size_bytes: discovered_size,
    })
}

fn parse_hf_paths_info_endpoint(url: &str) -> Option<(String, String)> {
    let rest = url
        .strip_prefix("https://huggingface.co/")
        .or_else(|| url.strip_prefix("http://huggingface.co/"))?;
    let without_query = rest.split('?').next().unwrap_or(rest);
    let parts: Vec<&str> = without_query.split('/').collect();
    // Expect: <org>/<repo>/resolve/<rev>/<path...>
    if parts.len() < 5 || parts[2] != "resolve" {
        return None;
    }
    let org = parts[0];
    let repo = parts[1];
    let rev = parts[3];
    let file_path = parts[4..].join("/");
    Some((
        format!("https://huggingface.co/api/models/{org}/{repo}/paths-info/{rev}"),
        file_path,
    ))
}

/// Computes the hex-encoded SHA-256 of a file using chunked buffered I/O (safe for multi-GB GGUFs).
pub fn compute_file_sha256_streaming(path: impl AsRef<Path>) -> Result<String> {
    let file = std::fs::File::open(path.as_ref())?;
    let mut reader = std::io::BufReader::with_capacity(1024 * 1024, file);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Verifies that a GGUF or managed binary file matches its expected hex SHA-256 using streaming I/O.
pub fn verify_file_sha256(path: impl AsRef<Path>, expected_hex: &str) -> Result<()> {
    let actual = compute_file_sha256_streaming(path)?;
    if !actual.eq_ignore_ascii_case(expected_hex.trim()) {
        return Err(SymphonyError::Validation(format!(
            "SHA-256 mismatch: expected {}, got {actual}",
            expected_hex.trim()
        )));
    }
    Ok(())
}

/// Streaming SHA-256 verification with cancellation support and periodic `(bytes_hashed, speed_bps)` callbacks.
fn verify_file_sha256_with_progress(
    path: impl AsRef<Path>,
    expected_hex: &str,
    cancel_token: &CancellationToken,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<()> {
    let file = std::fs::File::open(path.as_ref())?;
    let mut reader = std::io::BufReader::with_capacity(1024 * 1024, file);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    let mut hashed: u64 = 0;
    let started = Instant::now();
    let mut last_emit = Instant::now();

    loop {
        if cancel_token.is_cancelled() {
            return Err(SymphonyError::Validation(
                "download cancelled by user".into(),
            ));
        }
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        hashed += n as u64;
        if last_emit.elapsed().as_millis() >= 120 {
            let elapsed_secs = started.elapsed().as_secs_f64().max(0.05);
            let speed_bps = (hashed as f64 / elapsed_secs) as u64;
            on_progress(hashed, speed_bps);
            last_emit = Instant::now();
        }
    }

    let elapsed_secs = started.elapsed().as_secs_f64().max(0.05);
    let speed_bps = (hashed as f64 / elapsed_secs) as u64;
    on_progress(hashed, speed_bps);

    let actual = hex::encode(hasher.finalize());
    if !actual.eq_ignore_ascii_case(expected_hex.trim()) {
        return Err(SymphonyError::Validation(format!(
            "SHA-256 mismatch: expected {}, got {actual}",
            expected_hex.trim()
        )));
    }
    Ok(())
}

/// Terminal download lifecycle event emitted for notifications and UI updates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DownloadEvent {
    Completed {
        model_id: String,
        display_name: String,
        total_bytes: Option<u64>,
        source_peer: Option<String>,
    },
    Failed {
        model_id: String,
        display_name: String,
        error: String,
    },
}

/// Manages resumable HTTP Range downloads, cancellation, and mandatory SHA-256 verification.
#[derive(Clone)]
pub struct GgufDownloadManager {
    paths: SymphonyPaths,
    store: SymphonyStore,
    http_client: reqwest::Client,
    progress: Arc<Mutex<BTreeMap<String, DownloadProgress>>>,
    cancellations: Arc<Mutex<BTreeMap<String, CancellationToken>>>,
    lan_source: Arc<Mutex<Option<Arc<dyn LanBlobSource>>>>,
    events_tx: tokio::sync::broadcast::Sender<DownloadEvent>,
}

impl GgufDownloadManager {
    pub fn new(paths: SymphonyPaths, store: SymphonyStore) -> Result<Self> {
        let http_client = reqwest::Client::builder()
            .user_agent("symphony-inference/0.1")
            .connect_timeout(std::time::Duration::from_secs(15))
            .build()
            .map_err(|e| SymphonyError::Network(e.to_string()))?;
        let (events_tx, _) = tokio::sync::broadcast::channel(64);

        Ok(Self {
            paths,
            store,
            http_client,
            progress: Arc::new(Mutex::new(BTreeMap::new())),
            cancellations: Arc::new(Mutex::new(BTreeMap::new())),
            lan_source: Arc::new(Mutex::new(None)),
            events_tx,
        })
    }

    /// Subscribes to terminal model download events (`Completed` / `Failed`).
    pub fn subscribe_events(&self) -> tokio::sync::broadcast::Receiver<DownloadEvent> {
        self.events_tx.subscribe()
    }

    pub fn set_lan_blob_source(&self, source: Arc<dyn LanBlobSource>) {
        if let Ok(mut guard) = self.lan_source.lock() {
            *guard = Some(source);
        }
    }

    pub fn peers_having_sha256(&self, sha256: &str) -> Vec<String> {
        self.lan_source
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .map(|src| src.peers_having_sha256(sha256))
            .unwrap_or_default()
    }

    fn lan_candidates(&self, sha256: &str) -> Vec<LanBlobCandidate> {
        self.lan_source
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .map(|src| src.resolve_lan_candidates(sha256))
            .unwrap_or_default()
    }

    pub fn list_downloads(&self) -> Vec<DownloadProgress> {
        self.progress
            .lock()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default()
    }

    pub fn get_download(&self, model_id: &str) -> Option<DownloadProgress> {
        self.progress
            .lock()
            .ok()
            .and_then(|m| m.get(model_id).cloned())
    }

    pub fn cancel_download(&self, model_id: &str) -> bool {
        let token = self
            .cancellations
            .lock()
            .ok()
            .and_then(|mut m| m.remove(model_id));
        if let Some(t) = token {
            t.cancel();
            self.update_state(model_id, |p| {
                p.state = DownloadState::Cancelled;
                p.speed_bps = 0;
                p.updated_at = Utc::now();
            });
            true
        } else {
            false
        }
    }

    /// Starts an asynchronous resumable download for a `ModelCatalogEntry`.
    pub fn spawn_catalog_download(&self, entry: ModelCatalogEntry) -> Result<DownloadProgress> {
        if self.is_actively_downloading(&entry.model_id) {
            if let Some(existing) = self.get_download(&entry.model_id) {
                return Ok(existing);
            }
        }

        let token = CancellationToken::new();
        if let Ok(mut guard) = self.cancellations.lock() {
            guard.insert(entry.model_id.clone(), token.clone());
        }

        let lan_first_peer = self.peers_having_sha256(&entry.sha256).into_iter().next();
        let initial = DownloadProgress {
            model_id: entry.model_id.clone(),
            display_name: entry.display_name.clone(),
            state: DownloadState::Downloading,
            bytes_downloaded: 0,
            total_bytes: if entry.size_bytes > 0 {
                Some(entry.size_bytes)
            } else {
                None
            },
            speed_bps: 0,
            expected_sha256: Some(entry.sha256.clone()),
            source_peer: lan_first_peer,
            error: None,
            updated_at: Utc::now(),
        };
        self.put_progress(initial.clone());

        let mgr = self.clone();
        tokio::spawn(async move {
            if let Err(err) = mgr.run_download_pipeline(entry.clone(), token).await {
                warn!(model_id = %entry.model_id, error = %err, "GGUF model download failed");
                mgr.update_state(&entry.model_id, |p| {
                    if p.state != DownloadState::Cancelled {
                        p.state = DownloadState::Failed;
                        p.error = Some(err.to_string());
                        p.speed_bps = 0;
                        p.updated_at = Utc::now();
                    }
                });
            }
            if let Ok(mut guard) = mgr.cancellations.lock() {
                guard.remove(&entry.model_id);
            }
        });

        Ok(initial)
    }

    /// Resolves metadata (auto-fetching SHA-256 from Hugging Face LFS when omitted) into a `ModelCatalogEntry`.
    pub async fn resolve_custom_download_entry(
        &self,
        req: CustomModelDownloadRequest,
    ) -> Result<ModelCatalogEntry> {
        validate_model_file_extension(&req.url)?;
        let meta = resolve_remote_gguf_metadata(&req.url, req.expected_sha256.as_deref()).await?;
        let (inferred_id, inferred_name, inferred_quant, inferred_params) =
            infer_model_details_from_url(&meta.normalized_url);

        let mut entry = ModelCatalogEntry {
            model_id: inferred_id,
            display_name: req
                .display_name
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or(inferred_name),
            quantization: req
                .quantization
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or(inferred_quant),
            param_billions: req.param_billions.unwrap_or(inferred_params),
            size_bytes: meta.size_bytes.unwrap_or(0),
            sha256: meta.sha256,
            recommended_context: req.recommended_context.unwrap_or(16_384),
            download_url: meta.normalized_url,
            resident_size_bytes: None,
            primary_filename: None,
            extra_shards: Vec::new(),
            mmproj: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: None,
        };

        if let Some(raw_mmproj) = req
            .mmproj_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let mm_meta = resolve_remote_gguf_metadata(raw_mmproj, None).await?;
            entry.mmproj = Some(symphony_core::domain::ModelShardSpec {
                filename: format!("{}-mmproj.gguf", entry.model_id),
                size_bytes: mm_meta.size_bytes.unwrap_or(0),
                sha256: mm_meta.sha256,
                download_url: mm_meta.normalized_url,
            });
            entry.supports_vision = true;
        }

        Ok(entry)
    }

    /// Resolves metadata (auto-fetching SHA-256 from Hugging Face LFS when omitted) and spawns download.
    pub async fn start_custom_download(
        &self,
        req: CustomModelDownloadRequest,
    ) -> Result<DownloadProgress> {
        let entry = self.resolve_custom_download_entry(req).await?;
        self.spawn_catalog_download(entry)
    }

    /// Performs a synchronous/awaitable download (ideal for deterministic integration tests and CLI).
    pub async fn download_blocking(&self, entry: ModelCatalogEntry) -> Result<InstalledModel> {
        let token = CancellationToken::new();
        let lan_first_peer = self.peers_having_sha256(&entry.sha256).into_iter().next();
        self.put_progress(DownloadProgress {
            model_id: entry.model_id.clone(),
            display_name: entry.display_name.clone(),
            state: DownloadState::Downloading,
            bytes_downloaded: 0,
            total_bytes: (entry.size_bytes > 0).then_some(entry.size_bytes),
            speed_bps: 0,
            expected_sha256: Some(entry.sha256.clone()),
            source_peer: lan_first_peer,
            error: None,
            updated_at: Utc::now(),
        });
        self.run_download_pipeline(entry, token).await
    }

    /// Imports an existing local model file on disk by validating its extension for this platform,
    /// computing its SHA-256, and registering it in SQLite.
    pub async fn import_local_gguf(
        &self,
        source_path: PathBuf,
        display_name: Option<String>,
    ) -> Result<InstalledModel> {
        if !source_path.is_file() {
            return Err(SymphonyError::NotFound(format!(
                "Model file not found: {}",
                source_path.display()
            )));
        }
        let path_str = source_path.to_string_lossy().to_string();
        validate_model_file_extension(&path_str)?;
        let (model_id, inferred_name, quantization, param_billions) =
            infer_model_details_from_url(&path_str);
        let size_bytes = tokio::fs::metadata(&source_path).await?.len();

        let src_for_hash = source_path.clone();
        let sha256 =
            tokio::task::spawn_blocking(move || compute_file_sha256_streaming(src_for_hash))
                .await
                .map_err(|e| SymphonyError::Inference(format!("hash worker join error: {e}")))??;

        let installed = InstalledModel {
            model_id,
            display_name: display_name
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(inferred_name),
            file_path: source_path.canonicalize()?.display().to_string(),
            size_bytes,
            sha256,
            quantization,
            param_billions,
            recommended_context: 16_384,
            source_url: None,
            bench_tok_per_sec: None,
            mmproj_path: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: None,
            installed_at: Utc::now(),
        };
        self.store.upsert_installed_model(&installed)?;
        Ok(installed)
    }

    async fn run_download_pipeline(
        &self,
        entry: ModelCatalogEntry,
        cancel_token: CancellationToken,
    ) -> Result<InstalledModel> {
        tokio::fs::create_dir_all(&self.paths.models_dir).await?;

        let default_ext = {
            let clean_url = entry
                .download_url
                .split('?')
                .next()
                .unwrap_or(&entry.download_url)
                .to_ascii_lowercase();
            if clean_url.ends_with(".litertlm") {
                "litertlm"
            } else if clean_url.ends_with(".task") {
                "task"
            } else {
                "gguf"
            }
        };
        let primary_filename = entry
            .primary_filename
            .clone()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| format!("{}.{}", entry.model_id, default_ext));

        let mmproj_index = if entry.mmproj.is_some() {
            Some(1 + entry.extra_shards.len())
        } else {
            None
        };
        let mut shard_plan: Vec<(String, String, String, Option<u64>)> =
            Vec::with_capacity(1 + entry.extra_shards.len() + usize::from(entry.mmproj.is_some()));
        let primary_expected_bytes = if entry.extra_shards.is_empty() {
            (entry.size_bytes > 0).then_some(entry.size_bytes)
        } else {
            let extra_sum: u64 = entry.extra_shards.iter().map(|s| s.size_bytes).sum();
            entry.size_bytes.checked_sub(extra_sum).filter(|&b| b > 0)
        };
        shard_plan.push((
            primary_filename.clone(),
            entry.download_url.clone(),
            entry.sha256.clone(),
            primary_expected_bytes,
        ));
        for shard in &entry.extra_shards {
            shard_plan.push((
                shard.filename.clone(),
                shard.download_url.clone(),
                shard.sha256.clone(),
                (shard.size_bytes > 0).then_some(shard.size_bytes),
            ));
        }
        if let Some(ref mmproj) = entry.mmproj {
            shard_plan.push((
                mmproj.filename.clone(),
                mmproj.download_url.clone(),
                mmproj.sha256.clone(),
                (mmproj.size_bytes > 0).then_some(mmproj.size_bytes),
            ));
        }

        let mmproj_bytes = entry.mmproj.as_ref().map(|m| m.size_bytes).unwrap_or(0);
        let overall_total_bytes =
            (entry.size_bytes + mmproj_bytes > 0).then_some(entry.size_bytes + mmproj_bytes);
        let mut completed_bytes: u64 = 0;
        let mut primary_final_path: Option<PathBuf> = None;
        let mut mmproj_final_path: Option<PathBuf> = None;
        let mut used_source_url = entry.download_url.clone();
        let mut transferred_from_lan = false;

        for (idx, (filename, download_url, expected_sha, shard_expected_bytes)) in
            shard_plan.into_iter().enumerate()
        {
            let final_path = self.paths.models_dir.join(&filename);
            let part_path = self.paths.models_dir.join(format!("{filename}.part"));

            // If this shard already exists and passes SHA-256 verification (e.g. retrying a
            // partially completed multi-shard download), reuse it without re-downloading.
            let already_verified = if final_path.is_file() {
                let existing_size_matches = match (
                    shard_expected_bytes,
                    tokio::fs::metadata(&final_path).await.ok().map(|m| m.len()),
                ) {
                    (Some(expected_sz), Some(actual_sz)) => actual_sz == expected_sz,
                    _ => true,
                };

                if existing_size_matches {
                    self.update_state(&entry.model_id, |p| {
                        p.state = DownloadState::VerifyingSha256;
                        p.bytes_downloaded = completed_bytes;
                        p.total_bytes = overall_total_bytes.or(shard_expected_bytes);
                        p.speed_bps = 0;
                        p.updated_at = Utc::now();
                    });

                    let verify_existing = final_path.clone();
                    let sha_existing = expected_sha.clone();
                    let cancel_existing = cancel_token.clone();
                    let mgr_for_progress = self.clone();
                    let model_id_for_progress = entry.model_id.clone();
                    let total_for_progress = overall_total_bytes.or(shard_expected_bytes);

                    let verify_res = tokio::task::spawn_blocking(move || {
                        verify_file_sha256_with_progress(
                            &verify_existing,
                            &sha_existing,
                            &cancel_existing,
                            |hashed, speed_bps| {
                                mgr_for_progress.update_state(&model_id_for_progress, |p| {
                                    p.state = DownloadState::VerifyingSha256;
                                    p.bytes_downloaded = completed_bytes + hashed;
                                    p.total_bytes = total_for_progress;
                                    p.speed_bps = speed_bps;
                                    p.updated_at = Utc::now();
                                });
                            },
                        )
                    })
                    .await
                    .map_err(|e| {
                        SymphonyError::Inference(format!("SHA-256 worker panicked: {e}"))
                    })?;

                    match verify_res {
                        Ok(()) => true,
                        Err(err) => {
                            if cancel_token.is_cancelled() {
                                return Err(err);
                            }
                            warn!(
                                model_id = %entry.model_id,
                                shard = %filename,
                                error = %err,
                                "existing shard failed SHA-256 check; will re-download"
                            );
                            false
                        }
                    }
                } else {
                    false
                }
            } else {
                false
            };

            if !already_verified {
                // Phase 2 LAN Peer Model Cache (`PLAN.md` §7):
                // Check if any paired LAN peer already holds the exact SHA-256 blob and pull over local mTLS first.
                let mut shard_from_lan = false;
                for candidate in self.lan_candidates(&expected_sha) {
                    if cancel_token.is_cancelled() {
                        return Err(SymphonyError::Validation(
                            "download cancelled by user".into(),
                        ));
                    }
                    info!(
                        model_id = %entry.model_id,
                        shard = %filename,
                        peer = %candidate.peer_display_name,
                        peer_id = %candidate.peer_node_id,
                        "attempting LAN Peer Model Cache pull over mTLS 1.3"
                    );
                    match self
                        .stream_source_into_part(
                            &candidate.mtls_client,
                            &candidate.blob_url,
                            Some(candidate.peer_display_name.clone()),
                            &entry.model_id,
                            completed_bytes,
                            overall_total_bytes.or(shard_expected_bytes),
                            &part_path,
                            &cancel_token,
                        )
                        .await
                    {
                        Ok(()) => {
                            shard_from_lan = true;
                            if idx == 0 {
                                transferred_from_lan = true;
                                used_source_url = format!(
                                    "symphony-lan://{}/{}",
                                    candidate.peer_node_id, expected_sha
                                );
                            }
                            break;
                        }
                        Err(err) => {
                            if cancel_token.is_cancelled() {
                                return Err(err);
                            }
                            warn!(
                                model_id = %entry.model_id,
                                shard = %filename,
                                peer = %candidate.peer_display_name,
                                error = %err,
                                "LAN peer blob pull interrupted; falling back to next peer or upstream URL"
                            );
                        }
                    }
                }

                if !shard_from_lan {
                    if download_url.trim().is_empty() {
                        return Err(SymphonyError::NotFound(
                            "Model is shared via LAN only and no hosting peer is currently online."
                                .into(),
                        ));
                    }
                    self.stream_source_into_part(
                        &self.http_client,
                        &download_url,
                        None,
                        &entry.model_id,
                        completed_bytes,
                        overall_total_bytes.or(shard_expected_bytes),
                        &part_path,
                        &cancel_token,
                    )
                    .await?;
                }

                // Mandatory SHA-256 verification before promoting `.part` into `models_dir`.
                let verify_path = part_path.clone();
                let sha_to_check = expected_sha.clone();
                let cancel_verify = cancel_token.clone();
                let mgr_for_verify = self.clone();
                let model_id_for_verify = entry.model_id.clone();
                let verify_res = tokio::task::spawn_blocking(move || {
                    verify_file_sha256_with_progress(
                        &verify_path,
                        &sha_to_check,
                        &cancel_verify,
                        |_hashed, speed_bps| {
                            mgr_for_verify.update_state(&model_id_for_verify, |p| {
                                p.state = DownloadState::VerifyingSha256;
                                p.speed_bps = speed_bps;
                                p.updated_at = Utc::now();
                            });
                        },
                    )
                })
                .await
                .map_err(|e| SymphonyError::Inference(format!("SHA-256 worker panicked: {e}")))?;

                if let Err(err) = verify_res {
                    if !cancel_token.is_cancelled() {
                        // Quarantine/remove corrupt `.part` file so a retry starts cleanly.
                        let _ = tokio::fs::remove_file(&part_path).await;
                    }
                    return Err(err);
                }

                tokio::fs::rename(&part_path, &final_path).await?;
            }

            let shard_size = tokio::fs::metadata(&final_path).await?.len();
            completed_bytes += shard_size;
            if idx == 0 {
                primary_final_path = Some(final_path);
            } else if mmproj_index == Some(idx) {
                mmproj_final_path = Some(final_path);
            }
        }

        let final_path = primary_final_path.ok_or_else(|| {
            SymphonyError::Inference(format!("no primary shard resolved for {}", entry.model_id))
        })?;
        let final_size = completed_bytes;
        let has_mmproj = mmproj_final_path.is_some();

        let installed = InstalledModel {
            model_id: entry.model_id.clone(),
            display_name: entry.display_name.clone(),
            file_path: final_path.display().to_string(),
            size_bytes: final_size,
            sha256: entry.sha256.to_ascii_lowercase(),
            quantization: entry.quantization.clone(),
            param_billions: entry.param_billions,
            recommended_context: entry.recommended_context,
            source_url: Some(used_source_url),
            bench_tok_per_sec: None,
            mmproj_path: mmproj_final_path.map(|p| p.display().to_string()),
            supports_vision: has_mmproj && entry.supports_vision,
            supports_audio: has_mmproj && entry.supports_audio,
            thinking_levels: entry.thinking_levels.clone(),
            installed_at: Utc::now(),
        };

        self.store.upsert_installed_model(&installed)?;
        info!(
            model_id = %installed.model_id,
            size_bytes = installed.size_bytes,
            shards = 1 + entry.extra_shards.len(),
            sha256 = %installed.sha256,
            from_lan = transferred_from_lan,
            "verified and installed GGUF model"
        );

        self.update_state(&entry.model_id, |p| {
            p.state = DownloadState::Completed;
            p.bytes_downloaded = final_size;
            p.total_bytes = Some(final_size);
            p.speed_bps = 0;
            p.error = None;
            p.updated_at = Utc::now();
        });

        Ok(installed)
    }

    #[allow(clippy::too_many_arguments)]
    async fn stream_source_into_part(
        &self,
        client: &reqwest::Client,
        source_url: &str,
        source_peer: Option<String>,
        model_id: &str,
        bytes_offset: u64,
        overall_total_bytes: Option<u64>,
        part_path: &Path,
        cancel_token: &CancellationToken,
    ) -> Result<()> {
        let mut resume_offset = match tokio::fs::metadata(part_path).await {
            Ok(meta) => meta.len(),
            Err(_) => 0,
        };

        let mut req = client.get(source_url);
        if resume_offset > 0 {
            req = req.header(RANGE, format!("bytes={resume_offset}-"));
        }

        let resp = req
            .send()
            .await
            .map_err(|e| SymphonyError::Network(e.to_string()))?;

        let status = resp.status();
        let already_complete = status == StatusCode::RANGE_NOT_SATISFIABLE && resume_offset > 0;

        if !already_complete && !status.is_success() {
            return Err(SymphonyError::Network(format!(
                "download HTTP {} from {}",
                status.as_u16(),
                source_url
            )));
        }

        if !already_complete {
            let is_partial = status == StatusCode::PARTIAL_CONTENT;
            if !is_partial {
                resume_offset = 0;
            }

            let content_len = resp
                .headers()
                .get(CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok());

            let total_bytes = overall_total_bytes.or_else(|| {
                content_len
                    .map(|cl| bytes_offset + if is_partial { resume_offset + cl } else { cl })
            });

            let mut file = if is_partial && resume_offset > 0 {
                tokio::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(part_path)
                    .await?
            } else {
                tokio::fs::File::create(part_path).await?
            };

            let mut downloaded = resume_offset;
            let started = Instant::now();
            let mut last_emit = Instant::now();

            self.update_state(model_id, |p| {
                p.state = DownloadState::Downloading;
                p.bytes_downloaded = bytes_offset + downloaded;
                p.total_bytes = total_bytes;
                p.source_peer = source_peer.clone();
                p.updated_at = Utc::now();
            });

            let mut stream = resp.bytes_stream();
            loop {
                tokio::select! {
                    _ = cancel_token.cancelled() => {
                        let _ = file.flush().await;
                        self.update_state(model_id, |p| {
                            p.state = DownloadState::Cancelled;
                            p.speed_bps = 0;
                            p.updated_at = Utc::now();
                        });
                        return Err(SymphonyError::Validation("download cancelled by user".into()));
                    }
                    maybe_chunk = stream.next() => {
                        match maybe_chunk {
                            Some(Ok(chunk)) => {
                                file.write_all(&chunk).await?;
                                downloaded += chunk.len() as u64;
                                if last_emit.elapsed().as_millis() >= 120 {
                                    let elapsed_secs = started.elapsed().as_secs_f64().max(0.05);
                                    let session_bytes = downloaded.saturating_sub(resume_offset);
                                    let speed_bps = (session_bytes as f64 / elapsed_secs) as u64;
                                    self.update_state(model_id, |p| {
                                        p.bytes_downloaded = bytes_offset + downloaded;
                                        p.total_bytes = total_bytes;
                                        p.speed_bps = speed_bps;
                                        p.updated_at = Utc::now();
                                    });
                                    last_emit = Instant::now();
                                }
                            }
                            Some(Err(err)) => {
                                let _ = file.flush().await;
                                return Err(SymphonyError::Network(format!("stream read error: {err}")));
                            }
                            None => break,
                        }
                    }
                }
            }
            file.flush().await?;
            file.sync_all().await?;

            self.update_state(model_id, |p| {
                p.bytes_downloaded = bytes_offset + downloaded;
                p.state = DownloadState::VerifyingSha256;
                p.speed_bps = 0;
                p.source_peer = source_peer;
                p.updated_at = Utc::now();
            });
        } else {
            self.update_state(model_id, |p| {
                p.bytes_downloaded = bytes_offset + resume_offset;
                p.state = DownloadState::VerifyingSha256;
                p.speed_bps = 0;
                p.source_peer = source_peer;
                p.updated_at = Utc::now();
            });
        }

        Ok(())
    }

    fn is_actively_downloading(&self, model_id: &str) -> bool {
        self.progress
            .lock()
            .ok()
            .and_then(|m| m.get(model_id).map(|p| p.state))
            .is_some_and(|st| {
                matches!(
                    st,
                    DownloadState::ResolvingMetadata
                        | DownloadState::Downloading
                        | DownloadState::VerifyingSha256
                )
            })
    }

    fn put_progress(&self, p: DownloadProgress) {
        if let Ok(mut guard) = self.progress.lock() {
            guard.insert(p.model_id.clone(), p);
        }
    }

    fn update_state(&self, model_id: &str, f: impl FnOnce(&mut DownloadProgress)) {
        let terminal_event = if let Ok(mut guard) = self.progress.lock() {
            if let Some(entry) = guard.get_mut(model_id) {
                let prev = entry.state;
                f(entry);
                if prev != entry.state {
                    match entry.state {
                        DownloadState::Completed => Some(DownloadEvent::Completed {
                            model_id: entry.model_id.clone(),
                            display_name: entry.display_name.clone(),
                            total_bytes: entry.total_bytes.or(Some(entry.bytes_downloaded)),
                            source_peer: entry.source_peer.clone(),
                        }),
                        DownloadState::Failed => Some(DownloadEvent::Failed {
                            model_id: entry.model_id.clone(),
                            display_name: entry.display_name.clone(),
                            error: entry
                                .error
                                .clone()
                                .unwrap_or_else(|| "Model download failed".into()),
                        }),
                        _ => None,
                    }
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        if let Some(evt) = terminal_event {
            let _ = self.events_tx.send(evt);
        }
    }
}
