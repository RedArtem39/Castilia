//! Software rasterizer: paints a [`DisplayList`] into an RGBA pixel buffer.
//!
//! This is the engine's own output path (no SVG, no host graphics API): anti-aliased paths,
//! rounded rectangles, borders, gradients, blurred shadows, clips, affine transforms, images and
//! text. Glyph outlines and shaping come from the host through [`GlyphSource`] (the engine has no
//! font parser); PNG and GIF images are decoded here, other formats through [`ImageSource`].
//!
//! Pixels are premultiplied `0xAARRGGBB` in a [`Pixmap`]; [`Pixmap::to_rgba8`] converts for
//! window systems and encoders.
pub mod blur;
pub mod decode;
pub mod encode;
pub mod path;
pub mod svg;

use crate::layout::{Command, DisplayList, Font, FontMetrics, Rect};
use crate::math;
use alloc::{collections::BTreeMap, rc::Rc, vec::Vec};
use core::cell::RefCell;
pub use decode::Image;
use path::{IRect, Mask, Mat, Path, Pt, pt};

/// One positioned glyph of a shaped run.
#[derive(Clone, Copy, Debug)]
pub struct Glyph {
    /// Host-defined face id (stable for the life of the [`GlyphSource`]).
    pub face: u32,
    pub id: u16,
    /// Pen position from the start of the run, in px.
    pub x: f32,
    /// The face lacks the requested weight: embolden the outline (like browsers do).
    pub synthetic_bold: bool,
    /// The face lacks an italic: slant the outline.
    pub synthetic_italic: bool,
}

/// Text shaping and glyph outlines, supplied by the host.
pub trait GlyphSource {
    /// Glyphs for `text` drawn in `font` (fallback faces included), with `letter_spacing` applied.
    fn shape(&self, text: &str, font: &Font, letter_spacing: f32) -> Vec<Glyph>;
    /// Append the outline of `glyph` at `size` px to `path`: origin on the baseline, y down.
    fn outline(&self, face: u32, glyph: u16, size: f32, path: &mut Path) -> bool;
    /// (offset below the baseline, thickness) of the underline, in px.
    fn underline(&self, font: &Font) -> (f32, f32) {
        (font.size * 0.11, (font.size / 14.0).max(1.0))
    }
}

/// Decoded images for `Command::Image` sources, supplied by the host (it owns the network).
pub trait ImageSource {
    fn image(&self, src: &str) -> Option<Rc<Image>>;
    /// SVG images are drawn as vectors at the size they are painted.
    fn vector(&self, _src: &str) -> Option<Rc<svg::Svg>> {
        None
    }
}

/// No images.
pub struct NoImages;
impl ImageSource for NoImages {
    fn image(&self, _src: &str) -> Option<Rc<Image>> {
        None
    }
}

/// Encoded image bytes keyed by source URL, decoded on first use (PNG/GIF built in).
#[derive(Default)]
pub struct ImageCache {
    pub bytes: BTreeMap<alloc::string::String, Vec<u8>>,
    decoded: RefCell<BTreeMap<alloc::string::String, Option<Rc<Image>>>>,
    vectors: RefCell<BTreeMap<alloc::string::String, Option<Rc<svg::Svg>>>>,
    /// Decoder for formats the engine does not know (JPEG, WebP, ...).
    pub fallback: Option<fn(&[u8]) -> Option<Image>>,
}

fn is_svg(src: &str, bytes: &[u8]) -> bool {
    if src.get(..19).is_some_and(|p| p.eq_ignore_ascii_case("data:image/svg+xml;")) || src.get(..19).is_some_and(|p| p.eq_ignore_ascii_case("data:image/svg+xml,")) {
        return true;
    }
    let head = &bytes[..bytes.len().min(512)];
    let t = core::str::from_utf8(head).unwrap_or("").trim_start_matches('\u{feff}').trim_start();
    t.starts_with("<svg") || (t.starts_with("<?xml") && t.contains("<svg")) || (t.starts_with("<!") && t.contains("<svg"))
}

impl ImageSource for ImageCache {
    fn vector(&self, src: &str) -> Option<Rc<svg::Svg>> {
        if let Some(v) = self.vectors.borrow().get(src) {
            return v.clone();
        }
        let bytes = if src.starts_with("data:") { crate::image::decode_data_url(src) } else { self.bytes.get(src).cloned() };
        let v = bytes.filter(|b| is_svg(src, b)).and_then(|b| svg::Svg::parse(&b)).map(Rc::new);
        self.vectors.borrow_mut().insert(src.into(), v.clone());
        v
    }

    fn image(&self, src: &str) -> Option<Rc<Image>> {
        if let Some(i) = self.decoded.borrow().get(src) {
            return i.clone();
        }
        let bytes = if src.starts_with("data:") { crate::image::decode_data_url(src) } else { self.bytes.get(src).cloned() };
        let img = bytes.and_then(|b| decode::decode(&b).or_else(|| self.fallback.and_then(|f| f(&b)))).map(Rc::new);
        self.decoded.borrow_mut().insert(src.into(), img.clone());
        img
    }
}

/// A premultiplied ARGB pixel buffer.
#[derive(Clone, Debug)]
pub struct Pixmap {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u32>,
}

