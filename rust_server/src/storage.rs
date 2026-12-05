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
//!    `Data` compound carries `DataVersion`, `LevelName`, native `spawn`, and
//!    `version`. This projection currently keeps a project-specific
//!    `WorldGenSettings.seed` there; Native 26.3 stores WorldGenSettings as the
//!    `world_gen_settings` SavedData under `data/` (seed persistence remains
//!    partial). The previous file is rolled to `level.dat_old` on save.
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
use crate::vitals::{GameMode, Vitals};
use crate::worldgen::WorldChunk;

/// `MinecraftServer.AUTOSAVE_INTERVAL` (ticks).
pub const AUTOSAVE_TICKS: u64 = 6000;
/// `RegionFileStorage` chunk coordinates are `chunkX >> 5`.
const REGION_SHIFT: i32 = 5;

/// Native `LevelData.RespawnData` shared world spawn record.
#[derive(Debug, Clone, PartialEq)]
pub struct SharedSpawn {
    pub dimension: String,
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub yaw: f32,
    pub pitch: f32,
}

#[cfg(test)]
mod abilities_persistence_tests {
    use super::*;

    #[test]
    fn native_packed_abilities_roundtrip_and_legacy_mode_defaults() {
        let mut stored = StoredPlayer::default();
        stored.vitals.set_game_mode(GameMode::Creative);
        stored.vitals.abilities.flying = true;
        stored.vitals.abilities.flying_speed = 0.08;
        stored.vitals.abilities.walking_speed = 0.12;
        // The saved GameType update is applied after Packed is read, restoring
        // mode-controlled flags while keeping flying and both speed values.
        stored.vitals.abilities.invulnerable = false;
        stored.vitals.abilities.may_fly = false;
        stored.vitals.abilities.instabuild = false;
        stored.vitals.abilities.may_build = false;

        let nbt = player_data_to_nbt(&stored);
        let packed = match nbt.get("abilities") {
            Some(Tag::Compound(compound)) => compound,
            _ => panic!("Abilities.Packed root compound missing"),
        };
        assert_eq!(packed.get_bool("flying"), Some(true));
        assert_eq!(packed.get_bool("invulnerable"), Some(false));
        assert_eq!(packed.get_bool("mayfly"), Some(false));
        assert_eq!(packed.get_bool("instabuild"), Some(false));
        assert_eq!(packed.get_bool("mayBuild"), Some(false));
        assert_eq!(float_or(packed, "flySpeed", 0.0), 0.08);
        assert_eq!(float_or(packed, "walkSpeed", 0.0), 0.12);

        let restored = player_data_from_nbt(&nbt);
        assert_eq!(restored.vitals.game_mode, GameMode::Creative);
        assert!(restored.vitals.abilities.invulnerable);
        assert!(restored.vitals.abilities.may_fly);
        assert!(restored.vitals.abilities.instabuild);
        assert!(restored.vitals.abilities.may_build);
        assert!(restored.vitals.abilities.flying);
        assert_eq!(restored.vitals.abilities.flying_speed, 0.08);
        assert_eq!(restored.vitals.abilities.walking_speed, 0.12);
        assert_eq!(restored.vitals.movement_speed_base, f64::from(0.12_f32));

        let mut legacy = crate::nbt::Compound::new();
        legacy.put_int("playerGameType", GameMode::Spectator.id() as i32);
        let restored_legacy = player_data_from_nbt(&legacy);
        assert_eq!(restored_legacy.vitals.game_mode, GameMode::Spectator);
        assert!(restored_legacy.vitals.abilities.flying);
        assert!(restored_legacy.vitals.abilities.may_fly);
        assert!(!restored_legacy.vitals.abilities.may_build);
        assert_eq!(restored_legacy.vitals.abilities.flying_speed, crate::vitals::DEFAULT_FLYING_SPEED);
        assert_eq!(restored_legacy.vitals.abilities.walking_speed, crate::vitals::DEFAULT_WALKING_SPEED);
        assert_eq!(restored_legacy.vitals.movement_speed_base, f64::from(crate::vitals::DEFAULT_WALKING_SPEED));
    }
}

impl SharedSpawn {
    fn validate_native_codec(&self) -> Result<(), String> {
        let canonical = component_core::identifier::canonical(&self.dimension)
            .map_err(|_| format!("invalid shared spawn dimension {:?}", self.dimension))?;
        if canonical != self.dimension {
            return Err(format!("shared spawn dimension must be canonical: {:?}", self.dimension));
        }
        if !self.yaw.is_finite() || !(-180.0..=180.0).contains(&self.yaw) {
            return Err(format!("shared spawn yaw outside native RespawnData range: {}", self.yaw));
        }
        if !self.pitch.is_finite() || !(-90.0..=90.0).contains(&self.pitch) {
            return Err(format!("shared spawn pitch outside native RespawnData range: {}", self.pitch));
        }
        Ok(())
    }
}

impl Default for SharedSpawn {
    fn default() -> Self {
        Self {
            dimension: "minecraft:overworld".to_string(),
            x: 0,
            y: 0,
            z: 0,
            yaw: 0.0,
            pitch: 0.0,
        }
    }
}

/// `level.dat` fields the server actually needs.
#[derive(Debug, Clone, PartialEq)]
pub struct LevelData {
    pub seed: i64,
    /// Native `PrimaryLevelData.settings.levelName` / level.dat `LevelName`.
    pub level_name: String,
    pub shared_spawn: SharedSpawn,
    pub data_version: i32,
    /// E76: 时钟 `totalTicks`（单调递增，客户端取 mod 24000 当相位）。
    pub day_time: i64,
    /// E76: `gameTime`（与时区无关的单调 tick 计数）。
    pub game_time: i64,
    /// E76: 天气状态。
    pub raining: bool,
    pub thundering: bool,
    pub rain_time: i32,
    pub thunder_time: i32,
    /// Difficulty ordinal used by server simulation (0 peaceful through 3 hard).
    pub difficulty: u8,
    /// R03.1: `GameType` — vanilla `PrimaryLevelData.save` writes
    /// `GameType.getId()` as a **TAG_Int** under the key `GameType`.
    /// `server.properties` seeds it on a fresh level; `/defaultgamemode` updates it.
    pub game_type: u8,
    /// Native `LevelSettings.DifficultySettings.hardcore`.
    pub hardcore: bool,
    /// Native `LevelSettings.allowCommands`.
    pub allow_commands: bool,
    /// Native `LevelSettings.DifficultySettings.locked`.
    pub difficulty_locked: bool,
    /// E79: `GameRules.naturalRegeneration`。
    pub natural_regen: bool,
}

impl Default for LevelData {
    /// What a fresh `Generating` level uses: the project's pinned seed 42 and
    /// the native default shared respawn record.
    fn default() -> Self {
        Self {
            seed: 42,
            level_name: "world".to_string(),
            shared_spawn: SharedSpawn::default(),
            data_version: chunk_nbt::DATA_VERSION_26_3,
            day_time: 0,
            game_time: 0,
            raining: false,
            thundering: false,
            rain_time: crate::worldclock::RAIN_MIN_TICKS,
            thunder_time: crate::worldclock::RAIN_MIN_TICKS,
            difficulty: 2, // normal
            game_type: 0,  // survival
            hardcore: false,
            allow_commands: false,
            difficulty_locked: false,
            natural_regen: true,
        }
    }
}

/// `version` tag of `level.dat` (vanilla writes 19133 for the Anvil layout).
pub const LEVEL_VERSION: i32 = 19133;

pub fn region_dir(root: &Path) -> PathBuf {
    root.join("region")
}

// Keep legacy worlds in place and never silently choose between two populated
// Overworld stores. New worlds use DimensionType.getStorageFolder in 26.3.
fn select_overworld_region_root(root: &Path) -> Result<PathBuf, String> {
    fn inspect(path: &Path) -> Result<(bool, bool), String> {
        let metadata = match std::fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok((false, false)),
            Err(error) => return Err(format!("inspect {}: {error}", path.display())),
        };
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(format!("Overworld region path is not an ordinary directory: {}", path.display()));
        }
        let mut entries = std::fs::read_dir(path).map_err(|error| format!("read {}: {error}", path.display()))?;
        let populated = entries.next().transpose().map_err(|error| format!("read {}: {error}", path.display()))?.is_some();
        Ok((true, populated))
    }
    let legacy = region_dir(root);
    let native = DimensionKey::Overworld.region_root(root);
    let (legacy_exists, legacy_has_data) = inspect(&legacy)?;
    let (native_exists, native_has_data) = inspect(&native)?;
    if legacy_has_data && native_has_data {
        return Err(format!("both legacy and Native Overworld region directories contain data: {} and {}",
            legacy.display(), native.display()));
    }
    Ok(if legacy_has_data { legacy } else if native_has_data || native_exists { native }
        else if legacy_exists { legacy } else { native })
}

/// Dimension keys supported by the Native dimension-region storage seam.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub enum DimensionKey {
    #[serde(rename = "minecraft:overworld")]
    Overworld,
    #[serde(rename = "minecraft:the_nether")]
    TheNether,
    #[serde(rename = "minecraft:the_end")]
    TheEnd,
}

impl Default for DimensionKey {
    fn default() -> Self { Self::Overworld }
}

impl DimensionKey {
    pub fn from_resource_location(value: &str) -> Result<Self, String> {
        match value {
            "minecraft:overworld" => Ok(Self::Overworld),
            "minecraft:the_nether" => Ok(Self::TheNether),
            "minecraft:the_end" => Ok(Self::TheEnd),
            _ => Err(format!("unsupported dimension key {value}")),
        }
    }

    pub fn as_resource_location(self) -> &'static str {
        match self {
            Self::Overworld => "minecraft:overworld",
            Self::TheNether => "minecraft:the_nether",
            Self::TheEnd => "minecraft:the_end",
        }
    }

    fn profile(self) -> crate::terrain::DimensionProfile {
        match self {
            Self::Overworld => crate::terrain::DimensionProfile::OVERWORLD,
            Self::TheNether => crate::terrain::DimensionProfile::THE_NETHER,
            Self::TheEnd => crate::terrain::DimensionProfile::THE_END,
        }
    }

    fn region_root(self, world_root: &Path) -> PathBuf {
        match self {
            Self::Overworld => world_root.join("dimensions/minecraft/overworld/region"),
            Self::TheNether => world_root.join("dimensions/minecraft/the_nether/region"),
            Self::TheEnd => world_root.join("dimensions/minecraft/the_end/region"),
        }
    }
}

/// Native dimension-keyed region storage only. This is deliberately distinct
/// from the project's legacy `WorldStorage`, whose Overworld chunks remain at
/// `<world_root>/region/`. It has no `LevelData`, playerdata, or root-sidecar
/// methods, and never migrates between those layouts.
pub struct NativeDimensionRegionStorage {
    world_root: PathBuf,
    dimension: DimensionKey,
    region_root: PathBuf,
    seed: u64,
    profile: crate::terrain::DimensionProfile,
    regions: BTreeMap<(i32, i32), RegionFile>,
    dirty: BTreeMap<(i32, i32), ()>,
    pub chunks_loaded: u64,
    pub chunks_saved: u64,
    pub flushes: u64,
}

impl NativeDimensionRegionStorage {
    pub fn new(world_root: impl AsRef<Path>, dimension: DimensionKey, seed: u64) -> Self {
        let world_root = world_root.as_ref().to_path_buf();
        Self {
            region_root: dimension.region_root(&world_root),
            world_root,
            dimension,
            seed,
            profile: dimension.profile(),
            regions: BTreeMap::new(),
            dirty: BTreeMap::new(),
            chunks_loaded: 0,
            chunks_saved: 0,
            flushes: 0,
        }
    }

    /// Root of shared world data. Chunk regions are under the Native
    /// `dimensions/<namespace>/<path>/region` subtree, including Overworld.
    pub fn world_root(&self) -> &Path { &self.world_root }
    pub fn dimension(&self) -> DimensionKey { self.dimension }
    pub fn region_root(&self) -> &Path { &self.region_root }

    /// Whether a Native region image still needs to be written.
    pub fn is_dirty(&self) -> bool { !self.dirty.is_empty() }

    fn region_path(&self, region: (i32, i32)) -> PathBuf {
        self.region_root.join(region_file_name(region.0, region.1))
    }

    fn load_region_checked(&self, region: (i32, i32)) -> Result<RegionFile, String> {
        load_region_checked_at(&self.region_root, region, self.seed, self.profile)
    }

    fn region_mut(&mut self, region: (i32, i32)) -> Result<&mut RegionFile, String> {
        if !self.regions.contains_key(&region) {
            let file = self.load_region_checked(region)?;
            self.regions.insert(region, file);
        }
        self.regions.get_mut(&region)
            .ok_or_else(|| format!("dimension region {region:?} was not cached after validation"))
    }

    pub fn load_chunk_checked_with_source(
        &mut self, chunk_x: i32, chunk_z: i32,
    ) -> Result<Option<(WorldChunk, bool)>, String> {
        let dimension = self.dimension.as_resource_location();
        let region = region_of(chunk_x, chunk_z);
        let slot = chunk_slot(chunk_x, chunk_z);
        let path = self.region_path(region);
        let file = self.region_mut(region)?;
        let external = file.has_external_chunk(slot).map_err(|error| {
            format!("inspect {dimension} chunk ({chunk_x},{chunk_z}) in {}: {error}", path.display())
        })?;
        let Some((_version, raw)) = file.read_chunk_checked(slot).map_err(|error| {
            format!("read {dimension} chunk ({chunk_x},{chunk_z}) in {}: {error}", path.display())
        })? else { return Ok(None) };
        let compound = chunk_nbt::chunk_from_bytes_native(&raw)
            .map_err(|error| format!("decode {dimension} chunk NBT ({chunk_x},{chunk_z}): {error:?}"))?;
        let chunk = WorldChunk::from_full_chunk_nbt_native_with_profile(&compound, self.seed, self.profile)
            .map_err(|error| format!("decode {dimension} chunk ({chunk_x},{chunk_z}): {error}"))?;
        self.chunks_loaded += 1;
        Ok(Some((chunk, external)))
    }

    pub fn load_chunk_checked(&mut self, chunk_x: i32, chunk_z: i32) -> Result<Option<WorldChunk>, String> {
        self.load_chunk_checked_with_source(chunk_x, chunk_z)
            .map(|loaded| loaded.map(|(chunk, _external)| chunk))
    }

    pub fn save_chunk(&mut self, chunk: &WorldChunk) -> Result<(), String> {
        let region = region_of(chunk.x, chunk.z);
        let slot = chunk_slot(chunk.x, chunk.z);
        let mut native_nbt = chunk.try_to_full_chunk_nbt()
            .map_err(|error| format!("serialize Native chunk ({},{}): {error}", chunk.x, chunk.z))?;
        native_nbt.put_string("Status", "minecraft:full");
        native_nbt.put_int("yPos", self.profile.min_y / 16);
        let raw = chunk_nbt::chunk_bytes(&native_nbt);
        self.region_mut(region)?.write_chunk(slot, &raw)?;
        self.dirty.insert(region, ());
        self.chunks_saved += 1;
        Ok(())
    }

    pub fn flush(&mut self) -> Result<(), String> {
        flush_region_images(&self.region_root, &mut self.regions, &mut self.dirty)?;
        self.flushes += 1;
        Ok(())
    }

    pub fn region_file_exists(&self, chunk_x: i32, chunk_z: i32) -> bool {
        self.region_path(region_of(chunk_x, chunk_z)).exists()
    }
}

fn load_region_checked_at(
    region_root: &Path,
    region: (i32, i32),
    seed: u64,
    profile: crate::terrain::DimensionProfile,
) -> Result<RegionFile, String> {
    let path = region_root.join(region_file_name(region.0, region.1));
    let mut region_file = match std::fs::File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(RegionFile::new(DEFAULT_VERSION));
        }
        Err(error) => return Err(format!("open region {}: {error}", path.display())),
    };
    let mut rf = RegionFile::from_reader_checked(&mut region_file, DEFAULT_VERSION)
        .map_err(|error| format!("decode region {}: {error}", path.display()))?;
    for (index, offset) in rf.offsets.iter().copied().enumerate() {
        if offset == 0 { continue; }
        let local_x = (index % 32) as i32;
        let local_z = (index / 32) as i32;
        let chunk_x = region.0 * 32 + local_x;
        let chunk_z = region.1 * 32 + local_z;
        let pos = ChunkPos2D { x: local_x, z: local_z };
        let is_external = rf.has_external_chunk(pos).map_err(|error| {
            format!("inspect chunk ({chunk_x},{chunk_z}) in {}: {error}", path.display())
        })?;
        if is_external {
            let external_path = region_root.join(crate::anvil::external_chunk_path(chunk_x, chunk_z));
            let external_bytes = std::fs::read(&external_path).map_err(|error| {
                format!("read external chunk {}: {error}", external_path.display())
            })?;
            rf.external.insert((local_x, local_z), external_bytes);
        }
        let (_version, raw) = rf.read_chunk_checked(pos).map_err(|error| {
            let kind = if is_external { "external chunk" } else { "chunk" };
            format!("read {kind} ({chunk_x},{chunk_z}) in {}: {error}", path.display())
        })?.ok_or_else(|| {
            format!("region {} has a non-empty header slot ({local_x},{local_z}) with no chunk record", path.display())
        })?;
        let compound = chunk_nbt::chunk_from_bytes(&raw)
            .map_err(|error| format!("decode chunk NBT ({chunk_x},{chunk_z}) in {}: {error:?}", path.display()))?;
        let nbt_x = match compound.get("xPos") {
            Some(Tag::Int(value)) => *value,
            _ => return Err(format!("chunk ({chunk_x},{chunk_z}) in {} has no integer xPos", path.display())),
        };
        let nbt_z = match compound.get("zPos") {
            Some(Tag::Int(value)) => *value,
            _ => return Err(format!("chunk ({chunk_x},{chunk_z}) in {} has no integer zPos", path.display())),
        };
        if (nbt_x, nbt_z) != (chunk_x, chunk_z) {
            return Err(format!("region {} header slot ({local_x},{local_z}) contains chunk NBT ({nbt_x},{nbt_z}); expected ({chunk_x},{chunk_z}); refusing legacy/misindexed region", path.display()));
        }
        WorldChunk::from_full_chunk_nbt_native_with_profile(&compound, seed, profile)
            .map_err(|error| format!("validate chunk ({chunk_x},{chunk_z}) in {}: {error}", path.display()))?;
    }
    Ok(rf)
}

fn flush_region_images(
    region_root: &Path,
    regions: &mut BTreeMap<(i32, i32), RegionFile>,
    dirty: &mut BTreeMap<(i32, i32), ()>,
) -> Result<(), String> {
    let pending: Vec<(i32, i32)> = dirty.keys().copied().collect();
    for region in pending {
        let path = region_root.join(region_file_name(region.0, region.1));
        if let Some(parent) = path.parent() { std::fs::create_dir_all(parent).map_err(|error| error.to_string())?; }
        let file = regions.get(&region).ok_or_else(|| format!("dirty region {region:?} is not loaded"))?;
        let external_changes: Vec<(i32, i32)> = file.external_changes().collect();
        for &(local_x, local_z) in &external_changes {
            if let Some(payload) = file.external.get(&(local_x, local_z)) {
                let chunk_x = region.0 * 32 + local_x;
                let chunk_z = region.1 * 32 + local_z;
                let sidecar = region_root.join(crate::anvil::external_chunk_path(chunk_x, chunk_z));
                install_external_sidecar(&sidecar, payload)?;
            }
        }
        install_region_file(&path, file)?;
        for (local_x, local_z) in &external_changes {
            if file.external.contains_key(&(*local_x, *local_z)) { continue; }
            let chunk_x = region.0 * 32 + *local_x;
            let chunk_z = region.1 * 32 + *local_z;
            let sidecar = region_root.join(crate::anvil::external_chunk_path(chunk_x, chunk_z));
            match std::fs::remove_file(&sidecar) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(format!("remove obsolete external chunk {}: {error}", sidecar.display())),
            }
        }
        regions.get_mut(&region)
            .ok_or_else(|| format!("dirty region {region:?} disappeared after install"))?
            .clear_external_changes();
    }
    dirty.clear();
    Ok(())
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

fn shared_spawn_to_nbt(spawn: &SharedSpawn) -> Result<Compound, String> {
    spawn.validate_native_codec()?;
    // RespawnData.CODEC -> GlobalPos.CODEC -> BlockPos.CODEC. NBT's native
    // IntStream writer emits this exact three-element IntArrayTag shape.
    let mut record = Compound::new();
    record.put_string("dimension", &spawn.dimension);
    record.put_int_array("pos", vec![spawn.x, spawn.y, spawn.z]);
    record.put_float("yaw", spawn.yaw);
    record.put_float("pitch", spawn.pitch);
    Ok(record)
}

fn nbt_numeric_to_f32(tag: &Tag) -> Option<f32> {
    // Native Codec.FLOAT asks NbtOps for a Number, then uses Number.floatValue.
    Some(match tag {
        Tag::Byte(value) => *value as f32,
        Tag::Short(value) => *value as f32,
        Tag::Int(value) => *value as f32,
        Tag::Long(value) => *value as f32,
        Tag::Float(value) => *value,
        Tag::Double(value) => *value as f32,
        _ => return None,
    })
}

/// Java `Number.intValue`: floating values truncate toward zero and saturate
/// outside the `i32` range; integral `long` values keep Java's low 32 bits.
fn nbt_numeric_to_i32(tag: &Tag) -> Option<i32> {
    Some(match tag {
        Tag::Byte(value) => *value as i32,
        Tag::Short(value) => *value as i32,
        Tag::Int(value) => *value,
        Tag::Long(value) => *value as i32,
        Tag::Float(value) => *value as i32,
        Tag::Double(value) => *value as i32,
        _ => return None,
    })
}

fn block_pos_from_nbt(tag: &Tag) -> Option<[i32; 3]> {
    // NbtOps#getIntStream special-cases IntArrayTag; its CollectionTag fallback
    // converts numeric members through DynamicOps#getIntStream/Number.intValue.
    let values = match tag {
        Tag::IntArray(values) => values.clone(),
        Tag::ByteArray(values) => values.iter().map(|value| *value as i32).collect(),
        Tag::LongArray(values) => values.iter().map(|value| *value as i32).collect(),
        Tag::List(values) => values
            .iter()
            .map(nbt_numeric_to_i32)
            .collect::<Option<Vec<_>>>()?,
        _ => return None,
    };
    let [x, y, z] = values.as_slice() else { return None };
    Some([*x, *y, *z])
}

fn shared_spawn_from_nbt(tag: &Tag) -> Option<SharedSpawn> {
    let Tag::Compound(record) = tag else { return None };
    let dimension = component_core::identifier::canonical(record.get_string("dimension")?).ok()?;
    let [x, y, z] = block_pos_from_nbt(record.get("pos")?)?;
    let spawn = SharedSpawn {
        dimension,
        x,
        y,
        z,
        yaw: nbt_numeric_to_f32(record.get("yaw")?)?,
        pitch: nbt_numeric_to_f32(record.get("pitch")?)?,
    };
    spawn.validate_native_codec().ok()?;
    Some(spawn)
}

/// The `Data` compound of `level.dat` (PrimaryLevelData.save).
pub fn level_data_to_nbt(level: &LevelData) -> Result<Compound, String> {
    let mut data = Compound::new();
    data.put_int("DataVersion", level.data_version);
    data.put_string("LevelName", &level.level_name);
    data.put_compound("spawn", shared_spawn_to_nbt(&level.shared_spawn)?);
    data.put_int("version", LEVEL_VERSION);
    data.put_string("version_name", "26.3");
    // E76: 时钟与天气。**本仓自定键**（原版 26.3 用 `WorldClocks` 复合标签，
    // 字段名/编码不同，见 `DayTimeToClockFix`）；读不到就回落默认值。
    data.put_long("DayTime", level.day_time);
    data.put_long("GameTime", level.game_time);
    // Native PrimaryLevelData game time is independent of the world clock.
    data.put_long("Time", level.game_time);
    data.put_bool("raining", level.raining);
    data.put_bool("thundering", level.thundering);
    data.put_int("RainTime", level.rain_time);
    data.put_int("ThunderTime", level.thunder_time);
    // Native LevelSettings serializes difficulty_settings via its codec:
    // {difficulty: string, hardcore: bool, locked: bool}.
    let mut difficulty_settings = Compound::new();
    difficulty_settings.put_string(
        "difficulty",
        match level.difficulty.min(3) {
            0 => "peaceful",
            1 => "easy",
            2 => "normal",
            _ => "hard",
        },
    );
    difficulty_settings.put_bool("hardcore", level.hardcore);
    difficulty_settings.put_bool("locked", level.difficulty_locked);
    data.put_compound("difficulty_settings", difficulty_settings);
    data.put_bool("allowCommands", level.allow_commands);
    // R03.1: vanilla `PrimaryLevelData.save` writes `GameType.getId()` as a TAG_Int.
    data.put_int("GameType", level.game_type as i32);
    let mut rules = Compound::new();
    rules.put_string("naturalRegeneration", if level.natural_regen { "true" } else { "false" });
    data.put_compound("GameRules", rules);
    data.put_bool("initialized", true);
    let mut root = Compound::new();
    root.put_compound("Data", data);
    Ok(root)
}

