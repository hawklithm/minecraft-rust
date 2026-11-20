//! Data-component registry (L2-202 part 2), replicated from
//! `net.minecraft.core.component.DataComponents` (decompiled server-26.3.jar).
//!
//! Evidence (work/FINDINGS_LEDGER.md E16/E17):
//!  - 122 registered component types, official runtime report order == registry ID
//!    (custom_data=0). LOCK registers via `LockCode.TAG_LOCK` = "lock"
//!    (LockCode.java L21). BLOCK_STATE also registers with a non-literal key;
//!    declaration-text extraction previously missed it (runtime ID 78).
//!  - `COMMON_ITEM_COMPONENTS` (DataComponents.java L484) sets the default
//!    component values every item starts with, notably MAX_STACK_SIZE=64 —
//!    corroborating `Item.DEFAULT_MAX_STACK_SIZE = 64` (Item.java L133).
//! Codec behavior (component payloads over the wire) belongs to L5 item-sync;
//! this module fixes the registry surface (names/ids + defaults) now.

use crate::components_data::COMPONENT_PATHS;
use crate::registry::{Identifier, Registry};

#[derive(Debug, Clone, Copy)]
pub struct DataComponentType {
    pub id: usize,
    pub path: &'static str,
}

#[derive(Debug, Clone)]
pub struct DataComponentRegistry {
    registry: Registry<DataComponentType>,
}

impl DataComponentRegistry {
    pub fn builtin() -> Self {
        let mut registry = Registry::new(Identifier::literal("minecraft", "data_component_type"));
        for path in COMPONENT_PATHS.iter().copied() {
            let id = registry
                .register(Identifier::literal("minecraft", path), DataComponentType { id: registry.len(), path })
                .expect("duplicate component id");
            let _ = id;
        }
        registry.freeze();
        DataComponentRegistry { registry }
    }

    pub fn len(&self) -> usize {
        self.registry.len()
    }

    pub fn id_of(&self, path: &str) -> Option<usize> {
        let ident = Identifier::parse(&format!("minecraft:{path}")).ok()?;
        self.registry.get_id(&ident)
    }

    pub fn path_of(&self, id: usize) -> Option<&'static str> {
        self.registry.by_id(id).map(|t| t.path)
    }

    pub fn iter(&self) -> impl Iterator<Item = (usize, &Identifier, &DataComponentType)> + '_ {
        self.registry.iter()
    }

    /// `COMMON_ITEM_COMPONENTS` defaults (DataComponents.java L484): the values
    /// present on every new item stack before crafting/loot mutates them.
    pub const COMMON_DEFAULTS: &[(&str, &str)] = &[
        ("max_stack_size", "64"),
        ("lore", "ItemLore.EMPTY"),
        ("enchantments", "ItemEnchantments.EMPTY"),
        ("repair_cost", "0"),
        ("use_effects", "UseEffects.DEFAULT"),
        ("attribute_modifiers", "ItemAttributeModifiers.EMPTY"),
        ("rarity", "Rarity.COMMON"),
        ("break_sound", "minecraft:item_break"),
        ("tooltip_display", "TooltipDisplay.DEFAULT"),
        ("attack_animation", "SwingAnimation.DEFAULT"),
        ("interact_animation", "SwingAnimation.DEFAULT"),
    ];
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reg() -> DataComponentRegistry {
        DataComponentRegistry::builtin()
    }

    #[test]
    fn registry_size_and_first() {
        let r = reg();
        assert_eq!(r.len(), 122);
        assert_eq!(r.path_of(0), Some("custom_data"));
        assert_eq!(r.id_of("custom_data"), Some(0));
    }

    #[test]
    fn core_component_ids() {
        let r = reg();
        // declaration order in DataComponents.java L118ff
        assert_eq!(r.id_of("max_stack_size"), Some(1));
        assert_eq!(r.id_of("max_damage"), Some(2));
        assert_eq!(r.id_of("damage"), Some(3));
        assert_eq!(r.id_of("unbreakable"), Some(4));
        assert_eq!(r.id_of("lore"), Some(11));
        assert_eq!(r.id_of("rarity"), Some(12));
        assert_eq!(r.id_of("enchantments"), Some(13));
    }

    #[test]
    fn lock_component_uses_lockcode_tag() {
        let r = reg();
        // LOCK = register(LockCode.TAG_LOCK, ...) and TAG_LOCK = "lock"
        assert_eq!(r.id_of("lock"), Some(81));
        assert_eq!(r.path_of(81), Some("lock"));
    }

    #[test]
    fn r0441_component_ids_match_official_runtime_report() {
        let r = reg();
        // net.minecraft.data.Main --reports, server-26.3.jar. BLOCK_STATE is
        // registered with a non-literal key and was missed by the old extractor.
        assert_eq!(r.len(), 122);
        assert_eq!(r.path_of(78), Some("block_state"));
        assert_eq!(r.id_of("bees"), Some(79));
        assert_eq!(r.id_of("lock"), Some(81));
        assert_eq!(r.id_of("cushion/color"), Some(121));
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/fixtures/data_components_26_3.json"
        )).unwrap();
        let paths = fixture["paths"].as_array().unwrap();
        assert_eq!(r.len(), paths.len());
        for (id, path) in paths.iter().enumerate() {
            assert_eq!(r.path_of(id), path.as_str(), "official ID {id}");
        }
    }

    #[test]
    fn paths_unique_and_ordered() {
        let r = reg();
        let mut seen: Vec<&'static str> = Vec::new();
        for (id, _key, t) in r.iter() {
            assert_eq!(t.id, id);
            seen.push(t.path);
        }
        let mut sorted = seen.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), 122, "component paths must be unique");
    }

    #[test]
    fn common_item_components_default_stack() {
        let d = DataComponentRegistry::COMMON_DEFAULTS;
        assert_eq!(d[0], ("max_stack_size", "64"));
        assert_eq!(d[6], ("rarity", "Rarity.COMMON"));
    }
}
