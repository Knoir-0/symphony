//! Linux (`Pop!_OS`, `Ubuntu`, `SteamOS`, `Bazzite`) idle, power, thermal, memory,
//! and handheld game guard (`gamescope` / Steam `AppId` / Proton) adapter.
//!
//! All sysfs, procfs, Steam `registry.vdf`, `logind`, and `UPower` parsers are pure Rust
//! with injectable root paths so deterministic tests execute on both Linux and macOS.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use symphony_core::domain::{PowerTelemetry, ThermalStatus};
use symphony_core::Result;

use crate::{HostActivitySnapshot, PlatformIdleMonitor};

#[derive(Debug, Clone)]
struct CachedDbusIdleSample {
    sampled_at: Instant,
    user_idle_secs: u64,
    screen_interactive: bool,
    upower_fallback: Option<(bool, u8)>,
}

#[derive(Debug, Clone)]
struct CachedNvidiaTempSample {
    sampled_at: Instant,
    available: bool,
    gpu_temp_c: Option<f32>,
}

/// Structured Linux CPU/SoC and GPU temperature reading parsed from sysfs/hwmon telemetry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LinuxThermalReading {
    pub silicon_temp_c: Option<f32>,
    pub gpu_temp_c: Option<f32>,
    pub is_arm_soc: bool,
    pub status: ThermalStatus,
}

/// Configurable filesystem layout for Linux host telemetry (supports mock sysfs/procfs trees in tests).
#[derive(Debug, Clone)]
pub struct LinuxSensorPaths {
    pub sys_power_supply: PathBuf,
    pub sys_thermal: PathBuf,
    pub sys_hwmon: PathBuf,
    pub sys_drm: PathBuf,
    pub proc_root: PathBuf,
    pub dev_pts: PathBuf,
    pub steam_registry_files: Vec<PathBuf>,
    pub allow_system_commands: bool,
}

impl Default for LinuxSensorPaths {
    fn default() -> Self {
        let mut steam_registry_files = Vec::new();
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            steam_registry_files.push(home.join(".steam/registry.vdf"));
            steam_registry_files.push(home.join(".local/share/Steam/registry.vdf"));
            steam_registry_files
                .push(home.join(".var/app/com.valvesoftware.Steam/.steam/registry.vdf"));
        }
        Self {
            sys_power_supply: PathBuf::from("/sys/class/power_supply"),
            sys_thermal: PathBuf::from("/sys/class/thermal"),
            sys_hwmon: PathBuf::from("/sys/class/hwmon"),
            sys_drm: PathBuf::from("/sys/class/drm"),
            proc_root: PathBuf::from("/proc"),
            dev_pts: PathBuf::from("/dev/pts"),
            steam_registry_files,
            allow_system_commands: cfg!(target_os = "linux"),
        }
    }
}

/// Linux `PlatformIdleMonitor` combining sub-millisecond `sysfs`/`procfs`/Steam game scanning
/// with rate-limited (`1s`) `systemd-logind`, `ScreenSaver`, and `UPower` session queries.
pub struct LinuxIdleMonitor {
    paths: LinuxSensorPaths,
    dbus_cache: Mutex<Option<CachedDbusIdleSample>>,
    nvidia_cache: Mutex<Option<CachedNvidiaTempSample>>,
}

impl Default for LinuxIdleMonitor {
    fn default() -> Self {
        Self::new(LinuxSensorPaths::default())
    }
}

impl LinuxIdleMonitor {
    pub fn new(paths: LinuxSensorPaths) -> Self {
        Self {
            paths,
            dbus_cache: Mutex::new(None),
            nvidia_cache: Mutex::new(None),
        }
    }

    fn query_nvidia_gpu_temp_cached(&self) -> Option<f32> {
        if !self.paths.allow_system_commands {
            return None;
        }
        if let Ok(guard) = self.nvidia_cache.lock() {
            if let Some(ref cached) = *guard {
                if !cached.available {
                    return None;
                }
                if cached.sampled_at.elapsed() < Duration::from_secs(2) {
                    return cached.gpu_temp_c;
                }
            }
        }

        let queried = run_cmd(
            "nvidia-smi",
            &[
                "--query-gpu=temperature.gpu",
                "--format=csv,noheader,nounits",
            ],
        );
        let available = queried.is_some();
        let gpu_temp_c = queried.as_deref().and_then(parse_nvidia_smi_temps);

        if let Ok(mut guard) = self.nvidia_cache.lock() {
            *guard = Some(CachedNvidiaTempSample {
                sampled_at: Instant::now(),
                available,
                gpu_temp_c,
            });
        }
        gpu_temp_c
    }

