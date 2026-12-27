//! Form control state that is not in the DOM tree: the dirty value of `<input>`/`<textarea>`,
//! value sanitization per input type, and the text selection of text controls.
use crate::dom::{Document, NodeId};
use alloc::{format, string::{String, ToString}, vec::Vec};

/// How `value` maps to the element for each input type (HTML "value mode").
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// The value is the element's own (dirty) value.
    Value,
    /// The value is the `value` attribute.
    Default,
    /// The `value` attribute, or "on".
    DefaultOn,
    /// File selection.
    Filename,
}

const TYPES: &[&str] = &[
    "hidden", "text", "search", "tel", "url", "email", "password", "date", "month", "week", "time", "datetime-local", "number", "range", "color", "checkbox", "radio", "file", "submit", "image", "reset", "button",
];

/// The input's type keyword (lowercase; unknown and missing types are `text`).
pub fn input_type(doc: &Document, id: NodeId) -> &'static str {
    let t = doc.nodes[id].attribute("type").unwrap_or("").trim().to_ascii_lowercase();
    TYPES.iter().find(|x| **x == t).copied().unwrap_or("text")
}

pub fn mode(ty: &str) -> Mode {
    match ty {
        "hidden" | "submit" | "image" | "reset" | "button" => Mode::Default,
        "checkbox" | "radio" => Mode::DefaultOn,
        "file" => Mode::Filename,
        _ => Mode::Value,
    }
}

/// Text selection APIs apply to these types (and to `<textarea>`).
pub fn selection_applies(ty: &str) -> bool {
    matches!(ty, "text" | "search" | "tel" | "url" | "password")
}

fn strip_newlines(v: &str) -> String {
    v.chars().filter(|c| *c != '\n' && *c != '\r').collect()
}

fn trim_ws(v: &str) -> &str {
    v.trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'))
}

/// HTML "valid floating-point number".
pub fn parse_number(v: &str) -> Option<f64> {
    let b = v.as_bytes();
    let mut i = 0;
    if b.first() == Some(&b'-') {
        i += 1;
    }
    let int_start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let int_digits = i - int_start;
    let mut frac_digits = 0;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let s = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        frac_digits = i - s;
        if frac_digits == 0 {
            return None;
        }
    }
    if int_digits == 0 && frac_digits == 0 {
        return None;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'-' || b[i] == b'+') {
            i += 1;
        }
        let s = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == s {
            return None;
        }
    }
    if i != b.len() {
        return None;
    }
    let n: f64 = v.parse().ok()?;
    n.is_finite().then_some(n)
}

fn days_in_month(y: u32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 { 29 } else { 28 }
        }
    }
}

