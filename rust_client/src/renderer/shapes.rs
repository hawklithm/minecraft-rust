//! E127: 显式四边形形状表（含 `element.rotation` 的斜置几何）。
//!
//! E126 的 BSH1 把每个 `element` 当成一个 AABB，遇到 `element.rotation` 就
//! 让整个 state 回落到整块路径（2996 个 state：树苗/铁轨/藤蔓/火把墙挂版/
//! 告示牌…）。BSH2 由 `work/gen_block_shapes.py` 直接按 26.3 客户端的
//! `FaceBakery` / `FaceInfo` / `CuboidRotation` 烘焙：
//!
//! ```text
//! magic "BSH2"
//! u32 state_count | u32 grid | u32 shape_count | u32 quad_count
//! state_count × u32          state → shape（0xFFFFFFFF = 整块 / 无形状）
//! (shape_count+1) × u32      shape → quad 起始下标
//! quad_count × 48 bytes:
//!    corners 4 × (i16 x,y,z)   0..16 模型单位，定点 1/256
//!    uv      4 × (i16 u,v)     0..16 纹理像素，定点 1/256（允许反矩形/小数）
//!    dir u8 | tint i8 | shade u8 | light u8 | tile u16 | pad u16
//! ```
//!
//! 证据（`work/tmp_rot_jadx/`，从 `work/client-26.3.jar` 单类反编译）：
//! * `FaceBakery.java:81-104`：FaceInfo 的 4 个角先做 **element 3×3 旋转**
//!   （绕 `origin`，`rescale` 逐列缩放），再做模型级旋转（绕 8,8,8）；
//!   UV 与角 index 绑定，**不按旋转后的位置重算、不翻转**。
//! * `FaceBakery.java:74-78,120-140`：`(p1-p0)×(p2-p0)` 取六向最大点积
//!   作为 `dir`；有 element rotation 时 vanilla 不重排角序。
//! * `CuboidFace.java:124-130` + `Quadrant.java:82-83`：4 角 UV =
//!   `[(u0,v0),(u0,v1),(u1,v1),(u1,v0)]`，face `rotation` 循环位移。
//! * `UnbakedCuboidGeometry.java:51-100`：零厚度元素剔除垂直方向面。
//!
//! **如实保留的边界**：
//! * 模型级 x/y 仍用 E126 的正 90° 语义，而不是 vanilla 的负 90°
//!   （jshell 实测 vanilla `y=90: north→east`）；修正会联动 E125 的按面
//!   贴图与 4916 个既有形状，属独立 ticket。
//! * `uvlock`（与斜置 state 交集为 0）、`cullface` 邻块剔除、multipart 多模型
//!   合并仍未做。
//! * 顶点编码 `pipeline::quantize_coord` 把 >16 的模型坐标 clamp 到 1.0
//!   （fire/rail 的旋转几何会越界），这是既有 POS_RANGE/BIAS 边界。
//! * 整块方块（3102 state，含全部地形主力）继续走 E125 greedy mesher，
//!   `NO_SHAPE` / `needs_boxes()` 是两条路径的唯一开关。

use crate::world::{ChunkData, World};

/// 没有形状表条目（整块 / 流体 / 空气）时用的哨兵。
pub const NO_SHAPE: u32 = 0xFFFF_FFFF;
/// 生成器写角/UV 时用的定点缩放。
const FIXED: f32 = 256.0;
/// 一条 quad 记录的字节数。
const QUAD_BYTES: usize = 48;

/// 一个显式四边形：4 个方块局部角、4 个 per-corner UV、方向/贴图/染色。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShapeQuad {
    /// 方块局部坐标，0.0..1.0（模型单位 / 16）。
    pub corners: [[f32; 3]; 4],
    /// 与 `corners` 一一对应的 UV，0.0..1.0（纹理像素 / 16）。
    pub uvs: [[f32; 2]; 4],
    /// 1..=6，与 `mesher::Face::code()` 一致（closestDirection）。
    pub dir: u8,
    /// `tintindex`，-1 = 不染色。
    pub tint: i8,
    /// 图集 tile（0 = 缺失贴图）。
    pub tile: u16,
    /// `shade_direction_override`，0 = 用 `dir` 光照。
    pub shade: u8,
    /// `light_emission` 0..15（E129 起参与顶点亮度）。
    pub light: u8,
    /// E129：`cullface` 经模型级旋转后的世界方向（1..6，0 = 无 cullface）。
    /// 来自 BSH2 的 `pad u16` 低字节；与 `dir`（closestDirection，用于
    /// 光照/绕序）是两套方向，见 `UnbakedCuboidGeometry.java:97`。
    pub cull: u8,
}