    fn query_session_idle_cached(&self) -> (u64, bool, Option<(bool, u8)>) {
        if !self.paths.allow_system_commands {
            let drm_awake = read_drm_display_awake(&self.paths.sys_drm).unwrap_or(true);
            return (0, drm_awake, None);
        }

        if let Ok(guard) = self.dbus_cache.lock() {
            if let Some(ref cached) = *guard {
                if cached.sampled_at.elapsed() < Duration::from_millis(900) {
                    return (
                        cached.user_idle_secs,
                        cached.screen_interactive,
                        cached.upower_fallback,
                    );
                }
            }
        }

        let (idle_secs, screen_interactive) =
            query_linux_session_idle(&self.paths.sys_drm, &self.paths.dev_pts);
        let upower_fallback = if !self.paths.sys_power_supply.is_dir() {
            query_upower_fallback()
        } else {
            None
        };

        if let Ok(mut guard) = self.dbus_cache.lock() {
            *guard = Some(CachedDbusIdleSample {
                sampled_at: Instant::now(),
                user_idle_secs: idle_secs,
                screen_interactive,
                upower_fallback,
            });
        }
        (idle_secs, screen_interactive, upower_fallback)
    }
}

impl PlatformIdleMonitor for LinuxIdleMonitor {
    fn sample(&self) -> Result<HostActivitySnapshot> {
        let (user_idle_secs, screen_interactive, upower_fallback) =
            self.query_session_idle_cached();

        let (on_ac, battery_pct, battery_temp_c) =
            read_sysfs_power_supply(&self.paths.sys_power_supply)
                .or_else(|| upower_fallback.map(|(ac, pct)| (ac, pct, None)))
                .unwrap_or((true, 100, None));

        let reading = read_sysfs_thermal_reading(&self.paths.sys_thermal, &self.paths.sys_hwmon);
        let nvidia_gpu_c = self.query_nvidia_gpu_temp_cached();
        let gpu_temp_c = match (reading.gpu_temp_c, nvidia_gpu_c) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let cpu_status = reading.silicon_temp_c.map(|cpu| {
            if reading.is_arm_soc {
                classify_arm_soc_temp_celsius(cpu)
            } else {
                classify_silicon_temp_celsius(cpu)
            }
        });
        let gpu_status = gpu_temp_c.map(|gpu| {
            if reading.is_arm_soc {
                classify_arm_soc_temp_celsius(gpu)
            } else {
                classify_gpu_temp_celsius(gpu)
            }
        });
        let thermal = match (cpu_status, gpu_status) {
            (Some(c), Some(g)) => c.max_severity(g),
            (Some(c), None) => c,
            (None, Some(g)) => g,
            (None, None) => ThermalStatus::Nominal,
        };
        let (free_mem_mb, memory_pressure) = read_proc_memory_status(&self.paths.proc_root);

        let game_label = detect_active_steam_or_gamescope_game(
            &self.paths.proc_root,
            &self.paths.steam_registry_files,
        );

        Ok(HostActivitySnapshot {
            user_idle_secs,
            screen_interactive,
            active_game_detected: game_label.is_some(),
            active_game_label: game_label,
            memory_pressure,
            free_mem_mb,
            power: PowerTelemetry {
                on_ac,
                battery_pct,
                thermal,
                battery_temp_c,
                silicon_temp_c: reading.silicon_temp_c,
                gpu_temp_c,
            },
        })
    }
}

