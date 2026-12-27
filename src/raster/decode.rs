//! Built-in image decoders: PNG (with inflate) and GIF (first frame). Other formats come from the
//! host through [`super::ImageSource`]. Output is premultiplied `0xAARRGGBB`.
use alloc::vec::Vec;

/// A decoded raster image (premultiplied ARGB).
#[derive(Clone, Debug)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

pub fn premultiply(r: u8, g: u8, b: u8, a: u8) -> u32 {
    if a == 255 {
        return 0xff00_0000 | (r as u32) << 16 | (g as u32) << 8 | b as u32;
    }
    let m = |c: u8| ((c as u32 * a as u32 + 127) / 255) as u32;
    (a as u32) << 24 | m(r) << 16 | m(g) << 8 | m(b)
}

/// Decode PNG or GIF bytes.
pub fn decode(bytes: &[u8]) -> Option<Image> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        png(bytes)
    } else if bytes.starts_with(b"GIF8") {
        gif(bytes)
    } else {
        None
    }
}

// ------------------------------------------------------------------------------------------ inflate

struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
    bit: u32,
    nbits: u32,
}

impl Bits<'_> {
    fn need(&mut self, n: u32) -> Option<()> {
        while self.nbits < n {
            let b = *self.d.get(self.pos)?;
            self.pos += 1;
            self.bit |= (b as u32) << self.nbits;
            self.nbits += 8;
        }
        Some(())
    }
    fn get(&mut self, n: u32) -> Option<u32> {
        if n == 0 {
            return Some(0);
        }
        self.need(n)?;
        let v = self.bit & ((1u32 << n) - 1);
        self.bit >>= n;
        self.nbits -= n;
        Some(v)
    }
    fn align(&mut self) {
        let r = self.nbits % 8;
        self.bit >>= r;
        self.nbits -= r;
    }
}

struct Huff {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Huff {
    fn new(lengths: &[u8]) -> Huff {
        let mut counts = [0u16; 16];
        for &l in lengths {
            counts[l as usize] += 1;
        }
        counts[0] = 0;
        let mut offs = [0u16; 16];
        for i in 1..16 {
            offs[i] = offs[i - 1] + counts[i - 1];
        }
        let mut symbols = alloc::vec![0u16; lengths.len()];
        for (s, &l) in lengths.iter().enumerate() {
            if l != 0 {
                symbols[offs[l as usize] as usize] = s as u16;
                offs[l as usize] += 1;
            }
        }
        Huff { counts, symbols }
    }
    fn decode(&self, b: &mut Bits) -> Option<u16> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..16 {
            code |= b.get(1)? as i32;
            let count = self.counts[len] as i32;
            if code - count < first {
                return self.symbols.get((index + (code - first)) as usize).copied();
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        None
    }
}

const LBASE: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LEXT: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DBASE: [u16; 30] = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
const DEXT: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];

/// Raw DEFLATE (RFC 1951). `limit` bounds the output size.
pub fn inflate(data: &[u8], limit: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut b = Bits { d: data, pos: 0, bit: 0, nbits: 0 };
    loop {
        let last = b.get(1)?;
        let ty = b.get(2)?;
        match ty {
            0 => {
                b.align();
                let len = b.get(16)? as usize;
                let _nlen = b.get(16)?;
                for _ in 0..len {
                    out.push(b.get(8)? as u8);
                }
            }
            1 | 2 => {
                let (lit, dist) = if ty == 1 {
                    let mut l = [0u8; 288];
                    for (i, v) in l.iter_mut().enumerate() {
                        *v = if i < 144 { 8 } else if i < 256 { 9 } else if i < 280 { 7 } else { 8 };
                    }
                    (Huff::new(&l), Huff::new(&[5u8; 30]))
                } else {
                    let hlit = b.get(5)? as usize + 257;
                    let hdist = b.get(5)? as usize + 1;
                    let hclen = b.get(4)? as usize + 4;
                    const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
                    let mut cl = [0u8; 19];
                    for &o in ORDER.iter().take(hclen) {
                        cl[o] = b.get(3)? as u8;
                    }
                    let ch = Huff::new(&cl);
                    let mut lens = alloc::vec![0u8; hlit + hdist];
                    let mut i = 0;
                    while i < hlit + hdist {
                        let sym = ch.decode(&mut b)?;
                        match sym {
                            0..=15 => {
                                lens[i] = sym as u8;
                                i += 1;
                            }
                            16 => {
                                let prev = *lens.get(i.checked_sub(1)?)?;
                                for _ in 0..3 + b.get(2)? {
                                    *lens.get_mut(i)? = prev;
                                    i += 1;
                                }
                            }
                            17 => i += 3 + b.get(3)? as usize,
                            _ => i += 11 + b.get(7)? as usize,
                        }
                    }
                    if i > hlit + hdist {
                        return None;
                    }
                    (Huff::new(&lens[..hlit]), Huff::new(&lens[hlit..]))
                };
                loop {
                    let sym = lit.decode(&mut b)?;
                    if sym < 256 {
                        out.push(sym as u8);
                    } else if sym == 256 {
                        break;
                    } else {
                        let s = (sym - 257) as usize;
                        let len = *LBASE.get(s)? as usize + b.get(*LEXT.get(s)? as u32)? as usize;
                        let ds = dist.decode(&mut b)? as usize;
                        let d = *DBASE.get(ds)? as usize + b.get(*DEXT.get(ds)? as u32)? as usize;
                        if d > out.len() {
                            return None;
                        }
                        let start = out.len() - d;
                        for k in 0..len {
                            let v = out[start + k];
                            out.push(v);
                        }
                    }
                    if out.len() > limit {
                        return None;
                    }
                }
            }
            _ => return None,
        }
        if out.len() > limit {
            return None;
        }
        if last == 1 {
            return Some(out);
        }
    }
}

// ---------------------------------------------------------------------------------------------- PNG

fn be32(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(at..at + 4)?.try_into().ok()?))
}

