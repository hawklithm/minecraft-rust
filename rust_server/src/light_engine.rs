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
//! Generation uses the **per chunk** solver because neighboring chunks do
//! not exist yet. Runtime block light uses a loaded-neighborhood window and
//! treats unloaded chunks as propagation barriers; chunk insertion triggers
//! a fresh solve for the newly connected loaded neighborhood. Sky light has a
//! separate region/local policy. The
//! `shapeOccludes` face-shape test is also omitted: our block model has no
//! voxel shapes, so a solid cell is treated as fully opaque (dampening 15).
//! Emission kinds that need a block entity are resolved from their default
//! state (`lit = false`, `level = 15`, one candle/pickle, charge 0), matching
//! `LightingRules::emission`.

use crate::chunk_nbt::DataLayer;
use crate::worldgen::{WorldSection, SECTION_COUNT};
use std::sync::OnceLock;

#[path = "light_engine_optical_data.rs"]
mod optical_state_data;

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

fn state_owner_table() -> &'static [u32] {
    static OWNERS: OnceLock<Vec<u32>> = OnceLock::new();
    OWNERS.get_or_init(|| {
        let total = crate::block_states_data::STATE_COUNT
            .iter()
            .map(|count| (*count as usize).max(1))
            .sum::<usize>();
        let mut owners = vec![u32::MAX; total];
        let mut base = 0usize;
        for (block_id, count) in crate::block_states_data::STATE_COUNT.iter().enumerate() {
            let count = (*count as usize).max(1);
            owners[base..base + count].fill(block_id as u32);
            base += count;
        }
        owners
    })
}

#[inline]
fn fast_block_of_state(state_id: u32) -> Option<u32> {
    state_owner_table()
        .get(state_id as usize)
        .copied()
        .filter(|&block_id| block_id != u32::MAX)
}

fn state_emission_for_valid_state(block_id: u32, state_id: u32) -> u8 {
    let property = |name: &str, default: u8| {
        crate::state_props::state_value(state_id, name)
            .and_then(|value| value.parse::<u8>().ok())
            .unwrap_or(default)
    };
    let name = crate::worldgen::block_name(block_id);
    let path = name.strip_prefix("minecraft:").unwrap_or(&name);
    crate::lighting::LIGHTING
        .emission(
            path,
            crate::state_props::state_value(state_id, "lit") == Some("true"),
            property("level", 15),
            property("candles", 1),
            crate::state_props::state_value(state_id, "dead") == Some("true"),
            property("pickles", 1),
            property("charges", 0),
        )
        .unwrap_or_else(|| emission_for_block(block_id))
        .min(crate::lighting::MAX_LIGHT_LEVEL)
}

fn state_emission(block_id: u32, state_id: u32) -> u8 {
    if fast_block_of_state(state_id) != Some(block_id) {
        return emission_for_block(block_id);
    }
    state_emission_for_valid_state(block_id, state_id)
}

#[inline]
fn state_emission_cached(block_id: u32, state_id: u32, cache: &mut [u8]) -> u8 {
    if fast_block_of_state(state_id) != Some(block_id) {
        return emission_for_block(block_id);
    }
    let Some(slot) = cache.get_mut(state_id as usize) else {
        return emission_for_block(block_id);
    };
    if *slot == u8::MAX {
        *slot = state_emission_for_valid_state(block_id, state_id);
    }
    *slot
}

/// Vanilla `LightEngine.getOpacity(state) = max(1, getLightDampening())`.
pub fn opacity_for_block(id: u32) -> u8 {
    let table = OPACITY_TABLE.get_or_init(build_opacity_table);
    table.get(id as usize).copied().unwrap_or(crate::lighting::MIN_OPACITY)
}

/// Official 26.3 optical tuple for a resolved native state id.
fn optical_for_state(state_id: u32) -> Option<optical_state_data::NativeOptical> {
    optical_state_data::optical(state_id)
}

pub(super) fn same_state_optics(a: u32, b: u32) -> bool {
    optical_for_state(a) == optical_for_state(b)
        && state_emission(
            fast_block_of_state(a).unwrap_or(0),
            a,
        ) == state_emission(fast_block_of_state(b).unwrap_or(0), b)
}

pub(crate) fn opacity_for_state(block_id: u32, state_id: u32) -> u8 {
    if fast_block_of_state(state_id) != Some(block_id) {
        return opacity_for_block(block_id);
    }
    optical_for_state(state_id)
        .map(|optical| optical.light_dampening.max(crate::lighting::MIN_OPACITY))
        .unwrap_or_else(|| opacity_for_block(block_id))
}

/// Solve the block-light field for one chunk.  Returns `CELLS` nibbles
/// indexed by `cell_index(x, world_relative_y, z)`.
///
/// Level-descending bucket BFS is equivalent to vanilla's
/// `DynamicGraphMinFixedPoint` increase queue for a *static* field: a cell's
/// value only ever increases, and `newLevel < fromLevel` always holds because
/// opacity >= 1, so a lower level can never invalidate a higher one.
pub fn solve(sections: &[WorldSection]) -> Vec<u8> {
    solve_with_timing(sections, false).0
}

pub(crate) fn solve_with_timing(sections: &[WorldSection], measure: bool) -> (Vec<u8>, LightPerfTimes) {
    let height = sections.len() * SECTION_HEIGHT;
    let mut light = vec![0u8; WIDTH * WIDTH * height];
    let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); 16];
    let mut times = LightPerfTimes::default();
    let mut emission_cache = vec![u8::MAX; state_owner_table().len()];

    // 1. `propagateLightSources`: every emitting block starts at its emission.
    let source_started = measure.then(std::time::Instant::now);
    for gy in 0..height {
        let section = &sections[gy / SECTION_HEIGHT];
        let sy = gy % SECTION_HEIGHT;
        for z in 0..WIDTH {
            for x in 0..WIDTH {
                let cell = (sy << 8) | (z << 4) | x;
                let id = section.blocks[cell];
                let state = section.state_ids.get(cell).copied()
                    .filter(|state| fast_block_of_state(*state) == Some(id))
                    .unwrap_or_else(|| crate::block_states::state_of(id));
                let emission = state_emission_cached(id, state, &mut emission_cache);
                if emission > 0 {
                    let idx = cell_index(x, gy, z);
                    light[idx] = emission;
                    buckets[emission as usize].push(idx);
                    if measure { times.emitter_count += 1; }
                }
            }
        }
    }
    times.source_scan_us = source_started.map_or(0, |started| started.elapsed().as_micros());

    // 2. `propagateIncrease` in level order.
    let bfs_started = measure.then(std::time::Instant::now);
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
                let cell = ((ny % SECTION_HEIGHT) << 8) | (nz << 4) | nx;
                let section = &sections[ny / SECTION_HEIGHT];
                let nid = section.blocks[cell];
                let state = section.state_ids.get(cell).copied()
                    .filter(|state| fast_block_of_state(*state) == Some(nid))
                    .unwrap_or_else(|| crate::block_states::state_of(nid));
                let opacity = opacity_for_state(nid, state);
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
            if gy + 1 < height { visit(x, gy + 1, z, &mut light, &mut buckets); }
        }
    }
    times.bfs_us = bfs_started.map_or(0, |started| started.elapsed().as_micros());
    (light, times)
}

/// Write a solved field into the chunk's `DataLayer` storage (2048 bytes per
/// section, low nibble first — `chunk_nbt::DataLayer::set`).
pub fn apply_to_sections(sections: &mut [WorldSection], light: &[u8]) {
    assert_eq!(light.len(), sections.len() * SECTION_HEIGHT * WIDTH * WIDTH);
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

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct LightPerfTimes {
    pub region_input_us: u128,
    pub source_scan_us: u128,
    pub bfs_us: u128,
    pub field_materialize_us: u128,
    pub emitter_count: usize,
    pub region_count: usize,
    pub local_count: usize,
}

impl LightPerfTimes {
    pub fn accumulate(&mut self, other: Self) {
        self.region_input_us += other.region_input_us;
        self.source_scan_us += other.source_scan_us;
        self.bfs_us += other.bfs_us;
        self.field_materialize_us += other.field_materialize_us;
        self.emitter_count += other.emitter_count;
        self.region_count += other.region_count;
        self.local_count += other.local_count;
    }
}

pub(crate) fn block_light_perf_trace_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("MC_LIGHT_PERF_TRACE").is_some())
}