impl ShapeQuad {
    /// 面法线轴（0=X 1=Y 2=Z）。
    pub fn axis(&self) -> usize {
        match self.dir {
            1 | 2 => 0,
            3 | 4 => 1,
            _ => 2,
        }
    }

    /// 法线是否指向正方向。
    pub fn positive(&self) -> bool {
        matches!(self.dir, 2 | 4 | 6)
    }

    /// 光照用的方向码：`shade_direction_override` 优先。
    pub fn light_dir(&self) -> u32 {
        if (1..=6).contains(&self.shade) {
            self.shade as u32
        } else {
            self.dir as u32
        }
    }

    /// 角坐标是否已平移到 `base`（测试/诊断用）。
    pub fn translated(mut self, base: [usize; 3]) -> Self {
        for c in &mut self.corners {
            c[0] += base[0] as f32;
            c[1] += base[1] as f32;
            c[2] += base[2] as f32;
        }
        self
    }
}

struct ShapeTable {
    state_shape: Vec<u32>,
    quad_start: Vec<u32>,
    quads: Vec<ShapeQuad>,
}

static TABLE: std::sync::OnceLock<Option<ShapeTable>> = std::sync::OnceLock::new();

fn fixed_i16(bytes: &[u8], off: usize) -> f32 {
    i16::from_le_bytes([bytes[off], bytes[off + 1]]) as f32 / FIXED
}

fn table() -> Option<&'static ShapeTable> {
    TABLE.get_or_init(|| {
        let dir = crate::renderer::atlas::assets_dir()?;
        let bytes = std::fs::read(dir.join("block_shapes.bin")).ok()?;
        if bytes.len() < 20 || &bytes[0..4] != b"BSH2" {
            return None;
        }
        let state_count = u32::from_le_bytes(bytes[4..8].try_into().ok()?) as usize;
        let shape_count = u32::from_le_bytes(bytes[12..16].try_into().ok()?) as usize;
        let quad_count = u32::from_le_bytes(bytes[16..20].try_into().ok()?) as usize;
        let state_bytes = state_count.checked_mul(4)?;
        let start_bytes = (shape_count + 1).checked_mul(4)?;
        let quad_bytes = quad_count.checked_mul(QUAD_BYTES)?;
        let need = 20 + state_bytes + start_bytes + quad_bytes;
        if bytes.len() < need {
            return None;
        }
        let mut off = 20;
        let state_shape: Vec<u32> = bytes[off..off + state_bytes]
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        off += state_bytes;
        let quad_start: Vec<u32> = bytes[off..off + start_bytes]
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        off += start_bytes;
        let mut quads = Vec::with_capacity(quad_count);
        for c in bytes[off..off + quad_bytes].chunks_exact(QUAD_BYTES) {
            let mut corners = [[0.0f32; 3]; 4];
            let mut uvs = [[0.0f32; 2]; 4];
            for i in 0..4 {
                for a in 0..3 {
                    corners[i][a] = fixed_i16(c, i * 6 + a * 2) / 16.0;
                }
            }
            for i in 0..4 {
                uvs[i][0] = fixed_i16(c, 24 + i * 4) / 16.0;
                uvs[i][1] = fixed_i16(c, 26 + i * 4) / 16.0;
            }
            quads.push(ShapeQuad {
                corners,
                uvs,
                dir: c[40],
                tint: c[41] as i8,
                shade: c[42],
                light: c[43],
                tile: u16::from_le_bytes([c[44], c[45]]),
                cull: u16::from_le_bytes([c[46], c[47]]) as u8,
            });
        }
        Some(ShapeTable { state_shape, quad_start, quads })
    }).as_ref()
}

/// 形状表是否可用（资产缺失时返回 false，调用方回落到整块）。
pub fn shape_table_available() -> bool {
    table().is_some()
}

/// 该 state 的形状 id（`NO_SHAPE` = 走整块路径）。
pub fn shape_id(state: u32) -> u32 {
    match table() {
        Some(t) => t.state_shape.get(state as usize).copied().unwrap_or(NO_SHAPE),
        None => NO_SHAPE,
    }
}

