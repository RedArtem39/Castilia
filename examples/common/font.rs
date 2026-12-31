use castilia::{Font, FontMetrics, css::{FontFace, FontFamily}};
use fontdb::{Database, Family, Query, Style, Weight};
use std::{cell::RefCell, collections::{BTreeMap, HashMap}, hash::{BuildHasherDefault, Hash, Hasher}, rc::Rc};

/// FxHash: a fast non-cryptographic hasher for the text caches.
#[derive(Default)]
struct Fx(u64);
impl Hasher for Fx {
    fn write(&mut self, bytes: &[u8]) {
        for c in bytes.chunks(8) {
            let mut v = [0u8; 8];
            v[..c.len()].copy_from_slice(c);
            self.0 = (self.0.rotate_left(5) ^ u64::from_le_bytes(v)).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
        }
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
    fn finish(&self) -> u64 {
        self.0
    }
}
type FxMap<K, V> = HashMap<K, V, BuildHasherDefault<Fx>>;

/// Hash of everything about a font that changes measuring and shaping.
fn font_key(font: &Font, letter_spacing: f32) -> u64 {
    let mut h = Fx::default();
    font.names.as_deref().hash(&mut h);
    font.features.as_deref().hash(&mut h);
    (font.family as u8, font.weight, font.italic, font.stretch, font.size.to_bits(), letter_spacing.to_bits()).hash(&mut h);
    h.finish()
}

/// Cached text runs: by font, then by text.
type RunCache<V> = RefCell<FxMap<u64, FxMap<Box<str>, V>>>;
use ttf_parser::{Face, GlyphId, Tag};

/// A parsed font. Only the tables needed for measuring are read (cmap, hmtx/HVAR, hhea/OS2,
/// kern): no glyph outlines are decoded, so large CJK fonts cost little. Font data lives for the
/// whole process (one page per host process), which lets the parsed face borrow it.
struct Fnt {
    face: Face<'static>,
    data: &'static [u8],
    upem: f32,
    variable: bool,
}

impl Fnt {
    fn parse(data: Vec<u8>, index: u32) -> Option<Fnt> {
        // font data is leaked so faces can borrow it; leak each distinct file once per process
        // (views and test runners create many font sets)
        thread_local! {
            static LEAKED: RefCell<FxMap<u64, &'static [u8]>> = RefCell::new(FxMap::default());
        }
        let mut h = Fx::default();
        h.write_u64(data.len() as u64);
        h.write(&data[..data.len().min(1 << 16)]);
        h.write(&data[data.len().saturating_sub(1 << 16)..]);
        let key = h.finish();
        let data: &'static [u8] = LEAKED.with(|m| *m.borrow_mut().entry(key).or_insert_with(|| Box::leak(data.into_boxed_slice())));
        let face = Face::parse(data, index).ok()?;
        let upem = face.units_per_em() as f32;
        if upem <= 0.0 {
            return None;
        }
        let variable = face.is_variable();
        Some(Fnt { face, data, upem, variable })
    }

    fn has(&self, c: char) -> bool {
        self.face.glyph_index(c).is_some_and(|g| g.0 != 0)
    }

    /// The face with the variation axes a browser would apply: `wght` from font-weight and
    /// `opsz` from the font size (`font-optical-sizing: auto`).
    fn instance(&self, weight: u16, size: f32) -> Face<'static> {
        let mut f = self.face.clone();
        for axis in self.face.variation_axes() {
            let value = match &axis.tag.to_bytes() {
                b"wght" => weight as f32,
                b"opsz" => size,
                _ => continue,
            };
            f.set_variation(axis.tag, value.clamp(axis.min_value, axis.max_value));
        }
        f
    }

    fn line(&self, size: f32) -> (f32, f32, f32) {
        let s = size / self.upem;
        (self.face.ascender() as f32 * s, -(self.face.descender() as f32) * s, self.face.line_gap() as f32 * s)
    }
}

fn kern(face: &Face, left: GlyphId, right: GlyphId) -> Option<i16> {
    let table = face.tables().kern?;
    table.subtables.into_iter().filter(|s| s.horizontal && !s.variable).find_map(|s| s.glyphs_kerning(left, right))
}

