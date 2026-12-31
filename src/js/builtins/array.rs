//! Array and array iterators.
use super::*;
use alloc::{format, vec};

pub fn setup(it: &mut Interp) {
    let proto = it.protos().array.clone();
    let ctor = it.make_ctor("Array", 1, array_ctor, &proto);
    it.protos.as_mut().expect("realm").extra.insert("ctor:Array", ctor.clone());
    it.def_method(&ctor, "isArray", 1, |_, c| Ok(Value::Bool(matches!(c.arg(0), Value::Obj(o) if o.is_array()))));
    it.def_method(&ctor, "of", 0, array_of);
    it.def_method(&ctor, "from", 1, array_from);
    let species = it.wk().species.clone();
    let sg = it.new_native("get [Symbol.species]", 0, |_, c| Ok(c.this.clone()));
    it.define_accessor_part(&ctor, Key::Y(species.0.id), Some(sg), true, CONFIGURABLE);
    if let Some(u) = it.wk_sym("unscopables") {
        let us = it.alloc(Object::new(None, Class::Plain));
        for n in ["at", "copyWithin", "entries", "fill", "find", "findIndex", "findLast", "findLastIndex", "flat", "flatMap", "includes", "keys", "toReversed", "toSorted", "toSpliced", "values"] {
            it.define_data(&us, Key::str(n), Value::Bool(true), ALL);
        }
        it.define_data(&proto, Key::Y(u.0.id), Value::Obj(us), CONFIGURABLE);
    }

    let methods: &[(&str, u32, NativeFn)] = &[
        ("push", 1, push),
        ("pop", 0, pop),
        ("shift", 0, shift),
        ("unshift", 1, unshift),
        ("slice", 2, slice),
        ("splice", 2, splice),
        ("concat", 1, concat),
        ("join", 1, join),
        ("reverse", 0, reverse),
        ("indexOf", 1, |it, c| search(it, c, 0)),
        ("lastIndexOf", 1, |it, c| search(it, c, 1)),
        ("includes", 1, |it, c| search(it, c, 2)),
        ("find", 1, |it, c| find_impl(it, c, false, false)),
        ("findIndex", 1, |it, c| find_impl(it, c, true, false)),
        ("findLast", 1, |it, c| find_impl(it, c, false, true)),
        ("findLastIndex", 1, |it, c| find_impl(it, c, true, true)),
        ("filter", 1, |it, c| iterate(it, c, 2)),
        ("map", 1, |it, c| iterate(it, c, 1)),
        ("forEach", 1, |it, c| iterate(it, c, 0)),
        ("some", 1, |it, c| iterate(it, c, 3)),
        ("every", 1, |it, c| iterate(it, c, 4)),
        ("reduce", 1, |it, c| reduce_impl(it, c, false)),
        ("reduceRight", 1, |it, c| reduce_impl(it, c, true)),
        ("sort", 1, sort),
        ("flat", 0, flat),
        ("flatMap", 1, flat_map),
        ("fill", 1, fill),
        ("at", 1, at),
        ("copyWithin", 2, copy_within),
        ("toString", 0, to_string),
        ("toLocaleString", 0, to_locale_string),
        ("toSorted", 1, to_sorted),
        ("toReversed", 0, to_reversed),
        ("toSpliced", 2, to_spliced),
        ("with", 2, with),
        ("keys", 0, |it, c| make_array_iter(it, c, 0)),
        ("entries", 0, |it, c| make_array_iter(it, c, 2)),
    ];
    for (n, l, f) in methods {
        it.def_method(&proto, n, *l, *f);
    }
    let values = it.new_native("values", 0, |it, c| make_array_iter(it, c, 1));
    it.define_data(&proto, Key::str("values"), Value::Obj(values.clone()), HIDDEN);
    let iter_sym = it.wk().iterator.clone();
    it.define_data(&proto, Key::Y(iter_sym.0.id), Value::Obj(values), HIDDEN);

    let ai = it.protos().array_iterator.clone();
    it.def_method(&ai, "next", 0, array_iter_next);
    let tag = it.wk().to_string_tag.clone();
    it.define_data(&ai, Key::Y(tag.0.id), Value::str("Array Iterator"), CONFIGURABLE);
    // %IteratorPrototype%[Symbol.iterator]
    let ip = it.protos().iterator.clone();
    it.def_sym_method(&ip, &iter_sym, "[Symbol.iterator]", 0, |_, c| Ok(c.this.clone()));
    let gp = it.protos().generator.clone();
    it.def_method(&gp, "next", 1, gen_next);
    it.def_method(&gp, "return", 1, |it, c| {
        if let Value::Obj(o) = &c.this {
            if it.vm_gen_state(o).is_some() {
                return it.vm_gen_resume(o, crate::js::vm::Resume::Return, c.arg(0));
            }
            if let Class::Generator(d) = &mut o.borrow_mut().class {
                d.started = true;
                d.pending = None;
                d.pos = usize::MAX;
            }
        }
        Ok(it.make_iter_result(c.arg(0), true))
    });
    it.def_method(&gp, "throw", 1, |it, c| {
        if let Value::Obj(o) = &c.this {
            if it.vm_gen_state(o).is_some() {
                return it.vm_gen_resume(o, crate::js::vm::Resume::Throw, c.arg(0));
            }
        }
        Err(Ctl::Throw(c.arg(0)))
    });
    it.define_data(&gp, Key::Y(tag.0.id), Value::str("Generator"), CONFIGURABLE);
    // %AsyncGeneratorPrototype% and %AsyncIteratorPrototype%
    let op = it.protos().object.clone();
    let aip = it.alloc(Object::new(Some(op), Class::Plain));
    let async_iter = it.wk().async_iterator.clone();
    it.def_sym_method(&aip, &async_iter, "[Symbol.asyncIterator]", 0, |_, c| Ok(c.this.clone()));
    let agp = it.alloc(Object::new(Some(aip), Class::Plain));
    for (name, mode) in [("next", 0u8), ("return", 1), ("throw", 2)] {
        let f: NativeFn = match mode {
            0 => |it, c| async_gen_method(it, c, crate::js::vm::Resume::Next),
            1 => |it, c| async_gen_method(it, c, crate::js::vm::Resume::Return),
            _ => |it, c| async_gen_method(it, c, crate::js::vm::Resume::Throw),
        };
        it.def_method(&agp, name, 1, f);
    }
    it.define_data(&agp, Key::Y(tag.0.id), Value::str("AsyncGenerator"), CONFIGURABLE);
    it.protos.as_mut().expect("realm").extra.insert("async_generator", agp);
}

