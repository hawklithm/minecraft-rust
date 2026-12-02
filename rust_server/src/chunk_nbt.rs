//! Chunk NBT layout (L3-301 part 3), replicated from `SerializableChunkData`,
//! `SectionStorage`, `PalettedContainer`, `DataLayer` (decompiled
//! server-26.3.jar).
//!
//! Evidence (work/FINDINGS_LEDGER.md E22):
//!  - **Full LevelChunk compound** (SerializableChunkData.parse L262-342):
//!    `Status` (string, registry name), `xPos`/`zPos` (int), `LastUpdate` /
//!    `InhabitedTime` (long), `UpgradeData`?, `isLightOn` (byte, default false),
//!    `blending_data`?, `below_zero_retrogen`?, `Heightmaps` (compound of
//!    LongArrays keyed by Heightmap.Types serialization name), `block_ticks` /
//!    `fluid_ticks` (lists of SavedTick), `PostProcessing` (list of short
//!    lists), `Entities` / `block_entities` (lists of compounds),
//!    `structures` (compound), `sections` (list of section compounds).
//!    26.3 dropped the old LevelChunkTicks/LevelChunkData/LevelEntities wrapper
//!    — the chunk compound IS the file content (IOWorker.store passes it
//!    straight through; DataVersion is added on top).
//!  - **ProtoChunk form** (SectionStorage.toDynamic L254):
//!    { "sections": { "<y>": section }, "DataVersion": int } — used for
//!    incomplete chunks.
//!  - **Section compound**: `Y` (byte), `block_states` (palette compound),
//!    `biomes` (palette compound), `BlockLight` / `SkyLight` (byte[2048],
//!    may be absent).
//!  - **Palette format CHANGED in 26.3**: `{ "palette": [entries], "data":
//!    long[] }` — tag names "palette"/"data" (StructureTemplate.PALETTE_TAG =
//!    "palette"), NO "Values"/"Count" fields, and "data" is a *long* stream
//!    (Codec.LONG_STREAM.lenientOptionalFieldOf("data")). Bits-per-entry is
//!    NOT stored: it is recomputed from the palette size
//!    (strategy.getConfigurationForPaletteSize, PalettedContainer.unpack
//!    L194-240): 1 value→0 bits (ZeroBitStorage), 2→1, 4→2, 8→3, 16→4
//!    (linear), 32→5, 64→6, 128→7, 256→8 (hashmap).
//!  - Block-state container: 4096 entries (bitsPerAxis=4); biome container:
//!    64 entries (bitsPerAxis=2) — Strategy.java L36-70.
//!  - **DataLayer** (DataLayer.java): exactly 2048 bytes, 4096 nibbles,
//!    index = (y<<8)|(z<<4)|x, even index → high nibble, odd → low nibble.
//!  - DataVersion int == world version; for 26.3 the bundle reports 5023
//!    (work/FINDINGS_LEDGER.md key facts).

use crate::nbt;
use crate::nbt::Tag;
use crate::nbt::Compound;

/// SharedConstants.DATA_VERSION_TAG (SharedConstants.java L47).
pub const DATA_VERSION_TAG: &str = "DataVersion";
/// 26.3 world version (bundle-reported).
pub const DATA_VERSION_26_3: i32 = 5023;

/// DataLayer.SIZE / LAYER_SIZE / NIBBLE_SIZE (DataLayer.java L11-13).
pub const DATA_LAYER_SIZE: usize = 2048;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataLayer {
    pub data: Vec<i8>,
}

impl DataLayer {
    pub fn empty() -> Self {
        DataLayer { data: vec![0; DATA_LAYER_SIZE] }
    }

    pub fn with_bytes(data: Vec<i8>) -> Result<Self, String> {
        if data.len() != DATA_LAYER_SIZE {
            return Err(format!("DataLayer should be 2048 bytes not: {}", data.len()));
        }
        Ok(DataLayer { data })
    }

    #[inline]
    fn index(x: u8, y: u8, z: u8) -> usize {
        ((y as usize) << 8) | ((z as usize) << 4) | x as usize
    }

    pub fn get(&self, x: u8, y: u8, z: u8) -> u8 {
        let i = Self::index(x, y, z);
        let pos = i >> 1;
        let nibble = (i & 1) as u32;
        ((self.data[pos] as u8) >> (4 * nibble)) & 15
    }

    pub fn set(&mut self, x: u8, y: u8, z: u8, v: u8) {
        let i = Self::index(x, y, z);
        let pos = i >> 1;
        let mask = 0x0Fu8 << (4 * (i & 1) as u32);
        self.data[pos] = (self.data[pos] & !mask as i8) | (((v & 15) << (4 * (i & 1) as u32)) as i8);
    }
}

/// Legacy/general bit-width table (palette size → bits). Kept for the
/// original L3-301 round-trip tests; 26.3 vanilla uses **per-container**
/// strategies (see `block_state_palette_bits` / `biome_palette_bits`).
pub fn palette_bits(palette_size: usize) -> u32 {
    match palette_size {
        0 | 1 => 0,
        2 => 1,
        4 => 2,
        8 => 3,
        16 => 4,
        32 => 5,
        64 => 6,
        128 => 7,
        _ => 8, // 256+ → 8-bit hashmap config
    }
}

/// `Strategy.createForBlockStates` (Strategy.java L39-58): 0/1 entries →
/// ZERO_BITS; 2..=16 → FOUR_BITS_LINEAR; 17..=32 → 5; 33..=64 → 6;
/// 65..=128 → 7; 129..=256 → 8; above that the global palette bits.
/// `globalPaletteBitsInMemory = ceillog2(1286) = 11` (blocks_data.rs).
pub fn block_state_palette_bits(palette_size: usize) -> u32 {
    match palette_size {
        0 | 1 => 0,
        2..=16 => 4,
        17..=32 => 5,
        33..=64 => 6,
        65..=128 => 7,
        129..=256 => 8,
        _ => 11,
    }
}

/// `Strategy.createForBiomes` (Strategy.java L62-77): 0/1 → 0, 2 → 1,
/// 3..=4 → 2, 5..=8 → 3, otherwise global (small biome registry).
pub fn biome_palette_bits(palette_size: usize) -> u32 {
    match palette_size {
        0 | 1 => 0,
        2 => 1,
        3..=4 => 2,
        5..=8 => 3,
        _ => 4,
    }
}

/// `SimpleBitStorage` 26.3 layout (SimpleBitStorage.java L67-79, L100-127):
/// each long holds `valuesPerLong = 64 / bits` values (integer division);
/// a value NEVER straddles a long boundary, and the tail bits of each long
/// are unused. Long count = ceil(entry_count / valuesPerLong).
pub fn bit_storage_long_count(bits: u32, entry_count: usize) -> usize {
    if bits == 0 {
        return 0;
    }
    let values_per_long = (64 / bits) as usize;
    (entry_count + values_per_long - 1) / values_per_long
}

/// BitStorage → long[] (cell layout, NOT a continuous bit stream).
pub fn pack_values_to_longs(values: &[u32], bits: u32) -> Vec<i64> {
    if bits == 0 {
        return Vec::new();
    }
    let values_per_long = (64 / bits) as usize;
    let mut data = vec![0i64; bit_storage_long_count(bits, values.len())];
    let mask = (1i64 << bits) - 1;
    for (i, v) in values.iter().enumerate() {
        let cell = i / values_per_long;
        let off = ((i - cell * values_per_long) * bits as usize) as u32;
        data[cell] |= ((*v as i64) & mask) << off;
    }
    data
}

/// long[] → BitStorage values (cell layout).
pub fn unpack_values_from_longs(data: &[i64], bits: u32, entry_count: usize) -> Vec<u32> {
    if bits == 0 {
        return vec![0; entry_count];
    }
    let values_per_long = (64 / bits) as usize;
    let mask = (1i64 << bits) - 1;
    (0..entry_count)
        .map(|i| {
            let cell = i / values_per_long;
            let off = ((i - cell * values_per_long) * bits as usize) as u32;
            ((data.get(cell).copied().unwrap_or(0) >> off) & mask) as u32
        })
        .collect()
}

pub const BLOCK_STATE_ENTRY_COUNT: usize = 4096;
pub const BIOME_ENTRY_COUNT: usize = 64;

