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

/// Exact Native chunk source snapshot committed with the imported sidecar
/// records. Retaining the raw lists avoids hash-collision based ownership
/// decisions and lets a cold load distinguish absent from empty lists.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeChunkTickReceipt {
    pub chunk_x: i32,
    pub chunk_z: i32,
    pub last_update: i64,
    pub block_ticks: Option<Vec<Tag>>,
    pub fluid_ticks: Option<Vec<Tag>>,
}

impl NativeChunkTickReceipt {
    pub fn matches_source(
        &self,
        chunk_x: i32,
        chunk_z: i32,
        last_update: i64,
        block_ticks: Option<&[Tag]>,
        fluid_ticks: Option<&[Tag]>,
    ) -> bool {
        self.chunk_x == chunk_x
            && self.chunk_z == chunk_z
            && receipt_source_bytes(self.last_update, self.block_ticks.as_deref(), self.fluid_ticks.as_deref())
                == receipt_source_bytes(last_update, block_ticks, fluid_ticks)
    }
}

fn receipt_source_bytes(last_update: i64, block_ticks: Option<&[Tag]>, fluid_ticks: Option<&[Tag]>) -> Vec<u8> {
    let mut source = Compound::new();
    source.put_long("LastUpdate", last_update);
    if let Some(ticks) = block_ticks { source.put_list("block_ticks", ticks.to_vec()); }
    if let Some(ticks) = fluid_ticks { source.put_list("fluid_ticks", ticks.to_vec()); }
    nbt::to_bytes(&source, "NativeTickSource")
}

/// Typed, validated view of the two Native chunk tick lists. This is only a
/// decoder result: constructing it never publishes records to a runtime queue
/// or consumes the original chunk NBT payload.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NativeChunkTickBatch {
    pub block_ticks: Vec<SavedBlockTick>,
    pub fluid_ticks: Vec<SavedFluidTick>,
}

/// Decode Native chunk lists while retaining their source order and raw
/// duplicates. Native `LevelChunkTicks.unpack` assigns `-N..-1` sub-tick
/// orders to the N saved records in each list.
pub fn decode_native_chunk_ticks(
    chunk_x: i32,
    chunk_z: i32,
    last_update: i64,
    block_ticks: Option<&[Tag]>,
    fluid_ticks: Option<&[Tag]>,
) -> Result<NativeChunkTickBatch, String> {
    Ok(NativeChunkTickBatch {
        block_ticks: decode_native_block_ticks(chunk_x, chunk_z, last_update, block_ticks.unwrap_or(&[]))?,
        fluid_ticks: decode_native_fluid_ticks(chunk_x, chunk_z, last_update, fluid_ticks.unwrap_or(&[]))?,
    })
}

fn native_tick_int(entry: &Compound, key: &str, kind: &str, index: usize) -> Result<i32, String> {
    entry.get_int(key).ok_or_else(|| format!("{kind}[{index}] field {key} is not an int"))
}

fn native_tick_identifier(entry: &Compound, kind: &str, index: usize) -> Result<crate::registry::Identifier, String> {
    let raw = match entry.get("i") {
        Some(Tag::String(value)) => value,
        Some(_) => return Err(format!("{kind}[{index}] field i is not a string")),
        None => return Err(format!("{kind}[{index}] is missing field i")),
    };
    let identifier = crate::registry::Identifier::parse(raw)
        .map_err(|_| format!("{kind}[{index}] has invalid registry identifier {raw:?}"))?;
    let canonical = format!("{}:{}", identifier.namespace(), identifier.path());
    if canonical != *raw {
        return Err(format!("{kind}[{index}] registry identifier is not canonical: {raw:?}"));
    }
    Ok(identifier)
}

fn native_tick_due(last_update: i64, delay: i32, kind: &str, index: usize) -> Result<u64, String> {
    let due = last_update.checked_add(i64::from(delay))
        .ok_or_else(|| format!("{kind}[{index}] LastUpdate + delay overflows i64"))?;
    u64::try_from(due).map_err(|_| format!("{kind}[{index}] due tick {due} is negative or not representable"))
}