/// A font in a fallback chain, limited to the characters its `unicode-range` covers.
#[derive(Clone)]
struct Entry {
    font: Rc<Fnt>,
    range: Rc<[(u32, u32)]>,
    /// `font-feature-settings` from the `@font-face` rule.
    features: Option<Rc<str>>,
}

impl Entry {
    fn covers(&self, c: char) -> bool {
        (self.range.is_empty() || self.range.iter().any(|&(a, b)| (a..=b).contains(&(c as u32)))) && self.font.has(c)
    }
}

/// A downloaded `@font-face`.
struct WebFace {
    weight: (u16, u16),
    italic: bool,
    stretch: (u16, u16),
    entry: Entry,
    range: Vec<(u32, u32)>,
}

/// Host-side text measurement: web fonts from `@font-face`, system fonts by family name, and
/// generic families (sans-serif, serif, monospace, system-ui), each regular and bold. Characters a
/// font lacks fall through the family list like in a browser.
pub struct SystemFont {
    fonts: [Option<Rc<Fnt>>; 16],
    /// Face ids handed out to the rasterizer: (font, weight for variable fonts).
    faces: RefCell<Vec<(Rc<Fnt>, u16)>>,
    database: Database,
    /// Lowercase family name → name as the system spells it.
    system_names: HashMap<String, String>,
    named: RefCell<HashMap<(String, u16, bool), Option<Rc<Fnt>>>>,
    web: RefCell<BTreeMap<String, Vec<WebFace>>>,
    /// Fallback chain and primary font, by `chain_key`.
    chains: RefCell<FxMap<u64, (Rc<[Entry]>, Rc<Fnt>)>>,
    widths: RunCache<f32>,
    shapes: RunCache<Rc<[castilia::raster::Glyph]>>,
    images: RefCell<BTreeMap<String, (f32, f32)>>,
}

/// Font files bigger than this are not loaded by name.
const MAX_NAMED_FONT_BYTES: usize = 40 * 1024 * 1024;

fn load(database: &Database, families: &[Family], weight: u16, italic: bool) -> Option<Fnt> {
    let face = database.query(&Query {
        families,
        weight: Weight(weight),
        style: if italic { Style::Italic } else { Style::Normal },
        ..Default::default()
    })?;
    database
        .with_face_data(face, |data, index| {
            if data.len() > MAX_NAMED_FONT_BYTES {
                return None;
            }
            Fnt::parse(data.to_vec(), index)
        })
        .flatten()
}

fn decode_font(data: &[u8]) -> Option<Vec<u8>> {
    match data.get(..4)? {
        b"wOF2" => wuff::decompress_woff2(data).ok(),
        b"wOFF" => wuff::decompress_woff1(data).ok(),
        _ => Some(data.to_vec()),
    }
}

fn generic_index(name: &str) -> Option<FontFamily> {
    Some(match name {
        "sans-serif" | "ui-sans-serif" => FontFamily::Sans,
        "serif" | "ui-serif" => FontFamily::Serif,
        "monospace" | "ui-monospace" => FontFamily::Monospace,
        "system-ui" => FontFamily::System,
        // Chromium honours these only on macOS
        "-apple-system" | "blinkmacsystemfont" if cfg!(target_os = "macos") => FontFamily::System,
        _ => return None,
    })
}

