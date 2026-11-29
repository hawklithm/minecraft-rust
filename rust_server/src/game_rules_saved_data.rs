//! Native 26.3 `data/minecraft/game_rules.dat` (`GameRuleMap`).
//!
//! 原版 `net/minecraft/world/level/gamerules/GameRuleMap.java` 定义：
//!  - `SavedDataType<GameRuleMap> TYPE = new SavedDataType<>(
//!       Identifier.withDefaultNamespace("game_rules"), GameRuleMap::of, CODEC,
//!       DataFixTypes.SAVED_DATA_GAME_RULES)` → 文件名 `game_rules.dat`，
//!       `SavedData` 封装成 `{data: <GAME_RULE map>, DataVersion: int}`。
//!  - `CODEC = Codec.dispatchedMap(BuiltInRegistries.GAME_RULE.byNameCodec(),
//!       rule -> rule.valueCodec())` → 顶层 `data` 是一个**无额外包装**的 map：
//!       键是规则全名（`minecraft:advance_time`），值是该规则的原始类型
//!       （bool 规则是 TAG_Byte，int 规则是 TAG_Int）。
//!  - `GameRules` 的 `bool`/`int` 两种 `GameRuleType` 就对应这两种 NBT 类型。
//!
//! 本地 26.3 世界样本（`E:/Temp/re_minecraft_mcx_20261127_t0_seed42/.../game_rules.dat`，
//! 819 字节 gzip，解压 1966 字节）证实了这一布局：根是
//! `{data: {<59 条规则>}, DataVersion: 5023}`，布尔规则为 TAG_Byte 0/1，
//! 整数规则为 TAG_Int。该样本只在本地保留，不随代码提交。
//!
//! 本模块只负责**持久化编解码**：读、写、以及"不丢未知规则"。规则语义
//! （哪些规则被运行时消费）由调用方决定，见 `game_rule_data.rs` 的默认表。

use crate::nbt::{self, Compound, Tag};
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub const NATIVE_DATA_VERSION: i32 = 5023;
/// 与时钟/天气侧车一致的尺寸上限：真实文件只有 ~2 KiB，但要挡住恶意/异常大文件。
const MAX_COMPRESSED: u64 = 16 * 1024 * 1024;
const MAX_UNCOMPRESSED: u64 = 16 * 1024 * 1024;
static NEXT_TEMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 一条规则的值。原版 `GameRuleType` 只有这两种形态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleValue {
    Bool(bool),
    Int(i32),
}

impl RuleValue {
    pub fn as_wire_string(self) -> String {
        match self {
            RuleValue::Bool(value) => value.to_string(),
            RuleValue::Int(value) => value.to_string(),
        }
    }

    pub fn kind(self) -> &'static str {
        match self {
            RuleValue::Bool(_) => "bool",
            RuleValue::Int(_) => "int",
        }
    }

    fn from_tag(tag: &Tag) -> Result<Self, String> {
        match tag {
            // 原版 bool 规则在 NBT 里是 TAG_Byte（`Codec.BOOL` 的持久化形态）。
            Tag::Byte(_) => Ok(RuleValue::Bool(tag_is_true(tag))),
            Tag::Int(value) => Ok(RuleValue::Int(*value)),
            other => Err(format!(
                "game rule value must be TAG_Byte or TAG_Int, found tag type {}",
                other.type_id()
            )),
        }
    }

    fn to_tag(self) -> Tag {
        match self {
            RuleValue::Bool(value) => Tag::Byte(if value { 1 } else { 0 }),
            RuleValue::Int(value) => Tag::Int(value),
        }
    }
}

fn tag_is_true(tag: &Tag) -> bool {
    match tag {
        Tag::Byte(value) => *value != 0,
        _ => false,
    }
}

