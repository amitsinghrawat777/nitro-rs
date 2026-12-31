use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Default)]
pub struct DriveInfo {
    pub letter: String,
    pub used_gb: f32,
    pub free_gb: f32,
    pub total_gb: f32,
}

#[derive(Debug, Clone, Default)]
pub struct DiskHealth {
    pub model: String,
    pub media_type: String,
    pub health_status: String,
    #[allow(dead_code)]
    pub operational_status: String,
    pub size_gb: f32,
    pub temp_c: Option<u32>,
    pub wear_pct: Option<u32>,
    pub power_on_hours: Option<u32>,
    #[allow(dead_code)]
    pub read_errors: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct RamModuleInfo {
    pub bank: String,
    pub capacity_gb: f32,
    pub speed_mhz: u32,
    pub manufacturer: String,
}

#[derive(Debug, Clone, Default)]
pub struct CleanupScan {
    pub total_mb: f32,
    pub temp_mb: f32,
    pub crash_dumps_mb: f32,
    pub npm_mb: f32,
    pub pip_mb: f32,
}

#[derive(Debug, Clone, Default)]
pub struct CheckupReport {
    pub last_checked: Option<String>,
    pub battery_temp_c: Option<f32>,
    pub disks: Vec<DiskHealth>,
    pub drives: Vec<DriveInfo>,
    pub ram_modules: Vec<RamModuleInfo>,
    pub cleanup: CleanupScan,
    pub error: Option<String>,
}

pub fn run_full_checkup() -> CheckupReport {
    let mut report = CheckupReport {
        cleanup: scan_cleanup_targets(),
        ..Default::default()
    };

    let script = r#"
Write-Output ("TIME|" + (Get-Date -Format 'yyyy/MM/dd HH:mm:ss'))
$bt = Get-CimInstance -Namespace root\WMI -ClassName BatteryTemperature -ErrorAction SilentlyContinue | Select-Object -First 1
if ($bt -and $bt.Temperature) { Write-Output ("BTEMP|" + $bt.Temperature) }
Get-PhysicalDisk -ErrorAction SilentlyContinue | ForEach-Object {
  $rel = $_ | Get-StorageReliabilityCounter -ErrorAction SilentlyContinue
  $sz = [math]::Round($_.Size / 1GB, 1)
  $t = if ($rel -and $null -ne $rel.Temperature) { $rel.Temperature } else { '' }
  $w = if ($rel -and $null -ne $rel.Wear) { $rel.Wear } else { '' }
  $h = if ($rel -and $null -ne $rel.PowerOnHours) { $rel.PowerOnHours } else { '' }
  $re = if ($rel -and $null -ne $rel.ReadErrorsTotal) { $rel.ReadErrorsTotal } else { '' }
  Write-Output ("DISK|$($_.FriendlyName)|$($_.MediaType)|$($_.HealthStatus)|$($_.OperationalStatus)|$sz|$t|$w|$h|$re")
}
Get-PSDrive -PSProvider FileSystem -ErrorAction SilentlyContinue | ForEach-Object {
  $tot = $_.Used + $_.Free
  if ($tot -gt 0) {
    $u = [math]::Round($_.Used / 1GB, 2)
    $f = [math]::Round($_.Free / 1GB, 2)
    $t = [math]::Round($tot / 1GB, 2)
    Write-Output ("DRV|$($_.Name):\|$u|$f|$t")
  }
}
Get-CimInstance Win32_PhysicalMemory -ErrorAction SilentlyContinue | ForEach-Object {
  $cap = [math]::Round($_.Capacity / 1GB, 1)
  $spd = if ($_.ConfiguredClockSpeed) { $_.ConfiguredClockSpeed } else { $_.Speed }
  Write-Output ("RAM|$($_.BankLabel)|$cap|$spd|$($_.Manufacturer)")
}
"#;

    let out = match Command::new("powershell")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    {
        Ok(o) => o,
        Err(e) => {
            report.error = Some(format!("Checkup PowerShell failed: {e}"));
            return report;
        }
    };

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if !stderr.is_empty() {
            report.error = Some(stderr);
        }
    }

    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let parts: Vec<&str> = line.split('|').collect();
        match parts.as_slice() {
            ["TIME", ts] => report.last_checked = Some((*ts).trim().to_string()),
            ["BTEMP", raw] => {
                if let Ok(tenths_k) = raw.trim().parse::<f32>() {
                    let c = (tenths_k / 10.0) - 273.15;
                    if (0.0..=90.0).contains(&c) {
                        report.battery_temp_c = Some(c);
                    }
                }
            }
            ["DISK", model, media, health, op, sz, temp, wear, hrs, rerr] => {
                report.disks.push(DiskHealth {
                    model: (*model).trim().to_string(),
                    media_type: (*media).trim().to_string(),
                    health_status: (*health).trim().to_string(),
                    operational_status: (*op).trim().to_string(),
                    size_gb: sz.trim().parse::<f32>().unwrap_or(0.0),
                    temp_c: temp.trim().parse::<u32>().ok(),
                    wear_pct: wear.trim().parse::<u32>().ok(),
                    power_on_hours: hrs.trim().parse::<u32>().ok(),
                    read_errors: rerr.trim().parse::<u64>().ok(),
                });
            }
            ["DRV", letter, used, free, total] => {
                report.drives.push(DriveInfo {
                    letter: (*letter).trim().to_string(),
                    used_gb: used.trim().parse::<f32>().unwrap_or(0.0),
                    free_gb: free.trim().parse::<f32>().unwrap_or(0.0),
                    total_gb: total.trim().parse::<f32>().unwrap_or(0.0),
                });
            }
            ["RAM", bank, cap, spd, mfg] => {
                report.ram_modules.push(RamModuleInfo {
                    bank: (*bank).trim().to_string(),
                    capacity_gb: cap.trim().parse::<f32>().unwrap_or(0.0),
                    speed_mhz: spd.trim().parse::<u32>().unwrap_or(0),
                    manufacturer: (*mfg).trim().to_string(),
                });
            }
            _ => {}
        }
    }

    report
}