// ---- spec helpers ----

const MAX_SAFE: f64 = 9007199254740991.0;

fn idx_key(k: f64) -> Key {
    if k < 4294967295.0 {
        Key::S(Rc::from((k as u64).to_string()))
    } else {
        Key::S(Rc::from(num_to_string(k)))
    }
}

/// ToObject(this) and LengthOfArrayLike.
fn obj_len(it: &mut Interp, c: &Call) -> Res<(Obj, f64)> {
    let o = it.to_object(&c.this)?;
    if let Class::Array(a) = &o.borrow().class {
        return Ok((o.clone(), a.len() as f64));
    }
    let l = it.get_obj(&o, &Key::str("length"), &Value::Obj(o.clone()))?;
    let n = to_integer(it.to_number(&l)?);
    Ok((o, if n <= 0.0 { 0.0 } else { n.min(MAX_SAFE) }))
}

fn len_of(it: &mut Interp, v: &Value) -> Res<f64> {
    if let Value::Obj(o) = v {
        if let Class::Array(a) = &o.borrow().class {
            return Ok(a.len() as f64);
        }
    }
    let l = it.get_v(v, &Key::str("length"))?;
    let n = to_integer(it.to_number(&l)?);
    Ok(if n <= 0.0 { 0.0 } else { n.min(MAX_SAFE) })
}

/// HasProperty(o, k).
fn has_k(it: &mut Interp, o: &Obj, k: f64) -> Res<bool> {
    if let Class::Array(a) = &o.borrow().class {
        let i = k as usize;
        if i < a.len() && !is_hole(&a[i]) {
            return Ok(true);
        }
    }
    it.has_property(o, &idx_key(k))
}

/// Get(o, k).
fn get_k(it: &mut Interp, o: &Obj, k: f64) -> Res {
    if let Class::Array(a) = &o.borrow().class {
        let i = k as usize;
        if i < a.len() && !is_hole(&a[i]) {
            return Ok(a[i].clone());
        }
    }
    it.get_obj(o, &idx_key(k), &Value::Obj(o.clone()))
}

/// Set(o, key, v, true).
fn set_key(it: &mut Interp, o: &Obj, key: Key, v: Value) -> Res<()> {
    if !it.set_obj(o, key.clone(), v, &Value::Obj(o.clone()))? {
        let n = super::object::key_name(&key);
        return Err(it.error_ctl("TypeError", &format!("Cannot assign to read only property '{n}' of object")));
    }
    Ok(())
}

fn set_k(it: &mut Interp, o: &Obj, k: f64, v: Value) -> Res<()> {
    let dense = o.borrow().elem_flags == ALL;
    if let Class::Array(a) = &mut o.borrow_mut().class {
        let i = k as usize;
        if dense && i < a.len() && !is_hole(&a[i]) {
            a[i] = v;
            return Ok(());
        }
    }
    set_key(it, o, idx_key(k), v)
}

fn set_len(it: &mut Interp, o: &Obj, n: f64) -> Res<()> {
    set_key(it, o, Key::str("length"), Value::Num(n))
}

/// DeletePropertyOrThrow.
fn del_k(it: &mut Interp, o: &Obj, k: f64) -> Res<()> {
    if !it.delete_prop(o, &idx_key(k))? {
        return it.type_error(&format!("Cannot delete property '{}' of object", num_to_string(k)));
    }
    Ok(())
}

/// CreateDataPropertyOrThrow(o, k, v).
fn create_k(it: &mut Interp, o: &Obj, k: f64, v: Value) -> Res<()> {
    {
        let mut b = o.borrow_mut();
        let ext = b.extensible && b.elem_flags == ALL;
        let no_props = b.props.len() == 0;
        if let Class::Array(a) = &mut b.class {
            let i = k as usize;
            if ext && (i as f64) == k && i < a.len() && (!is_hole(&a[i]) || no_props) {
                a[i] = v;
                return Ok(());
            }
            if ext && (i as f64) == k && i == a.len() && i < 50_000_000 {
                a.push(v);
                return Ok(());
            }
        }
    }
    create_key(it, o, idx_key(k), v)
}

fn create_key(it: &mut Interp, o: &Obj, key: Key, v: Value) -> Res<()> {
    if let Class::Proxy { .. } = &o.borrow().class {
    } else {
        if let Some(view) = super::binary::view_of(o) {
            if let Some(n) = super::binary::canonical_numeric(&key) {
                if super::binary::valid_index(&view, n).is_none() {
                    return it.type_error("Cannot define property on typed array");
                }
                return super::binary::ta_set_elem(it, o, n, &v);
            }
        }
        let existing = it.own_prop(o, &key);
        match existing {
            Some(p) if p.flags & CONFIGURABLE == 0 && !(matches!(p.slot, Slot::Data(_)) && p.flags & (WRITABLE | ENUMERABLE) == WRITABLE | ENUMERABLE) => {
                return it.type_error(&format!("Cannot redefine property: {}", super::object::key_name(&key)));
            }
            None if !o.borrow().extensible => {
                return it.type_error(&format!("Cannot add property {}, object is not extensible", super::object::key_name(&key)));
            }
            _ => {}
        }
        it.define_data(o, key, v, ALL);
        return Ok(());
    }
    let desc = it.new_object();
    for (n, x) in [("value", v), ("writable", Value::Bool(true)), ("enumerable", Value::Bool(true)), ("configurable", Value::Bool(true))] {
        it.define_data(&desc, Key::str(n), x, ALL);
    }
    let kv = it.key_to_value(&key);
    let r = it.get_v(&Value::Obj(it.global.clone()), &Key::str("Reflect"))?;
    let dp = it.get_v(&r, &Key::str("defineProperty"))?;
    if !it.call(&dp, r, &[Value::Obj(o.clone()), kv, Value::Obj(desc)])?.truthy() {
        return it.type_error("Cannot define property on proxy");
    }
    Ok(())
}

