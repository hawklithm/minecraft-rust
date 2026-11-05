//! L5-503 entity sync — teleport, attribute snapshots and entity metadata
//! (decompiled server-26.3.jar):
//!
//! * `teleport_entity`: [varint id][3 doubles position][3 doubles
//!   deltaMovement][float yRot][float xRot][int Relative bitmask][bool
//!   onGround]. PositionMoveRotation carries an absolute position AND a
//!   delta-movement Vec3; the Relative set is a plain 4-byte bitmask over the
//!   9 Relative bits (X=0 … ROTATE_DELTA=8).
//! * `update_attributes`: [varint id][list≤128 of AttributeSnapshot];
//!   snapshot = [varint attribute id][double base][list of modifiers];
//!   modifier = [identifier string][double amount][varint operation] with
//!   operations 0 add_value / 1 add_multiplied_base / 2 add_multiplied_total
//!   (26.3 replaced the old UUID+operation layout with a name-based id).
//! * `set_entity_data`: [varint id] then [byte index][value per
//!   EntityDataSerializer] repeated, terminated by a single 0xFF byte
//!   (EOF_MARKER). Serializer IDs are the L2-203 registration order.

use crate::core::Vec3;
use crate::entity_data::EntityDataSerializerRegistry;
use crate::protocol::{read_varint, read_varint64, write_varint};

fn write_varlong(buf: &mut Vec<u8>, v: i64) {
    let mut bits = v as u64;
    loop {
        let byte = (bits & 0x7F) as u8;
        bits >>= 7;
        if bits == 0 {
            buf.push(byte);
            break;
        }
        buf.push(byte | 0x80);
    }
}

fn write_double_be(buf: &mut Vec<u8>, v: f64) {
    buf.extend_from_slice(&v.to_be_bytes());
}
fn read_double_be(buf: &[u8], off: &mut usize) -> f64 {
    let v = f64::from_be_bytes(buf[*off..*off + 8].try_into().unwrap());
    *off += 8;
    v
}
fn write_float_be(buf: &mut Vec<u8>, v: f32) {
    buf.extend_from_slice(&v.to_be_bytes());
}
fn read_float_be(buf: &[u8], off: &mut usize) -> f32 {
    let v = f32::from_be_bytes(buf[*off..*off + 4].try_into().unwrap());
    *off += 4;
    v
}
fn write_i16_be(buf: &mut Vec<u8>, v: i16) {
    buf.extend_from_slice(&v.to_be_bytes());
}
fn read_i16_be(buf: &[u8], off: &mut usize) -> i16 {
    let v = i16::from_be_bytes(buf[*off..*off + 2].try_into().unwrap());
    *off += 2;
    v
}
fn write_i32_be(buf: &mut Vec<u8>, v: i32) {
    buf.extend_from_slice(&v.to_be_bytes());
}
fn read_i32_be(buf: &[u8], off: &mut usize) -> i32 {
    let v = i32::from_be_bytes(buf[*off..*off + 4].try_into().unwrap());
    *off += 4;
    v
}
fn read_u8(buf: &[u8], off: &mut usize) -> u8 {
    let v = buf[*off];
    *off += 1;
    v
}

/// Identifier.STREAM_CODEC — a length-prefixed UTF-8 string.
fn write_identifier(buf: &mut Vec<u8>, s: &str) {
    let b = s.as_bytes();
    write_varint(buf, b.len() as u32);
    buf.extend_from_slice(b);
}
fn read_identifier(buf: &[u8], off: &mut usize) -> String {
    let len = read_varint(buf, off) as usize;
    let s = String::from_utf8_lossy(&buf[*off..*off + len]).into_owned();
    *off += len;
    s
}

/// Bit positions of the Relative enum (Relative.java: X(0)…ROTATE_DELTA(8)).
pub mod Relative {
    pub const X: u32 = 0;
    pub const Y: u32 = 1;
    pub const Z: u32 = 2;
    pub const Y_ROT: u32 = 3;
    pub const X_ROT: u32 = 4;
    pub const DELTA_X: u32 = 5;
    pub const DELTA_Y: u32 = 6;
    pub const DELTA_Z: u32 = 7;
    pub const ROTATE_DELTA: u32 = 8;
}

// ---------------------------------------------------------------------------
// teleport_entity
// ---------------------------------------------------------------------------

