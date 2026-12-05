//! Resource/data pack loading, replicated from `net.minecraft.server.packs.*`
//! (see work/FINDINGS_LEDGER.md E19).
//!
//! pack.mcmeta `pack` section (PackMetadataSection L19, PackFormat L78-80):
//!   { "pack": { "description": <string|component>, "pack_format": int,
//!               "supported_formats": {"min_inclusive": n, "max_inclusive": m} } }
//! Packs are consulted in priority order (first hit wins) — mirrors
//! `PackResources#getResource`. Zip packs are read via the `zip` crate; folder
//! packs via the filesystem. `KnownPack` carries the negotiation payload sent in
//! the configuration stage (SelectKnownPacks, config id 0x0F).

use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// `InclusiveRange<i32>` equivalent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InclusiveRange {
    pub min_inclusive: i32,
    pub max_inclusive: i32,
}

impl InclusiveRange {
    pub fn new(min: i32, max: i32) -> Self {
        assert!(min <= max, "min > max");
        InclusiveRange { min_inclusive: min, max_inclusive: max }
    }
    pub fn contains(&self, v: i32) -> bool {
        (self.min_inclusive..=self.max_inclusive).contains(&v)
    }
}

#[derive(Debug, Clone)]
pub struct PackMetadata {
    pub description: Value, // string or component JSON
    pub pack_format: Option<i32>,
    pub supported_formats: Option<InclusiveRange>,
}

impl PackMetadata {
    /// Parse the `pack` object of a pack.mcmeta JSON value.
    pub fn from_json(meta: &Value) -> Result<PackMetadata, String> {
        let pack = meta.get("pack").and_then(|v| v.as_object()).ok_or("missing 'pack' object")?;
        let description = pack
            .get("description")
            .cloned()
            .ok_or("missing 'description'")?;
        let pack_format = pack.get("pack_format").and_then(|v| v.as_i64()).map(|v| v as i32);
        let supported_formats = pack.get("supported_formats").and_then(|v| v.as_object()).map(|r| {
            let min = r.get("min_inclusive").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            let max = r.get("max_inclusive").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            InclusiveRange::new(min, max)
        });
        Ok(PackMetadata { description, pack_format, supported_formats })
    }

    /// Plain-text view of the description (component -> text, string as-is).
    pub fn description_text(&self) -> String {
        match &self.description {
            Value::String(s) => s.clone(),
            Value::Object(m) => m.get("text").and_then(|v| v.as_str()).map(str::to_string).unwrap_or_default(),
            _ => String::new(),
        }
    }

    pub fn is_compatible(&self, format: i32) -> bool {
        if let Some(r) = self.supported_formats {
            return r.contains(format);
        }
        match self.pack_format {
            Some(f) => f == format,
            None => true,
        }
    }

    /// The built-in vanilla pack metadata (`ServerPacksSource` uses a
    /// `PackMetadataSection` with the vanilla description and the current
    /// server-data pack-format range). No explicit format means "compatible
    /// with anything", matching `is_compatible`.
    pub fn vanilla() -> Self {
        PackMetadata {
            description: Value::String("Minecraft vanilla data pack".to_string()),
            pack_format: None,
            supported_formats: None,
        }
    }
}

/// One pack: zip archive or folder.
#[derive(Debug, Clone)]
pub enum PackSource {
    Zip(PathBuf),
    Folder(PathBuf),
    Vanilla, // the built-in vanilla pack (implicit)
}

#[derive(Debug, Clone)]
pub struct Pack {
    pub source: PackSource,
    pub name: String,
    pub metadata: Option<PackMetadata>,
    /// Whether this is a data pack (contains data/) vs resource-only.
    pub is_data: bool,
}

