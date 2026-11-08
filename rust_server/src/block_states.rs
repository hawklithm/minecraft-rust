//! E87 (M4-1)：block state 层（block id ↔ wire state id）。
//!
//! ## 为什么需要这一层
//!
//! 26.3 的方块 **注册表**（`BuiltInRegistries.BLOCK`，1286 项）和 **状态注册表**
//! （`Block.BLOCK_STATE_REGISTRY`，每个方块贡献 1‥n 个状态）是两张表。
//!
//! 线上（CB 5 `block_update` 与区块 section 调色板）走的是
//! `ByteBufCodecs.idMapper(Block.BLOCK_STATE_REGISTRY)` —— 即 **state id**。
//! 之前本仓把 **block id** 直接写上线，于是任何多状态方块（水、树叶、原木、
//! 耕地、楼梯…）在原版客户端上都会渲染成别的方块：这是 T2（原版客户端）
//! 里最硬的一个线格式错误。
//!
//! ## 本层的能力边界
//!
//! 只建模**默认状态**：本仓的方块存储仍是 `u32` block id（没有属性），
//! 所以 `state_of` 给出该方块的 `defaultBlockState()` id，`block_of_state`
//! 用 `STATE_COUNT` 做区间反查。等 M4-2 引入属性后，这里再加
//! `(block id, property bits) → state id`。
//!
//! 表来自 `work/DumpBlockStates.java`（直接 boot 26.3 服务端类，走
//! `BuiltInRegistries.BLOCK` + `Block.getId`），不是手抄。

use crate::block_states_data::{DEFAULT_STATE, STATE_COUNT};

/// block id → 该方块默认状态的 wire id。
///
/// 越界（自研调试方块、`AIR` 之外的占位）回落成原值，保持旧行为不变。
pub fn state_of(block_id: u32) -> u32 {
    DEFAULT_STATE
        .get(block_id as usize)
        .copied()
        .unwrap_or(block_id)
}

/// wire state id → block id（区间反查）。
///
/// 状态 id 在每个方块内部是连续区间 `[base, base + count)`，所以直接扫一遍
/// 即可；1286 项、调用频率低（只在需要从客户端回读方块时用）。
pub fn block_of_state(state_id: u32) -> Option<u32> {
    let mut base: u32 = 0;
    for (id, count) in STATE_COUNT.iter().enumerate() {
        let count = *count as u32;
        if state_id < base + count {
            return Some(id as u32);
        }
        base += count.max(1);
    }
    None
}

/// 方块名（`stone` / `minecraft:stone`）→ 默认 state id（探针/调试用）。
pub fn state_of_name(name: &str) -> Option<u32> {
    let path = name.strip_prefix("minecraft:").unwrap_or(name);
    crate::blocks_data::BLOCK_DATA
        .iter()
        .position(|(n, _, _)| *n == path)
        .map(|id| state_of(id as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn air_is_state_zero_and_stone_is_one() {
        // 26.3：air = 0、stone = 1（两者都只有一个状态）。
        assert_eq!(state_of(0), 0);
        assert_eq!(state_of(1), 1);
    }

    #[test]
    fn the_table_covers_every_block() {
        assert_eq!(DEFAULT_STATE.len(), crate::blocks_data::BLOCK_DATA.len());
        assert_eq!(STATE_COUNT.len(), crate::blocks_data::BLOCK_DATA.len());
    }

    #[test]
    fn state_ids_are_strictly_increasing() {
        // 每个方块的默认状态 id 必须递增（状态注册表按方块序铺开）。
        for w in DEFAULT_STATE.windows(2) {
            assert!(w[0] < w[1], "state ids must increase: {w:?}");
        }
    }

    #[test]
    fn block_of_state_inverts_state_of() {
        for (id, state) in DEFAULT_STATE.iter().enumerate().take(64) {
            assert_eq!(block_of_state(*state), Some(id as u32));
        }
    }

    #[test]
    fn unknown_block_ids_fall_back_to_themselves() {
        let ghost = DEFAULT_STATE.len() as u32 + 7;
        assert_eq!(state_of(ghost), ghost);
    }
}
