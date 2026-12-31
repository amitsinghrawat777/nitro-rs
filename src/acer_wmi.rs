//! Verified adapter for `root\WMI\AcerGamingFunction` on Acer Nitro ANV15-52.
//!
//! Safety Guarantees:
//! - Fan speed percentages in `FanMode::Custom` are clamped to `30..=100` (never 0%).
//! - `CIM_UINT32` inputs serialize as `i32` (`VT_I4`); `CIM_UINT64` inputs serialize as decimal `String` (`VT_BSTR`).
//! - All methods are called on a concrete WMI instance (`__PATH`), never statically.
//! - Telemetry thread enforces thermal failsafe (`CPU >= 90°C` or `GPU >= 85°C`) and Exit Auto-restore.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use wmi::{COMLibrary, Variant, WMIConnection};

/// Documented `GetGamingSysInfo` inputs: `0x01 | (idx << 8)`.
pub const SYSINFO_CPU_TEMP: u32 = 0x0101;
pub const SYSINFO_CPU_FAN: u32 = 0x0201;
pub const SYSINFO_GPU_FAN: u32 = 0x0601;
pub const SYSINFO_GPU_TEMP: u32 = 0x0A01;

/// Verified `ANV15-52` fan IDs & behavior bitmasks.
pub const FAN_ID_CPU: u64 = 1;
pub const FAN_ID_GPU: u64 = 4;
pub const FAN_BEHAVIOR_AUTO_BOTH: u64 = 0x0041_0009;
pub const FAN_BEHAVIOR_TURBO_BOTH: u64 = 0x0082_0009;
pub const FAN_BEHAVIOR_CUSTOM_BOTH: u64 = 0x00C3_0009;

pub const MIN_SAFE_FAN_PCT: u8 = 30;
pub const MAX_SAFE_FAN_PCT: u8 = 100;
pub const THERMAL_FAILSAFE_CPU_C: u32 = 90;
pub const THERMAL_FAILSAFE_GPU_C: u32 = 85;

/// Documented `GetGamingMiscSetting` selectors.
pub const MISC_PLATFORM_PROFILE: u32 = 0x0B;

/// Documented `GetGamingFanBehavior` bitmasks.
pub const FAN_BITMAP_CPU: u32 = 0x01;
pub const FAN_BITMAP_GPU: u32 = 0x08;
pub const FAN_BITMAP_BOTH: u32 = 0x09;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FanMode {
    Auto,
    Max,
    Custom { cpu_pct: u8, gpu_pct: u8 },
}

