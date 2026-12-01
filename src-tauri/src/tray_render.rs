//! Native Windows taskbar number renderer matching the Python app's sharp look:
//! - Uses Windows' own `Bahnschrift SemiCondensed` / `Bahnschrift Condensed` via GDI
//! - 4× supersampled rounded badges for `amber` (<=25%, #f5a524 + #14171c text)
//!   and `red` (<=10%, #e5484d + #ffffff text)
//! - Exact ink-bounding-box centering so every digit sits large and sharp next to the clock.

use std::ptr;

use tauri::image::Image;
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection,
    CreateFontW, DIB_RGB_COLORS, DT_CALCRECT, DT_NOCLIP, DT_NOPREFIX, DT_SINGLELINE, DeleteDC,
    DeleteObject, DrawTextW, FW_BOLD, OUT_TT_PRECIS, SelectObject, SetBkMode, SetTextColor,
    TRANSPARENT,
};

use crate::win::wide;

const AMBER_RGB: [u8; 3] = [0xf5, 0xa5, 0x24];
const RED_RGB: [u8; 3] = [0xe5, 0x48, 0x4d];
const AMBER_TEXT_RGB: [u8; 3] = [0x14, 0x17, 0x1c];
const WHITE_RGB: [u8; 3] = [0xff, 0xff, 0xff];
const NONE_RGB: [u8; 3] = [0x8b, 0x94, 0x9e];

pub fn parse_hex_rgb(hex: &str) -> [u8; 3] {
    let h = hex.trim().trim_start_matches('#');
    if h.len() == 6
        && let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&h[0..2], 16),
            u8::from_str_radix(&h[2..4], 16),
            u8::from_str_radix(&h[4..6], 16),
        )
    {
        return [r, g, b];
    }
    [0xe6, 0xe9, 0xee]
}

