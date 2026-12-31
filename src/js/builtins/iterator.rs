//! The `Iterator` global and iterator helpers (ECMA-262 2025 §27.1): `Iterator.from`,
//! `Iterator.concat`, `map`/`filter`/`take`/`drop`/`flatMap` (lazy helper objects) and
//! `reduce`/`toArray`/`forEach`/`some`/`every`/`find`.
use super::binary::get_method;
use crate::js::{interp::Interp, value::*};
use alloc::{boxed::Box, format, vec::Vec};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Map,
    Filter,
    Take,
    Drop,
    FlatMap,
    Concat,
    /// `Iterator.from` wrapper (%WrapForValidIteratorPrototype%).
    Wrap,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum State {
    Start,
    Yielded,
    Running,
    Done,
}

/// State of a helper object (the spec's generator closure, flattened).
pub struct Helper {
    pub kind: Kind,
    pub state: State,
    /// Underlying iterator and its `next` method.
    pub iter: Value,
    pub next: Value,
    pub f: Value,
    pub counter: f64,
    pub remaining: f64,
    /// flatMap's / concat's current inner iterator and `next`.
    pub inner: Option<(Value, Value)>,
    /// concat: remaining (iterable, method) pairs.
    pub items: Vec<(Value, Value)>,
}

impl Helper {
    pub fn values(&self) -> Vec<&Value> {
        let mut v = alloc::vec![&self.iter, &self.next, &self.f];
        if let Some((a, b)) = &self.inner {
            v.push(a);
            v.push(b);
        }
        for (a, b) in &self.items {
            v.push(a);
            v.push(b);
        }
        v
    }
}

fn helper_of(it: &mut Interp, v: &Value, wrap: bool) -> Res<Obj> {
    if let Value::Obj(o) = v {
        if let Class::IterHelper(h) = &o.borrow().class {
            if (h.kind == Kind::Wrap) == wrap {
                return Ok(o.clone());
            }
        }
    }
    Err(it.error_ctl("TypeError", "incompatible receiver"))
}

/// IteratorStepValue: `None` when done.
fn step_value(it: &mut Interp, iter: &Value, next: &Value) -> Res<Option<Value>> {
    let r = it.call(next, iter.clone(), &[])?;
    if !matches!(r, Value::Obj(_)) {
        return Err(it.error_ctl("TypeError", "Iterator result is not an object"));
    }
    if it.get_v(&r, &Key::str("done"))?.truthy() {
        return Ok(None);
    }
    Ok(Some(it.get_v(&r, &Key::str("value"))?))
}

/// IteratorClose with a normal completion: errors from `return` propagate.
fn close_normal(it: &mut Interp, iter: &Value) -> Res<()> {
    let ret = get_method(it, iter, &Key::str("return"))?;
    if let Some(ret) = ret {
        let r = it.call(&ret, iter.clone(), &[])?;
        if !matches!(r, Value::Obj(_)) {
            return Err(it.error_ctl("TypeError", "iterator.return() did not return an object"));
        }
    }
    Ok(())
}

/// IteratorClose with a throw completion: the original error wins.
fn close_throw(it: &mut Interp, iter: &Value, err: Ctl) -> Ctl {
    if let Ok(Some(ret)) = get_method(it, iter, &Key::str("return")) {
        let _ = it.call(&ret, iter.clone(), &[]);
    }
    err
}

/// Run `r`; on a throw, close `iter` first.
fn or_close<T>(it: &mut Interp, iter: &Value, r: Res<T>) -> Res<T> {
    match r {
        Ok(v) => Ok(v),
        Err(e) => Err(close_throw(it, iter, e)),
    }
}

/// GetIteratorDirect.
fn direct(it: &mut Interp, o: &Value) -> Res<(Value, Value)> {
    let next = it.get_v(o, &Key::str("next"))?;
    Ok((o.clone(), next))
}

/// GetIteratorFlattenable.
fn flattenable(it: &mut Interp, v: &Value, strings: bool) -> Res<(Value, Value)> {
    let is_obj = matches!(v, Value::Obj(_));
    if !is_obj && !(strings && matches!(v, Value::Str(_))) {
        return Err(it.error_ctl("TypeError", "value is not an object"));
    }
    let key = Key::Y(it.wk().iterator.0.id);
    let iter = match get_method(it, v, &key)? {
        None => v.clone(),
        Some(m) => it.call(&m, v.clone(), &[])?,
    };
    if !matches!(iter, Value::Obj(_)) {
        return Err(it.error_ctl("TypeError", "iterator is not an object"));
    }
    direct(it, &iter)
}

