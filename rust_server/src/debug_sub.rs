//! E141：debug 订阅族（CB 26 / 27 / 28 / 29 / 30）。
//!
//! 反编译依据（`work/jadx-out/sources/net/minecraft/`，26.3）：
//!  - `util/debug/DebugSubscriptions.java`：16 个注册项（注册顺序 = 线 id，
//!    `bootstrap` 先注册 `dedicated_server_tick_time`，随后按静态字段顺序）；
//!  - `util/debug/DebugSubscription.java`：`Update` = `[registry id]` +
//!    `optional(value codec)`；`Event` = `[registry id]` + `value codec`；
//!  - `ClientboundDebugBlockValuePacket`：`BlockPos.STREAM_CODEC` + `Update`；
//!  - `ClientboundDebugChunkValuePacket`：`ChunkPos.STREAM_CODEC` + `Update`；
//!  - `ClientboundDebugEntityValuePacket`：`VAR_INT` + `Update`；
//!  - `ClientboundDebugEventPacket`：`Event`；
//!  - `ClientboundDebugSamplePacket`：`writeLongArray`（varint 长度 + i64）+ `writeEnum`
//!    （varint ordinal），`RemoteDebugSampleType.TICK_TIME` 的维度是
//!    `TpsDebugDimensions` 的 4 项；
//!  - `core/BlockPos.java`：`asLong` = x 左移 38（26 bit）、y 低 12 bit、z 左移 12；
//!  - `world/level/redstone/Orientation.java`：`STREAM_CODEC` = `idMapper`（varint
//!    index），index = `(((up.ordinal << 2) + frontKey) << 1) + sideBias.ordinal()`；
//!  - `util/debug/DebugBrainDump.java`：14 字段（2 个字符串 + 2 个 float + … +
//!    4 个字符串列表 + 2 个 BlockPos 集合）。
//!
//! 服务端订阅状态按玩家 key 存；`ServerDebugSubscribers` 只在**有订阅者**时
//! 才发对应包（本模块用 `has_debug_subscriber` 复刻这个闸门）。

use crate::block_interaction::BlockWorld;
use std::collections::BTreeSet;

// ---- 注册表（顺序即线 id）------------------------------------------------

pub const SUB_DEDICATED_SERVER_TICK_TIME: u32 = 0;
pub const SUB_BEES: u32 = 1;
pub const SUB_BRAINS: u32 = 2;
pub const SUB_BREEZES: u32 = 3;
pub const SUB_GOAL_SELECTORS: u32 = 4;
pub const SUB_ENTITY_PATHS: u32 = 5;
pub const SUB_ENTITY_BLOCK_INTERSECTIONS: u32 = 6;
pub const SUB_BEE_HIVES: u32 = 7;
pub const SUB_POIS: u32 = 8;
pub const SUB_REDSTONE_WIRE_ORIENTATIONS: u32 = 9;
pub const SUB_VILLAGE_SECTIONS: u32 = 10;
pub const SUB_RAIDS: u32 = 11;
pub const SUB_STRUCTURES: u32 = 12;
pub const SUB_GAME_EVENT_LISTENERS: u32 = 13;
pub const SUB_NEIGHBOR_UPDATES: u32 = 14;
pub const SUB_GAME_EVENTS: u32 = 15;

/// `DebugSubscriptions` 的注册顺序（`name`, 是否有 value codec）。
pub const SUBSCRIPTIONS: [(&str, bool); 16] = [
    ("dedicated_server_tick_time", false),
    ("bees", true),
    ("brains", true),
    ("breezes", true),
    ("goal_selectors", true),
    ("entity_paths", true),
    ("entity_block_intersections", true),
    ("bee_hives", true),
    ("pois", true),
    ("redstone_wire_orientations", true),
    ("village_sections", true),
    ("raids", true),
    ("structures", true),
    ("game_event_listeners", true),
    ("neighbor_updates", true),
    ("game_events", true),
];

pub fn id_of(name: &str) -> Option<u32> {
    SUBSCRIPTIONS
        .iter()
        .position(|(n, _)| *n == name)
        .map(|i| i as u32)
}

pub fn name_of(id: u32) -> Option<&'static str> {
    SUBSCRIPTIONS.get(id as usize).map(|(n, _)| *n)
}

// ---- 基础编码 ------------------------------------------------------------

/// `BlockPos.asLong()`（26-bit x / 12-bit y / 26-bit z）。
pub fn pack_block_pos(pos: (i32, i32, i32)) -> i64 {
    let x = ((pos.0 as i64) & 0x3FF_FFFF) << 38;
    let y = (pos.1 as i64) & 0xFFF;
    let z = ((pos.2 as i64) & 0x3FF_FFFF) << 12;
    x | y | z
}

