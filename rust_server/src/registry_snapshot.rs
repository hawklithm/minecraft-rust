//! One immutable configuration epoch. The exact owned RegistryData bytes and
//! the reference context parsed from them are shared by every connection.
use component_core::registry_context::RegistryContext;
use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
const MAX_PACKET: usize = component_core::MAX_WIRE_BYTES;
const MAX_FILES: usize = 256;
#[derive(Debug)]
pub struct RegistrySnapshot {
    pub packets: Vec<Arc<[u8]>>,
    pub tags: Option<Arc<[u8]>>,
    pub context: Arc<RegistryContext>,
    pub legacy: bool,
    /// Noncryptographic change token; byte equality/fixture SHA256 is the
    /// provenance evidence, not this diagnostic CRC.
    pub wire_crc32c: u32,
}
fn read_limited(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() > limit {
        return Err(format!(
            "{} exceeds {limit} byte profile bound",
            path.display()
        ));
    }
    Ok(bytes)
}
fn profile_file(root: &Path, name: &str) -> Result<PathBuf, String> {
    let relative = Path::new(name);
    if name.is_empty()
        || !relative
            .components()
            .all(|p| matches!(p, Component::Normal(_)))
    {
        return Err("registry manifest path must stay within the configured directory".into());
    }
    let file = std::fs::canonicalize(root.join(relative))
        .map_err(|e| format!("registry file {name}: {e}"))?;
    if !file.starts_with(root) {
        return Err("registry manifest symlink leaves the configured directory".into());
    }
    Ok(file)
}
impl RegistrySnapshot {
    pub fn from_env() -> Result<Self, String> {
        if std::env::var("MC_CONFIG_LEGACY").is_ok_and(|v| v == "1") {
            return Ok(Self::legacy_fixture());
        }
        let root = std::env::var_os("MC_REGISTRY_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("../registry_data"));
        Self::from_directory(&root)
    }
    pub fn legacy_fixture() -> Self {
        let mut packet = Vec::new();
        crate::protocol::write_string(&mut packet, "minecraft:worldgen/biome");
        crate::protocol::write_varint(&mut packet, 0);
        let mut context = RegistryContext::default();
        context
            .observe_registry_data(&packet)
            .expect("fixed legacy fixture is valid framing");
        let wire_crc32c = component_core::hash_ops::crc32c(&packet);
        Self {
            packets: vec![Arc::from(packet)],
            tags: None,
            context: Arc::new(context),
            legacy: true,
            wire_crc32c,
        }
    }
    pub fn from_directory(directory: &Path) -> Result<Self, String> {
        let root = std::fs::canonicalize(directory)
            .map_err(|e| format!("registry directory {}: {e}", directory.display()))?;
        let manifest = read_limited(&profile_file(&root, "manifest.txt")?, 65536)?;
        let manifest =
            std::str::from_utf8(&manifest).map_err(|_| "registry manifest is not UTF8")?;
        let mut packets = Vec::new();
        let mut context = RegistryContext::default();
        let mut files = BTreeSet::new();
        let mut fingerprint = Vec::new();
        for line in manifest.lines() {
            if line.trim().is_empty() {
                continue;
            }
            if packets.len() >= MAX_FILES {
                return Err("registry profile has too many packet files".into());
            }
            let (file, size) = line
                .split_once('\t')
                .ok_or("registry manifest needs filename and size")?;
            if !files.insert(file.to_owned()) {
                return Err("duplicate registry manifest file".into());
            }
            let expected: usize = size.parse().map_err(|_| "invalid registry manifest size")?;
            let bytes = read_limited(&profile_file(&root, file)?, MAX_PACKET)?;
            if bytes.len() != expected {
                return Err(format!("registry manifest size mismatch: {file}"));
            }
            context
                .observe_registry_data(&bytes)
                .map_err(|e| format!("registry packet {file}: {e:?}"))?;
            fingerprint.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            fingerprint.extend_from_slice(&bytes);
            packets.push(Arc::from(bytes));
        }
        if packets.is_empty() {
            return Err("registry profile has no RegistryData packets".into());
        }
        let tags = if root.join("update_tags.bin").exists() {
            let bytes = read_limited(&profile_file(&root, "update_tags.bin")?, MAX_PACKET)?;
            fingerprint.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            fingerprint.extend_from_slice(&bytes);
            Some(Arc::from(bytes))
        } else {
            None
        };
        let wire_crc32c = component_core::hash_ops::crc32c(&fingerprint);
        Ok(Self {
            packets,
            tags,
            context: Arc::new(context),
            legacy: false,
            wire_crc32c,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Temp {
        path: PathBuf,
        base: PathBuf,
    }
    impl Temp {
        fn new() -> Self {
            let base = std::env::temp_dir().canonicalize().unwrap();
            let path = base.join(format!(
                "mc_registry_epoch_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir(&path).unwrap();
            Self { path, base }
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            if let Ok(path) = self.path.canonicalize() {
                assert!(path.starts_with(&self.base) && path != self.base);
                let _ = std::fs::remove_dir_all(path);
            }
        }
    }
    fn hex(s: &str) -> Vec<u8> {
        s.as_bytes()
            .chunks_exact(2)
            .map(|b| u8::from_str_radix(std::str::from_utf8(b).unwrap(), 16).unwrap())
            .collect()
    }
    fn profile() -> (Temp, serde_json::Value) {
        let root = Temp::new();
        let data: serde_json::Value =
            serde_json::from_str(include_str!("testdata/registry_context_26_3.json")).unwrap();
        let mut manifest = String::new();
        for row in data["frames"].as_array().unwrap() {
            let name = row["file"].as_str().unwrap();
            let bytes = hex(row["wire_hex"].as_str().unwrap());
            std::fs::write(root.path.join(name), &bytes).unwrap();
            manifest += &format!("{name}\t{}\n", bytes.len());
        }
        std::fs::write(root.path.join("manifest.txt"), manifest).unwrap();
        (root, data)
    }
    #[test]
    fn registry_epoch_keeps_exact_bytes_and_world_context_after_disk_changes() {
        let (root, data) = profile();
        let snapshot = RegistrySnapshot::from_directory(&root.path).unwrap();
        assert_eq!(snapshot.packets.len(), 32);
        for (index, row) in data["frames"].as_array().unwrap().iter().enumerate() {
            assert_eq!(
                snapshot.packets[index].as_ref(),
                hex(row["wire_hex"].as_str().unwrap())
            );
        }
        assert_eq!(
            snapshot
                .context
                .id_by_registry("minecraft:enchantment", "minecraft:sharpness"),
            Some(33)
        );
        let world = crate::block_interaction::BlockWorld::with_storage_context(
            42,
            root.path.join("world"),
            snapshot.context.clone(),
        );
        assert!(Arc::ptr_eq(&world.component_context, &snapshot.context));
        let index = data["frames"]
            .as_array()
            .unwrap()
            .iter()
            .position(|r| r["registry"] == "minecraft:enchantment")
            .unwrap();
        std::fs::write(root.path.join("enchantment.bin"), b"changed").unwrap();
        assert_eq!(
            snapshot.packets[index].as_ref(),
            hex(data["frames"][index]["wire_hex"].as_str().unwrap())
        );
        assert!(RegistrySnapshot::from_directory(&root.path).is_err());
    }
    #[test]
    fn malformed_registry_profiles_are_rejected_before_replay() {
        let (root, _) = profile();
        let original = std::fs::read_to_string(root.path.join("manifest.txt")).unwrap();
        let first = original.lines().next().unwrap();
        for bad in [
            "../outside.bin\t0\n".to_string(),
            format!("{first}\n{first}\n"),
            "enchantment.bin\t0\n".to_string(),
        ] {
            std::fs::write(root.path.join("manifest.txt"), bad).unwrap();
            assert!(RegistrySnapshot::from_directory(&root.path).is_err());
        }
        std::fs::write(root.path.join("oversize.bin"), vec![0; MAX_PACKET + 1]).unwrap();
        std::fs::write(
            root.path.join("manifest.txt"),
            format!("oversize.bin\t{}\n", MAX_PACKET + 1),
        )
        .unwrap();
        assert!(RegistrySnapshot::from_directory(&root.path).is_err());
    }
}