/// IsArray (sees through proxies).
fn is_array_v(it: &mut Interp, v: &Value) -> Res<bool> {
    let Value::Obj(o) = v else { return Ok(false) };
    match &o.borrow().class {
        Class::Array(_) => return Ok(true),
        Class::Proxy { .. } => {}
        _ => return Ok(false),
    }
    let t = match &o.borrow().class {
        Class::Proxy { target, .. } => Some(target.clone()),
        _ => None,
    };
    match t {
        Some(t) => is_array_v(it, &Value::Obj(t)),
        None => it.type_error("Cannot perform 'IsArray' on a proxy that has been revoked"),
    }
}

fn array_create(it: &mut Interp, len: f64, proto: Option<Obj>) -> Res<Obj> {
    if len > 4294967295.0 || len > 50_000_000.0 {
        return Err(it.error_ctl("RangeError", "Invalid array length"));
    }
    let proto = proto.unwrap_or_else(|| it.protos().array.clone());
    Ok(it.alloc(Object::new(Some(proto), Class::Array(vec![hole(); len as usize]))))
}

/// ArraySpeciesCreate.
fn species_create(it: &mut Interp, o: &Obj, len: f64) -> Res<Obj> {
    if !is_array_v(it, &Value::Obj(o.clone()))? {
        return array_create(it, len, None);
    }
    let mut ctor = it.get_obj(o, &Key::str("constructor"), &Value::Obj(o.clone()))?;
    if let Value::Obj(co) = &ctor {
        let sp = it.wk().species.clone();
        ctor = it.get_obj(co, &Key::Y(sp.0.id), &ctor.clone())?;
        if matches!(ctor, Value::Null) {
            ctor = Value::Undefined;
        }
    }
    if ctor.is_undefined() {
        return array_create(it, len, None);
    }
    if let (Value::Obj(co), Some(ac)) = (&ctor, it.protos().extra.get("ctor:Array")) {
        if co.ptr_eq(ac) {
            return array_create(it, len, None);
        }
    }
    if !super::binary::is_constructor(&ctor) {
        return it.type_error("object.constructor[Symbol.species] is not a constructor");
    }
    match it.construct(&ctor, &[Value::Num(len)], None)? {
        Value::Obj(r) => Ok(r),
        _ => it.type_error("species constructor did not return an object"),
    }
}

fn rel_index(it: &mut Interp, v: &Value, len: f64, default: f64) -> Res<f64> {
    if v.is_undefined() {
        return Ok(default);
    }
    let n = to_integer(it.to_number(v)?);
    Ok(if n < 0.0 { (len + n).max(0.0) } else { n.min(len) })
}

fn callable(it: &mut Interp, f: &Value) -> Res<()> {
    if matches!(f, Value::Obj(o) if o.is_callable()) {
        Ok(())
    } else {
        let d = it.describe(f);
        Err(it.error_ctl("TypeError", &format!("{d} is not a function")))
    }
}

// ---- constructor and statics ----

fn array_ctor(it: &mut Interp, c: &Call) -> Res {
    let proto = it.protos().array.clone();
    let p = match &c.new_target {
        Some(nt) if !nt.ptr_eq(c.callee) => it.proto_from_call(c, &proto)?,
        _ => proto,
    };
    if c.args.len() == 1 {
        if let Value::Num(n) = c.args[0] {
            if n < 0.0 || n != crate::math::trunc(n) || n > 4294967295.0 {
                return Err(it.error_ctl("RangeError", "Invalid array length"));
            }
            return Ok(Value::Obj(array_create(it, n, Some(p))?));
        }
    }
    Ok(Value::Obj(it.alloc(Object::new(Some(p), Class::Array(c.args.to_vec())))))
}

fn array_from(it: &mut Interp, c: &Call) -> Res {
    let ctor = c.this.clone();
    let mapfn = c.arg(1);
    let mapping = !mapfn.is_undefined();
    if mapping {
        callable(it, &mapfn)?;
    }
    let src = c.arg(0);
    let iter_key = Key::Y(it.wk().iterator.0.id);
    let method = super::binary::get_method(it, &src, &iter_key)?;
    let is_ctor = super::binary::is_constructor(&ctor);
    if let Some(m) = method {
        let a = if is_ctor {
            match it.construct(&ctor, &[], None)? {
                Value::Obj(o) => o,
                _ => return it.type_error("constructor did not return an object"),
            }
        } else {
            array_create(it, 0.0, None)?
        };
        // fast path: a pristine array iterated by the built-in iterator
        let iter = it.call(&m, src.clone(), &[])?;
        if !matches!(iter, Value::Obj(_)) {
            return it.type_error("Result of the Symbol.iterator method is not an object");
        }
        let next = it.get_v(&iter, &Key::str("next"))?;
        let mut k = 0.0;
        loop {
            let r = it.call(&next, iter.clone(), &[])?;
            if !matches!(r, Value::Obj(_)) {
                return it.type_error("Iterator result is not an object");
            }
            if it.get_v(&r, &Key::str("done"))?.truthy() {
                set_len(it, &a, k)?;
                return Ok(Value::Obj(a));
            }
            let v = it.get_v(&r, &Key::str("value"))?;
            let v = if mapping {
                match it.call(&mapfn, c.arg(2), &[v, Value::Num(k)]) {
                    Ok(v) => v,
                    Err(e) => {
                        it.iter_close(&iter);
                        return Err(e);
                    }
                }
            } else {
                v
            };
            if let Err(e) = create_k(it, &a, k, v) {
                it.iter_close(&iter);
                return Err(e);
            }
            k += 1.0;
        }
    }
    let src_o = Value::Obj(it.to_object(&src)?);
    let len = len_of(it, &src_o)?;
    let a = if is_ctor {
        match it.construct(&ctor, &[Value::Num(len)], None)? {
            Value::Obj(o) => o,
            _ => return it.type_error("constructor did not return an object"),
        }
    } else {
        array_create(it, len, None)?
    };
    let so = src_o.as_obj().expect("object").clone();
    let mut k = 0.0;
    while k < len {
        let v = get_k(it, &so, k)?;
        let v = if mapping { it.call(&mapfn, c.arg(2), &[v, Value::Num(k)])? } else { v };
        create_k(it, &a, k, v)?;
        k += 1.0;
    }
    set_len(it, &a, len)?;
    Ok(Value::Obj(a))
}

