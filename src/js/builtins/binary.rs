//! Binary data: `ArrayBuffer`, `SharedArrayBuffer`, typed arrays, `DataView` and `Atomics`.
//!
//! Follows ECMA-262 (2025): resizable and growable buffers, length-tracking views, detaching
//! (`transfer`), Float16, typed array species, and the integer-indexed exotic object behaviour
//! (see `canonical_numeric` and the `Class::Typed` branches in `ops.rs`).
use crate::js::{bigint::BigInt, interp::Interp, value::*};
use alloc::{format, rc::Rc, string::{String, ToString}, vec, vec::Vec};
use core::cell::RefCell;

/// Backing store of an `ArrayBuffer` / `SharedArrayBuffer`.
pub struct Buf {
    pub data: Vec<u8>,
    pub detached: bool,
    /// `Some` for resizable (`ArrayBuffer`) / growable (`SharedArrayBuffer`) buffers.
    pub max: Option<usize>,
    pub shared: bool,
}

impl Buf {
    pub fn new(data: Vec<u8>) -> Buf {
        Buf { data, detached: false, max: None, shared: false }
    }
}

pub type Bytes = Rc<RefCell<Buf>>;

pub const MAX_BYTES: usize = 1 << 30;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TaKind {
    I8,
    U8,
    U8C,
    I16,
    U16,
    I32,
    U32,
    F16,
    F32,
    F64,
    BI64,
    BU64,
}

pub const KINDS: [(&str, TaKind); 12] = [
    ("Int8Array", TaKind::I8),
    ("Uint8Array", TaKind::U8),
    ("Uint8ClampedArray", TaKind::U8C),
    ("Int16Array", TaKind::I16),
    ("Uint16Array", TaKind::U16),
    ("Int32Array", TaKind::I32),
    ("Uint32Array", TaKind::U32),
    ("Float16Array", TaKind::F16),
    ("Float32Array", TaKind::F32),
    ("Float64Array", TaKind::F64),
    ("BigInt64Array", TaKind::BI64),
    ("BigUint64Array", TaKind::BU64),
];

/// `protos.extra` keys of the intrinsic constructors.
const CTOR_KEYS: [&str; 12] = [
    "ctor:Int8Array",
    "ctor:Uint8Array",
    "ctor:Uint8ClampedArray",
    "ctor:Int16Array",
    "ctor:Uint16Array",
    "ctor:Int32Array",
    "ctor:Uint32Array",
    "ctor:Float16Array",
    "ctor:Float32Array",
    "ctor:Float64Array",
    "ctor:BigInt64Array",
    "ctor:BigUint64Array",
];

impl TaKind {
    pub fn size(self) -> usize {
        match self {
            TaKind::I8 | TaKind::U8 | TaKind::U8C => 1,
            TaKind::I16 | TaKind::U16 | TaKind::F16 => 2,
            TaKind::I32 | TaKind::U32 | TaKind::F32 => 4,
            TaKind::F64 | TaKind::BI64 | TaKind::BU64 => 8,
        }
    }

    fn index(self) -> usize {
        KINDS.iter().position(|k| k.1 == self).unwrap_or(1)
    }

    pub fn name(self) -> &'static str {
        KINDS[self.index()].0
    }

    pub fn is_big(self) -> bool {
        matches!(self, TaKind::BI64 | TaKind::BU64)
    }

    fn is_float(self) -> bool {
        matches!(self, TaKind::F16 | TaKind::F32 | TaKind::F64)
    }

    /// Read one element (little endian) as a Number (BigInt kinds convert lossily).
    pub fn read(self, b: &[u8]) -> f64 {
        match self {
            TaKind::I8 => b[0] as i8 as f64,
            TaKind::U8 | TaKind::U8C => b[0] as f64,
            TaKind::I16 => i16::from_le_bytes([b[0], b[1]]) as f64,
            TaKind::U16 => u16::from_le_bytes([b[0], b[1]]) as f64,
            TaKind::F16 => f16_to_f64(u16::from_le_bytes([b[0], b[1]])),
            TaKind::I32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
            TaKind::U32 => u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
            TaKind::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
            TaKind::F64 => f64::from_le_bytes(b[..8].try_into().unwrap_or([0; 8])),
            TaKind::BI64 => i64::from_le_bytes(b[..8].try_into().unwrap_or([0; 8])) as f64,
            TaKind::BU64 => u64::from_le_bytes(b[..8].try_into().unwrap_or([0; 8])) as f64,
        }
    }

    /// Element as a JS value.
    pub fn read_value(self, b: &[u8]) -> Value {
        if self.is_big() {
            big_value(self, b)
        } else {
            Value::Num(self.read(b))
        }
    }

    /// Write one element (little endian) with the kind's conversion from a Number.
    pub fn write(self, b: &mut [u8], n: f64) {
        match self {
            TaKind::I8 | TaKind::U8 => b[0] = to_int32(n) as u8,
            TaKind::U8C => b[0] = if n.is_nan() { 0 } else { round_half_even(n.clamp(0.0, 255.0)) as u8 },
            TaKind::I16 | TaKind::U16 => b[..2].copy_from_slice(&(to_int32(n) as u16).to_le_bytes()),
            TaKind::F16 => b[..2].copy_from_slice(&f64_to_f16(n).to_le_bytes()),
            TaKind::I32 | TaKind::U32 => b[..4].copy_from_slice(&to_uint32(n).to_le_bytes()),
            TaKind::F32 => b[..4].copy_from_slice(&(n as f32).to_le_bytes()),
            TaKind::F64 => b[..8].copy_from_slice(&n.to_le_bytes()),
            TaKind::BI64 => b[..8].copy_from_slice(&(if n.is_finite() { n as i64 } else { 0 }).to_le_bytes()),
            TaKind::BU64 => b[..8].copy_from_slice(&(if n.is_finite() { n as i64 as u64 } else { 0 }).to_le_bytes()),
        }
    }

    fn write_elem(self, b: &mut [u8], e: Elem) {
        match e {
            Elem::N(n) => self.write(b, n),
            Elem::B(bits) => b[..8].copy_from_slice(&bits.to_le_bytes()),
        }
    }

    fn read_elem(self, b: &[u8]) -> Elem {
        if self.is_big() { Elem::B(u64::from_le_bytes(b[..8].try_into().unwrap_or([0; 8]))) } else { Elem::N(self.read(b)) }
    }
}

/// A converted element value: a Number, or the 64 bits of a BigInt.
#[derive(Clone, Copy)]
pub enum Elem {
    N(f64),
    B(u64),
}

fn round_half_even(x: f64) -> f64 {
    let f = crate::math::floor(x);
    let d = x - f;
    if d < 0.5 {
        f
    } else if d > 0.5 {
        f + 1.0
    } else if f % 2.0 == 0.0 {
        f
    } else {
        f + 1.0
    }
}

/// IEEE binary16 from a double, rounding to nearest, ties to even (no double rounding).
pub fn f64_to_f16(x: f64) -> u16 {
    let sign = if x.is_sign_negative() { 0x8000u16 } else { 0 };
    if x.is_nan() {
        return 0x7e00;
    }
    let a = x.abs();
    if a.is_infinite() || a >= 65520.0 {
        return sign | 0x7c00;
    }
    let exp = ((a.to_bits() >> 52) & 0x7ff) as i32 - 1023;
    if a == 0.0 || exp < -14 {
        // subnormal (or zero): a multiple of 2^-24
        let m = round_half_even(a * 16777216.0) as u16;
        return sign | m;
    }
    let scale = f64::from_bits(((1023 - exp) as u64) << 52);
    let mut e = exp;
    let mut m = round_half_even((a * scale - 1.0) * 1024.0) as u32;
    if m == 1024 {
        m = 0;
        e += 1;
    }
    if e > 15 {
        return sign | 0x7c00;
    }
    sign | (((e + 15) as u16) << 10) | m as u16
}

pub fn f16_to_f64(h: u16) -> f64 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let e = ((h >> 10) & 0x1f) as i32;
    let m = (h & 0x3ff) as f64;
    if e == 0 {
        sign * m * (1.0 / 16777216.0)
    } else if e == 31 {
        if m == 0.0 { sign * f64::INFINITY } else { f64::NAN }
    } else {
        sign * (1.0 + m / 1024.0) * f64::from_bits(((e - 15 + 1023) as u64) << 52)
    }
}

/// Element value of a BigInt64/BigUint64 slot.
fn big_value(kind: TaKind, b: &[u8]) -> Value {
    let raw = u64::from_le_bytes(b[..8].try_into().unwrap_or([0; 8]));
    let big = if kind == TaKind::BI64 { BigInt::from_i64(raw as i64) } else { BigInt::from_u64(raw) };
    Value::BigInt(Rc::new(big))
}

/// A typed array or `DataView` over (part of) a buffer.
#[derive(Clone)]
pub struct View {
    pub bytes: Bytes,
    pub buffer: Obj,
    pub kind: TaKind,
    /// Byte offset into the buffer.
    pub offset: usize,
    /// Length in elements (bytes for a `DataView`); `None` tracks the buffer's length.
    pub len: Option<usize>,
}

impl View {
    /// Current length; `None` when the buffer is detached or the view is out of bounds.
    pub fn length(&self) -> Option<usize> {
        let b = self.bytes.borrow();
        if b.detached {
            return None;
        }
        let total = b.data.len();
        if self.offset > total {
            return None;
        }
        let s = self.kind.size();
        match self.len {
            None => Some((total - self.offset) / s),
            Some(n) => {
                if self.offset + n * s > total {
                    None
                } else {
                    Some(n)
                }
            }
        }
    }

    pub fn is_oob(&self) -> bool {
        self.length().is_none()
    }

    /// Length, 0 when out of bounds.
    pub fn len0(&self) -> usize {
        self.length().unwrap_or(0)
    }

    fn valid(&self, i: usize) -> bool {
        self.length().is_some_and(|n| i < n)
    }

    /// Element as a JS value (BigInt for the 64-bit integer kinds).
    pub fn get_value(&self, i: usize) -> Option<Value> {
        if !self.valid(i) {
            return None;
        }
        let s = self.kind.size();
        let b = self.bytes.borrow();
        let at = self.offset + i * s;
        b.data.get(at..at + s).map(|x| self.kind.read_value(x))
    }

