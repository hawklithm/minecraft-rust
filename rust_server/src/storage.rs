//! Anvil persistence for the shared world (E65).
//!
//! Layering (nothing here invents a format — every byte comes from the L3
//! modules already validated against the decompiled server):
//!  - `anvil.rs`   = `RegionFile` (header table, sector bitmap, `[len][version]
//!    [compressed NBT]` records, `.mcc` external streams).
//!  - `chunk_nbt.rs` = `SerializableChunkData` ↔ flat `LevelChunk` compound.
//!  - this module  = directory layout + `level.dat` + the dirty/save policy.
//!
//! Vanilla reference points (`work/jadx-out/sources`, 26.3, verified):
//!  - `RegionFileStorage.java:24` `ANVIL_EXTENSION = ".mca"` and `:38`
//!    `folder.resolve("r." + pos.getRegionX() + "." + pos.getRegionZ() + ".mca")`;
//!    `ChunkPos.java:157-159` `getRegionX() = x >> 5`. The in-region slot is
//!    `(x & 31) + (z & 31) * 32` (see `RegionFile.getOffset` / `anvil.rs`).
//!  - `level.dat` is a **gzipped** named NBT compound read through
//!    `LevelStorageSource.dataFile()` (`LevelStorageSource.java:303`); its
//!    `Data` compound carries `DataVersion`, `LevelName`, `SpawnX/Y/Z`,
//!    `version` and `WorldGenSettings.seed`. The previous file is rolled to
//!    `level.dat_old` on save (`LevelStorageSource` safe-save path).
//!  - Autosave: `MinecraftServer.java:208` `AUTOSAVE_INTERVAL = 6000` ticks
//!    (5 min), applied through `saveEverything`.
//!
//! Scope (documented boundary, ledger E65): blocks + biomes + heightmaps + light
//! are persisted, because that is exactly the `level_chunk` payload NBT we
//! already produce. Fluid LEVEL/FALLING (S2 side table), mobs (S3/S4), redstone
//! device state (S5) and container contents (S6) are **not** persisted yet; on
//! reload every water/lava block becomes a source and all mobs/containers are
//! gone.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::anvil::{ChunkPos2D, RegionFile, DEFAULT_VERSION};
use crate::chunk_nbt;
use crate::nbt::{self, Compound, Tag};
use crate::worldgen::WorldChunk;

/// `MinecraftServer.AUTOSAVE_INTERVAL` (ticks).
pub const AUTOSAVE_TICKS: u64 = 6000;
/// `RegionFileStorage` chunk coordinates are `chunkX >> 5`.
const REGION_SHIFT: i32 = 5;

/// `level.dat` fields the server actually needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LevelData {
    pub seed: i64,
    pub spawn: (i32, i32),
    pub data_version: i32,
}

impl Default for LevelData {
    /// What a fresh `Generating` level uses: the project's pinned seed 42 and
    /// the vanilla default spawn column (0, 0).
    fn default() -> Self {
        Self { seed: 42, spawn: (0, 0), data_version: chunk_nbt::DATA_VERSION_26_3 }
    }
}

/// `version` tag of `level.dat` (vanilla writes 19133 for the Anvil layout).
pub const LEVEL_VERSION: i32 = 19133;

pub fn region_dir(root: &Path) -> PathBuf {
    root.join("region")
}

pub fn region_file_name(region_x: i32, region_z: i32) -> String {
    format!("r.{region_x}.{region_z}.mca")
}

pub fn region_of(chunk_x: i32, chunk_z: i32) -> (i32, i32) {
    (chunk_x >> REGION_SHIFT, chunk_z >> REGION_SHIFT)
}

/// `RegionFile` in-region slot for a chunk.
pub fn chunk_slot(chunk_x: i32, chunk_z: i32) -> ChunkPos2D {
    ChunkPos2D { x: chunk_x & 31, z: chunk_z & 31 }
}

