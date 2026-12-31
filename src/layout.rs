//! Layout: turns the styled DOM into a platform-independent display list.
//!
//! Coordinates are CSS pixels. Colors are `0xAARRGGBB`. Every box is laid out in its own
//! local coordinate space (origin = border-box top-left) and translated into place by its
//! parent, which keeps flex/grid/table re-layout simple.
use crate::{
    color::{self, Color},
    css::*,
    dom::{Document, NodeId, NodeKind},
    math,
};
use alloc::{
    collections::BTreeMap,
    rc::Rc,
    string::{String, ToString},
    vec,
    vec::Vec,
};

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn right(&self) -> f32 {
        self.x + self.width
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }
}

/// Font selection passed to the host for measuring and painting.
#[derive(Debug, Clone, PartialEq)]
pub struct Font {
    pub size: f32,
    pub weight: u16,
    pub italic: bool,
    /// Generic class the engine resolved (fallback when the host knows none of `names`).
    pub family: FontFamily,
    /// The CSS `font-family` list (lowercase, comma separated), if the page set one.
    pub names: Option<Rc<str>>,
    /// OpenType features that differ from the defaults, as `tag=value,...` (font-variant-*,
    /// font-kerning, font-feature-settings), or `None`.
    pub features: Option<Rc<str>>,
    /// `font-stretch` in percent.
    pub stretch: u16,
}

/// The OpenType features a style turns on or off, beyond the defaults (`liga clig calt kern` on).
pub fn font_features(style: &Style) -> Option<Rc<str>> {
    let (on, off) = style.font_variant;
    if on == 0 && off == 0 && style.font_feature_settings.is_none() && style.font_synthesis_off == 0 && style.font_alternates_features.is_none() {
        return None;
    }
    let mut out = alloc::string::String::new();
    // pseudo-features for the host: synthesis switched off
    if style.font_synthesis_off & 1 != 0 {
        out.push_str("_synw=0");
    }
    if style.font_synthesis_off & 2 != 0 {
        if !out.is_empty() {
            out.push(',');
        }
        out.push_str("_syns=0");
    }
    for (i, tag) in crate::css::FONT_FEATURES.iter().enumerate() {
        let v = if on & (1 << i) != 0 { "1" } else if off & (1 << i) != 0 { "0" } else { continue };
        if !out.is_empty() {
            out.push(',');
        }
        out.push_str(tag);
        out.push('=');
        out.push_str(v);
    }
    if let Some(fs) = &style.font_alternates_features {
        if !out.is_empty() {
            out.push(',');
        }
        out.push_str(fs);
    }
    if let Some(fs) = &style.font_feature_settings {
        if !out.is_empty() {
            out.push(',');
        }
        out.push_str(fs);
    }
    if out.is_empty() { None } else { Some(Rc::from(out.as_str())) }
}

impl Font {
    pub fn of(style: &Style) -> Font {
        Font { size: style.font_size, weight: style.font_weight, italic: style.font_italic, family: style.font_family, names: style.font_names.clone(), features: font_features(style), stretch: style.font_stretch }
    }
    pub fn is_bold(&self) -> bool {
        self.weight >= 600
    }
}

/// Text and image measurement supplied by the host. Only `text_width` and `line_height`
/// are required; the other methods have reasonable defaults.
pub trait FontMetrics {
    /// Advance width of `text` in the default (regular, sans) font at `size` px.
    fn text_width(&self, text: &str, size: f32) -> f32;
    /// Height of one line at `size` px with `line-height: normal`.
    fn line_height(&self, size: f32) -> f32;
    /// Width using the full font description. Override to measure bold/italic/mono accurately.
    fn text_width_font(&self, text: &str, font: &Font) -> f32 {
        if font.family == FontFamily::Monospace {
            return text.chars().count() as f32 * font.size * 0.6;
        }
        let w = self.text_width(text, font.size);
        if font.is_bold() { w * 1.06 } else { w }
    }
    /// Distance from the top of the content area to the baseline.
    fn ascent(&self, font: &Font) -> f32 {
        self.line_height(font.size) * 0.8
    }
    /// `line-height: normal` for this font. Defaults to the size-only `line_height`.
    fn line_height_font(&self, font: &Font) -> f32 {
        self.line_height(font.size)
    }
    /// Average advance used to size `<input size=N>` and `<textarea cols=N>`.
    fn avg_char_width(&self, font: &Font) -> f32 {
        let w = self.text_width_font("0", font);
        if font.family == FontFamily::Monospace { w } else { w * 1.035 }
    }
    /// Widest advance, used for the extra room Blink gives text inputs.
    fn max_char_width(&self, font: &Font) -> f32 {
        let avg = self.avg_char_width(font);
        if font.family == FontFamily::Monospace { avg } else { avg + font.size * 1.77 }
    }
    /// Descent of the font (distance below the baseline to the bottom of the content area).
    fn descent(&self, font: &Font) -> f32 {
        (self.line_height_font(font) - self.ascent(font)).max(0.0)
    }
    /// A web font declared with `@font-face` was downloaded (raw TTF/OTF/WOFF/WOFF2 bytes).
    /// Return `true` if the host will use it for `face.family` (lowercase) from now on.
    fn add_font_face(&self, _face: &crate::css::FontFace, _data: &[u8]) -> bool {
        false
    }
    /// Intrinsic pixel size of an image once the host has fetched and probed it.
    fn image_size(&self, _src: &str) -> Option<(f32, f32)> {
        None
    }
}

/// Offset of a viewport-sticky box for the scrollport `area`.
fn sticky_shift(g: &ScrollGroup, area: Rect) -> (f32, f32) {
    let (r, cb) = (g.natural, g.cb);
    let [top, right, bottom, left] = g.insets;
    let (mut dx, mut dy) = (0.0f32, 0.0f32);
    if let Some(t) = top {
        if r.y < area.y + t {
            dy = (area.y + t - r.y).min((cb.y + cb.height - r.y - r.height).max(0.0));
        }
    } else if let Some(b) = bottom {
        let limit = area.y + area.height - b;
        if r.y + r.height > limit {
            dy = -((r.y + r.height - limit).min((r.y - cb.y).max(0.0)));
        }
    }
    if let Some(l) = left {
        if r.x < area.x + l {
            dx = (area.x + l - r.x).min((cb.x + cb.width - r.x - r.width).max(0.0));
        }
    } else if let Some(rr) = right {
        let limit = area.x + area.width - rr;
        if r.x + r.width > limit {
            dx = -((r.x + r.width - limit).min((r.x - cb.x).max(0.0)));
        }
    }
    (dx, dy)
}

/// Lowest painted edge, honouring clip rectangles (transformed content is ignored).
fn content_bottom(commands: &[Command]) -> f32 {
    let mut clips: Vec<f32> = Vec::new();
    let mut transforms = 0usize;
    let mut bottom = 0.0f32;
    let mut groups: Vec<bool> = Vec::new();
    let mut fixed = 0usize;
    for c in commands {
        match c {
            Command::Group { fixed: f, .. } => {
                groups.push(*f);
                fixed += *f as usize;
                continue;
            }
            Command::EndGroup => {
                if groups.pop() == Some(true) {
                    fixed -= 1;
                }
                continue;
            }
            _ if fixed > 0 => continue,
            _ => {}
        }
        let b = match c {
            Command::FillRect { rect, .. } | Command::Border { rect, .. } | Command::Image { rect, .. } | Command::Gradient { rect, .. } => rect.y + rect.height,
            Command::Text { y, size, .. } => y + size * 1.2,
            Command::PushClip { rect, .. } => {
                let limit = clips.last().copied().unwrap_or(f32::INFINITY).min(rect.y + rect.height);
                clips.push(limit);
                continue;
            }
            Command::PopClip => {
                clips.pop();
                continue;
            }
            Command::PushTransform { .. } => {
                transforms += 1;
                continue;
            }
            Command::PopTransform => {
                transforms = transforms.saturating_sub(1);
                continue;
            }
            _ => continue,
        };
        if transforms > 0 || !b.is_finite() {
            continue;
        }
        bottom = bottom.max(b.min(clips.last().copied().unwrap_or(f32::INFINITY)));
    }
    bottom
}

/// Wraps host font metrics and adds intrinsic image sizes learned after fetching images.
pub struct WithImageSizes<'a, F: ?Sized> {
    pub inner: &'a F,
    pub sizes: &'a alloc::collections::BTreeMap<String, (f32, f32)>,
}

impl<F: FontMetrics + ?Sized> FontMetrics for WithImageSizes<'_, F> {
    fn text_width(&self, text: &str, size: f32) -> f32 {
        self.inner.text_width(text, size)
    }
    fn line_height(&self, size: f32) -> f32 {
        self.inner.line_height(size)
    }
    fn text_width_font(&self, text: &str, font: &Font) -> f32 {
        self.inner.text_width_font(text, font)
    }
    fn ascent(&self, font: &Font) -> f32 {
        self.inner.ascent(font)
    }
    fn line_height_font(&self, font: &Font) -> f32 {
        self.inner.line_height_font(font)
    }
    fn avg_char_width(&self, font: &Font) -> f32 {
        self.inner.avg_char_width(font)
    }
    fn max_char_width(&self, font: &Font) -> f32 {
        self.inner.max_char_width(font)
    }
    fn descent(&self, font: &Font) -> f32 {
        self.inner.descent(font)
    }
    fn image_size(&self, src: &str) -> Option<(f32, f32)> {
        self.sizes.get(src).copied().or_else(|| self.inner.image_size(src))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    FillRect {
        rect: Rect,
        color: Color,
        radius: f32,
    },
    /// Borders of a box. `styles`: 0 none, 1 solid, 2 dashed, 3 dotted, 4 double. Order: top, right, bottom, left.
    Border {
        rect: Rect,
        widths: [f32; 4],
        colors: [Color; 4],
        styles: [u8; 4],
        radius: f32,
    },
    /// `y` is the top of the font's content area; the baseline is `y + ascent`.
    Text {
        x: f32,
        y: f32,
        text: String,
        size: f32,
        color: Color,
        link: Option<String>,
        weight: u16,
        italic: bool,
        family: FontFamily,
        /// CSS `font-family` list for hosts that resolve named/web fonts.
        family_names: Option<Rc<str>>,
        /// OpenType feature changes (see `Font::features`).
        features: Option<Rc<str>>,
        /// `font-stretch` percent.
        stretch: u16,
        /// bit 0 underline, bit 1 line-through, bit 2 overline
        decoration: u8,
        width: f32,
        letter_spacing: f32,
        /// Gaussian blur radius in px for `text-shadow` copies (0 for normal text).
        blur: f32,
    },
    Image {
        rect: Rect,
        src: String,
        link: Option<String>,
        opacity: f32,
    },
    /// ARGB stops with fractional positions already resolved to 0..=1.
    Gradient {
        rect: Rect,
        angle: f32,
        radial: bool,
        stops: Vec<(f32, Color)>,
        radius: f32,
    },
    Shadow {
        rect: Rect,
        radius: f32,
        dx: f32,
        dy: f32,
        blur: f32,
        spread: f32,
        color: Color,
        inset: bool,
    },
    /// Apply the affine transform `m = [a, b, c, d, e, f]` (CSS `matrix()` convention:
    /// `x' = a*x + c*y + e`, `y' = b*x + d*y + f`, already including `transform-origin`) to all
    /// commands until the matching `PopTransform`.
    PushTransform {
        m: [f32; 6],
    },
    PopTransform,
    /// Clip subsequent commands to `rect` until the matching `PopClip`.
    PushClip {
        rect: Rect,
        radius: f32,
    },
    PopClip,
    /// Start of content that moves with the viewport scroll after layout (`position: fixed`
    /// and viewport-`sticky` boxes); see [`DisplayList::rescroll`]. Painters ignore it.
    Group {
        id: u32,
        fixed: bool,
    },
    EndGroup,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DisplayList {
    pub width: f32,
    pub height: f32,
    /// Canvas background (propagated from `html`/`body`), `0` when transparent.
    pub background: Color,
    pub commands: Vec<Command>,
    pub hit_regions: Vec<HitRegion>,
    /// Content-box sizes of query containers (`container-type`), for `@container` evaluation.
    pub container_sizes: Vec<(NodeId, f32, f32)>,
    /// Boxes that clip their overflow and can be scrolled, in paint order.
    pub scrollers: Vec<Scroller>,
    /// Computed `cursor` of hit-testable nodes that set one (index into `css::CURSORS`).
    pub cursors: alloc::collections::BTreeMap<NodeId, u8>,
    /// Fixed and viewport-sticky content, moved by [`DisplayList::rescroll`].
    pub groups: Vec<ScrollGroup>,
    /// Viewport scroll offset the commands are positioned for.
    pub scroll_pos: (f32, f32),
}

/// A scroll container found by layout (page coordinates, before transforms).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scroller {
    pub node: NodeId,
    /// Border box.
    pub rect: Rect,
    /// Padding box (the scrollport).
    pub port: Rect,
    /// Size of the scrollable content (`scrollWidth`, `scrollHeight`).
    pub content_width: f32,
    pub content_height: f32,
    /// `overflow` is `auto`/`scroll` on that axis (users can scroll; `hidden` only scripts).
    pub user_x: bool,
    pub user_y: bool,
}