    fn get_elem(&self, i: usize) -> Option<Elem> {
        if !self.valid(i) {
            return None;
        }
        let s = self.kind.size();
        let b = self.bytes.borrow();
        let at = self.offset + i * s;
        b.data.get(at..at + s).map(|x| self.kind.read_elem(x))
    }

    /// Store raw 64 bits (BigInt kinds).
    pub fn set_bits(&self, i: usize, bits: u64) {
        self.put(i, Elem::B(bits));
    }

    pub fn get(&self, i: usize) -> Option<f64> {
        if !self.valid(i) {
            return None;
        }
        let s = self.kind.size();
        let b = self.bytes.borrow();
        let at = self.offset + i * s;
        b.data.get(at..at + s).map(|x| self.kind.read(x))
    }

    pub fn set(&self, i: usize, n: f64) {
        self.put(i, Elem::N(n));
    }

    pub fn put(&self, i: usize, e: Elem) {
        if !self.valid(i) {
            return;
        }
        let s = self.kind.size();
        let mut b = self.bytes.borrow_mut();
        let at = self.offset + i * s;
        if let Some(x) = b.data.get_mut(at..at + s) {
            self.kind.write_elem(x, e);
        }
    }

    /// Byte length of the viewed range (0 when out of bounds).
    pub fn byte_len(&self) -> usize {
        self.len0() * self.kind.size()
    }
}

/// A canonical numeric string key (`"1"`, `"-0"`, `"1.5"`, `"Infinity"`...) as its number.
pub fn canonical_numeric(key: &Key) -> Option<f64> {
    let Key::S(s) = key else { return None };
    if let Some(i) = str_index(s) {
        return Some(i as f64);
    }
    let b = s.as_bytes();
    let first = *b.first()?;
    if !(first.is_ascii_digit() || first == b'-' || first == b'I' || first == b'N') {
        return None;
    }
    if &**s == "-0" {
        return Some(-0.0);
    }
    let n = str_to_num(s);
    if num_to_string(n) == **s { Some(n) } else { None }
}

/// The element index a numeric key names, if it is an integer index valid for `v`.
pub fn valid_index(v: &View, n: f64) -> Option<usize> {
    if !n.is_finite() || crate::math::floor(n) != n || n < 0.0 || (n == 0.0 && n.is_sign_negative()) || !n.is_finite() {
        return None;
    }
    let i = n as usize;
    if v.valid(i) { Some(i) } else { None }
}

pub fn view_of(o: &Obj) -> Option<View> {
    match &o.borrow().class {
        Class::Typed(v) => Some((**v).clone()),
        _ => None,
    }
}

fn dataview_of(o: &Obj) -> Option<View> {
    match &o.borrow().class {
        Class::DataView(v) => Some((**v).clone()),
        _ => None,
    }
}

fn buffer_bytes(o: &Obj) -> Option<Bytes> {
    match &o.borrow().class {
        Class::ArrayBuffer(b) => Some(b.clone()),
        _ => None,
    }
}

pub fn is_constructor(v: &Value) -> bool {
    let Value::Obj(o) = v else { return false };
    let target = match &o.borrow().class {
        Class::Function(Func::Closure(c)) => {
            let d = &c.def;
            return c.is_class_ctor || !(d.is_arrow || d.is_async || d.is_generator || matches!(d.kind, crate::js::ast::FnKind::Method | crate::js::ast::FnKind::Getter | crate::js::ast::FnKind::Setter));
        }
        Class::Function(Func::Native { ctor, .. }) => return *ctor,
        Class::Function(Func::Bound { target, .. }) => target.clone(),
        Class::Proxy { target, .. } => target.clone(),
        _ => return false,
    };
    is_constructor(&Value::Obj(target))
}

/// ToIndex.
pub fn to_index(it: &mut Interp, v: &Value) -> Res<usize> {
    if v.is_undefined() {
        return Ok(0);
    }
    let n = to_integer(it.to_number(v)?);
    if !(0.0..=9007199254740991.0).contains(&n) {
        return Err(it.error_ctl("RangeError", "Invalid index"));
    }
    Ok(if n > usize::MAX as f64 { usize::MAX } else { n as usize })
}

fn to_int_inf(it: &mut Interp, v: &Value) -> Res<f64> {
    Ok(to_integer(it.to_number(v)?))
}

/// Relative index (start/end arguments) clamped to `0..=len`.
fn rel(it: &mut Interp, v: &Value, len: usize, default: usize) -> Res<usize> {
    if v.is_undefined() {
        return Ok(default);
    }
    let n = to_int_inf(it, v)?;
    Ok(if n < 0.0 { (len as f64 + n).max(0.0) as usize } else { n.min(len as f64) as usize })
}

pub fn length_of_array_like(it: &mut Interp, v: &Value) -> Res<usize> {
    let l = it.get_v(v, &Key::str("length"))?;
    let n = to_integer(it.to_number(&l)?);
    Ok(if n <= 0.0 { 0 } else { n.min(9007199254740991.0) as usize })
}

/// GetMethod: `None` for undefined/null, TypeError when not callable.
pub fn get_method(it: &mut Interp, v: &Value, key: &Key) -> Res<Option<Value>> {
    let f = it.get_v(v, key)?;
    if f.is_nullish() {
        return Ok(None);
    }
    if !matches!(&f, Value::Obj(o) if o.is_callable()) {
        return Err(it.error_ctl("TypeError", "method is not a function"));
    }
    Ok(Some(f))
}

/// IteratorToList(GetIteratorFromMethod(obj, method)).
pub fn iterate_method(it: &mut Interp, obj: &Value, method: &Value) -> Res<Vec<Value>> {
    let iter = it.call(method, obj.clone(), &[])?;
    if !matches!(iter, Value::Obj(_)) {
        return Err(it.error_ctl("TypeError", "Result of the Symbol.iterator method is not an object"));
    }
    let next = it.get_v(&iter, &Key::str("next"))?;
    let mut out = Vec::new();
    loop {
        let r = it.call(&next, iter.clone(), &[])?;
        if !matches!(r, Value::Obj(_)) {
            return Err(it.error_ctl("TypeError", "Iterator result is not an object"));
        }
        let done = it.get_v(&r, &Key::str("done"))?;
        if done.truthy() {
            return Ok(out);
        }
        out.push(it.get_v(&r, &Key::str("value"))?);
        if out.len() > 50_000_000 {
            return Err(it.error_ctl("RangeError", "Invalid typed array length"));
        }
    }
}

/// SpeciesConstructor(o, default).
pub fn species_constructor(it: &mut Interp, o: &Obj, default: &Obj) -> Res<Value> {
    let c = it.get_obj(o, &Key::str("constructor"), &Value::Obj(o.clone()))?;
    if c.is_undefined() {
        return Ok(Value::Obj(default.clone()));
    }
    let Value::Obj(co) = &c else { return Err(it.error_ctl("TypeError", "object.constructor is not an object")) };
    let sp = it.wk().species.clone();
    let s = it.get_obj(co, &Key::Y(sp.0.id), &c)?;
    if s.is_nullish() {
        return Ok(Value::Obj(default.clone()));
    }
    if is_constructor(&s) {
        return Ok(s);
    }
    Err(it.error_ctl("TypeError", "object.constructor[Symbol.species] is not a constructor"))
}

fn intrinsic(it: &Interp, key: &str) -> Obj {
    it.protos().extra.get(key).cloned().expect("intrinsic")
}

fn ta_ctor_of(it: &Interp, kind: TaKind) -> Obj {
    intrinsic(it, CTOR_KEYS[kind.index()])
}

/// Convert a value for storage in a `kind` element (ToBigInt or ToNumber).
fn to_elem(it: &mut Interp, kind: TaKind, v: &Value) -> Res<Elem> {
    if kind.is_big() {
        let b = crate::js::builtins::number::to_bigint_strict(it, v)?;
        Ok(Elem::B(b.to_u64_wrapping()))
    } else {
        Ok(Elem::N(it.to_number(v)?))
    }
}

/// TypedArraySetElement: convert, then store when the index is valid.
pub fn ta_set_elem(it: &mut Interp, o: &Obj, n: f64, v: &Value) -> Res<()> {
    let Some(view) = view_of(o) else { return Ok(()) };
    let e = to_elem(it, view.kind, v)?;
    let view = view_of(o).unwrap_or(view);
    if let Some(i) = valid_index(&view, n) {
        view.put(i, e);
    }
    Ok(())
}

fn elem_value(kind: TaKind, e: Elem) -> Value {
    match e {
        Elem::N(n) => Value::Num(n),
        Elem::B(bits) => big_value(kind, &bits.to_le_bytes()),
    }
}

impl Interp {
    pub fn new_array_buffer(&mut self, bytes: Vec<u8>) -> Obj {
        let proto = self.protos().extra.get("ArrayBuffer").cloned();
        self.alloc(Object::new(proto, Class::ArrayBuffer(Rc::new(RefCell::new(Buf::new(bytes))))))
    }

    /// A fresh `Uint8Array` (used by encoders, crypto, fetch).
    pub fn new_uint8_array(&mut self, bytes: Vec<u8>) -> Value {
        let len = bytes.len();
        let buf = self.new_array_buffer(bytes);
        Value::Obj(self.new_view(TaKind::U8, buf, 0, Some(len), None))
    }

    fn new_view(&mut self, kind: TaKind, buffer: Obj, offset: usize, len: Option<usize>, proto: Option<Obj>) -> Obj {
        let bytes = buffer_bytes(&buffer).unwrap_or_else(|| Rc::new(RefCell::new(Buf::new(Vec::new()))));
        let proto = proto.or_else(|| self.protos().extra.get(kind.name()).cloned());
        self.alloc(Object::new(proto, Class::Typed(alloc::boxed::Box::new(View { bytes, buffer, kind, offset, len }))))
    }

    /// Bytes of an ArrayBuffer or a view (copied), for APIs that accept `BufferSource`.
    pub fn buffer_source_bytes(&self, v: &Value) -> Option<Vec<u8>> {
        let Value::Obj(o) = v else { return None };
        match &o.borrow().class {
            Class::ArrayBuffer(b) => Some(b.borrow().data.clone()),
            Class::Typed(view) | Class::DataView(view) => {
                let n = view.byte_len();
                let b = view.bytes.borrow();
                b.data.get(view.offset..view.offset + n).map(|x| x.to_vec())
            }
            _ => None,
        }
    }

