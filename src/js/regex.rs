//! ECMAScript regular expressions (ECMA-262 2025 §22.2): a validating parser for the full
//! grammar (Annex B in non-unicode mode, `u` and `v` modes, named groups including duplicates
//! in different alternatives, modifiers `(?i:...)`, lookbehind, property escapes over Unicode 17
//! tables, `v`-mode set operations and strings) compiled to a backtracking VM that runs over
//! UTF-16 code units (code points in unicode mode).
use super::unicode_tables as ut;
use alloc::{
    boxed::Box,
    format,
    rc::Rc,
    string::{String, ToString},
    vec,
    vec::Vec,
};

// ---------------------------------------------------------------------------
// Character sets
// ---------------------------------------------------------------------------

/// A set of code points as sorted, non-overlapping inclusive ranges, plus strings (v mode).
#[derive(Clone, Default, Debug, PartialEq)]
pub struct CharSet {
    pub ranges: Vec<(u32, u32)>,
    pub strings: Vec<Vec<u32>>,
}

impl CharSet {
    fn single(c: u32) -> CharSet {
        CharSet { ranges: vec![(c, c)], strings: Vec::new() }
    }
    fn range(a: u32, b: u32) -> CharSet {
        CharSet { ranges: vec![(a, b)], strings: Vec::new() }
    }
    fn from_ranges(mut r: Vec<(u32, u32)>) -> CharSet {
        r.sort_unstable();
        let mut out: Vec<(u32, u32)> = Vec::with_capacity(r.len());
        for (a, b) in r {
            if let Some(last) = out.last_mut() {
                if a <= last.1.saturating_add(1) {
                    last.1 = last.1.max(b);
                    continue;
                }
            }
            out.push((a, b));
        }
        CharSet { ranges: out, strings: Vec::new() }
    }
    fn table(name: &str) -> Option<CharSet> {
        let i = ut::INDEX.binary_search_by(|e| e.0.cmp(name)).ok()?;
        let (_, s, n) = ut::INDEX[i];
        let r = (s..s + n).map(|k| (ut::RANGES[2 * k as usize], ut::RANGES[2 * k as usize + 1])).collect();
        Some(CharSet { ranges: r, strings: Vec::new() })
    }
    pub fn contains(&self, c: u32) -> bool {
        self.ranges.binary_search_by(|&(a, b)| if c < a { core::cmp::Ordering::Greater } else if c > b { core::cmp::Ordering::Less } else { core::cmp::Ordering::Equal }).is_ok()
    }
    fn union(&self, o: &CharSet) -> CharSet {
        let mut r = self.ranges.clone();
        r.extend_from_slice(&o.ranges);
        let mut s = CharSet::from_ranges(r);
        s.strings = self.strings.clone();
        for x in &o.strings {
            if !s.strings.contains(x) {
                s.strings.push(x.clone());
            }
        }
        s
    }
    fn complement(&self) -> CharSet {
        let mut out = Vec::new();
        let mut next = 0u32;
        for &(a, b) in &self.ranges {
            if a > next {
                out.push((next, a - 1));
            }
            next = b + 1;
        }
        if next <= 0x10ffff {
            out.push((next, 0x10ffff));
        }
        CharSet { ranges: out, strings: Vec::new() }
    }
    fn intersect(&self, o: &CharSet) -> CharSet {
        let mut out = Vec::new();
        let (mut i, mut j) = (0, 0);
        while i < self.ranges.len() && j < o.ranges.len() {
            let (a1, b1) = self.ranges[i];
            let (a2, b2) = o.ranges[j];
            let (lo, hi) = (a1.max(a2), b1.min(b2));
            if lo <= hi {
                out.push((lo, hi));
            }
            if b1 < b2 {
                i += 1;
            } else {
                j += 1;
            }
        }
        let mut s = CharSet { ranges: out, strings: Vec::new() };
        for x in &self.strings {
            if o.strings.contains(x) {
                s.strings.push(x.clone());
            }
        }
        s
    }
    fn subtract(&self, o: &CharSet) -> CharSet {
        let mut s = self.intersect(&o.complement());
        s.strings = self.strings.iter().filter(|x| !o.strings.contains(x)).cloned().collect();
        s
    }
    /// Single-code-point strings become plain members (v mode).
    fn normalize(mut self) -> CharSet {
        let mut extra = Vec::new();
        self.strings.retain(|s| {
            if s.len() == 1 {
                extra.push((s[0], s[0]));
                false
            } else {
                true
            }
        });
        if !extra.is_empty() {
            let mut r = self.ranges.clone();
            r.extend(extra);
            let strings = core::mem::take(&mut self.strings);
            self = CharSet::from_ranges(r);
            self.strings = strings;
        }
        self
    }
}

// ---------------------------------------------------------------------------
// Case folding
// ---------------------------------------------------------------------------

/// Simple case folding (u/v mode Canonicalize).
fn scf(c: u32) -> u32 {
    match ut::FOLD.binary_search_by(|e| e.0.cmp(&c)) {
        Ok(i) => ut::FOLD[i].1,
        Err(_) => c,
    }
}

/// Non-unicode Canonicalize: toUppercase when it maps to a single code unit, not into ASCII.
fn canon_legacy(c: u32) -> u32 {
    if c < 128 {
        return if (b'a' as u32..=b'z' as u32).contains(&c) { c - 32 } else { c };
    }
    let Some(ch) = char::from_u32(c) else { return c };
    let mut u = ch.to_uppercase();
    match (u.next(), u.next()) {
        (Some(x), None) => {
            let x = x as u32;
            if x > 0xffff || x < 128 { c } else { x }
        }
        _ => c,
    }
}

fn canon(c: u32, unicode: bool) -> u32 {
    if unicode { scf(c) } else { canon_legacy(c) }
}

/// Code points that canonicalize to the same value as `c` (including `c`).
fn case_orbit(c: u32, unicode: bool) -> Vec<u32> {
    let k = canon(c, unicode);
    let mut out = vec![c];
    if k != c {
        out.push(k);
    }
    // everything that folds to k
    for &(from, to) in ut::FOLD.iter() {
        if (to == k || to == scf(c)) && !out.contains(&from) {
            out.push(from);
        }
    }
    if let Some(ch) = char::from_u32(c) {
        for x in ch.to_lowercase().chain(ch.to_uppercase()) {
            let x = x as u32;
            if !out.contains(&x) {
                out.push(x);
            }
        }
    }
    out.retain(|&x| canon(x, unicode) == k);
    out
}

/// Close a set under case-insensitive equivalence (for class membership tests).
fn case_close(set: &CharSet, unicode: bool) -> CharSet {
    let mut extra = Vec::new();
    for &(a, b) in &set.ranges {
        if b - a > 0x2000 {
            // large ranges: fold the cased parts only
            for &(from, to) in ut::FOLD.iter() {
                if from >= a && from <= b {
                    extra.push((to, to));
                }
                if to >= a && to <= b {
                    extra.push((from, from));
                }
            }
            continue;
        }
        for c in a..=b {
            for x in case_orbit(c, unicode) {
                if x != c {
                    extra.push((x, x));
                }
            }
        }
    }
    if extra.is_empty() {
        return set.clone();
    }
    let mut r = set.ranges.clone();
    r.extend(extra);
    let mut s = CharSet::from_ranges(r);
    s.strings = set.strings.clone();
    s
}

// ---------------------------------------------------------------------------
// AST
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Mods {
    icase: bool,
    multiline: bool,
    dot_all: bool,
}

#[derive(Debug)]
enum Node {
    Empty,
    Char(u32, Mods),
    Set(Box<CharSet>, bool, Mods),
    Dot(Mods),
    Start(Mods),
    End(Mods),
    EndZ,
    WordB(bool, Mods),
    Group(Box<Node>, Option<usize>),
    Seq(Vec<Node>),
    Alt(Vec<Node>),
    Repeat { node: Box<Node>, min: u32, max: Option<u32>, greedy: bool, first_cap: usize, last_cap: usize },
    BackRef(Vec<usize>, Mods),
    Look { node: Box<Node>, ahead: bool, neg: bool },
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

struct Parser<'a> {
    p: &'a [u32],
    pos: usize,
    unicode: bool,
    vmode: bool,
    named: bool,
    ncap: usize,
    names: Vec<(String, usize)>,
    /// alternative path of each named group, for the duplicate-name rule
    name_paths: Vec<(String, Vec<(usize, usize)>)>,
    path: Vec<(usize, usize)>,
    alt_counter: usize,
    backref_names: Vec<String>,
    max_backref: usize,
    total_caps: usize,
    mods: Mods,
}

type PR<T> = Result<T, String>;

