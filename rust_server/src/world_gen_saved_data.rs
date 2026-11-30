//! Native 26.3 `data/minecraft/world_gen_settings.dat` saved data.
//!
//! This preserves the codec payload as an opaque NBT tree. The project currently
//! consumes only its seed; retaining the dimensions map does not execute custom
//! dimension generators.

use crate::nbt::{self, Compound, Tag};
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub const NATIVE_DATA_VERSION: i32 = 5023;
pub const NATIVE_SEED: i64 = 42;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorldPreset { Normal, Flat }

impl Default for WorldPreset {
    fn default() -> Self { Self::Normal }
}
const MAX_UNCOMPRESSED: u64 = 16 * 1024 * 1024;
const DEFAULT_NATIVE: &[u8] =
    include_bytes!("../data/minecraft/world_gen_settings_default_26_3.dat");

#[derive(Debug, Clone, PartialEq)]
pub struct WorldGenSavedData {
    root: Compound,
    raw_nbt: Vec<u8>,
}

impl WorldGenSavedData {
    /// Decode gzip named-NBT and validate the native saved-data envelope.
    pub fn decode_gzip(bytes: &[u8]) -> Result<Self, String> {
        let mut decoder = GzDecoder::new(bytes);
        let mut raw = Vec::new();
        decoder
            .take(MAX_UNCOMPRESSED + 1)
            .read_to_end(&mut raw)
            .map_err(|e| format!("decompress world_gen_settings: {e}"))?;
        if raw.len() as u64 > MAX_UNCOMPRESSED {
            return Err("world_gen_settings exceeds NBT size limit".into());
        }
        validate_nbt_consumed(&raw)?;
        let (name, root) =
            nbt::from_bytes(&raw).map_err(|e| format!("decode world_gen_settings NBT: {e:?}"))?;
        if !name.is_empty() {
            return Err("world_gen_settings NBT root name must be empty".into());
        }
        Self::from_root(root, raw)
    }

    pub fn read(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        Self::decode_gzip(&bytes)
    }

    pub fn encode_gzip(&self) -> Result<Vec<u8>, String> {
        self.validate()?;
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(&self.raw_nbt)
            .map_err(|e| format!("compress world_gen_settings: {e}"))?;
        encoder
            .finish()
            .map_err(|e| format!("finish world_gen_settings gzip: {e}"))
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        install_same_directory(path, &self.encode_gzip()?)
    }

    /// Build a fresh world record from the pinned native default, overriding
    /// only its seed. Native default dimensions remain opaque and unchanged.
    pub fn fresh(seed: i64) -> Result<Self, String> {
        Self::fresh_with_preset(seed, WorldPreset::Normal)
    }

    pub fn fresh_with_preset(seed: i64, preset: WorldPreset) -> Result<Self, String> {
        let mut data = Self::decode_gzip(DEFAULT_NATIVE)?;
        if preset == WorldPreset::Flat {
            data.apply_default_flat_preset()?;
            data.raw_nbt = nbt::to_bytes_checked(&data.root, "")
                .map_err(|e| format!("encode flat world_gen_settings NBT: {e:?}"))?;
        }
        if preset == WorldPreset::Normal {
            let seed_marker = [4, 0, 4, b's', b'e', b'e', b'd', 0, 0, 0, 0, 0, 0, 0, 42];
            let offset = data.raw_nbt.windows(seed_marker.len())
                .position(|window| window == seed_marker)
                .ok_or("pinned native default seed field changed")?;
            data.raw_nbt[offset + seed_marker.len() - 8..offset + seed_marker.len()]
                .copy_from_slice(&seed.to_be_bytes());
        }
        let mut payload = data.root.get_compound("data").ok_or("native default lacks data")?.clone();
        payload.put_long("seed", seed);
        data.root.put_compound("data", payload);
        if preset == WorldPreset::Flat {
            data.raw_nbt = nbt::to_bytes_checked(&data.root, "")
                .map_err(|e| format!("encode flat world_gen_settings NBT: {e:?}"))?;
        }
        Ok(data)
    }