/// Inverse of `level_data_to_nbt`; every field is optional so a truncated or
/// foreign `level.dat` degrades to `LevelData::default()` instead of failing.
pub fn level_data_from_nbt(root: &Compound) -> LevelData {
    let mut level = LevelData::default();
    let Some(Tag::Compound(data)) = root.get("Data") else { return level };
    if let Some(v) = data.get_int("DataVersion") {
        level.data_version = v;
    }
    if let Some(name) = data.get_string("LevelName") {
        level.level_name = name.to_string();
    }
    level.day_time = data.get_long_or("DayTime", 0).max(0);
    // Prefer the native field; keep the project-specific key for old worlds.
    level.game_time = data.get_long("Time")
        .unwrap_or_else(|| data.get_long_or("GameTime", 0).max(0));
    level.raining = data.get_bool("raining").unwrap_or(false);
    level.thundering = data.get_bool("thundering").unwrap_or(false);
    level.rain_time = data.get_int_or("RainTime", crate::worldclock::RAIN_MIN_TICKS).max(0);
    level.thunder_time = data
        .get_int_or("ThunderTime", crate::worldclock::RAIN_MIN_TICKS)
        .max(0);
    // R03.1: `GameType` is a TAG_Int in vanilla; clamp to the four valid ids and
    // fall back to survival when absent or corrupt.
    level.game_type = data.get_int_or("GameType", 0).clamp(0, 3) as u8;
    // LevelSettings.parse uses DifficultySettings.DEFAULT if this required
    // codec record is missing or invalid. Keep reading the old project byte
    // field only when the native record is absent.
    match data.get("difficulty_settings") {
        Some(Tag::Compound(settings)) => {
            let parsed_difficulty = match settings.get_string("difficulty") {
                Some("peaceful") => Some(0),
                Some("easy") => Some(1),
                Some("normal") => Some(2),
                Some("hard") => Some(3),
                _ => None,
            };
            if let (Some(difficulty), Some(hardcore), Some(locked)) = (
                parsed_difficulty,
                settings.get_bool("hardcore"),
                settings.get_bool("locked"),
            ) {
                level.difficulty = difficulty;
                level.hardcore = hardcore;
                level.difficulty_locked = locked;
            }
        }
        None => {
            level.difficulty = data.get_byte("Difficulty").unwrap_or(2).clamp(0, 3) as u8;
        }
        Some(_) => {}
    }
    level.allow_commands = data
        .get_bool("allowCommands")
        .unwrap_or(level.game_type == 1);
    level.natural_regen = match data.get("GameRules") {
        Some(Tag::Compound(rules)) => match rules.get("naturalRegeneration") {
            Some(Tag::String(v)) => v == "true",
            Some(Tag::Byte(v)) => *v != 0,
            _ => true,
        },
        _ => true,
    };
    match data.get("spawn") {
        // PrimaryLevelData.parse decodes the entire CODEC record and uses
        // RespawnData.DEFAULT if the key is malformed. Do not mix legacy fields
        // into a present-but-invalid modern record.
        Some(tag) => {
            if let Some(spawn) = shared_spawn_from_nbt(tag) {
                level.shared_spawn = spawn;
            }
        }
        None => {
            // Compatibility with worlds written by this project before the
            // native `Data.spawn` record existed.
            if let (Some(x), Some(z)) = (data.get_int("SpawnX"), data.get_int("SpawnZ")) {
                level.shared_spawn = SharedSpawn {
                    x,
                    y: data.get_int_or("SpawnY", 64),
                    z,
                    ..SharedSpawn::default()
                };
            }
        }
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

// ---------------------------------------------------------------------------
// E72: player data (`playerdata/<name>.dat`)
// ---------------------------------------------------------------------------

/// One player's whole persisted state: the inventory (E72) plus the vitals
/// added in E73 (health / food / experience / game mode / abilities).
#[derive(Debug, Clone, Default)]
pub struct StoredPlayer {
    /// Root `ServerPlayer.Dimension`; restored sessions retain this level.
    pub dimension: DimensionKey,
    pub inventory: crate::inventory::PlayerInventory,
    pub vitals: Vitals,
    pub active_effects: crate::mob_effects::ActiveEffects,
    /// `ServerPlayer`'s `recipeBook.recipes` and `toBeDisplayed` sets.
    pub recipe_book_known: std::collections::BTreeSet<String>,
    pub recipe_book_highlight: std::collections::BTreeSet<String>,
    /// CRAFTING, FURNACE, BLAST_FURNACE, SMOKER; each has open/filter flags.
    pub recipe_book_settings: [bool; 8],
    /// E79: `Entity#save` 的 `Pos`（`Vec3.CODEC` = 3×TAG_Double）。
    pub pos: Option<(f64, f64, f64)>,
    /// E79: `Rotation`（`Vec2.CODEC` = 2×TAG_Float）。
    pub rotation: Option<(f32, f32)>,
    /// E79: `Player#addAdditionalSaveData` 的 `LastDeathLocation`
    /// （`GlobalPos.CODEC` = `{dimension: string, pos: IntArray}`）。
    pub last_death: Option<(i32, i32, i32)>,
    /// Dimension of LastDeathLocation; absent means legacy Overworld.
    pub last_death_dimension: Option<String>,
    /// `ServerPlayer#addAdditionalSaveData` 的 `respawn` 键（26.3
    /// `RespawnConfig`）：{dimension, pos:[I;3], angle, forced}。床重生点。
    pub respawn: Option<(i32, i32, i32, f32, f32, bool)>,
    /// Respawn level; None retains the legacy Overworld default.
    pub respawn_dimension: Option<DimensionKey>,
    /// `Player.addAdditionalSaveData` `XpSeed` (`enchantmentSeed`). Zero means
    /// the player never opened an enchanting table; the runtime then draws one
    /// on load exactly like `Player.readAdditionalSaveData`.
    pub enchantment_seed: i32,
}

/// `Player#addAdditionalSaveData` (`Player.java:641-642`) writes
/// `Inventory` (a list of `ItemStackWithSlot`) and `SelectedItemSlot`;
/// E73 adds the `ServerPlayer`/`LivingEntity`/`FoodData` keys:
/// `Health`, `AbsorptionAmount`, `foodLevel`, `foodTickTimer`,
/// `foodSaturationLevel`, `foodExhaustionLevel`, `XpP`, `XpLevel`, `XpTotal`,
/// `XpSeed`, `Score`, `playerGameType` and the `abilities` packed record.
///
/// `ItemStackWithSlot.CODEC` = `{Slot: byte, <ItemStack.MAP_CODEC>}` and
/// `ItemStack.MAP_CODEC` = `{id: "minecraft:dirt", count: int,
/// components: {…}}` (`ItemStack.java:108-120`, `ItemStackWithSlot.java:14-22`).
/// `count` and `Slot` go through `optionalAlwaysPresentFieldOf`, i.e. the
/// encoder **always** writes them even at their defaults.
#[cfg(test)]
pub fn player_data_to_nbt(player:&StoredPlayer)->Compound{player_data_to_nbt_with_context(player,&component_core::registry_context::RegistryContext::default()).expect("test player components")}
pub fn player_data_to_nbt_with_context(player:&StoredPlayer,context:&impl component_core::value_hash::RegistryNames)->Result<Compound,String>{
    let inventory = &player.inventory;
    let vitals = &player.vitals;
    let mut root = Compound::new();
    root.put_string("Dimension", player.dimension.as_resource_location());
    let mut list = Vec::new();
    for (slot, stack) in inventory.entries() {
        crate::inventory::validate_persistent_stack(&stack)?;
        let Some(item) = stack.item else { continue };
        let Some(name) = crate::items::item_registry().name_of(item as usize) else {
            continue;
        };
        let mut entry = Compound::new();
        entry.put_byte("Slot", slot as i8);
        entry.put_string("id", &format!("minecraft:{name}"));
        entry.put_int("count", stack.count as i32);
        if let Some(components)=crate::inventory::components_to_nbt(&stack,context)?{entry.put_compound("components",components);}
        list.push(Tag::Compound(entry));
    }
    root.put_list("Inventory", list);
    root.put_int("SelectedItemSlot", inventory.selected() as i32);
    if !player.active_effects.is_empty() {
        root.put_list("active_effects", player.active_effects.iter().map(effect_to_nbt).collect::<Result<Vec<_>, _>>()?);
    }
    // `ServerPlayer#addAdditionalSaveData` stores `ServerRecipeBook.Packed`
    // under `recipeBook`: `recipes`, `toBeDisplayed`, plus optional settings.
    let mut recipe_book = Compound::new();
    recipe_book.put_list(
        "recipes",
        player.recipe_book_known.iter().cloned().map(Tag::String).collect(),
    );
    recipe_book.put_list(
        "toBeDisplayed",
        player.recipe_book_highlight.iter().cloned().map(Tag::String).collect(),
    );
    const RECIPE_BOOK_SETTINGS: [&str; 8] = [
        "isGuiOpen",
        "isFilteringCraftable",
        "isFurnaceGuiOpen",
        "isFurnaceFilteringCraftable",
        "isBlastingFurnaceGuiOpen",
        "isBlastingFurnaceFilteringCraftable",
        "isSmokerGuiOpen",
        "isSmokerFilteringCraftable",
    ];
    for (index, name) in RECIPE_BOOK_SETTINGS.iter().enumerate() {
        if player.recipe_book_settings[index] {
            recipe_book.put_bool(name, true);
        }
    }
    root.put_compound("recipeBook", recipe_book);
    // E73: LivingEntity + FoodData + Player + ServerPlayer keys.
    root.put_float("Health", vitals.health);
    root.put_float("AbsorptionAmount", vitals.absorption);
    root.put_int("foodLevel", vitals.food);
    root.put_int("foodTickTimer", vitals.food_tick_timer);
    root.put_float("foodSaturationLevel", vitals.saturation);
    root.put_float("foodExhaustionLevel", vitals.exhaustion);
    root.put_float("XpP", vitals.xp_progress);
    root.put_int("XpLevel", vitals.xp_level);
    root.put_int("XpTotal", vitals.xp_total);
    root.put_int("XpSeed", player.enchantment_seed);
    root.put_int("Score", 0);
    root.put_short("HurtTime", vitals.hurt_time as i16);
    root.put_int("playerGameType", vitals.game_mode.id() as i32);
    // `Abilities.Packed.CODEC` (`Abilities.java:66-85`) — every field is
    // `optionalAlwaysPresentFieldOf`, so all seven are always written.
    let abilities = vitals.abilities();
    let mut packed = Compound::new();
    packed.put_bool("invulnerable", abilities.invulnerable);
    packed.put_bool("flying", abilities.flying);
    packed.put_bool("mayfly", abilities.may_fly);
    packed.put_bool("instabuild", abilities.instabuild);
    packed.put_bool("mayBuild", abilities.may_build);
    packed.put_float("flySpeed", abilities.flying_speed);
    packed.put_float("walkSpeed", abilities.walking_speed);
    root.put_compound("abilities", packed);
    // E79: 位姿与死亡点（26.3 的 codec 形态）。
    if let Some((x, y, z)) = player.pos {
        root.put_list("Pos", vec![Tag::Double(x), Tag::Double(y), Tag::Double(z)]);
    }
    if let Some((yaw, pitch)) = player.rotation {
        root.put_list("Rotation", vec![Tag::Float(yaw), Tag::Float(pitch)]);
    }
    if let Some((x, y, z)) = player.last_death {
        let mut global = Compound::new();
        let dimension = player.last_death_dimension.as_deref().unwrap_or("minecraft:overworld");
        let canonical = component_core::identifier::canonical(dimension).map_err(|error| format!("invalid last death dimension: {error:?}"))?;
        if canonical != dimension { return Err("last death dimension must be canonical".into()); }
        global.put_string("dimension", dimension);
        global.put_int_array("pos", vec![x, y, z]);
        root.put_compound("LastDeathLocation", global);
    }
    if let Some((x, y, z, yaw, pitch, forced)) = player.respawn {
        // `RespawnConfig.CODEC` 的 XML-shaped NBT（dimension + pos + angle
        // + forced）；与 `LevelData.RespawnData` 共享 GlobalPos 布局。
        let mut respawn = Compound::new();
        respawn.put_string("dimension", player.respawn_dimension.unwrap_or(DimensionKey::Overworld).as_resource_location());
        respawn.put_int_array("pos", vec![x, y, z]);
        respawn.put_float("yaw", yaw);
        respawn.put_float("pitch", pitch);
        respawn.put_byte("forced", if forced { 1 } else { 0 });
        root.put_compound("respawn", respawn);
    }
    Ok(root)
}

fn float_or(root: &Compound, key: &str, default: f32) -> f32 {
    match root.get(key) {
        Some(Tag::Float(v)) => *v,
        Some(Tag::Double(v)) => *v as f32,
        Some(Tag::Int(v)) => *v as f32,
        _ => default,
    }
}

fn int_or(root: &Compound, key: &str, default: i32) -> i32 {
    match root.get(key) {
        Some(Tag::Int(v)) => *v,
        Some(Tag::Short(v)) => *v as i32,
        Some(Tag::Byte(v)) => *v as i32,
        _ => default,
    }
}

fn recipe_book_names(recipe_book: &Compound, key: &str) -> std::collections::BTreeSet<String> {
    match recipe_book.get(key) {
        Some(Tag::List(entries)) => entries
            .iter()
            .filter_map(|entry| match entry {
                Tag::String(name) => Some(name.clone()),
                _ => None,
            })
            .collect(),
        _ => std::collections::BTreeSet::new(),
    }
}

fn recipe_book_bool(recipe_book: &Compound, key: &str) -> bool {
    match recipe_book.get(key) {
        Some(Tag::Byte(value)) => *value != 0,
        _ => false,
    }
}

fn effect_details_to_nbt(details: &component_core::EffectDetails) -> Compound {
    let mut out = Compound::new();
    out.put_byte("amplifier", details.amplifier as i8);
    out.put_int("duration", details.duration);
    out.put_bool("ambient", details.ambient);
    out.put_bool("show_particles", details.particles);
    out.put_bool("show_icon", details.icon);
    if let Some(hidden) = &details.hidden {
        out.put_compound("hidden_effect", effect_details_to_nbt(hidden));
    }
    out
}

fn effect_to_nbt(effect: &crate::mob_effects::ActiveEffect) -> Result<Tag, String> {
    let name = crate::mob_effects::MOB_EFFECTS.by_id(effect.id as usize)
        .ok_or_else(|| format!("unknown active mob effect id {}", effect.id))?;
    let mut out = effect_details_to_nbt(&effect.details);
    out.put_string("id", &format!("minecraft:{}", name.path));
    Ok(Tag::Compound(out))
}

fn effect_details_from_nbt(tag: &Compound, id: u32) -> Result<component_core::EffectDetails, String> {
    if let Some(name) = tag.get_string("id") {
        let path = name.strip_prefix("minecraft:").ok_or("unsupported hidden effect namespace")?;
        let found = crate::mob_effects::MOB_EFFECTS.id_of(path).ok_or_else(|| format!("unknown hidden effect {name}"))? as u32;
        if found != id { return Err("hidden effect id differs from parent".into()); }
    }
    let hidden = tag.get_compound("hidden_effect").map(|hidden| effect_details_from_nbt(hidden, id).map(Box::new)).transpose()?;
    Ok(component_core::EffectDetails {
        amplifier: tag.get_byte("amplifier").unwrap_or(0) as u8 as i32,
        duration: int_or(tag, "duration", 0),
        ambient: tag.get_bool("ambient").unwrap_or(false),
        particles: tag.get_bool("show_particles").unwrap_or(true),
        icon: tag.get_bool("show_icon").unwrap_or(true),
        hidden,
    })
}

fn active_effects_from_nbt(root: &Compound) -> Result<crate::mob_effects::ActiveEffects, String> {
    let mut effects = crate::mob_effects::ActiveEffects::default();
    let Some(tag) = root.get("active_effects").or_else(|| root.get("ActiveEffects")) else { return Ok(effects) };
    let Tag::List(values) = tag else { return Err("ActiveEffects must be a list".into()) };
    for value in values {
        let Tag::Compound(value) = value else { return Err("ActiveEffects entry must be a compound".into()) };
        let name = value.get_string("id").ok_or("ActiveEffects entry is missing id")?;
        let path = name.strip_prefix("minecraft:").ok_or("unsupported active effect namespace")?;
        let id = crate::mob_effects::MOB_EFFECTS.id_of(path)
            .ok_or_else(|| format!("unknown active effect {name}"))? as u32;
        let details = effect_details_from_nbt(value, id)?;
        if details.duration == 0 { continue; }
        effects.apply(crate::mob_effects::ActiveEffect { id, details });
    }
    Ok(effects)
}

/// Inverse of [`player_data_to_nbt`]. A missing/corrupt list yields an empty
/// inventory rather than an error (vanilla logs and keeps the player).
#[cfg(test)]
pub fn player_data_from_nbt(root:&Compound)->StoredPlayer{player_data_from_nbt_with_context(root,&component_core::registry_context::RegistryContext::default()).expect("test player components")}
pub fn player_data_from_nbt_with_context(root:&Compound,context:&impl component_core::persistent::RegistryIds)->Result<StoredPlayer,String>{
    let dimension = match root.get("Dimension") {
        None => DimensionKey::Overworld,
        Some(Tag::String(value)) => DimensionKey::from_resource_location(value)?,
        Some(_) => return Err("player Dimension must be a string resource location".into()),
    };
    let last_death_dimension = match root.get("LastDeathLocation") {
        None => None,
        Some(Tag::Compound(global)) => {
            if global.len() != 2 || global.get("pos").is_none() || global.get("dimension").is_none() {
                return Err("LastDeathLocation contains missing or unsupported fields".into());
            }
            let dimension = global.get_string("dimension").ok_or("LastDeathLocation.dimension must be a string")?;
            let canonical = component_core::identifier::canonical(dimension).map_err(|error| format!("invalid LastDeathLocation.dimension: {error:?}"))?;
            if canonical != dimension { return Err("LastDeathLocation.dimension must be canonical".into()); }
            Some(dimension.to_owned())
        }
        Some(_) => return Err("LastDeathLocation must be a compound".into()),
    };
    let respawn_dimension = validate_player_global_dimension(root, "respawn")?;
    let mut entries: Vec<(usize, crate::inventory::Stack)> = Vec::new();
    if let Some(Tag::List(list)) = root.get("Inventory") {
        for tag in list {
            let Tag::Compound(entry) = tag else { continue };
            let slot = match entry.get("Slot") {
                Some(Tag::Byte(v)) => *v as u8 as usize,
                Some(Tag::Int(v)) => *v as usize,
                _ => 0,
            };
            let Some(Tag::String(id)) = entry.get("id") else { continue };
            let Some(item) = crate::items::item_registry().id_of_persisted(id) else {
                continue; // unknown item: skip the stack, keep the rest
            };
            let count = match entry.get("count") {
                Some(Tag::Int(v)) => (*v).clamp(0, 99) as u32,
                Some(Tag::Byte(v)) => (*v as u32).min(99),
                _ => 1,
            };
            if count == 0 {
                continue;
            }
            let mut stack=crate::inventory::Stack::of(item as u32,count);
            if let Some(tag)=entry.get("components"){
                let Tag::Compound(components)=tag else{return Err("player item components must be compound".into());};
                crate::inventory::apply_components_nbt(&mut stack,components,context)?;
            }
            entries.push((slot, stack));
        }
    }
    let selected = match root.get("SelectedItemSlot") {
        Some(Tag::Int(v)) => (*v).max(0) as usize,
        Some(Tag::Byte(v)) => (*v).max(0) as usize,
        _ => 0,
    };
    // E73: vitals. Missing keys fall back to the vanilla defaults
    // (`FoodData.java:81-84`, `Health` 20, `XpLevel/XpTotal` 0).
    let default = Vitals::default();
    let mut vitals = Vitals {
        health: float_or(root, "Health", default.health).clamp(0.0, crate::vitals::MAX_HEALTH),
        food: int_or(root, "foodLevel", default.food).clamp(0, crate::vitals::MAX_FOOD),
        food_tick_timer: int_or(root, "foodTickTimer", default.food_tick_timer).max(0),
        saturation: float_or(root, "foodSaturationLevel", default.saturation).max(0.0),
        exhaustion: float_or(root, "foodExhaustionLevel", default.exhaustion).max(0.0),
        xp_progress: float_or(root, "XpP", default.xp_progress).clamp(0.0, 1.0),
        xp_level: int_or(root, "XpLevel", default.xp_level).max(0),
        xp_total: int_or(root, "XpTotal", default.xp_total).max(0),
        absorption: float_or(root, "AbsorptionAmount", default.absorption).max(0.0),
        hurt_time: int_or(root, "HurtTime", default.hurt_time).max(0),
        damage_cooldown: 0.0,
        last_hurt: 0.0,
        hurt_duration: default.hurt_duration,
        game_mode: int_or(root, "playerGameType", default.game_mode.id() as i32)
            .try_into()
            .ok()
            .and_then(|id: u8| GameMode::from_id(id))
            .unwrap_or(default.game_mode),
        abilities: crate::vitals::Abilities::default(),
        movement_speed_base: default.movement_speed_base,
    };
    // Player.readAdditionalSaveData loads `Abilities.Packed` first; then
    // ServerPlayer.readAdditionalSaveData applies the saved GameType, which
    // overwrites mode-controlled flags while preserving Creative flying/speeds.
    let packed_abilities = match root.get("abilities") {
        Some(Tag::Compound(compound)) => Some(compound),
        _ => None,
    };
    let default_abilities = crate::vitals::Abilities::default();
    let saved_bool = |name: &str, fallback: bool| {
        packed_abilities.and_then(|packed| packed.get_bool(name)).unwrap_or(fallback)
    };
    vitals.abilities = crate::vitals::Abilities {
        invulnerable: saved_bool("invulnerable", default_abilities.invulnerable),
        flying: saved_bool("flying", default_abilities.flying),
        may_fly: saved_bool("mayfly", default_abilities.may_fly),
        instabuild: saved_bool("instabuild", default_abilities.instabuild),
        may_build: saved_bool("mayBuild", default_abilities.may_build),
        flying_speed: packed_abilities.map_or(default_abilities.flying_speed, |packed| {
            float_or(packed, "flySpeed", default_abilities.flying_speed)
        }),
        walking_speed: packed_abilities.map_or(default_abilities.walking_speed, |packed| {
            float_or(packed, "walkSpeed", default_abilities.walking_speed)
        }),
    };
    vitals.movement_speed_base = f64::from(vitals.abilities.walking_speed);
    let saved_mode = vitals.game_mode;
    vitals.set_game_mode(saved_mode);
    // E79: `Pos` / `Rotation` / `LastDeathLocation` —— 缺键就保持 None，
    // 由调用方回落到世界出生点（vanilla 读不到也是 ZERO，这里更保守）。
    let pos = match root.get("Pos") {
        Some(Tag::List(v)) if v.len() == 3 => {
            let d = |i: usize| match v[i] {
                Tag::Double(x) => Some(x),
                Tag::Float(x) => Some(x as f64),
                _ => None,
            };
            match (d(0), d(1), d(2)) {
                (Some(x), Some(y), Some(z)) => Some((x, y, z)),
                _ => None,
            }
        }
        _ => None,
    };
    let rotation = match root.get("Rotation") {
        Some(Tag::List(v)) if v.len() == 2 => {
            let f = |i: usize| match v[i] {
                Tag::Float(x) => Some(x),
                Tag::Double(x) => Some(x as f32),
                _ => None,
            };
            match (f(0), f(1)) {
                (Some(yaw), Some(pitch)) => Some((yaw, pitch)),
                _ => None,
            }
        }
        _ => None,
    };
    let last_death = match root.get("LastDeathLocation") {
        Some(Tag::Compound(global)) => match global.get("pos") {
            Some(Tag::IntArray(v)) if v.len() == 3 => Some((v[0], v[1], v[2])),
            Some(Tag::List(v)) if v.len() == 3 => {
                let n = |i: usize| match v[i] {
                    Tag::Int(x) => Some(x),
                    Tag::Short(x) => Some(x as i32),
                    _ => None,
                };
                match (n(0), n(1), n(2)) {
                    (Some(x), Some(y), Some(z)) => Some((x, y, z)),
                    _ => None,
                }
            }
            _ => None,
        },
        _ => None,
    };
    if last_death_dimension.is_some() && last_death.is_none() {
        return Err("LastDeathLocation.pos must contain three coordinates".into());
    }
    let respawn = match root.get("respawn") {
        Some(Tag::Compound(c)) => match c.get("pos") {
            Some(Tag::IntArray(v)) if v.len() == 3 => Some((
                v[0], v[1], v[2],
                float_or(c, "yaw", 0.0),
                float_or(c, "pitch", 0.0),
                int_or(c, "forced", 0) != 0,
            )),
            _ => None,
        },
        _ => None,
    };
    let (recipe_book_known, recipe_book_highlight, recipe_book_settings) =
        if let Some(Tag::Compound(recipe_book)) = root.get("recipeBook") {
            const RECIPE_BOOK_SETTINGS: [&str; 8] = [
                "isGuiOpen",
                "isFilteringCraftable",
                "isFurnaceGuiOpen",
                "isFurnaceFilteringCraftable",
                "isBlastingFurnaceGuiOpen",
                "isBlastingFurnaceFilteringCraftable",
                "isSmokerGuiOpen",
                "isSmokerFilteringCraftable",
            ];
            (
                recipe_book_names(recipe_book, "recipes"),
                recipe_book_names(recipe_book, "toBeDisplayed"),
                RECIPE_BOOK_SETTINGS.map(|name| recipe_book_bool(recipe_book, name)),
            )
        } else {
            Default::default()
        };
    let active_effects = active_effects_from_nbt(root)?;
    Ok(StoredPlayer {
        dimension,
        inventory: crate::inventory::PlayerInventory::from_entries(selected, &entries),
        vitals,
        active_effects,
        recipe_book_known,
        recipe_book_highlight,
        recipe_book_settings,
        pos,
        rotation,
        last_death,
        last_death_dimension,
        respawn,
        respawn_dimension,
        enchantment_seed: int_or(root, "XpSeed", 0),
    })
}

fn validate_player_global_dimension(root: &Compound, key: &str) -> Result<Option<DimensionKey>, String> {
    let Some(value) = root.get(key) else { return Ok(None); };
    let Tag::Compound(record) = value else { return Err(format!("player {key} must be a compound")); };
    let dimension = match record.get("dimension") {
        Some(Tag::String(value)) => DimensionKey::from_resource_location(value)?,
        Some(_) => return Err(format!("player {key}.dimension must be a string resource location")),
        None => return Err(format!("player {key}.dimension is missing")),
    };
    if !matches!(record.get("pos"), Some(Tag::IntArray(pos)) if pos.len() == 3) {
        return Err(format!("player {key}.pos must contain three coordinates"));
    }
    Ok(Some(dimension))
}

// ---------------------------------------------------------------------------
// E135: villager entity NBT (`villagers.dat`)
// ---------------------------------------------------------------------------

/// One `MerchantOffer` in the vanilla `Offers.Recipes` list.
///
/// `MerchantOffer.CODEC` (MerchantOffer.java L13-37): `buy` / `sell` are
/// `ItemCost` (`{id, count}`), `buyB` is optional, and the runtime counters are
/// lenient-optional with the vanilla defaults.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StoredOffer {
    pub cost_a: (u32, u32),
    pub cost_b: Option<(u32, u32)>,
    pub result: (u32, u32),
    pub uses: u32,
    pub max_uses: u32,
    pub reward_exp: bool,
    pub special_price: i32,
    pub demand: i32,
    pub price_multiplier: f32,
    pub xp: u32,
}

/// The persisted slice of a villager entity.
///
/// Vanilla keys (verified against the decompiled tree):
///  - `Entity`: `id`, `Pos`, `Health`
///  - `AgeableMob`: `Age`
///  - `Villager#addAdditionalSaveData` (L413-423): `VillagerData`
///    (`VillagerData.CODEC` L29-43: `type` / `profession` / `level`), `Xp`
///  - `AbstractVillager#addAdditionalSaveData` (L173-179): `Offers`
///    (`MerchantOffers.CODEC` L15: `{Recipes:[...]}`).
#[derive(Debug, Clone, PartialEq)]
pub struct StoredVillager {
    /// Runtime entity id. **Not serialized**: vanilla also assigns fresh ids
    /// when a chunk's `Entities` list is loaded. `0` = unassigned (load path).
    pub id: u32,
    pub pos: (f64, f64, f64),
    pub health: f32,
    pub age: i32,
    pub villager_type: String,
    pub profession: String,
    pub level: u32,
    pub xp: u32,
    /// `None` = the offers were never materialised (vanilla writes `Offers`
    /// only when `this.offers != null`).
    pub offers: Option<Vec<StoredOffer>>,
}

fn item_name(id: u32) -> String {
    let path = crate::items::item_registry()
        .name_of(id as usize)
        .unwrap_or("air");
    format!("minecraft:{path}")
}

fn item_id(name: &str) -> u32 {
    crate::items::item_registry().id_of_persisted(name).unwrap_or(0) as u32
}

fn item_cost_nbt(item: (u32, u32)) -> Compound {
    let mut c = Compound::new();
    c.put_string("id", &item_name(item.0));
    c.put_int("count", item.1 as i32);
    c
}

fn item_cost_from_nbt(c: &Compound) -> Option<(u32, u32)> {
    let name = c.get_string("id")?;
    let count = int_or(c, "count", 1).max(0) as u32;
    Some((item_id(name), count))
}

fn strict_item_cost(c: &Compound, context: &str) -> Result<(u32, u32), String> {
    if c.iter_utf16().any(|(key, _)| {
        String::from_utf16(&key).map_or(true, |key| key != "id" && key != "count")
    }) {
        return Err(format!("{context} contains an unsupported field"));
    }
    let name = c.get_string("id")
        .ok_or_else(|| format!("{context} has invalid item id"))?;
    let registry = crate::items::item_registry();
    let item = registry.id_of_persisted(name)
        .filter(|&id| id != 0 && registry.by_id(id).is_some())
        .ok_or_else(|| format!("{context} references unsupported item {name}"))?;
    let count = match c.get("count") {
        Some(Tag::Int(count)) if *count > 0 => *count as u32,
        _ => return Err(format!("{context} has invalid item count")),
    };
    Ok((item as u32, count))
}

fn validate_villager_offers(root: &Compound, context: &str) -> Result<(), String> {
    let Some(tag) = root.get("Offers") else { return Ok(()); };
    let Tag::Compound(offers) = tag else {
        return Err(format!("{context} Offers is not a compound"));
    };
    if offers.iter_utf16().any(|(key, _)| {
        String::from_utf16(&key).map_or(true, |key| key != "Recipes")
    }) {
        return Err(format!("{context} Offers contains an unsupported field"));
    }
    let Some(Tag::List(recipes)) = offers.get("Recipes") else {
        return Err(format!("{context} Offers.Recipes is not a list"));
    };
    for (index, tag) in recipes.iter().enumerate() {
        let recipe_context = format!("{context} Offers.Recipes[{index}]");
        let Tag::Compound(recipe) = tag else {
            return Err(format!("{recipe_context} is not a compound"));
        };
        const FIELDS: &[&str] = &["buy", "buyB", "sell", "uses", "maxUses", "rewardExp", "specialPrice", "demand", "priceMultiplier", "xp"];
        if recipe.iter_utf16().any(|(key, _)| {
            String::from_utf16(&key).map_or(true, |key| !FIELDS.contains(&key.as_str()))
        }) {
            return Err(format!("{recipe_context} contains an unsupported field"));
        }
        let buy = recipe.get_compound("buy")
            .ok_or_else(|| format!("{recipe_context} missing buy compound"))?;
        strict_item_cost(buy, &format!("{recipe_context}.buy"))?;
        let sell = recipe.get_compound("sell")
            .ok_or_else(|| format!("{recipe_context} missing sell compound"))?;
        strict_item_cost(sell, &format!("{recipe_context}.sell"))?;
        if recipe.contains("buyB") {
            let buy_b = recipe.get_compound("buyB")
                .ok_or_else(|| format!("{recipe_context}.buyB is not a compound"))?;
            strict_item_cost(buy_b, &format!("{recipe_context}.buyB"))?;
        }
        for key in ["uses", "maxUses", "specialPrice", "demand", "xp"] {
            if recipe.contains(key) && recipe.get_int(key).is_none() {
                return Err(format!("{recipe_context}.{key} has invalid type"));
            }
        }
        if recipe.contains("rewardExp") && recipe.get_byte("rewardExp").is_none() {
            return Err(format!("{recipe_context}.rewardExp has invalid type"));
        }
        if recipe.contains("priceMultiplier") {
            let Some(multiplier) = recipe.get_float("priceMultiplier") else {
                return Err(format!("{recipe_context}.priceMultiplier has invalid type"));
            };
            if !multiplier.is_finite() {
                return Err(format!("{recipe_context}.priceMultiplier is not finite"));
            }
        }
    }
    Ok(())
}

fn validate_villager_identity(root: &Compound, context: &str) -> Result<(), String> {
    let data = root.get_compound("VillagerData")
        .ok_or_else(|| format!("{context} VillagerData is not a compound"))?;
    if data.iter_utf16().any(|(key, _)| {
        String::from_utf16(&key).map_or(true, |key| !["type", "profession", "level"].contains(&key.as_str()))
    }) {
        return Err(format!("{context} VillagerData contains an unsupported field"));
    }
    let villager_type = data.get_string("type")
        .ok_or_else(|| format!("{context} VillagerData.type is invalid"))?;
    if villager_type != crate::e127::villager_type_name(0) {
        return Err(format!("{context} VillagerData.type {villager_type} cannot be preserved"));
    }
    let profession = data.get_string("profession")
        .ok_or_else(|| format!("{context} VillagerData.profession is invalid"))?;
    let mapped = crate::e127::profession_by_name(profession)
        .ok_or_else(|| format!("{context} VillagerData.profession {profession} is unsupported"))?;
    let canonical_profession = format!("minecraft:{mapped}");
    if profession != canonical_profession.as_str() {
        return Err(format!("{context} VillagerData.profession {profession} is not canonical"));
    }
    match data.get_int("level") {
        Some(level) if (1..=i32::MAX).contains(&level) => Ok(()),
        _ => Err(format!("{context} VillagerData.level is invalid")),
    }
}

fn validate_villager_age_and_xp(root: &Compound, context: &str) -> Result<(), String> {
    for key in ["Age", "Xp"] {
        // Native writes both with putInt; absent legacy values load as zero.
        if root.contains(key) && root.get_int(key).is_none() {
            return Err(format!("{context} {key} is not a TAG_Int"));
        }
    }
    Ok(())
}

/// `Villager#addAdditionalSaveData` + `AbstractVillager#addAdditionalSaveData`
/// for one entity.
pub fn villager_to_nbt(v: &StoredVillager) -> Compound {
    let mut root = Compound::new();
    root.put_string("id", "minecraft:villager");
    root.put_list("Pos", vec![
        Tag::Double(v.pos.0),
        Tag::Double(v.pos.1),
        Tag::Double(v.pos.2),
    ]);
    root.put_float("Health", v.health);
    root.put_int("Age", v.age);
    let mut data = Compound::new();
    data.put_string("type", &v.villager_type);
    data.put_string("profession", &v.profession);
    data.put_int("level", v.level as i32);
    root.put_compound("VillagerData", data);
    root.put_int("Xp", v.xp as i32);
    if let Some(offers) = &v.offers {
        let mut recipes = Vec::with_capacity(offers.len());
        for o in offers {
            let mut recipe = Compound::new();
            recipe.put_compound("buy", item_cost_nbt(o.cost_a));
            if let Some(cost_b) = o.cost_b {
                recipe.put_compound("buyB", item_cost_nbt(cost_b));
            }
            // `sell` is an `ItemStack` (`{id, count}` only; no components).
            let mut sell = Compound::new();
            sell.put_string("id", &item_name(o.result.0));
            sell.put_int("count", o.result.1 as i32);
            recipe.put_compound("sell", sell);
            recipe.put_int("uses", o.uses as i32);
            recipe.put_int("maxUses", o.max_uses as i32);
            recipe.put_bool("rewardExp", o.reward_exp);
            recipe.put_int("specialPrice", o.special_price);
            recipe.put_int("demand", o.demand);
            recipe.put_float("priceMultiplier", o.price_multiplier);
            recipe.put_int("xp", o.xp as i32);
            recipes.push(Tag::Compound(recipe));
        }
        let mut offers_tag = Compound::new();
        offers_tag.put_list("Recipes", recipes);
        root.put_compound("Offers", offers_tag);
    }
    root
}

fn string_or<'a>(c: &'a Compound, key: &str, default: &'a str) -> &'a str {
    c.get_string(key).unwrap_or(default)
}

pub fn villager_from_nbt(root: &Compound) -> Option<StoredVillager> {
    let pos = match root.get("Pos") {
        Some(Tag::List(v)) if v.len() == 3 => {
            let d = |i: usize| match v[i] {
                Tag::Double(x) => Some(x),
                Tag::Float(x) => Some(x as f64),
                _ => None,
            };
            match (d(0), d(1), d(2)) {
                (Some(x), Some(y), Some(z)) => (x, y, z),
                _ => return None,
            }
        }
        _ => return None,
    };
    let data = root.get_compound("VillagerData")?;
    let offers = root.get_compound("Offers").map(|offers| {
        let mut out = Vec::new();
        if let Some(Tag::List(recipes)) = offers.get("Recipes") {
            for tag in recipes {
                let Tag::Compound(recipe) = tag else { continue };
                let (Some(cost_a), Some(result)) = (
                    recipe.get_compound("buy").and_then(item_cost_from_nbt),
                    recipe.get_compound("sell").and_then(item_cost_from_nbt),
                ) else {
                    continue;
                };
                out.push(StoredOffer {
                    cost_a,
                    cost_b: recipe.get_compound("buyB").and_then(item_cost_from_nbt),
                    result,
                    uses: int_or(recipe, "uses", 0).max(0) as u32,
                    max_uses: int_or(recipe, "maxUses", 4).max(0) as u32,
                    reward_exp: recipe.get_bool("rewardExp").unwrap_or(true),
                    special_price: int_or(recipe, "specialPrice", 0),
                    demand: int_or(recipe, "demand", 0),
                    price_multiplier: float_or(recipe, "priceMultiplier", 0.0),
                    xp: int_or(recipe, "xp", 1).max(0) as u32,
                });
            }
        }
        out
    });
    Some(StoredVillager {
        id: 0,
        pos,
        health: float_or(root, "Health", crate::mob_spawn::max_health("villager")),
        age: int_or(root, "Age", 0),
        villager_type: string_or(data, "type", "minecraft:plains").to_string(),
        profession: string_or(data, "profession", "minecraft:none").to_string(),
        level: int_or(data, "level", 1).max(1) as u32,
        xp: int_or(root, "Xp", 0).max(0) as u32,
        offers,
    })
}

/// Root compound for `<world>/villagers.dat`: `{Villagers:[...]}`.
///
/// Vanilla stores entities inside each chunk's `Entities` list; this server
/// keeps mobs in a level-global table instead, so the same per-entity
/// compounds are written to a level sidecar (documented deviation, E135).
pub fn villager_data_to_nbt(villagers: &[StoredVillager]) -> Compound {
    let mut root = Compound::new();
    root.put_list(
        "Villagers",
        villagers.iter().map(|v| Tag::Compound(villager_to_nbt(v))).collect(),
    );
    root
}

pub fn villager_data_from_nbt(root: &Compound) -> Vec<StoredVillager> {
    let Some(Tag::List(list)) = root.get("Villagers") else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|tag| match tag {
            Tag::Compound(c) => villager_from_nbt(c),
            _ => None,
        })
        .collect()
}

/// Anvil-backed chunk store: one `RegionFile` image per 32×32 chunk region,
/// kept in memory and written back on `flush`.
pub struct WorldStorage {
    pub component_context:std::sync::Arc<component_core::registry_context::RegistryContext>,
    player_load_errors:BTreeMap<String,String>,
    root: PathBuf,
    region_root: PathBuf,
    regions: BTreeMap<(i32, i32), RegionFile>,
    /// Regions whose in-memory image differs from the file on disk.
    dirty: BTreeMap<(i32, i32), ()>,
    pub level: LevelData,
    dimension_profile: crate::terrain::DimensionProfile,
    /// Diagnostics for the probes / F3-style reporting.
    pub chunks_loaded: u64,
    pub chunks_saved: u64,
    pub flushes: u64,
    /// E72: `playerdata/*.dat` counters.
    pub players_loaded: u64,
    pub players_saved: u64,
    /// E121: `open()` 时 `level.dat` **不存在**（= 这是一个刚生成的世界）。
    /// vanilla 只在世界创建时用 `settings`（server.properties）初始化 level，
    /// 之后的启动一律以 `level.dat` 为准，所以这个标志是区分两者的唯一依据。
    pub level_created: bool,
}

fn uuid_to_string(uuid: &[u8; 16]) -> String {
    let hex: String = uuid.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
}

fn format_advancement_timestamp(timestamp_ms: i64) -> Option<String> {
    let format = time::format_description::parse(
        "[year]-[month]-[day] [hour]:[minute]:[second] [offset_hour sign:mandatory][offset_minute]",
    )
    .ok()?;
    time::OffsetDateTime::from_unix_timestamp(timestamp_ms.div_euclid(1000))
        .ok()?
        .to_offset(time::UtcOffset::UTC)
        .format(&format)
        .ok()
}

fn parse_advancement_timestamp(timestamp: &str) -> Option<i64> {
    let format = time::format_description::parse(
        "[year]-[month]-[day] [hour]:[minute]:[second] [offset_hour sign:mandatory][offset_minute]",
    )
    .ok()?;
    time::OffsetDateTime::parse(timestamp, &format)
        .ok()?
        .unix_timestamp()
        .checked_mul(1000)
}

const MAX_ADVANCEMENT_JSON_BYTES: u64 = 16 * 1024 * 1024;

/// Read a UUID advancement document without collapsing an existing bad file
/// into an empty one. `None` is reserved for a genuinely absent primary.
fn read_advancement_root(
    path: &Path,
) -> Result<Option<serde_json::Map<String, serde_json::Value>>, String> {
    use std::io::Read;
    let backup = path.with_extension("json_old");
    let primary_exists = regular_file_exists(path)?;
    let backup_exists = regular_file_exists(&backup)?;
    if !primary_exists && backup_exists {
        return Err(format!(
            "advancements primary {} is missing while backup {} exists; refusing to treat the record as new",
            path.display(), backup.display()
        ));
    }
    if !primary_exists {
        return Ok(None);
    }
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) => return Err(format!("open advancements {}: {error}", path.display())),
    };
    let mut bytes = Vec::new();
    file.take(MAX_ADVANCEMENT_JSON_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("read advancements {}: {error}", path.display()))?;
    if bytes.len() as u64 > MAX_ADVANCEMENT_JSON_BYTES {
        return Err(format!(
            "advancements {} exceeds {MAX_ADVANCEMENT_JSON_BYTES} bytes",
            path.display()
        ));
    }
    let value: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|error| format!("parse advancements {}: {error}", path.display()))?;
    let root = value.as_object().cloned()
        .ok_or_else(|| format!("advancements {} root must be a JSON object", path.display()))?;
    Ok(Some(root))
}

/// Install only a fully encoded component-bearing snapshot. The current file
/// remains in place until rename; a failed write/backup/rename retains it.
fn install_component_file(path:&Path,bytes:&[u8],backup:Option<&Path>)->Result<(),String>{
    use std::io::Write;
    let primary_exists = regular_file_exists(path)?;
    let backup_exists = match backup {
        Some(backup) => regular_file_exists(backup)?,
        None => false,
    };
    if !primary_exists && backup_exists {
        let backup = backup.expect("backup exists only when a backup path was provided");
        return Err(format!(
            "{} is missing while backup {} exists; refusing unsafe save",
            path.display(), backup.display()
        ));
    }
    static NEXT:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(0);
    let n=NEXT.fetch_add(1,std::sync::atomic::Ordering::Relaxed);
    let file_name=path.file_name().ok_or("component file has no filename")?.to_string_lossy();
    let temp=path.with_file_name(format!(".{file_name}.{}.{n}.tmp",std::process::id()));
    let mut file=std::fs::OpenOptions::new().write(true).create_new(true).open(&temp).map_err(|e|format!("create {}: {e}",temp.display()))?;
    let result=(||{
        file.write_all(bytes).map_err(|e|format!("write {}: {e}",temp.display()))?;
        file.sync_all().map_err(|e|format!("sync {}: {e}",temp.display()))?;drop(file);
        if primary_exists {if let Some(backup)=backup{std::fs::copy(path,backup).map_err(|e|format!("backup {}: {e}",path.display()))?;}}
        std::fs::rename(&temp,path).map_err(|e|format!("install {}: {e}",path.display()))
    })();
    if result.is_err(){let _=std::fs::remove_file(&temp);} // only our create_new file
    result
}

const MAX_STAGING_TEMP_ATTEMPTS: usize = 16;
static NEXT_STAGING_TEMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn create_staging_temp_with_sequence(
    target: &Path,
    read: bool,
    sequence: &std::sync::atomic::AtomicU64,
) -> Result<(PathBuf, std::fs::File), String> {
    let file_name = target.file_name().ok_or("staging target has no filename")?.to_string_lossy();
    for _ in 0..MAX_STAGING_TEMP_ATTEMPTS {
        let n = sequence.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let temp = target.with_file_name(format!(".{file_name}.{}.{}.tmp", std::process::id(), n));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        if read { options.read(true); }
        match options.open(&temp) {
            Ok(file) => return Ok((temp, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("create {}: {error}", temp.display())),
        }
    }
    Err(format!("could not reserve a unique staging file beside {} after {MAX_STAGING_TEMP_ATTEMPTS} attempts", target.display()))
}

fn create_staging_temp(target: &Path, read: bool) -> Result<(PathBuf, std::fs::File), String> {
    create_staging_temp_with_sequence(target, read, &NEXT_STAGING_TEMP)
}

fn regular_file_exists(path: &Path) -> Result<bool, String> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => Ok(true),
        Ok(_) => Err(format!("{} exists but is not a regular file", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("inspect {}: {error}", path.display())),
    }
}