// ---- E93: cross-chunk (3x3 region) propagation ----------------------------

const REGION_CHUNKS: usize = 3;
const REGION_WIDTH: usize = REGION_CHUNKS * WIDTH; // 48 blocks per axis
const REGION_CELLS: usize = REGION_WIDTH * REGION_WIDTH * WORLD_CELLS_Y;

fn chunk_block_origin(chunk: (i32, i32)) -> Option<(i32, i32)> {
    let x = chunk.0.checked_mul(16)?;
    let z = chunk.1.checked_mul(16)?;
    x.checked_add(15)?;
    z.checked_add(15)?;
    Some((x, z))
}

#[inline]
fn region_index(x: usize, y: usize, z: usize) -> usize {
    (y * REGION_WIDTH + z) * REGION_WIDTH + x
}

// Runtime computes a 3x3 output neighborhood with a one-chunk source halo.
// At least 17 blocks separate an output edge from any source outside this
// 5x5 input window, while level-15 light reaches at most 14 blocks.
const BLOCK_WINDOW_CHUNKS: usize = 5;
const BLOCK_WINDOW_WIDTH: usize = BLOCK_WINDOW_CHUNKS * WIDTH;

#[inline]
fn block_window_index(x: usize, y: usize, z: usize) -> usize {
    (y * BLOCK_WINDOW_WIDTH + z) * BLOCK_WINDOW_WIDTH + x
}

/// Solve exact block-light fields for the loaded chunks within one chunk of
/// `center`. Missing chunks are hard boundaries: light cannot enter or pass
/// through them. The 5x5 input halo ensures sources outside the window cannot
/// affect any returned (inner 3x3) field because opacity is at least one.
///
/// Runtime state overlays are applied while building the solver snapshot, so
/// this path does not clone full chunks. Only loaded output chunks are
/// returned; callers can apply their deltas and persist them independently.
pub(crate) fn solve_loaded_block_neighborhood_with_timing<T: std::borrow::Borrow<crate::worldgen::WorldChunk>>(
    center: (i32, i32),
    chunks: &std::collections::HashMap<(i32, i32), T>,
    overlays: &std::collections::HashMap<(i32, i32), Vec<((i32, i32, i32), u32)>>,
    measure: bool,
) -> (Option<Vec<((i32, i32), Vec<u8>)>>, LightPerfTimes) {
    let mut times = LightPerfTimes::default();
    let mut positions = Vec::with_capacity(BLOCK_WINDOW_CHUNKS * BLOCK_WINDOW_CHUNKS);
    let mut loaded = vec![false; BLOCK_WINDOW_CHUNKS * BLOCK_WINDOW_CHUNKS];
    let mut loaded_count = 0usize;
    let mut center_chunk = None;
    let mut center_has_overlay = false;
    for dz in -2..=2i32 {
        for dx in -2..=2i32 {
            let pos = center.0.checked_add(dx).zip(center.1.checked_add(dz));
            let pos = pos.filter(|&(cx, cz)| chunk_block_origin((cx, cz)).is_some());
            let slot = positions.len();
            let is_loaded = pos.is_some_and(|p| chunks.contains_key(&p));
            positions.push(pos);
            loaded[slot] = is_loaded;
            if is_loaded {
                loaded_count += 1;
                if dx == 0 && dz == 0 {
                    let p = pos.expect("loaded position is present");
                    center_chunk = chunks.get(&p).map(|chunk| chunk.borrow());
                    center_has_overlay = overlays.get(&p).is_some_and(|states| !states.is_empty());
                }
            }
        }
    }
    let Some(center_chunk) = center_chunk else { return (None, times) };
    if loaded_count == 1 && !center_has_overlay {
        let (field, mut local_times) = solve_with_timing(&center_chunk.sections, measure);
        local_times.local_count = 1;
        return (Some(vec![(center, field)]), local_times);
    }

    let height = center_chunk.sections.len() * SECTION_HEIGHT;
    let min_y = center_chunk.min_y();
    if positions.iter().flatten().filter_map(|pos| chunks.get(pos)).any(|chunk| {
        let chunk = chunk.borrow();
        chunk.sections.len() * SECTION_HEIGHT != height || chunk.min_y() != min_y
    }) { return (None, times); }
    let window_cells = BLOCK_WINDOW_WIDTH * BLOCK_WINDOW_WIDTH * height;
    let chunk_cells = WIDTH * WIDTH * height;
    let input_started = measure.then(std::time::Instant::now);
    let mut ids = vec![crate::worldgen::AIR; window_cells];
    let mut states = vec![crate::block_states::state_of(crate::worldgen::AIR); window_cells];
    let mut light = vec![0u8; window_cells];
    for (slot, pos) in positions.iter().enumerate() {
        if !loaded[slot] { continue; }
        let pos = pos.expect("loaded position is present");
        let chunk = chunks[&pos].borrow();
        let chunk_x = slot % BLOCK_WINDOW_CHUNKS;
        let chunk_z = slot / BLOCK_WINDOW_CHUNKS;
        let ox = chunk_x * WIDTH;
        let oz = chunk_z * WIDTH;
        for gy in 0..height {
            let section = &chunk.sections[gy / SECTION_HEIGHT];
            let sy = gy % SECTION_HEIGHT;
            for lz in 0..WIDTH {
                for lx in 0..WIDTH {
                    let cell = (sy << 8) | (lz << 4) | lx;
                    let index = block_window_index(ox + lx, gy, oz + lz);
                    ids[index] = section.blocks[cell];
                    states[index] = section.state_ids.get(cell).copied()
                        .filter(|state| fast_block_of_state(*state) == Some(ids[index]))
                        .unwrap_or_else(|| crate::block_states::state_of(ids[index]));
                }
            }
        }
        if let Some(chunk_overlays) = overlays.get(&pos) {
            for &((x, y, z), state) in chunk_overlays {
                let yi = y - chunk.min_y();
                if yi < 0 || yi >= height as i32 { continue; }
                let index = block_window_index(
                    ox + (x & 15) as usize,
                    yi as usize,
                    oz + (z & 15) as usize,
                );
                if fast_block_of_state(state) == Some(ids[index]) {
                    states[index] = state;
                }
            }
        }
    }
    times.region_input_us = input_started.map_or(0, |started| started.elapsed().as_micros());

    let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); 16];
    let source_started = measure.then(std::time::Instant::now);
    let mut emission_cache = vec![u8::MAX; state_owner_table().len()];
    for (slot, is_loaded) in loaded.iter().copied().enumerate() {
        if !is_loaded { continue; }
        let ox = (slot % BLOCK_WINDOW_CHUNKS) * WIDTH;
        let oz = (slot / BLOCK_WINDOW_CHUNKS) * WIDTH;
        for gy in 0..height {
            for lz in 0..WIDTH {
                for lx in 0..WIDTH {
                    let index = block_window_index(ox + lx, gy, oz + lz);
                    let emission = state_emission_cached(ids[index], states[index], &mut emission_cache);
                    if emission > 0 {
                        light[index] = emission;
                        buckets[emission as usize].push(index);
                        if measure { times.emitter_count += 1; }
                    }
                }
            }
        }
    }
    times.source_scan_us = source_started.map_or(0, |started| started.elapsed().as_micros());

    let bfs_started = measure.then(std::time::Instant::now);
    for level in (1..=15usize).rev() {
        let queue = std::mem::take(&mut buckets[level]);
        for index in queue {
            if light[index] != level as u8 { continue; }
            let x = index % BLOCK_WINDOW_WIDTH;
            let rest = index / BLOCK_WINDOW_WIDTH;
            let z = rest % BLOCK_WINDOW_WIDTH;
            let gy = rest / BLOCK_WINDOW_WIDTH;
            let mut visit = |nx: usize, ny: usize, nz: usize,
                             light: &mut Vec<u8>, buckets: &mut Vec<Vec<usize>>| {
                let chunk_slot = (nz / WIDTH) * BLOCK_WINDOW_CHUNKS + (nx / WIDTH);
                if !loaded[chunk_slot] { return; }
                let neighbor = block_window_index(nx, ny, nz);
                let opacity = opacity_for_state(ids[neighbor], states[neighbor]);
                let new_level = (level as u8).saturating_sub(opacity);
                if new_level > light[neighbor] {
                    light[neighbor] = new_level;
                    if new_level > 1 { buckets[new_level as usize].push(neighbor); }
                }
            };
            if x > 0 { visit(x - 1, gy, z, &mut light, &mut buckets); }
            if x + 1 < BLOCK_WINDOW_WIDTH { visit(x + 1, gy, z, &mut light, &mut buckets); }
            if z > 0 { visit(x, gy, z - 1, &mut light, &mut buckets); }
            if z + 1 < BLOCK_WINDOW_WIDTH { visit(x, gy, z + 1, &mut light, &mut buckets); }
            if gy > 0 { visit(x, gy - 1, z, &mut light, &mut buckets); }
            if gy + 1 < height { visit(x, gy + 1, z, &mut light, &mut buckets); }
        }
    }
    times.bfs_us = bfs_started.map_or(0, |started| started.elapsed().as_micros());

    let materialize_started = measure.then(std::time::Instant::now);
    let mut output = Vec::with_capacity(9);
    for chunk_z in 1..=3 {
        for chunk_x in 1..=3 {
            let slot = chunk_z * BLOCK_WINDOW_CHUNKS + chunk_x;
            if !loaded[slot] { continue; }
            let pos = positions[slot].expect("loaded output position is present");
            let mut field = vec![0u8; chunk_cells];
            for gy in 0..height {
                for lz in 0..WIDTH {
                    for lx in 0..WIDTH {
                        field[cell_index(lx, gy, lz)] = light[
                            block_window_index(chunk_x * WIDTH + lx, gy, chunk_z * WIDTH + lz)
                        ];
                    }
                }
            }
            output.push((pos, field));
        }
    }
    times.field_materialize_us = materialize_started.map_or(0, |started| started.elapsed().as_micros());
    times.region_count = 1;
    (Some(output), times)
}

