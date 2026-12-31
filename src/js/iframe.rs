//! `<iframe>`: a child browsing context with its own document (a separate Document node in the
//! shared arena) and its own window object (whose prototype is the page's window, so it shares the
//! intrinsics and DOM interfaces), its own custom element registry, `srcdoc` / `src` loading,
//! scripts run with the child window as the global object, `load` events and `postMessage`.
use super::{interp::*, value::*};
use crate::dom::{Document, NodeId, NodeKind};
use alloc::{
    collections::BTreeMap,
    rc::Rc,
    string::{String, ToString},
    vec,
    vec::Vec,
};
use core::cell::RefCell;

pub struct Frame {
    pub doc: NodeId,
    pub window: Obj,
    pub env: Env,
    pub url: String,
}

fn is_frame_tag(t: &str) -> bool {
    t == "iframe" || t == "frame"
}

/// Copy a parsed document's tree (with templates and declarative shadow roots) under `dest`.
pub fn copy_parsed(d: &mut Document, parsed: &Document, src_root: NodeId, dest: NodeId) {
    let mut map: BTreeMap<NodeId, NodeId> = BTreeMap::new();
    let mut stack: Vec<(NodeId, NodeId)> = parsed.nodes[src_root].children.iter().rev().map(|&c| (c, dest)).collect();
    while let Some((src, parent)) = stack.pop() {
        let n = d.push(parsed.nodes[src].kind.clone(), Some(parent));
        map.insert(src, n);
        for &c in parsed.nodes[src].children.iter().rev() {
            stack.push((c, n));
        }
    }
    for (&host, &root) in &parsed.shadow_roots {
        let (Some(&h), true) = (map.get(&host), true) else { continue };
        let frag = d.push(NodeKind::Fragment, None);
        let info = parsed.shadow_info.get(&root).copied().unwrap_or_default();
        d.attach_shadow(h, frag, info);
        let mut stack: Vec<(NodeId, NodeId)> = parsed.nodes[root].children.iter().rev().map(|&c| (c, frag)).collect();
        while let Some((src, parent)) = stack.pop() {
            let n = d.push(parsed.nodes[src].kind.clone(), Some(parent));
            map.insert(src, n);
            for &c in parsed.nodes[src].children.iter().rev() {
                stack.push((c, n));
            }
        }
    }
}

impl Interp {
    /// Iframes in `n`'s subtree (shadow trees included) got connected.
    pub fn frames_inserted(&mut self, n: NodeId) {
        let Some(d) = self.doc() else { return };
        let mut found = Vec::new();
        let mut stack = vec![n];
        while let Some(x) = stack.pop() {
            if d.nodes[x].tag().is_some_and(is_frame_tag) {
                found.push(x);
            }
            stack.extend(d.nodes[x].children.iter().copied().filter(|&c| d.nodes[c].kind != NodeKind::Fragment));
            if let Some(&sr) = d.shadow_roots.get(&x) {
                stack.push(sr);
            }
        }
        for f in found {
            if !self.dom.frames.contains_key(&f) && self.has_browsing_context(f) {
                self.frame_attach(f);
            }
        }
    }

    /// Iframes in `n`'s subtree were removed from their document.
    pub fn frames_removed(&mut self, n: NodeId) {
        if self.dom.frames.is_empty() {
            return;
        }
        let Some(d) = self.doc() else { return };
        let mut found = Vec::new();
        let mut stack = vec![n];
        while let Some(x) = stack.pop() {
            if self.dom.frames.contains_key(&x) {
                found.push(x);
            }
            stack.extend(d.nodes[x].children.iter().copied());
            if let Some(&sr) = d.shadow_roots.get(&x) {
                stack.push(sr);
            }
        }
        for f in found {
            self.frame_detach(f);
        }
    }

    pub fn frame_detach(&mut self, el: NodeId) {
        if let Some(fr) = self.dom.frames.remove(&el) {
            // nested frames go away with their parent
            let inner: Vec<NodeId> = match self.doc() {
                Some(d) => self.dom.frames.keys().copied().filter(|&k| d.root_of(k) == fr.doc).collect(),
                None => Vec::new(),
            };
            for i in inner {
                self.frame_detach(i);
            }
            self.dom.child_windows.remove(&fr.doc);
            self.dom.child_envs.remove(&fr.doc);
            self.define_data(&fr.window, Key::str("closed"), Value::Bool(true), ALL);
            self.refresh_frame_indices();
            self.dom.dirty = true;
            self.dom.version += 1;
        }
    }

