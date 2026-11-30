//! C3-4 integration renderer (E53): the first module that actually produces
//! pixels. C3-1 built the Vulkan RHI, C3-2 the pipeline + WGSL shaders,
//! C3-3 the CPU-side greedy mesh / lighting / atlas — none of them ever drew
//! anything. This module wires all three together and renders a decoded
//! `World` offscreen, then reads the colour attachment back into a PNG.
//!
//! Pipeline contract (do not re-invent, see `pipeline.rs`):
//!   * `BlockVertex` = 48 bytes, 6 locations;
//!   * camera is a UBO at group(0) binding(2), custom **96-byte** layout
//!     (`vec3<i32> camera_block` + 4 bytes padding, `vec4<f32> camera_pos`,
//!     `mat4x4<f32> view_proj`);
//!   * one descriptor set: 0 = SampledImage atlas, 1 = Sampler,
//!     2 = UniformBuffer camera.
//!
//! Design decision (bounded, honest): this is an **offscreen** renderer, not
//! a window/swapchain present loop. `VulkanContext::new` requires a winit
//! window + surface, and this project's acceptance is a deterministic PNG
//! produced in a headless run (`work/c3_render.png`). The offscreen colour
//! attachment uses the **same** `B8G8R8A8Unorm` + `D24UnormS8Uint` formats as
//! `rhi::create_render_pass`, so the exact same `BlockPipeline` is reused; the
//! only difference is `final_layout = TransferSrcOptimal` instead of
//! `PresentSrcKHR`, which is needed for `copy_image_to_buffer`. Present /
//! acquire-next-image / semaphores remain a C4 concern and are documented as
//! such in the ledger.
//!
//! Evidence: `work/FINDINGS_LEDGER.md` E50/E51/E52/E53; Pomme
//! `renderer/pipelines/chunk.rs` for the descriptor-set shape; pyronyx 0.5.0
//! native `vk` API (PascalCase flags, raw pointer struct fields).

use crate::renderer::atlas::{pack_sprite, Atlas, ATLAS_PX};
use crate::renderer::lighter::face_shade;
use crate::renderer::mesher::{mesh_chunk_split, ChunkMesh};
use crate::renderer::pipeline::{pack_uv, quantize_coord, BlockPipeline, BlockVertex};
use crate::world::{ChunkData, EntityTable, World};
use glam::{Mat4, Vec3, Vec4};
use pyronyx::vk;
use std::path::Path;

/// Default offscreen framebuffer size (also the pipeline viewport).
pub const DEFAULT_WIDTH: u32 = 1024;
pub const DEFAULT_HEIGHT: u32 = 768;
/// WGSL `Camera` uniform buffer: 16 (ivec3 + pad) + 16 (vec4) + 64 (mat4).
pub const CAMERA_UBO_BYTES: usize = 96;
/// Sky-ish clear colour, linear floats in the same order the swapchain stores
/// (B8G8R8A8Unorm means the byte order on readback is B,G,R,A).
pub const CLEAR_COLOR: [f32; 4] = [0.53, 0.71, 0.92, 1.0];
/// View distance in chunks, measured from the camera's chunk in X/Z.
/// The default camera sits ~4 chunks south of chunk (0,0) to look down at
/// the terrain, so 2 chunks would cull the only chunk the server sends.
pub const VIEW_DISTANCE_CHUNKS: i32 = 8;

/// A simple pinhole camera. `eye`/`target` are absolute block coordinates;
/// the shader computes `rel = world_pos - (camera_block + camera_pos)`.
#[derive(Debug, Clone)]
pub struct Camera {
    pub eye: [f32; 3],
    pub target: [f32; 3],
    pub fov_y_deg: f32,
    pub near: f32,
    pub far: f32,
}

impl Default for Camera {
    /// Look down at the surface of chunk (0,0): terrain around y≈64..80,
    /// from ~26 blocks south and ~50 blocks up (steep enough to show the
    /// grass/dirt/stone surface, close enough to fill the frame).
    fn default() -> Self {
        Camera {
            eye: [8.0, 120.0, -26.0],
            target: [8.0, 70.0, 8.0],
            fov_y_deg: 60.0,
            near: 0.1,
            far: 512.0,
        }
    }
}

/// What one offscreen frame produced (for the CLI and the acceptance test).
#[derive(Debug, Clone)]
pub struct RenderFrame {
    pub width: u32,
    pub height: u32,
    pub quads: usize,
    pub vertices: usize,
    pub indices: usize,
    /// Chunks that survived view-distance + frustum culling.
    pub chunks: usize,
    /// Pixels that differ from the clear colour (i.e. actual geometry).
    pub painted_pixels: usize,
    pub gpu_name: String,
}

// ── CPU-side camera math (pure, unit-tested without a GPU) ─────────────────

/// Vulkan clip-space perspective: depth 0..1 (not OpenGL's -1..1).
///
/// **E123 修正**：这里原来把 `m[1][1]` 写成 `-f`（"Vulkan NDC +Y 向下，所以
/// 翻一下"），并靠两处读回代码再把行翻回来 —— 结果是**屏幕上看到的帧缓冲是
/// 上下颠倒的**，只有 PNG 被翻正（当时用一次性开关抓过原始帧缓冲：
/// 天空在下、地形在上、HUD 文字倒着；该开关已随翻转一起去掉）。
///
/// 正确做法：投影保持 `+f`，让 world +Y 落到 NDC -Y；Vulkan 的正高度视口
/// 把 NDC -1 映射到图像的第 0 行（顶部），屏幕和读回就都是正的。
/// 代价是屏幕空间绕序反了，所以 `pipeline.rs` 的 `front_face` 同步改为
/// `Clockwise`（两面一起改才是等价变换，否则背面剔除会把整个世界剔掉）。
pub fn perspective_vk(fov_y: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
    let f = 1.0 / (fov_y * 0.5).tan();
    // glam's Mat4::from_cols_array takes column-major arrays.
    Mat4::from_cols_array(&[
        f / aspect,
        0.0,
        0.0,
        0.0, // column 0
        0.0,
        f,
        0.0,
        0.0, // column 1 (+Y up in the framebuffer)
        0.0,
        0.0,
        far / (near - far),
        -1.0, // column 2
        0.0,
        0.0,
        (far * near) / (near - far),
        0.0, // column 3
    ])
}

/// Rotation-only RH look-at (glam 0.34 moved `Mat4::look_at_rh` into the
/// feature-gated `glam::camera::rh` module, so the same basis math is written
/// out here). Rows are the (x, y, z) camera axes; the translation column is
/// zero because the vertex shader already subtracts the eye from every world
/// position (`rel = origin - camera_block - camera_pos + local`).
pub fn view_rotation(dir: Vec3) -> Mat4 {
    let z = -dir.normalize(); // RH camera looks down its own -Z
    // E123: `Y × z` degenerates when the camera looks straight up/down
    // (dir ∥ ±Y): the cross product collapses to the zero vector and
    // `normalize()` produced NaN — the whole view-projection went NaN, every
    // vertex clipped, and the screen showed nothing but the sky clear colour.
    // Fall back to the XZ residue of `z`, which still carries the yaw, so the
    // basis stays continuous as pitch crosses ±90°.
    let mut right = Vec3::Y.cross(z);
    if right.length_squared() < 1e-8 {
        right = Vec3::new(z.z, 0.0, -z.x);
    }
    if right.length_squared() < 1e-16 {
        right = Vec3::X;
    }
    let x = right.normalize();
    let y = z.cross(x);
    Mat4::from_cols_array(&[
        x.x, y.x, z.x, 0.0, // column 0
        x.y, y.y, z.y, 0.0, // column 1
        x.z, y.z, z.z, 0.0, // column 2
        0.0, 0.0, 0.0, 1.0, // column 3 (no translation)
    ])
}

/// The three pieces the WGSL `Camera` UBO needs.
pub fn camera_matrices(cam: &Camera, aspect: f32) -> ([i32; 3], [f32; 4], Mat4) {
    let eye = Vec3::from_array(cam.eye);
    let dir = (Vec3::from_array(cam.target) - eye).normalize();
    let view = view_rotation(dir);
    let proj = perspective_vk(cam.fov_y_deg.to_radians(), aspect, cam.near, cam.far);
    // Vanilla-style camera_block: the 16-block-aligned origin of the section
    // containing the eye. camera_pos is the eye's offset inside that section.
    let block = [
        (cam.eye[0] / 16.0).floor() as i32 * 16,
        (cam.eye[1] / 16.0).floor() as i32 * 16,
        (cam.eye[2] / 16.0).floor() as i32 * 16,
    ];
    let pos = [
        cam.eye[0] - block[0] as f32,
        cam.eye[1] - block[1] as f32,
        cam.eye[2] - block[2] as f32,
        cam.far,
    ];
    (block, pos, proj * view)
}

fn put_i32(buf: &mut [u8], off: usize, v: i32) {
    buf[off..off + 4].copy_from_slice(&v.to_ne_bytes());
}
fn put_f32(buf: &mut [u8], off: usize, v: f32) {
    buf[off..off + 4].copy_from_slice(&v.to_ne_bytes());
}

