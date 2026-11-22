//! Block registry (L2-201), replicated from `net.minecraft.world.level.block.Blocks`
//! + `net.minecraft.references.BlockItemIds` + `BlockIds` (decompiled server-26.3.jar).
//!
//! Evidence (see work/FINDINGS_LEDGER.md E19):
//!  - Registration order == numeric registry ID. 1286 entries (plain BlockItemIds
//!    constants, BlockIds no-item blocks, 16 dye `ColorCollection`s x 16, 16
//!    `WeatheringCopperCollection`s x 8, 4 derived zipMap stair/slab collections).
//!  - Strength semantics, `BlockBehaviour.java` (L426-427, L486-491, L351-358,
//!    L604-615): `Properties.of()` is a bare constructor -> destroyTime/explosion
//!    Resistance default 0.0f (instabreak). `strength(a)` == `strength(a, a)`.
//!    `getDestroyProgress`: destroySpeed == -1.0f -> 0.0f (indestructible);
//!    otherwise `(playerSpeed / destroySpeed) / (hasCorrectTool ? 30 : 100)`.
//!  - Helpers inherit base strength: `registerStair`/`registerLegacyStair` =
//!    ofFullCopy(base), `registerSlab`/`registerWall` = ofLegacyCopy(base)
//!    (Blocks.java L1992-2020). Static properties helpers (logProperties=2.0f,
//!    leavesProperties=0.2f, pistonProperties=1.5f, buttonProperties=0.5f,
//!    flowerPotProperties=instabreak, candleProperties=0.1f, ...) resolved by
//!    work/extract_blocks.py.

use std::collections::HashMap;

use crate::blocks_data::BLOCK_DATA;
use crate::registry::{Identifier, Registry};

/// One registered block, mirroring the observable surface of
/// `net.minecraft.world.level.block.Block` / `BlockBehaviour` used by the
/// server's block-handling code paths (destroy time, explosion resistance).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Block {
    pub id: usize,
    /// Registry path (namespace is always `minecraft`), e.g. `oak_planks`.
    pub name: &'static str,
    /// `BlockBehaviour.Properties.destroyTime` (0.0 = instabreak, -1.0 = unbreakable).
    pub destroy_time: f32,
    /// `BlockBehaviour.Properties.explosionResistance`.
    pub explosion_resistance: f32,
}

impl Block {
    /// `BlockBehaviour.Properties#friction` — default 0.6; only ice, packed ice,
    /// frosted ice (0.98), slime block (0.8) and blue ice (0.989) override it in
    /// 26.3 `Blocks.java`.
    pub fn friction(&self) -> f64 {
        friction_of(self.name)
    }

    /// `BlockBehaviour#getDestroyProgress` (L351-358): -1.0 destroy speed means
    /// the block never takes progress; otherwise per-tick fraction =
    /// playerSpeed / blockSpeed / modifier (30 with correct tool, 100 without).
    pub fn destroy_progress(&self, player_speed: f32, has_correct_tool: bool) -> f32 {
        if self.destroy_time == -1.0 {
            return 0.0;
        }
        let modifier: f32 = if has_correct_tool { 30.0 } else { 100.0 };
        player_speed / self.destroy_time / modifier
    }
}

/// `BlockBehaviour.Properties#friction` by block name.  Only these five 26.3
/// blocks override the 0.6 default.
pub fn friction_of(name: &str) -> f64 {
    match name {
        "ice" | "packed_ice" | "frosted_ice" => 0.98,
        "slime_block" => 0.8,
        "blue_ice" => 0.989,
        _ => 0.6,
    }
}

/// Block registry holder. `registry` is the insertion-ordered `Registry<Block>`
/// (id = registration order); `by_name` is a fast name->id index.
#[derive(Debug, Clone)]
pub struct BlockRegistry {
    registry: Registry<Block>,
    by_name: HashMap<&'static str, usize>,
}

