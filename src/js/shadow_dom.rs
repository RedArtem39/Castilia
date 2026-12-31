//! Shadow DOM bindings: `ShadowRoot`, `attachShadow`, slots (`assignedNodes`, `assign`,
//! `assignedSlot`, `slotchange`), `getRootNode({composed})`, and the tree helpers event dispatch
//! uses for retargeting and `composedPath()`.
use super::{interp::*, value::*};
use crate::dom::{Document, NodeId, NodeKind, ShadowInfo};
use alloc::{
    collections::BTreeMap,
    rc::Rc,
    string::{String, ToString},
    vec::Vec,
};

// ---------------------------------------------------------------------------
// tree helpers
// ---------------------------------------------------------------------------

/// The host of `node` when `node` is a shadow root, else its parent.
fn shadow_including_parent(d: &Document, node: NodeId) -> Option<NodeId> {
    match d.nodes[node].parent {
        Some(p) => Some(p),
        None => d.shadow_host.get(&node).copied(),
    }
}

/// Is `a` a shadow-including inclusive ancestor of `b`?
pub fn is_shadow_including_inclusive_ancestor(d: &Document, a: NodeId, b: NodeId) -> bool {
    let mut cur = Some(b);
    let mut guard = 0;
    while let Some(n) = cur {
        if n == a {
            return true;
        }
        guard += 1;
        if guard > 100_000 {
            return false;
        }
        cur = shadow_including_parent(d, n);
    }
    false
}

/// DOM "retarget A against B".
pub fn retarget(d: &Document, mut a: NodeId, b: NodeId) -> NodeId {
    let mut guard = 0;
    loop {
        let root = d.root_of(a);
        let Some(&host) = d.shadow_host.get(&root) else { return a };
        if is_shadow_including_inclusive_ancestor(d, root, b) {
            return a;
        }
        a = host;
        guard += 1;
        if guard > 1000 {
            return a;
        }
    }
}

/// Is `node` assigned to a slot?
pub fn is_assigned(d: &Document, node: NodeId) -> bool {
    !d.shadow_roots.is_empty() && crate::shadow::find_slot(d, node).is_some()
}

pub enum Parent {
    Node(NodeId),
    Window,
    /// The window of a child document.
    DocWindow(NodeId),
}

/// The event path parent of `node` ("get the parent").
pub fn event_parent(d: &Document, node: NodeId, composed: bool, first_root: NodeId, ty: &str) -> Option<Parent> {
    if !d.shadow_roots.is_empty()
        && let Some(slot) = crate::shadow::find_slot(d, node)
    {
        return Some(Parent::Node(slot));
    }
    if let Some(p) = d.nodes[node].parent {
        return Some(Parent::Node(p));
    }
    if let Some(&host) = d.shadow_host.get(&node) {
        if !composed && node == first_root {
            return None;
        }
        return Some(Parent::Node(host));
    }
    if node == d.root && ty != "load" {
        return Some(Parent::Window);
    }
    if d.nodes[node].kind == NodeKind::Document && ty != "load" {
        return Some(Parent::DocWindow(node));
    }
    None
}