#[derive(Debug, Clone)]
pub struct PaletteData {
    /// Palette entries (block-state identifiers / biome names).
    pub entries: Vec<String>,
    /// Per-slot value = palette index.
    pub values: Vec<u32>,
}

impl PaletteData {
    pub fn all_default(entry: &str) -> (Self, usize) {
        let count = match entry { "biomes" => BIOME_ENTRY_COUNT, _ => BLOCK_STATE_ENTRY_COUNT };
        (
            PaletteData { entries: vec![entry.to_string()], values: vec![0; count] },
            count,
        )
    }
}

/// PalettedContainer.pack (L239-259): {palette: [entries], data?: long[]}.
/// bits == 0 → no data tag (ZeroBitStorage). `is_biome` selects the vanilla
/// 26.3 container strategy (blocks ≥4 bits, biomes 0..3 bits).
pub fn palette_to_nbt_typed(p: &PaletteData, is_biome: bool) -> Compound {
    let bits = if is_biome {
        biome_palette_bits(p.entries.len())
    } else {
        block_state_palette_bits(p.entries.len())
    };
    palette_to_nbt_with_bits(p, bits)
}

fn palette_to_nbt_with_bits(p: &PaletteData, bits: u32) -> Compound {
    let mut c = Compound::new();
    let mut list = Vec::with_capacity(p.entries.len());
    for e in &p.entries {
        list.push(Tag::String(e.clone()));
    }
    c.put("palette", Tag::List(list));
    if bits > 0 {
        c.put("data", Tag::LongArray(pack_values_to_longs(&p.values, bits)));
    }
    c
}

/// Legacy wrapper (palette_bits table) — kept for the L3-301 tests.
pub fn palette_to_nbt(p: &PaletteData) -> Compound {
    palette_to_nbt_with_bits(p, palette_bits(p.entries.len()))
}

/// PalettedContainer.unpack (L194-208): recompute bits from palette size;
/// bits 0 → all values default (index 0); else read the long[] storage.
/// `entry_count` is the strategy container size (4096 blocks / 64 biomes).
pub fn palette_from_nbt_typed(c: &Compound, entry_count: usize, is_biome: bool) -> Result<PaletteData, String> {
    let bits_fn: fn(usize) -> u32 = if is_biome { biome_palette_bits } else { block_state_palette_bits };
    palette_from_nbt_with_bits(c, entry_count, bits_fn)
}

/// Strict Native palette decoding. Unlike the legacy compatibility reader,
/// this rejects discarded non-string entries and cell indices outside the
/// palette instead of mapping them to a fallback block or biome.
pub fn palette_from_nbt_typed_native(
    c: &Compound,
    entry_count: usize,
    is_biome: bool,
) -> Result<PaletteData, String> {
    let palette = match c.get("palette") {
        Some(Tag::List(entries)) if !entries.is_empty() => entries,
        Some(Tag::List(_)) => return Err("Native palette list is empty".into()),
        _ => return Err("missing Native palette list".into()),
    };
    if palette.len() > entry_count {
        return Err(format!("Native palette has {} entries; maximum is {entry_count}", palette.len()));
    }
    let entries = palette.iter().enumerate().map(|(index, tag)| match tag {
        Tag::String(value) => Ok(value.clone()),
        _ => Err(format!("Native palette entry {index} is not a string")),
    }).collect::<Result<Vec<_>, _>>()?;
    let bits = if is_biome { biome_palette_bits(entries.len()) } else { block_state_palette_bits(entries.len()) };
    let values = if bits == 0 {
        vec![0; entry_count]
    } else {
        let data = match c.get("data") {
            Some(Tag::LongArray(data)) => data,
            _ => return Err("missing Native values for non-zero palette storage".into()),
        };
        let expected = bit_storage_long_count(bits, entry_count);
        if data.len() != expected {
            return Err(format!("Native palette data has {} longs; expected {expected}", data.len()));
        }
        unpack_values_from_longs(data, bits, entry_count)
    };
    if let Some((cell, index)) = values.iter().enumerate().find(|(_, index)| **index as usize >= entries.len()) {
        return Err(format!("Native palette cell {cell} has index {index} outside {} entries", entries.len()));
    }
    Ok(PaletteData { entries, values })
}

fn palette_from_nbt_with_bits(c: &Compound, entry_count: usize, bits_fn: fn(usize) -> u32) -> Result<PaletteData, String> {
    let entries: Vec<String> = match c.get("palette") {
        Some(Tag::List(l)) => l.iter().filter_map(|t| if let Tag::String(s) = t { Some(s.clone()) } else { None }).collect(),
        _ => return Err("missing palette list".to_string()),
    };
    let bits = bits_fn(entries.len());
    if bits == 0 {
        return Ok(PaletteData { entries, values: vec![0; entry_count] });
    }
    let data = match c.get("data") {
        Some(Tag::LongArray(d)) => d.clone(),
        _ => return Err("missing values for non-zero storage".to_string()),
    };
    Ok(PaletteData { entries, values: unpack_values_from_longs(&data, bits, entry_count) })
}

/// Legacy wrapper (palette_bits table) — kept for the L3-301 tests.
pub fn palette_from_nbt(c: &Compound, entry_count: usize) -> Result<PaletteData, String> {
    palette_from_nbt_with_bits(c, entry_count, palette_bits)
}

/// Section compound using the vanilla 26.3 per-container strategies.
pub fn section_to_nbt_typed(y: i8, blocks: &PaletteData, biomes: &PaletteData, block_light: &DataLayer, sky_light: &DataLayer) -> Compound {
    let mut c = Compound::new();
    c.put_byte("Y", y);
    c.put("block_states", Tag::Compound(palette_to_nbt_typed(blocks, false)));
    c.put("biomes", Tag::Compound(palette_to_nbt_typed(biomes, true)));
    c.put_byte_array("BlockLight", block_light.data.clone());
    c.put_byte_array("SkyLight", sky_light.data.clone());
    c
}

/// Inverse of `section_to_nbt_typed`.
pub fn section_from_nbt_typed(c: &Compound) -> Result<(i8, PaletteData, PaletteData, DataLayer, DataLayer), String> {
    let y = match c.get("Y") { Some(Tag::Byte(b)) => *b, _ => 0 };
    let blocks = match c.get("block_states") {
        Some(Tag::Compound(cc)) => palette_from_nbt_typed(cc, BLOCK_STATE_ENTRY_COUNT, false)?,
        _ => return Err("missing block_states".to_string()),
    };
    let biomes = match c.get("biomes") {
        Some(Tag::Compound(cc)) => palette_from_nbt_typed(cc, BIOME_ENTRY_COUNT, true)?,
        _ => return Err("missing biomes".to_string()),
    };
    let block_light = match c.get("BlockLight") {
        Some(Tag::ByteArray(b)) => DataLayer::with_bytes(b.clone())?,
        _ => DataLayer::empty(),
    };
    let sky_light = match c.get("SkyLight") {
        Some(Tag::ByteArray(b)) => DataLayer::with_bytes(b.clone())?,
        _ => DataLayer::empty(),
    };
    Ok((y, blocks, biomes, block_light, sky_light))
}

pub fn section_from_nbt_typed_native(
    c: &Compound,
) -> Result<(i8, PaletteData, PaletteData, DataLayer, DataLayer), String> {
    let y = match c.get("Y") {
        Some(Tag::Byte(y)) => *y,
        _ => return Err("Native chunk section has no byte Y".into()),
    };
    let blocks = match c.get("block_states") {
        Some(Tag::Compound(compound)) => palette_from_nbt_typed_native(compound, BLOCK_STATE_ENTRY_COUNT, false)?,
        _ => return Err("Native chunk section is missing block_states".into()),
    };
    let biomes = match c.get("biomes") {
        Some(Tag::Compound(compound)) => palette_from_nbt_typed_native(compound, BIOME_ENTRY_COUNT, true)?,
        _ => return Err("Native chunk section is missing biomes".into()),
    };
    let block_light = match c.get("BlockLight") {
        Some(Tag::ByteArray(data)) => DataLayer::with_bytes(data.clone())?,
        Some(_) => return Err("Native BlockLight is not a byte array".into()),
        None => DataLayer::empty(),
    };
    let sky_light = match c.get("SkyLight") {
        Some(Tag::ByteArray(data)) => DataLayer::with_bytes(data.clone())?,
        Some(_) => return Err("Native SkyLight is not a byte array".into()),
        None => DataLayer::empty(),
    };
    Ok((y, blocks, biomes, block_light, sky_light))
}

