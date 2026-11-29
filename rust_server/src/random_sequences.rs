//! Native 26.3 server-level `data/minecraft/random_sequences.dat` saved data.

use crate::clock_saved_data::{install_same_directory, read_bounded, scan_nbt_losses};
use crate::core::Xoroshiro128PlusPlus;
use crate::nbt::{self, Compound, Tag};
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub const NATIVE_DATA_VERSION: i32 = 5023;
const MAX_UNCOMPRESSED: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct RandomSequences {
    pub map: BTreeMap<String, Xoroshiro128PlusPlus>,
    pub salt: i32,
    pub include_world_seed: bool,
    pub include_sequence_id: bool,
    pub dirty: bool,
    root: Compound,
    unknown_sequences: BTreeMap<String, Compound>,
    unrepresentable_unknown: Option<String>,
}

impl Default for RandomSequences {
    fn default() -> Self {
        Self {
            map: BTreeMap::new(),
            salt: 0,
            include_world_seed: true,
            include_sequence_id: true,
            dirty: false,
            root: Compound::new(),
            unknown_sequences: BTreeMap::new(),
            unrepresentable_unknown: None,
        }
    }
}

impl RandomSequences {
    pub fn get(&mut self, id: &str, world_seed: i64) -> &mut Xoroshiro128PlusPlus {
        if !self.map.contains_key(id) {
            let seed = (if self.include_world_seed { world_seed } else { 0 }) ^ self.salt as i64;
            let random = if self.include_sequence_id {
                Xoroshiro128PlusPlus::for_sequence(seed, id)
            } else {
                Xoroshiro128PlusPlus::new(seed)
            };
            self.map.insert(id.to_string(), random);
            self.unknown_sequences.remove(id);
            self.dirty = true;
        }
        // The returned stream is mutated directly, so mark every access dirty
        // rather than losing advances made after an earlier save.
        self.dirty = true;
        self.map.get_mut(id).expect("sequence inserted above")
    }

    /// `Ok(None)` means absent. Every existing unreadable or invalid file errors.
    pub fn read(path: &Path) -> Result<Option<Self>, String> {
        let Some(bytes) = read_bounded(path, "random_sequences")? else {
            return Ok(None);
        };
        Self::decode_gzip(&bytes).map(Some)
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        install_same_directory(path, &self.encode_gzip()?)
    }

