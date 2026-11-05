//! Minecraft 1.7.10 wire primitives, replicated from `MessageSerializer*`,
//! `Packet`, and `PacketBuffer` (see work/CLIENT_FINDINGS.md):
//!  - frame: 3-byte big-endian length (covers packet-id + payload, max 0x1FFFFF)
//!    + 1-byte packet id + payload.
//!  - old-style string: 2-byte big-endian length + ISO-8859-1 bytes.
//!  - blob: varint length + raw bytes.
//!  - varint: 7 bits per byte, little-endian group order (same as modern).
//!  - floats are 4-byte big-endian IEEE-754 (readFloat/writeFloat).

/// Encode a 1.7.10 frame: 3-byte BE length + id + payload.
pub fn frame(id: u8, payload: &[u8]) -> Vec<u8> {
    let total = 1 + payload.len();
    assert!(total <= 0x1FFFFF, "frame too large");
    let mut out = Vec::with_capacity(3 + total);
    out.push((total >> 16) as u8);
    out.push((total >> 8) as u8);
    out.push(total as u8);
    out.push(id);
    out.extend_from_slice(payload);
    out
}

/// Decode a 1.7.10 frame from the start of `buf`; returns (id, payload, bytes_used).
/// Expects uncompressed content `[id][payload]`.
pub fn unframe(buf: &[u8]) -> Option<(u8, &[u8], usize)> {
    if buf.len() < 4 {
        return None;
    }
    let total = ((buf[0] as usize) << 16) | ((buf[1] as usize) << 8) | buf[2] as usize;
    if buf.len() < 3 + total {
        return None;
    }
    let id = buf[3];
    let payload = &buf[4..3 + total];
    Some((id, payload, 3 + total))
}

/// Prepend the 3-byte big-endian length to arbitrary frame content.
pub fn prepend_len(content: &[u8]) -> Vec<u8> {
    let total = content.len();
    assert!(total <= 0x1FFFFF, "frame too large");
    let mut out = Vec::with_capacity(3 + total);
    out.push((total >> 16) as u8);
    out.push((total >> 8) as u8);
    out.push(total as u8);
    out.extend_from_slice(content);
    out
}

/// Old-style string: 2-byte BE length + ISO-8859-1.
pub fn write_old_string(out: &mut Vec<u8>, s: &str) {
    let b = s.as_bytes();
    assert!(b.len() <= 0xFFFF);
    out.push((b.len() >> 8) as u8);
    out.push(b.len() as u8);
    out.extend_from_slice(b);
}

/// Read an old-style string at `off`; returns (string, new_off).
pub fn read_old_string(buf: &[u8], off: usize) -> (String, usize) {
    let mut off = off;
    let len = ((buf[off] as usize) << 8) | buf[off + 1] as usize;
    off += 2;
    let s = String::from_utf8_lossy(&buf[off..off + len]).into_owned();
    (s, off + len)
}

/// blob: varint length + raw bytes.
pub fn write_blob(out: &mut Vec<u8>, data: &[u8]) {
    write_varint(out, data.len() as u32);
    out.extend_from_slice(data);
}

pub fn read_blob(buf: &[u8], off: &mut usize) -> Vec<u8> {
    let len = read_varint(buf, off) as usize;
    let v = buf[*off..*off + len].to_vec();
    *off += len;
    v
}

/// Varint (7 bits per byte, little-endian group order).
pub fn write_varint(out: &mut Vec<u8>, mut value: u32) {
    loop {
        let b = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            out.push(b | 0x80);
        } else {
            out.push(b);
            return;
        }
    }
}

pub fn read_varint(buf: &[u8], off: &mut usize) -> u32 {
    let mut result: u32 = 0;
    let mut shift = 0;
    loop {
        let b = buf[*off];
        *off += 1;
        result |= ((b & 0x7F) as u32) << shift;
        if b & 0x80 == 0 {
            break;
        }
        shift += 7;
        if shift >= 35 {
            panic!("varint too big");
        }
    }
    result
}

/// Write a float (4-byte big-endian IEEE-754).
pub fn write_float(out: &mut Vec<u8>, f: f32) {
    out.extend_from_slice(&f.to_bits().to_be_bytes());
}

/// Read a float (4-byte big-endian).
pub fn read_float(buf: &[u8], off: &mut usize) -> f32 {
    let b = [buf[*off], buf[*off + 1], buf[*off + 2], buf[*off + 3]];
    *off += 4;
    f32::from_bits(u32::from_be_bytes(b))
}

/// zlib inflate of a complete payload.
pub fn zlib_inflate(data: &[u8]) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut dec = flate2::read::ZlibDecoder::new(data);
    let mut out = Vec::new();
    dec.read_to_end(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

/// zlib deflate of the whole payload.
pub fn zlib_deflate(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(data).ok();
    enc.finish().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_roundtrip() {
        let payload = b"hello";
        let f = frame(0x01, payload);
        // 3-byte BE length = 1 + 5 = 6 -> 0x00 0x00 0x06, then id 0x01, then payload
        assert_eq!(f, vec![0x00, 0x00, 0x06, 0x01, b'h', b'e', b'l', b'l', b'o']);
        let (id, pl, used) = unframe(&f).unwrap();
        assert_eq!(id, 0x01);
        assert_eq!(pl, payload);
        assert_eq!(used, f.len());
    }

    #[test]
    fn old_string_roundtrip() {
        let mut out = Vec::new();
        write_old_string(&mut out, "Notch");
        assert_eq!(out, vec![0x00, 0x05, b'N', b'o', b't', b'c', b'h']);
        let (s, off) = read_old_string(&out, 0);
        assert_eq!(s, "Notch");
        assert_eq!(off, out.len());
    }

    #[test]
    fn varint_roundtrip() {
        for v in [0u32, 1, 127, 128, 300, 4, 0x1FFFFF] {
            let mut out = Vec::new();
            write_varint(&mut out, v);
            let mut off = 0;
            assert_eq!(read_varint(&out, &mut off), v);
        }
    }
}
