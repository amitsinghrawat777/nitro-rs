// Pure-std Nitro-RS emblem geometry, 4x4 SSAA rasterizer, and multi-size `.ico` encoder.
//
// Included by both `src/branding.rs` (runtime tray/window/vector emblem) and `build.rs`
// (compile-time multi-size Windows `.ico` embedding) so all four brand surfaces share
// a single mathematical source of truth with zero extra dependencies.

/// Normalized outer squircle geometry in `[0.0, 1.0] x [0.0, 1.0]`.
pub const SQUIRCLE_HALF_EXTENT: f32 = 0.462;
pub const SQUIRCLE_CORNER_RADIUS: f32 = 0.215;
pub const SQUIRCLE_BORDER_WIDTH: f32 = 0.036;

/// Sharp italicized / angular "N" mark vertices in normalized `[0.0, 1.0]` coordinates.
/// All three strokes share an identical perpendicular thickness (`~0.114`) with generous
/// inner negative space so the glyph remains crisp from `16x16` up to `256x256`.
pub const N_LEFT_LEG: [(f32, f32); 4] = [
    (0.275, 0.210), // top-left
    (0.390, 0.210), // top-right
    (0.300, 0.790), // bottom-right
    (0.185, 0.790), // bottom-left
];

pub const N_RIGHT_LEG: [(f32, f32); 4] = [
    (0.700, 0.210), // top-left
    (0.815, 0.210), // top-right
    (0.725, 0.790), // bottom-right
    (0.610, 0.790), // bottom-left
];

pub const N_DIAGONAL: [(f32, f32); 4] = [
    (0.275, 0.210), // top-left
    (0.405, 0.210), // top-right
    (0.725, 0.790), // bottom-right
    (0.595, 0.790), // bottom-left
];

/// Brand palette RGB triplets (0..=255).
pub const OBSIDIAN_TOP: [f32; 3] = [20.0, 24.0, 34.0]; // subtle top-left sheen
pub const OBSIDIAN_BASE: [f32; 3] = [13.0, 15.0, 20.0]; // #0D0F14
pub const OBSIDIAN_DEEP: [f32; 3] = [9.0, 11.0, 15.0];
pub const CRIMSON_CORE: [f32; 3] = [239.0, 68.0, 68.0]; // #EF4444
pub const CRIMSON_DARK: [f32; 3] = [185.0, 28.0, 28.0]; // #B91C1C
pub const EMBER_HOT: [f32; 3] = [249.0, 115.0, 22.0]; // #F97316
pub const EMBER_BRIGHT: [f32; 3] = [255.0, 148.0, 66.0]; // subtle highlight apex

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn lerp_rgb(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    [lerp(a[0], b[0], t), lerp(a[1], b[1], t), lerp(a[2], b[2], t)]
}

#[inline]
fn blend_over(dst: [f32; 4], src: [f32; 4]) -> [f32; 4] {
    let sa = src[3].clamp(0.0, 1.0);
    let da = dst[3].clamp(0.0, 1.0);
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 1e-6 {
        return [0.0, 0.0, 0.0, 0.0];
    }
    let inv = 1.0 / out_a;
    [
        (src[0] * sa + dst[0] * da * (1.0 - sa)) * inv,
        (src[1] * sa + dst[1] * da * (1.0 - sa)) * inv,
        (src[2] * sa + dst[2] * da * (1.0 - sa)) * inv,
        out_a,
    ]
}

/// Signed distance to a centered rounded-square squircle in normalized coordinates.
/// Negative inside, positive outside.
#[inline]
fn sdf_rounded_box(u: f32, v: f32, half_extent: f32, radius: f32) -> f32 {
    let px = (u - 0.5).abs() - (half_extent - radius);
    let py = (v - 0.5).abs() - (half_extent - radius);
    let ox = px.max(0.0);
    let oy = py.max(0.0);
    let outside = (ox * ox + oy * oy).sqrt();
    let inside = px.max(py).min(0.0);
    outside + inside - radius
}

/// Exact point-in-convex-quad test (vertices ordered clockwise in screen space where +Y is down).
#[inline]
fn point_in_quad(u: f32, v: f32, q: &[(f32, f32); 4]) -> bool {
    for i in 0..4 {
        let (x0, y0) = q[i];
        let (x1, y1) = q[(i + 1) % 4];
        // Clockwise in screen space (+X right, +Y down) means cross product >= 0 inside.
        let cross = (x1 - x0) * (v - y0) - (y1 - y0) * (u - x0);
        if cross < 0.0 {
            return false;
        }
    }
    true
}

