//! Reverse lookup for the native 26.3 global block-state IDs used by chunks.
//!
//! The tables are generated from the pinned vanilla registry and shared from
//! the server crate source so the client does not maintain a second ID map.

mod tables {
    include!("../../rust_server/src/blocks_data.rs");
    include!("../../rust_server/src/block_states_data.rs");
}

pub(crate) fn block_name_for_state(state_id: u32) -> Option<&'static str> {
    let mut base = 0u32;
    for (block_id, count) in tables::STATE_COUNT.iter().enumerate() {
        let count = u32::from(*count).max(1);
        if (base..base + count).contains(&state_id) {
            return tables::BLOCK_DATA.get(block_id).map(|row| row.0);
        }
        base += count;
    }
    None
}

#[cfg(test)]
pub(crate) fn default_state_for_block(name: &str) -> Option<u32> {
    let block_id = tables::BLOCK_DATA.iter().position(|row| row.0 == name)?;
    tables::DEFAULT_STATE.get(block_id).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_state(name: &str) -> u32 {
        let block_id = tables::BLOCK_DATA.iter().position(|row| row.0 == name).unwrap();
        tables::DEFAULT_STATE[block_id]
    }

    #[test]
    fn native_global_states_resolve_stone_chest_and_reject_unknown() {
        assert_eq!(block_name_for_state(default_state("stone")), Some("stone"));
        assert_eq!(block_name_for_state(default_state("chest")), Some("chest"));
        assert_eq!(block_name_for_state(u32::MAX), None);
    }
}