/// `Event.composedPath()` from the path items, their closed-tree flags and the current target.
pub fn composed_path(it: &mut Interp, items: &[Value], flags: &[u8], current: &Value) -> Value {
    if items.is_empty() {
        return it.new_array(Vec::new());
    }
    let same = |a: &Value, b: &Value| match (a, b) {
        (Value::Obj(x), Value::Obj(y)) => x.ptr_eq(y),
        _ => false,
    };
    let root_closed = |i: usize| flags.get(i).is_some_and(|f| f & 1 != 0);
    let slot_closed = |i: usize| flags.get(i).is_some_and(|f| f & 2 != 0);
    let mut out: alloc::collections::VecDeque<Value> = alloc::collections::VecDeque::new();
    out.push_back(current.clone());
    let mut cur_index = 0usize;
    let mut hidden = 0i32;
    let mut index = items.len() as isize - 1;
    while index >= 0 {
        let i = index as usize;
        if root_closed(i) {
            hidden += 1;
        }
        if same(&items[i], current) {
            cur_index = i;
            break;
        }
        if slot_closed(i) {
            hidden -= 1;
        }
        index -= 1;
    }
    let mut level = hidden;
    let mut max = hidden;
    let mut index = cur_index as isize - 1;
    while index >= 0 {
        let i = index as usize;
        if root_closed(i) {
            level += 1;
        }
        if level <= max {
            out.push_front(items[i].clone());
        }
        if slot_closed(i) {
            level -= 1;
            if level < max {
                max = level;
            }
        }
        index -= 1;
    }
    let mut level = hidden;
    let mut max = hidden;
    for (i, item) in items.iter().enumerate().skip(cur_index + 1) {
        if slot_closed(i) {
            level += 1;
        }
        if level <= max {
            out.push_back(item.clone());
        }
        if root_closed(i) {
            level -= 1;
            if level < max {
                max = level;
            }
        }
    }
    it.new_array(out.into_iter().collect())
}

/// Valid custom element name (HTML "valid custom element name").
pub fn valid_custom_element_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else { return false };
    if !first.is_ascii_lowercase() || !name.contains('-') {
        return false;
    }
    let pcen = |c: char| {
        matches!(c, '-' | '.' | '0'..='9' | '_' | 'a'..='z' | '\u{B7}' | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}' | '\u{F8}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}' | '\u{200C}'..='\u{200D}' | '\u{203F}'..='\u{2040}' | '\u{2070}'..='\u{218F}' | '\u{2C00}'..='\u{2FEF}' | '\u{3001}'..='\u{D7FF}' | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}' | '\u{10000}'..='\u{EFFFF}')
    };
    if !chars.all(pcen) {
        return false;
    }
    !matches!(name, "annotation-xml" | "color-profile" | "font-face" | "font-face-src" | "font-face-uri" | "font-face-format" | "font-face-name" | "missing-glyph")
}

fn valid_shadow_host_name(name: &str) -> bool {
    matches!(name, "article" | "aside" | "blockquote" | "body" | "div" | "footer" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "header" | "main" | "nav" | "p" | "section" | "span") || valid_custom_element_name(name)
}

fn is_html_element(it: &mut Interp, id: NodeId) -> bool {
    let Ok(d) = it.dom() else { return false };
    match &d.nodes[id].kind {
        NodeKind::Element { tag, .. } => !super::dom_setup::is_svg_tag_pub(tag) && tag != "svg" && tag != "math",
        _ => false,
    }
}

fn this_shadow_root(it: &mut Interp, c: &Call) -> Res<NodeId> {
    let id = it.this_node(c)?;
    if !it.dom()?.is_shadow_root(id) {
        return it.type_error("Illegal invocation: not a ShadowRoot");
    }
    Ok(id)
}

fn info_of(it: &mut Interp, c: &Call) -> Res<ShadowInfo> {
    let id = this_shadow_root(it, c)?;
    Ok(it.dom()?.shadow_info.get(&id).copied().unwrap_or_default())
}

fn bool_member(it: &mut Interp, init: &Value, name: &str) -> Res<bool> {
    if !matches!(init, Value::Obj(_)) {
        return Ok(false);
    }
    Ok(it.get_str(init, name)?.truthy())
}

/// The shadow root of `host` as a script may see it: `None` when absent or closed.
pub fn open_shadow_root(d: &Document, host: NodeId) -> Option<NodeId> {
    let r = *d.shadow_roots.get(&host)?;
    if d.shadow_info.get(&r).is_some_and(|i| i.closed) { None } else { Some(r) }
}

