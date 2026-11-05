//! Redstone signal rules (L4-401), replicated from the decompiled
//! server-26.3.jar redstone package + signal-source blocks.
//!
//! Evidence (work/FINDINGS_LEDGER.md E26):
//!  - 26.3 moved wire evaluation into `world/level/redstone` (NeighborUpdater,
//!    RedstoneWireEvaluator, Default/Experimental evaluators, Orientation).
//!  - Wire strength recompute (DefaultRedstoneWireEvaluator L29-40):
//!    target = blockSignal == 15 ? 15 : max(blockSignal, incomingWireSignal);
//!    the POWER block state is set only when it changes, then 6 neighbors get
//!    neighbor-shape updates.
//!  - blockSignal = Level.getBestNeighborSignal: max of the 6-neighbor
//!    `getSignal(pos, oppositeDirection)`, early-out at 15
//!    (SignalGetter.java L88-94).
//!  - incomingWireSignal (RedstoneWireEvaluator L31-48): for each horizontal
//!    neighbor take its wire POWER; vertical offset rules: neighbor is a
//!    conductor and its block above is NOT a conductor → also sample the wire
//!    one up; neighbor is NOT a conductor → also sample the wire one below.
//!    Result = max(0, maxNeighborWire - 1) — the classic -1-per-hop decay.
//!  - Wire getSignal (RedstoneWireBlock L321-330): DOWN → 0; own POWER == 0 →
//!    0; UP → power; horizontal → power only when the connection on the
//!    opposite side is connected, else 0.
//!  - Signal sources (26.3 verified set):
//!    RedstoneTorch ownSignal = LIT ? 15 : 0, getSignal = 0 for UP, else
//!    own (RedstoneTorchBlock L104-113); Button/Lever/PressurePlate =
//!    POWERED ? 15 : 0 all directions (analog pressure plates are GONE in
//!    26.3 — getSignalForState is 15/0, PressurePlateBlock L24-26);
//!    DaylightDetector = POWER property 0..15 (analog); Observer = POWERED
//!    ? 15 : 0 ONLY in FACING direction (ObserverBlock L92-98); PoweredBlock
//!    base family = 15 unconditional (PoweredBlock L20-22). The powered RAIL
//!    is NOT a signal source in 26.3 (BaseRailBlock has no signal override).
//!    Trapdoors are receivers only (hasNeighborSignal gates the open state,
//!    TrapdoorBlock L112). Default BlockBehaviour: ownSignal 0, getSignal =
//!    ownSignal (BlockBehaviour L374-380).

use crate::core::Direction;

pub const MAX_SIGNAL: i32 = 15;

/// Verified 26.3 signal-source kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalSource {
    /// RedstoneTorch: LIT ? 15 : 0; no signal upward.
    Torch { lit: bool },
    /// Button / Lever / PressurePlate: POWERED ? 15 : 0, all directions.
    Toggle { powered: bool },
    /// DaylightDetector: POWER 0..15, all directions.
    Daylight { power: i32 },
    /// Observer: POWERED ? 15 : 0, FACING direction only.
    Observer { powered: bool, facing: Direction },
    /// PoweredBlock family: 15 unconditional, all directions.
    PoweredBlock,
    /// RedstoneWire: POWER state 0..15.
    Wire {
        power: i32,
        /// connected-ness per horizontal direction (wire side flags).
        north: bool,
        south: bool,
        west: bool,
        east: bool,
    },
    /// Default block: no signal.
    None,
}

impl SignalSource {
    /// BlockBehaviour.getSignal default + the overrides above, for one
    /// `direction` (the direction toward the receiving neighbor).
    pub fn get_signal(&self, direction: Direction) -> i32 {
        match self {
            SignalSource::Torch { lit } => {
                if direction == Direction::Up {
                    0
                } else if *lit {
                    MAX_SIGNAL
                } else {
                    0
                }
            }
            SignalSource::Toggle { powered } => if *powered { MAX_SIGNAL } else { 0 },
            SignalSource::Daylight { power } => (*power).clamp(0, MAX_SIGNAL),
            SignalSource::Observer { powered, facing } => {
                if direction == *facing && *powered {
                    MAX_SIGNAL
                } else {
                    0
                }
            }
            SignalSource::PoweredBlock => MAX_SIGNAL,
            SignalSource::Wire { power, north, south, west, east } => {
                if *power == 0 || direction == Direction::Down {
                    return 0;
                }
                match direction {
                    Direction::Up => *power,
                    Direction::North => if *south { *power } else { 0 },
                    Direction::South => if *north { *power } else { 0 },
                    Direction::West => if *east { *power } else { 0 },
                    Direction::East => if *west { *power } else { 0 },
                    Direction::Down => 0,
                }
            }
            SignalSource::None => 0,
        }
    }
}

/// SignalGetter.getBestNeighborSignal (L88-94): max over the 6 neighbors of
/// their getSignal toward us; early-out at 15.
pub fn best_neighbor_signal(neighbor_signals: [i32; 6]) -> i32 {
    let mut best = 0;
    for s in neighbor_signals {
        if s >= MAX_SIGNAL {
            return MAX_SIGNAL;
        }
        if s > best {
            best = s;
        }
    }
    best
}

