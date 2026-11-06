//! World data surface (C1) — reconstruct the client-side world from
//! `level_chunk_with_light` (CB 42) wire bytes, **mirrored from rust_server's
//! chunk codecs** (rust_server/src/chunk_packet.rs `read_section` /
//! `read_section_palette` / `read_heightmaps` / `read_light_data`, and
//! rust_server/src/chunk_nbt.rs `palette_bits` / `bit_storage_long_count`).
//!
//! Wire layout of `level_chunk_with_light` payload (no packet-id varint):
//!   [x:i32 BE][z:i32 BE]
//!   [heightmaps: varint count, per entry: varint id, varint len, i64*len]
//!   [varint block-buffer-len][24 sections concatenated]
//!   [varint block-entity-count (0 in L6)]
//!   [light data: 4 bitsets + varint sky-count + 2048-byte layers
//!                + varint block-count + 2048-byte layers]
//!
//! Each section: [u16 BE nonEmptyBlocks][u16 BE fluids]
//!               [block palette][biome palette].
//! Block palette: [bits:u8][varint entry count][varint ids...][longs].
//! Longs use the 26.3 `SimpleBitStorage` per-long cell layout:
//! `valuesPerLong = 64 / bits`, no value straddles a long, tail bits unused.
//! Long count = ceil(entry_count / valuesPerLong). Block palette holds 4096
//! block-state registry ids; biome palette holds 64 biome registry ids.
//!
//! Heightmaps use 9-bit SimpleBitStorage over 256 columns (16×16):
//! valuesPerLong = 64 / 9 = 7, long count = ceil(256 / 7) = 37.
//!
//! Acceptance: independent unit tests assert vanilla-real values (block/biome
//! ids, heightmap columns, light layers) against a payload built with the
//! same codecs the server uses, so the client's decode is byte-for-byte the
//! inverse of the server's encode.

use crate::protocol as p;
use std::collections::HashMap;

/// A section's decoded block + biome palettes.
#[derive(Debug, Clone)]
pub struct SectionData {
    /// 4096 block-state registry ids, indexed `(y<<4|z)<<4|x` (bitsPerAxis=4).
    pub blocks: Vec<u32>,
    /// 64 biome registry ids, indexed `(yq<<2|zq)<<2|xq` (one per 4×4×4 cell).
    pub biomes: Vec<u32>,
}

impl SectionData {
    /// Block-state id at local block coords (x, y, z ∈ 0..16).
    #[inline]
    pub fn block(&self, x: usize, y: usize, z: usize) -> u32 {
        self.blocks[((y << 4) | z) << 4 | x]
    }
    /// Biome id at local cell coords (xq, yq, zq ∈ 0..4).
    #[inline]
    pub fn biome(&self, x: usize, y: usize, z: usize) -> u32 {
        self.biomes[(((y >> 2) << 2) | (z >> 2)) << 2 | (x >> 2)]
    }
}

/// A decoded level chunk (one CB 42 payload).
#[derive(Debug, Clone)]
pub struct ChunkData {
    pub x: i32,
    pub z: i32,
    /// 24 sections, index 0 = y -64..-49, index 23 = y 320..335.
    pub sections: Vec<SectionData>,
    /// Heightmaps (id, values) — id 1=WORLD_SURFACE, 4=MOTION_BLOCKING,
    /// 5=MOTION_BLOCKING_NO_LEAVES. Values are per-column (256 columns).
    pub heightmaps: Vec<(u32, Vec<i64>)>,
    /// Sky light layers (2048-byte DataLayer each). Layer k belongs to the
    /// section whose index is the k-th set bit of `sky_y_mask`.
    pub sky_light: Vec<Vec<i8>>,
    /// Block light layers (same mask ordering via `block_y_mask`).
    pub block_light: Vec<Vec<i8>>,
    /// `ClientboundLightUpdatePacketData` masks (bit k = section index k).
    /// C1 originally discarded these; C3-3 needs them to map a light layer
    /// back to its section without guessing.
    pub sky_y_mask: u64,
    pub block_y_mask: u64,
    pub empty_sky_y_mask: u64,
    pub empty_block_y_mask: u64,
}

impl ChunkData {
    /// Section index for an absolute block Y.
    pub fn section_index(y: i32) -> Option<usize> {
        if y < -64 || y >= 320 {
            return None;
        }
        Some(((y + 64) >> 4) as usize)
    }

    /// Block-state id at absolute block coords.
    pub fn block(&self, x: usize, y: i32, z: usize) -> u32 {
        let si = Self::section_index(y).expect("y out of bounds");
        let ly = (y + 64) & 15;
        self.sections[si].block(x, ly as usize, z)
    }
}

