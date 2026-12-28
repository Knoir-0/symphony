use std::process::Command;

use serde::{Deserialize, Serialize};
use symphony_core::domain::{CpuArch, InferenceBackend, ModelTier, OsFamily, PlatformTarget};

/// Point-in-time hardware capability profile for sizing GGUF models and selecting backends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareProfile {
    pub os: OsFamily,
    pub arch: CpuArch,
    pub platform: PlatformTarget,
    pub cpu_brand: String,
    pub cpu_cores: usize,
    pub gpu_name: String,
    pub total_ram_mb: u64,
    pub usable_mem_mb: u64,
    pub discrete_vram_mb: Option<u64>,
    pub recommended_backend: InferenceBackend,
    pub recommended_tier: ModelTier,
}

/// Detects host CPU, unified RAM / discrete VRAM, OS/arch platform, and optimal `llama.cpp` backend.
pub fn profile_local_hardware() -> HardwareProfile {
    let os = OsFamily::current();
    let arch = CpuArch::current();
    let cpu_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);

    let mut hw = match os {
        OsFamily::Macos => profile_macos(arch, cpu_cores),
        OsFamily::Linux => profile_linux(arch, cpu_cores),
        OsFamily::Android => profile_android(arch, cpu_cores),
    };

    if let Ok(override_platform) = std::env::var("SYMPHONY_PLATFORM") {
        match override_platform.trim().to_ascii_lowercase().as_str() {
            "macos" => {
                hw.platform = PlatformTarget::Macos;
            }
            "linux_x86_64" | "linux-x86_64" | "linux_x86" => {
                hw.platform = PlatformTarget::LinuxX86_64;
            }
            "linux_arm64" | "linux-arm64" | "linux_aarch64" => {
                hw.platform = PlatformTarget::LinuxArm64;
                if matches!(hw.recommended_backend, InferenceBackend::Metal) {
                    hw.recommended_backend = InferenceBackend::CpuNeon;
                }
            }
            "android" => {
                hw.platform = PlatformTarget::Android;
            }
            _ => {}
        }
    }

    if let Ok(override_backend) = std::env::var("SYMPHONY_LLAMA_BACKEND") {
        match override_backend.trim().to_ascii_lowercase().as_str() {
            "cpu_neon" | "neon" | "cpu" => hw.recommended_backend = InferenceBackend::CpuNeon,
            "npu" => hw.recommended_backend = InferenceBackend::Npu,
            "vulkan" => hw.recommended_backend = InferenceBackend::Vulkan,
            "cuda" => hw.recommended_backend = InferenceBackend::Cuda,
            "metal" => hw.recommended_backend = InferenceBackend::Metal,
            _ => {}
        }
    }

    hw
}

fn profile_macos(arch: CpuArch, cpu_cores: usize) -> HardwareProfile {
    let total_bytes = run_cmd_trimmed("sysctl", &["-n", "hw.memsize"])
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(16 * 1024 * 1024 * 1024);
    let total_ram_mb = (total_bytes / (1024 * 1024)).max(4096);

    let cpu_brand = run_cmd_trimmed("sysctl", &["-n", "machdep.cpu.brand_string"])
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| match arch {
            CpuArch::Arm64 => "Apple Silicon".to_string(),
            CpuArch::X86_64 => "Intel Mac".to_string(),
        });

    // Honor an explicit `iogpu.wired_limit_mb` override when configured; otherwise
    // fall back to Apple Silicon's default ~75% Metal ceiling.
    let wired_limit_mb = run_cmd_trimmed("sysctl", &["-n", "iogpu.wired_limit_mb"])
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&v| v > 0);
    let usable_mem_mb = size_macos_usable_mem_mb(total_ram_mb, wired_limit_mb);
    let gpu_name = if arch == CpuArch::Arm64 {
        format!("{cpu_brand} Unified GPU (Metal)")
    } else {
        "macOS Metal GPU".to_string()
    };

    HardwareProfile {
        os: OsFamily::Macos,
        arch,
        platform: PlatformTarget::Macos,
        cpu_brand,
        cpu_cores,
        gpu_name,
        total_ram_mb,
        usable_mem_mb,
        discrete_vram_mb: None,
        recommended_backend: InferenceBackend::Metal,
        recommended_tier: tier_for_usable_mem(usable_mem_mb),
    }
}

