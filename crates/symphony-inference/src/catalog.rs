use serde::{Deserialize, Serialize};
use symphony_core::domain::{HardwareFitBadge, ModelCatalogEntry, ModelShardSpec, ThinkingLevel};

pub use crate::mlx_catalog::curated_macos_mlx_catalog;

fn binary_thinking_levels() -> Option<Vec<ThinkingLevel>> {
    Some(vec![ThinkingLevel::Off, ThinkingLevel::On])
}

/// Enriched catalog entry with host-specific hardware compatibility and installation state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogModelView {
    pub entry: ModelCatalogEntry,
    pub fit_badge: HardwareFitBadge,
    pub is_installed: bool,
    #[serde(default)]
    pub lan_peers: Vec<String>,
}

/// Built-in curated catalog for the active host platform:
/// - On Android (`arm64-v8a`), serves verified `.litertlm` models from Hugging Face `litert-community`
///   for Google LiteRT-LM (`NPU -> GPU -> CPU/XNNPACK` acceleration).
/// - On macOS (`arm64`), serves verified MLX 4-bit bundles from `mlx-community` for the native
///   `symphony-mlx-server` (`mlx-swift-lm`) sidecar.
/// - On Linux / other desktop targets, serves verified GGUF models spanning Small (2B–4B), Medium
///   (9B–12B), Large (26B–35B), and Workstation (80B MoE) tiers (`PLAN.md` §7).
pub fn curated_gguf_catalog() -> Vec<ModelCatalogEntry> {
    #[cfg(target_os = "android")]
    {
        curated_android_litert_catalog()
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        curated_macos_mlx_catalog()
    }
    #[cfg(not(any(
        target_os = "android",
        all(target_os = "macos", target_arch = "aarch64")
    )))]
    curated_desktop_gguf_catalog()
}

/// Curated `.litertlm` models for Android LiteRT-LM with verified Hugging Face LFS SHA-256 digests.
pub fn curated_android_litert_catalog() -> Vec<ModelCatalogEntry> {
    vec![
        ModelCatalogEntry {
            model_id: "qwen3-0.6b-litert".to_string(),
            display_name: "Qwen 3 0.6B (LiteRT-LM)".to_string(),
            quantization: "LiteRT-LM".to_string(),
            param_billions: 1,
            size_bytes: 613_722_264,
            sha256: "c5f39b4191926786c3e6668b62af4d6eb15248dfc7a5348252a9b406f33f2108".to_string(),
            recommended_context: 4_096,
            download_url: "https://huggingface.co/litert-community/Qwen3-0.6B/resolve/main/Qwen3-0.6B.litertlm".to_string(),
            resident_size_bytes: None,
            primary_filename: Some("qwen3-0.6b-litert.litertlm".to_string()),
            extra_shards: Vec::new(),
            mmproj: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: binary_thinking_levels(),
            is_directory_bundle: false,
        },
        ModelCatalogEntry {
            model_id: "qwen3-1.7b-litert".to_string(),
            display_name: "Qwen 3 1.7B (LiteRT-LM)".to_string(),
            quantization: "INT4-LiteRT".to_string(),
            param_billions: 2,
            size_bytes: 977_184_032,
            sha256: "2a72330b504a6596d53a2c00923c57173b10f1b83e6a541213ffec08d1fc5de8".to_string(),
            recommended_context: 4_096,
            download_url: "https://huggingface.co/litert-community/Qwen3-1.7B/resolve/main/Qwen3-1.7B_dynamic_wi4b32_afp32.litertlm".to_string(),
            resident_size_bytes: None,
            primary_filename: Some("qwen3-1.7b-litert.litertlm".to_string()),
            extra_shards: Vec::new(),
            mmproj: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: binary_thinking_levels(),
            is_directory_bundle: false,
        },
        ModelCatalogEntry {
            model_id: "gemma-4-e2b-it-litert".to_string(),
            display_name: "Gemma 4 E2B Instruct (LiteRT-LM)".to_string(),
            quantization: "LiteRT-LM".to_string(),
            param_billions: 2,
            size_bytes: 2_481_831_936,
            sha256: "3bbd6af6e175fec302cf1a0ebbbf13a0dd15a446215e20abec980042d9f27415".to_string(),
            recommended_context: 8_192,
            download_url: "https://huggingface.co/litert-community/gemma-4-E2B-it-litert-lm/resolve/main/gemma-4-E2B-it.litertlm".to_string(),
            resident_size_bytes: Some(1_600_000_000),
            primary_filename: Some("gemma-4-e2b-it-litert.litertlm".to_string()),
            extra_shards: Vec::new(),
            mmproj: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: binary_thinking_levels(),
            is_directory_bundle: false,
        },
        ModelCatalogEntry {
            model_id: "gemma-4-e4b-it-litert".to_string(),
            display_name: "Gemma 4 E4B Instruct (LiteRT-LM)".to_string(),
            quantization: "LiteRT-LM".to_string(),
            param_billions: 4,
            size_bytes: 3_486_040_064,
            sha256: "5fe10535721076d52470ace26f54952b1648fbbaf5e56f707e5432a74dc5bd1d".to_string(),
            recommended_context: 8_192,
            download_url: "https://huggingface.co/litert-community/gemma-4-E4B-it-litert-lm/resolve/main/gemma-4-E4B-it.litertlm".to_string(),
            resident_size_bytes: Some(2_500_000_000),
            primary_filename: Some("gemma-4-e4b-it-litert.litertlm".to_string()),
            extra_shards: Vec::new(),
            mmproj: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: binary_thinking_levels(),
            is_directory_bundle: false,
        },
        ModelCatalogEntry {
            model_id: "phi-4-mini-instruct-litert".to_string(),
            display_name: "Phi-4 Mini Instruct (LiteRT-LM)".to_string(),
            quantization: "Q8-LiteRT".to_string(),
            param_billions: 4,
            size_bytes: 3_910_090_752,
            sha256: "7764d4deb53800578307be33039476b38a6c370fff71bedb3c0552563e23ab02".to_string(),
            recommended_context: 4_096,
            download_url: "https://huggingface.co/litert-community/Phi-4-mini-instruct/resolve/main/Phi-4-mini-instruct_multi-prefill-seq_q8_ekv4096.litertlm".to_string(),
            resident_size_bytes: Some(3_000_000_000),
            primary_filename: Some("phi-4-mini-instruct-litert.litertlm".to_string()),
            extra_shards: Vec::new(),
            mmproj: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: None,
            is_directory_bundle: false,
        },
    ]
}

