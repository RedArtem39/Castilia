//! Embedding API: a [`View`] is one browsing context with input, scrolling, navigation and
//! painting, in the spirit of Android `WebView` / `GeckoSession`.
//!
//! The pieces an embedder plugs in:
//!
//! - a [`Fetcher`] (network), and fonts implementing [`FontMetrics`] + [`GlyphSource`];
//! - a [`Delegate`] that hears about navigation, title and cursor changes, dialogs and the
//!   clipboard;
//! - an output: either a [`Surface`] (a pixel buffer the built-in software [`RasterCompositor`]
//!   paints into; windows, offscreen buffers and screenshots are surfaces), or a custom
//!   [`Compositor`] that consumes [`Frame`]s directly (GPU, terminal graphics, remote display).
//!
//! The host drives the view: forward [`InputEvent`]s, call [`View::tick`] from its event loop,
//! and [`View::paint`] when [`View::needs_paint`] says so. Everything is single threaded and
//! deterministic; `tick` advances script time.
use crate::css::Viewport;
use crate::dom::NodeId;
use crate::layout::{Command, DisplayList, Font, FontMetrics, Rect};
use crate::network::{Fetcher, LoadOptions, SharedFetcherHost};
use crate::page::Page;
use crate::raster::{GlyphCache, GlyphSource, ImageCache, Painter, Pixmap, path::Mat};
use alloc::{
    boxed::Box,
    collections::BTreeMap,
    rc::Rc,
    string::{String, ToString},
    vec::Vec,
};
use core::cell::RefCell;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
}

impl Modifiers {
    fn arr(self) -> [bool; 4] {
        [self.shift, self.ctrl, self.alt, self.meta]
    }
    /// Ctrl on Linux/Windows, Cmd on macOS.
    pub fn command(self) -> bool {
        self.ctrl || self.meta
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
}

impl MouseButton {
    fn dom(self) -> u8 {
        match self {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            MouseButton::Right => 2,
        }
    }
    fn mask(self) -> u8 {
        match self {
            MouseButton::Left => 1,
            MouseButton::Middle => 4,
            MouseButton::Right => 2,
        }
    }
}

/// Input in view coordinates (CSS px from the top-left of the view).
#[derive(Clone, Debug, PartialEq)]
pub enum InputEvent {
    MouseMove { x: f32, y: f32, mods: Modifiers },
    /// `clicks` is the click count the platform reports (2 for a double click).
    MouseDown { x: f32, y: f32, button: MouseButton, clicks: u32, mods: Modifiers },
    MouseUp { x: f32, y: f32, button: MouseButton, mods: Modifiers },
    /// The pointer left the view.
    MouseLeave,
    /// Scroll by `dx`/`dy` px (positive = content moves up / left).
    Wheel { x: f32, y: f32, dx: f32, dy: f32, mods: Modifiers },
    /// `key` is a DOM key value: "a", "A", "Enter", "ArrowLeft", "Backspace", ...; `code` the
    /// physical key ("KeyA"), may be empty. Printable text arrives separately as `Text`.
    KeyDown { key: String, code: String, mods: Modifiers, repeat: bool },
    KeyUp { key: String, code: String, mods: Modifiers },
    /// Committed text (typing, IME, paste).
    Text(String),
    /// The window gained or lost keyboard focus.
    Focus(bool),
}

/// Pointer shape the page asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cursor {
    Default,
    Pointer,
    Text,
    Wait,
    Progress,
    Move,
    NotAllowed,
    Crosshair,
    Help,
    Grab,
    Grabbing,
    ResizeHorizontal,
    ResizeVertical,
    ResizeDiagonal,
    ZoomIn,
    ZoomOut,
    Copy,
    ContextMenu,
    Cell,
    Hidden,
}

impl Cursor {
    fn from_css(i: u8) -> Option<Cursor> {
        Some(match crate::css::CURSORS.get(i as usize).copied()? {
            "default" => Cursor::Default,
            "pointer" => Cursor::Pointer,
            "text" | "vertical-text" => Cursor::Text,
            "wait" => Cursor::Wait,
            "progress" => Cursor::Progress,
            "move" | "all-scroll" => Cursor::Move,
            "not-allowed" | "no-drop" => Cursor::NotAllowed,
            "crosshair" => Cursor::Crosshair,
            "help" => Cursor::Help,
            "grab" => Cursor::Grab,
            "grabbing" => Cursor::Grabbing,
            "col-resize" | "ew-resize" | "e-resize" | "w-resize" => Cursor::ResizeHorizontal,
            "row-resize" | "ns-resize" | "n-resize" | "s-resize" => Cursor::ResizeVertical,
            "nesw-resize" | "nwse-resize" | "ne-resize" | "nw-resize" | "se-resize" | "sw-resize" => Cursor::ResizeDiagonal,
            "zoom-in" => Cursor::ZoomIn,
            "zoom-out" => Cursor::ZoomOut,
            "copy" | "alias" => Cursor::Copy,
            "context-menu" => Cursor::ContextMenu,
            "cell" => Cursor::Cell,
            "none" => Cursor::Hidden,
            _ => return None,
        })
    }
}

/// Where a navigation should go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// Replace the current page.
    Same,
    /// `target=_blank`, `window.open`: the embedder decides (new tab/window, or same view).
    NewWindow,
}

/// Load progress reported to the delegate.
#[derive(Clone, Debug, PartialEq)]
pub enum LoadEvent {
    Started(String),
    Finished(String),
    Failed(String, String),
}

/// Callbacks from the view to the embedder. Every method has a default.
pub trait Delegate {
    /// A link, form or script wants to navigate. Return `false` to block it (the embedder may
    /// open it elsewhere instead).
    fn navigation_requested(&mut self, _url: &str, _target: Target) -> bool {
        true
    }
    fn load(&mut self, _event: LoadEvent) {}
    fn title_changed(&mut self, _title: &str) {}
    fn url_changed(&mut self, _url: &str) {}
    fn cursor_changed(&mut self, _cursor: Cursor) {}
    /// A new frame is ready (the embedder should call `paint` soon).
    fn invalidate(&mut self) {}
    fn alert(&mut self, _message: &str) {}
    fn confirm(&mut self, _message: &str) -> bool {
        false
    }
    fn prompt(&mut self, _message: &str, default: &str) -> Option<String> {
        Some(default.to_string())
    }
    fn console(&mut self, _line: &str) {}
    fn clipboard_write(&mut self, _text: &str) {}
    fn clipboard_read(&mut self) -> Option<String> {
        None
    }
}

/// A delegate that accepts every navigation and ignores everything else.
pub struct DefaultDelegate;
impl Delegate for DefaultDelegate {}

/// What the compositor gets each frame: the page's display list in page coordinates, the
/// scroll position, and an overlay (caret, selection, scrollbars) in view coordinates.
pub struct Frame<'a> {
    pub content: &'a DisplayList,
    pub scroll: (f32, f32),
    pub overlay: &'a [Command],
    pub width: usize,
    pub height: usize,
}

/// A pixel target for the built-in software compositor (a window back buffer, an offscreen
/// image, a terminal-graphics frame...).
pub trait Surface {
    /// The buffer to paint into. Its size should be the view size.
    fn pixmap(&mut self) -> &mut Pixmap;
    /// The frame is complete (blit, swap, encode...).
    fn present(&mut self) {}
}

/// An offscreen surface.
pub struct Offscreen(pub Pixmap);

impl Surface for Offscreen {
    fn pixmap(&mut self) -> &mut Pixmap {
        &mut self.0
    }
}

/// Turns frames into output. The view calls it from [`View::paint_with`].
pub trait Compositor {
    fn composite(&mut self, frame: &Frame, fonts: &dyn FontMetrics, glyphs: &dyn GlyphSource, images: &ImageCache);
}

/// Software compositing into a [`Surface`] with the engine's rasterizer.
pub struct RasterCompositor<'s> {
    pub surface: &'s mut dyn Surface,
    pub glyph_cache: &'s mut GlyphCache,
}

impl Compositor for RasterCompositor<'_> {
    fn composite(&mut self, frame: &Frame, fonts: &dyn FontMetrics, glyphs: &dyn GlyphSource, images: &ImageCache) {
        let px = self.surface.pixmap();
        if px.width != frame.width || px.height != frame.height {
            *px = Pixmap::new(frame.width, frame.height);
        }
        let mut p = Painter { glyphs, metrics: fonts, images, cache: self.glyph_cache };
        p.paint(frame.content, px, frame.scroll);
        p.paint_commands(frame.overlay, px, Mat::IDENTITY);
        self.surface.present();
    }
}

/// Bridges the page's script host to the fetcher and the delegate.
struct ViewHost<F: Fetcher> {
    net: SharedFetcherHost<F>,
    delegate: Rc<RefCell<Box<dyn Delegate>>>,
}