fn array_of(it: &mut Interp, c: &Call) -> Res {
    let len = c.args.len() as f64;
    let ctor = c.this.clone();
    let a = if super::binary::is_constructor(&ctor) {
        match it.construct(&ctor, &[Value::Num(len)], None)? {
            Value::Obj(o) => o,
            _ => return it.type_error("constructor did not return an object"),
        }
    } else {
        array_create(it, len, None)?
    };
    for (k, v) in c.args.iter().enumerate() {
        create_k(it, &a, k as f64, v.clone())?;
    }
    set_len(it, &a, len)?;
    Ok(Value::Obj(a))
}

// ---- mutators ----

fn push(it: &mut Interp, c: &Call) -> Res {
    if let Value::Obj(o) = &c.this {
        let mut b = o.borrow_mut();
        let ext = b.extensible && b.elem_flags == ALL;
        if let Class::Array(a) = &mut b.class {
            if ext && a.len() + c.args.len() < 50_000_000 {
                a.extend_from_slice(c.args);
                return Ok(Value::Num(a.len() as f64));
            }
        }
    }
    let (o, mut len) = obj_len(it, c)?;
    if len + c.args.len() as f64 > MAX_SAFE {
        return it.type_error("Pushing elements past 2^53-1 length");
    }
    for v in c.args {
        set_key(it, &o, idx_key(len), v.clone())?;
        len += 1.0;
    }
    set_len(it, &o, len)?;
    Ok(Value::Num(len))
}

fn pop(it: &mut Interp, c: &Call) -> Res {
    if let Value::Obj(o) = &c.this {
        let mut b = o.borrow_mut();
        let dense = b.elem_flags == ALL;
        if let Class::Array(a) = &mut b.class {
            if dense && a.last().is_some_and(|v| !is_hole(v)) {
                return Ok(a.pop().unwrap_or(Value::Undefined));
            }
        }
    }
    let (o, len) = obj_len(it, c)?;
    if len == 0.0 {
        set_len(it, &o, 0.0)?;
        return Ok(Value::Undefined);
    }
    let v = get_k(it, &o, len - 1.0)?;
    del_k(it, &o, len - 1.0)?;
    set_len(it, &o, len - 1.0)?;
    Ok(v)
}

fn shift(it: &mut Interp, c: &Call) -> Res {
    if let Value::Obj(o) = &c.this {
        let mut b = o.borrow_mut();
        let dense = b.elem_flags == ALL;
        if let Class::Array(a) = &mut b.class {
            if dense && !a.is_empty() && !a.iter().any(is_hole) {
                return Ok(a.remove(0));
            }
        }
    }
    let (o, len) = obj_len(it, c)?;
    if len == 0.0 {
        set_len(it, &o, 0.0)?;
        return Ok(Value::Undefined);
    }
    let first = get_k(it, &o, 0.0)?;
    let mut k = 1.0;
    while k < len {
        if has_k(it, &o, k)? {
            let v = get_k(it, &o, k)?;
            set_key(it, &o, idx_key(k - 1.0), v)?;
        } else {
            del_k(it, &o, k - 1.0)?;
        }
        k += 1.0;
    }
    del_k(it, &o, len - 1.0)?;
    set_len(it, &o, len - 1.0)?;
    Ok(first)
}

fn unshift(it: &mut Interp, c: &Call) -> Res {
    let (o, len) = obj_len(it, c)?;
    let n = c.args.len() as f64;
    if n > 0.0 {
        if len + n > MAX_SAFE {
            return it.type_error("Unshift past 2^53-1 length");
        }
        let fast = matches!(&o.borrow().class, Class::Array(a) if !a.iter().any(is_hole)) && o.borrow().extensible && o.borrow().elem_flags == ALL;
        if fast {
            if let Class::Array(a) = &mut o.borrow_mut().class {
                a.splice(0..0, c.args.iter().cloned());
            }
            return Ok(Value::Num(len + n));
        }
        let mut k = len;
        while k > 0.0 {
            if has_k(it, &o, k - 1.0)? {
                let v = get_k(it, &o, k - 1.0)?;
                set_key(it, &o, idx_key(k + n - 1.0), v)?;
            } else {
                del_k(it, &o, k + n - 1.0)?;
            }
            k -= 1.0;
        }
        for (j, v) in c.args.iter().enumerate() {
            set_key(it, &o, idx_key(j as f64), v.clone())?;
        }
    }
    set_len(it, &o, len + n)?;
    Ok(Value::Num(len + n))
}

fn splice(it: &mut Interp, c: &Call) -> Res {
    let (o, len) = obj_len(it, c)?;
    let start = rel_index(it, &c.arg(0), len, 0.0)?;
    let items: Vec<Value> = c.args.iter().skip(2).cloned().collect();
    let item_count = items.len() as f64;
    let del = if c.args.is_empty() {
        0.0
    } else if c.args.len() == 1 {
        len - start
    } else {
        to_integer(it.to_number(&c.arg(1))?).clamp(0.0, len - start)
    };
    if len + item_count - del > MAX_SAFE {
        return it.type_error("Splice past 2^53-1 length");
    }
    let a = species_create(it, &o, del)?;
    let mut k = 0.0;
    while k < del {
        if has_k(it, &o, start + k)? {
            let v = get_k(it, &o, start + k)?;
            create_k(it, &a, k, v)?;
        }
        k += 1.0;
    }
    set_len(it, &a, del)?;
    if item_count < del {
        let mut k = start;
        while k < len - del {
            let (from, to) = (k + del, k + item_count);
            if has_k(it, &o, from)? {
                let v = get_k(it, &o, from)?;
                set_key(it, &o, idx_key(to), v)?;
            } else {
                del_k(it, &o, to)?;
            }
            k += 1.0;
        }
        let mut k = len;
        while k > len - del + item_count {
            del_k(it, &o, k - 1.0)?;
            k -= 1.0;
        }
    } else if item_count > del {
        let mut k = len - del;
        while k > start {
            let (from, to) = (k + del - 1.0, k + item_count - 1.0);
            if has_k(it, &o, from)? {
                let v = get_k(it, &o, from)?;
                set_key(it, &o, idx_key(to), v)?;
            } else {
                del_k(it, &o, to)?;
            }
            k -= 1.0;
        }
    }
    for (j, v) in items.into_iter().enumerate() {
        set_key(it, &o, idx_key(start + j as f64), v)?;
    }
    set_len(it, &o, len - del + item_count)?;
    Ok(Value::Obj(a))
}

