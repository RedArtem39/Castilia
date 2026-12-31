//! Run web-platform-tests files through Castilia from a local WPT checkout (no server needed).
//!
//! usage:
//!   wpt WPT_ROOT reftest LIST OUT_DIR     render each listed file (path relative to WPT_ROOT) to OUT_DIR/<n>.svg
//!   wpt WPT_ROOT harness LIST             run testharness.js tests, print one `WPTRESULT {json}` line per file
//!
//! LIST holds one path per line. Paths are served as `http://web-platform.test/<path>`; absolute
//! URLs such as `/resources/testharness.js` or `/fonts/Ahem.ttf` map to files under WPT_ROOT.
use castilia::network::{Fetcher, Response, fetch_images, load_page_with, LoadOptions};
use castilia::Viewport;
use std::{env, fs, path::{Path, PathBuf}, time::Duration};
use url::Url;

#[path = "common/codemem.rs"]
mod codemem;
#[path = "common/deadline.rs"]
mod deadline;
#[path = "common/font.rs"]
mod font;
#[path = "common/svg.rs"]
mod svg;

const ORIGIN: &str = "http://web-platform.test/";

/// Replaces `/resources/testharnessreport.js`: report every result on the console.
const REPORT_JS: &str = r#"
add_completion_callback(function (tests, status) {
  var out = { status: status.status, message: status.message || null, tests: [] };
  for (var i = 0; i < tests.length; i++) out.tests.push({ name: tests[i].name, status: tests[i].status, message: tests[i].message ? String(tests[i].message).slice(0, 200) : null });
  console.log("WPTRESULT " + JSON.stringify(out));
});
"#;

struct WptFetcher {
    root: PathBuf,
}

impl WptFetcher {
    fn file_for(&self, url: &str) -> Option<PathBuf> {
        let u = Url::parse(url).ok()?;
        if u.host_str() != Some("web-platform.test") {
            return None;
        }
        let path = percent_decode(u.path());
        let rel = path.trim_start_matches('/');
        if rel.split('/').any(|c| c == "..") {
            return None;
        }
        Some(self.root.join(rel))
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() + 0 && i + 2 <= b.len() - 1 {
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

fn mime_for(path: &Path) -> Option<&'static str> {
    Some(match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "xht" | "xhtml" => "application/xhtml+xml",
        "css" => "text/css",
        "js" => "text/javascript",
        "png" => "image/png",
        "gif" => "image/gif",
        "jpg" | "jpeg" => "image/jpeg",
        "svg" => "image/svg+xml",
        "ttf" => "font/ttf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        _ => return None,
    })
}

impl Fetcher for WptFetcher {
    fn get(&mut self, url: &str, max_bytes: usize) -> Result<Response, String> {
        if url.ends_with("/resources/testharnessreport.js") {
            return Ok(Response { final_url: url.to_string(), body: REPORT_JS.as_bytes().to_vec(), content_type: Some("text/javascript".into()), status: 200, headers: vec![] });
        }
        let Some(path) = self.file_for(url) else { return Err(format!("not a WPT url: {url}")) };
        let mut body = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        body.truncate(max_bytes);
        let content_type = mime_for(&path).map(String::from);
        Ok(Response { final_url: url.to_string(), body, content_type, status: 200, headers: vec![] })
    }

