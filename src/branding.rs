//! Unified Nitro-RS brand identity module (single source of truth).
//!
//! Supplies the exact same geometric dark-obsidian squircle + crimson-to-ember "N"
//! emblem across:
//! 1. System Tray icon (`32x32` RGBA via `tray_icon::Icon::from_rgba`)
//! 2. Window Titlebar & Taskbar icon (`64x64` RGBA via `egui::IconData`)
//! 3. Windows `.exe` / Start Menu `.ico` (`16, 32, 48, 64, 256` via `build.rs` + `branding_icon.rs`)
//! 4. In-app header emblem, cached as a texture (`draw_header_emblem`)

include!("branding_icon.rs");

use eframe::egui::{self, Color32, Pos2, Rect, Vec2};
use std::sync::Arc;

/// Returns the high-DPI `32x32` RGBA icon for the Windows system tray.
pub fn tray_icon() -> Option<tray_icon::Icon> {
    const SIZE: u32 = 32;
    let rgba = render_emblem_rgba(SIZE);
    tray_icon::Icon::from_rgba(rgba, SIZE, SIZE).ok()
}

/// Returns the high-DPI `64x64` RGBA icon for the native window titlebar and taskbar.
pub fn window_icon() -> Arc<egui::IconData> {
    const SIZE: u32 = 64;
    Arc::new(egui::IconData {
        rgba: render_emblem_rgba(SIZE),
        width: SIZE,
        height: SIZE,
    })
}

/// Draws the emblem in the header from the same anti-aliased raster as the window and tray icons.
///
/// It is rendered at the exact physical pixel size, so it is never scaled. The texture is cached
/// and only rebuilt when that size changes, for example on a monitor with different scaling.
pub fn draw_header_emblem(ui: &mut egui::Ui, size: f32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return response;
    }

    let ppp = ui.ctx().pixels_per_point();
    let px = (size * ppp).round().max(1.0) as u32;
    let cache_id = egui::Id::new("header_emblem_texture");
    let cached = ui
        .ctx()
        .data(|d| d.get_temp::<egui::TextureHandle>(cache_id))
        .filter(|t| t.size()[0] == px as usize);
    let texture = cached.unwrap_or_else(|| {
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [px as usize, px as usize],
            &render_emblem_rgba(px),
        );
        let texture = ui
            .ctx()
            .load_texture("header_emblem", image, egui::TextureOptions::LINEAR);
        ui.ctx()
            .data_mut(|d| d.insert_temp(cache_id, texture.clone()));
        texture
    });

    // Start on a whole pixel, otherwise linear filtering would blur the edges.
    let min = Pos2::new(
        (rect.left() * ppp).round() / ppp,
        (rect.top() * ppp).round() / ppp,
    );
    ui.painter().image(
        texture.id(),
        Rect::from_min_size(min, Vec2::splat(px as f32 / ppp)),
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emblem_dimensions_and_ico_header_valid() {
        let tray = render_emblem_rgba(32);
        assert_eq!(tray.len(), 32 * 32 * 4);
        // Corner pixel outside squircle should be fully transparent.
        assert_eq!(tray[3], 0);
        // Center pixel inside diagonal "N" should be opaque reddish-ember.
        let mid = (16 * 32 + 16) * 4;
        assert_eq!(tray[mid + 3], 255);
        assert!(tray[mid] > 180, "expected strong red channel at center");

        let ico = build_multi_size_ico(&[16, 32, 48, 64, 256]);
        assert_eq!(&ico[0..6], &[0, 0, 1, 0, 5, 0]);
    }
}