/// Serialize `Camera` into the exact 96 bytes the WGSL uniform block expects:
/// offset 0..12 ivec3, 12..16 padding, 16..32 vec4, 32..96 column-major mat4.
pub fn camera_ubo_bytes(cam: &Camera, aspect: f32) -> [u8; CAMERA_UBO_BYTES] {
    let (block, pos, vp) = camera_matrices(cam, aspect);
    let mut buf = [0u8; CAMERA_UBO_BYTES];
    for (i, v) in block.iter().enumerate() {
        put_i32(&mut buf, i * 4, *v);
    }
    // 12..16 stays zero: std140-style vec3 alignment padding.
    for (i, v) in pos.iter().enumerate() {
        put_f32(&mut buf, 16 + i * 4, *v);
    }
    for (i, v) in vp.to_cols_array().iter().enumerate() {
        put_f32(&mut buf, 32 + i * 4, *v);
    }
    buf
}

/// CPU frustum cull (conservative AABB-vs-six-planes, not an occlusion query).
///
/// Planes are extracted from the view-projection matrix in **relative** world
/// space (the shader subtracts the eye first): Vulkan clip tests are
/// `-w <= x <= w`, `-w <= y <= w`, `0 <= z <= w`, so the six planes are
/// `(row0+row3)`, `(row3-row0)`, `(row1+row3)`, `(row3-row1)`, `row2`,
/// `(row3-row2)`. For each plane we evaluate only the AABB's "positive
/// vertex" (the corner farthest along the plane normal): if even that corner
/// is behind the plane, the whole box is outside and can be culled.
///
/// A corner-by-corner clip-space test is NOT correct here — a chunk is 384
/// blocks tall, so the frustum can pass straight through its middle while all
/// eight corners are outside (this exact bug was caught by the unit test).
pub fn frustum_culls_chunk(vp: Mat4, eye: [f32; 3], chunk: &ChunkData) -> bool {
    let c = vp.to_cols_array();
    let row = |i: usize| Vec4::new(c[i], c[4 + i], c[8 + i], c[12 + i]);
    let (r0, r1, r2, r3) = (row(0), row(1), row(2), row(3));
    let planes = [r0 + r3, r3 - r0, r1 + r3, r3 - r1, r2, r3 - r2];
    let x0 = (chunk.x * 16) as f32 - eye[0];
    let x1 = x0 + 16.0;
    let y0 = chunk.min_y() as f32 - eye[1];
    let y1 = chunk.max_y() as f32 - eye[1];
    let z0 = (chunk.z * 16) as f32 - eye[2];
    let z1 = z0 + 16.0;
    for p in planes {
        let px = if p.x >= 0.0 { x1 } else { x0 };
        let py = if p.y >= 0.0 { y1 } else { y0 };
        let pz = if p.z >= 0.0 { z1 } else { z0 };
        if p.x * px + p.y * py + p.z * pz + p.w < 0.0 {
            return true;
        }
    }
    false
}

/// rust_server's `worldgen::light_data()` allocates 24 `DataLayer`s but does
/// NOT run a `LightEngine`, so every sky-light nibble on the wire is 0. A
/// faithful `lighter::face_light` then produces `0.05 * face_shade`, i.e. an
/// almost black world. Detect that exact case (bounded, no guessing).
pub fn daylight_fallback_needed(chunk: &ChunkData) -> bool {
    !chunk.sky_light.is_empty()
        && chunk
            .sky_light
            .iter()
            .all(|layer| layer.iter().all(|&b| b == 0))
}

/// Bounded C3-4 rendering fallback: replace the near-black tint with full
/// daylight modulated by the vanilla `CardinalLighting.DEFAULT` face shade.
/// This lives in the **integration** layer on purpose — E52's mesher/lighter
/// stay a faithful mirror of the wire data, and no chunk bytes change.
pub fn apply_daylight(mesh: &mut ChunkMesh) {
    for (q, &code) in mesh.face_codes.iter().enumerate() {
        let shade = face_shade(code);
        let tint = [shade, shade, shade, 1.0];
        for v in mesh
            .vertices
            .iter_mut()
            .skip(q * 4)
            .take(4)
        {
            v.light_tint = tint;
        }
    }
}

/// Mesh every loaded chunk within view distance and in front of the camera,
/// concatenating into a single vertex/index buffer pair.
/// E124：世界网格拆成两份 —— 不透明 + 流体（流体要在透明 pass 里画）。
pub struct WorldMeshes {
    pub opaque: ChunkMesh,
    pub fluids: ChunkMesh,
    pub chunks: usize,
}

pub fn collect_world_meshes(world: &World, cam: &Camera, aspect: f32) -> WorldMeshes {
    collect_world_meshes_for_target(world, cam, aspect, None).0
}

/// Clamp a user-selected render distance into the supported mesh range.
pub fn render_distance_chunks(setting: u8) -> i32 {
    (setting as i32).clamp(2, 32)
}

/// Existing chunk meshing plus one readiness bit for the Native camera section.
/// The bit is true only when that section belongs to a chunk which passed the
/// same visibility gates and completed the production mesher call.
pub fn collect_world_meshes_for_target(
    world: &World,
    cam: &Camera,
    aspect: f32,
    target: Option<crate::level_loading::SectionPos>,
) -> (WorldMeshes, bool) {
    collect_world_meshes_for_target_with_distance(world, cam, aspect, target, VIEW_DISTANCE_CHUNKS)
}

pub fn collect_world_meshes_for_target_with_distance(
    world: &World,
    cam: &Camera,
    aspect: f32,
    target: Option<crate::level_loading::SectionPos>,
    view_distance: i32,
) -> (WorldMeshes, bool) {
    let view_distance = view_distance.clamp(1, 32);
    let (_, _, vp) = camera_matrices(cam, aspect);
    let cam_cx = (cam.eye[0] / 16.0).floor() as i32;
    let cam_cz = (cam.eye[2] / 16.0).floor() as i32;
    let mut all = ChunkMesh::default();
    let mut fluids = ChunkMesh::default();
    let mut used = 0usize;
    let mut target_compiled = false;
    for chunk in world.chunks() {
        if (chunk.x - cam_cx).abs() > view_distance
            || (chunk.z - cam_cz).abs() > view_distance
        {
            continue;
        }
        if frustum_culls_chunk(vp, cam.eye, chunk) {
            continue;
        }
        let (mut m, mut f) = mesh_chunk_split(chunk, world);
        if let Some(target) = target {
            if chunk.x == target.x && chunk.z == target.z {
                target_compiled = target.y.checked_mul(16)
                    .and_then(|section_base_y| chunk.section_index(section_base_y))
                    .and_then(|index| chunk.sections.get(index))
                    .is_some();
            }
        }
        if daylight_fallback_needed(chunk) {
            apply_daylight(&mut m);
            apply_daylight(&mut f);
        }
        let base = all.vertices.len() as u32;
        all.vertices.extend_from_slice(&m.vertices);
        all.indices.extend(m.indices.iter().map(|i| i + base));
        all.face_codes.extend_from_slice(&m.face_codes);
        let fbase = fluids.vertices.len() as u32;
        fluids.vertices.extend_from_slice(&f.vertices);
        fluids.indices.extend(f.indices.iter().map(|i| i + fbase));
        fluids.face_codes.extend_from_slice(&f.face_codes);
        used += 1;
    }
    (WorldMeshes { opaque: all, fluids, chunks: used }, target_compiled)
}

pub fn collect_world_mesh(world: &World, cam: &Camera, aspect: f32) -> (ChunkMesh, usize) {
    let m = collect_world_meshes(world, cam, aspect);
    (m.opaque, m.chunks)
}

// ── C4-3 (E61): entity geometry on the same 48-byte BlockVertex contract ───

