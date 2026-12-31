//! Custom elements (HTML "Custom elements"): `CustomElementRegistry` per window, definitions,
//! element creation and upgrades, the `HTMLElement` constructor, custom element reactions with
//! `[CEReactions]` element queues (flushed when a native DOM call returns), `:defined`,
//! `ElementInternals` (custom states, shadow root access, form-associated bits).
use super::{interp::*, value::*};
use crate::dom::{Document, NodeId, NodeKind};
use alloc::{
    collections::{BTreeMap, VecDeque},
    format,
    rc::Rc,
    string::{String, ToString},
    vec,
    vec::Vec,
};

pub struct CeDef {
    /// Registry id: the root of the document whose window owns the registry.
    pub registry: usize,
    pub name: String,
    pub local: String,
    pub ctor: Obj,
    pub observed: Vec<String>,
    pub connected: Option<Value>,
    pub disconnected: Option<Value>,
    pub adopted: Option<Value>,
    pub attr_changed: Option<Value>,
    pub connected_move: Option<Value>,
    pub form_associated: bool,
    pub form_associated_cb: Option<Value>,
    pub form_reset: Option<Value>,
    pub form_disabled: Option<Value>,
    pub form_state_restore: Option<Value>,
    pub disable_internals: bool,
    pub disable_shadow: bool,
    /// Elements being upgraded; `None` is the "already constructed" marker.
    pub construction_stack: Vec<Option<NodeId>>,
}

pub enum Reaction {
    Upgrade(usize),
    Callback(Value, Vec<Value>),
}

/// Custom element state of an element.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CeState {
    Undefined,
    Failed,
    Uncustomized,
    Precustomized,
    Custom,
}

#[derive(Default)]
pub struct CeData {
    pub defs: Vec<CeDef>,
    /// (state, definition index)
    pub state: BTreeMap<NodeId, (CeState, Option<usize>)>,
    /// `is` values of customized built-in elements.
    pub is_value: BTreeMap<NodeId, String>,
    pub queues: BTreeMap<NodeId, VecDeque<Reaction>>,
    /// The custom element reactions stack (one element queue per `[CEReactions]` call).
    pub stack: Vec<Vec<NodeId>>,
    pub backup: Vec<NodeId>,
    pub backup_queued: bool,
    /// Registry objects by registry id.
    pub registries: BTreeMap<usize, Obj>,
    /// Registries whose `define` is running.
    pub defining: Vec<usize>,
    /// `whenDefined` promises: (registry, name, promise).
    pub when_defined: Vec<(usize, String, Obj)>,
    /// Elements with attached internals → the ElementInternals object.
    pub internals: BTreeMap<NodeId, Obj>,
    /// Depth of native calls (reactions run when the outermost native call that queued them returns).
    pub native_depth: usize,
}

fn is_html_ns(tag: &str) -> bool {
    tag != "svg" && tag != "math" && !super::dom_setup::is_svg_tag_pub(tag)
}

fn is_constructor(o: &Obj) -> bool {
    match &o.borrow().class {
        Class::Function(Func::Closure(c)) => {
            let def = &c.def;
            c.is_class_ctor || !(def.is_arrow || def.is_async || def.is_generator || matches!(def.kind, super::ast::FnKind::Method | super::ast::FnKind::Getter | super::ast::FnKind::Setter))
        }
        Class::Function(Func::Native { ctor, .. }) => *ctor,
        Class::Function(Func::Bound { target, .. }) => is_constructor(target),
        Class::Proxy { target, .. } => is_constructor(target),
        _ => false,
    }
}

impl Interp {
    fn ce(&mut self) -> &mut CeData {
        &mut self.dom.ce
    }

    /// The registry (document root) of `doc_root`'s window, if the document has one.
    pub fn registry_of_doc(&mut self, doc_root: NodeId) -> Option<usize> {
        let main = self.doc()?.root;
        if doc_root == main || self.dom.child_windows.contains_key(&doc_root) {
            Some(doc_root)
        } else {
            None
        }
    }

    /// The node document of `n` (its tree's document, or the one that created it).
    pub fn node_document(&mut self, n: NodeId) -> NodeId {
        let Some(d) = self.doc() else { return 0 };
        let mut r = d.root_of(n);
        let mut guard = 0;
        while let Some(&h) = d.shadow_host.get(&r) {
            r = d.root_of(h);
            guard += 1;
            if guard > 1000 {
                break;
            }
        }
        if d.nodes[r].kind == NodeKind::Document {
            return r;
        }
        self.dom.owner.get(&r).copied().or_else(|| self.dom.owner.get(&n).copied()).unwrap_or(d.root)
    }

    fn lookup_def(&mut self, doc_root: NodeId, local: &str, is: Option<&str>) -> Option<usize> {
        if !is_html_ns(local) {
            return None;
        }
        let reg = self.registry_of_doc(doc_root)?;
        let defs = &self.dom.ce.defs;
        if let Some(i) = defs.iter().position(|d| d.registry == reg && d.name == local && d.local == local) {
            return Some(i);
        }
        let is = is?;
        defs.iter().position(|d| d.registry == reg && d.name == is && d.local == local)
    }

    pub fn ce_state(&self, n: NodeId) -> Option<CeState> {
        self.dom.ce.state.get(&n).map(|s| s.0)
    }

    fn set_state(&mut self, n: NodeId, st: CeState, def: Option<usize>) {
        self.dom.ce.state.insert(n, (st, def));
        if let Some(d) = self.doc() {
            if matches!(st, CeState::Undefined | CeState::Failed | CeState::Precustomized) {
                d.undefined.insert(n);
            } else {
                d.undefined.remove(&n);
            }
        }
    }

    fn is_value_of(&mut self, n: NodeId) -> Option<String> {
        self.dom.ce.is_value.get(&n).cloned()
    }

    /// Initial custom element state of an element created without a definition.
    pub fn ce_init_element(&mut self, n: NodeId, is: Option<&str>) {
        let Some(d) = self.doc() else { return };
        let Some(tag) = d.nodes[n].tag().map(String::from) else { return };
        if let Some(i) = is {
            self.dom.ce.is_value.insert(n, i.to_string());
        }
        if is_html_ns(&tag) && (super::shadow_dom::valid_custom_element_name(&tag) || is.is_some()) {
            self.set_state(n, CeState::Undefined, None);
        }
    }

    // ---- reactions ----------------------------------------------------------------------

    fn enqueue_element(&mut self, n: NodeId) {
        let ce = self.ce();
        if let Some(top) = ce.stack.last_mut() {
            top.push(n);
            return;
        }
        ce.backup.push(n);
        if !ce.backup_queued {
            ce.backup_queued = true;
            let f = self.new_native_data("", 0, process_backup, Value::Undefined, false);
            self.microtasks.push_back(Job::Call(Value::Obj(f), Value::Undefined, Vec::new()));
        }
    }

    fn enqueue_upgrade(&mut self, n: NodeId, def: usize) {
        self.ce().queues.entry(n).or_default().push_back(Reaction::Upgrade(def));
        self.enqueue_element(n);
    }

