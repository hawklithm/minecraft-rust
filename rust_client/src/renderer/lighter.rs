//! C3-3 lighting: read the server's sky/block light layers and turn them into
//! the `light_tint` vertex attribute consumed by the C3-2 fragment shader.
//!
//! Evidence:
//! - `rust_server/src/chunk_nbt.rs::DataLayer` — a 2048-byte nibble array,
//!   `index = (y << 8) | (z << 4) | x`, byte `i >> 1`, nibble `i & 1`,
//!   value `(byte >> (4 * nibble)) & 15`.
//! - `rust_server/src/worldgen.rs::light_data` — `sky_y_mask = (1<<24)-1`,
//!   one sky layer per section, zero block layers; light layer k belongs to
//!   the section at the k-th set bit of the mask.
//! - Pomme `world/block/model.rs::CardinalLighting::DEFAULT` (vanilla
//!   `cardinal_light`): down 0.5, up 1.0, north/south 0.8, west/east 0.6.
//!
//! Bounded boundary (honest): vanilla `LightEngine` does a proper 4-corner
//! bilinear interpolation of the *face's* outside light values and adds
//! ambient occlusion. Here we do a 4-neighbour average inside the current
//! section plus the vanilla face shade, with no AO and no cross-section
//! sampling. That is enough to make the world legible in C3-4, not a
//! pixel-exact lightmap reproduction.

use crate::world::ChunkData;

pub const SECTION_COUNT: usize = 24;
pub const MAX_LIGHT: f32 = 15.0;

/// Vanilla `CardinalLighting.DEFAULT`, indexed by `Face::code() - 1`.
/// Face order (see `mesher::Face`): NegX, PosX, NegY, PosY, NegZ, PosZ.
pub const FACE_SHADE: [f32; 6] = [
    0.6, // west  (-X)
    0.6, // east  (+X)
    0.5, // down  (-Y)
    1.0, // up    (+Y)
    0.8, // north (-Z)
    0.8, // south (+Z)
];

pub fn face_shade(face_code: u32) -> f32 {
    if face_code == 0 || face_code > 6 {
        return 1.0;
    }
    FACE_SHADE[(face_code - 1) as usize]
}

/// Read one nibble from a 2048-byte `DataLayer`.
/// Mirrors `rust_server/src/chunk_nbt.rs::DataLayer::get` exactly.
pub fn data_layer_get(layer: &[i8], x: usize, y: usize, z: usize) -> u8 {
    if layer.len() < 2048 {
        return 0;
    }
    let i = (y << 8) | (z << 4) | x;
    let pos = i >> 1;
    let nibble = (i & 1) as u32;
    ((layer[pos] as u8) >> (4 * nibble)) & 15
}

/// Map a section index to its light-layer index using the wire mask.
/// Layer k is the k-th set bit of `mask`. When a fixture sends no mask but
/// still sends one layer per section (C1's synthetic wires), fall back to the
/// identity mapping so decoding stays usable.
pub fn layer_index_for_section(mask: u64, si: usize, layer_count: usize) -> Option<usize> {
    if si >= SECTION_COUNT {
        return None;
    }
    let bit = 1u64 << si;
    let idx = if mask == 0 && layer_count >= SECTION_COUNT {
        si
    } else {
        if mask & bit == 0 {
            return None;
        }
        (mask & (bit - 1)).count_ones() as usize
    };
    if idx < layer_count {
        Some(idx)
    } else {
        None
    }
}

/// (sky, block) light levels at section-local coords. A section with no sky
/// layer is `empty_sky_y_mask` in vanilla = fully exposed sky (15); a missing
/// block layer means 0.
pub fn light_at(chunk: &ChunkData, si: usize, x: usize, y: usize, z: usize) -> (u8, u8) {
    let sky = layer_index_for_section(chunk.sky_y_mask, si, chunk.sky_light.len())
        .map(|k| data_layer_get(&chunk.sky_light[k], x, y, z))
        .unwrap_or(15);
    let block = layer_index_for_section(chunk.block_y_mask, si, chunk.block_light.len())
        .map(|k| data_layer_get(&chunk.block_light[k], x, y, z))
        .unwrap_or(0);
    (sky, block)
}

#[inline]
fn level(sky: u8, block: u8) -> f32 {
    (sky.max(block) as f32 / MAX_LIGHT).clamp(0.0, 1.0)
}

