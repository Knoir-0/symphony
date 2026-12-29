//! `symphony-inference` — Hardware profiler, curated GGUF catalog, resumable SHA-256 downloader
//! (with Hugging Face LFS hash auto-resolution), and `llama-server` process supervisor (Phase 1).

pub mod attachments;
pub mod catalog;
pub mod downloader;
pub mod jni_backend;
pub mod profiler;
mod provider_quirks;
pub mod providers;
pub mod runtime;
pub mod supervisor;
pub mod tool_parser;

use std::env;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use symphony_core::config::SymphonyPaths;
use symphony_core::domain::{InferenceBackend, LlamaServerSource};

pub use attachments::{
    build_message_content_with_attachments, persist_chat_attachments,
    required_modalities_for_attachments, required_modalities_for_inputs,
    MAX_TEXT_ATTACHMENT_PROMPT_CHARS, MAX_TOTAL_TEXT_ATTACHMENT_PROMPT_CHARS,
};
pub use catalog::{
    curated_gguf_catalog, find_catalog_entry, CatalogModelView, CustomCatalogModelView,
};
pub use downloader::{
    compute_file_sha256_streaming, infer_model_details_from_url, is_valid_sha256_hex,
    normalize_gguf_url, resolve_remote_gguf_metadata, validate_model_file_extension,
    validate_model_file_extension_for_target, verify_file_sha256, CustomModelDownloadRequest,
    DownloadEvent, DownloadProgress, DownloadState, GgufDownloadManager, LanBlobCandidate,
    LanBlobSource,
};
pub use jni_backend::{
    format_chatml_prompt, register_embedded_driver, EmbeddedLlamaDriver,
    FallbackEmbeddedLlamaDriver, InProcessLlamaEngine, IN_PROCESS_JNI_SENTINEL_PATH,
};
pub use profiler::{
    parse_linux_cpu_brand_text, parse_llama_list_devices_text, profile_local_hardware,
    size_android_usable_mem_mb, size_linux_arm64_usable_mem_mb, size_macos_usable_mem_mb,
    size_nvidia_usable_vram_mb, tier_for_usable_mem, HardwareProfile,
};
pub use runtime::{
    android_max_context_for_ram, build_chat_title_messages, effective_cache_ram_mib_for_context,
    effective_context_for_hardware, effective_context_for_hardware_with_quant,
    effective_launch_tuning, effective_launch_tuning_with_options, estimate_kv_cache_mib,
    fallback_chat_title_from_prompt, is_default_chat_title, is_lean_kv_architecture,
    sanitize_chat_title, ChatTurnResponse, GoalTurnGuard, LocalInferenceRuntime,
    ModelsInventorySnapshot, PreemptibleCompletionOutcome, PreemptibleToolCompletionOutcome,
    CHAT_TITLE_SYSTEM_PROMPT, DEFAULT_CHAT_TITLE, DEFAULT_SYSTEM_PROMPT,
};
pub use supervisor::{
    ChatCompletionOptions, ChatCompletionOutput, ChatMessageInput, LlamaLaunchTuning,
    LlamaServerSupervisor, SupervisorState, SupervisorStatus, ToolChatCompletionOutput,
};
pub use tool_parser::{
    contains_tool_call_markup, parse_xml_tool_calls, strip_xml_tool_calls, AgentChatMessage,
    ContentPart, ImageUrlPart, InputAudioPart, MessageContent, ToolCallRequest,
    XmlToolCallStreamFilter, MALFORMED_TOOL_ARGS_ERROR_KEY,
};

/// Resolved `llama-server` executable location and provenance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedLlamaBinary {
    pub path: PathBuf,
    pub is_managed: bool,
    pub recommended_backend: InferenceBackend,
}

/// Selects the optimal `llama.cpp` GPU/CPU backend for the host platform using hardware profiling.
pub fn detect_default_backend() -> InferenceBackend {
    profile_local_hardware().recommended_backend
}

/// Resolves the `llama-server` executable according to the node's `LlamaServerSource` policy,
/// supporting both system `PATH` installations (e.g. Homebrew `llama.cpp`) and
/// Symphony-managed binaries stored under `SymphonyPaths::bin_dir`.
pub fn resolve_llama_server_binary(
    source: &LlamaServerSource,
    paths: &SymphonyPaths,
) -> Option<ResolvedLlamaBinary> {
    let recommended_backend = detect_default_backend();
    let binary_name = if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    };

    if let Ok(env_bin) = env::var("SYMPHONY_LLAMA_BIN") {
        let trimmed = env_bin.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return Some(ResolvedLlamaBinary {
                    path: p,
                    is_managed: false,
                    recommended_backend,
                });
            }
        }
    }

    match source {
        LlamaServerSource::Bundled => {
            if let Some(bundled) = find_bundled_llama_binary(binary_name) {
                return Some(ResolvedLlamaBinary {
                    path: bundled,
                    is_managed: true,
                    recommended_backend,
                });
            }
            let managed = paths.bin_dir.join(binary_name);
            if managed.is_file() {
                return Some(ResolvedLlamaBinary {
                    path: managed,
                    is_managed: true,
                    recommended_backend,
                });
            }
            if let Some(sys_bin) = find_in_system_path(binary_name) {
                return Some(ResolvedLlamaBinary {
                    path: sys_bin,
                    is_managed: false,
                    recommended_backend,
                });
            }
            None
        }
        LlamaServerSource::SystemPreferred { explicit_path } => {
            if let Some(explicit) = explicit_path {
                if explicit.is_file() {
                    return Some(ResolvedLlamaBinary {
                        path: explicit.clone(),
                        is_managed: false,
                        recommended_backend,
                    });
                }
            }
            if let Some(sys_bin) = find_in_system_path(binary_name) {
                return Some(ResolvedLlamaBinary {
                    path: sys_bin,
                    is_managed: false,
                    recommended_backend,
                });
            }
            if let Some(bundled) = find_bundled_llama_binary(binary_name) {
                return Some(ResolvedLlamaBinary {
                    path: bundled,
                    is_managed: true,
                    recommended_backend,
                });
            }
            let managed = paths.bin_dir.join(binary_name);
            if managed.is_file() {
                return Some(ResolvedLlamaBinary {
                    path: managed,
                    is_managed: true,
                    recommended_backend,
                });
            }
            None
        }
        LlamaServerSource::SymphonyManaged { version_tag } => {
            let versioned = paths.bin_dir.join(version_tag).join(binary_name);
            if versioned.is_file() {
                Some(ResolvedLlamaBinary {
                    path: versioned,
                    is_managed: true,
                    recommended_backend,
                })
            } else {
                None
            }
        }
    }
}

/// Locates a Symphony-bundled `llama-server` binary packaged alongside the app executable
/// (e.g. `Symphony.app/Contents/MacOS/llama-server` on macOS or `/app/bin/llama-server` in Flatpak).
fn find_bundled_llama_binary(binary_name: &str) -> Option<PathBuf> {
    if let Ok(exe) = env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            let sibling = exe_dir.join(binary_name);
            if sibling.is_file() {
                return Some(sibling);
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        let flatpak_bin = Path::new("/app/bin").join(binary_name);
        if flatpak_bin.is_file() {
            return Some(flatpak_bin);
        }
    }
    #[cfg(target_os = "macos")]
    {
        let app_bin = Path::new("/Applications/Symphony.app/Contents/MacOS").join(binary_name);
        if app_bin.is_file() {
            return Some(app_bin);
        }
        if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
            let user_app_bin = home
                .join("Applications/Symphony.app/Contents/MacOS")
                .join(binary_name);
            if user_app_bin.is_file() {
                return Some(user_app_bin);
            }
        }
    }
    None
}

