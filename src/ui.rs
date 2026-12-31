use crate::acer_wmi::{FanMode, WmiStatus, MAX_SAFE_FAN_PCT, MIN_SAFE_FAN_PCT};
use crate::autostart::{
    create_start_menu_shortcut, is_autostart_enabled, set_autostart, trim_working_set,
};
use crate::branding;
use crate::checkup::{
    open_battery_usage, open_disk_cleanup, open_memory_diagnostic, open_storage_sense,
    run_full_checkup, run_quick_cleanup, set_battery_calibration, shell_run_as_admin,
    CheckupReport,
};
use crate::config::{
    AppConfig, CurvePoint, FanCurveConfig, MAX_CURVE_FAN_PCT, MAX_CURVE_TEMP_C, MIN_CURVE_FAN_PCT,
    MIN_CURVE_TEMP_C,
};
use crate::ec_hid::{EcHidStatus, OperatingMode};
use crate::personal::{
    get_battery_charge_limit, get_sticky_keys, open_windows_night_light, set_battery_charge_limit,
    set_sticky_keys, BluelightController, BluelightLevel, ChargeLimitState,
};
use crate::power_plan::{list_power_plans, set_active_power_plan, PowerPlan};
use crate::single_instance::{Instance, InstanceRequest};
use crate::telemetry::{TelemetryHandle, TelemetrySnapshot, MAX_HISTORY_SAMPLES};
use crate::tray::{
    find_window_by_title, hide_window_native, request_quit, request_show, show_window_native,
    TrayAction, TrayManager,
};
use crate::updater::{UpdateStatus, Updater};
use eframe::egui::{
    self, text::LayoutJob, Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Id, Layout,
    Mesh, Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind, TextFormat, Vec2,
    ViewportCommand,
};
use std::sync::{
    atomic::{AtomicBool, AtomicIsize, Ordering},
    mpsc::{self, Receiver},
    Arc, Mutex,
};
use std::time::Duration;

// Precision Industrial Telemetry Palette
const BG: Color32 = Color32::from_rgb(10, 12, 16); // #0A0C10 obsidian canvas
const SURFACE_HEADER: Color32 = Color32::from_rgb(13, 16, 23); // #0D1017 top/bottom chrome
const CARD: Color32 = Color32::from_rgb(19, 23, 32); // #131720 primary graphite card
const CARD_ELEVATED: Color32 = Color32::from_rgb(24, 29, 40); // #181D28 inset / inner surface
const CARD_HOVER: Color32 = Color32::from_rgb(30, 36, 50);
const PLOT_BG: Color32 = Color32::from_rgb(11, 14, 20); // #0B0E14 chart canvas
const BORDER: Color32 = Color32::from_rgb(38, 45, 61); // #262D3D hairline border
const BORDER_SUBTLE: Color32 = Color32::from_rgb(29, 35, 48);
const BORDER_BRIGHT: Color32 = Color32::from_rgb(64, 76, 102);
// Premultiplied: RGB must already be scaled by alpha, or this paints solid white.
const SPECULAR_TOP: Color32 = Color32::from_rgba_premultiplied(14, 14, 14, 14);
const ACCENT: Color32 = Color32::from_rgb(239, 68, 68); // #EF4444 Nitro crimson
const EMBER: Color32 = Color32::from_rgb(249, 115, 22); // #F97316 ember highlight
const OK: Color32 = Color32::from_rgb(34, 197, 94); // #22C55E emerald healthy
const WARN: Color32 = Color32::from_rgb(245, 158, 11); // #F59E0B amber warning
const CYAN: Color32 = Color32::from_rgb(56, 189, 248); // #38BDF8 cyan telemetry
const TEXT_PRIMARY: Color32 = Color32::from_rgb(243, 244, 246); // #F3F4F6
const TEXT_MUTED: Color32 = Color32::from_rgb(148, 163, 184); // #94A3B8
const TEXT_DIM: Color32 = Color32::from_rgb(128, 144, 168); // #8090A8 (readable on CARD at small sizes)

// Disciplined 5-step type scale (keeps epaint glyph atlas lean and RAM ~105-115 MB)
const T_XS: f32 = 10.5;
const T_SM: f32 = 11.5;
const T_MD: f32 = 12.5;
const T_LG: f32 = 16.0;
const T_HERO: f32 = 22.0;

const MAX_CONTENT_WIDTH: f32 = 1140.0;
const COL_GAP: f32 = 14.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    Dashboard,
    Personal,
    Checkup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FanUiMode {
    Auto,
    Max,
    Curve,
    Custom,
}

pub struct NitroApp {
    telemetry: TelemetryHandle,
    config: AppConfig,
    active_tab: ActiveTab,
    elevate_error: Option<String>,
    controls_unlocked: bool,
    synced_sliders: bool,
    is_hidden: bool,
    init_hidden_applied: bool,
    force_quit: bool,
    dragging_curve_pt: Option<usize>,
    power_plans: Vec<PowerPlan>,
    power_status: Option<Result<String, String>>,
    autostart_enabled: bool,
    startup_status: Option<Result<String, String>>,
    charge_limit: Arc<Mutex<ChargeLimitState>>,
    charge_status: Arc<Mutex<Option<Result<String, String>>>>,
    charge_busy: Arc<AtomicBool>,
    sticky_keys: Option<bool>,
    sticky_status: Option<Result<String, String>>,
    bluelight: Arc<Mutex<BluelightController>>,
    bluelight_status: Option<Result<String, String>>,
    checkup: Arc<Mutex<CheckupReport>>,
    checkup_busy: Arc<AtomicBool>,
    checkup_loaded: bool,
    cleanup_busy: Arc<AtomicBool>,
    cleanup_status: Arc<Mutex<Option<Result<String, String>>>>,
    cleanup_confirm: bool,
    cal_confirm: bool,
    cal_busy: Arc<AtomicBool>,
    cal_status: Arc<Mutex<Option<Result<String, String>>>>,
    checkup_action_err: Option<String>,
    hwnd: Arc<AtomicIsize>,
    tray: Option<TrayManager>,
    /// Requests from later launches of nitro-rs.
    instance_rx: Receiver<TrayAction>,
    updater: Updater,
    update_error: Option<String>,
}

impl NitroApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        start_hidden: bool,
        instance: Instance,
    ) -> Self {
        apply_nitro_theme(&cc.egui_ctx);

        let config = AppConfig::load();
        let (power_plans, power_status) = match list_power_plans() {
            Ok(plans) => (plans, None),
            Err(e) => (Vec::new(), Some(Err(e))),
        };
        let telemetry = TelemetryHandle::start(Duration::from_millis(1000));
        let hwnd = Arc::new(AtomicIsize::new(find_window_by_title(crate::WINDOW_TITLE)));
        let bluelight = Arc::new(Mutex::new(BluelightController::new()));
        let tray = TrayManager::new(
            cc.egui_ctx.clone(),
            telemetry.control(),
            Arc::clone(&hwnd),
            Arc::clone(&bluelight),
        );
        let is_hidden = start_hidden && tray.is_some();

        let (instance_tx, instance_rx) = mpsc::channel();
        instance.listen({
            let ctx = cc.egui_ctx.clone();
            let hwnd = Arc::clone(&hwnd);
            let bluelight = Arc::clone(&bluelight);
            let control = telemetry.control();
            move |request| match request {
                InstanceRequest::Show => request_show(&instance_tx, &ctx, &hwnd),
                InstanceRequest::Quit => {
                    request_quit(&instance_tx, &ctx, &hwnd, &bluelight, &control)
                }
            }
        });

        let charge_limit = Arc::new(Mutex::new(ChargeLimitState::Unknown));
        let charge_status = Arc::new(Mutex::new(None));
        let charge_busy = Arc::new(AtomicBool::new(false));
        spawn_charge_refresh(
            Arc::clone(&charge_limit),
            Arc::clone(&charge_status),
            Arc::clone(&charge_busy),
            cc.egui_ctx.clone(),
        );

        let (sticky_keys, sticky_status) = match get_sticky_keys() {
            Ok(b) => (Some(b), None),
            Err(e) => (None, Some(Err(e))),
        };

        let updater = Updater::start(config.auto_update, cc.egui_ctx.clone());

        Self {
            telemetry,
            config,
            active_tab: ActiveTab::Dashboard,
            elevate_error: None,
            controls_unlocked: false,
            synced_sliders: false,
            is_hidden,
            init_hidden_applied: !is_hidden,
            force_quit: false,
            dragging_curve_pt: None,
            power_plans,
            power_status,
            autostart_enabled: is_autostart_enabled(),
            startup_status: None,
            charge_limit,
            charge_status,
            charge_busy,
            sticky_keys,
            sticky_status,
            bluelight,
            bluelight_status: None,
            checkup: Arc::new(Mutex::new(CheckupReport::default())),
            checkup_busy: Arc::new(AtomicBool::new(false)),
            checkup_loaded: false,
            cleanup_busy: Arc::new(AtomicBool::new(false)),
            cleanup_status: Arc::new(Mutex::new(None)),
            cleanup_confirm: false,
            cal_confirm: false,
            cal_busy: Arc::new(AtomicBool::new(false)),
            cal_status: Arc::new(Mutex::new(None)),
            checkup_action_err: None,
            hwnd,
            tray,
            instance_rx,
            updater,
            update_error: None,
        }
    }

    /// Restores the display colors, puts managed fans back to Auto and ends the process.
    fn quit_now(&mut self) -> ! {
        self.force_quit = true;
        // First, because the telemetry thread may end the process at any moment now, which would
        // leave a dead icon in the tray.
        self.tray = None;
        if let Ok(mut bl) = self.bluelight.lock() {
            bl.restore();
        }
        self.telemetry.shutdown();
        std::process::exit(0);
    }

    fn ensure_hwnd(&self) {
        if self.hwnd.load(Ordering::Relaxed) == 0 {
            let h = find_window_by_title(crate::WINDOW_TITLE);
            if h != 0 {
                self.hwnd.store(h, Ordering::Relaxed);
            }
        }
    }

    fn hide_to_tray(&mut self, ctx: &egui::Context) {
        self.ensure_hwnd();
        self.is_hidden = true;
        hide_window_native(self.hwnd.load(Ordering::Relaxed));
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        trim_working_set();
    }

    fn restore_from_tray(&mut self, ctx: &egui::Context) {
        self.ensure_hwnd();
        self.is_hidden = false;
        show_window_native(self.hwnd.load(Ordering::Relaxed));
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
    }
}

fn apply_nitro_theme(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(11.0, 6.0);
    style.spacing.scroll.bar_width = 6.0;
    style.spacing.scroll.floating = true;

    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = BG;
    v.faint_bg_color = CARD;
    v.extreme_bg_color = PLOT_BG;
    v.code_bg_color = CARD_ELEVATED;
    v.override_text_color = Some(TEXT_PRIMARY);
    v.selection.bg_fill = ACCENT.gamma_multiply(0.32);
    v.selection.stroke = Stroke::new(1.0_f32, ACCENT);

    v.widgets.noninteractive.bg_fill = CARD;
    v.widgets.noninteractive.weak_bg_fill = CARD_ELEVATED;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_MUTED);
    v.widgets.noninteractive.corner_radius = CornerRadius::same(8);

    v.widgets.inactive.bg_fill = CARD_ELEVATED;
    v.widgets.inactive.weak_bg_fill = CARD_ELEVATED;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    v.widgets.inactive.corner_radius = CornerRadius::same(7);

    v.widgets.hovered.bg_fill = CARD_HOVER;
    v.widgets.hovered.weak_bg_fill = CARD_HOVER;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BORDER_BRIGHT);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.widgets.hovered.corner_radius = CornerRadius::same(7);

    v.widgets.active.bg_fill = ACCENT.gamma_multiply(0.28);
    v.widgets.active.weak_bg_fill = ACCENT.gamma_multiply(0.22);
    v.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    v.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.widgets.active.corner_radius = CornerRadius::same(7);

    style.visuals = v;
    ctx.set_style(style);
}

impl eframe::App for NitroApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.ensure_hwnd();
        if !self.init_hidden_applied {
            self.init_hidden_applied = true;
            self.hide_to_tray(ctx);
        }

        let actions = self
            .tray
            .as_ref()
            .map(|t| t.poll_events())
            .unwrap_or_default();
        let requested: Vec<TrayAction> = self.instance_rx.try_iter().collect();
        for action in actions.into_iter().chain(requested) {
            match action {
                TrayAction::Show => self.restore_from_tray(ctx),
                TrayAction::Quit => self.quit_now(),
            }
        }

        if ctx.input(|i| i.viewport().close_requested())
            && self.config.hide_on_close
            && !self.force_quit
            && self.tray.is_some()
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.hide_to_tray(ctx);
        }

        let snap = self.telemetry.snapshot();

        if !self.synced_sliders {
            if let (Some(c), Some(g)) = (snap.acer.cpu_fan_pct, snap.acer.gpu_fan_pct) {
                self.config.custom_cpu_pct = c.clamp(MIN_SAFE_FAN_PCT, MAX_SAFE_FAN_PCT);
                self.config.custom_gpu_pct = g.clamp(MIN_SAFE_FAN_PCT, MAX_SAFE_FAN_PCT);
                self.synced_sliders = true;
            }
        }

        if !self.is_hidden {
            self.render_header(ctx, &snap);
            self.render_footer(ctx, &snap);

            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(BG).inner_margin(Vec2::new(16.0, 14.0)))
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            centered_container(ui, |ui| {
                                if let Some(alert) = &snap.failsafe_alert {
                                    self.render_failsafe_banner(ui, alert);
                                    ui.add_space(12.0);
                                }
                                if let UpdateStatus::Installed { version, .. } = self.updater.status() {
                                    self.render_update_notice(ui, &version.to_string());
                                    ui.add_space(12.0);
                                }
                                if snap.acer.status == WmiStatus::NeedsAdmin
                                    && self.active_tab != ActiveTab::Checkup
                                {
                                    self.render_admin_notice(ui);
                                    ui.add_space(12.0);
                                }

                                match self.active_tab {
                                    ActiveTab::Dashboard => self.render_dashboard(ui, ctx, &snap),
                                    ActiveTab::Personal => self.render_personal(ui, ctx, &snap),
                                    ActiveTab::Checkup => self.render_checkup(ui, ctx, &snap),
                                }

                                ui.add_space(10.0);
                            });
                        });
                });
        }

        let delay = if self.is_hidden {
            Duration::from_millis(2000)
        } else {
            Duration::from_millis(500)
        };
        ctx.request_repaint_after(delay);
    }
}

