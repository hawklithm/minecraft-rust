//! R04.2d1 — vanilla `ExperienceOrb` (26.3) data + value splitting.
//!
//! 取证（`work/jadx-out/sources/net/minecraft/world/entity/ExperienceOrb.java`）：
//! - `getExperienceValue(max)` 把一次奖励拆成不超过 2477 的多个球
//!   （阈值 2477/1237/617/307/149/73/37/17/7/3/1）；
//! - `awardWithDirection` 逐段 `tryMergeToExisting`（同值、同 `id % 40` 组、
//!   1.0 盒内）或 `addFreshEntity`；
//! - `tick`：`age++`，`age >= 6000` 丢弃；重力 0.03、空气阻力 0.98、
//!   落地反弹 `-fallSpeed * 0.4`；每 20 tick 做一次合并扫描；
//! - `followNearbyPlayer`：8 格内最近的玩家（不含旁观/死亡），
//!   `power = 1 - sqrt(distSqr) / 8`，`delta += normalize(delta) * power^2 * 0.1`；
//! - `playerTouch`：`takeXpDelay == 0` 时置 2，给 `getValue()` 点经验，
//!   `count--`，`count == 0` 时 `discard()`。
//!
//! 边界：碰撞只做「脚下是否为实心块」的竖直近似，没有 vanilla 的
//! `moveTowardsClosestSpace` 与流体推力分支；经验修补（mending）与
//! `ClientboundTakeItemEntityPacket` 之外的拾取动画细节归 R18/R22。

use crate::block_interaction::BlockWorld;
use crate::game_packets_data::{CB_ADD_ENTITY, CB_REMOVE_ENTITIES, CB_SET_ENTITY_DATA};
use crate::protocol as p;

/// `ExperienceOrb.LIFETIME`.
pub const LIFETIME: u32 = 6000;
/// `ExperienceOrb.MAX_FOLLOW_DIST`（格，平方后用于比较）。
pub const MAX_FOLLOW_DIST: f64 = 8.0;
/// `ExperienceOrb.ORB_MERGE_DISTANCE`.
pub const ORB_MERGE_DISTANCE: f64 = 0.5;
/// `ExperienceOrb.getDefaultGravity()`.
pub const GRAVITY: f64 = 0.03;
/// `Entity.getAirDrag()` for orbs.
pub const AIR_DRAG: f64 = 0.98;
/// `ExperienceOrb.ORB_GROUPS_PER_AREA`: merge groups are `id % 40`.
pub const ORB_GROUPS: i32 = 40;
/// `ExperienceOrb.DATA_VALUE` is the first custom `defineId`, right after the
/// eight base `Entity` fields.
pub const DATA_VALUE_INDEX: u8 = 8;
/// `EntityDataSerializers.INT` = 1.
pub const INT_SERIALIZER: u32 = 1;

/// `ExperienceOrb.getExperienceValue`.
pub fn get_experience_value(max_value: i32) -> i32 {
    for threshold in [2477, 1237, 617, 307, 149, 73, 37, 17, 7, 3] {
        if max_value >= threshold {
            return threshold;
        }
    }
    1
}

