use alloc::{
    string::{String, ToString},
    vec::Vec,
};

pub type NodeId = usize;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeKind {
    Document,
    Element {
        tag: String,
        attributes: Vec<(String, String)>,
    },
    Text(String),
    Comment(String),
    /// A detached container produced by `createDocumentFragment` / `template` parsing.
    Fragment,
}

#[derive(Debug, Clone)]
pub struct Node {
    pub kind: NodeKind,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
}

impl Node {
    pub fn tag(&self) -> Option<&str> {
        match &self.kind {
            NodeKind::Element { tag, .. } => Some(tag),
            _ => None,
        }
    }

    pub fn attribute(&self, name: &str) -> Option<&str> {
        match &self.kind {
            NodeKind::Element { attributes, .. } => attributes
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str()),
            _ => None,
        }
    }
}

/// Interaction state that selectors observe (`:hover`, `:active`, `:focus`, ...). The embedder
/// (see `crate::embed`) updates it from input events.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UiState {
    /// Deepest element under the pointer; it and its ancestors match `:hover`.
    pub hover: Option<NodeId>,
    /// Element being pressed; it and its ancestors match `:active`.
    pub active: Option<NodeId>,
    pub focus: Option<NodeId>,
    /// Focus came from the keyboard (or is in a text field): `:focus-visible` matches.
    pub focus_visible: bool,
    /// The element named by the URL fragment (`:target`).
    pub target: Option<NodeId>,
}

#[derive(Debug, Clone)]
pub struct Document {
    pub nodes: Vec<Node>,
    pub root: NodeId,
    pub head: NodeId,
    pub body: NodeId,
    /// True when the document has no (or a legacy) doctype: quirks mode.
    pub quirks: bool,
    /// Shadow hosts and their root fragments (shadow trees are not part of the light tree).
    pub shadow_roots: alloc::collections::BTreeMap<NodeId, NodeId>,
    /// CSS text of `adoptedStyleSheets`, keyed by the document root or a shadow root.
    pub adopted_css: alloc::collections::BTreeMap<NodeId, alloc::string::String>,
    /// Sheet text of `<style>`/`<link>` elements whose rules scripts changed through the CSSOM
    /// (`insertRule`/`deleteRule`); replaces the element's own text when styles are collected.
    pub sheet_override: alloc::collections::BTreeMap<NodeId, alloc::string::String>,
    /// Ids of collected nodes (tombstones) that `push` reuses.
    pub free: Vec<NodeId>,
    /// Pointer, focus and target state for dynamic pseudo-classes.
    pub ui: core::cell::Cell<UiState>,
    /// Scroll offsets of scroll containers (`overflow: auto|scroll|hidden`), applied by layout.
    pub scroll: alloc::collections::BTreeMap<NodeId, (f32, f32)>,
    /// Dirty values of `<input>` / `<textarea>` (set by scripts or typing; see `forms`).
    pub values: alloc::collections::BTreeMap<NodeId, alloc::string::String>,
    /// Text selections of text controls: (start, end, direction) in UTF-16 units.
    pub selections: alloc::collections::BTreeMap<NodeId, (u32, u32, u8)>,
    /// Shadow root → its host (the reverse of `shadow_roots`).
    pub shadow_host: alloc::collections::BTreeMap<NodeId, NodeId>,
    /// Shadow root options (`attachShadow` init or declarative attributes).
    pub shadow_info: alloc::collections::BTreeMap<NodeId, ShadowInfo>,
    /// Slots of shadow roots in manual assignment mode → nodes given to `slot.assign()`.
    pub manual_slots: alloc::collections::BTreeMap<NodeId, Vec<NodeId>>,
    /// Elements that are not "defined" (custom elements not yet upgraded; `:defined` fails).
    pub undefined: alloc::collections::BTreeSet<NodeId>,
    /// Custom states of custom elements (`ElementInternals.states`, matched by `:state()`).
    pub custom_states: alloc::collections::BTreeMap<NodeId, Vec<String>>,
    /// For a composed (flat tree) copy: the original document, whose tree selectors match against.
    pub light: Option<alloc::rc::Rc<Document>>,
}

/// Options of a shadow root.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShadowInfo {
    pub closed: bool,
    pub delegates_focus: bool,
    /// `slotAssignment: "manual"`.
    pub manual: bool,
    pub clonable: bool,
    pub serializable: bool,
    /// Created by a `<template shadowrootmode>` (may be replaced by `attachShadow` once).
    pub declarative: bool,
}