impl BlockRegistry {
    /// Build the full built-in block registry from `BLOCK_DATA`
    /// (registration order, as `Blocks.<clinit>` performs it).
    pub fn builtin() -> Self {
        let mut registry = Registry::new(Identifier::literal("minecraft", "block"));
        let mut by_name = HashMap::new();
        for (name, destroy_time, explosion_resistance) in BLOCK_DATA {
            let id = registry
                .register(
                    Identifier::literal("minecraft", name),
                    Block {
                        id: registry.len(),
                        name,
                        destroy_time,
                        explosion_resistance,
                    },
                )
                .expect("duplicate block id in built-in registry");
            by_name.insert(name, id);
        }
        registry.freeze();
        BlockRegistry { registry, by_name }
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

    /// `Registry#getValue(id)`.
    pub fn by_id(&self, id: usize) -> Option<&Block> {
        self.registry.by_id(id)
    }

    /// Name of the block at `id` (registry order).
    pub fn name_of(&self, id: usize) -> Option<&'static str> {
        self.by_id(id).map(|b| b.name)
    }

    pub fn get(&self, name: &str) -> Option<&Block> {
        self.by_name.get(name).and_then(|id| self.registry.by_id(*id))
    }

    pub fn iter(&self) -> impl Iterator<Item = (usize, &Identifier, &Block)> + '_ {
        self.registry.iter()
    }
}

// ---------------------------------------------------------------------------
// E95 (M4-3): `canSurvive` support requirements
// ---------------------------------------------------------------------------

/// What a block needs underneath it to stay alive
/// (`BlockBehaviour.canSurvive` / `BushBlock.mayPlaceOn` / `CactusBlock`).
///
/// Documented boundary: only the shapes the E95 probe and the common
/// place/break paths need are classified. Everything else returns `None`
/// (never drops) so a missing entry can never delete a player's build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupportRequirement {
    /// No support needed (the default).
    None,
    /// Needs a solid block below: `BaseTorchBlock.canSurvive` is
    /// `canSupportCenter(level, pos.below(), Direction.UP)`; the same rule
    /// covers pressure plates, carpets, redstone wire, rails and snow layers.
    SolidBelow,
    /// Needs soil below: `BushBlock.mayPlaceOn` checks `BlockTags.DIRT`,
    /// crops check `FARMLAND` (both folded into [`is_soil`]).
    SoilBelow,
    /// Needs sand below: `CactusBlock.canSurvive`.
    SandBelow,
    /// Needs a solid block on one of the four horizontal sides:
    /// `WallTorchBlock.canSurvive` is
    /// `canSupportCenter(level, pos.relative(state.getValue(FACING).getOpposite()), UP)`.
    ///
    /// Documented approximation: we do not store `facing` yet (E96 boundary), so
    /// any solid horizontal neighbour counts. That can only *keep* a block that
    /// vanilla would drop, never delete a valid one.
    SideSolid,
}

/// Classify a registry name (with or without the `minecraft:` prefix).
pub fn support_requirement(name: &str) -> SupportRequirement {
    let n = name.strip_prefix("minecraft:").unwrap_or(name);
    if matches!(
        n,
        "torch" | "soul_torch" | "redstone_torch" | "redstone_wire" | "snow"
    ) {
        return SupportRequirement::SolidBelow;
    }
    if matches!(n, "wall_torch" | "soul_wall_torch" | "redstone_wall_torch") {
        return SupportRequirement::SideSolid;
    }
    if n.ends_with("_pressure_plate")
        || n.ends_with("_carpet")
        || matches!(n, "rail" | "powered_rail" | "detector_rail" | "activator_rail")
    {
        return SupportRequirement::SolidBelow;
    }
    if matches!(
        n,
        "short_grass"
            | "tall_grass"
            | "fern"
            | "large_fern"
            | "dandelion"
            | "poppy"
            | "blue_orchid"
            | "allium"
            | "azure_bluet"
            | "red_tulip"
            | "orange_tulip"
            | "white_tulip"
            | "pink_tulip"
            | "oxeye_daisy"
            | "cornflower"
            | "lily_of_the_valley"
            | "wheat"
            | "carrots"
            | "potatoes"
            | "beetroots"
    ) || n.ends_with("_sapling")
    {
        return SupportRequirement::SoilBelow;
    }
    if n == "cactus" {
        return SupportRequirement::SandBelow;
    }
    SupportRequirement::None
}