    /// Enqueue a lifecycle callback (by name) for a custom element.
    pub fn enqueue_callback(&mut self, n: NodeId, name: &str, args: Vec<Value>) {
        let Some(&(st, Some(def))) = self.dom.ce.state.get(&n) else { return };
        if st != CeState::Custom && !(st == CeState::Failed || st == CeState::Precustomized) {
            return;
        }
        let d = &self.dom.ce.defs[def];
        let cb = match name {
            "connectedCallback" => d.connected.clone(),
            "disconnectedCallback" => d.disconnected.clone(),
            "adoptedCallback" => d.adopted.clone(),
            "connectedMoveCallback" => d.connected_move.clone(),
            "attributeChangedCallback" => {
                let attr = args.first().map(|v| match v {
                    Value::Str(s) => s.to_string(),
                    _ => String::new(),
                });
                if !attr.is_some_and(|a| d.observed.iter().any(|o| *o == a)) {
                    return;
                }
                d.attr_changed.clone()
            }
            "formAssociatedCallback" => d.form_associated_cb.clone(),
            "formResetCallback" => d.form_reset.clone(),
            "formDisabledCallback" => d.form_disabled.clone(),
            "formStateRestoreCallback" => d.form_state_restore.clone(),
            _ => None,
        };
        let Some(cb) = cb else { return };
        self.ce().queues.entry(n).or_default().push_back(Reaction::Callback(cb, args));
        self.enqueue_element(n);
    }

    fn invoke_queue(&mut self, queue: Vec<NodeId>) {
        for n in queue {
            loop {
                let r = self.ce().queues.get_mut(&n).and_then(|q| q.pop_front());
                let Some(r) = r else { break };
                match r {
                    Reaction::Upgrade(def) => {
                        if let Err(Ctl::Throw(e)) = self.upgrade(n, def) {
                            self.report_exception(&e);
                        }
                    }
                    Reaction::Callback(cb, args) => {
                        let w = self.wrap(n);
                        if let Err(Ctl::Throw(e)) = self.call(&cb, w, &args) {
                            self.report_exception(&e);
                        }
                    }
                }
            }
            self.ce().queues.remove(&n);
        }
    }

    /// `[CEReactions]` entry: called before every native call while definitions exist.
    pub fn ce_enter(&mut self) {
        self.dom.ce.stack.push(Vec::new());
    }

    /// `[CEReactions]` exit: run the reactions the call queued.
    pub fn ce_leave(&mut self) {
        let Some(q) = self.dom.ce.stack.pop() else { return };
        if !q.is_empty() {
            self.invoke_queue(q);
        }
    }

    // ---- upgrade ------------------------------------------------------------------------

    fn upgrade(&mut self, n: NodeId, def: usize) -> Res<()> {
        let st = self.ce_state(n);
        if !matches!(st, None | Some(CeState::Undefined) | Some(CeState::Uncustomized)) {
            return Ok(());
        }
        self.set_state(n, CeState::Failed, Some(def));
        // attributes, then connectedCallback
        let attrs: Vec<(String, String)> = match self.doc().map(|d| d.nodes[n].kind.clone()) {
            Some(NodeKind::Element { attributes, .. }) => attributes,
            _ => Vec::new(),
        };
        for (k, v) in attrs {
            self.enqueue_callback(n, "attributeChangedCallback", vec![Value::string(k), Value::Null, Value::string(v), Value::Null]);
        }
        if self.dom().is_ok_and(|d| d.is_connected(n)) {
            self.enqueue_callback(n, "connectedCallback", Vec::new());
        }
        self.ce().defs[def].construction_stack.push(Some(n));
        let ctor = self.dom.ce.defs[def].ctor.clone();
        let res = (|| -> Res<()> {
            if self.dom.ce.defs[def].disable_shadow && self.dom()?.shadow_roots.contains_key(&n) {
                return Err(self.error_ctl("NotSupportedError", "The element already has a shadow root but its definition disables shadow."));
            }
            self.set_state(n, CeState::Precustomized, Some(def));
            let r = self.construct(&Value::Obj(ctor), &[], None)?;
            let w = self.wrap(n);
            let same = matches!((&r, &w), (Value::Obj(a), Value::Obj(b)) if a.ptr_eq(b));
            if !same {
                return self.type_error("The result of constructing a custom element must be the element being upgraded.");
            }
            Ok(())
        })();
        self.ce().defs[def].construction_stack.pop();
        if let Err(e) = res {
            self.set_state(n, CeState::Failed, None);
            self.ce().queues.remove(&n);
            return Err(e);
        }
        self.set_state(n, CeState::Custom, Some(def));
        Ok(())
    }

    fn try_upgrade(&mut self, n: NodeId) {
        let Some(d) = self.doc() else { return };
        let Some(tag) = d.nodes[n].tag().map(String::from) else { return };
        if !matches!(self.ce_state(n), Some(CeState::Undefined)) {
            return;
        }
        let doc = self.node_document(n);
        let is = self.is_value_of(n).or_else(|| self.doc().and_then(|d| d.nodes[n].attribute("is").map(String::from)));
        if let Some(def) = self.lookup_def(doc, &tag, is.as_deref()) {
            self.enqueue_upgrade(n, def);
        }
    }

    /// Shadow-including inclusive descendants of `n` in shadow-including tree order.
    pub fn shadow_including_descendants(&mut self, n: NodeId) -> Vec<NodeId> {
        let Some(d) = self.doc() else { return Vec::new() };
        let mut out = Vec::new();
        let mut stack = vec![n];
        while let Some(x) = stack.pop() {
            out.push(x);
            for &c in d.nodes[x].children.iter().rev() {
                if d.nodes[c].kind != NodeKind::Fragment {
                    stack.push(c);
                }
            }
            if let Some(&sr) = d.shadow_roots.get(&x) {
                stack.extend(d.nodes[sr].children.iter().rev().copied());
            }
        }
        out
    }

    fn has_ce_work(&self) -> bool {
        !self.dom.ce.defs.is_empty() || !self.dom.ce.state.is_empty()
    }

    /// Insertion steps: connected custom elements get `connectedCallback`, others try to upgrade.
    pub fn ce_inserted(&mut self, n: NodeId) {
        if !self.dom().is_ok_and(|d| d.is_connected(n)) {
            return;
        }
        self.ce_mark_tree(n);
        if !self.has_ce_work() {
            return;
        }
        for x in self.shadow_including_descendants(n) {
            match self.ce_state(x) {
                Some(CeState::Custom) => self.enqueue_callback(x, "connectedCallback", Vec::new()),
                Some(CeState::Undefined) => self.try_upgrade(x),
                _ => {}
            }
        }
    }

    /// Removal steps for a node that was connected.
    pub fn ce_removed(&mut self, n: NodeId) {
        if !self.has_ce_work() {
            return;
        }
        for x in self.shadow_including_descendants(n) {
            if self.ce_state(x) == Some(CeState::Custom) {
                self.enqueue_callback(x, "disconnectedCallback", Vec::new());
            }
        }
    }