fn install_villager_snapshot_with_rename(
    path: &Path,
    bytes: &[u8],
    mut rename: impl FnMut(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), String> {
    use std::io::{Read, Write};
    let parent = path.parent().ok_or("villager path has no parent")?;
    std::fs::create_dir_all(parent).map_err(|error| format!("create {}: {error}", parent.display()))?;
    let backup = path.with_file_name(format!(
        "{}_old",
        path.file_name().ok_or("villager path has no filename")?.to_string_lossy(),
    ));
    let primary_exists = regular_file_exists(path)?;
    let backup_exists = regular_file_exists(&backup)?;
    if !primary_exists && backup_exists {
        return Err(format!(
            "{} is missing while backup {} exists; refusing unsafe save",
            path.display(), backup.display()
        ));
    }

    let (new_temp, mut new_file) = create_staging_temp(path, false)?;
    let mut backup_temp = None;
    let result = (|| {
        new_file.write_all(bytes).map_err(|error| format!("write {}: {error}", new_temp.display()))?;
        new_file.sync_all().map_err(|error| format!("sync {}: {error}", new_temp.display()))?;
        drop(new_file);

        // Keep the first previous primary as a backup. Existing backups are
        // retained instead of being overwritten with data that may be unique.
        if primary_exists && !backup_exists {
            let (temp, mut backup_file) = create_staging_temp(&backup, false)?;
            backup_temp = Some(temp.clone());
            let mut old_primary = std::fs::File::open(path)
                .map_err(|error| format!("read {} for backup: {error}", path.display()))?;
            std::io::copy(&mut old_primary, &mut backup_file)
                .map_err(|error| format!("write {}: {error}", temp.display()))?;
            backup_file.sync_all().map_err(|error| format!("sync {}: {error}", temp.display()))?;
            drop(backup_file);
            // Same-directory rename is the repository's atomic replacement
            // primitive on Unix and Windows; the destination was verified absent.
            rename(&temp, &backup).map_err(|error| format!("install {}: {error}", backup.display()))?;
        }
        rename(&new_temp, path).map_err(|error| format!("install {}: {error}", path.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&new_temp);
        if let Some(temp) = backup_temp { let _ = std::fs::remove_file(temp); }
    }
    result
}

fn encode_villager_snapshot(villagers: &[StoredVillager]) -> Result<Vec<u8>, String> {
    use std::io::Write;
    if villagers.iter().any(|villager| !villager.health.is_finite() || villager.health <= 0.0) {
        return Err("refusing to persist a villager without live health; death timers are runtime-only".into());
    }
    let root = villager_data_to_nbt(villagers);
    let raw = crate::nbt::to_bytes(&root, "");
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&raw).map_err(|error| format!("encode villagers gzip: {error}"))?;
    encoder.finish().map_err(|error| format!("finish villagers gzip: {error}"))
}

/// Install a streamed Anvil region without materializing sparse sector gaps.
/// The source remains untouched until the completely written temporary file is
/// synced and renamed into place.
fn install_region_file(path: &Path, region: &RegionFile) -> Result<(), String> {
    use std::io::Write;
    let (temp, mut file) = create_staging_temp(path, true)?;
    let result = (|| {
        if region.required_file_len() > 4 * 1024 * 1024 {
            ensure_sparse_region_file(&file).map_err(|e| format!("enable sparse region staging {}: {e}", temp.display()))?;
        }
        region.write_to_checked(&mut file).map_err(|e| format!("write region staging {}: {e}", temp.display()))?;
        file.set_len(region.required_file_len()).map_err(|e| format!("size region staging {}: {e}", temp.display()))?;
        file.sync_all().map_err(|e| format!("sync region staging {}: {e}", temp.display()))?;
        drop(file);
        std::fs::rename(&temp, path).map_err(|e| format!("install region {}: {e}", path.display()))
    })();
    if result.is_err() { let _ = std::fs::remove_file(&temp); }
    result
}

/// Install one `.mcc` sidecar via a synced same-directory staging file.
fn install_external_sidecar(path: &Path, payload: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let (temp, mut file) = create_staging_temp(path, false)?;
    let result = (|| {
        file.write_all(payload).map_err(|e| format!("write {}: {e}", temp.display()))?;
        file.sync_all().map_err(|e| format!("sync {}: {e}", temp.display()))?;
        drop(file);
        std::fs::rename(&temp, path)
            .map_err(|e| format!("install external chunk {}: {e}", path.display()))
    })();
    if result.is_err() { let _ = std::fs::remove_file(&temp); }
    result
}

#[cfg(windows)]
fn ensure_sparse_region_file(file: &std::fs::File) -> std::io::Result<()> {
    use std::{ffi::c_void, os::windows::io::AsRawHandle};
    #[link(name = "kernel32")]
    extern "system" {
        fn DeviceIoControl(
            device: *mut c_void, control_code: u32,
            input: *mut c_void, input_len: u32,
            output: *mut c_void, output_len: u32,
            bytes_returned: *mut u32, overlapped: *mut c_void,
        ) -> i32;
    }
    // CTL_CODE(FILE_DEVICE_FILE_SYSTEM, 49, METHOD_BUFFERED, FILE_SPECIAL_ACCESS)
    const FSCTL_SET_SPARSE: u32 = 0x0009_00C4;
    let mut bytes_returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(file.as_raw_handle().cast(), FSCTL_SET_SPARSE,
            std::ptr::null_mut(), 0, std::ptr::null_mut(), 0,
            &mut bytes_returned, std::ptr::null_mut())
    };
    if ok == 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
}

#[cfg(not(windows))]
fn ensure_sparse_region_file(_file: &std::fs::File) -> std::io::Result<()> {
    // Seeking past unwritten bytes creates holes on sparse-aware filesystems.
    // The filesystem may still choose to allocate blocks; high offsets are
    // therefore supported subject to the host filesystem's sparse-file behavior.
    Ok(())
}
fn validate_player_inventory(root:&Compound)->Result<(),String>{
    let Some(tag)=root.get("Inventory")else{return Ok(())};
    let Tag::List(items)=tag else{return Err("Inventory must be a list".into());};
    let mut slots=std::collections::BTreeSet::new();
    for item in items{
        let Tag::Compound(item)=item else{return Err("Inventory entry must be a compound".into());};
        let slot=match item.get("Slot"){Some(Tag::Byte(n))=>*n as u8 as usize,Some(Tag::Int(n))if *n>=0=>*n as usize,_=>return Err("unsupported inventory slot".into())};
        if slot>=crate::inventory::SLOT_COUNT||!slots.insert(slot){return Err(format!("unsupported/duplicate inventory slot {slot}"));}
        let id=item.get_string("id").ok_or("inventory item id must be a string")?;
        if crate::items::item_registry().id_of_persisted(id).is_none(){return Err(format!("unsupported inventory item {id}"));}
        match item.get("count"){None=>{},Some(Tag::Int(n))if (0..=99).contains(n)=>{},Some(Tag::Byte(n))if *n>=0=>{},_=>return Err("unsupported inventory count".into())}
    }
    Ok(())
}

impl WorldStorage {
    /// Open (or create) a world directory. A missing `level.dat` yields the
    /// pinned seed, which the caller can then write back with `save_level`.
    pub fn open(root: impl AsRef<Path>) -> Self {
        Self::open_with_seed(root, 42)
    }

    /// Open (or create) a world directory using `fresh_seed` only when no
    /// persisted `level.dat` exists. Existing worlds keep their stored seed.
    pub fn open_with_seed(root: impl AsRef<Path>, fresh_seed: i64) -> Self {
        Self::try_open_with_seed(root, fresh_seed).expect("world storage initialization")
    }

    pub fn try_open_with_seed(root: impl AsRef<Path>, fresh_seed: i64) -> Result<Self, String> {
        Self::try_open_with_seed_and_preset(
            root,
            fresh_seed,
            crate::world_gen_saved_data::WorldPreset::Normal,
        )
    }

    pub fn try_open_with_seed_and_preset(
        root: impl AsRef<Path>,
        fresh_seed: i64,
        preset: crate::world_gen_saved_data::WorldPreset,
    ) -> Result<Self, String> {
        let root = root.as_ref().to_path_buf();
        let region_root = select_overworld_region_root(&root)?;
        let stored = Self::read_level_checked(&root)?;
        let level_created = stored.is_none();
        let fallback_seed = if level_created {
            Some(fresh_seed)
        } else {
            Self::legacy_project_seed(&root)?
        };
        let path = crate::world_gen_saved_data::sidecar_path(&root);
        if level_created {
            match std::fs::symlink_metadata(&path) {
                Ok(_) => return Err(format!("{} exists without level.dat", path.display())),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
                Err(error) => return Err(format!("inspect {}: {error}", path.display())),
            }
        }
        let (world_gen, missing) = if level_created {
            (crate::world_gen_saved_data::WorldGenSavedData::fresh_with_preset(fresh_seed, preset)?, true)
        } else {
            crate::world_gen_saved_data::WorldGenSavedData::read_or_fresh(&path, fallback_seed)?
        };
        let dimension_profile = crate::worldgen_plan::WorldgenPlan::from_saved_data(&world_gen)?.profile();
        let mut level = stored.unwrap_or_else(|| LevelData {
            seed: fresh_seed,
            ..LevelData::default()
        });
        level.seed = world_gen.seed();
        if level_created && dimension_profile == crate::terrain::DimensionProfile::FLAT {
            level.shared_spawn = SharedSpawn {
                dimension: "minecraft:overworld".to_string(),
                x: 8,
                y: dimension_profile.min_y + 4,
                z: 8,
                yaw: 0.0,
                pitch: 0.0,
            };
        }
        std::fs::create_dir_all(&region_root)
            .map_err(|error| format!("create region directory: {error}"))?;
        if missing { world_gen.save(&path)?; }
        let mut storage = WorldStorage {
            component_context:Default::default(),player_load_errors:BTreeMap::new(),
            root,
            region_root,
            regions: BTreeMap::new(),
            dirty: BTreeMap::new(),
            level,
            dimension_profile,
            chunks_loaded: 0,
            chunks_saved: 0,
            flushes: 0,
            players_loaded: 0,
            players_saved: 0,
            level_created,
        };
        // Vanilla writes `level.dat` when the level is created, before the
        // first chunk is generated; pin it here so the seed on disk is the seed
        // the world is generated with (a later `save_level` rolls it to
        // `level.dat_old`).
        if level_created {
            storage.save_level()?;
        }
        Ok(storage)
    }

    // Only this project's prior synthetic WorldGenSettings layout is eligible
    // for automatic migration; native worlds with a missing sidecar fail closed.
    fn legacy_project_seed(root: &Path) -> Result<Option<i64>, String> {
        let path = root.join("level.dat");
        let bytes = std::fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let mut decoder = flate2::read::GzDecoder::new(bytes.as_slice());
        let mut plain = Vec::new();
        std::io::Read::read_to_end(&mut decoder, &mut plain).map_err(|e| format!("decompress {}: {e}", path.display()))?;
        let (_, root) = nbt::from_bytes_utf16(&plain).map_err(|e| format!("decode {}: {e:?}", path.display()))?;
        let Some(gen) = root.get_compound("Data").and_then(|data| data.get_compound("WorldGenSettings")) else { return Ok(None) };
        let is_project_layout = gen.get_bool("generate_features") == Some(true)
            && gen.get_bool("bonus_chest") == Some(false)
            && gen.get_compound("dimensions").is_some_and(|dimensions| dimensions == &Compound::new());
        Ok(if is_project_layout { gen.get_long("seed") } else { None })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn level_path(&self) -> PathBuf {
        self.root.join("level.dat")
    }

    fn region_path(&self, region: (i32, i32)) -> PathBuf {
        self.region_root.join(region_file_name(region.0, region.1))
    }

    pub fn overworld_region_root(&self) -> &Path { &self.region_root }

    fn validate_region_root(&self) -> Result<(), String> {
        let selected = select_overworld_region_root(&self.root)?;
        if selected != self.region_root {
            return Err(format!("Overworld region layout changed while world was open: {} -> {}",
                self.region_root.display(), selected.display()));
        }
        Ok(())
    }

    pub fn read_level_checked(root: &Path) -> Result<Option<LevelData>, String> {
        let path = root.join("level.dat");
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let backup = root.join("level.dat_old");
                match std::fs::symlink_metadata(&backup) {
                    Ok(_) => return Err(format!(
                        "{} is missing while backup {} exists; refusing to treat this as a new world",
                        path.display(), backup.display(),
                    )),
                    Err(backup_error) if backup_error.kind() == std::io::ErrorKind::NotFound => {
                        return Ok(None)
                    }
                    Err(backup_error) => return Err(format!(
                        "inspect backup {}: {backup_error}", backup.display(),
                    )),
                }
            }
            Err(error) => return Err(format!("read {}: {error}", path.display())),
        };
        let mut decoder = flate2::read::GzDecoder::new(bytes.as_slice());
        let mut plain = Vec::new();
        std::io::Read::read_to_end(&mut decoder, &mut plain)
            .map_err(|error| format!("decompress {}: {error}", path.display()))?;
        let (_name, nbt_root) = nbt::from_bytes_utf16(&plain)
            .map_err(|error| format!("decode NBT {}: {error:?}", path.display()))?;
        let data = nbt_root
            .get_compound("Data")
            .ok_or_else(|| format!("{} is missing the Data compound", path.display()))?;
        if data.get_int("DataVersion") != Some(chunk_nbt::DATA_VERSION_26_3) {
            return Err(format!(
                "{} has unsupported or missing DataVersion (expected {})",
                path.display(), chunk_nbt::DATA_VERSION_26_3,
            ));
        }
        let mut level = level_data_from_nbt(&nbt_root);
        let sidecar = crate::world_gen_saved_data::sidecar_path(root);
        match std::fs::symlink_metadata(&sidecar) {
            Ok(_) => level.seed = crate::world_gen_saved_data::WorldGenSavedData::read(&sidecar)?.seed(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
            Err(error) => return Err(format!("inspect {}: {error}", sidecar.display())),
        }
        Ok(Some(level))
    }

    /// Legacy lossy read facade. Production world creation must use
    /// `read_level_checked` so corrupt existing data cannot look like a fresh world.
    pub fn read_level(root: &Path) -> Option<LevelData> {
        Self::read_level_checked(root).ok().flatten()
    }

    /// Write `level.dat` (gzip) and roll the previous one to `level.dat_old`.
    pub fn save_level(&mut self) -> Result<(), String> {
        // Validate and encode before rotating the previous file so an invalid
        // shared RespawnData cannot destroy the last readable level.dat.
        let root = level_data_to_nbt(&self.level)?;
        let raw = nbt::to_bytes(&root, "");
        let path = self.level_path();
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut encoder, &raw).map_err(|e| e.to_string())?;
        let gz = encoder.finish().map_err(|e| e.to_string())?;
        if path.exists() {
            std::fs::rename(&path, self.root.join("level.dat_old"))
                .map_err(|e| format!("rotate {}: {e}", path.display()))?;
        }
        std::fs::write(&path, gz).map_err(|e| format!("write {}: {e}", path.display()))
    }

    // -----------------------------------------------------------------
    // Maps: `data/maps/last_id` and `data/maps/map_<id>.dat`
    // -----------------------------------------------------------------

    /// `LevelResource.MAP_DIR` = `<world>/data/maps`.
    pub fn maps_dir(&self) -> std::path::PathBuf {
        self.root.join("data/maps")
    }

    /// The index path, matching the native `SavedDataType` id `maps/last_id`.
    pub fn map_index_path(&self) -> std::path::PathBuf {
        self.maps_dir().join("last_id")
    }

    /// `data/maps/map_<id>.dat` for one map id.
    pub fn map_data_path(&self, id: u32) -> std::path::PathBuf {
        self.maps_dir().join(format!("map_{id}.dat"))
    }

    /// Write every map in the registry plus the `MapIndex`. Individual maps are
    /// written before the index so a partial write never loses the index.
    pub fn save_maps(&mut self, registry: &crate::maps::MapRegistry) -> Result<(), String> {
        use crate::maps::{MapData, MapIndex};
        let dir = self.maps_dir();
        std::fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
        for id in 0..=registry.last_map_id() {
            let Some(data) = registry.get(id as u32) else { continue };
            let root = data.to_nbt();
            let raw = nbt::to_bytes_checked(&root, "").map_err(|e| format!("encode map {id}: {e:?}"))?;
            let mut encoder =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            std::io::Write::write_all(&mut encoder, &raw)
                .map_err(|e| format!("compress map {id}: {e}"))?;
            let gz = encoder.finish().map_err(|e| format!("finish map {id}: {e}"))?;
            std::fs::write(self.map_data_path(id as u32), gz)
                .map_err(|e| format!("write map {id}: {e}"))?;
        }
        // A map file exists only when its id was ever allocated, so `last_id`
        // records the highest allocated id even when the map was removed.
        let index = MapIndex::from_last(registry.last_map_id());
        let root = index.to_nbt();
        let raw = nbt::to_bytes_checked(&root, "").map_err(|e| format!("encode map index: {e:?}"))?;
        let mut encoder =
            flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut encoder, &raw)
            .map_err(|e| format!("compress map index: {e}"))?;
        let gz = encoder.finish().map_err(|e| format!("finish map index: {e}"))?;
        std::fs::write(self.map_index_path(), gz)
            .map_err(|e| format!("write map index: {e}"))?;
        Ok(())
    }

    /// Read the map index and every map file it references. A missing index (or
    /// an empty registry) yields a fresh `MapIndex`, matching a new world.
    pub fn load_maps(&mut self) -> Result<crate::maps::MapRegistry, String> {
        use crate::maps::{MapData, MapIndex, MapRegistry};
        let mut registry = MapRegistry::new();
        let index_path = self.map_index_path();
        let index = match crate::clock_saved_data::read_bounded(&index_path, "map_index")? {
            Some(bytes) => {
                let mut decoder = flate2::read::GzDecoder::new(&bytes[..]);
                let mut raw = Vec::new();
                std::io::Read::read_to_end(&mut decoder, &mut raw)
                    .map_err(|e| format!("decompress map index: {e}"))?;
                let (name, root) = nbt::from_bytes(&raw)
                    .map_err(|e| format!("decode map index NBT: {e:?}"))?;
                if !name.is_empty() {
                    return Err("map index NBT root name must be empty".into());
                }
                MapIndex::from_nbt(&root)?
            }
            None => MapIndex::new(),
        };
        for id in 0..=index.last_map_id() {
            let path = self.map_data_path(id as u32);
            let Some(bytes) = crate::clock_saved_data::read_bounded(&path, "map_data")? else {
                continue;
            };
            let mut decoder = flate2::read::GzDecoder::new(&bytes[..]);
            let mut raw = Vec::new();
            std::io::Read::read_to_end(&mut decoder, &mut raw)
                .map_err(|e| format!("decompress map {id}: {e}"))?;
            let (name, root) = nbt::from_bytes(&raw)
                .map_err(|e| format!("decode map {id} NBT: {e:?}"))?;
            if !name.is_empty() {
                return Err(format!("map {id} NBT root name must be empty"));
            }
            let data = MapData::from_nbt(&root)?;
            registry.set(id as u32, data);
        }
        registry.set_index(index);
        Ok(registry)
    }

    // -----------------------------------------------------------------
    // E72: PlayerDataStorage — UUID-keyed playerdata, plus isolated legacy name helpers.
    // -----------------------------------------------------------------

    /// `LevelResource.PLAYER_DATA_DIR`.
    fn playerdata_dir(&self) -> std::path::PathBuf {
        self.root.join("playerdata")
    }

    fn player_path(&self, name: &str) -> std::path::PathBuf {
        self.playerdata_dir().join(format!("{name}.dat"))
    }

    fn player_uuid_path(&self, uuid: &[u8; 16]) -> PathBuf {
        self.playerdata_dir().join(format!("{}.dat", uuid_to_string(uuid)))
    }

    fn stats_uuid_path(&self, uuid: &[u8; 16]) -> PathBuf {
        self.root.join("stats").join(format!("{}.json", uuid_to_string(uuid)))
    }

    fn player_load_key_for_uuid(uuid: &[u8; 16]) -> String {
        format!("uuid:{}", uuid_to_string(uuid))
    }

    fn legacy_player_name_is_safe(name: &str) -> bool {
        (3..=16).contains(&name.len())
            && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    }

    fn player_load_key_for_name(name: &str) -> String {
        format!("name:{name}")
    }

    fn save_player_at(
        &mut self,
        identity: &str,
        path: PathBuf,
        rollback: PathBuf,
        player: &StoredPlayer,
    ) -> Result<(), String> {
        if let Some(error) = self.player_load_errors.get(identity) {
            return Err(format!("refuse save after failed player load {identity}: {error}"));
        }
        let dir = self.playerdata_dir();
        std::fs::create_dir_all(&dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;
        let root = player_data_to_nbt_with_context(player, self.component_context.as_ref())?;
        let raw = crate::nbt::to_bytes_checked(&root, "")
            .map_err(|e| format!("encode player NBT: {e:?}"))?;
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut encoder, &raw).map_err(|e| e.to_string())?;
        let gz = encoder.finish().map_err(|e| e.to_string())?;
        install_component_file(&path, &gz, Some(&rollback))?;
        self.players_saved += 1;
        Ok(())
    }

    /// Compatibility API for old name-keyed tools and fixtures. Live sessions
    /// use the UUID methods below; this method never participates in login.
    pub fn save_player(&mut self, name: &str, player: &StoredPlayer) -> Result<(), String> {
        if !Self::legacy_player_name_is_safe(name) {
            return Err("legacy name-keyed player storage requires a safe account filename".into());
        }
        let path = self.player_path(name);
        let rollback = self.playerdata_dir().join(format!("{name}.dat_old"));
        self.save_player_at(&Self::player_load_key_for_name(name), path, rollback, player)
    }

    /// `PlayerDataStorage#save` for a real player identity.
    pub fn save_player_uuid(
        &mut self,
        uuid: &[u8; 16],
        player: &StoredPlayer,
    ) -> Result<(), String> {
        let id = uuid_to_string(uuid);
        let path = self.player_uuid_path(uuid);
        let rollback = self.playerdata_dir().join(format!("{id}.dat_old"));
        self.save_player_at(&Self::player_load_key_for_uuid(uuid), path, rollback, player)
    }

    /// Native `PlayerList` statistics live beside, but separately from, playerdata.
    pub fn save_player_stats_uuid(
        &mut self,
        uuid: &[u8; 16],
        stats: &crate::player_stats::PlayerStats,
    ) -> Result<(), String> {
        let bytes = stats.to_json_bytes()?;
        let path = self.stats_uuid_path(uuid);
        let backup = path.with_extension("json_old");
        std::fs::create_dir_all(path.parent().ok_or("statistics path has no parent")?)
            .map_err(|error| format!("create statistics directory: {error}"))?;
        install_component_file(&path, &bytes, Some(&backup))
    }

    pub fn load_player_stats_uuid_checked(
        &self,
        uuid: &[u8; 16],
    ) -> Result<crate::player_stats::PlayerStats, String> {
        let path = self.stats_uuid_path(uuid);
        let backup = path.with_extension("json_old");
        let primary_exists = regular_file_exists(&path)?;
        let backup_exists = regular_file_exists(&backup)?;
        if !primary_exists && backup_exists {
            return Err(format!(
                "statistics primary {} is missing while backup {} exists; refusing to treat the record as new",
                path.display(), backup.display()
            ));
        }
        if !primary_exists {
            return Ok(crate::player_stats::PlayerStats::default());
        }
        let bytes = match std::fs::metadata(&path) {
            Ok(metadata) => {
                const MAX_STATS_BYTES: u64 = 16 * 1024 * 1024;
                if metadata.len() > MAX_STATS_BYTES {
                    return Err(format!("statistics file {} exceeds {MAX_STATS_BYTES} bytes", path.display()));
                }
                std::fs::read(&path).map_err(|error| format!("read statistics {}: {error}", path.display()))?
            }
            Err(error) => return Err(format!("stat metadata {}: {error}", path.display())),
        };
        crate::player_stats::PlayerStats::from_json_bytes(&bytes)
            .map_err(|error| format!("statistics {}: {error}", path.display()))
    }

    /// Test compatibility facade; production uses checked Result boundaries.
    #[cfg(test)]
    pub fn load_player(&mut self, name: &str) -> Option<StoredPlayer> {
        self.load_player_checked(name).expect("test player file")
    }

    fn load_player_at(&mut self, identity: &str, path: PathBuf) -> Result<Option<StoredPlayer>, String> {
        let result = (|| {
            let file_name = path.file_name().ok_or("player path has no filename")?.to_string_lossy();
            let backup = path.with_file_name(format!("{file_name}_old"));
            let primary_exists = regular_file_exists(&path)?;
            let backup_exists = regular_file_exists(&backup)?;
            if !primary_exists && backup_exists {
                return Err(format!(
                    "playerdata primary {} is missing while backup {} exists; refusing to treat the record as new",
                    path.display(), backup.display()
                ));
            }
            if !primary_exists {
                return Ok(None);
            }
            let raw = match std::fs::read(&path) {
                Ok(bytes) => bytes,
                Err(error) => return Err(format!("read {}: {error}", path.display())),
            };
            let decoder = flate2::read::GzDecoder::new(&raw[..]);
            let mut buf = Vec::new();
            std::io::Read::read_to_end(
                &mut std::io::Read::take(decoder, crate::nbt::DEFAULT_QUOTA + 1),
                &mut buf,
            ).map_err(|e| format!("inflate {}: {e}", path.display()))?;
            if buf.len() as u64 > crate::nbt::DEFAULT_QUOTA {
                return Err(format!("player NBT exceeds component storage bound: {}", path.display()));
            }
            let (_, root) = crate::nbt::from_bytes_utf16(&buf)
                .map_err(|e| format!("parse {}: {e:?}", path.display()))?;
            validate_player_inventory(&root)?;
            let player = player_data_from_nbt_with_context(&root, self.component_context.as_ref())?;
            for (_, stack) in player.inventory.entries() {
                crate::inventory::validate_persistent_stack(&stack)?;
            }
            self.players_loaded += 1;
            Ok(Some(player))
        })();
        match &result {
            Err(error) => { self.player_load_errors.insert(identity.into(), error.clone()); }
            Ok(_) => { self.player_load_errors.remove(identity); }
        }
        result
    }

    /// Compatibility API for old name-keyed tools and fixtures.
    pub fn load_player_checked(&mut self, name: &str) -> Result<Option<StoredPlayer>, String> {
        if !Self::legacy_player_name_is_safe(name) {
            return Err("legacy name-keyed player storage requires a safe account filename".into());
        }
        self.load_player_at(&Self::player_load_key_for_name(name), self.player_path(name))
    }

    /// Load the exact authenticated or offline-derived identity. It never
    /// probes a same-name legacy file.
    pub fn load_player_uuid_checked(
        &mut self,
        uuid: &[u8; 16],
    ) -> Result<Option<StoredPlayer>, String> {
        self.load_player_at(&Self::player_load_key_for_uuid(uuid), self.player_uuid_path(uuid))
    }

    fn advancements_path(&self, uuid: &[u8; 16]) -> PathBuf {
        self.root
            .join("advancements")
            .join(format!("{}.json", uuid_to_string(uuid)))
    }

    /// `PlayerAdvancements.save`: UUID-keyed JSON with the vanilla
    /// AdvancementProgress `{criteria, done}` codec.
    pub fn save_recipe_advancement_progress(
        &self,
        uuid: &[u8; 16],
        progress: &BTreeMap<String, i64>,
    ) -> Result<(), String> {
        let dir = self.root.join("advancements");
        std::fs::create_dir_all(&dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;
        let path = self.advancements_path(uuid);
        let backup = path.with_extension("json_old");
        let mut root = read_advancement_root(&path)?.unwrap_or_default();
        for (advancement, obtained_at_ms) in progress {
            let obtained = format_advancement_timestamp(*obtained_at_ms)
                .ok_or_else(|| format!("invalid advancement timestamp {obtained_at_ms}"))?;
            let value = root.entry(advancement.clone())
                .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
            let value = value.as_object_mut().ok_or_else(|| format!(
                "advancement {advancement} in {} must be a JSON object",
                path.display()
            ))?;
            let criteria = value.entry("criteria".to_string())
                .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
            let criteria = criteria.as_object_mut().ok_or_else(|| format!(
                "advancement {advancement} criteria in {} must be a JSON object",
                path.display()
            ))?;
            criteria.insert("has_the_recipe".to_string(), serde_json::Value::String(obtained));
            value.insert("done".to_string(), serde_json::Value::Bool(true));
        }
        let bytes = serde_json::to_vec_pretty(&serde_json::Value::Object(root))
            .map_err(|e| format!("encode player advancements: {e}"))?;
        install_component_file(&path, &bytes, Some(&backup))
    }

    /// Read completed recipe-unlock criteria from the vanilla UUID file.
    pub fn load_recipe_advancement_progress_checked(
        &self,
        uuid: &[u8; 16],
    ) -> Result<BTreeMap<String, i64>, String> {
        let path = self.advancements_path(uuid);
        let Some(root) = read_advancement_root(&path)? else { return Ok(BTreeMap::new()) };
        let mut progress = BTreeMap::new();
        for (advancement, value) in &root {
            let Some(criteria) = value.get("criteria").and_then(serde_json::Value::as_object) else {
                continue;
            };
            let Some(timestamp) = criteria.get("has_the_recipe") else { continue };
            let timestamp = timestamp.as_str().ok_or_else(|| format!(
                "advancement {advancement} has invalid has_the_recipe in {}",
                path.display()
            ))?;
            let timestamp = parse_advancement_timestamp(timestamp).ok_or_else(|| format!(
                "advancement {advancement} has invalid recipe timestamp in {}",
                path.display()
            ))?;
            progress.insert(advancement.clone(), timestamp);
        }
        Ok(progress)
    }

    /// Compatibility wrapper for older callers; live session paths must use
    /// `load_recipe_advancement_progress_checked` and propagate errors.
    pub fn load_recipe_advancement_progress(&self, uuid: &[u8; 16]) -> BTreeMap<String, i64> {
        self.load_recipe_advancement_progress_checked(uuid).unwrap_or_default()
    }

    /// Probe diagnostic: `(loaded, saved)` player files.
    pub fn player_file_counts(&self) -> (u64, u64) {
        (self.players_loaded, self.players_saved)
    }

    /// E135: write `<world>/villagers.dat` (gzipped NBT, same safe-save
    /// pattern as `playerdata`).
    pub fn save_villagers(&mut self, villagers: &[StoredVillager]) -> Result<(), String> {
        let gz = encode_villager_snapshot(villagers)?;
        let path = self.root().join("villagers.dat");
        install_villager_snapshot_with_rename(&path, &gz, |from, to| std::fs::rename(from, to))
    }

    /// E135: read the sidecar written by [`save_villagers`]; a missing or
    /// corrupt file yields an empty list (fresh world).
    pub fn load_villagers(root: &Path) -> Vec<StoredVillager> {
        let Ok(raw) = std::fs::read(root.join("villagers.dat")) else {
            return Vec::new();
        };
        let mut decoder = flate2::read::GzDecoder::new(&raw[..]);
        let mut buf = Vec::new();
        if std::io::Read::read_to_end(&mut decoder, &mut buf).is_err() {
            return Vec::new();
        }
        let Ok((_name, root)) = crate::nbt::from_bytes_utf16(&buf) else {
            return Vec::new();
        };
        villager_data_from_nbt(&root)
    }

    /// Strict production loader for the villager sidecar. Unlike the legacy
    /// tolerant decoder above, an existing malformed record or a zero-health
    /// villager is an error: the runtime has no persisted death timer, so
    /// accepting it would silently resurrect a dead entity on cold reopen.
    pub fn load_villagers_checked(root: &Path) -> Result<Vec<StoredVillager>, String> {
        let path = root.join("villagers.dat");
        let raw = match std::fs::read(&path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let backup = root.join("villagers.dat_old");
                match std::fs::symlink_metadata(&backup) {
                    Ok(_) => return Err(format!(
                        "{} is missing while backup {} exists; refusing to replace or ignore saved villagers",
                        path.display(), backup.display()
                    )),
                    Err(backup_error) if backup_error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
                    Err(backup_error) => return Err(format!("inspect {}: {backup_error}", backup.display())),
                }
            }
            Err(error) => return Err(format!("read {}: {error}", path.display())),
        };
        let mut decoder = flate2::read::GzDecoder::new(&raw[..]);
        let mut buf = Vec::new();
        std::io::Read::read_to_end(&mut decoder, &mut buf)
            .map_err(|error| format!("decode {} gzip: {error}", path.display()))?;
        let (_name, root) = crate::nbt::from_bytes_utf16(&buf)
            .map_err(|error| format!("decode {} NBT: {error:?}", path.display()))?;
        let Some(Tag::List(list)) = root.get("Villagers") else {
            return Err(format!("{} is missing Villagers list", path.display()));
        };
        let mut villagers = Vec::with_capacity(list.len());
        for (index, tag) in list.iter().enumerate() {
            let Tag::Compound(compound) = tag else {
                return Err(format!("{} Villagers[{index}] is not a compound", path.display()));
            };
            let context = format!("{} Villagers[{index}]", path.display());
            validate_villager_identity(compound, &context)?;
            validate_villager_age_and_xp(compound, &context)?;
            validate_villager_offers(compound, &context)?;
            let Some(villager) = villager_from_nbt(compound) else {
                return Err(format!("{} Villagers[{index}] is malformed", path.display()));
            };
            let Some(Tag::Float(health)) = compound.get("Health") else {
                return Err(format!("{} Villagers[{index}] has invalid Health", path.display()));
            };
            if !health.is_finite() || *health <= 0.0 {
                return Err(format!(
                    "{} Villagers[{index}] has non-live Health {health}; refusing unsafe cold reopen",
                    path.display()
                ));
            }
            villagers.push(villager);
        }
        Ok(villagers)
    }

    /// Load and validate a whole region before exposing any slot, including an
    /// empty one. A legacy 16x16-folded header or a damaged record therefore
    /// cannot be mistaken for a cold chunk and regenerated over.
    fn load_region_checked(&self, region: (i32, i32)) -> Result<RegionFile, String> {
        self.validate_region_root()?;
        load_region_checked_at(&self.region_root, region, self.level.seed as u64, self.dimension_profile)
    }

    fn region_mut(&mut self, region: (i32, i32)) -> Result<&mut RegionFile, String> {
        if !self.regions.contains_key(&region) {
            let rf = self.load_region_checked(region)?;
            self.regions.insert(region, rf);
        }
        self.regions.get_mut(&region)
            .ok_or_else(|| format!("region {region:?} was not cached after validation"))
    }

    /// Stored chunk plus its storage mode, or `None` only when its validated
    /// region has no record.
    pub fn load_chunk_checked_with_source(
        &mut self,
        chunk_x: i32,
        chunk_z: i32,
    ) -> Result<Option<(WorldChunk, bool)>, String> {
        self.validate_region_root()?;
        let region = region_of(chunk_x, chunk_z);
        let slot = chunk_slot(chunk_x, chunk_z);
        let path = self.region_path(region);
        let rf = self.region_mut(region)?;
        let external = rf.has_external_chunk(slot).map_err(|error| {
            format!("inspect chunk ({chunk_x},{chunk_z}) in {}: {error}", path.display())
        })?;
        let Some((_version, raw)) = rf.read_chunk_checked(slot).map_err(|error| {
            format!("read chunk ({chunk_x},{chunk_z}) in {}: {error}", path.display())
        })? else { return Ok(None) };
        let compound = chunk_nbt::chunk_from_bytes(&raw)
            .map_err(|error| format!("decode chunk NBT ({chunk_x},{chunk_z}): {error:?}"))?;
        let chunk = if self.region_root == DimensionKey::Overworld.region_root(&self.root) {
            WorldChunk::from_full_chunk_nbt_native_with_profile(&compound, self.level.seed as u64, self.dimension_profile)
        } else { WorldChunk::from_full_chunk_nbt_with_profile(&compound, self.level.seed as u64, self.dimension_profile) }
            .map_err(|error| format!("decode chunk ({chunk_x},{chunk_z}): {error}"))?;
        self.chunks_loaded += 1;
        Ok(Some((chunk, external)))
    }

    pub fn load_chunk_checked(&mut self, chunk_x: i32, chunk_z: i32) -> Result<Option<WorldChunk>, String> {
        self.load_chunk_checked_with_source(chunk_x, chunk_z)
            .map(|loaded| loaded.map(|(chunk, _external)| chunk))
    }

    /// Compatibility facade for existing tests/callers. Production loading
    /// must use `load_chunk_checked` so storage failures remain distinguishable.
    #[cfg(test)]
    pub fn load_chunk(&mut self, chunk_x: i32, chunk_z: i32) -> Option<WorldChunk> {
        self.load_chunk_checked(chunk_x, chunk_z).expect("checked test chunk load")
    }

    /// Serialize and place a chunk into its region image (no disk write yet).
    pub fn save_chunk(&mut self, chunk: &WorldChunk) -> Result<(), String> {
        self.validate_region_root()?;
        let region = region_of(chunk.x, chunk.z);
        let slot = chunk_slot(chunk.x, chunk.z);
        let mut nbt = chunk.try_to_full_chunk_nbt()?;
        if self.region_root == DimensionKey::Overworld.region_root(&self.root) {
            nbt.put_string("Status", "minecraft:full");
            nbt.put_int("yPos", self.dimension_profile.min_y / 16);
        }
        let raw = chunk_nbt::chunk_bytes(&nbt);
        let file = self.region_mut(region)?;
        file.write_chunk(slot, &raw)?;
        self.dirty.insert(region, ());
        self.chunks_saved += 1;
        Ok(())
    }

    /// Write every dirty region image to disk.
    pub fn flush(&mut self) -> Result<(), String> {
        self.validate_region_root()?;
        flush_region_images(&self.region_root, &mut self.regions, &mut self.dirty)?;
        self.flushes += 1;
        Ok(())
    }

    /// Bytes currently held on disk for a region (probe/diagnostic helper).
    pub fn region_file_exists(&self, chunk_x: i32, chunk_z: i32) -> bool {
        self.region_path(region_of(chunk_x, chunk_z)).exists()
    }

    /// E105: per-position **state overrides** live outside the block-id section
    /// data (`wall_torch[facing=east]`, stairs with a `half`, …), so they get
    /// their own sidecar file next to `level.dat`.
    ///
    /// Format: `u32 count` followed by `count × (i32 x, i32 y, i32 z, u32 state)`,
    /// all little-endian.
    pub fn save_state_overrides(
        &self,
        entries: &[(i32, i32, i32, u32)],
    ) -> Result<(), String> {
        let path = self.root().join("state_overrides.bin");
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let mut bytes = Vec::with_capacity(4 + entries.len() * 16);
        bytes.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for (x, y, z, state) in entries {
            bytes.extend_from_slice(&x.to_le_bytes());
            bytes.extend_from_slice(&y.to_le_bytes());
            bytes.extend_from_slice(&z.to_le_bytes());
            bytes.extend_from_slice(&state.to_le_bytes());
        }
        std::fs::write(&path, bytes).map_err(|e| format!("write {}: {e}", path.display()))
    }

    /// E105: read the sidecar written by [`save_state_overrides`].
    /// A missing or truncated file yields an empty list (fresh world).
    pub fn load_state_overrides(root: &Path) -> Vec<(i32, i32, i32, u32)> {
        let path = root.join("state_overrides.bin");
        let Ok(bytes) = std::fs::read(&path) else {
            return Vec::new();
        };
        if bytes.len() < 4 {
            return Vec::new();
        }
        let count = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
        let mut out = Vec::with_capacity(count);
        let mut off = 4;
        for _ in 0..count {
            if off + 16 > bytes.len() {
                break;
            }
            let x = i32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
            let y = i32::from_le_bytes(bytes[off + 4..off + 8].try_into().unwrap());
            let z = i32::from_le_bytes(bytes[off + 8..off + 12].try_into().unwrap());
            let state = u32::from_le_bytes(bytes[off + 12..off + 16].try_into().unwrap());
            out.push((x, y, z, state));
            off += 16;
        }
        out
    }

    /// R04.2c: persist every furnace block entity with the vanilla NBT field
    /// names (`lit_time_remaining`, `cooking_time_spent`, `Items`, …). Kept in
    /// a sidecar next to `level.dat` like `state_overrides.bin`; R22d will
    /// merge these into the Anvil chunk `block_entities` list.
    pub fn save_furnaces(
        &self,
        entries: &[(crate::furnace::FurnaceKey, crate::furnace::FurnaceRuntime)],
    ) -> Result<(), String> {
        let root = crate::furnace::furnaces_to_nbt_with_context(entries,self.component_context.as_ref())?;
        let raw = nbt::to_bytes_checked(&root, "").map_err(|e|format!("encode furnace NBT: {e:?}"))?;
        let path = self.root().join("furnaces.nbt");
        install_component_file(&path,&raw,Some(&self.root().join("furnaces.nbt_old")))
    }

    /// Checked sidecar loading: only a missing file means an empty furnace set.
    #[cfg(test)]
    pub fn load_furnaces(root:&Path)->Vec<(crate::furnace::FurnaceKey,crate::furnace::FurnaceRuntime)>{Self::load_furnaces_checked(root,&component_core::registry_context::RegistryContext::default()).expect("test furnace file")}
    pub fn load_furnaces_checked(root:&Path,context:&impl component_core::persistent::RegistryIds)->Result<Vec<(crate::furnace::FurnaceKey,crate::furnace::FurnaceRuntime)>,String>{
        let path=root.join("furnaces.nbt");
        let bytes=match std::fs::read(&path){Ok(bytes)=>bytes,Err(error)if error.kind()==std::io::ErrorKind::NotFound=>return Ok(Vec::new()),Err(error)=>return Err(format!("read {}: {error}",path.display()))};
        let(_,root)=nbt::from_bytes_utf16(&bytes).map_err(|e|format!("parse {}: {e:?}",path.display()))?;
        crate::furnace::furnaces_from_nbt_with_context(&root,context)
    }

    pub fn save_brewing_stands(
        &self,
        entries: &[(crate::brewing::BrewingStandKey, crate::brewing::BrewingStandRuntime)],
    ) -> Result<(), String> {
        let root = crate::brewing::brewing_to_nbt_with_context(entries, self.component_context.as_ref())?;
        let raw = nbt::to_bytes_checked(&root, "")
            .map_err(|error| format!("encode brewing stand NBT: {error:?}"))?;
        let path = self.root().join("brewing_stands.nbt");
        install_component_file(&path, &raw, Some(&self.root().join("brewing_stands.nbt_old")))
    }

    pub fn load_brewing_stands_checked(
        root: &Path,
        context: &impl component_core::persistent::RegistryIds,
    ) -> Result<Vec<(crate::brewing::BrewingStandKey, crate::brewing::BrewingStandRuntime)>, String> {
        let path = root.join("brewing_stands.nbt");
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(format!("read {}: {error}", path.display())),
        };
        let (_, root) = nbt::from_bytes_utf16(&bytes)
            .map_err(|error| format!("parse {}: {error:?}", path.display()))?;
        crate::brewing::brewing_from_nbt_with_context(&root, context)
    }

    pub fn save_ender_pearls(&self, entities: &[crate::projectile::ThrownPearl]) -> Result<(), String> {
        if entities.len()>100_000 || entities.iter().any(|entity| !entity.validate()) { return Err("invalid ender pearls".into()); }
        let data=serde_json::to_vec(entities).map_err(|error| format!("encode ender pearls: {error}"))?;
        install_component_file(&self.root().join("ender_pearls.json"), &data, Some(&self.root().join("ender_pearls.json_old")))
    }
    pub fn load_ender_pearls(root: &Path) -> Result<Vec<crate::projectile::ThrownPearl>,String> {
        let path=root.join("ender_pearls.json");
        let bytes=match std::fs::read(&path) { Ok(bytes)=>bytes, Err(error) if error.kind()==std::io::ErrorKind::NotFound=>return Ok(Vec::new()),
            Err(error)=>return Err(format!("read {}: {error}",path.display())) };
        if bytes.len()>16*1024*1024 { return Err("ender pearl sidecar is too large".into()); }
        let entities:Vec<crate::projectile::ThrownPearl>=serde_json::from_slice(&bytes).map_err(|error|format!("parse {}: {error}",path.display()))?;
        if entities.len()>100_000 || entities.iter().any(|entity| !entity.validate()) { return Err("invalid ender pearl sidecar".into()); }
        Ok(entities)
    }

    pub fn save_end_crystals(&self, entities: &[crate::end_crystal::EndCrystal]) -> Result<(), String> {
        if entities.len() > 100_000 || entities.iter().any(|entity| !entity.validate()) { return Err("invalid end crystals".into()); }
        let data = serde_json::to_vec(entities).map_err(|error| format!("encode end crystals: {error}"))?;
        install_component_file(&self.root().join("end_crystals.json"), &data, Some(&self.root().join("end_crystals.json_old")))
    }
    pub fn load_end_crystals(root: &Path) -> Result<Vec<crate::end_crystal::EndCrystal>, String> {
        let path = root.join("end_crystals.json");
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes, Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(format!("read {}: {error}", path.display())),
        };
        if bytes.len() > 16 * 1024 * 1024 { return Err("end crystal sidecar is too large".into()); }
        let entities: Vec<crate::end_crystal::EndCrystal> = serde_json::from_slice(&bytes)
            .map_err(|error| format!("parse {}: {error}", path.display()))?;
        if entities.len() > 100_000 || entities.iter().any(|entity| !entity.validate()) { return Err("invalid end crystal sidecar".into()); }
        Ok(entities)
    }

    pub fn save_primed_tnt(&self, entities: &[crate::primed_tnt::PrimedTnt]) -> Result<(), String> {
        if entities.iter().any(|entity| !entity.validate()) {
            return Err("refusing to save invalid primed TNT".into());
        }
        let data = serde_json::to_vec(entities).map_err(|error| format!("encode primed TNT: {error}"))?;
        install_component_file(&self.root().join("primed_tnt.json"), &data,
            Some(&self.root().join("primed_tnt.json_old")))
    }

    pub fn load_primed_tnt(root: &Path) -> Result<Vec<crate::primed_tnt::PrimedTnt>, String> {
        let path = root.join("primed_tnt.json");
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(format!("read {}: {error}", path.display())),
        };
        if bytes.len() > 16 * 1024 * 1024 { return Err("primed TNT sidecar is too large".into()); }
        let entities: Vec<crate::primed_tnt::PrimedTnt> = serde_json::from_slice(&bytes)
            .map_err(|error| format!("parse {}: {error}", path.display()))?;
        if entities.len() > 100_000 || entities.iter().any(|entity| !entity.validate()) {
            return Err("invalid primed TNT sidecar".into());
        }
        Ok(entities)
    }

    /// Persist the live experience-orb slice using vanilla entity field names.
    /// R22d will move these entities into the world entity region files.
    pub fn save_experience_orbs(
        &self,
        orbs: &[crate::xp_orb::ExperienceOrb],
    ) -> Result<(), String> {
        let root = crate::xp_orb::experience_orbs_to_nbt(orbs);
        let raw = nbt::to_bytes(&root, "");
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut encoder, &raw).map_err(|e| e.to_string())?;
        let gz = encoder.finish().map_err(|e| e.to_string())?;
        let path = self.root().join("experience_orbs.dat");
        let temp = self.root().join("experience_orbs.dat_new");
        let backup = self.root().join("experience_orbs.dat_old");
        std::fs::write(&temp, gz).map_err(|e| format!("write {}: {e}", temp.display()))?;
        let had_previous = path.exists();
        if had_previous {
            if backup.exists() {
                std::fs::remove_file(&backup)
                    .map_err(|e| format!("remove {}: {e}", backup.display()))?;
            }
            if let Err(e) = std::fs::rename(&path, &backup) {
                let _ = std::fs::remove_file(&temp);
                return Err(format!("rotate {} to {}: {e}", path.display(), backup.display()));
            }
        }
        if let Err(e) = std::fs::rename(&temp, &path) {
            if had_previous {
                let _ = std::fs::rename(&backup, &path);
            }
            let _ = std::fs::remove_file(&temp);
            return Err(format!("install {}: {e}", path.display()));
        }
        Ok(())
    }

    /// Persist item entities with native ItemEntity field names and ItemStack codecs.
    pub fn save_dropped_items(&self, items: &[crate::inventory::DroppedItem]) -> Result<(), String> {
        let mut entries = Vec::with_capacity(items.len());
        for item in items {
            entries.push(Tag::Compound(item.to_nbt_with_context(self.component_context.as_ref())?));
        }
        let mut root = Compound::new();
        root.put_list("items", entries);
        let raw = nbt::to_bytes_checked(&root, "")
            .map_err(|error| format!("encode dropped item NBT: {error:?}"))?;
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut encoder, &raw).map_err(|error| error.to_string())?;
        let gz = encoder.finish().map_err(|error| error.to_string())?;
        install_component_file(
            &self.root().join("dropped_items.dat"),
            &gz,
            Some(&self.root().join("dropped_items.dat_old")),
        )
    }

    pub fn load_dropped_items_checked(
        root: &Path,
        context: &impl component_core::persistent::RegistryIds,
    ) -> Result<Vec<crate::inventory::PersistedDroppedItem>, String> {
        let path = root.join("dropped_items.dat");
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(format!("read {}: {error}", path.display())),
        };
        if bytes.len() > 16 * 1024 * 1024 {
            return Err(format!("dropped item sidecar is too large: {}", path.display()));
        }
        let mut decoder = std::io::Read::take(
            flate2::read::GzDecoder::new(&bytes[..]),
            64 * 1024 * 1024 + 1,
        );
        let mut raw = Vec::new();
        std::io::Read::read_to_end(&mut decoder, &mut raw)
            .map_err(|error| format!("decompress {}: {error}", path.display()))?;
        if raw.len() > 64 * 1024 * 1024 {
            return Err(format!("dropped item NBT is too large: {}", path.display()));
        }
        let (_, root) = nbt::from_bytes_utf16(&raw)
            .map_err(|error| format!("parse {}: {error:?}", path.display()))?;
        let entries = root.get_list("items").ok_or("dropped item sidecar is missing items")?;
        entries.iter().enumerate().map(|(index, entry)| {
            let Tag::Compound(entry) = entry else {
                return Err(format!("dropped item entry {index} must be a compound"));
            };
            crate::inventory::PersistedDroppedItem::from_nbt(entry, context)
        }).collect()
    }