impl NitroApp {
    fn render_header(&mut self, ctx: &egui::Context, snap: &TelemetrySnapshot) {
        let resp = egui::TopBottomPanel::top("nitro_header")
            .frame(
                egui::Frame::NONE
                    .fill(SURFACE_HEADER)
                    .inner_margin(Vec2::new(16.0, 9.0)),
            )
            .show(ctx, |ui| {
                centered_container(ui, |ui| {
                    let wide = ui.available_width() >= 930.0;

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 7.0;
                        // Laser-centered brand emblem + wordmark + model badge
                        branding::draw_header_emblem(ui, 28.0);
                        ui.label(
                            RichText::new("NITRO-RS")
                                .size(T_LG)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        let model = if snap.system.model_badge.is_empty() {
                            "ACER NITRO"
                        } else {
                            &snap.system.model_badge
                        };
                        badge_micro(ui, model, ACCENT);

                        if wide {
                            ui.add_space(8.0);
                            self.render_segmented_tabs(ui, ctx);
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;

                            if self.tray.is_some() {
                                let hide_btn = egui::Button::new(
                                    RichText::new("Hide to Tray")
                                        .size(T_SM)
                                        .color(TEXT_PRIMARY),
                                )
                                .fill(CARD_ELEVATED)
                                .stroke(Stroke::new(1.0_f32, BORDER))
                                .corner_radius(CornerRadius::same(7));
                                if ui.add(hide_btn).clicked() {
                                    self.hide_to_tray(ctx);
                                }
                            }

                            // Mini Live Status Strip: CPU °C · GPU °C · Fan RPM
                            render_live_status_strip(ui, snap);
                        });
                    });

                    if !wide {
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            self.render_segmented_tabs(ui, ctx);
                        });
                    }
                });
            });

        // Subtle crimson-to-slate hairline divider across the bottom of the top chrome
        let r = resp.response.rect;
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            Id::new("header_hairline"),
        ));
        painter.line_segment(
            [Pos2::new(r.left(), r.bottom()), Pos2::new(r.right(), r.bottom())],
            Stroke::new(1.0_f32, BORDER),
        );
        // Subtle crimson brand glow accent on the left edge under the logo
        let glow_w = (r.width() * 0.22).min(220.0);
        let mut mesh = Mesh::default();
        let y0 = r.bottom() - 1.0;
        let y1 = r.bottom();
        let c_left = Color32::from_rgba_unmultiplied(ACCENT.r(), ACCENT.g(), ACCENT.b(), 150);
        let c_right = Color32::from_rgba_unmultiplied(ACCENT.r(), ACCENT.g(), ACCENT.b(), 0);
        mesh.colored_vertex(Pos2::new(r.left(), y0), c_left);
        mesh.colored_vertex(Pos2::new(r.left() + glow_w, y0), c_right);
        mesh.colored_vertex(Pos2::new(r.left() + glow_w, y1), c_right);
        mesh.colored_vertex(Pos2::new(r.left(), y1), c_left);
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        painter.add(Shape::mesh(mesh));
    }

    fn render_segmented_tabs(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::Frame::NONE
            .fill(PLOT_BG)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(CornerRadius::same(9))
            .inner_margin(Vec2::new(3.0, 3.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    if segmented_tab_item(ui, "Dashboard", self.active_tab == ActiveTab::Dashboard)
                    {
                        self.active_tab = ActiveTab::Dashboard;
                    }
                    if segmented_tab_item(
                        ui,
                        "Personal Settings",
                        self.active_tab == ActiveTab::Personal,
                    ) {
                        self.active_tab = ActiveTab::Personal;
                    }
                    if segmented_tab_item(ui, "Checkup", self.active_tab == ActiveTab::Checkup) {
                        self.active_tab = ActiveTab::Checkup;
                        if !self.checkup_loaded {
                            self.checkup_loaded = true;
                            spawn_checkup(
                                Arc::clone(&self.checkup),
                                Arc::clone(&self.checkup_busy),
                                ctx.clone(),
                            );
                        }
                    }
                });
            });
    }

    fn render_footer(&mut self, ctx: &egui::Context, snap: &TelemetrySnapshot) {
        let resp = egui::TopBottomPanel::bottom("nitro_footer")
            .frame(
                egui::Frame::NONE
                    .fill(SURFACE_HEADER)
                    .inner_margin(Vec2::new(16.0, 7.0)),
            )
            .show(ctx, |ui| {
                centered_container(ui, |ui| {
                    ui.horizontal(|ui| {
                        if self.tray.is_some()
                            && toggle_switch(
                                ui,
                                &mut self.config.hide_on_close,
                                "Hide to system tray on close",
                                ACCENT,
                            )
                        {
                            let _ = self.config.save();
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "Using {:.0} MB  ·  Keep NitroSense installed as a fallback",
                                    snap.system.self_ram_mb
                                ))
                                .size(T_SM)
                                .color(TEXT_DIM),
                            );
                        });
                    });
                });
            });

        let r = resp.response.rect;
        ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            Id::new("footer_hairline"),
        ))
        .line_segment(
            [Pos2::new(r.left(), r.top()), Pos2::new(r.right(), r.top())],
            Stroke::new(1.0_f32, BORDER_SUBTLE),
        );
    }

    fn render_failsafe_banner(&mut self, ui: &mut egui::Ui, alert: &str) {
        if notice_banner(ui, ACCENT, alert, None, "Dismiss") {
            self.telemetry.dismiss_failsafe();
        }
    }

    fn render_update_notice(&mut self, ui: &mut egui::Ui, version: &str) {
        if notice_banner(
            ui,
            CYAN,
            &format!("nitro-rs {version} is ready"),
            Some("Restart now, or it will be used next time. Restarting sets the fans to Auto and turns the curve off."),
            "Restart now",
        ) {
            match self.updater.launch_new_version() {
                Ok(()) => self.quit_now(),
                Err(e) => self.update_error = Some(e),
            }
        }
        if let Some(err) = &self.update_error {
            ui.add_space(4.0);
            ui.label(RichText::new(err).size(T_SM).color(ACCENT));
        }
    }

    fn render_admin_notice(&mut self, ui: &mut egui::Ui) {
        if notice_banner(
            ui,
            WARN,
            "Running without administrator rights",
            Some("CPU temperature, fan speeds, fan control and the charge limit need them."),
            "Restart as administrator",
        ) {
            match relaunch_elevated() {
                Ok(()) => self.quit_now(),
                Err(e) => self.elevate_error = Some(e),
            }
        }
        if let Some(err) = &self.elevate_error {
            ui.add_space(4.0);
            ui.label(RichText::new(err).size(T_SM).color(ACCENT));
        }
    }

    fn render_dashboard(
        &mut self,
        ui: &mut egui::Ui,
        _ctx: &egui::Context,
        snap: &TelemetrySnapshot,
    ) {
        // 1. KPI Summary Row: GPU (NVML) | CPU & Memory
        two_col_row(
            ui,
            COL_GAP,
            |ui| {
                let gpu_temp = snap.gpu.temp_c.or(snap.acer.gpu_temp_c);
                let (gpu_state_lbl, gpu_state_col) = thermal_badge(gpu_temp);
                card_with_badge(
                    ui,
                    "GPU",
                    snap.gpu.name.as_deref().unwrap_or("Unavailable"),
                    gpu_state_lbl,
                    gpu_state_col,
                    gpu_state_col,
                    |ui| {
                        // Radial thermal gauge + 2 structured telemetry mini-tiles
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 12.0;
                            let norm = gpu_temp
                                .map(|t| ((t as f32 - 20.0) / 80.0).clamp(0.0, 1.0))
                                .unwrap_or(0.0);
                            let val = gpu_temp
                                .map(|t| format!("{t}°"))
                                .unwrap_or_else(|| "--".into());
                            draw_radial_gauge(ui, &val, "TEMP", norm, gpu_state_col);

                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 6.0;
                                let pwr = snap
                                    .gpu
                                    .power_w
                                    .map(|w| format!("{w:.1} W"))
                                    .unwrap_or_else(|| "— W".into());
                                let clk = match (snap.gpu.graphics_mhz, snap.gpu.memory_mhz) {
                                    (Some(g), Some(m)) => format!("{g} / {m} MHz"),
                                    _ => "— / — MHz".into(),
                                };
                                inset_kpi_tile(ui, "POWER DRAW", &pwr, TEXT_PRIMARY);
                                inset_kpi_tile(ui, "CORE / MEM", &clk, CYAN);
                            });
                        });

                        ui.add_space(10.0);

                        let util_frac = snap
                            .gpu
                            .gpu_util_pct
                            .map(|u| (u as f32 / 100.0).clamp(0.0, 1.0))
                            .unwrap_or(0.0);
                        let util_txt = snap
                            .gpu
                            .gpu_util_pct
                            .map(|u| format!("{u:>3}%"))
                            .unwrap_or_else(|| " —%".into());
                        let util_col = if util_frac > 0.88 { WARN } else { CYAN };
                        thin_metric_bar(ui, "GPU Utilization", &util_txt, util_frac, util_col);

                        ui.add_space(8.0);

                        let (vram_frac, vram_txt) =
                            match (snap.gpu.vram_used_mib, snap.gpu.vram_total_mib) {
                                (Some(u), Some(t)) if t > 0 => (
                                    (u as f32 / t as f32).clamp(0.0, 1.0),
                                    format!("{u:>4} / {t} MiB"),
                                ),
                                _ => (0.0, "— / — MiB".into()),
                            };
                        let vram_col = if vram_frac > 0.85 { ACCENT } else { EMBER };
                        thin_metric_bar(ui, "VRAM Allocation", &vram_txt, vram_frac, vram_col);

                        if let Some(err) = &snap.gpu.error {
                            ui.add_space(6.0);
                            ui.label(RichText::new(err).size(T_SM).color(WARN));
                        }
                    },
                );
            },
            |ui| {
                let cpu_temp = snap.acer.cpu_temp_c;
                let needs_admin = snap.acer.status == WmiStatus::NeedsAdmin;
                let (cpu_state_lbl, cpu_state_col) = if cpu_temp.is_none() && needs_admin {
                    ("NEEDS ADMIN", WARN)
                } else {
                    thermal_badge(cpu_temp)
                };
                let cpu_sub = if snap.system.cpu_label.is_empty() {
                    "System Processor"
                } else {
                    &snap.system.cpu_label
                };
                card_with_badge(
                    ui,
                    "CPU & MEMORY",
                    cpu_sub,
                    cpu_state_lbl,
                    cpu_state_col,
                    if cpu_temp.is_some() {
                        cpu_state_col
                    } else {
                        CYAN
                    },
                    |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 12.0;
                            let norm = cpu_temp
                                .map(|t| ((t as f32 - 20.0) / 80.0).clamp(0.0, 1.0))
                                .unwrap_or(0.0);
                            let val = cpu_temp
                                .map(|t| format!("{t}°"))
                                .unwrap_or_else(|| "--".into());
                            let gauge_col = if cpu_temp.is_some() {
                                cpu_state_col
                            } else {
                                TEXT_DIM
                            };
                            draw_radial_gauge(ui, &val, "TEMP", norm, gauge_col);

                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 6.0;
                                let cpu_clk = snap
                                    .system
                                    .cpu_freq_mhz
                                    .map(|m| format!("{m} MHz"))
                                    .unwrap_or_else(|| "— MHz".into());
                                let gpu_wmi = snap
                                    .acer
                                    .gpu_temp_c
                                    .map(|t| format!("{t} °C"))
                                    .unwrap_or_else(|| {
                                        if needs_admin { "Needs admin" } else { "—" }.into()
                                    });
                                inset_kpi_tile(ui, "CPU CORE CLOCK", &cpu_clk, CYAN);
                                inset_kpi_tile(
                                    ui,
                                    "GPU TEMP (ACER)",
                                    &gpu_wmi,
                                    if snap.acer.gpu_temp_c.is_some() {
                                        TEXT_PRIMARY
                                    } else {
                                        TEXT_DIM
                                    },
                                );
                            });
                        });

                        ui.add_space(10.0);

                        let cpu_frac = (snap.system.cpu_usage_pct / 100.0).clamp(0.0, 1.0);
                        let cpu_txt = format!("{:>5.1}%", snap.system.cpu_usage_pct);
                        let cpu_bar_col = if cpu_frac > 0.85 { ACCENT } else { CYAN };
                        thin_metric_bar(ui, "CPU Utilization", &cpu_txt, cpu_frac, cpu_bar_col);

                        ui.add_space(8.0);

                        let ram_frac = if snap.system.ram_total_gb > 0.0 {
                            (snap.system.ram_used_gb / snap.system.ram_total_gb).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let ram_txt = format!(
                            "{:>5.2} / {:.2} GB",
                            snap.system.ram_used_gb, snap.system.ram_total_gb
                        );
                        let ram_bar_col = if ram_frac > 0.88 { WARN } else { OK };
                        thin_metric_bar(ui, "System Memory", &ram_txt, ram_frac, ram_bar_col);
                    },
                );
            },
        );

        ui.add_space(14.0);

        // 2. Operating Mode Selector (Acer EC-HID v6.0: Quiet | Balanced | Performance | Turbo)
        self.render_operating_mode_card(ui, snap);

        ui.add_space(14.0);

        // 3. Live 60s Telemetry Graphs (with 14px gutter & interactive hover scrubber)
        card(ui, "LAST 60 SECONDS", CYAN, |ui| {
            let cpu_temps: Vec<Option<f32>> = snap
                .history
                .iter()
                .map(|s| s.cpu_temp_c.map(|v| v as f32))
                .collect();
            let gpu_temps: Vec<Option<f32>> = snap
                .history
                .iter()
                .map(|s| s.gpu_temp_c.map(|v| v as f32))
                .collect();
            let cpu_rpms: Vec<Option<f32>> = snap
                .history
                .iter()
                .map(|s| s.cpu_fan_rpm.map(|v| v as f32))
                .collect();
            let gpu_rpms: Vec<Option<f32>> = snap
                .history
                .iter()
                .map(|s| s.gpu_fan_rpm.map(|v| v as f32))
                .collect();

            two_col_row(
                ui,
                COL_GAP,
                |ui| {
                    draw_telemetry_graph(
                        ui,
                        "Temperatures",
                        ("CPU", &cpu_temps, ACCENT),
                        ("GPU", &gpu_temps, OK),
                        25.0,
                        100.0,
                        &[25.0, 50.0, 75.0, 100.0],
                        Some(85.0),
                        "°C",
                        "Collecting temperatures...",
                    );
                },
                |ui| {
                    let empty_hint = if snap.acer.status == WmiStatus::NeedsAdmin {
                        "Fan speeds need administrator rights"
                    } else {
                        "Waiting for fan speeds..."
                    };
                    draw_telemetry_graph(
                        ui,
                        "Fan Speed",
                        ("CPU", &cpu_rpms, CYAN),
                        ("GPU", &gpu_rpms, WARN),
                        0.0,
                        6500.0,
                        &[0.0, 2000.0, 4000.0, 6000.0],
                        None,
                        "RPM",
                        empty_hint,
                    );
                },
            );
        });

        ui.add_space(14.0);

        // 3. Fan Control Card (Acer WMI + Interactive 4-Point Fan Curve)
        self.render_fan_control_card(ui, snap);

        ui.add_space(14.0);

        // 4. Bottom 2-Column Row: Windows Power Plan | App & Startup
        two_col_row(
            ui,
            COL_GAP,
            |ui| {
                card(ui, "WINDOWS POWER PLAN", ACCENT, |ui| {
                    ui.set_min_height(64.0);
                    let mut switch_target: Option<(String, String)> = None;
                    let mut refresh_plans = false;

                    ui.horizontal_wrapped(|ui| {
                        for plan in &self.power_plans {
                            if pill_radio_chip(ui, &plan.name, plan.active, ACCENT) && !plan.active
                            {
                                switch_target = Some((plan.guid.clone(), plan.name.clone()));
                            }
                        }

                        if ui.add(subtle_btn("Refresh")).clicked() {
                            refresh_plans = true;
                        }
                    });

                    if let Some((guid, name)) = switch_target {
                        match set_active_power_plan(&guid) {
                            Ok(()) => {
                                self.power_status =
                                    Some(Ok(format!("Switched power plan to {name}")));
                                if let Ok(plans) = list_power_plans() {
                                    self.power_plans = plans;
                                }
                            }
                            Err(e) => self.power_status = Some(Err(e)),
                        }
                    } else if refresh_plans {
                        match list_power_plans() {
                            Ok(plans) => {
                                self.power_plans = plans;
                                self.power_status = None;
                            }
                            Err(e) => self.power_status = Some(Err(e)),
                        }
                    }

                    if let Some(status) = &self.power_status {
                        ui.add_space(6.0);
                        status_line(ui, status);
                    }
                });
            },
            |ui| {
                card(ui, "APP & STARTUP", OK, |ui| {
                    ui.set_min_height(64.0);
                    let mut auto_on = self.autostart_enabled;
                    if toggle_switch(
                        ui,
                        &mut auto_on,
                        "Auto-Start on Login (Admin, Tray)",
                        OK,
                    ) {
                        let res = set_autostart(auto_on);
                        if res.is_ok() {
                            self.autostart_enabled = auto_on;
                        }
                        self.startup_status = Some(res);
                    }

                    ui.add_space(2.0);
                    if toggle_switch(
                        ui,
                        &mut self.config.auto_update,
                        "Update automatically from GitHub",
                        OK,
                    ) {
                        let _ = self.config.save();
                        self.updater.set_automatic(self.config.auto_update);
                    }

                    ui.add_space(8.0);
                    let update = self.updater.status();
                    let update_busy = matches!(
                        update,
                        UpdateStatus::Checking
                            | UpdateStatus::Downloading(_)
                            | UpdateStatus::Installed { .. }
                    );
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .add_enabled(!update_busy, subtle_btn("Update now"))
                            .clicked()
                        {
                            self.updater.check_now();
                        }
                        if ui.add(subtle_btn("Create Start Menu Shortcut")).clicked() {
                            self.startup_status = Some(create_start_menu_shortcut());
                        }
                    });

                    let update_line: Option<(String, Color32)> = match update {
                        UpdateStatus::Idle => None,
                        UpdateStatus::Checking => {
                            Some(("Checking for updates...".into(), TEXT_MUTED))
                        }
                        UpdateStatus::Downloading(v) => {
                            Some((format!("Downloading version {v}..."), TEXT_MUTED))
                        }
                        UpdateStatus::UpToDate => Some((
                            concat!("Version ", env!("CARGO_PKG_VERSION"), " is up to date").into(),
                            OK,
                        )),
                        UpdateStatus::Installed { version, .. } => {
                            Some((format!("Version {version} is used from the next start"), OK))
                        }
                        UpdateStatus::Failed(e) => Some((e, WARN)),
                    };
                    if let Some((text, color)) = update_line {
                        ui.add_space(6.0);
                        ui.label(RichText::new(text).size(T_SM).color(color));
                    }

                    if let Some(status) = &self.startup_status {
                        ui.add_space(6.0);
                        status_line(ui, status);
                    }
                });
            },
        );
    }

    fn render_operating_mode_card(&mut self, ui: &mut egui::Ui, snap: &TelemetrySnapshot) {
        let om = &snap.operating_mode;
        let (pwr_lbl, pwr_col) = match &om.status {
            EcHidStatus::Ready => {
                if om.ac_plugged == Some(false) {
                    ("ON BATTERY", WARN)
                } else if om.mode_limit_ok == Some(false) {
                    ("ADAPTER LIMITED", WARN)
                } else {
                    ("AC PLUGGED IN", OK)
                }
            }
            EcHidStatus::Initializing => ("DETECTING", TEXT_MUTED),
            EcHidStatus::Unavailable(_) => ("UNAVAILABLE", TEXT_MUTED),
        };

        let stripe_col = om.current.map(operating_mode_color).unwrap_or(ACCENT);
        card_with_badge(
            ui,
            "OPERATING MODE",
            "Sets CPU and GPU power limits and the matching Windows power mode",
            pwr_lbl,
            pwr_col,
            stripe_col,
            |ui| match &om.status {
                EcHidStatus::Ready => {
                    let mut clicked_mode: Option<OperatingMode> = None;
                    let gap = 10.0;
                    let total_w = ui.available_width();
                    let col_w = ((total_w - gap * 3.0) * 0.25).max(118.0);
                    let prev_x = ui.spacing().item_spacing.x;

                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        for (idx, mode) in OperatingMode::SELECTABLE_AC.iter().copied().enumerate()
                        {
                            if idx > 0 {
                                ui.add_space(gap);
                            }
                            let selected = om.current == Some(mode);
                            let avail = om.can_select(mode);
                            ui.allocate_ui_with_layout(
                                Vec2::new(col_w, 0.0),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.spacing_mut().item_spacing.x = prev_x;
                                    ui.set_width(col_w);
                                    if operating_mode_tile(ui, mode, selected, avail) && !selected {
                                        clicked_mode = Some(mode);
                                    }
                                },
                            );
                        }
                    });

                    if let Some(target) = clicked_mode {
                        self.telemetry.set_operating_mode(target);
                    }

                    ui.add_space(10.0);

                    // Compact telemetry footer strip describing the active profile
                    egui::Frame::NONE
                        .fill(PLOT_BG)
                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Vec2::new(10.0, 7.0))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                if let Some(cur) = om.current {
                                    let col = operating_mode_color(cur);
                                    status_dot(ui, col);
                                    ui.label(
                                        RichText::new(cur.label())
                                            .size(T_SM)
                                            .strong()
                                            .color(col),
                                    );
                                    ui.label(
                                        RichText::new(format!("· {}", cur.description()))
                                            .size(T_SM)
                                            .color(TEXT_MUTED),
                                    );
                                } else {
                                    ui.label(
                                        RichText::new("Reading active EC operating mode...")
                                            .size(T_SM)
                                            .color(TEXT_DIM),
                                    );
                                }

                                if om.current == Some(OperatingMode::Turbo)
                                    && matches!(
                                        detect_fan_ui_mode(snap),
                                        FanUiMode::Custom | FanUiMode::Curve
                                    )
                                {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        badge_micro(ui, "TIP: FAN AUTO FOR EC TURBO", WARN);
                                    });
                                }
                            });
                        });

                    if let Some(res) = &snap.mode_action {
                        ui.add_space(6.0);
                        status_line(ui, res);
                    }
                }
                EcHidStatus::Initializing => {
                    ui.label(
                        RichText::new("Probing Acer EC-HID operating mode controller...")
                            .size(T_MD)
                            .color(TEXT_MUTED),
                    );
                }
                EcHidStatus::Unavailable(msg) => {
                    ui.label(RichText::new(msg).size(T_SM).color(TEXT_MUTED));
                }
            },
        );
    }

    fn render_fan_control_card(&mut self, ui: &mut egui::Ui, snap: &TelemetrySnapshot) {
        let (status_lbl, status_col) = match &snap.acer.status {
            WmiStatus::Ok => ("Connected", OK),
            WmiStatus::NeedsAdmin => ("Admin Required", WARN),
            WmiStatus::Initializing => ("Initializing", TEXT_MUTED),
            WmiStatus::Unavailable(_) => ("Unavailable", WARN),
        };

        card_with_badge(
            ui,
            "FAN CONTROL",
            "30–100% · returns to Auto at 90°C CPU or 85°C GPU, and when you quit",
            status_lbl,
            status_col,
            ACCENT,
            |ui| match &snap.acer.status {
                WmiStatus::Ok => {
                    // Live RPM Readout Strip
                    two_col_row(
                        ui,
                        COL_GAP,
                        |ui| {
                            fan_stat_tile(
                                ui,
                                "CPU FAN",
                                snap.acer.cpu_fan_rpm,
                                snap.acer.cpu_fan_pct,
                                snap.acer.cpu_fan_mode,
                                CYAN,
                            );
                        },
                        |ui| {
                            fan_stat_tile(
                                ui,
                                "GPU FAN",
                                snap.acer.gpu_fan_rpm,
                                snap.acer.gpu_fan_pct,
                                snap.acer.gpu_fan_mode,
                                WARN,
                            );
                        },
                    );

                    ui.add_space(10.0);

                    // Top Controls Row: Unlock Toggle + Link Toggle + Active Curve Pill
                    ui.horizontal_wrapped(|ui| {
                        toggle_switch(
                            ui,
                            &mut self.controls_unlocked,
                            "Unlock Fan Controls",
                            ACCENT,
                        );
                        ui.add_space(12.0);
                        if toggle_switch(ui, &mut self.config.link_fans, "Link CPU & GPU", CYAN) {
                            let _ = self.config.save();
                        }

                        if snap.curve_active {
                            ui.add_space(8.0);
                            let label = match snap.curve_target_pct {
                                Some((c, g)) => format!("Curve Active · CPU {c}% / GPU {g}%"),
                                None => "Curve Active".into(),
                            };
                            mono_pill(ui, &label, CYAN);
                        }
                    });

                    ui.add_space(10.0);

                    // Segmented Mode Selector: Auto · Max / Turbo · Curve · Custom
                    let current_mode = detect_fan_ui_mode(snap);
                    ui.add_enabled_ui(self.controls_unlocked, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            egui::Frame::NONE
                                .fill(PLOT_BG)
                                .stroke(Stroke::new(1.0_f32, BORDER))
                                .corner_radius(CornerRadius::same(9))
                                .inner_margin(Vec2::new(3.0, 3.0))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 3.0;
                                        if mode_segment_btn(
                                            ui,
                                            "Auto",
                                            current_mode == FanUiMode::Auto,
                                            OK,
                                        ) {
                                            self.telemetry.set_fan_mode(FanMode::Auto);
                                        }
                                        if mode_segment_btn(
                                            ui,
                                            "Max / Turbo",
                                            current_mode == FanUiMode::Max,
                                            ACCENT,
                                        ) {
                                            self.telemetry.set_fan_mode(FanMode::Max);
                                        }
                                        if mode_segment_btn(
                                            ui,
                                            "Curve",
                                            current_mode == FanUiMode::Curve,
                                            CYAN,
                                        ) {
                                            self.config.curve = self.config.curve.normalized();
                                            let _ = self.config.save();
                                            self.telemetry.enable_curve(self.config.curve.clone());
                                        }
                                        if mode_segment_btn(
                                            ui,
                                            "Custom",
                                            current_mode == FanUiMode::Custom,
                                            EMBER,
                                        ) {
                                            let _ = self.config.save();
                                            self.telemetry.set_fan_mode(FanMode::Custom {
                                                cpu_pct: self.config.custom_cpu_pct,
                                                gpu_pct: self.config.custom_gpu_pct,
                                            });
                                        }
                                    });
                                });

                            if !self.controls_unlocked {
                                ui.label(
                                    RichText::new("Unlock above to apply fan mode changes")
                                        .size(T_SM)
                                        .color(TEXT_DIM),
                                );
                            }
                        });

                        ui.add_space(10.0);

                        // Custom Fan Sliders Panel (precision painted sliders)
                        egui::Frame::NONE
                            .fill(CARD_ELEVATED)
                            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .corner_radius(CornerRadius::same(9))
                            .inner_margin(Vec2::new(12.0, 10.0))
                            .show(ui, |ui| {
                                let prev_cpu = self.config.custom_cpu_pct;
                                let prev_gpu = self.config.custom_gpu_pct;
                                let mut next_cpu = prev_cpu;
                                let mut next_gpu = prev_gpu;
                                two_col_row(
                                    ui,
                                    COL_GAP,
                                    |ui| {
                                        custom_fan_slider(
                                            ui,
                                            "cpu_fan_slider",
                                            "Custom CPU Fan",
                                            &mut next_cpu,
                                            CYAN,
                                        );
                                    },
                                    |ui| {
                                        custom_fan_slider(
                                            ui,
                                            "gpu_fan_slider",
                                            "Custom GPU Fan",
                                            &mut next_gpu,
                                            WARN,
                                        );
                                    },
                                );
                                if next_cpu != prev_cpu {
                                    self.config.custom_cpu_pct = next_cpu;
                                    if self.config.link_fans {
                                        self.config.custom_gpu_pct = next_cpu;
                                    }
                                } else if next_gpu != prev_gpu {
                                    self.config.custom_gpu_pct = next_gpu;
                                    if self.config.link_fans {
                                        self.config.custom_cpu_pct = next_gpu;
                                    }
                                }

                                ui.add_space(8.0);
                                ui.horizontal_wrapped(|ui| {
                                    let apply_btn = egui::Button::new(
                                        RichText::new("Apply Custom Speeds")
                                            .size(T_SM)
                                            .strong()
                                            .color(Color32::WHITE),
                                    )
                                    .fill(EMBER.gamma_multiply(0.26))
                                    .stroke(Stroke::new(1.0_f32, EMBER.gamma_multiply(0.8)));
                                    if ui.add(apply_btn).clicked() {
                                        let _ = self.config.save();
                                        self.telemetry.set_fan_mode(FanMode::Custom {
                                            cpu_pct: self.config.custom_cpu_pct,
                                            gpu_pct: self.config.custom_gpu_pct,
                                        });
                                    }
                                    ui.label(
                                        RichText::new(
                                            "Changes apply when you press the button.",
                                        )
                                        .size(T_XS)
                                        .color(TEXT_DIM),
                                    );
                                });
                            });
                    });

                    ui.add_space(12.0);

                    // Interactive 4-Point Fan Curve Editor
                    self.render_interactive_fan_curve(ui, snap, false);

                    if let Some(res) = &snap.last_action {
                        ui.add_space(8.0);
                        status_line(ui, res);
                    }
                }
                WmiStatus::NeedsAdmin => {
                    ui.label(
                        RichText::new(
                            "Fan control needs administrator rights. You can edit and save the curve now, then turn on Curve after restarting.",
                        )
                        .size(T_SM)
                        .color(TEXT_MUTED),
                    );
                    ui.add_space(10.0);
                    // Curve config preview (pure config.ini editing; zero WMI writes)
                    self.render_interactive_fan_curve(ui, snap, true);
                }
                WmiStatus::Initializing => {
                    ui.label(
                        RichText::new("Initializing Acer WMI telemetry worker...")
                            .size(T_MD)
                            .color(TEXT_MUTED),
                    );
                }
                WmiStatus::Unavailable(msg) => {
                    ui.label(RichText::new(msg).size(T_MD).color(TEXT_MUTED));
                }
            },
        );
    }

    fn render_interactive_fan_curve(
        &mut self,
        ui: &mut egui::Ui,
        snap: &TelemetrySnapshot,
        preview_only: bool,
    ) {
        egui::Frame::NONE
            .fill(CARD_ELEVATED)
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(9))
            .inner_margin(Vec2::new(12.0, 10.0))
            .show(ui, |ui| {
                // Header row with quick presets
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new("FAN CURVE")
                            .size(T_SM)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.add_space(4.0);
                    mono_pill(
                        ui,
                        &format!("±{}°C hyst", self.config.curve.hysteresis_c),
                        TEXT_MUTED,
                    );
                    if preview_only {
                        badge_micro(ui, "Preview", CYAN);
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let presets: [(&str, [CurvePoint; 4]); 3] = [
                            (
                                "Performance",
                                [
                                    CurvePoint { temp_c: 40, fan_pct: 45 },
                                    CurvePoint { temp_c: 55, fan_pct: 65 },
                                    CurvePoint { temp_c: 70, fan_pct: 85 },
                                    CurvePoint { temp_c: 80, fan_pct: 100 },
                                ],
                            ),
                            (
                                "Balanced",
                                FanCurveConfig::default().points,
                            ),
                            (
                                "Silent",
                                [
                                    CurvePoint { temp_c: 50, fan_pct: 30 },
                                    CurvePoint { temp_c: 65, fan_pct: 42 },
                                    CurvePoint { temp_c: 78, fan_pct: 65 },
                                    CurvePoint { temp_c: 88, fan_pct: 92 },
                                ],
                            ),
                        ];
                        for (name, pts) in presets {
                            let is_active = self.config.curve.points == pts;
                            let mut btn = egui::Button::new(
                                RichText::new(name)
                                    .size(T_XS)
                                    .color(if is_active { Color32::WHITE } else { TEXT_MUTED }),
                            )
                            .corner_radius(CornerRadius::same(5));
                            if is_active {
                                btn = btn
                                    .fill(CYAN.gamma_multiply(0.22))
                                    .stroke(Stroke::new(1.0_f32, CYAN.gamma_multiply(0.7)));
                            } else {
                                btn = btn
                                    .fill(CARD)
                                    .stroke(Stroke::new(1.0_f32, BORDER));
                            }
                            if ui.add(btn).clicked() {
                                self.config.curve.points = pts;
                                self.config.curve = self.config.curve.normalized();
                                let _ = self.config.save();
                                self.telemetry.update_curve(self.config.curve.clone());
                            }
                        }
                        ui.label(RichText::new("Presets:").size(T_XS).color(TEXT_DIM));
                    });
                });

                ui.add_space(6.0);

                // Interactive Painter Graph
                let desired = Vec2::new(ui.available_width(), 176.0);
                let (rect, response) = ui.allocate_exact_size(desired, Sense::click_and_drag());
                let painter = ui.painter_at(rect);

                painter.rect(
                    rect,
                    CornerRadius::same(8),
                    PLOT_BG,
                    Stroke::new(1.0_f32, BORDER),
                    StrokeKind::Inside,
                );

                let pad_left = 40.0;
                let pad_right = 16.0;
                let pad_top = 14.0;
                let pad_bottom = 24.0;
                let plot = Rect::from_min_max(
                    Pos2::new(rect.left() + pad_left, rect.top() + pad_top),
                    Pos2::new(rect.right() - pad_right, rect.bottom() - pad_bottom),
                );

                let min_t = MIN_CURVE_TEMP_C as f32;
                let max_t = MAX_CURVE_TEMP_C as f32;
                let min_f = MIN_CURVE_FAN_PCT as f32;
                let max_f = MAX_CURVE_FAN_PCT as f32;

                let temp_to_x = |t: f32| -> f32 {
                    plot.left() + ((t - min_t) / (max_t - min_t)).clamp(0.0, 1.0) * plot.width()
                };
                let fan_to_y = |f: f32| -> f32 {
                    plot.bottom() - ((f - min_f) / (max_f - min_f)).clamp(0.0, 1.0) * plot.height()
                };
                let x_to_temp = |x: f32| -> u8 {
                    let frac = ((x - plot.left()) / plot.width()).clamp(0.0, 1.0);
                    (min_t + frac * (max_t - min_t))
                        .round()
                        .clamp(min_t, max_t) as u8
                };
                let y_to_fan = |y: f32| -> u8 {
                    let frac = ((plot.bottom() - y) / plot.height()).clamp(0.0, 1.0);
                    (min_f + frac * (max_f - min_f))
                        .round()
                        .clamp(min_f, max_f) as u8
                };

                // Failsafe danger shading (>= 85°C)
                let fs_x = temp_to_x(85.0);
                let fs_rect = Rect::from_min_max(
                    Pos2::new(fs_x, plot.top()),
                    Pos2::new(plot.right(), plot.bottom()),
                );
                painter.rect_filled(fs_rect, CornerRadius::ZERO, ACCENT.gamma_multiply(0.09));
                paint_dashed_line_v(
                    &painter,
                    fs_x,
                    plot.top(),
                    plot.bottom(),
                    Stroke::new(1.0_f32, ACCENT.gamma_multiply(0.45)),
                );
                painter.text(
                    Pos2::new(fs_x + 4.0, plot.top() + 3.0),
                    Align2::LEFT_TOP,
                    "85°+ AUTO",
                    FontId::monospace(T_XS),
                    ACCENT.gamma_multiply(0.8),
                );

                // Subtle dashed horizontal gridlines (Fan %)
                for pct in [30.0f32, 50.0, 75.0, 100.0] {
                    let y = fan_to_y(pct);
                    paint_dashed_line_h(
                        &painter,
                        plot.left(),
                        plot.right(),
                        y,
                        Stroke::new(1.0_f32, BORDER_SUBTLE),
                    );
                    painter.text(
                        Pos2::new(plot.left() - 6.0, y),
                        Align2::RIGHT_CENTER,
                        format!("{pct:.0}%"),
                        FontId::monospace(T_XS),
                        TEXT_DIM,
                    );
                }

                // Vertical gridlines (Temp °C)
                for temp in [30.0f32, 45.0, 60.0, 75.0, 90.0] {
                    let x = temp_to_x(temp);
                    painter.line_segment(
                        [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
                        Stroke::new(1.0_f32, BORDER_SUBTLE),
                    );
                    painter.text(
                        Pos2::new(x, plot.bottom() + 6.0),
                        Align2::CENTER_TOP,
                        format!("{temp:.0}°C"),
                        FontId::monospace(T_XS),
                        TEXT_DIM,
                    );
                }

                // Handle pointer drag interaction on the 4 nodes
                let mut dragged_changed = false;
                let mut drag_finished = false;
                let pointer_pos = response.interact_pointer_pos().or_else(|| response.hover_pos());

                let mut hovered_node: Option<usize> = None;
                if let Some(ppos) = pointer_pos {
                    let mut best_dist = 16.0f32;
                    for (i, pt) in self.config.curve.points.iter().enumerate() {
                        let npos =
                            Pos2::new(temp_to_x(pt.temp_c as f32), fan_to_y(pt.fan_pct as f32));
                        let d = npos.distance(ppos);
                        if d < best_dist {
                            best_dist = d;
                            hovered_node = Some(i);
                        }
                    }
                }

                if hovered_node.is_some() || self.dragging_curve_pt.is_some() {
                    ui.ctx().set_cursor_icon(CursorIcon::Grab);
                }

                if response.drag_started() {
                    if let Some(idx) = hovered_node {
                        self.dragging_curve_pt = Some(idx);
                    }
                }

                if response.dragged() {
                    if let (Some(idx), Some(ppos)) =
                        (self.dragging_curve_pt, response.interact_pointer_pos())
                    {
                        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                        let min_bound = if idx == 0 {
                            MIN_CURVE_TEMP_C
                        } else {
                            self.config.curve.points[idx - 1].temp_c.saturating_add(2)
                        };
                        let max_bound = if idx == 3 {
                            MAX_CURVE_TEMP_C
                        } else {
                            self.config.curve.points[idx + 1].temp_c.saturating_sub(2)
                        };
                        let new_t = x_to_temp(ppos.x).clamp(min_bound, max_bound.max(min_bound));
                        let new_f = y_to_fan(ppos.y);
                        if self.config.curve.points[idx].temp_c != new_t
                            || self.config.curve.points[idx].fan_pct != new_f
                        {
                            self.config.curve.points[idx].temp_c = new_t;
                            self.config.curve.points[idx].fan_pct = new_f;
                            dragged_changed = true;
                        }
                    }
                }

                if response.drag_stopped() && self.dragging_curve_pt.is_some() {
                    self.dragging_curve_pt = None;
                    drag_finished = true;
                }

                if drag_finished {
                    self.config.curve = self.config.curve.normalized();
                    let _ = self.config.save();
                    self.telemetry.update_curve(self.config.curve.clone());
                } else if dragged_changed {
                    ui.ctx().request_repaint();
                }

                // Multi-stop thermal-colored piecewise curve matching FanCurveConfig::evaluate()
                let pts = self.config.curve.points;
                let curve_samples: [(f32, f32); 6] = [
                    (min_t, pts[0].fan_pct as f32),
                    (pts[0].temp_c as f32, pts[0].fan_pct as f32),
                    (pts[1].temp_c as f32, pts[1].fan_pct as f32),
                    (pts[2].temp_c as f32, pts[2].fan_pct as f32),
                    (pts[3].temp_c as f32, pts[3].fan_pct as f32),
                    (max_t, pts[3].fan_pct as f32),
                ];

                let screen_pts: Vec<(Pos2, Color32)> = curve_samples
                    .iter()
                    .map(|&(t, f)| (Pos2::new(temp_to_x(t), fan_to_y(f)), curve_spectrum_color(t)))
                    .collect();

                // Translucent multi-stop thermal gradient fill beneath curve
                paint_gradient_area_fill(&painter, &screen_pts, plot.bottom(), 54, 4);

                // Soft thermal glow + crisp spectrum segments
                for pair in screen_pts.windows(2) {
                    let (p0, c0) = pair[0];
                    let (p1, c1) = pair[1];
                    let mid_c = lerp_color32(c0, c1, 0.5);
                    painter.line_segment([p0, p1], Stroke::new(5.5_f32, mid_c.gamma_multiply(0.22)));
                    painter.line_segment([p0, p1], Stroke::new(2.3_f32, mid_c));
                }

                // Live Current-Temperature Crosshair Dots (CPU crimson, GPU emerald)
                let gpu_temp = snap.gpu.temp_c.or(snap.acer.gpu_temp_c);
                let cpu_x_opt = snap
                    .acer
                    .cpu_temp_c
                    .map(|t| temp_to_x((t as f32).clamp(min_t, max_t)));
                if let Some(cpu_t) = snap.acer.cpu_temp_c {
                    paint_live_curve_crosshair(
                        &painter,
                        plot,
                        &self.config.curve,
                        cpu_t,
                        "CPU",
                        ACCENT,
                        &temp_to_x,
                        &fan_to_y,
                        false,
                    );
                }
                if let Some(gpu_t) = gpu_temp {
                    let gx = temp_to_x((gpu_t as f32).clamp(min_t, max_t));
                    let offset_down = cpu_x_opt.map(|cx| (cx - gx).abs() < 50.0).unwrap_or(false);
                    paint_live_curve_crosshair(
                        &painter,
                        plot,
                        &self.config.curve,
                        gpu_t,
                        "GPU",
                        OK,
                        &temp_to_x,
                        &fan_to_y,
                        offset_down,
                    );
                }

                // Draw the 4 draggable control nodes
                for (i, pt) in self.config.curve.points.iter().enumerate() {
                    let pos = Pos2::new(temp_to_x(pt.temp_c as f32), fan_to_y(pt.fan_pct as f32));
                    let node_col = curve_spectrum_color(pt.temp_c as f32);
                    let active = self.dragging_curve_pt == Some(i) || hovered_node == Some(i);
                    let radius = if active { 7.2 } else { 5.8 };

                    if active {
                        painter.circle_filled(pos, radius + 4.8, node_col.gamma_multiply(0.28));
                    }
                    painter.circle(
                        pos,
                        radius,
                        PLOT_BG,
                        Stroke::new(2.2_f32, if active { Color32::WHITE } else { node_col }),
                    );

                    if active {
                        let label = format!("P{}: {}°C · {}%", i + 1, pt.temp_c, pt.fan_pct);
                        let label_y = (pos.y - 18.0).max(plot.top() + 10.0);
                        let label_x = pos.x.clamp(plot.left() + 54.0, plot.right() - 54.0);
                        let pill_rect = Rect::from_center_size(
                            Pos2::new(label_x, label_y),
                            Vec2::new(106.0, 19.0),
                        );
                        painter.rect(
                            pill_rect,
                            CornerRadius::same(5),
                            CARD,
                            Stroke::new(1.0_f32, node_col),
                            StrokeKind::Inside,
                        );
                        painter.text(
                            pill_rect.center(),
                            Align2::CENTER_CENTER,
                            label,
                            FontId::monospace(T_XS),
                            TEXT_PRIMARY,
                        );
                    }
                }

                ui.add_space(8.0);

                // Synced Numeric Inputs Row (4 points + Hysteresis + Apply & Save)
                let mut numeric_edited = false;
                // Boxes do not wrap by themselves, so narrow windows get a second row.
                let one_row = ui.available_width() >= 830.0;
                ui.scope(|ui| {
                    // Same height as the inputs, which keeps every box on one baseline.
                    ui.spacing_mut().interact_size.y = 26.0;
                    ui.horizontal(|ui| {
                        for (idx, pt) in self.config.curve.points.iter_mut().enumerate() {
                            numeric_edited |= curve_point_input(ui, idx, pt);
                        }
                        if one_row {
                            numeric_edited |= self.render_curve_actions(ui, preview_only);
                        }
                    });
                    if !one_row {
                        ui.horizontal(|ui| {
                            numeric_edited |= self.render_curve_actions(ui, preview_only);
                        });
                    }
                });

                if numeric_edited {
                    let _ = self.config.save();
                }
            });
    }

    /// Hysteresis input and save button. Returns true when the hysteresis was edited.
    fn render_curve_actions(&mut self, ui: &mut egui::Ui, preview_only: bool) -> bool {
        let edited = curve_input_box(ui, |ui| {
            ui.label(RichText::new("Hyst").size(T_XS).color(TEXT_MUTED));
            ui.add(
                egui::DragValue::new(&mut self.config.curve.hysteresis_c)
                    .range(1..=10)
                    .suffix("°C"),
            )
            .changed()
        });

        let save_label = if preview_only {
            "Save Curve"
        } else {
            "Apply & Save Curve"
        };
        let save_btn = egui::Button::new(
            RichText::new(save_label)
                .size(T_SM)
                .strong()
                .color(Color32::WHITE),
        )
        .fill(CYAN.gamma_multiply(0.24))
        .stroke(Stroke::new(1.0_f32, CYAN.gamma_multiply(0.8)));
        if ui.add(save_btn).clicked() {
            self.config.curve = self.config.curve.normalized();
            let _ = self.config.save();
            self.telemetry.update_curve(self.config.curve.clone());
        }
        edited
    }

    fn render_personal(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        snap: &TelemetrySnapshot,
    ) {
        // 1. Battery & Charge Card
        let limit_state = self
            .charge_limit
            .lock()
            .map(|g| g.clone())
            .unwrap_or(ChargeLimitState::Unknown);
        let busy = self.charge_busy.load(Ordering::Relaxed);

        let (mode_lbl, mode_col) = match &limit_state {
            ChargeLimitState::Optimized80 => ("Optimized 80%", OK),
            ChargeLimitState::Full100 => ("Full 100%", WARN),
            ChargeLimitState::NeedsAdmin => ("Admin Required", WARN),
            ChargeLimitState::Unknown => ("Checking...", TEXT_MUTED),
            ChargeLimitState::Unsupported(_) => ("Unavailable", WARN),
        };

        card_with_badge(
            ui,
            "BATTERY & CHARGE",
            "Charge limit and battery health",
            mode_lbl,
            mode_col,
            OK,
            |ui| {
                // Radial charge gauge + 2x2 structured battery stats
                let charge_pct = snap.battery.charge_pct().unwrap_or(0.0);
                let bar_col = if charge_pct < 20.0 {
                    ACCENT
                } else if charge_pct < 45.0 {
                    WARN
                } else {
                    OK
                };

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    let charge_val = snap
                        .battery
                        .charge_pct()
                        .map(|p| format!("{p:.0}%"))
                        .unwrap_or_else(|| "--".into());
                    let charge_sub = match (snap.battery.power_online, snap.battery.charging) {
                        (Some(true), Some(true)) => "CHARGING",
                        (Some(true), Some(false)) => "AC IDLE",
                        (Some(false), _) => "BATTERY",
                        _ => "CHARGE",
                    };
                    draw_radial_gauge(
                        ui,
                        &charge_val,
                        charge_sub,
                        (charge_pct / 100.0).clamp(0.0, 1.0),
                        bar_col,
                    );

                    ui.vertical(|ui| {
                        two_col_row(
                            ui,
                            10.0,
                            |ui| {
                                let cap_str = match (
                                    snap.battery.remaining_mwh,
                                    snap.battery.full_charged_mwh,
                                ) {
                                    (Some(rem), Some(full)) => format!("{rem} / {full} mWh"),
                                    _ => "—".into(),
                                };
                                inset_kpi_tile(ui, "CAPACITY", &cap_str, TEXT_PRIMARY);
                                ui.add_space(6.0);
                                let health_str =
                                    match (snap.battery.health_pct(), snap.battery.designed_mwh) {
                                        (Some(hp), Some(des)) => format!("{hp:.1}% ({des} mWh)"),
                                        _ => "Run as Admin".into(),
                                    };
                                inset_kpi_tile(ui, "BATTERY HEALTH", &health_str, OK);
                            },
                            |ui| {
                                let cycles = snap
                                    .battery
                                    .cycle_count
                                    .map(|c| format!("{c} cycles"))
                                    .unwrap_or_else(|| "—".into());
                                inset_kpi_tile(ui, "CYCLE COUNT", &cycles, CYAN);
                                ui.add_space(6.0);
                                let volt = snap
                                    .battery
                                    .voltage_mv
                                    .map(|mv| format!("{:.2} V", mv as f32 / 1000.0))
                                    .unwrap_or_else(|| "—".into());
                                let power_str =
                                    match (snap.battery.power_online, snap.battery.charging) {
                                        (Some(true), Some(true)) => format!("{volt} · AC Charging"),
                                        (Some(true), Some(false)) => format!("{volt} · AC Idle"),
                                        (Some(false), _) => format!("{volt} · On Battery"),
                                        _ => volt,
                                    };
                                inset_kpi_tile(ui, "POWER / VOLTAGE", &power_str, TEXT_PRIMARY);
                            },
                        );
                    });
                });

                ui.add_space(12.0);

                // Pill-Style Radio Cards: Optimized 80% vs Full 100%
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("CHARGE LIMIT PROFILE")
                            .size(T_XS)
                            .strong()
                            .color(TEXT_MUTED),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let ref_btn = subtle_btn(if busy { "Syncing..." } else { "Refresh" });
                        if ui.add_enabled(!busy, ref_btn).clicked() {
                            spawn_charge_refresh(
                                Arc::clone(&self.charge_limit),
                                Arc::clone(&self.charge_status),
                                Arc::clone(&self.charge_busy),
                                ctx.clone(),
                            );
                        }
                    });
                });
                ui.add_space(6.0);

                let can_write = !busy && limit_state != ChargeLimitState::NeedsAdmin;
                ui.add_enabled_ui(can_write, |ui| {
                    two_col_row(
                        ui,
                        COL_GAP,
                        |ui| {
                            if radio_option_card(
                                ui,
                                "Limit to 80%",
                                Some("RECOMMENDED"),
                                "Caps charge at 80% to preserve long-term lithium cell health while plugged in.",
                                limit_state == ChargeLimitState::Optimized80,
                                OK,
                            ) {
                                spawn_charge_set(
                                    true,
                                    Arc::clone(&self.charge_limit),
                                    Arc::clone(&self.charge_status),
                                    Arc::clone(&self.charge_busy),
                                    ctx.clone(),
                                );
                            }
                        },
                        |ui| {
                            if radio_option_card(
                                ui,
                                "Full charge (100%)",
                                None,
                                "Charges to 100% capacity for maximum unplugged runtime and travel.",
                                limit_state == ChargeLimitState::Full100,
                                WARN,
                            ) {
                                spawn_charge_set(
                                    false,
                                    Arc::clone(&self.charge_limit),
                                    Arc::clone(&self.charge_status),
                                    Arc::clone(&self.charge_busy),
                                    ctx.clone(),
                                );
                            }
                        },
                    );
                });

                if let Ok(guard) = self.charge_status.lock() {
                    if let Some(res) = guard.as_ref() {
                        ui.add_space(6.0);
                        status_line(ui, res);
                    }
                }
            },
        );

        ui.add_space(14.0);

        // 2. Balanced 2-Column Row: Bluelight Shield™ | Keyboard & Boot Safety
        two_col_row(
            ui,
            COL_GAP,
            |ui| {
                let current_lvl = self
                    .bluelight
                    .lock()
                    .map(|b| b.level)
                    .unwrap_or(BluelightLevel::Off);

                let (bl_badge, bl_col) = match current_lvl {
                    BluelightLevel::Off => ("Off", TEXT_MUTED),
                    BluelightLevel::Low => ("Low", WARN),
                    BluelightLevel::Medium => ("Medium", WARN),
                    BluelightLevel::High => ("High", EMBER),
                };

                card_with_badge(
                    ui,
                    "BLUELIGHT SHIELD",
                    "Warms screen colors to reduce blue light",
                    bl_badge,
                    bl_col,
                    WARN,
                    |ui| {
                        // 4 pill-style radio cards in a crisp 2x2 grid
                        let row1 = [
                            (
                                BluelightLevel::Off,
                                "Off",
                                "Native neutral gamut",
                                Color32::from_rgb(148, 163, 184),
                            ),
                            (
                                BluelightLevel::Low,
                                "Low",
                                "18% warm reduction",
                                Color32::from_rgb(253, 224, 71),
                            ),
                        ];
                        let row2 = [
                            (
                                BluelightLevel::Medium,
                                "Medium",
                                "36% comfortable warm",
                                Color32::from_rgb(251, 191, 36),
                            ),
                            (
                                BluelightLevel::High,
                                "High",
                                "54% deep night filter",
                                Color32::from_rgb(249, 115, 22),
                            ),
                        ];

                        let mut picked_lvl: Option<BluelightLevel> = None;
                        for (r_idx, row) in [row1, row2].iter().enumerate() {
                            let mut left_pick = None;
                            let mut right_pick = None;
                            two_col_row(
                                ui,
                                8.0,
                                |ui| {
                                    let (lvl, title, desc, swatch) = row[0];
                                    if bluelight_radio_card(
                                        ui,
                                        title,
                                        desc,
                                        current_lvl == lvl,
                                        swatch,
                                    ) {
                                        left_pick = Some(lvl);
                                    }
                                },
                                |ui| {
                                    let (lvl, title, desc, swatch) = row[1];
                                    if bluelight_radio_card(
                                        ui,
                                        title,
                                        desc,
                                        current_lvl == lvl,
                                        swatch,
                                    ) {
                                        right_pick = Some(lvl);
                                    }
                                },
                            );
                            if let Some(lvl) = left_pick.or(right_pick) {
                                picked_lvl = Some(lvl);
                            }
                            if r_idx == 0 {
                                ui.add_space(8.0);
                            }
                        }
                        if let Some(lvl) = picked_lvl {
                            if let Ok(mut bl) = self.bluelight.lock() {
                                self.bluelight_status = Some(bl.set_level(lvl));
                            }
                        }

                        ui.add_space(10.0);
                        ui.horizontal_wrapped(|ui| {
                            if ui.add(subtle_btn("Windows Night Light Settings")).clicked() {
                                if let Err(e) = open_windows_night_light() {
                                    self.bluelight_status = Some(Err(e));
                                }
                            }
                        });

                        if let Some(res) = &self.bluelight_status {
                            ui.add_space(6.0);
                            status_line(ui, res);
                        }

                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(
                                "Automatically restores original display colors on exit.",
                            )
                            .size(T_XS)
                            .color(TEXT_DIM),
                        );
                    },
                );
            },
            |ui| {
                card(ui, "KEYBOARD", CYAN, |ui| {
                    let mut enabled = self.sticky_keys.unwrap_or(false);
                    if toggle_switch(
                        ui,
                        &mut enabled,
                        "Sticky Keys (one key at a time)",
                        ACCENT,
                    ) {
                        match set_sticky_keys(enabled) {
                            Ok(actual) => {
                                self.sticky_keys = Some(actual);
                                self.sticky_status = Some(Ok(format!(
                                    "Sticky Keys {}",
                                    if actual { "enabled" } else { "disabled" }
                                )));
                            }
                            Err(e) => self.sticky_status = Some(Err(e)),
                        }
                    }

                    if let Some(res) = &self.sticky_status {
                        ui.add_space(6.0);
                        status_line(ui, res);
                    }
                });

                ui.add_space(14.0);

                card(ui, "SYSTEM BOOT EFFECT", WARN, |ui| {
                    ui.horizontal(|ui| {
                        draw_shield_icon(ui, WARN);
                        ui.label(
                            RichText::new("UEFI / BIOS NVRAM Protection")
                                .size(T_MD)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                    });
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "Boot Logo Customization writes UEFI/BIOS NVRAM storage and is intentionally omitted from nitro-rs to prevent boot corruption. Use official NitroSense if you ever change the boot logo.",
                            )
                            .size(T_SM)
                            .color(TEXT_MUTED),
                        )
                        .wrap(),
                    );
                });
            },
        );
    }

    fn render_checkup(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        snap: &TelemetrySnapshot,
    ) {
        let report = self.checkup.lock().map(|g| g.clone()).unwrap_or_default();
        let busy = self.checkup_busy.load(Ordering::Relaxed);

        let health_pct = snap.battery.health_pct();
        let (batt_lbl, batt_col) = battery_status(health_pct, snap.battery.cycle_count);
        let (ram_lbl, ram_status_col) =
            ram_status(snap.system.ram_used_gb, snap.system.ram_total_gb);
        let disks_ok = !report.disks.is_empty()
            && report
                .disks
                .iter()
                .all(|d| d.health_status.eq_ignore_ascii_case("Healthy"));
        let (ssd_lbl, ssd_col) = if report.disks.is_empty() {
            (if busy { "Scanning" } else { "Pending" }, TEXT_MUTED)
        } else if disks_ok {
            ("Healthy", OK)
        } else {
            ("Check SMART", WARN)
        };

        // Top Action & At-a-Glance Health Summary Bar
        egui::Frame::NONE
            .fill(CARD)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(CornerRadius::same(11))
            .inner_margin(Vec2::new(14.0, 10.0))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    let all_btn = egui::Button::new(
                        RichText::new(if busy {
                            "Running Diagnostics..."
                        } else {
                            "Checkup All"
                        })
                        .size(T_MD)
                        .strong()
                        .color(Color32::WHITE),
                    )
                    .fill(ACCENT.gamma_multiply(0.32))
                    .stroke(Stroke::new(1.0_f32, ACCENT))
                    .corner_radius(CornerRadius::same(7));

                    if ui.add_enabled(!busy, all_btn).clicked() {
                        self.checkup_action_err = None;
                        spawn_checkup(
                            Arc::clone(&self.checkup),
                            Arc::clone(&self.checkup_busy),
                            ctx.clone(),
                        );
                    }

                    let checked_text = match &report.last_checked {
                        Some(ts) => format!("Checked: {ts}"),
                        None => "Not scanned yet".into(),
                    };
                    mono_pill(ui, &checked_text, TEXT_MUTED);

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        mono_pill(ui, &format!("SSD {ssd_lbl}"), ssd_col);
                        mono_pill(ui, &format!("RAM {ram_lbl}"), ram_status_col);
                        mono_pill(ui, &format!("Batt {batt_lbl}"), batt_col);
                    });
                });

                if let Some(err) = &self.checkup_action_err {
                    ui.add_space(6.0);
                    ui.label(RichText::new(err).size(T_SM).color(ACCENT));
                }

                if let Some(err) = &report.error {
                    ui.add_space(6.0);
                    ui.label(RichText::new(err).size(T_SM).color(WARN));
                }
            });

        ui.add_space(14.0);

        // Balanced 2-Column Grid: Battery Checkup | RAM Checkup
        let mut left_action_err: Option<Option<String>> = None;
        let mut right_action_err: Option<Option<String>> = None;
        two_col_row(
            ui,
            COL_GAP,
            |ui| {
                card_with_badge(
                    ui,
                    "BATTERY CHECKUP",
                    "Wear, cycles & calibration status",
                    batt_lbl,
                    batt_col,
                    batt_col,
                    |ui| {
                        ui.set_min_height(186.0);
                        let pct = snap.battery.charge_pct().unwrap_or(0.0);
                        thin_metric_bar(
                            ui,
                            "Battery Power",
                            &format!("{pct:>3.0}%"),
                            (pct / 100.0).clamp(0.0, 1.0),
                            batt_col,
                        );

                        ui.add_space(10.0);

                        egui::Frame::NONE
                            .fill(CARD_ELEVATED)
                            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Vec2::new(10.0, 8.0))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                let btemp = report
                                    .battery_temp_c
                                    .map(|t| format!("{t:.0} °C"))
                                    .unwrap_or_else(|| "N/A".into());
                                mono_metric_row(ui, "Temperature", &btemp);
                                let cyc = snap
                                    .battery
                                    .cycle_count
                                    .map(|c| c.to_string())
                                    .unwrap_or_else(|| "—".into());
                                mono_metric_row(ui, "Cycle Count", &cyc);
                                let hp = health_pct
                                    .map(|h| format!("{h:.1}%"))
                                    .unwrap_or_else(|| "—".into());
                                mono_metric_row(ui, "Battery Health", &hp);
                            });

                        ui.add_space(10.0);

                        ui.horizontal_wrapped(|ui| {
                            if ui.add_enabled(!busy, subtle_btn("Check")).clicked() {
                                spawn_checkup(
                                    Arc::clone(&self.checkup),
                                    Arc::clone(&self.checkup_busy),
                                    ctx.clone(),
                                );
                            }
                            if ui.add(subtle_btn("Charge Mode >")).clicked() {
                                self.active_tab = ActiveTab::Personal;
                                ctx.request_repaint();
                            }
                            if ui.add(subtle_btn("Battery Usage >")).clicked() {
                                left_action_err = Some(open_battery_usage().err());
                            }
                        });

                        ui.add_space(6.0);
                        let cal_busy = self.cal_busy.load(Ordering::Relaxed);
                        ui.horizontal_wrapped(|ui| {
                            if !self.cal_confirm {
                                if ui
                                    .add_enabled(!cal_busy, subtle_btn("Battery Calibration"))
                                    .clicked()
                                {
                                    self.cal_confirm = true;
                                }
                            } else {
                                let start_btn = egui::Button::new(
                                    RichText::new("Start Calibration (drains & recharges to 100%)")
                                        .size(T_SM)
                                        .strong()
                                        .color(Color32::WHITE),
                                )
                                .fill(WARN.gamma_multiply(0.28))
                                .stroke(Stroke::new(1.0_f32, WARN));
                                if ui.add_enabled(!cal_busy, start_btn).clicked() {
                                    self.cal_confirm = false;
                                    spawn_calibration(
                                        true,
                                        Arc::clone(&self.cal_status),
                                        Arc::clone(&self.cal_busy),
                                        ctx.clone(),
                                    );
                                }
                                if ui
                                    .add_enabled(!cal_busy, subtle_btn("Stop Calibration"))
                                    .clicked()
                                {
                                    self.cal_confirm = false;
                                    spawn_calibration(
                                        false,
                                        Arc::clone(&self.cal_status),
                                        Arc::clone(&self.cal_busy),
                                        ctx.clone(),
                                    );
                                }
                                if ui.add(subtle_btn("Cancel")).clicked() {
                                    self.cal_confirm = false;
                                }
                            }
                        });

                        if let Ok(guard) = self.cal_status.lock() {
                            if let Some(res) = guard.as_ref() {
                                ui.add_space(6.0);
                                status_line(ui, res);
                            }
                        }
                    },
                );
            },
            |ui| {
                card_with_badge(
                    ui,
                    "RAM CHECKUP",
                    "Installed memory and current usage",
                    ram_lbl,
                    ram_status_col,
                    CYAN,
                    |ui| {
                        ui.set_min_height(186.0);
                        let frac = if snap.system.ram_total_gb > 0.0 {
                            (snap.system.ram_used_gb / snap.system.ram_total_gb).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let ram_col = if frac > 0.88 { WARN } else { CYAN };
                        thin_metric_bar(
                            ui,
                            "RAM Usage",
                            &format!(
                                "{:>4.1}% ({:.2} / {:.2} GB)",
                                frac * 100.0,
                                snap.system.ram_used_gb,
                                snap.system.ram_total_gb
                            ),
                            frac,
                            ram_col,
                        );

                        ui.add_space(10.0);

                        egui::Frame::NONE
                            .fill(CARD_ELEVATED)
                            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Vec2::new(10.0, 8.0))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                if report.ram_modules.is_empty() {
                                    ui.label(
                                        RichText::new(if busy {
                                            "Reading installed memory..."
                                        } else {
                                            "Click Check to list installed memory modules."
                                        })
                                        .size(T_SM)
                                        .color(TEXT_DIM),
                                    );
                                } else {
                                    for m in &report.ram_modules {
                                        mono_metric_row(
                                            ui,
                                            &m.bank,
                                            &format!(
                                                "{:.0} GB @ {} MHz",
                                                m.capacity_gb, m.speed_mhz
                                            ),
                                        );
                                        mono_metric_row(ui, "Manufacturer", &m.manufacturer);
                                    }
                                }
                            });

                        ui.add_space(10.0);

                        ui.horizontal_wrapped(|ui| {
                            if ui.add_enabled(!busy, subtle_btn("Check")).clicked() {
                                spawn_checkup(
                                    Arc::clone(&self.checkup),
                                    Arc::clone(&self.checkup_busy),
                                    ctx.clone(),
                                );
                            }
                            if ui.add(subtle_btn("Windows Memory Diagnostic")).clicked() {
                                right_action_err = Some(open_memory_diagnostic().err());
                            }
                        });
                    },
                );
            },
        );
        if let Some(err) = left_action_err.or(right_action_err) {
            self.checkup_action_err = err;
        }

        ui.add_space(14.0);

        // 3. Storage & SSD Checkup
        card_with_badge(
            ui,
            "STORAGE & SSD CHECKUP",
            "Drive health, free space and cleanup",
            ssd_lbl,
            ssd_col,
            ssd_col,
            |ui| {
                two_col_row(
                    ui,
                    COL_GAP,
                    |ui| {
                        if report.disks.is_empty() {
                            ui.label(
                                RichText::new(if busy {
                                    "Scanning physical disks..."
                                } else {
                                    "Click Checkup All to read SSD SMART health."
                                })
                                .size(T_MD)
                                .color(TEXT_MUTED),
                            );
                        } else {
                            for disk in &report.disks {
                                egui::Frame::NONE
                                    .fill(CARD_ELEVATED)
                                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(Vec2::new(10.0, 8.0))
                                    .show(ui, |ui| {
                                        ui.set_min_width(ui.available_width());
                                        ui.horizontal_wrapped(|ui| {
                                            let ok =
                                                disk.health_status.eq_ignore_ascii_case("Healthy");
                                            badge_micro(
                                                ui,
                                                if ok { "Healthy" } else { &disk.health_status },
                                                if ok { OK } else { WARN },
                                            );
                                            ui.label(
                                                RichText::new(&disk.model)
                                                    .size(T_MD)
                                                    .strong()
                                                    .color(TEXT_PRIMARY),
                                            );
                                            ui.label(
                                                RichText::new(format!(
                                                    "{} · {:.1} GB",
                                                    disk.media_type, disk.size_gb
                                                ))
                                                .size(T_XS)
                                                .monospace()
                                                .color(TEXT_DIM),
                                            );
                                        });
                                        if disk.temp_c.is_some()
                                            || disk.wear_pct.is_some()
                                            || disk.power_on_hours.is_some()
                                        {
                                            ui.add_space(5.0);
                                            ui.horizontal_wrapped(|ui| {
                                                if let Some(t) = disk.temp_c {
                                                    mono_pill(
                                                        ui,
                                                        &format!("Temp {t}°C"),
                                                        thermal_color(t),
                                                    );
                                                }
                                                if let Some(w) = disk.wear_pct {
                                                    mono_pill(
                                                        ui,
                                                        &format!("Wear {w}%"),
                                                        if w > 80 { WARN } else { CYAN },
                                                    );
                                                }
                                                if let Some(h) = disk.power_on_hours {
                                                    mono_pill(
                                                        ui,
                                                        &format!("POH {h}h"),
                                                        TEXT_MUTED,
                                                    );
                                                }
                                            });
                                        }
                                    });
                                ui.add_space(8.0);
                            }
                        }

                        for drv in &report.drives {
                            let frac = if drv.total_gb > 0.0 {
                                (drv.used_gb / drv.total_gb).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            let bar_color = if drv.free_gb < 15.0 {
                                ACCENT
                            } else if frac > 0.82 {
                                WARN
                            } else {
                                CYAN
                            };
                            thin_metric_bar(
                                ui,
                                &format!("Volume {}", drv.letter),
                                &format!(
                                    "{:.1} GB free / {:.1} GB",
                                    drv.free_gb, drv.total_gb
                                ),
                                frac,
                                bar_color,
                            );
                            ui.add_space(8.0);
                        }
                    },
                    |ui| {
                        egui::Frame::NONE
                            .fill(CARD_ELEVATED)
                            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .corner_radius(CornerRadius::same(9))
                            .inner_margin(Vec2::new(12.0, 10.0))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new("OPTIMIZE STORAGE SPACE")
                                            .size(T_XS)
                                            .strong()
                                            .color(TEXT_MUTED),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        mono_pill(
                                            ui,
                                            &format!("{:.1} MB releasable", report.cleanup.total_mb),
                                            if report.cleanup.total_mb > 250.0 {
                                                WARN
                                            } else {
                                                OK
                                            },
                                        );
                                    });
                                });
                                ui.add_space(8.0);
                                mono_metric_row(
                                    ui,
                                    "Windows Temp",
                                    &format!("{:.1} MB", report.cleanup.temp_mb),
                                );
                                mono_metric_row(
                                    ui,
                                    "Crash Dumps",
                                    &format!("{:.1} MB", report.cleanup.crash_dumps_mb),
                                );
                                mono_metric_row(
                                    ui,
                                    "npm Cache",
                                    &format!("{:.1} MB", report.cleanup.npm_mb),
                                );
                                mono_metric_row(
                                    ui,
                                    "pip Cache",
                                    &format!("{:.1} MB", report.cleanup.pip_mb),
                                );
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new(
                                        "Shader-safe: NVIDIA DXCache / GLCache are never touched.",
                                    )
                                    .size(T_XS)
                                    .color(OK),
                                );
                                ui.add_space(8.0);

                                let cleanup_busy = self.cleanup_busy.load(Ordering::Relaxed);
                                ui.horizontal_wrapped(|ui| {
                                    let qbtn = egui::Button::new(
                                        RichText::new(if cleanup_busy {
                                            "Cleaning..."
                                        } else {
                                            "Quick Cleanup"
                                        })
                                        .size(T_SM)
                                        .strong()
                                        .color(Color32::WHITE),
                                    )
                                    .fill(ACCENT.gamma_multiply(0.28))
                                    .stroke(Stroke::new(1.0_f32, ACCENT));
                                    if self.cleanup_confirm {
                                        ui.label(
                                            RichText::new(
                                                "Permanently delete these temp and cache files?",
                                            )
                                            .size(T_SM)
                                            .color(TEXT_PRIMARY),
                                        );
                                        let del_btn = egui::Button::new(
                                            RichText::new("Delete files")
                                                .size(T_SM)
                                                .strong()
                                                .color(Color32::WHITE),
                                        )
                                        .fill(ACCENT.gamma_multiply(0.28))
                                        .stroke(Stroke::new(1.0_f32, ACCENT));
                                        if ui.add(del_btn).clicked() {
                                            self.cleanup_confirm = false;
                                            spawn_quick_cleanup(
                                                Arc::clone(&self.checkup),
                                                Arc::clone(&self.cleanup_status),
                                                Arc::clone(&self.cleanup_busy),
                                                ctx.clone(),
                                            );
                                        }
                                        if ui.add(subtle_btn("Cancel")).clicked() {
                                            self.cleanup_confirm = false;
                                        }
                                        return;
                                    }
                                    if ui.add_enabled(!cleanup_busy, qbtn).clicked() {
                                        self.cleanup_confirm = true;
                                    }
                                    if ui.add(subtle_btn("Disk Cleanup")).clicked() {
                                        self.checkup_action_err = open_disk_cleanup().err();
                                    }
                                    if ui.add(subtle_btn("Storage Sense >")).clicked() {
                                        self.checkup_action_err = open_storage_sense().err();
                                    }
                                });

                                if let Ok(guard) = self.cleanup_status.lock() {
                                    if let Some(res) = guard.as_ref() {
                                        ui.add_space(6.0);
                                        status_line(ui, res);
                                    }
                                }
                            });
                    },
                );
            },
        );
    }
}

