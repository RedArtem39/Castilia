//! Minimal PNG encoder (stored DEFLATE blocks): screenshots without any host library.
use super::Pixmap;
use alloc::vec::Vec;

fn crc32(data: &[u8], mut crc: u32) -> u32 {
    crc = !crc;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { 0xedb8_8320 ^ (crc >> 1) } else { crc >> 1 };
        }
    }
    !crc
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..], 0);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// Encode as an RGBA PNG.
pub fn png(px: &Pixmap) -> Vec<u8> {
    let rgba = px.to_rgba8();
    let row = px.width * 4;
    let mut raw = Vec::with_capacity((row + 1) * px.height);
    for y in 0..px.height {
        raw.push(0);
        raw.extend_from_slice(&rgba[y * row..y * row + row]);
    }
    let mut z = alloc::vec![0x78, 0x01];
    let (mut a, mut b) = (1u32, 0u32);
    for &v in &raw {
        a = (a + v as u32) % 65521;
        b = (b + a) % 65521;
    }
    let mut chunks = raw.chunks(65535).peekable();
    if chunks.peek().is_none() {
        z.extend_from_slice(&[1, 0, 0, 0xff, 0xff]);
    }
    while let Some(c) = chunks.next() {
        z.push(if chunks.peek().is_none() { 1 } else { 0 });
        z.extend_from_slice(&(c.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(c.len() as u16)).to_le_bytes());
        z.extend_from_slice(c);
    }
    z.extend_from_slice(&(b << 16 | a).to_be_bytes());
    let mut out = alloc::vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(px.width as u32).to_be_bytes());
    ihdr.extend_from_slice(&(px.height as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn encode_decode_roundtrip() {
        let mut px = super::Pixmap::new(3, 2);
        px.pixels = alloc::vec![0xffff0000, 0xff00ff00, 0xff0000ff, 0x80800000, 0, 0xffffffff];
        let bytes = super::png(&px);
        let img = super::super::decode::decode(&bytes).unwrap();
        assert_eq!(img.pixels, px.pixels);
    }
}