impl Pixmap {
    pub fn new(width: usize, height: usize) -> Pixmap {
        Pixmap { width, height, pixels: alloc::vec![0; width * height] }
    }
    pub fn fill(&mut self, color: u32) {
        let c = premul(color);
        self.pixels.iter_mut().for_each(|p| *p = c);
    }
    /// Straight-alpha RGBA bytes (what PNG encoders and most window APIs take).
    pub fn to_rgba8(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pixels.len() * 4);
        for &p in &self.pixels {
            let a = p >> 24;
            let un = |c: u32| if a == 0 { 0 } else if a == 255 { c as u8 } else { ((c * 255 + a / 2) / a).min(255) as u8 };
            out.extend_from_slice(&[un((p >> 16) & 255), un((p >> 8) & 255), un(p & 255), a as u8]);
        }
        out
    }
    /// Opaque BGRX words (`0x00RRGGBB` little-endian), the layout of X11 and Win32 DIBs, composited on white.
    pub fn to_bgrx(&self) -> Vec<u32> {
        self.pixels.iter().map(|&p| over(p, 0xffff_ffff) & 0x00ff_ffff).collect()
    }
}

/// Rasterized glyph masks, reused across frames.
#[derive(Default)]
pub struct GlyphCache {
    masks: BTreeMap<(u32, u16, u32, u8, u8), Option<Rc<Mask>>>,
    /// Finished box-shadow masks at the origin, by geometry (blurring is the slow part).
    shadows: BTreeMap<[u32; 10], Rc<Mask>>,
}

impl GlyphCache {
    pub fn new() -> GlyphCache {
        GlyphCache::default()
    }
    pub fn len(&self) -> usize {
        self.masks.len()
    }
    pub fn clear(&mut self) {
        self.masks.clear();
    }
}

pub(crate) fn premul(c: u32) -> u32 {
    let a = c >> 24;
    if a == 255 {
        return c;
    }
    let m = |v: u32| (v * a + 127) / 255;
    a << 24 | m((c >> 16) & 255) << 16 | m((c >> 8) & 255) << 8 | m(c & 255)
}

/// `src` over `dst`, both premultiplied.
#[inline]
pub(crate) fn over(src: u32, dst: u32) -> u32 {
    let sa = src >> 24;
    if sa == 255 {
        return src;
    }
    if sa == 0 {
        return dst;
    }
    let inv = 255 - sa;
    let rb = ((dst & 0x00ff_00ff) * inv + 0x0080_0080) >> 8 & 0x00ff_00ff;
    let ag = ((dst >> 8 & 0x00ff_00ff) * inv + 0x0080_0080) >> 8 & 0x00ff_00ff;
    let d = rb | ag << 8;
    // per-channel add (no overflow: src <= alpha and dst scaled by 1 - alpha)
    let r = (src & 0x00ff_00ff) + (d & 0x00ff_00ff);
    let g = (src >> 8 & 0x00ff_00ff) + (d >> 8 & 0x00ff_00ff);
    (r.min(0x00ff_00ff) & 0x00ff_00ff) | ((g & 0x00ff_00ff) << 8)
}

/// Scale a premultiplied color by coverage `c` (0..=255).
#[inline]
pub(crate) fn scale(p: u32, c: u32) -> u32 {
    if c >= 255 {
        return p;
    }
    let rb = ((p & 0x00ff_00ff) * c + 0x0080_0080) >> 8 & 0x00ff_00ff;
    let ag = ((p >> 8 & 0x00ff_00ff) * c + 0x0080_0080) >> 8 & 0x00ff_00ff;
    rb | ag << 8
}

#[derive(Clone)]
struct Clip {
    bounds: IRect,
    mask: Option<Rc<Mask>>,
}

enum Frame {
    Clip,
    Transform(Mat),
}

/// Paints display lists. Keep one per view so glyph masks are cached between frames.
pub struct Painter<'a> {
    pub glyphs: &'a dyn GlyphSource,
    pub metrics: &'a dyn FontMetrics,
    pub images: &'a dyn ImageSource,
    pub cache: &'a mut GlyphCache,
}

struct State<'p> {
    px: &'p mut Pixmap,
    m: Mat,
    clips: Vec<Clip>,
    frames: Vec<Frame>,
}

impl State<'_> {
    fn clip(&self) -> &Clip {
        self.clips.last().unwrap()
    }
    /// Whether a box in user space (grown by `pad`) can touch the clip; always true under
    /// transforms other than translation.
    fn visible(&self, x: f32, y: f32, w: f32, h: f32, pad: f32) -> bool {
        if !self.m.is_translate() {
            return true;
        }
        let b = &self.clip().bounds;
        let (x0, y0) = (x + self.m.0[4] - pad, y + self.m.0[5] - pad);
        let (x1, y1) = (x0 + w + 2.0 * pad, y0 + h + 2.0 * pad);
        x1 >= b.x0 as f32 && y1 >= b.y0 as f32 && x0 <= b.x1 as f32 && y0 <= b.y1 as f32
    }
    /// Composite a solid color through `mask` (device space) and the current clip.
    fn blend_mask(&mut self, mask: &Mask, color: u32) {
        let c = premul(color);
        if c >> 24 == 0 {
            return;
        }
        let clip = self.clip().clone();
        let area = mask.area.intersect(&clip.bounds);
        if area.is_empty() {
            return;
        }
        let w = self.px.width;
        for y in area.y0..area.y1 {
            let mrow = (y - mask.area.y0) as usize * mask.area.width();
            for x in area.x0..area.x1 {
                let mut cov = mask.data[mrow + (x - mask.area.x0) as usize] as u32;
                if cov == 0 {
                    continue;
                }
                if let Some(cm) = &clip.mask {
                    cov = cov * cm.get(x, y) as u32 / 255;
                    if cov == 0 {
                        continue;
                    }
                }
                let d = &mut self.px.pixels[y as usize * w + x as usize];
                *d = over(scale(c, cov), *d);
            }
        }
    }
    /// Composite per-pixel colors from `shade` (premultiplied) through `mask`.
    fn blend_shaded(&mut self, mask: &Mask, mut shade: impl FnMut(f32, f32) -> u32) {
        let clip = self.clip().clone();
        let area = mask.area.intersect(&clip.bounds);
        let w = self.px.width;
        for y in area.y0..area.y1 {
            let mrow = (y - mask.area.y0) as usize * mask.area.width();
            for x in area.x0..area.x1 {
                let mut cov = mask.data[mrow + (x - mask.area.x0) as usize] as u32;
                if let Some(cm) = &clip.mask {
                    cov = cov * cm.get(x, y) as u32 / 255;
                }
                if cov == 0 {
                    continue;
                }
                let c = shade(x as f32 + 0.5, y as f32 + 0.5);
                let d = &mut self.px.pixels[y as usize * w + x as usize];
                *d = over(scale(c, cov), *d);
            }
        }
    }
    fn fill_path(&mut self, mut p: Path, color: u32) {
        p.transform(&self.m);
        if let Some(mask) = path::fill_mask(&p, self.clip().bounds) {
            self.blend_mask(&mask, color);
        }
    }
    fn mask_of(&self, mut p: Path) -> Option<Mask> {
        p.transform(&self.m);
        path::fill_mask(&p, self.clip().bounds)
    }
}

