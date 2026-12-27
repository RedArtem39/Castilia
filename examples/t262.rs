//! Run test262 files through Castilia's JS engine.
//!
//! usage: t262 TEST262_ROOT LIST
//! Prints `T262 <path> PASS|FAIL <reason>` per listed test (paths relative to TEST262_ROOT).
//! Each test runs in a fresh page. Tests run once: strict mode for `onlyStrict`, sloppy otherwise
//! (test262's default of both modes is halved; the V8 side in tools/test262_bench.py does the same).
#[path = "common/codemem.rs"]
mod codemem;
#[path = "common/deadline.rs"]
mod deadline;

use castilia::js::{Host, HostResponse};
use castilia::page::{Page, PageOptions};
use std::{fs, path::PathBuf, time::Duration};

struct FileHost(PathBuf);

impl Host for FileHost {
    fn fetch(&mut self, _m: &str, url: &str, _h: &[(String, String)], _b: Option<&str>) -> Option<HostResponse> {
        let path = url.strip_prefix("http://localhost/")?.split(['?', '#']).next()?;
        if path.split('/').any(|c| c == "..") {
            return None;
        }
        let body = fs::read_to_string(self.0.join(path)).ok();
        Some(match body {
            Some(body) => HostResponse { status: 200, status_text: "OK".into(), url: url.into(), headers: vec![("content-type".into(), "text/javascript".into())], body },
            None => HostResponse { status: 404, status_text: "Not Found".into(), url: url.into(), headers: vec![], body: String::new() },
        })
    }
}

#[derive(Default)]
struct Meta {
    includes: Vec<String>,
    flags: Vec<String>,
    negative_phase: Option<String>,
    negative_type: Option<String>,
}

fn meta(src: &str) -> Meta {
    let mut m = Meta::default();
    let Some(start) = src.find("/*---") else { return m };
    let Some(end) = src[start..].find("---*/") else { return m };
    let yaml = &src[start + 5..start + end];
    let mut key = String::new();
    for line in yaml.lines() {
        let t = line.trim();
        if !line.starts_with(' ') && !line.starts_with('\t') && t.contains(':') {
            let (k, v) = t.split_once(':').unwrap();
            key = k.trim().to_string();
            let v = v.trim();
            let list = |v: &str| v.trim_start_matches('[').trim_end_matches(']').split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect::<Vec<_>>();
            match key.as_str() {
                "includes" if v.starts_with('[') => m.includes = list(v),
                "flags" if v.starts_with('[') => m.flags = list(v),
                _ => {}
            }
        } else if let Some(item) = t.strip_prefix("- ") {
            if key == "includes" {
                m.includes.push(item.trim().to_string());
            } else if key == "flags" {
                m.flags.push(item.trim().to_string());
            }
        } else if key == "negative" {
            if let Some(v) = t.strip_prefix("phase:") {
                m.negative_phase = Some(v.trim().to_string());
            } else if let Some(v) = t.strip_prefix("type:") {
                m.negative_type = Some(v.trim().to_string());
            }
        }
    }
    m
}

const PRELUDE: &str = r#"
var print = function (x) { console.log(String(x)); };
var $262 = {
  global: globalThis,
  gc: function () {},
  evalScript: function (src) { return (0, eval)(src); },
  detachArrayBuffer: function (b) { if (typeof structuredClone === 'function') structuredClone(b, { transfer: [b] }); else throw new Test262Error('detachArrayBuffer unsupported'); },
  createRealm: function () { throw new Test262Error('createRealm unsupported'); },
  agent: {},
  IsHTMLDDA: undefined,
};
"#;

fn main() {
    let h = std::thread::Builder::new().stack_size(256 << 20).spawn(real_main).unwrap();
    h.join().unwrap();
}

fn escape(s: &str) -> String {
    s.replace('\n', " ").chars().take(160).collect()
}