#[derive(Debug, Clone, Default)]
pub struct AcerSnapshot {
    pub status: WmiStatus,
    pub cpu_temp_c: Option<u32>,
    pub gpu_temp_c: Option<u32>,
    pub cpu_fan_rpm: Option<u32>,
    pub gpu_fan_rpm: Option<u32>,
    pub cpu_fan_pct: Option<u8>,
    pub gpu_fan_pct: Option<u8>,
    #[allow(dead_code)]
    pub profile_raw: Option<u64>,
    #[allow(dead_code)]
    pub profile_label: Option<&'static str>,
    #[allow(dead_code)]
    pub fan_behavior_raw: Option<u64>,
    pub cpu_fan_mode: Option<&'static str>,
    pub gpu_fan_mode: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum WmiStatus {
    #[default]
    Initializing,
    Ok,
    NeedsAdmin,
    Unavailable(String),
}

#[derive(Deserialize, Debug)]
#[allow(non_snake_case)]
struct AcerGamingFunction {
    __Path: String,
}

#[derive(Serialize)]
#[allow(non_snake_case)]
struct GamingU32Input {
    /// WMI COM requires `VT_I4` (`i32`) for `CIM_UINT32` parameters; `VT_UI4` fails with `0x80041005`.
    gmInput: i32,
}

#[derive(Serialize)]
#[allow(non_snake_case)]
struct GamingU64Input {
    /// WMI COM requires `VT_BSTR` (decimal `String`) for `CIM_UINT64` parameters.
    gmInput: String,
}

/// Must live on the single worker thread that initialized COM.
pub struct AcerWmiClient {
    conn: Option<WMIConnection>,
    instance_path: Option<String>,
    init_error: WmiStatus,
}

impl AcerWmiClient {
    /// Initializes COM (`COMLibrary::new`) on the current thread and connects to `root\WMI`.
    pub fn connect() -> Self {
        let com = match COMLibrary::new() {
            Ok(c) => c,
            Err(e) => {
                return Self {
                    conn: None,
                    instance_path: None,
                    init_error: WmiStatus::Unavailable(format!("COM init failed: {e}")),
                };
            }
        };

        let conn = match WMIConnection::with_namespace_path("root\\WMI", com) {
            Ok(c) => c,
            Err(e) => {
                return Self {
                    conn: None,
                    instance_path: None,
                    init_error: classify_wmi_err(&e.to_string()),
                };
            }
        };

        let path_result: Result<Vec<AcerGamingFunction>, _> =
            conn.raw_query("SELECT __PATH FROM AcerGamingFunction");

        match path_result {
            Ok(rows) => {
                let instance_path = rows.into_iter().next().map(|r| r.__Path);
                match instance_path {
                    Some(p) => Self {
                        conn: Some(conn),
                        instance_path: Some(p),
                        init_error: WmiStatus::Ok,
                    },
                    None => Self {
                        conn: Some(conn),
                        instance_path: None,
                        init_error: WmiStatus::Unavailable(
                            "No AcerGamingFunction instance returned".into(),
                        ),
                    },
                }
            }
            Err(e) => Self {
                conn: Some(conn),
                instance_path: None,
                init_error: classify_wmi_err(&e.to_string()),
            },
        }
    }

    pub fn connection(&self) -> Option<&WMIConnection> {
        self.conn.as_ref()
    }

    fn call_u32_to_u64(&self, method: &str, gm_input: u32) -> Result<u64, WmiStatus> {
        let (Some(conn), Some(path)) = (self.conn.as_ref(), self.instance_path.as_deref()) else {
            return Err(self.init_error.clone());
        };

        let out: HashMap<String, Variant> = conn
            .exec_instance_method::<AcerGamingFunction, GamingU32Input, HashMap<String, Variant>>(
                method,
                path,
                GamingU32Input {
                    gmInput: gm_input as i32,
                },
            )
            .map_err(|e| classify_wmi_err(&e.to_string()))?;

        if out.get("ReturnValue") == Some(&Variant::Bool(false)) {
            return Err(WmiStatus::Unavailable(format!("{method} returned false")));
        }

        extract_u64(&out, "gmOutput").map_err(|e| WmiStatus::Unavailable(format!("{method}: {e}")))
    }

    fn call_u64_to_u32(&self, method: &str, gm_input: u64) -> Result<u32, String> {
        let (Some(conn), Some(path)) = (self.conn.as_ref(), self.instance_path.as_deref()) else {
            return Err(format!("WMI not ready: {:?}", self.init_error));
        };

        let out: HashMap<String, Variant> = conn
            .exec_instance_method::<AcerGamingFunction, GamingU64Input, HashMap<String, Variant>>(
                method,
                path,
                GamingU64Input {
                    gmInput: gm_input.to_string(),
                },
            )
            .map_err(|e| format!("{method} WMI error: {e}"))?;

        if out.get("ReturnValue") == Some(&Variant::Bool(false)) {
            return Err(format!("{method} returned false"));
        }

        let code = extract_u64(&out, "gmOutput").map_err(|e| format!("{method}: {e}"))? as u32;
        if code != 0 {
            return Err(format!("{method} returned status 0x{code:X}"));
        }
        Ok(code)
    }