/// Crimson-to-ember gradient color evaluated at normalized coordinates `(u, v)`.
#[inline]
pub fn n_gradient_rgb(u: f32, v: f32, is_diagonal: bool) -> [f32; 3] {
    // Diagonal energy direction from bottom-left (deep crimson) to top-right (hot ember).
    let t = (((u - 0.18) * 0.55 + (0.80 - v) * 0.72)).clamp(0.0, 1.0);
    let base = if t < 0.52 {
        lerp_rgb(CRIMSON_DARK, CRIMSON_CORE, t / 0.52)
    } else {
        lerp_rgb(CRIMSON_CORE, EMBER_HOT, (t - 0.52) / 0.48)
    };
    if is_diagonal {
        // Subtle hotter highlight along the diagonal slash for crisp geometric separation.
        lerp_rgb(base, EMBER_BRIGHT, 0.16 * (0.35 + 0.65 * t))
    } else {
        base
    }
}

/// Evaluates the emblem color at a single normalized sample `(u, v)`.
fn sample_emblem(u: f32, v: f32, size: u32) -> [f32; 4] {
    // Slightly widen the border at tiny sizes (16px/32px) so it stays crisp and visible.
    let border_w = if size <= 16 {
        0.068
    } else if size <= 32 {
        0.048
    } else {
        SQUIRCLE_BORDER_WIDTH
    };

    let d = sdf_rounded_box(u, v, SQUIRCLE_HALF_EXTENT, SQUIRCLE_CORNER_RADIUS);
    if d > 0.0 {
        return [0.0, 0.0, 0.0, 0.0];
    }

    // 1. Dark obsidian squircle base with subtle diagonal lighting.
    let bg_t = ((u + v) * 0.5).clamp(0.0, 1.0);
    let mut bg = if bg_t < 0.5 {
        lerp_rgb(OBSIDIAN_TOP, OBSIDIAN_BASE, bg_t * 2.0)
    } else {
        lerp_rgb(OBSIDIAN_BASE, OBSIDIAN_DEEP, (bg_t - 0.5) * 2.0)
    };

    // Subtle crimson ambient backlight behind the "N" center.
    let dx = u - 0.50;
    let dy = v - 0.48;
    let radial = (1.0 - ((dx * dx + dy * dy).sqrt() / 0.44)).clamp(0.0, 1.0);
    let glow = radial * radial * 0.17;
    bg = lerp_rgb(bg, CRIMSON_CORE, glow);

    let mut color = [bg[0], bg[1], bg[2], 1.0];

    // 2. Crisp crimson outer border ring with subtle top-to-bottom bevel.
    if d > -border_w {
        let bevel_t = ((u * 0.45 + (1.0 - v) * 0.55)).clamp(0.0, 1.0);
        let border_rgb = lerp_rgb(CRIMSON_DARK, CRIMSON_CORE, 0.35 + 0.65 * bevel_t);
        let border_rgb = lerp_rgb(border_rgb, EMBER_HOT, 0.18 * bevel_t * bevel_t);
        color = [border_rgb[0], border_rgb[1], border_rgb[2], 1.0];
    } else if d > -(border_w + 0.018) && size >= 48 {
        // Hairline inner specular bevel just inside the crimson rim on high-DPI icons.
        let rim = [255.0, 255.0, 255.0, 0.06];
        color = blend_over(color, rim);
    }

    // 3. Sharp angular italicized "N" mark.
    let in_diag = point_in_quad(u, v, &N_DIAGONAL);
    let in_left = point_in_quad(u, v, &N_LEFT_LEG);
    let in_right = point_in_quad(u, v, &N_RIGHT_LEG);

    if in_diag || in_left || in_right {
        let rgb = n_gradient_rgb(u, v, in_diag);
        color = [rgb[0], rgb[1], rgb[2], 1.0];
    }

    color
}

