//! Chunk & light sync packet wire codecs (L5-502), replicated from
//! `ClientboundLevelChunkPacketData` / `LevelChunkSection.write` /
//! `PalettedContainer.Data.write` / `ClientboundLightUpdatePacketData`
//! (decompiled server-26.3.jar).
//!
//! Evidence (work/FINDINGS_LEDGER.md E33):
//!  - Packet (id "chunk", clientbound): [x:i32][z:i32][chunkData][lightData].
//!  - ClientboundLevelChunkPacketData STREAM_CODEC (composite, L27-33):
//!    1. HEIGHTMAPS map: varint size, then per entry (Heightmap.Types
//!       stream codec = varint id, ByteBufCodecs.LONG_ARRAY = varint len +
//!       i64[]). Only sendToClient() heightmaps are included (the four
//!       CLIENT/LIVE_WORLD types from L3-304 terrain rules).
//!    2. buffer: ByteBufCodecs.byteArray(2097152) — varint len + raw bytes.
//!       The raw buffer is exactly the concatenation of `section.write(buf)`
//!       over all 16/24 sections (extractChunkData L87-94; it asserts the
//!       buffer is completely filled).
//!    3. blockEntities: list (varint count) of BlockEntityInfo
//!       [packedXZ:byte][y:short][type:registry varint][tag:optional
//!       compound] (L124-140). packedXZ = (x & 15) << 4 | (z & 15), y is
//!       SECTION-RELATIVE.
//!  - Section wire (LevelChunkSection.write L181-186):
//!    [nonEmptyBlockCount:u16 BE][fluidCount:u16 BE][states palette][biomes palette].
//!    getSerializedSize = 4 + states + biomes (L190-192).
//!  - Palette wire (PalettedContainer.Data.write L389-392):
//!    [bits:u8][palette: varint count + entries (block-state = varint block id
//!    + property map; biome = varint id)][data: fixed long array, NO length
//!    prefix — longs = ceil(bits * entryCount / 64), entryCount 4096 blocks
//!    / 64 biomes].
//!  - Light data (ClientboundLightUpdatePacketData L20-27): four BitSets
//!    (skyY/blockY/emptySkyY/emptyBlockY) + two lists of fixed 2048-byte
//!    DataLayer arrays (skyUpdates, blockUpdates).

use crate::chunk_nbt::palette_bits;
use crate::protocol::{read_varint, write_varint};

/// Block entity types captured from the 26.3 built-in registry.
pub const BLOCK_ENTITY_CHEST_TYPE: u32 = 1;
pub const BLOCK_ENTITY_TRAPPED_CHEST_TYPE: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkBlockEntityInfo {
    pub pos: (i32, i32, i32),
    pub type_id: u32,
}

/// Write the native chunk `blockEntities` list for the given chunk. Supported
/// chest entries use `Optional.empty` exactly as observed in the 26.3 stream
/// codec (one `00` byte; no update tag or inventory NBT).
pub fn write_block_entity_infos(
    out: &mut Vec<u8>,
    chunk_x: i32,
    chunk_z: i32,
    entries: &[ChunkBlockEntityInfo],
) {
    write_varint(out, entries.len() as u32);
    for entry in entries {
        let (x, y, z) = entry.pos;
        let local_x = x - chunk_x * 16;
        let local_z = z - chunk_z * 16;
        debug_assert!((0..16).contains(&local_x));
        debug_assert!((0..16).contains(&local_z));
        debug_assert!(i16::try_from(y).is_ok());
        out.push(((local_x as u8) << 4) | local_z as u8);
        out.extend_from_slice(&(y as i16).to_be_bytes());
        write_varint(out, entry.type_id);
        out.push(0); // Optional.empty update tag, native 26.3 encoding.
    }
}

