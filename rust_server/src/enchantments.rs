//! Enchantment registry (L2-206 part 2), replicated from
//! `net.minecraft.world.item.enchantment.Enchantments` bootstrap (decompiled
//! server-26.3.jar).
//!
//! Evidence (work/FINDINGS_LEDGER.md E20):
//!  - 43 enchantments; `register(context, CONST, ...)` bootstrap call order ==
//!    data-registry order (protection=0 ... vanishing_curse=42).
//!  - `Enchantment.definition(supportedItems[, primaryItems], weight,
//!    maxLevel, minCost, maxCost, anvilCost, slots...)` (Enchantment.java
//!    L268-274). Costs: `dynamicCost(base, perLevel)` = base at level 1,
//!    +perLevel per further level; `constantCost(n)` is fixed.
//!  - `exclusiveWith(EnchantmentTags.X)` marks conflict groups (the four
//!    armor-protection enchants share ARMOR_EXCLUSIVE, boots share
//!    BOOTS_EXCLUSIVE, ...).
//!  - Curse semantics (BINDING_CURSE / VANISHING_CURSE) live in their effect
//!    components (PREVENT_ARMOR_CHANGE / PREVENT_EQUIPMENT_DROP) — no
//!    `.cursed()` API in 26.3.
//!  - Slot groups (EquipmentSlotGroup.java ordinals): ANY=0 MAINHAND=1
//!    OFFHAND=2 HAND=3 FEET=4 LEGS=5 CHEST=6 HEAD=7 ARMOR=8 — encoded as a
//!    bitmask in ENCHANTMENT_DATA.
//!  - withEffect(...) behavior components are L3+ runtime logic; this module
//!    fixes the definition surface (tags, weight, levels, costs, slots,
//!    conflicts, curse flag).

use crate::enchantments_data::ENCHANTMENT_DATA;
use crate::registry::{Identifier, Registry};
use std::sync::LazyLock;

#[derive(Debug, Clone, Copy)]
pub struct EnchantmentCost {
    /// 0 = constantCost(base), 1 = dynamicCost(base + per_level*(level-1)).
    pub kind: u8,
    pub base: u16,
    pub per_level: u16,
}

