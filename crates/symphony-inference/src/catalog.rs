use serde::{Deserialize, Serialize};
#[cfg(not(target_os = "android"))]
use symphony_core::domain::ModelShardSpec;
use symphony_core::domain::{
    CustomCatalogEntry, HardwareFitBadge, ModelCatalogEntry, ThinkingLevel,
};

fn binary_thinking_levels() -> Option<Vec<ThinkingLevel>> {
    Some(vec![ThinkingLevel::Off, ThinkingLevel::On])
}

#[cfg(not(target_os = "android"))]
fn effort_thinking_levels() -> Option<Vec<ThinkingLevel>> {
    Some(vec![
        ThinkingLevel::Low,
        ThinkingLevel::Medium,
        ThinkingLevel::High,
    ])
}

#[cfg(not(target_os = "android"))]
fn effort_xhigh_thinking_levels() -> Option<Vec<ThinkingLevel>> {
    Some(vec![
        ThinkingLevel::Low,
        ThinkingLevel::Medium,
        ThinkingLevel::High,
        ThinkingLevel::Xhigh,
    ])
}

#[cfg(not(target_os = "android"))]
fn inkling_thinking_levels() -> Option<Vec<ThinkingLevel>> {
    Some(vec![
        ThinkingLevel::Off,
        ThinkingLevel::Minimal,
        ThinkingLevel::Low,
        ThinkingLevel::Medium,
        ThinkingLevel::High,
        ThinkingLevel::Xhigh,
    ])
}

/// Enriched catalog entry with host-specific hardware compatibility and installation state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogModelView {
    pub entry: ModelCatalogEntry,
    pub fit_badge: HardwareFitBadge,
    pub is_installed: bool,
    #[serde(default)]
    pub lan_peers: Vec<String>,
    /// Host-computed effective context window (in tokens) when loaded on this device.
    #[serde(default)]
    pub effective_context: Option<u32>,
}

/// Enriched mesh-synced custom catalog entry with host-specific compatibility and LAN state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomCatalogModelView {
    pub entry: CustomCatalogEntry,
    pub fit_badge: HardwareFitBadge,
    pub is_installed: bool,
    pub is_compatible: bool,
    #[serde(default)]
    pub lan_peers: Vec<String>,
}

/// Built-in curated catalog for the active host platform:
/// - On Android (`arm64-v8a`), serves verified `.litertlm` models from Hugging Face `litert-community`
///   for Google LiteRT-LM (`NPU -> GPU -> CPU/XNNPACK` acceleration).
/// - On desktop (`macOS` / `Linux`), serves verified GGUF models spanning Small (2B–4B), Medium
///   (9B–21B), Large (24B–35B), and Workstation (80B–120B MoE) tiers (`PLAN.md` §7).
pub fn curated_gguf_catalog() -> Vec<ModelCatalogEntry> {
    #[cfg(target_os = "android")]
    {
        return curated_android_litert_catalog();
    }
    #[cfg(not(target_os = "android"))]
    curated_desktop_gguf_catalog()
}

