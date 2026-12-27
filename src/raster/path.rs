//! Paths and an anti-aliased coverage rasterizer (signed-area accumulation, non-zero winding).
use crate::math;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pt {
    pub x: f32,
    pub y: f32,
}

pub const fn pt(x: f32, y: f32) -> Pt {
    Pt { x, y }
}

/// Affine transform in CSS `matrix(a, b, c, d, e, f)` order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mat(pub [f32; 6]);

impl Mat {
    pub const IDENTITY: Mat = Mat([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    pub fn apply(&self, p: Pt) -> Pt {
        let m = &self.0;
        pt(m[0] * p.x + m[2] * p.y + m[4], m[1] * p.x + m[3] * p.y + m[5])
    }
    /// `self * other`: apply `other` first, then `self`.
    pub fn then(&self, other: &Mat) -> Mat {
        let (a, b) = (&self.0, &other.0);
        Mat([
            a[0] * b[0] + a[2] * b[1],
            a[1] * b[0] + a[3] * b[1],
            a[0] * b[2] + a[2] * b[3],
            a[1] * b[2] + a[3] * b[3],
            a[0] * b[4] + a[2] * b[5] + a[4],
            a[1] * b[4] + a[3] * b[5] + a[5],
        ])
    }
    pub fn translate(x: f32, y: f32) -> Mat {
        Mat([1.0, 0.0, 0.0, 1.0, x, y])
    }
    pub fn is_translate(&self) -> bool {
        let m = &self.0;
        m[0] == 1.0 && m[1] == 0.0 && m[2] == 0.0 && m[3] == 1.0
    }
    pub fn invert(&self) -> Option<Mat> {
        let m = &self.0;
        let det = m[0] * m[3] - m[1] * m[2];
        if det.abs() < 1e-12 {
            return None;
        }
        let id = 1.0 / det;
        Some(Mat([
            m[3] * id,
            -m[1] * id,
            -m[2] * id,
            m[0] * id,
            (m[2] * m[5] - m[3] * m[4]) * id,
            (m[1] * m[4] - m[0] * m[5]) * id,
        ]))
    }
    /// Largest scale factor (for flattening tolerance).
    pub fn scale(&self) -> f32 {
        let m = &self.0;
        let sx = math::sqrt32(m[0] * m[0] + m[1] * m[1]);
        let sy = math::sqrt32(m[2] * m[2] + m[3] * m[3]);
        sx.max(sy).max(1e-3)
    }
}

/// A set of closed polygons (curves are flattened as they are added).
#[derive(Clone, Debug, Default)]
pub struct Path {
    pub contours: Vec<Vec<Pt>>,
    /// Flattening tolerance in path units.
    pub tolerance: f32,
}

impl Path {
    pub fn new() -> Path {
        Path { contours: Vec::new(), tolerance: 0.2 }
    }
    pub fn with_tolerance(t: f32) -> Path {
        Path { contours: Vec::new(), tolerance: t.max(0.01) }
    }
    pub fn move_to(&mut self, p: Pt) {
        self.contours.push(alloc::vec![p]);
    }
    pub fn line_to(&mut self, p: Pt) {
        match self.contours.last_mut() {
            Some(c) => c.push(p),
            None => self.contours.push(alloc::vec![p]),
        }
    }
    fn last(&self) -> Pt {
        self.contours.last().and_then(|c| c.last().copied()).unwrap_or(pt(0.0, 0.0))
    }
    pub fn quad_to(&mut self, c: Pt, p: Pt) {
        let p0 = self.last();
        let dd = ((p0.x - 2.0 * c.x + p.x).abs() + (p0.y - 2.0 * c.y + p.y).abs()).max(0.0);
        let n = (math::ceil32(math::sqrt32(dd / (8.0 * self.tolerance))) as usize).clamp(1, 64);
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let mt = 1.0 - t;
            self.line_to(pt(mt * mt * p0.x + 2.0 * mt * t * c.x + t * t * p.x, mt * mt * p0.y + 2.0 * mt * t * c.y + t * t * p.y));
        }
    }
    pub fn cubic_to(&mut self, c1: Pt, c2: Pt, p: Pt) {
        let p0 = self.last();
        let dd = (p0.x - 2.0 * c1.x + c2.x).abs().max((c1.x - 2.0 * c2.x + p.x).abs()) + (p0.y - 2.0 * c1.y + c2.y).abs().max((c1.y - 2.0 * c2.y + p.y).abs());
        let n = (math::ceil32(math::sqrt32(dd * 0.75 / self.tolerance)) as usize).clamp(1, 96);
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let mt = 1.0 - t;
            let a = mt * mt * mt;
            let b = 3.0 * mt * mt * t;
            let c = 3.0 * mt * t * t;
            let d = t * t * t;
            self.line_to(pt(a * p0.x + b * c1.x + c * c2.x + d * p.x, a * p0.y + b * c1.y + c * c2.y + d * p.y));
        }
    }
    /// Elliptical arc around `center` from angle `a0` to `a1` (radians, y down).
    pub fn arc(&mut self, center: Pt, rx: f32, ry: f32, a0: f32, a1: f32) {
        let r = rx.max(ry).max(0.01);
        let step = 2.0 * math::acos((1.0 - (self.tolerance * 0.2 / r).min(1.0)) as f64) as f32;
        let n = (math::ceil32((a1 - a0).abs() / step.max(0.05)) as usize).clamp(1, 128);
        for i in 0..=n {
            let a = a0 + (a1 - a0) * i as f32 / n as f32;
            self.line_to(pt(center.x + rx * math::cos(a as f64) as f32, center.y + ry * math::sin(a as f64) as f32));
        }
    }
    pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Path {
        let mut p = Path::new();
        p.move_to(pt(x, y));
        p.line_to(pt(x + w, y));
        p.line_to(pt(x + w, y + h));
        p.line_to(pt(x, y + h));
        p
    }
    /// Rectangle with per-corner elliptical radii `[tl, tr, br, bl]` as (rx, ry); clockwise.
    pub fn rounded_rect(x: f32, y: f32, w: f32, h: f32, radii: [(f32, f32); 4]) -> Path {
        let mut p = Path::new();
        p.push_rounded_rect(x, y, w, h, radii, false);
        p
    }
    pub fn push_rounded_rect(&mut self, x: f32, y: f32, w: f32, h: f32, radii: [(f32, f32); 4], reverse: bool) {
        let radii = clamp_radii(w, h, radii);
        let [tl, tr, br, bl] = radii;
        let hp = core::f32::consts::FRAC_PI_2;
        let pi = core::f32::consts::PI;
        let mut c = Path::with_tolerance(self.tolerance);
        c.move_to(pt(x + tl.0, y));
        c.line_to(pt(x + w - tr.0, y));
        if tr.0 > 0.0 && tr.1 > 0.0 {
            c.arc(pt(x + w - tr.0, y + tr.1), tr.0, tr.1, -hp, 0.0);
        }
        c.line_to(pt(x + w, y + h - br.1));
        if br.0 > 0.0 && br.1 > 0.0 {
            c.arc(pt(x + w - br.0, y + h - br.1), br.0, br.1, 0.0, hp);
        }
        c.line_to(pt(x + bl.0, y + h));
        if bl.0 > 0.0 && bl.1 > 0.0 {
            c.arc(pt(x + bl.0, y + h - bl.1), bl.0, bl.1, hp, pi);
        }
        c.line_to(pt(x, y + tl.1));
        if tl.0 > 0.0 && tl.1 > 0.0 {
            c.arc(pt(x + tl.0, y + tl.1), tl.0, tl.1, pi, pi + hp);
        }
        let mut pts = c.contours.pop().unwrap_or_default();
        if reverse {
            pts.reverse();
        }
        self.contours.push(pts);
    }
    pub fn transform(&mut self, m: &Mat) {
        for c in &mut self.contours {
            for p in c.iter_mut() {
                *p = m.apply(*p);
            }
        }
    }
    pub fn bounds(&self) -> Option<(f32, f32, f32, f32)> {
        let mut b: Option<(f32, f32, f32, f32)> = None;
        for p in self.contours.iter().flatten() {
            b = Some(match b {
                None => (p.x, p.y, p.x, p.y),
                Some((x0, y0, x1, y1)) => (x0.min(p.x), y0.min(p.y), x1.max(p.x), y1.max(p.y)),
            });
        }
        b
    }
}

