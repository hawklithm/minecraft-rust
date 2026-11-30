//! The client's own save catalogue. Importing arbitrary Java worlds is separate.

use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

const MARKER: &str = ".re_minecraft_world.json";
const BACKUP_DIR: &str = ".backups";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LocalGameMode { Survival, Creative }

impl LocalGameMode {
    pub fn property(self) -> &'static str {
        match self { Self::Survival => "survival", Self::Creative => "creative" }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LocalDifficulty { Peaceful, Easy, Normal, Hard }

impl LocalDifficulty {
    pub fn property(self) -> &'static str {
        match self {
            Self::Peaceful => "peaceful", Self::Easy => "easy",
            Self::Normal => "normal", Self::Hard => "hard",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LocalWorldPreset {
    #[default]
    Normal,
    Flat,
}

impl LocalWorldPreset {
    pub fn property(self) -> &'static str {
        match self { Self::Normal => "default", Self::Flat => "flat" }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldSettings {
    pub name: String,
    pub seed: String,
    pub game_mode: LocalGameMode,
    pub difficulty: LocalDifficulty,
    #[serde(default)]
    pub world_preset: LocalWorldPreset,
    #[serde(default)]
    pub hardcore: bool,
    #[serde(default)]
    pub allow_commands: bool,
    #[serde(default)]
    pub difficulty_locked: bool,
}

impl Default for WorldSettings {
    fn default() -> Self {
        Self { name: "New World".into(), seed: String::new(),
            game_mode: LocalGameMode::Survival, difficulty: LocalDifficulty::Normal,
            world_preset: LocalWorldPreset::Normal,
            hardcore: false, allow_commands: false, difficulty_locked: false }
    }
}

impl WorldSettings {
    fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() || self.name.chars().any(char::is_control) {
            return Err("Enter a world name without control characters".into());
        }
        if self.name.chars().count() > 128 || self.seed.chars().count() > 128 {
            return Err("World name and seed must each be at most 128 characters".into());
        }
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct WorldMarker {
    format: u32,
    protocol: u32,
    data_version: u32,
    id: String,
    settings: WorldSettings,
}

#[derive(Debug, Clone)]
pub struct OwnedWorld {
    pub id: String,
    pub directory: PathBuf,
    pub settings: WorldSettings,
}

/// A verified local backup of an owned world.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupRecord {
    pub id: String,
    pub name: String,
    pub directory: PathBuf,
}

#[derive(Debug, Clone)]
pub struct LocalWorlds { root: PathBuf }

impl LocalWorlds {
    pub fn new(root: PathBuf) -> Self { Self { root } }

    pub fn beside_options(options: &Path) -> Self {
        Self::new(options.parent().unwrap_or_else(|| Path::new(".")).join("saves"))
    }

    pub fn list(&self) -> Result<Vec<OwnedWorld>, String> {
        match fs::symlink_metadata(&self.root) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(format!("Read saves directory: {error}")),
            Ok(_) => ordinary_directory(&self.root)?,
        }
        let mut worlds = Vec::new();
        for entry in fs::read_dir(&self.root).map_err(|e| format!("List saves: {e}"))? {
            let entry = entry.map_err(|e| format!("Read save entry: {e}"))?;
            let Some(id) = entry.file_name().to_str().map(str::to_owned) else { continue };
            if !valid_id(&id) || ordinary_directory(&entry.path()).is_err() { continue; }
            if !entry.path().join(MARKER).try_exists().map_err(|e| format!("Read world marker: {e}"))? {
                continue;
            }
            worlds.push(self.open(&id)?);
        }
        worlds.sort_by(|a, b| a.settings.name.to_lowercase().cmp(&b.settings.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id)));
        Ok(worlds)
    }

    pub fn open(&self, id: &str) -> Result<OwnedWorld, String> {
        if !valid_id(id) { return Err("Invalid local world identifier".into()); }
        ordinary_directory(&self.root)?;
        let directory = self.root.join(id);
        ordinary_directory(&directory)?;
        let marker_path = directory.join(MARKER);
        let metadata = fs::symlink_metadata(&marker_path).map_err(|e| format!("Read world marker: {e}"))?;
        if !metadata.is_file() || is_reparse_point(&metadata) || metadata.len() > 16 * 1024 {
            return Err("Invalid local world marker".into());
        }
        let marker: WorldMarker = serde_json::from_slice(
            &fs::read(&marker_path).map_err(|e| format!("Read world marker: {e}"))?
        ).map_err(|e| format!("Invalid local world metadata: {e}"))?;
        if marker.format != 1 || marker.protocol != 777 || marker.data_version != 5023 || marker.id != id {
            return Err("This save is not an owned Java 26.3 local world".into());
        }
        marker.settings.validate()?;
        Ok(OwnedWorld { id: id.into(), directory, settings: marker.settings })
    }

    pub fn create(&self, mut settings: WorldSettings) -> Result<OwnedWorld, String> {
        if settings.hardcore {
            settings.game_mode = LocalGameMode::Survival;
            settings.difficulty = LocalDifficulty::Hard;
            settings.allow_commands = false;
        }
        settings.validate()?;
        fs::create_dir_all(&self.root).map_err(|e| format!("Create saves directory: {e}"))?;
        ordinary_directory(&self.root)?;
        let mut random = [0; 16];
        rand::thread_rng().fill_bytes(&mut random);
        let id = hex::encode(random);
        let directory = self.root.join(&id);
        // A collision returns an error; it never opens or replaces an existing save.
        fs::create_dir(&directory).map_err(|e| format!("Create world directory: {e}"))?;
        let marker = WorldMarker { format: 1, protocol: 777, data_version: 5023,
            id: id.clone(), settings: settings.clone() };
        let marker_path = directory.join(MARKER);
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&marker_path) {
            Ok(file) => file,
            Err(error) => {
                let _ = fs::remove_dir(&directory);
                return Err(format!("Create world metadata: {error}"));
            }
        };
        let result = (|| {
            let bytes = serde_json::to_vec_pretty(&marker).map_err(|e| format!("Encode world metadata: {e}"))?;
            file.write_all(&bytes).and_then(|_| file.sync_all())
                .map_err(|e| format!("Save world metadata: {e}"))
        })();
        drop(file);
        if let Err(error) = result {
            // Only these freshly created paths belong to this attempt. Never recurse.
            let _ = fs::remove_file(&marker_path);
            let _ = fs::remove_dir(&directory);
            return Err(error);
        }
        Ok(OwnedWorld { id, directory, settings })
    }