fn is_syntax_char(c: u32) -> bool {
    matches!(char::from_u32(c), Some('^' | '$' | '\\' | '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|'))
}

fn is_id_start(c: u32) -> bool {
    c == '$' as u32 || c == '_' as u32 || CharSet::table("ID_Start").is_some_and(|s| s.contains(c))
}

fn is_id_continue(c: u32) -> bool {
    c == '$' as u32 || c == 0x200c || c == 0x200d || CharSet::table("ID_Continue").is_some_and(|s| s.contains(c))
}

fn digit_set() -> CharSet {
    CharSet::range('0' as u32, '9' as u32)
}

fn word_set(icase_unicode: bool) -> CharSet {
    let mut s = CharSet::from_ranges(vec![('0' as u32, '9' as u32), ('A' as u32, 'Z' as u32), ('_' as u32, '_' as u32), ('a' as u32, 'z' as u32)]);
    if icase_unicode {
        s = s.union(&CharSet::from_ranges(vec![(0x17f, 0x17f), (0x212a, 0x212a)]));
    }
    s
}

fn space_set() -> CharSet {
    CharSet::from_ranges(vec![(9, 13), (0x20, 0x20), (0xa0, 0xa0), (0x1680, 0x1680), (0x2000, 0x200a), (0x2028, 0x2029), (0x202f, 0x202f), (0x205f, 0x205f), (0x3000, 0x3000), (0xfeff, 0xfeff)])
}

/// The set named by `\p{name}` / `\p{name=value}`; `Err` for unknown names.
fn property_set(name: &str, value: Option<&str>, vmode: bool) -> PR<CharSet> {
    fn lookup(tbl: &[(&'static str, &'static str)], k: &str) -> Option<&'static str> {
        tbl.iter().find(|e| e.0 == k).map(|e| e.1)
    }
    match value {
        Some(v) => {
            let prefix = match name {
                "General_Category" | "gc" => "gc",
                "Script" | "sc" => "sc",
                "Script_Extensions" | "scx" => "scx",
                _ => return Err(format!("Invalid property name '{name}'")),
            };
            let short = if prefix == "gc" { lookup(&ut::GC_ALIASES, v) } else { lookup(&ut::SC_ALIASES, v) };
            let short = short.ok_or_else(|| format!("Invalid property value '{v}'"))?;
            CharSet::table(&format!("{prefix}={short}")).ok_or_else(|| format!("Invalid property value '{v}'"))
        }
        None => {
            if let Some(short) = lookup(&ut::GC_ALIASES, name) {
                return CharSet::table(&format!("gc={short}")).ok_or_else(|| "Invalid property name".into());
            }
            if let Some(long) = lookup(&ut::BINARY_ALIASES, name) {
                return Ok(match long {
                    "Any" => CharSet::range(0, 0x10ffff),
                    "ASCII" => CharSet::range(0, 0x7f),
                    "Assigned" => CharSet::table("gc=Cn").map(|s| s.complement()).unwrap_or_default(),
                    l => CharSet::table(l).ok_or_else(|| String::from("Invalid property name"))?,
                });
            }
            if vmode {
                if let Some(&(_, s, n)) = ut::STRING_PROPS.iter().find(|e| e.0 == name) {
                    let mut set = CharSet::default();
                    let mut cur = Vec::new();
                    for &x in &ut::SEQS[s as usize..(s + n) as usize] {
                        if x == 0 {
                            set.strings.push(core::mem::take(&mut cur));
                        } else {
                            cur.push(x);
                        }
                    }
                    return Ok(set.normalize());
                }
            }
            Err(format!("Invalid property name '{name}'"))
        }
    }
}

fn is_string_property(name: &str) -> bool {
    ut::STRING_PROPS.iter().any(|e| e.0 == name)
}

