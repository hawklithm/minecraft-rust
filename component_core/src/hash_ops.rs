//! HashOps.CRC32C_INSTANCE: semantic hashes, separate from NBT wire bytes.
//! Guava primitive sinks use little endian; strings retain Java UTF-16 units.
use crate::{Error, Tag, MAX_NBT_DEPTH, MAX_NBT_NODES, MAX_WIRE_BYTES};

struct Hasher(u32);
impl Hasher {
    fn new(tag: u8) -> Self { let mut value = Self(!0); value.bytes(&[tag]); value }
    fn bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 ^= byte as u32;
            for _ in 0..8 { self.0 = (self.0 >> 1) ^ (0x82f6_3b78 & (self.0 & 1).wrapping_neg()); }
        }
    }
    fn finish(self) -> u32 { !self.0 }
}

pub fn crc32c(bytes: &[u8]) -> u32 { let mut h = Hasher(!0); h.bytes(bytes); h.finish() }
pub fn empty() -> u32 { Hasher::new(1).finish() }
pub fn boolean(value: bool) -> u32 { primitive(13, &[value as u8]) }
pub fn int(value: i32) -> u32 { primitive(8, &value.to_le_bytes()) }
fn primitive(tag: u8, bytes: &[u8]) -> u32 { let mut h = Hasher::new(tag); h.bytes(bytes); h.finish() }

pub fn string(value: &[u16]) -> u32 {
    let mut h = Hasher::new(12);
    h.bytes(&(value.len() as u32).to_le_bytes());
    for unit in value { h.bytes(&unit.to_le_bytes()); }
    h.finish()
}

/// Map entries sort by unsigned CRC32C key, then value, as HashCode.padToLong.
/// This is independent of compound insertion order and Unicode key ordering.
pub fn map(entries: &[(u32, u32)]) -> u32 {
    let mut ordered = entries.to_vec(); ordered.sort_unstable();
    let mut h = Hasher::new(2);
    for (key, value) in ordered { h.bytes(&key.to_le_bytes()); h.bytes(&value.to_le_bytes()); }
    h.bytes(&[3]); h.finish()
}
pub fn list(values: &[u32]) -> u32 {
    let mut h = Hasher::new(4);
    for value in values { h.bytes(&value.to_le_bytes()); }
    h.bytes(&[5]); h.finish()
}

#[derive(Default)]
struct Budget { nodes: usize, bytes: usize }
impl Budget {
    fn bytes(&mut self, bytes: usize) -> Result<(), Error> {
        self.bytes = self.bytes.checked_add(bytes).ok_or(Error::Limit)?;
        if self.bytes > MAX_WIRE_BYTES { return Err(Error::Limit); }
        Ok(())
    }
    fn text(&mut self, text: &[u16]) -> Result<(), Error> {
        if text.len() > u16::MAX as usize { return Err(Error::Limit); }
        let encoded: usize = text.iter().map(|&u| if u == 0 { 2 } else if u <= 0x7f { 1 } else if u <= 0x7ff { 2 } else { 3 }).sum();
        if encoded > u16::MAX as usize { return Err(Error::Limit); }
        self.bytes(text.len().saturating_mul(2))
    }
    fn array(&mut self, len: usize, width: usize) -> Result<(), Error> {
        if len > MAX_NBT_NODES { return Err(Error::Limit); }
        self.bytes(len.saturating_mul(width))
    }
    fn tag(&mut self, tag: &Tag, depth: usize) -> Result<u32, Error> {
        self.nodes += 1;
        if depth > MAX_NBT_DEPTH || self.nodes > MAX_NBT_NODES { return Err(Error::Limit); }
        self.bytes(5)?;
        Ok(match tag {
            Tag::Byte(v) => primitive(6, &v.to_le_bytes()),
            Tag::Short(v) => primitive(7, &v.to_le_bytes()),
            Tag::Int(v) => int(*v),
            Tag::Long(v) => primitive(9, &v.to_le_bytes()),
            Tag::Float(v) => primitive(10, &crate::nbt_float_bits(*v).to_le_bytes()),
            Tag::Double(v) => primitive(11, &crate::nbt_double_bits(*v).to_le_bytes()),
            Tag::String(v) => { self.text(v)?; string(v) },
            Tag::Bytes(v) => { self.array(v.len(), 1)?; let mut h = Hasher::new(14); h.bytes(v); h.bytes(&[15]); h.finish() },
            Tag::Ints(v) => { self.array(v.len(), 4)?; let mut h = Hasher::new(16); for n in v { h.bytes(&n.to_le_bytes()); } h.bytes(&[17]); h.finish() },
            Tag::Longs(v) => { self.array(v.len(), 8)?; let mut h = Hasher::new(18); for n in v { h.bytes(&n.to_le_bytes()); } h.bytes(&[19]); h.finish() },
            Tag::List(kind, values) => {
                if *kind > 12 || (*kind == 0 && !values.is_empty()) || (*kind != 10 && values.iter().any(|v| v.kind() != *kind)) { return Err(Error::Invalid); }
                if values.len() > MAX_NBT_NODES { return Err(Error::Limit); }
                let mut hashes = Vec::with_capacity(values.len());
                for value in values { hashes.push(self.tag(value, depth + 1)?); }
                list(&hashes)
            }
            Tag::Compound(values) => {
                if values.len() > MAX_NBT_NODES { return Err(Error::Limit); }
                let mut hashes = Vec::with_capacity(values.len());
                for (key, value) in values { self.text(key)?; hashes.push((string(key), self.tag(value, depth + 1)?)); }
                map(&hashes)
            }
        })
    }
}

/// NbtOps.convertTo(HashOps, tag), with explicit ownership/resource limits.
/// Schema codecs may use boolean/string alternatives; this alone is not a
/// component codec, and is never used as a universal hash of wire NBT.
pub fn nbt(tag: &Tag) -> Result<u32, Error> { Budget::default().tag(tag, 0) }

pub(crate) fn nbt_many<'a>(tags: impl IntoIterator<Item = &'a Tag>) -> Result<(), Error> {
    let mut budget = Budget::default();
    for tag in tags { budget.tag(tag, 0)?; }
    Ok(())
}