    /// Directory holding verified backups of owned worlds.
    pub fn backup_dir(&self) -> PathBuf {
        self.root.join(BACKUP_DIR)
    }

    /// Copy an owned world into the backup directory. A previous backup for the
    /// same id is replaced only after the new copy is fully written, so a
    /// failed copy never leaves a half-written backup behind.
    pub fn backup(&self, id: &str) -> Result<BackupRecord, String> {
        let world = self.open(id)?;
        let backup_root = self.backup_dir();
        fs::create_dir_all(&backup_root).map_err(|e| format!("Create backup directory: {e}"))?;
        ordinary_directory(&backup_root)?;
        let target = backup_root.join(&world.id);
        let temp = backup_root.join(format!(".tmp-{}", world.id));
        if temp.exists() {
            fs::remove_dir_all(&temp).map_err(|e| format!("Clear stale backup temp: {e}"))?;
        }
        copy_tree(&world.directory, &temp).map_err(|e| format!("Copy world backup: {e}"))?;
        if target.exists() {
            fs::remove_dir_all(&target).map_err(|e| format!("Replace old backup: {e}"))?;
        }
        fs::rename(&temp, &target).map_err(|e| format!("Install backup: {e}"))?;
        Ok(BackupRecord { id: world.id.clone(), name: world.settings.name.clone(), directory: target })
    }

