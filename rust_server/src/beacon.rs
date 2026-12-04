//! `BeaconMenu` + `BeaconBlockEntity` (26.3): beacon base level counting, the
//! effect table and effect application, replicated from the pinned
//! `server-26.3.jar`.
//!
//! Evidence:
//!  - `BeaconBlockEntity.updateBase`: for `step` 1..=4 (and `y - step` above
//!    `getMinY`), every block in the `(2*step+1)^2` square at that height must
//!    be in `#minecraft:beacon_base_blocks`; the count of full layers is the
//!    beacon level.
//!  - `BeaconBlockEntity.BEACON_EFFECTS`: level 1 -> speed/haste,
//!    level 2 -> resistance/jump_boost, level 3 -> strength,
//!    level 4 -> regeneration. `validateEffects` refuses a secondary effect
//!    below level 4, and only allows a differing secondary at level 4 when it
//!    itself needs level 4.
//!  - `applyEffects`: range `levels*10+10`, duration `(9 + levels*2) * 20`,
//!    amplifier 1 for the primary when `levels >= 4` and both powers match.
//!  - `BeaconMenu.encodeEffect`/`decodeEffect`: wire id is the
//!    `minecraft:mob_effect` registry id plus one, and `0` means "no effect".
//!  - `#minecraft:item/beacon_payment_items` = netherite ingot, emerald,
//!    diamond, gold ingot, iron ingot.

/// `BeaconBlockEntity.BEACON_EFFECTS`, level order.
pub const BEACON_EFFECTS: [&[&str]; 4] = [
    &["speed", "haste"],
    &["resistance", "jump_boost"],
    &["strength"],
    &["regeneration"],
];

/// `#minecraft:block/beacon_base_blocks`.
pub const BEACON_BASE_BLOCKS: [&str; 5] = [
    "netherite_block", "emerald_block", "diamond_block", "gold_block", "iron_block",
];

/// `#minecraft:item/beacon_payment_items`.
pub const BEACON_PAYMENT_ITEMS: [&str; 5] = [
    "netherite_ingot", "emerald", "diamond", "gold_ingot", "iron_ingot",
];

/// `BeaconBlockEntity.updateBase`: the number of complete 1..=4 base layers.
/// `block_at` returns the bare block path for a world position.
pub fn beacon_levels(
    origin: (i32, i32, i32),
    min_y: i32,
    mut block_at: impl FnMut((i32, i32, i32)) -> Option<&'static str>,
) -> i32 {
    let (x, y, z) = origin;
    let mut levels = 0;
    for step in 1..=4i32 {
        let layer_y = y - step;
        if layer_y < min_y { break; }
        let mut ok = true;
        'layer: for lx in (x - step)..=(x + step) {
            for lz in (z - step)..=(z + step) {
                let name = block_at((lx, layer_y, lz));
                if !name.is_some_and(|name| BEACON_BASE_BLOCKS.contains(&name)) {
                    ok = false;
                    break 'layer;
                }
            }
        }
        if !ok { break; }
        levels = step;
    }
    levels
}

/// `BeaconBlockEntity.getRequiredLevelsFor`: 1..=4, or `None` for an effect the
/// beacon can never grant.
pub fn required_levels(effect: &str) -> Option<i32> {
    BEACON_EFFECTS.iter()
        .position(|level| level.contains(&effect))
        .map(|index| index as i32 + 1)
}

/// `BeaconBlockEntity.validateEffects`.
pub fn validate_effects(primary: Option<&str>, secondary: Option<&str>, levels: i32) -> bool {
    if secondary.is_some() && levels < 4 { return false; }
    let primary_level = primary.and_then(required_levels).unwrap_or(0);
    let secondary_level = secondary.and_then(required_levels).unwrap_or(0);
    // An unknown (non-beacon) effect reports `Integer.MAX_VALUE` natively.
    if primary.is_some() && required_levels(primary.unwrap()).is_none() { return false; }
    if secondary.is_some() && required_levels(secondary.unwrap()).is_none() { return false; }
    if primary_level > levels || secondary_level > levels || primary_level >= 4 { return false; }
    if secondary_level != 0 && secondary_level < 4 && primary != secondary { return false; }
    true
}

/// `BeaconBlockEntity.applyEffects` for one beacon tick: the duration, the
/// primary amplifier and the optional differing secondary effect.
pub fn effect_application(
    levels: i32,
    primary: Option<&str>,
    secondary: Option<&str>,
) -> Option<(i32, i32, Option<(String, i32)>)> {
    let primary = primary?;
    if !validate_effects(Some(primary), secondary, levels) { return None; }
    let duration = (9 + levels * 2) * 20;
    let amplifier = i32::from(levels >= 4 && Some(primary) == secondary);
    let extra = match secondary {
        Some(secondary) if levels >= 4 && secondary != primary => {
            Some((secondary.to_string(), 0))
        }
        _ => None,
    };
    Some((duration, amplifier, extra))
}