impl Scroller {
    pub fn max_scroll(&self) -> (f32, f32) {
        ((self.content_width - self.port.width).max(0.0), (self.content_height - self.port.height).max(0.0))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HitRegion {
    pub rect: Rect,
    pub node: NodeId,
    /// Scroll group (`Command::Group` id) the region moves with, 0 for none.
    pub group: u32,
}

/// Content whose position depends on the viewport scroll offset.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollGroup {
    pub id: u32,
    pub node: NodeId,
    /// `position: fixed` (moves with the scroll) or viewport-`sticky` (clamped).
    pub fixed: bool,
    /// Offset applied so far.
    pub offset: (f32, f32),
    /// Sticky: border box when not stuck, the containing block, and resolved insets
    /// (top, right, bottom, left).
    pub natural: Rect,
    pub cb: Rect,
    pub insets: [Option<f32>; 4],
}

impl DisplayList {
    /// Move fixed and viewport-sticky content to where it belongs at viewport scroll `scroll`
    /// (viewport `vw` x `vh`) without laying out again. Returns whether anything moved.
    pub fn rescroll(&mut self, scroll: (f32, f32), vw: f32, vh: f32) -> bool {
        let (ox, oy) = self.scroll_pos;
        self.scroll_pos = scroll;
        if self.groups.is_empty() {
            return false;
        }
        let mut delta: alloc::collections::BTreeMap<u32, (f32, f32)> = alloc::collections::BTreeMap::new();
        for g in self.groups.iter_mut() {
            let want = if g.fixed {
                (g.offset.0 + scroll.0 - ox, g.offset.1 + scroll.1 - oy)
            } else {
                sticky_shift(g, Rect { x: scroll.0, y: scroll.1, width: vw, height: vh })
            };
            let d = (want.0 - g.offset.0, want.1 - g.offset.1);
            g.offset = want;
            if d != (0.0, 0.0) {
                delta.insert(g.id, d);
            }
        }
        if delta.is_empty() {
            return false;
        }
        let mut stack: Vec<(f32, f32)> = Vec::new();
        let (mut tx, mut ty) = (0.0f32, 0.0f32);
        for c in self.commands.iter_mut() {
            match c {
                Command::Group { id, .. } => {
                    let d = delta.get(id).copied().unwrap_or((0.0, 0.0));
                    stack.push(d);
                    tx += d.0;
                    ty += d.1;
                }
                Command::EndGroup => {
                    if let Some(d) = stack.pop() {
                        tx -= d.0;
                        ty -= d.1;
                    }
                }
                _ if tx != 0.0 || ty != 0.0 => translate_cmd(c, tx, ty),
                _ => {}
            }
        }
        for h in self.hit_regions.iter_mut() {
            if h.group != 0
                && let Some(d) = delta.get(&h.group)
            {
                h.rect.x += d.0;
                h.rect.y += d.1;
            }
        }
        true
    }

    pub fn hit_test(&self, x: f32, y: f32) -> Option<NodeId> {
        self.hit_regions.iter().rev().find(|r| r.rect.contains(x, y)).map(|r| r.node)
    }
}

// ---------------------------------------------------------------------------
// Internal types
// ---------------------------------------------------------------------------

/// A layout box: a DOM node or one of its generated `::before` / `::after` boxes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Bx {
    pub id: NodeId,
    /// 0 = the node itself, 1 = `::before`, 2 = `::after`
    pub pseudo: u8,
}

impl Bx {
    pub fn node(id: NodeId) -> Bx {
        Bx { id, pseudo: 0 }
    }
    pub fn key(self) -> usize {
        self.id * 3 + self.pseudo as usize
    }
}

#[derive(Default, Clone)]
pub(crate) struct Paint {
    pub cmds: Vec<Command>,
    pub hits: Vec<HitRegion>,
}

fn translate_cmd(c: &mut Command, dx: f32, dy: f32) {
    match c {
        Command::FillRect { rect, .. }
        | Command::Border { rect, .. }
        | Command::Image { rect, .. }
        | Command::Gradient { rect, .. }
        | Command::Shadow { rect, .. }
        | Command::PushClip { rect, .. } => {
            rect.x += dx;
            rect.y += dy;
        }
        Command::Text { x, y, .. } => {
            *x += dx;
            *y += dy;
        }
        Command::PushTransform { m } => {
            // keep the transform anchored to the same point of the (moved) content
            m[4] += dx - (m[0] * dx + m[2] * dy);
            m[5] += dy - (m[1] * dx + m[3] * dy);
        }
        Command::PopClip | Command::PopTransform | Command::Group { .. } | Command::EndGroup => {}
    }
}

pub(crate) fn mat_mul(a: [f32; 6], b: [f32; 6]) -> [f32; 6] {
    [
        a[0] * b[0] + a[2] * b[1],
        a[1] * b[0] + a[3] * b[1],
        a[0] * b[2] + a[2] * b[3],
        a[1] * b[2] + a[3] * b[3],
        a[0] * b[4] + a[2] * b[5] + a[4],
        a[1] * b[4] + a[3] * b[5] + a[5],
    ]
}

/// Bounding box of `r` after applying `m`.
pub(crate) fn transform_rect(m: &[f32; 6], r: Rect) -> Rect {
    let pts = [(r.x, r.y), (r.x + r.width, r.y), (r.x, r.y + r.height), (r.x + r.width, r.y + r.height)];
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for (x, y) in pts {
        let tx = m[0] * x + m[2] * y + m[4];
        let ty = m[1] * x + m[3] * y + m[5];
        x0 = x0.min(tx);
        y0 = y0.min(ty);
        x1 = x1.max(tx);
        y1 = y1.max(ty);
    }
    Rect { x: x0, y: y0, width: x1 - x0, height: y1 - y0 }
}

fn scale_alpha(c: Color, f: f32) -> Color {
    color::with_opacity(c, f)
}

