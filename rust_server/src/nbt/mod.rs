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
mod bridge;
pub use bridge::{to_bytes_checked,to_bytes_utf16_checked,write_nbt_network_checked};
#[cfg(test)]
mod native_bridge_tests;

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
    /// An unpaired Java UTF16 string cannot be stored in Rust String.
    String16(Vec<u16>),
    List(Vec<Tag>),
    /// A wire-faithful list used only for opaque Native chunk structures.
    NativeList(NativeList),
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
            Tag::String(_) | Tag::String16(_) => TAG_STRING,
            Tag::List(_) | Tag::NativeList(_) => TAG_LIST,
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
    InvalidUtf8,
    InvalidUtf16,
    StringTooLong,
    InvalidValue,
}

/// An NBT list whose declared element type must survive even when it is empty.
/// Native structure payloads use this form so parsing and writing do not
/// normalize typed empty lists or the project's legacy mixed-list wrappers.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeList {
    element_type: u8,
    items: Vec<Tag>,
}

impl NativeList {
    pub fn new(element_type: u8, items: Vec<Tag>) -> Result<Self, NbtError> {
        if element_type > TAG_LONG_ARRAY {
            return Err(NbtError::BadType(element_type));
        }
        if items.len() > i32::MAX as usize
            || (element_type == TAG_END && !items.is_empty())
            || items.iter().any(|item| item.type_id() != element_type)
        {
            return Err(NbtError::InvalidValue);
        }
        Ok(Self { element_type, items })
    }