fn reverse(it: &mut Interp, c: &Call) -> Res {
    let (o, len) = obj_len(it, c)?;
    let dense = o.borrow().elem_flags == ALL;
    if let Class::Array(a) = &mut o.borrow_mut().class {
        if dense && !a.iter().any(is_hole) {
            a.reverse();
            return Ok(c.this.clone());
        }
    }
    let middle = crate::math::floor(len / 2.0);
    let mut lower = 0.0;
    while lower != middle {
        let upper = len - lower - 1.0;
        let le = has_k(it, &o, lower)?;
        let lv = if le { get_k(it, &o, lower)? } else { Value::Undefined };
        let ue = has_k(it, &o, upper)?;
        let uv = if ue { get_k(it, &o, upper)? } else { Value::Undefined };
        match (le, ue) {
            (true, true) => {
                set_key(it, &o, idx_key(lower), uv)?;
                set_key(it, &o, idx_key(upper), lv)?;
            }
            (false, true) => {
                set_key(it, &o, idx_key(lower), uv)?;
                del_k(it, &o, upper)?;
            }
            (true, false) => {
                del_k(it, &o, lower)?;
                set_key(it, &o, idx_key(upper), lv)?;
            }
            _ => {}
        }
        lower += 1.0;
    }
    Ok(Value::Obj(o))
}

fn fill(it: &mut Interp, c: &Call) -> Res {
    let (o, len) = obj_len(it, c)?;
    let mut k = rel_index(it, &c.arg(1), len, 0.0)?;
    let fin = rel_index(it, &c.arg(2), len, len)?;
    while k < fin {
        set_k(it, &o, k, c.arg(0))?;
        k += 1.0;
    }
    Ok(Value::Obj(o))
}

fn copy_within(it: &mut Interp, c: &Call) -> Res {
    let (o, len) = obj_len(it, c)?;
    let mut to = rel_index(it, &c.arg(0), len, 0.0)?;
    let mut from = rel_index(it, &c.arg(1), len, 0.0)?;
    let fin = rel_index(it, &c.arg(2), len, len)?;
    let mut count = (fin - from).min(len - to);
    let dir = if from < to && to < from + count {
        from += count - 1.0;
        to += count - 1.0;
        -1.0
    } else {
        1.0
    };
    while count > 0.0 {
        if has_k(it, &o, from)? {
            let v = get_k(it, &o, from)?;
            set_key(it, &o, idx_key(to), v)?;
        } else {
            del_k(it, &o, to)?;
        }
        from += dir;
        to += dir;
        count -= 1.0;
    }
    Ok(Value::Obj(o))
}

// ---- accessors ----

fn slice(it: &mut Interp, c: &Call) -> Res {
    let (o, len) = obj_len(it, c)?;
    let mut k = rel_index(it, &c.arg(0), len, 0.0)?;
    let fin = rel_index(it, &c.arg(1), len, len)?;
    let count = (fin - k).max(0.0);
    let a = species_create(it, &o, count)?;
    let mut n = 0.0;
    while k < fin {
        if has_k(it, &o, k)? {
            let v = get_k(it, &o, k)?;
            create_k(it, &a, n, v)?;
        }
        k += 1.0;
        n += 1.0;
    }
    set_len(it, &a, n)?;
    Ok(Value::Obj(a))
}

fn concat(it: &mut Interp, c: &Call) -> Res {
    let o = it.to_object(&c.this)?;
    let a = species_create(it, &o, 0.0)?;
    let spread_sym = it.wk_sym("isConcatSpreadable");
    let mut n = 0.0;
    let mut items = vec![Value::Obj(o)];
    items.extend_from_slice(c.args);
    for e in items {
        let spreadable = match &e {
            Value::Obj(eo) => {
                let s = match &spread_sym {
                    Some(sym) => it.get_obj(eo, &Key::Y(sym.0.id), &e)?,
                    None => Value::Undefined,
                };
                if s.is_undefined() { is_array_v(it, &e)? } else { s.truthy() }
            }
            _ => false,
        };
        if spreadable {
            let eo = e.as_obj().expect("object").clone();
            let len = len_of(it, &e)?;
            if n + len > MAX_SAFE {
                return it.type_error("Concat past 2^53-1 length");
            }
            let mut k = 0.0;
            while k < len {
                if has_k(it, &eo, k)? {
                    let v = get_k(it, &eo, k)?;
                    create_k(it, &a, n, v)?;
                }
                n += 1.0;
                k += 1.0;
            }
        } else {
            if n >= MAX_SAFE {
                return it.type_error("Concat past 2^53-1 length");
            }
            create_k(it, &a, n, e)?;
            n += 1.0;
        }
    }
    set_len(it, &a, n)?;
    Ok(Value::Obj(a))
}

fn join(it: &mut Interp, c: &Call) -> Res {
    let (o, len) = obj_len(it, c)?;
    let sep: JsStr = match c.arg(0) {
        Value::Undefined => Rc::from(","),
        v => it.to_str(&v)?,
    };
    // cycle protection (as browsers do)
    let id = o.id();
    if it.join_stack.contains(&id) {
        return Ok(Value::str(""));
    }
    it.join_stack.push(id);
    let r = (|| -> Res<String> {
        let mut out = String::new();
        let mut k = 0.0;
        while k < len {
            if k > 0.0 {
                out.push_str(&sep);
            }
            let v = get_k(it, &o, k)?;
            if !v.is_nullish() {
                out.push_str(&it.to_str(&v)?);
            }
            k += 1.0;
            if out.len() > it.max_string_len {
                return Err(it.error_ctl("RangeError", "Invalid string length"));
            }
        }
        Ok(out)
    })();
    it.join_stack.pop();
    Ok(Value::string(r?))
}

fn to_string(it: &mut Interp, c: &Call) -> Res {
    let o = it.to_object(&c.this)?;
    let j = it.get_obj(&o, &Key::str("join"), &Value::Obj(o.clone()))?;
    if j.as_obj().is_some_and(|f| f.is_callable()) {
        it.call(&j, Value::Obj(o), &[])
    } else {
        let op = it.protos().object.clone();
        let ts = it.get_obj(&op, &Key::str("toString"), &Value::Obj(op.clone()))?;
        it.call(&ts, Value::Obj(o), &[])
    }
}