    /// Detach an ArrayBuffer (structuredClone transfer, `$262.detachArrayBuffer`).
    pub fn detach_buffer(&mut self, v: &Value) -> Res<()> {
        let Some(b) = v.as_obj().and_then(buffer_bytes) else { return self.type_error("not an ArrayBuffer") };
        let mut b = b.borrow_mut();
        if b.shared {
            drop(b);
            return self.type_error("Cannot detach a SharedArrayBuffer");
        }
        b.data = Vec::new();
        b.detached = true;
        Ok(())
    }
}

fn alloc_buffer(it: &mut Interp, proto: Obj, len: usize, max: Option<usize>, shared: bool) -> Res<Obj> {
    if len > MAX_BYTES || max.is_some_and(|m| m > MAX_BYTES) {
        return Err(it.error_ctl("RangeError", "Array buffer allocation failed"));
    }
    let buf = Buf { data: vec![0; len], detached: false, max, shared };
    Ok(it.alloc(Object::new(Some(proto), Class::ArrayBuffer(Rc::new(RefCell::new(buf))))))
}

fn alloc_ta(it: &mut Interp, kind: TaKind, proto: Obj, n: usize) -> Res<Obj> {
    if n > MAX_BYTES / kind.size() {
        return Err(it.error_ctl("RangeError", "Invalid typed array length"));
    }
    let abp = intrinsic(it, "ArrayBuffer");
    let buf = alloc_buffer(it, abp, n * kind.size(), None, false)?;
    Ok(it.new_view(kind, buf, 0, Some(n), Some(proto)))
}

/// ValidateTypedArray: the view of a typed array that is in bounds.
fn validate(it: &mut Interp, v: &Value) -> Res<(Obj, View, usize)> {
    if let Value::Obj(o) = v {
        if let Some(view) = view_of(o) {
            return match view.length() {
                Some(n) => Ok((o.clone(), view, n)),
                None => Err(it.error_ctl("TypeError", "typed array is detached or out of bounds")),
            };
        }
    }
    Err(it.error_ctl("TypeError", "this is not a typed array"))
}

fn require_ta(it: &mut Interp, v: &Value) -> Res<(Obj, View)> {
    if let Value::Obj(o) = v {
        if let Some(view) = view_of(o) {
            return Ok((o.clone(), view));
        }
    }
    Err(it.error_ctl("TypeError", "this is not a typed array"))
}

/// TypedArrayCreateFromConstructor.
fn ta_create(it: &mut Interp, ctor: &Value, args: &[Value]) -> Res<(Obj, View)> {
    let r = it.construct(ctor, args, None)?;
    let (o, view, len) = validate(it, &r)?;
    if let [Value::Num(n)] = args {
        if (len as f64) < *n {
            return Err(it.error_ctl("TypeError", "derived typed array is too short"));
        }
    }
    Ok((o, view))
}

/// TypedArraySpeciesCreate.
fn ta_species_create(it: &mut Interp, exemplar: &Obj, kind: TaKind, args: &[Value]) -> Res<(Obj, View)> {
    let default = ta_ctor_of(it, kind);
    let c = species_constructor(it, exemplar, &default)?;
    let (o, v) = ta_create(it, &c, args)?;
    if v.kind.is_big() != kind.is_big() {
        return Err(it.error_ctl("TypeError", "content type of the derived typed array differs"));
    }
    Ok((o, v))
}

fn ta_create_same_type(it: &mut Interp, kind: TaKind, n: usize) -> Res<(Obj, View)> {
    let proto = intrinsic(it, kind.name());
    let o = alloc_ta(it, kind, proto, n)?;
    let v = view_of(&o).expect("view");
    Ok((o, v))
}

fn kind_from_data(it: &Interp, c: &Call) -> TaKind {
    match it.native_data(c) {
        Value::Num(n) => KINDS.get(n as usize).map_or(TaKind::U8, |k| k.1),
        _ => TaKind::U8,
    }
}

fn typed_ctor(it: &mut Interp, c: &Call) -> Res {
    let kind = kind_from_data(it, c);
    if c.new_target.is_none() {
        return it.type_error(&format!("Constructor {} requires 'new'", kind.name()));
    }
    let default_proto = intrinsic(it, kind.name());
    let a0 = c.arg(0);
    let Value::Obj(src) = &a0 else {
        let n = to_index(it, &a0)?;
        let proto = it.proto_from_call(c, &default_proto)?;
        return Ok(Value::Obj(alloc_ta(it, kind, proto, n)?));
    };
    let proto = it.proto_from_call(c, &default_proto)?;
    let size = kind.size();
    // (typedArray)
    if let Some(sv) = view_of(src) {
        let Some(n) = sv.length() else { return it.type_error("source typed array is detached or out of bounds") };
        let o = alloc_ta(it, kind, proto, n)?;
        if sv.kind.is_big() != kind.is_big() {
            return it.type_error("Content type of the source typed array differs");
        }
        let dv = view_of(&o).expect("view");
        if sv.kind == kind {
            let src_bytes = sv.bytes.borrow().data[sv.offset..sv.offset + n * size].to_vec();
            dv.bytes.borrow_mut().data[..n * size].copy_from_slice(&src_bytes);
        } else {
            for i in 0..n {
                if let Some(e) = sv.get_elem(i) {
                    dv.put(i, e);
                }
            }
        }
        return Ok(Value::Obj(o));
    }
    // (buffer, byteOffset, length)
    if let Some(bytes) = buffer_bytes(src) {
        let off = to_index(it, &c.arg(1))?;
        if off % size != 0 {
            return Err(it.error_ctl("RangeError", "start offset of typed array should be a multiple of the element size"));
        }
        let new_len = if c.arg(2).is_undefined() { None } else { Some(to_index(it, &c.arg(2))?) };
        let (detached, total, fixed) = {
            let b = bytes.borrow();
            (b.detached, b.data.len(), b.max.is_none())
        };
        if detached {
            return it.type_error("Cannot construct a typed array on a detached ArrayBuffer");
        }
        let len = match new_len {
            None if !fixed => {
                if off > total {
                    return Err(it.error_ctl("RangeError", "start offset is outside the bounds of the buffer"));
                }
                None
            }
            None => {
                if total % size != 0 {
                    return Err(it.error_ctl("RangeError", "byte length of typed array should be a multiple of the element size"));
                }
                if off > total {
                    return Err(it.error_ctl("RangeError", "start offset is outside the bounds of the buffer"));
                }
                Some((total - off) / size)
            }
            Some(n) => {
                if n.checked_mul(size).and_then(|b| b.checked_add(off)).is_none_or(|end| end > total) {
                    return Err(it.error_ctl("RangeError", "invalid typed array length"));
                }
                Some(n)
            }
        };
        return Ok(Value::Obj(it.new_view(kind, src.clone(), off, len, Some(proto))));
    }
    // (iterable | array-like)
    let iter_key = Key::Y(it.wk().iterator.0.id);
    let values = match get_method(it, &a0, &iter_key)? {
        Some(m) => Some(iterate_method(it, &a0, &m)?),
        None => None,
    };
    match values {
        Some(vals) => {
            let o = alloc_ta(it, kind, proto, vals.len())?;
            for (i, v) in vals.iter().enumerate() {
                ta_set_elem(it, &o, i as f64, v)?;
            }
            Ok(Value::Obj(o))
        }
        None => {
            let n = length_of_array_like(it, &a0)?;
            let o = alloc_ta(it, kind, proto, n)?;
            for i in 0..n {
                let v = it.get_v(&a0, &Key::S(Rc::from(i.to_string())))?;
                ta_set_elem(it, &o, i as f64, &v)?;
            }
            Ok(Value::Obj(o))
        }
    }
}

fn get_k(it: &mut Interp, o: &Obj, k: usize) -> Value {
    let _ = it;
    view_of(o).and_then(|v| v.get_value(k)).unwrap_or(Value::Undefined)
}

fn check_callable(it: &mut Interp, f: &Value) -> Res<()> {
    if matches!(f, Value::Obj(o) if o.is_callable()) {
        Ok(())
    } else {
        let d = it.describe(f);
        Err(it.error_ctl("TypeError", &format!("{d} is not a function")))
    }
}

/// Numeric comparison of typed array elements (`-0` before `+0`, NaN last).
fn default_cmp(a: &Value, b: &Value) -> f64 {
    match (a, b) {
        (Value::BigInt(x), Value::BigInt(y)) => match x.cmp(y) {
            core::cmp::Ordering::Less => -1.0,
            core::cmp::Ordering::Equal => 0.0,
            core::cmp::Ordering::Greater => 1.0,
        },
        (Value::Num(x), Value::Num(y)) => {
            let (x, y) = (*x, *y);
            if x.is_nan() && y.is_nan() {
                0.0
            } else if x.is_nan() {
                1.0
            } else if y.is_nan() {
                -1.0
            } else if x < y {
                -1.0
            } else if x > y {
                1.0
            } else if x == 0.0 && y == 0.0 {
                match (x.is_sign_negative(), y.is_sign_negative()) {
                    (true, false) => -1.0,
                    (false, true) => 1.0,
                    _ => 0.0,
                }
            } else {
                0.0
            }
        }
        _ => 0.0,
    }
}

/// Stable merge sort with a fallible comparator.
pub fn merge_sort(it: &mut Interp, v: Vec<Value>, cmp: &mut dyn FnMut(&mut Interp, &Value, &Value) -> Res<f64>) -> Res<Vec<Value>> {
    if v.len() <= 1 {
        return Ok(v);
    }
    let mut v = v;
    let right = v.split_off(v.len() / 2);
    let l = merge_sort(it, v, cmp)?;
    let r = merge_sort(it, right, cmp)?;
    let mut out = Vec::with_capacity(l.len() + r.len());
    let (mut i, mut j) = (0, 0);
    while i < l.len() && j < r.len() {
        if cmp(it, &r[j], &l[i])? < 0.0 {
            out.push(r[j].clone());
            j += 1;
        } else {
            out.push(l[i].clone());
            i += 1;
        }
    }
    out.extend_from_slice(&l[i..]);
    out.extend_from_slice(&r[j..]);
    Ok(out)
}