pub fn unpack_block_pos(packed: i64) -> (i32, i32, i32) {
    let x = ((packed << (64 - 38 - 26)) >> (64 - 26)) as i32;
    let y = ((packed << (64 - 12)) >> (64 - 12)) as i32;
    let z = ((packed << (64 - 12 - 26)) >> (64 - 26)) as i32;
    (x, y, z)
}

fn write_i64(out: &mut Vec<u8>, value: i64) {
    out.extend_from_slice(&value.to_be_bytes());
}

/// `DebugSubscription.Update`：`[varint subscription][bool present][value]`。
pub fn update_payload(subscription: u32, value: Option<&[u8]>) -> Vec<u8> {
    let mut out = Vec::new();
    crate::protocol::write_varint(&mut out, subscription);
    match value {
        Some(v) => {
            out.push(1);
            out.extend_from_slice(v);
        }
        None => out.push(0),
    }
    out
}

/// `DebugSubscription.Event`：`[varint subscription][value]`（没有 optional）。
pub fn event_payload(subscription: u32, value: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    crate::protocol::write_varint(&mut out, subscription);
    out.extend_from_slice(value);
    out
}

pub fn encode_block_value(pos: (i32, i32, i32), subscription: u32, value: Option<&[u8]>) -> Vec<u8> {
    let mut out = Vec::new();
    write_i64(&mut out, pack_block_pos(pos));
    out.extend_from_slice(&update_payload(subscription, value));
    out
}

pub fn encode_chunk_value(chunk: (i32, i32), subscription: u32, value: Option<&[u8]>) -> Vec<u8> {
    let mut out = Vec::new();
    let packed = ((chunk.0 as i64) & 0xFFFF_FFFF) | ((chunk.1 as i64) << 32);
    write_i64(&mut out, packed);
    out.extend_from_slice(&update_payload(subscription, value));
    out
}

pub fn encode_entity_value(entity_id: u32, subscription: u32, value: Option<&[u8]>) -> Vec<u8> {
    let mut out = Vec::new();
    crate::protocol::write_varint(&mut out, entity_id);
    out.extend_from_slice(&update_payload(subscription, value));
    out
}

pub fn encode_event(subscription: u32, value: &[u8]) -> Vec<u8> {
    event_payload(subscription, value)
}

/// `ClientboundDebugSamplePacket`：`[varint count][i64 × count][varint type]`。
pub fn encode_debug_sample(sample: &[i64], sample_type: u32) -> Vec<u8> {
    let mut out = Vec::new();
    crate::protocol::write_varint(&mut out, sample.len() as u32);
    for v in sample {
        write_i64(&mut out, *v);
    }
    crate::protocol::write_varint(&mut out, sample_type);
    out
}

/// `TpsDebugDimensions` 的维度数（FULL_TICK / TICK_SERVER_METHOD /
/// SCHEDULED_TASKS / IDLE）。
pub const TICK_TIME_DIMENSIONS: usize = 4;

// ---- 值编码 --------------------------------------------------------------

/// `Orientation#generateIndex`，wire 的 `up` 恒为 `UP`、`SideBias` 恒为 `LEFT`。
pub fn wire_orientation_index(front: &str) -> u32 {
    // AxisDirection: POSITIVE=0 / NEGATIVE=1；frontAxisKey: X 轴=1、Z 轴=0。
    let front_key = match front {
        "east" => (1 << 1) | 0,
        "west" => (1 << 1) | 1,
        "south" => (0 << 1) | 0,
        // north（以及兜底）
        _ => (0 << 1) | 1,
    };
    (((1u32 << 2) + front_key) << 1) + 0
}

/// `ByteBufCodecs.list()` 的空列表：`varint 0`。
pub fn empty_list() -> Vec<u8> {
    vec![0]
}

/// `DebugBrainDump.STREAM_CODEC`。本服没有 activity / behavior / memory /
/// gossip / POI 模型，这些列表与集合一律为空（如实保留的边界）。
pub fn encode_brain_dump(
    name: &str,
    profession: &str,
    xp: i32,
    health: f32,
    max_health: f32,
) -> Vec<u8> {
    let mut out = Vec::new();
    crate::protocol::write_string(&mut out, name);
    crate::protocol::write_string(&mut out, profession);
    out.extend_from_slice(&xp.to_be_bytes());
    out.extend_from_slice(&health.to_be_bytes());
    out.extend_from_slice(&max_health.to_be_bytes());
    crate::protocol::write_string(&mut out, ""); // inventory
    out.push(0); // wantsGolem = false
    out.extend_from_slice(&(-1i32).to_be_bytes()); // angerLevel（非 Warden）
    for _ in 0..4 {
        out.push(0); // activities / behaviors / memories / gossips
    }
    out.push(0); // pois
    out.push(0); // potentialPois
    out
}

