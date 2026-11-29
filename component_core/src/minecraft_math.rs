//! Fixed 26.3 Mth table and arithmetic, shared by actual movement/interaction consumers.
const SIN: &[u8; 65536 * 4] = include_bytes!("../data/mth_sin_26_3.bin");
fn lookup(index: i64) -> f32 {
    let offset = (index & 65535) as usize * 4;
    f32::from_bits(u32::from_be_bytes(SIN[offset..offset + 4].try_into().unwrap()))
}
pub fn sin(angle: f64) -> f32 { lookup((angle * 10430.378350470453) as i64) }
pub fn cos(angle: f64) -> f32 { lookup((angle * 10430.378350470453 + 16384.0) as i64) }

/// Entity.calculateViewVector performs its angle/products as f32, then widens.
pub fn view_vector(pitch: f32, yaw: f32) -> [f64; 3] {
    let pitch = f64::from(pitch * 0.017453292_f32);
    let yaw = f64::from(-yaw * 0.017453292_f32);
    [f64::from(sin(yaw) * cos(pitch)), f64::from(-sin(pitch)), f64::from(cos(yaw) * cos(pitch))]
}
pub fn rot_lerp(partial_tick: f32, previous: f32, current: f32) -> f32 {
    let mut delta = (current - previous) % 360.0;
    if delta >= 180.0 { delta -= 360.0; }
    if delta < -180.0 { delta += 360.0; }
    previous + partial_tick * delta
}

#[cfg(test)]
mod tests {
    use super::*;
    include!("../data/interaction_math_vectors_26_3.rs");
    #[test]
    fn native_trig_and_view_vectors_match_bit_for_bit() {
        for &(angle, expected_sin, expected_cos) in TRIG {
            assert_eq!(sin(f64::from_bits(angle)).to_bits(), expected_sin);
            assert_eq!(cos(f64::from_bits(angle)).to_bits(), expected_cos);
        }
        for &(pitch, yaw, expected) in RAYS {
            let ray = view_vector(f32::from_bits(pitch), f32::from_bits(yaw));
            for i in 0..3 { assert_eq!(ray[i].to_bits(), expected[i]); }
        }
        assert_eq!(rot_lerp(0.5, 359.0, 1.0), 360.0);
    }
}
