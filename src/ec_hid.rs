use std::ffi::c_void;
use std::ptr;
use std::thread;
use std::time::Duration;

// Verified Acer Nitro ANV15-52 I2C EC-HID endpoint (HID\1025174B&Col01, EC_HID_Version 0x0600)
const ACER_VID: u16 = 0x1025;
const ACER_PID: u16 = 0x174B;
const ACER_USAGE_PAGE: u16 = 0xFF05;
const ACER_USAGE: u16 = 0x0001;
const REPORT_ID: u8 = 0xA0;
const REPORT_LEN: usize = 65;

// Cross-process mutex shared with AcerHardwareService and AcerQAAgent
const EC_HID_MUTEX_NAME: &str = "Global\\ECHIDFeatureVID_1025&PID_174B";
const MUTEX_WAIT_MS: u32 = 2000;
const HID_SETTLE_MS: u64 = 25;
const HID_RETRY_BACKOFF_MS: u64 = 120;
const HID_MAX_RETRIES: usize = 3;

const STATUS_OK: u16 = 0xE000;
const CMD_SYSTEM: u16 = 0x0000;
const CMD_USAGE_MODE: u16 = 0x0001;
const CMD_OC_PROFILE: u16 = 0x0002;

const FEAT_DATA_VERSION: u8 = 0x00;
const FEAT_AC_STATUS: u8 = 0x02;
const FEAT_OC_CAPABILITY: u8 = 0x04;
const FEAT_USAGE_MODE_CAPABILITY: u8 = 0x05;
const FEAT_USAGE_MODE_LIMIT: u8 = 0x06;

const SUBCMD_SET_USAGE_MODE: u8 = 0x01;
const SUBCMD_GET_USAGE_MODE: u8 = 0x02;
const SUBCMD_GET_OC_PROFILE: u8 = 0x02;

pub const TURBO_MIN_BATTERY_PCT: u8 = 30;

// Win32 constants
const DIGCF_PRESENT: u32 = 0x0000_0002;
const DIGCF_DEVICEINTERFACE: u32 = 0x0000_0010;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const OPEN_EXISTING: u32 = 3;
const HIDP_STATUS_SUCCESS: i32 = 0x0011_0000;
const WAIT_OBJECT_0: u32 = 0x0000_0000;
const WAIT_ABANDONED: u32 = 0x0000_0080;
const INVALID_HANDLE_VALUE: isize = -1;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

// Standard Windows Power Mode Overlay GUIDs (powrprof.dll PowerSetActiveOverlayScheme)
const OVERLAY_BETTER_BATTERY: Guid = Guid {
    data1: 0x961c_c777,
    data2: 0x2547,
    data3: 0x4f9d,
    data4: [0x81, 0x74, 0x7d, 0x86, 0x18, 0x1b, 0x8a, 0x7a],
};
const OVERLAY_BALANCED: Guid = Guid {
    data1: 0,
    data2: 0,
    data3: 0,
    data4: [0; 8],
};
const OVERLAY_BEST_PERFORMANCE: Guid = Guid {
    data1: 0xded5_74b5,
    data2: 0x45a0,
    data3: 0x4f42,
    data4: [0x87, 0x37, 0x46, 0x34, 0x5c, 0x09, 0xc2, 0x38],
};

#[repr(C)]
struct SpDeviceInterfaceData {
    cb_size: u32,
    interface_class_guid: Guid,
    flags: u32,
    reserved: usize,
}

#[repr(C)]
struct HiddAttributes {
    size: u32,
    vendor_id: u16,
    product_id: u16,
    version_number: u16,
}

#[repr(C)]
#[derive(Default)]
struct HidpCaps {
    usage: u16,
    usage_page: u16,
    input_report_byte_length: u16,
    output_report_byte_length: u16,
    feature_report_byte_length: u16,
    reserved: [u16; 17],
    number_link_collection_nodes: u16,
    number_input_button_caps: u16,
    number_input_value_caps: u16,
    number_input_data_indices: u16,
    number_output_button_caps: u16,
    number_output_value_caps: u16,
    number_output_data_indices: u16,
    number_feature_button_caps: u16,
    number_feature_value_caps: u16,
    number_feature_data_indices: u16,
}

#[repr(C)]
#[derive(Default)]
struct SystemPowerStatus {
    ac_line_status: u8,
    battery_flag: u8,
    battery_life_percent: u8,
    system_status_flag: u8,
    battery_life_time: u32,
    battery_full_life_time: u32,
}

#[link(name = "hid")]
extern "system" {
    fn HidD_GetHidGuid(hid_guid: *mut Guid);
    fn HidD_GetAttributes(hid_device_object: isize, attributes: *mut HiddAttributes) -> u8;
    fn HidD_GetPreparsedData(hid_device_object: isize, preparsed_data: *mut *mut c_void) -> u8;
    fn HidD_FreePreparsedData(preparsed_data: *mut c_void) -> u8;
    fn HidP_GetCaps(preparsed_data: *mut c_void, capabilities: *mut HidpCaps) -> i32;
    fn HidD_SetFeature(
        hid_device_object: isize,
        report_buffer: *const c_void,
        report_buffer_length: u32,
    ) -> u8;
    fn HidD_GetFeature(
        hid_device_object: isize,
        report_buffer: *mut c_void,
        report_buffer_length: u32,
    ) -> u8;
}

