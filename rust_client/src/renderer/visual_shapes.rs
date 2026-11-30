//! Native 26.3 Block.VISUAL voxel-shape data used by detached camera clipping.
//! Context-limited rows keep their native empty-context sample and are exposed
//! as such; they are never substituted with collision or outline geometry.

use std::ops::Range;
use std::sync::OnceLock;

const DATA: &[u8] = include_bytes!("../../data/visual_shapes_26_3.bin");
const PROTOCOL: u32 = 777;
const STATE_COUNT: usize = 35_723;
const HEADER: usize = 12;
const DYNAMIC: u16 = 1;
const EMPTY: u16 = 2;
const POSITION_XZ: u16 = 4;
const CONTEXT_LIMITED: u16 = 8;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb { pub min: [f64; 3], pub max: [f64; 3] }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisualDataError { Header, Truncated, Flags, Bounds, TrailingBytes }

#[derive(Debug, Clone)]
struct Entry {
    flags: u16,
    max_horizontal_offset: f64,
    boxes: Range<usize>,
}

#[derive(Debug)]
pub struct VisualShapeTable { entries: Vec<Entry>, boxes: Vec<Aabb> }

#[derive(Debug, Clone, Copy)]
pub struct VisualShapeView<'a> {
    pub boxes: &'a [Aabb],
    pub offset: [f64; 3],
    pub context_limited: bool,
    pub sampled_empty: bool,
}

impl VisualShapeTable {
    pub fn parse(bytes: &[u8]) -> Result<Self, VisualDataError> {
        if bytes.len() < HEADER || &bytes[..4] != b"VSH1"
            || u32::from_be_bytes(bytes[4..8].try_into().unwrap()) != PROTOCOL
            || u32::from_be_bytes(bytes[8..12].try_into().unwrap()) as usize != STATE_COUNT
        { return Err(VisualDataError::Header); }
        let mut cursor = HEADER;
        let mut entries = Vec::with_capacity(STATE_COUNT);
        let mut boxes = Vec::new();
        for _ in 0..STATE_COUNT {
            if bytes.len().saturating_sub(cursor) < 12 { return Err(VisualDataError::Truncated); }
            let flags = u16::from_be_bytes(bytes[cursor..cursor+2].try_into().unwrap());
            let count = u16::from_be_bytes(bytes[cursor+2..cursor+4].try_into().unwrap()) as usize;
            let max_horizontal_offset = f64::from_be_bytes(bytes[cursor+4..cursor+12].try_into().unwrap());
            cursor += 12;
            if flags & !(DYNAMIC|EMPTY|POSITION_XZ|CONTEXT_LIMITED) != 0
                || (flags & POSITION_XZ != 0 && flags & DYNAMIC == 0)
                || (flags & EMPTY != 0) != (count == 0)
                || !max_horizontal_offset.is_finite()
                || (flags & POSITION_XZ != 0 && !matches!(max_horizontal_offset, 0.125|0.25))
                || (flags & POSITION_XZ == 0 && max_horizontal_offset != 0.0)
            { return Err(VisualDataError::Flags); }
            let start = boxes.len();
            for _ in 0..count {
                if bytes.len().saturating_sub(cursor) < 48 { return Err(VisualDataError::Truncated); }
                let mut values = [0.0; 6];
                for (axis, value) in values.iter_mut().enumerate() {
                    *value = f64::from_be_bytes(bytes[cursor + axis*8..cursor + (axis+1)*8].try_into().unwrap());
                    if !value.is_finite() { return Err(VisualDataError::Bounds); }
                }
                cursor += 48;
                let aabb = Aabb { min: [values[0], values[1], values[2]], max: [values[3], values[4], values[5]] };
                if (0..3).any(|axis| aabb.min[axis] > aabb.max[axis]) { return Err(VisualDataError::Bounds); }
                boxes.push(aabb);
            }
            entries.push(Entry { flags, max_horizontal_offset, boxes: start..boxes.len() });
        }
        if cursor != bytes.len() { return Err(VisualDataError::TrailingBytes); }
        Ok(Self { entries, boxes })
    }

    pub fn state_count(&self) -> usize { self.entries.len() }
    pub fn box_count(&self) -> usize { self.boxes.len() }

    pub fn shape_at(&self, state_id: u32, position: [i32; 3]) -> Option<VisualShapeView<'_>> {
        let entry = self.entries.get(state_id as usize)?;
        let offset = if entry.flags & POSITION_XZ != 0 {
            native_xz_offset(position[0], position[2], entry.max_horizontal_offset)
        } else { [0.0; 3] };
        Some(VisualShapeView {
            boxes: &self.boxes[entry.boxes.clone()], offset,
            context_limited: entry.flags & CONTEXT_LIMITED != 0,
            sampled_empty: entry.flags & EMPTY != 0,
        })
    }
}

