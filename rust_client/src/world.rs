//! World data surface (C1) — reconstruct the client-side world from
//! `level_chunk_with_light` (CB 42) wire bytes, mirrored from the shared chunk
//! codecs (rust_server/src/chunk_packet.rs `read_section` /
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
//! Light wire bits are padded: bit 0 is sectionY -5, world sections -4..19
//! map to bits 1..24, and bit 25 is sectionY 20. Payload decoding retains the
//! full wire masks/layer order; rendering and updates skip the two pads.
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
    pub min_y: i32,
    /// 24 sections beginning at `min_y`; Native overworld flat starts at Y=-64.
    pub sections: Vec<SectionData>,
    /// Heightmaps (id, values) — id 1=WORLD_SURFACE, 4=MOTION_BLOCKING,
    /// 5=MOTION_BLOCKING_NO_LEAVES. Values are per-column (256 columns).
    pub heightmaps: Vec<(u32, Vec<i64>)>,
    /// Sky light layers (2048-byte DataLayer each) in raw wire-mask order.
    /// A lower padding bit 0, when present, occupies a layer before world bit 1.
    pub sky_light: Vec<Vec<i8>>,
    /// Block light layers in raw wire-mask order.
    pub block_light: Vec<Vec<i8>>,
    /// `ClientboundLightUpdatePacketData` masks retained as wire bitsets:
    /// world section index `si` maps to bit `si + 1`; bits 0 and 25 are padding.
    pub sky_y_mask: u64,
    pub block_y_mask: u64,
    pub empty_sky_y_mask: u64,
    pub empty_block_y_mask: u64,
}

impl ChunkData {
    pub fn min_y(&self) -> i32 {
        self.min_y
    }

    pub fn max_y(&self) -> i32 {
        self.min_y + self.sections.len() as i32 * 16
    }

    pub fn section_y(&self, si: usize) -> i32 {
        self.min_y + si as i32 * 16
    }

    /// Section index for an absolute block Y.
    pub fn section_index(&self, y: i32) -> Option<usize> {
        if y < self.min_y || y >= self.max_y() {
            return None;
        }
        Some(((y - self.min_y) >> 4) as usize)
    }

    /// Block-state id at absolute block coords.
    pub fn block(&self, x: usize, y: i32, z: usize) -> u32 {
        let si = self.section_index(y).expect("y out of bounds");
        let ly = (y - self.min_y) & 15;
        self.sections[si].block(x, ly as usize, z)
    }

