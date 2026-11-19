//! Packet framing replicated from `net.minecraft.network.Connection` and
//! `net.minecraft.network.FriendlyByteBuf`:
//!
//!  - Every packet on the wire: `[varint total_len][varint packet_id][payload...]`.
//!  - Once compression is enabled (threshold >= 0, via login packet id 0x03), each
//!    packet becomes `[varint uncompressed_len][varint id][payload]` and the whole
//!    thing is zlib-deflated only when `uncompressed_len > 0`.
//!  - `writeUtf`/`readUtf` = varint byte length + UTF-8 bytes.
//!  - `writeByteArray`/`readByteArray` = varint byte length + raw bytes.
//!
//! The legacy (pre-1.7) 1-byte-length ISO-8859-1 string used by
//! `LegacyQueryHandler` is replicated as `legacy_read_string` / `legacy_write_string`.

use flate2;

/// Read a varint (up to 5 bytes, 7 bits each, little-endian group order) at `off`,
/// advancing `off`. Returns the decoded value.
pub fn read_varint(buf: &[u8], off: &mut usize) -> u32 {
    let mut result: u32 = 0;
    let mut shift = 0;
    loop {
        let b = *buf.get(*off).expect("varint out of bounds");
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

pub fn read_varint64(buf: &[u8], off: &mut usize) -> u64 {
    let mut result: u64 = 0;
    let mut shift = 0;
    loop {
        let b = *buf.get(*off).expect("varint out of bounds");
        *off += 1;
        result |= ((b & 0x7F) as u64) << shift;
        if b & 0x80 == 0 {
            break;
        }
        shift += 7;
        if shift >= 70 {
            panic!("varint too big");
        }
    }
    result
}

/// Write a 64-bit varint (`ByteBufCodecs.VAR_LONG`) into `out`.
pub fn write_varint64(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let b = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            out.push(b | 0x80);
        } else {
            out.push(b);
            break;
        }
    }
}

/// Write a varint into `out`.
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

/// writeUtf: varint length + UTF-8 bytes (FriendlyByteBuf.writeString).
pub fn write_string(out: &mut Vec<u8>, s: &str) {
    write_varint(out, s.len() as u32);
    out.extend_from_slice(s.as_bytes());
}

pub fn read_string(buf: &[u8], off: &mut usize) -> String {
    let len = read_varint(buf, off) as usize;
    let s = std::str::from_utf8(&buf[*off..*off + len]).expect("bad utf8");
    *off += len;
    s.to_string()
}

/// Bounded, non-panicking UTF string decoder for untrusted packet fields.
/// The caller supplies the Java byte and UTF-16 character caps.
pub fn read_string_bounded(
    buf: &[u8],
    off: &mut usize,
    max_bytes: usize,
    max_utf16_units: usize,
) -> Option<String> {
    let mut length = 0u32;
    let mut complete = false;
    for index in 0..5 {
        let byte = *buf.get(*off)?;
        *off = (*off).checked_add(1)?;
        if index == 4 && byte & 0xf0 != 0 {
            return None;
        }
        length |= ((byte & 0x7f) as u32) << (index * 7);
        if byte & 0x80 == 0 {
            complete = true;
            break;
        }
    }
    if !complete || length as usize > max_bytes {
        return None;
    }
    let end = (*off).checked_add(length as usize)?;
    let value = std::str::from_utf8(buf.get(*off..end)?).ok()?;
    if value.encode_utf16().count() > max_utf16_units {
        return None;
    }
    *off = end;
    Some(value.to_owned())
}

pub fn write_byte_array(out: &mut Vec<u8>, data: &[u8]) {
    write_varint(out, data.len() as u32);
    out.extend_from_slice(data);
}

pub fn read_byte_array(buf: &[u8], off: &mut usize) -> Vec<u8> {
    let len = read_varint(buf, off) as usize;
    let v = buf[*off..*off + len].to_vec();
    *off += len;
    v
}

/// Legacy 1-byte-length string (LegacyProtocolUtils.writeLegacyString/readLegacyString,
/// ISO-8859-1; bytes are round-tripped as Latin-1).
pub fn legacy_write_string(out: &mut Vec<u8>, s: &str) {
    let b = s.as_bytes();
    out.push(b.len() as u8);
    out.extend_from_slice(b);
}

pub fn legacy_read_string(buf: &[u8], off: &mut usize) -> String {
    let len = buf.get(*off).copied().unwrap_or(0) as usize;
    *off += 1;
    let s = String::from_utf8_lossy(&buf[*off..*off + len]).into_owned();
    *off += len;
    s
}

/// zlib inflate of a complete payload.
pub fn zlib_inflate(data: &[u8]) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut dec = flate2::read::ZlibDecoder::new(data);
    let mut out = Vec::new();
    dec.read_to_end(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

/// zlib deflate of the whole payload (used when uncompressed_len > 0).
pub fn zlib_deflate(data: &[u8]) -> Result<Vec<u8>, String> {
    use std::io::Write;
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(data).map_err(|e| e.to_string())?;
    enc.finish().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_roundtrip() {
        for v in [0u32, 1, 127, 128, 300, 25565, 777, 1 << 21, 0xFFFFFFFF] {
            let mut out = Vec::new();
            write_varint(&mut out, v);
            let mut off = 0;
            assert_eq!(read_varint(&out, &mut off), v);
            assert_eq!(off, out.len());
        }
    }

    #[test]
    fn string_roundtrip() {
        let mut out = Vec::new();
        write_string(&mut out, "A Minecraft Server");
        let mut off = 0;
        assert_eq!(read_string(&out, &mut off), "A Minecraft Server");
    }

    #[test]
    fn bounded_string_rejects_bad_lengths_utf8_and_char_counts() {
        let mut encoded = Vec::new();
        write_string(&mut encoded, "Excalibur");
        let mut off = 0;
        assert_eq!(
            read_string_bounded(&encoded, &mut off, 32, 16).as_deref(),
            Some("Excalibur")
        );
        assert_eq!(off, encoded.len());

        let mut off = 0;
        assert!(read_string_bounded(&[3, b'a', b'b'], &mut off, 32, 16).is_none());
        let mut off = 0;
        assert!(read_string_bounded(&[1, 0xff], &mut off, 32, 16).is_none());
        let mut off = 0;
        assert!(read_string_bounded(&[2, b'a', b'b'], &mut off, 2, 1).is_none());
        let mut off = 0;
        assert!(read_string_bounded(&[0x80, 0x80, 0x80, 0x80, 0x80], &mut off, 32, 16).is_none());
    }

    #[test]
    fn zlib_roundtrip() {
        let data: Vec<u8> = (0..4096u32).map(|i| (i % 251) as u8).collect();
        let packed = zlib_deflate(&data).unwrap();
        let unpacked = zlib_inflate(&packed).unwrap();
        assert_eq!(unpacked, data);
    }

    #[test]
    fn legacy_string_roundtrip() {
        let mut out = Vec::new();
        legacy_write_string(&mut out, "motd");
        let mut off = 0;
        assert_eq!(legacy_read_string(&out, &mut off), "motd");
    }
}
