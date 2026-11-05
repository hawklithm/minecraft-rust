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
}