fn digits(s: &str, n: usize) -> Option<u32> {
    (s.len() == n && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten()
}

fn parse_year_month(s: &str) -> Option<(u32, u32)> {
    let (y, m) = s.rsplit_once('-')?;
    if y.len() < 4 || !y.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let y: u32 = y.parse().ok()?;
    let m = digits(m, 2)?;
    (y >= 1 && (1..=12).contains(&m)).then_some((y, m))
}

pub fn valid_date(s: &str) -> bool {
    let Some((ym, d)) = s.rsplit_once('-') else { return false };
    let Some((y, m)) = parse_year_month(ym) else { return false };
    digits(d, 2).is_some_and(|d| d >= 1 && d <= days_in_month(y, m))
}

pub fn valid_month(s: &str) -> bool {
    parse_year_month(s).is_some()
}

pub fn valid_week(s: &str) -> bool {
    let Some((y, w)) = s.split_once("-W") else { return false };
    if y.len() < 4 || !y.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let Ok(year) = y.parse::<u32>() else { return false };
    let Some(w) = digits(w, 2) else { return false };
    // years starting on a Thursday (or leap years starting on Wednesday) have 53 weeks
    let jan1 = day_of_week(year, 1, 1);
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let max = if jan1 == 4 || (leap && jan1 == 3) { 53 } else { 52 };
    year >= 1 && w >= 1 && w <= max
}

/// 0 = Sunday.
fn day_of_week(y: u32, m: u32, d: u32) -> u32 {
    let t = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = if m < 3 { y - 1 } else { y };
    (y + y / 4 - y / 100 + y / 400 + t[(m - 1) as usize] + d) % 7
}

pub fn valid_time(s: &str) -> bool {
    let mut parts = s.splitn(3, ':');
    let (Some(h), Some(m)) = (parts.next(), parts.next()) else { return false };
    if !digits(h, 2).is_some_and(|h| h < 24) || !digits(m, 2).is_some_and(|m| m < 60) {
        return false;
    }
    match parts.next() {
        None => true,
        Some(sec) => {
            let (whole, frac) = match sec.split_once('.') {
                Some((w, f)) => (w, Some(f)),
                None => (sec, None),
            };
            digits(whole, 2).is_some_and(|s| s < 60) && frac.is_none_or(|f| (1..=3).contains(&f.len()) && f.bytes().all(|b| b.is_ascii_digit()))
        }
    }
}

fn format_number(n: f64) -> String {
    crate::js::value::num_to_string(n)
}

/// HTML value sanitization for `ty`; `attr` reads the element's attributes (min, max, step, multiple).
pub fn sanitize(ty: &str, v: &str, attr: &dyn Fn(&str) -> Option<String>) -> String {
    match ty {
        "text" | "search" | "tel" | "password" => strip_newlines(v),
        "url" => trim_ws(&strip_newlines(v)).to_string(),
        "email" => {
            let v = strip_newlines(v);
            if attr("multiple").is_some() {
                v.split(',').map(trim_ws).collect::<Vec<_>>().join(",")
            } else {
                trim_ws(&v).to_string()
            }
        }
        "number" => if parse_number(v).is_some() { v.to_string() } else { String::new() },
        "range" => {
            let min = attr("min").and_then(|m| parse_number(&m)).unwrap_or(0.0);
            let mut max = attr("max").and_then(|m| parse_number(&m)).unwrap_or(100.0);
            if max < min {
                max = min;
            }
            let default = if max < min { min } else { min + (max - min) / 2.0 };
            let mut n = parse_number(v).unwrap_or(default);
            n = n.clamp(min, max);
            let step = match attr("step").map(|s| s.trim().to_ascii_lowercase()) {
                Some(s) if s == "any" => None,
                Some(s) => parse_number(&s).filter(|x| *x > 0.0).or(Some(1.0)),
                None => Some(1.0),
            };
            if let Some(step) = step {
                let k = (n - min) / step;
                let mut r = crate::math::floor((k + 0.5) as f64) as f64;
                if min + r * step > max + 1e-9 {
                    r -= 1.0;
                }
                n = min + r * step;
                if parse_number(v).is_none() && (max - min) / step < 1.0 {
                    n = min;
                }
            }
            format_number(n)
        }
        "color" => {
            let ok = v.len() == 7 && v.starts_with('#') && v[1..].bytes().all(|b| b.is_ascii_hexdigit());
            if ok { v.to_ascii_lowercase() } else { "#000000".into() }
        }
        "date" => if valid_date(v) { v.to_string() } else { String::new() },
        "month" => if valid_month(v) { v.to_string() } else { String::new() },
        "week" => if valid_week(v) { v.to_string() } else { String::new() },
        "time" => if valid_time(v) { v.to_string() } else { String::new() },
        "datetime-local" => {
            let Some((d, t)) = v.split_once(['T', ' ']) else { return String::new() };
            if valid_date(d) && valid_time(t) {
                // normalized: 'T' separator, shortest time
                let t = t.trim_end_matches(".000").trim_end_matches(":00");
                let t = if t.len() < 5 { format!("{t}:00") } else { t.to_string() };
                format!("{d}T{t}")
            } else {
                String::new()
            }
        }
        _ => v.to_string(),
    }
}

impl Document {
    /// The current value of an `<input>` or `<textarea>` (other elements: the `value` attribute).
    pub fn control_value(&self, id: NodeId) -> String {
        let n = &self.nodes[id];
        match n.tag() {
            Some("textarea") => self.values.get(&id).cloned().unwrap_or_else(|| {
                let t = self.text_content(id).unwrap_or_default();
                // the newline right after <textarea> is not part of the value; CR LF become LF
                t.replace("\r\n", "\n").replace('\r', "\n")
            }),
            Some("input") => {
                let ty = input_type(self, id);
                match mode(ty) {
                    Mode::Value => {
                        let raw = self.values.get(&id).cloned().unwrap_or_else(|| n.attribute("value").unwrap_or("").to_string());
                        let attr = |k: &str| n.attribute(k).map(|s| s.to_string());
                        sanitize(ty, &raw, &attr)
                    }
                    Mode::Default => n.attribute("value").unwrap_or("").to_string(),
                    Mode::DefaultOn => n.attribute("value").unwrap_or("on").to_string(),
                    Mode::Filename => String::new(),
                }
            }
            _ => n.attribute("value").unwrap_or("").to_string(),
        }
    }

    /// Sets the dirty value of a text control and puts the cursor at the end when it changed.
    pub fn set_control_value(&mut self, id: NodeId, v: &str) {
        let old = self.control_value(id);
        self.values.insert(id, v.to_string());
        let new = self.control_value(id);
        if old != new {
            let len = new.encode_utf16().count() as u32;
            self.selections.insert(id, (len, len, 0));
        }
    }

    /// (start, end, direction 0 none / 1 forward / 2 backward) in UTF-16 units, clamped to the value.
    pub fn selection(&self, id: NodeId) -> (u32, u32, u8) {
        let len = self.control_value(id).encode_utf16().count() as u32;
        let (s, e, d) = self.selections.get(&id).copied().unwrap_or((0, 0, 0));
        (s.min(len), e.min(len), d)
    }
}