impl Pack {
    pub fn new_zip(path: &Path) -> Result<Pack, String> {
        let metadata = read_pack_mcmeta_zip(path).ok_or("no pack.mcmeta")?;
        let name = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "pack".into());
        Ok(Pack {
            source: PackSource::Zip(path.to_path_buf()),
            name,
            metadata: Some(metadata),
            is_data: true,
        })
    }
    pub fn new_folder(path: &Path) -> Result<Pack, String> {
        let metadata = read_pack_mcmeta_folder(path).ok_or("no pack.mcmeta")?;
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "pack".into());
        Ok(Pack {
            source: PackSource::Folder(path.to_path_buf()),
            name,
            metadata: Some(metadata),
            is_data: path.join("data").is_dir(),
        })
    }

    /// Read one resource (relative path) from this pack, if present.
    pub fn read(&self, path: &str) -> Option<Vec<u8>> {
        match &self.source {
            PackSource::Zip(p) => {
                let file = std::fs::File::open(p).ok()?;
                let mut z = zip::ZipArchive::new(file).ok()?;
                let mut f = z.by_name(path).ok()?;
                let mut buf = Vec::new();
                use std::io::Read;
                f.read_to_end(&mut buf).ok()?;
                Some(buf)
            }
            PackSource::Folder(p) => std::fs::read(p.join(path)).ok(),
            PackSource::Vanilla => None,
        }
    }

    /// List immediate entries of a directory inside the pack (for discovery of
    /// functions/loot_tables/etc.). Returns empty for the vanilla source.
    pub fn list_dir(&self, dir: &str) -> Vec<String> {
        match &self.source {
            PackSource::Zip(p) => {
                let file = match std::fs::File::open(p) {
                    Ok(f) => f,
                    Err(_) => return Vec::new(),
                };
                let mut z = match zip::ZipArchive::new(file) {
                    Ok(z) => z,
                    Err(_) => return Vec::new(),
                };
                let prefix = if dir.is_empty() { String::new() } else { format!("{}/", dir) };
                let mut out = Vec::new();
                for i in 0..z.len() {
                    if let Ok(f) = z.by_index(i) {
                        if let Some(rest) = f.name().strip_prefix(&prefix) {
                            if !rest.is_empty() && !rest.contains('/') {
                                out.push(rest.to_string());
                            }
                        }
                    }
                }
                out.sort();
                out
            }
            PackSource::Folder(p) => {
                let d = if dir.is_empty() { p.clone() } else { p.join(dir) };
                std::fs::read_dir(&d)
                    .map(|rd| {
                        rd.filter_map(|e| e.ok())
                            .map(|e| e.file_name().to_string_lossy().to_string())
                            .collect()
                    })
                    .unwrap_or_default()
            }
            PackSource::Vanilla => Vec::new(),
        }
    }
}

fn read_pack_mcmeta_zip(p: &Path) -> Option<PackMetadata> {
    let file = std::fs::File::open(p).ok()?;
    let mut z = zip::ZipArchive::new(file).ok()?;
    let mut f = z.by_name("pack.mcmeta").ok()?;
    let mut buf = String::new();
    use std::io::Read;
    f.read_to_string(&mut buf).ok()?;
    let v: Value = serde_json::from_str(&buf).ok()?;
    PackMetadata::from_json(&v).ok()
}

fn read_pack_mcmeta_folder(p: &Path) -> Option<PackMetadata> {
    let s = std::fs::read_to_string(p.join("pack.mcmeta")).ok()?;
    let v: Value = serde_json::from_str(&s).ok()?;
    PackMetadata::from_json(&v).ok()
}

/// A set of packs consulted in order (first hit wins), mirroring `PackResources`.
#[derive(Debug, Clone, Default)]
pub struct PackSet {
    packs: Vec<Arc<Pack>>,
}