/// Bounded 4-neighbour smoothing: average the current cell with its four
/// horizontal in-section neighbours (out-of-section neighbours are skipped).
pub fn smooth_light(chunk: &ChunkData, si: usize, x: usize, y: usize, z: usize) -> f32 {
    let (s, b) = light_at(chunk, si, x, y, z);
    let mut sum = level(s, b);
    let mut n = 1.0;
    for (dx, dz) in [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)] {
        let nx = x as i32 + dx;
        let nz = z as i32 + dz;
        if (0..16).contains(&nx) && (0..16).contains(&nz) {
            let (ns, nb) = light_at(chunk, si, nx as usize, y, nz as usize);
            sum += level(ns, nb);
            n += 1.0;
        }
    }
    sum / n
}

/// Face normal for `Face::code()` (1..6). Vanilla samples the light of the
/// **air cell just outside the face**, not the solid block's own cell.
fn face_normal(code: u32) -> [i32; 3] {
    match code {
        1 => [-1, 0, 0], // -X
        2 => [1, 0, 0],  // +X
        3 => [0, -1, 0], // -Y
        4 => [0, 1, 0],  // +Y
        5 => [0, 0, -1], // -Z
        6 => [0, 0, 1],  // +Z
        _ => [0, 0, 0],
    }
}

/// `None` = the outside cell lies in a **neighbouring (unloaded) chunk**.
/// The mesher already treats unloaded neighbours as air when it emits a face;
/// the light sampler must agree, otherwise every exposed chunk-border cliff
/// is rendered black. `Some` = an in-chunk cell (possibly a different section).
fn outside_cell(
    si: usize,
    x: usize,
    y: usize,
    z: usize,
    n: [i32; 3],
) -> Option<(usize, usize, usize, usize)> {
    const MIN_Y: i32 = -64;
    const MAX_Y: i32 = 320;
    let abs_y = MIN_Y + si as i32 * 16 + y as i32 + n[1];
    let nx = x as i32 + n[0];
    let nz = z as i32 + n[2];
    if !(0..16).contains(&nx) || !(0..16).contains(&nz) {
        return None; // border of this chunk → sky-exposed in our world model
    }
    if abs_y < MIN_Y || abs_y >= MAX_Y {
        return Some((si, x, y, z)); // outside the world vertically: keep own cell
    }
    let rel = abs_y - MIN_Y;
    Some((rel as usize / 16, nx as usize, rel as usize % 16, nz as usize))
}

/// The `light_tint` vertex attribute (RGB brightness + alpha 1).
/// The C3-2 fragment shader multiplies the sampled atlas colour by this.
///
/// C3-4 evidence fix: rust_server's `worldgen` writes sky light 15 **only into
/// air cells above the terrain surface** (`by > top_solid && !is_solid(id)`);
/// every solid block's own cell is 0. Sampling the block's own cell therefore
/// renders the entire world almost black. Vanilla `LightEngine` uses the
/// outside neighbour, so `face_light` now shifts one block along the face
/// normal before smoothing. Side faces of buried blocks stay dark (correct),
/// while top faces see daylight.
pub fn face_light(chunk: &ChunkData, si: usize, x: usize, y: usize, z: usize, face_code: u32) -> [f32; 4] {
    face_light_full(chunk, si, x, y, z, face_code, face_code, 0)
}

/// E129: 完整的逐面光照。
///
/// * `sample_face` —— 采样**哪个方向的外侧空气格**（几何法线 `dir`）。
/// * `shade_face` —— `CardinalLighting.byFace` 的颜色倍率方向。
///   `BlockModelLighter.java:249-255` 的 `getDirectionalBrightness` 只在
///   `shade_direction_override != null` 时改这个倍率，**不改采样位置**
///   （`BlockModelLighter.java:155,168` 的 lightCoords 仍按真实面）。
/// * `emission` —— element `light_emission`（0..15）。vanilla
///   `LightCoordsUtil.lightCoordsWithEmission:63-69` 对 sky 与 block
///   **两个通道都取 `max(channel, emission)`**（不是加法），在面阴影之前。
pub fn face_light_full(
    chunk: &ChunkData, si: usize, x: usize, y: usize, z: usize,
    sample_face: u32, shade_face: u32, emission: u8,
) -> [f32; 4] {
    let n = face_normal(sample_face);
    let mut l = match outside_cell(si, x, y, z, n) {
        // Border face: the neighbour chunk is unloaded, so the mesher emitted
        // this face as exposed to air → full daylight.
        None => 1.0,
        Some((os, ox, oy, oz)) => smooth_light(chunk, os, ox, oy, oz),
    };
    if emission > 0 {
        l = l.max(emission as f32 / MAX_LIGHT);
    }
    // Small ambient floor so a fully unlit face is not pure black; the rest
    // is the vanilla per-face shade.
    let bright = (0.05 + 0.95 * l) * face_shade(shade_face);
    [bright, bright, bright, 1.0]
}