fn snap(r: &Rect) -> Rect {
    let (x0, y0, x1, y1) = (math::round32(r.x), math::round32(r.y), math::round32(r.x + r.width), math::round32(r.y + r.height));
    Rect { x: x0, y: y0, width: x1 - x0, height: y1 - y0 }
}

fn rrect(r: &Rect, radius: f32) -> Path {
    if radius <= 0.0 {
        Path::rect(r.x, r.y, r.width, r.height)
    } else {
        Path::rounded_rect(r.x, r.y, r.width, r.height, [(radius, radius); 4])
    }
}

impl<'a> Painter<'a> {
    /// Paint `list` into `px`. `offset` is subtracted from page coordinates (the scroll position),
    /// so `(0, 0)` paints the top of the page at the top of the buffer.
    pub fn paint(&mut self, list: &DisplayList, px: &mut Pixmap, offset: (f32, f32)) {
        let bg = if list.background >> 24 > 0 { list.background } else { 0xffff_ffff };
        px.fill(bg);
        self.paint_commands(&list.commands, px, Mat::translate(-offset.0, -offset.1));
    }

    /// Paint commands over the buffer's current contents with a base transform.
    pub fn paint_commands(&mut self, commands: &[Command], px: &mut Pixmap, base: Mat) {
        let full = IRect { x0: 0, y0: 0, x1: px.width as i32, y1: px.height as i32 };
        let mut st = State { px, m: base, clips: alloc::vec![Clip { bounds: full, mask: None }], frames: Vec::new() };
        for cmd in commands {
            self.command(&mut st, cmd);
        }
    }

    fn command(&mut self, st: &mut State, cmd: &Command) {
        // skip what cannot reach the clip (most of a long page)
        let seen = match cmd {
            Command::FillRect { rect, .. } | Command::Border { rect, .. } | Command::Image { rect, .. } | Command::Gradient { rect, .. } => st.visible(rect.x, rect.y, rect.width, rect.height, 2.0),
            Command::Shadow { rect, dx, dy, blur, spread, .. } => st.visible(rect.x + dx, rect.y + dy, rect.width, rect.height, blur * 3.0 + spread.abs() + 2.0),
            Command::Text { x, y, size, width, blur, text, .. } => st.visible(*x, *y, width.max(*size * text.chars().count() as f32), *size * 2.0, size + blur * 3.0 + 2.0),
            _ => true,
        };
        if !seen {
            return;
        }
        match cmd {
            Command::FillRect { rect, color, radius } => {
                let r = snap(rect);
                if r.width <= 0.0 || r.height <= 0.0 {
                    return;
                }
                let radius = radius.min(r.width / 2.0).min(r.height / 2.0);
                st.fill_path(rrect(&r, radius), *color);
            }
            Command::Border { rect, widths, colors, styles, radius } => {
                let r = snap(rect);
                let w = widths.map(|w| if w > 0.0 { math::round32(w).max(1.0) } else { 0.0 });
                self.border(st, &r, &w, colors, styles, *radius);
            }
            Command::Text { x, y, text, size, color, weight, italic, family, family_names, features, stretch, decoration, width, letter_spacing, blur, .. } => {
                let font = Font { size: *size, weight: *weight, italic: *italic, family: *family, names: family_names.clone(), features: features.clone(), stretch: *stretch };
                self.text(st, *x, *y, text, &font, *color, *decoration, *width, *letter_spacing, *blur);
            }
            Command::Image { rect, src, opacity, .. } => {
                if let Some(v) = self.images.vector(src) {
                    vector(st, rect, &v, *opacity);
                } else if let Some(img) = self.images.image(src) {
                    image(st, rect, &img, *opacity);
                }
            }
            Command::Gradient { rect, angle, radial, stops, radius } => gradient(st, rect, *angle, *radial, stops, *radius),
            Command::Shadow { rect, radius, dx, dy, blur, spread, color, inset } => shadow(st, &mut self.cache.shadows, rect, *radius, *dx, *dy, *blur, *spread, *color, *inset),
            Command::PushClip { rect, radius } => {
                let r = snap(rect);
                let cur = st.clip().clone();
                let next = if st.m.is_translate() && *radius <= 0.0 {
                    let (x0, y0) = (r.x + st.m.0[4], r.y + st.m.0[5]);
                    let b = IRect { x0: math::round32(x0) as i32, y0: math::round32(y0) as i32, x1: math::round32(x0 + r.width) as i32, y1: math::round32(y0 + r.height) as i32 };
                    Clip { bounds: cur.bounds.intersect(&b), mask: cur.mask.clone() }
                } else {
                    match st.mask_of(rrect(&r, radius.min(r.width / 2.0).min(r.height / 2.0))) {
                        Some(mut m) => {
                            if let Some(old) = &cur.mask {
                                for y in m.area.y0..m.area.y1 {
                                    for x in m.area.x0..m.area.x1 {
                                        let i = (y - m.area.y0) as usize * m.area.width() + (x - m.area.x0) as usize;
                                        m.data[i] = (m.data[i] as u32 * old.get(x, y) as u32 / 255) as u8;
                                    }
                                }
                            }
                            Clip { bounds: cur.bounds.intersect(&m.area), mask: Some(Rc::new(m)) }
                        }
                        None => Clip { bounds: IRect { x0: 0, y0: 0, x1: 0, y1: 0 }, mask: None },
                    }
                };
                st.clips.push(next);
                st.frames.push(Frame::Clip);
            }
            Command::Group { .. } | Command::EndGroup => {}
            Command::PopClip => {
                if matches!(st.frames.last(), Some(Frame::Clip)) {
                    st.frames.pop();
                    if st.clips.len() > 1 {
                        st.clips.pop();
                    }
                }
            }
            Command::PushTransform { m } => {
                st.frames.push(Frame::Transform(st.m));
                st.m = st.m.then(&Mat(*m));
            }
            Command::PopTransform => {
                if let Some(Frame::Transform(prev)) = st.frames.last() {
                    st.m = *prev;
                    st.frames.pop();
                }
            }
        }
    }