fn profile_linux(arch: CpuArch, cpu_cores: usize) -> HardwareProfile {
    let (total_ram_mb, avail_ram_mb) = read_linux_meminfo_mb().unwrap_or((16_384, 11_264));
    let platform = PlatformTarget::from_os_arch(OsFamily::Linux, arch);
    let cpu_brand = read_linux_cpu_brand(arch).unwrap_or_else(|| match arch {
        CpuArch::Arm64 => "Linux ARM64 CPU".to_string(),
        CpuArch::X86_64 => "Linux x86_64 CPU".to_string(),
    });

    // Check for NVIDIA discrete GPU (`nvidia-smi`) on Linux hosts.
    if let Some((nvidia_name, vram_mb)) = detect_nvidia_gpu() {
        let usable_mem_mb = size_nvidia_usable_vram_mb(vram_mb);
        return HardwareProfile {
            os: OsFamily::Linux,
            arch,
            platform,
            cpu_brand,
            cpu_cores,
            gpu_name: format!("{nvidia_name} (CUDA)"),
            total_ram_mb,
            usable_mem_mb,
            discrete_vram_mb: Some(vram_mb),
            recommended_backend: InferenceBackend::Cuda,
            recommended_tier: tier_for_usable_mem(usable_mem_mb),
        };
    }

    if arch == CpuArch::Arm64 {
        let mut usable_mem_mb = size_linux_arm64_usable_mem_mb(total_ram_mb, avail_ram_mb);
        let (gpu_name, recommended_backend) =
            if let Some((dev_name, vram_mb, backend)) = detect_llama_gpu_device() {
                usable_mem_mb = usable_mem_mb.min(size_nvidia_usable_vram_mb(vram_mb));
                (dev_name, backend)
            } else if let Some(vk_name) = detect_linux_vulkan_gpu_name() {
                (vk_name, InferenceBackend::Vulkan)
            } else {
                (
                    "Linux ARM64 NEON CPU".to_string(),
                    InferenceBackend::CpuNeon,
                )
            };
        return HardwareProfile {
            os: OsFamily::Linux,
            arch,
            platform,
            cpu_brand,
            cpu_cores,
            gpu_name,
            total_ram_mb,
            usable_mem_mb,
            discrete_vram_mb: None,
            recommended_backend,
            recommended_tier: tier_for_usable_mem(usable_mem_mb),
        };
    }

    // Inside Flatpak (or on AMD/Intel discrete GPUs where `nvidia-smi` is absent), query
    // `llama-server --list-devices` directly so we size off the GPU's actual Vulkan/CUDA VRAM
    // instead of host system RAM.
    if let Some((gpu_name, vram_mb, backend)) = detect_llama_gpu_device() {
        let usable_mem_mb = size_nvidia_usable_vram_mb(vram_mb);
        return HardwareProfile {
            os: OsFamily::Linux,
            arch,
            platform,
            cpu_brand,
            cpu_cores,
            gpu_name,
            total_ram_mb,
            usable_mem_mb,
            discrete_vram_mb: Some(vram_mb),
            recommended_backend: backend,
            recommended_tier: tier_for_usable_mem(usable_mem_mb),
        };
    }

    // Sysfs VRAM fallback (e.g. `amdgpu` when `llama-server` is not yet installed on PATH).
    if let Some(vram_mb) = detect_linux_drm_vram_mb() {
        let usable_mem_mb = size_nvidia_usable_vram_mb(vram_mb);
        let gpu_name =
            detect_linux_vulkan_gpu_name().unwrap_or_else(|| "Linux Vulkan GPU".to_string());
        return HardwareProfile {
            os: OsFamily::Linux,
            arch,
            platform,
            cpu_brand,
            cpu_cores,
            gpu_name,
            total_ram_mb,
            usable_mem_mb,
            discrete_vram_mb: Some(vram_mb),
            recommended_backend: InferenceBackend::Vulkan,
            recommended_tier: tier_for_usable_mem(usable_mem_mb),
        };
    }

    // Linux x86_64 APU / iGPU / dGPU via Vulkan (fallback when VRAM could not be probed).
    let safe_ceiling = (total_ram_mb * 70) / 100;
    let usable_mem_mb = avail_ram_mb
        .max(safe_ceiling)
        .min(total_ram_mb.saturating_sub(2048))
        .max(2048);
    let gpu_name = detect_linux_vulkan_gpu_name().unwrap_or_else(|| "Linux Vulkan GPU".to_string());

    HardwareProfile {
        os: OsFamily::Linux,
        arch,
        platform,
        cpu_brand,
        cpu_cores,
        gpu_name,
        total_ram_mb,
        usable_mem_mb,
        discrete_vram_mb: None,
        recommended_backend: InferenceBackend::Vulkan,
        recommended_tier: tier_for_usable_mem(usable_mem_mb),
    }
}

