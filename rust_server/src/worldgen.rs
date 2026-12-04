//! L6 runtime: the minimal playable world-generation pipeline.
//!
//! This module connects the L3 pure functions (noise / density / terrain
//! rules) to the L3/L5 serializers (`chunk_nbt` / `chunk_packet`), producing a
//! real in-memory 16×384×16 chunk that can be written to Anvil NBT **and**
//! sent as a `level_chunk_with_light` packet.
//!
//! Evidence (work/FINDINGS_LEDGER.md E39, decompiled server-26.3.jar):
//!  - `NoiseBasedChunkGenerator.buildTerrain` (L344-410) = `doFill` →
//!    `buildSurface` → `generateCarvers`. `doFill` (L438-485) walks
//!    z→x→y(top-down), queries `finalDensity`, then
//!    `Aquifer.computeSubstance`; a null substance becomes the settings'
//!    default block (`minecraft:stone`).
//!  - `Aquifer.createDisabled` (L118-133) / `NoiseBasedAquifer` (L257-262):
//!    `density > 0` → solid, `density <= 0` → `FluidPicker...at(blockY)`.
//!    `NoiseBasedChunkGenerator.createFluidPicker` (L84-98): lava status
//!    (-54, lava), sea status (63, water); `FluidStatus.at` (L604-606)
//!    = `blockY < fluidLevel ? fluidType : air`.
//!  - `data/minecraft/worldgen/noise_settings/overworld.json`: minY -64,
//!    height 384, sea_level 63, default_block stone, default_fluid water,
//!    noise_router.final_density = "minecraft:overworld/final_density".
//!  - `data/minecraft/worldgen/density_function/overworld/depth.json`:
//!    gradient y -64→320 with values 1.5→-1.5 (factor -3/384 = -0.0078125).
//!    `overworld/offset.json` starts with the constant **-0.50375**.
//!    `overworld/temperature.json`: noise xz_scale 0.25, y_scale 0.
//!    `overworld/base_3d_noise.json`: xz_scale 0.25, y_scale 0.125.
//!  - `data/minecraft/worldgen/material_rule/overworld.json` sequence:
//!    bedrock_floor → ore veins → above_preliminary_surface → surface →
//!    underground. `bedrock_floor.json`: bottom..bottom+5 → bedrock;
//!    `overworld/underground.json`: y<=0..8 gradient → deepslate;
//!    `overworld/biome_surface/default.json`: not underwater → grass_block,
//!    otherwise dirt.
//!  - `Heightmap` (levelgen/Heightmap.java L47-93, L120-170): 6 types,
//!    ids 0..5, `sendToClient()` = Usage.CLIENT → WORLD_SURFACE(1),
//!    MOTION_BLOCKING(4), MOTION_BLOCKING_NO_LEAVES(5). Storage is
//!    `SimpleBitStorage(ceillog2(384+1)=9, 256)`; value = height − minY;
//!    index = x + z*16. `SimpleBitStorage` cell layout → 37 longs.
//!  - `ClientboundLevelChunkPacketData` (L27-58): [heightmaps map]
//!    [varint len + section buffer] [varint block-entity count]; the packet
//!    is wrapped by `ClientboundLevelChunkWithLightPacket` = [x:i32][z:i32]
//!    [chunkData][lightData], clientbound id 42 (GamePacketTypes.java).
//!
//! **Default terrain source (T2 / E42)**: `generate_chunk` now evaluates the
//! complete 26.3 `final_density` DAG through
//! `density_dag::DagWorld::sample_volume_router` (E41's structural
//! `DensitySampler.sampleVolume` port). One volume call collapses the whole
//! 16×384×16 grid to a few thousand cell corners; the result feeds the same
//! `doFill` → `buildSurface` placement passes as before. Biome climate uses
//! the datapack's `overworld/temperature` on a 16×1×16 plane.
//!
//! The former bounded model (vanilla `depth` gradient + `offset` constant +
//! two Perlin octaves, cross-checked against a Python reference) is still
//! available as `generate_chunk_bounded` for regression comparison; it is no
//! longer what the server sends. Remaining bounded surfaces are the biome
//! *classification* (a compact climate lookup instead of the full biome
//! sampler), block entities / features, and the global biome registry id —
//! see `ACCEPTANCE_REPORT.md`. Changing the terrain source changed the chunk
//! bytes, so `test_client.py`'s SHA-256 pin was re-pinned in this round.

use crate::blocks_data::BLOCK_DATA;
use crate::chunk_nbt::{self, DataLayer, PaletteData};
use crate::nbt::Compound;
use crate::chunk_packet::{self, LightUpdateData, SectionPalette};
use crate::chunk_status::HeightmapType;
use crate::core::Xoroshiro128PlusPlus as RandomSource;
use crate::density::{BinaryOp, DensityFunction, GradientVariant};
use crate::noise::{NormalNoise, PerlinNoise};
use crate::protocol as p;
use crate::terrain::{heightmap_scan, is_solid_density, DimensionProfile};

// ---- Vanilla overworld geometry (dimension + noise_settings JSON) ----------

pub const MIN_Y: i32 = -64;
pub const HEIGHT: i32 = 384;
pub const MAX_Y: i32 = MIN_Y + HEIGHT; // 320, exclusive
pub const SECTION_COUNT: usize = 24;
pub const SEA_LEVEL: i32 = 63;
pub const LAVA_LEVEL: i32 = -54;

// ---- Vanilla density constants (density_function/overworld/*.json) --------

pub const DEPTH_FROM_Y: i32 = -64;
pub const DEPTH_FROM_VALUE: f64 = 1.5;
pub const DEPTH_TO_Y: i32 = 320;
pub const DEPTH_TO_VALUE: f64 = -1.5;
pub const DEPTH_FACTOR: f64 = -3.0 / 384.0; // -0.0078125
pub const OFFSET_CONST: f64 = -0.50375;
pub const SURFACE_XZ_SCALE: f64 = 0.25;
pub const SURFACE_AMPLITUDE: f64 = 0.25;
pub const DETAIL_Y_SCALE: f64 = 0.125;
pub const DETAIL_AMPLITUDE: f64 = 0.1;

// ---- Vanilla block registry ids (blocks_data.rs, registration order) ------

pub const AIR: u32 = 0;
pub const STONE: u32 = 1;
pub const GRASS_BLOCK: u32 = 8;
pub const DIRT: u32 = 9;
pub const BEDROCK: u32 = 36;
pub const WATER: u32 = 37;
pub const LAVA: u32 = 38;
pub const SAND: u32 = 39;
pub const DEEPSLATE: u32 = 1241;

// Compact biome palette. Full biome registry sync (configuration 0x07)
// remains the documented datapack boundary; ids here are local palette ids.
pub const BIOME_PLAINS: u32 = 0;
pub const BIOME_FOREST: u32 = 1;
pub const BIOME_DESERT: u32 = 2;
pub const BIOME_SNOWY_PLAINS: u32 = 3;
pub const BIOME_OCEAN: u32 = 4;
pub const BIOME_WINDSWEPT_HILLS: u32 = 5;

pub const BIOME_NAMES: [&str; 6] = [
    "minecraft:plains",
    "minecraft:forest",
    "minecraft:desert",
    "minecraft:snowy_plains",
    "minecraft:ocean",
    "minecraft:windswept_hills",
];

/// Game-phase packet ids (GamePacketTypes.java declaration order; see
/// game_packets_data.rs). `chunk_batch_start` is a unit packet.
pub const ID_CHUNK_BATCH_FINISHED: u32 = crate::game_packets_data::CB_CHUNK_BATCH_FINISHED;
pub const ID_CHUNK_BATCH_START: u32 = crate::game_packets_data::CB_CHUNK_BATCH_START;
pub const ID_LEVEL_CHUNK_WITH_LIGHT: u32 = crate::game_packets_data::CB_LEVEL_CHUNK_WITH_LIGHT;

pub fn is_solid(id: u32) -> bool {
    id != AIR && id != WATER && id != LAVA
}

pub fn is_fluid(id: u32) -> bool {
    id == WATER || id == LAVA
}

pub fn block_name(id: u32) -> String {
    format!("minecraft:{}", BLOCK_DATA.get(id as usize).map(|e| e.0).unwrap_or("air"))
}

/// Inverse of `block_name` (E65): `minecraft:<name>` → `BLOCK_DATA` index, which
/// is exactly the id the wire/`WorldSection` uses. Unknown names (states we do
/// not model, e.g. `minecraft:oak_stairs[facing=east]`) fall back to air so a
/// region file written by another implementation still loads.
pub fn block_id(name: &str) -> Option<u32> {
    let bare = name.strip_prefix("minecraft:").unwrap_or(name);
    let bare = bare.split('[').next().unwrap_or(bare);
    BLOCK_DATA.iter().position(|e| e.0 == bare).map(|i| i as u32)
}

// ---- Density model ---------------------------------------------------------

/// Terrain density evaluator. Holds pre-built Perlin samplers so a chunk
/// (98 304 samples) does not rebuild the 256-entry permutation table per
/// sample — the L3 `NormalNoise::get` holder rebuilds it on every call.
#[derive(Debug, Clone)]
pub struct DensityModel {
    pub seed: u64,
    surface: PerlinNoise,
    detail: PerlinNoise,
    temperature: PerlinNoise,
}

impl DensityModel {
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            surface: PerlinNoise::new(&mut RandomSource::new(seed as i64)),
            detail: PerlinNoise::new(&mut RandomSource::new(seed.wrapping_add(1) as i64)),
            temperature: PerlinNoise::new(&mut RandomSource::new(seed.wrapping_add(2) as i64)),
        }
    }

    /// `overworld/depth.json` gradient ramp (DensityFunction.Gradient).
    pub fn depth(y: i32) -> f64 {
        DEPTH_FROM_VALUE + (y - DEPTH_FROM_Y) as f64 * DEPTH_FACTOR
    }

    pub fn surface_sample(&self, x: i32, z: i32) -> f64 {
        self.surface.get(x as f64 * SURFACE_XZ_SCALE, 0.0, z as f64 * SURFACE_XZ_SCALE) as f64
    }

    pub fn detail_sample(&self, x: i32, y: i32, z: i32) -> f64 {
        self.detail.get(
            x as f64 * SURFACE_XZ_SCALE,
            y as f64 * DETAIL_Y_SCALE,
            z as f64 * SURFACE_XZ_SCALE,
        ) as f64
    }

    /// Final density = depth + offset + surface octave + detail octave.
    pub fn density_with_surface(&self, x: i32, y: i32, z: i32, surface_sample: f64) -> f64 {
        Self::depth(y) + OFFSET_CONST
            + surface_sample * SURFACE_AMPLITUDE
            + self.detail_sample(x, y, z) * DETAIL_AMPLITUDE
    }

    pub fn density(&self, x: i32, y: i32, z: i32) -> f64 {
        self.density_with_surface(x, y, z, self.surface_sample(x, z))
    }

    /// Vanilla climate noise (`overworld/temperature.json`).
    pub fn temperature(&self, x: i32, z: i32) -> f64 {
        self.temperature.get(x as f64 * SURFACE_XZ_SCALE, 0.0, z as f64 * SURFACE_XZ_SCALE) as f64
    }

    /// The same model expressed with **L3 `density.rs` pure operators**.
    /// Used by tests to prove the fast evaluator did not re-invent the math.
    pub fn specification_tree(&self) -> DensityFunction {
        let c = |v: f64| Box::new(DensityFunction::Constant(v as f32));
        let gradient = Box::new(DensityFunction::Gradient {
            axis: 1,
            from_coordinate: DEPTH_FROM_Y,
            from_value: DEPTH_FROM_VALUE as f32,
            coordinate_factor: DEPTH_FACTOR as f32,
            variant: GradientVariant::Plain,
        });
        let surface = Box::new(DensityFunction::Noise {
            noise: NormalNoise::perlin(self.seed),
            xz_scale: SURFACE_XZ_SCALE,
            y_scale: 0.0,
        });
        let detail = Box::new(DensityFunction::Noise {
            noise: NormalNoise::perlin(self.seed.wrapping_add(1)),
            xz_scale: SURFACE_XZ_SCALE,
            y_scale: DETAIL_Y_SCALE,
        });
        let surface_term = Box::new(DensityFunction::Binary(BinaryOp::Mul, surface, c(SURFACE_AMPLITUDE)));
        let detail_term = Box::new(DensityFunction::Binary(BinaryOp::Mul, detail, c(DETAIL_AMPLITUDE)));
        let base = Box::new(DensityFunction::Binary(BinaryOp::Add, gradient, c(OFFSET_CONST)));
        let noise = Box::new(DensityFunction::Binary(BinaryOp::Add, surface_term, detail_term));
        DensityFunction::Binary(BinaryOp::Add, base, noise)
    }
}

/// `RandomState.getOrCreateRandomFactory(name)` for the overworld's XOROSHIRO
/// random source. Its useLegacyRandomSource flag is false.
fn material_rule_random_factory(seed: i64, name: &str) -> (i64, i64) {
    let mut random_state_factory = crate::core::Xoroshiro128PlusPlus::new(seed);
    let (root_lo, root_hi) = random_state_factory.fork_positional();
    let mut named_factory = crate::core::Xoroshiro128PlusPlus::from_hash_of(name, root_lo, root_hi);
    named_factory.fork_positional()
}

/// `RandomState.getOrCreateRandomFactory` for a `legacy_random_source` noise
/// settings entry. Native constructs the root legacy positional factory, uses
/// `fromHashOf(identifier.toString())`, then forks positional again.
fn legacy_material_rule_random_factory(seed: i64, name: &str) -> i64 {
    let mut root = crate::core::LegacyRandom::new(seed);
    let root_positional_seed = root.next_long();
    let java_hash = name.encode_utf16().fold(0i32, |hash, unit| {
        hash.wrapping_mul(31).wrapping_add(unit as i32)
    });
    let mut named = crate::core::LegacyRandom::new(
        root_positional_seed ^ i64::from(java_hash),
    );
    named.next_long()
}

/// `Mth.getSeed(x,y,z)` used by XoroshiroPositionalRandomFactory.at.
fn positional_seed(x: i32, y: i32, z: i32) -> i64 {
    let seed = (x.wrapping_mul(3_129_871) as i64)
        ^ (z as i64).wrapping_mul(116_129_781)
        ^ y as i64;
    seed.wrapping_mul(seed)
        .wrapping_mul(42_317_861)
        .wrapping_add(seed.wrapping_mul(11))
        >> 16
}

/// Vanilla `VerticalGradientCondition.compute`, shared by the deepslate and
/// bedrock material rules.
fn vanilla_vertical_gradient(
    seed_factory: (i64, i64),
    x: i32,
    y: i32,
    z: i32,
    true_at_and_below: i32,
    false_at_and_above: i32,
) -> bool {
    if y <= true_at_and_below {
        return true;
    }
    if y >= false_at_and_above {
        return false;
    }
    let progress = (y - true_at_and_below) as f64
        / (false_at_and_above - true_at_and_below) as f64;
    let probability = 1.0 - progress;
    let positional = positional_seed(x, y, z) ^ seed_factory.0;
    let mut random = crate::core::Xoroshiro128PlusPlus::from_seed_pair(positional, seed_factory.1);
    (random.next_float() as f64) < probability
}

/// Vanilla `verticalGradient("bedrock_floor", bottom, aboveBottom(5))`.
fn vanilla_bedrock_floor(seed_factory: (i64, i64), x: i32, y: i32, z: i32, bottom: i32) -> bool {
    vanilla_vertical_gradient(seed_factory, x, y, z, bottom, bottom + 5)
}

/// Native `VerticalGradientCondition.compute` for the legacy positional
/// factory selected by Nether noise_settings' `legacy_random_source=true`.
fn legacy_vertical_gradient(
    positional_factory_seed: i64,
    x: i32,
    y: i32,
    z: i32,
    true_at_and_below: i32,
    false_at_and_above: i32,
) -> bool {
    if y <= true_at_and_below { return true; }
    if y >= false_at_and_above { return false; }
    let progress = (y - true_at_and_below) as f64
        / (false_at_and_above - true_at_and_below) as f64;
    let probability = 1.0 - progress;
    let positional = positional_seed(x, y, z) ^ positional_factory_seed;
    let mut random = crate::core::LegacyRandom::new(positional);
    (random.next_float() as f64) < probability
}

#[derive(Debug, Clone, Copy)]
struct NetherMaterialContext {
    y: i32,
    surface_depth: i32,
    stone_depth_above: i32,
    stone_depth_below: i32,
    water_height: i32,
}

fn nether_column_material_contexts<F>(
    min_y: i32,
    top_y: i32,
    surface_depth: i32,
    mut block_at: F,
) -> Vec<NetherMaterialContext>
where
    F: FnMut(i32) -> u32,
{
    let mut contexts = Vec::new();
    let mut stone_depth_above = 0;
    let mut stone_floor_edge = i32::MAX;
    let mut water_height = i32::MIN;
    for y in (min_y..=top_y.saturating_add(1)).rev() {
        let block = block_at(y);
        if block == AIR {
            stone_depth_above = 0;
            water_height = i32::MIN;
            continue;
        }
        if is_fluid(block) {
            if water_height == i32::MIN {
                water_height = y + 1;
            }
            continue;
        }
        if stone_floor_edge >= y {
            let mut probe_y = y - 1;
            while probe_y >= min_y && is_solid(block_at(probe_y)) {
                probe_y -= 1;
            }
            stone_floor_edge = probe_y + 1;
        }
        stone_depth_above += 1;
        contexts.push(NetherMaterialContext {
            y,
            surface_depth,
            stone_depth_above,
            stone_depth_below: y - stone_floor_edge + 1,
            water_height,
        });
    }
    contexts
}

fn nether_wastes_material(
    context: NetherMaterialContext,
    soul_sand_noise: f32,
    gravel_noise: f32,
    soul_sand: u32,
    gravel: u32,
    netherrack: u32,
) -> Option<u32> {
    let y_with_stone_depth = context.y + context.stone_depth_above;
    let hole = context.surface_depth <= 0;
    if context.stone_depth_above <= 1 + context.surface_depth && soul_sand_noise >= -0.012 {
        // Native YCondition("above", absolute(n)) is inclusive: its bytecode
        // compares blockY + optional stoneDepthAbove >= resolvedAnchorY.
        return Some(if !hole && y_with_stone_depth >= 30 && y_with_stone_depth < 35 {
            soul_sand
        } else {
            netherrack
        });
    }
    if context.stone_depth_above <= 1
        && context.y >= 31
        && y_with_stone_depth < 35
        && gravel_noise >= -0.012
        && (context.y >= 32 || !hole)
    {
        return Some(gravel);
    }
    None
}

