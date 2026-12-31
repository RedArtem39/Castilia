//! RegExp objects and the String methods that delegate to them (ECMA-262 §22.2).
use super::*;
use crate::js::regex;
use crate::js::builtins::binary::{get_method, is_constructor, length_of_array_like, species_constructor};
use alloc::{format, vec};

type Caps = Vec<Option<(usize, usize)>>;

fn sym_key(it: &Interp, name: &str) -> Key {
    let s = it.wk_sym(name).expect("well-known symbol");
    Key::Y(s.0.id)
}

fn to_length(it: &mut Interp, v: &Value) -> Res<f64> {
    let n = to_integer(it.to_number(v)?);
    Ok(if n <= 0.0 { 0.0 } else { n.min(9007199254740991.0) })
}

/// Set(O, P, V, true).
fn set_throw(it: &mut Interp, o: &Value, key: Key, v: Value) -> Res<()> {
    if !it.set_v_r(o, key, v)? {
        return it.type_error("Cannot assign to read only property 'lastIndex'");
    }
    Ok(())
}

fn set_last_index(it: &mut Interp, o: &Value, n: f64) -> Res<()> {
    set_throw(it, o, Key::str("lastIndex"), Value::Num(n))
}

fn units_str(v: &[u16]) -> Value {
    Value::string(from_u16(v))
}

fn advance(s: &[u16], i: usize, unicode: bool) -> usize {
    if !unicode || i + 1 >= s.len() {
        return i + 1;
    }
    if (0xd800..0xdc00).contains(&s[i]) && (0xdc00..0xe000).contains(&s[i + 1]) { i + 2 } else { i + 1 }
}

fn regexp_data(v: &Value) -> Option<(Rc<regex::Program>, JsStr, JsStr)> {
    if let Value::Obj(o) = v {
        if let Class::RegExp(d) = &o.borrow().class {
            return Some((d.prog.clone(), d.source.clone(), d.flags.clone()));
        }
    }
    None
}

fn is_regexp_obj(v: &Value) -> bool {
    matches!(v, Value::Obj(o) if matches!(o.borrow().class, Class::RegExp(_)))
}

/// IsRegExp(argument).
pub fn is_regexp(it: &mut Interp, v: &Value) -> Res<bool> {
    if !matches!(v, Value::Obj(_)) {
        return Ok(false);
    }
    let k = sym_key(it, "match");
    let m = it.get_v(v, &k)?;
    if !m.is_undefined() {
        return Ok(m.truthy());
    }
    Ok(is_regexp_obj(v))
}

// ---------------------------------------------------------------------------
// Allocation / initialisation
// ---------------------------------------------------------------------------

fn syntax(it: &mut Interp, pattern: &str, e: &str) -> Ctl {
    it.error_ctl("SyntaxError", &format!("Invalid regular expression: /{pattern}/: {e}"))
}

/// RegExpAlloc + RegExpInitialize with already-stringified pattern/flags.
fn alloc_init(it: &mut Interp, proto: Obj, pattern: &str, flags: &str) -> Res<Obj> {
    let data = regex::make_data_with(pattern, flags, Some(&mut it.regex_cache)).map_err(|e| syntax(it, pattern, &e))?;
    let o = it.alloc(Object::new(Some(proto), Class::RegExp(Box::new(data))));
    it.define_data(&o, Key::str("lastIndex"), Value::Num(0.0), WRITABLE);
    Ok(o)
}

pub fn new_regexp(it: &mut Interp, pattern: &str, flags: &str) -> Res {
    let proto = it.protos().regexp.clone();
    Ok(Value::Obj(alloc_init(it, proto, pattern, flags)?))
}

/// RegExpCreate(P, F).
fn regexp_create(it: &mut Interp, p: &Value, f: &str) -> Res<Value> {
    let ps: JsStr = if p.is_undefined() { Rc::from("") } else { it.to_str(p)? };
    new_regexp(it, &ps, f)
}

/// RegExpInitialize on an existing object (used by the constructor and compile).
fn initialize(it: &mut Interp, o: &Obj, p: &Value, f: &Value) -> Res<()> {
    let ps: JsStr = if p.is_undefined() { Rc::from("") } else { it.to_str(p)? };
    let fs: JsStr = if f.is_undefined() { Rc::from("") } else { it.to_str(f)? };
    let data = regex::make_data_with(&ps, &fs, Some(&mut it.regex_cache)).map_err(|e| syntax(it, &ps, &e))?;
    o.borrow_mut().class = Class::RegExp(Box::new(data));
    set_last_index(it, &Value::Obj(o.clone()), 0.0)
}

fn regexp_ctor(it: &mut Interp, c: &Call) -> Res {
    let pattern = c.arg(0);
    let flags = c.arg(1);
    let pattern_is_regexp = is_regexp(it, &pattern)?;
    let new_target = match &c.new_target {
        Some(nt) => nt.clone(),
        None => {
            let nt = c.callee.clone();
            if pattern_is_regexp && flags.is_undefined() {
                let pc = it.get_v(&pattern, &Key::str("constructor"))?;
                if let Value::Obj(pco) = &pc {
                    if pco.ptr_eq(&nt) {
                        return Ok(pattern);
                    }
                }
            }
            nt
        }
    };
    let (p, f) = if let Some((_, src, fl)) = regexp_data(&pattern) {
        (Value::Str(src), if flags.is_undefined() { Value::Str(fl) } else { flags })
    } else if pattern_is_regexp {
        let src = it.get_v(&pattern, &Key::str("source"))?;
        let fl = if flags.is_undefined() { it.get_v(&pattern, &Key::str("flags"))? } else { flags };
        (src, fl)
    } else {
        (pattern, flags)
    };
    let default = it.protos().regexp.clone();
    let proto = if new_target.ptr_eq(c.callee) {
        default
    } else {
        let pv = it.get_obj(&new_target, &it.names.prototype.clone(), &Value::Obj(new_target.clone()))?;
        match pv {
            Value::Obj(o) => o,
            _ => default,
        }
    };
    let o = it.alloc(Object::new(Some(proto), Class::Plain));
    it.define_data(&o, Key::str("lastIndex"), Value::Num(0.0), WRITABLE);
    initialize(it, &o, &p, &f)?;
    Ok(Value::Obj(o))
}