fn profile_android(arch: CpuArch, cpu_cores: usize) -> HardwareProfile {
    let (total_ram_mb, _) = read_linux_meminfo_mb().unwrap_or((8_192, 3_072));
    let usable_mem_mb = size_android_usable_mem_mb(total_ram_mb);
    HardwareProfile {
        os: OsFamily::Android,
        arch,
        platform: PlatformTarget::Android,
        cpu_brand: "ARM64 Mobile SoC".to_string(),
        cpu_cores,
        gpu_name: "LiteRT-LM (NPU / GPU / CPU)".to_string(),
        total_ram_mb,
        usable_mem_mb,
        discrete_vram_mb: None,
        recommended_backend: InferenceBackend::Npu,
        recommended_tier: tier_for_usable_mem(usable_mem_mb),
    }
}

pub fn tier_for_usable_mem(usable_mem_mb: u64) -> ModelTier {
    if usable_mem_mb >= 20_000 {
        ModelTier::Large
    } else if usable_mem_mb >= 8_500 {
        ModelTier::Medium
    } else {
        ModelTier::Small
    }
}

fn run_cmd_trimmed(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn read_linux_meminfo_mb() -> Option<(u64, u64)> {
    let raw = std::fs::read_to_string("/proc/meminfo").ok()?;
    let mut total_kb = None;
    let mut avail_kb = None;
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = parse_kb_value(rest);
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = parse_kb_value(rest);
        }
    }
    let total_mb = total_kb? / 1024;
    let avail_mb = avail_kb.unwrap_or((total_mb * 70 / 100) * 1024) / 1024;
    Some((total_mb, avail_mb))
}

fn parse_kb_value(s: &str) -> Option<u64> {
    s.split_whitespace().next()?.parse::<u64>().ok()
}

/// Computes safe usable Metal memory (MB) on macOS.
///
/// When `iogpu.wired_limit_mb` is explicitly configured (non-zero), honors it
/// while reserving at least 2,048 MiB for macOS and `symphony-daemon`.
/// Otherwise falls back to Apple Silicon's default ~75% Metal ceiling.
pub fn size_macos_usable_mem_mb(total_ram_mb: u64, wired_limit_mb: Option<u64>) -> u64 {
    let default_mb = ((total_ram_mb * 75) / 100).max(2048);
    let max_safe_mb = total_ram_mb.saturating_sub(2048).max(2048);
    match wired_limit_mb.filter(|&v| v > 0) {
        Some(limit_mb) => limit_mb.clamp(2048, max_safe_mb),
        None => default_mb,
    }
}