fn native_tick_priority(value: i32) -> i8 {
    // Native TickPriority.CODEC uses TickPriority.byValue(int), which clamps
    // values outside the registered -3..=3 range to the nearest extreme.
    value.clamp(-3, 3) as i8
}

fn native_tick_order(index: usize, len: usize, kind: &str) -> Result<i64, String> {
    let index = i64::try_from(index).map_err(|_| format!("{kind} list index exceeds i64"))?;
    let len = i64::try_from(len).map_err(|_| format!("{kind} list length exceeds i64"))?;
    index.checked_sub(len).ok_or_else(|| format!("{kind} subTickOrder overflow"))
}

fn validate_native_chunk_pos(
    x: i32, z: i32, chunk_x: i32, chunk_z: i32, kind: &str, index: usize,
) -> Result<(), String> {
    if x.div_euclid(16) != chunk_x || z.div_euclid(16) != chunk_z {
        return Err(format!("{kind}[{index}] position ({x}, _, {z}) is outside chunk ({chunk_x}, {chunk_z})"));
    }
    Ok(())
}

fn decode_native_block_ticks(
    chunk_x: i32, chunk_z: i32, last_update: i64, tags: &[Tag],
) -> Result<Vec<SavedBlockTick>, String> {
    let mut out = Vec::with_capacity(tags.len());
    for (index, tag) in tags.iter().enumerate() {
        let kind = "block_ticks";
        let Tag::Compound(entry) = tag else { return Err(format!("{kind}[{index}] is not a compound")); };
        let identifier = native_tick_identifier(entry, kind, index)?;
        if identifier.namespace() != "minecraft" {
            return Err(format!("{kind}[{index}] unsupported block namespace {}", identifier.namespace()));
        }
        let block_id = crate::worldgen::block_id(identifier.path())
            .ok_or_else(|| format!("{kind}[{index}] unknown or unmodeled block {}", identifier))?;
        let x = native_tick_int(entry, "x", kind, index)?;
        let y = native_tick_int(entry, "y", kind, index)?;
        let z = native_tick_int(entry, "z", kind, index)?;
        validate_native_chunk_pos(x, z, chunk_x, chunk_z, kind, index)?;
        let delay = native_tick_int(entry, "t", kind, index)?;
        let priority = native_tick_priority(native_tick_int(entry, "p", kind, index)?);
        out.push(SavedBlockTick {
            block_id,
            typed: true,
            pos: (x, y, z),
            trigger_tick: native_tick_due(last_update, delay, kind, index)?,
            priority,
            sub_tick_order: native_tick_order(index, tags.len(), kind)?,
        });
    }
    Ok(out)
}