/// Reads `/sys/class/power_supply/*` across laptops and USB-C PD handheld docks
/// (`AC*`, `ADP*`, `ACAD`, `ucsi-source-psy*`, `BAT*`).
pub fn read_sysfs_power_supply(power_supply_dir: &Path) -> Option<(bool, u8, Option<f32>)> {
    let entries = std::fs::read_dir(power_supply_dir).ok()?;
    let mut saw_any_supply = false;
    let mut saw_mains_entry = false;
    let mut mains_online = false;
    let mut battery_pct: Option<u8> = None;
    let mut battery_charging_or_full = false;
    let mut battery_temp_c: Option<f32> = None;

    for entry in entries.flatten() {
        let path = entry.path();
        let Some(supply_type) = read_trimmed(&path.join("type")) else {
            continue;
        };
        saw_any_supply = true;
        let kind = supply_type.to_ascii_lowercase();

        if kind == "mains" || kind.starts_with("usb") {
            saw_mains_entry = true;
            if read_trimmed(&path.join("online")).as_deref() == Some("1") {
                mains_online = true;
            }
        } else if kind == "battery" {
            if let Some(cap) =
                read_trimmed(&path.join("capacity")).and_then(|s| s.parse::<u16>().ok())
            {
                battery_pct = Some(cap.min(100) as u8);
            }
            if let Some(status) = read_trimmed(&path.join("status")) {
                let st = status.to_ascii_lowercase();
                if st == "charging" || st == "full" || st == "not charging" {
                    // Note: Some Linux battery charge-limit modes report `"Not charging"` while on AC at 80–99%.
                    if st == "charging" || st == "full" {
                        battery_charging_or_full = true;
                    }
                }
            }
            // Kernel power_supply `temp` attribute is reported in tenths of degrees Celsius (e.g. `365` = `36.5°C`).
            if let Some(raw_t) =
                read_trimmed(&path.join("temp")).and_then(|s| s.parse::<i32>().ok())
            {
                let c = (raw_t as f32) / 10.0;
                if (0.0..=90.0).contains(&c) {
                    battery_temp_c = Some(c);
                }
            }
        }
    }

    if !saw_any_supply {
        return None;
    }

    let on_ac = if saw_mains_entry {
        mains_online || battery_charging_or_full
    } else if battery_pct.is_some() {
        battery_charging_or_full
    } else {
        true
    };

    Some((on_ac, battery_pct.unwrap_or(100), battery_temp_c))
}

/// Reads `/sys/class/thermal/thermal_zone*/temp` and `/sys/class/hwmon/hwmon*/temp*_input`
/// (millidegrees Celsius) and maps peak CPU/GPU/SoC temperature to `ThermalStatus`.
pub fn read_sysfs_thermal_status(thermal_dir: &Path, hwmon_dir: &Path) -> ThermalStatus {
    read_sysfs_thermal_reading(thermal_dir, hwmon_dir).status
}