// ============================================================================
// Background Workers (unchanged safety & threading semantics)
// ============================================================================

fn spawn_checkup(report: Arc<Mutex<CheckupReport>>, busy: Arc<AtomicBool>, ctx: egui::Context) {
    if busy.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let res = run_full_checkup();
        if let Ok(mut g) = report.lock() {
            *g = res;
        }
        busy.store(false, Ordering::SeqCst);
        ctx.request_repaint();
    });
}

fn spawn_quick_cleanup(
    report: Arc<Mutex<CheckupReport>>,
    status: Arc<Mutex<Option<Result<String, String>>>>,
    busy: Arc<AtomicBool>,
    ctx: egui::Context,
) {
    if busy.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        match run_quick_cleanup() {
            Ok((freed_mb, after)) => {
                if let Ok(mut g) = report.lock() {
                    g.cleanup = after;
                }
                if let Ok(mut s) = status.lock() {
                    *s = Some(Ok(format!(
                        "Freed {freed_mb:.1} MB (locked/in-use files skipped)"
                    )));
                }
            }
            Err(err) => {
                if let Ok(mut s) = status.lock() {
                    *s = Some(Err(err));
                }
            }
        }
        busy.store(false, Ordering::SeqCst);
        ctx.request_repaint();
    });
}

fn spawn_calibration(
    enable: bool,
    status: Arc<Mutex<Option<Result<String, String>>>>,
    busy: Arc<AtomicBool>,
    ctx: egui::Context,
) {
    if busy.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let res = set_battery_calibration(enable);
        if let Ok(mut s) = status.lock() {
            *s = Some(res);
        }
        busy.store(false, Ordering::SeqCst);
        ctx.request_repaint();
    });
}

