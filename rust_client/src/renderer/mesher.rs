//! C3-3 greedy mesher: turn C1's decoded chunk world into block-face geometry
//! consumable by the C3-2 pipeline.
//!
//! Vertices are exactly `renderer::pipeline::BlockVertex` (48 bytes, six
//! locations) and use the packing helpers from that module, so the WGSL vertex
//! shader decodes them without any further translation:
//!   local = pos * POS_RANGE(24) - POS_BIAS(4)  => section-local block coords
//!   rel   = (origin - camera_block) - camera_pos + local
//!
//! Algorithm (standard greedy meshing): for each section and each of the six
//! face directions, build a 16×16 visibility+material mask for every slice
//! along the face normal, then merge adjacent cells with identical
//! `(block, sky_light, block_light)` keys into maximal rectangles. One quad =
//! 4 vertices + 6 indices.
//!
//! Evidence: Pomme `renderer/chunk/mesher.rs` (greedy quads + face shading);
//! `renderer/pipeline.rs` (vertex packing constants, laid down in E51);
//! `rust_client/src/world.rs` (24 sections, index 0 = y -64..-49).
//!
//! Bounded boundary (honest): every non-air block is treated as an opaque
//! full cube with one sprite per face — no glass/leaves/fluid transparency, no
//! block models, no AO, no per-corner smooth light, no cross-chunk meshing
//! (unloaded neighbours are simply treated as exposed). Greedy quads do not
//! repeat the sprite texture across their area.

use crate::renderer::atlas::pack_sprite;
use crate::renderer::lighter::{face_light, light_at};
use crate::renderer::pipeline::{BlockVertex, SPRITE_BITS, pack_uv, quantize_coord};
use crate::world::{ChunkData, SectionData, World};

pub const AIR: u32 = 0;
pub const SECTION_COUNT: usize = 24;
pub const SECTION_Y_MIN: i32 = -64;

/// The six cube faces. `code()` is 1..=6 and indexes `lighter::FACE_SHADE`;
/// it also occupies the top 3 bits of the packed sprite field.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Face {
    NegX,
    PosX,
    NegY,
    PosY,
    NegZ,
    PosZ,
}

impl Face {
    pub const ALL: [Face; 6] = [
        Face::NegX, Face::PosX, Face::NegY, Face::PosY, Face::NegZ, Face::PosZ,
    ];

    pub fn code(self) -> u32 {
        match self {
            Face::NegX => 1,
            Face::PosX => 2,
            Face::NegY => 3,
            Face::PosY => 4,
            Face::NegZ => 5,
            Face::PosZ => 6,
        }
    }

    pub fn normal(self) -> [i32; 3] {
        match self {
            Face::NegX => [-1, 0, 0],
            Face::PosX => [1, 0, 0],
            Face::NegY => [0, -1, 0],
            Face::PosY => [0, 1, 0],
            Face::NegZ => [0, 0, -1],
            Face::PosZ => [0, 0, 1],
        }
    }

    /// Axis the normal lies on (0=X, 1=Y, 2=Z).
    pub fn axis(self) -> usize {
        match self {
            Face::NegX | Face::PosX => 0,
            Face::NegY | Face::PosY => 1,
            _ => 2,
        }
    }
}

/// The two in-plane axes (u, v) for a normal axis. Both advance positively;
/// winding is corrected afterwards via the cross product.
fn plane_axes(axis: usize) -> (usize, usize) {
    match axis {
        0 => (1, 2), // X faces: u=Y, v=Z
        1 => (0, 2), // Y faces: u=X, v=Z
        _ => (0, 1), // Z faces: u=X, v=Y
    }
}

fn unit(axis: usize) -> [i32; 3] {
    let mut v = [0i32; 3];
    v[axis] = 1;
    v
}

