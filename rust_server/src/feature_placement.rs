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
        entity.data.put_string("LootTable", "minecraft:chests/igloo");
        entity.data.put_long("LootTableSeed", 0);
    } else {
        let mut data = Compound::new();
        data.put_string("id", "minecraft:chest");
        data.put_string("LootTable", "minecraft:chests/igloo");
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
        assert_eq!(entities[0].data.get_string("LootTable"), Some("minecraft:chests/igloo"));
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

