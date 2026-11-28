//! Native 26.3 heightmap state predicates. Generated from the pinned server jar.
const DATA: &[u8] = include_bytes!("../data/heightmap_predicates_26_3.bin");
const STATE_COUNT: u32 = 35_723;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Predicate {
    NotAir,
    OceanFloor,
    MotionBlocking,
    MotionBlockingNoLeaves,
}

pub fn matches(state_id: u32, predicate: Predicate) -> bool {
    static VALID: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let valid = *VALID.get_or_init(|| DATA.len() == 12 + STATE_COUNT as usize
        && &DATA[..4] == b"HMP1"
        && u32::from_be_bytes(DATA[4..8].try_into().unwrap()) == 777
        && u32::from_be_bytes(DATA[8..12].try_into().unwrap()) == STATE_COUNT);
    if state_id >= STATE_COUNT || !valid {
        return false;
    }
    let flags = DATA[12 + state_id as usize];
    let bit = match predicate {
        Predicate::NotAir => 0,
        Predicate::OceanFloor => 1,
        Predicate::MotionBlocking => 2,
        Predicate::MotionBlockingNoLeaves => 3,
    };
    flags & (1 << bit) != 0 || matches!(predicate, Predicate::MotionBlocking | Predicate::MotionBlockingNoLeaves) && flags & (1 << 4) != 0
}

pub fn state_matches_block_id(block_id: u32, predicate: Predicate) -> bool {
    matches(crate::block_states::state_of(block_id), predicate)
}

pub fn changes_heightmap_predicates(old_state: u32, new_state: u32) -> bool {
    [Predicate::NotAir, Predicate::OceanFloor, Predicate::MotionBlocking, Predicate::MotionBlockingNoLeaves]
        .iter().any(|p| matches(old_state, *p) != matches(new_state, *p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_table_is_bound_to_native_state_space() {
        assert_eq!(&DATA[..4], b"HMP1");
        assert_eq!(u32::from_be_bytes(DATA[4..8].try_into().unwrap()), 777);
        assert_eq!(u32::from_be_bytes(DATA[8..12].try_into().unwrap()), STATE_COUNT);
        assert_eq!(DATA.len(), 12 + STATE_COUNT as usize);
    }

    #[test]
    fn native_empty_plant_and_leaf_semantics_are_distinct() {
        let air = crate::block_states::state_of_name("air").unwrap();
        let stone = crate::block_states::state_of_name("stone").unwrap();
        let oak_leaves = crate::block_states::state_of_name("oak_leaves").unwrap();
        let short_grass = crate::block_states::state_of_name("short_grass").unwrap();
        assert!(!matches(air, Predicate::NotAir));
        assert!(matches(stone, Predicate::OceanFloor));
        assert!(matches(oak_leaves, Predicate::MotionBlocking));
        assert!(!matches(oak_leaves, Predicate::MotionBlockingNoLeaves));
        assert!(!matches(short_grass, Predicate::OceanFloor));
    }

    #[test]
    fn water_fluid_counts_for_motion_predicates() {
        let water = crate::block_states::state_of_name("water").unwrap();
        assert!(matches(water, Predicate::MotionBlocking));
        assert!(matches(water, Predicate::MotionBlockingNoLeaves));
        assert!(!matches(water, Predicate::OceanFloor));
    }
}
