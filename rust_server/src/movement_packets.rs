//! L5-503 movement sync — the six movement packet variants (decompiled
//! server-26.3.jar):
//!
//! * clientbound `move_entity_pos` / `move_entity_pos_rot` / `move_entity_rot`
//!   — VecDelta 1:4096 fixed-point deltas (shorts), stepCount packed into the
//!   property varint, `Rot` carries a plain boolean instead.
//! * serverbound `move_player_pos` / `move_player_pos_rot` / `move_player_rot`
//!   / `move_player_status_only` — absolute doubles/floats + a flags byte
//!   (bit0 on-ground, bit1 horizontal-collision; the 26.3 `StatusOnly` sends
//!   the flags byte alone).

use crate::core::Vec3;
use crate::protocol::{read_varint, write_varint};

/// VecDelta truncation constant (VecDeltaCodec.TRUNCATION_STEPS).
pub const TRUNCATION_STEPS: f64 = 4096.0;

/// VecDeltaCodec.encode(v) == Math.round(v * 4096).
pub fn vec_delta_encode(value: f64) -> f64 {
    (value * TRUNCATION_STEPS).round()
}

/// VecDeltaCodec.decode(v) == v / 4096.
pub fn vec_delta_decode(value: f64) -> f64 {
    value / TRUNCATION_STEPS
}

/// VecDeltaCodec.isDeltaTooBig — any axis outside short range forces the
/// base back to ZERO (absolute re-send).
pub fn is_delta_too_big(xa: f64, ya: f64, za: f64) -> bool {
    xa < -32768.0 || xa > 32767.0 || ya < -32768.0 || ya > 32767.0 || za < -32768.0 || za > 32767.0
}

/// Per-axis delta in truncation units. 0.0 on an axis means "no delta"
/// (the base value is kept) — mirroring VecDeltaCodec.decode's zero-check.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AxisDeltas {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl AxisDeltas {
    pub fn from_base_to(base: &Vec3, target: &Vec3) -> Option<Self> {
        let x = vec_delta_encode(target.x - base.x);
        let y = vec_delta_encode(target.y - base.y);
        let z = vec_delta_encode(target.z - base.z);
        if is_delta_too_big(x, y, z) {
            None
        } else {
            Some(AxisDeltas { x, y, z })
        }
    }
}

/// packProperties: (onGround ? 1 : 0) | (stepCount << 1).
pub fn pack_properties(on_ground: bool, step_count: u32) -> u32 {
    (if on_ground { 1 } else { 0 }) | (step_count << 1)
}

/// unpackStepCount: properties >>> 1.
pub fn unpack_step_count(properties: u32) -> u32 {
    properties >> 1
}

/// unpackOnGround: (properties & 1) != 0.
pub fn unpack_on_ground(properties: u32) -> bool {
    properties & 1 != 0
}

/// packFlags (serverbound): bit0 on-ground, bit1 horizontal-collision.
pub fn pack_move_flags(on_ground: bool, horizontal_collision: bool) -> u8 {
    let mut f: u8 = 0;
    if on_ground {
        f |= 1;
    }
    if horizontal_collision {
        f |= 2;
    }
    f
}

