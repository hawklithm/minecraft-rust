//! Anvil region-file format (L3-301 part 2), replicated from
//! `net.minecraft.world.level.chunk.storage.RegionFile` / `RegionBitmap` /
//! `RegionFileVersion` (decompiled server-26.3.jar).
//!
//! Evidence (work/FINDINGS_LEDGER.md E22):
//!  - File = 8192-byte header (1024 BE int32 chunk offsets, then 1024 BE int32
//!    timestamps = seconds since epoch) followed by referenced data sectors.
//!    The header has 1024 chunk slots; it does not cap data-sector addresses.
//!    Sectors 0 and 1 are reserved (usedSectors.force(0, 2), RegionFile.java
//!    L88). 26.3 keeps NO bitmap block on disk — the allocation bitmap is
//!    rebuilt from the offset table at load (L89-106).
//!  - Offset packing: `(sectorNumber << 8) | numSectors`; sectorNumber is 24-bit,
//!    numSectors is 8-bit; value 0 = absent
//!    (CHUNK_NOT_PRESENT, L40). Load-time invalidation: sector < 2, count == 0,
//!    or sector*4096 beyond file size → entry zeroed (L99-105).
//!  - Chunk record: int32 byte-length (includes the version byte), one version
//!    byte, then length-1 bytes of compressed chunk NBT (getChunkDataInputStream
//!    L122-160, ChunkBuffer L278-299: placeholder length patched on close()).
//!  - RegionFileVersion: 1 = gzip (GZIPOutputStream), 2 = deflate
//!    (DeflaterOutputStream = zlib-wrapped), 3 = none, 4 = lz4 (LZ4Block*),
//!    127 = custom (reads a UTF type string, then rejects). DEFAULT =
//!    VERSION_DEFLATE (L47).
//!  - **External streams (new in this file format)**: when a chunk needs >=
//!    256 sectors (1 MiB, EXTERNAL_CHUNK_THRESHOLD L39), the region holds a
//!    1-sector stub — int32 length 1 + version byte with bit 7 (128) set — and
//!    the real payload (same [version][compressed] stream minus the length)
//!    goes to an external `c.<x>.<z>.mcc` file in externalFileDir
//!    (write() L303-330, createExternalStub L336-342, getExternalChunkPath
//!    L117-120, writeToExternalFile L344-358).

use flate2::Compression;
use flate2::bufread::GzDecoder;
use flate2::write::{GzEncoder, ZlibDecoder, ZlibEncoder};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};

pub const SECTOR_BYTES: usize = 4096;
pub const SECTOR_INTS: usize = 1024;
/// The location field in an Anvil offset is an unsigned 24-bit sector number.
pub const MAX_SECTOR_START: usize = 0x00FF_FFFF;
const MAX_SECTOR_END_EXCLUSIVE: usize = MAX_SECTOR_START + u8::MAX as usize;
const MAX_REFERENCED_SECTOR_BYTES: usize = 256 * 1024 * 1024;
#[cfg(test)]
const MAX_IN_MEMORY_REGION_BYTES: u64 = 64 * 1024 * 1024;
pub const CHUNK_HEADER_SIZE: usize = 5;
/// Record header int32 + version byte: first two header sectors are reserved.
pub const RESERVED_SECTORS: usize = 2;
/// >= 256 sectors (1 MiB) pushes the payload to an external .mcc file.
pub const EXTERNAL_CHUNK_THRESHOLD: usize = 256;
pub const EXTERNAL_STREAM_FLAG: u8 = 128;
pub const EXTERNAL_FILE_EXTENSION: &str = ".mcc";
/// RegionFileVersion ids.
pub const VERSION_GZIP: u8 = 1;
pub const VERSION_DEFLATE: u8 = 2;
pub const VERSION_NONE: u8 = 3;
pub const VERSION_LZ4: u8 = 4;
pub const VERSION_CUSTOM: u8 = 127;
/// RegionFileVersion.DEFAULT = VERSION_DEFLATE (L47).
pub const DEFAULT_VERSION: u8 = VERSION_DEFLATE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkPos2D {
    pub x: i32,
    pub z: i32,
}

/// RegionBitmap (L9-34): first-fit allocation of contiguous sector runs,
/// sectors 0..2 pre-forced.
#[derive(Debug, Clone)]
pub struct RegionBitmap {
    used: Vec<u64>,
}

impl RegionBitmap {
    pub fn new() -> Self {
        let mut bitmap = RegionBitmap { used: vec![0] };
        bitmap.force(0, RESERVED_SECTORS);
        bitmap
    }

    fn is_used(&self, sector: usize) -> bool {
        self.used.get(sector / 64)
            .map_or(false, |word| word & (1u64 << (sector % 64)) != 0)
    }

    fn set(&mut self, sector: usize, value: bool) {
        let word = sector / 64;
        if value && self.used.len() <= word {
            self.used.resize(word + 1, 0);
        }
        if let Some(bits) = self.used.get_mut(word) {
            let mask = 1u64 << (sector % 64);
            if value { *bits |= mask; } else { *bits &= !mask; }
        }
    }

    fn range_is_used(&self, position: usize, size: usize) -> bool {
        let Some(end) = position.checked_add(size) else { return true };
        (position..end).any(|sector| self.is_used(sector))
    }

    pub fn force(&mut self, position: usize, size: usize) {
        let Some(end) = position.checked_add(size) else { return };
        if end > MAX_SECTOR_END_EXCLUSIVE { return; }
        for sector in position..end {
            self.set(sector, true);
        }
    }

    pub fn free(&mut self, position: usize, size: usize) {
        let Some(end) = position.checked_add(size) else { return };
        if end > MAX_SECTOR_END_EXCLUSIVE { return; }
        for sector in position..end {
            self.set(sector, false);
        }
    }

    /// First-fit allocation in the complete 24-bit sector address space.
    pub fn allocate(&mut self, size: usize) -> Option<usize> {
        if size == 0 || size > u8::MAX as usize { return None; }
        let mut candidate = RESERVED_SECTORS;
        while candidate <= MAX_SECTOR_START {
            while candidate <= MAX_SECTOR_START && self.is_used(candidate) {
                candidate += 1;
            }
            if candidate > MAX_SECTOR_START { return None; }
            let end = candidate.checked_add(size)?;
            if end > MAX_SECTOR_END_EXCLUSIVE { return None; }
            let blocked = (candidate..end).find(|&sector| self.is_used(sector));
            if blocked.is_none() {
                self.force(candidate, size);
                return Some(candidate);
            }
            candidate = blocked.unwrap() + 1;
        }
        None
    }
}

fn pack_sector_offset(index: u32, size: u32) -> u32 {
    (index << 8) | (size & 0xFF)
}
fn sector_number(v: u32) -> u32 {
    v >> 8
}
fn num_sectors(v: u32) -> u32 {
    v & 0xFF
}
fn size_to_sectors(len: usize) -> usize {
    len.div_ceil(SECTOR_BYTES).max(1)
}

const LZ4_BLOCK_MAGIC: &[u8; 8] = b"LZ4Block";
const LZ4_BLOCK_SIZE: usize = 1 << 16;
const LZ4_BLOCK_LEVEL: u8 = 6;
const LZ4_BLOCK_HASH_SEED: u32 = 0x9747_B28C;
const LZ4_BLOCK_CHECKSUM_MASK: u32 = 0x1FFF_FFFF;