    /// List verified backups, sorted by name then id like [`Self::list`].
    pub fn list_backups(&self) -> Result<Vec<BackupRecord>, String> {
        let backup_root = self.backup_dir();
        match fs::symlink_metadata(&backup_root) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(format!("Read backup directory: {error}")),
            Ok(_) => ordinary_directory(&backup_root)?,
        }
        let mut backups = Vec::new();
        for entry in fs::read_dir(&backup_root).map_err(|e| format!("List backups: {e}"))? {
            let entry = entry.map_err(|e| format!("Read backup entry: {e}"))?;
            let Some(id) = entry.file_name().to_str().map(str::to_owned) else { continue };
            if !valid_id(&id) || ordinary_directory(&entry.path()).is_err() { continue; }
            if !entry.path().join(MARKER).try_exists().map_err(|e| format!("Read backup marker: {e}"))? {
                continue;
            }
            let world = self.open_backup(&id)?;
            backups.push(BackupRecord { id: world.id, name: world.settings.name, directory: world.directory });
        }
        backups.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.id.cmp(&b.id)));
        Ok(backups)
    }

    /// Open a verified backup as a world (same marker validation as [`Self::open`]).
    pub fn open_backup(&self, id: &str) -> Result<OwnedWorld, String> {
        if !valid_id(id) { return Err("Invalid local backup identifier".into()); }
        ordinary_directory(&self.backup_dir())?;
        let directory = self.backup_dir().join(id);
        ordinary_directory(&directory)?;
        let marker_path = directory.join(MARKER);
        let metadata = fs::symlink_metadata(&marker_path).map_err(|e| format!("Read backup marker: {e}"))?;
        if !metadata.is_file() || is_reparse_point(&metadata) || metadata.len() > 16 * 1024 {
            return Err("Invalid local backup marker".into());
        }
        let marker: WorldMarker = serde_json::from_slice(
            &fs::read(&marker_path).map_err(|e| format!("Read backup marker: {e}"))?
        ).map_err(|e| format!("Invalid backup metadata: {e}"))?;
        if marker.format != 1 || marker.protocol != 777 || marker.data_version != 5023 || marker.id != id {
            return Err("This backup is not an owned Java 26.3 local world".into());
        }
        marker.settings.validate()?;
        Ok(OwnedWorld { id: id.into(), directory, settings: marker.settings })
    }

    /// Delete an owned world. The directory is removed only after the marker is
    /// verified, and the operation never follows symlinks or reparse points.
    pub fn delete(&self, id: &str) -> Result<(), String> {
        let world = self.open(id)?;
        ordinary_directory(&world.directory)?;
        fs::remove_dir_all(&world.directory).map_err(|e| format!("Delete world: {e}"))
    }

    /// Restore a verified backup as a new owned world. The backup is copied into
    /// the saves directory under a fresh id; the backup itself is preserved.
    pub fn recover(&self, backup_id: &str) -> Result<OwnedWorld, String> {
        let backup = self.open_backup(backup_id)?;
        fs::create_dir_all(&self.root).map_err(|e| format!("Create saves directory: {e}"))?;
        ordinary_directory(&self.root)?;
        let mut random = [0; 16];
        rand::thread_rng().fill_bytes(&mut random);
        let id = hex::encode(random);
        let directory = self.root.join(&id);
        // A collision returns an error; it never overwrites an existing save.
        fs::create_dir(&directory).map_err(|e| format!("Create recovery directory: {e}"))?;
        copy_tree(&backup.directory, &directory).map_err(|e| format!("Copy backup for recovery: {e}"))?;
        // The copied marker still names the backup's original id; rewrite it so
        // the recovered world is a distinct, self-consistent owned world.
        let marker_path = directory.join(MARKER);
        let mut marker: WorldMarker = serde_json::from_slice(
            &fs::read(&marker_path).map_err(|e| format!("Read recovered marker: {e}"))?
        ).map_err(|e| format!("Invalid recovered metadata: {e}"))?;
        marker.id = id.clone();
        fs::write(&marker_path, serde_json::to_vec_pretty(&marker)
            .map_err(|e| format!("Encode recovered metadata: {e}"))?)
            .map_err(|e| format!("Write recovered marker: {e}"))?;
        self.open(&id)
    }
}