fn this_object(it: &mut Interp, c: &Call) -> Res<Value> {
    if matches!(c.this, Value::Obj(_)) {
        Ok(c.this.clone())
    } else {
        Err(it.error_ctl("TypeError", "Iterator.prototype method called on a non-object"))
    }
}

fn require_callable(it: &mut Interp, o: &Value, f: &Value) -> Res<()> {
    if matches!(f, Value::Obj(fo) if fo.is_callable()) {
        return Ok(());
    }
    let e = it.error_ctl("TypeError", "argument is not a function");
    Err(close_throw(it, o, e))
}

fn new_helper(it: &mut Interp, h: Helper) -> Value {
    let proto = it.protos().extra.get(if h.kind == Kind::Wrap { "WrapForValidIteratorPrototype" } else { "IteratorHelperPrototype" }).cloned();
    Value::Obj(it.alloc(Object::new(proto, Class::IterHelper(Box::new(h)))))
}

fn helper(kind: Kind, iter: Value, next: Value, f: Value, remaining: f64) -> Helper {
    Helper { kind, state: State::Start, iter, next, f, counter: 0.0, remaining, inner: None, items: Vec::new() }
}

fn lazy(it: &mut Interp, c: &Call, kind: Kind) -> Res {
    let o = this_object(it, c)?;
    require_callable(it, &o, &c.arg(0))?;
    let (iter, next) = direct(it, &o)?;
    Ok(new_helper(it, helper(kind, iter, next, c.arg(0), 0.0)))
}

fn limit_arg(it: &mut Interp, o: &Value, v: &Value) -> Res<f64> {
    let n = match it.to_number(v) {
        Ok(n) => n,
        Err(e) => return Err(close_throw(it, o, e)),
    };
    if n.is_nan() {
        let e = it.error_ctl("RangeError", "limit must be a number");
        return Err(close_throw(it, o, e));
    }
    let n = to_integer(n);
    if n < 0.0 {
        let e = it.error_ctl("RangeError", "limit must be positive");
        return Err(close_throw(it, o, e));
    }
    Ok(n)
}

fn take_drop(it: &mut Interp, c: &Call, kind: Kind) -> Res {
    let o = this_object(it, c)?;
    let n = limit_arg(it, &o, &c.arg(0))?;
    let (iter, next) = direct(it, &o)?;
    Ok(new_helper(it, helper(kind, iter, next, Value::Undefined, n)))
}

/// One resumption of a helper: `Some(value)` for a yield, `None` when finished.
fn advance(it: &mut Interp, h: &mut Helper) -> Res<Option<Value>> {
    let (iter, next, f) = (h.iter.clone(), h.next.clone(), h.f.clone());
    match h.kind {
        Kind::Map => {
            let Some(v) = step_value(it, &iter, &next)? else { return Ok(None) };
            let r = it.call(&f, Value::Undefined, &[v, Value::Num(h.counter)]);
            let r = or_close(it, &iter, r)?;
            h.counter += 1.0;
            Ok(Some(r))
        }
        Kind::Filter => loop {
            let Some(v) = step_value(it, &iter, &next)? else { return Ok(None) };
            let r = it.call(&f, Value::Undefined, &[v.clone(), Value::Num(h.counter)]);
            let r = or_close(it, &iter, r)?;
            h.counter += 1.0;
            if r.truthy() {
                return Ok(Some(v));
            }
        },
        Kind::Take => {
            if h.remaining == 0.0 {
                close_normal(it, &iter)?;
                return Ok(None);
            }
            if h.remaining.is_finite() {
                h.remaining -= 1.0;
            }
            step_value(it, &iter, &next)
        }
        Kind::Drop => {
            while h.remaining > 0.0 {
                if h.remaining.is_finite() {
                    h.remaining -= 1.0;
                }
                if step_value(it, &iter, &next)?.is_none() {
                    return Ok(None);
                }
            }
            step_value(it, &iter, &next)
        }
        Kind::FlatMap => loop {
            if let Some((ii, inext)) = h.inner.clone() {
                let r = step_value(it, &ii, &inext);
                match or_close(it, &iter, r)? {
                    Some(v) => return Ok(Some(v)),
                    None => h.inner = None,
                }
                continue;
            }
            let Some(v) = step_value(it, &iter, &next)? else { return Ok(None) };
            let mapped = it.call(&f, Value::Undefined, &[v, Value::Num(h.counter)]);
            let mapped = or_close(it, &iter, mapped)?;
            let inner = flattenable(it, &mapped, false);
            h.inner = Some(or_close(it, &iter, inner)?);
            h.counter += 1.0;
        },
        Kind::Concat => loop {
            if let Some((ii, inext)) = h.inner.clone() {
                match step_value(it, &ii, &inext)? {
                    Some(v) => return Ok(Some(v)),
                    None => h.inner = None,
                }
                continue;
            }
            if h.items.is_empty() {
                return Ok(None);
            }
            let (obj, m) = h.items.remove(0);
            let iter = it.call(&m, obj, &[])?;
            if !matches!(iter, Value::Obj(_)) {
                return Err(it.error_ctl("TypeError", "iterator is not an object"));
            }
            h.inner = Some(direct(it, &iter)?);
        },
        Kind::Wrap => Ok(None),
    }
}