fn apply_nether_material_rules(
    sections: &mut [WorldSection],
    sampler: &crate::density_dag::NetherDensitySampler,
    chunk_x: i32,
    chunk_z: i32,
    noise_height: i32,
) -> Result<(), String> {
    let (Some(soul_sand), Some(gravel), Some(netherrack)) = (
        block_id("soul_sand"), block_id("gravel"), block_id("netherrack"),
    ) else {
        return Err("Native Nether Wastes material IDs are not registered".into());
    };
    let wastes_biome = crate::biome_registry::id("nether_wastes");
    let basalt_biome = crate::biome_registry::id("basalt_deltas");
    let valley_biome = crate::biome_registry::id("soul_sand_valley");
    let crimson_biome = crate::biome_registry::id("crimson_forest");
    let warped_biome = crate::biome_registry::id("warped_forest");
    let basalt = block_id("basalt").ok_or("missing basalt")?;
    let blackstone = block_id("blackstone").ok_or("missing blackstone")?;
    let soul_soil = block_id("soul_soil").ok_or("missing soul soil")?;
    let crimson_nylium = block_id("crimson_nylium").ok_or("missing crimson nylium")?;
    let warped_nylium = block_id("warped_nylium").ok_or("missing warped nylium")?;
    let nether_wart = block_id("nether_wart_block").ok_or("missing nether wart block")?;
    let warped_wart = block_id("warped_wart_block").ok_or("missing warped wart block")?;
    let surface_factory = legacy_material_rule_random_factory(sampler.seed(), "minecraft:surface");
    let min_y = sampler.min_y();
    let max_y = min_y + noise_height;
    for z in 0..16usize {
        for x in 0..16usize {
            let world_x = chunk_x * 16 + x as i32;
            let world_z = chunk_z * 16 + z as i32;
            let surface_noise = sampler.sample_material_noise("surface", world_x, 0, world_z)? as f64;
            let positional = positional_seed(world_x, 0, world_z) ^ surface_factory;
            let mut random = crate::core::LegacyRandom::new(positional);
            let surface_depth = (surface_noise * 2.75 + 3.0 + random.next_double() * 0.25) as i32;
            let block_at = |y: i32| {
                if y < min_y || y >= max_y { return AIR; }
                let relative_y = (y - min_y) as usize;
                sections[relative_y / 16].get(x, relative_y % 16, z)
            };
            let mut top_y = min_y - 1;
            for y in min_y..max_y {
                if block_at(y) != AIR { top_y = y; }
            }
            let contexts = nether_column_material_contexts(min_y, top_y, surface_depth, block_at);
            let mut noises = std::collections::HashMap::new();
            for context in contexts {
                let relative_y = (context.y - min_y) as usize;
                let section = &mut sections[relative_y / 16];
                let biome_index = WorldSection::biome_index(x, relative_y % 16, z);
                let biome = section.biomes[biome_index];
                let block = section.get(x, relative_y % 16, z);
                // Bedrock and the upper cap precede biome rules in the native sequence.
                if block == BEDROCK || context.y >= max_y - 1 - 5 { continue; }
                let mut noise = |name: &'static str| -> Result<f32, String> {
                    if let Some(value) = noises.get(name) { return Ok(*value); }
                    let value = sampler.sample_material_noise(name, world_x, 0, world_z)?;
                    noises.insert(name, value);
                    Ok(value)
                };
                let under_floor = context.stone_depth_above <= 1 + context.surface_depth;
                let under_ceiling = context.stone_depth_below <= 1 + context.surface_depth;
                let on_floor = context.stone_depth_above <= 1;
                let y_with_depth = context.y + context.stone_depth_above;
                let gravel_patch = || y_with_depth >= 30 && y_with_depth < 35;
                let result = if biome == basalt_biome && under_ceiling {
                    basalt
                } else if biome == valley_biome && under_ceiling {
                    if noise("nether_state_selector")? >= 0.0 { soul_sand } else { soul_soil }
                } else if (biome == basalt_biome || biome == valley_biome) && under_floor {
                    if gravel_patch() && noise("patch")? >= -0.012 { gravel }
                    else if biome == basalt_biome {
                        if noise("nether_state_selector")? >= 0.0 { basalt } else { blackstone }
                    } else if noise("nether_state_selector")? >= 0.0 { soul_sand } else { soul_soil }
                } else if on_floor && context.y < 32 && context.surface_depth <= 0 {
                    LAVA
                } else if on_floor && context.y >= 31 && (biome == crimson_biome || biome == warped_biome)
                    && noise("netherrack")? < 0.54 {
                    if biome == crimson_biome {
                        if noise("nether_wart")? >= 1.17 { nether_wart } else { crimson_nylium }
                    } else if noise("nether_wart")? >= 1.17 { warped_wart } else { warped_nylium }
                } else if biome == wastes_biome {
                    nether_wastes_material(context, noise("soul_sand_layer")?, noise("gravel_layer")?,
                        soul_sand, gravel, netherrack).unwrap_or(netherrack)
                } else {
                    netherrack
                };
                section.set(x, relative_y % 16, z, result);
            }
        }
    }
    Ok(())
}

/// Vanilla `verticalGradient("deepslate", absolute(0), absolute(8))`.
fn vanilla_deepslate_gradient(seed_factory: (i64, i64), x: i32, y: i32, z: i32) -> bool {
    vanilla_vertical_gradient(seed_factory, x, y, z, 0, 8)
}

fn classify_biome(temperature: f64, top_y: Option<i32>, underwater: bool, bottom: i32, sea_level: i32) -> u32 {
    let top = top_y.unwrap_or(bottom);
    if underwater || top < sea_level - 2 {
        BIOME_OCEAN
    } else if temperature > 0.45 {
        BIOME_DESERT
    } else if temperature < -0.45 {
        BIOME_SNOWY_PLAINS
    } else if top > 110 {
        BIOME_WINDSWEPT_HILLS
    } else if (0.0..0.3).contains(&temperature) {
        BIOME_FOREST
    } else {
        BIOME_PLAINS
    }
}

// ---- In-memory chunk -------------------------------------------------------

#[derive(Debug, Clone)]
pub struct WorldSection {
    pub y: i8,
    /// 4096 block registry ids, indexed `(y<<4|z)<<4|x`.
    pub blocks: Vec<u32>,
    /// Matching Native global block-state IDs; `block_of_state(state_ids[i])`
    /// must equal `blocks[i]`.
    pub state_ids: Vec<u32>,
    /// 64 biome palette ids, indexed `(yq<<2|zq)<<2|xq` (bitsPerAxis=2,
    /// one entry per 4×4×4 cell).
    pub biomes: Vec<u32>,
    pub block_light: DataLayer,
    pub sky_light: DataLayer,
}

impl WorldSection {
    pub fn empty(y: i8) -> Self {
        Self {
            y,
            blocks: vec![AIR; 4096],
            state_ids: vec![crate::block_states::state_of(AIR); 4096],
            biomes: vec![BIOME_PLAINS; 64],
            block_light: DataLayer::empty(),
            sky_light: DataLayer::empty(),
        }
    }

    #[inline]
    pub fn index(x: usize, y: usize, z: usize) -> usize {
        ((y << 4) | z) << 4 | x
    }

    #[inline]
    pub fn biome_index(x: usize, y: usize, z: usize) -> usize {
        (((y >> 2) << 2) | (z >> 2)) << 2 | (x >> 2)
    }

    pub fn get(&self, x: usize, y: usize, z: usize) -> u32 {
        self.blocks[Self::index(x, y, z)]
    }

    pub fn get_state(&self, x: usize, y: usize, z: usize) -> u32 {
        self.state_ids[Self::index(x, y, z)]
    }

    pub fn set(&mut self, x: usize, y: usize, z: usize, id: u32) {
        let i = Self::index(x, y, z);
        self.blocks[i] = id;
        self.state_ids[i] = crate::block_states::state_of(id);
    }

    /// Set a Native global state ID and the matching block registry ID.
    pub fn set_state(&mut self, x: usize, y: usize, z: usize, state_id: u32) -> Result<(), String> {
        let block_id = crate::block_states::block_of_state(state_id)
            .ok_or_else(|| format!("unknown Native block state id {state_id}"))?;
        let i = Self::index(x, y, z);
        self.blocks[i] = block_id;
        self.state_ids[i] = state_id;
        Ok(())
    }

    pub fn validate_state_ids(&self) -> Result<(), String> {
        if self.blocks.len() != 4096 || self.state_ids.len() != 4096 {
            return Err(format!("section Y={} must contain 4096 block/state cells", self.y));
        }
        for (cell, (&block, &state)) in self.blocks.iter().zip(&self.state_ids).enumerate() {
            if crate::block_states::block_of_state(state) != Some(block) {
                return Err(format!("section Y={} cell {cell} block {block} does not match state {state}", self.y));
            }
        }
        Ok(())
    }

    /// Native biome palette for the 64 4x4x4 cells in this section.
    fn biome_wire_palette(&self) -> SectionPalette {
        make_biome_wire_palette(&self.biomes)
    }

    /// Non-air block count and fluid count (`LevelChunkSection.write`).
    pub fn counts(&self) -> (u16, u16) {
        let mut non_empty = 0u16;
        let mut fluids = 0u16;
        for id in &self.blocks {
            if *id != AIR {
                non_empty += 1;
            }
            if is_fluid(*id) {
                fluids += 1;
            }
        }
        (non_empty, fluids)
    }
}

#[derive(Debug, Clone)]
pub struct WorldChunk {
    pub x: i32,
    pub z: i32,
    pub seed: u64,
    pub sections: Vec<WorldSection>,
    /// All six vanilla heightmaps, packed with SimpleBitStorage(9, 256).
    pub heightmaps: Vec<(HeightmapType, Vec<i64>)>,
    /// Block entities produced by the structure pass (E43). Persisted in
    /// Anvil NBT; the wire `ClientboundLevelChunkPacketData` still sends a
    /// zero-length block-entity array (documented boundary, acceptance A3).
    pub block_entities: Vec<crate::feature_placement::BlockEntity>,
    /// Native `PostProcessing` positions awaiting first-generation fluid update.
    pub generated_fluid_postprocess: Vec<(i32, i32, i32)>,
    /// Native chunk tick base and opaque lists. These records are preserved in
    /// chunk NBT but never copied into the project's sidecar tick queues.
    pub native_last_update: i64,
    /// Native inhabited-time counter retained by the Native dimension path.
    pub native_inhabited_time: i64,
    /// Validity flag for persisted block/sky light arrays. Block edits invalidate it.
    pub native_light_on: bool,
    pub native_block_ticks: Option<Vec<crate::nbt::Tag>>,
    pub native_fluid_ticks: Option<Vec<crate::nbt::Tag>>,
    /// Opaque Native structure starts/references retained across block edits.
    pub native_structures: Option<Compound>,
}

/// Build a full chunk at `(chunk_x, chunk_z)` with the given seed.
///
/// Pass 1 = `doFill` (density → stone / lava / water / air), pass 2 =
/// `buildSurface` (bedrock floor, deepslate, grass/dirt/sand top layers),
/// then biome containers, sky light and heightmaps.
/// Default terrain source: the **complete 26.3 `final_density` DAG**, sampled
/// in one volume pass (`density_dag::sample_volume_router`) instead of once per
/// block. Climate for biome classification comes from the datapack's
/// `overworld/temperature` on a single 16×1×16 plane (its `y_scale` is 0).
/// Material rules, aquifer, heightmaps and serializers are unchanged.
pub fn generate_chunk(chunk_x: i32, chunk_z: i32, seed: u64) -> WorldChunk {
    generate_chunk_with_profile(chunk_x, chunk_z, seed, DimensionProfile::OVERWORLD)
}

pub fn generate_chunk_with_profile(
    chunk_x: i32,
    chunk_z: i32,
    seed: u64,
    profile: DimensionProfile,
) -> WorldChunk {
    assert_eq!(profile, DimensionProfile::OVERWORLD, "only the Native overworld profile is executable");
    let vanilla = VanillaDensity::new(seed as i64).expect("density datapack must compile");
    let volume = crate::density_dag::DensityVolume::blocks(
        16, profile.height, 16, chunk_x * 16, profile.min_y, chunk_z * 16,
    ).expect("valid chunk volume");
    let densities = vanilla.world
        .sample_volume_router("final_density", &volume)
        .expect("final_density volume must evaluate");
    let climate_volume = crate::density_dag::DensityVolume::blocks(
        16, 1, 16, chunk_x * 16, 0, chunk_z * 16,
    ).expect("valid climate volume");
    let temperature_root = vanilla.world.root("overworld/temperature")
        .expect("overworld/temperature must be in the datapack");
    let temperatures: Vec<f64> = vanilla.world
        .sample_volume(temperature_root, &climate_volume)
        .expect("temperature volume must evaluate")
        .into_iter().map(f64::from).collect();
    let climate_grid = resolve_biomes(&vanilla, chunk_x, chunk_z, profile);
    let mut aquifer=crate::aquifer::NoiseBasedAquifer::for_volume(
        &vanilla.world,chunk_x,chunk_z,profile.sea_level,profile.min_y,profile.height,&volume,
    ).expect("aquifer inputs must evaluate");
    generate_chunk_from_densities(chunk_x, chunk_z, seed, profile, &densities, &temperatures, &climate_grid,Some(&mut aquifer))
}

/// Generate the Native 26.3 Nether noise-fill interval as an isolated chunk
/// producer. The dimension is 0..256, while its noise settings fill 0..128;
/// upper sections remain empty. Nether surface/material features and lighting
/// are deliberately not routed through the Overworld passes here.
pub fn generate_nether_chunk(chunk_x: i32, chunk_z: i32, seed: u64) -> WorldChunk {
    use crate::density_dag::{DensityVolume, NetherDensitySampler};

    let profile = DimensionProfile::THE_NETHER;
    let sampler = NetherDensitySampler::new(seed as i64).expect("Nether density settings must compile");
    assert_eq!(sampler.min_y(), DimensionProfile::NETHER_NOISE_MIN_Y);
    assert_eq!(sampler.height(), DimensionProfile::NETHER_NOISE_HEIGHT);
    assert_eq!(sampler.sea_level(), profile.sea_level);

    let min_x = chunk_x * 16;
    let min_z = chunk_z * 16;
    let noise_volume = DensityVolume::blocks(
        16, sampler.height(), 16, min_x, sampler.min_y(), min_z,
    ).expect("valid Nether noise volume");
    let densities = sampler.sample_volume("final_density", &noise_volume)
        .expect("Nether final_density volume must evaluate");
    let default_block = block_id(sampler.default_block().expect("Nether default block is pinned"))
        .expect("Nether default block must be registered");
    let default_fluid = block_id(sampler.default_fluid().expect("Nether default fluid is pinned"))
        .expect("Nether default fluid must be registered");
    let bedrock_floor_factory = legacy_material_rule_random_factory(seed as i64, "minecraft:bedrock_floor");
    let bedrock_roof_factory = legacy_material_rule_random_factory(seed as i64, "minecraft:bedrock_roof");
    // NoiseBasedChunkGenerator depth is min(level height 256, noise height 128),
    // so Native below_top(0) resolves to y=127 and below_top(5) to y=122.
    let noise_top_y = profile.min_y + sampler.height() - 1;

    let section_count = profile.sections() as usize;
    let mut sections: Vec<WorldSection> = (0..section_count)
        .map(|section_y| WorldSection::empty(section_y as i8))
        .collect();
    for z in 0..16 {
        for x in 0..16 {
            for yi in 0..sampler.height() {
                let density = densities[noise_volume.index_unchecked(x, yi, z)];
                let base_block = if crate::terrain::is_solid_density(density) {
                    default_block
                } else if sampler.min_y() + yi < sampler.sea_level() {
                    default_fluid
                } else {
                    AIR
                };
                let y = sampler.min_y() + yi;
                // Native material_rule/nether sequence starts with bedrock_floor,
                // then bedrock_roof. Defer the subsequent cap and biome rules.
                let block = if legacy_vertical_gradient(
                    bedrock_floor_factory, min_x + x, y, min_z + z,
                    profile.min_y, profile.min_y + 5,
                ) {
                    BEDROCK
                } else if !legacy_vertical_gradient(
                    bedrock_roof_factory, min_x + x, y, min_z + z,
                    noise_top_y - 5, noise_top_y,
                ) {
                    BEDROCK
                } else if y > noise_top_y - 5 && is_solid(base_block) {
                    // Native's shared below_top(5) guard follows bedrock_roof.
                    default_block
                } else {
                    base_block
                };
                let section = (y - profile.min_y) as usize / 16;
                sections[section].set(x as usize, (y as usize) % 16, z as usize, block);
            }
        }
    }

    // Native Nether preset contains five point climates. Its remaining four
    // climate roots are constants at zero, so temperature and vegetation are
    // sufficient to resolve the same seven-parameter distance calculation.
    let cells_y = profile.height / 4;
    let climate_volume = DensityVolume::new(4, cells_y, 4, min_x, profile.min_y, min_z, 4, 4, 4)
        .expect("valid Nether biome volume");
    let temperatures = sampler.sample_volume("temperature", &climate_volume)
        .expect("Nether temperature volume must evaluate");
    let humidities = sampler.sample_volume("vegetation", &climate_volume)
        .expect("Nether vegetation volume must evaluate");
    for zq in 0..4usize {
        for xq in 0..4usize {
            for yq in 0..cells_y as usize {
                let climate_index = yq + (xq + zq * 4) * cells_y as usize;
                let biome = resolve_nether_biome(temperatures[climate_index], humidities[climate_index]);
                let section_y = yq / 4;
                let local_yq = yq % 4;
                let biome_index = WorldSection::biome_index(xq * 4, local_yq * 4, zq * 4);
                sections[section_y].biomes[biome_index] = crate::biome_registry::id(biome);
            }
        }
    }

    apply_nether_material_rules(
        &mut sections, &sampler, chunk_x, chunk_z, sampler.height(),
    ).expect("pinned Nether Wastes material noises must evaluate");

    let mut ocean_floor_height_cache = std::collections::HashMap::new();
    let mut biome_cache = std::collections::HashMap::new();
    let mut biome_at = |x: i32, y: i32, z: i32| -> Result<&'static str, String> {
        let key = (x.div_euclid(4), y.div_euclid(4), z.div_euclid(4));
        if let Some(biome) = biome_cache.get(&key) { return Ok(*biome); }
        let biome = sample_nether_biome_at(&sampler, x, y, z)?;
        biome_cache.insert(key, biome);
        Ok(biome)
    };
    let mut height_at = |x, z| {
        if let Some(height) = ocean_floor_height_cache.get(&(x, z)) { return Ok(*height); }
        let height = sample_nether_ocean_floor_height(
            &sampler, x, z, bedrock_floor_factory, bedrock_roof_factory, noise_top_y,
        )?;
        ocean_floor_height_cache.insert((x, z), height);
        Ok(height)
    };
    crate::feature_placement::apply_nether_ores(
        &mut sections, chunk_x, chunk_z, seed as i64, true,
        |x, y, z| Ok(biome_at(x, y, z)? == "basalt_deltas"), &mut height_at,
    ).expect("pinned Nether delta ore features must evaluate");
    crate::feature_placement::apply_nether_ore_gravel_halo(
        &mut sections, chunk_x, chunk_z, seed as i64,
        |x, y, z| Ok(nether_ore_gravel_biome_allowed(biome_at(x, y, z)?)), &mut height_at,
    ).expect("pinned Nether gravel feature must evaluate");
    crate::feature_placement::apply_nether_ores(
        &mut sections, chunk_x, chunk_z, seed as i64, false,
        |x, y, z| Ok(matches!(biome_at(x, y, z)?, "nether_wastes" | "soul_sand_valley" | "crimson_forest" | "warped_forest")),
        &mut height_at,
    ).expect("pinned Nether ore features must evaluate");
    crate::feature_placement::apply_nether_ancient_debris(
        &mut sections, chunk_x, chunk_z, seed as i64,
        |x, y, z| Ok(matches!(biome_at(x, y, z)?, "nether_wastes" | "soul_sand_valley" | "crimson_forest" | "warped_forest" | "basalt_deltas")),
        |x, y, z| {
            if !(0..128).contains(&y) { return Ok(true); }
            if y < sampler.sea_level() { return Ok(false); }
            if !legacy_vertical_gradient(bedrock_roof_factory, x, y, z, noise_top_y - 5, noise_top_y) {
                return Ok(false);
            }
            Ok(!crate::terrain::is_solid_density(sampler.sample_final_density(x, y, z)?))
        },
    ).expect("pinned Nether ancient debris features must evaluate");

    let heightmaps = compute_heightmaps_for_min_y(
        &sections, profile.min_y, &std::collections::HashMap::new(),
    );
    WorldChunk {
        x: chunk_x,
        z: chunk_z,
        seed,
        sections,
        heightmaps,
        block_entities: Vec::new(),
        generated_fluid_postprocess: Vec::new(),
        native_last_update: 0,
        native_inhabited_time: 0,
        native_light_on: false,
        native_block_ticks: Some(Vec::new()),
        native_fluid_ticks: Some(Vec::new()),
        native_structures: None,
    }
}