    fn border(&mut self, st: &mut State, r: &Rect, w: &[f32; 4], colors: &[u32; 4], styles: &[u8; 4], radius: f32) {
        if w.iter().all(|&x| x <= 0.0) || styles.iter().all(|&s| s == 0) {
            return;
        }
        // collapsed table borders can be wider than their box: grow the box to hold them
        let grown = Rect { x: r.x, y: r.y, width: r.width.max(w[1] + w[3]), height: r.height.max(w[0] + w[2]) };
        let r = &grown;
        let (x0, y0, x1, y1) = (r.x, r.y, r.x + r.width, r.y + r.height);
        let uniform = colors.iter().all(|c| *c == colors[0]) && styles.iter().all(|s| *s == styles[0]);
        // ring between the border edge and the padding edge
        let ring = |outer: f32, wd: [f32; 4]| -> Path {
            let mut p = Path::new();
            let rr = path::clamp_radii(r.width, r.height, [(outer, outer); 4]);
            let ir = [(rr[0].0 - wd[3], rr[0].1 - wd[0]), (rr[1].0 - wd[1], rr[1].1 - wd[0]), (rr[2].0 - wd[1], rr[2].1 - wd[2]), (rr[3].0 - wd[3], rr[3].1 - wd[2])].map(|(a, b): (f32, f32)| (a.max(0.0), b.max(0.0)));
            p.push_rounded_rect(x0, y0, r.width, r.height, rr, false);
            let (iw, ih) = (r.width - wd[1] - wd[3], r.height - wd[0] - wd[2]);
            if iw > 0.0 && ih > 0.0 {
                p.push_rounded_rect(x0 + wd[3], y0 + wd[0], iw, ih, ir, true);
            }
            p
        };
        // the region of each side: a trapezoid from the outer corners to the inner corners, extended
        let wedge = |i: usize| -> Path {
            let (ix0, iy0, ix1, iy1) = (x0 + w[3], y0 + w[0], x1 - w[1], y1 - w[2]);
            let pts = match i {
                0 => [pt(x0, y0), pt(x1, y0), pt(ix1, iy0), pt(ix0, iy0)],
                1 => [pt(x1, y0), pt(x1, y1), pt(ix1, iy1), pt(ix1, iy0)],
                2 => [pt(x1, y1), pt(x0, y1), pt(ix0, iy1), pt(ix1, iy1)],
                _ => [pt(x0, y1), pt(x0, y0), pt(ix0, iy0), pt(ix0, iy1)],
            };
            // push the inner points further inward so rounded inner edges stay inside the wedge
            let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
            let ext = |p: Pt, q: Pt| pt(p.x + (q.x - p.x) * 4.0, p.y + (q.y - p.y) * 4.0);
            let a = ext(pts[0], pts[3]);
            let b = ext(pts[1], pts[2]);
            let mut p = Path::new();
            p.move_to(pts[0]);
            p.line_to(pts[1]);
            p.line_to(pt(b.x.clamp(x0.min(cx), x1.max(cx)), b.y));
            p.line_to(pt(a.x, a.y));
            let _ = (cx, cy);
            p
        };
        let all_simple = styles.iter().zip(w).all(|(&s, &wd)| s == 1 || s == 0 || wd == 0.0);
        if uniform && all_simple && styles[0] == 1 {
            st.fill_path(ring(radius, *w), colors[0]);
            return;
        }
        for i in 0..4 {
            if w[i] <= 0.0 || styles[i] == 0 {
                continue;
            }
            match styles[i] {
                // double: two lines a third of the width each
                4 if w[i] >= 3.0 => {
                    let t = math::round32(w[i] / 3.0).max(1.0);
                    let outer = w.map(|x| if x >= 3.0 { math::round32(x / 3.0).max(1.0) } else { x });
                    let mut inner_r = *r;
                    let inset = w.map(|x| if x >= 3.0 { x - math::round32(x / 3.0).max(1.0) } else { 0.0 });
                    inner_r.x += inset[3];
                    inner_r.y += inset[0];
                    inner_r.width -= inset[1] + inset[3];
                    inner_r.height -= inset[0] + inset[2];
                    let _ = t;
                    self.side_through(st, ring(radius, outer), wedge(i), colors[i]);
                    let rr = (radius - inset[0]).max(0.0);
                    let p = {
                        let mut p = Path::new();
                        let rad = path::clamp_radii(inner_r.width, inner_r.height, [(rr, rr); 4]);
                        p.push_rounded_rect(inner_r.x, inner_r.y, inner_r.width, inner_r.height, rad, false);
                        let wd = outer;
                        let (iw, ih) = (inner_r.width - wd[1] - wd[3], inner_r.height - wd[0] - wd[2]);
                        if iw > 0.0 && ih > 0.0 {
                            let ir = rad.map(|(a, b)| ((a - wd[0]).max(0.0), (b - wd[0]).max(0.0)));
                            p.push_rounded_rect(inner_r.x + wd[3], inner_r.y + wd[0], iw, ih, ir, true);
                        }
                        p
                    };
                    self.side_through(st, p, wedge(i), colors[i]);
                }
                2 | 3 => self.dashed_side(st, r, w, i, colors[i], styles[i] == 3),
                _ => self.side_through(st, ring(radius, *w), wedge(i), colors[i]),
            }
        }
    }