/// Section compound (SerializableChunkData L330-339).
pub fn section_to_nbt(y: i8, blocks: &PaletteData, biomes: &PaletteData, block_light: &DataLayer, sky_light: &DataLayer) -> Compound {
    let mut c = Compound::new();
    c.put_byte("Y", y);
    c.put("block_states", Tag::Compound(palette_to_nbt(blocks)));
    c.put("biomes", Tag::Compound(palette_to_nbt(biomes)));
    c.put_byte_array("BlockLight", block_light.data.clone());
    c.put_byte_array("SkyLight", sky_light.data.clone());
    c
}

pub fn section_from_nbt(c: &Compound) -> Result<(i8, PaletteData, PaletteData, DataLayer, DataLayer), String> {
    let y = match c.get("Y") {
        Some(Tag::Byte(b)) => *b,
        _ => 0,
    };
    let blocks = match c.get("block_states") {
        Some(Tag::Compound(cc)) => palette_from_nbt(cc, BLOCK_STATE_ENTRY_COUNT)?,
        _ => return Err("missing block_states".to_string()),
    };
    let biomes = match c.get("biomes") {
        Some(Tag::Compound(cc)) => palette_from_nbt(cc, BIOME_ENTRY_COUNT)?,
        _ => return Err("missing biomes".to_string()),
    };
    let block_light = match c.get("BlockLight") {
        Some(Tag::ByteArray(b)) => DataLayer::with_bytes(b.clone())?,
        _ => DataLayer::empty(),
    };
    let sky_light = match c.get("SkyLight") {
        Some(Tag::ByteArray(b)) => DataLayer::with_bytes(b.clone())?,
        _ => DataLayer::empty(),
    };
    Ok((y, blocks, biomes, block_light, sky_light))
}

/// Full LevelChunk compound (parse() tag set, L262-341).
pub fn full_chunk_to_nbt(
    x: i32,
    z: i32,
    status: &str,
    last_update: i64,
    inhabited_time: i64,
    sections: &[(i8, Compound)],
    heightmaps: &[(String, Vec<i64>)],
) -> Compound {
    full_chunk_to_nbt_with_post_processing(x,z,status,last_update,inhabited_time,sections,heightmaps,&[])
}

/// Full chunk writer that preserves Native ProtoChunk post-processing markers.
pub fn full_chunk_to_nbt_with_post_processing(
    x: i32,
    z: i32,
    status: &str,
    last_update: i64,
    inhabited_time: i64,
    sections: &[(i8, Compound)],
    heightmaps: &[(String, Vec<i64>)],
    post_processing: &[(i32, i32, i32)],
) -> Compound {
    full_chunk_to_nbt_with_native_tick_lists(
        x, z, status, last_update, inhabited_time, sections, heightmaps,
        Some(&[]), Some(&[]), post_processing,
    )
}

/// Full chunk writer preserving opaque Native tick lists and post-processing.
/// Tick records stay in chunk NBT and are not imported into the project runtime
/// queues, whose independently owned work is stored in its sidecar.
pub fn full_chunk_to_nbt_with_native_tick_lists(
    x: i32,
    z: i32,
    status: &str,
    last_update: i64,
    inhabited_time: i64,
    sections: &[(i8, Compound)],
    heightmaps: &[(String, Vec<i64>)],
    block_ticks: Option<&[Tag]>,
    fluid_ticks: Option<&[Tag]>,
    post_processing: &[(i32, i32, i32)],
) -> Compound {
    full_chunk_to_nbt_with_native_tick_lists_and_bounds(
        x, z, status, last_update, inhabited_time, sections, heightmaps,
        block_ticks, fluid_ticks, post_processing,
        crate::worldgen::MIN_Y, crate::worldgen::SECTION_COUNT,
    ).expect("PostProcessing marker outside Overworld chunk bounds")
}

/// Profile-aware writer. `min_y` and `section_count` describe the dimension's
/// actual section range (for example Nether 0..256 is 16 sections).
pub fn full_chunk_to_nbt_with_native_tick_lists_and_bounds(
    x: i32,
    z: i32,
    status: &str,
    last_update: i64,
    inhabited_time: i64,
    sections: &[(i8, Compound)],
    heightmaps: &[(String, Vec<i64>)],
    block_ticks: Option<&[Tag]>,
    fluid_ticks: Option<&[Tag]>,
    post_processing: &[(i32, i32, i32)],
    min_y: i32,
    section_count: usize,
) -> Result<Compound, String> {
    if section_count == 0 || min_y.rem_euclid(16) != 0 {
        return Err("invalid chunk vertical bounds".into());
    }
    let max_y = min_y.checked_add((section_count as i32).checked_mul(16).ok_or("chunk height overflow")?)
        .ok_or("chunk height overflow")?;
    let mut c = Compound::new();
    c.put_string("Status", &status);
    c.put_int("xPos", x);
    c.put_int("zPos", z);
    c.put_long("LastUpdate", last_update);
    c.put_long("InhabitedTime", inhabited_time);
    c.put_bool("isLightOn", false);
    let mut hm = Compound::new();
    for (k, v) in heightmaps {
        hm.put(k, Tag::LongArray(v.clone()));
    }
    c.put("Heightmaps", Tag::Compound(hm));
    let mut secs = Vec::new();
    for (_, sc) in sections {
        secs.push(Tag::Compound(sc.clone()));
    }
    c.put("sections", Tag::List(secs));
    if let Some(ticks) = block_ticks { c.put("block_ticks", Tag::List(ticks.to_vec())); }
    if let Some(ticks) = fluid_ticks { c.put("fluid_ticks", Tag::List(ticks.to_vec())); }
    let mut pending:Vec<Vec<Tag>>=vec![Vec::new();section_count];
    for &(bx,by,bz) in post_processing {
        if !(min_y..max_y).contains(&by) {
            return Err(format!("PostProcessing marker Y={by} is outside chunk bounds {min_y}..{max_y}"));
        }
        let section=((by-min_y)>>4) as usize;
        let packed=((bx&15) as u16)|((((by&15) as u16)<<4))|((((bz&15) as u16)<<8));
        pending[section].push(Tag::Short(packed as i16));
    }
    // Native SerializableChunkData writes one list per section even when all
    // buckets are empty. The reader remains tolerant of shortened inputs.
    let post_processing=pending.into_iter().map(Tag::List).collect();
    c.put("PostProcessing", Tag::List(post_processing));
    c.put("Entities", Tag::List(Vec::new()));
    c.put("block_entities", Tag::List(Vec::new()));
    c.put("structures", Tag::Compound(Compound::new()));
    c.put_int(DATA_VERSION_TAG, DATA_VERSION_26_3);
    Ok(c)
}

/// Profile-aware writer that keeps the chunk's opaque Native structure data.
/// `None` uses the historical empty structures compound for generated chunks.
pub fn full_chunk_to_nbt_with_native_tick_lists_and_bounds_and_structures(
    x: i32,
    z: i32,
    status: &str,
    last_update: i64,
    inhabited_time: i64,
    sections: &[(i8, Compound)],
    heightmaps: &[(String, Vec<i64>)],
    block_ticks: Option<&[Tag]>,
    fluid_ticks: Option<&[Tag]>,
    post_processing: &[(i32, i32, i32)],
    min_y: i32,
    section_count: usize,
    structures: Option<&Compound>,
) -> Result<Compound, String> {
    let mut chunk = full_chunk_to_nbt_with_native_tick_lists_and_bounds(
        x, z, status, last_update, inhabited_time, sections, heightmaps,
        block_ticks, fluid_ticks, post_processing, min_y, section_count,
    )?;
    if let Some(structures) = structures {
        chunk.put("structures", Tag::Compound(structures.clone()));
    }
    Ok(chunk)
}