impl Paint {
    pub fn translate(&mut self, dx: f32, dy: f32) {
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        for c in &mut self.cmds {
            translate_cmd(c, dx, dy);
        }
        for h in &mut self.hits {
            h.rect.x += dx;
            h.rect.y += dy;
        }
    }
    pub fn append(&mut self, mut other: Paint, dx: f32, dy: f32) {
        other.translate(dx, dy);
        self.cmds.append(&mut other.cmds);
        self.hits.append(&mut other.hits);
    }
    pub fn is_empty(&self) -> bool {
        self.cmds.is_empty() && self.hits.is_empty()
    }
    /// Wrap everything painted so far in a transform (local coordinates).
    pub fn wrap_transform(&mut self, m: [f32; 6]) {
        if self.cmds.is_empty() && self.hits.is_empty() {
            return;
        }
        self.cmds.insert(0, Command::PushTransform { m });
        self.cmds.push(Command::PopTransform);
        for h in &mut self.hits {
            h.rect = transform_rect(&m, h.rect);
        }
    }
    pub fn apply_opacity(&mut self, f: f32) {
        if f >= 1.0 {
            return;
        }
        for c in &mut self.cmds {
            match c {
                Command::FillRect { color, .. } => *color = scale_alpha(*color, f),
                Command::Text { color, .. } => *color = scale_alpha(*color, f),
                Command::Border { colors, .. } => {
                    for col in colors.iter_mut() {
                        *col = scale_alpha(*col, f)
                    }
                }
                Command::Image { opacity, .. } => *opacity *= f,
                Command::Gradient { stops, .. } => {
                    for s in stops.iter_mut() {
                        s.1 = scale_alpha(s.1, f)
                    }
                }
                Command::Shadow { color, .. } => *color = scale_alpha(*color, f),
                _ => {}
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct Pending {
    pub bx: Bx,
    pub x: f32,
    pub y: f32,
    pub fixed: bool,
}

#[derive(Default, Clone)]
pub(crate) struct Out {
    pub w: f32,
    pub h: f32,
    pub ml: f32,
    pub mr: f32,
    /// Top / bottom margins after collapsing with first/last child (may escape).
    pub mt: f32,
    pub mb: f32,
    pub paint: Paint,
    pub layers: Vec<(i32, Paint)>,
    pub abs: Vec<Pending>,
    pub baseline: Option<f32>,
    pub last_baseline: Option<f32>,
    pub shift: (f32, f32),
    pub collapses_through: bool,
    /// Stacking order if this box paints as its own layer.
    pub z: Option<i32>,
    /// Positioned with `z-index: auto`: the box paints in the positioned phase (above in-flow
    /// content painted later in tree order) but is not a stacking context for its descendants.
    pub z_auto: bool,
    pub float_bottom: f32,
    /// Scroll group this box's content forms (fixed / viewport-sticky), 0 for none.
    pub group: u32,
}

impl Out {
    /// Move `child` into `self` at offset (dx, dy), carrying layers and pending absolutes.
    pub fn absorb(&mut self, mut child: Out, dx: f32, dy: f32) {
        let dx = dx + child.shift.0;
        let dy = dy + child.shift.1;
        let mut paint = core::mem::take(&mut child.paint);
        if let Some(z) = child.z {
            // Own layer: bubble up with all of the child's content.
            let mut layers = core::mem::take(&mut child.layers);
            let mut p = Paint::default();
            for (lz, lp) in layers.iter_mut() {
                if *lz < 0 {
                    p.append(core::mem::take(lp), 0.0, 0.0);
                }
            }
            p.append(paint, 0.0, 0.0);
            for (lz, lp) in layers.iter_mut() {
                if *lz >= 0 {
                    p.append(core::mem::take(lp), 0.0, 0.0);
                }
            }
            p.translate(dx, dy);
            if child.group != 0 {
                p.cmds.insert(0, Command::Group { id: child.group, fixed: child.group & 1 == 1 });
                p.cmds.push(Command::EndGroup);
                for h in p.hits.iter_mut() {
                    if h.group == 0 {
                        h.group = child.group;
                    }
                }
            }
            self.layers.push((z, p));
        } else if child.z_auto {
            paint.translate(dx, dy);
            self.layers.push((0, paint));
            for (z, mut lp) in child.layers.drain(..) {
                lp.translate(dx, dy);
                self.layers.push((z, lp));
            }
        } else {
            self.paint.append(paint, dx, dy);
            for (z, mut lp) in child.layers.drain(..) {
                lp.translate(dx, dy);
                self.layers.push((z, lp));
            }
        }
        for mut p in child.abs.drain(..) {
            p.x += dx;
            p.y += dy;
            self.abs.push(p);
        }
    }
}

/// Floats in BFC coordinates.
#[derive(Default)]
pub(crate) struct Floats {
    pub list: Vec<FloatBox>,
}

#[derive(Clone, Copy)]
pub(crate) struct FloatBox {
    pub x0: f32,
    pub x1: f32,
    pub y0: f32,
    pub y1: f32,
    pub left: bool,
}

impl Floats {
    /// Horizontal bounds available to a line occupying `[y, y + h)` inside `[lo, hi]`.
    pub fn avail(&self, y: f32, h: f32, lo: f32, hi: f32) -> (f32, f32) {
        let mut l = lo;
        let mut r = hi;
        let h = h.max(0.01);
        for f in &self.list {
            if f.y1 > y && f.y0 < y + h {
                if f.left {
                    l = l.max(f.x1);
                } else {
                    r = r.min(f.x0);
                }
            }
        }
        (l, r.max(l))
    }
    pub fn next_bottom(&self, y: f32, h: f32) -> Option<f32> {
        let h = h.max(0.01);
        self.list
            .iter()
            .filter(|f| f.y1 > y && f.y0 < y + h)
            .map(|f| f.y1)
            .fold(None, |a: Option<f32>, b| Some(a.map_or(b, |a| a.min(b))))
    }
    pub fn bottom(&self, side: Clear) -> f32 {
        self.list
            .iter()
            .filter(|f| match side {
                Clear::Left => f.left,
                Clear::Right => !f.left,
                _ => true,
            })
            .map(|f| f.y1)
            .fold(0.0, f32::max)
    }
    pub fn last_top(&self) -> f32 {
        self.list.iter().map(|f| f.y0).fold(f32::NEG_INFINITY, f32::max)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Args {
    pub avail_w: f32,
    pub cb_h: Option<f32>,
    pub forced_w: Option<f32>,
    pub forced_h: Option<f32>,
    pub shrink: bool,
}

impl Args {
    pub fn block(avail_w: f32, cb_h: Option<f32>) -> Args {
        Args { avail_w, cb_h, forced_w: None, forced_h: None, shrink: false }
    }
}

pub(crate) struct Ctx<'a> {
    pub doc: &'a Document,
    pub st: &'a Styles,
    pub fonts: &'a dyn FontMetrics,
    pub vp: Viewport,
    pub intr: Vec<Option<(f32, f32)>>,
    pub depth: usize,
    pub anon: Vec<Style>,
    /// Set by the table layout for the next cell box: borders to drop in collapsed mode.
    pub cell_border_skip: Option<[bool; 4]>,
    pub containers: Vec<(NodeId, f32, f32)>,
    /// Set while painting a fieldset with a legend: (gap start x, gap end x, border top offset).
    pub fieldset_gap: Option<(f32, f32, f32)>,
    /// Offsets of `position: sticky` boxes computed from a previous layout pass.
    pub sticky: Option<&'a alloc::collections::BTreeMap<NodeId, (f32, f32)>>,
    /// Scroll groups handed out so far.
    pub groups: Vec<ScrollGroup>,
    /// Results of earlier layouts of this document.
    pub cache: Option<&'a core::cell::RefCell<LayoutCache>>,
    /// Lay this box out as if its `height` were `auto` (content size suggestions).
    pub ignore_height: Option<NodeId>,
}

pub(crate) const MAX_DEPTH: usize = 90;

/// Small fast hash (FxHash) for layout cache keys.
#[derive(Default, Clone, Copy)]
pub(crate) struct Fx(pub u64);
impl Fx {
    pub fn u(&mut self, v: u64) -> &mut Self {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
        self
    }
    pub fn s(&mut self, t: &str) -> &mut Self {
        self.u(t.len() as u64);
        for c in t.as_bytes().chunks(8) {
            let mut b = [0u8; 8];
            b[..c.len()].copy_from_slice(c);
            self.u(u64::from_le_bytes(b));
        }
        self
    }
}

/// Layout results kept between layouts of the same document: boxes whose subtree (DOM and
/// computed styles) did not change and that are laid out with the same constraints reuse their
/// previous result. Scripts that touch one part of the page, `:hover` styles and similar small
/// changes then lay out only what changed and its ancestors.
#[derive(Default)]
pub struct LayoutCache {
    global: u64,
    /// Subtree signature of every node for the current layout.
    pub(crate) sig: Vec<u64>,
    prev_styles: Option<Styles>,
    style_ids: Vec<[u32; 3]>,
    next_id: u32,
    old: alloc::collections::BTreeMap<(NodeId, u64), (u64, Out)>,
    new: alloc::collections::BTreeMap<(NodeId, u64), (u64, Out)>,
    intr_old: alloc::collections::BTreeMap<usize, (u64, (f32, f32))>,
    intr_new: alloc::collections::BTreeMap<usize, (u64, (f32, f32))>,
    pub hits: usize,
    pub misses: usize,
    /// Per node: hash of the node itself (kind, tag, attributes, text) and of its child list.
    own: Vec<u64>,
    kids: Vec<u64>,
    prev_ui: Option<crate::dom::UiState>,
    /// Sheet id, viewport, form values and quirks of the last styling.
    prev_inputs: u64,
}

/// What the next style pass may reuse.
pub(crate) enum StylePlan {
    Full,
    /// Old styles and the nodes that must be restyled (with their subtrees).
    Partial(Styles, Vec<bool>),
}

/// Results bigger than this (commands) are not kept; their children are.
const CACHE_MAX_CMDS: usize = 4000;

impl core::fmt::Debug for LayoutCache {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "LayoutCache({} boxes)", self.old.len())
    }
}

impl LayoutCache {
    pub fn clear(&mut self) {
        *self = LayoutCache::default();
    }

    /// Before styling: find what changed since the last layout (DOM, user-interface state) and
    /// decide whether the old styles can be reused for the rest.
    pub(crate) fn plan_style(&mut self, doc: &Document, sheet: &crate::css::StyleSheet, viewport: Viewport) -> StylePlan {
        let n = doc.nodes.len();
        let mut own = alloc::vec![0u64; n];
        let mut kids = alloc::vec![0u64; n];
        for (i, node) in doc.nodes.iter().enumerate() {
            let mut h = Fx::default();
            match &node.kind {
                NodeKind::Element { tag, attributes } => {
                    h.u(1).s(tag);
                    for (k, v) in attributes {
                        h.s(k).s(v);
                    }
                }
                NodeKind::Text(t) => {
                    h.u(2).s(t);
                }
                NodeKind::Comment(_) => {
                    h.u(3);
                }
                NodeKind::Document => {
                    h.u(4);
                }
                NodeKind::Fragment => {
                    h.u(5);
                }
            }
            h.u(node.parent.map(|p| p as u64 + 1).unwrap_or(0));
            own[i] = h.0;
            let mut k = Fx::default();
            for &c in &node.children {
                k.u(c as u64);
            }
            kids[i] = k.0;
        }
        let prev_own = core::mem::replace(&mut self.own, own);
        let prev_kids = core::mem::replace(&mut self.kids, kids);
        let ui = doc.ui.get();
        let prev_ui = self.prev_ui.replace(ui);
        let mut g = Fx::default();
        g.u(sheet.id).u(viewport.width.to_bits() as u64).u(viewport.height.to_bits() as u64).u(doc.quirks as u64);
        for (k, v) in &doc.values {
            g.u(*k as u64).s(v);
        }
        let inputs = core::mem::replace(&mut self.prev_inputs, g.0);
        let Some(prev_ui) = prev_ui else { return StylePlan::Full };
        if inputs != g.0 || sheet.uses_relational || (sheet.uses_focus_within && prev_ui.focus != ui.focus) || prev_own.len() > n || self.prev_styles.is_none() {
            return StylePlan::Full;
        }
        let mut roots = alloc::vec![false; n];
        let mark = |roots: &mut Vec<bool>, i: NodeId| {
            if i >= n {
                return;
            }
            roots[i] = true;
            // sibling combinators: later siblings may match differently
            if doc.nodes[i].tag().is_some()
                && let Some(p) = doc.nodes[i].parent
            {
                let sibs = &doc.nodes[p].children;
                if let Some(pos) = sibs.iter().position(|&c| c == i) {
                    for &c in &sibs[pos + 1..] {
                        roots[c] = true;
                    }
                }
            }
        };
        for i in 0..n {
            let fresh = i >= prev_own.len();
            if fresh || prev_own[i] != self.own[i] {
                mark(&mut roots, i);
                // text changes can flip `:empty` and similar on the parent
                if matches!(doc.nodes[i].kind, NodeKind::Text(_))
                    && let Some(p) = doc.nodes[i].parent
                {
                    mark(&mut roots, p);
                }
            }
            if fresh || prev_kids.get(i) != self.kids.get(i) {
                mark(&mut roots, i);
            }
        }
        let chain = |n0: Option<NodeId>| -> Vec<NodeId> {
            let mut v = Vec::new();
            let mut cur = n0;
            while let Some(id) = cur {
                if id >= n || v.len() > 4096 {
                    break;
                }
                v.push(id);
                cur = doc.nodes[id].parent;
            }
            v
        };
        let mut ui_pair = |a: Option<NodeId>, b: Option<NodeId>, roots: &mut Vec<bool>| {
            if a == b {
                return;
            }
            let (ca, cb) = (chain(a), chain(b));
            for &x in ca.iter().filter(|x| !cb.contains(x)).chain(cb.iter().filter(|x| !ca.contains(x))) {
                mark(roots, x);
            }
        };
        ui_pair(prev_ui.hover, ui.hover, &mut roots);
        ui_pair(prev_ui.active, ui.active, &mut roots);
        if prev_ui.focus != ui.focus || prev_ui.focus_visible != ui.focus_visible {
            for f in [prev_ui.focus, ui.focus].into_iter().flatten() {
                mark(&mut roots, f);
            }
        }
        if prev_ui.target != ui.target {
            for t in [prev_ui.target, ui.target].into_iter().flatten() {
                mark(&mut roots, t);
            }
        }
        // a dirty node restyles its whole subtree (descendant combinators)
        let mut dirty = roots;
        let mut stack = alloc::vec![(doc.root, false)];
        while let Some((id, inherited)) = stack.pop() {
            if id >= n {
                continue;
            }
            let d = inherited || dirty[id];
            dirty[id] = d;
            for &c in &doc.nodes[id].children {
                stack.push((c, d));
            }
        }
        let Some(old) = self.prev_styles.take() else { return StylePlan::Full };
        StylePlan::Partial(old, dirty)
    }

    /// Compute subtree signatures for a new layout with `styles`. `changed` says which styles
    /// differ from the previous ones when the style pass knows (incremental styling).
    pub(crate) fn begin(&mut self, doc: &Document, styles: &Styles, viewport: Viewport, changed: Option<&[[bool; 3]]>) {
        let n = doc.nodes.len();
        let mut g = Fx::default();
        g.u(viewport.width.to_bits() as u64).u(viewport.height.to_bits() as u64).u(doc.quirks as u64);
        for (k, v) in &doc.values {
            g.u(*k as u64).s(v);
        }
        for (k, v) in &doc.selections {
            g.u(*k as u64).u(v.0 as u64).u(v.1 as u64).u(v.2 as u64);
        }
        for (k, v) in &doc.scroll {
            if *k != doc.root {
                g.u(*k as u64).u(v.0.to_bits() as u64).u(v.1.to_bits() as u64);
            }
        }
        if g.0 != self.global {
            let next = self.next_id;
            self.clear();
            self.next_id = next;
            self.global = g.0;
        }
        // stable ids for unchanged computed styles
        let mut ids = alloc::vec![[0u32; 3]; n];
        for (i, slot) in ids.iter_mut().enumerate() {
            for (k, id) in slot.iter_mut().enumerate() {
                let pick = |st: &Styles| -> Option<*const Style> {
                    let v = match k {
                        0 => st.nodes.get(i),
                        1 => st.before.get(i),
                        _ => st.after.get(i),
                    };
                    v.and_then(|s| s.as_deref()).map(|s| s as *const Style)
                };
                let Some(cur) = pick(styles) else { continue };
                let same = match changed {
                    Some(c) => c.get(i).is_some_and(|c| !c[k]),
                    // SAFETY: pointers into live `Styles` values borrowed for this call
                    None => self.prev_styles.as_ref().and_then(pick).is_some_and(|old| unsafe { *old == *cur }),
                };
                let prev = self.style_ids.get(i).map(|p| p[k]).unwrap_or(0);
                *id = if same && prev != 0 {
                    prev
                } else {
                    self.next_id += 1;
                    self.next_id
                };
            }
        }
        // post-order over the light tree
        let mut sig = alloc::vec![0u64; n];
        let mut order = Vec::with_capacity(n);
        let mut stack = alloc::vec![doc.root];
        while let Some(id) = stack.pop() {
            if id >= n {
                continue;
            }
            order.push(id);
            stack.extend(doc.nodes[id].children.iter().copied());
        }
        for &id in order.iter().rev() {
            let node = &doc.nodes[id];
            let mut h = Fx::default();
            match &node.kind {
                NodeKind::Element { tag, attributes } => {
                    h.u(1).s(tag);
                    for (k, v) in attributes {
                        h.s(k).s(v);
                    }
                    if tag == "li"
                        && let Some(p) = node.parent
                    {
                        // list numbers come from the siblings and the list's attributes
                        let pos = doc.nodes[p].children.iter().position(|&c| c == id).unwrap_or(0);
                        h.u(pos as u64);
                        if let NodeKind::Element { attributes, .. } = &doc.nodes[p].kind {
                            for (k, v) in attributes {
                                h.s(k).s(v);
                            }
                        }
                    }
                }
                NodeKind::Text(t) => {
                    h.u(2).s(t);
                }
                NodeKind::Comment(_) => {
                    h.u(3);
                }
                NodeKind::Document => {
                    h.u(4);
                }
                NodeKind::Fragment => {
                    h.u(5);
                }
            }
            let [a, b, c] = ids[id];
            h.u(a as u64).u(b as u64).u(c as u64);
            for &c in &node.children {
                h.u(sig.get(c).copied().unwrap_or(0));
            }
            sig[id] = h.0 | 1;
        }
        self.sig = sig;
        self.style_ids = ids;
        self.new.clear();
        self.intr_new.clear();
    }

    /// The layout is done: keep what was used or computed, and the styles to compare against.
    pub(crate) fn end(&mut self, styles: Styles) {
        self.old = core::mem::take(&mut self.new);
        self.intr_old = core::mem::take(&mut self.intr_new);
        self.prev_styles = Some(styles);
    }

    fn args_key(a: &Args, fl: bool) -> u64 {
        let o = |v: Option<f32>| v.map(|v| v.to_bits() as u64 + 1).unwrap_or(0);
        let mut h = Fx::default();
        h.u(a.avail_w.to_bits() as u64).u(o(a.cb_h)).u(o(a.forced_w)).u(o(a.forced_h)).u(a.shrink as u64).u(fl as u64);
        h.0
    }

    fn get(&mut self, id: NodeId, key: u64) -> Option<Out> {
        let sig = *self.sig.get(id)?;
        if sig == 0 {
            return None;
        }
        if let Some((s, o)) = self.new.get(&(id, key))
            && *s == sig
        {
            self.hits += 1;
            return Some(o.clone());
        }
        let (s, o) = self.old.remove(&(id, key))?;
        if s != sig {
            return None;
        }
        self.hits += 1;
        let r = o.clone();
        self.new.insert((id, key), (s, o));
        Some(r)
    }

    fn put(&mut self, id: NodeId, key: u64, out: &Out) {
        let Some(&sig) = self.sig.get(id) else { return };
        if sig == 0 {
            return;
        }
        let size = out.paint.cmds.len() + out.layers.iter().map(|l| l.1.cmds.len()).sum::<usize>();
        if size > CACHE_MAX_CMDS {
            return;
        }
        self.misses += 1;
        self.new.insert((id, key), (sig, out.clone()));
    }

    pub(crate) fn intrinsic(&mut self, key: usize, id: NodeId) -> Option<(f32, f32)> {
        let sig = *self.sig.get(id)?;
        if let Some((s, v)) = self.intr_old.get(&key)
            && *s == sig
        {
            let v = *v;
            self.intr_new.insert(key, (sig, v));
            return Some(v);
        }
        None
    }

    pub(crate) fn put_intrinsic(&mut self, key: usize, id: NodeId, v: (f32, f32)) {
        if let Some(&sig) = self.sig.get(id)
            && sig != 0
        {
            self.intr_new.insert(key, (sig, v));
        }
    }
}

pub(crate) fn collapse(a: f32, b: f32) -> f32 {
    if a >= 0.0 && b >= 0.0 {
        a.max(b)
    } else if a <= 0.0 && b <= 0.0 {
        a.min(b)
    } else {
        a + b
    }
}

pub(crate) struct Box4 {
    pub t: f32,
    pub r: f32,
    pub b: f32,
    pub l: f32,
}

impl Box4 {
    pub fn h(&self) -> f32 {
        self.l + self.r
    }
    pub fn v(&self) -> f32 {
        self.t + self.b
    }
}

/// Lay out the document. `viewport` supplies the width available to the root box.
pub fn layout(doc: &Document, styles: &Styles, viewport: Viewport, fonts: &dyn FontMetrics) -> DisplayList {
    layout_sticky(doc, styles, viewport, fonts, None)
}

/// [`layout`] with the offsets of sticky boxes (from [`sticky_offsets`] on a first pass).
pub fn layout_sticky(doc: &Document, styles: &Styles, viewport: Viewport, fonts: &dyn FontMetrics, sticky: Option<&alloc::collections::BTreeMap<NodeId, (f32, f32)>>) -> DisplayList {
    layout_with_cache(doc, styles, viewport, fonts, sticky, None)
}

pub(crate) fn layout_with_cache(doc: &Document, styles: &Styles, viewport: Viewport, fonts: &dyn FontMetrics, sticky: Option<&alloc::collections::BTreeMap<NodeId, (f32, f32)>>, cache: Option<&core::cell::RefCell<LayoutCache>>) -> DisplayList {
    let mut ctx = Ctx {
        sticky,
        doc,
        st: styles,
        fonts,
        vp: viewport,
        intr: vec![None; doc.nodes.len() * 3],
        depth: 0,
        anon: Vec::new(),
        cell_border_skip: None,
        containers: Vec::new(),
        fieldset_gap: None,
        groups: Vec::new(),
        cache: if sticky.is_some() { None } else { cache },
        ignore_height: None,
    };
    ctx.layout_document()
}

fn is_table_like(d: Display) -> bool {
    matches!(d, Display::Table | Display::InlineTable | Display::TableCell | Display::TableRow | Display::TableRowGroup | Display::TableColumn | Display::TableCaption)
}

pub(crate) fn text_of(doc: &Document, id: NodeId) -> Option<&str> {
    match &doc.nodes[id].kind {
        NodeKind::Text(t) => Some(t),
        _ => None,
    }
}

impl<'a> Ctx<'a> {
    /// A new scroll group; odd ids are fixed, even ids sticky.
    fn new_group(&mut self, node: NodeId, fixed: bool) -> u32 {
        let id = (self.groups.len() as u32 + 1) * 2 + fixed as u32;
        self.groups.push(ScrollGroup { id, node, fixed, offset: (0.0, 0.0), natural: Rect::default(), cb: Rect::default(), insets: [None; 4] });
        id
    }

    /// No ancestor below `body` clips overflow: the box sticks to the viewport.
    fn viewport_sticky(&self, id: NodeId) -> bool {
        let mut cur = self.doc.nodes[id].parent;
        while let Some(p) = cur {
            if p == self.doc.body || self.doc.nodes[p].tag() == Some("html") || p == self.doc.root {
                return true;
            }
            let s = self.st.get(p);
            if s.overflow_x.clips() || s.overflow_y.clips() {
                return false;
            }
            cur = self.doc.nodes[p].parent;
        }
        true
    }

    pub fn style(&self, bx: Bx) -> &'a Style {
        let st: &'a Styles = self.st;
        match bx.pseudo {
            1 => st.before(bx.id).unwrap_or(st.get(bx.id)),
            2 => st.after(bx.id).unwrap_or(st.get(bx.id)),
            _ => st.get(bx.id),
        }
    }

    pub fn tag(&self, bx: Bx) -> Option<&'a str> {
        if bx.pseudo != 0 {
            return None;
        }
        let doc: &'a Document = self.doc;
        doc.nodes[bx.id].tag()
    }

    pub fn attr(&self, bx: Bx, name: &str) -> Option<&'a str> {
        if bx.pseudo != 0 {
            return None;
        }
        let doc: &'a Document = self.doc;
        doc.nodes[bx.id].attribute(name)
    }

