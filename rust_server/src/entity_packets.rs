//! Entity sync packet codecs (L5-503, first batch), replicated from
//! `ClientboundAddEntityPacket` + `LpVec3` (decompiled server-26.3.jar).
//!
//! Evidence (work/FINDINGS_LEDGER.md E34):
//!  - add_entity wire (ClientboundAddEntityPacket.write L81-94):
//!    [id:varint][uuid:16B][entity type:registry varint][x,y,z:double BE ×3]
//!    [movement:LpVec3][xRot,yRot,yHeadRot:byte ×3 (packed degrees)]
//!    [data:varint].
//!  - LpVec3 (network/LpVec3.java): 6-byte "long pair" with optional scale
//!    varint. Byte0==0 → Vec3.ZERO (absmax < 2^-15). Otherwise the 48-bit
//!    buffer carries 15 magnitude bits per axis (X@bit3, Y@bit18, Z@bit33)
//!    plus a 3-bit scale (byte0 & 3); when ceil(absmax) is not a multiple of
//!    4 the CONTINUATION_FLAG (bit2) is set and scale>>2 follows as a varint
//!    (full 6-bit scale). pack(d) = round((d/2 + 1/2) × 32766);
//!    unpack(v) = (min(v & 32767, 32766) × 2 / 32766) − 1; value = unpack × scale.
//!    sanitize: NaN → 0, clamp ±1.7179869183E10 (2^34−2).
//!  - Rotations are stored as packed degrees (Mth.packDegrees: deg×256/360).
//!  - Entity type ids come from the L2 entity registry (161 types, E18).

use crate::entity_types::ENTITY_TYPES;
use crate::protocol::{read_varint, write_varint};

pub const LP_ABS_MAX: f64 = 1.7179869183e10;
pub const LP_ABS_MIN: f64 = 3.051944088384301e-5; // 2^-15
const MAX_QUANTIZED: f64 = 32766.0;

fn sanitize(v: f64) -> f64 {
    if v.is_nan() {
        return 0.0;
    }
    v.clamp(-LP_ABS_MAX, LP_ABS_MAX)
}

fn pack_component(value: f64) -> u64 {
    ((value * 0.5 + 0.5) * MAX_QUANTIZED).round() as u64
}

fn unpack_component(value: u64) -> f64 {
    ((value & 32767).min(32766) as f64 * 2.0 / MAX_QUANTIZED) - 1.0
}

/// LpVec3.write (LpVec3.java L35-56).
pub fn lp_vec3_encode(buf: &mut Vec<u8>, x: f64, y: f64, z: f64) {
    let x = sanitize(x);
    let y = sanitize(y);
    let z = sanitize(z);
    let absmax = x.abs().max(y.abs()).max(z.abs());
    if absmax < LP_ABS_MIN {
        buf.push(0);
        return;
    }
    let scale = absmax.ceil() as u64;
    // Java: isPartial = (scale & 3) != scale — true for every scale >= 4
    let is_partial = scale >= 4;
    let markers = if is_partial { (scale % 4) | 4 } else { scale };
    let xn = pack_component(x / scale as f64) << 3;
    let yn = pack_component(y / scale as f64) << 18;
    let zn = pack_component(z / scale as f64) << 33;
    let buffer = markers | xn | yn | zn;
    buf.push(buffer as u8);
    buf.push((buffer >> 8) as u8);
    buf.extend_from_slice(&((buffer >> 16) as u32).to_be_bytes());
    if is_partial {
        write_varint(buf, (scale >> 2) as u32);
    }
}