pub fn curated_desktop_gguf_catalog() -> Vec<ModelCatalogEntry> {
    vec![
        ModelCatalogEntry {
            model_id: "qwen3.5-2b-ud-q4_k_xl".to_string(),
            display_name: "Qwen 3.5 2B".to_string(),
            quantization: "UD-Q4_K_XL".to_string(),
            param_billions: 2,
            size_bytes: 1_339_752_704,
            sha256: "0af96165ea615bea39a04118d63f0b6d35908aea850ee4a51aa6151d851b8b35".to_string(),
            recommended_context: 32_768,
            download_url: "https://huggingface.co/unsloth/Qwen3.5-2B-GGUF/resolve/main/Qwen3.5-2B-UD-Q4_K_XL.gguf".to_string(),
            resident_size_bytes: None,
            primary_filename: None,
            extra_shards: Vec::new(),
            mmproj: Some(ModelShardSpec {
                filename: "qwen3.5-2b-ud-q4_k_xl-mmproj.gguf".to_string(),
                size_bytes: 668_227_264,
                sha256: "7035e9cb8d7c6a9681d07eef9a364783e86ea4cd73faab2eabb4f43a101830c7".to_string(),
                download_url: "https://huggingface.co/unsloth/Qwen3.5-2B-GGUF/resolve/main/mmproj-F16.gguf".to_string(),
            }),
            supports_vision: true,
            supports_audio: false,
            thinking_levels: binary_thinking_levels(),
            is_directory_bundle: false,
        },
        ModelCatalogEntry {
            model_id: "gemma-4-e2b-it-qat-ud-q4_k_xl".to_string(),
            display_name: "Gemma 4 E2B Instruct (SSD PLE)".to_string(),
            quantization: "UD-Q4_K_XL".to_string(),
            param_billions: 2,
            size_bytes: 2_620_370_976,
            sha256: "e531007218dfab990486a5de7676a6932d6ea8dea233d1f698d7c21cf8a16889".to_string(),
            recommended_context: 32_768,
            download_url: "https://huggingface.co/unsloth/gemma-4-E2B-it-qat-GGUF/resolve/main/gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf".to_string(),
            // 1,321,205,760-byte `per_layer_token_embd.weight` table streams lazily via CPU/mmap.
            resident_size_bytes: Some(1_299_165_216),
            primary_filename: None,
            extra_shards: Vec::new(),
            mmproj: Some(ModelShardSpec {
                filename: "gemma-4-e2b-it-qat-ud-q4_k_xl-mmproj.gguf".to_string(),
                size_bytes: 985_654_080,
                sha256: "13c8966d1635d02e6727f27402880614906fa291850c07feda18dbcddf2291b6".to_string(),
                download_url: "https://huggingface.co/unsloth/gemma-4-E2B-it-qat-GGUF/resolve/main/mmproj-F16.gguf".to_string(),
            }),
            supports_vision: true,
            supports_audio: true,
            thinking_levels: binary_thinking_levels(),
            is_directory_bundle: false,
        },
        ModelCatalogEntry {
            model_id: "qwen3.5-4b-ud-q4_k_xl".to_string(),
            display_name: "Qwen 3.5 4B".to_string(),
            quantization: "UD-Q4_K_XL".to_string(),
            param_billions: 4,
            size_bytes: 2_912_109_728,
            sha256: "b252c5610a42ca82d20fe2a12813e9d069eed89292907e26c783eeb0bc961bc7".to_string(),
            recommended_context: 32_768,
            download_url: "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/main/Qwen3.5-4B-UD-Q4_K_XL.gguf".to_string(),
            resident_size_bytes: None,
            primary_filename: None,
            extra_shards: Vec::new(),
            mmproj: Some(ModelShardSpec {
                filename: "qwen3.5-4b-ud-q4_k_xl-mmproj.gguf".to_string(),
                size_bytes: 672_423_616,
                sha256: "cd88edcf8d031894960bb0c9c5b9b7e1fea6ebee02b9f7ce925a00d12891f864".to_string(),
                download_url: "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/main/mmproj-F16.gguf".to_string(),
            }),
            supports_vision: true,
            supports_audio: false,
            thinking_levels: binary_thinking_levels(),
            is_directory_bundle: false,
        },
        ModelCatalogEntry {
            model_id: "gemma-4-e4b-it-qat-ud-q4_k_xl".to_string(),
            display_name: "Gemma 4 E4B Instruct (SSD PLE)".to_string(),
            quantization: "UD-Q4_K_XL".to_string(),
            param_billions: 4,
            size_bytes: 4_215_695_776,
            sha256: "df0fd4ee07072c607c29a0a1cb4f98918426cca12f45a2776bdd6ee6d09a4de3".to_string(),
            recommended_context: 32_768,
            download_url: "https://huggingface.co/unsloth/gemma-4-E4B-it-qat-GGUF/resolve/main/gemma-4-E4B-it-qat-UD-Q4_K_XL.gguf".to_string(),
            // 1,585,446,912-byte `per_layer_token_embd.weight` table streams lazily via CPU/mmap.
            resident_size_bytes: Some(2_630_248_864),
            primary_filename: None,
            extra_shards: Vec::new(),
            mmproj: Some(ModelShardSpec {
                filename: "gemma-4-e4b-it-qat-ud-q4_k_xl-mmproj.gguf".to_string(),
                size_bytes: 990_372_672,
                sha256: "6a255159ee4b01b304f633a57f017dd7d5a69d30fff52abb2614bf0813cef034".to_string(),
                download_url: "https://huggingface.co/unsloth/gemma-4-E4B-it-qat-GGUF/resolve/main/mmproj-F16.gguf".to_string(),
            }),
            supports_vision: true,
            supports_audio: true,
            thinking_levels: binary_thinking_levels(),
            is_directory_bundle: false,
        },
        ModelCatalogEntry {
            model_id: "qwen3.5-9b-ud-q4_k_xl".to_string(),
            display_name: "Qwen 3.5 9B".to_string(),
            quantization: "UD-Q4_K_XL".to_string(),
            param_billions: 9,
            size_bytes: 5_966_095_584,
            sha256: "6f5d30666c2d8ae16a306e616d95341dcf3cc46810df84d7e6f5a7d1e4c1b293".to_string(),
            recommended_context: 32_768,
            download_url: "https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/main/Qwen3.5-9B-UD-Q4_K_XL.gguf".to_string(),
            resident_size_bytes: None,
            primary_filename: None,
            extra_shards: Vec::new(),
            mmproj: Some(ModelShardSpec {
                filename: "qwen3.5-9b-ud-q4_k_xl-mmproj.gguf".to_string(),
                size_bytes: 918_166_080,
                sha256: "f70dc3509053962b0d0d3ee8a7eacebf5d60aa560cad78254ae8698516ae029f".to_string(),
                download_url: "https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/main/mmproj-F16.gguf".to_string(),
            }),
            supports_vision: true,
            supports_audio: false,
            thinking_levels: binary_thinking_levels(),
            is_directory_bundle: false,
        },
        ModelCatalogEntry {
            model_id: "gemma-4-12b-it-qat-ud-q4_k_xl".to_string(),
            display_name: "Gemma 4 12B Instruct (QAT)".to_string(),
            quantization: "UD-Q4_K_XL".to_string(),
            param_billions: 12,
            size_bytes: 6_716_356_800,
            sha256: "90fd44e29e0d7cffeb0fd00dc73cfdab9ed0b0e95306ecf7821ea634c940c370".to_string(),
            recommended_context: 32_768,
            download_url: "https://huggingface.co/unsloth/gemma-4-12B-it-qat-GGUF/resolve/main/gemma-4-12B-it-qat-UD-Q4_K_XL.gguf".to_string(),
            resident_size_bytes: None,
            primary_filename: None,
            extra_shards: Vec::new(),
            mmproj: Some(ModelShardSpec {
                filename: "gemma-4-12b-it-qat-ud-q4_k_xl-mmproj.gguf".to_string(),
                size_bytes: 175_115_840,
                sha256: "ecc4e93128da8363b7dbf2193eab98cf1142353f52ceaa0c95c0872997aaadd3".to_string(),
                download_url: "https://huggingface.co/unsloth/gemma-4-12B-it-qat-GGUF/resolve/main/mmproj-F16.gguf".to_string(),
            }),
            supports_vision: true,
            supports_audio: false,
            thinking_levels: binary_thinking_levels(),
            is_directory_bundle: false,
        },
        ModelCatalogEntry {
            model_id: "gemma-4-26b-a4b-it-qat-ud-q4_k_xl".to_string(),
            display_name: "Gemma 4 26B-A4B Instruct (QAT)".to_string(),
            quantization: "UD-Q4_K_XL".to_string(),
            param_billions: 26,
            size_bytes: 14_249_047_104,
            sha256: "a7c5bc715f5ff8e99a3e8901ce7d2b42b402c669bf24f7c5250747633d0f5891".to_string(),
            recommended_context: 65_536,
            download_url: "https://huggingface.co/unsloth/gemma-4-26B-A4B-it-qat-GGUF/resolve/main/gemma-4-26B-A4B-it-qat-UD-Q4_K_XL.gguf".to_string(),
            resident_size_bytes: None,
            primary_filename: None,
            extra_shards: Vec::new(),
            mmproj: Some(ModelShardSpec {
                filename: "gemma-4-26b-a4b-it-qat-ud-q4_k_xl-mmproj.gguf".to_string(),
                size_bytes: 1_193_058_784,
                sha256: "d00f211a7d4f7fb19bd9b75d8e9342eccffb5920b08fd9562167560fdfcc5dd1".to_string(),
                download_url: "https://huggingface.co/unsloth/gemma-4-26B-A4B-it-qat-GGUF/resolve/main/mmproj-F16.gguf".to_string(),
            }),
            supports_vision: true,
            supports_audio: false,
            thinking_levels: binary_thinking_levels(),
            is_directory_bundle: false,
        },
        ModelCatalogEntry {
            model_id: "qwen3.8-27b-ud-q4_k_xl".to_string(),
            display_name: "Qwen 3.8 27B".to_string(),
            quantization: "UD-Q4_K_XL".to_string(),
            param_billions: 27,
            size_bytes: 17_659_407_264,
            sha256: "2a5f3565f39cf885103da591182c1266da64745737b42b452fd3e675369f1211".to_string(),
            recommended_context: 65_536,
            download_url: "https://huggingface.co/unsloth/Qwen3.8-27B-GGUF/resolve/main/Qwen3.8-27B-UD-Q4_K_XL.gguf".to_string(),
            resident_size_bytes: None,
            primary_filename: None,
            extra_shards: Vec::new(),
            mmproj: Some(ModelShardSpec {
                filename: "qwen3.8-27b-ud-q4_k_xl-mmproj.gguf".to_string(),
                size_bytes: 927_607_488,
                sha256: "cbb841a9ee0636b2ec172f5bb8df2ea8dfeb01e90fe7c6126581d662a0b4e43e".to_string(),
                download_url: "https://huggingface.co/unsloth/Qwen3.8-27B-GGUF/resolve/main/mmproj-F16.gguf".to_string(),
            }),
            supports_vision: true,
            supports_audio: false,
            thinking_levels: binary_thinking_levels(),
            is_directory_bundle: false,
        },
        ModelCatalogEntry {
            model_id: "qwen4-35b-a3b-ud-q4_k_xl".to_string(),
            display_name: "Qwen 4 35B-A3B (SSD Engram)".to_string(),
            quantization: "UD-Q4_K_XL".to_string(),
            param_billions: 35,
            size_bytes: 24_719_106_144 + 11_520_258_240,
            sha256: "df7f699db92f4950ec820c89925eb40d912ea6a4c3f0388610b37ffe8a9421e6".to_string(),
            recommended_context: 65_536,
            download_url: "https://huggingface.co/unsloth/Qwen4-35B-A3B-GGUF/resolve/main/UD-Q4_K_XL/Qwen4-35B-A3B-UD-Q4_K_XL-00001-of-00002.gguf".to_string(),
            resident_size_bytes: Some(24_719_106_144),
            primary_filename: Some("Qwen4-35B-A3B-UD-Q4_K_XL-00001-of-00002.gguf".to_string()),
            extra_shards: vec![ModelShardSpec {
                filename: "Qwen4-35B-A3B-UD-Q4_K_XL-00002-of-00002.gguf".to_string(),
                size_bytes: 11_520_258_240,
                sha256: "419b93856e79a6f2338160d98d3b6b75042c57786af92c3010405b7b808dc4b4".to_string(),
                download_url: "https://huggingface.co/unsloth/Qwen4-35B-A3B-GGUF/resolve/main/UD-Q4_K_XL/Qwen4-35B-A3B-UD-Q4_K_XL-00002-of-00002.gguf".to_string(),
            }],
            mmproj: Some(ModelShardSpec {
                filename: "qwen4-35b-a3b-ud-q4_k_xl-mmproj.gguf".to_string(),
                size_bytes: 899_283_200,
                sha256: "3805de49141d2695d7d399ec67766b9f9d9b5f7b00050c1f3e78b3793be77ac6".to_string(),
                download_url: "https://huggingface.co/unsloth/Qwen4-35B-A3B-GGUF/resolve/main/mmproj-F16.gguf".to_string(),
            }),
            supports_vision: true,
            supports_audio: false,
            thinking_levels: binary_thinking_levels(),
            is_directory_bundle: false,
        },
        ModelCatalogEntry {
            model_id: "qwen3-coder-next-ud-q4_k_xl".to_string(),
            display_name: "Qwen 3 Coder Next 80B-A3B".to_string(),
            quantization: "UD-Q4_K_XL".to_string(),
            param_billions: 80,
            size_bytes: 49_608_478_720,
            sha256: "4bb93f0a0221ef4ff963ca9094df629c8dfdfabc3b4fdd85c1a2e4c0624fce36".to_string(),
            recommended_context: 65_536,
            download_url: "https://huggingface.co/unsloth/Qwen3-Coder-Next-GGUF/resolve/main/Qwen3-Coder-Next-UD-Q4_K_XL.gguf".to_string(),
            resident_size_bytes: None,
            primary_filename: None,
            extra_shards: Vec::new(),
            mmproj: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: Some(Vec::new()),
            is_directory_bundle: false,
        },
    ]
}

pub fn find_catalog_entry(model_id: &str) -> Option<ModelCatalogEntry> {
    curated_gguf_catalog()
        .into_iter()
        .chain(curated_macos_mlx_catalog())
        .chain(curated_desktop_gguf_catalog())
        .chain(curated_android_litert_catalog())
        .find(|m| m.model_id == model_id)
}