impl PackSet {
    pub fn new() -> Self {
        Self::default()
    }
    /// Higher-indexed packs shadow lower ones (vanilla is index 0, user packs on top).
    pub fn add(&mut self, pack: Pack) {
        self.packs.push(Arc::new(pack));
    }
    pub fn len(&self) -> usize {
        self.packs.len()
    }
    pub fn is_empty(&self) -> bool {
        self.packs.is_empty()
    }
    /// The packs in priority order (index 0 = lowest priority, last = highest).
    pub fn packs(&self) -> &[Arc<Pack>] {
        &self.packs
    }
    /// `PackResources#getResource` — last matching pack wins.
    pub fn read(&self, path: &str) -> Option<Vec<u8>> {
        self.packs.iter().rev().find_map(|p| p.read(path))
    }
    pub fn read_json(&self, path: &str) -> Option<Value> {
        let bytes = self.read(path)?;
        serde_json::from_slice(&bytes).ok()
    }
    pub fn read_text(&self, path: &str) -> Option<String> {
        let bytes = self.read(path)?;
        String::from_utf8(bytes).ok()
    }
    pub fn list_dir(&self, dir: &str) -> Vec<String> {
        // merge unique entries, last pack wins for name collision ordering
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for p in self.packs.iter().rev() {
            for name in p.list_dir(dir) {
                if seen.insert(name.clone()) {
                    out.push(name);
                }
            }
        }
        out
    }
    /// SelectKnownPacks payload: id + version + sha1 (vanilla pack id = "vanilla",
    /// version = current game version, sha1 = "" when unknown).
    pub fn known_packs(&self, version: &str) -> Vec<(String, String, String)> {
        self.packs
            .iter()
            .map(|p| (p.name.clone(), version.to_string(), String::new()))
            .collect()
    }
}

/// `net.minecraft.server.packs.repository.PackRepository` (server-26.3.jar).
///
/// Owns the pack **discovery / priority / reload / registry** lifecycle that
/// the parsing helpers above were missing. Vanilla's model
/// (`PackRepository.java`, `ServerPacksSource.java`, `FolderRepositorySource.java`):
///
/// * the built-in `vanilla` pack is always present and `required`, sitting at
///   the **bottom** of the selection (`PackSelectionConfig(false,
///   Position.BOTTOM, false)`), i.e. the **lowest** priority;
/// * `FolderRepositorySource.loadPacks` scans a directory for zip packs and
///   folder packs, ignoring entries without a `pack.mcmeta`;
/// * `PackRepository.reload()` re-discovers the available map and rebuilds the
///   selection from the previously selected ids — a pack that was never
///   selected stays available but unselected;
/// * server data packs live under `<world>/datapacks`
///   (`LevelResource.DATAPACK_DIR`).
///
/// `PackSet::read` consults packs in reverse, so a later pack in `selected`
/// shadows an earlier one — the `selected` order is the priority order.

/// The built-in vanilla pack id (`PackLocationInfo("vanilla", ...)`).
pub const VANILLA_PACK_ID: &str = "vanilla";

/// `net.minecraft.world.level.storage.LevelResource.DATAPACK_DIR`.
pub const DATAPACK_DIR: &str = "datapacks";

/// A pack registry: the available packs plus the ordered selection.
#[derive(Debug, Clone)]
pub struct PackRepository {
    datapack_dir: PathBuf,
    available: BTreeMap<String, Pack>,
    selected: Vec<Pack>,
}

impl PackRepository {
    /// Discover every pack under `datapack_dir` plus the built-in vanilla
    /// pack. The vanilla pack is selected first; discovered packs follow in
    /// name order (the `available` map is a `BTreeMap`).
    pub fn discover(datapack_dir: &Path) -> Result<PackRepository, String> {
        let mut available: BTreeMap<String, Pack> = BTreeMap::new();
        available.insert(VANILLA_PACK_ID.to_string(), vanilla_pack());
        discover_folder_packs(datapack_dir, &mut available)?;
        // The vanilla pack is required and sits at the bottom of the selection
        // (lowest priority); discovered packs follow in name order.
        let mut selected: Vec<Pack> = Vec::with_capacity(available.len());
        if let Some(vanilla) = available.get(VANILLA_PACK_ID) {
            selected.push(vanilla.clone());
        }
        for pack in available.values() {
            if pack.name != VANILLA_PACK_ID {
                selected.push(pack.clone());
            }
        }
        Ok(PackRepository {
            datapack_dir: datapack_dir.to_path_buf(),
            available,
            selected,
        })
    }

