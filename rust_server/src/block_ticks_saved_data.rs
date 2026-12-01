//! Native-shaped scheduled-tick sidecar for the replica's world-level queues.
//!
//! The runtime queues live in `BlockTicks` and `FluidRuntime`; this module only
//! encodes/decodes persistent records. Entries use the pinned 26.3 `SavedTick`
//! wire fields (`i`, `x/y/z`, `t`, `p`) and absolute trigger ticks, plus the
//! runtime clock base so a reload restores remaining delay without double-run.

use crate::nbt::{self, Compound, Tag};
use crate::worldclock::Weather;
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub const NATIVE_DATA_VERSION: i32 = 5023;
const MAX_COMPRESSED: u64 = 16 * 1024 * 1024;
const MAX_UNCOMPRESSED: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SavedBlockTick {
    pub block_id: u32,
    /// Missing in pre-type sidecars; distinguishes a typed block ID 0 from
    /// their historical `i:0` placeholder.
    pub typed: bool,
    pub pos: crate::block_interaction::Pos,
    pub trigger_tick: u64,
    pub priority: i8,
    pub sub_tick_order: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SavedFluidTick {
    pub fluid_id: u32,
    pub pos: crate::block_interaction::Pos,
    pub trigger_tick: u64,
    /// Native `SavedTick.priority` (`p`); fluid ticks default to NORMAL.
    pub priority: i8,
    /// Runtime FIFO order for equal trigger tick and priority. Older sidecars
    /// omit this and are assigned a stable ordinal from their serialized list.
    pub sub_tick_order: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledTicksSavedData {
    pub game_ticks: u64,
    pub block_ticks: Vec<SavedBlockTick>,
    pub fluid_ticks: Vec<SavedFluidTick>,
}

impl Default for ScheduledTicksSavedData {
    fn default() -> Self {
        Self { game_ticks: 0, block_ticks: Vec::new(), fluid_ticks: Vec::new() }
    }
}

impl ScheduledTicksSavedData {
    pub fn sidecar_path(dir: impl AsRef<Path>) -> PathBuf {
        dir.as_ref().join("data").join("re_minecraft_scheduled_ticks.dat")
    }

    pub fn read(path: &Path) -> Result<Option<Self>, String> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("read {}: {error}", path.display())),
        };
        if bytes.len() as u64 > MAX_COMPRESSED {
            return Err(format!("scheduled-tick sidecar exceeds {MAX_COMPRESSED} bytes"));
        }
        let mut decoder = GzDecoder::new(&bytes[..]);
        let mut raw = Vec::new();
        decoder.read_to_end(&mut raw)
            .map_err(|error| format!("decode gzip {}: {error}", path.display()))?;
        if raw.len() as u64 > MAX_UNCOMPRESSED {
            return Err(format!("decompressed scheduled-tick sidecar exceeds {MAX_UNCOMPRESSED} bytes"));
        }
        let (_name, root) = nbt::from_bytes_utf16(&raw)
            .map_err(|error| format!("decode NBT {}: {error:?}", path.display()))?;
        let data_version = root.get_int("DataVersion").unwrap_or(0);
        if data_version != NATIVE_DATA_VERSION {
            return Err(format!("unsupported scheduled-tick DataVersion {data_version}"));
        }
        let game_ticks = root.get_long("GameTicks").unwrap_or(0).max(0) as u64;
        let block_ticks = parse_block_ticks(root.get_list("block_ticks"), game_ticks)?;
        let fluid_ticks = parse_fluid_ticks(root.get_list("fluid_ticks"), game_ticks)?;
        Ok(Some(Self { game_ticks, block_ticks, fluid_ticks }))
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let mut root = Compound::new();
        root.put_int("DataVersion", NATIVE_DATA_VERSION);
        root.put_long("GameTicks", self.game_ticks.min(i64::MAX as u64) as i64);
        root.put_list("block_ticks", self.block_ticks.iter().map(|tick| {
            let mut entry = Compound::new();
            entry.put_int("i", tick.block_id as i32);
            if tick.typed { entry.put_byte("Typed", 1); }
            pos_to_compound(&mut entry, tick.pos);
            entry.put_int("t", tick.trigger_tick.saturating_sub(self.game_ticks).min(i32::MAX as u64) as i32);
            entry.put_int("p", tick.priority as i32);
            entry.put_long("subTickOrder", tick.sub_tick_order);
            Tag::Compound(entry)
        }).collect());
        root.put_list("fluid_ticks", self.fluid_ticks.iter().map(|tick| {
            let mut entry = Compound::new();
            entry.put_int("i", tick.fluid_id as i32);
            pos_to_compound(&mut entry, tick.pos);
            entry.put_int("t", tick.trigger_tick.saturating_sub(self.game_ticks).min(i32::MAX as u64) as i32);
            entry.put_int("p", tick.priority as i32);
            entry.put_long("subTickOrder", tick.sub_tick_order);
            Tag::Compound(entry)
        }).collect());
        let raw = nbt::to_bytes(&root, "");
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&raw).map_err(|error| format!("compress scheduled ticks: {error}"))?;
        let bytes = encoder.finish().map_err(|error| format!("finish scheduled ticks: {error}"))?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("create {}: {error}", parent.display()))?;
        }
        let temp = path.with_extension(format!("tmp.{}", std::process::id()));
        std::fs::write(&temp, &bytes)
            .map_err(|error| format!("write {}: {error}", temp.display()))?;
        std::fs::rename(&temp, path)
            .map_err(|error| format!("rename {} -> {}: {error}", temp.display(), path.display()))?;
        Ok(())
    }
}