/// Computes safe usable GGUF memory (MB) on NVIDIA discrete GPUs,
/// reserving headroom for CUDA driver context and compositor allocations
/// without double-penalizing 4 GB–6 GB laptop GPUs.
pub fn size_nvidia_usable_vram_mb(vram_mb: u64) -> u64 {
    let driver_reserve_mb = if vram_mb <= 4_096 {
        384
    } else if vram_mb <= 6_144 {
        512
    } else {
        768
    };
    vram_mb.saturating_sub(driver_reserve_mb).max(2_048)
}

/// Computes safe usable GGUF memory (MB) on Linux arm64 nodes,
/// reserving headroom for the Linux kernel, `symphony-daemon`, and KV cache.
pub fn size_linux_arm64_usable_mem_mb(total_ram_mb: u64, avail_ram_mb: u64) -> u64 {
    let headroom_mb = if total_ram_mb >= 7_000 { 2_048 } else { 1_280 };
    let safe_ceiling = (total_ram_mb * 74) / 100;
    avail_ram_mb
        .max(safe_ceiling)
        .min(total_ram_mb.saturating_sub(headroom_mb))
        .max(1_536)
}

/// Computes safe usable LiteRT-LM memory (MB) on Android devices,
/// reserving OS / SystemUI / `lmkd` headroom without artificially capping
/// 16 GB–24 GB+ flagship phones and tablets.
pub fn size_android_usable_mem_mb(total_ram_mb: u64) -> u64 {
    if total_ram_mb <= 8_192 {
        ((total_ram_mb * 40) / 100).max(1_536)
    } else if total_ram_mb <= 12_288 {
        (total_ram_mb * 45) / 100
    } else {
        let pct_ceiling = (total_ram_mb * 74) / 100;
        let os_reserved = total_ram_mb.saturating_sub(5_120);
        pct_ceiling.min(os_reserved).max(5_530)
    }
}

/// Parses `/proc/cpuinfo` across Linux `x86_64` and `arm64`.
pub fn parse_linux_cpu_brand_text(cpuinfo: &str, arch: CpuArch) -> Option<String> {
    let mut explicit_brand: Option<String> = None;
    let mut arm_implementer: Option<String> = None;
    let mut arm_part: Option<String> = None;

    for line in cpuinfo.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim_matches(|c: char| c == '\0' || c.is_whitespace());
        if val.is_empty() {
            continue;
        }
        if (key == "model name" || key == "Hardware") && explicit_brand.is_none() {
            explicit_brand = Some(val.to_string());
        } else if key.eq_ignore_ascii_case("CPU implementer") && arm_implementer.is_none() {
            arm_implementer = Some(val.to_ascii_lowercase());
        } else if key.eq_ignore_ascii_case("CPU part") && arm_part.is_none() {
            arm_part = Some(val.to_ascii_lowercase());
        }
    }

    if let Some(brand) = explicit_brand {
        return Some(brand);
    }

    if arch == CpuArch::Arm64 && arm_implementer.as_deref() == Some("0x41") {
        match arm_part.as_deref() {
            Some("0xd0b") => Some("ARM Cortex-A76".to_string()),
            Some("0xd08") => Some("ARM Cortex-A72".to_string()),
            Some("0xd0c") => Some("ARM Neoverse-N1".to_string()),
            _ => None,
        }
    } else {
        None
    }
}

fn read_linux_cpu_brand(arch: CpuArch) -> Option<String> {
    let raw = std::fs::read_to_string("/proc/cpuinfo").ok()?;
    parse_linux_cpu_brand_text(&raw, arch)
}

fn detect_nvidia_gpu() -> Option<(String, u64)> {
    let out = run_cmd_trimmed(
        "nvidia-smi",
        &[
            "--query-gpu=name,memory.total",
            "--format=csv,noheader,nounits",
        ],
    )?;
    let first_line = out.lines().next()?.trim();
    let (name, mem_str) = first_line.split_once(',')?;
    let vram_mb = mem_str.trim().parse::<u64>().ok()?;
    if vram_mb == 0 {
        return None;
    }
    Some((name.trim().to_string(), vram_mb))
}

