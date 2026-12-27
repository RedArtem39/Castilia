//! SVG rendering for `<img src=*.svg>`, CSS images and inline `<svg>` (which layout turns into an
//! SVG image). Supported: `svg` (nested viewports, `viewBox`, `preserveAspectRatio`), `g`, `use`,
//! `symbol`, `defs`, basic shapes, `path` (full path syntax), fills and strokes with opacity,
//! `fill-rule`, transforms, linear and radial gradients, presentation attributes, `style`
//! attributes and simple `<style>` rules (type, class, id selectors). Not yet: text, filters,
//! masks, patterns, markers, clip paths.
use super::path::{Mat, Path, Pt, pt};
use crate::dom::{Document, NodeId, NodeKind};
use crate::math;
use alloc::{collections::BTreeMap, string::{String, ToString}, vec::Vec};

pub struct Svg {
    doc: Document,
    root: NodeId,
    /// Intrinsic size (width/height attributes, else the viewBox, else 300x150).
    pub width: f32,
    pub height: f32,
    view_box: Option<[f32; 4]>,
    ids: BTreeMap<String, NodeId>,
    rules: Vec<(Sel, Vec<(String, String)>)>,
}

#[derive(Debug)]
enum Sel {
    Tag(String),
    Class(String),
    Id(String),
    TagClass(String, String),
}

fn attr<'a>(doc: &'a Document, id: NodeId, name: &str) -> Option<&'a str> {
    match &doc.nodes[id].kind {
        NodeKind::Element { attributes, .. } => attributes.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str()),
        _ => None,
    }
}

fn tag(doc: &Document, id: NodeId) -> String {
    doc.nodes[id].tag().unwrap_or("").to_ascii_lowercase()
}

fn number(s: &str) -> Option<f32> {
    let s = s.trim();
    let s = s.strip_suffix("px").unwrap_or(s);
    s.parse::<f32>().ok()
}

/// A length that may be a percentage of `of`.
fn length(s: &str, of: f32) -> Option<f32> {
    let s = s.trim();
    if let Some(p) = s.strip_suffix('%') {
        return p.trim().parse::<f32>().ok().map(|v| v * of / 100.0);
    }
    if let Some(e) = s.strip_suffix("em") {
        return e.trim().parse::<f32>().ok().map(|v| v * 16.0);
    }
    if let Some(v) = s.strip_suffix("pt") {
        return v.trim().parse::<f32>().ok().map(|v| v * 4.0 / 3.0);
    }
    number(s).or_else(|| transform_arg(s, false))
}

fn numbers(s: &str) -> Vec<f32> {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && (b[i] == b',' || b[i].is_ascii_whitespace()) {
            i += 1;
        }
        let start = i;
        if i < b.len() && (b[i] == b'-' || b[i] == b'+') {
            i += 1;
        }
        let mut dot = false;
        while i < b.len() && (b[i].is_ascii_digit() || (b[i] == b'.' && !dot)) {
            dot |= b[i] == b'.';
            i += 1;
        }
        if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
            i += 1;
            if i < b.len() && (b[i] == b'-' || b[i] == b'+') {
                i += 1;
            }
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
        }
        if i == start {
            i += 1;
            continue;
        }
        if let Ok(v) = s[start..i].parse::<f32>() {
            out.push(v);
        }
    }
    out
}

impl Svg {
    pub fn parse(bytes: &[u8]) -> Option<Svg> {
        let text = core::str::from_utf8(bytes).ok()?;
        let doc = crate::xml::parse(text).or_else(|| {
            // tolerate HTML-ish SVG (unquoted attributes, entities) through the HTML parser
            let d = crate::html::parse(text);
            d.nodes.iter().position(|n| n.tag() == Some("svg")).map(|_| d)
        })?;
        let root = doc.nodes.iter().enumerate().find(|(i, n)| n.tag().is_some_and(|t| t.eq_ignore_ascii_case("svg")) && doc.is_connected(*i)).map(|(i, _)| i)?;
        let vb = attr(&doc, root, "viewBox").map(numbers).filter(|v| v.len() == 4 && v[2] > 0.0 && v[3] > 0.0).map(|v| [v[0], v[1], v[2], v[3]]);
        let mut w = attr(&doc, root, "width").and_then(|v| length(v, 300.0));
        let mut h = attr(&doc, root, "height").and_then(|v| length(v, 150.0));
        if attr(&doc, root, "width").is_some_and(|v| v.trim().ends_with('%')) {
            w = None;
        }
        if attr(&doc, root, "height").is_some_and(|v| v.trim().ends_with('%')) {
            h = None;
        }
        let (width, height) = match (w, h, vb) {
            (Some(w), Some(h), _) => (w, h),
            (Some(w), None, Some(v)) => (w, w * v[3] / v[2]),
            (None, Some(h), Some(v)) => (h * v[2] / v[3], h),
            (None, None, Some(v)) => (v[2], v[3]),
            (w, h, None) => (w.unwrap_or(300.0), h.unwrap_or(150.0)),
        };
        let mut ids = BTreeMap::new();
        let mut rules = Vec::new();
        for (i, n) in doc.nodes.iter().enumerate() {
            if let Some(v) = attr(&doc, i, "id") {
                ids.entry(String::from(v)).or_insert(i);
            }
            if n.tag().is_some_and(|t| t.eq_ignore_ascii_case("style")) {
                rules.extend(parse_rules(&doc.text_content(i).unwrap_or_default()));
            }
        }
        Some(Svg { doc, root, width, height, view_box: vb, ids, rules })
    }

    /// Paint the image so that its viewport fills `dst` (in the coordinate space of `base`),
    /// calling `fill` with device-space paths and a paint for each shape.
    pub fn render(&self, base: &Mat, dst: (f32, f32, f32, f32), opacity: f32, out: &mut dyn FnMut(Path, &Paint, bool)) {
        let m = base.then(&Mat::translate(dst.0, dst.1)).then(&self.viewport_transform(self.root, dst.2, dst.3));
        let mut style = Style { opacity, ..Style::default() };
        // the root's own presentation attributes and style apply to its content
        for (k, v) in self.declarations(self.root) {
            if k != "opacity" {
                style.apply(&k, &v, self);
            }
        }
        let mut depth = 0;
        self.children(self.root, &m, &style, out, &mut depth, dst.2, dst.3);
    }