/// [varint id][Vec3 position][Vec3 deltaMovement][float yRot][float xRot][int
/// Relative bitmask][bool onGround].
pub fn encode_teleport_entity(entity_id: u32, position: &Vec3, delta: &Vec3, y_rot: f32, x_rot: f32, relatives: u32, on_ground: bool) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, entity_id);
    write_double_be(&mut out, position.x);
    write_double_be(&mut out, position.y);
    write_double_be(&mut out, position.z);
    write_double_be(&mut out, delta.x);
    write_double_be(&mut out, delta.y);
    write_double_be(&mut out, delta.z);
    write_float_be(&mut out, y_rot);
    write_float_be(&mut out, x_rot);
    write_i32_be(&mut out, relatives as i32);
    out.push(on_ground as u8);
    out
}

pub fn decode_teleport_entity(buf: &[u8], off: &mut usize) -> (u32, Vec3, Vec3, f32, f32, u32, bool) {
    let id = read_varint(buf, off);
    let px = read_double_be(buf, off);
    let py = read_double_be(buf, off);
    let pz = read_double_be(buf, off);
    let dx = read_double_be(buf, off);
    let dy = read_double_be(buf, off);
    let dz = read_double_be(buf, off);
    let yr = read_float_be(buf, off);
    let xr = read_float_be(buf, off);
    let rel = read_i32_be(buf, off) as u32;
    let og = read_u8(buf, off) != 0;
    (id, Vec3::new(px, py, pz), Vec3::new(dx, dy, dz), yr, xr, rel, og)
}

// ---------------------------------------------------------------------------
// update_attributes
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct AttributeModifier {
    pub id: String,
    pub amount: f64,
    pub operation: u32, // 0 add_value / 1 add_multiplied_base / 2 add_multiplied_total
}

#[derive(Debug, Clone, PartialEq)]
pub struct AttributeSnapshot {
    pub attribute_id: u32,
    pub base: f64,
    pub modifiers: Vec<AttributeModifier>,
}

/// [varint id][varint n≤128] then n × ([varint attr id][double base][varint
/// m] m × ([identifier][double amount][varint op])).
pub fn encode_update_attributes(entity_id: u32, snapshots: &[AttributeSnapshot]) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, entity_id);
    write_varint(&mut out, snapshots.len() as u32);
    for s in snapshots {
        write_varint(&mut out, s.attribute_id);
        write_double_be(&mut out, s.base);
        write_varint(&mut out, s.modifiers.len() as u32);
        for m in &s.modifiers {
            write_identifier(&mut out, &m.id);
            write_double_be(&mut out, m.amount);
            write_varint(&mut out, m.operation);
        }
    }
    out
}

pub fn decode_update_attributes(buf: &[u8], off: &mut usize) -> (u32, Vec<AttributeSnapshot>) {
    let id = read_varint(buf, off);
    let n = read_varint(buf, off) as usize;
    let mut snaps = Vec::with_capacity(n);
    for _ in 0..n {
        let attr = read_varint(buf, off);
        let base = read_double_be(buf, off);
        let m = read_varint(buf, off) as usize;
        let mut mods = Vec::with_capacity(m);
        for _ in 0..m {
            let mid = read_identifier(buf, off);
            let amount = read_double_be(buf, off);
            let op = read_varint(buf, off);
            mods.push(AttributeModifier { id: mid, amount, operation: op });
        }
        snaps.push(AttributeSnapshot { attribute_id: attr, base, modifiers: mods });
    }
    (id, snaps)
}

// ---------------------------------------------------------------------------
// set_entity_data
// ---------------------------------------------------------------------------

/// One packed item: index + a primitive payload the tests can assert on.
/// Composite serializers (component / item stack / particle / villager data /
/// resolvable profile) need the registry- or codec-level surface of L2/L5 and
/// are left as raw-value passthrough here.
#[derive(Debug, Clone, PartialEq)]
pub enum MetadataValue {
    Byte(i8),
    Int(i32),
    Long(i64),
    Float(f32),
    Str(String),
    Bool(bool),
    BlockPos(crate::core::BlockPos),
    OptionalBlockPos(Option<crate::core::BlockPos>),
    Direction(u8),
    OptionalEntityRef(Option<u32>),
    BlockState(u32),
    OptionalBlockState(Option<u32>),
    Pose(u8),
    OptionalUnsignedInt(Option<u32>),
    Vector3(f32, f32, f32),
    Quaternion(f32, f32, f32, f32),
    Rotations(i16, i16),
    HumanoidArm(u8),
    DyeColor(u8),
    Variant(u32), // holder-variant / entity-state ordinals
}