impl<F: Fetcher> crate::js::Host for ViewHost<F> {
    fn fetch(&mut self, method: &str, url: &str, headers: &[(String, String)], body: Option<&str>) -> Option<crate::js::HostResponse> {
        self.net.fetch(method, url, headers, body)
    }
    fn alert(&mut self, message: &str) {
        self.delegate.borrow_mut().alert(message);
    }
    fn confirm(&mut self, message: &str) -> bool {
        self.delegate.borrow_mut().confirm(message)
    }
    fn prompt(&mut self, message: &str, default: &str) -> Option<String> {
        self.delegate.borrow_mut().prompt(message, default)
    }
}

/// A point in the page's text: a `Text` command and a character offset in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextPos {
    pub command: usize,
    pub offset: usize,
}

#[derive(Clone, Copy, Debug)]
struct Selecting {
    /// Anchor and focus in page coordinates (re-resolved after every layout).
    anchor: (f32, f32),
    focus: (f32, f32),
    /// Double click: extend to whole words.
    words: bool,
}

/// One browsing context.
pub struct View<F: Fetcher + 'static, T: FontMetrics + GlyphSource> {
    fetcher: Rc<RefCell<F>>,
    pub fonts: T,
    delegate: Rc<RefCell<Box<dyn Delegate>>>,
    config: crate::config::EngineConfig,
    page: Option<Page>,
    display: DisplayList,
    url: String,
    title: String,
    history: Vec<String>,
    history_pos: usize,
    width: f32,
    height: f32,
    images: ImageCache,
    glyph_cache: GlyphCache,
    cursor: Cursor,
    pointer: Option<(f32, f32)>,
    pressed: Option<(NodeId, MouseButton, (f32, f32))>,
    buttons: u8,
    selection: Option<Selecting>,
    window_focused: bool,
    caret_on: bool,
    caret_clock: f64,
    needs_layout: bool,
    needs_paint: bool,
    /// Virtual time not yet given to scripts.
    pending_ms: f64,
}

/// Text editing elements get a caret and the text cursor.
fn is_text_control(page: &Page, id: NodeId) -> bool {
    let n = &page.document.nodes[id];
    match n.tag() {
        Some("textarea") => true,
        Some("input") => {
            let t = n.attribute("type").unwrap_or("text").to_ascii_lowercase();
            matches!(t.as_str(), "text" | "search" | "email" | "url" | "tel" | "password" | "number" | "")
        }
        _ => n.attribute("contenteditable").is_some_and(|v| v != "false"),
    }
}