/// CSS corner-radius clamping: scale all radii down when adjacent ones overlap.
pub fn clamp_radii(w: f32, h: f32, radii: [(f32, f32); 4]) -> [(f32, f32); 4] {
    let [tl, tr, br, bl] = radii;
    let mut f: f32 = 1.0;
    for (sum, len) in [(tl.0 + tr.0, w), (bl.0 + br.0, w), (tl.1 + bl.1, h), (tr.1 + br.1, h)] {
        if sum > len && sum > 0.0 {
            f = f.min(len / sum);
        }
    }
    radii.map(|(x, y)| ((x * f).max(0.0), (y * f).max(0.0)))
}

/// Integer pixel rectangle `[x0, x1) x [y0, y1)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl IRect {
    pub fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }
    pub fn intersect(&self, o: &IRect) -> IRect {
        IRect { x0: self.x0.max(o.x0), y0: self.y0.max(o.y0), x1: self.x1.min(o.x1), y1: self.y1.min(o.y1) }
    }
    pub fn width(&self) -> usize {
        (self.x1 - self.x0).max(0) as usize
    }
    pub fn height(&self) -> usize {
        (self.y1 - self.y0).max(0) as usize
    }
    pub fn from_bounds(b: (f32, f32, f32, f32)) -> IRect {
        IRect { x0: math::floor32(b.0) as i32, y0: math::floor32(b.1) as i32, x1: math::ceil32(b.2) as i32 + 1, y1: math::ceil32(b.3) as i32 + 1 }
    }
}

