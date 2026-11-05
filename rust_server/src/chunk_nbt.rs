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

/// Configuration table (Strategy.java L21-28): palette size → bits per entry.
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

/// PalettedContainer.pack (L241ff): {palette: [entries], data?: long[]}.
/// bits == 0 → no data tag (ZeroBitStorage).
pub fn palette_to_nbt(p: &PaletteData) -> Compound {
    let mut c = Compound::new();
    let mut list = Vec::with_capacity(p.entries.len());
    for e in &p.entries {
        list.push(Tag::String(e.clone()));
    }
    c.put("palette", Tag::List(list));
    let bits = palette_bits(p.entries.len());
    if bits > 0 {
        let total = bits * p.values.len() as u32;
        let longs = (total + 63) / 64;
        let mut data = vec![0i64; longs as usize];
        for (slot, v) in p.values.iter().enumerate() {
            let bit = slot * bits as usize;
            let word = bit / 64;
            let off = bit % 64;
            let low_mask = (1i64 << bits) - 1;
            data[word] |= ((*v as i64 & low_mask) << off);
        }
        c.put("data", Tag::LongArray(data));
    }
    c
}

/// PalettedContainer.unpack (L194-240): recompute bits from palette size;
/// bits 0 → all values default (index 0); else read the long stream.
/// `entry_count` is the strategy container size (4096 blocks / 64 biomes).
pub fn palette_from_nbt(c: &Compound, entry_count: usize) -> Result<PaletteData, String> {
    let entries: Vec<String> = match c.get("palette") {
        Some(Tag::List(l)) => l.iter().filter_map(|t| if let Tag::String(s) = t { Some(s.clone()) } else { None }).collect(),
        _ => return Err("missing palette list".to_string()),
    };
    let bits = palette_bits(entries.len());
    if bits == 0 {
        return Ok(PaletteData { entries, values: vec![0; entry_count] });
    }
    let data = match c.get("data") {
        Some(Tag::LongArray(d)) => d.clone(),
        _ => return Err("missing values for non-zero storage".to_string()),
    };
    let low_mask = (1i64 << bits) - 1;
    let mut values = Vec::with_capacity(entry_count);
    for slot in 0..entry_count {
        let bit = slot * bits as usize;
        if bit / 64 >= data.len() {
            break;
        }
        let word = bit / 64;
        let off = bit % 64;
        values.push(((data[word] >> off) & low_mask) as u32);
    }
    values.resize(entry_count, 0);
    Ok(PaletteData { entries, values })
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
    c.put("block_ticks", Tag::List(Vec::new()));
    c.put("fluid_ticks", Tag::List(Vec::new()));
    c.put("PostProcessing", Tag::List(Vec::new()));
    c.put("Entities", Tag::List(Vec::new()));
    c.put("block_entities", Tag::List(Vec::new()));
    c.put("structures", Tag::Compound(Compound::new()));
    c.put_int(DATA_VERSION_TAG, DATA_VERSION_26_3);
    c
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
}

pub fn full_chunk_from_nbt(c: &Compound) -> Result<ChunkNbt, String> {
    let status = match c.get("Status") {
        Some(Tag::String(s)) if !s.is_empty() => s.clone(),
        _ => return Err("missing Status".to_string()),
    };
    let get_i32 = |n: &str| match c.get(n) { Some(Tag::Int(i)) => *i, _ => 0 };
    let get_i64 = |n: &str| match c.get(n) { Some(Tag::Long(i)) => *i, _ => 0 };
    let mut heightmaps = Vec::new();
    if let Some(Tag::Compound(hm)) = c.get("Heightmaps") {
        for (k, v) in hm.iter() {
            if let Tag::LongArray(arr) = v {
                heightmaps.push((k.clone(), arr.clone()));
            }
        }
    }
    let mut sections = Vec::new();
    if let Some(Tag::List(secs)) = c.get("sections") {
        for t in secs {
            if let Tag::Compound(sc) = t {
                sections.push(section_from_nbt(sc)?);
            }
        }
    }
    Ok(ChunkNbt {
        x: get_i32("xPos"),
        z: get_i32("zPos"),
        status,
        last_update: get_i64("LastUpdate"),
        inhabited_time: get_i64("InhabitedTime"),
        light_on: c.get_byte("isLightOn") == Some(1),
        sections,
        heightmaps,
        data_version: c.get(DATA_VERSION_TAG).and_then(|t| if let Tag::Int(i) = t { Some(*i) } else { None }),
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
    let (_name, c) = nbt::from_bytes(buf)?;
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