fn take_state(o: &Obj) -> Option<Helper> {
    let mut b = o.borrow_mut();
    let Class::IterHelper(h) = &mut b.class else { return None };
    let st = Helper { kind: h.kind, state: h.state, iter: h.iter.clone(), next: h.next.clone(), f: h.f.clone(), counter: h.counter, remaining: h.remaining, inner: h.inner.take(), items: core::mem::take(&mut h.items) };
    h.state = State::Running;
    Some(st)
}

fn put_state(o: &Obj, st: Helper) {
    if let Class::IterHelper(h) = &mut o.borrow_mut().class {
        **h = st;
    }
}

fn helper_state(o: &Obj) -> State {
    match &o.borrow().class {
        Class::IterHelper(h) => h.state,
        _ => State::Done,
    }
}

fn helper_next(it: &mut Interp, c: &Call) -> Res {
    let o = helper_of(it, &c.this, false)?;
    match helper_state(&o) {
        State::Running => return it.type_error("Generator is already running"),
        State::Done => return Ok(it.make_iter_result(Value::Undefined, true)),
        _ => {}
    }
    let mut st = take_state(&o).expect("helper");
    let r = advance(it, &mut st);
    match r {
        Ok(Some(v)) => {
            st.state = State::Yielded;
            put_state(&o, st);
            Ok(it.make_iter_result(v, false))
        }
        Ok(None) => {
            st.state = State::Done;
            put_state(&o, st);
            Ok(it.make_iter_result(Value::Undefined, true))
        }
        Err(e) => {
            st.state = State::Done;
            st.inner = None;
            put_state(&o, st);
            Err(e)
        }
    }
}

fn helper_return(it: &mut Interp, c: &Call) -> Res {
    let o = helper_of(it, &c.this, false)?;
    let state = helper_state(&o);
    match state {
        State::Running => return it.type_error("Generator is already running"),
        State::Done => return Ok(it.make_iter_result(Value::Undefined, true)),
        _ => {}
    }
    let mut st = take_state(&o).expect("helper");
    st.state = State::Done;
    let inner = st.inner.take();
    let (iter, kind) = (st.iter.clone(), st.kind);
    put_state(&o, st);
    if state == State::Start {
        if kind != Kind::Concat {
            close_normal(it, &iter)?;
        }
        return Ok(it.make_iter_result(Value::Undefined, true));
    }
    match kind {
        Kind::Concat => {
            if let Some((ii, _)) = inner {
                close_normal(it, &ii)?;
            }
        }
        Kind::FlatMap => {
            if let Some((ii, _)) = inner {
                if let Err(e) = close_normal(it, &ii) {
                    return Err(close_throw(it, &iter, e));
                }
            }
            close_normal(it, &iter)?;
        }
        _ => close_normal(it, &iter)?,
    }
    Ok(it.make_iter_result(Value::Undefined, true))
}

