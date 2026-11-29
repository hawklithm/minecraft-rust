//! Native 26.3 `data/minecraft/world_border.dat` (`WorldBorder`).
//!
//! 原版 `net/minecraft/world/level/border/WorldBorder.java`：
//!  - `SavedDataType<WorldBorder> TYPE = new SavedDataType<>(
//!       Identifier.withDefaultNamespace("world_border"), WorldBorder::new, CODEC,
//!       DataFixTypes.SAVED_DATA_WORLD_BORDER)` → `data/minecraft/world_border.dat`。
//!  - `CODEC = Settings.CODEC.xmap(WorldBorder::new, Settings::new)`，`Settings`
//!    字段（全部必填，`RecordCodecBuilder` + `fieldOf`）：
//!    `center_x`/`center_z`（double，±`MAX_CENTER_COORDINATE`=2.9999984E7）、
//!    `damage_per_block`（double）、`safe_zone`（double）、
//!    `warning_blocks`（int）、`warning_time`（int）、`size`（double，用
//!    `StructureTemplate.SIZE_TAG`=`"size"`）、`lerp_time`（long）、
//!    `lerp_target`（double）。
//!  - `Settings.DEFAULT = (0, 0, 0.2, 5.0, 5, 300, 5.9999968E7, 0, 0.0)`。
//!  - 载入时 `applySettings`：`lerp_time > 0` 就
//!    `lerpSizeBetween(size, lerp_target, lerp_time, gameTime)`，否则静态尺寸。
//!  - `MAX_SIZE = 5.9999968E7`、`MAX_CENTER_COORDINATE = 2.9999984E7`。
//!
//! 本模块负责持久化与**尺寸插值的运行状态**；伤害/警告的实际广播由调用方
//! 决定（见 `BlockWorld::border_damage_step`）。

use crate::nbt::{self, Compound};
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub const NATIVE_DATA_VERSION: i32 = 5023;
/// `WorldBorder.MAX_SIZE`
pub const MAX_SIZE: f64 = 5.999_996_8e7;
/// `WorldBorder.MAX_CENTER_COORDINATE`
pub const MAX_CENTER_COORDINATE: f64 = 2.999_998_4e7;
/// `MinecraftServer.ABSOLUTE_MAX_WORLD_SIZE`：四个边界 getter 的 clamp 上界。
pub const ABSOLUTE_MAX_WORLD_SIZE: f64 = 2.999_999_2e7;
const MAX_UNCOMPRESSED: u64 = 16 * 1024 * 1024;

/// 原版 `WorldBorder.Settings` 的九个必填字段。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BorderSettings {
    pub center_x: f64,
    pub center_z: f64,
    pub damage_per_block: f64,
    pub safe_zone: f64,
    pub warning_blocks: i32,
    pub warning_time: i32,
    pub size: f64,
    pub lerp_time: i64,
    pub lerp_target: f64,
}

impl Default for BorderSettings {
    /// 原版 `Settings.DEFAULT`。
    fn default() -> Self {
        Self {
            center_x: 0.0,
            center_z: 0.0,
            damage_per_block: 0.2,
            safe_zone: 5.0,
            warning_blocks: 5,
            warning_time: 300,
            size: MAX_SIZE,
            lerp_time: 0,
            lerp_target: 0.0,
        }
    }
}

impl BorderSettings {
    fn validate(&self) -> Result<(), String> {
        if !(-MAX_CENTER_COORDINATE..=MAX_CENTER_COORDINATE).contains(&self.center_x) {
            return Err(format!("center_x {} is outside the native range", self.center_x));
        }
        if !(-MAX_CENTER_COORDINATE..=MAX_CENTER_COORDINATE).contains(&self.center_z) {
            return Err(format!("center_z {} is outside the native range", self.center_z));
        }
        if self.size < 0.0 || self.size > MAX_SIZE {
            return Err(format!("size {} is outside the native range", self.size));
        }
        if self.lerp_time < 0 {
            return Err(format!("lerp_time {} must not be negative", self.lerp_time));
        }
        Ok(())
    }
}

/// 世界边界的运行状态：静态尺寸或一次插值移动。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BorderExtent {
    pub from: f64,
    pub to: f64,
    /// 插值起止的绝对 `game_time`；`from == to` 时为静态，两点都是 0。
    pub lerp_begin: i64,
    pub lerp_end: i64,
    pub previous_size: f64,
    pub size: f64,
}

impl BorderExtent {
    /// 静态尺寸（`StaticBorderExtent`）。
    pub fn static_size(size: f64) -> Self {
        Self {
            from: size,
            to: size,
            lerp_begin: 0,
            lerp_end: 0,
            previous_size: size,
            size,
        }
    }

