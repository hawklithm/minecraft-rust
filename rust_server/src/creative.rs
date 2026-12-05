//! Creative-mode catalog (`net.minecraft.world.item.CreativeModeTab` /
//! `CreativeModeTabs`, server-26.3.jar).
//!
//! The server already accepted `SB 57 set_creative_mode_slot` packets but had
//! no notion of **what** the creative screen offers: no tab identity, no column
//! or row layout, no display-rule filtering and no search. This module is that
//! catalog.
//!
//! ## Source pins (fixed server-26.3.jar, jadx dump under
//! `work/jadx-out/sources`)
//! - `CreativeModeTabs.java:51-64` — the 14 registered tabs, in registration
//!   order: `building_blocks`, `colored_blocks`, `natural_blocks`,
//!   `functional_blocks`, `redstone_blocks`, `hotbar`, `search`,
//!   `tools_and_utilities`, `combat`, `food_and_drinks`, `ingredients`,
//!   `spawn_eggs`, `op_blocks`, `inventory`.
//! - `CreativeModeTabs.java:79-1567` — the `Row.TOP` / `Row.BOTTOM` row and the
//!   0..6 column of each tab: the first seven are TOP 0..6, the last seven are
//!   BOTTOM 0..6.
//! - `CreativeModeTab.java:52-57` — `Type { CATEGORY, INVENTORY, HOTBAR,
//!   SEARCH }`: `hotbar`, `search` and `inventory` are not categories.
//! - `CreativeModeTab.java:45-50` — `TabVisibility { PARENT, SEARCH }`; the
//!   `SEARCH` tab exposes every item, the `OP_BLOCKS` tab needs permissions
//!   (`CreativeModeTab.ItemDisplayParameters.hasPermissions`).
//! - `CreativeModeTab.java:123-141` — `buildContents(params)` fills the tab from
//!   its `DisplayItemsGenerator`, then `getDisplayItems()` /
//!   `getSearchTabDisplayItems()` / `contains(stack)` read it back.
//!
//! ## Boundaries
//! - Tab contents are built from the item registry's block-item flag rather
//!   than from a per-item `DisplayItemsGenerator` replay. Vanilla's generators
//!   interleave blocks, functional groupings and item variants; this runtime
//!   groups by `is_block_item()` and then by item name, which is a documented
//!   approximation and not a byte-exact generator replay.
//! - `feature` gating (`FeatureFlagSet`) and NBT-bearing display stacks
//!   (potion/enchantment variants) are not modelled; every entry is a plain
//!   stack of one item.
//! - Only the server-side catalog is modelled: `SB 57` slot writes remain the
//!   authority for what a creative client actually puts in a slot.

use crate::chat::Component;
use crate::inventory::Stack;

/// `CreativeModeTab.Row`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreativeRow {
    Top,
    Bottom,
}

/// `CreativeModeTab.Type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreativeTabType {
    Category,
    Inventory,
    Hotbar,
    Search,
}

/// One registered creative tab.
#[derive(Debug, Clone)]
pub struct CreativeTab {
    /// `ResourceKey` path, e.g. `building_blocks`.
    pub id: &'static str,
    pub row: CreativeRow,
    pub column: i32,
    pub tab_type: CreativeTabType,
    /// `Component.translatable("itemGroup.…")`.
    pub title_key: &'static str,
    pub icon_item: &'static str,
    /// `TabVisibility`: whether this tab is visible without permissions.
    pub requires_permissions: bool,
}

impl CreativeTab {
    /// `CreativeModeTab.hasAnyItems` / `shouldDisplay`.
    pub fn is_category(&self) -> bool {
        self.tab_type == CreativeTabType::Category
    }

    pub fn title(&self) -> Component {
        Component::translatable(self.title_key)
    }

    /// `CreativeModeTab.getIconItem`.
    pub fn icon(&self) -> Stack {
        crate::items::item_registry()
            .id_of_persisted(self.icon_item)
            .map(|id| Stack::of(id as u32, 1))
            .unwrap_or(Stack::EMPTY)
    }
}