pub struct PackedItem {
    pub index: u8,
    pub value: MetadataValue,
}

fn write_metadata_value(buf: &mut Vec<u8>, v: &MetadataValue) {
    match v {
        MetadataValue::Byte(b) => buf.push(*b as u8),
        MetadataValue::Int(i) => write_varint(buf, *i as u32),
        MetadataValue::Long(l) => write_varlong(buf, *l),
        MetadataValue::Float(f) => write_float_be(buf, *f),
        MetadataValue::Str(s) => write_identifier(buf, s),
        MetadataValue::Bool(b) => buf.push(*b as u8),
        MetadataValue::Rotations(x, y) => {
            write_i16_be(buf, *x);
            write_i16_be(buf, *y);
        }
        MetadataValue::BlockPos(p) => write_varlong(buf, p.to_long()),
        MetadataValue::OptionalBlockPos(p) => match p {
            None => buf.push(0),
            Some(b) => {
                buf.push(1);
                write_varlong(buf, b.to_long());
            }
        },
        MetadataValue::Direction(d) => buf.push(*d),
        MetadataValue::OptionalEntityRef(r) => match r {
            None => buf.push(0),
            Some(id) => {
                buf.push(1);
                write_varint(buf, *id);
            }
        },
        MetadataValue::BlockState(s) => write_varint(buf, *s),
        MetadataValue::OptionalBlockState(s) => match s {
            None => buf.push(0),
            Some(id) => {
                buf.push(1);
                write_varint(buf, *id);
            }
        },
        MetadataValue::Pose(p) => buf.push(*p),
        MetadataValue::OptionalUnsignedInt(i) => match i {
            None => buf.push(0),
            Some(v) => {
                buf.push(1);
                write_varint(buf, *v);
            }
        },
        MetadataValue::Vector3(x, y, z) => {
            write_float_be(buf, *x);
            write_float_be(buf, *y);
            write_float_be(buf, *z);
        }
        MetadataValue::Quaternion(x, y, z, w) => {
            write_float_be(buf, *x);
            write_float_be(buf, *y);
            write_float_be(buf, *z);
            write_float_be(buf, *w);
        }
        MetadataValue::HumanoidArm(a) => buf.push(*a),
        MetadataValue::DyeColor(c) => buf.push(*c),
        MetadataValue::Variant(v) => write_varint(buf, *v),
    }
}