    /// Adopting steps: `adoptedCallback(oldDocument, newDocument)`.
    pub fn ce_adopted(&mut self, n: NodeId, old_doc: NodeId, new_doc: NodeId) {
        if !self.has_ce_work() {
            return;
        }
        for x in self.shadow_including_descendants(n) {
            if self.ce_state(x) == Some(CeState::Custom) {
                let o = self.wrap(old_doc);
                let nw = self.wrap(new_doc);
                self.enqueue_callback(x, "adoptedCallback", vec![o, nw]);
            }
        }
    }

    /// An attribute of `n` changed (`old`/`new` None when absent).
    pub fn ce_attr_changed(&mut self, n: NodeId, name: &str, old: Option<String>, new: Option<String>) {
        if self.dom.ce.state.is_empty() || self.ce_state(n) != Some(CeState::Custom) {
            return;
        }
        self.enqueue_callback(n, "attributeChangedCallback", vec![Value::str(name), old.map_or(Value::Null, Value::string), new.map_or(Value::Null, Value::string), Value::Null]);
    }

    /// After cloning: the copies are new elements ("create an element" without the sync flag).
    pub fn ce_cloned(&mut self, src: NodeId, copy: NodeId) {
        if !self.has_ce_work() {
            return;
        }
        let a = self.shadow_including_descendants(src);
        let b = self.shadow_including_descendants(copy);
        let doc = self.node_document(copy);
        for (s, c) in a.into_iter().zip(b) {
            let Some(tag) = self.doc().and_then(|d| d.nodes[c].tag().map(String::from)) else { continue };
            let is = self.is_value_of(s);
            if let Some(i) = &is {
                self.dom.ce.is_value.insert(c, i.clone());
            }
            match self.lookup_def(doc, &tag, is.as_deref()) {
                Some(def) => {
                    self.set_state(c, CeState::Undefined, None);
                    self.enqueue_upgrade(c, def);
                }
                None => self.ce_init_element(c, is.as_deref()),
            }
        }
    }

    /// "Create an element" for `document.createElement` (synchronous custom elements flag set).
    pub fn ce_create_element(&mut self, doc_root: NodeId, local: &str, is: Option<&str>) -> Res<NodeId> {
        let def = self.lookup_def(doc_root, local, is);
        let main = self.dom()?.root;
        let record_owner = |it: &mut Interp, id: NodeId| {
            if doc_root != main {
                it.dom.owner.insert(id, doc_root);
            }
        };
        match def {
            Some(di) if self.dom.ce.defs[di].name != self.dom.ce.defs[di].local => {
                let id = self.dom()?.create_element(local);
                record_owner(self, id);
                let name = self.dom.ce.defs[di].name.clone();
                self.dom.ce.is_value.insert(id, name);
                self.set_state(id, CeState::Undefined, None);
                if let Err(Ctl::Throw(e)) = self.upgrade(id, di) {
                    self.report_exception(&e);
                }
                Ok(id)
            }
            Some(di) => {
                let ctor = self.dom.ce.defs[di].ctor.clone();
                let r = self.construct(&Value::Obj(ctor), &[], None);
                let checked = match r {
                    Ok(v) => self.check_constructed(&v, doc_root, local),
                    Err(e) => Err(e),
                };
                match checked {
                    Ok(id) => Ok(id),
                    Err(Ctl::Throw(e)) => {
                        self.report_exception(&e);
                        let id = self.dom()?.create_element(local);
                        record_owner(self, id);
                        self.set_state(id, CeState::Failed, None);
                        let w = self.wrap(id);
                        if let (Value::Obj(o), Some(p)) = (&w, self.protos().extra.get("HTMLUnknownElement").cloned()) {
                            o.borrow_mut().proto = Some(p);
                        }
                        Ok(id)
                    }
                    Err(e) => Err(e),
                }
            }
            None => {
                let id = self.dom()?.create_element(local);
                record_owner(self, id);
                self.ce_init_element(id, is);
                Ok(id)
            }
        }
    }

    fn check_constructed(&mut self, v: &Value, doc_root: NodeId, local: &str) -> Res<NodeId> {
        let id = match v {
            Value::Obj(o) => match o.borrow().class {
                Class::Node(id) => Some(id),
                _ => None,
            },
            _ => None,
        };
        let Some(id) = id else { return self.type_error("The result of constructing a custom element must be an HTMLElement.") };
        let d = self.dom()?;
        let bad = match &d.nodes[id].kind {
            NodeKind::Element { attributes, tag } => !attributes.is_empty() || tag != local,
            _ => true,
        } || !d.nodes[id].children.is_empty()
            || d.nodes[id].parent.is_some();
        if bad || self.node_document(id) != doc_root {
            return Err(self.error_ctl("NotSupportedError", "The result of constructing a custom element must be a new, empty element."));
        }
        Ok(id)
    }

    /// Move `n`'s subtree to `new_doc` (owner table) and queue `adoptedCallback`s.
    pub fn adopt_into(&mut self, n: NodeId, old_doc: NodeId, new_doc: NodeId) {
        let main = self.doc().map(|d| d.root).unwrap_or(0);
        for x in self.shadow_including_descendants(n) {
            if new_doc == main {
                self.dom.owner.remove(&x);
            } else {
                self.dom.owner.insert(x, new_doc);
            }
        }
        self.ce_adopted(n, old_doc, new_doc);
    }

    /// Parser-created and pre-existing elements: mark undefined custom elements (`:defined`).
    pub fn ce_mark_tree(&mut self, root: NodeId) {
        let Some(d) = self.doc() else { return };
        let mut stack = vec![root];
        let mut found = Vec::new();
        while let Some(x) = stack.pop() {
            if let Some(t) = d.nodes[x].tag()
                && !self.dom.ce.state.contains_key(&x)
                && is_html_ns(t)
                && (super::shadow_dom::valid_custom_element_name(t) || d.nodes[x].attribute("is").is_some())
            {
                found.push(x);
            }
            stack.extend(d.nodes[x].children.iter().copied());
            if let Some(&sr) = d.shadow_roots.get(&x) {
                stack.push(sr);
            }
        }
        for x in found {
            let is = self.doc().and_then(|d| d.nodes[x].attribute("is").map(String::from));
            self.ce_init_element(x, is.as_deref());
        }
    }
}