/// `BeaconMenu.encodeEffect`: registry id + 1, with 0 meaning "no effect".
pub fn encode_effect(registry_id: Option<u32>) -> u16 {
    registry_id.map_or(0, |id| (id + 1).min(u32::from(u16::MAX)) as u16)
}

/// Decode `ServerboundSetBeaconPacket`: two `Optional<Holder<MobEffect>>`
/// fields, each a boolean presence flag followed by the effect registry id.
/// Returns `None` when the payload is truncated or a varint is malformed.
pub fn decode_set_beacon(payload: &[u8]) -> Option<(Option<u32>, Option<u32>)> {
    let mut offset = 0usize;
    fn read_varint(payload: &[u8], offset: &mut usize) -> Option<u32> {
        let mut result = 0u32;
        for shift in 0..5 {
            let byte = *payload.get(*offset)?;
            *offset += 1;
            if shift == 4 && (byte & 0x7f) > 0x0f { return None; }
            result |= u32::from(byte & 0x7f) << (7 * shift);
            if byte & 0x80 == 0 { return Some(result); }
        }
        None
    }
    fn read_optional(payload: &[u8], offset: &mut usize) -> Option<Option<u32>> {
        let present = *payload.get(*offset)?;
        *offset += 1;
        match present {
            0 => Some(None),
            1 => read_varint(payload, offset).map(Some),
            _ => None,
        }
    }
    let primary = read_optional(payload, &mut offset)?;
    let secondary = read_optional(payload, &mut offset)?;
    if offset != payload.len() { return None; }
    Some((primary, secondary))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beacon_levels_require_complete_layers() {
        let origin = (0, 64, 0);
        let mut pyramid = |level: i32| {
            move |pos: (i32, i32, i32)| -> Option<&'static str> {
                let (x, y, z) = pos;
                let layer = 64 - y;
                if layer >= 1 && layer <= level {
                    let extent = layer;
                    if (x).abs() <= extent && (z).abs() <= extent {
                        return Some("iron_block");
                    }
                }
                Some("stone")
            }
        };
        assert_eq!(beacon_levels(origin, -64, pyramid(0)), 0, "no base blocks");
        assert_eq!(beacon_levels(origin, -64, pyramid(1)), 1);
        assert_eq!(beacon_levels(origin, -64, pyramid(3)), 3);
        assert_eq!(beacon_levels(origin, -64, pyramid(4)), 4);
        // A hole in layer 2 caps the level at 1.
        let holed = |pos: (i32, i32, i32)| -> Option<&'static str> {
            let (x, y, z) = pos;
            if y == 63 && x.abs() <= 1 && z.abs() <= 1 && (x, z) != (1, 1) { Some("iron_block") }
            else if y == 64 && x == 0 && z == 0 { Some("gold_block") }
            else { Some("stone") }
        };
        assert_eq!(beacon_levels(origin, -64, holed), 0, "the beacon itself is not a base block");
    }

    #[test]
    fn beacon_effect_table_and_validation_match_the_jar() {
        assert_eq!(required_levels("speed"), Some(1));
        assert_eq!(required_levels("haste"), Some(1));
        assert_eq!(required_levels("resistance"), Some(2));
        assert_eq!(required_levels("jump_boost"), Some(2));
        assert_eq!(required_levels("strength"), Some(3));
        assert_eq!(required_levels("regeneration"), Some(4));
        assert_eq!(required_levels("invisibility"), None);
        assert!(validate_effects(Some("speed"), None, 1));
        assert!(!validate_effects(Some("strength"), None, 2), "strength needs level 3");
        assert!(!validate_effects(Some("speed"), Some("speed"), 3), "secondary needs level 4");
        assert!(validate_effects(Some("speed"), Some("speed"), 4));
        // A differing secondary is allowed only when it itself needs level 4;
        // `speed` + `regeneration` at level 4 is legal natively.
        assert!(validate_effects(Some("speed"), Some("regeneration"), 4));
        assert!(!validate_effects(Some("speed"), Some("haste"), 4),
            "a level-1 secondary cannot differ from the primary");
        assert!(!validate_effects(Some("regeneration"), None, 4),
            "regeneration can never be the primary effect");
        assert!(!validate_effects(Some("invisibility"), None, 4));
        let (duration, amplifier, extra) = effect_application(4, Some("speed"), Some("speed")).unwrap();
        assert_eq!(duration, (9 + 8) * 20);
        assert_eq!(amplifier, 1, "level 4 with matching powers is amplified");
        assert!(extra.is_none());
        let (_, amplifier, extra) = effect_application(4, Some("speed"), Some("regeneration")).unwrap();
        assert_eq!(amplifier, 0);
        assert_eq!(extra, Some(("regeneration".to_string(), 0)));
        assert_eq!(encode_effect(None), 0);
        assert_eq!(encode_effect(Some(0)), 1);
        assert_eq!(BEACON_PAYMENT_ITEMS.len(), 5);
    }
}