    /// Fill `shape` restricted to `region`.
    fn side_through(&mut self, st: &mut State, shape: Path, region: Path, color: u32) {
        let (Some(mut a), Some(b)) = (st.mask_of(shape), st.mask_of(region)) else { return };
        for y in a.area.y0..a.area.y1 {
            for x in a.area.x0..a.area.x1 {
                let i = (y - a.area.y0) as usize * a.area.width() + (x - a.area.x0) as usize;
                a.data[i] = (a.data[i] as u32 * b.get(x, y) as u32 / 255) as u8;
            }
        }
        st.blend_mask(&a, color);
    }

    fn dashed_side(&mut self, st: &mut State, r: &Rect, w: &[f32; 4], i: usize, color: u32, dotted: bool) {
        let t = w[i];
        let (x0, y0, x1, y1) = (r.x, r.y, r.x + r.width, r.y + r.height);
        // the side runs between the corners; dashes are laid out so both ends get a full dash
        let (start, len, horizontal, fixed) = match i {
            0 => (x0, r.width, true, y0),
            1 => (y0, r.height, false, x1 - t),
            2 => (x0, r.width, true, y1 - t),
            _ => (y0, r.height, false, x0),
        };
        let mut p = Path::new();
        if dotted {
            let n = (math::floor32(len / (2.0 * t)).max(1.0)) as usize;
            let gap = if n > 1 { (len - t) / (n - 1) as f32 } else { 0.0 };
            for k in 0..n {
                let c = start + t / 2.0 + gap * k as f32;
                let (cx, cy) = if horizontal { (c, fixed + t / 2.0) } else { (fixed + t / 2.0, c) };
                p.move_to(pt(cx + t / 2.0, cy));
                p.arc(pt(cx, cy), t / 2.0, t / 2.0, 0.0, 2.0 * core::f32::consts::PI);
            }
        } else {
            let dash = 3.0 * t;
            let n = (math::floor32((len + dash) / (2.0 * dash)).max(1.0)) as usize;
            let gap = if n > 1 { (len - n as f32 * dash) / (n - 1) as f32 } else { 0.0 };
            for k in 0..n {
                let s = start + (dash + gap) * k as f32;
                let e = (s + dash).min(start + len);
                let (rx, ry, rw, rh) = if horizontal { (s, fixed, e - s, t) } else { (fixed, s, t, e - s) };
                p.contours.extend(Path::rect(rx, ry, rw, rh).contours);
            }
        }
        st.fill_path(p, color);
    }