fn decode_native_fluid_ticks(
    chunk_x: i32, chunk_z: i32, last_update: i64, tags: &[Tag],
) -> Result<Vec<SavedFluidTick>, String> {
    let mut out = Vec::with_capacity(tags.len());
    for (index, tag) in tags.iter().enumerate() {
        let kind = "fluid_ticks";
        let Tag::Compound(entry) = tag else { return Err(format!("{kind}[{index}] is not a compound")); };
        let identifier = native_tick_identifier(entry, kind, index)?;
        let fluid_id = match (identifier.namespace(), identifier.path()) {
            ("minecraft", "water") => crate::fluid_dynamics::fluid_id(crate::fluids::FluidKind::Water) as u32,
            ("minecraft", "lava") => crate::fluid_dynamics::fluid_id(crate::fluids::FluidKind::Lava) as u32,
            _ => return Err(format!("{kind}[{index}] unknown or unmodeled fluid {identifier}")),
        };
        let x = native_tick_int(entry, "x", kind, index)?;
        let y = native_tick_int(entry, "y", kind, index)?;
        let z = native_tick_int(entry, "z", kind, index)?;
        validate_native_chunk_pos(x, z, chunk_x, chunk_z, kind, index)?;
        let delay = native_tick_int(entry, "t", kind, index)?;
        let priority = native_tick_priority(native_tick_int(entry, "p", kind, index)?);
        out.push(SavedFluidTick {
            fluid_id,
            pos: (x, y, z),
            trigger_tick: native_tick_due(last_update, delay, kind, index)?,
            priority,
            sub_tick_order: native_tick_order(index, tags.len(), kind)?,
        });
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScheduledTicksSavedData {
    pub game_ticks: u64,
    pub block_ticks: Vec<SavedBlockTick>,
    pub fluid_ticks: Vec<SavedFluidTick>,
    pub native_chunk_receipts: Vec<NativeChunkTickReceipt>,
}

impl Default for ScheduledTicksSavedData {
    fn default() -> Self {
        Self { game_ticks: 0, block_ticks: Vec::new(), fluid_ticks: Vec::new(), native_chunk_receipts: Vec::new() }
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
        let game_ticks = match root.get("GameTicks") {
            Some(Tag::Long(value)) if *value >= 0 => *value as u64,
            Some(Tag::Long(value)) => return Err(format!("scheduled-tick GameTicks is negative: {value}")),
            Some(_) => return Err("scheduled-tick GameTicks is not a long".into()),
            None => return Err("scheduled-tick sidecar has no GameTicks long".into()),
        };
        let block_ticks = parse_block_ticks(root.get_list("block_ticks"), game_ticks)?;
        let fluid_ticks = parse_fluid_ticks(root.get_list("fluid_ticks"), game_ticks)?;
        let native_chunk_receipts = parse_native_chunk_receipts(root.get("NativeChunkTickReceipts"))?;
        Ok(Some(Self { game_ticks, block_ticks, fluid_ticks, native_chunk_receipts }))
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
        if !self.native_chunk_receipts.is_empty() {
            root.put_list("NativeChunkTickReceipts", self.native_chunk_receipts.iter().map(|receipt| {
                let mut entry = Compound::new();
                entry.put_int("x", receipt.chunk_x);
                entry.put_int("z", receipt.chunk_z);
                entry.put_long("LastUpdate", receipt.last_update);
                if let Some(ticks) = &receipt.block_ticks { entry.put_list("block_ticks", ticks.clone()); }
                if let Some(ticks) = &receipt.fluid_ticks { entry.put_list("fluid_ticks", ticks.clone()); }
                Tag::Compound(entry)
            }).collect());
        }
        let raw = nbt::to_bytes(&root, "");
        if raw.len() as u64 > MAX_UNCOMPRESSED {
            return Err(format!("scheduled-tick sidecar exceeds uncompressed limit {MAX_UNCOMPRESSED}"));
        }
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&raw).map_err(|error| format!("compress scheduled ticks: {error}"))?;
        let bytes = encoder.finish().map_err(|error| format!("finish scheduled ticks: {error}"))?;
        if bytes.len() as u64 > MAX_COMPRESSED {
            return Err(format!("scheduled-tick sidecar exceeds compressed limit {MAX_COMPRESSED}"));
        }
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
        if typed {
            let id = block_id as u32;
            let name = crate::worldgen::block_name(id);
            if crate::worldgen::block_id(&name) != Some(id) {
                return Err(format!("typed block tick has unregistered block ID {block_id}"));
            }
        }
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
        if fluid_id != crate::fluid_dynamics::fluid_id(crate::fluids::FluidKind::Water) as i32
            && fluid_id != crate::fluid_dynamics::fluid_id(crate::fluids::FluidKind::Lava) as i32 {
            return Err(format!("fluid tick has unsupported fluid ID {fluid_id}"));
        }
        let delay = entry.get_int("t").ok_or("fluid tick has no delay")?;
        // Native `SavedTick` persists the priority (`p`); sidecars written before
        // this field existed default to NORMAL.
        let priority = entry.get_int("p").unwrap_or(0) as i8;
        out.push(SavedFluidTick {
            fluid_id: fluid_id as u32,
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

fn parse_native_chunk_receipts(raw: Option<&Tag>) -> Result<Vec<NativeChunkTickReceipt>, String> {
    let Some(raw) = raw else { return Ok(Vec::new()); };
    let Tag::List(entries) = raw else { return Err("NativeChunkTickReceipts is not a list".into()); };
    entries.iter().enumerate().map(|(index, tag)| {
        let Tag::Compound(entry) = tag else {
            return Err(format!("NativeChunkTickReceipts[{index}] is not a compound"));
        };
        let optional_list = |key: &str| -> Result<Option<Vec<Tag>>, String> {
            match entry.get(key) {
                None => Ok(None),
                Some(Tag::List(list)) => Ok(Some(list.clone())),
                Some(_) => Err(format!("NativeChunkTickReceipts[{index}].{key} is not a list")),
            }
        };
        Ok(NativeChunkTickReceipt {
            chunk_x: entry.get_int("x").ok_or_else(|| format!("NativeChunkTickReceipts[{index}] has no int x"))?,
            chunk_z: entry.get_int("z").ok_or_else(|| format!("NativeChunkTickReceipts[{index}] has no int z"))?,
            last_update: entry.get_long("LastUpdate").ok_or_else(|| format!("NativeChunkTickReceipts[{index}] has no long LastUpdate"))?,
            block_ticks: optional_list("block_ticks")?,
            fluid_ticks: optional_list("fluid_ticks")?,
        })
    }).collect()
}

/// Weather levels are runtime-only in Native; this helper documents why the
/// sidecar stores timers but not smoothed levels.
#[allow(dead_code)]
fn weather_levels_are_runtime_only(_weather: &Weather) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn native_tick(id: Tag, x: Tag, y: Tag, z: Tag, delay: Tag, priority: Tag) -> Tag {
        let mut entry = Compound::new();
        entry.put("i", id);
        entry.put("x", x);
        entry.put("y", y);
        entry.put("z", z);
        entry.put("t", delay);
        entry.put("p", priority);
        Tag::Compound(entry)
    }

    fn named_tick(name: &str, x: i32, y: i32, z: i32, delay: i32, priority: i32) -> Tag {
        native_tick(Tag::String(name.to_owned()), Tag::Int(x), Tag::Int(y), Tag::Int(z), Tag::Int(delay), Tag::Int(priority))
    }

    #[test]
    fn native_decoder_preserves_same_position_types_duplicates_and_native_load_order() {
        let tags = vec![
            named_tick("minecraft:stone", -17, 64, -1, 5, -99),
            named_tick("minecraft:oak_log", -17, 64, -1, 5, 0),
            named_tick("minecraft:stone", -17, 64, -1, 8, 99),
        ];
        let batch = decode_native_chunk_ticks(-2, -1, 100, Some(&tags), None).unwrap();
        let stone = crate::worldgen::block_id("stone").unwrap();
        let oak = crate::worldgen::block_id("oak_log").unwrap();
        assert_eq!(batch.block_ticks.iter().map(|tick| tick.block_id).collect::<Vec<_>>(), vec![stone, oak, stone]);
        assert_eq!(batch.block_ticks.iter().map(|tick| tick.pos).collect::<Vec<_>>(), vec![(-17, 64, -1); 3]);
        assert_eq!(batch.block_ticks.iter().map(|tick| tick.trigger_tick).collect::<Vec<_>>(), vec![105, 105, 108]);
        assert_eq!(batch.block_ticks.iter().map(|tick| tick.priority).collect::<Vec<_>>(), vec![-3, 0, 3]);
        assert_eq!(batch.block_ticks.iter().map(|tick| tick.sub_tick_order).collect::<Vec<_>>(), vec![-3, -2, -1]);
        assert!(batch.block_ticks.iter().all(|tick| tick.typed));
    }

    #[test]
    fn native_decoder_handles_negative_delay_and_negative_chunk_boundaries() {
        let tags = vec![named_tick("minecraft:water", -16, -64, -1, -2, 3)];
        let batch = decode_native_chunk_ticks(-1, -1, 10, None, Some(&tags)).unwrap();
        assert_eq!(batch.fluid_ticks[0].fluid_id, crate::fluid_dynamics::fluid_id(crate::fluids::FluidKind::Water) as u32);
        assert_eq!(batch.fluid_ticks[0].trigger_tick, 8);
        assert_eq!(batch.fluid_ticks[0].priority, 3);
        assert_eq!(batch.fluid_ticks[0].sub_tick_order, -1);
        assert!(decode_native_chunk_ticks(-2, -1, 10, None, Some(&tags)).is_err(), "-16 belongs to chunk -1, not -2");
        assert!(decode_native_chunk_ticks(-2, -1, 10,
            Some(&[named_tick("minecraft:stone", -17, 0, -1, 0, 0)]), None).is_ok());
    }

    #[test]
    fn native_decoder_rejects_malformed_unknown_and_misplaced_records() {
        let malformed = [
            Tag::Int(1),
            native_tick(Tag::Int(1), Tag::Int(0), Tag::Int(0), Tag::Int(0), Tag::Int(0), Tag::Int(0)),
            native_tick(Tag::String("minecraft:stone".into()), Tag::Long(0), Tag::Int(0), Tag::Int(0), Tag::Int(0), Tag::Int(0)),
            native_tick(Tag::String("minecraft:Stone".into()), Tag::Int(0), Tag::Int(0), Tag::Int(0), Tag::Int(0), Tag::Int(0)),
            native_tick(Tag::String("minecraft:not_a_real_block".into()), Tag::Int(0), Tag::Int(0), Tag::Int(0), Tag::Int(0), Tag::Int(0)),
            named_tick("mod:stone", 0, 0, 0, 0, 0),
            named_tick("minecraft:stone", 16, 0, 0, 0, 0),
            native_tick(Tag::String("minecraft:stone".into()), Tag::Int(0), Tag::Int(0), Tag::Int(0), Tag::Int(0), Tag::String("normal".into())),
        ];
        for entry in malformed {
            assert!(decode_native_chunk_ticks(0, 0, 10, Some(&[entry]), None).is_err());
        }
        assert!(decode_native_chunk_ticks(0, 0, 10, None,
            Some(&[named_tick("minecraft:steam", 0, 0, 0, 0, 0)])).is_err());
    }

    #[test]
    fn native_decoder_fails_closed_for_unrepresentable_due_times() {
        let positive_overflow = named_tick("minecraft:stone", 0, 0, 0, 1, 0);
        assert!(decode_native_chunk_ticks(0, 0, i64::MAX, Some(&[positive_overflow]), None).is_err());
        let negative_due = named_tick("minecraft:stone", 0, 0, 0, -1, 0);
        assert!(decode_native_chunk_ticks(0, 0, 0, Some(&[negative_due]), None).is_err());
        let negative_last_update = named_tick("minecraft:stone", 0, 0, 0, 5, 0);
        assert!(decode_native_chunk_ticks(0, 0, -6, Some(&[negative_last_update]), None).is_err());
    }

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
            native_chunk_receipts: vec![NativeChunkTickReceipt {
                chunk_x: -1,
                chunk_z: 2,
                last_update: 901,
                block_ticks: Some(vec![Tag::Compound({
                    let mut entry = Compound::new();
                    entry.put_string("i", "minecraft:cactus");
                    entry.put_int("x", -1);
                    entry.put_int("y", 64);
                    entry.put_int("z", 32);
                    entry.put_int("t", 4);
                    entry.put_int("p", 0);
                    entry
                })]),
                fluid_ticks: None,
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

    #[test]
    fn unknown_saved_tick_ids_fail_world_load_without_rewriting_sidecar() {
        let registered_stone=crate::worldgen::block_id("stone").unwrap();
        let valid_block=parse_block_ticks(Some(&vec![{
            let mut entry=Compound::new();
            entry.put_int("i",registered_stone as i32);entry.put_byte("Typed",1);
            entry.put_int("x",1);entry.put_int("y",64);entry.put_int("z",1);
            entry.put_int("t",1);entry.put_int("p",0);Tag::Compound(entry)
        }]),0).unwrap();
        assert_eq!(valid_block[0].block_id,registered_stone,
            "registered ordinary block tick IDs remain loadable");

        let cases=[("negative-fluid",None,Some(-1)),("unknown-fluid",None,Some(3)),
            ("unregistered-block",Some(i32::MAX),None)];
        for (case,block_id,fluid_id) in cases {
            let dir=std::env::temp_dir().join(format!(
                "re_minecraft_invalid_saved_tick_{}_{}_{}",case,std::process::id(),
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
            ));
            let path=ScheduledTicksSavedData::sidecar_path(&dir);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let mut root=Compound::new();
            root.put_int("DataVersion",NATIVE_DATA_VERSION);
            root.put_long("GameTicks",0);
            if let Some(id)=block_id {
                let mut entry=Compound::new();
                entry.put_int("i",id);entry.put_byte("Typed",1);
                entry.put_int("x",1);entry.put_int("y",64);entry.put_int("z",1);
                entry.put_int("t",1);entry.put_int("p",0);
                root.put_list("block_ticks",vec![Tag::Compound(entry)]);
            }
            if let Some(id)=fluid_id {
                let mut entry=Compound::new();
                entry.put_int("i",id);entry.put_int("x",1);entry.put_int("y",64);entry.put_int("z",1);
                entry.put_int("t",1);entry.put_int("p",0);
                root.put_list("fluid_ticks",vec![Tag::Compound(entry)]);
            }
            let raw=nbt::to_bytes(&root,"");
            let mut encoder=GzEncoder::new(Vec::new(),Compression::default());
            encoder.write_all(&raw).unwrap();
            std::fs::write(&path,encoder.finish().unwrap()).unwrap();
            let original=std::fs::read(&path).unwrap();

            assert!(ScheduledTicksSavedData::read(&path).is_err(),"{case} must not decode into lossy runtime ticks");
            let load=crate::block_interaction::BlockWorld::try_with_storage_context(
                1,&dir,std::sync::Arc::new(component_core::registry_context::RegistryContext::default()));
            assert!(load.is_err(),"{case} must refuse world load before save can replace the sidecar");
            assert_eq!(std::fs::read(&path).unwrap(),original,"{case} sidecar bytes remain unchanged after rejected load");
            let _=std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn invalid_game_ticks_type_or_value_fails_world_load_without_rewrite() {
        let cases=[("missing",None),("wrong-type",Some(Tag::Int(1))),
            ("negative",Some(Tag::Long(-1)))];
        for (case,game_ticks) in cases {
            let dir=std::env::temp_dir().join(format!(
                "re_minecraft_invalid_game_ticks_{}_{}_{}",case,std::process::id(),
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
            ));
            let path=ScheduledTicksSavedData::sidecar_path(&dir);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let mut root=Compound::new();
            root.put_int("DataVersion",NATIVE_DATA_VERSION);
            if let Some(value)=game_ticks { root.put("GameTicks",value); }
            let raw=nbt::to_bytes(&root,"");
            let mut encoder=GzEncoder::new(Vec::new(),Compression::default());
            encoder.write_all(&raw).unwrap();
            std::fs::write(&path,encoder.finish().unwrap()).unwrap();
            let original=std::fs::read(&path).unwrap();
            assert!(ScheduledTicksSavedData::read(&path).is_err(),"{case} GameTicks must fail closed");
            assert!(crate::block_interaction::BlockWorld::try_with_storage_context(
                1,&dir,std::sync::Arc::new(component_core::registry_context::RegistryContext::default())).is_err(),
                "{case} GameTicks must prevent world load/save");
            assert_eq!(std::fs::read(&path).unwrap(),original,"{case} sidecar bytes must remain unchanged");
            let _=std::fs::remove_dir_all(dir);
        }
    }
}