fn real_main() {
    let args: Vec<String> = std::env::args().collect();
    let root = PathBuf::from(&args[1]);
    let list = fs::read_to_string(&args[2]).unwrap();
    let harness = |name: &str| fs::read_to_string(root.join("harness").join(name)).unwrap_or_default();
    let assert_js = harness("assert.js");
    let sta_js = harness("sta.js");
    let done_js = harness("doneprintHandle.js");
    for rel in list.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let Ok(src) = fs::read_to_string(root.join(rel)) else {
            println!("T262 {rel} FAIL unreadable");
            continue;
        };
        let m = meta(&src);
        let raw = m.flags.iter().any(|f| f == "raw");
        let module = m.flags.iter().any(|f| f == "module");
        let is_async = m.flags.iter().any(|f| f == "async");
        let strict = m.flags.iter().any(|f| f == "onlyStrict");
        let mut prelude = String::from(PRELUDE);
        if !raw {
            prelude.push_str(&assert_js);
            prelude.push_str(&sta_js);
            // the engine prints uncaught errors as `name: message`; sta.js only defines toString
            prelude.push_str("\nif (!Test262Error.prototype.hasOwnProperty('name')) Test262Error.prototype.name = 'Test262Error';\n");
            if is_async {
                prelude.push_str(&done_js);
            }
            for inc in &m.includes {
                prelude.push_str(&harness(inc));
                prelude.push('\n');
            }
        }
        let body = if strict { format!("\"use strict\";\n{src}") } else { src.clone() };
        let mut doc = castilia::html::parse("<!doctype html><html><head></head><body></body></html>");
        let pre = doc.create_element("script");
        doc.set_text_content(pre, &prelude);
        doc.append_child(doc.body, pre);
        let test = doc.create_element("script");
        if module {
            doc.set_attribute(test, "type", "module");
            doc.set_attribute(test, "src", &format!("/{rel}"));
        } else {
            doc.set_text_content(test, &body);
        }
        doc.append_child(doc.body, test);
        let mut config = castilia::EngineConfig::default();
        config.max_native_depth = 1000;
        config.max_stack_bytes = 64 << 20;
        let options = PageOptions {
            url: Some("http://localhost/".into()),
            host: Some(Box::new(FileHost(root.clone()))),
            config,
            code_memory: Some(Box::new(codemem::HostCodeMemory)),
            interrupt: Some(Box::new(deadline::Deadline::per_task(Duration::from_secs(5)))),
            ..Default::default()
        };
        let root2 = root.clone();
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut page = Page::load(doc, "", options, |s| fs::read_to_string(root2.join(s.trim_start_matches('/'))).map_err(|e| e.to_string()));
            if is_async {
                for _ in 0..40 {
                    if page.console().iter().any(|l| l.contains("Test262:AsyncTestComplete") || l.contains("Test262:AsyncTestFailure")) {
                        break;
                    }
                    page.advance_time(100.0);
                }
            }
            (page.scripts.errors.clone(), page.console())
        }));
        let Ok((errors, console)) = run else {
            println!("T262 {rel} FAIL panic");
            continue;
        };
        // errors of the prelude script mean the harness itself did not load
        let test_errors: Vec<&String> = errors.iter().collect();
        let verdict = if let Some(ty) = &m.negative_type {
            match test_errors.first() {
                Some(e) if e.contains(&format!("{ty}:")) || e.contains(&format!("{ty} ")) => Ok(()),
                Some(e) => Err(format!("expected {ty}, got {}", escape(e))),
                None => Err(format!("expected {ty}, no error")),
            }
        } else if let Some(e) = test_errors.first() {
            Err(escape(e))
        } else if is_async {
            if console.iter().any(|l| l.contains("Test262:AsyncTestComplete")) {
                Ok(())
            } else if let Some(l) = console.iter().find(|l| l.contains("Test262:AsyncTestFailure")) {
                Err(escape(l))
            } else {
                Err("async test did not finish".into())
            }
        } else {
            Ok(())
        };
        match verdict {
            Ok(()) => println!("T262 {rel} PASS"),
            Err(r) => println!("T262 {rel} FAIL {r}"),
        }
    }
}