impl Interp {
    /// HTML "report the exception": `window.onerror(message, source, line, column, error)`, then an
    /// `error` event at the window; logged when nothing handled it.
    pub fn report_exception(&mut self, e: &Value) {
        let msg = self.error_text(e);
        let win = self.main_window();
        let w = Value::Obj(win.clone());
        let filename = Value::string(self.dom.base_url.clone());
        let mut handled = false;
        if let Ok(h) = self.get_str(&w, "onerror")
            && h.as_obj().is_some_and(|o| o.is_callable())
        {
            let args = [Value::string(alloc::format!("Uncaught {msg}")), filename.clone(), Value::Num(0.0), Value::Num(0.0), e.clone()];
            match self.call(&h, w.clone(), &args) {
                Ok(Value::Bool(true)) => handled = true,
                Ok(_) => {}
                Err(Ctl::Throw(e2)) => self.report_error(&e2),
                Err(_) => {}
            }
        }
        let ev = self.make_event("error", "ErrorEvent", false, true, &[("message", Value::string(msg)), ("filename", filename), ("lineno", Value::Num(0.0)), ("colno", Value::Num(0.0)), ("error", e.clone())]);
        self.define_data(&ev, Key::str("__noHandler"), Value::Bool(true), HIDDEN);
        if let Ok(false) = self.dispatch_event_obj(&w, &ev) {
            handled = true;
        }
        if !handled {
            self.report_error(e);
        }
    }
}

fn process_backup(it: &mut Interp, _c: &Call) -> Res {
    it.dom.ce.backup_queued = false;
    let q = core::mem::take(&mut it.dom.ce.backup);
    it.invoke_queue(q);
    Ok(Value::Undefined)
}

// ---------------------------------------------------------------------------
// HTMLElement constructor
// ---------------------------------------------------------------------------

/// `[HTMLConstructor]` steps for `HTMLElement` and the element interfaces customized built-ins extend.
pub fn html_constructor(it: &mut Interp, c: &Call) -> Res {
    let Some(nt) = c.new_target.clone() else { return it.type_error("Failed to construct 'HTMLElement': Please use the 'new' operator, this DOM object constructor cannot be called as a function.") };
    if nt.ptr_eq(c.callee) {
        return it.type_error("Illegal constructor");
    }
    let Some(di) = it.dom.ce.defs.iter().position(|d| d.ctor.ptr_eq(&nt)) else {
        return it.type_error("Illegal constructor");
    };
    let (name, local, registry) = {
        let d = &it.dom.ce.defs[di];
        (d.name.clone(), d.local.clone(), d.registry)
    };
    // the active function must be the interface of the definition's local name
    let callee_proto = it.get_str(&Value::Obj(c.callee.clone()), "prototype")?;
    let want = if name == local { it.protos().html_element.clone() } else { it.proto_for_tag(&local) };
    if !matches!(&callee_proto, Value::Obj(p) if p.ptr_eq(&want)) {
        return it.type_error("Illegal constructor");
    }
    let proto = match it.get_str(&Value::Obj(nt.clone()), "prototype")? {
        Value::Obj(p) => p,
        _ => it.proto_for_tag(&local),
    };
    let top = it.dom.ce.defs[di].construction_stack.last().copied();
    let id = match top {
        None => {
            let id = it.dom()?.create_element(&local);
            let main = it.dom()?.root;
            if registry != main {
                it.dom.owner.insert(id, registry);
            }
            if name != local {
                it.dom.ce.is_value.insert(id, name.clone());
            }
            it.set_state(id, CeState::Custom, Some(di));
            id
        }
        Some(None) => return Err(it.error_ctl("TypeError", "This instance is already constructed")),
        Some(Some(id)) => {
            if let Some(last) = it.dom.ce.defs[di].construction_stack.last_mut() {
                *last = None;
            }
            id
        }
    };
    let w = it.wrap(id);
    if let Value::Obj(o) = &w {
        o.borrow_mut().proto = Some(proto);
    }
    Ok(w)
}

// ---------------------------------------------------------------------------
// CustomElementRegistry
// ---------------------------------------------------------------------------

fn this_registry(it: &mut Interp, c: &Call) -> Res<usize> {
    if let Value::Obj(o) = &c.this {
        for (&id, r) in it.dom.ce.registries.iter() {
            if r.ptr_eq(o) {
                return Ok(id);
            }
        }
    }
    it.type_error("Illegal invocation: not a CustomElementRegistry")
}

fn get_callback(it: &mut Interp, proto: &Value, name: &str) -> Res<Option<Value>> {
    let v = it.get_str(proto, name)?;
    if v.is_undefined() {
        return Ok(None);
    }
    if !v.as_obj().is_some_and(|o| o.is_callable()) {
        return it.type_error(&format!("Failed to execute 'define' on 'CustomElementRegistry': The '{name}' property of the prototype is not a function."));
    }
    Ok(Some(v))
}

fn string_sequence(it: &mut Interp, v: &Value, what: &str) -> Res<Vec<String>> {
    if v.is_undefined() {
        return Ok(Vec::new());
    }
    if !matches!(v, Value::Obj(_)) {
        return it.type_error(&format!("Failed to execute 'define' on 'CustomElementRegistry': {what} is not iterable."));
    }
    let items = it.iter_to_vec(v)?;
    let mut out = Vec::new();
    for i in items {
        out.push(it.to_str(&i)?.to_string());
    }
    Ok(out)
}

fn define(it: &mut Interp, c: &Call) -> Res {
    // the first definition turns the [CEReactions] hook on only after this call started
    let own = it.dom.ce.stack.is_empty();
    if own {
        it.ce_enter();
    }
    let r = define_inner(it, c);
    if own {
        it.ce_leave();
    }
    r
}

