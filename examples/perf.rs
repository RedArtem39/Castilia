//! Frame-time benchmark: load a page from a file, then time layout, paint and scrolling.
//!
//! usage: perf FILE.html [width height]
use castilia::embed::{InputEvent, Modifiers, Offscreen, View};
use castilia::network::{Fetcher, Response};
use castilia::raster::Pixmap;
use std::time::Instant;

#[path = "common/font.rs"]
mod font;

struct Files;
impl Fetcher for Files {
    fn get(&mut self, url: &str, _max: usize) -> Result<Response, String> {
        let path = url.strip_prefix("file://").unwrap_or(url);
        let body = std::fs::read(path).map_err(|e| e.to_string())?;
        Ok(Response { final_url: url.to_string(), body, content_type: Some("text/html".into()), status: 200, headers: vec![] })
    }
    fn resolve(&self, base: &str, r: &str) -> Result<String, String> {
        if r.contains("://") {
            return Ok(r.to_string());
        }
        let dir = base.rsplit_once('/').map(|x| x.0).unwrap_or("");
        Ok(format!("{dir}/{r}"))
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = std::fs::canonicalize(&args[1]).unwrap();
    let w: f32 = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(1280.0);
    let h: f32 = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(800.0);
    std::thread::Builder::new().stack_size(256 << 20).spawn(move || run(&path.to_string_lossy(), w, h)).unwrap().join().unwrap();
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

fn run(path: &str, w: f32, h: f32) {
    let mut view = View::new(Files, font::SystemFont::new().expect("fonts"), Box::new(castilia::embed::DefaultDelegate), w, h);
    let mut out = Offscreen(Pixmap::new(w as usize, h as usize));
    let t = Instant::now();
    view.load_url(&format!("file://{path}"));
    println!("load            {:8.1} ms", ms(t));
    let t = Instant::now();
    view.paint(&mut out);
    println!("first paint     {:8.1} ms  (page height {})", ms(t), view.display_list().height);
    let t = Instant::now();
    view.paint(&mut out);
    println!("repaint         {:8.1} ms", ms(t));
    let n: usize = std::env::var("PERF_N").ok().and_then(|v| v.parse().ok()).unwrap_or(30);
    let t = Instant::now();
    for _ in 0..n {
        view.handle(InputEvent::Wheel { x: w / 2.0, y: h / 2.0, dx: 0.0, dy: 120.0, mods: Modifiers::default() });
        view.tick(16.0);
        view.paint(&mut out);
    }
    println!("scroll frame    {:8.1} ms (avg of {n})", ms(t) / n as f64);
    let t = Instant::now();
    for i in 0..n {
        view.handle(InputEvent::MouseMove { x: 300.0 + i as f32 * 7.0, y: 200.0 + i as f32 * 5.0, mods: Modifiers::default() });
        view.tick(16.0);
        if view.needs_paint() {
            view.paint(&mut out);
        }
    }
    println!("hover frame     {:8.1} ms (avg of {n})", ms(t) / n as f64);
    let t = Instant::now();
    for _ in 0..n {
        view.tick(16.0);
        if view.needs_paint() {
            view.paint(&mut out);
        }
    }
    println!("timer frame     {:8.1} ms (avg of {n})", ms(t) / n as f64);
    println!("layout cache    {:?} (reused, computed)", view.layout_cache_stats());
    if let Ok(p) = std::env::var("PERF_SHOT") {
        std::fs::write(p, castilia::raster::encode::png(&out.0)).unwrap();
    }
}
