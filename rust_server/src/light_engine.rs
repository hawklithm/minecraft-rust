//! E91 / M4-2: chunk-local BLOCK light solver.
//!
//! `lighting.rs` owns the *rules* (emission values, dampening overrides,
//! `getRawBrightness`); this module owns the *propagation* that was still
//! missing.  Before E91 `WorldChunk::light_data` sent `block_y_mask = 0` and
//! 24 empty block-light layers, so caves, water and anything a player lit up
//! stayed pitch black on the client.
//!
//! ## Evidence (decompiled server-26.3.jar)
//!
//! - `LightEngine.java` L23-24: `MAX_LEVEL = 15`, `MIN_OPACITY = 1`.
//! - `LightEngine.java` L88-90: `getOpacity(state) = max(1, state.getLightDampening())`.
//! - `BlockLightEngine.java` `propagateLightSources`: every block with
//!   `state.getLightEmission() > 0` is enqueued with that emission as its
//!   starting level.
//! - `BlockLightEngine.java` `propagateIncrease`: for each of the six
//!   `PROPAGATION_DIRECTIONS`, `newToLevel = fromLevel - getOpacity(toState)`;
//!   the neighbour is updated and re-enqueued only when
//!   `newToLevel > toLevel` (and only while `newToLevel > 1`).
//! - `BlockBehaviour.java` L302-306: `getLightDampening` base rule
//!   `isSolidRender ? 15 : propagatesSkylightDown ? 0 : 1`; the only 15
//!   overrides are `light_dampening_data.rs` (14 leaves + tinted glass).
//! - `ClientboundLightUpdatePacketData.STREAM_CODEC`: four BitSets followed
//!   by the sky / block `DataLayer` lists — see `chunk_packet.rs`.
//!
//! ## Bounded approximation (documented, same class as the sky-light model)
//!
//! The solver is **per chunk**: propagation stops at the chunk's X/Z border
//! and at the world's Y border, because this world model has no
//! `LightChunkGetter` / neighbouring light storage.  Cross-border light seams
//! are therefore possible, exactly like the existing sky-light boundary.  The
//! `shapeOccludes` face-shape test is also omitted: our block model has no
//! voxel shapes, so a solid cell is treated as fully opaque (dampening 15).
//! Emission kinds that need a block entity are resolved from their default
//! state (`lit = false`, `level = 15`, one candle/pickle, charge 0), matching
//! `LightingRules::emission`.

use crate::chunk_nbt::DataLayer;
use crate::worldgen::{WorldSection, SECTION_COUNT};
use std::sync::OnceLock;

const WIDTH: usize = 16;
const SECTION_HEIGHT: usize = 16;
const WORLD_CELLS_Y: usize = SECTION_COUNT * SECTION_HEIGHT; // 384
const CELLS: usize = WIDTH * WIDTH * WORLD_CELLS_Y; // 98 304

/// `DataLayer` / `PalettedContainer` cell order: `(y << 8) | (z << 4) | x`.
/// Here `y` is the world-relative Y (0 .. 384), matching `MIN_Y = -64`.
#[inline]
fn cell_index(x: usize, y: usize, z: usize) -> usize {
    (y << 8) | (z << 4) | x
}

static EMISSION_TABLE: OnceLock<Vec<u8>> = OnceLock::new();
static OPACITY_TABLE: OnceLock<Vec<u8>> = OnceLock::new();

fn build_emission_table() -> Vec<u8> {
    crate::blocks_data::BLOCK_DATA
        .iter()
        .map(|(path, _, _)| {
            crate::lighting::LIGHTING
                // Default block state: an unlit furnace emits 0, a placed
                // `light` block is at level 15, candles are unlit, etc.
                .emission(path, false, 15, 1, false, 1, 0)
                .unwrap_or(0)
                .min(crate::lighting::MAX_LIGHT_LEVEL)
        })
        .collect()
}

fn build_opacity_table() -> Vec<u8> {
    crate::blocks_data::BLOCK_DATA
        .iter()
        .enumerate()
        .map(|(id, (path, _, _))| {
            if let Some((_, v)) = crate::light_dampening_data::DAMPENING_OVERRIDES
                .iter()
                .find(|(p, _)| *p == *path)
            {
                return (*v).max(crate::lighting::MIN_OPACITY);
            }
            // Base rule with the bounded solid model from worldgen: only
            // air / water / lava are non-solid-render here.
            if crate::worldgen::is_solid(id as u32) {
                crate::lighting::MAX_LIGHT_LEVEL
            } else {
                crate::lighting::MIN_OPACITY
            }
        })
        .collect()
}

/// Vanilla `state.getLightEmission()` for a numeric block id.  `BLOCK_DATA`
/// is indexed by the same vanilla registry id the chunk palette uses.
pub fn emission_for_block(id: u32) -> u8 {
    let table = EMISSION_TABLE.get_or_init(build_emission_table);
    table.get(id as usize).copied().unwrap_or(0)
}

