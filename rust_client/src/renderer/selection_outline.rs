//! Native 26.3 block selection line geometry from exact OUTLINE AABBs.

use crate::client::GameMode;
use crate::renderer::picking::{Aabb, PickResult};

#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct OutlineVertex {
    /// Segment endpoints in block-local coordinates.
    pub start: [f32; 3],
    pub end: [f32; 3],
    pub origin: [i32; 3],
    /// 0..3: start+, end+, end-, start- in the Native line shader orientation.
    pub corner: u32,
    pub screen_size: [f32; 2],
    pub line_width: f32,
}

/// Emit the same merged boundary segments as Native VoxelShape.forAllEdges.
/// The NPS1 AABBs are rasterized into their shared coordinate grid first, so
/// shared faces and internal seams do not become visible lines.
pub fn native_line_width(window_width: u32) -> f32 {
    (window_width as f32 / 1920.0 * 2.5).max(2.5)
}

pub fn vertices(
    boxes: &[Aabb],
    origin: [i32; 3],
    screen_size: [u32; 2],
) -> Option<Vec<OutlineVertex>> {
    let edges = native_edges(boxes)?;
    let size = [screen_size[0].max(1) as f32, screen_size[1].max(1) as f32];
    let width = native_line_width(screen_size[0].max(1));
    let mut out = Vec::with_capacity(edges.len() * 6);
    for (start, end) in edges {
        let start = start.map(|v| v as f32);
        let end = end.map(|v| v as f32);
        if start.iter().chain(end.iter()).any(|v| !v.is_finite()) {
                return None;
        }
        for corner in [0, 1, 2, 0, 2, 3] {
            out.push(OutlineVertex { start, end, origin, corner, screen_size: size, line_width: width });
        }
    }
    Some(out)
}

/// Selection is only shown for modes whose Native gate is represented here.
/// Adventure's held-item predicates and spectator's per-block interactability
/// are not available in the client data model, so those modes fail closed.
pub fn should_display(
    mode: Option<GameMode>,
    hit: PickResult,
    playing: bool,
    hud_visible: bool,
    screen_open: bool,
) -> bool {
    playing
        && hud_visible
        && !screen_open
        && matches!(mode, Some(GameMode::Survival | GameMode::Creative))
        && matches!(hit, PickResult::Exact(_))
}

fn native_edges(boxes: &[Aabb]) -> Option<Vec<([f64; 3], [f64; 3])>> {
    if boxes.is_empty() {
        return Some(Vec::new());
    }
    let coords: [Vec<f64>; 3] = std::array::from_fn(|axis| {
        let mut values = boxes.iter().flat_map(|b| [b.min[axis], b.max[axis]]).collect::<Vec<_>>();
        values.sort_by(f64::total_cmp);
        values.dedup_by(|a, b| *a == *b);
        values
    });
    if coords.iter().any(|axis| axis.len() < 2 || axis.len() > 129) {
        return None;
    }
    let dims = [coords[0].len() - 1, coords[1].len() - 1, coords[2].len() - 1];
    let cells = dims[0].checked_mul(dims[1])?.checked_mul(dims[2])?;
    // Native collision shapes are small grids. Refuse a malformed/unsupported
    // shape instead of allocating an unbounded dense voxel table.
    if cells > 131_072 {
        return None;
    }
    let index = |x: usize, y: usize, z: usize| (x * dims[1] + y) * dims[2] + z;
    let mut full = vec![false; cells];
    for b in boxes {
        let mut lo = [0; 3];
        let mut hi = [0; 3];
        for axis in 0..3 {
            lo[axis] = coords[axis].binary_search_by(|v| v.total_cmp(&b.min[axis])).ok()?;
            hi[axis] = coords[axis].binary_search_by(|v| v.total_cmp(&b.max[axis])).ok()?;
            if lo[axis] >= hi[axis] {
                return None;
            }
        }
        for x in lo[0]..hi[0] {
            for y in lo[1]..hi[1] {
                for z in lo[2]..hi[2] {
                    full[index(x, y, z)] = true;
                }
            }
        }
    }

    let is_full = |cell: [isize; 3]| -> bool {
        if (0..3).any(|a| cell[a] < 0 || cell[a] >= dims[a] as isize) {
            return false;
        }
        full[index(cell[0] as usize, cell[1] as usize, cell[2] as usize)]
    };
    let mut edges = Vec::new();
    for axis in 0..3 {
        let p = (axis + 1) % 3;
        let q = (axis + 2) % 3;
        for pi in 0..=dims[p] {
            for qi in 0..=dims[q] {
                let mut run_start = None;
                for along in 0..dims[axis] {
                    let mut count = 0;
                    let mut parity = 0;
                    for dp in 0..2 {
                        for dq in 0..2 {
                            let mut cell = [0isize; 3];
                            cell[axis] = along as isize;
                            cell[p] = pi as isize + dp as isize - 1;
                            cell[q] = qi as isize + dq as isize - 1;
                            if is_full(cell) {
                                count += 1;
                                parity ^= dp ^ dq;
                            }
                        }
                    }
                    // DiscreteVoxelShape.forAllAxisEdges(..., true): a 1/3
                    // occupancy boundary, or the even-parity 2-cell corner.
                    let edge = count == 1 || count == 3 || (count == 2 && parity == 0);
                    if edge {
                        run_start.get_or_insert(along);
                    } else if let Some(start) = run_start.take() {
                        edges.push(edge_points(axis, p, q, start, along, pi, qi, &coords));
                    }
                }
                if let Some(start) = run_start {
                    edges.push(edge_points(axis, p, q, start, dims[axis], pi, qi, &coords));
                }
            }
        }
    }
    Some(edges)
}

