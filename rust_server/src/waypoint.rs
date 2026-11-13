//! E142：`TrackedWaypoint` 客户端航点（CB 141 `waypoint`）。
//!
//! 反编译依据（`work/jadx-out/sources/net/minecraft/`，26.3）：
//!  - `ClientboundTrackedWaypointPacket`：`[varint Operation]` + `TrackedWaypoint`
//!    （TRACK=0 / UNTRACK=1 / UPDATE=2）；
//!  - `TrackedWaypoint#write`：`writeEither(UUID, STRING_UTF8)`（先写 bool，
//!    true = UUID 16 字节）、`Waypoint.Icon`（`ResourceKey<WaypointStyleAsset>`
//!    = `STRING_UTF8` + optional `RGB_COLOR`）、`writeEnum(Type)`（EMPTY=0 /
//!    VEC3I=1 / CHUNK=2 / AZIMUTH=3），随后是 type 的 contents
//!    （VEC3I = 3 个 varint；CHUNK = 2 个 varint；AZIMUTH = float；EMPTY = 无）；
//!  - `ByteBufCodecs.RGB_COLOR` 写的是 **3 个字节** R/G/B（不是 i32）；
//!  - `LivingEntity#makeWaypointConnectionWith`：距离 > 332 → 方位角；
//!    区块不在接收者视野 → 区块；否则 → 方块坐标；
//!  - `WaypointTransmitter` 的更新阈值：方块/区块变化即更新、方位角 > 0.008726646 rad；
//!  - 玩家属性 `waypoint_transmit_range` / `waypoint_receive_range` 默认 6.0E7
//!    （`Player#createAttributes`），潜行时 transmit 乘 0（`-1.0` 乘算）；
//!  - `ServerWaypointManager` 只在 `GameRules.LOCATOR_BAR` 为 true 时建立连接。
//!
//! 边界：本服的潜行状态没有服务端跟踪（不实现潜行隐藏）；队伍颜色未接入，
//! 图标固定为 `minecraft:default` 且无颜色；只对**其他玩家**发航点（本服没有
//! 玩家实体，`players` 表即玩家位姿的权威来源）。

use crate::block_interaction::BlockWorld;

pub const OP_TRACK: u32 = 0;
pub const OP_UNTRACK: u32 = 1;
pub const OP_UPDATE: u32 = 2;

pub const TYPE_EMPTY: u32 = 0;
pub const TYPE_VEC3I: u32 = 1;
pub const TYPE_CHUNK: u32 = 2;
pub const TYPE_AZIMUTH: u32 = 3;

pub const DEFAULT_STYLE: &str = "minecraft:default";
/// `WaypointTransmitter.REALLY_FAR_DISTANCE`.
pub const REALLY_FAR_DISTANCE: f64 = 332.0;
/// `0.008726646` rad ≈ 0.5°（`EntityAzimuthConnection#update`）。
pub const AZIMUTH_EPSILON: f32 = 0.008_726_646;
/// 接收者的视野半径（`ChunkTrackingView.of(center, VIEW_RADIUS)`）。
pub const VIEW_RADIUS: i32 = crate::chunk_streaming::VIEW_RADIUS;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WaypointKind {
    Position(i32, i32, i32),
    Chunk(i32, i32),
    Azimuth(f32),
}

#[derive(Debug, Clone, Copy)]
pub struct SentWaypoint {
    pub uuid: [u8; 16],
    pub kind: WaypointKind,
}

/// `Vec3#rotateClockwise90` 之后的 `atan2(direction.z, direction.x)`（弧度）。
pub fn azimuth_angle(source: (f64, f64, f64), receiver: (f64, f64, f64)) -> f32 {
    let dx = receiver.0 - source.0;
    let dz = receiver.2 - source.2;
    dx.atan2(-dz) as f32
}

fn chunk_of(pos: (f64, f64, f64)) -> (i32, i32) {
    ((pos.0.floor() as i32) >> 4, (pos.2.floor() as i32) >> 4)
}