// ---------------------------------------------------------------------------
// Exec
// ---------------------------------------------------------------------------

fn create_groups(it: &mut Interp, prog: &regex::Program, caps: &Caps, mk: &mut dyn FnMut(&mut Interp, Option<(usize, usize)>) -> Value) -> Value {
    if prog.names.is_empty() {
        return Value::Undefined;
    }
    let g = it.alloc(Object::new(None, Class::Plain));
    let mut matched: Vec<&str> = Vec::new();
    let mut names: Vec<(&str, usize)> = prog.names.iter().map(|(n, i)| (n.as_str(), *i)).collect();
    names.sort_by_key(|(_, i)| *i);
    // property creation order follows first occurrence of each name in the source
    let mut order: Vec<&str> = Vec::new();
    for (n, _) in &prog.names {
        if !order.contains(&n.as_str()) {
            order.push(n.as_str());
        }
    }
    for n in &order {
        it.define_data(&g, Key::S(Rc::from(*n)), Value::Undefined, ALL);
    }
    for (n, i) in names {
        if matched.contains(&n) {
            continue;
        }
        let cap = caps.get(i).copied().flatten();
        if cap.is_some() {
            matched.push(n);
        }
        let v = mk(it, cap);
        it.define_data(&g, Key::S(Rc::from(n)), v, ALL);
    }
    Value::Obj(g)
}

/// RegExpBuiltinExec(R, S).
fn units_of(it: &mut Interp, s: &JsStr) -> Rc<Vec<u16>> {
    if let Some((k, u)) = &it.regex_input {
        if Rc::ptr_eq(k, s) {
            return u.clone();
        }
    }
    let u = Rc::new(to_u16(s));
    it.regex_input = Some((s.clone(), u.clone()));
    u
}

fn builtin_exec(it: &mut Interp, r: &Obj, s: &JsStr) -> Res {
    let units = units_of(it, s);
    match builtin_match(it, r, &units)? {
        None => Ok(Value::Null),
        Some((prog, flags, caps)) => Ok(build_result(it, &prog, &flags, &caps, &units, s)),
    }
}

/// The matching half of RegExpBuiltinExec: lastIndex handling and the match itself.
fn builtin_match(it: &mut Interp, r: &Obj, units: &[u16]) -> Res<Option<(Rc<regex::Program>, JsStr, Caps)>> {
    let rv = Value::Obj(r.clone());
    let li = it.get_v(&rv, &Key::str("lastIndex"))?;
    let mut last = to_length(it, &li)?;
    let Some((prog, _, flags)) = regexp_data(&rv) else { return it.type_error("not a RegExp") };
    let global = flags.contains('g');
    let sticky = flags.contains('y');
    let has_indices = flags.contains('d');
    let full_unicode = flags.contains('u') || flags.contains('v');
    if !global && !sticky {
        last = 0.0;
    }
    if last > units.len() as f64 {
        if global || sticky {
            set_last_index(it, &rv, 0.0)?;
        }
        return Ok(None);
    }
    let mut start = last as usize;
    if full_unicode && start > 0 && start < units.len() && (0xdc00..0xe000).contains(&units[start]) && (0xd800..0xdc00).contains(&units[start - 1]) {
        start -= 1;
    }
    let caps = match regex::search(&prog, units, start, sticky) {
        Some(c) => c,
        None => {
            if global || sticky {
                set_last_index(it, &rv, 0.0)?;
            }
            return Ok(None);
        }
    };
    let me = caps[0].unwrap().1;
    if global || sticky {
        set_last_index(it, &rv, me as f64)?;
    }
    let _ = has_indices;
    Ok(Some((prog, flags, caps)))
}

fn build_result(it: &mut Interp, prog: &regex::Program, flags: &str, caps: &Caps, units: &[u16], s: &JsStr) -> Value {
    let has_indices = flags.contains('d');
    let ms = caps[0].unwrap().0;
    let caps = caps.clone();
    let items: Vec<Value> = caps.iter().map(|c| c.map_or(Value::Undefined, |(a, b)| units_str(&units[a..b]))).collect();
    let arr = it.new_array(items);
    let Value::Obj(ao) = &arr else { unreachable!() };
    it.define_data(ao, Key::str("index"), Value::Num(ms as f64), ALL);
    it.define_data(ao, Key::str("input"), Value::Str(s.clone()), ALL);
    let groups = create_groups(it, &prog, &caps, &mut |_, c| c.map_or(Value::Undefined, |(a, b)| units_str(&units[a..b])));
    it.define_data(ao, Key::str("groups"), groups, ALL);
    if has_indices {
        let pair = |it: &mut Interp, c: Option<(usize, usize)>| c.map_or(Value::Undefined, |(a, b)| it.new_array(vec![Value::Num(a as f64), Value::Num(b as f64)]));
        let items: Vec<Value> = caps.iter().map(|c| pair(it, *c)).collect();
        let ind = it.new_array(items);
        let Value::Obj(io) = &ind else { unreachable!() };
        let g = create_groups(it, &prog, &caps, &mut |it, c| pair(it, c));
        it.define_data(io, Key::str("groups"), g, ALL);
        it.define_data(ao, Key::str("indices"), ind, ALL);
    }
    arr
}