pub fn attach_shadow(it: &mut Interp, id: NodeId, init: &Value) -> Res<NodeId> {
    // dictionary conversion first (TypeError beats NotSupportedError)
    if !init.is_nullish() && !matches!(init, Value::Obj(_)) {
        return it.type_error("Failed to execute 'attachShadow': The provided value is not of type 'ShadowRootInit'.");
    }
    let mode = if matches!(init, Value::Obj(_)) { it.get_str(init, "mode")? } else { Value::Undefined };
    if mode.is_undefined() {
        return it.type_error("Failed to execute 'attachShadow': required member mode is undefined.");
    }
    let mode = it.to_str(&mode)?.to_string();
    if mode != "open" && mode != "closed" {
        return it.type_error(&alloc::format!("Failed to execute 'attachShadow': The provided value '{mode}' is not a valid enum value of type ShadowRootMode."));
    }
    let delegates = bool_member(it, init, "delegatesFocus")?;
    let clonable = bool_member(it, init, "clonable")?;
    let serializable = bool_member(it, init, "serializable")?;
    let slot_assignment = if matches!(init, Value::Obj(_)) { it.get_str(init, "slotAssignment")? } else { Value::Undefined };
    let manual = if slot_assignment.is_undefined() {
        false
    } else {
        let s = it.to_str(&slot_assignment)?.to_string();
        match s.as_str() {
            "named" => false,
            "manual" => true,
            _ => return it.type_error(&alloc::format!("Failed to execute 'attachShadow': The provided value '{s}' is not a valid enum value of type SlotAssignmentMode.")),
        }
    };
    if !is_html_element(it, id) {
        return Err(it.error_ctl("NotSupportedError", "This element does not support attachShadow"));
    }
    let tag = it.tag_name(id);
    let is_value = it.attr(id, "is");
    if !valid_shadow_host_name(&tag) {
        return Err(it.error_ctl("NotSupportedError", "This element does not support attachShadow"));
    }
    let def_name = if valid_custom_element_name(&tag) { Some(tag.clone()) } else { is_value };
    if let Some(n) = def_name
        && it.ce_shadow_disabled(&n)
    {
        return Err(it.error_ctl("NotSupportedError", "attachShadow() is disabled by disabledFeatures static field."));
    }
    let d = it.dom()?;
    if let Some(&existing) = d.shadow_roots.get(&id) {
        let info = d.shadow_info.get(&existing).copied().unwrap_or_default();
        if !info.declarative || info.closed != (mode == "closed") {
            return Err(it.error_ctl("NotSupportedError", "Shadow root cannot be created on a host which already hosts a shadow tree."));
        }
        let kids = d.nodes[existing].children.clone();
        for k in kids {
            it.dom_remove(k)?;
        }
        if let Some(i) = it.dom()?.shadow_info.get_mut(&existing) {
            i.declarative = false;
        }
        return Ok(existing);
    }
    let frag = d.push(NodeKind::Fragment, None);
    d.attach_shadow(id, frag, ShadowInfo { closed: mode == "closed", delegates_focus: delegates, manual, clonable, serializable, declarative: false });
    if mode == "closed" {
        it.shadow_closed.push(id);
    }
    it.dom.dirty = true;
    it.dom.version += 1;
    Ok(frag)
}

fn slot_list(it: &mut Interp, c: &Call, elements_only: bool) -> Res {
    let id = it.this_node(c)?;
    let flatten = matches!(c.arg(0), Value::Obj(_)) && it.get_str(&c.arg(0), "flatten")?.truthy();
    let d = it.dom()?;
    if d.nodes[id].tag() != Some("slot") {
        return Ok(it.node_list(&[]));
    }
    let mut list = if flatten { crate::shadow::flattened_slottables(d, id) } else { crate::shadow::find_slottables(d, id) };
    if elements_only {
        list.retain(|&n| matches!(d.nodes[n].kind, NodeKind::Element { .. }));
    }
    let arr: Vec<Value> = list.iter().map(|&n| it.wrap(n)).collect();
    Ok(it.new_array(arr))
}

fn assigned_slot(it: &mut Interp, c: &Call) -> Res {
    let id = it.this_node(c)?;
    let d = it.dom()?;
    if d.shadow_roots.is_empty() {
        return Ok(Value::Null);
    }
    match crate::shadow::find_slot(d, id) {
        Some(s) => {
            let r = d.root_of(s);
            if d.shadow_info.get(&r).is_some_and(|i| i.closed) { Ok(Value::Null) } else { Ok(it.wrap(s)) }
        }
        None => Ok(Value::Null),
    }
}