    fn viewport_transform(&self, node: NodeId, w: f32, h: f32) -> Mat {
        let vb = if node == self.root { self.view_box } else { attr(&self.doc, node, "viewBox").map(numbers).filter(|v| v.len() == 4 && v[2] > 0.0 && v[3] > 0.0).map(|v| [v[0], v[1], v[2], v[3]]) };
        let Some(v) = vb else {
            // no viewBox: user units stay CSS pixels whatever size the box has (content is clipped, not scaled)
            let _ = (w, h);
            return Mat::IDENTITY;
        };
        let par = attr(&self.doc, node, "preserveAspectRatio").unwrap_or("xMidYMid meet");
        let (sx, sy) = (w / v[2], h / v[3]);
        if par.trim().starts_with("none") {
            return Mat([sx, 0.0, 0.0, sy, -v[0] * sx, -v[1] * sy]);
        }
        let s = if par.contains("slice") { sx.max(sy) } else { sx.min(sy) };
        let (ax, ay) = {
            let a = par.split_whitespace().next().unwrap_or("xMidYMid");
            let fx = if a.contains("xMin") { 0.0 } else if a.contains("xMax") { 1.0 } else { 0.5 };
            let fy = if a.contains("YMin") { 0.0 } else if a.contains("YMax") { 1.0 } else { 0.5 };
            (fx * (w - v[2] * s), fy * (h - v[3] * s))
        };
        Mat([s, 0.0, 0.0, s, ax - v[0] * s, ay - v[1] * s])
    }

    #[allow(clippy::too_many_arguments)]
    fn children(&self, node: NodeId, m: &Mat, style: &Style, out: &mut dyn FnMut(Path, &Paint, bool), depth: &mut u32, vw: f32, vh: f32) {
        *depth += 1;
        if *depth < 64 {
            for &c in &self.doc.nodes[node].children {
                self.element(c, m, style, out, depth, vw, vh);
            }
        }
        *depth -= 1;
    }

    /// Declarations that apply to `node`: presentation attributes, then `<style>` rules, then the
    /// `style` attribute.
    fn declarations(&self, node: NodeId) -> Vec<(String, String)> {
        let mut out = Vec::new();
        if let NodeKind::Element { attributes, .. } = &self.doc.nodes[node].kind {
            for (k, v) in attributes {
                out.push((k.to_ascii_lowercase(), v.clone()));
            }
        }
        let t = tag(&self.doc, node);
        let classes: Vec<&str> = attr(&self.doc, node, "class").map(|c| c.split_whitespace().collect()).unwrap_or_default();
        let id = attr(&self.doc, node, "id");
        for (sel, decls) in &self.rules {
            let hit = match sel {
                Sel::Tag(x) => *x == t,
                Sel::Class(c) => classes.contains(&c.as_str()),
                Sel::Id(i) => id == Some(i.as_str()),
                Sel::TagClass(x, c) => *x == t && classes.contains(&c.as_str()),
            };
            if hit {
                out.extend(decls.iter().cloned());
            }
        }
        if let Some(s) = attr(&self.doc, node, "style") {
            out.extend(parse_decls(s));
        }
        out
    }

    /// Applies `clip-path="url(#id)"` (user-space clip paths) around the element's own painting.
    #[allow(clippy::too_many_arguments)]
    fn element(&self, node: NodeId, m: &Mat, parent: &Style, out: &mut dyn FnMut(Path, &Paint, bool), depth: &mut u32, vw: f32, vh: f32) {
        let clip = attr(&self.doc, node, "clip-path").map(|s| s.to_string()).or_else(|| {
            attr(&self.doc, node, "style").and_then(|st| parse_decls(st).into_iter().rev().find(|(k, _)| k == "clip-path").map(|(_, v)| v))
        });
        let target = clip.as_deref().and_then(|c| c.trim().strip_prefix("url(")).and_then(|c| c.strip_suffix(')')).map(|c| c.trim().trim_matches(|ch| ch == '"' || ch == '\'').trim_start_matches('#').to_string()).and_then(|id| self.ids.get(&id).copied()).filter(|&c| tag(&self.doc, c) == "clippath");
        let Some(cp) = target.filter(|_| *depth < 32) else {
            return self.element_inner(node, m, parent, out, depth, vw, vh);
        };
        let mut em = *m;
        if let Some(tf) = self.declarations(node).iter().rev().find(|(k, _)| k == "transform").map(|(_, v)| v.clone()) {
            em = em.then(&parse_transform(&tf));
        }
        if let Some(tf) = attr(&self.doc, cp, "transform") {
            em = em.then(&parse_transform(tf));
        }
        let mut region = Path::new();
        {
            let mut collect = |p: Path, _: &Paint, _: bool| region.contours.extend(p.contours);
            *depth += 1;
            let st = Style::default();
            for &c in &self.doc.nodes[cp].children {
                self.element_inner(c, &em, &st, &mut collect, depth, vw, vh);
            }
            *depth -= 1;
        }
        let big = super::path::IRect { x0: -16384, y0: -16384, x1: 16384, y1: 16384 };
        let Some(mask) = super::path::fill_mask_rule(&region, big, false) else { return };
        let mask = alloc::rc::Rc::new(mask);
        let mut clipped = |p: Path, paint: &Paint, eo: bool| {
            out(p, &Paint::Clipped { inner: alloc::boxed::Box::new(paint.clone()), clip: mask.clone() }, eo);
        };
        self.element_inner(node, m, parent, &mut clipped, depth, vw, vh)
    }