    /// The first `<legend>` child of a `<fieldset>` (the "rendered legend").
    pub fn rendered_legend(&self, fieldset: NodeId) -> Option<NodeId> {
        let doc: &Document = self.doc;
        doc.nodes[fieldset].children.iter().copied().find(|&c| doc.nodes[c].tag() == Some("legend") && self.st.get(c).display != Display::None)
    }

    /// Children as layout boxes, including generated content. Honors closed `<details>`.
    pub fn children(&self, bx: Bx) -> Vec<Bx> {
        if bx.pseudo != 0 {
            return Vec::new();
        }
        let node = &self.doc.nodes[bx.id];
        let mut out = Vec::with_capacity(node.children.len() + 2);
        if self.st.before(bx.id).is_some() {
            out.push(Bx { id: bx.id, pseudo: 1 });
        }
        let closed_details = node.tag() == Some("details") && node.attribute("open").is_none();
        let mut summary_seen = false;
        let skip_legend = if node.tag() == Some("fieldset") { self.rendered_legend(bx.id) } else { None };
        for &c in &node.children {
            if Some(c) == skip_legend {
                continue;
            }
            if closed_details {
                if self.doc.nodes[c].tag() == Some("summary") && !summary_seen {
                    summary_seen = true;
                    out.push(Bx::node(c));
                }
                continue;
            }
            out.push(Bx::node(c));
        }
        if self.st.after(bx.id).is_some() {
            out.push(Bx { id: bx.id, pseudo: 2 });
        }
        out
    }

    pub fn pseudo_text(&self, bx: Bx) -> String {
        let style = self.style(bx);
        let mut s = String::new();
        if let Some(items) = &style.content {
            for item in items {
                match item {
                    ContentItem::Text(t) => s.push_str(t),
                    ContentItem::Attr(a) => {
                        if let Some(v) = self.doc.nodes[bx.id].attribute(a) {
                            s.push_str(v)
                        }
                    }
                }
            }
        }
        s
    }

    pub fn font(&self, style: &Style) -> Font {
        Font::of(style)
    }

    /// (ascent, descent, used line height) of the element's primary font.
    pub fn vmetrics(&self, s: &Style) -> (f32, f32, f32) {
        let font = Font::of(s);
        let asc = self.fonts.ascent(&font);
        let desc = self.fonts.descent(&font);
        let lh = s.line_height(self.fonts.line_height_font(&font));
        (asc, desc, lh)
    }

    pub fn normal_line_height(&self, style: &Style) -> f32 {
        self.fonts.line_height_font(&Font::of(style))
    }

    pub fn used_line_height(&self, style: &Style) -> f32 {
        style.line_height(self.normal_line_height(style))
    }

    pub fn text_w(&self, text: &str, style: &Style) -> f32 {
        let mut w = self.fonts.text_width_font(text, &Font::of(style));
        if style.letter_spacing != 0.0 {
            w += style.letter_spacing * text.chars().count() as f32;
        }
        w
    }

    pub fn edges(&self, style: &Style, base: f32) -> (Box4, Box4, Box4, [bool; 2]) {
        let m = |d: &Dim| d.resolve(base).unwrap_or(0.0);
        let margin = Box4 { t: m(&style.margin[0]), r: m(&style.margin[1]), b: m(&style.margin[2]), l: m(&style.margin[3]) };
        let padding = Box4 {
            t: m(&style.padding[0]).max(0.0),
            r: m(&style.padding[1]).max(0.0),
            b: m(&style.padding[2]).max(0.0),
            l: m(&style.padding[3]).max(0.0),
        };
        let bw = |i: usize| if style.border_style[i].visible() { style.border_width[i] } else { 0.0 };
        let border = Box4 { t: bw(0), r: bw(1), b: bw(2), l: bw(3) };
        let auto = [style.margin[3].is_auto(), style.margin[1].is_auto()];
        (margin, padding, border, auto)
    }

    // -----------------------------------------------------------------------
    // Document
    // -----------------------------------------------------------------------

    fn layout_document(&mut self) -> DisplayList {
        let doc = self.doc;
        let html = doc.nodes[doc.root].children.iter().copied().find(|&c| doc.nodes[c].tag() == Some("html"));
        let vw = self.vp.width.max(0.0);
        let mut background = color::TRANSPARENT;
        let mut out = Out::default();
        if let Some(html) = html {
            background = self.st.get(html).background_color;
            if background == 0 {
                background = self.st.get(doc.body).background_color;
            }
            let mut fl = Floats::default();
            let args = Args::block(vw, Some(self.vp.height));
            let mut o = self.layout_box(Bx::node(html), &args, Some((&mut fl, 0.0, 0.0)), true);
            out.h = o.h + o.mt.max(0.0) + o.mb.max(0.0);
            let abs = core::mem::take(&mut o.abs);
            out.absorb(o, 0.0, 0.0);
            // Remaining absolutes belong to the initial containing block.
            let cb = Rect { x: 0.0, y: 0.0, width: vw, height: self.vp.height };
            self.place_pending(&mut out, abs, cb, false);
        }
        let mut layers = core::mem::take(&mut out.layers);
        layers.sort_by_key(|l| l.0);
        let mut ordered: Vec<Paint> = Vec::new();
        for (z, p) in layers.iter_mut() {
            if *z < 0 {
                ordered.push(core::mem::take(p));
            }
        }
        ordered.push(core::mem::take(&mut out.paint));
        for (z, p) in layers.iter_mut() {
            if *z >= 0 {
                ordered.push(core::mem::take(p));
            }
        }
        let mut commands = Vec::new();
        let mut hits = Vec::new();
        for p in ordered {
            commands.extend(p.cmds);
            hits.extend(p.hits);
        }
        // the scrollable height also covers content overflowing the root box
        // (`html { height: 100% }` with a long body), except what clips cut off
        let height = out.h.max(content_bottom(&commands));
        let scroll_pos = doc.scroll.get(&doc.root).copied().unwrap_or((0.0, 0.0));
        DisplayList { width: vw, height: math::ceil32(height.max(0.0)), background, commands, hit_regions: hits, container_sizes: core::mem::take(&mut self.containers), scrollers: Vec::new(), cursors: alloc::collections::BTreeMap::new(), groups: core::mem::take(&mut self.groups), scroll_pos }
    }

