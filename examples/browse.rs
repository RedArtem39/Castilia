#[path = "common/deadline.rs"]
mod deadline;
#[path = "common/codemem.rs"]
mod codemem;
#[path = "common/memlimit.rs"]
mod memlimit;
#[global_allocator]
static ALLOC: memlimit::Limited = memlimit::Limited;
#[path = "common/font.rs"]
mod font;
#[path = "common/net.rs"]
mod net;

#[path = "common/svg.rs"]
mod svg;
#[path = "common/sehtrace.rs"]
mod sehtrace;

use castilia::network::{fetch_images, load_page, load_reader_page};
use std::{env, fs};

fn main() {
    memlimit::init();
    let argv: Vec<String> = env::args().collect();
    if argv.get(1).map(String::as_str) == Some("--resolve") {
        sehtrace::resolve(&argv[2..]);
        return;
    }
    let stack_mb: usize = std::env::var("CASTILIA_STACK_MB").ok().and_then(|v| v.parse().ok()).unwrap_or(256);
    let h = std::thread::Builder::new().stack_size(stack_mb << 20).spawn(|| {
        sehtrace::install_on_this_thread();
        real_main().map_err(|e| e.to_string())
    }).unwrap();
    if let Err(e) = h.join().unwrap() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn real_main() -> Result<(), Box<dyn std::error::Error>> {
    let width: f32 = env::var("CASTILIA_WIDTH").ok().and_then(|w| w.parse().ok()).unwrap_or(1280.0);
    let mut config = castilia::EngineConfig::default();
    if let Some(m) = env::var("CASTILIA_JS_MODE").ok().and_then(|m| castilia::ExecMode::parse(&m)) {
        config.exec_mode = m;
    }
    config.max_native_depth = 1000;
    // the engine thread has a 256 MB stack
    config.max_stack_bytes = 64 << 20;
    config.trace_errors = env::var("CASTILIA_TRACE").is_ok();
    if env::var("CASTILIA_NO_JS").is_ok() {
        config.max_scripts = 0;
    }
    let args: Vec<_> = env::args().collect();
    let reader = args.len() == 4 && args[1] == "--reader";
    if !(args.len() == 3 || reader) {
        eprintln!(
            "usage: cargo run --features host-net --example browse -- [--reader] URL OUTPUT.svg"
        );
        std::process::exit(2);
    }
    let url_index = if reader { 2 } else { 1 };
    let output_index = url_index + 1;
    let mut fetcher = net::HostFetcher::new();
    let fonts = font::SystemFont::new()?;
    let mut page = if reader {
        load_reader_page(&mut fetcher, &args[url_index], width, &fonts)?
    } else {
        castilia::network::load_page_with(&mut fetcher, &args[url_index], width, &fonts, castilia::network::LoadOptions { config, code_memory: Some(Box::new(codemem::HostCodeMemory)), interrupt: Some(Box::new(deadline::Deadline::per_task(std::time::Duration::from_secs(5)))), skip_layout: false })?
    };
    let images = fetch_images(&mut fetcher, &page.display, 16);
    let resources: Vec<svg::Resource> = images.resources.iter().map(|r| svg::Resource { url: &r.url, mime: r.mime, bytes: &r.bytes }).collect();
    fs::write(&args[output_index], svg::to_svg(&page.display, &fonts, &resources, 800.0, &fonts.svg_font_css()))?;
    println!("URL: {}", page.url);
    println!(
        "HTML: {} bytes, CSS: {} bytes ({} of {} linked sheets loaded)",
        page.report.html_bytes,
        page.report.css_bytes,
        page.report.loaded_stylesheets,
        page.report.linked_stylesheets
    );
    println!(
        "DOM nodes: {}, drawing commands: {}, page height: {} px",
        page.report.dom_nodes, page.report.commands, page.display.height
    );
    println!(
        "Scripts: {}, images: {}, forms: {}, tables: {}",
        page.report.scripts, page.report.images, page.report.forms, page.report.tables
    );
    println!(
        "JS executed: {}, external loaded: {}, skipped: {}, errors: {}",
        page.report.scripts_executed,
        page.report.external_scripts_loaded,
        page.report.scripts_skipped,
        page.report.script_errors
    );
    println!("Image resources loaded: {}", images.resources.len());
    println!(
        "CSS features ignored (approx.): {} selectors, {} declarations, {} at-rules",
        page.report.ignored_css_selectors,
        page.report.ignored_css_declarations,
        page.report.css_at_rules
    );
    for warning in &page.report.warnings {
        println!("Warning: {warning}");
    }
    for warning in &images.warnings {
        println!("Warning: {warning}");
    }
    if let (Ok(expr), Some(p)) = (env::var("CASTILIA_EVAL"), page.page.as_mut()) {
        match p.evaluate(&expr) {
            Ok(v) => println!("eval => {v}"),
            Err(e) => println!("eval !! {e}"),
        }
    }
    if env::var("CASTILIA_CONSOLE").is_ok() {
        if let Some(p) = &page.page {
            for l in p.console() {
                let l: String = l.chars().take(400).collect();
                println!("console {l}");
            }
        }
    }
    println!("Heap: peak {} MB, now {} MB", memlimit::peak() >> 20, memlimit::used() >> 20);
    if let Some(p) = page.page.as_mut() {
        let freed = p.collect_garbage();
        if env::var("CASTILIA_HEAP").is_ok() {
            for (k, n) in p.heap_histogram(25) {
                println!("heap {n:>9} {k}");
            }
        }
        println!("GC: freed {freed}, {:?}, heap now {} MB, vm {:?}", p.gc_stats(), memlimit::used() >> 20, p.vm_stats());
    }
    println!("SVG: {}", args[output_index]);
    Ok(())
}