/// Append a double-sided quad in section-local coordinates. Entities are not
/// voxel-aligned (fractional positions), so winding is emitted twice to stay
/// visible under the block pipeline's back-face culling.
fn push_entity_quad(
    mesh: &mut ChunkMesh,
    corners: [[f32; 3]; 4],
    origin: [i32; 3],
    sprite: u32,
    tint: [f32; 4],
) {
    let base = mesh.vertices.len() as u32;
    let uvs = [(0.0f32, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
    for (i, c) in corners.iter().enumerate() {
        mesh.vertices.push(BlockVertex {
            pos_xy: [quantize_coord(c[0]), quantize_coord(c[2])],
            pos_z: quantize_coord(c[1]),
            uv: pack_uv(uvs[i].0, uvs[i].1),
            sprite,
            light_tint: tint,
            origin,
        });
    }
    mesh.indices.extend_from_slice(&[
        base, base + 1, base + 2, base, base + 2, base + 3,
        base, base + 2, base + 1, base, base + 3, base + 2,
    ]);
    mesh.face_codes.push(0);
}

/// Bounded visual proxy for a mob: a 0.6 × 1.8 × 0.6 box (vanilla zombie
/// dimensions 0.6 × 1.95, EntityTypes.java:349) tinted by entity-type id.
/// No entity model/skin/animation — the atlas sprite is a neutral block tile
/// multiplied by a per-category tint.
pub fn append_entity_geometry(mesh: &mut ChunkMesh, entities: &EntityTable) {
    for e in entities.entities.values() {
        let origin = [
            ((e.x.floor() as i32) >> 4) << 4,
            ((e.y.floor() as i32) >> 4) << 4,
            ((e.z.floor() as i32) >> 4) << 4,
        ];
        let x0 = (e.x - origin[0] as f64) as f32 - 0.3;
        let y0 = (e.y - origin[1] as f64) as f32;
        let z0 = (e.z - origin[2] as f64) as f32 - 0.3;
        let (x1, y1, z1) = (x0 + 0.6, y0 + 1.8, z0 + 0.6);
        let tint: [f32; 4] = match e.kind % 3 {
            0 => [1.0, 0.35, 0.35, 1.0], // hostile proxy
            1 => [0.35, 1.0, 0.45, 1.0], // passive proxy
            _ => [0.4, 0.7, 1.0, 1.0],   // aquatic proxy
        };
        let faces = [
            [[x1, y0, z0], [x1, y0, z1], [x1, y1, z1], [x1, y1, z0]], // +X
            [[x0, y0, z1], [x0, y0, z0], [x0, y1, z0], [x0, y1, z1]], // -X
            [[x0, y1, z0], [x1, y1, z0], [x1, y1, z1], [x0, y1, z1]], // +Y
            [[x0, y0, z1], [x1, y0, z1], [x1, y0, z0], [x0, y0, z0]], // -Y
            [[x0, y0, z1], [x0, y1, z1], [x1, y1, z1], [x1, y0, z1]], // +Z
            [[x1, y0, z0], [x1, y1, z0], [x0, y1, z0], [x0, y0, z0]], // -Z
        ];
        for (i, corners) in faces.iter().enumerate() {
            push_entity_quad(mesh, *corners, origin, pack_sprite(1, (i + 1) as u32), tint);
        }
    }
}

/// C4-3: the world mesh plus the live entity geometry, in one buffer pair so
/// the window's existing single draw call renders both.
/// E124：带实体的**拆分**收集（不透明 + 流体）。
pub fn collect_world_meshes_with_entities(
    world: &World,
    cam: &Camera,
    aspect: f32,
    entities: &EntityTable,
) -> WorldMeshes {
    let mut m = collect_world_meshes(world, cam, aspect);
    append_entity_geometry(&mut m.opaque, entities);
    m
}

/// Production collector for the live window. The optional result is passed
/// through to the level-load tracker only after GPU buffer uploads succeed.
pub fn collect_world_meshes_with_entities_for_target(
    world: &World,
    cam: &Camera,
    aspect: f32,
    entities: &EntityTable,
    target: Option<crate::level_loading::SectionPos>,
) -> (WorldMeshes, bool) {
    collect_world_meshes_with_entities_for_target_with_distance(
        world, cam, aspect, entities, target, VIEW_DISTANCE_CHUNKS,
    )
}

pub fn collect_world_meshes_with_entities_for_target_with_distance(
    world: &World,
    cam: &Camera,
    aspect: f32,
    entities: &EntityTable,
    target: Option<crate::level_loading::SectionPos>,
    view_distance: i32,
) -> (WorldMeshes, bool) {
    let (mut meshes, target_compiled) = collect_world_meshes_for_target_with_distance(
        world, cam, aspect, target, view_distance,
    );
    append_entity_geometry(&mut meshes.opaque, entities);
    (meshes, target_compiled)
}

pub fn collect_world_mesh_with_entities(
    world: &World,
    cam: &Camera,
    aspect: f32,
    entities: &EntityTable,
) -> (ChunkMesh, usize) {
    let (mut mesh, used) = collect_world_mesh(world, cam, aspect);
    append_entity_geometry(&mut mesh, entities);
    (mesh, used)
}

#[cfg(test)]
fn empty_chunk_at(min_y: i32) -> ChunkData {
    ChunkData {
        x: 0,
        z: 0,
        min_y,
        sections: (0..24).map(|_| crate::world::SectionData {
            blocks: vec![0; 4096],
            biomes: vec![0; 64],
        }).collect(),
        heightmaps: Vec::new(),
        sky_light: Vec::new(),
        block_light: Vec::new(),
        sky_y_mask: 0,
        block_y_mask: 0,
        empty_sky_y_mask: 0,
        empty_block_y_mask: 0,
    }
}

#[cfg(test)]
mod c4_3_tests {
    use super::*;
    use crate::world::ClientEntity;

    #[test]
    fn target_collection_reports_only_a_loaded_camera_section() {
        let mut world = World::new();
        world.insert_chunk(empty_chunk_at(-64));
        let cam = Camera { eye: [8.0, 80.0, -8.0], target: [8.0, 80.0, 8.0], ..Camera::default() };
        let target = crate::level_loading::SectionPos { x: 0, y: 5, z: 0 };
        let (_, compiled) = collect_world_meshes_for_target(&world, &cam, 1.0, Some(target));
        assert!(compiled, "target is the loaded section at the camera");
        let (_, missing) = collect_world_meshes_for_target(
            &world, &cam, 1.0, Some(crate::level_loading::SectionPos { x: 0, y: 20, z: 0 }),
        );
        assert!(!missing, "out-of-range target sections are not reported compiled");
    }

    #[test]
    fn native_flat_target_uses_chunk_section_coordinates() {
        let mut world = World::new();
        world.insert_chunk(empty_chunk_at(-64));
        let cam = Camera {
            eye: [8.0, 319.5, -8.0],
            target: [8.0, 319.5, 8.0],
            ..Camera::default()
        };
        let target = crate::level_loading::SectionPos { x: 0, y: 19, z: 0 };
        let (_, compiled) = collect_world_meshes_for_target(&world, &cam, 1.0, Some(target));
        assert!(compiled, "native flat section 19 covers Y=304..319");
        let (_, missing) = collect_world_meshes_for_target(
            &world,
            &cam,
            1.0,
            Some(crate::level_loading::SectionPos { x: 0, y: 20, z: 0 }),
        );
        assert!(!missing, "Y=320 is outside the native flat chunk");
    }

    #[test]
    fn one_entity_adds_six_double_sided_quads() {
        let mut mesh = ChunkMesh::default();
        let mut table = EntityTable::default();
        table.insert(ClientEntity { id: 2001, kind: 154, x: 8.5, y: 62.0, z: 9.25 });
        append_entity_geometry(&mut mesh, &table);
        assert_eq!(mesh.quad_count(), 6);
        assert_eq!(mesh.vertices.len(), 24);
        assert_eq!(mesh.indices.len(), 72);
        assert_eq!(mesh.vertices[0].origin, [0, 48, 0]);
        assert!(mesh.vertices.iter().all(|v| v.light_tint[3] == 1.0));
    }

    #[test]
    fn empty_entity_table_adds_nothing() {
        let mut mesh = ChunkMesh::default();
        append_entity_geometry(&mut mesh, &EntityTable::default());
        assert!(mesh.is_empty());
    }

    #[test]
    fn with_entities_is_a_superset_of_the_world_mesh() {
        let world = World::new();
        let cam = Camera {
            eye: [8.0, 80.0, 8.0], target: [8.0, 62.0, 9.0],
            fov_y_deg: 70.0, near: 0.1, far: 512.0,
        };
        let (plain, _) = collect_world_mesh(&world, &cam, 1.0);
        let mut table = EntityTable::default();
        table.insert(ClientEntity { id: 1, kind: 1, x: 8.0, y: 62.0, z: 9.0 });
        let (both, _) = collect_world_mesh_with_entities(&world, &cam, 1.0, &table);
        assert_eq!(both.vertices.len(), plain.vertices.len() + 24);
        assert_eq!(both.indices.len(), plain.indices.len() + 72);
    }
}

// ── Vulkan resource helpers (pyronyx 0.5.0 native API) ─────────────────────

pub(crate) fn vk_res<T>(r: Result<T, vk::Error>, what: &str) -> Result<T, String> {
    r.map_err(|e| format!("{what}: {e:?}"))
}

pub(crate) fn find_memory_type(
    physical: &vk::PhysicalDevice,
    type_bits: u32,
    wanted: vk::MemoryPropertyFlags,
) -> Result<u32, String> {
    let props = physical.get_memory_properties();
    for (i, mt) in props.memory_types.iter().enumerate() {
        if (type_bits & (1 << i)) != 0 && mt.property_flags.contains(wanted) {
            return Ok(i as u32);
        }
    }
    Err(format!("no memory type with {wanted:?} (bits {type_bits:#x})"))
}

pub(crate) fn make_buffer(
    device: &vk::Device,
    physical: &vk::PhysicalDevice,
    size: u64,
    usage: vk::BufferUsageFlags,
    props: vk::MemoryPropertyFlags,
) -> Result<(vk::Buffer, vk::DeviceMemory), String> {
    let ci = vk::BufferCreateInfo {
        size,
        usage,
        sharing_mode: vk::SharingMode::Exclusive,
        ..Default::default()
    };
    let buffer = vk_res(device.create_buffer(&ci, None), "create_buffer")?;
    let req = device.get_buffer_memory_requirements(buffer);
    let ai = vk::MemoryAllocateInfo {
        allocation_size: req.size,
        memory_type_index: find_memory_type(physical, req.memory_type_bits, props)?,
        ..Default::default()
    };
    let memory = vk_res(device.allocate_memory(&ai, None), "allocate_memory(buffer)")?;
    vk_res(device.bind_buffer_memory(buffer, memory, 0), "bind_buffer_memory")?;
    Ok((buffer, memory))
}

pub(crate) fn make_image(
    device: &vk::Device,
    physical: &vk::PhysicalDevice,
    width: u32,
    height: u32,
    format: vk::Format,
    usage: vk::ImageUsageFlags,
) -> Result<(vk::Image, vk::DeviceMemory), String> {
    make_image_layers(device, physical, width, height, 1, format, usage)
}

pub(crate) fn make_image_layers(
    device: &vk::Device, physical: &vk::PhysicalDevice, width: u32, height: u32,
    layers: u32, format: vk::Format, usage: vk::ImageUsageFlags,
) -> Result<(vk::Image, vk::DeviceMemory), String> {
    if width == 0 || height == 0 || layers == 0 { return Err("empty image extent".into()); }
    let ci = vk::ImageCreateInfo {
        image_type: vk::ImageType::Type2D,
        format,
        extent: vk::Extent3D {
            width,
            height,
            depth: 1,
        },
        mip_levels: 1,
        array_layers: layers,
        samples: vk::SampleCountFlags::Type1,
        tiling: vk::ImageTiling::Optimal,
        usage,
        sharing_mode: vk::SharingMode::Exclusive,
        initial_layout: vk::ImageLayout::Undefined,
        ..Default::default()
    };
    let image = vk_res(device.create_image(&ci, None), "create_image")?;
    let req = device.get_image_memory_requirements(image);
    let memory_type_index = match find_memory_type(physical, req.memory_type_bits, vk::MemoryPropertyFlags::DeviceLocal) {
        Ok(index) => index,
        Err(error) => { unsafe { device.destroy_image(image, None); } return Err(error); }
    };
    let ai = vk::MemoryAllocateInfo {
        allocation_size: req.size,
        memory_type_index,
        ..Default::default()
    };
    let memory = match vk_res(device.allocate_memory(&ai, None), "allocate_memory(image)") {
        Ok(memory) => memory,
        Err(error) => { unsafe { device.destroy_image(image, None); } return Err(error); }
    };
    if let Err(error) = vk_res(device.bind_image_memory(image, memory, 0), "bind_image_memory") {
        unsafe { device.destroy_image(image, None); device.free_memory(memory, None); }
        return Err(error);
    }
    Ok((image, memory))
}

pub(crate) fn make_image_view(
    device: &vk::Device,
    image: vk::Image,
    format: vk::Format,
    aspect: vk::ImageAspectFlags,
) -> Result<vk::ImageView, String> {
    make_image_view_typed(device, image, format, aspect, 1, vk::ImageViewType::Type2D)
}

pub(crate) fn make_image_view_array(device: &vk::Device, image: vk::Image,
    format: vk::Format, aspect: vk::ImageAspectFlags, layers: u32) -> Result<vk::ImageView, String> {
    make_image_view_typed(device, image, format, aspect, layers, vk::ImageViewType::Type2DArray)
}

fn make_image_view_typed(device: &vk::Device, image: vk::Image,
    format: vk::Format, aspect: vk::ImageAspectFlags, layers: u32,
    view_type: vk::ImageViewType) -> Result<vk::ImageView, String> {
    let ci = vk::ImageViewCreateInfo {
        image,
        view_type,
        format,
        components: vk::ComponentMapping {
            r: vk::ComponentSwizzle::R,
            g: vk::ComponentSwizzle::G,
            b: vk::ComponentSwizzle::B,
            a: vk::ComponentSwizzle::A,
        },
        subresource_range: vk::ImageSubresourceRange {
            aspect_mask: aspect,
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: layers,
        },
        ..Default::default()
    };
    vk_res(device.create_image_view(&ci, None), "create_image_view")
}

pub(crate) fn upload_host(device: &vk::Device, memory: vk::DeviceMemory, data: &[u8]) -> Result<(), String> {
    let ptr = vk_res(
        device.map_memory(memory, 0, data.len() as u64, vk::MemoryMapFlags::empty()),
        "map_memory",
    )?;
    unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), ptr.cast::<u8>(), data.len()) };
    device.unmap_memory(memory);
    Ok(())
}