fn set_html_unsafe(it: &mut Interp, id: NodeId, src: &str) -> Res<()> {
    let from = it.dom()?.nodes.len();
    it.dom_set_inner_html(id, src)?;
    let d = it.dom()?;
    let before: Vec<NodeId> = d.shadow_roots.values().copied().collect();
    crate::html::attach_declarative_from(d, from);
    let new_roots: Vec<NodeId> = d.shadow_roots.values().copied().filter(|r| !before.contains(r)).collect();
    it.dom.dirty = true;
    it.dom.version += 1;
    for r in new_roots {
        let kids = it.dom()?.nodes[r].children.clone();
        for k in kids {
            it.ce_inserted(k);
        }
        it.slots_changed_at(r);
    }
    Ok(())
}

pub fn setup(it: &mut Interp) {
    let fragment = it.protos().extra.get("fragment").cloned().expect("fragment proto");
    let sr = it.alloc(Object::new(Some(fragment), Class::Plain));
    fn illegal(it: &mut Interp, _c: &Call) -> Res {
        it.type_error("Illegal constructor")
    }
    it.make_ctor("ShadowRoot", 0, illegal, &sr);
    it.protos.as_mut().unwrap().extra.insert("shadowroot", sr.clone());
    let tag = it.symbol_to_string_tag();
    it.define_data(&sr, tag, Value::str("ShadowRoot"), CONFIGURABLE);
    it.def_getter(&sr, "host", |it, c| {
        let id = this_shadow_root(it, c)?;
        let h = it.dom()?.shadow_host.get(&id).copied();
        Ok(h.map_or(Value::Null, |h| it.wrap(h)))
    });
    it.def_getter(&sr, "mode", |it, c| Ok(Value::str(if info_of(it, c)?.closed { "closed" } else { "open" })));
    it.def_getter(&sr, "delegatesFocus", |it, c| Ok(Value::Bool(info_of(it, c)?.delegates_focus)));
    it.def_getter(&sr, "slotAssignment", |it, c| Ok(Value::str(if info_of(it, c)?.manual { "manual" } else { "named" })));
    it.def_getter(&sr, "clonable", |it, c| Ok(Value::Bool(info_of(it, c)?.clonable)));
    it.def_getter(&sr, "serializable", |it, c| Ok(Value::Bool(info_of(it, c)?.serializable)));
    it.def_getter(&sr, "activeElement", |it, c| {
        let id = this_shadow_root(it, c)?;
        let Some(f) = it.focused_node() else { return Ok(Value::Null) };
        let d = it.dom()?;
        if !d.is_connected(id) || !is_shadow_including_inclusive_ancestor(d, id, f) {
            return Ok(Value::Null);
        }
        let r = retarget(d, f, id);
        if r == id || d.root_of(r) != id {
            return Ok(Value::Null);
        }
        Ok(it.wrap(r))
    });

    let element = it.protos().element.clone();
    it.def_method(&element, "attachShadow", 1, |it, c| {
        let id = it.this_node(c)?;
        if !it.is_element(id) {
            return it.type_error("Illegal invocation");
        }
        let init = c.arg(0);
        let r = attach_shadow(it, id, &init)?;
        Ok(it.wrap(r))
    });
    it.def_getter(&element, "shadowRoot", |it, c| {
        let id = it.this_node(c)?;
        let r = open_shadow_root(it.dom()?, id);
        Ok(r.map_or(Value::Null, |r| it.wrap(r)))
    });
    it.def_getter(&element, "assignedSlot", assigned_slot);
    let text = it.protos().text.clone();
    it.def_getter(&text, "assignedSlot", assigned_slot);
    if let Some(slot) = it.protos().extra.get("slot").cloned() {
        it.def_method(&slot, "assignedNodes", 0, |it, c| slot_list(it, c, false));
        it.def_method(&slot, "assignedElements", 0, |it, c| slot_list(it, c, true));
        it.def_method(&slot, "assign", 0, |it, c| {
            let slot = it.this_node(c)?;
            let mut nodes = Vec::new();
            for a in c.args.iter() {
                let ok = match a {
                    Value::Obj(o) => matches!(o.borrow().class, Class::Node(_)),
                    _ => false,
                };
                let n = if ok { it.node_id(a)? } else { usize::MAX };
                if n == usize::MAX || !matches!(it.dom()?.nodes[n].kind, NodeKind::Element { .. } | NodeKind::Text(_)) {
                    return it.type_error("Failed to execute 'assign' on 'HTMLSlotElement': The provided value is not of type '(Element or Text)'.");
                }
                if !nodes.contains(&n) {
                    nodes.push(n);
                }
            }
            let d = it.dom()?;
            for &n in &nodes {
                for (s, l) in d.manual_slots.iter_mut() {
                    if *s != slot {
                        l.retain(|&x| x != n);
                    }
                }
            }
            d.manual_slots.insert(slot, nodes);
            d.manual_slots.retain(|_, l| !l.is_empty());
            it.dom.dirty = true;
            it.dom.version += 1;
            it.slots_changed_at(slot);
            Ok(Value::Undefined)
        });
    }
    for p in [it.protos().element.clone(), sr.clone()] {
        it.def_method(&p, "setHTMLUnsafe", 1, |it, c| {
            let id = it.this_node(c)?;
            let src = it.arg_str(c, 0)?.to_string();
            set_html_unsafe(it, id, &src)?;
            Ok(Value::Undefined)
        });
        it.def_method(&p, "getHTML", 0, |it, c| {
            let id = it.this_node(c)?;
            let opts = c.arg(0);
            let mut ser = false;
            let mut list: Vec<NodeId> = Vec::new();
            if matches!(opts, Value::Obj(_)) {
                ser = it.get_str(&opts, "serializableShadowRoots")?.truthy();
                let l = it.get_str(&opts, "shadowRoots")?;
                if !l.is_nullish() {
                    for v in it.iter_to_vec(&l)? {
                        if let Some(n) = it.opt_node(&v)? {
                            list.push(n);
                        }
                    }
                }
            } else if !opts.is_nullish() {
                return it.type_error("Failed to execute 'getHTML': The provided value is not of type 'GetHTMLOptions'.");
            }
            let d = it.dom()?;
            let include = |r: NodeId| (ser && d.shadow_info.get(&r).is_some_and(|i| i.serializable)) || list.contains(&r);
            let s = crate::html::serialize_inner_with_shadows(d, id, &include);
            Ok(Value::string(s))
        });
    }
    let node = it.protos().node.clone();
    it.def_method(&node, "getRootNode", 0, |it, c| {
        let id = it.this_node(c)?;
        let composed = matches!(c.arg(0), Value::Obj(_)) && it.get_str(&c.arg(0), "composed")?.truthy();
        let d = it.dom()?;
        let mut r = d.root_of(id);
        if composed {
            let mut guard = 0;
            while let Some(&h) = d.shadow_host.get(&r) {
                r = d.root_of(h);
                guard += 1;
                if guard > 1000 {
                    break;
                }
            }
        }
        Ok(it.wrap(r))
    });
    it.def_getter(&node, "isConnected", |it, c| {
        let id = it.this_node(c)?;
        Ok(Value::Bool(it.dom()?.is_connected(id)))
    });
}