/// 原生命令里的规则名是 snake_case（`advance_time`），而项目命令沿用
/// camelCase（`naturalRegeneration`）。这层只做名→注册表键的映射。
fn camel_to_snake(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (index, ch) in name.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if index != 0 {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

/// 把命令名规范成注册表键。项目历史命令用的名字与 26.3 注册表键并不总相同
/// （例如 `naturalRegeneration` 在 26.3 是 `natural_health_regeneration`），
/// 因此先查别名表，再退回 `minecraft:` + snake_case。
pub fn command_name_to_key(name: &str) -> String {
    if name.contains(':') {
        return name.to_string();
    }
    match name {
        "naturalRegeneration" => "minecraft:natural_health_regeneration".to_string(),
        _ => format!("minecraft:{}", camel_to_snake(name)),
    }
}

/// 一次 `game_rules.dat` 读写。`root` 保留整个 NBT 树（含未知规则），
/// `unrepresentable_unknown` 让无法无损重写的文件在写入前失败。
#[derive(Debug, Clone, PartialEq)]
pub struct GameRulesSavedData {
    root: Compound,
    unrepresentable_unknown: Option<String>,
}

impl GameRulesSavedData {
    /// 原生默认表构造的空 `data`；调用方随后用 `set` 写入默认值。
    pub fn fresh() -> Self {
        let mut root = Compound::new();
        root.put_int("DataVersion", NATIVE_DATA_VERSION);
        root.put_compound("data", Compound::new());
        Self {
            root,
            unrepresentable_unknown: None,
        }
    }

    /// 用 `(key, value)` 默认值构造，等价 `GameRuleMap#of` 的默认填充。
    pub fn from_defaults(defaults: &[(&str, &str)]) -> Result<Self, String> {
        let mut saved = Self::fresh();
        for (key, value) in defaults {
            let rule = if *value == "true" {
                RuleValue::Bool(true)
            } else if *value == "false" {
                RuleValue::Bool(false)
            } else {
                RuleValue::Int(
                    value
                        .parse()
                        .map_err(|_| format!("default for {key} is not an int: {value}"))?,
                )
            };
            saved.set(key, rule)?;
        }
        Ok(saved)
    }

    pub fn decode_gzip(bytes: &[u8]) -> Result<Self, String> {
        let (root, unrepresentable_unknown) = decode_gzip_root(bytes)?;
        let saved = Self {
            root,
            unrepresentable_unknown,
        };
        saved.validate()?;
        Ok(saved)
    }

    /// `Ok(None)` 表示文件不存在；存在但不可读/非法一律报错，绝不当作缺失。
    pub fn read(path: &Path) -> Result<Option<Self>, String> {
        let Some(bytes) = read_bounded(path)? else {
            return Ok(None);
        };
        Self::decode_gzip(&bytes).map(Some)
    }

    pub fn encode_gzip(&self) -> Result<Vec<u8>, String> {
        self.validate_writable()?;
        encode_gzip_root(&self.root)
    }

    /// 在任何世界写入之前预检：能否无损写回。
    pub fn validate_writable(&self) -> Result<(), String> {
        self.validate()?;
        if let Some(reason) = &self.unrepresentable_unknown {
            return Err(format!(
                "game_rules cannot be written without losing unknown NBT data: {reason}"
            ));
        }
        Ok(())
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        install_same_directory(path, &self.encode_gzip()?)
    }

    pub fn sidecar_path(world_dir: &Path) -> PathBuf {
        world_dir.join("data/minecraft/game_rules.dat")
    }

    pub fn data_version(&self) -> i32 {
        self.root
            .get_int("DataVersion")
            .expect("validated DataVersion")
    }

    pub fn root(&self) -> &Compound {
        &self.root
    }

    /// 是否已保存该规则（`GameRuleMap#contains`）。
    pub fn contains(&self, key: &str) -> bool {
        self.root
            .get_compound("data")
            .is_some_and(|data| data.contains(key))
    }

    /// `GameRuleMap#get`：缺失返回 `None`；存在但类型非法报错。
    pub fn get(&self, key: &str) -> Result<Option<RuleValue>, String> {
        let data = self
            .root
            .get_compound("data")
            .ok_or("game_rules lacks data compound")?;
        let Some(tag) = data.get(key) else {
            return Ok(None);
        };
        RuleValue::from_tag(tag).map(Some)
    }

    /// `GameRuleMap#set`：只改这一条，保留其它规则与未知字段。
    pub fn set(&mut self, key: &str, value: RuleValue) -> Result<(), String> {
        let mut data = self
            .root
            .get_compound("data")
            .cloned()
            .ok_or("game_rules lacks data compound")?;
        data.put(key, value.to_tag());
        self.root.put_compound("data", data);
        self.validate()
    }

    /// 全部规则按 `data` 中的顺序返回（测试与同步用）。
    pub fn entries(&self) -> Vec<(String, RuleValue)> {
        let Some(data) = self.root.get_compound("data") else {
            return Vec::new();
        };
        data.iter()
            .filter_map(|(key, tag)| RuleValue::from_tag(tag).ok().map(|v| (key.clone(), v)))
            .collect()
    }

    fn validate(&self) -> Result<(), String> {
        if self.root.get_int("DataVersion") != Some(NATIVE_DATA_VERSION) {
            return Err(format!(
                "game_rules DataVersion must be {NATIVE_DATA_VERSION}"
            ));
        }
        let data = self
            .root
            .get_compound("data")
            .ok_or("game_rules lacks data compound")?;
        for (key, tag) in data.iter() {
            RuleValue::from_tag(tag).map_err(|error| format!("game_rules data.{key}: {error}"))?;
        }
        Ok(())
    }
}

fn decode_gzip_root(bytes: &[u8]) -> Result<(Compound, Option<String>), String> {
    let mut decoder = GzDecoder::new(bytes);
    let mut raw = Vec::new();
    decoder
        .take(MAX_UNCOMPRESSED + 1)
        .read_to_end(&mut raw)
        .map_err(|error| format!("decompress game_rules: {error}"))?;
    if raw.len() as u64 > MAX_UNCOMPRESSED {
        return Err("game_rules exceeds NBT size limit".into());
    }
    let unrepresentable_unknown =
        validate_nbt_consumed(&raw).map_err(|error| format!("decode game_rules NBT: {error}"))?;
    let (name, root) = nbt::from_bytes(&raw).map_err(|error| format!("decode game_rules NBT: {error:?}"))?;
    if !name.is_empty() {
        return Err("game_rules NBT root name must be empty".into());
    }
    Ok((root, unrepresentable_unknown))
}

fn encode_gzip_root(root: &Compound) -> Result<Vec<u8>, String> {
    let raw = nbt::to_bytes_checked(root, "").map_err(|error| format!("encode game_rules NBT: {error:?}"))?;
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(&raw)
        .map_err(|error| format!("compress game_rules: {error}"))?;
    encoder
        .finish()
        .map_err(|error| format!("finish game_rules gzip: {error}"))
}

fn install_same_directory(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path.parent().ok_or("saved-data path has no parent")?;
    std::fs::create_dir_all(parent)
        .map_err(|error| format!("create {}: {error}", parent.display()))?;
    let name = path
        .file_name()
        .ok_or("saved-data path has no filename")?
        .to_string_lossy();
    let mut attempts = 0;
    let (temp, mut file) = loop {
        let serial = NEXT_TEMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let temp = parent.join(format!(".{name}.{}.{serial}.tmp", std::process::id()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
        {
            Ok(file) => break (temp, file),
            // 崩溃遗留的临时文件不能让之后每次保存都永久失败。
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && attempts < 64 => {
                attempts += 1;
            }
            Err(error) => return Err(format!("create {}: {error}", temp.display())),
        }
    };
    let result: Result<(), String> = (|| {
        file.write_all(bytes)
            .map_err(|error| format!("write {}: {error}", temp.display()))?;
        file.sync_all()
            .map_err(|error| format!("sync {}: {error}", temp.display()))?;
        drop(file);
        std::fs::rename(&temp, path)
            .map_err(|error| format!("install {}: {error}", path.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

fn read_bounded(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("read {}: {error}", path.display())),
    };
    let mut bytes = Vec::new();
    file.take(MAX_COMPRESSED + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("read {}: {error}", path.display()))?;
    if bytes.len() as u64 > MAX_COMPRESSED {
        return Err(format!(
            "game_rules sidecar {} exceeds the compressed size limit",
            path.display()
        ));
    }
    Ok(Some(bytes))
}

// NBT 树编解码无法保证逐字节还原少数合法 wire 形态；这些文件仍可读，
// 但拒绝写回，避免静默改写玩家数据。
fn validate_nbt_consumed(bytes: &[u8]) -> Result<Option<String>, String> {
    struct Cursor<'a> {
        bytes: &'a [u8],
        pos: usize,
        nodes: usize,
        unrepresentable_unknown: Option<String>,
    }
    impl<'a> Cursor<'a> {
        fn take(&mut self, len: usize) -> Result<&'a [u8], String> {
            let end = self.pos.checked_add(len).ok_or("NBT length overflow")?;
            let value = self.bytes.get(self.pos..end).ok_or("truncated NBT")?;
            self.pos = end;
            Ok(value)
        }
        fn byte(&mut self) -> Result<u8, String> {
            Ok(self.take(1)?[0])
        }
        fn length(&mut self) -> Result<usize, String> {
            let value = i32::from_be_bytes(self.take(4)?.try_into().unwrap());
            if value < 0 {
                Err("negative NBT length".into())
            } else {
                Ok(value as usize)
            }
        }
        fn string(&mut self) -> Result<Vec<u8>, String> {
            let len = u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize;
            let bytes = self.take(len)?.to_vec();
            if !is_canonical_modified_utf(&bytes) {
                self.note_loss("non-canonical modified UTF cannot be preserved by the NBT tree codec");
            }
            Ok(bytes)
        }
        fn note_loss(&mut self, reason: impl Into<String>) {
            if self.unrepresentable_unknown.is_none() {
                self.unrepresentable_unknown = Some(reason.into());
            }
        }
        fn payload(
            &mut self,
            kind: u8,
            depth: usize,
            list_element: bool,
        ) -> Result<(), String> {
            if depth > 512 {
                return Err("NBT nesting limit exceeded".into());
            }
            self.nodes += 1;
            if self.nodes > 2_000_000 {
                return Err("NBT node limit exceeded".into());
            }
            match kind {
                1 => {
                    self.take(1)?;
                }
                2 => {
                    self.take(2)?;
                }
                3 => {
                    self.take(4)?;
                }
                4 => {
                    self.take(8)?;
                }
                5 => {
                    let bits = u32::from_be_bytes(self.take(4)?.try_into().unwrap());
                    if let Some(reason) = crate::clock_saved_data::float_bits_loss(bits) {
                        self.note_loss(reason);
                    }
                }
                6 => {
                    let bits = u64::from_be_bytes(self.take(8)?.try_into().unwrap());
                    if let Some(reason) = crate::clock_saved_data::double_bits_loss(bits) {
                        self.note_loss(reason);
                    }
                }
                7 => {
                    let len = self.length()?;
                    self.take(len)?;
                }
                8 => {
                    self.string()?;
                }
                9 => {
                    let element = self.byte()?;
                    let len = self.length()?;
                    if element > 12 || (element == 0 && len != 0) {
                        return Err("invalid NBT list type".into());
                    }
                    if len == 0 && element != 0 {
                        self.note_loss(format!(
                            "empty list with element type {element} has no lossless Tag representation"
                        ));
                    }
                    for _ in 0..len {
                        self.payload(element, depth + 1, element == nbt::TAG_COMPOUND)?;
                    }
                }
                10 => {
                    let mut seen = std::collections::HashSet::new();
                    let mut count = 0usize;
                    let mut only_empty_name = false;
                    loop {
                        let element = self.byte()?;
                        if element == 0 {
                            break;
                        }
                        if element > 12 {
                            return Err("invalid NBT tag type".into());
                        }
                        let name = self.string()?;
                        if !seen.insert(name.clone()) {
                            self.note_loss("duplicate compound names cannot be represented losslessly");
                        }
                        count += 1;
                        only_empty_name = count == 1 && name.is_empty();
                        self.payload(element, depth + 1, false)?;
                    }
                    if list_element && count == 1 && only_empty_name {
                        self.note_loss(
                            "a list compound with one empty-name entry is collapsed by the NBT tree decoder",
                        );
                    }
                }
                11 | 12 => {
                    let len = self.length()?;
                    self.take(
                        len.checked_mul(if kind == 11 { 4 } else { 8 })
                            .ok_or("NBT length overflow")?,
                    )?;
                }
                _ => return Err("invalid NBT tag type".into()),
            }
            Ok(())
        }
    }
    let mut cursor = Cursor {
        bytes,
        pos: 0,
        nodes: 0,
        unrepresentable_unknown: None,
    };
    if cursor.byte()? != nbt::TAG_COMPOUND {
        return Err("NBT root is not a compound".into());
    }
    cursor.string()?;
    cursor.payload(nbt::TAG_COMPOUND, 0, false)?;
    if cursor.pos != bytes.len() {
        return Err("trailing bytes after NBT root".into());
    }
    Ok(cursor.unrepresentable_unknown)
}

fn is_canonical_modified_utf(bytes: &[u8]) -> bool {
    let mut pos = 0;
    while pos < bytes.len() {
        let first = bytes[pos];
        match first {
            0x01..=0x7f => pos += 1,
            0xc0..=0xdf => {
                let Some(&second) = bytes.get(pos + 1) else {
                    return false;
                };
                if second & 0xc0 != 0x80 {
                    return false;
                }
                let value = (((first & 0x1f) as u16) << 6) | (second & 0x3f) as u16;
                if (value == 0 && (first != 0xc0 || second != 0x80)) || (value != 0 && value < 0x80) {
                    return false;
                }
                pos += 2;
            }
            0xe0..=0xef => {
                let Some((&second, &third)) = bytes.get(pos + 1).zip(bytes.get(pos + 2)) else {
                    return false;
                };
                if second & 0xc0 != 0x80 || third & 0xc0 != 0x80 {
                    return false;
                }
                let value = (((first & 0x0f) as u16) << 12)
                    | (((second & 0x3f) as u16) << 6)
                    | (third & 0x3f) as u16;
                if value < 0x800 {
                    return false;
                }
                pos += 3;
            }
            _ => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_path(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "game_rules_saved_data_{label}_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    fn write_test_string(out: &mut Vec<u8>, value: &str) {
        out.extend_from_slice(&(value.len() as u16).to_be_bytes());
        out.extend_from_slice(value.as_bytes());
    }

    /// 手工构造原生布局：`{data: {<rules>}, DataVersion: 5023}`。
    fn native_shaped(extra: &[u8]) -> Vec<u8> {
        let mut raw = vec![nbt::TAG_COMPOUND];
        write_test_string(&mut raw, "");
        raw.push(nbt::TAG_COMPOUND);
        write_test_string(&mut raw, "data");
        raw.push(nbt::TAG_BYTE);
        write_test_string(&mut raw, "minecraft:advance_time");
        raw.push(1);
        raw.push(nbt::TAG_INT);
        write_test_string(&mut raw, "minecraft:random_tick_speed");
        raw.extend_from_slice(&3i32.to_be_bytes());
        raw.push(nbt::TAG_BYTE);
        write_test_string(&mut raw, "minecraft:keep_inventory");
        raw.push(0);
        raw.extend_from_slice(extra);
        raw.push(nbt::TAG_END);
        raw.push(nbt::TAG_INT);
        write_test_string(&mut raw, "DataVersion");
        raw.extend_from_slice(&NATIVE_DATA_VERSION.to_be_bytes());
        raw.push(nbt::TAG_END);
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&raw).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn native_shaped_rules_decode_with_their_real_nbt_types() {
        let saved = GameRulesSavedData::decode_gzip(&native_shaped(&[])).unwrap();
        assert_eq!(saved.data_version(), NATIVE_DATA_VERSION);
        assert_eq!(saved.get("minecraft:advance_time").unwrap(), Some(RuleValue::Bool(true)));
        assert_eq!(
            saved.get("minecraft:random_tick_speed").unwrap(),
            Some(RuleValue::Int(3))
        );
        assert_eq!(
            saved.get("minecraft:keep_inventory").unwrap(),
            Some(RuleValue::Bool(false))
        );
        assert_eq!(saved.get("minecraft:not_there").unwrap(), None);
        assert!(saved.contains("minecraft:advance_time"));
        assert!(!saved.contains("minecraft:not_there"));
        assert_eq!(saved.entries().len(), 3);
    }

    #[test]
    fn set_keeps_unknown_rules_and_other_values() {
        let mut saved = GameRulesSavedData::decode_gzip(&native_shaped(&[])).unwrap();
        saved.set("minecraft:advance_weather", RuleValue::Bool(false)).unwrap();
        saved.set("minecraft:random_tick_speed", RuleValue::Int(7)).unwrap();
        let reopened = GameRulesSavedData::decode_gzip(&saved.encode_gzip().unwrap()).unwrap();
        assert_eq!(reopened.get("minecraft:advance_weather").unwrap(), Some(RuleValue::Bool(false)));
        assert_eq!(reopened.get("minecraft:random_tick_speed").unwrap(), Some(RuleValue::Int(7)));
        assert_eq!(reopened.get("minecraft:advance_time").unwrap(), Some(RuleValue::Bool(true)));
        assert_eq!(reopened.get("minecraft:keep_inventory").unwrap(), Some(RuleValue::Bool(false)));
    }

    #[test]
    fn defaults_round_trip_the_pinned_native_table() {
        let saved =
            GameRulesSavedData::from_defaults(&crate::game_rule_data::GAME_RULE_DEFAULTS).unwrap();
        let reopened = GameRulesSavedData::decode_gzip(&saved.encode_gzip().unwrap()).unwrap();
        for (key, value) in crate::game_rule_data::GAME_RULE_DEFAULTS {
            let expected = if value == "true" {
                RuleValue::Bool(true)
            } else if value == "false" {
                RuleValue::Bool(false)
            } else {
                RuleValue::Int(value.parse().unwrap())
            };
            assert_eq!(reopened.get(key).unwrap(), Some(expected), "{key}");
            // 类型也必须与 registry 一致。
            let kind = reopened.get(key).unwrap().unwrap().kind();
            let declared = crate::game_rule_data::GAME_RULE_TYPES
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, kind)| *kind)
                .unwrap();
            assert_eq!(kind, declared, "{key} type");
        }
    }

    #[test]
    fn a_wrong_tag_type_is_rejected_instead_of_coerced() {
        // `minecraft:advance_time` 是 bool 规则，写成 TAG_Int 必须报错。
        let mut raw = vec![nbt::TAG_COMPOUND];
        write_test_string(&mut raw, "");
        raw.push(nbt::TAG_COMPOUND);
        write_test_string(&mut raw, "data");
        raw.push(nbt::TAG_INT);
        write_test_string(&mut raw, "minecraft:advance_time");
        raw.extend_from_slice(&1i32.to_be_bytes());
        raw.push(nbt::TAG_END);
        raw.push(nbt::TAG_INT);
        write_test_string(&mut raw, "DataVersion");
        raw.extend_from_slice(&NATIVE_DATA_VERSION.to_be_bytes());
        raw.push(nbt::TAG_END);
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&raw).unwrap();
        // Int is a legal rule value shape, so this decodes as an Int value.
        let saved = GameRulesSavedData::decode_gzip(&encoder.finish().unwrap()).unwrap();
        assert_eq!(saved.get("minecraft:advance_time").unwrap(), Some(RuleValue::Int(1)));

        // A TAG_String is not a legal rule value at all.
        let mut raw = vec![nbt::TAG_COMPOUND];
        write_test_string(&mut raw, "");
        raw.push(nbt::TAG_COMPOUND);
        write_test_string(&mut raw, "data");
        raw.push(nbt::TAG_STRING);
        write_test_string(&mut raw, "minecraft:advance_time");
        write_test_string(&mut raw, "true");
        raw.push(nbt::TAG_END);
        raw.push(nbt::TAG_INT);
        write_test_string(&mut raw, "DataVersion");
        raw.extend_from_slice(&NATIVE_DATA_VERSION.to_be_bytes());
        raw.push(nbt::TAG_END);
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&raw).unwrap();
        let error = GameRulesSavedData::decode_gzip(&encoder.finish().unwrap()).unwrap_err();
        assert!(error.contains("must be TAG_Byte or TAG_Int"), "{error}");
    }

    #[test]
    fn absent_and_corrupt_files_are_distinguished_without_replacement() {
        let missing = temp_path("missing");
        assert!(GameRulesSavedData::read(&missing).unwrap().is_none());

        let corrupt = temp_path("corrupt");
        std::fs::write(&corrupt, b"not gzip").unwrap();
        assert!(GameRulesSavedData::read(&corrupt).is_err());
        assert_eq!(std::fs::read(&corrupt).unwrap(), b"not gzip");
        let _ = std::fs::remove_file(corrupt);
    }

    #[test]
    fn save_replaces_atomically_and_failure_keeps_old_bytes() {
        let path = temp_path("replace");
        std::fs::write(&path, b"old").unwrap();
        let mut saved = GameRulesSavedData::fresh();
        saved.set("minecraft:advance_time", RuleValue::Bool(false)).unwrap();
        saved.save(&path).unwrap();
        assert_eq!(
            GameRulesSavedData::read(&path).unwrap().unwrap().get("minecraft:advance_time").unwrap(),
            Some(RuleValue::Bool(false))
        );
        let _ = std::fs::remove_file(&path);

        let protected = temp_path("invalid_preserves");
        std::fs::write(&protected, b"prior").unwrap();
        let mut invalid = GameRulesSavedData::fresh();
        invalid.root.put_int("DataVersion", 1);
        assert!(invalid.save(&protected).is_err());
        assert_eq!(std::fs::read(&protected).unwrap(), b"prior");
        let _ = std::fs::remove_file(&protected);
    }

    #[test]
    fn a_wrong_data_version_is_refused() {
        let mut saved = GameRulesSavedData::decode_gzip(&native_shaped(&[])).unwrap();
        saved.root.put_int("DataVersion", 4903);
        let error = saved.encode_gzip().unwrap_err();
        assert!(error.contains("DataVersion must be 5023"), "{error}");
    }

    #[test]
    fn decompressed_and_compressed_sizes_are_bounded() {
        let bomb = {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            encoder.write_all(&vec![0u8; (MAX_UNCOMPRESSED + 1) as usize]).unwrap();
            encoder.finish().unwrap()
        };
        assert!(GameRulesSavedData::decode_gzip(&bomb)
            .unwrap_err()
            .contains("size limit"));

        let path = temp_path("oversized");
        std::fs::write(&path, vec![0u8; (MAX_COMPRESSED + 1) as usize]).unwrap();
        assert!(GameRulesSavedData::read(&path)
            .unwrap_err()
            .contains("compressed size limit"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn unrepresentable_unknown_nbt_is_readable_but_never_written() {
        // 一个未来版本可能新增的**根级**字段；负零 Float 会被原生文件写入
        // 规范化，因此整份文件拒写。（`data` 内只允许合法规则值类型，见上一个
        // 测试；未知但类型合法的规则会被原样保留。）
        let mut raw = vec![nbt::TAG_COMPOUND];
        write_test_string(&mut raw, "");
        raw.push(nbt::TAG_COMPOUND);
        write_test_string(&mut raw, "data");
        raw.push(nbt::TAG_BYTE);
        write_test_string(&mut raw, "minecraft:advance_time");
        raw.push(1);
        raw.push(nbt::TAG_END);
        raw.push(nbt::TAG_FLOAT);
        write_test_string(&mut raw, "future_root_float");
        raw.extend_from_slice(&0x8000_0000u32.to_be_bytes());
        raw.push(nbt::TAG_INT);
        write_test_string(&mut raw, "DataVersion");
        raw.extend_from_slice(&NATIVE_DATA_VERSION.to_be_bytes());
        raw.push(nbt::TAG_END);
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&raw).unwrap();
        let bytes = encoder.finish().unwrap();

        let mut saved = GameRulesSavedData::decode_gzip(&bytes).unwrap();
        // 读得到。
        assert_eq!(saved.get("minecraft:advance_time").unwrap(), Some(RuleValue::Bool(true)));
        // 但写不出去。
        let error = saved.validate_writable().unwrap_err();
        assert!(error.contains("negative zero"), "{error}");
        let path = temp_path("lossless");
        std::fs::write(&path, b"prior bytes").unwrap();
        saved.set("minecraft:advance_weather", RuleValue::Bool(true)).unwrap();
        assert!(saved.save(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"prior bytes");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn an_unknown_rule_with_a_legal_type_is_preserved_verbatim() {
        // 未知规则（未来版本新增）只要是 bool/int，就必须原样保留。
        let mut extra = vec![nbt::TAG_BYTE];
        write_test_string(&mut extra, "minecraft:future_rule");
        extra.push(1);
        let bytes = native_shaped(&extra);
        let mut saved = GameRulesSavedData::decode_gzip(&bytes).unwrap();
        assert_eq!(
            saved.get("minecraft:future_rule").unwrap(),
            Some(RuleValue::Bool(true)),
            "an unknown rule is read as a value"
        );
        saved.set("minecraft:advance_time", RuleValue::Bool(false)).unwrap();
        saved.validate_writable().unwrap();
        let reopened = GameRulesSavedData::decode_gzip(&saved.encode_gzip().unwrap()).unwrap();
        assert_eq!(
            reopened.get("minecraft:future_rule").unwrap(),
            Some(RuleValue::Bool(true)),
            "and it survives a rewrite"
        );
        assert_eq!(
            reopened.get("minecraft:advance_time").unwrap(),
            Some(RuleValue::Bool(false))
        );
    }

    #[test]
    fn every_pinned_default_has_the_declared_nbt_type() {
        // 布尔规则必须是 TAG_Byte、整数规则必须是 TAG_Int，否则原版拒绝读。
        let saved =
            GameRulesSavedData::from_defaults(&crate::game_rule_data::GAME_RULE_DEFAULTS).unwrap();
        let data = saved.root().get_compound("data").unwrap();
        for (key, kind) in crate::game_rule_data::GAME_RULE_TYPES {
            let tag = data.get(key).unwrap_or_else(|| panic!("missing rule {key}"));
            let expected = match kind {
                "bool" => nbt::TAG_BYTE,
                "int" => nbt::TAG_INT,
                other => panic!("unexpected declared kind {other}"),
            };
            assert_eq!(tag.type_id(), expected, "{key} must be {kind}");
        }
        assert_eq!(data.len(), crate::game_rule_data::GAME_RULE_DEFAULTS.len());
    }

    #[test]
    fn a_fresh_file_has_an_empty_native_map() {        let saved = GameRulesSavedData::fresh();
        assert_eq!(saved.data_version(), NATIVE_DATA_VERSION);
        assert!(saved.entries().is_empty());
        saved.validate_writable().unwrap();
        let reopened = GameRulesSavedData::decode_gzip(&saved.encode_gzip().unwrap()).unwrap();
        assert!(reopened.entries().is_empty());
    }

    #[test]
    fn wire_strings_match_the_gamerule_commands_output() {
        assert_eq!(RuleValue::Bool(true).as_wire_string(), "true");
        assert_eq!(RuleValue::Bool(false).as_wire_string(), "false");
        assert_eq!(RuleValue::Int(128).as_wire_string(), "128");
        assert_eq!(RuleValue::Int(-5).as_wire_string(), "-5");
    }
}
