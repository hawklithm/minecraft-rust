//! Checked boundaries between the legacy world facade and the shared component
//! NBT model. The world's decoder depth stays512; shared component limits remain
//! explicit when crossing into component_core.
use super::*;
fn add(size: &mut usize, amount: usize) -> Result<(), NbtError> {
    *size = size.checked_add(amount).ok_or(NbtError::QuotaExceeded)?;
    if *size > DEFAULT_QUOTA as usize {
        return Err(NbtError::QuotaExceeded);
    }
    Ok(())
}
fn utf_len(units: impl Iterator<Item = u16>) -> Result<usize, NbtError> {
    let mut bytes = 0usize;
    for unit in units {
        bytes = bytes
            .checked_add(if unit != 0 && unit < 128 {
                1
            } else if unit < 2048 {
                2
            } else {
                3
            })
            .ok_or(NbtError::StringTooLong)?;
        if bytes > 65535 {
            return Err(NbtError::StringTooLong);
        }
    }
    Ok(bytes + 2)
}
fn compound_len(c: &Compound, depth: u32, size: &mut usize) -> Result<(), NbtError> {
    if depth > MAX_DEPTH {
        return Err(NbtError::TooDeep);
    }
    add(size, 1)?;
    for (name, tag) in c.iter() {
        add(size, 1 + utf_len(name.encode_utf16())?)?;
        payload_len(tag, depth + 1, size)?;
    }
    for (name, tag) in c.raw_utf16_entries() {
        add(size, 1 + utf_len(name.iter().copied())?)?;
        payload_len(tag, depth + 1, size)?;
    }
    Ok(())
}
fn payload_len(tag: &Tag, depth: u32, size: &mut usize) -> Result<(), NbtError> {
    if depth > MAX_DEPTH {
        return Err(NbtError::TooDeep);
    }
    match tag {
        Tag::Byte(_) => add(size, 1),
        Tag::Short(_) => add(size, 2),
        Tag::Int(_) | Tag::Float(_) => add(size, 4),
        Tag::Long(_) | Tag::Double(_) => add(size, 8),
        Tag::ByteArray(v) => add(
            size,
            4usize.checked_add(v.len()).ok_or(NbtError::QuotaExceeded)?,
        ),
        Tag::IntArray(v) => add(
            size,
            4usize
                .checked_add(v.len().checked_mul(4).ok_or(NbtError::QuotaExceeded)?)
                .ok_or(NbtError::QuotaExceeded)?,
        ),
        Tag::LongArray(v) => add(
            size,
            4usize
                .checked_add(v.len().checked_mul(8).ok_or(NbtError::QuotaExceeded)?)
                .ok_or(NbtError::QuotaExceeded)?,
        ),
        Tag::String(text) => add(size, utf_len(text.encode_utf16())?),
        Tag::String16(units) => add(size, utf_len(units.iter().copied())?),
        Tag::Compound(c) => compound_len(c, depth, size),
        Tag::List(values) => {
            add(size, 5)?;
            let first = values.first().map(Tag::type_id).unwrap_or(TAG_END);
            let kind = if values.iter().all(|v| v.type_id() == first) {
                first
            } else {
                TAG_COMPOUND
            };
            for value in values {
                let wrapper = kind == TAG_COMPOUND
                    && match value {
                        Tag::Compound(c) => c.len() == 1 && c.contains(""),
                        _ => true,
                    };
                if wrapper {
                    add(size, 4)?;
                    payload_len(value, depth + 2, size)?;
                } else {
                    payload_len(value, depth + 1, size)?;
                }
            }
            Ok(())
        }
        Tag::NativeList(list) => {
            let kind = list.element_type();
            let values = list.items();
            if kind > TAG_LONG_ARRAY
                || values.len() > i32::MAX as usize
                || (kind == TAG_END && !values.is_empty())
                || values.iter().any(|value| value.type_id() != kind)
            {
                return Err(NbtError::InvalidValue);
            }
            add(size, 5)?;
            for value in values {
                payload_len(value, depth + 1, size)?;
            }
            Ok(())
        }
    }
}
/// A generic network tag. Validate shape/string/depth/encoded-byte bounds before
/// appending; caller output is unchanged on error.
pub fn write_nbt_network_checked(out: &mut Vec<u8>, tag: &Tag) -> Result<(), NbtError> {
    let mut size = 1;
    payload_len(tag, 0, &mut size)?;
    if out.len().checked_add(size).ok_or(NbtError::QuotaExceeded)? > DEFAULT_QUOTA as usize {
        return Err(NbtError::QuotaExceeded);
    }
    out.push(tag.type_id());
    write_tag_payload_mode(tag, out, false);
    Ok(())
}
/// Checked named file output applies Java DataOutputStream NaN canonicalization.
/// The encoded-byte quota is an explicit local output bound, not a claim of
/// exact NbtAccounter heap accounting.
pub fn to_bytes_utf16_checked(root: &Compound, name: &[u16]) -> Result<Vec<u8>, NbtError> {
    let mut size = 1 + utf_len(name.iter().copied())?;
    compound_len(root, 0, &mut size)?;
    let mut out = Vec::with_capacity(size);
    out.push(TAG_COMPOUND);
    write_java_utf16_checked(&mut out, name)?;
    write_compound_mode(root, &mut out, true);
    Ok(out)
}
pub fn to_bytes_checked(root: &Compound, name: &str) -> Result<Vec<u8>, NbtError> {
    utf_len(name.encode_utf16())?;
    to_bytes_utf16_checked(root, &name.encode_utf16().collect::<Vec<_>>())
}
fn shared_error(error: component_core::Error) -> NbtError {
    match error {
        component_core::Error::Limit => NbtError::QuotaExceeded,
        component_core::Error::Truncated => NbtError::Eof,
        _ => NbtError::InvalidValue,
    }
}
impl Tag {
    /// Preserve UTF16 keys/strings, logical mixed lists and network float bits.
    /// The shared model's existing64-depth/array/node limits are explicit.
    pub fn to_shared(&self) -> Result<component_core::Tag, NbtError> {
        let mut wire = Vec::new();
        write_nbt_network_checked(&mut wire, self)?;
        let mut cursor = component_core::Cursor::new(&wire, 0);
        let tag = cursor.nbt().map_err(shared_error)?;
        if cursor.remaining() != 0 {
            return Err(NbtError::InvalidValue);
        }
        Ok(tag)
    }
    pub fn from_shared(tag: &component_core::Tag) -> Result<Self, NbtError> {
        let mut wire = Vec::new();
        component_core::write_nbt_checked(&mut wire, tag).map_err(shared_error)?;
        let mut off = 1;
        let mut used = 0;
        let result = read_tag(&wire, &mut off, wire[0], 0, &mut used, DEFAULT_QUOTA)?;
        if off != wire.len() {
            return Err(NbtError::InvalidValue);
        }
        Ok(result)
    }
}