/// Full chunk read (parse() inverse).
pub struct ChunkNbt {
    pub x: i32,
    pub z: i32,
    pub status: String,
    pub last_update: i64,
    pub inhabited_time: i64,
    pub light_on: bool,
    pub sections: Vec<(i8, PaletteData, PaletteData, DataLayer, DataLayer)>,
    pub heightmaps: Vec<(String, Vec<i64>)>,
    pub data_version: Option<i32>,
    /// E82: `block_entities` list（每个 compound 含 id/x/y/z + `Items`）。
    pub block_entities: Vec<Compound>,
    /// Opaque Native saved ticks, retained without scheduling them in FluidRuntime.
    pub block_ticks: Option<Vec<Tag>>,
    pub fluid_ticks: Option<Vec<Tag>>,
    pub post_processing: Vec<(i32,i32,i32)>,
    /// Opaque chunk structure starts/references, retained for safe save-back.
    pub structures: Option<Compound>,
}

fn optional_tick_list(c: &Compound, name: &str) -> Result<Option<Vec<Tag>>, String> {
    match c.get(name) {
        None => Ok(None),
        Some(Tag::List(entries)) => Ok(Some(entries.clone())),
        Some(_) => Err(format!("{name} is not a list")),
    }
}

pub fn full_chunk_from_nbt(c: &Compound) -> Result<ChunkNbt, String> {
    full_chunk_from_nbt_with_bounds(c, crate::worldgen::MIN_Y, crate::worldgen::SECTION_COUNT)
}

/// Profile-aware chunk reader. The legacy reader above remains the Overworld
/// default for callers that do not have dimension context.
pub fn full_chunk_from_nbt_with_bounds(c: &Compound, min_y: i32, section_count: usize) -> Result<ChunkNbt, String> {
    full_chunk_from_nbt_with_bounds_mode(c, min_y, section_count, false)
}

/// Strict reader for Native dimension region files. Legacy `WorldStorage`
/// keeps the historical tolerant reader above.
pub fn full_chunk_from_nbt_native_with_bounds(
    c: &Compound,
    min_y: i32,
    section_count: usize,
) -> Result<ChunkNbt, String> {
    full_chunk_from_nbt_with_bounds_mode(c, min_y, section_count, true)
}

fn full_chunk_from_nbt_with_bounds_mode(
    c: &Compound,
    min_y: i32,
    section_count: usize,
    strict_native: bool,
) -> Result<ChunkNbt, String> {
    if section_count == 0 || min_y.rem_euclid(16) != 0 {
        return Err("invalid chunk vertical bounds".into());
    }
    let max_y = min_y.checked_add((section_count as i32).checked_mul(16).ok_or("chunk height overflow")?)
        .ok_or("chunk height overflow")?;
    let status = match c.get("Status") {
        Some(Tag::String(s)) if !s.is_empty() => s.clone(),
        _ => return Err("missing Status".to_string()),
    };
    if strict_native {
        // The Native path constructs a fresh compound from WorldChunk on
        // save, so root tags outside this explicitly retained set would be
        // dropped. Keep the list aligned with ChunkNbt/WorldChunk storage.
        const MODELED_ROOT_KEYS: &[&str] = &[
            "DataVersion", "Status", "xPos", "yPos", "zPos", "LastUpdate",
            "InhabitedTime", "isLightOn", "Heightmaps", "sections",
            "block_ticks", "fluid_ticks", "PostProcessing", "Entities", "entities",
            "block_entities", "structures",
        ];
        if c.raw_utf16_entries().next().is_some() {
            return Err("Native chunk has an unrecognized UTF-16 root field".into());
        }
        for key in c.keys() {
            if !MODELED_ROOT_KEYS.contains(&key.as_str()) {
                return Err(format!("unmodeled Native chunk root field {key}"));
            }
        }

        // This runtime materializes every loaded chunk as a full WorldChunk;
        // accepting proto statuses would silently promote incomplete chunks.
        if status != "full" && status != "minecraft:full" {
            return Err(format!("unsupported Native chunk Status {status}; expected full"));
        }

        // These root values are retained by WorldChunk. Missing numeric and
        // boolean hints use the same zero/false defaults as Native.
        match c.get("LastUpdate") {
            None | Some(Tag::Long(_)) => {} // Native reader defaults a missing value to zero.
            Some(_) => return Err("Native LastUpdate is not a long".into()),
        }
        match c.get("InhabitedTime") {
            None | Some(Tag::Long(_)) => {} // Retained and written back exactly.
            Some(_) => return Err("Native InhabitedTime is not a long".into()),
        }
        match c.get("isLightOn") {
            None | Some(Tag::Byte(_)) => {} // Retained as Native's boolean meaning.
            Some(_) => return Err("Native isLightOn is not a byte".into()),
        }
        match c.get("yPos") {
            None => {}
            Some(Tag::Int(y_pos)) if *y_pos == (min_y >> 4) => {}
            Some(Tag::Int(y_pos)) => return Err(format!(
                "Native yPos {y_pos} does not match profile minimum section {}", min_y >> 4
            )),
            Some(_) => return Err("Native yPos is not an integer".into()),
        }

        // Native 26.3 uses lowercase `entities` for proto-chunk entities;
        // this project writer historically emitted uppercase `Entities`.
        // Accept either spelling only when absent/empty, and validate both if
        // a file contains both tags.
        for key in ["Entities", "entities"] {
            match c.get(key) {
                None => {}
                Some(Tag::List(entities)) if entities.is_empty() => {}
                Some(Tag::List(_)) => return Err(format!(
                    "Native chunk {key} has entity data that cannot be preserved"
                )),
                Some(_) => return Err(format!("Native {key} is not a list")),
            }
        }

        match c.get("structures") {
            Some(Tag::Compound(_)) => {}
            Some(_) => return Err("Native structures is not a compound".into()),
            None => return Err("Native chunk is missing structures".into()),
        }
    }
    let get_i32 = |n: &str| match c.get(n) { Some(Tag::Int(i)) => *i, _ => 0 };
    let get_i64 = |n: &str| match c.get(n) { Some(Tag::Long(i)) => *i, _ => 0 };
    let (chunk_x, chunk_z) = if strict_native {
        let x = match c.get("xPos") { Some(Tag::Int(x)) => *x, _ => return Err("Native chunk has no integer xPos".into()) };
        let z = match c.get("zPos") { Some(Tag::Int(z)) => *z, _ => return Err("Native chunk has no integer zPos".into()) };
        (x, z)
    } else {
        (get_i32("xPos"), get_i32("zPos"))
    };
    let mut heightmaps = Vec::new();
    if strict_native {
        match c.get(DATA_VERSION_TAG) {
            Some(Tag::Int(version)) if *version == DATA_VERSION_26_3 => {}
            Some(Tag::Int(version)) => return Err(format!(
                "Native DataVersion {version} does not match pinned 26.3 version {DATA_VERSION_26_3}"
            )),
            _ => return Err(format!("Native chunk is missing integer {DATA_VERSION_TAG}")),
        }
        let raw_heightmaps = match c.get("Heightmaps") {
            Some(Tag::Compound(heightmaps)) => Some(heightmaps),
            Some(_) => return Err("Native Heightmaps is not a compound".into()),
            None => None,
        };
        let height = section_count.checked_mul(16).ok_or("heightmap profile height overflow")?;
        if height == 0 || height > u32::MAX as usize {
            return Err("invalid Native heightmap profile height".into());
        }
        // Heightmap uses SimpleBitStorage(ceilLog2(height + 1), 256).
        // Supported 26.3 Overworld/Nether profiles both resolve to 9 bits.
        // `height` is constrained to u32 above. Use the width of that value,
        // not the host usize width, so 256 and 384 both require 9 bits on a
        // 64-bit server (the Native heightmap is ceilLog2(height + 1)).
        let bits = u32::BITS - (height as u32).leading_zeros();
        let values_per_long = (64 / bits) as usize;
        let expected_longs = bit_storage_long_count(bits, 256);
        if let Some(raw_heightmaps) = raw_heightmaps {
            for (key, raw_values) in raw_heightmaps.iter() {
                if crate::chunk_status::HeightmapType::from_key(key).is_none() {
                    return Err(format!("unknown Native heightmap key {key}"));
                }
                let values = match raw_values {
                    Tag::LongArray(values) => values,
                    _ => return Err(format!("Native heightmap {key} is not a long array")),
                };
            if values.len() != expected_longs {
                return Err(format!(
                    "Native heightmap {key} has {} longs; profile requires {expected_longs} for height {height}",
                    values.len()
                ));
            }
            let unpacked = unpack_values_from_longs(values, bits, 256);
            if let Some((column, value)) = unpacked.iter().copied().enumerate().find(|(_, value)| *value as usize > height) {
                return Err(format!("Native heightmap {key} column {column} value {value} exceeds profile height {height}"));
            }
            let used_last_bits = (256 % values_per_long) * bits as usize;
            if used_last_bits != 0 && ((values[expected_longs - 1] as u64) >> used_last_bits) != 0 {
                return Err(format!("Native heightmap {key} has non-zero unused high bits"));
            }
                heightmaps.push((key.clone(), values.clone()));
            }
        }
    } else if let Some(Tag::Compound(hm)) = c.get("Heightmaps") {
        for (k, v) in hm.iter() {
            if let Tag::LongArray(arr) = v {
                heightmaps.push((k.clone(), arr.clone()));
            }
        }
    }
    // E82: 方块实体（箱子/漏斗的 Items）必须跟着区块读回来。
    let block_entities = match c.get("block_entities") {
        Some(Tag::List(list)) => {
            let mut entities = Vec::with_capacity(list.len());
            for (index, tag) in list.iter().enumerate() {
                let Tag::Compound(be) = tag else {
                    if strict_native { return Err(format!("Native block_entities entry {index} is not a compound")); }
                    continue;
                };
                if strict_native {
                    let id = match be.get("id") { Some(Tag::String(id)) if !id.is_empty() => id, _ => return Err(format!("Native block_entities entry {index} has no non-empty string id")) };
                    let x = match be.get("x") { Some(Tag::Int(x)) => *x, _ => return Err(format!("Native block entity {id} at index {index} has no integer x")) };
                    let y = match be.get("y") { Some(Tag::Int(y)) => *y, _ => return Err(format!("Native block entity {id} at index {index} has no integer y")) };
                    let z = match be.get("z") { Some(Tag::Int(z)) => *z, _ => return Err(format!("Native block entity {id} at index {index} has no integer z")) };
                    if (x >> 4, z >> 4) != (chunk_x, chunk_z) || !(min_y..max_y).contains(&y) {
                        return Err(format!("Native block entity {id} at ({x},{y},{z}) is outside chunk ({chunk_x},{chunk_z}) bounds"));
                    }
                }
                entities.push(be.clone());
            }
            entities
        }
        Some(_) if strict_native => return Err("Native block_entities is not a list".into()),
        Some(_) | None => Vec::new(),
    };
    let mut sections = Vec::new();
    if let Some(raw_sections) = c.get("sections") {
        let Tag::List(secs) = raw_sections else { return Err("sections is not a list".into()); };
        for t in secs {
            let Tag::Compound(sc) = t else { return Err("section entry is not a compound".into()); };
            // Vanilla 26.3 uses per-container strategies (blocks ≥4 bits).
            sections.push(if strict_native { section_from_nbt_typed_native(sc)? } else { section_from_nbt_typed(sc)? });
        }
    } else if strict_native {
        return Err("Native chunk is missing sections".into());
    }
    let block_ticks = optional_tick_list(c, "block_ticks")?;
    let fluid_ticks = optional_tick_list(c, "fluid_ticks")?;
    let mut post_processing=Vec::new();
    if let Some(raw)=c.get("PostProcessing") {
        let Tag::List(outer)=raw else { return Err("PostProcessing is not a list".into()); };
        if outer.len() > section_count {
            return Err(format!("PostProcessing has {} section buckets; maximum is {section_count}", outer.len()));
        }
        for (section, entries) in outer.iter().enumerate() {
            if section>=section_count { return Err("PostProcessing exceeds chunk section count".into()); }
            let Tag::List(entries)=entries else { return Err("PostProcessing section is not a list".into()); };
            let section_y=(min_y>>4) as i32+section as i32;
            for entry in entries {
                let Tag::Short(raw)=entry else { return Err("PostProcessing entry is not a short".into()); };
                let packed=*raw as u16;
                let bx=chunk_x.checked_mul(16).and_then(|base| base.checked_add((packed&15) as i32))
                    .ok_or("PostProcessing X overflows block coordinates")?;
                let by=section_y*16+((packed>>4)&15) as i32;
                if !(min_y..max_y).contains(&by) { return Err(format!("PostProcessing marker Y={by} outside chunk bounds")); }
                let bz=chunk_z.checked_mul(16).and_then(|base| base.checked_add(((packed>>8)&15) as i32))
                    .ok_or("PostProcessing Z overflows block coordinates")?;
                post_processing.push((bx,by,bz));
            }
        }
    }
    Ok(ChunkNbt {
        x: chunk_x,
        z: chunk_z,
        status,
        last_update: get_i64("LastUpdate"),
        inhabited_time: get_i64("InhabitedTime"),
        light_on: c.get_byte("isLightOn").is_some_and(|value| value != 0),
        sections,
        heightmaps,
        data_version: c.get(DATA_VERSION_TAG).and_then(|t| if let Tag::Int(i) = t { Some(*i) } else { None }),
        block_entities,
        block_ticks,
        fluid_ticks,
        post_processing,
        structures: match c.get("structures") {
            Some(Tag::Compound(structures)) => Some(structures.clone()),
            _ => None,
        },
    })
}

