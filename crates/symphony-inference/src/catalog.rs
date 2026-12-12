use serde::{Deserialize, Serialize};
use symphony_core::domain::{HardwareFitBadge, ModelCatalogEntry, ModelShardSpec};

/// Enriched catalog entry with host-specific hardware compatibility and installation state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogModelView {
    pub entry: ModelCatalogEntry,
    pub fit_badge: HardwareFitBadge,
    pub is_installed: bool,
    #[serde(default)]
    pub lan_peers: Vec<String>,
}

/// Built-in curated GGUF catalog spanning Small (2B–4B), Medium (9B–12B), Large (26B–35B),
/// and Workstation (80B MoE) tiers with verified Hugging Face LFS SHA-256 digests (`PLAN.md` §7).
pub fn curated_gguf_catalog() -> Vec<ModelCatalogEntry> {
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
        },
    ]
}

pub fn find_catalog_entry(model_id: &str) -> Option<ModelCatalogEntry> {
    curated_gguf_catalog()
        .into_iter()
        .find(|m| m.model_id == model_id)
}