/// Count capturing groups (for deciding whether `\N` is a backreference).
fn count_groups(p: &[u32]) -> (usize, bool) {
    let mut n = 0;
    let mut named = false;
    let mut i = 0;
    let mut depth = 0;
    while i < p.len() {
        match char::from_u32(p[i]) {
            Some('\\') => i += 1,
            Some('[') => depth += 1,
            Some(']') if depth > 0 => depth -= 1,
            Some('(') if depth == 0 => {
                if p.get(i + 1) != Some(&('?' as u32)) {
                    n += 1;
                } else if p.get(i + 2) == Some(&('<' as u32)) && !matches!(p.get(i + 3).and_then(|c| char::from_u32(*c)), Some('=' | '!')) {
                    n += 1;
                    named = true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    (n, named)
}

impl Parser<'_> {
    fn peek(&self) -> Option<u32> {
        self.p.get(self.pos).copied()
    }
    fn peek_at(&self, k: usize) -> Option<u32> {
        self.p.get(self.pos + k).copied()
    }
    fn is(&self, c: char) -> bool {
        self.peek() == Some(c as u32)
    }
    fn eat(&mut self, c: char) -> bool {
        if self.is(c) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn err<T>(&self, m: &str) -> PR<T> {
        Err(String::from(m))
    }

    fn disjunction(&mut self) -> PR<Node> {
        self.alt_counter += 1;
        let alt_id = self.alt_counter;
        let mut alts = Vec::new();
        let mut k = 0;
        loop {
            self.path.push((alt_id, k));
            let s = self.alternative();
            self.path.pop();
            alts.push(s?);
            if !self.eat('|') {
                break;
            }
            k += 1;
        }
        Ok(if alts.len() == 1 { alts.pop().expect("one") } else { Node::Alt(alts) })
    }

    fn alternative(&mut self) -> PR<Node> {
        let mut items = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' as u32 || c == ')' as u32 {
                break;
            }
            let caps_before = self.ncap;
            let (atom, quantifiable) = self.term()?;
            let atom = self.quantifier(atom, quantifiable, caps_before)?;
            items.push(atom);
        }
        Ok(match items.len() {
            0 => Node::Empty,
            1 => items.pop().expect("one"),
            _ => Node::Seq(items),
        })
    }

    /// Parses `{n}`, `{n,}`, `{n,m}` at the cursor; None (cursor unchanged) when not a quantifier.
    fn braces(&mut self) -> PR<Option<(u32, Option<u32>)>> {
        let save = self.pos;
        if !self.eat('{') {
            return Ok(None);
        }
        let num = |me: &mut Self| -> Option<u64> {
            let st = me.pos;
            let mut n: u64 = 0;
            while let Some(d) = me.peek().and_then(|c| char::from_u32(c)).and_then(|c| c.to_digit(10)) {
                n = n.saturating_mul(10).saturating_add(d as u64);
                me.pos += 1;
            }
            if me.pos == st { None } else { Some(n) }
        };
        let Some(lo) = num(self) else {
            self.pos = save;
            return Ok(None);
        };
        let hi = if self.eat(',') {
            if self.is('}') {
                None
            } else {
                match num(self) {
                    Some(h) => Some(h),
                    None => {
                        self.pos = save;
                        return Ok(None);
                    }
                }
            }
        } else {
            Some(lo)
        };
        if !self.eat('}') {
            self.pos = save;
            return Ok(None);
        }
        let clamp = |x: u64| x.min(u32::MAX as u64) as u32;
        if let Some(h) = hi {
            if h < lo {
                return self.err("numbers out of order in {} quantifier");
            }
        }
        Ok(Some((clamp(lo), hi.map(clamp))))
    }

    fn quantifier(&mut self, atom: Node, quantifiable: bool, caps_before: usize) -> PR<Node> {
        let (min, max) = match self.peek().and_then(char::from_u32) {
            Some('*') => {
                self.pos += 1;
                (0, None)
            }
            Some('+') => {
                self.pos += 1;
                (1, None)
            }
            Some('?') => {
                self.pos += 1;
                (0, Some(1))
            }
            Some('{') => match self.braces()? {
                Some(q) => q,
                None => {
                    if self.unicode {
                        return self.err("Incomplete quantifier");
                    }
                    return Ok(atom);
                }
            },
            _ => return Ok(atom),
        };
        if !quantifiable {
            return self.err("Nothing to repeat");
        }
        let greedy = !self.eat('?');
        Ok(Node::Repeat { node: Box::new(atom), min, max, greedy, first_cap: caps_before + 1, last_cap: self.ncap })
    }

    /// One term: (node, quantifiable).
    fn term(&mut self) -> PR<(Node, bool)> {
        let c = self.peek().expect("term");
        let m = self.mods;
        match char::from_u32(c) {
            Some('^') => {
                self.pos += 1;
                Ok((Node::Start(m), false))
            }
            Some('$') => {
                self.pos += 1;
                Ok((Node::End(m), false))
            }
            Some('.') => {
                self.pos += 1;
                Ok((Node::Dot(m), true))
            }
            Some('(') => self.group(),
            Some('[') => {
                self.pos += 1;
                let (set, neg) = if self.vmode { self.class_v()? } else { self.class_legacy()? };
                Ok((Node::Set(Box::new(set), neg, m), true))
            }
            Some('\\') => {
                self.pos += 1;
                self.atom_escape()
            }
            Some('*' | '+' | '?') => self.err("Nothing to repeat"),
            Some('{') => {
                if self.unicode {
                    return self.err("Lone quantifier brackets");
                }
                if self.braces()?.is_some() {
                    return self.err("Nothing to repeat");
                }
                self.pos += 1;
                Ok((Node::Char(c, m), true))
            }
            Some('}' | ']') if self.unicode => self.err("Lone quantifier brackets"),
            _ => {
                self.pos += 1;
                Ok((Node::Char(self.surrogate_pair(c), m), true))
            }
        }
    }

    /// In unicode mode a literal high surrogate followed by a low one is one code point.
    fn surrogate_pair(&mut self, c: u32) -> u32 {
        if self.unicode && (0xd800..0xdc00).contains(&c) {
            if let Some(lo) = self.peek() {
                if (0xdc00..0xe000).contains(&lo) {
                    self.pos += 1;
                    return 0x10000 + ((c - 0xd800) << 10) + (lo - 0xdc00);
                }
            }
        }
        c
    }

    fn group_name(&mut self) -> PR<String> {
        // after `<`
        let mut name = String::new();
        let mut first = true;
        loop {
            let c = match self.peek() {
                Some(c) if c == '>' as u32 => {
                    self.pos += 1;
                    break;
                }
                Some(c) if c == '\\' as u32 => {
                    self.pos += 1;
                    if !self.eat('u') {
                        return self.err("Invalid capture group name");
                    }
                    self.unicode_escape_in_name()?
                }
                Some(c) => {
                    self.pos += 1;
                    // surrogate pairs written literally
                    if (0xd800..0xdc00).contains(&c) {
                        match self.peek() {
                            Some(lo) if (0xdc00..0xe000).contains(&lo) => {
                                self.pos += 1;
                                0x10000 + ((c - 0xd800) << 10) + (lo - 0xdc00)
                            }
                            _ => c,
                        }
                    } else {
                        c
                    }
                }
                None => return self.err("Invalid capture group name"),
            };
            let ok = if first { is_id_start(c) } else { is_id_continue(c) };
            if !ok {
                return self.err("Invalid capture group name");
            }
            name.push(char::from_u32(c).ok_or("Invalid capture group name")?);
            first = false;
        }
        if name.is_empty() {
            return self.err("Invalid capture group name");
        }
        Ok(name)
    }

    fn hex(&mut self, n: usize) -> Option<u32> {
        let mut v = 0u32;
        for k in 0..n {
            let d = char::from_u32(self.peek_at(k)?)?.to_digit(16)?;
            v = v * 16 + d;
        }
        self.pos += n;
        Some(v)
    }

    fn unicode_escape_in_name(&mut self) -> PR<u32> {
        if self.eat('{') {
            let st = self.pos;
            let mut v: u32 = 0;
            while let Some(d) = self.peek().and_then(char::from_u32).and_then(|c| c.to_digit(16)) {
                v = v.saturating_mul(16).saturating_add(d);
                self.pos += 1;
            }
            if self.pos == st || !self.eat('}') || v > 0x10ffff {
                return self.err("Invalid Unicode escape");
            }
            return Ok(v);
        }
        let Some(hi) = self.hex(4) else { return self.err("Invalid Unicode escape") };
        if (0xd800..0xdc00).contains(&hi) && self.peek() == Some('\\' as u32) && self.peek_at(1) == Some('u' as u32) {
            let save = self.pos;
            self.pos += 2;
            if let Some(lo) = self.hex(4) {
                if (0xdc00..0xe000).contains(&lo) {
                    return Ok(0x10000 + ((hi - 0xd800) << 10) + (lo - 0xdc00));
                }
            }
            self.pos = save;
        }
        Ok(hi)
    }

    fn group(&mut self) -> PR<(Node, bool)> {
        self.pos += 1; // (
        if self.eat('?') {
            let c = self.peek().and_then(char::from_u32);
            match c {
                Some(':') => {
                    self.pos += 1;
                    let n = self.disjunction()?;
                    self.close()?;
                    Ok((Node::Group(Box::new(n), None), true))
                }
                Some('=' | '!') => {
                    self.pos += 1;
                    let n = self.disjunction()?;
                    self.close()?;
                    Ok((Node::Look { node: Box::new(n), ahead: true, neg: c == Some('!') }, !self.unicode))
                }
                Some('<') if matches!(self.peek_at(1).and_then(char::from_u32), Some('=' | '!')) => {
                    let neg = self.peek_at(1) == Some('!' as u32);
                    self.pos += 2;
                    let n = self.disjunction()?;
                    self.close()?;
                    Ok((Node::Look { node: Box::new(n), ahead: false, neg }, false))
                }
                Some('<') => {
                    self.pos += 1;
                    let name = self.group_name()?;
                    // duplicates only in different alternatives
                    for (n, p) in &self.name_paths {
                        if *n == name {
                            let disjoint = p.iter().any(|(a, k)| self.path.iter().any(|(b, j)| a == b && k != j));
                            if !disjoint {
                                return self.err("Duplicate capture group name");
                            }
                        }
                    }
                    self.name_paths.push((name.clone(), self.path.clone()));
                    self.ncap += 1;
                    let idx = self.ncap;
                    self.names.push((name, idx));
                    let n = self.disjunction()?;
                    self.close()?;
                    Ok((Node::Group(Box::new(n), Some(idx)), true))
                }
                Some('i' | 'm' | 's' | '-') => {
                    // modifiers (?ims-ims:...)
                    let mut add = String::new();
                    let mut remove = String::new();
                    let mut minus = false;
                    loop {
                        match self.peek().and_then(char::from_u32) {
                            Some(f @ ('i' | 'm' | 's')) => {
                                self.pos += 1;
                                let t = if minus { &mut remove } else { &mut add };
                                if t.contains(f) {
                                    return self.err("Repeated flag in modifiers");
                                }
                                t.push(f);
                            }
                            Some('-') if !minus => {
                                self.pos += 1;
                                minus = true;
                            }
                            Some(':') => {
                                self.pos += 1;
                                break;
                            }
                            _ => return self.err("Invalid group"),
                        }
                    }
                    if add.chars().any(|f| remove.contains(f)) || (minus && add.is_empty() && remove.is_empty()) {
                        return self.err("Invalid modifiers");
                    }
                    let saved = self.mods;
                    for f in add.chars() {
                        match f {
                            'i' => self.mods.icase = true,
                            'm' => self.mods.multiline = true,
                            _ => self.mods.dot_all = true,
                        }
                    }
                    for f in remove.chars() {
                        match f {
                            'i' => self.mods.icase = false,
                            'm' => self.mods.multiline = false,
                            _ => self.mods.dot_all = false,
                        }
                    }
                    let n = self.disjunction();
                    self.mods = saved;
                    let n = n?;
                    self.close()?;
                    Ok((Node::Group(Box::new(n), None), true))
                }
                _ => self.err("Invalid group"),
            }
        } else {
            self.ncap += 1;
            let idx = self.ncap;
            let n = self.disjunction()?;
            self.close()?;
            Ok((Node::Group(Box::new(n), Some(idx)), true))
        }
    }

    fn close(&mut self) -> PR<()> {
        if self.eat(')') { Ok(()) } else { self.err("Unterminated group") }
    }

    fn decimal(&mut self) -> u64 {
        let mut n: u64 = 0;
        while let Some(d) = self.peek().and_then(char::from_u32).and_then(|c| c.to_digit(10)) {
            n = n.saturating_mul(10).saturating_add(d as u64);
            self.pos += 1;
        }
        n
    }

    fn atom_escape(&mut self) -> PR<(Node, bool)> {
        let m = self.mods;
        let Some(c) = self.peek() else { return self.err("\\ at end of pattern") };
        let ch = char::from_u32(c);
        match ch {
            Some('b') => {
                self.pos += 1;
                Ok((Node::WordB(true, m), false))
            }
            Some('B') => {
                self.pos += 1;
                Ok((Node::WordB(false, m), false))
            }
            Some('A') if self.unicode || self.vmode => {
                self.pos += 1;
                Ok((Node::Start(Mods { multiline: false, ..m }), false))
            }
            Some('z') if self.unicode || self.vmode => {
                self.pos += 1;
                Ok((Node::End(Mods { multiline: false, ..m }), false))
            }
            Some('Z') if self.unicode || self.vmode => {
                self.pos += 1;
                Ok((Node::EndZ, false))
            }
            Some('1'..='9') => {
                let save = self.pos;
                let n = self.decimal();
                if (n as usize) <= self.total_caps {
                    self.max_backref = self.max_backref.max(n as usize);
                    return Ok((Node::BackRef(vec![n as usize], m), true));
                }
                if self.unicode {
                    return self.err("Invalid escape");
                }
                // Annex B: legacy octal escape or identity escape
                self.pos = save;
                if c >= '8' as u32 {
                    self.pos += 1;
                    return Ok((Node::Char(c, m), true));
                }
                Ok((Node::Char(self.legacy_octal(), m), true))
            }
            Some('k') => {
                self.pos += 1;
                if self.unicode || self.named {
                    if !self.eat('<') {
                        return self.err("Invalid named reference");
                    }
                    let name = self.group_name()?;
                    self.backref_names.push(name);
                    return Ok((self.named_ref(), true));
                }
                Ok((Node::Char('k' as u32, m), true))
            }
            _ => {
                let set = self.class_escape_set()?;
                match set {
                    Some((s, neg)) => Ok((Node::Set(Box::new(s), neg, m), true)),
                    None => {
                        let v = self.char_escape(false)?;
                        Ok((Node::Char(v, m), true))
                    }
                }
            }
        }
    }

    /// Placeholder: named backreferences are resolved after parsing.
    fn named_ref(&self) -> Node {
        Node::BackRef(vec![usize::MAX - self.backref_names.len() + 1], self.mods)
    }

    fn legacy_octal(&mut self) -> u32 {
        let d = |me: &Self, k: usize| me.peek_at(k).and_then(char::from_u32).and_then(|c| c.to_digit(8));
        let a = d(self, 0).unwrap_or(0);
        self.pos += 1;
        let Some(b) = d(self, 0) else { return a };
        if a <= 3 {
            self.pos += 1;
            match d(self, 0) {
                Some(c) => {
                    self.pos += 1;
                    a * 64 + b * 8 + c
                }
                None => a * 8 + b,
            }
        } else {
            self.pos += 1;
            a * 8 + b
        }
    }

    /// `\d \D \s \S \w \W \p{..} \P{..}` after the backslash: (set, negated).
    fn class_escape_set(&mut self) -> PR<Option<(CharSet, bool)>> {
        let c = self.peek().and_then(char::from_u32);
        let iu = self.mods.icase && self.unicode;
        let r = match c {
            Some('d') => (digit_set(), false),
            Some('D') => (digit_set(), true),
            Some('s') => (space_set(), false),
            Some('S') => (space_set(), true),
            Some('w') => (word_set(iu), false),
            Some('W') => (word_set(iu), true),
            Some(p @ ('p' | 'P')) if self.unicode => {
                self.pos += 1;
                if !self.eat('{') {
                    return self.err("Invalid property name");
                }
                let st = self.pos;
                while let Some(x) = self.peek() {
                    if x == '}' as u32 {
                        break;
                    }
                    self.pos += 1;
                }
                if !self.is('}') {
                    return self.err("Invalid property name");
                }
                let body: String = self.p[st..self.pos].iter().filter_map(|&x| char::from_u32(x)).collect();
                self.pos += 1;
                if body.chars().any(|ch| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '=')) {
                    return self.err("Invalid property name");
                }
                let (name, value) = match body.split_once('=') {
                    Some((n, v)) => (n, Some(v)),
                    None => (body.as_str(), None),
                };
                if name.is_empty() || value.is_some_and(|v| v.is_empty() || v.contains('=')) {
                    return self.err("Invalid property name");
                }
                if value.is_none() && is_string_property(name) && (p == 'P' || !self.vmode) {
                    return self.err("Invalid property name");
                }
                let set = property_set(name, value, self.vmode)?;
                return Ok(Some((set, p == 'P')));
            }
            _ => return Ok(None),
        };
        self.pos += 1;
        Ok(Some(r))
    }

    /// A character escape after `\` (CharacterEscape / ClassEscape character forms).
    fn char_escape(&mut self, in_class: bool) -> PR<u32> {
        let c = self.peek().expect("escape");
        self.pos += 1;
        let ch = char::from_u32(c);
        Ok(match ch {
            Some('t') => 9,
            Some('n') => 10,
            Some('v') => 11,
            Some('f') => 12,
            Some('r') => 13,
            Some('0') if !self.peek().and_then(char::from_u32).is_some_and(|d| d.is_ascii_digit()) => 0,
            Some('0'..='7') if !self.unicode => {
                self.pos -= 1;
                self.legacy_octal()
            }
            Some('c') => {
                match self.peek().and_then(char::from_u32) {
                    Some(l) if l.is_ascii_alphabetic() => {
                        self.pos += 1;
                        (l as u32) % 32
                    }
                    Some(l) if in_class && !self.unicode && (l.is_ascii_digit() || l == '_') => {
                        self.pos += 1;
                        (l as u32) % 32
                    }
                    _ => {
                        if self.unicode {
                            return self.err("Invalid unicode escape");
                        }
                        self.pos -= 1;
                        '\\' as u32
                    }
                }
            }
            Some('x') => match self.hex(2) {
                Some(v) => v,
                None => {
                    if self.unicode {
                        return self.err("Invalid escape");
                    }
                    'x' as u32
                }
            },
            Some('u') => {
                if self.unicode {
                    self.unicode_escape_in_name()?
                } else {
                    self.hex(4).unwrap_or('u' as u32)
                }
            }
            Some('-') if in_class && self.unicode => '-' as u32,
            Some('b') if in_class => 8,
            _ => {
                if self.unicode {
                    if is_syntax_char(c) || c == '/' as u32 {
                        c
                    } else {
                        return self.err("Invalid escape");
                    }
                } else if c == 'k' as u32 && self.named {
                    return self.err("Invalid named reference");
                } else {
                    self.surrogate_pair(c)
                }
            }
        })
    }

    // ---- legacy / u-mode classes ----

    fn class_legacy(&mut self) -> PR<(CharSet, bool)> {
        let neg = self.eat('^');
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        let mut negs: Vec<CharSet> = Vec::new();
        loop {
            if self.eat(']') {
                break;
            }
            if self.peek().is_none() {
                return self.err("Unterminated character class");
            }
            let a = self.class_atom()?;
            if self.is('-') && self.peek_at(1).is_some_and(|c| c != ']' as u32) {
                self.pos += 1;
                let b = self.class_atom()?;
                match (&a, &b) {
                    (ClassAtom::Char(x), ClassAtom::Char(y)) => {
                        if x > y {
                            return self.err("Range out of order in character class");
                        }
                        ranges.push((*x, *y));
                    }
                    _ => {
                        if self.unicode {
                            return self.err("Invalid character class");
                        }
                        // Annex B: class escapes in a range are taken literally with '-'
                        for at in [a, b] {
                            self.add_atom(at, &mut ranges, &mut negs);
                        }
                        ranges.push(('-' as u32, '-' as u32));
                    }
                }
                continue;
            }
            self.add_atom(a, &mut ranges, &mut negs);
        }
        let mut set = CharSet::from_ranges(ranges);
        for n in negs {
            set = set.union(&n);
        }
        Ok((set, neg))
    }

    fn add_atom(&self, a: ClassAtom, ranges: &mut Vec<(u32, u32)>, sets: &mut Vec<CharSet>) {
        match a {
            ClassAtom::Char(c) => ranges.push((c, c)),
            ClassAtom::Set(s, false) => ranges.extend(s.ranges),
            ClassAtom::Set(s, true) => sets.push(s.complement()),
        }
    }

    fn class_atom(&mut self) -> PR<ClassAtom> {
        let c = self.peek().expect("class atom");
        if c == '\\' as u32 {
            self.pos += 1;
            if self.peek().is_none() {
                return self.err("\\ at end of pattern");
            }
            if let Some((s, neg)) = self.class_escape_set()? {
                return Ok(ClassAtom::Set(s, neg));
            }
            // \k in a class (Annex B identity)
            if !self.unicode && self.is('k') {
                self.pos += 1;
                return Ok(ClassAtom::Char('k' as u32));
            }
            return Ok(ClassAtom::Char(self.char_escape(true)?));
        }
        self.pos += 1;
        Ok(ClassAtom::Char(self.surrogate_pair(c)))
    }

    // ---- v-mode classes ----

    fn class_v(&mut self) -> PR<(CharSet, bool)> {
        // after '['
        let neg = self.eat('^');
        let set = self.class_set_expression()?;
        if neg && !set.strings.is_empty() {
            return self.err("Negated character class may contain strings");
        }
        Ok((set, neg))
    }

    fn reserved_double(&self) -> bool {
        let (Some(a), Some(b)) = (self.peek(), self.peek_at(1)) else { return false };
        a == b && matches!(char::from_u32(a), Some('&' | '!' | '#' | '$' | '%' | '*' | '+' | ',' | '.' | ':' | ';' | '<' | '=' | '>' | '?' | '@' | '^' | '`' | '~'))
    }

    /// ClassSetExpression up to and including the closing `]`.
    fn class_set_expression(&mut self) -> PR<CharSet> {
        if self.eat(']') {
            return Ok(CharSet::default());
        }
        let first = self.class_set_operand_or_range()?;
        if self.is('&') && self.peek_at(1) == Some('&' as u32) {
            let mut acc = first.0;
            if first.1 {
                return self.err("Invalid set operation in character class");
            }
            while self.is('&') && self.peek_at(1) == Some('&' as u32) {
                self.pos += 2;
                if self.is('&') {
                    return self.err("Invalid set operation in character class");
                }
                let (rhs, was_range) = self.class_set_operand_or_range()?;
                if was_range {
                    return self.err("Invalid set operation in character class");
                }
                acc = acc.intersect(&rhs);
            }
            if !self.eat(']') {
                return self.err("Invalid set operation in character class");
            }
            return Ok(acc);
        }
        if self.is('-') && self.peek_at(1) == Some('-' as u32) {
            let mut acc = first.0;
            if first.1 {
                return self.err("Invalid set operation in character class");
            }
            while self.is('-') && self.peek_at(1) == Some('-' as u32) {
                self.pos += 2;
                let (rhs, was_range) = self.class_set_operand_or_range()?;
                if was_range {
                    return self.err("Invalid set operation in character class");
                }
                acc = acc.subtract(&rhs);
            }
            if !self.eat(']') {
                return self.err("Invalid set operation in character class");
            }
            return Ok(acc);
        }
        // union
        let mut acc = first.0;
        loop {
            if self.eat(']') {
                return Ok(acc);
            }
            if self.peek().is_none() {
                return self.err("Unterminated character class");
            }
            if (self.is('&') && self.peek_at(1) == Some('&' as u32)) || (self.is('-') && self.peek_at(1) == Some('-' as u32)) {
                return self.err("Invalid set operation in character class");
            }
            let (s, _) = self.class_set_operand_or_range()?;
            acc = acc.union(&s);
        }
    }

    /// One operand (or a range `a-b`): (set, was_range).
    fn class_set_operand_or_range(&mut self) -> PR<(CharSet, bool)> {
        if self.reserved_double() {
            return self.err("Invalid set operation in character class");
        }
        let Some(c) = self.peek() else { return self.err("Unterminated character class") };
        if c == '[' as u32 {
            self.pos += 1;
            let (s, neg) = self.class_v()?;
            return Ok((if neg { s.complement() } else { s }.normalize(), false));
        }
        if c == '\\' as u32 {
            self.pos += 1;
            if self.is('q') && self.peek_at(1) == Some('{' as u32) {
                self.pos += 2;
                let mut set = CharSet::default();
                let mut cur = Vec::new();
                loop {
                    match self.peek() {
                        None => return self.err("Invalid escape"),
                        Some(x) if x == '}' as u32 => {
                            self.pos += 1;
                            set.strings.push(core::mem::take(&mut cur));
                            break;
                        }
                        Some(x) if x == '|' as u32 => {
                            self.pos += 1;
                            set.strings.push(core::mem::take(&mut cur));
                        }
                        Some(x) if x == '\\' as u32 => {
                            self.pos += 1;
                            if self.peek().is_none() {
                                return self.err("Invalid escape");
                            }
                            cur.push(self.class_set_escape_char()?);
                        }
                        Some(_) => cur.push(self.class_set_char()?),
                    }
                }
                let mut set = set;
                // the empty string is a member too
                set.strings.retain(|_| true);
                return Ok((set.normalize(), false));
            }
            if let Some((s, neg)) = self.class_escape_set()? {
                if neg && !s.strings.is_empty() {
                    return self.err("Invalid property name");
                }
                return Ok((if neg { s.complement() } else { s }, false));
            }
            let a = self.class_set_escape_char()?;
            return self.maybe_range(a);
        }
        let a = self.class_set_char()?;
        self.maybe_range(a)
    }

    fn maybe_range(&mut self, a: u32) -> PR<(CharSet, bool)> {
        if self.is('-') && self.peek_at(1) != Some('-' as u32) {
            self.pos += 1;
            let b = if self.eat('\\') { self.class_set_escape_char()? } else { self.class_set_char()? };
            if a > b {
                return self.err("Range out of order in character class");
            }
            return Ok((CharSet::range(a, b), true));
        }
        Ok((CharSet::single(a), false))
    }

    fn class_set_escape_char(&mut self) -> PR<u32> {
        let Some(c) = self.peek() else { return self.err("Invalid escape") };
        if matches!(char::from_u32(c), Some('&' | '-' | '!' | '#' | '%' | ',' | ':' | ';' | '<' | '=' | '>' | '@' | '`' | '~')) {
            self.pos += 1;
            return Ok(c);
        }
        self.char_escape(true)
    }

    fn class_set_char(&mut self) -> PR<u32> {
        let c = self.peek().expect("char");
        if matches!(char::from_u32(c), Some('(' | ')' | '[' | ']' | '{' | '}' | '/' | '-' | '\\' | '|')) {
            return self.err("Invalid character in character class");
        }
        if self.reserved_double() {
            return self.err("Invalid set operation in character class");
        }
        self.pos += 1;
        Ok(self.surrogate_pair(c))
    }
}