/// `ExperienceOrb.awardWithDirection` splitting part: the amounts of the orbs
/// that a single award spawns (or merges into existing orbs), in order.
pub fn split_amount(mut amount: i32) -> Vec<i32> {
    let mut out = Vec::new();
    while amount > 0 {
        let value = get_experience_value(amount);
        amount -= value;
        out.push(value);
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExperienceOrb {
    pub id: u32,
    /// `DATA_VALUE` (the amount granted by one `playerTouch`).
    pub value: i32,
    /// `ExperienceOrb.count`: remaining player touches before `discard()`.
    pub count: i32,
    pub age: u32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
    pub on_ground: bool,
    /// Last position sent to clients (CB 54 is delta-coded).
    pub last_sent: (f64, f64, f64),
    /// `ServerEntity.tickCount`; `EntityType.updateInterval` for orbs is 20,
    /// so positions are only synced on that cadence.
    pub sync_ticks: u32,
}

impl ExperienceOrb {
    pub fn new(id: u32, pos: (f64, f64, f64), value: i32) -> Self {
        ExperienceOrb {
            id,
            value,
            count: 1,
            age: 0,
            x: pos.0,
            y: pos.1,
            z: pos.2,
            vx: 0.0,
            vy: 0.0,
            vz: 0.0,
            on_ground: false,
            last_sent: pos,
            sync_ticks: 0,
        }
    }

    pub fn pos(&self) -> (f64, f64, f64) {
        (self.x, self.y, self.z)
    }

    /// `canMerge(orb, id, value)`: same value and the same `id % 40` group.
    pub fn can_merge(&self, other_id: i32, value: i32) -> bool {
        (i32::try_from(self.id).unwrap_or(i32::MAX) - other_id) % ORB_GROUPS == 0
            && self.value == value
    }

    pub fn distance_sqr(&self, pos: (f64, f64, f64)) -> f64 {
        let dx = pos.0 - self.x;
        let dy = pos.1 - self.y;
        let dz = pos.2 - self.z;
        dx * dx + dy * dy + dz * dz
    }

    /// One `ExperienceOrb.tick` step of motion. `solid_at` is
    /// `Level#getBlockState(pos).isSolid()` for the block under a coordinate.
    pub fn tick_motion(&mut self, followers_eye: Option<(f64, f64, f64)>, solid_at: &dyn Fn(i32, i32, i32) -> bool) {
        if let Some((px, py, pz)) = followers_eye {
            // `followNearbyPlayer` (the caller already applied the 8 block and
            // spectator filters).
            let dx = px - self.x;
            let dy = py - self.y;
            let dz = pz - self.z;
            let len_sqr = dx * dx + dy * dy + dz * dz;
            if len_sqr > 1.0e-6 {
                let len = len_sqr.sqrt();
                let power = 1.0 - len / MAX_FOLLOW_DIST;
                let scale = power * power * 0.1;
                self.vx += dx / len * scale;
                self.vy += dy / len * scale;
                self.vz += dz / len * scale;
            }
        }
        if !self.on_ground {
            self.vy -= GRAVITY;
        }
        let fall_speed = self.vy;
        self.x += self.vx;
        self.y += self.vy;
        self.z += self.vz;
        // Vertical collision against the block below the new position.
        let block_y = (self.y - 0.001).floor() as i32;
        if solid_at(self.x.floor() as i32, block_y, self.z.floor() as i32) {
            self.y = block_y as f64 + 1.0;
            self.on_ground = true;
            if fall_speed < -GRAVITY {
                self.vy = -fall_speed * 0.4;
                self.on_ground = false;
            } else {
                self.vy = 0.0;
            }
        } else {
            self.on_ground = false;
        }
        let friction = if self.on_ground { AIR_DRAG * 0.6 } else { AIR_DRAG };
        self.vx *= friction;
        self.vz *= friction;
        self.vy *= friction;
        // Stop micro drift so an idle orb does not keep sending moves.
        if self.on_ground && self.vx.abs() < 1.0e-4 && self.vz.abs() < 1.0e-4 {
            self.vx = 0.0;
            self.vz = 0.0;
        }
        self.age += 1;
    }

    /// CB 1 `add_entity` payload for an experience orb.
    pub fn encode_add(&self) -> Vec<u8> {
        let mut buf = Vec::new();
        crate::entity_packets::AddEntityPacket {
            id: self.id,
            uuid: orb_uuid(self.id),
            entity_type_id: entity_type_id(),
            x: self.x,
            y: self.y,
            z: self.z,
            movement: (self.vx, self.vy, self.vz),
            x_rot: 0,
            y_rot: 0,
            y_head_rot: 0,
            data: 0,
        }
        .encode(&mut buf);
        buf
    }

    /// CB 101 `set_entity_data` with `DATA_VALUE` (INT serializer).
    pub fn encode_data(&self) -> Vec<u8> {
        let mut out = Vec::new();
        p::write_varint(&mut out, self.id);
        out.push(DATA_VALUE_INDEX);
        p::write_varint(&mut out, INT_SERIALIZER);
        p::write_varint(&mut out, self.value.max(0) as u32);
        out.push(0xFF);
        out
    }
}

/// Deterministic entity UUID in the same shape as item entities (version-4
/// marker byte, entity id in the high bytes) — no randomness on the wire.
pub fn orb_uuid(entity_id: u32) -> [u8; 16] {
    let mut uuid = [0u8; 16];
    uuid[0..4].copy_from_slice(&entity_id.to_be_bytes());
    uuid[0] = 0x4D;
    uuid
}

/// `EntityType.client_tracking_range` (chunks) x 16, like `ChunkMap`.
pub fn tracking_range() -> f64 {
    crate::entity_types::ENTITY_TYPES
        .by_id(entity_type_id() as usize)
        .map(|t| t.client_tracking_range as f64 * 16.0)
        .unwrap_or(96.0)
}

/// `EntityType.EXPERIENCE_ORB` registry id.
pub fn entity_type_id() -> u32 {
    use std::sync::OnceLock;
    static ID: OnceLock<u32> = OnceLock::new();
    *ID.get_or_init(|| {
        crate::entity_types::EntityRegistry::builtin()
            .id_of("experience_orb")
            .expect("experience_orb must exist in the L2 registry") as u32
    })
}

/// CB 78 `remove_entities` body.
pub fn encode_remove(ids: &[u32]) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_varint(&mut out, ids.len() as u32);
    for id in ids {
        p::write_varint(&mut out, *id);
    }
    out
}

/// Result of one world tick of orbs, consumed by the connection layer.
#[derive(Debug, Default, Clone)]
pub struct OrbTickOutcome {
    /// `(orb entity id, player key, points)` — one CB 34 per entry.
    pub taken: Vec<(u32, u64, i32)>,
    /// Orbs discarded this tick (CB 78).
    pub removed: Vec<u32>,
    /// RCON/测试可见的广播计数（真实 CB 1/101 已在 world 内广播）。
    pub spawned: Vec<u32>,
}

impl BlockWorld {
    /// `ExperienceOrb.award(level, pos, amount)` at a world position: split,
    /// merge into a matching orb when possible, otherwise spawn and broadcast.
    pub fn award_experience_at(&mut self, pos: (f64, f64, f64), amount: i32) -> Vec<u32> {
        let mut spawned = Vec::new();
        for value in split_amount(amount) {
            // `tryMergeToExisting`: random group id, then any orb in a 1.0 box.
            let group = (self.next_orb_random() % ORB_GROUPS as u32) as i32;
            let candidate = self
                .xp_orbs
                .values_mut()
                .find(|orb| orb.can_merge(group, value) && orb.distance_sqr(pos) <= 0.5 * 0.5);
            if let Some(orb) = candidate {
                orb.count += 1;
                orb.age = 0;
                let data = orb.encode_data();
                let at = orb.pos();
                let id = orb.id;
                let range = tracking_range();
                self.broadcast_entity(CB_SET_ENTITY_DATA, data, at, range);
                spawned.push(id);
                continue;
            }
            let id = self.take_entity_id();
            let mut orb = ExperienceOrb::new(id, pos, value);
            // `ExperienceOrb(Vec3 pos, Vec3 roughly, int value)`: a small
            // random impulse, mirrored here with the world's orb RNG.
            orb.vx = (self.next_orb_random() as f64 / u32::MAX as f64 - 0.5) * 0.2;
            orb.vy = (self.next_orb_random() as f64 / u32::MAX as f64) * 0.2;
            orb.vz = (self.next_orb_random() as f64 / u32::MAX as f64 - 0.5) * 0.2;
            let add = orb.encode_add();
            let data = orb.encode_data();
            let range = tracking_range();
            self.broadcast_entity(CB_ADD_ENTITY, add, pos, range);
            self.broadcast_entity(CB_SET_ENTITY_DATA, data, pos, range);
            self.xp_orbs.insert(id, orb);
            spawned.push(id);
        }
        spawned
    }

    /// `Level#tick` for every `ExperienceOrb`: motion, merge scan, pickup.
    pub fn tick_xp_orbs(&mut self) -> OrbTickOutcome {
        let mut outcome = OrbTickOutcome::default();
        // Decrement `takeXpDelay` (vanilla ticks it in `Player.tick`).
        for delay in self.player_take_xp_delay.values_mut() {
            *delay = delay.saturating_sub(1);
        }
        let players: Vec<(u64, (f64, f64, f64))> =
            self.players.iter().map(|(k, p)| (*k, *p)).collect();
        let ids: Vec<u32> = self.xp_orbs.keys().copied().collect();
        let mut removed: Vec<u32> = Vec::new();
        for id in ids {
            let Some(mut orb) = self.xp_orbs.get(&id).copied() else { continue };
            // `followNearbyPlayer`: nearest non-spectator, non-dead player
            // within 8 blocks (eye height 1.62 is the vanilla player eye).
            let mut followers: Vec<(u64, (f64, f64, f64), f64)> = players
                .iter()
                .filter(|(key, _)| {
                    self.vitals
                        .get(key)
                        .map(|v| v.game_mode != crate::vitals::GameMode::Spectator && !v.is_dead())
                        .unwrap_or(true)
                })
                .map(|(key, pos)| {
                    let eye = (pos.0, pos.1 + 1.62, pos.2);
                    (*key, eye, orb.distance_sqr(eye))
                })
                .filter(|(_, _, d)| *d <= MAX_FOLLOW_DIST * MAX_FOLLOW_DIST)
                .collect();
            followers.sort_by(|a, b| a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal));
            let eye = followers.first().map(|(_, eye, _)| *eye);
            let before = orb.pos();
            let solid = |x: i32, y: i32, z: i32| {
                crate::worldgen::is_solid(
                    self.block((x, y, z)).unwrap_or(crate::worldgen::AIR),
                )
            };
            orb.tick_motion(eye, &solid);
            if orb.age >= LIFETIME {
                removed.push(id);
                continue;
            }
            // `scanForMerges` every 20 ticks: same value + same `id % 40`.
            if orb.age % 20 == 1 {
                let group = i32::try_from(orb.id).unwrap_or(i32::MAX);
                let other = self
                    .xp_orbs
                    .values()
                    .find(|o| o.id != orb.id && o.can_merge(group, orb.value)
                        && o.distance_sqr(orb.pos()) <= 0.25)
                    .map(|o| o.id);
                if let Some(other_id) = other {
                    // `merge`: count += other.count, age = min, discard other.
                    let other = self.xp_orbs.get(&other_id).copied();
                    if let Some(other) = other {
                        orb.count += other.count;
                        orb.age = orb.age.min(other.age);
                        self.xp_orbs.remove(&other_id);
                        removed.push(other_id);
                    }
                }
            }
            // `playerTouch`: the orb is inside the player's 0.6 box.
            let pickup = players.iter().find(|(key, pos)| {
                let dist = orb.distance_sqr((pos.0, pos.1 + 0.9, pos.2));
                dist <= 1.0
                    && self.player_take_xp_delay.get(key).copied().unwrap_or(0) == 0
                    && self
                        .vitals
                        .get(key)
                        .map(|v| !v.is_dead() && v.game_mode != crate::vitals::GameMode::Spectator)
                        .unwrap_or(true)
            });
            if let Some((key, _)) = pickup {
                let key = *key;
                self.player_take_xp_delay.insert(key, 2);
                if let Some(vitals) = self.vitals.get_mut(&key) {
                    vitals.give_experience_points(orb.value);
                }
                // `ServerPlayer#take` -> CB 34 `take_item_entity`, broadcast to
                // the players tracking the orb.
                let mut buf = Vec::new();
                p::write_varint(&mut buf, id);
                p::write_varint(
                    &mut buf,
                    self.player_entity_ids.get(&key).copied().unwrap_or(0),
                );
                p::write_varint(&mut buf, 1);
                self.broadcast_entity(
                    crate::game_packets_data::CB_TAKE_ITEM_ENTITY,
                    buf,
                    orb.pos(),
                    tracking_range(),
                );
                outcome.taken.push((id, key, orb.value));
                orb.count -= 1;
                if orb.count <= 0 {
                    removed.push(id);
                    self.xp_orbs.remove(&id);
                } else {
                    self.xp_orbs.insert(id, orb);
                }
                continue;
            }
            // Only send a move when the orb actually moved (vanilla
            // `ServerEntity` skips unchanged positions).
            let moved = (orb.x - before.0).abs() > 1.0e-6
                || (orb.y - before.1).abs() > 1.0e-6
                || (orb.z - before.2).abs() > 1.0e-6;
            self.xp_orbs.insert(id, orb);
            orb.sync_ticks = orb.sync_ticks.wrapping_add(1);
            if moved && orb.sync_ticks % 20 == 0 {
                let deltas = crate::movement_packets::AxisDeltas {
                    x: crate::movement_packets::vec_delta_encode(orb.x - orb.last_sent.0),
                    y: crate::movement_packets::vec_delta_encode(orb.y - orb.last_sent.1),
                    z: crate::movement_packets::vec_delta_encode(orb.z - orb.last_sent.2),
                };
                orb.last_sent = orb.pos();
                let payload = crate::movement_packets::encode_move_entity_pos(
                    id,
                    orb.on_ground,
                    &deltas,
                );
                let range = tracking_range();
                self.broadcast_entity(
                    crate::game_packets_data::CB_MOVE_ENTITY_POS,
                    payload,
                    orb.pos(),
                    range,
                );
            }
        }
        removed.sort_unstable();
        removed.dedup();
        if !removed.is_empty() {
            let payload = encode_remove(&removed);
            self.broadcast(CB_REMOVE_ENTITIES, payload);
            outcome.removed = removed;
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn experience_value_thresholds_match_vanilla() {
        assert_eq!(get_experience_value(0), 1);
        assert_eq!(get_experience_value(1), 1);
        assert_eq!(get_experience_value(2), 1);
        assert_eq!(get_experience_value(3), 3);
        assert_eq!(get_experience_value(6), 3);
        assert_eq!(get_experience_value(7), 7);
        assert_eq!(get_experience_value(16), 7);
        assert_eq!(get_experience_value(17), 17);
        assert_eq!(get_experience_value(36), 17);
        assert_eq!(get_experience_value(37), 37);
        assert_eq!(get_experience_value(2477), 2477);
        assert_eq!(get_experience_value(100_000), 2477);
    }

    #[test]
    fn award_splits_the_total_exactly() {
        for amount in [1, 2, 3, 7, 17, 100, 2477, 2478, 10_000] {
            let parts = split_amount(amount);
            assert_eq!(parts.iter().sum::<i32>(), amount, "amount {}", amount);
            assert!(parts.iter().all(|v| *v <= 2477));
        }
    }

    #[test]
    fn merge_groups_follow_id_modulo_forty_and_value() {
        let orb = ExperienceOrb::new(83, (0.0, 64.0, 0.0), 7);
        assert!(orb.can_merge(3, 7));
        assert!(orb.can_merge(43, 7));
        assert!(!orb.can_merge(4, 7));
        assert!(!orb.can_merge(3, 3), "different value never merges");
    }

    #[test]
    fn experience_orb_registry_row_is_pinned() {
        // `entity_types_data.rs` field order == registry id: the probe uses 50.
        assert_eq!(entity_type_id(), 50);
        let kind = crate::entity_types::ENTITY_TYPES
            .by_id(entity_type_id() as usize)
            .expect("registry row");
        assert_eq!(kind.path, "experience_orb");
        assert_eq!(kind.update_interval, 20, "positions sync every 20 ticks");
        assert_eq!(kind.client_tracking_range, 6);
        assert_eq!(tracking_range(), 96.0);
    }

    #[test]
    fn orb_data_packet_is_the_int_serializer_at_index_eight() {
        let orb = ExperienceOrb::new(9, (1.0, 64.0, 2.0), 17);
        let bytes = orb.encode_data();
        let mut off = 0usize;
        assert_eq!(crate::protocol::read_varint(&bytes, &mut off), 9);
        assert_eq!(bytes[off], DATA_VALUE_INDEX);
        assert_eq!(bytes[off + 1] as u32, INT_SERIALIZER);
        assert_eq!(bytes[off + 2], 17);
        assert_eq!(*bytes.last().unwrap(), 0xFF);
    }
}
