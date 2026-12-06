//! Root-owned world persistence with an explicit legacy Overworld and a
//! Native Nether chunk-only backend.
//!
//! This is a persistence seam, not dimension travel: only the legacy
//! `BlockWorld` owns online players and root playerdata. Nether records are
//! loaded and saved explicitly by key and are not exposed as a live player
//! world yet.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::{Deref, DerefMut};
use std::path::Path;

use crate::block_interaction::BlockWorld;
use crate::storage::{DimensionKey, NativeDimensionRegionStorage};
use crate::worldgen::WorldChunk;

fn registered_block_count() -> usize {
    crate::block_interaction::block_registry().len()
}

fn validate_chunk_block_ids(chunk: &WorldChunk) -> Result<(), String> {
    let block_count = registered_block_count();
    for (section_index, section) in chunk.sections.iter().enumerate() {
        for (block_index, &block_id) in section.blocks.iter().enumerate() {
            if block_id as usize >= block_count {
                return Err(format!(
                    "Native Nether chunk ({},{}) section {} block {} has unregistered block ID {}; registered IDs are 0..{}",
                    chunk.x, chunk.z, section_index, block_index, block_id, block_count
                ));
            }
        }
    }
    Ok(())
}

pub struct WorldSet {
    legacy_overworld: BlockWorld,
    nether_runtime: Option<NetherRuntime>,
    end_runtime: Option<EndRuntime>,
    end_last_save: Option<std::time::Instant>,
    end_last_autosave_attempt: Option<std::time::Instant>,
    nether_last_save: Option<std::time::Instant>,
    nether_last_autosave_attempt: Option<std::time::Instant>,
}

struct DimensionItemView<'a> {
    nether: Option<&'a NetherRuntime>,
    end: Option<&'a EndRuntime>,
}
impl crate::block_interaction::DimensionItemAccess for DimensionItemView<'_> {
    fn chunk_loaded(&self, dimension: DimensionKey, x: i32, z: i32) -> bool {
        match dimension {
            DimensionKey::TheNether => self.nether.is_some_and(|world| world.chunks.contains_key(&(x,z))),
            DimensionKey::TheEnd => self.end.is_some_and(|world| world.chunks.contains_key(&(x,z))),
            DimensionKey::Overworld => false,
        }
    }
    fn state_at(&self, dimension: DimensionKey, pos: crate::block_interaction::Pos) -> Option<u32> {
        if !(0..256).contains(&pos.1) { return Some(crate::block_states::state_of(crate::worldgen::AIR)); }
        match dimension {
            DimensionKey::TheNether => self.nether?.state(pos),
            DimensionKey::TheEnd => self.end?.state(pos),
            DimensionKey::Overworld => None,
        }
    }
    fn surface_height(&self, dimension: DimensionKey, x: i32, z: i32) -> Option<i32> {
        let chunk = match dimension {
            DimensionKey::TheNether => self.nether?.chunks.get(&(x >> 4, z >> 4)),
            DimensionKey::TheEnd => self.end?.chunks.get(&(x >> 4, z >> 4)),
            DimensionKey::Overworld => None,
        }?;
        Some(chunk.height_surface((x & 15) as usize, (z & 15) as usize))
    }

}

struct DimensionFluidView<'a> {
    worlds: &'a WorldSet,
    dimension: DimensionKey,
}