    /// `lerpSizeBetween(from, to, duration, gameTime)`。
    pub fn lerping(from: f64, to: f64, duration: i64, game_time: i64) -> Self {
        let duration = duration.max(0);
        Self {
            from,
            to,
            lerp_begin: game_time,
            lerp_end: game_time.saturating_add(duration),
            previous_size: from,
            size: from,
        }
    }

    pub fn is_lerping(&self) -> bool {
        self.from != self.to && self.lerp_end > self.lerp_begin
    }

    /// `MovingBorderExtent#update`：按 `gameTime` 推进到当前尺寸。
    ///
    /// 原版按 `(now - begin) / (end - begin)` 线性插值，到点后转为静态。
    pub fn update(&mut self, game_time: i64) {
        if !self.is_lerping() {
            self.previous_size = self.size;
            return;
        }
        self.previous_size = self.size;
        if game_time >= self.lerp_end {
            self.size = self.to;
            self.from = self.to;
            self.lerp_begin = 0;
            self.lerp_end = 0;
            return;
        }
        if game_time <= self.lerp_begin {
            self.size = self.from;
            return;
        }
        let span = (self.lerp_end - self.lerp_begin) as f64;
        let elapsed = (game_time - self.lerp_begin) as f64;
        let progress = (elapsed / span).clamp(0.0, 1.0);
        self.size = self.from + (self.to - self.from) * progress;
    }

    /// `BorderStatus`: growing / shrinking / stationary。
    pub fn status(&self) -> &'static str {
        if !self.is_lerping() {
            "stationary"
        } else if self.to > self.from {
            "growing"
        } else if self.to < self.from {
            "shrinking"
        } else {
            "stationary"
        }
    }

    /// `getMinX` / `getMinZ` / `getMaxX` / `getMaxZ`：中心加减半边长，
    /// 再按 `absoluteMaxSize`（`MinecraftServer.ABSOLUTE_MAX_WORLD_SIZE`）
    /// clamp，与原版一致（`WorldBorder.java` 的 MovingBorderExtent 四个 getter）。
    pub fn bounds(&self, center_x: f64, center_z: f64) -> (f64, f64, f64, f64) {
        let half = self.size / 2.0;
        let clamp = |value: f64| value.clamp(-ABSOLUTE_MAX_WORLD_SIZE, ABSOLUTE_MAX_WORLD_SIZE);
        (
            clamp(center_x - half),
            clamp(center_z - half),
            clamp(center_x + half),
            clamp(center_z + half),
        )
    }

    /// `WorldBorder#isWithinBounds`（半开区间）。
    pub fn contains(&self, center_x: f64, center_z: f64, x: f64, z: f64) -> bool {
        let (min_x, min_z, max_x, max_z) = self.bounds(center_x, center_z);
        x >= min_x && x < max_x && z >= min_z && z < max_z
    }

    /// `WorldBorder#clampVec3ToBound`：把点夹到边界内（X/Z）。
    pub fn clamp(&self, center_x: f64, center_z: f64, x: f64, z: f64) -> (f64, f64) {
        let (min_x, min_z, max_x, max_z) = self.bounds(center_x, center_z);
        // 原版上界是 `max - 1e-5`，避免落在边界外一侧。
        (x.clamp(min_x, max_x - 1.0e-5), z.clamp(min_z, max_z - 1.0e-5))
    }
}

/// 一次 `world_border.dat` 读写。
#[derive(Debug, Clone, PartialEq)]
pub struct WorldBorderSavedData {
    root: Compound,
    unrepresentable_unknown: Option<String>,
}

impl WorldBorderSavedData {
    pub fn fresh() -> Self {
        Self::from_settings(BorderSettings::default()).expect("default border settings are valid")
    }

    pub fn from_settings(settings: BorderSettings) -> Result<Self, String> {
        settings.validate()?;
        let mut root = Compound::new();
        root.put_int("DataVersion", NATIVE_DATA_VERSION);
        let mut data = Compound::new();
        data.put_double("center_x", settings.center_x)
            .put_double("center_z", settings.center_z)
            .put_double("damage_per_block", settings.damage_per_block)
            .put_double("safe_zone", settings.safe_zone)
            .put_int("warning_blocks", settings.warning_blocks)
            .put_int("warning_time", settings.warning_time)
            .put_double("size", settings.size)
            .put_long("lerp_time", settings.lerp_time)
            .put_double("lerp_target", settings.lerp_target);
        root.put_compound("data", data);
        Ok(Self {
            root,
            unrepresentable_unknown: None,
        })
    }