/// 该 state 是否需要显式四边形（而不是整块 greedy）。
pub fn needs_boxes(state: u32) -> bool {
    shape_id(state) != NO_SHAPE
}

/// 取一个形状的全部四边形。
pub fn shape_of(state: u32) -> &'static [ShapeQuad] {
    let Some(t) = table() else { return &[] };
    let Some(&sid) = t.state_shape.get(state as usize) else { return &[] };
    if sid == NO_SHAPE {
        return &[];
    }
    let sid = sid as usize;
    let (Some(&qs), Some(&qe)) = (t.quad_start.get(sid), t.quad_start.get(sid + 1))
        else { return &[] };
    let qs = qs as usize;
    let qe = qe as usize;
    if qs > qe || qe > t.quads.len() {
        return &[];
    }
    &t.quads[qs..qe]
}

/// 取一个形状并平移到 `base`（方块在 section 内的局部坐标）。
pub fn shape_quads(state: u32, base: [usize; 3]) -> Vec<ShapeQuad> {
    shape_of(state).iter().copied().map(|q| q.translated(base)).collect()
}

/// 形状表里的四边形总数（诊断用）。
pub fn box_count() -> usize {
    table().map(|t| t.quads.len()).unwrap_or(0)
}

/// 形状表里的形状总数（诊断用）。
pub fn shape_count() -> usize {
    table().map(|t| t.quad_start.len().saturating_sub(1)).unwrap_or(0)
}

/// The 2D extent covered by the quads of `state` that sit on the **outermost**
/// plane of `face`, in model units (0.0..1.0), as `[u0, v0, u1, v1]`.
///
/// Stands in for vanilla's `getFaceOcclusionShape`, which our shape table does
/// not store: every quad is axis-aligned, so the union of the ones on the
/// face's outermost plane is exactly the area that blocks light and can cull a
/// neighbour.
///
/// The plane is the shape's **extent** on the face axis — a slab's `+Y` plane
/// is `y = 0.5`, not `y = 1.0`. Returns `None` when the shape has no quad on
/// that plane (e.g. a full cube has none, because it is greedy-rendered).
pub fn face_rect(state: u32, face: u32) -> Option<[f32; 4]> {
    let quads = shape_of(state);
    if quads.is_empty() {
        return None;
    }
    let (axis, positive) = match face {
        1 => (0usize, false), // -X
        2 => (0, true),       // +X
        3 => (1, false),      // -Y
        4 => (1, true),       // +Y
        5 => (2, false),      // -Z
        6 => (2, true),       // +Z
        _ => return None,
    };
    let (ua, va) = match axis {
        0 => (1usize, 2usize),
        1 => (0, 2),
        _ => (0, 1),
    };
    // The outermost plane on this axis across the whole shape.
    let mut plane = if positive { f32::NEG_INFINITY } else { f32::INFINITY };
    for q in quads {
        for c in &q.corners {
            if positive {
                plane = plane.max(c[axis]);
            } else {
                plane = plane.min(c[axis]);
            }
        }
    }
    if !plane.is_finite() {
        return None;
    }
    let mut lo = [f32::INFINITY; 2];
    let mut hi = [f32::NEG_INFINITY; 2];
    let mut found = false;
    for q in quads {
        if !q.corners.iter().all(|c| (c[axis] - plane).abs() < 1e-4) {
            continue;
        }
        found = true;
        for c in &q.corners {
            lo[0] = lo[0].min(c[ua]);
            hi[0] = hi[0].max(c[ua]);
            lo[1] = lo[1].min(c[va]);
            hi[1] = hi[1].max(c[va]);
        }
    }
    if !found {
        return None;
    }
    Some([lo[0], lo[1], hi[0], hi[1]])
}

/// `Shapes.joinIsNotEmpty(a, b, ONLY_FIRST)` reduced to the case that matters
/// for culling: does `a` fully cover `b`?
///
/// `ONLY_FIRST` keeps the part of `a` **not** inside `b`, so the join is empty
/// (the face is fully hidden) exactly when `b` is a subset of `a`.
pub fn covers(a: [f32; 4], b: [f32; 4]) -> bool {
    const EPS: f32 = 1e-3;
    a[0] <= b[0] + EPS && a[1] <= b[1] + EPS && a[2] >= b[2] - EPS && a[3] >= b[3] - EPS
}