/// Reads structured CPU/SoC and GPU temperatures from Linux sysfs/hwmon while filtering
/// noisy peripheral sensors (`iwlwifi`, `nvme`, DIMMs, etc.) and preferring CPU package/die
/// sensors over transient single-core spikes.
pub fn read_sysfs_thermal_reading(thermal_dir: &Path, hwmon_dir: &Path) -> LinuxThermalReading {
    let mut primary_cpu_c: Option<f32> = None;
    let mut fallback_cpu_c: Option<f32> = None;
    let mut gpu_temp_c: Option<f32> = None;
    let mut saw_arm_soc_sensor = false;

    let update_max = |slot: &mut Option<f32>, val: f32| {
        *slot = Some(slot.map_or(val, |cur| cur.max(val)));
    };

    if let Ok(zones) = std::fs::read_dir(thermal_dir) {
        for z in zones.flatten() {
            let name = z.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if !name_str.starts_with("thermal_zone") {
                continue;
            }
            let z_path = z.path();
            let z_type = read_trimmed(&z_path.join("type")).unwrap_or_default();
            if is_ignored_peripheral_sensor_name(&z_type) {
                continue;
            }
            let is_arm = is_arm_soc_thermal_sensor_name(&z_type);
            if is_arm {
                saw_arm_soc_sensor = true;
            }
            if let Some(c) = parse_millidegree_file(&z_path.join("temp")) {
                if is_arm || is_primary_cpu_thermal_zone(&z_type) {
                    update_max(&mut primary_cpu_c, c);
                } else {
                    update_max(&mut fallback_cpu_c, c);
                }
            }
        }
    }

    if let Ok(hwmons) = std::fs::read_dir(hwmon_dir) {
        for h in hwmons.flatten() {
            let h_path = h.path();
            let hw_name = read_trimmed(&h_path.join("name")).unwrap_or_default();
            if is_ignored_peripheral_sensor_name(&hw_name) {
                continue;
            }
            let hw_lower = hw_name.trim().to_ascii_lowercase();
            let is_arm = is_arm_soc_thermal_sensor_name(&hw_lower);
            if is_arm {
                saw_arm_soc_sensor = true;
            }
            let is_gpu = is_gpu_hwmon_name(&hw_lower);
            let mut gpu_preferred_c: Option<f32> = None;
            let mut gpu_fallback_c: Option<f32> = None;

            if let Ok(files) = std::fs::read_dir(&h_path) {
                for f in files.flatten() {
                    let fname = f.file_name();
                    let Some(fs) = fname.to_str() else {
                        continue;
                    };
                    if !(fs.starts_with("temp") && fs.ends_with("_input")) {
                        continue;
                    }
                    let Some(c) = parse_millidegree_file(&f.path()) else {
                        continue;
                    };
                    let label_file = fs.replace("_input", "_label");
                    let label = read_trimmed(&h_path.join(&label_file))
                        .unwrap_or_default()
                        .to_ascii_lowercase();

                    if is_gpu {
                        if label.contains("edge") || label.contains("junction") || label.is_empty()
                        {
                            update_max(&mut gpu_preferred_c, c);
                        } else {
                            update_max(&mut gpu_fallback_c, c);
                        }
                    } else if is_arm || is_primary_cpu_hwmon_channel(&hw_lower, &label, fs) {
                        update_max(&mut primary_cpu_c, c);
                    } else {
                        update_max(&mut fallback_cpu_c, c);
                    }
                }
            }

            if let Some(gc) = gpu_preferred_c.or(gpu_fallback_c) {
                update_max(&mut gpu_temp_c, gc);
            }
        }
    }

    let round_tenth = |v: f32| (v * 10.0).round() / 10.0;
    let silicon_temp_c = primary_cpu_c.or(fallback_cpu_c).map(round_tenth);
    let gpu_temp_c = gpu_temp_c.map(round_tenth);
    let cpu_status = silicon_temp_c.map(|cpu| {
        if saw_arm_soc_sensor {
            classify_arm_soc_temp_celsius(cpu)
        } else {
            classify_silicon_temp_celsius(cpu)
        }
    });
    let gpu_status = gpu_temp_c.map(|gpu| {
        if saw_arm_soc_sensor {
            classify_arm_soc_temp_celsius(gpu)
        } else {
            classify_gpu_temp_celsius(gpu)
        }
    });
    let status = match (cpu_status, gpu_status) {
        (Some(c), Some(g)) => c.max_severity(g),
        (Some(c), None) => c,
        (None, Some(g)) => g,
        (None, None) => ThermalStatus::Nominal,
    };

    LinuxThermalReading {
        silicon_temp_c,
        gpu_temp_c,
        is_arm_soc: saw_arm_soc_sensor,
        status,
    }
}

/// Parses `nvidia-smi --query-gpu=temperature.gpu --format=csv,noheader,nounits` output.
pub fn parse_nvidia_smi_temps(output: &str) -> Option<f32> {
    let mut peak: Option<f32> = None;
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(c) = trimmed.parse::<f32>() {
            if (5.0..=125.0).contains(&c) {
                let rounded = (c * 10.0).round() / 10.0;
                peak = Some(peak.map_or(rounded, |cur| cur.max(rounded)));
            }
        }
    }
    peak
}

fn is_ignored_peripheral_sensor_name(name: &str) -> bool {
    let n = name.trim().to_ascii_lowercase();
    if n.is_empty() {
        return false;
    }
    n.starts_with("iwlwifi")
        || n.starts_with("iwl_")
        || n.starts_with("nvme")
        || n == "drivetemp"
        || n == "spd5118"
        || n == "jc42"
        || n == "int3400 thermal"
        || n.starts_with("mt7921")
        || n.starts_with("ath10k")
        || n.starts_with("ath11k")
        || n.starts_with("ath12k")
        || n.starts_with("rtw8")
        || n.starts_with("r8169")
        || n.starts_with("ucsi")
        || n.starts_with("bq27")
        || n == "bat0"
        || n == "bat1"
}

