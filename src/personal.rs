use serde::Deserialize;
use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::process::Command;
use wmi::{COMLibrary, WMIConnection};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

// ============================================================================
// 1. Battery Health (read-only WMI queries on root\WMI)
// ============================================================================

#[derive(Debug, Clone, Default)]
pub struct BatteryHealth {
    pub full_charged_mwh: Option<u32>,
    pub designed_mwh: Option<u32>,
    pub remaining_mwh: Option<u32>,
    pub voltage_mv: Option<u32>,
    pub cycle_count: Option<u32>,
    pub charging: Option<bool>,
    pub power_online: Option<bool>,
}

impl BatteryHealth {
    pub fn charge_pct(&self) -> Option<f32> {
        match (self.remaining_mwh, self.full_charged_mwh) {
            (Some(rem), Some(full)) if full > 0 => {
                Some(((rem as f32 / full as f32) * 100.0).clamp(0.0, 100.0))
            }
            _ => None,
        }
    }

    pub fn health_pct(&self) -> Option<f32> {
        match (self.full_charged_mwh, self.designed_mwh) {
            (Some(full), Some(des)) if des > 0 => {
                Some(((full as f32 / des as f32) * 100.0).clamp(0.0, 100.0))
            }
            _ => None,
        }
    }
}

#[derive(Deserialize)]
#[allow(non_snake_case)]
struct WmiFullCap {
    FullChargedCapacity: u32,
}

#[derive(Deserialize)]
#[allow(non_snake_case)]
struct WmiStaticData {
    DesignedCapacity: u32,
}

#[derive(Deserialize)]
#[allow(non_snake_case)]
struct WmiCycleCount {
    CycleCount: u32,
}

#[derive(Deserialize)]
#[allow(non_snake_case)]
struct WmiBatteryStatus {
    RemainingCapacity: u32,
    Voltage: u32,
    Charging: bool,
    PowerOnline: bool,
}

pub fn query_battery_health(conn: &WMIConnection) -> BatteryHealth {
    let mut h = BatteryHealth::default();

    if let Ok(rows) =
        conn.raw_query::<WmiFullCap>("SELECT FullChargedCapacity FROM BatteryFullChargedCapacity")
    {
        if let Some(r) = rows.into_iter().next() {
            h.full_charged_mwh = Some(r.FullChargedCapacity);
        }
    }

    if let Ok(rows) =
        conn.raw_query::<WmiStaticData>("SELECT DesignedCapacity FROM BatteryStaticData")
    {
        if let Some(r) = rows.into_iter().next() {
            h.designed_mwh = Some(r.DesignedCapacity);
        }
    }

    if let Ok(rows) =
        conn.raw_query::<WmiCycleCount>("SELECT CycleCount FROM BatteryCycleCount")
    {
        if let Some(r) = rows.into_iter().next() {
            h.cycle_count = Some(r.CycleCount);
        }
    }

    if let Ok(rows) = conn.raw_query::<WmiBatteryStatus>(
        "SELECT RemainingCapacity, Voltage, Charging, PowerOnline FROM BatteryStatus",
    ) {
        if let Some(r) = rows.into_iter().next() {
            h.remaining_mwh = Some(r.RemainingCapacity);
            h.voltage_mv = Some(r.Voltage);
            h.charging = Some(r.Charging);
            h.power_online = Some(r.PowerOnline);
        }
    }

    h
}

// ============================================================================
// 2. 80% Optimized Battery Charging (root\WMI\BatteryControl)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChargeLimitState {
    Unknown,
    NeedsAdmin,
    Optimized80,
    Full100,
    Unsupported(String),
}

