//! Item registry (L2-202), replicated from `net.minecraft.world.item.Items`
//! + `ItemIds` + `BlockItemIds` (decompiled server-26.3.jar).
//!
//! Evidence (see work/FINDINGS_LEDGER.md E16):
//!  - 1658 items in registration order (== item registry ID, air=0). Sources:
//!    301 plain ItemIds + 88 spawn eggs (`createSpawnEgg` = entity path +
//!    "_spawn_egg") + 68 music discs (`createMusicDisc` = "music_disc_" + song
//!    path) + 4 dye collections x 16 + 18 armor-trim smithing templates
//!    (pattern + "_smithing_template") + 23 pottery sherds (pattern +
//!    "_pottery_sherd"), plus 16 BlockItemIds dye collections x 16 and 16
//!    WeatheringCopper collections x 8; the rest are single registerBlock /
//!    registerItem / registerSpawnEgg call sites.
//!  - Stack size: `Item.DEFAULT_MAX_STACK_SIZE = 64` (Item.java L133);
//!    `stacksTo(n)` overrides; `durability(n)` forces stack 1 + max_damage n
//!    (Item.Properties L228-232).
//!  - Tool items carry no explicit durability — the material supplies it
//!    (ToolMaterial.java: WOOD 59, STONE 131, COPPER 190, IRON 250, DIAMOND
//!    1561, GOLD 32, NETHERITE 2031), resolved by work/extract_items.py.
//!  - 16 `registerItem` sites use `createBlockItemWithCustomItemName(Blocks.X)`:
//!    the item is still a BlockItem whose block is X (redstone->redstone_wire,
//!    string->tripwire, wheat_seeds->wheat, ...).

use std::collections::HashMap;

use crate::items_data::ITEM_DATA;
use crate::registry::{Identifier, Registry};

/// One registered item, mirroring the observable surface of
/// `net.minecraft.world.item.Item` used by inventory/crafting paths.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Item {
    pub id: usize,
    /// Registry path (namespace always `minecraft`), e.g. `golden_hoe`.
    pub name: &'static str,
    /// Block this item places, `None` for non-block items. Block items built
    /// from two-arg `BlockItemId.create(block, item)` (redstone_wire/redstone)
    /// or `createBlockItemWithCustomItemName` (seeds, string, ...) included.
    pub block_name: Option<&'static str>,
    /// `Item#getMaxStackSize` (DataComponents.MAX_STACK_SIZE, default 64).
    pub max_stack_size: u16,
    /// `DataComponents.MAX_DAMAGE`; 0 when the item has no durability.
    pub max_damage: u16,
}

impl Item {
    pub fn is_block_item(&self) -> bool {
        self.block_name.is_some()
    }
}

/// The live built-in item registry (registration order == wire id). Built once
/// and shared by the interaction runtime, the container menus and the probes.
pub fn item_registry() -> &'static ItemRegistry {
    static REG: std::sync::OnceLock<ItemRegistry> = std::sync::OnceLock::new();
    REG.get_or_init(ItemRegistry::builtin)
}

/// Item registry holder. `registry` is the insertion-ordered `Registry<Item>`
/// (id = registration order); `by_name` is a fast name->id index.
#[derive(Debug, Clone)]
pub struct ItemRegistry {
    registry: Registry<Item>,
    by_name: HashMap<&'static str, usize>,
}

impl ItemRegistry {
    /// Build the full built-in item registry from `ITEM_DATA`
    /// (registration order, as `Items.<clinit>` performs it).
    pub fn builtin() -> Self {
        let mut registry = Registry::new(Identifier::literal("minecraft", "item"));
        let mut by_name = HashMap::new();
        for (name, block_name, max_stack_size, max_damage) in ITEM_DATA {
            let id = registry
                .register(
                    Identifier::literal("minecraft", name),
                    Item {
                        id: registry.len(),
                        name,
                        block_name,
                        max_stack_size,
                        max_damage,
                    },
                )
                .expect("duplicate item id in built-in registry");
            by_name.insert(name, id);
        }
        registry.freeze();
        ItemRegistry { registry, by_name }
    }

    pub fn len(&self) -> usize {
        self.registry.len()
    }