fn xxhash32_round(acc: u32, input: u32) -> u32 {
    acc.wrapping_add(input.wrapping_mul(0x85EB_CA77)).rotate_left(13).wrapping_mul(0x9E37_79B1)
}

fn xxhash32(input: &[u8], seed: u32) -> u32 {
    const P1: u32 = 0x9E37_79B1;
    const P2: u32 = 0x85EB_CA77;
    const P3: u32 = 0xC2B2_AE3D;
    const P4: u32 = 0x27D4_EB2F;
    const P5: u32 = 0x1656_67B1;

    let mut offset = 0;
    let mut hash = if input.len() >= 16 {
        let mut v1 = seed.wrapping_add(P1).wrapping_add(P2);
        let mut v2 = seed.wrapping_add(P2);
        let mut v3 = seed;
        let mut v4 = seed.wrapping_sub(P1);
        while offset + 16 <= input.len() {
            v1 = xxhash32_round(v1, u32::from_le_bytes(input[offset..offset + 4].try_into().unwrap()));
            v2 = xxhash32_round(v2, u32::from_le_bytes(input[offset + 4..offset + 8].try_into().unwrap()));
            v3 = xxhash32_round(v3, u32::from_le_bytes(input[offset + 8..offset + 12].try_into().unwrap()));
            v4 = xxhash32_round(v4, u32::from_le_bytes(input[offset + 12..offset + 16].try_into().unwrap()));
            offset += 16;
        }
        v1.rotate_left(1).wrapping_add(v2.rotate_left(7))
            .wrapping_add(v3.rotate_left(12)).wrapping_add(v4.rotate_left(18))
    } else {
        seed.wrapping_add(P5)
    };
    hash = hash.wrapping_add(input.len() as u32);
    while offset + 4 <= input.len() {
        hash = hash.wrapping_add(u32::from_le_bytes(input[offset..offset + 4].try_into().unwrap()).wrapping_mul(P3));
        hash = hash.rotate_left(17).wrapping_mul(P4);
        offset += 4;
    }
    while offset < input.len() {
        hash = hash.wrapping_add((input[offset] as u32).wrapping_mul(P5));
        hash = hash.rotate_left(11).wrapping_mul(P1);
        offset += 1;
    }
    hash ^= hash >> 15;
    hash = hash.wrapping_mul(P2);
    hash ^= hash >> 13;
    hash = hash.wrapping_mul(P3);
    hash ^ (hash >> 16)
}

fn lz4_block_stream_compress(raw: &[u8]) -> Vec<u8> {
    let mut output = Vec::with_capacity(raw.len() + 32 + raw.len().div_ceil(LZ4_BLOCK_SIZE) * 21);
    for block in raw.chunks(LZ4_BLOCK_SIZE) {
        let compressed = lz4_flex::block::compress(block);
        let (method, payload) = if compressed.len() < block.len() {
            (0x20, compressed.as_slice())
        } else {
            (0x10, block)
        };
        output.extend_from_slice(LZ4_BLOCK_MAGIC);
        output.push(method | LZ4_BLOCK_LEVEL);
        output.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        output.extend_from_slice(&(block.len() as u32).to_le_bytes());
        // LZ4 Java's Checksum adapter exposes the XXHash32 value with its top 3 bits masked.
        output.extend_from_slice(&(xxhash32(block, LZ4_BLOCK_HASH_SEED) & LZ4_BLOCK_CHECKSUM_MASK).to_le_bytes());
        output.extend_from_slice(payload);
    }
    output.extend_from_slice(LZ4_BLOCK_MAGIC);
    output.push(0x10 | LZ4_BLOCK_LEVEL);
    output.extend_from_slice(&[0; 12]);
    output
}

fn lz4_block_stream_decompress(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut cursor = 0usize;
    let mut output = Vec::new();
    loop {
        let header_end = cursor.checked_add(21).ok_or("lz4 block header overflow")?;
        let header = data.get(cursor..header_end).ok_or("truncated lz4 block header")?;
        if &header[..8] != LZ4_BLOCK_MAGIC {
            return Err("invalid lz4 block magic".to_string());
        }
        let token = header[8];
        let compressed_len = u32::from_le_bytes(header[9..13].try_into().unwrap()) as usize;
        let decompressed_len = u32::from_le_bytes(header[13..17].try_into().unwrap()) as usize;
        let checksum = u32::from_le_bytes(header[17..21].try_into().unwrap());
        cursor = header_end;
        if compressed_len == 0 && decompressed_len == 0 {
            if token & 0xF0 != 0x10 || checksum != 0 || cursor != data.len() {
                return Err("invalid lz4 end mark or trailing bytes".to_string());
            }
            return Ok(output);
        }

        let block_size = 1usize.checked_shl(((token & 0x0F) + 10) as u32)
            .ok_or("invalid lz4 block size")?;
        if decompressed_len == 0 || decompressed_len > block_size || compressed_len == 0 {
            return Err("invalid lz4 block lengths".to_string());
        }
        let payload_end = cursor.checked_add(compressed_len).ok_or("lz4 payload length overflow")?;
        let payload = data.get(cursor..payload_end).ok_or("truncated lz4 block payload")?;
        let decoded = match token & 0xF0 {
            0x10 if compressed_len == decompressed_len => payload.to_vec(),
            0x10 => return Err("raw lz4 block length mismatch".to_string()),
            0x20 => lz4_flex::block::decompress(payload, decompressed_len).map_err(|e| e.to_string())?,
            _ => return Err(format!("unknown lz4 block method {:#x}", token & 0xF0)),
        };
        if xxhash32(&decoded, LZ4_BLOCK_HASH_SEED) & LZ4_BLOCK_CHECKSUM_MASK != checksum {
            return Err("lz4 block checksum mismatch".to_string());
        }
        output.extend_from_slice(&decoded);
        cursor = payload_end;
    }
}

pub fn external_chunk_path(x: i32, z: i32) -> String {
    format!("c.{x}.{z}{EXTERNAL_FILE_EXTENSION}")
}

/// In-memory RegionFile: fixed header table + sparse referenced sectors + sidecars.
#[derive(Debug, Clone)]
pub struct RegionFile {
    pub offsets: Vec<u32>,
    pub timestamps: Vec<u32>,
    bitmap: RegionBitmap,
    /// Only sectors referenced by a chunk offset are resident in memory.
    sectors: BTreeMap<usize, Vec<u8>>,
    /// Original logical length, retained across rewrites even when trailing sectors are unused.
    file_len: u64,
    /// External .mcc payloads keyed by (x, z).
    pub external: HashMap<(i32, i32), Vec<u8>>,
    /// Local chunk coordinates whose sidecar was added/replaced or removed since load.
    external_changes: HashSet<(i32, i32)>,
    version: u8,
}

impl RegionFile {
    pub fn new(version: u8) -> Self {
        RegionFile {
            offsets: vec![0; SECTOR_INTS],
            timestamps: vec![0; SECTOR_INTS],
            bitmap: RegionBitmap::new(),
            sectors: BTreeMap::new(),
            file_len: (RESERVED_SECTORS * SECTOR_BYTES) as u64,
            external: HashMap::new(),
            external_changes: HashSet::new(),
            version,
        }
    }

