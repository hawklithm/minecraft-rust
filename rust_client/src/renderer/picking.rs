//! Native 26.3 block-outline ray picking from the generated NPS1 state cache.
//!
//! The cache is intentionally conservative: only rows marked state-local are
//! exact. Context-dependent rows remain a separately typed compatibility case.

use std::ops::Range;
use std::sync::{Mutex, OnceLock};

const CACHE_BYTES: &[u8] = include_bytes!("../../data/pick_shapes_26_3.nps");
const PROTOCOL: u32 = 777;
const STATE_COUNT: u32 = 35_723;
const MAX_SHAPES: usize = 35_723;
const MAX_BOXES_PER_SHAPE: usize = 256;
const MAX_TOTAL_BOXES: usize = 65_536;
const OUTLINE_EXACT: u8 = 1;
const INTERACTION_EXACT: u8 = 1 << 6;
const UNSUPPORTED_OUTLINE: u8 = 0b0011_1110;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

#[cfg(test)]
mod entity_target_tests {
    use super::*;
    use crate::world::ClientEntity;

    // Pinned 26.3 EntityTypeIds: endermite=43, ender_dragon=44, interaction=70, player=159.
    const PLAYER: u32 = 159;
    const ENDERMITE: u32 = 43;
    const ENDER_DRAGON: u32 = 44;
    const INTERACTION: u32 = 70;

    #[test]
    fn ray_aabb_rejects_misses_parallel_axes_and_invalid_bounds() {
        assert_eq!(ray_aabb_fraction([0.0, 0.0, 0.0], [0.0, 0.0, 4.0], [-1.0, -1.0, 1.0], [1.0, 1.0, 3.0]), Some(0.25));
        assert_eq!(ray_aabb_fraction([2.0, 0.0, 0.0], [2.0, 0.0, 4.0], [-1.0; 3], [1.0, 1.0, 3.0]), None);
        assert_eq!(ray_aabb_fraction([0.0, 0.0, 0.0], [0.0, 0.0, 4.0], [0.0, -1.0, 2.0], [1.0, 1.0, 3.0]), Some(0.5));
        assert_eq!(ray_aabb_fraction([0.0, 0.0, 0.0], [0.0, 0.0, 4.0], [0.0, 0.0, 2.0], [0.0, 1.0, 3.0]), None);
        assert_eq!(ray_aabb_fraction([0.0, 0.0, 0.0], [f64::NAN, 0.0, 4.0], [-1.0; 3], [1.0; 3]), None);
    }

    #[test]
    fn entity_pick_chooses_nearest_on_ray_skips_local_and_enforces_reach() {
        let entities = [
            ClientEntity { id: 7, kind: PLAYER, x: 0.0, y: 0.0, z: 0.5 }, // local
            ClientEntity { id: 9, kind: PLAYER, x: 0.0, y: 0.0, z: 2.5 },
            ClientEntity { id: 10, kind: PLAYER, x: 0.0, y: 0.0, z: 4.5 },
            ClientEntity { id: 11, kind: PLAYER, x: 5.0, y: 0.0, z: 1.0 },
        ];
        let hit = pick_entity([0.0, 1.0, 0.0], [0.0, 1.0, 6.0], entities, 7, 3.0).unwrap();
        assert_eq!(hit.entity_id, 9);
        // Registry dimensions are f32 (0.6f), so the half-width carries its
        // native float rounding into this f64 intersection distance.
        assert!((hit.distance - 2.2).abs() < 1e-7);
        assert!((hit.position[0]).abs() < 1e-12 && (hit.position[1] - 1.0).abs() < 1e-12);
        assert!((hit.position[2] - 2.2).abs() < 1e-7);
    }

    #[test]
    fn exact_block_occludes_farther_entity_but_entity_in_front_wins() {
        let block = PickResult::Exact(BlockHit { world: [0.0, 1.0, 3.0], block: [0, 1, 3], face: Face::North, inside: false });
        let entity = EntityHit { entity_id: 9, position: [0.0, 1.0, 2.0], entity_position: [0.0, 0.0, 2.0], distance: 2.0 };
        assert!(matches!(choose_target(block, Some(entity), [0.0, 1.0, 0.0]), TargetResult::Entity(_)));
        let behind = EntityHit { distance: 4.0, ..entity };
        assert!(matches!(choose_target(block, Some(behind), [0.0, 1.0, 0.0]), TargetResult::Block(PickResult::Exact(_))));
        assert!(matches!(choose_target(PickResult::Miss, Some(entity), [0.0; 3]), TargetResult::Entity(_)));
    }

