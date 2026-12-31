//! Shadow DOM: flattening of shadow trees (with slot distribution) and style scoping.
//!
//! Shadow trees live outside the light tree (`Document::shadow_roots` maps host → root fragment).
//! For rendering they are composed into a clone of the document in which each host's children are
//! the shadow root's children, `<slot>` elements contain their assigned light nodes, and every
//! element carries `data-cs-scope`/`data-cs-host` markers so scoped rules can target it.
use crate::dom::{Document, NodeId, NodeKind};
use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};

pub struct Composed {
    pub doc: Document,
    /// CSS of each shadow tree: (shadow root, adopted sheets and `<style>` text in order).
    pub scoped: Vec<(NodeId, String)>,
    /// Kept for callers that still want one sheet of text (empty: scoping needs `scoped`).
    pub css: String,
}

fn is_slot(doc: &Document, id: NodeId) -> bool {
    doc.nodes[id].tag() == Some("slot")
}

fn is_slottable(doc: &Document, id: NodeId) -> bool {
    matches!(doc.nodes[id].kind, NodeKind::Element { .. } | NodeKind::Text(_))
}

/// Slots of a shadow tree in tree order (template contents excluded).
pub fn slots_in_tree(doc: &Document, root: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut stack: Vec<NodeId> = doc.nodes[root].children.iter().rev().copied().collect();
    while let Some(id) = stack.pop() {
        if is_slot(doc, id) {
            out.push(id);
        }
        if doc.nodes[id].kind == NodeKind::Fragment {
            continue;
        }
        stack.extend(doc.nodes[id].children.iter().rev().copied().filter(|&c| doc.nodes[c].kind != NodeKind::Fragment));
    }
    out
}

fn slot_name(doc: &Document, slot: NodeId) -> &str {
    doc.nodes[slot].attribute("name").unwrap_or("")
}

fn slottable_name(doc: &Document, node: NodeId) -> &str {
    doc.nodes[node].attribute("slot").unwrap_or("")
}

/// "Find a slot": the slot of the parent's shadow tree that `node` is assigned to.
pub fn find_slot(doc: &Document, node: NodeId) -> Option<NodeId> {
    if !is_slottable(doc, node) {
        return None;
    }
    let parent = doc.nodes[node].parent?;
    let root = *doc.shadow_roots.get(&parent)?;
    let manual = doc.shadow_info.get(&root).is_some_and(|i| i.manual);
    let slots = slots_in_tree(doc, root);
    if manual {
        return slots.into_iter().find(|s| doc.manual_slots.get(s).is_some_and(|l| l.contains(&node)));
    }
    let name = slottable_name(doc, node);
    slots.into_iter().find(|&s| slot_name(doc, s) == name)
}

/// "Find slottables": nodes assigned to `slot` (empty when the slot is not in a shadow tree).
pub fn find_slottables(doc: &Document, slot: NodeId) -> Vec<NodeId> {
    let root = doc.root_of(slot);
    let Some(&host) = doc.shadow_host.get(&root) else { return Vec::new() };
    let manual = doc.shadow_info.get(&root).is_some_and(|i| i.manual);
    let slots = slots_in_tree(doc, root);
    if manual {
        let Some(list) = doc.manual_slots.get(&slot) else { return Vec::new() };
        // a node given to several slots belongs to the first of them in tree order
        return list
            .iter()
            .copied()
            .filter(|&n| doc.nodes[n].parent == Some(host) && slots.iter().find(|s| doc.manual_slots.get(s).is_some_and(|l| l.contains(&n))) == Some(&slot))
            .collect();
    }
    let name = slot_name(doc, slot);
    if slots.iter().find(|&&s| slot_name(doc, s) == name) != Some(&slot) {
        return Vec::new();
    }
    doc.nodes[host].children.iter().copied().filter(|&c| is_slottable(doc, c) && slottable_name(doc, c) == name).collect()
}

/// "Find flattened slottables".
pub fn flattened_slottables(doc: &Document, slot: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    let root = doc.root_of(slot);
    if !doc.shadow_host.contains_key(&root) {
        return out;
    }
    for n in find_slottables(doc, slot) {
        if is_slot(doc, n) && doc.shadow_host.contains_key(&doc.root_of(n)) {
            out.extend(flattened_slottables(doc, n));
        } else {
            out.push(n);
        }
    }
    if out.is_empty() {
        for &c in &doc.nodes[slot].children {
            if is_slot(doc, c) {
                out.extend(flattened_slottables(doc, c));
            } else if is_slottable(doc, c) {
                out.push(c);
            }
        }
    }
    out
}

/// Light-tree children of `host` assigned to the slot named `name` ("" = default slot).
pub fn assigned_nodes(doc: &Document, host: NodeId, name: &str) -> Vec<NodeId> {
    doc.nodes[host]
        .children
        .iter()
        .copied()
        .filter(|&c| match &doc.nodes[c].kind {
            NodeKind::Element { .. } => doc.nodes[c].attribute("slot").unwrap_or("") == name,
            NodeKind::Text(t) => name.is_empty() && !t.trim().is_empty(),
            _ => false,
        })
        .collect()
}