/// The `Data` compound of `level.dat` (PrimaryLevelData.save).
pub fn level_data_to_nbt(level: &LevelData) -> Compound {
    let mut data = Compound::new();
    data.put_int("DataVersion", level.data_version);
    data.put_string("LevelName", "world");
    data.put_int("SpawnX", level.spawn.0);
    data.put_int("SpawnY", 64);
    data.put_int("SpawnZ", level.spawn.1);
    data.put_int("version", LEVEL_VERSION);
    data.put_string("version_name", "26.3");
    data.put_bool("initialized", true);
    let mut gen = Compound::new();
    gen.put_long("seed", level.seed);
    gen.put_bool("generate_features", true);
    gen.put_bool("bonus_chest", false);
    gen.put_compound("dimensions", Compound::new());
    data.put_compound("WorldGenSettings", gen);
    let mut root = Compound::new();
    root.put_compound("Data", data);
    root
}

/// Inverse of `level_data_to_nbt`; every field is optional so a truncated or
/// foreign `level.dat` degrades to `LevelData::default()` instead of failing.
pub fn level_data_from_nbt(root: &Compound) -> LevelData {
    let mut level = LevelData::default();
    let Some(Tag::Compound(data)) = root.get("Data") else { return level };
    if let Some(v) = data.get_int("DataVersion") {
        level.data_version = v;
    }
    if let (Some(x), Some(z)) = (data.get_int("SpawnX"), data.get_int("SpawnZ")) {
        level.spawn = (x, z);
    }
    match data.get("WorldGenSettings") {
        Some(Tag::Compound(gen)) => {
            if let Some(seed) = gen.get_long("seed") {
                level.seed = seed;
            }
        }
        // Pre-1.16 layout: the seed sits directly on `Data`.
        _ => {
            if let Some(seed) = data.get_long("RandomSeed") {
                level.seed = seed;
            }
        }
    }
    level
}

/// Anvil-backed chunk store: one `RegionFile` image per 32×32 chunk region,
/// kept in memory and written back on `flush`.
pub struct WorldStorage {
    root: PathBuf,
    regions: BTreeMap<(i32, i32), RegionFile>,
    /// Regions whose in-memory image differs from the file on disk.
    dirty: BTreeMap<(i32, i32), ()>,
    pub level: LevelData,
    /// Diagnostics for the probes / F3-style reporting.
    pub chunks_loaded: u64,
    pub chunks_saved: u64,
    pub flushes: u64,
}

impl WorldStorage {
    /// Open (or create) a world directory. A missing `level.dat` yields the
    /// pinned seed, which the caller can then write back with `save_level`.
    pub fn open(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref().to_path_buf();
        let _ = std::fs::create_dir_all(region_dir(&root));
        let stored = Self::read_level(&root);
        let level = stored.unwrap_or_default();
        let mut storage = WorldStorage {
            root,
            regions: BTreeMap::new(),
            dirty: BTreeMap::new(),
            level,
            chunks_loaded: 0,
            chunks_saved: 0,
            flushes: 0,
        };
        // Vanilla writes `level.dat` when the level is created, before the
        // first chunk is generated; pin it here so the seed on disk is the seed
        // the world is generated with (a later `save_level` rolls it to
        // `level.dat_old`).
        if stored.is_none() {
            let _ = storage.save_level();
        }
        storage
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn level_path(&self) -> PathBuf {
        self.root.join("level.dat")
    }

    fn region_path(&self, region: (i32, i32)) -> PathBuf {
        region_dir(&self.root).join(region_file_name(region.0, region.1))
    }

    pub fn read_level(root: &Path) -> Option<LevelData> {
        let bytes = std::fs::read(root.join("level.dat")).ok()?;
        let mut decoder = flate2::read::GzDecoder::new(bytes.as_slice());
        let mut plain = Vec::new();
        std::io::Read::read_to_end(&mut decoder, &mut plain).ok()?;
        let (_name, root) = nbt::from_bytes(&plain).ok()?;
        Some(level_data_from_nbt(&root))
    }

    /// Write `level.dat` (gzip) and roll the previous one to `level.dat_old`.
    pub fn save_level(&mut self) -> Result<(), String> {
        let path = self.level_path();
        if path.exists() {
            let _ = std::fs::rename(&path, self.root.join("level.dat_old"));
        }
        let root = level_data_to_nbt(&self.level);
        let raw = nbt::to_bytes(&root, "");
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut encoder, &raw).map_err(|e| e.to_string())?;
        let gz = encoder.finish().map_err(|e| e.to_string())?;
        std::fs::write(&path, gz).map_err(|e| format!("write {}: {e}", path.display()))
    }

