//! Combat & spawn rules (L4-403/404 rule surface), replicated from the
//! decompiled server-26.3.jar.
//!
//! Evidence (work/FINDINGS_LEDGER.md E28):
//!  - Damage pipeline (LivingEntity.hurt path, L1842-1897):
//!    armor absorb (CombatRules.getDamageAfterAbsorb) → magic/effect absorb
//!    (RESISTANCE) → absorption hearts. Tags gate each stage:
//!    BYPASSES_ARMOR skips armor, BYPASSES_EFFECTS skips all effects,
//!    BYPASSES_RESISTANCE skips just RESISTANCE.
//!  - Armor formula (CombatRules.java L19-39):
//!    toughness = 2.0 + armorToughness/4.0;
//!    realArmor = clamp(totalArmor - damage/toughness, totalArmor*0.2, 20.0);
//!    result = damage * (1 - realArmor/25.0)   (weapon-enchantment modifier
//!    skipped — that's the protection-enchantment runtime, L4-404+).
//!  - Resistance formula (LivingEntity L1855-1859):
//!    absorbValue = (amplifier+1)*5; absorb = 25 - absorbValue;
//!    result = max(damage*absorb/25, 0).  Resistance IV → damage/5.
//!  - Damage types are data-driven: 51 JSON files in the embedded jar
//!    (data/minecraft/damage_type/) — 26.3 additions include mace_smash,
//!    wind_charge, freeze, dry_out, sulfur_cube_hot, sonic_boom, spear, spit.
//!  - Spawn rules reuse L2 surfaces: peaceful difficulty drops every entity
//!    with allowed_in_peaceful=false (EntityTypes flag), and per-category
//!    simultaneous-spawn caps (MobCategory max: monster 70, creature 10,
//!    ambient 15, axolotl/underwater/water 5, water_ambient 20, misc none).

pub const DAMAGE_TYPES: [&str; 51] = [
    "arrow", "bad_respawn_point", "cactus", "campfire", "cramming", "dragon_breath", "drown",
    "dry_out", "ender_pearl", "explosion", "fall", "falling_anvil", "falling_block",
    "falling_stalactite", "fireball", "fireworks", "fly_into_wall", "freeze", "generic",
    "generic_kill", "hot_floor", "in_fire", "in_wall", "indirect_magic", "lava", "lightning_bolt",
    "mace_smash", "magic", "mob_attack", "mob_attack_no_aggro", "mob_projectile", "on_fire",
    "out_of_world", "outside_border", "player_attack", "player_explosion", "sonic_boom",
    "spear", "spit", "stalagmite", "starve", "sting", "sulfur_cube_hot", "sweet_berry_bush",
    "thorns", "thrown", "trident", "unattributed_fireball", "wind_charge", "wither",
    "wither_skull",
];

/// CombatRules.getDamageAfterAbsorb (L19-39), weapon-enchantment stage
/// omitted (documented boundary).
pub fn damage_after_armor(damage: f32, total_armor: f32, armor_toughness: f32) -> f32 {
    let toughness = 2.0 + armor_toughness / 4.0;
    let real_armor = (total_armor - damage / toughness).clamp(total_armor * 0.2, 20.0);
    damage * (1.0 - real_armor / 25.0)
}

/// LivingEntity.getDamageAfterMagicAbsorb RESISTANCE branch (L1855-1859):
/// amplifier = effect amplifier (RESISTANCE I = 0 … IV = 3).
pub fn damage_after_resistance(damage: f32, amplifier: u32) -> f32 {
    let absorb_value = (amplifier as f32 + 1.0) * 5.0;
    let absorb = 25.0 - absorb_value;
    (damage * absorb / 25.0).max(0.0)
}

/// Full two-stage pipeline (armor then resistance), mirroring the hurt()
/// order for non-bypassing sources.
pub fn damage_after_armor_and_resistance(damage: f32, total_armor: f32, armor_toughness: f32, resistance_amplifier: u32) -> f32 {
    damage_after_resistance(damage_after_armor(damage, total_armor, armor_toughness), resistance_amplifier)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity_types::ENTITY_TYPES;

    #[test]
    fn damage_type_inventory() {
        assert_eq!(DAMAGE_TYPES.len(), 51);
        let mut v = DAMAGE_TYPES.to_vec();
        v.sort_unstable();
        v.dedup();
        assert_eq!(v.len(), 51, "damage types must be unique");
        assert!(v.contains(&"mace_smash"));
        assert!(v.contains(&"wind_charge"));
        assert!(v.contains(&"sulfur_cube_hot"));
    }

    #[test]
    fn classic_armor_example() {
        // 20 armor, 0 toughness, 10 damage: toughness=2, realArmor=clamp(20-5,4,20)=15
        // → 10 * (1 - 15/25) = 4.0
        assert!((damage_after_armor(10.0, 20.0, 0.0) - 4.0).abs() < 1e-4);
        // 0 armor → unchanged
        assert_eq!(damage_after_armor(6.0, 0.0, 0.0), 6.0);
        // toughness raises the effective armor against big hits
        let low_tough = damage_after_armor(30.0, 20.0, 0.0); // realArmor=clamp(20-15,4,20)=5
        let high_tough = damage_after_armor(30.0, 20.0, 8.0); // toughness=4 → realArmor=clamp(20-7.5,4,20)=12.5
        assert!(high_tough < low_tough);
    }

    #[test]
    fn armor_floor_and_cap() {
        // realArmor never drops below 20% of total armor
        let dmg = damage_after_armor(100.0, 20.0, 0.0);
        // realArmor = clamp(20 - 50, 4, 20) = 4 → 100 * (1 - 0.16) = 84
        assert!((dmg - 84.0).abs() < 1e-3);
        // cap at 20: 25 armor with tiny damage → realArmor clamps to 20
        let capped = damage_after_armor(1.0, 25.0, 0.0);
        assert!((capped - 1.0 * (1.0 - 20.0 / 25.0)).abs() < 1e-4);
    }

    #[test]
    fn resistance_stages() {
        // amplifier 0 (I): absorb 20 → damage*20/25
        assert_eq!(damage_after_resistance(10.0, 0), 8.0);
        // amplifier 3 (IV): absorb 5 → damage/5
        assert_eq!(damage_after_resistance(10.0, 3), 2.0);
        // amplifier 4+: absorb ≤ 0 → 0 damage
        assert_eq!(damage_after_resistance(10.0, 5), 0.0);
    }

    #[test]
    fn pipeline_order() {
        // armor first, then resistance — order matters
        let a = damage_after_armor_and_resistance(20.0, 20.0, 0.0, 0);
        // armor: toughness 2, realArmor = clamp(20-10, 4, 20) = 10 → 20*(1-0.4)=12; resistance I: 12*20/25 = 9.6
        assert!((a - 9.6).abs() < 1e-5);
    }

    #[test]
    fn peaceful_spawn_filter_uses_entity_flags() {
        // hostile mobs have allowed_in_peaceful = false in the L2 registry
        let hostile = ENTITY_TYPES.id_of("zombie").map(|i| ENTITY_TYPES.by_id(i).unwrap().allowed_in_peaceful);
        assert_eq!(hostile, Some(false));
        let passive = ENTITY_TYPES.id_of("cow").map(|i| ENTITY_TYPES.by_id(i).unwrap().allowed_in_peaceful);
        assert_eq!(passive, Some(true));
        let skeleton = ENTITY_TYPES.id_of("skeleton").map(|i| ENTITY_TYPES.by_id(i).unwrap().allowed_in_peaceful);
        assert_eq!(skeleton, Some(false));
    }
}
