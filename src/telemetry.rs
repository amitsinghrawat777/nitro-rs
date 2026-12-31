use crate::acer_wmi::{
    AcerSnapshot, AcerWmiClient, FanMode, THERMAL_FAILSAFE_CPU_C, THERMAL_FAILSAFE_GPU_C,
};
use crate::config::FanCurveConfig;
use crate::ec_hid::{EcHidClient, OperatingMode, OperatingModeSnapshot};
use crate::personal::{query_battery_health, BatteryHealth};
use nvml_wrapper::enum_wrappers::device::{Clock, TemperatureSensor};
use nvml_wrapper::Nvml;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr;
use std::sync::{
    mpsc::{self, RecvTimeoutError, Sender},
    Arc, RwLock,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

pub const MAX_HISTORY_SAMPLES: usize = 60;
const CURVE_COOLDOWN: Duration = Duration::from_secs(3);
const PDH_FMT_DOUBLE: u32 = 0x0000_0200;
/// Consecutive polls without a CPU temperature before manual/curve fans go back to Auto.
const MAX_CPU_TEMP_MISSES: u32 = 3;
/// Pause between attempts when the EC refuses to leave an AC-only mode on battery.
const BATTERY_FALLBACK_RETRY: Duration = Duration::from_secs(10);

/// Switches from Performance or Turbo to Balanced while the laptop runs on battery.
#[derive(Debug, Default)]
struct BatteryFallback {
    last_attempt: Option<Instant>,
}

impl BatteryFallback {
    /// Returns the mode to leave, if a switch to Balanced should be tried now.
    fn check(&mut self, mode: &OperatingModeSnapshot, now: Instant) -> Option<OperatingMode> {
        let Some(from) = mode.ac_mode_on_battery() else {
            self.last_attempt = None;
            return None;
        };
        if self
            .last_attempt
            .is_some_and(|t| now.duration_since(t) < BATTERY_FALLBACK_RETRY)
        {
            return None;
        }
        self.last_attempt = Some(now);
        Some(from)
    }
}

fn switch_to_battery_mode(ec_hid: &EcHidClient, from: OperatingMode) -> Result<String, String> {
    match ec_hid.set_operating_mode(OperatingMode::Balanced) {
        Ok(_) => Ok(format!(
            "Running on battery: switched from {} to Balanced",
            from.label()
        )),
        Err(e) => Err(format!(
            "Running on battery, but {} could not be switched to Balanced, retrying ({e})",
            from.label()
        )),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FailsafeReason {
    TooHot,
    CpuSensorLost,
    /// An earlier restore to Auto failed, so it must be tried again.
    RestoreRetry,
}

/// Decides when manual/curve fan speeds must be handed back to the firmware (Auto).
#[derive(Debug, Default)]
struct FanFailsafe {
    cpu_misses: u32,
    restore_pending: bool,
}

impl FanFailsafe {
    /// Call once per poll. `managed` is true while nitro-rs holds custom or curve speeds.
    fn check(
        &mut self,
        managed: bool,
        cpu_temp_c: Option<u32>,
        gpu_temp_c: Option<u32>,
    ) -> Option<FailsafeReason> {
        if !managed {
            self.reset();
            return None;
        }

        // `None >= Some(limit)` is false, so a missing reading must be counted explicitly.
        self.cpu_misses = match cpu_temp_c {
            Some(_) => 0,
            None => self.cpu_misses.saturating_add(1),
        };

        if cpu_temp_c.is_some_and(|t| t >= THERMAL_FAILSAFE_CPU_C)
            || gpu_temp_c.is_some_and(|t| t >= THERMAL_FAILSAFE_GPU_C)
        {
            Some(FailsafeReason::TooHot)
        } else if self.cpu_misses >= MAX_CPU_TEMP_MISSES {
            Some(FailsafeReason::CpuSensorLost)
        } else if self.restore_pending {
            Some(FailsafeReason::RestoreRetry)
        } else {
            None
        }
    }

    /// Records whether the restore to Auto worked. A failed one is retried on the next poll.
    fn restore_attempted(&mut self, succeeded: bool) {
        self.restore_pending = !succeeded;
    }

    fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Temperatures that drive the fan curve, or `None` to hold the current speeds.
///
/// The CPU reading is required. The GPU reading may be missing for good reasons (GPU switched
/// off), so its fan then follows the hotter of the CPU and the last known GPU temperature.
fn curve_inputs(
    cpu_temp_c: Option<u32>,
    gpu_temp_c: Option<u32>,
    last_gpu_temp_c: Option<u32>,
) -> Option<(u32, u32)> {
    let cpu = cpu_temp_c?;
    let gpu = gpu_temp_c.unwrap_or_else(|| cpu.max(last_gpu_temp_c.unwrap_or(0)));
    Some((cpu, gpu))
}

fn failsafe_message(
    reason: FailsafeReason,
    cpu_temp_c: Option<u32>,
    gpu_temp_c: Option<u32>,
    restore: &Result<String, String>,
) -> String {
    let fmt = |t: Option<u32>| t.map_or_else(|| "no reading".to_string(), |t| format!("{t}°C"));
    let cause = match reason {
        FailsafeReason::TooHot => "THERMAL FAILSAFE",
        FailsafeReason::CpuSensorLost => "SENSOR FAILSAFE: CPU temperature lost",
        FailsafeReason::RestoreRetry => "FAILSAFE: retrying restore to Auto",
    };
    let outcome = match restore {
        Ok(_) => "Restored fans to Auto".to_string(),
        Err(e) => format!("Could not restore fans to Auto, retrying ({e})"),
    };
    format!(
        "{cause} (CPU {} / GPU {}) — {outcome}",
        fmt(cpu_temp_c),
        fmt(gpu_temp_c)
    )
}

#[repr(C)]
struct PdhFmtCountervalueDouble {
    c_status: u32,
    double_value: f64,
}

#[link(name = "pdh")]
extern "system" {
    fn PdhOpenQueryW(data_source: *const u16, user_data: usize, query: *mut *mut c_void) -> u32;
    fn PdhAddEnglishCounterW(
        query: *mut c_void,
        full_counter_path: *const u16,
        user_data: usize,
        counter: *mut *mut c_void,
    ) -> u32;
    fn PdhCollectQueryData(query: *mut c_void) -> u32;
    fn PdhGetFormattedCounterValue(
        counter: *mut c_void,
        format: u32,
        counter_type: *mut u32,
        value: *mut PdhFmtCountervalueDouble,
    ) -> u32;
    fn PdhCloseQuery(query: *mut c_void) -> u32;
}

struct CpuBoostClock {
    query: *mut c_void,
    counter: *mut c_void,
    base_mhz: u32,
}

impl CpuBoostClock {
    fn new(base_mhz: u32) -> Option<Self> {
        if base_mhz == 0 {
            return None;
        }
        let mut query: *mut c_void = ptr::null_mut();
        if unsafe { PdhOpenQueryW(ptr::null(), 0, &mut query) } != 0 || query.is_null() {
            return None;
        }
        let path: Vec<u16> = "\\Processor Information(_Total)\\% Processor Performance"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut counter: *mut c_void = ptr::null_mut();
        if unsafe { PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) } != 0
            || counter.is_null()
        {
            unsafe {
                PdhCloseQuery(query);
            }
            return None;
        }
        // Prime first sample (rate counter needs 2 collections)
        let _ = unsafe { PdhCollectQueryData(query) };
        Some(Self {
            query,
            counter,
            base_mhz,
        })
    }

    fn read_mhz(&self) -> Option<u32> {
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return None;
        }
        let mut val = PdhFmtCountervalueDouble {
            c_status: 0,
            double_value: 0.0,
        };
        if unsafe {
            PdhGetFormattedCounterValue(self.counter, PDH_FMT_DOUBLE, ptr::null_mut(), &mut val)
        } != 0
        {
            return None;
        }
        if val.double_value > 1.0 && val.double_value < 500.0 {
            Some(((self.base_mhz as f64 * val.double_value) / 100.0).round() as u32)
        } else {
            None
        }
    }
}

impl Drop for CpuBoostClock {
    fn drop(&mut self) {
        if !self.query.is_null() {
            unsafe {
                PdhCloseQuery(self.query);
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct GpuSnapshot {
    pub name: Option<String>,
    pub temp_c: Option<u32>,
    pub gpu_util_pct: Option<u32>,
    pub vram_used_mib: Option<u64>,
    pub vram_total_mib: Option<u64>,
    pub power_w: Option<f32>,
    pub graphics_mhz: Option<u32>,
    pub memory_mhz: Option<u32>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct SystemSnapshot {
    pub cpu_usage_pct: f32,
    pub cpu_freq_mhz: Option<u32>,
    pub cpu_label: String,
    pub model_badge: String,
    pub ram_used_gb: f32,
    pub ram_total_gb: f32,
    pub self_ram_mb: f32,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct HistorySample {
    pub cpu_temp_c: Option<u32>,
    pub gpu_temp_c: Option<u32>,
    pub cpu_fan_rpm: Option<u32>,
    pub gpu_fan_rpm: Option<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct TelemetrySnapshot {
    pub system: SystemSnapshot,
    pub gpu: GpuSnapshot,
    pub acer: AcerSnapshot,
    pub operating_mode: OperatingModeSnapshot,
    pub battery: BatteryHealth,
    pub history: Vec<HistorySample>,
    pub curve_active: bool,
    pub curve_target_pct: Option<(u8, u8)>,
    pub last_action: Option<Result<String, String>>,
    pub mode_action: Option<Result<String, String>>,
    pub failsafe_alert: Option<String>,
}

enum WorkerCmd {
    SetFan(FanMode),
    SetOperatingMode(OperatingMode),
    EnableCurve(FanCurveConfig),
    UpdateCurve(FanCurveConfig),
    DismissFailsafe,
    QuitNow,
    Stop,
}

#[derive(Clone)]
pub struct TelemetryControl {
    tx: Sender<WorkerCmd>,
    shared: Arc<RwLock<TelemetrySnapshot>>,
}

impl TelemetryControl {
    pub fn can_select_mode(&self, mode: OperatingMode) -> bool {
        self.shared
            .read()
            .is_ok_and(|snap| snap.operating_mode.can_select(mode).is_ok())
    }

    pub fn set_fan_mode(&self, mode: FanMode) {
        let _ = self.tx.send(WorkerCmd::SetFan(mode));
    }

    pub fn set_operating_mode(&self, mode: OperatingMode) {
        let _ = self.tx.send(WorkerCmd::SetOperatingMode(mode));
    }

    pub fn quit_and_restore_auto(&self) {
        let _ = self.tx.send(WorkerCmd::QuitNow);
    }
}

pub struct TelemetryHandle {
    shared: Arc<RwLock<TelemetrySnapshot>>,
    tx: Sender<WorkerCmd>,
    worker: Option<JoinHandle<()>>,
}

impl TelemetryHandle {
    pub fn start(poll_interval: Duration) -> Self {
        let shared = Arc::new(RwLock::new(TelemetrySnapshot::default()));
        let (tx, rx) = mpsc::channel::<WorkerCmd>();
        let shared_bg = Arc::clone(&shared);

        let worker = thread::Builder::new()
            .name("nitro-telemetry".into())
            .spawn(move || {
                // COM must be initialized on this dedicated polling thread.
                let wmi = AcerWmiClient::connect();
                let ec_hid = EcHidClient::connect();
                let nvml = Nvml::init();
                let mut sys = System::new();
                let my_pid = Pid::from_u32(std::process::id());
                sys.refresh_cpu_usage();
                sys.refresh_cpu_frequency();
                sys.refresh_memory();
                let base_mhz = sys.cpus().iter().map(|c| c.frequency()).max().unwrap_or(0) as u32;
                let cpu_label = format_cpu_label(&sys);
                let model_badge = detect_model_badge();
                let cpu_clock = CpuBoostClock::new(base_mhz);

                let mut in_custom_mode = false;
                let mut active_curve: Option<FanCurveConfig> = None;
                let mut last_curve_temp: Option<(i32, i32)> = None;
                let mut last_curve_applied: Option<Instant> = None;
                let mut last_curve_pct: Option<(u8, u8)> = None;
                let mut history: VecDeque<HistorySample> =
                    VecDeque::with_capacity(MAX_HISTORY_SAMPLES);
                let mut tick: u32 = 0;
                let mut cached_battery = wmi
                    .connection()
                    .map(query_battery_health)
                    .unwrap_or_default();
                let mut cached_mode = ec_hid.read_snapshot();
                let mut last_action: Option<Result<String, String>> = None;
                let mut mode_action: Option<Result<String, String>> = None;
                let mut failsafe_alert: Option<String> = None;
                let mut failsafe = FanFailsafe::default();
                let mut last_gpu_temp: Option<u32> = None;
                let mut exit_after_restore = false;
                let mut battery_fallback = BatteryFallback::default();

                loop {
                    if tick % 5 == 0 {
                        if let Some(conn) = wmi.connection() {
                            cached_battery = query_battery_health(conn);
                        }
                    }
                    if tick % 2 == 0 {
                        cached_mode = ec_hid.read_snapshot();
                        if let Some(from) = battery_fallback.check(&cached_mode, Instant::now()) {
                            mode_action = Some(switch_to_battery_mode(&ec_hid, from));
                            cached_mode = ec_hid.read_snapshot();
                        }
                    }
                    tick = tick.wrapping_add(1);

                    let mut snap = collect_once(
                        &mut sys,
                        my_pid,
                        &nvml,
                        &wmi,
                        &cached_mode,
                        &cached_battery,
                        base_mhz,
                        &cpu_label,
                        &model_badge,
                        cpu_clock.as_ref(),
                    );

                    if snap.acer.cpu_fan_mode == Some("Custom")
                        || snap.acer.gpu_fan_mode == Some("Custom")
                    {
                        in_custom_mode = true;
                    } else if active_curve.is_none()
                        && matches!(
                            (snap.acer.cpu_fan_mode, snap.acer.gpu_fan_mode),
                            (Some("Auto" | "Turbo / Max"), Some("Auto" | "Turbo / Max"))
                        )
                    {
                        in_custom_mode = false;
                    }

                    let cpu_temp = snap.acer.cpu_temp_c;
                    let gpu_temp = snap.gpu.temp_c.or(snap.acer.gpu_temp_c);
                    last_gpu_temp = gpu_temp.or(last_gpu_temp);
                    let managed_custom = in_custom_mode || active_curve.is_some();

                    if let Some(reason) = failsafe.check(managed_custom, cpu_temp, gpu_temp) {
                        let res = wmi.set_fan_mode(FanMode::Auto);
                        failsafe.restore_attempted(res.is_ok());
                        // Still ours until Auto is really applied, so the next poll retries
                        // and the Safe Exit Guard still runs.
                        in_custom_mode = res.is_err();
                        active_curve = None;
                        last_curve_temp = None;
                        last_curve_applied = None;
                        last_curve_pct = None;
                        failsafe_alert =
                            Some(failsafe_message(reason, cpu_temp, gpu_temp, &res));
                        snap = collect_once(
                            &mut sys,
                            my_pid,
                            &nvml,
                            &wmi,
                            &cached_mode,
                            &cached_battery,
                            base_mhz,
                            &cpu_label,
                            &model_badge,
                            cpu_clock.as_ref(),
                        );
                    } else if let (Some(curve), Some((cpu_t, gpu_t))) = (
                        active_curve.as_ref(),
                        curve_inputs(cpu_temp, gpu_temp, last_gpu_temp),
                    ) {
                        let hyst = curve.hysteresis_c as i32;

                        let temp_shifted = match last_curve_temp {
                            None => true,
                            Some((prev_c, prev_g)) => {
                                (cpu_t as i32 - prev_c).abs() >= hyst
                                    || (gpu_t as i32 - prev_g).abs() >= hyst
                            }
                        };
                        let cooldown_ok = last_curve_applied
                            .map(|t| t.elapsed() >= CURVE_COOLDOWN)
                            .unwrap_or(true);

                        if temp_shifted && cooldown_ok {
                            let cpu_pct = curve.evaluate(cpu_t);
                            let gpu_pct = curve.evaluate(gpu_t);
                            if last_curve_pct != Some((cpu_pct, gpu_pct)) {
                                let res = wmi.set_fan_mode(FanMode::Custom { cpu_pct, gpu_pct });
                                match res {
                                    Ok(_) => {
                                        in_custom_mode = true;
                                        last_curve_temp = Some((cpu_t as i32, gpu_t as i32));
                                        last_curve_applied = Some(Instant::now());
                                        last_curve_pct = Some((cpu_pct, gpu_pct));
                                        last_action = Some(Ok(format!(
                                            "Auto Curve applied (CPU {cpu_t}°C -> {cpu_pct}% · GPU {gpu_t}°C -> {gpu_pct}%)"
                                        )));
                                    }
                                    Err(e) => {
                                        last_action = Some(Err(e));
                                    }
                                }
                            } else {
                                last_curve_temp = Some((cpu_t as i32, gpu_t as i32));
                            }
                        }
                    }

                    if history.len() == MAX_HISTORY_SAMPLES {
                        history.pop_front();
                    }
                    history.push_back(HistorySample {
                        cpu_temp_c: snap.acer.cpu_temp_c,
                        gpu_temp_c: gpu_temp,
                        cpu_fan_rpm: snap.acer.cpu_fan_rpm,
                        gpu_fan_rpm: snap.acer.gpu_fan_rpm,
                    });

                    snap.history = history.iter().copied().collect();
                    snap.curve_active = active_curve.is_some();
                    snap.curve_target_pct = last_curve_pct;
                    snap.last_action = last_action.clone();
                    snap.mode_action = mode_action.clone();
                    snap.failsafe_alert = failsafe_alert.clone();

                    if let Ok(mut guard) = shared_bg.write() {
                        *guard = snap;
                    }

                    match rx.recv_timeout(poll_interval) {
                        Ok(WorkerCmd::SetFan(mode)) => {
                            active_curve = None;
                            last_curve_temp = None;
                            last_curve_applied = None;
                            last_curve_pct = None;
                            let res = wmi.set_fan_mode(mode);
                            if res.is_ok() {
                                failsafe.reset();
                                in_custom_mode = matches!(mode, FanMode::Custom { .. });
                                if !in_custom_mode {
                                    failsafe_alert = None;
                                }
                            }
                            last_action = Some(res);
                        }
                        Ok(WorkerCmd::SetOperatingMode(mode)) => {
                            let res = ec_hid.set_operating_mode(mode);
                            cached_mode = ec_hid.read_snapshot();
                            mode_action = Some(res);
                        }
                        Ok(WorkerCmd::EnableCurve(curve)) => {
                            active_curve = Some(curve.normalized());
                            last_curve_temp = None;
                            last_curve_applied = None;
                            last_curve_pct = None;
                            failsafe_alert = None;
                            failsafe.reset();
                            last_action = Some(Ok("Auto Fan Curve enabled".into()));
                        }
                        Ok(WorkerCmd::UpdateCurve(curve)) => {
                            if active_curve.is_some() {
                                active_curve = Some(curve.normalized());
                                last_curve_temp = None;
                                last_curve_applied = None;
                                last_curve_pct = None;
                            }
                        }
                        Ok(WorkerCmd::DismissFailsafe) => {
                            failsafe_alert = None;
                        }
                        Ok(WorkerCmd::QuitNow) => {
                            exit_after_restore = true;
                            break;
                        }
                        Ok(WorkerCmd::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                        Err(RecvTimeoutError::Timeout) => {}
                    }
                }

                // Safe Exit Guard: never leave fixed custom/curve fan speeds active on exit.
                if in_custom_mode || active_curve.is_some() {
                    let _ = wmi.set_fan_mode(FanMode::Auto);
                }

                if exit_after_restore {
                    thread::sleep(Duration::from_millis(150));
                    std::process::exit(0);
                }
            })
            .expect("failed to spawn telemetry thread");

        Self {
            shared,
            tx,
            worker: Some(worker),
        }
    }

    pub fn snapshot(&self) -> TelemetrySnapshot {
        self.shared
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn control(&self) -> TelemetryControl {
        TelemetryControl {
            tx: self.tx.clone(),
            shared: Arc::clone(&self.shared),
        }
    }

    pub fn set_fan_mode(&self, mode: FanMode) {
        let _ = self.tx.send(WorkerCmd::SetFan(mode));
    }

    pub fn set_operating_mode(&self, mode: OperatingMode) {
        let _ = self.tx.send(WorkerCmd::SetOperatingMode(mode));
    }

    pub fn enable_curve(&self, curve: FanCurveConfig) {
        let _ = self.tx.send(WorkerCmd::EnableCurve(curve));
    }

    pub fn update_curve(&self, curve: FanCurveConfig) {
        let _ = self.tx.send(WorkerCmd::UpdateCurve(curve));
    }

    pub fn dismiss_failsafe(&self) {
        let _ = self.tx.send(WorkerCmd::DismissFailsafe);
    }

    pub fn shutdown(&mut self) {
        let _ = self.tx.send(WorkerCmd::Stop);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for TelemetryHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn collect_single_shot() -> TelemetrySnapshot {
    let wmi = AcerWmiClient::connect();
    let ec_hid = EcHidClient::connect();
    let nvml = Nvml::init();
    let mut sys = System::new();
    let my_pid = Pid::from_u32(std::process::id());
    sys.refresh_cpu_usage();
    sys.refresh_cpu_frequency();
    let base_mhz = sys.cpus().iter().map(|c| c.frequency()).max().unwrap_or(0) as u32;
    let cpu_label = format_cpu_label(&sys);
    let model_badge = detect_model_badge();
    let cpu_clock = CpuBoostClock::new(base_mhz);
    thread::sleep(Duration::from_millis(250));
    let cached_battery = wmi
        .connection()
        .map(query_battery_health)
        .unwrap_or_default();
    let cached_mode = ec_hid.read_snapshot();
    collect_once(
        &mut sys,
        my_pid,
        &nvml,
        &wmi,
        &cached_mode,
        &cached_battery,
        base_mhz,
        &cpu_label,
        &model_badge,
        cpu_clock.as_ref(),
    )
}

#[allow(clippy::too_many_arguments)]
fn collect_once(
    sys: &mut System,
    my_pid: Pid,
    nvml: &Result<Nvml, nvml_wrapper::error::NvmlError>,
    wmi: &AcerWmiClient,
    operating_mode: &OperatingModeSnapshot,
    battery: &BatteryHealth,
    base_mhz: u32,
    cpu_label: &str,
    model_badge: &str,
    cpu_clock: Option<&CpuBoostClock>,
) -> TelemetrySnapshot {
    sys.refresh_cpu_usage();
    sys.refresh_memory();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[my_pid]),
        true,
        ProcessRefreshKind::nothing().with_memory(),
    );

    let self_ram_mb = sys
        .process(my_pid)
        .map(|p| p.memory() as f32 / (1024.0 * 1024.0))
        .unwrap_or(0.0);

    let cpu_freq_mhz = cpu_clock
        .and_then(|c| c.read_mhz())
        .or_else(|| (base_mhz > 0).then_some(base_mhz));

    let system = SystemSnapshot {
        cpu_usage_pct: sys.global_cpu_usage(),
        cpu_freq_mhz,
        cpu_label: cpu_label.to_string(),
        model_badge: model_badge.to_string(),
        ram_used_gb: sys.used_memory() as f32 / 1_073_741_824.0,
        ram_total_gb: sys.total_memory() as f32 / 1_073_741_824.0,
        self_ram_mb,
    };

    let gpu = match nvml {
        Ok(nv) => match nv.device_by_index(0) {
            Ok(dev) => {
                let mem = dev.memory_info().ok();
                let util = dev.utilization_rates().ok();
                GpuSnapshot {
                    name: dev.name().ok(),
                    temp_c: dev.temperature(TemperatureSensor::Gpu).ok(),
                    gpu_util_pct: util.as_ref().map(|u| u.gpu),
                    vram_used_mib: mem.as_ref().map(|m| m.used / (1024 * 1024)),
                    vram_total_mib: mem.as_ref().map(|m| m.total / (1024 * 1024)),
                    power_w: dev.power_usage().ok().map(|mw| mw as f32 / 1000.0),
                    graphics_mhz: dev.clock_info(Clock::Graphics).ok(),
                    memory_mhz: dev.clock_info(Clock::Memory).ok(),
                    error: None,
                }
            }
            Err(e) => GpuSnapshot {
                error: Some(format!("NVML device error: {e}")),
                ..Default::default()
            },
        },
        Err(e) => GpuSnapshot {
            error: Some(format!("NVML init error: {e}")),
            ..Default::default()
        },
    };

    let acer = wmi.read_snapshot();
    TelemetrySnapshot {
        system,
        gpu,
        acer,
        operating_mode: operating_mode.clone(),
        battery: battery.clone(),
        history: Vec::new(),
        curve_active: false,
        curve_target_pct: None,
        last_action: None,
        mode_action: None,
        failsafe_alert: None,
    }
}

fn format_cpu_label(sys: &System) -> String {
    let raw = sys
        .cpus()
        .first()
        .map(|c| c.brand().trim())
        .unwrap_or("CPU");
    let cleaned = raw
        .replace("13th Gen ", "")
        .replace("12th Gen ", "")
        .replace("14th Gen ", "")
        .replace("(R)", "")
        .replace("(TM)", "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let threads = sys.cpus().len();
    match sys.physical_core_count() {
        Some(cores) if threads > 0 => format!("{cleaned} · {cores}C / {threads}T"),
        _ if threads > 0 => format!("{cleaned} · {threads}T"),
        _ => cleaned,
    }
}

fn detect_model_badge() -> String {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("reg")
        .args([
            "query",
            r"HKLM\HARDWARE\DESCRIPTION\System\BIOS",
            "/v",
            "SystemProductName",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    if let Ok(o) = out {
        if o.status.success() {
            let txt = String::from_utf8_lossy(&o.stdout);
            for line in txt.lines() {
                if let Some(idx) = line.find("REG_SZ") {
                    let val = line[idx + 6..].trim();
                    if !val.is_empty() {
                        let short = val
                            .strip_prefix("Nitro ")
                            .or_else(|| val.strip_prefix("Predator "))
                            .unwrap_or(val)
                            .trim();
                        if !short.is_empty() && short.len() <= 20 {
                            return short.to_string();
                        }
                    }
                }
            }
        }
    }
    "ACER NITRO".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failsafe_trips_at_temperature_limits() {
        let mut fs = FanFailsafe::default();
        assert_eq!(fs.check(true, Some(89), Some(84)), None);
        assert_eq!(fs.check(true, Some(90), Some(50)), Some(FailsafeReason::TooHot));
        assert_eq!(fs.check(true, Some(50), Some(85)), Some(FailsafeReason::TooHot));
    }

    #[test]
    fn failsafe_trips_after_consecutive_missing_cpu_readings() {
        let mut fs = FanFailsafe::default();
        assert_eq!(fs.check(true, None, Some(50)), None);
        assert_eq!(fs.check(true, None, Some(50)), None);
        assert_eq!(
            fs.check(true, None, Some(50)),
            Some(FailsafeReason::CpuSensorLost)
        );
    }

    #[test]
    fn one_good_cpu_reading_restarts_the_miss_count() {
        let mut fs = FanFailsafe::default();
        for cpu in [None, None, Some(60), None, None] {
            assert_eq!(fs.check(true, cpu, Some(50)), None);
        }
    }

    #[test]
    fn hot_gpu_trips_immediately_even_without_a_cpu_reading() {
        let mut fs = FanFailsafe::default();
        assert_eq!(fs.check(true, None, Some(85)), Some(FailsafeReason::TooHot));
    }

    #[test]
    fn missing_gpu_reading_alone_does_not_trip() {
        let mut fs = FanFailsafe::default();
        for _ in 0..10 {
            assert_eq!(fs.check(true, Some(60), None), None);
        }
    }

    #[test]
    fn failsafe_ignores_fans_it_does_not_manage() {
        let mut fs = FanFailsafe::default();
        for _ in 0..10 {
            assert_eq!(fs.check(false, None, None), None);
        }
        // Misses seen while unmanaged must not count once control is taken.
        assert_eq!(fs.check(true, None, None), None);
        assert_eq!(fs.check(false, Some(99), Some(99)), None);
    }

    #[test]
    fn failed_restore_is_retried_until_it_succeeds() {
        let mut fs = FanFailsafe::default();
        assert_eq!(fs.check(true, Some(95), None), Some(FailsafeReason::TooHot));
        fs.restore_attempted(false);
        // Temperature is fine again, but the fans were never handed back.
        assert_eq!(
            fs.check(true, Some(60), None),
            Some(FailsafeReason::RestoreRetry)
        );
        fs.restore_attempted(true);
        assert_eq!(fs.check(true, Some(60), None), None);
    }

    #[test]
    fn curve_holds_speed_when_cpu_reading_is_missing() {
        assert_eq!(curve_inputs(None, Some(70), Some(70)), None);
        assert_eq!(curve_inputs(Some(88), Some(70), Some(65)), Some((88, 70)));
    }

    #[test]
    fn missing_gpu_reading_never_assumes_a_cool_gpu() {
        assert_eq!(curve_inputs(Some(60), None, None), Some((60, 60)));
        assert_eq!(curve_inputs(Some(60), None, Some(80)), Some((60, 80)));
        assert_eq!(curve_inputs(Some(75), None, Some(45)), Some((75, 75)));
    }

    #[test]
    fn failsafe_message_reports_lost_sensor_and_failed_restore() {
        let msg = failsafe_message(
            FailsafeReason::CpuSensorLost,
            None,
            Some(70),
            &Err("WMI down".into()),
        );
        assert!(msg.contains("CPU no reading / GPU 70°C"), "{msg}");
        assert!(msg.contains("Could not restore fans to Auto"), "{msg}");
        assert!(msg.contains("WMI down"), "{msg}");
    }

    #[test]
    fn battery_fallback_retries_slowly_and_resets_on_ac() {
        let mode = |ac, current| OperatingModeSnapshot {
            status: crate::ec_hid::EcHidStatus::Ready,
            ac_plugged: Some(ac),
            current: Some(current),
            ..Default::default()
        };
        let turbo = Some(OperatingMode::Turbo);
        let on_battery = mode(false, OperatingMode::Turbo);
        let start = Instant::now();
        let after = |secs| start + Duration::from_secs(secs);
        let mut fallback = BatteryFallback::default();

        assert_eq!(fallback.check(&mode(true, OperatingMode::Turbo), start), None);
        assert_eq!(fallback.check(&on_battery, start), turbo);
        // The EC refused: wait before asking again.
        assert_eq!(fallback.check(&on_battery, after(2)), None);
        assert_eq!(fallback.check(&on_battery, after(10)), turbo);
        // Once solved, unplugging again is handled right away.
        assert_eq!(fallback.check(&mode(false, OperatingMode::Balanced), after(12)), None);
        assert_eq!(fallback.check(&on_battery, after(14)), turbo);
    }
}