fn define_inner(it: &mut Interp, c: &Call) -> Res {
    let reg = this_registry(it, c)?;
    let name = it.arg_str(c, 0)?.to_string();
    let ctor_v = c.arg(1);
    let ctor = match &ctor_v {
        Value::Obj(o) if is_constructor(o) => o.clone(),
        _ => return it.type_error("Failed to execute 'define' on 'CustomElementRegistry': The provided callback is not a constructor."),
    };
    if !super::shadow_dom::valid_custom_element_name(&name) {
        return Err(it.error_ctl("DOM:SyntaxError", &format!("Failed to execute 'define' on 'CustomElementRegistry': \"{name}\" is not a valid custom element name")));
    }
    if it.dom.ce.defs.iter().any(|d| d.registry == reg && d.name == name) {
        return Err(it.error_ctl("NotSupportedError", &format!("Failed to execute 'define' on 'CustomElementRegistry': the name \"{name}\" has already been used with this registry")));
    }
    if it.dom.ce.defs.iter().any(|d| d.registry == reg && d.ctor.ptr_eq(&ctor)) {
        return Err(it.error_ctl("NotSupportedError", "Failed to execute 'define' on 'CustomElementRegistry': this constructor has already been used with this registry"));
    }
    let mut local = name.clone();
    let options = c.arg(2);
    if matches!(options, Value::Obj(_)) {
        let ext = it.get_str(&options, "extends")?;
        if !ext.is_undefined() {
            let ext = it.to_str(&ext)?.to_string();
            if super::shadow_dom::valid_custom_element_name(&ext) {
                return Err(it.error_ctl("NotSupportedError", "Failed to execute 'define' on 'CustomElementRegistry': \"extends\" cannot be a custom element name"));
            }
            if !known_html_element(it, &ext) {
                return Err(it.error_ctl("NotSupportedError", &format!("Failed to execute 'define' on 'CustomElementRegistry': \"{ext}\" is not a valid built-in element name")));
            }
            local = ext;
        }
    } else if !options.is_nullish() {
        return it.type_error("Failed to execute 'define' on 'CustomElementRegistry': parameter 3 is not of type 'ElementDefinitionOptions'.");
    }
    if it.dom.ce.defining.contains(&reg) {
        return Err(it.error_ctl("NotSupportedError", "Failed to execute 'define' on 'CustomElementRegistry': this registry is already defining an element"));
    }
    it.dom.ce.defining.push(reg);
    let collected = (|| -> Res<CeDef> {
        let proto = it.get_str(&ctor_v, "prototype")?;
        if !matches!(proto, Value::Obj(_)) {
            return it.type_error("Failed to execute 'define' on 'CustomElementRegistry': The prototype of the constructor is not an object.");
        }
        let connected = get_callback(it, &proto, "connectedCallback")?;
        let disconnected = get_callback(it, &proto, "disconnectedCallback")?;
        let adopted = get_callback(it, &proto, "adoptedCallback")?;
        let attr_changed = get_callback(it, &proto, "attributeChangedCallback")?;
        let connected_move = None;
        let mut observed = Vec::new();
        if attr_changed.is_some() {
            let o = it.get_str(&ctor_v, "observedAttributes")?;
            observed = string_sequence(it, &o, "observedAttributes")?;
        }
        let df = it.get_str(&ctor_v, "disabledFeatures")?;
        let disabled = string_sequence(it, &df, "disabledFeatures")?;
        let form_associated = it.get_str(&ctor_v, "formAssociated")?.truthy();
        let (mut fa, mut fr, mut fd, mut fs) = (None, None, None, None);
        if form_associated {
            fa = get_callback(it, &proto, "formAssociatedCallback")?;
            fr = get_callback(it, &proto, "formResetCallback")?;
            fd = get_callback(it, &proto, "formDisabledCallback")?;
            fs = get_callback(it, &proto, "formStateRestoreCallback")?;
        }
        Ok(CeDef {
            registry: reg,
            name: name.clone(),
            local: local.clone(),
            ctor: ctor.clone(),
            observed,
            connected,
            disconnected,
            adopted,
            attr_changed,
            connected_move,
            form_associated,
            form_associated_cb: fa,
            form_reset: fr,
            form_disabled: fd,
            form_state_restore: fs,
            disable_internals: disabled.iter().any(|f| f == "internals"),
            disable_shadow: disabled.iter().any(|f| f == "shadow"),
            construction_stack: Vec::new(),
        })
    })();
    it.dom.ce.defining.retain(|&r| r != reg);
    let def = collected?;
    if def.disable_shadow {
        it.dom.ce_disabled_shadow.push(name.clone());
    }
    it.dom.ce.defs.push(def);
    let di = it.dom.ce.defs.len() - 1;
    // upgrade candidates in the registry's document, shadow-including tree order
    let doc = reg;
    let all = it.shadow_including_descendants(doc);
    for x in all {
        let Some(tag) = it.doc().and_then(|d| d.nodes[x].tag().map(String::from)) else { continue };
        if tag != local {
            continue;
        }
        if !it.dom.ce.state.contains_key(&x) {
            let is = it.doc().and_then(|d| d.nodes[x].attribute("is").map(String::from));
            it.ce_init_element(x, is.as_deref());
        }
        if it.ce_state(x) != Some(CeState::Undefined) {
            continue;
        }
        if name != local {
            let is = it.is_value_of(x).or_else(|| it.doc().and_then(|d| d.nodes[x].attribute("is").map(String::from)));
            if is.as_deref() != Some(name.as_str()) {
                continue;
            }
        }
        it.enqueue_upgrade(x, di);
    }
    // whenDefined
    let mut waiting = Vec::new();
    it.dom.ce.when_defined.retain(|(r, n, p)| {
        if *r == reg && *n == name {
            waiting.push(p.clone());
            false
        } else {
            true
        }
    });
    for p in waiting {
        it.resolve_promise(&p, Value::Obj(ctor.clone()))?;
    }
    Ok(Value::Undefined)
}

fn known_html_element(it: &mut Interp, tag: &str) -> bool {
    const KNOWN: &[&str] = &[
        "a", "abbr", "address", "area", "article", "aside", "audio", "b", "base", "bdi", "bdo", "blockquote", "body", "br", "button", "canvas", "caption", "cite", "code", "col", "colgroup", "data", "datalist", "dd", "del", "details", "dfn", "dialog", "div", "dl", "dt", "em", "embed", "fieldset", "figcaption", "figure", "footer", "form", "h1", "h2", "h3", "h4", "h5", "h6", "head", "header", "hgroup", "hr", "html", "i", "iframe", "img", "input", "ins", "kbd", "label", "legend", "li", "link", "main", "map", "mark", "menu", "meta", "meter", "nav", "noscript", "object", "ol", "optgroup", "option", "output", "p", "picture", "pre", "progress", "q", "rp", "rt", "ruby", "s", "samp", "script", "search", "section", "select", "slot", "small", "source", "span", "strong", "style", "sub", "summary", "sup", "table", "tbody", "td", "template", "textarea", "tfoot", "th", "thead", "time", "title", "tr", "track", "u", "ul", "var", "video", "wbr", "center", "acronym", "basefont", "big", "blink", "font", "frame", "frameset", "marquee", "nobr", "noembed", "noframes", "plaintext", "rb", "rtc", "strike", "tt", "xmp", "listing", "dir", "applet", "bgsound", "isindex", "keygen", "menuitem", "multicol", "nextid", "spacer", "image",
    ];
    let _ = it;
    KNOWN.contains(&tag) && !matches!(tag, "applet" | "bgsound" | "blink" | "isindex" | "keygen" | "multicol" | "nextid" | "spacer" | "image")
}

fn upgrade_method(it: &mut Interp, c: &Call) -> Res {
    let root = it.node_id(&c.arg(0))?;
    for x in it.shadow_including_descendants(root) {
        if it.doc().is_some_and(|d| matches!(d.nodes[x].kind, NodeKind::Element { .. })) {
            if !it.dom.ce.state.contains_key(&x) {
                let is = it.doc().and_then(|d| d.nodes[x].attribute("is").map(String::from));
                it.ce_init_element(x, is.as_deref());
            }
            it.try_upgrade(x);
        }
    }
    Ok(Value::Undefined)
}

/// Create the registry object for the window of `doc_root`.
pub fn make_registry(it: &mut Interp, doc_root: NodeId) -> Obj {
    let proto = it.protos().extra.get("customelementregistry").cloned().unwrap_or_else(|| it.protos().object.clone());
    let o = it.alloc(Object::new(Some(proto), Class::Plain));
    it.dom.ce.registries.insert(doc_root, o.clone());
    o
}