/// Vanilla `LightEngine.getOpacity(state) = max(1, getLightDampening())`.
pub fn opacity_for_block(id: u32) -> u8 {
    let table = OPACITY_TABLE.get_or_init(build_opacity_table);
    table.get(id as usize).copied().unwrap_or(crate::lighting::MIN_OPACITY)
}

/// Solve the block-light field for one chunk.  Returns `CELLS` nibbles
/// indexed by `cell_index(x, world_relative_y, z)`.
///
/// Level-descending bucket BFS is equivalent to vanilla's
/// `DynamicGraphMinFixedPoint` increase queue for a *static* field: a cell's
/// value only ever increases, and `newLevel < fromLevel` always holds because
/// opacity >= 1, so a lower level can never invalidate a higher one.
pub fn solve(sections: &[WorldSection]) -> Vec<u8> {
    assert_eq!(sections.len(), SECTION_COUNT, "light solver needs a full chunk column");
    let mut light = vec![0u8; CELLS];
    let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); 16];

    // 1. `propagateLightSources`: every emitting block starts at its emission.
    for gy in 0..WORLD_CELLS_Y {
        let section = &sections[gy / SECTION_HEIGHT];
        let sy = gy % SECTION_HEIGHT;
        for z in 0..WIDTH {
            for x in 0..WIDTH {
                let id = section.blocks[(sy << 8) | (z << 4) | x];
                let emission = emission_for_block(id);
                if emission > 0 {
                    let idx = cell_index(x, gy, z);
                    light[idx] = emission;
                    buckets[emission as usize].push(idx);
                }
            }
        }
    }

    // 2. `propagateIncrease` in level order.
    for level in (1..=15usize).rev() {
        // Taking the bucket is safe: every enqueue below has `new < level`.
        let queue = std::mem::take(&mut buckets[level]);
        for idx in queue {
            if light[idx] != level as u8 {
                continue; // superseded by a stronger source
            }
            let x = idx & 15;
            let z = (idx >> 4) & 15;
            let gy = idx >> 8;
            let mut visit = |nx: usize, ny: usize, nz: usize, light: &mut Vec<u8>, buckets: &mut Vec<Vec<usize>>| {
                let nidx = cell_index(nx, ny, nz);
                let nid = sections[ny / SECTION_HEIGHT].blocks
                    [((ny % SECTION_HEIGHT) << 8) | (nz << 4) | nx];
                let opacity = opacity_for_block(nid);
                let new_level = (level as u8).saturating_sub(opacity);
                if new_level > light[nidx] {
                    light[nidx] = new_level;
                    if new_level > 1 {
                        buckets[new_level as usize].push(nidx);
                    }
                }
            };
            if x > 0 { visit(x - 1, gy, z, &mut light, &mut buckets); }
            if x + 1 < WIDTH { visit(x + 1, gy, z, &mut light, &mut buckets); }
            if z > 0 { visit(x, gy, z - 1, &mut light, &mut buckets); }
            if z + 1 < WIDTH { visit(x, gy, z + 1, &mut light, &mut buckets); }
            if gy > 0 { visit(x, gy - 1, z, &mut light, &mut buckets); }
            if gy + 1 < WORLD_CELLS_Y { visit(x, gy + 1, z, &mut light, &mut buckets); }
        }
    }
    light
}

/// Write a solved field into the chunk's `DataLayer` storage (2048 bytes per
/// section, low nibble first — `chunk_nbt::DataLayer::set`).
pub fn apply_to_sections(sections: &mut [WorldSection], light: &[u8]) {
    assert_eq!(sections.len(), SECTION_COUNT);
    assert_eq!(light.len(), CELLS);
    for (si, section) in sections.iter_mut().enumerate() {
        section.block_light = DataLayer::empty();
        for sy in 0..SECTION_HEIGHT {
            for z in 0..WIDTH {
                for x in 0..WIDTH {
                    let v = light[cell_index(x, si * SECTION_HEIGHT + sy, z)];
                    if v != 0 {
                        section.block_light.set(x as u8, sy as u8, z as u8, v);
                    }
                }
            }
        }
    }
}