impl SystemFont {
    pub fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let mut database = Database::new();
        database.load_system_fonts();
        let sans = [Family::Name("Liberation Sans"), Family::Name("Arial"), Family::Name("Inter"), Family::Name("DejaVu Sans"), Family::SansSerif];
        let serif = [Family::Name("Liberation Serif"), Family::Name("Times New Roman"), Family::Name("DejaVu Serif"), Family::Serif];
        let mono = [Family::Name("DejaVu Sans Mono"), Family::Name("Liberation Mono"), Family::Name("Courier New"), Family::Monospace];
        let system = [Family::Name("Segoe UI"), Family::Name("Inter"), Family::Name("Cantarell"), Family::Name("Liberation Sans"), Family::SansSerif];
        let mut fonts: [Option<Rc<Fnt>>; 16] = Default::default();
        for (i, fam) in [&serif[..], &sans[..], &mono[..], &system[..]].iter().enumerate() {
            for (j, (w, it)) in [(400, false), (700, false), (400, true), (700, true)].iter().enumerate() {
                // fontdb answers an italic query with the upright face when there is no italic;
                // keep only real italics so the rasterizer can slant the upright one instead
                let f = load(&database, fam, *w, *it).filter(|f| !*it || f.face.is_italic() || f.face.is_oblique());
                fonts[i * 4 + j] = f.map(Rc::new);
            }
        }
        if fonts.iter().all(|f| f.is_none()) {
            return Err("no system fonts found".into());
        }
        let mut system_names = HashMap::new();
        for face in database.faces() {
            for (name, _) in &face.families {
                system_names.entry(name.to_lowercase()).or_insert_with(|| name.clone());
            }
        }
        Ok(Self {
            fonts,
            faces: RefCell::new(Vec::new()),
            database,
            system_names,
            named: RefCell::new(HashMap::new()),
            web: RefCell::new(BTreeMap::new()),
            chains: RefCell::new(FxMap::default()),
            widths: RefCell::new(FxMap::default()),
            shapes: RefCell::new(FxMap::default()),
            images: RefCell::new(BTreeMap::new()),
        })
    }

    pub fn set_image_size(&self, src: &str, size: (f32, f32)) {
        self.images.borrow_mut().insert(src.to_string(), size);
    }

    fn generic(&self, family: FontFamily, weight: u16, italic: bool) -> Rc<Fnt> {
        let base = match family {
            FontFamily::Serif => 0,
            FontFamily::Sans => 4,
            FontFamily::Monospace => 8,
            FontFamily::System => 12,
        };
        let bold = (weight >= 600) as usize;
        let idx = base + bold + 2 * italic as usize;
        self.fonts[idx]
            .as_ref()
            .or(self.fonts[base + bold].as_ref())
            .or(self.fonts[base].as_ref())
            .or(self.fonts[4].as_ref())
            .or_else(|| self.fonts.iter().flatten().next())
            .expect("at least one font")
            .clone()
    }

    fn named_font(&self, name: &str, weight: u16, italic: bool) -> Option<Rc<Fnt>> {
        let real = self.system_names.get(name)?;
        let key = (name.to_string(), weight, italic);
        if let Some(f) = self.named.borrow().get(&key) {
            return f.clone();
        }
        let f = load(&self.database, &[Family::Name(real)], weight, italic).map(Rc::new);
        self.named.borrow_mut().insert(key, f.clone());
        f
    }

    /// CSS font matching within one web family: the faces (all unicode-range subsets) of the best
    /// weight and style.
    fn web_entries(faces: &[WebFace], weight: u16, italic: bool, stretch: u16, out: &mut Vec<Entry>) {
        // CSS Fonts matching: width first, then style, then weight
        let sdist = |f: &WebFace| -> i32 {
            let (lo, hi) = f.stretch;
            if (lo..=hi).contains(&stretch) {
                return 0;
            }
            let narrower = hi < stretch;
            let d = if narrower { stretch - hi } else { lo - stretch } as i32;
            // at or below normal prefer narrower faces, above normal prefer wider ones
            if (stretch <= 100) == narrower { d } else { d + 10000 }
        };
        let best_s = faces.iter().map(|f| sdist(f)).min().unwrap_or(0);
        let faces: Vec<&WebFace> = faces.iter().filter(|f| sdist(f) == best_s).collect();
        let style_ok: Vec<&WebFace> = {
            let same: Vec<&WebFace> = faces.iter().copied().filter(|f| f.italic == italic).collect();
            if same.is_empty() { faces.clone() } else { same }
        };
        let distance = |f: &WebFace| -> i32 {
            let (lo, hi) = f.weight;
            if (lo..=hi).contains(&weight) {
                return 0;
            }
            let d = if weight < lo { lo - weight } else { weight - hi } as i32;
            // heavier faces win for bold requests, lighter ones for light requests
            let heavier = lo > weight;
            if (weight >= 500) == heavier { d } else { d + 1000 }
        };
        let Some(best) = style_ok.iter().map(|f| distance(f)).min() else { return };
        out.extend(style_ok.iter().filter(|f| distance(f) == best).map(|f| f.entry.clone()));
    }

    fn chain(&self, font: &Font) -> Rc<[Entry]> {
        self.chain_and_primary(font).0
    }

    fn chain_and_primary(&self, font: &Font) -> (Rc<[Entry]>, Rc<Fnt>) {
        let mut h = Fx::default();
        font.names.as_deref().hash(&mut h);
        (font.family as u8, font.weight, font.italic, font.stretch).hash(&mut h);
        let key = h.finish();
        if let Some(c) = self.chains.borrow().get(&key) {
            return c.clone();
        }
        let mut out = Vec::new();
        let none: Rc<[(u32, u32)]> = Rc::from(Vec::new());
        if let Some(names) = &font.names {
            let web = self.web.borrow();
            for name in names.split(',').take(8) {
                if let Some(faces) = web.get(name) {
                    Self::web_entries(faces, font.weight, font.italic, font.stretch, &mut out);
                } else if let Some(generic) = generic_index(name) {
                    out.push(Entry { font: self.generic(generic, font.weight, font.italic), range: none.clone(), features: None });
                } else if let Some(f) = self.named_font(name, font.weight, font.italic) {
                    out.push(Entry { font: f, range: none.clone(), features: None });
                }
            }
        }
        out.push(Entry { font: self.generic(font.family, font.weight, font.italic), range: none, features: None });
        let chain: Rc<[Entry]> = Rc::from(out);
        let primary = chain.iter().find(|e| e.covers(' ')).unwrap_or(&chain[chain.len() - 1]).font.clone();
        self.chains.borrow_mut().insert(key, (chain.clone(), primary.clone()));
        (chain, primary)
    }

    /// The primary font: the first one in the chain that has a space glyph (Blink's rule).
    fn primary(&self, font: &Font) -> Rc<Fnt> {
        self.chain_and_primary(font).1
    }

    /// `@font-face` rules with the downloaded fonts embedded, for SVG output.
    pub fn svg_font_css(&self) -> String {
        let mut css = String::new();
        for (family, faces) in self.web.borrow().iter() {
            for f in faces {
                let range = if f.range.is_empty() {
                    String::new()
                } else {
                    format!(";unicode-range:{}", f.range.iter().map(|(a, b)| format!("U+{a:X}-{b:X}")).collect::<Vec<_>>().join(","))
                };
                css.push_str(&format!(
                    "@font-face{{font-family:'{}';font-weight:{} {};font-style:{};src:url(data:font/ttf;base64,{}){}}}\n",
                    family.replace('\'', ""),
                    f.weight.0,
                    f.weight.1,
                    if f.italic { "italic" } else { "normal" },
                    base64(f.entry.font.data),
                    range
                ));
            }
        }
        css
    }
}

fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len() * 4 / 3 + 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// One positioned glyph of a run: font index in the chain (`None`: no font has the character),
/// glyph id and pen position.
struct Placed {
    font: Option<usize>,
    glyph: GlyphId,
    x: f32,
}

/// Enabled GSUB features with their values: browser defaults, then the page's changes.
fn feature_set(font: &Font, letter_spacing: f32, face_features: Option<&str>) -> Vec<(Tag, u32)> {
    let mut set: Vec<(Tag, u32)> = Vec::new();
    let mut put = |tag: &str, v: u32| {
        let t = Tag::from_bytes_lossy(tag.as_bytes());
        match set.iter_mut().find(|(x, _)| *x == t) {
            Some(e) => e.1 = v,
            None => set.push((t, v)),
        }
    };
    for t in ["rlig", "liga", "clig", "kern"] {
        put(t, 1);
    }
    if letter_spacing != 0.0 {
        // browsers drop optional ligatures when letters are spaced out
        for t in ["liga", "clig", "dlig", "hlig", "calt"] {
            put(t, 0);
        }
    }
    for f in face_features.into_iter().chain(font.features.as_deref()) {
        for kv in f.split(',') {
            if let Some((k, v)) = kv.split_once('=') {
                put(k, v.parse().unwrap_or(1));
            }
        }
    }
    set
}

