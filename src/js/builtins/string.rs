//! String and RegExp.
use super::*;
use alloc::format;

pub fn setup(it: &mut Interp) {
    let proto = it.protos().string.clone();
    let ctor = it.make_ctor("String", 1, string_ctor, &proto);
    it.def_method(&ctor, "fromCharCode", 1, |it, c| {
        let mut units = Vec::new();
        for a in c.args {
            units.push(to_int32(it.to_number(a)?) as u16);
        }
        Ok(Value::string(from_u16(&units)))
    });
    it.def_method(&ctor, "fromCodePoint", 1, |it, c| {
        let mut units: Vec<u16> = Vec::new();
        for a in c.args {
            let n = it.to_number(a)?;
            if !(n >= 0.0 && n <= 1114111.0 && n == crate::math::trunc(n)) {
                return Err(it.error_ctl("RangeError", &format!("Invalid code point {}", num_to_string(n))));
            }
            let cp = n as u32;
            if cp >= 0x10000 {
                let v = cp - 0x10000;
                units.push(0xd800 + (v >> 10) as u16);
                units.push(0xdc00 + (v & 0x3ff) as u16);
            } else {
                units.push(cp as u16);
            }
        }
        Ok(Value::string(from_u16(&units)))
    });
    it.def_method(&ctor, "raw", 1, |it, c| {
        let strings = it.get_v(&c.arg(0), &Key::str("raw"))?;
        let parts = it.array_like_to_vec(&strings)?;
        let mut out = String::new();
        for (i, p) in parts.iter().enumerate() {
            out.push_str(&it.to_str(p)?);
            if i + 1 < parts.len() && i + 1 < c.args.len() {
                out.push_str(&it.to_str(&c.args[i + 1])?);
            }
        }
        Ok(Value::string(out))
    });

    let methods: &[(&str, u32, NativeFn)] = &[
        ("toString", 0, |it, c| this_prim_str(it, c)),
        ("valueOf", 0, |it, c| this_prim_str(it, c)),
        ("charAt", 1, char_at),
        ("charCodeAt", 1, char_code_at),
        ("codePointAt", 1, code_point_at),
        ("at", 1, at),
        ("indexOf", 1, index_of),
        ("lastIndexOf", 1, last_index_of),
        ("includes", 1, includes),
        ("startsWith", 1, starts_with),
        ("endsWith", 1, ends_with),
        ("slice", 2, slice),
        ("substring", 2, substring),
        ("substr", 2, substr),
        ("toUpperCase", 0, |it, c| Ok(Value::string(this_str(it, c)?.to_uppercase()))),
        ("toLowerCase", 0, |it, c| Ok(Value::string(this_str(it, c)?.to_lowercase()))),
        ("toLocaleUpperCase", 0, |it, c| Ok(Value::string(this_str(it, c)?.to_uppercase()))),
        ("toLocaleLowerCase", 0, |it, c| Ok(Value::string(this_str(it, c)?.to_lowercase()))),
        ("trim", 0, |it, c| Ok(Value::str(this_str(it, c)?.trim_matches(is_js_ws)))),
        ("trimStart", 0, |it, c| Ok(Value::str(this_str(it, c)?.trim_start_matches(is_js_ws)))),
        ("trimEnd", 0, |it, c| Ok(Value::str(this_str(it, c)?.trim_end_matches(is_js_ws)))),
        ("trimLeft", 0, |it, c| Ok(Value::str(this_str(it, c)?.trim_start_matches(is_js_ws)))),
        ("trimRight", 0, |it, c| Ok(Value::str(this_str(it, c)?.trim_end_matches(is_js_ws)))),
        ("padStart", 2, |it, c| pad(it, c, true)),
        ("padEnd", 2, |it, c| pad(it, c, false)),
        ("repeat", 1, repeat),
        ("concat", 1, concat),
        ("split", 2, super::regexp::string_split),
        ("replace", 2, |it, c| super::regexp::string_replace(it, c, false)),
        ("replaceAll", 2, |it, c| super::regexp::string_replace(it, c, true)),
        ("match", 1, super::regexp::string_match),
        ("matchAll", 1, super::regexp::string_match_all),
        ("search", 1, super::regexp::string_search),
        ("localeCompare", 1, locale_compare),
        ("normalize", 0, |it, c| Ok(Value::Str(this_str(it, c)?))),
        ("isWellFormed", 0, |_, _| Ok(Value::Bool(true))),
        ("anchor", 1, |it, c| html_wrap(it, c, "a", "name")),
        ("link", 1, |it, c| html_wrap(it, c, "a", "href")),
    ];
    for (n, l, f) in methods {
        it.def_method(&proto, n, *l, *f);
    }
    let iter_sym = it.wk().iterator.clone();
    it.def_sym_method(&proto, &iter_sym, "[Symbol.iterator]", 0, |it, c| {
        let s = this_str(it, c)?;
        let items: Vec<Value> = s.chars().map(|ch| Value::string(ch.to_string())).collect();
        Ok(it.make_list_iterator(items))
    });
    super::regexp::setup(it);
}