    fn apply_default_flat_preset(&mut self) -> Result<(), String> {
        let mut data = self.root.get_compound("data").ok_or("native default lacks data")?.clone();
        let mut dimensions = data.get_compound("dimensions").ok_or("native default lacks dimensions")?.clone();
        let mut overworld = dimensions.get_compound("minecraft:overworld").ok_or("native default lacks overworld")?.clone();
        let mut generator = Compound::new();
        generator.put_string("type", "minecraft:flat");
        let mut settings = Compound::new();
        settings.put_string("biome", "minecraft:plains");
        settings.put_byte("features", 0);
        settings.put_byte("lakes", 0);
        settings.put_list("layers", vec![
            Tag::Compound(flat_layer("minecraft:bedrock", 1)),
            Tag::Compound(flat_layer("minecraft:dirt", 2)),
            Tag::Compound(flat_layer("minecraft:grass_block", 1)),
        ]);
        settings.put_list("structure_overrides", vec![
            Tag::String("minecraft:strongholds".into()),
            Tag::String("minecraft:villages".into()),
        ]);
        generator.put_compound("settings", settings);
        let mut biome = Compound::new();
        biome.put_string("type", "minecraft:fixed");
        biome.put_string("biome", "minecraft:plains");
        generator.put_compound("biome_source", biome);
        overworld.put_compound("generator", generator);
        dimensions.put_compound("minecraft:overworld", overworld);
        data.put_compound("dimensions", dimensions);
        self.root.put_compound("data", data);
        Ok(())
    }

