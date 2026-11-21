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

#[derive(Debug, Clone)]
pub struct EnchantmentRegistry {
    registry: Registry<Enchantment>,
}

/// `Enchantments.UNBREAKING` id in the data-registry order.
pub const UNBREAKING_ID: usize = 1;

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
