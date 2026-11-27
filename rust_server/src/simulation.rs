//! Player movement integration (L5-503 runtime), driven at 20 TPS. Pure logic
//! (no I/O) so the tick math is unit-testable; the connection layer supplies
//! the send/receive hooks. `SimEntity` below is only a unit-test fixture.
//!
//! Evidence (work/FINDINGS_LEDGER.md E44):
//!  - 26.3 movement model is per-tick: gravity default 0.08 (attribute),
//!    movement_speed 0.7 (rebased from 0.1), jump_strength 0.42. The tick
//!    integrates `vy -= gravity`, then `x += vx`, `y += vy`; on the ground
//!    `vy` is zeroed. (Attributes.java + LivingEntity tick, E29 constants.)
//!  - `move_entity_pos` wire (ClientboundMoveEntityPacket.Pos, L5-503):
//!    `[varint id][varint properties][3 × i16 BE VecDelta]` where the VecDelta
//!    is the 1:4096 fixed-point delta from the entity's last broadcast base
//!    (`AxisDeltas`, movement_packets.rs). A zero axis means "keep the base".
//!  - `teleport_entity` is the server's player self-correction: absolute
//!    position + zero delta + on-ground flag, sent when the integrated
//!    position drifts beyond the client-authoritative bound (E35 wire format).
//!
//! The test-only zombie fixture walks at a fixed per-tick stride so its
//! `move_entity_pos` VecDelta bytes are a pinned, deterministic constant.

use crate::core::Vec3;
#[cfg(test)]
use crate::movement_packets::AxisDeltas;
use crate::player_physics::GRAVITY;

/// Test-only dummy entity used to pin the `move_entity_pos` wire math.
#[cfg(test)]
#[derive(Debug, Clone)]
pub struct SimEntity {
    pub id: u32,
    pub uuid: [u8; 16],
    pub entity_type_id: u32,
    /// World position after the latest tick (the base for the next VecDelta).
    pub pos: Vec3,
    pub vel: Vec3,
    pub on_ground: bool,
    /// Horizontal stride applied each tick the entity is grounded (blocks/tick).
    pub stride: f64,
}

/// One tick of the 26.3 movement model for a ground-walking entity.
/// Returns the VecDelta (1:4096 fixed point) the layer should broadcast, and
/// the new grounded flag. Mirrors `Entity.tickMovement`: integrate velocity,
/// then apply gravity and the ground collision.
#[must_use]
#[cfg(test)]
pub fn tick_entity(e: &mut SimEntity) -> AxisDeltas {
    let base = e.pos;
    // Horizontal motion: constant stride while grounded.
    e.vel.x = if e.on_ground { e.stride } else { 0.0 };
    e.vel.z = 0.0;
    // Gravity (26.3 per-tick, attribute default 0.08).
    e.vel.y -= GRAVITY;
    // Integrate.
    let mut next = Vec3::new(base.x + e.vel.x, base.y + e.vel.y, base.z + e.vel.z);
    // Ground collision: a grounded entity that falls back onto the same
    // surface resets vy and stays grounded; otherwise it is airborne.
    e.on_ground = e.on_ground && e.vel.y <= 0.0;
    if e.on_ground {
        e.vel.y = 0.0;
        next.y = base.y; // snapped to the surface it is walking on
    }
    e.pos = next;
    AxisDeltas::from_base_to(&base, &next)
        .unwrap_or_else(|| AxisDeltas { x: 0.0, y: 0.0, z: 0.0 })
}

/// The client-authoritative player's integrated state.
#[derive(Debug, Clone)]
pub struct SimPlayer {
    pub pos: Vec3,
    pub vel: Vec3,
    pub on_ground: bool,
    /// The client-authoritative position last received (the correction base).
    pub reported: Option<Vec3>,
    /// E77 (M1-5): 客户端上报的冲刺状态（SB 37 `START/STOP_SPRINTING`）。
    /// 冲刺移动是玩家唯一显著的疲劳来源（0.1/米）。
    pub sprinting: bool,
}

impl SimPlayer {
    pub fn new(pos: Vec3) -> Self {
        Self {
            pos,
            vel: Vec3::new(0.0, 0.0, 0.0),
            on_ground: true,
            reported: Some(pos),
            sprinting: false,
        }
    }