fn is_gpu_hwmon_name(hw_lower: &str) -> bool {
    matches!(hw_lower, "amdgpu" | "nouveau" | "radeon" | "xe" | "i915")
}

fn is_primary_cpu_thermal_zone(z_type: &str) -> bool {
    let z = z_type.trim().to_ascii_lowercase();
    matches!(
        z.as_str(),
        "x86_pkg_temp" | "tcpu" | "soc-thermal" | "soc_thermal"
    )
}

fn is_primary_cpu_hwmon_channel(hw_lower: &str, label_lower: &str, input_file: &str) -> bool {
    match hw_lower {
        "coretemp" => label_lower.contains("package id"),
        "k10temp" | "zenpower" | "amd_energy" => {
            label_lower.contains("tctl")
                || label_lower.contains("tdie")
                || label_lower.contains("tccd")
                || (label_lower.is_empty() && input_file == "temp1_input")
        }
        _ => false,
    }
}

fn is_arm_soc_thermal_sensor_name(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "cpu-thermal"
            | "cpu_thermal"
            | "bcm2835_thermal"
            | "brcm_avs_tmon"
            | "rp1_adc"
            | "soc-thermal"
            | "soc_thermal"
    )
}

/// Thermal classification tailored to embedded ARM64 Linux SoCs that begin
/// firmware clock throttling around `80°C` and cap around `85°C`.
pub fn classify_arm_soc_temp_celsius(temp_c: f32) -> ThermalStatus {
    if temp_c >= 84.0 {
        ThermalStatus::Critical
    } else if temp_c >= 79.0 {
        ThermalStatus::Serious
    } else if temp_c >= 70.0 {
        ThermalStatus::Fair
    } else {
        ThermalStatus::Nominal
    }
}

/// Default x86_64 desktop/laptop CPU silicon classification anchored at the `95°C` default ceiling
/// (`90°C` soft pacing, `95°C` sustained-spike ceiling, `100°C` emergency TjMax cutoff).
pub fn classify_silicon_temp_celsius(temp_c: f32) -> ThermalStatus {
    if temp_c >= 100.0 {
        ThermalStatus::Critical
    } else if temp_c >= 95.0 {
        ThermalStatus::Serious
    } else if temp_c >= 90.0 {
        ThermalStatus::Fair
    } else {
        ThermalStatus::Nominal
    }
}

/// Default discrete/integrated GPU classification anchored at the `85°C` default ceiling
/// (`80°C` soft pacing, `85°C` sustained-spike ceiling, `90°C` emergency cutoff).
pub fn classify_gpu_temp_celsius(temp_c: f32) -> ThermalStatus {
    if temp_c >= 90.0 {
        ThermalStatus::Critical
    } else if temp_c >= 85.0 {
        ThermalStatus::Serious
    } else if temp_c >= 80.0 {
        ThermalStatus::Fair
    } else {
        ThermalStatus::Nominal
    }
}

fn parse_millidegree_file(path: &Path) -> Option<f32> {
    let raw = read_trimmed(path)?.parse::<i64>().ok()?;
    let c = if raw > 1000 {
        (raw as f32) / 1000.0
    } else {
        raw as f32
    };
    if (5.0..=125.0).contains(&c) {
        Some(c)
    } else {
        None
    }
}

/// Reads `/proc/meminfo` and optional Linux PSI `/proc/pressure/memory` to detect memory pressure.
pub fn read_proc_memory_status(proc_root: &Path) -> (Option<u64>, bool) {
    let meminfo_path = proc_root.join("meminfo");
    let Ok(raw) = std::fs::read_to_string(meminfo_path) else {
        return (None, false);
    };

    let mut total_kb: Option<u64> = None;
    let mut avail_kb: Option<u64> = None;
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok());
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok());
        }
    }

    let Some(total) = total_kb else {
        return (None, false);
    };
    let avail = avail_kb.unwrap_or((total * 65) / 100);
    let avail_mb = avail / 1024;
    let total_mb = (total / 1024).max(1);

    let mut under_pressure = avail_mb < 1024 || (avail_mb * 100) / total_mb < 8;

    // Also inspect Linux Pressure Stall Information (`/proc/pressure/memory`) if available.
    if let Ok(psi) = std::fs::read_to_string(proc_root.join("pressure/memory")) {
        if parse_linux_psi_full_avg10(&psi).is_some_and(|avg10| avg10 >= 15.0) {
            under_pressure = true;
        }
    }

    (Some(avail_mb), under_pressure)
}