#[link(name = "setupapi")]
extern "system" {
    fn SetupDiGetClassDevsW(
        class_guid: *const Guid,
        enumerator: *const u16,
        hwnd_parent: isize,
        flags: u32,
    ) -> isize;
    fn SetupDiEnumDeviceInterfaces(
        device_info_set: isize,
        device_info_data: *const c_void,
        interface_class_guid: *const Guid,
        member_index: u32,
        device_interface_data: *mut SpDeviceInterfaceData,
    ) -> i32;
    fn SetupDiGetDeviceInterfaceDetailW(
        device_info_set: isize,
        device_interface_data: *mut SpDeviceInterfaceData,
        device_interface_detail_data: *mut c_void,
        device_interface_detail_data_size: u32,
        required_size: *mut u32,
        device_info_data: *mut c_void,
    ) -> i32;
    fn SetupDiDestroyDeviceInfoList(device_info_set: isize) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateFileW(
        file_name: *const u16,
        desired_access: u32,
        share_mode: u32,
        security_attributes: *const c_void,
        creation_disposition: u32,
        flags_and_attributes: u32,
        template_file: isize,
    ) -> isize;
    fn CloseHandle(handle: isize) -> i32;
    fn CreateMutexW(
        mutex_attributes: *const c_void,
        initial_owner: i32,
        name: *const u16,
    ) -> isize;
    fn WaitForSingleObject(handle: isize, milliseconds: u32) -> u32;
    fn ReleaseMutex(handle: isize) -> i32;
    fn GetLastError() -> u32;
    fn GetSystemPowerStatus(status: *mut SystemPowerStatus) -> i32;
    fn LoadLibraryW(lib_file_name: *const u16) -> isize;
    fn GetProcAddress(module: isize, proc_name: *const u8) -> *const c_void;
    fn FreeLibrary(module: isize) -> i32;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperatingMode {
    Quiet,
    Balanced,
    Performance,
    Turbo,
    Eco,
}

impl OperatingMode {
    pub const SELECTABLE_AC: [OperatingMode; 4] = [
        OperatingMode::Quiet,
        OperatingMode::Balanced,
        OperatingMode::Performance,
        OperatingMode::Turbo,
    ];

    pub fn label(self) -> &'static str {
        match self {
            OperatingMode::Quiet => "Quiet",
            OperatingMode::Balanced => "Balanced",
            OperatingMode::Performance => "Performance",
            OperatingMode::Turbo => "Turbo",
            OperatingMode::Eco => "Eco",
        }
    }

    pub fn short_badge(self) -> &'static str {
        match self {
            OperatingMode::Quiet => "QUIET",
            OperatingMode::Balanced => "BAL",
            OperatingMode::Performance => "PERF",
            OperatingMode::Turbo => "TURBO",
            OperatingMode::Eco => "ECO",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            OperatingMode::Quiet => "Whisper acoustics · 15–35W CPU · low fan noise",
            OperatingMode::Balanced => "Everyday efficiency · 25–45W CPU · adaptive cooling",
            OperatingMode::Performance => "Gaming & rendering · 30–50W CPU · elevated boost",
            OperatingMode::Turbo => "Peak overclock & power · 35–55W CPU · max EC fan ramp",
            OperatingMode::Eco => "Ultra low-power mode for maximum battery endurance",
        }
    }

    pub fn requires_ac(self) -> bool {
        matches!(self, OperatingMode::Performance | OperatingMode::Turbo)
    }

    /// Maps an `OperatingMode` to the exact Acer EC-HID v6.0 byte verified against
    /// `AcerQAAgent.exe` (`0x1403B8E80` + `0x1403B6C60`) and live `GetOCProfile(0..3)`.
    pub fn to_hid_byte(self, capability: u8) -> Option<u8> {
        match capability {
            5 => match self {
                OperatingMode::Turbo => Some(0x00),
                OperatingMode::Performance => Some(0x01),
                OperatingMode::Balanced => Some(0x02),
                OperatingMode::Quiet => Some(0x03),
                OperatingMode::Eco => Some(0x04),
            },
            4 => match self {
                OperatingMode::Turbo => Some(0x00),
                OperatingMode::Performance => Some(0x01),
                OperatingMode::Balanced => Some(0x02),
                OperatingMode::Quiet => Some(0x03),
                OperatingMode::Eco => None,
            },
            3 => match self {
                OperatingMode::Performance => Some(0x00),
                OperatingMode::Balanced => Some(0x01),
                OperatingMode::Quiet => Some(0x02),
                OperatingMode::Turbo | OperatingMode::Eco => None,
            },
            _ => None,
        }
    }

    pub fn from_hid_byte(byte: u8, capability: u8) -> Option<Self> {
        match capability {
            5 => match byte {
                0x00 => Some(OperatingMode::Turbo),
                0x01 => Some(OperatingMode::Performance),
                0x02 => Some(OperatingMode::Balanced),
                0x03 => Some(OperatingMode::Quiet),
                0x04 => Some(OperatingMode::Eco),
                _ => None,
            },
            4 => match byte {
                0x00 => Some(OperatingMode::Turbo),
                0x01 => Some(OperatingMode::Performance),
                0x02 => Some(OperatingMode::Balanced),
                0x03 => Some(OperatingMode::Quiet),
                _ => None,
            },
            3 => match byte {
                0x00 => Some(OperatingMode::Performance),
                0x01 => Some(OperatingMode::Balanced),
                0x02 => Some(OperatingMode::Quiet),
                _ => None,
            },
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum EcHidStatus {
    #[default]
    Initializing,
    Ready,
    Unavailable(String),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OcProfileInfo {
    pub index: u8,
    pub pl1_w: u16,
    pub pl2_w: u16,
    pub total_w: u16,
    pub gpu_max_w: u16,
    pub gpu_base_w: u16,
    pub whisper: bool,
    pub oc_step: u8,
}

#[derive(Debug, Clone, Default)]
pub struct OperatingModeSnapshot {
    pub status: EcHidStatus,
    pub version: Option<u16>,
    pub capability: Option<u8>,
    pub oc_capability: Option<u8>,
    pub ac_plugged: Option<bool>,
    pub mode_limit_ok: Option<bool>,
    pub battery_pct: Option<u8>,
    pub current: Option<OperatingMode>,
    pub current_raw: Option<u8>,
}

impl OperatingModeSnapshot {
    pub fn can_select(&self, mode: OperatingMode) -> Result<(), &'static str> {
        if self.status != EcHidStatus::Ready {
            return Err("Acer EC-HID device unavailable");
        }
        let Some(cap) = self.capability else {
            return Err("Operating mode capability unknown");
        };
        if mode.to_hid_byte(cap).is_none() {
            return Err("Mode not supported by this BIOS/EC");
        }
        if mode.requires_ac() {
            if self.ac_plugged == Some(false) {
                return Err("Requires AC power plugged in");
            }
            if self.mode_limit_ok == Some(false) {
                return Err("Power adapter wattage insufficient");
            }
            if mode == OperatingMode::Turbo {
                if let Some(pct) = self.battery_pct {
                    if pct < TURBO_MIN_BATTERY_PCT {
                        return Err("Turbo requires battery >= 30%");
                    }
                }
            }
        }
        Ok(())
    }

    /// The active mode, if it needs AC power but the laptop runs on battery.
    /// Unknown readings never count as "on battery".
    pub fn ac_mode_on_battery(&self) -> Option<OperatingMode> {
        if self.status != EcHidStatus::Ready || self.ac_plugged != Some(false) {
            return None;
        }
        self.current.filter(|mode| mode.requires_ac())
    }
}

struct DeviceHandle(isize);

impl Drop for DeviceHandle {
    fn drop(&mut self) {
        if self.0 != 0 && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

struct GlobalMutexGuard {
    handle: isize,
    locked: bool,
}

impl GlobalMutexGuard {
    fn acquire(name: &str, timeout_ms: u32) -> Result<Self, String> {
        let wide = to_wide(name);
        let handle = unsafe { CreateMutexW(ptr::null(), 0, wide.as_ptr()) };
        if handle == 0 {
            let err = unsafe { GetLastError() };
            return Err(format!("CreateMutexW({name}) failed: Win32 error {err}"));
        }
        let wait = unsafe { WaitForSingleObject(handle, timeout_ms) };
        match wait {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Self {
                handle,
                locked: true,
            }),
            other => {
                unsafe {
                    CloseHandle(handle);
                }
                Err(format!(
                    "Timed out acquiring Acer EC-HID mutex ({name}): wait=0x{other:X}"
                ))
            }
        }
    }
}

impl Drop for GlobalMutexGuard {
    fn drop(&mut self) {
        if self.locked && self.handle != 0 {
            unsafe {
                ReleaseMutex(self.handle);
            }
        }
        if self.handle != 0 {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

pub struct EcHidClient {
    device_path: Option<String>,
    version: Option<u16>,
    capability: Option<u8>,
    oc_capability: Option<u8>,
    status: EcHidStatus,
}

impl EcHidClient {
    pub fn connect() -> Self {
        let Some(path) = find_acer_ec_hid_path() else {
            return Self {
                device_path: None,
                version: None,
                capability: None,
                oc_capability: None,
                status: EcHidStatus::Unavailable(
                    "Acer EC-HID (VID 1025 PID 174B, UsagePage 0xFF05) not found".into(),
                ),
            };
        };

        let mut client = Self {
            device_path: Some(path),
            version: None,
            capability: None,
            oc_capability: None,
            status: EcHidStatus::Initializing,
        };

        match client.probe_static_capabilities() {
            Ok(()) => client.status = EcHidStatus::Ready,
            Err(e) => client.status = EcHidStatus::Unavailable(e),
        }

        client
    }

    fn open_rw(&self) -> Result<DeviceHandle, String> {
        let Some(path) = &self.device_path else {
            return Err("Acer EC-HID path unavailable".into());
        };
        let wide = to_wide(path);
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                0,
                0,
            )
        };
        if h == INVALID_HANDLE_VALUE || h == 0 {
            let err = unsafe { GetLastError() };
            return Err(format!("CreateFileW on EC-HID failed: Win32 error {err}"));
        }
        Ok(DeviceHandle(h))
    }

    fn transact(
        &self,
        handle: &DeviceHandle,
        tx: &[u8; REPORT_LEN],
        expected_cmd: u16,
        expected_feature: Option<u8>,
    ) -> Result<[u8; REPORT_LEN], String> {
        let mut last_err = String::new();
        for attempt in 0..HID_MAX_RETRIES {
            if attempt > 0 {
                thread::sleep(Duration::from_millis(HID_RETRY_BACKOFF_MS));
            }
            let _guard = GlobalMutexGuard::acquire(EC_HID_MUTEX_NAME, MUTEX_WAIT_MS)?;

            let ok_set = unsafe {
                HidD_SetFeature(handle.0, tx.as_ptr() as *const c_void, REPORT_LEN as u32)
            };
            if ok_set == 0 {
                let err = unsafe { GetLastError() };
                last_err = format!("HidD_SetFeature failed: Win32 error {err}");
                continue;
            }

            thread::sleep(Duration::from_millis(HID_SETTLE_MS));

            let mut rx = [0u8; REPORT_LEN];
            rx[0] = REPORT_ID;
            let ok_get = unsafe {
                HidD_GetFeature(handle.0, rx.as_mut_ptr() as *mut c_void, REPORT_LEN as u32)
            };
            if ok_get == 0 {
                let err = unsafe { GetLastError() };
                last_err = format!("HidD_GetFeature failed: Win32 error {err}");
                continue;
            }

            match validate_response(&rx, expected_cmd, expected_feature) {
                Ok(()) => return Ok(rx),
                Err(e) => last_err = e,
            }
        }

        Err(last_err)
    }

    fn probe_static_capabilities(&mut self) -> Result<(), String> {
        let handle = self.open_rw()?;

        let ver_rx = self.transact(
            &handle,
            &build_system_query(FEAT_DATA_VERSION),
            CMD_SYSTEM,
            Some(FEAT_DATA_VERSION),
        )?;
        let version = u16::from_le_bytes([ver_rx[7], ver_rx[8]]);
        if version < 0x0600 {
            return Err(format!(
                "Unsupported Acer EC-HID version 0x{version:04X} (expected >= 0x0600)"
            ));
        }

        let cap_rx = self.transact(
            &handle,
            &build_system_query(FEAT_USAGE_MODE_CAPABILITY),
            CMD_SYSTEM,
            Some(FEAT_USAGE_MODE_CAPABILITY),
        )?;
        let cap = cap_rx[7];
        if !(3..=5).contains(&cap) {
            return Err(format!(
                "Unsupported SystemUsageModeCapability={cap} (expected 3..=5)"
            ));
        }

        let oc_cap = self
            .transact(
                &handle,
                &build_system_query(FEAT_OC_CAPABILITY),
                CMD_SYSTEM,
                Some(FEAT_OC_CAPABILITY),
            )
            .ok()
            .map(|r| r[7]);

        self.version = Some(version);
        self.capability = Some(cap);
        self.oc_capability = oc_cap;
        Ok(())
    }

    pub fn read_snapshot(&self) -> OperatingModeSnapshot {
        let (win_ac, battery_pct) = query_windows_power_status();
        let mut snap = OperatingModeSnapshot {
            status: self.status.clone(),
            version: self.version,
            capability: self.capability,
            oc_capability: self.oc_capability,
            ac_plugged: win_ac,
            mode_limit_ok: None,
            battery_pct,
            current: None,
            current_raw: None,
        };

        if self.status != EcHidStatus::Ready {
            return snap;
        }
        let Ok(handle) = self.open_rw() else {
            return snap;
        };

        if let Ok(rx) = self.transact(
            &handle,
            &build_system_query(FEAT_AC_STATUS),
            CMD_SYSTEM,
            Some(FEAT_AC_STATUS),
        ) {
            snap.ac_plugged = Some(rx[7] != 0);
        }

        if let Ok(rx) = self.transact(
            &handle,
            &build_system_query(FEAT_USAGE_MODE_LIMIT),
            CMD_SYSTEM,
            Some(FEAT_USAGE_MODE_LIMIT),
        ) {
            snap.mode_limit_ok = Some(rx[7] == 1);
        }

        if let Ok(rx) = self.transact(&handle, &build_get_mode_report(), CMD_USAGE_MODE, None) {
            let raw = rx[5];
            snap.current_raw = Some(raw);
            if let Some(cap) = self.capability {
                snap.current = OperatingMode::from_hid_byte(raw, cap);
            }
        }

        snap
    }

    pub fn set_operating_mode(&self, target: OperatingMode) -> Result<String, String> {
        if self.status != EcHidStatus::Ready {
            return Err("Acer EC-HID operating mode controller is not ready".into());
        }
        let Some(cap) = self.capability else {
            return Err("Operating mode capability not probed".into());
        };
        let Some(mode_byte) = target.to_hid_byte(cap) else {
            return Err(format!(
                "{} mode is not supported (capability={cap})",
                target.label()
            ));
        };

        // Re-verify live AC, PD wattage limit, and battery % right before writing
        let live = self.read_snapshot();
        if let Err(reason) = live.can_select(target) {
            return Err(format!("Cannot switch to {}: {reason}", target.label()));
        }

        let handle = self.open_rw()?;
        let tx = build_set_mode_report(mode_byte);
        self.transact(&handle, &tx, CMD_USAGE_MODE, None)?;

        // Sync Windows Power Mode overlay (best effort, matching AcerQAAgent)
        let overlay_ok = sync_windows_power_overlay(target);

        // Give the EC a moment to latch the new table, then read back to verify
        thread::sleep(Duration::from_millis(80));
        let verify_rx = self.transact(&handle, &build_get_mode_report(), CMD_USAGE_MODE, None)?;
        let actual_raw = verify_rx[5];
        let actual = OperatingMode::from_hid_byte(actual_raw, cap);

        if actual == Some(target) {
            let overlay_note = if overlay_ok {
                match target {
                    OperatingMode::Quiet | OperatingMode::Eco => " + Power Efficiency overlay",
                    OperatingMode::Balanced => " + Balanced overlay",
                    OperatingMode::Performance | OperatingMode::Turbo => {
                        " + Best Performance overlay"
                    }
                }
            } else {
                ""
            };
            Ok(format!(
                "Operating Mode -> {} (EC-HID verified{overlay_note})",
                target.label()
            ))
        } else {
            Err(format!(
                "EC stayed in {} (raw 0x{actual_raw:02X}) instead of {} — check AC adapter & battery >= {TURBO_MIN_BATTERY_PCT}%",
                actual.map(|m| m.label()).unwrap_or("Unknown"),
                target.label()
            ))
        }
    }

    pub fn read_oc_profiles(&self) -> Vec<OcProfileInfo> {
        let mut out = Vec::new();
        if self.status != EcHidStatus::Ready {
            return out;
        }
        let Ok(handle) = self.open_rw() else {
            return out;
        };
        let count = self.oc_capability.unwrap_or(4).min(6);
        for idx in 0..count {
            let tx = build_get_oc_profile_report(idx);
            if let Ok(rx) = self.transact(&handle, &tx, CMD_OC_PROFILE, None) {
                if let Some(info) = parse_oc_profile(&rx, idx) {
                    out.push(info);
                }
            }
        }
        out
    }

    pub fn print_probe(&self) {
        println!("\n=== nitro-rs read-only Acer EC-HID Operating Mode probe ===");
        println!("status        : {:?}", self.status);
        println!(
            "device_path   : {}",
            self.device_path.as_deref().unwrap_or("<none>")
        );
        let snap = self.read_snapshot();
        println!(
            "version       : {}",
            snap.version
                .map(|v| format!("0x{v:04X}"))
                .unwrap_or_else(|| "None".into())
        );
        println!(
            "capabilities  : UsageModeCap={:?} | OCProfileCap={:?}",
            snap.capability, snap.oc_capability
        );
        println!(
            "power_state   : AC={:?} | ModeLimitOK={:?} | Battery={:?}%",
            snap.ac_plugged, snap.mode_limit_ok, snap.battery_pct
        );
        println!(
            "current_mode  : {:?} (raw={:?})",
            snap.current,
            snap.current_raw.map(|b| format!("0x{b:02X}"))
        );

        let profiles = self.read_oc_profiles();
        if !profiles.is_empty() {
            println!("-- GetOCProfile (read-only thermal/power table) --");
            for p in profiles {
                let name = snap
                    .capability
                    .and_then(|c| OperatingMode::from_hid_byte(p.index, c))
                    .map(|m| m.label())
                    .unwrap_or("Unknown");
                println!(
                    "  [{}] {:<11} PL1={}W | PL2={}W | Total={}W | GPU={}W/{}W | Whisper={} | OC_Step={}",
                    p.index,
                    name,
                    p.pl1_w,
                    p.pl2_w,
                    p.total_w,
                    p.gpu_max_w,
                    p.gpu_base_w,
                    p.whisper,
                    p.oc_step
                );
            }
        }
    }
}

fn build_system_query(feature_id: u8) -> [u8; REPORT_LEN] {
    let mut buf = [0u8; REPORT_LEN];
    buf[0] = REPORT_ID;
    buf[1] = 0x00;
    buf[2] = REPORT_ID;
    buf[3] = 0x00;
    buf[4] = 0x00;
    buf[5] = feature_id;
    buf
}

fn build_get_mode_report() -> [u8; REPORT_LEN] {
    let mut buf = [0u8; REPORT_LEN];
    buf[0] = REPORT_ID;
    buf[1] = 0x00;
    buf[2] = REPORT_ID;
    buf[3] = 0x01;
    buf[4] = 0x00;
    buf[5] = SUBCMD_GET_USAGE_MODE;
    buf
}

fn build_set_mode_report(mode_byte: u8) -> [u8; REPORT_LEN] {
    let mut buf = [0u8; REPORT_LEN];
    buf[0] = REPORT_ID;
    buf[1] = 0x00;
    buf[2] = REPORT_ID;
    buf[3] = 0x01;
    buf[4] = 0x00;
    buf[5] = SUBCMD_SET_USAGE_MODE;
    buf[6] = mode_byte;
    buf
}

fn build_get_oc_profile_report(profile_idx: u8) -> [u8; REPORT_LEN] {
    let mut buf = [0u8; REPORT_LEN];
    buf[0] = REPORT_ID;
    buf[1] = 0x00;
    buf[2] = REPORT_ID;
    buf[3] = 0x02;
    buf[4] = 0x00;
    buf[5] = SUBCMD_GET_OC_PROFILE;
    buf[6] = profile_idx;
    buf
}

fn validate_response(
    rx: &[u8; REPORT_LEN],
    expected_cmd: u16,
    expected_feature: Option<u8>,
) -> Result<(), String> {
    let status = u16::from_le_bytes([rx[1], rx[2]]);
    if status != STATUS_OK {
        return Err(format!(
            "EC-HID status error: 0x{status:04X} (expected 0x{STATUS_OK:04X})"
        ));
    }
    let cmd_id = u16::from_le_bytes([rx[3], rx[4]]);
    if cmd_id != expected_cmd {
        return Err(format!(
            "EC-HID cmd mismatch: got 0x{cmd_id:04X}, expected 0x{expected_cmd:04X}"
        ));
    }
    if let Some(feat) = expected_feature {
        if rx[5] != feat {
            return Err(format!(
                "EC-HID feature mismatch: got 0x{:02X}, expected 0x{feat:02X}",
                rx[5]
            ));
        }
    }
    Ok(())
}

fn parse_oc_profile(rx: &[u8; REPORT_LEN], idx: u8) -> Option<OcProfileInfo> {
    let pl1_w = u16::from_le_bytes([rx[7], rx[8]]);
    let pl2_w = u16::from_le_bytes([rx[9], rx[10]]);
    if pl1_w == 0xFFFF || pl2_w == 0xFFFF {
        return None;
    }
    Some(OcProfileInfo {
        index: idx,
        pl1_w,
        pl2_w,
        total_w: u16::from_le_bytes([rx[11], rx[12]]),
        gpu_max_w: u16::from_le_bytes([rx[13], rx[14]]),
        gpu_base_w: u16::from_le_bytes([rx[15], rx[16]]),
        whisper: rx[17] == 1,
        oc_step: rx[18],
    })
}

fn query_windows_power_status() -> (Option<bool>, Option<u8>) {
    let mut sps = SystemPowerStatus::default();
    let ok = unsafe { GetSystemPowerStatus(&mut sps) };
    if ok == 0 {
        return (None, None);
    }
    let ac = match sps.ac_line_status {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    };
    let pct = if sps.battery_life_percent <= 100 {
        Some(sps.battery_life_percent)
    } else {
        None
    };
    (ac, pct)
}

fn sync_windows_power_overlay(mode: OperatingMode) -> bool {
    let overlay = match mode {
        OperatingMode::Quiet | OperatingMode::Eco => OVERLAY_BETTER_BATTERY,
        OperatingMode::Balanced => OVERLAY_BALANCED,
        OperatingMode::Performance | OperatingMode::Turbo => OVERLAY_BEST_PERFORMANCE,
    };
    let lib_name = to_wide("powrprof.dll");
    let module = unsafe { LoadLibraryW(lib_name.as_ptr()) };
    if module == 0 {
        return false;
    }
    let proc = unsafe {
        GetProcAddress(
            module,
            b"PowerSetActiveOverlayScheme\0".as_ptr(),
        )
    };
    let ok = if !proc.is_null() {
        let func: extern "system" fn(*const Guid) -> u32 = unsafe { std::mem::transmute(proc) };
        func(&overlay) == 0
    } else {
        false
    };
    unsafe {
        FreeLibrary(module);
    }
    ok
}

fn find_acer_ec_hid_path() -> Option<String> {
    let mut hid_guid = Guid::default();
    unsafe {
        HidD_GetHidGuid(&mut hid_guid);
    }

    let dev_info = unsafe {
        SetupDiGetClassDevsW(
            &hid_guid,
            ptr::null(),
            0,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    };
    if dev_info == INVALID_HANDLE_VALUE || dev_info == 0 {
        return None;
    }

    let mut found: Option<String> = None;
    let mut idx = 0u32;

    loop {
        let mut if_data = SpDeviceInterfaceData {
            cb_size: std::mem::size_of::<SpDeviceInterfaceData>() as u32,
            interface_class_guid: Guid::default(),
            flags: 0,
            reserved: 0,
        };
        let has_more = unsafe {
            SetupDiEnumDeviceInterfaces(dev_info, ptr::null(), &hid_guid, idx, &mut if_data)
        };
        if has_more == 0 {
            break;
        }
        idx += 1;

        let mut required: u32 = 0;
        unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                dev_info,
                &mut if_data,
                ptr::null_mut(),
                0,
                &mut required,
                ptr::null_mut(),
            );
        }
        if required < 8 {
            continue;
        }

        let mut buf = vec![0u8; required as usize];
        // On 64-bit Windows, SP_DEVICE_INTERFACE_DETAIL_DATA_W.cbSize == 8 (4-byte DWORD + 2-byte WCHAR + 2-byte pad).
        let cb_size: u32 = if std::mem::size_of::<usize>() == 8 {
            8
        } else {
            6
        };
        buf[0..4].copy_from_slice(&cb_size.to_le_bytes());

        let detail_ok = unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                dev_info,
                &mut if_data,
                buf.as_mut_ptr() as *mut c_void,
                required,
                &mut required,
                ptr::null_mut(),
            )
        };
        if detail_ok == 0 {
            continue;
        }

        // DevicePath UTF-16 string starts at byte offset 4
        let wide_slice: Vec<u16> = buf[4..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&w| w != 0)
            .collect();
        let path = String::from_utf16_lossy(&wide_slice);

        // Open with access=0 first to inspect VID/PID/UsagePage safely
        let wide_path = to_wide(&path);
        let h = unsafe {
            CreateFileW(
                wide_path.as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                0,
                0,
            )
        };
        if h == INVALID_HANDLE_VALUE || h == 0 {
            continue;
        }
        let dev = DeviceHandle(h);

        let mut attrs = HiddAttributes {
            size: std::mem::size_of::<HiddAttributes>() as u32,
            vendor_id: 0,
            product_id: 0,
            version_number: 0,
        };
        if unsafe { HidD_GetAttributes(dev.0, &mut attrs) } == 0 {
            continue;
        }
        if attrs.vendor_id != ACER_VID || attrs.product_id != ACER_PID {
            continue;
        }

        let mut ppd: *mut c_void = ptr::null_mut();
        if unsafe { HidD_GetPreparsedData(dev.0, &mut ppd) } == 0 || ppd.is_null() {
            continue;
        }
        let mut caps = HidpCaps::default();
        let caps_status = unsafe { HidP_GetCaps(ppd, &mut caps) };
        unsafe {
            HidD_FreePreparsedData(ppd);
        }

        if caps_status == HIDP_STATUS_SUCCESS
            && caps.usage_page == ACER_USAGE_PAGE
            && caps.usage == ACER_USAGE
            && caps.feature_report_byte_length as usize == REPORT_LEN
        {
            found = Some(path);
            break;
        }
    }

    unsafe {
        SetupDiDestroyDeviceInfoList(dev_info);
    }
    found
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_byte_mapping_matches_acer_hid_v6() {
        // Capability 5 (ANV15-52): Turbo=0, Performance=1, Balanced=2, Quiet=3, Eco=4
        for (mode, byte) in [
            (OperatingMode::Turbo, 0x00),
            (OperatingMode::Performance, 0x01),
            (OperatingMode::Balanced, 0x02),
            (OperatingMode::Quiet, 0x03),
            (OperatingMode::Eco, 0x04),
        ] {
            assert_eq!(mode.to_hid_byte(5), Some(byte));
            assert_eq!(OperatingMode::from_hid_byte(byte, 5), Some(mode));
        }

        // Capability 4: Turbo=0, Performance=1, Balanced=2, Quiet=3 (Eco unsupported)
        assert_eq!(OperatingMode::Turbo.to_hid_byte(4), Some(0x00));
        assert_eq!(OperatingMode::Performance.to_hid_byte(4), Some(0x01));
        assert_eq!(OperatingMode::Balanced.to_hid_byte(4), Some(0x02));
        assert_eq!(OperatingMode::Quiet.to_hid_byte(4), Some(0x03));
        assert_eq!(OperatingMode::Eco.to_hid_byte(4), None);

        // Capability 3: Performance=0, Balanced=1, Quiet=2 (Turbo/Eco unsupported)
        assert_eq!(OperatingMode::Performance.to_hid_byte(3), Some(0x00));
        assert_eq!(OperatingMode::Turbo.to_hid_byte(3), None);

        // Unsupported capabilities fail closed
        assert_eq!(OperatingMode::Turbo.to_hid_byte(0), None);
        assert_eq!(OperatingMode::Turbo.to_hid_byte(6), None);
    }

    #[test]
    fn report_framing_and_live_captured_frames_parse_correctly() {
        let tx_turbo = build_set_mode_report(0x00);
        assert_eq!(&tx_turbo[..9], &[0xA0, 0x00, 0xA0, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00]);

        let tx_get = build_get_mode_report();
        assert_eq!(&tx_get[..9], &[0xA0, 0x00, 0xA0, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00]);

        // Live captured Performance response from ANV15-52
        let mut rx = [0xFFu8; REPORT_LEN];
        rx[0..6].copy_from_slice(&[0xA0, 0x00, 0xE0, 0x01, 0x00, 0x01]);
        assert!(validate_response(&rx, CMD_USAGE_MODE, None).is_ok());
        assert_eq!(OperatingMode::from_hid_byte(rx[5], 5), Some(OperatingMode::Performance));

        // Live captured GetOCProfile(0) Turbo frame from ANV15-52
        let mut oc_rx = [0u8; REPORT_LEN];
        let sample = [
            0xA0, 0x00, 0xE0, 0x02, 0x00, 0xFF, 0x00, 0x23, 0x00, 0x37, 0x00, 0x73, 0x00, 0x55,
            0x00, 0x3C, 0x00, 0x00, 0x0A, 0x0F,
        ];
        oc_rx[..sample.len()].copy_from_slice(&sample);
        assert!(validate_response(&oc_rx, CMD_OC_PROFILE, None).is_ok());
        let p = parse_oc_profile(&oc_rx, 0).expect("valid Turbo OC profile");
        assert_eq!(p.pl1_w, 35);
        assert_eq!(p.pl2_w, 55);
        assert_eq!(p.total_w, 115);
        assert_eq!(p.gpu_max_w, 85);
        assert_eq!(p.gpu_base_w, 60);
        assert!(!p.whisper);
        assert_eq!(p.oc_step, 10);
    }

    #[test]
    fn safety_guards_block_turbo_on_battery_or_low_charge() {
        let mut snap = OperatingModeSnapshot {
            status: EcHidStatus::Ready,
            version: Some(0x0600),
            capability: Some(5),
            oc_capability: Some(4),
            ac_plugged: Some(false),
            mode_limit_ok: Some(true),
            battery_pct: Some(85),
            current: Some(OperatingMode::Balanced),
            current_raw: Some(0x02),
        };
        assert!(snap.can_select(OperatingMode::Quiet).is_ok());
        assert!(snap.can_select(OperatingMode::Balanced).is_ok());
        assert!(snap.can_select(OperatingMode::Performance).is_err());
        assert!(snap.can_select(OperatingMode::Turbo).is_err());

        // AC plugged in, battery 25% -> Performance allowed, Turbo blocked
        snap.ac_plugged = Some(true);
        snap.battery_pct = Some(25);
        assert!(snap.can_select(OperatingMode::Performance).is_ok());
        assert!(snap.can_select(OperatingMode::Turbo).is_err());

        // AC plugged in, battery 80%, mode_limit_ok=false (weak USB-C PD) -> both blocked
        snap.battery_pct = Some(80);
        snap.mode_limit_ok = Some(false);
        assert!(snap.can_select(OperatingMode::Performance).is_err());
        assert!(snap.can_select(OperatingMode::Turbo).is_err());

        // Full AC + battery >= 30% + sufficient adapter -> all 4 allowed
        snap.mode_limit_ok = Some(true);
        assert!(snap.can_select(OperatingMode::Turbo).is_ok());
    }

    #[test]
    fn only_ac_modes_on_battery_need_a_fallback() {
        let snap = |ac_plugged, current| OperatingModeSnapshot {
            status: EcHidStatus::Ready,
            capability: Some(5),
            ac_plugged,
            current,
            ..Default::default()
        };
        use OperatingMode::*;
        for mode in [Performance, Turbo] {
            assert_eq!(snap(Some(false), Some(mode)).ac_mode_on_battery(), Some(mode));
            assert_eq!(snap(Some(true), Some(mode)).ac_mode_on_battery(), None);
            assert_eq!(snap(None, Some(mode)).ac_mode_on_battery(), None);
        }
        for mode in [Quiet, Balanced, Eco] {
            assert_eq!(snap(Some(false), Some(mode)).ac_mode_on_battery(), None);
        }
        assert_eq!(snap(Some(false), None).ac_mode_on_battery(), None);

        let mut unavailable = snap(Some(false), Some(Turbo));
        unavailable.status = EcHidStatus::Unavailable("gone".into());
        assert_eq!(unavailable.ac_mode_on_battery(), None);
    }
}
