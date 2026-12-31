//! A minimal desktop browser on the embedding API: one `View` for the toolbar (itself an HTML
//! page, like Firefox's chrome) and one for the content, painted by the engine's own rasterizer.
//!
//! usage: browser [URL]        (file paths and http(s) URLs)
//!
//! Linux: X11 through Xlib (link libX11). Windows: Win32 + GDI. No toolkit, no GPU.
//! Keys: Alt+Left/Right history, F5 reload, Ctrl+L address bar, Ctrl+C copy, Ctrl+A select all.
//! `CASTILIA_SHOT=file.png` writes the first painted frame and keeps running (for tests).
use castilia::embed::{Cursor, Delegate, InputEvent, LoadEvent, Modifiers, MouseButton, Offscreen, Target, View};
use castilia::network::{Fetcher, Response};
use castilia::raster::Pixmap;
use std::{cell::RefCell, rc::Rc};

#[path = "common/font.rs"]
mod font;
#[path = "common/net.rs"]
mod net;

const BAR: f32 = 40.0;

/// HTTP(S) through ureq plus local files.
struct AnyFetcher(net::HostFetcher);

impl Fetcher for AnyFetcher {
    fn get(&mut self, url: &str, max: usize) -> Result<Response, String> {
        if let Some(path) = url.strip_prefix("file://") {
            let path = path.split(['?', '#']).next().unwrap_or("");
            let path = percent_decode(path);
            let mut body = std::fs::read(&path).map_err(|e| format!("{path}: {e}"))?;
            body.truncate(max);
            let ct = if path.ends_with(".xht") || path.ends_with(".xhtml") { Some("application/xhtml+xml".into()) } else if path.ends_with(".html") || path.ends_with(".htm") { Some("text/html".into()) } else { None };
            return Ok(Response { final_url: url.to_string(), body, content_type: ct, status: 200, headers: vec![] });
        }
        self.0.get(url, max)
    }
    fn request(&mut self, method: &str, url: &str, headers: &[(String, String)], body: Option<&str>, max: usize) -> Result<Response, String> {
        if url.starts_with("file://") {
            return self.get(url, max);
        }
        self.0.request(method, url, headers, body, max)
    }
    fn resolve(&self, base: &str, reference: &str) -> Result<String, String> {
        url::Url::parse(base).and_then(|b| b.join(reference)).map(|u| u.to_string()).map_err(|e| e.to_string())
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() + 1 && i + 3 <= b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Turn what the user typed into a URL.
fn to_url(input: &str) -> String {
    let t = input.trim();
    if t.contains("://") {
        return t.to_string();
    }
    let p = std::path::Path::new(t);
    if p.exists() {
        let abs = std::fs::canonicalize(p).unwrap_or(p.to_path_buf());
        return url::Url::from_file_path(abs).map(|u| u.to_string()).unwrap_or_else(|_| t.to_string());
    }
    format!("https://{t}")
}

/// Events from both views, applied by the window loop.
#[derive(Default)]
struct Shared {
    title: String,
    url: String,
    cursor: Option<Cursor>,
    navigate_to: Option<String>,
    clipboard: String,
    status: String,
}

struct ContentDelegate(Rc<RefCell<Shared>>);
impl Delegate for ContentDelegate {
    fn title_changed(&mut self, t: &str) {
        self.0.borrow_mut().title = t.to_string();
    }
    fn url_changed(&mut self, u: &str) {
        self.0.borrow_mut().url = u.to_string();
    }
    fn cursor_changed(&mut self, c: Cursor) {
        self.0.borrow_mut().cursor = Some(c);
    }
    fn load(&mut self, e: LoadEvent) {
        self.0.borrow_mut().status = match e {
            LoadEvent::Started(u) => format!("Loading {u}"),
            LoadEvent::Finished(_) => String::new(),
            LoadEvent::Failed(u, err) => format!("{u}: {err}"),
        };
    }
    fn navigation_requested(&mut self, url: &str, target: Target) -> bool {
        if target == Target::NewWindow {
            // one window: open new-window links in place
            self.0.borrow_mut().navigate_to = Some(url.to_string());
            return false;
        }
        true
    }
    fn clipboard_write(&mut self, t: &str) {
        self.0.borrow_mut().clipboard = t.to_string();
    }
    fn clipboard_read(&mut self) -> Option<String> {
        Some(self.0.borrow().clipboard.clone())
    }
    fn alert(&mut self, m: &str) {
        eprintln!("alert: {m}");
    }
    fn console(&mut self, l: &str) {
        eprintln!("console: {l}");
    }
}

/// The toolbar page reports its actions as navigations to `castilia:...`.
struct ChromeDelegate(Rc<RefCell<Shared>>);
impl Delegate for ChromeDelegate {
    fn navigation_requested(&mut self, url: &str, _t: Target) -> bool {
        self.0.borrow_mut().navigate_to = Some(url.to_string());
        false
    }
    fn cursor_changed(&mut self, c: Cursor) {
        self.0.borrow_mut().cursor = Some(c);
    }
    fn clipboard_write(&mut self, t: &str) {
        self.0.borrow_mut().clipboard = t.to_string();
    }
    fn clipboard_read(&mut self) -> Option<String> {
        Some(self.0.borrow().clipboard.clone())
    }
}

const CHROME_HTML: &str = r#"<!doctype html><html><head><style>
html,body{margin:0;height:40px;overflow:hidden;background:#f1f3f4;font:14px sans-serif}
form{display:flex;align-items:center;gap:6px;height:40px;padding:0 8px;box-sizing:border-box;border-bottom:1px solid #dadce0}
button{width:28px;height:28px;border:0;border-radius:14px;background:transparent;color:#3c4043;font:16px sans-serif;cursor:pointer}
button:hover{background:#dfe1e5}
input{flex:1;height:28px;border:1px solid #dadce0;border-radius:14px;padding:0 12px;background:#fff;font:14px sans-serif;color:#202124}
input:focus{border-color:#1a73e8;outline:none}
</style></head><body><form action="castilia:go" onsubmit="location.href='castilia:go?'+encodeURIComponent(u.value);return false">
<button type=button onclick="location.href='castilia:back'">&#8592;</button><button type=button onclick="location.href='castilia:forward'">&#8594;</button><button type=button style="font-family:DejaVu Sans,sans-serif" onclick="location.href='castilia:reload'">&#8635;</button>
<input id=u name=u autocomplete=off></form></body></html>"#;

struct App {
    chrome: View<AnyFetcher, font::SystemFont>,
    content: View<AnyFetcher, font::SystemFont>,
    shared: Rc<RefCell<Shared>>,
    width: f32,
    height: f32,
    frame: Pixmap,
    /// Last painted toolbar and content: a view repaints only when it changed.
    top: Offscreen,
    body: Offscreen,
    /// Which view gets keys: true = the toolbar.
    chrome_focused: bool,
    drag_in_chrome: bool,
    shown_url: String,
}

impl App {
    fn new(width: f32, height: f32, start: &str) -> App {
        let shared = Rc::new(RefCell::new(Shared::default()));
        let mk = || AnyFetcher(net::HostFetcher::new());
        let mut chrome = View::new(mk(), font::SystemFont::new().expect("fonts"), Box::new(ChromeDelegate(shared.clone())), width, BAR);
        chrome.load_html(CHROME_HTML, "castilia:chrome");
        let mut content = View::new(mk(), font::SystemFont::new().expect("fonts"), Box::new(ContentDelegate(shared.clone())), width, (height - BAR).max(1.0));
        content.load_url(&to_url(start));
        let mut app = App { chrome, content, shared, width, height, frame: Pixmap::new(width as usize, height as usize), top: Offscreen(Pixmap::new(1, 1)), body: Offscreen(Pixmap::new(1, 1)), chrome_focused: false, drag_in_chrome: false, shown_url: String::new() };
        app.sync_address();
        app
    }

    fn sync_address(&mut self) {
        let u = self.content.url().to_string();
        if u != self.shown_url && !self.chrome_focused {
            self.shown_url = u.clone();
            let js = format!("u.value={}", serde_like_quote(&u));
            let _ = self.chrome.evaluate(&js);
        }
    }

    fn resize(&mut self, w: f32, h: f32) {
        self.width = w;
        self.height = h;
        self.chrome.resize(w, BAR);
        self.content.resize(w, (h - BAR).max(1.0));
    }

    /// Route an input event to the view under the pointer (or with keyboard focus).
    fn input(&mut self, ev: InputEvent) {
        let pointer_y = match &ev {
            InputEvent::MouseMove { y, .. } | InputEvent::MouseDown { y, .. } | InputEvent::MouseUp { y, .. } | InputEvent::Wheel { y, .. } => Some(*y),
            _ => None,
        };
        // Ctrl+L focuses the address bar; Alt+arrows and F5 are browser keys
        if let InputEvent::KeyDown { key, mods, .. } = &ev {
            match (key.as_str(), mods.ctrl, mods.alt) {
                ("l" | "L", true, false) => {
                    self.chrome_focused = true;
                    let _ = self.chrome.evaluate("u.focus();u.select&&u.select()");
                    return;
                }
                ("ArrowLeft", false, true) => return self.content.go_back(),
                ("ArrowRight", false, true) => return self.content.go_forward(),
                ("F5", _, _) => return self.content.reload(),
                _ => {}
            }
        }
        match pointer_y {
            Some(y) => {
                let in_chrome = if matches!(ev, InputEvent::MouseMove { .. } | InputEvent::MouseUp { .. }) && self.drag_in_chrome { true } else { y < BAR };
                if let InputEvent::MouseDown { .. } = ev {
                    self.chrome_focused = in_chrome;
                    self.drag_in_chrome = in_chrome;
                }
                if in_chrome {
                    self.chrome.handle(ev);
                    self.content.handle(InputEvent::MouseLeave);
                } else {
                    let ev = shift_y(ev, -BAR);
                    self.content.handle(ev);
                    self.chrome.handle(InputEvent::MouseLeave);
                }
            }
            None => {
                if self.chrome_focused {
                    self.chrome.handle(ev);
                } else {
                    self.content.handle(ev);
                }
            }
        }
        self.after_input();
    }

    fn after_input(&mut self) {
        let nav = self.shared.borrow_mut().navigate_to.take();
        if let Some(n) = nav {
            if let Some(q) = n.strip_prefix("castilia:go?") {
                let typed = percent_decode(&q.replace('+', " "));
                self.chrome_focused = false;
                let _ = self.chrome.evaluate("u.blur()");
                self.content.load_url(&to_url(&typed));
            } else if n == "castilia:back" {
                self.content.go_back();
            } else if n == "castilia:forward" {
                self.content.go_forward();
            } else if n == "castilia:reload" {
                self.content.reload();
            } else if !n.starts_with("castilia:") {
                self.content.load_url(&n);
            }
        }
        self.sync_address();
    }

    fn tick(&mut self, ms: f64) -> bool {
        let a = self.chrome.tick(ms);
        let b = self.content.tick(ms);
        self.after_input();
        a || b
    }

    /// Paint both views into the window frame.
    /// Either view has a new frame to show.
    fn needs_paint(&self) -> bool {
        self.chrome.needs_paint() || self.content.needs_paint()
    }

    fn paint(&mut self) -> &Pixmap {
        let (w, h) = (self.width as usize, self.height as usize);
        let bh = h.saturating_sub(BAR as usize).max(1);
        let resized = self.frame.width != w || self.frame.height != h;
        if resized {
            self.frame = Pixmap::new(w, h);
            self.top = Offscreen(Pixmap::new(w, BAR as usize));
            self.body = Offscreen(Pixmap::new(w, bh));
        }
        if resized || self.chrome.needs_paint() {
            self.chrome.paint(&mut self.top);
        }
        if resized || self.content.needs_paint() {
            self.content.paint(&mut self.body);
        }
        let top = &self.top.0.pixels;
        let n = top.len().min(w * h);
        self.frame.pixels[..n].copy_from_slice(&top[..n]);
        let off = w * BAR as usize;
        let body = &self.body.0.pixels;
        let n = body.len().min(self.frame.pixels.len().saturating_sub(off));
        self.frame.pixels[off..off + n].copy_from_slice(&body[..n]);
        &self.frame
    }

    fn title(&self) -> String {
        let s = self.shared.borrow();
        if s.title.is_empty() { format!("{} - Castilia", self.content.url()) } else { format!("{} - Castilia", s.title) }
    }
}

fn serde_like_quote(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn shift_y(ev: InputEvent, dy: f32) -> InputEvent {
    match ev {
        InputEvent::MouseMove { x, y, mods } => InputEvent::MouseMove { x, y: y + dy, mods },
        InputEvent::MouseDown { x, y, button, clicks, mods } => InputEvent::MouseDown { x, y: y + dy, button, clicks, mods },
        InputEvent::MouseUp { x, y, button, mods } => InputEvent::MouseUp { x, y: y + dy, button, mods },
        InputEvent::Wheel { x, y, dx, dy: wy, mods } => InputEvent::Wheel { x, y: y + dy, dx, dy: wy, mods },
        e => e,
    }
}

/// `browser --shot URL OUT.png [W H]`: load headlessly and write the viewport with the engine's
/// own rasterizer (no window system needed).
fn shot(args: &[String]) {
    let url = to_url(&args[2]);
    let w: f32 = args.get(4).and_then(|v| v.parse().ok()).unwrap_or(1280.0);
    let h: f32 = args.get(5).and_then(|v| v.parse().ok()).unwrap_or(800.0);
    let mut view = View::new(AnyFetcher(net::HostFetcher::new()), font::SystemFont::new().expect("fonts"), Box::new(castilia::embed::DefaultDelegate), w, h);
    let t = std::time::Instant::now();
    view.load_url(&url);
    // let timers and animation frames run like a second of real time
    for _ in 0..60 {
        view.tick(16.0);
    }
    let mut out = Offscreen(Pixmap::new(w as usize, h as usize));
    view.paint(&mut out);
    std::fs::write(&args[3], castilia::raster::encode::png(&out.0)).expect("write");
    eprintln!("{} in {:?}, page height {}", view.url(), t.elapsed(), view.display_list().height);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--shot") && args.len() >= 4 {
        let h = std::thread::Builder::new().stack_size(256 << 20).spawn(move || shot(&args)).unwrap();
        h.join().unwrap();
        return;
    }
    let start = std::env::args().nth(1).unwrap_or_else(|| String::from("https://example.com/"));
    // deep layouts and scripts want a big stack
    let h = std::thread::Builder::new().stack_size(256 << 20).spawn(move || platform::run(&start)).unwrap();
    h.join().unwrap();
}

#[cfg(all(unix, not(target_os = "macos")))]
mod platform {
    //! X11 through Xlib.
    use super::*;
    use std::ffi::{CString, c_char, c_int, c_long, c_uint, c_ulong, c_void};
    use std::time::{Duration, Instant};

    type Display = c_void;
    type Window = c_ulong;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct XAnyEvent {
        ty: c_int,
        serial: c_ulong,
        send_event: c_int,
        display: *mut Display,
        window: Window,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct XKeyEvent {
        ty: c_int,
        serial: c_ulong,
        send_event: c_int,
        display: *mut Display,
        window: Window,
        root: Window,
        subwindow: Window,
        time: c_ulong,
        x: c_int,
        y: c_int,
        x_root: c_int,
        y_root: c_int,
        state: c_uint,
        keycode: c_uint,
        same_screen: c_int,
    }
    // XButtonEvent and XMotionEvent share this layout up to `button`/`is_hint`
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct XButtonEvent {
        ty: c_int,
        serial: c_ulong,
        send_event: c_int,
        display: *mut Display,
        window: Window,
        root: Window,
        subwindow: Window,
        time: c_ulong,
        x: c_int,
        y: c_int,
        x_root: c_int,
        y_root: c_int,
        state: c_uint,
        button: c_uint,
        same_screen: c_int,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct XConfigureEvent {
        ty: c_int,
        serial: c_ulong,
        send_event: c_int,
        display: *mut Display,
        event: Window,
        window: Window,
        x: c_int,
        y: c_int,
        width: c_int,
        height: c_int,
        border_width: c_int,
        above: Window,
        override_redirect: c_int,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct XClientMessageEvent {
        ty: c_int,
        serial: c_ulong,
        send_event: c_int,
        display: *mut Display,
        window: Window,
        message_type: c_ulong,
        format: c_int,
        data: [c_long; 5],
    }
    #[repr(C)]
    union XEvent {
        ty: c_int,
        any: XAnyEvent,
        key: XKeyEvent,
        button: XButtonEvent,
        configure: XConfigureEvent,
        client: XClientMessageEvent,
        pad: [c_long; 24],
    }
    #[repr(C)]
    struct XImage {
        width: c_int,
        height: c_int,
        _rest: [u8; 0],
    }

    #[link(name = "X11")]
    unsafe extern "C" {
        fn XOpenDisplay(name: *const c_char) -> *mut Display;
        fn XDefaultScreen(d: *mut Display) -> c_int;
        fn XRootWindow(d: *mut Display, s: c_int) -> Window;
        fn XDefaultVisual(d: *mut Display, s: c_int) -> *mut c_void;
        fn XDefaultDepth(d: *mut Display, s: c_int) -> c_int;
        fn XDefaultGC(d: *mut Display, s: c_int) -> *mut c_void;
        fn XCreateSimpleWindow(d: *mut Display, parent: Window, x: c_int, y: c_int, w: c_uint, h: c_uint, bw: c_uint, border: c_ulong, bg: c_ulong) -> Window;
        fn XSelectInput(d: *mut Display, w: Window, mask: c_long) -> c_int;
        fn XMapWindow(d: *mut Display, w: Window) -> c_int;
        fn XStoreName(d: *mut Display, w: Window, name: *const c_char) -> c_int;
        fn XPending(d: *mut Display) -> c_int;
        fn XNextEvent(d: *mut Display, e: *mut XEvent) -> c_int;
        fn XCreateImage(d: *mut Display, v: *mut c_void, depth: c_uint, format: c_int, offset: c_int, data: *mut c_char, w: c_uint, h: c_uint, pad: c_int, bpl: c_int) -> *mut XImage;
        fn XPutImage(d: *mut Display, w: Window, gc: *mut c_void, img: *mut XImage, sx: c_int, sy: c_int, dx: c_int, dy: c_int, w2: c_uint, h2: c_uint) -> c_int;
        fn XFlush(d: *mut Display) -> c_int;
        fn XLookupString(e: *mut XKeyEvent, buf: *mut c_char, n: c_int, keysym: *mut c_ulong, status: *mut c_void) -> c_int;
        fn XInternAtom(d: *mut Display, name: *const c_char, only_if_exists: c_int) -> c_ulong;
        fn XSetWMProtocols(d: *mut Display, w: Window, atoms: *mut c_ulong, n: c_int) -> c_int;
        fn XCreateFontCursor(d: *mut Display, shape: c_uint) -> c_ulong;
        fn XDefineCursor(d: *mut Display, w: Window, c: c_ulong) -> c_int;
    }

    const KEY_PRESS: c_int = 2;
    const KEY_RELEASE: c_int = 3;
    const BUTTON_PRESS: c_int = 4;
    const BUTTON_RELEASE: c_int = 5;
    const MOTION: c_int = 6;
    const LEAVE: c_int = 8;
    const FOCUS_IN: c_int = 9;
    const FOCUS_OUT: c_int = 10;
    const EXPOSE: c_int = 12;
    const CONFIGURE: c_int = 22;
    const CLIENT_MESSAGE: c_int = 33;

    fn mods(state: c_uint) -> Modifiers {
        Modifiers { shift: state & 1 != 0, ctrl: state & 4 != 0, alt: state & 8 != 0, meta: state & 64 != 0 }
    }

    /// DOM key value for an X keysym (and the text it types, if any).
    fn key_name(sym: c_ulong, text: &str) -> (String, Option<String>) {
        let named = match sym {
            0xff0d | 0xff8d => "Enter",
            0xff08 => "Backspace",
            0xff09 | 0xfe20 => "Tab",
            0xff1b => "Escape",
            0xffff => "Delete",
            0xff51 => "ArrowLeft",
            0xff52 => "ArrowUp",
            0xff53 => "ArrowRight",
            0xff54 => "ArrowDown",
            0xff55 => "PageUp",
            0xff56 => "PageDown",
            0xff50 => "Home",
            0xff57 => "End",
            0xffc2 => "F5",
            0xffe1 | 0xffe2 => "Shift",
            0xffe3 | 0xffe4 => "Control",
            0xffe9 | 0xffea => "Alt",
            _ => "",
        };
        if !named.is_empty() {
            return (named.to_string(), None);
        }
        let printable = text.chars().next().filter(|c| !c.is_control());
        match printable {
            Some(c) => (c.to_string(), Some(text.to_string())),
            None => ("Unidentified".to_string(), None),
        }
    }

    pub fn run(start: &str) {
        let (mut w, mut h) = (1024u32, 768u32);
        unsafe {
            let d = XOpenDisplay(std::ptr::null());
            if d.is_null() {
                eprintln!("cannot open the X display (is DISPLAY set?)");
                std::process::exit(1);
            }
            let s = XDefaultScreen(d);
            let win = XCreateSimpleWindow(d, XRootWindow(d, s), 0, 0, w, h, 0, 0, 0xffffff);
            // key, button, motion, leave, focus, exposure, structure
            XSelectInput(d, win, 1 | 2 | 4 | 8 | 64 | 32 | (1 << 21) | (1 << 15) | (1 << 17));
            let mut wm_delete = XInternAtom(d, c"WM_DELETE_WINDOW".as_ptr(), 0);
            XSetWMProtocols(d, win, &mut wm_delete, 1);
            XMapWindow(d, win);
            let gc = XDefaultGC(d, s);
            let visual = XDefaultVisual(d, s);
            let depth = XDefaultDepth(d, s);
            let cursors = [(Cursor::Default, 68u32), (Cursor::Pointer, 60), (Cursor::Text, 152), (Cursor::Wait, 150), (Cursor::Crosshair, 34), (Cursor::Move, 52), (Cursor::NotAllowed, 88), (Cursor::Help, 92)].map(|(c, shape)| (c, XCreateFontCursor(d, shape)));
            let mut app = App::new(w as f32, h as f32, start);
            let mut last = Instant::now();
            let mut title = String::new();
            let mut dirty = true;
            let mut shot = std::env::var("CASTILIA_SHOT").ok();
            let mut clicks = (Instant::now(), 0u32, (0, 0));
            let mut buf: Vec<u32> = Vec::new();
            loop {
                while XPending(d) > 0 {
                    let mut ev: XEvent = std::mem::zeroed();
                    XNextEvent(d, &mut ev);
                    match ev.ty {
                        EXPOSE => dirty = true,
                        CONFIGURE => {
                            let c = ev.configure;
                            if (c.width as u32, c.height as u32) != (w, h) && c.width > 0 && c.height > 0 {
                                w = c.width as u32;
                                h = c.height as u32;
                                app.resize(w as f32, h as f32);
                                dirty = true;
                            }
                        }
                        CLIENT_MESSAGE => {
                            if ev.client.data[0] as c_ulong == wm_delete {
                                return;
                            }
                        }
                        MOTION => {
                            let b = ev.button;
                            app.input(InputEvent::MouseMove { x: b.x as f32, y: b.y as f32, mods: mods(b.state) });
                        }
                        LEAVE => app.input(InputEvent::MouseLeave),
                        BUTTON_PRESS | BUTTON_RELEASE => {
                            let b = ev.button;
                            let (x, y) = (b.x as f32, b.y as f32);
                            let m = mods(b.state);
                            match b.button {
                                4 | 5 | 6 | 7 if ev.ty == BUTTON_PRESS => {
                                    let (dx, dy) = match b.button {
                                        4 => (0.0, -53.0),
                                        5 => (0.0, 53.0),
                                        6 => (-53.0, 0.0),
                                        _ => (53.0, 0.0),
                                    };
                                    app.input(InputEvent::Wheel { x, y, dx, dy, mods: m });
                                }
                                1..=3 => {
                                    let button = match b.button {
                                        1 => MouseButton::Left,
                                        2 => MouseButton::Middle,
                                        _ => MouseButton::Right,
                                    };
                                    if ev.ty == BUTTON_PRESS {
                                        // the platform click count: presses close in time and space
                                        let near = (clicks.2.0 - b.x).abs() < 5 && (clicks.2.1 - b.y).abs() < 5;
                                        clicks.1 = if clicks.0.elapsed() < Duration::from_millis(500) && near { clicks.1 + 1 } else { 1 };
                                        clicks.0 = Instant::now();
                                        clicks.2 = (b.x, b.y);
                                        app.input(InputEvent::MouseDown { x, y, button, clicks: clicks.1, mods: m });
                                    } else {
                                        app.input(InputEvent::MouseUp { x, y, button, mods: m });
                                    }
                                }
                                _ => {}
                            }
                        }
                        KEY_PRESS | KEY_RELEASE => {
                            let mut k = ev.key;
                            let mut text = [0 as c_char; 32];
                            let mut sym: c_ulong = 0;
                            let n = XLookupString(&mut k, text.as_mut_ptr(), 31, &mut sym, std::ptr::null_mut());
                            let s = String::from_utf8_lossy(std::slice::from_raw_parts(text.as_ptr() as *const u8, n.max(0) as usize)).into_owned();
                            let (key, typed) = key_name(sym, &s);
                            let m = mods(k.state);
                            if ev.ty == KEY_PRESS {
                                app.input(InputEvent::KeyDown { key: key.clone(), code: String::new(), mods: m, repeat: false });
                                if let Some(t) = typed
                                    && !m.ctrl
                                    && !m.alt
                                {
                                    app.input(InputEvent::Text(t));
                                }
                            } else {
                                app.input(InputEvent::KeyUp { key, code: String::new(), mods: m });
                            }
                        }
                        FOCUS_IN => {
                            app.content.handle(InputEvent::Focus(true));
                        }
                        FOCUS_OUT => {
                            app.content.handle(InputEvent::Focus(false));
                        }
                        _ => {}
                    }
                    dirty |= app.needs_paint();
                }
                let now = Instant::now();
                let ms = now.duration_since(last).as_secs_f64() * 1000.0;
                last = now;
                if app.tick(ms) {
                    dirty = true;
                }
                if let Some(c) = app.shared.borrow_mut().cursor.take() {
                    let id = cursors.iter().find(|(k, _)| *k == c).map(|(_, v)| *v).unwrap_or(cursors[0].1);
                    XDefineCursor(d, win, id);
                }
                let t = app.title();
                if t != title {
                    title = t;
                    let c = CString::new(title.replace('\0', "")).unwrap_or_default();
                    XStoreName(d, win, c.as_ptr());
                }
                if dirty {
                    dirty = false;
                    let frame = app.paint();
                    if let Some(path) = shot.take() {
                        let _ = std::fs::write(&path, castilia::raster::encode::png(frame));
                        eprintln!("wrote {path}");
                    }
                    buf = frame.to_bgrx();
                    // XCreateImage takes ownership of nothing we free: keep `buf` alive, drop the
                    // XImage header only (its data pointer is ours)
                    let img = XCreateImage(d, visual, depth as c_uint, 2, 0, buf.as_mut_ptr() as *mut c_char, w, h, 32, (w * 4) as c_int);
                    if !img.is_null() {
                        XPutImage(d, win, gc, img, 0, 0, 0, 0, w, h);
                        // free the header without freeing our pixels
                        libc_free(img as *mut c_void);
                    }
                    XFlush(d);
                }
                std::thread::sleep(Duration::from_millis(8));
            }
        }
    }

    unsafe extern "C" {
        #[link_name = "free"]
        fn libc_free(p: *mut c_void);
    }
}

#[cfg(windows)]
mod platform {
    //! Win32 window, GDI blit.
    use super::*;
    use std::ffi::c_void;
    use std::time::{Duration, Instant};

    type Hwnd = *mut c_void;
    #[repr(C)]
    struct WndClassW {
        style: u32,
        proc_: unsafe extern "system" fn(Hwnd, u32, usize, isize) -> isize,
        cls_extra: i32,
        wnd_extra: i32,
        instance: *mut c_void,
        icon: *mut c_void,
        cursor: *mut c_void,
        background: *mut c_void,
        menu: *const u16,
        class_name: *const u16,
    }
    #[repr(C)]
    struct Msg {
        hwnd: Hwnd,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt: [i32; 2],
    }
    #[repr(C)]
    struct BitmapInfoHeader {
        size: u32,
        width: i32,
        height: i32,
        planes: u16,
        bit_count: u16,
        compression: u32,
        size_image: u32,
        xppm: i32,
        yppm: i32,
        clr_used: u32,
        clr_important: u32,
    }
    #[repr(C)]
    struct PaintStruct {
        hdc: *mut c_void,
        erase: i32,
        rc: [i32; 4],
        restore: i32,
        inc: i32,
        reserved: [u8; 32],
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn RegisterClassW(c: *const WndClassW) -> u16;
        fn CreateWindowExW(ex: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: Hwnd, menu: *mut c_void, inst: *mut c_void, param: *mut c_void) -> Hwnd;
        fn DefWindowProcW(h: Hwnd, m: u32, w: usize, l: isize) -> isize;
        fn PeekMessageW(m: *mut Msg, h: Hwnd, a: u32, b: u32, remove: u32) -> i32;
        fn TranslateMessage(m: *const Msg) -> i32;
        fn DispatchMessageW(m: *const Msg) -> isize;
        fn ShowWindow(h: Hwnd, cmd: i32) -> i32;
        fn BeginPaint(h: Hwnd, ps: *mut PaintStruct) -> *mut c_void;
        fn EndPaint(h: Hwnd, ps: *const PaintStruct) -> i32;
        fn InvalidateRect(h: Hwnd, r: *const c_void, erase: i32) -> i32;
        fn GetDC(h: Hwnd) -> *mut c_void;
        fn ReleaseDC(h: Hwnd, dc: *mut c_void) -> i32;
        fn SetWindowTextW(h: Hwnd, t: *const u16) -> i32;
        fn LoadCursorW(inst: *mut c_void, name: usize) -> *mut c_void;
        fn SetCursor(c: *mut c_void) -> *mut c_void;
        fn GetKeyState(k: i32) -> i16;
        fn PostQuitMessage(code: i32);
        fn GetClientRect(h: Hwnd, r: *mut [i32; 4]) -> i32;
    }
    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn StretchDIBits(dc: *mut c_void, x: i32, y: i32, w: i32, h: i32, sx: i32, sy: i32, sw: i32, sh: i32, bits: *const c_void, info: *const BitmapInfoHeader, usage: u32, rop: u32) -> i32;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    thread_local! {
        static EVENTS: RefCell<Vec<Ev>> = const { RefCell::new(Vec::new()) };
    }
    enum Ev {
        Input(InputEvent),
        Size(i32, i32),
        Paint,
        Quit,
    }

    fn mods() -> Modifiers {
        unsafe { Modifiers { shift: GetKeyState(0x10) < 0, ctrl: GetKeyState(0x11) < 0, alt: GetKeyState(0x12) < 0, meta: GetKeyState(0x5b) < 0 } }
    }

    fn vk_name(vk: usize) -> Option<&'static str> {
        Some(match vk {
            0x0d => "Enter",
            0x08 => "Backspace",
            0x09 => "Tab",
            0x1b => "Escape",
            0x2e => "Delete",
            0x25 => "ArrowLeft",
            0x26 => "ArrowUp",
            0x27 => "ArrowRight",
            0x28 => "ArrowDown",
            0x21 => "PageUp",
            0x22 => "PageDown",
            0x24 => "Home",
            0x23 => "End",
            0x74 => "F5",
            _ => return None,
        })
    }

    unsafe extern "system" fn wndproc(h: Hwnd, m: u32, wp: usize, lp: isize) -> isize {
        let x = (lp & 0xffff) as i16 as f32;
        let y = ((lp >> 16) & 0xffff) as i16 as f32;
        let ev = match m {
            0x0010 | 0x0002 => {
                unsafe { PostQuitMessage(0) };
                Some(Ev::Quit)
            }
            0x0005 => Some(Ev::Size((lp & 0xffff) as i32, ((lp >> 16) & 0xffff) as i32)),
            0x000f => Some(Ev::Paint),
            0x0200 => Some(Ev::Input(InputEvent::MouseMove { x, y, mods: mods() })),
            0x02a3 => Some(Ev::Input(InputEvent::MouseLeave)),
            0x0201 | 0x0203 => Some(Ev::Input(InputEvent::MouseDown { x, y, button: MouseButton::Left, clicks: if m == 0x0203 { 2 } else { 1 }, mods: mods() })),
            0x0202 => Some(Ev::Input(InputEvent::MouseUp { x, y, button: MouseButton::Left, mods: mods() })),
            0x0204 => Some(Ev::Input(InputEvent::MouseDown { x, y, button: MouseButton::Right, clicks: 1, mods: mods() })),
            0x0205 => Some(Ev::Input(InputEvent::MouseUp { x, y, button: MouseButton::Right, mods: mods() })),
            0x0207 => Some(Ev::Input(InputEvent::MouseDown { x, y, button: MouseButton::Middle, clicks: 1, mods: mods() })),
            0x0208 => Some(Ev::Input(InputEvent::MouseUp { x, y, button: MouseButton::Middle, mods: mods() })),
            0x020a => {
                let delta = ((wp >> 16) & 0xffff) as i16 as f32;
                // wheel coordinates are screen-relative; the view only needs a point inside
                Some(Ev::Input(InputEvent::Wheel { x: 10.0, y: 50.0, dx: 0.0, dy: -delta / 120.0 * 53.0, mods: mods() }))
            }
            0x0100 | 0x0104 => vk_name(wp).map(|k| Ev::Input(InputEvent::KeyDown { key: k.into(), code: String::new(), mods: mods(), repeat: lp & (1 << 30) != 0 })).or_else(|| {
                let m = mods();
                if m.ctrl && (0x41..=0x5a).contains(&wp) {
                    Some(Ev::Input(InputEvent::KeyDown { key: ((wp as u8 as char).to_ascii_lowercase()).to_string(), code: String::new(), mods: m, repeat: false }))
                } else {
                    None
                }
            }),
            0x0102 => {
                let c = char::from_u32(wp as u32).filter(|c| !c.is_control());
                c.map(|c| Ev::Input(InputEvent::Text(c.to_string())))
            }
            _ => None,
        };
        match ev {
            Some(e) => {
                EVENTS.with(|q| q.borrow_mut().push(e));
                if m == 0x000f {
                    // validated after our blit in the loop
                    let mut ps: PaintStruct = unsafe { std::mem::zeroed() };
                    unsafe {
                        BeginPaint(h, &mut ps);
                        EndPaint(h, &ps);
                    }
                    0
                } else {
                    unsafe { DefWindowProcW(h, m, wp, lp) }
                }
            }
            None => unsafe { DefWindowProcW(h, m, wp, lp) },
        }
    }

    pub fn run(start: &str) {
        unsafe {
            let class = wide("CastiliaBrowser");
            let wc = WndClassW { style: 3, proc_: wndproc, cls_extra: 0, wnd_extra: 0, instance: std::ptr::null_mut(), icon: std::ptr::null_mut(), cursor: LoadCursorW(std::ptr::null_mut(), 32512), background: std::ptr::null_mut(), menu: std::ptr::null(), class_name: class.as_ptr() };
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(0, class.as_ptr(), wide("Castilia").as_ptr(), 0x10cf0000, 100, 100, 1024, 768, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
            ShowWindow(hwnd, 1);
            let mut rc = [0i32; 4];
            GetClientRect(hwnd, &mut rc);
            let (mut w, mut h) = ((rc[2] - rc[0]).max(1), (rc[3] - rc[1]).max(1));
            let mut app = App::new(w as f32, h as f32, start);
            let mut last = Instant::now();
            let mut title = String::new();
            let mut dirty = true;
            loop {
                let mut msg: Msg = std::mem::zeroed();
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, 1) != 0 {
                    if msg.message == 0x0012 {
                        return;
                    }
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                for e in EVENTS.with(|q| std::mem::take(&mut *q.borrow_mut())) {
                    match e {
                        Ev::Quit => return,
                        Ev::Size(nw, nh) if nw > 0 && nh > 0 => {
                            w = nw;
                            h = nh;
                            app.resize(w as f32, h as f32);
                            dirty = true;
                        }
                        Ev::Size(..) => {}
                        Ev::Paint => dirty = true,
                        Ev::Input(i) => app.input(i),
                    }
                    dirty |= app.needs_paint();
                }
                let now = Instant::now();
                let ms = now.duration_since(last).as_secs_f64() * 1000.0;
                last = now;
                if app.tick(ms) {
                    dirty = true;
                }
                if let Some(c) = app.shared.borrow_mut().cursor.take() {
                    let id = match c {
                        Cursor::Pointer => 32649,
                        Cursor::Text => 32513,
                        Cursor::Wait => 32514,
                        Cursor::Crosshair => 32515,
                        Cursor::Move => 32646,
                        Cursor::NotAllowed => 32648,
                        Cursor::Help => 32651,
                        _ => 32512,
                    };
                    SetCursor(LoadCursorW(std::ptr::null_mut(), id));
                }
                let t = app.title();
                if t != title {
                    title = t;
                    SetWindowTextW(hwnd, wide(&title).as_ptr());
                }
                if dirty {
                    dirty = false;
                    let frame = app.paint();
                    let bits = frame.to_bgrx();
                    let info = BitmapInfoHeader { size: 40, width: w, height: -h, planes: 1, bit_count: 32, compression: 0, size_image: 0, xppm: 0, yppm: 0, clr_used: 0, clr_important: 0 };
                    let dc = GetDC(hwnd);
                    StretchDIBits(dc, 0, 0, w, h, 0, 0, w, h, bits.as_ptr() as *const c_void, &info, 0, 0x00cc0020);
                    ReleaseDC(hwnd, dc);
                    let _ = InvalidateRect;
                }
                std::thread::sleep(Duration::from_millis(8));
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    pub fn run(_start: &str) {
        eprintln!("the macOS window backend is not written yet; use the View API with your own window");
    }
}