/// Offscreen render pass: identical attachment formats/sample count to
/// `rhi::create_render_pass` (so the C3-2 pipeline stays compatible), but the
/// colour attachment ends in `TransferSrcOptimal` for readback instead of
/// `PresentSrcKHR`.
fn create_offscreen_render_pass(device: &vk::Device) -> Result<vk::RenderPass, String> {
    let color = vk::AttachmentDescription {
        format: vk::Format::B8G8R8A8Unorm,
        samples: vk::SampleCountFlags::Type1,
        load_op: vk::AttachmentLoadOp::Clear,
        store_op: vk::AttachmentStoreOp::Store,
        initial_layout: vk::ImageLayout::Undefined,
        final_layout: vk::ImageLayout::TransferSrcOptimal,
        ..Default::default()
    };
    let depth = vk::AttachmentDescription {
        format: vk::Format::D24UnormS8Uint,
        samples: vk::SampleCountFlags::Type1,
        load_op: vk::AttachmentLoadOp::Clear,
        store_op: vk::AttachmentStoreOp::DontCare,
        initial_layout: vk::ImageLayout::Undefined,
        final_layout: vk::ImageLayout::DepthStencilAttachmentOptimal,
        ..Default::default()
    };
    let attachments = [color, depth];
    let color_ref = vk::AttachmentReference {
        attachment: 0,
        layout: vk::ImageLayout::ColorAttachmentOptimal,
    };
    let depth_ref = vk::AttachmentReference {
        attachment: 1,
        layout: vk::ImageLayout::DepthStencilAttachmentOptimal,
    };
    let subpass = vk::SubpassDescription {
        pipeline_bind_point: vk::PipelineBindPoint::Graphics,
        color_attachment_count: 1,
        color_attachments: &color_ref,
        depth_stencil_attachment: &depth_ref,
        ..Default::default()
    };
    let subpasses = [subpass];
    let ci = vk::RenderPassCreateInfo {
        attachment_count: attachments.len() as u32,
        attachments: attachments.as_ptr(),
        subpass_count: subpasses.len() as u32,
        subpasses: subpasses.as_ptr(),
        ..Default::default()
    };
    vk_res(
        unsafe { device.create_render_pass(&ci, None) },
        "create_render_pass",
    )
}

fn image_barrier(
    image: vk::Image,
    old: vk::ImageLayout,
    new: vk::ImageLayout,
    src_access: vk::AccessFlags,
    dst_access: vk::AccessFlags,
) -> vk::ImageMemoryBarrier<'static> {
    vk::ImageMemoryBarrier {
        src_access_mask: src_access,
        dst_access_mask: dst_access,
        old_layout: old,
        new_layout: new,
        src_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
        dst_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
        image,
        subresource_range: vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::Color,
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: 1,
        },
        ..Default::default()
    }
}

fn buffer_image_copy(width: u32, height: u32) -> vk::BufferImageCopy {
    vk::BufferImageCopy {
        buffer_offset: 0,
        buffer_row_length: 0,
        buffer_image_height: 0,
        image_subresource: vk::ImageSubresourceLayers {
            aspect_mask: vk::ImageAspectFlags::Color,
            mip_level: 0,
            base_array_layer: 0,
            layer_count: 1,
        },
        image_offset: vk::Offset3D { x: 0, y: 0, z: 0 },
        image_extent: vk::Extent3D {
            width,
            height,
            depth: 1,
        },
        ..Default::default()
    }
}

// ── The renderer ───────────────────────────────────────────────────────────

/// Render arbitrary `BlockVertex` geometry offscreen and return an RGBA8
/// image plus statistics. This is the shared core of `render_world_rgba` and
/// of the "one quad before the whole world" acceptance test.
pub fn render_rgba(
    vertices: &[BlockVertex],
    indices: &[u32],
    width: u32,
    height: u32,
    cam: &Camera,
) -> Result<(RenderFrame, Vec<u8>), String> {
    render_rgba_with_fluids(vertices, indices, None, width, height, cam)
}