/// An 8-bit coverage mask over `area`.
#[derive(Clone, Debug)]
pub struct Mask {
    pub area: IRect,
    pub data: Vec<u8>,
}

impl Mask {
    pub fn get(&self, x: i32, y: i32) -> u8 {
        if x < self.area.x0 || y < self.area.y0 || x >= self.area.x1 || y >= self.area.y1 {
            return 0;
        }
        self.data[(y - self.area.y0) as usize * self.area.width() + (x - self.area.x0) as usize]
    }
    pub fn full(area: IRect) -> Mask {
        Mask { area, data: alloc::vec![255; area.width() * area.height()] }
    }
}

/// Rasterize `path` (device coordinates) into a coverage mask limited to `limit`.
/// `even_odd` selects the even-odd fill rule (approximated from the accumulated winding).
pub fn fill_mask(path: &Path, limit: IRect) -> Option<Mask> {
    fill_mask_rule(path, limit, false)
}

/// [`fill_mask`] with a choice of fill rule.
pub fn fill_mask_rule(path: &Path, limit: IRect, even_odd: bool) -> Option<Mask> {
    let area = IRect::from_bounds(path.bounds()?).intersect(&limit);
    if area.is_empty() {
        return None;
    }
    let (w, h) = (area.width(), area.height());
    let stride = w + 2;
    let mut acc = alloc::vec![0f32; stride * h];
    let (ox, oy) = (area.x0 as f32, area.y0 as f32);
    for c in &path.contours {
        if c.len() < 2 {
            continue;
        }
        for i in 0..c.len() {
            let a = c[i];
            let b = c[(i + 1) % c.len()];
            line(&mut acc, stride, w, h, pt(a.x - ox, a.y - oy), pt(b.x - ox, b.y - oy));
        }
    }
    let mut data = alloc::vec![0u8; w * h];
    for y in 0..h {
        let mut sum = 0.0f32;
        let row = &acc[y * stride..y * stride + stride];
        let out = &mut data[y * w..y * w + w];
        for x in 0..w {
            sum += row[x];
            let v = if even_odd {
                // the accumulated value is the winding number inside shapes; fold it for parity
                let w = sum.abs() % 2.0;
                if w > 1.0 { 2.0 - w } else { w }
            } else {
                sum.abs().min(1.0)
            };
            out[x] = (v * 255.0 + 0.5) as u8;
        }
    }
    Some(Mask { area, data })
}

