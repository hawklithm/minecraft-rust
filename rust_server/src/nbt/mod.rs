//! NBT (Named Binary Tag) full codec, replicated from `net.minecraft.nbt.*`
//! (see work/FINDINGS_LEDGER.md E15).
//!
//! Type ids (Tag.java L13-25): 0 End, 1 Byte, 2 Short, 3 Int, 4 Long, 5 Float,
//! 6 Double, 7 ByteArray, 8 String, 9 List, 10 Compound, 11 IntArray, 12 LongArray.
//!
//! Wire format (NbtIo / TagType#load):
//!  - root compound: `[u8 type=10][u16 nameLen][name][payload]`
//!  - compound payload: repeated `[u8 type][u16 nameLen][name][payload]`, terminated by 0
//!  - list payload: `[u8 elementType][i32 count][elements...]` (no per-element names)
//!  - string: `[u16 len][modified-UTF-8 bytes]` (Java `writeUTF`)
//!  - arrays: `[i32 count][raw big-endian values]`
//!  - limits: quota 2_097_152 bytes, max depth 512 (NbtAccounter L8/L26)

pub mod compound;
pub mod snbt;

pub use compound::Compound;

pub const TAG_END: u8 = 0;
pub const TAG_BYTE: u8 = 1;
pub const TAG_SHORT: u8 = 2;
pub const TAG_INT: u8 = 3;
pub const TAG_LONG: u8 = 4;
pub const TAG_FLOAT: u8 = 5;
pub const TAG_DOUBLE: u8 = 6;
pub const TAG_BYTE_ARRAY: u8 = 7;
pub const TAG_STRING: u8 = 8;
pub const TAG_LIST: u8 = 9;
pub const TAG_COMPOUND: u8 = 10;
pub const TAG_INT_ARRAY: u8 = 11;
pub const TAG_LONG_ARRAY: u8 = 12;

pub const DEFAULT_QUOTA: u64 = 2_097_152;
pub const MAX_DEPTH: u32 = 512;

#[derive(Debug, Clone, PartialEq)]
pub enum Tag {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<i8>),
    String(String),
    List(Vec<Tag>),
    Compound(Compound),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