fn spawn_charge_refresh(
    limit: Arc<Mutex<ChargeLimitState>>,
    status: Arc<Mutex<Option<Result<String, String>>>>,
    busy: Arc<AtomicBool>,
    ctx: egui::Context,
) {
    if busy.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let state = get_battery_charge_limit();
        if let Ok(mut g) = limit.lock() {
            *g = state;
        }
        if let Ok(mut s) = status.lock() {
            *s = None;
        }
        busy.store(false, Ordering::SeqCst);
        ctx.request_repaint();
    });
}

fn spawn_charge_set(
    limit_80: bool,
    limit: Arc<Mutex<ChargeLimitState>>,
    status: Arc<Mutex<Option<Result<String, String>>>>,
    busy: Arc<AtomicBool>,
    ctx: egui::Context,
) {
    if busy.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        match set_battery_charge_limit(limit_80) {
            Ok(state) => {
                if let Ok(mut g) = limit.lock() {
                    *g = state.clone();
                }
                if let Ok(mut s) = status.lock() {
                    *s = Some(Ok(match state {
                        ChargeLimitState::Optimized80 => "Battery limit set to 80%".into(),
                        ChargeLimitState::Full100 => "Battery charging set to 100% Full".into(),
                        _ => "Battery charge setting updated".into(),
                    }));
                }
            }
            Err(err) => {
                if let Ok(mut s) = status.lock() {
                    *s = Some(Err(err));
                }
            }
        }
        busy.store(false, Ordering::SeqCst);
        ctx.request_repaint();
    });
}