// `CreativeModeTabs.java:51-64` registration order, with the row/column from
// each `CreativeModeTab.builder(...)` call and the `Type` implied by the tab.
pub const CREATIVE_TABS: [CreativeTab; 14] = [
    CreativeTab {
        id: "building_blocks",
        row: CreativeRow::Top,
        column: 0,
        tab_type: CreativeTabType::Category,
        title_key: "itemGroup.buildingBlocks",
        icon_item: "minecraft:bricks",
        requires_permissions: false,
    },
    CreativeTab {
        id: "colored_blocks",
        row: CreativeRow::Top,
        column: 1,
        tab_type: CreativeTabType::Category,
        title_key: "itemGroup.coloredBlocks",
        icon_item: "minecraft:red_wool",
        requires_permissions: false,
    },
    CreativeTab {
        id: "natural_blocks",
        row: CreativeRow::Top,
        column: 2,
        tab_type: CreativeTabType::Category,
        title_key: "itemGroup.natural",
        icon_item: "minecraft:grass_block",
        requires_permissions: false,
    },
    CreativeTab {
        id: "functional_blocks",
        row: CreativeRow::Top,
        column: 3,
        tab_type: CreativeTabType::Category,
        title_key: "itemGroup.functional",
        icon_item: "minecraft:chest",
        requires_permissions: false,
    },
    CreativeTab {
        id: "redstone_blocks",
        row: CreativeRow::Top,
        column: 4,
        tab_type: CreativeTabType::Category,
        title_key: "itemGroup.redstone",
        icon_item: "minecraft:redstone",
        requires_permissions: false,
    },
    CreativeTab {
        id: "hotbar",
        row: CreativeRow::Top,
        column: 5,
        tab_type: CreativeTabType::Hotbar,
        title_key: "itemGroup.hotbar",
        icon_item: "minecraft:barrier",
        requires_permissions: false,
    },
    CreativeTab {
        id: "search",
        row: CreativeRow::Top,
        column: 6,
        tab_type: CreativeTabType::Search,
        title_key: "itemGroup.search",
        icon_item: "minecraft:compass",
        requires_permissions: false,
    },
    CreativeTab {
        id: "tools_and_utilities",
        row: CreativeRow::Bottom,
        column: 0,
        tab_type: CreativeTabType::Category,
        title_key: "itemGroup.tools",
        icon_item: "minecraft:iron_pickaxe",
        requires_permissions: false,
    },
    CreativeTab {
        id: "combat",
        row: CreativeRow::Bottom,
        column: 1,
        tab_type: CreativeTabType::Category,
        title_key: "itemGroup.combat",
        icon_item: "minecraft:iron_sword",
        requires_permissions: false,
    },
    CreativeTab {
        id: "food_and_drinks",
        row: CreativeRow::Bottom,
        column: 2,
        tab_type: CreativeTabType::Category,
        title_key: "itemGroup.foodAndDrink",
        icon_item: "minecraft:apple",
        requires_permissions: false,
    },
    CreativeTab {
        id: "ingredients",
        row: CreativeRow::Bottom,
        column: 3,
        tab_type: CreativeTabType::Category,
        title_key: "itemGroup.ingredients",
        icon_item: "minecraft:iron_ingot",
        requires_permissions: false,
    },
    CreativeTab {
        id: "spawn_eggs",
        row: CreativeRow::Bottom,
        column: 4,
        tab_type: CreativeTabType::Category,
        title_key: "itemGroup.spawnEggs",
        icon_item: "minecraft:pig_spawn_egg",
        requires_permissions: false,
    },
    CreativeTab {
        id: "op_blocks",
        row: CreativeRow::Bottom,
        column: 5,
        tab_type: CreativeTabType::Category,
        title_key: "itemGroup.op",
        icon_item: "minecraft:command_block",
        requires_permissions: true,
    },
    CreativeTab {
        id: "inventory",
        row: CreativeRow::Bottom,
        column: 6,
        tab_type: CreativeTabType::Inventory,
        title_key: "itemGroup.inventory",
        icon_item: "minecraft:chest",
        requires_permissions: false,
    },
];

/// `CreativeModeTab.ItemDisplayParameters`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayParameters {
    /// `hasPermissions` — gates the `op_blocks` tab.
    pub has_permissions: bool,
}

impl DisplayParameters {
    pub fn survival() -> Self {
        DisplayParameters { has_permissions: false }
    }

    pub fn operator() -> Self {
        DisplayParameters { has_permissions: true }
    }
}

/// Look a tab up by its registry path.
pub fn tab(id: &str) -> Option<&'static CreativeTab> {
    CREATIVE_TABS.iter().find(|tab| tab.id == id)
}

/// Every tab id in registration order.
pub fn tab_ids() -> Vec<&'static str> {
    CREATIVE_TABS.iter().map(|tab| tab.id).collect()
}

/// `CreativeModeTab.contains(stack)` — is this item reachable through the
/// creative catalog at all (search tab membership)?
pub fn catalog_contains(item: u32) -> bool {
    crate::items::item_registry().by_id(item as usize).is_some()
}