/// Generate the End's 0..128 noise fill within its 0..256 dimension.
/// End spikes, outer-island features and entity generation are separate stages.
pub fn generate_end_chunk(chunk_x: i32, chunk_z: i32, seed: u64) -> WorldChunk {
    use crate::density_dag::{DagWorld, DensityVolume};
    let profile = DimensionProfile::THE_END;
    let sampler = DagWorld::new_end(seed as i64).expect("End density settings must compile");
    let min_x = chunk_x.checked_mul(16).expect("End chunk x overflow");
    let min_z = chunk_z.checked_mul(16).expect("End chunk z overflow");
    let volume = DensityVolume::blocks(16, sampler.height, 16, min_x, sampler.min_y, min_z)
        .expect("valid End noise volume");
    let density = sampler.sample_volume_router("final_density", &volume)
        .expect("End density volume must evaluate");
    let end_stone = block_id("end_stone").expect("end stone must be registered");
    let mut sections: Vec<_> = (0..profile.sections()).map(|y| WorldSection::empty(y as i8)).collect();
    let distance = i64::from(chunk_x) * i64::from(chunk_x) + i64::from(chunk_z) * i64::from(chunk_z);
    let biome = if distance <= 4096 { "the_end" } else {
        let erosion = sampler.sample_router("erosion", min_x + 8, 0, min_z + 8)
            .expect("End biome erosion must evaluate");
        if erosion > 0.25 { "end_highlands" }
        else if erosion >= -0.0625 { "end_midlands" }
        else if erosion < -0.21875 { "small_end_islands" }
        else { "end_barrens" }
    };
    for section in &mut sections { section.biomes.fill(crate::biome_registry::id(biome)); }
    for z in 0..16 { for x in 0..16 { for y in 0..sampler.height {
        if crate::terrain::is_solid_density(density[volume.index_unchecked(x, y, z)]) {
            sections[((y - profile.min_y) / 16) as usize].set(x as usize, (y & 15) as usize, z as usize, end_stone);
        }
    } } }
    // FixedPlacement emits the End platform at (100,49,0); clip its 5x5
    // footprint to this destination chunk, including the negative-Z neighbor.
    if chunk_x == 6 && (chunk_z == -1 || chunk_z == 0) {
        let obsidian = block_id("obsidian").expect("obsidian must be registered");
        for x in 98..=102 { for z in -2i32..=2 {
            if (x >> 4, z >> 4) != (chunk_x, chunk_z) { continue; }
            for y in 48..=51 {
                sections[y as usize / 16].set((x & 15) as usize, (y & 15) as usize,
                    (z & 15) as usize, if y == 48 { obsidian } else { AIR });
            }
        } }
    }
    crate::light_engine::recompute(&mut sections);
    crate::light_engine::recompute_generated_sky(&mut sections, profile).expect("End sky lighting");
    let heightmaps = compute_heightmaps_for_min_y(&sections, profile.min_y, &std::collections::HashMap::new());
    WorldChunk { x: chunk_x, z: chunk_z, seed, sections, heightmaps,
        block_entities: Vec::new(), generated_fluid_postprocess: Vec::new(), native_last_update: 0,
        native_inhabited_time: 0, native_light_on: false, native_block_ticks: Some(Vec::new()),
        native_fluid_ticks: Some(Vec::new()), native_structures: None }
}

pub fn generate_flat_chunk(chunk_x: i32, chunk_z: i32, seed: u64) -> WorldChunk {
    let mut sections: Vec<WorldSection> = (0..SECTION_COUNT)
        .map(|i| WorldSection::empty((i as i32 + MIN_Y / 16) as i8))
        .collect();
    for section in &mut sections {
        for y in 0..16usize {
            for z in 0..16usize {
                for x in 0..16usize {
                    let world_y = section.y as i32 * 16 + y as i32;
                    let id = if world_y == MIN_Y {
                        BEDROCK
                    } else if (MIN_Y + 1..=MIN_Y + 2).contains(&world_y) {
                        DIRT
                    } else if world_y == MIN_Y + 3 {
                        GRASS_BLOCK
                    } else {
                        AIR
                    };
                    section.set(x, y, z, id);
                    if world_y >= MIN_Y + 4 {
                        section.sky_light.set(x as u8, y as u8, z as u8, 15);
                    }
                }
            }
        }
    }
    crate::light_engine::recompute(&mut sections);
    let heightmaps = compute_heightmaps_for_min_y(&sections, MIN_Y, &std::collections::HashMap::new());
    WorldChunk {
        x: chunk_x,
        z: chunk_z,
        seed,
        sections,
        heightmaps,
        block_entities: Vec::new(),
        generated_fluid_postprocess: Vec::new(),
        native_last_update: 0,
        native_inhabited_time: 0,
        native_light_on: false,
        native_block_ticks: Some(Vec::new()),
        native_fluid_ticks: Some(Vec::new()),
        native_structures: None,
    }
}

/// Sample the six climate roots over the 4×96×4 cell grid and resolve each
/// cell to a vanilla biome name via `climate::BiomeClimate`. Returns 1536
/// names indexed `((yq << 2) | zq) << 2 | xq` per section (4×4×4 cells).
fn resolve_biomes(vanilla: &VanillaDensity, chunk_x: i32, chunk_z: i32, profile: DimensionProfile) -> Vec<String> {
    use crate::climate::BiomeClimate;
    let climate = BiomeClimate::new();
    let cells_y = profile.height / 4;
    let cell_volume = crate::density_dag::DensityVolume::new(
        4, cells_y, 4, chunk_x * 16, profile.min_y, chunk_z * 16, 4, 4, 4,
    ).expect("valid climate cell volume");
    let temperature = vanilla.world.sample_volume_router("temperature", &cell_volume)
        .expect("temperature volume must evaluate");
    let humidity = vanilla.world.sample_volume_router("vegetation", &cell_volume)
        .expect("vegetation volume must evaluate");
    let continentalness = vanilla.world.sample_volume_router("continents", &cell_volume)
        .expect("continents volume must evaluate");
    let erosion = vanilla.world.sample_volume_router("erosion", &cell_volume)
        .expect("erosion volume must evaluate");
    let depth = vanilla.world.sample_volume_router("depth", &cell_volume)
        .expect("depth volume must evaluate");
    let weirdness = vanilla.world.sample_volume_router("ridges", &cell_volume)
        .expect("ridges volume must evaluate");
    let mut out = Vec::with_capacity(cell_volume.size());
    for i in 0..cell_volume.size() {
        let t = temperature[i];
        let h = humidity[i];
        let c = continentalness[i];
        let e = erosion[i];
        let d = depth[i];
        let w = weirdness[i];
        out.push(climate.biome(t, h, c, e, d, w).to_string());
    }
    out
}

fn resolve_nether_biome(temperature: f32, humidity: f32) -> &'static str {
    // `MultiNoiseBiomeSourceParameterList$Preset$1` in the pinned 26.3 jar.
    const POINTS: [(&str, f32, f32, f32); 5] = [
        ("nether_wastes", 0.0, 0.0, 0.0),
        ("soul_sand_valley", 0.0, -0.5, 0.0),
        ("crimson_forest", 0.4, 0.0, 0.0),
        ("warped_forest", 0.0, 0.5, 0.375),
        ("basalt_deltas", -0.5, 0.0, 0.175),
    ];
    let target_t = crate::climate::quantize(temperature) as i128;
    let target_h = crate::climate::quantize(humidity) as i128;
    let mut best_score = i128::MAX;
    let mut best = POINTS[0].0;
    for (name, t, h, offset) in POINTS {
        let dt = target_t - crate::climate::quantize(t) as i128;
        let dh = target_h - crate::climate::quantize(h) as i128;
        let offset = crate::climate::quantize(offset) as i128;
        let score = dt * dt + dh * dh + offset * offset;
        if score < best_score {
            best_score = score;
            best = name;
        }
    }
    best
}

fn sample_nether_biome_at(
    sampler: &crate::density_dag::NetherDensitySampler,
    x: i32,
    y: i32,
    z: i32,
) -> Result<&'static str, String> {
    use crate::density_dag::DensityVolume;

    let volume = DensityVolume::new(
        1, 1, 1,
        x.div_euclid(4) * 4,
        y.div_euclid(4) * 4,
        z.div_euclid(4) * 4,
        4, 4, 4,
    )?;
    let temperature = sampler.sample_volume("temperature", &volume)?
        .into_iter().next().ok_or_else(|| "empty Nether temperature sample".to_string())?;
    let humidity = sampler.sample_volume("vegetation", &volume)?
        .into_iter().next().ok_or_else(|| "empty Nether vegetation sample".to_string())?;
    Ok(resolve_nether_biome(temperature, humidity))
}

fn nether_ore_gravel_biome_allowed(biome: &str) -> bool {
    // The pinned Nether preset lists ore_gravel_nether in these four biome
    // feature sets; basalt_deltas is the only preset biome that omits it.
    matches!(biome,
        "nether_wastes" | "soul_sand_valley" | "crimson_forest" | "warped_forest")
}

// shortcut: Native FEATURES sees OCEAN_FLOOR_WG after carvers, but this Nether
// producer does not run carvers; carved source windows can therefore differ.
fn sample_nether_ocean_floor_height(
    sampler: &crate::density_dag::NetherDensitySampler,
    x: i32,
    z: i32,
    bedrock_floor_factory: i64,
    bedrock_roof_factory: i64,
    noise_top_y: i32,
) -> Result<i32, String> {
    for y in (sampler.min_y()..sampler.max_y_exclusive()).rev() {
        let bedrock = legacy_vertical_gradient(
            bedrock_floor_factory, x, y, z, sampler.min_y(), sampler.min_y() + 5,
        ) || !legacy_vertical_gradient(
            bedrock_roof_factory, x, y, z, noise_top_y - 5, noise_top_y,
        );
        if bedrock || crate::terrain::is_solid_density(sampler.sample_final_density(x, y, z)?) {
            // Surface replacement changes only solid-to-solid blocks in this range.
            return Ok(y + 1);
        }
    }
    Ok(sampler.min_y())
}

/// The former bounded L6 terrain source, kept as a regression reference and a
/// fallback. It is **not** what the server sends any more.
pub fn generate_chunk_bounded(chunk_x: i32, chunk_z: i32, seed: u64) -> WorldChunk {
    let model = DensityModel::new(seed);
    let mut densities = vec![0f32; 16 * HEIGHT as usize * 16];
    let mut temperatures = vec![0f64; 256];
    for lz in 0..16i32 {
        for lx in 0..16i32 {
            let (wx, wz) = (chunk_x * 16 + lx, chunk_z * 16 + lz);
            let surf = model.surface_sample(wx, wz);
            temperatures[(lx + lz * 16) as usize] = model.temperature(wx, wz);
            for yi in 0..HEIGHT {
                let i = (yi + ((lx + (lz * 16)) * HEIGHT)) as usize;
                densities[i] = model.density_with_surface(wx, MIN_Y + yi, wz, surf) as f32;
            }
        }
    }
    // The bounded path keeps its compact local biome classification for
    // regression comparison (no vanilla density sampler available here), so it
    // passes an all-plains climate grid — the wire biome palette is not part of
    // the bounded-vs-DAG block regression (see ledger E42/E46).
    let climate_grid = vec!["plains".to_string(); SECTION_COUNT * 64];
    generate_chunk_from_densities(chunk_x, chunk_z, seed, DimensionProfile::OVERWORLD, &densities, &temperatures, &climate_grid,None)
}

/// Shared two-pass placement: density → substance (doFill) → material rules
/// (bedrock / deepslate / surface) → biomes / sky light / heightmaps.
fn generate_chunk_from_densities(
    chunk_x: i32,
    chunk_z: i32,
    seed: u64,
    profile: DimensionProfile,
    densities: &[f32],
    temperatures: &[f64],
    climate_grid: &[String],
    mut aquifer: Option<&mut crate::aquifer::NoiseBasedAquifer<'_>>,
) -> WorldChunk {
    let min_y = profile.min_y;
    let height = profile.height;
    let section_count = profile.sections() as usize;
    let sea_level = profile.sea_level;
    let volume = crate::density_dag::DensityVolume::blocks(16, height, 16, 0, 0, 0)
        .expect("valid chunk volume");
    assert_eq!(densities.len(), volume.size(), "density volume must cover the chunk");
    assert_eq!(temperatures.len(), 256, "climate plane must cover 256 columns");
    assert_eq!(climate_grid.len(), section_count * 64, "climate grid must cover all cells");
    let mut sections: Vec<WorldSection> = (0..section_count)
        .map(|i| WorldSection::empty((i as i32 + min_y / 16) as i8))
        .collect();
    let mut biome_map = [[BIOME_PLAINS; 16]; 16];
    let mut top_solid = [[min_y - 1; 16]; 16];
    let mut generated_fluid_postprocess=Vec::new();
    let bedrock_floor_factory = material_rule_random_factory(seed as i64, "minecraft:bedrock_floor");
    let deepslate_factory = material_rule_random_factory(seed as i64, "minecraft:deepslate");

    for lz in 0..16usize {
        for lx in 0..16usize {
            let wx = chunk_x * 16 + lx as i32;
            let wz = chunk_z * 16 + lz as i32;
            let mut column = vec![AIR; height as usize];

            // ---- Pass 1: NoiseBasedChunkGenerator.doFill (L446-470) ----
            for yi in 0..height as usize {
                let by = min_y + yi as i32;
                let density = densities[volume.index_unchecked(lx as i32, yi as i32, lz as i32)];
                if let Some(aquifer)=aquifer.as_deref_mut() {
                    let substance=aquifer.compute_substance(wx,by,wz,density as f64)
                        .expect("aquifer density inputs must evaluate");
                    let id=match substance.block {
                        None=>STONE,
                        Some(crate::aquifer::AquiferBlock::Air)=>AIR,
                        Some(crate::aquifer::AquiferBlock::Water)=>WATER,
                        Some(crate::aquifer::AquiferBlock::Lava)=>LAVA,
                    };
                    if substance.schedule_fluid_update && matches!(id,WATER|LAVA) {
                        generated_fluid_postprocess.push((wx,by,wz));
                    }
                    column[yi]=id;
                } else {
                    column[yi] = if is_solid_density(density) {
                        STONE
                    } else if by < LAVA_LEVEL { LAVA }
                    else if by < sea_level { WATER }
                    else { AIR };
                }
            }

            // ---- Pass 2a: underground / bedrock_floor material rules ----
            for yi in 0..height as usize {
                let by = min_y + yi as i32;
                if column[yi] == STONE {
                    if vanilla_deepslate_gradient(deepslate_factory, wx, by, wz) {
                        column[yi] = DEEPSLATE;
                    }
                }
            }
            for yi in 0..=5usize {
                let by = min_y + yi as i32;
                if vanilla_bedrock_floor(bedrock_floor_factory, wx, by, wz, min_y) {
                    column[yi] = BEDROCK;
                }
            }

            // ---- Pass 2b: surface rules (default biome surface) ----
            let mut top: Option<usize> = None;
            for yi in (0..height as usize).rev() {
                if is_solid(column[yi]) {
                    top = Some(yi);
                    break;
                }
            }
            let top_y = top.map(|t| min_y + t as i32);
            let underwater = top_y.map_or(false, |y| y < sea_level)
                || (top_y.map_or(false, |y| y < sea_level - 1)
                    && top.map_or(false, |t| t + 1 < height as usize && column[t + 1] == WATER));
            let biome = classify_biome(temperatures[lx + lz * 16], top_y, underwater, min_y, sea_level);
            biome_map[lx][lz] = biome;
            top_solid[lx][lz] = top_y.unwrap_or(min_y - 1);

            if let Some(t) = top {
                let surface_id = match biome {
                    BIOME_DESERT => SAND,
                    BIOME_OCEAN => DIRT,
                    _ if underwater => DIRT,
                    _ => GRASS_BLOCK,
                };
                let sub_id = if biome == BIOME_DESERT { SAND } else { DIRT };
                column[t] = surface_id;
                for k in 1..=3 {
                    if t >= k && is_solid(column[t - k]) {
                        column[t - k] = sub_id;
                    }
                }
            }

            // ---- Write column into sections (+ bounded sky light) ----
            for yi in 0..height as usize {
                let by = min_y + yi as i32;
                let si = yi / 16;
                let ly = yi % 16;
                let id = column[yi];
                sections[si].set(lx, ly, lz, id);
                let sky = if by > top_solid[lx][lz] && !is_solid(id) { 15u8 } else { 0u8 };
                sections[si].sky_light.set(lx as u8, ly as u8, lz as u8, sky);
            }
        }
    }

    // Biome containers (E46): one global registry id per 4×4×4 cell, from the
    // vanilla 6-root climate lookup. The cell grid is 4×96×4 (one cell per
    // 4-block cube); cell_volume indexing is y + (x + z*4)*96. Surface material
    // selection (Pass 2b) still uses the compact `biome_map` — a documented
    // bounded approximation — but the wire biome palette now carries the real
    // global registry id (see biome_registry.rs / ledger E46).
    for (si, section) in sections.iter_mut().enumerate() {
        for yq in 0..4usize {
            for zq in 0..4usize {
                for xq in 0..4usize {
                    let global_y = si * 4 + yq;
                    let cell_idx = global_y + (xq + zq * 4) * 96;
                    let idx = ((yq << 2) | zq) << 2 | xq;
                    section.biomes[idx] = crate::biome_registry::id(&climate_grid[cell_idx]);
                }
            }
        }
    }

    // ---- E43: ChunkStatus FEATURES / STRUCTURE_STARTS passes ----
    // Structures start before decoration; ores (step 6) and vegetation
    // (step 9) then mutate the sections. Heightmaps are recomputed last,
    // exactly as `Heightmap.primeHeightmaps` does after generation.
    let block_entities =
        crate::feature_placement::apply_passes(&mut sections, chunk_x, chunk_z, seed);
    // Feature placement can add opaque roofs and foliage after the terrain
    // pass's direct-sky seed was written. Refresh skylight from the final
    // generated blocks before publishing the chunk. The Nether profile has no
    // skylight; the helper clears its layers without invoking the solver.
    crate::light_engine::recompute_generated_sky(&mut sections, profile)
        .expect("generated chunk sky profile must match its sections");
    // E91 (M4-2): the real block-light engine runs *after* feature placement,
    // mirroring `BlockLightEngine.propagateLightSources` at ChunkStatus.FULL.
    // Lava below y=-54 is a 15-level source, so caves / fluid pockets are lit.
    crate::light_engine::recompute(&mut sections);
    let heightmaps = compute_heightmaps(&sections);
    WorldChunk {
        x: chunk_x, z: chunk_z, seed, sections, heightmaps, block_entities,
        generated_fluid_postprocess, native_last_update: 0,
        native_inhabited_time: 0, native_light_on: false,
        native_block_ticks: Some(Vec::new()), native_fluid_ticks: Some(Vec::new()), native_structures: None,
    }
}

