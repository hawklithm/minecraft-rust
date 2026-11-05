//! Tag inventory (L2-207 part 2), replicated from `net.minecraft.tags.*`
//! (decompiled server-26.3.jar) + the embedded jar's tag JSON layout.
//!
//! Evidence (work/FINDINGS_LEDGER.md E21):
//!  - 857 `TagKey` constants across 20 tag registries (block 284, item 219,
//!    worldgen/biome 86, villager_trade 73, entity_type 49, damage_type 36,
//!    worldgen/structure 33, enchantment 29, banner_pattern 11, fluid 10,
//!    game_event 5, potion 5, timeline 4, instrument 3,
//!    point_of_interest_type 3, dialog 2, worldgen/world_preset 2,
//!    painting_variant 1, worldgen/feature 1,
//!    worldgen/flat_level_generator_preset 1).
//!  - Block/item tags share one identity via `BlockItemTagId.create(block,
//!    item)`; 3 of the 83 shared ids are two-arg (standing_signs/signs,
//!    ceiling_hanging_signs/hanging_signs, bee_attractive/bee_food) — the
//!    `.block()` and `.item()` sides resolve to DIFFERENT paths.
//!  - `Registries.ITEM = createRegistryKey(DecoratedPotBlockEntity.TAG_ITEM)`
//!    — TAG_ITEM="item" (yet another non-literal, same family as LOCK/TARGET/ITEM).
//!  - Tag CONTENTS are data-driven JSON (883 files in the embedded jar).
//!    Java constants and JSON files track closely (block 284/300, item 219/236);
//!    enchantment inverts (29 constants / 22 JSON) — some tags exist only as
//!    Java references with no vanilla table.

use crate::tags_data::{TAG_JSON_COUNTS, TAG_PATHS};

#[derive(Debug, Clone)]
pub struct TagInventory {
    paths: Vec<(&'static str, &'static str)>,
}

impl TagInventory {
    pub fn builtin() -> Self {
        TagInventory { paths: TAG_PATHS.to_vec() }
    }

    pub fn len(&self) -> usize {
        self.paths.len()
    }

    /// Constant count for one tag registry (json directory name).
    pub fn constants_in(&self, registry_dir: &str) -> usize {
        self.paths.iter().filter(|(d, _)| *d == registry_dir).count()
    }

    /// Vanilla JSON table count for one registry (embedded jar scan).
    pub fn json_in(registry_dir: &str) -> Option<u32> {
        TAG_JSON_COUNTS.iter().find(|(d, _)| *d == registry_dir).map(|(_, c)| *c)
    }

    pub fn contains(&self, registry_dir: &str, path: &str) -> bool {
        self.paths.iter().any(|(d, p)| *d == registry_dir && *p == path)
    }

    pub fn iter(&self) -> impl Iterator<Item = &(&str, &str)> {
        self.paths.iter()
    }
}

pub static TAGS: std::sync::LazyLock<TagInventory> = std::sync::LazyLock::new(TagInventory::builtin);

#[cfg(test)]
mod tests {
    use super::*;

    fn inv() -> TagInventory {
        TagInventory::builtin()
    }

    #[test]
    fn total_constant_count() {
        assert_eq!(inv().len(), 857);
    }

    #[test]
    fn per_registry_counts() {
        let i = inv();
        assert_eq!(i.constants_in("block"), 284);
        assert_eq!(i.constants_in("item"), 219);
        assert_eq!(i.constants_in("worldgen/biome"), 86);
        assert_eq!(i.constants_in("villager_trade"), 73);
        assert_eq!(i.constants_in("entity_type"), 49);
        assert_eq!(i.constants_in("damage_type"), 36);
        assert_eq!(i.constants_in("worldgen/structure"), 33);
        assert_eq!(i.constants_in("enchantment"), 29);
        assert_eq!(i.constants_in("banner_pattern"), 11);
    }

    #[test]
    fn known_tags_present() {
        let i = inv();
        assert!(i.contains("block", "fox_immune_to"));
        assert!(i.contains("block", "polar_bear_immune_to"));
        assert!(i.contains("item", "piglin_repellents"));
        assert!(i.contains("item", "enchantable/armor"));
        assert!(i.contains("worldgen/biome", "has_structure/igloo"));
        assert!(i.contains("entity_type", "freeze_immune_entity_types"));
    }

    #[test]
    fn two_arg_block_item_tags_differ() {
        let i = inv();
        // BlockItemTagId.create("standing_signs", "signs") — different paths per side
        assert!(i.contains("block", "standing_signs"));
        assert!(i.contains("item", "signs"));
        assert!(i.contains("block", "ceiling_hanging_signs"));
        assert!(i.contains("item", "hanging_signs"));
        assert!(i.contains("block", "bee_attractive"));
        assert!(i.contains("item", "bee_food"));
    }

    #[test]
    fn json_counts_and_enchantment_inversion() {
        assert_eq!(TagInventory::json_in("block"), Some(300));
        assert_eq!(TagInventory::json_in("item"), Some(236));
        // more Java constants than vanilla JSON tables
        assert!(inv().constants_in("enchantment") as u32 > TagInventory::json_in("enchantment").unwrap());
        let total: u32 = TAG_JSON_COUNTS.iter().map(|(_, c)| *c).sum();
        assert_eq!(total, 883);
    }
}
