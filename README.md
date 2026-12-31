# nitro-rs

A lightweight, native Rust hardware monitor, fan curve controller, and operating mode switcher for **Acer Nitro** laptops on Windows 11.

Built with pure native Win32 APIs and `eframe`/`egui` (`glow`) — **zero Electron, zero WebView2, zero unsigned kernel drivers**, and a single **3.82 MB** standalone executable that runs at **~30 MB RAM in the system tray** (~110 MB with the live GPU dashboard open), replacing Acer NitroSense's ~750 MB multi-process stack.

![nitro-rs dashboard, running without administrator rights](assets/dashboard.png)

---

## Quick Install (No Coding Required)

Prebuilt Windows x64 binaries are included in [`dist/`](dist/):

### Option A — Portable (1-Click Run)
1. Download **[`dist/nitro-rs.exe`](dist/nitro-rs.exe)** (single `3.82 MB` file — no installer or runtime needed).
2. **Right-click `nitro-rs.exe` → Run as administrator** for full CPU temperature, fan RPM, and fan curve control *(double-clicking without admin still enables GPU telemetry and Quiet/Balanced/Performance/Turbo switching)*.

### Option B — One-Click Windows Installer (Start Menu + Desktop Shortcut)
1. Click **Code → Download ZIP** on GitHub and extract the folder.
2. Open the **`dist`** folder and double-click **`Install-nitro-rs.bat`**.
3. It installs `nitro-rs.exe` to `%LOCALAPPDATA%\Programs\nitro-rs`, creates **Start Menu** and **Desktop** shortcuts, and offers to launch it right away.
4. To remove it later, run **`dist\Uninstall-nitro-rs.bat`**.

> **Windows SmartScreen note:** Because `nitro-rs.exe` is an unsigned open-source binary, Windows Defender SmartScreen may show *"Windows protected your PC"* on first launch. Click **More info → Run anyway** (or verify the SHA-256 hash against [`dist/SHA256SUMS.txt`](dist/SHA256SUMS.txt) / build from source below).

---

## Resource Usage vs. Acer NitroSense

Measured live on an **Acer Nitro V 15 (`ANV15-52`, Core i5-13420H, RTX 5050 Laptop GPU, 16 GB RAM, Windows 11)**:

| Metric | `nitro-rs` (Tray) | `nitro-rs` (GUI Open) | NitroSense UI *(4 Electron procs)* | Full NitroSense + Acer Stack *(19 procs)* |
| :--- | :---: | :---: | :---: | :---: |
| **Processes** | **1** | **1** | 4 | 19 |
| **Task Mgr Memory (Priv WS)** | **29.9 MB** | **78.8 MB** | 101.4 MB *(paged)* | 117.9 MB *(paged)* |
| **Working Set (RAM)** | **49.2 MB** | **110.9 MB** | 388.7 MB | 686.7 MB *(~850–970 MB open)* |
| **Committed Memory** | **92.2 MB** | **106.9 MB** | 601.2 MB | 752.5 MB |
| **Steady-State CPU (5s avg)** | **0.10%** | **0.05–0.17%** | High burst spikes | High burst spikes |
| **OS Threads** | **15** | **9–15** | 116 | 196 |
| **Kernel Handles** | **603** | **612–718** | 3,458 | 103,448+ |
| **Disk Footprint** | **3.82 MB** | **3.82 MB** | 537.1 MB | 554.5 MB+ |
| **Cold Launch Time** | Instant | **~1.5 s** | ~5–8 s | Boot-time services |

---

## Features