fn sorted_values(it: &mut Interp, vals: Vec<Value>, cmpf: &Value) -> Res<Vec<Value>> {
    if cmpf.is_undefined() {
        merge_sort(it, vals, &mut |_, a, b| Ok(default_cmp(a, b)))
    } else {
        let f = cmpf.clone();
        merge_sort(it, vals, &mut |it, a, b| {
            let r = it.call(&f, Value::Undefined, &[a.clone(), b.clone()])?;
            let n = it.to_number(&r)?;
            Ok(if n.is_nan() { 0.0 } else { n })
        })
    }
}

/// %TypedArray%.prototype.set(typedArray, offset)
fn ta_set(it: &mut Interp, c: &Call) -> Res {
    let (target, _) = require_ta(it, &c.this)?;
    let off = to_int_inf(it, &c.arg(1))?;
    if off < 0.0 {
        return Err(it.error_ctl("RangeError", "offset is out of bounds"));
    }
    let tv = view_of(&target).expect("view");
    let src = c.arg(0);
    if let Some(sv) = src.as_obj().and_then(view_of) {
        let Some(tlen) = tv.length() else { return it.type_error("target typed array is detached or out of bounds") };
        let Some(slen) = sv.length() else { return it.type_error("source typed array is detached or out of bounds") };
        if tv.kind.is_big() != sv.kind.is_big() {
            return it.type_error("Content types of source and target differ");
        }
        if off.is_infinite() || slen as f64 + off > tlen as f64 {
            return Err(it.error_ctl("RangeError", "offset is out of bounds"));
        }
        let off = off as usize;
        let elems: Vec<Elem> = (0..slen).filter_map(|i| sv.get_elem(i)).collect();
        if sv.kind == tv.kind {
            let s = sv.kind.size();
            let raw = sv.bytes.borrow().data[sv.offset..sv.offset + slen * s].to_vec();
            let at = tv.offset + off * s;
            tv.bytes.borrow_mut().data[at..at + raw.len()].copy_from_slice(&raw);
        } else {
            for (i, e) in elems.into_iter().enumerate() {
                tv.put(off + i, e);
            }
        }
        return Ok(Value::Undefined);
    }
    let Some(tlen) = tv.length() else { return it.type_error("target typed array is detached or out of bounds") };
    let so = it.to_object(&src)?;
    let sval = Value::Obj(so);
    let slen = length_of_array_like(it, &sval)?;
    if off.is_infinite() || slen as f64 + off > tlen as f64 {
        return Err(it.error_ctl("RangeError", "offset is out of bounds"));
    }
    let off = off as usize;
    for k in 0..slen {
        let v = it.get_v(&sval, &Key::S(Rc::from(k.to_string())))?;
        ta_set_elem(it, &target, (off + k) as f64, &v)?;
    }
    Ok(Value::Undefined)
}

fn ta_copy_within(it: &mut Interp, c: &Call) -> Res {
    let (o, _, len) = validate(it, &c.this)?;
    let to = rel(it, &c.arg(0), len, 0)?;
    let from = rel(it, &c.arg(1), len, 0)?;
    let fin = rel(it, &c.arg(2), len, len)?;
    let count = fin.saturating_sub(from).min(len.saturating_sub(to));
    if count > 0 {
        let (_, v, len) = validate(it, &c.this)?;
        let s = v.kind.size();
        let limit = len * s + v.offset;
        let (mut fb, mut tb) = (from * s + v.offset, to * s + v.offset);
        let mut n = count * s;
        let mut b = v.bytes.borrow_mut();
        if fb < tb && tb < fb + n {
            fb += n - 1;
            tb += n - 1;
            while n > 0 {
                if fb < limit && tb < limit {
                    b.data[tb] = b.data[fb];
                }
                fb = fb.wrapping_sub(1);
                tb = tb.wrapping_sub(1);
                n -= 1;
            }
        } else {
            while n > 0 && fb < limit && tb < limit {
                b.data[tb] = b.data[fb];
                fb += 1;
                tb += 1;
                n -= 1;
            }
        }
    }
    Ok(Value::Obj(o))
}

fn ta_iter(it: &mut Interp, c: &Call, kind: u8) -> Res {
    let (o, _, _) = validate(it, &c.this)?;
    let proto = it.protos().array_iterator.clone();
    let io = it.alloc(Object::new(Some(proto), Class::Plain));
    it.define_data(&io, Key::str("__t"), Value::Obj(o), 0);
    it.define_data(&io, Key::str("__i"), Value::Num(0.0), WRITABLE);
    it.define_data(&io, Key::str("__k"), Value::Num(kind as f64), 0);
    Ok(Value::Obj(io))
}

/// Shared loop of every/some/find/findIndex/findLast/findLastIndex/forEach.
/// mode: 0 every, 1 some, 2 find, 3 findIndex, 4 findLast, 5 findLastIndex, 6 forEach
fn ta_scan(it: &mut Interp, c: &Call, mode: u8) -> Res {
    let (o, _, len) = validate(it, &c.this)?;
    let f = c.arg(0);
    check_callable(it, &f)?;
    let this = Value::Obj(o.clone());
    for step in 0..len {
        let k = if mode == 4 || mode == 5 { len - 1 - step } else { step };
        let v = get_k(it, &o, k);
        let r = it.call(&f, c.arg(1), &[v.clone(), Value::Num(k as f64), this.clone()])?.truthy();
        match mode {
            0 if !r => return Ok(Value::Bool(false)),
            1 if r => return Ok(Value::Bool(true)),
            2 | 4 if r => return Ok(v),
            3 | 5 if r => return Ok(Value::Num(k as f64)),
            _ => {}
        }
    }
    Ok(match mode {
        0 => Value::Bool(true),
        1 => Value::Bool(false),
        3 | 5 => Value::Num(-1.0),
        _ => Value::Undefined,
    })
}

fn ta_fill(it: &mut Interp, c: &Call) -> Res {
    let (o, v, len) = validate(it, &c.this)?;
    let e = to_elem(it, v.kind, &c.arg(0))?;
    let b = rel(it, &c.arg(1), len, 0)?;
    let end = rel(it, &c.arg(2), len, len)?;
    let (_, v, len) = validate(it, &c.this)?;
    for i in b..end.min(len) {
        v.put(i, e);
    }
    Ok(Value::Obj(o))
}

fn ta_filter(it: &mut Interp, c: &Call) -> Res {
    let (o, v, len) = validate(it, &c.this)?;
    let f = c.arg(0);
    check_callable(it, &f)?;
    let this = Value::Obj(o.clone());
    let mut kept = Vec::new();
    for k in 0..len {
        let x = get_k(it, &o, k);
        if it.call(&f, c.arg(1), &[x.clone(), Value::Num(k as f64), this.clone()])?.truthy() {
            kept.push(x);
        }
    }
    let (a, _) = ta_species_create(it, &o, v.kind, &[Value::Num(kept.len() as f64)])?;
    for (i, x) in kept.iter().enumerate() {
        ta_set_elem(it, &a, i as f64, x)?;
    }
    Ok(Value::Obj(a))
}

fn ta_includes(it: &mut Interp, c: &Call, mode: u8) -> Res {
    // mode: 0 includes, 1 indexOf, 2 lastIndexOf
    let (o, _, len) = validate(it, &c.this)?;
    let not_found = if mode == 0 { Value::Bool(false) } else { Value::Num(-1.0) };
    if len == 0 {
        return Ok(not_found);
    }
    let target = c.arg(0);
    if mode == 2 {
        let n = if c.args.len() > 1 { to_int_inf(it, &c.arg(1))? } else { len as f64 - 1.0 };
        if n == f64::NEG_INFINITY {
            return Ok(not_found);
        }
        let start = if n >= 0.0 { n.min(len as f64 - 1.0) } else { len as f64 + n };
        if start < 0.0 {
            return Ok(not_found);
        }
        let view = view_of(&o).expect("view");
        let mut k = start as usize;
        loop {
            if let Some(x) = view.get_value(k) {
                if strict_equals(&x, &target) {
                    return Ok(Value::Num(k as f64));
                }
            }
            if k == 0 {
                return Ok(not_found);
            }
            k -= 1;
        }
    }
    let n = to_int_inf(it, &c.arg(1))?;
    if n == f64::INFINITY {
        return Ok(not_found);
    }
    let start = if n >= 0.0 { n as usize } else { (len as f64 + n).max(0.0) as usize };
    let view = view_of(&o).expect("view");
    for k in start..len {
        match view.get_value(k) {
            Some(x) => {
                let hit = if mode == 0 { same_value_zero(&x, &target) } else { strict_equals(&x, &target) };
                if hit {
                    return Ok(if mode == 0 { Value::Bool(true) } else { Value::Num(k as f64) });
                }
            }
            None => {
                if mode == 0 && target.is_undefined() {
                    return Ok(Value::Bool(true));
                }
            }
        }
    }
    Ok(not_found)
}

fn ta_join(it: &mut Interp, c: &Call) -> Res {
    let (o, _, len) = validate(it, &c.this)?;
    let sep: JsStr = if c.arg(0).is_undefined() { Rc::from(",") } else { it.to_str(&c.arg(0))? };
    let mut out = String::new();
    for k in 0..len {
        if k > 0 {
            out.push_str(&sep);
        }
        let x = get_k(it, &o, k);
        if !x.is_undefined() {
            out.push_str(&it.to_str(&x)?);
        }
    }
    Ok(Value::string(out))
}

fn ta_map(it: &mut Interp, c: &Call) -> Res {
    let (o, v, len) = validate(it, &c.this)?;
    let f = c.arg(0);
    check_callable(it, &f)?;
    let (a, _) = ta_species_create(it, &o, v.kind, &[Value::Num(len as f64)])?;
    let this = Value::Obj(o.clone());
    for k in 0..len {
        let x = get_k(it, &o, k);
        let m = it.call(&f, c.arg(1), &[x, Value::Num(k as f64), this.clone()])?;
        ta_set_elem(it, &a, k as f64, &m)?;
    }
    Ok(Value::Obj(a))
}