/// E124：离屏渲染 + 流体透明 pass。`fluids` 为 `None` 时与旧行为一致。
pub fn render_rgba_with_fluids(
    vertices: &[BlockVertex],
    indices: &[u32],
    fluids: Option<(&[BlockVertex], &[u32])>,
    width: u32,
    height: u32,
    cam: &Camera,
) -> Result<(RenderFrame, Vec<u8>), String> {
    let mut frame = RenderFrame {
        width,
        height,
        quads: indices.len() / 6,
        vertices: vertices.len(),
        indices: indices.len(),
        chunks: 0,
        painted_pixels: 0,
        gpu_name: String::new(),
    };
    let clear_rgba = {
        let mut v = Vec::with_capacity((width as usize) * (height as usize) * 4);
        let c = [
            (CLEAR_COLOR[0] * 255.0) as u8,
            (CLEAR_COLOR[1] * 255.0) as u8,
            (CLEAR_COLOR[2] * 255.0) as u8,
            255,
        ];
        for _ in 0..(width as usize) * (height as usize) {
            v.extend_from_slice(&c);
        }
        v
    };
    if vertices.is_empty() || indices.is_empty() {
        return Ok((frame, clear_rgba));
    }

    // ── instance / device (no surface: offscreen) ──
    let app_info = vk::ApplicationInfo {
        application_name: b"rust_client_c3_4\0".as_ptr().cast(),
        engine_name: b"rust_client engine\0".as_ptr().cast(),
        api_version: vk::API_VERSION_1_2,
        ..Default::default()
    };
    let instance = vk_res(
        unsafe {
            vk::Instance::create(
                &vk::InstanceCreateInfo {
                    application_info: &app_info,
                    ..Default::default()
                },
                None,
            )
        },
        "Instance::create",
    )?;
    let devices = vk_res(
        unsafe { instance.enumerate_physical_devices() },
        "enumerate_physical_devices",
    )?;
    let physical = devices
        .iter()
        .find(|d| {
            d.get_queue_family_properties()
                .iter()
                .any(|f| f.queue_flags.contains(vk::QueueFlags::Graphics))
        })
        .ok_or_else(|| "no graphics-capable physical device".to_string())?;
    let family = physical
        .get_queue_family_properties()
        .iter()
        .position(|f| f.queue_flags.contains(vk::QueueFlags::Graphics))
        .ok_or_else(|| "no graphics queue family".to_string())? as u32;
    frame.gpu_name = {
        let props = physical.get_properties();
        unsafe { std::ffi::CStr::from_ptr(props.device_name.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    };
    let priority = 1.0f32;
    let qi = vk::DeviceQueueCreateInfo {
        queue_family_index: family,
        queue_count: 1,
        queue_priorities: &priority,
        ..Default::default()
    };
    let di = vk::DeviceCreateInfo {
        queue_create_info_count: 1,
        queue_create_infos: &qi,
        enabled_features: &vk::PhysicalDeviceFeatures::default(),
        ..Default::default()
    };
    let device = vk_res(
        unsafe { physical.create_device(&di, None, &instance) },
        "create_device",
    )?;
    let queue = unsafe { device.get_device_queue(family, 0) };
    let pool = vk_res(
        device.create_command_pool(
            &vk::CommandPoolCreateInfo {
                flags: vk::CommandPoolCreateFlags::ResetCommandBuffer,
                queue_family_index: family,
                ..Default::default()
            },
            None,
        ),
        "create_command_pool",
    )?;

    // ── images ──
    let (color_image, color_mem) = make_image(
        &device,
        physical,
        width,
        height,
        vk::Format::B8G8R8A8Unorm,
        vk::ImageUsageFlags::ColorAttachment | vk::ImageUsageFlags::TransferSrc,
    )?;
    let (depth_image, depth_mem) = make_image(
        &device,
        physical,
        width,
        height,
        vk::Format::D24UnormS8Uint,
        vk::ImageUsageFlags::DepthStencilAttachment,
    )?;
    let color_view = make_image_view(
        &device,
        color_image,
        vk::Format::B8G8R8A8Unorm,
        vk::ImageAspectFlags::Color,
    )?;
    let depth_view = make_image_view(
        &device,
        depth_image,
        vk::Format::D24UnormS8Uint,
        vk::ImageAspectFlags::Depth | vk::ImageAspectFlags::Stencil,
    )?;

    // ── procedural atlas → device-local sampled image ──
    let atlas = Atlas::generate();
    let (atlas_image, atlas_mem) = make_image(
        &device,
        physical,
        ATLAS_PX,
        ATLAS_PX,
        vk::Format::R8G8B8A8Unorm,
        vk::ImageUsageFlags::TransferDst | vk::ImageUsageFlags::Sampled,
    )?;
    let atlas_view = make_image_view(
        &device,
        atlas_image,
        vk::Format::R8G8B8A8Unorm,
        vk::ImageAspectFlags::Color,
    )?;
    let host = vk::MemoryPropertyFlags::HostVisible | vk::MemoryPropertyFlags::HostCoherent;
    let (staging, staging_mem) = make_buffer(
        &device,
        physical,
        atlas.rgba.len() as u64,
        vk::BufferUsageFlags::TransferSrc,
        host,
    )?;
    upload_host(&device, staging_mem, &atlas.rgba)?;

    // ── geometry / camera / readback buffers ──
    let vertex_bytes = unsafe {
        std::slice::from_raw_parts(
            vertices.as_ptr().cast::<u8>(),
            vertices.len() * std::mem::size_of::<BlockVertex>(),
        )
    };
    let (vbo, vbo_mem) = make_buffer(
        &device,
        physical,
        vertex_bytes.len() as u64,
        vk::BufferUsageFlags::VertexBuffer,
        host,
    )?;
    upload_host(&device, vbo_mem, vertex_bytes)?;
    let index_bytes = unsafe {
        std::slice::from_raw_parts(
            indices.as_ptr().cast::<u8>(),
            indices.len() * std::mem::size_of::<u32>(),
        )
    };
    let (ibo, ibo_mem) = make_buffer(
        &device,
        physical,
        index_bytes.len() as u64,
        vk::BufferUsageFlags::IndexBuffer,
        host,
    )?;
    upload_host(&device, ibo_mem, index_bytes)?;

    let ubo_data = camera_ubo_bytes(cam, width as f32 / height as f32);
    let (ubo, ubo_mem) = make_buffer(
        &device,
        physical,
        CAMERA_UBO_BYTES as u64,
        vk::BufferUsageFlags::UniformBuffer,
        host,
    )?;
    upload_host(&device, ubo_mem, &ubo_data)?;
    let readback_size = (width as u64) * (height as u64) * 4;
    let (readback, readback_mem) = make_buffer(
        &device,
        physical,
        readback_size,
        vk::BufferUsageFlags::TransferDst,
        host,
    )?;

    // ── framebuffer + pipeline (offscreen render pass) ──
    let render_pass = create_offscreen_render_pass(&device)?;
    let fb_views = [color_view, depth_view];
    let framebuffer = vk_res(
        device.create_framebuffer(
            &vk::FramebufferCreateInfo {
                render_pass,
                attachment_count: fb_views.len() as u32,
                attachments: fb_views.as_ptr(),
                width,
                height,
                layers: 1,
                ..Default::default()
            },
            None,
        ),
        "create_framebuffer",
    )?;
    let pipeline = vk_res(
        BlockPipeline::new(&device, render_pass, width, height),
        "BlockPipeline::new",
    )?;
    // E124：流体网格 + 透明管线（没有流体时全部为 null）。
    let mut fluid_bufs: Option<(vk::Buffer, vk::DeviceMemory, vk::Buffer, vk::DeviceMemory, u32, BlockPipeline)> = None;
    if let Some((fv, fi)) = fluids {
        if !fv.is_empty() && !fi.is_empty() {
            let fvert = unsafe {
                std::slice::from_raw_parts(
                    fv.as_ptr().cast::<u8>(),
                    fv.len() * std::mem::size_of::<BlockVertex>(),
                )
            };
            let (fvbo, fvbo_mem) = make_buffer(
                &device,
                physical,
                fvert.len() as u64,
                vk::BufferUsageFlags::VertexBuffer,
                host,
            )?;
            upload_host(&device, fvbo_mem, fvert)?;
            let findex = unsafe {
                std::slice::from_raw_parts(
                    fi.as_ptr().cast::<u8>(),
                    fi.len() * std::mem::size_of::<u32>(),
                )
            };
            let (fibo, fibo_mem) = make_buffer(
                &device,
                physical,
                findex.len() as u64,
                vk::BufferUsageFlags::IndexBuffer,
                host,
            )?;
            upload_host(&device, fibo_mem, findex)?;
            let fluid_pipe = vk_res(
                BlockPipeline::new_translucent(&device, render_pass, width, height),
                "BlockPipeline::new_translucent",
            )?;
            fluid_bufs = Some((fvbo, fvbo_mem, fibo, fibo_mem, fi.len() as u32, fluid_pipe));
        }
    }


    // ── sampler + descriptor set (E51's three bindings) ──
    let sampler = vk_res(
        device.create_sampler(
            &vk::SamplerCreateInfo {
                mag_filter: vk::Filter::Nearest,
                min_filter: vk::Filter::Nearest,
                mipmap_mode: vk::SamplerMipmapMode::Nearest,
                address_mode_u: vk::SamplerAddressMode::ClampToEdge,
                address_mode_v: vk::SamplerAddressMode::ClampToEdge,
                address_mode_w: vk::SamplerAddressMode::ClampToEdge,
                anisotropy_enable: vk::FALSE,
                max_anisotropy: 1.0,
                compare_enable: vk::FALSE,
                compare_op: vk::CompareOp::Always,
                min_lod: 0.0,
                max_lod: 0.0,
                border_color: vk::BorderColor::FloatTransparentBlack,
                unnormalized_coordinates: vk::FALSE,
                ..Default::default()
            },
            None,
        ),
        "create_sampler",
    )?;
    let pool_sizes = [
        vk::DescriptorPoolSize {
            ty: vk::DescriptorType::SampledImage,
            descriptor_count: 1,
        },
        vk::DescriptorPoolSize {
            ty: vk::DescriptorType::Sampler,
            descriptor_count: 1,
        },
        vk::DescriptorPoolSize {
            ty: vk::DescriptorType::UniformBuffer,
            descriptor_count: 1,
        },
    ];
    let desc_pool = vk_res(
        device.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo {
                max_sets: 1,
                pool_size_count: pool_sizes.len() as u32,
                pool_sizes: pool_sizes.as_ptr(),
                ..Default::default()
            },
            None,
        ),
        "create_descriptor_pool",
    )?;
    let set_layouts = [pipeline.descriptor_set_layout];
    let mut sets = [vk::DescriptorSet::null()];
    vk_res(
        device.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo {
                descriptor_pool: desc_pool,
                descriptor_set_count: 1,
                set_layouts: set_layouts.as_ptr(),
                ..Default::default()
            },
            &mut sets,
        ),
        "allocate_descriptor_sets",
    )?;
    let image_info = vk::DescriptorImageInfo {
        sampler: vk::Sampler::null(),
        image_view: atlas_view,
        image_layout: vk::ImageLayout::ShaderReadOnlyOptimal,
    };
    let sampler_info = vk::DescriptorImageInfo {
        sampler,
        image_view: vk::ImageView::null(),
        image_layout: vk::ImageLayout::Undefined,
    };
    let buffer_info = vk::DescriptorBufferInfo {
        buffer: ubo,
        offset: 0,
        range: CAMERA_UBO_BYTES as u64,
    };
    let writes = [
        vk::WriteDescriptorSet {
            dst_set: sets[0],
            dst_binding: 0,
            descriptor_count: 1,
            descriptor_type: vk::DescriptorType::SampledImage,
            image_info: &image_info,
            ..Default::default()
        },
        vk::WriteDescriptorSet {
            dst_set: sets[0],
            dst_binding: 1,
            descriptor_count: 1,
            descriptor_type: vk::DescriptorType::Sampler,
            image_info: &sampler_info,
            ..Default::default()
        },
        vk::WriteDescriptorSet {
            dst_set: sets[0],
            dst_binding: 2,
            descriptor_count: 1,
            descriptor_type: vk::DescriptorType::UniformBuffer,
            buffer_info: &buffer_info,
            ..Default::default()
        },
    ];
    device.update_descriptor_sets(&writes, &[]);

    // ── one command buffer: upload atlas → draw → readback ──
    let mut cbs = [vk::CommandBuffer::null()];
    vk_res(
        unsafe {
            device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo {
                    command_pool: pool,
                    level: vk::CommandBufferLevel::Primary,
                    command_buffer_count: 1,
                    ..Default::default()
                },
                &mut cbs,
            )
        },
        "allocate_command_buffers",
    )?;
    let cmd = cbs[0];
    vk_res(
        cmd.begin(&vk::CommandBufferBeginInfo {
            flags: vk::CommandBufferUsageFlags::OneTimeSubmit,
            ..Default::default()
        }),
        "cmd.begin",
    )?;
    let copy_atlas = buffer_image_copy(ATLAS_PX, ATLAS_PX);
    let copy_color = buffer_image_copy(width, height);
    cmd.pipeline_barrier(
        vk::PipelineStageFlags::TopOfPipe,
        vk::PipelineStageFlags::Transfer,
        vk::DependencyFlags::empty(),
        &[],
        &[],
        &[image_barrier(
            atlas_image,
            vk::ImageLayout::Undefined,
            vk::ImageLayout::TransferDstOptimal,
            vk::AccessFlags::empty(),
            vk::AccessFlags::TransferWrite,
        )],
    );
    cmd.copy_buffer_to_image(
        staging,
        atlas_image,
        vk::ImageLayout::TransferDstOptimal,
        &[copy_atlas],
    );
    cmd.pipeline_barrier(
        vk::PipelineStageFlags::Transfer,
        vk::PipelineStageFlags::FragmentShader,
        vk::DependencyFlags::empty(),
        &[],
        &[],
        &[image_barrier(
            atlas_image,
            vk::ImageLayout::TransferDstOptimal,
            vk::ImageLayout::ShaderReadOnlyOptimal,
            vk::AccessFlags::TransferWrite,
            vk::AccessFlags::ShaderRead,
        )],
    );

    let clears = [
        vk::ClearValue {
            color: vk::ClearColorValue {
                float32: CLEAR_COLOR,
            },
        },
        vk::ClearValue {
            depth_stencil: vk::ClearDepthStencilValue {
                depth: 1.0,
                stencil: 0,
            },
        },
    ];
    let rp_begin = vk::RenderPassBeginInfo {
        render_pass,
        framebuffer,
        render_area: vk::Rect2D {
            offset: vk::Offset2D { x: 0, y: 0 },
            extent: vk::Extent2D { width, height },
        },
        clear_value_count: clears.len() as u32,
        clear_values: clears.as_ptr(),
        ..Default::default()
    };
    cmd.begin_render_pass(&rp_begin, vk::SubpassContents::Inline);
    cmd.bind_pipeline(vk::PipelineBindPoint::Graphics, pipeline.pipeline);
    cmd.bind_descriptor_sets(
        vk::PipelineBindPoint::Graphics,
        pipeline.pipeline_layout,
        0,
        &sets,
        &[],
    );
    cmd.bind_vertex_buffers(0, &[vbo], &[0]);
    cmd.bind_index_buffer(ibo, 0, vk::IndexType::Uint32);
    cmd.draw_indexed(indices.len() as u32, 1, 0, 0, 0);
    // E124：流体在不透明之后单独一趟（alpha 混合、不写深度）。
    if let Some((fvbo, _fvmem, fibo, _fimem, fcount, ref fpipe)) = fluid_bufs {
        cmd.bind_pipeline(vk::PipelineBindPoint::Graphics, fpipe.pipeline);
        cmd.bind_descriptor_sets(
            vk::PipelineBindPoint::Graphics,
            fpipe.pipeline_layout,
            0,
            &sets,
            &[],
        );
        cmd.bind_vertex_buffers(0, &[fvbo], &[0]);
        cmd.bind_index_buffer(fibo, 0, vk::IndexType::Uint32);
        cmd.draw_indexed(fcount, 1, 0, 0, 0);
    }
    cmd.end_render_pass();

    cmd.pipeline_barrier(
        vk::PipelineStageFlags::ColorAttachmentOutput,
        vk::PipelineStageFlags::Transfer,
        vk::DependencyFlags::empty(),
        &[],
        &[],
        &[image_barrier(
            color_image,
            vk::ImageLayout::TransferSrcOptimal,
            vk::ImageLayout::TransferSrcOptimal,
            vk::AccessFlags::ColorAttachmentWrite,
            vk::AccessFlags::TransferRead,
        )],
    );
    cmd.copy_image_to_buffer(
        color_image,
        vk::ImageLayout::TransferSrcOptimal,
        readback,
        &[copy_color],
    );
    cmd.pipeline_barrier(
        vk::PipelineStageFlags::Transfer,
        vk::PipelineStageFlags::Host,
        vk::DependencyFlags::empty(),
        &[],
        &[vk::BufferMemoryBarrier {
            src_access_mask: vk::AccessFlags::TransferWrite,
            dst_access_mask: vk::AccessFlags::HostRead,
            buffer: readback,
            offset: 0,
            size: readback_size,
            ..Default::default()
        }],
        &[],
    );
    vk_res(cmd.end(), "cmd.end")?;

    let fence = vk_res(
        device.create_fence(&vk::FenceCreateInfo::default(), None),
        "create_fence",
    )?;
    let handles = [cmd.handle()];
    let submit = vk::SubmitInfo {
        command_buffer_count: 1,
        command_buffers: handles.as_ptr(),
        ..Default::default()
    };
    vk_res(queue.submit(&[submit], fence), "queue.submit")?;
    vk_res(
        device.wait_for_fences(&[fence], true, u64::MAX),
        "wait_for_fences",
    )?;

    // ── readback: BGRA8 → RGBA8 ──
    let ptr = vk_res(
        device.map_memory(readback_mem, 0, readback_size, vk::MemoryMapFlags::empty()),
        "map_memory(readback)",
    )?;
    let bgra = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), readback_size as usize) };
    let mut rgba = vec![0u8; readback_size as usize];
    // E123: 不再翻转行序 —— 投影已改为 +Y 向上（`perspective_vk`），
    // 帧缓冲的第 0 行就是画面顶部，直接按行搬即可（只做 BGRA → RGBA 换序）。
    // 这里曾有一版"经验性镜像修正"，它掩盖了屏幕上下颠倒的真实 bug。
    for y in 0..height {
        let src_y = y;
        for x in 0..width {
            let s = ((src_y * width + x) * 4) as usize;
            let d = ((y * width + x) * 4) as usize;
            rgba[d] = bgra[s + 2];
            rgba[d + 1] = bgra[s + 1];
            rgba[d + 2] = bgra[s];
            rgba[d + 3] = bgra[s + 3];
        }
    }
    device.unmap_memory(readback_mem);
    let clear = [
        (CLEAR_COLOR[0] * 255.0) as u8,
        (CLEAR_COLOR[1] * 255.0) as u8,
        (CLEAR_COLOR[2] * 255.0) as u8,
    ];
    frame.painted_pixels = rgba
        .chunks_exact(4)
        .filter(|px| {
            (px[0] as i32 - clear[0] as i32).abs() > 6
                || (px[1] as i32 - clear[1] as i32).abs() > 6
                || (px[2] as i32 - clear[2] as i32).abs() > 6
        })
        .count();

    // ── explicit teardown (device_wait_idle first) ──
    vk_res(device.wait_idle(), "device_wait_idle")?;
    unsafe {
        device.destroy_fence(fence, None);
        device.destroy_framebuffer(framebuffer, None);
        device.destroy_pipeline(pipeline.pipeline, None);
        device.destroy_pipeline_layout(pipeline.pipeline_layout, None);
        device.destroy_descriptor_set_layout(pipeline.descriptor_set_layout, None);
        device.destroy_shader_module(pipeline.vertex_module, None);
        device.destroy_shader_module(pipeline.fragment_module, None);
        device.destroy_descriptor_pool(desc_pool, None);
        device.destroy_sampler(sampler, None);
        device.destroy_image_view(atlas_view, None);
        device.destroy_image(atlas_image, None);
        device.free_memory(atlas_mem, None);
        device.destroy_image_view(color_view, None);
        device.destroy_image_view(depth_view, None);
        device.destroy_image(color_image, None);
        device.destroy_image(depth_image, None);
        device.free_memory(color_mem, None);
        device.free_memory(depth_mem, None);
        device.destroy_buffer(staging, None);
        device.free_memory(staging_mem, None);
        device.destroy_buffer(vbo, None);
        device.free_memory(vbo_mem, None);
        device.destroy_buffer(ibo, None);
        device.free_memory(ibo_mem, None);
        device.destroy_buffer(ubo, None);
        device.free_memory(ubo_mem, None);
        device.destroy_buffer(readback, None);
        device.free_memory(readback_mem, None);
        device.destroy_render_pass(render_pass, None);
        device.destroy_command_pool(pool, None);
        device.destroy(None);
    }
    Ok((frame, rgba))
}

