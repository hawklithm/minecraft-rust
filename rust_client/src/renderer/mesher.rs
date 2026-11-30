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
//! `rust_client/src/world.rs` (section zero begins at the chunk's dimension Y).
//!
//! Bounded boundary (honest): every non-air block is treated as an opaque
//! full cube with one sprite per face — no glass/leaves/fluid transparency, no
//! block models, no AO, no per-corner smooth light, no cross-chunk meshing
//! (unloaded neighbours are simply treated as exposed). Greedy quads do not
//! repeat the sprite texture across their area.

use crate::renderer::atlas::pack_sprite;
use crate::renderer::faces;
use crate::renderer::lighter::{face_light, face_light_ao, face_light_full, light_at};
use crate::renderer::pipeline::{BlockVertex, SPRITE_BITS, pack_uv, quantize_coord};
use crate::world::{ChunkData, SectionData, World};

pub const AIR: u32 = 0;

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

/// 流体 state 区间（水 89..=104、岩浆 105..=120），来自
/// `work/mc-assets/fluids.bin`（`work/gen_state_sprites.py` 生成）。
///
/// E124：流体要单独走透明 pass，不能混在不透明网格里 —— 否则垂直向下看
/// 就是一层不透光的水面（E123 里"地面消失/发黑"的观感来源之一）。
static FLUID_RANGES: std::sync::OnceLock<Vec<(u32, u32)>> = std::sync::OnceLock::new();

fn fluid_ranges() -> &'static [(u32, u32)] {
    FLUID_RANGES.get_or_init(|| {
        let Some(dir) = crate::renderer::atlas::assets_dir() else {
            return Vec::new();
        };
        let Ok(bytes) = std::fs::read(dir.join("fluids.bin")) else {
            return Vec::new();
        };
        if bytes.len() < 4 {
            return Vec::new();
        }
        let n = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let off = 4 + i * 8;
            if off + 8 > bytes.len() {
                break;
            }
            let start = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
            let end = u32::from_le_bytes(bytes[off + 4..off + 8].try_into().unwrap());
            out.push((start, end));
        }
        out
    })
}

/// 该 block-state 是否流体（水/岩浆）。
pub fn is_fluid_state(state: u32) -> bool {
    fluid_ranges().iter().any(|&(s, e)| state >= s && state <= e)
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
    let wy = chunk.section_y(si) + q[1];
    if !(chunk.min_y()..chunk.max_y()).contains(&wy) {
        return AIR;
    }
    let wx = chunk.x * 16 + q[0];
    let wz = chunk.z * 16 + q[2];
    world.block(wx, wy, wz).unwrap_or(AIR)
}