// module-local fixed-width helpers (project convention: inline BE)
fn write_i16_be(buf: &mut Vec<u8>, v: i16) {
    buf.extend_from_slice(&v.to_be_bytes());
}
fn read_i16_be(buf: &[u8], off: &mut usize) -> i16 {
    let v = i16::from_be_bytes(buf[*off..*off + 2].try_into().unwrap());
    *off += 2;
    v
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
fn read_u8(buf: &[u8], off: &mut usize) -> u8 {
    let v = buf[*off];
    *off += 1;
    v
}

// ---------------------------------------------------------------------------
// clientbound wire format
// ---------------------------------------------------------------------------

/// Encode a VecDelta body only (no properties varint — the caller packs
/// stepCount into properties separately). Linear = 3 shorts; Stepped(n) =
/// n × (varint ticks + 3 shorts).
pub fn encode_vec_delta_wire(d: &AxisDeltas, stepped: Option<usize>) -> Vec<u8> {
    let mut out = Vec::new();
    match stepped {
        None => {
            write_i16_be(&mut out, d.x as i16);
            write_i16_be(&mut out, d.y as i16);
            write_i16_be(&mut out, d.z as i16);
        }
        Some(n) => {
            for _ in 0..n {
                write_varint(&mut out, 1);
                write_i16_be(&mut out, d.x as i16);
                write_i16_be(&mut out, d.y as i16);
                write_i16_be(&mut out, d.z as i16);
            }
        }
    }
    out
}

/// Decode a VecDelta body. `step_count` comes from the properties varint;
/// 0 → one linear delta, n → n stepped deltas (ticks dropped here).
pub fn decode_vec_delta_wire(buf: &[u8], off: &mut usize, step_count: u32) -> Vec<(f64, f64, f64)> {
    let mut out = Vec::new();
    if step_count == 0 {
        let xa = read_i16_be(buf, off) as f64;
        let ya = read_i16_be(buf, off) as f64;
        let za = read_i16_be(buf, off) as f64;
        out.push((xa, ya, za));
    } else {
        for _ in 0..step_count {
            let _ticks = read_varint(buf, off);
            let xa = read_i16_be(buf, off) as f64;
            let ya = read_i16_be(buf, off) as f64;
            let za = read_i16_be(buf, off) as f64;
            out.push((xa, ya, za));
        }
    }
    out
}

/// Full `move_entity_pos` encode: [varint id][varint props][VecDelta].
pub fn encode_move_entity_pos(entity_id: u32, on_ground: bool, d: &AxisDeltas) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, entity_id);
    write_varint(&mut out, pack_properties(on_ground, 0));
    write_i16_be(&mut out, d.x as i16);
    write_i16_be(&mut out, d.y as i16);
    write_i16_be(&mut out, d.z as i16);
    out
}

/// Full `move_entity_pos_rot` encode: pos + [byte yRot][byte xRot].
pub fn encode_move_entity_pos_rot(entity_id: u32, on_ground: bool, d: &AxisDeltas, y_rot: u8, x_rot: u8) -> Vec<u8> {
    let mut out = encode_move_entity_pos(entity_id, on_ground, d);
    out.push(y_rot);
    out.push(x_rot);
    out
}

/// Full `move_entity_rot` encode: [varint id][bool onGround][byte yRot][byte xRot].
pub fn encode_move_entity_rot(entity_id: u32, on_ground: bool, y_rot: u8, x_rot: u8) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, entity_id);
    out.push(on_ground as u8);
    out.push(y_rot);
    out.push(x_rot);
    out
}

/// Decode any of the three move_entity variants. Returns (entity, props,
/// deltas, yRot, xRot). yRot/xRot are only present for pos_rot/rot.
pub fn decode_move_entity(buf: &[u8], off: &mut usize, variant: &str) -> (u32, u32, Option<Vec<(f64, f64, f64)>>, Option<(u8, u8)>) {
    let id = read_varint(buf, off);
    match variant {
        "move_entity_rot" => {
            let og = read_u8(buf, off) != 0;
            let y = read_u8(buf, off);
            let x = read_u8(buf, off);
            (id, pack_properties(og, 0), None, Some((y, x)))
        }
        _ => {
            let props = read_varint(buf, off);
            let steps = unpack_step_count(props);
            let deltas = decode_vec_delta_wire(buf, off, steps);
            let rot = if variant == "move_entity_pos_rot" {
                let y = read_u8(buf, off);
                let x = read_u8(buf, off);
                Some((y, x))
            } else {
                None
            };
            (id, props, Some(deltas), rot)
        }
    }
}

// ---------------------------------------------------------------------------
// serverbound wire format
// ---------------------------------------------------------------------------

/// `move_player_pos`: [double x][double y][double z][byte flags].
pub fn encode_move_player_pos(p: &Vec3, flags: u8) -> Vec<u8> {
    let mut out = Vec::new();
    write_double_be(&mut out, p.x);
    write_double_be(&mut out, p.y);
    write_double_be(&mut out, p.z);
    out.push(flags);
    out
}

/// `move_player_pos_rot`: [double x][double y][double z][float yRot][float xRot][byte flags]
/// (Java write() ordering: doubles, floats, then flags).
pub fn encode_move_player_pos_rot(p: &Vec3, y_rot: f32, x_rot: f32, flags: u8) -> Vec<u8> {
    let mut out = Vec::new();
    write_double_be(&mut out, p.x);
    write_double_be(&mut out, p.y);
    write_double_be(&mut out, p.z);
    write_float_be(&mut out, y_rot);
    write_float_be(&mut out, x_rot);
    out.push(flags);
    out
}