fn read_metadata_value(buf: &[u8], off: &mut usize, reg: &EntityDataSerializerRegistry, index: u8) -> MetadataValue {
    let kind = reg.by_id(index as usize).map(|s| s.kind).expect("metadata index out of serializer range");
    use crate::entity_data::MetadataKind as K;
    match kind {
        K::Byte => MetadataValue::Byte(read_u8(buf, off) as i8),
        K::VarInt => MetadataValue::Int(read_varint(buf, off) as i32),
        K::VarLong => MetadataValue::Long(read_varint64(buf, off) as i64),
        K::Float => MetadataValue::Float(read_float_be(buf, off)),
        K::String => MetadataValue::Str(read_identifier(buf, off)),
        K::Boolean => MetadataValue::Bool(read_u8(buf, off) != 0),
        K::Rotations => {
            let x = read_i16_be(buf, off);
            let y = read_i16_be(buf, off);
            MetadataValue::Rotations(x, y)
        }
        K::BlockPos => MetadataValue::BlockPos(crate::core::BlockPos::from_long(read_varint64(buf, off) as i64)),
        K::OptionalBlockPos => {
            let present = read_u8(buf, off) != 0;
            if present {
                MetadataValue::OptionalBlockPos(Some(crate::core::BlockPos::from_long(read_varint64(buf, off) as i64)))
            } else {
                MetadataValue::OptionalBlockPos(None)
            }
        }
        K::Direction => MetadataValue::Direction(read_u8(buf, off)),
        K::OptionalEntityReference => {
            let present = read_u8(buf, off) != 0;
            if present {
                MetadataValue::OptionalEntityRef(Some(read_varint(buf, off)))
            } else {
                MetadataValue::OptionalEntityRef(None)
            }
        }
        K::BlockState => MetadataValue::BlockState(read_varint(buf, off)),
        K::OptionalBlockState => {
            let present = read_u8(buf, off) != 0;
            if present {
                MetadataValue::OptionalBlockState(Some(read_varint(buf, off)))
            } else {
                MetadataValue::OptionalBlockState(None)
            }
        }
        K::Pose => MetadataValue::Pose(read_u8(buf, off)),
        K::OptionalUnsignedInt => {
            let present = read_u8(buf, off) != 0;
            if present {
                MetadataValue::OptionalUnsignedInt(Some(read_varint(buf, off)))
            } else {
                MetadataValue::OptionalUnsignedInt(None)
            }
        }
        K::Vector3 => {
            let x = read_float_be(buf, off);
            let y = read_float_be(buf, off);
            let z = read_float_be(buf, off);
            MetadataValue::Vector3(x, y, z)
        }
        K::Quaternion => {
            let x = read_float_be(buf, off);
            let y = read_float_be(buf, off);
            let z = read_float_be(buf, off);
            let w = read_float_be(buf, off);
            MetadataValue::Quaternion(x, y, z, w)
        }
        K::HumanoidArm => MetadataValue::HumanoidArm(read_u8(buf, off)),
        K::DyeColor => MetadataValue::DyeColor(read_u8(buf, off)),
        // variant holders and state enums are varint ordinals on the wire
        K::HolderVariant | K::EntityState => MetadataValue::Variant(read_varint(buf, off)),
        // composite codecs — registry/codec-level surface, kept as raw bytes
        // is out of scope for this module; callers must not encode them.
        _ => panic!("set_entity_data: serializer {index} has a composite codec not modeled here"),
    }
}

/// [varint id] then items, then a 0xFF terminator (EOF_MARKER).
pub fn encode_set_entity_data(entity_id: u32, items: &[PackedItem]) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, entity_id);
    for it in items {
        out.push(it.index);
        write_metadata_value(&mut out, &it.value);
    }
    out.push(0xFF);
    out
}