fn find_in_system_path(binary_name: &str) -> Option<PathBuf> {
    if let Some(path_os) = env::var_os("PATH") {
        for dir in env::split_paths(&path_os) {
            let candidate = dir.join(binary_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        let local_bin = home.join(".local/bin").join(binary_name);
        if local_bin.is_file() {
            return Some(local_bin);
        }
    }
    for fallback_dir in [
        "/app/bin",
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/usr/bin",
    ] {
        let candidate = Path::new(fallback_dir).join(binary_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::body::Body;
    use axum::extract::State;
    use axum::http::{HeaderMap, HeaderValue, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::get;
    use axum::Router;
    use symphony_core::domain::{InstalledModel, ModelCatalogEntry};
    use symphony_core::SymphonyStore;

    use super::*;

    #[test]
    fn resolves_managed_binary_and_verifies_streaming_sha256() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = SymphonyPaths::from_root(tmp.path());
        paths.ensure_dirs().unwrap();

        let version_dir = paths.bin_dir.join("b4500");
        std::fs::create_dir_all(&version_dir).unwrap();
        let fake_bin = version_dir.join("llama-server");
        std::fs::write(&fake_bin, b"symphony-test-binary").unwrap();

        let src = LlamaServerSource::SymphonyManaged {
            version_tag: "b4500".into(),
        };
        let resolved = resolve_llama_server_binary(&src, &paths).expect("managed binary found");
        assert!(resolved.is_managed);
        assert_eq!(resolved.path, fake_bin);

        let digest = symphony_core::crypto::sha256_hex(b"symphony-test-binary");
        verify_file_sha256(&fake_bin, &digest).expect("sha256 matches");
        assert!(verify_file_sha256(&fake_bin, &"00".repeat(32)).is_err());
    }

    #[test]
    fn bundled_source_is_default_and_serializes_internally_tagged() {
        assert_eq!(LlamaServerSource::default(), LlamaServerSource::Bundled);
        let json = serde_json::to_string(&LlamaServerSource::Bundled).unwrap();
        assert_eq!(json, r#"{"mode":"bundled"}"#);
        let roundtrip: LlamaServerSource = serde_json::from_str(&json).unwrap();
        assert_eq!(roundtrip, LlamaServerSource::Bundled);

        let sys_json = serde_json::to_string(&LlamaServerSource::SystemPreferred {
            explicit_path: Some(PathBuf::from("/opt/homebrew/bin/llama-server")),
        })
        .unwrap();
        assert_eq!(
            sys_json,
            r#"{"mode":"system_preferred","explicit_path":"/opt/homebrew/bin/llama-server"}"#
        );
    }

    #[test]
    fn hardware_profiler_and_curated_catalog_are_populated() {
        let profile = profile_local_hardware();
        assert!(profile.total_ram_mb >= 4096);
        assert!(profile.usable_mem_mb >= 1536);
        assert!(profile.cpu_cores >= 1);

        let catalog = curated_gguf_catalog();
        assert!(catalog.len() >= 15);
        for item in &catalog {
            assert!(is_valid_sha256_hex(&item.sha256));
            assert!(item.size_bytes > 500_000_000);
            for shard in &item.extra_shards {
                assert!(is_valid_sha256_hex(&shard.sha256));
                assert!(shard.size_bytes > 0);
            }
            if let Some(ref mmproj) = item.mmproj {
                assert!(is_valid_sha256_hex(&mmproj.sha256));
                assert!(mmproj.size_bytes > 0);
            }
        }

        assert_eq!(
            normalize_gguf_url("https://huggingface.co/Qwen/Test/blob/main/qwen-7b-q4_k_m.gguf"),
            "https://huggingface.co/Qwen/Test/resolve/main/qwen-7b-q4_k_m.gguf"
        );
    }

    #[test]
    fn macos_profiler_honors_iogpu_wired_limit_with_safe_clamping() {
        let ram_48gb_mb = 48 * 1024;
        // Unset or 0 falls back to macOS default ~75% Metal ceiling.
        assert_eq!(size_macos_usable_mem_mb(ram_48gb_mb, None), 36 * 1024);
        assert_eq!(size_macos_usable_mem_mb(ram_48gb_mb, Some(0)), 36 * 1024);
        // Explicit 40 GiB wired limit is honored directly.
        assert_eq!(
            size_macos_usable_mem_mb(ram_48gb_mb, Some(40 * 1024)),
            40 * 1024
        );
        // Excessive or tiny values are clamped safely.
        assert_eq!(
            size_macos_usable_mem_mb(ram_48gb_mb, Some(48 * 1024)),
            46 * 1024
        );
        assert_eq!(size_macos_usable_mem_mb(ram_48gb_mb, Some(512)), 2048);
    }

    #[test]
    fn model_file_extension_validation_enforces_platform_rules() {
        // Desktop: accepts .gguf (including query strings & uppercase), rejects .litertlm / .task / others
        assert!(validate_model_file_extension_for_target(
            "https://huggingface.co/org/repo/resolve/main/model.gguf?download=true",
            false
        )
        .is_ok());
        assert!(
            validate_model_file_extension_for_target("/Users/me/Models/MODEL.GGUF", false).is_ok()
        );
        assert!(validate_model_file_extension_for_target(
            "https://huggingface.co/litert-community/Qwen3/resolve/main/qwen.litertlm",
            false
        )
        .is_err());
        assert!(validate_model_file_extension_for_target("/tmp/gemma.task", false).is_err());
        assert!(validate_model_file_extension_for_target("/tmp/model.safetensors", false).is_err());

        // Android: accepts .litertlm and .task, rejects .gguf and others
        assert!(validate_model_file_extension_for_target(
            "https://huggingface.co/litert-community/Qwen3/resolve/main/qwen.litertlm?download=1",
            true
        )
        .is_ok());
        assert!(validate_model_file_extension_for_target(
            "/data/user/0/app/files/models/m.TASK",
            true
        )
        .is_ok());
        assert!(validate_model_file_extension_for_target(
            "https://huggingface.co/org/repo/resolve/main/model.gguf",
            true
        )
        .is_err());
        assert!(validate_model_file_extension_for_target("/sdcard/model.gguf", true).is_err());
        assert!(validate_model_file_extension_for_target("/sdcard/model.bin", true).is_err());
    }

    #[test]
    fn linux_arm64_8gb_profiler_parses_arm_cpu_and_sizes_catalog_accurately() {
        use symphony_core::domain::{CpuArch, HardwareFitBadge, ModelTier};

        let arm64_cpuinfo = "\
processor\t: 0
BogoMIPS\t: 108.00
Features\t: fp asimd evtstrm aes pmull sha1 sha2 crc32 atomics fphp asimdhp cpuid asimdrdm lrcpc dcpop asimddp
CPU implementer\t: 0x41
CPU architecture: 8
CPU variant\t: 0x4
CPU part\t: 0xd0b
CPU revision\t: 1
";

        let brand = parse_linux_cpu_brand_text(arm64_cpuinfo, CpuArch::Arm64)
            .expect("ARM Cortex-A76 brand");
        assert_eq!(brand, "ARM Cortex-A76");

        // 8GB Linux arm64 node (`MemTotal` ~ 8060 MB, `MemAvailable` ~ 7100 MB)
        let usable_8gb = size_linux_arm64_usable_mem_mb(8_060, 7_100);
        assert_eq!(usable_8gb, 6_012);
        assert_eq!(tier_for_usable_mem(usable_8gb), ModelTier::Small);

        let catalog = curated_gguf_catalog();
        let fit_for = |id: &str| {
            catalog
                .iter()
                .find(|m| m.model_id == id)
                .unwrap()
                .evaluate_fit(usable_8gb)
        };
        assert_eq!(
            fit_for("gemma-4-e2b-it-qat-ud-q4_k_xl"),
            HardwareFitBadge::Fast
        );
        assert_eq!(fit_for("qwen3.5-4b-ud-q4_k_xl"), HardwareFitBadge::Fast);
        assert_eq!(
            fit_for("nvidia-nemotron-3.5-bolt-e4b-ud-q4_k_xl"),
            HardwareFitBadge::Balanced
        );
        assert_eq!(fit_for("ornith-1.5-9b-q4_k_m"), HardwareFitBadge::TooLarge);
        assert_eq!(
            fit_for("gemma-4-12b-it-qat-ud-q4_k_xl"),
            HardwareFitBadge::TooLarge
        );
        assert_eq!(
            fit_for("gemma-4-26b-a4b-it-qat-ud-q4_k_xl"),
            HardwareFitBadge::TooLarge
        );
        assert_eq!(
            fit_for("muse-glimmer-1.5-30b-ud-q4_k_xl"),
            HardwareFitBadge::TooLarge
        );
        assert_eq!(
            fit_for("gemma-4-31b-it-qat-ud-q4_k_xl"),
            HardwareFitBadge::TooLarge
        );
        assert_eq!(
            fit_for("inkling-2-mini-ud-q4_k_xl"),
            HardwareFitBadge::TooLarge
        );
        assert_eq!(
            fit_for("qwen3.8-27b-ud-q4_k_xl"),
            HardwareFitBadge::TooLarge
        );
        assert_eq!(
            fit_for("qwen4-35b-a3b-ud-q4_k_xl"),
            HardwareFitBadge::TooLarge
        );
        assert_eq!(fit_for("flint-v1.1-ud-q4_k_xl"), HardwareFitBadge::TooLarge);
        assert_eq!(
            fit_for("qwen4-35b-a3b-ud-q5_k_xl"),
            HardwareFitBadge::TooLarge
        );
        assert_eq!(
            fit_for("qwen3-coder-next-ud-q4_k_xl"),
            HardwareFitBadge::TooLarge
        );
        assert_eq!(
            fit_for("qwen3.8-flash-next-ud-q3_k_xl"),
            HardwareFitBadge::TooLarge
        );

        // On a 48 GB Mac (~36 GB usable RAM), Qwen4's ~24.7 GB backbone fits as Balanced
        // while the 11.5 GB engram shard streams lazily from SSD.
        let qwen4 = catalog
            .iter()
            .find(|m| m.model_id == "qwen4-35b-a3b-ud-q4_k_xl")
            .expect("Qwen4 catalog entry present");
        assert_eq!(qwen4.extra_shards.len(), 1);
        assert_eq!(qwen4.evaluate_fit(36_000), HardwareFitBadge::Balanced);
        assert_eq!(qwen4.evaluate_fit(50_000), HardwareFitBadge::Fast);

        // Verify PLE/engram SSD offload detection targets Qwen4, Qwen 3.8 Flash Next,
        // Gemma 4 E2B/E4B, and Nemotron 3.5 Bolt E4B only.
        assert!(crate::supervisor::supports_ssd_ple_offload(
            "qwen4-35b-a3b-ud-q4_k_xl",
            "/models/Qwen4-35B-A3B-UD-Q4_K_XL-00001-of-00002.gguf"
        ));
        assert!(crate::supervisor::supports_ssd_ple_offload(
            "qwen3.8-flash-next-ud-q3_k_xl",
            "/models/Qwen3.8-Flash-Next-UD-Q3_K_XL-00001-of-00004.gguf"
        ));
        assert!(crate::supervisor::supports_ssd_ple_offload(
            "gemma-4-e2b-it-qat-ud-q4_k_xl",
            "/models/gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf"
        ));
        assert!(crate::supervisor::supports_ssd_ple_offload(
            "nvidia-nemotron-3.5-bolt-e4b-ud-q4_k_xl",
            "/models/NVIDIA-Nemotron-3.5-Bolt-E4B-UD-Q4_K_XL.gguf"
        ));
        assert!(crate::supervisor::supports_ssd_ple_offload(
            "gemma-4-e4b-it-qat-ud-q4_k_xl",
            "/models/gemma-4-E4B-it-qat-UD-Q4_K_XL.gguf"
        ));
        assert!(!crate::supervisor::supports_ssd_ple_offload(
            "gemma-4-12b-it-qat-ud-q4_k_xl",
            "/models/gemma-4-12B-it-qat-UD-Q4_K_XL.gguf"
        ));
        assert!(!crate::supervisor::supports_ssd_ple_offload(
            "qwen3.5-4b-ud-q4_k_xl",
            "/models/Qwen3.5-4B-UD-Q4_K_XL.gguf"
        ));

        // On a 96 GB workstation (~72 GB usable RAM), Qwen 3 Coder Next (~49.6 GB) and
        // Qwen 3.8 Flash Next (~60.7 GB resident across 4 shards with 28.8 GB SSD Engram)
        // fit as Balanced.
        let coder_next = catalog
            .iter()
            .find(|m| m.model_id == "qwen3-coder-next-ud-q4_k_xl")
            .expect("Qwen3-Coder-Next catalog entry present");
        assert_eq!(coder_next.evaluate_fit(48_000), HardwareFitBadge::TooLarge);
        assert_eq!(coder_next.evaluate_fit(72_000), HardwareFitBadge::Balanced);

        let flash_next = catalog
            .iter()
            .find(|m| m.model_id == "qwen3.8-flash-next-ud-q3_k_xl")
            .expect("qwen3.8-flash-next catalog entry present");
        assert_eq!(flash_next.extra_shards.len(), 3);
        assert!(flash_next.supports_vision && flash_next.mmproj.is_some());
        assert_eq!(flash_next.evaluate_fit(48_000), HardwareFitBadge::TooLarge);
        assert_eq!(flash_next.evaluate_fit(72_000), HardwareFitBadge::Balanced);

        // On a 24 GB machine (~18 GB usable RAM), Gemma 4 26B-A4B (~14.2 GB) and
        // Muse Glimmer 1.5 30B (~15.7 GB) fit as Balanced.
        let gemma_26b = catalog
            .iter()
            .find(|m| m.model_id == "gemma-4-26b-a4b-it-qat-ud-q4_k_xl")
            .expect("gemma-4-26b-a4b catalog entry present");
        assert_eq!(gemma_26b.evaluate_fit(18_000), HardwareFitBadge::Balanced);
        let muse = catalog
            .iter()
            .find(|m| m.model_id == "muse-glimmer-1.5-30b-ud-q4_k_xl")
            .expect("muse-glimmer-1.5-30b catalog entry present");
        assert_eq!(muse.evaluate_fit(18_000), HardwareFitBadge::Balanced);
        assert!(muse.supports_vision && muse.mmproj.is_some());

        // On a 48 GB Mac with a 40 GiB wired Metal cap, both Qwen4 Q5 (~25.9 GiB resident)
        // and Flint 1.1 (~23.4 GiB) fit as Balanced.
        let qwen4_q5 = catalog
            .iter()
            .find(|m| m.model_id == "qwen4-35b-a3b-ud-q5_k_xl")
            .expect("qwen4-35b-a3b-ud-q5_k_xl catalog entry present");
        assert_eq!(qwen4_q5.evaluate_fit(40 * 1024), HardwareFitBadge::Balanced);
        let flint = catalog
            .iter()
            .find(|m| m.model_id == "flint-v1.1-ud-q4_k_xl")
            .expect("flint-v1.1-ud-q4_k_xl catalog entry present");
        assert_eq!(flint.evaluate_fit(40 * 1024), HardwareFitBadge::Balanced);
    }

    #[test]
    fn low_vram_4gb_nvidia_gpu_sizes_catalog_and_caps_context_safely() {
        use symphony_core::domain::{
            CpuArch, HardwareFitBadge, ModelTier, OsFamily, PlatformTarget,
        };

        let usable_4gb = size_nvidia_usable_vram_mb(4_096);
        assert_eq!(usable_4gb, 3_712);
        assert_eq!(tier_for_usable_mem(usable_4gb), ModelTier::Small);
        assert_eq!(size_nvidia_usable_vram_mb(6_144), 5_632);
        assert_eq!(size_nvidia_usable_vram_mb(8_192), 7_424);

        let catalog = curated_gguf_catalog();
        let fit_for = |id: &str| {
            catalog
                .iter()
                .find(|m| m.model_id == id)
                .unwrap()
                .evaluate_fit(usable_4gb)
        };
        assert_eq!(
            fit_for("gemma-4-e2b-it-qat-ud-q4_k_xl"),
            HardwareFitBadge::Fast
        );
        assert_eq!(fit_for("qwen3.5-4b-ud-q4_k_xl"), HardwareFitBadge::Balanced);
        assert_eq!(
            fit_for("nvidia-nemotron-3.5-bolt-e4b-ud-q4_k_xl"),
            HardwareFitBadge::TooLarge
        );
        assert_eq!(fit_for("ornith-1.5-9b-q4_k_m"), HardwareFitBadge::TooLarge);

        let hw_4gb = HardwareProfile {
            os: OsFamily::Linux,
            arch: CpuArch::X86_64,
            platform: PlatformTarget::LinuxX86_64,
            cpu_brand: "Intel Core i7-10750H".into(),
            cpu_cores: 12,
            gpu_name: "NVIDIA GeForce GTX 1650 Ti with Max-Q Design (CUDA)".into(),
            total_ram_mb: 16_384,
            usable_mem_mb: usable_4gb,
            discrete_vram_mb: Some(4_096),
            recommended_backend: InferenceBackend::Cuda,
            recommended_tier: ModelTier::Small,
        };

        let make_model = |size_bytes: u64, recommended_context: u32| InstalledModel {
            model_id: "test-model".into(),
            display_name: "Test Model".into(),
            file_path: "/tmp/test.gguf".into(),
            size_bytes,
            sha256: "00".repeat(32),
            quantization: "UD-Q3_K_XL".into(),
            param_billions: 4,
            recommended_context,
            source_url: None,
            bench_tok_per_sec: None,
            mmproj_path: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: None,
            installed_at: chrono::Utc::now(),
        };

        let compact_4b = make_model(2_436_420_768, 16_384);
        assert_eq!(
            effective_context_for_hardware(&hw_4gb, &compact_4b, None),
            Some(8_192)
        );
        assert_eq!(
            effective_context_for_hardware(&hw_4gb, &compact_4b, Some(12_288)),
            Some(12_288)
        );

        let tiny_2b = make_model(1_339_752_704, 32_768);
        assert_eq!(
            effective_context_for_hardware(&hw_4gb, &tiny_2b, None),
            Some(16_384)
        );

        let mut hw_8gb = hw_4gb.clone();
        hw_8gb.discrete_vram_mb = Some(8_192);
        hw_8gb.usable_mem_mb = size_nvidia_usable_vram_mb(8_192);
        assert_eq!(
            effective_context_for_hardware(&hw_8gb, &compact_4b, None),
            None
        );
    }

    #[test]
    fn effective_context_scales_up_on_high_ram_desktop_and_android_and_adapts_cache_ram() {
        use symphony_core::domain::{CpuArch, KvCacheQuant, ModelTier, OsFamily, PlatformTarget};

        let mac_64gb = HardwareProfile {
            os: OsFamily::Macos,
            arch: CpuArch::Arm64,
            platform: PlatformTarget::Macos,
            cpu_brand: "Apple M3 Max".into(),
            cpu_cores: 16,
            gpu_name: "Apple M3 Max Unified GPU (Metal)".into(),
            total_ram_mb: 65_536,
            usable_mem_mb: 49_152,
            discrete_vram_mb: None,
            recommended_backend: InferenceBackend::Metal,
            recommended_tier: ModelTier::Large,
        };

        let gemma_26b = InstalledModel {
            model_id: "gemma-4-26b-a4b-it-qat-ud-q4_k_xl".into(),
            display_name: "Gemma 4 26B-A4B".into(),
            file_path: "/tmp/gemma-4-26b.gguf".into(),
            size_bytes: 14_249_047_104,
            sha256: "11".repeat(32),
            quantization: "UD-Q4_K_XL".into(),
            param_billions: 26,
            recommended_context: 65_536,
            source_url: None,
            bench_tok_per_sec: None,
            mmproj_path: None,
            supports_vision: true,
            supports_audio: false,
            thinking_levels: None,
            installed_at: chrono::Utc::now(),
        };

        // 64 GB Mac running a 14 GB lean-KV model should auto-scale up to 256K.
        assert_eq!(
            effective_context_for_hardware_with_quant(
                &mac_64gb,
                &gemma_26b,
                None,
                KvCacheQuant::Balanced
            ),
            Some(262_144)
        );
        // Explicit override always wins.
        assert_eq!(
            effective_context_for_hardware_with_quant(
                &mac_64gb,
                &gemma_26b,
                Some(131_072),
                KvCacheQuant::Balanced
            ),
            Some(131_072)
        );

        // Compact KV quant reduces estimated KV footprint by ~35%.
        let kv_balanced = estimate_kv_cache_mib(&gemma_26b, 131_072, KvCacheQuant::Balanced);
        let kv_compact = estimate_kv_cache_mib(&gemma_26b, 131_072, KvCacheQuant::Compact);
        assert!(kv_compact < kv_balanced);

        // High-context `--cache-ram` shrinks when KV cache eats into host RAM headroom.
        let mac_24gb = HardwareProfile {
            total_ram_mb: 24_576,
            usable_mem_mb: 18_432,
            ..mac_64gb.clone()
        };
        let cache_64k = effective_cache_ram_mib_for_context(
            &mac_24gb,
            &gemma_26b,
            65_536,
            KvCacheQuant::Balanced,
        );
        let cache_256k = effective_cache_ram_mib_for_context(
            &mac_24gb,
            &gemma_26b,
            262_144,
            KvCacheQuant::Balanced,
        );
        assert!(cache_256k < cache_64k);

        // Android RAM ceilings scale conservatively for unquantized LiteRT-LM KV caches:
        // 8 GB -> 8K, 12 GB -> 16K, 16+ GB -> 32K.
        assert_eq!(android_max_context_for_ram(8_192, 3_276), 8_192);
        assert_eq!(android_max_context_for_ram(12_288, 5_529), 16_384);
        assert_eq!(android_max_context_for_ram(16_384, 11_264), 32_768);

        // 16 GB Android flagship with generous usable RAM and an 8K Gemma 4 E2B model auto-scales to 32K.
        let android_16gb = HardwareProfile {
            os: OsFamily::Android,
            arch: CpuArch::Arm64,
            platform: PlatformTarget::Android,
            cpu_brand: "ARM64 Mobile SoC".into(),
            cpu_cores: 8,
            gpu_name: "LiteRT-LM".into(),
            total_ram_mb: 16_384,
            usable_mem_mb: size_android_usable_mem_mb(16_384),
            discrete_vram_mb: None,
            recommended_backend: InferenceBackend::Npu,
            recommended_tier: ModelTier::Small,
        };
        let gemma_e2b_android = InstalledModel {
            model_id: "gemma-4-e2b-it-litert".into(),
            display_name: "Gemma 4 E2B".into(),
            file_path: "/tmp/gemma-4-e2b.litertlm".into(),
            size_bytes: 2_481_831_936,
            sha256: "22".repeat(32),
            quantization: "LiteRT-LM".into(),
            param_billions: 2,
            recommended_context: 8_192,
            source_url: None,
            bench_tok_per_sec: None,
            mmproj_path: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: None,
            installed_at: chrono::Utc::now(),
        };
        assert_eq!(
            effective_context_for_hardware_with_quant(
                &android_16gb,
                &gemma_e2b_android,
                None,
                KvCacheQuant::Balanced
            ),
            Some(32_768)
        );

        // 12 GB Android phone auto-scales Gemma 4 E2B up to 16K.
        let android_12gb = HardwareProfile {
            total_ram_mb: 12_288,
            usable_mem_mb: size_android_usable_mem_mb(12_288),
            ..android_16gb.clone()
        };
        assert_eq!(
            effective_context_for_hardware_with_quant(
                &android_12gb,
                &gemma_e2b_android,
                None,
                KvCacheQuant::Balanced
            ),
            Some(16_384)
        );

        // Tight-headroom 8 GB Android phone caps downward to 4K to avoid LiteRT-LM OOM/reboots.
        let android_8gb = HardwareProfile {
            total_ram_mb: 8_192,
            usable_mem_mb: 2_867,
            ..android_16gb
        };
        assert_eq!(
            effective_context_for_hardware_with_quant(
                &android_8gb,
                &gemma_e2b_android,
                None,
                KvCacheQuant::Balanced
            ),
            Some(4_096)
        );
    }

    #[tokio::test]
    async fn per_model_context_override_saves_without_loading_or_interrupting_busy_turns() {
        use symphony_core::config::{NodeConfig, SymphonyPaths};
        use symphony_core::domain::{KvCacheQuant, PlatformTarget};
        use symphony_core::SymphonyStore;

        let tmp = tempfile::tempdir().unwrap();
        let paths = SymphonyPaths::from_root(tmp.path());
        paths.ensure_dirs().unwrap();
        let store = SymphonyStore::open(&paths.db_path).unwrap();
        let cfg = NodeConfig::default_for_local_host("Test Mac", PlatformTarget::Macos);
        let runtime = LocalInferenceRuntime::new(paths.clone(), store, cfg).unwrap();

        // Editing a standby model persists its override without loading it.
        let sup = runtime
            .set_model_context_override("qwen3.5-9b-ud-q4_k_xl", Some(131_072))
            .await
            .unwrap();
        assert_eq!(sup.state, SupervisorState::Stopped);
        let inv = runtime.models_inventory().await.unwrap();
        assert_eq!(
            inv.model_context_overrides.get("qwen3.5-9b-ud-q4_k_xl"),
            Some(&131_072)
        );

        // Clearing the override removes the entry cleanly.
        runtime
            .set_model_context_override("qwen3.5-9b-ud-q4_k_xl", None)
            .await
            .unwrap();
        let inv2 = runtime.models_inventory().await.unwrap();
        assert!(!inv2
            .model_context_overrides
            .contains_key("qwen3.5-9b-ud-q4_k_xl"));

        // While a goal turn is active, `is_inference_busy()` is true and settings save cleanly.
        let (_tok, _guard) = runtime.begin_goal_turn(uuid::Uuid::new_v4());
        assert!(runtime.is_inference_busy());
        runtime
            .update_inference_settings(Some(65_536), KvCacheQuant::Compact)
            .await
            .unwrap();
        let inv3 = runtime.models_inventory().await.unwrap();
        assert_eq!(inv3.context_length_override, Some(65_536));
        assert_eq!(inv3.kv_cache_quant, KvCacheQuant::Compact);

        // Device/engine config persists cleanly and rejects Symphony-managed flags.
        let blocked_res = runtime
            .update_engine_config(
                symphony_core::domain::InferenceEngineConfig {
                    extra_args: vec!["--port".into(), "9999".into()],
                    ..Default::default()
                },
                None,
            )
            .await;
        assert!(blocked_res.is_err());

        runtime
            .update_engine_config(
                symphony_core::domain::InferenceEngineConfig {
                    gpu_offload: symphony_core::domain::GpuOffloadMode::Custom { layers: 28 },
                    cpu_threads: Some(8),
                    flash_attention: symphony_core::domain::FlashAttentionMode::Off,
                    speculative_decoding: symphony_core::domain::SpeculativeDecodingMode::Off,
                    extra_args: vec!["--cache-ram".into(), "2048".into()],
                    android_accelerator: symphony_core::domain::AndroidAcceleratorPreference::Gpu,
                },
                None,
            )
            .await
            .unwrap();
        runtime
            .set_model_inference_override(
                "gemma-4-e4b-it-q4_k_m",
                Some(symphony_core::domain::ModelInferenceOverride {
                    no_mmproj_offload: Some(true),
                    speculative_decoding: Some(symphony_core::domain::SpeculativeDecodingMode::Off),
                }),
            )
            .await
            .unwrap();
        let inv4 = runtime.models_inventory().await.unwrap();
        assert_eq!(
            inv4.inference_engine.gpu_offload,
            symphony_core::domain::GpuOffloadMode::Custom { layers: 28 }
        );
        assert_eq!(inv4.inference_engine.cpu_threads, Some(8));
        assert_eq!(
            inv4.inference_engine.flash_attention,
            symphony_core::domain::FlashAttentionMode::Off
        );
        assert_eq!(
            inv4.inference_engine.extra_args,
            vec!["--cache-ram".to_string(), "2048".to_string()]
        );
        assert_eq!(
            inv4.model_inference_overrides
                .get("gemma-4-e4b-it-q4_k_m")
                .and_then(|o| o.no_mmproj_offload),
            Some(true)
        );
        runtime
            .set_model_inference_override("gemma-4-e4b-it-q4_k_m", None)
            .await
            .unwrap();
        assert!(!runtime
            .models_inventory()
            .await
            .unwrap()
            .model_inference_overrides
            .contains_key("gemma-4-e4b-it-q4_k_m"));

        // Curated catalog views populate host-computed effective_context.
        assert!(inv3
            .catalog
            .iter()
            .all(|v| v.effective_context.is_some_and(|c| c >= 2_048)));

        // KV-aware PLE offload: Qwen 4 UD-Q4_K_XL (34.6 GiB full) on a 40 GiB Metal limit
        // keeps SSD Engram offload enabled at 128K so KV cache has safe headroom, and disables
        // it on a 64 GiB usable Metal limit where full weights + 128K KV fit comfortably.
        let mac_40g = HardwareProfile {
            os: symphony_core::domain::OsFamily::Macos,
            arch: symphony_core::domain::CpuArch::Arm64,
            platform: PlatformTarget::Macos,
            cpu_brand: "Apple M4 Pro".into(),
            cpu_cores: 14,
            gpu_name: "Apple M4 Pro Unified GPU (Metal)".into(),
            total_ram_mb: 49_152,
            usable_mem_mb: 40_960,
            discrete_vram_mb: None,
            recommended_backend: InferenceBackend::Metal,
            recommended_tier: symphony_core::domain::ModelTier::Large,
        };
        let qwen4_q4 = InstalledModel {
            model_id: "qwen4-35b-a3b-ud-q4_k_xl".into(),
            display_name: "Qwen 4 35B-A3B".into(),
            file_path: "/tmp/Qwen4-35B-A3B-UD-Q4_K_XL-00001-of-00002.gguf".into(),
            size_bytes: 24_719_106_144 + 11_520_258_240,
            sha256: "33".repeat(32),
            quantization: "UD-Q4_K_XL".into(),
            param_billions: 35,
            recommended_context: 65_536,
            source_url: None,
            bench_tok_per_sec: None,
            mmproj_path: None,
            supports_vision: true,
            supports_audio: false,
            thinking_levels: None,
            installed_at: chrono::Utc::now(),
        };
        let tuning_40g_128k = effective_launch_tuning_with_options(
            &mac_40g,
            InferenceBackend::Metal,
            &qwen4_q4,
            131_072,
            KvCacheQuant::Balanced,
        );
        assert!(tuning_40g_128k.ssd_ple_offload);

        let mac_64g_usable = HardwareProfile {
            total_ram_mb: 98_304,
            usable_mem_mb: 65_536,
            ..mac_40g
        };
        let tuning_64g_128k = effective_launch_tuning_with_options(
            &mac_64g_usable,
            InferenceBackend::Metal,
            &qwen4_q4,
            131_072,
            KvCacheQuant::Balanced,
        );
        assert!(!tuning_64g_128k.ssd_ple_offload);
    }

    #[tokio::test]
    async fn resumable_range_downloader_verifies_sha256_and_auto_resolves_lfs_etag() {
        let payload: Arc<Vec<u8>> = Arc::new(
            (0..256_000u32)
                .flat_map(|n| n.to_le_bytes())
                .collect::<Vec<u8>>(),
        );
        let expected_sha = symphony_core::crypto::sha256_hex(&payload);
        let sha_for_srv = expected_sha.clone();

        async fn serve_gguf(
            State((blob, sha)): State<(Arc<Vec<u8>>, String)>,
            headers: HeaderMap,
        ) -> impl IntoResponse {
            let total = blob.len();
            let mut resp_headers = HeaderMap::new();
            resp_headers.insert(
                "x-linked-etag",
                HeaderValue::from_str(&format!("\"{sha}\"")).unwrap(),
            );
            resp_headers.insert(
                "x-linked-size",
                HeaderValue::from_str(&total.to_string()).unwrap(),
            );

            if let Some(range_val) = headers.get("range").and_then(|h| h.to_str().ok()) {
                if let Some(start_str) = range_val
                    .strip_prefix("bytes=")
                    .and_then(|r| r.strip_suffix('-'))
                {
                    if let Ok(start) = start_str.parse::<usize>() {
                        if start < total {
                            let slice = blob[start..].to_vec();
                            resp_headers.insert(
                                "content-length",
                                HeaderValue::from_str(&slice.len().to_string()).unwrap(),
                            );
                            return (StatusCode::PARTIAL_CONTENT, resp_headers, Body::from(slice));
                        }
                    }
                }
            }

            resp_headers.insert(
                "content-length",
                HeaderValue::from_str(&total.to_string()).unwrap(),
            );
            (StatusCode::OK, resp_headers, Body::from((*blob).clone()))
        }

        let app = Router::new()
            .route("/models/test-7b-q4_k_m.gguf", get(serve_gguf))
            .with_state((payload.clone(), sha_for_srv));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let url = format!("http://{addr}/models/test-7b-q4_k_m.gguf");

        // 1. Test Hugging Face `x-linked-etag` auto-resolution when SHA-256 is omitted!
        let meta = resolve_remote_gguf_metadata(&url, None)
            .await
            .expect("auto-resolve x-linked-etag");
        assert_eq!(meta.sha256, expected_sha);
        assert_eq!(meta.size_bytes, Some(payload.len() as u64));

        // 2. Pre-populate partial `.part` file (first 400 KB) to verify HTTP Range resumption!
        let tmp = tempfile::tempdir().unwrap();
        let paths = SymphonyPaths::from_root(tmp.path());
        paths.ensure_dirs().unwrap();
        let store = SymphonyStore::open(&paths.db_path).unwrap();
        let mgr = GgufDownloadManager::new(paths.clone(), store.clone()).unwrap();

        let part_file = paths.models_dir.join("test-resume-model.gguf.part");
        tokio::fs::write(&part_file, &payload[..400_000])
            .await
            .unwrap();

        let entry = ModelCatalogEntry {
            model_id: "test-resume-model".into(),
            display_name: "Test Resume 7B".into(),
            quantization: "Q4_K_M".into(),
            param_billions: 7,
            size_bytes: payload.len() as u64,
            sha256: expected_sha.clone(),
            recommended_context: 8_192,
            download_url: url.clone(),
            resident_size_bytes: None,
            primary_filename: None,
            extra_shards: Vec::new(),
            mmproj: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: None,
        };

        let installed = mgr
            .download_blocking(entry)
            .await
            .expect("resumable download succeeds");
        assert_eq!(installed.size_bytes, payload.len() as u64);
        assert_eq!(installed.sha256, expected_sha);
        assert_eq!(store.list_installed_models().unwrap().len(), 1);

        // 3. Verify tampered SHA-256 is strictly rejected and `.part` is cleaned up!
        let bad_entry = ModelCatalogEntry {
            model_id: "tampered-model".into(),
            display_name: "Tampered".into(),
            quantization: "Q4_K_M".into(),
            param_billions: 7,
            size_bytes: payload.len() as u64,
            sha256: "ff".repeat(32),
            recommended_context: 8_192,
            download_url: url.clone(),
            resident_size_bytes: None,
            primary_filename: None,
            extra_shards: Vec::new(),
            mmproj: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: None,
        };
        assert!(mgr.download_blocking(bad_entry).await.is_err());
        assert!(!paths.models_dir.join("tampered-model.gguf").exists());
        assert!(!paths.models_dir.join("tampered-model.gguf.part").exists());

        // 4. Verify split-shard GGUF download (e.g. Qwen4 backbone + engram shard) downloads
        //    both shards with exact filenames, verifies both SHA-256s, and reports combined size.
        let split_entry = ModelCatalogEntry {
            model_id: "test-qwen4-split".into(),
            display_name: "Test Qwen4 Split".into(),
            quantization: "UD-Q4_K_XL".into(),
            param_billions: 35,
            size_bytes: (payload.len() * 2) as u64,
            sha256: expected_sha.clone(),
            recommended_context: 65_536,
            download_url: url.clone(),
            resident_size_bytes: Some(payload.len() as u64),
            primary_filename: Some("Test-Qwen4-00001-of-00002.gguf".into()),
            extra_shards: vec![symphony_core::domain::ModelShardSpec {
                filename: "Test-Qwen4-00002-of-00002.gguf".into(),
                size_bytes: payload.len() as u64,
                sha256: expected_sha.clone(),
                download_url: url,
            }],
            mmproj: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: None,
        };
        let split_installed = mgr
            .download_blocking(split_entry)
            .await
            .expect("split-shard download succeeds");
        assert_eq!(split_installed.size_bytes, (payload.len() * 2) as u64);
        assert!(split_installed
            .file_path
            .ends_with("Test-Qwen4-00001-of-00002.gguf"));
        assert!(paths
            .models_dir
            .join("Test-Qwen4-00001-of-00002.gguf")
            .is_file());
        assert!(paths
            .models_dir
            .join("Test-Qwen4-00002-of-00002.gguf")
            .is_file());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn llama_supervisor_streams_sse_tokens_and_evicts_fast() {
        use std::os::unix::fs::PermissionsExt;

        // Spin up a mock OpenAI SSE endpoint and create a tiny wrapper script acting as `llama-server`
        // that forwards `--port` or we can test SSE parsing + child supervision via python3!
        let tmp = tempfile::tempdir().unwrap();
        let fake_model_path = tmp.path().join("mock.gguf");
        std::fs::write(&fake_model_path, b"GGUF-mock").unwrap();

        let fake_server_script = tmp.path().join("mock-llama-server.sh");
        let script_body = r#"#!/usr/bin/env python3
import http.server, json, sys

port = 8080
args = sys.argv[1:]
for i, a in enumerate(args):
    if a == "--port" and i + 1 < len(args):
        port = int(args[i + 1])

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args):
        pass
    def do_GET(self):
        if self.path == "/health":
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(b'{"status":"ok"}')
        else:
            self.send_response(404)
            self.end_headers()
    def do_POST(self):
        if self.path == "/v1/chat/completions":
            length = int(self.headers.get("Content-Length", "0"))
            req_body = json.loads(self.rfile.read(length).decode("utf-8"))
            include_usage = bool((req_body.get("stream_options") or {}).get("include_usage"))
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            chunks = [
                {"choices": [{"delta": {"content": "Hello "}}]},
                {"choices": [{"delta": {"content": "from "}}]},
                {"choices": [{"delta": {"content": "Symphony!"}}], "timings": {"cache_n": 4000, "prompt_n": 250, "predicted_n": 3, "predicted_per_second": 48.5}},
            ]
            if include_usage:
                chunks.append({"choices": [], "usage": {"prompt_tokens": 4250, "completion_tokens": 3}})
            for c in chunks:
                self.wfile.write(f"data: {json.dumps(c)}\n\n".encode())
                self.wfile.flush()
            self.wfile.write(b"data: [DONE]\n\n")
            self.wfile.flush()

http.server.HTTPServer(("127.0.0.1", port), Handler).serve_forever()
"#;
        std::fs::write(&fake_server_script, script_body).unwrap();
        let mut perms = std::fs::metadata(&fake_server_script)
            .unwrap()
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_server_script, perms).unwrap();

        let sup = LlamaServerSupervisor::new(InferenceBackend::Metal).unwrap();
        let model = InstalledModel {
            model_id: "mock-coder-7b".into(),
            display_name: "Mock Coder 7B".into(),
            file_path: fake_model_path.display().to_string(),
            size_bytes: 9,
            sha256: "00".repeat(32),
            quantization: "Q4_K_M".into(),
            param_billions: 7,
            recommended_context: 8_192,
            source_url: None,
            bench_tok_per_sec: None,
            mmproj_path: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: None,
            installed_at: chrono::Utc::now(),
        };

        let status = sup
            .load_model(&fake_server_script, InferenceBackend::Metal, &model, None)
            .await
            .expect("supervisor starts mock llama-server");
        assert_eq!(status.state, SupervisorState::Ready);
        assert!(status.pid.is_some());

        let mut deltas = Vec::new();
        let out = sup
            .stream_chat_completion(
                &[ChatMessageInput {
                    role: "user".into(),
                    content: "Hi".into(),
                }],
                ChatCompletionOptions::new().with_temperature(Some(0.2)),
                |piece| deltas.push(piece.to_string()),
            )
            .await
            .expect("SSE chat completion");

        assert_eq!(out.content, "Hello from Symphony!");
        assert_eq!(deltas, vec!["Hello ", "from ", "Symphony!"]);
        assert!((out.tok_per_sec - 48.5).abs() < 0.1);
        assert_eq!(out.prompt_tokens, Some(4_250));
        assert_eq!(out.cached_prompt_tokens, Some(4_000));

        let unload_started = std::time::Instant::now();
        let stopped = sup.unload_model().await.expect("unload");
        assert_eq!(stopped.state, SupervisorState::Stopped);
        assert!(
            unload_started.elapsed().as_millis() < 500,
            "eviction must satisfy <500ms contract"
        );
    }

    #[test]
    fn effective_cache_ram_mib_scales_safely_with_hardware_headroom() {
        use symphony_core::domain::{CpuArch, ModelTier, OsFamily, PlatformTarget};

        let model_6gb = InstalledModel {
            model_id: "qwen2.5-coder-7b-q4".into(),
            display_name: "Qwen 7B".into(),
            file_path: "/tmp/model.gguf".into(),
            size_bytes: 6 * 1024 * 1024 * 1024,
            sha256: "00".repeat(32),
            quantization: "Q4_K_M".into(),
            param_billions: 7,
            recommended_context: 32_768,
            source_url: None,
            bench_tok_per_sec: None,
            mmproj_path: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: None,
            installed_at: chrono::Utc::now(),
        };

        let make_hw = |platform: PlatformTarget, total_ram_mb: u64| HardwareProfile {
            os: OsFamily::Linux,
            arch: CpuArch::X86_64,
            platform,
            cpu_brand: "Test CPU".into(),
            cpu_cores: 8,
            gpu_name: "Test GPU".into(),
            total_ram_mb,
            usable_mem_mb: total_ram_mb / 2,
            discrete_vram_mb: None,
            recommended_backend: InferenceBackend::Metal,
            recommended_tier: ModelTier::Medium,
        };

        // LinuxArm64 or tight RAM (< 2 GiB headroom after model + 4 GiB OS reserve) -> 0 MiB.
        assert_eq!(
            runtime::effective_cache_ram_mib(
                &make_hw(PlatformTarget::LinuxArm64, 16_384),
                &model_6gb
            ),
            0
        );
        assert_eq!(
            runtime::effective_cache_ram_mib(
                &make_hw(PlatformTarget::LinuxX86_64, 10_240),
                &model_6gb
            ),
            0
        );
        // 16 GiB desktop running a 6 GiB model -> ~6 GiB headroom -> ~1536 MiB RAM cache.
        let mid = runtime::effective_cache_ram_mib(
            &make_hw(PlatformTarget::LinuxX86_64, 16_384),
            &model_6gb,
        );
        assert!(
            (1024..=2048).contains(&mid),
            "unexpected mid cache_ram: {mid}"
        );
        // 64 GiB workstation -> capped at 4096 MiB.
        assert_eq!(
            runtime::effective_cache_ram_mib(
                &make_hw(PlatformTarget::LinuxX86_64, 65_536),
                &model_6gb
            ),
            4_096
        );
    }

    #[tokio::test]
    async fn supervisor_passes_cache_reuse_cache_ram_and_cache_prompt_override() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let fake_gguf = tmp.path().join("tiny.gguf");
        std::fs::write(&fake_gguf, b"GGUF_MOCK").unwrap();
        let args_log = tmp.path().join("args.txt");
        let req_log = tmp.path().join("req.json");
        let fake_server_script = tmp.path().join("mock-llama-cache.sh");
        let script = format!(
            r#"#!/usr/bin/env python3
import sys, json, http.server, socketserver

with open({args_log:?}, "w") as f:
    f.write(" ".join(sys.argv[1:]))

port = 0
for i, a in enumerate(sys.argv):
    if a == "--port" and i + 1 < len(sys.argv):
        port = int(sys.argv[i+1])

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args):
        pass
    def do_GET(self):
        if self.path == "/health":
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b'{{"status":"ok"}}')
        else:
            self.send_response(404)
            self.end_headers()
    def do_POST(self):
        if self.path == "/v1/chat/completions":
            length = int(self.headers.get("Content-Length", "0"))
            raw = self.rfile.read(length).decode("utf-8")
            with open({req_log:?}, "w") as f:
                f.write(raw)
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            chunks = [
                {{"choices": [{{"delta": {{"content": "Title"}}}}], "timings": {{"cache_n": 0, "prompt_n": 40, "predicted_n": 1, "predicted_per_second": 50.0}}}},
                {{"choices": [], "usage": {{"prompt_tokens": 40, "completion_tokens": 1}}}},
            ]
            for c in chunks:
                self.wfile.write(("data: " + json.dumps(c) + "\n\n").encode("utf-8"))
                self.wfile.flush()
            self.wfile.write(b"data: [DONE]\n\n")
            self.wfile.flush()

with socketserver.TCPServer(("127.0.0.1", port), Handler) as httpd:
    httpd.serve_forever()
"#,
            args_log = args_log.display().to_string(),
            req_log = req_log.display().to_string(),
        );
        std::fs::write(&fake_server_script, script).unwrap();
        let mut perms = std::fs::metadata(&fake_server_script)
            .unwrap()
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_server_script, perms).unwrap();

        let sup = LlamaServerSupervisor::new(InferenceBackend::Metal).unwrap();
        let model = InstalledModel {
            model_id: "mock-cache-model".into(),
            display_name: "Mock Cache Model".into(),
            file_path: fake_gguf.display().to_string(),
            size_bytes: 16,
            sha256: "00".repeat(32),
            quantization: "Q4_K_M".into(),
            param_billions: 7,
            recommended_context: 8_192,
            source_url: None,
            bench_tok_per_sec: None,
            mmproj_path: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: None,
            installed_at: chrono::Utc::now(),
        };

        sup.load_model_with_cache_ram(
            &fake_server_script,
            InferenceBackend::Metal,
            &model,
            None,
            Some(1_536),
        )
        .await
        .expect("start mock server");

        let out = sup
            .stream_chat_completion(
                &[ChatMessageInput::text("user", "Summarize title")],
                ChatCompletionOptions::new().with_cache_prompt(false),
                |_| {},
            )
            .await
            .expect("chat completion");
        assert_eq!(out.content, "Title");
        assert_eq!(out.cached_prompt_tokens, Some(0));

        let args = std::fs::read_to_string(&args_log).unwrap();
        assert!(
            args.contains("--parallel 1"),
            "expected --parallel 1 in llama-server args: {args}"
        );
        assert!(
            args.contains("--ubatch-size 1024"),
            "expected --ubatch-size 1024 in llama-server args: {args}"
        );
        assert!(
            args.contains("--no-webui") && args.contains("--no-warmup"),
            "expected --no-webui and --no-warmup in llama-server args: {args}"
        );
        assert!(
            args.contains("--spec-type ngram-mod"),
            "expected --spec-type ngram-mod for non-MTP GPU model: {args}"
        );
        assert!(
            args.contains("--cache-reuse 256"),
            "expected --cache-reuse 256 in llama-server args: {args}"
        );
        assert!(
            args.contains("--cache-ram 1536"),
            "expected --cache-ram 1536 in llama-server args: {args}"
        );

        let req_body: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&req_log).unwrap()).unwrap();
        assert_eq!(req_body["cache_prompt"], serde_json::json!(false));

        sup.unload_model().await.unwrap();
    }

    #[test]
    fn effective_launch_tuning_adapts_ubatch_ple_offload_and_mmproj_to_hardware() {
        use symphony_core::domain::{CpuArch, ModelTier, OsFamily, PlatformTarget};

        let gemma_e4b = InstalledModel {
            model_id: "gemma-4-e4b-it-qat-ud-q4_k_xl".into(),
            display_name: "Gemma 4 E4B".into(),
            file_path: "/tmp/gemma-4-e4b.gguf".into(),
            size_bytes: 4_215_695_776,
            sha256: "00".repeat(32),
            quantization: "UD-Q4_K_XL".into(),
            param_billions: 4,
            recommended_context: 32_768,
            source_url: None,
            bench_tok_per_sec: None,
            mmproj_path: Some("/tmp/mmproj.gguf".into()),
            supports_vision: true,
            supports_audio: true,
            thinking_levels: None,
            installed_at: chrono::Utc::now(),
        };

        // Roomy 32 GB Mac: full Gemma 4 E4B (~4 GiB + 2 GiB headroom) fits in 24 GiB usable ->
        // keep PLE on GPU, ubatch 1024, mmproj offloaded.
        let mac_32g = HardwareProfile {
            os: OsFamily::Macos,
            arch: CpuArch::Arm64,
            platform: PlatformTarget::Macos,
            cpu_brand: "Apple M3 Max".into(),
            cpu_cores: 14,
            gpu_name: "Apple M3 Max".into(),
            total_ram_mb: 32_768,
            usable_mem_mb: 24_576,
            discrete_vram_mb: None,
            recommended_backend: InferenceBackend::Metal,
            recommended_tier: ModelTier::Large,
        };
        let mac_tuning =
            runtime::effective_launch_tuning(&mac_32g, InferenceBackend::Metal, &gemma_e4b);
        assert_eq!(mac_tuning.ubatch_size, Some(1_024));
        assert!(!mac_tuning.ssd_ple_offload);
        assert!(!mac_tuning.no_mmproj_offload);

        // Constrained 4 GiB CUDA laptop: cap ubatch to 512, offload PLE to CPU/SSD, keep mmproj on CPU.
        let cuda_4g = HardwareProfile {
            os: OsFamily::Linux,
            arch: CpuArch::X86_64,
            platform: PlatformTarget::LinuxX86_64,
            cpu_brand: "x86_64".into(),
            cpu_cores: 8,
            gpu_name: "RTX 3050".into(),
            total_ram_mb: 16_384,
            usable_mem_mb: 3_712,
            discrete_vram_mb: Some(4_096),
            recommended_backend: InferenceBackend::Cuda,
            recommended_tier: ModelTier::Small,
        };
        let cuda_4g_tuning =
            runtime::effective_launch_tuning(&cuda_4g, InferenceBackend::Cuda, &gemma_e4b);
        assert_eq!(cuda_4g_tuning.ubatch_size, Some(512));
        assert!(cuda_4g_tuning.ssd_ple_offload);
        assert!(cuda_4g_tuning.no_mmproj_offload);

        // 8 GiB CUDA desktop: ubatch 1024, Gemma 4 E4B fits with headroom -> no PLE offload,
        // but <= 8 GiB VRAM still keeps mmproj in host RAM.
        let cuda_8g = HardwareProfile {
            usable_mem_mb: 7_424,
            discrete_vram_mb: Some(8_192),
            ..cuda_4g.clone()
        };
        let cuda_8g_tuning =
            runtime::effective_launch_tuning(&cuda_8g, InferenceBackend::Cuda, &gemma_e4b);
        assert_eq!(cuda_8g_tuning.ubatch_size, Some(1_024));
        assert!(!cuda_8g_tuning.ssd_ple_offload);
        assert!(cuda_8g_tuning.no_mmproj_offload);

        // 10 GiB RTX 3080 (Vulkan/Flatpak) with Gemma 4 12B (~6.4 GiB weights + ~0.9 GiB KV):
        // post-KV headroom is tight (< 2.5 GiB), so cap ubatch to 512 and do not up-scale context.
        let gemma_12b = InstalledModel {
            model_id: "gemma-4-12b-it-qat-ud-q4_k_xl".into(),
            display_name: "Gemma 4 12B Instruct (QAT)".into(),
            file_path: "/tmp/gemma-4-12b-it-qat-ud-q4_k_xl.gguf".into(),
            size_bytes: 6_716_356_800,
            sha256: "00".repeat(32),
            quantization: "UD-Q4_K_XL".into(),
            param_billions: 12,
            recommended_context: 32_768,
            source_url: None,
            bench_tok_per_sec: None,
            mmproj_path: None,
            supports_vision: true,
            supports_audio: false,
            thinking_levels: None,
            installed_at: chrono::Utc::now(),
        };
        let rtx_3080_10g = HardwareProfile {
            gpu_name: "NVIDIA GeForce RTX 3080 (Vulkan)".into(),
            total_ram_mb: 32_768,
            usable_mem_mb: size_nvidia_usable_vram_mb(10_240),
            discrete_vram_mb: Some(10_240),
            recommended_backend: InferenceBackend::Vulkan,
            ..cuda_4g.clone()
        };
        assert_eq!(
            effective_context_for_hardware(&rtx_3080_10g, &gemma_12b, None),
            None
        );
        let rtx_3080_tuning =
            runtime::effective_launch_tuning(&rtx_3080_10g, InferenceBackend::Vulkan, &gemma_12b);
        assert_eq!(rtx_3080_tuning.ubatch_size, Some(512));
        assert!(!rtx_3080_tuning.no_mmproj_offload);

        // Linux ARM64 CPU-only node: leave ubatch at llama-server default (None).
        let arm_cpu = HardwareProfile {
            os: OsFamily::Linux,
            arch: CpuArch::Arm64,
            platform: PlatformTarget::LinuxArm64,
            cpu_brand: "Cortex-A76".into(),
            cpu_cores: 4,
            gpu_name: "Linux ARM64 NEON CPU".into(),
            total_ram_mb: 8_192,
            usable_mem_mb: 5_800,
            discrete_vram_mb: None,
            recommended_backend: InferenceBackend::CpuNeon,
            recommended_tier: ModelTier::Small,
        };
        let arm_tuning =
            runtime::effective_launch_tuning(&arm_cpu, InferenceBackend::CpuNeon, &gemma_e4b);
        assert_eq!(arm_tuning.ubatch_size, None);
        assert!(arm_tuning.ssd_ple_offload);
        assert!(!arm_tuning.no_mmproj_offload);
    }

    #[test]
    fn parse_llama_list_devices_detects_flatpak_vulkan_vram_and_ignores_software_rasterizers() {
        let flatpak_rtx_3080 = "\
Available devices:
  Vulkan0: NVIDIA GeForce RTX 3080 (10240 MiB, 9412 MiB free)
  Vulkan1: llvmpipe (LLVM 19.1.7, 256 bits) (32000 MiB, 28000 MiB free)
";
        assert_eq!(
            parse_llama_list_devices_text(flatpak_rtx_3080),
            Some((
                "NVIDIA GeForce RTX 3080 (Vulkan)".to_string(),
                10_240,
                InferenceBackend::Vulkan
            ))
        );

        let amd_radv_with_parens = "\
Available devices:
  Vulkan0: AMD Radeon RX 7900 XTX (RADV NAVI31) (24576 MiB, 23800 MiB free)
  Vulkan1: Intel(R) UHD Graphics 770 (ADL-S GT1) (4096 MiB, 4000 MiB free)
";
        assert_eq!(
            parse_llama_list_devices_text(amd_radv_with_parens),
            Some((
                "AMD Radeon RX 7900 XTX (RADV NAVI31) (Vulkan)".to_string(),
                24_576,
                InferenceBackend::Vulkan
            ))
        );

        let cuda_and_vulkan = "\
Available devices:
  Vulkan0: NVIDIA GeForce RTX 3080 (10240 MiB, 9412 MiB free)
  CUDA0: NVIDIA GeForce RTX 3080 (10240 MiB, 9300 MiB free)
";
        assert_eq!(
            parse_llama_list_devices_text(cuda_and_vulkan),
            Some((
                "NVIDIA GeForce RTX 3080 (CUDA)".to_string(),
                10_240,
                InferenceBackend::Cuda
            ))
        );

        let software_only = "\
Available devices:
  Vulkan0: llvmpipe (LLVM 19.1.7, 256 bits) (32000 MiB, 28000 MiB free)
";
        assert_eq!(parse_llama_list_devices_text(software_only), None);
    }

    #[tokio::test]
    async fn supervisor_respects_ple_gating_no_mmproj_offload_and_mtp_selection() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let fake_gguf = tmp.path().join("qwen4-35b-a3b.gguf");
        let fake_mmproj = tmp.path().join("mmproj.gguf");
        std::fs::write(&fake_gguf, b"GGUF_MOCK").unwrap();
        std::fs::write(&fake_mmproj, b"MMPROJ_MOCK").unwrap();
        let args_log = tmp.path().join("args.txt");
        let fake_server_script = tmp.path().join("mock-llama-tuning.sh");
        let script = format!(
            r#"#!/usr/bin/env python3
import sys, http.server, socketserver

with open({args_log:?}, "w") as f:
    f.write(" ".join(sys.argv[1:]))

port = 0
for i, a in enumerate(sys.argv):
    if a == "--port" and i + 1 < len(sys.argv):
        port = int(sys.argv[i+1])

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args):
        pass
    def do_GET(self):
        if self.path == "/health":
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b'{{"status":"ok"}}')
        else:
            self.send_response(404)
            self.end_headers()

