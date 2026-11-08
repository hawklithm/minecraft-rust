//! Minecraft 26.3 (protocol 777) wire primitives, replicated from
//! `net.minecraft.network.Connection` / `FriendlyByteBuf` and **mirrored from the
//! rust_server codec** (rust_server/src/protocol.rs + connection.rs, see
//! work/FINDINGS_LEDGER.md E47). The A1 decision (CLIENT_SERVER_TASKLIST.md §1)
//! makes this client speak the same 26.3 line format as rust_server, so the
//! client can read what the server writes.
//!
//!  - Uncompressed frame: `[varint total_len][varint packet_id][payload...]`.
//!  - Compressed frame (threshold >= 0, set by a login compression packet id 0x03):
//!    `[varint data_len][varint uncompressed_len][data]` where `data` is
//!    `zlib(varint id + payload)` only when `uncompressed_len > threshold`, else
//!    the raw `[varint id + payload]`. When `uncompressed_len == 0` there is no
//!    `data` at all (the outer `data_len` covers just the uncompressed_len varint).
//!  - `write_string`/`read_string` = varint byte length + UTF-8 bytes.
//!  - `write_byte_array`/`read_byte_array` = varint byte length + raw bytes.
//!  - floats are 4-byte big-endian IEEE-754 (unchanged from 1.7.10).
//!
//! The old 1.7.10 surface (3-byte big-endian frame length, 1-byte packet id,
//! ISO-8859-1 old-string) is fully replaced — a 1.7.10 client cannot parse 26.3.

/// Encode a 26.3 uncompressed frame: `[varint data_len][varint id][payload]`.
/// `data_len` covers the packet-id varint + payload (mirrors rust_server
/// `write_packet_plain`, the uncompressed branch).
pub fn frame(id: u32, payload: &[u8]) -> Vec<u8> {
    let mut inner = Vec::with_capacity(1 + payload.len());
    write_varint(&mut inner, id);
    inner.extend_from_slice(payload);
    let mut out = Vec::with_capacity(inner.len() + 5);
    write_varint(&mut out, inner.len() as u32);
    out.extend_from_slice(&inner);
    out
}

/// Decode a 26.3 uncompressed frame from the start of `buf`; returns
/// `(id, payload, bytes_used)`. Expects `[varint data_len][varint id][payload]`.
/// `data_len` covers the id varint + payload (the whole inner).
pub fn unframe(buf: &[u8]) -> Option<(u32, &[u8], usize)> {
    let mut off = 0usize;
    let data_len = read_varint(buf, &mut off) as usize;
    if data_len == 0 || buf.len() < off + data_len {
        return None;
    }
    let inner = &buf[off..off + data_len];
    let mut ioff = 0usize;
    let id = read_varint(inner, &mut ioff);
    let payload = &inner[ioff..];
    Some((id, payload, off + data_len))
}

/// Varint (7 bits per byte, little-endian group order), identical to 1.7.10 and
/// to rust_server. Up to 5 bytes.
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