pub fn parse_linux_psi_full_avg10(psi_text: &str) -> Option<f32> {
    for line in psi_text.lines() {
        if let Some(rest) = line.strip_prefix("full ") {
            for tok in rest.split_whitespace() {
                if let Some(val) = tok.strip_prefix("avg10=") {
                    return val.parse::<f32>().ok();
                }
            }
        }
    }
    None
}

/// Handheld Game Guard for SteamOS / Bazzite (`Steam Deck`, `Legion Go`):
/// Detects active Steam/Proton/native games while distinguishing idle SteamOS Big Picture (`AppId 769` / `0`)
/// so docked handhelds can still contribute overnight compute while sitting idle on the Steam Home screen.
pub fn detect_active_steam_or_gamescope_game(
    proc_root: &Path,
    steam_registry_files: &[PathBuf],
) -> Option<String> {
    // 1. Check Steam's `registry.vdf` (`RunningAppID`) — works both natively and inside Flatpak!
    for reg_path in steam_registry_files {
        if let Ok(vdf) = std::fs::read_to_string(reg_path) {
            if let Some(app_id) = parse_steam_registry_running_app_id(&vdf) {
                return Some(format!("Steam AppId {app_id}"));
            }
        }
    }

    // 2. Scan `/proc/[0-9]*/cmdline` & `comm` for `reaper SteamLaunch AppId=<N>`, Proton, or `pressure-vessel`.
    let Ok(entries) = std::fs::read_dir(proc_root) else {
        return None;
    };

    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(pid_str) = fname.to_str() else {
            continue;
        };
        if !pid_str.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let pid_dir = entry.path();
        let comm = read_trimmed(&pid_dir.join("comm")).unwrap_or_default();
        let cmdline_raw = std::fs::read(pid_dir.join("cmdline")).unwrap_or_default();
        if cmdline_raw.is_empty() && comm.is_empty() {
            continue;
        }
        let args: Vec<String> = cmdline_raw
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect();

        if let Some(label) = classify_game_process(&comm, &args) {
            return Some(label);
        }
    }

    None
}

/// Inspects a single Linux process `(comm, argv)` to determine whether it is an active game.
pub fn classify_game_process(comm: &str, args: &[String]) -> Option<String> {
    // Steam launches every native, Proton, and non-Steam shortcut game under `reaper SteamLaunch AppId=<id> -- ...`
    let mut saw_steam_launch = false;
    for arg in args {
        if arg == "SteamLaunch" {
            saw_steam_launch = true;
        }
        if let Some(app_id) = arg.strip_prefix("AppId=") {
            let trimmed = app_id.trim();
            if is_active_game_app_id(trimmed) {
                return Some(format!("Steam AppId {trimmed}"));
            }
        }
    }
    if saw_steam_launch {
        return Some("SteamLaunch Game".to_string());
    }

    let comm_lower = comm.to_ascii_lowercase();
    if comm_lower == "wine64-preloader"
        || comm_lower == "wine-preloader"
        || comm_lower == "wineserver"
        || comm_lower == "pressure-vessel"
    {
        return Some(format!("Proton/Container ({comm})"));
    }

    // Standalone `gamescope` invocation wrapping a game command (as opposed to `gamescope-session` outer shell).
    // When `gamescope` runs a nested game or desktop launch (`gamescope ... -- <game>`), exclude Steam shell itself.
    if comm_lower == "gamescope" {
        if let Some(sep_pos) = args.iter().position(|a| a == "--") {
            let child_cmd = args[sep_pos + 1..].join(" ").to_ascii_lowercase();
            if !child_cmd.is_empty()
                && !child_cmd.contains("steam -gamepadui")
                && !child_cmd.contains("gamescope-session")
            {
                return Some("gamescope game session".to_string());
            }
        }
    }

    None
}