/// Solve the block-light field of a **complete 3x3 chunk region**. This strict
/// helper remains useful for isolated solver tests; runtime uses
/// `solve_loaded_block_neighborhood_with_timing`, which accepts sparse loaded
/// neighbors and only returns fields with a complete influence halo.
///
/// Evidence: `BlockLightEngine.propagateIncrease` walks all six directions;
/// `LayerLightEngine` operates on a section grid spanning neighbouring chunks,
/// so a single-chunk solver can only ever be a bounded approximation.
/// Generation still uses `recompute()` (neighbours are not generated yet).
/// The chunk SHA stayed `949d5924…` because light lives in the
/// light-data tail, not in the section buffer.
pub fn solve_region(
    center: (i32, i32),
    chunks: &std::collections::HashMap<(i32, i32), crate::worldgen::WorldChunk>,
) -> Option<Vec<((i32, i32), Vec<u8>)>> {
    solve_region_with_timing(center, chunks, false).0
}

pub(crate) fn solve_region_with_timing(
    center: (i32, i32),
    chunks: &std::collections::HashMap<(i32, i32), crate::worldgen::WorldChunk>,
    measure: bool,
) -> (Option<Vec<((i32, i32), Vec<u8>)>>, LightPerfTimes) {
    let mut times = LightPerfTimes::default();
    let mut coords = Vec::with_capacity(REGION_CHUNKS * REGION_CHUNKS);
    for dz in -1..=1i32 {
        for dx in -1..=1i32 {
            let pos = (center.0 + dx, center.1 + dz);
            if !chunks.contains_key(&pos) {
                return (None, times);
            }
            coords.push(pos);
        }
    }

    let input_started = measure.then(std::time::Instant::now);
    let mut ids = vec![crate::worldgen::AIR; REGION_CELLS];
    let mut states = vec![crate::block_states::state_of(crate::worldgen::AIR); REGION_CELLS];
    let mut light = vec![0u8; REGION_CELLS];
    for &pos in &coords {
        let chunk = &chunks[&pos];
        let ox = ((pos.0 - (center.0 - 1)) as usize) * WIDTH;
        let oz = ((pos.1 - (center.1 - 1)) as usize) * WIDTH;
        for gy in 0..WORLD_CELLS_Y {
            let section = &chunk.sections[gy / SECTION_HEIGHT];
            let sy = gy % SECTION_HEIGHT;
            for lz in 0..WIDTH {
                for lx in 0..WIDTH {
                    ids[region_index(ox + lx, gy, oz + lz)] =
                        section.blocks[(sy << 8) | (lz << 4) | lx];
                    states[region_index(ox + lx, gy, oz + lz)] =
                        section.state_ids[(sy << 8) | (lz << 4) | lx];
                }
            }
        }
    }
    times.region_input_us = input_started.map_or(0, |started| started.elapsed().as_micros());

    // Same level-descending bucket BFS as `solve`, but over the whole region.
    let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); 16];
    let source_started = measure.then(std::time::Instant::now);
    let mut emission_cache = vec![u8::MAX; state_owner_table().len()];
    for (i, &id) in ids.iter().enumerate() {
        let state = if fast_block_of_state(states[i]) == Some(id) {
            states[i]
        } else {
            crate::block_states::state_of(id)
        };
        let emission = state_emission_cached(id, state, &mut emission_cache);
        if emission > 0 {
            light[i] = emission;
            buckets[emission as usize].push(i);
            if measure { times.emitter_count += 1; }
        }
    }
    times.source_scan_us = source_started.map_or(0, |started| started.elapsed().as_micros());
    let bfs_started = measure.then(std::time::Instant::now);
    for level in (1..=15usize).rev() {
        let queue = std::mem::take(&mut buckets[level]);
        for idx in queue {
            if light[idx] != level as u8 {
                continue;
            }
            let x = idx % REGION_WIDTH;
            let rest = idx / REGION_WIDTH;
            let z = rest % REGION_WIDTH;
            let gy = rest / REGION_WIDTH;
            let mut visit = |nx: usize, ny: usize, nz: usize,
                             light: &mut Vec<u8>, buckets: &mut Vec<Vec<usize>>| {
                let nidx = region_index(nx, ny, nz);
                let state = if fast_block_of_state(states[nidx]) == Some(ids[nidx]) {
                    states[nidx]
                } else {
                    crate::block_states::state_of(ids[nidx])
                };
                let opacity = opacity_for_state(ids[nidx], state);
                let new_level = (level as u8).saturating_sub(opacity);
                if new_level > light[nidx] {
                    light[nidx] = new_level;
                    if new_level > 1 {
                        buckets[new_level as usize].push(nidx);
                    }
                }
            };
            if x > 0 { visit(x - 1, gy, z, &mut light, &mut buckets); }
            if x + 1 < REGION_WIDTH { visit(x + 1, gy, z, &mut light, &mut buckets); }
            if z > 0 { visit(x, gy, z - 1, &mut light, &mut buckets); }
            if z + 1 < REGION_WIDTH { visit(x, gy, z + 1, &mut light, &mut buckets); }
            if gy > 0 { visit(x, gy - 1, z, &mut light, &mut buckets); }
            if gy + 1 < WORLD_CELLS_Y { visit(x, gy + 1, z, &mut light, &mut buckets); }
        }
    }
    times.bfs_us = bfs_started.map_or(0, |started| started.elapsed().as_micros());

    let materialize_started = measure.then(std::time::Instant::now);
    let mut out = Vec::with_capacity(coords.len());
    for pos in coords {
        let ox = ((pos.0 - (center.0 - 1)) as usize) * WIDTH;
        let oz = ((pos.1 - (center.1 - 1)) as usize) * WIDTH;
        let mut field = vec![0u8; CELLS];
        for gy in 0..WORLD_CELLS_Y {
            for lz in 0..WIDTH {
                for lx in 0..WIDTH {
                    field[cell_index(lx, gy, lz)] =
                        light[region_index(ox + lx, gy, oz + lz)];
                }
            }
        }
        out.push((pos, field));
    }
    times.field_materialize_us = materialize_started.map_or(0, |started| started.elapsed().as_micros());
    times.region_count = 1;
    (Some(out), times)
}