/// E129: `light_emission` 的便捷入口（采样面 = 阴影面 = `face_code`）。
pub fn face_light_with_emission(
    chunk: &ChunkData, si: usize, x: usize, y: usize, z: usize,
    face_code: u32, emission: u8,
) -> [f32; 4] {
    face_light_full(chunk, si, x, y, z, face_code, face_code, emission)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk_with_light(sky_mask: u64, block_mask: u64, sky: Vec<Vec<i8>>, block: Vec<Vec<i8>>) -> ChunkData {
        ChunkData {
            x: 0,
            z: 0,
            sections: Vec::new(),
            heightmaps: Vec::new(),
            sky_light: sky,
            block_light: block,
            sky_y_mask: sky_mask,
            block_y_mask: block_mask,
            empty_sky_y_mask: 0,
            empty_block_y_mask: 0,
        }
    }

    fn layer_with(values: &[(usize, usize, usize, u8)]) -> Vec<i8> {
        let mut data = vec![0i8; 2048];
        for &(x, y, z, v) in values {
            let i = (y << 8) | (z << 4) | x;
            let pos = i >> 1;
            let nibble = (i & 1) as u32;
            let b = data[pos] as u8;
            let mask = 0x0Fu8 << (4 * nibble);
            let shifted = (v & 15) << (4 * nibble);
            data[pos] = ((b & !mask) | (shifted & mask)) as i8;
        }
        data
    }

    #[test]
    fn data_layer_nibble_matches_vanilla_index() {
        // index = (y<<8)|(z<<4)|x ; byte = index>>1 ; nibble = index&1.
        let layer = layer_with(&[(0, 0, 0, 15), (1, 0, 0, 3), (0, 1, 0, 7), (15, 15, 15, 12)]);
        assert_eq!(data_layer_get(&layer, 0, 0, 0), 15);
        assert_eq!(data_layer_get(&layer, 1, 0, 0), 3);
        assert_eq!(data_layer_get(&layer, 0, 1, 0), 7);
        assert_eq!(data_layer_get(&layer, 15, 15, 15), 12);
        // (0,1,0) has index 256 -> byte 128, low nibble; (0,0,0) shares byte 0.
        assert_eq!(data_layer_get(&layer, 0, 0, 1), 0);
        assert_eq!(data_layer_get(&[0i8; 3], 0, 0, 0), 0, "short layer is safe");
    }

    #[test]
    fn face_shade_matches_vanilla_cardinal_lighting() {
        // Pomme model.rs::CardinalLighting::DEFAULT.
        assert_eq!(face_shade(1), 0.6); // west  -X
        assert_eq!(face_shade(2), 0.6); // east  +X
        assert_eq!(face_shade(3), 0.5); // down  -Y
        assert_eq!(face_shade(4), 1.0); // up    +Y
        assert_eq!(face_shade(5), 0.8); // north -Z
        assert_eq!(face_shade(6), 0.8); // south +Z
        assert_eq!(face_shade(0), 1.0); // unknown code -> no shade
        assert_eq!(face_shade(99), 1.0);
    }

    #[test]
    fn sky_mask_maps_layers_to_sections() {
        // Real rust_server: (1<<24)-1, one layer per section -> identity.
        let full = (1u64 << 24) - 1;
        assert_eq!(layer_index_for_section(full, 0, 24), Some(0));
        assert_eq!(layer_index_for_section(full, 4, 24), Some(4));
        assert_eq!(layer_index_for_section(full, 23, 24), Some(23));
        // Sparse mask: sections 0 and 2 -> layers 0 and 1.
        assert_eq!(layer_index_for_section(0b101, 0, 2), Some(0));
        assert_eq!(layer_index_for_section(0b101, 1, 2), None);
        assert_eq!(layer_index_for_section(0b101, 2, 2), Some(1));
        // C1 synthetic wires with no mask but 24 layers -> identity fallback.
        assert_eq!(layer_index_for_section(0, 7, 24), Some(7));
        // Out of range / missing layer.
        assert_eq!(layer_index_for_section(full, 24, 24), None);
        assert_eq!(layer_index_for_section(full, 3, 2), None);
    }

    #[test]
    fn light_defaults_when_no_layers() {
        let c = chunk_with_light(0, 0, Vec::new(), Vec::new());
        assert_eq!(light_at(&c, 4, 0, 0, 0), (15, 0));
    }

    /// C3-4 evidence: server sky light lives in AIR cells, never in the solid
    /// block cell. A top face must therefore read the cell above it (bright),
    /// while a side face at the same height stays dark.
    #[test]
    fn face_light_samples_the_outside_air_cell() {
        let mut layers = vec![vec![0i8; 2048]; 24];
        layers[5] = vec![-1i8; 2048]; // section 5 (y 16..31): full daylight
        let c = chunk_with_light((1u64 << 24) - 1, 0, layers, Vec::new());
        // Block at section 4 / y=15, i.e. absolute y=15. Its UP neighbour is
        // absolute y=16 → section 5 (daylight). Side neighbour stays in 4.
        let top = face_light(&c, 4, 5, 15, 5, 4);
        let side = face_light(&c, 4, 5, 15, 5, 1);
        assert!(top[0] > 0.9, "top face should see daylight, got {}", top[0]);
        assert!(side[0] < 0.1, "buried side face should stay dark, got {}", side[0]);
    }

    /// A face on the chunk border is emitted by the mesher as "exposed to
    /// air" (unloaded neighbour). Lighting must agree, or the entire visible
    /// cliff of a single-chunk world renders black.
    #[test]
    fn chunk_border_face_is_sky_exposed() {
        let layers = vec![vec![0i8; 2048]; 24]; // no light anywhere in-chunk
        let c = chunk_with_light((1u64 << 24) - 1, 0, layers, Vec::new());
        let border_west = face_light(&c, 4, 0, 5, 5, 1); // -X, outside x = -1
        let border_north = face_light(&c, 4, 5, 5, 0, 5); // -Z, outside z = -1
        let interior = face_light(&c, 4, 5, 5, 5, 1); // -X, outside x = 4
        assert!(border_west[0] > 0.5, "border face must see daylight");
        assert!(border_north[0] > 0.7, "border face must see daylight");
        assert!(interior[0] < 0.1, "buried interior face stays dark");
    }

    /// Real-wire acceptance: the genuine 67717-byte chunk from rust_server
    /// must produce daylight-lit top faces once outside-cell sampling is used.
    #[test]
    fn real_server_chunk_top_faces_are_daylit() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("work")
            .join("chunk_wire.bin");
        if !path.is_file() {
            return;
        }
        let payload = std::fs::read(path).expect("read chunk_wire.bin");
        let chunk = crate::world::decode_level_chunk_with_light(&payload);
        let world = crate::world::World::new();
        let mut w = world;
        w.insert_chunk(chunk.clone());
        let mesh = crate::renderer::mesher::mesh_chunk(&chunk, &w);
        let up: Vec<f32> = mesh
            .face_codes
            .iter()
            .enumerate()
            .filter(|(_, c)| **c == 4)
            .map(|(q, _)| mesh.vertices[q * 4].light_tint[0])
            .collect();
        assert!(!up.is_empty(), "real chunk has top faces");
        let lit = up.iter().filter(|&&v| v > 0.8).count();
        assert!(lit > 0, "no daylit top face among {} UP quads", up.len());
    }

    #[test]
    fn brighter_light_raises_tint_and_face_shade_applies() {
        let dim = layer_with(&[]); // all zeros
        let bright = {
            let mut data = vec![0i8; 2048];
            // Fill every nibble with 15.
            for b in data.iter_mut() {
                *b = -1i8; // 0xFF -> both nibbles 15
            }
            data
        };
        let c_dim = chunk_with_light(1 << 4, 0, vec![dim], Vec::new());
        let c_bright = chunk_with_light(1 << 4, 0, vec![bright], Vec::new());
        assert_eq!(light_at(&c_dim, 4, 0, 0, 0), (0, 0));
        assert_eq!(light_at(&c_bright, 4, 0, 0, 0), (15, 0));
        let top_dim = face_light(&c_dim, 4, 0, 0, 0, 4); // up face
        let top_bright = face_light(&c_bright, 4, 0, 0, 0, 4);
        assert!(top_bright[0] > top_dim[0]);
        // Same light, down face is half as bright as up face.
        let down = face_light(&c_bright, 4, 0, 0, 0, 3);
        assert!((down[0] - top_bright[0] * 0.5).abs() < 1e-5);
        assert_eq!(top_bright[3], 1.0);
    }
}