    pub fn is_empty(&self) -> bool {
        self.registry.is_empty()
    }

    /// `Registry#getId(minecraft:<name>)`.
    pub fn id_of(&self, name: &str) -> Option<usize> {
        self.by_name.get(name).copied()
    }

    /// Read older replica save names without admitting aliases in commands or wire IDs.
    /// Only the eighteen historical armor-trim template spellings can fall back.
    pub fn id_of_persisted(&self, name: &str) -> Option<usize> {
        let path = name.strip_prefix("minecraft:").unwrap_or(name);
        if path.contains(':') {
            return None;
        }
        self.id_of(path).or_else(|| {
            let pattern = path.strip_suffix("_smithing_template")?;
            self.id_of(&format!("{pattern}_armor_trim_smithing_template"))
        })
    }

    /// `Registry#getValue(id)`.
    pub fn by_id(&self, id: usize) -> Option<&Item> {
        self.registry.by_id(id)
    }

    pub fn name_of(&self, id: usize) -> Option<&'static str> {
        self.by_id(id).map(|i| i.name)
    }

    pub fn get(&self, name: &str) -> Option<&Item> {
        self.by_name.get(name).and_then(|id| self.registry.by_id(*id))
    }

    /// Reverse lookup: the item that places `block_name`, if any.
    pub fn item_of_block(&self, block_name: &str) -> Option<&Item> {
        self.registry.iter().find_map(|(_, _, item)| {
            (item.block_name == Some(block_name)).then(|| item)
        })
    }

    pub fn iter(&self) -> impl Iterator<Item = (usize, &Identifier, &Item)> + '_ {
        self.registry.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::BlockRegistry;

    fn reg() -> ItemRegistry {
        ItemRegistry::builtin()
    }

    #[test]
    fn registry_size_and_air_first() {
        let r = reg();
        assert_eq!(r.len(), 1658);
        assert_eq!(r.name_of(0), Some("air"));
        assert_eq!(r.id_of("air"), Some(0));
    }

    #[test]
    fn legacy_template_aliases_are_persistence_only() {
        let r = reg();
        let mut aliases = 0;
        for (id, _, item) in r.iter() {
            assert_eq!(r.id_of_persisted(item.name), Some(id));
            assert_eq!(r.id_of_persisted(&format!("minecraft:{}", item.name)), Some(id));
            if let Some(pattern) = item.name.strip_suffix("_armor_trim_smithing_template") {
                aliases += 1;
                let legacy = format!("{pattern}_smithing_template");
                assert_eq!(r.id_of_persisted(&legacy), Some(id));
                assert_eq!(r.id_of_persisted(&format!("minecraft:{legacy}")), Some(id));
                assert!(r.id_of(&legacy).is_none());
                assert!(r.get(&legacy).is_none());
                assert!(r.id_of_persisted(&format!("other:{legacy}")).is_none());
            }
        }
        assert_eq!(aliases, 18);
        assert!(r.id_of_persisted("unknown_smithing_template").is_none());
        assert!(r.id_of_persisted("other:stone").is_none());
        assert!(r.id_of_persisted("minecraft:minecraft:stone").is_none());
    }

    #[test]
    fn official_all_item_ids_and_prototypes() {
        let expected: Vec<serde_json::Value> = serde_json::from_str(
            include_str!("../tests/fixtures/item_prototypes_26_3.json")
        ).unwrap();
        let r = reg();
        assert_eq!(expected.len(), 1658);
        assert_eq!(r.len(), expected.len());
        for row in expected {
            let id = row["id"].as_u64().unwrap() as usize;
            let name = row["name"].as_str().unwrap().strip_prefix("minecraft:").unwrap();
            let item = r.by_id(id).unwrap();
            assert_eq!(item.name, name, "registry id {id}");
            assert_eq!(r.id_of(name), Some(id));
            assert_eq!(item.max_stack_size as u64, row["max_stack"].as_u64().unwrap(), "{name}");
            assert_eq!(item.max_damage as u64, row["max_damage"].as_u64().unwrap(), "{name}");
        }
    }

    #[test]
    fn names_are_unique_and_match_registry_order() {
        let r = reg();
        for (id, _key, item) in r.iter() {
            assert_eq!(item.id, id);
            assert_eq!(r.id_of(item.name), Some(id));
            assert_eq!(r.name_of(id), Some(item.name));
        }
    }

    #[test]
    fn known_stack_and_durability_values() {
        let r = reg();
        // golden_hoe: hoe(ToolMaterial.GOLD, ...) -> stack 1, durability 32
        let hoe = r.get("golden_hoe").unwrap();
        assert_eq!((hoe.max_stack_size, hoe.max_damage), (1, 32));
        // diamond_sword: sword(ToolMaterial.DIAMOND, 3.0f, -2.4f) -> 1561
        let sword = r.get("diamond_sword").unwrap();
        assert_eq!((sword.max_stack_size, sword.max_damage), (1, 1561));
        // bow: explicit durability(384)
        assert_eq!((r.get("bow").unwrap().max_stack_size, r.get("bow").unwrap().max_damage), (1, 384));
        // elytra: durability(432), stacksTo not used
        assert_eq!((r.get("elytra").unwrap().max_stack_size, r.get("elytra").unwrap().max_damage), (1, 432));
        // ender_pearl: stacksTo(16)
        assert_eq!(r.get("ender_pearl").unwrap().max_stack_size, 16);
        // saddle: stacksTo(1), no durability
        let saddle = r.get("saddle").unwrap();
        assert_eq!((saddle.max_stack_size, saddle.max_damage), (1, 0));
        // default stack 64
        assert_eq!(r.get("cobblestone").unwrap().max_stack_size, 64);
        // music disc: stacksTo(1)
        assert_eq!(r.get("music_disc_13").unwrap().max_stack_size, 1);
        // shulker box item: stacksTo(1)
        assert_eq!(r.get("shulker_box").unwrap().max_stack_size, 1);
    }

    #[test]
    fn block_item_links() {
        let r = reg();
        // plain two-arg create: redstone item -> redstone_wire block
        assert_eq!(r.get("redstone").unwrap().block_name, Some("redstone_wire"));
        // createBlockItemWithCustomItemName cases
        assert_eq!(r.get("string").unwrap().block_name, Some("tripwire"));
        assert_eq!(r.get("wheat_seeds").unwrap().block_name, Some("wheat"));
        assert_eq!(r.get("melon_seeds").unwrap().block_name, Some("melon_stem"));
        assert_eq!(r.get("carrot").unwrap().block_name, Some("carrots"));
        // stone item is the block item of stone
        assert_eq!(r.get("stone").unwrap().block_name, Some("stone"));
        assert_eq!(r.get("stone").unwrap().id, 1);
        // every block item's block must exist in the block registry
        let blocks = BlockRegistry::builtin();
        for (_, _, item) in r.iter() {
            if let Some(block) = item.block_name {
                assert!(blocks.get(block).is_some(), "block item {} links to unknown block {}", item.name, block);
            }
        }
        assert_eq!(r.iter().filter(|(_, _, i)| i.is_block_item()).count(), 1140);
    }

    #[test]
    fn derived_id_families() {
        let r = reg();
        // spawn egg: entity path + "_spawn_egg"
        assert_eq!(r.get("chicken_spawn_egg").unwrap().name, "chicken_spawn_egg");
        assert!(r.get("copper_golem_spawn_egg").is_some());
        // music disc: "music_disc_" + song path
        assert!(r.get("music_disc_blocks").is_some(), "blocks disc");
        // armor trim template: pattern + "_smithing_template"
        assert!(r.get("sentry_armor_trim_smithing_template").is_some());
        assert!(r.get("netherite_upgrade_smithing_template").is_some());
        // pottery sherd: pattern + "_pottery_sherd"
        assert!(r.get("angler_pottery_sherd").is_some());
        // dye item collection
        assert!(r.get("white_dye").is_some() && r.get("black_dye").is_some());
        // copper item collection (8 states)
        for n in ["cut_copper", "exposed_cut_copper", "weathered_cut_copper", "oxidized_cut_copper",
                  "waxed_cut_copper", "waxed_exposed_cut_copper", "waxed_weathered_cut_copper", "waxed_oxidized_cut_copper"] {
            assert!(r.get(n).is_some(), "missing {}", n);
        }
    }
}