impl<F: Fetcher + 'static, T: FontMetrics + GlyphSource> View<F, T> {
    pub fn new(fetcher: F, fonts: T, delegate: Box<dyn Delegate>, width: f32, height: f32) -> Self {
        View {
            fetcher: Rc::new(RefCell::new(fetcher)),
            fonts,
            delegate: Rc::new(RefCell::new(delegate)),
            config: crate::config::EngineConfig::default(),
            page: None,
            display: DisplayList { width, height: 0.0, background: 0, commands: Vec::new(), hit_regions: Vec::new(), container_sizes: Vec::new(), scrollers: Vec::new(), cursors: BTreeMap::new(), groups: Vec::new(), scroll_pos: (0.0, 0.0) },
            url: String::new(),
            title: String::new(),
            history: Vec::new(),
            history_pos: 0,
            width,
            height,
            images: ImageCache::default(),
            glyph_cache: GlyphCache::new(),
            cursor: Cursor::Default,
            pointer: None,
            pressed: None,
            buttons: 0,
            selection: None,
            window_focused: true,
            caret_on: true,
            caret_clock: 0.0,
            needs_layout: false,
            needs_paint: true,
            pending_ms: 0.0,
        }
    }

    /// Engine settings for pages loaded from now on (execution mode, limits).
    pub fn set_config(&mut self, config: crate::config::EngineConfig) {
        self.config = config;
    }

    pub fn fetcher(&self) -> Rc<RefCell<F>> {
        self.fetcher.clone()
    }

    pub fn page(&self) -> Option<&Page> {
        self.page.as_ref()
    }
    pub fn page_mut(&mut self) -> Option<&mut Page> {
        self.page.as_mut()
    }
    /// (reused, computed) box layouts of the current page, for diagnostics.
    pub fn layout_cache_stats(&self) -> (usize, usize) {
        self.page.as_ref().map(|p| p.layout_cache_stats()).unwrap_or_default()
    }

    pub fn display_list(&self) -> &DisplayList {
        &self.display
    }
    pub fn url(&self) -> &str {
        &self.url
    }
    pub fn title(&self) -> &str {
        &self.title
    }
    pub fn cursor(&self) -> Cursor {
        self.cursor
    }
    pub fn size(&self) -> (f32, f32) {
        (self.width, self.height)
    }
    pub fn can_go_back(&self) -> bool {
        self.history_pos > 0
    }
    pub fn can_go_forward(&self) -> bool {
        self.history_pos + 1 < self.history.len()
    }

    // ------------------------------------------------------------------ navigation

    /// Load `url` and add it to the session history.
    pub fn load_url(&mut self, url: &str) {
        self.history.truncate(self.history_pos + 1);
        self.history.push(url.to_string());
        self.history_pos = self.history.len() - 1;
        self.open(url);
    }

    pub fn reload(&mut self) {
        let u = self.url.clone();
        if !u.is_empty() {
            self.open(&u);
        }
    }

    pub fn go_back(&mut self) {
        if self.can_go_back() {
            self.history_pos -= 1;
            let u = self.history[self.history_pos].clone();
            self.open(&u);
        }
    }

    pub fn go_forward(&mut self) {
        if self.can_go_forward() {
            self.history_pos += 1;
            let u = self.history[self.history_pos].clone();
            self.open(&u);
        }
    }

    fn open(&mut self, url: &str) {
        self.delegate.borrow_mut().load(LoadEvent::Started(url.to_string()));
        let config = self.config.clone();
        let result = {
            let mut f = self.fetcher.borrow_mut();
            crate::network::load_page_with(&mut *f, url, self.width, &self.fonts, LoadOptions { config, code_memory: None, interrupt: None, skip_layout: true })
        };
        match result {
            Ok(loaded) => {
                self.url = loaded.url.clone();
                if let Some(slot) = self.history.get_mut(self.history_pos) {
                    *slot = loaded.url.clone();
                }
                self.page = loaded.page;
                self.display = loaded.display;
                self.after_load();
                let u = self.url.clone();
                self.delegate.borrow_mut().url_changed(&u);
                self.delegate.borrow_mut().load(LoadEvent::Finished(u));
            }
            Err(e) => {
                self.delegate.borrow_mut().load(LoadEvent::Failed(url.to_string(), e.clone()));
                let html = alloc::format!("<!doctype html><title>Error</title><body style='font:16px sans-serif;margin:40px'><h1>This page could not be loaded</h1><p>{}</p>", escape_html(&e));
                self.show_html(&html, url);
            }
        }
    }

    /// Show `html` as if it had been loaded from `base_url` (no network for the document itself;
    /// subresources and scripts' requests still go through the fetcher).
    pub fn load_html(&mut self, html: &str, base_url: &str) {
        self.history.truncate(self.history_pos + 1);
        self.history.push(base_url.to_string());
        self.history_pos = self.history.len() - 1;
        self.show_html(html, base_url);
    }

    fn show_html(&mut self, html: &str, base_url: &str) {
        let doc = crate::html::parse(html);
        let options = crate::page::PageOptions { url: Some(base_url.to_string()), viewport: Some((self.width, self.height)), config: self.config.clone(), ..Default::default() };
        let fetcher = self.fetcher.clone();
        let base = base_url.to_string();
        let page = Page::load(doc, "", options, |src| {
            let mut f = fetcher.borrow_mut();
            let u = f.resolve(&base, src)?;
            f.get(&u, 8 << 20).map(|r| crate::encoding::decode_resource(&r.body, None))
        });
        self.url = base_url.to_string();
        self.page = Some(page);
        self.after_load();
    }

    fn after_load(&mut self) {
        self.selection = None;
        self.pressed = None;
        self.images = ImageCache::default();
        if let Some(page) = self.page.as_mut() {
            let host = ViewHost { net: SharedFetcherHost { fetcher: self.fetcher.clone() }, delegate: self.delegate.clone() };
            page.set_host(Box::new(host));
        }
        // fragment target
        if let Some(frag) = self.url.split_once('#').map(|(_, f)| f.to_string()) {
            self.scroll_to_fragment(&frag);
        }
        self.relayout();
        self.update_title();
        self.needs_paint = true;
        self.delegate.borrow_mut().invalidate();
    }

    fn update_title(&mut self) {
        let Some(page) = &self.page else { return };
        let d = &page.document;
        let t = d.nodes.iter().position(|n| n.tag() == Some("title")).and_then(|id| d.text_content(id)).map(|t| t.split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
        if t != self.title {
            self.title = t.clone();
            self.delegate.borrow_mut().title_changed(&t);
        }
    }

    fn scroll_to_fragment(&mut self, frag: &str) {
        let Some(page) = self.page.as_mut() else { return };
        let d = &page.document;
        let target = d.nodes.iter().enumerate().find(|(id, n)| d.in_main_document(*id) && (n.attribute("id") == Some(frag) || (n.tag() == Some("a") && n.attribute("name") == Some(frag)))).map(|(id, _)| id);
        let mut ui = d.ui.get();
        ui.target = target;
        d.ui.set(ui);
        if let Some(t) = target {
            self.relayout();
            self.scroll_into_view(t);
        }
    }

    /// Handle navigation scripts or activation requested since the last call.
    fn follow_navigation(&mut self) {
        let Some(next) = self.page.as_mut().and_then(|p| p.take_navigation()) else { return };
        let abs = self.fetcher.borrow().resolve(&self.url, &next).unwrap_or(next);
        if !self.delegate.borrow_mut().navigation_requested(&abs, Target::Same) {
            return;
        }
        // same document, new fragment: scroll only
        let strip = |u: &str| u.split('#').next().unwrap_or("").to_string();
        if strip(&abs) == strip(&self.url) && abs.contains('#') {
            self.url = abs.clone();
            if let Some(slot) = self.history.get_mut(self.history_pos) {
                *slot = abs.clone();
            }
            let frag = abs.split_once('#').map(|(_, f)| f.to_string()).unwrap_or_default();
            self.scroll_to_fragment(&frag);
            self.delegate.borrow_mut().url_changed(&abs);
            return;
        }
        self.load_url(&abs);
    }

    // ------------------------------------------------------------------ frame loop

    /// Resize the view (CSS px).
    pub fn resize(&mut self, width: f32, height: f32) {
        if (width, height) != (self.width, self.height) {
            self.width = width.max(1.0);
            self.height = height.max(1.0);
            self.relayout();
        }
    }

    /// Let `ms` of time pass: timers, animation frames, caret blink, pending layout.
    /// Returns whether a new frame should be painted.
    pub fn tick(&mut self, ms: f64) -> bool {
        self.pending_ms += ms;
        if let Some(page) = self.page.as_mut() {
            // run timers in 16 ms steps so animation frames see a steady clock
            while self.pending_ms >= 16.0 {
                self.pending_ms -= 16.0;
                if page.advance_time(16.0) {
                    self.needs_layout = true;
                }
            }
        }
        self.caret_clock += ms;
        if self.caret_clock >= 500.0 {
            self.caret_clock = 0.0;
            if self.focused_text_control().is_some() {
                self.caret_on = !self.caret_on;
                self.needs_paint = true;
            }
        }
        self.sync();
        self.needs_paint
    }

    pub fn needs_paint(&self) -> bool {
        self.needs_paint || self.needs_layout
    }

    /// Apply DOM changes and navigation that happened since the last call.
    fn sync(&mut self) {
        // focus moved (Tab, scripts, clicks): :focus styles need a new layout
        if let Some(p) = self.page.as_ref()
            && p.document.ui.get().focus != p.focused()
        {
            self.needs_layout = true;
        }
        let dirty = self.page.as_mut().is_some_and(|p| p.take_dirty());
        if dirty || self.needs_layout {
            self.relayout();
        }
        let scrolled = self.page.as_mut().map(|p| p.take_scrolled()).unwrap_or_default();
        if !scrolled.is_empty() {
            if scrolled.iter().all(Option::is_none) && !self.needs_layout {
                self.rescroll();
            } else {
                self.relayout();
            }
            for s in scrolled {
                if let Some(p) = self.page.as_mut() {
                    p.fire_scroll(s);
                }
            }
        }
        if let Some(t) = self.page.as_mut().and_then(|p| p.take_scroll_into_view()) {
            self.scroll_into_view(t);
        }
        self.follow_navigation();
        // the page changed its own URL: same-document fragment navigation (or history.pushState)
        let page_url = self.page.as_ref().map(|p| p.url().to_string());
        if let Some(u) = page_url
            && !u.is_empty()
            && u != self.url
        {
            let strip = |u: &str| u.split('#').next().unwrap_or("").to_string();
            let fragment_only = strip(&u) == strip(&self.url);
            self.url = u.clone();
            if let Some(slot) = self.history.get_mut(self.history_pos) {
                *slot = u.clone();
            }
            if fragment_only && let Some((_, f)) = u.split_once('#') {
                let f = f.to_string();
                self.scroll_to_fragment(&f);
            }
            self.delegate.borrow_mut().url_changed(&u);
        }
        self.update_title();
    }

    fn relayout(&mut self) {
        let Some(page) = self.page.as_mut() else { return };
        let vp = Viewport::new(self.width, self.height);
        let mut list = page.render_viewport(vp, &self.fonts);
        // scripts that measure the page react to the first layout
        for _ in 0..2 {
            if !page.after_layout() {
                break;
            }
            list = page.render_viewport(vp, &self.fonts);
        }
        // clamp scroll offsets to what the new layout allows
        let mut limits = BTreeMap::new();
        let root = page.document.root;
        let vmax = ((list.width - self.width).max(0.0), (list.height - self.height).max(0.0));
        limits.insert(root, vmax);
        for s in &list.scrollers {
            limits.insert(s.node, s.max_scroll());
        }
        let mut changed = false;
        for (k, v) in page.document.scroll.iter_mut() {
            let (mx, my) = limits.get(k).copied().unwrap_or((0.0, 0.0));
            let c = (v.0.clamp(0.0, mx), v.1.clamp(0.0, my));
            if c != *v {
                *v = c;
                changed = true;
            }
        }
        if changed {
            list = page.render_viewport(vp, &self.fonts);
        }
        page.set_scroll_limits(limits);
        // images: fetch new sources once
        let missing: Vec<String> = Page::image_sources(&list).into_iter().filter(|s| !s.starts_with("data:") && !self.images.bytes.contains_key(s)).collect();
        if !missing.is_empty() {
            let mut f = self.fetcher.borrow_mut();
            let mut sizes = BTreeMap::new();
            for src in missing.into_iter().take(64) {
                let Ok(u) = f.resolve(&self.url, &src) else { continue };
                let bytes = f.get(&u, 8 << 20).map(|r| r.body).unwrap_or_default();
                if let Some((w, h)) = crate::image::probe_size(&bytes) {
                    sizes.insert(src.clone(), (w as f32, h as f32));
                }
                self.images.bytes.insert(src, bytes);
            }
            drop(f);
            if !sizes.is_empty() {
                page.set_image_sizes(sizes);
                list = page.render_viewport(vp, &self.fonts);
            }
        }
        self.display = list;
        self.needs_layout = false;
        self.needs_paint = true;
        self.delegate.borrow_mut().invalidate();
    }

    /// Paint into a surface with the built-in software compositor.
    pub fn paint(&mut self, surface: &mut dyn Surface) {
        let mut cache = core::mem::take(&mut self.glyph_cache);
        {
            let mut c = RasterCompositor { surface, glyph_cache: &mut cache };
            self.paint_with(&mut c);
        }
        self.glyph_cache = cache;
    }

    /// Hand the current frame to any compositor.
    pub fn paint_with(&mut self, compositor: &mut dyn Compositor) {
        if self.needs_layout {
            self.relayout();
        }
        let overlay = self.overlay();
        let frame = Frame { content: &self.display, scroll: self.scroll(), overlay: &overlay, width: self.width as usize, height: self.height as usize };
        compositor.composite(&frame, &self.fonts, &self.fonts, &self.images);
        self.needs_paint = false;
    }

    /// Render the whole page (not only the viewport) into a new pixmap.
    pub fn screenshot_full(&mut self) -> Pixmap {
        let h = self.display.height.max(self.height) as usize;
        let mut px = Pixmap::new(self.width as usize, h);
        let mut p = Painter { glyphs: &self.fonts, metrics: &self.fonts, images: &self.images, cache: &mut self.glyph_cache };
        p.paint(&self.display, &mut px, (0.0, 0.0));
        px
    }

    // ------------------------------------------------------------------ scrolling

    /// Viewport scroll position.
    pub fn scroll(&self) -> (f32, f32) {
        self.page.as_ref().and_then(|p| p.document.scroll.get(&p.document.root).copied()).unwrap_or((0.0, 0.0))
    }

    pub fn scroll_to(&mut self, x: f32, y: f32) {
        self.set_scroll(None, x, y);
    }

    pub fn scroll_by(&mut self, dx: f32, dy: f32) {
        let (x, y) = self.scroll();
        self.set_scroll(None, x + dx, y + dy);
    }

    /// Scroll a container (`None` = viewport). Returns whether the offset changed.
    fn set_scroll(&mut self, node: Option<NodeId>, x: f32, y: f32) -> bool {
        let Some(page) = self.page.as_mut() else { return false };
        let key = node.unwrap_or(page.document.root);
        let (mx, my) = match node {
            None => ((self.display.width - self.width).max(0.0), (self.display.height - self.height).max(0.0)),
            Some(n) => self.display.scrollers.iter().find(|s| s.node == n).map(|s| s.max_scroll()).unwrap_or((0.0, 0.0)),
        };
        let next = (x.clamp(0.0, mx), y.clamp(0.0, my));
        let cur = page.document.scroll.get(&key).copied().unwrap_or((0.0, 0.0));
        if next == cur {
            return false;
        }
        page.document.scroll.insert(key, next);
        page.fire_scroll(node);
        if node.is_none() && !self.needs_layout {
            self.rescroll();
        } else {
            self.relayout();
        }
        true
    }

    /// The viewport scrolled: move fixed and sticky content instead of laying out again.
    fn rescroll(&mut self) {
        let s = self.scroll();
        if self.display.rescroll(s, self.width, self.height)
            && let Some(page) = self.page.as_ref()
        {
            page.refresh_rects(&self.display);
        }
        self.needs_paint = true;
        self.delegate.borrow_mut().invalidate();
    }

    /// Scroll so that `node`'s box is visible (its scroll containers first, then the viewport).
    pub fn scroll_into_view(&mut self, node: NodeId) {
        let Some(rect) = self.box_of(node) else { return };
        // innermost scroller first
        let scrollers: Vec<_> = self.display.scrollers.iter().filter(|s| s.node != node && self.page.as_ref().is_some_and(|p| p.document.is_inclusive_ancestor(s.node, node))).copied().collect();
        for s in scrollers.iter().rev() {
            let cur = self.page.as_ref().and_then(|p| p.document.scroll.get(&s.node).copied()).unwrap_or((0.0, 0.0));
            let dy = if rect.y < s.port.y { rect.y - s.port.y } else if rect.y + rect.height > s.port.y + s.port.height { (rect.y + rect.height - s.port.y - s.port.height).min(rect.y - s.port.y) } else { 0.0 };
            if dy != 0.0 {
                self.set_scroll(Some(s.node), cur.0, cur.1 + dy);
            }
        }
        let Some(rect) = self.box_of(node) else { return };
        let (sx, sy) = self.scroll();
        let ny = if rect.y < sy || rect.y + rect.height > sy + self.height { rect.y } else { sy };
        self.set_scroll(None, sx, ny);
    }

    /// Border box of `node` from the last layout (page coordinates).
    pub fn box_of(&self, node: NodeId) -> Option<Rect> {
        self.display.hit_regions.iter().find(|h| h.node == node).map(|h| h.rect)
    }

    /// The innermost user-scrollable container under a page point that can still move by (dx, dy).
    fn scroller_at(&self, px: f32, py: f32, dx: f32, dy: f32) -> Option<NodeId> {
        let page = self.page.as_ref()?;
        let under = self.display.hit_test(px, py)?;
        let mut best = None;
        for s in &self.display.scrollers {
            if !s.port.contains(px, py) || !page.document.is_inclusive_ancestor(s.node, under) {
                continue;
            }
            let (mx, my) = s.max_scroll();
            let cur = page.document.scroll.get(&s.node).copied().unwrap_or((0.0, 0.0));
            let can_y = s.user_y && ((dy > 0.0 && cur.1 < my) || (dy < 0.0 && cur.1 > 0.0));
            let can_x = s.user_x && ((dx > 0.0 && cur.0 < mx) || (dx < 0.0 && cur.0 > 0.0));
            if can_x || can_y {
                // scrollers are listed outer to inner in node order; keep the deepest
                if best.is_none_or(|b: NodeId| page.document.is_inclusive_ancestor(b, s.node)) {
                    best = Some(s.node);
                }
            }
        }
        best
    }

    // ------------------------------------------------------------------ input

    fn to_page(&self, x: f32, y: f32) -> (f32, f32) {
        let (sx, sy) = self.scroll();
        (x + sx, y + sy)
    }

    fn focused_text_control(&self) -> Option<NodeId> {
        let page = self.page.as_ref()?;
        let f = page.focused()?;
        is_text_control(page, f).then_some(f)
    }

    fn set_ui(&mut self, f: impl FnOnce(&mut crate::dom::UiState)) {
        let Some(page) = self.page.as_ref() else { return };
        let mut ui = page.document.ui.get();
        let before = ui;
        f(&mut ui);
        if ui != before {
            page.document.ui.set(ui);
            // pointer state no selector looks at changes nothing on screen
            let only = |a: crate::dom::UiState, b: crate::dom::UiState| crate::dom::UiState { hover: None, active: None, ..a } == crate::dom::UiState { hover: None, active: None, ..b };
            let quiet = only(ui, before)
                && (ui.hover == before.hover || !page.styles_mention(":hover"))
                && (ui.active == before.active || !page.styles_mention(":active"));
            if !quiet {
                self.needs_layout = true;
            }
        }
    }

    /// Feed one input event. Returns whether the page consumed it (a listener prevented the
    /// default or the view acted on it).
    pub fn handle(&mut self, event: InputEvent) -> bool {
        let consumed = match event {
            InputEvent::MouseMove { x, y, mods } => self.mouse_move(x, y, mods),
            InputEvent::MouseDown { x, y, button, clicks, mods } => self.mouse_down(x, y, button, clicks, mods),
            InputEvent::MouseUp { x, y, button, mods } => self.mouse_up(x, y, button, mods),
            InputEvent::MouseLeave => {
                self.pointer = None;
                self.set_hover(None, (0.0, 0.0));
                false
            }
            InputEvent::Wheel { x, y, dx, dy, mods } => self.wheel(x, y, dx, dy, mods),
            InputEvent::KeyDown { key, code, mods, repeat } => self.key_down(&key, &code, mods, repeat),
            InputEvent::KeyUp { key, code, mods } => self.page.as_mut().is_some_and(|p| p.key_event("keyup", &key, &code, mods.arr(), false).unwrap_or(false)),
            InputEvent::Text(t) => self.text_input(&t),
            InputEvent::Focus(on) => {
                self.window_focused = on;
                self.needs_paint = true;
                false
            }
        };
        self.sync();
        consumed
    }

    fn set_hover(&mut self, target: Option<NodeId>, at: (f32, f32)) {
        let Some(page) = self.page.as_mut() else { return };
        let old = page.document.ui.get().hover;
        if old == target {
            return;
        }
        let chain = |page: &Page, n: Option<NodeId>| -> Vec<NodeId> {
            let mut v = Vec::new();
            let mut cur = n;
            while let Some(id) = cur {
                if page.document.nodes[id].tag().is_some() {
                    v.push(id);
                }
                cur = page.document.nodes[id].parent;
            }
            v
        };
        let old_chain = chain(page, old);
        let new_chain = chain(page, target);
        let (x, y) = at;
        let m = [false; 4];
        if let Some(o) = old {
            let _ = page.pointer_event(o, "pointerout", x, y, 0, self.buttons, 0, m);
            let _ = page.pointer_event(o, "mouseout", x, y, 0, self.buttons, 0, m);
            for &n in &old_chain {
                if !new_chain.contains(&n) {
                    let _ = page.pointer_event(n, "pointerleave", x, y, 0, self.buttons, 0, m);
                    let _ = page.pointer_event(n, "mouseleave", x, y, 0, self.buttons, 0, m);
                }
            }
        }
        if let Some(t) = target {
            let _ = page.pointer_event(t, "pointerover", x, y, 0, self.buttons, 0, m);
            let _ = page.pointer_event(t, "mouseover", x, y, 0, self.buttons, 0, m);
            for &n in new_chain.iter().rev() {
                if !old_chain.contains(&n) {
                    let _ = page.pointer_event(n, "pointerenter", x, y, 0, self.buttons, 0, m);
                    let _ = page.pointer_event(n, "mouseenter", x, y, 0, self.buttons, 0, m);
                }
            }
        }
        self.set_ui(|ui| ui.hover = target);
    }

    fn cursor_for(&self, node: Option<NodeId>, page_pt: (f32, f32)) -> Cursor {
        let Some(page) = self.page.as_ref() else { return Cursor::Default };
        let mut cur = node;
        while let Some(id) = cur {
            if let Some(c) = self.display.cursors.get(&id).and_then(|&c| Cursor::from_css(c)) {
                return c;
            }
            if page.link_of(id).is_some() {
                return Cursor::Pointer;
            }
            if is_text_control(page, id) {
                return Cursor::Text;
            }
            cur = page.document.nodes[id].parent;
        }
        if self.text_at(page_pt.0, page_pt.1, false).is_some() { Cursor::Text } else { Cursor::Default }
    }

    fn mouse_move(&mut self, x: f32, y: f32, mods: Modifiers) -> bool {
        self.pointer = Some((x, y));
        let (px, py) = self.to_page(x, y);
        let target = self.display.hit_test(px, py);
        self.set_hover(target, (x, y));
        let mut prevented = false;
        if let (Some(t), Some(page)) = (target, self.page.as_mut()) {
            prevented |= page.pointer_event(t, "pointermove", x, y, 0, self.buttons, 0, mods.arr()).unwrap_or(false);
            prevented |= page.pointer_event(t, "mousemove", x, y, 0, self.buttons, 0, mods.arr()).unwrap_or(false);
        }
        if let Some(sel) = self.selection.as_mut()
            && self.buttons & 1 != 0
        {
            sel.focus = (px, py);
            self.needs_paint = true;
        }
        let c = self.cursor_for(target, (px, py));
        if c != self.cursor {
            self.cursor = c;
            self.delegate.borrow_mut().cursor_changed(c);
        }
        prevented
    }

    fn mouse_down(&mut self, x: f32, y: f32, button: MouseButton, clicks: u32, mods: Modifiers) -> bool {
        let (px, py) = self.to_page(x, y);
        self.buttons |= button.mask();
        let Some(target) = self.display.hit_test(px, py) else {
            self.selection = None;
            return false;
        };
        let Some(page) = self.page.as_mut() else { return false };
        let mut prevented = page.pointer_event(target, "pointerdown", x, y, button.dom(), self.buttons, clicks.max(1), mods.arr()).unwrap_or(false);
        prevented |= page.pointer_event(target, "mousedown", x, y, button.dom(), self.buttons, clicks.max(1), mods.arr()).unwrap_or(false);
        self.pressed = Some((target, button, (px, py)));
        if button == MouseButton::Left {
            self.set_ui(|ui| ui.active = Some(target));
        }
        if prevented || button != MouseButton::Left {
            return prevented;
        }
        // focus the nearest focusable ancestor, or clear focus
        let page = self.page.as_mut().unwrap();
        let mut focus = None;
        let mut cur = Some(target);
        while let Some(id) = cur {
            let n = &page.document.nodes[id];
            let focusable = matches!(n.tag(), Some("input" | "textarea" | "select" | "button")) && n.attribute("disabled").is_none()
                || (n.tag() == Some("a") && n.attribute("href").is_some())
                || n.attribute("tabindex").is_some()
                || n.attribute("contenteditable").is_some_and(|v| v != "false");
            if focusable {
                focus = Some(id);
                break;
            }
            cur = n.parent;
        }
        if page.focused() != focus {
            page.focus(focus);
        }
        let text_field = focus.is_some_and(|f| is_text_control(page, f));
        self.set_ui(|ui| ui.focus_visible = text_field);
        self.caret_on = true;
        self.caret_clock = 0.0;
        // text selection starts outside form controls
        if !text_field && focus.is_none_or(|f| self.page.as_ref().is_some_and(|p| !matches!(p.document.nodes[f].tag(), Some("button" | "select" | "input")))) {
            if mods.shift
                && let Some(sel) = self.selection.as_mut()
            {
                sel.focus = (px, py);
            } else {
                self.selection = Some(Selecting { anchor: (px, py), focus: (px, py), words: clicks >= 2 });
            }
            if clicks >= 3 {
                // triple click: the whole line
                if let Some(sel) = self.selection.as_mut() {
                    sel.anchor = (0.0, py);
                    sel.focus = (f32::MAX / 4.0, py);
                }
            }
        }
        self.needs_paint = true;
        false
    }

    fn mouse_up(&mut self, x: f32, y: f32, button: MouseButton, mods: Modifiers) -> bool {
        let (px, py) = self.to_page(x, y);
        self.buttons &= !button.mask();
        let target = self.display.hit_test(px, py);
        let pressed = self.pressed.take();
        self.set_ui(|ui| ui.active = None);
        let Some(page) = self.page.as_mut() else { return false };
        let Some(t) = target else { return false };
        let mut prevented = page.pointer_event(t, "pointerup", x, y, button.dom(), self.buttons, 1, mods.arr()).unwrap_or(false);
        prevented |= page.pointer_event(t, "mouseup", x, y, button.dom(), self.buttons, 1, mods.arr()).unwrap_or(false);
        // a click goes to the nearest common ancestor of the press and release targets
        if let Some((down, b, start)) = pressed
            && b == button
        {
            let mut common = Some(t);
            while let Some(c) = common {
                if page.document.is_inclusive_ancestor(c, down) {
                    break;
                }
                common = page.document.nodes[c].parent;
            }
            // a drag that selected text is not a click on a link
            let dragged = (start.0 - px).abs() + (start.1 - py).abs() > 4.0 && self.selection.is_some_and(|s| s.anchor != s.focus);
            if let Some(c) = common
                && !dragged
            {
                let ty = match button {
                    MouseButton::Left => "click",
                    MouseButton::Middle => "auxclick",
                    MouseButton::Right => "contextmenu",
                };
                if button == MouseButton::Middle
                    && let Some(href) = page.link_of(c)
                {
                    let abs = self.fetcher.borrow().resolve(&self.url, &href).unwrap_or(href);
                    self.delegate.borrow_mut().navigation_requested(&abs, Target::NewWindow);
                } else {
                    // target=_blank links are offered to the embedder instead of replacing the page
                    let blank = button == MouseButton::Left && page.link_of(c).is_some() && {
                        let mut cur = Some(c);
                        let mut b = false;
                        while let Some(id) = cur {
                            if page.document.nodes[id].tag() == Some("a") {
                                b = page.document.nodes[id].attribute("target").is_some_and(|t| t.eq_ignore_ascii_case("_blank"));
                                break;
                            }
                            cur = page.document.nodes[id].parent;
                        }
                        b
                    };
                    prevented |= page.pointer_event(c, ty, x, y, button.dom(), self.buttons, 1, mods.arr()).unwrap_or(false);
                    if blank && let Some(next) = page.take_navigation() {
                        let abs = self.fetcher.borrow().resolve(&self.url, &next).unwrap_or(next);
                        if self.delegate.borrow_mut().navigation_requested(&abs, Target::NewWindow) {
                            self.load_url(&abs);
                        }
                    }
                }
            }
        }
        if self.selection.is_some_and(|s| s.anchor == s.focus && !s.words) {
            self.selection = None;
        }
        prevented
    }

    fn wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32, mods: Modifiers) -> bool {
        let (px, py) = self.to_page(x, y);
        if let (Some(t), Some(page)) = (self.display.hit_test(px, py), self.page.as_mut()) {
            let _ = mods;
            if page.pointer_event(t, "wheel", x, y, 0, self.buttons, 0, mods.arr()).unwrap_or(false) {
                return true;
            }
        }
        if let Some(s) = self.scroller_at(px, py, dx, dy) {
            let cur = self.page.as_ref().and_then(|p| p.document.scroll.get(&s).copied()).unwrap_or((0.0, 0.0));
            return self.set_scroll(Some(s), cur.0 + dx, cur.1 + dy);
        }
        let (sx, sy) = self.scroll();
        self.set_scroll(None, sx + dx, sy + dy)
    }

    fn key_down(&mut self, key: &str, code: &str, mods: Modifiers, repeat: bool) -> bool {
        let Some(page) = self.page.as_mut() else { return false };
        let prevented = page.key_event("keydown", key, code, mods.arr(), repeat).unwrap_or(false);
        if prevented {
            return true;
        }
        let editing = self.focused_text_control().is_some();
        // clipboard and selection shortcuts
        if mods.command() && !mods.alt {
            match key {
                "c" | "C" | "x" | "X" => {
                    let text = if editing { self.field_value() } else { self.selected_text() };
                    if !text.is_empty() {
                        self.delegate.borrow_mut().clipboard_write(&text);
                    }
                    return true;
                }
                "v" | "V" if editing => {
                    let t = self.delegate.borrow_mut().clipboard_read();
                    if let Some(t) = t {
                        self.text_input(&t);
                    }
                    return true;
                }
                "a" | "A" if !editing => {
                    self.selection = Some(Selecting { anchor: (-1.0, -1.0), focus: (f32::MAX / 4.0, f32::MAX / 4.0), words: false });
                    self.needs_paint = true;
                    return true;
                }
                _ => {}
            }
        }
        let page = self.page.as_mut().unwrap();
        match key {
            "Tab" => {
                page.key_default("Tab");
                self.set_ui(|ui| ui.focus_visible = true);
                if let Some(f) = self.page.as_ref().and_then(|p| p.focused()) {
                    self.scroll_into_view(f);
                }
            }
            "Enter" | "Backspace" | "Delete" | "Escape" => page.key_default(key),
            " " if !editing => {
                let f = page.focused();
                let activatable = f.is_some_and(|f| matches!(page.document.nodes[f].tag(), Some("button" | "input" | "summary")));
                if activatable {
                    page.key_default(" ");
                } else {
                    let d = if mods.shift { -1.0 } else { 1.0 };
                    self.scroll_by(0.0, d * (self.height * 0.875).max(40.0));
                }
            }
            "ArrowDown" | "ArrowUp" | "ArrowLeft" | "ArrowRight" | "PageDown" | "PageUp" | "Home" | "End" if !editing => {
                let (sx, sy) = self.scroll();
                match key {
                    "ArrowDown" => self.scroll_to(sx, sy + 40.0),
                    "ArrowUp" => self.scroll_to(sx, sy - 40.0),
                    "ArrowRight" => self.scroll_to(sx + 40.0, sy),
                    "ArrowLeft" => self.scroll_to(sx - 40.0, sy),
                    "PageDown" => self.scroll_to(sx, sy + (self.height * 0.875).max(40.0)),
                    "PageUp" => self.scroll_to(sx, sy - (self.height * 0.875).max(40.0)),
                    "Home" => self.scroll_to(sx, 0.0),
                    _ => self.scroll_to(sx, f32::MAX),
                }
            }
            _ => {}
        }
        self.caret_on = true;
        self.caret_clock = 0.0;
        self.needs_paint = true;
        false
    }

    fn text_input(&mut self, text: &str) -> bool {
        if self.focused_text_control().is_none() {
            return false;
        }
        let Some(page) = self.page.as_mut() else { return false };
        for ch in text.chars() {
            if ch.is_control() && ch != '\n' {
                continue;
            }
            let k = ch.to_string();
            let prevented = page.key_event("keydown", &k, "", [false; 4], false).unwrap_or(false);
            if !prevented && !page.key_event("keypress", &k, "", [false; 4], false).unwrap_or(false) {
                page.insert_text(&k);
            }
            let _ = page.key_event("keyup", &k, "", [false; 4], false);
        }
        self.caret_on = true;
        self.caret_clock = 0.0;
        self.needs_layout = true;
        true
    }

    fn field_value(&self) -> String {
        let (Some(page), Some(f)) = (self.page.as_ref(), self.focused_text_control()) else { return String::new() };
        let n = &page.document.nodes[f];
        if matches!(n.tag(), Some("input" | "textarea")) { page.document.control_value(f) } else { page.document.text_content(f).unwrap_or_default() }
    }

    // ------------------------------------------------------------------ text selection

    fn text_cmd(&self, i: usize) -> Option<(&str, f32, f32, Font, f32)> {
        match self.display.commands.get(i)? {
            Command::Text { text, x, y, size, weight, italic, family, family_names, features, stretch, letter_spacing, blur, .. } if *blur <= 0.0 => {
                Some((text.as_str(), *x, *y, Font { size: *size, weight: *weight, italic: *italic, family: *family, names: family_names.clone(), features: features.clone(), stretch: *stretch }, *letter_spacing))
            }
            _ => None,
        }
    }

    fn prefix_width(&self, text: &str, font: &Font, ls: f32, chars: usize) -> f32 {
        let s: String = text.chars().take(chars).collect();
        self.fonts.text_width_font(&s, font) + ls * chars as f32
    }

    /// The text position under a page point; `nearest` picks the closest text on the line
    /// (for selection extents) instead of requiring a direct hit.
    fn text_at(&self, px: f32, py: f32, nearest: bool) -> Option<TextPos> {
        let mut best: Option<(f32, TextPos)> = None;
        for i in 0..self.display.commands.len() {
            let Some((text, x, y, font, ls)) = self.text_cmd(i) else { continue };
            // cheap rejection before measuring anything
            if let Command::Text { width, size, .. } = &self.display.commands[i] {
                let far_y = py < y - 1.0 || py >= y + size * 2.5;
                if !nearest && (far_y || px < x - 1.0 || px > x + width.max(*size * text.chars().count() as f32) + 1.0) {
                    continue;
                }
                if nearest && far_y && best.is_some_and(|(d, _)| d < 1e6 + (py - y).abs()) {
                    continue;
                }
            }
            let lh = self.fonts.line_height_font(&font);
            let n = text.chars().count();
            let w = self.prefix_width(text, &font, ls, n);
            let on_line = py >= y && py < y + lh;
            let inside = on_line && px >= x && px <= x + w;
            if !nearest && !inside {
                continue;
            }
            let dist = if inside { 0.0 } else if on_line { if px < x { x - px } else { px - x - w } } else { 1e6 + (py - y).abs() };
            if best.is_some_and(|(d, _)| d <= dist) {
                continue;
            }
            // character boundary nearest to px
            let mut off = 0;
            let mut prev = 0.0;
            for k in 1..=n {
                let cw = self.prefix_width(text, &font, ls, k);
                if px < x + (prev + cw) / 2.0 {
                    break;
                }
                off = k;
                prev = cw;
            }
            best = Some((dist, TextPos { command: i, offset: off }));
        }
        best.map(|(_, p)| p)
    }

    /// Selected range in the display list (ordered start, end).
    pub fn selection_range(&self) -> Option<(TextPos, TextPos)> {
        let s = self.selection?;
        let first = (0..self.display.commands.len()).find(|&i| self.text_cmd(i).is_some())?;
        let last = (0..self.display.commands.len()).rev().find(|&i| self.text_cmd(i).is_some())?;
        let resolve = |p: (f32, f32)| -> Option<TextPos> {
            if p.0 < 0.0 && p.1 < 0.0 {
                return Some(TextPos { command: first, offset: 0 });
            }
            if p.1 >= f32::MAX / 8.0 {
                return Some(TextPos { command: last, offset: self.text_cmd(last)?.0.chars().count() });
            }
            self.text_at(p.0, p.1, true)
        };
        let (a, b) = (resolve(s.anchor)?, resolve(s.focus)?);
        let (mut a, mut b) = if a <= b { (a, b) } else { (b, a) };
        if s.words {
            let word = |c: char| c.is_alphanumeric() || c == '_';
            if let Some((t, ..)) = self.text_cmd(a.command) {
                let cs: Vec<char> = t.chars().collect();
                while a.offset > 0 && cs.get(a.offset - 1).is_some_and(|&c| word(c)) {
                    a.offset -= 1;
                }
            }
            if let Some((t, ..)) = self.text_cmd(b.command) {
                let cs: Vec<char> = t.chars().collect();
                while b.offset < cs.len() && word(cs[b.offset]) {
                    b.offset += 1;
                }
            }
        }
        if a == b { None } else { Some((a, b)) }
    }

    /// The selected page text (lines joined with `\n`).
    pub fn selected_text(&self) -> String {
        let Some((a, b)) = self.selection_range() else { return String::new() };
        let mut out = String::new();
        let mut last: Option<(f32, f32, f32)> = None; // (y, right edge, size)
        for i in a.command..=b.command {
            let Some((text, x, y, font, ls)) = self.text_cmd(i) else { continue };
            let n = text.chars().count();
            let s = if i == a.command { a.offset } else { 0 };
            let e = if i == b.command { b.offset } else { n };
            if s >= e {
                continue;
            }
            if let Some((ly, right, size)) = last {
                if (y - ly).abs() > size * 0.5 {
                    out.push('\n');
                } else if x - right > size * 0.15 && !out.ends_with(' ') {
                    out.push(' ');
                }
            }
            out.extend(text.chars().skip(s).take(e - s));
            last = Some((y, x + self.prefix_width(text, &font, ls, n), font.size));
        }
        out
    }

    pub fn select_all(&mut self) {
        self.selection = Some(Selecting { anchor: (-1.0, -1.0), focus: (f32::MAX / 4.0, f32::MAX / 4.0), words: false });
        self.needs_paint = true;
    }

    pub fn clear_selection(&mut self) {
        self.selection = None;
        self.needs_paint = true;
    }

    // ------------------------------------------------------------------ overlay

    /// Caret, selection highlight and scrollbars, in view coordinates.
    fn overlay(&self) -> Vec<Command> {
        let mut out = Vec::new();
        let (sx, sy) = self.scroll();
        if let Some((a, b)) = self.selection_range() {
            for i in a.command..=b.command {
                let Some((text, x, y, font, ls)) = self.text_cmd(i) else { continue };
                let n = text.chars().count();
                let s = if i == a.command { a.offset } else { 0 };
                let e = if i == b.command { b.offset } else { n };
                if s >= e {
                    continue;
                }
                let x0 = x + self.prefix_width(text, &font, ls, s);
                let x1 = x + self.prefix_width(text, &font, ls, e);
                let lh = self.fonts.line_height_font(&font);
                // Chromium's default inactive-free highlight is a translucent blue
                out.push(Command::FillRect { rect: Rect { x: x0 - sx, y: y - sy, width: x1 - x0, height: lh }, color: 0x663390ff, radius: 0.0 });
            }
        }
        if let Some(f) = self.focused_text_control()
            && self.caret_on
            && self.window_focused
            && let Some(r) = self.box_of(f)
        {
            // caret after the last text drawn inside the field
            let mut caret = None;
            for i in 0..self.display.commands.len() {
                if let Some((text, x, y, font, ls)) = self.text_cmd(i)
                    && r.contains(x + 0.5, y + 0.5)
                {
                    let color = match &self.display.commands[i] {
                        Command::Text { color, .. } => *color,
                        _ => 0xff000000,
                    };
                    // placeholder text is not content: the caret stays at the start
                    let value_empty = self.field_value().is_empty();
                    let w = if value_empty { 0.0 } else { self.prefix_width(text, &font, ls, text.chars().count()) };
                    caret = Some((x + w, y, self.fonts.line_height_font(&font), if value_empty { 0xff000000 } else { color | 0xff000000 }));
                }
            }
            let (cx, cy, ch, color) = caret.unwrap_or((r.x + 3.0, r.y + (r.height - 18.0).max(0.0) / 2.0, 18.0f32.min(r.height), 0xff000000));
            out.push(Command::FillRect { rect: Rect { x: cx - sx, y: cy - sy, width: 1.0, height: ch }, color, radius: 0.0 });
        }
        // overlay scrollbar for the viewport while the page is taller than the view
        let ph = self.display.height;
        if ph > self.height + 0.5 {
            let track = self.height - 4.0;
            let thumb = (track * self.height / ph).max(24.0);
            let pos = 2.0 + (track - thumb) * (sy / (ph - self.height)).clamp(0.0, 1.0);
            out.push(Command::FillRect { rect: Rect { x: self.width - 8.0, y: pos, width: 6.0, height: thumb }, color: 0x80606060, radius: 3.0 });
        }
        for s in &self.display.scrollers {
            let (mx, my) = s.max_scroll();
            if !s.user_y || my <= 0.5 {
                continue;
            }
            let cur = self.page.as_ref().and_then(|p| p.document.scroll.get(&s.node).copied()).unwrap_or((0.0, 0.0));
            let track = s.port.height - 4.0;
            let thumb = (track * s.port.height / s.content_height.max(1.0)).max(16.0).min(track);
            let pos = s.port.y + 2.0 + (track - thumb) * (cur.1 / my).clamp(0.0, 1.0);
            let _ = mx;
            out.push(Command::FillRect { rect: Rect { x: s.port.x + s.port.width - 8.0 - sx, y: pos - sy, width: 6.0, height: thumb }, color: 0x80606060, radius: 3.0 });
        }
        out
    }

    /// Run script in the page.
    pub fn evaluate(&mut self, source: &str) -> Result<String, String> {
        let r = self.page.as_mut().map(|p| p.evaluate(source)).unwrap_or_else(|| Err(String::from("no page")));
        self.sync();
        r
    }
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::Response;
    use crate::raster::{Glyph, path::Path};

    struct Pages(BTreeMap<String, String>, Rc<RefCell<Vec<String>>>);
    impl Fetcher for Pages {
        fn get(&mut self, url: &str, _max: usize) -> Result<Response, String> {
            self.1.borrow_mut().push(url.to_string());
            let key = url.split('#').next().unwrap();
            let base = key.split('?').next().unwrap();
            let body = self.0.get(key).or_else(|| self.0.get(base)).ok_or_else(|| String::from("404"))?;
            Ok(Response { final_url: url.to_string(), body: body.as_bytes().to_vec(), content_type: Some("text/html".into()), status: 200, headers: Vec::new() })
        }
        fn resolve(&self, base: &str, reference: &str) -> Result<String, String> {
            if reference.starts_with("http") {
                return Ok(reference.to_string());
            }
            if let Some(q) = reference.strip_prefix('?') {
                return Ok(alloc::format!("{}?{q}", base.split(['?', '#']).next().unwrap()));
            }
            if let Some(f) = reference.strip_prefix('#') {
                return Ok(alloc::format!("{}#{f}", base.split('#').next().unwrap()));
            }
            let dir = &base[..base.rfind('/').unwrap() + 1];
            Ok(alloc::format!("{dir}{}", reference.trim_start_matches('/')))
        }
    }

    /// Monospace metrics (8px per char at 16px) with no glyph outlines.
    struct Fonts;
    impl FontMetrics for Fonts {
        fn text_width(&self, text: &str, size: f32) -> f32 {
            text.chars().count() as f32 * size * 0.5
        }
        fn line_height(&self, size: f32) -> f32 {
            size * 1.25
        }
        fn text_width_font(&self, text: &str, font: &Font) -> f32 {
            self.text_width(text, font.size)
        }
    }
    impl GlyphSource for Fonts {
        fn shape(&self, _t: &str, _f: &Font, _l: f32) -> Vec<Glyph> {
            Vec::new()
        }
        fn outline(&self, _f: u32, _g: u16, _s: f32, _p: &mut Path) -> bool {
            false
        }
    }

    #[derive(Default)]
    struct Log {
        navs: Vec<String>,
        cursors: Vec<Cursor>,
        clipboard: String,
        titles: Vec<String>,
    }
    struct D(Rc<RefCell<Log>>);
    impl Delegate for D {
        fn navigation_requested(&mut self, url: &str, _t: Target) -> bool {
            self.0.borrow_mut().navs.push(url.to_string());
            true
        }
        fn cursor_changed(&mut self, c: Cursor) {
            self.0.borrow_mut().cursors.push(c);
        }
        fn clipboard_write(&mut self, t: &str) {
            self.0.borrow_mut().clipboard = t.to_string();
        }
        fn title_changed(&mut self, t: &str) {
            self.0.borrow_mut().titles.push(t.to_string());
        }
    }

    fn view(pages: &[(&str, &str)]) -> (View<Pages, Fonts>, Rc<RefCell<Log>>, Rc<RefCell<Vec<String>>>) {
        let map = pages.iter().map(|(u, h)| (u.to_string(), h.to_string())).collect();
        let log = Rc::new(RefCell::new(Log::default()));
        let req = Rc::new(RefCell::new(Vec::new()));
        let mut v = View::new(Pages(map, req.clone()), Fonts, Box::new(D(log.clone())), 400.0, 300.0);
        v.load_url(pages[0].0);
        (v, log, req)
    }

    fn color_at(v: &mut View<Pages, Fonts>, x: usize, y: usize) -> u32 {
        let mut s = Offscreen(Pixmap::new(1, 1));
        v.paint(&mut s);
        s.0.pixels[y * s.0.width + x]
    }

    const M: Modifiers = Modifiers { shift: false, ctrl: false, alt: false, meta: false };

    fn click(v: &mut View<Pages, Fonts>, x: f32, y: f32) {
        v.handle(InputEvent::MouseMove { x, y, mods: M });
        v.handle(InputEvent::MouseDown { x, y, button: MouseButton::Left, clicks: 1, mods: M });
        v.handle(InputEvent::MouseUp { x, y, button: MouseButton::Left, mods: M });
    }

    #[test]
    fn hover_restyles_and_sets_cursor() {
        let (mut v, log, _) = view(&[("http://t/a.html", "<style>body{margin:0}#b{width:100px;height:50px;background:#ff0000}#b:hover{background:#00ff00}a{display:block;height:20px}</style><div id=b></div><a href=b.html>link</a>")]);
        assert_eq!(color_at(&mut v, 10, 10), 0xffff0000);
        v.handle(InputEvent::MouseMove { x: 10.0, y: 10.0, mods: M });
        assert_eq!(color_at(&mut v, 10, 10), 0xff00ff00);
        v.handle(InputEvent::MouseMove { x: 10.0, y: 60.0, mods: M });
        assert_eq!(color_at(&mut v, 10, 10), 0xffff0000);
        assert_eq!(v.cursor(), Cursor::Pointer);
        assert_eq!(log.borrow().cursors.last(), Some(&Cursor::Pointer));
    }

    #[test]
    fn event_order_and_link_navigation() {
        let (mut v, log, _) = view(&[
            ("http://t/a.html", "<title>A</title><style>body{margin:0}a{display:block;height:30px}</style><a id=l href=b.html>go</a><script>var log=[];['pointerdown','mousedown','pointerup','mouseup','click','mouseover','mouseenter'].forEach(t=>document.getElementById('l').addEventListener(t,()=>log.push(t)))</script>"),
            ("http://t/b.html", "<title>B</title><p>second"),
        ]);
        v.handle(InputEvent::MouseMove { x: 5.0, y: 5.0, mods: M });
        v.handle(InputEvent::MouseDown { x: 5.0, y: 5.0, button: MouseButton::Left, clicks: 1, mods: M });
        assert_eq!(v.evaluate("log.join()").unwrap(), "mouseover,mouseenter,pointerdown,mousedown");
        v.handle(InputEvent::MouseUp { x: 5.0, y: 5.0, button: MouseButton::Left, mods: M });
        assert_eq!(v.url(), "http://t/b.html");
        assert_eq!(v.title(), "B");
        assert_eq!(log.borrow().navs, alloc::vec![String::from("http://t/b.html")]);
        assert!(v.can_go_back());
        v.go_back();
        assert_eq!(v.title(), "A");
    }

    #[test]
    fn prevent_default_stops_navigation() {
        let (mut v, _, _) = view(&[("http://t/a.html", "<style>body{margin:0}a{display:block;height:30px}</style><a id=l href=b.html>go</a><script>l.onclick=e=>e.preventDefault()</script>"), ("http://t/b.html", "x")]);
        click(&mut v, 5.0, 5.0);
        assert_eq!(v.url(), "http://t/a.html");
    }

    #[test]
    fn typing_and_form_submission() {
        let (mut v, _, req) = view(&[
            ("http://t/f.html", "<style>body{margin:0}input{display:block;width:200px;height:20px}</style><form action=r.html><input name=q><input type=checkbox name=c value=on></form>"),
            ("http://t/r.html", "<title>R</title>results"),
        ]);
        click(&mut v, 10.0, 10.0);
        v.handle(InputEvent::Text("hi you".into()));
        v.handle(InputEvent::KeyDown { key: "Backspace".into(), code: "Backspace".into(), mods: M, repeat: false });
        assert_eq!(v.evaluate("document.querySelector('input').value").unwrap(), "hi yo");
        // the checkbox below the text field
        let cb = v.evaluate("var r=document.querySelectorAll('input')[1].getBoundingClientRect(); r.left+','+r.top").unwrap();
        let (cx, cy) = cb.split_once(',').unwrap();
        click(&mut v, cx.parse::<f32>().unwrap() + 3.0, cy.parse::<f32>().unwrap() + 3.0);
        assert_eq!(v.evaluate("document.querySelectorAll('input')[1].checked").unwrap(), "true");
        click(&mut v, 10.0, 10.0);
        v.handle(InputEvent::KeyDown { key: "Enter".into(), code: "Enter".into(), mods: M, repeat: false });
        assert_eq!(v.title(), "R");
        assert!(req.borrow().iter().any(|u| u == "http://t/r.html?q=hi+yo&c=on"), "{:?}", req.borrow());
    }

    #[test]
    fn wheel_scrolls_viewport_and_containers() {
        let html = "<style>body{margin:0}#box{overflow:auto;width:100px;height:100px}#in{height:200px;background:#ff0000}#in2{height:200px;background:#0000ff}#fix{position:fixed;top:0;right:0;width:20px;height:20px;background:#00ff00}.tall{height:2000px}</style><div id=box><div id=in></div><div id=in2></div></div><div id=fix></div><div class=tall></div><script>var n=0;document.addEventListener('scroll',()=>n++)</script>";
        let (mut v, _, _) = view(&[("http://t/s.html", html)]);
        assert_eq!(color_at(&mut v, 10, 10), 0xffff0000);
        // wheel over the box scrolls the box first
        v.handle(InputEvent::Wheel { x: 10.0, y: 10.0, dx: 0.0, dy: 250.0, mods: M });
        assert_eq!(v.evaluate("box.scrollTop").unwrap(), "250");
        assert_eq!(color_at(&mut v, 10, 10), 0xff0000ff);
        assert_eq!(v.scroll(), (0.0, 0.0));
        // outside the box the viewport scrolls; fixed content stays put
        v.handle(InputEvent::Wheel { x: 200.0, y: 200.0, dx: 0.0, dy: 120.0, mods: M });
        assert_eq!(v.scroll(), (0.0, 120.0));
        assert_eq!(v.evaluate("scrollY").unwrap(), "120");
        assert_eq!(color_at(&mut v, 390, 5), 0xff00ff00);
        assert_eq!(v.evaluate("n").unwrap(), "1");
        // scripts scroll too, clamped to the page
        v.evaluate("scrollTo(0, 99999)").unwrap();
        assert_eq!(v.scroll().1, v.display_list().height - 300.0);
        v.handle(InputEvent::KeyDown { key: "Home".into(), code: "Home".into(), mods: M, repeat: false });
        assert_eq!(v.scroll(), (0.0, 0.0));
    }

    #[test]
    fn select_text_by_drag_and_copy() {
        let (mut v, log, _) = view(&[("http://t/t.html", "<style>body{margin:0;font:16px monospace}</style><p style=margin:0>hello world</p><p style=margin:0>second line</p>")]);
        // 8px per character: drag from 'w' (x=48) to after 'sec' on the next line
        v.handle(InputEvent::MouseMove { x: 49.0, y: 5.0, mods: M });
        v.handle(InputEvent::MouseDown { x: 49.0, y: 5.0, button: MouseButton::Left, clicks: 1, mods: M });
        v.handle(InputEvent::MouseMove { x: 25.0, y: 25.0, mods: M });
        v.handle(InputEvent::MouseUp { x: 25.0, y: 25.0, button: MouseButton::Left, mods: M });
        assert_eq!(v.selected_text(), "world\nsec");
        v.handle(InputEvent::KeyDown { key: "c".into(), code: "KeyC".into(), mods: Modifiers { ctrl: true, ..M }, repeat: false });
        assert_eq!(log.borrow().clipboard, "world\nsec");
        // double click selects a word
        v.handle(InputEvent::MouseDown { x: 10.0, y: 25.0, button: MouseButton::Left, clicks: 2, mods: M });
        v.handle(InputEvent::MouseUp { x: 10.0, y: 25.0, button: MouseButton::Left, mods: M });
        assert_eq!(v.selected_text(), "second");
        v.select_all();
        assert_eq!(v.selected_text(), "hello world\nsecond line");
    }

    #[test]
    fn tab_focus_and_focus_visible() {
        let (mut v, _, _) = view(&[("http://t/k.html", "<style>body{margin:0}button{display:block;width:50px;height:20px;border:0;background:#ff0000}button:focus-visible{background:#0000ff}</style><button id=a>a</button><button id=b>b</button>")]);
        v.handle(InputEvent::KeyDown { key: "Tab".into(), code: "Tab".into(), mods: M, repeat: false });
        assert_eq!(v.evaluate("document.activeElement.id").unwrap(), "a");
        assert_eq!(color_at(&mut v, 5, 5), 0xff0000ff);
        v.handle(InputEvent::KeyDown { key: "Tab".into(), code: "Tab".into(), mods: M, repeat: false });
        assert_eq!(v.evaluate("document.activeElement.id").unwrap(), "b");
        assert_eq!(color_at(&mut v, 5, 5), 0xffff0000);
        // mouse focus does not show the ring on buttons
        click(&mut v, 5.0, 5.0);
        assert_eq!(v.page().unwrap().document.ui.get().focus_visible, false);
        assert_eq!(v.evaluate("document.activeElement.id").unwrap(), "a");
        assert_eq!(color_at(&mut v, 5, 5), 0xffff0000);
    }

    #[test]
    fn relative_paints_over_later_siblings() {
        let (mut v, _, _) = view(&[("http://t/r.html", "<style>body{margin:0}#h{position:relative;top:100px;height:30px;background:#ff0000}.c{height:2000px;background:#0000ff}</style><div id=h></div><div class=c></div>")]);
        assert_eq!(color_at(&mut v, 10, 110), 0xffff0000);
    }

    #[test]
    fn sticky_header_stays_in_view() {
        let (mut v, _, _) = view(&[("http://t/st.html", "<style>body{margin:0}#h{position:sticky;top:0;height:30px;background:#ff0000}.c{height:2000px;background:#0000ff}</style><div style='height:50px'></div><div id=h></div><div class=c></div>")]);
        assert_eq!(color_at(&mut v, 10, 60), 0xffff0000);
        v.scroll_to(0.0, 500.0);
        assert_eq!(color_at(&mut v, 10, 5), 0xffff0000, "stuck at the top");
        assert_eq!(color_at(&mut v, 10, 40), 0xff0000ff);
    }

    #[test]
    fn fragment_links_scroll_without_reload() {
        let (mut v, _, req) = view(&[("http://t/p.html", "<style>body{margin:0}a{display:block;height:20px}div{height:1000px}</style><a href=#end>jump</a><div></div><p id=end>end</p><div></div>")]);
        let before = req.borrow().len();
        click(&mut v, 5.0, 5.0);
        assert_eq!(req.borrow().len(), before);
        assert_eq!(v.url(), "http://t/p.html#end");
        assert!(v.scroll().1 > 900.0, "{:?}", v.scroll());
    }
}