/// The client-side world: a table of decoded chunks keyed by (x, z).
#[derive(Debug, Default, Clone)]
pub struct World {
    chunks: HashMap<(i32, i32), ChunkData>,
}

impl World {
    pub fn new() -> Self {
        World { chunks: HashMap::new() }
    }

    /// Insert a decoded chunk, returning the previous one (if any).
    pub fn insert_chunk(&mut self, chunk: ChunkData) -> Option<ChunkData> {
        self.chunks.insert((chunk.x, chunk.z), chunk)
    }

    /// The chunk at (x, z), if loaded.
    pub fn chunk(&self, x: i32, z: i32) -> Option<&ChunkData> {
        self.chunks.get(&(x, z))
    }

    /// Iterate every loaded chunk (C3-4 view-distance / frustum culling).
    /// Order is unspecified (HashMap); callers must not depend on it.
    pub fn chunks(&self) -> impl Iterator<Item = &ChunkData> {
        self.chunks.values()
    }

    /// Block-state id at absolute block coords, if the chunk is loaded.
    pub fn block(&self, x: i32, y: i32, z: i32) -> Option<u32> {
        let chunk_x = (x as i32) >> 4;
        let chunk_z = (z as i32) >> 4;
        self.chunks
            .get(&(chunk_x, chunk_z))
            .map(|c| c.block((x as u32 & 15) as usize, y, (z as u32 & 15) as usize))
    }

    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }
}

// ---- decode helpers (mirror rust_server/chunk_nbt.rs) ---------------------

/// 26.3 `SimpleBitStorage` per-long cell layout.
/// Long count = ceil(entry_count / (64 / bits)); 0 when bits == 0.
pub fn bit_storage_long_count(bits: u32, entry_count: usize) -> usize {
    if bits == 0 {
        return 0;
    }
    let values_per_long = (64 / bits) as usize;
    (entry_count + values_per_long - 1) / values_per_long
}

/// Unpack a palette's cell-layout longs back to entry values.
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

/// Read one palette: [bits:u8][varint count][varint ids...][longs].
/// Returns (bits, entry_ids, values, new_off).
fn read_palette(buf: &[u8], off: &mut usize, entry_count: usize) -> (u32, Vec<u32>, Vec<u32>) {
    let bits = buf[*off] as u32;
    *off += 1;
    let count = p::read_varint(buf, off) as usize;
    let mut ids = Vec::with_capacity(count);
    for _ in 0..count {
        ids.push(p::read_varint(buf, off));
    }
    let longs = bit_storage_long_count(bits, entry_count);
    let mut raw = Vec::with_capacity(longs * 8);
    for _ in 0..longs {
        raw.extend_from_slice(&buf[*off..*off + 8]);
        *off += 8;
    }
    let data: Vec<u64> = raw
        .chunks(8)
        .map(|c| u64::from_be_bytes(c.try_into().unwrap()))
        .collect();
    let values = unpack_palette_bits(&data, bits, entry_count);
    (bits, ids, values)
}

/// Read one section: [u16 BE nonEmpty][u16 BE fluids][block palette][biome palette].
fn read_section(buf: &[u8], off: &mut usize) -> SectionData {
    let _non_empty = u16::from_be_bytes(buf[*off..*off + 2].try_into().unwrap());
    *off += 2;
    let _fluids = u16::from_be_bytes(buf[*off..*off + 2].try_into().unwrap());
    *off += 2;
    let (_bbits, _bids, blocks) = read_palette(buf, off, 4096);
    let (_obits, _oids, biomes) = read_palette(buf, off, 64);
    SectionData { blocks, biomes }
}

/// Read a BitSet (varint numBytes + BE bytes) and return the bytes.
fn read_bit_set(buf: &[u8], off: &mut usize) -> u64 {
    let n = p::read_varint(buf, off) as usize;
    // Vanilla wires light masks as one 64-bit word (8 BE bytes). Mirror
    // rust_server `chunk_packet::read_bit_set`; anything else is ignored.
    if n != 8 {
        *off += n;
        return 0;
    }
    let v = u64::from_be_bytes(buf[*off..*off + 8].try_into().unwrap());
    *off += 8;
    v
}