/// Eager helpers. mode: 0 reduce, 1 toArray, 2 forEach, 3 some, 4 every, 5 find
fn eager(it: &mut Interp, c: &Call, mode: u8) -> Res {
    let o = this_object(it, c)?;
    if mode != 1 {
        require_callable(it, &o, &c.arg(0))?;
    }
    let (iter, next) = direct(it, &o)?;
    let f = c.arg(0);
    let mut counter = 0.0;
    let mut out = Vec::new();
    let mut acc = Value::Undefined;
    if mode == 0 {
        if c.args.len() > 1 {
            acc = c.arg(1);
        } else {
            match step_value(it, &iter, &next)? {
                Some(v) => acc = v,
                None => return it.type_error("Reduce of empty iterator with no initial value"),
            }
            counter = 1.0;
        }
    }
    loop {
        let Some(v) = step_value(it, &iter, &next)? else {
            return Ok(match mode {
                0 => acc,
                1 => it.new_array(out),
                3 => Value::Bool(false),
                4 => Value::Bool(true),
                _ => Value::Undefined,
            });
        };
        match mode {
            1 => out.push(v),
            0 => {
                let r = it.call(&f, Value::Undefined, &[acc, v, Value::Num(counter)]);
                acc = or_close(it, &iter, r)?;
            }
            _ => {
                let r = it.call(&f, Value::Undefined, &[v.clone(), Value::Num(counter)]);
                let r = or_close(it, &iter, r)?.truthy();
                let hit = match mode {
                    3 if r => Some(Value::Bool(true)),
                    4 if !r => Some(Value::Bool(false)),
                    5 if r => Some(v),
                    _ => None,
                };
                if let Some(res) = hit {
                    close_normal(it, &iter)?;
                    return Ok(res);
                }
            }
        }
        counter += 1.0;
    }
}

/// SetterThatIgnoresPrototypeProperties.
fn ignoring_setter(it: &mut Interp, c: &Call, key: Key) -> Res {
    let Value::Obj(o) = &c.this else { return it.type_error("setter called on a non-object") };
    let home = it.protos().iterator.clone();
    if o.ptr_eq(&home) {
        return it.type_error("Cannot assign to this property of Iterator.prototype");
    }
    if it.own_prop_mut(o, &key)?.is_none() {
        if !o.borrow().extensible {
            return it.type_error("object is not extensible");
        }
        it.define_data(o, key, c.arg(0), ALL);
    } else {
        it.set_obj(o, key, c.arg(0), &c.this)?;
    }
    Ok(Value::Undefined)
}