fn to_locale_string(it: &mut Interp, c: &Call) -> Res {
    let (o, len) = obj_len(it, c)?;
    let id = o.id();
    if it.join_stack.contains(&id) {
        return Ok(Value::str(""));
    }
    it.join_stack.push(id);
    let r = (|| -> Res<String> {
        let mut out = String::new();
        let mut k = 0.0;
        while k < len {
            if k > 0.0 {
                out.push(',');
            }
            let v = get_k(it, &o, k)?;
            if !v.is_nullish() {
                let f = it.get_v(&v, &Key::str("toLocaleString"))?;
                let r = it.call(&f, v, &[])?;
                out.push_str(&it.to_str(&r)?);
            }
            k += 1.0;
        }
        Ok(out)
    })();
    it.join_stack.pop();
    Ok(Value::string(r?))
}

/// indexOf / lastIndexOf / includes. mode: 0 indexOf, 1 lastIndexOf, 2 includes
fn search(it: &mut Interp, c: &Call, mode: u8) -> Res {
    let (o, len) = obj_len(it, c)?;
    let none = if mode == 2 { Value::Bool(false) } else { Value::Num(-1.0) };
    if len == 0.0 {
        return Ok(none);
    }
    let t = c.arg(0);
    if mode == 1 {
        let n = if c.args.len() > 1 { to_integer(it.to_number(&c.arg(1))?) } else { len - 1.0 };
        if n == f64::NEG_INFINITY {
            return Ok(none);
        }
        let mut k = if n >= 0.0 { n.min(len - 1.0) } else { len + n };
        while k >= 0.0 {
            if has_k(it, &o, k)? {
                let v = get_k(it, &o, k)?;
                if strict_equals(&v, &t) {
                    return Ok(Value::Num(k + 0.0));
                }
            }
            k -= 1.0;
        }
        return Ok(none);
    }
    let n = to_integer(it.to_number(&c.arg(1))?);
    if n == f64::INFINITY {
        return Ok(none);
    }
    let mut k = if n >= 0.0 { n } else { (len + n).max(0.0) };
    // fast path: dense array, no holes
    if let Class::Array(a) = &o.borrow().class {
        if a.len() as f64 == len && !a.iter().any(is_hole) {
            for (i, v) in a.iter().enumerate().skip(k as usize) {
                if if mode == 2 { same_value_zero(v, &t) } else { strict_equals(v, &t) } {
                    return Ok(if mode == 2 { Value::Bool(true) } else { Value::Num(i as f64) });
                }
            }
            return Ok(none);
        }
    }
    while k < len {
        if mode == 2 {
            let v = get_k(it, &o, k)?;
            if same_value_zero(&v, &t) {
                return Ok(Value::Bool(true));
            }
        } else if has_k(it, &o, k)? {
            let v = get_k(it, &o, k)?;
            if strict_equals(&v, &t) {
                return Ok(Value::Num(k + 0.0));
            }
        }
        k += 1.0;
    }
    Ok(none)
}

fn at(it: &mut Interp, c: &Call) -> Res {
    let (o, len) = obj_len(it, c)?;
    let r = to_integer(it.to_number(&c.arg(0))?);
    let k = if r >= 0.0 { r } else { len + r };
    if k < 0.0 || k >= len {
        return Ok(Value::Undefined);
    }
    get_k(it, &o, k)
}

// ---- iteration ----

/// find / findIndex / findLast / findLastIndex
fn find_impl(it: &mut Interp, c: &Call, want_index: bool, from_end: bool) -> Res {
    let (o, len) = obj_len(it, c)?;
    let f = c.arg(0);
    callable(it, &f)?;
    let ov = Value::Obj(o.clone());
    let mut s = 0.0;
    while s < len {
        let k = if from_end { len - 1.0 - s } else { s };
        let v = get_k(it, &o, k)?;
        if it.call(&f, c.arg(1), &[v.clone(), Value::Num(k), ov.clone()])?.truthy() {
            return Ok(if want_index { Value::Num(k) } else { v });
        }
        s += 1.0;
    }
    Ok(if want_index { Value::Num(-1.0) } else { Value::Undefined })
}

/// forEach / map / filter / some / every. mode: 0 forEach, 1 map, 2 filter, 3 some, 4 every
fn iterate(it: &mut Interp, c: &Call, mode: u8) -> Res {
    let (o, len) = obj_len(it, c)?;
    let f = c.arg(0);
    callable(it, &f)?;
    let a = match mode {
        1 => Some(species_create(it, &o, len)?),
        2 => Some(species_create(it, &o, 0.0)?),
        _ => None,
    };
    let ov = Value::Obj(o.clone());
    let mut to = 0.0;
    let mut k = 0.0;
    while k < len {
        if has_k(it, &o, k)? {
            let v = get_k(it, &o, k)?;
            let r = it.call(&f, c.arg(1), &[v.clone(), Value::Num(k), ov.clone()])?;
            match mode {
                1 => create_k(it, a.as_ref().expect("array"), k, r)?,
                2 => {
                    if r.truthy() {
                        create_k(it, a.as_ref().expect("array"), to, v)?;
                        to += 1.0;
                    }
                }
                3 if r.truthy() => return Ok(Value::Bool(true)),
                4 if !r.truthy() => return Ok(Value::Bool(false)),
                _ => {}
            }
        }
        k += 1.0;
    }
    Ok(match mode {
        1 | 2 => Value::Obj(a.expect("array")),
        3 => Value::Bool(false),
        4 => Value::Bool(true),
        _ => Value::Undefined,
    })
}

fn reduce_impl(it: &mut Interp, c: &Call, right: bool) -> Res {
    let (o, len) = obj_len(it, c)?;
    let f = c.arg(0);
    callable(it, &f)?;
    if len == 0.0 && c.args.len() < 2 {
        return it.type_error("Reduce of empty array with no initial value");
    }
    let idx = |s: f64| if right { len - 1.0 - s } else { s };
    let mut s = 0.0;
    let mut acc = if c.args.len() >= 2 {
        c.arg(1)
    } else {
        let mut found = None;
        while found.is_none() && s < len {
            let k = idx(s);
            if has_k(it, &o, k)? {
                found = Some(get_k(it, &o, k)?);
            }
            s += 1.0;
        }
        match found {
            Some(v) => v,
            None => return it.type_error("Reduce of empty array with no initial value"),
        }
    };
    let ov = Value::Obj(o.clone());
    while s < len {
        let k = idx(s);
        if has_k(it, &o, k)? {
            let v = get_k(it, &o, k)?;
            acc = it.call(&f, Value::Undefined, &[acc, v, Value::Num(k), ov.clone()])?;
        }
        s += 1.0;
    }
    Ok(acc)
}

