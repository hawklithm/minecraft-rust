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

/// Map a world-section index to the corresponding padded wire-mask bit.
/// Wire bit 0 is the light section below the dimension; world section 0 is bit 1.
/// Layer k is the k-th set bit of `mask`. Synthetic maskless C1 fixtures keep
/// their identity fallback.
pub fn layer_index_for_section(mask: u64, si: usize, layer_count: usize) -> Option<usize> {
    if si >= SECTION_COUNT {
        return None;
    }
    let bit = 1u64 << (si + 1);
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

/// (sky, block) light levels at section-local coords. World section `si` uses
/// wire bit `si + 1`; any lower padding layer remains ahead of it in wire order.
/// A section with no sky data layer reads as sky 15; missing block light reads 0.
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
    chunk: &ChunkData,
    si: usize,
    x: usize,
    y: usize,
    z: usize,
    n: [i32; 3],
) -> Option<(usize, usize, usize, usize)> {
    let abs_y = chunk.section_y(si) + y as i32 + n[1];
    let nx = x as i32 + n[0];
    let nz = z as i32 + n[2];
    if !(0..16).contains(&nx) || !(0..16).contains(&nz) {
        return None; // border of this chunk → sky-exposed in our world model
    }
    let Some(os) = chunk.section_index(abs_y) else {
        return Some((si, x, y, z)); // outside the world vertically: keep own cell
    };
    Some((os, nx as usize, (abs_y - chunk.min_y()) as usize & 15, nz as usize))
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
    let mut l = match outside_cell(chunk, si, x, y, z, n) {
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

/// `BlockBehaviour#getShadeBrightness` (`BlockBehaviour.java`): a full
/// collision block contributes 0.2, anything else 1.0.
const OCCLUDED_SHADE: f32 = 0.2;
const OPEN_SHADE: f32 = 1.0;

/// Corner adjacency for one face: the two edge neighbours and the diagonal,
/// expressed as unit offsets from the **outside** cell.
///
/// `Direction` order matches `face_normal` (1..6 = -X, +X, -Y, +Y, -Z, +Z).
fn corner_offsets(face_code: u32) -> ([[i32; 3]; 2], [[i32; 3]; 2], [[i32; 3]; 4]) {
    // For a face, the two in-plane axes are the other two directions.
    // edge_a / edge_b are the two side neighbours; diag_00..diag_11 are the
    // four diagonals combining them (vanilla's corners[0..4] pairs).
    match face_code {
        // -X / +X face: plane is YZ
        1 | 2 => (
            [[0, -1, 0], [0, 1, 0]],
            [[0, 0, -1], [0, 0, 1]],
            [[0, -1, -1], [0, -1, 1], [0, 1, -1], [0, 1, 1]],
        ),
        // -Y / +Y face: plane is XZ
        3 | 4 => (
            [[-1, 0, 0], [1, 0, 0]],
            [[0, 0, -1], [0, 0, 1]],
            [[-1, 0, -1], [-1, 0, 1], [1, 0, -1], [1, 0, 1]],
        ),
        // -Z / +Z face: plane is XY
        5 | 6 => (
            [[-1, 0, 0], [1, 0, 0]],
            [[0, -1, 0], [0, 1, 0]],
            [[-1, -1, 0], [-1, 1, 0], [1, -1, 0], [1, 1, 0]],
        ),
        _ => (
            [[0, 0, 0], [0, 0, 0]],
            [[0, 0, 0], [0, 0, 0]],
            [[0, 0, 0], [0, 0, 0], [0, 0, 0], [0, 0, 0]],
        ),
    }
}

/// Shade brightness at an in-chunk offset from `base`, using the caller's
/// `is_full` predicate. Out-of-chunk cells are treated as open (the mesher
/// already renders those faces as exposed).
fn shade_at<F: Fn(usize, usize, usize) -> bool>(
    si: usize, base: (usize, usize, usize), off: [i32; 3], is_full: F,
) -> f32 {
    let (bx, by, bz) = base;
    let nx = bx as i32 + off[0];
    let ny = by as i32 + off[1];
    let nz = bz as i32 + off[2];
    if !(0..16).contains(&nx) || !(0..16).contains(&ny) || !(0..16).contains(&nz) {
        return OPEN_SHADE;
    }
    let _ = si;
    if is_full(nx as usize, ny as usize, nz as usize) {
        OCCLUDED_SHADE
    } else {
        OPEN_SHADE
    }
}

/// Per-vertex light for a quad face, with ambient occlusion.
///
/// Returns `[[r,g,b,a]; 4]` in **corner order** (`q.corners` order). The
/// caller writes each vertex with its own value instead of a single face
/// colour.
///
/// `is_full(x, y, z)` must answer `isCollisionShapeFullBlock` for a
/// section-local cell.
pub fn face_light_ao<F>(
    chunk: &ChunkData, si: usize, x: usize, y: usize, z: usize,
    sample_face: u32, shade_face: u32, emission: u8, is_full: F,
) -> [[f32; 4]; 4]
where
    F: Fn(usize, usize, usize) -> bool + Copy,
{
    // The face's own light (already includes emission + smooth light).
    let face_lt = face_light_full(chunk, si, x, y, z, sample_face, shade_face, emission);
    let base_bright = face_lt[0] / face_shade(shade_face).max(1e-6);

    let n = face_normal(sample_face);
    // vanilla: basePosition = pos + direction for a cubic face.
    let base = (
        (x as i32 + n[0]) as usize,
        (y as i32 + n[1]) as usize,
        (z as i32 + n[2]) as usize,
    );
    // If the outside cell fell out of the chunk the base is meaningless; fall
    // back to a flat face (all four corners equal).
    let in_chunk = (0..16).contains(&(x as i32 + n[0]))
        && (0..16).contains(&(y as i32 + n[1]))
        && (0..16).contains(&(z as i32 + n[2]));

    if !in_chunk {
        return [face_lt; 4];
    }

    let (edge_a, edge_b, diag) = corner_offsets(sample_face);
    let center_shade = if is_full(base.0, base.1, base.2) {
        OCCLUDED_SHADE
    } else {
        OPEN_SHADE
    };

    let s_a0 = shade_at(si, base, edge_a[0], is_full);
    let s_a1 = shade_at(si, base, edge_a[1], is_full);
    let s_b0 = shade_at(si, base, edge_b[0], is_full);
    let s_b1 = shade_at(si, base, edge_b[1], is_full);
    let d00 = shade_at(si, base, diag[0], is_full);
    let d01 = shade_at(si, base, diag[1], is_full);
    let d10 = shade_at(si, base, diag[2], is_full);
    let d11 = shade_at(si, base, diag[3], is_full);

    // vanilla's four vertex averages (`lightLevel1..4`):
    //   v0 = (shade3 + shade0 + corner03 + center) / 4
    //   v1 = (shade2 + shade0 + corner02 + center) / 4
    //   v2 = (shade2 + shade1 + corner12 + center) / 4
    //   v3 = (shade3 + shade1 + corner13 + center) / 4
    // with corners[0]=edge_b[0], [1]=edge_b[1], [2]=edge_a[0], [3]=edge_a[1]
    // and corner02 = diag combining corners[0]+corners[2], etc.
    let shade0 = s_b0;
    let shade1 = s_b1;
    let shade2 = s_a0;
    let shade3 = s_a1;
    let corner02 = d00; // corners[0] + corners[2]
    let corner03 = d01; // corners[0] + corners[3]
    let corner12 = d10; // corners[1] + corners[2]
    let corner13 = d11; // corners[1] + corners[3]

    let v0 = (shade3 + shade0 + corner03 + center_shade) * 0.25;
    let v1 = (shade2 + shade0 + corner02 + center_shade) * 0.25;
    let v2 = (shade2 + shade1 + corner12 + center_shade) * 0.25;
    let v3 = (shade3 + shade1 + corner13 + center_shade) * 0.25;

    // vanilla remaps the corner order per face (`AmbientVertexRemap`).
    let remap: [usize; 4] = match sample_face {
        3 => [0, 1, 2, 3], // DOWN
        4 => [2, 3, 0, 1], // UP
        5 => [3, 0, 1, 2], // NORTH
        6 => [0, 1, 2, 3], // SOUTH
        1 => [3, 0, 1, 2], // WEST
        2 => [1, 2, 3, 0], // EAST
        _ => [0, 1, 2, 3],
    };
    let shades = [v0, v1, v2, v3];
    let mut out = [[0.0f32; 4]; 4];
    for corner in 0..4 {
        let s = shades[remap[corner]];
        // AO scales the sampled brightness; the face shade is applied once.
        let bright = (0.05 + 0.95 * base_bright * s) * face_shade(shade_face);
        out[corner] = [bright, bright, bright, 1.0];
    }
    out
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
            min_y: -64,
            sections: (0..SECTION_COUNT)
                .map(|_| crate::world::SectionData { blocks: vec![0; 4096], biomes: vec![0; 64] })
                .collect(),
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
        // Official wire world sections occupy bits 1..=24; bit 0/25 pad the ends.
        let full = (1u64 << 25) - 2;
        assert_eq!(layer_index_for_section(full, 0, 24), Some(0));
        assert_eq!(layer_index_for_section(full, 4, 24), Some(4));
        assert_eq!(layer_index_for_section(full, 23, 24), Some(23));
        // Lower and upper padding layers count in wire order but are never world sections.
        let with_padding = full | 1 | (1u64 << 25);
        assert_eq!(layer_index_for_section(with_padding, 0, 26), Some(1));
        assert_eq!(layer_index_for_section(with_padding, 23, 26), Some(24));
        assert_eq!(layer_index_for_section(with_padding, 24, 26), None);
        // Sparse world sections 0 and 2, with both padding bits also present.
        let sparse = 1 | (1 << 1) | (1 << 3) | (1 << 25);
        assert_eq!(layer_index_for_section(sparse, 0, 4), Some(1));
        assert_eq!(layer_index_for_section(sparse, 1, 4), None);
        assert_eq!(layer_index_for_section(sparse, 2, 4), Some(2));
        // C1 synthetic wires with no mask but 24 layers -> identity fallback.
        assert_eq!(layer_index_for_section(0, 7, 24), Some(7));
        // Out of range / missing layer.
        assert_eq!(layer_index_for_section(full, 24, 24), None);
        assert_eq!(layer_index_for_section(full, 3, 2), None);
    }

    #[test]
    fn light_at_skips_wire_padding_and_reads_world_sections() {
        let mut sky = vec![layer_with(&[(0, 0, 0, 1)]), layer_with(&[(0, 0, 0, 5)])];
        sky.push(layer_with(&[(0, 0, 0, 7)]));
        sky.push(layer_with(&[(0, 0, 0, 11)]));
        let mut block = vec![layer_with(&[(0, 0, 0, 2)]), layer_with(&[(0, 0, 0, 3)])];
        block.push(layer_with(&[(0, 0, 0, 9)]));
        block.push(layer_with(&[(0, 0, 0, 12)]));
        let mask = 1 | (1 << 1) | (1 << 24) | (1 << 25);
        let chunk = chunk_with_light(mask, mask, sky, block);

        // The first and last data layers belong to padding bits 0 and 25.
        assert_eq!(light_at(&chunk, 0, 0, 0, 0), (5, 3));
        assert_eq!(light_at(&chunk, 23, 0, 0, 0), (7, 9));
        assert_eq!(layer_index_for_section(mask, 24, 4), None);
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
        let c = chunk_with_light((1u64 << 25) - 2, 0, layers, Vec::new());
        // Block at section 4 / y=15, i.e. absolute y=15. Its UP neighbour is
        // absolute y=16 → section 5 (daylight). Side neighbour stays in 4.
        let top = face_light(&c, 4, 5, 15, 5, 4);
        let side = face_light(&c, 4, 5, 15, 5, 1);
        assert!(top[0] > 0.9, "top face should see daylight, got {}", top[0]);
        assert!(side[0] < 0.1, "buried side face should stay dark, got {}", side[0]);
    }

    #[test]
    fn native_flat_lighting_crosses_sections_and_clamps_at_dimension_bounds() {
        let mut layers = vec![vec![0i8; 2048]; SECTION_COUNT];
        layers[1] = vec![-1i8; 2048];
        let c = chunk_with_light((1u64 << 25) - 2, 0, layers, Vec::new());
        let top = face_light(&c, 0, 5, 15, 5, 4);
        let side = face_light(&c, 0, 5, 15, 5, 1);
        assert!(top[0] > 0.9, "Y=-49 top face must sample native flat Y=-48: {top:?}");
        assert!(side[0] < 0.1, "side face remains in dark section zero: {side:?}");
        assert!(face_light(&c, 0, 5, 0, 5, 3)[0] < 0.1, "below Y=-64 keeps own light");
        assert!(face_light(&c, 23, 5, 15, 5, 4)[0] < 0.1, "above Y=319 keeps own light");
    }

    /// A face on the chunk border is emitted by the mesher as "exposed to
    /// air" (unloaded neighbour). Lighting must agree, or the entire visible
    /// cliff of a single-chunk world renders black.
    #[test]
    fn chunk_border_face_is_sky_exposed() {
        let layers = vec![vec![0i8; 2048]; 24]; // no light anywhere in-chunk
        let c = chunk_with_light((1u64 << 25) - 2, 0, layers, Vec::new());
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
        let c_dim = chunk_with_light(1 << 5, 0, vec![dim], Vec::new());
        let c_bright = chunk_with_light(1 << 5, 0, vec![bright], Vec::new());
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

    #[test]
    fn ao_uses_the_vanilla_occluded_shade_of_point_two() {
        assert_eq!(OCCLUDED_SHADE, 0.2);
        assert_eq!(OPEN_SHADE, 1.0);
    }

    #[test]
    fn an_unoccluded_face_keeps_a_uniform_brightness() {
        let sky = vec![vec![0i8; 2048]; 1];
        let blk = vec![vec![0i8; 2048]; 1];
        let chunk = chunk_with_light(1, 1, sky, blk);
        // Nothing around the face: every corner sees OPEN_SHADE.
        let ao = face_light_ao(&chunk, 0, 4, 4, 4, 4, 4, 0, |_, _, _| false);
        let first = ao[0][0];
        for c in &ao {
            assert!((c[0] - first).abs() < 1e-5, "uniform: {ao:?}");
        }
    }

    #[test]
    fn a_full_block_next_to_the_face_darkens_the_touching_corners() {
        let sky = vec![vec![0i8; 2048]; 1];
        let blk = vec![vec![0i8; 2048]; 1];
        let chunk = chunk_with_light(1, 1, sky, blk);
        // UP face at (4,4,4): the outside cell is (4,5,4); block its -X edge.
        let ao_open = face_light_ao(&chunk, 0, 4, 4, 4, 4, 4, 0, |_, _, _| false);
        let ao_blocked = face_light_ao(&chunk, 0, 4, 4, 4, 4, 4, 0, |x, y, z| {
            x == 3 && y == 5 && z == 4
        });
        assert!(
            ao_blocked.iter().any(|c| c[0] < ao_open[0][0] - 1e-4),
            "an occluder must darken at least one corner: open={ao_open:?} blocked={ao_blocked:?}"
        );
    }

    #[test]
    fn ao_leaves_an_out_of_chunk_face_flat() {
        let sky = vec![vec![0i8; 2048]; 1];
        let blk = vec![vec![0i8; 2048]; 1];
        let chunk = chunk_with_light(1, 1, sky, blk);
        // x = 0, UP face: outside cell is (0,1,0) which is inside, so use the
        // -X face at x=0 where the outside cell falls out of the chunk.
        let ao = face_light_ao(&chunk, 0, 0, 4, 4, 1, 1, 0, |_, _, _| true);
        for c in &ao {
            assert!((c[0] - ao[0][0]).abs() < 1e-5, "flat fallback: {ao:?}");
        }
    }

}