// ============================================================================
// Precision Custom UI Components
// ============================================================================

fn centered_container(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    let avail = ui.available_width();
    let content_w = avail.min(MAX_CONTENT_WIDTH);
    let side_pad = ((avail - content_w) * 0.5).max(0.0);
    let prev_x = ui.spacing().item_spacing.x;

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        if side_pad > 0.0 {
            ui.add_space(side_pad);
        }
        ui.allocate_ui_with_layout(
            Vec2::new(content_w, 0.0),
            Layout::top_down(Align::Min),
            |ui| {
                ui.spacing_mut().item_spacing.x = prev_x;
                ui.set_width(content_w);
                add_contents(ui);
            },
        );
    });
}

fn two_col_row(
    ui: &mut egui::Ui,
    gap: f32,
    left: impl FnOnce(&mut egui::Ui),
    right: impl FnOnce(&mut egui::Ui),
) {
    let total_w = ui.available_width();
    let col_w = ((total_w - gap) * 0.5).max(120.0);
    let prev_x = ui.spacing().item_spacing.x;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.allocate_ui_with_layout(
            Vec2::new(col_w, 0.0),
            Layout::top_down(Align::Min),
            |ui| {
                ui.spacing_mut().item_spacing.x = prev_x;
                ui.set_width(col_w);
                left(ui);
            },
        );
        ui.add_space(gap);
        ui.allocate_ui_with_layout(
            Vec2::new(col_w, 0.0),
            Layout::top_down(Align::Min),
            |ui| {
                ui.spacing_mut().item_spacing.x = prev_x;
                ui.set_width(col_w);
                right(ui);
            },
        );
    });
}

