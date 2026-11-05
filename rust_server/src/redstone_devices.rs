//! Redstone devices (L4-402): repeater, comparator, piston push rules,
//! replicated from the decompiled server-26.3.jar.
//!
//! Evidence (work/FINDINGS_LEDGER.md E27):
//!  - Repeater (RepeaterBlock.java): DELAY property 1..4 (right-click cycles),
//!    tick delay = DELAY * 2 (L43); output only in FACING direction
//!    (DiodeBlock.getSignal pattern); particle offset = (DELAY*2 - 1)/16
//!    (L90).
//!  - Comparator (ComparatorBlock.calculateOutputSignal L62-73,
//!    shouldTurnOn L76-85):
//!    output = 0 when input == 0 or sideInput > input;
//!    SUBTRACT mode: output = input - sideInput;
//!    COMPARE mode: output = input (side only gates it);
//!    POWERED state = input > sideInput, OR input == sideInput in COMPARE
//!    mode (the classic "equal passes in compare mode" diode behavior).
//!  - Piston (piston/PistonStructureResolver.java L14, L81-126):
//!    MAX_PUSH_DEPTH = 12 — the head plus at most 12 blocks total
//!    (`1 + toPush.size() > 12` aborts the push).
//!  - 26.3 class layout: DiodeBlock (repeater/comparator base),
//!    ComparatorMode {COMPARE, SUBTRACT}, piston package
//!    (PistonBaseBlock/PistonHeadBlock/PistonStructureResolver/PistonMath).

use crate::core::Direction;
use crate::redstone::{MAX_SIGNAL, SignalSource};

pub const REPEATER_DELAY_MIN: i32 = 1;
pub const REPEATER_DELAY_MAX: i32 = 4;
pub const PISTON_MAX_PUSH_DEPTH: i32 = 12;

/// RepeaterBlock L43: tick delay = DELAY * 2.
#[inline]
pub fn repeater_ticks(delay: i32) -> i32 {
    delay.clamp(REPEATER_DELAY_MIN, REPEATER_DELAY_MAX) * 2
}

/// Repeater output: only in the FACING direction, carrying the input signal
/// (a repeater is a diode that regenerates the signal at full strength).
pub fn repeater_signal(input: i32, facing: Direction, direction: Direction) -> i32 {
    if direction != facing {
        return 0;
    }
    input.clamp(0, MAX_SIGNAL)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComparatorMode {
    Compare,
    Subtract,
}

/// ComparatorBlock.calculateOutputSignal (L62-73).
pub fn comparator_output(input: i32, side_input: i32, mode: ComparatorMode) -> i32 {
    if input == 0 || side_input > input {
        return 0;
    }
    if mode == ComparatorMode::Subtract {
        input - side_input
    } else {
        input
    }
}

/// ComparatorBlock.shouldTurnOn (L76-85): the POWERED state.
pub fn comparator_powered(input: i32, side_input: i32, mode: ComparatorMode) -> bool {
    if input == 0 {
        return false;
    }
    if input > side_input {
        return true;
    }
    input == side_input && mode == ComparatorMode::Compare
}

/// PistonStructureResolver push limit: head + toPush must stay ≤ 12
/// (`1 + toPush.size() > 12` aborts, L81).
#[inline]
pub fn piston_push_allowed(blocks_to_push: i32) -> bool {
    1 + blocks_to_push <= PISTON_MAX_PUSH_DEPTH
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeater_delay_range() {
        assert_eq!(repeater_ticks(1), 2);
        assert_eq!(repeater_ticks(2), 4);
        assert_eq!(repeater_ticks(3), 6);
        assert_eq!(repeater_ticks(4), 8);
        assert_eq!(repeater_ticks(0), 2); // clamped to min
        assert_eq!(repeater_ticks(9), 8); // clamped to max
    }

    #[test]
    fn repeater_directional_output() {
        assert_eq!(repeater_signal(15, Direction::North, Direction::North), 15);
        assert_eq!(repeater_signal(15, Direction::North, Direction::South), 0);
        assert_eq!(repeater_signal(15, Direction::North, Direction::Up), 0);
        assert_eq!(repeater_signal(3, Direction::East, Direction::East), 3);
        assert_eq!(repeater_signal(99, Direction::West, Direction::West), 15); // clamped
    }

    #[test]
    fn comparator_compare_mode() {
        assert_eq!(comparator_output(10, 4, ComparatorMode::Compare), 10);
        assert_eq!(comparator_output(10, 10, ComparatorMode::Compare), 10); // equal passes
        assert_eq!(comparator_output(10, 11, ComparatorMode::Compare), 0); // side wins → off
        assert_eq!(comparator_output(0, 0, ComparatorMode::Compare), 0);
        assert!(comparator_powered(10, 4, ComparatorMode::Compare));
        assert!(comparator_powered(10, 10, ComparatorMode::Compare));
        assert!(!comparator_powered(10, 11, ComparatorMode::Compare));
        assert!(!comparator_powered(0, 0, ComparatorMode::Compare));
    }

    #[test]
    fn comparator_subtract_mode() {
        assert_eq!(comparator_output(10, 4, ComparatorMode::Subtract), 6);
        assert_eq!(comparator_output(10, 10, ComparatorMode::Subtract), 0); // equal → no power
        assert_eq!(comparator_output(10, 11, ComparatorMode::Subtract), 0);
        assert!(comparator_powered(10, 4, ComparatorMode::Subtract));
        assert!(!comparator_powered(10, 10, ComparatorMode::Subtract)); // compare-only equality
    }

    #[test]
    fn piston_push_limit() {
        assert!(piston_push_allowed(11)); // head + 11 = 12 ok
        assert!(!piston_push_allowed(12)); // head + 12 = 13 aborts
        assert!(piston_push_allowed(0));
        assert_eq!(PISTON_MAX_PUSH_DEPTH, 12);
    }

    #[test]
    fn device_chain_repeater_regenerates() {
        // weak input through a repeater comes out at the same value (clamped),
        // while a wire chain would have decayed:
        let weak = SignalSource::Daylight { power: 3 };
        let through_repeater = repeater_signal(weak.get_signal(Direction::Down), Direction::North, Direction::North);
        assert_eq!(through_repeater, 3);
        assert_eq!(crate::redstone::incoming_wire_signal([8, 0, 0, 0], [true; 4], [true; 4], [0; 4], [0; 4]), 7);
    }
}