    /// `window[i]` and `window.length` of every window with frames: its child frames in tree order.
    pub fn refresh_frame_indices(&mut self) {
        let Ok(d) = self.dom() else { return };
        let main = d.root;
        let mut docs: Vec<NodeId> = vec![main];
        docs.extend(self.dom.child_windows.keys().copied());
        for doc in docs {
            let win = if doc == main { self.main_window() } else { match self.dom.child_windows.get(&doc) { Some(w) => w.clone(), None => continue } };
            let mut list = Vec::new();
            let mut stack = vec![doc];
            while let Some(x) = stack.pop() {
                if let Some(f) = self.dom.frames.get(&x) {
                    list.push(f.window.clone());
                }
                stack.extend(d.nodes[x].children.iter().rev().copied().filter(|&c| d.nodes[c].kind != NodeKind::Fragment));
            }
            let old = self.dom.frame_counts.get(&doc).copied().unwrap_or(0);
            if old == 0 && list.is_empty() {
                continue;
            }
            for i in 0..old {
                let _ = self.delete_prop(&win, &Key::str(&alloc::format!("{i}")));
            }
            for (i, w) in list.iter().enumerate() {
                self.define_data(&win, Key::str(&alloc::format!("{i}")), Value::Obj(w.clone()), CONFIGURABLE | ENUMERABLE);
            }
            self.define_data(&win, Key::str("length"), Value::Num(list.len() as f64), ALL);
            self.dom.frame_counts.insert(doc, list.len());
        }
    }

    /// The `src`/`srcdoc` of a connected iframe changed: navigate it.
    pub fn frame_navigate(&mut self, el: NodeId) {
        if !self.has_browsing_context(el) {
            return;
        }
        self.frame_detach(el);
        self.frame_attach(el);
    }

