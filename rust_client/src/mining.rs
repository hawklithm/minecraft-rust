//! Client-side block breaking (E69).
//!
//! The server has had the full vanilla dig state machine since E55
//! (`block_interaction.rs`: `START` → per-tick `incrementDestroyProgress` →
//! `STOP` at ≥ 0.7 or delayed destroy, with `block_destruction` progress
//! broadcasts). This module is the client half:
//!  - encode SB 36 `player_action`
//!    (`[VarInt action][BlockPos 8B BE][u8 direction][VarInt sequence]`,
//!    `ServerboundPlayerActionPacket.java:44-49`; actions 0-8 per ledger E55);
//!  - decode CB 6 `block_destruction`
//!    (`[VarInt breaker id][BlockPos 8B BE][u8 progress]`,
//!    `ClientboundBlockDestructionPacket`), whose `progress` is
//!    `(int)(seconds * 10)` and where `255` means "abort" — the server sends it
//!    as the u8 wire value of `-1`.
//!
//! Scope (ledger E69): the client sends the action packets and tracks the
//! broadcast progress. It does *not* implement vanilla's local prediction
//! (`MultiPlayerGameMode.continueDestroyBlock`) — the authoritative block change
//! arrives as CB 9 and is applied to the decoded world, which is what the
//! renderer shows.

use crate::protocol as p;

/// `ServerboundPlayerActionPacket.Action` ordinals (ledger E55).
pub const ACTION_START_DESTROY: u32 = 0;
pub const ACTION_CHANGE_DIRECTION: u32 = 1;
pub const ACTION_ABORT_DESTROY: u32 = 2;
pub const ACTION_STOP_DESTROY: u32 = 3;
pub const ACTION_DROP_ALL_ITEMS: u32 = 4;
pub const ACTION_DROP_ITEM: u32 = 5;
pub const ACTION_RELEASE_USE_ITEM: u32 = 6;
pub const ACTION_SWAP_WITH_OFFHAND: u32 = 7;
pub const ACTION_STAB: u32 = 8;

/// `ClientboundBlockDestructionPacket`: progress 255 = destroy stage -1.
pub const PROGRESS_ABORT: u8 = 255;

/// The last destroy stage: `(int)(progress * 10)` for progress == 1.0.
pub const PROGRESS_COMPLETE: u8 = 10;

/// Air / fluid ids in the L2 block registry order the wire uses (same origin as
/// `mesher::AIR = 0`; these mirror `rust_server::worldgen::{AIR,WATER,LAVA}`).
/// `Level#clip` for block breaking uses `ClipContext.Fluid.NONE`, so the
/// crosshair ray must pass straight through fluids.
pub const AIR: u32 = 0;
pub const WATER: u32 = 37;
pub const LAVA: u32 = 38;

/// `ClipContext.Fluid.NONE`: fluids do not stop the block-picking ray.
pub fn blocks_the_ray(id: u32) -> bool {
    id != AIR && id != WATER && id != LAVA
}

/// 26.3 `BlockPos.asLong` = `Y12@0 | Z26@12 | X26@38`.
pub fn pack_block_pos(pos: (i32, i32, i32)) -> u64 {
    let (x, y, z) = pos;
    ((x as i64 as u64 & 0x3FF_FFFF) << 38)
        | ((y as i64 as u64 & 0xFFF) << 0)
        | ((z as i64 as u64 & 0x3FF_FFFF) << 12)
}

/// Inverse of `pack_block_pos` (sign-extended).
pub fn unpack_block_pos(packed: u64) -> (i32, i32, i32) {
    fn sx(v: u64, bits: u32) -> i32 {
        let shift = 64 - bits;
        ((v << shift) as i64 >> shift) as i32
    }
    (
        sx((packed >> 38) & 0x3FF_FFFF, 26),
        sx(packed & 0xFFF, 12),
        sx((packed >> 12) & 0x3FF_FFFF, 26),
    )
}

/// SB 36 `player_action`.
pub fn encode_player_action(action: u32, pos: (i32, i32, i32), direction: u8, sequence: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(12);
    p::write_varint(&mut out, action);
    out.extend_from_slice(&pack_block_pos(pos).to_be_bytes());
    out.push(direction);
    p::write_varint(&mut out, sequence);
    out
}

/// CB 6 `block_destruction` → `(breaker id, pos, progress)`.
pub fn decode_block_destruction(payload: &[u8]) -> Option<(u32, (i32, i32, i32), u8)> {
    let mut off = 0usize;
    let breaker = p::read_varint(payload, &mut off);
    let packed = u64::from_be_bytes(payload.get(off..off + 8)?.try_into().ok()?);
    off += 8;
    let progress = *payload.get(off)?;
    Some((breaker, unpack_block_pos(packed), progress))
}

/// The dig the client is currently performing / observing.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct MiningState {
    /// Block being broken (target of the last `START`).
    pub target: Option<(i32, i32, i32)>,
    /// Last broadcast progress (`0..=9`), `None` before the first CB 6.
    pub progress: Option<u8>,
}

impl MiningState {
    /// `MultiPlayerGameMode.destroyBlock` start.
    pub fn start(&mut self, pos: (i32, i32, i32)) {
        self.target = Some(pos);
        self.progress = Some(0);
    }

    pub fn stop(&mut self) {
        self.target = None;
        self.progress = None;
    }