fn png(bytes: &[u8]) -> Option<Image> {
    let mut pos = 8;
    let (mut w, mut h, mut depth, mut ctype, mut interlace) = (0u32, 0u32, 0u8, 0u8, 0u8);
    let mut palette: Vec<[u8; 3]> = Vec::new();
    let mut trns: Vec<u8> = Vec::new();
    let mut idat = Vec::new();
    while pos + 8 <= bytes.len() {
        let len = be32(bytes, pos)? as usize;
        let kind = bytes.get(pos + 4..pos + 8)?;
        let data = bytes.get(pos + 8..pos + 8 + len)?;
        match kind {
            b"IHDR" => {
                w = be32(data, 0)?;
                h = be32(data, 4)?;
                depth = data[8];
                ctype = data[9];
                interlace = data[12];
            }
            b"PLTE" => palette = data.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect(),
            b"tRNS" => trns = data.to_vec(),
            b"IDAT" => idat.extend_from_slice(data),
            b"IEND" => break,
            _ => {}
        }
        pos += 12 + len;
    }
    if w == 0 || h == 0 || (w as u64) * (h as u64) > 64 << 20 || idat.len() < 2 {
        return None;
    }
    let channels: usize = match ctype {
        0 => 1,
        2 => 3,
        3 => 1,
        4 => 2,
        6 => 4,
        _ => return None,
    };
    let bpp_bits = channels * depth as usize;
    let bpp = bpp_bits.div_ceil(8).max(1);
    let row_bytes = |pw: u32| (pw as usize * bpp_bits).div_ceil(8);
    // the zlib header is two bytes; the Adler-32 trailer is ignored
    // interlaced images have a few more filter bytes; twice the plain size is a safe bound
    let limit = ((row_bytes(w) + 1) * h as usize + 64) * 2;
    let raw = inflate(&idat[2..], limit)?;
    let mut pixels = alloc::vec![0u32; (w * h) as usize];
    let passes: &[(u32, u32, u32, u32)] = if interlace == 1 {
        &[(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)]
    } else {
        &[(0, 0, 1, 1)]
    };
    let mut at = 0usize;
    let max_sample = ((1u32 << depth) - 1).max(1);
    for &(x0, y0, dx, dy) in passes {
        if x0 >= w || y0 >= h {
            continue;
        }
        let pw = (w - x0).div_ceil(dx);
        let ph = (h - y0).div_ceil(dy);
        let rb = row_bytes(pw);
        let mut prev = alloc::vec![0u8; rb];
        let mut cur = alloc::vec![0u8; rb];
        for py in 0..ph {
            let filter = *raw.get(at)?;
            cur.copy_from_slice(raw.get(at + 1..at + 1 + rb)?);
            at += 1 + rb;
            for i in 0..rb {
                let a = if i >= bpp { cur[i - bpp] as i32 } else { 0 };
                let b = prev[i] as i32;
                let c = if i >= bpp { prev[i - bpp] as i32 } else { 0 };
                let v = match filter {
                    0 => 0,
                    1 => a,
                    2 => b,
                    3 => (a + b) / 2,
                    4 => {
                        let p = a + b - c;
                        let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
                        if pa <= pb && pa <= pc { a } else if pb <= pc { b } else { c }
                    }
                    _ => return None,
                };
                cur[i] = (cur[i] as i32 + v) as u8;
            }
            let sample = |idx: usize| -> u32 {
                // sample `idx` of the row, scaled to 8 bits
                match depth {
                    16 => cur[idx * 2] as u32,
                    8 => cur[idx] as u32,
                    _ => {
                        let bit = idx * depth as usize;
                        let byte = cur[bit / 8];
                        let shift = 8 - depth as usize - bit % 8;
                        (byte as u32 >> shift) & max_sample
                    }
                }
            };
            let scale = |v: u32| if depth >= 8 { v as u8 } else { (v * 255 / max_sample) as u8 };
            let y = y0 + py * dy;
            for px in 0..pw {
                let x = x0 + px * dx;
                let i = px as usize * channels;
                let argb = match ctype {
                    0 => {
                        let v = sample(i);
                        let g = scale(v);
                        let transparent = trns.len() >= 2 && ((trns[0] as u32) << 8 | trns[1] as u32) == if depth == 16 { (cur[i * 2] as u32) << 8 | cur[i * 2 + 1] as u32 } else { v };
                        premultiply(g, g, g, if transparent { 0 } else { 255 })
                    }
                    2 => {
                        let (r, g, b) = (sample(i) as u8, sample(i + 1) as u8, sample(i + 2) as u8);
                        let transparent = trns.len() >= 6 && depth == 8 && trns[1] == r && trns[3] == g && trns[5] == b;
                        premultiply(r, g, b, if transparent { 0 } else { 255 })
                    }
                    3 => {
                        let k = sample(i) as usize;
                        let c = palette.get(k).copied().unwrap_or([0, 0, 0]);
                        premultiply(c[0], c[1], c[2], trns.get(k).copied().unwrap_or(255))
                    }
                    4 => {
                        let g = scale(sample(i));
                        premultiply(g, g, g, sample(i + 1) as u8)
                    }
                    _ => premultiply(sample(i) as u8, sample(i + 1) as u8, sample(i + 2) as u8, sample(i + 3) as u8),
                };
                pixels[(y * w + x) as usize] = argb;
            }
            core::mem::swap(&mut prev, &mut cur);
        }
    }
    Some(Image { width: w, height: h, pixels })
}

