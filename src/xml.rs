//! XML parser for XHTML documents (`application/xhtml+xml`, `.xht`/`.xhtml`).
//!
//! Unlike the HTML parser there are no implied tags and no error recovery: `<x/>` closes `x`,
//! `<![CDATA[...]]>` is text, character references follow XML (plus the XHTML DTD's named
//! entities, which browsers accept for XHTML), and the document is always in standards mode.
//! A document that is not well formed yields `None` so the caller can fall back to HTML.
use crate::dom::{Document, NodeId, NodeKind};
use alloc::{string::String, vec::Vec};

/// Does a `Content-Type` value (or a file name) say the resource is XHTML?
pub fn is_xhtml_type(content_type: &str) -> bool {
    let mime = content_type.split(';').next().unwrap_or("").trim();
    mime.eq_ignore_ascii_case("application/xhtml+xml") || mime.eq_ignore_ascii_case("application/xml") || mime.eq_ignore_ascii_case("text/xml")
}

pub fn parse(source: &str) -> Option<Document> {
    let mut doc = Document::new();
    // drop the HTML skeleton `Document::new` creates; XML builds its own tree
    let skeleton = doc.nodes[doc.root].children.clone();
    for c in skeleton {
        doc.remove(c);
    }
    doc.quirks = false;
    let mut p = Parser { s: source.as_bytes(), src: source, i: 0 };
    let mut stack: Vec<NodeId> = alloc::vec![doc.root];
    let mut root_seen = false;
    while p.i < p.s.len() {
        let parent = *stack.last().unwrap();
        if p.starts("<?") {
            p.skip_past("?>")?;
        } else if p.starts("<!--") {
            p.i += 4;
            let start = p.i;
            p.skip_past("-->")?;
            let text = &source[start..p.i - 3];
            doc.push(NodeKind::Comment(String::from(text)), Some(parent));
        } else if p.starts("<![CDATA[") {
            p.i += 9;
            let start = p.i;
            p.skip_past("]]>")?;
            if parent == doc.root {
                return None;
            }
            append_text(&mut doc, parent, &source[start..p.i - 3]);
        } else if p.starts("<!") {
            // DOCTYPE (with an optional internal subset)
            let mut depth = 0i32;
            while p.i < p.s.len() {
                match p.s[p.i] {
                    b'[' => depth += 1,
                    b']' => depth -= 1,
                    b'>' if depth <= 0 => break,
                    _ => {}
                }
                p.i += 1;
            }
            p.i += 1;
        } else if p.starts("</") {
            p.i += 2;
            let name = p.name()?;
            p.ws();
            if !p.eat(b'>') {
                return None;
            }
            let open = stack.pop()?;
            if open == doc.root || doc.nodes[open].tag() != Some(local(&name).as_str()) {
                return None;
            }
        } else if p.peek() == Some(b'<') {
            p.i += 1;
            let name = p.name()?;
            let mut attributes: Vec<(String, String)> = Vec::new();
            loop {
                p.ws();
                match p.peek()? {
                    b'/' => {
                        p.i += 1;
                        if !p.eat(b'>') {
                            return None;
                        }
                        if parent == doc.root {
                            if root_seen {
                                return None;
                            }
                            root_seen = true;
                        }
                        element(&mut doc, &name, attributes, parent);
                        break;
                    }
                    b'>' => {
                        p.i += 1;
                        if parent == doc.root && root_seen {
                            return None;
                        }
                        root_seen = true;
                        let id = element(&mut doc, &name, attributes, parent);
                        stack.push(id);
                        break;
                    }
                    _ => {
                        let an = p.name()?;
                        p.ws();
                        if !p.eat(b'=') {
                            return None;
                        }
                        p.ws();
                        let q = p.peek()?;
                        if q != b'"' && q != b'\'' {
                            return None;
                        }
                        p.i += 1;
                        let start = p.i;
                        while p.peek()? != q {
                            p.i += 1;
                        }
                        let raw = &source[start..p.i];
                        p.i += 1;
                        if an == "xmlns" || an.starts_with("xmlns:") {
                            continue;
                        }
                        // attribute value normalization: whitespace characters become spaces
                        let value: String = decode(raw).chars().map(|c| if matches!(c, '\n' | '\r' | '\t') { ' ' } else { c }).collect();
                        if !attributes.iter().any(|(k, _)| *k == an) {
                            attributes.push((local_attr(&an), value));
                        }
                    }
                }
            }
        } else {
            let start = p.i;
            while p.i < p.s.len() && p.s[p.i] != b'<' {
                p.i += 1;
            }
            let raw = &source[start..p.i];
            if parent == doc.root {
                if !raw.trim().is_empty() {
                    return None;
                }
                continue;
            }
            let text = decode(raw);
            append_text(&mut doc, parent, &text);
        }
    }
    if stack.len() != 1 || !root_seen {
        return None;
    }
    let html = doc.nodes[doc.root].children.iter().copied().find(|&c| doc.nodes[c].tag().is_some())?;
    let find = |doc: &Document, tag: &str| doc.nodes[html].children.iter().copied().find(|&c| doc.nodes[c].tag() == Some(tag));
    doc.head = find(&doc, "head").unwrap_or(html);
    doc.body = find(&doc, "body").unwrap_or(html);
    Some(doc)
}