/// Renders one `n × n` straight-RGBA taskbar icon matching `draw.py:render_tray`.
pub fn render_tray_icon(text: &str, lvl: &str, color_hex: &str, n: u32) -> Image<'static> {
    let n = n.max(16) as usize;
    let mut canvas = vec![0u8; n * n * 4];

    let text_rgb = match lvl {
        "amber" => {
            draw_rounded_badge(&mut canvas, n, AMBER_RGB);
            AMBER_TEXT_RGB
        }
        "red" => {
            draw_rounded_badge(&mut canvas, n, RED_RGB);
            WHITE_RGB
        }
        "none" => NONE_RGB,
        _ => parse_hex_rgb(color_hex),
    };

    let char_count = text.chars().count().max(2);
    let ref_text = "8".repeat(char_count);
    let face = if char_count == 2 {
        "Bahnschrift SemiCondensed"
    } else {
        "Bahnschrift Condensed"
    };
    let room_w = if matches!(lvl, "amber" | "red") {
        n.saturating_sub(2)
    } else {
        n
    };
    let room_h = ((n as f32) * 0.84).round() as usize;

    // Find the biggest Bahnschrift size whose visible ink fits `room_w × room_h`.
    let mut best_px = (n / 2).max(8) as i32;
    for px in (6..=(n * 2) as i32).rev() {
        let (w, h) = measure_ink_bbox(&ref_text, face, px);
        if w > 0 && w <= room_w && h <= room_h {
            best_px = px;
            break;
        }
    }

    if let Some((iw, ih, alpha)) = rasterize_ink_cropped(text, face, best_px) {
        let ox = (n.saturating_sub(iw) + 1) / 2;
        let oy = (n.saturating_sub(ih) + 1) / 2;
        for y in 0..ih {
            let dy = oy + y;
            if dy >= n {
                continue;
            }
            for x in 0..iw {
                let dx = ox + x;
                if dx >= n {
                    continue;
                }
                let sa = alpha[y * iw + x] as f32 / 255.0;
                if sa <= 0.0 {
                    continue;
                }
                let idx = (dy * n + dx) * 4;
                let da = canvas[idx + 3] as f32 / 255.0;
                let out_a = sa + da * (1.0 - sa);
                if out_a > 0.0 {
                    for c in 0..3 {
                        let sc = text_rgb[c] as f32;
                        let dc = canvas[idx + c] as f32;
                        let v = (sc * sa + dc * da * (1.0 - sa)) / out_a;
                        canvas[idx + c] = v.round().clamp(0.0, 255.0) as u8;
                    }
                    canvas[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }

    Image::new_owned(canvas, n as u32, n as u32)
}

/// 4× supersampled smooth rounded-rectangle badge fill.
fn draw_rounded_badge(dst: &mut [u8], n: usize, rgb: [u8; 3]) {
    let ss = 4usize;
    let nf = n as f32;
    let radius = nf * 0.20;
    let inner = nf - radius;
    for y in 0..n {
        for x in 0..n {
            let mut hits = 0u32;
            for sy in 0..ss {
                let py = y as f32 + (sy as f32 + 0.5) / ss as f32;
                for sx in 0..ss {
                    let px = x as f32 + (sx as f32 + 0.5) / ss as f32;
                    let dx = if px < radius {
                        radius - px
                    } else if px > inner {
                        px - inner
                    } else {
                        0.0
                    };
                    let dy = if py < radius {
                        radius - py
                    } else if py > inner {
                        py - inner
                    } else {
                        0.0
                    };
                    if dx * dx + dy * dy <= radius * radius {
                        hits += 1;
                    }
                }
            }
            if hits > 0 {
                let a = ((hits as f32 / (ss * ss) as f32) * 255.0).round() as u8;
                let idx = (y * n + x) * 4;
                dst[idx..idx + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], a]);
            }
        }
    }
}

fn measure_ink_bbox(text: &str, face: &str, height_px: i32) -> (usize, usize) {
    rasterize_ink_cropped(text, face, height_px)
        .map(|(w, h, _)| (w, h))
        .unwrap_or((0, 0))
}

/// Renders white text on black using Windows GDI at `height_px` and crops to visible ink pixels.
fn rasterize_ink_cropped(text: &str, face: &str, height_px: i32) -> Option<(usize, usize, Vec<u8>)> {
    let w_text = wide(text);
    let w_face = wide(face);
    let w_len = (w_text.len() - 1) as i32;

    unsafe {
        let hdc = CreateCompatibleDC(ptr::null_mut());
        if hdc.is_null() {
            return None;
        }
        let hfont = CreateFontW(
            -height_px,
            0,
            0,
            0,
            FW_BOLD as i32,
            0,
            0,
            0,
            0,
            OUT_TT_PRECIS as u32,
            0,
            ANTIALIASED_QUALITY as u32,
            0,
            w_face.as_ptr(),
        );
        if hfont.is_null() {
            DeleteDC(hdc);
            return None;
        }
        let old_font = SelectObject(hdc, hfont as _);

        let mut rc = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        DrawTextW(
            hdc,
            w_text.as_ptr(),
            w_len,
            &mut rc,
            DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
        );
        let pad = (height_px.max(8) / 2) as usize;
        let bw = (rc.right - rc.left).max(1) as usize + pad * 2;
        let bh = (rc.bottom - rc.top).max(1) as usize + pad * 2;

        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = bw as i32;
        bmi.bmiHeader.biHeight = -(bh as i32); // top-down DIB
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        let mut bits: *mut std::ffi::c_void = ptr::null_mut();
        let hbmp = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
        if hbmp.is_null() || bits.is_null() {
            SelectObject(hdc, old_font);
            DeleteObject(hfont as _);
            DeleteDC(hdc);
            return None;
        }
        let old_bmp = SelectObject(hdc, hbmp as _);

        // Zero-fill black background
        let buf = std::slice::from_raw_parts_mut(bits.cast::<u8>(), bw * bh * 4);
        buf.fill(0);

        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, 0x00FF_FFFF); // pure white
        let mut draw_rc = RECT {
            left: pad as i32,
            top: pad as i32,
            right: (bw - pad) as i32,
            bottom: (bh - pad) as i32,
        };
        DrawTextW(
            hdc,
            w_text.as_ptr(),
            w_len,
            &mut draw_rc,
            DT_SINGLELINE | DT_NOPREFIX | DT_NOCLIP,
        );

        // Find tight bounding box of non-zero grayscale ink
        let mut min_x = bw;
        let mut min_y = bh;
        let mut max_x = 0usize;
        let mut max_y = 0usize;
        for y in 0..bh {
            for x in 0..bw {
                let idx = (y * bw + x) * 4;
                // GDI anti-aliased white text writes equal B, G, R luminance
                let lum = buf[idx].max(buf[idx + 1]).max(buf[idx + 2]);
                if lum > 8 {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
            }
        }

        let result = if min_x <= max_x && min_y <= max_y {
            let cw = max_x - min_x + 1;
            let ch = max_y - min_y + 1;
            let mut alpha = vec![0u8; cw * ch];
            for y in 0..ch {
                for x in 0..cw {
                    let idx = ((min_y + y) * bw + (min_x + x)) * 4;
                    alpha[y * cw + x] = buf[idx].max(buf[idx + 1]).max(buf[idx + 2]);
                }
            }
            Some((cw, ch, alpha))
        } else {
            None
        };

        SelectObject(hdc, old_bmp);
        SelectObject(hdc, old_font);
        DeleteObject(hbmp as _);
        DeleteObject(hfont as _);
        DeleteDC(hdc);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_non_empty_tray_icons() {
        for (txt, lvl) in [("94", "ok"), ("100", "ok"), ("18", "amber"), ("5", "red"), ("–", "none")] {
            let im = render_tray_icon(txt, lvl, "#d97757", 24);
            assert_eq!(im.width(), 24);
            assert_eq!(im.height(), 24);
            let non_zero = im.rgba().chunks_exact(4).filter(|p| p[3] > 0).count();
            assert!(non_zero > 20, "icon for {txt}/{lvl} had too few pixels ({non_zero})");
        }
    }
}