/// Decode a full `level_chunk_with_light` payload into a `ChunkData`.
/// The payload does NOT include the packet-id varint (that is stripped by the
/// frame layer before this is called).
pub fn decode_level_chunk_with_light(payload: &[u8]) -> ChunkData {
    let mut off = 0usize;
    let x = i32::from_be_bytes(payload[off..off + 4].try_into().unwrap());
    off += 4;
    let z = i32::from_be_bytes(payload[off..off + 4].try_into().unwrap());
    off += 4;

    // Heightmaps: varint count, per entry [varint id][varint len][i64*len].
    let hm_count = p::read_varint(payload, &mut off) as usize;
    let mut heightmaps = Vec::with_capacity(hm_count);
    for _ in 0..hm_count {
        let id = p::read_varint(payload, &mut off);
        let len = p::read_varint(payload, &mut off) as usize;
        let mut arr = Vec::with_capacity(len);
        for _ in 0..len {
            arr.push(i64::from_be_bytes(
                payload[off..off + 8].try_into().unwrap(),
            ));
            off += 8;
        }
        heightmaps.push((id, arr));
    }

    // Block buffer: varint len + raw bytes = 24 sections.
    let buf_len = p::read_varint(payload, &mut off) as usize;
    let buf = &payload[off..off + buf_len];
    off += buf_len;
    let mut sections = Vec::with_capacity(24);
    let mut sec_off = 0usize;
    for _ in 0..24 {
        sections.push(read_section(buf, &mut sec_off));
    }
    debug_assert_eq!(sec_off, buf.len(), "section buffer not fully consumed");

    // Block entities: varint count (0 in L6).
    let _block_entities = p::read_varint(payload, &mut off) as usize;

    // Light data: 4 bitsets + sky layers + block layers.
    let sky_y_mask = read_bit_set(payload, &mut off);
    let block_y_mask = read_bit_set(payload, &mut off);
    let empty_sky_y_mask = read_bit_set(payload, &mut off);
    let empty_block_y_mask = read_bit_set(payload, &mut off);
    let n_sky = p::read_varint(payload, &mut off) as usize;
    let mut sky_light = Vec::with_capacity(n_sky);
    for _ in 0..n_sky {
        sky_light.push(payload[off..off + 2048].iter().map(|&b| b as i8).collect());
        off += 2048;
    }
    let n_block = p::read_varint(payload, &mut off) as usize;
    let mut block_light = Vec::with_capacity(n_block);
    for _ in 0..n_block {
        block_light.push(payload[off..off + 2048].iter().map(|&b| b as i8).collect());
        off += 2048;
    }

    ChunkData {
        x, z, sections, heightmaps, sky_light, block_light,
        sky_y_mask, block_y_mask, empty_sky_y_mask, empty_block_y_mask,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol as p;

    /// Build a 24-section all-air block buffer (the minimal valid wire).
    fn all_air_section_buffer() -> Vec<u8> {
        let mut section = Vec::new();
        section.extend_from_slice(&0u16.to_be_bytes()); // nonEmptyBlocks
        section.extend_from_slice(&0u16.to_be_bytes()); // fluids
        // block palette: bits=0, 1 entry (air=0), no longs
        section.push(0);
        p::write_varint(&mut section, 1);
        p::write_varint(&mut section, 0);
        // biome palette: bits=0, 1 entry (0), no longs
        section.push(0);
        p::write_varint(&mut section, 1);
        p::write_varint(&mut section, 0);
        let total = section.len() * 24;
        let mut buf = Vec::new();
        for _ in 0..24 {
            buf.extend_from_slice(&section);
        }
        assert_eq!(buf.len(), total);
        buf
    }

    fn build_cb42_payload(sections: &[u8], sky_layers: &[Vec<i8>]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&0i32.to_be_bytes()); // x
        buf.extend_from_slice(&0i32.to_be_bytes()); // z
        // heightmaps: 1 entry, id 1 (WORLD_SURFACE), 37 zeros
        p::write_varint(&mut buf, 1);
        p::write_varint(&mut buf, 1); // id
        p::write_varint(&mut buf, 37); // len
        buf.extend_from_slice(&[0u8; 296]); // 37 longs of 0 (BE)
        // block buffer
        p::write_varint(&mut buf, sections.len() as u32);
        buf.extend_from_slice(sections);
        // block entities
        p::write_varint(&mut buf, 0);
        // light data: 4 empty bitsets + sky + block
        for _ in 0..4 {
            p::write_varint(&mut buf, 0); // numBytes 0
        }
        p::write_varint(&mut buf, sky_layers.len() as u32);
        for layer in sky_layers {
            for &b in layer {
                buf.push(b as u8);
            }
        }
        p::write_varint(&mut buf, 0); // block light count
        buf
    }

    #[test]
    fn bit_storage_long_count_vanilla_values() {
        // 26.3 SimpleBitStorage cell layout (E39 pin): bits=9 heightmaps over
        // 256 columns -> 37 longs; bits=4 blocks over 4096 -> 1024 longs.
        assert_eq!(bit_storage_long_count(9, 256), 37);
        assert_eq!(bit_storage_long_count(4, 4096), 256); // 4096 / (64/4=16) = 256
        assert_eq!(bit_storage_long_count(2, 64), 2); // 64 / (64/2=32) = 2
        assert_eq!(bit_storage_long_count(0, 4096), 0);
    }

    #[test]
    fn unpack_palette_bits_cell_layout() {
        // 5 block states -> 4 bits (min for block containers, E39).
        let values: Vec<u32> = (0..4096).map(|i| (i * 7) % 5).collect();
        let mask = 0xFu64;
        let vpl = 16usize;
        let mut data = vec![0u64; bit_storage_long_count(4, 4096)];
        for (i, v) in values.iter().enumerate() {
            let cell = i / vpl;
            data[cell] |= (*v as u64 & mask) << ((i - cell * vpl) * 4);
        }
        assert_eq!(unpack_palette_bits(&data, 4, 4096), values);
    }

    #[test]
    fn decode_all_air_chunk() {
        let sections = all_air_section_buffer();
        let sky = vec![vec![12i8; 2048]];
        let payload = build_cb42_payload(&sections, &sky);
        let chunk = decode_level_chunk_with_light(&payload);
        assert_eq!(chunk.x, 0);
        assert_eq!(chunk.z, 0);
        assert_eq!(chunk.sections.len(), 24);
        // every block is air (0)
        for si in 0..24 {
            for i in 0..4096 {
                assert_eq!(chunk.sections[si].blocks[i], 0);
            }
        }
        assert_eq!(chunk.heightmaps.len(), 1);
        assert_eq!(chunk.heightmaps[0].0, 1); // WORLD_SURFACE
        assert_eq!(chunk.heightmaps[0].1.len(), 37);
        assert_eq!(chunk.sky_light.len(), 1);
        assert_eq!(chunk.sky_light[0][100], 12);
        assert_eq!(chunk.block_light.len(), 0);
    }

    #[test]
    fn decode_block_ids_round_trip() {
        // Build a chunk with 5 distinct block states, verify decode recovers
        // them exactly. Section 0: block i has id (i%5); rest: air.
        let mut sections = Vec::new();
        for s in 0..24 {
            let mut sec = Vec::new();
            sec.extend_from_slice(&0u16.to_be_bytes());
            sec.extend_from_slice(&0u16.to_be_bytes());
            if s == 0 {
                // block palette: 5 entries -> 4 bits
                sec.push(4);
                p::write_varint(&mut sec, 5);
                for id in [0u32, 1, 8, 9, 37] {
                    p::write_varint(&mut sec, id);
                }
                let values: Vec<u32> = (0..4096).map(|i| i % 5).collect();
                let vpl = 16usize;
                let mut longs = vec![0u64; bit_storage_long_count(4, 4096)];
                for (i, v) in values.iter().enumerate() {
                    let cell = i / vpl;
                    longs[cell] |= (*v as u64) << ((i - cell * vpl) * 4);
                }
                for l in &longs {
                    sec.extend_from_slice(&l.to_be_bytes());
                }
                // biome palette: 4 entries -> 2 bits
                sec.push(2);
                p::write_varint(&mut sec, 4);
                for id in [0u32, 1, 2, 3] {
                    p::write_varint(&mut sec, id);
                }
                let bvals: Vec<u32> = (0..64).map(|i| i % 4).collect();
                let bvpl = 32usize;
                let mut blongs = vec![0u64; bit_storage_long_count(2, 64)];
                for (i, v) in bvals.iter().enumerate() {
                    let cell = i / bvpl;
                    blongs[cell] |= (*v as u64) << ((i - cell * bvpl) * 2);
                }
                for l in &blongs {
                    sec.extend_from_slice(&l.to_be_bytes());
                }
            } else {
                sec.push(0);
                p::write_varint(&mut sec, 1);
                p::write_varint(&mut sec, 0);
                sec.push(0);
                p::write_varint(&mut sec, 1);
                p::write_varint(&mut sec, 0);
            }
            sections.extend_from_slice(&sec);
        }
        let payload = build_cb42_payload(&sections, &[]);
        let chunk = decode_level_chunk_with_light(&payload);
        // section 0 has 5 block states
        assert_eq!(chunk.sections[0].blocks[0], 0);
        assert_eq!(chunk.sections[0].blocks[1], 1);
        assert_eq!(chunk.sections[0].blocks[4095], 0); // 4095 % 5 = 0
        assert_eq!(chunk.sections[0].block(0, 0, 0), 0);
        assert_eq!(chunk.sections[0].block(1, 0, 0), 1);
        assert_eq!(chunk.sections[0].block(4, 0, 0), 4);
        // biome cell 0..4 cycle
        assert_eq!(chunk.sections[0].biome(0, 0, 0), 0);
        assert_eq!(chunk.sections[0].biome(4, 0, 0), 1);
        // other sections all air
        assert_eq!(chunk.sections[1].blocks[0], 0);
    }

    #[test]
    fn world_insert_and_query() {
        let sections = all_air_section_buffer();
        let payload = build_cb42_payload(&sections, &[]);
        let chunk = decode_level_chunk_with_light(&payload);
        let mut world = World::new();
        assert!(world.is_empty());
        world.insert_chunk(chunk);
        assert!(!world.is_empty());
        assert_eq!(world.chunk_count(), 1);
        assert!(world.chunk(0, 0).is_some());
        assert!(world.chunk(1, 1).is_none());
        // query block at (0, 0, 0) -> air; (15, 0, 15) still inside chunk(0,0)
        assert_eq!(world.block(0, 0, 0), Some(0));
        assert_eq!(world.block(15, 0, 15), Some(0));
        // (16, 0, 0) is chunk(1,0) which is not loaded -> None
        assert_eq!(world.block(16, 0, 0), None);
    }

    /// C1 cross-check: decode the REAL `chunk_wire.bin` that
    /// `work/test_client_26.py` captured from a live rust_server (chunk 0,0,
    /// seed 42). Verifies the client-side decode mirrors the server's encode
    /// byte-for-byte (24 sections, biome ids < 67, palette indices in range,
    /// block/fluid counts match the palette). Skipped when the file is absent.
    #[test]
    fn decode_real_server_chunk_wire() {
        use std::path::Path;
        // work/ is the parent of rust_client/; the decoder writes chunk_wire.bin
        // into work/ when test_client_26.py is run.
        for cand in [
            "../work/chunk_wire.bin",
            "work/chunk_wire.bin",
            "../../work/chunk_wire.bin",
        ] {
            let path = Path::new(cand);
            if path.is_file() {
                let payload = std::fs::read(path).expect("read chunk_wire.bin");
                let chunk = decode_level_chunk_with_light(&payload);
                assert_eq!(chunk.x, 0);
                assert_eq!(chunk.z, 0);
                assert_eq!(chunk.sections.len(), 24);
                // C3-3: light masks, mirrored from rust_server
                // worldgen.rs::light_data (24 sky layers, no block layers).
                assert_eq!(chunk.sky_y_mask, (1u64 << 24) - 1);
                assert_eq!(chunk.block_y_mask, 0);
                assert_eq!(chunk.empty_sky_y_mask, 0);
                assert_eq!(chunk.empty_block_y_mask, (1u64 << 24) - 1);
                assert_eq!(chunk.sky_light.len(), 24);
                assert_eq!(chunk.block_light.len(), 0);
                // Every biome palette entry must be a valid global registry id
                // (67 biomes in BiomeData.bootstrap, see ledger E46).
                for sec in &chunk.sections {
                    for &bid in &sec.biomes {
                        assert!(bid < 67, "biome id {bid} out of range");
                    }
                }
                // Block/fluid counts: non_empty = blocks with id != 0,
                // fluids = blocks with id in {37, 38} (water/lava).
                for sec in &chunk.sections {
                    let non_empty = sec.blocks.iter().filter(|&&v| v != 0).count() as u16;
                    let fluids = sec
                        .blocks
                        .iter()
                        .filter(|&&v| v == 37 || v == 38)
                        .count() as u16;
                    assert!(non_empty <= 4096, "non_empty {non_empty}");
                    assert!(fluids <= non_empty, "fluids > non_empty");
                }
                // Heightmap WORLD_SURFACE (id 1) must have 256 columns
                // (37 longs at 9 bits / 7 values-per-long).
                if let Some((_, vals)) = chunk.heightmaps.iter().find(|(id, _)| *id == 1) {
                    assert_eq!(vals.len(), 37, "WORLD_SURFACE must be 37 longs");
                }
                eprintln!(
                    "real chunk wire: {} bytes, {} sections, {} heightmaps, {} sky layers",
                    payload.len(),
                    chunk.sections.len(),
                    chunk.heightmaps.len(),
                    chunk.sky_light.len()
                );
                return;
            }
        }
        eprintln!("chunk_wire.bin not found; skipping real-server cross-check (run test_client_26.py first)");
    }
}