    #[test]
    fn registered_default_dimensions_drive_small_and_large_entity_hits() {
        let small = ClientEntity { id: 21, kind: ENDERMITE, x: 0.0, y: 0.0, z: 2.0 };
        // The old generic proxy reached x=0.3; endermite's registry width is 0.4.
        assert!(pick_entity([0.25, 0.15, 0.0], [0.25, 0.15, 4.0], [small], 7, 3.0).is_none());
        assert_eq!(pick_entity([0.19, 0.15, 0.0], [0.19, 0.15, 4.0], [small], 7, 3.0).unwrap().entity_id, 21);

        let large = ClientEntity { id: 22, kind: ENDER_DRAGON, x: 0.0, y: 0.0, z: 0.0 };
        // The 16-wide registered dragon box reaches a ray outside the old proxy.
        assert_eq!(pick_entity([10.0, 1.0, 0.0], [0.0, 1.0, 0.0], [large], 7, 3.0).unwrap().entity_id, 22);
    }

    #[test]
    fn unknown_and_zero_dimension_types_are_not_guessed_as_targets() {
        let unknown = ClientEntity { id: 30, kind: u32::MAX, x: 0.0, y: 0.0, z: 2.0 };
        let zero_size = ClientEntity { id: 31, kind: INTERACTION, x: 0.0, y: 0.0, z: 2.0 };
        assert!(pick_entity([0.0, 1.0, 0.0], [0.0, 1.0, 4.0], [unknown, zero_size], 7, 3.0).is_none());
    }