/// The display stacks of one tab (`CreativeModeTab.buildContents` reduced to
/// the item registry).
///
/// `op_blocks` is empty without permissions. `search` reports every item in the
/// registry (the native search tab is populated by the client from all
/// categories). `hotbar` and `inventory` have no server-side generated contents.
pub fn build_contents(tab: &CreativeTab, params: DisplayParameters) -> Vec<Stack> {
    if tab.requires_permissions && !params.has_permissions {
        return Vec::new();
    }
    let registry = crate::items::item_registry();
    match tab.tab_type {
        CreativeTabType::Hotbar | CreativeTabType::Inventory => Vec::new(),
        CreativeTabType::Search => (1..registry.len())
            .filter(|id| registry.by_id(*id).is_some())
            .map(|id| Stack::of(id as u32, 1))
            .filter(|stack| !stack.is_empty())
            .collect(),
        CreativeTabType::Category => {
            let blocks_only = matches!(
                tab.id,
                "building_blocks" | "colored_blocks" | "natural_blocks"
            );
            let mut entries: Vec<(u32, String)> = Vec::new();
            for (id, identifier, _item) in registry.iter() {
                if id == 0 {
                    continue; // air is never offered as a creative stack
                }
                if let Some(item) = registry.by_id(id) {
                    if blocks_only != item.is_block_item() {
                        continue;
                    }
                    // `spawn_eggs` only carries spawn eggs; the other
                    // categories exclude them.
                    let path = identifier.path();
                    let is_spawn_egg = path.ends_with("_spawn_egg");
                    if (tab.id == "spawn_eggs") != is_spawn_egg {
                        continue;
                    }
                    entries.push((id as u32, path.to_string()));
                }
            }
            // Deterministic order: by item path, then by registry id.
            entries.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0)));
            entries
                .into_iter()
                .map(|(id, _)| Stack::of(id, 1))
                .filter(|stack| !stack.is_empty())
                .collect()
        }
    }
}

