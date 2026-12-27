//! Gaussian blur of coverage masks, approximated by three box blurs per axis.
use super::path::{IRect, Mask};
use crate::math;
use alloc::vec::Vec;

/// Box sizes whose three passes approximate a Gaussian of `sigma` (W3C filter effects).
fn boxes(sigma: f32) -> [usize; 3] {
    let d = math::floor32(sigma * 3.0 * math::sqrt32(2.0 * core::f32::consts::PI) / 4.0 + 0.5).max(1.0) as usize;
    [d, d, d]
}

/// Blur a mask; the result grows by three sigmas on every side.
pub fn blur(m: &Mask, sigma: f32) -> Mask {
    if sigma <= 0.25 {
        return m.clone();
    }
    let pad = math::ceil32(sigma * 3.0) as i32 + 1;
    let area = IRect { x0: m.area.x0 - pad, y0: m.area.y0 - pad, x1: m.area.x1 + pad, y1: m.area.y1 + pad };
    let (w, h) = (area.width(), area.height());
    let mut buf: Vec<f32> = alloc::vec![0.0; w * h];
    for y in 0..m.area.height() {
        for x in 0..m.area.width() {
            buf[(y + pad as usize) * w + x + pad as usize] = m.data[y * m.area.width() + x] as f32;
        }
    }
    let mut tmp = alloc::vec![0.0f32; w.max(h)];
    for d in boxes(sigma) {
        // horizontal
        for y in 0..h {
            box_pass(&mut buf[y * w..y * w + w], &mut tmp[..w], d);
        }
        // vertical
        let mut col = alloc::vec![0.0f32; h];
        for x in 0..w {
            for y in 0..h {
                col[y] = buf[y * w + x];
            }
            box_pass(&mut col, &mut tmp[..h], d);
            for y in 0..h {
                buf[y * w + x] = col[y];
            }
        }
    }
    Mask { area, data: buf.iter().map(|&v| (v + 0.5).clamp(0.0, 255.0) as u8).collect() }
}

/// One centered box blur of width `d` (odd widths are centered, even ones lean left as in the spec).
fn box_pass(line: &mut [f32], tmp: &mut [f32], d: usize) {
    let n = line.len();
    let (left, right) = if d % 2 == 1 { (d / 2, d / 2) } else { (d / 2, d / 2 - 1) };
    let inv = 1.0 / d as f32;
    let mut sum = 0.0f32;
    // running window [i - left, i + right]
    for k in 0..=right.min(n.saturating_sub(1)) {
        sum += line[k];
    }
    for i in 0..n {
        tmp[i] = sum * inv;
        let add = i + right + 1;
        if add < n {
            sum += line[add];
        }
        if i >= left {
            sum -= line[i - left];
        }
    }
    line.copy_from_slice(&tmp[..n]);
}