fn thermal_color(temp_c: u32) -> Color32 {
    if temp_c < 65 {
        OK
    } else if temp_c <= 80 {
        WARN
    } else {
        ACCENT
    }
}

fn thermal_badge(temp_c: Option<u32>) -> (&'static str, Color32) {
    match temp_c {
        Some(t) if t < 65 => ("COOL", OK),
        Some(t) if t <= 80 => ("WARM", WARN),
        Some(_) => ("HOT", ACCENT),
        None => ("NO SENSOR", TEXT_MUTED),
    }
}

fn curve_spectrum_color(temp_c: f32) -> Color32 {
    if temp_c <= 52.0 {
        let t = ((temp_c - 30.0) / 22.0).clamp(0.0, 1.0);
        lerp_color32(CYAN, OK, t)
    } else if temp_c <= 72.0 {
        let t = ((temp_c - 52.0) / 20.0).clamp(0.0, 1.0);
        lerp_color32(OK, WARN, t)
    } else {
        let t = ((temp_c - 72.0) / 16.0).clamp(0.0, 1.0);
        lerp_color32(WARN, ACCENT, t)
    }
}

fn battery_status(health_pct: Option<f32>, cycles: Option<u32>) -> (&'static str, Color32) {
    match (health_pct, cycles) {
        (None, None) => ("Unknown", TEXT_MUTED),
        (Some(h), _) if h < 60.0 => ("Replace", ACCENT),
        (Some(h), _) if h < 80.0 => ("Fair", WARN),
        (_, Some(c)) if c >= 500 => ("Fair", WARN),
        _ => ("Good", OK),
    }
}

/// Describes current usage only: nitro-rs does not test memory for faults.
fn ram_status(used_gb: f32, total_gb: f32) -> (&'static str, Color32) {
    if total_gb <= 0.0 {
        ("Unknown", TEXT_MUTED)
    } else if used_gb / total_gb > 0.88 {
        ("High usage", WARN)
    } else {
        ("Normal usage", OK)
    }
}

fn detect_fan_ui_mode(snap: &TelemetrySnapshot) -> FanUiMode {
    if snap.curve_active {
        return FanUiMode::Curve;
    }
    match (snap.acer.cpu_fan_mode, snap.acer.gpu_fan_mode) {
        (Some("Turbo / Max"), _) | (_, Some("Turbo / Max")) => FanUiMode::Max,
        (Some("Custom"), _) | (_, Some("Custom")) => FanUiMode::Custom,
        _ => FanUiMode::Auto,
    }
}

fn render_live_status_strip(ui: &mut egui::Ui, snap: &TelemetrySnapshot) {
    let cpu_t = snap.acer.cpu_temp_c;
    let gpu_t = snap.gpu.temp_c.or(snap.acer.gpu_temp_c);
    let rpm = snap.acer.cpu_fan_rpm.or(snap.acer.gpu_fan_rpm);

    let mut job = LayoutJob::default();
    let mono = |color: Color32| TextFormat {
        font_id: FontId::monospace(T_XS),
        color,
        ..Default::default()
    };

    if let Some(mode) = snap.operating_mode.current {
        let m_col = operating_mode_color(mode);
        job.append(mode.short_badge(), 0.0, mono(m_col));
        job.append(" · ", 0.0, mono(TEXT_DIM));
    }

    let c_col = cpu_t.map(thermal_color).unwrap_or(TEXT_DIM);
    job.append("● ", 0.0, mono(c_col));
    job.append(
        &cpu_t
            .map(|t| format!("CPU {t:>2}°C"))
            .unwrap_or_else(|| "CPU --°C".into()),
        0.0,
        mono(TEXT_PRIMARY),
    );
    job.append(" · ", 0.0, mono(TEXT_DIM));

    let g_col = gpu_t.map(thermal_color).unwrap_or(TEXT_DIM);
    job.append("● ", 0.0, mono(g_col));
    job.append(
        &gpu_t
            .map(|t| format!("GPU {t:>2}°C"))
            .unwrap_or_else(|| "GPU --°C".into()),
        0.0,
        mono(TEXT_PRIMARY),
    );
    job.append(" · ", 0.0, mono(TEXT_DIM));
    job.append(
        &rpm.map(|r| format!("{r:>4} RPM"))
            .unwrap_or_else(|| "---- RPM".into()),
        0.0,
        mono(CYAN),
    );

    let galley = ui.painter().layout_job(job);
    paint_pill(ui, galley, CARD, BORDER, 7, Vec2::new(9.0, 6.0));
}

fn draw_radial_gauge(ui: &mut egui::Ui, value: &str, caption: &str, fraction: f32, color: Color32) {
    let size = Vec2::new(78.0, 74.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);

    let center = Pos2::new(rect.center().x, rect.center().y - 1.0);
    let radius = 31.0;
    let start_angle = 140.0_f32.to_radians();
    let sweep_total = 260.0_f32.to_radians();

    // Dark recessed dial background
    painter.circle_filled(center, radius + 3.0, PLOT_BG);

    // Track arc (260 degrees)
    let segments = 32;
    let arc_pts = |end_frac: f32| -> Vec<Pos2> {
        let count = ((segments as f32) * end_frac).ceil().max(2.0) as usize;
        (0..=count)
            .map(|i| {
                let t = (i as f32 / count as f32) * end_frac;
                let a = start_angle + t * sweep_total;
                Pos2::new(center.x + radius * a.cos(), center.y + radius * a.sin())
            })
            .collect()
    };

    painter.add(Shape::line(
        arc_pts(1.0),
        Stroke::new(4.6_f32, Color32::from_rgb(28, 34, 48)),
    ));

    let frac = fraction.clamp(0.0, 1.0);
    if frac > 0.01 {
        let active_pts = arc_pts(frac);
        painter.add(Shape::line(
            active_pts.clone(),
            Stroke::new(8.2_f32, color.gamma_multiply(0.18)),
        ));
        painter.add(Shape::line(active_pts.clone(), Stroke::new(4.6_f32, color)));
        if let Some(&tip) = active_pts.last() {
            painter.circle_filled(tip, 2.6, Color32::WHITE);
        }
    }

    // Center hero monospace figure (auto-fit 4-char strings like "100%") + caption cleanly in mouth
    let val_size = if value.len() >= 4 { T_LG } else { T_HERO };
    painter.text(
        Pos2::new(center.x, center.y - 2.0),
        Align2::CENTER_CENTER,
        value,
        FontId::monospace(val_size),
        color,
    );
    painter.text(
        Pos2::new(center.x, rect.bottom() - 6.0),
        Align2::CENTER_CENTER,
        caption,
        FontId::monospace(T_XS),
        TEXT_DIM,
    );
}

fn inset_kpi_tile(ui: &mut egui::Ui, label: &str, value: &str, value_color: Color32) {
    egui::Frame::NONE
        .fill(CARD_ELEVATED)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Vec2::new(10.0, 5.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(label).size(T_XS).color(TEXT_DIM));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(value)
                            .size(T_SM)
                            .strong()
                            .monospace()
                            .color(value_color),
                    );
                });
            });
        });
}

fn draw_shield_icon(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(18.0, 20.0), Sense::hover());
    let p = ui.painter_at(rect);
    let pts = vec![
        Pos2::new(rect.center().x, rect.top() + 1.5),
        Pos2::new(rect.right() - 2.0, rect.top() + 5.0),
        Pos2::new(rect.right() - 3.0, rect.center().y + 2.5),
        Pos2::new(rect.center().x, rect.bottom() - 1.5),
        Pos2::new(rect.left() + 3.0, rect.center().y + 2.5),
        Pos2::new(rect.left() + 2.0, rect.top() + 5.0),
    ];
    p.add(Shape::convex_polygon(
        pts,
        color.gamma_multiply(0.16),
        Stroke::new(1.4_f32, color),
    ));
}

fn segmented_tab_item(ui: &mut egui::Ui, label: &str, active: bool) -> bool {
    let text = if active {
        RichText::new(label)
            .size(T_MD)
            .strong()
            .color(Color32::WHITE)
    } else {
        RichText::new(label).size(T_MD).color(TEXT_MUTED)
    };
    let mut btn = egui::Button::new(text).corner_radius(CornerRadius::same(7));
    if active {
        btn = btn
            .fill(ACCENT.gamma_multiply(0.24))
            .stroke(Stroke::new(1.0_f32, ACCENT));
    } else {
        btn = btn.fill(Color32::TRANSPARENT).stroke(Stroke::NONE);
    }
    let resp = ui.add(btn);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp.clicked()
}

fn mode_segment_btn(ui: &mut egui::Ui, label: &str, active: bool, color: Color32) -> bool {
    let text = if active {
        RichText::new(label)
            .size(T_MD)
            .strong()
            .color(Color32::WHITE)
    } else {
        RichText::new(label).size(T_MD).color(TEXT_MUTED)
    };
    let mut btn = egui::Button::new(text).corner_radius(CornerRadius::same(6));
    if active {
        btn = btn
            .fill(color.gamma_multiply(0.24))
            .stroke(Stroke::new(1.0_f32, color));
    } else {
        btn = btn.fill(Color32::TRANSPARENT).stroke(Stroke::NONE);
    }
    let resp = ui.add(btn);
    if resp.hovered() && ui.is_enabled() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp.clicked()
}

fn subtle_btn(label: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).size(T_SM).color(TEXT_PRIMARY))
        .fill(CARD_ELEVATED)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(7))
}

fn status_dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.2, color);
}

fn paint_card_top_sheen(ui: &egui::Ui, rect: Rect) {
    let inset = 10.0;
    if rect.width() > inset * 2.0 {
        ui.painter().line_segment(
            [
                Pos2::new(rect.left() + inset, rect.top() + 1.0),
                Pos2::new(rect.right() - inset, rect.top() + 1.0),
            ],
            Stroke::new(1.0_f32, SPECULAR_TOP),
        );
    }
}

fn section_title_bar(ui: &mut egui::Ui, title: &str, accent: Color32) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 7.0;
        let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(3.0, 12.0), Sense::hover());
        ui.painter()
            .rect_filled(bar_rect, CornerRadius::same(2), accent);
        ui.label(
            RichText::new(title)
                .size(T_XS)
                .strong()
                .color(TEXT_MUTED),
        );
    });
}

fn card(
    ui: &mut egui::Ui,
    title: &str,
    accent: Color32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let resp = egui::Frame::NONE
        .fill(CARD)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(11))
        .inner_margin(Vec2::new(14.0, 12.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            section_title_bar(ui, title, accent);
            ui.add_space(8.0);
            add_contents(ui);
        });
    paint_card_top_sheen(ui, resp.response.rect);
}

#[allow(clippy::too_many_arguments)]
fn card_with_badge(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: &str,
    badge: &str,
    badge_color: Color32,
    accent: Color32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let resp = egui::Frame::NONE
        .fill(CARD)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(11))
        .inner_margin(Vec2::new(14.0, 12.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    section_title_bar(ui, title, accent);
                    ui.label(RichText::new(subtitle).size(T_SM).color(TEXT_DIM));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    badge_micro(ui, badge, badge_color);
                });
            });
            ui.add_space(9.0);
            add_contents(ui);
        });
    paint_card_top_sheen(ui, resp.response.rect);
}

/// Paints a pill sized to its text. (An `egui::Frame` stretches to the full row height when it
/// sits in a right-to-left layout, which made badges look like buttons.)
fn paint_pill(
    ui: &mut egui::Ui,
    galley: std::sync::Arc<egui::Galley>,
    fill: Color32,
    border: Color32,
    radius: u8,
    pad: Vec2,
) {
    let (rect, _) = ui.allocate_exact_size(galley.size() + pad * 2.0, Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(radius),
        fill,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    ui.painter().galley(rect.min + pad, galley, TEXT_PRIMARY);
}

fn badge_micro(ui: &mut egui::Ui, text: &str, color: Color32) {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), FontId::proportional(T_XS), color);
    paint_pill(
        ui,
        galley,
        color.gamma_multiply(0.16),
        color.gamma_multiply(0.55),
        5,
        Vec2::new(7.0, 3.0),
    );
}

fn mono_pill(ui: &mut egui::Ui, text: &str, color: Color32) {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), FontId::monospace(T_XS), color);
    paint_pill(
        ui,
        galley,
        color.gamma_multiply(0.14),
        color.gamma_multiply(0.48),
        6,
        Vec2::new(8.0, 4.0),
    );
}

/// Full-width notice whose text wraps beside its button. Returns true when the button is clicked.
fn notice_banner(
    ui: &mut egui::Ui,
    color: Color32,
    title: &str,
    detail: Option<&str>,
    button: &str,
) -> bool {
    let mut clicked = false;
    egui::Frame::NONE
        .fill(color.gamma_multiply(0.12))
        .stroke(Stroke::new(1.0_f32, color.gamma_multiply(0.7)))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Vec2::new(14.0, 10.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let btn_text = ui.painter().layout_no_wrap(
                    button.to_owned(),
                    FontId::proportional(T_SM),
                    Color32::WHITE,
                );
                let btn_w = btn_text.size().x + ui.spacing().button_padding.x * 2.0;
                let text_w =
                    (ui.available_width() - btn_w - ui.spacing().item_spacing.x * 2.0 - 9.0)
                        .max(80.0);
                // Measured up front so the dot, text and button share one vertical centre.
                let title = ui.painter().layout(
                    title.to_owned(),
                    FontId::proportional(T_MD),
                    color,
                    text_w,
                );
                let detail = detail.map(|d| {
                    ui.painter()
                        .layout(d.to_owned(), FontId::proportional(T_SM), TEXT_MUTED, text_w)
                });
                let detail_h = detail.as_ref().map_or(0.0, |d| d.size().y + 2.0);
                let title_h = title.size().y;
                let text_h = title_h + detail_h;
                ui.set_min_height(text_h.max(ui.spacing().interact_size.y));
                status_dot(ui, color);
                let (rect, _) =
                    ui.allocate_exact_size(Vec2::new(text_w, text_h), Sense::hover());
                ui.painter().galley(rect.min, title, color);
                if let Some(detail) = detail {
                    let pos = rect.min + Vec2::new(0.0, title_h + 2.0);
                    ui.painter().galley(pos, detail, TEXT_MUTED);
                }

                let btn = egui::Button::new(
                    RichText::new(button)
                        .size(T_SM)
                        .strong()
                        .color(Color32::WHITE),
                )
                .fill(color.gamma_multiply(0.32))
                .stroke(Stroke::new(1.0_f32, color));
                clicked = ui.add(btn).clicked();
            });
        });
    clicked
}

fn mono_metric_row(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(T_SM).color(TEXT_MUTED));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new(value)
                    .size(T_SM)
                    .strong()
                    .monospace()
                    .color(TEXT_PRIMARY),
            );
        });
    });
}

fn thin_metric_bar(ui: &mut egui::Ui, label: &str, readout: &str, fraction: f32, color: Color32) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(T_SM).color(TEXT_MUTED));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new(readout)
                    .size(T_SM)
                    .strong()
                    .monospace()
                    .color(TEXT_PRIMARY),
            );
        });
    });
    ui.add_space(4.0);

    let desired = Vec2::new(ui.available_width(), 8.0);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    let painter = ui.painter_at(rect);

    painter.rect(
        rect,
        CornerRadius::same(4),
        Color32::from_rgb(23, 28, 40),
        Stroke::new(1.0_f32, BORDER_SUBTLE),
        StrokeKind::Inside,
    );

    let frac = fraction.clamp(0.0, 1.0);
    let fill_w = (rect.width() * frac).max(if frac > 0.0 { 5.0 } else { 0.0 });
    if fill_w > 0.5 {
        let fill_rect = Rect::from_min_size(rect.min, Vec2::new(fill_w, rect.height()));
        let base = color.gamma_multiply(0.75);
        let tip = lerp_color32(color, Color32::WHITE, 0.22);

        let mut mesh = Mesh::default();
        mesh.colored_vertex(fill_rect.left_top(), base);
        mesh.colored_vertex(fill_rect.right_top(), tip);
        mesh.colored_vertex(fill_rect.right_bottom(), tip);
        mesh.colored_vertex(fill_rect.left_bottom(), base);
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        painter.add(Shape::mesh(mesh));
    }

    // Subtle quarter-notch tick marks for instrument feel
    for q in [0.25_f32, 0.50, 0.75] {
        let tx = rect.left() + rect.width() * q;
        painter.line_segment(
            [Pos2::new(tx, rect.top() + 1.5), Pos2::new(tx, rect.bottom() - 1.5)],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(10, 12, 16, 110)),
        );
    }
}

fn curve_input_box(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui) -> bool) -> bool {
    egui::Frame::NONE
        .fill(CARD)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Vec2::new(7.0, 4.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                add_contents(ui)
            })
            .inner
        })
        .inner
}