    #[test]
    fn default_dimensions_keep_reach_and_exact_block_occlusion() {
        let player = ClientEntity { id: 40, kind: PLAYER, x: 0.0, y: 0.0, z: 3.0 };
        let hit = pick_entity([0.0, 1.0, 0.0], [0.0, 1.0, 6.0], [player], 7, 3.0).unwrap();
        let block = PickResult::Exact(BlockHit { world: [0.0, 1.0, 2.5], block: [0, 1, 2], face: Face::North, inside: false });
        assert!(matches!(choose_target(block, Some(hit), [0.0, 1.0, 0.0]), TargetResult::Block(_)));
        assert!(pick_entity([0.0, 1.0, 0.0], [0.0, 1.0, 6.0], [player], 7, 2.69).is_none());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Face {
    Down = 0,
    Up = 1,
    North = 2,
    South = 3,
    West = 4,
    East = 5,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlockHit {
    pub world: [f64; 3],
    pub block: [i32; 3],
    pub face: Face,
    pub inside: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LegacyQuality(u8);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PickResult {
    Exact(BlockHit),
    LegacyApproximate { state: u32, quality: LegacyQuality },
    Miss,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TargetResult {
    Entity(EntityHit),
    Block(PickResult),
    /// A block is visible, but local-entity identity or the entity table was
    /// unavailable, so entity occlusion could not be ruled out.
    UncertainBlock(PickResult),
    Miss,
}

pub fn choose_target(block: PickResult, entity: Option<EntityHit>, from: [f64; 3]) -> TargetResult {
    match block {
        PickResult::LegacyApproximate { .. } => TargetResult::Block(block),
        PickResult::Exact(hit) => {
            let block_distance = ((0..3).map(|i| (hit.world[i] - from[i]).powi(2)).sum::<f64>()).sqrt();
            entity.filter(|candidate| candidate.distance < block_distance)
                .map_or(TargetResult::Block(block), TargetResult::Entity)
        }
        PickResult::Miss => entity.map_or(TargetResult::Miss, TargetResult::Entity),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EntityHit {
    pub entity_id: u32,
    pub position: [f64; 3],
    pub entity_position: [f64; 3],
    pub distance: f64,
}

/// Intersects a finite segment with one entity AABB and returns its first hit
/// as a segment fraction. This helper models only an axis-aligned box.
pub fn ray_aabb_fraction(
    from: [f64; 3], to: [f64; 3], min: [f64; 3], max: [f64; 3],
) -> Option<f64> {
    if (0..3).any(|i| !from[i].is_finite() || !to[i].is_finite()
        || !min[i].is_finite() || !max[i].is_finite() || min[i] >= max[i]) {
        return None;
    }
    let mut enter: f64 = 0.0;
    let mut exit: f64 = 1.0;
    for axis in 0..3 {
        let delta = to[axis] - from[axis];
        if delta.abs() <= f64::EPSILON {
            if from[axis] < min[axis] || from[axis] > max[axis] { return None; }
            continue;
        }
        let mut a = (min[axis] - from[axis]) / delta;
        let mut b = (max[axis] - from[axis]) / delta;
        if a > b { std::mem::swap(&mut a, &mut b); }
        enter = enter.max(a);
        exit = exit.min(b);
        if enter > exit { return None; }
    }
    (exit >= 0.0 && enter <= 1.0).then_some(enter.clamp(0.0, 1.0))
}

/// Pick against the registered default dimensions for each entity type. This
/// does not account for instance-specific dimensions, pickability, or pick radius.
pub fn pick_entity(
    from: [f64; 3], to: [f64; 3], entities: impl IntoIterator<Item = crate::world::ClientEntity>,
    ignored_id: u32, max_distance: f64,
) -> Option<EntityHit> {
    if !max_distance.is_finite() || max_distance < 0.0 { return None; }
    let segment_length = ((0..3).map(|i| (to[i] - from[i]).powi(2)).sum::<f64>()).sqrt();
    if !segment_length.is_finite() || segment_length <= f64::EPSILON { return None; }
    entities.into_iter().filter(|e| e.id != ignored_id).filter_map(|entity| {
        let pos = [entity.x, entity.y, entity.z];
        if pos.iter().any(|v| !v.is_finite()) { return None; }
        let (width, height) = rust_server::entity_dimensions_by_id(entity.kind)?;
        let width = width as f64;
        let height = height as f64;
        if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
            return None;
        }
        let half_width = width * 0.5;
        let min = [entity.x - half_width, entity.y, entity.z - half_width];
        let max = [entity.x + half_width, entity.y + height, entity.z + half_width];
        let fraction = ray_aabb_fraction(from, to, min, max)?;
        let distance = fraction * segment_length;
        if distance > max_distance { return None; }
        Some(EntityHit {
            entity_id: entity.id,
            position: std::array::from_fn(|i| from[i] + (to[i] - from[i]) * fraction),
            entity_position: pos,
            distance,
        })
    }).min_by(|a, b| a.distance.total_cmp(&b.distance).then(a.entity_id.cmp(&b.entity_id)))
}

#[derive(Debug, Clone, Copy)]
struct StateShape {
    outline: u32,
    interaction: u32,
    flags: u8,
}

#[derive(Debug, Clone)]
struct ShapeTable {
    boxes: Vec<Aabb>,
    shape_ranges: Vec<Range<usize>>,
}

#[derive(Debug, Clone)]
pub struct PickCache {
    states: Vec<StateShape>,
    shapes: ShapeTable,
}

impl PickCache {
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let mut r = Reader { bytes, at: 0 };
        if r.take(4)? != b"NPS1" {
            return Err("bad NPS1 magic".into());
        }
        let protocol = r.u32()?;
        let state_count = r.u32()?;
        let shape_count = r.u32()? as usize;
        if protocol != PROTOCOL {
            return Err(format!("unsupported pick protocol {protocol}"));
        }
        if state_count != STATE_COUNT {
            return Err(format!("state count {state_count}, expected {STATE_COUNT}"));
        }
        if shape_count == 0 || shape_count > MAX_SHAPES {
            return Err(format!("invalid shape count {shape_count}"));
        }
        let mut states = Vec::with_capacity(state_count as usize);
        for state_id in 0..state_count {
            let outline = r.u32()?;
            let interaction = r.u32()?;
            let flags = r.u8()?;
            let exact = flags & OUTLINE_EXACT != 0;
            let unsupported = flags & UNSUPPORTED_OUTLINE != 0;
            if flags & 0x80 != 0 || exact == unsupported || flags & INTERACTION_EXACT == 0 {
                return Err(format!("invalid state flags at {state_id}: {flags:#04x}"));
            }
            states.push(StateShape {
                outline,
                interaction,
                flags,
            });
        }
        let mut boxes = Vec::new();
        let mut shape_ranges = Vec::with_capacity(shape_count);
        for shape_id in 0..shape_count {
            let count = r.u32()? as usize;
            if count > MAX_BOXES_PER_SHAPE {
                return Err(format!("shape {shape_id} has too many boxes: {count}"));
            }
            if boxes
                .len()
                .checked_add(count)
                .is_none_or(|total| total > MAX_TOTAL_BOXES)
            {
                return Err("NPS1 total box limit exceeded".into());
            }
            let start = boxes.len();
            for _ in 0..count {
                let min = [r.f64()?, r.f64()?, r.f64()?];
                let max = [r.f64()?, r.f64()?, r.f64()?];
                if (0..3).any(|i| !min[i].is_finite() || !max[i].is_finite() || min[i] >= max[i]) {
                    return Err(format!("invalid bounds in shape {shape_id}"));
                }
                boxes.push(Aabb { min, max });
            }
            shape_ranges.push(start..boxes.len());
        }
        if r.at != bytes.len() {
            return Err(format!("trailing bytes: {}", bytes.len() - r.at));
        }
        for (state_id, state) in states.iter().enumerate() {
            if state.outline as usize >= shape_count || state.interaction as usize >= shape_count {
                return Err(format!("shape reference out of range at state {state_id}"));
            }
        }
        Ok(Self {
            states,
            shapes: ShapeTable {
                boxes,
                shape_ranges,
            },
        })
    }

    pub fn embedded() -> Result<&'static Self, String> {
        static CACHE: OnceLock<Result<PickCache, String>> = OnceLock::new();
        CACHE
            .get_or_init(|| Self::parse(CACHE_BYTES))
            .as_ref()
            .map_err(|error| error.clone())
    }

    fn shape(&self, id: u32) -> &[Aabb] {
        let range = &self.shapes.shape_ranges[id as usize];
        &self.shapes.boxes[range.clone()]
    }

    /// Exact Native OUTLINE geometry for a known block state; unsupported or
    /// out-of-range states deliberately have no drawable substitute.
    pub fn outline_shape(&self, state_id: u32) -> Option<&[Aabb]> {
        let state = self.state(state_id)?;
        (state.flags & OUTLINE_EXACT != 0).then(|| self.shape(state.outline))
    }

    fn state(&self, id: u32) -> Option<StateShape> {
        self.states.get(id as usize).copied()
    }
}

/// Cast the ordinary OUTLINE ray. Missing chunks are treated as unloaded air,
/// matching the existing client's world view; known cached empty shapes are
/// traversed normally (including water and lava).
pub fn pick(
    cache: &PickCache,
    from: [f64; 3],
    to: [f64; 3],
    mut state_at: impl FnMut(i32, i32, i32) -> Option<u32>,
) -> PickResult {
    let Some((cells, delta)) = dda_cells(from, to) else {
        return PickResult::Miss;
    };
    for cell in cells {
        let Some(state_id) = state_at(cell[0], cell[1], cell[2]) else {
            continue;
        };
        let Some(state) = cache.state(state_id) else {
            return PickResult::LegacyApproximate {
                state: state_id,
                quality: LegacyQuality(1 << 5),
            };
        };
        if state.flags & OUTLINE_EXACT == 0 {
            return PickResult::LegacyApproximate {
                state: state_id,
                quality: quality(state.flags),
            };
        }
        let hit = if state.flags & INTERACTION_EXACT != 0 {
            clip_with_interaction(
                cache.shape(state.outline),
                cache.shape(state.interaction),
                from,
                delta,
                cell,
            )
        } else {
            clip_shape(cache.shape(state.outline), from, delta, cell)
        };
        if let Some(hit) = hit {
            return PickResult::Exact(hit);
        }
    }
    PickResult::Miss
}

fn quality(flags: u8) -> LegacyQuality {
    LegacyQuality(flags)
}

fn distance2(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum()
}

fn clip_with_interaction(
    outline: &[Aabb],
    interaction: &[Aabb],
    from: [f64; 3],
    delta: [f64; 3],
    block: [i32; 3],
) -> Option<BlockHit> {
    let mut hit = clip_shape(outline, from, delta, block)?;
    if let Some(interaction_hit) = clip_shape(interaction, from, delta, block) {
        // Native keeps the outline location/block and overrides only direction.
        if distance2(from, interaction_hit.world) < distance2(from, hit.world) {
            hit.face = interaction_hit.face;
        }
    }
    Some(hit)
}

fn dda_cells(from: [f64; 3], to: [f64; 3]) -> Option<(Vec<[i32; 3]>, [f64; 3])> {
    if from == to {
        return None;
    }
    let ray = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    if ray.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let start: [f64; 3] = std::array::from_fn(|i| from[i] - ray[i] * 1.0e-7);
    let end: [f64; 3] = std::array::from_fn(|i| to[i] + ray[i] * 1.0e-7);
    let delta = [end[0] - start[0], end[1] - start[1], end[2] - start[2]];
    let mut cell: [i32; 3] = std::array::from_fn(|i| start[i].floor() as i32);
    let step: [i32; 3] = std::array::from_fn(|i| {
        if delta[i] > 0.0 {
            1
        } else if delta[i] < 0.0 {
            -1
        } else {
            0
        }
    });
    let mut t_delta = [f64::INFINITY; 3];
    let mut t_max = [f64::INFINITY; 3];
    for i in 0..3 {
        if step[i] != 0 {
            t_delta[i] = f64::from(step[i]) / delta[i];
            let fraction = start[i] - start[i].floor();
            t_max[i] = t_delta[i]
                * if step[i] > 0 {
                    1.0 - fraction
                } else {
                    fraction
                };
        }
    }
    let mut cells = Vec::with_capacity(16);
    loop {
        cells.push(cell);
        if t_max[0] > 1.0 && t_max[1] > 1.0 && t_max[2] > 1.0 {
            break;
        }
        // Strict native tie order: X/Y/Z exact tie advances Z; X/Y tie advances Y.
        if t_max[0] < t_max[1] {
            if t_max[0] < t_max[2] {
                cell[0] += step[0];
                t_max[0] += t_delta[0];
            } else {
                cell[2] += step[2];
                t_max[2] += t_delta[2];
            }
        } else if t_max[1] < t_max[2] {
            cell[1] += step[1];
            t_max[1] += t_delta[1];
        } else {
            cell[2] += step[2];
            t_max[2] += t_delta[2];
        }
    }
    Some((cells, ray))
}

fn clip_shape(
    boxes: &[Aabb],
    from: [f64; 3],
    delta: [f64; 3],
    block: [i32; 3],
) -> Option<BlockHit> {
    if boxes.is_empty() {
        return None;
    }
    if delta.iter().map(|v| v * v).sum::<f64>() < 1.0e-7 {
        return None;
    }
    let start: [f64; 3] = std::array::from_fn(|i| from[i] + delta[i] * 0.001);
    let local = [
        start[0] - block[0] as f64,
        start[1] - block[1] as f64,
        start[2] - block[2] as f64,
    ];
    if boxes
        .iter()
        .any(|b| (0..3).all(|i| local[i] >= b.min[i] && local[i] < b.max[i]))
    {
        let face = nearest_opposing_face(delta);
        return Some(BlockHit {
            world: start,
            block,
            face,
            inside: true,
        });
    }
    let mut best_t = 1.0;
    let mut best = None;
    for b in boxes {
        for (axis, face) in [
            (
                0,
                if delta[0] > 0.0 {
                    Face::West
                } else {
                    Face::East
                },
            ),
            (1, if delta[1] > 0.0 { Face::Down } else { Face::Up }),
            (
                2,
                if delta[2] > 0.0 {
                    Face::North
                } else {
                    Face::South
                },
            ),
        ] {
            let d = delta[axis];
            if d.abs() <= 1.0e-7 {
                continue;
            }
            let plane = block[axis] as f64 + if d > 0.0 { b.min[axis] } else { b.max[axis] };
            let t = (plane - from[axis]) / d;
            if t <= 0.0 || t >= best_t {
                continue;
            }
            let p = [
                from[0] + delta[0] * t,
                from[1] + delta[1] * t,
                from[2] + delta[2] * t,
            ];
            let u = (axis + 1) % 3;
            let v = (axis + 2) % 3;
            let bu = [b.min[u] + block[u] as f64, b.max[u] + block[u] as f64];
            let bv = [b.min[v] + block[v] as f64, b.max[v] + block[v] as f64];
            if p[u] <= bu[0] - 1e-7
                || p[u] >= bu[1] + 1e-7
                || p[v] <= bv[0] - 1e-7
                || p[v] >= bv[1] + 1e-7
            {
                continue;
            }
            best_t = t;
            best = Some(BlockHit {
                world: p,
                block,
                face,
                inside: false,
            });
        }
    }
    best
}

fn nearest_opposing_face(delta: [f64; 3]) -> Face {
    // Direction.getApproximateNearest casts components to f32 and scans enum
    // order DOWN,UP,NORTH,SOUTH,WEST,EAST using strict greater-than.
    let [x, y, z] = [delta[0] as f32, delta[1] as f32, delta[2] as f32];
    let mut best = Face::North;
    let mut score = f32::from_bits(1); // Java Float.MIN_VALUE, including subnormal inputs.
    for (face, dot) in [
        (Face::Down, -y),
        (Face::Up, y),
        (Face::North, -z),
        (Face::South, z),
        (Face::West, -x),
        (Face::East, x),
    ] {
        if dot > score {
            best = face;
            score = dot;
        }
    }
    match best {
        Face::Down => Face::Up,
        Face::Up => Face::Down,
        Face::North => Face::South,
        Face::South => Face::North,
        Face::West => Face::East,
        Face::East => Face::West,
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.at.checked_add(n).ok_or("NPS1 offset overflow")?;
        let out = self.bytes.get(self.at..end).ok_or("truncated NPS1 cache")?;
        self.at = end;
        Ok(out)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn f64(&mut self) -> Result<f64, String> {
        Ok(f64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
}

static REPORTED_LEGACY: OnceLock<Mutex<std::collections::HashSet<(u32, u8)>>> = OnceLock::new();
pub fn report_legacy_once(state: u32, quality: LegacyQuality) {
    let set = REPORTED_LEGACY.get_or_init(|| Mutex::new(std::collections::HashSet::new()));
    for (flag, label) in [
        (1 << 1, "position_dependent"),
        (1 << 2, "held_item_dependent"),
        (1 << 3, "block_entity_dependent"),
        (1 << 4, "unresolved_delegation"),
        (1 << 5, "unreviewed"),
    ] {
        if quality.0 & flag != 0
            && set
                .lock()
                .map(|mut s| s.insert((state, flag)))
                .unwrap_or(true)
        {
            eprintln!("[pick] legacy_approximate state={state} flags={:#04x} quality={label}; replace with a context-keyed native shape before claiming exact picking", quality.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const EDGE_FIXTURE: &str = include_str!("../../tests/fixtures/pick_geometry_26_3_edges.json");

    fn vec3_f64(value: &Value) -> [f64; 3] {
        let a = value.as_array().expect("vector array");
        [
            a[0].as_f64().unwrap(),
            a[1].as_f64().unwrap(),
            a[2].as_f64().unwrap(),
        ]
    }

    fn vec3_i32(value: &Value) -> [i32; 3] {
        let a = value.as_array().expect("position array");
        [
            a[0].as_i64().unwrap() as i32,
            a[1].as_i64().unwrap() as i32,
            a[2].as_i64().unwrap() as i32,
        ]
    }

    fn assert_native_result(case: &Value, hit: Option<BlockHit>) {
        let expected_miss = case["miss"].as_bool().unwrap();
        assert_eq!(hit.is_none(), expected_miss, "{}", case["case"]);
        if let Some(hit) = hit {
            assert_eq!(
                hit.block,
                vec3_i32(&case["hit_block_pos"]),
                "{}",
                case["case"]
            );
            let expected_face = case["face"].as_str().unwrap();
            let actual_face = match hit.face {
                Face::Down => "down",
                Face::Up => "up",
                Face::North => "north",
                Face::South => "south",
                Face::West => "west",
                Face::East => "east",
            };
            assert_eq!(actual_face, expected_face, "{}", case["case"]);
            assert_eq!(
                hit.inside,
                case["inside"].as_bool().unwrap(),
                "{}",
                case["case"]
            );
            let expected = vec3_f64(&case["world_hit"]);
            for i in 0..3 {
                let tolerance = 1.0e-12 + expected[i].abs() * f64::EPSILON * 4.0;
                assert!(
                    (hit.world[i] - expected[i]).abs() <= tolerance,
                    "{} world[{}]: got {}, expected {}",
                    case["case"],
                    i,
                    hit.world[i],
                    expected[i]
                );
            }
        }
    }

    #[test]
    fn native_26_3_edge_fixture_matches_production_pick_and_override() {
        let fixture: Value =
            serde_json::from_str(EDGE_FIXTURE).expect("pinned native fixture JSON");
        assert_eq!(fixture["case_count"].as_u64(), Some(79));
        let cache = PickCache::embedded().expect("NPS1 cache validated");
        let mut checked_exact_geometry = 0;
        let mut checked_override = 0;
        let mut checked_legacy = 0;
        let mut checked_fluid = 0;
        for case in fixture["cases"].as_array().unwrap() {
            let state_id = case["state_id"].as_u64().unwrap() as u32;
            let state = cache
                .state(state_id)
                .expect("oracle state in NPS1 registry");
            let from = vec3_f64(&case["from"]);
            let to = vec3_f64(&case["to"]);
            let pos = vec3_i32(&case["block_pos"]);
            if case["operation"].as_str() == Some("interaction_override") {
                // Use the production helper even for states whose normal context is unreviewed.
                let hit = clip_with_interaction(
                    cache.shape(state.outline),
                    cache.shape(state.interaction),
                    from,
                    [to[0] - from[0], to[1] - from[1], to[2] - from[2]],
                    pos,
                );
                assert_native_result(case, hit);
                checked_override += 1;
            } else if state.flags & OUTLINE_EXACT != 0 {
                let result = pick(cache, from, to, |x, y, z| {
                    if [x, y, z] == pos {
                        Some(state_id)
                    } else {
                        Some(0)
                    }
                });
                let hit = match result {
                    PickResult::Exact(hit) => Some(hit),
                    PickResult::Miss => None,
                    other => panic!("{} unexpected result {other:?}", case["case"]),
                };
                assert_native_result(case, hit);
                checked_exact_geometry += 1;
            } else {
                let result = pick(cache, from, to, |x, y, z| {
                    if [x, y, z] == pos {
                        Some(state_id)
                    } else {
                        Some(0)
                    }
                });
                match result {
                    PickResult::LegacyApproximate {
                        state: legacy_state,
                        quality,
                    } => {
                        assert_eq!(legacy_state, state_id, "{}", case["case"]);
                        assert_eq!(quality.0, state.flags, "{} full flags", case["case"]);
                    }
                    other => panic!(
                        "{} expected isolated legacy result, got {other:?}",
                        case["case"]
                    ),
                }
                checked_legacy += 1;
            }
        }
        for case in fixture["fluid_level_cases"].as_array().unwrap() {
            let state_id = case["state_id"].as_u64().unwrap() as u32;
            let pos = vec3_i32(&case["block_pos"]);
            let result = pick(
                cache,
                vec3_f64(&case["from"]),
                vec3_f64(&case["to"]),
                |x, y, z| {
                    if [x, y, z] == pos {
                        Some(state_id)
                    } else {
                        Some(0)
                    }
                },
            );
            assert!(matches!(result, PickResult::Miss), "{}", case["case"]);
            assert_eq!(case["miss"].as_bool(), Some(true));
            checked_fluid += 1;
        }
        assert_eq!(checked_exact_geometry, 37);
        assert_eq!(checked_override, 7);
        assert_eq!(checked_legacy, 3);
        assert_eq!(checked_fluid, 32);
        assert_eq!(
            checked_exact_geometry + checked_override + checked_legacy + checked_fluid,
            79
        );
    }

    #[test]
    fn official_native_fixtures_match_exact_pick_and_wire_coordinates() {
        let cache = PickCache::parse(CACHE_BYTES).expect("generated NPS1 cache");
        // Pinned fixture: trapped chest 12975, north face inset by 1/16.
        let hit = pick(
            &cache,
            [-3.5, 66.62, -2.0],
            [-3.5, 66.62, 1.0],
            |x, y, z| {
                if (x, y, z) == (-4, 66, -1) {
                    Some(12975)
                } else {
                    Some(0)
                }
            },
        );
        match hit {
            PickResult::Exact(h) => {
                assert_eq!(h.block, [-4, 66, -1]);
                assert_eq!(h.face, Face::North);
                assert!(!h.inside);
                assert!((h.world[2] - -0.9375).abs() < 1e-7);
            }
            other => panic!("expected exact chest hit, got {other:?}"),
        }
    }

    #[test]
    fn native_flat_picking_uses_absolute_y_through_y319() {
        use crate::world::{ChunkData, SectionData, World};
        let cache = PickCache::embedded().expect("NPS1 cache validated");
        let mut world = World::new();
        world.insert_chunk(ChunkData {
            x: 0,
            z: 0,
            min_y: -64,
            sections: (0..24)
                .map(|_| SectionData { blocks: vec![0; 4096], biomes: vec![0; 64] })
                .collect(),
            heightmaps: Vec::new(),
            sky_light: Vec::new(),
            block_light: Vec::new(),
            sky_y_mask: 0,
            block_y_mask: 0,
            empty_sky_y_mask: 0,
            empty_block_y_mask: 0,
        });
        assert!(world.set_block(8, -61, 8, 9)); // native flat grass
        assert!(world.set_block(8, 319, 8, 1));
        assert_eq!(world.block(8, 320, 8), None);
        let state_at = |x: i32, y: i32, z: i32| world.block(x, y, z);
        match pick(&cache, [8.5, -59.5, 8.5], [8.5, -63.5, 8.5], state_at) {
            PickResult::Exact(hit) => {
                assert_eq!(hit.block, [8, -61, 8]);
                assert_eq!(hit.face, Face::Up);
            }
            other => panic!("expected native flat grass hit, got {other:?}"),
        }
        match pick(&cache, [8.5, 323.0, 8.5], [8.5, 316.0, 8.5], state_at) {
            PickResult::Exact(hit) => assert_eq!(hit.block, [8, 319, 8]),
            other => panic!("expected native flat upper-block hit, got {other:?}"),
        }
    }

    #[test]
    fn cache_rejects_corrupt_header_records_and_bounds() {
        assert!(PickCache::parse(b"NPS1").is_err());
        assert!(PickCache::parse(&CACHE_BYTES[..CACHE_BYTES.len() - 1]).is_err());

        let mut corrupt = CACHE_BYTES.to_vec();
        corrupt.push(0);
        assert!(
            PickCache::parse(&corrupt).is_err(),
            "trailing byte accepted"
        );

        let mut corrupt = CACHE_BYTES.to_vec();
        corrupt[4..8].copy_from_slice(&(PROTOCOL + 1).to_le_bytes());
        assert!(
            PickCache::parse(&corrupt).is_err(),
            "wrong protocol accepted"
        );

        let mut corrupt = CACHE_BYTES.to_vec();
        corrupt[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(
            PickCache::parse(&corrupt).is_err(),
            "bad shape reference accepted"
        );

        let mut corrupt = CACHE_BYTES.to_vec();
        corrupt[24] |= 0x80;
        assert!(
            PickCache::parse(&corrupt).is_err(),
            "reserved flag accepted"
        );

        let mut corrupt = CACHE_BYTES.to_vec();
        let mut cursor = 16 + STATE_COUNT as usize * 9;
        let shape_count = u32::from_le_bytes(corrupt[12..16].try_into().unwrap()) as usize;
        let mut changed = false;
        for _ in 0..shape_count {
            let count =
                u32::from_le_bytes(corrupt[cursor..cursor + 4].try_into().unwrap()) as usize;
            if count != 0 {
                corrupt[cursor + 4..cursor + 12].copy_from_slice(&f64::NAN.to_le_bytes());
                changed = true;
                break;
            }
            cursor += 4 + count * 48;
        }
        assert!(changed, "NPS1 fixture needs a non-empty shape");
        assert!(
            PickCache::parse(&corrupt).is_err(),
            "non-finite shape bound accepted"
        );
    }
}