fn is_intrinsic_exec(it: &Interp, f: &Value) -> bool {
    matches!((f, it.protos().extra.get("RegExp.exec")), (Value::Obj(a), Some(b)) if a.ptr_eq(b))
}

/// RegExpExec reduced to "did it match" (exact when `exec` is the built-in one).
fn regexp_test(it: &mut Interp, r: &Value, s: &JsStr) -> Res<bool> {
    let exec = it.get_v(r, &Key::str("exec"))?;
    if is_intrinsic_exec(it, &exec) {
        if let Value::Obj(o) = r {
            if is_regexp_obj(r) {
                let units = units_of(it, s);
                return Ok(builtin_match(it, o, &units)?.is_some());
            }
        }
    }
    if exec.as_obj().is_some_and(|o| o.is_callable()) {
        let res = it.call(&exec, r.clone(), &[Value::Str(s.clone())])?;
        if !matches!(res, Value::Obj(_) | Value::Null) {
            return it.type_error("RegExp exec method returned something other than an Object or null");
        }
        return Ok(!matches!(res, Value::Null));
    }
    match r {
        Value::Obj(o) if is_regexp_obj(r) => {
            let units = units_of(it, s);
            Ok(builtin_match(it, o, &units)?.is_some())
        }
        _ => it.type_error("RegExp.prototype.exec called on incompatible receiver"),
    }
}

/// RegExpExec(R, S).
fn regexp_exec(it: &mut Interp, r: &Value, s: &JsStr) -> Res {
    let exec = it.get_v(r, &Key::str("exec"))?;
    if exec.as_obj().is_some_and(|o| o.is_callable()) {
        let res = it.call(&exec, r.clone(), &[Value::Str(s.clone())])?;
        if !matches!(res, Value::Obj(_) | Value::Null) {
            return it.type_error("RegExp exec method returned something other than an Object or null");
        }
        return Ok(res);
    }
    match r {
        Value::Obj(o) if is_regexp_obj(r) => builtin_exec(it, o, s),
        _ => it.type_error("RegExp.prototype.exec called on incompatible receiver"),
    }
}

fn this_obj<'a>(it: &mut Interp, c: &'a Call, what: &str) -> Res<&'a Value> {
    match &c.this {
        v @ Value::Obj(_) => Ok(v),
        _ => it.type_error(&format!("RegExp.prototype.{what} called on incompatible receiver")),
    }
}

fn flags_of(it: &mut Interp, rx: &Value) -> Res<JsStr> {
    let f = it.get_v(rx, &Key::str("flags"))?;
    it.to_str(&f)
}

fn result_str(it: &mut Interp, result: &Value, key: &str) -> Res<JsStr> {
    let v = it.get_v(result, &Key::str(key))?;
    it.to_str(&v)
}

fn bump_if_empty(it: &mut Interp, rx: &Value, matched: &str, units: &[u16], full_unicode: bool) -> Res<()> {
    if matched.is_empty() {
        let li = it.get_v(rx, &Key::str("lastIndex"))?;
        let this_index = to_length(it, &li)?;
        let next = if this_index >= units.len() as f64 { this_index + 1.0 } else { advance(units, this_index as usize, full_unicode) as f64 };
        set_last_index(it, rx, next)?;
    }
    Ok(())
}

fn sym_match(it: &mut Interp, c: &Call) -> Res {
    let rx = this_obj(it, c, "[Symbol.match]")?.clone();
    let s = it.to_str(&c.arg(0))?;
    let flags = flags_of(it, &rx)?;
    if !flags.contains('g') {
        return regexp_exec(it, &rx, &s);
    }
    let full_unicode = flags.contains('u') || flags.contains('v');
    set_last_index(it, &rx, 0.0)?;
    let units = units_of(it, &s);
    let mut out = Vec::new();
    loop {
        let result = regexp_exec(it, &rx, &s)?;
        if matches!(result, Value::Null) {
            return Ok(if out.is_empty() { Value::Null } else { it.new_array(out) });
        }
        let m = result_str(it, &result, "0")?;
        bump_if_empty(it, &rx, &m, &units, full_unicode)?;
        out.push(Value::Str(m));
    }
}

fn sym_match_all(it: &mut Interp, c: &Call) -> Res {
    let r = this_obj(it, c, "[Symbol.matchAll]")?.clone();
    let s = it.to_str(&c.arg(0))?;
    let Value::Obj(ro) = &r else { unreachable!() };
    let default = it.protos().extra.get("ctor:RegExp").cloned().expect("RegExp ctor");
    let ctor = species_constructor(it, ro, &default)?;
    let flags = flags_of(it, &r)?;
    let matcher = it.construct(&ctor, &[r.clone(), Value::Str(flags.clone())], None)?;
    let li = it.get_v(&r, &Key::str("lastIndex"))?;
    let li = to_length(it, &li)?;
    set_last_index(it, &matcher, li)?;
    let proto = it.protos().extra.get("RegExpStringIterator").cloned().expect("rsi proto");
    let o = it.alloc(Object::new(Some(proto), Class::Plain));
    it.define_data(&o, Key::P(Rc::from("\0rsi_r")), matcher, WRITABLE);
    it.define_data(&o, Key::P(Rc::from("\0rsi_s")), Value::Str(s), WRITABLE);
    it.define_data(&o, Key::P(Rc::from("\0rsi_g")), Value::Bool(flags.contains('g')), WRITABLE);
    it.define_data(&o, Key::P(Rc::from("\0rsi_u")), Value::Bool(flags.contains('u') || flags.contains('v')), WRITABLE);
    it.define_data(&o, Key::P(Rc::from("\0rsi_d")), Value::Bool(false), WRITABLE);
    Ok(Value::Obj(o))
}