pub fn send_to_client(h: HeightmapType) -> bool {
    matches!(
        h,
        HeightmapType::WorldSurface
            | HeightmapType::MotionBlocking
            | HeightmapType::MotionBlockingNoLeaves
    )
}

/// `Heightmap.primeHeightmaps` (L103-140) + `SimpleBitStorage(9, 256)`.
pub fn compute_heightmaps(sections: &[WorldSection]) -> Vec<(HeightmapType, Vec<i64>)> {
    let min_y = sections.first().map_or(MIN_Y, |section| section.y as i32 * 16);
    compute_heightmaps_for_min_y(sections, min_y, &std::collections::HashMap::new())
}

pub fn compute_heightmaps_for_min_y(
    sections: &[WorldSection],
    min_y: i32,
    state_overrides: &std::collections::HashMap<usize, u32>,
) -> Vec<(HeightmapType, Vec<i64>)> {
    let mut raws: Vec<Vec<i64>> = HeightmapType::ALL
        .iter()
        .map(|_| vec![0i64; chunk_nbt::bit_storage_long_count(9, 256)])
        .collect();
    let values_per_long = 64usize / 9; // 7
    let height = sections.len() * 16;

    for lz in 0..16usize {
        for lx in 0..16usize {
            let heights = height_values_for_column(min_y, height, |yi| {
                let cell = yi * 256 + lz * 16 + lx;
                state_overrides.get(&cell).copied().unwrap_or_else(|| {
                    sections[yi / 16].get_state(lx, yi % 16, lz)
                })
            });
            for i in 0..HeightmapType::ALL.len() {
                let stored = (heights[i] - min_y) as i64;
                let idx = lx + lz * 16;
                let cell = idx / values_per_long;
                let off = ((idx - cell * values_per_long) * 9) as u32;
                raws[i][cell] |= (stored & 511) << off;
            }
        }
    }
    HeightmapType::ALL.iter().copied().zip(raws).collect()
}

pub fn compute_heightmaps_with_state_overrides(
    sections: &[WorldSection],
    state_overrides: &std::collections::HashMap<usize, u32>,
) -> Vec<(HeightmapType, Vec<i64>)> {
    let min_y = sections.first().map_or(MIN_Y, |section| section.y as i32 * 16);
    compute_heightmaps_for_min_y(sections, min_y, state_overrides)
}

fn height_values_for_column<F>(min_y: i32, height: usize, state_at: F) -> [i32; 6]
where F: Fn(usize) -> u32 {
    use crate::heightmap_predicates::Predicate as P;
    let predicates = [P::NotAir, P::NotAir, P::OceanFloor, P::OceanFloor,
        P::MotionBlocking, P::MotionBlockingNoLeaves];
    let mut heights = [min_y; 6];
    let mut found = [false; 6];
    for yi in (0..height).rev() {
        let state = state_at(yi);
        let mut all_found = true;
        for i in 0..predicates.len() {
            if !found[i] && crate::heightmap_predicates::matches(state, predicates[i]) {
                heights[i] = min_y + yi as i32 + 1;
                found[i] = true;
            }
            all_found &= found[i];
        }
        if all_found { break; }
    }
    heights
}

fn unique_ids(values: &[u32]) -> Vec<u32> {
    let mut ids: Vec<u32> = values.to_vec();
    ids.sort_unstable();
    ids.dedup();
    ids
}

fn make_biome_wire_palette(values: &[u32]) -> SectionPalette {
    let ids = unique_ids(values);
    // Match the complete palette builder's fail-fast validation for unknown
    // Native biome ids without materializing NBT names that the wire omits.
    for id in &ids {
        let _ = crate::biome_registry::name(*id);
    }
    let indices = values
        .iter()
        .map(|value| ids.binary_search(value).expect("palette id missing") as u32)
        .collect();
    SectionPalette {
        bits: chunk_nbt::biome_palette_bits(ids.len()),
        entry_ids: ids,
        values: indices,
        entry_count: values.len(),
    }
}

fn make_palettes<F>(values: &[u32], ids: &[u32], name: F, is_biome: bool) -> (PaletteData, SectionPalette)
where
    F: Fn(u32) -> String,
{
    make_palettes_fallible(values, ids, |id| Ok(name(id)), is_biome)
        .expect("palette name function must be total")
}

fn make_palettes_fallible<F>(values: &[u32], ids: &[u32], name: F, is_biome: bool) -> Result<(PaletteData, SectionPalette), String>
where
    F: Fn(u32) -> Result<String, String>,
{
    let indices: Vec<u32> = values
        .iter()
        .map(|v| ids.binary_search(v).expect("palette id missing") as u32)
        .collect();
    let bits = if is_biome {
        chunk_nbt::biome_palette_bits(ids.len())
    } else {
        chunk_nbt::block_state_palette_bits(ids.len())
    };
    let data = PaletteData {
        entries: ids.iter().map(|id| name(*id)).collect::<Result<_, _>>()?,
        values: indices.clone(),
    };
    let wire = SectionPalette {
        bits,
        entry_ids: ids.to_vec(),
        values: indices,
        entry_count: values.len(),
    };
    Ok((data, wire))
}

impl WorldChunk {
    pub fn validate_state_ids(&self) -> Result<(), String> {
        for section in &self.sections {
            section.validate_state_ids()?;
        }
        Ok(())
    }

    /// Concatenated Native biome palette bytes for CB 13. This deliberately
    /// skips block palettes and section counts; the palette encoding is shared
    /// with the biome half of CB 46.
    pub fn biome_data_buffer(&self) -> Vec<u8> {
        let mut buf = Vec::new();
        for section in &self.sections {
            crate::chunk_packet::write_section_palette(&mut buf, &section.biome_wire_palette());
        }
        buf
    }

    pub fn min_y(&self) -> i32 {
        self.sections.first().map_or(MIN_Y, |section| section.y as i32 * 16)
    }

    pub fn max_y(&self) -> i32 {
        self.min_y() + self.sections.len() as i32 * 16
    }

    pub fn block_at(&self, lx: usize, block_y: i32, lz: usize) -> u32 {
        let yi = (block_y - self.min_y()) as usize;
        self.sections[yi / 16].get(lx, yi % 16, lz)
    }

    /// S3 (E57): biome global registry id at a block position
    /// (`Level#getBiome`), from the 4×4×4 biome container cell.
    pub fn biome_at(&self, lx: usize, block_y: i32, lz: usize) -> u32 {
        let yi = (block_y - self.min_y()) as usize;
        self.sections[yi / 16].biomes[WorldSection::biome_index(lx, yi % 16, lz)]
    }

    /// S3 (E57): raw sky light (`Level#getBrightness(SKY, pos)`).
    pub fn sky_light_at(&self, lx: usize, block_y: i32, lz: usize) -> u8 {
        let yi = (block_y - self.min_y()) as usize;
        self.sections[yi / 16].sky_light.get(lx as u8, (yi % 16) as u8, lz as u8)
    }

    /// S3 (E57): raw block light (`Level#getBrightness(BLOCK, pos)`).
    pub fn block_light_at(&self, lx: usize, block_y: i32, lz: usize) -> u8 {
        let yi = (block_y - self.min_y()) as usize;
        self.sections[yi / 16].block_light.get(lx as u8, (yi % 16) as u8, lz as u8)
    }

    /// S3 (E57): `LevelChunk#getHeight(Heightmap.Types.WORLD_SURFACE, x, z)` —
    /// the y of the first block above the highest non-air block.
    pub fn height_surface(&self, lx: usize, lz: usize) -> i32 {
        let values = self
            .heightmaps
            .iter()
            .find(|(h, _)| *h == HeightmapType::WorldSurface)
            .map(|(_, data)| data.clone())
            .unwrap_or_default();
        let index = lz * 16 + lx;
        let per_long = 7;
        let cell = index / per_long;
        if cell >= values.len() {
            return self.min_y();
        }
        let shift = (index % per_long) * 9;
        self.min_y() + (((values[cell] as u64 >> shift) & 0x1FF) as i32)
    }

    /// Test/lighting helper: overwrite one sky-light nibble.
    pub fn set_sky_light(&mut self, lx: usize, block_y: i32, lz: usize, v: u8) {
        let yi = (block_y - self.min_y()) as usize;
        self.sections[yi / 16]
            .sky_light
            .set(lx as u8, (yi % 16) as u8, lz as u8, v);
    }

    /// S1 (E55): set one block in the chunk's sections and refresh the six
    /// heightmaps (vanilla updates heightmaps on every `setBlock`).
    pub fn set_block_in_section(&mut self, lx: usize, block_y: i32, lz: usize, id: u32) {
        self.set_block_in_section_with_state_overrides(lx, block_y, lz, id, &[]);
    }

    pub fn set_block_in_section_with_state_overrides(
        &mut self, lx: usize, block_y: i32, lz: usize, id: u32, state_overrides: &[Option<u32>],
    ) {
        let yi = (block_y - self.min_y()) as usize;
        self.sections[yi / 16].set(lx, yi % 16, lz, id);
        self.update_heightmap_column_with_state_overrides(lx, lz, state_overrides);
    }

    pub fn set_state_in_section(&mut self, lx: usize, block_y: i32, lz: usize, state_id: u32) -> Result<(), String> {
        let yi = usize::try_from(block_y - self.min_y()).map_err(|_| "block Y is outside chunk bounds")?;
        let Some(section) = self.sections.get_mut(yi / 16) else {
            return Err(format!("block Y={block_y} is outside chunk bounds"));
        };
        section.set_state(lx, yi % 16, lz, state_id)?;
        self.update_heightmap_column_with_state_overrides(lx, lz, &[]);
        Ok(())
    }

    pub fn update_heightmap_column_with_state_overrides(
        &mut self, lx: usize, lz: usize, state_overrides: &[Option<u32>],
    ) {
        let height = self.sections.len() * 16;
        assert!(state_overrides.is_empty() || state_overrides.len() == height);
        let heights = height_values_for_column(self.min_y(), height, |yi| {
            state_overrides.get(yi).copied().flatten()
                .unwrap_or_else(|| self.sections[yi / 16].get_state(lx, yi % 16, lz))
        });
        let min_y = self.min_y();
        let index = lx + lz * 16;
        let cell = index / 7;
        let shift = ((index % 7) * 9) as u32;
        let mask = 0x1ffu64 << shift;
        for (kind, data) in &mut self.heightmaps {
            let height = heights[*kind as usize];
            if let Some(value) = data.get_mut(cell) {
                *value = ((*value as u64 & !mask) | (((height - min_y) as u64 & 0x1ff) << shift)) as i64;
            }
        }
    }

    /// Palettes + counts for one section (NBT and wire share the values).
    pub fn section_palettes(&self, si: usize) -> (u16, u16, PaletteData, PaletteData, SectionPalette, SectionPalette) {
        self.try_section_palettes(si).expect("WorldSection contains invalid block/state data")
    }

    pub fn try_section_palettes(&self, si: usize) -> Result<(u16, u16, PaletteData, PaletteData, SectionPalette, SectionPalette), String> {
        let section = &self.sections[si];
        section.validate_state_ids()?;
        let state_ids = unique_ids(&section.state_ids);
        let biome_ids = unique_ids(&section.biomes);
        let (block_nbt, block_wire) = make_palettes_fallible(
            &section.state_ids,
            &state_ids,
            crate::state_props::native_state_name,
            false,
        )?;
        let (biome_nbt, biome_wire) = make_palettes(&section.biomes, &biome_ids, |id| crate::biome_registry::name(id).to_string(), true);
        let (non_empty, fluids) = section.counts();
        Ok((non_empty, fluids, block_nbt, biome_nbt, block_wire, biome_wire))
    }

    pub fn to_nbt_sections(&self) -> Vec<(i8, Compound)> {
        self.try_to_nbt_sections().expect("WorldChunk contains invalid block/state data")
    }

    pub fn try_to_nbt_sections(&self) -> Result<Vec<(i8, Compound)>, String> {
        self.sections
            .iter()
            .enumerate()
            .map(|(si, section)| -> Result<_, String> {
                let (_, _, blocks, biomes, _, _) = self.try_section_palettes(si)?;
                Ok((
                    section.y,
                    chunk_nbt::section_to_nbt_typed(
                        section.y,
                        &blocks,
                        &biomes,
                        &section.block_light,
                        &section.sky_light,
                    ),
                ))
            })
            .collect()
    }

    pub fn heightmap_nbt(&self) -> Vec<(String, Vec<i64>)> {
        self.heightmaps
            .iter()
            .map(|(h, data)| (h.serialization_key().to_string(), data.clone()))
            .collect()
    }

    /// SerializableChunkData (26.3 flat compound, E22).
    pub fn to_full_chunk_nbt(&self) -> Compound {
        self.try_to_full_chunk_nbt().expect("WorldChunk contains invalid or unpersistable data")
    }

    pub fn try_to_full_chunk_nbt(&self) -> Result<Compound, String> {
        self.validate_state_ids()?;
        let min_y = self.min_y();
        let section_count = self.sections.len();
        let mut c = chunk_nbt::full_chunk_to_nbt_with_native_tick_lists_and_bounds_and_structures(
            self.x,
            self.z,
            "full",
            self.native_last_update,
            self.native_inhabited_time,
            &self.try_to_nbt_sections()?,
            &self.heightmap_nbt(),
            self.native_block_ticks.as_deref(),
            self.native_fluid_ticks.as_deref(),
            &self.generated_fluid_postprocess,
            min_y,
            section_count,
            self.native_structures.as_ref(),
        )?;
        c.put_bool("isLightOn", self.native_light_on);
        c.put("block_entities",
              crate::feature_placement::block_entities_nbt(&self.block_entities));
        Ok(c)
    }

    /// Restore a chunk from stored Anvil NBT (E65) — the inverse of
    /// `to_full_chunk_nbt`, used by `storage::WorldStorage::load_chunk`.
    ///
    /// Block/biome palette entries are names, so they are mapped back through
    /// `block_id` / `biome_registry::id`. Heightmaps are taken from the file
    /// (vanilla stores all six) but re-derived only when the tag is missing, so
    /// a chunk written by the vanilla server keeps its own heightmaps.
    pub fn from_full_chunk_nbt(c: &Compound, seed: u64) -> Result<WorldChunk, String> {
        Self::from_full_chunk_nbt_with_profile(c, seed, DimensionProfile::OVERWORLD)
    }

    pub fn from_full_chunk_nbt_with_profile(
        c: &Compound,
        seed: u64,
        profile: DimensionProfile,
    ) -> Result<WorldChunk, String> {
        Self::from_full_chunk_nbt_with_profile_mode(c, seed, profile, false)
    }

    /// Strict decoder for Native dimension region files. The legacy
    /// `WorldStorage` reader remains compatible with bare block names, while
    /// bracketed Native block states are decoded exactly and fail closed.
    pub fn from_full_chunk_nbt_native_with_profile(
        c: &Compound,
        seed: u64,
        profile: DimensionProfile,
    ) -> Result<WorldChunk, String> {
        Self::from_full_chunk_nbt_with_profile_mode(c, seed, profile, true)
    }