/// ProtoChunk form (SectionStorage L254): {"sections": {y: section}, DataVersion}.
pub fn proto_chunk_to_nbt(sections: &[(i8, Compound)], data_version: i32) -> Compound {
    let mut map = Compound::new();
    for (y, sc) in sections {
        map.put(&y.to_string(), Tag::Compound(sc.clone()));
    }
    let mut c = Compound::new();
    c.put("sections", Tag::Compound(map));
    c.put_int(DATA_VERSION_TAG, data_version);
    c
}

pub fn proto_chunk_from_nbt(c: &Compound) -> Result<Vec<(i8, Compound)>, String> {
    match c.get("sections") {
        Some(Tag::Compound(map)) => {
            let mut out = Vec::new();
            for (k, v) in map.iter() {
                if let Tag::Compound(sc) = v {
                    if let Ok(y) = k.parse::<i8>() {
                        out.push((y, sc.clone()));
                    }
                }
            }
            Ok(out)
        }
        _ => Err("missing sections map".to_string()),
    }
}

/// Byte-level: NBT compound → file bytes (named root, like Java's
/// CompoundTag writes with the chunk name).
pub fn chunk_bytes(c: &Compound) -> Vec<u8> {
    nbt::to_bytes(c, "")
}

pub fn chunk_from_bytes(buf: &[u8]) -> Result<Compound, nbt::NbtError> {
    let (_name, c) = nbt::from_bytes_utf16(buf)?;
    Ok(c)
}