    #[allow(clippy::too_many_arguments)]
    fn element_inner(&self, node: NodeId, m: &Mat, parent: &Style, out: &mut dyn FnMut(Path, &Paint, bool), depth: &mut u32, vw: f32, vh: f32) {
        let t = tag(&self.doc, node);
        if t.is_empty() || matches!(t.as_str(), "defs" | "style" | "title" | "desc" | "metadata" | "lineargradient" | "radialgradient" | "clippath" | "mask" | "pattern" | "filter" | "symbol" | "marker" | "script") {
            return;
        }
        let decls = self.declarations(node);
        let mut st = parent.inherit();
        for (k, v) in &decls {
            st.apply(k, v, self);
        }
        if st.display_none {
            return;
        }
        let mut m = *m;
        // the last valid declaration wins (an invalid `style` transform falls back to the attribute)
        let n_attrs = match &self.doc.nodes[node].kind {
            NodeKind::Element { attributes, .. } => attributes.len(),
            _ => 0,
        };
        let css_t = decls[n_attrs.min(decls.len())..].iter().rev().filter(|(k, _)| k == "transform").find_map(|(_, v)| parse_transform_list(v, vw, vh, true));
        let attr_t = || attr(&self.doc, node, "transform").map(|v| parse_transform_list(v, vw, vh, false).unwrap_or(Mat::IDENTITY));
        if let Some(t) = css_t.or_else(attr_t) {
            match decls.iter().rev().find(|(k, _)| k == "transform-origin").map(|(_, v)| parse_origin(v, vw, vh)) {
                Some((ox, oy)) => m = m.then(&Mat::translate(ox, oy)).then(&t).then(&Mat::translate(-ox, -oy)),
                None => m = m.then(&t),
            }
        }
        let get = |name: &str, of: f32| decls.iter().rev().find(|(k, _)| k == name).and_then(|(_, v)| length(v, of)).unwrap_or(0.0);
        let diag = math::sqrt32((vw * vw + vh * vh) / 2.0);
        let shape = match t.as_str() {
            "g" | "a" | "switch" => {
                self.children(node, &m, &st, out, depth, vw, vh);
                return;
            }
            "svg" => {
                let (x, y) = (get("x", vw), get("y", vh));
                let w = decls.iter().rev().find(|(k, _)| k == "width").and_then(|(_, v)| length(v, vw)).unwrap_or(vw);
                let h = decls.iter().rev().find(|(k, _)| k == "height").and_then(|(_, v)| length(v, vh)).unwrap_or(vh);
                let inner = m.then(&Mat::translate(x, y)).then(&self.viewport_transform(node, w, h));
                self.children(node, &inner, &st, out, depth, w, h);
                return;
            }
            "use" => {
                let href = decls.iter().rev().find(|(k, _)| k == "href" || k == "xlink:href").map(|(_, v)| v.trim_start_matches('#').to_string());
                if let Some(target) = href.and_then(|h| self.ids.get(&h).copied())
                    && *depth < 32
                {
                    let (x, y) = (get("x", vw), get("y", vh));
                    let um = m.then(&Mat::translate(x, y));
                    *depth += 1;
                    if tag(&self.doc, target) == "symbol" {
                        let w = decls.iter().rev().find(|(k, _)| k == "width").and_then(|(_, v)| length(v, vw)).unwrap_or(vw);
                        let h = decls.iter().rev().find(|(k, _)| k == "height").and_then(|(_, v)| length(v, vh)).unwrap_or(vh);
                        let inner = um.then(&self.viewport_transform(target, w, h));
                        self.children(target, &inner, &st, out, depth, w, h);
                    } else {
                        self.element(target, &um, &st, out, depth, vw, vh);
                    }
                    *depth -= 1;
                }
                return;
            }
            "rect" => {
                let (x, y, w, h) = (get("x", vw), get("y", vh), get("width", vw), get("height", vh));
                if w <= 0.0 || h <= 0.0 {
                    return;
                }
                let rx_raw = decls.iter().rev().find(|(k, _)| k == "rx").and_then(|(_, v)| length(v, vw));
                let ry_raw = decls.iter().rev().find(|(k, _)| k == "ry").and_then(|(_, v)| length(v, vh));
                let rx = rx_raw.or(ry_raw).unwrap_or(0.0).min(w / 2.0);
                let ry = ry_raw.or(rx_raw).unwrap_or(0.0).min(h / 2.0);
                Path::rounded_rect(x, y, w, h, [(rx, ry); 4])
            }
            "circle" => {
                let r = get("r", diag);
                if r <= 0.0 {
                    return;
                }
                ellipse(get("cx", vw), get("cy", vh), r, r)
            }
            "ellipse" => {
                let (rx, ry) = (get("rx", vw), get("ry", vh));
                if rx <= 0.0 || ry <= 0.0 {
                    return;
                }
                ellipse(get("cx", vw), get("cy", vh), rx, ry)
            }
            "line" => {
                let mut p = Path::new();
                p.move_to(pt(get("x1", vw), get("y1", vh)));
                p.line_to(pt(get("x2", vw), get("y2", vh)));
                st.fill = PaintSrc::None;
                return self.emit(p, &st, &m, out, false);
            }
            "polyline" | "polygon" => {
                let v = decls.iter().rev().find(|(k, _)| k == "points").map(|(_, v)| numbers(v)).unwrap_or_default();
                if v.len() < 4 {
                    return;
                }
                let mut p = Path::new();
                p.move_to(pt(v[0], v[1]));
                for c in v[2..].chunks_exact(2) {
                    p.line_to(pt(c[0], c[1]));
                }
                return self.emit(p, &st, &m, out, t == "polygon");
            }
            "path" => {
                let d = decls.iter().rev().find(|(k, _)| k == "d").map(|(_, v)| v.as_str()).unwrap_or("");
                let (p, closed) = parse_path(d);
                return self.emit_parts(p, closed, &st, &m, out);
            }
            _ => return,
        };
        self.emit(shape, &st, &m, out, true);
    }

    fn emit(&self, p: Path, st: &Style, m: &Mat, out: &mut dyn FnMut(Path, &Paint, bool), closed: bool) {
        let n = p.contours.len();
        self.emit_parts(p, alloc::vec![closed; n], st, m, out);
    }

    fn emit_parts(&self, p: Path, closed: Vec<bool>, st: &Style, m: &Mat, out: &mut dyn FnMut(Path, &Paint, bool)) {
        if st.hidden {
            return;
        }
        let scale = m.scale();
        if let Some(paint) = self.paint(&st.fill, st.fill_opacity * st.opacity, m, &p) {
            let mut f = Path::with_tolerance(0.2 / scale);
            f.contours = p.contours.clone();
            f.transform(m);
            out(f, &paint, st.even_odd);
        }
        if st.stroke_width > 0.0
            && let Some(paint) = self.paint(&st.stroke, st.stroke_opacity * st.opacity, m, &p)
        {
            let mut s = stroke(&p, &closed, st.stroke_width / 2.0, st.round_join, st.cap);
            s.transform(m);
            out(s, &paint, false);
        }
    }

    fn paint(&self, src: &PaintSrc, opacity: f32, m: &Mat, p: &Path) -> Option<Paint> {
        let a = |c: u32| -> u32 {
            let al = ((c >> 24) as f32 * opacity.clamp(0.0, 1.0) + 0.5) as u32;
            al.min(255) << 24 | (c & 0xffffff)
        };
        match src {
            PaintSrc::None => None,
            PaintSrc::Color(c) => Some(Paint::Solid(a(*c))),
            PaintSrc::Url(id, fallback) => {
                let Some(&g) = self.ids.get(id) else { return fallback.map(|c| Paint::Solid(a(c))) };
                if tag(&self.doc, g) == "pattern" {
                    return self.pattern(g, m, p, opacity).or_else(|| fallback.map(|c| Paint::Solid(a(c))));
                }
                self.gradient(g, m, p, opacity, 0).or_else(|| fallback.map(|c| Paint::Solid(a(c))))
            }
        }
    }