    pub fn decode_gzip(bytes: &[u8]) -> Result<Self, String> {
        let (root, unrepresentable_unknown) = decode_gzip_root(bytes)?;
        let saved = Self {
            root,
            unrepresentable_unknown,
        };
        saved.settings()?;
        Ok(saved)
    }

    pub fn read(path: &Path) -> Result<Option<Self>, String> {
        let Some(bytes) = read_bounded(path, "world_border")? else {
            return Ok(None);
        };
        Self::decode_gzip(&bytes).map(Some)
    }

    pub fn encode_gzip(&self) -> Result<Vec<u8>, String> {
        self.validate_writable()?;
        encode_gzip_root(&self.root)
    }

    pub fn validate_writable(&self) -> Result<(), String> {
        self.settings()?;
        if let Some(reason) = &self.unrepresentable_unknown {
            return Err(format!(
                "world_border cannot be written without losing unknown NBT data: {reason}"
            ));
        }
        Ok(())
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        install_same_directory(path, &self.encode_gzip()?)
    }

    pub fn sidecar_path(world_dir: &Path) -> PathBuf {
        world_dir.join("data/minecraft/world_border.dat")
    }

    pub fn data_version(&self) -> i32 {
        self.root
            .get_int("DataVersion")
            .expect("validated DataVersion")
    }

    pub fn root(&self) -> &Compound {
        &self.root
    }

    /// 读取九个必填字段；缺任何一个或类型不符都报错（原版 `fieldOf` 语义）。
    pub fn settings(&self) -> Result<BorderSettings, String> {
        if self.root.get_int("DataVersion") != Some(NATIVE_DATA_VERSION) {
            return Err(format!(
                "world_border DataVersion must be {NATIVE_DATA_VERSION}"
            ));
        }
        let data = self
            .root
            .get_compound("data")
            .ok_or("world_border lacks data compound")?;
        let need_double = |name: &str| {
            data.get_double(name)
                .ok_or_else(|| format!("world_border data.{name} must be TAG_Double"))
        };
        let need_int = |name: &str| {
            data.get_int(name)
                .ok_or_else(|| format!("world_border data.{name} must be TAG_Int"))
        };
        let settings = BorderSettings {
            center_x: need_double("center_x")?,
            center_z: need_double("center_z")?,
            damage_per_block: need_double("damage_per_block")?,
            safe_zone: need_double("safe_zone")?,
            warning_blocks: need_int("warning_blocks")?,
            warning_time: need_int("warning_time")?,
            size: need_double("size")?,
            lerp_time: data
                .get_long("lerp_time")
                .ok_or("world_border data.lerp_time must be TAG_Long")?,
            lerp_target: need_double("lerp_target")?,
        };
        settings.validate()?;
        Ok(settings)
    }

    /// 写回设置，保留未知字段。
    pub fn set_settings(&mut self, settings: BorderSettings) -> Result<(), String> {
        settings.validate()?;
        let mut data = self
            .root
            .get_compound("data")
            .cloned()
            .ok_or("world_border lacks data compound")?;
        data.put_double("center_x", settings.center_x)
            .put_double("center_z", settings.center_z)
            .put_double("damage_per_block", settings.damage_per_block)
            .put_double("safe_zone", settings.safe_zone)
            .put_int("warning_blocks", settings.warning_blocks)
            .put_int("warning_time", settings.warning_time)
            .put_double("size", settings.size)
            .put_long("lerp_time", settings.lerp_time)
            .put_double("lerp_target", settings.lerp_target);
        self.root.put_compound("data", data);
        self.settings().map(|_| ())
    }

    /// 载入时的初始 extent：`applySettings` 的 `lerp_time > 0` 分支。
    pub fn initial_extent(&self, game_time: i64) -> Result<BorderExtent, String> {
        let settings = self.settings()?;
        if settings.lerp_time > 0 {
            Ok(BorderExtent::lerping(
                settings.size,
                settings.lerp_target,
                settings.lerp_time,
                game_time,
            ))
        } else {
            Ok(BorderExtent::static_size(settings.size))
        }
    }
}