fn local(name: &str) -> String {
    // `html:div` and `div` are the same element for our purposes; other prefixes keep their local name
    let l = name.rsplit(':').next().unwrap_or(name);
    String::from(l)
}

fn local_attr(name: &str) -> String {
    match name.split_once(':') {
        Some(("xml" | "xlink", l)) => alloc::format!("{}:{l}", name.split(':').next().unwrap()),
        Some((_, l)) => String::from(l),
        None => String::from(name),
    }
}

fn element(doc: &mut Document, name: &str, attributes: Vec<(String, String)>, parent: NodeId) -> NodeId {
    doc.push(NodeKind::Element { tag: local(name), attributes }, Some(parent))
}

fn append_text(doc: &mut Document, parent: NodeId, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(&last) = doc.nodes[parent].children.last()
        && let NodeKind::Text(t) = &mut doc.nodes[last].kind
    {
        t.push_str(text);
        return;
    }
    doc.push(NodeKind::Text(String::from(text)), Some(parent));
}

/// XML character data: `&lt;` etc., numeric references, and the HTML named entities that the
/// XHTML DTDs declare. Line ends are normalized to `\n`.
fn decode(raw: &str) -> String {
    let raw = if raw.contains('\r') { raw.replace("\r\n", "\n").replace('\r', "\n") } else { String::from(raw) };
    if !raw.contains('&') {
        return raw;
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw.as_str();
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(end) = rest[1..].find(';').map(|e| e + 1).filter(|&e| e < 40) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let name = &rest[1..end];
        let ch = if let Some(n) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
            u32::from_str_radix(n, 16).ok().and_then(char::from_u32).map(|c| { let mut s = String::new(); s.push(c); s })
        } else if let Some(n) = name.strip_prefix('#') {
            n.parse::<u32>().ok().and_then(char::from_u32).map(|c| { let mut s = String::new(); s.push(c); s })
        } else {
            match name {
                "lt" => Some(String::from("<")),
                "gt" => Some(String::from(">")),
                "amp" => Some(String::from("&")),
                "quot" => Some(String::from("\"")),
                "apos" => Some(String::from("'")),
                _ => {
                    let probe = alloc::format!("&{name};");
                    let d = crate::html::decode_entities(&probe, false);
                    if d != probe { Some(d) } else { None }
                }
            }
        };
        match ch {
            Some(s) => {
                out.push_str(&s);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

struct Parser<'a> {
    s: &'a [u8],
    src: &'a str,
    i: usize,
}

impl Parser<'_> {
    fn starts(&self, p: &str) -> bool {
        self.s[self.i..].starts_with(p.as_bytes())
    }
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }
    fn eat(&mut self, b: u8) -> bool {
        if self.peek() == Some(b) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }
    fn skip_past(&mut self, end: &str) -> Option<()> {
        let at = self.src[self.i..].find(end)?;
        self.i += at + end.len();
        Some(())
    }
    fn name(&mut self) -> Option<String> {
        let start = self.i;
        while let Some(b) = self.peek() {
            if b.is_ascii_whitespace() || matches!(b, b'/' | b'>' | b'=' | b'<' | b'"' | b'\'') {
                break;
            }
            self.i += 1;
        }
        if self.i == start {
            return None;
        }
        // names are UTF-8; the scan stops only at ASCII delimiters so the slice is on a boundary
        Some(String::from(&self.src[start..self.i]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xhtml_cdata_self_closing_and_entities() {
        let src = "<?xml version='1.0'?><!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Strict//EN\" \"x\">\n<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><style><![CDATA[ div { color: red } ]]></style></head><body><div/><p>a&nbsp;b &amp; &#x41;</p></body></html>";
        let doc = parse(src).expect("well formed");
        assert!(!doc.quirks);
        let style = doc.nodes.iter().position(|n| n.tag() == Some("style")).unwrap();
        assert_eq!(doc.text_content(style).unwrap().trim(), "div { color: red }");
        let div = doc.nodes.iter().position(|n| n.tag() == Some("div")).unwrap();
        assert!(doc.nodes[div].children.is_empty());
        let p = doc.nodes.iter().position(|n| n.tag() == Some("p")).unwrap();
        assert_eq!(doc.nodes[p].parent, Some(doc.body));
        assert_eq!(doc.text_content(p).unwrap(), "a\u{a0}b & A");
    }

    #[test]
    fn malformed_is_rejected() {
        assert!(parse("<html><body><p></body></html>").is_none());
        assert!(parse("<html></html><x/>").is_none());
    }
}