/// The shadow host whose root contains `node` (walking up through fragments), if any.
pub fn host_of(doc: &Document, node: NodeId) -> Option<NodeId> {
    doc.shadow_host.get(&doc.root_of(node)).copied()
}

/// Every slot of every shadow tree with its assigned nodes (for `slotchange` bookkeeping).
pub fn all_assignments(doc: &Document) -> alloc::collections::BTreeMap<NodeId, Vec<NodeId>> {
    let mut out = alloc::collections::BTreeMap::new();
    for (&host, &root) in &doc.shadow_roots {
        assign_tree(doc, host, root, &mut out);
    }
    out
}

/// The slots of the shadow tree `root` (of `host`) with their assigned nodes.
pub fn tree_assignments(doc: &Document, root: NodeId) -> alloc::collections::BTreeMap<NodeId, Vec<NodeId>> {
    let mut out = alloc::collections::BTreeMap::new();
    if let Some(&host) = doc.shadow_host.get(&root) {
        assign_tree(doc, host, root, &mut out);
    }
    out
}

fn assign_tree(doc: &Document, host: NodeId, root: NodeId, out: &mut alloc::collections::BTreeMap<NodeId, Vec<NodeId>>) {
    {
        let manual = doc.shadow_info.get(&root).is_some_and(|i| i.manual);
        let slots = slots_in_tree(doc, root);
        let mut lists: Vec<Vec<NodeId>> = slots.iter().map(|_| Vec::new()).collect();
        if manual {
            for (i, &s) in slots.iter().enumerate() {
                if let Some(l) = doc.manual_slots.get(&s) {
                    for &n in l {
                        if doc.nodes[n].parent == Some(host) && slots.iter().position(|t| doc.manual_slots.get(t).is_some_and(|l| l.contains(&n))) == Some(i) {
                            lists[i].push(n);
                        }
                    }
                }
            }
        } else {
            for &c in &doc.nodes[host].children {
                if !is_slottable(doc, c) {
                    continue;
                }
                let name = slottable_name(doc, c);
                if let Some(i) = slots.iter().position(|&s| slot_name(doc, s) == name) {
                    lists[i].push(c);
                }
            }
        }
        for (s, l) in slots.into_iter().zip(lists) {
            out.insert(s, l);
        }
    }
}

/// Collect the style text of one shadow tree: adopted sheets, then `<style>` elements.
fn tree_css(doc: &Document, root: NodeId, links: Option<&alloc::collections::BTreeMap<NodeId, String>>) -> String {
    let mut css = String::new();
    if let Some(text) = doc.adopted_css.get(&root) {
        css.push_str(text);
        css.push('\n');
    }
    let mut stack: Vec<NodeId> = doc.nodes[root].children.iter().rev().copied().collect();
    while let Some(id) = stack.pop() {
        if doc.nodes[id].tag() == Some("link")
            && doc.nodes[id].attribute("rel").is_some_and(|r| r.split_ascii_whitespace().any(|t| t.eq_ignore_ascii_case("stylesheet")))
        {
            if let Some(text) = doc.sheet_override.get(&id).or_else(|| links.and_then(|l| l.get(&id))) {
                css.push_str(text);
                css.push('\n');
            }
            continue;
        }
        if doc.nodes[id].tag() == Some("style") {
            let text = doc.sheet_override.get(&id).cloned().unwrap_or_else(|| doc.text_content(id).unwrap_or_default());
            css.push_str(&text);
            css.push('\n');
            continue;
        }
        if doc.nodes[id].kind == NodeKind::Fragment || doc.nodes[id].tag() == Some("template") {
            continue;
        }
        stack.extend(doc.nodes[id].children.iter().rev().copied());
    }
    css
}

pub fn compose(doc: &Document) -> Option<Composed> {
    compose_with(doc, None)
}

/// Like [`compose`], with the loaded text of `<link rel=stylesheet>` elements.
pub fn compose_with(doc: &Document, links: Option<&alloc::collections::BTreeMap<NodeId, String>>) -> Option<Composed> {
    if doc.shadow_roots.is_empty() {
        return None;
    }
    let mut d = doc.clone();
    let mut scoped = Vec::new();
    let assignments = all_assignments(doc);
    for (&host, &root) in &doc.shadow_roots {
        let css = tree_css(doc, root, links);
        if !css.trim().is_empty() {
            scoped.push((root, css));
        }
        let top: Vec<NodeId> = doc.nodes[root].children.clone();
        d.nodes[host].children = top.clone();
        for &c in &top {
            d.nodes[c].parent = Some(host);
        }
    }
    for (slot, assigned) in assignments {
        if assigned.is_empty() {
            continue;
        }
        for &a in &assigned {
            d.nodes[a].parent = Some(slot);
        }
        d.nodes[slot].children = assigned;
    }
    d.light = Some(alloc::rc::Rc::new(doc.clone()));
    Some(Composed { doc: d, scoped, css: String::new() })
}