    /// Absorb a client-reported position (serverbound move_player_*).
    pub fn report(&mut self, pos: Vec3, on_ground: bool) {
        self.pos = pos;
        self.vel = Vec3::new(0.0, 0.0, 0.0);
        self.on_ground = on_ground;
        self.reported = Some(pos);
    }

    /// One tick of integration. Returns the corrected absolute position the
    /// server believes the player should be at (the teleport_entity payload).
    /// Gravity is applied only while airborne — a grounded player reports a
    /// stable position and is not pulled down by the server.
    pub fn tick(&mut self) -> Vec3 {
        if !self.on_ground {
            self.vel.y -= GRAVITY;
            let mut next = self.pos;
            next.y += self.vel.y;
            self.pos = next;
        }
        self.pos
    }
}

/// True when the server-integrated player position has drifted past the
/// client-authoritative tolerance (the classic `0.05` / one-step bound).
/// This is the trigger to emit a `teleport_entity` self-correction.
pub fn needs_correction(client_reported: &Vec3, integrated: &Vec3) -> bool {
    (integrated.x - client_reported.x).abs() > 0.05
        || (integrated.y - client_reported.y).abs() > 0.05
        || (integrated.z - client_reported.z).abs() > 0.05
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zombie() -> SimEntity {
        SimEntity {
            id: 1000,
            uuid: [1u8; 16],
            entity_type_id: 154,
            pos: Vec3::new(8.0, 62.0, 8.0),
            vel: Vec3::new(0.0, 0.0, 0.0),
            on_ground: true,
            stride: 0.0625, // 1/16 block/tick → 256 VecDelta units/tick
        }
    }

    #[test]
    fn grounded_entity_walks_at_pinned_vec_delta_stride() {
        let mut e = zombie();
        let d = tick_entity(&mut e);
        // stride 0.0625 × 4096 = 256 exact; y and z deltas are 0.
        assert_eq!(d.x, 256.0);
        assert_eq!(d.y, 0.0);
        assert_eq!(d.z, 0.0);
        assert!(e.on_ground);
        assert_eq!(e.pos.x, 8.0625);
        assert_eq!(e.pos.y, 62.0);
        // A second tick advances another 256 from the new base.
        let d2 = tick_entity(&mut e);
        assert_eq!(d2.x, 256.0);
        assert_eq!(e.pos.x, 8.125);
    }

    #[test]
    fn airborne_entity_falls_by_gravity() {
        let mut e = zombie();
        e.on_ground = false; // airborne
        let d = tick_entity(&mut e);
        // Gravity −0.08 × 4096 = −327.68 → rounds via f64; y delta is negative.
        assert!(d.y < 0.0);
        assert!(!e.on_ground);
        assert!(e.pos.y < 62.0);
    }

    #[test]
    fn vec_delta_stride_is_in_short_range() {
        // 256 is well inside the i16 short range, so move_entity_pos keeps the
        // base and never needs the absolute ZERO re-send path.
        let mut e = zombie();
        for _ in 0..100 {
            let d = tick_entity(&mut e);
            assert!(d.x >= -32768.0 && d.x <= 32767.0);
        }
    }

    #[test]
    fn grounded_player_holds_position_and_no_correction() {
        let mut p = SimPlayer::new(Vec3::new(0.0, 64.0, 0.0));
        p.report(Vec3::new(0.0, 64.0, 0.0), true);
        let corrected = p.tick();
        // Grounded: the server does not apply gravity, position is stable.
        assert_eq!(corrected.y, 64.0);
        assert!(!needs_correction(&p.reported.unwrap(), &corrected));
    }

    #[test]
    fn airborne_player_falls_and_drifts_past_correction_bound() {
        let mut p = SimPlayer::new(Vec3::new(0.0, 64.0, 0.0));
        p.report(Vec3::new(0.0, 64.0, 0.0), false); // airborne
        let corrected = p.tick();
        // Gravity −0.08 applied once → y ≈ 63.92, past the 0.05 tolerance.
        assert!((corrected.y - (64.0 - GRAVITY)).abs() < 1e-9);
        assert!(needs_correction(&p.reported.unwrap(), &corrected));
    }
}
