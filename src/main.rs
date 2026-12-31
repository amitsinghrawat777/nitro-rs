mod acer_wmi;
mod autostart;
mod branding;
mod checkup;
mod config;
mod ec_hid;
mod personal;
mod power_plan;
mod single_instance;
mod telemetry;
mod tray;
mod ui;
mod updater;

use acer_wmi::AcerWmiClient;
use ec_hid::EcHidClient;
use eframe::egui;

pub const WINDOW_TITLE: &str = concat!("nitro-rs v", env!("CARGO_PKG_VERSION"));

extern "system" {
    fn FreeConsole() -> i32;
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();

    if args.iter().any(|a| a == "--probe") {
        let client = AcerWmiClient::connect();
        client.print_probe();
        let hid = EcHidClient::connect();
        hid.print_probe();
        return Ok(());
    }

    if args.iter().any(|a| a == "--once") {
        let snap = telemetry::collect_single_shot();
        println!("=== nitro-rs --once snapshot ===");
        println!(
            "System: CPU {:.1}% ({:?} MHz) | RAM {:.2}/{:.2} GB | nitro-rs RAM {:.1} MB",
            snap.system.cpu_usage_pct,
            snap.system.cpu_freq_mhz,
            snap.system.ram_used_gb,
            snap.system.ram_total_gb,
            snap.system.self_ram_mb
        );
        println!("GPU:    {:?}", snap.gpu);
        println!("Acer:   {:?}", snap.acer);
        println!("Mode:   {:?}", snap.operating_mode);
        println!("Batt:   {:?}", snap.battery);
        return Ok(());
    }

    let start_hidden = args.iter().any(|a| a == "--tray" || a == "--minimized");

    let after_update = args.iter().any(|a| a == updater::AFTER_UPDATE_FLAG);

    let Some(instance) = single_instance::acquire(start_hidden, after_update) else {
        return Ok(());
    };

    unsafe {
        FreeConsole();
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(WINDOW_TITLE)
            .with_icon(branding::window_icon())
            .with_inner_size([980.0, 780.0])
            .with_min_inner_size([720.0, 580.0])
            .with_visible(!start_hidden),
        ..Default::default()
    };

    eframe::run_native(
        "nitro-rs",
        options,
        Box::new(move |cc| Ok(Box::new(ui::NitroApp::new(cc, start_hidden, instance)))),
    )
}