impl EnchantmentCost {
    pub fn value_at_level(&self, level: u8) -> u16 {
        if self.kind == 0 {
            self.base
        } else {
            self.base.saturating_add(self.per_level.saturating_mul(level.saturating_sub(1) as u16))
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Enchantment {
    pub id: usize,
    pub path: &'static str,
    pub supported_item_tags: &'static str,
    pub exclusive_tags: &'static str,
    pub weight: u16,
    pub max_level: u8,
    pub min_cost: EnchantmentCost,
    pub max_cost: EnchantmentCost,
    pub anvil_cost: u8,
    pub slot_mask: u16,
    pub cursed: bool,
}

/// Pinned `minecraft:enchantment/in_enchanting_table` = `#minecraft:non_treasure`
/// (server-26.3 `data/minecraft/tags/enchantment/in_enchanting_table.json`).
/// Treasure-only enchantments are therefore never offered by the table.
pub const NON_TREASURE_TAG: &[&str] = &[
    "protection", "fire_protection", "feather_falling", "blast_protection",
    "projectile_protection", "respiration", "aqua_affinity", "thorns",
    "depth_strider", "sharpness", "smite", "bane_of_arthropods", "knockback",
    "fire_aspect", "looting", "sweeping_edge", "efficiency", "silk_touch",
    "unbreaking", "fortune", "power", "punch", "flame", "infinity",
    "luck_of_the_sea", "lure", "loyalty", "impaling", "riptide", "channeling",
    "multishot", "quick_charge", "piercing", "density", "breach", "lunge",
];

/// `EnchantingTableBlock.isValidBookShelf`: the offset must be a
/// `#minecraft:enchantment_power_provider` block with a
/// `#minecraft:enchantment_power_transmitter` block between it and the table.
/// In pinned 26.3 the provider tag is only `minecraft:bookshelf` and the
/// transmitter tag is `#minecraft:replaceable`.
pub const BOOKSHELF_OFFSETS: [(i32, i32, i32); 16] = [
    (-2, 0, -2), (-2, 0, -1), (-2, 0, 0), (-2, 0, 1), (-2, 0, 2),
    (2, 0, -2), (2, 0, -1), (2, 0, 0), (2, 0, 1), (2, 0, 2),
    (-1, 0, -2), (0, 0, -2), (1, 0, -2),
    (-1, 0, 2), (0, 0, 2), (1, 0, 2),
];
pub const POWER_TRANSMITTERS: &[&str] = &[
    "air", "water", "lava", "short_grass", "fern", "dead_bush", "bush",
    "red_shrub", "short_dry_grass", "tall_dry_grass", "seagrass", "tall_seagrass",
    "fire", "soul_fire", "snow", "vine", "glow_lichen", "resin_clump", "light",
    "tall_grass", "large_fern", "structure_void", "void_air", "cave_air",
    "bubble_column", "warped_roots", "nether_sprouts", "crimson_roots",
    "leaf_litter", "hanging_roots",
];

/// `EnchantmentHelper.getEnchantmentCost`: `Enchantable`-driven offer cost for
/// one of the three rows. `None` means "no enchantable component".
pub fn enchanting_offer_cost(
    random: &mut crate::core::LegacyRandom,
    slot: usize,
    mut bookshelves: i32,
    enchantability: i32,
) -> Option<i32> {
    if enchantability <= 0 { return None; }
    bookshelves = bookshelves.clamp(0, 15);
    let selected = random.next_int_bounded_vanilla(8) + 1 + (bookshelves >> 1)
        + random.next_int_bounded_vanilla(bookshelves + 1);
    Some(match slot {
        0 => (selected / 3).max(1),
        1 => (selected * 2) / 3 + 1,
        _ => selected.max(bookshelves * 2),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectedEnchantment {
    /// `minecraft:enchantment` registry id on the active connection registry.
    pub registry_id: u32,
    /// Static data-registry path (`Enchantment.path`).
    pub path: &'static str,
    pub level: u32,
    pub weight: i32,
}

/// `ItemStack#isEnchantable`: an `ENCHANTABLE` component plus an empty
/// `ENCHANTMENTS` component. A stack with no explicit component still has the
/// native default empty map.
pub fn is_enchantable(stack: &crate::inventory::Stack) -> bool {
    if stack.is_empty() || enchantability(stack).is_none() { return false; }
    !matches!(
        stack.effective_value(component_core::component_ids::ENCHANTMENTS),
        Some(component_core::Value::Enchantments(levels)) if !levels.is_empty()
    )
}

/// `Enchantable.value()`, the item's enchantability.
pub fn enchantability(stack: &crate::inventory::Stack) -> Option<i32> {
    match stack.effective_value(component_core::component_ids::ENCHANTABLE) {
        Some(component_core::Value::Int(value)) if *value > 0 => Some(*value),
        _ => None,
    }
}

/// `EnchantmentHelper.selectEnchantment`: the list of enchantments applied for a
/// given cost on the menu's own random stream.
///
/// `source` must be in registry iteration order because the weighted pick walks
/// the candidate list in that order; it resolves each path to the connection's
/// `minecraft:enchantment` registry id.
pub fn select_enchantments(
    random: &mut crate::core::LegacyRandom,
    stack: &crate::inventory::Stack,
    cost: i32,
    source: &[&'static str],
    registry_id: &dyn Fn(&str) -> Option<u32>,
) -> Vec<SelectedEnchantment> {
    let Some(enchantability) = enchantability(stack) else { return Vec::new() };
    let bound = enchantability / 4 + 1;
    let cost2 = cost
        .saturating_add(1)
        .saturating_add(random.next_int_bounded_vanilla(bound))
        .saturating_add(random.next_int_bounded_vanilla(bound));
    let span = (random.next_float() + random.next_float() - 1.0) * 0.15;
    let mut power = ((cost2 as f32 + cost2 as f32 * span).round() as i32).max(1);

    let is_book = crate::items::item_registry().name_of(stack.item.unwrap_or(0) as usize) == Some("book");
    let item_name = crate::items::item_registry()
        .name_of(stack.item.unwrap_or(0) as usize)
        .unwrap_or("");
    let mut candidates: Vec<SelectedEnchantment> = Vec::new();
    for &name in source {
        let Some(definition) = crate::loot_tables::enchantment_definition(name) else { continue };
        if !is_book && !definition.primary_items.iter().any(|item| item == item_name) { continue; }
        let Some(enchantment) = ENCHANTMENTS.id_of(name)
            .and_then(|id| ENCHANTMENTS.by_id(id)) else { continue };
        let Some(id) = registry_id(name) else { continue };
        // `getAvailableEnchantmentResults` takes the first (highest) level in range.
        if let Some(level) = (1..=enchantment.max_level).rev().find(|&level|
            power >= enchantment.min_cost.value_at_level(level) as i32
                && power <= enchantment.max_cost.value_at_level(level) as i32)
        {
            candidates.push(SelectedEnchantment {
                registry_id: id,
                path: enchantment.path,
                level: level as u32,
                weight: enchantment.weight as i32,
            });
        }
    }

    let mut results = Vec::new();
    if candidates.is_empty() { return results; }
    let Some(pick) = weighted_pick(random, &candidates) else { return results };
    results.push(pick);
    while random.next_int_bounded_vanilla(50) <= power {
        let last = *results.last().expect("first pick is present");
        candidates.retain(|candidate| compatible(last.path, candidate.path));
        if candidates.is_empty() { break; }
        let Some(next) = weighted_pick(random, &candidates) else { break };
        results.push(next);
        power /= 2;
    }
    results
}

fn weighted_pick(
    random: &mut crate::core::LegacyRandom,
    candidates: &[SelectedEnchantment],
) -> Option<SelectedEnchantment> {
    let total: i32 = candidates.iter().map(|candidate| candidate.weight).sum();
    if total <= 0 { return None; }
    let mut index = random.next_int_bounded_vanilla(total);
    for candidate in candidates {
        index -= candidate.weight;
        if index < 0 { return Some(*candidate); }
    }
    None
}

/// `Enchantment.areCompatible`: the same enchantment or a mutual exclusive-set
/// membership is incompatible; everything else may stack.
fn compatible(left: &str, right: &str) -> bool {
    if left == right { return false; }
    let exclusive = |a: &str, b: &str| {
        crate::loot_tables::enchantment_definition(a)
            .is_some_and(|definition| definition.exclusive.iter().any(|name| name == b))
    };
    !exclusive(left, right) && !exclusive(right, left)
}

/// `EnchantmentTags.CURSE` (`#minecraft:curse`): the two curse enchantments.
pub fn is_curse(path: &str) -> bool {
    matches!(path, "binding_curse" | "vanishing_curse")
}

/// `EnchantmentHelper.hasAnyEnchantments`: a non-empty `ENCHANTMENTS` or
/// `STORED_ENCHANTMENTS` component.
pub fn has_any_enchantments(stack: &crate::inventory::Stack) -> bool {
    let levels = |id: u32| match stack.effective_value(id) {
        Some(component_core::Value::Enchantments(levels)) => levels.clone(),
        _ => Default::default(),
    };
    !levels(component_core::component_ids::ENCHANTMENTS).is_empty()
        || !levels(component_core::component_ids::STORED_ENCHANTMENTS).is_empty()
}

/// The enchantment map a grindstone merges or strips: `ENCHANTMENTS` for a
/// normal item and `STORED_ENCHANTMENTS` for an enchanted book.
pub fn crafting_enchantments(stack: &crate::inventory::Stack)
    -> (u32, std::collections::BTreeMap<u32, u32>) {
    let stored = component_core::component_ids::STORED_ENCHANTMENTS;
    if let Some(component_core::Value::Enchantments(levels)) = stack.effective_value(stored) {
        if !levels.is_empty() { return (stored, levels.clone()); }
    }
    let plain = component_core::component_ids::ENCHANTMENTS;
    match stack.effective_value(plain) {
        Some(component_core::Value::Enchantments(levels)) => (plain, levels.clone()),
        _ => (plain, Default::default()),
    }
}

/// `Enchantment.getMinCost(level)` for a runtime registry id, used by the
/// grindstone's experience award. Unknown ids contribute nothing.
pub fn min_cost_of_registry_id(registry_id: u32, level: u32,
    context: &component_core::registry_context::RegistryContext) -> i32 {
    let path = match context.name_by_registry("minecraft:enchantment", registry_id) {
        Some(name) => name.strip_prefix("minecraft:").unwrap_or(name).to_string(),
        None => match ENCHANTMENTS.by_id(registry_id as usize) {
            Some(enchantment) => enchantment.path.to_string(),
            None => return 0,
        },
    };
    ENCHANTMENTS.id_of(&path)
        .and_then(|id| ENCHANTMENTS.by_id(id))
        .map(|enchantment| enchantment.min_cost.value_at_level(level.min(u32::from(u8::MAX)) as u8) as i32)
        .unwrap_or(0)
}

#[derive(Debug, Clone)]
pub struct EnchantmentRegistry {
    registry: Registry<Enchantment>,
}

/// `Enchantments.UNBREAKING` id in the data-registry order (`enchantments_data.rs` row 22).
///
/// NOTE: E329 originally had this as `1`, which is **fire_protection** — so the Unbreaking
/// durability reduction never fired for a real Unbreaking tool.  The unit tests still passed
/// because they injected this constant rather than a registry id.
pub const UNBREAKING_ID: usize = 22;

/// Data-registry ids for the `minecraft:damage` weapon enchantments.
pub const SHARPNESS_ID: usize = 13;
pub const SMITE_ID: usize = 14;
pub const BANE_OF_ARTHROPODS_ID: usize = 15;
/// `Enchantments` ids (data-registry order in `enchantments_data.rs`) for the armour
/// `minecraft:damage_protection` enchantments.
pub const PROTECTION_ID: usize = 0;
pub const FIRE_PROTECTION_ID: usize = 1;
pub const BLAST_PROTECTION_ID: usize = 3;
pub const PROJECTILE_PROTECTION_ID: usize = 4;
/// `Enchantments.EFFICIENCY` id in the data-registry order (`enchantments_data.rs` row 20).
pub const EFFICIENCY_ID: usize = 20;
/// `Enchantments.SILK_TOUCH` id in the data-registry order (`enchantments_data.rs` row 21).
pub const SILK_TOUCH_ID: usize = 21;
/// `Enchantments.FORTUNE` id in the data-registry order.
pub const FORTUNE_ID: usize = 23;

/// Resolve runtime component IDs through the active world registry. A world without
/// a registry snapshot retains the legacy in-memory ordering used by test worlds.
pub fn level_with_context(stack: &crate::inventory::Stack, path: &str,
    context: &component_core::registry_context::RegistryContext) -> u32 {
    let id = match context.entries("minecraft:enchantment") {
        Some(_) => context.id_by_registry("minecraft:enchantment", &format!("minecraft:{path}")),
        None => ENCHANTMENTS.id_of(path).map(|id| id as u32),
    };
    match (id, stack.effective_value(component_core::component_ids::ENCHANTMENTS)) {
        (Some(id), Some(component_core::Value::Enchantments(levels))) => levels.get(&id).copied().unwrap_or(0),
        _ => 0,
    }
}

pub fn damage_levels_with_context(stack: &crate::inventory::Stack,
    context: &component_core::registry_context::RegistryContext) -> (u32,u32,u32) {
    (level_with_context(stack,"sharpness",context), level_with_context(stack,"smite",context),
        level_with_context(stack,"bane_of_arthropods",context))
}
pub fn protection_levels_with_context(stack: &crate::inventory::Stack,
    context: &component_core::registry_context::RegistryContext) -> (u32,u32,u32,u32) {
    (level_with_context(stack,"protection",context), level_with_context(stack,"fire_protection",context),
        level_with_context(stack,"blast_protection",context), level_with_context(stack,"projectile_protection",context))
}

/// `EnchantmentHelper#getDamageBonus` for the three `minecraft:damage` enchantments.
///
/// Each effect is `minecraft:add` with a `linear` value:
///   sharpness: base 1.0, per level above first 0.5   (always)
///   smite    : base 2.5, per level above first 2.5   (only `#sensitive_to_smite`)
///   bane     : base 2.5, per level above first 2.5   (only `#sensitive_to_bane_of_arthropods`)
///
/// `linear(base, per)` at level `L` is `base + per * (L - 1)`; level 0 contributes nothing.
/// The two conditional enchantments take an explicit target-class flag rather than a full
/// entity tag test, which the caller resolves.
pub fn damage_bonus(
    sharpness: u32,
    smite: u32,
    bane: u32,
    target_is_smite_sensitive: bool,
    target_is_arthropod: bool,
) -> f32 {
    let mut total = 0.0;
    if sharpness > 0 {
        total += 1.0 + 0.5 * (sharpness - 1) as f32;
    }
    if smite > 0 && target_is_smite_sensitive {
        total += 2.5 + 2.5 * (smite - 1) as f32;
    }
    if bane > 0 && target_is_arthropod {
        total += 2.5 + 2.5 * (bane - 1) as f32;
    }
    total
}

/// `#minecraft:sensitive_to_smite` membership, expanded from the jar's tags:
/// `#undead` = `#skeletons` + `#zombies` + `wither` + `phantom`.
pub fn target_is_smite_sensitive(entity_path: Option<&str>) -> bool {
    let Some(path) = entity_path else { return false };
    matches!(
        path,
        // #skeletons
        "skeleton" | "stray" | "wither_skeleton" | "skeleton_horse" | "bogged" | "parched"
        // #zombies
        | "zombie_horse" | "camel_husk" | "zombie" | "zombie_villager"
        | "zombified_piglin" | "zoglin" | "drowned" | "husk" | "zombie_nautilus"
        // #undead direct members
        | "wither" | "phantom"
    )
}

/// `#minecraft:sensitive_to_bane_of_arthropods` membership = `#arthropod`.
pub fn target_is_arthropod(entity_path: Option<&str>) -> bool {
    let Some(path) = entity_path else { return false };
    matches!(path, "bee" | "endermite" | "silverfish" | "spider" | "cave_spider")
}

/// Levels of the three `minecraft:damage` enchantments on a stack.
pub fn damage_enchantment_levels(stack: &crate::inventory::Stack) -> (u32, u32, u32) {
    match stack.effective_value(component_core::component_ids::ENCHANTMENTS) {
        Some(component_core::Value::Enchantments(levels)) => (
            levels.get(&(SHARPNESS_ID as u32)).copied().unwrap_or(0),
            levels.get(&(SMITE_ID as u32)).copied().unwrap_or(0),
            levels.get(&(BANE_OF_ARTHROPODS_ID as u32)).copied().unwrap_or(0),
        ),
        _ => (0, 0, 0),
    }
}

/// Levels of the four armour `minecraft:damage_protection` enchantments on a stack,
/// in registry-id order (protection, fire, blast, projectile).
///
/// The vanilla `linear(base, per_level_above_first)` values from the jar's data files are
/// protection `base 1.0 / per 1.0`, and each of fire/blast/projectile `base 2.0 / per 2.0`.
pub fn protection_levels(stack: &crate::inventory::Stack) -> (u32, u32, u32, u32) {
    let get = |id: usize| match stack.effective_value(component_core::component_ids::ENCHANTMENTS) {
        Some(component_core::Value::Enchantments(levels)) => levels.get(&(id as u32)).copied().unwrap_or(0),
        _ => 0,
    };
    (get(PROTECTION_ID), get(FIRE_PROTECTION_ID), get(BLAST_PROTECTION_ID), get(PROJECTILE_PROTECTION_ID))
}

/// `CombatRules#getDamageAfterMagicAbsorb` total enchantment armour for one damage source.
///
/// `EnchantmentHelper#getDamageProtection` sums `linear(base, per*(L-1))` over all four equipped
/// armour pieces, but only the effects whose `damage_source_properties` predicate matches:
/// protection always (except `bypasses_invulnerability`, handled by the caller), fire only when
/// the source is fire, blast only when explosive, projectile only when a projectile.
pub fn damage_protection(
    levels: &[(u32, u32, u32, u32)],
    source_is_fire: bool,
    source_is_explosion: bool,
    source_is_projectile: bool,
) -> f32 {
    let mut total = 0.0f32;
    for &(protection, fire, blast, projectile) in levels {
        if protection > 0 {
            total += 1.0 + 1.0 * (protection - 1) as f32;
        }
        if fire > 0 && source_is_fire {
            total += 2.0 + 2.0 * (fire - 1) as f32;
        }
        if blast > 0 && source_is_explosion {
            total += 2.0 + 2.0 * (blast - 1) as f32;
        }
        if projectile > 0 && source_is_projectile {
            total += 2.0 + 2.0 * (projectile - 1) as f32;
        }
    }
    total
}

/// Efficiency level on a stack (0 when absent).
pub fn efficiency_level(stack: &crate::inventory::Stack) -> u32 {
    match stack.effective_value(component_core::component_ids::ENCHANTMENTS) {
        Some(component_core::Value::Enchantments(levels)) => {
            levels.get(&(EFFICIENCY_ID as u32)).copied().unwrap_or(0)
        }
        _ => 0,
    }
}

/// `minecraft:mining_efficiency` contributed by Efficiency: `LevelsSquared(added 1.0)` =
/// `L * L + 1` at level `L`, and 0 at level 0.  Read from the jar's `efficiency.json`.
/// `Player#getDestroySpeed` adds this to the item's base speed only when that speed > 1.0
/// (already implemented in `PlayerInteraction::destroy_progress`).
pub fn mining_efficiency(level: u32) -> f32 {
    if level == 0 { 0.0 } else { (level as f32) * (level as f32) + 1.0 }
}

/// Whether the stack has Silk Touch at level >= 1.
///
/// The vanilla `minecraft:tool/can_silk_touch` loot predicate is
/// `MatchTool.toolMatches(ItemPredicate.withComponents(ENCHANTMENTS,
/// EnchantmentsPredicate(silk_touch, atLeast(1))))` — i.e. just the component level.
pub fn has_silk_touch(stack: &crate::inventory::Stack) -> bool {
    match stack.effective_value(component_core::component_ids::ENCHANTMENTS) {
        Some(component_core::Value::Enchantments(levels)) => {
            levels.get(&(SILK_TOUCH_ID as u32)).copied().unwrap_or(0) >= 1
        }
        _ => false,
    }
}

pub fn fortune_level(stack: &crate::inventory::Stack) -> u32 {
    match stack.effective_value(component_core::component_ids::ENCHANTMENTS) {
        Some(component_core::Value::Enchantments(levels)) => {
            levels.get(&(FORTUNE_ID as u32)).copied().unwrap_or(0)
        }
        _ => 0,
    }
}

/// `CombatRules#getDamageAfterMagicAbsorb`: `damage * (1 - clamp(armor,0,20)/25)`.
pub fn damage_after_enchantment_armor(damage: f32, enchantment_armor: f32) -> f32 {
    let real = enchantment_armor.clamp(0.0, 20.0);
    damage * (1.0 - real / 25.0)
}

/// `unbreaking.json` -> `remove_binomial` chance, as a fraction `num/den`.
///
/// Armour and everything else use different linear curves:
///   armour: num = 2 + 2*(L-1), den = 10 + 5*(L-1)
///   other : num = 1 + 1*(L-1), den =  2 + 1*(L-1)
/// The Unbreaking level on a stack (0 when absent).
///
/// Reads the `ENCHANTMENTS` component: a map of enchantment id -> level.
pub fn unbreaking_level(stack: &crate::inventory::Stack) -> u32 {
    match stack.effective_value(component_core::component_ids::ENCHANTMENTS) {
        Some(component_core::Value::Enchantments(levels)) => {
            levels.get(&(UNBREAKING_ID as u32)).copied().unwrap_or(0)
        }
        _ => 0,
    }
}

pub fn unbreaking_chance(level: u32, armour: bool) -> f32 {
if level == 0 {
    return 0.0;
}
let above = (level - 1) as f32;
if armour {
    (2.0 + 2.0 * above) / (10.0 + 5.0 * above)
} else {
    (1.0 + 1.0 * above) / (2.0 + 1.0 * above)
}
}

/// `EnchantmentHelper#processDurabilityChange` for Unbreaking only.
///
/// `RemoveBinomial.process` performs `amount` Bernoulli trials at chance `p` and subtracts
/// the number of successes from the damage, so the durability actually lost is
/// `amount - successes`.  Returns the (possibly reduced) amount.
pub fn unbreaking_durability_change(
amount: u32,
level: u32,
armour: bool,
mut roll: impl FnMut() -> f32,
) -> u32 {
if amount == 0 || level == 0 {
    return amount;
}
let p = unbreaking_chance(level, armour);
if p <= 0.0 {
    return amount;
}
let mut removed = 0u32;
for _ in 0..amount {
    if roll() < p {
        removed += 1;
    }
}
amount.saturating_sub(removed)
}

impl EnchantmentRegistry {
    pub fn builtin() -> Self {
        let mut registry = Registry::new(Identifier::literal("minecraft", "enchantment"));
        for (path, tags, ex, weight, max_level, (k1, b1, p1), (k2, b2, p2), anvil, mask, curse) in
            ENCHANTMENT_DATA.iter().copied()
        {
            registry
                .register(
                    Identifier::literal("minecraft", path),
                    Enchantment {
                        id: registry.len(),
                        path,
                        supported_item_tags: tags,
                        exclusive_tags: ex,
                        weight,
                        max_level,
                        min_cost: EnchantmentCost { kind: k1, base: b1, per_level: p1 },
                        max_cost: EnchantmentCost { kind: k2, base: b2, per_level: p2 },
                        anvil_cost: anvil,
                        slot_mask: mask,
                        cursed: curse != 0,
                    },
                )
                .expect("duplicate enchantment");
        }
        registry.freeze();
        EnchantmentRegistry { registry }
    }

    pub fn len(&self) -> usize {
        self.registry.len()
    }

pub fn by_id(&self, id: usize) -> Option<&Enchantment> {
        self.registry.by_id(id)
    }

    pub fn id_of(&self, path: &str) -> Option<usize> {
        Identifier::try_parse(&format!("minecraft:{path}"))
            .and_then(|ident| self.registry.get_id(&ident))
    }

    /// Whether two enchants share an exclusive tag (conflict group) —
    /// `Enchantment.canApplyToSameItem` semantics.
    pub fn conflicts(&self, a: &Enchantment, b: &Enchantment) -> bool {
        (!a.exclusive_tags.is_empty() && a.exclusive_tags != "-" && a.exclusive_tags == b.exclusive_tags)
    }

    pub fn iter(&self) -> impl Iterator<Item = (usize, &Identifier, &Enchantment)> + '_ {
        self.registry.iter()
    }
}

pub static ENCHANTMENTS: LazyLock<EnchantmentRegistry> = LazyLock::new(EnchantmentRegistry::builtin);

#[cfg(test)]

mod tests {
    use super::*;

    /// The enchantment id constants must point at the right registry rows.
    ///
    /// E329 shipped `UNBREAKING_ID = 1`, which is **fire_protection** — so the Unbreaking
    /// durability reduction never fired for a real tool, while its unit test passed because it
    /// injected the constant instead of a registry id.  This test resolves every constant
    /// against the real registry by NAME, so a wrong number fails immediately.
    #[test]
    fn e331_enchantment_id_constants_match_the_registry_by_name() {
        let r = reg();
        let cases: &[(&str, usize)] = &[
            ("protection", PROTECTION_ID),
            ("sharpness", SHARPNESS_ID),
            ("smite", SMITE_ID),
            ("bane_of_arthropods", BANE_OF_ARTHROPODS_ID),
            ("unbreaking", UNBREAKING_ID),
        ];
        for (name, id) in cases {
            assert_eq!(
                r.by_id(*id).map(|e| e.path),
                Some(*name),
                "id {id} must be {name}, got {:?}",
                r.by_id(*id).map(|e| e.path)
            );
            // ... and the reverse direction agrees.
            assert_eq!(r.id_of(name), Some(*id), "id_of({name})");
        }
    }

    /// `minecraft:damage` bonus values for Sharpness / Smite / Bane.
    ///
    /// sharpness: linear(base 1.0, per 0.5) always
    /// smite    : linear(base 2.5, per 2.5) vs #sensitive_to_smite
    /// bane     : linear(base 2.5, per 2.5) vs #sensitive_to_bane_of_arthropods
    #[test]
    fn e331_damage_bonus_matches_the_enchantment_data_files() {
        let close = |a: f32, b: f32| (a - b).abs() < 1e-6;

        // Sharpness applies to any target: L1 1.0, L2 1.5, L3 2.0, L5 3.0
        assert!(close(damage_bonus(1, 0, 0, false, false), 1.0));
        assert!(close(damage_bonus(2, 0, 0, false, false), 1.5));
        assert!(close(damage_bonus(3, 0, 0, false, false), 2.0));
        assert!(close(damage_bonus(5, 0, 0, false, false), 3.0));

        // Smite only against its tag.
        assert!(close(damage_bonus(0, 1, 0, false, false), 0.0), "wrong target");
        assert!(close(damage_bonus(0, 1, 0, true, false), 2.5), "L1 vs undead");
        assert!(close(damage_bonus(0, 3, 0, true, false), 7.5), "L3 vs undead");
        assert!(close(damage_bonus(0, 5, 0, true, false), 12.5), "L5 vs undead");

        // Bane only against arthropods.
        assert!(close(damage_bonus(0, 0, 2, false, false), 0.0), "wrong target");
        assert!(close(damage_bonus(0, 0, 2, false, true), 5.0), "L2 vs arthropod");

        // They add (a weapon cannot normally have both, but the sum must be right).
        assert!(close(damage_bonus(2, 1, 0, true, false), 1.5 + 2.5));
        // No enchantment -> no bonus.
        assert!(close(damage_bonus(0, 0, 0, true, true), 0.0));
    }

    /// E337: Silk Touch's loot predicate is just `ENCHANTMENTS[silk_touch] >= 1`;
    /// level 0 / absent / unrelated enchantments must not trigger it.
    #[test]
    fn e337_silk_touch_predicate_reads_a_real_stack() {
        use component_core::{Patch, Value};
        use component_core::component_ids::ENCHANTMENTS as ENCH_COMPONENT;
        let r = reg();
        assert_eq!(r.by_id(SILK_TOUCH_ID).map(|e| e.path), Some("silk_touch"));
        assert_eq!(r.id_of("silk_touch"), Some(SILK_TOUCH_ID));

        let pick = crate::items::item_registry().id_of("diamond_pickaxe").unwrap() as u32;
        assert!(!has_silk_touch(&crate::inventory::Stack::of(pick, 1)));

        let enchanted = |level: u32| {
            let mut levels = std::collections::BTreeMap::new();
            levels.insert(SILK_TOUCH_ID as u32, level);
            levels.insert(EFFICIENCY_ID as u32, 3); // unrelated
            let mut patch = Patch::default();
            patch.set(ENCH_COMPONENT, Value::Enchantments(levels));
            crate::inventory::Stack::with_patch(pick, 1, patch)
        };
        assert!(!has_silk_touch(&enchanted(0)));
        assert!(has_silk_touch(&enchanted(1)));
    }

    #[test]
    fn fortune_reads_the_real_stack_component() {
        use component_core::{Patch, Value};
        let pick = crate::items::item_registry().id_of("diamond_pickaxe").unwrap() as u32;
        assert_eq!(fortune_level(&crate::inventory::Stack::of(pick, 1)), 0);
        let mut levels = std::collections::BTreeMap::new();
        levels.insert(FORTUNE_ID as u32, 3);
        levels.insert(EFFICIENCY_ID as u32, 5);
        let mut patch = Patch::default();
        patch.set(component_core::component_ids::ENCHANTMENTS, Value::Enchantments(levels));
        assert_eq!(fortune_level(&crate::inventory::Stack::with_patch(pick, 1, patch)), 3);
        assert_eq!(reg().by_id(FORTUNE_ID).map(|e| e.path), Some("fortune"));
    }

    /// E335: Efficiency's LevelsSquared(added 1.0) = L² + 1, from efficiency.json.
    #[test]
    fn e335_mining_efficiency_matches_levels_squared() {
        let close = |a: f32, b: f32| (a - b).abs() < 1e-6;
        assert!(close(mining_efficiency(0), 0.0));
        assert!(close(mining_efficiency(1), 2.0));
        assert!(close(mining_efficiency(2), 5.0));
        assert!(close(mining_efficiency(3), 10.0));
        assert!(close(mining_efficiency(5), 26.0));
        let r = reg();
        assert_eq!(r.by_id(EFFICIENCY_ID).map(|e| e.path), Some("efficiency"));
        assert_eq!(r.id_of("efficiency"), Some(EFFICIENCY_ID));
    }

    /// E335: the Efficiency level must be read from a real patched stack.
    #[test]
    fn e335_efficiency_level_reads_from_a_real_enchanted_stack() {
        use component_core::{Patch, Value};
        use component_core::component_ids::ENCHANTMENTS as ENCH_COMPONENT;
        let pick = crate::items::item_registry().id_of("diamond_pickaxe").unwrap() as u32;
        assert_eq!(efficiency_level(&crate::inventory::Stack::of(pick, 1)), 0);
        let mut levels = std::collections::BTreeMap::new();
        levels.insert(EFFICIENCY_ID as u32, 4);
        levels.insert(UNBREAKING_ID as u32, 3); // unrelated: ignored
        let mut patch = Patch::default();
        patch.set(ENCH_COMPONENT, Value::Enchantments(levels));
        let enchanted = crate::inventory::Stack::with_patch(pick, 1, patch);
        assert_eq!(efficiency_level(&enchanted), 4);
        assert!(close_f32(mining_efficiency(efficiency_level(&enchanted)), 17.0));
    }

    fn close_f32(a: f32, b: f32) -> bool { (a - b).abs() < 1e-6 }

    /// E333: armour protection linear curves, class predicates and the clamp formula all
    /// come from the jar's data files / `CombatRules#getDamageAfterMagicAbsorb`.
    #[test]
    fn e333_protection_matches_the_data_files_and_combat_rules() {
        let close = |a: f32, b: f32| (a - b).abs() < 1e-6;

        // Linear curves: protection L1..4 = 1,2,3,4; fire/blast/projectile L1..4 = 2,4,6,8.
        assert!(close(damage_protection(&[(1, 0, 0, 0)], false, false, false), 1.0));
        assert!(close(damage_protection(&[(4, 0, 0, 0)], false, false, false), 4.0));
        assert!(close(damage_protection(&[(0, 2, 0, 0)], true, false, false), 4.0));
        assert!(close(damage_protection(&[(0, 0, 3, 0)], false, true, false), 6.0));
        assert!(close(damage_protection(&[(0, 0, 0, 4)], false, false, true), 8.0));

        // Conditional effects contribute nothing for the wrong damage class.
        assert!(close(damage_protection(&[(0, 4, 4, 4)], false, false, false), 0.0));
        // Sums over four armour pieces, and multiple classes can match together.
        let four = [(1, 0, 0, 0), (1, 0, 0, 0), (0, 1, 0, 0), (0, 0, 1, 0)];
        assert!(close(damage_protection(&four, true, true, false), 1.0 + 1.0 + 2.0 + 2.0));
        assert!(close(damage_protection(&[], true, true, true), 0.0));

        // CombatRules: clamp to [0,20] then damage * (1 - a/25).
        assert!(close(damage_after_enchantment_armor(20.0, 0.0), 20.0));
        assert!(close(damage_after_enchantment_armor(20.0, 5.0), 16.0));
        assert!(close(damage_after_enchantment_armor(20.0, 20.0), 4.0));
        assert!(close(damage_after_enchantment_armor(20.0, 40.0), 4.0), "clamped at 20");
        assert!(close(damage_after_enchantment_armor(20.0, -5.0), 20.0), "clamped at 0");
    }

    /// The four protection ids must resolve by name, like E331's weapon ids (E329 lesson).
    #[test]
    fn e333_protection_id_constants_match_the_registry_by_name() {
        let r = reg();
        let cases: &[(&str, usize)] = &[
            ("protection", PROTECTION_ID),
            ("fire_protection", FIRE_PROTECTION_ID),
            ("blast_protection", BLAST_PROTECTION_ID),
            ("projectile_protection", PROJECTILE_PROTECTION_ID),
        ];
        for (name, id) in cases {
            assert_eq!(r.by_id(*id).map(|e| e.path), Some(*name), "id {id}");
            assert_eq!(r.id_of(name), Some(*id), "id_of({name})");
        }
    }

    /// `protection_levels` must read a real patched stack under the correct ids.
    #[test]
    fn e333_protection_levels_read_from_a_real_enchanted_stack() {
        use component_core::{Patch, Value};
        use component_core::component_ids::ENCHANTMENTS as ENCH_COMPONENT;
        let chest = crate::items::item_registry().id_of("diamond_chestplate").unwrap() as u32;

        let plain = crate::inventory::Stack::of(chest, 1);
        assert_eq!(protection_levels(&plain), (0, 0, 0, 0));

        let mut levels = std::collections::BTreeMap::new();
        levels.insert(PROTECTION_ID as u32, 4);
        levels.insert(FIRE_PROTECTION_ID as u32, 2);
        levels.insert(BLAST_PROTECTION_ID as u32, 3);
        levels.insert(PROJECTILE_PROTECTION_ID as u32, 1);
        levels.insert(UNBREAKING_ID as u32, 3); // unrelated: must be ignored
        let mut patch = Patch::default();
        patch.set(ENCH_COMPONENT, Value::Enchantments(levels));
        let enchanted = crate::inventory::Stack::with_patch(chest, 1, patch);
        assert_eq!(protection_levels(&enchanted), (4, 2, 3, 1));
    }

    /// `damage_enchantment_levels` must read the three ids from a REAL patched stack.
    ///
    /// This is the boundary that E329 lacked: its pure test injected the constant, so a wrong
    /// id went unnoticed for a real tool.  Here the levels are stored under the constant ids
    /// and must come back out, and an unrelated enchantment must be ignored.
    #[test]
    fn e331_damage_levels_read_from_a_real_enchanted_stack() {
        use component_core::{Patch, Value};
        use component_core::component_ids::ENCHANTMENTS as ENCH_COMPONENT;
        let sword = crate::items::item_registry().id_of("diamond_sword").unwrap() as u32;

        let plain = crate::inventory::Stack::of(sword, 1);
        assert_eq!(damage_enchantment_levels(&plain), (0, 0, 0));

        let mut levels = std::collections::BTreeMap::new();
        levels.insert(SHARPNESS_ID as u32, 3);
        levels.insert(SMITE_ID as u32, 2);
        levels.insert(BANE_OF_ARTHROPODS_ID as u32, 1);
        levels.insert(UNBREAKING_ID as u32, 3); // unrelated: must be ignored
        let mut patch = Patch::default();
        patch.set(ENCH_COMPONENT, Value::Enchantments(levels));
        let enchanted = crate::inventory::Stack::with_patch(sword, 1, patch);
        assert_eq!(damage_enchantment_levels(&enchanted), (3, 2, 1));
    }

    /// The Smite/Bane target tags, expanded from the jar's `entity_type` tags.
    #[test]
    fn e331_smite_and_bane_target_tags_match_the_data_pack() {
        // #sensitive_to_smite -> #undead -> #skeletons + #zombies + wither + phantom
        for undead in [
            "skeleton", "stray", "wither_skeleton", "skeleton_horse", "bogged", "parched",
            "zombie_horse", "camel_husk", "zombie", "zombie_villager", "zombified_piglin",
            "zoglin", "drowned", "husk", "zombie_nautilus", "wither", "phantom",
        ] {
            assert!(target_is_smite_sensitive(Some(undead)), "{undead} is undead");
        }
        for not_undead in ["cow", "pig", "player", "bee", "spider"] {
            assert!(!target_is_smite_sensitive(Some(not_undead)), "{not_undead}");
        }

        for arthropod in ["bee", "endermite", "silverfish", "spider", "cave_spider"] {
            assert!(target_is_arthropod(Some(arthropod)), "{arthropod} is an arthropod");
        }
        for not_arthropod in ["cow", "zombie", "skeleton", "player"] {
            assert!(!target_is_arthropod(Some(not_arthropod)), "{not_arthropod}");
        }

        // Unknown / absent targets match nothing.
        assert!(!target_is_smite_sensitive(None));
        assert!(!target_is_arthropod(None));
        assert!(!target_is_smite_sensitive(Some("nonexistent_entity")));
    }

    /// R04.4.1: the Unbreaking chance curves must match `unbreaking.json`.
    ///
    /// armour: num = 2 + 2*(L-1), den = 10 + 5*(L-1)  -> L1 0.2, L2 4/15, L3 0.3
    /// other : num = 1 + 1*(L-1), den =  2 + 1*(L-1)  -> L1 0.5, L2 2/3, L3 0.75
    #[test]
    fn e329_unbreaking_chance_matches_the_data_file() {
        let close = |a: f32, b: f32| (a - b).abs() < 1e-6;
        assert!(close(unbreaking_chance(0, false), 0.0), "level 0 has no effect");
        assert!(close(unbreaking_chance(1, false), 0.5), "L1 other = 1/2");
        assert!(close(unbreaking_chance(2, false), 2.0 / 3.0), "L2 other = 2/3");
        assert!(close(unbreaking_chance(3, false), 3.0 / 4.0), "L3 other = 3/4");
        assert!(close(unbreaking_chance(1, true), 2.0 / 10.0), "L1 armour = 2/10");
        assert!(close(unbreaking_chance(2, true), 4.0 / 15.0), "L2 armour = 4/15");
        assert!(close(unbreaking_chance(3, true), 6.0 / 20.0), "L3 armour = 6/20");
        for lvl in 1..=3 {
            assert!(
                unbreaking_chance(lvl, true) < unbreaking_chance(lvl, false),
                "armour has a LOWER removal chance than other items at level {lvl}"
            );
        }
    }

    /// The reduction is a per-point Bernoulli trial: the extremes are exact.
    #[test]
    fn e329_unbreaking_reduction_is_per_point_and_respects_the_extremes() {
        assert_eq!(unbreaking_durability_change(1, 0, false, || 0.0), 1, "no level");
        assert_eq!(unbreaking_durability_change(5, 3, false, || 0.0), 0, "all removed");
        assert_eq!(unbreaking_durability_change(5, 3, false, || 1.0), 5, "none removed");
        assert_eq!(unbreaking_durability_change(0, 3, false, || 0.0), 0, "amount 0");

        let mut i = 0u32;
        let reduced = unbreaking_durability_change(10, 1, false, || {
            i += 1;
            if i % 2 == 0 { 0.1 } else { 0.9 }
        });
        assert_eq!(reduced, 5, "p = 0.5 over 10 points leaves about half");

        let rolls: Vec<f32> = (0..20).map(|k| (k as f32) / 20.0).collect();
        let at = |lvl: u32| {
            let mut n = 0usize;
            unbreaking_durability_change(20, lvl, false, || {
                let v = rolls[n % rolls.len()];
                n += 1;
                v
            })
        };
        assert!(at(3) < at(1), "a higher level must leave less damage");
    }

    fn reg() -> EnchantmentRegistry {
        EnchantmentRegistry::builtin()
    }

    #[test]
    fn native_registry_ids_drive_combat_and_protection_without_static_aliases() {
        let context = crate::inventory::native_component_context();
        let sharp = context.id_by_registry("minecraft:enchantment", "minecraft:sharpness").unwrap();
        let protection = context.id_by_registry("minecraft:enchantment", "minecraft:protection").unwrap();
        assert_ne!(sharp, SHARPNESS_ID as u32);
        let mut patch = component_core::Patch::default();
        let mut levels = std::collections::BTreeMap::new();
        levels.insert(sharp, 3);
        levels.insert(protection, 2);
        patch.set(component_core::component_ids::ENCHANTMENTS, component_core::Value::Enchantments(levels));
        let item = crate::items::item_registry().id_of("diamond_sword").unwrap() as u32;
        let stack = crate::inventory::Stack::with_patch(item, 1, patch);
        assert_eq!(damage_levels_with_context(&stack, &context), (3, 0, 0));
        assert_eq!(protection_levels_with_context(&stack, &context), (2, 0, 0, 0));
        assert_eq!(level_with_context(&stack, "unbreaking", &context), 0);
    }

    #[test]
    fn registry_size_and_bounds() {
        let r = reg();
        assert_eq!(r.len(), 43);
        assert_eq!(r.by_id(0).unwrap().path, "protection");
        assert_eq!(r.by_id(42).unwrap().path, "vanishing_curse");
    }

    #[test]
    fn protection_definition() {
        let r = reg();
        let e = r.by_id(0).unwrap();
        assert_eq!(e.supported_item_tags, "ARMOR_ENCHANTABLE");
        assert_eq!(e.exclusive_tags, "ARMOR_EXCLUSIVE");
        assert_eq!(e.weight, 10);
        assert_eq!(e.max_level, 4);
        // dynamicCost(1, 11): level1=1, level2=12, level4=34
        assert_eq!(e.min_cost.value_at_level(1), 1);
        assert_eq!(e.min_cost.value_at_level(2), 12);
        assert_eq!(e.min_cost.value_at_level(4), 34);
        // dynamicCost(12, 11): level1=12, level4=43
        assert_eq!(e.max_cost.value_at_level(1), 12);
        assert_eq!(e.max_cost.value_at_level(4), 45);
        assert_eq!(e.anvil_cost, 1);
        assert_eq!(e.slot_mask, 1u16 << 8); // ARMOR
    }

    #[test]
    fn constant_costs() {
        let r = reg();
        let aqua = r.by_id(r.id_of("aqua_affinity").unwrap()).unwrap();
        assert_eq!(aqua.min_cost.value_at_level(1), 1);
        assert_eq!(aqua.max_cost.value_at_level(1), 41);
        let binding = r.by_id(r.id_of("binding_curse").unwrap()).unwrap();
        assert!(binding.cursed);
        assert_eq!(binding.min_cost.value_at_level(1), 25);
        assert_eq!(binding.max_cost.value_at_level(1), 50);
        assert_eq!(binding.anvil_cost, 8);
    }

    #[test]
    fn slot_groups() {
        let r = reg();
        assert_eq!(r.by_id(r.id_of("sharpness").unwrap()).unwrap().slot_mask, 1u16 << 1); // MAINHAND
        assert_eq!(r.by_id(r.id_of("mending").unwrap()).unwrap().slot_mask, 1); // ANY
        assert_eq!(r.by_id(r.id_of("depth_strider").unwrap()).unwrap().slot_mask, 1u16 << 4); // FEET
    }

    #[test]
    fn thorns_has_primary_item_tag() {
        let r = reg();
        let thorns = r.by_id(r.id_of("thorns").unwrap()).unwrap();
        // definition(supported, primary, ...) — both tags recorded
        assert_eq!(thorns.supported_item_tags, "ARMOR_ENCHANTABLE+CHEST_ARMOR_ENCHANTABLE");
    }

    #[test]
    fn conflict_groups() {
        let r = reg();
        let prot = r.by_id(0).unwrap(); // protection, ARMOR_EXCLUSIVE
        let fire = r.by_id(r.id_of("fire_protection").unwrap()).unwrap();
        assert!(r.conflicts(prot, fire));
        let feather = r.by_id(r.id_of("feather_falling").unwrap()).unwrap();
        assert!(!r.conflicts(prot, feather));
        let sharp = r.by_id(r.id_of("sharpness").unwrap()).unwrap();
        assert!(!r.conflicts(sharp, fire));
    }

    #[test]
    fn curse_flags() {
        let r = reg();
        let cursed: Vec<_> = r.iter().filter(|(_, _, e)| e.cursed).collect();
        assert_eq!(cursed.len(), 2);
        let paths: Vec<_> = cursed.iter().map(|(_, _, e)| e.path).collect();
        assert!(paths.contains(&"binding_curse"));
        assert!(paths.contains(&"vanishing_curse"));
    }
}
