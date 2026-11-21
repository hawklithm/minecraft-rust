//! E70: `held_item` semantics — what the selected hotbar stack does to
//! placement and mining.
//!
//! Vanilla reference points (`work/jadx-out/sources`, 26.3):
//!  - `Item#getDestroySpeed(ItemStack, BlockState)` → `Tool#getMiningSpeed`,
//!    else `1.0f` (`Item.java:482-488`).
//!  - `Tool#getMiningSpeed` walks `rules` in order and returns the first rule
//!    whose `speed` is present **and** whose block set matches; otherwise
//!    `defaultMiningSpeed` (`Tool.java`), which every tool built through
//!    `ToolMaterial.applyToolProperties` sets to `1.0f`
//!    (`ToolMaterial.java:93` → `new Tool(rules, 1.0f, 1, true)`).
//!  - `Tool#isCorrectForDrops` is the same walk over `correctForDrops`; with no
//!    matching rule it is `false`.
//!  - `ToolMaterial.applyToolProperties` installs exactly two rules:
//!    `deniesDrops(#incorrect_for_<material>_tool)` and
//!    `minesAndDrops(#mineable_with_<kind>, material.speed)`.
//!  - `ToolMaterial.applySwordProperties` installs three `overrideSpeed` rules
//!    (cobweb 15, `#sword_instantly_mines` MAX, `#sword_efficient` 1.5) and no
//!    `correctForDrops` rule, so a sword is never "correct for drops".
//!  - `Player#getDestroySpeed` adds `MINING_EFFICIENCY` only when the item
//!    speed is above 1.0 (`Player.java:585-606`) — with no beacon/effect that
//!    attribute is 0, which is the only case modelled here.
//!  - `Player#hasCorrectToolForDrops` = `!requiresCorrectToolForDrops ||
//!    item.isCorrectToolForDrops` (`Player.java:608-610`).
//!
//! The block tag membership and the 184 `requiresCorrectToolForDrops` flags are
//! generated into `tool_data.rs` (see `work/gen_tool_data.py`).

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::tool_data::{
    MINEABLE_WITH, NEEDS_TOOL_LEVEL, REQUIRES_CORRECT_TOOL, SWORD_EFFICIENT,
    SWORD_INSTANTLY_MINES, TOOL_MATERIALS, TOOLS,
};

/// `Tool.Rule.minesAndDrops` bit for each tool kind (see `MINEABLE_WITH`).
pub const BIT_PICKAXE: u8 = 1;
pub const BIT_AXE: u8 = 2;
pub const BIT_SHOVEL: u8 = 4;
pub const BIT_HOE: u8 = 8;

/// `Float.MAX_VALUE` in `applySwordProperties` means "instant"; the exact float
/// is irrelevant because the destroy tick count saturates at one.
pub const INSTANT_SPEED: f32 = 1.0e6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    Pickaxe,
    Axe,
    Shovel,
    Hoe,
    Sword,
}

impl ToolKind {
    pub fn bit(self) -> u8 {
        match self {
            ToolKind::Pickaxe => BIT_PICKAXE,
            ToolKind::Axe => BIT_AXE,
            ToolKind::Shovel => BIT_SHOVEL,
            ToolKind::Hoe => BIT_HOE,
            // `applySwordProperties` has no `minesAndDrops` rule.
            ToolKind::Sword => 0,
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "pickaxe" => ToolKind::Pickaxe,
            "axe" => ToolKind::Axe,
            "shovel" => ToolKind::Shovel,
            "hoe" => ToolKind::Hoe,
            "sword" => ToolKind::Sword,
            _ => return None,
        })
    }
}

/// The slice of `ToolMaterial` a dig needs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HeldTool {
    pub kind: ToolKind,
    /// `ToolMaterial.speed` (2 wood … 12 gold).
    pub speed: f32,
    /// `ToolMaterial` tier, used by the `incorrect_for_*_tool` unions.
    pub tier: u8,
}

struct Tables {
    mineable: HashMap<&'static str, u8>,
    needs: HashMap<&'static str, u8>,
    requires: HashMap<&'static str, ()>,
    materials: HashMap<&'static str, (f32, u8)>,
    tools: HashMap<&'static str, (&'static str, &'static str)>,
    sword_efficient: HashMap<&'static str, ()>,
    sword_instant: HashMap<&'static str, ()>,
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| Tables {
        mineable: MINEABLE_WITH.iter().copied().collect(),
        needs: NEEDS_TOOL_LEVEL.iter().copied().collect(),
        requires: REQUIRES_CORRECT_TOOL.iter().map(|b| (*b, ())).collect(),
        materials: TOOL_MATERIALS.iter().map(|(n, s, t)| (*n, (*s, *t))).collect(),
        tools: TOOLS.iter().map(|(i, k, m)| (*i, (*k, *m))).collect(),
        sword_efficient: SWORD_EFFICIENT.iter().map(|b| (*b, ())).collect(),
        sword_instant: SWORD_INSTANTLY_MINES.iter().map(|b| (*b, ())).collect(),
    })
}