fn html_wrap(it: &mut Interp, c: &Call, tag: &str, attr: &str) -> Res {
    let s = this_str(it, c)?;
    let v = it.arg_str(c, 0)?;
    Ok(Value::string(format!("<{tag} {attr}=\"{}\">{s}</{tag}>", v.replace('"', "&quot;"))))
}

fn string_ctor(it: &mut Interp, c: &Call) -> Res {
    let s: JsStr = if c.args.is_empty() {
        Rc::from("")
    } else if c.new_target.is_none() {
        if let Value::Sym(sym) = &c.args[0] {
            Rc::from(format!("Symbol({})", sym.0.desc.as_deref().unwrap_or("")))
        } else {
            it.to_str(&c.args[0])?
        }
    } else {
        it.to_str(&c.args[0])?
    };
    if c.new_target.is_none() {
        return Ok(Value::Str(s));
    }
    let proto = it.protos().string.clone();
    let p = it.proto_from_call(c, &proto)?;
    Ok(Value::Obj(it.alloc(Object::new(Some(p), Class::Str(s)))))
}

pub fn this_str(it: &mut Interp, c: &Call) -> Res<JsStr> {
    match &c.this {
        Value::Str(s) => Ok(s.clone()),
        Value::Undefined | Value::Null => it.type_error("String.prototype method called on null or undefined"),
        v => it.to_str(v),
    }
}

fn this_prim_str(it: &mut Interp, c: &Call) -> Res {
    match &c.this {
        Value::Str(_) => Ok(c.this.clone()),
        Value::Obj(o) => match &o.borrow().class {
            Class::Str(s) => Ok(Value::Str(s.clone())),
            _ => Err(it.error_ctl("TypeError", "String.prototype.toString requires that 'this' be a String")),
        },
        _ => it.type_error("String.prototype.toString requires that 'this' be a String"),
    }
}

fn clamp_pos(n: f64, len: usize) -> usize {
    let n = to_integer(n);
    if n < 0.0 { 0 } else { n.min(len as f64) as usize }
}

fn char_at(it: &mut Interp, c: &Call) -> Res {
    let s = this_str(it, c)?;
    let n = to_integer(it.arg_num(c, 0)?);
    if n < 0.0 {
        return Ok(Value::str(""));
    }
    Ok(match it.str_at16(&s, n as usize) {
        Some(u) => Value::string(from_u16(&[u])),
        None => Value::str(""),
    })
}

fn char_code_at(it: &mut Interp, c: &Call) -> Res {
    let s = this_str(it, c)?;
    let n = to_integer(it.arg_num(c, 0)?);
    if n < 0.0 {
        return Ok(Value::Num(f64::NAN));
    }
    Ok(Value::Num(it.str_at16(&s, n as usize).map_or(f64::NAN, |u| u as f64)))
}

fn code_point_at(it: &mut Interp, c: &Call) -> Res {
    let s = this_str(it, c)?;
    let n = to_integer(it.arg_num(c, 0)?);
    if n < 0.0 {
        return Ok(Value::Undefined);
    }
    let i = n as usize;
    let Some(u) = it.str_at16(&s, i) else { return Ok(Value::Undefined) };
    if (0xD800..0xDC00).contains(&u) {
        if let Some(l) = it.str_at16(&s, i + 1) {
            if (0xDC00..0xE000).contains(&l) {
                return Ok(Value::Num((0x10000 + ((u as u32 - 0xD800) << 10) + (l as u32 - 0xDC00)) as f64));
            }
        }
    }
    Ok(Value::Num(u as f64))
}