const FACE_DOWN: u8 = 1 << 0;
const FACE_UP: u8 = 1 << 1;
const FACE_NORTH: u8 = 1 << 2;
const FACE_SOUTH: u8 = 1 << 3;
const FACE_WEST: u8 = 1 << 4;
const FACE_EAST: u8 = 1 << 5;

fn optical_or_opaque(state_id: u32) -> optical_state_data::NativeOptical {
    optical_state_data::optical(state_id).unwrap_or(optical_state_data::NativeOptical {
        light_dampening: 15, propagates_skylight_down: false, light_permeable: false, face_mask: 63,
    })
}

/// Solve sky for the loaded inner 3x3 with a full one-chunk influence halo.
/// Missing columns are opaque boundaries until their chunks are loaded.
pub(crate) fn solve_loaded_sky_neighborhood(
    center: (i32, i32),
    chunks: &std::collections::HashMap<(i32, i32), &crate::worldgen::WorldChunk>,
) -> Option<Vec<((i32, i32), Vec<u8>)>> {
    let center_chunk = *chunks.get(&center)?;
    let height = center_chunk.sections.len() * SECTION_HEIGHT;
    let min_y = center_chunk.min_y();
    let mut ids = vec![crate::block_states::state_of(crate::worldgen::STONE);
        BLOCK_WINDOW_WIDTH * BLOCK_WINDOW_WIDTH * height];
    let mut positions = Vec::new();
    for dz in -2i32..=2 { for dx in -2i32..=2 {
        let Some(pos) = center.0.checked_add(dx).zip(center.1.checked_add(dz)) else { continue };
        let Some(chunk) = chunks.get(&pos).copied() else { continue };
        if chunk.sections.len() * SECTION_HEIGHT != height || chunk.min_y() != min_y { return None; }
        let ox = (dx + 2) as usize * WIDTH;
        let oz = (dz + 2) as usize * WIDTH;
        for y in 0..height { for z in 0..WIDTH {
            let src = (y % SECTION_HEIGHT * WIDTH + z) * WIDTH;
            let dst = block_window_index(ox,y,oz+z);
            ids[dst..dst + WIDTH].copy_from_slice(&chunk.sections[y/SECTION_HEIGHT].state_ids[src..src+WIDTH]);
        } }
        if dx.abs() <= 1 && dz.abs() <= 1 { positions.push((pos,ox,oz)); }
    } }
    let (field, _) = solve_sky_field_with_timing(&ids, BLOCK_WINDOW_WIDTH, BLOCK_WINDOW_WIDTH, false);
    Some(positions.into_iter().map(|(pos,ox,oz)| {
        let mut light = vec![0; WIDTH * WIDTH * height];
        for y in 0..height { for z in 0..WIDTH { for x in 0..WIDTH {
            light[cell_index(x,y,z)] = field[block_window_index(ox+x,y,oz+z)];
        } } }
        (pos,light)
    }).collect())
}

/// Solve state-aware sky light for one loaded chunk. `state_at` accepts world coordinates.
pub fn solve_sky<F>(sections: &[WorldSection], chunk: (i32, i32), mut state_at: F) -> Vec<u8>
where F: FnMut(i32, i32, i32) -> u32 {
    solve_sky_with_timing(sections, chunk, state_at, false).0
}

pub(crate) fn solve_sky_with_timing<F>(
    sections: &[WorldSection],
    chunk: (i32, i32),
    mut state_at: F,
    measure: bool,
) -> (Vec<u8>, SkyPerfTimes)
where F: FnMut(i32, i32, i32) -> u32 {
    assert_eq!(sections.len(), SECTION_COUNT);
    assert!(chunk_block_origin(chunk).is_some(), "sky-light chunk coordinate is outside representable block bounds");
    let mut ids = vec![0u32; CELLS];
    let sample_started = measure.then(std::time::Instant::now);
    let mut times = SkyPerfTimes::default();
    for gy in 0..WORLD_CELLS_Y {
        for z in 0..WIDTH { for x in 0..WIDTH {
            let index = cell_index(x, gy, z);
            let wx = chunk.0 * 16 + x as i32;
            let wz = chunk.1 * 16 + z as i32;
            let wy = sections.first().map_or(crate::worldgen::MIN_Y, |section| section.y as i32 * 16) + gy as i32;
            ids[index] = state_at(wx, wy, wz);
            if measure { times.state_samples += 1; }
        }}
    }
    times.state_sample_us = sample_started.map_or(0, |started| started.elapsed().as_micros());
    let (field, mut field_times) = solve_sky_field_with_timing(&ids, WIDTH, WIDTH, measure);
    times.accumulate(field_times);
    times.local_solves = 1;
    (field, times)
}