fn edge_points(
    axis: usize,
    p: usize,
    q: usize,
    start: usize,
    end: usize,
    pi: usize,
    qi: usize,
    coords: &[Vec<f64>; 3],
) -> ([f64; 3], [f64; 3]) {
    let mut a = [0.0; 3];
    let mut b = [0.0; 3];
    a[axis] = coords[axis][start];
    b[axis] = coords[axis][end];
    a[p] = coords[p][pi];
    b[p] = coords[p][pi];
    a[q] = coords[q][qi];
    b[q] = coords[q][qi];
    (a, b)
}

pub fn camera_relative(vertex: OutlineVertex, camera_block: [i32; 3], camera_pos: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let relative = |point: [f32; 3]| {
        std::array::from_fn(|axis| (vertex.origin[axis] - camera_block[axis]) as f32 + point[axis] - camera_pos[axis])
    };
    (relative(vertex.start), relative(vertex.end))
}

/// Clip a camera-space segment to the near plane before projecting the Native
/// screen-space line expansion. `near` is a positive camera-space distance.
pub fn clip_near_segment(mut a: [f32; 3], mut b: [f32; 3], near: f32) -> Option<([f32; 3], [f32; 3])> {
    let a_inside = a[2] >= near;
    let b_inside = b[2] >= near;
    if !a_inside && !b_inside {
        return None;
    }
    if a_inside != b_inside {
        let t = (near - a[2]) / (b[2] - a[2]);
        let intersection = std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t);
        if a_inside { b = intersection; } else { a = intersection; }
    }
    Some((a, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aabb(min: [f64; 3], max: [f64; 3]) -> Aabb { Aabb { min, max } }

    fn expand_clip_segment(a: [f32; 4], b: [f32; 4], offset: [f32; 2]) -> [[f32; 4]; 4] {
        let point = |p: [f32; 4], side: f32| {
            [
                p[0] + offset[0] * side * p[3],
                p[1] + offset[1] * side * p[3],
                p[2],
                p[3],
            ]
        };
        [point(a, 1.0), point(b, 1.0), point(b, -1.0), point(a, -1.0)]
    }

    fn clip_polygon_to_near(points: &[[f32; 4]]) -> Vec<[f32; 4]> {
        let mut clipped = Vec::new();
        for i in 0..points.len() {
            let a = points[i];
            let b = points[(i + 1) % points.len()];
            let a_in = a[2] >= 0.0;
            let b_in = b[2] >= 0.0;
            if a_in {
                clipped.push(a);
            }
            if a_in != b_in {
                let t = a[2] / (a[2] - b[2]);
                clipped.push(std::array::from_fn(|axis| a[axis] + (b[axis] - a[axis]) * t));
            }
        }
        clipped
    }

    fn clip_segment_to_near(mut a: [f32; 4], mut b: [f32; 4]) -> Option<([f32; 4], [f32; 4])> {
        let a_in = a[2] >= 0.0;
        let b_in = b[2] >= 0.0;
        if !a_in && !b_in {
            return None;
        }
        if a_in != b_in {
            let t = a[2] / (a[2] - b[2]);
            let intersection = std::array::from_fn(|axis| a[axis] + (b[axis] - a[axis]) * t);
            if a_in { b = intersection; } else { a = intersection; }
        }
        Some((a, b))
    }

    #[test]
    fn native_union_edges_remove_shared_aabb_seams_and_keep_stair_edges() {
        let adjacent = [aabb([0.0; 3], [1.0; 3]), aabb([1.0, 0.0, 0.0], [2.0, 1.0, 1.0])];
        let lines = native_edges(&adjacent).unwrap();
        assert_eq!(lines.len(), 12, "two adjacent boxes render the 12 edges of their union");
        assert!(lines.iter().all(|(a, b)| a[0] != 1.0 && b[0] != 1.0), "the shared plane is not outlined");

        let stair = [aabb([0.0, 0.0, 0.0], [1.0, 0.5, 1.0]), aabb([0.0, 0.5, 0.5], [1.0, 1.0, 1.0])];
        let stair_edges = native_edges(&stair).unwrap();
        assert!(stair_edges.iter().any(|(a, b)| {
            a[0] == 0.0 && b[0] == 0.0 && a[2] == 0.5 && b[2] == 0.5 && a[1] == 0.5 && b[1] == 1.0
        }), "the actual step boundary remains visible");
    }

    #[test]
    fn selection_visibility_fails_closed_for_unsupported_hits_modes_and_screens() {
        let hit = PickResult::Exact(crate::renderer::picking::BlockHit {
            world: [1.5, 2.0, 3.5], block: [1, 2, 3],
            face: crate::renderer::picking::Face::Up, inside: false,
        });
        assert!(should_display(Some(GameMode::Survival), hit, true, true, false));
        assert!(should_display(Some(GameMode::Creative), hit, true, true, false));
        assert!(!should_display(Some(GameMode::Adventure), hit, true, true, false));
        assert!(!should_display(Some(GameMode::Spectator), hit, true, true, false));
        assert!(!should_display(Some(GameMode::Survival), PickResult::Miss, true, true, false));
        assert!(!should_display(Some(GameMode::Survival), hit, true, false, false));
        assert!(!should_display(Some(GameMode::Survival), hit, false, true, false));
        assert!(!should_display(Some(GameMode::Survival), hit, true, true, true));
    }

    #[test]
    fn vertices_keep_world_block_and_camera_relative_transform_separate() {
        let verts = vertices(&[aabb([0.25, 0.0, 0.5], [0.75, 1.0, 1.0])], [18, 65, -3], [1024, 768]).unwrap();
        assert!(!verts.is_empty());
        assert!(verts.iter().all(|v| v.origin == [18, 65, -3]));
        let (start, end) = camera_relative(verts[0], [16, 64, -16], [0.5, 0.25, 1.0]);
        assert_eq!(start, [2.0 + verts[0].start[0] - 0.5, 1.0 + verts[0].start[1] - 0.25, 13.0 + verts[0].start[2] - 1.0]);
        assert_eq!(end, [2.0 + verts[0].end[0] - 0.5, 1.0 + verts[0].end[1] - 0.25, 13.0 + verts[0].end[2] - 1.0]);
        assert_eq!(verts.len() % 6, 0);
    }

    #[test]
    fn native_width_and_near_clip_match_screen_space_contract() {
        assert_eq!(native_line_width(1024), 2.5);
        assert_eq!(native_line_width(1920), 2.5);
        assert_eq!(native_line_width(3840), 5.0);
        let (near_start, end) = clip_near_segment([0.0, 0.0, 0.01], [1.0, 0.0, 1.0], 0.05).unwrap();
        assert!((near_start[0] - 0.04040404).abs() < 1.0e-6);
        assert!((near_start[2] - 0.05).abs() < 1.0e-6);
        assert_eq!(end, [1.0, 0.0, 1.0]);
        assert_eq!(clip_near_segment([0.0, 0.0, 0.01], [1.0, 0.0, 0.02], 0.05), None);
    }

    #[test]
    fn clipping_before_screen_expansion_matches_native_expand_then_clip() {
        let start = [-0.2, 0.1, -0.1, 0.4];
        let end = [0.6, -0.2, 0.5, 1.0];
        let offset = [0.015, 0.025];
        let native = clip_polygon_to_near(&expand_clip_segment(start, end, offset));
        let (clipped_start, clipped_end) = clip_segment_to_near(start, end).unwrap();
        let ours = expand_clip_segment(clipped_start, clipped_end, offset);
        assert_eq!(native.len(), ours.len());
        for (native, ours) in native.iter().zip(ours) {
            for axis in 0..4 {
                assert!((native[axis] - ours[axis]).abs() < 1.0e-6);
            }
        }
        assert!(clip_segment_to_near([-0.2, 0.1, -0.4, 0.4], [0.6, -0.2, -0.1, 1.0]).is_none());
    }
}