pub fn setup(it: &mut Interp) {
    let ip = it.protos().iterator.clone();
    let ctor = it.new_native_data(
        "Iterator",
        0,
        |it, c| {
            match &c.new_target {
                None => return it.type_error("Constructor Iterator requires 'new'"),
                Some(nt) if nt.ptr_eq(c.callee) => return it.type_error("Abstract class Iterator not directly constructable"),
                _ => {}
            }
            let p = it.protos().iterator.clone();
            let proto = it.proto_from_call(c, &p)?;
            Ok(Value::Obj(it.alloc(Object::new(Some(proto), Class::Plain))))
        },
        Value::Undefined,
        true,
    );
    it.define_data(&ctor, it.names.prototype.clone(), Value::Obj(ip.clone()), 0);
    let g = it.global.clone();
    it.define_data(&g, Key::str("Iterator"), Value::Obj(ctor.clone()), HIDDEN);
    it.protos.as_mut().expect("realm").extra.insert("ctor:Iterator", ctor.clone());

    // accessors on Iterator.prototype: constructor and @@toStringTag
    let tag = it.wk().to_string_tag.clone();
    let gt = it.new_native("get [Symbol.toStringTag]", 0, |_, _| Ok(Value::str("Iterator")));
    let st = it.new_native("set [Symbol.toStringTag]", 1, |it, c| {
        let k = Key::Y(it.wk().to_string_tag.0.id);
        ignoring_setter(it, c, k)
    });
    it.define_accessor_part(&ip, Key::Y(tag.0.id), Some(gt), true, CONFIGURABLE);
    it.define_accessor_part(&ip, Key::Y(tag.0.id), Some(st), false, CONFIGURABLE);
    let gc = it.new_native("get constructor", 0, |it, _| Ok(Value::Obj(it.protos().extra.get("ctor:Iterator").cloned().expect("Iterator"))));
    let sc = it.new_native("set constructor", 1, |it, c| ignoring_setter(it, c, Key::str("constructor")));
    it.define_accessor_part(&ip, Key::str("constructor"), Some(gc), true, CONFIGURABLE);
    it.define_accessor_part(&ip, Key::str("constructor"), Some(sc), false, CONFIGURABLE);

    it.def_method(&ip, "map", 1, |it, c| lazy(it, c, Kind::Map));
    it.def_method(&ip, "filter", 1, |it, c| lazy(it, c, Kind::Filter));
    it.def_method(&ip, "flatMap", 1, |it, c| lazy(it, c, Kind::FlatMap));
    it.def_method(&ip, "take", 1, |it, c| take_drop(it, c, Kind::Take));
    it.def_method(&ip, "drop", 1, |it, c| take_drop(it, c, Kind::Drop));
    it.def_method(&ip, "reduce", 1, |it, c| eager(it, c, 0));
    it.def_method(&ip, "toArray", 0, |it, c| eager(it, c, 1));
    it.def_method(&ip, "forEach", 1, |it, c| eager(it, c, 2));
    it.def_method(&ip, "some", 1, |it, c| eager(it, c, 3));
    it.def_method(&ip, "every", 1, |it, c| eager(it, c, 4));
    it.def_method(&ip, "find", 1, |it, c| eager(it, c, 5));

    // %IteratorHelperPrototype%
    let hp = it.alloc(Object::new(Some(ip.clone()), Class::Plain));
    it.def_method(&hp, "next", 0, helper_next);
    it.def_method(&hp, "return", 0, helper_return);
    it.define_data(&hp, Key::Y(tag.0.id), Value::str("Iterator Helper"), CONFIGURABLE);
    it.protos.as_mut().expect("realm").extra.insert("IteratorHelperPrototype", hp);

    // %WrapForValidIteratorPrototype%
    let wp = it.alloc(Object::new(Some(ip.clone()), Class::Plain));
    it.def_method(&wp, "next", 0, |it, c| {
        let o = helper_of(it, &c.this, true)?;
        let (iter, next) = match &o.borrow().class {
            Class::IterHelper(h) => (h.iter.clone(), h.next.clone()),
            _ => unreachable!(),
        };
        it.call(&next, iter, &[])
    });
    it.def_method(&wp, "return", 0, |it, c| {
        let o = helper_of(it, &c.this, true)?;
        let iter = match &o.borrow().class {
            Class::IterHelper(h) => h.iter.clone(),
            _ => unreachable!(),
        };
        match get_method(it, &iter, &Key::str("return"))? {
            None => Ok(it.make_iter_result(Value::Undefined, true)),
            Some(m) => it.call(&m, iter, &[]),
        }
    });
    it.protos.as_mut().expect("realm").extra.insert("WrapForValidIteratorPrototype", wp);

    it.def_method(&ctor, "from", 1, |it, c| {
        let (iter, next) = flattenable(it, &c.arg(0), true)?;
        let ctor = it.protos().extra.get("ctor:Iterator").cloned().expect("Iterator");
        if let Value::Obj(io) = &iter {
            let ip = it.protos().iterator.clone();
            let mut cur = it.proto_through_proxy(io)?;
            let mut steps = 0;
            while let Some(p) = cur {
                if p.ptr_eq(&ip) {
                    return Ok(iter);
                }
                steps += 1;
                if steps > 10000 {
                    break;
                }
                cur = it.proto_through_proxy(&p)?;
            }
        }
        let _ = ctor;
        Ok(new_helper(it, helper(Kind::Wrap, iter, next, Value::Undefined, 0.0)))
    });
    it.def_method(&ctor, "concat", 0, |it, c| {
        let key = Key::Y(it.wk().iterator.0.id);
        let mut items = Vec::new();
        for v in c.args {
            if !matches!(v, Value::Obj(_)) {
                return it.type_error("Iterator.concat: argument is not an object");
            }
            match get_method(it, v, &key)? {
                Some(m) => items.push((v.clone(), m)),
                None => {
                    let d = it.describe(v);
                    return it.type_error(&format!("{d} is not iterable"));
                }
            }
        }
        let mut h = helper(Kind::Concat, Value::Undefined, Value::Undefined, Value::Undefined, 0.0);
        h.items = items;
        Ok(new_helper(it, h))
    });
}