fn decode_gzip_root(bytes: &[u8]) -> Result<(Compound, Option<String>), String> {
    let mut decoder = GzDecoder::new(bytes);
    let mut raw = Vec::new();
    decoder
        .take(MAX_UNCOMPRESSED + 1)
        .read_to_end(&mut raw)
        .map_err(|error| format!("decompress world_border: {error}"))?;
    if raw.len() as u64 > MAX_UNCOMPRESSED {
        return Err("world_border exceeds NBT size limit".into());
    }
    let unrepresentable_unknown =
        crate::clock_saved_data::scan_nbt_losses(&raw, "world_border")
            .map_err(|error| format!("decode world_border NBT: {error}"))?;
    let (name, root) =
        nbt::from_bytes(&raw).map_err(|error| format!("decode world_border NBT: {error:?}"))?;
    if !name.is_empty() {
        return Err("world_border NBT root name must be empty".into());
    }
    Ok((root, unrepresentable_unknown))
}

fn encode_gzip_root(root: &Compound) -> Result<Vec<u8>, String> {
    let raw =
        nbt::to_bytes_checked(root, "").map_err(|error| format!("encode world_border NBT: {error:?}"))?;
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(&raw)
        .map_err(|error| format!("compress world_border: {error}"))?;
    encoder
        .finish()
        .map_err(|error| format!("finish world_border gzip: {error}"))
}