pub fn setup(it: &mut Interp) {
    let proto = it.new_object();
    fn illegal(it: &mut Interp, _c: &Call) -> Res {
        it.type_error("Illegal constructor")
    }
    it.make_ctor("CustomElementRegistry", 0, illegal, &proto);
    let tag = Key::Y(it.wk().to_string_tag.0.id);
    it.define_data(&proto, tag, Value::str("CustomElementRegistry"), CONFIGURABLE);
    it.protos.as_mut().unwrap().extra.insert("customelementregistry", proto.clone());
    it.def_method(&proto, "define", 2, define);
    it.def_method(&proto, "get", 1, |it, c| {
        let reg = this_registry(it, c)?;
        let name = it.arg_str(c, 0)?.to_string();
        Ok(it.dom.ce.defs.iter().find(|d| d.registry == reg && d.name == name).map_or(Value::Undefined, |d| Value::Obj(d.ctor.clone())))
    });
    it.def_method(&proto, "getName", 1, |it, c| {
        let reg = this_registry(it, c)?;
        let Value::Obj(f) = c.arg(0) else { return it.type_error("Failed to execute 'getName' on 'CustomElementRegistry': parameter 1 is not of type 'Function'.") };
        if !f.is_callable() {
            return it.type_error("Failed to execute 'getName' on 'CustomElementRegistry': parameter 1 is not of type 'Function'.");
        }
        Ok(it.dom.ce.defs.iter().find(|d| d.registry == reg && d.ctor.ptr_eq(&f)).map_or(Value::Null, |d| Value::string(d.name.clone())))
    });
    it.def_method(&proto, "whenDefined", 1, |it, c| {
        let reg = this_registry(it, c)?;
        let name = it.arg_str(c, 0)?.to_string();
        if !super::shadow_dom::valid_custom_element_name(&name) {
            let p = it.new_promise();
            let e = it.make_error("DOM:SyntaxError", &format!("Failed to execute 'whenDefined' on 'CustomElementRegistry': \"{name}\" is not a valid custom element name"));
            it.reject_promise(&p, e);
            return Ok(Value::Obj(p));
        }
        if let Some(ctor) = it.dom.ce.defs.iter().find(|d| d.registry == reg && d.name == name).map(|d| d.ctor.clone()) {
            return Ok(Value::Obj(it.promise_resolved(Value::Obj(ctor))?));
        }
        if let Some(p) = it.dom.ce.when_defined.iter().find(|(r, n, _)| *r == reg && *n == name).map(|e| e.2.clone()) {
            return Ok(Value::Obj(p));
        }
        let p = it.new_promise();
        it.dom.ce.when_defined.push((reg, name, p.clone()));
        Ok(Value::Obj(p))
    });
    it.def_method(&proto, "upgrade", 1, upgrade_method);
    let main = it.doc().map(|d| d.root).unwrap_or(0);
    let reg = make_registry(it, main);
    let g = it.global.clone();
    it.define_accessor_part(&g, Key::str("customElements"), None, true, CONFIGURABLE);
    let getter = it.new_native_data("get customElements", 0, |it, c| {
        // each window object has its own registry (child windows carry theirs as own data)
        let _ = c;
        let main = it.doc().map(|d| d.root).unwrap_or(0);
        Ok(it.dom.ce.registries.get(&main).map_or(Value::Undefined, |r| Value::Obj(r.clone())))
    }, Value::Undefined, false);
    let _ = reg;
    it.define_accessor_part(&g, Key::str("customElements"), Some(getter), true, CONFIGURABLE);

    // ElementInternals and attachInternals
    let he = it.protos().html_element.clone();
    let ip = it.new_object();
    it.make_ctor("ElementInternals", 0, illegal, &ip);
    let tag = Key::Y(it.wk().to_string_tag.0.id);
    it.define_data(&ip, tag, Value::str("ElementInternals"), CONFIGURABLE);
    it.protos.as_mut().unwrap().extra.insert("elementinternals", ip.clone());
    it.def_method(&he, "attachInternals", 0, |it, c| {
        let id = it.this_node(c)?;
        if it.dom.ce.is_value.contains_key(&id) {
            return Err(it.error_ctl("NotSupportedError", "Failed to execute 'attachInternals' on 'HTMLElement': Unable to attach ElementInternals to a customized built-in element."));
        }
        let tag = it.tag_name(id);
        let doc = it.node_document(id);
        let Some(di) = it.lookup_def(doc, &tag, None) else {
            return Err(it.error_ctl("NotSupportedError", "Failed to execute 'attachInternals' on 'HTMLElement': Unable to attach ElementInternals to non-custom elements."));
        };
        if it.dom.ce.defs[di].disable_internals {
            return Err(it.error_ctl("NotSupportedError", "Failed to execute 'attachInternals' on 'HTMLElement': ElementInternals is disabled by disabledFeature static field."));
        }
        if it.dom.ce.internals.contains_key(&id) {
            return Err(it.error_ctl("NotSupportedError", "Failed to execute 'attachInternals' on 'HTMLElement': ElementInternals for the specified element was already attached."));
        }
        if !matches!(it.ce_state(id), Some(CeState::Precustomized) | Some(CeState::Custom)) {
            return Err(it.error_ctl("NotSupportedError", "Failed to execute 'attachInternals' on 'HTMLElement': The attachInternals() function cannot be called prior to the execution of the custom element constructor."));
        }
        let proto = it.protos().extra.get("elementinternals").cloned().unwrap();
        let o = it.alloc(Object::new(Some(proto), Class::Plain));
        let w = it.wrap(id);
        it.define_data(&o, Key::str("__target"), w, HIDDEN);
        let fa = it.dom.ce.defs[di].form_associated;
        it.define_data(&o, Key::str("__formAssociated"), Value::Bool(fa), HIDDEN);
        it.dom.ce.internals.insert(id, o.clone());
        Ok(Value::Obj(o))
    });
    it.def_getter(&ip, "shadowRoot", |it, c| {
        let t = it.get_str(&c.this, "__target")?;
        let id = it.node_id(&t)?;
        let d = it.dom()?;
        let Some(&sr) = d.shadow_roots.get(&id) else { return Ok(Value::Null) };
        Ok(it.wrap(sr))
    });
    let states_getter = it.new_native_data("get states", 0, |it, c| {
        let existing = it.get_str(&c.this, "__states")?;
        if !existing.is_undefined() {
            return Ok(existing);
        }
        let t = it.get_str(&c.this, "__target")?;
        let g = Value::Obj(it.global.clone());
        let mk = it.get_str(&g, "__makeStateSet")?;
        let set = it.call(&mk, Value::Undefined, &[t])?;
        if let Value::Obj(o) = &c.this {
            it.define_data(o, Key::str("__states"), set.clone(), HIDDEN);
        }
        Ok(set)
    }, Value::Undefined, false);
    it.define_accessor_part(&ip, Key::str("states"), Some(states_getter), true, CONFIGURABLE);
    let g = it.global.clone();
    let f = it.new_native("__setCustomStates", 2, |it, c| {
        let id = it.node_id(&c.arg(0))?;
        let list = it.array_like_to_vec(&c.arg(1))?;
        let mut names = Vec::new();
        for v in list {
            names.push(it.to_str(&v)?.to_string());
        }
        let d = it.dom()?;
        if names.is_empty() {
            d.custom_states.remove(&id);
        } else {
            d.custom_states.insert(id, names);
        }
        it.dom.dirty = true;
        it.dom.version += 1;
        Ok(Value::Undefined)
    });
    it.define_data(&g, Key::str("__setCustomStates"), Value::Obj(f), HIDDEN);
    // `new Document()`: an empty document of its own
    let dp = it.protos().document.clone();
    let dc = it.make_ctor("Document", 0, |it, c| {
        if c.new_target.is_none() {
            return it.type_error("Failed to construct 'Document': Please use the 'new' operator.");
        }
        let id = it.dom()?.push(NodeKind::Document, None);
        Ok(it.wrap(id))
    }, &dp);
    it.def_method(&dc, "parseHTMLUnsafe", 1, |it, c| {
        let src = it.arg_str(c, 0)?.to_string();
        let parsed = crate::html::parse(&src);
        let d = it.dom()?;
        let doc = d.push(NodeKind::Document, None);
        super::iframe::copy_parsed(d, &parsed, parsed.root, doc);
        Ok(it.wrap(doc))
    });
    let g = it.global.clone();
    let f = it.new_native("__emptyDocument", 0, |it, _| {
        let id = it.dom()?.push(NodeKind::Document, None);
        Ok(it.wrap(id))
    });
    it.define_data(&g, Key::str("__emptyDocument"), Value::Obj(f), HIDDEN);
    let _ = Rc::<str>::from("");
}