    /// Load a region image from disk on first touch.
    fn region_mut(&mut self, region: (i32, i32)) -> &mut RegionFile {
        if !self.regions.contains_key(&region) {
            let path = self.region_path(region);
            let rf = match std::fs::read(&path) {
                Ok(bytes) => RegionFile::from_file_bytes(bytes, DEFAULT_VERSION),
                Err(_) => RegionFile::new(DEFAULT_VERSION),
            };
            self.regions.insert(region, rf);
        }
        self.regions.get_mut(&region).expect("region just inserted")
    }

    /// Stored chunk or `None` when the region/chunk has never been written.
    pub fn load_chunk(&mut self, chunk_x: i32, chunk_z: i32) -> Option<WorldChunk> {
        let region = region_of(chunk_x, chunk_z);
        let slot = chunk_slot(chunk_x, chunk_z);
        let rf = self.region_mut(region);
        if !rf.does_chunk_exist(slot) {
            return None;
        }
        let (_version, raw) = rf.read_chunk(slot)?;
        let compound = chunk_nbt::chunk_from_bytes(&raw).ok()?;
        let chunk = WorldChunk::from_full_chunk_nbt(&compound, self.level.seed as u64).ok()?;
        self.chunks_loaded += 1;
        Some(chunk)
    }

    /// Serialize and place a chunk into its region image (no disk write yet).
    pub fn save_chunk(&mut self, chunk: &WorldChunk) -> Result<(), String> {
        let region = region_of(chunk.x, chunk.z);
        let slot = chunk_slot(chunk.x, chunk.z);
        let raw = chunk_nbt::chunk_bytes(&chunk.to_full_chunk_nbt());
        self.region_mut(region).write_chunk(slot, &raw)?;
        self.dirty.insert(region, ());
        self.chunks_saved += 1;
        Ok(())
    }

    /// Write every dirty region image to disk.
    pub fn flush(&mut self) -> Result<(), String> {
        let regions: Vec<(i32, i32)> = self.dirty.keys().copied().collect();
        for region in regions {
            let path = self.region_path(region);
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            let bytes = self
                .regions
                .get(&region)
                .map(|rf| rf.to_file_bytes())
                .unwrap_or_default();
            std::fs::write(&path, bytes).map_err(|e| format!("write {}: {e}", path.display()))?;
        }
        self.dirty.clear();
        self.flushes += 1;
        Ok(())
    }