### Operating Mode Switching (Acer EC-HID v6.0)
- **One-click `Quiet` · `Balanced` · `Performance` · `Turbo`** directly on the Dashboard and in the system tray menu.
- Communicates directly with the Acer I2C EC-HID interface (`VID 0x1025`, `PID 0x174B`, `UsagePage 0xFF05`, `Usage 0x0001`, `ReportID 0xA0`) while acquiring Acer's cross-process global mutex (`Global\ECHIDFeatureVID_1025&PID_174B`) so it never collides with OEM services.
- Automatically syncs the matching Windows Power Mode Overlay (`PowerSetActiveOverlayScheme` — Power Efficiency / Balanced / Best Performance) and verifies the mode change via hardware read-back.
- On battery, `Performance` and `Turbo` switch to `Balanced` automatically, also while hidden in the tray. `Quiet` stays as it is.
- Enforces hardware safety checks before switching: blocks `Performance`/`Turbo` on battery or with insufficient adapter wattage, and requires `>= 30%` battery for `Turbo`.

### Fan Control & Interactive 4-Point Fan Curve (Acer WMI)
- Drives `root\WMI\AcerGamingFunction` for **Auto**, **Max / Turbo**, **Auto Curve**, and **Custom** CPU/GPU fan speeds (linked or independent).
- Interactive 4-point **Temperature (°C) × Fan Speed (%)** curve editor with draggable control nodes, presets, configurable hysteresis, live CPU/GPU thermal crosshairs, and persistence in `%APPDATA%\nitro-rs\config.ini`.
- **Built-in Thermal Safety:**
  - All manual/curve speeds are hard-clamped to `30–100%` (fans can never be set to `0%`).
  - Automatic **Thermal Failsafe**: restores fans to `Auto` immediately if `CPU >= 90°C` or `GPU >= 85°C`.
  - **Safe Exit Guard**: automatically restores fans to `Auto` on app exit or tray quit if custom/curve speeds were active.

### Live Hardware Telemetry
- **GPU (NVIDIA NVML):** Temperature, power draw (W), core & memory clocks (MHz), utilization (%), and VRAM allocation (MiB).
- **CPU & Memory:** Live dynamic Turbo Boost clock (via Windows PDH `\Processor Information(_Total)\% Processor Performance`), CPU utilization, WMI CPU/GPU sensors, and RAM usage.
- **60-Second Live Charts:** Thermal and fan RPM sparklines with hover scrubber readouts and min/max pills.
- Auto-detects laptop model badge and CPU brand/core topology at startup.

### Personal Settings & System Checkup
- **Battery Charge Limit:** Switch between **Optimized 80%** and **Full 100%** via `root\WMI\BatteryControl`.
- **Bluelight Shield™:** Hardware color-matrix blue-light filter (`Off` / `Low` / `Medium` / `High`) via Windows `Magnification.dll` with automatic restore on exit.
- **Windows Power Plans, Sticky Keys toggle, Auto-Start on Login** (elevated Scheduled Task in tray mode), and **Start Menu Shortcut** creator.
- **System Checkup:** Battery wear & cycle count health, NVMe/disk health & free space, RAM check, and a **shader-safe Quick Cleanup** (cleans temp/cache folders while explicitly preserving `NVIDIA\DXCache`).

### Automatic Updates
- Checks this repository's GitHub releases shortly after start and once a day. A newer version is downloaded over HTTPS, verified against the SHA-256 checksum GitHub publishes, and used from the next start. nitro-rs never restarts by itself.
- Turn it off under **Dashboard → App & Startup → Update automatically from GitHub**, or with `auto_update=false` in `config.ini`. With it off, nitro-rs contacts GitHub only when you click **Update now**.
- **For maintainers:** an update is offered only for a published, non-prerelease release tagged `vX.Y.Z` with the exe attached as `nitro-rs.exe`. The tag must match the version in `Cargo.toml`.

### Native Tray & Unified Branding
- Single-source vector/SSAA Nitro-RS emblem shared across the embedded Windows `.exe` multi-size `.ico` (`16/32/48/64/256`), window titlebar/taskbar icon, system tray icon, and in-app header mark.
- **Hide to Tray** trims the working set via `EmptyWorkingSet` down to ~30 MB Private WS while keeping fan curves and thermal failsafe active in the background.

---

## Compatibility

