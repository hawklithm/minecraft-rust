//! Native Minecraft 26.3 block-state collision shapes.
//!
//! Static entries use the native cache. Three position-only collision owners
//! store base geometry plus XZ offset metadata. Other dynamic entries retain
//! diagnostic samples and still require world/entity context.

use std::ops::Range;
use std::sync::OnceLock;

const DATA: &[u8] = include_bytes!("../data/collision_shapes_26_3.bin");
pub const PROTOCOL: u32 = 777;
pub const STATE_COUNT: u32 = 35_723;
const HEADER_LEN: usize = 12;
const STATE_HEADER_LEN: usize = 12;
const AABB_LEN: usize = 48;

const DYNAMIC: u16 = 1 << 0;
const EMPTY: u16 = 1 << 1;
const FULL_BLOCK: u16 = 1 << 2;
const FACE_SHIFT: u32 = 3;
const FACE_MASK: u16 = 0x3f << FACE_SHIFT;
const POSITION_XZ: u16 = 1 << 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataError {
    Header,
    Truncated,
    InvalidFlags,
    InvalidBounds,
    TrailingBytes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextRequirement {
    /// Cached by vanilla from EmptyBlockGetter, BlockPos.ZERO and empty context.
    StateLocal,
    /// State geometry translated by the native XZ offset at the owning block.
    PositionXZ,
    /// Vanilla deliberately does not cache this block; world, position and/or
    /// collision/entity context may change the shape. The stored sample is not
    /// a contextual answer.
    RuntimeContext,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

#[derive(Debug, Clone)]
struct Entry {
    flags: u16,
    max_horizontal_offset: f64,
    boxes: Range<usize>,
}

#[derive(Debug)]
pub struct ShapeTable {
    entries: Vec<Entry>,
    boxes: Vec<Aabb>,
    /// Maximum local positive and negative offsets across all native entries.
    /// Used to query blocks whose collision boxes cross their owning cell.
    max_offset: [f64; 3],
    min_offset: [f64; 3],
}

#[derive(Debug, Clone, Copy)]
pub struct ShapeView<'a> {
    flags: u16,
    boxes: &'a [Aabb],
    context: ContextRequirement,
    offset: [f64; 3],
}

impl<'a> ShapeView<'a> {
    pub fn boxes(self) -> &'a [Aabb] { self.boxes }
    pub fn context(self) -> ContextRequirement { self.context }
    pub fn offset(self) -> [f64; 3] { self.offset }
    pub fn is_empty(self) -> bool { self.flags & EMPTY != 0 }
    pub fn is_full_block(self) -> bool { self.flags & FULL_BLOCK != 0 }
    /// Face order is DOWN, UP, NORTH, SOUTH, WEST, EAST, as in vanilla.
    pub fn face_full(self, face: usize) -> bool {
        face < 6 && self.flags & (1 << (FACE_SHIFT + face as u32)) != 0
    }
}

impl ShapeTable {
    pub fn parse(bytes: &[u8]) -> Result<Self, DataError> {
        if bytes.len() < HEADER_LEN || &bytes[..4] != b"VCS2"
            || u32::from_be_bytes(bytes[4..8].try_into().unwrap()) != PROTOCOL
            || u32::from_be_bytes(bytes[8..12].try_into().unwrap()) != STATE_COUNT
        {
            return Err(DataError::Header);
        }
        let mut cursor = HEADER_LEN;
        let mut entries = Vec::with_capacity(STATE_COUNT as usize);
        let mut boxes = Vec::new();
        let mut max_offset = [0.0f64; 3];
        let mut min_offset = [0.0f64; 3];
        for _ in 0..STATE_COUNT {
            if bytes.len().saturating_sub(cursor) < STATE_HEADER_LEN { return Err(DataError::Truncated); }
            let flags = u16::from_be_bytes(bytes[cursor..cursor + 2].try_into().unwrap());
            let count = u16::from_be_bytes(bytes[cursor + 2..cursor + 4].try_into().unwrap()) as usize;
            let max_horizontal_offset = f64::from_be_bytes(bytes[cursor + 4..cursor + 12].try_into().unwrap());
            cursor += STATE_HEADER_LEN;
            if flags & !(DYNAMIC | EMPTY | FULL_BLOCK | FACE_MASK | POSITION_XZ) != 0
                || (flags & POSITION_XZ != 0 && flags & DYNAMIC == 0) { return Err(DataError::InvalidFlags); }
            if !max_horizontal_offset.is_finite()
                || (flags & POSITION_XZ != 0 && max_horizontal_offset != 0.125 && max_horizontal_offset != 0.25)
                || (flags & POSITION_XZ == 0 && max_horizontal_offset != 0.0) { return Err(DataError::InvalidBounds); }
            let byte_count = count.checked_mul(AABB_LEN).ok_or(DataError::Truncated)?;
            if bytes.len().saturating_sub(cursor) < byte_count { return Err(DataError::Truncated); }
            if (flags & EMPTY != 0) != (count == 0) { return Err(DataError::InvalidFlags); }
            let start = boxes.len();
            for _ in 0..count {
                let mut coords = [0.0; 6];
                for (i, coord) in coords.iter_mut().enumerate() {
                    let off = cursor + i * 8;
                    *coord = f64::from_be_bytes(bytes[off..off + 8].try_into().unwrap());
                    if !coord.is_finite() { return Err(DataError::InvalidBounds); }
                }
                cursor += AABB_LEN;
                let aabb = Aabb { min: [coords[0], coords[1], coords[2]], max: [coords[3], coords[4], coords[5]] };
                if (0..3).any(|axis| aabb.min[axis] > aabb.max[axis]) { return Err(DataError::InvalidBounds); }
                for axis in 0..3 {
                    let offset_bound = if axis == 1 { 0.0 } else { max_horizontal_offset };
                    max_offset[axis] = max_offset[axis].max(aabb.max[axis] + offset_bound);
                    min_offset[axis] = min_offset[axis].min(aabb.min[axis] - offset_bound);
                }
                boxes.push(aabb);
            }
            entries.push(Entry { flags, max_horizontal_offset, boxes: start..boxes.len() });
        }
        if cursor != bytes.len() { return Err(DataError::TrailingBytes); }
        Ok(Self { entries, boxes, max_offset, min_offset })
    }

    pub fn state_count(&self) -> usize { self.entries.len() }
    pub fn box_count(&self) -> usize { self.boxes.len() }
    pub fn max_offset(&self) -> [f64; 3] { self.max_offset }
    pub fn min_offset(&self) -> [f64; 3] { self.min_offset }

    /// Return raw geometry: cached boxes, position-only base boxes, or a
    /// diagnostic runtime-context sample. Use `shape_at` for collision queries.
    pub fn recorded(&self, state_id: u32) -> Option<ShapeView<'_>> {
        let entry = self.entries.get(state_id as usize)?;
        Some(ShapeView {
            flags: entry.flags,
            boxes: &self.boxes[entry.boxes.clone()],
            context: if entry.flags & POSITION_XZ != 0 { ContextRequirement::PositionXZ }
                else if entry.flags & DYNAMIC == 0 { ContextRequirement::StateLocal }
                else { ContextRequirement::RuntimeContext },
            offset: [0.0; 3],
        })
    }

    pub fn state_local(&self, state_id: u32) -> Option<ShapeView<'_>> {
        let view = self.recorded(state_id)?;
        (view.context == ContextRequirement::StateLocal).then_some(view)
    }

    pub fn shape_at(&self, state_id: u32, position: [i32; 3]) -> Option<ShapeView<'_>> {
        let mut view = self.recorded(state_id)?;
        match view.context {
            ContextRequirement::StateLocal => {}
            ContextRequirement::PositionXZ => {
                view.offset = native_xz_offset(position[0], position[2], self.entries[state_id as usize].max_horizontal_offset);
            }
            ContextRequirement::RuntimeContext => return None,
        }
        Some(view)
    }
}

