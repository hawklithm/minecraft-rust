//! Native Minecraft 26.3 block-state collision shapes.
//!
//! Static entries are copied from `BlockStateBase.Cache` in the pinned server
//! jar. Dynamic entries retain a context-free sample for diagnostics only;
//! callers must use an explicit legacy/contextual policy for those states.

use std::ops::Range;
use std::sync::OnceLock;

const DATA: &[u8] = include_bytes!("../data/collision_shapes_26_3.bin");
pub const PROTOCOL: u32 = 777;
pub const STATE_COUNT: u32 = 35_723;
const HEADER_LEN: usize = 12;
const STATE_HEADER_LEN: usize = 4;
const AABB_LEN: usize = 48;

const DYNAMIC: u16 = 1 << 0;
const EMPTY: u16 = 1 << 1;
const FULL_BLOCK: u16 = 1 << 2;
const FACE_SHIFT: u32 = 3;
const FACE_MASK: u16 = 0x3f << FACE_SHIFT;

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
}

impl<'a> ShapeView<'a> {
    pub fn boxes(self) -> &'a [Aabb] { self.boxes }
    pub fn context(self) -> ContextRequirement { self.context }
    pub fn is_empty(self) -> bool { self.flags & EMPTY != 0 }
    pub fn is_full_block(self) -> bool { self.flags & FULL_BLOCK != 0 }
    /// Face order is DOWN, UP, NORTH, SOUTH, WEST, EAST, as in vanilla.
    pub fn face_full(self, face: usize) -> bool {
        face < 6 && self.flags & (1 << (FACE_SHIFT + face as u32)) != 0
    }
}

impl ShapeTable {
    pub fn parse(bytes: &[u8]) -> Result<Self, DataError> {
        if bytes.len() < HEADER_LEN || &bytes[..4] != b"VCS1"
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
            cursor += STATE_HEADER_LEN;
            if flags & !(DYNAMIC | EMPTY | FULL_BLOCK | FACE_MASK) != 0 { return Err(DataError::InvalidFlags); }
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
                    max_offset[axis] = max_offset[axis].max(aabb.max[axis]);
                    min_offset[axis] = min_offset[axis].min(aabb.min[axis]);
                }
                boxes.push(aabb);
            }
            entries.push(Entry { flags, boxes: start..boxes.len() });
        }
        if cursor != bytes.len() { return Err(DataError::TrailingBytes); }
        Ok(Self { entries, boxes, max_offset, min_offset })
    }

    pub fn state_count(&self) -> usize { self.entries.len() }
    pub fn box_count(&self) -> usize { self.boxes.len() }
    pub fn max_offset(&self) -> [f64; 3] { self.max_offset }
    pub fn min_offset(&self) -> [f64; 3] { self.min_offset }

    /// Return the recorded shape, including a context-free sample for dynamic
    /// states. Use `state_local` for production consumers that require exact
    /// cached behavior.
    pub fn recorded(&self, state_id: u32) -> Option<ShapeView<'_>> {
        let entry = self.entries.get(state_id as usize)?;
        Some(ShapeView {
            flags: entry.flags,
            boxes: &self.boxes[entry.boxes.clone()],
            context: if entry.flags & DYNAMIC == 0 { ContextRequirement::StateLocal } else { ContextRequirement::RuntimeContext },
        })
    }

    pub fn state_local(&self, state_id: u32) -> Option<ShapeView<'_>> {
        let view = self.recorded(state_id)?;
        (view.context == ContextRequirement::StateLocal).then_some(view)
    }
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
}