/// `LivingEntity#makeWaypointConnectionWith` 的三分支。
pub fn select_kind(source: (f64, f64, f64), receiver: (f64, f64, f64)) -> WaypointKind {
    let dx = receiver.0 - source.0;
    let dy = receiver.1 - source.1;
    let dz = receiver.2 - source.2;
    if (dx * dx + dy * dy + dz * dz).sqrt() > REALLY_FAR_DISTANCE {
        return WaypointKind::Azimuth(azimuth_angle(source, receiver));
    }
    let (scx, scz) = chunk_of(source);
    let (rcx, rcz) = chunk_of(receiver);
    if (scx - rcx).abs() > VIEW_RADIUS || (scz - rcz).abs() > VIEW_RADIUS {
        return WaypointKind::Chunk(scx, scz);
    }
    WaypointKind::Position(
        source.0.floor() as i32,
        source.1.floor() as i32,
        source.2.floor() as i32,
    )
}

fn write_body(buf: &mut Vec<u8>, uuid: [u8; 16], kind: WaypointKind) {
    // `writeEither`: true = UUID，随后 16 字节。
    buf.push(1);
    buf.extend_from_slice(&uuid);
    // `Waypoint.Icon`: style + optional color（RGB 三字节）。
    crate::protocol::write_string(buf, DEFAULT_STYLE);
    buf.push(0);
    match kind {
        WaypointKind::Position(x, y, z) => {
            crate::protocol::write_varint(buf, TYPE_VEC3I);
            crate::protocol::write_varint(buf, x as u32);
            crate::protocol::write_varint(buf, y as u32);
            crate::protocol::write_varint(buf, z as u32);
        }
        WaypointKind::Chunk(x, z) => {
            crate::protocol::write_varint(buf, TYPE_CHUNK);
            crate::protocol::write_varint(buf, x as u32);
            crate::protocol::write_varint(buf, z as u32);
        }
        WaypointKind::Azimuth(angle) => {
            crate::protocol::write_varint(buf, TYPE_AZIMUTH);
            buf.extend_from_slice(&angle.to_be_bytes());
        }
    }
}

pub fn encode_track(uuid: [u8; 16], kind: WaypointKind) -> Vec<u8> {
    let mut out = Vec::new();
    crate::protocol::write_varint(&mut out, OP_TRACK);
    write_body(&mut out, uuid, kind);
    out
}

pub fn encode_update(uuid: [u8; 16], kind: WaypointKind) -> Vec<u8> {
    let mut out = Vec::new();
    crate::protocol::write_varint(&mut out, OP_UPDATE);
    write_body(&mut out, uuid, kind);
    out
}

/// `ClientboundTrackedWaypointPacket.removeWaypoint`：`TrackedWaypoint.empty`
/// （图标为 `Icon.NULL`，type = EMPTY，无 contents）。
pub fn encode_untrack(uuid: [u8; 16]) -> Vec<u8> {
    let mut out = Vec::new();
    crate::protocol::write_varint(&mut out, OP_UNTRACK);
    out.push(1);
    out.extend_from_slice(&uuid);
    crate::protocol::write_string(&mut out, DEFAULT_STYLE);
    out.push(0);
    crate::protocol::write_varint(&mut out, TYPE_EMPTY);
    out
}

fn kind_changed(previous: WaypointKind, next: WaypointKind) -> bool {
    match (previous, next) {
        (WaypointKind::Position(x1, y1, z1), WaypointKind::Position(x2, y2, z2)) => {
            (x1, y1, z1) != (x2, y2, z2)
        }
        (WaypointKind::Chunk(x1, z1), WaypointKind::Chunk(x2, z2)) => (x1, z1) != (x2, z2),
        (WaypointKind::Azimuth(a), WaypointKind::Azimuth(b)) => (a - b).abs() > AZIMUTH_EPSILON,
        _ => true,
    }
}