    /// Read an existing record, or construct a fresh/migrated in-memory record
    /// without writing it. `created` is true only for the missing-file case.
    pub fn read_or_fresh(path: &Path, verified_seed: Option<i64>) -> Result<(Self, bool), String> {
        match std::fs::symlink_metadata(path) {
            Ok(_) => return Self::read(path).map(|saved| (saved, false)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
            Err(error) => return Err(format!("inspect {}: {error}", path.display())),
        }
        let seed = verified_seed.ok_or_else(|| {
            format!(
                "{} is absent and no verified world seed was supplied",
                path.display()
            )
        })?;
        Ok((Self::fresh(seed)?, true))
    }

    /// Load an existing sidecar, or initialize it only when the caller can
    /// positively identify a fresh-world seed or the legacy project's seed.
    /// `None` means an existing world with no recoverable seed and is rejected.
    pub fn load_or_initialize(path: &Path, seed: Option<i64>) -> Result<Self, String> {
        let (record, created) = Self::read_or_fresh(path, seed)?;
        if created {
            record.save(path)?;
        }
        Ok(record)
    }

    pub fn seed(&self) -> i64 {
        self.root
            .get_compound("data")
            .and_then(|d| d.get_long("seed"))
            .expect("validated seed")
    }

    pub fn data_version(&self) -> i32 {
        self.root
            .get_int("DataVersion")
            .expect("validated DataVersion")
    }

    /// Read-only access to the complete native envelope, including unknown tags.
    pub fn root(&self) -> &Compound {
        &self.root
    }

    pub(crate) fn from_root(root: Compound, raw_nbt: Vec<u8>) -> Result<Self, String> {
        let value = Self { root, raw_nbt };
        value.validate()?;
        Ok(value)
    }

    fn validate(&self) -> Result<(), String> {
        if self.root.get_int("DataVersion") != Some(NATIVE_DATA_VERSION) {
            return Err(format!(
                "world_gen_settings DataVersion must be {NATIVE_DATA_VERSION}"
            ));
        }
        let data = self
            .root
            .get_compound("data")
            .ok_or("world_gen_settings lacks data compound")?;
        if !matches!(data.get("seed"), Some(Tag::Long(_))) {
            return Err("world_gen_settings data.seed must be TAG_Long".into());
        }
        Ok(())
    }
}

fn flat_layer(block: &str, height: i8) -> Compound {
    let mut layer = Compound::new();
    layer.put_string("block", block);
    layer.put_byte("height", height);
    layer
}

/// Locate the sidecar using the corrected native namespace path.
pub fn sidecar_path(world_dir: &Path) -> PathBuf {
    world_dir
        .join("data")
        .join("minecraft")
        .join("world_gen_settings.dat")
}

fn install_same_directory(path: &Path, bytes: &[u8]) -> Result<(), String> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let parent = path.parent().ok_or("saved-data path has no parent")?;
    std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    let name = path
        .file_name()
        .ok_or("saved-data path has no filename")?
        .to_string_lossy();
    let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let temp = parent.join(format!(".{name}.{}.{serial}.tmp", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(|e| format!("create {}: {e}", temp.display()))?;
    let result = (|| {
        file.write_all(bytes)
            .map_err(|e| format!("write {}: {e}", temp.display()))?;
        file.sync_all()
            .map_err(|e| format!("sync {}: {e}", temp.display()))?;
        drop(file);
        // std::fs::rename replaces an existing file on Unix and Windows
        // (MoveFileExW replacement semantics), keeping replacement in one step.
        std::fs::rename(&temp, path).map_err(|e| format!("install {}: {e}", path.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

// The repository NBT decoder intentionally exposes a tree, not its byte cursor;
// this bounded structural scan rejects trailing junk before that projection.
fn validate_nbt_consumed(bytes: &[u8]) -> Result<(), String> {
    struct Cursor<'a> {
        b: &'a [u8],
        p: usize,
        nodes: usize,
    }
    impl<'a> Cursor<'a> {
        fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
            let end = self.p.checked_add(n).ok_or("NBT length overflow")?;
            let out = self.b.get(self.p..end).ok_or("truncated NBT")?;
            self.p = end;
            Ok(out)
        }
        fn u8(&mut self) -> Result<u8, String> {
            Ok(self.take(1)?[0])
        }
        fn i32(&mut self) -> Result<usize, String> {
            let n = i32::from_be_bytes(self.take(4)?.try_into().unwrap());
            if n < 0 {
                Err("negative NBT length".into())
            } else {
                Ok(n as usize)
            }
        }
        fn string(&mut self) -> Result<(), String> {
            let n = u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize;
            self.take(n)?;
            Ok(())
        }
        fn payload(&mut self, ty: u8, depth: usize) -> Result<(), String> {
            if depth > 512 {
                return Err("NBT nesting limit exceeded".into());
            }
            self.nodes += 1;
            if self.nodes > 2_000_000 {
                return Err("NBT node limit exceeded".into());
            }
            match ty {
                1 => {
                    self.take(1)?;
                }
                2 => {
                    self.take(2)?;
                }
                3 | 5 => {
                    self.take(4)?;
                }
                4 | 6 => {
                    self.take(8)?;
                }
                7 => {
                    let n = self.i32()?;
                    self.take(n)?;
                }
                8 => self.string()?,
                9 => {
                    let kind = self.u8()?;
                    let n = self.i32()?;
                    if kind > 12 || (kind == 0 && n != 0) {
                        return Err("invalid NBT list type".into());
                    }
                    for _ in 0..n {
                        self.payload(kind, depth + 1)?;
                    }
                }
                10 => loop {
                    let kind = self.u8()?;
                    if kind == 0 {
                        break;
                    }
                    if kind > 12 {
                        return Err("invalid NBT tag type".into());
                    }
                    self.string()?;
                    self.payload(kind, depth + 1)?;
                },
                11 => {
                    let n = self.i32()?;
                    self.take(n.checked_mul(4).ok_or("NBT length overflow")?)?;
                }
                12 => {
                    let n = self.i32()?;
                    self.take(n.checked_mul(8).ok_or("NBT length overflow")?)?;
                }
                _ => return Err("invalid NBT tag type".into()),
            }
            Ok(())
        }
    }
    let mut c = Cursor {
        b: bytes,
        p: 0,
        nodes: 0,
    };
    if c.u8()? != 10 {
        return Err("NBT root is not a compound".into());
    }
    c.string()?;
    c.payload(10, 0)?;
    if c.p != bytes.len() {
        return Err("trailing bytes after NBT root".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_path(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "world_gen_{label}_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn pinned_native_fixture_has_version_seed_and_all_three_dimensions() {
        let saved = WorldGenSavedData::decode_gzip(DEFAULT_NATIVE).unwrap();
        let dimensions = saved
            .root()
            .get_compound("data")
            .unwrap()
            .get_compound("dimensions")
            .unwrap();
        assert_eq!(saved.data_version(), 5023);
        assert_eq!(saved.seed(), 42);
        for key in [
            "minecraft:overworld",
            "minecraft:the_nether",
            "minecraft:the_end",
        ] {
            assert!(dimensions.contains(key));
        }
        assert!(!saved.encode_gzip().unwrap().is_empty());
        let mut original = Vec::new();
        GzDecoder::new(DEFAULT_NATIVE)
            .read_to_end(&mut original)
            .unwrap();
        let mut round_trip = Vec::new();
        GzDecoder::new(saved.encode_gzip().unwrap().as_slice())
            .read_to_end(&mut round_trip)
            .unwrap();
        assert_eq!(
            round_trip, original,
            "opaque saved data bytes must survive load/save"
        );
    }

    #[test]
    fn default_flat_preset_preserves_native_dimensions_and_round_trips() {
        let normal = WorldGenSavedData::fresh(-123).unwrap();
        let flat = WorldGenSavedData::fresh_with_preset(-123, WorldPreset::Flat).unwrap();
        let normal_data = normal.root().get_compound("data").unwrap();
        let flat_data = flat.root().get_compound("data").unwrap();
        let normal_dimensions = normal_data.get_compound("dimensions").unwrap();
        let flat_dimensions = flat_data.get_compound("dimensions").unwrap();
        for key in ["minecraft:the_nether", "minecraft:the_end"] {
            assert_eq!(normal_dimensions.get_compound(key), flat_dimensions.get_compound(key));
        }
        assert_eq!(flat_data.get_long("seed"), Some(-123));
        assert_eq!(flat_data.get_bool("generate_structures"), Some(true));
        assert_eq!(flat_data.get_bool("bonus_chest"), Some(false));
        let mut raw = Vec::new();
        GzDecoder::new(flat.encode_gzip().unwrap().as_slice()).read_to_end(&mut raw).unwrap();
        let (_, decoded) = nbt::from_bytes_utf16(&raw).unwrap();
        assert_eq!(&decoded, flat.root());
        assert!(crate::worldgen_plan::WorldgenPlan::from_saved_data(&flat).is_ok());
    }

    #[test]
    fn invalid_records_and_trailing_nbt_are_rejected() {
        assert!(WorldGenSavedData::decode_gzip(b"not gzip").is_err());
        let mut wrong = WorldGenSavedData::fresh(9).unwrap();
        wrong.root.put_int("DataVersion", 7);
        assert!(wrong.encode_gzip().is_err());
        let mut raw = nbt::to_bytes(wrong.root(), "");
        raw.push(0);
        let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
        gzip.write_all(&raw).unwrap();
        assert!(WorldGenSavedData::decode_gzip(&gzip.finish().unwrap()).is_err());
    }

    #[test]
    fn unknown_native_settings_survive_round_trip_without_reconstruction() {
        let native = WorldGenSavedData::fresh(-9).unwrap();
        let mut root = native.root().clone();
        let mut data = root.get_compound("data").unwrap().clone();
        data.put_string("modded_setting", "retain this value");
        root.put_compound("data", data);
        root.put_long("unknown_root_value", 123456789);
        let original = nbt::to_bytes(&root, "");
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&original).unwrap();
        let saved = WorldGenSavedData::decode_gzip(&encoder.finish().unwrap()).unwrap();
        let mut decoded = Vec::new();
        GzDecoder::new(saved.encode_gzip().unwrap().as_slice()).read_to_end(&mut decoded).unwrap();
        assert_eq!(decoded, original);
        assert_eq!(saved.seed(), -9);
    }

    #[test]
    fn creation_requires_verified_seed_and_persists_seed_on_reopen() {
        let path = temp_path("create");
        assert!(WorldGenSavedData::load_or_initialize(&path, None).is_err());
        let saved = WorldGenSavedData::load_or_initialize(&path, Some(-9876)).unwrap();
        assert_eq!(saved.seed(), -9876);
        assert_eq!(WorldGenSavedData::read(&path).unwrap().seed(), -9876);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn save_replaces_existing_sidecar_without_a_remove_then_rename_gap() {
        let path = temp_path("replace");
        std::fs::write(&path, b"old record").unwrap();
        WorldGenSavedData::fresh(77).unwrap().save(&path).unwrap();
        assert_eq!(WorldGenSavedData::read(&path).unwrap().seed(), 77);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn corrupt_existing_sidecar_is_not_replaced_or_treated_as_missing() {
        let path = temp_path("corrupt");
        std::fs::write(&path, b"corrupt existing bytes").unwrap();
        assert!(WorldGenSavedData::read_or_fresh(&path, Some(42)).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"corrupt existing bytes");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn failed_save_keeps_existing_bytes() {
        let dir = temp_path("failure");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("world_gen_settings.dat");
        std::fs::write(&path, b"prior").unwrap();
        // Parent path as a regular file makes staging fail before the target changes.
        let blocked = dir.join("blocked");
        std::fs::write(&blocked, b"x").unwrap();
        let record = WorldGenSavedData::fresh(42).unwrap();
        assert!(record.save(&blocked.join("child")).is_err());
        assert_eq!(std::fs::read(path).unwrap(), b"prior");
        let _ = std::fs::remove_dir_all(dir);
    }
}