impl Document {
    /// Is `node` `ancestor` or inside it (light tree)?
    pub fn is_inclusive_ancestor(&self, ancestor: NodeId, node: NodeId) -> bool {
        let mut cur = Some(node);
        while let Some(id) = cur {
            if id == ancestor {
                return true;
            }
            cur = self.nodes.get(id).and_then(|n| n.parent);
        }
        false
    }

    pub fn create_element(&mut self, tag: &str) -> NodeId {
        self.push(
            NodeKind::Element {
                tag: tag.to_ascii_lowercase(),
                attributes: Vec::new(),
            },
            None,
        )
    }

    pub fn append_child(&mut self, parent: NodeId, child: NodeId) -> bool {
        if parent >= self.nodes.len() || child >= self.nodes.len() || child == self.root {
            return false;
        }
        if matches!(self.nodes[parent].kind, NodeKind::Text(_) | NodeKind::Comment(_)) {
            return false;
        }
        let mut current = Some(parent);
        while let Some(id) = current {
            if id == child {
                return false;
            }
            current = self.nodes[id].parent;
        }
        if let Some(old_parent) = self.nodes[child].parent {
            self.nodes[old_parent].children.retain(|&id| id != child);
        }
        self.nodes[child].parent = Some(parent);
        self.nodes[parent].children.push(child);
        true
    }

    /// Insert `child` into `parent` before `reference` (append when `None`).
    pub fn insert_before(&mut self, parent: NodeId, child: NodeId, reference: Option<NodeId>) -> bool {
        let Some(reference) = reference else {
            return self.append_child(parent, child);
        };
        if reference >= self.nodes.len() || self.nodes[reference].parent != Some(parent) || reference == child {
            return false;
        }
        // reuse append_child's validation, then move into position
        if !self.append_child(parent, child) {
            return false;
        }
        let list = &mut self.nodes[parent].children;
        list.retain(|&c| c != child);
        let at = list.iter().position(|&c| c == reference).unwrap_or(list.len());
        list.insert(at, child);
        true
    }

    /// Deep or shallow copy of `id` as a detached tree; returns the new root.
    pub fn clone_node(&mut self, id: NodeId, deep: bool) -> NodeId {
        let kind = self.nodes[id].kind.clone();
        let copy = self.push(kind, None);
        // cloning steps of form controls carry the dirty value along
        if let Some(v) = self.values.get(&id).cloned() {
            self.values.insert(copy, v);
        }
        // a clonable shadow root comes along (whether or not the clone is deep)
        if let Some(&sr) = self.shadow_roots.get(&id)
            && let Some(info) = self.shadow_info.get(&sr).copied()
            && info.clonable
        {
            let frag = self.push(NodeKind::Fragment, None);
            self.attach_shadow(copy, frag, info);
            let kids = self.nodes[sr].children.clone();
            for k in kids {
                let c = self.clone_node(k, true);
                self.nodes[c].parent = Some(frag);
                self.nodes[frag].children.push(c);
            }
        }
        if deep {
            let kids = self.nodes[id].children.clone();
            for k in kids {
                let c = self.clone_node(k, true);
                self.nodes[c].parent = Some(copy);
                self.nodes[copy].children.push(c);
            }
        }
        copy
    }

    pub fn remove(&mut self, id: NodeId) -> bool {
        if id >= self.nodes.len() || id == self.root {
            return false;
        }
        let Some(parent) = self.nodes[id].parent.take() else {
            return false;
        };
        self.nodes[parent].children.retain(|&child| child != id);
        true
    }

    /// Find an element in the connected document tree.
    pub fn get_element_by_id(&self, value: &str) -> Option<NodeId> {
        let mut stack = Vec::from([self.root]);
        while let Some(id) = stack.pop() {
            if self.nodes[id].attribute("id") == Some(value) {
                return Some(id);
            }
            if self.nodes[id].tag() != Some("template") {
                stack.extend(self.nodes[id].children.iter().rev().copied());
            }
        }
        None
    }

    pub fn text_content(&self, id: NodeId) -> Option<String> {
        self.nodes.get(id)?;
        let mut result = String::new();
        let mut stack = Vec::from([id]);
        while let Some(next) = stack.pop() {
            match &self.nodes[next].kind {
                NodeKind::Text(text) => result.push_str(text),
                _ => stack.extend(self.nodes[next].children.iter().rev().copied()),
            }
        }
        Some(result)
    }