    pub fn sidecar_path(world_dir: &Path) -> PathBuf {
        world_dir.join("data/minecraft/random_sequences.dat")
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn clear_dirty(&mut self) {
        self.dirty = false;
    }

    pub fn validate_writable(&self) -> Result<(), String> {
        if let Some(reason) = &self.unrepresentable_unknown {
            return Err(format!("random_sequences cannot be written losslessly: {reason}"));
        }
        Self::from_root(self.build_root())?;
        Ok(())
    }

    pub fn root(&self) -> &Compound {
        &self.root
    }

    pub fn decode_gzip(bytes: &[u8]) -> Result<Self, String> {
        let mut decoder = GzDecoder::new(bytes);
        let mut raw = Vec::new();
        decoder
            .take(MAX_UNCOMPRESSED + 1)
            .read_to_end(&mut raw)
            .map_err(|error| format!("decompress random_sequences: {error}"))?;
        if raw.len() as u64 > MAX_UNCOMPRESSED {
            return Err("random_sequences exceeds NBT size limit".into());
        }
        let unrepresentable_unknown = scan_nbt_losses(&raw, "random_sequences")
            .map_err(|error| format!("scan random_sequences NBT: {error}"))?;
        let (name, root) =
            nbt::from_bytes(&raw).map_err(|error| format!("decode random_sequences NBT: {error:?}"))?;
        if !name.is_empty() {
            return Err("random_sequences NBT root name must be empty".into());
        }
        let mut saved = Self::from_root(root)?;
        saved.unrepresentable_unknown = unrepresentable_unknown;
        Ok(saved)
    }

    pub fn encode_gzip(&self) -> Result<Vec<u8>, String> {
        self.validate_writable()?;
        let raw = nbt::to_bytes_checked(&self.build_root(), "")
            .map_err(|error| format!("encode random_sequences NBT: {error:?}"))?;
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(&raw)
            .map_err(|error| format!("compress random_sequences: {error}"))?;
        encoder
            .finish()
            .map_err(|error| format!("finish random_sequences gzip: {error}"))
    }

    fn from_root(root: Compound) -> Result<Self, String> {
        if root.get_int("DataVersion") != Some(NATIVE_DATA_VERSION) {
            return Err(format!("random_sequences DataVersion must be {NATIVE_DATA_VERSION}"));
        }
        let data = root
            .get_compound("data")
            .ok_or("random_sequences lacks data compound")?;
        let salt = data
            .get_int("salt")
            .ok_or("random_sequences data.salt must be TAG_Int")?;
        let include_world_seed = optional_bool(data, "include_world_seed", true)?;
        let include_sequence_id = optional_bool(data, "include_sequence_id", true)?;
        let sequences = data
            .get_compound("sequences")
            .ok_or("random_sequences lacks data.sequences compound")?;
        if sequences.raw_utf16_entries().next().is_some() {
            return Err("random_sequences contains an unrepresentable sequence id".into());
        }
        let mut map = BTreeMap::new();
        let mut unknown_sequences = BTreeMap::new();
        for (id, tag) in sequences.iter() {
            let Tag::Compound(record) = tag else {
                return Err(format!("random_sequences sequence {id} must be a compound"));
            };
            let values = record
                .get_list("source")
                .ok_or_else(|| format!("random_sequences sequence {id} source must be a long list"))?;
            if values.len() != 2 || !matches!(values[0], Tag::Long(_)) || !matches!(values[1], Tag::Long(_)) {
                return Err(format!("random_sequences sequence {id} source must contain two longs"));
            }
            let lo = match values[0] { Tag::Long(value) => value, _ => unreachable!() };
            let hi = match values[1] { Tag::Long(value) => value, _ => unreachable!() };
            map.insert(id.clone(), Xoroshiro128PlusPlus::from_seed_pair(lo, hi));
            unknown_sequences.insert(id.clone(), record.clone());
        }
        Ok(Self {
            map,
            salt,
            include_world_seed,
            include_sequence_id,
            dirty: false,
            root,
            unknown_sequences,
            unrepresentable_unknown: None,
        })
    }

    fn build_root(&self) -> Compound {
        let mut root = self.root.clone();
        root.put_int("DataVersion", NATIVE_DATA_VERSION);
        let mut data = root.get_compound("data").cloned().unwrap_or_default();
        data.put_int("salt", self.salt);
        data.put_bool("include_world_seed", self.include_world_seed);
        data.put_bool("include_sequence_id", self.include_sequence_id);
        let mut sequences = Compound::new();
        for (id, random) in &self.map {
            let (lo, hi) = random.state();
            let mut record = self.unknown_sequences.get(id).cloned().unwrap_or_default();
            record.put("source", Tag::List(vec![Tag::Long(lo as i64), Tag::Long(hi as i64)]));
            sequences.put_compound(id, record);
        }
        data.put_compound("sequences", sequences);
        root.put_compound("data", data);
        root
    }
}

fn optional_bool(data: &Compound, name: &str, default: bool) -> Result<bool, String> {
    match data.get(name) {
        None => Ok(default),
        Some(Tag::Byte(value)) => Ok(*value != 0),
        Some(_) => Err(format!("random_sequences data.{name} must be TAG_Byte")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

    fn temp_dir() -> PathBuf {
        let serial = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        std::env::temp_dir().join(format!(
            "re_minecraft_random_sequences_{}_{nanos}_{serial}",
            std::process::id()
        ))
    }

    fn gzip(raw: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(raw).unwrap();
        encoder.finish().unwrap()
    }

    fn native_nbt() -> Compound {
        let mut record = Compound::new();
        record.put_list("source", vec![Tag::Long(11), Tag::Long(22)]);
        record.put_int("future_sequence_field", 33);
        let mut sequences = Compound::new();
        sequences.put_compound("minecraft:random", record);
        let mut data = Compound::new();
        data.put_int("salt", 17);
        data.put_bool("include_world_seed", false);
        data.put_bool("include_sequence_id", false);
        data.put_compound("sequences", sequences);
        data.put_string("future_data_field", "keep-data");
        let mut root = Compound::new();
        root.put_int("DataVersion", NATIVE_DATA_VERSION);
        root.put_compound("data", data);
        root.put_string("future_root_field", "keep-root");
        root
    }

    #[test]
    fn java_oracle_and_distinct_seeds() {
        let mut sequences = RandomSequences::default();
        assert_eq!(sequences.get("minecraft:random", 42).next_long(), 8_007_406_762_479_804_183);
        assert_eq!(sequences.get("minecraft:random", 42).next_long(), -1_883_559_729_832_246_606);
        assert!(sequences.is_dirty());
        assert_eq!(sequences.get("minecraft:other", 42).next_long(), -2_680_213_817_003_352_667);
        let mut other_world = RandomSequences::default();
        assert_eq!(other_world.get("minecraft:random", 43).next_long(), -58_455_668_630_188_474);

        let mut settings = RandomSequences { salt: 17, ..Default::default() };
        assert_eq!(settings.get("minecraft:random", 42).next_long(), 4_602_379_482_871_737_363);
        let mut negative_salt = RandomSequences { salt: -17, ..Default::default() };
        assert_eq!(negative_salt.get("minecraft:random", 42).next_long(), 3_821_707_577_246_051_581);
        let mut fixed = RandomSequences {
            salt: 17,
            include_world_seed: false,
            include_sequence_id: false,
            ..Default::default()
        };
        assert_eq!(fixed.get("minecraft:random", 42).next_long(), -7_251_943_217_130_613_116);
    }

    #[test]
    fn save_reopen_continues_the_same_sequence() {
        let dir = temp_dir();
        let path = RandomSequences::sidecar_path(&dir);
        let mut sequences = RandomSequences::default();
        assert_eq!(sequences.get("minecraft:random", 42).next_long(), 8_007_406_762_479_804_183);
        assert_eq!(sequences.get("minecraft:random", 42).next_long(), -1_883_559_729_832_246_606);
        sequences.save(&path).unwrap();
        sequences.clear_dirty();
        assert!(!sequences.is_dirty());

        let mut reopened = RandomSequences::read(&path).unwrap().unwrap();
        assert!(!reopened.is_dirty());
        assert_eq!(reopened.get("minecraft:random", 42).next_long(), 2_245_174_545_039_707_478);
        assert_eq!(reopened.get("minecraft:other", 42).next_long(), -2_680_213_817_003_352_667);
        reopened.clear_dirty();
        reopened.get("minecraft:random", 42);
        assert!(reopened.is_dirty(), "later access must schedule another save");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unknown_nbt_fields_survive_read_and_save() {
        let dir = temp_dir();
        let path = RandomSequences::sidecar_path(&dir);
        let mut saved = RandomSequences::decode_gzip(&gzip(&nbt::to_bytes(&native_nbt(), ""))).unwrap();
        assert_eq!(saved.salt, 17);
        assert!(!saved.include_world_seed);
        assert!(!saved.include_sequence_id);
        assert_eq!(saved.get("minecraft:random", 42).next_long(), 4_325_387);
        saved.save(&path).unwrap();

        let reopened = RandomSequences::read(&path).unwrap().unwrap();
        let root = reopened.root();
        assert_eq!(root.get_string("future_root_field"), Some("keep-root"));
        let data = root.get_compound("data").unwrap();
        assert_eq!(data.get_string("future_data_field"), Some("keep-data"));
        let record = data.get_compound("sequences").unwrap().get_compound("minecraft:random").unwrap();
        assert_eq!(record.get_int("future_sequence_field"), Some(33));
        assert_eq!(record.get_list("source").unwrap().len(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn corrupt_and_invalid_files_fail_closed() {
        let dir = temp_dir();
        let path = RandomSequences::sidecar_path(&dir);
        assert!(RandomSequences::read(&path).unwrap().is_none());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"not gzip").unwrap();
        assert!(RandomSequences::read(&path).unwrap_err().contains("decompress"));
        assert_eq!(std::fs::read(&path).unwrap(), b"not gzip");

        let mut invalid = native_nbt();
        invalid.put_int("DataVersion", 5022);
        assert!(RandomSequences::decode_gzip(&gzip(&nbt::to_bytes(&invalid, ""))).is_err());

        let mut invalid = native_nbt();
        let mut data = invalid.get_compound("data").unwrap().clone();
        let mut sequences = data.get_compound("sequences").unwrap().clone();
        let mut record = sequences.get_compound("minecraft:random").unwrap().clone();
        record.put_list("source", vec![Tag::Long(1)]);
        sequences.put_compound("minecraft:random", record);
        data.put_compound("sequences", sequences);
        invalid.put_compound("data", data);
        assert!(RandomSequences::decode_gzip(&gzip(&nbt::to_bytes(&invalid, ""))).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