pub fn write_varint64(out: &mut Vec<u8>, mut value: u64) {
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

pub fn read_varint64(buf: &[u8], off: &mut usize) -> u64 {
    let mut result: u64 = 0;
    let mut shift = 0;
    loop {
        let b = *buf.get(*off).expect("varint64 out of bounds");
        *off += 1;
        result |= ((b & 0x7F) as u64) << shift;
        if b & 0x80 == 0 {
            break;
        }
        shift += 7;
        if shift >= 70 {
            panic!("varint64 too big");
        }
    }
    result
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

/// Write a float (4-byte big-endian IEEE-754). Unchanged from 1.7.10.
pub fn write_float(out: &mut Vec<u8>, f: f32) {
    out.extend_from_slice(&f.to_be_bytes());
}

/// Read a float (4-byte big-endian). Unchanged from 1.7.10.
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

/// zlib deflate of the whole payload (used when uncompressed_len > threshold).
pub fn zlib_deflate(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(data).ok();
    enc.finish().unwrap_or_default()
}

/// Split a frame (already outer-length-stripped) into (packet_id, data), applying
/// 26.3 decompression. Mirrors rust_server `GameConnection::unpack_frame`:
///  - uncompressed: frame = `[varint id][data]`.
///  - compressed:   frame = `[varint uncompressed_len][data]` where `data` is
///    `zlib([varint id][data])` only when `uncompressed_len > threshold`, else
///    the raw `[varint id][data]`. `uncompressed_len == 0` → empty packet (None).
pub fn unpack_frame(buf: &[u8], compressed: bool, threshold: i32) -> Option<(u32, Vec<u8>)> {
    if compressed {
        let mut off = 0usize;
        let uncompressed_len = read_varint(buf, &mut off) as usize;
        // E88 (M6-6): `data_length == 0` 表示**这个包没有压缩**，原始包紧跟其后。
        // 之前这里返回 None，于是所有小于阈值（原版默认 256）的包都被当成 EOF，
        // 登录阶段的 `login_finished`（43 字节）就这么丢了。
        let (decompressed, base) = if uncompressed_len == 0 {
            (buf.to_vec(), off)
        } else if uncompressed_len > threshold as usize || uncompressed_len > 0 {
            (zlib_inflate(&buf[off..]).ok()?, 0usize)
        } else {
            (buf[off..].to_vec(), 0usize)
        };
        let mut off2 = base;
        let id = read_varint(&decompressed, &mut off2);
        Some((id, decompressed[off2..].to_vec()))
    } else {
        let mut off = 0usize;
        let id = read_varint(buf, &mut off);
        Some((id, buf[off..].to_vec()))
    }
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
    fn frame_uncompressed_layout() {
        // id 0, empty payload → [varint 1][varint 0] = [1, 0]
        let f = frame(0, b"");
        assert_eq!(f, vec![1, 0]);
        let (id, pl, used) = unframe(&f).unwrap();
        assert_eq!(id, 0);
        assert!(pl.is_empty());
        assert_eq!(used, f.len());
        // id 46, payload 5 bytes → total_len = 1 + 5 = 6
        let f2 = frame(46, b"hello");
        assert_eq!(f2, vec![6, 46, b'h', b'e', b'l', b'l', b'o']);
        let (id2, pl2, _) = unframe(&f2).unwrap();
        assert_eq!(id2, 46);
        assert_eq!(pl2, b"hello");
    }

    #[test]
    fn string_varint_utf8_roundtrip() {
        let mut out = Vec::new();
        write_string(&mut out, "TestPlayer");
        // varint(10) + 10 bytes = 11 bytes
        assert_eq!(out.len(), 11);
        let mut off = 0;
        assert_eq!(read_string(&out, &mut off), "TestPlayer");
        assert_eq!(off, out.len());
    }

    #[test]
    fn byte_array_roundtrip() {
        let data: Vec<u8> = (0..20).map(|i| i as u8).collect();
        let mut out = Vec::new();
        write_byte_array(&mut out, &data);
        let mut off = 0;
        assert_eq!(read_byte_array(&out, &mut off), data);
        assert_eq!(off, out.len());
    }

    #[test]
    fn unpack_frame_uncompressed() {
        let f = frame(12, b"abc"); // [3][12][a][b][c]
        let (id, payload) = unpack_frame(&f[1..], false, -1).unwrap();
        assert_eq!(id, 12);
        assert_eq!(payload, b"abc");
    }

    #[test]
    fn unpack_frame_compressed_raw_small() {
        // E88 修正后的语义：**data_length == 0 表示未压缩**，原始包紧跟其后。
        // （旧实现在这里写的是 inner.len()，原版会判 "Badly compressed packet"。）
        let inner: Vec<u8> = {
            let mut v = Vec::new();
            write_varint(&mut v, 3);
            v // id 3, empty payload
        };
        let mut content = Vec::new();
        write_varint(&mut content, 0); // 未压缩标记
        content.extend_from_slice(&inner);
        let (id, payload) = unpack_frame(&content, true, 256).unwrap();
        assert_eq!(id, 3);
        assert!(payload.is_empty());
    }

    #[test]
    fn unpack_frame_compressed_zlib() {
        // 超过阈值 → data_length = 真实长度 + zlib 数据。
        let inner: Vec<u8> = {
            let mut v = Vec::new();
            write_varint(&mut v, 42);
            v.extend_from_slice(&[7u8; 400]);
            v
        };
        let mut content = Vec::new();
        write_varint(&mut content, inner.len() as u32);
        content.extend_from_slice(&zlib_deflate(&inner));
        let (id, payload) = unpack_frame(&content, true, 256).unwrap();
        assert_eq!(id, 42);
        assert_eq!(payload, vec![7u8; 400]);
    }

    #[test]
    fn unpack_frame_compressed_zlib_large() {
        // large payload -> zlib branch. inner = [varint 42][payload 4096].
        let payload: Vec<u8> = (0..4096u32).map(|i| (i % 251) as u8).collect();
        let inner: Vec<u8> = {
            let mut v = Vec::new();
            write_varint(&mut v, 42);
            v.extend_from_slice(&payload);
            v
        };
        let mut content = Vec::new();
        write_varint(&mut content, inner.len() as u32);
        content.extend_from_slice(&zlib_deflate(&inner));
        let (id, decoded) = unpack_frame(&content, true, 256).unwrap();
        assert_eq!(id, 42);
        assert_eq!(decoded, payload);
    }

    #[test]
    fn varint64_roundtrip() {
        for v in [0u64, 1, 64u64, 1 << 62, u64::MAX] {
            let mut out = Vec::new();
            write_varint64(&mut out, v);
            let mut off = 0;
            assert_eq!(read_varint64(&out, &mut off), v);
        }
    }

    #[test]
    fn float_roundtrip() {
        let mut out = Vec::new();
        write_float(&mut out, 128.5);
        let mut off = 0;
        assert_eq!(read_float(&out, &mut off), 128.5);
    }
}