/// `move_player_rot`: [float yRot][float xRot][byte flags].
pub fn encode_move_player_rot(y_rot: f32, x_rot: f32, flags: u8) -> Vec<u8> {
    let mut out = Vec::new();
    write_float_be(&mut out, y_rot);
    write_float_be(&mut out, x_rot);
    out.push(flags);
    out
}

/// `move_player_status_only`: [byte flags].
pub fn encode_move_player_status_only(flags: u8) -> Vec<u8> {
    vec![flags]
}

/// Decode serverbound move_player_pos: (pos, on_ground, h_collision).
pub fn decode_move_player_pos(buf: &[u8], off: &mut usize) -> (Vec3, bool, bool) {
    let x = read_double_be(buf, off);
    let y = read_double_be(buf, off);
    let z = read_double_be(buf, off);
    let f = read_u8(buf, off);
    (Vec3::new(x, y, z), f & 1 != 0, f & 2 != 0)
}

/// Decode serverbound move_player_pos_rot.
pub fn decode_move_player_pos_rot(buf: &[u8], off: &mut usize) -> (Vec3, f32, f32, bool, bool) {
    let x = read_double_be(buf, off);
    let y = read_double_be(buf, off);
    let z = read_double_be(buf, off);
    let yr = read_float_be(buf, off);
    let xr = read_float_be(buf, off);
    let f = read_u8(buf, off);
    (Vec3::new(x, y, z), yr, xr, f & 1 != 0, f & 2 != 0)
}

/// Decode serverbound move_player_rot.
pub fn decode_move_player_rot(buf: &[u8], off: &mut usize) -> (f32, f32, bool, bool) {
    let yr = read_float_be(buf, off);
    let xr = read_float_be(buf, off);
    let f = read_u8(buf, off);
    (yr, xr, f & 1 != 0, f & 2 != 0)
}

/// Decode serverbound move_player_status_only.
pub fn decode_move_player_status_only(buf: &[u8], off: &mut usize) -> (bool, bool) {
    let f = read_u8(buf, off);
    (f & 1 != 0, f & 2 != 0)
}

/// Checked serverbound movement packet projection. The flag byte uses the
/// 26.3 layout: bit 0 on-ground, bit 1 horizontal-collision; other bits are
/// ignored just as the packet accessors ignore them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MovePlayerReport {
    pub position: Option<Vec3>,
    pub rotation: Option<(f32, f32)>, // (yRot, xRot)
    pub on_ground: bool,
    pub horizontal_collision: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MovePlayerDecodeError {
    UnknownPacket,
    Truncated,
    TrailingBytes,
    InvalidValues,
}

