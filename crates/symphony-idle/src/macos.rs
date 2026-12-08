//! Native macOS (`arm64` / `x86_64`) idle, power, display, thermal, and memory pressure adapter.
//!
//! Uses direct C FFI against `IOKit.framework`, `CoreFoundation.framework`, and Darwin `libSystem`
//! so polling at `75ms–150ms` intervals runs in microseconds without spawning child processes,
//! and works in both GUI sessions and headless `launchd` user agents.

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::{c_char, c_int, c_uchar, c_void, CString};
    use std::ptr;
    use std::sync::Mutex;

    use symphony_core::domain::{PowerTelemetry, ThermalStatus};
    use symphony_core::Result;

    use crate::{HostActivitySnapshot, PlatformIdleMonitor};

    type CFAllocatorRef = *const c_void;
    type CFTypeRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFDictionaryRef = *const c_void;
    type CFArrayRef = *const c_void;
    type CFNumberRef = *const c_void;
    type CFIndex = isize;
    type CFStringEncoding = u32;
    type CFNumberType = CFIndex;

    const K_CF_STRING_ENCODING_UTF8: CFStringEncoding = 0x0800_0100;
    const K_CF_NUMBER_SINT64_TYPE: CFNumberType = 4;

    type MachPort = u32;
    type IoObject = u32;
    type IoRegistryEntry = IoObject;
    type IoService = IoObject;

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(cf: CFTypeRef);
        fn CFGetTypeID(cf: CFTypeRef) -> usize;
        fn CFNumberGetTypeID() -> usize;
        fn CFBooleanGetTypeID() -> usize;
        fn CFBooleanGetValue(boolean: CFTypeRef) -> c_uchar;
        fn CFStringGetTypeID() -> usize;
        fn CFDictionaryGetTypeID() -> usize;
        fn CFStringCreateWithCString(
            alloc: CFAllocatorRef,
            c_str: *const c_char,
            encoding: CFStringEncoding,
        ) -> CFStringRef;
        fn CFStringGetCString(
            the_string: CFStringRef,
            buffer: *mut c_char,
            buffer_size: CFIndex,
            encoding: CFStringEncoding,
        ) -> c_uchar;
        fn CFNumberGetValue(
            number: CFNumberRef,
            the_type: CFNumberType,
            value_ptr: *mut c_void,
        ) -> c_uchar;
        fn CFDictionaryGetValue(the_dict: CFDictionaryRef, key: *const c_void) -> *const c_void;
        fn CFArrayGetCount(the_array: CFArrayRef) -> CFIndex;
        fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: CFIndex) -> *const c_void;
    }

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOServiceMatching(name: *const c_char) -> CFDictionaryRef;
        fn IOServiceGetMatchingService(
            main_port: MachPort,
            matching: CFDictionaryRef,
        ) -> IoService;
        fn IORegistryEntryCreateCFProperty(
            entry: IoRegistryEntry,
            key: CFStringRef,
            allocator: CFAllocatorRef,
            options: u32,
        ) -> CFTypeRef;
        fn IOObjectRelease(object: IoObject) -> c_int;

        fn IOPSCopyPowerSourcesInfo() -> CFTypeRef;
        fn IOPSGetProvidingPowerSourceType(blob: CFTypeRef) -> CFStringRef;
        fn IOPSCopyPowerSourcesList(blob: CFTypeRef) -> CFArrayRef;
        fn IOPSGetPowerSourceDescription(blob: CFTypeRef, ps: CFTypeRef) -> CFDictionaryRef;
    }

    extern "C" {
        fn notify_register_check(name: *const c_char, out_token: *mut c_int) -> u32;
        fn notify_get_state(token: c_int, state64: *mut u64) -> u32;
        fn notify_cancel(token: c_int) -> u32;
        fn sysctlbyname(
            name: *const c_char,
            oldp: *mut c_void,
            oldlenp: *mut usize,
            newp: *const c_void,
            newlen: usize,
        ) -> c_int;
        fn mach_host_self() -> MachPort;
        fn host_page_size(host: MachPort, out_page_size: *mut usize) -> c_int;
        fn host_statistics64(
            host_priv: MachPort,
            flavor: c_int,
            host_info64_out: *mut i64,
            host_info64_out_cnt: *mut u32,
        ) -> c_int;
    }

    const HOST_VM_INFO64: c_int = 4;
    const HOST_VM_INFO64_COUNT: u32 = 38;

    #[repr(C)]
    #[derive(Default)]
    struct VmStatistics64 {
        free_count: u32,
        active_count: u32,
        inactive_count: u32,
        wire_count: u32,
        zero_fill_count: u64,
        reactivations: u64,
        pageins: u64,
        pageouts: u64,
        faults: u64,
        cow_faults: u64,
        lookups: u64,
        hits: u64,
        purges: u64,
        purgeable_count: u32,
        speculative_count: u32,
        decompressions: u64,
        compressions: u64,
        swapins: u64,
        swapouts: u64,
        compressor_page_count: u32,
        throttled_count: u32,
        external_page_count: u32,
        internal_page_count: u32,
        total_uncompressed_pages_in_compressor: u64,
    }

    struct ThermalNotifyToken(Option<c_int>);

    impl Drop for ThermalNotifyToken {
        fn drop(&mut self) {
            if let Some(tok) = self.0.take() {
                unsafe {
                    let _ = notify_cancel(tok);
                }
            }
        }
    }

    /// Native macOS `PlatformIdleMonitor` backed by `IOKit` HID/PowerSources and Darwin thermal/VM APIs.
    pub struct MacosIdleMonitor {
        thermal_token: Mutex<ThermalNotifyToken>,
    }

    impl Default for MacosIdleMonitor {
        fn default() -> Self {
            Self::new()
        }
    }

    impl MacosIdleMonitor {
        pub fn new() -> Self {
            let mut token: c_int = 0;
            let registered = unsafe {
                let name = CString::new("com.apple.system.thermalpressurelevel").unwrap();
                if notify_register_check(name.as_ptr(), &mut token) == 0 {
                    Some(token)
                } else {
                    None
                }
            };
            Self {
                thermal_token: Mutex::new(ThermalNotifyToken(registered)),
            }
        }

        fn read_thermal_status(&self) -> ThermalStatus {
            let Ok(guard) = self.thermal_token.lock() else {
                return ThermalStatus::Nominal;
            };
            let Some(tok) = guard.0 else {
                return ThermalStatus::Nominal;
            };
            let mut level: u64 = 0;
            let rc = unsafe { notify_get_state(tok, &mut level) };
            if rc != 0 {
                return ThermalStatus::Nominal;
            }
            match level {
                0 => ThermalStatus::Nominal,
                1 => ThermalStatus::Fair,
                2 => ThermalStatus::Serious,
                _ => ThermalStatus::Critical,
            }
        }
    }

    impl PlatformIdleMonitor for MacosIdleMonitor {
        fn sample(&self) -> Result<HostActivitySnapshot> {
            let user_idle_secs = query_iokit_hid_idle_secs().unwrap_or(0);
            let screen_interactive = query_display_interactive().unwrap_or(user_idle_secs < 60);
            let (on_ac, battery_pct) = query_iops_power().unwrap_or((true, 100));
            let battery_temp_c = query_smart_battery_temp_celsius();
            let thermal = self.read_thermal_status();
            let memory_pressure = query_macos_vm_pressure_warning();
            let free_mem_mb = query_macos_reclaimable_mem_mb();

            Ok(HostActivitySnapshot {
                user_idle_secs,
                screen_interactive,
                active_game_detected: false,
                active_game_label: None,
                memory_pressure,
                free_mem_mb,
                power: PowerTelemetry {
                    on_ac,
                    battery_pct,
                    thermal,
                    battery_temp_c,
                    silicon_temp_c: None,
                    gpu_temp_c: None,
                },
            })
        }
    }

    fn make_cfstring(s: &str) -> Option<CFStringRef> {
        let cstr = CString::new(s).ok()?;
        let cf = unsafe {
            CFStringCreateWithCString(ptr::null(), cstr.as_ptr(), K_CF_STRING_ENCODING_UTF8)
        };
        if cf.is_null() {
            None
        } else {
            Some(cf)
        }
    }

    unsafe fn cf_to_i64(cf: CFTypeRef) -> Option<i64> {
        if cf.is_null() || CFGetTypeID(cf) != CFNumberGetTypeID() {
            return None;
        }
        let mut val: i64 = 0;
        if CFNumberGetValue(cf, K_CF_NUMBER_SINT64_TYPE, (&mut val as *mut i64).cast()) != 0 {
            Some(val)
        } else {
            None
        }
    }

    unsafe fn cf_to_string(cf: CFTypeRef) -> Option<String> {
        if cf.is_null() || CFGetTypeID(cf) != CFStringGetTypeID() {
            return None;
        }
        let mut buf = [0u8; 256];
        if CFStringGetCString(
            cf,
            buf.as_mut_ptr().cast(),
            buf.len() as CFIndex,
            K_CF_STRING_ENCODING_UTF8,
        ) == 0
        {
            return None;
        }
        let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        Some(String::from_utf8_lossy(&buf[..nul]).into_owned())
    }

    /// Queries `IOHIDSystem` -> `HIDIdleTime` (nanoseconds since last keyboard/mouse/trackpad/gamepad event).
    pub fn query_iokit_hid_idle_secs() -> Option<u64> {
        unsafe {
            let service_name = CString::new("IOHIDSystem").ok()?;
            let matching = IOServiceMatching(service_name.as_ptr());
            if matching.is_null() {
                return None;
            }
            // Note: `IOServiceGetMatchingService` consumes one reference to `matching`.
            let entry = IOServiceGetMatchingService(0, matching);
            if entry == 0 {
                return None;
            }

            let key = make_cfstring("HIDIdleTime")?;
            let prop = IORegistryEntryCreateCFProperty(entry, key, ptr::null(), 0);
            CFRelease(key);
            let _ = IOObjectRelease(entry);

            if prop.is_null() {
                return None;
            }
            let idle_ns = cf_to_i64(prop);
            CFRelease(prop);

            idle_ns
                .filter(|&ns| ns >= 0)
                .map(|ns| (ns as u64) / 1_000_000_000)
        }
    }

    /// Queries `IODisplayWrangler` power management state (`CurrentPowerState >= 4` means display awake).
    fn query_display_interactive() -> Option<bool> {
        unsafe {
            let service_name = CString::new("IODisplayWrangler").ok()?;
            let matching = IOServiceMatching(service_name.as_ptr());
            if matching.is_null() {
                return None;
            }
            let entry = IOServiceGetMatchingService(0, matching);
            if entry == 0 {
                return None;
            }

            let key = make_cfstring("IOPowerManagement")?;
            let dict = IORegistryEntryCreateCFProperty(entry, key, ptr::null(), 0);
            CFRelease(key);
            let _ = IOObjectRelease(entry);

            if dict.is_null() {
                return None;
            }
            let mut result = None;
            if CFGetTypeID(dict) == CFDictionaryGetTypeID() {
                if let Some(state_key) = make_cfstring("CurrentPowerState") {
                    let val = CFDictionaryGetValue(dict, state_key);
                    if let Some(power_state) = cf_to_i64(val) {
                        result = Some(power_state >= 4);
                    }
                    CFRelease(state_key);
                }
            }
            CFRelease(dict);
            result
        }
    }

    /// Queries `IOPSCopyPowerSourcesInfo` for `(on_ac, battery_pct)`.
    pub fn query_iops_power() -> Option<(bool, u8)> {
        unsafe {
            let blob = IOPSCopyPowerSourcesInfo();
            if blob.is_null() {
                return None;
            }

            let mut on_ac = true;
            let src_type_cf = IOPSGetProvidingPowerSourceType(blob);
            if let Some(src_str) = cf_to_string(src_type_cf) {
                on_ac = src_str.contains("AC Power");
            }

            let mut battery_pct: u8 = 100;
            let list = IOPSCopyPowerSourcesList(blob);
            if !list.is_null() {
                let count = CFArrayGetCount(list);
                if count > 0 {
                    let ps = CFArrayGetValueAtIndex(list, 0);
                    let desc = IOPSGetPowerSourceDescription(blob, ps);
                    if !desc.is_null() && CFGetTypeID(desc) == CFDictionaryGetTypeID() {
                        let cur_key = make_cfstring("Current Capacity");
                        let max_key = make_cfstring("Max Capacity");
                        let charging_key = make_cfstring("Is Charging");

                        if let (Some(ck), Some(mk)) = (cur_key, max_key) {
                            let cur = cf_to_i64(CFDictionaryGetValue(desc, ck));
                            let max = cf_to_i64(CFDictionaryGetValue(desc, mk));
                            if let (Some(c), Some(m)) = (cur, max) {
                                if m > 0 {
                                    let pct = ((c.max(0) * 100) / m).clamp(0, 100);
                                    battery_pct = pct as u8;
                                }
                            }
                            CFRelease(ck);
                            CFRelease(mk);
                        }
                        if let Some(chg_k) = charging_key {
                            let chg_v = CFDictionaryGetValue(desc, chg_k);
                            if !chg_v.is_null() && CFGetTypeID(chg_v) == CFBooleanGetTypeID() {
                                if CFBooleanGetValue(chg_v) != 0 {
                                    on_ac = true;
                                }
                            }
                            CFRelease(chg_k);
                        }
                    }
                }
                CFRelease(list);
            }

            CFRelease(blob);
            Some((on_ac, battery_pct))
        }
    }

    /// Reads `AppleSmartBattery` temperature in Celsius when running on a MacBook.
    fn query_smart_battery_temp_celsius() -> Option<f32> {
        unsafe {
            let service_name = CString::new("AppleSmartBattery").ok()?;
            let matching = IOServiceMatching(service_name.as_ptr());
            if matching.is_null() {
                return None;
            }
            let entry = IOServiceGetMatchingService(0, matching);
            if entry == 0 {
                return None;
            }

            // Apple Silicon exposes `VirtualTemperature` or `Temperature` in centi-Celsius (e.g. 3050 => 30.5°C)
            // while some Intel controllers report deci-Kelvin (e.g. 3036 => 303.6K => 30.45°C).
            let mut raw_val = None;
            for key_name in ["VirtualTemperature", "Temperature"] {
                if let Some(k) = make_cfstring(key_name) {
                    let prop = IORegistryEntryCreateCFProperty(entry, k, ptr::null(), 0);
                    CFRelease(k);
                    if !prop.is_null() {
                        raw_val = cf_to_i64(prop);
                        CFRelease(prop);
                        if raw_val.is_some() {
                            break;
                        }
                    }
                }
            }
            let _ = IOObjectRelease(entry);

            let v = raw_val?;
            let temp_c = if (2500..=3600).contains(&v) {
                // Ambiguous band: check whether centi-Celsius (25.0–36.0°C) vs deci-Kelvin (250K–360K).
                // On Apple Silicon (`aarch64`), `Temperature` is centi-Celsius (e.g. 2950 = 29.50°C).
                #[cfg(target_arch = "aarch64")]
                {
                    (v as f32) / 100.0
                }
                #[cfg(not(target_arch = "aarch64"))]
                {
                    (v as f32) / 10.0 - 273.15
                }
            } else if v > 3600 {
                (v as f32) / 100.0
            } else if v > 150 {
                (v as f32) / 10.0
            } else {
                v as f32
            };

            if (5.0..=85.0).contains(&temp_c) {
                Some((temp_c * 10.0).round() / 10.0)
            } else {
                None
            }
        }
    }

    fn query_macos_vm_pressure_warning() -> bool {
        unsafe {
            let Ok(name) = CString::new("kern.memorystatus_vm_pressure_level") else {
                return false;
            };
            let mut level: c_int = 1;
            let mut len = std::mem::size_of::<c_int>();
            let rc = sysctlbyname(
                name.as_ptr(),
                (&mut level as *mut c_int).cast(),
                &mut len,
                ptr::null(),
                0,
            );
            rc == 0 && level >= 2
        }
    }

    fn query_macos_reclaimable_mem_mb() -> Option<u64> {
        unsafe {
            let host = mach_host_self();
            let mut page_size: usize = 16_384;
            let _ = host_page_size(host, &mut page_size);

            let mut stats = VmStatistics64::default();
            let mut count = HOST_VM_INFO64_COUNT;
            let rc = host_statistics64(
                host,
                HOST_VM_INFO64,
                (&mut stats as *mut VmStatistics64).cast(),
                &mut count,
            );
            if rc != 0 {
                return None;
            }
            let avail_pages = (stats.free_count as u64)
                + (stats.inactive_count as u64)
                + (stats.speculative_count as u64);
            let mb = (avail_pages.saturating_mul(page_size as u64)) / (1024 * 1024);
            Some(mb.max(512))
        }
    }
}

#[cfg(target_os = "macos")]
pub use imp::{query_iokit_hid_idle_secs, query_iops_power, MacosIdleMonitor};
