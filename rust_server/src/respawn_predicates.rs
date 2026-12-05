//! Pinned 26.3 Block::isPossibleToRespawnInThis by global block-state ID.
const DATA: &[u8] = include_bytes!("../data/respawn_predicates_26_3.bin");
const STATE_COUNT: usize = 35_723;

pub(crate) fn allows(state: u32) -> Option<bool> {
    if DATA.len() != 12 + STATE_COUNT || &DATA[..4] != b"RSP1"
        || u32::from_be_bytes(DATA[4..8].try_into().ok()?) != 777
        || u32::from_be_bytes(DATA[8..12].try_into().ok()?) as usize != STATE_COUNT {
        return None;
    }
    match DATA.get(12 + state as usize)? { 0 => Some(false), 1 => Some(true), _ => None }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_predicates_distinguish_non_solid_liquid_and_solid_states() {
        for (name, expected) in [("air",true),("short_grass",true),("water",false),("lava",false),("stone",false)] {
            let state=crate::block_states::state_of_name(name).unwrap();
            assert_eq!(allows(state),Some(expected),"{name}");
        }
        assert_eq!(allows(35_723),None);
    }
}