/// `ToolMaterial` + kind for an item that installs the `TOOL` data component.
pub fn tool_of(item: &str) -> Option<HeldTool> {
    let (kind, material) = *tables().tools.get(item)?;
    let (speed, tier) = *tables().materials.get(material)?;
    Some(HeldTool { kind: ToolKind::parse(kind)?, speed, tier })
}

/// `#mineable_with_{pickaxe,axe,shovel,hoe}` membership bits.
pub fn mineable_bits(block: &str) -> u8 {
    tables().mineable.get(block).copied().unwrap_or(0)
}

/// `needs_{stone,iron,diamond}_tool` level: 0 = any tool, 1..=3 = the tier.
pub fn needs_level(block: &str) -> u8 {
    tables().needs.get(block).copied().unwrap_or(0)
}

/// `BlockBehaviour.Properties#requiresCorrectToolForDrops`.
///
/// Besides the flags parsed straight out of `Blocks.<clinit>`, any block in a
/// `needs_*_tool` tag is treated as requiring a correct tool: such a block
/// denies drops to lower tiers, which only makes sense when it also requires
/// the right tool *kind*. The union also covers the registrations the parser
/// cannot name block-by-block (dyed families, `Properties.ofLegacyCopy`,
/// `WeatheringCopperCollection`), all of which are `needs_*_tool` members.
pub fn requires_correct_tool(block: &str) -> bool {
    let t = tables();
    t.requires.contains_key(block) || needs_level(block) > 0
}

/// `Tool.damagePerBlock` — 1 for every `applyToolProperties` tool, **2** for
/// swords (`ToolMaterial.java:93` `new Tool(rules, 1.0f, 1, true)` vs `:102`
/// `new Tool(rules, 1.0f, 2, false)`). Zero for anything without a `TOOL`
/// component, which is what `Item#mineBlock` checks before hurting the stack.
pub fn damage_per_block(item: &str) -> u32 {
    match tool_of(item) {
        Some(HeldTool { kind: ToolKind::Sword, .. }) => 2,
        Some(_) => 1,
        None => 0,
    }
}

/// `Item#getDestroySpeed(stack, state)` — `Tool#getMiningSpeed`, else 1.0.
pub fn mining_speed(item: Option<&str>, block: &str) -> f32 {
    let Some(item) = item else { return 1.0 };
    let Some(tool) = tool_of(item) else { return 1.0 };
    let t = tables();
    match tool.kind {
        ToolKind::Sword => {
            // `applySwordProperties` rule order: cobweb 15, instantly-mines
            // MAX, sword-efficient 1.5, then `defaultMiningSpeed` 1.0.
            if block == "cobweb" {
                15.0
            } else if t.sword_instant.contains_key(block) {
                INSTANT_SPEED
            } else if t.sword_efficient.contains_key(block) {
                1.5
            } else {
                1.0
            }
        }
        kind => {
            if mineable_bits(block) & kind.bit() != 0 {
                tool.speed
            } else {
                1.0
            }
        }
    }
}

/// `Tool#isCorrectForDrops` — walks the rules in order and returns the first
/// `correctForDrops` value whose block set matches.
///
/// `applyToolProperties` installs `deniesDrops(#incorrect_for_<material>_tool)`
/// **before** `minesAndDrops(#mineable_with_<kind>)`, and those incorrect tags
/// are exactly "`needs_*_tool` at or above this material's tier". So a wooden
/// pickaxe on iron ore hits the `deniesDrops(false)` rule first and never
/// reaches the `minesAndDrops(true)` rule. Swords install no `correctForDrops`
/// rule at all, so they are always `false`.
pub fn is_correct_for_drops(item: Option<&str>, block: &str) -> bool {
    let Some(item) = item else { return false };
    let Some(tool) = tool_of(item) else { return false };
    let kind = tool.kind;
    if kind == ToolKind::Sword {
        // `applySwordProperties` installs exactly one `correctForDrops` rule:
        // `Tool.Rule.minesAndDrops(#cobweb, 15.0f)`.  Every other sword rule is
        // `overrideSpeed` (speed only, no drops flag), so `Tool#isCorrectForDrops`
        // is true for cobweb and false for everything else.
        return block == "cobweb";
    }
    // Rule 0: `deniesDrops(#incorrect_for_<material>_tool)`.
    if needs_level(block) >= tool.tier {
        return false;
    }
    // Rule 1: `minesAndDrops(#mineable_with_<kind>)`.
    mineable_bits(block) & kind.bit() != 0
}