fn native_xz_offset(x: i32, z: i32, max_horizontal: f64) -> [f64; 3] {
    // Mth.getSeed widens x only after the Java int multiply has overflowed.
    let seed = (x.wrapping_mul(3_129_871) as i64) ^ (z as i64).wrapping_mul(116_129_781);
    let seed = seed.wrapping_mul(seed).wrapping_mul(42_317_861)
        .wrapping_add(seed.wrapping_mul(11)) >> 16;
    let component = |bits: i64| {
        let fraction = ((bits & 15) as f32 / 15.0f32) as f64;
        ((fraction - 0.5) * 0.5).clamp(-max_horizontal, max_horizontal)
    };
    [component(seed), 0.0, component(seed >> 8)]
}

static TABLE: OnceLock<Result<ShapeTable, DataError>> = OnceLock::new();

pub fn table() -> Result<&'static ShapeTable, DataError> {
    TABLE.get_or_init(|| ShapeTable::parse(DATA)).as_ref().map_err(|e| *e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_native_table_has_all_state_identities_and_bounds() {
        let table = table().unwrap();
        assert_eq!(table.state_count(), STATE_COUNT as usize);
        assert_eq!(table.box_count(), 67_439);
        assert_eq!(table.state_local(0).unwrap().context(), ContextRequirement::StateLocal);
        let stone = table.state_local(1).unwrap();
        assert_eq!(stone.boxes(), &[Aabb { min: [0.0; 3], max: [1.0; 3] }]);
        assert!(stone.is_full_block());
        assert!((0..6).all(|face| stone.face_full(face)));
    }

    #[test]
    fn native_cached_shapes_cover_slabs_stairs_fences_fluids_and_empty_plants() {
        let table = table().unwrap();
        // IDs and geometry are from the pinned native state export.
        let bottom_slab = table.state_local(15_251).unwrap();
        assert_eq!(bottom_slab.boxes()[0].max[1], 0.5);
        let top_slab = table.state_local(15_249).unwrap();
        assert_eq!(top_slab.boxes()[0].min[1], 0.5);
        let stair = table.state_local(5_469).unwrap();
        assert_eq!(stair.boxes().len(), 3);
        let fence = table.state_local(8_647).unwrap();
        assert_eq!(fence.boxes().iter().map(|b| b.max[1]).fold(0.0, f64::max), 1.5);
        assert!(table.state_local(89).unwrap().is_empty());
        assert!(table.state_local(2_363).unwrap().is_empty());
        assert_eq!(table.max_offset()[1], 1.5);
    }

    #[test]
    fn dynamic_context_states_are_never_returned_as_cached() {
        let table = table().unwrap();
        let powder_snow = table.recorded(30_519).unwrap();
        assert_eq!(powder_snow.context(), ContextRequirement::RuntimeContext);
        assert!(table.state_local(30_519).is_none());
        assert!(powder_snow.is_empty(), "sample is diagnostic; context requirement remains explicit");
    }

    #[test]
    fn parser_rejects_truncated_or_wrong_identity_data() {
        assert_eq!(ShapeTable::parse(&DATA[..DATA.len() - 1]).unwrap_err(), DataError::Truncated);
        let mut wrong = DATA.to_vec();
        wrong[4] ^= 1;
        assert_eq!(ShapeTable::parse(&wrong).unwrap_err(), DataError::Header);
    }

    #[test]
    fn position_only_collision_matches_native_offset_and_origin_shape_samples() {
        let table = table().unwrap();
        // Native BlockState.getOffset probes and collision samples from the pinned jar.
        for (state, max_h, origin_min, far_z_bits) in [
            (18_636, 0.25, 0.15625, 0x3fc7_7777_8000_0000),
            (33_571, 0.125, 0.1875, 0x3fc0_0000_0000_0000),
            (33_591, 0.125, 0.1875, 0x3fc0_0000_0000_0000),
        ] {
            assert!(table.state_local(state).is_none());
            let origin = table.shape_at(state, [0, 64, 0]).unwrap();
            assert_eq!(origin.context(), ContextRequirement::PositionXZ);
            assert_eq!(origin.offset(), [-max_h, 0.0, -max_h]);
            assert_eq!(origin.boxes()[0].min[0] + origin.offset()[0], origin_min);
            let far = table.shape_at(state, [1000, -42, -1000]).unwrap();
            assert_eq!(far.offset().map(f64::to_bits), [0x3f91_1112_0000_0000, 0, far_z_bits]);
            assert_eq!(far.offset(), table.shape_at(state, [1000, 200, -1000]).unwrap().offset());
        }
        assert!(table.shape_at(30_519, [0, 64, 0]).is_none());
    }
}