with socketserver.TCPServer(("127.0.0.1", port), Handler) as httpd:
    httpd.serve_forever()
"#,
            args_log = args_log.display().to_string(),
        );
        std::fs::write(&fake_server_script, script).unwrap();
        let mut perms = std::fs::metadata(&fake_server_script)
            .unwrap()
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_server_script, perms).unwrap();

        let sup = LlamaServerSupervisor::new(InferenceBackend::Cuda).unwrap();
        let model = InstalledModel {
            model_id: "qwen4-35b-a3b-ud-q4_k_xl".into(),
            display_name: "Qwen 4 35B-A3B".into(),
            file_path: fake_gguf.display().to_string(),
            size_bytes: 36_000_000_000,
            sha256: "00".repeat(32),
            quantization: "UD-Q4_K_XL".into(),
            param_billions: 35,
            recommended_context: 65_536,
            source_url: None,
            bench_tok_per_sec: None,
            mmproj_path: Some(fake_mmproj.display().to_string()),
            supports_vision: true,
            supports_audio: false,
            thinking_levels: None,
            installed_at: chrono::Utc::now(),
        };

        sup.load_model_with_tuning(
            &fake_server_script,
            InferenceBackend::Cuda,
            &model,
            None,
            LlamaLaunchTuning {
                cache_ram_mib: Some(2_048),
                ubatch_size: Some(512),
                ssd_ple_offload: false,
                no_mmproj_offload: true,
                load_mmproj: true,
                ..LlamaLaunchTuning::default()
            },
        )
        .await
        .expect("start mock server");

        let args = std::fs::read_to_string(&args_log).unwrap();
        assert!(
            args.contains("-ngl auto"),
            "expected -ngl auto on GPU backend so llama-server --fit stays active: {args}"
        );
        assert!(
            args.contains("--cache-type-k q8_0"),
            "expected --cache-type-k q8_0: {args}"
        );
        assert!(
            args.contains("--cache-type-v q4_0"),
            "expected --cache-type-v q4_0: {args}"
        );
        assert!(
            args.contains("--ubatch-size 512"),
            "expected --ubatch-size 512: {args}"
        );
        assert!(
            args.contains("--no-mmproj-offload"),
            "expected --no-mmproj-offload: {args}"
        );
        assert!(
            args.contains("--spec-type draft-mtp --spec-draft-n-max 2"),
            "expected draft-mtp for Qwen4: {args}"
        );
        assert!(
            !args.contains("ngram-mod"),
            "MTP model must not also pass ngram-mod: {args}"
        );
        assert!(
            !args.contains("per_layer_token_embd=CPU"),
            "PLE offload must be skipped when ssd_ple_offload=false: {args}"
        );

        sup.unload_model().await.unwrap();
    }

    #[tokio::test]
    async fn supervisor_lazily_loads_mmproj_only_on_first_multimodal_turn() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let fake_gguf = tmp.path().join("gemma-4-e2b.gguf");
        let fake_mmproj = tmp.path().join("gemma-4-mmproj.gguf");
        std::fs::write(&fake_gguf, b"GGUF_MOCK").unwrap();
        std::fs::write(&fake_mmproj, b"MMPROJ_MOCK").unwrap();
        let launches_log = tmp.path().join("launches.jsonl");
        let fake_server_script = tmp.path().join("mock-llama-lazy-mmproj.sh");
        let script = format!(
            r#"#!/usr/bin/env python3
import json, sys, http.server, socketserver

with open({launches_log:?}, "a") as f:
    f.write(" ".join(sys.argv[1:]) + "\n")

port = 0
for i, a in enumerate(sys.argv):
    if a == "--port" and i + 1 < len(sys.argv):
        port = int(sys.argv[i+1])

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args):
        pass
    def do_GET(self):
        if self.path == "/health":
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b'{{"status":"ok"}}')
        else:
            self.send_response(404)
            self.end_headers()
    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        if length > 0:
            self.rfile.read(length)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        chunk = {{"choices": [{{"delta": {{"content": "ok"}}}}]}}
        self.wfile.write(f"data: {{json.dumps(chunk)}}\n\ndata: [DONE]\n\n".encode())
        self.wfile.flush()