fn slot(o: &Obj, name: &str) -> Option<Value> {
    match o.borrow().props.get(&Key::P(Rc::from(name))) {
        Some(Prop { slot: Slot::Data(v), .. }) => Some(v.clone()),
        _ => None,
    }
}

fn rsi_next(it: &mut Interp, c: &Call) -> Res {
    let Value::Obj(o) = &c.this else { return it.type_error("%RegExpStringIteratorPrototype%.next called on incompatible receiver") };
    let o = o.clone();
    let (Some(r), Some(Value::Str(s)), Some(g), Some(u), Some(d)) = (slot(&o, "\0rsi_r"), slot(&o, "\0rsi_s"), slot(&o, "\0rsi_g"), slot(&o, "\0rsi_u"), slot(&o, "\0rsi_d")) else {
        return it.type_error("%RegExpStringIteratorPrototype%.next called on incompatible receiver");
    };
    if d.truthy() {
        return Ok(it.make_iter_result(Value::Undefined, true));
    }
    let set_done = |it: &mut Interp| it.define_data(&o, Key::P(Rc::from("\0rsi_d")), Value::Bool(true), WRITABLE);
    let m = regexp_exec(it, &r, &s)?;
    if matches!(m, Value::Null) {
        set_done(it);
        return Ok(it.make_iter_result(Value::Undefined, true));
    }
    if !g.truthy() {
        set_done(it);
        return Ok(it.make_iter_result(m, false));
    }
    let ms = result_str(it, &m, "0")?;
    if ms.is_empty() {
        let units = units_of(it, &s);
        bump_if_empty(it, &r, &ms, &units, u.truthy())?;
    }
    Ok(it.make_iter_result(m, false))
}