    pub fn set_fan_mode(&self, mode: FanMode) -> Result<String, String> {
        match mode {
            FanMode::Auto => {
                self.call_u64_to_u32("SetGamingFanBehavior", FAN_BEHAVIOR_AUTO_BOTH)?;
                Ok("Fans set to Auto".into())
            }
            FanMode::Max => {
                self.call_u64_to_u32("SetGamingFanBehavior", FAN_BEHAVIOR_TURBO_BOTH)?;
                Ok("Fans set to Max / Turbo".into())
            }
            FanMode::Custom { cpu_pct, gpu_pct } => {
                let cpu = cpu_pct.clamp(MIN_SAFE_FAN_PCT, MAX_SAFE_FAN_PCT);
                let gpu = gpu_pct.clamp(MIN_SAFE_FAN_PCT, MAX_SAFE_FAN_PCT);
                self.call_u64_to_u32("SetGamingFanBehavior", FAN_BEHAVIOR_CUSTOM_BOTH)?;
                self.call_u64_to_u32("SetGamingFanSpeed", ((cpu as u64) << 8) | FAN_ID_CPU)?;
                self.call_u64_to_u32("SetGamingFanSpeed", ((gpu as u64) << 8) | FAN_ID_GPU)?;
                Ok(format!("Custom fans applied (CPU {cpu}% · GPU {gpu}%)"))
            }
        }
    }

    pub fn read_snapshot(&self) -> AcerSnapshot {
        if self.conn.is_none() || self.instance_path.is_none() {
            return AcerSnapshot {
                status: self.init_error.clone(),
                ..Default::default()
            };
        }

        let cpu_temp_raw = self.call_u32_to_u64("GetGamingSysInfo", SYSINFO_CPU_TEMP);
        if let Err(ref st) = cpu_temp_raw {
            return AcerSnapshot {
                status: st.clone(),
                ..Default::default()
            };
        }

        let cpu_fan_raw = self.call_u32_to_u64("GetGamingSysInfo", SYSINFO_CPU_FAN).ok();
        let gpu_fan_raw = self.call_u32_to_u64("GetGamingSysInfo", SYSINFO_GPU_FAN).ok();
        let gpu_temp_raw = self.call_u32_to_u64("GetGamingSysInfo", SYSINFO_GPU_TEMP).ok();
        let cpu_pct_raw = self
            .call_u32_to_u64("GetGamingFanSpeed", FAN_ID_CPU as u32)
            .ok();
        let gpu_pct_raw = self
            .call_u32_to_u64("GetGamingFanSpeed", FAN_ID_GPU as u32)
            .ok();
        let profile_raw = self
            .call_u32_to_u64("GetGamingMiscSetting", MISC_PLATFORM_PROFILE)
            .ok();
        let fan_behavior_raw = self
            .call_u32_to_u64("GetGamingFanBehavior", FAN_BITMAP_BOTH)
            .ok();

        let cpu_temp_c = cpu_temp_raw.ok().and_then(decode_temp_c);
        let gpu_temp_c = gpu_temp_raw.and_then(decode_temp_c);
        let cpu_fan_rpm = cpu_fan_raw.and_then(decode_rpm);
        let gpu_fan_rpm = gpu_fan_raw.and_then(decode_rpm);
        let cpu_fan_pct = cpu_pct_raw.and_then(decode_fan_pct);
        let gpu_fan_pct = gpu_pct_raw.and_then(decode_fan_pct);
        let profile_label = profile_raw.and_then(decode_platform_profile);
        let (cpu_fan_mode, gpu_fan_mode) = match fan_behavior_raw.and_then(decode_fan_behavior) {
            Some((cpu, gpu)) => (Some(cpu), Some(gpu)),
            None => (None, None),
        };

        AcerSnapshot {
            status: WmiStatus::Ok,
            cpu_temp_c,
            gpu_temp_c,
            cpu_fan_rpm,
            gpu_fan_rpm,
            cpu_fan_pct,
            gpu_fan_pct,
            profile_raw,
            profile_label,
            fan_behavior_raw,
            cpu_fan_mode,
            gpu_fan_mode,
        }
    }