pub fn get_battery_charge_limit() -> ChargeLimitState {
    let script = "$i = Get-CimInstance -Namespace root\\WMI -ClassName BatteryControl -ErrorAction Stop; \
                  $r = Invoke-CimMethod -InputObject $i -MethodName GetBatteryHealthControlStatus -Arguments @{ uBatteryNo=[byte]1; uFunctionQuery=[byte]1; uReserved=[byte[]]@(0,0) } -ErrorAction Stop; \
                  \"LIST=$($r.uFunctionList);STATUS=$($r.uFunctionStatus -join ',');RET=$($r.uReturn -join ',')\"";

    let out = match Command::new("powershell")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    {
        Ok(o) => o,
        Err(e) => return ChargeLimitState::Unsupported(format!("PowerShell failed: {e}")),
    };

    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let combined = format!("{stdout} {stderr}").to_ascii_lowercase();

    if combined.contains("access denied")
        || combined.contains("0x80041003")
        || combined.contains("access is denied")
    {
        return ChargeLimitState::NeedsAdmin;
    }

    if !out.status.success() {
        return ChargeLimitState::Unsupported(if stderr.is_empty() { stdout } else { stderr });
    }

    if let Some(status_part) = stdout
        .split(';')
        .find_map(|seg| seg.strip_prefix("STATUS="))
    {
        let first = status_part
            .split(',')
            .next()
            .unwrap_or("")
            .trim()
            .parse::<u8>();
        match first {
            Ok(1) => ChargeLimitState::Optimized80,
            Ok(0) => ChargeLimitState::Full100,
            _ => ChargeLimitState::Unsupported(stdout),
        }
    } else {
        ChargeLimitState::Unsupported(stdout)
    }
}

pub fn set_battery_charge_limit(limit_80: bool) -> Result<ChargeLimitState, String> {
    let status_byte: u8 = if limit_80 { 1 } else { 0 };
    let script = format!(
        "$i = Get-CimInstance -Namespace root\\WMI -ClassName BatteryControl -ErrorAction Stop; \
         $r = Invoke-CimMethod -InputObject $i -MethodName SetBatteryHealthControl -Arguments @{{ uBatteryNo=[byte]1; uFunctionMask=[byte]1; uFunctionStatus=[byte]{status_byte}; uReservedIn=[byte[]]@(0,0,0,0,0) }} -ErrorAction Stop; \
         \"RET=$($r.uReturn)\""
    );

    let out = Command::new("powershell")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed to invoke PowerShell: {e}"))?;

    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let combined = format!("{stdout} {stderr}").to_ascii_lowercase();

    if combined.contains("access denied")
        || combined.contains("0x80041003")
        || combined.contains("access is denied")
    {
        return Err("Administrator privileges required for BatteryControl".into());
    }

    if !out.status.success() {
        return Err(if stderr.is_empty() { stdout } else { stderr });
    }

    if !stdout.contains("RET=0") {
        return Err(format!("SetBatteryHealthControl returned {stdout}"));
    }

    Ok(get_battery_charge_limit())
}