impl Tag {
    pub fn type_id(&self) -> u8 {
        match self {
            Tag::Byte(_) => TAG_BYTE,
            Tag::Short(_) => TAG_SHORT,
            Tag::Int(_) => TAG_INT,
            Tag::Long(_) => TAG_LONG,
            Tag::Float(_) => TAG_FLOAT,
            Tag::Double(_) => TAG_DOUBLE,
            Tag::ByteArray(_) => TAG_BYTE_ARRAY,
            Tag::String(_) => TAG_STRING,
            Tag::List(_) => TAG_LIST,
            Tag::Compound(_) => TAG_COMPOUND,
            Tag::IntArray(_) => TAG_INT_ARRAY,
            Tag::LongArray(_) => TAG_LONG_ARRAY,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NbtError {
    Eof,
    BadType(u8),
    QuotaExceeded,
    TooDeep,
}

// ---------------------------------------------------------------------------
// Java modified UTF-8 (DataOutput#writeUTF)
// ---------------------------------------------------------------------------

pub fn write_java_utf(out: &mut Vec<u8>, s: &str) {
    let mut bytes = Vec::new();
    for ch in s.chars() {
        let c = ch as u32;
        if c == 0 {
            bytes.extend_from_slice(&[0xC0, 0x80]);
        } else if c <= 0x7F {
            bytes.push(c as u8);
        } else if c <= 0x7FF {
            bytes.push(0xC0 | (c >> 6) as u8);
            bytes.push(0x80 | (c & 0x3F) as u8);
        } else if c <= 0xFFFF {
            bytes.push(0xE0 | (c >> 12) as u8);
            bytes.push(0x80 | ((c >> 6) & 0x3F) as u8);
            bytes.push(0x80 | (c & 0x3F) as u8);
        } else {
            let v = c - 0x10000;
            for s16 in [0xD800 | (v >> 10) as u32, 0xDC00 | (v & 0x3FF) as u32] {
                bytes.push(0xE0 | (s16 >> 12) as u8);
                bytes.push(0x80 | ((s16 >> 6) & 0x3F) as u8);
                bytes.push(0x80 | (s16 & 0x3F) as u8);
            }
        }
    }
    out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
    out.extend_from_slice(&bytes);
}

pub fn read_java_utf(buf: &[u8], off: &mut usize) -> Result<String, NbtError> {
    if *off + 2 > buf.len() {
        return Err(NbtError::Eof);
    }
    let len = u16::from_be_bytes([buf[*off], buf[*off + 1]]) as usize;
    *off += 2;
    if *off + len > buf.len() {
        return Err(NbtError::Eof);
    }
    let data = &buf[*off..*off + len];
    *off += len;
    let mut units: Vec<u16> = Vec::with_capacity(len);
    let mut i = 0;
    while i < data.len() {
        let b = data[i];
        if b & 0x80 == 0 {
            units.push(b as u16);
            i += 1;
        } else if b & 0xE0 == 0xC0 {
            if i + 1 < data.len() {
                units.push((((b & 0x1F) as u16) << 6) | (data[i + 1] & 0x3F) as u16);
            }
            i += 2;
        } else if b & 0xF0 == 0xE0 {
            if i + 2 < data.len() {
                units.push(
                    (((b & 0x0F) as u16) << 12)
                        | (((data[i + 1] & 0x3F) as u16) << 6)
                        | (data[i + 2] & 0x3F) as u16,
                );
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    Ok(String::from_utf16_lossy(&units))
}

// ---------------------------------------------------------------------------
// Encoding
// ---------------------------------------------------------------------------

pub fn write_tag_payload(tag: &Tag, out: &mut Vec<u8>) {
    match tag {
        Tag::Byte(v) => out.push(*v as u8),
        Tag::Short(v) => out.extend_from_slice(&v.to_be_bytes()),
        Tag::Int(v) => out.extend_from_slice(&v.to_be_bytes()),
        Tag::Long(v) => out.extend_from_slice(&v.to_be_bytes()),
        Tag::Float(v) => out.extend_from_slice(&v.to_be_bytes()),
        Tag::Double(v) => out.extend_from_slice(&v.to_be_bytes()),
        Tag::ByteArray(v) => {
            out.extend_from_slice(&(v.len() as i32).to_be_bytes());
            for b in v {
                out.push(*b as u8);
            }
        }
        Tag::String(s) => write_java_utf(out, s),
        Tag::List(items) => {
            let elem_type = items.first().map(|t| t.type_id()).unwrap_or(TAG_END);
            out.push(elem_type);
            out.extend_from_slice(&(items.len() as i32).to_be_bytes());
            for it in items {
                write_tag_payload(it, out);
            }
        }
        Tag::Compound(c) => write_compound(c, out),
        Tag::IntArray(v) => {
            out.extend_from_slice(&(v.len() as i32).to_be_bytes());
            for x in v {
                out.extend_from_slice(&x.to_be_bytes());
            }
        }
        Tag::LongArray(v) => {
            out.extend_from_slice(&(v.len() as i32).to_be_bytes());
            for x in v {
                out.extend_from_slice(&x.to_be_bytes());
            }
        }
    }
}

pub fn write_compound(c: &Compound, out: &mut Vec<u8>) {
    for (name, tag) in c.iter() {
        out.push(tag.type_id());
        write_java_utf(out, name);
        write_tag_payload(tag, out);
    }
    out.push(TAG_END);
}

/// Serialize a named root compound (the only legal on-disk NBT root).
pub fn to_bytes(root: &Compound, name: &str) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(TAG_COMPOUND);
    write_java_utf(&mut out, name);
    write_compound(root, &mut out);
    out
}

/// Serialize an unnamed root (network FriendlyByteBuf variant).
pub fn to_bytes_unnamed(root: &Compound) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(TAG_COMPOUND);
    write_compound(root, &mut out);
    out
}

// ---------------------------------------------------------------------------
// Decoding
// ---------------------------------------------------------------------------

fn read_tag(
    buf: &[u8],
    off: &mut usize,
    ty: u8,
    depth: u32,
    used: &mut u64,
    quota: u64,
) -> Result<Tag, NbtError> {
    if *off > buf.len() {
        return Err(NbtError::Eof);
    }
    if depth > MAX_DEPTH {
        return Err(NbtError::TooDeep);
    }
    *used += 1;
    if *used > quota {
        return Err(NbtError::QuotaExceeded);
    }
    macro_rules! need {
        ($n:expr) => {
            if *off + $n > buf.len() {
                return Err(NbtError::Eof);
            }
        };
    }
    match ty {
        TAG_BYTE => {
            need!(1);
            let v = buf[*off] as i8;
            *off += 1;
            Ok(Tag::Byte(v))
        }
        TAG_SHORT => {
            need!(2);
            let v = i16::from_be_bytes([buf[*off], buf[*off + 1]]);
            *off += 2;
            Ok(Tag::Short(v))
        }
        TAG_INT => {
            need!(4);
            let v = i32::from_be_bytes([buf[*off], buf[*off + 1], buf[*off + 2], buf[*off + 3]]);
            *off += 4;
            Ok(Tag::Int(v))
        }
        TAG_LONG => {
            need!(8);
            let mut b = [0u8; 8];
            b.copy_from_slice(&buf[*off..*off + 8]);
            *off += 8;
            Ok(Tag::Long(i64::from_be_bytes(b)))
        }
        TAG_FLOAT => {
            need!(4);
            let v = f32::from_bits(u32::from_be_bytes([
                buf[*off],
                buf[*off + 1],
                buf[*off + 2],
                buf[*off + 3],
            ]));
            *off += 4;
            Ok(Tag::Float(v))
        }
        TAG_DOUBLE => {
            need!(8);
            let mut b = [0u8; 8];
            b.copy_from_slice(&buf[*off..*off + 8]);
            *off += 8;
            Ok(Tag::Double(f64::from_bits(u64::from_be_bytes(b))))
        }
        TAG_BYTE_ARRAY => {
            need!(4);
            let n =
                i32::from_be_bytes([buf[*off], buf[*off + 1], buf[*off + 2], buf[*off + 3]]).max(0)
                    as usize;
            *off += 4;
            if n as u64 > quota {
                return Err(NbtError::QuotaExceeded);
            }
            need!(n);
            let v: Vec<i8> = buf[*off..*off + n].iter().map(|b| *b as i8).collect();
            *off += n;
            *used += n as u64;
            Ok(Tag::ByteArray(v))
        }
        TAG_STRING => {
            let s = read_java_utf(buf, off)?;
            *used += s.len() as u64;
            Ok(Tag::String(s))
        }
        TAG_LIST => {
            need!(1);
            let elem = buf[*off];
            *off += 1;
            need!(4);
            let n =
                i32::from_be_bytes([buf[*off], buf[*off + 1], buf[*off + 2], buf[*off + 3]]).max(0)
                    as usize;
            *off += 4;
            if n as u64 > quota {
                return Err(NbtError::QuotaExceeded);
            }
            let mut items = Vec::with_capacity(n.min(4096));
            for _ in 0..n {
                items.push(read_tag(buf, off, elem, depth + 1, used, quota)?);
            }
            Ok(Tag::List(items))
        }
        TAG_COMPOUND => {
            let mut c = Compound::new();
            loop {
                need!(1);
                let t = buf[*off];
                *off += 1;
                if t == TAG_END {
                    break;
                }
                if t > TAG_LONG_ARRAY {
                    return Err(NbtError::BadType(t));
                }
                let name = read_java_utf(buf, off)?;
                let v = read_tag(buf, off, t, depth + 1, used, quota)?;
                c.put(&name, v);
            }
            Ok(Tag::Compound(c))
        }
        TAG_INT_ARRAY => {
            need!(4);
            let n =
                i32::from_be_bytes([buf[*off], buf[*off + 1], buf[*off + 2], buf[*off + 3]]).max(0)
                    as usize;
            *off += 4;
            if (n as u64) * 4 > quota {
                return Err(NbtError::QuotaExceeded);
            }
            need!(n * 4);
            let mut v = Vec::with_capacity(n.min(4096));
            for _ in 0..n {
                v.push(i32::from_be_bytes([
                    buf[*off],
                    buf[*off + 1],
                    buf[*off + 2],
                    buf[*off + 3],
                ]));
                *off += 4;
            }
            *used += (n * 4) as u64;
            Ok(Tag::IntArray(v))
        }
        TAG_LONG_ARRAY => {
            need!(4);
            let n =
                i32::from_be_bytes([buf[*off], buf[*off + 1], buf[*off + 2], buf[*off + 3]]).max(0)
                    as usize;
            *off += 4;
            if (n as u64) * 8 > quota {
                return Err(NbtError::QuotaExceeded);
            }
            need!(n * 8);
            let mut v = Vec::with_capacity(n.min(4096));
            for _ in 0..n {
                let mut b = [0u8; 8];
                b.copy_from_slice(&buf[*off..*off + 8]);
                v.push(i64::from_be_bytes(b));
                *off += 8;
            }
            *used += (n * 8) as u64;
            Ok(Tag::LongArray(v))
        }
        _ => Err(NbtError::BadType(ty)),
    }
}

/// Read a named root compound.
pub fn from_bytes(buf: &[u8]) -> Result<(String, Compound), NbtError> {
    if buf.is_empty() {
        return Err(NbtError::Eof);
    }
    if buf[0] != TAG_COMPOUND {
        return Err(NbtError::BadType(buf[0]));
    }
    let mut off = 1usize;
    let name = read_java_utf(buf, &mut off)?;
    let mut used = 0u64;
    match read_tag(buf, &mut off, TAG_COMPOUND, 0, &mut used, DEFAULT_QUOTA)? {
        Tag::Compound(c) => Ok((name, c)),
        _ => Err(NbtError::Eof),
    }
}

/// Read an unnamed root compound.
pub fn from_bytes_unnamed(buf: &[u8]) -> Result<Compound, NbtError> {
    if buf.is_empty() {
        return Err(NbtError::Eof);
    }
    if buf[0] != TAG_COMPOUND {
        return Err(NbtError::BadType(buf[0]));
    }
    let mut off = 1usize;
    let mut used = 0u64;
    match read_tag(buf, &mut off, TAG_COMPOUND, 0, &mut used, DEFAULT_QUOTA)? {
        Tag::Compound(c) => Ok(c),
        _ => Err(NbtError::Eof),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_types_roundtrip() {
        let mut c = Compound::new();
        c.put_byte("b", -5);
        c.put_short("s", 300);
        c.put_int("i", -70000);
        c.put_long("l", 1 << 40);
        c.put_float("f", 1.5);
        c.put_double("d", 2.25);
        c.put_string("str", "héllo✓");
        c.put_byte_array("ba", vec![1, -1, 127]);
        c.put_int_array("ia", vec![1, -2, 3]);
        c.put_long_array("la", vec![7, -8]);
        c.put_list("list", vec![Tag::Int(1), Tag::Int(2)]);
        let mut inner = Compound::new();
        inner.put_string("x", "y");
        c.put_compound("nested", inner);

        let bytes = to_bytes(&c, "root");
        assert_eq!(bytes[0], TAG_COMPOUND);
        let (name, back) = from_bytes(&bytes).unwrap();
        assert_eq!(name, "root");
        assert_eq!(back, c);
    }

    #[test]
    fn unnamed_roundtrip() {
        let mut c = Compound::new();
        c.put_int("a", 42);
        let bytes = to_bytes_unnamed(&c);
        assert_eq!(from_bytes_unnamed(&bytes).unwrap(), c);
    }

    #[test]
    fn java_utf_nul_and_supplemental() {
        let mut c = Compound::new();
        c.put_string("nul", "a\0b");
        c.put_string("emoji", "😀");
        let (_, back) = from_bytes(&to_bytes(&c, "")).unwrap();
        assert_eq!(back.get_string("nul"), Some("a\0b"));
        assert_eq!(back.get_string("emoji"), Some("😀"));
    }

    #[test]
    fn quota_and_eof_guards() {
        // declared byte-array length beyond the 2 MiB quota must be rejected
        // before any allocation happens
        let mut b = vec![TAG_COMPOUND, 0, 0];
        b.push(TAG_BYTE_ARRAY);
        b.extend_from_slice(&[0, 1, b'x']);
        b.extend_from_slice(&0x7FFF_FFFFi32.to_be_bytes());
        assert_eq!(from_bytes(&b).unwrap_err(), NbtError::QuotaExceeded);
    }

    #[test]
    fn truncated_input_errors() {
        assert_eq!(from_bytes(&[]).unwrap_err(), NbtError::Eof);
        assert_eq!(from_bytes(&[TAG_INT]).unwrap_err(), NbtError::BadType(TAG_INT));
    }
}