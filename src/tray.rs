use crate::acer_wmi::FanMode;
use crate::branding;
use crate::ec_hid::OperatingMode;
use crate::personal::BluelightController;
use crate::telemetry::TelemetryControl;
use eframe::egui;
use std::cell::RefCell;
use std::sync::{
    atomic::{AtomicIsize, Ordering},
    mpsc::{self, Receiver, Sender},
    Arc, Mutex,
};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

const SW_HIDE: i32 = 0;
const SW_SHOWNOACTIVATE: i32 = 4;
const SW_SHOW: i32 = 5;
const SW_RESTORE: i32 = 9;

#[link(name = "user32")]
extern "system" {
    fn FindWindowW(lpClassName: *const u16, lpWindowName: *const u16) -> isize;
    fn ShowWindow(hWnd: isize, nCmdShow: i32) -> i32;
    fn SetForegroundWindow(hWnd: isize) -> i32;
}

pub fn find_window_by_title(title: &str) -> isize {
    let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { FindWindowW(std::ptr::null(), wide.as_ptr()) }
}

pub fn show_window_native(hwnd: isize) {
    if hwnd != 0 {
        unsafe {
            ShowWindow(hwnd, SW_SHOW);
            ShowWindow(hwnd, SW_RESTORE);
            SetForegroundWindow(hwnd);
        }
    }
}

pub fn hide_window_native(hwnd: isize) {
    if hwnd != 0 {
        unsafe {
            ShowWindow(hwnd, SW_HIDE);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    Show,
    Quit,
}

/// Brings the window back. Also works while it is hidden and egui is not repainting.
pub fn request_show(tx: &Sender<TrayAction>, ctx: &egui::Context, hwnd: &AtomicIsize) {
    // Send first, so the request is already waiting if showing the window triggers a repaint.
    let _ = tx.send(TrayAction::Show);
    show_window_native(hwnd.load(Ordering::Relaxed));
    ctx.request_repaint();
}

/// Quits after restoring the display colors and putting managed fans back to Auto.
pub fn request_quit(
    tx: &Sender<TrayAction>,
    ctx: &egui::Context,
    hwnd: &AtomicIsize,
    bluelight: &Mutex<BluelightController>,
    control: &TelemetryControl,
) {
    if let Ok(mut bl) = bluelight.lock() {
        bl.restore();
    }
    let _ = tx.send(TrayAction::Quit);
    let h = hwnd.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            ShowWindow(h, SW_SHOWNOACTIVATE);
        }
    }
    ctx.request_repaint();
    control.quit_and_restore_auto();
}

thread_local! {
    /// Mode entries of the tray menu. Menu items may only be used on the thread that created them,
    /// which is also the one that receives tray events.
    static MODE_ITEMS: RefCell<Vec<(OperatingMode, MenuItem)>> = const { RefCell::new(Vec::new()) };
}

/// Greys out modes that cannot be used now, such as Performance and Turbo on battery.
fn refresh_mode_items(control: &TelemetryControl) {
    MODE_ITEMS.with_borrow(|items| {
        for (mode, item) in items {
            item.set_enabled(control.can_select_mode(*mode));
        }
    });
}

pub struct TrayManager {
    _tray: TrayIcon,
    rx: Receiver<TrayAction>,
}

impl TrayManager {
    pub fn new(
        ctx: egui::Context,
        control: TelemetryControl,
        hwnd: Arc<AtomicIsize>,
        bluelight: Arc<Mutex<BluelightController>>,
    ) -> Option<Self> {
        let icon = branding::tray_icon()?;
        let menu = Menu::new();

        let item_show = MenuItem::new("Show / Restore", true, None);
        let item_mode_quiet = MenuItem::new("Mode: Quiet", true, None);
        let item_mode_bal = MenuItem::new("Mode: Balanced", true, None);
        let item_mode_perf = MenuItem::new("Mode: Performance", true, None);
        let item_mode_turbo = MenuItem::new("Mode: Turbo", true, None);
        let item_auto = MenuItem::new("Fan: Auto", true, None);
        let item_max = MenuItem::new("Fan: Max / Turbo", true, None);
        let item_quit = MenuItem::new("Quit nitro-rs", true, None);

        let id_show = item_show.id().clone();
        let id_mode_quiet = item_mode_quiet.id().clone();
        let id_mode_bal = item_mode_bal.id().clone();
        let id_mode_perf = item_mode_perf.id().clone();
        let id_mode_turbo = item_mode_turbo.id().clone();
        let id_auto = item_auto.id().clone();
        let id_max = item_max.id().clone();
        let id_quit = item_quit.id().clone();

        menu.append_items(&[
            &item_show,
            &PredefinedMenuItem::separator(),
            &item_mode_quiet,
            &item_mode_bal,
            &item_mode_perf,
            &item_mode_turbo,
            &PredefinedMenuItem::separator(),
            &item_auto,
            &item_max,
            &PredefinedMenuItem::separator(),
            &item_quit,
        ])
        .ok()?;

        MODE_ITEMS.set(vec![
            (OperatingMode::Quiet, item_mode_quiet),
            (OperatingMode::Balanced, item_mode_bal),
            (OperatingMode::Performance, item_mode_perf),
            (OperatingMode::Turbo, item_mode_turbo),
        ]);
        let control_menu = control.clone();

        let (tx, rx) = mpsc::channel::<TrayAction>();

        let tx_menu = tx.clone();
        let ctx_menu = ctx.clone();
        let hwnd_menu = Arc::clone(&hwnd);
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            if event.id == id_show {
                request_show(&tx_menu, &ctx_menu, &hwnd_menu);
            } else if event.id == id_mode_quiet {
                control.set_operating_mode(OperatingMode::Quiet);
                ctx_menu.request_repaint();
            } else if event.id == id_mode_bal {
                control.set_operating_mode(OperatingMode::Balanced);
                ctx_menu.request_repaint();
            } else if event.id == id_mode_perf {
                control.set_operating_mode(OperatingMode::Performance);
                ctx_menu.request_repaint();
            } else if event.id == id_mode_turbo {
                control.set_operating_mode(OperatingMode::Turbo);
                ctx_menu.request_repaint();
            } else if event.id == id_auto {
                control.set_fan_mode(FanMode::Auto);
                ctx_menu.request_repaint();
            } else if event.id == id_max {
                control.set_fan_mode(FanMode::Max);
                ctx_menu.request_repaint();
            } else if event.id == id_quit {
                request_quit(&tx_menu, &ctx_menu, &hwnd_menu, &bluelight, &control);
            }
        }));

        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            // Hovering or clicking the icon arrives here before its menu opens.
            refresh_mode_items(&control_menu);
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } | TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                }
            ) {
                request_show(&tx, &ctx, &hwnd);
            }
        }));

        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("nitro-rs — Acer Nitro Hardware Controller")
            .with_icon(icon)
            .build()
            .ok()?;

        Some(Self { _tray: tray, rx })
    }

    pub fn poll_events(&self) -> Vec<TrayAction> {
        let mut actions = Vec::new();
        while let Ok(action) = self.rx.try_recv() {
            actions.push(action);
        }
        actions
    }
}