/// Read-only `--probe` extension for `BatteryControl` and `AcerGenericMethod`.
pub fn print_battery_and_generic_probe() {
    println!("\n-- BatteryControl (GetBatteryHealthControlStatus) --");
    let script_batt = "$i = Get-CimInstance -Namespace root\\WMI -ClassName BatteryControl -ErrorAction Stop; \
                       $r = Invoke-CimMethod -InputObject $i -MethodName GetBatteryHealthControlStatus -Arguments @{ uBatteryNo=[byte]1; uFunctionQuery=[byte]1; uReserved=[byte[]]@(0,0) } -ErrorAction Stop; \
                       \"LIST=$($r.uFunctionList);STATUS=$($r.uFunctionStatus -join ',');RET=$($r.uReturn -join ',')\"";
    match Command::new("powershell")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", script_batt])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    {
        Ok(o) if o.status.success() => {
            println!("  {}", String::from_utf8_lossy(&o.stdout).trim());
        }
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
            println!("  ERR: {err}");
        }
        Err(e) => println!("  ERR: {e}"),
    }

    println!("\n-- AcerGenericMethod.GetFunction (0..=15, status==0x00) --");
    let script_gen = "$i = Get-CimInstance -Namespace root\\WMI -ClassName AcerGenericMethod -ErrorAction Stop; \
                      0..15 | ForEach-Object { \
                        $r = Invoke-CimMethod -InputObject $i -MethodName GetFunction -Arguments @{ uiInput=[uint32]$_ } -ErrorAction SilentlyContinue; \
                        if ($r -and (([uint64]$r.uiOutput -band 0xFF) -eq 0)) { \
                          '  Generic[0x{0:X2}]: raw=0x{1:X16}' -f $_, [uint64]$r.uiOutput \
                        } \
                      }";
    match Command::new("powershell")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", script_gen])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    {
        Ok(o) if o.status.success() => {
            let s = String::from_utf8_lossy(&o.stdout);
            if s.trim().is_empty() {
                println!("  (none returned status=0x00)");
            } else {
                print!("{s}");
            }
        }
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
            println!("  ERR: {err}");
        }
        Err(e) => println!("  ERR: {e}"),
    }

    if let Ok(com) = COMLibrary::new() {
        if let Ok(conn) = WMIConnection::with_namespace_path("root\\WMI", com) {
            let h = query_battery_health(&conn);
            println!("\n-- BatteryHealth WMI --");
            println!("  {h:?}");
        }
    }
}

// ============================================================================
// 3. Sticky Keys (Win32 user32.dll SystemParametersInfoW)
// ============================================================================

const SPI_GETSTICKYKEYS: u32 = 0x003A;
const SPI_SETSTICKYKEYS: u32 = 0x003B;
const SKF_STICKYKEYSON: u32 = 0x0000_0001;
const SPIF_UPDATEINIFILE: u32 = 0x01;
const SPIF_SENDCHANGE: u32 = 0x02;

#[repr(C)]
struct StickyKeys {
    cb_size: u32,
    dw_flags: u32,
}

#[link(name = "user32")]
extern "system" {
    fn SystemParametersInfoW(
        uiAction: u32,
        uiParam: u32,
        pvParam: *mut c_void,
        fWinIni: u32,
    ) -> i32;
    fn GetDC(hWnd: isize) -> isize;
    fn ReleaseDC(hWnd: isize, hDC: isize) -> i32;
}

pub fn get_sticky_keys() -> Result<bool, String> {
    let mut sk = StickyKeys {
        cb_size: std::mem::size_of::<StickyKeys>() as u32,
        dw_flags: 0,
    };
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETSTICKYKEYS,
            sk.cb_size,
            (&mut sk as *mut StickyKeys).cast::<c_void>(),
            0,
        )
    };
    if ok == 0 {
        return Err("SPI_GETSTICKYKEYS failed".into());
    }
    Ok((sk.dw_flags & SKF_STICKYKEYSON) != 0)
}

pub fn set_sticky_keys(enabled: bool) -> Result<bool, String> {
    let mut sk = StickyKeys {
        cb_size: std::mem::size_of::<StickyKeys>() as u32,
        dw_flags: 0,
    };
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETSTICKYKEYS,
            sk.cb_size,
            (&mut sk as *mut StickyKeys).cast::<c_void>(),
            0,
        )
    };
    if ok == 0 {
        return Err("SPI_GETSTICKYKEYS failed".into());
    }

    if enabled {
        sk.dw_flags |= SKF_STICKYKEYSON;
    } else {
        sk.dw_flags &= !SKF_STICKYKEYSON;
    }

    let ok_set = unsafe {
        SystemParametersInfoW(
            SPI_SETSTICKYKEYS,
            sk.cb_size,
            (&mut sk as *mut StickyKeys).cast::<c_void>(),
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        )
    };
    if ok_set == 0 {
        return Err("SPI_SETSTICKYKEYS failed".into());
    }
    Ok(enabled)
}

// ============================================================================
// 4. Bluelight Shield (Magnification.dll primary + gdi32 Gamma fallback)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BluelightLevel {
    #[default]
    Off,
    Low,
    Medium,
    High,
}