impl BlockWorld {
    pub fn clear_waypoints_for(&mut self, receiver: u64) {
        self.waypoint_state.retain(|(r, _), _| *r != receiver);
    }

    /// 每 tick 同步一次：`ServerWaypointManager.updatePlayer` 的三分支 +
    /// `EntityBlockConnection/EntityChunkConnection/EntityAzimuthConnection`。
    pub fn sync_waypoints_for(&mut self, receiver: u64) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        if !self.locator_bar {
            return out;
        }
        let Some(rpos) = self.players.get(&receiver).copied() else {
            return out;
        };
        let sources: Vec<u64> = self
            .players
            .keys()
            .copied()
            .filter(|k| *k != receiver)
            .collect();
        for source in &sources {
            // `isTransmittingWaypoint` + `doesSourceIgnoreReceiver`：观察者不发送。
            if self
                .vitals
                .get(source)
                .is_some_and(|v| v.game_mode.id() == 3)
            {
                continue;
            }
            let Some(spos) = self.players.get(source).copied() else { continue };
            let uuid = self
                .player_uuids
                .get(source)
                .copied()
                .unwrap_or([0u8; 16]);
            let kind = select_kind(spos, rpos);
            let key = (receiver, *source);
            match self.waypoint_state.get(&key).copied() {
                None => {
                    out.push(encode_track(uuid, kind));
                    self.waypoint_state.insert(key, SentWaypoint { uuid, kind });
                }
                // 连接类型变化：vanilla 重新建立连接并发 TRACK（不先 UNTRACK）。
                Some(prev) if std::mem::discriminant(&prev.kind) != std::mem::discriminant(&kind) => {
                    out.push(encode_track(uuid, kind));
                    self.waypoint_state.insert(key, SentWaypoint { uuid, kind });
                }
                Some(prev) => {
                    if kind_changed(prev.kind, kind) {
                        out.push(encode_update(uuid, kind));
                        self.waypoint_state.insert(key, SentWaypoint { uuid, kind });
                    }
                }
            }
        }
        // 源玩家离开（断线/换维度）→ UNTRACK。
        let stale: Vec<(u64, u64)> = self
            .waypoint_state
            .keys()
            .copied()
            .filter(|(r, s)| *r == receiver && !self.players.contains_key(s))
            .collect();
        for key in stale {
            if let Some(prev) = self.waypoint_state.remove(&key) {
                out.push(encode_untrack(prev.uuid));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: [u8; 16] = [
        1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
    ];

    #[test]
    fn track_position_matches_the_record_codec() {
        let payload = encode_track(UUID, WaypointKind::Position(10, 70, -3));
        assert_eq!(payload[0], 0, "TRACK");
        assert_eq!(payload[1], 1, "identifier is a UUID");
        assert_eq!(&payload[2..18], &UUID);
        let mut off = 18;
        let n = crate::protocol::read_varint(&payload, &mut off) as usize;
        assert_eq!(&payload[off..off + n], b"minecraft:default");
        off += n;
        assert_eq!(payload[off], 0, "no color");
        off += 1;
        assert_eq!(crate::protocol::read_varint(&payload, &mut off), TYPE_VEC3I);
        assert_eq!(crate::protocol::read_varint(&payload, &mut off), 10);
        assert_eq!(crate::protocol::read_varint(&payload, &mut off), 70);
        assert_eq!(crate::protocol::read_varint(&payload, &mut off), (-3i32) as u32);
        assert_eq!(off, payload.len());
    }

    #[test]
    fn chunk_and_azimuth_contents() {
        let payload = encode_update(UUID, WaypointKind::Chunk(3, -2));
        assert_eq!(payload[0], 2, "UPDATE");
        let mut off = 18;
        let n = crate::protocol::read_varint(&payload, &mut off) as usize;
        off += n + 1;
        assert_eq!(crate::protocol::read_varint(&payload, &mut off), TYPE_CHUNK);
        assert_eq!(crate::protocol::read_varint(&payload, &mut off), 3);
        assert_eq!(crate::protocol::read_varint(&payload, &mut off), (-2i32) as u32);
        assert_eq!(off, payload.len());

        let payload = encode_update(UUID, WaypointKind::Azimuth(1.5));
        let mut off = 18;
        let n = crate::protocol::read_varint(&payload, &mut off) as usize;
        off += n + 1;
        assert_eq!(crate::protocol::read_varint(&payload, &mut off), TYPE_AZIMUTH);
        assert_eq!(f32::from_be_bytes(payload[off..off + 4].try_into().unwrap()), 1.5);
        assert_eq!(off + 4, payload.len());
    }

    #[test]
    fn untrack_is_an_empty_waypoint() {
        let payload = encode_untrack(UUID);
        assert_eq!(payload[0], OP_UNTRACK as u8);
        let mut off = 18;
        let n = crate::protocol::read_varint(&payload, &mut off) as usize;
        off += n + 1;
        assert_eq!(crate::protocol::read_varint(&payload, &mut off), TYPE_EMPTY);
        assert_eq!(off, payload.len());
    }

    #[test]
    fn kind_selection_matches_distance_and_view() {
        // 同区块附近 -> 方块坐标。
        assert_eq!(
            select_kind((8.5, 62.0, 8.5), (10.0, 62.0, 10.0)),
            WaypointKind::Position(8, 62, 8)
        );
        // 区块距离 > 2 且 < 332 -> 区块。
        assert_eq!(
            select_kind((80.0, 62.0, 8.0), (8.0, 62.0, 8.0)),
            WaypointKind::Chunk(5, 0)
        );
        // > 332 -> 方位角。
        assert!(matches!(
            select_kind((400.0, 62.0, 8.0), (8.0, 62.0, 8.0)),
            WaypointKind::Azimuth(_)
        ));
        // 正东方向的方位角是 +π/2。
        let a = azimuth_angle((0.0, 0.0, 0.0), (10.0, 0.0, 0.0));
        assert!((a - std::f32::consts::FRAC_PI_2).abs() < 1e-6, "{a}");
    }

    #[test]
    fn sync_emits_track_update_and_untrack() {
        let mut w = BlockWorld::new(9);
        w.player_uuids.insert(1, UUID);
        w.set_player_pos(1, (8.0, 62.0, 8.0));
        w.set_player_pos(2, (10.0, 62.0, 10.0));
        let first = w.sync_waypoints_for(2);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0][0], OP_TRACK as u8);

        // 一个方块内移动：blockPosition 改变 -> UPDATE。
        w.set_player_pos(1, (9.0, 62.0, 8.0));
        let second = w.sync_waypoints_for(2);
        assert_eq!(second.len(), 1);
        assert_eq!(second[0][0], OP_UPDATE as u8);

        // 走出视野：类型变化 -> 重新 TRACK（CHUNK）。
        w.set_player_pos(1, (200.0, 62.0, 8.0));
        let third = w.sync_waypoints_for(2);
        assert_eq!(third.len(), 1);
        assert_eq!(third[0][0], OP_TRACK as u8);
        let mut off = 18;
        let n = crate::protocol::read_varint(&third[0], &mut off) as usize;
        off += n + 1;
        assert_eq!(crate::protocol::read_varint(&third[0], &mut off), TYPE_CHUNK);

        // 源玩家断线 -> UNTRACK。
        w.remove_player_pos(1);
        let fourth = w.sync_waypoints_for(2);
        assert_eq!(fourth.len(), 1);
        assert_eq!(fourth[0][0], OP_UNTRACK as u8);

        // `locator_bar` 关闭 -> 不发。
        w.set_player_pos(1, (9.0, 62.0, 8.0));
        w.locator_bar = false;
        assert!(w.sync_waypoints_for(2).is_empty());
    }
}