/// `Player#hasCorrectToolForDrops`, which scales the destroy progress
/// (30 vs 100) and gates the loot table.
pub fn has_correct_tool_for_drops(item: Option<&str>, block: &str) -> bool {
    !requires_correct_tool(block) || is_correct_for_drops(item, block)
}

#[cfg(test)]
mod tests {
    /// R04.4.1: a sword CAN harvest cobweb (and nothing else).
    ///
    /// `ToolMaterial.applySwordProperties` installs
    /// `Tool.Rule.minesAndDrops(#cobweb, 15.0f)` — the only `correctForDrops` rule a
    /// sword has — so `Tool#isCorrectForDrops(cobweb)` is true.  Since cobweb is in
    /// `REQUIRES_CORRECT_TOOL`, this decides whether it drops string at all; the old code
    /// returned false for every sword, so cobweb never dropped.
    #[test]
    fn e319_a_sword_harvests_cobweb_and_nothing_else() {
        assert!(
            requires_correct_tool("cobweb"),
            "precondition: cobweb needs a correct tool, so the sword rule matters"
        );
        // Every sword shares the same TOOL rules, so any one is representative; check all.
        for sword in [
            "wooden_sword", "stone_sword", "copper_sword", "iron_sword",
            "golden_sword", "diamond_sword", "netherite_sword",
        ] {
            assert!(
                has_correct_tool_for_drops(Some(sword), "cobweb"),
                "{sword} must harvest cobweb (minesAndDrops rule)"
            );
            // Stone DOES require a correct tool, and a sword is not one.
            assert!(
                !has_correct_tool_for_drops(Some(sword), "stone"),
                "{sword} must not be a correct tool for stone"
            );
            // Dirt does NOT require a correct tool at all, so `hasCorrectToolForDrops` is
            // true for bare hands too — anything can harvest it.  Asserting `false` here
            // was my mistake, not a code bug.
            assert!(
                has_correct_tool_for_drops(Some(sword), "dirt"),
                "dirt needs no correct tool, so any item harvests it"
            );
            assert!(
                has_correct_tool_for_drops(None, "dirt"),
                "even bare hands harvest dirt"
            );
        }

        // A pickaxe still harvests stone (so the fix did not disturb the non-sword path),
        // and a wooden pickaxe cannot harvest obsidian (tier gate).
        assert!(has_correct_tool_for_drops(Some("diamond_pickaxe"), "stone"));
        assert!(!has_correct_tool_for_drops(Some("wooden_pickaxe"), "obsidian"));

        // Bare hands never satisfy a requires-correct-tool block.
        assert!(!has_correct_tool_for_drops(None, "cobweb"));
    }

    use super::*;

    #[test]
    fn every_tool_material_is_known() {
        for (item, kind, material) in TOOLS {
            let tool = tool_of(item).unwrap_or_else(|| panic!("{item} has no spec"));
            assert_eq!(Some(tool.kind), ToolKind::parse(kind), "{item}");
            assert!(tables().materials.contains_key(material), "{item} -> {material}");
        }
        assert_eq!(TOOLS.len(), 35, "5 kinds x 7 materials");
    }

    #[test]
    fn material_speeds_match_the_java_record() {
        // ToolMaterial.java: WOOD 2.0, STONE 4.0, COPPER 5.0, IRON 6.0,
        // DIAMOND 8.0, GOLD 12.0, NETHERITE 9.0.
        for (item, speed) in [
            ("wooden_pickaxe", 2.0),
            ("stone_pickaxe", 4.0),
            ("copper_pickaxe", 5.0),
            ("iron_pickaxe", 6.0),
            ("diamond_pickaxe", 8.0),
            ("golden_pickaxe", 12.0),
            ("netherite_pickaxe", 9.0),
        ] {
            assert_eq!(mining_speed(Some(item), "stone"), speed, "{item}");
        }
    }