/// Decode the four protocol-777 movement packet bodies without panicking on a
/// short payload. Native `containsInvalidValues` rejects xyz NaN and non-finite
/// rotations; position infinities are intentionally retained for the native
/// coordinate clamps below.
pub fn decode_move_player_checked(
    packet_id: u32,
    buf: &[u8],
) -> Result<MovePlayerReport, MovePlayerDecodeError> {
    use crate::game_packets_data::{
        SB_MOVE_PLAYER_POS, SB_MOVE_PLAYER_POS_ROT, SB_MOVE_PLAYER_ROT,
        SB_MOVE_PLAYER_STATUS_ONLY,
    };

    let mut off = 0;
    let report = match packet_id {
        SB_MOVE_PLAYER_POS => {
            if buf.len() < 25 { return Err(MovePlayerDecodeError::Truncated); }
            if buf.len() > 25 { return Err(MovePlayerDecodeError::TrailingBytes); }
            let (position, on_ground, horizontal_collision) = decode_move_player_pos(buf, &mut off);
            MovePlayerReport { position: Some(position), rotation: None, on_ground, horizontal_collision }
        }
        SB_MOVE_PLAYER_POS_ROT => {
            if buf.len() < 33 { return Err(MovePlayerDecodeError::Truncated); }
            if buf.len() > 33 { return Err(MovePlayerDecodeError::TrailingBytes); }
            let (position, yaw, pitch, on_ground, horizontal_collision) =
                decode_move_player_pos_rot(buf, &mut off);
            MovePlayerReport { position: Some(position), rotation: Some((yaw, pitch)), on_ground, horizontal_collision }
        }
        SB_MOVE_PLAYER_ROT => {
            if buf.len() < 9 { return Err(MovePlayerDecodeError::Truncated); }
            if buf.len() > 9 { return Err(MovePlayerDecodeError::TrailingBytes); }
            let (yaw, pitch, on_ground, horizontal_collision) = decode_move_player_rot(buf, &mut off);
            MovePlayerReport { position: None, rotation: Some((yaw, pitch)), on_ground, horizontal_collision }
        }
        SB_MOVE_PLAYER_STATUS_ONLY => {
            if buf.is_empty() { return Err(MovePlayerDecodeError::Truncated); }
            if buf.len() > 1 { return Err(MovePlayerDecodeError::TrailingBytes); }
            let (on_ground, horizontal_collision) = decode_move_player_status_only(buf, &mut off);
            MovePlayerReport { position: None, rotation: None, on_ground, horizontal_collision }
        }
        _ => return Err(MovePlayerDecodeError::UnknownPacket),
    };

    if report.position.as_ref().is_some_and(|p| p.x.is_nan() || p.y.is_nan() || p.z.is_nan())
        || report.rotation.is_some_and(|(yaw, pitch)| !yaw.is_finite() || !pitch.is_finite())
    {
        return Err(MovePlayerDecodeError::InvalidValues);
    }
    Ok(report)
}

/// ServerGamePacketListenerImpl.handlePlayerPositionChange coordinate clamps.
pub fn clamp_native_player_position(position: Vec3) -> Vec3 {
    Vec3::new(
        position.x.clamp(-30_000_000.0, 30_000_000.0),
        position.y.clamp(-20_000_000.0, 20_000_000.0),
        position.z.clamp(-30_000_000.0, 30_000_000.0),
    )
}