// ---------------------------------------------------------------------------------------------- GIF

fn gif(d: &[u8]) -> Option<Image> {
    let w = u16::from_le_bytes([*d.get(6)?, *d.get(7)?]) as u32;
    let h = u16::from_le_bytes([*d.get(8)?, *d.get(9)?]) as u32;
    if w == 0 || h == 0 || (w as u64) * (h as u64) > 64 << 20 {
        return None;
    }
    let flags = *d.get(10)?;
    let mut pos = 13;
    let mut global: Vec<[u8; 3]> = Vec::new();
    if flags & 0x80 != 0 {
        let n = 2usize << (flags & 7);
        global = d.get(pos..pos + 3 * n)?.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
        pos += 3 * n;
    }
    let mut transparent: Option<u8> = None;
    let mut pixels = alloc::vec![0u32; (w * h) as usize];
    loop {
        match *d.get(pos)? {
            0x21 => {
                let label = *d.get(pos + 1)?;
                pos += 2;
                if label == 0xf9 && *d.get(pos)? >= 4 && d.get(pos + 1)? & 1 != 0 {
                    transparent = Some(*d.get(pos + 4)?);
                }
                while *d.get(pos)? != 0 {
                    pos += 1 + *d.get(pos)? as usize;
                }
                pos += 1;
            }
            0x2c => {
                let ix = u16::from_le_bytes([*d.get(pos + 1)?, *d.get(pos + 2)?]) as u32;
                let iy = u16::from_le_bytes([*d.get(pos + 3)?, *d.get(pos + 4)?]) as u32;
                let iw = u16::from_le_bytes([*d.get(pos + 5)?, *d.get(pos + 6)?]) as u32;
                let ih = u16::from_le_bytes([*d.get(pos + 7)?, *d.get(pos + 8)?]) as u32;
                let f = *d.get(pos + 9)?;
                pos += 10;
                let mut table = global.clone();
                if f & 0x80 != 0 {
                    let n = 2usize << (f & 7);
                    table = d.get(pos..pos + 3 * n)?.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
                    pos += 3 * n;
                }
                let min_code = *d.get(pos)? as u32;
                pos += 1;
                let mut data = Vec::new();
                while *d.get(pos)? != 0 {
                    let n = *d.get(pos)? as usize;
                    data.extend_from_slice(d.get(pos + 1..pos + 1 + n)?);
                    pos += 1 + n;
                }
                let indices = lzw(&data, min_code, (iw * ih) as usize)?;
                let rows: Vec<u32> = if f & 0x40 != 0 {
                    let mut r = Vec::new();
                    for (start, step) in [(0, 8), (4, 8), (2, 4), (1, 2)] {
                        let mut y = start;
                        while y < ih {
                            r.push(y);
                            y += step;
                        }
                    }
                    r
                } else {
                    (0..ih).collect()
                };
                for (k, &ry) in rows.iter().enumerate() {
                    for x in 0..iw {
                        let Some(&idx) = indices.get(k * iw as usize + x as usize) else { break };
                        let (px, py) = (ix + x, iy + ry);
                        if px >= w || py >= h || Some(idx) == transparent {
                            continue;
                        }
                        let c = table.get(idx as usize).copied().unwrap_or([0, 0, 0]);
                        pixels[(py * w + px) as usize] = premultiply(c[0], c[1], c[2], 255);
                    }
                }
                return Some(Image { width: w, height: h, pixels });
            }
            _ => return None,
        }
    }
}