| Model Family | Telemetry & Fans (WMI) | 80% Charge Limit | Operating Modes (`Quiet`..`Turbo`) |
| :--- | :---: | :---: | :---: |
| **Acer Nitro V 15 (`ANV15-52`)** *(verified live)* | Full | Full | Full (`EC-HID v6.0`) |
| **2024–2026 Nitro V 15 / V 16 & Nitro/Predator with `HID\1025174B` (`v6.0+`)** | Full | Full | Full (`EC-HID v6.0`) |
| **2020–2023 Nitro 5 / Nitro 16 / Predator Helios** *(legacy WMI `Misc[0x0B]`)* | Full* | Full | Unavailable *(fails closed safely)* |
| **Non-Acer Windows 10/11 PCs** | GPU/CPU/RAM only | N/A | N/A |

*\*Some older models use GPU Fan ID `5` instead of `4`. Always run `nitro-rs.exe --probe` as Administrator first to verify your hardware's read-only WMI and EC-HID responses before unlocking fan writes.*

> **Note:** Features such as RGB keyboard lighting effects, Acer TrueHarmony audio EQ, and per-game auto-switching scenarios remain in official NitroSense. Keep NitroSense installed as a fallback if you use those features.

---

## Safety & Architecture

- **HVCI / VBS Safe:** Zero unsigned kernel drivers (no `WinRing0` / `InpOutx64`). Uses only standard Windows user-mode interfaces (`WMI`, `hid.dll`, `setupapi.dll`, `nvml`, `pdh.dll`, `powrprof.dll`, `Magnification.dll`).
- **Read-Only First:** Run `nitro-rs.exe --probe` to inspect every WMI and EC-HID register without writing a single byte.
- **Fail-Closed Hardware Validation:** Operating mode writes are refused unless `EC_HID_Version >= 0x0600` and `SystemUsageModeCapability` is `3..=5`.
- **Cross-Process Lock:** Every EC-HID report transaction holds `Global\ECHIDFeatureVID_1025&PID_174B` with RAII release.

---

## Building from Source

### Prerequisites
- **Windows 10 / 11 (x64)**
- **Rust toolchain** (`x86_64-pc-windows-msvc`, Rust 1.75+)
- **Visual Studio Build Tools (C++ workload)** with Windows 10/11 SDK (`rc.exe` is used by `build.rs` to embed the multi-size `.ico` and `VERSIONINFO` into `nitro-rs.exe`)

### Build & Test
```powershell
git clone https://github.com/amitsinghrawat777/nitro-rs.git
cd nitro-rs

# Run unit tests (EC-HID protocol, safety guards, icon encoder)
cargo test

# Build optimized standalone release binary (~3.7 MB, LTO + stripped)
cargo build --release
```

The standalone executable is output to:
```
target\release\nitro-rs.exe
```

---

## Usage & CLI Flags

| Command | Description |
| :--- | :--- |
| `nitro-rs.exe` | Launch the native GUI dashboard. Run as **Administrator** for WMI CPU temp & fan control (NVML GPU telemetry and EC-HID Operating Modes also work non-elevated). |
| `nitro-rs.exe --tray` | Start minimized directly to the system tray (`--minimized` alias supported). |
| `nitro-rs.exe --probe` | 100% read-only diagnostic dump of `AcerGamingFunction` WMI, `BatteryControl`, and `Acer EC-HID` capabilities + OC power tables. |
| `nitro-rs.exe --once` | Collect and print a single telemetry snapshot to stdout and exit. |

Settings and your 4-point fan curve are saved in `%APPDATA%\nitro-rs\config.ini`.

---

## Optional: Pausing Unused Acer Background Services

`nitro-rs` talks directly to Windows WMI and kernel HID drivers and does **not** depend on NitroSense's background services. If you want to reclaim ~600–725 MB of RAM without uninstalling NitroSense, you can stop the non-essential Acer services and set them to `Manual` startup in an **Administrator PowerShell** (100% reversible):

