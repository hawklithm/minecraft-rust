//! E107: clientbound packets the 26.3 client expects but the server never sent.
//!
//! Every layout below is transcribed from the decompiled source under
//! `work/jadx-out/sources/net/minecraft/network/protocol/` (the `write` /
//! `STREAM_CODEC` of the matching `Clientbound*Packet`).
//!
//! These are pure encoders — no I/O, no state — so they are unit-tested at the
//! byte level rather than through an end-to-end probe.

use crate::protocol as p;

/// CB 45 `keep_alive`: `[i64 id]` (BE).
///
/// The vanilla client closes the connection when it has not seen a keep-alive
/// for 15 s, so this must go out on a timer (~every 5–10 s).
pub fn encode_keep_alive(id: i64) -> Vec<u8> {
    id.to_be_bytes().to_vec()
}

/// CB 7 `block_event`: `[packed BlockPos][u8 b0][u8 b1][varint blockId]`.
///
/// Used by chests (`b0 = 1` open / `0` close), pistons, note blocks, …
pub fn encode_block_event(pos: (i32, i32, i32), block_id: u32, b0: u8, b1: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(10);
    crate::block_interaction::write_block_pos(&mut out, pos);
    out.push(b0);
    out.push(b1);
    p::write_varint(&mut out, block_id);
    out
}

/// CB 47 `level_event`: `[i32 type][packed BlockPos][i32 data][bool global]`.
///
/// `type` is `LevelEvent.*` (1000 = dispenser, 2001 = block break particles, …).
pub fn encode_level_event(event: i32, pos: (i32, i32, i32), data: i32, global: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(17);
    out.extend_from_slice(&event.to_be_bytes());
    crate::block_interaction::write_block_pos(&mut out, pos);
    out.extend_from_slice(&data.to_be_bytes());
    out.push(if global { 1 } else { 0 });
    out
}

/// CB 10 `change_difficulty`: `[varint difficultyId][bool locked]`.
pub fn encode_change_difficulty(difficulty: u32, locked: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(2);
    p::write_varint(&mut out, difficulty);
    out.push(if locked { 1 } else { 0 });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Y12@0 | Z26@12 | X26@38`, big-endian on the wire.
    fn packed(x: i32, y: i32, z: i32) -> u64 {
        (y as u64 & 0xFFF) | ((z as u64 & 0x3FF_FFFF) << 12) | ((x as u64 & 0x3FF_FFFF) << 38)
    }

    #[test]
    fn keep_alive_is_a_big_endian_i64() {
        let out = encode_keep_alive(0x0102_0304_0506_0708);
        assert_eq!(out, vec![1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(encode_keep_alive(-1), vec![0xFF; 8]);
    }

    #[test]
    fn block_event_layout() {
        let out = encode_block_event((1, 2, 3), 5, 1, 2);
        // 8 (pos) + 1 (b0) + 1 (b1) + 1 (varint 5)
        assert_eq!(out.len(), 11);
        assert_eq!(u64::from_be_bytes(out[0..8].try_into().unwrap()), packed(1, 2, 3));
        assert_eq!(out[8], 1);
        assert_eq!(out[9], 2);
        assert_eq!(out[10], 5);
    }

    #[test]
    fn level_event_layout() {
        let out = encode_level_event(1000, (1, 2, 3), 7, true);
        // 4 (type) + 8 (pos) + 4 (data) + 1 (bool)
        assert_eq!(out.len(), 17);
        assert_eq!(i32::from_be_bytes(out[0..4].try_into().unwrap()), 1000);
        assert_eq!(u64::from_be_bytes(out[4..12].try_into().unwrap()), packed(1, 2, 3));
        assert_eq!(i32::from_be_bytes(out[12..16].try_into().unwrap()), 7);
        assert_eq!(out[16], 1);
        // Negative coordinates must stay packed (26-bit signed fields).
        let neg = encode_level_event(0, (-1, -64, -1), 0, false);
        assert_eq!(
            u64::from_be_bytes(neg[4..12].try_into().unwrap()),
            packed(-1, -64, -1)
        );
    }

    #[test]
    fn change_difficulty_layout() {
        assert_eq!(encode_change_difficulty(0, false), vec![0, 0]);
        assert_eq!(encode_change_difficulty(2, false), vec![2, 0]);
        assert_eq!(encode_change_difficulty(3, true), vec![3, 1]);
        // 300 needs two varint bytes.
        assert_eq!(encode_change_difficulty(300, false), vec![0xAC, 0x02, 0]);
    }
}
