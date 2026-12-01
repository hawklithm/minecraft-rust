//! Base-terrain rules (L3-304 part 2), replicated from
//! `NoiseBasedChunkGenerator` / `DimensionType` / noise-settings JSON
//! (decompiled server-26.3.jar + embedded jar data scan).
//!
//! Evidence (work/FINDINGS_LEDGER.md E25):
//!  - World geometry is data-driven: dimension JSONs give
//!    overworld minY=-64 height=384 (logical 384, skylight, no fixed time),
//!    the_end minY=0 height=256 (fixed time), the_nether minY=0 height=256
//!    logical=128 (no skylight, fixed time).
//!  - Sea level lives in the noise-settings JSON: overworld 63, nether 32,
//!    end 0 (data/minecraft/worldgen/noise_settings/*.jar scan).
//!  - Heightmap rule (NoiseBasedChunkGenerator.iterateNoiseColumn L167-200):
//!    walk the column from the TOP down; the first block matching the
//!    heightmap tester (opaque for WORLD_SURFACE, non-air for
//!    OCEAN_FLOOR/MOTION_BLOCKING...) wins → heightmap = blockY + 1; if no
//!    block matches → the dimension minY.
//!  - Substance rule (Aquifer.createDisabled L118-133 + NoiseBasedAquifer
//!    L257-262, consumed by NoiseBasedChunkGenerator.doFill L455-458):
//!    **density > 0 → `null` → the dimension default block (stone)**;
//!    density ≤ 0 → `FluidPicker.computeFluid(...).at(blockY)`, i.e. lava
//!    below -54, water below sea level 63, air above. The early L3-304
//!    reading had the sign inverted; corrected in L6 (see ledger E39).
//!  - Feature placement (57 types, see feature_types.rs) and the full
//!    DensityVolume/DensitySampler context pipeline belong to the generation
//!    pipeline (this module fixes only the rules surface).

/// Dimension geometry + environment (dimension/*.json, embedded jar).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DimensionProfile {
    pub min_y: i32,
    pub height: i32,
    pub logical_height: i32,
    pub sea_level: i32,
    pub has_skylight: bool,
    pub has_fixed_time: bool,
    /// CardinalLighting type name ("default" / "nether").
    pub cardinal_lighting: &'static str,
    /// EnvironmentAttributes.FAST_LAVA — Nether lava flows fast.
    pub fast_lava: bool,
}

impl DimensionProfile {
    pub const OVERWORLD: Self = Self {
        min_y: -64, height: 384, logical_height: 384, sea_level: 63,
        has_skylight: true, has_fixed_time: false,
        cardinal_lighting: "default", fast_lava: false,
    };
    pub const FLAT: Self = Self {
        min_y: -64, height: 384, logical_height: 384, sea_level: -63,
        has_skylight: true, has_fixed_time: false,
        cardinal_lighting: "default", fast_lava: false,
    };
    pub const THE_END: Self = Self {
        min_y: 0, height: 256, logical_height: 256, sea_level: 0,
        has_skylight: true, has_fixed_time: true,
        cardinal_lighting: "default", fast_lava: false,
    };
    pub const THE_NETHER: Self = Self {
        min_y: 0, height: 256, logical_height: 128, sea_level: 32,
        has_skylight: false, has_fixed_time: true,
        cardinal_lighting: "nether", fast_lava: true,
    };

    /// Native `noise_settings/nether.json` fill range. This is deliberately
    /// shorter than the Nether dimension's 256-block build height.
    pub const NETHER_NOISE_MIN_Y: i32 = 0;
    pub const NETHER_NOISE_HEIGHT: i32 = 128;

    pub const fn max_y(self) -> i32 {
        self.min_y + self.height
    }

    /// 16-block section count (LevelHeightAccessor).
    pub const fn sections(self) -> i32 {
        self.height / 16
    }
}

/// iterateNoiseColumn (L187-200): scan the column top-down, first matching
/// block → heightmap = blockY + 1; none → min_y.
/// `densities[i]` is the final density at blockY = min_y + i;
/// `matches[i]` is the heightmap tester result for that block.
pub fn heightmap_scan(min_y: i32, densities: &[f32], matches: &[bool]) -> i32 {
    for i in (0..densities.len()).rev() {
        let _ = densities[i];
        if matches[i] {
            return min_y + i as i32 + 1;
        }
    }
    min_y
}

/// Aquifer substance rule (26.3, corrected): density > 0 → solid default
/// block; density ≤ 0 → air/fluid (hence "non-solid"). See E39.
#[inline]
pub fn is_air_density(density: f32) -> bool {
    density <= 0.0
}

/// Convenience inverse: `doFill` sets the default block when the aquifer
/// returns null, i.e. exactly when density > 0.
#[inline]
pub fn is_solid_density(density: f32) -> bool {
    density > 0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dimension_profiles() {
        assert_eq!(DimensionProfile::OVERWORLD.min_y, -64);
        assert_eq!(DimensionProfile::OVERWORLD.max_y(), 320);
        assert_eq!(DimensionProfile::OVERWORLD.sections(), 24);
        assert_eq!(DimensionProfile::THE_NETHER.logical_height, 128);
        assert_eq!(DimensionProfile::THE_NETHER.min_y, 0);
        assert_eq!(DimensionProfile::THE_NETHER.height, 256);
        assert_eq!(DimensionProfile::THE_NETHER.max_y(), 256);
        assert_eq!(DimensionProfile::THE_NETHER.sections(), 16);
        assert_eq!(DimensionProfile::NETHER_NOISE_MIN_Y, 0);
        assert_eq!(DimensionProfile::NETHER_NOISE_HEIGHT, 128);
        assert!(!DimensionProfile::THE_NETHER.has_skylight);
        assert!(DimensionProfile::THE_END.has_fixed_time);
        assert!(DimensionProfile::THE_NETHER.fast_lava);
        assert_eq!(DimensionProfile::OVERWORLD.sea_level, 63);
        assert_eq!(DimensionProfile::THE_NETHER.sea_level, 32);
        assert_eq!(DimensionProfile::THE_END.sea_level, 0);
    }

    #[test]
    fn heightmap_scan_top_down() {
        // 8-block column at min_y=0; solid blocks at i=0..2 and i=5
        let densities = [0.5f32; 8];
        let matches = [true, true, true, false, false, true, false, false];
        assert_eq!(heightmap_scan(0, &densities, &matches), 6); // topmost match i=5 → y=5 → +1
        // negative min_y
        assert_eq!(heightmap_scan(-64, &densities, &matches), -58);
        // no match → min_y
        assert_eq!(heightmap_scan(0, &densities, &[false; 8]), 0);
        assert_eq!(heightmap_scan(-64, &densities, &[false; 8]), -64);
    }

    #[test]
    fn density_threshold() {
        // Aquifer.createDisabled: density > 0 → null → stone; ≤ 0 → air/fluid.
        assert!(is_solid_density(0.1));
        assert!(is_solid_density(1.0));
        assert!(!is_solid_density(0.0));
        assert!(!is_solid_density(-0.5));
        assert!(is_air_density(0.0));
        assert!(is_air_density(-0.5));
        assert!(!is_air_density(0.1));
    }
}