#[repr(C)]
#[derive(Clone)]
struct GammaRamp {
    red: [u16; 256],
    green: [u16; 256],
    blue: [u16; 256],
}

#[link(name = "gdi32")]
extern "system" {
    fn GetDeviceGammaRamp(hdc: isize, lpRamp: *mut c_void) -> i32;
    fn SetDeviceGammaRamp(hdc: isize, lpRamp: *const c_void) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryA(lpLibFileName: *const u8) -> isize;
    fn FreeLibrary(hLibModule: isize) -> i32;
    fn GetProcAddress(hModule: isize, lpProcName: *const u8) -> *const c_void;
}

#[repr(C)]
struct MagColorEffect {
    transform: [[f32; 5]; 5],
}

type MagInitFn = unsafe extern "system" fn() -> i32;
type MagUninitFn = unsafe extern "system" fn() -> i32;
type MagSetEffectFn = unsafe extern "system" fn(*const MagColorEffect) -> i32;

struct MagApi {
    module: isize,
    init: MagInitFn,
    uninit: MagUninitFn,
    set_effect: MagSetEffectFn,
    initialized: bool,
}

impl MagApi {
    fn load() -> Option<Self> {
        let module = unsafe { LoadLibraryA(b"Magnification.dll\0".as_ptr()) };
        if module == 0 {
            return None;
        }
        unsafe {
            let p_init = GetProcAddress(module, b"MagInitialize\0".as_ptr());
            let p_uninit = GetProcAddress(module, b"MagUninitialize\0".as_ptr());
            let p_set = GetProcAddress(module, b"MagSetFullscreenColorEffect\0".as_ptr());
            if p_init.is_null() || p_uninit.is_null() || p_set.is_null() {
                let _ = FreeLibrary(module);
                return None;
            }
            Some(Self {
                module,
                init: std::mem::transmute::<*const c_void, MagInitFn>(p_init),
                uninit: std::mem::transmute::<*const c_void, MagUninitFn>(p_uninit),
                set_effect: std::mem::transmute::<*const c_void, MagSetEffectFn>(p_set),
                initialized: false,
            })
        }
    }

    fn ensure_init(&mut self) -> Result<(), String> {
        if !self.initialized {
            let ok = unsafe { (self.init)() };
            if ok == 0 {
                return Err("MagInitialize failed".into());
            }
            self.initialized = true;
        }
        Ok(())
    }

    fn apply_rgb(&mut self, r: f32, g: f32, b: f32) -> Result<(), String> {
        self.ensure_init()?;
        let effect = MagColorEffect {
            transform: [
                [r, 0.0, 0.0, 0.0, 0.0],
                [0.0, g, 0.0, 0.0, 0.0],
                [0.0, 0.0, b, 0.0, 0.0],
                [0.0, 0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 0.0, 1.0],
            ],
        };
        let ok = unsafe { (self.set_effect)(&effect as *const MagColorEffect) };
        if ok == 0 {
            Err("MagSetFullscreenColorEffect failed".into())
        } else {
            Ok(())
        }
    }

    fn reset_and_uninit(&mut self) {
        if self.initialized {
            let _ = self.apply_rgb(1.0, 1.0, 1.0);
            unsafe {
                let _ = (self.uninit)();
            }
            self.initialized = false;
        }
    }
}

impl Drop for MagApi {
    fn drop(&mut self) {
        self.reset_and_uninit();
        if self.module != 0 {
            unsafe {
                let _ = FreeLibrary(self.module);
            }
            self.module = 0;
        }
    }
}

pub struct BluelightController {
    mag: Option<MagApi>,
    original_gamma: Option<GammaRamp>,
    pub level: BluelightLevel,
}

impl BluelightController {
    pub fn new() -> Self {
        Self {
            mag: MagApi::load(),
            original_gamma: read_desktop_gamma(),
            level: BluelightLevel::Off,
        }
    }