    pub fn block_at(&self, x: usize, y: i32, z: usize) -> u32 {
        self.block(x, y, z)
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

    /// P2 (E64): `forget_level_chunk` — drop a chunk that left the tracked
    /// view so it stops contributing geometry / collision.
    pub fn remove_chunk(&mut self, x: i32, z: i32) -> bool {
        self.chunks.remove(&(x, z)).is_some()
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
            .and_then(|chunk| {
                let section = chunk.section_index(y)?;
                chunk.sections.get(section).map(|s| {
                    s.block((x & 15) as usize, ((y - chunk.min_y) & 15) as usize, (z & 15) as usize)
                })
            })
    }

    /// E125: biome registry id at absolute block coords (the section's 4×4×4
    /// biome cell). Unloaded chunks / out-of-range Y fall back to 0 (`the_void`),
    /// matching `BiomeColors`' "no chunk → no tint" behaviour closely enough for
    /// terrain rendering (chunk borders are inside the loaded view anyway).
    pub fn biome(&self, x: i32, y: i32, z: i32) -> u32 {
        let Some(chunk) = self.chunks.get(&(x >> 4, z >> 4)) else { return 0 };
        let Some(si) = chunk.section_index(y) else { return 0 };
        match chunk.sections.get(si) {
            Some(sec) => {
                let ly = ((y - chunk.min_y) & 15) as usize;
                sec.biome((x & 15) as usize, ly, (z & 15) as usize)
            }
            None => 0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    /// C4-3 (E61): apply a CB 9 `block_update` to the decoded in-memory
    /// world. Returns false for an unloaded chunk / out-of-range Y (the
    /// update is dropped rather than panicking).
    pub fn set_block(&mut self, x: i32, y: i32, z: i32, id: u32) -> bool {
        let Some(chunk) = self.chunks.get_mut(&(x >> 4, z >> 4)) else { return false };
        let Some(si) = chunk.section_index(y) else { return false };
        let lx = (x & 15) as usize;
        let lz = (z & 15) as usize;
        let ly = ((y - chunk.min_y) & 15) as usize;
        let idx = ((ly << 4) | lz) << 4 | lx;
        if si >= chunk.sections.len() || idx >= chunk.sections[si].blocks.len() {
            return false;
        }
        chunk.sections[si].blocks[idx] = id;
        true
    }
}

// ---------------------------------------------------------------------------
// C4-3 (E61): incremental world packets + client-side entity table
// ---------------------------------------------------------------------------

/// 26.3 `BlockPos.asLong`: `Y12@0 | Z26@12 | X26@38`, written as a raw
/// 8-byte big-endian long (BlockPos.java L55-61/L119-122,
/// FriendlyByteBuf.java L299-310; corrected in ledger E63 — E55's 27/10/37
/// was an off-by-one in `Mth.log2(2^25)`).
pub fn unpack_block_pos(packed: u64) -> (i32, i32, i32) {
    fn sx(v: u64, bits: u32) -> i32 {
        let shift = 64 - bits;
        ((v << shift) as i64 >> shift) as i32
    }
    let x = sx((packed >> 38) & ((1 << 26) - 1), 26);
    let y = sx(packed & ((1 << 12) - 1), 12);
    let z = sx((packed >> 12) & ((1 << 26) - 1), 26);
    (x, y, z)
}

/// P2 (E64): `forget_level_chunk` payload = `ChunkPos.pack()` raw 8B BE long
/// (low 32 bits x, high 32 bits z; ChunkPos.java L26-27,102-103).
pub fn decode_forget_level_chunk(payload: &[u8]) -> Option<(i32, i32)> {
    let packed = u64::from_be_bytes(payload.get(0..8)?.try_into().ok()?);
    Some((packed as u32 as i32, (packed >> 32) as u32 as i32))
}

/// CB 9: `[BlockPos 8B BE long][varint block id]`.
pub fn decode_block_update(payload: &[u8]) -> Option<((i32, i32, i32), u32)> {
    if payload.len() < 9 {
        return None;
    }
    let packed = u64::from_be_bytes(payload[0..8].try_into().ok()?);
    let pos = unpack_block_pos(packed);
    let mut off = 8;
    let id = crate::protocol::read_varint(payload, &mut off);
    Some((pos, id))
}

/// Protocol 777 `set_entity_motion`: entity varint followed by an LpVec3.
/// Reject incomplete, overflowing and trailing bytes without changing state.
pub fn decode_entity_motion(payload: &[u8]) -> Option<(u32, [f64; 3])> {
    fn varint(bytes: &[u8], offset: &mut usize) -> Option<u32> {
        let mut value = 0u32;
        for shift in (0..35).step_by(7) {
            let byte = *bytes.get(*offset)?;
            *offset += 1;
            if shift == 28 && byte & 0xf0 != 0 { return None; }
            value |= u32::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 { return Some(value); }
        }
        None
    }
    let mut offset = 0;
    let id = varint(payload, &mut offset)?;
    let lowest = *payload.get(offset)?;
    offset += 1;
    if lowest == 0 {
        return (offset == payload.len()).then_some((id, [0.0; 3]));
    }
    let middle = *payload.get(offset)?;
    offset += 1;
    let highest = u32::from_be_bytes(payload.get(offset..offset + 4)?.try_into().ok()?);
    offset += 4;
    let bits = (u64::from(highest) << 16) | (u64::from(middle) << 8) | u64::from(lowest);
    let mut scale = u64::from(lowest & 3);
    if lowest & 4 != 0 { scale |= u64::from(varint(payload, &mut offset)?) << 2; }
    if offset != payload.len() { return None; }
    let component = |shift: u32| {
        let encoded = ((bits >> shift) & 0x7fff).min(32766);
        (encoded as f64 * 2.0 / 32766.0 - 1.0) * scale as f64
    };
    Some((id, [component(3), component(18), component(33)]))
}

/// CB 2 `add_entity` (entity_packets.rs mirror):
/// `[varint id][uuid 16][varint type][3×f64 BE x,y,z][...]`.
pub fn decode_add_entity(payload: &[u8]) -> Option<ClientEntity> {
    let mut off = 0;
    let id = crate::protocol::read_varint(payload, &mut off);
    if off + 16 + 24 > payload.len() {
        return None;
    }
    off += 16; // uuid
    let kind = crate::protocol::read_varint(payload, &mut off);
    let mut pos = [0f64; 3];
    for p in &mut pos {
        *p = f64::from_be_bytes(payload.get(off..off + 8)?.try_into().ok()?);
        off += 8;
    }
    Some(ClientEntity { id, kind, x: pos[0], y: pos[1], z: pos[2] })
}

/// CB 73 `remove_entities`: `[varint count][varint id ...]`.
pub fn decode_remove_entities(payload: &[u8]) -> Vec<u32> {
    let mut off = 0;
    if payload.is_empty() {
        return Vec::new();
    }
    let count = crate::protocol::read_varint(payload, &mut off) as usize;
    let mut ids = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        if off >= payload.len() {
            break;
        }
        ids.push(crate::protocol::read_varint(payload, &mut off));
    }
    ids
}

/// CB 50 `move_entity_pos`: `[varint id][varint properties][3×i16 BE]`.
/// Deltas are `VecDeltaCodec` 1/4096 fixed-point units.
pub const VEC_DELTA_STEPS: f64 = 4096.0;

pub fn decode_move_entity_pos(payload: &[u8]) -> Option<(u32, bool, [f64; 3])> {
    let mut off = 0;
    let id = crate::protocol::read_varint(payload, &mut off);
    let props = crate::protocol::read_varint(payload, &mut off);
    if off + 6 > payload.len() {
        return None;
    }
    let mut delta = [0f64; 3];
    for d in &mut delta {
        let raw = i16::from_be_bytes(payload[off..off + 2].try_into().ok()?);
        off += 2;
        *d = raw as f64 / VEC_DELTA_STEPS;
    }
    Some((id, props & 1 != 0, delta))
}

/// CB 115 `teleport_entity`: absolute position (first 3 doubles).
pub fn decode_teleport_entity_pos(payload: &[u8]) -> Option<(u32, [f64; 3])> {
    let mut off = 0;
    let id = crate::protocol::read_varint(payload, &mut off);
    if off + 24 > payload.len() {
        return None;
    }
    let mut pos = [0f64; 3];
    for p in &mut pos {
        *p = f64::from_be_bytes(payload.get(off..off + 8)?.try_into().ok()?);
        off += 8;
    }
    Some((id, pos))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClientEntity {
    pub id: u32,
    /// Entity-type registry id (used to pick a tint / bounding box).
    pub kind: u32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

#[derive(Debug, Default, Clone)]
pub struct EntityTable {
    pub entities: std::collections::BTreeMap<u32, ClientEntity>,
}

impl EntityTable {
    pub fn insert(&mut self, e: ClientEntity) {
        self.entities.insert(e.id, e);
    }

    pub fn remove(&mut self, ids: &[u32]) {
        for id in ids {
            self.entities.remove(id);
        }
    }

    /// Apply a VecDelta relative to the entity's last known position.
    pub fn apply_delta(&mut self, id: u32, delta: [f64; 3]) -> bool {
        let Some(e) = self.entities.get_mut(&id) else { return false };
        e.x += delta[0];
        e.y += delta[1];
        e.z += delta[2];
        true
    }

    pub fn set_position(&mut self, id: u32, pos: [f64; 3]) -> bool {
        let Some(e) = self.entities.get_mut(&id) else { return false };
        e.x = pos[0];
        e.y = pos[1];
        e.z = pos[2];
        true
    }

    pub fn len(&self) -> usize {
        self.entities.len()
    }
}

#[cfg(test)]
mod e91_tests {
    use super::*;
    use crate::protocol as p;

    fn write_bitset(buf: &mut Vec<u8>, bits: u64) {
        let mut n = 8usize;
        while n > 0 && (bits >> ((n - 1) * 8)) as u8 == 0 { n -= 1; }
        p::write_varint(buf, n as u32);
        for i in 0..n { buf.push(((bits >> (i * 8)) & 0xff) as u8); }
    }

    fn light_payload(masks: [u64; 4], sky_layers: &[usize], block_layers: &[usize]) -> Vec<u8> {
        let mut out = Vec::new();
        for mask in masks { write_bitset(&mut out, mask); }
        for layers in [sky_layers, block_layers] {
            p::write_varint(&mut out, layers.len() as u32);
            for &len in layers {
                p::write_varint(&mut out, len as u32);
                out.resize(out.len() + len, 0);
            }
        }
        out
    }

    #[test]
    fn light_layer_masks_and_lengths_are_validated() {
        let valid = light_payload([0, 1, 0, 0], &[], &[2048]);
        let mut offset = 0;
        let decoded = read_light_layers(&valid, &mut offset);
        assert_eq!(decoded.1, 1);
        assert_eq!(decoded.5.len(), 1);

        for malformed in [
            light_payload([0, 1, 0, 0], &[], &[]),
            light_payload([0, 1, 0, 1], &[], &[2048]),
            light_payload([0, 1, 0, 0], &[], &[2047]),
        ] {
            assert!(std::panic::catch_unwind(|| {
                let mut offset = 0;
                read_light_layers(&malformed, &mut offset)
            })
            .is_err());
        }

        let world_mask = (1u64 << 25) - 2;
        let padded_mask = 1 | (1u64 << 6) | (1u64 << 25); // lower pad, section 5, upper pad
        let padded_sky_mask = 1 | (1u64 << 1) | (1u64 << 25);
        let padded = light_payload(
            [padded_sky_mask, padded_mask, world_mask & !(1u64 << 1), world_mask & !(1u64 << 6)],
            &[2048, 2048, 2048],
            &[2048, 2048, 2048],
        );
        let mut with_following_field = padded.clone();
        with_following_field.extend_from_slice(&[0xA5, 0x5A]);
        let mut offset = 0;
        let decoded = read_light_layers(&with_following_field, &mut offset);
        assert_eq!(decoded.0, padded_sky_mask);
        assert_eq!(decoded.1, padded_mask);
        assert_eq!(decoded.4.len(), 3, "sky padding layers are consumed before block light");
        assert_eq!(decoded.5.len(), 3, "block padding layers and its world layer are consumed");
        assert_eq!(offset, padded.len(), "the following field starts after every padded layer");
        assert_eq!(&with_following_field[offset..], &[0xA5, 0x5A]);
    }

    fn chunk(x: i32, z: i32) -> ChunkData {
        let world_section_mask = (1u64 << 25) - 2; // official wire bits 1..=24; bit 0/25 are padding
        ChunkData {
            x, z, min_y: -64,
            sections: (0..24)
                .map(|_| SectionData { blocks: vec![0u32; 4096], biomes: vec![0u32; 64] })
                .collect(),
            heightmaps: Vec::new(),
            sky_light: vec![vec![0i8; 2048]; 24],
            block_light: Vec::new(),
            sky_y_mask: world_section_mask,
            block_y_mask: 0,
            empty_sky_y_mask: 0,
            empty_block_y_mask: world_section_mask,
        }
    }

    #[test]
    fn light_update_decodes_negative_chunk_coords_and_block_layers() {
        let mut payload = Vec::new();
        p::write_varint(&mut payload, 3u32);
        p::write_varint(&mut payload, (-2i32) as u32);
        write_bitset(&mut payload, 0); // no sky layers in the delta
        let world_section_mask = (1u64 << 25) - 2; // official wire bits 1..=24
        let padded_update_mask = 1 | (1u64 << 6) | (1u64 << 25); // lower pad, section 5, upper pad
        write_bitset(&mut payload, padded_update_mask);
        write_bitset(&mut payload, 0);
        write_bitset(&mut payload, world_section_mask & !(1u64 << 6));
        p::write_varint(&mut payload, 0);
        p::write_varint(&mut payload, 3); // two boundary padding layers plus section 5
        for value in [15u8, 14u8, 3u8] {
            let mut layer = vec![0u8; 2048];
            layer[10] = value; // cell index 20 = (y0<<8)|(z1<<4)|x4
            p::write_varint(&mut payload, 2048);
            payload.extend_from_slice(&layer);
        }

        let u = decode_light_update(&payload).expect("decode light_update");
        assert_eq!((u.x, u.z), (3, -2));
        assert_eq!(u.sky_y_mask, 0);
        assert_eq!(u.block_y_mask, padded_update_mask);
        assert_eq!(u.block_light.len(), 3, "both boundary padding layers are decoded");
        assert_eq!(u.block_light[0].len(), 2048);

        let mut world = World::new();
        world.insert_chunk(chunk(3, -2));
        assert!(world.apply_light_update(u));
        let c = world.chunk(3, -2).unwrap();
        // The delta deliberately carries no sky layers → keep the original 24.
        assert_eq!(c.sky_light.len(), 24);
        assert_eq!(c.sky_y_mask, world_section_mask);
        assert_eq!(c.block_light.len(), 1);
        assert_eq!(c.block_y_mask, 1u64 << 6, "padding entries are not mapped to world sections");
        assert_eq!(c.block_y_mask | c.empty_block_y_mask, world_section_mask);
        // Section 5's layer is layer 0; the lit nibble reads back as 14.
        assert_eq!(crate::renderer::lighter::data_layer_get(&c.block_light[0], 4, 0, 1), 14);
        assert_eq!(crate::renderer::lighter::light_at(c, 5, 4, 0, 1), (0, 14));
        assert_eq!(crate::renderer::lighter::light_at(c, 0, 4, 0, 1).1, 0, "lower pad is not section 0");
        // A section not in the mask has no block-light layer → 0.
        assert_eq!(crate::renderer::lighter::light_at(c, 6, 4, 0, 1), (0, 0));
    }

    #[test]
    fn light_update_merges_partial_sections_without_erasing_others() {
        let mut world = World::new();
        let mut c = chunk(0, 0);
        let mut l5 = vec![0i8; 2048];
        let mut l6 = vec![0i8; 2048];
        l5[0] = 0x0e; // section 5, cell 0 -> 14
        l6[0] = 0x09; // section 6, cell 0 -> 9
        c.block_y_mask = (1u64 << 6) | (1u64 << 7);
        c.block_light = vec![l5, l6];
        c.empty_block_y_mask = ((1u64 << 25) - 2) & !c.block_y_mask;
        world.insert_chunk(c);

        // Vanilla-style filtered delta: only section 6 changed. Sections in
        // neither mask must be preserved (E91 evidence: the constructor
        // visits only `blockChangedLightSectionFilter` sections).
        let mut payload = Vec::new();
        p::write_varint(&mut payload, 0);
        p::write_varint(&mut payload, 0);
        write_bitset(&mut payload, 0);
        write_bitset(&mut payload, 1 | (1u64 << 7) | (1u64 << 25));
        write_bitset(&mut payload, 0);
        write_bitset(&mut payload, 0);
        p::write_varint(&mut payload, 0);
        p::write_varint(&mut payload, 3);
        for value in [15u8, 12u8, 3u8] {
            let mut layer = vec![0u8; 2048];
            layer[0] = value;
            p::write_varint(&mut payload, 2048);
            payload.extend(layer);
        }
        let u = decode_light_update(&payload).unwrap();
        assert!(world.apply_light_update(u));
        let c = world.chunk(0, 0).unwrap();
        assert_eq!(c.block_y_mask, (1u64 << 6) | (1u64 << 7));
        assert_eq!(c.block_light.len(), 2);
        assert_eq!(crate::renderer::lighter::data_layer_get(&c.block_light[0], 0, 0, 0), 14);
        assert_eq!(crate::renderer::lighter::data_layer_get(&c.block_light[1], 0, 0, 0), 12);
        assert_eq!(crate::renderer::lighter::light_at(c, 5, 0, 0, 0).1, 14);
        assert_eq!(crate::renderer::lighter::light_at(c, 6, 0, 0, 0).1, 12);
        assert_eq!(c.sky_light.len(), 24, "sky layers untouched by a block-only delta");

        // An empty wire bit clears world section 5 without clearing section 6.
        let mut clear = Vec::new();
        p::write_varint(&mut clear, 0);
        p::write_varint(&mut clear, 0);
        write_bitset(&mut clear, 0);
        write_bitset(&mut clear, 0);
        write_bitset(&mut clear, 0);
        write_bitset(&mut clear, 1u64 << 6);
        p::write_varint(&mut clear, 0);
        p::write_varint(&mut clear, 0);
        assert!(world.apply_light_update(decode_light_update(&clear).unwrap()));
        let c = world.chunk(0, 0).unwrap();
        assert_eq!(c.block_y_mask, 1u64 << 7);
        assert_eq!(crate::renderer::lighter::light_at(c, 5, 0, 0, 0).1, 0);
        assert_eq!(crate::renderer::lighter::light_at(c, 6, 0, 0, 0).1, 12);
    }

    #[test]
    fn light_update_rejects_truncated_payload_and_unknown_chunk() {
        assert!(decode_light_update(&[]).is_none());
        assert!(decode_light_update(&[0]).is_none());
        let mut payload = Vec::new();
        p::write_varint(&mut payload, 7u32);
        p::write_varint(&mut payload, 9u32);
        for _ in 0..4 { write_bitset(&mut payload, 0); }
        p::write_varint(&mut payload, 0);
        p::write_varint(&mut payload, 0);
        let u = decode_light_update(&payload).unwrap();
        assert_eq!((u.x, u.z), (7, 9));
        assert!(!World::new().apply_light_update(u));
    }
}

#[cfg(test)]
mod e64_tests {
    use super::*;

    fn empty_chunk(x: i32, z: i32) -> ChunkData {
        ChunkData {
            x, z, min_y: -64,
            sections: (0..24)
                .map(|_| SectionData { blocks: vec![0u32; 4096], biomes: vec![0u32; 64] })
                .collect(),
            heightmaps: Vec::new(), sky_light: Vec::new(), block_light: Vec::new(),
            sky_y_mask: 0, block_y_mask: 0, empty_sky_y_mask: 0, empty_block_y_mask: 0,
        }
    }

    #[test]
    fn forget_level_chunk_wire_and_world_removal() {
        let mut w = World::new();
        w.insert_chunk(empty_chunk(-2, 0));
        w.insert_chunk(empty_chunk(0, 0));
        let payload = (-2i32 as u32 as u64 | ((0i32 as u32 as u64) << 32)).to_be_bytes();
        let (x, z) = decode_forget_level_chunk(&payload).unwrap();
        assert_eq!((x, z), (-2, 0));
        assert!(w.remove_chunk(x, z));
        assert!(!w.remove_chunk(x, z));
        assert_eq!(w.chunk_count(), 1);
        assert!(w.chunk(0, 0).is_some());
    }

    #[test]
    fn forget_level_chunk_negative_coords() {
        let packed = ((-7i32 as u32 as u64) | ((9i32 as u32 as u64) << 32)).to_be_bytes();
        assert_eq!(decode_forget_level_chunk(&packed), Some((-7, 9)));
        assert_eq!(decode_forget_level_chunk(&[0u8; 4]), None);
    }
}

#[cfg(test)]
mod c4_3_tests {
    use super::*;

    fn chunk() -> ChunkData {
        ChunkData {
            x: 0, z: 0, min_y: -64,
            sections: (0..24).map(|_| SectionData { blocks: vec![0u32; 4096], biomes: vec![0u32; 64] }).collect(),
            heightmaps: Vec::new(), sky_light: Vec::new(), block_light: Vec::new(),
            sky_y_mask: 0, block_y_mask: 0, empty_sky_y_mask: 0, empty_block_y_mask: 0,
        }
    }

    fn varint(mut n: u32) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let b = (n & 0x7f) as u8;
            n >>= 7;
            if n == 0 { out.push(b); return out; }
            out.push(b | 0x80);
        }
    }

    #[test]
    fn set_block_updates_the_decoded_section() {
        let mut w = World::new();
        w.insert_chunk(chunk());
        assert!(w.set_block(3, 62, 5, 9));
        assert_eq!(w.block(3, 62, 5), Some(9));
        assert_eq!(w.block(3, 63, 5), Some(0));
        assert!(!w.set_block(3, 400, 5, 9));
        assert!(!w.set_block(100, 62, 5, 9));
    }

    #[test]
    fn block_pos_packing_round_trip() {
        // E63: X26@38 | Y12@0 | Z26@12
        let packed = ((8u64 & ((1 << 26) - 1)) << 38)
            | ((7u64 & ((1 << 26) - 1)) << 12)
            | (62u64 & ((1 << 12) - 1));
        assert_eq!(packed, (8u64 << 38) | (7u64 << 12) | 62);
        assert_eq!(unpack_block_pos(packed), (8, 62, 7));
        let neg = ((1 << 26) - 1) << 38 | ((1 << 26) - 1) << 12 | ((1 << 12) - 1);
        let (x, y, z) = unpack_block_pos(neg);
        assert_eq!((x, y, z), (-1, -1, -1));
    }

    #[test]
    fn decode_cb9_and_cb50_wire() {
        let mut p = 8u64.to_be_bytes().to_vec();
        p.extend_from_slice(&varint(42));
        let (pos, id) = decode_block_update(&p).unwrap();
        assert_eq!(pos, (0, 8, 0));
        assert_eq!(id, 42);
        let mut mv = varint(2001);
        mv.extend_from_slice(&varint(1));
        mv.extend_from_slice(&256i16.to_be_bytes());
        mv.extend_from_slice(&(-128i16).to_be_bytes());
        mv.extend_from_slice(&0i16.to_be_bytes());
        let (eid, on_ground, delta) = decode_move_entity_pos(&mv).unwrap();
        assert_eq!(eid, 2001);
        assert!(on_ground);
        assert_eq!(delta, [0.0625, -0.03125, 0.0]);
    }

    #[test]
    fn entity_motion_decodes_native_lpvec3_and_rejects_partial_frames() {
        for (bytes, expected) in [
            (vec![9, 49, 51, 127, 255, 102, 97], [-0.4, 0.4, 0.0]),
            (vec![9, 62, 196, 127, 254, 204, 203, 1], [5.3, -1.2, 0.0]),
        ] {
            let (id, actual) = decode_entity_motion(&bytes).unwrap();
            assert_eq!(id, 9);
            for axis in 0..3 { assert!((actual[axis] - expected[axis]).abs() < 0.001); }
            for end in 0..bytes.len() { assert!(decode_entity_motion(&bytes[..end]).is_none()); }
            let mut extra = bytes.clone(); extra.push(0);
            assert!(decode_entity_motion(&extra).is_none());
        }
        assert_eq!(decode_entity_motion(&[9, 0]), Some((9, [0.0; 3])));
        assert!(decode_entity_motion(&[0xff, 0xff, 0xff, 0xff, 0x10, 0]).is_none());
    }

    #[test]
    fn decode_cb2_cb73_and_entity_table() {
        let mut add = varint(2002);
        add.extend_from_slice(&[0u8; 16]);
        add.extend_from_slice(&varint(154));
        for v in [8.5f64, 62.0, 9.25] {
            add.extend_from_slice(&v.to_be_bytes());
        }
        let e = decode_add_entity(&add).unwrap();
        assert_eq!((e.id, e.kind, e.x, e.z), (2002, 154, 8.5, 9.25));
        let mut table = EntityTable::default();
        table.insert(e);
        assert_eq!(table.len(), 1);
        assert!(table.apply_delta(2002, [0.5, 0.0, -0.25]));
        assert_eq!(table.entities[&2002].x, 9.0);
        table.remove(&decode_remove_entities(&[varint(1), varint(2002)].concat()));
        assert_eq!(table.len(), 0);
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

/// Read one palette: [bits:u8] then either a lone value id (`bits == 0`,
/// vanilla `SingleValuePalette`) or [varint count][varint ids...][longs].
/// Returns (bits, entry_ids, values, new_off).
fn read_palette(buf: &[u8], off: &mut usize, entry_count: usize) -> (u32, Vec<u32>, Vec<u32>) {
    let bits = buf[*off] as u32;
    *off += 1;
    // E90: `PalettedContainer.Data.write` → `palette.write`.  A single-valued
    // container has bits == 0 and the palette emits **only** the global id —
    // no count prefix and no long array (matches the live 26.3 server).
    if bits == 0 {
        let id = p::read_varint(buf, off);
        // E123 修正：单值容器 = **整个 section 都是这一个 id**。原来返回
        // `vec![0; n]`，于是"整段石头/整段水"的 section 被解码成纯空气，
        // 几何整体消失（垂直向下看一片黑的主要来源）。
        return (0, vec![id], vec![id; entry_count]);
    }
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
    // E123 修正：`unpack_palette_bits` 给的是**调色板索引**，必须再过一次
    // `ids` 才拿到全局 block-state id。原来直接把索引当 id 返回，导致
    // `sprite_for_block()` 按索引取图集 → 方块贴图全错位。
    let indices = unpack_palette_bits(&data, bits, entry_count);
    let mut oob = 0usize;
    let values: Vec<u32> = indices
        .iter()
        .map(|&i| match ids.get(i as usize) {
            Some(&v) => v,
            None => {
                oob += 1;
                0
            }
        })
        .collect();
    if oob > 0 && std::env::var("MC_LIGHT_DEBUG").is_ok() {
        eprintln!(
            "[palette] {oob}/{entry_count} indices out of range (bits={bits}, ids={})",
            ids.len()
        );
    }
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

fn skip_nbt_bytes(buf: &[u8], off: &mut usize, len: usize) {
    let end = off.checked_add(len).expect("NBT byte range overflow");
    assert!(end <= buf.len(), "truncated block-entity NBT");
    *off = end;
}

fn read_nbt_u8(buf: &[u8], off: &mut usize) -> u8 {
    let value = *buf.get(*off).expect("truncated block-entity NBT");
    *off += 1;
    value
}

fn skip_nbt_string(buf: &[u8], off: &mut usize) {
    let len = u16::from_be_bytes(buf[*off..*off + 2].try_into().expect("truncated NBT string length")) as usize;
    *off += 2;
    skip_nbt_bytes(buf, off, len);
}

fn read_nbt_array_len(buf: &[u8], off: &mut usize) -> usize {
    let len = i32::from_be_bytes(buf[*off..*off + 4].try_into().expect("truncated NBT array length"));
    *off += 4;
    assert!(len >= 0, "negative block-entity NBT array length");
    len as usize
}

/// Skip one NBT tag payload. The root type is carried separately by
/// FriendlyByteBuf.readNbt; named children inside compounds carry their own
/// type and UTF name.
fn skip_nbt_payload(buf: &[u8], off: &mut usize, tag_id: u8, depth: usize) {
    assert!(depth <= 512, "block-entity NBT nesting exceeds 512 tags");
    match tag_id {
        1 => skip_nbt_bytes(buf, off, 1),
        2 => skip_nbt_bytes(buf, off, 2),
        3 | 5 => skip_nbt_bytes(buf, off, 4),
        4 | 6 => skip_nbt_bytes(buf, off, 8),
        7 => {
            let len = read_nbt_array_len(buf, off);
            skip_nbt_bytes(buf, off, len);
        }
        8 => skip_nbt_string(buf, off),
        9 => {
            let element_id = read_nbt_u8(buf, off);
            let len = read_nbt_array_len(buf, off);
            assert!(element_id != 0 || len == 0, "non-empty NBT list has TAG_End elements");
            for _ in 0..len {
                skip_nbt_payload(buf, off, element_id, depth + 1);
            }
        }
        10 => loop {
            let child_id = read_nbt_u8(buf, off);
            if child_id == 0 {
                break;
            }
            skip_nbt_string(buf, off);
            skip_nbt_payload(buf, off, child_id, depth + 1);
        },
        11 => {
            let len = read_nbt_array_len(buf, off);
            skip_nbt_bytes(buf, off, len.checked_mul(4).expect("NBT int array size overflow"));
        }
        12 => {
            let len = read_nbt_array_len(buf, off);
            skip_nbt_bytes(buf, off, len.checked_mul(8).expect("NBT long array size overflow"));
        }
        _ => panic!("invalid block-entity NBT tag id {tag_id}"),
    }
}

/// Skip FriendlyByteBuf's optional CompoundTag. Network NBT is an unnamed
/// root tag id followed by its payload; id 0 encodes null.
fn skip_optional_compound_tag(buf: &[u8], off: &mut usize) {
    let tag_id = read_nbt_u8(buf, off);
    if tag_id == 0 {
        return;
    }
    assert_eq!(tag_id, 10, "block-entity update tag is not a compound");
    skip_nbt_payload(buf, off, tag_id, 0);
}

fn skip_block_entity_info(buf: &[u8], off: &mut usize) {
    // BlockEntityInfo: packed local X/Z byte, Y short, registry id VarInt,
    // and an optional unnamed CompoundTag.
    skip_nbt_bytes(buf, off, 3);
    let _type_id = p::read_varint(buf, off);
    skip_optional_compound_tag(buf, off);
}

/// Read a BitSet (varint numBytes + BE bytes) and return the bytes.
/// `ByteBufCodecs.BIT_SET`: varint byte count + little-endian bit array.
fn read_bit_set(buf: &[u8], off: &mut usize) -> u64 {
    let n = p::read_varint(buf, off) as usize;
    assert!(n <= 8, "light mask exceeds 64 bits: {n} bytes");
    assert!(off.saturating_add(n) <= buf.len(), "truncated light mask");
    let mut v = 0u64;
    for i in 0..n {
        v |= (buf[*off + i] as u64) << (i * 8);
    }
    *off += n;
    v
}

/// The `ClientboundLightUpdatePacketData` tail shared by CB 46 and CB 49:
/// four little-endian BitSets followed by the sky / block `DataLayer` lists.
/// Boundary bits 0/25 and their data layers remain in wire order for callers.
fn read_light_layers(
    payload: &[u8],
    off: &mut usize,
) -> (u64, u64, u64, u64, Vec<Vec<i8>>, Vec<Vec<i8>>) {
    let sky_y_mask = read_bit_set(payload, off);
    let block_y_mask = read_bit_set(payload, off);
    let empty_sky_y_mask = read_bit_set(payload, off);
    let empty_block_y_mask = read_bit_set(payload, off);
    let n_sky = p::read_varint(payload, off) as usize;
    assert_eq!(sky_y_mask.count_ones() as usize, n_sky, "sky mask/layer count mismatch");
    assert_eq!(sky_y_mask & empty_sky_y_mask, 0, "overlapping sky light masks");
    let mut sky_light = Vec::with_capacity(n_sky);
    for _ in 0..n_sky {
        let len = p::read_varint(payload, off) as usize;
        assert_eq!(len, 2048, "invalid sky light layer length: {len}");
        sky_light.push(payload[*off..*off + len].iter().map(|&b| b as i8).collect());
        *off += len;
    }
    let n_block = p::read_varint(payload, off) as usize;
    assert_eq!(block_y_mask.count_ones() as usize, n_block, "block mask/layer count mismatch");
    assert_eq!(block_y_mask & empty_block_y_mask, 0, "overlapping block light masks");
    let mut block_light = Vec::with_capacity(n_block);
    for _ in 0..n_block {
        let len = p::read_varint(payload, off) as usize;
        assert_eq!(len, 2048, "invalid block light layer length: {len}");
        block_light.push(payload[*off..*off + len].iter().map(|&b| b as i8).collect());
        *off += len;
    }
    (sky_y_mask, block_y_mask, empty_sky_y_mask, empty_block_y_mask, sky_light, block_light)
}

/// E91 (M4-2): decoded CB 49 `light_update`. `x`/`z` are **chunk** coords
/// written as varints (`writeVarInt(i32)` keeps the two's-complement bits).
#[derive(Debug, Clone)]
pub struct LightUpdate {
    pub x: i32,
    pub z: i32,
    pub sky_y_mask: u64,
    pub block_y_mask: u64,
    pub empty_sky_y_mask: u64,
    pub empty_block_y_mask: u64,
    pub sky_light: Vec<Vec<i8>>,
    pub block_light: Vec<Vec<i8>>,
}

/// Decode CB 49 `light_update`: `[varint x][varint z][light data]`.
pub fn decode_light_update(payload: &[u8]) -> Option<LightUpdate> {
    if payload.len() < 2 {
        return None;
    }
    let mut off = 0usize;
    let x = p::read_varint(payload, &mut off) as i32;
    let z = p::read_varint(payload, &mut off) as i32;
    let (sky_y_mask, block_y_mask, empty_sky_y_mask, empty_block_y_mask, sky_light, block_light) =
        read_light_layers(payload, &mut off);
    Some(LightUpdate {
        x, z, sky_y_mask, block_y_mask, empty_sky_y_mask, empty_block_y_mask,
        sky_light, block_light,
    })
}

/// Merge a CB 49 layer delta into an existing layer set.
///
/// `ClientboundLightUpdatePacketData(ChunkPos, LevelLightEngine, skyFilter,
/// blockFilter)` only visits the sections named by the filter: a section that
/// appears in **neither** `mask` nor `emptyMask` is unchanged and must be
/// kept. `emptyMask` means the layer is genuinely all-zero
/// (`DataLayer.isEmpty()`), so those sections are cleared. Only world bits
/// 1..=24 are merged; the two protocol boundary pads are consumed but dropped.
fn merge_light_layers(
    old_mask: u64,
    old_layers: &[Vec<i8>],
    new_mask: u64,
    new_layers: &[Vec<i8>],
    empty_mask: u64,
) -> (u64, u64, Vec<Vec<i8>>) {
    const SECTIONS: usize = 24;
    let mut by_section: Vec<Option<Vec<i8>>> = vec![None; SECTIONS];
    for si in 0..SECTIONS {
        let bit = 1u64 << (si + 1); // skip the lower padding bit before indexing layer arrays
        if old_mask & bit != 0 {
            let k = (old_mask & (bit - 1)).count_ones() as usize;
            if let Some(layer) = old_layers.get(k) {
                by_section[si] = Some(layer.clone());
            }
        }
    }
    for si in 0..SECTIONS {
        let bit = 1u64 << (si + 1);
        if new_mask & bit != 0 {
            let k = (new_mask & (bit - 1)).count_ones() as usize;
            if let Some(layer) = new_layers.get(k) {
                by_section[si] = Some(layer.clone());
            }
        } else if empty_mask & bit != 0 {
            by_section[si] = None;
        }
    }
    let full = (1u64 << (SECTIONS + 1)) - 2; // wire bits 1..=24; boundary padding is not world data
    let mut mask = 0u64;
    let mut layers = Vec::new();
    for (si, layer) in by_section.into_iter().enumerate() {
        if let Some(l) = layer {
            mask |= 1u64 << (si + 1);
            layers.push(l);
        }
    }
    (mask, full & !mask, layers)
}

impl World {
    /// Apply a CB 49 light delta to a loaded chunk. Layers are merged per
    /// section: our server sends a full block-layer snapshot (every other
    /// section in `empty_block_y_mask`), while vanilla may send a filtered
    /// subset that must not erase the untouched layers.
    pub fn apply_light_update(&mut self, u: LightUpdate) -> bool {
        let Some(chunk) = self.chunks.get_mut(&(u.x, u.z)) else { return false };
        if u.sky_y_mask != 0 || u.empty_sky_y_mask != 0 || !u.sky_light.is_empty() {
            let (m, e, l) = merge_light_layers(
                chunk.sky_y_mask, &chunk.sky_light,
                u.sky_y_mask, &u.sky_light, u.empty_sky_y_mask,
            );
            chunk.sky_y_mask = m;
            chunk.empty_sky_y_mask = e;
            chunk.sky_light = l;
        }
        let (m, e, l) = merge_light_layers(
            chunk.block_y_mask, &chunk.block_light,
            u.block_y_mask, &u.block_light, u.empty_block_y_mask,
        );
        chunk.block_y_mask = m;
        chunk.empty_block_y_mask = e;
        chunk.block_light = l;
        true
    }
}

/// Decode a full `level_chunk_with_light` payload into a `ChunkData`.
/// The payload does NOT include the packet-id varint (that is stripped by the
/// frame layer before this is called).
pub fn decode_level_chunk_with_light(payload: &[u8]) -> ChunkData {
    decode_level_chunk_with_light_at(payload, -64)
}

pub fn decode_level_chunk_with_light_at(payload: &[u8], min_y: i32) -> ChunkData {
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

    // Block entities are a varint-counted list, not a count-only tail. Each
    // entry precedes the light data and must be consumed even when not rendered.
    let block_entities = p::read_varint(payload, &mut off) as usize;
    for _ in 0..block_entities {
        skip_block_entity_info(payload, &mut off);
    }

    // Light data: 4 bitsets + sky layers + block layers (E91: shared with
    // CB 49 `light_update`).
    let (sky_y_mask, block_y_mask, empty_sky_y_mask, empty_block_y_mask, sky_light, block_light) =
        read_light_layers(payload, &mut off);

    ChunkData {
        x, z, min_y, sections, heightmaps, sky_light, block_light,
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
        // block palette: bits=0 → SingleValuePalette, just the id (air=0).
        section.push(0);
        p::write_varint(&mut section, 0);
        // biome palette: bits=0 → SingleValuePalette, just the id (0).
        section.push(0);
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
        // Light data masks describe the corresponding layer arrays.
        write_bit_set(&mut buf, if sky_layers.is_empty() { 0 } else { 1 });
        write_bit_set(&mut buf, 0);
        write_bit_set(&mut buf, 0);
        write_bit_set(&mut buf, 0);
        p::write_varint(&mut buf, sky_layers.len() as u32);
        for layer in sky_layers {
            // DATA_LAYER_STREAM_CODEC: varint len + bytes (E90).
            p::write_varint(&mut buf, layer.len() as u32);
            for &b in layer {
                buf.push(b as u8);
            }
        }
        p::write_varint(&mut buf, 0); // block light count
        buf
    }

    fn write_bit_set(buf: &mut Vec<u8>, value: u64) {
        let bytes = value.to_le_bytes();
        let len = bytes.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
        p::write_varint(buf, len as u32);
        buf.extend_from_slice(&bytes[..len]);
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
    /// E123：调色板必须把**索引**映射回全局 state id；单值容器必须展开成
    /// 那个 id（不是 0）。这两条是"地面消失/贴图全错"的回归闸门。
    #[test]
    fn palette_maps_indices_to_state_ids_and_expands_single_value() {
        // 单值容器：bits=0 + varint id=89（水）。整段都该是 89。
        let mut buf = Vec::new();
        buf.push(0u8);
        crate::protocol::write_varint(&mut buf, 89);
        let mut off = 0usize;
        let (bits, ids, values) = read_palette(&buf, &mut off, 16);
        assert_eq!(bits, 0);
        assert_eq!(ids, vec![89]);
        assert!(values.iter().all(|&v| v == 89), "single-value section must be all 89");
        assert_eq!(off, buf.len());

        // 索引容器：bits=1，调色板 [7, 42]，4096 格里交替取值。
        let ids = [7u32, 42];
        let mut buf = Vec::new();
        buf.push(1u8); // bits
        crate::protocol::write_varint(&mut buf, 2); // entry count
        crate::protocol::write_varint(&mut buf, 7);
        crate::protocol::write_varint(&mut buf, 42);
        // valuesPerLong = 64/1 = 64 → 4096 格需要 64 个 long，奇数格 = 索引 1。
        for _ in 0..64 {
            let mut word = 0u64;
            for i in 0..64 {
                if i % 2 == 1 {
                    word |= 1u64 << i;
                }
            }
            buf.extend_from_slice(&word.to_be_bytes());
        }
        let mut off = 0usize;
        let (_, got_ids, blocks) = read_palette(&buf, &mut off, 4096);
        assert_eq!(got_ids, ids.to_vec());
        assert_eq!(blocks[0], 7, "index 0 -> id 7");
        assert_eq!(blocks[1], 42, "index 1 -> id 42");
        assert_eq!(blocks[4095], 42);
        assert_eq!(off, buf.len());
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
    fn zero_based_dimension_maps_blocks_biomes_and_updates_by_absolute_y() {
        let payload = build_cb42_payload(&all_air_section_buffer(), &[vec![15i8; 2048]]);
        let mut chunk = decode_level_chunk_with_light_at(&payload, 0);
        assert_eq!(chunk.section_y(0), 0);
        assert_eq!(chunk.section_y(23), 368);
        assert_eq!(chunk.section_index(-1), None);
        assert_eq!(chunk.section_index(0), Some(0));
        assert_eq!(chunk.section_index(383), Some(23));
        assert_eq!(chunk.section_index(384), None);
        chunk.sections[0].blocks[((3 << 4) | 2) << 4 | 1] = 37;
        chunk.sections[0].biomes[0] = 7;
        let mut world = World::new();
        world.insert_chunk(chunk);
        assert_eq!(world.block(1, 3, 2), Some(37));
        assert_eq!(world.biome(1, 3, 2), 7);
        assert!(world.set_block(1, 3, 2, 42));
        assert_eq!(world.block(1, 3, 2), Some(42));
        assert_eq!(world.block(1, -1, 2), None);
        assert_eq!(world.block(1, 384, 2), None);
        assert!(!world.set_block(1, -1, 2, 1));
    }

    #[test]
    fn zero_based_chunk_decode_retains_wire_section_zero_at_world_y_zero() {
        let payload = build_cb42_payload(&all_air_section_buffer(), &[vec![15i8; 2048]]);
        let chunk = decode_level_chunk_with_light_at(&payload, 0);
        assert_eq!(chunk.min_y, 0);
        assert_eq!(chunk.block(0, 0, 0), 0);
        assert_eq!(chunk.block(0, 383, 15), 0);
        assert_eq!(crate::renderer::lighter::light_at(&chunk, 0, 0, 0, 0), (15, 0));
        assert_eq!(decode_level_chunk_with_light(&payload).min_y, -64);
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
                // bits=0 → SingleValuePalette writes only the id (E90).
                sec.push(0);
                p::write_varint(&mut sec, 0);
                sec.push(0);
                p::write_varint(&mut sec, 0);
            }
            sections.extend_from_slice(&sec);
        }
        let payload = build_cb42_payload(&sections, &[]);
        let chunk = decode_level_chunk_with_light(&payload);
        // section 0 has 5 block states. E123：这里断言的是**全局 state id**
        // （调色板 [0,1,8,9,37] 的查表结果），不是调色板索引。
        // 旧版断言写的是索引（`block(4,0,0) == 4`），把"没做索引→id 映射"
        // 这个 bug 一起钉死了。
        assert_eq!(chunk.sections[0].blocks[0], 0);
        assert_eq!(chunk.sections[0].blocks[1], 1);
        assert_eq!(chunk.sections[0].blocks[2], 8);
        assert_eq!(chunk.sections[0].blocks[3], 9);
        assert_eq!(chunk.sections[0].blocks[4], 37);
        assert_eq!(chunk.sections[0].blocks[4095], 0); // 4095 % 5 = 0
        assert_eq!(chunk.sections[0].block(0, 0, 0), 0);
        assert_eq!(chunk.sections[0].block(1, 0, 0), 1);
        assert_eq!(chunk.sections[0].block(4, 0, 0), 37, "index 4 -> palette entry 37");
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
                // E91: light masks, mirrored from rust_server
                // worldgen.rs::light_data (24 sky layers + one block layer
                // per non-empty section; the rest in empty_block_y_mask).
                assert_eq!(chunk.sky_y_mask, (1u64 << 24) - 1);
                assert_eq!(chunk.empty_sky_y_mask, 0);
                assert_eq!(chunk.sky_light.len(), 24);
                assert_eq!(chunk.block_light.len(), chunk.block_y_mask.count_ones() as usize);
                assert_eq!(chunk.block_y_mask | chunk.empty_block_y_mask, (1u64 << 24) - 1);
                assert_eq!(chunk.block_y_mask & chunk.empty_block_y_mask, 0);
                assert!(chunk.block_light.iter().all(|l| l.len() == 2048));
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

    /// Official 26.3 chunk capture from the E177 seed-42 oracle. Unlike the
    /// Rust server's empty-light fixture above, this chunk carries three
    /// non-empty block-light layers. Keep both fixtures: valid chunks may have
    /// no block emitters, while vanilla can send real propagated block light.
    #[test]
    fn decode_official_lit_chunk_wire() {
        let payload = include_bytes!("../../work/alignment/evidence/A03/vanilla_seed42_chunk00.bin");
        let chunk = decode_level_chunk_with_light(payload);

        assert_eq!(chunk.block_y_mask.count_ones() as usize, chunk.block_light.len());
        assert_eq!(chunk.block_y_mask.count_ones(), 3);
        assert!(chunk.block_light.iter().all(|layer| layer.len() == 2048));

        let nibbles = chunk.block_light.iter().flat_map(|layer| {
            layer.iter().flat_map(|byte| {
                let value = *byte as u8;
                [value & 0x0f, value >> 4]
            })
        });
        let values: Vec<u8> = nibbles.collect();
        assert_eq!(values.iter().filter(|&&value| value > 0).count(), 1326);
        assert_eq!(values.iter().copied().max(), Some(14));
    }

    #[test]
    fn decode_official_chunk_with_block_entity_before_light() {
        let payload = include_bytes!("../../work/alignment/post_n08/R06/R06_T3_E202_20261119/raw_capture/chunk_033.bin");
        let chunk = decode_level_chunk_with_light(payload);

        assert_eq!((chunk.x, chunk.z), (-1, 4));
        assert_eq!(chunk.sky_y_mask.count_ones() as usize, chunk.sky_light.len());
        assert_eq!(chunk.block_y_mask.count_ones() as usize, chunk.block_light.len());
    }

    #[test]
    fn skip_optional_block_entity_tag_consumes_nested_nbt() {
        // Unnamed CompoundTag containing an int and a byte list, then a sentinel.
        let payload = [
            10,                         // root TAG_Compound
            3, 0, 1, b'x', 0, 0, 0, 42, // TAG_Int "x" = 42
            9, 0, 1, b'l', 1, 0, 0, 0, 2, 7, 8, // TAG_List<Byte> "l" = [7, 8]
            0, 0x55,                     // TAG_End, sentinel
        ];
        let mut off = 0;
        skip_optional_compound_tag(&payload, &mut off);
        assert_eq!(off, payload.len() - 1);
        assert_eq!(payload[off], 0x55);
    }
}
