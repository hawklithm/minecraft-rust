//! L7-702 — feature / structure passes on a generated chunk (E43).
//!
//! Evidence (26.3 decompiled sources + `data/minecraft/worldgen/*.json`):
//!  - `ChunkGenerator.applyBiomeDecoration` (L308-400): a single
//!    `decorationSeed` per chunk; every feature gets
//!    `setFeatureSeed(decorationSeed, globalIndex, stepIndex)`; steps are
//!    `GenerationStep.Decoration` order (UNDERGROUND_ORES=6,
//!    VEGETAL_DECORATION=9, SURFACE_STRUCTURES=4).
//!  - `WorldgenRandom` (L50-64): `xScale = nextLong()|1`,
//!    `zScale = nextLong()|1`, `result = (chunkX*xScale + chunkZ*zScale) ^ seed`;
//!    `setFeatureSeed = seed + index + 10000*step`
//!    (`EnchantmentsByCostWithDifficulty.MAX_ALLOWED_VALUE_PART = 10000`).
//!    `XoroshiroRandomSource.setSeed` calls `upgradeSeedTo128bit`, i.e. the
//!    *mixed* `Xoroshiro128PlusPlus::new(long)` path.
//!  - `PlacedFeature` modifiers: `count`, `in_square`, `height_range`
//!    (`UniformHeight.sample` = `randomBetweenInclusive(min,max)`;
//!    `TrapezoidHeight.sample` = `min + randInt(0,plateauEnd) + randInt(0,plateauStart)`),
//!    `heightmap`, `would_survive`, `biome`.
//!  - `OreFeature.place/doPlace` (L43-140): a vein is `size` spheres along a
//!    random straight line, radius `((sin(π·t)+1)·(rand·size/16)+1)/2`,
//!    overlapping spheres pruned, blocks replaced only where the ore target
//!    predicate matches; `discard_chance_on_air_exposure` drops exposed ones.
//!  - `feature/oak.json`: straight trunk (base_height 4 + rand 0..2),
//!    blob foliage (radius 2, height 3); `trees_plains` uses a weighted count
//!    of 0 (w=19) / 1 (w=1) and an OCEAN_FLOOR heightmap + would_survive.
//!  - `StructureTemplate.save/load` (L614-660) with real jar igloo templates
//!    (gzip NBT, block `nbt` tags).
//!
//! Bounded surfaces (documented, not silently implied): only the 14 ore
//! placed-features, one oak tree shape and igloo's top/middle/bottom pieces are
//! wired; igloo piece coordinates rotate around the vanilla pivots. Block-state
//! rotation and cross-chunk piece collection are not yet replicated. Full biome `featuresPerStep`
//! sorting, carvers, `BlockPredicate`s, other structure sets, processor lists,
//! entity spawning and light updates after placement are not replicated.
//! `Mth.sin` is approximated with `f64::sin`.

use crate::blocks_data::BLOCK_DATA;
use crate::core::{LegacyRandom, Xoroshiro128PlusPlus};
use crate::nbt::{self, Compound, Tag};
use crate::structure_template::StructureTemplate;
use crate::worldgen::{
    WorldSection, AIR, DEEPSLATE, HEIGHT, MIN_Y, SEA_LEVEL, STONE,
};
use serde::Deserialize;
use std::sync::OnceLock;

const PACK_JSON: &str = include_str!("../data/feature_pack.json");

/// `GenerationStep.Decoration` ordinals (GenerationStep.java L10-21).
pub const STEP_SURFACE_STRUCTURES: i32 = 4;
pub const STEP_UNDERGROUND_ORES: i32 = 6;
pub const STEP_VEGETAL_DECORATION: i32 = 9;
const IGLOO_SPACING: i32 = 32;
const IGLOO_SEPARATION: i32 = 8;
const IGLOO_SALT: i64 = 14_357_618;

/// Vanilla `BiomeTagsProvider` HAS_IGLOO members (26.3). Biome ids here are
/// global registry ids carried by the chunk biome container.
fn igloo_biome_allowed(biome_id: u32) -> bool {
    matches!(
        crate::biome_registry::name(biome_id),
        "snowy_taiga" | "snowy_plains" | "snowy_slopes"
    )
}

fn chunk_center_biome_at_y(sections: &[WorldSection], y: i32) -> Option<u32> {
    if !(MIN_Y..MIN_Y + HEIGHT).contains(&y) {
        return None;
    }
    let yi = (y - MIN_Y) as usize;
    sections
        .get(yi / 16)?
        .biomes
        .get(WorldSection::biome_index(8, yi % 16, 8))
        .copied()
}