/// Bit pack used by both the NBT palette (L3-301) and this wire format.
///
/// 26.3 `SimpleBitStorage` (SimpleBitStorage.java L67-79, L100-127) uses a
/// **per-long cell layout**: `valuesPerLong = 64 / bits` values per long, no
/// value ever straddles a long, tail bits unused. Long count =
/// ceil(entry_count / valuesPerLong). This is NOT a continuous bit stream —
/// for bits 3/5/6/7 the two layouts differ (and the old one lost data).
pub fn pack_palette_bits(values: &[u32], bits: u32) -> Vec<u64> {
    if bits == 0 {
        return Vec::new();
    }
    let values_per_long = (64 / bits) as usize;
    let mut data = vec![0u64; crate::chunk_nbt::bit_storage_long_count(bits, values.len())];
    let mask = (1u64 << bits) - 1;
    for (i, v) in values.iter().enumerate() {
        let cell = i / values_per_long;
        let off = ((i - cell * values_per_long) * bits as usize) as u64;
        data[cell] |= (*v as u64 & mask) << off;
    }
    data
}

pub fn unpack_palette_bits(data: &[u64], bits: u32, count: usize) -> Vec<u32> {
    if bits == 0 {
        return vec![0; count];
    }
    let values_per_long = (64 / bits) as usize;
    let mask = (1u64 << bits) - 1;
    (0..count)
        .map(|i| {
            let cell = i / values_per_long;
            let off = ((i - cell * values_per_long) * bits as usize) as u64;
            ((data.get(cell).copied().unwrap_or(0) >> off) & mask) as u32
        })
        .collect()
}

/// Palette wire section: [bits:u8][varint count][ids...][longs fixed].
/// `ids` are the registry ids of the palette entries.
pub fn write_palette(buf: &mut Vec<u8>, bits: u32, ids: &[u32], values: &[u32], entry_count: usize) {
    buf.push(bits as u8);
    // E90: `bits == 0` is a `SingleValuePalette` on the wire and vanilla writes
    // **only the value id** (`SingleValuePalette.write` → `writeVarInt`), with
    // no count and no long array.  `LinearPalette` / `HashMapPalette` (bits > 0)
    // write `count` + ids + the packed longs.
    if bits == 0 {
        write_varint(buf, ids.first().copied().unwrap_or(0));
        return;
    }
    write_varint(buf, ids.len() as u32);
    for id in ids {
        write_varint(buf, *id);
    }
    let longs = pack_palette_bits(&values[..entry_count], bits);
    for l in longs {
        buf.extend_from_slice(&l.to_be_bytes());
    }
}

/// A section's palette+values, ready for wire or parse.
#[derive(Debug, Clone)]
pub struct SectionPalette {
    pub bits: u32,
    pub entry_ids: Vec<u32>,
    pub values: Vec<u32>,
    pub entry_count: usize,
}

/// E87 (M4-1): 区块 section 的**方块**调色板条目也要换成 wire state id。
///
/// 生物群系调色板走的是 biome id，绝不能过这个函数。
pub fn to_state_palette(mut p: SectionPalette) -> SectionPalette {
    p.entry_ids = p
        .entry_ids
        .iter()
        .map(|id| crate::block_states::state_of(*id))
        .collect();
    p
}

pub fn write_section_palette(buf: &mut Vec<u8>, s: &SectionPalette) {
    write_palette(buf, s.bits, &s.entry_ids, &s.values, s.entry_count);
}

pub fn read_section_palette(buf: &[u8], off: &mut usize, entry_count: usize) -> SectionPalette {
    let bits = buf[*off] as u32;
    *off += 1;
    // E90: bits == 0 → `SingleValuePalette`: a lone varint id, no count/longs.
    if bits == 0 {
        let id = read_varint(buf, off);
        return SectionPalette {
            bits: 0,
            entry_ids: vec![id],
            values: vec![0; entry_count],
            entry_count,
        };
    }
    let count = read_varint(buf, off) as usize;
    let mut ids = Vec::with_capacity(count);
    for _ in 0..count {
        ids.push(read_varint(buf, off));
    }
    let longs = crate::chunk_nbt::bit_storage_long_count(bits, entry_count) as u32;
    let mut raw = Vec::with_capacity(longs as usize * 8);
    for _ in 0..longs {
        let mut b = [0u8; 8];
        b.copy_from_slice(&buf[*off..*off + 8]);
        *off += 8;
        raw.extend_from_slice(&b);
    }
    let data: Vec<u64> = raw.chunks(8).map(|c| u64::from_be_bytes(c.try_into().unwrap())).collect();
    let values = unpack_palette_bits(&data, bits, entry_count);
    SectionPalette { bits, entry_ids: ids, values, entry_count }
}

