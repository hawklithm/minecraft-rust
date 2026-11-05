//! Anvil region-file format (L3-301 part 2), replicated from
//! `net.minecraft.world.level.chunk.storage.RegionFile` / `RegionBitmap` /
//! `RegionFileVersion` (decompiled server-26.3.jar).
//!
//! Evidence (work/FINDINGS_LEDGER.md E22):
//!  - File = 8192-byte header (1024 BE int32 chunk offsets, then 1024 BE int32
//!    timestamps = seconds since epoch) + 1022 data sectors of 4096 bytes.
//!    Sectors 0 and 1 are reserved (usedSectors.force(0, 2), RegionFile.java
//!    L88). 26.3 keeps NO bitmap block on disk — the allocation bitmap is
//!    rebuilt from the offset table at load (L89-106).
//!  - Offset packing: `(sectorNumber << 8) | numSectors`; value 0 = absent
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

use std::io::Write;
use flate2::Compression;
use flate2::bufread::GzDecoder;
use flate2::write::{GzEncoder, ZlibDecoder, ZlibEncoder};
use std::collections::HashMap;
use std::io::Cursor;

pub const SECTOR_BYTES: usize = 4096;
pub const SECTOR_INTS: usize = 1024;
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
    used: Vec<bool>,
}

impl RegionBitmap {
    pub fn new() -> Self {
        let mut used = vec![false; SECTOR_INTS];
        used[0] = true;
        used[1] = true;
        RegionBitmap { used }
    }

    pub fn force(&mut self, position: usize, size: usize) {
        for s in position..position + size {
            if s < self.used.len() {
                self.used[s] = true;
            }
        }
    }

    pub fn free(&mut self, position: usize, size: usize) {
        for s in position..position + size {
            if s < self.used.len() {
                self.used[s] = false;
            }
        }
    }