    fn from_full_chunk_nbt_with_profile_mode(
        c: &Compound,
        seed: u64,
        profile: DimensionProfile,
        strict_native: bool,
    ) -> Result<WorldChunk, String> {
        use crate::chunk_status::HeightmapType;
        let nbt = if strict_native {
            crate::chunk_nbt::full_chunk_from_nbt_native_with_bounds(
                c, profile.min_y, profile.sections() as usize,
            )?
        } else {
            crate::chunk_nbt::full_chunk_from_nbt_with_bounds(
                c, profile.min_y, profile.sections() as usize,
            )?
        };
        let min_section_y = profile.min_y / 16;
        let section_count = profile.sections() as usize;
        let mut sections: Vec<Option<WorldSection>> = vec![None; section_count];
        for (y, blocks, biomes, block_light, sky_light) in nbt.sections {
            let si = (y as i32) - min_section_y;
            if si < 0 || si as usize >= section_count {
                return Err(format!("chunk section Y={y} outside profile bounds"));
            }
            if sections[si as usize].is_some() {
                return Err(format!("duplicate chunk section Y={y}"));
            }
            let palette_states: Vec<(u32, u32)> = blocks
                .entries
                .iter()
                .map(|n| {
                    if strict_native || n.contains('[') {
                        crate::state_props::parse_native_state_name(n)
                    } else {
                        let block = block_id(n).ok_or_else(|| format!("unknown block {n}"))?;
                        Ok((block, crate::block_states::state_of(block)))
                    }
                })
                .collect::<Result<_, _>>()?;
            let biome_ids: Vec<u32> = biomes.entries.iter().map(|name| {
                if strict_native {
                    (0..crate::biome_registry::count()).find_map(|id| {
                        (crate::biome_registry::name(id as u32) == name).then_some(id as u32)
                    }).ok_or_else(|| format!("unknown Native biome {name}"))
                } else {
                    Ok(crate::biome_registry::id(name))
                }
            }).collect::<Result<_, String>>()?;
            let mapped = blocks.values.iter().map(|&index| {
                palette_states.get(index as usize).map(|(block, _)| *block).ok_or_else(|| {
                    format!("Native block palette index {index} outside {} entries", palette_states.len())
                })
            }).collect::<Result<Vec<u32>, _>>()?;
            let mapped_states = blocks.values.iter().map(|&index| {
                palette_states.get(index as usize).map(|(_, state)| *state).ok_or_else(|| {
                    format!("Native block palette index {index} outside {} entries", palette_states.len())
                })
            }).collect::<Result<Vec<u32>, _>>()?;
            let mapped_biomes = biomes.values.iter().map(|&index| {
                biome_ids.get(index as usize).copied().ok_or_else(|| {
                    format!("Native biome palette index {index} outside {} entries", biome_ids.len())
                })
            }).collect::<Result<Vec<u32>, _>>()?;
            sections[si as usize] = Some(WorldSection {
                y: (si as i32 + min_section_y) as i8,
                blocks: mapped,
                state_ids: mapped_states,
                biomes: mapped_biomes,
                block_light,
                sky_light,
            });
        }
        let sections: Vec<WorldSection> = sections
            .into_iter()
            .enumerate()
            .map(|(i, s)| s.unwrap_or_else(|| WorldSection::empty((i as i32 + min_section_y) as i8)))
            .collect();
        let section_min_y = sections.first().map_or(profile.min_y, |section| section.y as i32 * 16);
        // Canonical order matters: `heightmaps_for_client` walks this vec, and
        // the NBT compound iterates in key order, so a loaded chunk would emit
        // the three client heightmaps in a different order than a generated one
        // (and the wire bytes would stop matching the pinned SHA).
        let heightmaps: Vec<(HeightmapType, Vec<i64>)> = if nbt.heightmaps.is_empty() {
            compute_heightmaps_for_min_y(&sections, section_min_y, &std::collections::HashMap::new())
        } else {
            HeightmapType::ALL
                .into_iter()
                .filter_map(|h| {
                    nbt.heightmaps
                        .iter()
                        .find(|(k, _)| k == h.serialization_key())
                        .map(|(_, v)| (h, v.clone()))
                })
                .collect()
        };
        let chunk = WorldChunk {
            x: nbt.x,
            z: nbt.z,
            seed,
            sections,
            heightmaps,
            // E82: 从盘里恢复方块实体（含容器的 `Items` 数据）。
            block_entities: nbt
                .block_entities
                .iter()
                .filter_map(|be| {
                    let id = be.get_string("id")?.to_string();
                    let x = be.get_int("x")?;
                    let y = be.get_int("y")?;
                    let z = be.get_int("z")?;
                    Some(crate::feature_placement::BlockEntity {
                        x, y, z, id, data: be.clone(),
                    })
                })
                .collect(),
            generated_fluid_postprocess: nbt.post_processing,
            native_last_update: nbt.last_update,
            native_inhabited_time: if strict_native { nbt.inhabited_time } else { 0 },
            native_light_on: strict_native && nbt.light_on,
            native_block_ticks: nbt.block_ticks,
            native_fluid_ticks: nbt.fluid_ticks,
            native_structures: nbt.structures,
        };
        chunk.validate_state_ids()?;
        Ok(chunk)
    }

    /// Only the three CLIENT-usage heightmaps are sent on the wire.
    pub fn heightmaps_for_client(&self) -> Vec<(u32, Vec<i64>)> {        self.heightmaps
            .iter()
            .filter(|(h, _)| send_to_client(*h))
            .map(|(h, data)| (*h as u32, data.clone()))
            .collect()
    }

    /// `extractChunkData` buffer = concatenation of every `section.write`.
    pub fn chunk_data_buffer(&self) -> Vec<u8> {
        let mut buf = Vec::new();
        for si in 0..self.sections.len() {
            let (non_empty, fluids, _, _, blocks, biomes) = self.section_palettes(si);
            chunk_packet::write_section(&mut buf, non_empty, fluids, &blocks, &biomes);
        }
        buf
    }

    /// E104: 组装区块数据，方块 state 可由 `overlay` 逐格覆盖。
    ///
    /// `overlay(world_x, world_y, world_z)` 返回 `Some(state_id)` 时用该 state，
    /// `None` 时用方块默认状态。**调色板按 state id 去重** —— 否则同一 section
    /// 里两个不同朝向的 `wall_torch` 会共用一个条目，朝向被抹掉。
    ///
    /// 没有任何覆盖时结果与 `chunk_data_buffer` 逐字节相同（chunk SHA 不变）。
    pub fn chunk_data_buffer_with<F>(&self, overlay: F) -> Vec<u8>
    where
        F: Fn(i32, i32, i32) -> Option<u32>,
    {
        let mut buf = Vec::new();
        for section in self.sections.iter() {
            let base_y = section.y as i32 * 16;
            // Section index layout is `(y << 8) | (z << 4) | x` (see `Section::set`).
            let mut states: Vec<u32> = Vec::with_capacity(section.state_ids.len());
            for (i, state_id) in section.state_ids.iter().enumerate() {
                let ly = (i >> 8) as i32;
                let lz = ((i >> 4) & 15) as i32;
                let lx = (i & 15) as i32;
                let wx = self.x * 16 + lx;
                let wy = base_y + ly;
                let wz = self.z * 16 + lz;
                states.push(
                    overlay(wx, wy, wz)
                        .unwrap_or(*state_id),
                );
            }
            let mut ids = states.clone();
            ids.sort_unstable();
            ids.dedup();
            let (_, blocks) = make_palettes(&states, &ids, |_| String::new(), false);
            let (non_empty, fluids) = section.counts();
            let biomes = section.biome_wire_palette();
            chunk_packet::write_section(&mut buf, non_empty, fluids, &blocks, &biomes);
        }
        buf
    }

    /// `ClientboundLightUpdatePacketData`: the chunk's sky layers, plus every
    /// non-empty block-light layer solved by `light_engine` (E91 / M4-2).
    /// Layers with no light at all are advertised through `empty_block_y_mask`
    /// instead of shipping 2048 zero bytes — that is exactly what vanilla's
    /// `ClientboundLightUpdatePacketData(pos, lightEngine, skyFilter, blockFilter)`
    /// does (see `LayerLightSectionStorage`).
    pub fn light_data(&self) -> LightUpdateData {
        self.light_data_with_profile(DimensionProfile::OVERWORLD)
    }

    /// Build the light update using the dimension's actual sky-light setting.
    /// Existing callers keep Overworld behavior through `light_data`.
    pub fn light_data_with_profile(&self, profile: DimensionProfile) -> LightUpdateData {
        // The protocol bitset includes a lower padding layer at bit 0, so
        // Chunk sections map to wire bits 1..=section_count; bit zero is the
        // lower padding layer required by the protocol.
        let section_mask: u64 = ((1u64 << self.sections.len()) - 1) << 1;
        let mut block_y_mask = 0u64;
        let mut empty_block_y_mask = 0u64;
        let mut block_updates = Vec::new();
        for (si, section) in self.sections.iter().enumerate() {
            if section.block_light.data.iter().any(|&b| b != 0) {
                block_y_mask |= 1u64 << (si + 1);
                block_updates.push(section.block_light.data.clone());
            } else {
                empty_block_y_mask |= 1u64 << (si + 1);
            }
        }
        LightUpdateData {
            sky_y_mask: if profile.has_skylight { section_mask } else { 0 },
            block_y_mask,
            empty_sky_y_mask: 0,
            empty_block_y_mask,
            sky_updates: if profile.has_skylight {
                self.sections.iter().map(|s| s.sky_light.data.clone()).collect()
            } else { Vec::new() },
            block_updates,
        }
    }

    /// Full `level_chunk_with_light` payload (without the varint packet id):
    /// [x:i32][z:i32][chunkData][lightData].
    pub fn level_chunk_payload(&self) -> Vec<u8> {
        self.level_chunk_payload_with_block_entities(&[])
    }

    /// Full payload with the native `BlockEntityInfo` list supplied by the
    /// live block-entity runtime. The legacy method remains the empty-list
    /// wrapper used by callers that have no runtime view.
    pub fn level_chunk_payload_with_block_entities(
        &self,
        block_entities: &[chunk_packet::ChunkBlockEntityInfo],
    ) -> Vec<u8> {
        self.level_chunk_payload_internal(None, block_entities, DimensionProfile::OVERWORLD)
    }

    /// Full payload using the selected dimension profile's light semantics.
    pub fn level_chunk_payload_with_profile(
        &self,
        profile: DimensionProfile,
    ) -> Vec<u8> {
        self.level_chunk_payload_internal(None, &[], profile)
    }

    pub fn level_chunk_payload_with_block_entities_and_profile(
        &self,
        block_entities: &[chunk_packet::ChunkBlockEntityInfo],
        profile: DimensionProfile,
    ) -> Vec<u8> {
        self.level_chunk_payload_internal(None, block_entities, profile)
    }

    fn level_chunk_payload_internal(
        &self,
        overlay: Option<&dyn Fn(i32, i32, i32) -> Option<u32>>,
        block_entities: &[chunk_packet::ChunkBlockEntityInfo],
        profile: DimensionProfile,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&self.x.to_be_bytes());
        out.extend_from_slice(&self.z.to_be_bytes());
        chunk_packet::write_heightmaps(&mut out, &self.heightmaps_for_client());
        let buffer = match overlay {
            Some(overlay) => self.chunk_data_buffer_with(|x, y, z| overlay(x, y, z)),
            None => self.chunk_data_buffer(),
        };
        p::write_varint(&mut out, buffer.len() as u32);
        out.extend_from_slice(&buffer);
        chunk_packet::write_block_entity_infos(
            &mut out,
            self.x,
            self.z,
            block_entities,
        );
        chunk_packet::write_light_data(&mut out, &self.light_data_with_profile(profile));
        out
    }

    /// E104: `level_chunk_payload` with per-position state overrides.
    pub fn level_chunk_payload_with<F>(&self, overlay: F) -> Vec<u8>
    where
        F: Fn(i32, i32, i32) -> Option<u32>,
    {
        self.level_chunk_payload_with_overlay_and_block_entities(overlay, &[])
    }

    /// E104 plus the native chunk block-entity list, preserving the old
    /// overlay API as the empty-list wrapper.
    pub fn level_chunk_payload_with_overlay_and_block_entities<F>(
        &self,
        overlay: F,
        block_entities: &[chunk_packet::ChunkBlockEntityInfo],
    ) -> Vec<u8>
    where
        F: Fn(i32, i32, i32) -> Option<u32>,
    {
        self.level_chunk_payload_internal(Some(&overlay), block_entities, DimensionProfile::OVERWORLD)
    }
}

// ---- L7-701: full datapack density DAG ------------------------------------

/// Handle for the complete 26.3 data-driven density graph (`density_dag.rs`).
/// Compiling a `DagWorld` instantiates 55 density functions and 64 normalized
/// noise stacks (~40 ms), so keep one handle per world seed.
pub struct VanillaDensity {
    pub world: crate::density_dag::DagWorld,
}

impl VanillaDensity {
    pub fn new(seed: i64) -> Result<Self, String> {
        Ok(VanillaDensity { world: crate::density_dag::DagWorld::new(seed)? })
    }

    /// `noise_router.final_density` at integer block coordinates.
    pub fn final_density(&self, x: i32, y: i32, z: i32) -> Result<f32, String> {
        self.world.sample_router("final_density", x, y, z)
    }

    /// Any of the 8 `noise_router` roots.
    pub fn router(&self, root: &str, x: i32, y: i32, z: i32) -> Result<f32, String> {
        self.world.sample_router(root, x, y, z)
    }

    /// `noise_router.chunk_surface_level` = interpolated(16×1) of
    /// `find_top_surface`, i.e. the absolute preliminary surface y.
    pub fn surface_level(&self, x: i32, z: i32) -> Result<f32, String> {
        self.world.sample_router("chunk_surface_level", x, 0, z)
    }

    pub fn surface_height(&self, x: i32, z: i32) -> Result<i32, String> {
        let level = self.surface_level(x, z)?;
        Ok((level.round() as i32).clamp(MIN_Y, MAX_Y - 1))
    }
}