enum ClassAtom {
    Char(u32),
    Set(CharSet, bool),
}

// ---------------------------------------------------------------------------
// Compiler
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum Inst {
    /// Exact code point / unit (already canonicalized when `icase`).
    Char(u32, bool),
    /// Set membership (closed under case when `icase`).
    Set(usize, bool),
    Any(bool),
    Start(bool),
    End(bool),
    EndZ,
    WordB(bool, bool),
    Save(usize),
    /// Prefer the first target.
    Split(usize, usize),
    Jmp(usize),
    BackRef(Vec<usize>, bool),
    /// Clear captures `from..=to` (start of a quantified iteration).
    ClearCaps(usize, usize),
    /// Counted loop: register, min, max, greedy, body start, exit.
    RepStart(usize),
    RepLoop { reg: usize, pos_reg: usize, min: u32, max: u32, greedy: bool, body: usize, exit: usize },
    /// Greedy/lazy repetition of a single-unit matcher (no captures inside): matcher at `m`.
    RepSimple { m: usize, min: u32, max: u32, greedy: bool },
    Look { ahead: bool, neg: bool, end: usize },
    LookEnd,
    Match,
}

pub struct Program {
    insts: Vec<Inst>,
    sets: Vec<CharSet>,
    /// Number of captures including group 0.
    pub ncap: usize,
    nreg: usize,
    /// (name, capture index) in source order; a name may repeat (duplicate named groups).
    pub names: Vec<(String, usize)>,
    pub unicode: bool,
    backward: Vec<bool>,
}