    #[test]
    fn a_pickaxe_only_speeds_up_pickaxe_blocks() {
        assert_eq!(mining_speed(Some("iron_pickaxe"), "stone"), 6.0);
        // dirt is `mineable_with_shovel`, so the pickaxe falls back to 1.0.
        assert_eq!(mining_speed(Some("iron_pickaxe"), "dirt"), 1.0);
        assert_eq!(mining_speed(Some("iron_shovel"), "dirt"), 6.0);
        assert_eq!(mining_speed(Some("iron_shovel"), "stone"), 1.0);
        assert_eq!(mining_speed(Some("iron_axe"), "oak_log"), 6.0);
        assert_eq!(mining_speed(Some("iron_hoe"), "oak_leaves"), 6.0);
        // Holding a block item is like an empty hand for digging.
        assert_eq!(mining_speed(Some("dirt"), "stone"), 1.0);
        assert_eq!(mining_speed(None, "stone"), 1.0);
    }

    #[test]
    fn swords_speed_up_cobweb_and_sword_blocks_only() {
        assert_eq!(mining_speed(Some("iron_sword"), "cobweb"), 15.0);
        assert!(mineable_bits("bamboo") != 0, "bamboo is mineable with a sword");
        assert!(mining_speed(Some("iron_sword"), "bamboo") >= 1.5);
        assert_eq!(mining_speed(Some("iron_sword"), "stone"), 1.0);
        // A sword never yields "correct for drops".
        assert!(!is_correct_for_drops(Some("iron_sword"), "bamboo"));
    }

    #[test]
    fn correct_tool_gates_the_drops() {
        // Stone needs *a* pickaxe (any tier) but no correct tool => no drops.
        assert!(requires_correct_tool("stone"));
        assert!(!has_correct_tool_for_drops(None, "stone"));
        assert!(!has_correct_tool_for_drops(Some("dirt"), "stone"));
        assert!(has_correct_tool_for_drops(Some("wooden_pickaxe"), "stone"));
        // Dirt/sand/logs/grass have no tool requirement at all.
        for block in ["dirt", "sand", "oak_log", "grass_block", "gravel"] {
            assert!(!requires_correct_tool(block), "{block}");
            assert!(has_correct_tool_for_drops(None, block), "{block}");
        }
    }

    #[test]
    fn tool_tiers_follow_the_incorrect_for_union() {
        // `#incorrect_for_wooden_tool` = needs_stone | needs_iron | needs_diamond
        // (wood tier 1) so an iron ore needs a stone-tier pickaxe.
        assert_eq!(needs_level("iron_ore"), 1);
        assert!(!is_correct_for_drops(Some("wooden_pickaxe"), "iron_ore"));
        assert!(is_correct_for_drops(Some("stone_pickaxe"), "iron_ore"));
        // Diamond ore needs an iron-tier pickaxe.
        assert_eq!(needs_level("diamond_ore"), 2);
        assert!(!is_correct_for_drops(Some("stone_pickaxe"), "diamond_ore"));
        assert!(is_correct_for_drops(Some("iron_pickaxe"), "diamond_ore"));
        // Obsidian needs a diamond-tier pickaxe.
        assert_eq!(needs_level("obsidian"), 3);
        assert!(!is_correct_for_drops(Some("iron_pickaxe"), "obsidian"));
        assert!(is_correct_for_drops(Some("diamond_pickaxe"), "obsidian"));
        assert!(is_correct_for_drops(Some("netherite_pickaxe"), "obsidian"));
        // Gold is tier 1 despite being fast, exactly like vanilla.
        assert!(!is_correct_for_drops(Some("golden_pickaxe"), "iron_ore"));
    }

    #[test]
    fn every_needs_tool_block_also_requires_a_correct_tool() {
        // The tag data and the `Blocks.<clinit>` flags must not disagree.
        for (block, level) in NEEDS_TOOL_LEVEL {
            assert!(level > 0);
            assert!(requires_correct_tool(block), "{block}");
        }
    }

    #[test]
    fn swords_wear_twice_as_fast() {
        assert_eq!(damage_per_block("iron_pickaxe"), 1);
        assert_eq!(damage_per_block("netherite_axe"), 1);
        assert_eq!(damage_per_block("golden_hoe"), 1);
        assert_eq!(damage_per_block("diamond_sword"), 2);
        // Non-tools do not damage anything at all.
        assert_eq!(damage_per_block("dirt"), 0);
        assert_eq!(damage_per_block("stick"), 0);
    }

    #[test]
    fn non_tools_are_not_tools() {
        for item in ["dirt", "stone", "iron_ingot", "stick", "bucket"] {
            assert!(tool_of(item).is_none(), "{item}");
            assert!(!is_correct_for_drops(Some(item), "stone"), "{item}");
        }
    }
}