/// Curated `.litertlm` models for Android LiteRT-LM with verified Hugging Face LFS SHA-256 digests.
pub fn curated_android_litert_catalog() -> Vec<ModelCatalogEntry> {
    vec![
        ModelCatalogEntry {
            model_id: "qwen3.5-0.8b-litert".to_string(),
            display_name: "Qwen 3.5 0.8B (LiteRT-LM)".to_string(),
            quantization: "INT8-LiteRT".to_string(),
            param_billions: 1,
            size_bytes: 964_657_152,
            sha256: "d6702088983b3a997db5299558a37d2fd924a94daf2b09bd42c4e618c6f694a4".to_string(),
            recommended_context: 4_096,
            download_url: "https://huggingface.co/litert-community/Qwen3.5-0.8B/resolve/main/Qwen3.5-0.8B_int8.litertlm".to_string(),
            resident_size_bytes: None,
            primary_filename: Some("qwen3.5-0.8b-litert.litertlm".to_string()),
            extra_shards: Vec::new(),
            mmproj: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: binary_thinking_levels(),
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
        },
        ModelCatalogEntry {
            model_id: "qwen3.5-4b-litert".to_string(),
            display_name: "Qwen 3.5 4B (LiteRT-LM)".to_string(),
            quantization: "INT4-LiteRT".to_string(),
            param_billions: 4,
            size_bytes: 2_754_166_784,
            sha256: "878e5d1926ecc4930e24c62de43a7038edeeb0c57446231086b139892984a5fd".to_string(),
            recommended_context: 4_096,
            download_url: "https://huggingface.co/litert-community/Qwen3.5-4B/resolve/main/Qwen3.5-4B_mixed_int4.litertlm".to_string(),
            resident_size_bytes: None,
            primary_filename: Some("qwen3.5-4b-litert.litertlm".to_string()),
            extra_shards: Vec::new(),
            mmproj: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: binary_thinking_levels(),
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
        },
        ModelCatalogEntry {
            model_id: "qwen3.5-9b-litert".to_string(),
            display_name: "Qwen 3.5 9B (LiteRT-LM)".to_string(),
            quantization: "INT4-LiteRT".to_string(),
            param_billions: 9,
            size_bytes: 6_060_425_216,
            sha256: "52261a4bf8bf8f5a9da2a55373868da7c89fa083911ea571c71744a5d88222c4".to_string(),
            recommended_context: 4_096,
            download_url: "https://huggingface.co/litert-community/Qwen3.5-9B/resolve/main/Qwen3.5-9B_mixed_int4.litertlm".to_string(),
            resident_size_bytes: None,
            primary_filename: Some("qwen3.5-9b-litert.litertlm".to_string()),
            extra_shards: Vec::new(),
            mmproj: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: binary_thinking_levels(),
        },
        ModelCatalogEntry {
            model_id: "gemma-4-12b-it-litert".to_string(),
            display_name: "Gemma 4 12B Instruct (LiteRT-LM)".to_string(),
            quantization: "LiteRT-LM".to_string(),
            param_billions: 12,
            size_bytes: 6_883_278_368,
            sha256: "58fd31b778ca2c21c80d634fb34fc5a89d11d563a38dfd3cbf1b40dbf252a8b6".to_string(),
            recommended_context: 8_192,
            download_url: "https://huggingface.co/litert-community/gemma-4-12B-it-litert-lm/resolve/main/gemma-4-12B-it.litertlm".to_string(),
            resident_size_bytes: None,
            primary_filename: Some("gemma-4-12b-it-litert.litertlm".to_string()),
            extra_shards: Vec::new(),
            mmproj: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: binary_thinking_levels(),
        },
        ModelCatalogEntry {
            model_id: "qwen3.8-27b-litert".to_string(),
            display_name: "Qwen 3.8 27B (LiteRT-LM)".to_string(),
            quantization: "INT4-LiteRT".to_string(),
            param_billions: 27,
            size_bytes: 15_169_077_248,
            sha256: "94867fc29ccf3e1fe422ddede11f6c858ec063af181ce59251fc602c3e99ded6".to_string(),
            recommended_context: 32_768,
            download_url: "https://huggingface.co/litert-community/Qwen3.8-27B/resolve/main/Qwen3.8-27B_wi4b32_32k.litertlm".to_string(),
            resident_size_bytes: None,
            primary_filename: Some("qwen3.8-27b-litert.litertlm".to_string()),
            extra_shards: Vec::new(),
            mmproj: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: binary_thinking_levels(),
        },
        ModelCatalogEntry {
            model_id: "gemma-4-26b-a4b-it-litert".to_string(),
            display_name: "Gemma 4 26B-A4B Instruct (LiteRT-LM)".to_string(),
            quantization: "LiteRT-LM".to_string(),
            param_billions: 26,
            size_bytes: 16_906_960_896,
            sha256: "458a7fef09df6f761e8319d6114db2993f0d858b5adc536b93bf8b51a597bc7e".to_string(),
            recommended_context: 8_192,
            download_url: "https://huggingface.co/litert-community/gemma-4-26B-A4B-it-litert-lm/resolve/main/gemma-4-26B-A4B-it.litertlm".to_string(),
            resident_size_bytes: None,
            primary_filename: Some("gemma-4-26b-a4b-it-litert.litertlm".to_string()),
            extra_shards: Vec::new(),
            mmproj: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: binary_thinking_levels(),
        },
    ]
}