fn pos_to_compound(entry: &mut Compound, (x, y, z): crate::block_interaction::Pos) {
    entry.put_int("x", x);
    entry.put_int("y", y);
    entry.put_int("z", z);
}

fn pos_from_compound(entry: &Compound) -> Result<crate::block_interaction::Pos, String> {
    Ok((
        entry.get_int("x").ok_or("tick entry has no x")?,
        entry.get_int("y").ok_or("tick entry has no y")?,
        entry.get_int("z").ok_or("tick entry has no z")?,
    ))
}

fn parse_block_ticks(list: Option<&Vec<Tag>>, game_ticks: u64) -> Result<Vec<SavedBlockTick>, String> {
    let mut out = Vec::new();
    for (index, tag) in list.into_iter().flatten().enumerate() {
        let Tag::Compound(entry) = tag else { return Err("block_ticks contains a non-compound".into()) };
        let block_id = entry.get_int("i").ok_or("block tick has no id")?;
        if block_id < 0 { return Err("block tick has a negative id".into()); }
        let delay = entry.get_int("t").ok_or("block tick has no delay")?;
        let priority = entry.get_int("p").ok_or("block tick has no priority")? as i8;
        // Historical project queue entries always wrote i=0 as an unknown
        // type placeholder. New records carry an explicit marker, including
        // the valid typed block ID 0.
        let typed = match entry.get("Typed") {
            Some(Tag::Byte(v)) => *v != 0,
            Some(_) => return Err("block tick Typed marker is not a byte".into()),
            None => block_id != 0,
        };
        out.push(SavedBlockTick {
            block_id: block_id.max(0) as u32,
            typed,
            pos: pos_from_compound(entry)?,
            trigger_tick: game_ticks.saturating_add(delay.max(0) as u64),
            priority,
            sub_tick_order: entry.get_long("subTickOrder").unwrap_or(index as i64),
        });
    }
    out.sort_by_key(|t| (t.trigger_tick, t.priority, t.sub_tick_order, t.pos));
    Ok(out)
}

fn parse_fluid_ticks(list: Option<&Vec<Tag>>, game_ticks: u64) -> Result<Vec<SavedFluidTick>, String> {
    let mut out = Vec::new();
    for (index, tag) in list.into_iter().flatten().enumerate() {
        let Tag::Compound(entry) = tag else { return Err("fluid_ticks contains a non-compound".into()) };
        let fluid_id = entry.get_int("i").ok_or("fluid tick has no id")?;
        let delay = entry.get_int("t").ok_or("fluid tick has no delay")?;
        // Native `SavedTick` persists the priority (`p`); sidecars written before
        // this field existed default to NORMAL.
        let priority = entry.get_int("p").unwrap_or(0) as i8;
        out.push(SavedFluidTick {
            fluid_id: fluid_id.max(0) as u32,
            pos: pos_from_compound(entry)?,
            trigger_tick: game_ticks.saturating_add(delay.max(0) as u64),
            priority,
            // Old sidecars have no order field. Use each entry's serialized
            // index (unique and stable), rather than collapsing them all to 0.
            sub_tick_order: entry.get_long("subTickOrder").unwrap_or(index as i64),
        });
    }
    out.sort_by_key(|t| (t.trigger_tick, t.priority, t.sub_tick_order, t.pos));
    Ok(out)
}