    /// A registry with only the vanilla pack selected, used when discovery
    /// cannot proceed.
    pub fn vanilla_only(datapack_dir: &Path) -> PackRepository {
        let vanilla = vanilla_pack();
        let mut available = BTreeMap::new();
        available.insert(VANILLA_PACK_ID.to_string(), vanilla.clone());
        PackRepository {
            datapack_dir: datapack_dir.to_path_buf(),
            available,
            selected: vec![vanilla],
        }
    }

    /// `PackRepository.reload`: re-discover from the recorded datapack
    /// directory and rebuild the selection, preserving the previously selected
    /// ids (and their order) that still exist.
    pub fn reload(&mut self) -> Result<(), String> {
        let previous = self.selected_ids();
        let rebuilt = PackRepository::discover(&self.datapack_dir)?;
        let mut selected: Vec<Pack> = Vec::new();
        // The vanilla pack is required and always re-inserted at the bottom.
        if let Some(vanilla) = rebuilt.get(VANILLA_PACK_ID) {
            selected.push(vanilla.clone());
        }
        for id in &previous {
            if id == VANILLA_PACK_ID {
                continue;
            }
            if let Some(pack) = rebuilt.get(id) {
                if !selected.iter().any(|p| p.name == *id) {
                    selected.push(pack.clone());
                }
            }
        }
        self.available = rebuilt.available;
        self.selected = selected;
        Ok(())
    }

    /// The selected packs in priority order (vanilla first).
    pub fn selected(&self) -> &[Pack] {
        &self.selected
    }

    /// Every available pack id, sorted.
    pub fn available_ids(&self) -> Vec<String> {
        self.available.keys().cloned().collect()
    }

    /// The selected pack ids in priority order.
    pub fn selected_ids(&self) -> Vec<String> {
        self.selected.iter().map(|p| p.name.clone()).collect()
    }

    /// Look up an available pack by id.
    pub fn get(&self, id: &str) -> Option<&Pack> {
        self.available.get(id)
    }

    /// Whether a pack id is available.
    pub fn is_available(&self, id: &str) -> bool {
        self.available.contains_key(id)
    }

    /// `PackRepository.addPack`: select an available pack that is not already
    /// selected, appending it at the end (highest priority).
    pub fn enable(&mut self, id: &str) -> bool {
        let Some(pack) = self.available.get(id).cloned() else { return false };
        if self.selected.iter().any(|p| p.name == id) {
            return false;
        }
        self.selected.push(pack);
        true
    }

    /// `PackRepository.removePack`: drop a selected pack. The vanilla pack is
    /// required and cannot be disabled.
    pub fn disable(&mut self, id: &str) -> bool {
        if id == VANILLA_PACK_ID {
            return false;
        }
        let Some(index) = self.selected.iter().position(|p| p.name == id) else {
            return false;
        };
        self.selected.remove(index);
        true
    }

    /// The selection as a `PackSet` for resource reads. Later packs win, so
    /// the order here is the priority order.
    pub fn pack_set(&self) -> PackSet {
        let mut set = PackSet::new();
        for pack in &self.selected {
            set.add(pack.clone());
        }
        set
    }
}

/// The built-in vanilla pack (`ServerPacksSource.VANILLA_PACK_INFO`).
fn vanilla_pack() -> Pack {
    Pack {
        source: PackSource::Vanilla,
        name: VANILLA_PACK_ID.to_string(),
        metadata: Some(PackMetadata::vanilla()),
        is_data: true,
    }
}

/// `FolderRepositorySource.loadPacks` — scan one directory for zip packs and
/// folder packs, ignoring entries without a `pack.mcmeta`.
fn discover_folder_packs(
    dir: &Path,
    available: &mut BTreeMap<String, Pack>,
) -> Result<(), String> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        // A missing datapack directory is an empty selection, not an error.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("list {}: {error}", dir.display())),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let pack = if name.ends_with(".zip") {
            Pack::new_zip(&path).ok()
        } else if path.is_dir() {
            Pack::new_folder(&path).ok()
        } else {
            None
        };
        if let Some(pack) = pack {
            available.insert(pack.name.clone(), pack);
        }
    }
    Ok(())
}