impl crate::block_interaction::PlayerFluidView for DimensionFluidView<'_> {
    fn min_y(&self) -> i32 { 0 }
    fn max_y(&self) -> i32 { 256 }
    fn chunk_loaded(&self, x: i32, z: i32) -> bool { self.worlds.loaded_dimension_chunk(self.dimension, x, z).is_some() }
    fn block(&self, pos: crate::block_interaction::Pos) -> Option<u32> {
        match self.dimension { DimensionKey::TheNether => self.worlds.nether_block(pos), DimensionKey::TheEnd => self.worlds.end_block(pos), DimensionKey::Overworld => None }
    }
    fn state_at(&self, pos: crate::block_interaction::Pos) -> u32 {
        match self.dimension { DimensionKey::TheNether => self.worlds.nether_state(pos), DimensionKey::TheEnd => self.worlds.end_state(pos), DimensionKey::Overworld => None }.unwrap_or(0)
    }
    fn fluid_occupancy_state(&self, pos: crate::block_interaction::Pos) -> Option<crate::fluid_dynamics::FluidState> {
        use crate::block_interaction::PlayerFluidView;
        use crate::fluid_dynamics::FluidState;
        use crate::fluids::FluidKind;
        let id = self.block(pos)?;
        let state = self.state_at(pos);
        if id == crate::worldgen::WATER || id == crate::worldgen::LAVA {
            let kind = if id == crate::worldgen::WATER { FluidKind::Water } else { FluidKind::Lava };
            let level = crate::state_props::state_value(state, "level")?.parse::<u8>().ok()?;
            if level == 0 { Some(FluidState::source(kind)) }
            else if level <= 15 { Some(FluidState::flowing(kind, 8 - (level & 7), level >= 8)) }
            else { None }
        } else if crate::state_props::state_value(state, "waterlogged") == Some("true") {
            Some(FluidState::source(FluidKind::Water))
        } else { None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetherWorldgenKind {
    NativeNoiseFill26_3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetherChunkRequest {
    Ready,
    Generate(NetherChunkGenerationJob),
}

/// A deterministic generation request safe to execute without the WorldSet lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetherChunkGenerationJob {
    pub chunk_x: i32,
    pub chunk_z: i32,
    pub seed: u64,
    pub worldgen: NetherWorldgenKind,
}

impl NetherChunkGenerationJob {
    pub fn generate(self) -> WorldChunk {
        match self.worldgen {
            NetherWorldgenKind::NativeNoiseFill26_3 => {
                crate::worldgen::generate_nether_chunk(self.chunk_x, self.chunk_z, self.seed)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndChunkRequest { Ready, Generate(EndChunkGenerationJob) }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndChunkGenerationJob { pub chunk_x: i32, pub chunk_z: i32, pub seed: u64 }
impl EndChunkGenerationJob {
    pub fn generate(self) -> WorldChunk { crate::worldgen::generate_end_chunk(self.chunk_x, self.chunk_z, self.seed) }
}

/// A generation job always retains its dimension until publication.
#[derive(Debug, Clone)]
pub enum DimensionChunkGenerationJob {
    Overworld(crate::block_interaction::ChunkGenerationJob),
    Nether(NetherChunkGenerationJob),
    End(EndChunkGenerationJob),
}
impl DimensionChunkGenerationJob {
    pub fn dimension(&self) -> DimensionKey { match self { Self::Overworld(_) => DimensionKey::Overworld,
        Self::Nether(_) => DimensionKey::TheNether, Self::End(_) => DimensionKey::TheEnd } }
    pub fn coords(&self) -> (i32,i32) { match self { Self::Overworld(job) => (job.x,job.z),
        Self::Nether(job) => (job.chunk_x,job.chunk_z), Self::End(job) => (job.chunk_x,job.chunk_z) } }
    pub fn generate(self) -> WorldChunk { match self { Self::Overworld(job) => job.generate(),
        Self::Nether(job) => job.generate(), Self::End(job) => job.generate() } }
}

/// Apply a dimension-local batch after validating every input. Each changed
/// chunk has its heightmaps rebuilt once; the caller settles its light after
/// all block states have been installed.
fn apply_dimension_state_batch(
    chunks: &mut BTreeMap<(i32, i32), WorldChunk>, dirty: &mut BTreeSet<(i32, i32)>,
    profile: crate::terrain::DimensionProfile,
    edits: &[(crate::block_interaction::Pos, u32)],
) -> Result<BTreeSet<(i32, i32)>, String> {
    let mut unique = BTreeMap::new();
    for &(pos, state) in edits {
        if unique.insert(pos, state).is_some() { return Err(format!("duplicate dimension edit at {pos:?}")); }
        crate::block_states::block_of_state(state).ok_or_else(|| format!("unknown dimension block state {state}"))?;
        if pos.1 < profile.min_y || pos.1 >= profile.max_y() { return Err(format!("dimension block y={} out of bounds", pos.1)); }
        let chunk = chunks.get(&(pos.0 >> 4, pos.2 >> 4)).ok_or_else(|| format!("dimension chunk for {pos:?} not loaded"))?;
        let section_index = ((pos.1 - profile.min_y) / 16) as usize;
        let section = chunk.sections.get(section_index).ok_or("dimension section missing")?;
        let (x, y, z) = ((pos.0 & 15) as usize, ((pos.1 - profile.min_y) & 15) as usize, (pos.2 & 15) as usize);
        if section.get_state(x, y, z) != state && chunk.block_entities.iter().any(|be| (be.x, be.y, be.z) == pos) {
            return Err(format!("dimension block entity at {pos:?} has no implemented lifecycle"));
        }
    }
    let mut changed = BTreeSet::new();
    for (pos, state) in unique {
        let key = (pos.0 >> 4, pos.2 >> 4);
        let chunk = chunks.get_mut(&key).expect("batch preflight checked the chunk");
        let section = &mut chunk.sections[((pos.1 - profile.min_y) / 16) as usize];
        let (x, y, z) = ((pos.0 & 15) as usize, ((pos.1 - profile.min_y) & 15) as usize, (pos.2 & 15) as usize);
        if section.get_state(x, y, z) == state { continue; }
        section.set_state(x, y, z, state)?;
        changed.insert(key);
        chunk.native_light_on = false;
        dirty.insert(key);
    }
    for key in &changed {
        let chunk = chunks.get_mut(key).expect("changed chunk exists");
        chunk.heightmaps = crate::worldgen::compute_heightmaps_for_min_y(&chunk.sections, profile.min_y, &HashMap::new());
    }
    Ok(changed)
}

struct EndRuntime {
    storage: NativeDimensionRegionStorage,
    seed: u64,
    chunks: BTreeMap<(i32, i32), WorldChunk>,
    external: BTreeSet<(i32, i32)>,
    dirty: BTreeSet<(i32, i32)>,
}
impl EndRuntime {
    fn new(root: &Path, seed: u64) -> Self {
        Self { storage: NativeDimensionRegionStorage::new(root, DimensionKey::TheEnd, seed), seed,
            chunks: BTreeMap::new(), external: BTreeSet::new(), dirty: BTreeSet::new() }
    }
    fn is_dirty(&self) -> bool { !self.dirty.is_empty() || self.storage.is_dirty() }
    fn relight(&mut self, center: (i32, i32), mark_dirty: bool) -> Result<(), String> {
        let (block, sky) = {
            let nearby: HashMap<_, _> = self.chunks.iter()
                .filter(|((x,z),_)| (i64::from(*x)-i64::from(center.0)).abs() <= 2 && (i64::from(*z)-i64::from(center.1)).abs() <= 2)
                .map(|(pos,chunk)| (*pos,chunk)).collect();
            let block = crate::light_engine::solve_loaded_block_neighborhood_with_timing(
                center, &nearby, &HashMap::new(), false).0.ok_or("End block-light neighborhood invalid")?;
            let sky = if nearby.len() == 1 {
                let chunk = nearby.get(&center).ok_or("End light center missing")?;
                let mut sections = chunk.sections.clone();
                crate::light_engine::recompute_generated_sky(&mut sections, crate::terrain::DimensionProfile::THE_END)?;
                vec![(center, sections.iter().flat_map(|section| (0..4096).map(move |i| {
                    section.sky_light.get((i & 15) as u8, (i >> 8) as u8, ((i >> 4) & 15) as u8)
                })).collect::<Vec<_>>())]
            } else {
                crate::light_engine::solve_loaded_sky_neighborhood(center, &nearby).ok_or("End sky-light neighborhood invalid")?
            };
            (block,sky)
        };
        for (fields, skylight) in [(block, false), (sky, true)] {
            for (pos, field) in fields {
                let chunk = self.chunks.get_mut(&pos).ok_or("End light output chunk missing")?;
                let changed = field.iter().enumerate().any(|(index, &value)| {
                    let section = &chunk.sections[index / 4096];
                    let local = index % 4096;
                    let layer = if skylight { &section.sky_light } else { &section.block_light };
                    layer.get((local & 15) as u8, (local >> 8) as u8, ((local >> 4) & 15) as u8) != value
                });
                if changed {
                    if skylight { crate::light_engine::apply_sky_to_sections(&mut chunk.sections, &field); }
                    else { crate::light_engine::apply_to_sections(&mut chunk.sections, &field); }
                    chunk.native_light_on = false;
                    if mark_dirty { self.dirty.insert(pos); }
                }
            }
        }
        Ok(())
    }
    fn load(&mut self, x: i32, z: i32) -> Result<Option<(WorldChunk, bool)>, String> {
        if let Some(chunk) = self.chunks.get(&(x,z)) { return Ok(Some((chunk.clone(), self.external.contains(&(x,z))))); }
        let Some((mut chunk, external)) = self.storage.load_chunk_checked_with_source(x,z)? else { return Ok(None) };
        if (chunk.x,chunk.z,chunk.seed) != (x,z,self.seed) { return Err("End chunk identity mismatch".into()); }
        if !chunk.native_light_on {
            crate::light_engine::recompute(&mut chunk.sections);
            crate::light_engine::recompute_generated_sky(&mut chunk.sections, crate::terrain::DimensionProfile::THE_END)?;
        }
        self.chunks.insert((x,z), chunk);
        if external { self.external.insert((x,z)); }
        self.relight((x,z), false)?;
        Ok(Some((self.chunks[&(x,z)].clone(), external)))
    }
    fn publish(&mut self, mut chunk: WorldChunk) -> Result<bool, String> {
        if chunk.seed != self.seed { return Err("End chunk seed mismatch".into()); }
        validate_chunk_block_ids(&chunk)?;
        WorldChunk::from_full_chunk_nbt_native_with_profile(&chunk.try_to_full_chunk_nbt()?, chunk.seed,
            crate::terrain::DimensionProfile::THE_END)?;
        let key = (chunk.x,chunk.z);
        if self.chunks.contains_key(&key) || self.storage.load_chunk_checked(chunk.x,chunk.z)?.is_some() { return Ok(false); }
        if !chunk.native_light_on {
            crate::light_engine::recompute(&mut chunk.sections);
            crate::light_engine::recompute_generated_sky(&mut chunk.sections, crate::terrain::DimensionProfile::THE_END)?;
        }
        self.chunks.insert(key,chunk); self.dirty.insert(key);
        self.relight(key, true)?;
        Ok(true)
    }
    fn store(&mut self, mut chunk: WorldChunk) -> Result<(), String> {
        if chunk.seed != self.seed { return Err("End chunk seed mismatch".into()); }
        validate_chunk_block_ids(&chunk)?;
        let key = (chunk.x, chunk.z);
        let old = self.load(chunk.x, chunk.z)?.map(|(chunk,_)| chunk);
        match old.as_ref() {
            Some(previous) if same_light_inputs(previous, &chunk) => chunk.native_light_on &= previous.native_light_on,
            _ => chunk.native_light_on = false,
        }
        WorldChunk::from_full_chunk_nbt_native_with_profile(&chunk.try_to_full_chunk_nbt()?, chunk.seed,
            crate::terrain::DimensionProfile::THE_END)?;
        if !chunk.native_light_on {
            crate::light_engine::recompute(&mut chunk.sections);
            crate::light_engine::recompute_generated_sky(&mut chunk.sections, crate::terrain::DimensionProfile::THE_END)?;
        }
        self.chunks.insert(key, chunk);
        self.dirty.insert(key);
        self.relight(key, true)?;
        Ok(())
    }
    fn block(&self, pos: crate::block_interaction::Pos) -> Option<u32> {
        if !(0..256).contains(&pos.1) { return None; }
        let chunk = self.chunks.get(&(pos.0 >> 4, pos.2 >> 4))?;
        Some(chunk.block_at((pos.0 & 15) as usize, pos.1, (pos.2 & 15) as usize))
    }
    fn set_block(&mut self, pos: crate::block_interaction::Pos, block: u32) -> Result<bool, String> {
        if block as usize >= registered_block_count() { return Err(format!("End block ID {block} is not registered")); }
        self.set_state(pos, crate::block_states::state_of(block))
    }
    fn state(&self, pos: crate::block_interaction::Pos) -> Option<u32> {
        if !(0..256).contains(&pos.1) { return None; }
        let chunk = self.chunks.get(&(pos.0 >> 4, pos.2 >> 4))?;
        let section = chunk.sections.get((pos.1 / 16) as usize)?;
        Some(section.get_state((pos.0 & 15) as usize, (pos.1 & 15) as usize, (pos.2 & 15) as usize))
    }
    fn set_state(&mut self, pos: crate::block_interaction::Pos, state: u32) -> Result<bool, String> {
        crate::block_states::block_of_state(state).ok_or_else(|| format!("unknown End block state {state}"))?;
        if !(0..256).contains(&pos.1) { return Err("End block y is out of bounds".into()); }
        let key = (pos.0 >> 4, pos.2 >> 4);
        let chunk = self.chunks.get_mut(&key).ok_or("End chunk is not loaded")?;
        if chunk.block_entities.iter().any(|be| (be.x,be.y,be.z) == pos) {
            return Err("End block entity lifecycle is unsupported; refusing replacement".into());
        }
        let section = &mut chunk.sections[(pos.1 / 16) as usize];
        let (x,y,z) = ((pos.0 & 15) as usize, (pos.1 & 15) as usize, (pos.2 & 15) as usize);
        if section.get_state(x,y,z) == state { return Ok(false); }
        section.set_state(x,y,z,state)?;
        chunk.native_light_on = false;
        chunk.heightmaps = crate::worldgen::compute_heightmaps_for_min_y(&chunk.sections, 0, &std::collections::HashMap::new());
        self.dirty.insert(key);
        self.relight(key, true)?;
        Ok(true)
    }
    fn save(&mut self) -> Result<(), String> {
        for key in &self.dirty {
            self.storage.save_chunk(self.chunks.get(key).ok_or("dirty End chunk missing")?)?;
        }
        self.storage.flush()?;
        self.dirty.clear(); Ok(())
    }
}

#[derive(Debug, Clone)]
enum NetherEntityState {
    Mob(crate::mob_spawn::Mob),
    DroppedItem(crate::inventory::DroppedItem),
}

impl NetherEntityState {
    fn id(&self) -> u32 {
        match self {
            Self::Mob(mob) => mob.id,
            Self::DroppedItem(item) => item.entity_id,
        }
    }
}

struct NetherRuntime {
    seed: u64,
    profile: crate::terrain::DimensionProfile,
    worldgen: NetherWorldgenKind,
    storage: NativeDimensionRegionStorage,
    chunks: BTreeMap<(i32, i32), WorldChunk>,
    external_chunks: BTreeSet<(i32, i32)>,
    dirty_chunks: BTreeSet<(i32, i32)>,
    block_ticks: crate::block_ticks::BlockTicks,
    fluid_ticks: crate::fluid_dynamics::FluidRuntime,
    entities: BTreeMap<u32, NetherEntityState>,
}

impl NetherRuntime {
    fn new(storage: NativeDimensionRegionStorage, seed: u64) -> Self {
        let mut fluid_ticks = crate::fluid_dynamics::FluidRuntime::new();
        fluid_ticks.fast_lava = true;
        Self {
            seed,
            profile: crate::terrain::DimensionProfile::THE_NETHER,
            worldgen: NetherWorldgenKind::NativeNoiseFill26_3,
            storage,
            chunks: BTreeMap::new(),
            external_chunks: BTreeSet::new(),
            dirty_chunks: BTreeSet::new(),
            block_ticks: crate::block_ticks::BlockTicks::new(),
            fluid_ticks,
            entities: BTreeMap::new(),
        }
    }

    fn is_dirty(&self) -> bool {
        !self.dirty_chunks.is_empty()
            || self.storage.is_dirty()
            || self.block_ticks.pending() != 0
            || self.fluid_ticks.pending() != 0
            || !self.entities.is_empty()
    }

    // Nether has no sky light. Rebuild block light over loaded neighbors so
    // sources at chunk boundaries affect both sides and removed sources fade.
    // The native light-on flag remains false after any change: unloaded
    // neighbors have not been certified by this loaded-neighborhood solver.
    fn relight(&mut self, center: (i32, i32), mark_dirty: bool) -> Result<(), String> {
        let nearby: HashMap<_, _> = self.chunks.iter()
            .filter(|((x, z), _)| (i64::from(*x) - i64::from(center.0)).abs() <= 2
                && (i64::from(*z) - i64::from(center.1)).abs() <= 2)
            .map(|(pos, chunk)| (*pos, chunk)).collect();
        if nearby.len() == 1 && nearby.get(&center).is_some_and(|chunk| chunk.native_light_on) {
            return Ok(());
        }
        let fields = crate::light_engine::solve_loaded_block_neighborhood_with_timing(
            center, &nearby, &HashMap::new(), false).0.ok_or("Nether block-light neighborhood invalid")?;
        for (pos, field) in fields {
            let chunk = self.chunks.get_mut(&pos).ok_or("Nether light output chunk missing")?;
            let changed = field.iter().enumerate().any(|(index, &value)| {
                let section = &chunk.sections[index / 4096];
                let local = index % 4096;
                section.block_light.get((local & 15) as u8, (local >> 8) as u8, ((local >> 4) & 15) as u8) != value
            });
            if changed {
                crate::light_engine::apply_to_sections(&mut chunk.sections, &field);
                chunk.native_light_on = false;
                if mark_dirty { self.dirty_chunks.insert(pos); }
            }
        }
        Ok(())
    }

    fn load_chunk(&mut self, cx: i32, cz: i32) -> Result<Option<(WorldChunk, bool)>, String> {
        if let Some(chunk) = self.chunks.get(&(cx, cz)) {
            return Ok(Some((chunk.clone(), self.external_chunks.contains(&(cx, cz)))));
        }
        let Some((chunk, external)) = self.storage.load_chunk_checked_with_source(cx, cz)? else {
            return Ok(None);
        };
        if (chunk.x, chunk.z, chunk.seed) != (cx, cz, self.seed) {
            return Err(format!(
                "Native Nether chunk identity mismatch at ({cx},{cz}): got ({},{},{})",
                chunk.x, chunk.z, chunk.seed
            ));
        }
        self.chunks.insert((cx, cz), chunk);
        if external { self.external_chunks.insert((cx, cz)); }
        self.relight((cx, cz), false)?;
        Ok(Some((self.chunks[&(cx, cz)].clone(), external)))
    }

    fn publish_if_missing(&mut self, chunk: WorldChunk) -> Result<bool, String> {
        if chunk.seed != self.seed {
            return Err("invalid generated Nether chunk identity".into());
        }
        validate_chunk_block_ids(&chunk)?;
        WorldChunk::from_full_chunk_nbt_with_profile(
            &chunk.to_full_chunk_nbt(), chunk.seed, self.profile,
        ).map_err(|error| format!("validate generated Nether chunk ({},{}): {error}", chunk.x, chunk.z))?;
        let key = (chunk.x, chunk.z);
        // A job may be published without a prior lookup, or another request
        // may have loaded/persisted the coordinate while it was generating.
        // Never let the generated copy replace an existing Native chunk.
        if self.load_chunk(key.0, key.1)?.is_some() { return Ok(false); }
        self.chunks.insert(key, chunk);
        self.dirty_chunks.insert(key);
        self.relight(key, true)?;
        Ok(true)
    }

    fn store_chunk(&mut self, chunk: WorldChunk) -> Result<(), String> {
        if chunk.seed != self.seed {
            return Err("Native Nether chunk seed does not match its runtime".into());
        }
        validate_chunk_block_ids(&chunk)?;
        let key = (chunk.x, chunk.z);
        // A caller may submit an edited copy without first loading it into
        // this runtime. Read the stored version before replacement so light
        // validity cannot be retained blindly across block-content changes.
        let previous = if let Some(cached) = self.chunks.get(&key) {
            Some((*cached).clone())
        } else {
            self.storage
                .load_chunk_checked_with_source(chunk.x, chunk.z)?
                .map(|(stored, _external)| stored)
        };
        let mut chunk = chunk;
        match previous.as_ref() {
            Some(old) if same_light_inputs(old, &chunk) => {
                // A caller cannot resurrect a previously stale flag by
                // flipping the metadata alone; only preserve trusted true.
                chunk.native_light_on &= old.native_light_on;
            }
            _ => chunk.native_light_on = false,
        }
        let encoded = chunk.try_to_full_chunk_nbt()
            .map_err(|error| format!("validate Native Nether chunk ({},{}): {error}", chunk.x, chunk.z))?;
        WorldChunk::from_full_chunk_nbt_native_with_profile(
            &encoded, chunk.seed, self.profile,
        ).map_err(|error| format!("validate Native Nether chunk ({},{}): {error}", chunk.x, chunk.z))?;
        self.chunks.insert(key, chunk);
        self.external_chunks.remove(&key);
        self.dirty_chunks.insert(key);
        self.relight(key, true)?;
        Ok(())
    }

    fn set_block(&mut self, pos: crate::block_interaction::Pos, id: u32) -> Result<bool, String> {
        if id as usize >= registered_block_count() {
            return Err(format!("Nether block ID {id} is not registered"));
        }
        self.set_state(pos, crate::block_states::state_of(id))
    }

    fn set_state(&mut self, pos: crate::block_interaction::Pos, state: u32) -> Result<bool, String> {
        crate::block_states::block_of_state(state).ok_or_else(|| format!("unknown Nether block state {state}"))?;
        if pos.1 < self.profile.min_y || pos.1 >= self.profile.max_y() {
            return Err(format!("Nether block y={} is outside {}..{}", pos.1, self.profile.min_y, self.profile.max_y()));
        }
        let key = (pos.0 >> 4, pos.2 >> 4);
        let chunk = self.chunks.get_mut(&key)
            .ok_or_else(|| format!("Nether chunk ({},{}) is not loaded", key.0, key.1))?;
        let section_index = ((pos.1 - self.profile.min_y) / 16) as usize;
        let section = chunk.sections.get_mut(section_index)
            .ok_or_else(|| format!("Nether section {section_index} is missing in chunk ({},{})", key.0, key.1))?;
        let (x, y, z) = ((pos.0 & 15) as usize, ((pos.1 - self.profile.min_y) & 15) as usize, (pos.2 & 15) as usize);
        if section.get_state(x, y, z) == state { return Ok(false); }
        if chunk.block_entities.iter().any(|block_entity| (block_entity.x, block_entity.y, block_entity.z) == pos) {
            return Err(format!("Nether block entity at {pos:?} has no implemented lifecycle; refusing block replacement"));
        }
        section.set_state(x, y, z, state)?;
        // This solver cannot certify light from neighbors that are not loaded.
        chunk.native_light_on = false;
        chunk.heightmaps = crate::worldgen::compute_heightmaps_for_min_y(
            &chunk.sections, self.profile.min_y, &HashMap::new(),
        );
        self.dirty_chunks.insert(key);
        self.relight(key, true)?;
        Ok(true)
    }

    fn block(&self, pos: crate::block_interaction::Pos) -> Option<u32> {
        if pos.1 < self.profile.min_y || pos.1 >= self.profile.max_y() { return None; }
        let key = (pos.0 >> 4, pos.2 >> 4);
        let chunk = self.chunks.get(&key)?;
        let section = chunk.sections.get(((pos.1 - self.profile.min_y) / 16) as usize)?;
        Some(section.get((pos.0 & 15) as usize, ((pos.1 - self.profile.min_y) & 15) as usize, (pos.2 & 15) as usize))
    }

    fn state(&self, pos: crate::block_interaction::Pos) -> Option<u32> {
        if pos.1 < self.profile.min_y || pos.1 >= self.profile.max_y() { return None; }
        let chunk = self.chunks.get(&(pos.0 >> 4, pos.2 >> 4))?;
        let section = chunk.sections.get(((pos.1 - self.profile.min_y) / 16) as usize)?;
        Some(section.get_state((pos.0 & 15) as usize, ((pos.1 - self.profile.min_y) & 15) as usize, (pos.2 & 15) as usize))
    }

    fn save(&mut self) -> Result<(), String> {
        if self.entities.iter().any(|(key, entity)| *key != entity.id()) {
            return Err("Native Nether runtime entity key mismatch".into());
        }
        if !self.entities.is_empty() {
            return Err("Native Nether entity persistence is unsupported; refusing to save and lose dimension entities".into());
        }
        if self.block_ticks.pending() != 0 || self.fluid_ticks.pending() != 0 {
            return Err("Native Nether scheduled tick persistence is unsupported; refusing to save and lose pending ticks".into());
        }
        let dirty: Vec<_> = self.dirty_chunks.iter().copied().collect();
        for key in dirty {
            let chunk = self.chunks.get(&key)
                .ok_or_else(|| format!("dirty Nether chunk {key:?} is missing from runtime"))?;
            self.storage.save_chunk(chunk)?;
        }
        self.storage.flush()?;
        self.dirty_chunks.clear();
        Ok(())
    }
}

fn same_light_inputs(left: &WorldChunk, right: &WorldChunk) -> bool {
    // Any block change can alter opacity/emission. Changed saved light arrays
    // are also treated conservatively as untrusted unless a later path
    // explicitly recomputes and certifies them.
    left.sections.len() == right.sections.len()
        && left.sections.iter().zip(&right.sections).all(|(a, b)| {
            a.y == b.y
                && a.blocks == b.blocks
                && a.block_light.data == b.block_light.data
                && a.sky_light.data == b.sky_light.data
        })
}

impl WorldSet {
    /// Wrap the existing project world without reopening, copying, or moving
    /// its root `WorldStorage`. Test-only in-memory worlds have no storage root
    /// and consequently cannot access persistent dimension chunks.
    pub fn from_legacy_overworld(legacy_overworld: BlockWorld) -> Self {
        let nether_runtime = legacy_overworld.storage.as_ref().map(|storage| {
            NetherRuntime::new(NativeDimensionRegionStorage::new(
                storage.root(),
                DimensionKey::TheNether,
                legacy_overworld.seed,
            ), legacy_overworld.seed)
        });
        let end_runtime = legacy_overworld.storage.as_ref().map(|storage| EndRuntime::new(storage.root(), legacy_overworld.seed));
        Self {
            legacy_overworld,
            nether_runtime,
            end_runtime,
            end_last_save: None,
            end_last_autosave_attempt: None,
            nether_last_save: None,
            nether_last_autosave_attempt: None,
        }
    }

    pub fn legacy_overworld(&self) -> &BlockWorld {
        &self.legacy_overworld
    }

    pub fn legacy_overworld_mut(&mut self) -> &mut BlockWorld {
        &mut self.legacy_overworld
    }

    pub(crate) fn loaded_dimension_chunk(&self, dimension: DimensionKey, x: i32, z: i32) -> Option<&WorldChunk> {
        match dimension {
            DimensionKey::Overworld => self.legacy_overworld.chunk(x, z),
            DimensionKey::TheNether => self.nether_runtime.as_ref()?.chunks.get(&(x, z)),
            DimensionKey::TheEnd => self.end_runtime.as_ref()?.chunks.get(&(x, z)),
        }
    }

    /// Sample loaded portal and fluid states for non-Overworld players before the shared tick.
    pub(crate) fn refresh_dimension_player_samples(&mut self) {
        let positions: Vec<_> = self.legacy_overworld.player_entity_ids.keys().filter_map(|key| {
            let dimension = self.legacy_overworld.player_dimension(*key);
            if dimension == DimensionKey::Overworld { return None; }
            let &(x, y, z) = self.legacy_overworld.players.get(key)?;
            Some((*key, dimension, (x, y, z)))
        }).collect();
        let mut samples = BTreeMap::new();
        let mut water_samples = BTreeMap::new();
        for (key, dimension, (x, y, z)) in positions {
            let view = DimensionFluidView { worlds: self, dimension };
            water_samples.insert(key, BlockWorld::player_water_sample_for_view(&view, x, y, z, y + 1.62));
            let (x, y, z) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
            for dy in 0..2 {
                let Some(y) = y.checked_add(dy) else { continue };
                let pos = (x, y, z);
                let state = match dimension {
                    DimensionKey::TheNether => self.nether_state(pos),
                    DimensionKey::TheEnd => self.end_state(pos),
                    DimensionKey::Overworld => None,
                };
                if let Some(state) = state { samples.insert((dimension, pos), state); }
            }
        }
        self.legacy_overworld.portal_dimension_states = samples;
        self.legacy_overworld.dimension_water_samples = water_samples;
    }

    pub(crate) fn tick_simulation_at_with<F>(&mut self, now: std::time::Instant, on_step: F)
        -> crate::block_interaction::WorldSimulationBatch
    where F: FnMut(&mut BlockWorld, &crate::block_interaction::WorldSimulationStep) {
        let view = DimensionItemView { nether: self.nether_runtime.as_ref(), end: self.end_runtime.as_ref() };
        let batch = self.legacy_overworld.tick_simulation_at_with_dimension_view(now,Some(&view),on_step);
        for step in &batch.steps {
            crate::dimension_tnt::tick_end_tnt(self);
            self.tick_end_fire(step.game_time);
        }
        batch
    }

    /// Store a fire tick in its native chunk list, preserving every other tick.
    pub(crate) fn schedule_end_fire(&mut self, pos: crate::block_interaction::Pos, due: i64) -> Result<(),String> {
        let runtime=self.end_runtime.as_mut().ok_or("End storage unavailable")?;
        let key=(pos.0>>4,pos.2>>4);
        let chunk=runtime.chunks.get_mut(&key).ok_or("End fire chunk not loaded")?;
        let delay=i32::try_from(due.checked_sub(chunk.native_last_update).ok_or("End fire tick overflow")?)
            .map_err(|_|"End fire tick delay is not representable")?;
        let list=chunk.native_block_ticks.get_or_insert_with(Vec::new);
        if list.iter().any(|tag| matches!(tag,crate::nbt::Tag::Compound(c)
            if c.get_string("i")==Some("minecraft:fire") && c.get_int("x")==Some(pos.0)
                && c.get_int("y")==Some(pos.1) && c.get_int("z")==Some(pos.2))) { return Ok(()); }
        let mut tick=crate::nbt::Compound::new();
        tick.put_string("i","minecraft:fire").put_int("x",pos.0).put_int("y",pos.1)
            .put_int("z",pos.2).put_int("t",delay).put_int("p",0);
        list.push(crate::nbt::Tag::Compound(tick));
        runtime.dirty.insert(key);
        Ok(())
    }

    fn tick_end_fire(&mut self, now: i64) {
        let mut due=Vec::new();
        let Some(runtime)=self.end_runtime.as_mut() else { return };
        for (&key,chunk) in &mut runtime.chunks {
            let Some(ticks)=chunk.native_block_ticks.as_mut() else { continue };
            ticks.retain(|tag| {
                let crate::nbt::Tag::Compound(tick)=tag else { return true };
                if tick.get_string("i")!=Some("minecraft:fire") { return true; }
                let (Some(x),Some(y),Some(z),Some(delay),Some(_priority))=(tick.get_int("x"),tick.get_int("y"),tick.get_int("z"),tick.get_int("t"),tick.get_int("p")) else { return true };
                if (x>>4,z>>4)!=key || !(0..256).contains(&y) { return true; }
                let Some(trigger)=chunk.native_last_update.checked_add(i64::from(delay)) else { return true };
                if trigger>now { return true; }
                due.push((x,y,z)); runtime.dirty.insert(key); false
            });
        }
        for pos in due { crate::dimension_fire::tick_end_fire(self,pos,now); }
    }

    /// Replace only the legacy world. The Nether region backend is rebuilt
    /// against the replacement's root and seed; no data is migrated.
    #[cfg(test)]
    pub fn replace_legacy_overworld(&mut self, legacy_overworld: BlockWorld) -> Result<(), String> {
        if self.end_runtime.as_ref().is_some_and(EndRuntime::is_dirty) {
            return Err("cannot replace Overworld while End region changes are pending".into());
        }
        if self.nether_runtime.as_ref().is_some_and(NetherRuntime::is_dirty) {
            return Err("cannot replace legacy Overworld while Native Nether region changes are pending".into());
        }
        self.nether_runtime = legacy_overworld.storage.as_ref().map(|storage| {
            NetherRuntime::new(NativeDimensionRegionStorage::new(
                storage.root(),
                DimensionKey::TheNether,
                legacy_overworld.seed,
            ), legacy_overworld.seed)
        });
        self.end_runtime = legacy_overworld.storage.as_ref().map(|storage| EndRuntime::new(storage.root(), legacy_overworld.seed));
        self.end_last_save = None;
        self.end_last_autosave_attempt = None;
        self.legacy_overworld = legacy_overworld;
        self.nether_last_save = None;
        self.nether_last_autosave_attempt = None;
        Ok(())
    }

    pub fn native_region_root(&self, dimension: DimensionKey) -> Result<&Path, String> {
        match dimension {
            DimensionKey::TheEnd => self.end_runtime.as_ref().map(|runtime| runtime.storage.region_root())
                .ok_or_else(|| "End storage is unavailable for an in-memory world".into()),
            DimensionKey::TheNether => self.nether_runtime.as_ref()
                .map(|runtime| runtime.storage.region_root())
                .ok_or_else(|| "Native Nether storage is unavailable for an in-memory world".into()),
            DimensionKey::Overworld => Err(
                "Native Overworld storage is unavailable: this server still uses the legacy root region/ layout".into(),
            ),
        }
    }

    pub fn load_chunk_checked_with_source(
        &mut self,
        dimension: DimensionKey,
        chunk_x: i32,
        chunk_z: i32,
    ) -> Result<Option<(WorldChunk, bool)>, String> {
        match dimension {
            DimensionKey::TheEnd => self.end_runtime.as_mut().ok_or("End storage unavailable")?.load(chunk_x, chunk_z),
            DimensionKey::TheNether => self.nether_runtime.as_mut()
                .ok_or_else(|| "Native Nether storage is unavailable for an in-memory world".to_string())?
                .load_chunk(chunk_x, chunk_z),
            DimensionKey::Overworld => Err(
                "Native Overworld chunk access is unavailable: refusing fallback to legacy root region/".into(),
            ),
        }
    }

    pub fn load_chunk_checked(
        &mut self,
        dimension: DimensionKey,
        chunk_x: i32,
        chunk_z: i32,
    ) -> Result<Option<WorldChunk>, String> {
        self.load_chunk_checked_with_source(dimension, chunk_x, chunk_z)
            .map(|loaded| loaded.map(|(chunk, _external)| chunk))
    }

    pub fn save_chunk(&mut self, dimension: DimensionKey, chunk: &WorldChunk) -> Result<(), String> {
        match dimension {
            DimensionKey::TheEnd => self.end_runtime.as_mut().ok_or("End storage unavailable")?.store(chunk.clone()),
            DimensionKey::TheNether => self.nether_runtime.as_mut()
                .ok_or_else(|| "Native Nether storage is unavailable for an in-memory world".to_string())?
                .store_chunk(chunk.clone()),
            DimensionKey::Overworld => Err(
                "Native Overworld chunk writes are unavailable: refusing fallback to legacy root region/".into(),
            ),
        }
    }

    /// Prepare a dimension-owned CPU job without holding the world lock during generation.
    pub fn request_dimension_chunk(&mut self, dimension: DimensionKey, x: i32, z: i32)
        -> Result<Option<DimensionChunkGenerationJob>, String> {
        Ok(match dimension {
            DimensionKey::Overworld => self.legacy_overworld.try_chunk_generation_job_if_missing(x,z)?.map(DimensionChunkGenerationJob::Overworld),
            DimensionKey::TheNether => match self.request_nether_chunk(x,z)? {
                NetherChunkRequest::Ready => None, NetherChunkRequest::Generate(job) => Some(DimensionChunkGenerationJob::Nether(job)),
            },
            DimensionKey::TheEnd => match self.request_end_chunk(x,z)? {
                EndChunkRequest::Ready => None, EndChunkRequest::Generate(job) => Some(DimensionChunkGenerationJob::End(job)),
            },
        })
    }

    /// Publish only to the dimension that produced the job, preserving any
    /// chunk already edited or loaded while generation was in flight.
    pub fn publish_dimension_chunk(&mut self, dimension: DimensionKey, x: i32, z: i32, chunk: WorldChunk) -> Result<bool,String> {
        if (chunk.x,chunk.z) != (x,z) || chunk.seed != self.legacy_overworld.seed {
            return Err(format!("generated {} chunk identity mismatch ({x},{z})", dimension.as_resource_location()));
        }
        let profile=match dimension { DimensionKey::Overworld => self.legacy_overworld.worldgen_plan.profile(),
            DimensionKey::TheNether => crate::terrain::DimensionProfile::THE_NETHER,
            DimensionKey::TheEnd => crate::terrain::DimensionProfile::THE_END };
        if chunk.sections.len() != profile.sections() as usize || chunk.sections.iter().enumerate().any(|(i,section)|
            section.y as i32 * 16 != profile.min_y + i as i32 * 16) {
            return Err(format!("generated {} chunk geometry mismatch",dimension.as_resource_location()));
        }
        match dimension {
            DimensionKey::Overworld => {
                if self.legacy_overworld.chunks.contains_key(&(x,z)) { return Ok(false); }
                self.legacy_overworld.insert_generated_chunk_if_missing(x,z,chunk); Ok(true)
            },
            DimensionKey::TheNether => self.publish_nether_chunk_if_missing(chunk),
            DimensionKey::TheEnd => self.publish_end_chunk_if_missing(chunk),
        }
    }

    pub fn request_end_chunk(&mut self, x: i32, z: i32) -> Result<EndChunkRequest, String> {
        x.checked_mul(16).and_then(|_| z.checked_mul(16)).ok_or("End chunk coordinates overflow")?;
        let runtime = self.end_runtime.as_mut().ok_or("End storage unavailable")?;
        if runtime.load(x,z)?.is_some() { Ok(EndChunkRequest::Ready) }
        else { Ok(EndChunkRequest::Generate(EndChunkGenerationJob { chunk_x:x, chunk_z:z, seed:runtime.seed })) }
    }
    pub fn publish_end_chunk_if_missing(&mut self, chunk: WorldChunk) -> Result<bool, String> {
        self.end_runtime.as_mut().ok_or("End storage unavailable")?.publish(chunk)
    }

    pub fn end_block(&self, pos: crate::block_interaction::Pos) -> Option<u32> {
        self.end_runtime.as_ref()?.block(pos)
    }
    pub fn set_end_block(&mut self, pos: crate::block_interaction::Pos, block: u32) -> Result<bool, String> {
        self.end_runtime.as_mut().ok_or("End storage unavailable")?.set_block(pos, block)
    }
    /// Batch mutations in non-Overworld levels. Preflight rejects missing chunks,
    /// invalid states, duplicate positions and unsupported block-entity changes
    /// before mutation; a later light error may leave changes applied and dirty.
    pub(crate) fn set_dimension_states_batch(
        &mut self, dimension: DimensionKey, edits: &[(crate::block_interaction::Pos, u32)],
    ) -> Result<(), String> {
        match dimension {
            DimensionKey::TheEnd => {
                let runtime = self.end_runtime.as_mut().ok_or("End storage unavailable")?;
                let changed = apply_dimension_state_batch(&mut runtime.chunks, &mut runtime.dirty,
                    crate::terrain::DimensionProfile::THE_END, edits)?;
                for key in changed { runtime.relight(key, true)?; }
            }
            DimensionKey::TheNether => {
                let runtime = self.nether_runtime.as_mut().ok_or("Nether storage unavailable")?;
                let changed = apply_dimension_state_batch(&mut runtime.chunks, &mut runtime.dirty_chunks, runtime.profile, edits)?;
                for key in changed { runtime.relight(key, true)?; }
            }
            DimensionKey::Overworld => return Err("batch dimension writes do not support legacy Overworld".into()),
        }
        Ok(())
    }

    pub fn end_state(&self, pos: crate::block_interaction::Pos) -> Option<u32> {
        self.end_runtime.as_ref()?.state(pos)
    }
    pub fn set_end_state(&mut self, pos: crate::block_interaction::Pos, state: u32) -> Result<bool, String> {
        self.end_runtime.as_mut().ok_or("End storage unavailable")?.set_state(pos, state)
    }

    /// Read or request a Nether chunk. Generation is always returned as a job
    /// so callers can run its CPU work outside the WorldSet mutex.
    pub fn request_nether_chunk(&mut self, chunk_x: i32, chunk_z: i32) -> Result<NetherChunkRequest, String> {
        if chunk_x.checked_mul(16).is_none() || chunk_z.checked_mul(16).is_none() {
            return Err(format!("Nether chunk coordinates ({chunk_x},{chunk_z}) overflow block coordinates"));
        }
        let runtime = self.nether_runtime.as_mut()
            .ok_or_else(|| "Native Nether storage is unavailable for an in-memory world".to_string())?;
        if runtime.load_chunk(chunk_x, chunk_z)?.is_some() {
            Ok(NetherChunkRequest::Ready)
        } else {
            Ok(NetherChunkRequest::Generate(NetherChunkGenerationJob {
                chunk_x, chunk_z, seed: runtime.seed, worldgen: runtime.worldgen,
            }))
        }
    }

    /// Idempotent publish point for work generated outside the global lock.
    /// It never replaces a chunk another request has already published or edited.
    pub fn publish_nether_chunk_if_missing(&mut self, chunk: WorldChunk) -> Result<bool, String> {
        self.nether_runtime.as_mut()
            .ok_or_else(|| "Native Nether storage is unavailable for an in-memory world".to_string())?
            .publish_if_missing(chunk)
    }

    pub fn nether_block(&self, pos: crate::block_interaction::Pos) -> Option<u32> {
        self.nether_runtime.as_ref()?.block(pos)
    }

    pub fn set_nether_block(&mut self, pos: crate::block_interaction::Pos, id: u32) -> Result<bool, String> {
        self.nether_runtime.as_mut()
            .ok_or_else(|| "Native Nether storage is unavailable for an in-memory world".to_string())?
            .set_block(pos, id)
    }

    pub fn nether_state(&self, pos: crate::block_interaction::Pos) -> Option<u32> {
        self.nether_runtime.as_ref()?.state(pos)
    }
    pub fn set_nether_state(&mut self, pos: crate::block_interaction::Pos, state: u32) -> Result<bool, String> {
        self.nether_runtime.as_mut().ok_or("Nether storage unavailable")?.set_state(pos, state)
    }

    pub fn track_nether_mob(&mut self, mob: crate::mob_spawn::Mob) -> Result<(), String> {
        let runtime = self.nether_runtime.as_mut()
            .ok_or_else(|| "Native Nether storage is unavailable for an in-memory world".to_string())?;
        if runtime.entities.contains_key(&mob.id) {
            return Err(format!("duplicate Nether entity id {}", mob.id));
        }
        runtime.entities.insert(mob.id, NetherEntityState::Mob(mob));
        Ok(())
    }

    pub fn track_nether_dropped_item(&mut self, item: crate::inventory::DroppedItem) -> Result<(), String> {
        let runtime = self.nether_runtime.as_mut()
            .ok_or_else(|| "Native Nether storage is unavailable for an in-memory world".to_string())?;
        if runtime.entities.contains_key(&item.entity_id) {
            return Err(format!("duplicate Nether entity id {}", item.entity_id));
        }
        runtime.entities.insert(item.entity_id, NetherEntityState::DroppedItem(item));
        Ok(())
    }

    /// Runtime-only scheduling seam. Saving is fail-closed while a queue is
    /// nonempty because this slice does not yet serialize queues into chunk NBT.
    pub fn schedule_nether_block_tick(
        &mut self,
        block_id: u32,
        pos: crate::block_interaction::Pos,
        delay: u32,
        priority: crate::block_ticks::TickPriority,
    ) -> Result<(), String> {
        let runtime = self.nether_runtime.as_mut()
            .ok_or_else(|| "Native Nether storage is unavailable for an in-memory world".to_string())?;
        runtime.block_ticks.schedule_block(block_id, pos, delay, priority);
        Ok(())
    }

    pub fn schedule_nether_fluid_tick(
        &mut self,
        pos: crate::block_interaction::Pos,
        kind: crate::fluids::FluidKind,
        delay: u32,
    ) -> Result<bool, String> {
        let runtime = self.nether_runtime.as_mut()
            .ok_or_else(|| "Native Nether storage is unavailable for an in-memory world".to_string())?;
        Ok(runtime.fluid_ticks.schedule(pos, kind, delay))
    }

    pub fn nether_runtime_is_dirty(&self) -> bool {
        self.nether_runtime.as_ref().is_some_and(NetherRuntime::is_dirty)
    }

    /// Flush only the Nether runtime. Root playerdata and legacy sidecars are
    /// owned by the Overworld and are not written by this entry point.
    pub fn save_nether_runtime(&mut self) -> Result<(), String> {
        let Some(runtime) = self.nether_runtime.as_mut() else {
            return Err("Native Nether storage is unavailable for an in-memory world".into());
        };
        runtime.save()?;
        self.nether_last_save = Some(std::time::Instant::now());
        self.nether_last_autosave_attempt = None;
        Ok(())
    }

    /// Save the existing root world exactly once, then attempt the independent
    /// Nether region flush. Both errors remain visible; Native region dirty
    /// state is retained by its storage backend when its flush fails.
    pub fn save_world(&mut self) -> Result<(), String> {
        let overworld = self.legacy_overworld.save_world();
        let nether = self.nether_runtime.as_mut().map_or(Ok(()), NetherRuntime::save);
        let end = self.end_runtime.as_mut().map_or(Ok(()), EndRuntime::save);
        if end.is_ok() { self.end_last_save = Some(std::time::Instant::now()); self.end_last_autosave_attempt = None; }
        if nether.is_ok() {
            self.nether_last_save = Some(std::time::Instant::now());
            self.nether_last_autosave_attempt = None;
        }
        if let Err(error) = end { return Err(format!("End region save failed: {error}; Overworld={overworld:?}; Nether={nether:?}")); }
        match (overworld, nether) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(error), Ok(())) => Err(format!("legacy Overworld save failed: {error}")),
            (Ok(()), Err(error)) => Err(format!("Native Nether region save failed: {error}")),
            (Err(overworld), Err(nether)) => Err(format!(
                "legacy Overworld save failed: {overworld}; Native Nether region save failed: {nether}"
            )),
        }
    }

    /// Autosave both backends. Native Nether regions use the same five minute
    /// interval and retry delay as the legacy BlockWorld path.
    pub fn maybe_autosave(&mut self, now: std::time::Instant) -> Result<bool, String> {
        let end = match self.end_runtime.as_mut() {
            None => Ok(false),
            Some(runtime) if !runtime.is_dirty() => { self.end_last_save = None; self.end_last_autosave_attempt = None; Ok(false) },
            Some(runtime) => match self.end_last_save {
                None => { self.end_last_save = Some(now); Ok(false) },
                Some(last) if now.duration_since(last).as_secs() < 300 || self.end_last_autosave_attempt.is_some_and(|at| now.duration_since(at).as_secs() < 300) => Ok(false),
                Some(_) => { self.end_last_autosave_attempt = Some(now); match runtime.save() {
                    Ok(()) => { self.end_last_save = Some(now); self.end_last_autosave_attempt = None; Ok(true) },
                    Err(error) => Err(format!("End autosave failed: {error}")),
                } },
            },
        };
        let overworld = self.legacy_overworld.maybe_autosave(now);
        let nether = match self.nether_runtime.as_mut() {
            None => Ok(false),
            Some(runtime) if !runtime.is_dirty() => {
                self.nether_last_save = None;
                self.nether_last_autosave_attempt = None;
                Ok(false)
            }
            Some(runtime) => {
                let due = match self.nether_last_save {
                    Some(last) => now.duration_since(last).as_secs() >= 300,
                    None => {
                        self.nether_last_save = Some(now);
                        return match (overworld, end) {
                            (Ok(saved), Ok(end_saved)) => Ok(saved || end_saved),
                            (Err(error), Ok(_)) => Err(format!("legacy Overworld autosave failed: {error}")),
                            (Ok(_), Err(error)) => Err(error),
                            (Err(error), Err(end_error)) => Err(format!("legacy Overworld autosave failed: {error}; {end_error}")),
                        };
                    }
                };
                if !due || self.nether_last_autosave_attempt.is_some_and(|last| {
                    now.duration_since(last).as_secs() < 300
                }) {
                    Ok(false)
                } else {
                    self.nether_last_autosave_attempt = Some(now);
                    match runtime.save() {
                        Ok(()) => {
                            self.nether_last_save = Some(now);
                            self.nether_last_autosave_attempt = None;
                            Ok(true)
                        }
                        Err(error) => Err(format!("Native Nether autosave failed: {error}")),
                    }
                }
            }
        };
        if let Err(error) = end { return Err(format!("{error}; Overworld={overworld:?}; Nether={nether:?}")); }
        let end_saved = end.unwrap();
        match (overworld, nether) {
            (Ok(overworld), Ok(nether)) => Ok(overworld || nether || end_saved),
            (Err(error), Ok(_)) => Err(format!("legacy Overworld autosave failed: {error}")),
            (Ok(_), Err(error)) => Err(error),
            (Err(overworld), Err(nether)) => Err(format!(
                "legacy Overworld autosave failed: {overworld}; {nether}"
            )),
        }
    }
}

// Temporary compatibility bridge for the pre-existing single-world callsites.
// It is intentionally hard-wired to the legacy Overworld. New dimension-aware
// code must use the keyed methods above; an absent Native dimension never maps
// through this deref.
impl Deref for WorldSet {
    type Target = BlockWorld;

    fn deref(&self) -> &Self::Target {
        &self.legacy_overworld
    }
}

impl DerefMut for WorldSet {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.legacy_overworld
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{DimensionKey, StoredPlayer};
    use crate::worldgen::{generate_chunk, WorldSection};

    fn test_dir(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "re_minecraft_world_set_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ))
    }

    fn remove_test_dir_safely(path: &Path) {
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let resolved = std::fs::canonicalize(path).unwrap();
        assert_ne!(resolved, temp);
        assert!(resolved.starts_with(&temp));
        std::fs::remove_dir_all(resolved).unwrap();
    }

    fn nether_chunk(x: i32, z: i32, marker: u32) -> WorldChunk {
        let mut sections: Vec<WorldSection> = (0..16)
            .map(|section_y| WorldSection::empty(section_y as i8))
            .collect();
        sections[6].set(1, 4, 2, marker);
        let heightmaps = crate::worldgen::compute_heightmaps_for_min_y(
            &sections, 0, &std::collections::HashMap::new(),
        );
        WorldChunk {
            x, z, seed: 42, sections, heightmaps,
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

    #[test]
    fn dimension_batch_preflight_is_atomic_and_marks_only_changed_chunks() {
        let mut chunk = nether_chunk(0, 0, crate::worldgen::STONE);
        chunk.block_entities.push(crate::feature_placement::BlockEntity {
            x: 2, y: 64, z: 2, id: "minecraft:chest".into(), data: crate::nbt::Compound::new(),
        });
        let mut chunks = BTreeMap::from([((0, 0), chunk)]);
        let mut dirty = BTreeSet::new();
        let profile = crate::terrain::DimensionProfile::THE_NETHER;
        let pos = (1, 64, 1);
        let chest = (2, 64, 2);
        let stone = crate::block_states::state_of(crate::worldgen::STONE);
        let before = chunks[&(0,0)].sections[4].get_state(1, 0, 1);
        for edits in [vec![(pos, stone), (chest, stone)], vec![(pos, stone), ((100,64,100), stone)],
            vec![(pos, stone), (pos, stone)], vec![(pos, stone), ((2,64,3), u32::MAX)]] {
            assert!(apply_dimension_state_batch(&mut chunks, &mut dirty, profile, &edits).is_err());
            assert_eq!(chunks[&(0,0)].sections[4].get_state(1, 0, 1), before);
            assert!(dirty.is_empty());
        }
        let changed = apply_dimension_state_batch(&mut chunks, &mut dirty, profile, &[(pos, stone)]).unwrap();
        assert_eq!(changed, [(0,0)].into_iter().collect());
        assert_eq!(dirty, changed);
        assert_eq!(chunks[&(0,0)].sections[4].get_state(1, 0, 1), stone);
        dirty.clear();
        assert!(apply_dimension_state_batch(&mut chunks, &mut dirty, profile, &[(pos, stone)]).unwrap().is_empty());
        assert!(dirty.is_empty());
    }

    #[test]
    fn death_orbs_spawn_in_dimension_survive_reload_and_only_reach_same_dimension() {
        use crate::storage::DimensionKey::{Overworld,TheEnd,TheNether};
        let root=test_dir("dimension_xp");
        let mut worlds=WorldSet::from_legacy_overworld(BlockWorld::with_storage(42,&root));
        let EndChunkRequest::Generate(job)=worlds.request_end_chunk(0,0).unwrap() else { panic!("fresh End"); };
        worlds.publish_end_chunk_if_missing(job.generate()).unwrap();
        for (key,dimension) in [(1,TheEnd),(2,Overworld),(3,TheEnd),(4,TheNether)] {
            worlds.set_player_pos(key,(8.5,100.0,8.5)); worlds.test_set_player_dimension(key,dimension);
            worlds.join_vitals(key); worlds.join_inventory(key); worlds.register_broadcast_listener(key);
            worlds.set_player_tracked_chunks(key,&[(0,0)].into_iter().collect());
        }
        worlds.join_vitals(1).xp_level=2;
        worlds.record_death(1);
        assert_eq!(worlds.xp_orbs.values().map(|o| o.value*o.count).sum::<i32>(),14);
        assert!(worlds.xp_orbs.values().all(|o| o.dimension==TheEnd));
        let ids:Vec<_>=worlds.xp_orbs.keys().copied().collect();
        let has_add=|packets: &[(u32,Vec<u8>)], id| packets.iter().any(|(kind,payload)| {
            if *kind!=crate::game_packets_data::CB_ADD_ENTITY { return false; }
            let mut at=0; crate::protocol::read_varint(payload,&mut at)==id
        });
        let end=worlds.take_broadcast(3); let ow=worlds.take_broadcast(2); let nether=worlds.take_broadcast(4);
        assert!(ids.iter().all(|id| has_add(&end,*id)));
        assert!(ids.iter().all(|id| !has_add(&ow,*id) && !has_add(&nether,*id)));
        worlds.save_world().unwrap(); drop(worlds);
        let mut cold=WorldSet::from_legacy_overworld(BlockWorld::with_storage(42,&root));
        assert!(matches!(cold.request_end_chunk(0,0).unwrap(),EndChunkRequest::Ready));
        assert_eq!(cold.xp_orbs.values().map(|o| o.value*o.count).sum::<i32>(),14);
        assert!(cold.xp_orbs.values().all(|o| o.dimension==TheEnd));
        for (key,dimension) in [(2,Overworld),(3,TheEnd),(4,TheNether)] {
            cold.set_player_pos(key,(8.5,100.0,8.5)); cold.test_set_player_dimension(key,dimension);
            cold.join_vitals(key); cold.register_broadcast_listener(key);
            cold.set_player_tracked_chunks(key,&[(0,0)].into_iter().collect());
        }
        let initial_end_xp=cold.player_vitals(3).unwrap().xp_total;
        let t=std::time::Instant::now(); cold.tick_simulation_at_with(t,|_,_| {});
        cold.tick_simulation_at_with(t+std::time::Duration::from_millis(50),|world,step| {
            crate::connection::apply_world_simulation_step(world,step);
        });
        assert!(cold.player_vitals(3).unwrap().xp_total>initial_end_xp);
        assert_eq!(cold.player_vitals(2).unwrap().xp_total,0);
        assert_eq!(cold.player_vitals(4).unwrap().xp_total,0);
        drop(cold); remove_test_dir_safely(&root);
    }

    #[test]
    fn dimension_items_use_their_own_loaded_blocks_and_broadcast_motion() {
        use crate::storage::DimensionKey::{Overworld,TheEnd,TheNether};
        let root=test_dir("dimension_item_motion");
        let mut worlds=WorldSet::from_legacy_overworld(BlockWorld::with_storage(42,&root));
        let EndChunkRequest::Generate(end)=worlds.request_end_chunk(0,0).unwrap() else { panic!("fresh End"); };
        worlds.publish_end_chunk_if_missing(end.generate()).unwrap();
        let NetherChunkRequest::Generate(nether)=worlds.request_nether_chunk(0,0).unwrap() else { panic!("fresh Nether"); };
        worlds.publish_nether_chunk_if_missing(nether.generate()).unwrap();
        let stone=crate::block_states::state_of(crate::worldgen::STONE);
        let air=crate::block_states::state_of(crate::worldgen::AIR);
        let water=crate::block_states::state_of(crate::worldgen::WATER);
        worlds.set_dimension_states_batch(TheEnd,&[((8,100,8),stone),((8,101,8),air),((10,100,8),water),((10,101,8),air)]).unwrap();
        worlds.set_dimension_states_batch(TheNether,&[((8,100,8),air),((8,101,8),air)]).unwrap();
        let mut end_item=crate::inventory::DroppedItem::new(101,(8.5,101.1,8.5),3,1);
        end_item.dimension=TheEnd; end_item.vy=-0.3; end_item.pickup_delay=32767;
        let mut nether_item=end_item.clone(); nether_item.entity_id=102; nether_item.dimension=TheNether;
        let mut wet=crate::inventory::DroppedItem::new(103,(10.5,100.0,8.5),3,1);
        wet.dimension=TheEnd; wet.vy=0.0; wet.pickup_delay=32767;
        let mut unloaded=crate::inventory::DroppedItem::new(104,(15.9,100.0,8.5),3,1);
        unloaded.dimension=TheEnd; unloaded.vx=0.4; unloaded.pickup_delay=32767;
        for item in [end_item,nether_item,wet,unloaded] { worlds.dropped_items.insert(item.entity_id,item); }
        for (key,dimension) in [(1,TheEnd),(2,TheNether),(3,Overworld)] {
            worlds.set_player_pos(key,(8.5,100.0,8.5)); worlds.test_set_player_dimension(key,dimension);
            worlds.register_broadcast_listener(key); worlds.set_player_tracked_chunks(key,&[(0,0)].into_iter().collect());
        }
        let now=std::time::Instant::now();
        worlds.tick_simulation_at_with(now,|_,_| {});
        let batch=worlds.tick_simulation_at_with(now+std::time::Duration::from_millis(50),|world,step| {
            crate::connection::apply_world_simulation_step(world,step);
        });
        assert_eq!(batch.steps.len(),1);
        assert_eq!(worlds.dropped_items[&101].pos.1,101.0);
        assert!(worlds.dropped_items[&101].on_ground);
        assert!(worlds.dropped_items[&102].pos.1<101.0);
        assert!(worlds.dropped_items[&103].pos.1>100.0,"water applies buoyancy");
        assert_eq!(worlds.dropped_items[&104].pos,(15.9,100.0,8.5),"unloaded destination freezes motion");
        let has_teleport=|packets: &[(u32,Vec<u8>)],id| packets.iter().any(|(kind,payload)| {
            if *kind!=crate::game_packets_data::CB_TELEPORT_ENTITY { return false; }
            let mut at=0; crate::protocol::read_varint(payload,&mut at)==id
        });
        let end_packets=worlds.take_broadcast(1); let nether_packets=worlds.take_broadcast(2); let ow_packets=worlds.take_broadcast(3);
        assert!(has_teleport(&end_packets,101)); assert!(!has_teleport(&end_packets,102));
        assert!(has_teleport(&nether_packets,102)); assert!(!has_teleport(&nether_packets,101));
        assert!(!has_teleport(&ow_packets,101)); assert!(!has_teleport(&ow_packets,102));
        drop(worlds); remove_test_dir_safely(&root);
    }

    #[test]
    fn dimension_maps_sample_loaded_own_world_and_preserve_unloaded_pixels() {
        use crate::storage::DimensionKey::{TheEnd,TheNether};
        let root = test_dir("dimension_map_sampling");
        let mut worlds = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        let EndChunkRequest::Generate(job) = worlds.request_end_chunk(0, 0).unwrap() else { panic!("fresh End") };
        worlds.publish_end_chunk_if_missing(job.generate()).unwrap();
        let NetherChunkRequest::Generate(job) = worlds.request_nether_chunk(0, 0).unwrap() else { panic!("fresh Nether") };
        worlds.publish_nether_chunk_if_missing(job.generate()).unwrap();
        let diamond = crate::worldgen::block_id("diamond_block").unwrap();
        worlds.set_dimension_states_batch(TheEnd, &[((8, 255, 8), crate::block_states::state_of(diamond))]).unwrap();
        let mut ids = Vec::new();
        for (key, dimension, x) in [(1, TheEnd, 8.5), (2, TheNether, 8.5), (3, TheEnd, 1000.5)] {
            worlds.legacy_overworld_mut().player_entity_ids.insert(key, key as u32);
            worlds.set_player_pos(key, (x, 100.0, 8.5));
            worlds.test_set_player_dimension(key, dimension);
            worlds.join_vitals(key);
            worlds.register_broadcast_listener(key);
            let empty = crate::items::item_registry().id_of("map").unwrap() as u32;
            worlds.join_inventory(key).set_slot(0, crate::inventory::Stack::of(empty, 1));
            assert!(worlds.start_using_item(key, 0));
            let map = worlds.inventories[&key].slot(0);
            ids.push(crate::block_interaction::map_id_of(&map).unwrap());
        }
        let mut missing = worlds.map_registry.get(ids[2]).unwrap().clone();
        missing.colors.fill(77);
        worlds.map_registry.set(ids[2], missing.clone());
        let now = std::time::Instant::now();
        worlds.tick_simulation_at_with(now, |_, _| {});
        worlds.tick_simulation_at_with(now + std::time::Duration::from_millis(50), |_, _| {});
        let end = worlds.map_registry.get(ids[0]).unwrap();
        let pixel = end.colors[72 + 72 * 128];
        assert_eq!(pixel >> 2, crate::maps::MapColors::pinned().block_color_id("diamond_block"));
        let nether = worlds.map_registry.get(ids[1]).unwrap();
        assert!(nether.colors.iter().any(|color| *color != 0));
        assert_eq!(worlds.map_registry.get(ids[2]), Some(&missing));
        assert!(worlds.take_broadcast(1).iter().any(|(id, _)| *id == crate::game_packets_data::CB_MAP_ITEM_DATA));
        assert!(worlds.take_broadcast(2).iter().any(|(id, _)| *id == crate::game_packets_data::CB_MAP_ITEM_DATA));
        assert!(worlds.take_broadcast(3).iter().any(|(id, _)| *id == crate::game_packets_data::CB_MAP_ITEM_DATA), "an unavailable chunk still receives the saved initial map");
        worlds.save_world().unwrap();
        drop(worlds);
        let cold = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        assert_eq!(cold.map_registry.get(ids[0]).unwrap().colors[72 + 72 * 128], pixel);
        assert_eq!(cold.map_registry.get(ids[2]), Some(&missing));
        drop(cold);
        remove_test_dir_safely(&root);
    }

    #[test]
    fn portal_tick_samples_each_players_actual_loaded_dimension() {
        let root = test_dir("portal_dimension_samples");
        let mut worlds = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        let EndChunkRequest::Generate(end) = worlds.request_end_chunk(0, 0).unwrap() else { panic!("fresh End"); };
        worlds.publish_end_chunk_if_missing(end.generate()).unwrap();
        let NetherChunkRequest::Generate(nether) = worlds.request_nether_chunk(0, 0).unwrap() else { panic!("fresh Nether"); };
        worlds.publish_nether_chunk_if_missing(nether.generate()).unwrap();
        let pos = (8, 200, 8);
        let end = crate::worldgen::block_id("end_portal").unwrap();
        let nether = crate::worldgen::block_id("nether_portal").unwrap();
        let nether_z = crate::state_props::state_id(nether, &[("axis", "z")]).unwrap();
        worlds.set_end_block(pos, end).unwrap();
        worlds.set_nether_state(pos, nether_z).unwrap();
        // Overworld has no portal at these coordinates; the unloaded End chunk
        // must also never fall back to that unrelated world's blocks.
        for (key, dimension, player_pos) in [
            (1, DimensionKey::TheEnd, (8.5, 200.0, 8.5)),
            (2, DimensionKey::TheNether, (8.5, 200.0, 8.5)),
            (3, DimensionKey::TheEnd, (80.5, 200.0, 8.5)),
        ] {
            worlds.legacy_overworld_mut().player_entity_ids.insert(key, key as u32);
            worlds.legacy_overworld_mut().players.insert(key, player_pos);
            worlds.legacy_overworld_mut().test_set_player_dimension(key, dimension);
            worlds.legacy_overworld_mut().set_player_game_mode(key, crate::vitals::GameMode::Creative);
        }
        worlds.refresh_dimension_player_samples();
        worlds.legacy_overworld_mut().tick_player_portals();
        let pending = &worlds.legacy_overworld().pending_dimension_travel;
        assert_eq!(pending[&1].kind, crate::dimension_travel::PortalKind::End);
        assert_eq!(pending[&1].to, DimensionKey::Overworld);
        assert_eq!(pending[&2].kind, crate::dimension_travel::PortalKind::Nether);
        assert_eq!(pending[&2].entry_axis, crate::portals::Axis::Z);
        assert!(!pending.contains_key(&3));
        drop(worlds);
        remove_test_dir_safely(&root);
    }

    #[test]
    fn player_water_tracker_reads_the_actual_dimension_and_resets_on_missing_chunks() {
        use crate::block_interaction::{PlayerPoseKnowledge, PlayerWaterKnowledge, PlayerWaterSample};
        let root = test_dir("water_dimension_samples");
        let mut worlds = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        let EndChunkRequest::Generate(end) = worlds.request_end_chunk(0, 0).unwrap() else { panic!("fresh End"); };
        worlds.publish_end_chunk_if_missing(end.generate()).unwrap();
        let NetherChunkRequest::Generate(nether) = worlds.request_nether_chunk(0, 0).unwrap() else { panic!("fresh Nether"); };
        worlds.publish_nether_chunk_if_missing(nether.generate()).unwrap();
        for y in 200..=201 { worlds.set_end_block((8, y, 8), crate::worldgen::WATER).unwrap(); }
        for y in 200..=201 { worlds.set_nether_block((8, y, 8), crate::worldgen::AIR).unwrap(); }
        let shallow = crate::state_props::state_id(crate::worldgen::WATER, &[("level", "7")]).unwrap();
        worlds.set_end_state((10, 200, 8), shallow).unwrap();
        let slab = crate::worldgen::block_id("oak_slab").unwrap();
        let wet_slab = crate::state_props::state_id(slab, &[("type", "bottom"), ("waterlogged", "true")]).unwrap();
        worlds.set_end_state((11, 200, 8), wet_slab).unwrap();
        let view = DimensionFluidView { worlds: &worlds, dimension: DimensionKey::TheEnd };
        let shallow_fluid = crate::block_interaction::PlayerFluidView::fluid_occupancy_state(&view, (10, 200, 8)).unwrap();
        assert_eq!((shallow_fluid.source, shallow_fluid.amount, shallow_fluid.falling), (false, 1, false));
        assert!(crate::block_interaction::PlayerFluidView::fluid_occupancy_state(&view, (11, 200, 8)).unwrap().source);
        for (key, dimension, pos) in [
            (1, DimensionKey::TheEnd, (8.5, 200.0, 8.5)),
            (2, DimensionKey::TheNether, (8.5, 200.0, 8.5)),
            (3, DimensionKey::TheEnd, (80.5, 200.0, 8.5)),
        ] {
            let world = worlds.legacy_overworld_mut();
            world.player_entity_ids.insert(key, key as u32);
            world.players.insert(key, pos);
            world.test_set_player_dimension(key, dimension);
        }
        worlds.refresh_dimension_player_samples();
        worlds.legacy_overworld_mut().tick_player_fluid_interactions();
        let wet = worlds.legacy_overworld().player_water_tracker(1);
        assert_eq!(wet.knowledge, PlayerWaterKnowledge::Known(PlayerWaterSample { body_in_water: true, eye_in_water: true }));
        assert_eq!(wet.pose, PlayerPoseKnowledge::Standing);
        for key in [2, 3] {
            assert_eq!(worlds.legacy_overworld().player_water_tracker(key).knowledge,
                PlayerWaterKnowledge::Known(PlayerWaterSample { body_in_water: false, eye_in_water: false }));
        }
        // Switching dimensions at the same coordinates cannot reuse the old wet sample.
        worlds.legacy_overworld_mut().commit_dimension_travel(1, DimensionKey::TheNether, (8.5, 200.0, 8.5), 0.0);
        assert_eq!(worlds.legacy_overworld().player_water_tracker(1).knowledge, PlayerWaterKnowledge::Unknown);
        worlds.refresh_dimension_player_samples();
        worlds.legacy_overworld_mut().tick_player_fluid_interactions();
        assert_eq!(worlds.legacy_overworld().player_water_tracker(1).knowledge,
            PlayerWaterKnowledge::Known(PlayerWaterSample { body_in_water: false, eye_in_water: false }));
        drop(worlds);
        remove_test_dir_safely(&root);
    }

    fn external_nether_chunk() -> WorldChunk {
        let mut chunk = nether_chunk(0, 0, crate::worldgen::SAND);
        let mut state = 0x4E45_5448u32;
        let padding = (0..1_100_000)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 24) as u8 as i8
            })
            .collect();
        let mut data = crate::nbt::Compound::new();
        data.put_byte_array("world_set_external_padding", padding);
        chunk.block_entities.push(crate::feature_placement::BlockEntity {
            x: 1, y: 64, z: 1, id: "minecraft:chest".into(), data,
        });
        chunk
    }

    fn assert_reopened_world(root: &Path) {
        let legacy = BlockWorld::with_storage(42, root);
        let mut worlds = WorldSet::from_legacy_overworld(legacy);
        assert!(worlds.native_region_root(DimensionKey::Overworld).is_err());
        assert!(worlds.legacy_overworld_mut()
            .try_chunk_generation_job_if_missing(0, 0).unwrap().is_none());
        let overworld = worlds.legacy_overworld().chunk(0, 0)
            .expect("legacy Overworld chunk was restored");
        assert_eq!(overworld.sections[10].get(1, 4, 2), crate::worldgen::DEEPSLATE);

        let (nether, external) = worlds.load_chunk_checked_with_source(DimensionKey::TheNether, 0, 0)
            .unwrap().expect("Nether marker exists after reopen");
        assert!(external, "large Nether chunk must reopen through its .mcc stub");
        assert_eq!(nether.sections[6].get(1, 4, 2), crate::worldgen::SAND);
        assert_eq!(nether.block_entities[0].data.get_byte_array("world_set_external_padding").unwrap().len(), 1_100_000);
        assert!(worlds.load_chunk_checked(DimensionKey::Overworld, 0, 0).is_err(),
            "Native key access must not fall back to the legacy region");
    }

    #[test]
    fn production_world_set_keeps_legacy_overworld_and_nether_chunks_separate_across_cold_reopen() {
        const CHILD_ENV: &str = "RE_MINECRAFT_WORLD_SET_CHILD_ROOT_20261202";
        if let Some(path) = std::env::var_os(CHILD_ENV) {
            let root = std::fs::canonicalize(path).expect("child world root exists");
            let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
            assert!(root.starts_with(&temp));
            assert!(root.file_name().and_then(|s| s.to_str()).unwrap().starts_with("re_minecraft_world_set_cold_"));
            assert_reopened_world(&root);
            assert!(root.join("playerdata/WorldSetPlayer.dat").is_file());
            assert!(!root.join("dimensions/minecraft/the_nether/playerdata/WorldSetPlayer.dat").exists());
            return;
        }

        let root = test_dir("cold");
        std::fs::create_dir_all(root.join("region")).unwrap();
        let mut legacy = BlockWorld::with_storage(42, &root);
        legacy.try_get_or_generate(0, 0).unwrap();
        assert!(legacy.set_block((1, 100, 2), crate::worldgen::DEEPSLATE));
        legacy.storage.as_mut().unwrap().save_player("WorldSetPlayer", &StoredPlayer::default()).unwrap();
        let player_path = root.join("playerdata/WorldSetPlayer.dat");
        let player_bytes = std::fs::read(&player_path).unwrap();

        let mut worlds = WorldSet::from_legacy_overworld(legacy);
        worlds.save_chunk(DimensionKey::TheNether, &external_nether_chunk()).unwrap();
        worlds.save_world().unwrap();
        let legacy_region = root.join("region/r.0.0.mca");
        let nether_region = root.join("dimensions/minecraft/the_nether/region/r.0.0.mca");
        let nether_sidecar = root.join("dimensions/minecraft/the_nether/region/c.0.0.mcc");
        assert!(legacy_region.is_file());
        assert!(nether_region.is_file());
        assert!(nether_sidecar.metadata().unwrap().len() > 0);
        assert_eq!(std::fs::read(&player_path).unwrap(), player_bytes);
        assert!(!root.join("dimensions/minecraft/the_nether/level.dat").exists());
        assert!(!root.join("dimensions/minecraft/the_nether/playerdata").exists());

        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("production_world_set_keeps_legacy_overworld_and_nether_chunks_separate_across_cold_reopen")
            .arg("--nocapture")
            .env(CHILD_ENV, &root)
            .output()
            .expect("launch independent WorldSet cold-reopen process");
        assert!(output.status.success(),
            "WorldSet cold reopen failed; preserved {}\nstdout:\n{}\nstderr:\n{}",
            root.display(), String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        remove_test_dir_safely(&root);
    }

    #[test]
    fn production_world_set_uses_native_overworld_path_for_new_worlds() {
        let root = test_dir("native_overworld");
        let mut overworld = BlockWorld::with_storage(42, &root);
        overworld.try_get_or_generate(0, 0).unwrap();
        assert!(overworld.set_block((1, 100, 2), crate::worldgen::DEEPSLATE));
        let mut worlds = WorldSet::from_legacy_overworld(overworld);
        worlds.save_chunk(DimensionKey::TheNether, &external_nether_chunk()).unwrap();
        worlds.save_world().unwrap();
        drop(worlds);
        assert!(root.join("dimensions/minecraft/overworld/region/r.0.0.mca").is_file());
        assert!(root.join("dimensions/minecraft/the_nether/region/r.0.0.mca").is_file());
        assert!(!root.join("region").exists());
        assert_reopened_world(&root);
        remove_test_dir_safely(&root);
    }

    #[test]
    fn generated_nether_ores_survive_production_world_set_cold_reopen() {
        let root = test_dir("ore_cold_reopen");
        let mut worlds = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        let NetherChunkRequest::Generate(job) = worlds.request_nether_chunk(0, 0).unwrap() else {
            panic!("fresh Nether chunk must be generated");
        };
        let generated = job.generate();
        let gold = crate::worldgen::block_id("nether_gold_ore").unwrap();
        let quartz = crate::worldgen::block_id("nether_quartz_ore").unwrap();
        let positions = [gold, quartz].map(|id| {
            for y in 0..128 { for z in 0..16 { for x in 0..16 {
                if generated.block_at(x, y, z) == id { return (x as i32, y, z as i32); }
            } } }
            panic!("generated Nether chunk missing ore {id}")
        });
        worlds.publish_nether_chunk_if_missing(generated).unwrap();
        worlds.save_nether_runtime().unwrap();
        drop(worlds);
        let mut cold = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        assert!(matches!(cold.request_nether_chunk(0, 0).unwrap(), NetherChunkRequest::Ready));
        assert_eq!(cold.nether_block(positions[0]), Some(gold));
        assert_eq!(cold.nether_block(positions[1]), Some(quartz));
        drop(cold);
        remove_test_dir_safely(&root);
    }

    #[test]
    fn generated_ancient_debris_survives_nether_save_and_reopen() {
        let root = test_dir("debris_cold_reopen");
        let mut worlds = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        let debris = crate::worldgen::block_id("ancient_debris").unwrap();
        let mut found = None;
        for (cx, cz) in [(0, 0), (1, 0), (-1, 1), (0, -1)] {
            let NetherChunkRequest::Generate(job) = worlds.request_nether_chunk(cx, cz).unwrap() else { panic!("fresh chunk"); };
            let chunk = job.generate();
            for y in 0..128 { for z in 0..16 { for x in 0..16 {
                if chunk.block_at(x, y, z) == debris { found = Some((cx, cz, (cx*16+x as i32, y, cz*16+z as i32))); }
            } } }
            worlds.publish_nether_chunk_if_missing(chunk).unwrap();
            if found.is_some() { break; }
        }
        let (cx, cz, position) = found.expect("generated chunks contain debris");
        worlds.save_nether_runtime().unwrap();
        drop(worlds);
        let mut cold = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        assert!(matches!(cold.request_nether_chunk(cx, cz).unwrap(), NetherChunkRequest::Ready));
        assert_eq!(cold.nether_block(position), Some(debris));
        drop(cold);
        remove_test_dir_safely(&root);
    }

    #[test]
    fn dimension_block_states_survive_edits_and_cold_reopen() {
        let root = test_dir("dimension_state_reopen");
        let mut worlds = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        let EndChunkRequest::Generate(end) = worlds.request_end_chunk(0, 0).unwrap() else { panic!("fresh End chunk"); };
        worlds.publish_end_chunk_if_missing(end.generate()).unwrap();
        let NetherChunkRequest::Generate(nether) = worlds.request_nether_chunk(0, 0).unwrap() else { panic!("fresh Nether chunk"); };
        worlds.publish_nether_chunk_if_missing(nether.generate()).unwrap();
        let stairs = crate::worldgen::block_id("oak_stairs").unwrap();
        let east = crate::state_props::state_id(stairs, &[("facing", "east"), ("half", "top")]).unwrap();
        let west = crate::state_props::state_id(stairs, &[("facing", "west"), ("half", "bottom")]).unwrap();
        let pos = (1, 200, 2);
        assert!(worlds.set_end_state(pos, east).unwrap());
        assert!(worlds.set_nether_state(pos, east).unwrap());
        assert!(worlds.set_end_state(pos, west).unwrap());
        assert!(worlds.set_nether_state(pos, west).unwrap());
        assert!(!worlds.set_end_state(pos, west).unwrap());
        assert!(!worlds.set_nether_state(pos, west).unwrap());
        assert!(worlds.set_end_state(pos, u32::MAX).is_err());
        assert!(worlds.set_nether_state(pos, u32::MAX).is_err());
        assert_eq!(worlds.end_block(pos), Some(stairs));
        assert_eq!(worlds.nether_block(pos), Some(stairs));
        worlds.save_world().unwrap();
        drop(worlds);
        let mut cold = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        assert!(matches!(cold.request_end_chunk(0, 0).unwrap(), EndChunkRequest::Ready));
        assert!(matches!(cold.request_nether_chunk(0, 0).unwrap(), NetherChunkRequest::Ready));
        assert_eq!(cold.end_state(pos), Some(west));
        assert_eq!(cold.nether_state(pos), Some(west));
        drop(cold);
        remove_test_dir_safely(&root);
    }

    #[test]
    fn end_noise_chunk_is_generated_saved_and_cold_reopened_in_its_own_dimension() {
        let root = test_dir("end_cold");
        let mut worlds = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        let EndChunkRequest::Generate(job) = worlds.request_end_chunk(0,0).unwrap() else { panic!("fresh End chunk"); };
        let chunk = job.generate();
        let stone = crate::worldgen::block_id("end_stone").unwrap();
        assert_eq!(chunk.sections.len(), 16);
        assert!(chunk.sections.iter().flat_map(|section| &section.blocks).any(|block| *block == stone));
        assert!(chunk.sections[8..].iter().flat_map(|section| &section.blocks).all(|block| *block == crate::worldgen::AIR));
        assert!(chunk.sections.iter().flat_map(|section| &section.biomes).all(|biome| *biome == crate::biome_registry::id("the_end")));
        assert!(worlds.publish_end_chunk_if_missing(chunk).unwrap());
        assert!(matches!(worlds.request_end_chunk(0,0).unwrap(), EndChunkRequest::Ready));
        let edited = (1, 200, 2);
        assert!(worlds.set_end_block(edited, crate::worldgen::STONE).unwrap());
        assert_eq!(worlds.end_block(edited), Some(crate::worldgen::STONE));
        let torch = crate::worldgen::block_id("torch").unwrap();
        assert!(worlds.set_end_block((4,200,4), torch).unwrap());
        let lit = worlds.load_chunk_checked(DimensionKey::TheEnd,0,0).unwrap().unwrap();
        assert_eq!(lit.sections[12].sky_light.get(4,9,4), 15);
        assert_eq!(lit.sections[12].block_light.get(4,8,4), 14);
        assert_eq!(lit.sections[12].block_light.get(5,8,4), 13);
        let expected = lit.level_chunk_payload_with_profile(crate::terrain::DimensionProfile::THE_END);
        worlds.save_world().unwrap();
        assert!(root.join("dimensions/minecraft/the_end/region/r.0.0.mca").is_file());
        assert!(!root.join("dimensions/minecraft/the_nether/region/r.0.0.mca").exists());
        drop(worlds);
        let mut cold = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        assert!(matches!(cold.request_end_chunk(0,0).unwrap(), EndChunkRequest::Ready));
        let chunk = cold.load_chunk_checked(DimensionKey::TheEnd,0,0).unwrap().unwrap();
        assert_eq!(cold.end_block((1,200,2)), Some(crate::worldgen::STONE));
        assert_eq!(chunk.sections[12].sky_light.get(4,9,4), 15);
        assert_eq!(chunk.sections[12].block_light.get(5,8,4), 13);
        assert_eq!(chunk.level_chunk_payload_with_profile(crate::terrain::DimensionProfile::THE_END), expected);
        drop(cold);
        remove_test_dir_safely(&root);
    }

    #[test]
    fn end_chunk_boundary_propagates_and_removes_light_across_cold_reopen() {
        let root = test_dir("end_light_seam");
        let mut worlds = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        let EndChunkRequest::Generate(job) = worlds.request_end_chunk(0,0).unwrap() else { panic!("fresh"); };
        let mut roof = job.generate();
        for z in 0..16 { for x in 0..16 { roof.sections[12].set(x,9,z,crate::worldgen::STONE); } }
        roof.heightmaps = crate::worldgen::compute_heightmaps_for_min_y(&roof.sections, 0, &HashMap::new());
        assert!(worlds.publish_end_chunk_if_missing(roof).unwrap());
        let isolated = worlds.load_chunk_checked(DimensionKey::TheEnd,0,0).unwrap().unwrap();
        assert_eq!(isolated.sections[12].sky_light.get(15,8,8),0);
        let EndChunkRequest::Generate(job) = worlds.request_end_chunk(1,0).unwrap() else { panic!("fresh"); };
        assert!(worlds.publish_end_chunk_if_missing(job.generate()).unwrap());
        let torch = crate::worldgen::block_id("torch").unwrap();
        assert!(worlds.set_end_block((16,200,8),torch).unwrap());
        let joined = worlds.load_chunk_checked(DimensionKey::TheEnd,0,0).unwrap().unwrap();
        assert_eq!(joined.sections[12].sky_light.get(15,8,8),14);
        assert_eq!(joined.sections[12].block_light.get(15,8,8),13);
        worlds.save_world().unwrap();
        drop(worlds);
        let mut cold = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        assert!(matches!(cold.request_end_chunk(0,0).unwrap(),EndChunkRequest::Ready));
        assert!(matches!(cold.request_end_chunk(1,0).unwrap(),EndChunkRequest::Ready));
        let restored = cold.load_chunk_checked(DimensionKey::TheEnd,0,0).unwrap().unwrap();
        assert_eq!(restored.sections[12].sky_light.get(15,8,8),14);
        assert_eq!(restored.sections[12].block_light.get(15,8,8),13);
        assert!(cold.set_end_block((16,200,8),crate::worldgen::AIR).unwrap());
        let removed = cold.load_chunk_checked(DimensionKey::TheEnd,0,0).unwrap().unwrap();
        assert_eq!(removed.sections[12].block_light.get(15,8,8),0);
        cold.save_world().unwrap();
        drop(cold);
        remove_test_dir_safely(&root);
    }

    #[test]
    fn end_relighting_on_read_does_not_rewrite_existing_region() {
        let root = test_dir("end_light_read_only");
        let mut chunk = crate::worldgen::generate_end_chunk(0,0,42);
        for section in &mut chunk.sections { section.sky_light = crate::chunk_nbt::DataLayer::empty(); }
        chunk.native_light_on = true;
        let path = root.join("dimensions/minecraft/the_end/region/r.0.0.mca");
        {
            let mut storage = NativeDimensionRegionStorage::new(&root, DimensionKey::TheEnd, 42);
            storage.save_chunk(&chunk).unwrap();
            storage.flush().unwrap();
        }
        let original = std::fs::read(&path).unwrap();
        let mut worlds = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        assert!(matches!(worlds.request_end_chunk(0,0).unwrap(), EndChunkRequest::Ready));
        assert!(!worlds.end_runtime.as_ref().unwrap().is_dirty());
        worlds.save_world().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), original);
        drop(worlds);
        remove_test_dir_safely(&root);
    }

    #[test]
    fn end_spawn_platform_crosses_chunks_and_preserves_player_edits_on_reopen() {
        let root = test_dir("end_spawn_platform");
        let obsidian = crate::worldgen::block_id("obsidian").unwrap();
        let mut worlds = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        for (cx,cz) in [(6,-1),(6,0)] {
            let EndChunkRequest::Generate(job) = worlds.request_end_chunk(cx,cz).unwrap() else { panic!("fresh chunk"); };
            assert!(worlds.publish_end_chunk_if_missing(job.generate()).unwrap());
        }
        for x in 98..=102 { for z in -2..=2 {
            assert_eq!(worlds.end_block((x,48,z)),Some(obsidian));
            for y in 49..=51 { assert_eq!(worlds.end_block((x,y,z)),Some(crate::worldgen::AIR)); }
        } }
        assert!(worlds.set_end_block((100,48,-1),crate::worldgen::STONE).unwrap());
        worlds.save_world().unwrap();
        drop(worlds);
        let mut cold = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        for (cx,cz) in [(6,0),(6,-1)] {
            assert!(matches!(cold.request_end_chunk(cx,cz).unwrap(),EndChunkRequest::Ready));
        }
        assert_eq!(cold.end_block((100,48,-1)),Some(crate::worldgen::STONE));
        assert_eq!(cold.end_block((100,48,0)),Some(obsidian));
        drop(cold);
        remove_test_dir_safely(&root);
    }

    #[test]
    fn end_autosave_failure_retains_dirty_data_for_retry() {
        let root = test_dir("end_autosave_retry");
        let mut worlds = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        let EndChunkRequest::Generate(job) = worlds.request_end_chunk(0,0).unwrap() else { panic!("fresh End chunk"); };
        worlds.publish_end_chunk_if_missing(job.generate()).unwrap();
        let now = std::time::Instant::now();
        worlds.maybe_autosave(now).unwrap();
        let region = root.join("dimensions/minecraft/the_end/region/r.0.0.mca");
        std::fs::create_dir_all(&region).unwrap();
        assert!(worlds.maybe_autosave(now + std::time::Duration::from_secs(301)).is_err());
        assert!(worlds.end_runtime.as_ref().unwrap().is_dirty());
        std::fs::remove_dir(&region).unwrap();
        assert!(worlds.maybe_autosave(now + std::time::Duration::from_secs(602)).unwrap());
        assert!(region.is_file());
        assert!(!worlds.end_runtime.as_ref().unwrap().is_dirty());
        drop(worlds);
        remove_test_dir_safely(&root);
    }

    #[test]
    fn corrupt_end_region_is_never_replaced_by_generation() {
        let root = test_dir("end_corrupt");
        let path = root.join("dimensions/minecraft/the_end/region/r.0.0.mca");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path,b"damaged End region").unwrap();
        let mut worlds = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        assert!(worlds.request_end_chunk(0,0).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"damaged End region");
        drop(worlds);
        remove_test_dir_safely(&root);
    }

    #[test]
    fn missing_nether_mcc_fails_closed_without_changing_legacy_overworld() {
        let root = test_dir("missing_mcc");
        std::fs::create_dir_all(root.join("region")).unwrap();
        let mut legacy = BlockWorld::with_storage(42, &root);
        legacy.try_get_or_generate(0, 0).unwrap();
        assert!(legacy.set_block((1, 100, 2), crate::worldgen::DEEPSLATE));
        let mut worlds = WorldSet::from_legacy_overworld(legacy);
        worlds.save_chunk(DimensionKey::TheNether, &external_nether_chunk()).unwrap();
        worlds.save_world().unwrap();

        let legacy_region = root.join("region/r.0.0.mca");
        let nether_region = root.join("dimensions/minecraft/the_nether/region/r.0.0.mca");
        let sidecar = root.join("dimensions/minecraft/the_nether/region/c.0.0.mcc");
        let legacy_before = std::fs::read(&legacy_region).unwrap();
        let nether_before = std::fs::read(&nether_region).unwrap();
        std::fs::remove_file(&sidecar).unwrap();

        let legacy_reopen = BlockWorld::with_storage(42, &root);
        let mut reopened = WorldSet::from_legacy_overworld(legacy_reopen);
        assert!(reopened.load_chunk_checked(DimensionKey::TheNether, 0, 0).is_err(),
            "missing Nether .mcc is an error, not an empty chunk");
        assert_eq!(std::fs::read(&legacy_region).unwrap(), legacy_before);
        assert_eq!(std::fs::read(&nether_region).unwrap(), nether_before);
        assert!(reopened.legacy_overworld().chunk(0, 0).is_none(),
            "failed Nether load must not publish data into the legacy world");
        remove_test_dir_safely(&root);
    }

    #[test]
    fn nether_publish_never_overwrites_an_unloaded_saved_chunk() {
        let root = test_dir("nether_publish_existing");
        let mut storage = crate::storage::NativeDimensionRegionStorage::new(&root, DimensionKey::TheNether, 42);
        storage.save_chunk(&nether_chunk(0, 0, crate::worldgen::SAND)).unwrap();
        storage.flush().unwrap();
        drop(storage);
        let mut worlds = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        assert!(!worlds.publish_nether_chunk_if_missing(nether_chunk(0, 0, crate::worldgen::STONE)).unwrap());
        assert_eq!(worlds.nether_block((1, 100, 2)), Some(crate::worldgen::SAND));
        worlds.save_nether_runtime().unwrap();
        drop(worlds);
        let mut cold = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        assert!(matches!(cold.request_nether_chunk(0, 0).unwrap(), NetherChunkRequest::Ready));
        assert_eq!(cold.nether_block((1, 100, 2)), Some(crate::worldgen::SAND));
        drop(cold);
        remove_test_dir_safely(&root);
    }

    #[test]
    fn nether_publish_rejects_corrupt_saved_region_without_replacement() {
        let root = test_dir("nether_publish_corrupt");
        let region = root.join("dimensions/minecraft/the_nether/region/r.0.0.mca");
        std::fs::create_dir_all(region.parent().unwrap()).unwrap();
        let original = [0x80, 0x00, 0xff];
        std::fs::write(&region, original).unwrap();
        let mut worlds = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        assert!(worlds.publish_nether_chunk_if_missing(nether_chunk(0, 0, crate::worldgen::STONE)).is_err());
        assert_eq!(worlds.nether_block((1, 100, 2)), None);
        assert_eq!(std::fs::read(&region).unwrap(), original);
        drop(worlds);
        remove_test_dir_safely(&root);
    }

    #[test]
    fn nether_block_light_crosses_loaded_chunks_and_survives_reopen() {
        let root = test_dir("nether_light_seam");
        let mut worlds = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        worlds.publish_nether_chunk_if_missing(nether_chunk(0, 0, crate::worldgen::AIR)).unwrap();
        worlds.publish_nether_chunk_if_missing(nether_chunk(1, 0, crate::worldgen::AIR)).unwrap();
        let torch = crate::worldgen::block_id("torch").unwrap();
        assert!(worlds.set_nether_block((15, 200, 8), torch).unwrap());
        let left = worlds.load_chunk_checked(DimensionKey::TheNether, 0, 0).unwrap().unwrap();
        let right = worlds.load_chunk_checked(DimensionKey::TheNether, 1, 0).unwrap().unwrap();
        assert_eq!(left.sections[12].block_light.get(15, 8, 8), 14);
        assert_eq!(right.sections[12].block_light.get(0, 8, 8), 13);
        worlds.save_nether_runtime().unwrap();
        drop(worlds);
        let mut cold = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        cold.load_chunk_checked(DimensionKey::TheNether, 0, 0).unwrap().unwrap();
        let right = cold.load_chunk_checked(DimensionKey::TheNether, 1, 0).unwrap().unwrap();
        assert_eq!(right.sections[12].block_light.get(0, 8, 8), 13);
        assert!(cold.set_nether_block((15, 200, 8), crate::worldgen::AIR).unwrap());
        let right = cold.load_chunk_checked(DimensionKey::TheNether, 1, 0).unwrap().unwrap();
        assert_eq!(right.sections[12].block_light.get(0, 8, 8), 0);
        cold.save_nether_runtime().unwrap();
        drop(cold);
        remove_test_dir_safely(&root);
    }

    #[test]
    fn nether_inhabited_time_and_light_flag_survive_cold_reopen_and_block_edits_invalidate_light() {
        let root = test_dir("nether_native_metadata_roundtrip");
        std::fs::create_dir_all(&root).unwrap();

        // Seed an actual Native region record as if it came from 26.3.
        let mut original = nether_chunk(0, 0, crate::worldgen::SAND);
        original.native_inhabited_time = 12_345;
        original.native_light_on = true;
        let mut storage = crate::storage::NativeDimensionRegionStorage::new(
            &root, DimensionKey::TheNether, 42,
        );
        storage.save_chunk(&original).unwrap();
        storage.flush().unwrap();
        drop(storage);

        // Loading and a no-op block request retain the original Native flag.
        let mut worlds = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        let loaded = worlds.load_chunk_checked(DimensionKey::TheNether, 0, 0).unwrap().unwrap();
        assert_eq!(loaded.native_inhabited_time, 12_345);
        assert!(loaded.native_light_on);
        assert!(!worlds.set_nether_block((1, 100, 2), crate::worldgen::SAND).unwrap());
        worlds.save_chunk(DimensionKey::TheNether, &loaded).unwrap();
        assert!(worlds.nether_runtime.as_ref().unwrap().chunks[&(0, 0)].native_light_on,
            "same block content keeps valid light data");
        worlds.save_nether_runtime().unwrap();
        drop(worlds);

        let mut reopened = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        let loaded_again = reopened.load_chunk_checked(DimensionKey::TheNether, 0, 0).unwrap().unwrap();
        assert_eq!(loaded_again.native_inhabited_time, 12_345);
        assert!(loaded_again.native_light_on);
        let mut changed_light_array = loaded_again.clone();
        changed_light_array.sections[6].sky_light.data[0] = 1;
        changed_light_array.native_light_on = true;
        reopened.save_chunk(DimensionKey::TheNether, &changed_light_array).unwrap();
        assert!(!reopened.nether_runtime.as_ref().unwrap().chunks[&(0, 0)].native_light_on,
            "changed persisted light arrays are untrusted until a certified solver exists");
        assert!(reopened.set_nether_block((1, 100, 2), crate::worldgen::DEEPSLATE).unwrap());
        let edited = &reopened.nether_runtime.as_ref().unwrap().chunks[&(0, 0)];
        assert_eq!(edited.native_inhabited_time, 12_345);
        assert!(!edited.native_light_on, "block mutation invalidates persisted lighting");
        let after_set = (*edited).clone();
        let mut metadata_only = after_set.clone();
        metadata_only.native_light_on = true;
        reopened.save_chunk(DimensionKey::TheNether, &metadata_only).unwrap();
        assert!(!reopened.nether_runtime.as_ref().unwrap().chunks[&(0, 0)].native_light_on,
            "metadata-only replacement cannot resurrect invalidated light");
        let mut direct_replacement = after_set;
        direct_replacement.sections[6].set(1, 4, 2, crate::worldgen::SAND);
        direct_replacement.native_light_on = true;
        reopened.save_chunk(DimensionKey::TheNether, &direct_replacement).unwrap();
        assert!(!reopened.nether_runtime.as_ref().unwrap().chunks[&(0, 0)].native_light_on,
            "direct replacement detects changed block content and clears a stale true flag");
        reopened.save_nether_runtime().unwrap();
        drop(reopened);

        let mut cold = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        let after_edit = cold.load_chunk_checked(DimensionKey::TheNether, 0, 0).unwrap().unwrap();
        assert_eq!(after_edit.native_inhabited_time, 12_345);
        assert!(!after_edit.native_light_on);
        assert_eq!(after_edit.sections[6].get(1, 4, 2), crate::worldgen::SAND);
        remove_test_dir_safely(&root);
    }

    #[test]
    fn nether_only_autosave_persists_and_cold_reopens_after_interval() {
        let root = test_dir("autosave_cold");
        std::fs::create_dir_all(&root).unwrap();
        let legacy = BlockWorld::with_storage(42, &root);
        let mut worlds = WorldSet::from_legacy_overworld(legacy);
        worlds.save_chunk(DimensionKey::TheNether, &nether_chunk(3, -2, crate::worldgen::SAND)).unwrap();

        let baseline = std::time::Instant::now();
        assert!(!worlds.maybe_autosave(baseline).unwrap(), "first dirty call seeds the interval");
        assert!(!worlds.maybe_autosave(baseline + std::time::Duration::from_secs(299)).unwrap());
        assert!(worlds.maybe_autosave(baseline + std::time::Duration::from_secs(300)).unwrap(),
            "WorldSet autosave must flush Nether even when Overworld is clean");
        assert!(!worlds.nether_runtime.as_ref().unwrap().is_dirty());
        drop(worlds);

        let mut reopened = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        let chunk = reopened.load_chunk_checked(DimensionKey::TheNether, 3, -2).unwrap()
            .expect("autosaved Nether chunk survives reopen");
        assert_eq!(chunk.sections[6].get(1, 4, 2), crate::worldgen::SAND);
        remove_test_dir_safely(&root);
    }

    #[test]
    fn nether_autosave_failure_is_reported_retained_rate_limited_and_retried() {
        let root = test_dir("autosave_retry");
        std::fs::create_dir_all(&root).unwrap();
        let mut worlds = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        worlds.save_chunk(DimensionKey::TheNether, &nether_chunk(0, 0, crate::worldgen::SAND)).unwrap();
        let blocked_region = root.join("dimensions/minecraft/the_nether/region/r.0.0.mca");
        std::fs::create_dir_all(&blocked_region).unwrap();

        let baseline = std::time::Instant::now();
        assert!(!worlds.maybe_autosave(baseline).unwrap());
        let attempt = baseline + std::time::Duration::from_secs(300);
        let error = worlds.maybe_autosave(attempt).expect_err("directory at region path must fail installation");
        assert!(error.contains("Native Nether autosave failed"), "unexpected error: {error}");
        assert!(worlds.nether_runtime.as_ref().unwrap().is_dirty(), "failed flush retains dirty region");
        assert!(!worlds.maybe_autosave(attempt + std::time::Duration::from_secs(299)).unwrap(),
            "failed save is rate limited");

        std::fs::remove_dir(&blocked_region).unwrap();
        assert!(worlds.maybe_autosave(attempt + std::time::Duration::from_secs(300)).unwrap(),
            "pending Nether data retries after the bounded delay");
        assert!(!worlds.nether_runtime.as_ref().unwrap().is_dirty());
        assert!(blocked_region.is_file());
        remove_test_dir_safely(&root);
    }

    #[test]
    fn replacing_legacy_world_refuses_to_drop_dirty_nether_regions() {
        let root = test_dir("replace_dirty");
        let replacement_root = test_dir("replace_target");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&replacement_root).unwrap();
        let mut worlds = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        worlds.save_chunk(DimensionKey::TheNether, &nether_chunk(0, 0, crate::worldgen::SAND)).unwrap();
        let error = worlds.replace_legacy_overworld(BlockWorld::with_storage(42, &replacement_root))
            .expect_err("replacement must not discard dirty Nether state");
        assert!(error.contains("pending"));
        assert!(worlds.nether_runtime.as_ref().unwrap().is_dirty());
        worlds.save_world().expect("retained Nether work can still be saved");
        assert!(root.join("dimensions/minecraft/the_nether/region/r.0.0.mca").is_file());
        remove_test_dir_safely(&root);
        remove_test_dir_safely(&replacement_root);
    }

    #[test]
    fn late_generation_publish_does_not_overwrite_a_newer_nether_block_edit() {
        let root = test_dir("publish_race");
        std::fs::create_dir_all(&root).unwrap();
        let mut worlds = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        let job = match worlds.request_nether_chunk(1, -1).unwrap() {
            NetherChunkRequest::Generate(job) => job,
            NetherChunkRequest::Ready => panic!("empty Nether storage must return a generation job"),
        };
        let generated = job.generate();
        assert!(worlds.publish_nether_chunk_if_missing(generated.clone()).unwrap());
        assert!(worlds.set_nether_block((17, 100, -15), crate::worldgen::SAND).unwrap());
        assert!(!worlds.publish_nether_chunk_if_missing(generated).unwrap(),
            "a second stale job cannot replace the published/edited chunk");
        assert_eq!(worlds.nether_block((17, 100, -15)), Some(crate::worldgen::SAND));
        worlds.save_nether_runtime().unwrap();
        let mut reopened = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        assert_eq!(reopened.load_chunk_checked(DimensionKey::TheNether, 1, -1).unwrap()
            .unwrap().sections[6].get(1, 4, 1), crate::worldgen::SAND);
        remove_test_dir_safely(&root);
    }

    #[test]
    fn unpersistable_nether_tick_or_entity_state_blocks_save_without_dropping_chunks() {
        let root = test_dir("fail_closed_runtime_state");
        std::fs::create_dir_all(&root).unwrap();
        let mut worlds = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        let generated = crate::worldgen::generate_nether_chunk(0, 0, 42);
        worlds.publish_nether_chunk_if_missing(generated).unwrap();
        worlds.set_nether_block((2, 100, 2), crate::worldgen::SAND).unwrap();
        worlds.schedule_nether_block_tick(
            crate::worldgen::block_id("minecraft:stone").unwrap(),
            (2, 100, 2), 20, crate::block_ticks::TickPriority::Normal,
        ).unwrap();
        let error = worlds.save_nether_runtime().expect_err("pending tick must not be silently lost");
        assert!(error.contains("scheduled tick persistence is unsupported"));
        assert!(worlds.nether_runtime_is_dirty());
        assert!(!root.join("dimensions/minecraft/the_nether/region/r.0.0.mca").exists());
        remove_test_dir_safely(&root);
    }

    #[test]
    fn invalid_nether_block_id_edit_is_rejected_without_dirtying_or_rewriting() {
        let root = test_dir("invalid_block_edit");
        std::fs::create_dir_all(&root).unwrap();
        let mut worlds = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        worlds.save_chunk(DimensionKey::TheNether, &nether_chunk(0, 0, crate::worldgen::SAND)).unwrap();
        worlds.save_nether_runtime().unwrap();
        let region = root.join("dimensions/minecraft/the_nether/region/r.0.0.mca");
        let before = std::fs::read(&region).unwrap();
        let original_block = worlds.nether_block((1, 100, 2));
        assert_eq!(original_block, Some(crate::worldgen::SAND));

        let error = worlds.set_nether_block((1, 100, 2), u32::MAX)
            .expect_err("unregistered block IDs must be rejected before mutation");
        assert!(error.contains("not registered"));
        assert_eq!(worlds.nether_block((1, 100, 2)), original_block);
        assert!(!worlds.nether_runtime_is_dirty());
        worlds.save_nether_runtime().unwrap();
        assert_eq!(std::fs::read(&region).unwrap(), before);
        remove_test_dir_safely(&root);
    }

    #[test]
    fn invalid_nether_chunk_input_is_rejected_before_encoding_or_replacing_saved_data() {
        let root = test_dir("invalid_block_chunk");
        std::fs::create_dir_all(&root).unwrap();
        let mut worlds = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        let original = nether_chunk(0, 0, crate::worldgen::SAND);
        worlds.save_chunk(DimensionKey::TheNether, &original).unwrap();
        worlds.save_nether_runtime().unwrap();
        let region = root.join("dimensions/minecraft/the_nether/region/r.0.0.mca");
        let before = std::fs::read(&region).unwrap();

        let mut invalid = nether_chunk(0, 0, crate::worldgen::DEEPSLATE);
        invalid.sections[0].blocks[0] = u32::MAX;
        let error = worlds.save_chunk(DimensionKey::TheNether, &invalid)
            .expect_err("invalid raw palette ID must fail before NBT fallback to air");
        assert!(error.contains("unregistered block ID"));
        assert_eq!(worlds.nether_block((1, 100, 2)), Some(crate::worldgen::SAND));
        assert!(!worlds.nether_runtime_is_dirty());
        assert_eq!(std::fs::read(&region).unwrap(), before);
        remove_test_dir_safely(&root);
    }

    #[test]
    fn nether_block_entity_position_rejects_replacement_without_changing_saved_bytes() {
        let root = test_dir("block_entity_guard");
        std::fs::create_dir_all(&root).unwrap();
        let mut chunk = nether_chunk(0, 0, crate::worldgen::SAND);
        let mut data = crate::nbt::Compound::new();
        data.put_string("custom_name", "protected chest");
        chunk.block_entities.push(crate::feature_placement::BlockEntity {
            x: 1, y: 100, z: 1, id: "minecraft:chest".into(), data: data.clone(),
        });
        let mut worlds = WorldSet::from_legacy_overworld(BlockWorld::with_storage(42, &root));
        worlds.save_chunk(DimensionKey::TheNether, &chunk).unwrap();
        worlds.save_nether_runtime().unwrap();
        let region = root.join("dimensions/minecraft/the_nether/region/r.0.0.mca");
        let before = std::fs::read(&region).unwrap();

        let error = worlds.set_nether_block((1, 100, 1), crate::worldgen::SAND)
            .expect_err("block-entity lifecycle is not implemented for Nether replacement");
        assert!(error.contains("block entity"));
        assert_eq!(worlds.nether_block((1, 100, 1)), Some(crate::worldgen::AIR));
        assert_eq!(worlds.nether_runtime.as_ref().unwrap().chunks[&(0, 0)].block_entities[0].data, data);
        assert!(!worlds.nether_runtime_is_dirty());
        worlds.save_nether_runtime().unwrap();
        assert_eq!(std::fs::read(&region).unwrap(), before, "rejected edit must not rewrite chunk NBT");
        remove_test_dir_safely(&root);
    }
}