    fn frame_attach(&mut self, el: NodeId) {
        let Ok(d) = self.dom() else { return };
        let srcdoc = d.nodes[el].attribute("srcdoc").map(String::from);
        let src = d.nodes[el].attribute("src").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let parent_doc = self.node_document(el);
        let (html, url, sync_load) = if let Some(s) = srcdoc {
            (s, String::from("about:srcdoc"), false)
        } else if let Some(s) = src {
            let url = self.url_resolve(&s);
            if url == "about:blank" {
                (String::new(), url, true)
            } else if url.starts_with("javascript:") {
                (String::new(), String::from("about:blank"), true)
            } else {
                match self.host_fetch("GET", &url, &[], None) {
                    Some(r) if r.status < 400 => (r.body, url, false),
                    _ => (String::new(), url, false),
                }
            }
        } else {
            (String::new(), String::from("about:blank"), true)
        };
        // the document
        let parsed = crate::html::parse(&html);
        let Ok(d) = self.dom() else { return };
        let doc = d.push(NodeKind::Document, None);
        copy_parsed(d, &parsed, parsed.root, doc);
        // the window
        let window = self.alloc(Object::new(Some(self.global.clone()), Class::Plain));
        let env: Env = Rc::new(Scope { vars: RefCell::new(VarMap::new()), parent: None, func: None, with_obj: None });
        let main = self.doc().map(|d| d.root).unwrap_or(0);
        let parent_win = if parent_doc == main { Value::Obj(self.global.clone()) } else { self.dom.child_windows.get(&parent_doc).map_or(Value::Obj(self.global.clone()), |w| Value::Obj(w.clone())) };
        let docv = self.wrap(doc);
        let fe = self.wrap(el);
        let name = self.attr(el, "name").unwrap_or_default();
        let reg = super::custom_elements::make_registry(self, doc);
        let loc = self.new_object();
        let (proto, host, path) = match url.split_once(':') {
            Some((p, rest)) => (alloc::format!("{p}:"), String::new(), rest.to_string()),
            None => (String::new(), String::new(), url.clone()),
        };
        for (k, v) in [("href", url.clone()), ("protocol", proto), ("host", host.clone()), ("hostname", host), ("port", String::new()), ("pathname", path), ("search", String::new()), ("hash", String::new())] {
            self.define_data(&loc, Key::str(k), Value::string(v), ALL);
        }
        let origin = if url.starts_with("about:") { super::url::Url::parse(&self.dom.base_url, None).map(|u| u.origin()).unwrap_or_else(|| String::from("null")) } else { super::url::Url::parse(&url, None).map(|u| u.origin()).unwrap_or_else(|| String::from("null")) };
        self.define_data(&loc, Key::str("origin"), Value::string(origin), ALL);
        let wv = Value::Obj(window.clone());
        for (k, v) in [
            ("document", docv),
            ("window", wv.clone()),
            ("self", wv.clone()),
            ("frames", wv.clone()),
            ("globalThis", wv.clone()),
            ("parent", parent_win),
            ("top", Value::Obj(self.global.clone())),
            ("frameElement", fe),
            ("name", Value::string(name)),
            ("length", Value::Num(0.0)),
            ("closed", Value::Bool(false)),
            ("opener", Value::Null),
            ("location", Value::Obj(loc)),
            ("customElements", Value::Obj(reg)),
            ("onload", Value::Null),
            ("onmessage", Value::Null),
        ] {
            self.define_data(&window, Key::str(k), v, ALL);
        }
        let pm = self.new_native_data("postMessage", 1, child_post_message, wv.clone(), false);
        self.define_data(&window, Key::str("postMessage"), Value::Obj(pm), HIDDEN);
        self.dom.child_windows.insert(doc, window.clone());
        self.dom.child_envs.insert(doc, env.clone());
        self.dom.frames.insert(el, Frame { doc, window: window.clone(), env, url: url.clone() });
        self.dom.frame_ready.insert(doc, "loading");
        self.refresh_frame_indices();
        self.dom.dirty = true;
        self.dom.version += 1;
        // custom elements, nested frames and scripts of the new document
        let prev_base = self.dom.frame_base.clone();
        if !url.starts_with("about:") {
            self.dom.frame_base = Some(url.clone());
        }
        self.ce_mark_tree(doc);
        self.frames_inserted(doc);
        let scripts: Vec<NodeId> = {
            let Ok(d) = self.dom() else { return };
            let mut out = Vec::new();
            let mut stack = vec![doc];
            while let Some(x) = stack.pop() {
                if d.nodes[x].tag() == Some("script") {
                    out.push(x);
                }
                stack.extend(d.nodes[x].children.iter().rev().copied().filter(|&c| d.nodes[c].kind != NodeKind::Fragment));
            }
            out
        };
        for s in scripts {
            let prev = self.parsing_html_scripts_sync;
            self.parsing_html_scripts_sync = true;
            let _ = self.maybe_run_script(s);
            self.parsing_html_scripts_sync = prev;
        }
        self.dom.frame_base = prev_base;
        if sync_load {
            let _ = self.frame_loaded(el, doc);
        } else {
            let f = self.new_native_data("", 0, frame_load_task, Value::Num(el as f64), false);
            self.timer_seq += 1;
            let id = self.timer_seq;
            self.timers.push(Timer { id, due: self.now, interval: None, callback: Value::Obj(f), args: Vec::new(), raf: false });
        }
    }

    /// The frame's document finished loading: DOMContentLoaded, window `load`, iframe `load`.
    fn frame_loaded(&mut self, el: NodeId, doc: NodeId) -> Res<()> {
        let Some(win) = self.dom.child_windows.get(&doc).cloned() else { return Ok(()) };
        self.dom.frame_ready.insert(doc, "interactive");
        let ev = self.make_event("DOMContentLoaded", "Event", true, false, &[]);
        let dv = self.wrap(doc);
        self.dispatch_event_obj(&dv, &ev)?;
        self.dom.frame_ready.insert(doc, "complete");
        let ev = self.make_event("load", "Event", false, false, &[]);
        self.dispatch_event_obj(&Value::Obj(win), &ev)?;
        if self.dom.frames.get(&el).is_some_and(|f| f.doc == doc) {
            let ev = self.make_event("load", "Event", false, false, &[]);
            let ev_v = self.wrap(el);
            self.dispatch_event_obj(&ev_v, &ev)?;
        }
        Ok(())
    }