pub struct RegexData {
    pub source: Rc<str>,
    pub flags: Rc<str>,
    pub prog: Rc<Program>,
    pub global: bool,
    pub sticky: bool,
}

struct Compiler {
    insts: Vec<Inst>,
    sets: Vec<CharSet>,
    nreg: usize,
    unicode: bool,
    /// direction of each instruction (true = backward, for lookbehind)
    backward: Vec<bool>,
    back: bool,
}

impl Compiler {
    fn emit(&mut self, i: Inst) -> usize {
        self.insts.push(i);
        self.backward.push(self.back);
        self.insts.len() - 1
    }

    fn set_index(&mut self, s: CharSet) -> usize {
        if let Some(i) = self.sets.iter().position(|x| *x == s) {
            return i;
        }
        self.sets.push(s);
        self.sets.len() - 1
    }

    /// A node that matches exactly one character with no side effects, as an instruction.
    fn simple(&mut self, n: &Node) -> Option<Inst> {
        match n {
            Node::Char(c, m) => Some(Inst::Char(if m.icase { canon(*c, self.unicode) } else { *c }, m.icase)),
            Node::Dot(m) => Some(Inst::Any(m.dot_all)),
            Node::Set(s, neg, m) if s.strings.is_empty() => {
                let s = if m.icase { case_close(s, self.unicode) } else { (**s).clone() };
                let i = self.set_index(s);
                Some(Inst::Set(i, *neg))
            }
            Node::Group(inner, None) => self.simple(inner),
            _ => None,
        }
    }