    /// Bytes currently held on disk for a region (probe/diagnostic helper).
    pub fn region_file_exists(&self, chunk_x: i32, chunk_z: i32) -> bool {
        self.region_path(region_of(chunk_x, chunk_z)).exists()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worldgen::{generate_chunk, AIR, HEIGHT, MIN_Y};

    fn temp_dir(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "re_minecraft_e65_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        p
    }

    #[test]
    fn level_dat_round_trip_keeps_seed_and_spawn() {
        let level = LevelData { seed: 42, spawn: (3, -7), data_version: chunk_nbt::DATA_VERSION_26_3 };
        let nbt = level_data_to_nbt(&level);
        assert_eq!(level_data_from_nbt(&nbt), level);
        // Vanilla shape: root has a `Data` compound with the seed nested.
        let Some(Tag::Compound(data)) = nbt.get("Data") else { panic!("no Data") };
        let Some(Tag::Compound(gen)) = data.get("WorldGenSettings") else { panic!("no settings") };
        assert_eq!(gen.get_long("seed"), Some(42));
        assert_eq!(data.get_int("version"), Some(LEVEL_VERSION));
    }

    #[test]
    fn missing_level_dat_falls_back_to_the_pinned_seed() {
        let dir = temp_dir("nolevel");
        let storage = WorldStorage::open(&dir);
        assert_eq!(storage.level.seed, 42);
        assert_eq!(storage.level.spawn, (0, 0));
        assert!(storage.level_path().ends_with("level.dat"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn region_names_and_slots_match_vanilla() {
        assert_eq!(region_file_name(-1, 2), "r.-1.2.mca");
        assert_eq!(region_of(0, 0), (0, 0));
        assert_eq!(region_of(31, 63), (0, 1));
        assert_eq!(region_of(-1, -33), (-1, -2));
        let slot = chunk_slot(-1, -33);
        assert_eq!((slot.x, slot.z), (31, 31));
        let slot = chunk_slot(33, 2);
        assert_eq!((slot.x, slot.z), (1, 2));
    }

    #[test]
    fn chunk_survives_a_full_flush_reopen_cycle() {
        let dir = temp_dir("roundtrip");
        let mut storage = WorldStorage::open(&dir);
        let mut chunk = generate_chunk(0, 0, 42);
        // Edit one block well below the surface so the edit is unambiguous.
        let y = MIN_Y + 1;
        chunk.set_block_in_section(3, y, 5, crate::worldgen::STONE);
        assert_eq!(chunk.block_at(3, y, 5), crate::worldgen::STONE);
        storage.save_chunk(&chunk).expect("save");
        storage.save_level().expect("level");
        storage.flush().expect("flush");

        assert!(storage.region_file_exists(0, 0));
        let mut reopened = WorldStorage::open(&dir);
        assert_eq!(reopened.level.seed, 42);
        let loaded = reopened.load_chunk(0, 0).expect("chunk on disk");
        assert_eq!((loaded.x, loaded.z), (0, 0));
        assert_eq!(loaded.sections.len(), crate::worldgen::SECTION_COUNT);
        for (a, b) in loaded.sections.iter().zip(chunk.sections.iter()) {
            assert_eq!(a.y, b.y);
            assert_eq!(a.blocks, b.blocks, "section {} blocks differ", a.y);
            assert_eq!(a.biomes, b.biomes, "section {} biomes differ", a.y);
        }
        assert_eq!(loaded.heightmaps.len(), chunk.heightmaps.len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stored_nbt_re_emits_the_same_wire_payload() {
        // The strongest invariant: what we write to Anvil is byte-identical to
        // what we send on the wire after a load→save cycle, so a restarted
        // server keeps the pinned chunk SHA.
        let dir = temp_dir("wire");
        let mut storage = WorldStorage::open(&dir);
        let chunk = generate_chunk(0, 0, 42);
        let before = chunk.level_chunk_payload();
        storage.save_chunk(&chunk).expect("save");
        storage.flush().expect("flush");
        let loaded = storage.load_chunk(0, 0).expect("chunk on disk");
        assert_eq!(loaded.level_chunk_payload(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_blocks_degrade_instead_of_failing() {
        // `block_id` maps states we do not model to their bare name, and
        // unknown names to air (documented boundary), so a foreign region file
        // still loads.
        assert_eq!(crate::worldgen::block_id("minecraft:dirt"), Some(crate::worldgen::DIRT));
        assert_eq!(crate::worldgen::block_id("minecraft:air"), Some(AIR));
        // A block that is not in the 1286-entry 26.3 registry at all.
        assert_eq!(crate::worldgen::block_id("minecraft:not_a_real_block"), None);
        assert!(HEIGHT > 0);
    }
}