/// Applies the GSUB lookups of the enabled features (single, multiple, alternate and ligature
/// substitutions; contextual lookups are not run) to one run of glyphs.
fn substitute(face: &Face, glyphs: &mut Vec<GlyphId>, features: &[(Tag, u32)]) {
    use ttf_parser::gsub::SubstitutionSubtable;
    let Some(gsub) = face.tables().gsub else { return };
    let mut lookups: Vec<(u16, u32)> = Vec::new();
    for fi in 0..gsub.features.len() {
        let Some(feat) = gsub.features.get(fi) else { continue };
        let Some(&(_, v)) = features.iter().find(|(t, _)| *t == feat.tag) else { continue };
        if v == 0 {
            continue;
        }
        for li in feat.lookup_indices {
            if !lookups.iter().any(|(l, _)| *l == li) {
                lookups.push((li, v));
            }
        }
    }
    lookups.sort();
    for (li, value) in lookups {
        let Some(lookup) = gsub.lookups.get(li) else { continue };
        let mut p = 0;
        while p < glyphs.len() {
            let mut advanced = false;
            for si in 0..lookup.subtables.len() {
                let Some(sub) = lookup.subtables.get::<SubstitutionSubtable>(si) else { continue };
                match sub {
                    SubstitutionSubtable::Single(s) => {
                        let Some(idx) = s.coverage().get(glyphs[p]) else { continue };
                        glyphs[p] = match s {
                            ttf_parser::gsub::SingleSubstitution::Format1 { delta, .. } => GlyphId((glyphs[p].0 as i32 + delta as i32) as u16),
                            ttf_parser::gsub::SingleSubstitution::Format2 { substitutes, .. } => match substitutes.get(idx) {
                                Some(g) => g,
                                None => continue,
                            },
                        };
                    }
                    SubstitutionSubtable::Alternate(a) => {
                        let Some(idx) = a.coverage.get(glyphs[p]) else { continue };
                        let Some(set) = a.alternate_sets.get(idx) else { continue };
                        let Some(g) = set.alternates.get((value.max(1) - 1) as u16) else { continue };
                        glyphs[p] = g;
                    }
                    SubstitutionSubtable::Multiple(m) => {
                        let Some(idx) = m.coverage.get(glyphs[p]) else { continue };
                        let Some(seq) = m.sequences.get(idx) else { continue };
                        let new: Vec<GlyphId> = seq.substitutes.into_iter().collect();
                        if new.is_empty() {
                            continue;
                        }
                        let n = new.len();
                        glyphs.splice(p..p + 1, new);
                        p += n;
                        advanced = true;
                    }
                    SubstitutionSubtable::Ligature(l) => {
                        let Some(idx) = l.coverage.get(glyphs[p]) else { continue };
                        let Some(set) = l.ligature_sets.get(idx) else { continue };
                        let mut done = false;
                        for lig in set {
                            let comps: Vec<GlyphId> = lig.components.into_iter().collect();
                            if p + 1 + comps.len() <= glyphs.len() && glyphs[p + 1..p + 1 + comps.len()] == comps[..] {
                                glyphs.splice(p..p + 1 + comps.len(), [lig.glyph]);
                                done = true;
                                break;
                            }
                        }
                        if !done {
                            continue;
                        }
                    }
                    _ => continue,
                }
                break;
            }
            if !advanced {
                p += 1;
            }
        }
    }
}

/// Fallback advance for a character no font in the chain has (the browser would use a system
/// fallback font; emoji are about 1.2em wide).
fn missing_advance(character: char, size: f32) -> f32 {
    match character as u32 {
        0xFE00..=0xFE0F | 0x200B..=0x200D | 0x20E3 | 0x1F3FB..=0x1F3FF => 0.0,
        0x2E80..=0x9FFF | 0xAC00..=0xD7A3 | 0xFF00..=0xFF60 | 0x3000..=0x303F => size,
        0x2190..=0x2BFF | 0x1F000..=0x1FAFF | 0x2600..=0x27BF => size * 1.248,
        _ => size * 0.6,
    }
}