/// Decode until the 0xFF EOF_MARKER. Returns (id, items).
pub fn decode_set_entity_data(buf: &[u8], off: &mut usize, reg: &EntityDataSerializerRegistry) -> (u32, Vec<PackedItem>) {
    let id = read_varint(buf, off);
    let mut items = Vec::new();
    loop {
        let index = read_u8(buf, off);
        if index == 0xFF {
            break;
        }
        items.push(PackedItem { index, value: read_metadata_value(buf, off, reg, index) });
    }
    (id, items)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reg() -> EntityDataSerializerRegistry {
        EntityDataSerializerRegistry::builtin()
    }

    #[test]
    fn teleport_round_trip() {
        let pos = Vec3::new(100.0, 64.0, -200.0);
        let delta = Vec3::new(0.0, 0.0, 0.0);
        let rel = 1 << Relative::Y_ROT | 1 << Relative::X_ROT; // ROTATION set
        let buf = encode_teleport_entity(9, &pos, &delta, 90.0, 0.0, rel, false);
        assert_eq!(buf.len(), 1 + 6 * 8 + 2 * 4 + 4 + 1);
        let mut off = 0;
        let (id, p, d, yr, xr, r, og) = decode_teleport_entity(&buf, &mut off);
        assert_eq!(id, 9);
        assert_eq!(p, pos);
        assert_eq!(d, delta);
        assert_eq!((yr, xr), (90.0, 0.0));
        assert_eq!(r, rel);
        assert!(!og);
        assert_eq!(off, buf.len());
    }

    #[test]
    fn attributes_round_trip() {
        let snaps = vec![
            AttributeSnapshot { attribute_id: 4, base: 20.0, modifiers: vec![] },
            AttributeSnapshot {
                attribute_id: 11,
                base: 0.10000000149011612,
                modifiers: vec![
                    AttributeModifier { id: "minecraft:sprint_speed".into(), amount: 0.30000001192092896, operation: 1 },
                    AttributeModifier { id: "custom:boost".into(), amount: 1.5, operation: 0 },
                ],
            },
        ];
        let buf = encode_update_attributes(42, &snaps);
        let mut off = 0;
        let (id, out) = decode_update_attributes(&buf, &mut off);
        assert_eq!(id, 42);
        assert_eq!(out, snaps);
        assert_eq!(off, buf.len());
    }

    #[test]
    fn entity_data_primitives_round_trip() {
        let r = reg();
        let items = vec![
            PackedItem { index: 0, value: MetadataValue::Byte(7) },                 // BYTE
            PackedItem { index: 1, value: MetadataValue::Int(300) },                // INT
            PackedItem { index: 2, value: MetadataValue::Long(1 << 32) },           // LONG
            PackedItem { index: 3, value: MetadataValue::Float(1.5) },              // FLOAT
            PackedItem { index: 4, value: MetadataValue::Str("hello".into()) },     // STRING
            PackedItem { index: 8, value: MetadataValue::Bool(true) },              // BOOLEAN
            PackedItem { index: 9, value: MetadataValue::Rotations(16, 90) },       // ROTATIONS
            PackedItem { index: 10, value: MetadataValue::BlockPos(crate::core::BlockPos::new(1, 2, 3)) }, // BLOCK_POS
            PackedItem { index: 11, value: MetadataValue::OptionalBlockPos(None) }, // OPTIONAL_BLOCK_POS
            PackedItem { index: 12, value: MetadataValue::Direction(3) },           // DIRECTION
            PackedItem { index: 13, value: MetadataValue::OptionalEntityRef(Some(5)) }, // OPT_LIVING_ENTITY_REF
            PackedItem { index: 14, value: MetadataValue::BlockState(1234) },       // BLOCK_STATE
            PackedItem { index: 20, value: MetadataValue::Pose(2) },                // POSE
            PackedItem { index: 19, value: MetadataValue::OptionalUnsignedInt(None) }, // OPT_UNSIGNED_INT
            PackedItem { index: 39, value: MetadataValue::Vector3(1.0, 2.0, 3.0) }, // VECTOR3
            PackedItem { index: 40, value: MetadataValue::Quaternion(0.5, 0.5, 0.5, 0.5) }, // QUATERNION
            PackedItem { index: 42, value: MetadataValue::HumanoidArm(0) },         // HUMANOID_ARM
            PackedItem { index: 43, value: MetadataValue::DyeColor(14) },           // DYE_COLOR
            PackedItem { index: 21, value: MetadataValue::Variant(3) },             // CAT_VARIANT (holder-variant)
            PackedItem { index: 35, value: MetadataValue::Variant(0) },             // SNIFFER_STATE (entity-state)
        ];
        // sanity: the serializer names behind the indices we used
        assert_eq!(r.by_id(20).unwrap().name, "POSE");
        assert_eq!(r.by_id(19).unwrap().name, "OPTIONAL_UNSIGNED_INT");
        assert_eq!(r.by_id(39).unwrap().name, "VECTOR3");
        assert_eq!(r.by_id(40).unwrap().name, "QUATERNION");
        assert_eq!(r.by_id(42).unwrap().name, "HUMANOID_ARM");
        assert_eq!(r.by_id(43).unwrap().name, "DYE_COLOR");
        assert_eq!(r.by_id(21).unwrap().kind, crate::entity_data::MetadataKind::HolderVariant);

        let buf = encode_set_entity_data(7, &items);
        assert!(buf.last() == Some(&0xFF), "must end with EOF_MARKER");
        let mut off = 0;
        let (id, out) = decode_set_entity_data(&buf, &mut off, &r);
        assert_eq!(id, 7);
        assert_eq!(out.len(), items.len());
        for (a, b) in out.iter().zip(items.iter()) {
            assert_eq!(a.index, b.index);
            assert_eq!(a.value, b.value, "index {}", b.index);
        }
        assert_eq!(off, buf.len());
    }

    #[test]
    fn optional_block_pos_some_round_trip() {
        let r = reg();
        let items = vec![PackedItem { index: 11, value: MetadataValue::OptionalBlockPos(Some(crate::core::BlockPos::new(-5, 63, 12))) }];
        let buf = encode_set_entity_data(1, &items);
        let mut off = 0;
        let (_, out) = decode_set_entity_data(&buf, &mut off, &r);
        assert_eq!(out[0].value, MetadataValue::OptionalBlockPos(Some(crate::core::BlockPos::new(-5, 63, 12))));
    }
}