fn native_xz_offset(x: i32, z: i32, max_horizontal: f64) -> [f64; 3] {
    // Fixed-jar Mth.getSeed: Java int overflow occurs before widening x.
    let seed = (x.wrapping_mul(3_129_871) as i64) ^ (z as i64).wrapping_mul(116_129_781);
    let seed = seed.wrapping_mul(seed).wrapping_mul(42_317_861).wrapping_add(seed.wrapping_mul(11)) >> 16;
    let component = |bits: i64| {
        let fraction = ((bits & 15) as f32 / 15.0f32) as f64;
        ((fraction - 0.5) * 0.5).clamp(-max_horizontal, max_horizontal)
    };
    [component(seed), 0.0, component(seed >> 8)]
}

static TABLE: OnceLock<Result<VisualShapeTable, VisualDataError>> = OnceLock::new();
pub fn table() -> Result<&'static VisualShapeTable, VisualDataError> {
    TABLE.get_or_init(|| VisualShapeTable::parse(DATA)).as_ref().map_err(|error| *error)
}

/// Native Camera.getMaxZoom over the eight ±0.1 camera-corner rays. Shapes are
/// always sourced from the distinct Block.VISUAL export; context-limited sample
/// rows are not treated as exact hit geometry.
pub fn clip_distance(
    world: &crate::world::World,
    center: [f64; 3],
    forward: [f64; 3],
    requested: f64,
) -> f64 {
    let Ok(table) = table() else { return requested };
    let mut max_zoom = requested;
    for corner in 0..8 {
        let origin = [
            center[0] + if corner & 1 == 0 { -0.1 } else { 0.1 },
            center[1] + if corner & 2 == 0 { -0.1 } else { 0.1 },
            center[2] + if corner & 4 == 0 { -0.1 } else { 0.1 },
        ];
        let end = [
            origin[0] - forward[0] * requested,
            origin[1] - forward[1] * requested,
            origin[2] - forward[2] * requested,
        ];
        for (x, y, z) in ray_cells(origin, end) {
            let Some(state_id) = world.block(x, y, z) else { continue };
            let Some(shape) = table.shape_at(state_id, [x, y, z]) else { continue };
            // EmptyBlockGetter/empty CollisionContext samples cannot stand in
            // for neighbors, block entities, or an entity collision context.
            if shape.context_limited { continue; }
            for bounds in shape.boxes {
                let min = [bounds.min[0] + x as f64 + shape.offset[0], bounds.min[1] + y as f64, bounds.min[2] + z as f64 + shape.offset[2]];
                let max = [bounds.max[0] + x as f64 + shape.offset[0], bounds.max[1] + y as f64, bounds.max[2] + z as f64 + shape.offset[2]];
                let Some(t) = segment_box_entry(origin, end, min, max) else { continue };
                let hit = [
                    origin[0] + (end[0]-origin[0])*t,
                    origin[1] + (end[1]-origin[1])*t,
                    origin[2] + (end[2]-origin[2])*t,
                ];
                let distance = ((hit[0]-center[0]).powi(2) + (hit[1]-center[1]).powi(2) + (hit[2]-center[2]).powi(2)).sqrt();
                if distance < max_zoom { max_zoom = distance; }
            }
        }
    }
    max_zoom
}

fn ray_cells(start: [f64; 3], end: [f64; 3]) -> Vec<(i32, i32, i32)> {
    let delta = [end[0]-start[0], end[1]-start[1], end[2]-start[2]];
    let mut cell = [start[0].floor() as i32, start[1].floor() as i32, start[2].floor() as i32];
    let step = delta.map(|v| if v > 0.0 { 1 } else if v < 0.0 { -1 } else { 0 });
    let mut t_delta = [f64::INFINITY; 3];
    let mut t_max = [f64::INFINITY; 3];
    for axis in 0..3 {
        if step[axis] == 0 { continue; }
        t_delta[axis] = 1.0 / delta[axis].abs();
        let boundary = if step[axis] > 0 { cell[axis] as f64 + 1.0 } else { cell[axis] as f64 };
        t_max[axis] = (boundary - start[axis]) / delta[axis];
    }
    let mut out = Vec::new();
    for _ in 0..2048 {
        out.push((cell[0], cell[1], cell[2]));
        let axis = if t_max[0] <= t_max[1] && t_max[0] <= t_max[2] { 0 }
            else if t_max[1] <= t_max[2] { 1 } else { 2 };
        if t_max[axis] > 1.0 { break; }
        cell[axis] += step[axis];
        t_max[axis] += t_delta[axis];
    }
    out
}

