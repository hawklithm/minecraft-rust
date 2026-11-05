//! Light rules (L2-204 part 2), replicated from the decompiled server-26.3.jar
//! `world/level/lighting` + `CardinalLighting` + `BlockBehaviour`.
//!
//! Evidence (work/FINDINGS_LEDGER.md E19):
//!  - `LightEngine.MAX_LEVEL = 15`, `MIN_OPACITY = 1` (LightEngine.java L23-24):
//!    any opacity 0 is clamped to 1 during propagation.
//!  - `LightLayer` is a 2-value enum: SKY, BLOCK (LightLayer.java).
//!  - Dampening base rule (BlockBehaviour.getLightDampening L302-306):
//!    isSolidRender ? 15 : propagatesSkylightDown ? 0 : 1.
//!    Only two overrides exist in the whole tree (verified by grep):
//!    LeavesBlock -> 1 (L86-88; all 14 leaf blocks route through it via the
//!    26.3 Tinted/UntintedParticleLeavesBlock pair) and TintedGlassBlock -> 15
//!    (L18-20). `light_dampening_data.rs` lists exactly those 15 paths.
//!  - Emission: `Properties.lightLevel(fn)` — 61 real call sites in Blocks.java
//!    (work/light_level_sites.txt), resolved to constants / litBlockEmission /
//!    dynamic formulas in `block_light_data.rs` (79 rows incl. the 4
//!    weathering-copper-bulb states and 16 candles).
//!  - `getRawBrightness(pos, skyDampen) = max(blockLight, skyLight - skyDampen)`
//!    (LevelLightEngine.java L144-149). Sky engine exists only when
//!    `DimensionType.hasSkyLight()` (ChunkMap.java L188); block engine always.
//!  - CardinalLighting (CardinalLighting.java L19-20): per-dimension directional
//!    attenuation profile (down, up, north, south, west, east).
//!    DEFAULT = (0.5, 1.0, 0.8, 0.8, 0.6, 0.6), NETHER = (0.9, 0.9, 0.8, 0.8, 0.6, 0.6).
//!  - The actual propagation solver (DynamicGraphMinFixedPoint +
//!    BlockLightEngine/SkyLightEngine) is a world-simulation concern: it needs
//!    chunk light storage (LightChunk/LayerLightSectionStorage), which is L3.
//!    This module fixes the RULES surface, not the solver.

use crate::block_light_data::BLOCK_LIGHT;
use crate::light_dampening_data::DAMPENING_OVERRIDES;
use crate::registry::{Identifier, Registry};
use std::sync::LazyLock;

pub const MAX_LIGHT_LEVEL: u8 = 15;
pub const MIN_OPACITY: u8 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LightLayer {
    Sky,
    Block,
}

/// Emission semantics of a light-emitting block (see block_light_data.rs kinds).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmissionKind {
    Const,
    LitOnly,
    Level,
    Candles,
    SeaPickle,
    RespawnAnchor,
    StateDriven,
}

impl EmissionKind {
    pub const fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Const,
            1 => Self::LitOnly,
            2 => Self::Level,
            3 => Self::Candles,
            4 => Self::SeaPickle,
            5 => Self::RespawnAnchor,
            _ => Self::StateDriven,
        }
    }
}

/// Per-dimension directional light attenuation profile
/// (CardinalLighting.java L12-29: down, up, north, south, west, east).
#[derive(Debug, Clone, Copy)]
pub struct CardinalLighting {
    pub down: f32,
    pub up: f32,
    pub north: f32,
    pub south: f32,
    pub west: f32,
    pub east: f32,
}

impl CardinalLighting {
    pub const DEFAULT: Self = Self { down: 0.5, up: 1.0, north: 0.8, south: 0.8, west: 0.6, east: 0.6 };
    pub const NETHER: Self = Self { down: 0.9, up: 0.9, north: 0.8, south: 0.8, west: 0.6, east: 0.6 };