    pub fn element_type(&self) -> u8 { self.element_type }
    pub fn items(&self) -> &Vec<Tag> { &self.items }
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

pub fn read_java_utf16(buf:&[u8],off:&mut usize)->Result<Vec<u16>,NbtError>{
    let start=*off;let header=buf.get(start..start.checked_add(2).ok_or(NbtError::Eof)?).ok_or(NbtError::Eof)?;
    let len=u16::from_be_bytes([header[0],header[1]])as usize;
    let end=start.checked_add(2).and_then(|v|v.checked_add(len)).ok_or(NbtError::Eof)?;
    let data=buf.get(start+2..end).ok_or(NbtError::Eof)?;
    let mut units=Vec::with_capacity(len);let mut i=0;
    while i<data.len(){
        let b=data[i];match b>>4{
            0..=7=>{units.push(b as u16);i+=1;},
            12|13=>{
                let second=*data.get(i+1).ok_or(NbtError::InvalidUtf8)?;
                if second&0xc0!=0x80{return Err(NbtError::InvalidUtf8);}
                units.push(((b&0x1f)as u16)<<6|(second&0x3f)as u16);i+=2;
            },
            14=>{
                let second=*data.get(i+1).ok_or(NbtError::InvalidUtf8)?;let third=*data.get(i+2).ok_or(NbtError::InvalidUtf8)?;
                if second&0xc0!=0x80||third&0xc0!=0x80{return Err(NbtError::InvalidUtf8);}
                units.push(((b&0x0f)as u16)<<12|((second&0x3f)as u16)<<6|(third&0x3f)as u16);i+=3;
            },
            _=>return Err(NbtError::InvalidUtf8),
        }
    }
    *off=end;Ok(units)
}
pub fn read_java_utf(buf:&[u8],off:&mut usize)->Result<String,NbtError>{
    let mut pos=*off;let units=read_java_utf16(buf,&mut pos)?;
    let text=String::from_utf16(&units).map_err(|_|NbtError::InvalidUtf16)?;*off=pos;Ok(text)
}
/// Java writeUTF's encoded-byte bound is checked before touching caller output.
pub fn write_java_utf16_checked(out:&mut Vec<u8>,units:&[u16])->Result<(),NbtError>{
    let mut len=0usize;for &unit in units{len=len.checked_add(if unit!=0&&unit<128{1}else if unit<2048{2}else{3}).ok_or(NbtError::StringTooLong)?;if len>65535{return Err(NbtError::StringTooLong);}}
    write_java_utf16_unchecked(out,units);Ok(())
}
fn write_java_utf16_unchecked(out:&mut Vec<u8>,units:&[u16]){
    let len:usize=units.iter().map(|unit|if *unit!=0&&*unit<128{1}else if *unit<2048{2}else{3}).sum();
    out.extend_from_slice(&(len as u16).to_be_bytes());
    for &unit in units{if unit!=0&&unit<128{out.push(unit as u8);}else if unit<2048{out.extend_from_slice(&[0xc0|(unit>>6)as u8,0x80|(unit&63)as u8]);}else{out.extend_from_slice(&[0xe0|(unit>>12)as u8,0x80|((unit>>6)&63)as u8,0x80|(unit&63)as u8]);}}
}
fn utf16_tag(units:Vec<u16>)->Tag{match String::from_utf16(&units){Ok(text)=>Tag::String(text),Err(_)=>Tag::String16(units)}}

// ---------------------------------------------------------------------------
// Encoding
// ---------------------------------------------------------------------------

pub fn write_tag_payload(tag: &Tag, out: &mut Vec<u8>) {write_tag_payload_mode(tag,out,false);}
fn write_tag_payload_mode(tag:&Tag,out:&mut Vec<u8>,file:bool){
    match tag {
        Tag::Byte(v) => out.push(*v as u8),
        Tag::Short(v) => out.extend_from_slice(&v.to_be_bytes()),
        Tag::Int(v) => out.extend_from_slice(&v.to_be_bytes()),
        Tag::Long(v) => out.extend_from_slice(&v.to_be_bytes()),
        Tag::Float(v) => {let value=if *v==0.0{0.0}else if file&&v.is_nan(){f32::from_bits(0x7fc00000)}else{*v};out.extend_from_slice(&value.to_be_bytes());},
        Tag::Double(v) => {let value=if *v==0.0{0.0}else if file&&v.is_nan(){f64::from_bits(0x7ff8000000000000)}else{*v};out.extend_from_slice(&value.to_be_bytes());},
        Tag::ByteArray(v) => {
            out.extend_from_slice(&(v.len() as i32).to_be_bytes());
            for b in v {
                out.push(*b as u8);
            }
        }
        Tag::String(s) => write_java_utf(out, s),
        Tag::String16(units)=>write_java_utf16_unchecked(out,units),
        Tag::List(items) => {
            let first=items.first().map(Tag::type_id).unwrap_or(TAG_END);
            let elem_type=if items.iter().all(|tag|tag.type_id()==first){first}else{TAG_COMPOUND};
            out.push(elem_type);out.extend_from_slice(&(items.len()as i32).to_be_bytes());
            for tag in items{
                let needs_wrapper=match tag{Tag::Compound(c)=>c.len()==1&&c.contains(""),_=>true};
                if elem_type==TAG_COMPOUND&&needs_wrapper{
                    out.push(tag.type_id());write_java_utf(out,"");write_tag_payload_mode(tag,out,file);out.push(TAG_END);
                }else{write_tag_payload_mode(tag,out,file);}
            }
        }
        Tag::NativeList(list) => {
            out.push(list.element_type);
            out.extend_from_slice(&(list.items.len() as i32).to_be_bytes());
            for item in &list.items {
                write_tag_payload_mode(item, out, file);
            }
        }
        Tag::Compound(c) => write_compound_mode(c,out,file),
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

pub fn write_compound(c:&Compound,out:&mut Vec<u8>){write_compound_mode(c,out,false);}
fn write_compound_mode(c:&Compound,out:&mut Vec<u8>,file:bool){
    for(name,tag)in c.iter(){out.push(tag.type_id());write_java_utf(out,name);write_tag_payload_mode(tag,out,file);}
    for(name,tag)in c.raw_utf16_entries(){out.push(tag.type_id());write_java_utf16_unchecked(out,name);write_tag_payload_mode(tag,out,file);}
    out.push(TAG_END);
}

/// Serialize a named root compound (the only legal on-disk NBT root).
pub fn to_bytes(root: &Compound, name: &str) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(TAG_COMPOUND);
    write_java_utf(&mut out, name);
    write_compound_mode(root,&mut out,true);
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParseMode {
    Legacy,
    NativeChunk,
    NativeStructures,
}

fn read_tag(
    buf: &[u8],
    off: &mut usize,
    ty: u8,
    depth: u32,
    used: &mut u64,
    quota: u64,
) -> Result<Tag, NbtError> {
    read_tag_mode(buf, off, ty, depth, used, quota, ParseMode::Legacy)
}

fn read_tag_mode(
    buf: &[u8],
    off: &mut usize,
    ty: u8,
    depth: u32,
    used: &mut u64,
    quota: u64,
    mode: ParseMode,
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
            Ok(Tag::Float(if v==0.0{0.0}else{v}))
        }
        TAG_DOUBLE => {
            need!(8);
            let mut b = [0u8; 8];
            b.copy_from_slice(&buf[*off..*off + 8]);
            *off += 8;
            let value=f64::from_bits(u64::from_be_bytes(b));Ok(Tag::Double(if value==0.0{0.0}else{value}))
        }
        TAG_BYTE_ARRAY => {
            need!(4);
            let count=i32::from_be_bytes([buf[*off],buf[*off+1],buf[*off+2],buf[*off+3]]);
            if count<0{return Err(NbtError::InvalidValue);}let n=count as usize;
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
            let units=read_java_utf16(buf,off)?;
            *used+=units.len()as u64*2;if *used>quota{return Err(NbtError::QuotaExceeded);}
            Ok(utf16_tag(units))
        }
        TAG_LIST => {
            need!(1);
            let elem = buf[*off];
            *off += 1;
            need!(4);
            let count=i32::from_be_bytes([buf[*off],buf[*off+1],buf[*off+2],buf[*off+3]]);
            if count<0{return Err(NbtError::InvalidValue);}let n=count as usize;
            *off += 4;
            if n as u64 > quota {
                return Err(NbtError::QuotaExceeded);
            }
            if elem > TAG_LONG_ARRAY {
                return Err(NbtError::BadType(elem));
            }
            let mut items = Vec::with_capacity(n.min(4096));
            for _ in 0..n {
                let tag=read_tag_mode(buf, off, elem, depth + 1, used, quota, mode)?;
                let tag=if mode != ParseMode::NativeStructures && elem==TAG_COMPOUND{match tag{
                    Tag::Compound(mut c)if c.len()==1&&c.contains("")=>c.remove("").expect("existing empty key"),
                    other=>other,
                }}else{tag};items.push(tag);
            }
            if mode == ParseMode::NativeStructures {
                Ok(Tag::NativeList(NativeList::new(elem, items)?))
            } else {
                Ok(Tag::List(items))
            }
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
                let name=read_java_utf16(buf,off)?;
                *used+=name.len()as u64*2;if *used>quota{return Err(NbtError::QuotaExceeded);}
                let child_mode = if mode == ParseMode::NativeChunk && depth == 0
                    && name.as_slice() == &[115, 116, 114, 117, 99, 116, 117, 114, 101, 115]
                {
                    ParseMode::NativeStructures
                } else {
                    mode
                };
                let v = read_tag_mode(buf, off, t, depth + 1, used, quota, child_mode)?;
                c.put_utf16(&name, v);
            }
            Ok(Tag::Compound(c))
        }
        TAG_INT_ARRAY => {
            need!(4);
            let count=i32::from_be_bytes([buf[*off],buf[*off+1],buf[*off+2],buf[*off+3]]);
            if count<0{return Err(NbtError::InvalidValue);}let n=count as usize;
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
            let count=i32::from_be_bytes([buf[*off],buf[*off+1],buf[*off+2],buf[*off+3]]);
            if count<0{return Err(NbtError::InvalidValue);}let n=count as usize;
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
pub fn from_bytes_utf16(buf:&[u8])->Result<(Vec<u16>,Compound),NbtError>{
    from_bytes_utf16_mode(buf, ParseMode::Legacy)
}

/// Read a named Native chunk root while retaining exact list semantics under
/// the root `structures` compound only.
pub fn from_bytes_native_chunk_utf16(buf: &[u8]) -> Result<(Vec<u16>, Compound), NbtError> {
    from_bytes_utf16_mode(buf, ParseMode::NativeChunk)
}

fn from_bytes_utf16_mode(
    buf: &[u8],
    mode: ParseMode,
) -> Result<(Vec<u16>, Compound), NbtError> {
    let Some(&kind)=buf.first()else{return Err(NbtError::Eof)};
    if kind!=TAG_COMPOUND{return Err(NbtError::BadType(kind));}
    let mut off=1;let name=read_java_utf16(buf,&mut off)?;let mut used=0;
    match read_tag_mode(buf,&mut off,TAG_COMPOUND,0,&mut used,DEFAULT_QUOTA,mode)?{
        Tag::Compound(root)=>Ok((name,root)),_=>Err(NbtError::InvalidValue),
    }
}
pub fn from_bytes(buf:&[u8])->Result<(String,Compound),NbtError>{
    let(name,root)=from_bytes_utf16(buf)?;
    Ok((String::from_utf16(&name).map_err(|_|NbtError::InvalidUtf16)?,root))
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
    fn native_chunk_parser_preserves_structures_lists_only_in_opt_in_mode() {
        let mut literal_empty_key = Compound::new();
        literal_empty_key.put_string("", "keep-literal-empty-key");

        let empty_compounds = Tag::NativeList(
            NativeList::new(TAG_COMPOUND, Vec::new()).unwrap(),
        );
        let empty_strings = Tag::NativeList(
            NativeList::new(TAG_STRING, Vec::new()).unwrap(),
        );
        let nested_empty = Tag::NativeList(NativeList::new(
            TAG_LIST,
            vec![Tag::NativeList(NativeList::new(TAG_COMPOUND, Vec::new()).unwrap())],
        ).unwrap());
        let literal_compounds = Tag::NativeList(NativeList::new(
            TAG_COMPOUND,
            vec![Tag::Compound(literal_empty_key.clone())],
        ).unwrap());

        let mut structures = Compound::new();
        structures.put("empty_compounds", empty_compounds.clone());
        structures.put("empty_strings", empty_strings.clone());
        structures.put("nested_empty", nested_empty.clone());
        structures.put("literal_compounds", literal_compounds.clone());

        let mut root = Compound::new();
        root.put_compound("structures", structures.clone());
        root.put("outside_empty", Tag::List(Vec::new()));
        root.put_list("legacy_mixed", vec![Tag::String("old".into()), Tag::Int(3)]);
        let bytes = to_bytes(&root, "");

        let (_, native) = from_bytes_native_chunk_utf16(&bytes).unwrap();
        assert_eq!(native.get_compound("structures"), Some(&structures));
        assert!(matches!(native.get("outside_empty"), Some(Tag::List(values)) if values.is_empty()),
            "the opt-in mode is limited to the root structures subtree");
        assert!(matches!(native.get("legacy_mixed"), Some(Tag::List(values))
            if values == &vec![Tag::String("old".into()), Tag::Int(3)]),
            "ordinary fields keep the existing mixed-list wrapper semantics");
        assert_eq!(to_bytes(&native, ""), bytes, "Native structures bytes must round-trip exactly");
        assert_eq!(to_bytes_checked(&native, "").unwrap(), bytes,
            "checked file serialization must retain NativeList element ids too");
        let mut network = Vec::new();
        write_nbt_network_checked(&mut network, &empty_compounds).unwrap();
        assert_eq!(network, [TAG_LIST, TAG_COMPOUND, 0, 0, 0, 0]);

        let (_, legacy) = from_bytes_utf16(&bytes).unwrap();
        let legacy_structures = legacy.get_compound("structures").unwrap();
        assert!(matches!(legacy_structures.get("empty_compounds"), Some(Tag::List(items)) if items.is_empty()),
            "the default parser keeps its historical list representation");
        assert!(matches!(legacy_structures.get("literal_compounds"),
            Some(Tag::List(items)) if items == &vec![Tag::String("keep-literal-empty-key".into())]),
            "the default parser retains its historical wrapper unwrapping behavior");
        assert_eq!(legacy.get_list("legacy_mixed").unwrap().len(), 2);

        assert_eq!(NativeList::new(13, Vec::new()), Err(NbtError::BadType(13)));
        assert_eq!(NativeList::new(TAG_STRING, vec![Tag::Int(1)]), Err(NbtError::InvalidValue));

        let mut malformed = vec![TAG_COMPOUND];
        write_java_utf(&mut malformed, "");
        malformed.push(TAG_COMPOUND);
        write_java_utf(&mut malformed, "structures");
        malformed.push(TAG_LIST);
        write_java_utf(&mut malformed, "bad_type");
        malformed.push(13);
        malformed.extend_from_slice(&0i32.to_be_bytes());
        malformed.extend_from_slice(&[TAG_END, TAG_END]);
        assert_eq!(from_bytes_native_chunk_utf16(&malformed), Err(NbtError::BadType(13)));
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