    /// `<pattern>`: renders one tile at device resolution and repeats it.
    fn pattern(&self, g: NodeId, m: &Mat, p: &Path, opacity: f32) -> Option<Paint> {
        let (bx, by, bx1, by1) = p.bounds()?;
        let (bw, bh) = (bx1 - bx, by1 - by);
        let units_user = attr(&self.doc, g, "patternUnits").is_some_and(|u| u == "userSpaceOnUse");
        let content_bbox = attr(&self.doc, g, "patternContentUnits").is_some_and(|u| u == "objectBoundingBox");
        let num = |n: &str, of: f32| -> f32 {
            let Some(v) = attr(&self.doc, g, n) else { return 0.0 };
            let v = v.trim();
            if units_user {
                length(v, of).unwrap_or(0.0)
            } else if let Some(pc) = v.strip_suffix('%') {
                pc.trim().parse::<f32>().unwrap_or(0.0) / 100.0
            } else {
                v.parse::<f32>().unwrap_or(0.0)
            }
        };
        let (mut x, mut y, mut w, mut h) = (num("x", bw), num("y", bh), num("width", bw), num("height", bh));
        if !units_user {
            x = bx + x * bw;
            y = by + y * bh;
            w *= bw;
            h *= bh;
        }
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        let pt_m = attr(&self.doc, g, "patternTransform").map(parse_transform).unwrap_or(Mat::IDENTITY);
        let to_dev = m.then(&pt_m).then(&Mat::translate(x, y));
        let s = to_dev.scale().clamp(0.05, 8.0);
        let tw = ((w * s) as usize).clamp(1, 2048);
        let th = ((h * s) as usize).clamp(1, 2048);
        let (sx, sy) = (tw as f32 / w, th as f32 / h);
        let scale_m = Mat([sx, 0.0, 0.0, sy, 0.0, 0.0]);
        let mut content = if attr(&self.doc, g, "viewBox").is_some() {
            scale_m.then(&self.viewport_transform(g, w, h))
        } else {
            scale_m.then(&Mat::translate(-x + if units_user { 0.0 } else { 0.0 }, -y))
        };
        if attr(&self.doc, g, "viewBox").is_none() && !units_user {
            // tile origin is at (x, y) in user space; content is in user space too
        }
        if content_bbox && attr(&self.doc, g, "viewBox").is_none() {
            content = content.then(&Mat([bw, 0.0, 0.0, bh, bx, by]));
        }
        let mut tile = alloc::vec![0u32; tw * th];
        let limit = super::path::IRect { x0: 0, y0: 0, x1: tw as i32, y1: th as i32 };
        let mut depth = 8;
        let mut draw = |path: Path, paint: &Paint, eo: bool| {
            let Some(mask) = super::path::fill_mask_rule(&path, limit, eo) else { return };
            let a = mask.area;
            for yy in a.y0..a.y1 {
                for xx in a.x0..a.x1 {
                    let cov = mask.get(xx, yy) as u32;
                    if cov == 0 {
                        continue;
                    }
                    let c = paint.at_premul(xx as f32 + 0.5, yy as f32 + 0.5);
                    let d = &mut tile[yy as usize * tw + xx as usize];
                    *d = super::over(super::scale(c, cov), *d);
                }
            }
        };
        self.children(g, &content, &Style::default(), &mut draw, &mut depth, w, h);
        let inv = to_dev.then(&Mat([1.0 / sx, 0.0, 0.0, 1.0 / sy, 0.0, 0.0])).invert()?;
        let alpha = ((opacity.clamp(0.0, 1.0) * 255.0) + 0.5) as u32;
        Some(Paint::Pattern { inv, tw, th, tile: alloc::rc::Rc::new(tile), alpha })
    }

    fn gradient(&self, g: NodeId, m: &Mat, p: &Path, opacity: f32, depth: u32) -> Option<Paint> {
        let t = tag(&self.doc, g);
        if t != "lineargradient" && t != "radialgradient" {
            return None;
        }
        // stops may come from an href'ed gradient
        let mut stops = Vec::new();
        for &c in &self.doc.nodes[g].children {
            if tag(&self.doc, c) != "stop" {
                continue;
            }
            let d = self.declarations(c);
            let off = d.iter().rev().find(|(k, _)| k == "offset").map(|(_, v)| if let Some(p) = v.trim().strip_suffix('%') { p.parse::<f32>().unwrap_or(0.0) / 100.0 } else { v.trim().parse::<f32>().unwrap_or(0.0) }).unwrap_or(0.0).clamp(0.0, 1.0);
            let mut color = d.iter().rev().find(|(k, _)| k == "stop-color").and_then(|(_, v)| crate::color::parse_color(v)).unwrap_or(0xff000000);
            let so = d.iter().rev().find(|(k, _)| k == "stop-opacity").and_then(|(_, v)| v.trim().parse::<f32>().ok()).unwrap_or(1.0);
            let al = ((color >> 24) as f32 * so * opacity).clamp(0.0, 255.0) as u32;
            color = al << 24 | (color & 0xffffff);
            let prev = stops.last().map(|&(o, _)| o).unwrap_or(0.0);
            stops.push((if off < prev { prev } else { off }, color));
        }
        let href = attr(&self.doc, g, "href").or_else(|| attr(&self.doc, g, "xlink:href")).map(|h| h.trim_start_matches('#'));
        if stops.is_empty()
            && let Some(&other) = href.and_then(|h| self.ids.get(h))
            && depth < 8
        {
            let inherited = self.gradient(other, m, p, opacity, depth + 1)?;
            if let Paint::Linear { stops: s, .. } | Paint::Radial { stops: s, .. } = inherited {
                stops = s;
            }
        }
        if stops.is_empty() {
            return None;
        }
        let user_space = attr(&self.doc, g, "gradientUnits").is_some_and(|u| u == "userSpaceOnUse");
        let (bx, by, bw, bh) = p.bounds().map(|(x0, y0, x1, y1)| (x0, y0, (x1 - x0).max(1e-3), (y1 - y0).max(1e-3))).unwrap_or((0.0, 0.0, 1.0, 1.0));
        let unit = if user_space { Mat::IDENTITY } else { Mat([bw, 0.0, 0.0, bh, bx, by]) };
        let gt = attr(&self.doc, g, "gradientTransform").map(parse_transform).unwrap_or(Mat::IDENTITY);
        let to_device = m.then(&unit).then(&gt);
        let inv = to_device.invert()?;
        let frac = |name: &str, def: f32| attr(&self.doc, g, name).and_then(|v| if let Some(p) = v.trim().strip_suffix('%') { p.parse::<f32>().ok().map(|x| x / 100.0) } else { v.trim().parse::<f32>().ok() }).unwrap_or(def);
        if t == "lineargradient" {
            let (x1, y1, x2, y2) = (frac("x1", 0.0), frac("y1", 0.0), frac("x2", 1.0), frac("y2", 0.0));
            Some(Paint::Linear { inv, from: pt(x1, y1), to: pt(x2, y2), stops })
        } else {
            let (cx, cy, r) = (frac("cx", 0.5), frac("cy", 0.5), frac("r", 0.5));
            Some(Paint::Radial { inv, center: pt(frac("fx", cx), frac("fy", cy)), radius: r.max(1e-3), stops })
        }
    }
}

fn ellipse(cx: f32, cy: f32, rx: f32, ry: f32) -> Path {
    let mut p = Path::new();
    p.move_to(pt(cx + rx, cy));
    p.arc(pt(cx, cy), rx, ry, 0.0, 2.0 * core::f32::consts::PI);
    p
}

/// How a shape is filled.
#[derive(Clone, Debug)]
pub enum Paint {
    Solid(u32),
    /// Gradient in its own space: `inv` maps device points there.
    Linear { inv: Mat, from: Pt, to: Pt, stops: Vec<(f32, u32)> },
    Radial { inv: Mat, center: Pt, radius: f32, stops: Vec<(f32, u32)> },
    /// Repeating tile: `inv` maps device points to tile pixels; the tile is premultiplied ARGB.
    Pattern { inv: Mat, tw: usize, th: usize, tile: alloc::rc::Rc<Vec<u32>>, alpha: u32 },
    /// Another paint seen through a device-space coverage mask (`clip-path`).
    Clipped { inner: alloc::boxed::Box<Paint>, clip: alloc::rc::Rc<super::path::Mask> },
}