    pub const fn by_ordinal(self, face: u8) -> f32 {
        match face {
            0 => self.down,
            1 => self.up,
            2 => self.north,
            3 => self.south,
            4 => self.west,
            _ => self.east,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LightingRules {
    registry: Registry<(&'static str, EmissionKind, u8)>,
}

impl LightingRules {
    pub fn builtin() -> Self {
        let mut registry = Registry::new(Identifier::literal("minecraft", "light_emission"));
        for (path, kind, value) in BLOCK_LIGHT.iter().copied() {
            registry
                .register(Identifier::literal("minecraft", path), (path, EmissionKind::from_u8(kind), value))
                .expect("duplicate light-emitting block");
        }
        registry.freeze();
        LightingRules { registry }
    }

    pub fn len(&self) -> usize {
        self.registry.len()
    }

    /// Resolve the emission value for a block state. `lit` mirrors the LIT
    /// state property, `level` the light LEVEL property, `candles` the
    /// candle CANDLES count, `pickles` the sea-pickle PICKLES count (dead when
    /// `dead`), `charge` the respawn-anchor CHARGE (0..4). State-driven kinds
    /// (trial_spawner/vault) return None — their value lives in block-entity
    /// state and is fixed at world load (L3).
    pub fn emission(
        &self,
        path: &str,
        lit: bool,
        level: u8,
        candles: u8,
        dead: bool,
        pickles: u8,
        charge: u8,
    ) -> Option<u8> {
        let ident = Identifier::parse(&format!("minecraft:{path}")).ok()?;
        let (_p, kind, v) = self.registry.get(&ident)?;
        match kind {
            EmissionKind::Const => Some(*v),
            EmissionKind::LitOnly => Some(if lit { *v } else { 0 }),
            EmissionKind::Level => Some(level.min(MAX_LIGHT_LEVEL)),
            EmissionKind::Candles => Some(if lit { candles.saturating_mul(3).min(12) } else { 0 }),
            EmissionKind::SeaPickle => Some(if dead { 0 } else { 3 + pickles.saturating_mul(3).min(9) }),
            EmissionKind::RespawnAnchor => Some(((charge.min(4) as f32) / 4.0 * 15.0) as u8),
            EmissionKind::StateDriven => None,
        }
    }

    /// Light dampening (opacity) for a path, applying the two 26.3 overrides
    /// first and falling back to the caller-supplied base-rule value.
    pub fn dampening(&self, path: &str, solid_render: bool, propagates_skylight: bool) -> u8 {
        if let Some((_, v)) = DAMPENING_OVERRIDES.iter().find(|(p, _)| *p == path) {
            return *v;
        }
        if solid_render {
            return MAX_LIGHT_LEVEL;
        }
        if propagates_skylight {
            return 0;
        }
        1
    }
}

/// LevelLightEngine.getRawBrightness (L144-149): max(block, sky - dampen),
/// sky contribution drops out entirely without a sky engine.
#[inline]
pub fn raw_brightness(block_light: u8, sky_light: Option<u8>, sky_dampen: u8) -> u8 {
    let sky = sky_light.map(|s| s.saturating_sub(sky_dampen)).unwrap_or(0);
    block_light.max(sky)
}

pub static LIGHTING: LazyLock<LightingRules> = LazyLock::new(LightingRules::builtin);

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> LightingRules {
        LightingRules::builtin()
    }

    fn const_emission(r: &LightingRules, path: &str) -> Option<u8> {
        r.emission(path, false, 0, 0, false, 0, 0)
    }

    #[test]
    fn registry_size() {
        assert_eq!(rules().len(), 79);
    }

    #[test]
    fn known_constants() {
        let r = rules();
        assert_eq!(const_emission(&r, "lava"), Some(15));
        assert_eq!(const_emission(&r, "torch"), Some(14));
        assert_eq!(const_emission(&r, "soul_torch"), Some(10));
        assert_eq!(const_emission(&r, "glowstone"), Some(15));
        assert_eq!(const_emission(&r, "nether_portal"), Some(11));
        assert_eq!(const_emission(&r, "copper_torch"), Some(14));
        assert_eq!(const_emission(&r, "sea_lantern"), Some(15));
        assert_eq!(const_emission(&r, "end_rod"), Some(14));
        assert_eq!(const_emission(&r, "shroomlight"), Some(15));
        assert_eq!(const_emission(&r, "brown_mushroom"), Some(1));
        assert_eq!(const_emission(&r, "firefly_bush"), Some(2));
        assert_eq!(const_emission(&r, "amethyst_cluster"), Some(5));
        assert_eq!(const_emission(&r, "small_amethyst_bud"), Some(1));
        assert_eq!(const_emission(&r, "ochre_froglight"), Some(15));
        assert_eq!(const_emission(&r, "pearlescent_froglight"), Some(15));
    }

    #[test]
    fn lit_only_blocks() {
        let r = rules();
        assert_eq!(const_emission(&r, "furnace"), Some(0));
        assert_eq!(r.emission("furnace", true, 0, 0, false, 0, 0), Some(13));
        assert_eq!(const_emission(&r, "redstone_lamp"), Some(0));
        assert_eq!(r.emission("redstone_lamp", true, 0, 0, false, 0, 0), Some(15));
        assert_eq!(r.emission("redstone_torch", true, 0, 0, false, 0, 0), Some(7));
        assert_eq!(r.emission("campfire", true, 0, 0, false, 0, 0), Some(15));
    }

    #[test]
    fn copper_bulb_weathering_states() {
        let r = rules();
        assert_eq!(r.emission("copper_bulb", true, 0, 0, false, 0, 0), Some(15));
        assert_eq!(r.emission("exposed_copper_bulb", true, 0, 0, false, 0, 0), Some(12));
        assert_eq!(r.emission("weathered_copper_bulb", true, 0, 0, false, 0, 0), Some(8));
        assert_eq!(r.emission("oxidized_copper_bulb", true, 0, 0, false, 0, 0), Some(4));
        assert_eq!(const_emission(&r, "copper_bulb"), Some(0));
    }

    #[test]
    fn dynamic_emissions() {
        let r = rules();
        // LIGHT block: LEVEL property 1..15
        assert_eq!(r.emission("light", false, 15, 0, false, 0, 0), Some(15));
        assert_eq!(r.emission("light", false, 7, 0, false, 0, 0), Some(7));
        // candles: LIT ? 3*CANDLES : 0 (CANDLES 1..4)
        assert_eq!(r.emission("candle", true, 0, 4, false, 0, 0), Some(12));
        assert_eq!(r.emission("candle", true, 0, 1, false, 0, 0), Some(3));
        assert_eq!(r.emission("candle", false, 0, 4, false, 0, 0), Some(0));
        // sea pickle: dead ? 0 : 3 + 3*PICKLES
        assert_eq!(r.emission("sea_pickle", false, 0, 0, false, 4, 0), Some(15.min(12)));
        assert_eq!(r.emission("sea_pickle", false, 0, 0, true, 4, 0), Some(0));
        assert_eq!(r.emission("sea_pickle", false, 0, 0, false, 1, 0), Some(6));
        // respawn anchor: floor(charge/4*15)
        for (charge, want) in [(0u8, 0u8), (1, 3), (2, 7), (3, 11), (4, 15)] {
            assert_eq!(r.emission("respawn_anchor", false, 0, 0, false, 0, charge), Some(want));
        }
        // state-driven: value lives in block entity state
        assert_eq!(r.emission("trial_spawner", false, 0, 0, false, 0, 0), None);
        assert_eq!(r.emission("vault", false, 0, 0, false, 0, 0), None);
    }

    #[test]
    fn dampening_rules() {
        let r = rules();
        // overrides
        assert_eq!(r.dampening("oak_leaves", true, true), 1);
        assert_eq!(r.dampening("azalea_leaves", true, true), 1);
        assert_eq!(r.dampening("tinted_glass", false, true), 15);
        // base rule: solid render -> 15, skylight -> 0, else 1
        assert_eq!(r.dampening("stone", true, false), 15);
        assert_eq!(r.dampening("glass", false, true), 0);
        assert_eq!(r.dampening("torch", false, false), 1);
    }

    #[test]
    fn cardinal_lighting_profiles() {
        assert_eq!(CardinalLighting::DEFAULT.down, 0.5);
        assert_eq!(CardinalLighting::DEFAULT.up, 1.0);
        assert_eq!(CardinalLighting::NETHER.down, 0.9);
        assert_eq!(CardinalLighting::NETHER.up, 0.9);
        assert_eq!(CardinalLighting::DEFAULT.by_ordinal(2), 0.8); // north
        assert_eq!(CardinalLighting::DEFAULT.by_ordinal(5), 0.6); // east
    }

    #[test]
    fn raw_brightness_combines_layers() {
        assert_eq!(raw_brightness(10, Some(15), 0), 15);
        assert_eq!(raw_brightness(12, Some(15), 3), 12);
        assert_eq!(raw_brightness(5, None, 0), 5);
        assert_eq!(raw_brightness(0, Some(2), 5), 0); // saturating sub -> 0
    }

    #[test]
    fn unknown_block_has_no_emission() {
        let r = rules();
        assert_eq!(const_emission(&r, "stone"), None);
    }
}