fn at(it: &mut Interp, c: &Call) -> Res {
    let s = this_str(it, c)?;
    let len = u16_len(&s) as f64;
    let n = to_integer(it.arg_num(c, 0)?);
    let i = if n < 0.0 { len + n } else { n };
    if i < 0.0 || i >= len {
        return Ok(Value::Undefined);
    }
    Ok(Value::string(u16_slice(&s, i as usize, i as usize + 1)))
}

fn no_regex(it: &mut Interp, v: &Value, what: &str) -> Res<()> {
    if let Value::Obj(o) = v {
        if matches!(o.borrow().class, Class::RegExp(_)) {
            return it.type_error(&format!("First argument to String.prototype.{what} must not be a regular expression"));
        }
    }
    Ok(())
}

fn index_of(it: &mut Interp, c: &Call) -> Res {
    let s = this_str(it, c)?;
    let needle = it.arg_str(c, 0)?;
    let from = clamp_pos(it.arg_num(c, 1)?, u16_len(&s));
    Ok(Value::Num(u16_index_of(&s, &needle, from).map_or(-1.0, |i| i as f64)))
}

fn last_index_of(it: &mut Interp, c: &Call) -> Res {
    let s = this_str(it, c)?;
    let needle = it.arg_str(c, 0)?;
    let n = it.arg_num(c, 1)?;
    let from = if n.is_nan() { usize::MAX } else { clamp_pos(n, u16_len(&s)) };
    Ok(Value::Num(u16_last_index_of(&s, &needle, from).map_or(-1.0, |i| i as f64)))
}

fn includes(it: &mut Interp, c: &Call) -> Res {
    let s = this_str(it, c)?;
    no_regex(it, &c.arg(0), "includes")?;
    let needle = it.arg_str(c, 0)?;
    let from = clamp_pos(it.arg_num(c, 1)?, u16_len(&s));
    Ok(Value::Bool(u16_index_of(&s, &needle, from).is_some()))
}

fn starts_with(it: &mut Interp, c: &Call) -> Res {
    let s = this_str(it, c)?;
    no_regex(it, &c.arg(0), "startsWith")?;
    let needle = it.arg_str(c, 0)?;
    let len = u16_len(&s);
    let from = clamp_pos(it.arg_num(c, 1)?, len);
    let tail = u16_slice(&s, from, len);
    Ok(Value::Bool(tail.starts_with(&*needle)))
}

fn ends_with(it: &mut Interp, c: &Call) -> Res {
    let s = this_str(it, c)?;
    no_regex(it, &c.arg(0), "endsWith")?;
    let needle = it.arg_str(c, 0)?;
    let len = u16_len(&s);
    let end = match c.arg(1) {
        Value::Undefined => len,
        v => clamp_pos(it.to_number(&v)?, len),
    };
    let head = u16_slice(&s, 0, end);
    Ok(Value::Bool(head.ends_with(&*needle)))
}

fn slice(it: &mut Interp, c: &Call) -> Res {
    let s = this_str(it, c)?;
    let len = u16_len(&s);
    let rel = |n: f64| -> usize {
        let n = to_integer(n);
        if n < 0.0 { (len as f64 + n).max(0.0) as usize } else { n.min(len as f64) as usize }
    };
    let st = rel(it.arg_num(c, 0)?);
    let en = match c.arg(1) {
        Value::Undefined => len,
        v => rel(it.to_number(&v)?),
    };
    Ok(Value::string(if st < en { u16_slice(&s, st, en) } else { String::new() }))
}

fn substring(it: &mut Interp, c: &Call) -> Res {
    let s = this_str(it, c)?;
    let len = u16_len(&s);
    let a = clamp_pos(it.arg_num(c, 0)?, len);
    let b = match c.arg(1) {
        Value::Undefined => len,
        v => clamp_pos(it.to_number(&v)?, len),
    };
    Ok(Value::string(u16_slice(&s, a.min(b), a.max(b))))
}