impl Paint {
    /// Color at a device point (straight alpha `0xAARRGGBB`).
    pub fn at(&self, x: f32, y: f32) -> u32 {
        match self {
            Paint::Solid(c) => *c,
            Paint::Linear { inv, from, to, stops } => {
                let p = inv.apply(pt(x, y));
                let (dx, dy) = (to.x - from.x, to.y - from.y);
                let len2 = (dx * dx + dy * dy).max(1e-9);
                let t = ((p.x - from.x) * dx + (p.y - from.y) * dy) / len2;
                stop_color(stops, t)
            }
            Paint::Radial { inv, center, radius, stops } => {
                let p = inv.apply(pt(x, y));
                let d = math::sqrt32((p.x - center.x) * (p.x - center.x) + (p.y - center.y) * (p.y - center.y));
                stop_color(stops, d / radius)
            }
            Paint::Pattern { .. } | Paint::Clipped { .. } => {
                let c = self.at_premul(x, y);
                let a = c >> 24;
                if a == 0 {
                    return 0;
                }
                let un = |v: u32| ((v * 255 + a / 2) / a).min(255);
                a << 24 | un((c >> 16) & 255) << 16 | un((c >> 8) & 255) << 8 | un(c & 255)
            }
        }
    }

    /// Premultiplied color at a device point (patterns sample their tile directly).
    pub fn at_premul(&self, x: f32, y: f32) -> u32 {
        match self {
            Paint::Pattern { inv, tw, th, tile, alpha } => {
                let p = inv.apply(pt(x, y));
                let u = (math::floor32(p.x) as i64).rem_euclid(*tw as i64) as usize;
                let v = (math::floor32(p.y) as i64).rem_euclid(*th as i64) as usize;
                super::scale(tile[v * tw + u], *alpha)
            }
            Paint::Clipped { inner, clip } => {
                let cov = clip.get(math::floor32(x) as i32, math::floor32(y) as i32) as u32;
                if cov == 0 { 0 } else { super::scale(inner.at_premul(x, y), cov) }
            }
            other => super::premul(other.at(x, y)),
        }
    }
}

fn stop_color(stops: &[(f32, u32)], t: f32) -> u32 {
    if t <= stops[0].0 {
        return stops[0].1;
    }
    for w in stops.windows(2) {
        if t <= w[1].0 {
            let span = (w[1].0 - w[0].0).max(1e-6);
            let f = ((t - w[0].0) / span).clamp(0.0, 1.0);
            let mut out = 0;
            for s in [0, 8, 16, 24] {
                let a = ((w[0].1 >> s) & 255) as f32;
                let b = ((w[1].1 >> s) & 255) as f32;
                out |= ((a + (b - a) * f + 0.5) as u32).min(255) << s;
            }
            return out;
        }
    }
    stops[stops.len() - 1].1
}

#[derive(Clone, Debug, PartialEq)]
enum PaintSrc {
    None,
    Color(u32),
    /// `url(#id)` with a fallback color.
    Url(String, Option<u32>),
}

#[derive(Clone, Debug)]
struct Style {
    fill: PaintSrc,
    stroke: PaintSrc,
    stroke_width: f32,
    fill_opacity: f32,
    stroke_opacity: f32,
    /// Group opacity (multiplied down the tree; an approximation of compositing).
    opacity: f32,
    even_odd: bool,
    round_join: bool,
    /// 0 butt, 1 round, 2 square
    cap: u8,
    color: u32,
    hidden: bool,
    display_none: bool,
}

impl Default for Style {
    fn default() -> Style {
        Style { fill: PaintSrc::Color(0xff000000), stroke: PaintSrc::None, stroke_width: 1.0, fill_opacity: 1.0, stroke_opacity: 1.0, opacity: 1.0, even_odd: false, round_join: false, cap: 0, color: 0xff000000, hidden: false, display_none: false }
    }
}

impl Style {
    fn inherit(&self) -> Style {
        Style { display_none: false, ..self.clone() }
    }
    fn apply(&mut self, k: &str, v: &str, svg: &Svg) {
        let v = v.trim();
        let paint = |v: &str, color: u32| -> Option<PaintSrc> {
            if v == "none" || v == "transparent" {
                return Some(PaintSrc::None);
            }
            if v.eq_ignore_ascii_case("currentcolor") {
                return Some(PaintSrc::Color(color));
            }
            if let Some(rest) = v.strip_prefix("url(") {
                let (id, after) = rest.split_once(')')?;
                let id = id.trim().trim_matches(['"', '\'']).trim_start_matches('#');
                let fallback = crate::color::parse_color(after.trim());
                return Some(PaintSrc::Url(String::from(id), fallback));
            }
            crate::color::parse_color(v).map(PaintSrc::Color)
        };
        let _ = svg;
        match k {
            "fill" => {
                if let Some(p) = paint(v, self.color) {
                    self.fill = p;
                }
            }
            "stroke" => {
                if let Some(p) = paint(v, self.color) {
                    self.stroke = p;
                }
            }
            "color" => {
                if let Some(c) = crate::color::parse_color(v) {
                    self.color = c;
                }
            }
            "stroke-width" => {
                if let Some(w) = length(v, 100.0) {
                    self.stroke_width = w.max(0.0);
                }
            }
            "fill-opacity" => self.fill_opacity = v.parse::<f32>().unwrap_or(1.0).clamp(0.0, 1.0),
            "stroke-opacity" => self.stroke_opacity = v.parse::<f32>().unwrap_or(1.0).clamp(0.0, 1.0),
            "opacity" => self.opacity *= v.parse::<f32>().unwrap_or(1.0).clamp(0.0, 1.0),
            "fill-rule" => self.even_odd = v == "evenodd",
            "stroke-linejoin" => self.round_join = v == "round",
            "stroke-linecap" => self.cap = match v {
                "round" => 1,
                "square" => 2,
                _ => 0,
            },
            "visibility" => self.hidden = v == "hidden" || v == "collapse",
            "display" => self.display_none = v == "none",
            _ => {}
        }
    }
}

fn parse_decls(s: &str) -> Vec<(String, String)> {
    s.split(';')
        .filter_map(|d| {
            let (k, v) = d.split_once(':')?;
            let v = v.trim().trim_end_matches("!important").trim();
            Some((k.trim().to_ascii_lowercase(), String::from(v)))
        })
        .collect()
}

fn parse_rules(css: &str) -> Vec<(Sel, Vec<(String, String)>)> {
    let mut out = Vec::new();
    let mut rest = css;
    while let Some(open) = rest.find('{') {
        let sels = &rest[..open];
        let Some(close) = rest[open..].find('}') else { break };
        let body = &rest[open + 1..open + close];
        rest = &rest[open + close + 1..];
        if sels.trim_start().starts_with('@') {
            continue;
        }
        let decls = parse_decls(body);
        for sel in sels.split(',') {
            let sel = sel.trim();
            let parsed = if let Some(c) = sel.strip_prefix('.') {
                Sel::Class(String::from(c))
            } else if let Some(i) = sel.strip_prefix('#') {
                Sel::Id(String::from(i))
            } else if let Some((t, c)) = sel.split_once('.') {
                Sel::TagClass(t.to_ascii_lowercase(), String::from(c))
            } else if !sel.is_empty() && sel.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                Sel::Tag(sel.to_ascii_lowercase())
            } else {
                continue;
            };
            out.push((parsed, decls.clone()));
        }
    }
    out
}