/// Solve from the already-resolved chunk-major state snapshot used by one
/// `take_light_updates` call. The slice order is `(y << 8) | (z << 4) | x`.
pub(crate) fn solve_sky_resolved_chunk_with_timing(
    sections: &[WorldSection],
    states: &[u32],
    measure: bool,
) -> (Vec<u8>, SkyPerfTimes) {
    assert_eq!(states.len(), sections.len() * SECTION_HEIGHT * WIDTH * WIDTH);
    let (field, mut times) = solve_sky_field_with_timing(states, WIDTH, WIDTH, measure);
    times.state_samples = states.len();
    times.local_solves = 1;
    (field, times)
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct SkyPerfTimes {
    pub state_sample_us: u128,
    pub direct_scan_us: u128,
    pub edge_seed_us: u128,
    pub bfs_us: u128,
    pub field_materialize_us: u128,
    pub state_samples: usize,
    pub edge_seeds: usize,
    pub queue_pops: usize,
    pub neighbor_visits: usize,
    pub region_solves: usize,
    pub local_solves: usize,
}

impl SkyPerfTimes {
    pub fn accumulate(&mut self, other: Self) {
        self.state_sample_us += other.state_sample_us;
        self.direct_scan_us += other.direct_scan_us;
        self.edge_seed_us += other.edge_seed_us;
        self.bfs_us += other.bfs_us;
        self.field_materialize_us += other.field_materialize_us;
        self.state_samples += other.state_samples;
        self.edge_seeds += other.edge_seeds;
        self.queue_pops += other.queue_pops;
        self.neighbor_visits += other.neighbor_visits;
        self.region_solves += other.region_solves;
        self.local_solves += other.local_solves;
    }
}

fn solve_sky_field_with_timing(
    ids: &[u32],
    width: usize,
    depth: usize,
    measure: bool,
) -> (Vec<u8>, SkyPerfTimes) {
    let plane = width.checked_mul(depth).expect("sky plane overflow");
    assert!(plane != 0 && ids.len() % plane == 0);
    let height = ids.len() / plane;
    let count = ids.len();
    let idx = |x: usize, y: usize, z: usize| (y * depth + z) * width + x;
    let mut light = vec![0u8; count];
    let mut buckets: Vec<Vec<usize>> = (0..16).map(|_| Vec::new()).collect();
    let mut times = SkyPerfTimes::default();
    // Native propagatesSkylightDown preserves direct 15; it is not attenuated per block.
    let direct_started = measure.then(std::time::Instant::now);
    for z in 0..depth { for x in 0..width {
        for y in (0..height).rev() {
            let i = idx(x, y, z);
            if !optical_or_opaque(ids[i]).propagates_skylight_down { break; }
            light[i] = 15;
        }
    }}
    times.direct_scan_us = direct_started.map_or(0, |started| started.elapsed().as_micros());
    // Only direct-sky cells bordering a lower cell can increase the field.
    let edge_started = measure.then(std::time::Instant::now);
    for z in 0..depth { for x in 0..width { for y in 0..height {
        let i=idx(x,y,z);
        if light[i]!=15 { continue; }
        let needs_edge = (x>0 && light[idx(x-1,y,z)]<15)
            || (x+1<width && light[idx(x+1,y,z)]<15)
            || (z>0 && light[idx(x,y,z-1)]<15)
            || (z+1<depth && light[idx(x,y,z+1)]<15)
            || (y>0 && light[idx(x,y-1,z)]<15)
            || (y+1<height && light[idx(x,y+1,z)]<15);
        if needs_edge { buckets[15].push(i); if measure { times.edge_seeds += 1; } }
    }}}
    times.edge_seed_us = edge_started.map_or(0, |started| started.elapsed().as_micros());
    let bfs_started = measure.then(std::time::Instant::now);
    for level in (1..=15usize).rev() {
        let queue = std::mem::take(&mut buckets[level]);
        for i in queue {
            if measure { times.queue_pops += 1; }
            if light[i] != level as u8 { continue; }
            let x = i % width;
            let rest = i / width;
            let z = rest % depth;
            let y = rest / depth;
            let from = optical_or_opaque(ids[i]);
            let mut visit = |nx: usize, ny: usize, nz: usize, out: &mut Vec<u8>, qs: &mut Vec<Vec<usize>>, toward: u8, opposite: u8| {
                if measure { times.neighbor_visits += 1; }
                let ni = idx(nx, ny, nz);
                let to = optical_or_opaque(ids[ni]);
                // shortcut: only fully light-impermeable face pairs occlude; partial voxel faces are treated as open until native shape-union data is modeled.
                if !from.light_permeable && !to.light_permeable && from.face_mask & toward != 0 && to.face_mask & opposite != 0 { return; }
                let attenuation = to.light_dampening.max(1);
                let next = (level as u8).saturating_sub(attenuation);
                if next > out[ni] {
                    out[ni] = next;
                    if next > 1 { qs[next as usize].push(ni); }
                }
            };
            if x > 0 { visit(x-1,y,z,&mut light,&mut buckets,FACE_WEST,FACE_EAST); }
            if x+1 < width { visit(x+1,y,z,&mut light,&mut buckets,FACE_EAST,FACE_WEST); }
            if z > 0 { visit(x,y,z-1,&mut light,&mut buckets,FACE_NORTH,FACE_SOUTH); }
            if z+1 < depth { visit(x,y,z+1,&mut light,&mut buckets,FACE_SOUTH,FACE_NORTH); }
            if y > 0 { visit(x,y-1,z,&mut light,&mut buckets,FACE_DOWN,FACE_UP); }
            if y+1 < height { visit(x,y+1,z,&mut light,&mut buckets,FACE_UP,FACE_DOWN); }
        }
    }
    times.bfs_us = bfs_started.map_or(0, |started| started.elapsed().as_micros());
    (light, times)
}

/// Solve state-aware sky over all nine loaded chunks; `None` means caller must use local fallback.
pub fn solve_sky_region<F>(
    center: (i32, i32),
    chunks: &std::collections::HashMap<(i32, i32), crate::worldgen::WorldChunk>,
    state_at: F,
) -> Option<Vec<((i32, i32), Vec<u8>)>>
where F: FnMut(i32, i32, i32) -> u32 {
    solve_sky_region_with_timing(center, chunks, state_at, false).0
}

pub(crate) fn solve_sky_region_with_timing<F>(
    center: (i32, i32),
    chunks: &std::collections::HashMap<(i32, i32), crate::worldgen::WorldChunk>,
    mut state_at: F,
    measure: bool,
) -> (Option<Vec<((i32, i32), Vec<u8>)>>, SkyPerfTimes)
where F: FnMut(i32, i32, i32) -> u32 {
    let mut times = SkyPerfTimes::default();
    let mut coords = Vec::with_capacity(9);
    for dz in -1..=1 { for dx in -1..=1 {
        let (Some(cx), Some(cz)) = (center.0.checked_add(dx), center.1.checked_add(dz)) else {
            return (None, times);
        };
        let p=(cx,cz);
        if chunk_block_origin(p).is_none() { return (None, times); }
        if !chunks.contains_key(&p) { return (None, times); }
        coords.push(p);
    }}
    let mut ids=vec![0u32;REGION_CELLS];
    let sample_started = measure.then(std::time::Instant::now);
    for &p in &coords {
        let chunk=&chunks[&p];
        let ox=((p.0-(center.0-1)) as usize)*WIDTH;
        let oz=((p.1-(center.1-1)) as usize)*WIDTH;
        for gy in 0..WORLD_CELLS_Y {
            for z in 0..WIDTH { for x in 0..WIDTH {
                let wx=p.0*16+x as i32; let wz=p.1*16+z as i32; let wy=chunk.min_y()+gy as i32;
                ids[region_index(ox+x,gy,oz+z)]=state_at(wx,wy,wz);
                if measure { times.state_samples += 1; }
            }}
        }
    }
    times.state_sample_us = sample_started.map_or(0, |started| started.elapsed().as_micros());
    solve_sky_region_ids(center, coords, ids, times, measure)
}

/// Region counterpart to `solve_sky_region_with_timing`, reading each resolved
/// chunk snapshot once and copying contiguous X rows into the unchanged solver
/// input layout. No per-cell callback or map lookup occurs here.
pub(crate) fn solve_sky_region_from_resolved_chunks(
    center: (i32, i32),
    chunks: &std::collections::HashMap<(i32, i32), crate::worldgen::WorldChunk>,
    resolved: &std::collections::HashMap<(i32, i32), (i32, Vec<u32>)>,
    measure: bool,
) -> (Option<Vec<((i32, i32), Vec<u8>)>>, SkyPerfTimes) {
    let mut times = SkyPerfTimes::default();
    let mut coords = Vec::with_capacity(9);
    for dz in -1..=1 {
        for dx in -1..=1 {
            let (Some(cx), Some(cz)) = (center.0.checked_add(dx), center.1.checked_add(dz)) else {
                return (None, times);
            };
            let p = (cx, cz);
            if chunk_block_origin(p).is_none() {
                return (None, times);
            }
            if !chunks.contains_key(&p) {
                return (None, times);
            }
            let Some((min_y, states)) = resolved.get(&p) else {
                return (None, times);
            };
            if *min_y != chunks[&p].min_y() || states.len() != CELLS {
                return (None, times);
            }
            coords.push(p);
        }
    }
    let mut ids = vec![0u32; REGION_CELLS];
    let sample_started = measure.then(std::time::Instant::now);
    for &p in &coords {
        let (_, states) = &resolved[&p];
        let ox = ((p.0 - (center.0 - 1)) as usize) * WIDTH;
        let oz = ((p.1 - (center.1 - 1)) as usize) * WIDTH;
        for y in 0..WORLD_CELLS_Y {
            for z in 0..WIDTH {
                let src = (y * WIDTH + z) * WIDTH;
                let dst = region_index(ox, y, oz + z);
                ids[dst..dst + WIDTH].copy_from_slice(&states[src..src + WIDTH]);
            }
        }
    }
    times.state_sample_us = sample_started.map_or(0, |started| started.elapsed().as_micros());
    times.state_samples = 9 * CELLS;
    solve_sky_region_ids(center, coords, ids, times, measure)
}

fn solve_sky_region_ids(
    center: (i32, i32),
    coords: Vec<(i32, i32)>,
    ids: Vec<u32>,
    mut times: SkyPerfTimes,
    measure: bool,
) -> (Option<Vec<((i32, i32), Vec<u8>)>>, SkyPerfTimes) {
    const RW: usize = REGION_WIDTH;
    let (field, mut field_times)=solve_sky_field_with_timing(&ids,RW,RW,measure);
    times.accumulate(field_times);
    let materialize_started = measure.then(std::time::Instant::now);
    let mut out=Vec::with_capacity(coords.len());
    for p in coords {
        let ox=((p.0-(center.0-1)) as usize)*WIDTH;
        let oz=((p.1-(center.1-1)) as usize)*WIDTH;
        let mut chunkfield=vec![0u8;CELLS];
        for y in 0..WORLD_CELLS_Y { for z in 0..WIDTH { for x in 0..WIDTH {
            chunkfield[cell_index(x,y,z)]=field[region_index(ox+x,y,oz+z)];
        }}}
        out.push((p,chunkfield));
    }
    times.field_materialize_us = materialize_started.map_or(0, |started| started.elapsed().as_micros());
    times.region_solves = 1;
    (Some(out), times)
}

pub fn apply_sky_to_sections(sections: &mut [WorldSection], light: &[u8]) {
    assert_eq!(light.len(), sections.len() * SECTION_HEIGHT * WIDTH * WIDTH);
    for (si, section) in sections.iter_mut().enumerate() {
        section.sky_light = DataLayer::empty();
        for sy in 0..SECTION_HEIGHT { for z in 0..WIDTH { for x in 0..WIDTH {
            let v=light[cell_index(x,si*SECTION_HEIGHT+sy,z)];
            if v!=0 { section.sky_light.set(x as u8,sy as u8,z as u8,v); }
        }}}
    }
}

/// Refresh the sky field after chunk-generation features have changed blocks.
/// The existing terrain fill can seed direct sky efficiently, but trees and
/// structures are placed afterwards and may occlude or attenuate that field.
///
/// This path resolves the contiguous per-section block arrays once, avoiding
/// the world-coordinate callback used by runtime region lighting. Dimensions
/// without skylight are always cleared and never enter the solver.
pub fn recompute_generated_sky(
    sections: &mut [WorldSection],
    profile: crate::terrain::DimensionProfile,
) -> Result<(), String> {
    if !profile.has_skylight {
        for section in sections {
            section.sky_light = DataLayer::empty();
        }
        return Ok(());
    }

    let expected_sections = profile.sections() as usize;
    if sections.len() != expected_sections {
        return Err(format!(
            "sky generation has {} sections; profile requires {expected_sections}",
            sections.len()
        ));
    }
    for (index, section) in sections.iter().enumerate() {
        let expected_y = profile.min_y / 16 + index as i32;
        if section.y as i32 != expected_y {
            return Err(format!(
                "sky generation section {index} has Y={}, expected {expected_y}",
                section.y
            ));
        }
        section.validate_state_ids().map_err(|error| {
            format!("generated sky input has invalid block/state data: {error}")
        })?;
    }

    // `state_ids` are Native block-state ids in the same contiguous
    // (section-y, local-y, z, x) order consumed by the resolved sky solver.
    let states: Vec<u32> = sections
        .iter()
        .flat_map(|section| section.state_ids.iter().copied())
        .collect();
    let sky = solve_sky_resolved_chunk_with_timing(sections, &states, false).0;
    apply_sky_to_sections(sections, &sky);
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn respawn_anchor_state_charges_drive_exact_emission() {
        let block=crate::worldgen::block_id("respawn_anchor").unwrap();
        for (charges,emission) in [("0",0),("1",3),("2",7),("3",11),("4",15)] {
            let state=crate::state_props::state_id(block,&[("charges",charges)]).unwrap();
            assert_eq!(super::state_emission(block,state),emission,"charges {charges}");
        }
    }

    use super::*;
    use crate::worldgen;

    fn empty_column() -> Vec<WorldSection> {
        (0..SECTION_COUNT)
            .map(|i| WorldSection::empty((i as i32 + worldgen::MIN_Y / 16) as i8))
            .collect()
    }

    fn put(sections: &mut [WorldSection], x: usize, y: usize, z: usize, id: u32) {
        sections[y / 16].set(x, y % 16, z, id);
    }

    fn at(light: &[u8], x: usize, y: usize, z: usize) -> u8 {
        light[cell_index(x, y, z)]
    }

    fn sky_light_at(sections: &[WorldSection], x: usize, y: usize, z: usize) -> u8 {
        let section_index = y / SECTION_HEIGHT;
        sections[section_index]
            .sky_light
            .get(x as u8, (y % SECTION_HEIGHT) as u8, z as u8)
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
    fn fast_state_owner_and_cached_emission_match_checked_lookup() {
        let owners = state_owner_table();
        for (state_id, &owner) in owners.iter().enumerate() {
            assert_ne!(owner, u32::MAX, "state owner table has no gaps at {state_id}");
            assert_eq!(fast_block_of_state(state_id as u32), Some(owner));
            assert_eq!(crate::block_states::block_of_state(state_id as u32), Some(owner));
        }
        let past_end = owners.len() as u32;
        assert_eq!(fast_block_of_state(past_end), None);
        assert_eq!(crate::block_states::block_of_state(past_end), None);
        assert_eq!(fast_block_of_state(u32::MAX), None);
        assert_eq!(crate::block_states::block_of_state(u32::MAX), None);

        let furnace = worldgen::block_id("furnace").unwrap();
        let unlit = crate::state_props::state_id(furnace, &[("lit", "false")]).unwrap();
        let lit = crate::state_props::state_id(furnace, &[("lit", "true")]).unwrap();
        assert_eq!(fast_block_of_state(unlit), Some(furnace));
        assert_eq!(fast_block_of_state(lit), Some(furnace));
        let mut cache = vec![u8::MAX; owners.len()];
        assert_eq!(state_emission_cached(furnace, unlit, &mut cache), 0);
        assert_eq!(state_emission_cached(furnace, lit, &mut cache), 13);
        assert_eq!(state_emission_cached(furnace, lit, &mut cache), 13);

        let lamp = worldgen::block_id("redstone_lamp").unwrap();
        assert_eq!(
            state_emission_cached(lamp, lit, &mut cache),
            emission_for_block(lamp),
            "a state owned by another block must use the block fallback"
        );
        assert_eq!(
            state_emission_cached(lamp, past_end, &mut cache),
            emission_for_block(lamp),
            "an out-of-range state must use the block fallback"
        );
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
    fn generated_sky_resolved_path_matches_world_coordinate_oracle_at_edges() {
        let mut sections = empty_column();
        sections[0].set(0, 0, 0, worldgen::STONE);
        sections[SECTION_COUNT - 1].set(15, 15, 15, worldgen::STONE);
        let expected = solve_sky(&sections, (0, 0), |x, y, z| {
            assert!((0..16).contains(&x) && (0..16).contains(&z));
            let relative_y = (y - worldgen::MIN_Y) as usize;
            sections[relative_y / 16].get_state(x as usize, relative_y % 16, z as usize)
        });

        recompute_generated_sky(&mut sections, crate::terrain::DimensionProfile::OVERWORLD)
            .expect("valid generated Overworld column");
        for y in 0..WORLD_CELLS_Y {
            for z in 0..WIDTH {
                for x in 0..WIDTH {
                    assert_eq!(
                        sky_light_at(&sections, x, y, z),
                        at(&expected, x, y, z),
                        "sky mismatch at local ({x},{y},{z})"
                    );
                }
            }
        }
        assert_eq!(sky_light_at(&sections, 0, 0, 0), 0);
        assert_eq!(sky_light_at(&sections, 15, WORLD_CELLS_Y - 1, 15), 0);
    }

    #[test]
    fn end_height_column_solves_skylight_and_block_light() {
        let profile = crate::terrain::DimensionProfile::THE_END;
        let mut sections: Vec<_> = (0..profile.sections()).map(|y| WorldSection::empty(y as i8)).collect();
        let torch = worldgen::block_id("torch").unwrap();
        put(&mut sections, 8, 200, 8, torch);
        put(&mut sections, 4, 200, 4, worldgen::STONE);
        recompute(&mut sections);
        recompute_generated_sky(&mut sections, profile).unwrap();
        assert_eq!(sky_light_at(&sections, 8, 201, 8), 15);
        assert_eq!(sky_light_at(&sections, 4, 200, 4), 0);
        assert_eq!(sections[12].block_light.get(8,8,8), 14);
        assert_eq!(sections[12].block_light.get(9,8,8), 13);
    }

    #[test]
    fn generated_open_chunk_keeps_direct_sky_and_nether_skips_solver() {
        let mut open = empty_column();
        recompute_generated_sky(&mut open, crate::terrain::DimensionProfile::OVERWORLD)
            .expect("valid generated Overworld column");
        for y in 0..WORLD_CELLS_Y {
            for z in 0..WIDTH {
                for x in 0..WIDTH {
                    assert_eq!(sky_light_at(&open, x, y, z), 15);
                }
            }
        }

        let mut nether: Vec<_> = (0..crate::terrain::DimensionProfile::THE_NETHER.sections())
            .map(|index| WorldSection::empty(index as i8))
            .collect();
        for section in &mut nether {
            section.sky_light.set(0, 0, 0, 15);
        }
        recompute_generated_sky(&mut nether, crate::terrain::DimensionProfile::THE_NETHER)
            .expect("no-skylight profile clears without entering the Overworld solver");
        assert!(nether.iter().all(|section| section.sky_light.data.iter().all(|byte| *byte == 0)));
    }

    #[test]
    fn generated_sky_rejects_mismatched_and_unknown_block_states() {
        let mut mismatched = empty_column();
        mismatched[0].state_ids[0] = crate::block_states::state_of(worldgen::STONE);
        let before = mismatched[0].sky_light.data.clone();
        let error = recompute_generated_sky(
            &mut mismatched,
            crate::terrain::DimensionProfile::OVERWORLD,
        )
        .expect_err("block/state disagreement must fail closed");
        assert!(error.contains("invalid block/state data"), "{error}");
        assert_eq!(mismatched[0].sky_light.data, before);

        let mut unknown = empty_column();
        unknown[0].state_ids[0] = u32::MAX;
        let before = unknown[0].sky_light.data.clone();
        let error = recompute_generated_sky(
            &mut unknown,
            crate::terrain::DimensionProfile::OVERWORLD,
        )
        .expect_err("unknown state id must fail closed");
        assert!(error.contains("invalid block/state data"), "{error}");
        assert_eq!(unknown[0].sky_light.data, before);
    }

    #[test]
    fn igloo_roof_added_by_generation_features_occludes_seeded_sky() {
        let mut sections = empty_column();
        let snowy_plains = crate::biome_registry::id("snowy_plains");
        let stone = worldgen::STONE;
        for section in &mut sections {
            section.biomes.fill(snowy_plains);
        }
        for z in 0..16 {
            for x in 0..16 {
                sections[(64 - worldgen::MIN_Y) as usize / 16]
                    .set(x, (64 - worldgen::MIN_Y) as usize % 16, z, stone);
                for y in 65..worldgen::HEIGHT + worldgen::MIN_Y {
                    let relative_y = (y - worldgen::MIN_Y) as usize;
                    sections[relative_y / 16]
                        .sky_light
                        .set(x as u8, (relative_y % 16) as u8, z as u8, 15);
                }
            }
        }

        // Seed 42's pinned linear spread places an igloo at chunk (1,6).
        crate::feature_placement::apply_passes(&mut sections, 1, 6, 42);
        let snow_block = worldgen::block_id("minecraft:snow_block").unwrap();
        let roof = sections
            .iter()
            .flat_map(|section| {
                section.blocks.iter().enumerate().filter_map(move |(cell, &id)| {
                    if id != snow_block { return None; }
                    let y = section.y as i32 * 16 + ((cell >> 8) & 15) as i32;
                    (y > 64).then_some((cell & 15, y, (cell >> 4) & 15))
                })
            })
            .max_by_key(|(_, y, _)| *y)
            .expect("the Native igloo top template places snow-block roof cells");
        assert_eq!(
            sections[((roof.1 - worldgen::MIN_Y) as usize) / 16]
                .sky_light
                .get(roof.0 as u8, ((roof.1 - worldgen::MIN_Y) as usize % 16) as u8, roof.2 as u8),
            15,
            "feature placement itself leaves the terrain-pass direct-sky seed stale"
        );

        recompute_generated_sky(&mut sections, crate::terrain::DimensionProfile::OVERWORLD)
            .expect("igloo test column uses the Overworld profile");
        let relative_y = (roof.1 - worldgen::MIN_Y) as usize;
        let roof_state = sections[relative_y / 16]
            .get_state(roof.0, relative_y % 16, roof.2);
        assert!(
            !optical_or_opaque(roof_state).propagates_skylight_down,
            "the selected igloo roof state must occlude direct sky"
        );
        assert_eq!(
            sky_light_at(&sections, roof.0, relative_y, roof.2),
            0,
            "opaque igloo roof cells must not retain direct skylight"
        );
        assert!(
            sky_light_at(&sections, roof.0, relative_y - 1, roof.2) < 15,
            "the roof must reduce direct sky in the cell below it"
        );
    }

    #[test]
    fn production_generate_chunk_sky_bytes_match_independent_recompute_after_features() {
        let chunk_x = 0;
        let chunk_z = 0;
        let seed = 42;
        let generation_started = std::time::Instant::now();
        let generated = crate::worldgen::generate_chunk(chunk_x, chunk_z, seed);
        let generation_elapsed = generation_started.elapsed();

        // Ore is only introduced by the real feature pass; this guards against
        // accidentally replacing the production fixture with a terrain-only column.
        let ore_ids: Vec<u32> = [
            "coal_ore", "deepslate_coal_ore", "iron_ore", "deepslate_iron_ore",
            "gold_ore", "deepslate_gold_ore", "redstone_ore", "deepslate_redstone_ore",
            "diamond_ore", "deepslate_diamond_ore", "lapis_ore", "deepslate_lapis_ore",
            "copper_ore", "deepslate_copper_ore", "emerald_ore", "deepslate_emerald_ore",
        ]
        .into_iter()
        .map(|name| crate::worldgen::block_id(name).expect("generated ore block is registered"))
        .collect();
        assert!(
            generated.sections.iter().flat_map(|section| &section.blocks)
                .any(|block| ore_ids.contains(block)),
            "the production fixture must contain an ore placed by apply_passes"
        );

        // Re-sample final Native states through the independent world-coordinate
        // path, then compare the exact packed light bytes that CB49 serializes.
        let recompute_started = std::time::Instant::now();
        let expected_field = solve_sky(
            &generated.sections,
            (chunk_x, chunk_z),
            |world_x, world_y, world_z| {
                let x = (world_x - chunk_x * WIDTH as i32) as usize;
                let z = (world_z - chunk_z * WIDTH as i32) as usize;
                let relative_y = (world_y - crate::worldgen::MIN_Y) as usize;
                generated.sections[relative_y / SECTION_HEIGHT]
                    .get_state(x, relative_y % SECTION_HEIGHT, z)
            },
        );
        let mut expected_sections = generated.sections.clone();
        apply_sky_to_sections(&mut expected_sections, &expected_field);
        let recompute_elapsed = recompute_started.elapsed();

        for (section_index, (actual, expected)) in generated.sections.iter()
            .zip(&expected_sections).enumerate()
        {
            assert_eq!(
                actual.sky_light.data,
                expected.sky_light.data,
                "CB49 sky bytes differ in generated section {} (Y={})",
                section_index,
                actual.y,
            );
        }
        eprintln!(
            "generated_sky_production_diff seed={seed} chunk=({chunk_x},{chunk_z}) generation_us={} independent_recompute_us={} sections={}",
            generation_elapsed.as_micros(),
            recompute_elapsed.as_micros(),
            generated.sections.len(),
        );
    }

    fn world_chunk(x: i32, z: i32) -> crate::worldgen::WorldChunk {
        crate::worldgen::WorldChunk {
            x, z,
            seed: 42,
            sections: empty_column(),
            heightmaps: Vec::new(),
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

    fn region() -> std::collections::HashMap<(i32, i32), crate::worldgen::WorldChunk> {
        let mut m = std::collections::HashMap::new();
        for dx in -1..=1i32 {
            for dz in -1..=1i32 {
                m.insert((dx, dz), world_chunk(dx, dz));
            }
        }
        m
    }

    fn region_field<'a>(
        results: &'a [((i32, i32), Vec<u8>)],
        pos: (i32, i32),
    ) -> &'a Vec<u8> {
        &results.iter().find(|(p, _)| *p == pos).unwrap().1
    }

    #[test]
    fn sky_region_propagates_laterally_across_loaded_chunk_edge() {
        let mut chunks=region();
        let stone=worldgen::STONE;
        let center=chunks.get_mut(&(0,0)).unwrap();
        put(&mut center.sections,15,195,0,stone); // world roof y=131
        let results=solve_sky_region((0,0),&chunks,|x,y,z| {
            let chunk=&chunks[&(x>>4,z>>4)];
            crate::block_states::state_of(chunk.block_at((x&15) as usize,y,(z&15) as usize))
        }).unwrap();
        assert_eq!(at(region_field(&results,(0,0)),15,195,0),0);
        assert_eq!(at(region_field(&results,(0,0)),15,194,0),14);
        assert_eq!(at(region_field(&results,(1,0)),0,194,0),15);
        put(&mut chunks.get_mut(&(0,0)).unwrap().sections,15,195,0,worldgen::AIR);
        let opened=solve_sky_region((0,0),&chunks,|x,y,z| {
            let chunk=&chunks[&(x>>4,z>>4)];
            crate::block_states::state_of(chunk.block_at((x&15) as usize,y,(z&15) as usize))
        }).unwrap();
        assert_eq!(at(region_field(&opened,(0,0)),15,194,0),15);
        put(&mut chunks.get_mut(&(0,0)).unwrap().sections,15,195,0,stone);
        let restored=solve_sky_region((0,0),&chunks,|x,y,z| {
            let chunk=&chunks[&(x>>4,z>>4)];
            crate::block_states::state_of(chunk.block_at((x&15) as usize,y,(z&15) as usize))
        }).unwrap();
        assert_eq!(at(region_field(&restored,(0,0)),15,194,0),14);
    }

    #[test]
    fn timed_sky_region_is_byte_identical_and_reports_phase_work() {
        let mut chunks = region();
        put(&mut chunks.get_mut(&(0, 0)).unwrap().sections, 15, 195, 0, worldgen::STONE);
        let state_at = |x: i32, y: i32, z: i32| {
            let chunk = &chunks[&(x >> 4, z >> 4)];
            crate::block_states::state_of(
                chunk.block_at((x & 15) as usize, y, (z & 15) as usize),
            )
        };
        let reference = solve_sky_region((0, 0), &chunks, state_at).unwrap();
        let (measured, times) = solve_sky_region_with_timing((0, 0), &chunks, state_at, true);
        assert_eq!(measured.unwrap(), reference);
        assert_eq!(times.region_solves, 1);
        assert_eq!(times.local_solves, 0);
        assert_eq!(times.state_samples, REGION_CELLS);
        assert!(times.edge_seeds > 0);
        assert!(times.queue_pops > 0);
        assert!(times.neighbor_visits > 0);
    }

    #[test]
    fn solve_region_needs_all_nine_neighbours() {
        let mut one = std::collections::HashMap::new();
        one.insert((0, 0), world_chunk(0, 0));
        assert!(solve_region((0, 0), &one).is_none());
        let full = region();
        assert!(solve_region((0, 0), &full).is_some());
        assert!(solve_region((5, 5), &full).is_none());
    }

    #[test]
    fn solve_region_propagates_across_the_chunk_border() {
        let mut chunks = region();
        let glowstone = worldgen::block_id("minecraft:glowstone").unwrap();
        // A source on the +X edge of chunk (0,0) must light the -X edge of
        // chunk (1,0). Single-chunk `solve` cannot see it at all.
        let centre = chunks.get_mut(&(0, 0)).unwrap();
        put(&mut centre.sections, 15, 100, 8, glowstone);
        let single = solve(&chunks[&(1, 0)].sections);
        assert_eq!(at(&single, 0, 100, 8), 0, "single-chunk solver sees no neighbour");

        let results = solve_region((0, 0), &chunks).unwrap();
        let neighbour = region_field(&results, (1, 0));
        assert_eq!(at(neighbour, 0, 100, 8), 14, "15 - opacity(air)1 = 14");
        assert_eq!(at(neighbour, 1, 100, 8), 13);
        assert_eq!(at(region_field(&results, (0, 0)), 15, 100, 8), 15);
    }

    #[test]
    fn solve_region_agrees_with_solve_when_light_cannot_reach_a_border() {
        // brewing_stand emits 1, so its field dies one cell away: both
        // solvers must agree exactly on the centre chunk.
        let mut chunks = region();
        let brew = worldgen::block_id("minecraft:brewing_stand").unwrap();
        let centre = chunks.get_mut(&(0, 0)).unwrap();
        put(&mut centre.sections, 8, 100, 8, brew);
        let results = solve_region((0, 0), &chunks).unwrap();
        assert_eq!(
            region_field(&results, (0, 0)),
            &solve(&chunks[&(0, 0)].sections)
        );
    }

    #[test]
    fn solve_region_does_not_wrap_at_the_region_edge() {
        let mut chunks = region();
        let glowstone = worldgen::block_id("minecraft:glowstone").unwrap();
        let corner = chunks.get_mut(&(1, 1)).unwrap();
        put(&mut corner.sections, 15, 100, 8, glowstone);
        let results = solve_region((0, 0), &chunks).unwrap();
        // (1,1) is the region's +X/+Z corner; its light must not wrap to the
        // opposite corner chunk (-1,-1).
        assert_eq!(at(region_field(&results, (-1, -1)), 0, 100, 8), 0);
        assert_eq!(at(region_field(&results, (1, 1)), 15, 100, 8), 15);
    }

    #[test]
    fn native_direct_sky_grass_air_trapped_chest_sequence() {
        let sections = empty_column();
        let pos = (8, crate::worldgen::MIN_Y + 100, 8);
        let grass = crate::block_states::state_of(crate::worldgen::GRASS_BLOCK);
        let chest = 12975; // native trapped_chest[facing=north,type=single,waterlogged=false]
        let solve_with = |target_state: u32| solve_sky(&sections, (0,0), |x,y,z| {
            if (x,y,z) == pos { target_state } else { crate::block_states::state_of(crate::worldgen::AIR) }
        });
        let grass_light=solve_with(grass);
        assert_eq!(at(&grass_light,8,100,8),0);
        let air_light=solve_with(0);
        assert_eq!(at(&air_light,8,100,8),15);
        let chest_light=solve_with(chest);
        assert_eq!(at(&chest_light,8,100,8),15);
        assert_eq!(at(&chest_light,8,101,8),15);
        assert_eq!(optical_for_state(chest).unwrap().light_dampening,0);
        assert!(optical_for_state(chest).unwrap().propagates_skylight_down);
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