/// Section wire (LevelChunkSection.write L181-186).
pub fn write_section(buf: &mut Vec<u8>, non_empty_blocks: u16, fluids: u16, blocks: &SectionPalette, biomes: &SectionPalette) {
    buf.extend_from_slice(&non_empty_blocks.to_be_bytes());
    buf.extend_from_slice(&fluids.to_be_bytes());
    write_section_palette(buf, blocks);
    write_section_palette(buf, biomes);
}

pub fn read_section(buf: &[u8], off: &mut usize) -> (u16, u16, SectionPalette, SectionPalette) {
    let blocks_count = u16::from_be_bytes(buf[*off..*off + 2].try_into().unwrap());
    *off += 2;
    let fluid_count = u16::from_be_bytes(buf[*off..*off + 2].try_into().unwrap());
    *off += 2;
    let blocks = read_section_palette(buf, off, 4096);
    let biomes = read_section_palette(buf, off, 64);
    (blocks_count, fluid_count, blocks, biomes)
}

/// Heightmaps map wire (HEIGHTMAPS_STREAM_CODEC): varint size +
/// [varint heightmap-id, varint len, i64*len]*.
pub fn write_heightmaps(buf: &mut Vec<u8>, maps: &[(u32, Vec<i64>)]) {
    write_varint(buf, maps.len() as u32);
    for (id, arr) in maps {
        write_varint(buf, *id);
        write_varint(buf, arr.len() as u32);
        for v in arr {
            buf.extend_from_slice(&v.to_be_bytes());
        }
    }
}

pub fn read_heightmaps(buf: &[u8], off: &mut usize) -> Vec<(u32, Vec<i64>)> {
    let n = read_varint(buf, off) as usize;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let id = read_varint(buf, off);
        let len = read_varint(buf, off) as usize;
        let mut arr = Vec::with_capacity(len);
        for _ in 0..len {
            let mut b = [0u8; 8];
            b.copy_from_slice(&buf[*off..*off + 8]);
            *off += 8;
            arr.push(i64::from_be_bytes(b));
        }
        out.push((id, arr));
    }
    out
}

/// ClientboundLightUpdatePacketData (L20-27): 4 BitSets + 2 fixed-layer lists.
/// BitSet wire = varint numBytes + BE bytes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LightUpdateData {
    pub sky_y_mask: u64,
    pub block_y_mask: u64,
    pub empty_sky_y_mask: u64,
    pub empty_block_y_mask: u64,
    pub sky_updates: Vec<Vec<i8>>,
    pub block_updates: Vec<Vec<i8>>,
}

/// `ByteBufCodecs.BIT_SET` = `FriendlyByteBuf.writeByteArray(value.toByteArray())`:
/// a varint byte count followed by the **little-endian** bit array, trimmed to
/// the highest set bit.  24 sections → 3 bytes `FF FF FF` (E90).
fn write_bit_set(buf: &mut Vec<u8>, bits: u64) {
    let mut n = 8usize;
    while n > 0 && (bits >> ((n - 1) * 8)) as u8 == 0 {
        n -= 1;
    }
    write_varint(buf, n as u32);
    for i in 0..n {
        buf.push(((bits >> (i * 8)) & 0xFF) as u8);
    }
}

fn read_bit_set(buf: &[u8], off: &mut usize) -> u64 {
    let len = read_varint(buf, off) as usize;
    let mut v = 0u64;
    for i in 0..len.min(8) {
        v |= (buf[*off + i] as u64) << (i * 8);
    }
    *off += len;
    v
}