/// Parses Valve's `~/.steam/registry.vdf` for `"RunningAppID" "<N>"`.
pub fn parse_steam_registry_running_app_id(vdf_content: &str) -> Option<String> {
    for line in vdf_content.lines() {
        let trimmed = line.trim();
        if !trimmed.to_ascii_lowercase().starts_with("\"runningappid\"") {
            continue;
        }
        let quoted: Vec<&str> = trimmed.split('"').collect();
        // Format: `""`, `"RunningAppID"`, whitespace, `"<id>"`, `""`
        if quoted.len() >= 4 {
            let candidate = quoted[3].trim();
            if is_active_game_app_id(candidate) {
                return Some(candidate.to_string());
            }
        }
    }
    None
}

fn is_active_game_app_id(app_id: &str) -> bool {
    // `0` = no game running; `769` = Steam Big Picture / GamepadUI shell on SteamOS.
    !app_id.is_empty()
        && app_id != "0"
        && app_id != "769"
        && app_id.chars().all(|c| c.is_ascii_digit())
}

/// Parses `loginctl show-session` key/value output alongside monotonic clock microseconds.
pub fn parse_logind_session_properties(
    output: &str,
    now_monotonic_usec: u64,
) -> Option<(u64, bool)> {
    let mut idle_hint: Option<bool> = None;
    let mut idle_since_mono: Option<u64> = None;
    let mut locked_hint = false;

    for line in output.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        match k.trim() {
            "IdleHint" => idle_hint = Some(v.trim() == "yes"),
            "IdleSinceHintMonotonic" => idle_since_mono = v.trim().parse::<u64>().ok(),
            "LockedHint" => locked_hint = v.trim() == "yes",
            _ => {}
        }
    }

    let is_idle = idle_hint?;
    if !is_idle {
        return Some((0, !locked_hint));
    }

    let idle_secs = match idle_since_mono {
        Some(since) if since > 0 && now_monotonic_usec >= since => {
            (now_monotonic_usec - since) / 1_000_000
        }
        _ => 300,
    };
    Some((idle_secs, false))
}

/// Parses `upower -d` output as a fallback when `/sys/class/power_supply` is unavailable.
pub fn parse_upower_dump(output: &str) -> Option<(bool, u8)> {
    let mut on_battery: Option<bool> = None;
    let mut pct: Option<u8> = None;

    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("on-battery:") {
            on_battery = Some(rest.trim() == "yes");
        } else if pct.is_none() {
            if let Some(rest) = trimmed.strip_prefix("percentage:") {
                let digits: String = rest
                    .trim()
                    .trim_end_matches('%')
                    .split('.')
                    .next()
                    .unwrap_or("")
                    .chars()
                    .filter(|c| c.is_ascii_digit())
                    .collect();
                if let Ok(v) = digits.parse::<u16>() {
                    pct = Some(v.min(100) as u8);
                }
            }
        }
    }

    if on_battery.is_none() && pct.is_none() {
        return None;
    }
    Some((!on_battery.unwrap_or(false), pct.unwrap_or(100)))
}

fn read_drm_display_awake(drm_dir: &Path) -> Option<bool> {
    let entries = std::fs::read_dir(drm_dir).ok()?;
    let mut saw_connected = false;
    for entry in entries.flatten() {
        let path = entry.path();
        if read_trimmed(&path.join("status")).as_deref() == Some("connected") {
            saw_connected = true;
            if let Some(dpms) = read_trimmed(&path.join("dpms")) {
                if dpms.eq_ignore_ascii_case("On") {
                    return Some(true);
                }
            } else {
                return Some(true);
            }
        }
    }
    if saw_connected {
        Some(false)
    } else {
        None
    }
}