/// Rewrite the selectors of `css` so that they only match inside shadow tree `n`.
pub fn scope_css(css: &str, n: usize) -> String {
    let mut out = String::new();
    let mut rest = css;
    while !rest.trim().is_empty() {
        let Some(open) = find_top(rest, '{') else {
            out.push_str(rest);
            break;
        };
        let prelude = rest[..open].trim();
        let Some(close) = matching_brace(rest, open) else {
            out.push_str(rest);
            break;
        };
        let body = &rest[open + 1..close];
        if let Some(at) = prelude.strip_prefix('@') {
            let name: String = at.chars().take_while(|c| c.is_ascii_alphabetic() || *c == '-').collect();
            if matches!(name.as_str(), "media" | "supports" | "layer" | "container" | "document") {
                out.push_str(&format!("{prelude} {{ {} }}\n", scope_css(body, n)));
            } else {
                out.push_str(&format!("{prelude} {{ {body} }}\n"));
            }
        } else {
            let list: Vec<String> = split_selectors(prelude).iter().map(|s| scope_selector(s, n)).collect();
            out.push_str(&format!("{} {{ {} }}\n", list.join(", "), body));
        }
        rest = &rest[close + 1..];
    }
    out
}

fn find_top(s: &str, ch: char) -> Option<usize> {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    for (i, c) in s.char_indices() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '(' => depth += 1,
            ')' => depth -= 1,
            c2 if c2 == ch && depth <= 0 => return Some(i),
            _ => {}
        }
    }
    None
}

fn matching_brace(s: &str, open: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    for (i, c) in s[open..].char_indices() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + i);
                }
            }
            _ => {}
        }
    }
    None
}

fn split_selectors(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    for (i, c) in s.char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            ',' if depth == 0 => {
                out.push(s[start..i].trim().to_string());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(s[start..].trim().to_string());
    out
}

fn replace_function(s: &str, name: &str, with: impl Fn(&str) -> String) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find(name) {
        let after = &rest[i + name.len()..];
        out.push_str(&rest[..i]);
        if let Some(inner) = after.strip_prefix('(') {
            // find matching paren
            let mut depth = 1;
            let mut end = None;
            for (j, c) in inner.char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(j);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            match end {
                Some(e) => {
                    out.push_str(&with(&inner[..e]));
                    rest = &inner[e + 1..];
                    continue;
                }
                None => {
                    out.push_str(&rest[i..]);
                    return out;
                }
            }
        }
        out.push_str(&with(""));
        rest = after;
    }
    out.push_str(rest);
    out
}

fn scope_selector(sel: &str, n: usize) -> String {
    let host_attr = format!("[data-cs-host=\"{n}\"]");
    let scope_attr = format!("[data-cs-scope=\"{n}\"]");
    if sel.contains(":host") {
        let a = replace_function(sel, ":host-context", |_| host_attr.clone());
        let a = replace_function(&a, ":host", |inner| format!("{host_attr}{inner}"));
        return a;
    }
    if sel.contains("::slotted") {
        return replace_function(sel, "::slotted", |inner| inner.to_string());
    }
    // insert the scope attribute before a trailing pseudo-element
    match sel.rfind("::") {
        Some(i) => format!("{}{}{}", &sel[..i], scope_attr, &sel[i..]),
        None => format!("{sel}{scope_attr}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html;

    #[test]
    fn selectors_are_scoped() {
        let css = scope_css(":host { display:block } :host(.x) b, p::before { color:red } @media (min-width:1px) { i { top:0 } } ::slotted(span) { margin:0 }", 3);
        assert!(css.contains("[data-cs-host=\"3\"] {"), "{css}");
        assert!(css.contains("[data-cs-host=\"3\"].x b"), "{css}");
        assert!(css.contains("p[data-cs-scope=\"3\"]::before"), "{css}");
        assert!(css.contains("i[data-cs-scope=\"3\"]"), "{css}");
        assert!(css.contains("span {"), "{css}");
    }

    #[test]
    fn slots_receive_light_children() {
        let mut doc = html::parse("<div id=h><span slot=a>A</span><b>def</b></div>");
        let host = doc.get_element_by_id("h").unwrap();
        let root = doc.push(NodeKind::Fragment, None);
        html::parse_fragment(&mut doc, root, "<p><slot name=a></slot></p><slot></slot>");
        doc.shadow_roots.insert(host, root);
        let c = compose(&doc).unwrap();
        let kids: Vec<_> = c.doc.nodes[c.doc.nodes[host].children[0]].children.clone();
        let slot_a = kids[0];
        assert_eq!(c.doc.nodes[c.doc.nodes[slot_a].children[0]].tag(), Some("span"));
    }
}