    /// allocate(size): scan for the first free run of `size` sectors
    /// (nextClearBit/nextSetBit logic, L20-34).
    pub fn allocate(&mut self, size: usize) -> Option<usize> {
        let mut start = 0usize;
        while start < self.used.len() {
            // next clear bit from start
            let free_start = match self.used[start..].iter().position(|&b| !b) {
                Some(off) => start + off,
                None => return None,
            };
            // next set bit from free_start
            let free_end = match self.used[free_start..].iter().position(|&b| b) {
                Some(off) => free_start + off,
                None => self.used.len(),
            };
            if free_end - free_start >= size {
                self.force(free_start, size);
                return Some(free_start);
            }
            start = free_end;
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

pub fn external_chunk_path(x: i32, z: i32) -> String {
    format!("c.{x}.{z}{EXTERNAL_FILE_EXTENSION}")
}

/// In-memory RegionFile: header table + sector store + external chunk files.
#[derive(Debug, Clone)]
pub struct RegionFile {
    pub offsets: Vec<u32>,
    pub timestamps: Vec<u32>,
    bitmap: RegionBitmap,
    /// Sector 2..1024 contents, each SECTOR_BYTES.
    sectors: Vec<Vec<u8>>,
    /// External .mcc payloads keyed by (x, z).
    pub external: HashMap<(i32, i32), Vec<u8>>,
    version: u8,
}

impl RegionFile {
    pub fn new(version: u8) -> Self {
        RegionFile {
            offsets: vec![0; SECTOR_INTS],
            timestamps: vec![0; SECTOR_INTS],
            bitmap: RegionBitmap::new(),
            sectors: vec![vec![0; SECTOR_BYTES]; SECTOR_INTS - RESERVED_SECTORS],
            external: HashMap::new(),
            version,
        }
    }

    pub fn epoch_seconds() -> u32 {
        use std::time::{SystemTime, UNIX_EPOCH};
        SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as u32).unwrap_or(0)
    }

    /// RegionFile constructor load path (L89-106): rebuild offsets + bitmap
    /// from a raw file image, zeroing invalid entries.
    pub fn from_file_bytes(mut bytes: Vec<u8>, version: u8) -> Self {
        let mut rf = RegionFile::new(version);
        if bytes.len() < 8192 {
            bytes.resize(8192, 0);
        }
        for i in 0..SECTOR_INTS {
            let v = u32::from_be_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
            let ts = u32::from_be_bytes(bytes[(4096 + i * 4)..(4096 + i * 4 + 4)].try_into().unwrap());
            if v == 0 {
                continue;
            }
            let sn = sector_number(v) as usize;
            let ns = num_sectors(v) as usize;
            if sn < RESERVED_SECTORS || ns == 0 || sn >= SECTOR_INTS || sn * SECTOR_BYTES > bytes.len() {
                continue; // invalid -> stays zeroed
            }
            rf.offsets[i] = v;
            rf.timestamps[i] = ts;
            // copy sector data out of the file image
            for s in sn..sn + ns {
                let src = s * SECTOR_BYTES;
                if src + SECTOR_BYTES <= bytes.len() {
                    rf.sectors[s - RESERVED_SECTORS].copy_from_slice(&bytes[src..src + SECTOR_BYTES]);
                }
            }
            rf.bitmap.force(sn, ns);
        }
        // truncate the sector store to what the file actually held
        if bytes.len() < 8192 + (SECTOR_INTS - RESERVED_SECTORS) * SECTOR_BYTES {
            let held = (bytes.len() - 8192) / SECTOR_BYTES + RESERVED_SECTORS;
            rf.sectors.truncate(held.saturating_sub(RESERVED_SECTORS));
        }
        rf
    }

    /// Serialize back to the on-disk layout (8192 header + sector data).
    pub fn to_file_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(8192 + self.sectors.len() * SECTOR_BYTES);
        for i in 0..SECTOR_INTS {
            out.extend_from_slice(&self.offsets[i].to_be_bytes());
        }
        for i in 0..SECTOR_INTS {
            out.extend_from_slice(&self.timestamps[i].to_be_bytes());
        }
        for sector in &self.sectors {
            out.extend_from_slice(sector);
        }
        out
    }

    fn offset_index(&self, pos: ChunkPos2D) -> usize {
        ((pos.z & 0xF) * 16 + (pos.x & 0xF)) as usize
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

    fn version_byte(&self, v: u32) -> u8 {
        // read from the record header in the sector store
        let sn = sector_number(v) as usize;
        let ns = num_sectors(v) as usize;
        let mut buf = Vec::new();
        for s in sn..sn + ns {
            if s >= RESERVED_SECTORS && s - RESERVED_SECTORS < self.sectors.len() {
                buf.extend_from_slice(&self.sectors[s - RESERVED_SECTORS]);
            }
        }
        buf.get(4).copied().unwrap_or(0)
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
            VERSION_LZ4 => Ok(lz4_flex::block::compress(raw)),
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
            // LZ4 block frames carry the source size as a little-endian u32 header
            VERSION_LZ4 => {
                if data.len() < 4 {
                    return Err("lz4 frame too short".to_string());
                }
                let src_len = u32::from_le_bytes(data[0..4].try_into().unwrap()) as usize;
                let mut out = lz4_flex::block::decompress(data, src_len).map_err(|e| e.to_string())?;
                out.truncate(src_len); // frame header is the authoritative source size
                Ok(out)
            }
            VERSION_CUSTOM => Err(format!("custom compression id {version} (rejected, as in Java)")),
            _ => Err(format!("invalid chunk stream version {version}")),
        }
    }

    /// write() (RegionFile.java L293-334): allocate sectors (or an external
    /// file at >= 256), patch the header, update the timestamp.
    pub fn write_chunk(&mut self, pos: ChunkPos2D, nbt: &[u8]) -> Result<(), String> {
        let compressed = self.compress(nbt)?;
        // record = [int32 length][version byte][compressed]; length counts the
        // version byte (Java: streamLength = length - 1)
        let full = CHUNK_HEADER_SIZE + compressed.len();
        let sectors_needed = size_to_sectors(full);
        let idx = self.offset_index(pos);
        let old = self.offsets[idx];
        if old != 0 {
            let sn = sector_number(old) as usize;
            let ns = num_sectors(old) as usize;
            self.bitmap.free(sn, ns);
        }
        if sectors_needed >= EXTERNAL_CHUNK_THRESHOLD {
            // external stream: 1-sector stub, payload to .mcc
            let sn = self.bitmap.allocate(1).ok_or("region out of sectors")?;
            self.external.insert((pos.x, pos.z), compressed);
            let mut buf = vec![0; SECTOR_BYTES];
            buf[0..4].copy_from_slice(&1i32.to_be_bytes());
            buf[4] = self.version | EXTERNAL_STREAM_FLAG;
            let dst = sn - RESERVED_SECTORS;
            if dst < self.sectors.len() {
                self.sectors[dst] = buf;
            } else {
                self.sectors.push(buf);
            }
            self.offsets[idx] = pack_sector_offset(sn as u32, 1);
        } else {
            let sn = self.bitmap.allocate(sectors_needed).ok_or("region out of sectors")?;
            let mut buf = vec![0; full];
            buf[0..4].copy_from_slice(&((compressed.len() + 1) as i32).to_be_bytes());
            buf[4] = self.version;
            buf[5..].copy_from_slice(&compressed);
            for (i, chunk) in buf.chunks(SECTOR_BYTES).enumerate() {
                let dst = sn + i - RESERVED_SECTORS;
                if dst < self.sectors.len() {
                    self.sectors[dst][..chunk.len()].copy_from_slice(chunk);
                } else {
                    let mut sector = vec![0; SECTOR_BYTES];
                    sector[..chunk.len()].copy_from_slice(chunk);
                    self.sectors.push(sector);
                }
            }
            self.offsets[idx] = pack_sector_offset(sn as u32, sectors_needed as u32);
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
            if s >= RESERVED_SECTORS {
                if let Some(sector) = self.sectors.get(s - RESERVED_SECTORS) {
                    buf.extend_from_slice(sector);
                }
            }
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

    /// clear() (L258-273): zero the header entry, free sectors, drop external.
    pub fn clear(&mut self, pos: ChunkPos2D) {
        let idx = self.offset_index(pos);
        let old = self.offsets[idx];
        if old == 0 {
            return;
        }
        self.offsets[idx] = 0;
        self.timestamps[idx] = Self::epoch_seconds();
        self.external.remove(&(pos.x, pos.z));
        let sn = sector_number(old) as usize;
        let ns = num_sectors(old) as usize;
        self.bitmap.free(sn, ns);
    }

    pub fn sector_count(&self) -> usize {
        self.sectors.len() + RESERVED_SECTORS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let idx = (10 & 0xF) * 16 + (10 & 0xF);
        bad[idx * 4..idx * 4 + 4].copy_from_slice(&1u32.to_be_bytes());
        let rf3 = RegionFile::from_file_bytes(bad, VERSION_DEFLATE);
        assert!(!rf3.does_chunk_exist(pos(10, 10)));
        assert!(rf3.does_chunk_exist(pos(2, 3)));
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
        rf.sectors[sn - RESERVED_SECTORS] = sector;
        rf.offsets[idx] = pack_sector_offset(sn as u32, 1);
        assert_eq!(rf.read_chunk(pos(0, 1)), None);
    }
}