fn flatten_into(it: &mut Interp, target: &Obj, source: &Obj, source_len: f64, start: f64, depth: f64, mapper: Option<(&Value, &Value)>) -> Res<f64> {
    let mut ti = start;
    let mut si = 0.0;
    while si < source_len {
        if has_k(it, source, si)? {
            let mut e = get_k(it, source, si)?;
            if let Some((f, this)) = mapper {
                e = it.call(f, this.clone(), &[e, Value::Num(si), Value::Obj(source.clone())])?;
            }
            if depth > 0.0 && is_array_v(it, &e)? {
                it.check_stack()?;
                let eo = e.as_obj().expect("array").clone();
                let el = len_of(it, &e)?;
                ti = flatten_into(it, target, &eo, el, ti, depth - 1.0, None)?;
            } else {
                if ti >= MAX_SAFE {
                    return it.type_error("Flat past 2^53-1 length");
                }
                create_k(it, target, ti, e)?;
                ti += 1.0;
            }
        }
        si += 1.0;
    }
    Ok(ti)
}

fn flat(it: &mut Interp, c: &Call) -> Res {
    let (o, len) = obj_len(it, c)?;
    let depth = if c.arg(0).is_undefined() { 1.0 } else { to_integer(it.to_number(&c.arg(0))?).max(0.0) };
    let a = species_create(it, &o, 0.0)?;
    flatten_into(it, &a, &o, len, 0.0, depth, None)?;
    Ok(Value::Obj(a))
}

fn flat_map(it: &mut Interp, c: &Call) -> Res {
    let (o, len) = obj_len(it, c)?;
    let f = c.arg(0);
    callable(it, &f)?;
    let a = species_create(it, &o, 0.0)?;
    let this = c.arg(1);
    flatten_into(it, &a, &o, len, 0.0, 1.0, Some((&f, &this)))?;
    Ok(Value::Obj(a))
}

// ---- sorting and copies ----

/// SortCompare: `None` comparator compares strings by UTF-16 code units, undefined last.
fn sort_values(it: &mut Interp, vals: Vec<Value>, cmp: &Value) -> Res<Vec<Value>> {
    let mut undef = 0;
    let mut keyed = Vec::with_capacity(vals.len());
    for v in vals {
        if v.is_undefined() {
            undef += 1;
        } else if cmp.is_undefined() {
            let s = it.to_str(&v)?;
            keyed.push((Some(s), v));
        } else {
            keyed.push((None, v));
        }
    }
    let sorted = merge_sort(it, keyed, cmp)?;
    let mut out: Vec<Value> = sorted.into_iter().map(|x| x.1).collect();
    out.extend(core::iter::repeat_n(Value::Undefined, undef));
    Ok(out)
}

fn check_cmp(it: &mut Interp, cmp: &Value) -> Res<()> {
    if !cmp.is_undefined() && !matches!(cmp, Value::Obj(o) if o.is_callable()) {
        return it.type_error("The comparison function must be either a function or undefined");
    }
    Ok(())
}

fn sort(it: &mut Interp, c: &Call) -> Res {
    let cmp = c.arg(0);
    check_cmp(it, &cmp)?;
    let (o, len) = obj_len(it, c)?;
    let mut vals = Vec::new();
    let mut k = 0.0;
    while k < len {
        if has_k(it, &o, k)? {
            vals.push(get_k(it, &o, k)?);
        }
        k += 1.0;
    }
    let n = vals.len() as f64;
    let sorted = sort_values(it, vals, &cmp)?;
    for (j, v) in sorted.into_iter().enumerate() {
        set_k(it, &o, j as f64, v)?;
    }
    let mut j = n;
    while j < len {
        del_k(it, &o, j)?;
        j += 1.0;
    }
    Ok(Value::Obj(o))
}

fn to_sorted(it: &mut Interp, c: &Call) -> Res {
    let cmp = c.arg(0);
    check_cmp(it, &cmp)?;
    let (o, len) = obj_len(it, c)?;
    let a = array_create(it, len, None)?;
    let mut vals = Vec::new();
    let mut k = 0.0;
    while k < len {
        vals.push(get_k(it, &o, k)?);
        k += 1.0;
    }
    let sorted = sort_values(it, vals, &cmp)?;
    for (j, v) in sorted.into_iter().enumerate() {
        create_k(it, &a, j as f64, v)?;
    }
    Ok(Value::Obj(a))
}

fn to_reversed(it: &mut Interp, c: &Call) -> Res {
    let (o, len) = obj_len(it, c)?;
    let a = array_create(it, len, None)?;
    let mut k = 0.0;
    while k < len {
        let v = get_k(it, &o, len - k - 1.0)?;
        create_k(it, &a, k, v)?;
        k += 1.0;
    }
    Ok(Value::Obj(a))
}

fn to_spliced(it: &mut Interp, c: &Call) -> Res {
    let (o, len) = obj_len(it, c)?;
    let start = rel_index(it, &c.arg(0), len, 0.0)?;
    let items: Vec<Value> = c.args.iter().skip(2).cloned().collect();
    let skip = if c.args.is_empty() {
        0.0
    } else if c.args.len() == 1 {
        len - start
    } else {
        to_integer(it.to_number(&c.arg(1))?).clamp(0.0, len - start)
    };
    let new_len = len + items.len() as f64 - skip;
    if new_len > MAX_SAFE {
        return it.type_error("toSpliced past 2^53-1 length");
    }
    let a = array_create(it, new_len, None)?;
    let mut i = 0.0;
    let mut r = start + skip;
    while i < start {
        let v = get_k(it, &o, i)?;
        create_k(it, &a, i, v)?;
        i += 1.0;
    }
    for v in items {
        create_k(it, &a, i, v)?;
        i += 1.0;
    }
    while i < new_len {
        let v = get_k(it, &o, r)?;
        create_k(it, &a, i, v)?;
        i += 1.0;
        r += 1.0;
    }
    Ok(Value::Obj(a))
}