#[derive(Debug, Clone, Deserialize)]
pub struct OreRule {
    pub name: String,
    pub count: i32,
    pub min_y: i32,
    pub max_y: i32,
    pub height_type: String,
    pub plateau: i32,
    pub size: i32,
    pub discard_chance: f32,
    pub block: String,
    pub deepslate_block: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TreeWeight {
    pub data: i32,
    pub weight: i32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TreeRule {
    pub placed_feature: String,
    pub configured_feature: String,
    pub count_weights: Vec<TreeWeight>,
    pub trunk_block: String,
    pub base_height: i32,
    pub height_rand_a: i32,
    pub foliage_block: String,
    pub foliage_radius: i32,
    pub foliage_height: i32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StructureRule {
    pub name: String,
    pub compressed_bytes: usize,
    pub nbt_bytes: usize,
    pub nbt_base64: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FeaturePack {
    pub jar: String,
    pub ores: Vec<OreRule>,
    pub tree: TreeRule,
    pub structure: StructureRule,
    #[serde(default)]
    pub igloo_templates: Vec<StructureRule>,
}

pub fn pack() -> &'static FeaturePack {
    static PACK: OnceLock<FeaturePack> = OnceLock::new();
    PACK.get_or_init(|| serde_json::from_str(PACK_JSON).expect("feature pack must parse"))
}

/// Anvil / `StructureTemplate` block entity produced by the structure pass.
#[derive(Debug, Clone, PartialEq)]
pub struct BlockEntity {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub id: String,
    pub data: Compound,
}

impl BlockEntity {
    pub fn to_nbt(&self) -> Compound {
        let mut c = self.data.clone();
        c.put_string("id", &self.id);
        c.put_int("x", self.x);
        c.put_int("y", self.y);
        c.put_int("z", self.z);
        c
    }
}

/// `WorldgenRandom.setDecorationSeed`.
pub fn decoration_seed(seed: i64, chunk_x: i32, chunk_z: i32) -> i64 {
    let mut random = Xoroshiro128PlusPlus::new(seed);
    let x_scale = random.next_long() | 1;
    let z_scale = random.next_long() | 1;
    (chunk_x as i64)
        .wrapping_mul(x_scale)
        .wrapping_add((chunk_z as i64).wrapping_mul(z_scale))
        ^ seed
}

/// `WorldgenRandom.setFeatureSeed`.
pub fn feature_seed(decoration: i64, index: i32, step: i32) -> i64 {
    decoration
        .wrapping_add(index as i64)
        .wrapping_add(10_000i64.wrapping_mul(step as i64))
}

// Native FeatureSorter over the five pinned Nether preset biomes places this
// feature at sorted step-7 index 17 (verified by the retained Native probe).
const NETHER_ORE_GRAVEL_FEATURE_INDEX: i32 = 17;
const NETHER_ORE_GRAVEL_STEP: i32 = 7;

/// `WorldgenRandom` wraps an `XoroshiroRandomSource` but inherits
/// `BitRandomSource` methods from `LegacyRandomSource`; do not use the wrapped
/// Xoroshiro's bounded-int/long/double methods directly for placed features.
#[derive(Clone)]
struct NativeWorldgenRandom {
    source: Xoroshiro128PlusPlus,
}

impl NativeWorldgenRandom {
    fn new(seed: i64) -> Self {
        Self { source: Xoroshiro128PlusPlus::new(seed) }
    }

    fn set_seed(&mut self, seed: i64) {
        self.source = Xoroshiro128PlusPlus::new(seed);
    }

    fn next_bits(&mut self, bits: u32) -> u32 {
        (self.source.next_long() as u64 >> (64 - bits)) as u32
    }

    fn next_long(&mut self) -> i64 {
        let upper = self.next_bits(32) as i32 as i64;
        let lower = self.next_bits(32) as i32 as i64;
        upper.wrapping_shl(32).wrapping_add(lower)
    }

    fn next_int_bounded(&mut self, bound: i32) -> i32 {
        assert!(bound > 0, "Bound must be positive");
        if bound & (bound - 1) == 0 {
            return ((bound as i64 * self.next_bits(31) as i64) >> 31) as i32;
        }
        loop {
            let bits = self.next_bits(31) as i32;
            let value = bits % bound;
            if bits.wrapping_sub(value).wrapping_add(bound - 1) >= 0 {
                return value;
            }
        }
    }

    fn next_float(&mut self) -> f32 {
        self.next_bits(24) as f32 * 5.960_464_5e-8f32
    }

    fn next_double(&mut self) -> f64 {
        let bits = ((self.next_bits(26) as u64) << 27) + self.next_bits(27) as u64;
        bits as f64 * 1.110_223_024_625_156_5e-16
    }
}

fn native_worldgen_decoration_seed(seed: i64, block_x: i32, block_z: i32) -> i64 {
    let mut random = NativeWorldgenRandom::new(seed);
    random.set_seed(seed);
    let x_scale = random.next_long() | 1;
    let z_scale = random.next_long() | 1;
    (block_x as i64)
        .wrapping_mul(x_scale)
        .wrapping_add((block_z as i64).wrapping_mul(z_scale))
        ^ seed
}

// Values from 26.3 Mth.sin(PI_F * (i / size)) for ore sphere radii.
const NETHER_ORE_GOLD_SIN_BITS: [u32; 10] = [0, 1050553834, 1058436619, 1062148675, 1064531981, 1065353216, 1064532478, 1062149620, 1058437921, 1050556894];
const NETHER_ORE_QUARTZ_SIN_BITS: [u32; 14] = [0, 1046728327, 1054745700, 1059035525, 1061692669, 1063691151, 1064932423, 1065353216, 1064932781, 1063691849, 1061693672, 1059036782, 1054748599, 1046734599];

// `Mth.sin((double)(PI_F * (i / 33.0F)))` values from the pinned 26.3
// Mth lookup table. OreFeature's size-33 spheres use exactly these inputs.
const NETHER_GRAVEL_SIN_PI_FRACTION_BITS: [u32; 33] = [
    0, 1036155961, 1044493285, 1049637962, 1052655690, 1055560496, 1057645341,
    1058945991, 1060152723, 1061254608, 1062241666, 1063104959, 1063836667,
    1064430164, 1064880074, 1065182323, 1065334174, 1065334250, 1065182552,
    1064880453, 1064430690, 1063837335, 1063105763, 1062242599, 1061255661,
    1060153887, 1058947255, 1057646694, 1055563356, 1052658677, 1049641049,
    1044499603, 1036168770,
];

/// Place the Native Nether Wastes `ore_gravel_nether` feature into one output
/// chunk. `biome_at` samples the source attempt's quart biome. Neighboring
/// source chunks are read in deterministic z/x order; writes are clipped to
/// `destination_chunk` so generation never mutates an already published chunk.
/// This implements only this placed feature, not the rest of decoration step 7.
pub fn apply_nether_ore_gravel_halo<F, H>(
    sections: &mut [WorldSection],
    destination_chunk_x: i32,
    destination_chunk_z: i32,
    seed: i64,
    mut biome_at: F,
    mut ocean_floor_height_at: H,
) -> Result<usize, String>
where
    F: FnMut(i32, i32, i32) -> Result<bool, String>,
    H: FnMut(i32, i32) -> Result<i32, String>,
{
    let origin_x = destination_chunk_x.checked_mul(16)
        .ok_or_else(|| "Nether destination chunk x overflows block coordinates".to_string())?;
    let origin_z = destination_chunk_z.checked_mul(16)
        .ok_or_else(|| "Nether destination chunk z overflows block coordinates".to_string())?;
    let end_x = origin_x.checked_add(15)
        .ok_or_else(|| "Nether destination chunk x bounds overflow".to_string())?;
    let end_z = origin_z.checked_add(15)
        .ok_or_else(|| "Nether destination chunk z bounds overflow".to_string())?;
    let Some(netherrack) = block_id("netherrack") else {
        return Err("Native Nether netherrack block is not registered".into());
    };
    let Some(gravel) = block_id("gravel") else {
        return Err("Native Nether gravel block is not registered".into());
    };

    let mut placed = 0;
    for dz in -1..=1 {
        let source_z = destination_chunk_z.checked_add(dz)
            .ok_or_else(|| "Nether halo source chunk z overflows".to_string())?;
        let source_origin_z = source_z.checked_mul(16)
            .ok_or_else(|| "Nether halo source block z overflows".to_string())?;
        for dx in -1..=1 {
            let source_x = destination_chunk_x.checked_add(dx)
                .ok_or_else(|| "Nether halo source chunk x overflows".to_string())?;
            let source_origin_x = source_x.checked_mul(16)
                .ok_or_else(|| "Nether halo source block x overflows".to_string())?;
            let decoration = native_worldgen_decoration_seed(seed, source_origin_x, source_origin_z);
            let mut rng = NativeWorldgenRandom::new(feature_seed(
                decoration,
                NETHER_ORE_GRAVEL_FEATURE_INDEX,
                NETHER_ORE_GRAVEL_STEP,
            ));

            for _ in 0..2 {
                let wx = source_origin_x + rng.next_int_bounded(16);
                let wz = source_origin_z + rng.next_int_bounded(16);
                let y = 5 + rng.next_int_bounded(37);
                if biome_at(wx, y, wz)? {
                    if nether_gravel_height_preflight(wx, y, wz, &mut ocean_floor_height_at)? {
                        placed += place_nether_ore_vein(
                            sections, origin_x, end_x, origin_z, end_z,
                            &mut rng, wx, y, wz, netherrack, gravel, 33,
                        );
                    } else {
                        // OreFeature draws its angle and vertical endpoints before the height test.
                        rng.next_float(); rng.next_int_bounded(3); rng.next_int_bounded(3);
                    }
                }
            }
        }
    }
    Ok(placed)
}

/// Apply the pinned gold and quartz placed features for either deltas or the other Nether biomes.
pub fn apply_nether_ores<F, H>(sections: &mut [WorldSection], chunk_x: i32, chunk_z: i32,
    seed: i64, deltas: bool, mut biome_at: F, mut height_at: H) -> Result<usize, String>
where F: FnMut(i32, i32, i32) -> Result<bool, String>, H: FnMut(i32, i32) -> Result<i32, String>,
{
    let min_x = chunk_x.checked_mul(16).ok_or("Nether chunk x overflows")?;
    let min_z = chunk_z.checked_mul(16).ok_or("Nether chunk z overflows")?;
    let max_x = min_x.checked_add(15).ok_or("Nether chunk x bounds overflow")?;
    let max_z = min_z.checked_add(15).ok_or("Nether chunk z bounds overflow")?;
    let netherrack = block_id("netherrack").ok_or("missing netherrack")?;
    let mut placed = 0;
    for (index, size, attempts, name) in if deltas {
        [(13, 10, 20, "nether_gold_ore"), (14, 14, 32, "nether_quartz_ore")]
    } else {
        [(19, 10, 10, "nether_gold_ore"), (20, 14, 16, "nether_quartz_ore")]
    } {
        let ore = block_id(name).ok_or_else(|| format!("missing {name}"))?;
        for dz in -1..=1 {
            let source_z = chunk_z.checked_add(dz).and_then(|v| v.checked_mul(16)).ok_or("Nether ore source z overflows")?;
            for dx in -1..=1 {
                let source_x = chunk_x.checked_add(dx).and_then(|v| v.checked_mul(16)).ok_or("Nether ore source x overflows")?;
                let decoration = native_worldgen_decoration_seed(seed, source_x, source_z);
                let mut rng = NativeWorldgenRandom::new(feature_seed(decoration, index, 7));
                for _ in 0..attempts {
                    let x = source_x + rng.next_int_bounded(16);
                    let z = source_z + rng.next_int_bounded(16);
                    let y = 10 + rng.next_int_bounded(108);
                    if !biome_at(x, y, z)? { continue; }
                    if nether_ore_height_preflight(x, y, z, size, &mut height_at)? {
                        placed += place_nether_ore_vein(sections, min_x, max_x, min_z, max_z,
                            &mut rng, x, y, z, netherrack, ore, size);
                    } else {
                        rng.next_float(); rng.next_int_bounded(3); rng.next_int_bounded(3);
                    }
                }
            }
        }
    }
    Ok(placed)
}

/// Place both Native scattered ancient-debris features into one destination chunk.
pub fn apply_nether_ancient_debris<F, A>(sections: &mut [WorldSection], chunk_x: i32, chunk_z: i32,
    seed: i64, mut biome_at: F, mut external_air: A) -> Result<usize, String>
where F: FnMut(i32, i32, i32) -> Result<bool, String>, A: FnMut(i32, i32, i32) -> Result<bool, String>,
{
    let min_x = chunk_x.checked_mul(16).ok_or("Nether chunk x overflows")?;
    let min_z = chunk_z.checked_mul(16).ok_or("Nether chunk z overflows")?;
    let max_x = min_x.checked_add(15).ok_or("Nether chunk x bounds overflow")?;
    let max_z = min_z.checked_add(15).ok_or("Nether chunk z bounds overflow")?;
    let debris = block_id("ancient_debris").ok_or("missing ancient debris")?;
    let targets = [block_id("netherrack").ok_or("missing netherrack")?,
        block_id("basalt").ok_or("missing basalt")?, block_id("blackstone").ok_or("missing blackstone")?];
    let mut placed = 0;
    for (index, size) in [(21, 3), (22, 2)] {
        for dz in -1..=1 {
            let source_z = chunk_z.checked_add(dz).and_then(|v| v.checked_mul(16)).ok_or("Nether debris source z overflows")?;
            for dx in -1..=1 {
                let source_x = chunk_x.checked_add(dx).and_then(|v| v.checked_mul(16)).ok_or("Nether debris source x overflows")?;
                let decoration = native_worldgen_decoration_seed(seed, source_x, source_z);
                let mut rng = NativeWorldgenRandom::new(feature_seed(decoration, index, 7));
                let origin_x = source_x + rng.next_int_bounded(16);
                let origin_z = source_z + rng.next_int_bounded(16);
                let origin_y = if size == 3 { 8 + rng.next_int_bounded(9) + rng.next_int_bounded(9) }
                    else { 8 + rng.next_int_bounded(112) };
                if !biome_at(origin_x, origin_y, origin_z)? { continue; }
                let count = rng.next_int_bounded(size + 1);
                for i in 0..count {
                    let mut offset = || ((rng.next_float() - rng.next_float()) * i.min(7) as f32 + 0.5).floor() as i32;
                    let x = origin_x.checked_add(offset()).ok_or("Nether debris x overflows")?;
                    let y = origin_y + offset();
                    let z = origin_z.checked_add(offset()).ok_or("Nether debris z overflows")?;
                    if x < min_x || x > max_x || z < min_z || z > max_z || !(0..256).contains(&y) { continue; }
                    let lx = (x - min_x) as usize;
                    let lz = (z - min_z) as usize;
                    let yi = y as usize;
                    if !targets.contains(&sections[yi / 16].get(lx, yi % 16, lz)) { continue; }
                    let mut exposed = false;
                    let left = x.checked_sub(1).ok_or("Nether debris neighbor x underflows")?;
                    let right = x.checked_add(1).ok_or("Nether debris neighbor x overflows")?;
                    let north = z.checked_sub(1).ok_or("Nether debris neighbor z underflows")?;
                    let south = z.checked_add(1).ok_or("Nether debris neighbor z overflows")?;
                    for (nx, ny, nz) in [(left,y,z), (right,y,z), (x,y-1,z), (x,y+1,z), (x,y,north), (x,y,south)] {
                        let air = if nx >= min_x && nx <= max_x && nz >= min_z && nz <= max_z && (0..256).contains(&ny) {
                            sections[ny as usize / 16].get((nx-min_x) as usize, ny as usize % 16, (nz-min_z) as usize) == AIR
                        } else { external_air(nx, ny, nz)? };
                        if air { exposed = true; break; }
                    }
                    if !exposed {
                        sections[yi / 16].set(lx, yi % 16, lz, debris);
                        placed += 1;
                    }
                }
            }
        }
    }
    Ok(placed)
}

fn nether_gravel_height_preflight<F>(
    wx: i32,
    y: i32,
    wz: i32,
    height_at: &mut F,
) -> Result<bool, String>
where
    F: FnMut(i32, i32) -> Result<i32, String>,
{
    nether_ore_height_preflight(wx, y, wz, 33, height_at)
}

fn nether_ore_height_preflight<F>(wx: i32, y: i32, wz: i32, size: usize, height_at: &mut F) -> Result<bool, String>
where F: FnMut(i32, i32) -> Result<i32, String>,
{
    let radius = ((size as f32 / 16.0 * 2.0 + 1.0) / 2.0).ceil() as i32;
    let window = (size as f32 / 8.0).ceil() as i32 + radius;
    let min_x = wx.checked_sub(window).ok_or("ore height window x underflows")?;
    let max_x = wx.checked_add(window).ok_or("ore height window x overflows")?;
    let min_z = wz.checked_sub(window).ok_or("ore height window z underflows")?;
    let max_z = wz.checked_add(window).ok_or("ore height window z overflows")?;
    let min_height = y - 2 - radius;
    for x in min_x..=max_x {
        for z in min_z..=max_z {
            if min_height <= height_at(x, z)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn place_nether_ore_vein(
    sections: &mut [WorldSection],
    min_x: i32,
    max_x: i32,
    min_z: i32,
    max_z: i32,
    rng: &mut NativeWorldgenRandom,
    wx: i32,
    y: i32,
    wz: i32,
    netherrack: u32,
    ore: u32,
    size: usize,
) -> usize {
    let dir = rng.next_float() * std::f32::consts::PI;
    let spread = size as f32 / 8.0;
    let dir_sin = (dir as f64).sin();
    let dir_cos = (dir as f64).cos();
    let (x0, x1) = (wx as f64 + dir_sin * spread as f64, wx as f64 - dir_sin * spread as f64);
    let (z0, z1) = (wz as f64 + dir_cos * spread as f64, wz as f64 - dir_cos * spread as f64);
    let (y0, y1) = (
        (y + rng.next_int_bounded(3) - 2) as f64,
        (y + rng.next_int_bounded(3) - 2) as f64,
    );

    let mut spheres = Vec::with_capacity(size);
    for i in 0..size {
        let t = i as f32 / size as f32;
        let td = t as f64;
        let xx = x0 + (x1 - x0) * td;
        let yy = y0 + (y1 - y0) * td;
        let zz = z0 + (z1 - z0) * td;
        let radius_scale = rng.next_double() * size as f64 / 16.0;
        let sine_bits = match size {
            10 => NETHER_ORE_GOLD_SIN_BITS[i],
            14 => NETHER_ORE_QUARTZ_SIN_BITS[i],
            33 => NETHER_GRAVEL_SIN_PI_FRACTION_BITS[i],
            _ => unreachable!("unsupported native ore size"),
        };
        let mth_sin = f32::from_bits(sine_bits);
        let radius = (((mth_sin + 1.0) as f64 * radius_scale) + 1.0) / 2.0;
        spheres.push((xx, yy, zz, radius));
    }

    for i in 0..spheres.len() {
        if spheres[i].3 <= 0.0 { continue; }
        for j in i + 1..spheres.len() {
            if spheres[j].3 <= 0.0 { continue; }
            let (dx, dy, dz, dr) = (
                spheres[i].0 - spheres[j].0,
                spheres[i].1 - spheres[j].1,
                spheres[i].2 - spheres[j].2,
                spheres[i].3 - spheres[j].3,
            );
            if dr * dr > dx * dx + dy * dy + dz * dz {
                if dr > 0.0 {
                    spheres[j].3 = -1.0;
                } else {
                    spheres[i].3 = -1.0;
                    break;
                }
            }
        }
    }

    let mut changed = 0;
    for (cx, cy, cz, radius) in spheres {
        if radius <= 0.0 { continue; }
        let x_min = (cx - radius).floor() as i32;
        let x_max = (cx + radius).floor() as i32;
        let y_min = (cy - radius).floor() as i32;
        let y_max = (cy + radius).floor() as i32;
        let z_min = (cz - radius).floor() as i32;
        let z_max = (cz + radius).floor() as i32;
        for by in y_min.max(0)..=y_max.min(255) {
            for bx in x_min.max(min_x)..=x_max.min(max_x) {
                for bz in z_min.max(min_z)..=z_max.min(max_z) {
                    let dx = (bx as f64 + 0.5 - cx) / radius;
                    let dy = (by as f64 + 0.5 - cy) / radius;
                    let dz = (bz as f64 + 0.5 - cz) / radius;
                    if dx * dx + dy * dy + dz * dz >= 1.0 { continue; }
                    let lx = (bx - min_x) as usize;
                    let lz = (bz - min_z) as usize;
                    let yi = by as usize;
                    let Some(section) = sections.get_mut(yi / 16) else { continue; };
                    if section.get(lx, yi % 16, lz) == netherrack {
                        section.set(lx, yi % 16, lz, ore);
                        changed += 1;
                    }
                }
            }
        }
    }
    changed
}

/// `RandomSpreadStructurePlacement.getPotentialStructureChunk` for the 26.3
/// igloo set (spacing 32, separation 8, linear spread, salt 14357618).
pub fn igloo_candidate_chunk(seed: i64, source_chunk_x: i32, source_chunk_z: i32) -> (i32, i32) {
    let grid_x = source_chunk_x.div_euclid(IGLOO_SPACING);
    let grid_z = source_chunk_z.div_euclid(IGLOO_SPACING);
    let mixed = (grid_x as i64)
        .wrapping_mul(341_873_128_712)
        .wrapping_add((grid_z as i64).wrapping_mul(132_897_987_541))
        .wrapping_add(seed)
        .wrapping_add(IGLOO_SALT);
    let mut random = LegacyRandom::new(mixed);
    let limit = IGLOO_SPACING - IGLOO_SEPARATION;
    (
        grid_x * IGLOO_SPACING + random.next_int_bounded_vanilla(limit),
        grid_z * IGLOO_SPACING + random.next_int_bounded_vanilla(limit),
    )
}

/// Rotation followed by optional basement depth (`IglooStructure.generatePieces`
/// then `IglooPieces.addPieces`). Depth is in blocks, in multiples of three.
pub fn igloo_piece_plan(seed: i64, chunk_x: i32, chunk_z: i32) -> (u8, Option<i32>) {
    let mut seed_rng = LegacyRandom::new(seed);
    let x_scale = seed_rng.next_long();
    let z_scale = seed_rng.next_long();
    let structure_seed = (chunk_x as i64)
        .wrapping_mul(x_scale)
        ^ (chunk_z as i64).wrapping_mul(z_scale)
        ^ seed;
    let mut random = LegacyRandom::new(structure_seed);
    let rotation = random.next_int_bounded_vanilla(4) as u8;
    if random.next_double() >= 0.5 {
        return (rotation, None);
    }
    (rotation, Some((random.next_int_bounded_vanilla(8) + 4) * 3))
}

/// Basement decision/depth from `IglooStructure.generatePieces` and
/// `IglooPieces.addPieces`. The structure RNG is seeded per candidate chunk;
/// rotation consumes `nextInt(4)` before the 0.5 basement roll.
pub fn igloo_basement_depth(seed: i64, chunk_x: i32, chunk_z: i32) -> Option<i32> {
    igloo_piece_plan(seed, chunk_x, chunk_z).1
}

fn block_id(name: &str) -> Option<u32> {
    let short = name.strip_prefix("minecraft:").unwrap_or(name);
    BLOCK_DATA.iter().position(|e| e.0 == short).map(|i| i as u32)
}

fn get_block(sections: &[WorldSection], wx: i32, y: i32, wz: i32) -> u32 {
    if y < MIN_Y || y >= MIN_Y + HEIGHT {
        return AIR;
    }
    let (lx, lz) = (wx.rem_euclid(16) as usize, wz.rem_euclid(16) as usize);
    let yi = (y - MIN_Y) as usize;
    let si = yi / 16;
    if si >= sections.len() {
        return AIR;
    }
    sections[si].get(lx, yi % 16, lz)
}

fn set_block(sections: &mut [WorldSection], wx: i32, y: i32, wz: i32, id: u32) {
    if y < MIN_Y || y >= MIN_Y + HEIGHT {
        return;
    }
    let (lx, lz) = (wx.rem_euclid(16) as usize, wz.rem_euclid(16) as usize);
    let yi = (y - MIN_Y) as usize;
    let si = yi / 16;
    if si < sections.len() {
        sections[si].set(lx, yi % 16, lz, id);
    }
}

fn top_solid(sections: &[WorldSection], wx: i32, wz: i32) -> Option<i32> {
    (MIN_Y..MIN_Y + HEIGHT).rev().find(|y| {
        let id = get_block(sections, wx, *y, wz);
        id != AIR && id != crate::worldgen::WATER && id != crate::worldgen::LAVA
    })
}

/// `UniformHeight.sample` / `TrapezoidHeight.sample`.
fn sample_height(rule: &OreRule, rng: &mut Xoroshiro128PlusPlus) -> i32 {
    let range = (rule.max_y - rule.min_y).max(0);
    if rule.height_type == "uniform" || rule.plateau >= range {
        return rule.min_y + rng.next_int_bounded(range + 1);
    }
    let plateau_start = (range - rule.plateau) / 2;
    let plateau_end = range - plateau_start;
    rule.min_y
        + rng.next_int_bounded(plateau_end + 1)
        + rng.next_int_bounded(plateau_start + 1)
}

/// `OreFeature.doPlace` (L68-140): line of `size` spheres, prune overlaps,
/// replace stone/deepslate only. `Mth.sin` is approximated by `f64::sin`.
fn place_ore_vein(
    sections: &mut [WorldSection],
    rng: &mut Xoroshiro128PlusPlus,
    wx: i32,
    y: i32,
    wz: i32,
    rule: &OreRule,
) -> usize {
    let (normal, deep) = match (block_id(&rule.block), block_id(&rule.deepslate_block)) {
        (Some(a), Some(b)) => (a, b),
        _ => return 0,
    };
    let size = rule.size.max(1);
    let dir = rng.next_float() * std::f32::consts::PI;
    let spread = size as f64 / 8.0;
    let (sx, cx) = (dir.sin() as f64, dir.cos() as f64);
    let (x0, x1) = (wx as f64 + sx * spread, wx as f64 - sx * spread);
    let (z0, z1) = (wz as f64 + cx * spread, wz as f64 - cx * spread);
    let (y0, y1) = (
        (y + rng.next_int_bounded(3) - 2) as f64,
        (y + rng.next_int_bounded(3) - 2) as f64,
    );
    let mut spheres: Vec<(f64, f64, f64, f64)> = Vec::with_capacity(size as usize);
    for i in 0..size {
        let t = i as f64 / size as f64;
        let xx = x0 + (x1 - x0) * t;
        let yy = y0 + (y1 - y0) * t;
        let zz = z0 + (z1 - z0) * t;
        let ss = rng.next_double() * size as f64 / 16.0;
        let r = ((std::f64::consts::PI * t).sin() + 1.0) * ss / 2.0 + 0.5;
        spheres.push((xx, yy, zz, r));
    }
    for i in 0..spheres.len() {
        if spheres[i].3 <= 0.0 {
            continue;
        }
        for j in (i + 1)..spheres.len() {
            if spheres[j].3 <= 0.0 {
                continue;
            }
            let (dx, dy, dz, dr) = (
                spheres[i].0 - spheres[j].0,
                spheres[i].1 - spheres[j].1,
                spheres[i].2 - spheres[j].2,
                spheres[i].3 - spheres[j].3,
            );
            if dr * dr > dx * dx + dy * dy + dz * dz {
                if dr > 0.0 {
                    spheres[j].3 = -1.0;
                } else {
                    spheres[i].3 = -1.0;
                    break;
                }
            }
        }
    }
    let mut placed = 0usize;
    for (xx, yy, zz, r) in spheres {
        if r <= 0.0 {
            continue;
        }
        let x_min = (xx - r).floor() as i32;
        let x_max = (xx + r).floor() as i32;
        let y_min = (yy - r).floor() as i32;
        let y_max = (yy + r).floor() as i32;
        let z_min = (zz - r).floor() as i32;
        let z_max = (zz + r).floor() as i32;
        for by in y_min.max(MIN_Y)..=y_max.min(MIN_Y + HEIGHT - 1) {
            for bx in x_min..=x_max {
                for bz in z_min..=z_max {
                    let d = ((bx as f64 - xx) / r).powi(2)
                        + ((by as f64 - yy) / r).powi(2)
                        + ((bz as f64 - zz) / r).powi(2);
                    if d >= 1.0 {
                        continue;
                    }
                    let old = get_block(sections, bx, by, bz);
                    if old != STONE && old != DEEPSLATE {
                        continue;
                    }
                    if rule.discard_chance > 0.0 {
                        let exposed = [
                            (bx + 1, by, bz), (bx - 1, by, bz),
                            (bx, by + 1, bz), (bx, by - 1, bz),
                            (bx, by, bz + 1), (bx, by, bz - 1),
                        ]
                        .iter()
                        .any(|(nx, ny, nz)| get_block(sections, *nx, *ny, *nz) == AIR);
                        if exposed && rng.next_float() < rule.discard_chance {
                            continue;
                        }
                    }
                    set_block(sections, bx, by, bz, if old == DEEPSLATE { deep } else { normal });
                    placed += 1;
                }
            }
        }
    }
    placed
}

/// Simplified `oak.json` straight trunk + blob foliage on the OCEAN_FLOOR
/// heightmap. Trees are skipped on submerged columns (`would_survive`).
fn place_tree(
    sections: &mut [WorldSection],
    rng: &mut Xoroshiro128PlusPlus,
    wx: i32,
    wz: i32,
    tree: &TreeRule,
) -> usize {
    let Some(ground) = top_solid(sections, wx, wz) else { return 0; };
    if ground < SEA_LEVEL {
        return 0;
    }
    let (Some(log), Some(leaves)) = (block_id(&tree.trunk_block), block_id(&tree.foliage_block)) else {
        return 0;
    };
    let height = tree.base_height + rng.next_int_bounded(tree.height_rand_a + 1);
    let mut placed = 0usize;
    for dy in 0..height {
        set_block(sections, wx, ground + 1 + dy, wz, log);
        placed += 1;
    }
    let top = ground + height;
    for dy in 0..tree.foliage_height {
        let radius = (tree.foliage_radius - dy / 2).max(0);
        for dx in -radius..=radius {
            for dz in -radius..=radius {
                if dx * dx + dz * dz > radius * radius + 1 {
                    continue;
                }
                let y = top - 1 + dy;
                if get_block(sections, wx + dx, y, wz + dz) == AIR {
                    set_block(sections, wx + dx, y, wz + dz, leaves);
                    placed += 1;
                }
            }
        }
    }
    placed
}

/// Load a real `StructureTemplate` from the jar snapshot and place its blocks.
/// Blocks carrying an `nbt` tag become `BlockEntity`s for chunk persistence.
pub fn load_structure_template() -> Option<StructureTemplate> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&pack().structure.nbt_base64)
        .ok()?;
    let (_, root) = nbt::from_bytes_utf16(&bytes).ok()?;
    StructureTemplate::load(&root)
}

fn load_igloo_template(piece: &str) -> Option<StructureTemplate> {
    use base64::Engine;
    let rule = pack().igloo_templates.iter().find(|r| r.name == format!("igloo/{piece}.nbt"))?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(&rule.nbt_base64).ok()?;
    let (_, root) = nbt::from_bytes_utf16(&bytes).ok()?;
    StructureTemplate::load(&root)
}

/// `StructureTemplate.transform(BlockPos, NONE, rotation, pivot)` from 26.3.
fn rotate_igloo_pos(pos: (i32, i32, i32), rotation: u8, pivot: (i32, i32, i32)) -> (i32, i32, i32) {
    let (x, y, z) = pos;
    let (px, _, pz) = pivot;
    match rotation {
        1 => (px + pz - z, y, pz - px + x),
        2 => (px + px - x, y, pz + pz - z),
        3 => (px - pz + z, y, px + pz - x),
        _ => pos,
    }
}

/// `IglooPiece.handleDataMarker("chest", pos)`: erase the data marker and
/// attach the igloo loot table to its chest directly below. The structure
/// post-process RNG is not represented here, so LootTableSeed remains vanilla's
/// zero/default value instead of claiming a matching random stream.
fn process_igloo_data_marker(
    sections: &mut [WorldSection],
    entities: &mut Vec<BlockEntity>,
    marker: (i32, i32, i32),
    marker_id: &str,
) {
    if marker_id != "chest" {
        return;
    }
    set_block(sections, marker.0, marker.1, marker.2, AIR);
    let chest_pos = (marker.0, marker.1 - 1, marker.2);
    if block_id("chest") != Some(get_block(sections, chest_pos.0, chest_pos.1, chest_pos.2)) {
        return;
    }
    if let Some(entity) = entities.iter_mut().find(|e| (e.x, e.y, e.z) == chest_pos) {
        entity.data.put_string("LootTable", "minecraft:chests/igloo_chest");
        entity.data.put_long("LootTableSeed", 0);
    } else {
        let mut data = Compound::new();
        data.put_string("id", "minecraft:chest");
        data.put_string("LootTable", "minecraft:chests/igloo_chest");
        data.put_long("LootTableSeed", 0);
        entities.push(BlockEntity {
            x: chest_pos.0,
            y: chest_pos.1,
            z: chest_pos.2,
            id: "minecraft:chest".to_string(),
            data,
        });
    }
}

fn place_structure(
    sections: &mut [WorldSection],
    seed: i64,
    chunk_x: i32,
    chunk_z: i32,
) -> Vec<BlockEntity> {
    if igloo_candidate_chunk(seed, chunk_x, chunk_z) != (chunk_x, chunk_z) {
        return Vec::new();
    }
    let ground = top_solid(sections, chunk_x * 16 + 8, chunk_z * 16 + 8).unwrap_or(SEA_LEVEL);
    // `Structure#validBiome` samples the structure's candidate biome. This
    // model gates on the chunk-center surface biome; it does not scan the full
    // vanilla structure bounding box.
    if !chunk_center_biome_at_y(sections, ground).is_some_and(igloo_biome_allowed) {
        return Vec::new();
    }
    let (rotation, basement_depth) = igloo_piece_plan(seed, chunk_x, chunk_z);
    let mut pieces: Vec<(&str, (i32, i32, i32), (i32, i32, i32), i32)> = Vec::new();
    if let Some(depth) = basement_depth {
        pieces.push(("bottom", (0, -3, -2), (3, 6, 7), depth));
        for step in 0..(depth / 3 - 1) {
            pieces.push(("middle", (2, -3, 4), (1, 3, 1), step * 3));
        }
    }
    pieces.push(("top", (0, 0, 0), (3, 5, 5), 0));
    let mut entities = Vec::new();
    for (piece, offset, pivot, depth) in pieces {
        let Some(template) = load_igloo_template(piece) else { continue; };
        let entrance_local = (3 - offset.0, 0, -offset.2);
        let entrance_rotated = rotate_igloo_pos(entrance_local, rotation, pivot);
        let entrance_x = chunk_x * 16 + offset.0 + entrance_rotated.0;
        let entrance_z = chunk_z * 16 + offset.2 + entrance_rotated.2;
        let entrance_in_chunk = entrance_x.div_euclid(16) == chunk_x
            && entrance_z.div_euclid(16) == chunk_z;
        let surface_height = if entrance_in_chunk {
            top_solid(sections, entrance_x, entrance_z).map(|y| y + 1).unwrap_or(ground + 1)
        } else {
            ground + 1
        };
        // IglooPiece.makePosition uses (chunkMin + offset, 90 + offsetY - depth);
        // postProcess then adds (WORLD_SURFACE_WG height - 90) - 1.
        let ox = chunk_x * 16 + offset.0;
        let oz = chunk_z * 16 + offset.2;
        let oy = (surface_height + offset.1 - depth - 1).max(MIN_Y);
        let mut data_markers = Vec::new();
        for block in &template.blocks {
            let Some(state) = template.palette.get(block.state_id as usize) else { continue; };
            let Some(id) = block_id(&state.name) else { continue; };
            let local = rotate_igloo_pos(block.pos, rotation, pivot);
            let (bx, by, bz) = (ox + local.0, oy + local.1, oz + local.2);
            // One invocation owns one chunk. Adjacent piece fragments are
            // clipped here; cross-chunk structure-start collection is pending.
            if bx.div_euclid(16) != chunk_x || bz.div_euclid(16) != chunk_z { continue; }
            if state.name == "minecraft:structure_block" {
                if let Some(nbt) = &block.nbt {
                    if nbt.get_string("mode") == Some("DATA") {
                        data_markers.push((bx, by, bz, nbt.get_string("metadata").unwrap_or("").to_string()));
                    }
                }
                continue;
            }
            set_block(sections, bx, by, bz, id);
            if let Some(data) = &block.nbt {
                let be_id = data.get_string("id").unwrap_or("minecraft:chest").to_string();
                entities.push(BlockEntity { x: bx, y: by, z: bz, id: be_id, data: data.clone() });
            }
        }
        for (x, y, z, marker_id) in data_markers {
            process_igloo_data_marker(sections, &mut entities, (x, y, z), &marker_id);
        }
    }
    entities
}

/// `ChunkGenerator.applyBiomeDecoration` for one chunk, in step order.
pub fn apply_passes(
    sections: &mut [WorldSection],
    chunk_x: i32,
    chunk_z: i32,
    seed: u64,
) -> Vec<BlockEntity> {
    // Structure starts come before decoration steps (step 4).
    let entities = place_structure(sections, seed as i64, chunk_x, chunk_z);
    let decoration = decoration_seed(seed as i64, chunk_x, chunk_z);
    let p = pack();

    // step 6 — UNDERGROUND_ORES
    for (index, rule) in p.ores.iter().enumerate() {
        let mut rng = Xoroshiro128PlusPlus::new(feature_seed(
            decoration,
            index as i32,
            STEP_UNDERGROUND_ORES,
        ));
        for _ in 0..rule.count.max(0) {
            let wx = chunk_x * 16 + rng.next_int_bounded(16);
            let wz = chunk_z * 16 + rng.next_int_bounded(16);
            let y = sample_height(rule, &mut rng);
            place_ore_vein(sections, &mut rng, wx, y, wz, rule);
        }
    }

    // step 9 — VEGETAL_DECORATION (weighted_list count)
    let tree = &p.tree;
    let mut rng = Xoroshiro128PlusPlus::new(feature_seed(decoration, 0, STEP_VEGETAL_DECORATION));
    let total: i32 = tree.count_weights.iter().map(|w| w.weight).sum();
    let mut roll = if total > 0 { rng.next_int_bounded(total) } else { 0 };
    let mut count = 0;
    for w in &tree.count_weights {
        if roll < w.weight {
            count = w.data;
            break;
        }
        roll -= w.weight;
    }
    for _ in 0..count.max(0) {
        let wx = chunk_x * 16 + rng.next_int_bounded(16);
        let wz = chunk_z * 16 + rng.next_int_bounded(16);
        place_tree(sections, &mut rng, wx, wz, tree);
    }
    entities
}

/// Serialize block entities into Anvil `block_entities` list tag. `Tag::List`
/// entries are compounds with id/x/y/z plus the template's own data.
pub fn block_entities_nbt(entities: &[BlockEntity]) -> Tag {
    Tag::List(entities.iter().map(|e| Tag::Compound(e.to_nbt())).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worldgen::{WorldSection, SECTION_COUNT};

    fn stone_sections() -> Vec<WorldSection> {
        (0..SECTION_COUNT)
            .map(|i| {
                let mut s = WorldSection::empty((i as i32 + MIN_Y / 16) as i8);
                for lz in 0..16 {
                    for lx in 0..16 {
                        for ly in 0..16 {
                            s.set(lx, ly, lz, STONE);
                        }
                    }
                }
                s
            })
            .collect()
    }

    fn netherrack_nether_sections() -> Vec<WorldSection> {
        let netherrack = block_id("netherrack").unwrap();
        (0..16)
            .map(|i| {
                let mut s = WorldSection::empty(i as i8);
                for z in 0..16 {
                    for x in 0..16 {
                        for y in 0..16 {
                            s.set(x, y, z, netherrack);
                        }
                    }
                }
                s
            })
            .collect()
    }

    fn nether_chunk_block(sections: &[WorldSection], chunk_x: i32, chunk_z: i32, x: i32, y: i32, z: i32) -> u32 {
        assert!((0..16).contains(&(x - chunk_x * 16)));
        assert!((0..16).contains(&(z - chunk_z * 16)));
        sections[y as usize / 16].get((x - chunk_x * 16) as usize, y as usize % 16, (z - chunk_z * 16) as usize)
    }

    #[test]
    fn native_worldgen_random_matches_decoration_and_attempt_fixtures() {
        // Values were captured from the pinned Native WorldgenRandom wrapper,
        // not directly from its wrapped XoroshiroRandomSource.
        let fixtures = [
            (
                -987_654_321i64, 10, -10, -7_082_119_761_046_385_649i64,
                [(162, 11, -159, 4_600_151_038_568_680_364u64),
                 (165, 34, -150, 4_601_749_096_899_935_514u64)],
            ),
            (
                42i64, -1, 1, -8_655_074_068_013_443_926i64,
                [(-13, 21, 21, 4_600_800_440_629_337_454u64),
                 (-10, 37, 25, 4_602_843_688_448_339_690u64)],
            ),
            (
                -987_654_321i64, 9, -10, -518_005_961_347_761_761i64,
                [(159, 16, -146, 4_604_033_837_847_006_241u64),
                 (145, 15, -148, 4_606_036_043_865_024_225u64)],
            ),
        ];

        for (seed, chunk_x, chunk_z, expected_decoration, attempts) in fixtures {
            let block_x = chunk_x * 16;
            let block_z = chunk_z * 16;
            let decoration = native_worldgen_decoration_seed(seed, block_x, block_z);
            assert_eq!(decoration, expected_decoration,
                "Native setDecorationSeed for seed {seed}, chunk ({chunk_x},{chunk_z})");
            let mut rng = NativeWorldgenRandom::new(feature_seed(
                decoration, NETHER_ORE_GRAVEL_FEATURE_INDEX, NETHER_ORE_GRAVEL_STEP,
            ));
            for (attempt_index, (expected_x, expected_y, expected_z, expected_first_radius))
                in attempts.into_iter().enumerate()
            {
                let x = block_x + rng.next_int_bounded(16);
                let z = block_z + rng.next_int_bounded(16);
                let y = 5 + rng.next_int_bounded(37);
                assert_eq!((x, y, z), (expected_x, expected_y, expected_z),
                    "Native placed attempt {attempt_index} for seed {seed}, chunk ({chunk_x},{chunk_z})");

                // OreFeature consumes the angle and both vertical offsets
                // before sampling the first of its 33 sphere radii.
                let _angle = rng.next_float() * std::f32::consts::PI;
                let _y0 = rng.next_int_bounded(3) - 2;
                let _y1 = rng.next_int_bounded(3) - 2;
                assert_eq!(rng.next_double().to_bits(), expected_first_radius,
                    "Native first sphere-radius draw for attempt {attempt_index}, seed {seed}");
                for _ in 1..33 {
                    let _ = rng.next_double();
                }
            }
        }
    }

    #[test]
    fn native_nether_gravel_feature_matches_two_seed_geometry_and_clips_to_output_chunk() {
        let gravel = block_id("gravel").unwrap();
        let netherrack = block_id("netherrack").unwrap();
        let mut sections = netherrack_nether_sections();
        let mut biome_checks = 0;
        let changed = apply_nether_ore_gravel_halo(
            &mut sections, 10, -10, -987_654_321,
            |_, _, _| { biome_checks += 1; Ok(true) },
            |_, _| Ok(256),
        ).unwrap();
        assert_eq!(biome_checks, 18, "3x3 sources each have two placed attempts");
        assert!(changed > 0);
        for (x, y) in [(160, 33), (160, 34), (164, 32), (164, 33), (164, 34), (164, 35)] {
            assert_eq!(nether_chunk_block(&sections, 10, -10, x, y, -152), gravel,
                "Native seed -987654321 candidate at ({x},{y},-152)");
        }
        for (x, y) in [(160, 32), (164, 31)] {
            assert_eq!(nether_chunk_block(&sections, 10, -10, x, y, -152), netherrack,
                "Native seed -987654321 non-candidate at ({x},{y},-152)");
        }
        assert!(sections.iter().flat_map(|s| s.blocks.iter()).all(|id| *id == netherrack || *id == gravel),
            "halo placement may change only destination-chunk netherrack to gravel");

        let mut negative_chunk = netherrack_nether_sections();
        let mut biome_checks = 0;
        apply_nether_ore_gravel_halo(
            &mut negative_chunk, -1, 1, 42,
            |_, _, _| { biome_checks += 1; Ok(true) },
            |_, _| Ok(256),
        ).unwrap();
        assert_eq!(biome_checks, 18);
        assert_eq!(nether_chunk_block(&negative_chunk, -1, 1, -11, 19, 18), gravel,
            "Native seed 42 source (-1,1) attempt-1 candidate");
    }

    #[test]
    fn nether_gold_and_quartz_use_biome_filtered_halo_and_netherrack_targets() {
        let netherrack = block_id("netherrack").unwrap();
        let gold = block_id("nether_gold_ore").unwrap();
        let quartz = block_id("nether_quartz_ore").unwrap();
        for deltas in [false, true] {
            let mut sections = netherrack_nether_sections();
            let mut checks = 0;
            let placed = apply_nether_ores(&mut sections, -1, 1, 42, deltas,
                |_, _, _| { checks += 1; Ok(true) }, |_, _| Ok(128)).unwrap();
            assert_eq!(checks, 9 * if deltas { 52 } else { 26 });
            assert!(placed > 0);
            assert!(sections.iter().flat_map(|s| &s.blocks).any(|id| *id == gold));
            assert!(sections.iter().flat_map(|s| &s.blocks).any(|id| *id == quartz));
            assert!(sections.iter().flat_map(|s| &s.blocks).all(|id| [netherrack, gold, quartz].contains(id)));
            let mut rejected = netherrack_nether_sections();
            assert_eq!(apply_nether_ores(&mut rejected, -1, 1, 42, deltas,
                |_, _, _| Ok(false), |_, _| panic!("rejected biome must not query height")).unwrap(), 0);
            assert!(rejected.iter().flat_map(|s| &s.blocks).all(|id| *id == netherrack));
        }
    }

    #[test]
    fn native_ancient_debris_candidates_and_air_exposure_match_pinned_probe() {
        let debris = block_id("ancient_debris").unwrap();
        let netherrack = block_id("netherrack").unwrap();
        // Native WorldgenRandom seed 42, source chunk (0,0), feature 21:
        // origin (11,17,11), candidates (11,17,11) and (10,17,11).
        let mut sections = netherrack_nether_sections();
        let changed = apply_nether_ancient_debris(&mut sections, 0, 0, 42,
            |x, y, z| Ok((x, y, z) == (11, 17, 11)), |_, _, _| Ok(false)).unwrap();
        assert_eq!(changed, 2);
        assert_eq!(nether_chunk_block(&sections, 0, 0, 11, 17, 11), debris);
        assert_eq!(nether_chunk_block(&sections, 0, 0, 10, 17, 11), debris);
        let mut exposed = netherrack_nether_sections();
        exposed[1].set(11, 2, 11, AIR);
        let changed = apply_nether_ancient_debris(&mut exposed, 0, 0, 42,
            |x, y, z| Ok((x, y, z) == (11, 17, 11)), |_, _, _| Ok(false)).unwrap();
        assert_eq!(changed, 1);
        assert_eq!(nether_chunk_block(&exposed, 0, 0, 11, 17, 11), netherrack);
        assert_eq!(nether_chunk_block(&exposed, 0, 0, 10, 17, 11), debris);
    }

    #[test]
    fn ancient_debris_checks_air_across_chunk_boundaries() {
        let debris = block_id("ancient_debris").unwrap();
        let netherrack = block_id("netherrack").unwrap();
        // Native seed 25, source chunk (-1,0), small feature crosses x=0.
        let mut sections = netherrack_nether_sections();
        apply_nether_ancient_debris(&mut sections, 0, 0, 25,
            |x, y, z| Ok((x, y, z) == (-1, 43, 4)), |_, _, _| Ok(false)).unwrap();
        assert_eq!(nether_chunk_block(&sections, 0, 0, 0, 44, 4), debris);
        let mut exposed = netherrack_nether_sections();
        apply_nether_ancient_debris(&mut exposed, 0, 0, 25,
            |x, y, z| Ok((x, y, z) == (-1, 43, 4)),
            |x, y, z| Ok((x, y, z) == (-1, 44, 4))).unwrap();
        assert_eq!(nether_chunk_block(&exposed, 0, 0, 0, 44, 4), netherrack);
    }

    #[test]
    fn native_nether_gravel_feature_biome_filter_and_target_block_are_strict() {
        let gravel = block_id("gravel").unwrap();
        let mut sections = netherrack_nether_sections();
        let mut biome_checks = 0;
        let changed = apply_nether_ore_gravel_halo(
            &mut sections, 10, -10, -987_654_321,
            |_, _, _| { biome_checks += 1; Ok(false) },
            |_, _| unreachable!("biome rejection must skip Native height checks"),
        ).unwrap();
        assert_eq!(biome_checks, 18);
        assert_eq!(changed, 0);
        assert!(!sections.iter().flat_map(|s| s.blocks.iter()).any(|id| *id == gravel));

        let stone = block_id("stone").unwrap();
        let mut non_netherrack: Vec<_> = (0..16).map(|i| {
            let mut s = WorldSection::empty(i as i8);
            for z in 0..16 { for x in 0..16 { for y in 0..16 { s.set(x, y, z, stone); } } }
            s
        }).collect();
        let changed = apply_nether_ore_gravel_halo(
            &mut non_netherrack, 10, -10, -987_654_321, |_, _, _| Ok(true),
            |_, _| Ok(256),
        ).unwrap();
        assert_eq!(changed, 0);
        assert!(non_netherrack.iter().flat_map(|s| s.blocks.iter()).all(|id| *id == stone));
    }

    #[test]
    fn native_ore_height_preflight_preserves_skip_rng_boundary() {
        let mut calls = 0;
        assert!(!nether_gravel_height_preflight(100, 20, -100, &mut |x, z| {
            calls += 1;
            assert!((92..=108).contains(&x));
            assert!((-108..=-92).contains(&z));
            Ok(14)
        }).unwrap());
        assert_eq!(calls, 17 * 17);

        let mut calls = 0;
        assert!(nether_gravel_height_preflight(100, 20, -100, &mut |_, _| {
            calls += 1;
            Ok(15)
        }).unwrap());
        assert_eq!(calls, 1, "Native returns on the first column that passes y-5");
    }

    #[test]
    fn native_nether_gravel_halo_crosses_chunk_edges_without_wrapping_neighbor_writes() {
        let gravel = block_id("gravel").unwrap();
        let netherrack = block_id("netherrack").unwrap();
        let mut east = netherrack_nether_sections();
        apply_nether_ore_gravel_halo(
            &mut east, 10, -10, -987_654_321,
            |x, y, z| Ok((x, y, z) == (159, 16, -146)),
            |_, _| Ok(256),
        ).unwrap();
        assert_eq!(nether_chunk_block(&east, 10, -10, 160, 16, -146), gravel,
            "source chunk (9,-10) attempt reaches the east edge of chunk (10,-10)");

        // Source z=31 and destination z=32 straddle an Anvil region boundary.
        let mut across_region = netherrack_nether_sections();
        apply_nether_ore_gravel_halo(
            &mut across_region, 0, 32, 42,
            |x, y, z| Ok((x, y, z) == (6, 14, 509)),
            |_, _| Ok(256),
        ).unwrap();
        assert_eq!(nether_chunk_block(&across_region, 0, 32, 7, 13, 512), gravel,
            "source chunk (0,31) attempt reaches destination region chunk (0,32)");
        assert!(across_region.iter().flat_map(|s| s.blocks.iter()).all(|id| *id == netherrack || *id == gravel),
            "source halo writes only into the supplied destination chunk sections");
    }

    #[test]
    fn pack_and_template_come_from_the_real_jar() {
        let p = pack();
        assert_eq!(p.jar, "server-26.3.jar");
        assert_eq!(p.ores.len(), 14);
        assert_eq!(p.tree.count_weights, vec![
            TreeWeight { data: 0, weight: 19 },
            TreeWeight { data: 1, weight: 1 },
        ]);
        assert_eq!(p.tree.trunk_block, "oak_log");
        assert_eq!(p.tree.foliage_radius, 2);
        assert_eq!(p.structure.name, "igloo/bottom.nbt");
        assert_eq!(p.structure.nbt_bytes, 13_811);
        assert!(p.ores.iter().any(|o| o.name == "ore_coal_upper" && o.count == 30 && o.size == 17));
        assert!(p.ores.iter().any(|o| o.name == "ore_iron_middle" && o.height_type == "trapezoid"));
        let t = load_structure_template().expect("template must load");
        assert_eq!(t.size, (7, 6, 9));
        assert!(!t.palette.is_empty() && !t.blocks.is_empty());
        assert!(t.blocks.iter().any(|b| b.nbt.is_some()), "template must carry block entities");
        assert!(block_id("coal_ore").is_some() && block_id("deepslate_coal_ore").is_some());
    }

    #[test]
    fn decoration_and_feature_seeds_match_vanilla_formula() {
        // Pinned against work/feature_seed_reference.py (independent Python
        // mirror of upgradeSeedTo128bit + Xoroshiro.nextLong).
        assert_eq!(decoration_seed(42, 0, 0), 42);
        assert_eq!(decoration_seed(42, 1, 0), -4_695_948_378_737_616_587);
        assert_eq!(decoration_seed(42, -3, 7), -8_307_134_626_585_041_542);
        assert_eq!(decoration_seed(12345, 11, -5), -1_383_918_237_265_216_649);
        assert_eq!(feature_seed(1000, 3, 6), 61_003);
        assert_eq!(feature_seed(decoration_seed(42, 1, 0), 7, 9), -4_695_948_378_737_526_580);
    }

    #[test]
    fn trapezoid_and_uniform_height_sampling_are_in_range() {
        let mut uniform = OreRule {
            name: "u".into(), count: 1, min_y: 10, max_y: 20,
            height_type: "uniform".into(), plateau: 0, size: 4,
            discard_chance: 0.0, block: "coal_ore".into(), deepslate_block: "deepslate_coal_ore".into(),
        };
        let mut rng = Xoroshiro128PlusPlus::new(7);
        for _ in 0..100 {
            let y = sample_height(&uniform, &mut rng);
            assert!((10..=20).contains(&y), "uniform y={y}");
        }
        uniform.height_type = "trapezoid".into();
        for _ in 0..100 {
            let y = sample_height(&uniform, &mut rng);
            assert!((10..=20).contains(&y), "trapezoid y={y}");
        }
    }

    #[test]
    fn ore_vein_replaces_only_stone_and_is_deterministic() {
        let rule = pack().ores.iter().find(|o| o.name == "ore_coal_upper").unwrap();
        let mut a = stone_sections();
        let mut b = stone_sections();
        let mut r1 = Xoroshiro128PlusPlus::new(999);
        let mut r2 = Xoroshiro128PlusPlus::new(999);
        let n1 = place_ore_vein(&mut a, &mut r1, 8, 100, 8, rule);
        let n2 = place_ore_vein(&mut b, &mut r2, 8, 100, 8, rule);
        assert_eq!(n1, n2);
        assert!(n1 > 0, "vein must place blocks");
        assert_eq!(a[0].blocks, b[0].blocks);
        let ore = block_id("coal_ore").unwrap();
        let count = a.iter().flat_map(|s| s.blocks.iter()).filter(|id| **id == ore).count();
        assert_eq!(count, n1);
        // Air / deepslate / other states are never overwritten by this rule.
        assert!(a[0].blocks.contains(&STONE));
    }

    #[test]
    fn structure_pass_yields_block_entities() {
        let mut sections = stone_sections();
        assert!(place_structure(&mut sections, 42, 0, 0).is_empty(),
            "non-candidate chunks must not place a structure");
        let (chunk_x, chunk_z) = igloo_candidate_chunk(42, 0, 0);
        let surface_section = ((319 - MIN_Y) / 16) as usize;
        let center_biome = WorldSection::biome_index(8, 15, 8);
        sections[surface_section].biomes[center_biome] =
            crate::biome_registry::id("forest");
        assert!(place_structure(&mut sections, 42, chunk_x, chunk_z).is_empty(),
            "non-tag biomes must reject the igloo");
        sections[surface_section].biomes[center_biome] =
            crate::biome_registry::id("snowy_plains");
        let entities = place_structure(&mut sections, 42, chunk_x, chunk_z);
        assert!(!entities.is_empty(), "igloo/bottom.nbt has block entities");
        let tag = block_entities_nbt(&entities);
        if let Tag::List(items) = tag {
            assert_eq!(items.len(), entities.len());
            if let Tag::Compound(first) = &items[0] {
                assert!(first.get_string("id").is_some());
                assert!(first.get("x").is_some() && first.get("y").is_some());
            } else {
                panic!("block entity must be a compound");
            }
        } else {
            panic!("block_entities must be a list");
        }
    }

    #[test]
    fn igloo_biome_tag_matches_the_26_3_members() {
        for name in ["snowy_taiga", "snowy_plains", "snowy_slopes"] {
            assert!(igloo_biome_allowed(crate::biome_registry::id(name)), "{name}");
        }
        for name in ["ice_spikes", "taiga", "snowy_beach", "forest"] {
            assert!(!igloo_biome_allowed(crate::biome_registry::id(name)), "{name}");
        }
    }

    #[test]
    fn igloo_structure_set_uses_seeded_linear_spread_and_negative_floor_division() {
        for seed in [0, 42, -1, 123_456_789] {
            for (source_x, source_z) in [(0, 0), (31, 31), (32, 32), (-1, -1), (-33, 18)] {
                let a = igloo_candidate_chunk(seed, source_x, source_z);
                let b = igloo_candidate_chunk(seed, source_x, source_z);
                assert_eq!(a, b);
                let gx = source_x.div_euclid(IGLOO_SPACING);
                let gz = source_z.div_euclid(IGLOO_SPACING);
                assert!((gx * IGLOO_SPACING..gx * IGLOO_SPACING + 24).contains(&a.0));
                assert!((gz * IGLOO_SPACING..gz * IGLOO_SPACING + 24).contains(&a.1));
            }
        }
        let candidate = igloo_candidate_chunk(42, 0, 0);
        assert!(candidate.0 >= 0 && candidate.1 >= 0);
        assert!(candidate.0 < 24 && candidate.1 < 24);
        assert_eq!(candidate, (1, 6), "pinned against work/igloo_spread_reference.py");
        assert_eq!(igloo_candidate_chunk(42, -1, -1), (-32, -10));
        assert_eq!(igloo_candidate_chunk(12345, 33, -2), (45, -10));
    }

    #[test]
    fn igloo_basement_roll_and_depth_match_26_3_random_order() {
        assert_eq!(igloo_piece_plan(42, 1, 6), (3, Some(12)));
        assert_eq!(igloo_piece_plan(0, 0, 0), (2, None));
        assert_eq!(igloo_basement_depth(1, 0, 0), Some(21));
        assert_eq!(igloo_basement_depth(12345, 13, 7), None);
    }

    #[test]
    fn igloo_template_assets_and_rotation_transform_are_present() {
        for piece in ["top", "middle", "bottom"] {
            let template = load_igloo_template(piece).expect("extracted Igloo template");
            assert!(!template.blocks.is_empty(), "{piece}");
        }
        assert_eq!(rotate_igloo_pos((3, 2, 5), 1, (3, 5, 5)), (3, 2, 5));
        assert_eq!(rotate_igloo_pos((4, 7, 5), 1, (3, 5, 5)), (3, 7, 6));
        assert_eq!(rotate_igloo_pos((4, 7, 5), 2, (3, 5, 5)), (2, 7, 5));
        assert_eq!(rotate_igloo_pos((4, 7, 5), 3, (3, 5, 5)), (3, 7, 4));
    }

    #[test]
    fn igloo_chest_data_marker_sets_loot_table_and_clears_marker() {
        let mut sections = stone_sections();
        let chest = block_id("chest").unwrap();
        set_block(&mut sections, 5, 70, 5, chest);
        let mut data = Compound::new();
        data.put_string("id", "minecraft:chest");
        let mut entities = vec![BlockEntity {
            x: 5,
            y: 70,
            z: 5,
            id: "minecraft:chest".into(),
            data,
        }];
        process_igloo_data_marker(&mut sections, &mut entities, (5, 71, 5), "chest");
        assert_eq!(get_block(&sections, 5, 71, 5), AIR);
        assert_eq!(get_block(&sections, 5, 70, 5), chest);
        assert_eq!(entities.len(), 1);
        assert_eq!(entities[0].data.get_string("LootTable"), Some("minecraft:chests/igloo_chest"));
        assert_eq!(entities[0].data.get("LootTableSeed"), Some(&Tag::Long(0)));
    }

    #[test]
    fn passes_are_deterministic_and_seed_sensitive() {
        let mut a = stone_sections();
        let mut b = stone_sections();
        let mut c = stone_sections();
        let ea = apply_passes(&mut a, 0, 0, 42);
        let eb = apply_passes(&mut b, 0, 0, 42);
        let ec = apply_passes(&mut c, 0, 0, 43);
        assert_eq!(ea, eb);
        assert_eq!(a[8].blocks, b[8].blocks);
        assert_ne!(a[8].blocks, c[8].blocks);
        assert_eq!(ea.len(), eb.len());
    }
}