/// Persist armor stands with the native entity fields this runtime owns
    /// (`id`, `Pos`, `Rotation`) plus `ArmorStand.saveAdditional`'s flags,
    /// disabled slots, `Pose` and `Equipment` compounds.
    pub fn save_armor_stands(
        &self,
        stands: &[crate::armor_stand::ArmorStand],
    ) -> Result<(), String> {
        let mut entries = Vec::with_capacity(stands.len());
        for stand in stands {
            entries.push(Tag::Compound(stand.to_nbt(self.component_context.as_ref())?));
        }
        let mut root = Compound::new();
        root.put_list("entities", entries);
        let raw = nbt::to_bytes_checked(&root, "")
            .map_err(|error| format!("encode armor stand NBT: {error:?}"))?;
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut encoder, &raw).map_err(|error| error.to_string())?;
        let gz = encoder.finish().map_err(|error| error.to_string())?;
        install_component_file(
            &self.root().join("armor_stands.dat"),
            &gz,
            Some(&self.root().join("armor_stands.dat_old")),
        )
    }

    /// Load the armor-stand sidecar. A missing file means no stands; runtime
    /// ids are assigned by the caller.
    pub fn load_armor_stands(
        root: &Path,
        context: &impl component_core::persistent::RegistryIds,
    ) -> Result<Vec<crate::armor_stand::ArmorStand>, String> {
        let path = root.join("armor_stands.dat");
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(format!("read {}: {error}", path.display())),
        };
        if bytes.len() > 16 * 1024 * 1024 {
            return Err(format!("armor stand sidecar is too large: {}", path.display()));
        }
        let mut decoder = std::io::Read::take(
            flate2::read::GzDecoder::new(&bytes[..]),
            64 * 1024 * 1024 + 1,
        );
        let mut raw = Vec::new();
        std::io::Read::read_to_end(&mut decoder, &mut raw)
            .map_err(|error| format!("decompress {}: {error}", path.display()))?;
        if raw.len() > 64 * 1024 * 1024 {
            return Err(format!("armor stand NBT is too large: {}", path.display()));
        }
        let (_, root) = nbt::from_bytes_utf16(&raw)
            .map_err(|error| format!("parse {}: {error:?}", path.display()))?;
        let entries = root
            .get_list("entities")
            .ok_or("armor stand sidecar is missing entities")?;
        entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let Tag::Compound(entry) = entry else {
                    return Err(format!("armor stand entry {index} must be a compound"));
                };
                crate::armor_stand::ArmorStand::from_nbt(entry, context)
            })
            .collect()
    }

    /// Persist display entities with the native entity fields this runtime owns
    /// (`id`, `Pos`, `Rotation`) plus `Display.addAdditionalSaveData`'s
    /// transformation, billboard, timers, view/shadow/dimension fields and the
    /// per-subtype compounds.
    pub fn save_displays(
        &self,
        displays: &[crate::display::DisplayEntity],
    ) -> Result<(), String> {
        let mut entries = Vec::with_capacity(displays.len());
        for display in displays {
            entries.push(Tag::Compound(display.to_nbt(self.component_context.as_ref())?));
        }
        let mut root = Compound::new();
        root.put_list("entities", entries);
        let raw = nbt::to_bytes_checked(&root, "")
            .map_err(|error| format!("encode display entity NBT: {error:?}"))?;
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut encoder, &raw).map_err(|error| error.to_string())?;
        let gz = encoder.finish().map_err(|error| error.to_string())?;
        install_component_file(
            &self.root().join("displays.dat"),
            &gz,
            Some(&self.root().join("displays.dat_old")),
        )
    }

    /// Load the display-entity sidecar. A missing file means no entities;
    /// runtime ids are assigned by the caller.
    pub fn load_displays(
        root: &Path,
        context: &impl component_core::persistent::RegistryIds,
    ) -> Result<Vec<crate::display::DisplayEntity>, String> {
        let path = root.join("displays.dat");
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(format!("read {}: {error}", path.display())),
        };
        if bytes.len() > 16 * 1024 * 1024 {
            return Err(format!("display entity sidecar is too large: {}", path.display()));
        }
        let mut decoder = std::io::Read::take(
            flate2::read::GzDecoder::new(&bytes[..]),
            64 * 1024 * 1024 + 1,
        );
        let mut raw = Vec::new();
        std::io::Read::read_to_end(&mut decoder, &mut raw)
            .map_err(|error| format!("decompress {}: {error}", path.display()))?;
        if raw.len() > 64 * 1024 * 1024 {
            return Err(format!("display entity NBT is too large: {}", path.display()));
        }
        let (_, root) = nbt::from_bytes_utf16(&raw)
            .map_err(|error| format!("parse {}: {error:?}", path.display()))?;
        let entries = root
            .get_list("entities")
            .ok_or("display entity sidecar is missing entities")?;
        entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let Tag::Compound(entry) = entry else {
                    return Err(format!("display entity entry {index} must be a compound"));
                };
                crate::display::DisplayEntity::from_nbt(entry, context)
            })
            .collect()
    }

    /// Persist `Interaction` hitbox entities.
    pub fn save_interactions(
        &self,
        interactions: &[crate::display::Interaction],
    ) -> Result<(), String> {
        let mut entries = Vec::with_capacity(interactions.len());
        for interaction in interactions {
            entries.push(Tag::Compound(interaction.to_nbt()?));
        }
        let mut root = Compound::new();
        root.put_list("entities", entries);
        let raw = nbt::to_bytes_checked(&root, "")
            .map_err(|error| format!("encode interaction entity NBT: {error:?}"))?;
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut encoder, &raw).map_err(|error| error.to_string())?;
        let gz = encoder.finish().map_err(|error| error.to_string())?;
        install_component_file(
            &self.root().join("interactions.dat"),
            &gz,
            Some(&self.root().join("interactions.dat_old")),
        )
    }

    /// Load the interaction-entity sidecar. A missing file means no entities.
    pub fn load_interactions(root: &Path) -> Result<Vec<crate::display::Interaction>, String> {
        let path = root.join("interactions.dat");
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(format!("read {}: {error}", path.display())),
        };
        if bytes.len() > 16 * 1024 * 1024 {
            return Err(format!("interaction entity sidecar is too large: {}", path.display()));
        }
        let mut decoder = std::io::Read::take(
            flate2::read::GzDecoder::new(&bytes[..]),
            64 * 1024 * 1024 + 1,
        );
        let mut raw = Vec::new();
        std::io::Read::read_to_end(&mut decoder, &mut raw)
            .map_err(|error| format!("decompress {}: {error}", path.display()))?;
        if raw.len() > 64 * 1024 * 1024 {
            return Err(format!("interaction entity NBT is too large: {}", path.display()));
        }
        let (_, root) = nbt::from_bytes_utf16(&raw)
            .map_err(|error| format!("parse {}: {error:?}", path.display()))?;
        let entries = root
            .get_list("entities")
            .ok_or("interaction entity sidecar is missing entities")?;
        entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let Tag::Compound(entry) = entry else {
                    return Err(format!("interaction entity entry {index} must be a compound"));
                };
                crate::display::Interaction::from_nbt(entry)
            })
            .collect()
    }

    /// Read the project-owned orb sidecar without discarding unreadable dimensions.
    pub fn load_experience_orbs_checked(root: &Path) -> Result<Vec<crate::xp_orb::PersistedExperienceOrb>, String> {
        let path=root.join("experience_orbs.dat");
        let raw=match std::fs::read(&path) {
            Ok(raw)=>raw,
            Err(error) if error.kind()==std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error)=>return Err(format!("read {}: {error}",path.display())),
        };
        if raw.len()>16*1024*1024 { return Err("experience orb sidecar is too large".into()); }
        let mut decoder=std::io::Read::take(flate2::read::GzDecoder::new(&raw[..]),64*1024*1024+1);
        let mut buf=Vec::new();
        std::io::Read::read_to_end(&mut decoder,&mut buf).map_err(|error| format!("decompress {}: {error}",path.display()))?;
        if buf.len()>64*1024*1024 { return Err("experience orb NBT is too large".into()); }
        let (_,root)=nbt::from_bytes_utf16(&buf).map_err(|error| format!("parse {}: {error:?}",path.display()))?;
        crate::xp_orb::experience_orbs_from_nbt_checked(&root)
    }

    pub fn load_experience_orbs(root: &Path) -> Vec<crate::xp_orb::PersistedExperienceOrb> {
        Self::load_experience_orbs_checked(root).unwrap_or_default()
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worldgen::{generate_chunk, WorldSection, AIR, HEIGHT, MIN_Y};

    #[test]
    fn invalid_ender_pearl_sidecar_is_rejected_without_overwrite() {
        let dir=temp_dir("invalid_ender_pearl"); std::fs::create_dir_all(&dir).unwrap();
        let path=dir.join("ender_pearls.json"); let bytes=b"[{invalid json}]";
        std::fs::write(&path,bytes).unwrap();
        assert!(WorldStorage::load_ender_pearls(&dir).is_err());
        assert_eq!(std::fs::read(&path).unwrap(),bytes);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn invalid_end_crystal_sidecar_is_rejected_without_overwrite() {
        let dir = temp_dir("invalid_end_crystal");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("end_crystals.json");
        let bytes = b"[{invalid json}]";
        std::fs::write(&path, bytes).unwrap();
        assert!(WorldStorage::load_end_crystals(&dir).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn invalid_primed_tnt_sidecar_is_rejected_without_overwrite() {
        let dir = temp_dir("invalid_primed_tnt");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("primed_tnt.json");
        let corrupt = b"[{\"pos\":[0,64,0],\"velocity\":[0,0,0],\"fuse\":-2}]";
        std::fs::write(&path, corrupt).unwrap();
        assert!(WorldStorage::load_primed_tnt(&dir).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), corrupt);
        remove_test_dir_safely(&dir);
    }

    fn bytes_from_hex(hex: &str) -> Vec<u8> {
        assert_eq!(hex.len() % 2, 0);
        hex.as_bytes()
            .chunks_exact(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }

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

    fn remove_test_dir_safely(path: &Path) {
        let canonical_temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let canonical_path = std::fs::canonicalize(path).unwrap();
        assert_ne!(canonical_path, canonical_temp);
        assert!(canonical_path.starts_with(&canonical_temp));
        std::fs::remove_dir_all(canonical_path).unwrap();
    }

    #[test]
    fn overworld_region_layout_selects_native_or_preserves_legacy_and_rejects_conflicts() {
        for legacy in [false, true] {
            let dir = temp_dir(if legacy { "layout_legacy" } else { "layout_native" });
            if legacy { std::fs::create_dir_all(region_dir(&dir)).unwrap(); }
            let expected = if legacy { region_dir(&dir) } else { DimensionKey::Overworld.region_root(&dir) };
            let other = if legacy { DimensionKey::Overworld.region_root(&dir) } else { region_dir(&dir) };
            let chunk = generate_chunk(0, 0, 42);
            {
                let mut storage = WorldStorage::open(&dir);
                assert_eq!(storage.overworld_region_root(), expected);
                storage.save_chunk(&chunk).unwrap();
                storage.flush().unwrap();
            }
            let region = expected.join("r.0.0.mca");
            let before = std::fs::read(&region).unwrap();
            {
                let mut storage = WorldStorage::open(&dir);
                assert_eq!(storage.overworld_region_root(), expected);
                assert_eq!(storage.load_chunk_checked(0, 0).unwrap().unwrap().level_chunk_payload(), chunk.level_chunk_payload());
                std::fs::create_dir_all(&other).unwrap();
                std::fs::write(other.join("other-region-marker"), b"preserve").unwrap();
                assert!(storage.save_chunk(&chunk).is_err(), "layout conflict while open must reject writes");
                assert!(storage.flush().is_err());
            }
            assert!(WorldStorage::try_open_with_seed(&dir, 42).is_err());
            assert_eq!(std::fs::read(&region).unwrap(), before);
            assert_eq!(std::fs::read(other.join("other-region-marker")).unwrap(), b"preserve");
            remove_test_dir_safely(&dir);
        }
    }

    fn external_test_payload(x: i32, z: i32) -> Vec<u8> {
        let chunk = external_sized_world_chunk(x, z, 0x91E1_0DA5);
        chunk_nbt::chunk_bytes(&chunk.to_full_chunk_nbt())
    }

    fn nether_marker_chunk(x: i32, z: i32, seed: u64, marker: u32) -> WorldChunk {
        let mut sections: Vec<WorldSection> = (0..16)
            .map(|section_y| WorldSection::empty(section_y as i8))
            .collect();
        sections[6].set(1, 4, 2, marker); // world y=100
        let heightmaps = crate::worldgen::compute_heightmaps_for_min_y(
            &sections, 0, &std::collections::HashMap::new(),
        );
        WorldChunk {
            x, z, seed, sections, heightmaps,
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

    fn assert_dimension_markers(root: &Path) {
        assert_eq!(DimensionKey::from_resource_location("minecraft:overworld"), Ok(DimensionKey::Overworld));
        assert_eq!(DimensionKey::from_resource_location("minecraft:the_nether"), Ok(DimensionKey::TheNether));
        assert_eq!(DimensionKey::from_resource_location("minecraft:the_end"), Ok(DimensionKey::TheEnd));

        let mut overworld = NativeDimensionRegionStorage::new(root, DimensionKey::Overworld, 42);
        let mut nether = NativeDimensionRegionStorage::new(root, DimensionKey::TheNether, 42);
        let (overworld_chunk, _) = overworld.load_chunk_checked_with_source(0, 0)
            .expect("load Overworld region").expect("Overworld chunk exists");
        let (nether_chunk, _) = nether.load_chunk_checked_with_source(0, 0)
            .expect("load Nether region").expect("Nether chunk exists");
        assert_eq!(overworld_chunk.sections[10].get(1, 4, 2), crate::worldgen::DEEPSLATE);
        assert_eq!(nether_chunk.sections[6].get(1, 4, 2), crate::worldgen::SAND);
        let mut legacy_file = std::fs::File::open(root.join("region/r.0.0.mca")).unwrap();
        let legacy_region = RegionFile::from_reader_checked(&mut legacy_file, DEFAULT_VERSION).unwrap();
        let (_, raw) = legacy_region.read_chunk_checked(chunk_slot(0, 0)).unwrap().unwrap();
        let legacy_chunk = WorldChunk::from_full_chunk_nbt_with_profile(
            &chunk_nbt::chunk_from_bytes(&raw).unwrap(), 42, crate::terrain::DimensionProfile::OVERWORLD,
        ).unwrap();
        assert!(WorldStorage::try_open_with_seed(root, 42).is_err(), "ambiguous Overworld roots must be rejected");
        assert_eq!(legacy_chunk.sections[10].get(1, 4, 2), crate::worldgen::GRASS_BLOCK);
        assert!(root.join("region/r.0.0.mca").is_file());
        assert!(root.join("dimensions/minecraft/overworld/region/r.0.0.mca").is_file());
        assert!(root.join("dimensions/minecraft/the_nether/region/r.0.0.mca").is_file());
        assert_eq!(overworld.region_root(), root.join("dimensions/minecraft/overworld/region"));
        assert_eq!(nether.region_root(), root.join("dimensions/minecraft/the_nether/region"));
        assert!(!root.join("region/nether/r.0.0.mca").exists());
    }

    #[test]
    fn dimension_regions_are_isolated_and_cold_reopen_in_child_process() {
        const CHILD_ROOT_ENV: &str = "RE_MINECRAFT_DIMENSION_REGION_CHILD_ROOT_20261202";
        if let Some(root) = std::env::var_os(CHILD_ROOT_ENV) {
            let root = PathBuf::from(root);
            let canonical_root = std::fs::canonicalize(&root).expect("child world root must exist");
            let canonical_temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
            assert_ne!(canonical_root, canonical_temp);
            assert!(canonical_root.starts_with(&canonical_temp));
            assert!(root.file_name().and_then(|name| name.to_str())
                .map_or(false, |name| name.starts_with("re_minecraft_e65_dimension_regions_")));

            assert_dimension_markers(&canonical_root);
            assert!(WorldStorage::try_open_with_seed(&canonical_root, 42).is_err());
            return;
        }

        let dir = temp_dir("dimension_regions");
        std::fs::create_dir_all(&dir).unwrap();
        let canonical_dir = std::fs::canonicalize(&dir).unwrap();
        std::fs::create_dir_all(region_dir(&canonical_dir)).unwrap();
        let mut world = WorldStorage::open(&canonical_dir);
        world.save_player("DimTester", &StoredPlayer::default()).unwrap();
        let mut legacy_chunk = generate_chunk(0, 0, 42);
        legacy_chunk.sections[10].set(1, 4, 2, crate::worldgen::GRASS_BLOCK);
        world.save_chunk(&legacy_chunk).unwrap();
        world.flush().unwrap();
        let level_path = world.level_path();
        let player_path = canonical_dir.join("playerdata/DimTester.dat");
        let level_before = std::fs::read(&level_path).unwrap();
        let player_before = std::fs::read(&player_path).unwrap();
        let legacy_region_path = canonical_dir.join("region/r.0.0.mca");
        let legacy_region_before = std::fs::read(&legacy_region_path).unwrap();

        let mut overworld_chunk = generate_chunk(0, 0, 42);
        overworld_chunk.sections[10].set(1, 4, 2, crate::worldgen::DEEPSLATE);
        let mut overworld = NativeDimensionRegionStorage::new(&canonical_dir, DimensionKey::Overworld, 42);
        overworld.save_chunk(&overworld_chunk).unwrap();
        overworld.flush().unwrap();
        let mut nether = NativeDimensionRegionStorage::new(&canonical_dir, DimensionKey::TheNether, 42);
        nether.save_chunk(&nether_marker_chunk(0, 0, 42, crate::worldgen::SAND)).unwrap();
        nether.flush().unwrap();
        drop((overworld, nether, world));

        assert_dimension_markers(&canonical_dir);
        assert_eq!(std::fs::read(&level_path).unwrap(), level_before, "dimension writes must not rewrite root level.dat");
        assert_eq!(std::fs::read(&player_path).unwrap(), player_before, "dimension writes must not rewrite root playerdata");
        assert_eq!(std::fs::read(&legacy_region_path).unwrap(), legacy_region_before,
            "Native dimension stores must not migrate or rewrite legacy root region data");
        assert!(!canonical_dir.join("dimensions/minecraft/the_nether/level.dat").exists());
        assert!(!canonical_dir.join("dimensions/minecraft/the_nether/playerdata/DimTester.dat").exists());

        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("dimension_regions_are_isolated_and_cold_reopen_in_child_process")
            .arg("--nocapture")
            .env(CHILD_ROOT_ENV, &canonical_dir)
            .output()
            .expect("launch isolated dimension reopen process");
        assert!(output.status.success(),
            "independent dimension cold reopen failed; preserved test world at {}\nstdout:\n{}\nstderr:\n{}",
            canonical_dir.display(), String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        remove_test_dir_safely(&canonical_dir);
    }

    fn external_payload(chunk: &WorldChunk) -> Vec<u8> {
        let mut chunk = chunk.clone();
        add_external_test_chest(&mut chunk, 0x91E1_0DA5);
        chunk_nbt::chunk_bytes(&chunk.to_full_chunk_nbt())
    }

    fn add_external_test_chest(chunk: &mut WorldChunk, seed: u32) {
        // Keep the high-entropy bytes in a modeled Native item component inside
        // a chest's Items list, rather than adding an unknown chunk-root field.
        // Each item component stays below component_core's per-compound NBT
        // node quota while the aggregate payload still crosses the Anvil limit.
        const TOTAL_PAYLOAD_BYTES: usize = 1_100_000;
        const PAYLOAD_BYTES_PER_ITEM: usize = 48_000;
        let mut state = seed;
        let mut items = Vec::new();
        let mut remaining = TOTAL_PAYLOAD_BYTES;
        let mut slot = 0i8;
        while remaining > 0 {
            let payload_len = remaining.min(PAYLOAD_BYTES_PER_ITEM);
            let payload: Vec<i8> = (0..payload_len)
                .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 24) as u8 as i8
            })
            .collect();
            assert!(payload.len() < 65_536, "each custom_data array must stay below the component NBT quota");
            let mut custom_data = Compound::new();
            custom_data.put_byte_array("external_test_payload", payload);
            let mut components = Compound::new();
            components.put_compound("minecraft:custom_data", custom_data);
            let mut item = Compound::new();
            item.put_byte("Slot", slot)
                .put_string("id", "minecraft:stone")
                .put_int("count", 1)
                .put_compound("components", components);
            items.push(Tag::Compound(item));
            remaining -= payload_len;
            slot += 1;
        }
        let mut data = Compound::new();
        data.put_list("Items", items);

        let (x, y, z) = (chunk.x * 16 + 1, 64_i32, chunk.z * 16 + 1);
        let chest_id = crate::worldgen::block_id("chest").expect("registered chest block");
        let section_y = y.div_euclid(16) as i8;
        let section = chunk.sections.iter_mut()
            .find(|section| section.y == section_y)
            .expect("chest coordinate must be inside a chunk section");
        section.set((x & 15) as usize, y.rem_euclid(16) as usize, (z & 15) as usize, chest_id);
        chunk.heightmaps = crate::worldgen::compute_heightmaps(&chunk.sections);
        chunk.block_entities.retain(|be| (be.x, be.y, be.z) != (x, y, z));
        chunk.block_entities.insert(0, crate::feature_placement::BlockEntity {
            x, y, z, id: "minecraft:chest".into(), data,
        });
        assert_external_test_chunk_size(chunk);
    }

    fn external_test_payload_bytes(chunk: &WorldChunk) -> Option<Vec<&[i8]>> {
        let Tag::List(items) = chunk.block_entities.first()?.data.get("Items")? else {
            return None;
        };
        let mut payloads = Vec::with_capacity(items.len());
        for entry in items {
            let Tag::Compound(item) = entry else { return None };
            let payload = item.get_compound("components")?
                .get_compound("minecraft:custom_data")?
                .get_byte_array("external_test_payload")?
                .as_slice();
            payloads.push(payload);
        }
        Some(payloads)
    }

    fn external_test_payload_len(chunk: &WorldChunk) -> usize {
        external_test_payload_bytes(chunk).expect("test chest payloads")
            .iter().map(|payload| payload.len()).sum()
    }

    fn assert_external_test_chunk_size(chunk: &WorldChunk) {
        let payload = chunk_nbt::chunk_bytes(&chunk.to_full_chunk_nbt());
        let slot = chunk_slot(chunk.x, chunk.z);
        let mut region = RegionFile::new(crate::anvil::VERSION_DEFLATE);
        region.write_chunk(slot, &payload).expect("oversized Native chest fixture");
        assert_eq!(region.has_external_chunk(slot), Ok(true),
            "legal item custom_data must produce an external-sized chunk");
        let compressed = &region.external[&(slot.x, slot.z)];
        let sectors_needed = (5 + compressed.len()).div_ceil(crate::anvil::SECTOR_BYTES);
        assert!(sectors_needed >= crate::anvil::EXTERNAL_CHUNK_THRESHOLD,
            "compressed chest fixture must exceed the inline threshold: {sectors_needed} sectors");
    }

    fn external_sized_world_chunk(x: i32, z: i32, seed: u32) -> WorldChunk {
        let mut chunk = generate_chunk(x, z, 42);
        add_external_test_chest(&mut chunk, seed);
        chunk
    }

    fn external_sized_nether_chunk(x: i32, z: i32, seed: u32) -> WorldChunk {
        let mut chunk = nether_marker_chunk(x, z, 42, crate::worldgen::SAND);
        add_external_test_chest(&mut chunk, seed);
        chunk
    }

    fn install_external_record(
        storage: &WorldStorage,
        chunk_x: i32,
        chunk_z: i32,
        payload: &[u8],
        sidecar: Option<&[u8]>,
    ) -> (PathBuf, PathBuf, Vec<u8>) {
        let region = region_of(chunk_x, chunk_z);
        let slot = chunk_slot(chunk_x, chunk_z);
        let mut file = RegionFile::new(crate::anvil::VERSION_DEFLATE);
        file.write_chunk(slot, payload).expect("external record fixture");
        assert_eq!(file.has_external_chunk(slot), Ok(true));
        let compressed = file.external[&(slot.x, slot.z)].clone();
        let sectors_needed = (5 + compressed.len()).div_ceil(crate::anvil::SECTOR_BYTES);
        assert!(sectors_needed >= crate::anvil::EXTERNAL_CHUNK_THRESHOLD,
            "compressed fixture must exceed the inline sector threshold: {sectors_needed} sectors");
        let region_path = storage.region_path(region);
        std::fs::write(&region_path, file.to_file_bytes()).unwrap();
        let external_path = storage.overworld_region_root()
            .join(crate::anvil::external_chunk_path(chunk_x, chunk_z));
        if let Some(bytes) = sidecar {
            std::fs::write(&external_path, bytes).unwrap();
        }
        (region_path, external_path, compressed)
    }

    #[test]
    fn checked_level_read_rejects_corrupt_file_without_changing_bytes() {
        let root = temp_dir("checked_level_read_corrupt");
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("level.dat");
        assert_eq!(WorldStorage::read_level_checked(&root).unwrap(), None);
        let original = b"not a gzip level.dat";
        std::fs::write(&path, original).unwrap();

        let error = WorldStorage::read_level_checked(&root).unwrap_err();
        assert!(error.contains("decompress"));
        assert_eq!(std::fs::read(&path).unwrap(), original);
        let canonical_temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let canonical_root = std::fs::canonicalize(&root).unwrap();
        assert_ne!(canonical_root, canonical_temp);
        assert!(canonical_root.starts_with(&canonical_temp));
        let _ = std::fs::remove_dir_all(canonical_root);
    }

    #[test]
    fn save_level_reports_backup_rotation_failure_without_replacing_level() {
        let root = temp_dir("level_rotation_failure");
        let mut storage = WorldStorage::open_with_seed(&root, 99);
        let path = root.join("level.dat");
        let original = std::fs::read(&path).unwrap();
        std::fs::create_dir(root.join("level.dat_old")).unwrap();

        let error = storage.save_level().expect_err("backup rotation must fail");
        assert!(error.contains("rotate"));
        assert_eq!(std::fs::read(&path).unwrap(), original);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn checked_level_read_rejects_missing_primary_with_backup_without_mutation() {
        let root = temp_dir("missing_level_with_backup");
        std::fs::create_dir_all(&root).unwrap();
        let backup = root.join("level.dat_old");
        let original = b"keep the only available prior level";
        std::fs::write(&backup, original).unwrap();

        let error = WorldStorage::read_level_checked(&root).unwrap_err();
        assert!(error.contains("backup"));
        assert_eq!(std::fs::read(&backup).unwrap(), original);
        assert!(!root.join("level.dat").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn level_dat_round_trip_keeps_seed_and_spawn() {
        let level = LevelData {
            seed: 42,
            level_name: "Native settings round trip".to_string(),
            difficulty: 3,
            game_type: 1,
            hardcore: true,
            allow_commands: true,
            difficulty_locked: true,
            shared_spawn: SharedSpawn {
                dimension: "minecraft:overworld".to_string(),
                x: 3,
                y: 79,
                z: -7,
                yaw: 15.0,
                pitch: -4.5,
            },
            ..LevelData::default()
        };
        let nbt = level_data_to_nbt(&level).unwrap();
        assert_eq!(level_data_from_nbt(&nbt), level);
        // The creation settings use the Native 26.3 LevelSettings codec keys.
        let Some(Tag::Compound(data)) = nbt.get("Data") else { panic!("no Data") };
        assert_eq!(data.get_string("LevelName"), Some("Native settings round trip"));
        let Some(Tag::Compound(difficulty_settings)) = data.get("difficulty_settings") else {
            panic!("no difficulty_settings")
        };
        assert_eq!(difficulty_settings.get_string("difficulty"), Some("hard"));
        assert_eq!(difficulty_settings.get_bool("hardcore"), Some(true));
        assert_eq!(difficulty_settings.get_bool("locked"), Some(true));
        assert_eq!(data.get_bool("allowCommands"), Some(true));
        // The world generation seed belongs to the separate saved-data file.
        assert!(data.get("WorldGenSettings").is_none());
        assert_eq!(data.get_int("version"), Some(LEVEL_VERSION));
    }

    #[test]
    fn shared_spawn_reads_native_level_dat_codec_fixtures_and_emits_rust_nbt() {
        // Exact copy of native_oracle/attempt_007/native_respawn_data_results.json
        // (SHA-256 4b4bf159be7067870540e942cfb3eb9d97bc52bc3b2e0c9f910249b40262fab9).
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../work/alignment/mcx_20261127/build/spawn_contract_3r/native_fixture_copy/native_respawn_data_results.json"
        ))
        .expect("native RespawnData fixture JSON");
        let cases = fixture["cases"].as_array().expect("fixture cases");

        for case in cases {
            let dimension = case["dimension"].as_str().expect("dimension").to_string();
            let pos = case["block_pos_xyz"].as_array().expect("block_pos_xyz");
            let expected = SharedSpawn {
                dimension,
                x: i32::try_from(pos[0].as_i64().expect("x")).unwrap(),
                y: i32::try_from(pos[1].as_i64().expect("y")).unwrap(),
                z: i32::try_from(pos[2].as_i64().expect("z")).unwrap(),
                yaw: case["yaw"].as_f64().expect("yaw") as f32,
                pitch: case["pitch"].as_f64().expect("pitch") as f32,
            };
            let native_bytes = bytes_from_hex(
                case["world_nbt_uncompressed_hex"]
                    .as_str()
                    .expect("native NBT bytes"),
            );
            let (name, native_root) = nbt::from_bytes(&native_bytes).expect("native NBT fixture");
            assert_eq!(name, "");
            let parsed = level_data_from_nbt(&native_root);
            assert_eq!(parsed.shared_spawn, expected);

            let native_stream = bytes_from_hex(
                case["stream_hex"].as_str().expect("native stream bytes"),
            );
            assert_eq!(
                crate::game_login::encode_set_default_spawn_position(&parsed.shared_spawn),
                native_stream,
                "CB88 STREAM_CODEC bytes for {}",
                case["case"].as_str().unwrap_or("unnamed")
            );

            let mut level = LevelData::default();
            level.shared_spawn = expected.clone();
            let rust_root = level_data_to_nbt(&level).expect("valid SharedSpawn");
            let native_data = native_root
                .get_compound("Data")
                .expect("native Data compound");
            let native_spawn = native_data.get_compound("spawn").expect("native spawn record");
            let rust_data = rust_root.get_compound("Data").expect("Rust Data compound");
            let rust_spawn = rust_data.get_compound("spawn").expect("Rust spawn record");
            assert_eq!(rust_spawn, native_spawn);
            assert!(rust_data.get("SpawnX").is_none());
            assert!(rust_data.get("SpawnY").is_none());
            assert!(rust_data.get("SpawnZ").is_none());

            if expected.dimension == "minecraft:overworld" && expected.x == 12 {
                let rust_level_dat = nbt::to_bytes(&rust_root, "");
                let hex: String = rust_level_dat.iter().map(|byte| format!("{byte:02x}")).collect();
                println!("MCX3R_SHARED_SPAWN_RUST_LEVEL_NBT_HEX={hex}");
            }
        }
    }

    #[test]
    fn shared_spawn_uses_legacy_fields_only_when_native_key_is_absent() {
        let mut data = Compound::new();
        data.put_int("SpawnX", -41);
        data.put_int("SpawnZ", 77);
        let mut root = Compound::new();
        root.put_compound("Data", data.clone());
        let loaded = level_data_from_nbt(&root);
        assert_eq!(
            loaded.shared_spawn,
            SharedSpawn { x: -41, y: 64, z: 77, ..SharedSpawn::default() }
        );

        data.put_int("SpawnY", 91);
        root.put_compound("Data", data);
        assert_eq!(level_data_from_nbt(&root).shared_spawn.y, 91);

        let modern = SharedSpawn {
            dimension: "minecraft:the_nether".to_string(),
            x: 8,
            y: 65,
            z: -12,
            yaw: 20.0,
            pitch: 3.0,
        };
        let mut data = Compound::new();
        data.put_int("SpawnX", 1000);
        data.put_int("SpawnY", 64);
        data.put_int("SpawnZ", 2000);
        data.put_compound("spawn", shared_spawn_to_nbt(&modern).unwrap());
        let mut root = Compound::new();
        root.put_compound("Data", data);
        assert_eq!(level_data_from_nbt(&root).shared_spawn, modern);
    }

    #[test]
    fn native_respawn_codec_decode_edges_match_native_values_and_whole_defaults() {
        // Exact copy of the locally pinned native edge capture; this runs the
        // RespawnData.CODEC inputs through Rust NBT parsing, not PrimaryLevelData.parse.
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../work/alignment/mcx_20261127/build/spawn_contract_3r/native_fixture_copy/decode_edges_attempt_001/native_respawn_decode_edges.json"
        ))
        .expect("native decode-edge fixture JSON");
        let cases = fixture["cases"].as_array().expect("fixture cases");
        assert_eq!(cases.len(), 14);
        let mut successes = 0usize;
        let mut defaults = 0usize;
        for case in cases {
            let native_bytes = bytes_from_hex(
                case["nbt_uncompressed_hex"]
                    .as_str()
                    .expect("edge NBT bytes"),
            );
            let (name, native_root) = nbt::from_bytes(&native_bytes).expect("native edge NBT");
            assert_eq!(name, "");
            assert_eq!(case["nbt_io_readback_equals_input"], true);

            let actual = level_data_from_nbt(&native_root).shared_spawn;
            let expected = &case["result_or_default"];
            let expected_spawn = SharedSpawn {
                dimension: expected["dimension"].as_str().expect("dimension").to_string(),
                x: i32::try_from(expected["x"].as_i64().expect("x")).unwrap(),
                y: i32::try_from(expected["y"].as_i64().expect("y")).unwrap(),
                z: i32::try_from(expected["z"].as_i64().expect("z")).unwrap(),
                yaw: expected["yaw"].as_f64().expect("yaw") as f32,
                pitch: expected["pitch"].as_f64().expect("pitch") as f32,
            };
            assert_eq!(actual, expected_spawn, "native decode edge {}", case["case"]);
            assert_eq!(
                actual.yaw.to_bits(),
                u32::from_str_radix(expected["yaw_raw_f32_bits_hex"].as_str().unwrap(), 16).unwrap()
            );
            assert_eq!(
                actual.pitch.to_bits(),
                u32::from_str_radix(expected["pitch_raw_f32_bits_hex"].as_str().unwrap(), 16).unwrap()
            );
            let success = case["dataresult_success"].as_bool().unwrap();
            assert_eq!(case["used_default_fallback"].as_bool().unwrap(), !success);
            if success {
                successes += 1;
            } else {
                defaults += 1;
            }
        }
        assert_eq!((successes, defaults), (5, 9));
    }

    #[test]
    fn malformed_native_spawn_does_not_fall_back_to_legacy_fields() {
        let expected = SharedSpawn::default();

        let mut data = Compound::new();
        data.put_int("SpawnX", 123);
        data.put_int("SpawnZ", 456);
        data.put_int("spawn", 1); // Wrong root type: Native CODEC decode fails.
        let mut root = Compound::new();
        root.put_compound("Data", data);
        assert_eq!(level_data_from_nbt(&root).shared_spawn, expected);
    }

    #[test]
    fn shared_spawn_survives_level_dat_save_and_reopen() {
        let dir = temp_dir("shared_spawn_round_trip");
        let expected = SharedSpawn {
            dimension: "minecraft:the_nether".to_string(),
            x: -513,
            y: 72,
            z: 1025,
            yaw: -90.0,
            pitch: 35.5,
        };
        let mut storage = WorldStorage::open(&dir);
        storage.level.shared_spawn = expected.clone();
        storage.save_level().unwrap();
        let reopened = WorldStorage::open(&dir);
        assert_eq!(reopened.level.shared_spawn, expected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_shared_spawn_refuses_save_before_rotating_existing_level_dat() {
        let dir = temp_dir("shared_spawn_reject_invalid");
        let mut storage = WorldStorage::open(&dir);
        let path = storage.level_path();
        let before = std::fs::read(&path).expect("initial level.dat");
        storage.level.shared_spawn.pitch = f32::INFINITY;
        assert!(storage.save_level().unwrap_err().contains("pitch"));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(!dir.join("level.dat_old").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// E135: the villager compound keeps the vanilla tag names
    /// (`VillagerData.type/profession/level`, `Xp`, `Offers.Recipes[...]`).
    #[test]
    fn villager_nbt_round_trips_with_vanilla_keys() {
        let offer = StoredOffer {
            cost_a: (crate::items::item_registry().id_of("paper").unwrap() as u32, 24),
            cost_b: Some((crate::items::item_registry().id_of("emerald").unwrap() as u32, 1)),
            result: (crate::items::item_registry().id_of("bookshelf").unwrap() as u32, 1),
            uses: 5,
            max_uses: 12,
            reward_exp: true,
            special_price: -2,
            demand: 3,
            price_multiplier: 0.05,
            xp: 2,
        };
        let v = StoredVillager {
            id: 1012,
            pos: (8.5, 64.0, -3.25),
            health: 17.5,
            age: -1200,
            villager_type: "minecraft:plains".into(),
            profession: "minecraft:librarian".into(),
            level: 3,
            xp: 42,
            offers: Some(vec![offer]),
        };
        let root = villager_to_nbt(&v);
        assert_eq!(root.get_string("id"), Some("minecraft:villager"));
        assert_eq!(root.get_int("Age"), Some(-1200));
        let data = root.get_compound("VillagerData").expect("VillagerData");
        assert_eq!(data.get_string("type"), Some("minecraft:plains"));
        assert_eq!(data.get_string("profession"), Some("minecraft:librarian"));
        assert_eq!(data.get_int("level"), Some(3));
        let recipes = root
            .get_compound("Offers")
            .and_then(|o| o.get_list("Recipes"))
            .expect("Offers.Recipes");
        assert_eq!(recipes.len(), 1);
        let back = villager_from_nbt(&root).expect("round trip");
        assert_eq!(back.id, 0, "entity ids are reassigned on load");
        assert_eq!(back.pos, v.pos);
        assert_eq!(back.age, v.age);
        assert_eq!(back.health, v.health);
        assert_eq!(back.profession, v.profession);
        assert_eq!((back.level, back.xp), (v.level, v.xp));
        assert_eq!(back.offers, v.offers);
        // Whole-file container.
        let file = villager_data_to_nbt(std::slice::from_ref(&v));
        assert_eq!(villager_data_from_nbt(&file).len(), 1);
    }

    #[test]
    fn strict_villager_offer_decoder_rejects_lossy_shapes_and_unknown_items() {
        let make_cost = |name: &str| {
            let mut cost = Compound::new();
            cost.put_string("id", name);
            cost.put_int("count", 1);
            cost
        };
        let mut recipe = Compound::new();
        recipe.put_compound("buy", make_cost("minecraft:emerald"));
        recipe.put_compound("sell", make_cost("minecraft:bread"));
        let mut recipes = Compound::new();
        recipes.put_list("Recipes", vec![Tag::Compound(recipe.clone())]);

        let mut cases: Vec<(&str, Compound)> = Vec::new();
        let mut wrong_offers = Compound::new();
        wrong_offers.put_string("Offers", "bad");
        cases.push(("Offers type", wrong_offers));
        let mut wrong_recipes = Compound::new();
        let mut offers = Compound::new();
        offers.put_string("Recipes", "bad");
        wrong_recipes.put_compound("Offers", offers);
        cases.push(("Recipes type", wrong_recipes));
        let mut malformed_recipe = Compound::new();
        malformed_recipe.put_list("Recipes", vec![Tag::String("bad".into())]);
        let mut wrong_entry = Compound::new();
        wrong_entry.put_compound("Offers", malformed_recipe);
        cases.push(("recipe entry type", wrong_entry));
        let mut unknown_cost = Compound::new();
        unknown_cost.put_compound("buy", make_cost("minecraft:emerald"));
        unknown_cost.put_compound("sell", make_cost("minecraft:not_a_real_item"));
        let mut unknown_recipes = Compound::new();
        unknown_recipes.put_list("Recipes", vec![Tag::Compound(unknown_cost)]);
        let mut unknown_item = Compound::new();
        unknown_item.put_compound("Offers", unknown_recipes);
        cases.push(("unknown item", unknown_item));
        let mut missing_cost = Compound::new();
        missing_cost.put_compound("sell", make_cost("minecraft:bread"));
        let mut missing_recipes = Compound::new();
        missing_recipes.put_list("Recipes", vec![Tag::Compound(missing_cost)]);
        let mut missing_required = Compound::new();
        missing_required.put_compound("Offers", missing_recipes);
        cases.push(("missing required cost", missing_required));
        let mut wrong_optional = recipe;
        wrong_optional.put_string("buyB", "bad");
        let mut optional_recipes = Compound::new();
        optional_recipes.put_list("Recipes", vec![Tag::Compound(wrong_optional)]);
        let mut bad_optional = Compound::new();
        bad_optional.put_compound("Offers", optional_recipes);
        cases.push(("malformed optional buyB", bad_optional));

        for (name, root) in cases {
            let error = validate_villager_offers(&root, "Villagers[0]")
                .expect_err("unsupported offer data must not be silently discarded");
            assert!(!error.is_empty(), "{name}");
        }
        assert!(validate_villager_offers(&{
            let mut valid = Compound::new();
            valid.put_compound("Offers", recipes);
            valid
        }, "Villagers[0]").is_ok(), "a fully represented recipe is retained");
    }

    #[test]
    fn villager_snapshot_install_failure_keeps_primary_backup_and_cold_reopen_retries() {
        let dir = temp_dir("villager_atomic_failure");
        let mut storage = WorldStorage::open(&dir);
        let original = StoredVillager {
            id: 0,
            pos: (2.5, 64.0, -1.5),
            health: 20.0,
            age: 0,
            villager_type: "minecraft:plains".into(),
            profession: "minecraft:librarian".into(),
            level: 2,
            xp: 7,
            offers: None,
        };
        storage.save_villagers(std::slice::from_ref(&original)).unwrap();
        let path = dir.join("villagers.dat");
        let backup = dir.join("villagers.dat_old");
        let old_primary = std::fs::read(&path).unwrap();
        assert!(!backup.exists(), "first primary has no prior snapshot to back up");
        let mut updated = original.clone();
        updated.age = 120;
        let new_bytes = encode_villager_snapshot(std::slice::from_ref(&updated)).unwrap();

        let error = install_villager_snapshot_with_rename(&path, &new_bytes, |from, to| {
            if to == path.as_path() {
                Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "injected primary install failure"))
            } else {
                std::fs::rename(from, to)
            }
        }).unwrap_err();
        assert!(error.contains("injected primary install failure"), "{error}");
        assert_eq!(std::fs::read(&path).unwrap(), old_primary, "failed commit leaves primary byte-identical");
        assert_eq!(std::fs::read(&backup).unwrap(), old_primary, "prepared backup preserves the prior primary");
        drop(storage);

        let reopened = crate::block_interaction::BlockWorld::try_with_storage_context(
            42, &dir, std::sync::Arc::default(),
        ).unwrap();
        let villager = reopened.mobs.values().find(|m|
            Some(m.entity_type) == crate::entity_types::ENTITY_TYPES.id_of("villager").map(|id| id as u32)
        ).expect("old primary remains loadable after failed install");
        assert_eq!(villager.age, original.age);
        drop(reopened);

        let mut retry = WorldStorage::open(&dir);
        retry.save_villagers(std::slice::from_ref(&updated)).unwrap();
        assert_eq!(std::fs::read(&backup).unwrap(), old_primary, "existing backup is retained on retry");
        drop(retry);
        let reopened = crate::block_interaction::BlockWorld::try_with_storage_context(
            42, &dir, std::sync::Arc::default(),
        ).unwrap();
        let villager = reopened.mobs.values().find(|m|
            Some(m.entity_type) == crate::entity_types::ENTITY_TYPES.id_of("villager").map(|id| id as u32)
        ).expect("committed primary loads after retry");
        assert_eq!(villager.age, updated.age);
        drop(reopened);

        let preserved_backup = std::fs::read(&backup).unwrap();
        std::fs::remove_file(&path).unwrap();
        let mut backup_only = WorldStorage::open(&dir);
        let error = backup_only.save_villagers(std::slice::from_ref(&updated)).unwrap_err();
        assert!(error.contains("refusing unsafe save"), "{error}");
        assert!(!path.exists(), "save must not silently reconstruct a missing primary from backup state");
        assert_eq!(std::fs::read(&backup).unwrap(), preserved_backup);
        drop(backup_only);
        remove_test_dir_safely(&dir);
    }

    #[test]
    fn missing_level_dat_falls_back_to_the_pinned_seed() {
        let dir = temp_dir("nolevel");
        let storage = WorldStorage::open(&dir);
        assert_eq!(storage.level.seed, 42);
        assert_eq!(storage.level.shared_spawn, SharedSpawn::default());
        assert!(storage.level_path().ends_with("level.dat"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fresh_level_uses_configured_seed_and_reopen_keeps_persisted_seed() {
        let dir = temp_dir("configured_seed");
        let storage = WorldStorage::open_with_seed(&dir, -987654321);
        assert!(storage.level_created);
        assert_eq!(storage.level.seed, -987654321);
        drop(storage);

        let reopened = WorldStorage::open_with_seed(&dir, 123456789);
        assert!(!reopened.level_created);
        assert_eq!(reopened.level.seed, -987654321);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn absent_region_is_a_valid_empty_region() {
        let dir = temp_dir("empty_region_is_missing");
        let mut storage = WorldStorage::open(&dir);
        assert!(storage.load_chunk_checked(3, -7).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_folded_slot_is_rejected_before_other_empty_slots_are_exposed() {
        let dir = temp_dir("legacy_region_slot_mismatch");
        let mut storage = WorldStorage::open(&dir);
        let region = region_of(0, 1);
        let path = storage.region_path(region);
        let legacy_chunk = generate_chunk(0, 1, 42);
        let payload = chunk_nbt::chunk_bytes(&legacy_chunk.to_full_chunk_nbt());
        let mut file = RegionFile::new(DEFAULT_VERSION);
        // The pre-32x32 project index folds (0,1) into slot 16, which the
        // native 32x32 index interprets as (16,0).
        file.write_chunk(ChunkPos2D { x: 16, z: 0 }, &payload).unwrap();
        let original = file.to_file_bytes();
        std::fs::write(&path, &original).unwrap();

        let error = storage.load_chunk_checked(1, 1).unwrap_err();
        assert!(error.contains("contains chunk NBT (0,1)"), "{error}");
        assert!(storage.save_chunk(&generate_chunk(1, 1, 42)).is_err());
        storage.flush().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), original);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn damaged_region_bytes_are_reported_and_never_replaced() {
        let dir = temp_dir("damaged_region_no_replace");
        let mut storage = WorldStorage::open(&dir);
        let path = storage.region_path(region_of(0, 0));
        let original = b"truncated region bytes";
        std::fs::write(&path, original).unwrap();

        let error = storage.load_chunk_checked(0, 0).unwrap_err();
        assert!(error.contains("truncated"), "{error}");
        assert!(storage.save_chunk(&generate_chunk(0, 0, 42)).is_err());
        storage.flush().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), original);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn external_chunk_loads_from_native_sidecar_and_survives_reopen() {
        let dir = temp_dir("external_chunk_round_trip");
        let mut storage = WorldStorage::open(&dir);
        let (region_path, sidecar_path, sidecar) = install_external_record(
            &storage, 2, 3, &external_test_payload(2, 3), None,
        );
        std::fs::write(&sidecar_path, &sidecar).unwrap();

        let loaded = storage.load_chunk_checked(2, 3).unwrap().expect("external chunk");
        assert_eq!((loaded.x, loaded.z), (2, 3));
        drop(storage);

        let mut reopened = WorldStorage::open(&dir);
        let loaded = reopened.load_chunk_checked(2, 3).unwrap().expect("external chunk after reopen");
        assert_eq!((loaded.x, loaded.z), (2, 3));
        assert_eq!(std::fs::read(&sidecar_path).unwrap(), sidecar);
        assert!(region_path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn external_chunk_filename_uses_absolute_negative_coordinates() {
        let dir = temp_dir("external_negative_coordinates");
        let mut storage = WorldStorage::open(&dir);
        let (_, path, bytes) = install_external_record(
            &storage, -33, -2, &external_test_payload(-33, -2), None,
        );
        assert!(path.ends_with("c.-33.-2.mcc"));
        std::fs::write(&path, &bytes).unwrap();
        let chunk = storage.load_chunk_checked(-33, -2).unwrap().unwrap();
        assert_eq!((chunk.x, chunk.z), (-33, -2));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_or_corrupt_external_payload_fails_closed_without_replacement() {
        for corrupt in [false, true] {
            let tag = if corrupt { "corrupt" } else { "missing" };
            let dir = temp_dir(&format!("external_payload_{tag}"));
            let mut storage = WorldStorage::open(&dir);
            let payload = external_test_payload(2, 3);
            let (region_path, sidecar_path, _) = install_external_record(
                &storage, 2, 3, &payload, corrupt.then_some(&[0x13, 0x37, 0x00][..]),
            );
            let original_region = std::fs::read(&region_path).unwrap();

            let error = storage.load_chunk_checked(2, 3).unwrap_err();
            assert!(error.contains("external chunk"), "{error}");
            assert!(storage.save_chunk(&generate_chunk(0, 0, 42)).is_err());
            storage.flush().unwrap();
            assert_eq!(std::fs::read(&region_path).unwrap(), original_region);
            if corrupt {
                assert_eq!(std::fs::read(&sidecar_path).unwrap(), [0x13, 0x37, 0x00]);
            } else {
                assert!(!sidecar_path.exists());
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn saving_an_unrelated_inline_chunk_preserves_external_bytes() {
        let dir = temp_dir("external_sidecar_preserved");
        let mut storage = WorldStorage::open(&dir);
        let payload = external_test_payload(2, 3);
        let (region_path, sidecar_path, sidecar) = install_external_record(
            &storage, 2, 3, &payload, None,
        );
        std::fs::write(&sidecar_path, &sidecar).unwrap();

        let loaded = storage.load_chunk_checked(2, 3).unwrap().unwrap();
        assert_eq!((loaded.x, loaded.z), (2, 3));
        storage.save_chunk(&generate_chunk(0, 0, 42)).unwrap();
        storage.flush().unwrap();
        assert_eq!(std::fs::read(&sidecar_path).unwrap(), sidecar);
        drop(storage);

        let mut reopened = WorldStorage::open(&dir);
        let external = reopened.load_chunk_checked(2, 3).unwrap().unwrap();
        let inline = reopened.load_chunk_checked(0, 0).unwrap().unwrap();
        assert_eq!((external.x, external.z), (2, 3));
        assert_eq!((inline.x, inline.z), (0, 0));
        assert!(region_path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn block_world_noop_save_preserves_external_region_and_sidecar() {
        let dir = temp_dir("block_world_external_noop");
        let mut storage = WorldStorage::open(&dir);
        let mut external_chunk = generate_chunk(2, 3, 42);
        for section in &mut external_chunk.sections {
            section.sky_light.data.fill(0);
        }
        let payload = external_payload(&external_chunk);
        let (region_path, sidecar_path, sidecar) = install_external_record(
            &storage, 2, 3, &payload, None,
        );
        std::fs::write(&sidecar_path, &sidecar).unwrap();
        let region_before = std::fs::read(&region_path).unwrap();
        drop(storage);

        let mut world = crate::block_interaction::BlockWorld::with_storage(42, &dir);
        assert!(world.try_chunk_generation_job_if_missing(2, 3).unwrap().is_none());
        assert!(world.chunks[&(2, 3)].sections.iter()
            .all(|section| section.sky_light.data.iter().all(|&light| light == 0)));
        world.save_world().expect("loading and light recomputation alone must save");
        assert!(world.chunks[&(2, 3)].sections.iter()
            .any(|section| section.sky_light.data.iter().any(|&light| light != 0)),
            "save recomputes runtime sky light for the loaded external chunk");

        assert_eq!(std::fs::read(&region_path).unwrap(), region_before);
        assert_eq!(std::fs::read(&sidecar_path).unwrap(), sidecar);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn block_world_external_content_edit_persists_and_cold_reopens() {
        let dir = temp_dir("block_world_external_edit");
        let mut storage = WorldStorage::open(&dir);
        let original_chunk = external_sized_world_chunk(2, 3, 0x1357_9BDF);
        let payload = chunk_nbt::chunk_bytes(&original_chunk.to_full_chunk_nbt());
        let (region_path, sidecar_path, sidecar) = install_external_record(
            &storage, 2, 3, &payload, None,
        );
        std::fs::write(&sidecar_path, &sidecar).unwrap();
        drop(storage);

        let mut world = crate::block_interaction::BlockWorld::with_storage(42, &dir);
        assert!(world.try_chunk_generation_job_if_missing(2, 3).unwrap().is_none());
        let changed = (2 * 16 + 1, 64, 3 * 16 + 1);
        assert!(world.set_block(changed, crate::worldgen::STONE));
        assert_eq!(world.block(changed), Some(crate::worldgen::STONE));
        world.save_world().expect("external content edit should write back through .mcc");
        assert_ne!(std::fs::read(&sidecar_path).unwrap(), sidecar);
        assert!(region_path.exists());
        drop(world);

        let mut reopened = WorldStorage::open(&dir);
        let (chunk, external) = reopened.load_chunk_checked_with_source(2, 3).unwrap().unwrap();
        assert!(external);
        assert_eq!(chunk.block_at(1, 64, 1), crate::worldgen::STONE);
        drop(reopened);
        remove_test_dir_safely(&dir);
    }

    #[test]
    fn new_external_sized_world_chunk_write_flushes_and_cold_reopens() {
        let dir = temp_dir("external_sized_writeback");
        let mut storage = WorldStorage::open(&dir);
        let chunk = external_sized_world_chunk(2, 3, 0x5A17_2B31);
        storage.save_chunk(&chunk).expect("large chunk should be staged as external");
        let sidecar = storage.overworld_region_root().join(crate::anvil::external_chunk_path(2, 3));
        assert!(!sidecar.exists(), "save_chunk only stages the in-memory update");
        storage.flush().unwrap();
        assert!(sidecar.metadata().unwrap().len() > 0);
        assert!(storage.region_file_exists(2, 3));
        drop(storage);

        let mut reopened = WorldStorage::open(&dir);
        let (loaded, external) = reopened.load_chunk_checked_with_source(2, 3).unwrap().unwrap();
        assert!(external);
        assert_eq!((loaded.x, loaded.z), (2, 3));
        assert_eq!(external_test_payload_len(&loaded), 1_100_000);
        drop(reopened);
        remove_test_dir_safely(&dir);
    }

    #[test]
    fn external_mcc_independent_process_cold_reopen() {
        const CHILD_ROOT_ENV: &str = "RE_MINECRAFT_EXTERNAL_MCC_CHILD_ROOT_20261201";
        if let Some(root) = std::env::var_os(CHILD_ROOT_ENV) {
            let root = PathBuf::from(root);
            let canonical_root = std::fs::canonicalize(&root).expect("child world root must exist");
            let canonical_temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
            assert_ne!(canonical_root, canonical_temp);
            assert!(canonical_root.starts_with(&canonical_temp), "child may only read a test temp directory");
            assert!(root.file_name().and_then(|name| name.to_str())
                .map_or(false, |name| name.starts_with("re_minecraft_e65_external_mcc_process_")));

            let mut reopened = WorldStorage::open(&canonical_root);
            let (loaded, was_external) = reopened.load_chunk_checked_with_source(2, 3).unwrap().unwrap();
            assert!(was_external, "cold child load must follow the region's external stub");
            assert_eq!((loaded.x, loaded.z), (2, 3));
            let expected = external_sized_world_chunk(2, 3, 0xC01D_2026);
            assert_eq!(
                external_test_payload_bytes(&loaded),
                external_test_payload_bytes(&expected)
            );
            let sidecar = reopened.overworld_region_root()
                .join(crate::anvil::external_chunk_path(2, 3));
            assert!(sidecar.metadata().unwrap().len() > 0, "child reads the persisted .mcc sidecar");
            return;
        }

        let dir = temp_dir("external_mcc_process");
        std::fs::create_dir_all(&dir).unwrap();
        let canonical_temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let canonical_dir = std::fs::canonicalize(&dir).unwrap();
        assert_ne!(canonical_dir, canonical_temp);
        assert!(canonical_dir.starts_with(&canonical_temp));
        let chunk = external_sized_world_chunk(2, 3, 0xC01D_2026);
        let mut storage = WorldStorage::open(&canonical_dir);
        storage.save_chunk(&chunk).unwrap();
        storage.flush().unwrap();
        drop(storage);

        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("external_mcc_independent_process_cold_reopen")
            .arg("--nocapture")
            .env(CHILD_ROOT_ENV, &canonical_dir)
            .output()
            .expect("launch isolated test process");
        assert!(output.status.success(),
            "independent cold reopen failed; preserved test world at {}\nstdout:\n{}\nstderr:\n{}",
            canonical_dir.display(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr));
        remove_test_dir_safely(&canonical_dir);
    }

    #[test]
    fn native_nether_external_chunk_cold_reopens_and_bad_sidecar_fails_closed() {
        const CHILD_ROOT_ENV: &str = "RE_MINECRAFT_NATIVE_NETHER_MCC_CHILD_ROOT_20261202";
        if let Some(root) = std::env::var_os(CHILD_ROOT_ENV) {
            let root = PathBuf::from(root);
            let canonical_root = std::fs::canonicalize(&root).expect("child world root must exist");
            let canonical_temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
            assert_ne!(canonical_root, canonical_temp);
            assert!(canonical_root.starts_with(&canonical_temp));
            assert!(root.file_name().and_then(|name| name.to_str())
                .map_or(false, |name| name.starts_with("re_minecraft_e65_native_nether_mcc_")));

            let mut nether = NativeDimensionRegionStorage::new(&canonical_root, DimensionKey::TheNether, 42);
            let (loaded, was_external) = nether.load_chunk_checked_with_source(0, 0)
                .unwrap().expect("Nether chunk exists after cold process start");
            assert!(was_external, "load must follow Nether's external chunk stub");
            assert_eq!(loaded.sections[6].get(1, 4, 2), crate::worldgen::SAND);
            assert_eq!(external_test_payload_len(&loaded), 1_100_000);
            let sidecar = nether.region_root().join(crate::anvil::external_chunk_path(0, 0));
            assert!(std::fs::metadata(sidecar).unwrap().len() > 0);

            let mut overworld = NativeDimensionRegionStorage::new(&canonical_root, DimensionKey::Overworld, 42);
            let (other_chunk, other_external) = overworld.load_chunk_checked_with_source(0, 0)
                .unwrap().expect("other dimension chunk exists");
            assert!(!other_external);
            assert_eq!(other_chunk.sections[10].get(1, 4, 2), crate::worldgen::DEEPSLATE);
            return;
        }

        let dir = temp_dir("native_nether_mcc");
        std::fs::create_dir_all(&dir).unwrap();
        let canonical_temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let canonical_dir = std::fs::canonicalize(&dir).unwrap();
        assert_ne!(canonical_dir, canonical_temp);
        assert!(canonical_dir.starts_with(&canonical_temp));

        let mut overworld = NativeDimensionRegionStorage::new(&canonical_dir, DimensionKey::Overworld, 42);
        let mut ow_chunk = generate_chunk(0, 0, 42);
        ow_chunk.sections[10].set(1, 4, 2, crate::worldgen::DEEPSLATE);
        overworld.save_chunk(&ow_chunk).unwrap();
        overworld.flush().unwrap();
        let ow_region_path = canonical_dir.join("dimensions/minecraft/overworld/region/r.0.0.mca");
        let ow_region_before = std::fs::read(&ow_region_path).unwrap();

        let mut nether = NativeDimensionRegionStorage::new(&canonical_dir, DimensionKey::TheNether, 42);
        nether.save_chunk(&external_sized_nether_chunk(0, 0, 0x4E45_5448)).unwrap();
        nether.flush().unwrap();
        let nether_region_path = canonical_dir.join("dimensions/minecraft/the_nether/region/r.0.0.mca");
        let nether_region_before = std::fs::read(&nether_region_path).unwrap();
        let sidecar = canonical_dir.join("dimensions/minecraft/the_nether/region")
            .join(crate::anvil::external_chunk_path(0, 0));
        let sidecar_before = std::fs::read(&sidecar).unwrap();
        assert!(!sidecar_before.is_empty());
        drop((overworld, nether));

        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("native_nether_external_chunk_cold_reopens_and_bad_sidecar_fails_closed")
            .arg("--nocapture")
            .env(CHILD_ROOT_ENV, &canonical_dir)
            .output()
            .expect("launch independent Nether external chunk reopen process");
        assert!(output.status.success(),
            "Nether .mcc cold reopen failed; preserved test world at {}\nstdout:\n{}\nstderr:\n{}",
            canonical_dir.display(), String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));

        // Missing and malformed external payloads must fail before either the
        // region file or the other dimension's region file can be rewritten.
        std::fs::remove_file(&sidecar).unwrap();
        let mut missing = NativeDimensionRegionStorage::new(&canonical_dir, DimensionKey::TheNether, 42);
        assert!(missing.load_chunk_checked(0, 0).is_err(), "missing .mcc must fail closed");
        assert_eq!(std::fs::read(&nether_region_path).unwrap(), nether_region_before);
        assert_eq!(std::fs::read(&ow_region_path).unwrap(), ow_region_before);

        std::fs::write(&sidecar, b"truncated external payload").unwrap();
        let mut damaged = NativeDimensionRegionStorage::new(&canonical_dir, DimensionKey::TheNether, 42);
        assert!(damaged.load_chunk_checked(0, 0).is_err(), "damaged .mcc must fail closed");
        assert_eq!(std::fs::read(&nether_region_path).unwrap(), nether_region_before);
        assert_eq!(std::fs::read(&ow_region_path).unwrap(), ow_region_before);
        remove_test_dir_safely(&canonical_dir);
    }

    #[test]
    fn native_dimension_loader_rejects_corrupt_palette_and_block_entities_without_rewriting_source() {
        use crate::nbt::Tag;

        fn corrupt(kind: &str) -> Compound {
            let mut root = nether_marker_chunk(0, 0, 42, crate::worldgen::AIR).to_full_chunk_nbt();
            match kind {
                "unknown_block_name" => {
                    let mut sections = match root.remove("sections").unwrap() {
                        Tag::List(sections) => sections,
                        _ => unreachable!(),
                    };
                    let mut section = match sections.remove(0) {
                        Tag::Compound(section) => section,
                        _ => unreachable!(),
                    };
                    let mut states = section.get_compound("block_states").unwrap().clone();
                    states.put_list("palette", vec![Tag::String("minecraft:not_registered".into())]);
                    states.remove("data");
                    section.put_compound("block_states", states);
                    sections.insert(0, Tag::Compound(section));
                    root.put_list("sections", sections);
                }
                "block_state_property_loss" => {
                    let mut sections = match root.remove("sections").unwrap() {
                        Tag::List(sections) => sections,
                        _ => unreachable!(),
                    };
                    let mut section = match sections.remove(0) {
                        Tag::Compound(section) => section,
                        _ => unreachable!(),
                    };
                    let mut states = section.get_compound("block_states").unwrap().clone();
                    let invalid = "minecraft:chest[facing=up,type=single,waterlogged=false]";
                    assert!(crate::state_props::parse_native_state_name(invalid).is_err(),
                        "fixture must use a genuinely invalid chest property value");
                    states.put_list("palette", vec![Tag::String(
                        invalid.into(),
                    )]);
                    states.remove("data");
                    section.put_compound("block_states", states);
                    sections.insert(0, Tag::Compound(section));
                    root.put_list("sections", sections);
                }
                "unknown_biome_name" => {
                    let mut sections = match root.remove("sections").unwrap() {
                        Tag::List(sections) => sections,
                        _ => unreachable!(),
                    };
                    let mut section = match sections.remove(0) {
                        Tag::Compound(section) => section,
                        _ => unreachable!(),
                    };
                    let mut biomes = section.get_compound("biomes").unwrap().clone();
                    biomes.put_list("palette", vec![Tag::String("minecraft:not_registered".into())]);
                    biomes.remove("data");
                    section.put_compound("biomes", biomes);
                    sections.insert(0, Tag::Compound(section));
                    root.put_list("sections", sections);
                }
                "palette_index" => {
                    let mut sections = match root.remove("sections").unwrap() {
                        Tag::List(sections) => sections,
                        _ => unreachable!(),
                    };
                    let mut section = match sections.remove(0) {
                        Tag::Compound(section) => section,
                        _ => unreachable!(),
                    };
                    let mut states = section.get_compound("block_states").unwrap().clone();
                    states.put_list("palette", vec![
                        Tag::String("minecraft:air".into()),
                        Tag::String("minecraft:stone".into()),
                    ]);
                    states.put_long_array("data", vec![0x2222_2222_2222_2222u64 as i64; 256]);
                    section.put_compound("block_states", states);
                    sections.insert(0, Tag::Compound(section));
                    root.put_list("sections", sections);
                }
                "section_outside_profile" => {
                    let mut sections = match root.remove("sections").unwrap() {
                        Tag::List(sections) => sections,
                        _ => unreachable!(),
                    };
                    let mut section = match sections.remove(0) {
                        Tag::Compound(section) => section,
                        _ => unreachable!(),
                    };
                    section.put_byte("Y", -1);
                    sections.insert(0, Tag::Compound(section));
                    root.put_list("sections", sections);
                }
                "malformed_block_entity" => {
                    root.put_list("block_entities", vec![Tag::Int(7)]);
                }
                "missing_block_entity_id" => {
                    let mut be = Compound::new();
                    be.put_int("x", 1).put_int("y", 64).put_int("z", 1);
                    root.put_list("block_entities", vec![Tag::Compound(be)]);
                }
                "missing_block_entity_coordinates" => {
                    let mut be = Compound::new();
                    be.put_string("id", "minecraft:chest").put_int("x", 1).put_int("z", 1);
                    root.put_list("block_entities", vec![Tag::Compound(be)]);
                }
                "block_entity_outside_chunk" => {
                    let mut be = Compound::new();
                    be.put_string("id", "minecraft:chest")
                        .put_int("x", 16).put_int("y", 64).put_int("z", 1);
                    root.put_list("block_entities", vec![Tag::Compound(be)]);
                }
                "block_entity_outside_profile" => {
                    let mut be = Compound::new();
                    be.put_string("id", "minecraft:chest")
                        .put_int("x", 1).put_int("y", -1).put_int("z", 1);
                    root.put_list("block_entities", vec![Tag::Compound(be)]);
                }
                "missing_data_version" => { root.remove(chunk_nbt::DATA_VERSION_TAG); }
                "wrong_data_version" => { root.put_int(chunk_nbt::DATA_VERSION_TAG, chunk_nbt::DATA_VERSION_26_3 - 1); }
                "wrong_data_version_type" => { root.put_string(chunk_nbt::DATA_VERSION_TAG, "5023"); }
                "non_full_status" => { root.put_string("Status", "features"); }
                "wrong_status_type" => { root.put_int("Status", 9); }
                "wrong_structures_type" => { root.put_string("structures", "not-a-compound"); }
                "non_empty_entities" => {
                    root.put_list("Entities", vec![Tag::Compound(Compound::new())]);
                }
                "non_empty_native_entities" => {
                    root.put_list("entities", vec![Tag::Compound(Compound::new())]);
                }
                "wrong_entities_type" => { root.put_int("Entities", 1); }
                "wrong_native_entities_type" => { root.put_int("entities", 1); }
                "unknown_root_field" => { root.put_int("future_field", 1); }
                "wrong_y_pos" => { root.put_int("yPos", 1); }
                "wrong_y_pos_type" => { root.put_string("yPos", "0"); }
                "wrong_inhabited_time_type" => { root.put_int("InhabitedTime", 1); }
                "wrong_light_on_type" => { root.put_int("isLightOn", 1); }
                "short_heightmap" => {
                    let mut maps = root.get_compound("Heightmaps").unwrap().clone();
                    maps.put_long_array("WORLD_SURFACE", vec![0; 36]);
                    root.put_compound("Heightmaps", maps);
                }
                "wrong_heightmap_type" => {
                    let mut maps = root.get_compound("Heightmaps").unwrap().clone();
                    maps.put_int("WORLD_SURFACE", 0);
                    root.put_compound("Heightmaps", maps);
                }
                "heightmap_value_exceeds_profile" => {
                    let mut values = vec![0u32; 256];
                    values[0] = 257;
                    let mut maps = root.get_compound("Heightmaps").unwrap().clone();
                    maps.put_long_array("WORLD_SURFACE", chunk_nbt::pack_values_to_longs(&values, 9));
                    root.put_compound("Heightmaps", maps);
                }
                _ => unreachable!(),
            }
            root
        }

        for kind in [
            "unknown_block_name",
            "block_state_property_loss",
            "unknown_biome_name",
            "palette_index",
            "section_outside_profile",
            "malformed_block_entity",
            "missing_block_entity_id",
            "missing_block_entity_coordinates",
            "block_entity_outside_chunk",
            "block_entity_outside_profile",
            "missing_data_version",
            "wrong_data_version",
            "wrong_data_version_type",
            "non_full_status",
            "wrong_status_type",
            "wrong_structures_type",
            "non_empty_entities",
            "non_empty_native_entities",
            "wrong_entities_type",
            "wrong_native_entities_type",
            "unknown_root_field",
            "wrong_y_pos",
            "wrong_y_pos_type",
            "wrong_inhabited_time_type",
            "wrong_light_on_type",
            "short_heightmap",
            "wrong_heightmap_type",
            "heightmap_value_exceeds_profile",
        ] {
            let root = temp_dir(&format!("native_strict_{kind}"));
            std::fs::create_dir_all(&root).unwrap();
            let region_root = root.join("dimensions/minecraft/the_nether/region");
            std::fs::create_dir_all(&region_root).unwrap();
            let mut region = RegionFile::new(crate::anvil::VERSION_DEFLATE);
            region.write_chunk(
                ChunkPos2D { x: 0, z: 0 },
                &chunk_nbt::chunk_bytes(&corrupt(kind)),
            ).unwrap();
            let path = region_root.join("r.0.0.mca");
            let bytes = region.to_file_bytes_checked().unwrap();
            std::fs::write(&path, &bytes).unwrap();

            let mut storage = NativeDimensionRegionStorage::new(&root, DimensionKey::TheNether, 42);
            let load_result = storage.load_chunk_checked(0, 0);
            assert!(load_result.is_err(), "{kind} must be rejected");
            if kind == "block_state_property_loss" {
                let error = load_result.unwrap_err();
                assert!(error.contains("invalid properties in Native block state"), "{error}");
            }
            assert_eq!(storage.chunks_loaded, 0, "{kind} must not be exposed as a loaded chunk");
            assert!(!storage.is_dirty(), "{kind} must not create dirty state");
            assert!(storage.regions.is_empty(), "failed validation must not cache the region");
            assert_eq!(std::fs::read(&path).unwrap(), bytes, "{kind} must not rewrite its source region");
            remove_test_dir_safely(&root);
        }
    }

    #[test]
    fn native_storage_canonicalizes_default_y_pos_and_status_for_each_profile() {
        let root = temp_dir("native_chunk_ypos_status");
        std::fs::create_dir_all(&root).unwrap();
        let canonical_temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let canonical_root = std::fs::canonicalize(&root).unwrap();
        assert_ne!(canonical_root, canonical_temp);
        assert!(canonical_root.starts_with(&canonical_temp));

        for (dimension, chunk, expected_y_pos) in [
            (
                DimensionKey::Overworld,
                generate_chunk(0, 0, 42),
                crate::terrain::DimensionProfile::OVERWORLD.min_y / 16,
            ),
            (
                DimensionKey::TheNether,
                nether_marker_chunk(0, 0, 42, AIR),
                crate::terrain::DimensionProfile::THE_NETHER.min_y / 16,
            ),
        ] {
            let initial_nbt = chunk.to_full_chunk_nbt();
            assert_eq!(initial_nbt.get_int("yPos"), None, "fixture should exercise Native's yPos default");
            assert_eq!(initial_nbt.get_string("Status"), Some("full"));

            let region_root = dimension.region_root(&canonical_root);
            std::fs::create_dir_all(&region_root).unwrap();
            let mut region = RegionFile::new(crate::anvil::DEFAULT_VERSION);
            region.write_chunk(
                chunk_slot(0, 0),
                &chunk_nbt::chunk_bytes(&initial_nbt),
            ).unwrap();
            let path = region_root.join("r.0.0.mca");
            std::fs::write(&path, region.to_file_bytes_checked().unwrap()).unwrap();

            let mut storage = NativeDimensionRegionStorage::new(&canonical_root, dimension, 42);
            let loaded = storage.load_chunk_checked(0, 0).unwrap()
                .expect("missing yPos uses the selected Native profile default");
            storage.save_chunk(&loaded).unwrap();
            storage.flush().unwrap();
            drop(storage);

            let mut file = std::fs::File::open(&path).unwrap();
            let saved_region = RegionFile::from_reader_checked(&mut file, crate::anvil::DEFAULT_VERSION).unwrap();
            let (_, saved_raw) = saved_region.read_chunk_checked(chunk_slot(0, 0)).unwrap().unwrap();
            let saved_nbt = chunk_nbt::chunk_from_bytes_native(&saved_raw).unwrap();
            assert_eq!(saved_nbt.get_int("yPos"), Some(expected_y_pos), "{dimension:?}");
            assert_eq!(saved_nbt.get_string("Status"), Some("minecraft:full"), "{dimension:?}");

            let mut reopened = NativeDimensionRegionStorage::new(&canonical_root, dimension, 42);
            assert!(reopened.load_chunk_checked(0, 0).unwrap().is_some(), "{dimension:?} cold reopen");
        }
        remove_test_dir_safely(&canonical_root);
    }

    #[test]
    fn legacy_world_storage_keeps_its_chunk_status_and_missing_y_pos_shape() {
        let root = temp_dir("legacy_chunk_ypos_status");
        std::fs::create_dir_all(region_dir(&root)).unwrap();
        let canonical_root = std::fs::canonicalize(&root).unwrap();
        let mut storage = WorldStorage::open(&canonical_root);
        storage.save_chunk(&generate_chunk(0, 0, 42)).unwrap();
        storage.flush().unwrap();

        let path = canonical_root.join("region/r.0.0.mca");
        let mut file = std::fs::File::open(path).unwrap();
        let region = RegionFile::from_reader_checked(&mut file, crate::anvil::DEFAULT_VERSION).unwrap();
        let (_, raw) = region.read_chunk_checked(chunk_slot(0, 0)).unwrap().unwrap();
        let chunk = chunk_nbt::chunk_from_bytes(&raw).unwrap();
        assert_eq!(chunk.get_string("Status"), Some("full"));
        assert_eq!(chunk.get_int("yPos"), None);
        remove_test_dir_safely(&canonical_root);
    }

    #[test]
    fn native_structures_survive_storage_edit_save_and_cold_reopen() {
        use crate::nbt::{NativeList, Tag};

        let dir = temp_dir("native_structures_cold_reopen");
        std::fs::create_dir_all(&dir).unwrap();
        let canonical_temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let root = std::fs::canonicalize(&dir).unwrap();
        assert_ne!(root, canonical_temp);
        assert!(root.starts_with(&canonical_temp));

        let mut structures = Compound::new();
        let mut start = Compound::new();
        start.put_string("id", "minecraft:fortress");
        start.put_int_array("BB", vec![0, 20, 0, 20, 60, 20]);
        let mut child = Compound::new();
        child.put_string("id", "minecraft:bridge");
        child.put_string("future_child_field", "preserve exactly");
        start.put("Children", Tag::NativeList(
            NativeList::new(crate::nbt::TAG_COMPOUND, vec![Tag::Compound(child)]).unwrap(),
        ));
        start.put("empty_future_children", Tag::NativeList(
            NativeList::new(crate::nbt::TAG_COMPOUND, Vec::new()).unwrap(),
        ));
        let mut literal_empty_key = Compound::new();
        literal_empty_key.put_string("", "literal" );
        start.put("literal_empty_key_child", Tag::NativeList(
            NativeList::new(crate::nbt::TAG_COMPOUND, vec![Tag::Compound(literal_empty_key)]).unwrap(),
        ));
        let mut starts = Compound::new();
        starts.put_compound("minecraft:fortress", start);
        let mut references = Compound::new();
        references.put_long_array("minecraft:fortress", vec![0x1234_5678, -9]);
        let mut opaque_future = Compound::new();
        opaque_future.put_byte_array("opaque", vec![0, 1, 127, -1]);
        opaque_future.put("typed_empty_strings", Tag::NativeList(
            NativeList::new(crate::nbt::TAG_STRING, Vec::new()).unwrap(),
        ));
        structures.put_compound("starts", starts);
        structures.put_compound("References", references);
        structures.put_compound("future_native_field", opaque_future);

        let netherrack = crate::blocks::BlockRegistry::builtin()
            .id_of("netherrack")
            .expect("registered netherrack block") as u32;
        let mut chunk = nether_marker_chunk(0, 0, 42, netherrack);
        chunk.native_structures = Some(structures.clone());
        {
            let mut storage = NativeDimensionRegionStorage::new(&root, DimensionKey::TheNether, 42);
            storage.save_chunk(&chunk).unwrap();
            storage.flush().unwrap();
        }

        let mut storage = NativeDimensionRegionStorage::new(&root, DimensionKey::TheNether, 42);
        let mut loaded = storage.load_chunk_checked(0, 0).unwrap().unwrap();
        assert_eq!(loaded.native_structures.as_ref(), Some(&structures));
        loaded.set_block_in_section(2, 100, 3, crate::worldgen::SAND);
        storage.save_chunk(&loaded).unwrap();
        storage.flush().unwrap();
        drop(storage);

        let mut reopened = NativeDimensionRegionStorage::new(&root, DimensionKey::TheNether, 42);
        let cold = reopened.load_chunk_checked(0, 0).unwrap().unwrap();
        assert_eq!(cold.native_structures.as_ref(), Some(&structures));
        assert_eq!(cold.sections[6].get(2, 4, 3), crate::worldgen::SAND);
        drop(reopened);
        remove_test_dir_safely(&root);
    }

    #[test]
    fn staging_temp_collisions_retry_without_truncating_or_removing_existing_files() {
        let dir = temp_dir("staging_temp_collision");
        std::fs::create_dir_all(&dir).unwrap();
        let sequence = std::sync::atomic::AtomicU64::new(700);

        let region_target = dir.join("r.0.0.mca");
        let region_collision = dir.join(format!(".r.0.0.mca.{}.700.tmp", std::process::id()));
        std::fs::write(&region_collision, b"stale region temp owned by prior attempt").unwrap();
        let (region_temp, mut region_file) = create_staging_temp_with_sequence(&region_target, true, &sequence).unwrap();
        assert_eq!(region_temp, dir.join(format!(".r.0.0.mca.{}.701.tmp", std::process::id())),
            "region helper must skip the actual collided sequence candidate");
        std::io::Write::write_all(&mut region_file, b"new region staging bytes").unwrap();
        region_file.sync_all().unwrap();
        drop(region_file);
        assert_eq!(std::fs::read(&region_collision).unwrap(), b"stale region temp owned by prior attempt");
        assert_eq!(std::fs::read(&region_temp).unwrap(), b"new region staging bytes");

        let sidecar_target = dir.join("c.0.0.mcc");
        let sidecar_collision_n = sequence.load(std::sync::atomic::Ordering::Relaxed);
        let sidecar_collision = dir.join(format!(".c.0.0.mcc.{}.{}.tmp", std::process::id(), sidecar_collision_n));
        std::fs::write(&sidecar_collision, b"stale sidecar temp owned by prior attempt").unwrap();
        let (sidecar_temp, mut sidecar_file) = create_staging_temp_with_sequence(&sidecar_target, false, &sequence).unwrap();
        assert_eq!(sidecar_temp, dir.join(format!(".c.0.0.mcc.{}.{}.tmp", std::process::id(), sidecar_collision_n + 1)),
            "sidecar helper must skip the actual collided sequence candidate");
        std::io::Write::write_all(&mut sidecar_file, b"new sidecar staging bytes").unwrap();
        sidecar_file.sync_all().unwrap();
        drop(sidecar_file);
        assert_eq!(std::fs::read(&sidecar_collision).unwrap(), b"stale sidecar temp owned by prior attempt");
        assert_eq!(std::fs::read(&sidecar_temp).unwrap(), b"new sidecar staging bytes");

        std::fs::remove_file(region_temp).unwrap();
        std::fs::remove_file(sidecar_temp).unwrap();
        assert_eq!(std::fs::read(&region_collision).unwrap(), b"stale region temp owned by prior attempt");
        assert_eq!(std::fs::read(&sidecar_collision).unwrap(), b"stale sidecar temp owned by prior attempt");
        remove_test_dir_safely(&dir);
    }

    #[test]
    fn existing_external_chunk_replacement_flushes_and_cold_reopens() {
        let dir = temp_dir("external_chunk_replace");
        let mut storage = WorldStorage::open(&dir);
        storage.save_chunk(&external_sized_world_chunk(2, 3, 0x1234_5678)).unwrap();
        storage.flush().unwrap();
        let sidecar = storage.overworld_region_root().join(crate::anvil::external_chunk_path(2, 3));
        let old_payload = std::fs::read(&sidecar).unwrap();
        drop(storage);

        let mut storage = WorldStorage::open(&dir);
        let (_, was_external) = storage.load_chunk_checked_with_source(2, 3).unwrap().unwrap();
        assert!(was_external);
        storage.save_chunk(&external_sized_world_chunk(2, 3, 0x8765_4321)).unwrap();
        storage.flush().unwrap();
        let new_payload = std::fs::read(&sidecar).unwrap();
        assert_ne!(new_payload, old_payload, "replacement must install the new compressed payload");
        drop(storage);

        let mut reopened = WorldStorage::open(&dir);
        let (loaded, was_external) = reopened.load_chunk_checked_with_source(2, 3).unwrap().unwrap();
        assert!(was_external);
        assert_eq!((loaded.x, loaded.z), (2, 3));
        assert_eq!(external_test_payload_len(&loaded), 1_100_000);
        drop(reopened);
        remove_test_dir_safely(&dir);
    }

    #[test]
    fn external_to_inline_replacement_installs_region_before_removing_sidecar() {
        let dir = temp_dir("external_to_inline");
        let mut storage = WorldStorage::open(&dir);
        storage.save_chunk(&external_sized_world_chunk(2, 3, 0x1234_5678)).unwrap();
        storage.flush().unwrap();
        let sidecar = storage.overworld_region_root().join(crate::anvil::external_chunk_path(2, 3));
        assert!(sidecar.exists());

        storage.save_chunk(&generate_chunk(2, 3, 42)).unwrap();
        storage.flush().unwrap();
        assert!(!sidecar.exists(), "old sidecar is removed after the inline region install");
        drop(storage);

        let mut reopened = WorldStorage::open(&dir);
        let (loaded, external) = reopened.load_chunk_checked_with_source(2, 3).unwrap().unwrap();
        assert!(!external);
        assert_eq!((loaded.x, loaded.z), (2, 3));
        drop(reopened);
        remove_test_dir_safely(&dir);
    }

    #[test]
    fn failed_external_install_keeps_region_unwritten_and_retries() {
        let dir = temp_dir("external_sidecar_install_failure");
        let mut storage = WorldStorage::open(&dir);
        storage.save_chunk(&external_sized_world_chunk(2, 3, 0x1234_5678)).unwrap();
        let region_path = storage.region_path(region_of(2, 3));
        let sidecar = storage.overworld_region_root().join(crate::anvil::external_chunk_path(2, 3));
        std::fs::create_dir(&sidecar).unwrap();
        let marker = sidecar.join("preserve-me");
        std::fs::write(&marker, b"existing target tree").unwrap();

        assert!(storage.flush().is_err(), "sidecar directory must block atomic file replacement");
        assert!(!region_path.exists(), "region stub must not be installed before its sidecar");
        assert_eq!(std::fs::read(&marker).unwrap(), b"existing target tree");
        assert!(storage.dirty.contains_key(&region_of(2, 3)));

        std::fs::remove_file(&marker).unwrap();
        std::fs::remove_dir(&sidecar).unwrap();
        storage.flush().unwrap();
        drop(storage);
        let mut reopened = WorldStorage::open(&dir);
        assert!(reopened.load_chunk_checked_with_source(2, 3).unwrap().unwrap().1);
        drop(reopened);
        remove_test_dir_safely(&dir);
    }

    #[test]
    fn failed_region_install_leaves_external_sidecar_orphan_and_retries() {
        let dir = temp_dir("external_region_install_failure");
        let mut storage = WorldStorage::open(&dir);
        storage.save_chunk(&external_sized_world_chunk(2, 3, 0x1234_5678)).unwrap();
        let region_path = storage.region_path(region_of(2, 3));
        let sidecar = storage.overworld_region_root().join(crate::anvil::external_chunk_path(2, 3));
        std::fs::create_dir(&region_path).unwrap();
        let marker = region_path.join("preserve-me");
        std::fs::write(&marker, b"existing target tree").unwrap();

        assert!(storage.flush().is_err(), "region directory must block atomic region replacement");
        assert!(sidecar.metadata().unwrap().len() > 0, "sidecar installation precedes region install");
        assert_eq!(std::fs::read(&marker).unwrap(), b"existing target tree");
        assert!(storage.dirty.contains_key(&region_of(2, 3)));

        std::fs::remove_file(&marker).unwrap();
        std::fs::remove_dir(&region_path).unwrap();
        storage.flush().unwrap();
        drop(storage);
        let mut reopened = WorldStorage::open(&dir);
        assert!(reopened.load_chunk_checked_with_source(2, 3).unwrap().unwrap().1);
        drop(reopened);
        remove_test_dir_safely(&dir);
    }

    #[test]
    fn failed_region_install_after_external_replacement_keeps_new_sidecar_visible_and_retries() {
        let dir = temp_dir("external_replace_region_failure");
        let mut storage = WorldStorage::open(&dir);
        storage.save_chunk(&external_sized_world_chunk(2, 3, 0x1234_5678)).unwrap();
        storage.flush().unwrap();
        let region_path = storage.region_path(region_of(2, 3));
        let old_region_backup = region_path.with_extension("mca.backup");
        let sidecar = storage.overworld_region_root().join(crate::anvil::external_chunk_path(2, 3));
        let old_sidecar = std::fs::read(&sidecar).unwrap();

        let replacement = external_sized_world_chunk(2, 3, 0x8765_4321);
        storage.save_chunk(&replacement).unwrap();
        std::fs::rename(&region_path, &old_region_backup).unwrap();
        std::fs::create_dir(&region_path).unwrap();
        let marker = region_path.join("preserve-me");
        std::fs::write(&marker, b"block region replacement").unwrap();

        assert!(storage.flush().is_err());
        assert_ne!(std::fs::read(&sidecar).unwrap(), old_sidecar,
            "sidecar replacement happens before region installation");
        assert!(storage.dirty.contains_key(&region_of(2, 3)));

        std::fs::remove_file(&marker).unwrap();
        std::fs::remove_dir(&region_path).unwrap();
        std::fs::rename(&old_region_backup, &region_path).unwrap();
        let mut reopened_before_retry = WorldStorage::open(&dir);
        let (visible, was_external) = reopened_before_retry
            .load_chunk_checked_with_source(2, 3).unwrap().unwrap();
        assert!(was_external);
        assert_eq!((visible.x, visible.z), (2, 3));
        assert_eq!(
            external_test_payload_bytes(&visible),
            external_test_payload_bytes(&replacement),
            "the still-old mca header exposes the newly replaced sidecar payload"
        );
        drop(reopened_before_retry);

        storage.flush().unwrap();
        assert!(!storage.dirty.contains_key(&region_of(2, 3)));
        drop(storage);
        let mut reopened = WorldStorage::open(&dir);
        let (loaded, was_external) = reopened.load_chunk_checked_with_source(2, 3).unwrap().unwrap();
        assert!(was_external);
        assert_eq!(external_test_payload_len(&loaded), 1_100_000);
        drop(reopened);
        remove_test_dir_safely(&dir);
    }

    #[test]
    fn partial_multi_region_flush_retries_without_losing_external_changes() {
        let dir = temp_dir("external_partial_batch_retry");
        let mut storage = WorldStorage::open(&dir);
        let first_chunk = external_sized_world_chunk(2, 3, 0x1234_5678);
        let second_chunk = external_sized_world_chunk(34, 3, 0x8765_4321);
        storage.save_chunk(&first_chunk).unwrap();
        storage.save_chunk(&second_chunk).unwrap();
        let first_region = storage.region_path(region_of(2, 3));
        let second_region = storage.region_path(region_of(34, 3));
        std::fs::create_dir(&second_region).unwrap();
        let marker = second_region.join("preserve-me");
        std::fs::write(&marker, b"block second region replacement").unwrap();

        assert!(storage.flush().is_err());
        assert!(first_region.is_file(), "earlier region is committed before the later region fails");
        assert!(storage.dirty.contains_key(&region_of(2, 3)));
        assert!(storage.dirty.contains_key(&region_of(34, 3)));

        std::fs::remove_file(&marker).unwrap();
        std::fs::remove_dir(&second_region).unwrap();
        storage.flush().unwrap();
        assert!(storage.dirty.is_empty());
        drop(storage);

        let mut reopened = WorldStorage::open(&dir);
        for (x, expected) in [(2, &first_chunk), (34, &second_chunk)] {
            let (loaded, was_external) = reopened.load_chunk_checked_with_source(x, 3).unwrap().unwrap();
            assert!(was_external);
            assert_eq!((loaded.x, loaded.z), (x, 3));
            assert_eq!(
                external_test_payload_bytes(&loaded),
                external_test_payload_bytes(expected)
            );
        }
        drop(reopened);
        remove_test_dir_safely(&dir);
    }

    #[test]
    fn failed_obsolete_sidecar_cleanup_keeps_inline_chunk_readable_and_retries() {
        let dir = temp_dir("external_sidecar_cleanup_failure");
        let mut storage = WorldStorage::open(&dir);
        storage.save_chunk(&external_sized_world_chunk(2, 3, 0x1234_5678)).unwrap();
        storage.flush().unwrap();
        let region_path = storage.region_path(region_of(2, 3));
        let sidecar = storage.overworld_region_root().join(crate::anvil::external_chunk_path(2, 3));
        std::fs::remove_file(&sidecar).unwrap();
        std::fs::create_dir(&sidecar).unwrap();
        let marker = sidecar.join("preserve-me");
        std::fs::write(&marker, b"orphan target tree").unwrap();

        storage.save_chunk(&generate_chunk(2, 3, 42)).unwrap();
        assert!(storage.flush().is_err(), "obsolete sidecar directory cannot be removed as a file");
        assert!(region_path.exists(), "inline mca update is committed before sidecar cleanup");
        assert_eq!(std::fs::read(&marker).unwrap(), b"orphan target tree");
        assert!(storage.dirty.contains_key(&region_of(2, 3)));
        let mut reopened = WorldStorage::open(&dir);
        let (loaded, external) = reopened.load_chunk_checked_with_source(2, 3).unwrap().unwrap();
        assert!(!external);
        assert_eq!((loaded.x, loaded.z), (2, 3));
        drop(reopened);

        std::fs::remove_file(&marker).unwrap();
        std::fs::remove_dir(&sidecar).unwrap();
        storage.flush().unwrap();
        drop(storage);
        let mut cold = WorldStorage::open(&dir);
        assert!(!cold.load_chunk_checked_with_source(2, 3).unwrap().unwrap().1);
        drop(cold);
        remove_test_dir_safely(&dir);
    }

    #[test]
    fn failed_atomic_region_install_leaves_existing_target_tree_untouched() {
        let dir = temp_dir("region_install_failure");
        let mut storage = WorldStorage::open(&dir);
        storage.save_chunk(&generate_chunk(0, 0, 42)).unwrap();
        let region_path = storage.region_path(region_of(0, 0));
        std::fs::create_dir(&region_path).unwrap();
        let marker = region_path.join("original-region-marker");
        let original = b"keep existing target contents";
        std::fs::write(&marker, original).unwrap();

        assert!(storage.flush().is_err());
        assert_eq!(std::fs::read(&marker).unwrap(), original);
        assert!(region_path.is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sparse_large_region_streams_load_save_and_cold_reopen() {
        use std::io::{Seek, SeekFrom, Write};
        let dir = temp_dir("sparse_large_region_stream");
        std::fs::create_dir_all(&dir).unwrap();
        let mut storage = WorldStorage::open(&dir);
        let mut fixture = RegionFile::new(DEFAULT_VERSION);
        let original_chunk = generate_chunk(0, 0, 42);
        let original_payload = chunk_nbt::chunk_bytes(&original_chunk.to_full_chunk_nbt());
        fixture.write_inline_chunk(chunk_slot(0, 0), &original_payload).unwrap();
        let compact = fixture.to_file_bytes_checked().unwrap();
        let old_offset = u32::from_be_bytes(compact[0..4].try_into().unwrap());
        let old_start = (old_offset >> 8) as usize;
        let sector_count = (old_offset & 0xff) as usize;
        let high_start = 1100usize; // above 4 MiB while safely inside the 24-bit index
        let logical_len = (high_start + sector_count) as u64 * crate::anvil::SECTOR_BYTES as u64;
        let path = storage.region_path((0, 0));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut file = std::fs::OpenOptions::new().create_new(true).read(true).write(true).open(&path).unwrap();
        ensure_sparse_region_file(&file).expect("test filesystem must support sparse staging");
        let mut header = compact[..8192].to_vec();
        header[0..4].copy_from_slice(&(((high_start as u32) << 8) | sector_count as u32).to_be_bytes());
        file.write_all(&header).unwrap();
        file.seek(SeekFrom::Start(high_start as u64 * crate::anvil::SECTOR_BYTES as u64)).unwrap();
        let src = old_start * crate::anvil::SECTOR_BYTES;
        file.write_all(&compact[src..src + sector_count * crate::anvil::SECTOR_BYTES]).unwrap();
        file.set_len(logical_len).unwrap();
        file.sync_all().unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() > 4 * 1024 * 1024);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let allocated = std::fs::metadata(&path).unwrap().blocks() * 512;
            assert!(allocated < 1024 * 1024, "test fixture did not use sparse storage: {allocated} allocated bytes");
        }
        drop(file);

        let loaded = storage.load_chunk_checked(0, 0).unwrap().expect("high sector chunk");
        assert_eq!(loaded.level_chunk_payload(), original_chunk.level_chunk_payload());
        storage.save_chunk(&generate_chunk(1, 0, 42)).unwrap();
        storage.flush().unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() >= logical_len);
        drop(storage);

        let mut reopened = WorldStorage::open(&dir);
        let high = reopened.load_chunk_checked(0, 0).unwrap().expect("high sector chunk after cold reopen");
        let other = reopened.load_chunk_checked(1, 0).unwrap().expect("independently saved chunk");
        assert_eq!(high.level_chunk_payload(), original_chunk.level_chunk_payload());
        assert_eq!((other.x, other.z), (1, 0));
        drop(reopened);
        remove_test_dir_safely(&dir);
    }

    #[test]
    fn native_worldgen_seed_reaches_world_and_corruption_never_rewrites_level() {
        let dir = temp_dir("native_worldgen_consumer");
        let storage = WorldStorage::try_open_with_seed(&dir, -987654321).unwrap();
        drop(storage);
        let world = crate::block_interaction::BlockWorld::try_with_storage_context(
            7, &dir, std::sync::Arc::default(),
        ).unwrap();
        assert_eq!(world.seed as i64, -987654321);
        drop(world);
        let level_path = dir.join("level.dat");
        let before = std::fs::read(&level_path).unwrap();
        let sidecar = crate::world_gen_saved_data::sidecar_path(&dir);
        std::fs::write(&sidecar, b"broken saved data").unwrap();
        assert!(WorldStorage::try_open_with_seed(&dir, 7).is_err());
        assert_eq!(std::fs::read(&level_path).unwrap(), before);
        assert_eq!(std::fs::read(&sidecar).unwrap(), b"broken saved data");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn native_worldgen_plan_reaches_generation_and_rejects_changed_settings_before_writes() {
        let dir = temp_dir("native_worldgen_plan_consumer");
        let storage = WorldStorage::try_open_with_seed(&dir, 42).unwrap();
        drop(storage);
        let mut world = crate::block_interaction::BlockWorld::try_with_storage_context(
            7, &dir, std::sync::Arc::default(),
        ).unwrap();
        let planned = world.try_chunk_generation_job_if_missing(0, 0).unwrap().unwrap();
        assert_eq!(world.seed as i64, 42, "existing sidecar seed must override the creation seed");
        assert_eq!(planned.seed, world.seed);
        assert_eq!(planned.plan.overworld_noise_settings, "minecraft:overworld");
        let expected = planned.generate();
        assert_eq!(expected.sections.len(), 24);
        let generated = world.try_get_or_generate(0, 0).unwrap();
        assert_eq!(generated.x, expected.x);
        assert_eq!(generated.z, expected.z);
        assert_eq!(generated.seed, expected.seed);
        assert_eq!(generated.heightmaps, expected.heightmaps);
        for (actual_section, expected_section) in generated.sections.iter().zip(&expected.sections) {
            assert_eq!(actual_section.blocks, expected_section.blocks);
            assert_eq!(actual_section.biomes, expected_section.biomes);
            assert_eq!(actual_section.sky_light, expected_section.sky_light);
            assert_eq!(actual_section.block_light, expected_section.block_light);
        }
        drop(world);

        let sidecar = crate::world_gen_saved_data::sidecar_path(&dir);
        let saved = crate::world_gen_saved_data::WorldGenSavedData::read(&sidecar).unwrap();
        let mut root = saved.root().clone();
        let mut data = root.get_compound("data").unwrap().clone();
        let mut dimensions = data.get_compound("dimensions").unwrap().clone();
        let mut overworld = dimensions.get_compound("minecraft:overworld").unwrap().clone();
        let mut generator = overworld.get_compound("generator").unwrap().clone();
        generator.put_string("settings", "minecraft:nether");
        overworld.put_compound("generator", generator);
        dimensions.put_compound("minecraft:overworld", overworld);
        data.put_compound("dimensions", dimensions);
        root.put_compound("data", data);
        let raw = crate::nbt::to_bytes(&root, "");
        crate::world_gen_saved_data::WorldGenSavedData::from_root(root, raw)
            .unwrap()
            .save(&sidecar)
            .unwrap();
        let level_before = std::fs::read(dir.join("level.dat")).unwrap();
        let sidecar_before = std::fs::read(&sidecar).unwrap();
        let error = crate::block_interaction::BlockWorld::try_with_storage_context(
            7, &dir, std::sync::Arc::default(),
        ).err().expect("changed worldgen settings must be rejected");
        assert!(error.contains("unsupported noise settings"), "{error}");
        assert_eq!(std::fs::read(dir.join("level.dat")).unwrap(), level_before);
        assert_eq!(std::fs::read(&sidecar).unwrap(), sidecar_before);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn native_flat_chunks_reopen_with_overworld_sections_and_saved_sidecar_authority() {
        use crate::world_gen_saved_data::WorldPreset;
        let dir = temp_dir("native_flat_reopen");
        let mut storage = WorldStorage::try_open_with_seed_and_preset(&dir, 1234, WorldPreset::Flat).unwrap();
        let mut chunk = crate::worldgen::generate_flat_chunk(0, 0, 1234);
        chunk.set_block_in_section(4, 100, 5, crate::worldgen::STONE);
        storage.save_chunk(&chunk).unwrap();
        storage.flush().unwrap();
        drop(storage);

        let mut reopened = WorldStorage::try_open_with_seed(&dir, 99).unwrap();
        assert_eq!(reopened.level.seed, 1234);
        assert_eq!(reopened.level.shared_spawn, SharedSpawn {
            dimension: "minecraft:overworld".to_string(),
            x: 8, y: -60, z: 8, yaw: 0.0, pitch: 0.0,
        });
        let loaded = reopened.load_chunk_checked(0, 0).unwrap().unwrap();
        assert_eq!(loaded.sections[0].y, -4);
        assert_eq!(loaded.sections[23].y, 19);
        assert_eq!(loaded.block_at(4, -61, 5), crate::worldgen::GRASS_BLOCK);
        assert_eq!(loaded.block_at(4, 100, 5), crate::worldgen::STONE);
        assert_eq!(loaded.height_surface(4, 5), 101);
        assert_eq!(loaded.biome_at(4, 100, 5), crate::worldgen::BIOME_PLAINS);
        drop(reopened);

        let saved = crate::world_gen_saved_data::WorldGenSavedData::read(
            &crate::world_gen_saved_data::sidecar_path(&dir),
        ).unwrap();
        let mut root = saved.root().clone();
        let mut data = root.get_compound("data").unwrap().clone();
        let mut dimensions = data.get_compound("dimensions").unwrap().clone();
        let mut overworld = dimensions.get_compound("minecraft:overworld").unwrap().clone();
        let mut generator = overworld.get_compound("generator").unwrap().clone();
        let mut settings = generator.get_compound("settings").unwrap().clone();
        settings.put_byte("features", 1);
        generator.put_compound("settings", settings);
        overworld.put_compound("generator", generator);
        dimensions.put_compound("minecraft:overworld", overworld);
        data.put_compound("dimensions", dimensions);
        root.put_compound("data", data);
        let raw = crate::nbt::to_bytes(&root, "");
        crate::world_gen_saved_data::WorldGenSavedData::from_root(root, raw)
            .unwrap().save(&crate::world_gen_saved_data::sidecar_path(&dir)).unwrap();
        let level_before = std::fs::read(dir.join("level.dat")).unwrap();
        let sidecar_before = std::fs::read(crate::world_gen_saved_data::sidecar_path(&dir)).unwrap();
        let error = WorldStorage::try_open_with_seed(&dir, 99).err().expect("custom flat must fail closed");
        assert!(error.contains("unsupported flat settings features"), "{error}");
        assert_eq!(std::fs::read(dir.join("level.dat")).unwrap(), level_before);
        assert_eq!(std::fs::read(crate::world_gen_saved_data::sidecar_path(&dir)).unwrap(), sidecar_before);

        let normal_dir = temp_dir("native_normal_overrides_requested_flat");
        WorldStorage::try_open_with_seed(&normal_dir, 42).unwrap();
        let normal = WorldStorage::try_open_with_seed_and_preset(&normal_dir, 42, WorldPreset::Flat).unwrap();
        assert_eq!(normal.dimension_profile, crate::terrain::DimensionProfile::OVERWORLD);
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(normal_dir);
    }

    #[test]
    fn legacy_project_seed_migrates_but_missing_native_settings_fails_closed() {
        let dir = temp_dir("legacy_worldgen_migration");
        std::fs::create_dir_all(&dir).unwrap();
        let mut root = level_data_to_nbt(&LevelData::default()).unwrap();
        let mut data = root.get_compound("Data").unwrap().clone();
        let mut legacy = Compound::new();
        legacy.put_long("seed", -12345);
        legacy.put_bool("generate_features", true);
        legacy.put_bool("bonus_chest", false);
        legacy.put_compound("dimensions", Compound::new());
        data.put_compound("WorldGenSettings", legacy);
        root.put_compound("Data", data);
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut encoder, &nbt::to_bytes(&root, "")).unwrap();
        std::fs::write(dir.join("level.dat"), encoder.finish().unwrap()).unwrap();
        let storage = WorldStorage::try_open_with_seed(&dir, 42).unwrap();
        assert_eq!(storage.level.seed, -12345);
        assert_eq!(crate::world_gen_saved_data::WorldGenSavedData::read(
            &crate::world_gen_saved_data::sidecar_path(&dir)).unwrap().seed(), -12345);
        drop(storage);
        // A native-style level without a saved-data file has no proven seed.
        let native_root = level_data_to_nbt(&LevelData::default()).unwrap();
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut encoder, &nbt::to_bytes(&native_root, "")).unwrap();
        let bytes = encoder.finish().unwrap();
        std::fs::write(dir.join("level.dat"), &bytes).unwrap();
        std::fs::remove_file(crate::world_gen_saved_data::sidecar_path(&dir)).unwrap();
        assert!(WorldStorage::try_open_with_seed(&dir, 42).is_err());
        assert_eq!(std::fs::read(dir.join("level.dat")).unwrap(), bytes);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unknown_orb_dimension_fails_world_open_without_rewriting_sidecar() {
        use std::io::Write;
        let dir=temp_dir("orb_invalid_dimension");
        let orb=crate::xp_orb::ExperienceOrb::new(4,(8.5,100.0,8.5),7);
        let mut root=crate::xp_orb::experience_orbs_to_nbt(&[orb]);
        let mut entry=match root.get_list("ExperienceOrbs").unwrap()[0].clone() {
            Tag::Compound(tag)=>tag, _=>panic!("orb must be compound"),
        };
        entry.put_string("codex:dimension","example:moon");
        root.put_list("ExperienceOrbs",vec![Tag::Compound(entry)]);
        let bytes=crate::nbt::to_bytes_checked(&root,"").unwrap();
        let mut encoder=flate2::write::GzEncoder::new(Vec::new(),flate2::Compression::default());
        encoder.write_all(&bytes).unwrap(); let bytes=encoder.finish().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let path=dir.join("experience_orbs.dat"); std::fs::write(&path,&bytes).unwrap();
        let result=crate::block_interaction::BlockWorld::try_with_storage_context(42,&dir,std::sync::Arc::default());
        assert!(result.is_err()); assert_eq!(std::fs::read(&path).unwrap(),bytes);
        let _=std::fs::remove_dir_all(dir);
    }

    #[test]
    fn experience_orb_sidecar_round_trips_persistent_fields_after_reopen() {
        let dir = temp_dir("experience_orbs");
        let storage = WorldStorage::open_with_seed(&dir, 42);
        let mut orb = crate::xp_orb::ExperienceOrb::new(91, (1.25, 65.5, -3.75), 7);
        orb.count = 3;
        orb.age = 1234;
        orb.vx = 0.125;
        orb.vy = -0.25;
        orb.vz = 0.5;
        orb.on_ground = true;
        orb.last_sent = (1.0, 65.0, -4.0);
        orb.sync_ticks = 17;
        let mut expired = crate::xp_orb::ExperienceOrb::new(92, (0.0, 65.0, 0.0), 1);
        expired.age = crate::xp_orb::LIFETIME;

        storage.save_experience_orbs(&[orb, expired]).expect("save XP orbs");
        drop(storage);

        let reopened = WorldStorage::open_with_seed(&dir, 999);
        let saved = WorldStorage::load_experience_orbs(&dir);
        assert_eq!(reopened.level.seed, 42);
        assert_eq!(saved.len(), 1, "expired orbs are not persisted");
        let persisted = saved[0];
        assert_eq!(persisted.value, 7);
        assert_eq!(persisted.count, 3);
        assert_eq!(persisted.age, 1234);
        assert_eq!(persisted.pos, (1.25, 65.5, -3.75));
        assert_eq!(persisted.movement, (0.125, -0.25, 0.5));
        assert!(persisted.on_ground);

        let restored = persisted.into_runtime(501);
        assert_eq!(restored.id, 501, "runtime ids are assigned on reload");
        assert_eq!(restored.last_sent, persisted.pos);
        assert_eq!(restored.sync_ticks, 0, "sync phase restarts with the entity");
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

    // -------------------------------------------------------------------
    // E72: playerdata
    // -------------------------------------------------------------------

    fn inventory_with(items: &[(usize, u32, u32, u32)], selected: usize) -> crate::inventory::PlayerInventory {
        let mut inv = crate::inventory::PlayerInventory::new();
        for (slot, item, count, damage) in items {
            inv.set_slot(*slot, crate::inventory::Stack::damaged(*item, *count, *damage));
        }
        inv.set_selected(selected);
        inv
    }

    fn stored(inventory: crate::inventory::PlayerInventory) -> StoredPlayer {
        StoredPlayer {
            inventory, vitals: Vitals::default(),
            ..StoredPlayer::default()
        }
    }

    fn item(name: &str) -> u32 {
        crate::items::item_registry().id_of(name).unwrap_or_else(|| panic!("{name}")) as u32
    }

    #[test]
    fn uuid_playerdata_isolated_from_names_and_other_uuids() {
        let dir = temp_dir("uuid_playerdata_identity");
        let uuid_a = [0x11; 16];
        let uuid_b = [0x22; 16];
        let stone = item("stone");
        let dirt = item("dirt");
        let legacy_name_path = dir.join("playerdata/SharedName.dat");
        {
            let mut storage = WorldStorage::open(&dir);
            let mut legacy = crate::inventory::PlayerInventory::new();
            legacy.set_slot(0, crate::inventory::Stack::of(stone, 9));
            storage.save_player("SharedName", &stored(legacy)).unwrap();
            let legacy_before = std::fs::read(&legacy_name_path).unwrap();

            let mut inventory_a = crate::inventory::PlayerInventory::new();
            inventory_a.set_slot(0, crate::inventory::Stack::of(stone, 3));
            storage.save_player_uuid(&uuid_a, &stored(inventory_a.clone())).unwrap();
            storage.save_player_uuid(&uuid_a, &stored(inventory_a)).unwrap();
            let mut inventory_b = crate::inventory::PlayerInventory::new();
            inventory_b.set_slot(0, crate::inventory::Stack::of(dirt, 5));
            storage.save_player_uuid(&uuid_b, &stored(inventory_b)).unwrap();

            assert_eq!(storage.load_player_uuid_checked(&uuid_a).unwrap().unwrap().inventory.slot(0).count, 3);
            assert_eq!(storage.load_player_uuid_checked(&uuid_b).unwrap().unwrap().inventory.slot(0).count, 5);
            assert!(storage.load_player_uuid_checked(&[0x33; 16]).unwrap().is_none(),
                "a different UUID must not discover a same-name legacy file");
            assert_eq!(std::fs::read(&legacy_name_path).unwrap(), legacy_before,
                "UUID writes must leave a legacy same-name file untouched");
        }
        assert!(legacy_name_path.exists(), "UUID saves leave legacy name files in place");
        assert!(!dir.join("playerdata/SharedName.dat_old").exists(),
            "UUID saves do not create or rotate legacy name backups");
        assert!(dir.join(format!("playerdata/{}.dat", uuid_to_string(&uuid_a))).exists());
        assert!(dir.join(format!("playerdata/{}.dat_old", uuid_to_string(&uuid_a))).exists(),
            "the UUID path retains Native's same-identity rollback file");
        assert!(dir.join(format!("playerdata/{}.dat", uuid_to_string(&uuid_b))).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// R04.4.2: a two-player inventory ledger across a restart.  Each player's
    /// inventory must be stored under its own name, keep its own components and
    /// limit overrides, and conserve its total — with no cross-contamination
    /// between the two files.
    #[test]
    fn e295_two_player_inventories_conserve_independently_across_a_restart() {
        let dir = temp_dir("e295_two_player_ledger");
        let stone = item("stone");
        let (alice, bob) = ("Alice", "Bob");

        // Alice: an override stack at limit 16 plus ordinary stacks.
        let mut over_patch = component_core::Patch::default();
        over_patch.set(
            component_core::component_ids::MAX_STACK_SIZE,
            component_core::Value::Int(16),
        );
        let mut alice_inv = crate::inventory::PlayerInventory::new();
        alice_inv.set_slot(
            0,
            crate::inventory::Stack::with_patch(stone, 16, over_patch),
        );
        alice_inv.set_slot(1, crate::inventory::Stack::of(stone, 10));
        alice_inv.set_slot(2, crate::inventory::Stack::damaged(stone, 1, 3));
        alice_inv.set_selected(2);
        let alice_total = alice_inv.total_items();

        // Bob: a different item and a different total, to catch cross-writes.
        let dirt = item("dirt");
        let mut bob_inv = crate::inventory::PlayerInventory::new();
        bob_inv.set_slot(5, crate::inventory::Stack::of(dirt, 33));
        bob_inv.set_slot(6, crate::inventory::Stack::of(dirt, 1));
        bob_inv.set_selected(5);
        let bob_total = bob_inv.total_items();
        assert_ne!(alice_total, bob_total, "the two totals must differ to be a real test");

        {
            let mut storage = WorldStorage::open(&dir);
            storage.save_player(alice, &stored(alice_inv.clone())).expect("save Alice");
            storage.save_player(bob, &stored(bob_inv.clone())).expect("save Bob");
        }

        let mut reopened = WorldStorage::open(&dir);
        let loaded_alice = reopened
            .load_player_checked(alice)
            .expect("load Alice")
            .expect("Alice exists");
        let loaded_bob = reopened
            .load_player_checked(bob)
            .expect("load Bob")
            .expect("Bob exists");

        // Each total is conserved and matches its own player, not the other's.
        assert_eq!(loaded_alice.inventory.total_items(), alice_total, "Alice's total conserves");
        assert_eq!(loaded_bob.inventory.total_items(), bob_total, "Bob's total conserves");
        assert_eq!(loaded_bob.inventory.slot(5), crate::inventory::Stack::of(dirt, 33));
        assert_eq!(loaded_alice.inventory.slot(1), crate::inventory::Stack::of(stone, 10));

        // Alice's override stack keeps its patch and effective limit.
        let a0 = loaded_alice.inventory.slot(0);
        assert_eq!(a0.count, 16);
        assert!(a0.has_components(), "Alice's override survived");
        assert_eq!(a0.max_stack_size(), 16, "Alice's limit survived");
        // Alice's damage component survived too.
        assert_eq!(loaded_alice.inventory.slot(2).raw_damage(), 3);
        // Selected slot is per player.
        assert_eq!(loaded_alice.inventory.selected(), 2);
        assert_eq!(loaded_bob.inventory.selected(), 5);

        // Bob must NOT have inherited Alice's components.
        assert!(
            !loaded_bob.inventory.slot(0).has_components(),
            "Bob's empty slot 0 must not pick up Alice's override"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }


    /// R04.4.1: a component newly added to the owned codec set must survive the
    /// **real player-data path**, not just the component_core unit test.
    ///
    /// `INTANGIBLE_PROJECTILE` (id 22) was modelled in E307.  This drives it through
    /// `Stack::with_patch` → `save_player` → reopen → `load_player_checked` and asserts
    /// the component is still present and still `Unit` afterwards.  Without this, the
    /// only evidence would be the codec in isolation, which would not catch a projection
    /// loss in the storage layer.
    #[test]
    fn e309_newly_modelled_unit_component_survives_player_storage() {
        let dir = temp_dir("e309_intangible_storage");
        let name = "IntangiblePlayer";
        let stone = item("stone");

        let mut patch = component_core::Patch::default();
        patch.set(
            component_core::component_ids::INTANGIBLE_PROJECTILE,
            component_core::Value::Unit,
        );
        let tagged = crate::inventory::Stack::with_patch(stone, 3, patch.clone());
        assert!(tagged.has_components(), "sanity: the stack carries a patch");

        let mut inv = crate::inventory::PlayerInventory::new();
        inv.set_slot(0, tagged.clone());
        inv.set_slot(1, crate::inventory::Stack::of(stone, 5));

        {
            let mut storage = WorldStorage::open(&dir);
            storage
                .save_player(name, &stored(inv.clone()))
                .expect("a Unit component must be savable");
        }

        let mut reopened = WorldStorage::open(&dir);
        let loaded = reopened
            .load_player_checked(name)
            .expect("load must succeed")
            .expect("the player must exist");

        let slot0 = loaded.inventory.slot(0);
        assert_eq!(slot0.count, 3, "the count is preserved");
        assert!(
            slot0.has_components(),
            "the newly modelled component must survive the player file"
        );
        assert_eq!(
            slot0,
            tagged,
            "the whole stack, including INTANGIBLE_PROJECTILE, must round-trip exactly"
        );
        // The plain stack must not acquire the component.
        assert!(
            !loaded.inventory.slot(1).has_components(),
            "a component must not leak onto a neighbouring plain stack"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn native_level_game_time_is_preferred_and_legacy_time_remains_readable() {
        let level = LevelData { game_time: 9876, day_time: 123, ..LevelData::default() };
        let mut root = level_data_to_nbt(&level).unwrap();
        let mut data = root.get_compound("Data").unwrap().clone();
        assert_eq!(data.get_long("Time"), Some(9876));
        data.put_long("GameTime", 42);
        root.put_compound("Data", data.clone());
        assert_eq!(level_data_from_nbt(&root).game_time, 9876);
        data.put_long("Time", -20);
        root.put_compound("Data", data.clone());
        assert_eq!(level_data_from_nbt(&root).game_time, -20);
        data.remove("Time");
        root.put_compound("Data", data);
        assert_eq!(level_data_from_nbt(&root).game_time, 42);
    }

    /// R03.1: `GameType` must round-trip through `level.dat` as a TAG_Int (vanilla
    /// `PrimaryLevelData.save` writes `GameType.getId()`), default to survival when
    /// absent, and clamp a corrupt value rather than trusting it.
    #[test]
    fn e293_level_dat_game_type_round_trips_as_int() {
        // Written as TAG_Int, not byte: the vanilla key/type pair.
        let level = LevelData { game_type: 1, ..LevelData::default() };
        let nbt = level_data_to_nbt(&level).unwrap();
        let Some(Tag::Compound(data)) = nbt.get("Data") else { panic!("no Data") };
        assert_eq!(
            data.get_int("GameType"),
            Some(1),
            "GameType must be a TAG_Int carrying GameType.getId()"
        );
        assert_eq!(level_data_from_nbt(&nbt).game_type, 1);

        // Every valid id round-trips.
        for id in 0u8..=3 {
            let l = LevelData { game_type: id, ..LevelData::default() };
            assert_eq!(level_data_from_nbt(&level_data_to_nbt(&l).unwrap()).game_type, id);
        }

        // Absent -> survival (0); a corrupt out-of-range value is clamped.
        let mut bare = Compound::new();
        let mut data = Compound::new();
        data.put_int("version", LEVEL_VERSION);
        data.put_int("SpawnX", 0);
        data.put_int("SpawnY", 64);
        data.put_int("SpawnZ", 0);
        bare.put_compound("Data", data);
        assert_eq!(level_data_from_nbt(&bare).game_type, 0, "absent defaults to survival");

        let mut corrupt = Compound::new();
        let mut data2 = Compound::new();
        data2.put_int("version", LEVEL_VERSION);
        data2.put_int("SpawnX", 0);
        data2.put_int("SpawnY", 64);
        data2.put_int("SpawnZ", 0);
        data2.put_int("GameType", 99);
        corrupt.put_compound("Data", data2);
        assert_eq!(
            level_data_from_nbt(&corrupt).game_type,
            3,
            "a corrupt GameType clamps to the last valid id rather than being trusted"
        );
    }

    /// R03.1: `/defaultgamemode` must survive a restart — the persisted `level.dat`
    /// `GameType` is what a reopened world resumes from.
    #[test]
    fn e293_default_game_mode_survives_a_restart() {
        let dir = temp_dir("e293_default_gamemode_restart");
        {
            let mut world = crate::block_interaction::BlockWorld::with_storage(4242, &dir);
            assert_eq!(
                world.default_game_mode,
                crate::vitals::GameMode::Survival,
                "sanity: a fresh world starts on survival"
            );
            assert!(
                world.persist_default_game_mode(crate::vitals::GameMode::Creative),
                "the world has storage, so the change must be persisted"
            );
        }

        // Reopen: the persisted GameType becomes the world default again.
        let reopened = crate::block_interaction::BlockWorld::with_storage(4242, &dir);
        assert_eq!(
            reopened.default_game_mode,
            crate::vitals::GameMode::Creative,
            "a restart must resume the persisted default game mode"
        );
        // ... and a player joining after the restart inherits it.
        let mut world = reopened;
        let key = 5u64;
        world.join_inventory(key);
        assert_eq!(
            world.player_vitals(key).map(|v| v.game_mode),
            Some(crate::vitals::GameMode::Creative),
            "a post-restart joiner inherits the persisted default"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// R04.4.2: a component-override stack must survive a real save → reopen →
    /// load cycle with its patch and effective limit intact, and a completely full
    /// inventory must conserve its total across that cycle.
    ///
    /// This is the cross-restart leg of the card's conservation requirement, and it
    /// also exercises the E287 probe reader's territory from the persistence side.
    #[test]
    fn e289_override_component_and_full_inventory_survive_a_restart() {
        let dir = temp_dir("e289_override_restart");
        let name = "OverridePlayer";
        let stone = item("stone");

        // An override stack: 20 items at a patched limit of 16 is illegal, so use
        // 16 (the limit) plus a separate ordinary stack.
        let mut over = crate::inventory::Stack::of(stone, 16);
        let mut patch = component_core::Patch::default();
        patch.set(
            component_core::component_ids::MAX_STACK_SIZE,
            component_core::Value::Int(16),
        );
        over = crate::inventory::Stack::with_patch(stone, 16, patch);
        assert_eq!(over.max_stack_size(), 16, "sanity: patched limit");
        assert!(over.has_components());

        let mut inv = crate::inventory::PlayerInventory::new();
        inv.set_slot(0, over.clone());
        // Fill every remaining slot to the registry limit so the inventory is full.
        for slot in 1..crate::inventory::SLOT_COUNT {
            inv.set_slot(slot, crate::inventory::Stack::of(stone, crate::inventory::DEFAULT_MAX_STACK_SIZE));
        }
        let before_total = inv.total_items();
        let expected = 16 + (crate::inventory::SLOT_COUNT as u32 - 1) * crate::inventory::DEFAULT_MAX_STACK_SIZE;
        assert_eq!(before_total, expected, "sanity: expected full-inventory total");
        // The inventory refuses more: everything it can hold is already there.
        let mut probe = inv.clone();
        assert!(probe.add(stone, 1) > 0, "a full inventory must return the overflow");

        {
            let mut storage = WorldStorage::open(&dir);
            storage
                .save_player(name, &stored(inv.clone()))
                .expect("save must succeed");
        }

        let mut reopened = WorldStorage::open(&dir);
        let loaded = reopened
            .load_player_checked(name)
            .expect("load must succeed")
            .expect("a saved player must exist");

        assert_eq!(
            loaded.inventory.total_items(),
            before_total,
            "a full inventory must conserve its total across a restart"
        );
        let slot0 = loaded.inventory.slot(0);
        assert_eq!(slot0.count, 16, "the override stack keeps its count");
        assert!(
            slot0.has_components(),
            "the MAX_STACK_SIZE patch must survive persistence"
        );
        assert_eq!(
            slot0.max_stack_size(),
            16,
            "the effective limit must still be the persisted override"
        );
        assert_eq!(
            slot0, over,
            "the whole override stack must round-trip exactly"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// R04.4.2: a component patch that the persistent codec does not model must be
    /// refused rather than silently dropped, and the refusal must not corrupt the
    /// previously saved player.
    #[test]
    fn e289_unmodeled_component_is_refused_and_keeps_the_previous_save() {
        let dir = temp_dir("e289_unmodeled_component");
        let name = "KeepGoodSave";
        let stone = item("stone");

        // First, a good save.
        let mut inv = crate::inventory::PlayerInventory::new();
        inv.set_slot(0, crate::inventory::Stack::of(stone, 7));
        {
            let mut storage = WorldStorage::open(&dir);
            storage.save_player(name, &stored(inv.clone())).expect("good save");
        }

        // Now attempt to save a stack carrying a component id the persistent codec
        // does not model.  It must be an error, not a silent drop.
        let mut bad = inv.clone();
        let mut patch = component_core::Patch::default();
        // 200 is outside the modeled set (modeled ids are the low registered ones).
        patch.set(200u32, component_core::Value::Int(1));
        bad.set_slot(1, crate::inventory::Stack::with_patch(stone, 1, patch));
        let bad_result = {
            let mut storage = WorldStorage::open(&dir);
            storage.save_player(name, &stored(bad))
        };
        assert!(
            bad_result.is_err(),
            "an unmodeled component must be refused, not silently dropped"
        );

        // The previous good save is still readable and unchanged.
        let mut reopened = WorldStorage::open(&dir);
        let loaded = reopened
            .load_player_checked(name)
            .expect("previous save still loads")
            .expect("previous save still exists");
        assert_eq!(
            loaded.inventory.slot(0),
            crate::inventory::Stack::of(stone, 7),
            "a refused save must not corrupt the previous good save"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn e249_player_root()->Compound{
        let mut root=Compound::new();let entries=crate::inventory::native_storage_items().into_iter().enumerate().map(|(slot,(_,mut entry,_))|{entry.put_byte("Slot",slot as i8);Tag::Compound(entry)}).collect();root.put_list("Inventory",entries);root
    }
    fn e249_check_native_inventory(player:&StoredPlayer){
        for (slot,(name,_,wire))in crate::inventory::native_storage_items().into_iter().enumerate(){let mut out=Vec::new();crate::inventory::write_stack(&mut out,&player.inventory.slot(slot));let mut off=0;let expected=component_core::read_stack(&wire,&mut off,1658).unwrap();assert_eq!(off,wire.len());let mut off=0;let actual=component_core::read_stack(&out,&mut off,1658).unwrap();assert_eq!(off,out.len());assert_eq!(actual,expected,"{name}");}
    }
    fn e249_write_player_file(storage:&WorldStorage,name:&str,root:&Compound){
        use std::io::Write;
        std::fs::create_dir_all(storage.playerdata_dir()).unwrap();let mut encoder=flate2::write::GzEncoder::new(Vec::new(),flate2::Compression::default());encoder.write_all(&crate::nbt::to_bytes_checked(root,"").unwrap()).unwrap();std::fs::write(storage.player_path(name),encoder.finish().unwrap()).unwrap();
    }
    #[test]
    fn e249_native23_player_persistent_and_wire_agree(){
        let context=crate::inventory::native_component_context();let root=e249_player_root();let player=player_data_from_nbt_with_context(&root,&context).unwrap();e249_check_native_inventory(&player);
        let saved=player_data_to_nbt_with_context(&player,&context).unwrap();let back=player_data_from_nbt_with_context(&saved,&context).unwrap();e249_check_native_inventory(&back);
        if let Ok(path)=std::env::var("MC_E249_NATIVE_OUTPUT"){
            let rows=crate::inventory::native_storage_items().iter().enumerate().map(|(slot,(name,_,_))|{let mut wire=Vec::new();crate::inventory::write_stack(&mut wire,&back.inventory.slot(slot));let tag=saved.get_list("Inventory").unwrap()[slot].to_shared().unwrap();let mut persistent=Vec::new();component_core::write_nbt_file_checked(&mut persistent,&tag).unwrap();serde_json::json!({"name":name,"wire":hex::encode(wire),"persistent":hex::encode(persistent)})}).collect::<Vec<_>>();std::fs::write(path,serde_json::to_string_pretty(&rows).unwrap()).unwrap();
        }
    }
    #[test]
    fn e249_native23_player_disk_three_restarts(){
        let dir=temp_dir("E249_player13");let context=std::sync::Arc::new(crate::inventory::native_component_context());let mut storage=WorldStorage::open(&dir);storage.component_context=context.clone();e249_write_player_file(&storage,"Native23",&e249_player_root());
        for _ in 0..3{let player=storage.load_player_checked("Native23").unwrap().unwrap();e249_check_native_inventory(&player);storage.save_player("Native23",&player).unwrap();drop(storage);storage=WorldStorage::open(&dir);storage.component_context=context.clone();}
        e249_check_native_inventory(&storage.load_player_checked("Native23").unwrap().unwrap());assert!(dir.join("playerdata/Native23.dat_old").exists());
    }
    #[test]
    fn e249_bad_player_never_becomes_new_or_overwrites_file(){
        let dir=temp_dir("E249_player_reject");let mut storage=WorldStorage::open(&dir);let mut root=e249_player_root();
        // CREATIVE_SLOT_LOCK (id 20) is registered but deliberately excluded from
        // the owned persistent codec, so malformed content still fails closed.
        let mut unknown=Compound::new();unknown.put_string("minecraft:creative_slot_lock","unsupported");let mut entry=Compound::new();entry.put_byte("Slot",0);entry.put_string("id","minecraft:paper");entry.put_int("count",1);entry.put_compound("components",unknown);root.put_list("Inventory",vec![Tag::Compound(entry)]);
        e249_write_player_file(&storage,"Unsupported",&root);let path=storage.player_path("Unsupported");let original=std::fs::read(&path).unwrap();
        assert!(storage.load_player_checked("Unsupported").unwrap_err().contains("Unsupported"));assert!(storage.save_player("Unsupported",&StoredPlayer::default()).is_err());assert_eq!(std::fs::read(&path).unwrap(),original);assert!(!path.with_extension("dat_old").exists());
        std::fs::write(storage.player_path("Broken"),b"broken gzip").unwrap();assert!(storage.load_player_checked("Broken").is_err());assert!(storage.save_player("Broken",&StoredPlayer::default()).is_err());assert_eq!(std::fs::read(storage.player_path("Broken")).unwrap(),b"broken gzip");assert!(storage.load_player_checked("New").unwrap().is_none());
        let mut world=crate::block_interaction::BlockWorld::with_storage(42,&dir);assert!(world.prepare_player_storage(249,"Unsupported").is_err());assert!(!world.inventories.contains_key(&249));assert_eq!(std::fs::read(&path).unwrap(),original);
    }
    #[test]
    fn e249_encode_failure_keeps_current_and_backup(){
        let dir=temp_dir("E249_encode_reject");let mut storage=WorldStorage::open(&dir);storage.save_player("Safe",&StoredPlayer::default()).unwrap();storage.save_player("Safe",&StoredPlayer::default()).unwrap();let path=storage.player_path("Safe");let backup=dir.join("playerdata/Safe.dat_old");let before=std::fs::read(&path).unwrap();let old=std::fs::read(&backup).unwrap();
        let context=crate::inventory::native_component_context();let player=player_data_from_nbt_with_context(&e249_player_root(),&context).unwrap();assert!(storage.save_player("Safe",&player).unwrap_err().contains("UnknownReference"));assert_eq!(std::fs::read(&path).unwrap(),before);assert_eq!(std::fs::read(&backup).unwrap(),old);
    }
    #[test]
    fn e249_native23_furnace_sidecar_uses_same_context(){
        let dir=temp_dir("E249_furnace13");let context=std::sync::Arc::new(crate::inventory::native_component_context());let player=player_data_from_nbt_with_context(&e249_player_root(),context.as_ref()).unwrap();let mut storage=WorldStorage::open(&dir);storage.component_context=context.clone();
        let entries=player.inventory.entries().iter().enumerate().map(|(i,(_,stack))|{let mut furnace=crate::furnace::FurnaceRuntime::new(crate::furnace::SMELTING);furnace.input=stack.clone();(crate::furnace::FurnaceKey::of(0,(i as i32,64,0)),furnace)}).collect::<Vec<_>>();
        storage.save_furnaces(&entries).unwrap();for _ in 0..3{let back=WorldStorage::load_furnaces_checked(&dir,context.as_ref()).unwrap();assert_eq!(back,entries);storage.save_furnaces(&back).unwrap();}
        let raw=std::fs::read(dir.join("furnaces.nbt")).unwrap();std::fs::write(dir.join("furnaces.nbt"),b"broken").unwrap();let mut world=crate::block_interaction::BlockWorld::with_storage_context(42,&dir,context);assert!(world.component_storage_error.is_some());assert!(world.save_world().is_err());assert_eq!(std::fs::read(dir.join("furnaces.nbt")).unwrap(),b"broken");assert!(!raw.is_empty());
    }

    #[test]
    fn e249_native_lore_survives_player_storage() {
        let rows:Vec<serde_json::Value>=serde_json::from_str(include_str!("testdata/persistent_components_26_3.json")).unwrap();
        let row=rows.iter().find(|row|row["name"]=="lore").unwrap();
        let bytes=hex::decode(row["persistent_patch_hex"].as_str().unwrap()).unwrap();let mut cursor=component_core::Cursor::new(&bytes,0);let shared=cursor.nbt().unwrap();let Tag::Compound(components)=Tag::from_shared(&shared).unwrap()else{panic!("components")};
        let mut entry=Compound::new();entry.put_byte("Slot",0);entry.put_string("id","minecraft:paper");entry.put_int("count",1);entry.put_compound("components",components);
        let mut root=Compound::new();root.put_list("Inventory",vec![Tag::Compound(entry)]);
        let player=player_data_from_nbt(&root);let saved=player_data_to_nbt(&player);
        let Tag::Compound(item)=&saved.get_list("Inventory").unwrap()[0]else{panic!("item")};
        assert_eq!(item.get_compound("components").map(|c|Tag::Compound(c.clone()).to_shared().unwrap()),Some(shared));
    }

    #[test]
    fn legacy_template_player_and_merchant_items_resave_canonically() {
        let registry = crate::items::item_registry();
        let mut migrated = 0;
        for (id, _, item) in registry.iter() {
            let Some(pattern) = item.name.strip_suffix("_armor_trim_smithing_template") else { continue };
            migrated += 1;
            let canonical = format!("minecraft:{}", item.name);
            let mut entry = Compound::new();
            entry.put_byte("Slot", 3);
            entry.put_string("id", &format!("minecraft:{pattern}_smithing_template"));
            entry.put_int("count", 2);
            let mut root = Compound::new();
            root.put_list("Inventory", vec![Tag::Compound(entry.clone())]);
            let loaded = player_data_from_nbt(&root);
            assert_eq!(loaded.inventory.entries(), vec![(3, crate::inventory::Stack::of(id as u32, 2))]);
            let saved = player_data_to_nbt(&loaded);
            let Tag::Compound(saved_item) = &saved.get_list("Inventory").unwrap()[0] else { panic!("item compound") };
            assert_eq!(saved_item.get_string("id"), Some(canonical.as_str()));
            let cost = item_cost_from_nbt(&entry).unwrap();
            assert_eq!(cost, (id as u32, 2));
            assert_eq!(item_cost_nbt(cost).get_string("id"), Some(canonical.as_str()));
        }
        assert_eq!(migrated, 18);
    }

    #[test]
    fn player_data_round_trips_items_and_the_selected_slot() {
        let inv = inventory_with(
            &[(0, item("dirt"), 5, 0), (1, item("iron_pickaxe"), 1, 7), (40, item("shield"), 1, 3)],
            1,
        );
        let root = player_data_to_nbt(&stored(inv.clone()));
        let back = player_data_from_nbt(&root);
        assert_eq!(back.inventory.entries(), inv.entries());
        assert_eq!(back.inventory.selected(), 1);
    }

    #[test]
    fn player_recipe_book_round_trips_vanilla_codec_fields() {
        let recipe = "minecraft:iron_ingot_from_smelting_raw_iron".to_string();
        let mut player = stored(crate::inventory::PlayerInventory::new());
        player.recipe_book_known.insert(recipe.clone());
        player.recipe_book_highlight.insert(recipe.clone());
        player.recipe_book_settings = [true, false, true, true, false, false, true, false];

        let root = player_data_to_nbt(&player);
        let Some(Tag::Compound(book)) = root.get("recipeBook") else {
            panic!("recipeBook must be a compound")
        };
        assert!(matches!(book.get("recipes"), Some(Tag::List(items)) if items == &vec![Tag::String(recipe.clone())]));
        assert!(matches!(book.get("toBeDisplayed"), Some(Tag::List(items)) if items == &vec![Tag::String(recipe.clone())]));
        assert_eq!(book.get_bool("isGuiOpen"), Some(true));
        assert_eq!(book.get_bool("isFurnaceGuiOpen"), Some(true));
        assert_eq!(book.get_bool("isFurnaceFilteringCraftable"), Some(true));
        assert_eq!(book.get_bool("isSmokerGuiOpen"), Some(true));

        let restored = player_data_from_nbt(&root);
        assert_eq!(restored.recipe_book_known, player.recipe_book_known);
        assert_eq!(restored.recipe_book_highlight, player.recipe_book_highlight);
        assert_eq!(restored.recipe_book_settings, player.recipe_book_settings);
    }

    #[test]
    fn recipe_advancement_progress_round_trips_vanilla_uuid_json() {
        let dir = std::env::temp_dir().join(format!(
            "mc_recipe_advancement_storage_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let storage = WorldStorage::open(&dir);
        let uuid = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
        let advancement =
            "minecraft:recipes/misc/diamond_from_smelting_diamond_ore".to_string();
        let mut progress = BTreeMap::new();
        progress.insert(advancement.clone(), 1_700_000_123_456);
        let advancement_dir = dir.join("advancements");
        std::fs::create_dir_all(&advancement_dir).unwrap();
        std::fs::write(
            advancement_dir.join("00010203-0405-0607-0809-0a0b0c0d0e0f.json"),
            r#"{"minecraft:story/mine_stone":{"criteria":{"mine_stone":"2023-11-14 22:15:23 +0000"},"done":true},"minecraft:recipes/misc/diamond_from_smelting_diamond_ore":{"criteria":{"has_raw_iron":"2023-11-14 22:15:24 +0000"},"done":false}}"#,
        )
        .unwrap();

        storage.save_recipe_advancement_progress(&uuid, &progress).unwrap();

        let path = dir
            .join("advancements")
            .join("00010203-0405-0607-0809-0a0b0c0d0e0f.json");
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let stored = &saved[&advancement];
        assert_eq!(stored["done"], true);
        assert_eq!(stored["criteria"]["has_the_recipe"], "2023-11-14 22:15:23 +0000");
        assert_eq!(
            stored["criteria"]["has_raw_iron"],
            "2023-11-14 22:15:24 +0000",
            "saving a recipe criterion must preserve other criteria in the same advancement"
        );
        assert_eq!(
            saved["minecraft:story/mine_stone"]["criteria"]["mine_stone"],
            "2023-11-14 22:15:23 +0000",
            "saving recipe criteria must preserve unrelated advancement progress"
        );

        let restored = storage.load_recipe_advancement_progress_checked(&uuid).unwrap();
        assert_eq!(restored.get(&advancement), Some(&1_700_000_123_000));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn advancement_checked_load_rejects_bad_sources_without_touching_primary_or_backup() {
        let dir = temp_dir("advancement_bad_source");
        let storage = WorldStorage::open(&dir);
        let uuid = [0xA9; 16];
        let path = storage.advancements_path(&uuid);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let backup = path.with_extension("json_old");
        let mut progress = BTreeMap::new();
        progress.insert("minecraft:recipes/test/item".to_string(), 1_700_000_000_000);
        assert_eq!(storage.load_recipe_advancement_progress_checked(&uuid), Ok(BTreeMap::new()));

        for (index, invalid) in [b"{".as_slice(), b"[]".as_slice(), b"null".as_slice()].iter().enumerate() {
            let original = invalid.to_vec();
            let backup_original = format!("backup-{index}").into_bytes();
            std::fs::write(&path, &original).unwrap();
            std::fs::write(&backup, &backup_original).unwrap();
            assert!(storage.load_recipe_advancement_progress_checked(&uuid).is_err());
            assert!(storage.save_recipe_advancement_progress(&uuid, &progress).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), original);
            assert_eq!(std::fs::read(&backup).unwrap(), backup_original);
        }

        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let backup_original = b"io-backup";
        std::fs::write(&backup, backup_original).unwrap();
        assert!(storage.load_recipe_advancement_progress_checked(&uuid).is_err());
        assert!(storage.save_recipe_advancement_progress(&uuid, &progress).is_err());
        assert!(path.is_dir());
        assert_eq!(std::fs::read(&backup).unwrap(), backup_original);
        drop(storage);
        remove_test_dir_safely(&dir);
    }

    #[test]
    fn advancement_save_preserves_unknown_json_and_rejects_bad_target_shape() {
        let dir = temp_dir("advancement_unknown_fields");
        let storage = WorldStorage::open(&dir);
        let uuid = [0xAA; 16];
        let path = storage.advancements_path(&uuid);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let advancement = "minecraft:recipes/test/item";
        let source = serde_json::json!({
            "minecraft:story/mine_stone": {
                "criteria": {"mine_stone": "2023-11-14 22:15:23 +0000", "future": {"v": 7}},
                "done": true,
                "future_advancement_field": [1, 2, 3]
            },
            "future:unknown_root_item": {"opaque": {"array": [true, null, "x"]}},
            "minecraft:recipes/test/item": {
                "criteria": {"has_raw_iron": "2023-11-14 22:15:24 +0000"},
                "done": false,
                "future_recipe_field": "keep"
            }
        });
        std::fs::write(&path, serde_json::to_vec(&source).unwrap()).unwrap();
        let mut progress = BTreeMap::new();
        progress.insert(advancement.to_string(), 1_700_000_123_456);
        storage.save_recipe_advancement_progress(&uuid, &progress).unwrap();
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["future:unknown_root_item"], source["future:unknown_root_item"]);
        assert_eq!(saved["minecraft:story/mine_stone"], source["minecraft:story/mine_stone"]);
        assert_eq!(saved[advancement]["future_recipe_field"], "keep");
        assert_eq!(saved[advancement]["criteria"]["has_raw_iron"], "2023-11-14 22:15:24 +0000");
        assert_eq!(saved[advancement]["criteria"]["has_the_recipe"], "2023-11-14 22:15:23 +0000");

        let original = serde_json::json!({ (advancement): {"criteria": ["wrong type"]} });
        std::fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
        let original_bytes = std::fs::read(&path).unwrap();
        let backup = path.with_extension("json_old");
        let backup_original = b"prior backup";
        std::fs::write(&backup, backup_original).unwrap();
        assert!(storage.save_recipe_advancement_progress(&uuid, &progress).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), original_bytes);
        assert_eq!(std::fs::read(&backup).unwrap(), backup_original);
        drop(storage);
        remove_test_dir_safely(&dir);
    }

    #[test]
    fn advancement_install_failure_retains_primary_and_existing_backup() {
        let dir = temp_dir("advancement_install_failure");
        let storage = WorldStorage::open(&dir);
        let uuid = [0xAB; 16];
        let path = storage.advancements_path(&uuid);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let primary = br#"{"future:unknown":{"keep":true}}"#;
        std::fs::write(&path, primary).unwrap();
        let backup = path.with_extension("json_old");
        std::fs::create_dir(&backup).unwrap();
        let backup_marker = backup.join("marker");
        std::fs::write(&backup_marker, b"unchanged").unwrap();
        let mut progress = BTreeMap::new();
        progress.insert("minecraft:recipes/test/item".to_string(), 1_700_000_000_000);
        assert!(storage.save_recipe_advancement_progress(&uuid, &progress).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), primary);
        assert_eq!(std::fs::read(backup_marker).unwrap(), b"unchanged");
        drop(storage);
        remove_test_dir_safely(&dir);
    }

    #[test]
    fn player_data_round_trips_equipped_armor_and_durability() {
        // R04.4: the four armor slots (36..39) live in the same 41-slot
        // inventory, so `Inventory` NBT already persists them; prove it.
        let inv = inventory_with(
            &[
                (36, item("diamond_boots"), 1, 12),
                (37, item("diamond_leggings"), 1, 0),
                (38, item("diamond_chestplate"), 1, 250),
                (39, item("diamond_helmet"), 1, 3),
                (0, item("dirt"), 8, 0),
            ],
            0,
        );
        let root = player_data_to_nbt(&stored(inv.clone()));
        let back = player_data_from_nbt(&root);
        for slot in 36..=39 {
            assert_eq!(
                back.inventory.slot(slot),
                inv.slot(slot),
                "armor slot {slot} survives the NBT roundtrip with damage"
            );
        }
        assert_eq!(back.inventory.slot(38).damage(), 250, "durability preserved");
    }

    #[test]
    fn player_data_round_trips_anvil_name_and_repair_cost_components() {
        let mut inv = inventory_with(&[(0, item("iron_sword"), 1, 37)], 0);
        let mut named = inv.slot(0);
        named.set_custom_name(crate::inventory::ItemName::from_anvil_request("Excalibur").unwrap());
        named.set_repair_cost(5);
        inv.set_slot(0, named);
        let root = player_data_to_nbt(&stored(inv.clone()));
        let Some(Tag::List(entries)) = root.get("Inventory") else {
            panic!("Inventory list missing")
        };
        let Tag::Compound(entry) = &entries[0] else {
            panic!("inventory entry is not a compound")
        };
        let Some(Tag::Compound(components)) = entry.get("components") else {
            panic!("components compound missing")
        };
        assert!(matches!(
            components.get("minecraft:custom_name"),
            Some(Tag::String(name)) if name == "Excalibur"
        ));
        assert!(matches!(components.get("minecraft:repair_cost"), Some(Tag::Int(5))));
        let back = player_data_from_nbt(&root);
        assert_eq!(back.inventory.entries(), inv.entries());
        assert_eq!(back.inventory.slot(0).damage(), 37);
        assert_eq!(back.inventory.slot(0).custom_name().as_str(), "Excalibur");
        assert_eq!(back.inventory.slot(0).repair_cost(), 5);
    }

    #[test]
    fn player_data_round_trips_the_bed_respawn_record() {
        let player = StoredPlayer {
            inventory: crate::inventory::PlayerInventory::new(),
            respawn: Some((12, 96, -34, 123.25, -17.5, false)),
            ..StoredPlayer::default()
        };
        let root = player_data_to_nbt(&player);
        let respawn = match root.get("respawn") {
            Some(Tag::Compound(c)) => c,
            other => panic!("expected respawn compound, got {other:?}"),
        };
        assert_eq!(respawn.get_string("dimension"), Some("minecraft:overworld"));
        assert_eq!(respawn.get_int_array("pos"), Some(&vec![12, 96, -34]));
        assert_eq!(respawn.get_float("yaw"), Some(123.25));
        assert_eq!(respawn.get_float("pitch"), Some(-17.5));
        let back = player_data_from_nbt(&root);
        assert_eq!(back.respawn, player.respawn);
    }

    #[test]
    fn player_dimension_codec_defaults_legacy_and_round_trips_root_dimension() {
        let mut legacy = Compound::new();
        legacy.put_int("XpLevel", 4);
        let decoded = player_data_from_nbt_with_context(&legacy, &component_core::registry_context::RegistryContext::default()).unwrap();
        assert_eq!(decoded.dimension, DimensionKey::Overworld);
        assert_eq!(decoded.vitals.xp_level, 4);

        let mut player = StoredPlayer::default();
        player.dimension = DimensionKey::TheNether;
        let encoded = player_data_to_nbt(&player);
        assert_eq!(encoded.get_string("Dimension"), Some("minecraft:the_nether"));
        let decoded = player_data_from_nbt_with_context(&encoded, &component_core::registry_context::RegistryContext::default()).unwrap();
        assert_eq!(decoded.dimension, DimensionKey::TheNether);
    }

    #[test]
    fn player_dimension_uuid_round_trip_keeps_one_canonical_file() {
        let dir = temp_dir("player_dimension_uuid_roundtrip");
        let uuid = [0xD3; 16];
        let mut player = StoredPlayer::default();
        player.dimension = DimensionKey::TheNether;
        player.respawn = Some((3, 70, 4, 22.0, 5.0, false));
        player.last_death = Some((8, 60, 9));
        let path;
        {
            let mut storage = WorldStorage::open(&dir);
            storage.save_player_uuid(&uuid, &player).unwrap();
            path = storage.player_uuid_path(&uuid);
            let reopened = storage.load_player_uuid_checked(&uuid).unwrap().unwrap();
            assert_eq!(reopened.dimension, DimensionKey::TheNether);
            assert_eq!(reopened.respawn, player.respawn);
            assert_eq!(reopened.last_death, player.last_death);
            storage.save_player_uuid(&uuid, &reopened).unwrap();
        }
        assert!(path.exists());
        let playerdata = dir.join("playerdata");
        let names = std::fs::read_dir(playerdata).unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(names, std::collections::BTreeSet::from([
            format!("{}.dat", uuid_to_string(&uuid)),
            format!("{}.dat_old", uuid_to_string(&uuid)),
        ]));
    }

    #[test]
    fn player_dimension_codec_validates_session_and_respawn_dimensions() {
        let context = component_core::registry_context::RegistryContext::default();
        let mut root = Compound::new();
        root.put_string("Dimension", "minecraft:the_end");
        assert_eq!(player_data_from_nbt_with_context(&root, &context).unwrap().dimension, DimensionKey::TheEnd);
        root.put_string("Dimension", "example:moon");
        assert!(player_data_from_nbt_with_context(&root, &context).is_err());
        root.put_int("Dimension", 0);
        assert!(player_data_from_nbt_with_context(&root, &context).is_err());
        root.put_string("Dimension", "");
        assert!(player_data_from_nbt_with_context(&root, &context).is_err());

        for key in ["respawn"] {
            let mut root = Compound::new();
            root.put_string("Dimension", "minecraft:overworld");
            let mut nested = Compound::new();
            nested.put_string("dimension", "minecraft:the_nether");
            nested.put_int_array("pos", vec![1, 64, 2]);
            root.put_compound(key, nested);
            assert_eq!(player_data_from_nbt_with_context(&root, &context).unwrap().respawn_dimension, Some(DimensionKey::TheNether), "{key}");
        }
        let mut malformed = Compound::new();
        malformed.put_string("Dimension", "minecraft:overworld");
        malformed.put_int("respawn", 1);
        assert!(player_data_from_nbt_with_context(&malformed, &context).is_err());
        let mut missing_nested_dimension = Compound::new();
        missing_nested_dimension.put_string("Dimension", "minecraft:overworld");
        missing_nested_dimension.put_compound("LastDeathLocation", Compound::new());
        assert!(player_data_from_nbt_with_context(&missing_nested_dimension, &context).is_err());
    }

    #[test]
    fn player_last_death_global_dimension_round_trips_without_touching_session_dimension() {
        let context = component_core::registry_context::RegistryContext::default();
        for dimension in ["minecraft:overworld", "minecraft:the_nether", "minecraft:the_end", "example:moon"] {
            let mut root = Compound::new();
            root.put_string("Dimension", "minecraft:overworld");
            let mut death = Compound::new();
            death.put_string("dimension", dimension);
            death.put_int_array("pos", vec![-123, 64, 456]);
            root.put_compound("LastDeathLocation", death);
            let player = player_data_from_nbt_with_context(&root, &context).unwrap();
            assert_eq!(player.last_death, Some((-123, 64, 456)));
            assert_eq!(player.last_death_dimension.as_deref(), Some(dimension));
            assert_eq!(player.dimension, DimensionKey::Overworld);
            let saved = player_data_to_nbt_with_context(&player, &context).unwrap();
            let global = saved.get_compound("LastDeathLocation").unwrap();
            assert_eq!(global.get_string("dimension"), Some(dimension));
            assert_eq!(global.get_int_array("pos"), Some(&vec![-123, 64, 456]));
        }
        let mut invalid = Compound::new();
        let mut global = Compound::new();
        global.put_string("dimension", "minecraft:the_nether");
        invalid.put_compound("LastDeathLocation", global);
        assert!(player_data_from_nbt_with_context(&invalid, &context).is_err());
        let mut extended = Compound::new();
        let mut global = Compound::new();
        global.put_string("dimension", "minecraft:the_nether");
        global.put_int_array("pos", vec![1, 2, 3]);
        global.put_int("unmodeled", 7);
        extended.put_compound("LastDeathLocation", global);
        assert!(player_data_from_nbt_with_context(&extended, &context).is_err());
    }

    #[test]
    fn failed_player_dimension_load_blocks_uuid_save_without_overwrite() {
        let dir = temp_dir("player_dimension_failed_load");
        let uuid = [0xD2; 16];
        let mut storage = WorldStorage::open(&dir);
        storage.save_player_uuid(&uuid, &StoredPlayer::default()).unwrap();
        storage.save_player_uuid(&uuid, &StoredPlayer::default()).unwrap();
        let path = storage.player_uuid_path(&uuid);
        let backup = dir.join("playerdata").join(format!("{}.dat_old", uuid_to_string(&uuid)));
        let old_dat = std::fs::read(&path).unwrap();
        let old_backup = std::fs::read(&backup).unwrap();

        let mut invalid = Compound::new();
        invalid.put_string("Dimension", "example:unsupported_dimension");
        let nbt = crate::nbt::to_bytes_checked(&invalid, "").unwrap();
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut encoder, &nbt).unwrap();
        std::fs::write(&path, encoder.finish().unwrap()).unwrap();
        let rejected_dat = std::fs::read(&path).unwrap();

        assert!(storage.load_player_uuid_checked(&uuid).is_err());
        assert!(storage.save_player_uuid(&uuid, &StoredPlayer::default()).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), rejected_dat);
        assert_eq!(std::fs::read(&backup).unwrap(), old_backup);
        assert_ne!(rejected_dat, old_dat);
    }

    #[test]
    fn missing_uuid_component_primary_with_backup_fails_closed_on_load_and_repeated_save() {
        let dir = temp_dir("uuid_component_missing_primary_backup");
        let uuid = [0xA7; 16];
        let mut storage = WorldStorage::open(&dir);

        // An absent primary and absent backup is a genuinely new record.
        assert!(storage.load_player_uuid_checked(&uuid).unwrap().is_none());
        assert_eq!(
            storage.load_player_stats_uuid_checked(&uuid).unwrap().to_json_bytes().unwrap(),
            crate::player_stats::PlayerStats::default().to_json_bytes().unwrap()
        );
        assert!(storage.load_recipe_advancement_progress_checked(&uuid).unwrap().is_empty());

        // Create a primary and its rollback for each component using the real
        // install path, then simulate a missing primary without touching backup.
        storage.save_player_uuid(&uuid, &StoredPlayer::default()).unwrap();
        storage.save_player_uuid(&uuid, &StoredPlayer::default()).unwrap();
        let player_path = storage.player_uuid_path(&uuid);
        let player_backup = player_path.with_file_name(format!(
            "{}_old",
            player_path.file_name().unwrap().to_string_lossy()
        ));
        std::fs::remove_file(&player_path).unwrap();
        let player_backup_bytes = std::fs::read(&player_backup).unwrap();
        assert!(storage.load_player_uuid_checked(&uuid).is_err());
        assert!(storage.save_player_uuid(&uuid, &StoredPlayer::default()).is_err());
        assert!(storage.save_player_uuid(&uuid, &StoredPlayer::default()).is_err());
        assert!(!player_path.exists());
        assert_eq!(std::fs::read(&player_backup).unwrap(), player_backup_bytes);

        let stats = crate::player_stats::PlayerStats::default();
        storage.save_player_stats_uuid(&uuid, &stats).unwrap();
        storage.save_player_stats_uuid(&uuid, &stats).unwrap();
        let stats_path = storage.stats_uuid_path(&uuid);
        let stats_backup = stats_path.with_extension("json_old");
        std::fs::remove_file(&stats_path).unwrap();
        let stats_backup_bytes = std::fs::read(&stats_backup).unwrap();
        assert!(storage.load_player_stats_uuid_checked(&uuid).is_err());
        assert!(storage.save_player_stats_uuid(&uuid, &stats).is_err());
        assert!(storage.save_player_stats_uuid(&uuid, &stats).is_err());
        assert!(!stats_path.exists());
        assert_eq!(std::fs::read(&stats_backup).unwrap(), stats_backup_bytes);

        let progress = BTreeMap::from([("minecraft:adventure/root".to_string(), 1_900_000_000_000)]);
        storage.save_recipe_advancement_progress(&uuid, &progress).unwrap();
        storage.save_recipe_advancement_progress(&uuid, &progress).unwrap();
        let advancement_path = storage.advancements_path(&uuid);
        let advancement_backup = advancement_path.with_extension("json_old");
        std::fs::remove_file(&advancement_path).unwrap();
        let advancement_backup_bytes = std::fs::read(&advancement_backup).unwrap();
        assert!(storage.load_recipe_advancement_progress_checked(&uuid).is_err());
        assert!(storage.save_recipe_advancement_progress(&uuid, &progress).is_err());
        assert!(storage.save_recipe_advancement_progress(&uuid, &progress).is_err());
        assert!(!advancement_path.exists());
        assert_eq!(std::fs::read(&advancement_backup).unwrap(), advancement_backup_bytes);

        drop(storage);
        remove_test_dir_safely(&dir);
    }

    #[test]
    fn player_data_writes_the_vanilla_schema() {
        // `Player#addAdditionalSaveData` = `Inventory` list + `SelectedItemSlot`
        // (`Player.java:641-642`); each entry is `ItemStackWithSlot`
        // (`Slot` byte + `id` string + `count` int + optional `components`).
        let inv = inventory_with(&[(0, item("dirt"), 5, 0), (1, item("iron_pickaxe"), 1, 7)], 2);
        let root = player_data_to_nbt(&stored(inv.clone()));

        assert_eq!(root.get("SelectedItemSlot"), Some(&Tag::Int(2)));
        let Some(Tag::List(list)) = root.get("Inventory") else {
            panic!("Inventory must be a list")
        };
        assert_eq!(list.len(), 2);

        let Tag::Compound(first) = &list[0] else { panic!("entry must be a compound") };
        assert_eq!(first.get("Slot"), Some(&Tag::Byte(0)));
        assert_eq!(first.get("id"), Some(&Tag::String("minecraft:dirt".into())));
        assert_eq!(first.get("count"), Some(&Tag::Int(5)));
        assert_eq!(first.get("components"), None, "undamaged stacks carry no patch");

        let Tag::Compound(second) = &list[1] else { panic!("entry must be a compound") };
        assert_eq!(second.get("Slot"), Some(&Tag::Byte(1)));
        assert_eq!(second.get("id"), Some(&Tag::String("minecraft:iron_pickaxe".into())));
        assert_eq!(second.get("count"), Some(&Tag::Int(1)));
        let Some(Tag::Compound(components)) = second.get("components") else {
            panic!("a damaged tool must carry a components compound")
        };
        assert_eq!(components.get("minecraft:damage"), Some(&Tag::Int(7)));
    }

    #[test]
    fn player_data_skips_unknown_items_and_bad_slots() {
        let mut root = Compound::new();
        let mut good = Compound::new();
        good.put_byte("Slot", 3);
        good.put_string("id", "minecraft:dirt");
        good.put_int("count", 4);
        let mut unknown = Compound::new();
        unknown.put_byte("Slot", 4);
        unknown.put_string("id", "minecraft:not_a_real_item");
        unknown.put_int("count", 1);
        let mut out_of_range = Compound::new();
        out_of_range.put_byte("Slot", 99);
        out_of_range.put_string("id", "minecraft:dirt");
        out_of_range.put_int("count", 1);
        root.put_list(
            "Inventory",
            vec![
                Tag::Compound(good),
                Tag::Compound(unknown),
                Tag::Compound(out_of_range),
            ],
        );
        root.put_int("SelectedItemSlot", 42);
        let player = player_data_from_nbt(&root);
        assert_eq!(player.inventory.entries(), vec![(3, crate::inventory::Stack::of(item("dirt"), 4))]);
        // `SelectedItemSlot` is clamped to the hotbar.
        assert_eq!(player.inventory.selected(), 8);
    }

    #[test]
    fn a_missing_inventory_yields_an_empty_player() {
        let player = player_data_from_nbt(&Compound::new());
        assert!(player.inventory.entries().is_empty());
        assert_eq!(player.inventory.selected(), 0);
        assert_eq!(player.vitals, Vitals::default(), "missing keys fall back to vanilla defaults");
    }

    #[test]
    fn level_data_round_trips_the_clock_and_weather() {
        // E76：时钟/天气的 level.dat 键（本仓自定，见 `level_data_to_nbt` 注释）。
        let mut level = LevelData::default();
        level.day_time = 24000 + 18000;
        level.game_time = 123_456;
        level.raining = true;
        level.thundering = true;
        level.rain_time = 4321;
        level.thunder_time = 987;

        let root = level_data_to_nbt(&level).unwrap();
        let Some(Tag::Compound(data)) = root.get("Data") else { panic!("Data compound") };
        assert_eq!(data.get_long("DayTime"), Some(24000 + 18000));
        assert_eq!(data.get_long("GameTime"), Some(123_456));
        assert_eq!(data.get_bool("raining"), Some(true));
        assert_eq!(data.get_bool("thundering"), Some(true));
        assert_eq!(data.get_int("RainTime"), Some(4321));
        assert_eq!(data.get_int("ThunderTime"), Some(987));

        let back = level_data_from_nbt(&root);
        assert_eq!(back.day_time, 24000 + 18000);
        assert_eq!(back.game_time, 123_456);
        assert!(back.raining && back.thundering);
        assert_eq!(back.rain_time, 4321);
        assert_eq!(back.thunder_time, 987);
        assert_eq!(back.seed, level.seed, "seed still round-trips");
    }

    #[test]
    fn a_level_dat_without_clock_keys_falls_back_to_defaults() {
        let mut root = Compound::new();
        let mut data = Compound::new();
        data.put_int("DataVersion", 1);
        data.put_long("seed", 7);
        root.put_compound("Data", data);
        let level = level_data_from_nbt(&root);
        assert_eq!(level.day_time, 0);
        assert_eq!(level.game_time, 0);
        assert!(!level.raining && !level.thundering);
        assert_eq!(level.rain_time, crate::worldclock::RAIN_MIN_TICKS);
    }

    #[test]
    fn player_data_persists_vitals_with_vanilla_keys() {
        // E73: ServerPlayer/LivingEntity/FoodData keys + the `abilities` packed
        // record (`Player.java:641-650`, `FoodData.java:88-91`,
        // `ServerPlayer.java:2163`, `Abilities.java:66-85`).
        let mut vitals = Vitals {
            health: 13.5,
            food: 17,
            saturation: 2.5,
            exhaustion: 0.75,
            xp_progress: 0.25,
            xp_level: 7,
            xp_total: 120,
            ..Vitals::default()
        };
        vitals.set_game_mode(GameMode::Creative);
        let player = StoredPlayer {
            inventory: crate::inventory::PlayerInventory::new(),
            vitals,
            pos: Some((8.5, 64.0, -3.25)),
            rotation: Some((90.0, -12.5)),
            last_death: Some((1, 62, 7)),
            ..StoredPlayer::default()
        };
        let root = player_data_to_nbt(&player);

        assert_eq!(root.get_float("Health"), Some(13.5));
        assert_eq!(root.get_int("foodLevel"), Some(17));
        assert_eq!(root.get_float("foodSaturationLevel"), Some(2.5));
        assert_eq!(root.get_float("foodExhaustionLevel"), Some(0.75));
        assert_eq!(root.get_float("XpP"), Some(0.25));
        assert_eq!(root.get_int("XpLevel"), Some(7));
        assert_eq!(root.get_int("XpTotal"), Some(120));
        assert_eq!(root.get_int("playerGameType"), Some(1));
        assert_eq!(root.get_float("AbsorptionAmount"), Some(0.0));
        // E79: 位姿与死亡点的 NBT 形态
        match root.get("Pos") {
            Some(Tag::List(v)) => assert_eq!(
                v.iter().map(|x| match x { Tag::Double(d) => *d, _ => f64::NAN }).collect::<Vec<_>>(),
                vec![8.5, 64.0, -3.25]
            ),
            other => panic!("Pos must be a double list, got {other:?}"),
        }
        assert!(matches!(root.get("Rotation"), Some(Tag::List(v)) if v.len() == 2));
        assert!(matches!(root.get("LastDeathLocation"), Some(Tag::Compound(_))));
        let back = player_data_from_nbt(&root);
        assert_eq!(back.pos, Some((8.5, 64.0, -3.25)));
        assert_eq!(back.rotation, Some((90.0, -12.5)));
        assert_eq!(back.last_death, Some((1, 62, 7)));

        let Some(Tag::Compound(abilities)) = root.get("abilities") else {
            panic!("abilities must be a compound (Abilities.Packed.CODEC)")
        };
        assert_eq!(abilities.get_bool("invulnerable"), Some(true));
        assert_eq!(abilities.get_bool("mayfly"), Some(true));
        assert_eq!(abilities.get_bool("instabuild"), Some(true));
        assert_eq!(abilities.get_bool("mayBuild"), Some(true));
        assert_eq!(abilities.get_float("flySpeed"), Some(0.05));
        assert_eq!(abilities.get_float("walkSpeed"), Some(0.1));

        let back = player_data_from_nbt(&root);
        assert_eq!(back.vitals, vitals);
    }

    #[test]
    fn player_file_round_trips_through_gzip_on_disk() {
        let dir = temp_dir("e72");
        let mut storage = WorldStorage::open(&dir);
        let inv = inventory_with(&[(0, item("dirt"), 3, 0), (5, item("diamond_pickaxe"), 1, 100)], 5);
        storage.save_player("Steve", &stored(inv.clone())).expect("save");
        assert!(dir.join("playerdata").join("Steve.dat").exists());

        let back = storage.load_player("Steve").expect("load");
        assert_eq!(back.inventory.entries(), inv.entries());
        assert_eq!(back.inventory.selected(), 5);
        assert_eq!(storage.player_file_counts(), (1, 1));

        // A second save rolls the previous file to `.dat_old`.
        storage.save_player("Steve", &stored(inv.clone())).expect("save again");
        assert!(dir.join("playerdata").join("Steve.dat_old").exists());
        // An unknown player has no file.
        assert!(storage.load_player("Nobody").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn native_property_states_survive_anvil_cold_reopen_and_cell_edit() {
        use crate::terrain::DimensionProfile;
        use crate::worldgen::WorldChunk;

        let root = temp_dir("native_property_state_reopen");
        std::fs::create_dir_all(&root).unwrap();
        let mut chunk = generate_chunk(0, 0, 42);
        {
            let section = &mut chunk.sections[8]; // y=64, Overworld section Y=0
            section.set_state(1, 0, 0, 8).expect("grass_block[snowy=true]");
            section.set_state(2, 0, 0, 5475).expect("non-default oak_stairs state");
        }
        chunk.set_block_in_section(1, 64, 0, crate::worldgen::DIRT);
        let section = &chunk.sections[8];
        assert_eq!(section.get(1, 0, 0), crate::worldgen::DIRT);
        assert_eq!(section.get_state(1, 0, 0), crate::block_states::state_of(crate::worldgen::DIRT));
        assert_eq!(section.get_state(2, 0, 0), 5475, "editing one cell must preserve its neighbor state");

        let mut storage = NativeDimensionRegionStorage::new(&root, DimensionKey::Overworld, 42);
        storage.save_chunk(&chunk).unwrap();
        storage.flush().unwrap();
        drop(storage);

        let mut reopened = NativeDimensionRegionStorage::new(&root, DimensionKey::Overworld, 42);
        let loaded = reopened.load_chunk_checked(0, 0).unwrap().expect("saved Native chunk");
        let loaded_section = &loaded.sections[8];
        assert_eq!(loaded_section.get(1, 0, 0), crate::worldgen::DIRT);
        assert_eq!(loaded_section.get_state(1, 0, 0), crate::block_states::state_of(crate::worldgen::DIRT));
        assert_eq!(loaded_section.get(2, 0, 0), crate::block_states::block_of_state(5475).unwrap());
        assert_eq!(loaded_section.get_state(2, 0, 0), 5475);
        assert_eq!(WorldChunk::from_full_chunk_nbt_native_with_profile(
            &loaded.to_full_chunk_nbt(), 42, DimensionProfile::OVERWORLD,
        ).unwrap().sections[8].get_state(2, 0, 0), 5475);
        drop(reopened);
        remove_test_dir_safely(&root);
    }

    #[test]
    fn legacy_overworld_worldstorage_preserves_property_palette_and_fails_closed_without_rewriting_bad_source() {
        use crate::nbt::Tag;

        // Exercise the production main-Overworld BlockWorld -> WorldStorage
        // path, rather than NativeDimensionRegionStorage.
        let root = temp_dir("legacy_property_palette_worldstorage");
        std::fs::create_dir_all(region_dir(&root)).unwrap();
        let mut chunk = generate_chunk(0, 0, 42);
        chunk.sections[8].set_state(2, 0, 0, 5475).expect("oak_stairs state");
        {
            let mut storage = WorldStorage::open(&root);
            storage.save_chunk(&chunk).unwrap();
            storage.flush().unwrap();
        }

        {
            let mut world = crate::block_interaction::BlockWorld::with_storage(42, &root);
            let loaded = world.try_get_or_generate(0, 0).unwrap();
            assert_eq!(loaded.sections[8].get_state(2, 0, 0), 5475,
                "legacy WorldStorage must decode Native palette properties");
            assert_eq!(world.chunks_loaded_from_storage(), 1);
            assert!(world.set_block_raw((1, 64, 0), crate::worldgen::DIRT));
            assert_eq!(world.state_at((2, 64, 0)), 5475,
                "editing an adjacent cell must retain the loaded property state");
            world.save_world().unwrap();
        }
        {
            let mut cold = crate::block_interaction::BlockWorld::with_storage(42, &root);
            let loaded = cold.try_get_or_generate(0, 0).unwrap();
            assert_eq!(loaded.sections[8].get(1, 0, 0), crate::worldgen::DIRT);
            assert_eq!(loaded.sections[8].get_state(2, 0, 0), 5475,
                "cold reopen after a single-cell edit must preserve the neighbor state");
        }
        drop(chunk);
        remove_test_dir_safely(&root);

        // Install one malformed, unknown property into a valid serialized
        // source chunk. Loading must fail closed and the bytes on disk must
        // remain unchanged even when the BlockWorld save path is invoked.
        let bad_root = temp_dir("legacy_property_palette_bad_source");
        std::fs::create_dir_all(region_dir(&bad_root)).unwrap();
        let mut bad_chunk = generate_chunk(0, 0, 42);
        bad_chunk.sections[8].set_state(2, 0, 0, 5475).unwrap();
        let bad_section_y = bad_chunk.sections[8].y;
        assert_eq!(bad_section_y, 4, "section index 8 is world Y=64..79 in the Overworld (-64 minY)");
        let expected_stairs_name = crate::state_props::native_state_name(5475).unwrap();
        assert!(bad_chunk.section_palettes(8).2.entries.contains(&expected_stairs_name),
            "live section Y={} at local (2,0,0) should serialize state 5475 as {}; palette={:?}",
            bad_section_y, expected_stairs_name, bad_chunk.section_palettes(8).2.entries);
        {
            let mut storage = WorldStorage::open(&bad_root);
            storage.save_chunk(&bad_chunk).unwrap();
            storage.flush().unwrap();
        }
        let region_path = bad_root.join("region/r.0.0.mca");
        let mut file = std::fs::File::open(&region_path).unwrap();
        let mut region = RegionFile::from_reader_checked(&mut file, DEFAULT_VERSION).unwrap();
        let (_, raw) = region.read_chunk_checked(chunk_slot(0, 0)).unwrap().unwrap();
        let mut nbt = chunk_nbt::chunk_from_bytes(&raw).unwrap();
        let mut sections = nbt.get_list("sections").unwrap().clone();
        let section_ys = sections.iter().filter_map(|tag| match tag {
            Tag::Compound(section) => section.get_byte("Y"),
            _ => None,
        }).collect::<Vec<_>>();
        let section = sections.iter_mut().find_map(|tag| match tag {
            Tag::Compound(section) if section.get_byte("Y") == Some(bad_section_y) => Some(section),
            _ => None,
        }).unwrap_or_else(|| panic!("serialized section Y={} absent; section Ys={:?}",
            bad_section_y, section_ys));
        let mut block_states = section.get_compound("block_states").unwrap().clone();
        let mut palette = block_states.get_list("palette").unwrap().clone();
        let stairs_index = palette.iter().position(|tag| {
            matches!(tag, Tag::String(name) if name == &expected_stairs_name)
        }).unwrap_or_else(|| panic!("state 5475 ({expected_stairs_name}) missing from serialized section Y={bad_section_y}; full palette={palette:#?}"));
        match &mut palette[stairs_index] {
            Tag::String(stairs) => *stairs = "minecraft:oak_stairs[facing=north,half=bottom,shape=straight,waterlogged=false,unknown=true]".into(),
            other => panic!("section Y={bad_section_y} state 5475 palette entry has unexpected tag: {other:?}"),
        }
        block_states.put_list("palette", palette);
        section.put_compound("block_states", block_states);
        nbt.put_list("sections", sections);
        region.write_chunk(chunk_slot(0, 0), &chunk_nbt::chunk_bytes(&nbt)).unwrap();
        std::fs::write(&region_path, region.to_file_bytes_checked().unwrap()).unwrap();
        drop(region);

        let source_bytes = std::fs::read(&region_path).unwrap();
        {
            let mut world = crate::block_interaction::BlockWorld::with_storage(42, &bad_root);
            let error = world.try_get_or_generate(0, 0).expect_err("unknown palette property must fail closed");
            assert!(error.contains("invalid properties") || error.contains("unknown"), "{error}");
            assert!(world.save_world().is_err(), "failed source load must lock world saving");
        }
        assert_eq!(std::fs::read(&region_path).unwrap(), source_bytes,
            "malformed source bytes must never be replaced by a fallback/default-state rewrite");
        drop(bad_chunk);
        remove_test_dir_safely(&bad_root);
    }

}