/// Vanilla-datapack preliminary surface heights for the 256 columns of a
/// chunk, in `index = x + z*16` order (the same order as Heightmap).
/// Query API for the material system's *preliminary* surface estimate. Since
/// E42 the emitted chunk bytes come from the same DAG (via `generate_chunk`),
/// but this level is still not the final terrain height — see acceptance A2.
pub fn vanilla_surface_heights(
    seed: i64,
    chunk_x: i32,
    chunk_z: i32,
) -> Result<Vec<i32>, String> {
    let d = VanillaDensity::new(seed)?;
    let mut out = Vec::with_capacity(256);
    for z in 0..16 {
        for x in 0..16 {
            out.push(d.surface_height(chunk_x * 16 + x, chunk_z * 16 + z)?);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::BlockRegistry;
    use crate::game_packets::{packet_id, PacketDirection};
    use crate::nbt::Tag;

    #[test]
    fn vanilla_constants_and_block_ids() {
        assert_eq!(DimensionProfile::OVERWORLD.min_y, MIN_Y);
        assert_eq!(DimensionProfile::OVERWORLD.height, HEIGHT);
        assert_eq!(DimensionProfile::OVERWORLD.sections(), SECTION_COUNT as i32);
        assert_eq!(DimensionProfile::OVERWORLD.sea_level, SEA_LEVEL);
        assert_eq!(DEPTH_FACTOR, -0.0078125);
        assert_eq!(DensityModel::depth(-64), 1.5);
        assert_eq!(DensityModel::depth(320), -1.5);
        assert_eq!(DensityModel::depth(64), 0.5);
        assert_eq!(ID_LEVEL_CHUNK_WITH_LIGHT, 46);
        let reg = BlockRegistry::builtin();
        for (id, name) in [
            (AIR, "air"), (STONE, "stone"), (GRASS_BLOCK, "grass_block"),
            (DIRT, "dirt"), (BEDROCK, "bedrock"), (WATER, "water"),
            (LAVA, "lava"), (SAND, "sand"), (DEEPSLATE, "deepslate"),
        ] {
            assert_eq!(reg.id_of(name), Some(id as usize), "block {name}");
        }
    }

    #[test]
    fn native_default_flat_chunk_uses_overworld_bounds_layers_light_and_heightmaps() {
        assert_eq!(DimensionProfile::FLAT.min_y, -64);
        assert_eq!(DimensionProfile::FLAT.height, 384);
        assert_eq!(DimensionProfile::FLAT.sea_level, -63);
        let chunk = generate_flat_chunk(-2, 3, 42);
        assert_eq!(chunk.sections.len(), 24);
        assert_eq!(chunk.sections[0].y, -4);
        assert_eq!(chunk.sections[23].y, 19);
        assert_eq!(chunk.min_y(), -64);
        assert_eq!(chunk.max_y(), 320);
        for y in [-64, -63, -62, -61, -60, 100, 319] {
            for (x, z) in [(0, 0), (7, 9), (15, 15)] {
                let expected = match y {
                    -64 => BEDROCK, -63..=-62 => DIRT, -61 => GRASS_BLOCK, _ => AIR,
                };
                assert_eq!(chunk.block_at(x, y, z), expected, "({x},{y},{z})");
                assert_eq!(chunk.biome_at(x, y, z), BIOME_PLAINS);
                assert_eq!(chunk.sky_light_at(x, y, z), if y >= -60 { 15 } else { 0 });
                assert_eq!(chunk.block_light_at(x, y, z), 0);
            }
        }
        assert_eq!(chunk.height_surface(0, 0), -60);
        assert!(chunk.block_entities.is_empty());
        let restored = WorldChunk::from_full_chunk_nbt_with_profile(
            &chunk.to_full_chunk_nbt(), 42, DimensionProfile::FLAT,
        ).unwrap();
        for (actual, expected) in restored.sections.iter().zip(&chunk.sections) {
            assert_eq!(actual.y, expected.y);
            assert_eq!(actual.blocks, expected.blocks);
            assert_eq!(actual.biomes, expected.biomes);
            assert_eq!(actual.sky_light, expected.sky_light);
            assert_eq!(actual.block_light, expected.block_light);
        }
        assert_eq!(restored.heightmaps, chunk.heightmaps);
        let mut changed = restored;
        changed.set_block_in_section(0, -61, 0, AIR);
        assert_eq!(changed.height_surface(0, 0), -61);
        changed.set_block_in_section(0, -61, 0, GRASS_BLOCK);
        assert_eq!(changed.height_surface(0, 0), -60);
    }

    #[test]
    fn nether_chunk_uses_native_density_blocks_biomes_bounds_and_heightmaps() {
        use crate::density_dag::NetherDensitySampler;

        assert_eq!(resolve_nether_biome(0.0, 0.0), "nether_wastes");
        assert_eq!(resolve_nether_biome(0.0, -0.5), "soul_sand_valley");
        assert_eq!(resolve_nether_biome(0.4, 0.0), "crimson_forest");
        assert_eq!(resolve_nether_biome(0.0, 0.5), "warped_forest");
        assert_eq!(resolve_nether_biome(-0.5, 0.0), "basalt_deltas");

        let sampler = NetherDensitySampler::new(42).unwrap();
        assert_eq!(sampler.default_block(), Some("minecraft:netherrack"));
        assert_eq!(sampler.default_fluid(), Some("minecraft:lava"));
        assert_eq!(sampler.sea_level(), 32);
        assert_eq!(sampler.min_y(), 0);
        assert_eq!(sampler.height(), 128);

        // Native final_density oracle points from negative-X/Z chunks.
        let solid_density = sampler.sample_final_density(-137, 63, 281).unwrap();
        assert_eq!(solid_density.to_bits(), 0x3d10_15ca);
        let fluid_density = sampler.sample_final_density(-37, 31, -211).unwrap();
        assert_eq!(fluid_density.to_bits(), 0xbd93_57d6);
        assert!(solid_density > 0.0 && fluid_density <= 0.0);

        let solid_chunk = generate_nether_chunk(-9, 17, 42);
        assert_eq!((solid_chunk.min_y(), solid_chunk.max_y()), (0, 256));
        assert_eq!(solid_chunk.sections.len(), 16);
        assert_eq!(solid_chunk.sections.first().unwrap().y, 0);
        assert_eq!(solid_chunk.sections.last().unwrap().y, 15);
        assert_eq!(solid_chunk.block_at(7, 63, 9), block_id("minecraft:netherrack").unwrap());
        assert!(solid_chunk.sections[8..].iter().all(|section| section.blocks.iter().all(|&id| id == AIR)));

        let nether_biomes = ["nether_wastes", "soul_sand_valley", "crimson_forest", "warped_forest", "basalt_deltas"];
        for section in &solid_chunk.sections {
            for &biome in &section.biomes {
                assert!(nether_biomes.contains(&crate::biome_registry::name(biome)), "unexpected biome {}", crate::biome_registry::name(biome));
            }
        }
        for (lx, lz) in [(0, 0), (7, 9), (15, 15)] {
            let scanned = (0..256).rev().find(|&y| solid_chunk.block_at(lx, y, lz) != AIR).map_or(0, |y| y + 1);
            assert_eq!(solid_chunk.height_surface(lx, lz), scanned, "heightmap column ({lx},{lz})");
        }

        let fluid_chunk = generate_nether_chunk(-3, -14, 42);
        assert_eq!(fluid_chunk.block_at(11, 31, 13), LAVA);

        let restored = WorldChunk::from_full_chunk_nbt_with_profile(
            &solid_chunk.to_full_chunk_nbt(), 42, DimensionProfile::THE_NETHER,
        ).unwrap();
        assert_eq!(restored.sections.len(), 16);
        assert_eq!(restored.max_y(), 256);
        assert_eq!(restored.sections.iter().map(|section| section.blocks.as_slice()).collect::<Vec<_>>(),
                   solid_chunk.sections.iter().map(|section| section.blocks.as_slice()).collect::<Vec<_>>());
        assert_eq!(restored.sections.iter().map(|section| section.biomes.as_slice()).collect::<Vec<_>>(),
                   solid_chunk.sections.iter().map(|section| section.biomes.as_slice()).collect::<Vec<_>>());
        assert_eq!(restored.heightmaps, solid_chunk.heightmaps);
    }

    #[test]
    fn ore_gravel_feature_membership_matches_all_nether_preset_biomes() {
        for biome in ["nether_wastes", "soul_sand_valley", "crimson_forest", "warped_forest"] {
            assert!(nether_ore_gravel_biome_allowed(biome),
                "ore_gravel_nether is present in {biome}'s Native feature list");
        }
        assert!(!nether_ore_gravel_biome_allowed("basalt_deltas"),
            "basalt_deltas omits ore_gravel_nether");
    }

    #[test]
    fn nether_wastes_gravel_matches_native_surface_oracle_and_negative_samples() {
        let gravel = block_id("gravel").unwrap();
        let local = |world: i32, chunk: i32| {
            usize::try_from(world - chunk * 16).expect("oracle coordinate belongs to fixture chunk")
        };
        let native = generate_nether_chunk(-1, 2, 42);
        let seed42_oracle: [(i32, i32, i32); 18] = [
            (-16, 31, 32), (-16, 31, 33),
            (-15, 31, 32), (-15, 31, 33), (-15, 31, 34),
            (-14, 31, 32), (-14, 31, 33), (-14, 31, 34),
            (-13, 32, 32), (-13, 31, 33), (-13, 31, 34), (-13, 31, 35),
            (-12, 32, 32), (-12, 31, 33), (-12, 31, 34), (-12, 31, 35),
            (-11, 31, 32), (-11, 31, 33),
        ];
        for (x, y, z) in seed42_oracle {
            assert_eq!(native.block_at(local(x, -1), y, local(z, 2)), gravel,
                "Native seed 42 gravel at ({x},{y},{z})");
        }
        for x in -16..=-11 {
            assert_ne!(native.block_at(local(x, -1), 30, local(32, 2)), gravel,
                "Native seed 42 negative gravel sample at ({x},30,32)");
        }
        assert_eq!(native.block_at(local(-4, -1), 28, local(32, 2)), LAVA);
        assert_eq!(native.block_at(local(-4, -1), 31, local(32, 2)), LAVA);
        for y in 32..=37 {
            assert_eq!(native.block_at(local(-4, -1), y, local(32, 2)), AIR, "Native air at (-4,{y},32)");
        }

        assert_eq!(native.sections[8].blocks.iter().filter(|&&id| id != AIR).count(), 0,
            "material rules remain limited to the 0..128 noise range");
    }

    // Finite saved-chunk samples for ore_gravel_nether through the production
    // entry point. These do not establish full Nether decoration parity.
    #[test]
    fn native_production_ore_gravel_matches_two_seed_saved_samples() {
        let gravel = block_id("gravel").unwrap();
        let local = |world: i32, chunk: i32| {
            usize::try_from(world - chunk * 16).expect("oracle coordinate belongs to fixture chunk")
        };
        let second = generate_nether_chunk(10, -10, (-987_654_321i64) as u64);
        for (x, y) in [(160, 33), (160, 34), (164, 32), (164, 33), (164, 34), (164, 35)] {
            assert_eq!(second.block_at(local(x, 10), y, local(-152, -10)), gravel,
                "Native seed -987654321 gravel at ({x},{y},-152)");
        }
        assert_ne!(second.block_at(local(160, 10), 32, local(-152, -10)), gravel,
            "Native negative gravel sample at (160,32,-152)");
        assert_ne!(second.block_at(local(164, 10), 31, local(-152, -10)), gravel,
            "Native negative gravel sample at (164,31,-152)");

        // A second Native save (seed 42) supplies a negative-coordinate source
        // attempt at (-13,21,21); these target-chunk blocks are in its exact
        // size-33 candidate volume and are present as gravel in the saved MCA.
        let first = generate_nether_chunk(-1, 1, 42);
        for (x, y, z) in [(-12, 19, 18), (-12, 19, 19), (-11, 19, 18), (-11, 19, 19)] {
            assert_eq!(first.block_at(local(x, -1), y, local(z, 1)), gravel,
                "Native seed 42 gravel at ({x},{y},{z})");
        }
    }

    #[test]
    fn nether_material_context_tracks_lava_air_and_floor_depths() {
        let netherrack = block_id("netherrack").unwrap();
        let blocks = [(8, LAVA), (7, netherrack), (6, netherrack), (5, AIR), (4, netherrack)];
        let contexts = nether_column_material_contexts(0, 8, 3, |y| {
            blocks.iter().find_map(|(at, id)| (*at == y).then_some(*id)).unwrap_or(AIR)
        });
        let at = |y| contexts.iter().find(|context| context.y == y).copied().unwrap();
        assert_eq!(at(7).water_height, 9, "lava records its upper edge for the solid below");
        assert_eq!(at(7).stone_depth_above, 1);
        assert_eq!(at(7).stone_depth_below, 2, "two-block floor top");
        assert_eq!(at(6).stone_depth_above, 2);
        assert_eq!(at(6).stone_depth_below, 1, "two-block floor bottom");
        assert_eq!(at(4).stone_depth_above, 1, "air resets stone depth above");
        assert_eq!(at(4).water_height, i32::MIN, "air resets tracked fluid height");
        assert_eq!(at(4).stone_depth_below, 1, "one-block floor has depth one");

        let gravel = block_id("gravel").unwrap();
        let soul_sand = block_id("soul_sand").unwrap();
        let one_block = NetherMaterialContext { y: 33, surface_depth: 0, stone_depth_above: 1, stone_depth_below: 1, water_height: i32::MIN };
        assert_eq!(nether_wastes_material(one_block, -1.0, -0.012, soul_sand, gravel, netherrack), Some(gravel),
            "inclusive Native gravel threshold and on_floor gate");
        let y31_floor = NetherMaterialContext { y: 31, surface_depth: 1, stone_depth_above: 1, stone_depth_below: 1, water_height: i32::MIN };
        assert_eq!(nether_wastes_material(y31_floor, -1.0, 0.0, soul_sand, gravel, netherrack), Some(gravel),
            "Native y_above(absolute(31)) includes y=31");
        let y31_hole = NetherMaterialContext { surface_depth: 0, ..y31_floor };
        assert_eq!(nether_wastes_material(y31_hole, -1.0, 0.0, soul_sand, gravel, netherrack), None,
            "y=31 gravel still needs not_hole when y_above(absolute(32)) is false");
        let y32_hole = NetherMaterialContext { y: 32, surface_depth: 0, ..y31_floor };
        assert_eq!(nether_wastes_material(y32_hole, -1.0, 0.0, soul_sand, gravel, netherrack), Some(gravel),
            "Native y_above(absolute(32)) includes y=32 and bypasses not_hole");
        let under_floor = NetherMaterialContext { y: 31, surface_depth: 2, stone_depth_above: 1, stone_depth_below: 1, water_height: i32::MIN };
        assert_eq!(nether_wastes_material(under_floor, -0.012, -1.0, soul_sand, gravel, netherrack), Some(soul_sand),
            "inclusive Native soul-sand threshold");
        let soul_at_30 = NetherMaterialContext { y: 30, ..under_floor };
        assert_eq!(nether_wastes_material(soul_at_30, -0.012, -1.0, soul_sand, gravel, netherrack), Some(soul_sand),
            "Native y_above(absolute(30)) includes stone-adjusted y=30");
        let hole = NetherMaterialContext { surface_depth: 0, ..under_floor };
        assert_eq!(nether_wastes_material(hole, -0.012, -0.012, soul_sand, gravel, netherrack), Some(netherrack),
            "under_floor sequence fallback is netherrack and masks on_floor");
    }

    #[test]
    fn nether_wastes_material_pass_ignores_other_biomes_and_y_above_noise_range() {
        let sampler = crate::density_dag::NetherDensitySampler::new(42).unwrap();
        let mut sections: Vec<_> = (0..16).map(|y| WorldSection::empty(y)).collect();
        let netherrack = block_id("netherrack").unwrap();
        sections[1].set(2, 15, 3, netherrack);
        sections[8].set(2, 0, 3, netherrack);
        let wastes = crate::biome_registry::id("nether_wastes");
        let index = WorldSection::biome_index(2, 0, 3);
        sections[8].biomes[index] = wastes;

        apply_nether_material_rules(&mut sections, &sampler, 0, 0, 128).unwrap();
        assert_eq!(sections[1].get(2, 15, 3), netherrack,
            "same column's non-Wastes quart must not enter the Wastes branch");
        assert_eq!(sections[8].get(2, 0, 3), netherrack,
            "noise-range upper section at y=128 must remain outside material pass");
    }

    #[test]
    fn nether_surface_pass_applies_all_four_biome_materials_to_real_sections() {
        let sampler = crate::density_dag::NetherDensitySampler::new(42).unwrap();
        let mut sections: Vec<_> = (0..16).map(|y| WorldSection::empty(y)).collect();
        let netherrack = block_id("netherrack").unwrap();
        let cases = [(0usize, "basalt_deltas"), (4, "soul_sand_valley"),
            (8, "crimson_forest"), (12, "warped_forest")];
        for (x, biome) in cases {
            for y in 35..=40 { sections[y / 16].set(x, y % 16, 0, netherrack); }
            let index = WorldSection::biome_index(x, 8, 0);
            sections[2].biomes[index] = crate::biome_registry::id(biome);
        }
        apply_nether_material_rules(&mut sections, &sampler, 0, 0, 128).unwrap();
        for (x, biome) in cases {
            let actual = sections[2].get(x, 8, 0);
            let selector = sampler.sample_material_noise("nether_state_selector", x as i32, 0, 0).unwrap();
            let netherrack_noise = sampler.sample_material_noise("netherrack", x as i32, 0, 0).unwrap();
            let wart_noise = sampler.sample_material_noise("nether_wart", x as i32, 0, 0).unwrap();
            let expected = match biome {
                "basalt_deltas" => if selector >= 0.0 { "basalt" } else { "blackstone" },
                "soul_sand_valley" => if selector >= 0.0 { "soul_sand" } else { "soul_soil" },
                "crimson_forest" => if netherrack_noise >= 0.54 { "netherrack" } else if wart_noise >= 1.17 { "nether_wart_block" } else { "crimson_nylium" },
                "warped_forest" => if netherrack_noise >= 0.54 { "netherrack" } else if wart_noise >= 1.17 { "warped_wart_block" } else { "warped_nylium" },
                _ => unreachable!(),
            };
            assert_eq!(actual, block_id(expected).unwrap(), "{biome} at {x}");
        }
    }

    #[test]
    fn nether_generated_chunks_contain_non_wastes_surface_materials() {
        let surface_blocks = ["basalt", "blackstone", "soul_soil", "crimson_nylium", "warped_nylium"]
            .map(|name| block_id(name).unwrap());
        let mut found = false;
        for (x, z) in [(0, 0), (8, 0), (-8, 0), (0, 8), (0, -8)] {
            let chunk = generate_nether_chunk(x, z, 42);
            if chunk.sections.iter().any(|section| section.blocks.iter().any(|block| surface_blocks.contains(block))) {
                found = true;
                break;
            }
        }
        assert!(found, "real Nether chunk generation must publish biome surface blocks");
    }

    #[test]
    fn nether_generation_includes_gold_and_quartz_in_real_chunks() {
        let gold = block_id("nether_gold_ore").unwrap();
        let quartz = block_id("nether_quartz_ore").unwrap();
        let mut seen = [false; 2];
        for (x, z) in [(0, 0), (1, 0), (-1, 1)] {
            let chunk = generate_nether_chunk(x, z, 42);
            for id in chunk.sections.iter().flat_map(|section| &section.blocks) {
                if *id == gold { seen[0] = true; }
                if *id == quartz { seen[1] = true; }
            }
            if seen.iter().all(|v| *v) { break; }
        }
        assert_eq!(seen, [true, true], "gold and quartz should both appear in actual Nether chunks");
    }

    #[test]
    fn nether_generation_places_ancient_debris_in_real_chunks() {
        let debris = block_id("ancient_debris").unwrap();
        let found = [(0, 0), (1, 0), (-1, 1), (0, -1)].into_iter().any(|(x, z)| {
            generate_nether_chunk(x, z, 42).sections.iter().any(|section| section.blocks.contains(&debris))
        });
        assert!(found, "actual Nether generation should produce buried ancient debris");
    }

    #[test]
    fn nether_bedrock_gradients_match_pinned_native_two_seed_chunk_samples() {
        // Masks are exact results from isolated official 26.3 server worlds.
        // Floor bit i represents y=i; roof bit i represents y=122+i.
        let fixtures: &[(i64, i32, i32, &[(i32, i32, u8, u8)])] = &[
            (42, -9, 17, &[
                (-144, 272, 15, 56), (-139, 283, 15, 50), (-134, 276, 1, 44), (-129, 287, 9, 56),
            ]),
            (42, -3, -14, &[
                (-48, -224, 23, 40), (-43, -213, 23, 48), (-38, -220, 13, 48), (-33, -209, 15, 48),
            ]),
            (42, 5, -11, &[
                (80, -176, 7, 60), (85, -165, 15, 58), (90, -172, 11, 48), (95, -161, 3, 48),
            ]),
            (-987_654_321, 2, 3, &[
                (32, 48, 7, 56), (37, 59, 11, 36), (42, 52, 3, 48), (47, 63, 7, 58),
            ]),
            (-987_654_321, -6, 8, &[
                (-96, 128, 13, 40), (-91, 139, 11, 56), (-86, 132, 23, 60), (-81, 143, 17, 48),
            ]),
            (-987_654_321, 7, -4, &[
                (112, -64, 21, 52), (117, -53, 11, 44), (122, -60, 7, 36), (127, -49, 15, 44),
            ]),
        ];
        for &(seed, chunk_x, chunk_z, columns) in fixtures {
            let chunk = generate_nether_chunk(chunk_x, chunk_z, seed as u64);
            for &(x, z, floor_mask, roof_mask) in columns {
                let lx = (x - chunk_x * 16) as usize;
                let lz = (z - chunk_z * 16) as usize;
                for dy in 0..6 {
                    assert_eq!(chunk.block_at(lx, dy, lz) == BEDROCK,
                        floor_mask & (1 << dy) != 0,
                        "floor seed={seed} chunk=({chunk_x},{chunk_z}) pos=({x},{dy},{z})");
                    let y = 122 + dy;
                    assert_eq!(chunk.block_at(lx, y, lz) == BEDROCK,
                        roof_mask & (1 << dy) != 0,
                        "roof seed={seed} chunk=({chunk_x},{chunk_z}) pos=({x},{y},{z})");
                }
            }
        }
    }

    #[test]
    fn native_heightmaps_use_tags_fluids_and_state_overrides() {
        fn height(maps: &[(HeightmapType, Vec<i64>)], kind: HeightmapType) -> i32 {
            let data = &maps.iter().find(|(h, _)| *h == kind).unwrap().1;
            let i = 0usize; // x=0,z=0
            MIN_Y + ((data[i / 7] as u64 >> ((i % 7) * 9)) & 511) as i32
        }
        fn put(sections: &mut [WorldSection], y: i32, id: u32) {
            let yi = (y - MIN_Y) as usize;
            sections[yi / 16].set(0, yi % 16, 0, id);
        }
        let mut sections: Vec<WorldSection> = (0..SECTION_COUNT)
            .map(|i| WorldSection::empty((i as i32 + MIN_Y / 16) as i8)).collect();
        let grass = block_id("short_grass").unwrap();
        let leaves = block_id("oak_leaves").unwrap();
        let sign = block_id("oak_wall_sign").unwrap();
        put(&mut sections, -60, STONE);
        put(&mut sections, 5, grass);
        put(&mut sections, 10, WATER);
        put(&mut sections, 20, leaves);
        put(&mut sections, 40, sign);

        let default_maps = compute_heightmaps(&sections);
        assert_eq!(height(&default_maps, HeightmapType::WorldSurface), 41);
        assert_eq!(height(&default_maps, HeightmapType::OceanFloor), 21);
        assert_eq!(height(&default_maps, HeightmapType::MotionBlocking), 21);
        assert_eq!(height(&default_maps, HeightmapType::MotionBlockingNoLeaves), 11);

        let y = 40;
        let sign_state = crate::state_props::state_id_or_default(sign, &[("waterlogged", "true")]);
        let index = ((y - MIN_Y) as usize) * 256;
        let overrides = std::collections::HashMap::from([(index, sign_state)]);
        let wet_maps = compute_heightmaps_with_state_overrides(&sections, &overrides);
        assert_eq!(height(&wet_maps, HeightmapType::MotionBlocking), 41);
        assert_eq!(height(&wet_maps, HeightmapType::MotionBlockingNoLeaves), 41);
        assert_eq!(height(&wet_maps, HeightmapType::OceanFloor), 21);
    }

    #[test]
    fn updating_neighbor_column_preserves_waterlogged_cell_sharing_packed_long() {
        fn packed_height(chunk: &WorldChunk, kind: HeightmapType, x: usize, z: usize) -> i32 {
            let data = &chunk.heightmaps.iter().find(|(h, _)| *h == kind).unwrap().1;
            let i = x + z * 16;
            MIN_Y + ((data[i / 7] as u64 >> ((i % 7) * 9)) & 511) as i32
        }
        let mut sections: Vec<WorldSection> = (0..SECTION_COUNT)
            .map(|i| WorldSection::empty((i as i32 + MIN_Y / 16) as i8)).collect();
        let sign = block_id("oak_wall_sign").unwrap();
        let yi = 100 - MIN_Y;
        sections[yi as usize / 16].set(0, yi as usize % 16, 0, sign);
        let wet = crate::state_props::state_id_or_default(sign, &[("waterlogged", "true")]);
        let overrides = std::collections::HashMap::from([((yi as usize) * 256, wet)]);
        let heightmaps = compute_heightmaps_with_state_overrides(&sections, &overrides);
        let mut chunk = WorldChunk {
            x: 0, z: 0, seed: 42, sections,
            heightmaps,
            block_entities: Vec::new(),
            generated_fluid_postprocess: Vec::new(),
            native_last_update: 0,
            native_inhabited_time: 0,
            native_light_on: false,
            native_block_ticks: Some(Vec::new()),
            native_fluid_ticks: Some(Vec::new()),
        native_structures: None,
        };
        let before: Vec<i32> = HeightmapType::ALL.iter()
            .map(|kind| packed_height(&chunk, *kind, 0, 0)).collect();
        assert_eq!(packed_height(&chunk, HeightmapType::MotionBlocking, 0, 0), 101);

        // x=0 and x=1 share packed long 0, but have separate 9-bit cells.
        chunk.set_block_in_section(1, 120, 0, STONE);
        let after: Vec<i32> = HeightmapType::ALL.iter()
            .map(|kind| packed_height(&chunk, *kind, 0, 0)).collect();
        assert_eq!(after, before, "neighbor update must preserve all six heights of column A");
        assert_eq!(packed_height(&chunk, HeightmapType::WorldSurface, 1, 0), 121);
    }

    #[test]
    fn density_matches_python_reference() {
        // Values produced by work/noise_reference.py (independent Java-math
        // mirror), seed 42. 1e-6 covers the float32-vs-double rounding
        // differences between the Python and Rust Perlin implementations
        // (same tolerance as the L3 noise value-level cross-check, E23).
        let m = DensityModel::new(42);
        for (x, y, z, want) in [
            (0, 64, 0, -0.0018703690171242085),
            (0, 0, 0, 0.5220593893527984),
            (8, 63, 8, 0.03651191830635068),
            (-16, 100, 32, -0.3265942966938019),
            (100, 320, 100, -1.9518506264686586),
        ] {
            let got = m.density(x, y, z);
            assert!((got - want).abs() < 1e-6, "density({x},{y},{z}) = {got}, want {want}");
        }
        for (x, z, want) in [(0, 0, 0.20337998867034912), (8, 8, 0.560067892074585), (-16, 32, 0.4040847420692444)] {
            assert!((m.temperature(x, z) - want).abs() < 1e-6);
        }
    }

    #[test]
    fn fast_evaluator_matches_l3_density_tree() {
        let m = DensityModel::new(42);
        let tree = m.specification_tree();
        assert_eq!(tree.id_name(), "add");
        for (x, y, z) in [(0, 64, 0), (8, 63, 8), (-16, 100, 32), (5, -20, 7)] {
            let got = tree.sample(x, y, z).expect("pure tree must evaluate") as f64;
            let want = m.density(x, y, z);
            assert!((got - want).abs() < 2e-4, "tree({x},{y},{z}) = {got}, fast = {want}");
        }
    }

    fn chunk() -> WorldChunk {
        generate_chunk(0, 0, 42)
    }

    #[test]
    fn generation_is_deterministic_and_seed_sensitive() {
        let a = chunk();
        let b = generate_chunk(0, 0, 42);
        let c = generate_chunk(0, 0, 43);
        assert_eq!(a.sections.len(), SECTION_COUNT);
        assert_eq!(a.sections[0].y, -4);
        assert_eq!(a.sections[23].y, 19);
        assert_eq!(a.sections[0].blocks.len(), 4096);
        assert_eq!(a.sections[0].biomes.len(), 64);
        assert_eq!(a.sections[0].blocks, b.sections[0].blocks);
        assert_ne!(a.sections[8].blocks, c.sections[8].blocks);
        assert_eq!(a.block_at(0, MIN_Y, 0), BEDROCK);
        assert_eq!(a.block_at(0, MAX_Y - 1, 0), AIR);
    }

    #[test]
    fn surface_and_sea_level_rules() {
        let c = chunk();
        // Bedrock floor, deepslate underground, sea-level water and a real
        // non-flat surface all come out of the two-pass pipeline.
        assert_eq!(c.block_at(0, -64, 0), BEDROCK);
        assert_eq!(c.block_at(0, -40, 0), DEEPSLATE);
        let mut tops = Vec::new();
        let mut water_cells = 0;
        for z in 0..16 {
            for x in 0..16 {
                let mut top = None;
                for y in (MIN_Y..MAX_Y).rev() {
                    if is_solid(c.block_at(x, y, z)) {
                        top = Some(y);
                        break;
                    }
                }
                if let Some(t) = top {
                    tops.push(t);
                    let id = c.block_at(x, t, z);
                    assert!(matches!(id, GRASS_BLOCK | DIRT | SAND), "surface block {id} at {x},{t},{z}");
                    for y in (t + 1)..SEA_LEVEL {
                        if c.block_at(x, y, z) == WATER {
                            water_cells += 1;
                        }
                    }
                }
            }
        }
        let min = *tops.iter().min().unwrap();
        let max = *tops.iter().max().unwrap();
        assert!(max > min, "terrain must not be flat: {min}..{max}");
        assert!(min >= MIN_Y && max < MAX_Y);
        assert!(water_cells > 0, "sea level 63 must produce water columns");
    }

    #[test]
    fn heightmaps_use_vanilla_9bit_cell_layout() {
        let c = chunk();
        assert_eq!(c.heightmaps.len(), 6);
        for (_, raw) in &c.heightmaps {
            assert_eq!(raw.len(), 37); // ceil(256 / (64/9)) = 37
        }
        let client = c.heightmaps_for_client();
        assert_eq!(client.iter().map(|(id, _)| *id).collect::<Vec<_>>(), vec![1, 4, 5]);
        // Recompute WORLD_SURFACE from the blocks and compare to the packed map.
        let raw = &c.heightmaps[1].1; // WORLD_SURFACE (id 1)
        for z in 0..16usize {
            for x in 0..16usize {
                let idx = x + z * 16;
                let cell = idx / 7;
                let off = (idx - cell * 7) * 9;
                let stored = ((raw[cell] >> off) & 511) as i32;
                let expected = (MIN_Y..MAX_Y)
                    .rev()
                    .find(|y| c.block_at(x, *y, z) != AIR)
                    .map(|y| y + 1 - MIN_Y)
                    .unwrap_or(0);
                assert_eq!(stored, expected, "heightmap at {x},{z}");
            }
        }
    }

    #[test]
    fn chunk_nbt_round_trip_vanilla_palette_strategies() {
        let c = chunk();
        let sections = c.to_nbt_sections();
        assert_eq!(sections.len(), SECTION_COUNT);
        let (y, blocks, biomes, bl, sl) = chunk_nbt::section_from_nbt_typed(&sections[8].1).unwrap();
        assert_eq!(y, 4);
        let src = &c.sections[8];
        let unique_blocks = unique_ids(&src.state_ids);
        assert_eq!(blocks.entries.len(), unique_blocks.len());
        assert_eq!(blocks.values.len(), 4096);
        assert_eq!(biomes.values.len(), 64);
        for (i, v) in blocks.values.iter().enumerate() {
            assert_eq!(unique_blocks[*v as usize], src.state_ids[i], "block-state slot {i}");
        }
        assert_eq!(bl.data.len(), 2048);
        assert_eq!(sl.data.len(), 2048);
        // Full chunk NBT -> bytes -> compound -> parsed fields.
        let compound = c.to_full_chunk_nbt();
        let bytes = chunk_nbt::chunk_bytes(&compound);
        let parsed = chunk_nbt::full_chunk_from_nbt(&chunk_nbt::chunk_from_bytes(&bytes).unwrap()).unwrap();
        assert_eq!(parsed.x, 0);
        assert_eq!(parsed.z, 0);
        assert_eq!(parsed.status, "full");
        assert_eq!(parsed.data_version, Some(5023));
        assert_eq!(parsed.heightmaps.len(), 6);
        assert_eq!(parsed.sections.len(), SECTION_COUNT);
        if let Some(Tag::LongArray(hm)) = compound.get("Heightmaps").and_then(|t| match t {
            Tag::Compound(cc) => cc.get("WORLD_SURFACE"),
            _ => None,
        }) {
            assert_eq!(hm.len(), 37);
        } else {
            panic!("missing WORLD_SURFACE heightmap");
        }
    }

    #[test]
    fn native_inhabited_time_and_light_validity_round_trip_without_changing_legacy_defaults() {
        let mut native = generate_flat_chunk(0, 0, 42);
        native.native_inhabited_time = 12_345;
        native.native_light_on = true;
        let native_nbt = native.to_full_chunk_nbt();
        assert_eq!(native_nbt.get_long("InhabitedTime"), Some(12_345));
        assert_eq!(native_nbt.get_bool("isLightOn"), Some(true));

        let reopened = WorldChunk::from_full_chunk_nbt_native_with_profile(
            &native_nbt, 42, crate::terrain::DimensionProfile::OVERWORLD,
        ).unwrap();
        assert_eq!(reopened.native_inhabited_time, 12_345);
        assert!(reopened.native_light_on);
        let reserialized = reopened.to_full_chunk_nbt();
        assert_eq!(reserialized.get_long("InhabitedTime"), Some(12_345));
        assert_eq!(reserialized.get_bool("isLightOn"), Some(true));

        // The legacy facade intentionally keeps its prior 0/false behavior.
        let legacy = WorldChunk::from_full_chunk_nbt_with_profile(
            &native_nbt, 42, crate::terrain::DimensionProfile::OVERWORLD,
        ).unwrap();
        assert_eq!(legacy.native_inhabited_time, 0);
        assert!(!legacy.native_light_on);
        let legacy_nbt = legacy.to_full_chunk_nbt();
        assert_eq!(legacy_nbt.get_long("InhabitedTime"), Some(0));
        assert_eq!(legacy_nbt.get_bool("isLightOn"), Some(false));
    }

    #[test]
    fn native_structures_are_opaque_across_edit_and_legacy_stays_tolerant() {
        let mut structures = Compound::new();
        let mut starts = Compound::new();
        let mut fortress = Compound::new();
        fortress.put_string("id", "minecraft:fortress");
        fortress.put_int_array("BB", vec![0, 20, 0, 20, 60, 20]);
        let mut child = Compound::new();
        child.put_string("id", "minecraft:bridge");
        fortress.put_list("Children", vec![Tag::Compound(child)]);
        starts.put_compound("minecraft:fortress", fortress);
        let mut references = Compound::new();
        references.put_long_array("minecraft:fortress", vec![0x1234_5678]);
        let mut future = Compound::new();
        future.put_string("vendor_marker", "keep-me");
        structures.put_compound("starts", starts);
        structures.put_compound("References", references);
        structures.put_compound("future_native_field", future);

        let mut generated = generate_nether_chunk(0, 0, 42);
        generated.native_structures = Some(structures.clone());
        let input = generated.to_full_chunk_nbt();
        let mut loaded = WorldChunk::from_full_chunk_nbt_native_with_profile(
            &input, 42, crate::terrain::DimensionProfile::THE_NETHER,
        ).unwrap();
        assert_eq!(loaded.native_structures.as_ref(), Some(&structures));
        loaded.set_block_in_section(2, 100, 3, SAND);
        let saved = loaded.to_full_chunk_nbt();
        assert_eq!(saved.get_compound("structures"), Some(&structures));

        // Legacy decoding keeps its prior tolerant behavior for a bad optional
        // structures value; only the strict Native path rejects it.
        let mut malformed = generate_flat_chunk(0, 0, 42).to_full_chunk_nbt();
        malformed.put_string("structures", "not-a-compound");
        let strict_error = WorldChunk::from_full_chunk_nbt_native_with_profile(
            &malformed, 42, crate::terrain::DimensionProfile::OVERWORLD,
        ).unwrap_err();
        assert!(strict_error.contains("Native structures is not a compound"));
        let legacy = WorldChunk::from_full_chunk_nbt_with_profile(
            &malformed, 42, crate::terrain::DimensionProfile::OVERWORLD,
        ).unwrap();
        assert_eq!(legacy.native_structures, None);
    }

    // E104: the state overlay path must be byte-identical when unused, and must
    // actually change the payload when a cell is re-stated.
    #[test]
    fn state_overlay_is_byte_identical_when_empty() {
        let c = chunk();
        assert_eq!(c.chunk_data_buffer_with(|_, _, _| None), c.chunk_data_buffer());
        assert_eq!(
            c.level_chunk_payload_with(|_, _, _| None),
            c.level_chunk_payload()
        );
    }

    #[test]
    fn biome_data_buffer_matches_full_palette_oracle_for_empty_multi_and_negative_chunks() {
        let plains = crate::biome_registry::id("plains");
        let desert = crate::biome_registry::id("desert");
        let forest = crate::biome_registry::id("forest");
        let ocean = crate::biome_registry::id("ocean");
        let palette_ids = [plains, desert, forest, ocean];

        let mut varied = chunk();
        varied.sections[0].biomes.fill(plains);
        for (index, biome) in varied.sections[1].biomes.iter_mut().enumerate() {
            *biome = palette_ids[index % palette_ids.len()];
        }
        assert!(unique_ids(&varied.sections[1].biomes).len() > 1);

        let mut negative = generate_flat_chunk(-1, -1, 42);
        let empty_section = negative.sections.iter().position(|section| {
            section.blocks.iter().all(|&block| block == AIR)
        }).expect("flat chunk has an empty block section");
        for (index, biome) in negative.sections[empty_section].biomes.iter_mut().enumerate() {
            *biome = palette_ids[index % palette_ids.len()];
        }
        assert!(unique_ids(&negative.sections[empty_section].biomes).len() > 1);

        for chunk in [&varied, &negative] {
            // This is the previous production CB 13 implementation retained as
            // an oracle: `section_palettes` builds the complete block+biome pair.
            let mut full_palette_reference = Vec::new();
            for section_index in 0..chunk.sections.len() {
                let (_, _, _, _, _, biomes) = chunk.section_palettes(section_index);
                chunk_packet::write_section_palette(&mut full_palette_reference, &biomes);
            }
            let cb46_before = chunk.chunk_data_buffer();
            assert_eq!(chunk.biome_data_buffer(), full_palette_reference);
            assert_eq!(chunk.chunk_data_buffer(), cb46_before,
                "building CB 13 biome bytes must not change the CB 46 section data");
        }
    }

    #[test]
    fn state_overlay_rewrites_the_overridden_cell() {
        let c = chunk();
        let plain = c.chunk_data_buffer();
        // 4930 = `wall_torch[facing=east]`; put it into an air cell.
        let overlaid = c.chunk_data_buffer_with(|x, y, z| {
            if (x, y, z) == (0, 64, 0) {
                Some(4930)
            } else {
                None
            }
        });
        assert_ne!(plain, overlaid, "overlay must change the payload");
        // And the overridden state must actually appear in a section palette
        // (that is what the client decodes) — not just change the bytes.
        let mut off = 0;
        let mut seen = false;
        for _ in 0..SECTION_COUNT {
            let (_ne, _fl, blocks, _bio) = chunk_packet::read_section(&overlaid, &mut off);
            if blocks.entry_ids.contains(&4930) {
                seen = true;
            }
        }
        assert!(seen, "state 4930 must be in the decoded section palette");
        // Dropping the override restores the original bytes.
        assert_eq!(
            c.chunk_data_buffer_with(|x, y, z| {
                if (x, y, z) == (0, 64, 0) {
                    None
                } else {
                    None
                }
            }),
            plain
        );
    }

    #[test]
    fn chunk_packet_bytes_round_trip() {
        let c = chunk();
        let buffer = c.chunk_data_buffer();
        let mut off = 0;
        for si in 0..SECTION_COUNT {
            let (non_empty, fluids, b, bio) = chunk_packet::read_section(&buffer, &mut off);
            let (_, _, _, _, src_blocks, src_biomes) = c.section_palettes(si);
            assert_eq!((non_empty, fluids), c.sections[si].counts());
            // blocks: >= 4 bits (Strategy.createForBlockStates); biomes: 0..3.
            assert!(b.bits == 0 || b.bits >= 4, "block bits {}", b.bits);
            assert!(bio.bits <= 3, "biome bits {}", bio.bits);
            // Section palettes now already contain exact Native state IDs.
            assert_eq!(b.entry_ids, src_blocks.entry_ids);
            assert_eq!(b.values, src_blocks.values);
            assert_eq!(bio.entry_ids, src_biomes.entry_ids);
            assert_eq!(bio.values, src_biomes.values);
        }
        assert_eq!(off, buffer.len());
        // Re-encode and compare byte-for-byte.
        let mut again = Vec::new();
        for si in 0..SECTION_COUNT {
            let (non_empty, fluids, _, _, blocks, biomes) = c.section_palettes(si);
            chunk_packet::write_section(&mut again, non_empty, fluids, &blocks, &biomes);
        }
        assert_eq!(again, buffer);
    }

    #[test]
    fn level_chunk_payload_is_self_consistent() {
        let c = chunk();
        let payload = c.level_chunk_payload();
        assert_eq!(i32::from_be_bytes(payload[0..4].try_into().unwrap()), 0);
        assert_eq!(i32::from_be_bytes(payload[4..8].try_into().unwrap()), 0);
        let mut off = 8usize;
        let maps = chunk_packet::read_heightmaps(&payload, &mut off);
        assert_eq!(maps, c.heightmaps_for_client());
        let len = p::read_varint(&payload, &mut off) as usize;
        assert_eq!(payload[off..off + len], c.chunk_data_buffer());
        off += len;
        assert_eq!(p::read_varint(&payload, &mut off), 0); // block entities
        let light = chunk_packet::read_light_data(&payload, &mut off);
        assert_eq!(light.sky_updates.len(), SECTION_COUNT);
        let wire_section_mask = ((1u64 << SECTION_COUNT) - 1) << 1;
        assert_eq!(light.sky_y_mask, wire_section_mask);
        assert_eq!(light.sky_y_mask & 1, 0, "bit 0 is lower padding");
        assert_eq!(light.sky_y_mask & (1u64 << (SECTION_COUNT + 1)), 0, "bit 25 is upper padding");
        // E91 (M4-2): non-empty block-light layers are shipped, the rest are
        // advertised via empty_block_y_mask (vanilla LightUpdatePacketData).
        assert_eq!(light.block_updates.len(), light.block_y_mask.count_ones() as usize);
        assert_eq!(light.block_y_mask | light.empty_block_y_mask, wire_section_mask);
        assert_eq!(light.block_y_mask & light.empty_block_y_mask, 0);
        assert_eq!((light.block_y_mask | light.empty_block_y_mask) & 1, 0);
        assert_eq!((light.block_y_mask | light.empty_block_y_mask) & (1u64 << (SECTION_COUNT + 1)), 0);
        assert!(light.block_updates.iter().all(|l| l.len() == 2048));
        assert_eq!(off, payload.len());
        // Re-encode + compare (byte-level end-to-end).
        assert_eq!(c.level_chunk_payload(), payload);
        assert_eq!(packet_id(PacketDirection::Clientbound, "level_chunk_with_light"), Some(46));
        assert_eq!(packet_id(PacketDirection::Clientbound, "chunk_batch_start"), Some(12));
        assert_eq!(packet_id(PacketDirection::Clientbound, "chunk_batch_finished"), Some(11));
    }

    #[test]
    fn level_chunk_payload_decodes_native_trapped_chest_entry_before_light() {
        let mut c = chunk();
        c.x = -3;
        c.z = -1;
        let entry = chunk_packet::ChunkBlockEntityInfo {
            pos: (-42, 82, -3),
            type_id: chunk_packet::BLOCK_ENTITY_TRAPPED_CHEST_TYPE,
        };
        let payload = c.level_chunk_payload_with_block_entities(&[entry]);
        assert_eq!(i32::from_be_bytes(payload[0..4].try_into().unwrap()), -3);
        assert_eq!(i32::from_be_bytes(payload[4..8].try_into().unwrap()), -1);
        let mut off = 8usize;
        let _ = chunk_packet::read_heightmaps(&payload, &mut off);
        let chunk_len = p::read_varint(&payload, &mut off) as usize;
        off += chunk_len;
        assert_eq!(p::read_varint(&payload, &mut off), 1);
        assert_eq!(payload[off], 0x6d); // packed local X/Z
        off += 1;
        assert_eq!(i16::from_be_bytes(payload[off..off + 2].try_into().unwrap()), 82);
        off += 2;
        assert_eq!(p::read_varint(&payload, &mut off), 2); // trapped_chest registry id
        assert_eq!(payload[off], 0); // Optional.empty tag, as in native 26.3 bytes
        off += 1;
        let light = chunk_packet::read_light_data(&payload, &mut off);
        assert_eq!(light.sky_updates.len(), SECTION_COUNT);
        assert_eq!(off, payload.len());
    }

    #[test]
    fn nether_profile_payload_omits_sky_light_and_overworld_default_is_unchanged() {
        let nether = generate_nether_chunk(0, 0, 42);
        let light = nether.light_data_with_profile(DimensionProfile::THE_NETHER);
        assert_eq!(light.sky_y_mask, 0);
        assert!(light.sky_updates.is_empty());
        assert_eq!(light.empty_sky_y_mask, 0);
        assert_eq!(light.block_y_mask | light.empty_block_y_mask,
            ((1u64 << nether.sections.len()) - 1) << 1);

        let payload = nether.level_chunk_payload_with_profile(DimensionProfile::THE_NETHER);
        let mut off = 8usize;
        let _ = chunk_packet::read_heightmaps(&payload, &mut off);
        off += p::read_varint(&payload, &mut off) as usize;
        let block_entity_count = p::read_varint(&payload, &mut off);
        for _ in 0..block_entity_count {
            off += 1 + 2;
            let _ = p::read_varint(&payload, &mut off);
            off += 1;
        }
        let wire_light = chunk_packet::read_light_data(&payload, &mut off);
        assert_eq!(wire_light.sky_y_mask, 0);
        assert!(wire_light.sky_updates.is_empty());
        assert_eq!(off, payload.len());

        let overworld = chunk();
        let mut default_light_bytes = Vec::new();
        chunk_packet::write_light_data(&mut default_light_bytes, &overworld.light_data());
        let mut profiled_light_bytes = Vec::new();
        chunk_packet::write_light_data(
            &mut profiled_light_bytes,
            &overworld.light_data_with_profile(DimensionProfile::OVERWORLD),
        );
        assert_eq!(default_light_bytes, profiled_light_bytes);
        assert_eq!(overworld.level_chunk_payload(),
            overworld.level_chunk_payload_with_profile(DimensionProfile::OVERWORLD));
    }

    #[test]
    fn generated_chunk_carries_real_block_light() {
        // E91: the light packet must carry a real emitter and propagate into
        // neighbouring cells. Keep the fixture independent from whichever
        // rare structure happens to start in the generated chunk.
        let mut c = chunk();
        let torch = block_id("torch").unwrap();
        c.set_block_in_section(8, 100, 8, torch);
        crate::light_engine::recompute(&mut c.sections);
        let data = c.light_data();
        assert_ne!(data.block_y_mask, 0, "generated chunk must ship block-light layers");
        let torch_section = ((100 - MIN_Y) / 16) as usize;
        let torch_wire_bit = 1u64 << (torch_section + 1);
        assert_ne!(data.block_y_mask & torch_wire_bit, 0, "torch section uses its padded wire bit");
        assert_eq!(data.block_y_mask & 1, 0, "bit 0 is lower padding");
        assert_eq!(data.block_y_mask & (1u64 << (SECTION_COUNT + 1)), 0, "bit 25 is upper padding");
        assert!(!data.block_updates.is_empty());
        let mut sources = 0usize;
        let mut lit_cells = 0usize;
        let mut kinds = std::collections::BTreeSet::new();
        for section in &c.sections {
            for sy in 0..16usize {
                for z in 0..16usize {
                    for x in 0..16usize {
                        let id = section.blocks[(sy << 8) | (z << 4) | x];
                        let emission = crate::light_engine::emission_for_block(id);
                        let got = section.block_light.get(x as u8, sy as u8, z as u8);
                        if emission > 0 {
                            sources += 1;
                            kinds.insert(block_name(id));
                            assert_eq!(got, emission, "source cell must carry its full emission");
                        } else if got > 0 {
                            lit_cells += 1; // proof that BFS actually propagated
                        }
                    }
                }
            }
        }
        eprintln!("E91 generated sources: {sources} cells, kinds = {kinds:?}, lit non-source cells = {lit_cells}");
        assert!(sources > 0, "generated chunk should contain light-emitting blocks");
        assert!(lit_cells > 0, "at least one non-emitting cell must be lit by BFS propagation");
    }

    #[test]
    fn vanilla_dag_query_matches_pinned_final_density() {
        let d = VanillaDensity::new(42).unwrap();
        for (x, y, z, want) in [
            (0, 64, 0, -0.1689277f32),
            (0, 0, 0, 0.05925376),
            (8, 63, 8, -0.14361641),
            (16, 100, -32, -0.45833334),
        ] {
            let got = d.final_density(x, y, z).unwrap();
            assert!((got - want).abs() < 1e-6, "final_density({x},{y},{z}) = {got}");
        }
        // The full DAG and the L6 bounded model are genuinely different
        // density sources (this is why L6 is still labelled an approximation).
        let bounded = DensityModel::new(42);
        let a = d.final_density(0, 64, 0).unwrap() as f64;
        let b = bounded.density(0, 64, 0);
        assert!((a - b).abs() > 1e-3, "DAG {a} unexpectedly equals bounded model {b}");
    }

    #[test]
    fn vanilla_dag_surface_heights_are_consistent_and_in_range() {
        let t = std::time::Instant::now();
        let h = vanilla_surface_heights(42, 0, 0).unwrap();
        eprintln!("vanilla surface heights: {}..{}, 256 cols in {:?}",
                  h.iter().min().unwrap(), h.iter().max().unwrap(), t.elapsed());
        assert_eq!(h.len(), 256);
        for v in &h {
            assert!((MIN_Y..MAX_Y).contains(v), "surface height {v} out of range");
        }
        // Same seed → identical column set; a different seed changes terrain.
        assert_eq!(h, vanilla_surface_heights(42, 0, 0).unwrap());
        assert_ne!(h, vanilla_surface_heights(43, 0, 0).unwrap());
    }

    /// E42: the emitted chunk's solid/air decisions come from the complete
    /// `final_density` volume (E41), not from `DensityModel`.
    #[test]
    fn default_terrain_matches_final_density_volume() {
        use crate::density_dag::DensityVolume;
        let c = chunk();
        let vanilla = VanillaDensity::new(42).unwrap();
        let v = DensityVolume::blocks(16, HEIGHT, 16, 0, MIN_Y, 0).unwrap();
        let densities = vanilla.world.sample_volume_router("final_density", &v).unwrap();
        assert_eq!(densities.len(), 16 * HEIGHT as usize * 16);
        for (lx, lz, yi) in [(0, 0, 0), (0, 0, 64), (7, 9, 127), (15, 15, 383), (3, 11, 200)] {
            let density = densities[v.index_unchecked(lx, yi, lz)];
            let id = c.block_at(lx as usize, MIN_Y + yi, lz as usize);
            // Material rules may replace stone with grass/dirt/bedrock/deepslate,
            // but they never change solidity.
            assert_eq!(
                is_solid(id), is_solid_density(density),
                "({lx},{},{lz}) block={id} density={density}", MIN_Y + yi,
            );
        }
    }

    /// Manual oracle export used by E181 to compare raw climate inputs before
    /// biome selection. Run with `cargo test --release export_seed42_chunk00_climate_roots
    /// -- --ignored --nocapture` and retain only E181_RUST_ROOT rows.
    #[test]
    #[ignore = "manual vanilla oracle export"]
    fn export_seed42_chunk00_climate_roots() {
        use crate::density_dag::DensityVolume;
        let vanilla = VanillaDensity::new(42).expect("datapack compiles");
        let volume = DensityVolume::new(4, HEIGHT / 4, 4, 0, MIN_Y, 0, 4, 4, 4)
            .expect("valid quart volume");
        let roots = ["temperature", "vegetation", "continents", "erosion", "depth", "ridges"];
        let samples: Vec<Vec<f32>> = roots.iter().map(|root| {
            vanilla.world.sample_volume_router(root, &volume)
                .unwrap_or_else(|error| panic!("{root}: {error}"))
        }).collect();
        for zq in 0..4 {
            for xq in 0..4 {
                for y_index in 0..(HEIGHT / 4) {
                    let index = volume.index_unchecked(xq, y_index, zq);
                    let yq = MIN_Y / 4 + y_index;
                    let bits: Vec<String> = samples.iter()
                        .map(|root| format!("{:08x}", root[index].to_bits()))
                        .collect();
                    println!("E181_RUST_ROOT {xq} {yq} {zq} {}", bits.join(" "));
                }
            }
        }
    }

    /// Export block-resolution `final_density` for a direct official doFill
    /// comparison. Output order is z, x, then ascending absolute Y, f32 LE.
    #[test]
    #[ignore = "manual vanilla oracle export"]
    fn export_seed42_chunk00_final_density() {
        use crate::density_dag::DensityVolume;
        use std::io::Write;
        let output = std::env::var("MC_E182_DENSITY_OUTPUT")
            .expect("set MC_E182_DENSITY_OUTPUT to an isolated evidence path");
        let vanilla = VanillaDensity::new(42).expect("datapack compiles");
        let volume = DensityVolume::blocks(16, HEIGHT, 16, 0, MIN_Y, 0)
            .expect("valid block volume");
        let values = vanilla.world.sample_volume_router("final_density", &volume)
            .expect("final_density volume evaluates");
        assert_eq!(values.len(), 98_304);
        let mut writer = std::io::BufWriter::new(std::fs::File::create(output).unwrap());
        for z in 0..16 {
            for x in 0..16 {
                for yi in 0..HEIGHT {
                    let value = values[volume.index_unchecked(x, yi, z)];
                    writer.write_all(&value.to_le_bytes()).unwrap();
                }
            }
        }
        writer.flush().unwrap();
    }

    /// Export the exact vanilla vertical-gradient decision inputs' result for
    /// comparison with the official post-buildSurface snapshot.
    #[test]
    #[ignore = "manual vanilla oracle export"]
    fn export_seed42_chunk00_bedrock_floor_mask() {
        use std::io::Write;
        let output = std::env::var("MC_E184_BEDROCK_OUTPUT")
            .expect("set MC_E184_BEDROCK_OUTPUT to an isolated evidence path");
        let factory = material_rule_random_factory(42, "minecraft:bedrock_floor");
        let mut writer = std::io::BufWriter::new(std::fs::File::create(output).unwrap());
        for z in 0..16 {
            for x in 0..16 {
                for y in MIN_Y..MIN_Y + 6 {
                    writer.write_all(&[u8::from(vanilla_bedrock_floor(
                        factory, x, y, z, MIN_Y,
                    ))]).unwrap();
                }
            }
        }
        writer.flush().unwrap();
    }

    /// Export the exact deepslate vertical-gradient decisions for the eight
    /// block layers checked against the official post-buildSurface snapshot.
    #[test]
    #[ignore = "manual vanilla oracle export"]
    fn export_seed42_chunk00_deepslate_gradient_mask() {
        use std::io::Write;
        let output = std::env::var("MC_E185_DEEPSLATE_OUTPUT")
            .expect("set MC_E185_DEEPSLATE_OUTPUT to an isolated evidence path");
        let factory = material_rule_random_factory(42, "minecraft:deepslate");
        let mut writer = std::io::BufWriter::new(std::fs::File::create(output).unwrap());
        for z in 0..16 {
            for x in 0..16 {
                for y in 0..8 {
                    writer.write_all(&[u8::from(vanilla_deepslate_gradient(
                        factory, x, y, z,
                    ))]).unwrap();
                }
            }
        }
        writer.flush().unwrap();
    }

    /// The switch really happened, and both terrain sources stay deterministic.
    #[test]
    fn dag_default_differs_from_bounded_model_and_is_deterministic() {
        let c = chunk();
        let bounded = generate_chunk_bounded(0, 0, 42);
        assert_ne!(c.sections[8].blocks, bounded.sections[8].blocks,
                   "default terrain must no longer be the bounded model");
        assert_eq!(c.chunk_data_buffer(), generate_chunk(0, 0, 42).chunk_data_buffer());
        assert_ne!(c.chunk_data_buffer(), generate_chunk(0, 0, 43).chunk_data_buffer());
        assert_eq!(bounded.sections[8].blocks,
                   generate_chunk_bounded(0, 0, 42).sections[8].blocks);
    }

    /// seed 42 / chunk(0,0) is a fully submerged ocean chunk in the vanilla
    /// DAG: the water surface is flat at sea level (y=62), but the solid floor
    /// underneath must still have real relief (29..59 measured).
    #[test]
    fn dag_terrain_has_solid_relief_under_flat_water() {
        let c = chunk();
        let mut solid = Vec::new();
        let mut non_air = Vec::new();
        for z in 0..16usize {
            for x in 0..16usize {
                let (mut s, mut a) = (None, None);
                for y in (MIN_Y..MAX_Y).rev() {
                    let id = c.block_at(x, y, z);
                    if a.is_none() && id != AIR { a = Some(y); }
                    if s.is_none() && is_solid(id) { s = Some(y); }
                    if a.is_some() && s.is_some() { break; }
                }
                solid.push(s.unwrap());
                non_air.push(a.unwrap());
            }
        }
        assert_eq!(solid.len(), 256);
        let (min, max) = (*solid.iter().min().unwrap(), *solid.iter().max().unwrap());
        assert!(max - min >= 10, "solid relief {min}..{max}");
        assert_eq!((min, max), (29, 59), "seed 42 chunk(0,0) solid top range");
        assert!(non_air.iter().all(|y| *y == SEA_LEVEL - 1), "flat sea surface at 62");
    }
}