/// Recursively copy a directory tree, refusing symlinks/reparse points.
fn copy_tree(source: &Path, target: &Path) -> Result<(), String> {
    fs::create_dir_all(target).map_err(|e| format!("Create copy target: {e}"))?;
    for entry in fs::read_dir(source).map_err(|e| format!("Read source: {e}"))? {
        let entry = entry.map_err(|e| format!("Read source entry: {e}"))?;
        let from = entry.path();
        let metadata = fs::symlink_metadata(&from).map_err(|e| format!("Read source metadata: {e}"))?;
        if is_reparse_point(&metadata) {
            return Err("Backup source contains a symbolic link".into());
        }
        let to = target.join(entry.file_name());
        if metadata.is_dir() {
            copy_tree(&from, &to)?;
        } else if metadata.is_file() {
            fs::copy(&from, &to).map_err(|e| format!("Copy file: {e}"))?;
        }
    }
    Ok(())
}

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn ordinary_directory(path: &Path) -> Result<(), String> {
    let metadata = fs::symlink_metadata(path).map_err(|e| format!("Read save directory: {e}"))?;
    if !metadata.is_dir() || is_reparse_point(&metadata) {
        return Err("Save directories must be ordinary directories".into());
    }
    Ok(())
}

fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)] {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))] { metadata.file_type().is_symlink() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_settings_default_and_legacy_marker_use_normal_preset() {
        assert_eq!(WorldSettings::default().world_preset, LocalWorldPreset::Normal);
        let legacy = r#"{
            "format":1,
            "protocol":777,
            "data_version":5023,
            "id":"0123456789abcdef0123456789abcdef",
            "settings":{
                "name":"Legacy World",
                "seed":"42",
                "game_mode":"survival",
                "difficulty":"normal",
                "hardcore":false,
                "allow_commands":false,
                "difficulty_locked":false
            }
        }"#;
        let marker: WorldMarker = serde_json::from_str(legacy).unwrap();
        assert_eq!(marker.settings.world_preset, LocalWorldPreset::Normal);
    }

    #[test]
    fn flat_world_preset_roundtrips_in_marker_json() {
        let settings = WorldSettings { world_preset: LocalWorldPreset::Flat, ..WorldSettings::default() };
        let marker = WorldMarker {
            format: 1,
            protocol: 777,
            data_version: 5023,
            id: "0123456789abcdef0123456789abcdef".into(),
            settings,
        };
        let encoded = serde_json::to_value(&marker).unwrap();
        assert_eq!(encoded["format"], 1);
        assert_eq!(encoded["protocol"], 777);
        assert_eq!(encoded["data_version"], 5023);
        assert_eq!(encoded["settings"]["world_preset"], "flat");
        let decoded: WorldMarker = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded.settings.world_preset, LocalWorldPreset::Flat);
    }

    #[test]
    fn owned_worlds_preserve_settings_and_ignore_unowned_saves() {
        let mut random = [0; 16];
        rand::thread_rng().fill_bytes(&mut random);
        let root = std::env::temp_dir().join(format!("mc_owned_worlds_{}", hex::encode(random)));
        let repository = LocalWorlds::new(root.clone());
        assert!(repository.list().unwrap().is_empty());
        let settings = WorldSettings { name: "本地世界 / ..".into(), seed: "-9223372036854775808".into(),
            game_mode: LocalGameMode::Creative, difficulty: LocalDifficulty::Hard,
            world_preset: LocalWorldPreset::Flat, allow_commands: true, ..WorldSettings::default() };
        let world = repository.create(settings.clone()).unwrap();
        assert_eq!(world.directory.parent(), Some(root.as_path()));
        assert_eq!(repository.open(&world.id).unwrap().settings, settings);
        fs::write(world.directory.join("level.dat"), b"do not overwrite").unwrap();
        let second = repository.create(settings.clone()).unwrap();
        assert_ne!(world.id, second.id);
        assert_eq!(fs::read(world.directory.join("level.dat")).unwrap(), b"do not overwrite");
        let alien = root.join("0123456789abcdef0123456789abcdef");
        fs::create_dir(&alien).unwrap();
        fs::write(alien.join("level.dat"), b"unowned").unwrap();
        assert!(repository.open("../world").is_err());
        assert!(repository.open("0123456789abcdef0123456789abcdef").is_err());
        let listed = repository.list().unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed.iter().find(|listed| listed.id == world.id).unwrap().settings.world_preset, LocalWorldPreset::Flat);
        let hardcore = repository.create(WorldSettings {
            hardcore: true, ..settings.clone()
        }).unwrap();
        let hardcore = repository.open(&hardcore.id).unwrap();
        assert_eq!(hardcore.settings.game_mode, LocalGameMode::Survival);
        assert_eq!(hardcore.settings.difficulty, LocalDifficulty::Hard);
        assert!(!hardcore.settings.allow_commands);
        fs::write(world.directory.join(MARKER), b"{}").unwrap();
        assert!(repository.open(&world.id).is_err());
        assert_eq!(fs::read(alien.join("level.dat")).unwrap(), b"unowned");
        assert!(repository.create(WorldSettings { name: " \n".into(), ..settings }).is_err());
        // Cleanup is confined to this test's verified unique temp root.
        let resolved = root.canonicalize().unwrap();
        let temp = std::env::temp_dir().canonicalize().unwrap();
        assert!(resolved.starts_with(&temp) && resolved != temp);
        fs::remove_dir_all(resolved).unwrap();
    }

    #[test]
    fn backup_delete_and_recover_round_trip_a_world() {
        let mut random = [0; 16];
        rand::thread_rng().fill_bytes(&mut random);
        let root = std::env::temp_dir().join(format!("mc_backup_worlds_{}", hex::encode(random)));
        let repository = LocalWorlds::new(root.clone());
        let settings = WorldSettings { name: "Backup World".into(), seed: "7".into(), ..WorldSettings::default() };
        let world = repository.create(settings.clone()).unwrap();
        fs::write(world.directory.join("level.dat"), b"saved data").unwrap();

        let backup = repository.backup(&world.id).unwrap();
        assert_eq!(backup.id, world.id);
        assert_eq!(backup.name, "Backup World");
        assert_eq!(fs::read(backup.directory.join("level.dat")).unwrap(), b"saved data");
        let backups = repository.list_backups().unwrap();
        assert_eq!(backups.len(), 1);
        assert_eq!(backups[0].id, world.id);

        repository.delete(&world.id).unwrap();
        assert!(repository.list().unwrap().is_empty(), "deleted world is gone");
        assert_eq!(repository.list_backups().unwrap().len(), 1, "the backup survives deletion");
        assert!(repository.open(&world.id).is_err(), "deleted world cannot be opened");

        let recovered = repository.recover(&world.id).unwrap();
        assert_ne!(recovered.id, world.id, "recovery uses a fresh id");
        assert_eq!(recovered.settings, settings);
        assert_eq!(fs::read(recovered.directory.join("level.dat")).unwrap(), b"saved data");
        let listed = repository.list().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, recovered.id);
        assert_eq!(repository.list_backups().unwrap().len(), 1, "recovery preserves the backup");

        let resolved = root.canonicalize().unwrap();
        let temp = std::env::temp_dir().canonicalize().unwrap();
        assert!(resolved.starts_with(&temp) && resolved != temp);
        fs::remove_dir_all(resolved).unwrap();
    }
}