fn ta_reduce(it: &mut Interp, c: &Call, right: bool) -> Res {
    let (o, _, len) = validate(it, &c.this)?;
    let f = c.arg(0);
    check_callable(it, &f)?;
    let idx = |s: usize| if right { len - 1 - s } else { s };
    let mut s = 0;
    let mut acc = if c.args.len() > 1 {
        c.arg(1)
    } else {
        if len == 0 {
            return it.type_error("Reduce of empty array with no initial value");
        }
        s = 1;
        get_k(it, &o, idx(0))
    };
    let this = Value::Obj(o.clone());
    while s < len {
        let k = idx(s);
        let x = get_k(it, &o, k);
        acc = it.call(&f, Value::Undefined, &[acc, x, Value::Num(k as f64), this.clone()])?;
        s += 1;
    }
    Ok(acc)
}

fn ta_reverse(it: &mut Interp, c: &Call) -> Res {
    let (o, v, len) = validate(it, &c.this)?;
    let (mut i, mut j) = (0usize, len);
    while i + 1 < j {
        j -= 1;
        let (a, b) = (v.get_elem(i), v.get_elem(j));
        if let (Some(a), Some(b)) = (a, b) {
            v.put(i, b);
            v.put(j, a);
        }
        i += 1;
    }
    Ok(Value::Obj(o))
}

fn ta_slice(it: &mut Interp, c: &Call) -> Res {
    let (o, v, len) = validate(it, &c.this)?;
    let start = rel(it, &c.arg(0), len, 0)?;
    let end = rel(it, &c.arg(1), len, len)?;
    let count = end.saturating_sub(start);
    let (a, av) = ta_species_create(it, &o, v.kind, &[Value::Num(count as f64)])?;
    if count > 0 {
        let (_, v, len) = validate(it, &c.this)?;
        let end = end.min(len);
        let count = end.saturating_sub(start);
        if v.kind == av.kind {
            let s = v.kind.size();
            let src = v.bytes.borrow().data[v.offset + start * s..v.offset + (start + count) * s].to_vec();
            let limit = av.byte_len();
            let mut b = av.bytes.borrow_mut();
            for (i, x) in src.iter().enumerate() {
                if i < limit {
                    b.data[av.offset + i] = *x;
                }
            }
        } else {
            for (n, k) in (start..end).enumerate() {
                let x = get_k(it, &o, k);
                ta_set_elem(it, &a, n as f64, &x)?;
            }
        }
    }
    Ok(Value::Obj(a))
}

fn ta_sort(it: &mut Interp, c: &Call) -> Res {
    let cmpf = c.arg(0);
    if !cmpf.is_undefined() {
        check_callable(it, &cmpf)?;
    }
    let (o, _, len) = validate(it, &c.this)?;
    let vals: Vec<Value> = (0..len).map(|k| get_k(it, &o, k)).collect();
    let sorted = sorted_values(it, vals, &cmpf)?;
    for (k, x) in sorted.iter().enumerate() {
        ta_set_elem(it, &o, k as f64, x)?;
    }
    Ok(Value::Obj(o))
}

fn ta_subarray(it: &mut Interp, c: &Call) -> Res {
    let (o, v) = require_ta(it, &c.this)?;
    let src_len = v.len0();
    let b = rel(it, &c.arg(0), src_len, 0)?;
    let s = v.kind.size();
    let begin_byte = v.offset + b * s;
    let args = if v.len.is_none() && c.arg(1).is_undefined() {
        vec![Value::Obj(v.buffer.clone()), Value::Num(begin_byte as f64)]
    } else {
        let e = rel(it, &c.arg(1), src_len, src_len)?;
        let n = e.saturating_sub(b);
        vec![Value::Obj(v.buffer.clone()), Value::Num(begin_byte as f64), Value::Num(n as f64)]
    };
    let (a, _) = ta_species_create(it, &o, v.kind, &args)?;
    Ok(Value::Obj(a))
}

fn ta_to_locale(it: &mut Interp, c: &Call) -> Res {
    let (o, _, len) = validate(it, &c.this)?;
    let mut out = String::new();
    for k in 0..len {
        if k > 0 {
            out.push(',');
        }
        let x = get_k(it, &o, k);
        if !x.is_nullish() {
            let f = it.get_v(&x, &Key::str("toLocaleString"))?;
            let r = it.call(&f, x, &[])?;
            out.push_str(&it.to_str(&r)?);
        }
    }
    Ok(Value::string(out))
}

fn ta_to_reversed(it: &mut Interp, c: &Call) -> Res {
    let (o, v, len) = validate(it, &c.this)?;
    let (a, _) = ta_create_same_type(it, v.kind, len)?;
    for k in 0..len {
        let x = get_k(it, &o, len - 1 - k);
        ta_set_elem(it, &a, k as f64, &x)?;
    }
    Ok(Value::Obj(a))
}

fn ta_to_sorted(it: &mut Interp, c: &Call) -> Res {
    let cmpf = c.arg(0);
    if !cmpf.is_undefined() {
        check_callable(it, &cmpf)?;
    }
    let (o, v, len) = validate(it, &c.this)?;
    let (a, _) = ta_create_same_type(it, v.kind, len)?;
    let vals: Vec<Value> = (0..len).map(|k| get_k(it, &o, k)).collect();
    let sorted = sorted_values(it, vals, &cmpf)?;
    for (k, x) in sorted.iter().enumerate() {
        ta_set_elem(it, &a, k as f64, x)?;
    }
    Ok(Value::Obj(a))
}

fn ta_with(it: &mut Interp, c: &Call) -> Res {
    let (o, v, len) = validate(it, &c.this)?;
    let r = to_int_inf(it, &c.arg(0))?;
    let idx = if r >= 0.0 { r + 0.0 } else { len as f64 + r };
    let e = to_elem(it, v.kind, &c.arg(1))?;
    let cur = view_of(&o).expect("view");
    if valid_index(&cur, idx).is_none() {
        return Err(it.error_ctl("RangeError", "Invalid typed array index"));
    }
    let idx = idx as usize;
    let (a, av) = ta_create_same_type(it, v.kind, len)?;
    for k in 0..len {
        if k == idx {
            av.put(k, e);
        } else {
            let x = get_k(it, &o, k);
            ta_set_elem(it, &a, k as f64, &x)?;
        }
    }
    Ok(Value::Obj(a))
}

fn ta_at(it: &mut Interp, c: &Call) -> Res {
    let (o, _, len) = validate(it, &c.this)?;
    let r = to_int_inf(it, &c.arg(0))?;
    let k = if r >= 0.0 { r } else { len as f64 + r };
    if k < 0.0 || k >= len as f64 {
        return Ok(Value::Undefined);
    }
    Ok(get_k(it, &o, k as usize))
}

fn ta_from(it: &mut Interp, c: &Call) -> Res {
    let ctor = c.this.clone();
    if !is_constructor(&ctor) {
        return it.type_error("TypedArray.from: this is not a constructor");
    }
    let mapfn = c.arg(1);
    let mapping = !mapfn.is_undefined();
    if mapping {
        check_callable(it, &mapfn)?;
    }
    let src = c.arg(0);
    let iter_key = Key::Y(it.wk().iterator.0.id);
    let (vals, array_like) = match get_method(it, &src, &iter_key)? {
        Some(m) => (iterate_method(it, &src, &m)?, None),
        None => {
            let o = Value::Obj(it.to_object(&src)?);
            let n = length_of_array_like(it, &o)?;
            (Vec::with_capacity(n.min(1 << 20)), Some((o, n)))
        }
    };
    let len = array_like.as_ref().map_or(vals.len(), |a| a.1);
    let (target, _) = ta_create(it, &ctor, &[Value::Num(len as f64)])?;
    for k in 0..len {
        let kv = match &array_like {
            Some((o, _)) => it.get_v(o, &Key::S(Rc::from(k.to_string())))?,
            None => vals[k].clone(),
        };
        let m = if mapping { it.call(&mapfn, c.arg(2), &[kv, Value::Num(k as f64)])? } else { kv };
        it.set_obj(&target, Key::S(Rc::from(k.to_string())), m, &Value::Obj(target.clone()))?;
    }
    Ok(Value::Obj(target))
}

fn ta_of(it: &mut Interp, c: &Call) -> Res {
    let ctor = c.this.clone();
    if !is_constructor(&ctor) {
        return it.type_error("TypedArray.of: this is not a constructor");
    }
    let (target, _) = ta_create(it, &ctor, &[Value::Num(c.args.len() as f64)])?;
    for (k, v) in c.args.iter().enumerate() {
        it.set_obj(&target, Key::S(Rc::from(k.to_string())), v.clone(), &Value::Obj(target.clone()))?;
    }
    Ok(Value::Obj(target))
}

// ---------------------------------------------------------------------------
// ArrayBuffer / SharedArrayBuffer
// ---------------------------------------------------------------------------

fn this_buffer(it: &mut Interp, c: &Call, shared: bool) -> Res<Bytes> {
    if let Some(b) = c.this.as_obj().and_then(buffer_bytes) {
        if b.borrow().shared == shared {
            return Ok(b);
        }
    }
    Err(it.error_ctl("TypeError", if shared { "this is not a SharedArrayBuffer" } else { "this is not an ArrayBuffer" }))
}

fn buffer_ctor(it: &mut Interp, c: &Call, shared: bool) -> Res {
    let name = if shared { "SharedArrayBuffer" } else { "ArrayBuffer" };
    if c.new_target.is_none() {
        return it.type_error(&format!("Constructor {name} requires 'new'"));
    }
    let n = to_index(it, &c.arg(0))?;
    let max = match c.arg(1) {
        Value::Obj(opts) => {
            let m = it.get_obj(&opts, &Key::str("maxByteLength"), &c.arg(1))?;
            if m.is_undefined() { None } else { Some(to_index(it, &m)?) }
        }
        _ => None,
    };
    if max.is_some_and(|m| n > m) {
        return Err(it.error_ctl("RangeError", "byteLength exceeds maxByteLength"));
    }
    let default = intrinsic(it, name);
    let proto = it.proto_from_call(c, &default)?;
    Ok(Value::Obj(alloc_buffer(it, proto, n, max, shared)?))
}