    fn node(&mut self, n: &Node) {
        match n {
            Node::Empty => {}
            Node::Char(..) | Node::Dot(_) => {
                let i = self.simple(n).expect("simple");
                self.emit(i);
            }
            Node::Set(s, neg, m) => {
                if s.strings.is_empty() {
                    let i = self.simple(n).expect("simple");
                    self.emit(i);
                    return;
                }
                // strings first, longest first, then the single characters
                let mut strs = s.strings.clone();
                strs.sort_by(|a, b| b.len().cmp(&a.len()));
                let mut alts: Vec<Node> = strs.into_iter().map(|st| Node::Seq(st.into_iter().map(|c| Node::Char(c, *m)).collect())).collect();
                let single = CharSet { ranges: s.ranges.clone(), strings: Vec::new() };
                if !single.ranges.is_empty() {
                    alts.push(Node::Set(Box::new(single), false, *m));
                }
                let _ = neg;
                if alts.is_empty() {
                    alts.push(Node::Set(Box::new(CharSet::default()), false, *m));
                }
                self.node(&Node::Alt(alts));
            }
            Node::Start(m) => {
                self.emit(Inst::Start(m.multiline));
            }
            Node::EndZ => {
                self.emit(Inst::EndZ);
            }
            Node::End(m) => {
                self.emit(Inst::End(m.multiline));
            }
            Node::WordB(b, m) => {
                self.emit(Inst::WordB(*b, m.icase && self.unicode));
            }
            Node::Group(inner, idx) => match idx {
                Some(i) => {
                    let (a, b) = if self.back { (2 * i + 1, 2 * i) } else { (2 * i, 2 * i + 1) };
                    self.emit(Inst::Save(a));
                    self.node(inner);
                    self.emit(Inst::Save(b));
                }
                None => self.node(inner),
            },
            Node::Seq(items) => {
                if self.back {
                    for x in items.iter().rev() {
                        self.node(x);
                    }
                } else {
                    for x in items {
                        self.node(x);
                    }
                }
            }
            Node::Alt(alts) => {
                let mut jumps = Vec::new();
                for (k, a) in alts.iter().enumerate() {
                    if k + 1 < alts.len() {
                        let split = self.emit(Inst::Split(0, 0));
                        self.node(a);
                        jumps.push(self.emit(Inst::Jmp(0)));
                        let next = self.insts.len();
                        self.insts[split] = Inst::Split(split + 1, next);
                    } else {
                        self.node(a);
                    }
                }
                let end = self.insts.len();
                for j in jumps {
                    self.insts[j] = Inst::Jmp(end);
                }
            }
            Node::BackRef(groups, m) => {
                self.emit(Inst::BackRef(groups.clone(), m.icase));
            }
            Node::Look { node, ahead, neg } => {
                let look = self.emit(Inst::Look { ahead: *ahead, neg: *neg, end: 0 });
                let saved = self.back;
                self.back = !*ahead;
                self.node(node);
                self.emit(Inst::LookEnd);
                self.back = saved;
                let end = self.insts.len();
                self.insts[look] = Inst::Look { ahead: *ahead, neg: *neg, end };
            }
            Node::Repeat { node, min, max, greedy, first_cap, last_cap } => {
                let max_v = max.unwrap_or(u32::MAX);
                if max_v == 0 {
                    return;
                }
                let has_caps = first_cap <= last_cap;
                if !has_caps {
                    if let Some(m) = self.simple(node) {
                        let rep = self.emit(Inst::RepSimple { m: 0, min: *min, max: max_v, greedy: *greedy });
                        let mi = self.emit(m);
                        let _ = mi;
                        self.insts[rep] = Inst::RepSimple { m: rep + 1, min: *min, max: max_v, greedy: *greedy };
                        // skip over the matcher instruction when executing
                        return;
                    }
                }
                let reg = self.nreg;
                let pos_reg = self.nreg + 1;
                self.nreg += 2;
                self.emit(Inst::RepStart(reg));
                let lp = self.emit(Inst::RepLoop { reg, pos_reg, min: *min, max: max_v, greedy: *greedy, body: 0, exit: 0 });
                let body = self.insts.len();
                if has_caps {
                    self.emit(Inst::ClearCaps(*first_cap, *last_cap));
                }
                self.node(node);
                self.emit(Inst::Jmp(lp));
                let exit = self.insts.len();
                self.insts[lp] = Inst::RepLoop { reg, pos_reg, min: *min, max: max_v, greedy: *greedy, body, exit };
            }
        }
    }
}