fn detect_linux_vulkan_gpu_name() -> Option<String> {
    let lspci = run_cmd_trimmed("lspci", &[])?;
    for line in lspci.lines() {
        if line.contains("VGA compatible controller:") || line.contains("3D controller:") {
            if let Some((_, desc)) = line.split_once("controller:") {
                return Some(format!("{} (Vulkan)", desc.trim()));
            }
        }
    }
    None
}

/// Parses `llama-server --list-devices` output and selects the best hardware GPU device
/// `(display_name, total_vram_mib, backend)`, ignoring software rasterizers such as `llvmpipe`.
///
/// Expected `llama.cpp` format:
/// `  Vulkan0: NVIDIA GeForce RTX 3080 (10240 MiB, 9412 MiB free)`
pub fn parse_llama_list_devices_text(output: &str) -> Option<(String, u64, InferenceBackend)> {
    let mut best: Option<(String, u64, InferenceBackend)> = None;

    for raw_line in output.lines() {
        let line = raw_line.trim();
        let Some((dev_id, rest)) = line.split_once(':') else {
            continue;
        };
        let dev_id_upper = dev_id.trim().to_ascii_uppercase();
        let (backend, backend_tag) = if dev_id_upper.starts_with("CUDA") {
            (InferenceBackend::Cuda, "CUDA")
        } else if dev_id_upper.starts_with("VULKAN")
            || dev_id_upper.starts_with("ROCM")
            || dev_id_upper.starts_with("HIP")
        {
            (InferenceBackend::Vulkan, "Vulkan")
        } else {
            continue;
        };

        let Some((desc_raw, mem_paren)) = rest.trim().rsplit_once('(') else {
            continue;
        };
        let desc = desc_raw.trim();
        if desc.is_empty() {
            continue;
        }
        let desc_lower = desc.to_ascii_lowercase();
        if desc_lower.contains("llvmpipe")
            || desc_lower.contains("lavapipe")
            || desc_lower.contains("swiftshader")
        {
            continue;
        }

        let Some(total_str) = mem_paren.split("MiB").next() else {
            continue;
        };
        let Ok(vram_mb) = total_str.trim().parse::<u64>() else {
            continue;
        };
        if vram_mb < 512 {
            continue;
        }

        let display_name =
            if desc_lower.contains(&format!("({})", backend_tag.to_ascii_lowercase())) {
                desc.to_string()
            } else {
                format!("{desc} ({backend_tag})")
            };

        let is_better = match &best {
            None => true,
            Some((_, best_vram, best_backend)) => {
                (backend == InferenceBackend::Cuda && *best_backend != InferenceBackend::Cuda)
                    || (backend == *best_backend && vram_mb > *best_vram)
            }
        };
        if is_better {
            best = Some((display_name, vram_mb, backend));
        }
    }

    best
}

fn detect_llama_gpu_device() -> Option<(String, u64, InferenceBackend)> {
    let out = run_cmd_trimmed("llama-server", &["--list-devices"])?;
    parse_llama_list_devices_text(&out)
}

fn detect_linux_drm_vram_mb() -> Option<u64> {
    let entries = std::fs::read_dir("/sys/class/drm").ok()?;
    let mut max_mb: u64 = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !name_str.starts_with("card") || name_str.contains('-') {
            continue;
        }
        let vram_path = entry.path().join("device/mem_info_vram_total");
        if let Ok(raw) = std::fs::read_to_string(vram_path) {
            if let Ok(bytes) = raw.trim().parse::<u64>() {
                let mb = bytes / (1024 * 1024);
                if mb >= 512 && mb > max_mb {
                    max_mb = mb;
                }
            }
        }
    }
    (max_mb >= 512).then_some(max_mb)
}