/// `BlockTags.DIRT` + `BlockTags.SAND`-adjacent soil substitutes used by
/// `BushBlock.mayPlaceOn` and `CropBlock.mayPlaceOn`.
pub fn is_soil(name: &str) -> bool {
    let n = name.strip_prefix("minecraft:").unwrap_or(name);
    matches!(
        n,
        "dirt"
            | "coarse_dirt"
            | "rooted_dirt"
            | "grass_block"
            | "podzol"
            | "mycelium"
            | "farmland"
            | "dirt_path"
            | "mud"
            | "moss_block"
    )
}

#[cfg(test)]
mod support_tests {
    use super::*;

    #[test]
    fn torches_need_solid_below() {
        assert_eq!(support_requirement("minecraft:torch"), SupportRequirement::SolidBelow);
        assert_eq!(support_requirement("soul_torch"), SupportRequirement::SolidBelow);
        assert_eq!(
            support_requirement("minecraft:oak_pressure_plate"),
            SupportRequirement::SolidBelow
        );
    }

    #[test]
    fn wall_torches_need_a_solid_side() {
        assert_eq!(support_requirement("wall_torch"), SupportRequirement::SideSolid);
        assert_eq!(
            support_requirement("minecraft:soul_wall_torch"),
            SupportRequirement::SideSolid
        );
        // The vertical form is a different shape and must stay SolidBelow.
        assert_eq!(support_requirement("torch"), SupportRequirement::SolidBelow);
    }

    #[test]
    fn plants_need_soil_and_cactus_needs_sand() {
        assert_eq!(support_requirement("short_grass"), SupportRequirement::SoilBelow);
        assert_eq!(support_requirement("minecraft:oak_sapling"), SupportRequirement::SoilBelow);
        assert_eq!(support_requirement("wheat"), SupportRequirement::SoilBelow);
        assert_eq!(support_requirement("cactus"), SupportRequirement::SandBelow);
    }

    #[test]
    fn ordinary_blocks_never_drop() {
        for name in ["stone", "dirt", "oak_planks", "glass", "sand"] {
            assert_eq!(support_requirement(name), SupportRequirement::None, "{name}");
        }
    }