    /// Is `id` in the main document (through shadow hosts)?
    pub fn in_main_document(&self, id: NodeId) -> bool {
        let mut current = Some(id);
        let mut hops = 0;
        while let Some(next) = current {
            if next == self.root {
                return true;
            }
            hops += 1;
            if hops > 1_000_000 {
                return false;
            }
            current = match self.nodes.get(next).and_then(|node| node.parent) {
                Some(p) => Some(p),
                None => self.shadow_host.get(&next).copied(),
            };
        }
        false
    }

    /// A standalone copy of the document rooted at `root` (a child browsing context's document),
    /// with its shadow trees, for rendering it on its own.
    pub fn extract(&self, root: NodeId) -> Document {
        let mut out = Document::new();
        out.nodes.clear();
        out.free.clear();
        let mut map: alloc::collections::BTreeMap<NodeId, NodeId> = alloc::collections::BTreeMap::new();
        out.root = out.push(NodeKind::Document, None);
        map.insert(root, out.root);
        let mut stack: Vec<(NodeId, NodeId)> = self.nodes[root].children.iter().rev().map(|&c| (c, out.root)).collect();
        let mut hosts = Vec::new();
        while let Some((src, parent)) = stack.pop() {
            let n = out.push(self.nodes[src].kind.clone(), Some(parent));
            map.insert(src, n);
            if self.shadow_roots.contains_key(&src) {
                hosts.push(src);
            }
            if let Some(v) = self.values.get(&src) {
                out.values.insert(n, v.clone());
            }
            for &c in self.nodes[src].children.iter().rev() {
                stack.push((c, n));
            }
        }
        let mut i = 0;
        while i < hosts.len() {
            let h = hosts[i];
            i += 1;
            let sr = self.shadow_roots[&h];
            let frag = out.push(NodeKind::Fragment, None);
            out.attach_shadow(map[&h], frag, self.shadow_info.get(&sr).copied().unwrap_or_default());
            if let Some(css) = self.adopted_css.get(&sr) {
                out.adopted_css.insert(frag, css.clone());
            }
            let mut stack: Vec<(NodeId, NodeId)> = self.nodes[sr].children.iter().rev().map(|&c| (c, frag)).collect();
            while let Some((src, parent)) = stack.pop() {
                let n = out.push(self.nodes[src].kind.clone(), Some(parent));
                map.insert(src, n);
                if self.shadow_roots.contains_key(&src) {
                    hosts.push(src);
                }
                for &c in self.nodes[src].children.iter().rev() {
                    stack.push((c, n));
                }
            }
        }
        for (s, l) in &self.manual_slots {
            if let Some(&ns) = map.get(s) {
                out.manual_slots.insert(ns, l.iter().filter_map(|n| map.get(n).copied()).collect());
            }
        }
        for (k, v) in &self.sheet_override {
            if let Some(&nk) = map.get(k) {
                out.sheet_override.insert(nk, v.clone());
            }
        }
        if let Some(css) = self.adopted_css.get(&root) {
            out.adopted_css.insert(out.root, css.clone());
        }
        let html = out.nodes[out.root].children.iter().copied().find(|&c| out.nodes[c].tag() == Some("html"));
        let find = |t: &str| html.and_then(|h| out.nodes[h].children.iter().copied().find(|&c| out.nodes[c].tag() == Some(t)));
        out.head = find("head").or(html).unwrap_or(out.root);
        out.body = find("body").or(html).unwrap_or(out.root);
        out.quirks = false;
        out
    }

    /// Make `root` (a fragment) the shadow root of `host`.
    pub fn attach_shadow(&mut self, host: NodeId, root: NodeId, info: ShadowInfo) {
        if let Some(old) = self.shadow_roots.insert(host, root) {
            self.shadow_host.remove(&old);
            self.shadow_info.remove(&old);
        }
        self.shadow_host.insert(root, host);
        self.shadow_info.insert(root, info);
    }

    /// The root of `node`'s tree (the document node, a shadow root, a fragment or a detached node).
    pub fn root_of(&self, node: NodeId) -> NodeId {
        let mut cur = node;
        let mut guard = 0;
        while let Some(p) = self.nodes[cur].parent {
            cur = p;
            guard += 1;
            if guard > 100_000 {
                break;
            }
        }
        cur
    }

    /// Is `node` a shadow root?
    pub fn is_shadow_root(&self, node: NodeId) -> bool {
        self.shadow_host.contains_key(&node)
    }