/// Temperature and fan speed inputs for one curve point. Returns true when either was edited.
fn curve_point_input(ui: &mut egui::Ui, idx: usize, pt: &mut CurvePoint) -> bool {
    let col = curve_spectrum_color(pt.temp_c as f32);
    curve_input_box(ui, |ui| {
        ui.label(
            RichText::new(format!("P{}", idx + 1))
                .size(T_XS)
                .strong()
                .monospace()
                .color(col),
        );
        let temp = ui.add(
            egui::DragValue::new(&mut pt.temp_c)
                .range(MIN_CURVE_TEMP_C..=MAX_CURVE_TEMP_C)
                .suffix("°C"),
        );
        ui.label(RichText::new("->").size(T_XS).monospace().color(TEXT_DIM));
        let fan = ui.add(
            egui::DragValue::new(&mut pt.fan_pct)
                .range(MIN_CURVE_FAN_PCT..=MAX_CURVE_FAN_PCT)
                .suffix("%"),
        );
        temp.changed() || fan.changed()
    })
}

fn custom_fan_slider(
    ui: &mut egui::Ui,
    id_salt: &str,
    label: &str,
    value: &mut u8,
    accent: Color32,
) {
    let enabled = ui.is_enabled();
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(T_SM).color(TEXT_MUTED));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new(format!("{:>3}%", *value))
                    .size(T_MD)
                    .strong()
                    .monospace()
                    .color(accent),
            );
        });
    });
    ui.add_space(4.0);

    let desired = Vec2::new(ui.available_width(), 22.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click_and_drag());
    let track_pad = 9.0;
    let track_left = rect.left() + track_pad;
    let track_right = rect.right() - track_pad;
    let track_w = (track_right - track_left).max(1.0);

    if enabled && (response.clicked() || response.dragged()) {
        if let Some(ppos) = response.interact_pointer_pos() {
            let frac = ((ppos.x - track_left) / track_w).clamp(0.0, 1.0);
            let min_v = MIN_SAFE_FAN_PCT as f32;
            let max_v = MAX_SAFE_FAN_PCT as f32;
            *value = (min_v + frac * (max_v - min_v))
                .round()
                .clamp(min_v, max_v) as u8;
        }
    }

    if enabled && response.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    } else if enabled && response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
    }

    let frac = ((*value as f32 - MIN_SAFE_FAN_PCT as f32)
        / (MAX_SAFE_FAN_PCT as f32 - MIN_SAFE_FAN_PCT as f32))
        .clamp(0.0, 1.0);
    let anim_frac = ui
        .ctx()
        .animate_value_with_time(Id::new(id_salt), frac, 0.08);

    let painter = ui.painter_at(rect);
    let cy = rect.center().y;
    let track_rect = Rect::from_min_max(
        Pos2::new(track_left, cy - 3.5),
        Pos2::new(track_right, cy + 3.5),
    );
    painter.rect(
        track_rect,
        CornerRadius::same(4),
        PLOT_BG,
        Stroke::new(1.0_f32, BORDER),
        StrokeKind::Inside,
    );

    let thumb_x = track_left + anim_frac * track_w;
    let fill_rect = Rect::from_min_max(
        Pos2::new(track_left, cy - 3.5),
        Pos2::new(thumb_x.max(track_left + 4.0), cy + 3.5),
    );
    painter.rect_filled(fill_rect, CornerRadius::same(4), accent.gamma_multiply(0.85));

    let thumb_pos = Pos2::new(thumb_x, cy);
    if enabled && (response.hovered() || response.dragged()) {
        painter.circle_filled(thumb_pos, 10.0, accent.gamma_multiply(0.24));
    }
    painter.circle(
        thumb_pos,
        6.8,
        PLOT_BG,
        Stroke::new(2.2_f32, if enabled { Color32::WHITE } else { TEXT_DIM }),
    );
    painter.circle_filled(thumb_pos, 2.6, accent);
}

fn fan_stat_tile(
    ui: &mut egui::Ui,
    label: &str,
    rpm: Option<u32>,
    pct: Option<u8>,
    mode: Option<&str>,
    color: Color32,
) {
    egui::Frame::NONE
        .fill(CARD_ELEVATED)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Vec2::new(12.0, 9.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(RichText::new(label).size(T_XS).strong().color(TEXT_DIM));
                    let rpm_str = rpm
                        .map(|r| format!("{r:>4} RPM"))
                        .unwrap_or_else(|| "---- RPM".into());
                    ui.label(
                        RichText::new(rpm_str)
                            .size(T_LG)
                            .strong()
                            .monospace()
                            .color(color),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.vertical(|ui| {
                        ui.with_layout(Layout::top_down(Align::Max), |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            if let Some(p) = pct {
                                ui.label(
                                    RichText::new(format!("{p:>3}%"))
                                        .size(T_MD)
                                        .strong()
                                        .monospace()
                                        .color(TEXT_PRIMARY),
                                );
                            }
                            ui.label(
                                RichText::new(mode.unwrap_or("—"))
                                    .size(T_XS)
                                    .color(TEXT_MUTED),
                            );
                        });
                    });
                });
            });
        });
}

fn toggle_switch(ui: &mut egui::Ui, on: &mut bool, label: &str, active_color: Color32) -> bool {
    let enabled = ui.is_enabled();
    let mut changed = false;

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let size = Vec2::new(36.0, 20.0);
        let (rect, mut response) = ui.allocate_exact_size(size, Sense::click());
        if response.clicked() && enabled {
            *on = !*on;
            changed = true;
            response.mark_changed();
        }
        if response.hovered() && enabled {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }

        let how_on = ui.ctx().animate_bool_responsive(response.id, *on);
        let painter = ui.painter_at(rect);

        let track_off = Color32::from_rgb(30, 37, 52);
        let track_on = active_color.gamma_multiply(0.85);
        let track_col = lerp_color32(track_off, track_on, how_on);
        let border_col = if *on {
            active_color
        } else if response.hovered() {
            BORDER_BRIGHT
        } else {
            BORDER
        };

        painter.rect(
            rect,
            CornerRadius::same(10),
            track_col,
            Stroke::new(1.0_f32, border_col),
            StrokeKind::Inside,
        );

        let r = 7.0;
        let cx = egui::lerp((rect.left() + 10.0)..=(rect.right() - 10.0), how_on);
        let thumb_col = if *on {
            Color32::from_rgb(248, 250, 252)
        } else {
            TEXT_MUTED
        };
        painter.circle_filled(Pos2::new(cx, rect.center().y), r, thumb_col);

        let lbl_resp = ui.add(
            egui::Label::new(RichText::new(label).size(T_MD).color(TEXT_PRIMARY))
                .sense(Sense::click()),
        );
        if lbl_resp.hovered() && enabled {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if lbl_resp.clicked() && enabled {
            *on = !*on;
            changed = true;
        }
    });

    changed
}

fn pill_radio_chip(ui: &mut egui::Ui, label: &str, active: bool, accent: Color32) -> bool {
    let mut job = LayoutJob::default();
    if active {
        job.append(
            "● ",
            0.0,
            TextFormat {
                font_id: FontId::monospace(T_XS),
                color: accent,
                ..Default::default()
            },
        );
        job.append(
            label,
            0.0,
            TextFormat {
                font_id: FontId::proportional(T_SM),
                color: Color32::WHITE,
                ..Default::default()
            },
        );
    } else {
        job.append(
            label,
            0.0,
            TextFormat {
                font_id: FontId::proportional(T_SM),
                color: TEXT_MUTED,
                ..Default::default()
            },
        );
    }
    let mut btn = egui::Button::new(job).corner_radius(CornerRadius::same(8));
    if active {
        btn = btn
            .fill(accent.gamma_multiply(0.22))
            .stroke(Stroke::new(1.0_f32, accent));
    } else {
        btn = btn
            .fill(CARD_ELEVATED)
            .stroke(Stroke::new(1.0_f32, BORDER));
    }
    let resp = ui.add(btn);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp.clicked()
}

fn radio_option_card(
    ui: &mut egui::Ui,
    title: &str,
    tag: Option<&str>,
    description: &str,
    selected: bool,
    accent: Color32,
) -> bool {
    let id = Id::new(("radio_opt", title));

    let fill = if selected {
        accent.gamma_multiply(0.14)
    } else {
        CARD_ELEVATED
    };
    let stroke = if selected {
        Stroke::new(1.2_f32, accent)
    } else {
        Stroke::new(1.0_f32, BORDER)
    };

    let resp = egui::Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Vec2::new(12.0, 10.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                let (rrect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                let p = ui.painter();
                p.circle_stroke(
                    rrect.center(),
                    6.0,
                    Stroke::new(1.5_f32, if selected { accent } else { TEXT_DIM }),
                );
                if selected {
                    p.circle_filled(rrect.center(), 3.2, accent);
                }
                ui.label(
                    RichText::new(title)
                        .size(T_MD)
                        .strong()
                        .color(if selected { Color32::WHITE } else { TEXT_PRIMARY }),
                );
                if let Some(t) = tag {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        badge_micro(ui, t, accent);
                    });
                }
            });
            ui.add_space(4.0);
            ui.label(RichText::new(description).size(T_SM).color(TEXT_MUTED));
        })
        .response;

    let interact = ui.interact(resp.rect, id, Sense::click());
    if interact.hovered() && ui.is_enabled() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        if !selected {
            ui.painter().rect_stroke(
                resp.rect,
                CornerRadius::same(9),
                Stroke::new(1.0_f32, BORDER_BRIGHT),
                StrokeKind::Inside,
            );
        }
    }
    interact.clicked() && ui.is_enabled()
}

fn bluelight_radio_card(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: &str,
    selected: bool,
    swatch: Color32,
) -> bool {
    let fill = if selected {
        swatch.gamma_multiply(0.15)
    } else {
        CARD_ELEVATED
    };
    let stroke = if selected {
        Stroke::new(1.2_f32, swatch)
    } else {
        Stroke::new(1.0_f32, BORDER)
    };

    let resp = egui::Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Vec2::new(10.0, 8.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                let (srect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                ui.painter().circle_filled(srect.center(), 4.5, swatch);
                ui.label(
                    RichText::new(title)
                        .size(T_MD)
                        .strong()
                        .color(if selected { Color32::WHITE } else { TEXT_PRIMARY }),
                );
            });
            ui.add_space(2.0);
            ui.label(RichText::new(subtitle).size(T_XS).color(TEXT_DIM));
        })
        .response;

    // Subtle warm preview strip along the bottom edge of each pill card
    let strip = Rect::from_min_max(
        Pos2::new(resp.rect.left() + 8.0, resp.rect.bottom() - 2.5),
        Pos2::new(resp.rect.right() - 8.0, resp.rect.bottom() - 0.5),
    );
    ui.painter().rect_filled(
        strip,
        CornerRadius::same(1),
        swatch.gamma_multiply(if selected { 0.9 } else { 0.32 }),
    );

    let interact = ui.interact(resp.rect, Id::new(("bluelight_card", title)), Sense::click());
    if interact.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        if !selected {
            ui.painter().rect_stroke(
                resp.rect,
                CornerRadius::same(8),
                Stroke::new(1.0_f32, BORDER_BRIGHT),
                StrokeKind::Inside,
            );
        }
    }
    interact.clicked()
}

fn status_line(ui: &mut egui::Ui, res: &Result<String, String>) {
    match res {
        Ok(msg) => {
            ui.label(RichText::new(msg).size(T_SM).color(OK));
        }
        Err(err) => {
            ui.label(RichText::new(err).size(T_SM).color(ACCENT));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_telemetry_graph(
    ui: &mut egui::Ui,
    title: &str,
    s1: (&str, &[Option<f32>], Color32),
    s2: (&str, &[Option<f32>], Color32),
    min_y: f32,
    max_y: f32,
    grid_ticks: &[f32],
    warn_line: Option<f32>,
    unit: &str,
    empty_hint: &str,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(title).size(T_MD).strong().color(TEXT_PRIMARY));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            legend_stat_pill(ui, s2.0, s2.1, s2.2, unit);
            legend_stat_pill(ui, s1.0, s1.1, s1.2, unit);
        });
    });

    ui.add_space(5.0);

    let desired = Vec2::new(ui.available_width(), 118.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::hover());
    let painter = ui.painter_at(rect);

    painter.rect(
        rect,
        CornerRadius::same(8),
        PLOT_BG,
        Stroke::new(1.0_f32, BORDER),
        StrokeKind::Inside,
    );

    let pad_left = 36.0;
    let pad_right = 10.0;
    let pad_top = 10.0;
    let pad_bottom = 18.0;
    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + pad_left, rect.top() + pad_top),
        Pos2::new(rect.right() - pad_right, rect.bottom() - pad_bottom),
    );

    let span = (max_y - min_y).max(f32::EPSILON);

    // Subtle dashed horizontal gridlines + Y-axis labels
    for &tick in grid_ticks {
        let norm = ((tick - min_y) / span).clamp(0.0, 1.0);
        let y = plot.bottom() - norm * plot.height();
        paint_dashed_line_h(
            &painter,
            plot.left(),
            plot.right(),
            y,
            Stroke::new(1.0_f32, BORDER_SUBTLE),
        );
        let lbl = if tick >= 1000.0 {
            format!("{:.0}k", tick / 1000.0)
        } else {
            format!("{tick:.0}")
        };
        painter.text(
            Pos2::new(plot.left() - 6.0, y),
            Align2::RIGHT_CENTER,
            lbl,
            FontId::monospace(T_XS),
            TEXT_DIM,
        );
    }

    // Optional thermal caution threshold line (e.g. 85°C)
    if let Some(wy_val) = warn_line {
        let norm = ((wy_val - min_y) / span).clamp(0.0, 1.0);
        let wy = plot.bottom() - norm * plot.height();
        paint_dashed_line_h(
            &painter,
            plot.left(),
            plot.right(),
            wy,
            Stroke::new(1.0_f32, ACCENT.gamma_multiply(0.32)),
        );
    }

    // X-axis time markers
    painter.text(
        Pos2::new(plot.left(), plot.bottom() + 4.0),
        Align2::LEFT_TOP,
        "-60s",
        FontId::monospace(T_XS),
        TEXT_DIM,
    );
    painter.text(
        Pos2::new(plot.center().x, plot.bottom() + 4.0),
        Align2::CENTER_TOP,
        "-30s",
        FontId::monospace(T_XS),
        TEXT_DIM,
    );
    painter.text(
        Pos2::new(plot.right(), plot.bottom() + 4.0),
        Align2::RIGHT_TOP,
        "Now",
        FontId::monospace(T_XS),
        TEXT_DIM,
    );

    let has_any = s1.1.iter().chain(s2.1).any(Option::is_some);
    if !has_any {
        painter.text(
            plot.center(),
            Align2::CENTER_CENTER,
            empty_hint,
            FontId::proportional(T_SM),
            TEXT_DIM,
        );
        return;
    }

    let slot_to_pos = |slot: usize, val: f32| -> Pos2 {
        let x = plot.left() + slot as f32 / (MAX_HISTORY_SAMPLES - 1) as f32 * plot.width();
        let norm = ((val - min_y) / span).clamp(0.0, 1.0);
        Pos2::new(x, plot.bottom() - norm * plot.height())
    };

    // Plot both series with translucent area fill + crisp sparkline, broken at missing readings
    for (samples, color) in [(s2.1, s2.2), (s1.1, s1.2)] {
        for segment in chart_segments(samples) {
            let pts: Vec<Pos2> = segment
                .iter()
                .map(|&(slot, val)| slot_to_pos(slot, val))
                .collect();
            if pts.len() >= 2 {
                paint_area_fill(&painter, &pts, plot.bottom(), color, 44, 3);
                painter.add(Shape::line(pts, Stroke::new(2.0_f32, color)));
            } else if let Some(&dot) = pts.first() {
                painter.circle_filled(dot, 1.6, color);
            }
        }

        // Live tip dot, only while the latest reading exists
        if let Some(&Some(val)) = samples.last() {
            let tip = slot_to_pos(MAX_HISTORY_SAMPLES - 1, val);
            painter.circle_filled(tip, 5.2, color.gamma_multiply(0.28));
            painter.circle_filled(tip, 2.8, color);
        }
    }

    // Interactive Hover Scrubber & Floating HUD Readout
    if let Some(hpos) = response.hover_pos() {
        if plot.contains(hpos) {
            let t_norm = ((hpos.x - plot.left()) / plot.width()).clamp(0.0, 1.0);
            let sx = plot.left() + t_norm * plot.width();

            painter.line_segment(
                [Pos2::new(sx, plot.top()), Pos2::new(sx, plot.bottom())],
                Stroke::new(1.0_f32, BORDER_BRIGHT),
            );

            let slot = (t_norm * (MAX_HISTORY_SAMPLES - 1) as f32).round() as usize;
            let p1 = sample_at_slot(s1.1, slot);
            let p2 = sample_at_slot(s2.1, slot);

            for (value, color) in [(p1, s1.2), (p2, s2.2)] {
                if let Some(v) = value {
                    painter.circle(
                        slot_to_pos(slot, v),
                        4.2,
                        PLOT_BG,
                        Stroke::new(2.0_f32, color),
                    );
                }
            }

            let ago = MAX_HISTORY_SAMPLES - 1 - slot;
            let time_tag = if ago == 0 {
                "Now".to_string()
            } else {
                format!("-{ago}s")
            };

            let mut parts = vec![time_tag];
            if let Some(v) = p1 {
                parts.push(format!("{} {:.0}{}", s1.0, v, if unit == "RPM" { "" } else { unit }));
            }
            if let Some(v) = p2 {
                parts.push(format!("{} {:.0}{}", s2.0, v, if unit == "RPM" { "" } else { unit }));
            }
            let hud_txt = parts.join(" · ");
            let hud_w = (hud_txt.len() as f32 * 6.4 + 14.0).min(plot.width() - 8.0);
            let hud_x = sx.clamp(plot.left() + hud_w * 0.5 + 2.0, plot.right() - hud_w * 0.5 - 2.0);
            let hud_rect = Rect::from_center_size(
                Pos2::new(hud_x, plot.top() + 11.0),
                Vec2::new(hud_w, 18.0),
            );
            painter.rect(
                hud_rect,
                CornerRadius::same(5),
                CARD,
                Stroke::new(1.0_f32, BORDER_BRIGHT),
                StrokeKind::Inside,
            );
            painter.text(
                hud_rect.center(),
                Align2::CENTER_CENTER,
                hud_txt,
                FontId::monospace(T_XS),
                TEXT_PRIMARY,
            );
        }
    }
}