/// LpVec3.read (LpVec3.java L25-33).
pub fn lp_vec3_decode(buf: &[u8], off: &mut usize) -> (f64, f64, f64) {
    let lowest = buf[*off] as u32;
    *off += 1;
    if lowest == 0 {
        return (0.0, 0.0, 0.0);
    }
    let middle = buf[*off] as u32;
    *off += 1;
    let highest = u32::from_be_bytes(buf[*off..*off + 4].try_into().unwrap()) as u64;
    *off += 4;
    let buffer = (highest << 16) | ((middle as u64) << 8) | lowest as u64;
    let mut scale = (lowest & 3) as u64;
    if lowest & 4 == 4 {
        scale |= (read_varint(buf, off) as u64) << 2;
    }
    let s = scale as f64;
    (
        unpack_component(buffer >> 3) * s,
        unpack_component(buffer >> 18) * s,
        unpack_component(buffer >> 33) * s,
    )
}

/// Mth.packDegrees: degrees → 0..255 byte.
///
/// E148: 负数必须先转 `i32` 再 `& 0xFF`。Rust 的 `f32 as u16` 对负数是
/// **饱和到 0**（不是 Java 的 byte 截断），会让矿车下坡的 `xRot = -45°`
/// 在线上变成 0。
#[inline]
pub fn pack_degrees(degrees: f32) -> u8 {
    ((degrees * 256.0 / 360.0) as i32 & 0xFF) as u8
}

/// Mth.unpackDegrees.
#[inline]
pub fn unpack_degrees(packed: u8) -> f32 {
    packed as f32 * 360.0 / 256.0
}

#[derive(Debug, Clone, PartialEq)]
pub struct AddEntityPacket {
    pub id: u32,
    pub uuid: [u8; 16],
    pub entity_type_id: u32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub movement: (f64, f64, f64),
    pub x_rot: u8,
    pub y_rot: u8,
    pub y_head_rot: u8,
    pub data: u32,
}

impl AddEntityPacket {
    pub fn encode(&self, buf: &mut Vec<u8>) {
        write_varint(buf, self.id);
        buf.extend_from_slice(&self.uuid);
        write_varint(buf, self.entity_type_id);
        buf.extend_from_slice(&self.x.to_be_bytes());
        buf.extend_from_slice(&self.y.to_be_bytes());
        buf.extend_from_slice(&self.z.to_be_bytes());
        lp_vec3_encode(buf, self.movement.0, self.movement.1, self.movement.2);
        buf.push(self.x_rot);
        buf.push(self.y_rot);
        buf.push(self.y_head_rot);
        write_varint(buf, self.data);
    }