    /// The window and document of the frame `el`, if it has a browsing context.
    pub fn frame_of(&self, el: NodeId) -> Option<(NodeId, Obj)> {
        self.dom.frames.get(&el).map(|f| (f.doc, f.window.clone()))
    }

    /// Run `f` with the window of `doc` as the global object (for its scripts).
    pub fn with_frame_global<R>(&mut self, doc: NodeId, f: impl FnOnce(&mut Interp) -> R) -> R {
        let (Some(win), Some(env)) = (self.dom.child_windows.get(&doc).cloned(), self.dom.child_envs.get(&doc).cloned()) else { return f(self) };
        let base = self.dom.frames.values().find(|f| f.doc == doc).map(|f| f.url.clone()).filter(|u| !u.starts_with("about:"));
        let cur = self.dom.frame_base.clone();
        let prev_base = core::mem::replace(&mut self.dom.frame_base, base.or(cur));
        let set_main = self.dom.main_global.is_none();
        if set_main {
            self.dom.main_global = Some(self.global.clone());
        }
        let g = core::mem::replace(&mut self.global, win);
        let e = core::mem::replace(&mut self.global_env, env);
        let r = f(self);
        self.global = g;
        self.global_env = e;
        if set_main {
            self.dom.main_global = None;
        }
        self.dom.frame_base = prev_base;
        r
    }

    /// The page's window, also while a child window's script runs.
    pub fn main_window(&self) -> Obj {
        self.dom.main_global.clone().unwrap_or_else(|| self.global.clone())
    }
}

fn frame_load_task(it: &mut Interp, c: &Call) -> Res {
    let Value::Num(el) = it.native_data(c) else { return Ok(Value::Undefined) };
    let el = el as usize;
    let Some(doc) = it.dom.frames.get(&el).map(|f| f.doc) else { return Ok(Value::Undefined) };
    it.frame_loaded(el, doc)?;
    Ok(Value::Undefined)
}

fn child_post_message(it: &mut Interp, c: &Call) -> Res {
    let target = it.native_data(c);
    let data = c.arg(0);
    let data = match it.get_str(&Value::Obj(it.global.clone()), "structuredClone") {
        Ok(sc) if sc.as_obj().is_some_and(|o| o.is_callable()) => it.call(&sc, Value::Undefined, &[data.clone()]).unwrap_or(data),
        _ => data,
    };
    let source = Value::Obj(it.global.clone());
    let pack = it.new_array(vec![target, data, source]);
    let f = it.new_native_data("", 0, |it, c| {
        let pack = it.native_data(c);
        let items = it.array_like_to_vec(&pack)?;
        let origin = super::url::Url::parse(&it.dom.base_url, None).map(|u| u.origin()).unwrap_or_default();
        let ev = it.make_event("message", "MessageEvent", false, false, &[("data", items[1].clone()), ("origin", Value::string(origin)), ("source", items[2].clone())]);
        it.dispatch_event_obj(&items[0], &ev)?;
        Ok(Value::Undefined)
    }, pack, false);
    it.timer_seq += 1;
    let id = it.timer_seq;
    it.timers.push(Timer { id, due: it.now, interval: None, callback: Value::Obj(f), args: Vec::new(), raf: false });
    Ok(Value::Undefined)
}

pub fn setup(it: &mut Interp) {
    for key in ["iframe", "frame"] {
        let Some(p) = it.protos().extra.get(key).cloned() else { continue };
        it.def_getter(&p, "contentWindow", |it, c| {
            let id = it.this_node(c)?;
            Ok(it.frame_of(id).map_or(Value::Null, |(_, w)| Value::Obj(w)))
        });
        it.def_getter(&p, "contentDocument", |it, c| {
            let id = it.this_node(c)?;
            Ok(match it.frame_of(id) {
                Some((d, _)) => it.wrap(d),
                None => Value::Null,
            })
        });
    }
}

#[allow(dead_code)]
fn unused(_: &Document) -> String {
    String::new().to_string()
}