/// The creative search result for `query` (`CreativeModeTab` SEARCH tab,
/// case-insensitive item-path substring over the same catalog).
pub fn search(query: &str) -> Vec<Stack> {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let registry = crate::items::item_registry();
    let mut hits: Vec<(u32, String)> = Vec::new();
    for (id, identifier, _item) in registry.iter() {
        if id == 0 {
            continue;
        }
        let path = identifier.path().to_string();
        if path.contains(&needle) {
            hits.push((id as u32, path));
        }
    }
    hits.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0)));
    hits.into_iter()
        .map(|(id, _)| Stack::of(id, 1))
        .filter(|stack| !stack.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fourteen_tabs_match_the_native_registration_order() {
        assert_eq!(
            tab_ids(),
            vec![
                "building_blocks",
                "colored_blocks",
                "natural_blocks",
                "functional_blocks",
                "redstone_blocks",
                "hotbar",
                "search",
                "tools_and_utilities",
                "combat",
                "food_and_drinks",
                "ingredients",
                "spawn_eggs",
                "op_blocks",
                "inventory",
            ]
        );
        assert_eq!(CREATIVE_TABS.len(), 14);
    }

    #[test]
    fn row_and_column_follow_the_native_builder_calls() {
        // `CreativeModeTabs.java:79-1016` — TOP row, columns 0..6.
        for (column, id) in [
            (0, "building_blocks"),
            (1, "colored_blocks"),
            (2, "natural_blocks"),
            (3, "functional_blocks"),
            (4, "redstone_blocks"),
            (5, "hotbar"),
            (6, "search"),
        ] {
            let entry = tab(id).expect(id);
            assert_eq!(entry.row, CreativeRow::Top, "{id}");
            assert_eq!(entry.column, column, "{id}");
        }
        // `CreativeModeTabs.java:1029-1567` — BOTTOM row, columns 0..6.
        for (column, id) in [
            (0, "tools_and_utilities"),
            (1, "combat"),
            (2, "food_and_drinks"),
            (3, "ingredients"),
            (4, "spawn_eggs"),
            (5, "op_blocks"),
            (6, "inventory"),
        ] {
            let entry = tab(id).expect(id);
            assert_eq!(entry.row, CreativeRow::Bottom, "{id}");
            assert_eq!(entry.column, column, "{id}");
        }
    }

    #[test]
    fn tab_types_match_the_native_category_split() {
        assert_eq!(tab("hotbar").unwrap().tab_type, CreativeTabType::Hotbar);
        assert_eq!(tab("search").unwrap().tab_type, CreativeTabType::Search);
        assert_eq!(
            tab("inventory").unwrap().tab_type,
            CreativeTabType::Inventory
        );
        // Everything else is a real category.
        let categories = CREATIVE_TABS.iter().filter(|t| t.is_category()).count();
        assert_eq!(categories, 11);
        assert!(tab("building_blocks").unwrap().is_category());
        assert!(!tab("search").unwrap().is_category());
    }

    #[test]
    fn only_op_blocks_requires_permissions() {
        for entry in CREATIVE_TABS.iter() {
            assert_eq!(
                entry.requires_permissions,
                entry.id == "op_blocks",
                "{}",
                entry.id
            );
        }
        // Without permissions the tab builds no contents at all.
        let op_blocks = tab("op_blocks").unwrap();
        assert!(build_contents(op_blocks, DisplayParameters::survival()).is_empty());
    }

    #[test]
    fn every_tab_has_a_resolvable_icon() {
        for entry in CREATIVE_TABS.iter() {
            let icon = entry.icon();
            assert!(
                !icon.is_empty(),
                "{} icon {} must exist in the item registry",
                entry.id,
                entry.icon_item
            );
            assert_eq!(icon.count, 1);
        }
        // The title is a translatable component, not a literal.
        let title = tab("building_blocks").unwrap().title().to_json();
        assert_eq!(title["translate"], "itemGroup.buildingBlocks");
    }

    #[test]
    fn block_categories_only_hold_block_items_and_others_hold_items() {
        let blocks = build_contents(tab("building_blocks").unwrap(), DisplayParameters::operator());
        assert!(!blocks.is_empty());
        for stack in &blocks {
            let item = stack.item.expect("display stack has an item");
            assert!(
                crate::items::item_registry().by_id(item as usize).unwrap().is_block_item(),
                "building_blocks must only hold block items"
            );
        }
        let tools = build_contents(
            tab("tools_and_utilities").unwrap(),
            DisplayParameters::operator(),
        );
        assert!(!tools.is_empty());
        for stack in &tools {
            let item = stack.item.expect("display stack has an item");
            assert!(
                !crate::items::item_registry().by_id(item as usize).unwrap().is_block_item(),
                "tools_and_utilities must not hold block items"
            );
        }
    }

    #[test]
    fn spawn_eggs_tab_only_holds_spawn_eggs() {
        let eggs = build_contents(tab("spawn_eggs").unwrap(), DisplayParameters::operator());
        assert!(!eggs.is_empty());
        let registry = crate::items::item_registry();
        for stack in &eggs {
            let item = stack.item.expect("display stack has an item");
            let name = registry.name_of(item as usize).unwrap();
            assert!(name.ends_with("_spawn_egg"), "{name} is not a spawn egg");
        }
        // No other category carries spawn eggs.
        let functional = build_contents(
            tab("functional_blocks").unwrap(),
            DisplayParameters::operator(),
        );
        for stack in &functional {
            let item = stack.item.expect("display stack has an item");
            let name = registry.name_of(item as usize).unwrap();
            assert!(!name.ends_with("_spawn_egg"), "{name} leaked into functional_blocks");
        }
    }

    #[test]
    fn search_tab_and_query_are_case_insensitive_and_deterministic() {
        let all = build_contents(tab("search").unwrap(), DisplayParameters::operator());
        // Every registry entry except air (id 0) is offered.
        assert_eq!(all.len(), crate::items::item_registry().len() - 1);
        assert!(all.iter().all(|stack| !stack.is_empty()));
        let hits = search("DIAMOND");
        assert!(!hits.is_empty());
        let registry = crate::items::item_registry();
        for stack in &hits {
            let item = stack.item.expect("hit has an item");
            assert!(registry
                .name_of(item as usize)
                .unwrap()
                .contains("diamond"));
        }
        // Deterministic and repeated calls agree.
        assert_eq!(search("DIAMOND"), search("diamond"));
        // An empty query yields nothing rather than the whole catalog.
        assert!(search("   ").is_empty());
        // A query that matches nothing yields nothing.
        assert!(search("definitely_not_an_item_xyz").is_empty());
    }

    #[test]
    fn hotbar_and_inventory_generate_no_server_contents() {
        assert!(build_contents(tab("hotbar").unwrap(), DisplayParameters::operator()).is_empty());
        assert!(
            build_contents(tab("inventory").unwrap(), DisplayParameters::operator()).is_empty()
        );
    }

    #[test]
    fn catalog_contains_tracks_the_item_registry() {
        let stone = crate::items::item_registry().id_of_persisted("minecraft:stone").unwrap() as u32;
        assert!(catalog_contains(stone));
        assert!(!catalog_contains(u32::MAX));
        assert!(tab("does_not_exist").is_none());
    }
}