    #[allow(clippy::too_many_arguments)]
    fn text(&mut self, st: &mut State, x: f32, y: f32, text: &str, font: &Font, color: u32, decoration: u8, width: f32, letter_spacing: f32, blur: f32) {
        if color >> 24 == 0 && blur <= 0.0 {
            return;
        }
        let ascent = self.metrics.ascent(font);
        let baseline = math::round32(y + ascent);
        let glyphs = self.glyphs.shape(text, font, letter_spacing);
        let translate = st.m.is_translate();
        let mut combined: Option<Path> = None;
        if blur > 0.0 || !translate {
            combined = Some(Path::with_tolerance(0.2 / st.m.scale()));
        }
        for g in &glyphs {
            let gx = x + g.x;
            if let Some(path) = combined.as_mut() {
                let mut p = Path::with_tolerance(0.2 / st.m.scale());
                if self.glyphs.outline(g.face, g.id, font.size, &mut p) {
                    fake_style(&mut p, g, font.size);
                    p.transform(&Mat::translate(gx, baseline));
                    path.contours.extend(p.contours);
                }
                continue;
            }
            let dx = gx + st.m.0[4];
            let dy = baseline + st.m.0[5];
            let ix = math::floor32(dx);
            let sub = ((dx - ix) * 4.0) as u8 & 3;
            let iy = math::round32(dy);
            let key = (g.face, g.id, font.size.to_bits(), sub, (g.synthetic_bold as u8) | (g.synthetic_italic as u8) << 1);
            let glyphs = self.glyphs;
            let mask = self
                .cache
                .masks
                .entry(key)
                .or_insert_with(|| {
                    let mut p = Path::with_tolerance(0.15);
                    if !glyphs.outline(g.face, g.id, font.size, &mut p) {
                        return None;
                    }
                    fake_style(&mut p, g, font.size);
                    p.transform(&Mat::translate(sub as f32 / 4.0, 0.0));
                    path::fill_mask(&p, IRect { x0: -4096, y0: -4096, x1: 4096, y1: 4096 }).map(Rc::new)
                })
                .clone();
            if let Some(m) = mask {
                let placed = Mask { area: IRect { x0: m.area.x0 + ix as i32, y0: m.area.y0 + iy as i32, x1: m.area.x1 + ix as i32, y1: m.area.y1 + iy as i32 }, data: m.data.clone() };
                st.blend_mask(&placed, color);
            }
        }
        if let Some(path) = combined {
            if blur > 0.0 {
                let mut p = path;
                p.transform(&st.m);
                let b = st.clip().bounds;
                let pad = math::ceil32(blur * 1.5) as i32 + 2;
                let limit = IRect { x0: b.x0 - pad, y0: b.y0 - pad, x1: b.x1 + pad, y1: b.y1 + pad };
                if let Some(m) = path::fill_mask(&p, limit) {
                    let m = blur::blur(&m, blur / 2.0);
                    st.blend_mask(&m, color);
                }
            } else {
                st.fill_path(path, color);
            }
        }
        if decoration != 0 && blur <= 0.0 {
            let w = if width > 0.0 { width } else { glyphs.last().map_or(0.0, |_| self.metrics.text_width_font(text, font)) };
            let (off, thick) = self.glyphs.underline(font);
            let thick = math::round32(thick).max(1.0);
            let mut lines = Vec::new();
            if decoration & 1 != 0 {
                lines.push(math::round32(baseline + off));
            }
            if decoration & 2 != 0 {
                lines.push(math::round32(baseline - ascent * 0.3));
            }
            if decoration & 4 != 0 {
                lines.push(math::round32(y));
            }
            for ly in lines {
                st.fill_path(Path::rect(math::round32(x), ly, math::round32(w), thick), color);
            }
        }
    }
}

/// Synthetic bold (a slightly widened outline) and synthetic italic (a 14 degree slant).
fn fake_style(p: &mut Path, g: &Glyph, size: f32) {
    if g.synthetic_italic {
        p.transform(&Mat([1.0, 0.0, -0.25, 1.0, 0.0, 0.0]));
    }
    if g.synthetic_bold {
        // offset a copy: cheap emboldening that keeps counters open at text sizes
        let d = (size / 24.0).clamp(0.5, 2.0);
        let mut copy = p.contours.clone();
        for c in &mut copy {
            for q in c.iter_mut() {
                q.x += d;
            }
        }
        p.contours.extend(copy);
    }
}

fn image(st: &mut State, rect: &Rect, img: &Image, opacity: f32) {
    if rect.width <= 0.0 || rect.height <= 0.0 || img.width == 0 || img.height == 0 {
        return;
    }
    let r = snap(rect);
    let Some(mask) = st.mask_of(Path::rect(r.x, r.y, r.width, r.height)) else { return };
    let Some(inv) = st.m.invert() else { return };
    let (sx, sy) = (img.width as f32 / r.width.max(1e-3), img.height as f32 / r.height.max(1e-3));
    let alpha = (opacity.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    let smooth = sx < 0.999 || sy < 0.999 || sx > 1.001 || sy > 1.001 || !st.m.is_translate();
    st.blend_shaded(&mask, |dx, dy| {
        let p = inv.apply(pt(dx, dy));
        let u = (p.x - r.x) * sx - 0.5;
        let v = (p.y - r.y) * sy - 0.5;
        let c = if smooth { sample_bilinear(img, u, v) } else { sample_nearest(img, u + 0.5, v + 0.5) };
        scale(c, alpha)
    });
}

fn vector(st: &mut State, rect: &Rect, img: &svg::Svg, opacity: f32) {
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return;
    }
    // an image is clipped to its box
    let Some(clip) = st.mask_of(Path::rect(rect.x, rect.y, rect.width, rect.height)) else { return };
    let base = st.m;
    let limit = st.clip().bounds.intersect(&clip.area);
    let mut shapes: Vec<(Path, svg::Paint, bool)> = Vec::new();
    img.render(&base, (rect.x, rect.y, rect.width, rect.height), opacity, &mut |p, paint, eo| shapes.push((p, paint.clone(), eo)));
    for (p, paint, eo) in shapes {
        let Some(mut m) = path::fill_mask_rule(&p, limit, eo) else { continue };
        for y in m.area.y0..m.area.y1 {
            for x in m.area.x0..m.area.x1 {
                let i = (y - m.area.y0) as usize * m.area.width() + (x - m.area.x0) as usize;
                m.data[i] = (m.data[i] as u32 * clip.get(x, y) as u32 / 255) as u8;
            }
        }
        match paint {
            svg::Paint::Solid(c) => st.blend_mask(&m, c),
            svg::Paint::Pattern { .. } | svg::Paint::Clipped { .. } => {
                let pp = paint.clone();
                st.blend_shaded(&m, |x, y| pp.at_premul(x, y))
            }
            other => st.blend_shaded(&m, |x, y| premul(other.at(x, y))),
        }
    }
}

fn sample_nearest(img: &Image, u: f32, v: f32) -> u32 {
    let x = (u as i32).clamp(0, img.width as i32 - 1) as usize;
    let y = (v as i32).clamp(0, img.height as i32 - 1) as usize;
    img.pixels[y * img.width as usize + x]
}