/// Weather levels are runtime-only in Native; this helper documents why the
/// sidecar stores timers but not smoothed levels.
#[allow(dead_code)]
fn weather_levels_are_runtime_only(_weather: &Weather) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheduled_tick_sidecar_round_trips_delays_priorities_and_order() {
        let data = ScheduledTicksSavedData {
            game_ticks: 900,
            block_ticks: vec![SavedBlockTick {
                block_id: 9,
                typed: true,
                pos: (3, 64, -2),
                trigger_tick: 905,
                priority: -1,
                sub_tick_order: 7,
            }],
            fluid_ticks: vec![SavedFluidTick {
                fluid_id: 2,
                pos: (9, 62, 4),
                trigger_tick: 905,
                priority: 0,
                sub_tick_order: 3,
            }],
        };
        let dir = std::env::temp_dir().join(format!(
            "re_minecraft_scheduled_ticks_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let path = ScheduledTicksSavedData::sidecar_path(&dir);
        data.save(&path).unwrap();
        let restored = ScheduledTicksSavedData::read(&path).unwrap().unwrap();
        assert_eq!(restored, data);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn legacy_fluid_tick_sidecar_without_order_keeps_serialized_fifo() {
        let dir = std::env::temp_dir().join(format!(
            "re_minecraft_legacy_fluid_tick_order_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = ScheduledTicksSavedData::sidecar_path(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut root = Compound::new();
        root.put_int("DataVersion", NATIVE_DATA_VERSION);
        root.put_long("GameTicks", 20);
        let make_tick = |x: i32| {
            let mut entry = Compound::new();
            entry.put_int("i", 2);
            entry.put_int("x", x);
            entry.put_int("y", 64);
            entry.put_int("z", 0);
            entry.put_int("t", 5);
            entry.put_int("p", 0);
            Tag::Compound(entry)
        };
        // Deliberately reverse position order. The old format had no order key,
        // so the list order itself is the only surviving FIFO evidence.
        root.put_list("fluid_ticks", vec![make_tick(9), make_tick(2), make_tick(5)]);
        let raw = nbt::to_bytes(&root, "");
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&raw).unwrap();
        std::fs::write(&path, encoder.finish().unwrap()).unwrap();

        let restored = ScheduledTicksSavedData::read(&path).unwrap().unwrap();
        assert_eq!(restored.fluid_ticks.iter().map(|tick| tick.pos.0).collect::<Vec<_>>(), vec![9, 2, 5]);
        assert_eq!(restored.fluid_ticks.iter().map(|tick| tick.sub_tick_order).collect::<Vec<_>>(), vec![0, 1, 2]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn legacy_untyped_block_record_and_typed_zero_are_distinguished() {
        let make_tick = |x: i32, typed: bool| {
            let mut entry = Compound::new();
            entry.put_int("i", 0);
            if typed { entry.put_byte("Typed", 1); }
            entry.put_int("x", x);
            entry.put_int("y", 64);
            entry.put_int("z", 0);
            entry.put_int("t", 1);
            entry.put_int("p", 0);
            Tag::Compound(entry)
        };
        let records = parse_block_ticks(Some(&vec![make_tick(1, false), make_tick(2, true)]), 10).unwrap();
        assert_eq!(records.len(), 2);
        assert!(!records[0].typed, "legacy i=0 remains untyped");
        assert!(records[1].typed, "new marker preserves the valid typed ID 0");
        assert_eq!(records.iter().map(|tick| tick.sub_tick_order).collect::<Vec<_>>(), vec![0, 1]);
    }
}