/// RedstoneWireEvaluator.getIncomingWireSignal (L31-48): -1 per horizontal
/// hop plus the vertical-offset sampling rules.
/// `neighbor_wire_powers[i]` = the wire POWER of horizontal neighbor i (0 if
/// not a wire); `neighbor_is_conductor[i]` and `above_is_conductor[i]` feed
/// the offset rules (above-neighbor wire power in `above_wire_powers[i]`,
/// below-neighbor wire power in `below_wire_powers[i]`).
pub fn incoming_wire_signal(
    neighbor_wire_powers: [i32; 4],
    neighbor_is_conductor: [bool; 4],
    above_is_conductor: [bool; 4],
    above_wire_powers: [i32; 4],
    below_wire_powers: [i32; 4],
) -> i32 {
    let mut wire_signal = 0;
    for i in 0..4 {
        wire_signal = wire_signal.max(neighbor_wire_powers[i]);
        if neighbor_is_conductor[i] && !above_is_conductor[i] {
            wire_signal = wire_signal.max(above_wire_powers[i]);
        } else if !neighbor_is_conductor[i] {
            wire_signal = wire_signal.max(below_wire_powers[i]);
        }
    }
    (wire_signal - 1).max(0)
}

/// DefaultRedstoneWireEvaluator.calculateTargetStrength (L37-40).
pub fn calculate_target_strength(block_signal: i32, incoming: i32) -> i32 {
    if block_signal == MAX_SIGNAL {
        MAX_SIGNAL
    } else {
        block_signal.max(incoming)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn torch_signals_down_and_sides_not_up() {
        let t = SignalSource::Torch { lit: true };
        assert_eq!(t.get_signal(Direction::Up), 0);
        assert_eq!(t.get_signal(Direction::Down), 15);
        assert_eq!(t.get_signal(Direction::North), 15);
        let off = SignalSource::Torch { lit: false };
        assert_eq!(off.get_signal(Direction::Down), 0);
    }

    #[test]
    fn observer_directional() {
        let o = SignalSource::Observer { powered: true, facing: Direction::North };
        assert_eq!(o.get_signal(Direction::North), 15);
        assert_eq!(o.get_signal(Direction::South), 0);
        assert_eq!(o.get_signal(Direction::Up), 0);
        let o2 = SignalSource::Observer { powered: false, facing: Direction::North };
        assert_eq!(o2.get_signal(Direction::North), 0);
    }

    #[test]
    fn daylight_analog() {
        let d = SignalSource::Daylight { power: 7 };
        assert_eq!(d.get_signal(Direction::East), 7);
        let d2 = SignalSource::Daylight { power: 23 };
        assert_eq!(d2.get_signal(Direction::West), 15); // clamped
    }

    #[test]
    fn wire_get_signal_rules() {
        // powered wire connected to the south side: signals its north neighbor
        let w = SignalSource::Wire { power: 9, north: false, south: true, west: false, east: false };
        assert_eq!(w.get_signal(Direction::North), 9); // opposite side connected
        assert_eq!(w.get_signal(Direction::South), 0); // opposite side not connected
        assert_eq!(w.get_signal(Direction::Up), 9);
        assert_eq!(w.get_signal(Direction::Down), 0);
        let w0 = SignalSource::Wire { power: 0, north: true, south: true, west: true, east: true };
        assert_eq!(w0.get_signal(Direction::Up), 0); // unpowered
    }

    #[test]
    fn best_neighbor_early_out() {
        assert_eq!(best_neighbor_signal([0, 0, 15, 3, 4, 5]), 15);
        assert_eq!(best_neighbor_signal([0, 2, 4, 6, 3, 1]), 6);
        assert_eq!(best_neighbor_signal([0; 6]), 0);
    }

    #[test]
    fn incoming_decay_and_offsets() {
        // straight chain: neighbor wire power 8 → incoming 7
        assert_eq!(
            incoming_wire_signal([8, 0, 0, 0], [true, true, true, true], [false; 4], [0; 4], [0; 4]),
            7
        );
        // conductor neighbor, non-conductor above → sample the wire above
        let above = [0, 12, 0, 0];
        assert_eq!(
            incoming_wire_signal([0, 0, 0, 0], [true; 4], [true, false, true, true], above.clone(), [0; 4]),
            11
        );
        // non-conductor neighbor → sample the wire below
        let below = [5, 0, 0, 0];
        assert_eq!(
            incoming_wire_signal([0, 0, 0, 0], [false, true, true, true], [false; 4], [0; 4], below),
            4
        );
        // zero never goes negative
        assert_eq!(incoming_wire_signal([0; 4], [true; 4], [true; 4], [0; 4], [0; 4]), 0);
        let _ = above;
    }

    #[test]
    fn target_strength_rule() {
        assert_eq!(calculate_target_strength(15, 3), 15); // block signal wins
        assert_eq!(calculate_target_strength(4, 9), 9); // incoming wins
        assert_eq!(calculate_target_strength(0, 0), 0);
    }

    #[test]
    fn classic_chain_decay() {
        // torch (15) → wire1 target = max(15-? block signal of torch is 15 → 15)
        let torch = SignalSource::Torch { lit: true };
        let best = best_neighbor_signal([0, 0, 0, torch.get_signal(Direction::Down), 0, 0]);
        assert_eq!(best, 15);
        assert_eq!(calculate_target_strength(best, 0), 15);
        // wire1=15 feeds wire2: incoming = 15-1 = 14
        assert_eq!(calculate_target_strength(0, incoming_wire_signal([15, 0, 0, 0], [true; 4], [true; 4], [0; 4], [0; 4])), 14);
    }
}