impl Interp {
    /// Note that slot assignments may have changed; `slotchange` fires from a microtask.
    pub fn slots_maybe_changed(&mut self) {
        // whole-document recheck (used where the mutation site is unknown)
        let Some(d) = self.doc() else { return };
        if d.shadow_roots.is_empty() && self.dom.slot_snapshot.is_empty() {
            return;
        }
        let roots: Vec<NodeId> = d.shadow_roots.values().copied().collect();
        let mut stale: Vec<NodeId> = self.dom.slot_snapshot.values().map(|v| v.0).collect();
        stale.retain(|r| !roots.contains(r));
        for r in roots.into_iter().chain(stale) {
            self.assign_slottables_for_tree(r);
        }
    }

    /// A mutation at `node` (a child list or attribute change) may change slot assignments of the
    /// shadow tree `node` is in and of the tree `node` hosts ("assign slottables for a tree").
    pub fn slots_changed_at(&mut self, node: NodeId) {
        let Some(d) = self.doc() else { return };
        if d.shadow_roots.is_empty() && self.dom.slot_snapshot.is_empty() {
            return;
        }
        let r = d.root_of(node);
        let mut roots = Vec::new();
        if d.is_shadow_root(r) {
            roots.push(r);
        }
        if let Some(&sr) = d.shadow_roots.get(&node) {
            roots.push(sr);
        }
        // slots that left their tree (removed with a subtree)
        for (_, (root, _)) in self.dom.slot_snapshot.iter() {
            if !roots.contains(root) && !d.is_shadow_root(*root) {
                roots.push(*root);
            }
        }
        let gone: Vec<NodeId> = self.dom.slot_snapshot.iter().filter(|(s, (root, _))| d.root_of(**s) != *root).map(|(_, (root, _))| *root).collect();
        for g in gone {
            if !roots.contains(&g) {
                roots.push(g);
            }
        }
        for r in roots {
            self.assign_slottables_for_tree(r);
        }
    }