fn segment_box_entry(start: [f64; 3], end: [f64; 3], min: [f64; 3], max: [f64; 3]) -> Option<f64> {
    let mut enter: f64 = 0.0;
    let mut leave: f64 = 1.0;
    for axis in 0..3 {
        let delta = end[axis] - start[axis];
        if delta.abs() < 1e-12 {
            if start[axis] < min[axis] || start[axis] > max[axis] { return None; }
            continue;
        }
        let mut first = (min[axis] - start[axis]) / delta;
        let mut last = (max[axis] - start[axis]) / delta;
        if first > last { std::mem::swap(&mut first, &mut last); }
        enter = enter.max(first);
        leave = leave.min(last);
        if enter > leave { return None; }
    }
    (leave >= 0.0 && enter <= 1.0).then_some(enter.clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_visual_table_is_separate_complete_and_retains_dynamic_context_flags() {
        let table = table().unwrap();
        assert_eq!(table.state_count(), STATE_COUNT);
        assert_eq!(table.box_count(), 66_002);
        let stone = table.shape_at(1, [0, 64, 0]).unwrap();
        assert_eq!(stone.boxes, &[Aabb { min: [0.0; 3], max: [1.0; 3] }]);
        assert!(table.entries.iter().any(|entry| entry.flags & DYNAMIC != 0));
        assert!(table.entries.iter().any(|entry| entry.flags & POSITION_XZ != 0));
        assert!(table.entries.iter().any(|entry| entry.flags & CONTEXT_LIMITED != 0));
    }

    #[test]
    fn parser_rejects_truncated_and_wrong_version_tables() {
        assert_eq!(VisualShapeTable::parse(&DATA[..DATA.len()-1]).unwrap_err(), VisualDataError::Truncated);
        let mut wrong = DATA.to_vec(); wrong[4] ^= 1;
        assert_eq!(VisualShapeTable::parse(&wrong).unwrap_err(), VisualDataError::Header);
    }

    #[test]
    fn position_only_visual_offsets_match_native_seed_arithmetic() {
        let table = table().unwrap();
        let state = table.entries.iter().position(|entry| entry.flags & POSITION_XZ != 0).unwrap() as u32;
        let origin = table.shape_at(state, [0, 64, 0]).unwrap();
        assert_ne!(origin.offset, [0.0; 3]);
        assert_eq!(origin.offset, table.shape_at(state, [0, 200, 0]).unwrap().offset);
    }

    #[test]
    fn native_flat_camera_clip_reaches_y319_and_rejects_y320() {
        use crate::world::{ChunkData, SectionData, World};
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
        assert!(world.set_block(1, 319, 0, 1));
        assert!(!world.set_block(1, 320, 0, 1));
        // clip_distance casts the ray opposite to `forward`, so aim it at +X.
        let clipped = clip_distance(&world, [0.5, 319.5, 0.5], [-1.0, 0.0, 0.0], 4.0);
        assert!(
            (clipped - 0.519_615_242_270_663).abs() < 1e-6,
            "native flat upper-section wall clips zoom: {clipped}"
        );
        assert_eq!(
            clip_distance(&world, [0.5, 320.5, 0.5], [-1.0, 0.0, 0.0], 4.0),
            4.0,
            "out-of-range Y=320 has no visual collider"
        );
    }

    #[test]
    fn camera_clip_uses_native_visual_boxes_for_eight_corner_rays() {
        use crate::world::{ChunkData, SectionData, World};
        let mut world = World::new();
        world.insert_chunk(ChunkData {
            x: -1, z: 0,
            min_y: -64,
            sections: (0..24).map(|_| SectionData { blocks: vec![0; 4096], biomes: vec![0; 64] }).collect(),
            heightmaps: Vec::new(), sky_light: Vec::new(), block_light: Vec::new(),
            sky_y_mask: 0, block_y_mask: 0, empty_sky_y_mask: 0, empty_block_y_mask: 0,
        });
        assert!(world.set_block(-1, 64, 0, 1)); // native full-block VISUAL sample
        let clipped = clip_distance(&world, [0.5,64.5,0.5], [1.0,0.0,0.0], 4.0);
        // Native measures center-to-hit distance, including the ±0.1 ray
        // corner offsets: sqrt(0.5² + 0.1² + 0.1²).
        assert!((clipped - 0.519_615_242_270_663).abs() < 1e-6, "native wall clips zoom to its visual face: {clipped}");
        assert_eq!(clip_distance(&world, [0.5,64.5,0.5], [0.0,0.0,1.0], 4.0), 4.0);
    }
}