    /// Shadow-including connectedness: a node inside a shadow tree is connected when its host is.
    pub fn is_connected(&self, id: NodeId) -> bool {
        let mut current = Some(id);
        let mut hops = 0;
        while let Some(next) = current {
            if next == self.root || (self.nodes[next].parent.is_none() && self.nodes[next].kind == NodeKind::Document) {
                return true;
            }
            current = match self.nodes.get(next).and_then(|node| node.parent) {
                Some(p) => Some(p),
                // a shadow root continues at its host
                None if hops < 64 => {
                    hops += 1;
                    self.shadow_host.get(&next).copied()
                }
                None => None,
            };
        }
        false
    }

    pub fn set_text_content(&mut self, id: NodeId, value: &str) -> bool {
        let Some(node) = self.nodes.get(id) else {
            return false;
        };
        if matches!(node.kind, NodeKind::Document) {
            return false;
        }
        if let NodeKind::Text(text) | NodeKind::Comment(text) = &mut self.nodes[id].kind {
            *text = value.to_string();
            return true;
        }
        let old = core::mem::take(&mut self.nodes[id].children);
        for child in old {
            self.nodes[child].parent = None;
        }
        if !value.is_empty() {
            self.push(NodeKind::Text(value.to_string()), Some(id));
        }
        true
    }

    /// Removes an attribute without any bookkeeping (callers note the change).
    pub fn remove_attribute_raw(&mut self, id: NodeId, name: &str) {
        if let NodeKind::Element { attributes, .. } = &mut self.nodes[id].kind {
            attributes.retain(|(k, _)| k != name);
        }
    }

    pub fn set_attribute(&mut self, id: NodeId, name: &str, value: &str) -> bool {
        let Some(node) = self.nodes.get_mut(id) else {
            return false;
        };
        let NodeKind::Element { attributes, .. } = &mut node.kind else {
            return false;
        };
        let name = name.to_ascii_lowercase();
        if let Some((_, existing)) = attributes.iter_mut().find(|(key, _)| key == &name) {
            *existing = value.to_string();
        } else {
            attributes.push((name, value.to_string()));
        }
        true
    }

    pub(crate) fn new() -> Self {
        let mut document = Self {
            nodes: Vec::new(),
            root: 0,
            head: 0,
            body: 0,
            quirks: true,
            shadow_roots: alloc::collections::BTreeMap::new(),
            adopted_css: alloc::collections::BTreeMap::new(),
            sheet_override: alloc::collections::BTreeMap::new(),
            free: Vec::new(),
            ui: core::cell::Cell::new(UiState::default()),
            scroll: alloc::collections::BTreeMap::new(),
            values: alloc::collections::BTreeMap::new(),
            selections: alloc::collections::BTreeMap::new(),
            shadow_host: alloc::collections::BTreeMap::new(),
            shadow_info: alloc::collections::BTreeMap::new(),
            manual_slots: alloc::collections::BTreeMap::new(),
            undefined: alloc::collections::BTreeSet::new(),
            custom_states: alloc::collections::BTreeMap::new(),
            light: None,
        };
        document.root = document.push(NodeKind::Document, None);
        let html = document.push(
            NodeKind::Element {
                tag: String::from("html"),
                attributes: Vec::new(),
            },
            Some(document.root),
        );
        document.head = document.push(
            NodeKind::Element {
                tag: String::from("head"),
                attributes: Vec::new(),
            },
            Some(html),
        );
        document.body = document.push(
            NodeKind::Element {
                tag: String::from("body"),
                attributes: Vec::new(),
            },
            Some(html),
        );
        document
    }

    pub(crate) fn push(&mut self, kind: NodeKind, parent: Option<NodeId>) -> NodeId {
        let node = Node { kind, parent, children: Vec::new() };
        let id = match self.free.pop() {
            Some(id) => {
                self.nodes[id] = node;
                self.values.remove(&id);
                self.selections.remove(&id);
                id
            }
            None => {
                self.nodes.push(node);
                self.nodes.len() - 1
            }
        };
        if let Some(parent) = parent {
            self.nodes[parent].children.push(id);
        }
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reparenting_keeps_one_parent_and_rejects_cycles() {
        let mut doc = Document::new();
        let first = doc.create_element("div");
        let second = doc.create_element("div");
        assert!(doc.append_child(doc.body, first));
        assert!(doc.append_child(doc.body, second));
        assert!(doc.append_child(first, second));
        assert_eq!(doc.nodes[second].parent, Some(first));
        assert!(!doc.nodes[doc.body].children.contains(&second));
        assert!(!doc.append_child(second, first));
        assert!(doc.is_connected(second));
    }
}