    /// Lay out pending absolutely positioned boxes inside the containing block `cb`
    /// (expressed in `out`'s coordinate space) and add them on top of `out`.
    pub fn place_pending(&mut self, out: &mut Out, pending: Vec<Pending>, cb: Rect, keep_fixed: bool) {
        let mut queue = pending;
        // fixed descendants of boxes placed here surface in `out.abs`; place them as well
        for _ in 0..64 {
            if queue.is_empty() {
                break;
            }
            let before = out.abs.len();
            for p in queue {
                if p.fixed && keep_fixed {
                    out.abs.push(p);
                    continue;
                }
                let (vsx, vsy) = self.doc.scroll.get(&self.doc.root).copied().unwrap_or((0.0, 0.0));
                let cbr = if p.fixed { Rect { x: vsx, y: vsy, width: self.vp.width, height: self.vp.height } } else { cb };
                let (mut child, (x, y)) = self.layout_abs(p.bx, cbr, p.x, p.y);
                if p.fixed && p.bx.pseudo == 0 {
                    // fixed boxes are stacking contexts; their content moves with the scroll
                    if child.z.is_none() {
                        child.z = Some(0);
                    }
                    child.group = self.new_group(p.bx.id, true);
                }
                out.absorb(child, x, y);
            }
            if keep_fixed {
                break;
            }
            let fresh: Vec<Pending> = out.abs.drain(before..).collect();
            let (fixed, other): (Vec<_>, Vec<_>) = fresh.into_iter().partition(|p| p.fixed);
            out.abs.extend(other);
            queue = fixed;
        }
    }

    /// Absolutely positioned boxes whose containing block is a positioned inline box of this
    /// run: place them against the padding box of the inline's first and last fragments.
    fn place_inline_cb_abs(&mut self, r: &mut crate::layout_inline::InlineOut) {
        if r.abs.is_empty() {
            return;
        }
        let pending = core::mem::take(&mut r.abs);
        for p in pending {
            // nearest positioned ancestor among the inline boxes around it
            let mut cb_node = None;
            let mut cur = self.doc.nodes.get(p.bx.id).and_then(|n| n.parent);
            while let Some(a) = cur {
                let st = self.st.get(a);
                if st.display != Display::Inline || self.tag(Bx::node(a)).is_none() {
                    break;
                }
                if st.position != Position::Static {
                    cb_node = Some(a);
                    break;
                }
                cur = self.doc.nodes[a].parent;
            }
            let Some(a) = cb_node.filter(|_| !p.fixed) else {
                r.abs.push(p);
                continue;
            };
            let frags: Vec<Rect> = r.paint.hits.iter().chain(r.layers.iter().flat_map(|l| l.1.hits.iter())).filter(|h| h.node == a).map(|h| h.rect).collect();
            let (Some(first), Some(last)) = (frags.first().copied(), frags.last().copied()) else {
                r.abs.push(p);
                continue;
            };
            let st = self.st.get(a);
            let bw = |i: usize| if st.border_style[i].visible() { st.border_width[i] } else { 0.0 };
            let rtl = st.rtl;
            let (x0, x1) = if rtl { (last.x, first.x + first.width) } else { (first.x, last.x + last.width) };
            let (x0, x1) = (x0 + bw(3), x1 - bw(1));
            let top = frags.iter().map(|f| f.y).fold(f32::MAX, f32::min) + bw(0);
            let bottom = frags.iter().map(|f| f.y + f.height).fold(f32::MIN, f32::max) - bw(2);
            let cb = Rect { x: x0, y: top, width: (x1 - x0).max(0.0), height: (bottom - top).max(0.0) };
            let (mut child, (x, y)) = self.layout_abs(p.bx, cb, p.x, p.y);
            if child.z.is_none() {
                child.z_auto = true;
            }
            let mut holder = Out::default();
            holder.absorb(child, x, y);
            r.paint.append(holder.paint, 0.0, 0.0);
            r.layers.extend(holder.layers);
            r.abs.extend(holder.abs);
        }
    }

    /// Returns the laid out box and its border-box origin in the coordinate space of `cb`.
    pub fn layout_abs(&mut self, bx: Bx, cb: Rect, static_x: f32, static_y: f32) -> (Out, (f32, f32)) {
        let s = self.style(bx);
        let (margin, padding, border, auto) = self.edges(s, cb.width);
        let left = s.left.resolve(cb.width);
        let right = s.right.resolve(cb.width);
        let top = s.top.resolve(cb.height);
        let bottom = s.bottom.resolve(cb.height);
        let _ = (&padding, &border);
        let mut args = Args { avail_w: cb.width, cb_h: Some(cb.height), forced_w: None, forced_h: None, shrink: true };
        let replaced = self.is_replaced(bx);
        // with an aspect ratio a definite size in one axis sets the other instead of the insets
        let ratio = s.aspect_ratio.is_some_and(|r| r > 0.0) && !replaced;
        let height_definite = !s.height.is_auto() && (!s.height.has_percent() || cb.height > 0.0);
        if s.width.is_auto() && !replaced && !(ratio && height_definite) {
            if let (Some(l), Some(r)) = (left, right) {
                args.forced_w = Some((cb.width - l - r - margin.l - margin.r).max(0.0));
                args.shrink = false;
            } else {
                let used = left.unwrap_or(0.0) + right.unwrap_or(0.0);
                args.avail_w = (cb.width - used).max(0.0);
            }
        }
        let width_set = !s.width.is_auto() || (left.is_some() && right.is_some());
        if s.height.is_auto() && !replaced && !(ratio && width_set) && let (Some(t), Some(b)) = (top, bottom) {
            args.forced_h = Some((cb.height - t - b - margin.t - margin.b).max(0.0));
        }
        let out = self.layout_box(bx, &args, None, false);
        let (ow, oh) = (out.w, out.h);
        let mut ml = margin.l;
        let x = if let Some(l) = left {
            if auto[0] && auto[1] && let Some(r) = right {
                ml = ((cb.width - l - r - ow) / 2.0).max(0.0);
            }
            cb.x + l + ml
        } else if let Some(r) = right {
            cb.x + cb.width - r - margin.r - ow
        } else {
            static_x + margin.l
        };
        let y = if let Some(t) = top {
            cb.y + t + margin.t
        } else if let Some(b) = bottom {
            cb.y + cb.height - b - margin.b - oh
        } else {
            static_y + margin.t
        };
        (out, (x, y))
    }

    pub fn is_replaced(&self, bx: Bx) -> bool {
        matches!(
            self.tag(bx),
            Some("img" | "input" | "select" | "textarea" | "video" | "canvas" | "iframe" | "embed" | "object" | "svg" | "progress" | "meter" | "audio")
        )
    }

    /// Boxes that behave as one unit inside a line.
    pub fn is_atomic_inline(&self, bx: Bx) -> bool {
        let s = self.style(bx);
        matches!(s.display, Display::InlineBlock | Display::InlineFlex | Display::InlineGrid | Display::InlineTable | Display::TableCell)
            || (s.display == Display::Inline && (self.is_replaced(bx) || self.tag(bx) == Some("button")))
    }

    // -----------------------------------------------------------------------
    // Boxes
    // -----------------------------------------------------------------------

    /// Lay out a box. `fl` carries the parent's float context and the BFC coordinates of this
    /// box's border-box origin when the box takes part in its parent's formatting context.
    pub fn layout_box(&mut self, bx: Bx, a: &Args, fl: Option<(&mut Floats, f32, f32)>, is_root: bool) -> Out {
        if self.depth >= MAX_DEPTH {
            return Out::default();
        }
        let s = self.style(bx);
        let mut fl = fl;
        // floats that ended above the box cannot change its layout
        let floats_empty = |fl: &Option<(&mut Floats, f32, f32)>| fl.as_ref().is_none_or(|(f, _, y)| f.list.iter().all(|b| b.y1 <= *y));
        let float_count = |fl: &Option<(&mut Floats, f32, f32)>| fl.as_ref().map(|f| f.0.list.len()).unwrap_or(0);
        let floats_before = float_count(&fl);
        let key = match self.cache {
            Some(_) if bx.pseudo == 0 && bx.id < self.doc.nodes.len() && !is_root && self.ignore_height != Some(bx.id) && self.cell_border_skip.is_none() && self.fieldset_gap.is_none() && floats_empty(&fl) => Some(LayoutCache::args_key(a, fl.is_some())),
            _ => None,
        };
        if let (Some(k), Some(c)) = (key, self.cache)
            && let Some(o) = c.borrow_mut().get(bx.id, k)
        {
            return o;
        }
        let (groups, containers) = (self.groups.len(), self.containers.len());
        self.depth += 1;
        let inner_fl = fl.as_mut().map(|(f, x, y)| (&mut **f, *x, *y));
        let out = self.layout_box_inner(bx, s, a, inner_fl, is_root);
        self.depth -= 1;
        if let (Some(k), Some(c)) = (key, self.cache)
            && self.groups.len() == groups
            && self.containers.len() == containers
            && float_count(&fl) == floats_before
            && self.depth + 1 < MAX_DEPTH
        {
            c.borrow_mut().put(bx.id, k, &out);
        }
        out
    }

    /// Border-box width of a non-replaced box with `aspect-ratio`, `width: auto` and a definite
    /// height: the height through the ratio, at least the min-content width.
    fn ratio_width(&mut self, bx: Bx, s: &Style, a: &Args, hpb: f32, vpb: f32) -> Option<f32> {
        let r = s.aspect_ratio.filter(|r| *r > 0.0)?;
        if !s.width.is_auto() || s.display == Display::Inline || is_table_like(s.display) {
            return None;
        }
        let h = match a.forced_h {
            Some(fh) => fh,
            None => {
                let h = match &s.height {
                    Dim::Len(_, pct) if *pct != 0.0 && a.cb_h.is_none() => None,
                    Dim::Auto => None,
                    d => d.resolve(a.cb_h.unwrap_or(0.0)),
                }?;
                if s.border_box { h } else { h + vpb }
            }
        };
        let mut w = if s.border_box && !s.aspect_auto { h * r } else { (h - vpb).max(0.0) * r + hpb };
        if s.min_width.is_auto() && !s.overflow_x.clips() {
            w = w.max(self.intrinsic(bx).0.max(hpb));
        }
        Some(w)
    }

    fn block_width(&mut self, bx: Bx, s: &Style, a: &Args, margin: &Box4, hpb: f32, is_table: bool) -> f32 {
        match &s.width {
            Dim::Len(..) | Dim::Func(..) => match s.width.resolve(a.avail_w) {
                Some(v) => {
                    let v = v.max(0.0);
                    if s.border_box { v } else { v + hpb }
                }
                None => a.avail_w,
            },
            Dim::MinContent => self.intrinsic(bx).0,
            Dim::MaxContent => self.intrinsic(bx).1,
            Dim::FitContent => {
                let (mn, mx) = self.intrinsic(bx);
                mx.min(mn.max(a.avail_w - margin.h()))
            }
            Dim::Auto => {
                let inline_shrink =
                    matches!(s.display, Display::InlineBlock | Display::InlineFlex | Display::InlineGrid | Display::InlineTable);
                if a.shrink || s.float != Float::None || inline_shrink || is_table {
                    let (mn, mx) = self.intrinsic(bx);
                    let avail = (a.avail_w - margin.l.max(0.0) - margin.r.max(0.0)).max(0.0);
                    mx.min(mn.max(avail))
                } else {
                    (a.avail_w - margin.l - margin.r).max(0.0)
                }
            }
        }
    }