    pub fn set_level(&mut self, level: BluelightLevel) -> Result<String, String> {
        let (r, g, b) = match level {
            BluelightLevel::Off => (1.0, 1.0, 1.0),
            BluelightLevel::Low => (1.0, 0.92, 0.80),
            BluelightLevel::Medium => (1.0, 0.84, 0.62),
            BluelightLevel::High => (1.0, 0.75, 0.45),
        };

        let label = match level {
            BluelightLevel::Off => "Bluelight Shield: Off (original display colors)",
            BluelightLevel::Low => "Bluelight Shield: Low filter active",
            BluelightLevel::Medium => "Bluelight Shield: Medium filter active",
            BluelightLevel::High => "Bluelight Shield: High filter active",
        };

        if let Some(ref mut mag) = self.mag {
            if level == BluelightLevel::Off {
                mag.reset_and_uninit();
                self.level = BluelightLevel::Off;
                return Ok(label.into());
            }
            if mag.apply_rgb(r, g, b).is_ok() {
                self.level = level;
                return Ok(label.into());
            }
        }

        let base = self
            .original_gamma
            .clone()
            .unwrap_or_else(identity_gamma_ramp);
        let ramp = if level == BluelightLevel::Off {
            base
        } else {
            scale_gamma_ramp(&base, r, g, b.max(0.52))
        };
        write_desktop_gamma(&ramp)?;
        self.level = level;
        Ok(label.into())
    }

    pub fn restore(&mut self) {
        if self.level != BluelightLevel::Off {
            if let Some(ref mut mag) = self.mag {
                mag.reset_and_uninit();
            }
            if let Some(ref orig) = self.original_gamma {
                let _ = write_desktop_gamma(orig);
            }
            self.level = BluelightLevel::Off;
        }
    }
}

impl Drop for BluelightController {
    fn drop(&mut self) {
        self.restore();
    }
}

fn identity_gamma_ramp() -> GammaRamp {
    let mut ramp = GammaRamp {
        red: [0; 256],
        green: [0; 256],
        blue: [0; 256],
    };
    for i in 0..256 {
        let val = (i as u32 * 257).min(65535) as u16;
        ramp.red[i] = val;
        ramp.green[i] = val;
        ramp.blue[i] = val;
    }
    ramp
}

fn scale_gamma_ramp(base: &GammaRamp, r: f32, g: f32, b: f32) -> GammaRamp {
    let mut out = base.clone();
    for i in 0..256 {
        out.red[i] = ((base.red[i] as f32) * r).round().clamp(0.0, 65535.0) as u16;
        out.green[i] = ((base.green[i] as f32) * g).round().clamp(0.0, 65535.0) as u16;
        out.blue[i] = ((base.blue[i] as f32) * b).round().clamp(0.0, 65535.0) as u16;
    }
    out
}

fn read_desktop_gamma() -> Option<GammaRamp> {
    let hdc = unsafe { GetDC(0) };
    if hdc == 0 {
        return None;
    }
    let mut ramp = identity_gamma_ramp();
    let ok = unsafe { GetDeviceGammaRamp(hdc, (&mut ramp as *mut GammaRamp).cast::<c_void>()) };
    unsafe {
        ReleaseDC(0, hdc);
    }
    (ok != 0).then_some(ramp)
}

fn write_desktop_gamma(ramp: &GammaRamp) -> Result<(), String> {
    let hdc = unsafe { GetDC(0) };
    if hdc == 0 {
        return Err("GetDC(0) failed".into());
    }
    let ok = unsafe { SetDeviceGammaRamp(hdc, (ramp as *const GammaRamp).cast::<c_void>()) };
    unsafe {
        ReleaseDC(0, hdc);
    }
    if ok == 0 {
        Err("SetDeviceGammaRamp failed (display driver may block gamma ramps)".into())
    } else {
        Ok(())
    }
}

pub fn open_windows_night_light() -> Result<(), String> {
    crate::checkup::shell_open("ms-settings:nightlight")
}