/// Mesh `world` with view-distance + frustum culling and render it offscreen.
pub fn render_world_rgba(
    world: &World,
    width: u32,
    height: u32,
    cam: &Camera,
) -> Result<(RenderFrame, Vec<u8>), String> {
    // E124：不透明 + 流体分两趟画（流体带 alpha 混合）。
    let meshes = collect_world_meshes(world, cam, width as f32 / height as f32);
    let (mut frame, rgba) = render_rgba_with_fluids(
        &meshes.opaque.vertices,
        &meshes.opaque.indices,
        Some((&meshes.fluids.vertices, &meshes.fluids.indices)),
        width,
        height,
        cam,
    )?;
    frame.quads = meshes.opaque.quad_count();
    frame.chunks = meshes.chunks;
    Ok((frame, rgba))
}

/// Render the world and write `work/c3_render.png` (the C3 final acceptance).
pub fn render_world_and_save(world: &World, path: &Path) -> Result<RenderFrame, String> {
    let (frame, rgba) = render_world_rgba(world, DEFAULT_WIDTH, DEFAULT_HEIGHT, &Camera::default())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create_dir_all: {e}"))?;
    }
    let img = image::RgbaImage::from_raw(frame.width, frame.height, rgba)
        .ok_or_else(|| "RgbaImage::from_raw: buffer size mismatch".to_string())?;
    img.save(path).map_err(|e| format!("save png: {e}"))?;
    Ok(frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Evidence pin: the camera UBO is exactly the 96 bytes the WGSL struct
    /// declares, with the vec3 alignment padding at 12..16.
    #[test]
    fn camera_ubo_layout_is_96_bytes() {
        let cam = Camera::default();
        let buf = camera_ubo_bytes(&cam, 4.0 / 3.0);
        assert_eq!(buf.len(), 96);
        let expected_block = [
            (cam.eye[0] / 16.0).floor() as i32 * 16,
            (cam.eye[1] / 16.0).floor() as i32 * 16,
            (cam.eye[2] / 16.0).floor() as i32 * 16,
        ];
        for (i, want) in expected_block.iter().enumerate() {
            let got = i32::from_ne_bytes(buf[i * 4..i * 4 + 4].try_into().unwrap());
            assert_eq!(got, *want, "camera_block[{i}]");
        }
        assert_eq!(&buf[12..16], &[0, 0, 0, 0], "vec3 alignment padding");
        for (i, axis) in cam.eye.iter().enumerate() {
            let got = f32::from_ne_bytes(buf[16 + i * 4..20 + i * 4].try_into().unwrap());
            assert!(
                (got - (axis - expected_block[i] as f32)).abs() < 1e-5,
                "camera_pos[{i}]"
            );
        }
        let far = f32::from_ne_bytes(buf[28..32].try_into().unwrap());
        assert_eq!(far, cam.far);
        // mat4 begins at 32 and its 16 floats are finite.
        for i in 0..16 {
            let v = f32::from_ne_bytes(buf[32 + i * 4..36 + i * 4].try_into().unwrap());
            assert!(v.is_finite(), "view_proj[{i}] not finite");
        }
    }

    /// E123：相机看向**正上/正下**时视图基必须仍有定义。
    ///
    /// 旧实现 `x = Y × z` 在 dir ∥ ±Y 时退化成零向量，`normalize()` 出 NaN，
    /// 整条 view-projection 变 NaN → 所有顶点被裁掉，屏幕只剩天空清屏色
    /// （就是用户看到的"垂直看上下整屏变蓝"）。这里直接钉住四个极点方向：
    /// 矩阵必须全有限，且仍正交归一。
    #[test]
    fn view_rotation_survives_looking_straight_up_and_down() {
        let dirs = [
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.0, -1.0, 0.0),
            Vec3::new(0.0, 1.0, 6.1e-17),   // 从下方逼近正上（f32 的 cos(90°) 残量）
            Vec3::new(-4.4e-8, -1.0, 0.0),  // 从侧面逼近正下
        ];
        for dir in dirs {
            let m = view_rotation(dir);
            let cols = m.to_cols_array();
            assert!(
                cols.iter().all(|v| v.is_finite()),
                "view basis has NaN/Inf for dir {dir:?}"
            );
            let r = glam::Mat3::from_mat4(m);
            let ident = r * r.transpose();
            for (i, v) in ident.to_cols_array().iter().enumerate() {
                let want = if i % 4 == 0 { 1.0 } else { 0.0 };
                assert!(
                    (v - want).abs() < 1e-4,
                    "basis not orthonormal at {dir:?}: got {v}, want {want}"
                );
            }
        }
    }

    /// Vulkan clip space: near plane → depth 0, far plane → depth 1,
    /// and world +Y must land in the negative NDC-Y half (top of the image).
    #[test]
    fn perspective_vk_maps_depth_zero_to_one_and_keeps_y_up() {
        let p = perspective_vk(60f32.to_radians(), 1.0, 0.1, 100.0);
        let near = p * Vec4::new(0.0, 0.0, -0.1, 1.0);
        let far = p * Vec4::new(0.0, 0.0, -100.0, 1.0);
        assert!((near.z / near.w).abs() < 1e-4, "near depth {}", near.z / near.w);
        assert!((far.z / far.w - 1.0).abs() < 1e-4, "far depth {}", far.z / far.w);
        let up = p * Vec4::new(0.0, 1.0, -10.0, 1.0);
        // E123: 这个渲染目标上 NDC +Y 落在图像第 0 行（屏幕顶部），所以
        // world +Y 必须映射到 **正的** NDC-Y。写成负号（旧行为）会让整个
        // 画面上下颠倒，只靠读回时翻行序伪装成正常。
        assert!(up.y > 0.0, "world +Y must map to positive NDC-Y (image top)");
    }

    /// The frustum test must reject chunks behind the camera and keep the one
    /// in front (this is what makes view-distance culling meaningful).
    #[test]
    fn frustum_keeps_front_chunks_and_rejects_behind() {
        let cam = Camera {
            eye: [8.0, 100.0, -60.0],
            target: [8.0, 70.0, 8.0],
            ..Camera::default()
        };
        let (_, _, vp) = camera_matrices(&cam, 1.0);
        let chunk = empty_chunk_at(-64);
        let mut behind = empty_chunk_at(-64);
        behind.z = -20;
        assert!(!frustum_culls_chunk(vp, cam.eye, &chunk), "chunk (0,0) must be visible");
        assert!(frustum_culls_chunk(vp, cam.eye, &behind), "chunk far behind must be culled");
    }

    /// Evidence pin: the CLI's default camera must actually see the one chunk
    /// rust_server sends. Catches both a too-small view distance and a
    /// mis-signed frustum plane (both silently produce an empty frame).
    #[test]
    fn default_camera_keeps_chunk_zero_zero() {
        let cam = Camera::default();
        let cam_cz = (cam.eye[2] / 16.0).floor() as i32;
        assert!((0 - cam_cz).abs() <= VIEW_DISTANCE_CHUNKS, "view distance too small");
        let (_, _, vp) = camera_matrices(&cam, DEFAULT_WIDTH as f32 / DEFAULT_HEIGHT as f32);
        let chunk = empty_chunk_at(-64);
        assert!(!frustum_culls_chunk(vp, cam.eye, &chunk), "default camera culled chunk (0,0)");
    }

    #[test]
    fn render_distance_setting_controls_chunk_visibility() {
        let mut world = World::new();
        let near = empty_chunk_at(-64);
        let mut far = empty_chunk_at(-64);
        far.z = 16;
        world.insert_chunk(near);
        world.insert_chunk(far);
        let cam = Camera {
            eye: [8.0, 100.0, -8.0],
            target: [8.0, 100.0, 1000.0],
            far: 4096.0,
            ..Camera::default()
        };
        assert_eq!(render_distance_chunks(2), 2);
        assert_eq!(render_distance_chunks(32), 32);
        let near_meshes = collect_world_meshes_for_target_with_distance(
            &world, &cam, 1.0, None, render_distance_chunks(2),
        ).0;
        let far_meshes = collect_world_meshes_for_target_with_distance(
            &world, &cam, 1.0, None, render_distance_chunks(32),
        ).0;
        assert_eq!(near_meshes.chunks, 1, "render distance 2 must cull the far chunk");
        assert_eq!(far_meshes.chunks, 2, "render distance 32 must include both chunks");
    }

    /// Evidence pin: the real rust_server sends 24 all-zero sky-light layers,
    /// so C3-4 must switch on the daylight fallback; a chunk with real light
    /// must NOT be overridden.
    #[test]
    fn daylight_fallback_only_for_unlit_server_chunks() {
        let blank = ChunkData {
            x: 0,
            z: 0,
            min_y: -64,
            sections: Vec::new(),
            heightmaps: Vec::new(),
            sky_light: vec![vec![0i8; 2048]; 24],
            block_light: Vec::new(),
            sky_y_mask: (1u64 << 24) - 1,
            block_y_mask: 0,
            empty_sky_y_mask: 0,
            empty_block_y_mask: (1u64 << 24) - 1,
        };
        assert!(daylight_fallback_needed(&blank));
        let mut lit_layer = vec![0i8; 2048];
        lit_layer[0] = 0x0F;
        let mut lit = blank.clone();
        lit.sky_light = vec![lit_layer; 24];
        assert!(!daylight_fallback_needed(&lit));

        // Four vertices of one UP quad (code 4 → shade 1.0) that the faithful
        // lighter made almost black.
        let mut mesh = ChunkMesh::default();
        mesh.face_codes.push(4);
        for _ in 0..4 {
            mesh.vertices.push(BlockVertex {
                pos_xy: [0.0, 0.0],
                pos_z: 0.0,
                uv: 0,
                sprite: 1,
                light_tint: [0.05, 0.05, 0.05, 1.0],
                origin: [0, 0, 0],
            });
        }
        apply_daylight(&mut mesh);
        for v in &mesh.vertices {
            assert_eq!(v.light_tint, [1.0, 1.0, 1.0, 1.0]);
        }
        // A DOWN face keeps the vanilla 0.5 shade.
        mesh.face_codes[0] = 3;
        apply_daylight(&mut mesh);
        assert_eq!(mesh.vertices[0].light_tint, [0.5, 0.5, 0.5, 1.0]);
    }

    /// Empty world = clear colour only, no Vulkan device needed.
    #[test]
    fn empty_world_renders_clear_colour() {
        let world = World::new();
        let (frame, rgba) = render_rgba(&[], &[], 8, 4, &Camera::default()).expect("clear frame");
        assert_eq!(frame.painted_pixels, 0);
        assert_eq!(rgba.len(), 8 * 4 * 4);
        assert_eq!(&rgba[0..4], &[(0.53 * 255.0) as u8, (0.71 * 255.0) as u8, (0.92 * 255.0) as u8, 255]);
        let (mesh, chunks) = collect_world_mesh(&world, &Camera::default(), 1.0);
        assert!(mesh.is_empty());
        assert_eq!(chunks, 0);
    }

    /// Orientation pin: a quad placed at world y = +5 (above the camera) must
    /// land in the TOP half of the saved image. Catches a Vulkan Y-flip sign
    /// error that otherwise produces a vertically mirrored world.
    #[test]
    fn world_up_maps_to_image_top() {
        use crate::renderer::pipeline::{pack_uv, quantize_coord};
        let cam = Camera {
            eye: [0.0, 0.0, 0.0],
            target: [0.0, 0.0, 10.0],
            fov_y_deg: 60.0,
            near: 0.1,
            far: 64.0,
        };
        let q = |x: f32, y: f32| BlockVertex {
            pos_xy: [quantize_coord(x), quantize_coord(10.0)],
            pos_z: quantize_coord(y),
            uv: pack_uv(0.0, 0.0),
            sprite: 1,
            light_tint: [1.0, 1.0, 1.0, 1.0],
            origin: [0, 0, 0],
        };
        let verts = [q(4.0, 4.0), q(6.0, 4.0), q(6.0, 6.0), q(4.0, 6.0)];
        let indices = [0u32, 1, 2, 0, 2, 3, 0, 2, 1, 0, 3, 2];
        let (frame, rgba) = render_rgba(&verts, &indices, 64, 64, &cam).expect("orientation quad");
        let (mut sy, mut n) = (0u64, 0u64);
        for y in 0..frame.height {
            for x in 0..frame.width {
                let o = ((y * frame.width + x) * 4) as usize;
                let px = [rgba[o], rgba[o + 1], rgba[o + 2]];
                if (px[0] as i32 - 135).abs() > 8 || (px[2] as i32 - 235).abs() > 8 {
                    sy += y as u64;
                    n += 1;
                }
            }
        }
        assert!(n > 0, "orientation quad painted nothing");
        let centroid = sy as f64 / n as f64;
        assert!(
            centroid < frame.height as f64 / 2.0,
            "world +Y mapped to the BOTTOM (centroid {centroid:.1}); image is vertically mirrored"
        );
    }

    /// First real pixels: a single synthetic quad drawn on the real GPU
    /// through the full C3-2 pipeline + C3-3 atlas + C3-4 resources. This is
    /// the "one quad before the whole world" gate from the handoff.
    #[test]
    fn one_quad_paints_real_pixels_on_device() {
        use crate::renderer::pipeline::{pack_uv, quantize_coord};
        // A quad at world z = 10 (camera at origin looking +Z), 4x4 blocks.
        let cam = Camera {
            eye: [0.0, 0.0, 0.0],
            target: [0.0, 0.0, 10.0],
            fov_y_deg: 60.0,
            near: 0.1,
            far: 64.0,
        };
        // local = pos * 24 - 4 → want x/y = ±2, z = 10.
        let q = |x: f32, y: f32| BlockVertex {
            pos_xy: [quantize_coord(x), quantize_coord(10.0)],
            pos_z: quantize_coord(y),
            uv: pack_uv(0.0, 0.0),
            sprite: 1, // opaque, non-missing atlas tile
            light_tint: [1.0, 1.0, 1.0, 1.0],
            origin: [0, 0, 0], // camera_block = 0, camera_pos = 0
        };
        let verts = [q(-2.0, -2.0), q(2.0, -2.0), q(2.0, 2.0), q(-2.0, 2.0)];
        // Both windings: the synthetic quad is not guaranteed to match the
        // mesher's CCW convention, and this test is about the pipeline drawing
        // pixels at all, not about face orientation.
        let indices = [0u32, 1, 2, 0, 2, 3, 0, 2, 1, 0, 3, 2];
        let (frame, rgba) = render_rgba(&verts, &indices, 64, 48, &cam).expect("offscreen quad");
        assert_eq!(rgba.len(), 64 * 48 * 4);
        assert!(
            frame.painted_pixels > 0,
            "the very first draw painted no pixels (GPU {})",
            frame.gpu_name
        );
        assert!(
            frame.painted_pixels < 64 * 48,
            "the quad unexpectedly covered the whole frame"
        );
    }
}