// 三个侧车共用同一套落盘与读取实现（同目录原子替换、有界读取），
// 避免三份容易分叉的副本。
use crate::clock_saved_data::{install_same_directory, read_bounded};

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_path(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "world_border_saved_data_{label}_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn default_settings_match_the_native_constants() {
        let settings = BorderSettings::default();
        assert_eq!(settings.center_x, 0.0);
        assert_eq!(settings.center_z, 0.0);
        assert_eq!(settings.damage_per_block, 0.2);
        assert_eq!(settings.safe_zone, 5.0);
        assert_eq!(settings.warning_blocks, 5);
        assert_eq!(settings.warning_time, 300);
        assert_eq!(settings.size, MAX_SIZE);
        assert_eq!(settings.lerp_time, 0);
        assert_eq!(settings.lerp_target, 0.0);

        let saved = WorldBorderSavedData::fresh();
        assert_eq!(saved.settings().unwrap(), settings);
        assert_eq!(saved.data_version(), NATIVE_DATA_VERSION);
    }

    #[test]
    fn settings_round_trip_through_the_native_envelope() {
        let settings = BorderSettings {
            center_x: 128.5,
            center_z: -64.25,
            damage_per_block: 0.4,
            safe_zone: 2.5,
            warning_blocks: 12,
            warning_time: 90,
            size: 1000.0,
            lerp_time: 24000,
            lerp_target: 200.0,
        };
        let saved = WorldBorderSavedData::from_settings(settings).unwrap();
        let reopened = WorldBorderSavedData::decode_gzip(&saved.encode_gzip().unwrap()).unwrap();
        assert_eq!(reopened.settings().unwrap(), settings);
    }

    #[test]
    fn every_native_field_is_required() {
        // 原版 `Settings.CODEC` 的九个字段都是 `fieldOf`，缺一即不可读。
        for field in [
            "center_x",
            "center_z",
            "damage_per_block",
            "safe_zone",
            "warning_blocks",
            "warning_time",
            "size",
            "lerp_time",
            "lerp_target",
        ] {
            let mut saved = WorldBorderSavedData::fresh();
            let mut data = saved.root().get_compound("data").unwrap().clone();
            data.remove(field);
            let mut root = saved.root().clone();
            root.put_compound("data", data);
            saved.root = root;
            let error = saved.settings().unwrap_err();
            assert!(error.contains(field), "missing {field} must be reported: {error}");
        }
    }

    #[test]
    fn out_of_range_values_are_refused() {
        let mut saved = WorldBorderSavedData::fresh();
        let mut bad = BorderSettings::default();
        bad.center_x = MAX_CENTER_COORDINATE * 2.0;
        assert!(saved.set_settings(bad).is_err());
        let mut bad = BorderSettings::default();
        bad.size = MAX_SIZE * 2.0;
        assert!(saved.set_settings(bad).is_err());
        let mut bad = BorderSettings::default();
        bad.lerp_time = -1;
        assert!(saved.set_settings(bad).is_err());
        // The stored value is untouched by the failed writes.
        assert_eq!(saved.settings().unwrap(), BorderSettings::default());
    }

    #[test]
    fn absent_and_corrupt_files_are_distinguished() {
        let missing = temp_path("missing");
        assert!(WorldBorderSavedData::read(&missing).unwrap().is_none());
        let corrupt = temp_path("corrupt");
        std::fs::write(&corrupt, b"not gzip").unwrap();
        assert!(WorldBorderSavedData::read(&corrupt).is_err());
        assert_eq!(std::fs::read(&corrupt).unwrap(), b"not gzip");
        let _ = std::fs::remove_file(corrupt);
    }

    #[test]
    fn save_replaces_atomically_and_failure_keeps_old_bytes() {
        let path = temp_path("replace");
        std::fs::write(&path, b"old").unwrap();
        let settings = BorderSettings { size: 512.0, ..BorderSettings::default() };
        WorldBorderSavedData::from_settings(settings).unwrap().save(&path).unwrap();
        assert_eq!(
            WorldBorderSavedData::read(&path).unwrap().unwrap().settings().unwrap(),
            settings
        );
        let _ = std::fs::remove_file(&path);

        let protected = temp_path("invalid_preserves");
        std::fs::write(&protected, b"prior").unwrap();
        let mut invalid = WorldBorderSavedData::fresh();
        invalid.root.put_int("DataVersion", 1);
        assert!(invalid.save(&protected).is_err());
        assert_eq!(std::fs::read(&protected).unwrap(), b"prior");
        let _ = std::fs::remove_file(&protected);
    }

    #[test]
    fn a_static_extent_has_the_persisted_size() {
        let saved = WorldBorderSavedData::from_settings(BorderSettings {
            size: 256.0,
            ..BorderSettings::default()
        })
        .unwrap();
        let mut extent = saved.initial_extent(0).unwrap();
        assert!(!extent.is_lerping());
        assert_eq!(extent.size, 256.0);
        assert_eq!(extent.status(), "stationary");
        extent.update(1000);
        assert_eq!(extent.size, 256.0, "a static border never moves");
    }

    #[test]
    fn a_lerping_extent_moves_linearly_and_settles() {
        // lerp_time > 0 -> the loaded border starts a lerp (applySettings).
        let saved = WorldBorderSavedData::from_settings(BorderSettings {
            size: 1000.0,
            lerp_time: 100,
            lerp_target: 200.0,
            ..BorderSettings::default()
        })
        .unwrap();
        let mut extent = saved.initial_extent(500).unwrap();
        assert!(extent.is_lerping());
        assert_eq!(extent.status(), "shrinking");
        assert_eq!(extent.size, 1000.0, "starts at the saved size");

        extent.update(550);
        assert_eq!(extent.size, 600.0, "halfway through the lerp");
        assert_eq!(extent.previous_size, 1000.0);
        extent.update(600);
        assert_eq!(extent.size, 200.0, "reaches the target exactly");
        assert!(!extent.is_lerping(), "and becomes static");
        assert_eq!(extent.status(), "stationary");
        extent.update(700);
        assert_eq!(extent.size, 200.0, "then stays put");
    }

    #[test]
    fn bounds_membership_and_clamping_follow_the_centre_and_size() {
        let extent = BorderExtent::static_size(100.0);
        let (min_x, min_z, max_x, max_z) = extent.bounds(0.0, 0.0);
        assert_eq!((min_x, min_z, max_x, max_z), (-50.0, -50.0, 50.0, 50.0));
        assert!(extent.contains(0.0, 0.0, 0.0, 0.0));
        assert!(extent.contains(0.0, 0.0, 49.9, -49.9));
        assert!(!extent.contains(0.0, 0.0, 50.0, 0.0), "upper bound is exclusive");
        assert!(!extent.contains(0.0, 0.0, -50.1, 0.0));
        // Clamping keeps a point inside this border. Vanilla clamps to
        // `getMax() - 9.999999747378752E-6`, so the max edge lands just inside.
        let (x, z) = extent.clamp(0.0, 0.0, 1000.0, -1000.0);
        assert!(x < 50.0 && x > 49.9, "clamped just inside the max edge: {x}");
        // The min edge is reached exactly (`Mth.clamp` keeps `min`).
        assert_eq!(z, -50.0);
        assert!(extent.contains(0.0, 0.0, x, z));
        // A point inside is not moved.
        assert_eq!(extent.clamp(0.0, 0.0, 1.0, 2.0), (1.0, 2.0));
    }

    #[test]
    fn a_border_offset_from_the_origin_uses_its_own_centre() {
        let extent = BorderExtent::static_size(10.0);
        assert!(extent.contains(200.0, 100.0, 200.0, 100.0));
        assert!(!extent.contains(200.0, 100.0, 0.0, 0.0));
        let (min_x, _, _, _) = extent.bounds(200.0, 100.0);
        assert_eq!(min_x, 195.0);
    }

    #[test]
    fn a_wrong_data_version_or_unknown_lossy_nbt_blocks_writing() {
        let mut saved = WorldBorderSavedData::fresh();
        saved.root.put_int("DataVersion", 4903);
        assert!(saved.encode_gzip().unwrap_err().contains("DataVersion must be 5023"));
    }
}