fn cross(a: [i32; 3], b: [i32; 3]) -> [i32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: [i32; 3], b: [i32; 3]) -> i32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// True when the A,B,C,D winding must be flipped so the triangle normal
/// points along the face normal (pipeline uses Back cull + CCW front face).
fn flip_winding(face: Face, u_axis: usize, v_axis: usize) -> bool {
    let c = cross(unit(u_axis), unit(v_axis));
    dot(c, face.normal()) < 0
}

/// Mesh for one chunk. `vertices`/`indices` feed a vertex + index buffer in
/// C3-4; `face_codes` records one code per quad (used by tests / debugging).
#[derive(Debug, Clone, Default)]
pub struct ChunkMesh {
    pub vertices: Vec<BlockVertex>,
    pub indices: Vec<u32>,
    pub face_codes: Vec<u32>,
}

impl ChunkMesh {
    pub fn quad_count(&self) -> usize {
        self.face_codes.len()
    }
    pub fn is_empty(&self) -> bool {
        self.face_codes.is_empty()
    }
}

/// Absolute block Y of a section's bottom layer.
pub fn section_y(si: usize) -> i32 {
    SECTION_Y_MIN + si as i32 * 16
}

/// Block id of the neighbour of `p` along `n`, in absolute terms.
/// In-section neighbours are read directly; out-of-section ones go through
/// `World` (unloaded chunks / out-of-world Y count as air).
fn neighbour_block(chunk: &ChunkData, world: &World, si: usize, p: [usize; 3], n: [i32; 3]) -> u32 {
    let q = [
        p[0] as i32 + n[0],
        p[1] as i32 + n[1],
        p[2] as i32 + n[2],
    ];
    if q.iter().all(|&c| (0..16).contains(&c)) {
        return chunk.sections[si].block(q[0] as usize, q[1] as usize, q[2] as usize);
    }
    let wy = section_y(si) + q[1];
    if !(-64..320).contains(&wy) {
        return AIR;
    }
    let wx = chunk.x * 16 + q[0];
    let wz = chunk.z * 16 + q[2];
    world.block(wx, wy, wz).unwrap_or(AIR)
}

/// Quad corner positions in section-local block coords (may be 16.0 at a
/// positive-axis boundary — `quantize_coord(16)` is valid, see E51).
fn quad_points(face: Face, w: usize, u: usize, v: usize, width: usize, height: usize) -> [[f32; 3]; 4] {
    let axis = face.axis();
    let (ua, va) = plane_axes(axis);
    let sign = face.normal()[axis];
    let mut base = [0f32; 3];
    base[axis] = w as f32 + if sign > 0 { 1.0 } else { 0.0 };
    base[ua] = u as f32;
    base[va] = v as f32;
    let mut pts = [base; 4];
    pts[1][ua] += width as f32;
    pts[2][ua] += width as f32;
    pts[2][va] += height as f32;
    pts[3][va] += height as f32;
    pts
}