/// Splits a series into runs of consecutive readings as `(slot, value)`. The newest sample always
/// sits in the last slot, so a short history starts partway across instead of being stretched.
fn chart_segments(samples: &[Option<f32>]) -> Vec<Vec<(usize, f32)>> {
    let offset = MAX_HISTORY_SAMPLES.saturating_sub(samples.len());
    let mut segments: Vec<Vec<(usize, f32)>> = Vec::new();
    let mut in_run = false;
    for (i, sample) in samples.iter().enumerate() {
        match (sample, segments.last_mut()) {
            (Some(v), Some(run)) if in_run => run.push((offset + i, *v)),
            (Some(v), _) => segments.push(vec![(offset + i, *v)]),
            (None, _) => {}
        }
        in_run = sample.is_some();
    }
    segments
}

fn sample_at_slot(samples: &[Option<f32>], slot: usize) -> Option<f32> {
    let offset = MAX_HISTORY_SAMPLES.saturating_sub(samples.len());
    samples.get(slot.checked_sub(offset)?).copied().flatten()
}

fn legend_stat_pill(
    ui: &mut egui::Ui,
    name: &str,
    samples: &[Option<f32>],
    color: Color32,
    unit: &str,
) {
    // The latest sample only: an older reading must not look current after a sensor drops out.
    let stats = if let Some(&Some(cur)) = samples.last() {
        let known = samples.iter().copied().flatten();
        let min = known.clone().fold(f32::INFINITY, f32::min);
        let max = known.fold(f32::NEG_INFINITY, f32::max);
        if unit == "RPM" {
            format!("{name} {cur:.0} ({min:.0}–{max:.0})")
        } else {
            format!("{name} {cur:.0}{unit} ({min:.0}–{max:.0})")
        }
    } else {
        format!("{name} —")
    };

    let mut job = LayoutJob::default();
    job.append(
        "● ",
        0.0,
        TextFormat {
            font_id: FontId::monospace(T_XS),
            color,
            ..Default::default()
        },
    );
    job.append(
        &stats,
        0.0,
        TextFormat {
            font_id: FontId::monospace(T_XS),
            color: TEXT_PRIMARY,
            ..Default::default()
        },
    );

    let galley = ui.painter().layout_job(job);
    paint_pill(
        ui,
        galley,
        CARD_ELEVATED,
        color.gamma_multiply(0.45),
        5,
        Vec2::new(6.0, 3.0),
    );
}

fn paint_dashed_line_h(painter: &egui::Painter, x0: f32, x1: f32, y: f32, stroke: Stroke) {
    let dash = 4.0;
    let gap = 4.0;
    let mut x = x0;
    while x < x1 {
        let end = (x + dash).min(x1);
        painter.line_segment([Pos2::new(x, y), Pos2::new(end, y)], stroke);
        x += dash + gap;
    }
}

fn paint_dashed_line_v(painter: &egui::Painter, x: f32, y0: f32, y1: f32, stroke: Stroke) {
    let dash = 4.0;
    let gap = 4.0;
    let mut y = y0;
    while y < y1 {
        let end = (y + dash).min(y1);
        painter.line_segment([Pos2::new(x, y), Pos2::new(x, end)], stroke);
        y += dash + gap;
    }
}

fn paint_area_fill(
    painter: &egui::Painter,
    pts: &[Pos2],
    baseline_y: f32,
    color: Color32,
    top_alpha: u8,
    bottom_alpha: u8,
) {
    if pts.len() < 2 {
        return;
    }
    let top_col = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), top_alpha);
    let bot_col = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), bottom_alpha);

    let mut mesh = Mesh::default();
    for pair in pts.windows(2) {
        let p0 = pair[0];
        let p1 = pair[1];
        let b0 = Pos2::new(p0.x, baseline_y);
        let b1 = Pos2::new(p1.x, baseline_y);
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(p0, top_col);
        mesh.colored_vertex(p1, top_col);
        mesh.colored_vertex(b1, bot_col);
        mesh.colored_vertex(b0, bot_col);
        mesh.add_triangle(base, base + 1, base + 2);
        mesh.add_triangle(base, base + 2, base + 3);
    }
    painter.add(Shape::mesh(mesh));
}

fn paint_gradient_area_fill(
    painter: &egui::Painter,
    pts: &[(Pos2, Color32)],
    baseline_y: f32,
    top_alpha: u8,
    bottom_alpha: u8,
) {
    if pts.len() < 2 {
        return;
    }
    let mut mesh = Mesh::default();
    for pair in pts.windows(2) {
        let (p0, c0) = pair[0];
        let (p1, c1) = pair[1];
        let t0 = Color32::from_rgba_unmultiplied(c0.r(), c0.g(), c0.b(), top_alpha);
        let t1 = Color32::from_rgba_unmultiplied(c1.r(), c1.g(), c1.b(), top_alpha);
        let b0 = Color32::from_rgba_unmultiplied(c0.r(), c0.g(), c0.b(), bottom_alpha);
        let b1 = Color32::from_rgba_unmultiplied(c1.r(), c1.g(), c1.b(), bottom_alpha);

        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(p0, t0);
        mesh.colored_vertex(p1, t1);
        mesh.colored_vertex(Pos2::new(p1.x, baseline_y), b1);
        mesh.colored_vertex(Pos2::new(p0.x, baseline_y), b0);
        mesh.add_triangle(base, base + 1, base + 2);
        mesh.add_triangle(base, base + 2, base + 3);
    }
    painter.add(Shape::mesh(mesh));
}

#[allow(clippy::too_many_arguments)]
fn paint_live_curve_crosshair(
    painter: &egui::Painter,
    plot: Rect,
    curve: &FanCurveConfig,
    temp_c: u32,
    tag: &str,
    color: Color32,
    temp_to_x: &impl Fn(f32) -> f32,
    fan_to_y: &impl Fn(f32) -> f32,
    offset_label_down: bool,
) {
    let fan_pct = curve.evaluate(temp_c);
    let cx = temp_to_x((temp_c as f32).clamp(MIN_CURVE_TEMP_C as f32, MAX_CURVE_TEMP_C as f32));
    let cy = fan_to_y(fan_pct as f32);

    let hair = Stroke::new(1.0_f32, color.gamma_multiply(0.45));
    paint_dashed_line_v(painter, cx, cy, plot.bottom(), hair);
    paint_dashed_line_h(painter, plot.left(), cx, cy, hair);

    let center = Pos2::new(cx, cy);
    painter.circle_filled(center, 8.2, color.gamma_multiply(0.24));
    painter.circle_filled(center, 4.4, color);
    painter.circle_filled(center, 1.8, Color32::WHITE);

    let y_off = if offset_label_down { 15.0 } else { -15.0 };
    let ly = (cy + y_off).clamp(plot.top() + 10.0, plot.bottom() - 10.0);
    let lx = cx.clamp(plot.left() + 42.0, plot.right() - 42.0);
    let badge = Rect::from_center_size(Pos2::new(lx, ly), Vec2::new(78.0, 16.0));
    painter.rect(
        badge,
        CornerRadius::same(4),
        CARD,
        Stroke::new(1.0_f32, color.gamma_multiply(0.6)),
        StrokeKind::Inside,
    );
    painter.text(
        badge.center(),
        Align2::CENTER_CENTER,
        format!("{tag} {temp_c}°C"),
        FontId::monospace(T_XS),
        color,
    );
}

fn lerp_color32(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    Color32::from_rgba_unmultiplied(
        (a.r() as f32 + (b.r() as f32 - a.r() as f32) * t).round() as u8,
        (a.g() as f32 + (b.g() as f32 - a.g() as f32) * t).round() as u8,
        (a.b() as f32 + (b.b() as f32 - a.b() as f32) * t).round() as u8,
        (a.a() as f32 + (b.a() as f32 - a.a() as f32) * t).round() as u8,
    )
}

fn operating_mode_color(mode: OperatingMode) -> Color32 {
    match mode {
        OperatingMode::Quiet | OperatingMode::Eco => OK,
        OperatingMode::Balanced => CYAN,
        OperatingMode::Performance => EMBER,
        OperatingMode::Turbo => ACCENT,
    }
}

fn operating_mode_watts_tag(mode: OperatingMode) -> &'static str {
    match mode {
        OperatingMode::Quiet => "15–35W · WHISPER",
        OperatingMode::Balanced => "25–45W · ADAPTIVE",
        OperatingMode::Performance => "30–50W · BOOST",
        OperatingMode::Turbo => "35–55W · MAX OC",
        OperatingMode::Eco => "ECO · BATTERY",
    }
}

fn operating_mode_tile(
    ui: &mut egui::Ui,
    mode: OperatingMode,
    selected: bool,
    availability: Result<(), &'static str>,
) -> bool {
    let enabled = availability.is_ok();
    let accent = operating_mode_color(mode);
    let id = Id::new(("op_mode_tile", mode.label()));

    let fill = if selected {
        accent.gamma_multiply(0.16)
    } else if enabled {
        CARD_ELEVATED
    } else {
        PLOT_BG
    };
    let stroke = if selected {
        Stroke::new(1.4_f32, accent)
    } else if enabled {
        Stroke::new(1.0_f32, BORDER)
    } else {
        Stroke::new(1.0_f32, BORDER_SUBTLE)
    };

    let resp = egui::Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Vec2::new(10.0, 10.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.vertical_centered(|ui| {
                ui.spacing_mut().item_spacing.y = 5.0;

                // Custom geometric vector icon
                let icon_col = if selected {
                    accent
                } else if enabled {
                    TEXT_MUTED
                } else {
                    TEXT_DIM.gamma_multiply(0.6)
                };
                draw_operating_mode_icon(ui, mode, icon_col, selected);

                // Mode title
                let title_col = if selected {
                    Color32::WHITE
                } else if enabled {
                    TEXT_PRIMARY
                } else {
                    TEXT_DIM
                };
                ui.label(
                    RichText::new(mode.label())
                        .size(T_MD)
                        .strong()
                        .color(title_col),
                );

                // Compact power/lock subtag
                if let Err(_) = availability {
                    let lock_txt = if mode == OperatingMode::Turbo {
                        "AC + BATT >=30%"
                    } else {
                        "AC ONLY"
                    };
                    ui.label(
                        RichText::new(lock_txt)
                            .monospace()
                            .size(T_XS)
                            .color(TEXT_DIM),
                    );
                } else {
                    ui.label(
                        RichText::new(operating_mode_watts_tag(mode))
                            .monospace()
                            .size(T_XS)
                            .color(if selected { accent } else { TEXT_DIM }),
                    );
                }
            });
        })
        .response;

    let painter = ui.painter();

    // Active top glow bar + live status dot in upper-right
    if selected {
        let top_bar = Rect::from_min_max(
            Pos2::new(resp.rect.left() + 12.0, resp.rect.top() + 1.0),
            Pos2::new(resp.rect.right() - 12.0, resp.rect.top() + 3.2),
        );
        painter.rect_filled(top_bar, CornerRadius::same(1), accent);

        let dot_pos = Pos2::new(resp.rect.right() - 11.0, resp.rect.top() + 11.0);
        painter.circle_filled(dot_pos, 5.2, accent.gamma_multiply(0.28));
        painter.circle_filled(dot_pos, 2.7, accent);
    }

    let interact = ui.interact(resp.rect, id, Sense::click());
    if let Err(reason) = availability {
        interact
            .on_hover_cursor(CursorIcon::NotAllowed)
            .on_hover_text(reason);
        return false;
    }

    if interact.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        if !selected {
            painter.rect_stroke(
                resp.rect,
                CornerRadius::same(10),
                Stroke::new(1.1_f32, accent.gamma_multiply(0.75)),
                StrokeKind::Inside,
            );
        }
    }

    interact.clicked()
}

fn draw_operating_mode_icon(
    ui: &mut egui::Ui,
    mode: OperatingMode,
    color: Color32,
    active: bool,
) {
    let size = Vec2::splat(34.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter_at(rect);
    let c = rect.center();

    // Subtle circular medallion halo
    let halo_fill = if active {
        color.gamma_multiply(0.18)
    } else {
        PLOT_BG
    };
    let halo_stroke = if active {
        Stroke::new(1.0_f32, color.gamma_multiply(0.5))
    } else {
        Stroke::new(1.0_f32, BORDER)
    };
    p.circle(c, 15.5, halo_fill, halo_stroke);

    let stroke = Stroke::new(1.7_f32, color);

    match mode {
        OperatingMode::Quiet | OperatingMode::Eco => {
            // Clean crescent moon arc + tiny star dot
            let mut pts = Vec::with_capacity(14);
            for i in 0..=12 {
                let a = (35.0_f32 + (i as f32 / 12.0) * 245.0_f32).to_radians();
                pts.push(Pos2::new(c.x + a.cos() * 7.5, c.y + a.sin() * 7.5));
            }
            p.add(Shape::line(pts, stroke));
            let mut inner = Vec::with_capacity(10);
            for i in 0..=8 {
                let a = (60.0_f32 + (i as f32 / 8.0) * 190.0_f32).to_radians();
                inner.push(Pos2::new(
                    c.x + 2.6 + a.cos() * 5.6,
                    c.y - 1.2 + a.sin() * 5.6,
                ));
            }
            p.add(Shape::line(inner, Stroke::new(1.3_f32, color.gamma_multiply(0.85))));
            p.circle_filled(Pos2::new(c.x + 5.2, c.y - 4.8), 1.5, color);
        }
        OperatingMode::Balanced => {
            // Dual stacked equilibrium chevrons (matching Acer Balanced motif)
            let top = vec![
                Pos2::new(c.x - 7.5, c.y - 5.0),
                Pos2::new(c.x + 7.5, c.y - 5.0),
                Pos2::new(c.x, c.y + 3.0),
                Pos2::new(c.x - 7.5, c.y - 5.0),
            ];
            p.add(Shape::line(top, stroke));
            let bot = vec![
                Pos2::new(c.x - 5.0, c.y + 2.8),
                Pos2::new(c.x, c.y + 7.8),
                Pos2::new(c.x + 5.0, c.y + 2.8),
            ];
            p.add(Shape::line(bot, stroke));
        }
        OperatingMode::Performance => {
            // Tachometer arc + angled needle + speed ticks
            let mut arc = Vec::with_capacity(17);
            for i in 0..=16 {
                let a = (155.0_f32 + (i as f32 / 16.0) * 230.0_f32).to_radians();
                arc.push(Pos2::new(c.x + a.cos() * 8.5, c.y + 1.0 + a.sin() * 8.5));
            }
            p.add(Shape::line(arc, stroke));
            let pivot = Pos2::new(c.x, c.y + 2.2);
            let tip_a = (-38.0_f32).to_radians();
            p.line_segment(
                [
                    pivot,
                    Pos2::new(pivot.x + tip_a.cos() * 7.8, pivot.y + tip_a.sin() * 7.8),
                ],
                Stroke::new(2.0_f32, color),
            );
            p.circle_filled(pivot, 2.1, color);
        }
        OperatingMode::Turbo => {
            // High-RPM 6-blade turbo turbine rotor + boost ring
            p.circle_stroke(c, 9.2, Stroke::new(1.3_f32, color.gamma_multiply(0.8)));
            p.circle_filled(c, 2.4, color);
            for i in 0..6 {
                let base_a = (i as f32 * 60.0_f32 - 15.0_f32).to_radians();
                let mid_a = base_a + 0.34_f32;
                let tip_a = base_a + 0.62_f32;
                let p0 = Pos2::new(c.x + base_a.cos() * 2.4, c.y + base_a.sin() * 2.4);
                let p1 = Pos2::new(c.x + mid_a.cos() * 5.8, c.y + mid_a.sin() * 5.8);
                let p2 = Pos2::new(c.x + tip_a.cos() * 8.1, c.y + tip_a.sin() * 8.1);
                p.add(Shape::line(vec![p0, p1, p2], Stroke::new(1.6_f32, color)));
            }
        }
    }
}

fn relaunch_elevated() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("Failed to locate exe: {e}"))?;
    shell_run_as_admin(&exe.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAST: usize = MAX_HISTORY_SAMPLES - 1;

    #[test]
    fn short_history_is_aligned_to_now() {
        let segs = chart_segments(&[Some(50.0), Some(51.0)]);
        assert_eq!(segs, vec![vec![(LAST - 1, 50.0), (LAST, 51.0)]]);
    }

    #[test]
    fn missing_readings_break_the_line() {
        let segs = chart_segments(&[None, Some(50.0), None, None, Some(60.0), Some(61.0), None]);
        assert_eq!(
            segs,
            vec![
                vec![(LAST - 5, 50.0)],
                vec![(LAST - 2, 60.0), (LAST - 1, 61.0)]
            ]
        );
        assert!(chart_segments(&[None, None]).is_empty());
        assert!(chart_segments(&[]).is_empty());
    }

    #[test]
    fn full_history_fills_every_slot() {
        let samples = vec![Some(40.0); MAX_HISTORY_SAMPLES];
        let segs = chart_segments(&samples);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].first(), Some(&(0, 40.0)));
        assert_eq!(segs[0].last(), Some(&(LAST, 40.0)));
    }

    #[test]
    fn hover_lookup_matches_the_drawn_slots() {
        let samples = [Some(50.0), None, Some(52.0)];
        assert_eq!(sample_at_slot(&samples, LAST), Some(52.0));
        assert_eq!(sample_at_slot(&samples, LAST - 1), None);
        assert_eq!(sample_at_slot(&samples, LAST - 2), Some(50.0));
        assert_eq!(sample_at_slot(&samples, 0), None);
    }

    #[test]
    fn health_labels_do_not_claim_good_without_data() {
        assert_eq!(battery_status(None, None).0, "Unknown");
        assert_eq!(battery_status(Some(97.0), Some(177)).0, "Good");
        assert_eq!(battery_status(Some(75.0), None).0, "Fair");
        assert_eq!(battery_status(Some(50.0), None).0, "Replace");
        assert_eq!(battery_status(None, Some(600)).0, "Fair");
        assert_eq!(ram_status(0.0, 0.0).0, "Unknown");
        assert_eq!(ram_status(8.0, 16.0).0, "Normal usage");
        assert_eq!(ram_status(15.0, 16.0).0, "High usage");
    }
}