/// `BlockBehaviour#getShadeBrightness` needs `isCollisionShapeFullBlock`.
/// A state is treated as a full collision block when it renders as a plain
/// cube (no `needs_boxes` boxes) and is not a fluid — the same predicate the
/// cullface pass uses, so AO and culling agree on what "solid" means.
fn is_full_block_at(chunk: &ChunkData, si: usize, x: usize, y: usize, z: usize) -> bool {
    let state = chunk.sections[si].block(x, y, z);
    state != AIR && !is_fluid_state(state) && !crate::renderer::shapes::needs_boxes(state)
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

/// 该 state 的某个面用哪个 tile：优先面表（E125 按面贴图），
/// 面表缺失或没有该面时回落到 E124 的"整块一个 tile"。
fn sprite_for_face(block: u32, face_code: u32) -> u16 {
    faces::face_sprite(block, face_code).unwrap_or_else(|| {
        // 回落：整块一个 tile（E124 行为）。
        pack_sprite(block, face_code) as u16 & ((1 << SPRITE_BITS) - 1) as u16
    })
}

/// 该面的群系染色倍率（E125）。不染色的面返回 `[1.0; 3]`。
///
/// 颜色来源链：`Biome.getGrassColor` → `GrassColor.get(temp,rain)` 查
/// `colormap/grass.png`（`work/gen_biome_tints.py` 预求值），再按
/// `ClientLevel.calculateBlockTint` 的 5×5 平均。
fn face_tint(
    chunk: &ChunkData,
    world: &World,
    si: usize,
    cell: [usize; 3],
    block: u32,
    face_code: u32,
) -> [f32; 3] {
    let kind = faces::face_tint_kind(block, face_code);
    if !kind.needs_biome_color() {
        return [1.0, 1.0, 1.0];
    }
    let wx = chunk.x * 16 + cell[0] as i32;
    let wy = chunk.section_y(si) + cell[1] as i32;
    let wz = chunk.z * 16 + cell[2] as i32;
    let c = faces::blended_biome_colors(world, wx, wy, wz);
    let rgb = c.color_for(kind);
    [
        rgb[0] as f32 / 255.0,
        rgb[1] as f32 / 255.0,
        rgb[2] as f32 / 255.0,
    ]
}

/// `BlockBehaviour#getShadeBrightness` for a section-local cell: a full
/// collision block occludes (0.2), anything else is open (1.0).
fn occludes(chunk: &ChunkData, si: usize, x: i32, y: i32, z: i32) -> bool {
    if !(0..16).contains(&x) || !(0..16).contains(&y) || !(0..16).contains(&z) {
        return false;
    }
    let state = chunk.sections[si].block(x as usize, y as usize, z as usize);
    state != AIR && !is_fluid_state(state)
        && !crate::renderer::shapes::needs_boxes(state)
}

/// The two in-plane axes of a face, as unit offsets from the outside cell.
fn face_plane_offsets(face: Face) -> ([i32; 3], [i32; 3]) {
    match face.axis() {
        0 => ([0, -1, 0], [0, 0, -1]), // -X / +X: plane YZ
        1 => ([-1, 0, 0], [0, 0, -1]), // -Y / +Y: plane XZ
        _ => ([-1, 0, 0], [0, -1, 0]), // -Z / +Z: plane XY
    }
}

/// 12-bit occlusion signature of one greedy cell's face: 3 bits per corner
/// (edge A, edge B, diagonal). Two cells may only merge when all 12 bits
/// match, otherwise one quad would have to carry two different AO gradients.
///
/// Bit layout for corner `c` (0..3): `c*3 + 0` = edge A, `+1` = edge B,
/// `+2` = diagonal.
fn greedy_ao_signature(chunk: &ChunkData, si: usize, cell: [usize; 3], face: Face) -> u16 {
    let n = face.normal();
    let base = [
        cell[0] as i32 + n[0],
        cell[1] as i32 + n[1],
        cell[2] as i32 + n[2],
    ];
    let (da, db) = face_plane_offsets(face);
    let at = |a: i32, b: i32| -> bool {
        occludes(
            chunk,
            si,
            base[0] + da[0] * a + db[0] * b,
            base[1] + da[1] * a + db[1] * b,
            base[2] + da[2] * a + db[2] * b,
        )
    };
    // Corners in quad order: (-1,-1) (1,-1) (1,1) (-1,1).
    let corners = [(-1, -1), (1, -1), (1, 1), (-1, 1)];
    let mut sig = 0u16;
    for (i, (a, b)) in corners.iter().enumerate() {
        if at(*a, 0) {
            sig |= 1 << (i * 3);
        }
        if at(0, *b) {
            sig |= 1 << (i * 3 + 1);
        }
        if at(*a, *b) {
            sig |= 1 << (i * 3 + 2);
        }
    }
    sig
}

/// Per-vertex brightness for a greedy quad, using vanilla's four-term average
/// with the diagonal fallback.
///
/// For each corner we average `(edgeA + edgeB + diagonal + centre)` where
/// `diagonal` falls back to `edgeA` when **both** edges are opaque — that is
/// what makes a doubly-occluded corner darker than a singly-occluded one.
///
/// `sig` is the shared 12-bit signature of the merged cells; `cell` is the
/// quad's origin cell (its light is the face light).
fn greedy_ao_tint(
    chunk: &ChunkData, si: usize, cell: [usize; 3], face: Face, sig: u16,
) -> [[f32; 4]; 4] {
    let face_lt = face_light(chunk, si, cell[0], cell[1], cell[2], face.code());
    let shade = crate::renderer::lighter::face_shade(face.code());
    let base = face_lt[0] / shade.max(1e-6);
    // `BlockBehaviour#getShadeBrightness`: full block 0.2, otherwise 1.0.
    const OCC: f32 = 0.2;
    const OPEN: f32 = 1.0;
    // The quad's own cell is the solid one, so the centre term is open.
    const CENTRE: f32 = OPEN;

    let mut out = [[0.0f32; 4]; 4];
    for v in 0..4 {
        let bits = (sig >> (v * 3)) & 0b111;
        let edge_a = if bits & 0b001 != 0 { OCC } else { OPEN };
        let edge_b = if bits & 0b010 != 0 { OCC } else { OPEN };
        // vanilla: `corner = (lightPermeableA || lightPermeableB) ? shade(diag)
        // : shade0`. In brightness terms: if either edge is open the diagonal
        // is sampled; otherwise the diagonal collapses to the first edge.
        let diag_bit = bits & 0b100 != 0;
        let diagonal = if edge_a == OPEN || edge_b == OPEN {
            if diag_bit { OCC } else { OPEN }
        } else {
            edge_a
        };
        let avg = (edge_a + edge_b + diagonal + CENTRE) * 0.25;
        let bright = (0.05 + 0.95 * base * avg) * shade;
        out[v] = [bright, bright, bright, 1.0];
    }
    out
}


#[allow(clippy::too_many_arguments)]
fn emit_quad(
    mesh: &mut ChunkMesh,
    chunk: &ChunkData,
    world: &World,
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
    ao_sig: u16,
) {
    let pts = quad_points(face, w, u, v, width, height);
    // FaceBakery.defaultFaceUV / FaceInfo / CuboidFace in the pinned 26.3
    // cube model. Geometry's plane axes are YZ, XZ, XY, so X faces need
    // both texture axes reassigned; every vertical face has V decreasing Y.
    let uvs = match face {
        Face::NegX => [(0.0, 1.0), (0.0, 0.0), (1.0, 0.0), (1.0, 1.0)],
        Face::PosX => [(1.0, 1.0), (1.0, 0.0), (0.0, 0.0), (0.0, 1.0)],
        Face::NegY => [(0.0, 1.0), (1.0, 1.0), (1.0, 0.0), (0.0, 0.0)],
        Face::PosY => [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)],
        Face::NegZ => [(1.0, 1.0), (0.0, 1.0), (0.0, 0.0), (1.0, 0.0)],
        Face::PosZ => [(0.0, 1.0), (1.0, 1.0), (1.0, 0.0), (0.0, 0.0)],
    };
    // E125：按面取贴图（草方块顶/侧/底不同图、原木顶面=年轮）。
    let sprite = (sprite_for_face(block, face.code()) as u32) | (face.code() << SPRITE_BITS);
    // E130: per-vertex AO for the greedy path (the signature says
    // which corners see an occluder, so the merged quad is uniform).
    let ao = greedy_ao_tint(chunk, si, cell, face, ao_sig);
    // E125：群系染色（grass/foliage/dry_foliage/water）乘到光照上。
    let tint = face_tint(chunk, world, si, cell, block, face.code());
    let mut ao = ao;
    for c in ao.iter_mut() {
        c[0] *= tint[0];
        c[1] *= tint[1];
        c[2] *= tint[2];
    }
    let base = mesh.vertices.len() as u32;
    for i in 0..4 {
        let [x, y, z] = pts[i];
        mesh.vertices.push(BlockVertex {
            // WGSL: local = vec3(pos_xy.x, pos_z, pos_xy.y) * 24 - 4
            pos_xy: [quantize_coord(x), quantize_coord(z)],
            pos_z: quantize_coord(y),
            uv: pack_uv(uvs[i].0, uvs[i].1),
            sprite,
            light_tint: ao[i],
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

/// E127：把 state 的**显式四边形**（含斜置 element）发射进网格。
///
/// BSH2 的 4 角已经由生成器按 `FaceBakery` 烘焙（element 3×3 旋转先行、
/// 模型级旋转后行），UV 是逐角绑定，绝不能再用 AABB + 矩形 UV 重算。
/// 光照/染色方向用 quad 自己的 `light_dir()`（`shade_direction_override`），
/// 绕序用**实际角法线**与 `dir` 的方向比较，而不是 plane_axes。
fn emit_shape_quads(
    mesh: &mut ChunkMesh,
    chunk: &ChunkData,
    world: &World,
    si: usize,
    origin: [i32; 3],
    cell: [usize; 3],
    state: u32,
) {
    let quads = crate::renderer::shapes::shape_quads(state, cell);
    if quads.is_empty() {
        return;
    }
    for q in quads {
        // E129: `ModelBlockRenderer.java:161-167` → `Block.shouldRenderFace`
        // (`Block.java:312-321`)。邻居的 `getFaceOcclusionShape` 是满块时
        // 该 cullface 面完全被遮住，vanilla 不发射。这里按最小可证判据：
        // 邻居是「走 greedy 整块路径的非空气非流体」方格 = 满块遮挡。
        // 多盒 / 流体 / 未加载邻块保守保留（与整块路径的 visible 逻辑一致）。
        if (1..=6).contains(&q.cull) && std::env::var("MC_NO_CULL").is_err() {
            let face = Face::ALL[(q.cull - 1) as usize];
            let nb = neighbour_block(chunk, world, si, cell, face.normal());
            // `Block.shouldRenderFace`: the neighbour's face occlusion shape
            // decides. A full cube always culls; otherwise we compare the
            // neighbour's occlusion rect against our own face rect
            // (`Shapes.joinIsNotEmpty(..., ONLY_FIRST)`).
            let neighbour_culls = if !crate::renderer::skip::blocks_face(nb) {
                // 空气 / 流体 / noOcclusion 满块（玻璃、冰…）：遮挡形状为空。
                false
            } else if !crate::renderer::shapes::needs_boxes(nb) {
                true // full cube: occluder == Shapes.block()
            } else {
                // Opposite direction: the neighbour's face pointing at us.
                // Codes are paired (1/2, 3/4, 5/6): flip the low bit.
                let opposite = (face.code() ^ 1) as u32;
                match (
                    crate::renderer::shapes::face_rect(nb, opposite),
                    crate::renderer::shapes::face_rect(state, q.cull as u32),
                ) {
                    (Some(occ), Some(ours)) => crate::renderer::shapes::covers(occ, ours),
                    _ => false,
                }
            };
            // E137: `Block.shouldRenderFace` 的第二条 —— `skipRendering`
            // （同种玻璃/栏杆族竖直面/细雪…）。
            if neighbour_culls
                || crate::renderer::skip::skip_rendering(state, nb, face.code() as u8)
            {
                continue;
            }
        }
        let dir_code = q.dir as u32;
        let light_code = q.light_dir();
        // 每个面按自己的方向重算光照/染色。E129：
        //   * 采样位置用**几何法线** `dir`（vanilla lightCoords 不看 shade 覆盖）；
        //   * 面亮度倍率用 `light_dir()`（`shade_direction_override` 优先，
        //     `BlockModelLighter.java:249-255`）；
        //   * `light_emission` 在面阴影之前对两个通道取 max
        //     （`LightCoordsUtil.lightCoordsWithEmission:63-69`）。
        // E129: per-vertex ambient occlusion
        // (`BlockModelLighter#prepareQuadAmbientOcclusion`). `is_full`
        // answers `isCollisionShapeFullBlock` for a section-local cell.
        let ao = face_light_ao(
            chunk, si, cell[0], cell[1], cell[2], dir_code, light_code, q.light,
            |ax, ay, az| is_full_block_at(chunk, si, ax, ay, az),
        );
        let tr = face_tint(chunk, world, si, cell, state, light_code);
        let mut ao = ao;
        for c in ao.iter_mut() {
            c[0] *= tr[0];
            c[1] *= tr[1];
            c[2] *= tr[2];
        }
        // per-corner UV 已经在 0..1（生成器按 0..16 纹理像素除以 16）。
        let sprite = (q.tile as u32) | (dir_code << SPRITE_BITS);
        let start = mesh.vertices.len() as u32;
        for (i, [x, y, z]) in q.corners.iter().enumerate() {
            mesh.vertices.push(BlockVertex {
                pos_xy: [quantize_coord(*x), quantize_coord(*z)],
                pos_z: quantize_coord(*y),
                uv: pack_uv(q.uvs[i][0], q.uvs[i][1]),
                sprite,
                light_tint: ao[i],
                origin,
            });
        }
        // 绕序：vanilla FaceInfo 的 4 角保证 (p1-p0)×(p2-p0) 朝面法线；
        // 但 closestDirection 可能只取到「最接近」的六向，斜置面仍需按
        // 实际法线与该方向比较，避免 Back cull 把整面剔掉。
        let a = [
            q.corners[1][0] - q.corners[0][0],
            q.corners[1][1] - q.corners[0][1],
            q.corners[1][2] - q.corners[0][2],
        ];
        let b = [
            q.corners[2][0] - q.corners[0][0],
            q.corners[2][1] - q.corners[0][1],
            q.corners[2][2] - q.corners[0][2],
        ];
        let normal = [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ];
        let face_enum = Face::ALL[(q.dir - 1) as usize];
        let n = face_enum.normal();
        let aligned = normal[0] * n[0] as f32 + normal[1] * n[1] as f32
            + normal[2] * n[2] as f32;
        if aligned < 0.0 {
            mesh.indices.extend_from_slice(&[
                start, start + 2, start + 1, start, start + 3, start + 2,
            ]);
        } else {
            mesh.indices.extend_from_slice(&[
                start, start + 1, start + 2, start, start + 2, start + 3,
            ]);
        }
        mesh.face_codes.push(dir_code);
    }
}

/// Greedy-mesh a single decoded chunk. `world` supplies cross-chunk neighbours.
pub fn mesh_chunk(chunk: &ChunkData, world: &World) -> ChunkMesh {
    mesh_chunk_filtered(chunk, world, false).0
}

/// 把区块网格拆成"不透明"和"流体"两份。
///
/// * 不透明面：非空气、非流体；相邻格是空气**或流体**时都要出（这样水下
///   海床才看得见）。
/// * 流体面：只在水/岩浆与其**空气**相邻时出（水-水之间不出面，水-固体之间
///   也不出，和 vanilla 的流体渲染一致）。
pub fn mesh_chunk_split(chunk: &ChunkData, world: &World) -> (ChunkMesh, ChunkMesh) {
    mesh_chunk_filtered(chunk, world, true)
}

fn mesh_chunk_filtered(chunk: &ChunkData, world: &World, split: bool) -> (ChunkMesh, ChunkMesh) {
    let mut opaque = ChunkMesh::default();
    let mut fluids = ChunkMesh::default();
    for si in 0..chunk.sections.len() {
        let origin = [chunk.x * 16, chunk.section_y(si), chunk.z * 16];
        // E126: 先把本 section 里需要"多盒形状"的方块单独发射（台阶/楼梯/栅栏…），
        // 整块 greedy 路径随后会跳过它们（否则同一个方块会被画两遍）。
        for y in 0..16usize {
            for z in 0..16usize {
                for x in 0..16usize {
                    let state = chunk.sections[si].block(x, y, z);
                    if state == AIR || !crate::renderer::shapes::needs_boxes(state) {
                        continue;
                    }
                    emit_shape_quads(
                        &mut opaque, chunk, world, si, origin, [x, y, z], state,
                    );
                }
            }
        }
        for face in Face::ALL {
            let axis = face.axis();
            let (ua, va) = plane_axes(axis);
            let n = face.normal();
            for w in 0..16 {
                // Mask key = (block state, sky light, block light). Quads only
                // merge when all three match, so a light seam stays visible.
                let mut mask: Vec<Option<(u32, u8, u8, u16)>> = vec![None; 16 * 16];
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
                        // E126：多盒形状已单独发射，整块路径必须跳过，
                        // 否则台阶/楼梯会被再画一个满块。
                        if crate::renderer::shapes::needs_boxes(block) {
                            continue;
                        }
                        let fluid = is_fluid_state(block);
                        let nb = neighbour_block(chunk, world, si, p, n);
                        // 不透明面：相邻是空气、流体或不遮挡的满块（玻璃/冰…）
                        // 都要出（`Block.shouldRenderFace` 先看邻居的
                        // `getFaceOcclusionShape`）。
                        // 流体面：只有相邻是空气才出（水-水、水-固体都不出）。
                        let visible = if fluid {
                            nb == AIR
                        } else {
                            nb == AIR || !crate::renderer::skip::blocks_face(nb)
                        };
                        // E137: `state.skipRendering(neighbor, dir)` —— 同种半透明
                        // 方块（玻璃/冰/黏液…）之间的内面不出。
                        if !visible
                            || crate::renderer::skip::skip_rendering(block, nb, face.code() as u8)
                        {
                            continue;
                        }
                        let (sky, bl) = light_at(chunk, si, p[0], p[1], p[2]);
                        let sig = greedy_ao_signature(chunk, si, p, face);
                        mask[v * 16 + u] = Some((block, sky, bl, sig));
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
                        // 拆分模式：流体进 fluids，其余进 opaque。
                        let dest = if split && is_fluid_state(key.0) {
                            &mut fluids
                        } else {
                            &mut opaque
                        };
                        emit_quad(
                            dest, chunk, world, si, origin, face, cell, w, u, v,
                            width, height, key.0, key.3,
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
    (opaque, fluids)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 24-section all-air chunk with no light layers (so `light_at` falls
    /// back to sky=15 / block=0, as a fully exposed section would be).
    fn empty_chunk_at(min_y: i32, section_count: usize) -> ChunkData {
        ChunkData {
            x: 0,
            z: 0,
            min_y,
            sections: (0..section_count)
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

    fn empty_chunk() -> ChunkData {
        empty_chunk_at(-64, 24)
    }

    fn world_with(chunk: ChunkData) -> World {
        let mut w = World::new();
        w.insert_chunk(chunk);
        w
    }

    fn set_block(chunk: &mut ChunkData, si: usize, x: usize, y: usize, z: usize, id: u32) {
        chunk.sections[si].blocks[((y << 4) | z) << 4 | x] = id;
    }

    /// E125: 把一个 section 的所有生物群系单元设成 `biome`。
    fn set_biome(chunk: &mut ChunkData, si: usize, biome: u32) {
        for cell in chunk.sections[si].biomes.iter_mut() {
            *cell = biome;
        }
    }

    /// E125 核心端到端断言：草方块的**顶面与侧面必须拿到不同的 sprite**，
    /// 而底面拿到的是泥土的 tile（三面三图）。
    #[test]
    fn mesher_emits_per_face_sprites_for_grass_block() {
        if !faces::face_table_available() {
            return;
        }
        let mut chunk = empty_chunk();
        set_block(&mut chunk, 4, 8, 8, 8, 9); // grass_block snowy=false
        let world = world_with(chunk.clone());
        let mesh = mesh_chunk(&chunk, &world);
        let mut by_face = std::collections::BTreeMap::new();
        for (q, &code) in mesh.face_codes.iter().enumerate() {
            by_face.insert(code, mesh.vertices[q * 4].sprite & 8191);
        }
        let top = by_face[&4];
        let side = by_face[&5];
        let bottom = by_face[&3];
        assert_ne!(top, side, "顶面与侧面必须不同 sprite");
        assert_ne!(top, bottom, "顶面与底面必须不同 sprite");
        assert_ne!(side, bottom, "侧面与底面必须不同 sprite");
        // 与面表/生成脚本的钉值一致（grass_block_top=9、side=11、dirt=8）。
        assert_eq!(top, 9, "草方块顶面 sprite");
        assert_eq!(side, 11, "草方块侧面 sprite");
        assert_eq!(bottom, 8, "草方块底面 sprite");
    }

    /// E126：台阶在网格里必须是**半块**（顶面在 y=0.5），而不是满块。
    /// 这条同时钉住"整块 greedy 路径必须跳过有多盒形状的 state"。
    #[test]
    fn mesher_emits_a_half_height_slab_instead_of_a_full_cube() {
        if !crate::renderer::shapes::shape_table_available() {
            return;
        }
        let mut chunk = empty_chunk();
        set_block(&mut chunk, 4, 8, 8, 8, 15180); // oak_slab（默认状态）
        let world = world_with(chunk.clone());
        let mesh = mesh_chunk(&chunk, &world);
        assert!(!mesh.is_empty(), "台阶必须产出几何");
        // 顶面（code 4）的四个顶点 y 必须都是 0.5（section 内 y=8 → 8.5）
        let mut top_seen = false;
        for (q, &code) in mesh.face_codes.iter().enumerate() {
            if code != 4 {
                continue;
            }
            top_seen = true;
            for i in 0..4 {
                let v = decode_pos(&mesh.vertices[q * 4 + i]);
                assert!(
                    (v[1] - 8.5).abs() < 1e-4,
                    "台阶顶面 y 必须是 8.5（半块），实际 {}",
                    v[1]
                );
            }
        }
        assert!(top_seen, "台阶必须有顶面");
        // 不能有满块才有的 16 高侧面：所有顶点的 y 都 ≤ 8.5
        for v in &mesh.vertices {
            let p = decode_pos(v);
            assert!(p[1] <= 8.5 + 1e-4, "台阶不该有超过半块高的顶点: {}", p[1]);
        }
    }

    /// E126：楼梯必须是**两块**（下半 + 上半后半），顶点 y 同时出现 8 与 16。
    #[test]
    fn mesher_emits_two_boxes_for_stairs() {
        if !crate::renderer::shapes::shape_table_available() {
            return;
        }
        let mut chunk = empty_chunk();
        set_block(&mut chunk, 4, 8, 8, 8, 5474); // oak_stairs（默认状态）
        let world = world_with(chunk.clone());
        let mesh = mesh_chunk(&chunk, &world);
        assert!(!mesh.is_empty());
        let mut ys: Vec<f32> = mesh.vertices.iter().map(|v| decode_pos(v)[1]).collect();
        ys.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let min = *ys.first().unwrap();
        let max = *ys.last().unwrap();
        // 方块在 section 内 y=8，盒子坐标是 0..16 的 1/16 单位：
        //   from y=0  → 8.0 ；to y=16 → 8 + 16/16 = 9.0
        assert!((min - 8.0).abs() < 1e-4, "楼梯底面在 y=8，实际 {min}");
        assert!((max - 9.0).abs() < 1e-4, "楼梯顶面在 y=9（满一格），实际 {max}");
        // 必须出现中间的 y=8.5（下半盒顶面，8 + 8/16）
        assert!(
            ys.iter().any(|y| (*y - 8.5).abs() < 1e-4),
            "楼梯下半盒的顶面必须在 y=8.5，实际 ys={ys:?}"
        );
    }

    /// E126：栅栏柱必须是 4×16×4（居中），而不是满块。
    #[test]
    fn mesher_emits_a_thin_fence_post() {
        if !crate::renderer::shapes::shape_table_available() {
            return;
        }
        let mut chunk = empty_chunk();
        set_block(&mut chunk, 4, 8, 8, 8, 8666); // oak_fence（默认状态）
        let world = world_with(chunk.clone());
        let mesh = mesh_chunk(&chunk, &world);
        assert!(!mesh.is_empty());
        // 所有顶点 x/z 必须落在 8+6/16 .. 8+10/16 之间（柱子在格内居中）
        for v in &mesh.vertices {
            let p = decode_pos(v);
            assert!(
                p[0] >= 8.375 - 1e-4 && p[0] <= 8.625 + 1e-4,
                "栅栏柱 x 越界: {}",
                p[0]
            );
            assert!(
                p[2] >= 8.375 - 1e-4 && p[2] <= 8.625 + 1e-4,
                "栅栏柱 z 越界: {}",
                p[2]
            );
        }
    }

    /// E127：45° cross（树苗）必须是斜置薄片，且 tile / UV 按生成器原样进入顶点。
    /// 这条钉住「BSH2 显式角 → 顶点」整条链，防止又回落到满块/错误贴图。
    #[test]
    fn mesher_emits_rotated_cross_quads_with_explicit_uv() {
        if !crate::renderer::shapes::shape_table_available() {
            return;
        }
        let mut chunk = empty_chunk();
        set_block(&mut chunk, 4, 8, 8, 8, 30); // oak_sapling
        let world = world_with(chunk.clone());
        let mesh = mesh_chunk(&chunk, &world);
        let quads = mesh.quad_count();
        assert!(quads >= 4, "cross 至少 4 个面，实际 {quads}");
        // 4 个角都不是轴对齐满块：x/z 应落在 0.05..0.95 的斜线上。
        let mut diagonal = false;
        for q in 0..quads {
            let v = &mesh.vertices[q * 4];
            let p = decode_pos(v);
            let (x, z) = (p[0] - 8.0, p[2] - 8.0);
            if (x - 0.95).abs() < 0.02 && (z - 0.05).abs() < 0.02 {
                diagonal = true;
            }
            assert!(v.sprite & 8191 == 29, "oak_sapling 必须用 tile 29，实际 {}",
                    v.sprite & 8191);
            // u 低 12 位、v 高 12 位；第一个角是 (0,0)
            assert_eq!(v.uv & 4095, 0, "u0 = 0");
            assert_eq!((v.uv >> 12) & 4095, 0, "v0 = 0");
        }
        assert!(diagonal, "必须有 45° 斜置角 (0.95, 0.05)");
    }

    /// E129：`cullface` 邻块剔除。台阶（5 个面带 cullface）悬空时
    /// 6 个面全发；下方与北侧各放一块石头后，down 与 north 两个面
    /// 必须被剔除（`Block.shouldRenderFace`：邻居满块遮挡）。
    #[test]
    fn cullface_drops_faces_whose_neighbour_is_a_full_block() {
        if !crate::renderer::shapes::shape_table_available() {
            return;
        }
        // 只统计台阶那一格的 quad（石头邻居自己也有 greedy 面，要排除）。
        // 判据：quad 的 4 个顶点都落在台阶格子 (8..9)^3 内（含 9.0 边界），
        // `decode_pos` 返回 section-local 坐标；`set_block` 第 1 参是 section。
        let slab_quads = |chunk: &ChunkData| -> usize {
            let world = world_with(chunk.clone());
            let mesh = mesh_chunk(chunk, &world);
            let mut n = 0;
            for q in mesh.vertices.chunks_exact(4) {
                let inside = q.iter().all(|v| {
                    let p = decode_pos(v);
                    p[0] >= 8.0 - 1e-3 && p[0] <= 9.0 + 1e-3
                        && p[1] >= 8.0 - 1e-3 && p[1] <= 9.0 + 1e-3
                        && p[2] >= 8.0 - 1e-3 && p[2] <= 9.0 + 1e-3
                });
                if inside {
                    n += 1;
                }
            }
            n
        };
        let mut lone = empty_chunk();
        set_block(&mut lone, 4, 8, 8, 8, 15180); // oak_slab
        assert_eq!(slab_quads(&lone), 6, "悬空台阶 6 个面");

        let mut surrounded = empty_chunk();
        set_block(&mut surrounded, 4, 8, 8, 8, 15180);
        set_block(&mut surrounded, 4, 8, 7, 8, 1);  // stone below (-Y)
        set_block(&mut surrounded, 4, 8, 8, 7, 1);  // stone north (-Z)
        assert_eq!(slab_quads(&surrounded), 4,
                   "down + north 被邻居挡住，应只剩 4 个面");
    }

    /// E137：`skipRendering` + `noOcclusion`。同种玻璃之间的内面互不渲染
    /// （两块同 state 会被 greedy 合并成 6 个面）；玻璃和冰是不同方块，
    /// 不合并、两个内面都画（12）——这正是
    /// `HalfTransparentBlock#skipRendering` 的 `is(this)` 语义。
    #[test]
    fn glass_culls_only_against_the_same_block() {
        if !crate::renderer::skip::table_available() {
            return;
        }
        let quads = |chunk: &ChunkData| {
            let world = world_with(chunk.clone());
            mesh_chunk(chunk, &world).quad_count()
        };
        let mut same = empty_chunk();
        set_block(&mut same, 4, 8, 8, 8, 661); // glass
        set_block(&mut same, 4, 9, 8, 8, 661);
        assert_eq!(quads(&same), 6, "same block: shared face culled + greedy merge");
        let mut diff = empty_chunk();
        set_block(&mut diff, 4, 8, 8, 8, 661); // glass
        set_block(&mut diff, 4, 9, 8, 8, 8597); // ice
        assert_eq!(quads(&diff), 12, "different translucent blocks keep both faces");
    }

    /// E129：`light_emission` 必须抬高顶点亮度（`open_eyeblossom` 35718，
    /// emission 15 → 亮度至少 15/15 的可见下限）。
    #[test]
    fn light_emission_raises_the_vertex_brightness() {
        if !crate::renderer::shapes::shape_table_available() {
            return;
        }
        let mut chunk = empty_chunk();
        set_block(&mut chunk, 4, 8, 8, 8, 35718); // open_eyeblossom (emission 15)
        let world = world_with(chunk.clone());
        let mesh = mesh_chunk(&chunk, &world);
        assert!(!mesh.is_empty(), "eyeblossom 必须有几何");
        // 所有顶点亮度都必须 ≥ 0.05 + 0.95*(15/15) * 最小面阴影(0.5)
        // = 0.5（down 面），即 emission 把暗面也抬到可见。
        for v in &mesh.vertices {
            assert!(v.light_tint[0] >= 0.5 - 1e-4,
                    "emission 15 的顶点亮度应 >= 0.5，实际 {}", v.light_tint[0]);
        }
    }

    /// E126：整块方块（石头）必须**仍然**走 greedy 路径 —— 6 个面、24 顶点，
    /// 不能因为多盒路径的接入而被重复发射。
    #[test]
    fn full_cubes_still_take_the_greedy_path_after_the_multi_box_hook() {
        let mut chunk = empty_chunk();
        set_block(&mut chunk, 4, 8, 8, 8, 1); // stone
        let world = world_with(chunk.clone());
        let mesh = mesh_chunk(&chunk, &world);
        assert_eq!(mesh.quad_count(), 6, "石头仍然只有 6 个面");
        assert_eq!(mesh.vertices.len(), 24);
        assert_eq!(mesh.indices.len(), 36);
    }

    /// E125: 原木的顶面（年轮）与侧面（树皮）在网格里必须是两个 sprite。
    #[test]
    fn mesher_emits_log_end_grain_on_the_top_face_only() {
        if !faces::face_table_available() {
            return;
        }
        let mut chunk = empty_chunk();
        set_block(&mut chunk, 4, 8, 8, 8, 140); // oak_log axis=y（默认状态）
        let world = world_with(chunk.clone());
        let mesh = mesh_chunk(&chunk, &world);
        let mut by_face = std::collections::BTreeMap::new();
        for (q, &code) in mesh.face_codes.iter().enumerate() {
            by_face.insert(code, mesh.vertices[q * 4].sprite & 8191);
        }
        assert_eq!(by_face[&4], 61, "顶面是年轮 oak_log_top");
        assert_eq!(by_face[&5], 62, "侧面是树皮 oak_log");
        assert_ne!(by_face[&4], by_face[&5]);
        assert_eq!(by_face[&3], 61, "底面也是年轮");
    }

    /// E125: 群系染色必须真的乘进 `light_tint` —— 同一个草方块顶面在
    /// 26.3 plains(id 41) 与 desert(id 15) 下的顶点颜色必须不同，且 desert 更偏黄
    /// （红>绿）。资产缺失时跳过。
    #[test]
    fn biome_tint_reaches_the_vertex_colour() {
        if !faces::face_table_available() || !faces::biome_tints_available() {
            return;
        }
        let top_tint = |biome: u32| -> [f32; 4] {
            let mut chunk = empty_chunk();
            set_block(&mut chunk, 4, 8, 8, 8, 9); // grass_block
            set_biome(&mut chunk, 4, biome);
            let world = world_with(chunk.clone());
            let mesh = mesh_chunk(&chunk, &world);
            let q = mesh
                .face_codes
                .iter()
                .position(|&c| c == 4)
                .expect("grass block has a top face");
            mesh.vertices[q * 4].light_tint
        };
        let plains = top_tint(41);
        let desert = top_tint(15);
        assert_ne!(plains, desert, "不同群系的草顶颜色必须不同（染色没生效）");
        // desert 草色 #BFB755：红分量 > 绿分量；plains #91BD59：绿 > 红。
        assert!(desert[0] > desert[1], "desert 草色应偏黄（R>G）: {desert:?}");
        assert!(plains[1] > plains[0], "plains 草色应偏绿（G>R）: {plains:?}");
        // 底面是泥土（不染色），两种群系下必须一致。
        let bottom_tint = |biome: u32| -> [f32; 4] {
            let mut chunk = empty_chunk();
            set_block(&mut chunk, 4, 8, 8, 8, 9);
            set_biome(&mut chunk, 4, biome);
            let world = world_with(chunk.clone());
            let mesh = mesh_chunk(&chunk, &world);
            let q = mesh.face_codes.iter().position(|&c| c == 3).expect("bottom face");
            mesh.vertices[q * 4].light_tint
        };
        assert_eq!(
            bottom_tint(41),
            bottom_tint(15),
            "泥土底面不该受群系染色影响"
        );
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
    fn cube_vertex_uvs_match_official_26_3_face_bakery_oracle() {
        // Produced by the official Java FaceBakery/FaceInfo/CuboidFace,
        // independently of this mesher. Match by position, not vertex order.
        let oracle: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/native_cube_face_uv_26_3.json")).unwrap();
        let mut chunk = empty_chunk();
        set_block(&mut chunk, 4, 8, 8, 8, 1);
        let world = world_with(chunk.clone());
        let mesh = mesh_chunk(&chunk, &world);
        assert_eq!(mesh.quad_count(), 6);
        let faces = oracle["faces_in_native_order"].as_array().unwrap();
        assert_eq!(faces.len(), 6);
        for (q, &code) in mesh.face_codes.iter().enumerate() {
            let name = match Face::ALL[(code - 1) as usize] {
                Face::NegX => "west", Face::PosX => "east",
                Face::NegY => "down", Face::PosY => "up",
                Face::NegZ => "north", Face::PosZ => "south",
            };
            let native = faces.iter().find(|f| f["direction"] == name).unwrap();
            for vertex in &mesh.vertices[q * 4..q * 4 + 4] {
                let position = decode_pos(vertex).map(|p| p - 8.0);
                let expected = native["vertices"].as_array().unwrap().iter().find(|v| {
                    v["position_unit_cube_xyz"].as_array().unwrap().iter()
                        .zip(position).all(|(a,b)| (a.as_f64().unwrap() as f32 - b).abs() < 1e-4)
                }).expect("every emitted corner exists in native cube");
                let uv = [(vertex.uv & 4095) as f64 / 4095.0,
                    ((vertex.uv >> 12) & 4095) as f64 / 4095.0];
                for axis in 0..2 {
                    assert!((uv[axis] - expected["uv_normalized"][axis].as_f64().unwrap()).abs() < 1e-6,
                        "native {name} corner {position:?}, UV axis {axis}");
                }
            }
        }
    }

    #[test]
    /// E124：水/岩浆必须认得出来（区间来自 `work/mc-assets/fluids.bin`）。
    /// 资产缺失时跳过（此时没有流体判定，全部按不透明走）。
    #[test]
    fn fluid_states_come_from_the_generated_table() {
        if fluid_ranges().is_empty() {
            return;
        }
        assert!(is_fluid_state(89), "water[level=0] = 89 必须是流体");
        assert!(is_fluid_state(104), "water 的最后一个 state 也是流体");
        assert!(is_fluid_state(105), "lava 起点");
        assert!(!is_fluid_state(1), "石头不是流体");
        assert!(!is_fluid_state(0), "空气不是流体");
    }

    /// E124：拆分后水面进 `fluids`，实心块进 `opaque`；且水面下的实心顶面
    /// 必须仍然生成（否则水下地形看不见）。
    #[test]
    fn split_puts_water_in_the_translucent_mesh_and_keeps_the_floor() {
        if fluid_ranges().is_empty() {
            return;
        }
        let mut chunk = empty_chunk();
        // y=0 一层石头（section 4 的底层），y=1..3 灌水。
        for x in 0..16 {
            for z in 0..16 {
                set_block(&mut chunk, 4, x, 0, z, 1);   // stone
                for y in 1..4 {
                    set_block(&mut chunk, 4, x, y, z, 89); // water
                }
            }
        }
        let world = world_with(chunk.clone());
        let (opaque, fluids) = mesh_chunk_split(&chunk, &world);
        assert!(opaque.quad_count() > 0, "石头必须还在不透明网格里");
        assert!(fluids.quad_count() > 0, "水面必须在流体网格里");
        // 水面：3 层水只有最上面那层顶面朝空气。
        let water_tops = fluids.face_codes.iter().filter(|c| **c == 4).count();
        assert_eq!(water_tops, 1, "水只有一层顶面（greedy 合并成 1 个 quad）");
        // 石头顶面朝水 → 必须画出来。
        let stone_tops = opaque.face_codes.iter().filter(|c| **c == 4).count();
        assert_eq!(stone_tops, 1, "水下石头的顶面必须仍然生成");
    }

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

    #[test]
    fn native_flat_mesh_uses_actual_section_origins_and_vertical_bounds() {
        let mut chunk = empty_chunk();
        set_block(&mut chunk, 0, 8, 3, 8, 9); // native flat grass at absolute Y=-61 (local y=3 of section 0)
        set_block(&mut chunk, 23, 8, 15, 8, 1);
        assert_eq!(chunk.section_y(0), -64);
        assert_eq!(chunk.section_y(3), -16);
        assert_eq!(chunk.section_y(23), 304);
        assert_eq!(chunk.section_index(-65), None);
        assert_eq!(chunk.section_index(320), None);
        assert_eq!(chunk.block_at(8, -61, 8), 9);
        assert_eq!(chunk.block_at(8, 319, 8), 1);
        assert_eq!(neighbour_block(&chunk, &World::new(), 0, [8, 0, 8], [0, -1, 0]), AIR);
        assert_eq!(neighbour_block(&chunk, &World::new(), 23, [8, 15, 8], [0, 1, 0]), AIR);

        let world = world_with(chunk.clone());
        let mesh = mesh_chunk(&chunk, &world);
        let origins: std::collections::BTreeSet<i32> =
            mesh.vertices.iter().map(|v| v.origin[1]).collect();
        assert_eq!(origins, [-64, 304].into_iter().collect());
        for (q, &code) in mesh.face_codes.iter().enumerate() {
            if code != 4 {
                continue;
            }
            let origin_y = mesh.vertices[q * 4].origin[1];
            let expected_local_y = if origin_y == -64 { 4.0 } else { 16.0 };
            for vertex in &mesh.vertices[q * 4..q * 4 + 4] {
                assert_eq!(vertex.origin[1], origin_y);
                assert!(
                    (decode_pos(vertex)[1] - expected_local_y).abs() < 1e-4,
                    "native flat top face local Y: {}",
                    decode_pos(vertex)[1]
                );
            }
        }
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

    #[test]
    fn ao_makes_a_floor_quad_shade_towards_its_occluder() {
        if !crate::renderer::shapes::shape_table_available() {
            return;
        }
        // Plain cubes take the greedy path (no per-vertex AO), so use an
        // explicit shape block. The stone sits on the slab's *west* side so
        // the slab's TOP quad has exactly one occluded corner pair.
        let mut chunk = empty_chunk();
        set_block(&mut chunk, 4, 8, 8, 8, 15180); // oak_slab
        set_block(&mut chunk, 4, 7, 9, 8, 1);     // stone beside the top face
        let world = world_with(chunk.clone());
        let mesh = mesh_chunk(&chunk, &world);

        // Collect every quad that belongs to the slab cell and has a
        // horizontal top (all four y equal to 8.5).
        let mut top_varied = false;
        let mut saw_top = false;
        for q in mesh.vertices.chunks_exact(4) {
            let ps: Vec<[f32; 3]> = q.iter().map(decode_pos).collect();
            let in_cell = ps.iter().all(|p| {
                p[0] >= 8.0 - 1e-3 && p[0] <= 9.0 + 1e-3
                    && p[2] >= 8.0 - 1e-3 && p[2] <= 9.0 + 1e-3
            });
            if !in_cell {
                continue;
            }
            let is_top = ps.iter().all(|p| (p[1] - 8.5).abs() < 1e-3);
            if !is_top {
                continue;
            }
            saw_top = true;
            let b0 = q[0].light_tint[0];
            if q.iter().any(|v| (v.light_tint[0] - b0).abs() > 1e-4) {
                top_varied = true;
                break;
            }
        }
        assert!(saw_top, "expected the slab's top quad");
        assert!(top_varied, "AO must vary across the top quad's four vertices");
    }


    /// E130: the greedy (plain cube) path must also carry per-vertex AO.
    /// A stone floor with one stone block on top darkens the floor quad's
    /// corner that touches the block.
    #[test]
    fn greedy_quads_get_per_vertex_ao() {
        let mut chunk = empty_chunk();
        // 3x3 stone floor at y = 8, plus one block on top at (8, 9, 8).
        for x in 7..=9 {
            for z in 7..=9 {
                set_block(&mut chunk, 4, x, 8, z, 1);
            }
        }
        set_block(&mut chunk, 4, 8, 9, 8, 1);
        let world = world_with(chunk.clone());
        let mesh = mesh_chunk(&chunk, &world);

        let mut saw_top = false;
        let mut varied = false;
        for q in mesh.vertices.chunks_exact(4) {
            let ps: Vec<[f32; 3]> = q.iter().map(decode_pos).collect();
            // Top faces of the floor live at y = 9.0.
            let is_top = ps.iter().all(|p| (p[1] - 9.0).abs() < 1e-3);
            if !is_top {
                continue;
            }
            saw_top = true;
            let b0 = q[0].light_tint[0];
            if q.iter().any(|v| (v.light_tint[0] - b0).abs() > 1e-4) {
                varied = true;
                break;
            }
        }
        assert!(saw_top, "expected floor top quads");
        assert!(varied, "greedy AO must vary across a quad's four vertices");
    }


    /// E131: a corner with **two** occluders must be darker than one with a
    /// single occluder. The E130 shortcut (`occluded ? 0.8 : 1.0`) could not
    /// express this.
    #[test]
    /// E131: a corner with **two** occluders must be darker than one with a
    /// single occluder. The E130 shortcut (`occluded ? 0.8 : 1.0`) could not
    /// express this.
    ///
    /// UP face of the cell (8, 8, 8): the outside cell is (8, 9, 8), and its
    /// two in-plane axes are -X and -Z, so corner 0 looks at (7, 9, 8) and
    /// (8, 9, 7), with the diagonal at (7, 9, 7).
    #[test]
    /// E131: a corner with **two** occluders must be darker than one with a
    /// single occluder. The E130 shortcut (`occluded ? 0.8 : 1.0`) could not
    /// express this.
    ///
    /// UP face of cell (8, 8, 8): outside cell (8, 9, 8), in-plane axes -X and
    /// -Z. The four corners' edge pairs are
    ///   0: (9,9,8) (8,9,9)   1: (7,9,8) (8,9,9)
    ///   2: (7,9,8) (8,9,7)   3: (9,9,8) (8,9,7)
    /// so corner 2 is the one that (7,9,8) + (8,9,7) both touch.
    #[test]
    fn two_occluders_darken_more_than_one() {
        let up = Face::PosY;
        const CORNER: usize = 2;
        let corner = |chunk: &ChunkData| -> f32 {
            let sig = greedy_ao_signature(chunk, 4, [8, 8, 8], up);
            greedy_ao_tint(chunk, 4, [8, 8, 8], up, sig)[CORNER][0]
        };

        let mut open = empty_chunk();
        set_block(&mut open, 4, 8, 8, 8, 1);
        let none = corner(&open);

        let mut one = empty_chunk();
        set_block(&mut one, 4, 8, 8, 8, 1);
        set_block(&mut one, 4, 7, 9, 8, 1);
        let single = corner(&one);

        let mut two = empty_chunk();
        set_block(&mut two, 4, 8, 8, 8, 1);
        set_block(&mut two, 4, 7, 9, 8, 1);
        set_block(&mut two, 4, 8, 9, 7, 1);
        let double = corner(&two);

        assert!(single < none - 1e-4,
                "one occluder ({single}) must be darker than none ({none})");
        assert!(double < single - 1e-4,
                "two occluders ({double}) must be darker than one ({single})");
    }


    /// E131: `Block.shouldRenderFace` also culls when the neighbour is **not**
    /// a full cube but its face occlusion rect covers ours
    /// (`Shapes.joinIsNotEmpty(..., ONLY_FIRST)`).
    #[test]
    fn a_covering_neighbour_rect_culls_the_face() {
        // `covers` is the ONLY_FIRST reduction: an occluder that fully covers
        // the face hides it; a partial one leaves it visible.
        let ours = [0.0f32, 0.0, 1.0, 1.0];
        assert!(crate::renderer::shapes::covers([0.0, 0.0, 1.0, 1.0], ours),
                "an equal rect covers");
        assert!(crate::renderer::shapes::covers([-0.1, -0.1, 1.1, 1.1], ours),
                "a larger rect covers");
        assert!(!crate::renderer::shapes::covers([0.0, 0.0, 1.0, 0.5], ours),
                "half height does not cover");
        assert!(!crate::renderer::shapes::covers([0.5, 0.5, 1.0, 1.0], ours),
                "a quadrant does not cover");
    }

    /// A slab's top face rect is the full 16x16 square; its bottom face rect is
    /// also full. A fence post's face rect is a thin strip, so it must not cull
    /// a full face.
    #[test]
    fn face_rect_reflects_the_shape_extent() {
        if !crate::renderer::shapes::shape_table_available() {
            return;
        }
        let slab = 15180u32; // oak_slab
        let top = crate::renderer::shapes::face_rect(slab, 4);
        assert!(top.is_some(), "slab must have a +Y face rect");
        let top = top.unwrap();
        assert!((top[2] - top[0] - 1.0).abs() < 1e-3
                    && (top[3] - top[1] - 1.0).abs() < 1e-3,
                "slab top covers the whole face: {top:?}");

        // A fence post has a narrow profile, so its side rect is thinner than
        // the full face and must not cover one.
        let post = crate::renderer::shapes::shape_of(4926).len(); // torch
        if post > 0 {
            if let Some(r) = crate::renderer::shapes::face_rect(4926, 2) {
                let full = [0.0f32, 0.0, 1.0, 1.0];
                assert!(!crate::renderer::shapes::covers(r, full),
                        "a torch post must not cover a full side face: {r:?}");
            }
        }
    }

}