fn lzw(data: &[u8], min: u32, max: usize) -> Option<Vec<u8>> {
    let clear = 1u32 << min;
    let end = clear + 1;
    let mut size = min + 1;
    let mut dict: Vec<(i32, u8)> = (0..clear).map(|i| (-1, i as u8)).collect();
    dict.push((-1, 0));
    dict.push((-1, 0));
    let mut out = Vec::with_capacity(max);
    let mut prev: i32 = -1;
    let (mut bit, mut nbits, mut pos) = (0u32, 0u32, 0usize);
    let emit = |dict: &Vec<(i32, u8)>, code: usize, out: &mut Vec<u8>| -> u8 {
        let start = out.len();
        let mut c = code as i32;
        while c >= 0 {
            out.push(dict[c as usize].1);
            c = dict[c as usize].0;
        }
        out[start..].reverse();
        out[start]
    };
    loop {
        while nbits < size {
            let Some(&b) = data.get(pos) else { return Some(out) };
            pos += 1;
            bit |= (b as u32) << nbits;
            nbits += 8;
        }
        let code = bit & ((1 << size) - 1);
        bit >>= size;
        nbits -= size;
        if code == clear {
            dict.truncate(clear as usize + 2);
            size = min + 1;
            prev = -1;
            continue;
        }
        if code == end {
            return Some(out);
        }
        if prev < 0 {
            if code as usize >= dict.len() {
                return None;
            }
            emit(&dict, code as usize, &mut out);
        } else if (code as usize) < dict.len() {
            let first = emit(&dict, code as usize, &mut out);
            if dict.len() < 4096 {
                dict.push((prev, first));
            }
        } else if code as usize == dict.len() {
            // KwKwK: the code being defined
            let mut c = prev;
            while dict[c as usize].0 >= 0 {
                c = dict[c as usize].0;
            }
            let first = dict[c as usize].1;
            if dict.len() < 4096 {
                dict.push((prev, first));
            }
            emit(&dict, code as usize, &mut out);
        } else {
            return None;
        }
        prev = code as i32;
        if dict.len() == (1 << size) as usize && size < 12 {
            size += 1;
        }
        if out.len() >= max {
            return Some(out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_and_fixed_inflate() {
        // "hello" stored block
        let stored = [0x01, 0x05, 0x00, 0xfa, 0xff, b'h', b'e', b'l', b'l', b'o'];
        assert_eq!(inflate(&stored, 100).unwrap(), b"hello");
        // zlib.compress(b"abcabcabcabc", 9)[2:-4] (fixed Huffman with a back reference)
        let fixed = [0x4b, 0x4c, 0x4a, 0x4e, 0x84, 0x21, 0x00];
        assert_eq!(inflate(&fixed, 100).unwrap(), b"abcabcabcabc");
    }
}