/// Computes idle seconds on headless Linux / Raspberry Pi OS Lite hosts (where no HDMI display
/// or X11/Wayland compositor is active) by inspecting `/dev/pts/[0-9]*` SSH pseudo-terminal activity,
/// falling back to system uptime when no interactive SSH session is open.
pub fn compute_headless_pts_idle_secs(
    dev_pts_dir: &Path,
    uptime_secs: u64,
    now: std::time::SystemTime,
) -> (u64, bool) {
    let mut min_pty_idle: Option<u64> = None;
    if let Ok(entries) = std::fs::read_dir(dev_pts_dir) {
        for entry in entries.flatten() {
            let fname = entry.file_name();
            let Some(name_str) = fname.to_str() else {
                continue;
            };
            if name_str.is_empty() || !name_str.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                if let Ok(modified) = meta.modified() {
                    let idle = now
                        .duration_since(modified)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    min_pty_idle = Some(match min_pty_idle {
                        Some(cur) => cur.min(idle),
                        None => idle,
                    });
                }
            }
        }
    }

    match min_pty_idle {
        Some(pty_idle) => (pty_idle, false),
        None => (uptime_secs.max(300), false),
    }
}

fn query_linux_session_idle(drm_dir: &Path, dev_pts_dir: &Path) -> (u64, bool) {
    let drm_awake = read_drm_display_awake(drm_dir);
    let has_graphical_session = std::env::var_os("DISPLAY").is_some()
        || std::env::var_os("WAYLAND_DISPLAY").is_some()
        || drm_awake == Some(true);

    if has_graphical_session {
        // 1. Query `org.freedesktop.ScreenSaver.GetSessionIdleTime` (returns seconds on KDE / SteamOS / freedesktop)
        if let Some(out) = run_cmd(
            "busctl",
            &[
                "--user",
                "call",
                "org.freedesktop.ScreenSaver",
                "/ScreenSaver",
                "org.freedesktop.ScreenSaver",
                "GetSessionIdleTime",
            ],
        ) {
            // Output format: `u 420`
            if let Some(sec_str) = out.split_whitespace().nth(1) {
                if let Ok(secs) = sec_str.parse::<u64>() {
                    return (secs, drm_awake.unwrap_or(secs < 60));
                }
            }
        }

        // 2. Query GNOME / Pop!_OS Mutter IdleMonitor (`GetIdletime` returns milliseconds: `t 420000`)
        if let Some(out) = run_cmd(
            "busctl",
            &[
                "--user",
                "call",
                "org.gnome.Mutter.IdleMonitor",
                "/org/gnome/Mutter/IdleMonitor/Core",
                "org.gnome.Mutter.IdleMonitor",
                "GetIdletime",
            ],
        ) {
            if let Some(ms_str) = out.split_whitespace().nth(1) {
                if let Ok(ms) = ms_str.parse::<u64>() {
                    let secs = ms / 1000;
                    return (secs, drm_awake.unwrap_or(secs < 60));
                }
            }
        }
    }

    // 3. Query `systemd-logind` session properties (`IdleHint`, `IdleSinceHintMonotonic`, `LockedHint`)
    let mono_usec = read_linux_monotonic_usec().unwrap_or(0);
    if let Some(out) = run_cmd(
        "loginctl",
        &[
            "show-session",
            "auto",
            "-p",
            "IdleHint",
            "-p",
            "IdleSinceHintMonotonic",
            "-p",
            "LockedHint",
        ],
    ) {
        if let Some((secs, interactive)) = parse_logind_session_properties(&out, mono_usec) {
            if has_graphical_session || secs > 0 {
                return (secs, drm_awake.unwrap_or(interactive));
            }
        }
    }

    // 4. Headless Linux / Raspberry Pi OS Lite (`systemd --user` linger with no connected monitor or GUI):
    // measure SSH `/dev/pts` activity so unattended SBC workers enter `IDLE_ELIGIBLE` automatically
    // while still yielding `<500ms` if an operator actively types in an SSH terminal.
    if !has_graphical_session {
        return compute_headless_pts_idle_secs(
            dev_pts_dir,
            mono_usec / 1_000_000,
            std::time::SystemTime::now(),
        );
    }

    (0, drm_awake.unwrap_or(true))
}

fn read_linux_monotonic_usec() -> Option<u64> {
    let raw = std::fs::read_to_string("/proc/uptime").ok()?;
    let first = raw.split_whitespace().next()?;
    let secs = first.parse::<f64>().ok()?;
    Some((secs * 1_000_000.0) as u64)
}

fn query_upower_fallback() -> Option<(bool, u8)> {
    let out = run_cmd("upower", &["-d"])?;
    parse_upower_dump(&out)
}

fn run_cmd(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn read_trimmed(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}