    fn layout_box_inner(&mut self, bx: Bx, s: &'a Style, a: &Args, fl: Option<(&mut Floats, f32, f32)>, is_root: bool) -> Out {
        let skip = self.cell_border_skip.take().unwrap_or([false; 4]);
        let (margin, mut padding, mut border, auto) = self.edges(s, a.avail_w);
        // fieldset: lay out the rendered legend first; it sits on the top border
        let mut legend: Option<(Out, Bx)> = None;
        let mut legend_extra = 0.0;
        if self.tag(bx) == Some("fieldset") {
            if let Some(l) = self.rendered_legend(bx.id) {
                let lb = Bx::node(l);
                let avail = (a.avail_w - margin.h() - padding.h() - border.h()).max(0.0);
                let largs = Args { avail_w: avail, cb_h: None, forced_w: None, forced_h: None, shrink: true };
                let lo = self.layout_box(lb, &largs, None, false);
                let lh = lo.h + lo.mt + lo.mb;
                if lh > border.t {
                    legend_extra = lh - border.t;
                    padding.t += legend_extra;
                }
                legend = Some((lo, lb));
            }
        }
        if skip[0] {
            border.t = 0.0;
        }
        if skip[1] {
            border.r = 0.0;
        }
        if skip[2] {
            border.b = 0.0;
        }
        if skip[3] {
            border.l = 0.0;
        }
        let hpb = padding.h() + border.h();
        let vpb = padding.v() + border.v();
        let replaced = self.is_replaced(bx);
        let rsize = if replaced { Some(self.replaced_size(bx, s, a, hpb, vpb)) } else { None };
        let is_table = matches!(s.display, Display::Table | Display::InlineTable);

        // ---- width ----
        let mut border_w = if let Some(fw) = a.forced_w {
            fw.max(0.0)
        } else if let Some((rw, _)) = rsize {
            rw + hpb
        } else if let Some(w) = self.ratio_width(bx, s, a, hpb, vpb) {
            w
        } else {
            self.block_width(bx, s, a, &margin, hpb, is_table)
        };
        if a.forced_w.is_none() {
            let max = match &s.max_width {
                Dim::MinContent => Some(self.intrinsic(bx).0),
                Dim::MaxContent => Some(self.intrinsic(bx).1),
                d => d.resolve(a.avail_w).map(|v| if s.border_box { v } else { v + hpb }),
            };
            if let Some(m) = max {
                border_w = border_w.min(m);
            }
            let min = match &s.min_width {
                Dim::MinContent => Some(self.intrinsic(bx).0),
                Dim::MaxContent => Some(self.intrinsic(bx).1),
                d => d.resolve(a.avail_w).map(|v| if s.border_box { v } else { v + hpb }),
            };
            if let Some(m) = min {
                border_w = border_w.max(m);
            }
        }
        let border_w = border_w.max(hpb);
        let content_w = border_w - hpb;

        // horizontal margins (auto margins center / push blocks)
        let (mut ml, mut mr) = (margin.l, margin.r);
        let block_level = s.display.is_block_level();
        if block_level && s.float == Float::None && !s.is_out_of_flow() && a.forced_w.is_none() && (auto[0] || auto[1]) {
            let fixed_l = if auto[0] { 0.0 } else { margin.l };
            let fixed_r = if auto[1] { 0.0 } else { margin.r };
            let free = (a.avail_w - border_w - fixed_l - fixed_r).max(0.0);
            if auto[0] && auto[1] {
                ml = free / 2.0;
                mr = free / 2.0;
            } else if auto[0] {
                ml = free;
            } else {
                mr = free;
            }
        }

        // ---- height ----
        let origin_x = border.l + padding.l;
        let origin_y = border.t + padding.t;
        let ignore_h = self.ignore_height == Some(bx.id) && bx.pseudo == 0;
        let height_resolved = match &s.height {
            _ if ignore_h => None,
            Dim::Len(_, pct) if *pct != 0.0 && a.cb_h.is_none() => None,
            d => d.resolve(a.cb_h.unwrap_or(0.0)),
        };
        let mut ratio_h = false;
        let content_h_known: Option<f32> = if let Some(fh) = a.forced_h {
            Some((fh - vpb).max(0.0))
        } else if let Some(h) = height_resolved {
            let h = h.max(0.0);
            Some(if s.border_box { (h - vpb).max(0.0) } else { h })
        } else if let Some((_, rh)) = rsize {
            Some(rh)
        } else if let Some(r) = s.aspect_ratio
            && r > 0.0
            && s.display != Display::Inline
        {
            ratio_h = true;
            Some(if s.border_box && !s.aspect_auto { (border_w / r - vpb).max(0.0) } else { content_w / r })
        } else {
            None
        };

        // ---- content ----
        let mut content = Out::default();
        let mut info = FlowInfo::default();
        let mut own_floats = Floats::default();
        let is_bfc = s.is_bfc_root() || is_root || fl.is_none();
        let collapse_top = !is_bfc && padding.t == 0.0 && border.t == 0.0;
        let collapse_bottom = !is_bfc
            && padding.b == 0.0
            && border.b == 0.0
            && content_h_known.is_none()
            && s.min_height.resolve(0.0).unwrap_or(0.0) == 0.0;
        let mut content_h;
        if rsize.is_some() {
            content_h = content_h_known.unwrap_or(0.0);
            content = self.paint_replaced(bx, s, content_w, content_h);
            info.first_baseline = content.baseline;
        } else {
            match s.display {
                Display::Flex | Display::InlineFlex => {
                    let (o, h) = self.layout_flex(bx, s, content_w, content_h_known);
                    content_h = h;
                    info.first_baseline = o.baseline;
                    content = o;
                }
                Display::Grid | Display::InlineGrid => {
                    let (o, h) = self.layout_grid(bx, s, content_w, content_h_known);
                    content_h = h;
                    info.first_baseline = o.baseline;
                    content = o;
                }
                Display::Table | Display::InlineTable => {
                    let (o, h) = self.layout_table(bx, s, content_w, border_w);
                    content_h = h;
                    info.first_baseline = o.baseline;
                    content = o;
                }
                _ => {
                    let (floats, fox, foy): (&mut Floats, f32, f32) = match fl {
                        Some((f, x, y)) if !is_bfc => (f, x + origin_x, y + origin_y),
                        _ => (&mut own_floats, 0.0, 0.0),
                    };
                    // a ratio-sized box measures its content without the last child's bottom margin
                    let collapse_bottom = collapse_bottom || (ratio_h && padding.b == 0.0 && border.b == 0.0);
                    let fa = FlowArgs { cw: content_w, collapse_top, collapse_bottom, cb_h: content_h_known };
                    let r = self.layout_flow(bx, s, &fa, floats, fox, foy);
                    content_h = r.h;
                    if is_bfc {
                        content_h = content_h.max(own_floats.bottom(Clear::Both));
                    }
                    info.esc_top = r.esc_top;
                    info.esc_bottom = r.esc_bottom;
                    info.empty = r.empty;
                    info.first_baseline = r.first_baseline;
                    info.last_baseline = r.last_baseline;
                    content.paint = r.paint;
                    content.layers = r.layers;
                    content.abs = r.abs;
                    if s.display == Display::ListItem {
                        self.add_list_marker(bx, s, &mut content.paint, r.first_baseline);
                    }
                }
            }
            if let Some(h) = content_h_known {
                // a height from the aspect ratio still grows to fit the content (automatic minimum)
                content_h = if ratio_h && s.min_height.is_auto() && !s.overflow_y.clips() { h.max(content_h) } else { h };
            }
        }
        let mut border_h = content_h + vpb;
        let cbh = a.cb_h.unwrap_or(0.0);
        let resolve_h = |d: &Dim| match d {
            Dim::Len(_, pct) if *pct != 0.0 && a.cb_h.is_none() => None,
            d => d.resolve(cbh),
        };
        if let Some(m) = resolve_h(&s.max_height) {
            border_h = border_h.min(if s.border_box { m } else { m + vpb });
        }
        if let Some(m) = resolve_h(&s.min_height) {
            border_h = border_h.max(if s.border_box { m } else { m + vpb });
        }
        if let Some(fh) = a.forced_h {
            border_h = fh;
        }
        let border_h = border_h.max(vpb);

        if s.container_type != 0 && bx.pseudo == 0 {
            self.containers.retain(|c| c.0 != bx.id);
            self.containers.push((bx.id, content_w, content_h));
        }
        // ---- assemble ----
        let mut out = Out { w: border_w, h: border_h, ml, mr, ..Default::default() };
        let rect = Rect { x: 0.0, y: 0.0, width: border_w, height: border_h };
        let propagate_bg = is_root || (self.tag(bx) == Some("body") && self.html_bg_none());
        if let Some((lo, _)) = &legend {
            let lh = lo.h + lo.mt + lo.mb;
            let off = if lh > border.t { ((lh - border.t) / 2.0).max(0.0) + 0.0 } else { 0.0 };
            let off = if lh > border.t { math::floor32((lh - border.t) / 2.0) } else { off };
            let x0 = border.l + padding.l + lo.ml;
            self.fieldset_gap = Some((x0, x0 + lo.w, off));
        }
        if s.visibility_visible {
            self.paint_decorations(&mut out.paint, s, rect, propagate_bg, skip);
        }
        self.fieldset_gap = None;
        let clip = (s.overflow_x.clips() || s.overflow_y.clips()) && !is_root && !matches!(s.display, Display::Contents);
        let clip_rect = Rect {
            x: border.l,
            y: border.t,
            width: (border_w - border.h()).max(0.0),
            height: (border_h - border.v()).max(0.0),
        };
        let clip_radius = (s.border_radius - border.l.max(border.t)).max(0.0);
        if clip {
            out.paint.cmds.push(Command::PushClip { rect: clip_rect, radius: clip_radius });
        }
        if s.pointer_events {
            out.paint.hits.push(HitRegion { rect, node: bx.id, group: 0 });
        }
        if let Some((lo, _)) = legend {
            let mut tmp = Out::default();
            let (lw, lml, lmt) = (lo.w, lo.ml, lo.mt);
            let _ = lw;
            tmp.absorb(lo, 0.0, 0.0);
            out.paint.append(tmp.paint, border.l + padding.l + lml, lmt);
            for (z, mut p) in tmp.layers {
                p.translate(border.l + padding.l + lml, lmt);
                out.layers.push((z, p));
            }
        }
        let mut abs = core::mem::take(&mut content.abs);
        let content_layers = core::mem::take(&mut content.layers);
        // a scrolled container moves its content (scroll offsets live in the document)
        let (sx, sy) = if clip { self.doc.scroll.get(&bx.id).copied().unwrap_or((0.0, 0.0)) } else { (0.0, 0.0) };
        let (origin_x, origin_y) = (origin_x - sx, origin_y - sy);
        out.paint.append(content.paint, origin_x, origin_y);
        for (z, mut p) in content_layers {
            p.translate(origin_x, origin_y);
            out.layers.push((z, p));
        }
        for p in abs.iter_mut() {
            p.x += origin_x;
            p.y += origin_y;
        }
        if clip {
            out.paint.cmds.push(Command::PopClip);
        }
        if s.outline_style.visible() && s.outline_width > 0.0 && s.visibility_visible && !is_root {
            let (off, w) = (s.outline_offset, s.outline_width);
            let orect = Rect { x: -off - w, y: -off - w, width: border_w + 2.0 * (off + w), height: border_h + 2.0 * (off + w) };
            let style = match s.outline_style {
                BorderStyle::Dashed => 2,
                BorderStyle::Dotted => 3,
                BorderStyle::Double => 4,
                _ => 1,
            };
            let color = s.outline_color.unwrap_or(s.color);
            out.paint.cmds.push(Command::Border { rect: orect, widths: [w; 4], colors: [color; 4], styles: [style; 4], radius: if s.border_radius > 0.0 { s.border_radius + off + w } else { 0.0 } });
        }
        out.baseline = info.first_baseline.map(|b| b + origin_y);
        out.last_baseline = info.last_baseline.or(info.first_baseline).map(|b| b + origin_y);

        // vertical margins, collapsing through the box edges
        out.mt = if collapse_top { collapse(margin.t, info.esc_top) } else { margin.t };
        out.mb = if collapse_bottom { collapse(margin.b, info.esc_bottom) } else { margin.b };
        out.collapses_through = !is_bfc
            && info.empty
            && border_h <= 0.0
            && content_h_known.is_none()
            && matches!(s.display, Display::Block | Display::ListItem)
            && rsize.is_none();
        if out.collapses_through {
            out.mt = collapse(out.mt, out.mb);
            out.mb = out.mt;
        }

        // positioned boxes are containing blocks for their absolute descendants
        let positioned = s.is_positioned() || !s.transform.is_empty();
        if positioned && !is_root {
            let cb = Rect {
                x: border.l,
                y: border.t,
                width: (border_w - border.h()).max(0.0),
                height: (border_h - border.v()).max(0.0),
            };
            let (own, rest): (Vec<_>, Vec<_>) = abs.into_iter().partition(|p| !p.fixed);
            abs = rest;
            let mark = out.paint.cmds.len();
            self.place_pending(&mut out, own, cb, false);
            // absolute descendants contained by a clipping box are clipped by it too
            if clip && out.paint.cmds.len() > mark {
                out.paint.cmds.insert(mark, Command::PushClip { rect: clip_rect, radius: clip_radius });
                out.paint.cmds.push(Command::PopClip);
            }
        }
        // stacking layers of descendants (positioned, z-index) are clipped as well
        if clip {
            for (_, p) in out.layers.iter_mut() {
                if !p.cmds.is_empty() {
                    p.cmds.insert(0, Command::PushClip { rect: clip_rect, radius: clip_radius });
                    p.cmds.push(Command::PopClip);
                }
            }
        }
        out.abs.append(&mut abs);

        if s.opacity < 1.0 {
            out.paint.apply_opacity(s.opacity);
            for (_, p) in out.layers.iter_mut() {
                p.apply_opacity(s.opacity);
            }
        }
        if !s.transform.is_empty() {
            let m = self.transform_matrix(s, border_w, border_h);
            if m != [1.0, 0.0, 0.0, 1.0, 0.0, 0.0] {
                out.paint.wrap_transform(m);
                for (_, p) in out.layers.iter_mut() {
                    p.wrap_transform(m);
                }
            }
        }
        // z-index also applies to flex and grid items, positioned or not
        let flex_item = || {
            bx.pseudo == 0
                && !s.is_out_of_flow()
                && self.doc.nodes.get(bx.id).and_then(|n| n.parent).is_some_and(|p| matches!(self.st.get(p).display, Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid))
        };
        if s.z_index.is_some() && (positioned || flex_item()) {
            out.z = s.z_index;
        } else if matches!(s.position, Position::Relative | Position::Sticky) && out.z.is_none() && !is_root {
            out.z_auto = true;
        }
        let mut shift = (0.0, 0.0);
        if s.position == Position::Sticky && bx.pseudo == 0 && !is_root && self.viewport_sticky(bx.id) {
            // stuck against the viewport: positioned after layout, at every scroll offset
            if out.z.is_none() {
                out.z = Some(0);
                out.z_auto = false;
            }
            out.group = self.new_group(bx.id, false);
        } else if s.position == Position::Sticky
            && bx.pseudo == 0
            && let Some(o) = self.sticky.and_then(|m| m.get(&bx.id))
        {
            shift.0 += o.0;
            shift.1 += o.1;
        }
        if s.position == Position::Relative {
            let l = s.left.resolve(a.avail_w);
            let r = s.right.resolve(a.avail_w);
            let t = s.top.resolve(cbh);
            let b = s.bottom.resolve(cbh);
            shift.0 += l.or(r.map(|v| -v)).unwrap_or(0.0);
            shift.1 += t.or(b.map(|v| -v)).unwrap_or(0.0);
        }
        shift.0 += s.translate.0.resolve(border_w).unwrap_or(0.0);
        shift.1 += s.translate.1.resolve(border_h).unwrap_or(0.0);
        out.shift = shift;
        out
    }