/// Parse a datapack function file (line-based, `#` comments) — used later by the
/// command system (L4-407). Kept here because it is a pure text utility.
pub fn parse_function_lines(src: &str) -> Vec<String> {
    src.lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_pack_mcmeta_full() {
        let v: Value = serde_json::from_str(
            r#"{"pack":{"description":"a pack","pack_format":48,"supported_formats":{"min_inclusive":40,"max_inclusive":52}}}"#,
        )
        .unwrap();
        let m = PackMetadata::from_json(&v).unwrap();
        assert_eq!(m.description_text(), "a pack");
        assert_eq!(m.pack_format, Some(48));
        assert_eq!(m.supported_formats, Some(InclusiveRange::new(40, 52)));
        assert!(m.is_compatible(48));
        assert!(!m.is_compatible(53));
    }

    #[test]
    fn parse_pack_mcmeta_component_desc() {
        let v: Value = serde_json::from_str(
            r#"{"pack":{"description":{"text":"bold","bold":true},"pack_format":48}}"#,
        )
        .unwrap();
        let m = PackMetadata::from_json(&v).unwrap();
        assert_eq!(m.description_text(), "bold");
        assert!(m.is_compatible(48));
        assert!(!m.is_compatible(47));
    }

    #[test]
    fn folder_pack_read_and_list() {
        let dir = std::env::temp_dir().join(format!("packtest_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("data/mc/function")).unwrap();
        std::fs::write(dir.join("pack.mcmeta"), r#"{"pack":{"description":"t","pack_format":1}}"#).unwrap();
        std::fs::write(dir.join("data/mc/function/a.mcfunction"), "say hi").unwrap();
        std::fs::write(dir.join("data/mc/function/b.mcfunction"), "say yo").unwrap();

        let pack = Pack::new_folder(&dir).unwrap();
        assert_eq!(pack.name, dir.file_name().unwrap().to_string_lossy());
        assert_eq!(pack.metadata.as_ref().unwrap().description_text(), "t");
        assert_eq!(pack.read("data/mc/function/a.mcfunction").unwrap(), b"say hi");
        let mut names = pack.list_dir("data/mc/function");
        names.sort();
        assert_eq!(names, vec!["a.mcfunction", "b.mcfunction"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn packset_last_wins() {
        let a = std::env::temp_dir().join(format!("pkset_a_{}", std::process::id()));
        let b = std::env::temp_dir().join(format!("pkset_b_{}", std::process::id()));
        for (d, content) in [(&a, "first"), (&b, "second")] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("pack.mcmeta"), r#"{"pack":{"description":"x","pack_format":1}}"#).unwrap();
            std::fs::write(d.join("v.txt"), content).unwrap();
        }
        let mut set = PackSet::new();
        set.add(Pack::new_folder(&a).unwrap());
        set.add(Pack::new_folder(&b).unwrap());
        assert_eq!(set.read_text("v.txt").as_deref(), Some("second"));
        assert_eq!(set.len(), 2);
        let _ = std::fs::remove_dir_all(&a);
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn function_line_parsing() {
        let lines = parse_function_lines("# comment\nsay a\n  say b  \n\n#end");
        assert_eq!(lines, vec!["say a".to_string(), "say b".to_string()]);
    }

    fn temp_dir(label: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "re_minecraft_packrepo_{}_{}_{}",
            label,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ))
    }

    fn write_zip_pack(path: &std::path::Path, name: &str, resource: &str, content: &[u8]) {
        use std::io::Write;
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = || {
            zip::write::FileOptions::<zip::write::ExtendedFileOptions>::default()
                .compression_method(zip::CompressionMethod::Stored)
        };
        zip.start_file("pack.mcmeta", options()).unwrap();
        zip.write_all(
            format!(r#"{{"pack":{{"description":"{name}","pack_format":1}}}}"#).as_bytes(),
        )
        .unwrap();
        zip.start_file(resource, options()).unwrap();
        zip.write_all(content).unwrap();
        zip.finish().unwrap();
    }

    #[test]
    fn discover_finds_vanilla_and_datapacks_in_priority_order() {
        let dir = temp_dir("discover");
        let datapacks = dir.join("datapacks");
        std::fs::create_dir_all(datapacks.join("alpha")).unwrap();
        std::fs::write(
            datapacks.join("alpha/pack.mcmeta"),
            r#"{"pack":{"description":"alpha","pack_format":1}}"#,
        )
        .unwrap();
        std::fs::create_dir_all(datapacks.join("alpha/data/minecraft/loot_table")).unwrap();
        std::fs::write(
            datapacks.join("alpha/data/minecraft/loot_table/test.json"),
            b"alpha",
        )
        .unwrap();
        write_zip_pack(
            &datapacks.join("beta.zip"),
            "beta",
            "data/minecraft/loot_table/test.json",
            b"beta",
        );
        // A non-pack entry is ignored, like `FolderRepositorySource`.
        std::fs::write(datapacks.join("notes.txt"), b"hello").unwrap();

        let repository = PackRepository::discover(&datapacks).unwrap();
        assert_eq!(
            repository.available_ids(),
            vec!["alpha".to_string(), "beta".to_string(), "vanilla".to_string()]
        );
        // Vanilla is selected first: the lowest priority.
        assert_eq!(
            repository.selected_ids(),
            vec![
                "vanilla".to_string(),
                "alpha".to_string(),
                "beta".to_string()
            ]
        );
        let vanilla = repository.get("vanilla").unwrap();
        assert!(matches!(vanilla.source, PackSource::Vanilla));
        assert!(vanilla.is_data);

        // A later pack in the selection shadows an earlier one.
        let set = repository.pack_set();
        assert_eq!(
            set.read("data/minecraft/loot_table/test.json").unwrap(),
            b"beta"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reload_preserves_selection_and_exposes_new_packs() {
        let dir = temp_dir("reload");
        let datapacks = dir.join("datapacks");
        std::fs::create_dir_all(datapacks.join("alpha")).unwrap();
        std::fs::write(
            datapacks.join("alpha/pack.mcmeta"),
            r#"{"pack":{"description":"alpha","pack_format":1}}"#,
        )
        .unwrap();

        let mut repository = PackRepository::discover(&datapacks).unwrap();
        assert_eq!(
            repository.selected_ids(),
            vec!["vanilla".to_string(), "alpha".to_string()]
        );
        assert!(repository.disable("alpha"));
        assert_eq!(repository.selected_ids(), vec!["vanilla".to_string()]);

        // A new pack appears on disk.
        std::fs::create_dir_all(datapacks.join("beta")).unwrap();
        std::fs::write(
            datapacks.join("beta/pack.mcmeta"),
            r#"{"pack":{"description":"beta","pack_format":1}}"#,
        )
        .unwrap();
        repository.reload().unwrap();

        // The disabled pack stays disabled; the new pack is available but
        // not selected (vanilla's `rebuildSelected` only re-adds requested ids).
        assert_eq!(
            repository.available_ids(),
            vec![
                "alpha".to_string(),
                "beta".to_string(),
                "vanilla".to_string()
            ]
        );
        assert_eq!(repository.selected_ids(), vec!["vanilla".to_string()]);

        assert!(repository.enable("beta"));
        assert_eq!(
            repository.selected_ids(),
            vec!["vanilla".to_string(), "beta".to_string()]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn enable_disable_follow_the_native_rules() {
        let mut repository = PackRepository::vanilla_only(std::path::Path::new("datapacks"));
        assert_eq!(repository.selected_ids(), vec!["vanilla".to_string()]);
        // The vanilla pack is required and cannot be disabled.
        assert!(!repository.disable("vanilla"));
        // Enabling an unknown pack fails.
        assert!(!repository.enable("missing"));
        // Disabling an unselected pack fails.
        assert!(!repository.disable("missing"));
    }
}
