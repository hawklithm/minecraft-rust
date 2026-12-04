//! Native 26.3 clock and weather saved-data sidecars.
//!
//! This module only encodes persistent records. It does not own game time,
//! tick a clock, or implement dimension, rate, pause, or weather runtime rules.

use crate::nbt::{self, Compound, Tag};
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub const NATIVE_DATA_VERSION: i32 = 5023;
pub const OVERWORLD_CLOCK: &str = "minecraft:overworld";
pub const THE_END_CLOCK: &str = "minecraft:the_end";

/// Native sidecars are tiny; both the compressed file and its decompressed NBT
/// are bounded so an existing huge or hostile file cannot exhaust memory.
const MAX_COMPRESSED: u64 = 16 * 1024 * 1024;
const MAX_UNCOMPRESSED: u64 = 16 * 1024 * 1024;
static NEXT_TEMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// One Native `ClockState`. `total_ticks` is independent of level.dat `Time`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClockState {
    pub total_ticks: i64,
    pub partial_tick: f32,
    pub rate: f32,
    pub paused: bool,
}

impl Default for ClockState {
    fn default() -> Self {
        Self {
            total_ticks: 0,
            partial_tick: 0.0,
            rate: 1.0,
            paused: false,
        }
    }
}

/// Native `WeatherData` persisted fields. Rain/thunder levels are runtime state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WeatherState {
    pub clear_weather_time: i32,
    pub rain_time: i32,
    pub thunder_time: i32,
    pub raining: bool,
    pub thundering: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorldClocksSavedData {
    root: Compound,
    unrepresentable_unknown: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WeatherSavedData {
    root: Compound,
    unrepresentable_unknown: Option<String>,
}

impl WorldClocksSavedData {
    pub fn fresh() -> Self {
        Self::fresh_root()
    }

    pub fn decode_gzip(bytes: &[u8]) -> Result<Self, String> {
        let (root, unrepresentable_unknown) = decode_gzip_root(bytes, "world_clocks")?;
        let saved = Self {
            root,
            unrepresentable_unknown,
        };
        saved.validate()?;
        Ok(saved)
    }

    /// `Ok(None)` means absent. Any existing unreadable or invalid file is an error.
    pub fn read(path: &Path) -> Result<Option<Self>, String> {
        let Some(bytes) = read_bounded(path, "world_clocks")? else {
            return Ok(None);
        };
        Self::decode_gzip(&bytes).map(Some)
    }

    pub fn encode_gzip(&self) -> Result<Vec<u8>, String> {
        self.validate_writable()?;
        encode_gzip_root(&self.root, "world_clocks")
    }

    /// Preflight a save before starting a world or replacing its sidecar.
    pub fn validate_writable(&self) -> Result<(), String> {
        self.validate()?;
        self.ensure_lossless_write("world_clocks")
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        install_same_directory(path, &self.encode_gzip()?)
    }

    pub fn sidecar_path(world_dir: &Path) -> PathBuf {
        world_dir.join("data/minecraft/world_clocks.dat")
    }

    pub fn data_version(&self) -> i32 {
        self.root
            .get_int("DataVersion")
            .expect("validated DataVersion")
    }

    /// Return `None` only when this clock id is absent. A malformed present record errors.
    pub fn clock(&self, id: &str) -> Result<Option<ClockState>, String> {
        let data = self
            .root
            .get_compound("data")
            .ok_or("world_clocks lacks data compound")?;
        let Some(tag) = data.get(id) else {
            return Ok(None);
        };
        let Tag::Compound(record) = tag else {
            return Err(format!("world_clocks data.{id} must be a compound"));
        };
        decode_clock(record, id).map(Some)
    }

    /// Updates one record while retaining unknown root, data, and record fields.
    pub fn set_clock(&mut self, id: &str, state: ClockState) -> Result<(), String> {
        validate_clock(&state)?;
        // Runtime-supplied values must be exactly representable in the Native
        // file form; otherwise a save would silently canonicalize them. Decoded
        // files stay readable and are blocked by the loss scanner instead.
        for (name, value) in [("partial_tick", state.partial_tick), ("rate", state.rate)] {
            if let Some(reason) = float_bits_loss(value.to_bits()) {
                return Err(format!(
                    "world_clocks data.{id}.{name} cannot be persisted faithfully: {reason}"
                ));
            }
        }
        let mut data = self
            .root
            .get_compound("data")
            .cloned()
            .ok_or("world_clocks lacks data compound")?;
        let mut record = match data.get(id) {
            None => Compound::new(),
            Some(Tag::Compound(existing)) => existing.clone(),
            Some(_) => return Err(format!("world_clocks data.{id} must be a compound")),
        };
        record.put_long("total_ticks", state.total_ticks);
        put_optional_float(&mut record, "partial_tick", state.partial_tick, 0.0);
        put_optional_float(&mut record, "rate", state.rate, 1.0);
        put_optional_bool(&mut record, "paused", state.paused, false);
        data.put_compound(id, record);
        self.root.put_compound("data", data);
        self.validate()
    }

    pub fn root(&self) -> &Compound {
        &self.root
    }

    fn ensure_lossless_write(&self, kind: &str) -> Result<(), String> {
        if let Some(reason) = &self.unrepresentable_unknown {
            return Err(format!(
                "{kind} cannot be written without losing unknown NBT data: {reason}"
            ));
        }
        Ok(())
    }

    fn fresh_root() -> Self {
        let mut root = Compound::new();
        root.put_int("DataVersion", NATIVE_DATA_VERSION);
        root.put_compound("data", Compound::new());
        Self {
            root,
            unrepresentable_unknown: None,
        }
    }

    fn validate(&self) -> Result<(), String> {
        validate_envelope(&self.root, "world_clocks")?;
        let data = self
            .root
            .get_compound("data")
            .ok_or("world_clocks lacks data compound")?;
        // Native's map codec validates known records. Unknown ids are retained opaque
        // so this single-Overworld module cannot destroy clocks owned by other content.
        for id in [OVERWORLD_CLOCK, THE_END_CLOCK] {
            if let Some(tag) = data.get(id) {
                let Tag::Compound(record) = tag else {
                    return Err(format!("world_clocks data.{id} must be a compound"));
                };
                decode_clock(record, id)?;
            }
        }
        Ok(())
    }
}

impl WeatherSavedData {
    pub fn fresh() -> Self {
        Self::fresh_root()
    }

    pub fn decode_gzip(bytes: &[u8]) -> Result<Self, String> {
        let (root, unrepresentable_unknown) = decode_gzip_root(bytes, "weather")?;
        let saved = Self {
            root,
            unrepresentable_unknown,
        };
        saved.validate()?;
        Ok(saved)
    }

    /// `Ok(None)` means absent. Any existing unreadable or invalid file is an error.
    pub fn read(path: &Path) -> Result<Option<Self>, String> {
        let Some(bytes) = read_bounded(path, "weather")? else {
            return Ok(None);
        };
        Self::decode_gzip(&bytes).map(Some)
    }

    pub fn encode_gzip(&self) -> Result<Vec<u8>, String> {
        self.validate_writable()?;
        encode_gzip_root(&self.root, "weather")
    }

    /// Preflight a save before starting a world or replacing its sidecar.
    pub fn validate_writable(&self) -> Result<(), String> {
        self.validate()?;
        self.ensure_lossless_write("weather")
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        install_same_directory(path, &self.encode_gzip()?)
    }

    pub fn sidecar_path(world_dir: &Path) -> PathBuf {
        world_dir.join("data/minecraft/weather.dat")
    }

    pub fn data_version(&self) -> i32 {
        self.root
            .get_int("DataVersion")
            .expect("validated DataVersion")
    }

    pub fn state(&self) -> Result<WeatherState, String> {
        let data = self
            .root
            .get_compound("data")
            .ok_or("weather lacks data compound")?;
        Ok(WeatherState {
            clear_weather_time: required_int(data, "clear_weather_time", "weather")?,
            rain_time: required_int(data, "rain_time", "weather")?,
            thunder_time: required_int(data, "thunder_time", "weather")?,
            raining: required_bool(data, "raining", "weather")?,
            thundering: required_bool(data, "thundering", "weather")?,
        })
    }

    /// Updates Native fields while leaving unknown root and data tags untouched.
    pub fn set_state(&mut self, state: WeatherState) -> Result<(), String> {
        let mut data = self
            .root
            .get_compound("data")
            .cloned()
            .ok_or("weather lacks data compound")?;
        data.put_int("clear_weather_time", state.clear_weather_time)
            .put_int("rain_time", state.rain_time)
            .put_int("thunder_time", state.thunder_time)
            .put_bool("raining", state.raining)
            .put_bool("thundering", state.thundering);
        self.root.put_compound("data", data);
        self.validate()
    }

    pub fn root(&self) -> &Compound {
        &self.root
    }

    fn ensure_lossless_write(&self, kind: &str) -> Result<(), String> {
        if let Some(reason) = &self.unrepresentable_unknown {
            return Err(format!(
                "{kind} cannot be written without losing unknown NBT data: {reason}"
            ));
        }
        Ok(())
    }

    fn fresh_root() -> Self {
        let mut root = Compound::new();
        root.put_int("DataVersion", NATIVE_DATA_VERSION);
        // Native `WeatherData` has no optional fields: a fresh file must carry
        // every required tag, otherwise the world cannot pass its own
        // preflight before the first save.
        let mut data = Compound::new();
        data.put_int("clear_weather_time", 0)
            .put_int("rain_time", 0)
            .put_int("thunder_time", 0)
            .put_bool("raining", false)
            .put_bool("thundering", false);
        root.put_compound("data", data);
        Self {
            root,
            unrepresentable_unknown: None,
        }
    }

    fn validate(&self) -> Result<(), String> {
        validate_envelope(&self.root, "weather")?;
        self.state().map(|_| ())
    }
}

fn decode_clock(record: &Compound, id: &str) -> Result<ClockState, String> {
    let state = ClockState {
        total_ticks: record
            .get_long("total_ticks")
            .ok_or_else(|| format!("world_clocks data.{id}.total_ticks must be TAG_Long"))?,
        partial_tick: optional_float(record, "partial_tick", 0.0, id)?,
        rate: optional_float(record, "rate", 1.0, id)?,
        paused: optional_bool(record, "paused", false, id)?,
    };
    validate_clock(&state).map_err(|error| format!("world_clocks data.{id}: {error}"))?;
    Ok(state)
}

fn validate_clock(state: &ClockState) -> Result<(), String> {
    // Native `ExtraCodecs.POSITIVE_FLOAT`: rejects 0, -0, NaN, infinities.
    if !state.rate.is_finite() || state.rate <= 0.0 {
        return Err("rate must be a finite positive float".into());
    }
    Ok(())
}

fn optional_float(record: &Compound, name: &str, default: f32, id: &str) -> Result<f32, String> {
    match record.get(name) {
        None => Ok(default),
        Some(Tag::Float(value)) => Ok(*value),
        Some(_) => Err(format!("world_clocks data.{id}.{name} must be TAG_Float")),
    }
}

fn optional_bool(record: &Compound, name: &str, default: bool, id: &str) -> Result<bool, String> {
    match record.get(name) {
        None => Ok(default),
        Some(Tag::Byte(value)) => Ok(*value != 0),
        Some(_) => Err(format!("world_clocks data.{id}.{name} must be TAG_Byte")),
    }
}

fn put_optional_float(record: &mut Compound, name: &str, value: f32, default: f32) {
    if value == default {
        record.remove(name);
    } else {
        record.put_float(name, value);
    }
}

fn put_optional_bool(record: &mut Compound, name: &str, value: bool, default: bool) {
    if value == default {
        record.remove(name);
    } else {
        record.put_bool(name, value);
    }
}

fn required_int(data: &Compound, name: &str, kind: &str) -> Result<i32, String> {
    data.get_int(name)
        .ok_or_else(|| format!("{kind} data.{name} must be TAG_Int"))
}

fn required_bool(data: &Compound, name: &str, kind: &str) -> Result<bool, String> {
    data.get_bool(name)
        .ok_or_else(|| format!("{kind} data.{name} must be TAG_Byte"))
}

fn validate_envelope(root: &Compound, kind: &str) -> Result<(), String> {
    if root.get_int("DataVersion") != Some(NATIVE_DATA_VERSION) {
        return Err(format!("{kind} DataVersion must be {NATIVE_DATA_VERSION}"));
    }
    if root.get_compound("data").is_none() {
        return Err(format!("{kind} lacks data compound"));
    }
    Ok(())
}

pub(crate) fn decode_gzip_root(bytes: &[u8], kind: &str) -> Result<(Compound, Option<String>), String> {
    let mut decoder = GzDecoder::new(bytes);
    let mut raw = Vec::new();
    decoder
        .take(MAX_UNCOMPRESSED + 1)
        .read_to_end(&mut raw)
        .map_err(|error| format!("decompress {kind}: {error}"))?;
    if raw.len() as u64 > MAX_UNCOMPRESSED {
        return Err(format!("{kind} exceeds NBT size limit"));
    }
    let unrepresentable_unknown =
        scan_nbt_losses(&raw, kind).map_err(|error| format!("decode {kind} NBT: {error}"))?;
    let (name, root) =
        nbt::from_bytes(&raw).map_err(|error| format!("decode {kind} NBT: {error:?}"))?;
    if !name.is_empty() {
        return Err(format!("{kind} NBT root name must be empty"));
    }
    Ok((root, unrepresentable_unknown))
}

pub(crate) fn encode_gzip_root(root: &Compound, kind: &str) -> Result<Vec<u8>, String> {
    let raw =
        nbt::to_bytes_checked(root, "").map_err(|error| format!("encode {kind} NBT: {error:?}"))?;
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(&raw)
        .map_err(|error| format!("compress {kind}: {error}"))?;
    encoder
        .finish()
        .map_err(|error| format!("finish {kind} gzip: {error}"))
}

pub(crate) fn install_same_directory(path: &Path, bytes: &[u8]) -> Result<(), String> {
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
            // A temp left behind by a crashed process with a recycled PID must not
            // make every later save fail permanently.
            Err(error)
                if error.kind() == std::io::ErrorKind::AlreadyExists && attempts < 64 =>
            {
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

// The NBT tree decoder does not expose its read cursor and cannot represent a
// few legal wire forms exactly. Keep those records readable, but refuse writes.
pub(crate) fn scan_nbt_losses(bytes: &[u8], saved_kind: &str) -> Result<Option<String>, String> {
    match saved_kind {
        "world_clocks" | "weather" | "game_rules" | "world_border" | "random_sequences" | "scoreboard" => {}
        _ => return Err("unsupported saved-data kind".into()),
    }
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
                self.note_loss(
                    "non-canonical modified UTF cannot be preserved by the NBT tree codec",
                );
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
            path: &mut Vec<Vec<u8>>,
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
                    if let Some(reason) = float_bits_loss(bits) {
                        self.note_loss(reason);
                    }
                }
                6 => {
                    let bits = u64::from_be_bytes(self.take(8)?.try_into().unwrap());
                    if let Some(reason) = double_bits_loss(bits) {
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
                        self.payload(element, depth + 1, path, element == nbt::TAG_COMPOUND)?;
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
                            self.note_loss(
                                "duplicate compound names cannot be represented losslessly",
                            );
                        }
                        count += 1;
                        only_empty_name = count == 1 && name.is_empty();
                        path.push(name);
                        self.payload(element, depth + 1, path, false)?;
                        path.pop();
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
    cursor.payload(nbt::TAG_COMPOUND, 0, &mut Vec::new(), false)?;
    if cursor.pos != bytes.len() {
        return Err("trailing bytes after NBT root".into());
    }
    Ok(cursor.unrepresentable_unknown)
}

/// Native's persistent writer canonicalizes `-0.0` to `+0.0` and every NaN to
/// the one canonical quiet NaN (pinned file wires in
/// `testdata/nbt_canonical_26_3.json`). The NBT tree cannot carry the original
/// bits, so such values are refused instead of silently rewritten -- including
/// records this runtime does not touch.
const CANONICAL_F32_NAN: u32 = 0x7fc0_0000;
const CANONICAL_F64_NAN: u64 = 0x7ff8_0000_0000_0000;

pub(crate) fn float_bits_loss(bits: u32) -> Option<&'static str> {
    let value = f32::from_bits(bits);
    if value.is_nan() {
        (bits != CANONICAL_F32_NAN)
            .then_some("Float NaN payload is normalized by the Native NBT file writer")
    } else if value == 0.0 && bits != 0 {
        Some("Float negative zero is normalized by the Native NBT file writer")
    } else {
        None
    }
}

pub(crate) fn double_bits_loss(bits: u64) -> Option<&'static str> {
    let value = f64::from_bits(bits);
    if value.is_nan() {
        (bits != CANONICAL_F64_NAN)
            .then_some("Double NaN payload is normalized by the Native NBT file writer")
    } else if value == 0.0 && bits != 0 {
        Some("Double negative zero is normalized by the Native NBT file writer")
    } else {
        None
    }
}

pub(crate) fn read_bounded(path: &Path, kind: &str) -> Result<Option<Vec<u8>>, String> {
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
            "{kind} sidecar {} exceeds the compressed size limit",
            path.display()
        ));
    }
    Ok(Some(bytes))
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
                if (value == 0 && (first != 0xc0 || second != 0x80)) || (value != 0 && value < 0x80)
                {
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

    // These are hand-built byte sequences that follow the Native 26.3 saved-data
    // layout. No extracted world file is needed to run the codec tests.
    fn native_clocks() -> Vec<u8> {
        let mut raw = vec![nbt::TAG_COMPOUND];
        write_test_string(&mut raw, "");
        raw.push(nbt::TAG_INT);
        write_test_string(&mut raw, "DataVersion");
        raw.extend_from_slice(&NATIVE_DATA_VERSION.to_be_bytes());
        raw.push(nbt::TAG_COMPOUND);
        write_test_string(&mut raw, "data");
        for clock in [OVERWORLD_CLOCK, THE_END_CLOCK] {
            raw.push(nbt::TAG_COMPOUND);
            write_test_string(&mut raw, clock);
            raw.push(nbt::TAG_LONG);
            write_test_string(&mut raw, "total_ticks");
            raw.extend_from_slice(&0i64.to_be_bytes());
            raw.push(nbt::TAG_END);
        }
        raw.push(nbt::TAG_END);
        raw.push(nbt::TAG_END);
        gzip(&raw)
    }

    fn native_weather() -> Vec<u8> {
        gzip(&weather_nbt_with_unknown(&Vec::new()))
    }

    fn native_clocks_with_partial_tick(clock: &str, bits: u32) -> Vec<u8> {
        let mut raw = vec![nbt::TAG_COMPOUND];
        write_test_string(&mut raw, "");
        raw.push(nbt::TAG_INT);
        write_test_string(&mut raw, "DataVersion");
        raw.extend_from_slice(&NATIVE_DATA_VERSION.to_be_bytes());
        raw.push(nbt::TAG_COMPOUND);
        write_test_string(&mut raw, "data");
        for id in [OVERWORLD_CLOCK, THE_END_CLOCK] {
            raw.push(nbt::TAG_COMPOUND);
            write_test_string(&mut raw, id);
            raw.push(nbt::TAG_LONG);
            write_test_string(&mut raw, "total_ticks");
            raw.extend_from_slice(&0i64.to_be_bytes());
            if id == clock {
                raw.push(nbt::TAG_FLOAT);
                write_test_string(&mut raw, "partial_tick");
                raw.extend_from_slice(&bits.to_be_bytes());
            }
            raw.push(nbt::TAG_END);
        }
        raw.push(nbt::TAG_END);
        raw.push(nbt::TAG_END);
        gzip(&raw)
    }

    fn temp_path(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "clock_saved_data_{label}_{}_{}",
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

    fn world_clock_nbt_with_unknown(extra: &[u8]) -> Vec<u8> {
        let mut raw = vec![nbt::TAG_COMPOUND];
        write_test_string(&mut raw, "");
        raw.push(nbt::TAG_INT);
        write_test_string(&mut raw, "DataVersion");
        raw.extend_from_slice(&NATIVE_DATA_VERSION.to_be_bytes());
        raw.push(nbt::TAG_COMPOUND);
        write_test_string(&mut raw, "data");
        raw.extend_from_slice(extra);
        raw.push(nbt::TAG_COMPOUND);
        write_test_string(&mut raw, OVERWORLD_CLOCK);
        raw.push(nbt::TAG_LONG);
        write_test_string(&mut raw, "total_ticks");
        raw.extend_from_slice(&0i64.to_be_bytes());
        raw.push(nbt::TAG_END);
        raw.push(nbt::TAG_END);
        raw.push(nbt::TAG_END);
        raw
    }

    fn weather_nbt_with_unknown(extra: &[u8]) -> Vec<u8> {
        let mut raw = vec![nbt::TAG_COMPOUND];
        write_test_string(&mut raw, "");
        raw.push(nbt::TAG_INT);
        write_test_string(&mut raw, "DataVersion");
        raw.extend_from_slice(&NATIVE_DATA_VERSION.to_be_bytes());
        raw.push(nbt::TAG_COMPOUND);
        write_test_string(&mut raw, "data");
        raw.extend_from_slice(extra);
        for name in ["clear_weather_time", "rain_time", "thunder_time"] {
            raw.push(nbt::TAG_INT);
            write_test_string(&mut raw, name);
            raw.extend_from_slice(&0i32.to_be_bytes());
        }
        for name in ["raining", "thundering"] {
            raw.push(nbt::TAG_BYTE);
            write_test_string(&mut raw, name);
            raw.push(0);
        }
        raw.push(nbt::TAG_END);
        raw.push(nbt::TAG_END);
        raw
    }

    fn gzip(raw: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(raw).unwrap();
        encoder.finish().unwrap()
    }

    fn assert_clock_unknown_loss_fails_closed(extra: &[u8], reason: &str) {
        let bytes = gzip(&world_clock_nbt_with_unknown(extra));
        let mut saved = WorldClocksSavedData::decode_gzip(&bytes).unwrap();
        saved
            .set_clock(
                OVERWORLD_CLOCK,
                ClockState {
                    total_ticks: 7,
                    ..ClockState::default()
                },
            )
            .unwrap();
        assert!(saved.validate_writable().unwrap_err().contains(reason));
        assert!(saved.encode_gzip().is_err());

        let path = temp_path("lossless_guard");
        std::fs::write(&path, b"prior sidecar bytes").unwrap();
        assert!(saved.save(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"prior sidecar bytes");
        let _ = std::fs::remove_file(path);
    }

    fn assert_weather_unknown_loss_fails_closed(extra: &[u8], reason: &str) {
        let bytes = gzip(&weather_nbt_with_unknown(extra));
        let mut saved = WeatherSavedData::decode_gzip(&bytes).unwrap();
        saved
            .set_state(WeatherState {
                rain_time: 7,
                ..WeatherState::default()
            })
            .unwrap();
        assert!(saved.encode_gzip().unwrap_err().contains(reason));
    }

    #[test]
    fn native_shaped_default_sidecars_decode_both_records() {
        let clocks = WorldClocksSavedData::decode_gzip(&native_clocks()).unwrap();
        assert_eq!(clocks.data_version(), 5023);
        assert_eq!(
            clocks.clock(OVERWORLD_CLOCK).unwrap(),
            Some(ClockState::default())
        );
        assert_eq!(
            clocks.clock(THE_END_CLOCK).unwrap(),
            Some(ClockState::default())
        );
        let weather = WeatherSavedData::decode_gzip(&native_weather()).unwrap();
        assert_eq!(weather.data_version(), 5023);
        assert_eq!(weather.state().unwrap(), WeatherState::default());
    }

    #[test]
    fn fresh_weather_carries_every_required_native_field() {
        // A fresh world must pass its own preflight before the first storage
        // write, so `fresh()` cannot be a placeholder compound.
        let weather = WeatherSavedData::fresh();
        assert_eq!(weather.state().unwrap(), WeatherState::default());
        weather.validate_writable().unwrap();
        let reopened = WeatherSavedData::decode_gzip(&weather.encode_gzip().unwrap()).unwrap();
        assert_eq!(reopened.state().unwrap(), WeatherState::default());
        assert_eq!(reopened.data_version(), NATIVE_DATA_VERSION);
        WorldClocksSavedData::fresh().validate_writable().unwrap();
    }

    #[test]
    fn any_normalized_float_bits_are_refused_even_in_untouched_clocks() {
        // The untouched End clock is still rewritten by a save, so its exact
        // bits matter exactly like the Overworld record the runtime owns.
        for clock in [OVERWORLD_CLOCK, THE_END_CLOCK] {
            let clocks =
                WorldClocksSavedData::decode_gzip(&native_clocks_with_partial_tick(clock, 0x8000_0000))
                    .unwrap();
            let error = clocks.validate_writable().unwrap_err();
            assert!(
                error.contains("negative zero"),
                "{clock}: unexpected rejection {error}"
            );
        }
        let clocks = WorldClocksSavedData::decode_gzip(&native_clocks_with_partial_tick(
            THE_END_CLOCK,
            0x7fa1_2345,
        ))
        .unwrap();
        assert!(clocks
            .validate_writable()
            .unwrap_err()
            .contains("NaN payload"));
        // A canonical quiet NaN needs no rewrite, so it stays writable.
        let clocks = WorldClocksSavedData::decode_gzip(&native_clocks_with_partial_tick(
            THE_END_CLOCK,
            CANONICAL_F32_NAN,
        ))
        .unwrap();
        clocks.validate_writable().unwrap();
    }

    #[test]
    fn a_sidecar_without_the_overworld_record_can_be_seeded_without_touching_others() {
        let mut clocks = WorldClocksSavedData::fresh();
        clocks
            .set_clock(
                THE_END_CLOCK,
                ClockState {
                    total_ticks: 40,
                    ..ClockState::default()
                },
            )
            .unwrap();
        clocks
            .set_clock(
                OVERWORLD_CLOCK,
                ClockState {
                    total_ticks: 900,
                    ..ClockState::default()
                },
            )
            .unwrap();
        let reopened = WorldClocksSavedData::decode_gzip(&clocks.encode_gzip().unwrap()).unwrap();
        assert_eq!(
            reopened.clock(OVERWORLD_CLOCK).unwrap().unwrap().total_ticks,
            900
        );
        assert_eq!(
            reopened.clock(THE_END_CLOCK).unwrap().unwrap().total_ticks,
            40
        );
    }

    #[test]
    fn runtime_supplied_unrepresentable_float_bits_are_rejected() {
        let mut clocks = WorldClocksSavedData::fresh();
        for bad in [-0.0f32, f32::from_bits(0x7fa1_2345)] {
            let error = clocks
                .set_clock(
                    OVERWORLD_CLOCK,
                    ClockState {
                        total_ticks: 1,
                        partial_tick: bad,
                        ..ClockState::default()
                    },
                )
                .unwrap_err();
            assert!(error.contains("cannot be persisted faithfully"), "{error}");
        }
    }

    #[test]
    fn compressed_input_size_is_bounded_before_decompression() {
        let path = temp_path("oversized_compressed");
        std::fs::write(&path, vec![0u8; (MAX_COMPRESSED + 1) as usize]).unwrap();
        let error = WorldClocksSavedData::read(&path).unwrap_err();
        assert!(error.contains("compressed size limit"), "{error}");
        assert!(WeatherSavedData::read(&path)
            .unwrap_err()
            .contains("compressed size limit"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn decompressed_size_is_bounded_before_the_tree_decoder_runs() {
        let bomb = gzip(&vec![0u8; (MAX_UNCOMPRESSED + 1) as usize]);
        let error = WorldClocksSavedData::decode_gzip(&bomb).unwrap_err();
        assert!(error.contains("size limit"), "{error}");
        let weather = WeatherSavedData::decode_gzip(&bomb).unwrap_err();
        assert!(weather.contains("size limit"), "{weather}");
    }

    #[test]
    fn native_optional_clock_fields_default_and_unknown_data_survives_updates() {
        let decoded = WorldClocksSavedData::decode_gzip(&native_clocks()).unwrap();
        let mut root = decoded.root.clone();
        root.put_string("future_root", "keep");
        let mut data = root.get_compound("data").unwrap().clone();
        data.put_int("future_data", 99);
        let mut end = data.get_compound(THE_END_CLOCK).unwrap().clone();
        end.put_string("future_clock_field", "keep too");
        data.put_compound(THE_END_CLOCK, end);
        root.put_compound("data", data);
        let mut saved = WorldClocksSavedData {
            root,
            unrepresentable_unknown: None,
        };
        assert_eq!(
            saved.clock(OVERWORLD_CLOCK).unwrap(),
            Some(ClockState::default())
        );
        saved
            .set_clock(
                OVERWORLD_CLOCK,
                ClockState {
                    total_ticks: 1234,
                    partial_tick: 0.25,
                    rate: 2.0,
                    paused: true,
                },
            )
            .unwrap();
        let reopened = WorldClocksSavedData::decode_gzip(&saved.encode_gzip().unwrap()).unwrap();
        assert_eq!(
            reopened.clock(OVERWORLD_CLOCK).unwrap(),
            Some(ClockState {
                total_ticks: 1234,
                partial_tick: 0.25,
                rate: 2.0,
                paused: true
            })
        );
        assert_eq!(reopened.root().get_string("future_root"), Some("keep"));
        let data = reopened.root().get_compound("data").unwrap();
        assert_eq!(data.get_int("future_data"), Some(99));
        assert_eq!(
            data.get_compound(THE_END_CLOCK)
                .unwrap()
                .get_string("future_clock_field"),
            Some("keep too")
        );
    }

    #[test]
    fn native_partial_tick_has_no_range_and_rate_uses_positive_float_boundary() {
        let mut clocks = WorldClocksSavedData::fresh();
        let state = ClockState {
            total_ticks: -23,
            partial_tick: -4.25,
            rate: f32::MAX,
            paused: false,
        };
        clocks.set_clock(OVERWORLD_CLOCK, state).unwrap();
        let reopened = WorldClocksSavedData::decode_gzip(&clocks.encode_gzip().unwrap()).unwrap();
        assert_eq!(reopened.clock(OVERWORLD_CLOCK).unwrap(), Some(state));
    }

    #[test]
    fn unrepresentable_unknown_empty_list_type_is_readable_but_never_written() {
        let mut extra = vec![nbt::TAG_LIST];
        write_test_string(&mut extra, "future_empty_list");
        extra.push(nbt::TAG_STRING);
        extra.extend_from_slice(&0i32.to_be_bytes());
        assert_clock_unknown_loss_fails_closed(&extra, "empty list with element type");
    }

    #[test]
    fn unknown_tag_end_empty_list_remains_writable() {
        let mut extra = vec![nbt::TAG_LIST];
        write_test_string(&mut extra, "future_empty_list");
        extra.push(nbt::TAG_END);
        extra.extend_from_slice(&0i32.to_be_bytes());
        let mut saved =
            WorldClocksSavedData::decode_gzip(&gzip(&world_clock_nbt_with_unknown(&extra)))
                .unwrap();
        saved
            .set_clock(
                OVERWORLD_CLOCK,
                ClockState {
                    total_ticks: 8,
                    ..ClockState::default()
                },
            )
            .unwrap();
        let reopened = WorldClocksSavedData::decode_gzip(&saved.encode_gzip().unwrap()).unwrap();
        assert!(reopened
            .root()
            .get_compound("data")
            .unwrap()
            .get_list("future_empty_list")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn unrepresentable_unknown_negative_zero_is_readable_but_never_written() {
        let mut extra = vec![nbt::TAG_FLOAT];
        write_test_string(&mut extra, "future_negative_zero");
        extra.extend_from_slice(&0x8000_0000u32.to_be_bytes());
        assert_clock_unknown_loss_fails_closed(&extra, "negative zero");
    }

    #[test]
    fn duplicate_unknown_compound_name_is_readable_but_never_written() {
        let mut extra = Vec::new();
        for value in [1i32, 2] {
            extra.push(nbt::TAG_INT);
            write_test_string(&mut extra, "future_duplicate");
            extra.extend_from_slice(&value.to_be_bytes());
        }
        assert_clock_unknown_loss_fails_closed(&extra, "duplicate compound names");
    }

    #[test]
    fn unknown_list_compound_empty_name_edge_is_readable_but_never_written() {
        let mut extra = vec![nbt::TAG_LIST];
        write_test_string(&mut extra, "future_compound_list");
        extra.push(nbt::TAG_COMPOUND);
        extra.extend_from_slice(&1i32.to_be_bytes());
        extra.push(nbt::TAG_INT);
        write_test_string(&mut extra, "");
        extra.extend_from_slice(&5i32.to_be_bytes());
        extra.push(nbt::TAG_END);
        assert_clock_unknown_loss_fails_closed(&extra, "list compound with one empty-name entry");
    }

    #[test]
    fn noncanonical_unknown_modified_utf_is_readable_but_never_written() {
        let mut extra = vec![nbt::TAG_STRING];
        write_test_string(&mut extra, "future_text");
        extra.extend_from_slice(&2u16.to_be_bytes());
        extra.extend_from_slice(&[0xc1, 0x81]); // Overlong MUTF encoding of 'A'.
        assert_clock_unknown_loss_fails_closed(&extra, "non-canonical modified UTF");
    }

    #[test]
    fn weather_unknown_negative_zero_is_readable_but_never_written() {
        let mut extra = vec![nbt::TAG_DOUBLE];
        write_test_string(&mut extra, "future_negative_zero");
        extra.extend_from_slice(&0x8000_0000_0000_0000u64.to_be_bytes());
        assert_weather_unknown_loss_fails_closed(&extra, "negative zero");
    }

    #[test]
    fn native_weather_fields_round_trip_without_dropping_unknowns() {
        let decoded = WeatherSavedData::decode_gzip(&native_weather()).unwrap();
        let mut data = decoded.root().get_compound("data").unwrap().clone();
        data.put_string("future_weather_field", "keep");
        let mut root = decoded.root().clone();
        root.put_compound("data", data);
        let mut saved = WeatherSavedData {
            root,
            unrepresentable_unknown: None,
        };
        let state = WeatherState {
            clear_weather_time: 9,
            rain_time: 10,
            thunder_time: 11,
            raining: true,
            thundering: true,
        };
        saved.set_state(state).unwrap();
        let reopened = WeatherSavedData::decode_gzip(&saved.encode_gzip().unwrap()).unwrap();
        assert_eq!(reopened.state().unwrap(), state);
        assert_eq!(
            reopened
                .root()
                .get_compound("data")
                .unwrap()
                .get_string("future_weather_field"),
            Some("keep")
        );
    }

    #[test]
    fn invalid_records_and_trailing_nbt_are_rejected() {
        let mut wrong_version = WorldClocksSavedData::decode_gzip(&native_clocks()).unwrap();
        wrong_version.root.put_int("DataVersion", 1);
        assert!(wrong_version.encode_gzip().is_err());
        let mut bad_rate = WorldClocksSavedData::decode_gzip(&native_clocks()).unwrap();
        assert!(bad_rate
            .set_clock(
                OVERWORLD_CLOCK,
                ClockState {
                    rate: 0.0,
                    ..ClockState::default()
                }
            )
            .is_err());
        // A fresh sidecar is valid; a Native file missing one required field is not.
        let weather = WeatherSavedData::decode_gzip(&native_weather()).unwrap();
        let mut data = weather.root().get_compound("data").unwrap().clone();
        data.remove("raining");
        let mut root = weather.root().clone();
        root.put_compound("data", data);
        let missing_weather = WeatherSavedData {
            root,
            unrepresentable_unknown: None,
        };
        assert!(missing_weather.encode_gzip().is_err());

        let mut raw = nbt::to_bytes_checked(
            &WorldClocksSavedData::decode_gzip(&native_clocks())
                .unwrap()
                .root,
            "",
        )
        .unwrap();
        raw.push(0);
        let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
        gzip.write_all(&raw).unwrap();
        assert!(WorldClocksSavedData::decode_gzip(&gzip.finish().unwrap()).is_err());
    }

    #[test]
    fn absent_and_corrupt_sidecars_are_distinguished_without_replacement() {
        let missing = temp_path("missing");
        assert!(WorldClocksSavedData::read(&missing).unwrap().is_none());
        let corrupt = temp_path("corrupt");
        std::fs::write(&corrupt, b"bad gzip").unwrap();
        assert!(WorldClocksSavedData::read(&corrupt).is_err());
        assert_eq!(std::fs::read(&corrupt).unwrap(), b"bad gzip");
        let _ = std::fs::remove_file(corrupt);
    }

    #[test]
    fn save_atomically_replaces_existing_file_and_failure_keeps_old_bytes() {
        let path = temp_path("replace");
        std::fs::write(&path, b"old").unwrap();
        let mut clocks = WorldClocksSavedData::fresh();
        clocks
            .set_clock(
                OVERWORLD_CLOCK,
                ClockState {
                    total_ticks: 48,
                    ..ClockState::default()
                },
            )
            .unwrap();
        clocks.save(&path).unwrap();
        assert_eq!(
            WorldClocksSavedData::read(&path)
                .unwrap()
                .unwrap()
                .clock(OVERWORLD_CLOCK)
                .unwrap()
                .unwrap()
                .total_ticks,
            48
        );
        let _ = std::fs::remove_file(&path);

        let protected = temp_path("invalid_preserves");
        std::fs::write(&protected, b"prior bytes").unwrap();
        let mut invalid = WorldClocksSavedData::fresh();
        invalid.root.put_int("DataVersion", 1);
        assert!(invalid.save(&protected).is_err());
        assert_eq!(std::fs::read(&protected).unwrap(), b"prior bytes");
        let _ = std::fs::remove_file(&protected);

        let dir = temp_path("failure");
        std::fs::create_dir(&dir).unwrap();
        let target = dir.join("preserve.dat");
        std::fs::write(&target, b"prior").unwrap();
        let block = dir.join("file_parent");
        std::fs::write(&block, b"x").unwrap();
        assert!(clocks.save(&block.join("child.dat")).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"prior");
        let _ = std::fs::remove_file(target);
        let _ = std::fs::remove_file(block);
        let _ = std::fs::remove_dir(dir);
    }
}