fn sample_bilinear(img: &Image, u: f32, v: f32) -> u32 {
    let (w, h) = (img.width as i32, img.height as i32);
    let x0 = math::floor32(u);
    let y0 = math::floor32(v);
    let (fx, fy) = (u - x0, v - y0);
    let get = |x: i32, y: i32| img.pixels[(y.clamp(0, h - 1) * w + x.clamp(0, w - 1)) as usize];
    let (x0, y0) = (x0 as i32, y0 as i32);
    let mix = |a: u32, b: u32, t: f32| -> u32 {
        let t = (t * 256.0) as u32;
        let it = 256 - t;
        let mut out = 0;
        for s in [0, 8, 16, 24] {
            let ca = (a >> s) & 255;
            let cb = (b >> s) & 255;
            out |= ((ca * it + cb * t) >> 8) << s;
        }
        out
    };
    let top = mix(get(x0, y0), get(x0 + 1, y0), fx);
    let bot = mix(get(x0, y0 + 1), get(x0 + 1, y0 + 1), fx);
    mix(top, bot, fy)
}

fn lerp_color(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let mut out = 0u32;
    for s in [0, 8, 16, 24] {
        let ca = ((a >> s) & 255) as f32;
        let cb = ((b >> s) & 255) as f32;
        out |= ((ca + (cb - ca) * t + 0.5) as u32).min(255) << s;
    }
    out
}

fn gradient(st: &mut State, rect: &Rect, angle: f32, radial: bool, stops: &[(f32, u32)], radius: f32) {
    if stops.is_empty() || rect.width <= 0.0 || rect.height <= 0.0 {
        return;
    }
    let r = *rect;
    let Some(mask) = st.mask_of(rrect(&r, radius.min(r.width / 2.0).min(r.height / 2.0))) else { return };
    let Some(inv) = st.m.invert() else { return };
    let pstops: Vec<(f32, u32)> = stops.iter().map(|&(p, c)| (p, premul(c))).collect();
    let (cx, cy) = (r.x + r.width / 2.0, r.y + r.height / 2.0);
    let a = (angle as f64).to_radians();
    let (sx, sy) = (math::sin(a) as f32, -(math::cos(a) as f32));
    let half = (r.width * sx.abs() + r.height * sy.abs()) / 2.0;
    let rr = r.width.max(r.height) / 2.0;
    st.blend_shaded(&mask, |dx, dy| {
        let p = inv.apply(pt(dx, dy));
        let t = if radial {
            math::sqrt32((p.x - cx) * (p.x - cx) + (p.y - cy) * (p.y - cy)) / rr.max(1e-3)
        } else {
            ((p.x - cx) * sx + (p.y - cy) * sy) / (2.0 * half.max(1e-3)) + 0.5
        };
        color_at(&pstops, t)
    });
}