/// Parse source bytes for strict Native chunk loading. Only the root
/// `structures` subtree receives wire-faithful list handling; the legacy
/// parser above retains its historical logical mixed-list behavior.
pub fn chunk_from_bytes_native(buf: &[u8]) -> Result<Compound, nbt::NbtError> {
    let (_name, c) = nbt::from_bytes_native_chunk_utf16(buf)?;
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn post_processing_positions_round_trip_native_short_encoding_at_negative_chunk_coords() {
        let positions=[(-1,64,35),(-15,-62,33),(-16,-63,32)];
        let nbt=full_chunk_to_nbt_with_post_processing(-1,2,"full",0,0,&[],&[],&positions);
        let parsed=full_chunk_from_nbt(&nbt).unwrap();
        // Native encodes PostProcessing as one list per section. The readback
        // order is therefore section order (low section before high), while
        // entry order inside a section remains stable; no global insertion
        // order exists in this NBT shape. The two lower-section positions
        // intentionally retain their input order despite the higher marker
        // appearing first in the source slice.
        assert_eq!(parsed.post_processing, [positions[1],positions[2],positions[0]]);
        assert_eq!(nbt.get_list("PostProcessing").unwrap().len(),crate::worldgen::SECTION_COUNT);
    }

    #[test]
    fn nether_post_processing_uses_native_section_buckets_and_survives_cold_nbt_roundtrip() {
        let positions = [(1, 0, 2), (4, 192, 5), (15, 255, 14)];
        let encoded = full_chunk_to_nbt_with_native_tick_lists_and_bounds(
            0, 0, "full", 0, 0, &[], &[], None, None, &positions, 0, 16,
        ).unwrap();
        let buckets = encoded.get_list("PostProcessing").unwrap();
        assert_eq!(buckets.len(), 16);
        for section in [0usize, 12, 15] {
            let Tag::List(bucket) = &buckets[section] else { panic!("bucket must be a list") };
            assert_eq!(bucket.len(), 1);
        }
        for section in (0..16).filter(|s| ![0, 12, 15].contains(s)) {
            let Tag::List(bucket) = &buckets[section] else { panic!("bucket must be a list") };
            assert!(bucket.is_empty());
        }

        let cold = chunk_from_bytes(&chunk_bytes(&encoded)).unwrap();
        let reopened = full_chunk_from_nbt_with_bounds(&cold, 0, 16).unwrap();
        assert_eq!(reopened.post_processing, positions);
    }

    #[test]
    fn post_processing_accepts_short_native_lists_with_overworld_and_nether_section_bases() {
        let overworld_marker = (2, crate::worldgen::MIN_Y, 3);
        let mut overworld = full_chunk_to_nbt_with_native_tick_lists_and_bounds(
            0, 0, "full", 0, 0, &[], &[], None, None, &[overworld_marker],
            crate::worldgen::MIN_Y, crate::worldgen::SECTION_COUNT,
        ).unwrap();
        let Tag::List(overworld_buckets) = overworld.remove("PostProcessing").unwrap() else {
            panic!("writer must produce a list")
        };
        overworld.put("PostProcessing", Tag::List(overworld_buckets.into_iter().take(1).collect()));
        assert_eq!(full_chunk_from_nbt_with_bounds(
            &overworld, crate::worldgen::MIN_Y, crate::worldgen::SECTION_COUNT,
        ).unwrap().post_processing, [overworld_marker]);

        let nether_marker = (7, 192, 9);
        let mut nether = full_chunk_to_nbt_with_native_tick_lists_and_bounds(
            0, 0, "full", 0, 0, &[], &[], None, None, &[nether_marker], 0, 16,
        ).unwrap();
        let Tag::List(nether_buckets) = nether.remove("PostProcessing").unwrap() else {
            panic!("writer must produce a list")
        };
        nether.put("PostProcessing", Tag::List(nether_buckets.into_iter().take(13).collect()));
        assert_eq!(full_chunk_from_nbt_with_bounds(&nether, 0, 16)
            .unwrap().post_processing, [nether_marker]);
    }

    #[test]
    fn empty_post_processing_writer_keeps_native_per_section_list_shape() {
        for (min_y, section_count) in [
            (crate::worldgen::MIN_Y, crate::worldgen::SECTION_COUNT),
            (0, 16),
        ] {
            let nbt = full_chunk_to_nbt_with_native_tick_lists_and_bounds(
                0, 0, "full", 0, 0, &[], &[], None, None, &[], min_y, section_count,
            ).unwrap();
            let buckets = nbt.get_list("PostProcessing").unwrap();
            assert_eq!(buckets.len(), section_count);
            assert!(buckets.iter().all(|tag| matches!(tag, Tag::List(entries) if entries.is_empty())));
        }
    }

    #[test]
    fn profile_post_processing_rejects_out_of_range_markers_and_overlong_bucket_count() {
        let invalid = [(0, 256, 0)];
        let write_error = match full_chunk_to_nbt_with_native_tick_lists_and_bounds(
            0, 0, "full", 0, 0, &[], &[], None, None, &invalid, 0, 16,
        ) { Ok(_) => panic!("out-of-range marker accepted"), Err(error) => error };
        assert!(write_error.contains("outside chunk bounds"));

        let valid = [(0, 0, 0)];
        let mut encoded = full_chunk_to_nbt_with_native_tick_lists_and_bounds(
            0, 0, "full", 0, 0, &[], &[], None, None, &valid, 0, 16,
        ).unwrap();
        encoded.put("PostProcessing", Tag::List((0..17).map(|_| Tag::List(Vec::new())).collect()));
        let read_error = match full_chunk_from_nbt_with_bounds(&encoded, 0, 16) {
            Ok(_) => panic!("overlong bucket list accepted"), Err(error) => error,
        };
        assert!(read_error.contains("maximum is 16"));
    }

    #[test]
    fn native_tick_lists_preserve_presence_and_contents() {
        let mut native_tick = Compound::new();
        native_tick.put_string("i", "minecraft:water");
        native_tick.put_int("x", -1);
        native_tick.put_int("y", 12);
        native_tick.put_int("z", 31);
        native_tick.put_int("t", 5);
        native_tick.put_string("p", "normal");
        let block_ticks = vec![Tag::Compound(native_tick.clone())];
        let fluid_ticks = vec![Tag::Compound(native_tick)];
        let full = full_chunk_to_nbt_with_native_tick_lists(
            -1, 1, "full", 1234, 0, &[], &[],
            Some(&block_ticks), Some(&fluid_ticks), &[],
        );
        let parsed = full_chunk_from_nbt(&full).unwrap();
        assert_eq!(parsed.last_update, 1234);
        assert_eq!(parsed.block_ticks, Some(block_ticks.clone()));
        assert_eq!(parsed.fluid_ticks, Some(fluid_ticks.clone()));

        let absent = full_chunk_to_nbt_with_native_tick_lists(
            0, 0, "full", 0, 0, &[], &[], None, None, &[],
        );
        let parsed_absent = full_chunk_from_nbt(&absent).unwrap();
        assert_eq!(parsed_absent.block_ticks, None);
        assert_eq!(parsed_absent.fluid_ticks, None);
    }

    #[test]
    fn malformed_native_tick_list_types_are_rejected() {
        let mut full = full_chunk_to_nbt_with_native_tick_lists(
            0, 0, "full", 0, 0, &[], &[], Some(&[]), Some(&[]), &[],
        );
        full.put_int("block_ticks", 1);
        let error = match full_chunk_from_nbt(&full) { Ok(_) => panic!("invalid block tick type accepted"), Err(error) => error };
        assert!(error.contains("block_ticks is not a list"));

        let mut full = full_chunk_to_nbt_with_native_tick_lists(
            0, 0, "full", 0, 0, &[], &[], Some(&[]), Some(&[]), &[],
        );
        full.put_int("fluid_ticks", 1);
        let error = match full_chunk_from_nbt(&full) { Ok(_) => panic!("invalid fluid tick type accepted"), Err(error) => error };
        assert!(error.contains("fluid_ticks is not a list"));
    }

    #[test]
    fn data_layer_nibble_round_trip() {
        let mut dl = DataLayer::empty();
        dl.set(0, 0, 0, 15);
        dl.set(1, 0, 0, 9); // odd index → low nibble of byte 0
        dl.set(15, 15, 15, 7);
        assert_eq!(dl.get(0, 0, 0), 15);
        assert_eq!(dl.get(1, 0, 0), 9);
        assert_eq!(dl.get(15, 15, 15), 7);
        assert_eq!(dl.get(2, 0, 0), 0);
        // index formula: (y<<8)|(z<<4)|x
        assert_eq!(DataLayer::index(3, 4, 5), (4 << 8) | (5 << 4) | 3);
        assert_eq!(dl.data.len(), 2048);
        assert!(DataLayer::with_bytes(vec![0; 100]).is_err());
    }

    #[test]
    fn palette_bits_table() {
        assert_eq!(palette_bits(1), 0);
        assert_eq!(palette_bits(2), 1);
        assert_eq!(palette_bits(4), 2);
        assert_eq!(palette_bits(8), 3);
        assert_eq!(palette_bits(16), 4);
        assert_eq!(palette_bits(32), 5);
        assert_eq!(palette_bits(64), 6);
        assert_eq!(palette_bits(128), 7);
        assert_eq!(palette_bits(256), 8);
    }

    #[test]
    fn palette_round_trip_small() {
        // 2 entries → 1 bit per value, 4096 values → 512 longs
        let p = PaletteData {
            entries: vec!["minecraft:air".into(), "minecraft:stone".into()],
            values: (0..4096u32).map(|i| i % 2).collect(),
        };
        let c = palette_to_nbt(&p);
        assert!(c.get("data").is_some());
        let back = palette_from_nbt(&c, 4096).unwrap();
        assert_eq!(back.entries, p.entries);
        assert_eq!(back.values, p.values);
    }

    #[test]
    fn palette_round_trip_zero_bits() {
        let mut p = PaletteData { entries: vec!["minecraft:air".into()], values: vec![0; 4096] };
        p.values[100] = 0; // all default
        let c = palette_to_nbt(&p);
        assert!(c.get("data").is_none(), "zero-bit palette stores no data");
        let back = palette_from_nbt(&c, 4096).unwrap();
        assert_eq!(back.entries.len(), 1);
        assert_eq!(back.values, p.values);
    }

    #[test]
    fn palette_round_trip_4_bits() {
        // 16 entries → 4 bits
        let p = PaletteData {
            entries: (0..16).map(|i| format!("minecraft:blk{i}")).collect(),
            values: (0..4096u32).map(|i| (i * 7) % 16).collect(),
        };
        let c = palette_to_nbt(&p);
        let back = palette_from_nbt(&c, 4096).unwrap();
        assert_eq!(back.values, p.values);
        assert_eq!(back.entries, p.entries);
    }

    #[test]
    fn palette_requires_data_when_nonzero_bits() {
        // palette with 2 entries but no "data" tag → unpack must fail
        // ("Missing values for non-zero storage")
        let mut c2 = Compound::new();
        c2.put("palette", Tag::List(vec![Tag::String("a".into()), Tag::String("b".into())]));
        assert!(palette_from_nbt(&c2, 4096).is_err());
    }

    #[test]
    fn section_round_trip() {
        let (blocks, _) = PaletteData::all_default("minecraft:air");
        let (biomes, _) = PaletteData::all_default("minecraft:plains");
        let mut bl = DataLayer::empty();
        bl.set(0, 0, 0, 15);
        let sk = DataLayer::empty();
        let sc = section_to_nbt(3, &blocks, &biomes, &bl, &sk);
        let (y, b2, bio2, bl2, sk2) = section_from_nbt(&sc).unwrap();
        assert_eq!(y, 3);
        assert_eq!(b2.entries, blocks.entries);
        assert_eq!(bio2.entries, biomes.entries);
        assert_eq!(bl2, bl);
        assert_eq!(sk2, sk);
    }

    #[test]
    fn full_chunk_round_trip() {
        let (blocks, _) = PaletteData::all_default("minecraft:air");
        let (biomes, _) = PaletteData::all_default("minecraft:plains");
        let light = DataLayer::empty();
        let sc = section_to_nbt(0, &blocks, &biomes, &light, &light);
        let heightmaps = vec![
            ("WORLD_SURFACE".to_string(), vec![64i64; 4096]),
            ("OCEAN_FLOOR".to_string(), vec![62i64; 4096]),
        ];
        let c = full_chunk_to_nbt(12, -7, "full", 99, 42, &[(0, sc)], &heightmaps);
        let bytes = chunk_bytes(&c);
        let back_c = chunk_from_bytes(&bytes).unwrap();
        let chunk = full_chunk_from_nbt(&back_c).unwrap();
        assert_eq!(chunk.x, 12);
        assert_eq!(chunk.z, -7);
        assert_eq!(chunk.status, "full");
        assert_eq!(chunk.last_update, 99);
        assert_eq!(chunk.inhabited_time, 42);
        assert_eq!(chunk.data_version, Some(5023));
        assert_eq!(chunk.sections.len(), 1);
        assert_eq!(chunk.heightmaps.len(), 2);
        assert!(!chunk.light_on);
    }

    #[test]
    fn proto_chunk_round_trip() {
        let (blocks, _) = PaletteData::all_default("minecraft:air");
        let (biomes, _) = PaletteData::all_default("minecraft:plains");
        let light = DataLayer::empty();
        let sc = section_to_nbt(4, &blocks, &biomes, &light, &light);
        let c = proto_chunk_to_nbt(&[(4, sc)], DATA_VERSION_26_3);
        let bytes = chunk_bytes(&c);
        let back = chunk_from_bytes(&bytes).unwrap();
        let secs = proto_chunk_from_nbt(&back).unwrap();
        assert_eq!(secs.len(), 1);
        assert_eq!(secs[0].0, 4);
        let (y, _, _, _, _) = section_from_nbt(&secs[0].1).unwrap();
        assert_eq!(y, 4);
    }

    #[test]
    fn full_chunk_and_region_file_integration() {
        // chunk NBT → region record → read back → same bytes
        let (blocks, _) = PaletteData::all_default("minecraft:air");
        let (biomes, _) = PaletteData::all_default("minecraft:plains");
        let light = DataLayer::empty();
        let sc = section_to_nbt(-1, &blocks, &biomes, &light, &light);
        let c = full_chunk_to_nbt(0, 0, "full", 1, 1, &[(-1, sc)], &[]);
        let nbt_bytes = chunk_bytes(&c);
        let mut rf = crate::anvil::RegionFile::new(crate::anvil::DEFAULT_VERSION);
        rf.write_chunk(crate::anvil::ChunkPos2D { x: 0, z: 0 }, &nbt_bytes).unwrap();
        let (_v, readback) = rf.read_chunk(crate::anvil::ChunkPos2D { x: 0, z: 0 }).unwrap();
        assert_eq!(readback, nbt_bytes);
        let parsed = full_chunk_from_nbt(&chunk_from_bytes(&readback).unwrap()).unwrap();
        assert_eq!(parsed.status, "full");
    }

    #[test]
    fn vanilla_26_3_strategy_bit_widths() {
        // Strategy.createForBlockStates (Strategy.java L39-58)
        assert_eq!(block_state_palette_bits(1), 0);
        assert_eq!(block_state_palette_bits(2), 4);
        assert_eq!(block_state_palette_bits(5), 4);
        assert_eq!(block_state_palette_bits(16), 4);
        assert_eq!(block_state_palette_bits(17), 5);
        assert_eq!(block_state_palette_bits(32), 5);
        assert_eq!(block_state_palette_bits(33), 6);
        assert_eq!(block_state_palette_bits(256), 8);
        // Strategy.createForBiomes (L62-77)
        assert_eq!(biome_palette_bits(1), 0);
        assert_eq!(biome_palette_bits(2), 1);
        assert_eq!(biome_palette_bits(4), 2);
        assert_eq!(biome_palette_bits(8), 3);
    }

    #[test]
    fn simple_bit_storage_cell_layout() {
        // SimpleBitStorage: valuesPerLong = 64/bits, long count = ceil(size/vpl).
        assert_eq!(bit_storage_long_count(4, 4096), 256); // 16 per long
        assert_eq!(bit_storage_long_count(5, 4096), 342); // 12 per long (not 320)
        assert_eq!(bit_storage_long_count(3, 4096), 196); // 21 per long (not 192)
        assert_eq!(bit_storage_long_count(9, 256), 37); // heightmap (not 36)
        assert_eq!(bit_storage_long_count(0, 4096), 0);
        // A 3-bit value at index 20 sits at bit 60 of cell 0; index 21 starts
        // a NEW long (old continuous-stream layout would have straddled it).
        let values: Vec<u32> = (0..64).map(|i| (i % 8) as u32).collect();
        let longs = pack_values_to_longs(&values, 3);
        assert_eq!(longs.len(), 4);
        assert_eq!((longs[0] >> 60) & 7, (20 % 8) as i64);
        assert_eq!(longs[1] & 7, (21 % 8) as i64);
        assert_eq!(unpack_values_from_longs(&longs, 3, 64), values);
    }

    #[test]
    fn strict_native_heightmaps_accept_overworld_and_nether_profiles() {
        let (blocks, _) = PaletteData::all_default("minecraft:air");
        let (biomes, _) = PaletteData::all_default("minecraft:plains");
        let light = DataLayer::empty();

        // 26.3 Overworld: 24 sections (384 blocks); Nether: 16 (256 blocks).
        // SimpleBitStorage uses 9 bits in both cases, packed as 37 longs.
        for (min_y, section_count) in [(-64, 24usize), (0, 16usize)] {
            let section_y = (min_y / 16) as i8;
            let section = section_to_nbt(section_y, &blocks, &biomes, &light, &light);
            let packed = pack_values_to_longs(&vec![0; 256], 9);
            assert_eq!(packed.len(), 37);
            let root = full_chunk_to_nbt_with_native_tick_lists_and_bounds(
                0,
                0,
                "full",
                0,
                0,
                &[(section_y, section)],
                &[("WORLD_SURFACE".to_string(), packed.clone())],
                None,
                None,
                &[],
                min_y,
                section_count,
            )
            .expect("profile-aware Native fixture should be writable");
            if let Err(error) = full_chunk_from_nbt_native_with_bounds(&root, min_y, section_count) {
                panic!("valid Native heightmap fixture failed for min_y={min_y} height={}: {error}", section_count * 16);
            }

            let mut absent_entities = root.clone();
            absent_entities.remove("Entities");
            assert!(full_chunk_from_nbt_native_with_bounds(
                &absent_entities, min_y, section_count,
            ).is_ok(), "absent Entities is a valid empty state");
            let mut native_defaults = root.clone();
            native_defaults.remove("LastUpdate");
            native_defaults.remove("InhabitedTime");
            native_defaults.remove("isLightOn");
            assert!(full_chunk_from_nbt_native_with_bounds(
                &native_defaults, min_y, section_count,
            ).is_ok(), "missing Native time/light hints follow the bytecode zero/false defaults");
            let mut lowercase_empty_entities = root.clone();
            lowercase_empty_entities.put_list("entities", Vec::new());
            assert!(full_chunk_from_nbt_native_with_bounds(
                &lowercase_empty_entities, min_y, section_count,
            ).is_ok(), "Native lowercase empty entities list is valid");
            let mut with_entity = root.clone();
            with_entity.put_list("Entities", vec![Tag::Compound(Compound::new())]);
            assert!(full_chunk_from_nbt_native_with_bounds(
                &with_entity, min_y, section_count,
            ).is_err(), "non-empty Entities must not be discarded");
            let mut with_native_entity = root.clone();
            with_native_entity.put_list("entities", vec![Tag::Compound(Compound::new())]);
            assert!(full_chunk_from_nbt_native_with_bounds(
                &with_native_entity, min_y, section_count,
            ).is_err(), "non-empty Native entities must not be discarded");
            let mut malformed_entities = root.clone();
            malformed_entities.put_int("Entities", 1);
            assert!(full_chunk_from_nbt_native_with_bounds(
                &malformed_entities, min_y, section_count,
            ).is_err(), "wrong Entities type must fail closed");
            let mut future_field = root.clone();
            future_field.put_int("future_field", 1);
            assert!(full_chunk_from_nbt_native_with_bounds(
                &future_field, min_y, section_count,
            ).is_err(), "unmodeled root fields must fail closed");
            let mut correct_y_pos = root.clone();
            correct_y_pos.put_int("yPos", min_y >> 4);
            assert!(full_chunk_from_nbt_native_with_bounds(
                &correct_y_pos, min_y, section_count,
            ).is_ok(), "Native yPos matching the selected profile is retained by derivation");
            let mut wrong_y_pos = root.clone();
            wrong_y_pos.put_int("yPos", (min_y >> 4) + 1);
            assert!(full_chunk_from_nbt_native_with_bounds(
                &wrong_y_pos, min_y, section_count,
            ).is_err(), "Native yPos must match the selected dimension profile");
            let mut inhabited = root.clone();
            inhabited.put_long("InhabitedTime", 1);
            assert_eq!(full_chunk_from_nbt_native_with_bounds(
                &inhabited, min_y, section_count,
            ).unwrap().inhabited_time, 1, "Native InhabitedTime is preserved");
            let mut lit = root.clone();
            lit.put_bool("isLightOn", true);
            assert!(full_chunk_from_nbt_native_with_bounds(
                &lit, min_y, section_count,
            ).unwrap().light_on, "Native isLightOn=true is preserved");
            let mut wrong_time_type = root.clone();
            wrong_time_type.put_int("InhabitedTime", 1);
            assert!(full_chunk_from_nbt_native_with_bounds(
                &wrong_time_type, min_y, section_count,
            ).is_err(), "wrong InhabitedTime type must fail closed");
            let mut wrong_light_type = root.clone();
            wrong_light_type.put_int("isLightOn", 1);
            assert!(full_chunk_from_nbt_native_with_bounds(
                &wrong_light_type, min_y, section_count,
            ).is_err(), "wrong isLightOn type must fail closed");

            let mut common_empty_structures = root.clone();
            common_empty_structures.put_string("Status", "minecraft:full");
            let mut structures = Compound::new();
            structures.put_compound("starts", Compound::new());
            structures.put_compound("References", Compound::new());
            common_empty_structures.put_compound("structures", structures.clone());
            assert!(full_chunk_from_nbt_native_with_bounds(
                &common_empty_structures, min_y, section_count,
            ).is_ok(), "empty Native starts/references compounds must remain loadable");

            let mut has_structure_data = common_empty_structures.clone();
            let mut structures_with_start = structures;
            let mut starts = Compound::new();
            starts.put_int("example", 1);
            structures_with_start.put_compound("starts", starts);
            has_structure_data.put_compound("structures", structures_with_start.clone());
            let decoded = full_chunk_from_nbt_native_with_bounds(
                &has_structure_data, min_y, section_count,
            ).expect("opaque Native structures compound is accepted");
            assert_eq!(decoded.structures.as_ref(), Some(&structures_with_start),
                "non-empty and unknown structure fields must be retained exactly");

            let mut malformed_structures = common_empty_structures.clone();
            malformed_structures.put_string("structures", "not-a-compound");
            assert!(full_chunk_from_nbt_native_with_bounds(
                &malformed_structures, min_y, section_count,
            ).is_err(), "wrong Native structures type must fail closed");

            let mut proto = root.clone();
            proto.put_string("Status", "features");
            assert!(full_chunk_from_nbt_native_with_bounds(
                &proto, min_y, section_count,
            ).is_err(), "non-full Native chunks must not be promoted");

            let mut malformed = root;
            let mut maps = malformed.get_compound("Heightmaps").unwrap().clone();
            maps.put_long_array("WORLD_SURFACE", packed[..36].to_vec());
            malformed.put_compound("Heightmaps", maps);
            assert!(
                full_chunk_from_nbt_native_with_bounds(&malformed, min_y, section_count).is_err(),
                "short packed heightmap must fail for profile min_y={min_y} height={}",
                section_count * 16,
            );
        }
    }

    #[test]
    fn typed_palette_round_trip_vanilla_widths() {
        // 20 block entries → 5-bit hashmap → 342 longs; values must survive.
        let entries: Vec<String> = (0..20).map(|i| format!("minecraft:blk{i}")).collect();
        let values: Vec<u32> = (0..4096u32).map(|i| (i * 7) % 20).collect();
        let p = PaletteData { entries: entries.clone(), values: values.clone() };
        let c = palette_to_nbt_typed(&p, false);
        let data = match c.get("data") { Some(Tag::LongArray(d)) => d, _ => panic!("missing data") };
        assert_eq!(data.len(), 342);
        let back = palette_from_nbt_typed(&c, 4096, false).unwrap();
        assert_eq!(back.entries, entries);
        assert_eq!(back.values, values);
        // biome: 5 entries → 3 bits → ceil(64/21)=4 longs
        let b = PaletteData { entries: (0..5).map(|i| format!("minecraft:bio{i}")).collect(), values: (0..64u32).map(|i| i % 5).collect() };
        let bc = palette_to_nbt_typed(&b, true);
        assert_eq!(match bc.get("data") { Some(Tag::LongArray(d)) => d.len(), _ => 0 }, 4);
        assert_eq!(palette_from_nbt_typed(&bc, 64, true).unwrap().values, b.values);
    }

    #[test]
    fn strict_native_palette_round_trips_property_state_names() {
        let names = vec![
            "minecraft:air".to_string(),
            crate::state_props::native_state_name(8).unwrap(),
            crate::state_props::native_state_name(5475).unwrap(),
        ];
        let palette = PaletteData {
            entries: names.clone(),
            values: (0..4096u32).map(|i| i % names.len() as u32).collect(),
        };
        let nbt = palette_to_nbt_typed(&palette, false);
        let decoded = palette_from_nbt_typed_native(&nbt, 4096, false).unwrap();
        assert_eq!(decoded.entries, names);
        assert_eq!(decoded.values, palette.values);
        assert_eq!(crate::state_props::parse_native_state_name(&decoded.entries[1]).unwrap(), (8, 8));
        assert_eq!(crate::state_props::parse_native_state_name(&decoded.entries[2]).unwrap().1, 5475);
    }
}