/// Renders a crisp, 4x4 supersampled anti-aliased `size x size` RGBA8 image of the Nitro-RS emblem.
pub fn render_emblem_rgba(size: u32) -> Vec<u8> {
    let w = size as usize;
    let mut out = vec![0u8; w * w * 4];
    let inv_size = 1.0 / (size as f32);

    // 4x4 stratified supersampling (16 samples per pixel) for smooth edges at all DPIs.
    const SUB: usize = 4;
    const INV_SUB: f32 = 1.0 / (SUB as f32);
    const WEIGHT: f32 = 1.0 / ((SUB * SUB) as f32);

    for py in 0..w {
        for px in 0..w {
            let mut r_pre = 0.0f32;
            let mut g_pre = 0.0f32;
            let mut b_pre = 0.0f32;
            let mut a_sum = 0.0f32;

            for sy in 0..SUB {
                let v = (py as f32 + (sy as f32 + 0.5) * INV_SUB) * inv_size;
                for sx in 0..SUB {
                    let u = (px as f32 + (sx as f32 + 0.5) * INV_SUB) * inv_size;
                    let s = sample_emblem(u, v, size);
                    let a = s[3];
                    r_pre += s[0] * a * WEIGHT;
                    g_pre += s[1] * a * WEIGHT;
                    b_pre += s[2] * a * WEIGHT;
                    a_sum += a * WEIGHT;
                }
            }

            let idx = (py * w + px) * 4;
            if a_sum > 1e-5 {
                let inv_a = 1.0 / a_sum;
                out[idx] = (r_pre * inv_a).round().clamp(0.0, 255.0) as u8;
                out[idx + 1] = (g_pre * inv_a).round().clamp(0.0, 255.0) as u8;
                out[idx + 2] = (b_pre * inv_a).round().clamp(0.0, 255.0) as u8;
                out[idx + 3] = (a_sum * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    out
}

/// Encodes one or more square emblem sizes into a standard Windows multi-size `.ico` file
/// using 32-bit BGRA DIB entries + 1-bit AND masks (compatible with `rc.exe`, File Explorer,
/// Start Menu shortcuts, and Win32 icon APIs from 16x16 through 256x256).
#[allow(dead_code)]
pub fn build_multi_size_ico(sizes: &[u32]) -> Vec<u8> {
    let mut payloads: Vec<(u32, Vec<u8>)> = Vec::with_capacity(sizes.len());

    for &sz in sizes {
        let rgba = render_emblem_rgba(sz);
        let w = sz as usize;
        let and_stride = ((w + 31) / 32) * 4;
        let pixel_bytes = w * w * 4;
        let mask_bytes = and_stride * w;
        let dib_len = 40 + pixel_bytes + mask_bytes;

        let mut dib = Vec::with_capacity(dib_len);

        // BITMAPINFOHEADER (40 bytes)
        dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
        dib.extend_from_slice(&(sz as i32).to_le_bytes()); // biWidth
        dib.extend_from_slice(&((sz * 2) as i32).to_le_bytes()); // biHeight (XOR + AND)
        dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
        dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
        dib.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
        dib.extend_from_slice(&((pixel_bytes + mask_bytes) as u32).to_le_bytes()); // biSizeImage
        dib.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
        dib.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
        dib.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
        dib.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

        // XOR bitmap: bottom-up BGRA rows
        for y in (0..w).rev() {
            for x in 0..w {
                let idx = (y * w + x) * 4;
                dib.push(rgba[idx + 2]); // B
                dib.push(rgba[idx + 1]); // G
                dib.push(rgba[idx]); // R
                dib.push(rgba[idx + 3]); // A
            }
        }

        // AND mask: bottom-up 1-bit rows (bit = 1 where fully transparent), 4-byte aligned
        for y in (0..w).rev() {
            let mut row = vec![0u8; and_stride];
            for x in 0..w {
                let alpha = rgba[(y * w + x) * 4 + 3];
                if alpha == 0 {
                    row[x / 8] |= 0x80 >> (x % 8);
                }
            }
            dib.extend_from_slice(&row);
        }

        payloads.push((sz, dib));
    }

    let count = payloads.len() as u16;
    let header_and_dir = 6 + payloads.len() * 16;
    let total_bytes: usize = header_and_dir + payloads.iter().map(|(_, d)| d.len()).sum::<usize>();
    let mut ico = Vec::with_capacity(total_bytes);

    // ICONDIR (6 bytes)
    ico.extend_from_slice(&0u16.to_le_bytes()); // idReserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // idType = ICON
    ico.extend_from_slice(&count.to_le_bytes()); // idCount

    // ICONDIRENTRY table
    let mut offset = header_and_dir as u32;
    for (sz, dib) in &payloads {
        let dim = if *sz >= 256 { 0u8 } else { *sz as u8 };
        ico.push(dim); // bWidth
        ico.push(dim); // bHeight
        ico.push(0); // bColorCount
        ico.push(0); // bReserved
        ico.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        ico.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        ico.extend_from_slice(&(dib.len() as u32).to_le_bytes()); // dwBytesInRes
        ico.extend_from_slice(&offset.to_le_bytes()); // dwImageOffset
        offset += dib.len() as u32;
    }

    for (_, dib) in payloads {
        ico.extend_from_slice(&dib);
    }

    ico
}