    /// Combined matrix of the `transform` list around `transform-origin`, in border-box coordinates.
    pub fn transform_matrix(&self, s: &Style, w: f32, h: f32) -> [f32; 6] {
        let mut m = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        for op in &s.transform {
            let o = match op {
                TransformOp::Translate(x, y) => [1.0, 0.0, 0.0, 1.0, x.resolve(w).unwrap_or(0.0), y.resolve(h).unwrap_or(0.0)],
                TransformOp::Scale(x, y) => [*x, 0.0, 0.0, *y, 0.0, 0.0],
                TransformOp::Rotate(r) => {
                    let (sn, cs) = (math::sin(*r as f64) as f32, math::cos(*r as f64) as f32);
                    [cs, sn, -sn, cs, 0.0, 0.0]
                }
                TransformOp::Skew(x, y) => [1.0, math::tan(*y as f64) as f32, math::tan(*x as f64) as f32, 1.0, 0.0, 0.0],
                TransformOp::Matrix(a) => *a,
            };
            m = mat_mul(m, o);
        }
        let ox = s.transform_origin.0.resolve(w).unwrap_or(w / 2.0);
        let oy = s.transform_origin.1.resolve(h).unwrap_or(h / 2.0);
        mat_mul(mat_mul([1.0, 0.0, 0.0, 1.0, ox, oy], m), [1.0, 0.0, 0.0, 1.0, -ox, -oy])
    }

    fn html_bg_none(&self) -> bool {
        let doc = self.doc;
        doc.nodes[doc.root]
            .children
            .iter()
            .copied()
            .find(|&c| doc.nodes[c].tag() == Some("html"))
            .is_some_and(|h| self.st.get(h).background_color == 0)
    }

    pub fn paint_decorations(&mut self, paint: &mut Paint, s: &Style, rect: Rect, propagate_bg: bool, skip: [bool; 4]) {
        let gap = self.fieldset_gap.take();
        let rect = match gap {
            Some((_, _, off)) => Rect { y: rect.y + off, height: (rect.height - off).max(0.0), ..rect },
            None => rect,
        };
        for sh in s.shadows.iter().filter(|x| !x.inset) {
            paint.cmds.push(Command::Shadow {
                rect,
                radius: s.border_radius,
                dx: sh.dx,
                dy: sh.dy,
                blur: sh.blur,
                spread: sh.spread,
                color: sh.color,
                inset: false,
            });
        }
        let (_, _, mut border, _) = self.edges(s, 0.0);
        for (i, w) in [&mut border.t, &mut border.r, &mut border.b, &mut border.l].into_iter().enumerate() {
            if skip[i] {
                *w = 0.0;
            }
        }
        if !propagate_bg {
            if color::alpha(s.background_color) > 0 {
                paint.cmds.push(Command::FillRect { rect, color: s.background_color, radius: s.border_radius });
            }
            self.paint_background_image(paint, s, rect, &border);
        }
        for sh in s.shadows.iter().filter(|x| x.inset) {
            // A huge-spread inset shadow is the "solid overlay" trick (e.g. striped tables).
            if sh.blur == 0.0 && sh.dx == 0.0 && sh.dy == 0.0 && sh.spread >= rect.width.max(rect.height) / 2.0 {
                paint.cmds.push(Command::FillRect { rect, color: sh.color, radius: s.border_radius });
                continue;
            }
            paint.cmds.push(Command::Shadow {
                rect,
                radius: s.border_radius,
                dx: sh.dx,
                dy: sh.dy,
                blur: sh.blur,
                spread: sh.spread,
                color: sh.color,
                inset: true,
            });
        }
        if border.t > 0.0 || border.r > 0.0 || border.b > 0.0 || border.l > 0.0 {
            let mut widths = [border.t, border.r, border.b, border.l];
            let mut styles = [0u8; 4];
            let mut colors = [0u32; 4];
            for i in 0..4 {
                styles[i] = match s.border_style[i] {
                    BorderStyle::None | BorderStyle::Hidden => 0,
                    BorderStyle::Solid => 1,
                    BorderStyle::Dashed => 2,
                    BorderStyle::Dotted => 3,
                    BorderStyle::Double => 4,
                };
                if styles[i] == 0 {
                    widths[i] = 0.0;
                }
                colors[i] = s.border_color[i].unwrap_or(s.color);
            }
            if let Some((gx0, gx1, _)) = gap {
                // top border interrupted by the legend
                let w = widths[0];
                let (x0, x1) = ((gx0 - 2.0).max(rect.x), (gx1 + 2.0).min(rect.x + rect.width));
                if w > 0.0 && x1 > x0 {
                    let seg = |x: f32, width: f32| Command::Border { rect: Rect { x, y: rect.y, width, height: w }, widths: [w, 0.0, 0.0, 0.0], colors, styles, radius: 0.0 };
                    if x0 > rect.x {
                        paint.cmds.push(seg(rect.x, x0 - rect.x));
                    }
                    if rect.x + rect.width > x1 {
                        paint.cmds.push(seg(x1, rect.x + rect.width - x1));
                    }
                    widths[0] = 0.0;
                }
            }
            if s.native_border && widths == [2.0; 4] {
                // native form control: thin rounded border
                paint.cmds.push(Command::Border { rect, widths: [1.0; 4], colors, styles, radius: s.border_radius.max(2.0) });
            } else {
                paint.cmds.push(Command::Border { rect, widths, colors, styles, radius: s.border_radius });
            }
        }
    }