fn line(acc: &mut [f32], stride: usize, w: usize, h: usize, p0: Pt, p1: Pt) {
    if (p0.y - p1.y).abs() <= f32::EPSILON || !p0.x.is_finite() || !p1.x.is_finite() || !p0.y.is_finite() || !p1.y.is_finite() {
        return;
    }
    let (dir, p0, p1) = if p0.y < p1.y { (1.0f32, p0, p1) } else { (-1.0f32, p1, p0) };
    if p1.y <= 0.0 || p0.y >= h as f32 {
        return;
    }
    let dxdy = (p1.x - p0.x) / (p1.y - p0.y);
    let mut x = p0.x;
    let ystart = if p0.y < 0.0 {
        x -= p0.y * dxdy;
        0usize
    } else {
        p0.y as usize
    };
    let yend = (math::ceil32(p1.y) as usize).min(h);
    let maxx = w as f32;
    for y in ystart..yend {
        let ls = y * stride;
        let dy = ((y + 1) as f32).min(p1.y) - (y as f32).max(p0.y);
        let xnext = x + dxdy * dy;
        let d = dy * dir;
        let (mut x0, mut x1) = if x < xnext { (x, xnext) } else { (xnext, x) };
        x0 = x0.clamp(0.0, maxx);
        x1 = x1.clamp(0.0, maxx);
        let x0f = math::floor32(x0);
        let x0i = x0f as usize;
        let x1c = math::ceil32(x1);
        let x1i = x1c as usize;
        if x1i <= x0i + 1 {
            let xmf = 0.5 * (x0 + x1) - x0f;
            acc[ls + x0i] += d - d * xmf;
            acc[ls + x0i + 1] += d * xmf;
        } else {
            let s = 1.0 / (x1 - x0);
            let x0fr = x0 - x0f;
            let a0 = 0.5 * s * (1.0 - x0fr) * (1.0 - x0fr);
            let x1fr = x1 - x1c + 1.0;
            let am = 0.5 * s * x1fr * x1fr;
            acc[ls + x0i] += d * a0;
            if x1i == x0i + 2 {
                acc[ls + x0i + 1] += d * (1.0 - a0 - am);
            } else {
                let a1 = s * (1.5 - x0fr);
                acc[ls + x0i + 1] += d * (a1 - a0);
                for xi in x0i + 2..x1i - 1 {
                    acc[ls + xi] += d * s;
                }
                let a2 = a1 + (x1i - x0i - 3) as f32 * s;
                acc[ls + x1i - 1] += d * (1.0 - a2 - am);
            }
            acc[ls + x1i] += d * am;
        }
        x = xnext;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_coverage_is_exact_on_pixel_grid() {
        let m = fill_mask(&Path::rect(2.0, 2.0, 4.0, 3.0), IRect { x0: 0, y0: 0, x1: 10, y1: 10 }).unwrap();
        assert_eq!(m.get(2, 2), 255);
        assert_eq!(m.get(5, 4), 255);
        assert_eq!(m.get(6, 4), 0);
        assert_eq!(m.get(1, 2), 0);
        assert_eq!(m.get(3, 5), 0);
    }

    #[test]
    fn half_pixel_edges_are_half_covered() {
        let m = fill_mask(&Path::rect(1.5, 0.0, 2.0, 2.0), IRect { x0: 0, y0: 0, x1: 10, y1: 10 }).unwrap();
        assert!((m.get(1, 0) as i32 - 128).abs() <= 1);
        assert_eq!(m.get(2, 0), 255);
        assert!((m.get(3, 0) as i32 - 128).abs() <= 1);
    }

    #[test]
    fn circle_area_matches() {
        let mut p = Path::new();
        p.arc(pt(20.0, 20.0), 10.0, 10.0, 0.0, 2.0 * core::f32::consts::PI);
        let m = fill_mask(&p, IRect { x0: 0, y0: 0, x1: 40, y1: 40 }).unwrap();
        let area: f32 = m.data.iter().map(|&v| v as f32 / 255.0).sum();
        assert!((area - 314.159).abs() < 3.0, "{area}");
    }
}