    #[test]
    fn soil_set_covers_dirt_tag_and_farmland() {
        for name in ["dirt", "minecraft:grass_block", "farmland", "podzol"] {
            assert!(is_soil(name), "{name}");
        }
        assert!(!is_soil("stone"));
        assert!(!is_soil("sand"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reg() -> BlockRegistry {
        BlockRegistry::builtin()
    }

    #[test]
    fn registry_size_and_air_first() {
        let r = reg();
        assert_eq!(r.len(), 1286);
        assert_eq!(r.name_of(0), Some("air"));
        assert_eq!(r.id_of("air"), Some(0));
    }

    #[test]
    fn names_are_unique_and_match_registry_order() {
        let r = reg();
        for (id, _key, block) in r.iter() {
            assert_eq!(block.id, id, "block.id must equal registry ordinal");
            assert_eq!(r.id_of(block.name), Some(id), "name index must be consistent");
            assert_eq!(r.name_of(id), Some(block.name));
        }
    }

    #[test]
    fn known_strength_values() {
        let r = reg();
        // stone: strength(1.5f, 6.0f)
        let stone = r.get("stone").unwrap();
        assert_eq!((stone.destroy_time, stone.explosion_resistance), (1.5, 6.0));
        assert_eq!(r.id_of("stone"), Some(1));
        // bedrock: strength(-1.0f, 3600000.0f)
        let bedrock = r.get("bedrock").unwrap();
        assert_eq!((bedrock.destroy_time, bedrock.explosion_resistance), (-1.0, 3600000.0));
        // water: strength(100.0f) -> (100.0, 100.0)
        assert_eq!((r.get("water").unwrap().destroy_time, r.get("water").unwrap().explosion_resistance), (100.0, 100.0));
        // oak_planks: strength(2.0f, 3.0f); oak_stairs inherits from OAK_PLANKS via registerLegacyStair
        assert_eq!((r.get("oak_planks").unwrap().destroy_time, r.get("oak_planks").unwrap().explosion_resistance), (2.0, 3.0));
        assert_eq!((r.get("oak_stairs").unwrap().destroy_time, r.get("oak_stairs").unwrap().explosion_resistance), (2.0, 3.0));
        assert_eq!((r.get("oak_slab").unwrap().destroy_time, r.get("oak_slab").unwrap().explosion_resistance), (2.0, 3.0));
        // oak_log: logProperties() -> strength(2.0f)
        assert_eq!((r.get("oak_log").unwrap().destroy_time, r.get("oak_log").unwrap().explosion_resistance), (2.0, 2.0));
        // target: strength(0.5f)
        assert_eq!((r.get("target").unwrap().destroy_time, r.get("target").unwrap().explosion_resistance), (0.5, 0.5));
    }

    #[test]
    fn dye_collection_order_and_strengths() {
        let r = reg();
        // white_wool is the first wool variant; black_wool the 16th.
        let white = r.id_of("white_wool").unwrap();
        let black = r.id_of("black_wool").unwrap();
        assert_eq!(black - white, 15);
        assert_eq!(r.name_of(white + 1), Some("orange_wool"));
        assert_eq!(r.name_of(white + 3), Some("light_blue_wool"));
        // wool lambda: strength(0.8f) -> (0.8, 0.8)
        assert_eq!((r.get("white_wool").unwrap().destroy_time, r.get("white_wool").unwrap().explosion_resistance), (0.8, 0.8));
        // carpet lambda: strength(0.1f)
        assert_eq!(r.get("white_carpet").unwrap().destroy_time, 0.1);
    }

    #[test]
    fn copper_collection_order() {
        let r = reg();
        // weathering states first, then waxed (WeatheringCopperCollection.registerBlocks
        // evaluates the weathering mapper before the waxed mapper).
        let ids = ["copper_block", "exposed_copper", "weathered_copper", "oxidized_copper",
            "waxed_copper_block", "waxed_exposed_copper", "waxed_weathered_copper", "waxed_oxidized_copper"]
            .iter().map(|n| r.id_of(n).unwrap()).collect::<Vec<_>>();
        for w in ids.windows(2) {
            assert_eq!(w[1], w[0] + 1, "copper variants must be contiguous, in state order");
        }
        // copper block lambda: strength(3.0f, 6.0f)
        assert_eq!((r.get("copper_block").unwrap().destroy_time, r.get("copper_block").unwrap().explosion_resistance), (3.0, 6.0));
    }

    #[test]
    fn destroy_progress_semantics() {
        let r = reg();
        let bedrock = r.get("bedrock").unwrap();
        assert_eq!(bedrock.destroy_progress(1.0, true), 0.0, "-1.0 destroy time is unbreakable");
        let air = r.get("air").unwrap();
        assert!(air.destroy_progress(1.0, true).is_infinite(), "0.0 destroy time breaks instantly");
        // stone without tool: (1.0 / 1.5) / 100
        let stone = r.get("stone").unwrap();
        assert!((stone.destroy_progress(1.0, false) - 1.0f32 / 1.5 / 100.0).abs() < 1e-7);
        // stone with tool: (1.0 / 1.5) / 30
        assert!((stone.destroy_progress(1.0, true) - 1.0f32 / 1.5 / 30.0).abs() < 1e-7);
    }
}