// ---- serverbound SB 23 ---------------------------------------------------

/// `ServerboundDebugSubscriptionRequestPacket`：`[varint count]{varint id}`。
/// 超过 32 个（vanilla `ByteBufCodecs.collection(..., 32)` 的上限）或未知 id
/// 的条目直接丢弃。
pub fn decode_subscription_request(payload: &[u8]) -> BTreeSet<u32> {
    let mut set = BTreeSet::new();
    let mut off = 0usize;
    if payload.is_empty() {
        return set;
    }
    let count = crate::protocol::read_varint(payload, &mut off);
    for _ in 0..count.min(32) {
        if off >= payload.len() {
            break;
        }
        let id = crate::protocol::read_varint(payload, &mut off);
        if (id as usize) < SUBSCRIPTIONS.len() {
            set.insert(id);
        }
    }
    set
}

// ---- BlockWorld 侧 -------------------------------------------------------

impl BlockWorld {
    pub fn set_debug_subscriptions(&mut self, key: u64, subs: BTreeSet<u32>) {
        if subs.is_empty() {
            self.debug_subscriptions.remove(&key);
        } else {
            self.debug_subscriptions.insert(key, subs);
        }
    }

    pub fn debug_subscribed(&self, key: u64, subscription: u32) -> bool {
        self.debug_subscriptions
            .get(&key)
            .is_some_and(|s| s.contains(&subscription))
    }

    /// `ServerDebugSubscribers#hasAnySubscriberFor`。
    pub fn has_debug_subscriber(&self, subscription: u32) -> bool {
        self.debug_subscriptions
            .values()
            .any(|s| s.contains(&subscription))
    }

    /// 排队一条 debug 包；连接层按订阅者过滤后发送。
    pub fn queue_debug(&mut self, subscription: u32, packet_id: u32, payload: Vec<u8>) {
        self.pending_debug.push((subscription, packet_id, payload));
    }

    pub fn take_debug_packets(&mut self) -> Vec<(u32, u32, Vec<u8>)> {
        std::mem::take(&mut self.pending_debug)
    }

    /// 玩家刚订阅时补发"当前值"（vanilla `TrackingDebugSynchronizer` 的
    /// `startTrackingChunk` / `startTrackingEntity` 路径）。
    pub fn queue_initial_debug_values(&mut self, key: u64) {
        use crate::game_packets_data::CB_DEBUG_CHUNK_VALUE;
        let subs = self.debug_subscriptions.get(&key).cloned().unwrap_or_default();
        if subs.contains(&SUB_STRUCTURES) {
            if let Some((x, _, z)) = self.players.get(&key).copied() {
                let chunk = ((x.floor() as i32) >> 4, (z.floor() as i32) >> 4);
                let payload = encode_chunk_value(
                    chunk,
                    SUB_STRUCTURES,
                    Some(&empty_list()),
                );
                self.queue_debug(SUB_STRUCTURES, CB_DEBUG_CHUNK_VALUE, payload);
            }
        }
        if subs.contains(&SUB_BRAINS) {
            let villagers: Vec<u32> = self
                .mobs
                .values()
                .filter(|m| self.mob_path(m.id) == Some("villager"))
                .map(|m| m.id)
                .collect();
            for id in villagers {
                self.queue_entity_debug_values(id);
            }
        }
    }