/// 一个位置上的多盒方块产出多少个四边形（测试/诊断用）。
pub fn quads_at(world: &World, chunk: &ChunkData, x: usize, y: usize, z: usize) -> usize {
    let _ = world;
    let state = chunk.sections[y / 16].block(x % 16, y % 16, z % 16);
    shape_quads(state, [x % 16, y % 16, z % 16]).len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn available() -> bool {
        shape_table_available()
    }

    #[test]
    fn quad_helpers_reflect_the_closest_direction() {
        let q = ShapeQuad {
            corners: [[0.0; 3]; 4], uvs: [[0.0; 2]; 4], dir: 4, tint: -1,
            tile: 1, shade: 0, light: 0, cull: 0,
        };
        assert_eq!(q.axis(), 1);
        assert!(q.positive());
        assert_eq!(q.light_dir(), 4);
        let up = ShapeQuad { shade: 4, dir: 5, ..q };
        assert_eq!(up.light_dir(), 4, "shade_direction_override 必须覆盖 dir");
        let moved = up.translated([2, 3, 4]);
        assert_eq!(moved.corners[0], [2.0, 3.0, 4.0]);
    }

    /// 台阶：6 个显式面，顶面 y=0.5，UV 为整张图。
    #[test]
    fn slab_is_a_half_height_explicit_quad_shape() {
        if !available() { return; }
        let shape = shape_of(15180); // oak_slab default
        assert_eq!(shape.len(), 6, "台阶 6 面");
        let top = shape.iter().find(|q| q.dir == 4).expect("台阶有顶面");
        for c in top.corners {
            assert!((c[1] - 0.5).abs() < 1e-4, "台阶顶面 y=0.5，实际 {}", c[1]);
        }
        assert_eq!(top.uvs[0], [0.0, 0.0]);
        assert_eq!(top.uvs[2], [1.0, 1.0]);
    }

    /// 楼梯：11 面，顶点 y 同时出现 0、0.5、1。
    #[test]
    fn stairs_have_two_height_levels() {
        if !available() { return; }
        let shape = shape_of(5474); // oak_stairs default
        assert_eq!(shape.len(), 11, "楼梯 11 面");
        let mut ys: Vec<f32> = shape.iter().flat_map(|q| q.corners.iter().map(|c| c[1])).collect();
        ys.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert!((ys[0] - 0.0).abs() < 1e-4);
        assert!((*ys.last().unwrap() - 1.0).abs() < 1e-4);
        assert!(ys.iter().any(|y| (*y - 0.5).abs() < 1e-4));
    }

    /// 栅栏柱：4×16×4（居中）。
    #[test]
    fn fence_post_is_a_centered_column() {
        if !available() { return; }
        let shape = shape_of(8666);
        assert_eq!(shape.len(), 6);
        for q in shape {
            for c in q.corners {
                assert!(c[0] >= 6.0 / 16.0 - 1e-4 && c[0] <= 10.0 / 16.0 + 1e-4);
                assert!(c[2] >= 6.0 / 16.0 - 1e-4 && c[2] <= 10.0 / 16.0 + 1e-4);
            }
        }
    }

    /// 火把：2×10×2，子矩形 UV `[7,6,9,16]`。
    #[test]
    fn torch_keeps_its_subrectangle_uv() {
        if !available() { return; }
        let shape = shape_of(4926);
        assert_eq!(shape.len(), 6);
        assert!(shape.iter().all(|q| q.corners.iter().all(|c|
            c[0] >= 7.0 / 16.0 - 1e-4 && c[0] <= 9.0 / 16.0 + 1e-4
            && c[2] >= 7.0 / 16.0 - 1e-4 && c[2] <= 9.0 / 16.0 + 1e-4)));
        let side = shape.iter().find(|q| q.dir == 5 || q.dir == 6).unwrap();
        assert!((side.uvs[0][0] - 7.0 / 16.0).abs() < 1e-4);
        assert!((side.uvs[2][0] - 9.0 / 16.0).abs() < 1e-4);
    }

    /// 地形主力方块必须是 `NO_SHAPE`（继续走 greedy 整块路径）。
    #[test]
    fn terrain_blocks_stay_on_the_full_cube_path() {
        if !available() { return; }
        for (state, name) in [
            (1u32, "stone"), (9, "grass_block"), (10, "dirt"),
            (89, "water"), (140, "oak_log"),
        ] {
            assert_eq!(shape_id(state), NO_SHAPE, "{name} 必须走整块路径");
            assert!(!needs_boxes(state), "{name} 不该进多盒路径");
        }
    }

    /// BSH2 规模钉值（生成器统计口径）。
    #[test]
    fn shape_table_has_the_expected_size() {
        if !available() { return; }
        // Both frozen 26.3 profiles remain usable as controls. The native
        // closed-chest profile adds exactly eight shapes and 312 quads.
        // Require all sixteen mappings together, so a partially baked profile
        // cannot silently select the old baseline expectations.
        let chest_states = [5543, 5544, 5549, 5550, 5555, 5556, 5561, 5562,
                            12974, 12975, 12980, 12981, 12986, 12987, 12992, 12993];
        let ids: std::collections::BTreeSet<_> = chest_states.iter().map(|&s| shape_id(s)).collect();
        if ids.iter().any(|&id| id != NO_SHAPE) {
            assert!(!ids.contains(&NO_SHAPE), "native chest mappings must be complete");
            assert_eq!(ids.len(), 8, "two materials and four facing geometries");
            for state in chest_states {
                assert_eq!(shape_of(state).len(), 39, "native UV-cell split for state {state}");
            }
            assert_eq!(shape_count(), 12205, "native closed-chest profile shapes");
            assert_eq!(box_count(), 176582, "native closed-chest profile quads");
        } else {
            assert_eq!(shape_count(), 12197, "frozen baseline profile shapes");
            assert_eq!(box_count(), 176270, "frozen baseline profile quads");
        }
    }

    /// 面方向码必须与 `mesher::Face::code()` 一致。
    #[test]
    fn shape_face_dirs_are_mesher_codes() {
        if !available() { return; }
        for state in [15180u32, 5474, 8666, 4926, 30, 7316, 4927, 6908] {
            for q in shape_of(state) {
                assert!((1..=6).contains(&q.dir), "state {state} 面方向码 {}", q.dir);
                assert!(q.axis() <= 2);
            }
        }
    }

    /// E127 钉值：cross（树苗）的 45° + rescale，4 角不再是 AABB。
    /// 见 `CuboidRotation.java:64-93` / `FaceInfo.java:15-20`。
    #[test]
    fn sapling_cross_is_rotated_45_degrees_with_rescale() {
        if !available() { return; }
        let shape = shape_of(30); // oak_sapling default
        assert_eq!(shape.len(), 4, "cross 两个零厚度元素 × 2 面");
        let north = shape.iter().find(|q| q.dir == 5).expect("cross north");
        let expected = [
            [15.2 / 16.0, 1.0, 0.8 / 16.0],
            [15.2 / 16.0, 0.0, 0.8 / 16.0],
            [0.8 / 16.0, 0.0, 15.2 / 16.0],
            [0.8 / 16.0, 1.0, 15.2 / 16.0],
        ];
        for (i, c) in north.corners.iter().enumerate() {
            for a in 0..3 {
                assert!((c[a] - expected[i][a]).abs() < 1e-3,
                        "cross 角 {i} 轴 {a}: {} != {}", c[a], expected[i][a]);
            }
        }
        assert_eq!(north.uvs[0], [0.0, 0.0]);
        assert_eq!(north.uvs[1], [0.0, 1.0]);
        assert_eq!(north.uvs[2], [1.0, 1.0]);
        assert_eq!(north.uvs[3], [1.0, 0.0]);
    }

    /// E127 钉值：墙挂火把 z=-22.5°，up 面是倾斜四边形，UV 仍是 `[7,6,9,8]`。
    #[test]
    fn wall_torch_rotated_quad_keeps_its_uv_rectangle() {
        if !available() { return; }
        let shape = shape_of(4927); // wall_torch default (facing=north)
        let up = shape.iter().find(|q| q.dir == 4).expect("wall_torch 有 up 面");
        let ys: Vec<f32> = up.corners.iter().map(|c| c[1]).collect();
        assert!(ys[0] > ys[2] + 0.01, "z 轴旋转后 up 面必须倾斜: {ys:?}");
        assert!((up.uvs[0][0] - 7.0 / 16.0).abs() < 1e-4);
        assert!((up.uvs[0][1] - 6.0 / 16.0).abs() < 1e-4);
    }

    /// E127 钉值：告示牌 y=-67.5° 的 north 面法线变成 east（closestDirection）。
    #[test]
    fn rotated_sign_face_direction_is_recomputed() {
        if !available() { return; }
        let shape = shape_of(6914); // oak_sign rotation=3
        assert!(!shape.is_empty());
        assert!(shape.iter().any(|q| q.dir == 2),
                "sign rot_3 的斜面必须有 east 方向，实际 {:?}",
                shape.iter().map(|q| q.dir).collect::<Vec<_>>());
    }

    /// E127：face `rotation` 只循环位移 4 角 UV，不改变几何。
    #[test]
    fn face_uv_rotation_is_a_corner_permutation() {
        if !available() { return; }
        // rail 默认 state 的 down 面 uv [0,16,16,0]（反矩形）必须原样保留。
        let shape = shape_of(7316);
        let down = shape.iter().find(|q| q.dir == 3).expect("rail down");
        assert!((down.uvs[0][1] - 1.0).abs() < 1e-4);
        assert!((down.uvs[2][1] - 0.0).abs() < 1e-4);
    }

    /// E128：vanilla 模型级 y=90 是**负** 90°（`north→east`）。
    /// `powered_rail` state 2319 的 raised_ne 斜面在正 90° 下会给
    /// `[[0,17,16],[16,1,16],[16,1,0],[0,17,0]]`，vanilla 负角度应是
    /// `[[0,1,0],[16,17,0],[16,17,16],[0,1,16]]`（jshell 实测矩阵）。
    #[test]
    fn model_y_rotation_uses_vanilla_negative_angle() {
        if !available() { return; }
        let shape = shape_of(2319);
        assert!(!shape.is_empty(), "powered_rail y=90 必须有形状");
        let down = shape.iter().find(|q| q.dir == 3).expect("rail down");
        let expected = [
            [0.0, 1.0 / 16.0, 0.0],
            [1.0, 17.0 / 16.0, 0.0],
            [1.0, 17.0 / 16.0, 1.0],
            [0.0, 1.0 / 16.0, 1.0],
        ];
        for (i, c) in down.corners.iter().enumerate() {
            for a in 0..3 {
                assert!((c[a] - expected[i][a]).abs() < 1e-3,
                        "y=90 角 {i} 轴 {a}: {} != {}", c[a], expected[i][a]);
            }
        }
    }

    /// E128：`uvlock` 的 UV 反变换。`oak_stairs` state 5474 是
    /// `facing=north,half=bottom,shape=straight` 的 `{y:270,uvlock:true}`，
    /// 实测 UVLOCK_CODE (0,270) 的 down=R270 / up=R90。
    /// 未开 uvlock 时 down 面 4 角 UV 是 `[(0,0),(0,1),(1,1),(1,0)]`；
    /// 变换后应变成 `[(0,1),(1,1),(1,0),(0,0)]`（绕贴图中心 90°）。
    #[test]
    fn uvlock_rotates_the_face_uvs_without_moving_geometry() {
        if !available() { return; }
        let down = shape_of(5474).iter().find(|q| q.dir == 3).expect("stairs down");
        assert_eq!(down.uvs[0], [0.0, 1.0], "uvlock 后 down 角 0");
        assert_eq!(down.uvs[1], [1.0, 1.0], "uvlock 后 down 角 1");
        assert_eq!(down.uvs[2], [1.0, 0.0], "uvlock 后 down 角 2");
        assert_eq!(down.uvs[3], [0.0, 0.0], "uvlock 后 down 角 3");
        // 几何不因 uvlock 改变：down 面仍在 y=0。
        for c in down.corners {
            assert!((c[1] - 0.0).abs() < 1e-4, "uvlock 只改 UV，不改顶点");
        }
    }

    /// E129：`cullface` 落盘与分布。台阶（`oak_slab` 15180）的下半块
    /// 模型只有 down + 四侧声明了 cullface（**顶面没有** —— 它被上半块
    /// 位置覆盖，vanilla `slab` 模型就是如此），这条同时钉住
    /// 「pad u16 低字节 = cullface dir」的格式约定。
    #[test]
    fn cullface_is_stored_in_the_pad_low_byte() {
        if !available() { return; }
        let slab = shape_of(15180); // oak_slab
        assert_eq!(slab.len(), 6, "台阶 6 面");
        let culled: Vec<u8> = slab.iter().map(|q| q.cull).filter(|c| *c != 0).collect();
        assert_eq!(culled.len(), 5, "台阶应有 5 个带 cullface 的面，实际 {culled:?}");
        assert!(slab.iter().any(|q| q.dir == 4 && q.cull == 0),
                "台阶顶面（dir 4）不该有 cullface");
        // 无 cullface 的面必须读成 0（交叉模型 cross 全部为 0）。
        let cross = shape_of(30); // oak_sapling
        assert!(cross.iter().all(|q| q.cull == 0),
                "cross 模型没有 cullface，实际 {:?}",
                cross.iter().map(|q| q.cull).collect::<Vec<_>>());
        // 火把只有底面声明 cullface（`template_torch` 的 down 面）。
        let torch = shape_of(4926);
        assert_eq!(torch.iter().filter(|q| q.cull != 0).count(), 1,
                "火把只有底面带 cullface");
    }

    /// E129：`light_emission` 只落在真正自发光的方块上
    /// （`open_eyeblossom` 35718 / `firefly_bush` 35722，emission 15）。
    #[test]
    fn light_emission_is_present_only_on_emissive_blocks() {
        if !available() { return; }
        for state in [35718u32, 35722] {
            let shape = shape_of(state);
            assert!(!shape.is_empty(), "state {state} 必须有形状");
            assert!(shape.iter().any(|q| q.light == 15),
                    "state {state} 应有 emission 15，实际 {:?}",
                    shape.iter().map(|q| q.light).collect::<Vec<_>>());
        }
        // 普通方块不得带 emission。
        for state in [15180u32, 5474, 4926, 8666, 30] {
            assert!(shape_of(state).iter().all(|q| q.light == 0),
                    "state {state} 不应有 emission");
        }
    }

    /// 多盒方块必须真的产生面，且角都在该方块范围的合理邻域内。
    #[test]
    fn explicit_quads_translate_to_the_cell() {
        if !available() { return; }
        let base = [8usize, 0, 8];
        for state in [15180u32, 5474, 8666, 4926, 30] {
            let quads = shape_quads(state, base);
            assert!(!quads.is_empty(), "state {state} 必须产出几何");
            for q in &quads {
                assert!((1..=6).contains(&q.dir));
                for c in q.corners {
                    for (i, v) in c.iter().enumerate() {
                        let lo = base[i] as f32;
                        assert!(*v >= lo - 0.5 && *v <= lo + 1.5,
                                "角轴 {i} 越界: {v} 不在 [{},{}]", lo - 0.5, lo + 1.5);
                    }
                }
            }
        }
    }

    /// 台阶侧面 UV 仍只有半张图（`[0,8,16,16]`）。
    #[test]
    fn slab_side_faces_use_a_half_texture_uv() {
        if !available() { return; }
        let side = shape_of(15180).iter()
            .find(|q| q.dir == 5 || q.dir == 6).expect("台阶有南北侧面");
        assert!((side.uvs[0][1] - 0.5).abs() < 1e-4, "v0 = 8/16");
        assert!((side.uvs[2][1] - 1.0).abs() < 1e-4, "v1 = 16/16");
    }

    /// E132: `multipart` entries must **stack**. A fence connected on all four
    /// sides carries the post plus four arms; an isolated post is just the
    /// centre column.
    #[test]
    fn multipart_refs_are_merged_not_truncated() {
        if !available() { return; }
        // `oak_fence`: states 8635..8666 (32), all-connections first,
        // none-connections last.
        let all_ways = shape_of(8635).len();
        let isolated = shape_of(8666).len();
        assert!(all_ways > isolated * 3,
                "4-way fence ({all_ways}) must carry far more quads than an                  isolated post ({isolated})");

        // Glass panes behave the same way.
        let pane_all = shape_of(10034).len();
        let pane_single = shape_of(10065).len();
        assert!(pane_all > pane_single,
                "4-way pane ({pane_all}) vs single ({pane_single})");

        // A plain cube stays on the greedy path (NO_SHAPE).
        assert_eq!(shape_id(1), NO_SHAPE, "stone must stay a greedy cube");
        assert_eq!(shape_id(9), NO_SHAPE, "dirt must stay a greedy cube");
    }

}