/// One transform argument: a number with an optional CSS unit, as px (lengths) or degrees (angles).
fn transform_arg(tok: &str, angle: bool) -> Option<f32> {
    let t = tok.trim();
    let split = t.find(|c: char| c.is_ascii_alphabetic() || c == '%').unwrap_or(t.len());
    // an exponent like 1e3 is part of the number
    let split = if t[split..].starts_with(['e', 'E']) && t[split + 1..].starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '+') {
        t[split + 1..].find(|c: char| c.is_ascii_alphabetic() || c == '%').map_or(t.len(), |k| split + 1 + k)
    } else {
        split
    };
    let v: f32 = t[..split].parse().ok()?;
    let unit = &t[split..];
    Some(if angle {
        match unit {
            "" | "deg" => v,
            "rad" => v * 180.0 / core::f32::consts::PI,
            "grad" => v * 0.9,
            "turn" => v * 360.0,
            _ => return None,
        }
    } else {
        match unit {
            "" | "px" => v,
            "cm" => v * 96.0 / 2.54,
            "mm" => v * 96.0 / 25.4,
            "q" | "Q" => v * 96.0 / 101.6,
            "in" => v * 96.0,
            "pt" => v * 4.0 / 3.0,
            "pc" => v * 16.0,
            "em" | "rem" => v * 16.0,
            _ => return None,
        }
    })
}

/// The `transform` attribute or property (SVG list syntax and CSS functions with units).
/// An invalid list means no transform at all.
pub fn parse_transform(s: &str) -> Mat {
    parse_transform_list(s, 0.0, 0.0, false).unwrap_or(Mat::IDENTITY)
}

/// `vw`/`vh`: the reference box for percentages in translations. `css`: the CSS `transform`
/// property syntax (units allowed); otherwise the SVG attribute syntax (plain numbers only).
fn parse_transform_list(s: &str, vw: f32, vh: f32, css: bool) -> Option<Mat> {
    let mut m = Mat::IDENTITY;
    let mut rest = s.trim();
    if rest == "none" {
        return Some(m);
    }
    while !rest.trim_start_matches([',', ' ', '\t', '\n', '\r']).is_empty() {
        rest = rest.trim_start_matches([',', ' ', '\t', '\n', '\r']);
        let open = rest.find('(')?;
        let name = rest[..open].trim();
        let close = rest[open..].find(')')?;
        let args: Vec<&str> = rest[open + 1..open + close].split([',', ' ', '\t', '\n', '\r']).filter(|a| !a.is_empty()).collect();
        rest = &rest[open + close + 1..];
        let len = |i: usize| {
            args.get(i).and_then(|a| match a.strip_suffix('%') {
                Some(p) if css => p.parse::<f32>().ok().map(|v| v * if i == 0 && name != "translateY" { vw } else { vh } / 100.0),
                Some(_) => None,
                None if css => transform_arg(a, false),
                None => a.parse::<f32>().ok(),
            })
        };
        let ang = |i: usize| args.get(i).and_then(|a| if css { transform_arg(a, true) } else { a.parse::<f32>().ok() });
        let num = |i: usize| args.get(i).and_then(|a| a.parse::<f32>().ok());
        let rot = |deg: f32| {
            let r = (deg as f64).to_radians();
            let (s, c) = (math::sin(r) as f32, math::cos(r) as f32);
            Mat([c, s, -s, c, 0.0, 0.0])
        };
        let tan = |deg: f32| math::tan((deg as f64).to_radians()) as f32;
        let n = args.len();
        let t = match (name, n) {
            ("matrix", 6) => Mat([num(0)?, num(1)?, num(2)?, num(3)?, num(4)?, num(5)?]),
            ("translate", 1) => Mat::translate(len(0)?, 0.0),
            ("translate", 2) => Mat::translate(len(0)?, len(1)?),
            ("translateX", 1) => Mat::translate(len(0)?, 0.0),
            ("translateY", 1) => Mat::translate(0.0, len(0)?),
            ("scale", 1) => Mat([num(0)?, 0.0, 0.0, num(0)?, 0.0, 0.0]),
            ("scale", 2) => Mat([num(0)?, 0.0, 0.0, num(1)?, 0.0, 0.0]),
            ("scaleX", 1) => Mat([num(0)?, 0.0, 0.0, 1.0, 0.0, 0.0]),
            ("scaleY", 1) => Mat([1.0, 0.0, 0.0, num(0)?, 0.0, 0.0]),
            ("rotate", 1) => rot(ang(0)?),
            ("rotate", 3) => {
                let (cx, cy) = (num(1)?, num(2)?);
                Mat::translate(cx, cy).then(&rot(ang(0)?)).then(&Mat::translate(-cx, -cy))
            }
            ("skewX", 1) => Mat([1.0, 0.0, tan(ang(0)?), 1.0, 0.0, 0.0]),
            ("skewY", 1) => Mat([1.0, tan(ang(0)?), 0.0, 1.0, 0.0, 0.0]),
            ("skew", 1) => Mat([1.0, 0.0, tan(ang(0)?), 1.0, 0.0, 0.0]),
            ("skew", 2) => Mat([1.0, tan(ang(1)?), tan(ang(0)?), 1.0, 0.0, 0.0]),
            _ => return None,
        };
        m = m.then(&t);
    }
    Some(m)
}

/// `transform-origin` in user units (`vw`/`vh` resolve percentages and keywords).
fn parse_origin(s: &str, vw: f32, vh: f32) -> (f32, f32) {
    let parts: Vec<&str> = s.split_whitespace().collect();
    let one = |p: &str, of: f32, horiz: bool| -> Option<f32> {
        match p {
            "left" if horiz => Some(0.0),
            "right" if horiz => Some(of),
            "top" if !horiz => Some(0.0),
            "bottom" if !horiz => Some(of),
            "center" => Some(of / 2.0),
            p if p.ends_with('%') => p[..p.len() - 1].parse::<f32>().ok().map(|v| v * of / 100.0),
            p => transform_arg(p, false),
        }
    };
    match parts.as_slice() {
        [a] => {
            if matches!(*a, "top" | "bottom") {
                (vw / 2.0, one(a, vh, false).unwrap_or(0.0))
            } else {
                (one(a, vw, true).unwrap_or(0.0), vh / 2.0)
            }
        }
        [a, b, ..] => {
            let swap = matches!(*a, "top" | "bottom") || matches!(*b, "left" | "right");
            if swap {
                (one(b, vw, true).unwrap_or(0.0), one(a, vh, false).unwrap_or(0.0))
            } else {
                (one(a, vw, true).unwrap_or(0.0), one(b, vh, false).unwrap_or(0.0))
            }
        }
        _ => (0.0, 0.0),
    }
}