fn buffer_slice(it: &mut Interp, c: &Call, shared: bool) -> Res {
    let bytes = this_buffer(it, c, shared)?;
    if bytes.borrow().detached {
        return it.type_error("Cannot slice a detached ArrayBuffer");
    }
    let len = bytes.borrow().data.len();
    let first = rel(it, &c.arg(0), len, 0)?;
    let fin = rel(it, &c.arg(1), len, len)?;
    let new_len = fin.saturating_sub(first);
    let o = c.this.as_obj().expect("buffer").clone();
    let default = intrinsic(it, if shared { "ctor:SharedArrayBuffer" } else { "ctor:ArrayBuffer" });
    let ctor = species_constructor(it, &o, &default)?;
    let new = it.construct(&ctor, &[Value::Num(new_len as f64)], None)?;
    let Some(nb) = new.as_obj().and_then(buffer_bytes) else { return it.type_error("species constructor did not return an ArrayBuffer") };
    if nb.borrow().shared != shared {
        return it.type_error("species constructor returned the wrong kind of buffer");
    }
    if nb.borrow().detached {
        return it.type_error("species constructor returned a detached ArrayBuffer");
    }
    if new.as_obj().is_some_and(|n| n.ptr_eq(&o)) {
        return it.type_error("species constructor returned the same ArrayBuffer");
    }
    if nb.borrow().data.len() < new_len {
        return it.type_error("species constructor returned a too small ArrayBuffer");
    }
    if bytes.borrow().detached {
        return it.type_error("ArrayBuffer was detached");
    }
    let cur = bytes.borrow().data.len();
    if first < cur {
        let count = new_len.min(cur - first);
        let src = bytes.borrow().data[first..first + count].to_vec();
        nb.borrow_mut().data[..count].copy_from_slice(&src);
    }
    Ok(new)
}

fn buffer_transfer(it: &mut Interp, c: &Call, preserve: bool) -> Res {
    let bytes = this_buffer(it, c, false)?;
    let n = if c.arg(0).is_undefined() { bytes.borrow().data.len() } else { to_index(it, &c.arg(0))? };
    if bytes.borrow().detached {
        return it.type_error("Cannot transfer a detached ArrayBuffer");
    }
    let max = if preserve { bytes.borrow().max } else { None };
    if max.is_some_and(|m| n > m) {
        return Err(it.error_ctl("RangeError", "new length exceeds maxByteLength"));
    }
    let proto = intrinsic(it, "ArrayBuffer");
    let new = alloc_buffer(it, proto, n, max, false)?;
    let nb = buffer_bytes(&new).expect("buffer");
    {
        let mut old = bytes.borrow_mut();
        let k = n.min(old.data.len());
        nb.borrow_mut().data[..k].copy_from_slice(&old.data[..k]);
        old.data = Vec::new();
        old.detached = true;
    }
    Ok(Value::Obj(new))
}

fn setup_buffers(it: &mut Interp) {
    let op = it.protos().object.clone();
    let tag = it.wk().to_string_tag.clone();
    let species = it.wk().species.clone();
    let species_getter = it.new_native("get [Symbol.species]", 0, |_, c| Ok(c.this.clone()));
    for shared in [false, true] {
        let name: &'static str = if shared { "SharedArrayBuffer" } else { "ArrayBuffer" };
        let p = it.alloc(Object::new(Some(op.clone()), Class::Plain));
        let f: NativeFn = if shared { |it, c| buffer_ctor(it, c, true) } else { |it, c| buffer_ctor(it, c, false) };
        let ctor = it.make_ctor(name, 1, f, &p);
        it.define_accessor_part(&ctor, Key::Y(species.0.id), Some(species_getter.clone()), true, CONFIGURABLE);
        it.define_data(&p, Key::Y(tag.0.id), Value::str(name), CONFIGURABLE);
        if shared {
            it.def_getter(&p, "byteLength", |it, c| Ok(Value::Num(this_buffer(it, c, true)?.borrow().data.len() as f64)));
            it.def_getter(&p, "growable", |it, c| Ok(Value::Bool(this_buffer(it, c, true)?.borrow().max.is_some())));
            it.def_getter(&p, "maxByteLength", |it, c| {
                let b = this_buffer(it, c, true)?;
                let b = b.borrow();
                Ok(Value::Num(b.max.unwrap_or(b.data.len()) as f64))
            });
            it.def_method(&p, "grow", 1, |it, c| {
                let b = this_buffer(it, c, true)?;
                if b.borrow().max.is_none() {
                    return it.type_error("SharedArrayBuffer is not growable");
                }
                let n = to_index(it, &c.arg(0))?;
                let (cur, max) = (b.borrow().data.len(), b.borrow().max.unwrap_or(0));
                if n > max || n < cur {
                    return Err(it.error_ctl("RangeError", "Invalid length for SharedArrayBuffer.prototype.grow"));
                }
                b.borrow_mut().data.resize(n, 0);
                Ok(Value::Undefined)
            });
            it.def_method(&p, "slice", 2, |it, c| buffer_slice(it, c, true));
        } else {
            it.def_method(&ctor, "isView", 1, |_, c| Ok(Value::Bool(matches!(c.arg(0), Value::Obj(o) if matches!(o.borrow().class, Class::Typed(_) | Class::DataView(_))))));
            it.def_getter(&p, "byteLength", |it, c| Ok(Value::Num(this_buffer(it, c, false)?.borrow().data.len() as f64)));
            it.def_getter(&p, "resizable", |it, c| Ok(Value::Bool(this_buffer(it, c, false)?.borrow().max.is_some())));
            it.def_getter(&p, "detached", |it, c| Ok(Value::Bool(this_buffer(it, c, false)?.borrow().detached)));
            it.def_getter(&p, "maxByteLength", |it, c| {
                let b = this_buffer(it, c, false)?;
                let b = b.borrow();
                Ok(Value::Num(if b.detached { 0 } else { b.max.unwrap_or(b.data.len()) } as f64))
            });
            it.def_method(&p, "resize", 1, |it, c| {
                let b = this_buffer(it, c, false)?;
                if b.borrow().max.is_none() {
                    return it.type_error("ArrayBuffer is not resizable");
                }
                let n = to_index(it, &c.arg(0))?;
                if b.borrow().detached {
                    return it.type_error("Cannot resize a detached ArrayBuffer");
                }
                if n > b.borrow().max.unwrap_or(0) {
                    return Err(it.error_ctl("RangeError", "Invalid length for ArrayBuffer.prototype.resize"));
                }
                b.borrow_mut().data.resize(n, 0);
                Ok(Value::Undefined)
            });
            it.def_method(&p, "slice", 2, |it, c| buffer_slice(it, c, false));
            it.def_method(&p, "transfer", 0, |it, c| buffer_transfer(it, c, true));
            it.def_method(&p, "transferToFixedLength", 0, |it, c| buffer_transfer(it, c, false));
        }
        let pr = it.protos.as_mut().expect("realm");
        pr.extra.insert(name, p);
        pr.extra.insert(if shared { "ctor:SharedArrayBuffer" } else { "ctor:ArrayBuffer" }, ctor);
    }
}

// ---------------------------------------------------------------------------
// DataView
// ---------------------------------------------------------------------------

fn data_view_ctor(it: &mut Interp, c: &Call) -> Res {
    if c.new_target.is_none() {
        return it.type_error("Constructor DataView requires 'new'");
    }
    let buf = c.arg(0);
    let Some(bytes) = buf.as_obj().and_then(buffer_bytes) else { return it.type_error("First argument to DataView constructor must be an ArrayBuffer") };
    let off = to_index(it, &c.arg(1))?;
    if bytes.borrow().detached {
        return it.type_error("Cannot construct a DataView on a detached ArrayBuffer");
    }
    let (total, fixed) = (bytes.borrow().data.len(), bytes.borrow().max.is_none());
    if off > total {
        return Err(it.error_ctl("RangeError", "Start offset is outside the bounds of the buffer"));
    }
    let len = if c.arg(2).is_undefined() {
        if fixed { Some(total - off) } else { None }
    } else {
        let n = to_index(it, &c.arg(2))?;
        if off.checked_add(n).is_none_or(|e| e > total) {
            return Err(it.error_ctl("RangeError", "Invalid DataView length"));
        }
        Some(n)
    };
    let default_proto = intrinsic(it, "DataView");
    let proto = it.proto_from_call(c, &default_proto)?;
    if bytes.borrow().detached {
        return it.type_error("Cannot construct a DataView on a detached ArrayBuffer");
    }
    let total = bytes.borrow().data.len();
    if off > total || len.is_some_and(|n| off + n > total) {
        return Err(it.error_ctl("RangeError", "Invalid DataView length"));
    }
    let v = View { bytes, buffer: buf.as_obj().expect("buffer").clone(), kind: TaKind::U8, offset: off, len };
    Ok(Value::Obj(it.alloc(Object::new(Some(proto), Class::DataView(alloc::boxed::Box::new(v))))))
}

fn this_dv(it: &mut Interp, c: &Call) -> Res<View> {
    match c.this.as_obj().and_then(dataview_of) {
        Some(v) => Ok(v),
        None => Err(it.error_ctl("TypeError", "this is not a DataView")),
    }
}

/// DataView get/set: `kind` element at byte `pos`, honouring `littleEndian`.
fn dv_access(it: &mut Interp, c: &Call, kind: TaKind, set: bool) -> Res {
    let view = this_dv(it, c)?;
    let pos = to_index(it, &c.arg(0))?;
    let size = kind.size();
    let (little, e) = if set {
        let e = to_elem(it, kind, &c.arg(1))?;
        (c.arg(2).truthy(), Some(e))
    } else {
        (c.arg(1).truthy(), None)
    };
    let Some(vlen) = view.length() else { return it.type_error("DataView is detached or out of bounds") };
    if pos.checked_add(size).is_none_or(|e| e > vlen) {
        return Err(it.error_ctl("RangeError", "Offset is outside the bounds of the DataView"));
    }
    let at = view.offset + pos;
    if let Some(e) = e {
        let mut tmp = [0u8; 8];
        kind.write_elem(&mut tmp, e);
        if !little {
            tmp[..size].reverse();
        }
        view.bytes.borrow_mut().data[at..at + size].copy_from_slice(&tmp[..size]);
        Ok(Value::Undefined)
    } else {
        let mut tmp = [0u8; 8];
        tmp[..size].copy_from_slice(&view.bytes.borrow().data[at..at + size]);
        if !little {
            tmp[..size].reverse();
        }
        Ok(kind.read_value(&tmp))
    }
}