/// Replace placeholder named backreferences with the capture indices of that name.
fn resolve_named(n: &mut Node, refs: &[String], names: &[(String, usize)]) -> PR<()> {
    match n {
        Node::BackRef(g, _) if g.len() == 1 && g[0] > usize::MAX / 2 => {
            let k = usize::MAX - g[0];
            let name = &refs[k];
            let idx: Vec<usize> = names.iter().filter(|(n2, _)| n2 == name).map(|(_, i)| *i).collect();
            if idx.is_empty() {
                return Err(String::from("Invalid named capture referenced"));
            }
            *g = idx;
        }
        Node::Group(x, _) | Node::Look { node: x, .. } | Node::Repeat { node: x, .. } => resolve_named(x, refs, names)?,
        Node::Seq(xs) | Node::Alt(xs) => {
            for x in xs {
                resolve_named(x, refs, names)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub fn compile(pattern: &str, flags: &str) -> Result<Rc<Program>, String> {
    let unicode = flags.contains('u') || flags.contains('v');
    let vmode = flags.contains('v');
    let p: Vec<u32> = if unicode { pattern.chars().map(|c| c as u32).collect() } else { pattern.encode_utf16().map(|u| u as u32).collect() };
    let (total, has_named) = count_groups(&p);
    let mods = Mods { icase: flags.contains('i'), multiline: flags.contains('m'), dot_all: flags.contains('s') };
    let mut ps = Parser {
        p: &p,
        pos: 0,
        unicode,
        vmode,
        named: has_named || unicode,
        ncap: 0,
        names: Vec::new(),
        name_paths: Vec::new(),
        path: Vec::new(),
        alt_counter: 0,
        backref_names: Vec::new(),
        max_backref: 0,
        total_caps: total,
        mods,
    };
    let mut node = ps.disjunction()?;
    if ps.pos < p.len() {
        return Err(if p[ps.pos] == ')' as u32 { String::from("Unmatched ')'") } else { String::from("Unexpected character") });
    }
    // placeholders were numbered from usize::MAX down
    let refs = ps.backref_names.clone();
    let mut fix = |n: &mut Node| -> PR<()> { resolve_named(n, &refs, &ps.names) };
    fix(&mut node)?;
    let mut c = Compiler { insts: Vec::new(), sets: Vec::new(), nreg: 0, unicode, backward: Vec::new(), back: false };
    c.emit(Inst::Save(0));
    c.node(&node);
    c.emit(Inst::Save(1));
    c.emit(Inst::Match);
    Ok(Rc::new(Program { insts: c.insts, sets: c.sets, ncap: ps.ncap + 1, nreg: c.nreg, names: ps.names, unicode, backward: c.backward }))
}

// ---------------------------------------------------------------------------
// Matcher
// ---------------------------------------------------------------------------

const NONE: usize = usize::MAX;

enum Bt {
    /// Resume at pc/pos; undo the trail to `trail`.
    Branch(usize, usize, usize),
    /// Lazy loop: resume by running one more iteration of the body.
    Lazy { body: usize, reg: usize, pos_reg: usize, pos: usize, trail: usize },
    /// RepSimple back-off: pc after the matcher, start, current count, min, step direction.
    Simple { next: usize, m: usize, start: usize, count: u32, min: u32, max: u32, greedy: bool, trail: usize, back: bool },
}

struct Matcher<'a> {
    prog: &'a Program,
    input: &'a [u16],
    caps: Vec<usize>,
    regs: Vec<usize>,
    /// (slot index; captures first, then registers offset by ncap*2) and old value
    trail: Vec<(usize, usize)>,
    steps: u64,
}

fn is_line_term(c: u32) -> bool {
    matches!(c, 0x0a | 0x0d | 0x2028 | 0x2029)
}

impl Matcher<'_> {
    /// Read the character at `pos` going forward: (char, width).
    fn fwd(&self, pos: usize) -> Option<(u32, usize)> {
        let u = *self.input.get(pos)? as u32;
        if self.prog.unicode && (0xd800..0xdc00).contains(&u) {
            if let Some(&lo) = self.input.get(pos + 1) {
                let lo = lo as u32;
                if (0xdc00..0xe000).contains(&lo) {
                    return Some((0x10000 + ((u - 0xd800) << 10) + (lo - 0xdc00), 2));
                }
            }
        }
        Some((u, 1))
    }

    fn bwd(&self, pos: usize) -> Option<(u32, usize)> {
        if pos == 0 {
            return None;
        }
        let u = self.input[pos - 1] as u32;
        if self.prog.unicode && (0xdc00..0xe000).contains(&u) && pos >= 2 {
            let hi = self.input[pos - 2] as u32;
            if (0xd800..0xdc00).contains(&hi) {
                return Some((0x10000 + ((hi - 0xd800) << 10) + (u - 0xdc00), 2));
            }
        }
        Some((u, 1))
    }

    fn read(&self, pos: usize, back: bool) -> Option<(u32, usize)> {
        if back { self.bwd(pos) } else { self.fwd(pos) }
    }

    fn set_slot(&mut self, slot: usize, v: usize) {
        let ncap2 = self.caps.len();
        let old = if slot < ncap2 { core::mem::replace(&mut self.caps[slot], v) } else { core::mem::replace(&mut self.regs[slot - ncap2], v) };
        self.trail.push((slot, old));
    }

    fn undo(&mut self, to: usize) {
        let ncap2 = self.caps.len();
        while self.trail.len() > to {
            let (slot, old) = self.trail.pop().expect("trail");
            if slot < ncap2 {
                self.caps[slot] = old;
            } else {
                self.regs[slot - ncap2] = old;
            }
        }
    }

    fn word_at(&self, pos: usize, iu: bool) -> bool {
        // word character immediately before/at `pos` (code units are enough for \w)
        let Some(&u) = self.input.get(pos) else { return false };
        let u = u as u32;
        let w = matches!(char::from_u32(u), Some('0'..='9' | 'a'..='z' | 'A'..='Z' | '_'));
        w || (iu && (u == 0x17f || u == 0x212a))
    }

    fn matches_one(&self, inst: &Inst, c: u32) -> bool {
        match inst {
            Inst::Char(x, icase) => {
                if *icase {
                    canon(c, self.prog.unicode) == *x
                } else {
                    c == *x
                }
            }
            Inst::Any(dot_all) => *dot_all || !is_line_term(c),
            Inst::Set(i, neg) => self.prog.sets[*i].contains(c) != *neg,
            _ => false,
        }
    }

    /// Run from `pc` at `pos` until Match/LookEnd; returns the end position.
    fn run(&mut self, mut pc: usize, mut pos: usize) -> Option<usize> {
        let mut stack: Vec<Bt> = Vec::new();
        loop {
            self.steps += 1;
            if self.steps > 50_000_000 {
                return None;
            }
            let back = self.prog.backward[pc];
            let ok = match &self.prog.insts[pc] {
                Inst::Match | Inst::LookEnd => return Some(pos),
                i @ (Inst::Char(..) | Inst::Any(_) | Inst::Set(..)) => match self.read(pos, back) {
                    Some((c, w)) if self.matches_one(i, c) => {
                        pos = if back { pos - w } else { pos + w };
                        pc += 1;
                        true
                    }
                    _ => false,
                },
                Inst::Start(ml) => {
                    if pos == 0 || (*ml && is_line_term(self.input[pos - 1] as u32)) {
                        pc += 1;
                        true
                    } else {
                        false
                    }
                }
                Inst::End(ml) => {
                    if pos == self.input.len() || (*ml && is_line_term(self.input[pos] as u32)) {
                        pc += 1;
                        true
                    } else {
                        false
                    }
                }
                Inst::EndZ => {
                    let n = self.input.len();
                    if pos == n || (pos + 1 == n && is_line_term(self.input[pos] as u32)) || (pos + 2 == n && self.input[pos] == 13 && self.input[pos + 1] == 10) {
                        pc += 1;
                        true
                    } else {
                        false
                    }
                }
                Inst::WordB(want, iu) => {
                    let a = pos > 0 && self.word_at(pos - 1, *iu);
                    let b = self.word_at(pos, *iu);
                    if (a != b) == *want {
                        pc += 1;
                        true
                    } else {
                        false
                    }
                }
                Inst::Save(slot) => {
                    let s = *slot;
                    self.set_slot(s, pos);
                    pc += 1;
                    true
                }
                Inst::Split(a, b) => {
                    stack.push(Bt::Branch(*b, pos, self.trail.len()));
                    pc = *a;
                    true
                }
                Inst::Jmp(t) => {
                    pc = *t;
                    true
                }
                Inst::ClearCaps(from, to) => {
                    for g in *from..=*to {
                        if self.caps[2 * g] != NONE || self.caps[2 * g + 1] != NONE {
                            self.set_slot(2 * g, NONE);
                            self.set_slot(2 * g + 1, NONE);
                        }
                    }
                    pc += 1;
                    true
                }
                Inst::BackRef(groups, icase) => {
                    let g = groups.iter().copied().find(|g| self.caps[2 * g] != NONE && self.caps[2 * g + 1] != NONE);
                    match g {
                        None => {
                            pc += 1;
                            true
                        }
                        Some(g) => {
                            let (s, e) = (self.caps[2 * g], self.caps[2 * g + 1]);
                            let len = e.saturating_sub(s);
                            let icase = *icase;
                            let ok = if back {
                                pos >= len && (0..len).all(|k| self.eq_unit(self.input[s + k], self.input[pos - len + k], icase))
                            } else {
                                pos + len <= self.input.len() && (0..len).all(|k| self.eq_unit(self.input[s + k], self.input[pos + k], icase))
                            };
                            if ok {
                                pos = if back { pos - len } else { pos + len };
                                pc += 1;
                            }
                            ok
                        }
                    }
                }
                Inst::RepStart(reg) => {
                    let slot = self.caps.len() + *reg;
                    self.set_slot(slot, 0);
                    self.set_slot(slot + 1, NONE);
                    pc += 1;
                    true
                }
                Inst::RepLoop { reg, pos_reg, min, max, greedy, body, exit } => {
                    let ncap2 = self.caps.len();
                    let count = self.regs[*reg];
                    let last = self.regs[*pos_reg];
                    // an iteration past the minimum that consumed nothing ends the loop
                    if count > *min as usize && last == pos {
                        false
                    } else {
                        let (min, max, greedy, body, exit) = (*min as usize, *max as usize, *greedy, *body, *exit);
                        let (reg, pos_reg) = (*reg, *pos_reg);
                        if count < min {
                            self.set_slot(ncap2 + reg, count + 1);
                            self.set_slot(ncap2 + pos_reg, pos);
                            pc = body;
                        } else if count >= max {
                            pc = exit;
                        } else if greedy {
                            stack.push(Bt::Branch(exit, pos, self.trail.len()));
                            self.set_slot(ncap2 + reg, count + 1);
                            self.set_slot(ncap2 + pos_reg, pos);
                            pc = body;
                        } else {
                            stack.push(Bt::Lazy { body, reg, pos_reg, pos, trail: self.trail.len() });
                            pc = exit;
                        }
                        true
                    }
                }
                Inst::RepSimple { m, min, max, greedy } => {
                    let (m, min, max, greedy) = (*m, *min, *max, *greedy);
                    let next = m + 1;
                    let start = pos;
                    let mut count = 0u32;
                    let mut p = pos;
                    let target = if greedy { max } else { min };
                    while count < target {
                        match self.read(p, back) {
                            Some((c, w)) if self.matches_one(&self.prog.insts[m], c) => {
                                p = if back { p - w } else { p + w };
                                count += 1;
                            }
                            _ => break,
                        }
                    }
                    if count < min {
                        false
                    } else {
                        if greedy && count > min {
                            stack.push(Bt::Simple { next, m, start, count, min, max, greedy, trail: self.trail.len(), back });
                        } else if !greedy && count < max {
                            stack.push(Bt::Simple { next, m, start, count, min, max, greedy, trail: self.trail.len(), back });
                        }
                        pos = p;
                        pc = next;
                        true
                    }
                }
                Inst::Look { ahead, neg, end } => {
                    let (ahead, neg, end) = (*ahead, *neg, *end);
                    let t = self.trail.len();
                    let r = self.run(pc + 1, pos);
                    let _ = ahead;
                    match (r.is_some(), neg) {
                        (true, false) => {
                            pc = end;
                            true
                        }
                        (false, true) => {
                            self.undo(t);
                            pc = end;
                            true
                        }
                        (true, true) => {
                            self.undo(t);
                            false
                        }
                        (false, false) => false,
                    }
                }
            };
            if !ok {
                // backtrack
                loop {
                    let Some(b) = stack.pop() else { return None };
                    match b {
                        Bt::Branch(target, p, t) => {
                            self.undo(t);
                            pc = target;
                            pos = p;
                            break;
                        }
                        Bt::Lazy { body, reg, pos_reg, pos: p, trail } => {
                            self.undo(trail);
                            let ncap2 = self.caps.len();
                            let count = self.regs[reg];
                            self.set_slot(ncap2 + reg, count + 1);
                            self.set_slot(ncap2 + pos_reg, p);
                            pc = body;
                            pos = p;
                            break;
                        }
                        Bt::Simple { next, m, start, count, min, max, greedy, trail, back } => {
                            self.undo(trail);
                            if greedy {
                                // give back one character
                                let mut p = start;
                                let c2 = count - 1;
                                for _ in 0..c2 {
                                    let (_, w) = self.read(p, back).expect("matched before");
                                    p = if back { p - w } else { p + w };
                                }
                                if c2 > min {
                                    stack.push(Bt::Simple { next, m, start, count: c2, min, max, greedy, trail, back });
                                }
                                pos = p;
                                pc = next;
                                break;
                            } else {
                                // take one more
                                let mut p = start;
                                for _ in 0..count {
                                    let (_, w) = self.read(p, back).expect("matched before");
                                    p = if back { p - w } else { p + w };
                                }
                                match self.read(p, back) {
                                    Some((c, w)) if self.matches_one(&self.prog.insts[m], c) => {
                                        p = if back { p - w } else { p + w };
                                        if count + 1 < max {
                                            stack.push(Bt::Simple { next, m, start, count: count + 1, min, max, greedy, trail, back });
                                        }
                                        pos = p;
                                        pc = next;
                                        break;
                                    }
                                    _ => continue,
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    fn eq_unit(&self, a: u16, b: u16, icase: bool) -> bool {
        a == b || (icase && canon(a as u32, self.prog.unicode) == canon(b as u32, self.prog.unicode))
    }
}


/// Match starting exactly at `start`.
pub fn match_at(prog: &Program, input: &[u16], start: usize) -> Option<Vec<Option<(usize, usize)>>> {
    let mut m = Matcher { prog, input, caps: vec![NONE; prog.ncap * 2], regs: vec![NONE; prog.nreg], trail: Vec::new(), steps: 0 };
    m.run(0, start)?;
    let mut out = Vec::with_capacity(prog.ncap);
    for i in 0..prog.ncap {
        let (a, b) = (m.caps[2 * i], m.caps[2 * i + 1]);
        out.push(if a == NONE || b == NONE { None } else { Some((a, b)) });
    }
    Some(out)
}

/// First match at or after `start` (exactly at `start` when sticky).
pub fn search(prog: &Program, input: &[u16], start: usize, sticky: bool) -> Option<Vec<Option<(usize, usize)>>> {
    if sticky {
        return match_at(prog, input, start);
    }
    // what the pattern must start with, when that is a single fixed step
    let first = prog.insts.get(1).filter(|_| !prog.backward.get(1).copied().unwrap_or(false));
    let anchored = matches!(first, Some(Inst::Start(false)));
    let lead = matches!(first, Some(Inst::Char(..) | Inst::Set(..) | Inst::Any(_)));
    let mut m = Matcher { prog, input, caps: vec![NONE; prog.ncap * 2], regs: vec![NONE; prog.nreg], trail: Vec::new(), steps: 0 };
    let mut s = start;
    while s <= input.len() {
        if anchored && s > 0 {
            return None;
        }
        let try_here = !lead || matches!(m.read(s, false), Some((c, _)) if m.matches_one(first.unwrap(), c));
        if try_here {
            m.caps.iter_mut().for_each(|x| *x = NONE);
            m.regs.iter_mut().for_each(|x| *x = NONE);
            m.trail.clear();
            if m.run(0, s).is_some() {
                let mut out = Vec::with_capacity(prog.ncap);
                for i in 0..prog.ncap {
                    let (a, b) = (m.caps[2 * i], m.caps[2 * i + 1]);
                    out.push(if a == NONE || b == NONE { None } else { Some((a, b)) });
                }
                return Some(out);
            }
            if m.steps > 50_000_000 {
                return None;
            }
        }
        // in unicode mode never start inside a surrogate pair
        s += 1;
        if prog.unicode && s < input.len() && (0xdc00..0xe000).contains(&input[s]) && (0xd800..0xdc00).contains(&input[s - 1]) {
            s += 1;
        }
    }
    None
}

pub fn make_data(source: &str, flags: &str) -> Result<RegexData, String> {
    make_data_with(source, flags, None)
}

/// Like `make_data`, reusing (and filling) a cache of compiled programs.
pub fn make_data_with(source: &str, flags: &str, cache: Option<&mut alloc::collections::BTreeMap<(Rc<str>, Rc<str>), Rc<Program>>>) -> Result<RegexData, String> {
    if let Some(c) = cache {
        let key: (Rc<str>, Rc<str>) = (Rc::from(source), Rc::from(flags));
        if let Some(p) = c.get(&key) {
            return Ok(RegexData { source: key.0, flags: key.1, prog: p.clone(), global: flags.contains('g'), sticky: flags.contains('y') });
        }
        let d = make_data(source, flags)?;
        if c.len() >= 512 {
            c.clear();
        }
        c.insert(key, d.prog.clone());
        return Ok(d);
    }
    for c in flags.chars() {
        if !"dgimsuvy".contains(c) || flags.matches(c).count() > 1 {
            return Err(format!("Invalid flags supplied to RegExp constructor '{flags}'"));
        }
    }
    if flags.contains('u') && flags.contains('v') {
        return Err(format!("Invalid flags supplied to RegExp constructor '{flags}'"));
    }
    let prog = compile(source, flags)?;
    Ok(RegexData { source: Rc::from(source), flags: Rc::from(flags), prog, global: flags.contains('g'), sticky: flags.contains('y') })
}

/// Syntax check only (regular expression literals).
pub fn validate(source: &str, flags: &str) -> Result<(), String> {
    make_data(source, flags).map(|_| ())
}

#[allow(dead_code)]
fn _unused(_: &str) -> String {
    "".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(p: &str, f: &str, s: &str) -> Option<(usize, usize)> {
        let prog = compile(p, f).unwrap();
        let u: Vec<u16> = s.encode_utf16().collect();
        search(&prog, &u, 0, false).and_then(|c| c[0])
    }

    #[test]
    fn basics() {
        assert_eq!(find("a+b", "", "xaaab"), Some((1, 5)));
        assert_eq!(find("^\\d{3}-\\d{4}$", "", "555-1234"), Some((0, 8)));
        assert_eq!(find("(a|ab)(c|bcd)(d*)", "", "abcd"), Some((0, 4)));
        assert_eq!(find("a.*?b", "", "a1b2b"), Some((0, 3)));
        assert_eq!(find("HELLO", "i", "say hello"), Some((4, 9)));
        assert_eq!(find("(\\w)\\1", "", "abccd"), Some((2, 4)));
        assert_eq!(find("foo(?=bar)", "", "foobaz foobar"), Some((7, 10)));
        assert_eq!(find("(?<!x)y", "", "xy zy"), Some((4, 5)));
        assert_eq!(find("[^a-c]+", "", "abcxyz"), Some((3, 6)));
        assert_eq!(find("\\bfoo\\b", "", "a foo b"), Some((2, 5)));
        assert_eq!(find("(a*)*b", "", "aaab"), Some((0, 4)));
        assert_eq!(find("x{2,3}", "", "xxxx"), Some((0, 3)));
        assert_eq!(find("(?:ab)+?c", "", "ababc"), Some((0, 5)));
        assert_eq!(find("\\p{Lu}+", "u", "abCDe"), Some((2, 4)));
        assert_eq!(find("^.$", "u", "😀"), Some((0, 2)));
        assert_eq!(find("^.$", "", "😀"), None);
    }

    #[test]
    fn named_groups() {
        let prog = compile("(?<y>\\d{4})-(?<m>\\d\\d)", "").unwrap();
        assert_eq!(prog.names.len(), 2);
        let u: Vec<u16> = "on 2024-05".encode_utf16().collect();
        let c = search(&prog, &u, 0, false).unwrap();
        assert_eq!(c[1], Some((3, 7)));
        assert_eq!(c[2], Some((8, 10)));
    }

    #[test]
    fn errors() {
        for (p, f) in [("a**", ""), ("(", ""), ("[b-a]", ""), ("\\p{Foo}", "u"), ("{", "u"), ("(?<a>x)(?<a>y)", ""), ("[a&&&b]", "v")] {
            assert!(compile(p, f).is_err(), "{p} /{f} should fail");
        }
        assert!(compile("(?<a>x)|(?<a>y)", "").is_ok());
        assert!(compile("{", "").is_ok());
    }
}