    /// Prints raw hex responses for verifying exact ANV15-52 byte layouts.
    pub fn print_probe(&self) {
        println!("=== nitro-rs read-only AcerGamingFunction probe ===");
        println!("status        : {:?}", self.init_error);
        println!(
            "instance_path : {}",
            self.instance_path.as_deref().unwrap_or("<none>")
        );

        if self.instance_path.is_none() {
            if self.init_error == WmiStatus::NeedsAdmin {
                println!("HINT: Re-run `nitro-rs.exe --probe` in an Administrator PowerShell.");
            }
            return;
        }

        let sysinfo_queries = [
            ("CPU_Temp (0x0101)", SYSINFO_CPU_TEMP),
            ("CPU_Fan  (0x0201)", SYSINFO_CPU_FAN),
            ("GPU_Fan  (0x0601)", SYSINFO_GPU_FAN),
            ("GPU_Temp (0x0A01)", SYSINFO_GPU_TEMP),
        ];
        println!("\n-- GetGamingSysInfo --");
        for (label, code) in sysinfo_queries {
            match self.call_u32_to_u64("GetGamingSysInfo", code) {
                Ok(v) => println!(
                    "  {label}: raw=0x{v:016X} | status=0x{:02X} | b1={} | b1..2={} | b2..3={}",
                    v & 0xFF,
                    (v >> 8) & 0xFF,
                    (v >> 8) & 0xFFFF,
                    (v >> 16) & 0xFFFF
                ),
                Err(e) => println!("  {label}: ERR {e:?}"),
            }
        }

        let fan_queries = [
            ("FanBeh[0x01 CPU]", FAN_BITMAP_CPU),
            ("FanBeh[0x08 GPU]", FAN_BITMAP_GPU),
            ("FanBeh[0x09 Both]", FAN_BITMAP_BOTH),
        ];
        println!("\n-- GetGamingFanBehavior --");
        for (label, code) in fan_queries {
            match self.call_u32_to_u64("GetGamingFanBehavior", code) {
                Ok(v) => {
                    let decoded = decode_fan_behavior(v)
                        .map(|(c, g)| format!("CPU={c}, GPU={g}"))
                        .unwrap_or_else(|| "n/a".into());
                    println!(
                        "  {label}: raw=0x{v:016X} | status=0x{:02X} | {decoded}",
                        v & 0xFF
                    );
                }
                Err(e) => println!("  {label}: ERR {e:?}"),
            }
        }

        println!("\n-- GetGamingFanSpeed (0..=8, status==0x00) --");
        let mut any_fan_speed = false;
        for id in 0..=8u32 {
            match self.call_u32_to_u64("GetGamingFanSpeed", id) {
                Ok(v) if (v & 0xFF) == 0 => {
                    any_fan_speed = true;
                    println!(
                        "  FanSpeed[{id}]: raw=0x{v:016X} ({}%)",
                        (v >> 8) & 0xFF
                    );
                }
                Ok(_) => {}
                Err(e) => println!("  FanSpeed[{id}]: ERR {e:?}"),
            }
        }
        if !any_fan_speed {
            println!("  (none returned status=0x00)");
        }

        println!("\n-- GetGamingProfile (0..=4) --");
        for idx in 0..=4u32 {
            match self.call_u32_to_u64("GetGamingProfile", idx) {
                Ok(v) => println!(
                    "  Profile[{idx}]: raw=0x{v:016X} | status=0x{:02X}",
                    v & 0xFF
                ),
                Err(e) => println!("  Profile[{idx}]: ERR {e:?}"),
            }
        }

        println!("\n-- GetGamingProfileSetting (0..=8, status==0x00) --");
        let mut any_prof_setting = false;
        for idx in 0..=8u32 {
            match self.call_u32_to_u64("GetGamingProfileSetting", idx) {
                Ok(v) if (v & 0xFF) == 0 => {
                    any_prof_setting = true;
                    println!("  ProfileSetting[0x{idx:02X}]: raw=0x{v:016X}");
                }
                Ok(_) => {}
                Err(e) => println!("  ProfileSetting[0x{idx:02X}]: ERR {e:?}"),
            }
        }
        if !any_prof_setting {
            println!("  (none returned status=0x00)");
        }

        println!("\n-- GetGamingMiscSetting (0x00..=0x18, status==0x00 + 0x0A/0x0B) --");
        for idx in 0x00..=0x18u32 {
            match self.call_u32_to_u64("GetGamingMiscSetting", idx) {
                Ok(v) if (v & 0xFF) == 0 || idx == 0x0A || idx == 0x0B => {
                    println!(
                        "  Misc[0x{idx:02X}]: raw=0x{v:016X} | status=0x{:02X} | b1=0x{:02X} | b2=0x{:02X}",
                        v & 0xFF,
                        (v >> 8) & 0xFF,
                        (v >> 16) & 0xFF
                    );
                }
                Ok(_) => {}
                Err(e) => println!("  Misc[0x{idx:02X}]: ERR {e:?}"),
            }
        }

        println!("\n-- GetGamingRgbKb (0..=3) --");
        for idx in 0..=3u32 {
            match self.call_u32_to_u64("GetGamingRgbKb", idx) {
                Ok(v) if (v & 0xFF) == 0 || idx == 0 => {
                    println!(
                        "  RgbKb[{idx}]: raw=0x{v:016X} | status=0x{:02X}",
                        v & 0xFF
                    );
                }
                Ok(_) => {}
                Err(e) => println!("  RgbKb[{idx}]: ERR {e:?}"),
            }
        }

        crate::personal::print_battery_and_generic_probe();
    }
}

fn extract_u64(map: &HashMap<String, Variant>, key: &str) -> Result<u64, String> {
    match map.get(key) {
        Some(Variant::UI8(v)) => Ok(*v),
        Some(Variant::I8(v)) => Ok(*v as u64),
        Some(Variant::UI4(v)) => Ok(*v as u64),
        Some(Variant::I4(v)) => Ok(*v as u32 as u64),
        Some(Variant::String(s)) => s
            .parse::<u64>()
            .map_err(|e| format!("bad {key} '{s}': {e}")),
        _ => Err(format!("unexpected output keys: {map:?}")),
    }
}

fn classify_wmi_err(msg: &str) -> WmiStatus {
    let low = msg.to_ascii_lowercase();
    if low.contains("access denied") || low.contains("0x80041003") || low.contains("80070005") {
        WmiStatus::NeedsAdmin
    } else {
        WmiStatus::Unavailable(msg.to_string())
    }
}

fn decode_temp_c(raw: u64) -> Option<u32> {
    if (raw & 0xFF) != 0 {
        return None;
    }
    let val = ((raw >> 8) & 0xFF) as u32;
    (1..=120).contains(&val).then_some(val)
}

fn decode_rpm(raw: u64) -> Option<u32> {
    if (raw & 0xFF) != 0 {
        return None;
    }
    let val = ((raw >> 8) & 0xFFFF) as u32;
    (val <= 10_000).then_some(val)
}

fn decode_fan_pct(raw: u64) -> Option<u8> {
    if (raw & 0xFF) != 0 {
        return None;
    }
    let pct = ((raw >> 8) & 0xFF) as u8;
    (pct <= 100).then_some(pct)
}

fn decode_fan_behavior(raw: u64) -> Option<(&'static str, &'static str)> {
    if (raw & 0xFF) != 0 {
        return None;
    }
    let map_mode = |bits: u64| match bits {
        1 => "Auto",
        2 => "Turbo / Max",
        3 => "Custom",
        _ => "Unknown",
    };
    let cpu = map_mode((raw >> 8) & 0x03);
    let gpu = map_mode((raw >> 14) & 0x03);
    Some((cpu, gpu))
}

fn decode_platform_profile(raw: u64) -> Option<&'static str> {
    if (raw & 0xFF) != 0 {
        return None;
    }
    match (raw >> 8) & 0xFF {
        0x00 => Some("Quiet"),
        0x01 => Some("Balanced"),
        0x04 => Some("Performance"),
        0x05 => Some("Turbo"),
        0x06 => Some("Eco"),
        _ => Some("Unknown"),
    }
}
