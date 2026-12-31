use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const TASK_NAME: &str = "nitro-rs";

extern "system" {
    fn GetCurrentProcess() -> isize;
    fn SetProcessWorkingSetSize(
        hProcess: isize,
        dwMinimumWorkingSetSize: usize,
        dwMaximumWorkingSetSize: usize,
    ) -> i32;
}

pub fn trim_working_set() {
    unsafe {
        let handle = GetCurrentProcess();
        let _ = SetProcessWorkingSetSize(handle, usize::MAX, usize::MAX);
    }
}

pub fn is_autostart_enabled() -> bool {
    Command::new("schtasks")
        .args(["/Query", "/TN", TASK_NAME])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub fn set_autostart(enable: bool) -> Result<String, String> {
    if enable {
        let exe = std::env::current_exe().map_err(|e| format!("Failed to locate exe: {e}"))?;
        let tr = format!("\"{}\" --tray", exe.display());
        let out = Command::new("schtasks")
            .args([
                "/Create",
                "/TN",
                TASK_NAME,
                "/TR",
                &tr,
                "/SC",
                "ONLOGON",
                "/RL",
                "HIGHEST",
                "/F",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Failed to run schtasks: {e}"))?;

        if out.status.success() {
            Ok("Auto-start enabled (Admin, starts in tray)".into())
        } else {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if err.to_ascii_lowercase().contains("access is denied") {
                Err("Access denied: run nitro-rs as Administrator to register auto-start".into())
            } else if err.is_empty() {
                Err(format!("schtasks failed with {}", out.status))
            } else {
                Err(err)
            }
        }
    } else {
        let out = Command::new("schtasks")
            .args(["/Delete", "/TN", TASK_NAME, "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Failed to run schtasks: {e}"))?;

        if out.status.success() {
            Ok("Auto-start disabled".into())
        } else {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if err.is_empty() {
                Err(format!("schtasks delete failed with {}", out.status))
            } else {
                Err(err)
            }
        }
    }
}

pub fn create_start_menu_shortcut() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| format!("Failed to locate exe: {e}"))?;
    let appdata = std::env::var_os("APPDATA")
        .ok_or_else(|| "APPDATA environment variable not set".to_string())?;
    let lnk: PathBuf = PathBuf::from(appdata)
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
        .join("nitro-rs.lnk");

    let lnk_esc = lnk.to_string_lossy().replace('\'', "''");
    let exe_esc = exe.to_string_lossy().replace('\'', "''");
    let workdir_esc = exe
        .parent()
        .map(|p| p.to_string_lossy().replace('\'', "''"))
        .unwrap_or_default();

    let script = format!(
        "$ws = New-Object -ComObject WScript.Shell; \
         $s = $ws.CreateShortcut('{lnk_esc}'); \
         $s.TargetPath = '{exe_esc}'; \
         $s.WorkingDirectory = '{workdir_esc}'; \
         $s.Description = 'nitro-rs hardware monitor and fan control'; \
         $s.Save()"
    );

    let out = Command::new("powershell")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed to launch PowerShell: {e}"))?;

    if out.status.success() {
        Ok(format!("Start Menu shortcut created ({})", lnk.display()))
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() {
            format!("Shortcut creation failed with {}", out.status)
        } else {
            err
        })
    }
}