    fn resolve(&self, base: &str, reference: &str) -> Result<String, String> {
        let u = Url::parse(base).and_then(|b| b.join(reference)).map_err(|e| e.to_string())?;
        Ok(u.to_string())
    }
}

fn main() {
    // the engine thread needs a deep stack for nested layouts and scripts
    let h = std::thread::Builder::new().stack_size(256 << 20).spawn(real_main).unwrap();
    std::process::exit(h.join().unwrap_or(3));
}

fn real_main() -> i32 {
    let args: Vec<String> = env::args().collect();
    if args.len() < 4 {
        eprintln!("usage: wpt WPT_ROOT reftest LIST OUT_DIR | wpt WPT_ROOT harness LIST");
        return 2;
    }
    let root = PathBuf::from(&args[1]);
    let mode = args[2].as_str();
    let list = fs::read_to_string(&args[3]).expect("list file");
    let out_dir = args.get(4).map(PathBuf::from);
    let mut fetcher = WptFetcher { root };
    for (index, line) in list.lines().enumerate() {
        let rel = line.trim();
        if rel.is_empty() {
            continue;
        }
        let url = format!("{ORIGIN}{rel}");
        let fonts = match font::SystemFont::new() {
            Ok(f) => f,
            Err(e) => {
                eprintln!("fonts: {e}");
                return 1;
            }
        };
        let mut config = castilia::EngineConfig::default();
        config.max_native_depth = 1000;
        config.max_stack_bytes = 64 << 20;
        let started = std::time::Instant::now();
        let loaded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            load_page_with(&mut fetcher, &url, 800.0, &fonts, LoadOptions { config, code_memory: Some(Box::new(codemem::HostCodeMemory)), interrupt: Some(Box::new(deadline::Deadline::per_task(Duration::from_secs(5)))), skip_layout: false })
        }));
        let mut loaded = match loaded {
            Ok(Ok(l)) => l,
            Ok(Err(e)) => {
                println!("WPTERROR {rel} load: {}", e.replace('\n', " "));
                continue;
            }
            Err(_) => {
                println!("WPTERROR {rel} panic");
                continue;
            }
        };
        match mode {
            "reftest" | "raster" => {
                let Some(dir) = &out_dir else { return 2 };
                let viewport = Viewport::new(800.0, 600.0);
                let mut scroll = (0.0, 0.0);
                let display = match loaded.page.as_mut() {
                    Some(p) => {
                        // `reftest-wait` tests finish in timers; let a little virtual time pass
                        let mut d = clamp_scroll(p, p.render_viewport(viewport, &fonts), viewport, &fonts);
                        for _ in 0..3 {
                            if !p.advance_time(100.0) {
                                break;
                            }
                            d = clamp_scroll(p, p.render_viewport(viewport, &fonts), viewport, &fonts);
                        }
                        scroll = p.document.scroll.get(&p.document.root).copied().unwrap_or((0.0, 0.0));
                        d
                    }
                    None => loaded.display,
                };
                // the re-rendered list has image sources as written in the page; resolve them like the loader does
                let mut display = display;
                for c in &mut display.commands {
                    if let castilia::Command::Image { src, .. } = c
                        && let Ok(u) = fetcher.resolve(&loaded.url, src)
                    {
                        *src = u;
                    }
                }
                let images = fetch_images(&mut fetcher, &display, 64);
                let (out, bytes) = if mode == "raster" {
                    // the engine's own rasterizer: no SVG, no Chromium involved
                    let mut cache = castilia::raster::ImageCache::default();
                    for r in &images.resources {
                        cache.bytes.insert(r.url.clone(), r.bytes.clone());
                    }
                    let mut glyphs = castilia::raster::GlyphCache::new();
                    let mut px = castilia::raster::Pixmap::new(800, 600);
                    castilia::raster::Painter { glyphs: &fonts, metrics: &fonts, images: &cache, cache: &mut glyphs }.paint(&display, &mut px, scroll);
                    (dir.join(format!("{index}.png")), castilia::raster::encode::png(&px))
                } else {
                    let resources: Vec<svg::Resource> = images.resources.iter().map(|r| svg::Resource { url: &r.url, mime: r.mime, bytes: &r.bytes }).collect();
                    let mut text = svg::to_svg(&display, &fonts, &resources, 600.0, &fonts.svg_font_css());
                    if scroll != (0.0, 0.0) {
                        // show the scrolled viewport: shift everything after the background
                        if let Some(at) = text.find("<rect width=\"100%\" height=\"100%\"").and_then(|i| text[i..].find("/>").map(|j| i + j + 2)) {
                            text.insert_str(at, &format!("<g transform=\"translate({} {})\">", -scroll.0, -scroll.1));
                            let end = text.rfind("</svg>").unwrap_or(text.len());
                            text.insert_str(end, "</g>");
                        }
                    }
                    (dir.join(format!("{index}.svg")), text.into_bytes())
                };
                if let Err(e) = fs::write(&out, bytes) {
                    println!("WPTERROR {rel} write: {e}");
                    continue;
                }
                println!("WPTDONE {index} {rel} {}ms", started.elapsed().as_millis());
            }
            "harness" => {
                let Some(page) = loaded.page.as_mut() else {
                    println!("WPTERROR {rel} no-page");
                    continue;
                };
                let find = |page: &castilia::Page| page.console().into_iter().find_map(|l| l.find("WPTRESULT ").map(|i| l[i + 10..].to_string()));
                let mut result = find(page);
                let mut waited = 0.0;
                while result.is_none() && waited < 12_000.0 && started.elapsed() < Duration::from_secs(20) {
                    page.advance_time(250.0);
                    waited += 250.0;
                    result = find(page);
                }
                match result {
                    Some(json) => println!("WPTRESULT {rel} {json}"),
                    None => println!("WPTERROR {rel} timeout"),
                }
            }
            _ => return 2,
        }
    }
    0
}

/// Tell scripts how far they may scroll and clamp offsets to the laid-out page (what a View does
/// after each layout).
fn clamp_scroll(p: &mut castilia::Page, d: castilia::DisplayList, viewport: Viewport, fonts: &font::SystemFont) -> castilia::DisplayList {
    let root = p.document.root;
    let mut limits = std::collections::BTreeMap::new();
    limits.insert(root, ((d.width - viewport.width).max(0.0), (d.height - viewport.height).max(0.0)));
    for s in &d.scrollers {
        limits.insert(s.node, s.max_scroll());
    }
    let mut changed = false;
    for (k, v) in p.document.scroll.iter_mut() {
        let (mx, my) = limits.get(k).copied().unwrap_or((0.0, 0.0));
        let c = (v.0.clamp(0.0, mx), v.1.clamp(0.0, my));
        if c != *v {
            *v = c;
            changed = true;
        }
    }
    p.set_scroll_limits(limits);
    if changed { p.render_viewport(viewport, fonts) } else { d }
}