/// Lays out `text`: splits it into runs by font, runs GSUB, then advances with `kern` pairs.
/// Returns the glyphs and the total advance.
fn place(chain: &[Entry], text: &str, font: &Font, letter_spacing: f32) -> (Vec<Placed>, f32) {
    let size = font.size;
    let instances: Vec<Option<Face<'static>>> = chain.iter().map(|e| e.font.variable.then(|| e.font.instance(font.weight, size))).collect();
    let base_features = feature_set(font, letter_spacing, None);
    let plain_style = font.features.is_none() && letter_spacing == 0.0;
    let mut out = Vec::new();
    let mut x = 0.0f32;
    let chars: Vec<char> = text.chars().collect();
    let mut k = 0;
    while k < chars.len() {
        let c = chars[k];
        let Some(i) = chain.iter().position(|e| e.covers(c)) else {
            if !c.is_control() {
                x += missing_advance(c, size) + letter_spacing;
            }
            k += 1;
            continue;
        };
        // the run of characters this font renders
        let mut end = k + 1;
        while end < chars.len() && chain.iter().position(|e| e.covers(chars[end])) == Some(i) {
            end += 1;
        }
        let f = &chain[i].font;
        let own;
        let features = match &chain[i].features {
            Some(ff) => {
                own = feature_set(font, letter_spacing, Some(ff));
                &own
            }
            None => &base_features,
        };
        let plain_set = plain_style && chain[i].features.is_none();
        let kerning = features.iter().find(|(t, _)| t.to_bytes() == *b"kern").is_none_or(|(_, v)| *v != 0);
        let face = instances[i].as_ref().unwrap_or(&f.face);
        let mut glyphs: Vec<GlyphId> = chars[k..end].iter().filter_map(|&ch| face.glyph_index(ch)).collect();
        if !plain_set || face.tables().gsub.is_some() {
            substitute(face, &mut glyphs, features);
        }
        let scale = size / f.upem;
        let mut prev: Option<GlyphId> = None;
        for g in glyphs {
            if let Some(left) = prev
                && kerning
            {
                x += kern(face, left, g).unwrap_or(0) as f32 * scale;
            }
            out.push(Placed { font: Some(i), glyph: g, x });
            x += face.glyph_hor_advance(g).unwrap_or(0) as f32 * scale + letter_spacing;
            prev = Some(g);
        }
        k = end;
    }
    (out, x)
}

fn width_with(chain: &[Entry], text: &str, font: &Font) -> f32 {
    place(chain, text, font, 0.0).1
}

fn plain(size: f32) -> Font {
    Font { size, weight: 400, italic: false, family: FontFamily::Sans, names: None, features: None, stretch: 100 }
}

impl FontMetrics for SystemFont {
    fn text_width(&self, text: &str, size: f32) -> f32 {
        self.text_width_font(text, &plain(size))
    }

    fn text_width_font(&self, text: &str, font: &Font) -> f32 {
        let key = font_key(font, 0.0);
        if let Some(w) = self.widths.borrow().get(&key).and_then(|m| m.get(text)) {
            return *w;
        }
        let w = width_with(&self.chain(font), text, font);
        let mut c = self.widths.borrow_mut();
        let m = c.entry(key).or_default();
        if m.len() > 200_000 {
            m.clear();
        }
        m.insert(text.into(), w);
        w
    }

    fn line_height(&self, size: f32) -> f32 {
        self.line_height_font(&plain(size))
    }

    fn line_height_font(&self, font: &Font) -> f32 {
        // Blink: lround(ascent) + lround(descent) + lround(line gap) for the primary font.
        let (a, d, g) = self.primary(font).line(font.size);
        a.round() + d.round() + g.round()
    }

    fn ascent(&self, font: &Font) -> f32 {
        self.primary(font).line(font.size).0.round()
    }

    fn descent(&self, font: &Font) -> f32 {
        self.primary(font).line(font.size).1.round()
    }

    fn add_font_face(&self, face: &FontFace, data: &[u8]) -> bool {
        let Some(sfnt) = decode_font(data) else { return false };
        let Some(font) = Fnt::parse(sfnt, 0) else { return false };
        let range: Rc<[(u32, u32)]> = Rc::from(face.unicode_range.clone());
        self.web.borrow_mut().entry(face.family.clone()).or_default().push(WebFace {
            weight: face.weight,
            italic: face.italic,
            stretch: face.stretch,
            entry: Entry { font: Rc::new(font), range, features: face.features.as_deref().map(Rc::from) },
            range: face.unicode_range.clone(),
        });
        self.chains.borrow_mut().clear();
        self.widths.borrow_mut().clear();
        self.shapes.borrow_mut().clear();
        true
    }