    fn paint_background_image(&mut self, paint: &mut Paint, s: &Style, rect: Rect, border: &Box4) {
        let pad_rect = Rect {
            x: rect.x + border.l,
            y: rect.y + border.t,
            width: (rect.width - border.h()).max(0.0),
            height: (rect.height - border.v()).max(0.0),
        };
        match &s.background_image {
            BgImage::None => {}
            BgImage::Gradient(g) => {
                let n = g.stops.len();
                let mut stops: Vec<(f32, Color)> = Vec::with_capacity(n);
                for (i, (c, p)) in g.stops.iter().enumerate() {
                    let pos = p.unwrap_or(if n > 1 { i as f32 / (n - 1) as f32 } else { 0.0 });
                    stops.push((pos.clamp(0.0, 1.0), *c));
                }
                paint.cmds.push(Command::Gradient { rect: pad_rect, angle: g.angle, radial: g.radial, stops, radius: s.border_radius });
            }
            BgImage::Url(url) => {
                if pad_rect.width <= 0.0 || pad_rect.height <= 0.0 {
                    return;
                }
                let natural = self.fonts.image_size(url);
                let (iw, ih) = match (&s.background_size, natural) {
                    (BgSize::Cover | BgSize::Contain, Some((w, h))) if w > 0.0 && h > 0.0 => {
                        let sx = pad_rect.width / w;
                        let sy = pad_rect.height / h;
                        let k = if matches!(s.background_size, BgSize::Cover) { sx.max(sy) } else { sx.min(sy) };
                        (w * k, h * k)
                    }
                    (BgSize::Cover | BgSize::Contain, _) => (pad_rect.width, pad_rect.height),
                    (BgSize::Explicit(w, h), nat) => {
                        let rw = w.resolve(pad_rect.width);
                        let rh = h.resolve(pad_rect.height);
                        match (rw, rh, nat) {
                            (Some(a), Some(b), _) => (a, b),
                            (Some(a), None, Some((nw, nh))) if nw > 0.0 => (a, a * nh / nw),
                            (None, Some(b), Some((nw, nh))) if nh > 0.0 => (b * nw / nh, b),
                            (Some(a), None, None) => (a, a),
                            (None, Some(b), None) => (b, b),
                            _ => nat.unwrap_or((pad_rect.width, pad_rect.height)),
                        }
                    }
                    (_, Some((w, h))) => (w, h),
                    (_, None) => {
                        paint.cmds.push(Command::Image { rect: pad_rect, src: url.clone(), link: None, opacity: 1.0 });
                        return;
                    }
                };
                if iw <= 0.0 || ih <= 0.0 {
                    return;
                }
                let px = s.background_position.0.resolve(pad_rect.width - iw).unwrap_or(0.0);
                let py = s.background_position.1.resolve(pad_rect.height - ih).unwrap_or(0.0);
                let (rx, ry) = match s.background_repeat {
                    BgRepeat::Repeat => (true, true),
                    BgRepeat::RepeatX => (true, false),
                    BgRepeat::RepeatY => (false, true),
                    BgRepeat::NoRepeat => (false, false),
                };
                let start_x = if rx { px - math::ceil32(px / iw) * iw } else { px };
                let start_y = if ry { py - math::ceil32(py / ih) * ih } else { py };
                let cols = if rx { math::ceil32((pad_rect.width - start_x) / iw).max(1.0) as usize } else { 1 };
                let rows = if ry { math::ceil32((pad_rect.height - start_y) / ih).max(1.0) as usize } else { 1 };
                if cols * rows > 400 {
                    paint.cmds.push(Command::Image { rect: pad_rect, src: url.clone(), link: None, opacity: 1.0 });
                    return;
                }
                paint.cmds.push(Command::PushClip { rect: pad_rect, radius: s.border_radius });
                for r in 0..rows {
                    for c in 0..cols {
                        paint.cmds.push(Command::Image {
                            rect: Rect { x: pad_rect.x + start_x + c as f32 * iw, y: pad_rect.y + start_y + r as f32 * ih, width: iw, height: ih },
                            src: url.clone(),
                            link: None,
                            opacity: 1.0,
                        });
                    }
                }
                paint.cmds.push(Command::PopClip);
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct FlowInfo {
    pub esc_top: f32,
    pub esc_bottom: f32,
    pub empty: bool,
    pub first_baseline: Option<f32>,
    pub last_baseline: Option<f32>,
}

pub(crate) struct FlowArgs {
    pub cw: f32,
    pub collapse_top: bool,
    pub collapse_bottom: bool,
    pub cb_h: Option<f32>,
}

pub(crate) struct Flow {
    pub h: f32,
    pub esc_top: f32,
    pub esc_bottom: f32,
    pub empty: bool,
    pub paint: Paint,
    pub layers: Vec<(i32, Paint)>,
    pub abs: Vec<Pending>,
    pub first_baseline: Option<f32>,
    pub last_baseline: Option<f32>,
}

/// An item of the flattened child stream of a block container.
pub(crate) enum FlowItem {
    Inline(crate::layout_inline::Item),
    Block(Bx),
    Float(Bx),
    Abs(Bx),
}

impl<'a> Ctx<'a> {
    /// Block formatting of `bx`'s in-flow children.
    pub fn layout_flow(&mut self, bx: Bx, s: &'a Style, fa: &FlowArgs, fl: &mut Floats, fox: f32, foy: f32) -> Flow {
        let items = self.flatten(bx);
        self.layout_flow_items(items, s, fa, fl, fox, foy)
    }

    pub fn layout_flow_items(&mut self, items: Vec<FlowItem>, s: &'a Style, fa: &FlowArgs, fl: &mut Floats, fox: f32, foy: f32) -> Flow {
        let cw = fa.cw;
        let mut flow = Flow {
            h: 0.0,
            esc_top: 0.0,
            esc_bottom: 0.0,
            empty: true,
            paint: Paint::default(),
            layers: Vec::new(),
            abs: Vec::new(),
            first_baseline: None,
            last_baseline: None,
        };
        let mut float_paint = Paint::default();
        let mut cursor = 0.0f32;
        let mut pending = 0.0f32;
        let mut at_top = true;
        let mut baseline_set = false;
        let mut run: Vec<crate::layout_inline::Item> = Vec::new();

        macro_rules! flush_run {
            () => {
                if !run.is_empty() {
                    let items = core::mem::take(&mut run);
                    let escapes = at_top && fa.collapse_top;
                    let top_pad = if escapes { 0.0 } else { pending };
                    let y0 = cursor + top_pad;
                    let mut r = self.layout_inline_run(items, s, cw, fa.cb_h, foy + y0, fl, fox);
                    self.place_inline_cb_abs(&mut r);
                    flow.paint.append(r.paint, 0.0, y0);
                    float_paint.append(r.float_paint, 0.0, y0);
                    for (z, mut p) in r.layers {
                        p.translate(0.0, y0);
                        flow.layers.push((z, p));
                    }
                    for mut p in r.abs {
                        p.y += y0;
                        flow.abs.push(p);
                    }
                    if !r.empty {
                        if escapes {
                            flow.esc_top = collapse(flow.esc_top, pending);
                        }
                        if !baseline_set {
                            flow.first_baseline = r.first_baseline.map(|b| b + y0);
                            baseline_set = true;
                        }
                        flow.last_baseline = r.last_baseline.map(|b| b + y0);
                        cursor = y0 + r.h;
                        pending = 0.0;
                        at_top = false;
                        flow.empty = false;
                    }
                }
            };
        }

        for item in items {
            match item {
                FlowItem::Inline(i) => run.push(i),
                FlowItem::Abs(b) => {
                    if run.iter().all(|i| i.is_collapsible_space()) {
                        run.clear();
                        let y = if at_top && fa.collapse_top { cursor } else { cursor + pending };
                        flow.abs.push(Pending { bx: b, x: 0.0, y, fixed: self.style(b).position == Position::Fixed });
                    } else {
                        run.push(crate::layout_inline::Item::Abs(b));
                    }
                }
                FlowItem::Float(b) => {
                    if run.iter().all(|i| i.is_collapsible_space()) {
                        run.clear();
                        let y = if at_top && fa.collapse_top { cursor } else { cursor + pending };
                        let (o, x, fy) = self.place_float(b, cw, fa.cb_h, fl, fox, foy + y);
                        let mut tmp = Out::default();
                        tmp.absorb(o, x, fy - foy);
                        float_paint.append(tmp.paint, 0.0, 0.0);
                        flow.layers.extend(tmp.layers);
                        flow.abs.extend(tmp.abs);
                    } else {
                        run.push(crate::layout_inline::Item::Float(b));
                    }
                }
                FlowItem::Block(b) => {
                    flush_run!();
                    let cs = self.style(b);
                    if cs.clear != Clear::None {
                        let target = fl.bottom(cs.clear) - foy;
                        if target > cursor + pending {
                            cursor = target;
                            pending = 0.0;
                            at_top = false;
                            flow.empty = false;
                        }
                    }
                    let (cm, _, _, cauto) = self.edges(cs, cw);
                    let est_top = cursor + collapse(pending, cm.t);
                    let est_left = if cauto[0] { 0.0 } else { cm.l };
                    let mut args = Args::block(cw, fa.cb_h);
                    let mut x_off = 0.0;
                    // Boxes that establish a BFC do not overlap floats: shrink beside them.
                    if cs.is_bfc_root() && cs.float == Float::None && !fl.list.is_empty() {
                        let (l, r) = fl.avail(foy + est_top, 1.0, fox, fox + cw);
                        if l > fox || r < fox + cw {
                            args.avail_w = (r - l).max(0.0);
                            x_off = l - fox;
                        }
                    }
                    let out = self.layout_box(b, &args, Some((&mut *fl, fox + est_left + x_off, foy + est_top)), false);
                    if out.collapses_through && out.paint.cmds.is_empty() && out.abs.is_empty() && out.layers.is_empty() {
                        pending = collapse(pending, out.mt);
                        let at = cursor + pending;
                        flow.paint.hits.extend(out.paint.hits.into_iter().map(|mut h| {
                            h.rect.y += at;
                            h
                        }));
                        if at_top && fa.collapse_top {
                            flow.esc_top = pending;
                        }
                        continue;
                    }
                    let gap_before = if at_top && fa.collapse_top {
                        flow.esc_top = collapse(flow.esc_top, out.mt);
                        0.0
                    } else {
                        collapse(pending, out.mt)
                    };
                    let y = cursor + gap_before;
                    let x = out.ml + x_off;
                    if !baseline_set && out.baseline.is_some() {
                        flow.first_baseline = out.baseline.map(|bl| bl + y + out.shift.1);
                        baseline_set = true;
                    }
                    if out.last_baseline.is_some() {
                        flow.last_baseline = out.last_baseline.map(|bl| bl + y + out.shift.1);
                    }
                    let (h, mb) = (out.h, out.mb);
                    let mut sub = Out::default();
                    sub.absorb(out, 0.0, 0.0);
                    flow.paint.append(sub.paint, x, y);
                    for (z, mut p) in sub.layers {
                        p.translate(x, y);
                        flow.layers.push((z, p));
                    }
                    for mut p in sub.abs {
                        p.x += x;
                        p.y += y;
                        flow.abs.push(p);
                    }
                    cursor = y + h;
                    pending = mb;
                    at_top = false;
                    flow.empty = false;
                }
            }
        }
        flush_run!();
        if fa.collapse_bottom && !at_top {
            flow.esc_bottom = pending;
            flow.h = cursor;
        } else if fa.collapse_bottom {
            flow.esc_top = collapse(flow.esc_top, pending);
            flow.h = 0.0;
        } else {
            flow.h = cursor + pending;
        }
        flow.paint.append(float_paint, 0.0, 0.0);
        flow
    }

    /// Lay out a float and register it. Returns the box and its border-box origin in flow
    /// coordinates (x relative to the flow's content box, `y` in BFC coordinates).
    pub fn place_float(&mut self, b: Bx, cw: f32, cb_h: Option<f32>, fl: &mut Floats, fox: f32, y_bfc: f32) -> (Out, f32, f32) {
        let s = self.style(b);
        let args = Args { avail_w: cw, cb_h, forced_w: None, forced_h: None, shrink: true };
        let out = self.layout_box(b, &args, None, false);
        let (m, _, _, _) = self.edges(s, cw);
        let outer_w = out.w + m.l + m.r;
        let outer_h = out.h + m.t + m.b;
        let is_left = s.float == Float::Left;
        let mut y = y_bfc.max(fl.last_top());
        if s.clear != Clear::None {
            y = y.max(fl.bottom(s.clear));
        }
        let mut guard = 0;
        let x = loop {
            let (l, r) = fl.avail(y, outer_h, fox, fox + cw);
            let fits = outer_w <= r - l + 0.01;
            let next = if fits || guard > 200 { None } else { fl.next_bottom(y, outer_h) };
            match next {
                Some(nb) if nb > y => {
                    y = nb;
                    guard += 1;
                }
                _ => break if is_left { l } else { (r - outer_w).max(l) },
            }
        };
        fl.list.push(FloatBox { x0: x, x1: x + outer_w, y0: y, y1: y + outer_h, left: is_left });
        (out, x - fox + m.l, y + m.t)
    }
}

/// Where `position: sticky` boxes stick, given a layout without sticky offsets: each box moves to
/// stay `top`/`bottom`/`left`/`right` inside its nearest scrollport (the viewport or an overflow
/// container) without leaving its containing block.
/// Fill in what viewport-sticky groups need to be placed at any scroll offset (from the
/// unshifted layout), then place everything for the current scroll offset.
pub fn init_scroll_groups(doc: &Document, styles: &Styles, viewport: Viewport, list: &mut DisplayList) {
    if list.groups.is_empty() {
        return;
    }
    let first = |list: &DisplayList, node: NodeId| list.hit_regions.iter().find(|h| h.node == node).map(|h| h.rect);
    for i in 0..list.groups.len() {
        let g = list.groups[i];
        if g.fixed {
            continue;
        }
        let Some(r) = list.hit_regions.iter().find(|h| h.node == g.node && h.group == g.id).map(|h| h.rect) else { continue };
        let s = styles.get(g.node);
        let mut cb = Rect { x: -1e9, y: -1e9, width: 2e9, height: 2e9 };
        if let Some(parent) = doc.nodes[g.node].parent
            && let Some(pr) = first(list, parent)
        {
            let ps = styles.get(parent);
            let bw = |i: usize| if ps.border_style[i].visible() { ps.border_width[i] } else { 0.0 };
            let pad = |i: usize| ps.padding[i].resolve(pr.width).unwrap_or(0.0);
            cb = Rect { x: pr.x + bw(3) + pad(3), y: pr.y + bw(0) + pad(0), width: (pr.width - bw(1) - bw(3) - pad(1) - pad(3)).max(0.0), height: (pr.height - bw(0) - bw(2) - pad(0) - pad(2)).max(0.0) };
        }
        let g = &mut list.groups[i];
        g.natural = r;
        g.cb = cb;
        g.insets = [s.top.resolve(viewport.height), s.right.resolve(viewport.width), s.bottom.resolve(viewport.height), s.left.resolve(viewport.width)];
    }
    let sp = list.scroll_pos;
    list.rescroll(sp, viewport.width, viewport.height);
}

pub fn sticky_offsets(doc: &Document, styles: &Styles, viewport: Viewport, list: &DisplayList) -> alloc::collections::BTreeMap<NodeId, (f32, f32)> {
    let mut out = alloc::collections::BTreeMap::new();
    let mut boxes: alloc::collections::BTreeMap<NodeId, Rect> = alloc::collections::BTreeMap::new();
    for h in &list.hit_regions {
        boxes.entry(h.node).or_insert(h.rect);
    }
    let (sx, sy) = doc.scroll.get(&doc.root).copied().unwrap_or((0.0, 0.0));
    for (&id, &r) in &boxes {
        if id >= doc.nodes.len() || styles.get(id).position != Position::Sticky || list.groups.iter().any(|g| g.node == id) {
            continue;
        }
        let s = styles.get(id);
        // nearest scroll container ancestor, else the viewport
        let mut area = Rect { x: sx, y: sy, width: viewport.width, height: viewport.height };
        let mut cur = doc.nodes[id].parent;
        while let Some(p) = cur {
            if let Some(sc) = list.scrollers.iter().find(|sc| sc.node == p) {
                area = sc.port;
                break;
            }
            cur = doc.nodes[p].parent;
        }
        // containing block: the parent's content box
        let Some(parent) = doc.nodes[id].parent else { continue };
        let Some(&pr) = boxes.get(&parent) else { continue };
        let ps = styles.get(parent);
        let bw = |i: usize| if ps.border_style[i].visible() { ps.border_width[i] } else { 0.0 };
        let pad = |i: usize| ps.padding[i].resolve(pr.width).unwrap_or(0.0);
        let cb = Rect { x: pr.x + bw(3) + pad(3), y: pr.y + bw(0) + pad(0), width: (pr.width - bw(1) - bw(3) - pad(1) - pad(3)).max(0.0), height: (pr.height - bw(0) - bw(2) - pad(0) - pad(2)).max(0.0) };
        let (mut dx, mut dy) = (0.0f32, 0.0f32);
        if let Some(t) = s.top.resolve(area.height) {
            if r.y < area.y + t {
                dy = (area.y + t - r.y).min((cb.y + cb.height - r.y - r.height).max(0.0));
            }
        } else if let Some(b) = s.bottom.resolve(area.height) {
            let limit = area.y + area.height - b;
            if r.y + r.height > limit {
                dy = -((r.y + r.height - limit).min((r.y - cb.y).max(0.0)));
            }
        }
        if let Some(l) = s.left.resolve(area.width) {
            if r.x < area.x + l {
                dx = (area.x + l - r.x).min((cb.x + cb.width - r.x - r.width).max(0.0));
            }
        } else if let Some(rr) = s.right.resolve(area.width) {
            let limit = area.x + area.width - rr;
            if r.x + r.width > limit {
                dx = -((r.x + r.width - limit).min((r.x - cb.x).max(0.0)));
            }
        }
        if dx != 0.0 || dy != 0.0 {
            out.insert(id, (dx, dy));
        }
    }
    out
}