    fn assign_slottables_for_tree(&mut self, root: NodeId) {
        let Some(d) = self.doc() else { return };
        let now = crate::shadow::tree_assignments(d, root);
        let mut changed = Vec::new();
        for (s, l) in &now {
            let before = self.dom.slot_snapshot.get(s).map(|v| v.1.as_slice()).unwrap_or(&[]);
            if before != l.as_slice() {
                changed.push(*s);
            }
        }
        for (s, (r, l)) in self.dom.slot_snapshot.iter() {
            if *r == root && !now.contains_key(s) && !l.is_empty() {
                changed.push(*s);
            }
        }
        self.dom.slot_snapshot.retain(|_, v| v.0 != root);
        for (s, l) in now {
            if !l.is_empty() {
                self.dom.slot_snapshot.insert(s, (root, l));
            }
        }
        for s in changed {
            if !self.dom.signal_slots.contains(&s) {
                self.dom.signal_slots.push(s);
            }
        }
        if !self.dom.signal_slots.is_empty() && !self.dom.slot_check_queued {
            self.dom.slot_check_queued = true;
            let f = self.new_native_data("", 0, check_slotchange, Value::Undefined, false);
            self.microtasks.push_back(Job::Call(Value::Obj(f), Value::Undefined, Vec::new()));
        }
    }

    /// Was `name` defined with `disabledFeatures` containing "shadow"?
    pub fn ce_shadow_disabled(&mut self, name: &str) -> bool {
        self.dom.ce_disabled_shadow.iter().any(|n| n == name)
    }

    fn focused_node(&mut self) -> Option<NodeId> {
        self.dom.focused
    }

    fn symbol_to_string_tag(&mut self) -> Key {
        Key::Y(self.wk().to_string_tag.0.id)
    }
}

fn check_slotchange(it: &mut Interp, c: &Call) -> Res {
    // mutation observers are notified first
    if it.dom.observers.iter().any(|o| o.scheduled) && !it.native_data(c).truthy() {
        let f = it.new_native_data("", 0, check_slotchange, Value::Bool(true), false);
        it.microtasks.push_back(Job::Call(Value::Obj(f), Value::Undefined, Vec::new()));
        return Ok(Value::Undefined);
    }
    it.dom.slot_check_queued = false;
    let slots = core::mem::take(&mut it.dom.signal_slots);
    for s in slots {
        let ev = it.make_event("slotchange", "Event", true, false, &[]);
        it.define_data(&ev, Key::str("isTrusted"), Value::Bool(true), ALL);
        let t = it.wrap(s);
        it.dispatch_event_obj(&t, &ev)?;
    }
    Ok(Value::Undefined)
}

#[allow(dead_code)]
fn unused(_: Rc<str>, _: String) -> String {
    String::new().to_string()
}