/// Mth.wrapDegrees used before native movement handling.
pub fn wrap_native_rotation(degrees: f32) -> f32 {
    let mut wrapped = degrees % 360.0;
    if wrapped >= 180.0 {
        wrapped -= 360.0;
    }
    if wrapped < -180.0 {
        wrapped += 360.0;
    }
    wrapped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_math() {
        assert_eq!(vec_delta_encode(0.0), 0.0);
        assert_eq!(vec_delta_encode(1.25), 5120.0);
        assert_eq!(vec_delta_encode(-0.5), -2048.0);
        assert_eq!(vec_delta_decode(5120.0), 1.25);
        // encode/decode is lossy beyond the 1/4096 grid
        assert!((vec_delta_decode(vec_delta_encode(0.1)) - 0.1).abs() < 0.001);
    }

    #[test]
    fn too_big_forces_full_resend() {
        // 8.0 units * 4096 = 32768 > 32767 → out of short range
        assert!(is_delta_too_big(32768.0, 0.0, 0.0));
        assert!(!is_delta_too_big(32767.0, -32768.0, 0.0));
        assert!(AxisDeltas::from_base_to(&Vec3::new(0.0, 0.0, 0.0), &Vec3::new(8.0, 0.0, 0.0)).is_none());
        // -8.0 * 4096 = -32768 == the short minimum → still fits
        assert!(AxisDeltas::from_base_to(&Vec3::new(0.0, 0.0, 0.0), &Vec3::new(-8.0, 0.0, 0.0)).is_some());
    }

    #[test]
    fn properties_packing() {
        assert_eq!(pack_properties(false, 0), 0);
        assert_eq!(pack_properties(true, 0), 1);
        assert_eq!(pack_properties(false, 3), 6);
        assert_eq!(pack_properties(true, 3), 7);
        assert_eq!(unpack_step_count(7), 3);
        assert!(unpack_on_ground(7));
        assert!(!unpack_on_ground(6));
    }

    #[test]
    fn move_entity_pos_round_trip() {
        let base = Vec3::new(100.0, 64.0, -200.0);
        let target = Vec3::new(101.25, 64.0, -199.5);
        let d = AxisDeltas::from_base_to(&base, &target).unwrap();
        assert_eq!(d.x, 5120.0);
        assert_eq!(d.y, 0.0);
        assert_eq!(d.z, 2048.0);
        let buf = encode_move_entity_pos(42, true, &d);
        // [varint 42][varint props=1][0x1400][0x0000][0x0800]
        assert_eq!(buf, vec![42u8, 1, 0x14, 0x00, 0x00, 0x00, 0x08, 0x00]);
        let mut off = 0;
        let (id, props, deltas, rot) = decode_move_entity(&buf, &mut off, "move_entity_pos");
        assert_eq!(id, 42);
        assert_eq!(props, 1);
        assert!(rot.is_none());
        let dl = deltas.unwrap();
        assert_eq!(dl.len(), 1);
        // decode back through the base
        let (xa, ya, za) = dl[0];
        let pos = Vec3::new(
            if xa == 0.0 { base.x } else { vec_delta_decode(vec_delta_encode(base.x) + xa) },
            if ya == 0.0 { base.y } else { vec_delta_decode(vec_delta_encode(base.y) + ya) },
            if za == 0.0 { base.z } else { vec_delta_decode(vec_delta_encode(base.z) + za) },
        );
        assert_eq!(pos, target);
    }

    #[test]
    fn move_entity_rot_layout() {
        let buf = encode_move_entity_rot(7, false, 128, 0);
        assert_eq!(buf, vec![7u8, 0, 128, 0]);
        let mut off = 0;
        let (id, _, _, rot) = decode_move_entity(&buf, &mut off, "move_entity_rot");
        assert_eq!(id, 7);
        assert_eq!(rot, Some((128, 0)));
    }

    #[test]
    fn pos_rot_layout() {
        let d = AxisDeltas { x: 0.0, y: 128.0, z: 0.0 };
        let buf = encode_move_entity_pos_rot(1, false, &d, 0, 96);
        assert_eq!(buf, vec![1u8, 0, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0, 96]);
        let mut off = 0;
        let (_, props, deltas, rot) = decode_move_entity(&buf, &mut off, "move_entity_pos_rot");
        assert_eq!(props, 0);
        assert_eq!(deltas.unwrap()[0].1, 128.0);
        assert_eq!(rot, Some((0, 96)));
    }

    #[test]
    fn serverbound_layouts() {
        let p = Vec3::new(100.0, 64.0, -200.0);
        assert_eq!(pack_move_flags(true, true), 3);
        assert_eq!(pack_move_flags(true, false), 1);
        assert_eq!(pack_move_flags(false, true), 2);

        let buf = encode_move_player_pos(&p, 2);
        assert_eq!(buf.len(), 3 * 8 + 1);
        let mut off = 0;
        let (pos, og, hc) = decode_move_player_pos(&buf, &mut off);
        assert_eq!(pos, p);
        assert!(!og);
        assert!(hc);

        let buf = encode_move_player_pos_rot(&p, 90.5, -30.25, 1);
        assert_eq!(buf.len(), 3 * 8 + 2 * 4 + 1);
        off = 0;
        let (pos2, yr, xr, og2, hc2) = decode_move_player_pos_rot(&buf, &mut off);
        assert_eq!(pos2, p);
        assert_eq!(yr, 90.5);
        assert_eq!(xr, -30.25);
        assert!(og2);
        assert!(!hc2);

        let buf = encode_move_player_rot(45.0, 10.0, 3);
        off = 0;
        let (yr3, xr3, og3, hc3) = decode_move_player_rot(&buf, &mut off);
        assert_eq!((yr3, xr3), (45.0, 10.0));
        assert!(og3);
        assert!(hc3);

        let buf = encode_move_player_status_only(2);
        off = 0;
        let (og4, hc4) = decode_move_player_status_only(&buf, &mut off);
        assert!(!og4);
        assert!(hc4);
    }

    #[test]
    fn stepped_layout() {
        // 2 steps: each [varint ticks=1][3 shorts] = 7 bytes per step
        // (VecDelta.Stepped.MIN_BYTES_PER_STEP == 7)
        let d = AxisDeltas { x: 1.0, y: 2.0, z: 3.0 };
        let wire = encode_vec_delta_wire(&d, Some(2));
        assert_eq!(wire.len(), 2 * 7);
        let mut off = 0;
        let steps = decode_vec_delta_wire(&wire, &mut off, 2);
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0], (1.0, 2.0, 3.0));
        assert_eq!(steps[1], (1.0, 2.0, 3.0));
    }

    #[test]
    fn checked_serverbound_reports_preserve_777_layout_and_native_values_contract() {
        use crate::game_packets_data::{SB_MOVE_PLAYER_POS, SB_MOVE_PLAYER_POS_ROT, SB_MOVE_PLAYER_ROT, SB_MOVE_PLAYER_STATUS_ONLY};
        let pos = Vec3::new(f64::INFINITY, f64::NEG_INFINITY, 7.0);
        let report = decode_move_player_checked(SB_MOVE_PLAYER_POS, &encode_move_player_pos(&pos, pack_move_flags(true, true))).unwrap();
        assert_eq!(report.position, Some(pos));
        assert!(report.on_ground && report.horizontal_collision);
        assert_eq!(clamp_native_player_position(pos), Vec3::new(30_000_000.0, -20_000_000.0, 7.0));

        let both = encode_move_player_pos_rot(&Vec3::new(1.0, 2.0, 3.0), 540.0, -181.0, 0);
        let report = decode_move_player_checked(SB_MOVE_PLAYER_POS_ROT, &both).unwrap();
        assert_eq!(report.position, Some(Vec3::new(1.0, 2.0, 3.0)));
        assert_eq!(report.rotation, Some((540.0, -181.0)));
        assert_eq!(wrap_native_rotation(540.0), -180.0);
        assert_eq!(wrap_native_rotation(-181.0), 179.0);

        let rot = decode_move_player_checked(SB_MOVE_PLAYER_ROT, &encode_move_player_rot(90.0, 30.0, pack_move_flags(false, true))).unwrap();
        assert_eq!(rot.position, None);
        assert_eq!(rot.rotation, Some((90.0, 30.0)));
        let status = decode_move_player_checked(SB_MOVE_PLAYER_STATUS_ONLY, &encode_move_player_status_only(pack_move_flags(true, false))).unwrap();
        assert_eq!((status.position, status.rotation, status.on_ground), (None, None, true));
    }

    #[test]
    fn checked_serverbound_rejects_truncation_nan_and_nonfinite_angles() {
        use crate::game_packets_data::{SB_MOVE_PLAYER_POS, SB_MOVE_PLAYER_POS_ROT, SB_MOVE_PLAYER_ROT, SB_MOVE_PLAYER_STATUS_ONLY};
        assert_eq!(decode_move_player_checked(SB_MOVE_PLAYER_POS, &[0; 24]), Err(MovePlayerDecodeError::Truncated));
        assert_eq!(decode_move_player_checked(SB_MOVE_PLAYER_STATUS_ONLY, &[]), Err(MovePlayerDecodeError::Truncated));
        let mut padded = encode_move_player_pos(&Vec3::new(1.0, 2.0, 3.0), 0);
        padded.push(0);
        assert_eq!(decode_move_player_checked(SB_MOVE_PLAYER_POS, &padded), Err(MovePlayerDecodeError::TrailingBytes));
        assert_eq!(decode_move_player_checked(SB_MOVE_PLAYER_POS_ROT, &[0; 34]), Err(MovePlayerDecodeError::TrailingBytes));
        assert_eq!(decode_move_player_checked(SB_MOVE_PLAYER_ROT, &[0; 10]), Err(MovePlayerDecodeError::TrailingBytes));
        assert_eq!(decode_move_player_checked(SB_MOVE_PLAYER_STATUS_ONLY, &[0, 0]), Err(MovePlayerDecodeError::TrailingBytes));
        let nan_position = Vec3::new(f64::NAN, 0.0, 0.0);
        assert_eq!(decode_move_player_checked(SB_MOVE_PLAYER_POS, &encode_move_player_pos(&nan_position, 0)), Err(MovePlayerDecodeError::InvalidValues));
        assert_eq!(decode_move_player_checked(SB_MOVE_PLAYER_ROT, &encode_move_player_rot(f32::INFINITY, 0.0, 0)), Err(MovePlayerDecodeError::InvalidValues));
        assert_eq!(decode_move_player_checked(SB_MOVE_PLAYER_POS_ROT, &encode_move_player_pos_rot(&Vec3::new(0.0, 0.0, 0.0), 0.0, f32::NAN, 0)), Err(MovePlayerDecodeError::InvalidValues));
    }
}