    /// Apply a CB 6 broadcast: the abort marker clears the state, anything else
    /// only updates the progress of the matching target.
    pub fn apply_broadcast(&mut self, pos: (i32, i32, i32), progress: u8) {
        if progress == PROGRESS_ABORT {
            if self.target == Some(pos) || self.target.is_none() {
                self.stop();
            }
            return;
        }
        self.target = Some(pos);
        self.progress = Some(progress);
    }

    /// A block update for the current target means the dig finished (the
    /// server never sends the abort marker after a successful break), so the
    /// progress bar must go away with the block.
    pub fn on_block_update(&mut self, pos: (i32, i32, i32)) {
        if self.target == Some(pos) {
            self.stop();
        }
    }

    /// True once the server broadcast the last destroy stage (10). Vanilla
    /// [MultiPlayerGameMode.continueDestroyBlock] then sends
    /// [ACTION_STOP_DESTROY]; the server only removes the block inside that
    /// handler, so a client that never releases the button would stall.
    pub fn is_complete(&self) -> bool {
        self.progress == Some(PROGRESS_COMPLETE)
    }

    /// Normalised 0..1 progress for the HUD.
    pub fn fraction(&self) -> f32 {
        match self.progress {
            Some(p) => (p as f32 / 10.0).clamp(0.0, 1.0),
            None => 0.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_pos_round_trip_matches_the_server_codec() {
        for pos in [(0, 0, 0), (8, 62, 8), (-1, -60, -2), (1000, 319, -1000)] {
            assert_eq!(unpack_block_pos(pack_block_pos(pos)), pos, "{pos:?}");
        }
        // Y12@0 | Z26@12 | X26@38: (0, 64, 0) is just 64.
        assert_eq!(pack_block_pos((0, 64, 0)), 64);
    }

    #[test]
    fn player_action_layout_is_action_pos_direction_sequence() {
        let b = encode_player_action(ACTION_START_DESTROY, (8, 62, 8), 1, 7);
        assert_eq!(b[0], 0, "action 0");
        assert_eq!(&b[1..9], &pack_block_pos((8, 62, 8)).to_be_bytes());
        assert_eq!(b[9], 1, "direction");
        assert_eq!(b[10], 7, "sequence");
        assert_eq!(b.len(), 11);

        let stop = encode_player_action(ACTION_STOP_DESTROY, (8, 62, 8), 1, 8);
        assert_eq!(stop[0], 3);
        let abort = encode_player_action(ACTION_ABORT_DESTROY, (8, 62, 8), 1, 9);
        assert_eq!(abort[0], 2);
    }

    #[test]
    fn decodes_block_destruction_progress_and_abort() {
        let mut payload = Vec::new();
        p::write_varint(&mut payload, 1); // breaker entity id
        payload.extend_from_slice(&pack_block_pos((8, 62, 8)).to_be_bytes());
        payload.push(4);
        let (breaker, pos, progress) = decode_block_destruction(&payload).expect("decode");
        assert_eq!((breaker, pos, progress), (1, (8, 62, 8), 4));

        payload.pop();
        payload.push(PROGRESS_ABORT);
        let (_, _, progress) = decode_block_destruction(&payload).expect("decode");
        assert_eq!(progress, PROGRESS_ABORT);
        assert_eq!(decode_block_destruction(&payload[..5]), None, "truncated");
    }

    #[test]
    fn the_ray_ignores_air_and_fluids() {
        assert!(!blocks_the_ray(AIR));
        assert!(!blocks_the_ray(WATER));
        assert!(!blocks_the_ray(LAVA));
        assert!(blocks_the_ray(1), "stone");
        assert!(blocks_the_ray(9), "dirt");
    }

    #[test]
    fn the_last_destroy_stage_signals_completion() {
        let mut m = MiningState::default();
        m.start((1, 2, 3));
        for stage in 0..PROGRESS_COMPLETE {
            m.apply_broadcast((1, 2, 3), stage);
            assert!(!m.is_complete(), "stage {stage} is not the last one");
        }
        m.apply_broadcast((1, 2, 3), PROGRESS_COMPLETE);
        assert!(m.is_complete(), "stage 10 => the client must send STOP");
        m.stop();
        assert!(!m.is_complete());
    }

    #[test]
    fn mining_state_tracks_start_progress_and_stop() {
        let mut m = MiningState::default();
        assert_eq!(m.fraction(), 0.0);
        m.start((1, 2, 3));
        assert_eq!(m.target, Some((1, 2, 3)));
        m.apply_broadcast((1, 2, 3), 5);
        assert!((m.fraction() - 0.5).abs() < 1e-6);
        // A broadcast for another block takes over (the server is authoritative).
        m.apply_broadcast((4, 5, 6), 2);
        assert_eq!(m.target, Some((4, 5, 6)));
        // Abort marker clears it.
        m.apply_broadcast((4, 5, 6), PROGRESS_ABORT);
        assert_eq!(m.target, None);
        assert_eq!(m.progress, None);
        m.start((1, 2, 3));
        m.stop();
        assert!(m.target.is_none());

        // A CB 9 for the target finishes the dig; other blocks are ignored.
        m.start((7, 8, 9));
        m.apply_broadcast((7, 8, 9), 3);
        m.on_block_update((1, 1, 1));
        assert_eq!(m.target, Some((7, 8, 9)));
        m.on_block_update((7, 8, 9));
        assert_eq!(m.target, None);
        assert_eq!(m.fraction(), 0.0);
    }
}