/// Recompute the whole chunk's block light in place (generation + runtime
/// block changes).
pub fn recompute(sections: &mut [WorldSection]) {
    let light = solve(sections);
    apply_to_sections(sections, &light);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worldgen;

    fn empty_column() -> Vec<WorldSection> {
        (0..SECTION_COUNT)
            .map(|i| WorldSection::empty((i as i32 + worldgen::MIN_Y / 16) as i8))
            .collect()
    }

    fn put(sections: &mut [WorldSection], x: usize, y: usize, z: usize, id: u32) {
        sections[y / 16].blocks[((y % 16) << 8) | (z << 4) | x] = id;
    }

    fn at(light: &[u8], x: usize, y: usize, z: usize) -> u8 {
        light[cell_index(x, y, z)]
    }

    #[test]
    fn emission_table_matches_vanilla_light_levels() {
        assert_eq!(emission_for_block(worldgen::LAVA), 15);
        assert_eq!(emission_for_block(worldgen::block_id("minecraft:torch").unwrap()), 14);
        assert_eq!(emission_for_block(worldgen::block_id("minecraft:glowstone").unwrap()), 15);
        assert_eq!(emission_for_block(worldgen::block_id("minecraft:sea_lantern").unwrap()), 15);
        assert_eq!(emission_for_block(worldgen::STONE), 0);
        assert_eq!(emission_for_block(worldgen::WATER), 0);
        // LitOnly kinds default to unlit, exactly like a freshly placed furnace.
        assert_eq!(emission_for_block(worldgen::block_id("minecraft:furnace").unwrap()), 0);
    }

    #[test]
    fn opacity_is_clamped_to_at_least_one() {
        assert_eq!(opacity_for_block(worldgen::AIR), 1);
        assert_eq!(opacity_for_block(worldgen::WATER), 1);
        assert_eq!(opacity_for_block(worldgen::LAVA), 1);
        assert_eq!(opacity_for_block(worldgen::STONE), 15);
        assert_eq!(opacity_for_block(worldgen::block_id("minecraft:oak_leaves").unwrap()), 1);
        assert_eq!(opacity_for_block(worldgen::block_id("minecraft:tinted_glass").unwrap()), 15);
    }

    #[test]
    fn single_source_falls_off_by_one_per_air_cell() {
        let mut sections = empty_column();
        let glowstone = worldgen::block_id("minecraft:glowstone").unwrap();
        put(&mut sections, 8, 100, 8, glowstone);
        let light = solve(&sections);
        assert_eq!(at(&light, 8, 100, 8), 15);
        assert_eq!(at(&light, 8, 101, 8), 14);
        assert_eq!(at(&light, 8, 99, 8), 14);
        assert_eq!(at(&light, 9, 100, 8), 14);
        assert_eq!(at(&light, 8, 100, 9), 14);
        assert_eq!(at(&light, 8, 114, 8), 1); // 14 cells away
        assert_eq!(at(&light, 8, 115, 8), 0); // 15 cells away
        assert_eq!(at(&light, 8, 200, 8), 0);
    }

    #[test]
    fn solid_block_stops_propagation() {
        let mut sections = empty_column();
        put(&mut sections, 8, 100, 8, worldgen::block_id("minecraft:glowstone").unwrap());
        // Seal the whole layer above the source: light cannot go around it
        // inside this chunk, so every cell above stays dark.
        for x in 0..WIDTH {
            for z in 0..WIDTH {
                put(&mut sections, x, 101, z, worldgen::STONE);
            }
        }
        let light = solve(&sections);
        assert_eq!(at(&light, 8, 101, 8), 0); // 15 - 15 = 0
        assert_eq!(at(&light, 8, 102, 8), 0); // no diffraction path
        assert_eq!(at(&light, 8, 100, 9), 14); // sideways still lit
    }

    #[test]
    fn light_diffracts_around_a_single_solid_block() {
        // Vanilla propagates in all six directions; a lone stone block only
        // darkens its own cell, its upper neighbour is reached from the side.
        let mut sections = empty_column();
        put(&mut sections, 8, 100, 8, worldgen::LAVA);
        put(&mut sections, 8, 101, 8, worldgen::STONE);
        let light = solve(&sections);
        assert_eq!(at(&light, 8, 101, 8), 0);
        let above = at(&light, 8, 102, 8);
        assert!(above > 0 && above < 14, "diffracted level was {above}");
    }

    #[test]
    fn two_sources_take_the_maximum() {
        let mut sections = empty_column();
        let torch = worldgen::block_id("minecraft:torch").unwrap();
        put(&mut sections, 8, 100, 8, torch); // 14
        put(&mut sections, 8, 104, 8, worldgen::block_id("minecraft:glowstone").unwrap()); // 15
        let light = solve(&sections);
        assert_eq!(at(&light, 8, 100, 8), 14);
        assert_eq!(at(&light, 8, 104, 8), 15);
        // Midpoint: max(14-2, 15-2) = 13.
        assert_eq!(at(&light, 8, 102, 8), 13);
    }

    #[test]
    fn propagation_stops_at_chunk_border_and_world_bottom() {
        let mut sections = empty_column();
        put(&mut sections, 0, 0, 8, worldgen::LAVA);
        let light = solve(&sections);
        assert_eq!(at(&light, 0, 0, 8), 15);
        assert_eq!(at(&light, 1, 0, 8), 14);
        assert_eq!(at(&light, 0, 1, 8), 14);
        // No panic / no wrap to the opposite border.
        assert_eq!(at(&light, 15, 0, 8), 0);
    }

    #[test]
    fn apply_to_sections_round_trips_through_data_layer() {
        let mut sections = empty_column();
        put(&mut sections, 8, 100, 8, worldgen::LAVA);
        recompute(&mut sections);
        assert_eq!(sections[100 / 16].block_light.get(8, (100 % 16) as u8, 8), 15);
        assert_eq!(sections[101 / 16].block_light.get(8, (101 % 16) as u8, 8), 14);
        assert_eq!(sections[0].block_light.get(0, 0, 0), 0);
    }
}