#[cfg(not(target_os = "android"))]
fn curated_desktop_gguf_catalog() -> Vec<ModelCatalogEntry> {
    vec![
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
        },
        ModelCatalogEntry {
            model_id: "muse-glimmer-1.5-30b-ud-q4_k_xl".to_string(),
            display_name: "Muse Glimmer 1.5 30B".to_string(),
            quantization: "UD-Q4_K_XL".to_string(),
            param_billions: 30,
            size_bytes: 15_686_273_120,
            sha256: "638bff03d01a73b9a6efb869f8044e629f42664e947d1fc41956cdc192d584fa".to_string(),
            recommended_context: 65_536,
            download_url: "https://huggingface.co/unsloth/Muse-Glimmer-1.5-30B-GGUF/resolve/main/Muse-Glimmer-1.5-30B-UD-Q4_K_XL.gguf".to_string(),
            resident_size_bytes: None,
            primary_filename: None,
            extra_shards: Vec::new(),
            mmproj: Some(ModelShardSpec {
                filename: "muse-glimmer-1.5-30b-ud-q4_k_xl-mmproj.gguf".to_string(),
                size_bytes: 2_055_298_080,
                sha256: "c4710bf65bd1434e801932207a8912944b0b00153c748949fd76b266f7e5eb48".to_string(),
                download_url: "https://huggingface.co/unsloth/Muse-Glimmer-1.5-30B-GGUF/resolve/main/mmproj-Muse-Glimmer-1.5-30B-Q8_0.gguf".to_string(),
            }),
            supports_vision: true,
            supports_audio: false,
            thinking_levels: effort_xhigh_thinking_levels(),
        },
        ModelCatalogEntry {
            model_id: "gemma-4-31b-it-qat-ud-q4_k_xl".to_string(),
            display_name: "Gemma 4 31B Instruct (QAT)".to_string(),
            quantization: "UD-Q4_K_XL".to_string(),
            param_billions: 31,
            size_bytes: 17_287_670_048,
            sha256: "00b5a7c497f0c8934033088c10a7fa9a4c015e46ee6d89e9c6890650ba5d0e71".to_string(),
            recommended_context: 65_536,
            download_url: "https://huggingface.co/unsloth/gemma-4-31B-it-qat-GGUF/resolve/main/gemma-4-31B-it-qat-UD-Q4_K_XL.gguf".to_string(),
            resident_size_bytes: None,
            primary_filename: None,
            extra_shards: Vec::new(),
            mmproj: Some(ModelShardSpec {
                filename: "gemma-4-31b-it-qat-ud-q4_k_xl-mmproj.gguf".to_string(),
                size_bytes: 1_198_957_024,
                sha256: "4775e1bf6ef6f8df94caed2d672c74432f0722565e5225a170c72949ebe4cf23".to_string(),
                download_url: "https://huggingface.co/unsloth/gemma-4-31B-it-qat-GGUF/resolve/main/mmproj-F16.gguf".to_string(),
            }),
            supports_vision: true,
            supports_audio: false,
            thinking_levels: binary_thinking_levels(),
        },
        ModelCatalogEntry {
            model_id: "inkling-2-mini-ud-q4_k_xl".to_string(),
            display_name: "Inkling 2 Mini (26B-A5.4B MoE)".to_string(),
            quantization: "UD-Q4_K_XL".to_string(),
            param_billions: 26,
            size_bytes: 17_629_760_736,
            sha256: "e64276656f072e9b2197a61723667cbdb71da66a716ffd966e572c21088f3cd3".to_string(),
            recommended_context: 65_536,
            download_url: "https://huggingface.co/unsloth/Inkling-2-Mini-GGUF/resolve/main/Inkling-2-Mini-UD-Q4_K_XL.gguf".to_string(),
            resident_size_bytes: None,
            primary_filename: None,
            extra_shards: Vec::new(),
            mmproj: Some(ModelShardSpec {
                filename: "inkling-2-mini-ud-q4_k_xl-mmproj.gguf".to_string(),
                size_bytes: 639_348_160,
                sha256: "3bff75ffeb2d6e0371ba7bd42e30d26a7d98aea681fa44b03b5a20891cfa2c5f".to_string(),
                download_url: "https://huggingface.co/unsloth/Inkling-2-Mini-GGUF/resolve/main/mmproj-F16.gguf".to_string(),
            }),
            supports_vision: true,
            supports_audio: false,
            thinking_levels: inkling_thinking_levels(),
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
        },
        ModelCatalogEntry {
            model_id: "qwen4-35b-a3b-ud-q5_k_xl".to_string(),
            display_name: "Qwen 4 35B-A3B (SSD Engram)".to_string(),
            quantization: "UD-Q5_K_XL".to_string(),
            param_billions: 35,
            size_bytes: 27_838_636_640 + 15_360_344_256,
            sha256: "22db74d363c3e30d1c5d6aee2a73cecbf845cb4d072119bafe2b942cd26639a3".to_string(),
            recommended_context: 65_536,
            download_url: "https://huggingface.co/unsloth/Qwen4-35B-A3B-GGUF/resolve/main/UD-Q5_K_XL/Qwen4-35B-A3B-UD-Q5_K_XL-00001-of-00002.gguf".to_string(),
            resident_size_bytes: Some(27_838_636_640),
            primary_filename: Some("Qwen4-35B-A3B-UD-Q5_K_XL-00001-of-00002.gguf".to_string()),
            extra_shards: vec![ModelShardSpec {
                filename: "Qwen4-35B-A3B-UD-Q5_K_XL-00002-of-00002.gguf".to_string(),
                size_bytes: 15_360_344_256,
                sha256: "936673997e4764f046df6db5b59875c26b2b7cd0dfeb4e369458b02bb9c2f25e".to_string(),
                download_url: "https://huggingface.co/unsloth/Qwen4-35B-A3B-GGUF/resolve/main/UD-Q5_K_XL/Qwen4-35B-A3B-UD-Q5_K_XL-00002-of-00002.gguf".to_string(),
            }],
            mmproj: Some(ModelShardSpec {
                filename: "qwen4-35b-a3b-ud-q5_k_xl-mmproj.gguf".to_string(),
                size_bytes: 899_283_200,
                sha256: "3805de49141d2695d7d399ec67766b9f9d9b5f7b00050c1f3e78b3793be77ac6".to_string(),
                download_url: "https://huggingface.co/unsloth/Qwen4-35B-A3B-GGUF/resolve/main/mmproj-F16.gguf".to_string(),
            }),
            supports_vision: true,
            supports_audio: false,
            thinking_levels: binary_thinking_levels(),
        },
        ModelCatalogEntry {
            model_id: "qwen3-coder-next-ud-q3_k_xl".to_string(),
            display_name: "Qwen 3 Coder Next 80B-A3B".to_string(),
            quantization: "UD-Q3_K_XL".to_string(),
            param_billions: 80,
            size_bytes: 36_282_685_440,
            sha256: "91b928f28a2f4b76a0d9147f148311bfe8716ac8e495acc33eb7aace0ad76135".to_string(),
            recommended_context: 65_536,
            download_url: "https://huggingface.co/unsloth/Qwen3-Coder-Next-GGUF/resolve/main/Qwen3-Coder-Next-UD-Q3_K_XL.gguf".to_string(),
            resident_size_bytes: None,
            primary_filename: None,
            extra_shards: Vec::new(),
            mmproj: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: Some(Vec::new()),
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
        },
        ModelCatalogEntry {
            model_id: "gpt-oss-120b-ud-q4_k_xl".to_string(),
            display_name: "gpt-oss 120B (MoE)".to_string(),
            quantization: "UD-Q4_K_XL".to_string(),
            param_billions: 117,
            size_bytes: 49_866_326_912 + 13_149_984_480,
            sha256: "c7b59d68c889ada280736d9b82685baeb6152f4d7423a169a369bb3492b3056e".to_string(),
            recommended_context: 65_536,
            download_url: "https://huggingface.co/unsloth/gpt-oss-120b-GGUF/resolve/main/UD-Q4_K_XL/gpt-oss-120b-UD-Q4_K_XL-00001-of-00002.gguf".to_string(),
            resident_size_bytes: None,
            primary_filename: Some("gpt-oss-120b-UD-Q4_K_XL-00001-of-00002.gguf".to_string()),
            extra_shards: vec![ModelShardSpec {
                filename: "gpt-oss-120b-UD-Q4_K_XL-00002-of-00002.gguf".to_string(),
                size_bytes: 13_149_984_480,
                sha256: "7c77ca781792a28565c311ace40620ef7fb1cf67d123db347aa34f30ff48ad16".to_string(),
                download_url: "https://huggingface.co/unsloth/gpt-oss-120b-GGUF/resolve/main/UD-Q4_K_XL/gpt-oss-120b-UD-Q4_K_XL-00002-of-00002.gguf".to_string(),
            }],
            mmproj: None,
            supports_vision: false,
            supports_audio: false,
            thinking_levels: effort_thinking_levels(),
        },
    ]
}

pub fn find_catalog_entry(model_id: &str) -> Option<ModelCatalogEntry> {
    curated_gguf_catalog()
        .into_iter()
        .chain(curated_android_litert_catalog())
        .find(|m| m.model_id == model_id)
}