    fn image_size(&self, src: &str) -> Option<(f32, f32)> {
        self.images.borrow().get(src).copied()
    }
}

fn face_id(faces: &RefCell<Vec<(Rc<Fnt>, u16)>>, font: &Rc<Fnt>, weight: u16) -> u32 {
    let w = if font.variable { weight } else { 0 };
    let mut list = faces.borrow_mut();
    if let Some(i) = list.iter().position(|(f, fw)| Rc::ptr_eq(f, font) && *fw == w) {
        return i as u32;
    }
    list.push((font.clone(), w));
    (list.len() - 1) as u32
}

struct Outline<'p> {
    path: &'p mut castilia::raster::path::Path,
    s: f32,
}

impl ttf_parser::OutlineBuilder for Outline<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.path.move_to(castilia::raster::path::pt(x * self.s, -y * self.s));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.path.line_to(castilia::raster::path::pt(x * self.s, -y * self.s));
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.path.quad_to(castilia::raster::path::pt(x1 * self.s, -y1 * self.s), castilia::raster::path::pt(x * self.s, -y * self.s));
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.path.cubic_to(castilia::raster::path::pt(x1 * self.s, -y1 * self.s), castilia::raster::path::pt(x2 * self.s, -y2 * self.s), castilia::raster::path::pt(x * self.s, -y * self.s));
    }
    fn close(&mut self) {}
}

impl SystemFont {
    fn shape_uncached(&self, text: &str, font: &Font, letter_spacing: f32) -> Vec<castilia::raster::Glyph> {
        let chain = self.chain(font);
        let (placed, _) = place(&chain, text, font, letter_spacing);
        placed
            .into_iter()
            .filter_map(|p| {
                let f = &chain[p.font?].font;
                let bold_face = f.variable || f.face.weight().to_number() >= 600;
                let italic_face = f.face.is_italic() || f.face.is_oblique();
                let off = |k: &str| font.features.as_deref().is_some_and(|fs| fs.split(',').any(|e| e == k));
                Some(castilia::raster::Glyph {
                    face: face_id(&self.faces, f, font.weight),
                    id: p.glyph.0,
                    x: p.x,
                    synthetic_bold: font.weight >= 600 && !bold_face && !off("_synw=0"),
                    synthetic_italic: font.italic && !italic_face && !off("_syns=0"),
                })
            })
            .collect()
    }
}

impl castilia::raster::GlyphSource for SystemFont {
    fn shape(&self, text: &str, font: &Font, letter_spacing: f32) -> Vec<castilia::raster::Glyph> {
        let key = font_key(font, letter_spacing);
        if let Some(g) = self.shapes.borrow().get(&key).and_then(|m| m.get(text)) {
            return g.to_vec();
        }
        let g = self.shape_uncached(text, font, letter_spacing);
        let mut c = self.shapes.borrow_mut();
        let m = c.entry(key).or_default();
        if m.len() > 50_000 {
            m.clear();
        }
        m.insert(text.into(), Rc::from(g.as_slice()));
        g
    }

    fn outline(&self, face: u32, glyph: u16, size: f32, path: &mut castilia::raster::path::Path) -> bool {
        let Some((font, weight)) = self.faces.borrow().get(face as usize).cloned() else { return false };
        let f = if font.variable { font.instance(weight, size) } else { font.face.clone() };
        let mut b = Outline { path, s: size / font.upem };
        f.outline_glyph(GlyphId(glyph), &mut b).is_some()
    }

    fn underline(&self, font: &Font) -> (f32, f32) {
        let f = self.primary(font);
        let s = font.size / f.upem;
        match f.face.underline_metrics() {
            Some(m) => (-(m.position as f32) * s, (m.thickness as f32 * s).max(1.0)),
            None => (font.size * 0.11, (font.size / 14.0).max(1.0)),
        }
    }
}
