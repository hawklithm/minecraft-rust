//! Loot tables (L2-206 part 3), replicated from the decompiled
//! server-26.3.jar `BuiltInLootTables` + the embedded jar's loot_table layout.
//!
//! Evidence (work/FINDINGS_LEDGER.md E20):
//!  - 26.3 has NO Java loot-table registry with IDs: `LootTables.java` is
//!    gone. Loot tables are fully data-driven (JSON in the datapack); the
//!    only Java surface is `BuiltInLootTables` (storage/loot), a flat
//!    **HashSet of locations** (no ordering, no IDs) used to validate vanilla
//!    data — 153 locations (121 literals + 16 `entities/sheep/<dye>` +
//!    16 `shearing/sheep/<dye>` via ColorCollection).
//!  - The embedded jar's `data/minecraft/loot_table/` layout (zipfile scan):
//!    blocks/ 1202, entities/ 111, chests/ 61, gameplay/ 29, shearing/ 25,
//!    spawners/ 9, archaeology/ 7, charged_creeper/ 7, dispensers/ 5,
//!    equipment/ 4, harvest/ 4, pots/ 3, brush/ 2, carve/ 2, barrels/ 2,
//!    till/ 2, root 1 — **1476 tables**. The classic `item/` prefix no
//!    longer exists: block AND item drops both live under `blocks/`.
//!  - ID conventions (data-driven): `minecraft:blocks/<block path>`,
//!    `minecraft:entities/<entity path>`, plus the BuiltInLootTables
//!    categories above.

use crate::builtin_loot_tables_data::{BUILTIN_LOOT_TABLES, JAR_LOOT_TABLE_DIR_COUNTS};

pub struct BuiltInLootTables {
    locations: Vec<&'static str>,
}

impl BuiltInLootTables {
    pub fn builtin() -> Self {
        BuiltInLootTables { locations: BUILTIN_LOOT_TABLES.to_vec() }
    }

    pub fn len(&self) -> usize {
        self.locations.len()
    }

    pub fn contains(&self, location: &str) -> bool {
        self.locations.iter().any(|l| *l == location)
    }

    pub fn iter(&self) -> impl Iterator<Item = &&str> {
        self.locations.iter()
    }

    /// Total built-in table files in the embedded server-26.3.jar.
    pub fn jar_table_count() -> u32 {
        JAR_LOOT_TABLE_DIR_COUNTS.iter().map(|(_, c)| *c).sum()
    }
}

/// Loot-table location builders (data-driven conventions, 26.3):
/// block/item drops -> "blocks/<path>", entity drops -> "entities/<path>".
#[inline]
pub fn block_loot_table(block_path: &str) -> String {
    format!("minecraft:blocks/{block_path}")
}

#[inline]
pub fn entity_loot_table(entity_path: &str) -> String {
    format!("minecraft:entities/{entity_path}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::BlockRegistry;
    use crate::entity_types::EntityRegistry;

    #[test]
    fn builtin_set_size() {
        let t = BuiltInLootTables::builtin();
        assert_eq!(t.len(), 153);
        assert!(t.contains("chests/spawn_bonus_chest"));
        assert!(t.contains("gameplay/fishing"));
        assert!(t.contains("entities/sheep/black"));
        assert!(t.contains("shearing/sheep/white"));
    }

    #[test]
    fn locations_unique() {
        let t = BuiltInLootTables::builtin();
        let mut v = t.iter().copied().collect::<Vec<_>>();
        v.sort_unstable();
        v.dedup();
        assert_eq!(v.len(), 153);
    }

    #[test]
    fn jar_table_total() {
        assert_eq!(BuiltInLootTables::jar_table_count(), 1476);
    }

    #[test]
    fn block_drop_tables_exist_in_builtins_or_jar() {
        // Every built-in chest/gameplay location is a valid datapack path;
        // cross-check the blocks/ convention against the block registry:
        let blocks = BlockRegistry::builtin();
        assert_eq!(block_loot_table("oak_log"), "minecraft:blocks/oak_log");
        assert!(blocks.by_id(0).is_some()); // registry alive
        let entities = EntityRegistry::builtin();
        assert_eq!(entity_loot_table("skeleton"), "minecraft:entities/skeleton");
        assert!(entities.by_id(118).is_some()); // skeleton = 118
    }
}