/// JS part: `CustomStateSet` and the ARIA / form members of `ElementInternals`.
pub const CE_PRELUDE: &str = r#"
(function (G) {
  const IP = G.ElementInternals && G.ElementInternals.prototype;
  if (!IP) return;
  class CustomStateSet {
    constructor(el) { Object.defineProperty(this, '__el', { value: el }); Object.defineProperty(this, '__s', { value: new Set() }); }
    _sync() { G.__setCustomStates(this.__el, [...this.__s]); }
    add(v) { this.__s.add(String(v)); this._sync(); return this; }
    delete(v) { const r = this.__s.delete(String(v)); this._sync(); return r; }
    has(v) { return this.__s.has(String(v)); }
    clear() { this.__s.clear(); this._sync(); }
    get size() { return this.__s.size; }
    forEach(cb, t) { this.__s.forEach((v) => cb.call(t, v, v, this)); }
    values() { return this.__s.values(); }
    keys() { return this.__s.values(); }
    entries() { return this.__s.entries(); }
    [Symbol.iterator]() { return this.__s.values(); }
  }
  Object.defineProperty(CustomStateSet.prototype, Symbol.toStringTag, { value: 'CustomStateSet', configurable: true });
  Object.defineProperty(G, 'CustomStateSet', { value: CustomStateSet, writable: true, configurable: true });
  Object.defineProperty(G, '__makeStateSet', { value: (el) => new CustomStateSet(el), configurable: true });
  const aria = ['role', 'ariaAtomic', 'ariaAutoComplete', 'ariaBrailleLabel', 'ariaBrailleRoleDescription', 'ariaBusy', 'ariaChecked', 'ariaColCount', 'ariaColIndex', 'ariaColIndexText', 'ariaColSpan', 'ariaCurrent', 'ariaDescription', 'ariaDisabled', 'ariaExpanded', 'ariaHasPopup', 'ariaHidden', 'ariaInvalid', 'ariaKeyShortcuts', 'ariaLabel', 'ariaLevel', 'ariaLive', 'ariaModal', 'ariaMultiLine', 'ariaMultiSelectable', 'ariaOrientation', 'ariaPlaceholder', 'ariaPosInSet', 'ariaPressed', 'ariaReadOnly', 'ariaRelevant', 'ariaRequired', 'ariaRoleDescription', 'ariaRowCount', 'ariaRowIndex', 'ariaRowIndexText', 'ariaRowSpan', 'ariaSelected', 'ariaSetSize', 'ariaSort', 'ariaValueMax', 'ariaValueMin', 'ariaValueNow', 'ariaValueText'];
  for (const k of aria) {
    Object.defineProperty(IP, k, { configurable: true, enumerable: true, get() { const v = this['__a_' + k]; return v === undefined ? null : v; }, set(v) { Object.defineProperty(this, '__a_' + k, { value: v === null ? null : String(v), writable: true, configurable: true }); } });
  }
  for (const k of ['ariaActiveDescendantElement', 'ariaErrorMessageElements', 'ariaControlsElements', 'ariaDescribedByElements', 'ariaDetailsElements', 'ariaFlowToElements', 'ariaLabelledByElements', 'ariaOwnsElements']) {
    Object.defineProperty(IP, k, { configurable: true, enumerable: true, get() { const v = this['__a_' + k]; return v === undefined ? null : v; }, set(v) { Object.defineProperty(this, '__a_' + k, { value: v, writable: true, configurable: true }); } });
  }
  const need = (self) => { if (!self.__formAssociated) throw new DOMException("Failed to execute on 'ElementInternals': The target element is not a form-associated custom element.", 'NotSupportedError'); };
  const flags = ['valueMissing', 'typeMismatch', 'patternMismatch', 'tooLong', 'tooShort', 'rangeUnderflow', 'rangeOverflow', 'stepMismatch', 'badInput', 'customError'];
  Object.defineProperties(IP, {
    form: { configurable: true, enumerable: true, get() { need(this); const t = this.__target; return t.closest ? t.closest('form') : null; } },
    labels: { configurable: true, enumerable: true, get() { need(this); const t = this.__target; const id = t.id; const r = []; if (t.isConnected) { for (const l of t.ownerDocument.querySelectorAll('label')) { if ((id && l.htmlFor === id) || (!l.htmlFor && l.contains(t))) r.push(l); } } return Object.freeze(r); } },
    willValidate: { configurable: true, enumerable: true, get() { need(this); const t = this.__target; return !t.hasAttribute('disabled') && !t.hasAttribute('readonly') && !(t.closest && t.closest('datalist')); } },
    validity: { configurable: true, enumerable: true, get() { need(this); const f = this.__flags || {}; const o = {}; let any = false; for (const k of flags) { o[k] = !!f[k]; any = any || o[k]; } o.valid = !any; return o; } },
    validationMessage: { configurable: true, enumerable: true, get() { need(this); return this.willValidate && this.__msg ? this.__msg : ''; } },
  });
  IP.setFormValue = function (value, state) { need(this); Object.defineProperty(this, '__value', { value, writable: true, configurable: true }); Object.defineProperty(this, '__state', { value: state === undefined ? value : state, writable: true, configurable: true }); };
  IP.setValidity = function (f, message, anchor) {
    need(this);
    if (f !== undefined && f !== null && typeof f !== 'object') throw new TypeError("Failed to execute 'setValidity' on 'ElementInternals': parameter 1 is not of type 'ValidityStateFlags'.");
    const fl = {}; let any = false; for (const k of flags) { fl[k] = !!(f && f[k]); any = any || fl[k]; }
    if (any && (message === undefined || message === '')) throw new TypeError("Failed to execute 'setValidity' on 'ElementInternals': The second argument should not be empty if one or more flags in the first argument are true.");
    if (anchor !== undefined && anchor !== null) { const t = this.__target; if (!(anchor instanceof Element) || anchor === t || !t.shadowRoot && !(t.contains(anchor)) && !isShadowInclusiveDescendant(anchor, t)) throw new DOMException("Failed to execute 'setValidity' on 'ElementInternals': The validation anchor is not a shadow-including descendant of the element.", 'NotFoundError'); }
    Object.defineProperty(this, '__flags', { value: fl, writable: true, configurable: true });
    Object.defineProperty(this, '__msg', { value: any ? String(message) : '', writable: true, configurable: true });
  };
  function isShadowInclusiveDescendant(n, host) { let c = n; while (c) { if (c === host) return true; const r = c.getRootNode(); c = c.parentNode || (r && r.host) || null; if (c === n) break; } return false; }
  IP.checkValidity = function () { need(this); const ok = this.validity.valid; if (!ok && this.willValidate) { this.__target.dispatchEvent(new Event('invalid', { cancelable: true })); return false; } return true; };
  IP.reportValidity = function () { return this.checkValidity(); };
  // <template shadowrootmode> reflection
  const TP = G.HTMLTemplateElement && G.HTMLTemplateElement.prototype;
  if (TP) {
    Object.defineProperty(TP, 'shadowRootMode', { configurable: true, enumerable: true, get() { const v = (this.getAttribute('shadowrootmode') || '').toLowerCase(); return v === 'open' || v === 'closed' ? v : ''; }, set(v) { this.setAttribute('shadowrootmode', String(v)); } });
    for (const [k, a] of [['shadowRootDelegatesFocus', 'shadowrootdelegatesfocus'], ['shadowRootClonable', 'shadowrootclonable'], ['shadowRootSerializable', 'shadowrootserializable']]) {
      Object.defineProperty(TP, k, { configurable: true, enumerable: true, get() { return this.hasAttribute(a); }, set(v) { if (v) this.setAttribute(a, ''); else this.removeAttribute(a); } });
    }
    Object.defineProperty(TP, 'shadowRootCustomElementRegistry', { configurable: true, enumerable: true, get() { return this.getAttribute('shadowrootcustomelementregistry'); }, set(v) { this.setAttribute('shadowrootcustomelementregistry', String(v)); } });
  }
  // ShadowRoot.styleSheets and StyleSheet.disabled
  if (G.ShadowRoot && G.__sheetFor) Object.defineProperty(G.ShadowRoot.prototype, 'styleSheets', { configurable: true, enumerable: true, get() { const list = Array.from(this.querySelectorAll('style, link[rel~="stylesheet" i]'), (n) => G.__sheetFor(n)).filter(Boolean); list.item = (i) => list[i] ?? null; return list; } });
  if (G.CSSStyleSheet && G.__setSheetText) {
    Object.defineProperty(G.CSSStyleSheet.prototype, 'disabled', { configurable: true, enumerable: true,
      get() { return !!this.__dis; },
      set(v) {
        v = !!v; if (v === !!this.__dis) return;
        if (this._own) { if (v) { const r = this.cssRules; Object.defineProperty(this, '__keep', { value: r, writable: true, configurable: true }); G.__setSheetText(this._own, ''); this._stamp = G.__sheetStamp(this._own); } else { G.__setSheetText(this._own, Array.from(this.__keep || [], (x) => x.cssText).join('\n')); this._stamp = G.__sheetStamp(this._own); } }
        Object.defineProperty(this, '__dis', { value: v, writable: true, configurable: true });
        if (!this._own && this._touch) this._touch();
      } });
  }
  // ARIA reflection on Element (AriaMixin)
  const EP = G.Element && G.Element.prototype;
  if (EP) {
    for (const k of aria) {
      if (Object.getOwnPropertyDescriptor(EP, k)) continue;
      const attr = k === 'role' ? 'role' : 'aria-' + k.slice(4).toLowerCase();
      Object.defineProperty(EP, k, { configurable: true, enumerable: true, get() { return this.getAttribute(attr); }, set(v) { if (v === null) this.removeAttribute(attr); else this.setAttribute(attr, v); } });
    }
    const one = ['ariaActiveDescendantElement'];
    const many = ['ariaControlsElements', 'ariaDescribedByElements', 'ariaDetailsElements', 'ariaErrorMessageElements', 'ariaFlowToElements', 'ariaLabelledByElements', 'ariaOwnsElements'];
    const attrOf = (k) => 'aria-' + k.slice(4).replace(/Elements?$/, '').toLowerCase();
    const store = new WeakMap();
    for (const k of one.concat(many)) {
      if (Object.getOwnPropertyDescriptor(EP, k)) continue;
      const attr = attrOf(k);
      const isMany = many.includes(k);
      Object.defineProperty(EP, k, { configurable: true, enumerable: true,
        get() {
          const m = store.get(this); const set = m && m[k];
          if (set !== undefined && set !== null) { const root = this.getRootNode(); const ok = (e) => { let r = e.getRootNode(); while (r) { if (r === root) return true; r = r.host ? r.host.getRootNode() : null; } return false; }; if (isMany) { const l = set.filter(ok); return l; } return ok(set) ? set : null; }
          const v = this.getAttribute(attr); if (v === null) return null;
          const root = this.getRootNode(); const find = (id) => (root.getElementById ? root.getElementById(id) : root.querySelector && root.querySelector('#' + CSS.escape(id)));
          if (isMany) { const l = v.split(/\s+/).filter(Boolean).map(find).filter(Boolean); return l.length ? l : null; }
          return find(v.trim()) || null;
        },
        set(v) {
          let m = store.get(this); if (!m) { m = {}; store.set(this, m); }
          if (v === null || v === undefined) { m[k] = null; this.removeAttribute(attr); return; }
          m[k] = isMany ? Array.from(v) : v; this.setAttribute(attr, '');
        } });
    }
  }
  // document.implementation.createDocument / createDocumentType
  const DP = G.Document && G.Document.prototype;
  const implDesc = DP && Object.getOwnPropertyDescriptor(DP, 'implementation');
  if (implDesc && implDesc.get) {
    const cache = new WeakMap();
    Object.defineProperty(DP, 'implementation', { configurable: true, enumerable: true, get() {
      let o = cache.get(this); if (o) return o;
      o = implDesc.get.call(this);
      Object.defineProperty(o, 'createDocument', { configurable: true, writable: true, value: function createDocument(ns, qname, doctype) {
        if (arguments.length < 2) throw new TypeError("Failed to execute 'createDocument': 2 arguments required");
        const d = G.__emptyDocument();
        if (doctype) d.appendChild(doctype);
        if (qname !== null && qname !== undefined && String(qname) !== '') d.appendChild(d.createElementNS(ns, String(qname)));
        return d;
      } });
      cache.set(this, o);
      return o;
    } });
  }
})(globalThis);
"#;

#[allow(dead_code)]
fn unused(_: &Document) {}
