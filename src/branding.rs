//! Unified Nitro-RS brand identity module (single source of truth).
//!
//! Supplies the exact same geometric dark-obsidian squircle + crimson-to-ember "N"
//! emblem across:
//! 1. System Tray icon (`32x32` RGBA via `tray_icon::Icon::from_rgba`)
//! 2. Window Titlebar & Taskbar icon (`64x64` RGBA via `egui::IconData`)
//! 3. Windows `.exe` / Start Menu `.ico` (`16, 32, 48, 64, 256` via `build.rs` + `branding_icon.rs`)
//! 4. In-App vector `egui::Painter` header emblem (`draw_header_emblem`)

include!("branding_icon.rs");

use eframe::egui::{self, Color32, CornerRadius, Mesh, Pos2, Shape, Stroke, StrokeKind, Vec2};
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

/// Renders the crisp vector Nitro-RS emblem directly with `egui::Painter` using the exact
/// normalized coordinates and crimson-to-ember gradient defined in `branding_icon.rs`.
pub fn draw_header_emblem(ui: &mut egui::Ui, size: f32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return response;
    }

    let painter = ui.painter_at(rect);

    // Outer squircle mapped directly from normalized extent.
    let margin = rect.width() * (0.5 - SQUIRCLE_HALF_EXTENT);
    let box_rect = rect.shrink(margin);
    let rounding = CornerRadius::same((rect.width() * SQUIRCLE_CORNER_RADIUS).round() as u8);
    let border_w = (rect.width() * SQUIRCLE_BORDER_WIDTH).max(1.25);

    // 1. Dark obsidian squircle fill + subtle top bevel sheen + crimson ambient glow + crimson border.
    painter.rect(
        box_rect,
        rounding,
        Color32::from_rgb(13, 15, 20),
        Stroke::new(border_w, Color32::from_rgb(239, 68, 68)),
        StrokeKind::Inside,
    );

    // Subtle upper-left specular highlight inside the squircle to match the rasterized icon sheen.
    let inner_box = box_rect.shrink(border_w + 0.5);
    let inner_round = CornerRadius::same((rect.width() * SQUIRCLE_CORNER_RADIUS * 0.82).round() as u8);
    painter.rect_stroke(
        inner_box,
        inner_round,
        Stroke::new(0.75_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 18)),
        StrokeKind::Inside,
    );

    // Soft layered crimson backlight behind the "N" center.
    let glow_center = Pos2::new(
        rect.left() + rect.width() * 0.50,
        rect.top() + rect.height() * 0.48,
    );
    painter.circle_filled(
        glow_center,
        rect.width() * 0.34,
        Color32::from_rgba_unmultiplied(239, 68, 68, 16),
    );
    painter.circle_filled(
        glow_center,
        rect.width() * 0.21,
        Color32::from_rgba_unmultiplied(249, 115, 22, 22),
    );

    // 2. Vector crimson-to-ember "N" using a per-vertex shaded Mesh for smooth gradients.
    let mut mesh = Mesh::default();
    let push_quad = |mesh: &mut Mesh, quad: &[(f32, f32); 4], is_diag: bool| {
        let base_idx = mesh.vertices.len() as u32;
        for &(u, v) in quad {
            let pos = Pos2::new(rect.left() + u * rect.width(), rect.top() + v * rect.height());
            let rgb = n_gradient_rgb(u, v, is_diag);
            let col = Color32::from_rgb(
                rgb[0].round().clamp(0.0, 255.0) as u8,
                rgb[1].round().clamp(0.0, 255.0) as u8,
                rgb[2].round().clamp(0.0, 255.0) as u8,
            );
            mesh.colored_vertex(pos, col);
        }
        mesh.add_triangle(base_idx, base_idx + 1, base_idx + 2);
        mesh.add_triangle(base_idx, base_idx + 2, base_idx + 3);
    };

    push_quad(&mut mesh, &N_LEFT_LEG, false);
    push_quad(&mut mesh, &N_RIGHT_LEG, false);
    push_quad(&mut mesh, &N_DIAGONAL, true);

    painter.add(Shape::mesh(mesh));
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