fn cleanup_dirs() -> Option<(PathBuf, PathBuf, PathBuf, PathBuf)> {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    Some((
        local.join("Temp"),
        local.join("CrashDumps"),
        local.join("npm-cache"),
        local.join("pip"),
    ))
}

fn dir_size_bytes(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.file_type().is_symlink() {
        return 0;
    }
    if meta.is_file() {
        return meta.len();
    }
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    let mut sum = 0u64;
    for entry in entries.flatten() {
        sum = sum.saturating_add(dir_size_bytes(&entry.path()));
    }
    sum
}

pub fn scan_cleanup_targets() -> CleanupScan {
    let Some((temp, crash, npm, pip)) = cleanup_dirs() else {
        return CleanupScan::default();
    };
    let to_mb = |b: u64| b as f32 / (1024.0 * 1024.0);
    let temp_mb = to_mb(dir_size_bytes(&temp));
    let crash_dumps_mb = to_mb(dir_size_bytes(&crash));
    let npm_mb = to_mb(dir_size_bytes(&npm));
    let pip_mb = to_mb(dir_size_bytes(&pip));
    CleanupScan {
        total_mb: temp_mb + crash_dumps_mb + npm_mb + pip_mb,
        temp_mb,
        crash_dumps_mb,
        npm_mb,
        pip_mb,
    }
}

pub fn run_quick_cleanup() -> Result<(f32, CleanupScan), String> {
    let (temp, crash, npm, pip) =
        cleanup_dirs().ok_or_else(|| "LOCALAPPDATA environment variable not set".to_string())?;
    let before = scan_cleanup_targets().total_mb;

    for dir in [&temp, &crash, &npm, &pip] {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if let Ok(meta) = fs::symlink_metadata(&p) {
                    if meta.file_type().is_symlink() {
                        continue;
                    }
                    if meta.is_dir() {
                        let _ = fs::remove_dir_all(&p);
                    } else {
                        let _ = fs::remove_file(&p);
                    }
                }
            }
        }
    }

    let after = scan_cleanup_targets();
    let freed_mb = (before - after.total_mb).max(0.0);
    Ok((freed_mb, after))
}

pub fn set_battery_calibration(enable: bool) -> Result<String, String> {
    let status_byte: u8 = if enable { 1 } else { 0 };
    let script = format!(
        "$i = Get-CimInstance -Namespace root\\WMI -ClassName BatteryControl -ErrorAction Stop; \
         $r = Invoke-CimMethod -InputObject $i -MethodName SetBatteryHealthControl -Arguments @{{ uBatteryNo=[byte]1; uFunctionMask=[byte]2; uFunctionStatus=[byte]{status_byte}; uReservedIn=[byte[]]@(0,0,0,0,0) }} -ErrorAction Stop; \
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
        return Err("Administrator privileges required for Battery Calibration".into());
    }

    if !out.status.success() {
        return Err(if stderr.is_empty() { stdout } else { stderr });
    }

    if !stdout.contains("RET=0") {
        return Err(format!("SetBatteryHealthControl returned {stdout}"));
    }

    Ok(if enable {
        "Battery Calibration started (keep AC plugged in)".into()
    } else {
        "Battery Calibration stopped".into()
    })
}

#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        hwnd: isize,
        lpOperation: *const u16,
        lpFile: *const u16,
        lpParameters: *const u16,
        lpDirectory: *const u16,
        nShowCmd: i32,
    ) -> isize;
}

/// Returns the raw ShellExecuteW code. Anything above 32 means success.
fn shell_execute(verb: &str, target: &str) -> isize {
    let op: Vec<u16> = verb.encode_utf16().chain(std::iter::once(0)).collect();
    let file: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        ShellExecuteW(
            0,
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1, // SW_SHOWNORMAL
        )
    }
}

pub fn shell_open(target: &str) -> Result<(), String> {
    match shell_execute("open", target) {
        res if res > 32 => Ok(()),
        res => Err(format!("Failed to open {target} (ShellExecuteW code {res})")),
    }
}

/// Starts `exe` elevated. Waits for the UAC prompt, so declining it is reported as an error.
pub fn shell_run_as_admin(exe: &str) -> Result<(), String> {
    const SE_ERR_ACCESSDENIED: isize = 5;
    match shell_execute("runas", exe) {
        res if res > 32 => Ok(()),
        SE_ERR_ACCESSDENIED => Err("Administrator access was declined.".into()),
        res => Err(format!("Could not restart as administrator (code {res})")),
    }
}

pub fn open_battery_usage() -> Result<(), String> {
    shell_open("ms-settings:powersleep")
}

pub fn open_storage_sense() -> Result<(), String> {
    shell_open("ms-settings:storagesense")
}

pub fn open_disk_cleanup() -> Result<(), String> {
    shell_open(r"C:\Windows\System32\cleanmgr.exe")
}

pub fn open_memory_diagnostic() -> Result<(), String> {
    shell_open(r"C:\Windows\System32\mdsched.exe")
}
