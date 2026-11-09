//! P2 / E64: chunk streaming driven by the player's chunk position.
//!
//! Vanilla evidence (26.3 decompiled sources):
//! - `ChunkMap.move(ServerPlayer)` (ChunkMap.java:1028-1059): when the player's
//!   chunk-section changes it calls `updateChunkTracking(player)`.
//! - `ChunkMap.updateChunkTracking` (:1061-1072): skip when the centre and view
//!   distance are unchanged, else `applyChunkTrackingView(...)`.
//! - `ChunkMap.applyChunkTrackingView` (:1075-1097): sends
//!   `ClientboundSetChunkCacheCenterPacket(center.x, center.z)` on a centre
//!   change, then `ChunkTrackingView.difference(previous, next,
//!   onEnter -> markChunkPendingToSend, onLeave -> dropChunk)`.
//! - `ChunkMap.dropChunk` (:816-830) -> `ChunkSender.dropChunk` -> the
//!   `forget_level_chunk` packet.
//! - `ClientboundForgetLevelChunkPacket` (:14-46): payload is
//!   `FriendlyByteBuf.writeChunkPos` = `ChunkPos.pack()` as a **raw 8-byte BE
//!   long** (FriendlyByteBuf.java:312-326); `ChunkPos.pack(x,z) =
//!   (x & 0xFFFFFFFF) | ((z & 0xFFFFFFFF) << 32)` (ChunkPos.java:26-27,102-103).
//! - `ClientboundSetChunkCacheCenterPacket` (:13-28) = `[VarInt x][VarInt z]`;
//!   `ClientboundChunkBatchStartPacket` = unit (empty);
//!   `ClientboundChunkBatchFinishedPacket` = `[VarInt batchSize]`.
//! - `ChunkTrackingView.of(center, radius)` / `isInViewDistance`
//!   (ChunkTrackingView.java:27,73-87,123-131): vanilla uses a *circular*
//!   view with a 1-chunk buffer; this server's E57 spawn region is a 5×5
//!   Chebyshev square, so the same square is kept for streaming (documented
//!   boundary — no Java 25 differential available).
//!
//! Packet ids come from the project's frozen `game_packets_data.rs` table
//! (forget_level_chunk = 36, set_chunk_cache_center = 86), not from the
//! `GameProtocols.CLIENTBOUND_TEMPLATE` ordering discussed in ledger E63.

use std::collections::BTreeSet;

use crate::block_interaction::Pos;
use crate::protocol as p;

/// Chebyshev chunk radius of the tracked view (5×5 = 25 chunks), matching
/// `mob_spawn::SPAWN_REGION_RADIUS` used by the initial batch.
pub const VIEW_RADIUS: i32 = crate::mob_spawn::SPAWN_REGION_RADIUS;

pub const ID_FORGET_LEVEL_CHUNK: u32 = crate::game_packets_data::CB_FORGET_LEVEL_CHUNK;
pub const ID_SET_CHUNK_CACHE_CENTER: u32 = crate::game_packets_data::CB_SET_CHUNK_CACHE_CENTER;

/// `ServerPlayer.chunkPosition()`: floor(x/16), floor(z/16).
pub fn chunk_center_of(pos: (f64, f64, f64)) -> (i32, i32) {
    ((pos.0 / 16.0).floor() as i32, (pos.2 / 16.0).floor() as i32)
}

/// The set of chunks a player at `center` should have loaded. A `BTreeSet`
/// keeps the wire order deterministic for probes and byte-level comparison.
pub fn view_for(center: (i32, i32), radius: i32) -> BTreeSet<(i32, i32)> {
    let mut out = BTreeSet::new();
    for dx in -radius..=radius {
        for dz in -radius..=radius {
            out.insert((center.0 + dx, center.1 + dz));
        }
    }
    out
}

/// `ChunkTrackingView.difference`: chunks to send and chunks to forget.
pub fn diff(
    previous: &BTreeSet<(i32, i32)>,
    next: &BTreeSet<(i32, i32)>,
) -> (Vec<(i32, i32)>, Vec<(i32, i32)>) {
    let add: Vec<(i32, i32)> = next.difference(previous).copied().collect();
    let remove: Vec<(i32, i32)> = previous.difference(next).copied().collect();
    (add, remove)
}