    pub fn epoch_seconds() -> u32 {
        use std::time::{SystemTime, UNIX_EPOCH};
        SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as u32).unwrap_or(0)
    }

    /// RegionFile constructor load path (L89-106): rebuild offsets + bitmap
    /// from a raw file image, zeroing invalid entries.
    #[cfg(test)]
    pub fn from_file_bytes(bytes: Vec<u8>, version: u8) -> Self {
        let mut rf = RegionFile::new(version);
        let file_len = bytes.len().max(8192);
        rf.file_len = file_len as u64;
        let mut header = vec![0; 8192];
        let copy_len = bytes.len().min(header.len());
        header[..copy_len].copy_from_slice(&bytes[..copy_len]);
        for i in 0..SECTOR_INTS {
            let offset = u32::from_be_bytes(header[i * 4..i * 4 + 4].try_into().unwrap());
            let timestamp = u32::from_be_bytes(header[4096 + i * 4..4096 + i * 4 + 4].try_into().unwrap());
            rf.timestamps[i] = timestamp;
            if offset == 0 { continue; }
            let start = sector_number(offset) as usize;
            let count = num_sectors(offset) as usize;
            let Some(end) = start.checked_add(count) else { continue };
            if start < RESERVED_SECTORS || start > MAX_SECTOR_START || count == 0
                || end > MAX_SECTOR_END_EXCLUSIVE || (end as u64) * SECTOR_BYTES as u64 > bytes.len() as u64
                || rf.bitmap.range_is_used(start, count) {
                continue;
            }
            rf.offsets[i] = offset;
            rf.bitmap.force(start, count);
            for sector in start..end {
                let src = sector * SECTOR_BYTES;
                rf.sectors.insert(sector, bytes[src..src + SECTOR_BYTES].to_vec());
            }
        }
        rf
    }

    /// Strict region loader for callers that must not silently discard corrupt entries.
    pub fn from_file_bytes_checked(bytes: Vec<u8>, version: u8) -> Result<Self, String> {
        let mut reader = Cursor::new(bytes);
        Self::from_reader_checked(&mut reader, version)
    }

    /// Load only the region header and sectors referenced by non-zero offsets.
    pub fn from_reader_checked<R: Read + Seek>(reader: &mut R, version: u8) -> Result<Self, String> {
        let file_len = reader.seek(SeekFrom::End(0)).map_err(|error| format!("seek region: {error}"))?;
        if file_len < (RESERVED_SECTORS * SECTOR_BYTES) as u64 {
            return Err(format!("region header is truncated: {file_len} bytes"));
        }
        if file_len % SECTOR_BYTES as u64 != 0
            || file_len > (MAX_SECTOR_END_EXCLUSIVE as u64) * SECTOR_BYTES as u64 {
            return Err(format!("invalid region file length {file_len}"));
        }
        reader.seek(SeekFrom::Start(0)).map_err(|error| format!("seek region header: {error}"))?;
        let mut header = [0u8; 8192];
        reader.read_exact(&mut header).map_err(|error| format!("read region header: {error}"))?;

        let mut rf = RegionFile::new(version);
        rf.file_len = file_len;
        let mut ranges = Vec::new();
        let mut referenced_bytes = 0usize;
        for i in 0..SECTOR_INTS {
            let offset = u32::from_be_bytes(header[i * 4..i * 4 + 4].try_into().unwrap());
            let timestamp = u32::from_be_bytes(header[4096 + i * 4..4096 + i * 4 + 4].try_into().unwrap());
            rf.timestamps[i] = timestamp;
            if offset == 0 { continue; }
            let start = sector_number(offset) as usize;
            let count = num_sectors(offset) as usize;
            let end = start.checked_add(count).ok_or_else(|| format!("slot {i} sector range overflows"))?;
            if start < RESERVED_SECTORS || start > MAX_SECTOR_START || count == 0 || end > MAX_SECTOR_END_EXCLUSIVE {
                return Err(format!("slot {i} has invalid sector range {start}..{end}"));
            }
            if (end as u64) * SECTOR_BYTES as u64 > file_len {
                return Err(format!("slot {i} references truncated sectors {start}..{end}"));
            }
            if rf.bitmap.range_is_used(start, count) {
                return Err(format!("slot {i} overlaps another chunk's sectors"));
            }
            referenced_bytes = referenced_bytes.checked_add(count.checked_mul(SECTOR_BYTES)
                .ok_or_else(|| format!("slot {i} sector byte length overflows"))?)
                .ok_or_else(|| "referenced region data size overflows".to_string())?;
            if referenced_bytes > MAX_REFERENCED_SECTOR_BYTES {
                return Err(format!("referenced region data exceeds {} MiB allocation limit", MAX_REFERENCED_SECTOR_BYTES / (1024 * 1024)));
            }
            rf.bitmap.force(start, count);
            rf.offsets[i] = offset;
            ranges.push((start, end));
        }

        for (start, end) in ranges {
            for sector in start..end {
                reader.seek(SeekFrom::Start((sector as u64) * SECTOR_BYTES as u64))
                    .map_err(|error| format!("seek region sector {sector}: {error}"))?;
                let mut bytes = vec![0u8; SECTOR_BYTES];
                reader.read_exact(&mut bytes)
                    .map_err(|error| format!("read region sector {sector}: {error}"))?;
                rf.sectors.insert(sector, bytes);
            }
        }
        Ok(rf)
    }

    /// Serialize back to the on-disk layout (8192 header + sector data).
    #[cfg(test)]
    pub fn to_file_bytes(&self) -> Vec<u8> {
        self.to_file_bytes_checked().expect("region too large for in-memory serialization")
    }

    /// In-memory serialization compatibility helper, bounded to avoid huge hole materialization.
    #[cfg(test)]
    pub fn to_file_bytes_checked(&self) -> Result<Vec<u8>, String> {
        let required_len = self.required_file_len();
        if required_len > MAX_IN_MEMORY_REGION_BYTES {
            return Err(format!("region length {required_len} exceeds in-memory serialization limit"));
        }
        let mut out = vec![0; required_len as usize];
        for i in 0..SECTOR_INTS {
            out[i * 4..i * 4 + 4].copy_from_slice(&self.offsets[i].to_be_bytes());
        }
        for i in 0..SECTOR_INTS {
            let start = 4096 + i * 4;
            out[start..start + 4].copy_from_slice(&self.timestamps[i].to_be_bytes());
        }
        for (sector, bytes) in &self.sectors {
            let start = sector * SECTOR_BYTES;
            out[start..start + SECTOR_BYTES].copy_from_slice(bytes);
        }
        Ok(out)
    }

    /// Logical length to use after the caller has configured a sparse temp file if needed.
    pub fn required_file_len(&self) -> u64 {
        let highest_end = self.offsets.iter().filter(|&&offset| offset != 0)
            .map(|&offset| (sector_number(offset) as u64 + num_sectors(offset) as u64) * SECTOR_BYTES as u64)
            .max().unwrap_or((RESERVED_SECTORS * SECTOR_BYTES) as u64);
        self.file_len.max(highest_end).max((RESERVED_SECTORS * SECTOR_BYTES) as u64)
    }

    /// Write header and referenced sectors only; does not set final length or fill holes.
    /// The caller must provide a staging writer configured for sparse offsets as necessary.
    pub fn write_to_checked<W: Write + Seek>(&self, writer: &mut W) -> Result<(), String> {
        let required_len = self.required_file_len();
        if required_len > (MAX_SECTOR_END_EXCLUSIVE as u64) * SECTOR_BYTES as u64 {
            return Err(format!("region length {required_len} exceeds Anvil sector address range"));
        }

        let mut occupied = RegionBitmap::new();
        let mut referenced_bytes = 0usize;
        for (index, &offset) in self.offsets.iter().enumerate() {
            if offset == 0 { continue; }
            let start = sector_number(offset) as usize;
            let count = num_sectors(offset) as usize;
            let end = start.checked_add(count).ok_or_else(|| format!("slot {index} sector range overflows"))?;
            if start < RESERVED_SECTORS || start > MAX_SECTOR_START || count == 0 || end > MAX_SECTOR_END_EXCLUSIVE {
                return Err(format!("slot {index} has invalid sector range {start}..{end}"));
            }
            if occupied.range_is_used(start, count) {
                return Err(format!("slot {index} overlaps another chunk's sectors"));
            }
            referenced_bytes = referenced_bytes.checked_add(count * SECTOR_BYTES)
                .ok_or_else(|| "referenced region data size overflows".to_string())?;
            if referenced_bytes > MAX_REFERENCED_SECTOR_BYTES {
                return Err(format!("referenced region data exceeds {} MiB allocation limit", MAX_REFERENCED_SECTOR_BYTES / (1024 * 1024)));
            }
            occupied.force(start, count);
            for sector in start..end {
                if !self.sectors.contains_key(&sector) {
                    return Err(format!("slot {index} references missing in-memory sector {sector}"));
                }
            }
        }

        let mut header = [0u8; 8192];
        for i in 0..SECTOR_INTS {
            header[i * 4..i * 4 + 4].copy_from_slice(&self.offsets[i].to_be_bytes());
            let ts = 4096 + i * 4;
            header[ts..ts + 4].copy_from_slice(&self.timestamps[i].to_be_bytes());
        }
        writer.seek(SeekFrom::Start(0)).map_err(|error| format!("seek region output: {error}"))?;
        writer.write_all(&header).map_err(|error| format!("write region header: {error}"))?;
        for (index, &offset) in self.offsets.iter().enumerate() {
            if offset == 0 { continue; }
            let start = sector_number(offset) as usize;
            let end = start + num_sectors(offset) as usize;
            for sector in start..end {
                writer.seek(SeekFrom::Start((sector as u64) * SECTOR_BYTES as u64))
                    .map_err(|error| format!("seek region output sector {sector}: {error}"))?;
                writer.write_all(&self.sectors[&sector])
                    .map_err(|error| format!("write region output sector {sector}: {error}"))?;
            }
        }
        Ok(())
    }

    fn offset_index(&self, pos: ChunkPos2D) -> usize {
        ((pos.z & 0x1F) * 32 + (pos.x & 0x1F)) as usize
    }

    pub fn does_chunk_exist(&self, pos: ChunkPos2D) -> bool {
        let v = self.offsets[self.offset_index(pos)];
        if v == 0 {
            return false;
        }
        if (self.version_byte(v) & EXTERNAL_STREAM_FLAG) != 0 {
            return self.external.contains_key(&(pos.x, pos.z));
        }
        true
    }

    /// Whether the slot points to an external `.mcc` payload, with malformed
    /// offsets and stubs reported instead of treated as absent.
    pub fn has_external_chunk(&self, pos: ChunkPos2D) -> Result<bool, String> {
        let offset = self.offsets[self.offset_index(pos)];
        if offset == 0 {
            return Ok(false);
        }
        let start = sector_number(offset) as usize;
        let count = num_sectors(offset) as usize;
        let end = start.checked_add(count).ok_or("chunk sector range overflows")?;
        if start < RESERVED_SECTORS || start > MAX_SECTOR_START || count == 0 || end > MAX_SECTOR_END_EXCLUSIVE {
            return Err(format!("invalid chunk sector range {start}..{end}"));
        }
        let first = self.sectors.get(&start)
            .ok_or_else(|| format!("chunk sector {start} is missing"))?;
        let length = i32::from_be_bytes(first[0..4].try_into().unwrap());
        if length < 1 {
            return Err(format!("invalid chunk record length {length}"));
        }
        let version_byte = first[4];
        if version_byte & EXTERNAL_STREAM_FLAG == 0 {
            return Ok(false);
        }
        if length != 1 {
            return Err(format!("external chunk stub has invalid length {length}"));
        }
        let version = version_byte & !EXTERNAL_STREAM_FLAG;
        if !matches!(version, VERSION_GZIP | VERSION_DEFLATE | VERSION_NONE | VERSION_LZ4) {
            return Err(format!("unsupported external chunk version {version}"));
        }
        Ok(true)
    }

    pub(crate) fn external_changes(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        self.external_changes.iter().copied()
    }

    pub(crate) fn clear_external_changes(&mut self) {
        self.external_changes.clear();
    }

    fn version_byte(&self, v: u32) -> u8 {
        // read from the record header in the sector store
        let sn = sector_number(v) as usize;
        self.sectors.get(&sn).and_then(|sector| sector.get(4)).copied().unwrap_or(0)
    }

    fn compress(&self, raw: &[u8]) -> Result<Vec<u8>, String> {
        match self.version {
            VERSION_GZIP => {
                let mut e = GzEncoder::new(Vec::new(), Compression::default());
                e.write_all(raw).map_err(|e| e.to_string())?;
                e.finish().map_err(|e| e.to_string())
            }
            VERSION_DEFLATE => {
                let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
                enc.write_all(raw).map_err(|e| e.to_string())?;
                Ok(enc.finish().map_err(|e| e.to_string())?)
            }
            VERSION_NONE => Ok(raw.to_vec()),
            VERSION_LZ4 => Ok(lz4_block_stream_compress(raw)),
            _ => Err(format!("unsupported region file version {}", self.version)),
        }
    }

    fn decompress(&self, version: u8, data: &[u8]) -> Result<Vec<u8>, String> {
        match version {
            VERSION_GZIP => {
                use std::io::Read;
                let mut d = GzDecoder::new(Cursor::new(data.to_vec()));
                let mut out = Vec::new();
                d.read_to_end(&mut out).map_err(|e| e.to_string())?;
                Ok(out)
            }
            VERSION_DEFLATE => {
                use flate2::bufread::ZlibDecoder as ZlibDecoderRead;
                use std::io::Read;
                let mut d = ZlibDecoderRead::new(Cursor::new(data.to_vec()));
                let mut out = Vec::new();
                d.read_to_end(&mut out).map_err(|e| e.to_string())?;
                Ok(out)
            }
            VERSION_NONE => Ok(data.to_vec()),
            VERSION_LZ4 => lz4_block_stream_decompress(data),
            VERSION_CUSTOM => Err(format!("custom compression id {version} (rejected, as in Java)")),
            _ => Err(format!("invalid chunk stream version {version}")),
        }
    }

    /// write() (RegionFile.java L293-334): allocate sectors (or an external
    /// file at >= 256), patch the header, update the timestamp.
    pub fn write_chunk(&mut self, pos: ChunkPos2D, nbt: &[u8]) -> Result<(), String> {
        let compressed = self.compress(nbt)?;
        self.write_compressed_chunk(pos, compressed)
    }

    /// Write only records that fit inline in the region file.
    ///
    /// External-sized chunks are rejected before the existing slot or sectors are changed.
    pub fn write_inline_chunk(&mut self, pos: ChunkPos2D, nbt: &[u8]) -> Result<(), String> {
        let compressed = self.compress(nbt)?;
        let sectors_needed = size_to_sectors(CHUNK_HEADER_SIZE + compressed.len());
        if sectors_needed >= EXTERNAL_CHUNK_THRESHOLD {
            return Err(format!(
                "chunk requires external storage ({sectors_needed} sectors)"
            ));
        }
        self.write_compressed_chunk(pos, compressed)
    }

    fn write_compressed_chunk(&mut self, pos: ChunkPos2D, compressed: Vec<u8>) -> Result<(), String> {
        // record = [int32 length][version byte][compressed]; length counts the
        // version byte (Java: streamLength = length - 1)
        let full = CHUNK_HEADER_SIZE + compressed.len();
        let sectors_needed = size_to_sectors(full);
        let idx = self.offset_index(pos);
        let old = self.offsets[idx];
        let allocation = if sectors_needed >= EXTERNAL_CHUNK_THRESHOLD { 1 } else { sectors_needed };
        let current_sectors = self.offsets.iter().try_fold(0usize, |total, &offset| {
            total.checked_add(num_sectors(offset) as usize)
        }).ok_or_else(|| "referenced sector count overflows".to_string())?;
        let old_sectors = num_sectors(old) as usize;
        let projected_bytes = current_sectors.saturating_sub(old_sectors)
            .checked_add(allocation).and_then(|sectors| sectors.checked_mul(SECTOR_BYTES))
            .ok_or_else(|| "referenced region data size overflows".to_string())?;
        if projected_bytes > MAX_REFERENCED_SECTOR_BYTES {
            return Err(format!("referenced region data exceeds {} MiB allocation limit", MAX_REFERENCED_SECTOR_BYTES / (1024 * 1024)));
        }
        if old != 0 {
            let sn = sector_number(old) as usize;
            let ns = num_sectors(old) as usize;
            self.bitmap.free(sn, ns);
        }
        let Some(sn) = self.bitmap.allocate(allocation) else {
            if old != 0 {
                self.bitmap.force(sector_number(old) as usize, num_sectors(old) as usize);
            }
            return Err("region out of sectors".into());
        };
        if sectors_needed >= EXTERNAL_CHUNK_THRESHOLD {
            // external stream: 1-sector stub, payload to .mcc
            self.external.insert((pos.x, pos.z), compressed);
            self.external_changes.insert((pos.x, pos.z));
            let mut buf = vec![0; SECTOR_BYTES];
            buf[0..4].copy_from_slice(&1i32.to_be_bytes());
            buf[4] = self.version | EXTERNAL_STREAM_FLAG;
            self.sectors.insert(sn, buf);
            self.offsets[idx] = pack_sector_offset(sn as u32, 1);
        } else {
            if self.external.remove(&(pos.x, pos.z)).is_some() {
                self.external_changes.insert((pos.x, pos.z));
            }
            let mut buf = vec![0; full];
            buf[0..4].copy_from_slice(&((compressed.len() + 1) as i32).to_be_bytes());
            buf[4] = self.version;
            buf[5..].copy_from_slice(&compressed);
            for (i, chunk) in buf.chunks(SECTOR_BYTES).enumerate() {
                let mut sector = vec![0; SECTOR_BYTES];
                sector[..chunk.len()].copy_from_slice(chunk);
                self.sectors.insert(sn + i, sector);
            }
            self.offsets[idx] = pack_sector_offset(sn as u32, sectors_needed as u32);
        }
        if old != 0 {
            let old_start = sector_number(old) as usize;
            let old_end = old_start + num_sectors(old) as usize;
            for sector in old_start..old_end {
                if sector < sn || sector >= sn + allocation {
                    self.sectors.remove(&sector);
                }
            }
        }
        self.timestamps[idx] = Self::epoch_seconds();
        Ok(())
    }

    /// getChunkDataInputStream (L122-160): read the record, apply the version
    /// wrapper, return the uncompressed chunk NBT.
    pub fn read_chunk(&self, pos: ChunkPos2D) -> Option<(u8, Vec<u8>)> {
        let v = self.offsets[self.offset_index(pos)];
        if v == 0 {
            return None;
        }
        let sn = sector_number(v) as usize;
        let ns = num_sectors(v) as usize;
        let mut buf = Vec::with_capacity(ns * SECTOR_BYTES);
        for s in sn..sn + ns {
            buf.extend_from_slice(self.sectors.get(&s)?);
        }
        if buf.len() < CHUNK_HEADER_SIZE {
            return None;
        }
        let length = i32::from_be_bytes(buf[0..4].try_into().unwrap()) as usize;
        let version_byte = buf[4];
        if length == 0 {
            return None;
        }
        if version_byte & EXTERNAL_STREAM_FLAG != 0 {
            let version = version_byte & !EXTERNAL_STREAM_FLAG;
            let compressed = self.external.get(&(pos.x, pos.z))?.clone();
            return Some((version, self.decompress(version, &compressed).ok()?));
        }
        let stream_len = length.saturating_sub(1);
        if stream_len + 1 > buf.len() {
            return None;
        }
        Some((version_byte, self.decompress(version_byte, &buf[5..5 + stream_len]).ok()?))
    }

    /// Strict chunk reader: an empty slot is `Ok(None)`; malformed records fail explicitly.
    pub fn read_chunk_checked(&self, pos: ChunkPos2D) -> Result<Option<(u8, Vec<u8>)>, String> {
        let offset = self.offsets[self.offset_index(pos)];
        if offset == 0 {
            return Ok(None);
        }
        let start = sector_number(offset) as usize;
        let count = num_sectors(offset) as usize;
        let end = start.checked_add(count).ok_or("chunk sector range overflows")?;
        if start < RESERVED_SECTORS || start > MAX_SECTOR_START || count == 0 || end > MAX_SECTOR_END_EXCLUSIVE {
            return Err(format!("invalid chunk sector range {start}..{end}"));
        }
        let mut record = Vec::with_capacity(count * SECTOR_BYTES);
        for sector in start..end {
            record.extend_from_slice(self.sectors.get(&sector)
                .ok_or_else(|| format!("chunk sector {sector} is missing"))?);
        }
        if record.len() < CHUNK_HEADER_SIZE {
            return Err("chunk record header is truncated".to_string());
        }
        let length = i32::from_be_bytes(record[0..4].try_into().unwrap());
        if length < 1 {
            return Err(format!("invalid chunk record length {length}"));
        }
        let stream_length = length as usize - 1;
        let version_byte = record[4];
        if version_byte & EXTERNAL_STREAM_FLAG != 0 {
            if length != 1 {
                return Err(format!("external chunk stub has invalid length {length}"));
            }
            let version = version_byte & !EXTERNAL_STREAM_FLAG;
            if !matches!(version, VERSION_GZIP | VERSION_DEFLATE | VERSION_NONE | VERSION_LZ4) {
                return Err(format!("unsupported external chunk version {version}"));
            }
            let compressed = self.external.get(&(pos.x, pos.z))
                .ok_or_else(|| format!("external chunk payload missing for ({}, {})", pos.x, pos.z))?;
            let data = self.decompress(version, compressed)?;
            return Ok(Some((version, data)));
        }
        if stream_length == 0 {
            return Err("internal chunk record has no compressed payload".to_string());
        }
        if stream_length > record.len() - CHUNK_HEADER_SIZE {
            return Err(format!("chunk record length {length} exceeds allocated sectors"));
        }
        let data = self.decompress(version_byte, &record[CHUNK_HEADER_SIZE..CHUNK_HEADER_SIZE + stream_length])?;
        Ok(Some((version_byte, data)))
    }

    /// clear() (L258-273): zero the header entry, free sectors, drop external.
    pub fn clear(&mut self, pos: ChunkPos2D) {
        let idx = self.offset_index(pos);
        let old = self.offsets[idx];
        if old == 0 {
            return;
        }
        self.offsets[idx] = 0;
        self.timestamps[idx] = Self::epoch_seconds();
        if self.external.remove(&(pos.x, pos.z)).is_some() {
            self.external_changes.insert((pos.x, pos.z));
        }
        let sn = sector_number(old) as usize;
        let ns = num_sectors(old) as usize;
        self.bitmap.free(sn, ns);
        for sector in sn..sn.saturating_add(ns) {
            self.sectors.remove(&sector);
        }
    }

    pub fn sector_count(&self) -> usize {
        (self.required_file_len() / SECTOR_BYTES as u64) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct SparseIo {
        position: u64,
        len: u64,
        blocks: BTreeMap<u64, Vec<u8>>,
        bytes_read: usize,
        bytes_written: usize,
    }

    impl SparseIo {
        fn put_at(&mut self, offset: u64, bytes: &[u8]) {
            let mut at = 0;
            while at < bytes.len() {
                let absolute = offset + at as u64;
                let block_start = absolute / SECTOR_BYTES as u64 * SECTOR_BYTES as u64;
                let in_block = (absolute - block_start) as usize;
                let count = (SECTOR_BYTES - in_block).min(bytes.len() - at);
                let block = self.blocks.entry(block_start)
                    .or_insert_with(|| vec![0; SECTOR_BYTES]);
                block[in_block..in_block + count].copy_from_slice(&bytes[at..at + count]);
                at += count;
            }
        }
    }

    impl Read for SparseIo {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            let available = self.len.saturating_sub(self.position).min(out.len() as u64) as usize;
            for (i, byte) in out[..available].iter_mut().enumerate() {
                let absolute = self.position + i as u64;
                let block_start = absolute / SECTOR_BYTES as u64 * SECTOR_BYTES as u64;
                let in_block = (absolute - block_start) as usize;
                *byte = self.blocks.get(&block_start).map_or(0, |block| block[in_block]);
            }
            self.position += available as u64;
            self.bytes_read += available;
            Ok(available)
        }
    }

    impl Write for SparseIo {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.put_at(self.position, bytes);
            self.position += bytes.len() as u64;
            self.len = self.len.max(self.position);
            self.bytes_written += bytes.len();
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
    }

    impl Seek for SparseIo {
        fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
            let target = match from {
                SeekFrom::Start(position) => position as i128,
                SeekFrom::End(delta) => self.len as i128 + delta as i128,
                SeekFrom::Current(delta) => self.position as i128 + delta as i128,
            };
            if target < 0 || target > u64::MAX as i128 {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid seek"));
            }
            self.position = target as u64;
            Ok(self.position)
        }
    }

    fn pos(x: i32, z: i32) -> ChunkPos2D {
        ChunkPos2D { x, z }
    }

    #[test]
    fn offset_packing() {
        assert_eq!(pack_sector_offset(5, 2), (5 << 8) | 2);
        assert_eq!(sector_number(pack_sector_offset(5, 2)), 5);
        assert_eq!(num_sectors(pack_sector_offset(5, 2)), 2);
        assert_eq!(size_to_sectors(1), 1);
        assert_eq!(size_to_sectors(4096), 1);
        assert_eq!(size_to_sectors(4097), 2);
        assert_eq!(external_chunk_path(1, -2), "c.1.-2.mcc");
    }

    #[test]
    fn bitmap_first_fit() {
        let mut b = RegionBitmap::new();
        assert_eq!(b.allocate(1), Some(2));
        assert_eq!(b.allocate(2), Some(3));
        b.free(2, 1);
        // first-fit: reuses sector 2 even though later space exists
        assert_eq!(b.allocate(1), Some(2));
    }

    #[test]
    fn round_trip_all_compression_versions() {
        let nbt = vec![10, 99, 0, 101, 97, 105, 114, 16, 4, 8, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4];
        for version in [VERSION_GZIP, VERSION_DEFLATE, VERSION_NONE, VERSION_LZ4] {
            let mut rf = RegionFile::new(version);
            rf.write_chunk(pos(1, 1), &nbt).unwrap();
            let (v, data) = rf.read_chunk(pos(1, 1)).expect("chunk must read back");
            assert_eq!(v, version);
            assert_eq!(data, nbt);
        }
    }

    #[test]
    fn native_lz4_block_stream_fixture_decodes_and_rust_raw_stream_matches() {
        // Generated with 26.3's RegionFileVersion.VERSION_LZ4 and LZ4BlockOutputStream.
        let payload = b"native-lz4-block-fixture-v1";
        let native_fixture: &[u8] = &[
            0x4C, 0x5A, 0x34, 0x42, 0x6C, 0x6F, 0x63, 0x6B, 0x16, 0x1B, 0x00, 0x00, 0x00,
            0x1B, 0x00, 0x00, 0x00, 0xD5, 0x77, 0xC0, 0x00,
            b'n', b'a', b't', b'i', b'v', b'e', b'-', b'l', b'z', b'4', b'-', b'b', b'l', b'o', b'c', b'k',
            b'-', b'f', b'i', b'x', b't', b'u', b'r', b'e', b'-', b'v', b'1',
            0x4C, 0x5A, 0x34, 0x42, 0x6C, 0x6F, 0x63, 0x6B, 0x16, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        assert_eq!(lz4_block_stream_decompress(native_fixture).unwrap(), payload);
        assert_eq!(lz4_block_stream_compress(payload), native_fixture);
    }

    #[test]
    fn native_lz4_compressed_block_fixture_decodes_and_checksum_is_enforced() {
        // Generated by the same 26.3 Native stream wrapper for 1024 repeated 'A' bytes.
        let native_fixture: &[u8] = &[
            0x4C, 0x5A, 0x34, 0x42, 0x6C, 0x6F, 0x63, 0x6B, 0x26, 0x0E, 0x00, 0x00, 0x00,
            0x00, 0x04, 0x00, 0x00, 0xFB, 0x16, 0xF0, 0x09, 0x1F, 0x41, 0x01, 0x00, 0xFF,
            0xFF, 0xFF, 0xEA, 0x50, 0x41, 0x41, 0x41, 0x41, 0x41,
            0x4C, 0x5A, 0x34, 0x42, 0x6C, 0x6F, 0x63, 0x6B, 0x16, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let repeated = vec![b'A'; 1024];
        let native_checksum = u32::from_le_bytes(native_fixture[17..21].try_into().unwrap());
        assert_eq!(xxhash32(&repeated, LZ4_BLOCK_HASH_SEED), 0x69F0_16FB);
        assert_eq!(native_checksum, 0x09F0_16FB);
        assert_eq!(xxhash32(&repeated, LZ4_BLOCK_HASH_SEED) & LZ4_BLOCK_CHECKSUM_MASK, native_checksum);
        assert_eq!(lz4_block_stream_decompress(native_fixture).unwrap(), repeated);

        let rust_stream = lz4_block_stream_compress(&repeated);
        assert_eq!(lz4_block_stream_decompress(&rust_stream).unwrap(), repeated);
        if let Some(path) = std::env::var_os("RE_MINECRAFT_EXPORT_LZ4_NATIVE_INPUT_FIXTURE") {
            let path = std::path::PathBuf::from(path);
            std::fs::write(&path, &rust_stream)
                .unwrap_or_else(|error| panic!("write LZ4 verification stream {}: {error}", path.display()));
        }
        let mut corrupted = native_fixture.to_vec();
        corrupted[17] ^= 1;
        assert!(lz4_block_stream_decompress(&corrupted).unwrap_err().contains("checksum"));
    }

    #[test]
    fn external_stream_at_threshold() {
        let mut rf = RegionFile::new(VERSION_DEFLATE);
        // craft a payload that compresses poorly and exceeds 256 sectors:
        // 256 sectors * 4096 - 5 header = 1048575 bytes minimum
        let mut big = Vec::with_capacity(1048576);
        let mut x: u64 = 0x12345678;
        while big.len() < 1048576 {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            big.push((x >> 33) as u8);
        }
        rf.write_chunk(pos(3, 4), &big).unwrap();
        assert!(rf.external.contains_key(&(3, 4)));
        // stub record: length 1, version | 128
        let v = rf.offsets[rf.offset_index(pos(3, 4))];
        assert_eq!(num_sectors(v), 1);
        let (ver, data) = rf.read_chunk(pos(3, 4)).unwrap();
        assert_eq!(ver, VERSION_DEFLATE);
        assert_eq!(data.len(), big.len());
        assert_eq!(data[0], big[0]);
        assert_eq!(data[100000], big[100000]);
    }

    #[test]
    fn inline_write_rejects_external_sized_replacement_without_mutation() {
        let position = pos(4, 7);
        let mut rf = RegionFile::new(VERSION_NONE);
        rf.write_chunk(position, b"preserve this existing chunk").unwrap();
        let index = rf.offset_index(position);
        let old_offset = rf.offsets[index];
        let old_timestamp = rf.timestamps[index];
        let old_data = rf.read_chunk(position).unwrap();
        let old_sectors = rf.sector_count();
        let too_large = vec![0xA5; EXTERNAL_CHUNK_THRESHOLD * SECTOR_BYTES];

        let error = rf.write_inline_chunk(position, &too_large).unwrap_err();

        assert!(error.contains("external storage"));
        assert_eq!(rf.offsets[index], old_offset);
        assert_eq!(rf.timestamps[index], old_timestamp);
        assert_eq!(rf.sector_count(), old_sectors);
        assert_eq!(rf.read_chunk(position), Some(old_data));
    }

    #[test]
    fn failed_replacement_restores_previous_sector_allocation() {
        let mut rf = RegionFile::new(VERSION_NONE);
        let position = pos(0, 0);
        rf.write_inline_chunk(position, b"old").unwrap();
        rf.bitmap.force(2, MAX_SECTOR_END_EXCLUSIVE - 2);
        assert!(rf.write_inline_chunk(position, &vec![1; SECTOR_BYTES]).is_err());
        assert_eq!(rf.read_chunk(position).unwrap().1, b"old");
        assert_eq!(rf.bitmap.allocate(1), None, "old sector must remain reserved after failure");
    }

    #[test]
    fn clear_removes_internal_and_external() {
        let mut rf = RegionFile::new(VERSION_NONE);
        rf.write_chunk(pos(0, 0), &[1, 2, 3]).unwrap();
        assert!(rf.does_chunk_exist(pos(0, 0)));
        rf.clear(pos(0, 0));
        assert!(!rf.does_chunk_exist(pos(0, 0)));
        assert_eq!(rf.read_chunk(pos(0, 0)), None);
    }

    #[test]
    fn file_bytes_round_trip_and_invalid_entries() {
        let mut rf = RegionFile::new(VERSION_DEFLATE);
        rf.write_chunk(pos(2, 3), b"hello chunk nbt").unwrap();
        rf.write_chunk(pos(10, 10), b"another one").unwrap();
        let bytes = rf.to_file_bytes();
        let rf2 = RegionFile::from_file_bytes(bytes, VERSION_DEFLATE);
        assert_eq!(rf2.read_chunk(pos(2, 3)).unwrap().1, b"hello chunk nbt");
        assert_eq!(rf2.read_chunk(pos(10, 10)).unwrap().1, b"another one");
        assert!(!rf2.does_chunk_exist(pos(0, 0)));

        // corrupt an entry to point inside the header (sector < 2) -> zeroed on load
        let mut bad = rf.to_file_bytes();
        let idx = rf.offset_index(pos(10, 10));
        bad[idx * 4..idx * 4 + 4].copy_from_slice(&1u32.to_be_bytes());
        let rf3 = RegionFile::from_file_bytes(bad, VERSION_DEFLATE);
        assert!(!rf3.does_chunk_exist(pos(10, 10)));
        assert!(rf3.does_chunk_exist(pos(2, 3)));
    }

    #[test]
    fn checked_streaming_round_trip_preserves_referenced_chunk_above_four_mib() {
        let high_sector = 1024usize;
        let mut bytes = vec![0; (high_sector + 1) * SECTOR_BYTES];
        bytes[0..4].copy_from_slice(&pack_sector_offset(high_sector as u32, 1).to_be_bytes());
        bytes[4096..4100].copy_from_slice(&123u32.to_be_bytes());
        bytes[4096 + 7 * 4..4096 + 8 * 4].copy_from_slice(&456u32.to_be_bytes());
        let record = [0, 0, 0, 6, VERSION_NONE, b'h', b'e', b'l', b'l', b'o'];
        let record_start = high_sector * SECTOR_BYTES;
        bytes[record_start..record_start + record.len()].copy_from_slice(&record);

        let mut source = Cursor::new(bytes);
        let mut region = RegionFile::from_reader_checked(&mut source, VERSION_DEFLATE).unwrap();
        assert_eq!(region.sectors.len(), 1, "only referenced sectors should be resident");
        assert_eq!(region.timestamps[7], 456, "empty-slot timestamps are preserved too");
        assert_eq!(region.read_chunk_checked(pos(0, 0)).unwrap().unwrap().1, b"hello");
        region.write_chunk(pos(1, 0), b"new inline chunk").unwrap();

        let mut output = Cursor::new(Vec::new());
        region.write_to_checked(&mut output).unwrap();
        assert_eq!(output.get_ref().len() as u64, region.required_file_len());
        let mut reopened = Cursor::new(output.into_inner());
        let restored = RegionFile::from_reader_checked(&mut reopened, VERSION_DEFLATE).unwrap();
        assert_eq!(restored.timestamps[7], 456);
        assert_eq!(restored.read_chunk_checked(pos(0, 0)).unwrap().unwrap().1, b"hello");
        assert_eq!(restored.read_chunk_checked(pos(1, 0)).unwrap().unwrap().1, b"new inline chunk");
    }

    #[test]
    fn highest_sector_streaming_uses_only_header_and_referenced_blocks() {
        let high_sector = MAX_SECTOR_START - 10;
        let mut source = SparseIo {
            len: (high_sector as u64 + 1) * SECTOR_BYTES as u64,
            ..SparseIo::default()
        };
        let mut header = vec![0; 8192];
        header[0..4].copy_from_slice(&pack_sector_offset(high_sector as u32, 1).to_be_bytes());
        source.put_at(0, &header);
        let record = [0, 0, 0, 6, VERSION_NONE, b'h', b'i', b'g', b'h', b'!'];
        source.put_at((high_sector as u64) * SECTOR_BYTES as u64, &record);

        let mut region = RegionFile::from_reader_checked(&mut source, VERSION_DEFLATE).unwrap();
        assert_eq!(source.bytes_read, 8192 + SECTOR_BYTES);
        assert_eq!(region.sectors.len(), 1);
        assert!(region.bitmap.used.len() * 8 <= (MAX_SECTOR_END_EXCLUSIVE + 7) / 8);
        assert_eq!(region.read_chunk_checked(pos(0, 0)).unwrap().unwrap().1, b"high!");

        let mut output = SparseIo::default();
        region.write_to_checked(&mut output).unwrap();
        assert_eq!(output.bytes_written, 8192 + SECTOR_BYTES);
        assert_eq!(output.blocks.len(), 3, "header plus one sector; no hole blocks written");
        assert_eq!(output.len, region.required_file_len());
    }

    #[test]
    fn all_region_header_slots_round_trip_independently() {
        let positions = [pos(0, 0), pos(16, 0), pos(0, 16), pos(16, 16), pos(31, 31)];
        let mut rf = RegionFile::new(VERSION_DEFLATE);

        for (i, &position) in positions.iter().enumerate() {
            let payload = format!("chunk at ({}, {}) #{i}", position.x, position.z);
            rf.write_chunk(position, payload.as_bytes()).unwrap();
        }

        let indexes: Vec<_> = positions.iter().map(|&p| rf.offset_index(p)).collect();
        let unique_indexes: std::collections::HashSet<_> = indexes.iter().copied().collect();
        assert_eq!(unique_indexes.len(), positions.len(), "region slots must be distinct");
        for (i, &position) in positions.iter().enumerate() {
            let expected = format!("chunk at ({}, {}) #{i}", position.x, position.z);
            assert_eq!(rf.read_chunk(position).unwrap().1, expected.as_bytes());
        }

        let restored = RegionFile::from_file_bytes(rf.to_file_bytes(), VERSION_DEFLATE);
        for (i, &position) in positions.iter().enumerate() {
            let expected = format!("chunk at ({}, {}) #{i}", position.x, position.z);
            assert_eq!(restored.read_chunk(position).unwrap().1, expected.as_bytes());
        }
    }

    #[test]
    fn checked_region_loader_rejects_truncated_and_overlapping_entries() {
        assert!(RegionFile::from_file_bytes_checked(vec![0; 8191], VERSION_DEFLATE).is_err());
        assert!(RegionFile::from_file_bytes_checked(vec![0; 8193], VERSION_DEFLATE).is_err());

        let mut truncated = vec![0; 8192];
        truncated[0..4].copy_from_slice(&pack_sector_offset(2, 1).to_be_bytes());
        assert!(RegionFile::from_file_bytes_checked(truncated, VERSION_DEFLATE).is_err());

        let mut overlapping = vec![0; 3 * SECTOR_BYTES];
        overlapping[0..4].copy_from_slice(&pack_sector_offset(2, 1).to_be_bytes());
        overlapping[4..8].copy_from_slice(&pack_sector_offset(2, 1).to_be_bytes());
        assert!(RegionFile::from_file_bytes_checked(overlapping, VERSION_DEFLATE).is_err());
    }

    #[test]
    fn checked_streaming_loader_bounds_referenced_memory_before_reading_records() {
        let entries = MAX_REFERENCED_SECTOR_BYTES / SECTOR_BYTES / u8::MAX as usize + 2;
        let last_end = RESERVED_SECTORS + entries * u8::MAX as usize;
        let mut source = SparseIo {
            len: (last_end as u64) * SECTOR_BYTES as u64,
            ..SparseIo::default()
        };
        let mut header = vec![0; 8192];
        for index in 0..entries {
            let start = RESERVED_SECTORS + index * u8::MAX as usize;
            header[index * 4..index * 4 + 4]
                .copy_from_slice(&pack_sector_offset(start as u32, u8::MAX as u32).to_be_bytes());
        }
        source.put_at(0, &header);

        assert!(RegionFile::from_reader_checked(&mut source, VERSION_DEFLATE).is_err());
        assert_eq!(source.bytes_read, 8192, "allocation bound is checked before sector IO");

        let mut oversized_tail = SparseIo {
            len: (MAX_SECTOR_END_EXCLUSIVE as u64 + 1) * SECTOR_BYTES as u64,
            ..SparseIo::default()
        };
        assert!(RegionFile::from_reader_checked(&mut oversized_tail, VERSION_DEFLATE).is_err());
        assert_eq!(oversized_tail.bytes_read, 0, "unaddressable tail is rejected before reading");
    }

    #[test]
    fn checked_chunk_reader_reports_invalid_records_and_missing_external_payloads() {
        let position = pos(0, 0);
        let index = RegionFile::new(VERSION_DEFLATE).offset_index(position);
        let mut rf = RegionFile::new(VERSION_DEFLATE);
        rf.sectors.insert(2, vec![0; SECTOR_BYTES]);
        rf.offsets[index] = pack_sector_offset(2, 1);

        assert!(rf.read_chunk_checked(position).is_err(), "zero record length is invalid");

        rf.sectors.get_mut(&2).unwrap()[0..4].copy_from_slice(&2i32.to_be_bytes());
        rf.sectors.get_mut(&2).unwrap()[4] = VERSION_CUSTOM;
        rf.sectors.get_mut(&2).unwrap()[5] = 0xAA;
        assert!(rf.read_chunk_checked(position).is_err(), "unknown compression must fail");

        rf.sectors.get_mut(&2).unwrap()[0..4].copy_from_slice(&1i32.to_be_bytes());
        rf.sectors.get_mut(&2).unwrap()[4] = VERSION_DEFLATE | EXTERNAL_STREAM_FLAG;
        assert!(rf.read_chunk_checked(position).is_err(), "missing external payload must fail");
    }

    #[test]
    fn external_marker_query_distinguishes_empty_inline_and_external_slots() {
        let position = pos(1, 2);
        let mut rf = RegionFile::new(VERSION_DEFLATE);
        assert_eq!(rf.has_external_chunk(position), Ok(false));

        rf.write_chunk(position, b"inline").unwrap();
        assert_eq!(rf.has_external_chunk(position), Ok(false));

        let index = rf.offset_index(position);
        let sector = sector_number(rf.offsets[index]) as usize;
        rf.sectors.get_mut(&sector).unwrap()[0..4].copy_from_slice(&1i32.to_be_bytes());
        rf.sectors.get_mut(&sector).unwrap()[4] = VERSION_DEFLATE | EXTERNAL_STREAM_FLAG;
        assert_eq!(rf.has_external_chunk(position), Ok(true));

        rf.sectors.get_mut(&sector).unwrap()[0..4].copy_from_slice(&2i32.to_be_bytes());
        assert!(rf.has_external_chunk(position).is_err(), "malformed external stub must fail");
    }

    #[test]
    fn invalid_versions_rejected_on_read() {
        let mut rf = RegionFile::new(VERSION_DEFLATE);
        rf.write_chunk(pos(0, 1), b"data").unwrap();
        // hand-craft an invalid version byte record
        let idx = rf.offset_index(pos(0, 1));
        let sn = 2;
        let mut sector = vec![0u8; SECTOR_BYTES];
        sector[0..4].copy_from_slice(&(9i32).to_be_bytes());
        sector[4] = 99; // unknown version
        sector[5..9].copy_from_slice(b"data");
        rf.sectors.insert(sn, sector);
        rf.offsets[idx] = pack_sector_offset(sn as u32, 1);
        assert_eq!(rf.read_chunk(pos(0, 1)), None);
    }
}