with socketserver.TCPServer(("127.0.0.1", port), Handler) as httpd:
    httpd.serve_forever()
"#,
            launches_log = launches_log.display().to_string(),
        );
        std::fs::write(&fake_server_script, script).unwrap();
        let mut perms = std::fs::metadata(&fake_server_script)
            .unwrap()
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_server_script, perms).unwrap();

        let sup = LlamaServerSupervisor::new(InferenceBackend::Cuda).unwrap();
        let model = InstalledModel {
            model_id: "gemma-4-e2b-it-qat-ud-q4_k_xl".into(),
            display_name: "Gemma 4 E2B".into(),
            file_path: fake_gguf.display().to_string(),
            size_bytes: 2_600_000_000,
            sha256: "00".repeat(32),
            quantization: "UD-Q4_K_XL".into(),
            param_billions: 2,
            recommended_context: 32_768,
            source_url: None,
            bench_tok_per_sec: None,
            mmproj_path: Some(fake_mmproj.display().to_string()),
            supports_vision: true,
            supports_audio: true,
            thinking_levels: None,
            installed_at: chrono::Utc::now(),
        };

        // 1. Default load starts text-only (no --mmproj, --cache-reuse 256 active) while still
        // advertising vision/audio capability for UI pickers and LAN peer routing.
        let status = sup
            .load_model_with_tuning(
                &fake_server_script,
                InferenceBackend::Cuda,
                &model,
                None,
                LlamaLaunchTuning {
                    no_mmproj_offload: true,
                    ..LlamaLaunchTuning::default()
                },
            )
            .await
            .expect("start text-only mock server");
        assert!(status.supports_vision);
        assert!(status.supports_audio);

        // 2. A text-only completion reuses the warm server without restarting.
        let text_out = sup
            .stream_chat_completion(
                &[ChatMessageInput::text("user", "hello")],
                ChatCompletionOptions::new(),
                |_| {},
            )
            .await
            .expect("text completion");
        assert_eq!(text_out.content, "ok");

        let launches_after_text: Vec<String> = std::fs::read_to_string(&launches_log)
            .unwrap()
            .lines()
            .map(String::from)
            .collect();
        assert_eq!(launches_after_text.len(), 1);
        assert!(
            !launches_after_text[0].contains("--mmproj"),
            "initial text-only launch must omit --mmproj: {}",
            launches_after_text[0]
        );
        assert!(
            launches_after_text[0].contains("--cache-reuse 256"),
            "initial text-only launch should keep --cache-reuse 256: {}",
            launches_after_text[0]
        );
        assert!(
            launches_after_text[0].contains("--cache-type-k q8_0 --cache-type-v q4_0"),
            "expected q8_0 K / q4_0 V KV cache: {}",
            launches_after_text[0]
        );

        // 3. First multimodal turn transparently reloads with --mmproj and --no-mmproj-offload.
        let mm_msg = ChatMessageInput {
            role: "user".into(),
            content: MessageContent::Parts(vec![
                ContentPart::Text {
                    text: "describe this".into(),
                },
                ContentPart::ImageUrl {
                    image_url: ImageUrlPart {
                        url: "data:image/png;base64,iVBORw0KGgo=".into(),
                    },
                },
            ]),
        };
        let mm_out = sup
            .stream_chat_completion(
                std::slice::from_ref(&mm_msg),
                ChatCompletionOptions::new(),
                |_| {},
            )
            .await
            .expect("multimodal completion");
        assert_eq!(mm_out.content, "ok");

        // 4. Subsequent multimodal turn reuses the already-upgraded server (no 3rd restart).
        let mm_out_2 = sup
            .stream_chat_completion(&[mm_msg], ChatCompletionOptions::new(), |_| {})
            .await
            .expect("second multimodal completion");
        assert_eq!(mm_out_2.content, "ok");

        let launches_after_mm: Vec<String> = std::fs::read_to_string(&launches_log)
            .unwrap()
            .lines()
            .map(String::from)
            .collect();
        assert_eq!(launches_after_mm.len(), 2);
        assert!(
            launches_after_mm[1].contains("--mmproj"),
            "reloaded multimodal server must include --mmproj: {}",
            launches_after_mm[1]
        );
        assert!(
            launches_after_mm[1].contains("--no-mmproj-offload"),
            "reloaded multimodal server must preserve --no-mmproj-offload: {}",
            launches_after_mm[1]
        );
        assert!(
            !launches_after_mm[1].contains("--cache-reuse"),
            "reloaded multimodal server must omit --cache-reuse: {}",
            launches_after_mm[1]
        );

        sup.unload_model().await.unwrap();
    }

    #[tokio::test]
    async fn android_embedded_driver_enforces_ram_ceiling_throttles_and_aborts_under_500ms() {
        use std::time::{Duration, Instant};
        use symphony_core::domain::{CpuArch, ModelTier, OsFamily, PlatformTarget};
        use tokio_util::sync::CancellationToken;

        let tmp = tempfile::tempdir().unwrap();
        let driver = Arc::new(FallbackEmbeddedLlamaDriver::new(
            InferenceBackend::Npu,
            Duration::from_millis(8),
        ));
        let android_hw = HardwareProfile {
            os: OsFamily::Android,
            arch: CpuArch::Arm64,
            platform: PlatformTarget::Android,
            cpu_brand: "ARM64 Mobile SoC".into(),
            cpu_cores: 8,
            gpu_name: driver.backend_description(),
            total_ram_mb: 12_288,
            usable_mem_mb: 3_584,
            discrete_vram_mb: None,
            recommended_backend: driver.backend_kind(),
            recommended_tier: ModelTier::Small,
        };
        let engine = InProcessLlamaEngine::new(driver, &android_hw);

        let valid_litert = tmp.path().join("gemma-4-e2b-it-litert.litertlm");
        std::fs::write(&valid_litert, b"LITERTLM_TEST_PAYLOAD").unwrap();

        // 1. Verify oversized 32B model is rejected by Android RAM safety guard
        let oversized_32b = InstalledModel {
            model_id: "qwen-32b".into(),
            display_name: "Qwen 32B".into(),
            file_path: valid_litert.display().to_string(),
            size_bytes: 19_851_335_872,
            sha256: "00".repeat(32),
            quantization: "Q4_K_M".into(),
            param_billions: 32,
            recommended_context: 32_768,
            source_url: None,
            bench_tok_per_sec: None,
            mmproj_path: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: None,
            installed_at: chrono::Utc::now(),
        };
        assert!(engine.load_model(&oversized_32b, None).await.is_err());

        // 2. Verify missing model file is rejected
        let missing_small = InstalledModel {
            model_id: "missing-litert".into(),
            display_name: "Missing Model".into(),
            file_path: tmp
                .path()
                .join("does-not-exist.litertlm")
                .display()
                .to_string(),
            size_bytes: 1024,
            sha256: "11".repeat(32),
            quantization: "LiteRT-LM".into(),
            param_billions: 2,
            recommended_context: 8_192,
            source_url: None,
            bench_tok_per_sec: None,
            mmproj_path: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: None,
            installed_at: chrono::Utc::now(),
        };
        assert!(engine.load_model(&missing_small, None).await.is_err());

        // 3. Load valid Small-tier LiteRT-LM model and stream completion
        let small_litert = InstalledModel {
            model_id: "gemma-4-e2b-it-litert".into(),
            display_name: "Gemma 4 E2B Instruct (LiteRT-LM)".into(),
            file_path: valid_litert.display().to_string(),
            size_bytes: 2_481_831_936,
            sha256: "22".repeat(32),
            quantization: "LiteRT-LM".into(),
            param_billions: 2,
            recommended_context: 65_536, // clamped to 16384 on 12 GB Android
            source_url: None,
            bench_tok_per_sec: None,
            mmproj_path: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: None,
            installed_at: chrono::Utc::now(),
        };
        let loaded = engine
            .load_model(&small_litert, None)
            .await
            .expect("load LiteRT-LM model");
        assert_eq!(loaded.state, SupervisorState::Ready);
        assert_eq!(loaded.backend, InferenceBackend::Npu);
        assert_eq!(loaded.context_length, Some(16_384));

        let mut pieces = Vec::new();
        let out = engine
            .stream_chat_completion_cancellable(
                &[ChatMessageInput {
                    role: "user".into(),
                    content: "Role: Researcher\nSummarize auth module".into(),
                }],
                Some(0.2),
                None,
                None,
                |d| pieces.push(d.to_string()),
            )
            .await
            .expect("embedded stream succeeds");
        assert!(!out.content.is_empty());
        assert!(pieces.len() >= 3);

        // 4. Verify <500ms cooperative atomic abort even under slow 8 tok/s thermal throttle!
        let cancel = CancellationToken::new();
        let cancel_trigger = cancel.clone();
        let abort_t0 = Instant::now();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(35)).await;
            cancel_trigger.cancel();
        });

        let _partial = engine
            .stream_chat_completion_cancellable(
                &[ChatMessageInput {
                    role: "user".into(),
                    content: "Role: Researcher\nSummarize logs".into(),
                }],
                Some(0.2),
                Some(8.0),
                Some(cancel),
                |_| {},
            )
            .await
            .expect("cooperative abort returns partial output cleanly");
        assert!(
            abort_t0.elapsed() < Duration::from_millis(350),
            "embedded atomic decode abort must complete well under 500ms"
        );

        // 5. Verify mid-turn dynamic thermal throttling engages live inside decode loop.
        let engine_throttle = engine.clone();
        let throttle_t0 = Instant::now();
        let mut throttled_pieces = 0usize;
        let throttled_out = engine
            .stream_chat_completion_cancellable(
                &[ChatMessageInput {
                    role: "user".into(),
                    content: "Role: Researcher\nSummarize auth module".into(),
                }],
                Some(0.2),
                None,
                None,
                |_| {
                    throttled_pieces += 1;
                    if throttled_pieces == 2 {
                        engine_throttle.set_thermal_throttle_tps(Some(16.0));
                    }
                },
            )
            .await
            .expect("mid-turn throttled stream succeeds");
        engine.set_thermal_throttle_tps(None);
        assert!(throttled_out.tokens_generated >= 6);
        assert!(
            throttle_t0.elapsed() >= Duration::from_millis(200),
            "expected mid-turn dynamic throttle to slow remaining tokens (elapsed {:?})",
            throttle_t0.elapsed()
        );

        let unloaded = engine.unload_model().await.expect("unload weights");
        assert_eq!(unloaded.state, SupervisorState::Stopped);
    }

    #[test]
    fn android_litert_catalog_and_url_inference_are_valid() {
        let entries = catalog::curated_android_litert_catalog();
        assert_eq!(entries.len(), 8);
        assert!(entries.iter().any(|e| e.model_id == "qwen3.5-0.8b-litert"));
        assert!(entries
            .iter()
            .any(|e| e.model_id == "gemma-4-e2b-it-litert"));
        assert!(entries.iter().any(|e| e.model_id == "qwen3.5-4b-litert"));
        assert!(entries
            .iter()
            .any(|e| e.model_id == "gemma-4-e4b-it-litert"));
        assert!(entries.iter().any(|e| e.model_id == "qwen3.5-9b-litert"));
        assert!(entries
            .iter()
            .any(|e| e.model_id == "gemma-4-12b-it-litert"));
        assert!(entries.iter().any(|e| e.model_id == "qwen3.8-27b-litert"));
        assert!(entries
            .iter()
            .any(|e| e.model_id == "gemma-4-26b-a4b-it-litert"));
        assert!(!entries.iter().any(|e| e.model_id == "qwen3.5-2b-litert"));
        assert!(!entries.iter().any(|e| e.model_id == "qwen3-1.7b-litert"));
        assert!(!entries
            .iter()
            .any(|e| e.model_id == "phi-4-mini-instruct-litert"));
        for entry in &entries {
            assert!(
                is_valid_sha256_hex(&entry.sha256),
                "invalid sha256 for {}",
                entry.model_id
            );
            assert!(
                entry.download_url.ends_with(".litertlm"),
                "expected .litertlm URL for {}",
                entry.model_id
            );
            assert!(
                find_catalog_entry(&entry.model_id).is_some(),
                "find_catalog_entry must locate {}",
                entry.model_id
            );
        }

        let (id, _name, quant, params) = infer_model_details_from_url(
            "https://huggingface.co/litert-community/gemma-4-E2B-it-litert-lm/resolve/main/gemma-4-E2B-it.litertlm",
        );
        assert_eq!(id, "gemma-4-e2b-it");
        assert_eq!(quant, "LiteRT-LM");
        assert!(params > 0);
    }

    #[test]
    fn android_ram_sizing_scales_from_phones_to_flagship_tablets() {
        use symphony_core::domain::{HardwareFitBadge, ModelTier};

        let catalog = catalog::curated_android_litert_catalog();
        let fit = |model_id: &str, total_ram_mb: u64| {
            let entry = catalog
                .iter()
                .find(|m| m.model_id == model_id)
                .unwrap_or_else(|| panic!("missing {model_id}"));
            entry.evaluate_fit(size_android_usable_mem_mb(total_ram_mb))
        };

        // 12 GB phone (e.g. Galaxy S25, ~11.4 GiB MemTotal): 4B/E4B fit, 9B+ stay TooLarge.
        assert_eq!(fit("gemma-4-e4b-it-litert", 11_600), HardwareFitBadge::Fast);
        assert_eq!(fit("qwen3.5-9b-litert", 11_600), HardwareFitBadge::TooLarge);
        assert_eq!(
            tier_for_usable_mem(size_android_usable_mem_mb(11_600)),
            ModelTier::Small
        );

        // 16 GB tablet (~15.4 GiB MemTotal): 9B and 12B fit as Balanced, 26B/27B TooLarge.
        assert_eq!(fit("qwen3.5-9b-litert", 15_400), HardwareFitBadge::Balanced);
        assert_eq!(
            fit("gemma-4-12b-it-litert", 15_400),
            HardwareFitBadge::Balanced
        );
        assert_eq!(
            fit("qwen3.8-27b-litert", 15_400),
            HardwareFitBadge::TooLarge
        );
        assert_eq!(
            tier_for_usable_mem(size_android_usable_mem_mb(15_400)),
            ModelTier::Medium
        );

        // 24 GB flagship tablet (~23.3 GiB MemTotal): 27B and 26B-A4B fit as Balanced.
        assert_eq!(
            fit("qwen3.8-27b-litert", 23_300),
            HardwareFitBadge::Balanced
        );
        assert_eq!(
            fit("gemma-4-26b-a4b-it-litert", 23_300),
            HardwareFitBadge::Balanced
        );
    }

    #[tokio::test]
    async fn android_out_of_band_unload_reconciles_status_and_sync_preempt_emits_yield() {
        use std::sync::Arc;
        use std::time::Duration;
        use symphony_core::config::NodeConfig;
        use symphony_core::domain::{CpuArch, InstalledModel, ModelTier, OsFamily, PlatformTarget};
        use symphony_idle::{HostActivitySnapshot, OverridableIdleMonitor, PlatformIdleMonitor};
        use uuid::Uuid;

        struct StaticMonitor;
        impl PlatformIdleMonitor for StaticMonitor {
            fn sample(&self) -> symphony_core::Result<HostActivitySnapshot> {
                let mut snap = HostActivitySnapshot {
                    screen_interactive: false,
                    user_idle_secs: 600,
                    ..Default::default()
                };
                snap.power.on_ac = true;
                snap.power.battery_pct = 95;
                snap.power.battery_temp_c = Some(33.0);
                Ok(snap)
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let gguf_path = tmp.path().join("small-1.5b.gguf");
        std::fs::write(&gguf_path, b"GGUF\x03\x00\x00\x00").unwrap();

        let driver = Arc::new(FallbackEmbeddedLlamaDriver::new(
            InferenceBackend::Vulkan,
            Duration::from_millis(20),
        ));
        let android_hw = HardwareProfile {
            os: OsFamily::Android,
            arch: CpuArch::Arm64,
            platform: PlatformTarget::Android,
            cpu_brand: "ARM64".into(),
            cpu_cores: 8,
            gpu_name: "Adreno".into(),
            total_ram_mb: 12_288,
            usable_mem_mb: 3_584,
            discrete_vram_mb: None,
            recommended_backend: InferenceBackend::Vulkan,
            recommended_tier: ModelTier::Small,
        };
        let engine = InProcessLlamaEngine::new(driver.clone(), &android_hw);
        let model = InstalledModel {
            model_id: "qwen-1.5b".into(),
            display_name: "Qwen 1.5B".into(),
            file_path: gguf_path.display().to_string(),
            size_bytes: 1_000_000_000,
            sha256: "ab".repeat(32),
            quantization: "Q4_K_M".into(),
            param_billions: 2,
            recommended_context: 4_096,
            source_url: None,
            bench_tok_per_sec: None,
            mmproj_path: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: None,
            installed_at: chrono::Utc::now(),
        };

        let ready = engine.load_model(&model, None).await.unwrap();
        assert_eq!(ready.state, SupervisorState::Ready);

        // Simulate Kotlin calling `LlamaJniBridge.emergencyAbortAndUnload()` directly in C++:
        // `InProcessLlamaEngine::status()` must reconcile to `Stopped` instead of reporting stale `Ready`.
        driver.unload_model().unwrap();
        assert_eq!(engine.status().state, SupervisorState::Stopped);

        // Verify `mark_active_subtask_preempted_sync` + `abort_generation` always produces `Yielded`
        // (never `Completed` with truncated output or an `Error`).
        let paths = SymphonyPaths::from_root(tmp.path());
        paths.ensure_dirs().unwrap();
        let store = SymphonyStore::open(&paths.db_path).unwrap();
        store.upsert_installed_model(&model).unwrap();
        let mut cfg = NodeConfig::default_for_local_host("Android Phone", PlatformTarget::Android);
        cfg.idle_policy.idle_delay_secs = 0;
        cfg.idle_policy.share_enabled = true;
        cfg.save(&paths).unwrap();

        let monitor = Arc::new(OverridableIdleMonitor::new(Arc::new(StaticMonitor)));
        std::env::set_var("SYMPHONY_ANDROID_JNI_MOCK", "1");
        std::env::set_var("SYMPHONY_ANDROID_JNI_TOKEN_DELAY_MS", "25");
        let rt = LocalInferenceRuntime::with_idle_monitor(
            paths,
            store,
            cfg,
            monitor,
            Duration::from_millis(50),
        )
        .unwrap();
        std::env::remove_var("SYMPHONY_ANDROID_JNI_MOCK");
        std::env::remove_var("SYMPHONY_ANDROID_JNI_TOKEN_DELAY_MS");

        let rt_trigger = rt.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            assert!(rt_trigger.mark_active_subtask_preempted_sync());
            let _ = rt_trigger.abort_generation();
        });

        let outcome = rt
            .execute_preemptible_subtask(
                Uuid::new_v4(),
                Uuid::new_v4(),
                &[ChatMessageInput {
                    role: "user".into(),
                    content: "Role: Researcher\nSummarize module".into(),
                }],
                ChatCompletionOptions::new()
                    .with_model_hint(Some("qwen-1.5b".into()))
                    .with_temperature(Some(0.2)),
                |_| {},
            )
            .await
            .expect("preempted subtask must return Yielded outcome, not Err");

        assert!(
            matches!(outcome, PreemptibleCompletionOutcome::Yielded(_)),
            "expected PreemptibleCompletionOutcome::Yielded, got {outcome:?}"
        );
    }

    #[test]
    fn sanitize_chat_title_handles_think_blocks_quotes_and_prefixes() {
        assert!(is_default_chat_title("New Chat"));
        assert!(is_default_chat_title("  new chat  "));
        assert!(is_default_chat_title(""));
        assert!(!is_default_chat_title("Fix mTLS Handshake"));

        assert_eq!(
            sanitize_chat_title("<think>Let me summarize this.</think>\n\"Fix mTLS Handshake.\""),
            Some("Fix mTLS Handshake".to_string())
        );
        assert_eq!(
            sanitize_chat_title("Title: **Optimize SQLite WAL Queries**:"),
            Some("Optimize SQLite WAL Queries".to_string())
        );
        assert_eq!(
            sanitize_chat_title("- # Refactor React Sidebar\nExtra explanation line"),
            Some("Refactor React Sidebar".to_string())
        );
        assert_eq!(sanitize_chat_title("<think>unclosed reasoning"), None);
        assert_eq!(sanitize_chat_title("New Chat"), None);
    }

    #[test]
    fn fallback_chat_title_from_prompt_handles_sentences_truncation_and_markdown() {
        assert_eq!(fallback_chat_title_from_prompt("   \n\t  "), None);
        assert_eq!(fallback_chat_title_from_prompt("New Chat"), None);
        assert_eq!(
            fallback_chat_title_from_prompt("How do Rust lifetimes work?"),
            Some("How do Rust lifetimes work?".to_string())
        );
        assert_eq!(
            fallback_chat_title_from_prompt(
                "Help me debug the mTLS handshake. Here is the full 200-line stack trace."
            ),
            Some("Help me debug the mTLS handshake".to_string())
        );
        assert_eq!(
            fallback_chat_title_from_prompt(
                "How do Rust lifetimes work? Here is a long example explaining my borrow checker issue."
            ),
            Some("How do Rust lifetimes work?".to_string())
        );
        // Short greeting sentence (< 12 chars) should not truncate prematurely.
        let greeting_title = fallback_chat_title_from_prompt(
            "Hi! Can you explain how SQLite WAL checkpointing works under heavy write contention?",
        )
        .unwrap();
        assert!(greeting_title.starts_with("Hi! Can you explain"));
        assert!(greeting_title.ends_with('…'));
        assert!(greeting_title.chars().count() <= 60);

        // Skips markdown code fence delimiters and leading heading markers.
        assert_eq!(
            fallback_chat_title_from_prompt("```rust\nfn main() {}\n```"),
            Some("fn main() {}".to_string())
        );
        assert_eq!(
            fallback_chat_title_from_prompt("# Refactor auth middleware"),
            Some("Refactor auth middleware".to_string())
        );

        // UTF-8 safe truncation on multi-byte characters.
        let jp = "こんにちは世界、これは非常に長い日本語のテストプロンプトです。うまく切り詰められるか確認します。";
        let jp_title = fallback_chat_title_from_prompt(jp).unwrap();
        assert!(jp_title.chars().count() <= 60);
    }

    #[test]
    fn apply_thinking_level_maps_all_modes_correctly() {
        use crate::supervisor::{apply_thinking_level, apply_thought_budget_override};
        use symphony_core::domain::ThinkingLevel;

        let base = serde_json::json!({ "model": "qwen4", "stream": true });

        let mut auto_body = base.clone();
        apply_thinking_level(&mut auto_body, Some(ThinkingLevel::Auto));
        assert_eq!(auto_body, base);
        apply_thought_budget_override(&mut auto_body, Some(384));
        assert_eq!(auto_body["reasoning_budget"], 384);

        let mut off_body = base.clone();
        apply_thinking_level(&mut off_body, Some(ThinkingLevel::Off));
        assert_eq!(off_body["chat_template_kwargs"]["enable_thinking"], false);
        assert_eq!(off_body["reasoning_effort"], "none");
        assert_eq!(off_body["reasoning_budget"], 0);
        // Tighter zero budget stays zero even when a fallback thought budget is supplied.
        apply_thought_budget_override(&mut off_body, Some(384));
        assert_eq!(off_body["reasoning_budget"], 0);

        let mut low_body = base.clone();
        apply_thinking_level(&mut low_body, Some(ThinkingLevel::Low));
        assert_eq!(low_body["chat_template_kwargs"]["enable_thinking"], true);
        assert_eq!(low_body["reasoning_effort"], "low");
        assert_eq!(low_body["reasoning_budget"], 512);
        // Tighter explicit subtask thought budget overrides Low's 512 default.
        apply_thought_budget_override(&mut low_body, Some(384));
        assert_eq!(low_body["reasoning_budget"], 384);

        let mut med_body = base.clone();
        apply_thinking_level(&mut med_body, Some(ThinkingLevel::Medium));
        assert_eq!(med_body["chat_template_kwargs"]["enable_thinking"], true);
        assert_eq!(med_body["reasoning_effort"], "medium");
        assert_eq!(med_body["reasoning_budget"], 2048);

        let mut high_body = base.clone();
        apply_thinking_level(&mut high_body, Some(ThinkingLevel::High));
        assert_eq!(high_body["chat_template_kwargs"]["enable_thinking"], true);
        assert_eq!(high_body["reasoning_effort"], "high");
        assert_eq!(high_body["reasoning_budget"], -1);
        apply_thought_budget_override(&mut high_body, Some(384));
        assert_eq!(high_body["reasoning_budget"], 384);

        assert_eq!(ThinkingLevel::from_opt_str(Some("OFF")), ThinkingLevel::Off);
        assert_eq!(ThinkingLevel::from_opt_str(Some("low")), ThinkingLevel::Low);
        assert_eq!(
            ThinkingLevel::from_opt_str(Some("Medium")),
            ThinkingLevel::Medium
        );
        assert_eq!(
            ThinkingLevel::from_opt_str(Some("high")),
            ThinkingLevel::High
        );
        assert_eq!(
            ThinkingLevel::from_opt_str(Some("xhigh")),
            ThinkingLevel::Xhigh
        );
        assert_eq!(ThinkingLevel::from_opt_str(Some("on")), ThinkingLevel::On);
        assert_eq!(ThinkingLevel::from_opt_str(None), ThinkingLevel::Auto);
    }

    #[test]
    fn parse_thinking_levels_from_props_and_strict_model_mapping() {
        use crate::supervisor::{apply_thinking_level_for_model, parse_thinking_levels_from_props};
        use symphony_core::domain::ThinkingLevel;

        // 1. Effort-capable template including xhigh
        let effort_props = serde_json::json!({
            "chat_template_caps": {
                "supports_reasoning_effort": true,
                "reasoning_effort_levels": ["none", "low", "medium", "high", "xhigh"]
            }
        });
        let effort_levels = parse_thinking_levels_from_props(&effort_props).unwrap();
        assert_eq!(
            effort_levels,
            vec![
                ThinkingLevel::Off,
                ThinkingLevel::Low,
                ThinkingLevel::Medium,
                ThinkingLevel::High,
                ThinkingLevel::Xhigh,
            ]
        );

        let mut body = serde_json::json!({ "model": "test" });
        apply_thinking_level_for_model(&mut body, Some(ThinkingLevel::Xhigh), Some(&effort_levels));
        assert_eq!(body["reasoning_effort"], "xhigh");
        assert!(body.get("chat_template_kwargs").is_none());
        assert!(body.get("reasoning_budget").is_none());

        // 2. Binary enable_thinking template (e.g. Qwen 3.5 / Gemma 4)
        let binary_props = serde_json::json!({
            "chat_template_caps": { "supports_reasoning_effort": false },
            "chat_template": "{% if enable_thinking %}<think>{% endif %}"
        });
        let binary_levels = parse_thinking_levels_from_props(&binary_props).unwrap();
        assert_eq!(binary_levels, vec![ThinkingLevel::Off, ThinkingLevel::On]);

        let mut bin_on = serde_json::json!({ "model": "qwen3.5" });
        apply_thinking_level_for_model(&mut bin_on, Some(ThinkingLevel::On), Some(&binary_levels));
        assert_eq!(bin_on["chat_template_kwargs"]["enable_thinking"], true);
        assert!(bin_on.get("reasoning_effort").is_none());
        assert!(bin_on.get("reasoning_budget").is_none());

        let mut bin_off = serde_json::json!({ "model": "qwen3.5" });
        apply_thinking_level_for_model(
            &mut bin_off,
            Some(ThinkingLevel::Off),
            Some(&binary_levels),
        );
        assert_eq!(bin_off["chat_template_kwargs"]["enable_thinking"], false);
        assert_eq!(bin_off["reasoning_budget"], 0);

        // 3. Non-thinking template
        let plain_props = serde_json::json!({
            "chat_template_caps": { "supports_reasoning_effort": false },
            "chat_template": "{% for m in messages %}{{ m.content }}{% endfor %}"
        });
        let plain_levels = parse_thinking_levels_from_props(&plain_props).unwrap();
        assert!(plain_levels.is_empty());

        let mut plain_body = serde_json::json!({ "model": "coder" });
        apply_thinking_level_for_model(
            &mut plain_body,
            Some(ThinkingLevel::High),
            Some(&plain_levels),
        );
        assert!(plain_body.get("chat_template_kwargs").is_none());
        assert!(plain_body.get("reasoning_effort").is_none());
        assert!(plain_body.get("reasoning_budget").is_none());
    }

    #[test]
    fn sampling_presets_and_bundled_mtp_match_catalog_families() {
        use crate::supervisor::{apply_sampling_preset, supports_bundled_mtp};
        use symphony_core::domain::ThinkingLevel;

        // Bundled MTP detection targets Qwen 4 only.
        assert!(supports_bundled_mtp(
            "qwen4-35b-a3b-ud-q4_k_xl",
            "/models/Qwen4-35B-A3B-UD-Q4_K_XL-00001-of-00002.gguf"
        ));
        assert!(!supports_bundled_mtp(
            "qwen3.8-27b-ud-q4_k_xl",
            "/models/Qwen3.8-27B-UD-Q4_K_XL.gguf"
        ));
        assert!(!supports_bundled_mtp(
            "gemma-4-26b-a4b-it-qat-ud-q4_k_xl",
            "/models/gemma-4-26B-A4B-it-qat-UD-Q4_K_XL.gguf"
        ));

        // Qwen 4 / 3.8 / 3.5 thinking mode: high entropy, presence_penalty 0.0
        let mut qwen_think = serde_json::json!({});
        apply_sampling_preset(
            &mut qwen_think,
            "qwen4-35b-a3b-ud-q4_k_xl",
            None,
            Some(ThinkingLevel::Auto),
            false,
        );
        assert_eq!(qwen_think["temperature"], 1.0);
        assert_eq!(qwen_think["top_p"], 0.95);
        assert_eq!(qwen_think["top_k"], 20);
        assert_eq!(qwen_think["min_p"], 0.0);
        assert_eq!(qwen_think["presence_penalty"], 0.0);
        assert_eq!(qwen_think["repeat_penalty"], 1.0);

        // Qwen non-thinking mode: lower temp + presence_penalty 1.5 to prevent loops
        let mut qwen_non_think = serde_json::json!({});
        apply_sampling_preset(
            &mut qwen_non_think,
            "qwen3.5-9b-ud-q4_k_xl",
            None,
            Some(ThinkingLevel::Off),
            false,
        );
        assert_eq!(qwen_non_think["temperature"], 0.7);
        assert_eq!(qwen_non_think["top_p"], 0.8);
        assert_eq!(qwen_non_think["top_k"], 20);
        assert_eq!(qwen_non_think["presence_penalty"], 1.5);

        // Explicit temperature override is honored while keeping family sampling guards
        let mut qwen_override = serde_json::json!({});
        apply_sampling_preset(
            &mut qwen_override,
            "qwen3.8-27b-ud-q4_k_xl",
            Some(0.25),
            Some(ThinkingLevel::Off),
            false,
        );
        assert_eq!(qwen_override["temperature"], 0.25);
        assert_eq!(qwen_override["presence_penalty"], 1.5);

        // Gemma 4 preset
        let mut gemma = serde_json::json!({});
        apply_sampling_preset(
            &mut gemma,
            "gemma-4-26b-a4b-it-qat-ud-q4_k_xl",
            None,
            None,
            true,
        );
        assert_eq!(gemma["temperature"], 1.0);
        assert_eq!(gemma["top_p"], 0.95);
        assert_eq!(gemma["top_k"], 64);
        assert!(gemma.get("presence_penalty").is_none());

        // Qwen 3 Coder Next preset
        let mut coder = serde_json::json!({});
        apply_sampling_preset(&mut coder, "qwen3-coder-next-ud-q4_k_xl", None, None, true);
        assert_eq!(coder["temperature"], 0.7);
        assert_eq!(coder["top_p"], 0.8);
        assert_eq!(coder["top_k"], 20);
        assert!(coder.get("presence_penalty").is_none());

        // Flint 1.1 preset
        let mut flint = serde_json::json!({});
        apply_sampling_preset(&mut flint, "flint-v1.1-ud-q4_k_xl", None, None, true);
        assert_eq!(flint["temperature"], 1.0);
        assert_eq!(flint["top_p"], 0.95);
        assert_eq!(flint["top_k"], 20);

        // Ornith 1.5 (Qwen 3.5 hybrid) and Nemotron Bolt E4B (Gemma 4) presets
        let mut ornith = serde_json::json!({});
        apply_sampling_preset(
            &mut ornith,
            "ornith-1.5-9b-q4_k_m",
            None,
            Some(ThinkingLevel::Off),
            false,
        );
        assert_eq!(ornith["temperature"], 0.7);
        assert_eq!(ornith["presence_penalty"], 1.5);

        let mut bolt = serde_json::json!({});
        apply_sampling_preset(
            &mut bolt,
            "nvidia-nemotron-3.5-bolt-e4b-ud-q4_k_xl",
            None,
            None,
            true,
        );
        assert_eq!(bolt["temperature"], 1.0);
        assert_eq!(bolt["top_k"], 64);

        // Unknown custom GGUF falls back to conservative defaults
        let mut custom_chat = serde_json::json!({});
        apply_sampling_preset(&mut custom_chat, "custom-llama-8b", None, None, false);
        assert_eq!(custom_chat["temperature"], 0.3);
        assert!(custom_chat.get("top_p").is_none());

        let mut custom_tools = serde_json::json!({});
        apply_sampling_preset(&mut custom_tools, "custom-llama-8b", None, None, true);
        assert_eq!(custom_tools["temperature"], 0.2);
    }

    #[test]
    fn reasoning_stream_bridge_and_android_prompt_formatting() {
        use crate::jni_backend::format_prompt_for_model;
        use crate::supervisor::ReasoningStreamBridge;
        use symphony_core::domain::ThinkingLevel;

        // 1. ReasoningStreamBridge wraps `reasoning_content` in `<think>...</think>` before content.
        let mut bridge = ReasoningStreamBridge::default();
        assert_eq!(bridge.push_reasoning("Step 1. "), "<think>Step 1. ");
        assert_eq!(bridge.push_reasoning("Step 2."), "Step 2.");
        assert_eq!(
            bridge.push_content("Final answer."),
            "</think>\n\nFinal answer."
        );
        assert_eq!(bridge.push_content(" More."), " More.");
        assert_eq!(bridge.finish(), None);

        // Reasoning-only stream closes cleanly on finish().
        let mut only_think = ReasoningStreamBridge::default();
        assert_eq!(only_think.push_reasoning("Thinking"), "<think>Thinking");
        assert_eq!(only_think.finish(), Some("</think>\n\n"));

        // Content-only stream passes through unchanged.
        let mut only_content = ReasoningStreamBridge::default();
        assert_eq!(only_content.push_content("Hello"), "Hello");
        assert_eq!(only_content.finish(), None);

        // 2. Android prompt formatting for Gemma 4 & Qwen thinking modes.
        let msgs = vec![
            ChatMessageInput {
                role: "system".into(),
                content: "Be concise.".into(),
            },
            ChatMessageInput {
                role: "user".into(),
                content: "Hi".into(),
            },
        ];

        let gemma_think = format_prompt_for_model(
            "gemma-4-e4b-it-qat-ud-q4_k_xl",
            &msgs,
            Some(ThinkingLevel::High),
        );
        assert!(gemma_think.contains("<|turn>system\n<|think|>\nBe concise.<turn|>"));
        assert!(gemma_think.ends_with("<|turn>model\n"));

        let gemma_off = format_prompt_for_model(
            "gemma-4-e2b-it-qat-ud-q4_k_xl",
            &msgs,
            Some(ThinkingLevel::Off),
        );
        assert!(!gemma_off.contains("<|think|>"));
        assert!(gemma_off.ends_with("<|turn>model\n<|channel>thought\n<channel|>"));

        // Default (`None` / `Auto`) without `<|think|>` also closes the empty Gemma 4 thought channel
        // so subagent turns do not emit stray `thought\n` tokens or burn decode budget.
        let gemma_default = format_prompt_for_model("gemma-4-e4b-it-qat-ud-q4_k_xl", &msgs, None);
        assert!(!gemma_default.contains("<|think|>"));
        assert!(gemma_default.ends_with("<|turn>model\n<|channel>thought\n<channel|>"));

        let qwen_off =
            format_prompt_for_model("qwen3.5-4b-ud-q4_k_xl", &msgs, Some(ThinkingLevel::Off));
        assert!(qwen_off.ends_with("<|im_start|>assistant\n<think>\n\n</think>\n\n"));

        let qwen_low =
            format_prompt_for_model("qwen3.5-4b-ud-q4_k_xl", &msgs, Some(ThinkingLevel::Low));
        assert!(qwen_low.ends_with("<|im_start|>assistant\n<think>\n"));

        // 3. Multi-turn KV-cache prefix alignment: when thinking is suppressed, Turn 2 must start
        //    with the exact `Turn 1 prompt + Turn 1 reply` prefix so llama.cpp reuses Turn 1's KV cache.
        let reply1 =
            "<tool_call name=\"read_file\">{\"path\":\"script.js\",\"start_line\":113}</tool_call>";
        let turn2_msgs = vec![
            msgs[0].clone(),
            msgs[1].clone(),
            ChatMessageInput {
                role: "assistant".into(),
                content: reply1.into(),
            },
            ChatMessageInput {
                role: "user".into(),
                content: "[Tool Result]\nFile: script.js (lines 113-210 of 399)".into(),
            },
        ];

        let gemma_t1 = format_prompt_for_model("gemma-4-e4b-it-qat-ud-q4_k_xl", &msgs, None);
        let gemma_t2 = format_prompt_for_model("gemma-4-e4b-it-qat-ud-q4_k_xl", &turn2_msgs, None);
        let expected_gemma_prefix = format!("{gemma_t1}{reply1}<turn|>\n");
        assert!(
            gemma_t2.starts_with(&expected_gemma_prefix),
            "expected Gemma 4 Turn 2 prompt to preserve Turn 1 + reply KV prefix:\nexpected prefix: {expected_gemma_prefix:?}\ngot: {gemma_t2:?}"
        );

        // If a prior assistant turn already contains `<channel|>`, do not double-prepend the empty thought block.
        let turn2_with_channel = vec![
            msgs[0].clone(),
            msgs[1].clone(),
            ChatMessageInput {
                role: "assistant".into(),
                content: "<|channel>thought\nChecked.<channel|>Done.".into(),
            },
            ChatMessageInput {
                role: "user".into(),
                content: "Thanks".into(),
            },
        ];
        let gemma_t2_chan = format_prompt_for_model(
            "gemma-4-e4b-it-qat-ud-q4_k_xl",
            &turn2_with_channel,
            Some(ThinkingLevel::Off),
        );
        assert!(
            !gemma_t2_chan.contains("<|channel>thought\n<channel|><|channel>thought"),
            "must not duplicate thought channel header: {gemma_t2_chan:?}"
        );

        let qwen_t1 =
            format_prompt_for_model("qwen3.5-4b-ud-q4_k_xl", &msgs, Some(ThinkingLevel::Off));
        let qwen_t2 = format_prompt_for_model(
            "qwen3.5-4b-ud-q4_k_xl",
            &turn2_msgs,
            Some(ThinkingLevel::Off),
        );
        let expected_qwen_prefix = format!("{qwen_t1}{reply1}<|im_end|>\n");
        assert!(
            qwen_t2.starts_with(&expected_qwen_prefix),
            "expected ChatML Turn 2 prompt to preserve Turn 1 + reply KV prefix"
        );
    }

    #[tokio::test]
    async fn android_jni_allows_gemma4_e4b_via_resident_size_budget() {
        use crate::jni_backend::{FallbackEmbeddedLlamaDriver, InProcessLlamaEngine};
        use std::sync::Arc;
        use symphony_core::domain::{CpuArch, ModelTier, OsFamily, PlatformTarget};

        let hw = HardwareProfile {
            os: OsFamily::Android,
            arch: CpuArch::Arm64,
            platform: PlatformTarget::Android,
            cpu_brand: "Snapdragon 8 Gen 3".into(),
            cpu_cores: 8,
            gpu_name: "Adreno 750".into(),
            total_ram_mb: 8_192,
            // 3,000 MB usable + 512 MB margin = 3,512 MB ceiling:
            // raw Bolt E4B disk size (4,826 MB) would fail, but resident size (3,314 MB) fits!
            usable_mem_mb: 3_000,
            discrete_vram_mb: None,
            recommended_backend: InferenceBackend::Vulkan,
            recommended_tier: ModelTier::Small,
        };
        let engine = InProcessLlamaEngine::new(
            Arc::new(FallbackEmbeddedLlamaDriver::new(
                InferenceBackend::Vulkan,
                std::time::Duration::from_millis(1),
            )),
            &hw,
        );
        let e4b = curated_gguf_catalog()
            .into_iter()
            .find(|m| m.model_id == "nvidia-nemotron-3.5-bolt-e4b-ud-q4_k_xl")
            .expect("Nemotron 3.5 Bolt E4B in catalog");
        let tmp = tempfile::tempdir().unwrap();
        let gguf_path = tmp
            .path()
            .join("NVIDIA-Nemotron-3.5-Bolt-E4B-UD-Q4_K_XL.gguf");
        std::fs::write(&gguf_path, b"GGUF\x03\x00\x00\x00").unwrap();
        let installed = InstalledModel {
            model_id: e4b.model_id,
            display_name: e4b.display_name,
            file_path: gguf_path.to_string_lossy().into_owned(),
            size_bytes: e4b.size_bytes,
            sha256: e4b.sha256,
            quantization: e4b.quantization,
            param_billions: e4b.param_billions,
            recommended_context: e4b.recommended_context,
            source_url: Some(e4b.download_url),
            bench_tok_per_sec: None,
            mmproj_path: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: None,
            installed_at: chrono::Utc::now(),
        };
        let status = engine
            .load_model(&installed, None)
            .await
            .expect("Nemotron 3.5 Bolt E4B should fit 3GB usable RAM via SSD PLE resident size");
        assert_eq!(status.state, SupervisorState::Ready);
    }

    #[test]
    fn per_goal_cancellation_isolates_concurrent_chats() {
        use symphony_core::config::{NodeConfig, SymphonyPaths};
        use symphony_core::domain::PlatformTarget;
        use symphony_core::SymphonyStore;
        use uuid::Uuid;

        let dir = tempfile::tempdir().expect("tempdir");
        let paths = SymphonyPaths::from_root(dir.path());
        paths.ensure_dirs().expect("ensure dirs");
        let store = SymphonyStore::open(&paths.db_path).expect("open store");
        let cfg = NodeConfig::default_for_local_host("Test Host", PlatformTarget::current());
        let rt = LocalInferenceRuntime::new(paths, store, cfg).expect("runtime");

        let goal_a = Uuid::new_v4();
        let goal_b = Uuid::new_v4();

        let (tok_a, guard_a) = rt.begin_goal_turn(goal_a);
        let (tok_b, guard_b) = rt.begin_goal_turn(goal_b);

        assert!(!tok_a.is_cancelled());
        assert!(!tok_b.is_cancelled());

        // Aborting goal A must cancel only goal A and leave goal B running.
        assert!(rt.abort_goal_generation(goal_a));
        assert!(tok_a.is_cancelled());
        assert!(!tok_b.is_cancelled());

        // Dropping guard A cleans up its registration.
        drop(guard_a);
        assert!(!rt.abort_goal_generation(goal_a));

        // Dropping guard B unregisters goal B as well.
        drop(guard_b);
        assert!(!rt.abort_goal_generation(goal_b));

        // Global abort_generation cancels all currently active goal turns.
        let (tok_c, _guard_c) = rt.begin_goal_turn(Uuid::new_v4());
        assert!(rt.abort_generation());
        assert!(tok_c.is_cancelled());
    }

    #[tokio::test]
    async fn concurrent_in_process_load_model_serializes_instead_of_reloading() {
        use crate::jni_backend::{EmbeddedLlamaDriver, InProcessLlamaEngine};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Arc;
        use std::time::Duration;
        use symphony_core::domain::{CpuArch, ModelTier, OsFamily, PlatformTarget};

        struct SlowLoadDriver {
            loaded: AtomicBool,
            load_count: AtomicUsize,
            unload_count: AtomicUsize,
        }

        impl EmbeddedLlamaDriver for SlowLoadDriver {
            fn backend_kind(&self) -> InferenceBackend {
                InferenceBackend::Vulkan
            }
            fn backend_description(&self) -> String {
                "SlowMock".into()
            }
            fn load_model(
                &self,
                _model: &InstalledModel,
                _context_length: u32,
                _gpu_layers: u32,
                _cpu_threads: u32,
            ) -> symphony_core::Result<()> {
                std::thread::sleep(Duration::from_millis(60));
                self.load_count.fetch_add(1, Ordering::SeqCst);
                self.loaded.store(true, Ordering::SeqCst);
                Ok(())
            }
            fn unload_model(&self) -> symphony_core::Result<()> {
                self.unload_count.fetch_add(1, Ordering::SeqCst);
                self.loaded.store(false, Ordering::SeqCst);
                Ok(())
            }
            fn abort_active_decode(&self) {}
            fn is_loaded(&self) -> bool {
                self.loaded.load(Ordering::SeqCst)
            }
            fn generate_streaming(
                &self,
                _prompt: &str,
                model_id: &str,
                _temperature: f32,
                _max_tokens: u32,
                _min_token_interval: Option<Duration>,
                _cancel: tokio_util::sync::CancellationToken,
                _on_delta: &mut (dyn FnMut(&str) + Send),
            ) -> symphony_core::Result<ChatCompletionOutput> {
                Ok(ChatCompletionOutput {
                    content: "ok".into(),
                    tokens_generated: 1,
                    tok_per_sec: 20.0,
                    model_id: model_id.to_string(),
                    ..Default::default()
                })
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let gguf = tmp.path().join("model.gguf");
        std::fs::write(&gguf, b"GGUF\x03\x00\x00\x00").unwrap();

        let driver = Arc::new(SlowLoadDriver {
            loaded: AtomicBool::new(false),
            load_count: AtomicUsize::new(0),
            unload_count: AtomicUsize::new(0),
        });
        let hw = HardwareProfile {
            os: OsFamily::Android,
            arch: CpuArch::Arm64,
            platform: PlatformTarget::Android,
            cpu_brand: "ARM64".into(),
            cpu_cores: 8,
            gpu_name: "Adreno".into(),
            total_ram_mb: 8_192,
            usable_mem_mb: 4_096,
            discrete_vram_mb: None,
            recommended_backend: InferenceBackend::Vulkan,
            recommended_tier: ModelTier::Small,
        };
        let engine = InProcessLlamaEngine::new(driver.clone(), &hw);
        let model = InstalledModel {
            model_id: "gemma-4-e2b".into(),
            display_name: "Gemma 4 E2B".into(),
            file_path: gguf.display().to_string(),
            size_bytes: 1_000_000_000,
            sha256: "cd".repeat(32),
            quantization: "Q4_K_XL".into(),
            param_billions: 2,
            recommended_context: 8_192,
            source_url: None,
            bench_tok_per_sec: None,
            mmproj_path: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: None,
            installed_at: chrono::Utc::now(),
        };

        let (r1, r2) = tokio::join!(
            engine.load_model(&model, None),
            engine.load_model(&model, None)
        );
        assert_eq!(r1.unwrap().state, SupervisorState::Ready);
        assert_eq!(r2.unwrap().state, SupervisorState::Ready);
        assert_eq!(
            driver.load_count.load(Ordering::SeqCst),
            1,
            "second concurrent load_model must reuse the ready model instead of reloading"
        );
    }

    #[tokio::test]
    async fn android_jni_scales_max_tokens_caps_threads_and_smooths_tok_per_sec() {
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
        use std::sync::Arc;
        use std::time::Duration;
        use symphony_core::domain::{
            smooth_tok_per_sec, CpuArch, InstalledModel, ModelTier, OsFamily, PlatformTarget,
        };

        assert_eq!(jni_backend::default_jni_max_tokens(Some(2_048)), 1_024);
        assert_eq!(jni_backend::default_jni_max_tokens(Some(4_096)), 2_048);
        assert_eq!(jni_backend::default_jni_max_tokens(Some(8_192)), 4_096);
        assert_eq!(jni_backend::default_jni_max_tokens(Some(16_384)), 8_192);
        assert_eq!(jni_backend::default_jni_max_tokens(Some(32_768)), 8_192);
        assert_eq!(jni_backend::default_jni_max_tokens(None), 2_048);

        struct RecordingDriver {
            loaded: AtomicBool,
            last_threads: AtomicU32,
            last_max_tokens: AtomicU32,
            next_tps_tenths: AtomicU32,
            reported_ctx: AtomicU32,
        }
        impl EmbeddedLlamaDriver for RecordingDriver {
            fn backend_kind(&self) -> InferenceBackend {
                InferenceBackend::CpuNeon
            }
            fn backend_description(&self) -> String {
                "RecordingDriver".into()
            }
            fn load_model(
                &self,
                _model: &InstalledModel,
                _context_length: u32,
                _gpu_layers: u32,
                threads: u32,
            ) -> symphony_core::Result<()> {
                self.last_threads.store(threads, Ordering::SeqCst);
                self.loaded.store(true, Ordering::SeqCst);
                Ok(())
            }
            fn unload_model(&self) -> symphony_core::Result<()> {
                self.loaded.store(false, Ordering::SeqCst);
                Ok(())
            }
            fn abort_active_decode(&self) {}
            fn is_loaded(&self) -> bool {
                self.loaded.load(Ordering::SeqCst)
            }
            fn loaded_context_length(&self) -> Option<u32> {
                let c = self.reported_ctx.load(Ordering::SeqCst);
                (c > 0).then_some(c)
            }
            fn generate_streaming(
                &self,
                _prompt: &str,
                model_id: &str,
                _temperature: f32,
                max_tokens: u32,
                _min_token_interval: Option<Duration>,
                _cancel: tokio_util::sync::CancellationToken,
                _on_delta: &mut (dyn FnMut(&str) + Send),
            ) -> symphony_core::Result<ChatCompletionOutput> {
                self.last_max_tokens.store(max_tokens, Ordering::SeqCst);
                let tps = self.next_tps_tenths.load(Ordering::SeqCst) as f32 / 10.0;
                Ok(ChatCompletionOutput {
                    content: "ok".into(),
                    tokens_generated: 32,
                    tok_per_sec: tps,
                    model_id: model_id.to_string(),
                    ..Default::default()
                })
            }
        }

        let driver = Arc::new(RecordingDriver {
            loaded: AtomicBool::new(false),
            last_threads: AtomicU32::new(0),
            last_max_tokens: AtomicU32::new(0),
            next_tps_tenths: AtomicU32::new(90), // 9.0 tok/s
            reported_ctx: AtomicU32::new(0),
        });
        let hw = HardwareProfile {
            os: OsFamily::Android,
            arch: CpuArch::Arm64,
            platform: PlatformTarget::Android,
            cpu_brand: "ARM64".into(),
            cpu_cores: 8,
            gpu_name: "Adreno".into(),
            total_ram_mb: 8_192,
            usable_mem_mb: 4_096,
            discrete_vram_mb: None,
            recommended_backend: InferenceBackend::CpuNeon,
            recommended_tier: ModelTier::Small,
        };
        let engine = InProcessLlamaEngine::new(driver.clone(), &hw);
        let model = InstalledModel {
            model_id: "gemma-4-e4b-it-qat-ud-q4_k_xl".into(),
            display_name: "Gemma 4 E4B".into(),
            file_path: "/tmp/gemma4.gguf".into(),
            size_bytes: 2_600_000_000,
            sha256: "ef".repeat(32),
            quantization: "UD-Q4_K_XL".into(),
            param_billions: 4,
            recommended_context: 32_768, // clamped to 8,192 on 8 GB Android
            source_url: None,
            bench_tok_per_sec: None,
            mmproj_path: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: None,
            installed_at: chrono::Utc::now(),
        };
        let loaded = engine.load_model(&model, None).await.unwrap();
        assert_eq!(loaded.context_length, Some(8_192));
        assert_eq!(
            driver.last_threads.load(Ordering::SeqCst),
            4,
            "Android 8-core SoC should cap requested decode threads at 4"
        );

        let msgs = [ChatMessageInput {
            role: "user".into(),
            content: "scan bugs".into(),
        }];

        // Default max_tokens scales to 4,096 for an 8,192-token 8 GB Android context.
        engine
            .stream_chat_completion_cancellable_with_thinking(
                &msgs,
                Some(0.2),
                None,
                None,
                None,
                None,
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(driver.last_max_tokens.load(Ordering::SeqCst), 4_096);
        assert!((engine.status().last_tok_per_sec.unwrap() - 9.0).abs() < 0.01);

        // Explicit caller max_tokens is honored, and a single 0.5 tok/s dip is smoothed via EMA.
        driver.next_tps_tenths.store(5, Ordering::SeqCst);
        engine
            .stream_chat_completion_cancellable_with_thinking(
                &msgs,
                Some(0.2),
                Some(2_048),
                None,
                None,
                None,
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(driver.last_max_tokens.load(Ordering::SeqCst), 2_048);
        let expected_smoothed = smooth_tok_per_sec(Some(9.0), 0.5);
        assert!(
            (engine.status().last_tok_per_sec.unwrap() - expected_smoothed).abs() < 0.01,
            "expected EMA-smoothed tok/s {expected_smoothed}, got {:?}",
            engine.status().last_tok_per_sec
        );

        // When the native driver steps down context length (e.g. NPU compiled KV limit),
        // SupervisorStatus reconciles to the actual resolved context length.
        engine.unload_model().await.unwrap();
        driver.reported_ctx.store(8_192, Ordering::SeqCst);
        let stepped = engine.load_model(&model, Some(16_384)).await.unwrap();
        assert_eq!(stepped.context_length, Some(8_192));
    }

    #[tokio::test]
    async fn android_jni_uses_native_chat_template_forwards_thought_budget_and_reports_prefill_telemetry(
    ) {
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
        use std::sync::{Arc, Mutex};
        use std::time::Duration;
        use symphony_core::domain::{
            CpuArch, InstalledModel, ModelTier, OsFamily, PlatformTarget, ThinkingLevel,
        };

        struct NativeTemplateAndBudgetDriver {
            loaded: AtomicBool,
            last_prompt: Mutex<String>,
            last_thought_budget: AtomicU32,
        }
        impl EmbeddedLlamaDriver for NativeTemplateAndBudgetDriver {
            fn backend_kind(&self) -> InferenceBackend {
                InferenceBackend::Vulkan
            }
            fn backend_description(&self) -> String {
                "NativeTemplateAndBudgetDriver".into()
            }
            fn load_model(
                &self,
                _model: &InstalledModel,
                _context_length: u32,
                _gpu_layers: u32,
                _threads: u32,
            ) -> symphony_core::Result<()> {
                self.loaded.store(true, Ordering::SeqCst);
                Ok(())
            }
            fn unload_model(&self) -> symphony_core::Result<()> {
                self.loaded.store(false, Ordering::SeqCst);
                Ok(())
            }
            fn abort_active_decode(&self) {}
            fn is_loaded(&self) -> bool {
                self.loaded.load(Ordering::SeqCst)
            }
            fn format_chat_messages(
                &self,
                model_id: &str,
                messages: &[ChatMessageInput],
                _thinking_level: Option<ThinkingLevel>,
            ) -> Option<String> {
                if model_id.contains("llama-3") {
                    let body = messages
                        .iter()
                        .map(|m| format!("[NATIVE:{}]{}", m.role, m.content.as_text_lossy()))
                        .collect::<Vec<_>>()
                        .join("\n");
                    Some(format!("<|begin_of_text|>{body}<|assistant|>"))
                } else {
                    None
                }
            }
            fn generate_streaming(
                &self,
                _prompt: &str,
                _model_id: &str,
                _temperature: f32,
                _max_tokens: u32,
                _min_token_interval: Option<Duration>,
                _cancel: tokio_util::sync::CancellationToken,
                _on_delta: &mut (dyn FnMut(&str) + Send),
            ) -> symphony_core::Result<ChatCompletionOutput> {
                unreachable!("should dispatch via generate_streaming_with_budget")
            }
            fn generate_streaming_with_budget(
                &self,
                prompt: &str,
                model_id: &str,
                _temperature: f32,
                _max_tokens: u32,
                thought_budget_tokens: Option<u32>,
                _min_token_interval: Option<Duration>,
                _cancel: tokio_util::sync::CancellationToken,
                on_delta: &mut (dyn FnMut(&str) + Send),
            ) -> symphony_core::Result<ChatCompletionOutput> {
                *self.last_prompt.lock().unwrap() = prompt.to_string();
                self.last_thought_budget
                    .store(thought_budget_tokens.unwrap_or(0), Ordering::SeqCst);
                on_delta("Checked OK");
                Ok(ChatCompletionOutput {
                    content: "Checked OK".into(),
                    tokens_generated: 42,
                    tok_per_sec: 5.5,
                    model_id: model_id.to_string(),
                    prompt_tokens: Some(1_234),
                    cached_prompt_tokens: None,
                    prefill_ms: Some(14_500),
                    truncated: true,
                })
            }
        }

        let driver = Arc::new(NativeTemplateAndBudgetDriver {
            loaded: AtomicBool::new(false),
            last_prompt: Mutex::new(String::new()),
            last_thought_budget: AtomicU32::new(0),
        });
        let hw = HardwareProfile {
            os: OsFamily::Android,
            arch: CpuArch::Arm64,
            platform: PlatformTarget::Android,
            cpu_brand: "ARM64".into(),
            cpu_cores: 8,
            gpu_name: "Adreno".into(),
            total_ram_mb: 8_192,
            usable_mem_mb: 4_096,
            discrete_vram_mb: None,
            recommended_backend: InferenceBackend::Vulkan,
            recommended_tier: ModelTier::Small,
        };
        let engine = InProcessLlamaEngine::new(driver.clone(), &hw);
        let tmp = tempfile::tempdir().unwrap();
        let gguf = tmp.path().join("llama3.gguf");
        std::fs::write(&gguf, b"GGUF\x03\x00\x00\x00").unwrap();
        let model = InstalledModel {
            model_id: "llama-3.2-3b-instruct".into(),
            display_name: "Llama 3.2 3B".into(),
            file_path: gguf.display().to_string(),
            size_bytes: 2_000_000_000,
            sha256: "ef".repeat(32),
            quantization: "Q4_K_M".into(),
            param_billions: 3,
            recommended_context: 8_192,
            source_url: None,
            bench_tok_per_sec: None,
            mmproj_path: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: None,
            installed_at: chrono::Utc::now(),
        };
        engine.load_model(&model, None).await.unwrap();

        let msgs = vec![
            ChatMessageInput::text("system", "Be concise."),
            ChatMessageInput::text("user", "Check bounds."),
        ];
        let out = engine
            .stream_chat_completion_cancellable_with_options(
                &msgs,
                Some(0.2),
                Some(512),
                Some(ThinkingLevel::Off),
                Some(384),
                None,
                None,
                None,
                |_| {},
            )
            .await
            .unwrap();

        assert!(driver
            .last_prompt
            .lock()
            .unwrap()
            .starts_with("<|begin_of_text|>[NATIVE:system]Be concise."));
        assert_eq!(driver.last_thought_budget.load(Ordering::SeqCst), 384);
        assert_eq!(out.prompt_tokens, Some(1_234));
        assert_eq!(out.prefill_ms, Some(14_500));
        assert!(out.truncated);

        // When no explicit `thought_budget_tokens` is provided, `ThinkingLevel::Low` derives its
        // default reasoning budget (512 tokens) for Android JNI decode.
        engine
            .stream_chat_completion_cancellable_with_options(
                &msgs,
                Some(0.2),
                Some(512),
                Some(ThinkingLevel::Low),
                None,
                Some(false),
                None,
                None,
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(driver.last_thought_budget.load(Ordering::SeqCst), 512);
    }

    #[tokio::test]
    async fn load_model_if_unloaded_does_not_replace_concurrent_explicit_load() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let model_a_path = tmp.path().join("model-a.gguf");
        let model_b_path = tmp.path().join("model-b.gguf");
        std::fs::write(&model_a_path, b"GGUF-a").unwrap();
        std::fs::write(&model_b_path, b"GGUF-b").unwrap();

        let fake_server_script = tmp.path().join("slow-mock-llama-server.sh");
        let script_body = r#"#!/usr/bin/env python3
import http.server, sys, time

port = 8080
args = sys.argv[1:]
for i, a in enumerate(args):
    if a == "--port" and i + 1 < len(args):
        port = int(args[i + 1])

# Simulate non-trivial startup so a racing background warm-up parks on load_lock.
time.sleep(0.25)

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args):
        pass
    def do_GET(self):
        if self.path == "/health":
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(b'{"status":"ok"}')
        else:
            self.send_response(404)
            self.end_headers()

http.server.HTTPServer(("127.0.0.1", port), Handler).serve_forever()
"#;
        std::fs::write(&fake_server_script, script_body).unwrap();
        let mut perms = std::fs::metadata(&fake_server_script)
            .unwrap()
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_server_script, perms).unwrap();

        let make_model = |id: &str, path: &std::path::Path| InstalledModel {
            model_id: id.into(),
            display_name: id.into(),
            file_path: path.display().to_string(),
            size_bytes: 6,
            sha256: "00".repeat(32),
            quantization: "Q4_K_M".into(),
            param_billions: 7,
            recommended_context: 8_192,
            source_url: None,
            bench_tok_per_sec: None,
            mmproj_path: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: None,
            installed_at: chrono::Utc::now(),
        };

        let model_a = make_model("preferred-q4", &model_a_path);
        let model_b = make_model("automation-q5", &model_b_path);
        let sup = LlamaServerSupervisor::new(InferenceBackend::Metal).unwrap();

        let sup_explicit = sup.clone();
        let script_explicit = fake_server_script.clone();
        let model_b_clone = model_b.clone();
        let explicit_task = tokio::spawn(async move {
            sup_explicit
                .load_model(
                    &script_explicit,
                    InferenceBackend::Metal,
                    &model_b_clone,
                    None,
                )
                .await
        });

        // Wait until the explicit load has entered Starting and holds load_lock.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while sup.status_snapshot_sync().state != SupervisorState::Starting {
            assert!(
                std::time::Instant::now() < deadline,
                "explicit load never entered Starting state"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        // Concurrently invoke the non-destructive warm-up path for a different preferred model.
        let warm_status = sup
            .load_model_if_unloaded(
                &fake_server_script,
                InferenceBackend::Metal,
                &model_a,
                None,
                None,
            )
            .await
            .expect("load_model_if_unloaded succeeds by reusing ready model");

        let explicit_status = explicit_task
            .await
            .expect("explicit task joined")
            .expect("explicit load succeeds");

        assert_eq!(explicit_status.state, SupervisorState::Ready);
        assert_eq!(
            explicit_status.loaded_model_id.as_deref(),
            Some("automation-q5")
        );
        assert_eq!(
            warm_status.loaded_model_id.as_deref(),
            Some("automation-q5"),
            "background warm-up must reuse the ready automation model instead of replacing it"
        );
        assert_eq!(
            warm_status.pid, explicit_status.pid,
            "automation llama-server process must not be killed and respawned"
        );
        assert_eq!(warm_status.endpoint, explicit_status.endpoint);

        let _ = sup.unload_model().await;
    }
}