```powershell
# Close NitroSense Electron UI
Get-Process NitroSense -ErrorAction SilentlyContinue | Stop-Process -Force

# Set non-essential Acer services to Manual and stop them
$services = @(
    "ASMSvc", "AASSvc", "AcerServiceSvc", "AcerEZSvc",
    "AcerCCAgentSvis", "AcerDIAgentSvis",
    "AcerPixyService", "AcerARTAIMMXService", "AcerARTAIMMXDriverService"
)
foreach ($s in $services) {
    Stop-Service -Name $s -Force -ErrorAction SilentlyContinue
    Set-Service  -Name $s -StartupType Manual -ErrorAction SilentlyContinue
}
Get-Process AcerAgentService,AcerHardwareService,AcerSysMonitorService,AcerSysHardwareService,AcerService -ErrorAction SilentlyContinue | Stop-Process -Force
```

*(Keeping `AcerQAAgentSvis` and `AcerLightingService` running preserves your physical Mode/Nitro keyboard hotkey, Fn-key OSD, and keyboard RGB lighting.)*

To restore all services back to `Automatic` at any time:
```powershell
$services = @(
    "ASMSvc", "AASSvc", "AcerServiceSvc", "AcerEZSvc",
    "AcerCCAgentSvis", "AcerDIAgentSvis",
    "AcerPixyService", "AcerARTAIMMXService", "AcerARTAIMMXDriverService"
)
foreach ($s in $services) {
    Set-Service   -Name $s -StartupType Automatic -ErrorAction SilentlyContinue
    Start-Service -Name $s -ErrorAction SilentlyContinue
}
```

---

## Project Layout

```text
nitro-rs/
├── build.rs              # Generates multi-size .ico & embeds Win32 VERSIONINFO via rc.exe
├── Cargo.toml            # Minimal dependencies (eframe, nvml-wrapper, sysinfo, wmi, serde, tray-icon)
├── assets/
│   └── dashboard.png
├── dist/
│   ├── nitro-rs.exe          # Prebuilt standalone Windows x64 release binary (~3.7 MB)
│   ├── Install-nitro-rs.bat  # One-click installer (Start Menu + Desktop shortcuts)
│   ├── Uninstall-nitro-rs.bat
│   └── SHA256SUMS.txt        # SHA-256 checksum for nitro-rs.exe
└── src/
    ├── main.rs           # Entry point, CLI flags (--probe, --once, --tray), window setup
    ├── ec_hid.rs         # Acer EC-HID v6.0 Operating Mode controller + Power Overlay sync
    ├── acer_wmi.rs       # root\WMI\AcerGamingFunction telemetry & clamped fan control
    ├── telemetry.rs      # Background polling worker, PDH boost clock, curve engine & failsafe
    ├── ui.rs             # Native egui Dashboard, Personal Settings, and Checkup UI
    ├── tray.rs           # System tray icon, mode/fan quick menu, native Win32 show/hide
    ├── personal.rs       # 80% BatteryControl WMI, Magnification.dll Bluelight Shield, StickyKeys
    ├── checkup.rs        # Battery/storage/RAM health checks & shader-safe Quick Cleanup
    ├── config.rs         # %APPDATA%\nitro-rs\config.ini loader/saver & curve evaluator
    ├── updater.rs        # Verified automatic updates from GitHub releases
    ├── single_instance.rs # One running copy; elevated launch replaces a normal one
    ├── power_plan.rs     # Windows powercfg plan listing & switching
    ├── autostart.rs      # Elevated Scheduled Task auto-start, Start Menu shortcut, WS trim
    ├── branding.rs       # Unified tray/window/header icon bindings
    └── branding_icon.rs  # Pure-std 4x4 SSAA emblem renderer & multi-size .ico encoder
```

---

## Disclaimer

This project is an independent open-source utility and is not affiliated with or endorsed by Acer Inc. Hardware control utilities interact with firmware power and cooling interfaces — always verify your model with `--probe` first and monitor temperatures under load.

## License

MIT — see [LICENSE](LICENSE).