/// SVG path data. Returns the path and whether each subpath was closed.
pub fn parse_path(d: &str) -> (Path, Vec<bool>) {
    let mut p = Path::new();
    let mut closed = Vec::new();
    let b = d.as_bytes();
    let mut i = 0;
    let mut cmd = b' ';
    let (mut cx, mut cy) = (0.0f32, 0.0f32);
    let (mut sx, mut sy) = (0.0f32, 0.0f32);
    let mut last_ctrl: Option<(f32, f32, u8)> = None;
    let mut num = |i: &mut usize| -> Option<f32> {
        while *i < b.len() && (b[*i] == b',' || b[*i].is_ascii_whitespace()) {
            *i += 1;
        }
        let start = *i;
        if *i < b.len() && (b[*i] == b'-' || b[*i] == b'+') {
            *i += 1;
        }
        let mut dot = false;
        let mut digits = false;
        while *i < b.len() && (b[*i].is_ascii_digit() || (b[*i] == b'.' && !dot)) {
            dot |= b[*i] == b'.';
            digits |= b[*i].is_ascii_digit();
            *i += 1;
        }
        if digits && *i < b.len() && (b[*i] == b'e' || b[*i] == b'E') && b.get(*i + 1).is_some_and(|c| c.is_ascii_digit() || *c == b'-' || *c == b'+') {
            *i += 1;
            if b[*i] == b'-' || b[*i] == b'+' {
                *i += 1;
            }
            while *i < b.len() && b[*i].is_ascii_digit() {
                *i += 1;
            }
        }
        if !digits {
            *i = start;
            return None;
        }
        d[start..*i].parse::<f32>().ok()
    };
    // arc flags are single digits that may be written without separators
    let flag = |i: &mut usize| -> Option<bool> {
        while *i < b.len() && (b[*i] == b',' || b[*i].is_ascii_whitespace()) {
            *i += 1;
        }
        let r = match b.get(*i)? {
            b'0' => false,
            b'1' => true,
            _ => return None,
        };
        *i += 1;
        Some(r)
    };
    loop {
        while i < b.len() && (b[i] == b',' || b[i].is_ascii_whitespace()) {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        if b[i].is_ascii_alphabetic() {
            cmd = b[i];
            i += 1;
            if cmd == b'Z' || cmd == b'z' {
                if let Some(c) = closed.last_mut() {
                    *c = true;
                }
                cx = sx;
                cy = sy;
                last_ctrl = None;
                // a drawing command after Z starts a new subpath at the same point
                let next = b[i..].iter().find(|c| !c.is_ascii_whitespace() && **c != b',').copied();
                if next.is_some_and(|n| n.is_ascii_alphabetic() && !matches!(n, b'M' | b'm' | b'Z' | b'z')) {
                    p.move_to(pt(cx, cy));
                    closed.push(false);
                }
                continue;
            }
        }
        let rel = cmd.is_ascii_lowercase();
        let (ox, oy) = if rel { (cx, cy) } else { (0.0, 0.0) };
        let before = i;
        match cmd.to_ascii_uppercase() {
            b'M' => {
                let (Some(x), Some(y)) = (num(&mut i), num(&mut i)) else { break };
                cx = ox + x;
                cy = oy + y;
                sx = cx;
                sy = cy;
                p.move_to(pt(cx, cy));
                closed.push(false);
                // further pairs are line-tos
                cmd = if rel { b'l' } else { b'L' };
                last_ctrl = None;
            }
            b'L' => {
                let (Some(x), Some(y)) = (num(&mut i), num(&mut i)) else { break };
                cx = ox + x;
                cy = oy + y;
                p.line_to(pt(cx, cy));
                last_ctrl = None;
            }
            b'H' => {
                let Some(x) = num(&mut i) else { break };
                cx = ox + x;
                p.line_to(pt(cx, cy));
                last_ctrl = None;
            }
            b'V' => {
                let Some(y) = num(&mut i) else { break };
                cy = oy + y;
                p.line_to(pt(cx, cy));
                last_ctrl = None;
            }
            b'C' | b'S' => {
                let smooth = cmd.to_ascii_uppercase() == b'S';
                let (x1, y1) = if smooth {
                    match last_ctrl {
                        Some((lx, ly, b'C')) => (2.0 * cx - lx, 2.0 * cy - ly),
                        _ => (cx, cy),
                    }
                } else {
                    let (Some(a), Some(c)) = (num(&mut i), num(&mut i)) else { break };
                    (ox + a, oy + c)
                };
                let (Some(x2), Some(y2), Some(x), Some(y)) = (num(&mut i), num(&mut i), num(&mut i), num(&mut i)) else { break };
                let (x2, y2, x, y) = (ox + x2, oy + y2, ox + x, oy + y);
                p.cubic_to(pt(x1, y1), pt(x2, y2), pt(x, y));
                last_ctrl = Some((x2, y2, b'C'));
                cx = x;
                cy = y;
            }
            b'Q' | b'T' => {
                let (qx, qy) = if cmd.to_ascii_uppercase() == b'T' {
                    match last_ctrl {
                        Some((lx, ly, b'Q')) => (2.0 * cx - lx, 2.0 * cy - ly),
                        _ => (cx, cy),
                    }
                } else {
                    let (Some(a), Some(c)) = (num(&mut i), num(&mut i)) else { break };
                    (ox + a, oy + c)
                };
                let (Some(x), Some(y)) = (num(&mut i), num(&mut i)) else { break };
                let (x, y) = (ox + x, oy + y);
                p.quad_to(pt(qx, qy), pt(x, y));
                last_ctrl = Some((qx, qy, b'Q'));
                cx = x;
                cy = y;
            }
            b'A' => {
                let (Some(rx), Some(ry), Some(rot)) = (num(&mut i), num(&mut i), num(&mut i)) else { break };
                let (Some(large), Some(sweep)) = (flag(&mut i), flag(&mut i)) else { break };
                let (Some(x), Some(y)) = (num(&mut i), num(&mut i)) else { break };
                let (x, y) = (ox + x, oy + y);
                arc_to(&mut p, cx, cy, rx.abs(), ry.abs(), rot, large, sweep, x, y);
                cx = x;
                cy = y;
                last_ctrl = None;
            }
            _ => break,
        }
        if i == before {
            break;
        }
        if p.contours.is_empty() {
            // drawing without an initial moveto: start at the origin
            p.contours.push(alloc::vec![pt(0.0, 0.0)]);
            closed.push(false);
        }
    }
    (p, closed)
}

/// Endpoint-parameterised elliptical arc (SVG implementation notes, F.6.5).
#[allow(clippy::too_many_arguments)]
fn arc_to(p: &mut Path, x1: f32, y1: f32, mut rx: f32, mut ry: f32, rot: f32, large: bool, sweep: bool, x2: f32, y2: f32) {
    if rx == 0.0 || ry == 0.0 || (x1 == x2 && y1 == y2) {
        p.line_to(pt(x2, y2));
        return;
    }
    let phi = (rot as f64).to_radians();
    let (sp, cp) = (math::sin(phi) as f32, math::cos(phi) as f32);
    let dx = (x1 - x2) / 2.0;
    let dy = (y1 - y2) / 2.0;
    let x1p = cp * dx + sp * dy;
    let y1p = -sp * dx + cp * dy;
    let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lambda > 1.0 {
        let s = math::sqrt32(lambda);
        rx *= s;
        ry *= s;
    }
    let num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p;
    let den = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
    let mut co = math::sqrt32((num / den).max(0.0));
    if large == sweep {
        co = -co;
    }
    let cxp = co * rx * y1p / ry;
    let cyp = -co * ry * x1p / rx;
    let cx = cp * cxp - sp * cyp + (x1 + x2) / 2.0;
    let cy = sp * cxp + cp * cyp + (y1 + y2) / 2.0;
    let ang = |ux: f32, uy: f32, vx: f32, vy: f32| -> f32 {
        let d = ux * vx + uy * vy;
        let l = math::sqrt32((ux * ux + uy * uy) * (vx * vx + vy * vy)).max(1e-9);
        let mut a = math::acos((d / l).clamp(-1.0, 1.0) as f64) as f32;
        if ux * vy - uy * vx < 0.0 {
            a = -a;
        }
        a
    };
    let t1 = ang(1.0, 0.0, (x1p - cxp) / rx, (y1p - cyp) / ry);
    let mut dt = ang((x1p - cxp) / rx, (y1p - cyp) / ry, (-x1p - cxp) / rx, (-y1p - cyp) / ry);
    let tau = 2.0 * core::f32::consts::PI;
    if !sweep && dt > 0.0 {
        dt -= tau;
    } else if sweep && dt < 0.0 {
        dt += tau;
    }
    let n = (math::ceil32(dt.abs() / 0.15) as usize).clamp(2, 256);
    for k in 1..=n {
        let t = t1 + dt * k as f32 / n as f32;
        let (st, ct) = (math::sin(t as f64) as f32, math::cos(t as f64) as f32);
        p.line_to(pt(cx + rx * ct * cp - ry * st * sp, cy + rx * ct * sp + ry * st * cp));
    }
}

/// Outline of a stroke of half-width `hw` around the subpaths of `p` (a polygon per segment, joints
/// filled with round or miter-ish wedges, caps as requested).
pub fn stroke(p: &Path, closed: &[bool], hw: f32, round_join: bool, cap: u8) -> Path {
    let mut out = Path::with_tolerance(p.tolerance);
    let circle = |out: &mut Path, c: Pt| {
        let mut s = Path::with_tolerance(out.tolerance);
        s.move_to(pt(c.x + hw, c.y));
        s.arc(c, hw, hw, 0.0, 2.0 * core::f32::consts::PI);
        if shoelace(&s.contours[0]) < 0.0 {
            s.contours[0].reverse();
        }
        out.contours.extend(s.contours);
    };
    for (ci, c) in p.contours.iter().enumerate() {
        let closed = closed.get(ci).copied().unwrap_or(false);
        let mut pts: Vec<Pt> = Vec::with_capacity(c.len());
        for &q in c {
            if pts.last().is_none_or(|l: &Pt| (l.x - q.x).abs() > 1e-4 || (l.y - q.y).abs() > 1e-4) {
                pts.push(q);
            }
        }
        if closed && pts.len() > 2 && (pts[0].x - pts[pts.len() - 1].x).abs() < 1e-4 && (pts[0].y - pts[pts.len() - 1].y).abs() < 1e-4 {
            pts.pop();
        }
        if pts.len() == 1 {
            if cap == 1 {
                circle(&mut out, pts[0]);
            } else if cap == 2 {
                out.contours.extend(Path::rect(pts[0].x - hw, pts[0].y - hw, 2.0 * hw, 2.0 * hw).contours);
            }
            continue;
        }
        let n = pts.len();
        let segs = if closed { n } else { n - 1 };
        let mut dirs = Vec::with_capacity(segs);
        for s in 0..segs {
            let (a, b) = (pts[s], pts[(s + 1) % n]);
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            let l = math::sqrt32(dx * dx + dy * dy).max(1e-9);
            dirs.push((dx / l, dy / l));
        }
        for s in 0..segs {
            let (mut a, mut b) = (pts[s], pts[(s + 1) % n]);
            let (ux, uy) = dirs[s];
            if !closed && cap == 2 {
                if s == 0 {
                    a = pt(a.x - ux * hw, a.y - uy * hw);
                }
                if s == segs - 1 {
                    b = pt(b.x + ux * hw, b.y + uy * hw);
                }
            }
            let (nx, ny) = (-uy * hw, ux * hw);
            let mut q = Path::new();
            q.move_to(pt(a.x + nx, a.y + ny));
            q.line_to(pt(b.x + nx, b.y + ny));
            q.line_to(pt(b.x - nx, b.y - ny));
            q.line_to(pt(a.x - nx, a.y - ny));
            // every piece gets the same orientation so non-zero filling unions them
            if shoelace(&q.contours[0]) < 0.0 {
                q.contours[0].reverse();
            }
            out.contours.extend(q.contours);
        }
        // joints
        let joints: Vec<usize> = if closed { (0..n).collect() } else { (1..n - 1).collect() };
        for j in joints {
            let prev = dirs[(j + segs - 1) % segs];
            let next = dirs[j % segs];
            let c = pts[j];
            if round_join {
                circle(&mut out, c);
                continue;
            }
            // miter (limit 4) else bevel: the triangle(s) between the two offset edges
            let cross = prev.0 * next.1 - prev.1 * next.0;
            let side = if cross > 0.0 { -1.0 } else { 1.0 };
            let (p1, p2) = (pt(c.x - prev.1 * hw * side, c.y + prev.0 * hw * side), pt(c.x - next.1 * hw * side, c.y + next.0 * hw * side));
            let bis = (prev.0 - next.0, prev.1 - next.1);
            let cosh = math::sqrt32(((1.0 + prev.0 * next.0 + prev.1 * next.1) / 2.0).max(0.0));
            let mut q = Path::new();
            q.move_to(c);
            q.line_to(p1);
            if cosh > 0.25 {
                let ml = hw / cosh.max(1e-3);
                let bl = math::sqrt32(bis.0 * bis.0 + bis.1 * bis.1).max(1e-9);
                q.line_to(pt(c.x + bis.0 / bl * ml, c.y + bis.1 / bl * ml));
            }
            q.line_to(p2);
            if shoelace(&q.contours[0]) < 0.0 {
                q.contours[0].reverse();
            }
            out.contours.extend(q.contours);
        }
        if !closed && cap == 1 {
            circle(&mut out, pts[0]);
            circle(&mut out, pts[n - 1]);
        }
    }
    out
}


fn shoelace(c: &[Pt]) -> f32 {
    let mut a = 0.0;
    for k in 0..c.len() {
        let (u, v) = (c[k], c[(k + 1) % c.len()]);
        a += u.x * v.y - v.x * u.y;
    }
    a
}