    /// 把一个实体的调试值排队（目前只有村民的 `brains`）。`ServerLevel` 在
    /// `startTrackingEntity` 与实体生成时都会走这条路径。
    pub fn queue_entity_debug_values(&mut self, id: u32) {
        use crate::game_packets_data::CB_DEBUG_ENTITY_VALUE;
        if !self.has_debug_subscriber(SUB_BRAINS) || self.mob_path(id) != Some("villager") {
            return;
        }
        let profession = format!("minecraft:{}", self.villager_profession(id));
        let xp = self
            .merchants
            .get(&id)
            .map(|m| m.villager_xp as i32)
            .unwrap_or(0);
        let health = self.mob_health(id).unwrap_or(0.0);
        let max_health = crate::mob_spawn::max_health("villager");
        let value = encode_brain_dump("Villager", &profession, xp, health, max_health);
        let payload = encode_entity_value(id, SUB_BRAINS, Some(&value));
        self.queue_debug(SUB_BRAINS, CB_DEBUG_ENTITY_VALUE, payload);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_pos_pack_matches_as_long() {
        assert_eq!(pack_block_pos((0, 0, 0)), 0);
        assert_eq!(pack_block_pos((1, 0, 0)), 1 << 38);
        assert_eq!(pack_block_pos((0, 1, 0)), 1);
        assert_eq!(pack_block_pos((0, 0, 1)), 1 << 12);
        for pos in [(8, 62, 8), (-5, 63, 12), (100, -60, -100)] {
            assert_eq!(unpack_block_pos(pack_block_pos(pos)), pos, "roundtrip {pos:?}");
        }
    }

    #[test]
    fn update_and_event_framing() {
        let update = update_payload(SUB_NEIGHBOR_UPDATES, Some(&[1, 2, 3]));
        assert_eq!(update, vec![14, 1, 1, 2, 3]);
        let empty = update_payload(SUB_BRAINS, None);
        assert_eq!(empty, vec![2, 0]);
        let event = event_payload(SUB_NEIGHBOR_UPDATES, &[9, 9]);
        assert_eq!(event, vec![14, 9, 9]);
    }

    #[test]
    fn wire_orientation_indices_match_vanilla() {
        // up=UP(1) / sideBias=LEFT(0)：south 8、north 10、east 12、west 14。
        assert_eq!(wire_orientation_index("south"), 8);
        assert_eq!(wire_orientation_index("north"), 10);
        assert_eq!(wire_orientation_index("east"), 12);
        assert_eq!(wire_orientation_index("west"), 14);
    }

    #[test]
    fn debug_sample_is_long_array_plus_enum() {
        let payload = encode_debug_sample(&[1, 2, 3, 4], 0);
        assert_eq!(payload[0], 4);
        assert_eq!(payload.len(), 1 + 4 * 8 + 1);
        assert_eq!(*payload.last().unwrap(), 0);
    }

    #[test]
    fn subscription_request_decodes_set() {
        let set = decode_subscription_request(&[3, 0, 9, 14]);
        assert_eq!(set, BTreeSet::from([0u32, 9, 14]));
        // 未知 id 被丢弃
        let set = decode_subscription_request(&[2, 1, 99]);
        assert_eq!(set, BTreeSet::from([1u32]));
        assert!(decode_subscription_request(&[]).is_empty());
    }

    #[test]
    fn brain_dump_fields_are_consumed_exactly() {
        fn read_str(buf: &[u8], off: &mut usize) -> String {
            let len = crate::protocol::read_varint(buf, off) as usize;
            let s = String::from_utf8(buf[*off..*off + len].to_vec()).unwrap();
            *off += len;
            s
        }
        let value = encode_brain_dump("Villager", "minecraft:librarian", 42, 18.0, 20.0);
        let mut off = 0usize;
        assert_eq!(read_str(&value, &mut off), "Villager");
        assert_eq!(read_str(&value, &mut off), "minecraft:librarian");
        let xp = i32::from_be_bytes(value[off..off + 4].try_into().unwrap());
        off += 4;
        let health = f32::from_be_bytes(value[off..off + 4].try_into().unwrap());
        off += 4;
        let max_health = f32::from_be_bytes(value[off..off + 4].try_into().unwrap());
        off += 4;
        assert_eq!((xp, health, max_health), (42, 18.0, 20.0));
        assert_eq!(read_str(&value, &mut off), "");
        assert_eq!(value[off], 0, "wantsGolem");
        off += 1;
        let anger = i32::from_be_bytes(value[off..off + 4].try_into().unwrap());
        off += 4;
        assert_eq!(anger, -1);
        assert_eq!(&value[off..], &[0, 0, 0, 0, 0, 0], "4 lists + 2 sets");
    }

    #[test]
    fn queue_is_gated_on_subscribers() {
        let mut w = BlockWorld::new(7);
        w.get_or_generate(0, 0);
        w.set_debug_subscriptions(1, BTreeSet::from([SUB_STRUCTURES]));
        assert!(w.has_debug_subscriber(SUB_STRUCTURES));
        assert!(!w.has_debug_subscriber(SUB_BRAINS));
        w.queue_debug(SUB_STRUCTURES, 27, vec![0]);
        assert_eq!(w.take_debug_packets().len(), 1);
        assert!(w.take_debug_packets().is_empty());
    }
}