    pub fn decode(buf: &[u8], off: &mut usize) -> AddEntityPacket {
        let id = read_varint(buf, off);
        let mut uuid = [0u8; 16];
        uuid.copy_from_slice(&buf[*off..*off + 16]);
        *off += 16;
        let entity_type_id = read_varint(buf, off);
        let read_d = |buf: &[u8], off: &mut usize| -> f64 {
            let v = f64::from_be_bytes(buf[*off..*off + 8].try_into().unwrap());
            *off += 8;
            v
        };
        let x = read_d(buf, off);
        let y = read_d(buf, off);
        let z = read_d(buf, off);
        let movement = lp_vec3_decode(buf, off);
        let x_rot = buf[*off];
        *off += 1;
        let y_rot = buf[*off];
        *off += 1;
        let y_head_rot = buf[*off];
        *off += 1;
        let data = read_varint(buf, off);
        AddEntityPacket { id, uuid, entity_type_id, x, y, z, movement, x_rot, y_rot, y_head_rot, data }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lp_zero_shortcut() {
        let mut buf = Vec::new();
        lp_vec3_encode(&mut buf, 0.0, 0.0, 0.0);
        assert_eq!(buf, vec![0]);
        let mut off = 0;
        assert_eq!(lp_vec3_decode(&buf, &mut off), (0.0, 0.0, 0.0));
        // tiny values below 2^-15 also collapse to zero
        lp_vec3_encode(&mut buf, 1e-6, -1e-6, 1e-6);
        assert_eq!(&buf[1..2], &[0]);
    }

    #[test]
    fn lp_round_trip_whole_scale() {
        let cases = [(1.0, 2.0, 3.0), (-4.0, 0.5, 10.0), (100.0, -200.0, 3.0)];
        for (x, y, z) in cases {
            let mut buf = Vec::new();
            lp_vec3_encode(&mut buf, x, y, z);
            let mut off = 0;
            let (bx, by, bz) = lp_vec3_decode(&buf, &mut off);
            assert!((bx - x).abs() < 1.0, "x {bx} vs {x}");
            assert!((by - y).abs() < 1.0, "y {by} vs {y}");
            assert!((bz - z).abs() < 1.0, "z {bz} vs {z}");
        }
    }

    #[test]
    fn lp_partial_scale_continuation() {
        // absmax 5.3 → scale 6 (not multiple of 4) → continuation varint
        let mut buf = Vec::new();
        lp_vec3_encode(&mut buf, 5.3, -1.2, 0.0);
        assert!(buf[0] & 4 == 4, "continuation flag must be set");
        assert!(buf.len() > 6);
        let mut off = 0;
        let (x, y, z) = lp_vec3_decode(&buf, &mut off);
        assert!((x - 5.3).abs() < 1.0);
        assert!((y + 1.2).abs() < 1.0);
        assert_eq!(z, 0.0);
    }

    #[test]
    fn lp_nan_and_clamp() {
        let mut buf = Vec::new();
        lp_vec3_encode(&mut buf, f64::NAN, 1.0, 2.0);
        let mut off = 0;
        let (x, _, _) = lp_vec3_decode(&buf, &mut off);
        assert_eq!(x, 0.0);
        lp_vec3_encode(&mut buf, 1e12, 0.0, 0.0);
        let mut off = 0;
        let (x, _, _) = lp_vec3_decode(&buf, &mut off);
        assert!(x <= LP_ABS_MAX);
    }

    #[test]
    fn packed_degrees_round_trip() {
        for deg in [0.0f32, 45.0, 90.0, 180.0, 270.0, 359.0] {
            let packed = pack_degrees(deg);
            let back = unpack_degrees(packed);
            assert!((back - deg).abs() < 2.0, "{back} vs {deg}");
        }
    }

    #[test]
    fn negative_degrees_wrap_like_java_bytes() {
        // E148：-45° → 224（矿车下坡的 xRot）。
        assert_eq!(pack_degrees(-45.0), 224);
        assert_eq!(pack_degrees(-90.0), 192);
    }

    #[test]
    fn add_entity_round_trip() {
        let mut uuid = [0u8; 16];
        uuid[0..8].copy_from_slice(&123456789u64.to_be_bytes());
        uuid[8..16].copy_from_slice(&987654321u64.to_be_bytes());
        // entity type 118 = skeleton (L2 registry)
        let p = AddEntityPacket {
            id: 42,
            uuid,
            entity_type_id: 118,
            x: 100.5,
            y: 64.0,
            z: -200.25,
            movement: (1.5, 0.2, -0.7),
            x_rot: pack_degrees(180.0),
            y_rot: pack_degrees(90.0),
            y_head_rot: pack_degrees(45.0),
            data: 0,
        };
        assert_eq!(ENTITY_TYPES.by_id(118).unwrap().path, "skeleton");
        let mut buf = Vec::new();
        p.encode(&mut buf);
        let mut off = 0;
        let back = AddEntityPacket::decode(&buf, &mut off);
        assert_eq!(back.id, 42);
        assert_eq!(back.uuid, uuid);
        assert_eq!(back.entity_type_id, 118);
        assert_eq!(back.x, 100.5);
        assert_eq!(back.y, 64.0);
        assert_eq!(back.z, -200.25);
        assert!((back.movement.0 - 1.5).abs() < 1.0);
        assert!((back.movement.1 - 0.2).abs() < 1.0);
        assert!((back.movement.2 + 0.7).abs() < 1.0);
        assert_eq!((back.x_rot, back.y_rot, back.y_head_rot), (128, 64, 32));
        assert_eq!(off, buf.len());
    }
}