#[allow(clippy::too_many_arguments)]
fn emit_quad(
    mesh: &mut ChunkMesh,
    chunk: &ChunkData,
    si: usize,
    origin: [i32; 3],
    face: Face,
    cell: [usize; 3],
    w: usize,
    u: usize,
    v: usize,
    width: usize,
    height: usize,
    block: u32,
) {
    let pts = quad_points(face, w, u, v, width, height);
    let uvs = [(0.0f32, 0.0f32), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
    let sprite = pack_sprite(block, face.code());
    let light_tint = face_light(chunk, si, cell[0], cell[1], cell[2], face.code());
    let base = mesh.vertices.len() as u32;
    for i in 0..4 {
        let [x, y, z] = pts[i];
        mesh.vertices.push(BlockVertex {
            // WGSL: local = vec3(pos_xy.x, pos_z, pos_xy.y) * 24 - 4
            pos_xy: [quantize_coord(x), quantize_coord(z)],
            pos_z: quantize_coord(y),
            uv: pack_uv(uvs[i].0, uvs[i].1),
            sprite,
            light_tint,
            origin,
        });
    }
    let (ua, va) = plane_axes(face.axis());
    if flip_winding(face, ua, va) {
        mesh.indices.extend_from_slice(&[
            base, base + 2, base + 1, base, base + 3, base + 2,
        ]);
    } else {
        mesh.indices.extend_from_slice(&[
            base, base + 1, base + 2, base, base + 2, base + 3,
        ]);
    }
    mesh.face_codes.push(face.code());
}

/// Greedy-mesh a single decoded chunk. `world` supplies cross-chunk neighbours.
pub fn mesh_chunk(chunk: &ChunkData, world: &World) -> ChunkMesh {
    let mut mesh = ChunkMesh::default();
    for si in 0..SECTION_COUNT.min(chunk.sections.len()) {
        let origin = [chunk.x * 16, section_y(si), chunk.z * 16];
        for face in Face::ALL {
            let axis = face.axis();
            let (ua, va) = plane_axes(axis);
            let n = face.normal();
            for w in 0..16 {
                // Mask key = (block state, sky light, block light). Quads only
                // merge when all three match, so a light seam stays visible.
                let mut mask: Vec<Option<(u32, u8, u8)>> = vec![None; 16 * 16];
                for v in 0..16 {
                    for u in 0..16 {
                        let mut p = [0usize; 3];
                        p[axis] = w;
                        p[ua] = u;
                        p[va] = v;
                        let block = chunk.sections[si].block(p[0], p[1], p[2]);
                        if block == AIR {
                            continue;
                        }
                        if neighbour_block(chunk, world, si, p, n) != AIR {
                            continue;
                        }
                        let (sky, bl) = light_at(chunk, si, p[0], p[1], p[2]);
                        mask[v * 16 + u] = Some((block, sky, bl));
                    }
                }
                for v in 0..16 {
                    let mut u = 0usize;
                    while u < 16 {
                        let Some(key) = mask[v * 16 + u] else {
                            u += 1;
                            continue;
                        };
                        let mut width = 1usize;
                        while u + width < 16 && mask[v * 16 + u + width] == Some(key) {
                            width += 1;
                        }
                        let mut height = 1usize;
                        'grow: while v + height < 16 {
                            for du in 0..width {
                                if mask[(v + height) * 16 + u + du] != Some(key) {
                                    break 'grow;
                                }
                            }
                            height += 1;
                        }
                        let mut cell = [0usize; 3];
                        cell[axis] = w;
                        cell[ua] = u;
                        cell[va] = v;
                        emit_quad(
                            &mut mesh, chunk, si, origin, face, cell, w, u, v,
                            width, height, key.0,
                        );
                        for dv in 0..height {
                            for du in 0..width {
                                mask[(v + dv) * 16 + u + du] = None;
                            }
                        }
                        u += width;
                    }
                }
            }
        }
    }
    mesh
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 24-section all-air chunk with no light layers (so `light_at` falls
    /// back to sky=15 / block=0, as a fully exposed section would be).
    fn empty_chunk() -> ChunkData {
        ChunkData {
            x: 0,
            z: 0,
            sections: (0..SECTION_COUNT)
                .map(|_| SectionData { blocks: vec![AIR; 4096], biomes: vec![0; 64] })
                .collect(),
            heightmaps: Vec::new(),
            sky_light: Vec::new(),
            block_light: Vec::new(),
            sky_y_mask: 0,
            block_y_mask: 0,
            empty_sky_y_mask: (1u64 << 24) - 1,
            empty_block_y_mask: 0,
        }
    }

    fn world_with(chunk: ChunkData) -> World {
        let mut w = World::new();
        w.insert_chunk(chunk);
        w
    }

    fn set_block(chunk: &mut ChunkData, si: usize, x: usize, y: usize, z: usize, id: u32) {
        chunk.sections[si].blocks[((y << 4) | z) << 4 | x] = id;
    }

    /// Decode a vertex back to section-local coords the way WGSL does.
    fn decode_pos(v: &BlockVertex) -> [f32; 3] {
        [
            v.pos_xy[0] * 24.0 - 4.0,
            v.pos_z * 24.0 - 4.0,
            v.pos_xy[1] * 24.0 - 4.0,
        ]
    }

    #[test]
    fn all_air_chunk_meshes_to_zero_quads() {
        let chunk = empty_chunk();
        let world = world_with(chunk.clone());
        let mesh = mesh_chunk(&chunk, &world);
        assert!(mesh.is_empty());
        assert_eq!(mesh.vertices.len(), 0);
        assert_eq!(mesh.indices.len(), 0);
    }

    #[test]
    fn single_block_produces_six_greedy_quads() {
        let mut chunk = empty_chunk();
        set_block(&mut chunk, 4, 8, 8, 8, 1); // stone
        let world = world_with(chunk.clone());
        let mesh = mesh_chunk(&chunk, &world);
        assert_eq!(mesh.quad_count(), 6, "one isolated cube has 6 faces");
        assert_eq!(mesh.vertices.len(), 24);
        assert_eq!(mesh.indices.len(), 36);
        let mut codes = mesh.face_codes.clone();
        codes.sort();
        assert_eq!(codes, vec![1, 2, 3, 4, 5, 6]);
        // origin is the section's block origin (si=4 -> y=0).
        for v in &mesh.vertices {
            assert_eq!(v.origin, [0, 0, 0]);
            assert!(v.sprite >> SPRITE_BITS >= 1 && v.sprite >> SPRITE_BITS <= 6);
            assert_eq!(v.sprite & 8191, 1, "stone sprite");
        }
    }

    #[test]
    fn flat_plate_greedy_merges_top_face() {
        let mut chunk = empty_chunk();
        for x in 0..16 {
            for z in 0..16 {
                set_block(&mut chunk, 4, x, 0, z, 1);
            }
        }
        let world = world_with(chunk.clone());
        let mesh = mesh_chunk(&chunk, &world);
        // Without greedy merging the +Y face alone would be 256 quads.
        assert_eq!(mesh.quad_count(), 6, "top, bottom and 4 sides each merge to 1 quad");
        assert_eq!(mesh.vertices.len(), 24);
        assert_eq!(mesh.indices.len(), 36);
        // Exactly one +Y (code 4) quad, spanning the whole 16x16 section.
        let top: Vec<usize> = mesh.face_codes.iter().enumerate().filter(|(_, c)| **c == 4).map(|(i, _)| i).collect();
        assert_eq!(top.len(), 1);
        let q = top[0];
        let pts: Vec<[f32; 3]> = mesh.vertices[q * 4..q * 4 + 4].iter().map(decode_pos).collect();
        let xs: Vec<f32> = pts.iter().map(|p| p[0]).collect();
        let zs: Vec<f32> = pts.iter().map(|p| p[2]).collect();
        // f32 unorm quantization has ~1e-6 error, so compare with tolerance.
        let close = |a: f32, b: f32| (a - b).abs() < 1e-4;
        assert!(close(xs.iter().cloned().fold(f32::INFINITY, f32::min), 0.0));
        assert!(close(xs.iter().cloned().fold(f32::NEG_INFINITY, f32::max), 16.0));
        assert!(close(zs.iter().cloned().fold(f32::INFINITY, f32::min), 0.0));
        assert!(close(zs.iter().cloned().fold(f32::NEG_INFINITY, f32::max), 16.0));
        for p in &pts {
            assert!(close(p[1], 1.0), "top face sits at y=1");
        }
    }

    #[test]
    fn greedy_keeps_different_blocks_and_light_separate() {
        let mut chunk = empty_chunk();
        // Half the top layer stone, half grass: the +Y mask must split in two.
        for x in 0..16 {
            for z in 0..16 {
                set_block(&mut chunk, 4, x, 0, z, if x < 8 { 1 } else { 2 });
            }
        }
        let world = world_with(chunk.clone());
        let mesh = mesh_chunk(&chunk, &world);
        let top_quads = mesh.face_codes.iter().filter(|c| **c == 4).count();
        assert_eq!(top_quads, 2, "different block states cannot merge");
        // Both sprites are present on the top face.
        let mut sprites = std::collections::BTreeSet::new();
        for (i, c) in mesh.face_codes.iter().enumerate() {
            if *c == 4 {
                sprites.insert(mesh.vertices[i * 4].sprite & 8191);
            }
        }
        assert_eq!(sprites.len(), 2);
        assert!(sprites.contains(&1) && sprites.contains(&2));
    }

    #[test]
    fn quad_winding_points_outward() {
        let mut chunk = empty_chunk();
        set_block(&mut chunk, 4, 8, 8, 8, 1);
        let world = world_with(chunk.clone());
        let mesh = mesh_chunk(&chunk, &world);
        for (q, &code) in mesh.face_codes.iter().enumerate() {
            let face = Face::ALL[(code - 1) as usize];
            let a = decode_pos(&mesh.vertices[mesh.indices[q * 6] as usize]);
            let b = decode_pos(&mesh.vertices[mesh.indices[q * 6 + 1] as usize]);
            let c = decode_pos(&mesh.vertices[mesh.indices[q * 6 + 2] as usize]);
            let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
            let expected = face.normal();
            let d = n[0] * expected[0] as f32 + n[1] * expected[1] as f32 + n[2] * expected[2] as f32;
            assert!(d > 0.0, "quad for face code {code} is wound inwards (dot={d})");
        }
    }

    #[test]
    fn section_origin_tracks_absolute_y() {
        let mut chunk = empty_chunk();
        set_block(&mut chunk, 0, 0, 0, 0, 1);
        set_block(&mut chunk, 20, 0, 0, 0, 1);
        let world = world_with(chunk.clone());
        let mesh = mesh_chunk(&chunk, &world);
        let origins: std::collections::BTreeSet<i32> = mesh.vertices.iter().map(|v| v.origin[1]).collect();
        assert_eq!(origins, [-64, 256].into_iter().collect());
    }

    /// Real-data cross-check: mesh the 67717-byte chunk(0,0)/seed 42 wire that
    /// `work/test_client_26.py` records from the actual rust_server, with its
    /// 24 real sky-light layers (C3-3 wires the light layers into light_tint).
    /// Skipped when the file is absent (run the Python decoder first).
    #[test]
    fn real_server_chunk_wire_meshes() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("work")
            .join("chunk_wire.bin");
        if !path.is_file() {
            eprintln!("chunk_wire.bin missing; run work/test_client_26.py first");
            return;
        }
        let payload = std::fs::read(path).expect("read chunk_wire.bin");
        let chunk = crate::world::decode_level_chunk_with_light(&payload);
        let world = world_with(chunk.clone());
        let mesh = mesh_chunk(&chunk, &world);
        assert!(!mesh.is_empty(), "real chunk has terrain");
        assert!(mesh.quad_count() > 100, "expected substantial terrain, got {}", mesh.quad_count());
        assert_eq!(mesh.vertices.len(), mesh.quad_count() * 4);
        assert_eq!(mesh.indices.len(), mesh.quad_count() * 6);
        for v in &mesh.vertices {
            for q in [v.pos_xy[0], v.pos_xy[1], v.pos_z] {
                assert!((0.0..=1.0).contains(&q), "unorm out of range: {q}");
            }
            assert_eq!(v.origin[0] % 16, 0);
            assert_eq!(v.origin[2] % 16, 0);
            assert!((0.0..=1.0).contains(&v.light_tint[0]), "light tint out of range");
            assert!(v.sprite >> SPRITE_BITS >= 1 && v.sprite >> SPRITE_BITS <= 6);
        }
        eprintln!("real chunk mesh: {} quads, {} vertices", mesh.quad_count(), mesh.vertices.len());
    }
}