fn setup_dataview(it: &mut Interp) {
    let op = it.protos().object.clone();
    let tag = it.wk().to_string_tag.clone();
    let dvp = it.alloc(Object::new(Some(op), Class::Plain));
    it.make_ctor("DataView", 1, data_view_ctor, &dvp);
    it.def_getter(&dvp, "buffer", |it, c| Ok(Value::Obj(this_dv(it, c)?.buffer)));
    it.def_getter(&dvp, "byteOffset", |it, c| {
        let v = this_dv(it, c)?;
        Ok(Value::Num(if v.is_oob() { 0 } else { v.offset } as f64))
    });
    it.def_getter(&dvp, "byteLength", |it, c| Ok(Value::Num(this_dv(it, c)?.len0() as f64)));
    macro_rules! dv {
        ($get:literal, $set:literal, $k:expr) => {
            it.def_method(&dvp, $get, 1, |it, c| dv_access(it, c, $k, false));
            it.def_method(&dvp, $set, 2, |it, c| dv_access(it, c, $k, true));
        };
    }
    dv!("getInt8", "setInt8", TaKind::I8);
    dv!("getUint8", "setUint8", TaKind::U8);
    dv!("getInt16", "setInt16", TaKind::I16);
    dv!("getUint16", "setUint16", TaKind::U16);
    dv!("getInt32", "setInt32", TaKind::I32);
    dv!("getUint32", "setUint32", TaKind::U32);
    dv!("getFloat16", "setFloat16", TaKind::F16);
    dv!("getFloat32", "setFloat32", TaKind::F32);
    dv!("getFloat64", "setFloat64", TaKind::F64);
    dv!("getBigInt64", "setBigInt64", TaKind::BI64);
    dv!("getBigUint64", "setBigUint64", TaKind::BU64);
    it.define_data(&dvp, Key::Y(tag.0.id), Value::str("DataView"), CONFIGURABLE);
    it.protos.as_mut().expect("realm").extra.insert("DataView", dvp);
}

// ---------------------------------------------------------------------------
// Atomics
// ---------------------------------------------------------------------------

/// ValidateIntegerTypedArray + ValidateAtomicAccess: (array, view, element index).
fn atomic_target(it: &mut Interp, ta: &Value, index: &Value, waitable: bool) -> Res<(Obj, View, usize)> {
    let (o, v, len) = validate(it, ta)?;
    let ok = if waitable {
        matches!(v.kind, TaKind::I32 | TaKind::BI64)
    } else {
        !v.kind.is_float() && v.kind != TaKind::U8C
    };
    if !ok {
        return it.type_error("Atomics operation on an unsupported typed array type");
    }
    let i = to_index(it, index)?;
    if i >= len {
        return Err(it.error_ctl("RangeError", "Atomics access index out of range"));
    }
    Ok((o, v, i))
}

fn atomic_value(it: &mut Interp, kind: TaKind, v: &Value) -> Res<Elem> {
    if kind.is_big() {
        let b = crate::js::builtins::number::to_bigint_strict(it, v)?;
        Ok(Elem::B(b.to_u64_wrapping()))
    } else {
        Ok(Elem::N(to_int_inf(it, v)?))
    }
}

fn revalidate(it: &mut Interp, o: &Obj, i: usize) -> Res<View> {
    let v = view_of(o).expect("view");
    match v.length() {
        None => it.type_error("typed array is detached or out of bounds"),
        Some(n) if i >= n => Err(it.error_ctl("RangeError", "Atomics access index out of range")),
        Some(_) => Ok(v),
    }
}

/// Element bits, sign-extended for signed kinds, for integer arithmetic.
fn bits_of(kind: TaKind, e: Elem) -> u64 {
    match e {
        Elem::B(b) => b,
        Elem::N(n) => {
            let mut tmp = [0u8; 8];
            kind.write(&mut tmp, n);
            u64::from_le_bytes(tmp)
        }
    }
}

fn atomic_rmw(it: &mut Interp, c: &Call, op: fn(u64, u64) -> u64) -> Res {
    let (o, v, i) = atomic_target(it, &c.arg(0), &c.arg(1), false)?;
    let val = atomic_value(it, v.kind, &c.arg(2))?;
    let v = revalidate(it, &o, i)?;
    let old = v.get_elem(i).expect("element");
    let size = v.kind.size();
    let mask = if size == 8 { u64::MAX } else { (1u64 << (size * 8)) - 1 };
    let r = op(bits_of(v.kind, old), bits_of(v.kind, val)) & mask;
    let mut tmp = [0u8; 8];
    tmp.copy_from_slice(&r.to_le_bytes());
    let at = v.offset + i * size;
    v.bytes.borrow_mut().data[at..at + size].copy_from_slice(&tmp[..size]);
    Ok(elem_value(v.kind, old))
}

fn setup_atomics(it: &mut Interp) {
    let op = it.protos().object.clone();
    let a = it.alloc(Object::new(Some(op), Class::Plain));
    let g = it.global.clone();
    it.define_data(&g, Key::str("Atomics"), Value::Obj(a.clone()), HIDDEN);
    let tag = it.wk().to_string_tag.clone();
    it.define_data(&a, Key::Y(tag.0.id), Value::str("Atomics"), CONFIGURABLE);
    it.def_method(&a, "add", 3, |it, c| atomic_rmw(it, c, |a, b| a.wrapping_add(b)));
    it.def_method(&a, "sub", 3, |it, c| atomic_rmw(it, c, |a, b| a.wrapping_sub(b)));
    it.def_method(&a, "and", 3, |it, c| atomic_rmw(it, c, |a, b| a & b));
    it.def_method(&a, "or", 3, |it, c| atomic_rmw(it, c, |a, b| a | b));
    it.def_method(&a, "xor", 3, |it, c| atomic_rmw(it, c, |a, b| a ^ b));
    it.def_method(&a, "exchange", 3, |it, c| atomic_rmw(it, c, |_, b| b));
    it.def_method(&a, "compareExchange", 4, |it, c| {
        let (o, v, i) = atomic_target(it, &c.arg(0), &c.arg(1), false)?;
        let expected = atomic_value(it, v.kind, &c.arg(2))?;
        let replacement = atomic_value(it, v.kind, &c.arg(3))?;
        let v = revalidate(it, &o, i)?;
        let old = v.get_elem(i).expect("element");
        let size = v.kind.size();
        let mask = if size == 8 { u64::MAX } else { (1u64 << (size * 8)) - 1 };
        if bits_of(v.kind, old) & mask == bits_of(v.kind, expected) & mask {
            v.put(i, replacement);
        }
        Ok(elem_value(v.kind, old))
    });
    it.def_method(&a, "load", 2, |it, c| {
        let (o, _, i) = atomic_target(it, &c.arg(0), &c.arg(1), false)?;
        let v = revalidate(it, &o, i)?;
        Ok(v.get_value(i).unwrap_or(Value::Undefined))
    });
    it.def_method(&a, "store", 3, |it, c| {
        let (o, v, i) = atomic_target(it, &c.arg(0), &c.arg(1), false)?;
        let val = atomic_value(it, v.kind, &c.arg(2))?;
        let v = revalidate(it, &o, i)?;
        v.put(i, val);
        Ok(match val {
            Elem::N(n) => Value::Num(if n == 0.0 { 0.0 } else { n }),
            Elem::B(_) => {
                let b = crate::js::builtins::number::to_bigint_strict(it, &c.arg(2))?;
                Value::BigInt(Rc::new(b))
            }
        })
    });
    it.def_method(&a, "isLockFree", 1, |it, c| {
        let n = to_int_inf(it, &c.arg(0))?;
        Ok(Value::Bool(n == 1.0 || n == 2.0 || n == 4.0 || n == 8.0))
    });
    it.def_method(&a, "pause", 0, |it, c| {
        let n = c.arg(0);
        if !n.is_undefined() && !matches!(n, Value::Num(x) if x.is_finite() && crate::math::floor(x) == x) {
            return it.type_error("Atomics.pause argument must be an integral Number");
        }
        Ok(Value::Undefined)
    });
    it.def_method(&a, "wait", 4, |it, c| atomics_wait(it, c, false));
    it.def_method(&a, "waitAsync", 4, |it, c| atomics_wait(it, c, true));
    it.def_method(&a, "notify", 3, |it, c| {
        let (o, v, i) = atomic_target(it, &c.arg(0), &c.arg(1), true)?;
        let count = if c.arg(2).is_undefined() { f64::INFINITY } else { to_int_inf(it, &c.arg(2))?.max(0.0) };
        let _ = o;
        if !v.bytes.borrow().shared {
            return Ok(Value::Num(0.0));
        }
        let byte = v.offset + i * v.kind.size();
        let list = it.get_v(&Value::Obj(it.global.clone()), &Key::str("__atomicsWaiters"))?;
        let Value::Obj(lo) = &list else { return Ok(Value::Num(0.0)) };
        let entries = match &lo.borrow().class {
            Class::Array(a) => a.clone(),
            _ => Vec::new(),
        };
        let mut keep = Vec::new();
        let mut woken = 0.0;
        for e in entries {
            let hit = match &e {
                Value::Obj(eo) => match &eo.borrow().class {
                    Class::Array(x) => {
                        matches!(&x[0], Value::Obj(b) if buffer_bytes(b).is_some_and(|bb| Rc::ptr_eq(&bb, &v.bytes))) && matches!(x[1], Value::Num(n) if n as usize == byte)
                    }
                    _ => false,
                },
                _ => false,
            };
            if hit && woken < count {
                woken += 1.0;
                let resolve = match &e {
                    Value::Obj(eo) => match &eo.borrow().class {
                        Class::Array(x) => x[2].clone(),
                        _ => Value::Undefined,
                    },
                    _ => Value::Undefined,
                };
                it.call(&resolve, Value::Undefined, &[Value::str("ok")])?;
            } else {
                keep.push(e);
            }
        }
        if let Class::Array(a) = &mut lo.borrow_mut().class {
            *a = keep;
        }
        Ok(Value::Num(woken))
    });
}

