//! Player / entity movement physics (L4-405), replicated from the decompiled
//! server-26.3.jar `Attributes` + `LivingEntity` movement math.
//!
//! Evidence (work/FINDINGS_LEDGER.md E29):
//!  - 40 ranged attributes (Attributes.java), 26.3 defaults include the big
//!    rebase: movement_speed 0.7 (was 0.1 pre-1.21.6 — the movement model
//!    moved to per-tick impulse with friction_modifier/air_drag_modifier),
//!    sneaking_speed 0.3, jump_strength 0.41999998688697815 (f32(0.42)),
//!    gravity 0.08, block_break_speed 1.0 + mining_efficiency 0.0,
//!    safe_fall_distance 3.0, step_height 0.6, scale 1.0.
//!  - Jump power (LivingEntity L2302-2307):
//!    jumpPower = JUMP_STRENGTH × multiplier × blockJumpFactor
//!              + 0.1 × (JUMP_BOOST amplifier + 1) if the effect is present.
//!    BASE_JUMP_POWER constant = 0.42f (L171).
//!  - Fall damage (LivingEntity.calculateFallDamage L1786-1794):
//!    FALL_DAMAGE_IMMUNE tag → 0; else base = fallDistance + 1e-6 −
//!    SAFE_FALL_DISTANCE, result = floor(base × damageModifier ×
//!    FALL_DAMAGE_MULTIPLIER). The 1e-6 epsilon is what makes a 3-block fall
//!    damage-free exactly.
//!  - Gravity default 0.08 (per-tick deltaV contribution in the new
//!    movement model); friction_modifier / air_drag_modifier / scale are the
//!    26.3 movement-model parameters (their integration is world-simulation,
//!    L4 pipeline; this module fixes the constants and the pure formulas).

use crate::attributes_data::ATTRIBUTE_DEFAULTS;

pub const BASE_JUMP_POWER: f32 = 0.42;
pub const GRAVITY: f64 = 0.08;

/// Default attribute value by name (40-entry table).
pub fn attribute_default(name: &str) -> Option<(f64, f64, f64)> {
    ATTRIBUTE_DEFAULTS.iter().find(|(n, _, _, _)| *n == name).map(|(_, d, lo, hi)| (*d, *lo, *hi))
}

/// LivingEntity.getJumpPower (L2302): JUMP_STRENGTH × multiplier ×
/// blockJumpFactor + jump-boost power.
pub fn jump_power(jump_strength: f32, multiplier: f32, block_jump_factor: f32) -> f32 {
    jump_strength * multiplier * block_jump_factor + jump_boost_power(0, false)
}

/// JUMP_BOOST contribution (L2306-2307): 0.1 × (amplifier + 1).
pub fn jump_boost_power(amplifier: u32, present: bool) -> f32 {
    if present {
        0.1 * (amplifier as f32 + 1.0)
    } else {
        0.0
    }
}

/// LivingEntity.calculateFallDamage (L1786-1794).
/// `immune` mirrors the FALL_DAMAGE_IMMUNE entity-type tag membership.
pub fn fall_damage(
    fall_distance: f64,
    damage_modifier: f32,
    safe_fall_distance: f64,
    fall_damage_multiplier: f64,
    immune: bool,
) -> i32 {
    if immune {
        return 0;
    }
    let base = fall_distance + 1e-6 - safe_fall_distance;
    (base * damage_modifier as f64 * fall_damage_multiplier).floor() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attribute_defaults_table() {
        assert_eq!(ATTRIBUTE_DEFAULTS.len(), 40);
        let (d, lo, hi) = attribute_default("movement_speed").unwrap();
        assert_eq!((d, lo, hi), (0.7, 0.0, 1024.0));
        let (d, _, _) = attribute_default("gravity").unwrap();
        assert_eq!(d, 0.08);
        // jump_strength default is the f32(0.42) widened to double
        let (d, _, _) = attribute_default("jump_strength").unwrap();
        assert!((d - 0.41999998688697815).abs() < 1e-12);
        let (d, _, _) = attribute_default("safe_fall_distance").unwrap();
        assert_eq!(d, 3.0);
        let (d, _, _) = attribute_default("step_height").unwrap();
        assert_eq!(d, 0.6);
        assert_eq!(attribute_default("bogus"), None);
    }

    #[test]
    fn jump_power_formula() {
        // no boost, multiplier 1, factor 1 → the base 0.42
        assert!((jump_power(0.42, 1.0, 1.0) - 0.42).abs() < 1e-6);
        // JUMP_BOOST II (amplifier 1) adds 0.2
        assert!((jump_boost_power(1, true) - 0.2).abs() < 1e-6);
        assert_eq!(jump_boost_power(0, false), 0.0);
    }

    #[test]
    fn fall_damage_thresholds() {
        // 3-block fall: epsilon keeps it at 0 (classic rule)
        assert_eq!(fall_damage(3.0, 1.0, 3.0, 1.0, false), 0);
        // 4-block fall → 1 damage
        assert_eq!(fall_damage(4.0, 1.0, 3.0, 1.0, false), 1);
        // 10-block fall → 7
        assert_eq!(fall_damage(10.0, 1.0, 3.0, 1.0, false), 7);
        // damage modifier halves it (e.g. feather-falling 0.5)
        assert_eq!(fall_damage(10.0, 0.5, 3.0, 1.0, false), 3);
        // immune tag → always 0
        assert_eq!(fall_damage(50.0, 1.0, 3.0, 1.0, true), 0);
        // fall damage multiplier attribute
        assert_eq!(fall_damage(10.0, 1.0, 3.0, 0.5, false), 3);
        // short falls floor negative; the consumer gates on `dmg > 0`
        // (LivingEntity L1745) so no damage is applied
        assert_eq!(fall_damage(1.5, 1.0, 3.0, 1.0, false), -2);
        assert!(!(fall_damage(1.5, 1.0, 3.0, 1.0, false) > 0));
    }

    #[test]
    fn gravity_and_motion_constants() {
        assert_eq!(GRAVITY, 0.08);
        assert!((BASE_JUMP_POWER - 0.42).abs() < 1e-6);
    }
}