fn substr(it: &mut Interp, c: &Call) -> Res {
    let s = this_str(it, c)?;
    let len = u16_len(&s);
    let n = to_integer(it.arg_num(c, 0)?);
    let st = if n < 0.0 { (len as f64 + n).max(0.0) as usize } else { n.min(len as f64) as usize };
    let l = match c.arg(1) {
        Value::Undefined => len - st,
        v => (to_integer(it.to_number(&v)?).max(0.0) as usize).min(len - st),
    };
    Ok(Value::string(u16_slice(&s, st, st + l)))
}

fn pad(it: &mut Interp, c: &Call, start: bool) -> Res {
    let s = this_str(it, c)?;
    let target = to_integer(it.arg_num(c, 0)?).max(0.0) as usize;
    let fill: JsStr = match c.arg(1) {
        Value::Undefined => Rc::from(" "),
        v => it.to_str(&v)?,
    };
    let len = u16_len(&s);
    if target <= len || fill.is_empty() {
        return Ok(Value::Str(s));
    }
    if target > 100_000_000 {
        return Err(it.error_ctl("RangeError", "Invalid string length"));
    }
    let need = target - len;
    let fill_u: Vec<u16> = to_u16(&fill);
    let mut padding: Vec<u16> = Vec::with_capacity(need);
    while padding.len() < need {
        let take = (need - padding.len()).min(fill_u.len());
        padding.extend_from_slice(&fill_u[..take]);
    }
    let p = from_u16(&padding);
    Ok(Value::string(if start { format!("{p}{s}") } else { format!("{s}{p}") }))
}

fn repeat(it: &mut Interp, c: &Call) -> Res {
    let s = this_str(it, c)?;
    let n = to_integer(it.arg_num(c, 0)?);
    if n < 0.0 || n.is_infinite() || (n * s.len() as f64) > 200_000_000.0 {
        return Err(it.error_ctl("RangeError", "Invalid count value"));
    }
    Ok(Value::string(s.repeat(n as usize)))
}

fn concat(it: &mut Interp, c: &Call) -> Res {
    let mut s = this_str(it, c)?.to_string();
    for a in c.args {
        s.push_str(&it.to_str(a)?);
    }
    Ok(Value::string(s))
}

fn locale_compare(it: &mut Interp, c: &Call) -> Res {
    let a = this_str(it, c)?;
    let b = it.arg_str(c, 0)?;
    let numeric = match c.arg(2) {
        Value::Obj(_) => it.get_str(&c.arg(2), "numeric")?.truthy(),
        _ => false,
    };
    Ok(Value::Num(locale_cmp(&a, &b, numeric) as f64))
}

pub fn locale_cmp(a: &str, b: &str, numeric: bool) -> i32 {
    use core::cmp::Ordering::*;
    let fold = |c: char| c.to_lowercase().next().unwrap_or(c);
    let (mut ai, mut bi) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => break,
            (None, Some(_)) => return -1,
            (Some(_), None) => return 1,
            (Some(x), Some(y)) => {
                if numeric && x.is_ascii_digit() && y.is_ascii_digit() {
                    let mut xs = String::new();
                    let mut ys = String::new();
                    while let Some(&d) = ai.peek() {
                        if d.is_ascii_digit() {
                            xs.push(d);
                            ai.next();
                        } else {
                            break;
                        }
                    }
                    while let Some(&d) = bi.peek() {
                        if d.is_ascii_digit() {
                            ys.push(d);
                            bi.next();
                        } else {
                            break;
                        }
                    }
                    let xn = xs.trim_start_matches('0');
                    let yn = ys.trim_start_matches('0');
                    match xn.len().cmp(&yn.len()).then_with(|| xn.cmp(yn)) {
                        Less => return -1,
                        Greater => return 1,
                        Equal => continue,
                    }
                }
                // punctuation sorts before digits before letters
                let class = |c: char| if c.is_alphabetic() { 2 } else if c.is_numeric() { 1 } else { 0 };
                let (cx, cy) = (class(x), class(y));
                if cx != cy {
                    return if cx < cy { -1 } else { 1 };
                }
                let (fx, fy) = (fold(x), fold(y));
                if fx != fy {
                    return if fx < fy { -1 } else { 1 };
                }
                ai.next();
                bi.next();
            }
        }
    }
    // tie-break: lowercase before uppercase
    for (x, y) in a.chars().zip(b.chars()) {
        if x != y {
            return if x.is_lowercase() { -1 } else { 1 };
        }
    }
    0
}


pub use super::regexp::new_regexp;