fn with(it: &mut Interp, c: &Call) -> Res {
    let (o, len) = obj_len(it, c)?;
    let r = to_integer(it.to_number(&c.arg(0))?);
    let idx = if r >= 0.0 { r } else { len + r };
    if idx >= len || idx < 0.0 {
        return Err(it.error_ctl("RangeError", "Invalid index"));
    }
    let a = array_create(it, len, None)?;
    let mut k = 0.0;
    while k < len {
        let v = if k == idx { c.arg(1) } else { get_k(it, &o, k)? };
        create_k(it, &a, k, v)?;
        k += 1.0;
    }
    Ok(Value::Obj(a))
}

fn compare(it: &mut Interp, a: &(Option<JsStr>, Value), b: &(Option<JsStr>, Value), cmp: &Value) -> Res<bool> {
    // returns true if b should come before a (i.e. a > b)
    if let (Some(x), Some(y)) = (&a.0, &b.0) {
        if x.is_ascii() && y.is_ascii() {
            return Ok(x.as_bytes() > y.as_bytes());
        }
        return Ok(x.encode_utf16().cmp(y.encode_utf16()) == core::cmp::Ordering::Greater);
    }
    let r = it.call(cmp, Value::Undefined, &[a.1.clone(), b.1.clone()])?;
    let n = it.to_number(&r)?;
    Ok(n > 0.0)
}

fn merge_sort(it: &mut Interp, mut v: Vec<(Option<JsStr>, Value)>, cmp: &Value) -> Res<Vec<(Option<JsStr>, Value)>> {
    let n = v.len();
    if n <= 1 {
        return Ok(v);
    }
    if n <= 8 {
        for i in 1..n {
            let mut j = i;
            while j > 0 && compare(it, &v[j - 1], &v[j], cmp)? {
                v.swap(j - 1, j);
                j -= 1;
            }
        }
        return Ok(v);
    }
    let right = v.split_off(n / 2);
    let l = merge_sort(it, v, cmp)?;
    let r = merge_sort(it, right, cmp)?;
    let mut out = Vec::with_capacity(n);
    let mut li = l.into_iter().peekable();
    let mut ri = r.into_iter().peekable();
    loop {
        match (li.peek(), ri.peek()) {
            (Some(a), Some(b)) => {
                if compare(it, a, b, cmp)? {
                    out.push(ri.next().unwrap());
                } else {
                    out.push(li.next().unwrap());
                }
            }
            (Some(_), None) => out.push(li.next().unwrap()),
            (None, Some(_)) => out.push(ri.next().unwrap()),
            (None, None) => break,
        }
    }
    Ok(out)
}

// ---- iterators ----

fn make_array_iter(it: &mut Interp, c: &Call, kind: u8) -> Res {
    let target = Value::Obj(it.to_object(&c.this)?);
    let proto = it.protos().array_iterator.clone();
    let o = it.alloc(Object::new(Some(proto), Class::Plain));
    it.define_data(&o, Key::str("__t"), target, 0);
    it.define_data(&o, Key::str("__i"), Value::Num(0.0), WRITABLE);
    it.define_data(&o, Key::str("__k"), Value::Num(kind as f64), 0);
    Ok(Value::Obj(o))
}

fn array_iter_next(it: &mut Interp, c: &Call) -> Res {
    let Value::Obj(o) = &c.this else { return it.type_error("next called on incompatible receiver") };
    let t = it.get_v(&c.this, &Key::str("__t"))?;
    if t.is_undefined() {
        // snapshot list iterator
        return list_iterator_next(it, c);
    }
    let i = match it.get_v(&c.this, &Key::str("__i"))? {
        Value::Num(n) => n as usize,
        _ => usize::MAX,
    };
    let kind = match it.get_v(&c.this, &Key::str("__k"))? {
        Value::Num(n) => n as u8,
        _ => 1,
    };
    if i == usize::MAX {
        return Ok(it.make_iter_result(Value::Undefined, true));
    }
    let typed = t.as_obj().and_then(super::binary::view_of);
    if let Some(v) = &typed {
        if v.is_oob() {
            return it.type_error("typed array is detached or out of bounds");
        }
    }
    let len = if let Some(v) = &typed {
        Some(v.len0())
    } else if let Value::Obj(to) = &t {
        match &to.borrow().class {
            Class::Array(a) => Some(a.len()),
            _ => None,
        }
    } else {
        None
    };
    let len = match len {
        Some(l) => l,
        None => {
            let l = it.get_v(&t, &Key::str("length"))?;
            to_integer(it.to_number(&l)?).max(0.0) as usize
        }
    };
    if i >= len {
        it.define_data(o, Key::str("__i"), Value::Num(usize::MAX as f64), WRITABLE);
        return Ok(it.make_iter_result(Value::Undefined, true));
    }
    it.define_data(o, Key::str("__i"), Value::Num((i + 1) as f64), WRITABLE);
    let v = match kind {
        0 => Value::Num(i as f64),
        _ => {
            let v = it.get_v(&t, &Key::S(Rc::from(i.to_string())))?;
            if kind == 2 { it.new_array(vec![Value::Num(i as f64), v]) } else { v }
        }
    };
    Ok(it.make_iter_result(v, false))
}

fn async_gen_method(it: &mut Interp, c: &Call, mode: crate::js::vm::Resume) -> Res {
    match &c.this {
        Value::Obj(o) if it.vm_gen_state(o).is_some() => it.vm_async_gen_request(o, mode, c.arg(0)),
        _ => {
            let p = it.new_promise();
            let e = it.make_error("TypeError", "not an async generator");
            it.reject_promise(&p, e);
            Ok(Value::Obj(p))
        }
    }
}

fn gen_next(it: &mut Interp, c: &Call) -> Res {
    let Value::Obj(o) = &c.this else { return it.type_error("next method called on incompatible receiver") };
    if it.vm_gen_state(o).is_some() {
        return it.vm_gen_resume(o, crate::js::vm::Resume::Next, c.arg(0));
    }
    it.gen_fill(o)?;
    let (v, done) = {
        let mut b = o.borrow_mut();
        let Class::Generator(d) = &mut b.class else {
            drop(b);
            return it.type_error("next method called on incompatible receiver");
        };
        if d.pos < d.values.len() {
            d.pos += 1;
            (d.values[d.pos - 1].clone(), false)
        } else if d.pos == usize::MAX {
            (Value::Undefined, true)
        } else {
            let r = core::mem::replace(&mut d.ret, Value::Undefined);
            d.pos = usize::MAX;
            (r, true)
        }
    };
    Ok(it.make_iter_result(v, done))
}