fn atomics_wait(it: &mut Interp, c: &Call, is_async: bool) -> Res {
    let (_, v, i) = atomic_target(it, &c.arg(0), &c.arg(1), true)?;
    if !v.bytes.borrow().shared {
        return it.type_error("Atomics.wait requires a shared typed array");
    }
    let val = if v.kind.is_big() {
        let b = crate::js::builtins::number::to_bigint_strict(it, &c.arg(2))?;
        Elem::B(b.to_u64_wrapping())
    } else {
        Elem::N(to_int32(it.to_number(&c.arg(2))?) as f64)
    };
    let q = it.to_number(&c.arg(3))?;
    let t = if q.is_nan() { f64::INFINITY } else { q.max(0.0) };
    let cur = v.get_elem(i).expect("element");
    let equal = bits_of(v.kind, cur) == bits_of(v.kind, val);
    let result = |it: &mut Interp, async_: bool, value: Value| -> Value {
        let o = it.new_object();
        it.define_data(&o, Key::str("async"), Value::Bool(async_), ALL);
        it.define_data(&o, Key::str("value"), value, ALL);
        Value::Obj(o)
    };
    if !is_async {
        // a single agent cannot be woken: an equal value always times out
        return Ok(Value::str(if equal { "timed-out" } else { "not-equal" }));
    }
    if !equal {
        return Ok(result(it, false, Value::str("not-equal")));
    }
    if t == 0.0 {
        return Ok(result(it, false, Value::str("timed-out")));
    }
    let p = it.new_promise();
    let (resolve, _) = it.resolving_functions(&p);
    let g = Value::Obj(it.global.clone());
    let mut list = it.get_v(&g, &Key::str("__atomicsWaiters"))?;
    if !matches!(list, Value::Obj(_)) {
        list = it.new_array(Vec::new());
        it.define_data(&it.global.clone(), Key::str("__atomicsWaiters"), list.clone(), 0);
    }
    let entry = it.new_array(vec![Value::Obj(v.buffer.clone()), Value::Num((v.offset + i * v.kind.size()) as f64), resolve.clone()]);
    if let Value::Obj(lo) = &list {
        if let Class::Array(a) = &mut lo.borrow_mut().class {
            a.push(entry);
        }
    }
    if t.is_finite() {
        let st = it.get_v(&g, &Key::str("setTimeout"))?;
        if matches!(&st, Value::Obj(o) if o.is_callable()) {
            it.call(&st, Value::Undefined, &[resolve, Value::Num(t), Value::str("timed-out")])?;
        }
    }
    Ok(result(it, true, Value::Obj(p)))
}

// ---------------------------------------------------------------------------
// setup
// ---------------------------------------------------------------------------

pub fn setup(it: &mut Interp) {
    setup_buffers(it);
    let op = it.protos().object.clone();
    let tag = it.wk().to_string_tag.clone();
    let species = it.wk().species.clone();

    // %TypedArray%
    let tap = it.alloc(Object::new(Some(op.clone()), Class::Plain));
    let ta = it.new_native_data("TypedArray", 0, |it, _| it.type_error("Abstract class TypedArray not directly constructable"), Value::Undefined, true);
    it.define_data(&ta, it.names.prototype.clone(), Value::Obj(tap.clone()), 0);
    it.define_data(&tap, it.names.constructor.clone(), Value::Obj(ta.clone()), HIDDEN);
    let species_getter = it.new_native("get [Symbol.species]", 0, |_, c| Ok(c.this.clone()));
    it.define_accessor_part(&ta, Key::Y(species.0.id), Some(species_getter), true, CONFIGURABLE);
    it.def_method(&ta, "from", 1, ta_from);
    it.def_method(&ta, "of", 0, ta_of);

    it.def_getter(&tap, "buffer", |it, c| Ok(Value::Obj(require_ta(it, &c.this)?.1.buffer)));
    it.def_getter(&tap, "byteOffset", |it, c| {
        let (_, v) = require_ta(it, &c.this)?;
        Ok(Value::Num(if v.is_oob() { 0 } else { v.offset } as f64))
    });
    it.def_getter(&tap, "length", |it, c| Ok(Value::Num(require_ta(it, &c.this)?.1.len0() as f64)));
    it.def_getter(&tap, "byteLength", |it, c| Ok(Value::Num(require_ta(it, &c.this)?.1.byte_len() as f64)));
    it.def_method(&tap, "at", 1, ta_at);
    it.def_method(&tap, "copyWithin", 2, ta_copy_within);
    it.def_method(&tap, "entries", 0, |it, c| ta_iter(it, c, 2));
    it.def_method(&tap, "keys", 0, |it, c| ta_iter(it, c, 0));
    let values = it.new_native("values", 0, |it, c| ta_iter(it, c, 1));
    it.define_data(&tap, Key::str("values"), Value::Obj(values.clone()), HIDDEN);
    let itsym = it.wk().iterator.clone();
    it.define_data(&tap, Key::Y(itsym.0.id), Value::Obj(values), HIDDEN);
    it.def_method(&tap, "every", 1, |it, c| ta_scan(it, c, 0));
    it.def_method(&tap, "some", 1, |it, c| ta_scan(it, c, 1));
    it.def_method(&tap, "find", 1, |it, c| ta_scan(it, c, 2));
    it.def_method(&tap, "findIndex", 1, |it, c| ta_scan(it, c, 3));
    it.def_method(&tap, "findLast", 1, |it, c| ta_scan(it, c, 4));
    it.def_method(&tap, "findLastIndex", 1, |it, c| ta_scan(it, c, 5));
    it.def_method(&tap, "forEach", 1, |it, c| ta_scan(it, c, 6));
    it.def_method(&tap, "fill", 1, ta_fill);
    it.def_method(&tap, "filter", 1, ta_filter);
    it.def_method(&tap, "includes", 1, |it, c| ta_includes(it, c, 0));
    it.def_method(&tap, "indexOf", 1, |it, c| ta_includes(it, c, 1));
    it.def_method(&tap, "lastIndexOf", 1, |it, c| ta_includes(it, c, 2));
    it.def_method(&tap, "join", 1, ta_join);
    it.def_method(&tap, "map", 1, ta_map);
    it.def_method(&tap, "reduce", 1, |it, c| ta_reduce(it, c, false));
    it.def_method(&tap, "reduceRight", 1, |it, c| ta_reduce(it, c, true));
    it.def_method(&tap, "reverse", 0, ta_reverse);
    it.def_method(&tap, "set", 1, ta_set);
    it.def_method(&tap, "slice", 2, ta_slice);
    it.def_method(&tap, "sort", 1, ta_sort);
    it.def_method(&tap, "subarray", 2, ta_subarray);
    it.def_method(&tap, "toLocaleString", 0, ta_to_locale);
    it.def_method(&tap, "toReversed", 0, ta_to_reversed);
    it.def_method(&tap, "toSorted", 1, ta_to_sorted);
    it.def_method(&tap, "with", 2, ta_with);
    let ap = it.protos().array.clone();
    let ts = it.get_obj(&ap, &Key::str("toString"), &Value::Obj(ap.clone())).unwrap_or(Value::Undefined);
    it.define_data(&tap, Key::str("toString"), ts, HIDDEN);
    let ta_tag = it.new_native("get [Symbol.toStringTag]", 0, |_, c| {
        Ok(match &c.this {
            Value::Obj(o) => match &o.borrow().class {
                Class::Typed(v) => Value::str(v.kind.name()),
                _ => Value::Undefined,
            },
            _ => Value::Undefined,
        })
    });
    it.define_accessor_part(&tap, Key::Y(tag.0.id), Some(ta_tag), true, CONFIGURABLE);
    it.protos.as_mut().expect("realm").extra.insert("TypedArray", tap.clone());
    it.protos.as_mut().expect("realm").extra.insert("ctor:TypedArray", ta.clone());

    let g = it.global.clone();
    for (idx, (name, kind)) in KINDS.iter().enumerate() {
        let proto = it.alloc(Object::new(Some(tap.clone()), Class::Plain));
        let size = Value::Num(kind.size() as f64);
        it.define_data(&proto, Key::str("BYTES_PER_ELEMENT"), size.clone(), 0);
        let ctor = it.new_native_data(name, 3, typed_ctor, Value::Num(idx as f64), true);
        ctor.borrow_mut().proto = Some(ta.clone());
        it.define_data(&ctor, it.names.prototype.clone(), Value::Obj(proto.clone()), 0);
        it.define_data(&proto, it.names.constructor.clone(), Value::Obj(ctor.clone()), HIDDEN);
        it.define_data(&g, Key::str(name), Value::Obj(ctor.clone()), HIDDEN);
        it.define_data(&ctor, Key::str("BYTES_PER_ELEMENT"), size, 0);
        let pr = it.protos.as_mut().expect("realm");
        pr.extra.insert(name, proto);
        pr.extra.insert(CTOR_KEYS[idx], ctor);
    }

    // native UTF-8 bridges used by TextEncoder/TextDecoder in the prelude
    let enc = it.new_native("__utf8Encode", 1, |it, c| {
        let s = it.to_str(&c.arg(0))?;
        // JS strings may hold lone surrogates; Rust strings here are already valid UTF-8
        Ok(it.new_uint8_array(s.as_bytes().to_vec()))
    });
    it.define_data(&g, Key::str("__utf8Encode"), Value::Obj(enc), HIDDEN);
    let dec = it.new_native("__utf8Decode", 2, |it, c| {
        let Some(bytes) = it.buffer_source_bytes(&c.arg(0)) else { return Ok(Value::str("")) };
        let bytes = if bytes.starts_with(&[0xef, 0xbb, 0xbf]) { &bytes[3..] } else { &bytes[..] };
        if c.arg(1).truthy() && core::str::from_utf8(bytes).is_err() {
            return it.type_error("The encoded data was not valid for encoding utf-8");
        }
        Ok(Value::string(String::from_utf8_lossy(bytes).into_owned()))
    });
    it.define_data(&g, Key::str("__utf8Decode"), Value::Obj(dec), HIDDEN);

    setup_dataview(it);
    setup_atomics(it);
}

/// Text of a typed array element key for diagnostics.
pub fn describe_kind(k: TaKind) -> String {
    String::from(k.name())
}