fn color_at(stops: &[(f32, u32)], t: f32) -> u32 {
    if t <= stops[0].0 {
        return stops[0].1;
    }
    for w in stops.windows(2) {
        let ((p0, c0), (p1, c1)) = (w[0], w[1]);
        if t <= p1 {
            return if p1 - p0 <= 1e-6 { c1 } else { lerp_color(c0, c1, (t - p0) / (p1 - p0)) };
        }
    }
    stops[stops.len() - 1].1
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
fn shadow(st: &mut State, cache: &mut BTreeMap<[u32; 10], Rc<Mask>>, rect: &Rect, radius: f32, dx: f32, dy: f32, blur: f32, spread: f32, color: u32, inset: bool) {
    let r = snap(rect);
    // a shadow wholly inside the clip, drawn without rotation or scaling, looks the same
    // wherever it is: reuse its mask
    let mut key = None;
    if st.m.is_translate() {
        let (tx, ty) = (st.m.0[4], st.m.0[5]);
        let (ox, oy) = (r.x + tx, r.y + ty);
        let (ix, iy) = (math::floor32(ox), math::floor32(oy));
        let q = |v: f32| (math::round32(v * 4.0) as i32) as u32;
        let b = st.clip().bounds;
        let ext = spread.abs() + dx.abs().max(dy.abs()) + blur * 2.0 + 4.0;
        let inside = ox - ext >= b.x0 as f32 && oy - ext >= b.y0 as f32 && ox + r.width + ext <= b.x1 as f32 && oy + r.height + ext <= b.y1 as f32;
        if inside {
            let k = [r.width.to_bits(), r.height.to_bits(), q(ox - ix), q(oy - iy), radius.to_bits(), dx.to_bits(), dy.to_bits(), blur.to_bits(), spread.to_bits(), inset as u32];
            if let Some(m) = cache.get(&k) {
                let (sx, sy) = (ix as i32, iy as i32);
                let moved = Mask { area: IRect { x0: m.area.x0 + sx, y0: m.area.y0 + sy, x1: m.area.x1 + sx, y1: m.area.y1 + sy }, data: m.data.clone() };
                st.blend_mask(&moved, color);
                return;
            }
            key = Some((k, ix as i32, iy as i32));
        }
    }
    let sigma = blur / 2.0;
    let pad = math::ceil32(sigma * 3.0) as i32 + 2;
    let b = st.clip().bounds;
    let limit = IRect { x0: b.x0 - pad, y0: b.y0 - pad, x1: b.x1 + pad, y1: b.y1 + pad };
    let border_box = rrect(&r, radius.min(r.width / 2.0).min(r.height / 2.0));
    let Some(boxm) = st.mask_of(border_box.clone()) else { return };
    let shadow_rect = if inset {
        Rect { x: r.x + dx + spread, y: r.y + dy + spread, width: (r.width - 2.0 * spread).max(0.0), height: (r.height - 2.0 * spread).max(0.0) }
    } else {
        Rect { x: r.x + dx - spread, y: r.y + dy - spread, width: r.width + 2.0 * spread, height: r.height + 2.0 * spread }
    };
    let sr = if inset { (radius - spread).max(0.0) } else if radius > 0.0 { radius + spread } else { 0.0 };
    let mut shape = rrect(&shadow_rect, sr.min(shadow_rect.width / 2.0).min(shadow_rect.height / 2.0));
    if inset {
        // everything inside a large frame except the shadow rectangle
        let mut frame = Path::rect(r.x - 4.0 * pad as f32 - 64.0, r.y - 4.0 * pad as f32 - 64.0, r.width + 8.0 * pad as f32 + 128.0, r.height + 8.0 * pad as f32 + 128.0);
        let mut hole = shape.clone();
        for c in &mut hole.contours {
            c.reverse();
        }
        frame.contours.extend(hole.contours);
        shape = frame;
    }
    shape.transform(&st.m);
    let Some(mut m) = path::fill_mask(&shape, if inset { boxm.area } else { limit }) else { return };
    if sigma > 0.0 {
        m = blur::blur(&m, sigma);
    }
    // outer shadows are not drawn under the box; inset shadows only inside it
    for y in m.area.y0..m.area.y1 {
        for x in m.area.x0..m.area.x1 {
            let i = (y - m.area.y0) as usize * m.area.width() + (x - m.area.x0) as usize;
            let k = boxm.get(x, y) as u32;
            let f = if inset { k } else { 255 - k };
            m.data[i] = (m.data[i] as u32 * f / 255) as u8;
        }
    }
    st.blend_mask(&m, color);
    if let Some((k, sx, sy)) = key {
        if cache.len() > 512 {
            cache.clear();
        }
        let a = m.area;
        cache.insert(k, Rc::new(Mask { area: IRect { x0: a.x0 - sx, y0: a.y0 - sy, x1: a.x1 - sx, y1: a.y1 - sy }, data: m.data }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::FontMetrics;

    struct NoGlyphs;
    impl GlyphSource for NoGlyphs {
        fn shape(&self, _t: &str, _f: &Font, _l: f32) -> Vec<Glyph> {
            Vec::new()
        }
        fn outline(&self, _f: u32, _g: u16, _s: f32, _p: &mut Path) -> bool {
            false
        }
    }

    fn paint(list: &DisplayList, w: usize, h: usize) -> Pixmap {
        let mut px = Pixmap::new(w, h);
        let mut cache = GlyphCache::new();
        let metrics = crate::tests::Mono;
        let mut p = Painter { glyphs: &NoGlyphs, metrics: &metrics as &dyn FontMetrics, images: &NoImages, cache: &mut cache };
        p.paint(list, &mut px, (0.0, 0.0));
        px
    }

    #[test]
    fn rects_clips_and_transforms() {
        let html = "<body style='margin:0'><div style='width:20px;height:10px;background:#ff0000'></div><div style='overflow:hidden;width:5px;height:5px'><div style='width:50px;height:50px;background:#0000ff'></div></div><div style='transform:translateX(10px);width:4px;height:4px;background:#00ff00'></div>";
        let list = crate::render(html, "", 40.0, &crate::tests::Mono);
        let px = paint(&list, 40, 40);
        assert_eq!(px.pixels[0], 0xffff0000);
        assert_eq!(px.pixels[19], 0xffff0000);
        assert_eq!(px.pixels[20], 0xffffffff);
        assert_eq!(px.pixels[10 * 40 + 4], 0xff0000ff);
        assert_eq!(px.pixels[10 * 40 + 5], 0xffffffff, "overflow clip");
        assert_eq!(px.pixels[15 * 40 + 10], 0xff00ff00, "transform");
        assert_eq!(px.pixels[15 * 40 + 0], 0xffffffff);
    }

    #[test]
    fn png_roundtrip_through_painter() {
        // 2x1 RGBA PNG: red, half-transparent blue
        let png: [u8; 71] = [
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0xf4, 0x22, 0x7f, 0x8a, 0x00, 0x00, 0x00, 0x0e, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0x00, 0x42, 0x0d, 0x00, 0x0f, 0x7a, 0x03, 0x7e, 0x77, 0xe9, 0x7f, 0x97, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];
        let img = decode::decode(&png).expect("png");
        assert_eq!((img.width, img.height), (2, 1));
        assert_eq!(img.pixels[0], 0xffff0000);
        assert_eq!(img.pixels[1] >> 24, 0x80);
    }
}

#[cfg(test)]
mod svg_tests {
    use super::*;

    #[test]
    fn inline_svg_paints() {
        let html = "<body style='margin:0'><svg width=20 height=20 viewBox='0 0 10 10' style='display:block'><rect width=10 height=10 fill='#00ff00'/></svg>";
        let list = crate::render(html, "", 40.0, &crate::tests::Mono);
        let img = list.commands.iter().find_map(|c| match c { Command::Image { src, rect, .. } => Some((src.clone(), *rect)), _ => None });
        let (src, rect) = img.expect("image command");
        let cache = ImageCache::default();
        let v = cache.vector(&src);
        assert!(v.is_some(), "{src}");
        let mut px = Pixmap::new(40, 40);
        let mut gc = GlyphCache::new();
        struct G;
        impl GlyphSource for G {
            fn shape(&self, _t: &str, _f: &Font, _l: f32) -> Vec<Glyph> { Vec::new() }
            fn outline(&self, _f: u32, _g: u16, _s: f32, _p: &mut Path) -> bool { false }
        }
        Painter { glyphs: &G, metrics: &crate::tests::Mono, images: &cache, cache: &mut gc }.paint(&list, &mut px, (0.0, 0.0));
        assert_eq!(px.pixels[5 * 40 + 5], 0xff00ff00, "{rect:?}");
    }
}