/// `ClientboundSetChunkCacheCenterPacket`: `[VarInt x][VarInt z]`. Negative
/// coordinates use the same two's-complement VarInt bit pattern as vanilla.
pub fn encode_set_chunk_cache_center(center: (i32, i32)) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_varint(&mut out, center.0 as u32);
    p::write_varint(&mut out, center.1 as u32);
    out
}

/// `ClientboundForgetLevelChunkPacket`: `ChunkPos.pack()` as a raw BE long.
pub fn encode_forget_level_chunk((x, z): (i32, i32)) -> Vec<u8> {
    let packed = ((z as u32 as u64) << 32) | (x as u32 as u64);
    packed.to_be_bytes().to_vec()
}

/// Inverse of `encode_forget_level_chunk` (client-side mirror helper).
pub fn decode_forget_level_chunk(payload: &[u8]) -> Option<(i32, i32)> {
    let packed = u64::from_be_bytes(payload.get(0..8)?.try_into().ok()?);
    Some((packed as u32 as i32, (packed >> 32) as u32 as i32))
}

/// `ClientboundChunkBatchFinishedPacket`: `[VarInt batchSize]`.
pub fn encode_chunk_batch_finished(size: usize) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_varint(&mut out, size as u32);
    out
}

/// Absolute block position of a chunk centre (used by diagnostics/tests).
pub fn chunk_origin((cx, cz): (i32, i32)) -> Pos {
    (cx * 16, 0, cz * 16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_is_a_25_chunk_square() {
        let v = view_for((0, 0), VIEW_RADIUS);
        assert_eq!(VIEW_RADIUS, 2);
        assert_eq!(v.len(), 25);
        assert!(v.contains(&(0, 0)));
        assert!(v.contains(&(-2, -2)));
        assert!(v.contains(&(2, 2)));
        assert!(!v.contains(&(3, 0)));
    }

    #[test]
    fn centre_tracks_player_chunk() {
        assert_eq!(chunk_center_of((8.0, 62.0, 8.0)), (0, 0));
        assert_eq!(chunk_center_of((40.0, 62.0, 8.0)), (2, 0));
        assert_eq!(chunk_center_of((-1.0, 62.0, -17.0)), (-1, -2));
        assert_eq!(chunk_origin((2, -1)), (32, 0, -16));
    }

    #[test]
    fn moving_two_chunks_east_adds_and_removes_symmetric_columns() {
        let old = view_for((0, 0), VIEW_RADIUS);
        let new = view_for((2, 0), VIEW_RADIUS);
        let (add, remove) = diff(&old, &new);
        assert_eq!(add.len(), 10, "two new 5-chunk columns");
        assert_eq!(remove.len(), 10);
        assert!(add.contains(&(3, 0)) && add.contains(&(4, 2)));
        assert!(remove.contains(&(-2, 0)) && remove.contains(&(-1, -2)));
        assert!(add.iter().all(|k| !old.contains(k)));
        assert!(remove.iter().all(|k| !new.contains(k)));
        assert_eq!(
            add.iter().chain(remove.iter()).copied().collect::<BTreeSet<_>>().len(),
            20
        );
    }

    #[test]
    fn unchanged_centre_produces_no_traffic() {
        let v = view_for((1, 1), VIEW_RADIUS);
        let (add, remove) = diff(&v, &v);
        assert!(add.is_empty() && remove.is_empty());
    }

    #[test]
    fn forget_packet_is_chunk_pos_raw_long() {
        // ChunkPos.pack(x=3, z=-2): low 32 bits x, high 32 bits z.
        let b = encode_forget_level_chunk((3, -2));
        assert_eq!(b.len(), 8);
        let packed = u64::from_be_bytes(b.try_into().unwrap());
        assert_eq!(packed, ((1u64 << 32) * ((-2i32 as u32) as u64)) | 3);
        assert_eq!(decode_forget_level_chunk(&encode_forget_level_chunk((3, -2))), Some((3, -2)));
        assert_eq!(decode_forget_level_chunk(&encode_forget_level_chunk((-7, 9))), Some((-7, 9)));
        assert_eq!(decode_forget_level_chunk(&[0u8; 3]), None);
    }

    #[test]
    fn centre_and_finished_packets_are_varints() {
        assert_eq!(encode_set_chunk_cache_center((2, 0)), vec![2, 0]);
        assert_eq!(encode_set_chunk_cache_center((0, 0)), vec![0, 0]);
        assert_eq!(encode_chunk_batch_finished(10), vec![10]);
        assert_eq!(encode_chunk_batch_finished(128), vec![0x80, 0x01]);
    }
}