/// GetSubstitution(matched, str, position, captures, namedCaptures, replacementTemplate).
fn get_substitution(it: &mut Interp, matched: &[u16], s: &[u16], position: usize, captures: &[Value], named: &Value, tpl: &[u16]) -> Res<Vec<u16>> {
    let mut out: Vec<u16> = Vec::with_capacity(tpl.len());
    let tail_pos = (position + matched.len()).min(s.len());
    let d = |c: u16| (b'0' as u16..=b'9' as u16).contains(&c);
    let mut i = 0;
    while i < tpl.len() {
        let c = tpl[i];
        if c != b'$' as u16 || i + 1 >= tpl.len() {
            out.push(c);
            i += 1;
            continue;
        }
        let n = tpl[i + 1];
        if n == b'$' as u16 {
            out.push(c);
            i += 2;
        } else if n == b'&' as u16 {
            out.extend_from_slice(matched);
            i += 2;
        } else if n == b'`' as u16 {
            out.extend_from_slice(&s[..position.min(s.len())]);
            i += 2;
        } else if n == b'\'' as u16 {
            out.extend_from_slice(&s[tail_pos..]);
            i += 2;
        } else if d(n) {
            let mut digits = if i + 2 < tpl.len() && d(tpl[i + 2]) { 2 } else { 1 };
            let mut index = (n - b'0' as u16) as usize;
            if digits == 2 {
                index = index * 10 + (tpl[i + 2] - b'0' as u16) as usize;
                if index > captures.len() {
                    digits = 1;
                    index = (n - b'0' as u16) as usize;
                }
            }
            if index >= 1 && index <= captures.len() {
                let cap = &captures[index - 1];
                if !cap.is_undefined() {
                    let cs = it.to_str(cap)?;
                    out.extend(cs.encode_utf16());
                }
            } else {
                out.extend_from_slice(&tpl[i..i + 1 + digits]);
            }
            i += 1 + digits;
        } else if n == b'<' as u16 {
            if named.is_undefined() {
                out.extend_from_slice(&tpl[i..i + 2]);
                i += 2;
                continue;
            }
            match tpl[i + 2..].iter().position(|c| *c == b'>' as u16) {
                None => {
                    out.extend_from_slice(&tpl[i..i + 2]);
                    i += 2;
                }
                Some(end) => {
                    let name = from_u16(&tpl[i + 2..i + 2 + end]);
                    let v = it.get_v(named, &Key::S(Rc::from(name)))?;
                    if !v.is_undefined() {
                        let vs = it.to_str(&v)?;
                        out.extend(vs.encode_utf16());
                    }
                    i += end + 3;
                }
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    Ok(out)
}

fn sym_replace(it: &mut Interp, c: &Call) -> Res {
    let rx = this_obj(it, c, "[Symbol.replace]")?.clone();
    let s = it.to_str(&c.arg(0))?;
    let units = units_of(it, &s);
    let len = units.len();
    let mut rep = c.arg(1);
    let functional = rep.as_obj().is_some_and(|o| o.is_callable());
    if !functional {
        rep = Value::Str(it.to_str(&rep)?);
    }
    let flags = flags_of(it, &rx)?;
    let global = flags.contains('g');
    let full_unicode = flags.contains('u') || flags.contains('v');
    if global {
        set_last_index(it, &rx, 0.0)?;
    }
    let mut results = Vec::new();
    loop {
        let result = regexp_exec(it, &rx, &s)?;
        if matches!(result, Value::Null) {
            break;
        }
        results.push(result.clone());
        if !global {
            break;
        }
        let m = result_str(it, &result, "0")?;
        bump_if_empty(it, &rx, &m, &units, full_unicode)?;
    }
    let tpl: Vec<u16> = if functional { Vec::new() } else { to_u16(&it.to_str(&rep)?) };
    let mut acc: Vec<u16> = Vec::new();
    let mut next_pos = 0usize;
    for result in results {
        let rlen = length_of_array_like(it, &result)?;
        let ncap = rlen.saturating_sub(1);
        let matched = to_u16(&result_str(it, &result, "0")?);
        let pv = it.get_v(&result, &Key::str("index"))?;
        let p = to_integer(it.to_number(&pv)?);
        let position = if p < 0.0 { 0 } else { (p.min(len as f64)) as usize };
        let mut caps = Vec::with_capacity(ncap);
        for n in 1..=ncap {
            let v = it.get_v(&result, &Key::S(Rc::from(n.to_string())))?;
            caps.push(if v.is_undefined() { v } else { Value::Str(it.to_str(&v)?) });
        }
        let mut named = it.get_v(&result, &Key::str("groups"))?;
        let replacement: Vec<u16> = if functional {
            let mut args = vec![Value::string(from_u16(&matched))];
            args.extend(caps.iter().cloned());
            args.push(Value::Num(position as f64));
            args.push(Value::Str(s.clone()));
            if !named.is_undefined() {
                args.push(named);
            }
            let r = it.call(&rep, Value::Undefined, &args)?;
            to_u16(&it.to_str(&r)?)
        } else {
            if !named.is_undefined() {
                named = Value::Obj(it.to_object(&named)?);
            }
            get_substitution(it, &matched, &units, position, &caps, &named, &tpl)?
        };
        if position >= next_pos {
            acc.extend_from_slice(&units[next_pos..position]);
            acc.extend_from_slice(&replacement);
            next_pos = position + matched.len();
        }
    }
    if next_pos < len {
        acc.extend_from_slice(&units[next_pos..]);
    }
    Ok(units_str(&acc))
}

fn sym_search(it: &mut Interp, c: &Call) -> Res {
    let rx = this_obj(it, c, "[Symbol.search]")?.clone();
    let s = it.to_str(&c.arg(0))?;
    let prev = it.get_v(&rx, &Key::str("lastIndex"))?;
    if !same_value(&prev, &Value::Num(0.0)) {
        set_last_index(it, &rx, 0.0)?;
    }
    let result = regexp_exec(it, &rx, &s)?;
    let cur = it.get_v(&rx, &Key::str("lastIndex"))?;
    if !same_value(&cur, &prev) {
        set_throw(it, &rx, Key::str("lastIndex"), prev)?;
    }
    if matches!(result, Value::Null) {
        return Ok(Value::Num(-1.0));
    }
    it.get_v(&result, &Key::str("index"))
}

/// True when `rx` is a fresh RegExp made by the intrinsic constructor whose `exec` is the
/// built-in one as a plain data property, so calling the matcher directly is unobservable.
fn pristine_exec(it: &mut Interp, ctor: &Value, rx: &Value) -> bool {
    let (Value::Obj(c), Value::Obj(r)) = (ctor, rx) else { return false };
    let Some(rc) = it.protos().extra.get("ctor:RegExp").cloned() else { return false };
    if !c.ptr_eq(&rc) || !is_regexp_obj(rx) {
        return false;
    }
    let proto = it.protos().regexp.clone();
    let rb = r.borrow();
    if rb.props.get(&Key::str("exec")).is_some() || !rb.proto.as_ref().is_some_and(|p| p.ptr_eq(&proto)) {
        return false;
    }
    drop(rb);
    let pe = proto.borrow().props.get(&Key::str("exec")).cloned();
    matches!(pe, Some(Prop { slot: Slot::Data(f), .. }) if is_intrinsic_exec(it, &f))
}

fn sym_split(it: &mut Interp, c: &Call) -> Res {
    let rx = this_obj(it, c, "[Symbol.split]")?.clone();
    let s = it.to_str(&c.arg(0))?;
    let Value::Obj(ro) = &rx else { unreachable!() };
    let default = it.protos().extra.get("ctor:RegExp").cloned().expect("RegExp ctor");
    let ctor = species_constructor(it, ro, &default)?;
    let flags = flags_of(it, &rx)?;
    let unicode = flags.contains('u') || flags.contains('v');
    let new_flags: String = if flags.contains('y') { flags.to_string() } else { format!("{flags}y") };
    let splitter = it.construct(&ctor, &[rx.clone(), Value::string(new_flags)], None)?;
    let lim: u32 = match c.arg(1) {
        Value::Undefined => u32::MAX,
        v => to_uint32(it.to_number(&v)?),
    };
    let mut out: Vec<Value> = Vec::new();
    if lim == 0 {
        return Ok(it.new_array(out));
    }
    let units = units_of(it, &s);
    let size = units.len();
    if size == 0 {
        let z = regexp_exec(it, &splitter, &s)?;
        if !matches!(z, Value::Null) {
            return Ok(it.new_array(out));
        }
        return Ok(it.new_array(vec![Value::Str(s)]));
    }
    let (mut p, mut q) = (0usize, 0usize);
    if pristine_exec(it, &ctor, &splitter) {
        let (prog, _, _) = regexp_data(&splitter).unwrap();
        while q < size {
            let Some(caps) = regex::search(&prog, &units, q, false) else { break };
            let (ms, me) = caps[0].unwrap();
            if ms >= size {
                break;
            }
            let e = me.min(size);
            if e == p {
                q = advance(&units, ms, unicode);
                continue;
            }
            out.push(units_str(&units[p..ms]));
            if out.len() as u32 == lim {
                return Ok(it.new_array(out));
            }
            p = e;
            for cap in caps.iter().skip(1) {
                out.push(cap.map_or(Value::Undefined, |(a, b)| units_str(&units[a..b])));
                if out.len() as u32 == lim {
                    return Ok(it.new_array(out));
                }
            }
            q = p;
        }
        out.push(units_str(&units[p.min(size)..]));
        return Ok(it.new_array(out));
    }
    while q < size {
        set_last_index(it, &splitter, q as f64)?;
        let z = regexp_exec(it, &splitter, &s)?;
        if matches!(z, Value::Null) {
            q = advance(&units, q, unicode);
            continue;
        }
        let li = it.get_v(&splitter, &Key::str("lastIndex"))?;
        let e = (to_length(it, &li)? as usize).min(size);
        if e == p {
            q = advance(&units, q, unicode);
            continue;
        }
        out.push(units_str(&units[p..q.min(size)]));
        if out.len() as u32 == lim {
            return Ok(it.new_array(out));
        }
        p = e;
        let n = length_of_array_like(it, &z)?.saturating_sub(1);
        for i in 1..=n {
            let v = it.get_v(&z, &Key::S(Rc::from(i.to_string())))?;
            out.push(v);
            if out.len() as u32 == lim {
                return Ok(it.new_array(out));
            }
        }
        q = p;
    }
    out.push(units_str(&units[p.min(size)..]));
    Ok(it.new_array(out))
}

// ---------------------------------------------------------------------------
// Accessors
// ---------------------------------------------------------------------------

fn is_regexp_proto(it: &Interp, v: &Value) -> bool {
    matches!(v, Value::Obj(o) if o.ptr_eq(&it.protos().regexp))
}

fn escape_pattern(src: &str) -> String {
    if src.is_empty() {
        return "(?:)".to_string();
    }
    let mut out = String::with_capacity(src.len());
    let mut in_class = false;
    let mut chars = src.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                out.push('\\');
                match chars.next() {
                    Some('\n') => out.push('n'),
                    Some('\r') => out.push('r'),
                    Some('\u{2028}') => out.push_str("u2028"),
                    Some('\u{2029}') => out.push_str("u2029"),
                    Some(n) => out.push(n),
                    None => {}
                }
            }
            '[' => {
                in_class = true;
                out.push(c);
            }
            ']' => {
                in_class = false;
                out.push(c);
            }
            '/' if !in_class => out.push_str("\\/"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            _ => out.push(c),
        }
    }
    out
}

fn flag_get(it: &mut Interp, c: &Call, ch: char, name: &str) -> Res {
    if !matches!(c.this, Value::Obj(_)) {
        return it.type_error(&format!("RegExp.prototype.{name} getter called on non-object"));
    }
    if let Some((_, _, f)) = regexp_data(&c.this) {
        return Ok(Value::Bool(f.contains(ch)));
    }
    if is_regexp_proto(it, &c.this) {
        return Ok(Value::Undefined);
    }
    it.type_error(&format!("RegExp.prototype.{name} getter called on non-RegExp object"))
}

// ---------------------------------------------------------------------------
// RegExp.escape
// ---------------------------------------------------------------------------

fn is_ws_or_lt(c: char) -> bool {
    matches!(c, '\u{9}' | '\u{b}' | '\u{c}' | ' ' | '\u{a0}' | '\u{feff}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn regexp_escape(it: &mut Interp, c: &Call) -> Res {
    let Value::Str(s) = c.arg(0) else { return it.type_error("RegExp.escape requires a string") };
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i == 0 && ch.is_ascii_alphanumeric() {
            out.push_str(&format!("\\x{:02x}", ch as u32));
            continue;
        }
        match ch {
            '^' | '$' | '\\' | '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '/' => {
                out.push('\\');
                out.push(ch);
            }
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{b}' => out.push_str("\\v"),
            '\u{c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            c2 if ",-=<>#&!%:;@~'`\"".contains(c2) || is_ws_or_lt(c2) => {
                let cp = c2 as u32;
                if cp <= 0xff {
                    out.push_str(&format!("\\x{cp:02x}"));
                } else {
                    let mut b = [0u16; 2];
                    for u in c2.encode_utf16(&mut b) {
                        out.push_str(&format!("\\u{:04x}", u));
                    }
                }
            }
            _ => out.push(ch),
        }
    }
    Ok(Value::string(out))
}

// ---------------------------------------------------------------------------
// Setup
// ---------------------------------------------------------------------------

pub fn setup(it: &mut Interp) {
    let proto = it.protos().regexp.clone();
    let ctor = it.make_ctor("RegExp", 2, regexp_ctor, &proto);
    it.protos.as_mut().expect("realm").extra.insert("ctor:RegExp", ctor.clone());
    let species = it.wk().species.clone();
    let sg = it.new_native("get [Symbol.species]", 0, |_, c| Ok(c.this.clone()));
    it.define_accessor_part(&ctor, Key::Y(species.0.id), Some(sg), true, CONFIGURABLE);
    it.def_method(&ctor, "escape", 1, regexp_escape);

    it.def_method(&proto, "exec", 1, |it, c| {
        if !is_regexp_obj(&c.this) {
            return it.type_error("RegExp.prototype.exec called on incompatible receiver");
        }
        let Value::Obj(o) = &c.this else { unreachable!() };
        let o = o.clone();
        let s = it.to_str(&c.arg(0))?;
        builtin_exec(it, &o, &s)
    });
    if let Some(Prop { slot: Slot::Data(f @ Value::Obj(_)), .. }) = proto.borrow().props.get(&Key::str("exec")).cloned() {
        if let Value::Obj(fo) = f {
            it.protos.as_mut().expect("realm").extra.insert("RegExp.exec", fo);
        }
    }
    it.def_method(&proto, "test", 1, |it, c| {
        let r = this_obj(it, c, "test")?.clone();
        let s = it.to_str(&c.arg(0))?;
        Ok(Value::Bool(regexp_test(it, &r, &s)?))
    });
    it.def_method(&proto, "toString", 0, |it, c| {
        let r = this_obj(it, c, "toString")?.clone();
        let src = it.get_v(&r, &Key::str("source"))?;
        let src = it.to_str(&src)?;
        let flags = it.get_v(&r, &Key::str("flags"))?;
        let flags = it.to_str(&flags)?;
        Ok(Value::string(format!("/{src}/{flags}")))
    });
    it.def_method(&proto, "compile", 2, |it, c| {
        if !is_regexp_obj(&c.this) {
            return it.type_error("RegExp.prototype.compile called on incompatible receiver");
        }
        let Value::Obj(o) = &c.this else { unreachable!() };
        let o = o.clone();
        let (p, f) = match regexp_data(&c.arg(0)) {
            Some((_, src, fl)) => {
                if !c.arg(1).is_undefined() {
                    return it.type_error("Cannot supply flags when constructing one RegExp from another");
                }
                (Value::Str(src), Value::Str(fl))
            }
            None => (c.arg(0), c.arg(1)),
        };
        initialize(it, &o, &p, &f)?;
        Ok(c.this.clone())
    });
    it.def_getter(&proto, "source", |it, c| {
        if !matches!(c.this, Value::Obj(_)) {
            return it.type_error("RegExp.prototype.source getter called on non-object");
        }
        if let Some((_, s, _)) = regexp_data(&c.this) {
            return Ok(Value::string(escape_pattern(&s)));
        }
        if is_regexp_proto(it, &c.this) {
            return Ok(Value::str("(?:)"));
        }
        it.type_error("RegExp.prototype.source getter called on non-RegExp object")
    });
    it.def_getter(&proto, "flags", |it, c| {
        let r = this_obj(it, c, "flags")?.clone();
        let mut out = String::new();
        for (name, ch) in [("hasIndices", 'd'), ("global", 'g'), ("ignoreCase", 'i'), ("multiline", 'm'), ("dotAll", 's'), ("unicode", 'u'), ("unicodeSets", 'v'), ("sticky", 'y')] {
            if it.get_v(&r, &Key::str(name))?.truthy() {
                out.push(ch);
            }
        }
        Ok(Value::string(out))
    });
    it.def_getter(&proto, "global", |it, c| flag_get(it, c, 'g', "global"));
    it.def_getter(&proto, "ignoreCase", |it, c| flag_get(it, c, 'i', "ignoreCase"));
    it.def_getter(&proto, "multiline", |it, c| flag_get(it, c, 'm', "multiline"));
    it.def_getter(&proto, "sticky", |it, c| flag_get(it, c, 'y', "sticky"));
    it.def_getter(&proto, "unicode", |it, c| flag_get(it, c, 'u', "unicode"));
    it.def_getter(&proto, "unicodeSets", |it, c| flag_get(it, c, 'v', "unicodeSets"));
    it.def_getter(&proto, "dotAll", |it, c| flag_get(it, c, 's', "dotAll"));
    it.def_getter(&proto, "hasIndices", |it, c| flag_get(it, c, 'd', "hasIndices"));

    for (name, label, len, f) in [
        ("match", "[Symbol.match]", 1, sym_match as NativeFn),
        ("matchAll", "[Symbol.matchAll]", 1, sym_match_all as NativeFn),
        ("replace", "[Symbol.replace]", 2, sym_replace as NativeFn),
        ("search", "[Symbol.search]", 1, sym_search as NativeFn),
        ("split", "[Symbol.split]", 2, sym_split as NativeFn),
    ] {
        let s = it.wk_sym(name).expect("symbol");
        it.def_sym_method(&proto, &s, label, len, f);
    }

    // %RegExpStringIteratorPrototype%
    let ip = it.protos().iterator.clone();
    let rsi = it.alloc(Object::new(Some(ip), Class::Plain));
    it.def_method(&rsi, "next", 0, rsi_next);
    let tag = it.wk().to_string_tag.clone();
    it.define_data(&rsi, Key::Y(tag.0.id), Value::str("RegExp String Iterator"), CONFIGURABLE);
    it.protos.as_mut().expect("realm").extra.insert("RegExpStringIterator", rsi);
    let _ = is_constructor;
}

// ---------------------------------------------------------------------------
// String.prototype methods that delegate to RegExp
// ---------------------------------------------------------------------------

fn coercible(it: &mut Interp, c: &Call) -> Res<Value> {
    if c.this.is_nullish() {
        return it.type_error("String.prototype method called on null or undefined");
    }
    Ok(c.this.clone())
}

fn delegate(it: &mut Interp, v: &Value, sym: &str, args: &[Value]) -> Res<Option<Value>> {
    if !matches!(v, Value::Obj(_)) {
        return Ok(None);
    }
    let k = sym_key(it, sym);
    match get_method(it, v, &k)? {
        Some(m) => Ok(Some(it.call(&m, v.clone(), args)?)),
        None => Ok(None),
    }
}

fn invoke(it: &mut Interp, rx: &Value, sym: &str, args: &[Value]) -> Res {
    let k = sym_key(it, sym);
    let m = it.get_v(rx, &k)?;
    it.call(&m, rx.clone(), args)
}

pub fn string_match(it: &mut Interp, c: &Call) -> Res {
    let o = coercible(it, c)?;
    let r = c.arg(0);
    if let Some(v) = delegate(it, &r, "match", &[o.clone()])? {
        return Ok(v);
    }
    let s = it.to_str(&o)?;
    let rx = regexp_create(it, &r, "")?;
    invoke(it, &rx, "match", &[Value::Str(s)])
}

pub fn string_match_all(it: &mut Interp, c: &Call) -> Res {
    let o = coercible(it, c)?;
    let r = c.arg(0);
    if !r.is_nullish() {
        if is_regexp(it, &r)? {
            let f = it.get_v(&r, &Key::str("flags"))?;
            if f.is_nullish() {
                return it.type_error("RegExp flags is null or undefined");
            }
            let fs = it.to_str(&f)?;
            if !fs.contains('g') {
                return it.type_error("String.prototype.matchAll called with a non-global RegExp argument");
            }
        }
        if let Some(v) = delegate(it, &r, "matchAll", &[o.clone()])? {
            return Ok(v);
        }
    }
    let s = it.to_str(&o)?;
    let rx = regexp_create(it, &r, "g")?;
    invoke(it, &rx, "matchAll", &[Value::Str(s)])
}

pub fn string_search(it: &mut Interp, c: &Call) -> Res {
    let o = coercible(it, c)?;
    let r = c.arg(0);
    if let Some(v) = delegate(it, &r, "search", &[o.clone()])? {
        return Ok(v);
    }
    let s = it.to_str(&o)?;
    let rx = regexp_create(it, &r, "")?;
    invoke(it, &rx, "search", &[Value::Str(s)])
}

fn index_of(h: &[u16], n: &[u16], from: usize) -> Option<usize> {
    if n.is_empty() {
        return if from <= h.len() { Some(from) } else { None };
    }
    if n.len() > h.len() {
        return None;
    }
    (from..=h.len() - n.len()).find(|&i| &h[i..i + n.len()] == n)
}

pub fn string_replace(it: &mut Interp, c: &Call, all: bool) -> Res {
    let o = coercible(it, c)?;
    let search = c.arg(0);
    let rep = c.arg(1);
    if !search.is_nullish() {
        if all && is_regexp(it, &search)? {
            let f = it.get_v(&search, &Key::str("flags"))?;
            if f.is_nullish() {
                return it.type_error("RegExp flags is null or undefined");
            }
            let fs = it.to_str(&f)?;
            if !fs.contains('g') {
                return it.type_error("replaceAll must be called with a global RegExp");
            }
        }
        if let Some(v) = delegate(it, &search, "replace", &[o.clone(), rep.clone()])? {
            return Ok(v);
        }
    }
    let s = it.to_str(&o)?;
    let needle = it.to_str(&search)?;
    let functional = rep.as_obj().is_some_and(|o| o.is_callable());
    let tpl: Vec<u16> = if functional { Vec::new() } else { to_u16(&it.to_str(&rep)?) };
    let h = to_u16(&s);
    let n = to_u16(&needle);
    let mut positions = Vec::new();
    let adv = n.len().max(1);
    let mut p = index_of(&h, &n, 0);
    while let Some(pos) = p {
        positions.push(pos);
        if !all {
            break;
        }
        p = index_of(&h, &n, pos + adv);
    }
    if positions.is_empty() {
        return Ok(Value::Str(s));
    }
    let mut out: Vec<u16> = Vec::new();
    let mut end = 0usize;
    for pos in positions {
        out.extend_from_slice(&h[end..pos]);
        if functional {
            let r = it.call(&rep, Value::Undefined, &[Value::Str(needle.clone()), Value::Num(pos as f64), Value::Str(s.clone())])?;
            out.extend(it.to_str(&r)?.encode_utf16());
        } else {
            let sub = get_substitution(it, &n, &h, pos, &[], &Value::Undefined, &tpl)?;
            out.extend_from_slice(&sub);
        }
        end = pos + n.len();
    }
    if end < h.len() {
        out.extend_from_slice(&h[end..]);
    }
    Ok(units_str(&out))
}

pub fn string_split(it: &mut Interp, c: &Call) -> Res {
    let o = coercible(it, c)?;
    let sep = c.arg(0);
    let limit = c.arg(1);
    if let Some(v) = delegate(it, &sep, "split", &[o.clone(), limit.clone()])? {
        return Ok(v);
    }
    let s = it.to_str(&o)?;
    let lim: u32 = match limit {
        Value::Undefined => u32::MAX,
        v => to_uint32(it.to_number(&v)?),
    };
    let r = it.to_str(&sep)?;
    if lim == 0 {
        return Ok(it.new_array(Vec::new()));
    }
    if sep.is_undefined() {
        return Ok(it.new_array(vec![Value::Str(s)]));
    }
    let h = to_u16(&s);
    let n = to_u16(&r);
    let mut out: Vec<Value> = Vec::new();
    if n.is_empty() {
        for u in h.iter().take(lim as usize) {
            out.push(units_str(&[*u]));
        }
        return Ok(it.new_array(out));
    }
    if h.is_empty() {
        return Ok(it.new_array(vec![Value::Str(s)]));
    }
    let mut i = 0usize;
    let mut j = index_of(&h, &n, 0);
    while let Some(pos) = j {
        out.push(units_str(&h[i..pos]));
        if out.len() as u32 >= lim {
            return Ok(it.new_array(out));
        }
        i = pos + n.len();
        j = index_of(&h, &n, i);
    }
    out.push(units_str(&h[i..]));
    Ok(it.new_array(out))
}