pub fn write_light_data(buf: &mut Vec<u8>, d: &LightUpdateData) {
    write_bit_set(buf, d.sky_y_mask);
    write_bit_set(buf, d.block_y_mask);
    write_bit_set(buf, d.empty_sky_y_mask);
    write_bit_set(buf, d.empty_block_y_mask);
    write_varint(buf, d.sky_updates.len() as u32);
    for layer in &d.sky_updates {
        debug_assert_eq!(layer.len(), 2048);
        // `DATA_LAYER_STREAM_CODEC` = byteArray(DataLayer.SIZE): varint len + bytes.
        write_varint(buf, layer.len() as u32);
        for b in layer.iter() { buf.push(*b as u8); }
    }
    write_varint(buf, d.block_updates.len() as u32);
    for layer in &d.block_updates {
        debug_assert_eq!(layer.len(), 2048);
        write_varint(buf, layer.len() as u32);
        for b in layer.iter() { buf.push(*b as u8); }
    }
}

pub fn read_light_data(buf: &[u8], off: &mut usize) -> LightUpdateData {
    let sky = read_bit_set(buf, off);
    let block = read_bit_set(buf, off);
    let empty_sky = read_bit_set(buf, off);
    let empty_block = read_bit_set(buf, off);
    let mut out = LightUpdateData { sky_y_mask: sky, block_y_mask: block, empty_sky_y_mask: empty_sky, empty_block_y_mask: empty_block, sky_updates: Vec::new(), block_updates: Vec::new() };
    let n = read_varint(buf, off) as usize;
    for _ in 0..n {
        let len = read_varint(buf, off) as usize;
        let mut layer = Vec::with_capacity(len);
        layer.extend_from_slice(&buf[*off..*off + len]);
        *off += len;
        out.sky_updates.push(layer.into_iter().map(|b| b as i8).collect());
    }
    let n = read_varint(buf, off) as usize;
    for _ in 0..n {
        let len = read_varint(buf, off) as usize;
        let mut layer = Vec::with_capacity(len);
        layer.extend_from_slice(&buf[*off..*off + len]);
        *off += len;
        out.block_updates.push(layer.into_iter().map(|b| b as i8).collect());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_air_section() -> SectionPalette {
        // single entry (air = id 0), 4096 values, 0 bits
        SectionPalette { bits: 0, entry_ids: vec![0], values: vec![0; 4096], entry_count: 4096 }
    }

    fn plains_biomes_section() -> SectionPalette {
        SectionPalette { bits: 0, entry_ids: vec![0], values: vec![0; 64], entry_count: 64 }
    }

    #[test]
    fn palette_pack_unpack_round_trip() {
        let values: Vec<u32> = (0..4096).map(|i| (i * 13) % 16).collect();
        let ids: Vec<u32> = (0..16).collect();
        let longs = pack_palette_bits(&values, 4);
        assert_eq!(longs.len(), 4096 * 4 / 64);
        let back = unpack_palette_bits(&longs, 4, 4096);
        assert_eq!(back, values);
    }

    #[test]
    fn section_wire_round_trip() {
        let values: Vec<u32> = (0..4096).map(|i| if i % 64 == 0 { 1 } else { 0 }).collect();
        let blocks = SectionPalette { bits: palette_bits(2), entry_ids: vec![0, 1], values: values.clone(), entry_count: 4096 };
        let biomes = plains_biomes_section();
        let mut buf = Vec::new();
        write_section(&mut buf, 64, 0, &blocks, &biomes);
        let mut off = 0;
        let (nb, nf, b2, bio2) = read_section(&buf, &mut off);
        assert_eq!((nb, nf), (64, 0));
        assert_eq!(b2.bits, 1);
        assert_eq!(b2.entry_ids, vec![0, 1]);
        assert_eq!(b2.values, values);
        assert_eq!(bio2.entry_ids, vec![0]);
        assert_eq!(off, buf.len());
    }

    #[test]
    fn heightmaps_wire_round_trip() {
        let maps = vec![
            (1u32, vec![64i64; 4096]),
            (4u32, vec![60i64; 4096]),
        ];
        let mut buf = Vec::new();
        write_heightmaps(&mut buf, &maps);
        let mut off = 0;
        let back = read_heightmaps(&buf, &mut off);
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].0, 1);
        assert_eq!(back[0].1[100], 64);
        assert_eq!(back[1].0, 4);
        assert_eq!(back[1].1.len(), 4096);
        assert_eq!(off, buf.len());
    }

    #[test]
    fn chest_block_entity_infos_match_native_chunk_stream_bytes() {
        let mut zero = Vec::new();
        write_block_entity_infos(&mut zero, -3, -1, &[]);
        assert_eq!(zero, [0]);

        // Official 26.3 chunk (-3,-1), trapped chest at (-42,82,-3):
        // local X/Z 6/13 -> 0x6d, Y=82, registry id=2, no tag=00.
        let one_entry = [ChunkBlockEntityInfo {
            pos: (-42, 82, -3),
            type_id: BLOCK_ENTITY_TRAPPED_CHEST_TYPE,
        }];
        let mut one = Vec::new();
        write_block_entity_infos(&mut one, -3, -1, &one_entry);
        assert_eq!(one, [1, 0x6d, 0x00, 0x52, 2, 0x00]);

        let two_entries = [
            one_entry[0],
            ChunkBlockEntityInfo {
                pos: (-33, -64, -16),
                type_id: BLOCK_ENTITY_CHEST_TYPE,
            },
        ];
        let mut two = Vec::new();
        write_block_entity_infos(&mut two, -3, -1, &two_entries);
        assert_eq!(two, [
            2,
            0x6d, 0x00, 0x52, 2, 0x00,
            0xf0, 0xff, 0xc0, 1, 0x00,
        ]);
    }

    #[test]
    fn light_data_round_trip() {
        let mut d = LightUpdateData::default();
        d.sky_y_mask = 0b101;
        d.block_y_mask = 0xFFFF;
        d.sky_updates.push(vec![12i8; 2048]);
        d.block_updates.push(vec![0i8; 2048]);
        d.block_updates.push(vec![3i8; 2048]);
        let mut buf = Vec::new();
        write_light_data(&mut buf, &d);
        let mut off = 0;
        let back = read_light_data(&buf, &mut off);
        assert_eq!(back.sky_y_mask, 0b101);
        assert_eq!(back.block_y_mask, 0xFFFF);
        assert_eq!(back.sky_updates.len(), 1);
        assert_eq!(back.block_updates.len(), 2);
        assert_eq!(back.sky_updates[0][100], 12);
        assert_eq!(back.block_updates[1][2047], 3);
    }

    #[test]
    fn zero_bit_palette_has_no_data_words() {
        let mut buf = Vec::new();
        let air = all_air_section();
        write_section_palette(&mut buf, &air);
        // E90: bits=0 → SingleValuePalette, i.e. [bits 0][varint id 0] only —
        // no count prefix and no long array (`SingleValuePalette.write`).
        assert_eq!(buf, vec![0, 0]);
        // Round-trip through the reader.
        let mut off = 0;
        let back = read_section_palette(&buf, &mut off, 4096);
        assert_eq!(off, buf.len());
        assert_eq!(back.bits, 0);
        assert_eq!(back.entry_ids, vec![0]);
        assert!(back.values.iter().all(|v| *v == 0));
    }

    #[test]
    fn vanilla_cell_layout_odd_bit_widths() {
        // SimpleBitStorage cell layout: bits 3/5/6/7 must not lose values.
        for bits in [3u32, 5, 6, 7] {
            let max = 1u32 << bits;
            let values: Vec<u32> = (0..4096).map(|i| (i * 13) % max).collect();
            let longs = pack_palette_bits(&values, bits);
            assert_eq!(longs.len(), crate::chunk_nbt::bit_storage_long_count(bits, 4096));
            assert_eq!(unpack_palette_bits(&longs, bits, 4096), values);
        }
        assert_eq!(pack_palette_bits(&(0..4096).map(|i| i % 32).collect::<Vec<u32>>(), 5).len(), 342);
        assert_eq!(pack_palette_bits(&(0..4096).map(|i| i % 8).collect::<Vec<u32>>(), 3).len(), 196);
    }

    #[test]
    fn section_wire_vanilla_four_bit_blocks_and_three_bit_biomes() {
        // 5 block states → 4 bits (min for block containers); 5 biomes → 3 bits.
        let values: Vec<u32> = (0..4096).map(|i| (i * 7) % 5).collect();
        let blocks = SectionPalette {
            bits: crate::chunk_nbt::block_state_palette_bits(5),
            entry_ids: vec![0, 1, 8, 9, 37],
            values: values.clone(),
            entry_count: 4096,
        };
        let biomes = SectionPalette {
            bits: crate::chunk_nbt::biome_palette_bits(5),
            entry_ids: vec![0, 1, 2, 3, 4],
            values: (0..64u32).map(|i| i % 5).collect(),
            entry_count: 64,
        };
        let mut buf = Vec::new();
        write_section(&mut buf, 1200, 30, &blocks, &biomes);
        // 4 (counts) + (1+1+5+256*8) blocks + (1+1+5+4*8) biomes
        assert_eq!(buf.len(), 4 + 1 + 1 + 5 + 256 * 8 + 1 + 1 + 5 + 4 * 8);
        let mut off = 0;
        let (nb, nf, b2, bio2) = read_section(&buf, &mut off);
        assert_eq!((nb, nf), (1200, 30));
        assert_eq!(b2.bits, 4);
        assert_eq!(b2.values, values);
        assert_eq!(bio2.bits, 3);
        assert_eq!(bio2.values, (0..64u32).map(|i| i % 5).collect::<Vec<u32>>());
        assert_eq!(off, buf.len());
    }

    #[test]
    fn section_wire_preserves_native_property_state_ids_without_block_remap() {
        let state_ids = vec![0, 8, 5474, 5475];
        let values: Vec<u32> = (0..4096).map(|i| (i % state_ids.len()) as u32).collect();
        let blocks = SectionPalette {
            bits: crate::chunk_nbt::block_state_palette_bits(state_ids.len()),
            entry_ids: state_ids.clone(),
            values: values.clone(),
            entry_count: 4096,
        };
        let biomes = plains_biomes_section();
        let mut bytes = Vec::new();
        write_section(&mut bytes, 4095, 0, &blocks, &biomes);
        let mut offset = 0;
        let (_, _, decoded, _) = read_section(&bytes, &mut offset);
        assert_eq!(decoded.entry_ids, state_ids);
        assert_eq!(decoded.values, values);
        assert_eq!(offset, bytes.len());
    }

    #[test]
    fn official_vanilla_chunk_fixture_contains_valid_global_state_ids() {
        let packet = include_bytes!("../../work/alignment/evidence/A03/vanilla_seed42_chunk00.bin");
        let mut offset = 8; // chunk x/z
        let _heightmaps = read_heightmaps(packet, &mut offset);
        let section_bytes = read_varint(packet, &mut offset) as usize;
        let section_end = offset + section_bytes;
        let mut saw_property_state = false;
        for section_index in 0..24 {
            let (_, _, blocks, _) = read_section(&packet[..section_end], &mut offset);
            for &state_id in &blocks.entry_ids {
                let block_id = crate::block_states::block_of_state(state_id)
                    .unwrap_or_else(|| panic!("vanilla section {section_index} has unknown state id {state_id}"));
                saw_property_state |= crate::state_props::state_values(state_id).is_some();
                assert!(crate::state_props::native_state_name(state_id).is_ok(),
                    "vanilla state {state_id} for block {block_id} must have a canonical name");
            }
        }
        assert_eq!(offset, section_end, "all official chunk section bytes must be consumed");
        assert!(saw_property_state, "fixture should include at least one multistate block entry");
    }
}
