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
use crate::nbt::{Compound, Tag};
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

const COLLISION_EPSILON: f64 = 1.0e-7;

/// One axis-aligned collision box in block-local [0,1] coordinates.
///
/// The server does not yet carry the full `VoxelShape` registry. Keep unknown
/// solid blocks on the previous full-cube approximation, while modeling slab
/// shapes from their actual 26.3 block-state property.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlockCollisionBox {
    min: [f64; 3],
    max: [f64; 3],
}

impl BlockCollisionBox {
    pub const FULL_BLOCK: Self = Self { min: [0.0; 3], max: [1.0; 3] };
    pub const BOTTOM_SLAB: Self = Self { min: [0.0; 3], max: [1.0, 0.5, 1.0] };
    pub const TOP_SLAB: Self = Self { min: [0.0, 0.5, 0.0], max: [1.0; 3] };

    pub fn for_block_state(name: &str, state_id: u32) -> Self {
        if !name.ends_with("_slab") {
            return Self::FULL_BLOCK;
        }
        match crate::state_props::state_value(state_id, "type") {
            Some("bottom") => Self::BOTTOM_SLAB,
            Some("top") => Self::TOP_SLAB,
            Some("double") => Self::FULL_BLOCK,
            // An unknown or incomplete property set must not turn a solid
            // block into a hole. All built-in SlabBlock states declare `type`.
            _ => Self::FULL_BLOCK,
        }
    }
}

const LAVA_VERTICAL_VELOCITY: f64 = 0.20000000298023224;

/// Match the vanilla lava kick's distribution while keeping local replays
/// deterministic. Vanilla's per-entity `RandomSource.create()` is not seeded
/// from saved world state, so exact per-tick samples are not recoverable.
fn lava_jitter_for_orb(world_seed: u64, id: u32, age: u32) -> (f64, f64) {
    fn unit_float(key: u64, sample: u64) -> f32 {
        let mut value = key.wrapping_add(
            0x9e3779b97f4a7c15u64.wrapping_mul(sample.wrapping_add(1)),
        );
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d049bb133111eb);
        value ^= value >> 31;
        (value >> 40) as u32 as f32 * (1.0f32 / 16_777_216.0f32)
    }

    let key = world_seed
        ^ (u64::from(id).wrapping_mul(0xd6e8feb86659fd93))
        ^ (u64::from(age).wrapping_mul(0xa0761d6478bd642f));
    let x = (unit_float(key, 0) - unit_float(key, 1)) * 0.2f32;
    let z = (unit_float(key, 2) - unit_float(key, 3)) * 0.2f32;
    (f64::from(x), f64::from(z))
}

/// Clip one movement axis against the collision boxes currently
/// exposed by the server world. Entity positions use the vanilla feet-center
/// convention; experience orbs use their registered width and height.
pub(crate) fn clip_axis_motion(
    pos: (f64, f64, f64),
    axis: usize,
    delta: f64,
    width: f64,
    height: f64,
    collision_box_at: &dyn Fn(i32, i32, i32) -> Option<BlockCollisionBox>,
) -> f64 {
    if delta == 0.0 {
        return 0.0;
    }

    let half_width = width * 0.5;
    let bounds = [
        [pos.0 - half_width, pos.0 + half_width],
        [pos.1, pos.1 + height],
        [pos.2 - half_width, pos.2 + half_width],
    ];
    let first = (bounds[axis][0].min(bounds[axis][0] + delta)).floor() as i32;
    let last = (bounds[axis][1].max(bounds[axis][1] + delta)).floor() as i32;
    let (x0, x1) = if axis == 0 {
        (first, last)
    } else {
        (bounds[0][0].floor() as i32, bounds[0][1].floor() as i32)
    };
    let (y0, y1) = if axis == 1 {
        (first, last)
    } else {
        (bounds[1][0].floor() as i32, bounds[1][1].floor() as i32)
    };
    let (z0, z1) = if axis == 2 {
        (first, last)
    } else {
        (bounds[2][0].floor() as i32, bounds[2][1].floor() as i32)
    };

    let mut clipped = delta;
    for x in x0..=x1 {
        for y in y0..=y1 {
            for z in z0..=z1 {
                let Some(shape) = collision_box_at(x, y, z) else { continue };
                let block = [x as f64, y as f64, z as f64];
                let shape_min = [
                    block[0] + shape.min[0],
                    block[1] + shape.min[1],
                    block[2] + shape.min[2],
                ];
                let shape_max = [
                    block[0] + shape.max[0],
                    block[1] + shape.max[1],
                    block[2] + shape.max[2],
                ];
                let intersects_other_axes = (0..3).all(|other| {
                    other == axis
                        || (bounds[other][1] > shape_min[other] + COLLISION_EPSILON
                            && bounds[other][0] < shape_max[other] - COLLISION_EPSILON)
                });
                if !intersects_other_axes {
                    continue;
                }

                let block_min = shape_min[axis];
                let block_max = shape_max[axis];
                if clipped > 0.0
                    && bounds[axis][1] <= block_min + COLLISION_EPSILON
                    && bounds[axis][1] + clipped > block_min
                {
                    clipped = clipped.min((block_min - bounds[axis][1]).max(0.0));
                } else if clipped < 0.0
                    && bounds[axis][0] >= block_max - COLLISION_EPSILON
                    && bounds[axis][0] + clipped < block_max
                {
                    clipped = clipped.max((block_max - bounds[axis][0]).min(0.0));
                }
            }
        }
    }
    clipped
}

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
    pub dimension: crate::storage::DimensionKey,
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

/// The entity state that survives a world restart. Runtime ids and the
/// `ServerEntity` sync phase are intentionally assigned fresh on load.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PersistedExperienceOrb {
    pub dimension: crate::storage::DimensionKey,
    pub value: i32,
    pub count: i32,
    pub age: u32,
    pub pos: (f64, f64, f64),
    pub movement: (f64, f64, f64),
    pub on_ground: bool,
}

impl PersistedExperienceOrb {
    pub fn from_runtime(orb: &ExperienceOrb) -> Self {
        PersistedExperienceOrb {
            dimension: orb.dimension,
            value: orb.value,
            count: orb.count,
            age: orb.age,
            pos: orb.pos(),
            movement: (orb.vx, orb.vy, orb.vz),
            on_ground: orb.on_ground,
        }
    }

    pub fn into_runtime(self, id: u32) -> ExperienceOrb {
        ExperienceOrb {
            id,
            dimension: self.dimension,
            value: self.value,
            count: self.count,
            age: self.age,
            x: self.pos.0,
            y: self.pos.1,
            z: self.pos.2,
            vx: self.movement.0,
            vy: self.movement.1,
            vz: self.movement.2,
            on_ground: self.on_ground,
            last_sent: self.pos,
            sync_ticks: 0,
        }
    }

    fn to_nbt(self) -> Compound {
        let mut tag = Compound::new();
        tag.put_string("id", "minecraft:experience_orb");
        if self.dimension != crate::storage::DimensionKey::Overworld {
            tag.put_string("codex:dimension", self.dimension.as_resource_location());
        }
        tag.put_list("Pos", vec![Tag::Double(self.pos.0), Tag::Double(self.pos.1), Tag::Double(self.pos.2)]);
        tag.put_list(
            "Motion",
            vec![Tag::Double(self.movement.0), Tag::Double(self.movement.1), Tag::Double(self.movement.2)],
        );
        tag.put_bool("OnGround", self.on_ground);
        // `ExperienceOrb.addAdditionalSaveData` writes these exact vanilla
        // field names and tag widths (health is not modeled by this server).
        tag.put_short("Health", 5);
        tag.put_short("Age", self.age.min(i16::MAX as u32) as i16);
        tag.put_short("Value", self.value.clamp(0, i16::MAX as i32) as i16);
        tag.put_int("Count", self.count.max(1));
        tag
    }

    fn from_nbt(tag: &Compound) -> Option<Self> {
        if tag.get_string("id") != Some("minecraft:experience_orb") {
            return None;
        }
        fn read_vec3(tag: &Compound, name: &str) -> Option<(f64, f64, f64)> {
            let Tag::List(values) = tag.get(name)? else { return None };
            if values.len() != 3 {
                return None;
            }
            let (Tag::Double(x), Tag::Double(y), Tag::Double(z)) = (&values[0], &values[1], &values[2]) else {
                return None;
            };
            if !x.is_finite() || !y.is_finite() || !z.is_finite() {
                return None;
            }
            Some((*x, *y, *z))
        }
        let pos = read_vec3(tag, "Pos")?;
        let movement = read_vec3(tag, "Motion")?;
        let value = tag.get_short("Value").unwrap_or(0).max(0) as i32;
        let age = tag.get_short("Age").unwrap_or(0).max(0) as u32;
        if age >= LIFETIME {
            return None;
        }
        let dimension = match tag.get("codex:dimension") {
            None => crate::storage::DimensionKey::Overworld,
            Some(Tag::String(name)) => crate::storage::DimensionKey::from_resource_location(name).ok()?,
            Some(_) => return None,
        };
        Some(PersistedExperienceOrb {
            dimension,
            value,
            count: tag.get_int_or("Count", 1).max(1),
            age,
            pos,
            movement,
            on_ground: tag.get_bool("OnGround").unwrap_or(false),
        })
    }
}

pub fn experience_orbs_to_nbt(orbs: &[ExperienceOrb]) -> Compound {
    let entries = orbs
        .iter()
        .filter(|orb| orb.count > 0 && orb.age < LIFETIME)
        .map(|orb| Tag::Compound(PersistedExperienceOrb::from_runtime(orb).to_nbt()))
        .collect();
    let mut root = Compound::new();
    root.put_int("DataVersion", crate::server::WORLD_VERSION as i32);
    root.put_list("ExperienceOrbs", entries);
    root
}

pub(crate) fn experience_orbs_from_nbt_checked(root: &Compound) -> Result<Vec<PersistedExperienceOrb>, String> {
    let entries=root.get_list("ExperienceOrbs").ok_or("experience orb sidecar lacks ExperienceOrbs")?;
    let mut orbs=Vec::with_capacity(entries.len());
    for (index,entry) in entries.iter().enumerate() {
        let Tag::Compound(tag)=entry else { return Err(format!("experience orb {index} is not a compound")); };
        match tag.get("codex:dimension") {
            None => {},
            Some(Tag::String(name)) => { crate::storage::DimensionKey::from_resource_location(name)?; },
            Some(_) => return Err(format!("experience orb {index} dimension must be a string")),
        }
        if let Some(orb)=PersistedExperienceOrb::from_nbt(tag) { orbs.push(orb); }
        else if tag.get_string("id") != Some("minecraft:experience_orb") ||
            tag.get_short("Age").is_none_or(|age| (age as i32) < LIFETIME as i32) {
            return Err(format!("experience orb {index} is invalid"));
        }
    }
    Ok(orbs)
}

impl ExperienceOrb {
    pub fn new(id: u32, pos: (f64, f64, f64), value: i32) -> Self {
        ExperienceOrb {
            id,
            dimension: crate::storage::DimensionKey::Overworld,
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

    /// One `ExperienceOrb.tick` step of motion. `collision_box_at` returns a
    /// block-local collision box, if the state collides with entities.
    pub fn tick_motion(
        &mut self,
        followers_eye: Option<(f64, f64, f64)>,
        underwater: bool,
        lava_jitter: Option<(f64, f64)>,
        collision_box_at: &dyn Fn(i32, i32, i32) -> Option<BlockCollisionBox>,
    ) {
        if underwater {
            // `ExperienceOrb#setUnderwaterMovement` (26.3): water replaces
            // gravity with a small upward impulse and stronger horizontal drag.
            self.vx *= 0.9900000095367432;
            self.vy = (self.vy + 5.000000237487257e-4).min(0.05999999865889549);
            self.vz *= 0.9900000095367432;
        } else if !self.on_ground {
            self.vy -= GRAVITY;
        }
        if let Some((lava_vx, lava_vz)) = lava_jitter {
            // `ExperienceOrb.tick` overrides gravity with a random horizontal
            // kick and a float-literal 0.2 upward impulse while in lava.
            self.vx = lava_vx;
            self.vy = LAVA_VERTICAL_VELOCITY;
            self.vz = lava_vz;
        }
        if let Some((px, py, pz)) = followers_eye {
            // `ExperienceOrb.tick` applies fluid/gravity motion first, then
            // `followNearbyPlayer` adds its attraction velocity.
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
        let fall_speed = self.vy;
        let entity_type = crate::entity_types::ENTITY_TYPES
            .by_id(entity_type_id() as usize)
            .expect("experience_orb entity registry row");
        let width = entity_type.width as f64;
        let height = entity_type.height as f64;

        // `Entity.move(SELF, delta)` resolves Y, X, then Z against the entity
        // bounding box and clears velocity on any clipped axis.
        let dy = clip_axis_motion(self.pos(), 1, self.vy, width, height, collision_box_at);
        self.y += dy;
        let vertical_collision_below = self.vy < 0.0 && dy > self.vy + COLLISION_EPSILON;
        if (dy - self.vy).abs() > COLLISION_EPSILON {
            self.vy = 0.0;
        }
        let dx = clip_axis_motion(self.pos(), 0, self.vx, width, height, collision_box_at);
        self.x += dx;
        if (dx - self.vx).abs() > COLLISION_EPSILON {
            self.vx = 0.0;
        }
        let dz = clip_axis_motion(self.pos(), 2, self.vz, width, height, collision_box_at);
        self.z += dz;
        if (dz - self.vz).abs() > COLLISION_EPSILON {
            self.vz = 0.0;
        }

        // A grounded orb receives a zero-Y move every tick in vanilla. Keep
        // that grounded state while its registered bbox still has support.
        let support_y = (self.y - COLLISION_EPSILON).floor() as i32;
        let half_width = width * 0.5;
        let support_x0 = (self.x - half_width + COLLISION_EPSILON).floor() as i32;
        let support_x1 = (self.x + half_width - COLLISION_EPSILON).floor() as i32;
        let support_z0 = (self.z - half_width + COLLISION_EPSILON).floor() as i32;
        let support_z1 = (self.z + half_width - COLLISION_EPSILON).floor() as i32;
        let supported = (support_x0..=support_x1).any(|x| {
            (support_z0..=support_z1).any(|z| {
                collision_box_at(x, support_y, z).is_some_and(|shape| {
                    let surface_y = support_y as f64 + shape.max[1];
                    let overlaps_x = self.x + half_width > x as f64 + shape.min[0] + COLLISION_EPSILON
                        && self.x - half_width < x as f64 + shape.max[0] - COLLISION_EPSILON;
                    let overlaps_z = self.z + half_width > z as f64 + shape.min[2] + COLLISION_EPSILON
                        && self.z - half_width < z as f64 + shape.max[2] - COLLISION_EPSILON;
                    overlaps_x
                        && overlaps_z
                        && (surface_y - self.y).abs() <= COLLISION_EPSILON * 2.0
                })
            })
        });
        let bounced = vertical_collision_below && fall_speed < -GRAVITY;
        self.on_ground = !bounced && (vertical_collision_below || supported);
        let friction = if self.on_ground { AIR_DRAG * 0.6 } else { AIR_DRAG };
        self.vx *= friction;
        self.vz *= friction;
        if bounced {
            self.vy = -fall_speed * 0.4;
        } else {
            self.vy *= friction;
        }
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

struct OrbFluidView<'a> {
    world: &'a BlockWorld,
    view: Option<&'a dyn crate::block_interaction::DimensionItemAccess>,
    dimension: crate::storage::DimensionKey,
}
impl crate::block_interaction::PlayerFluidView for OrbFluidView<'_> {
    fn min_y(&self) -> i32 { if self.dimension == crate::storage::DimensionKey::Overworld { self.world.min_y() } else { 0 } }
    fn max_y(&self) -> i32 { if self.dimension == crate::storage::DimensionKey::Overworld { self.world.max_y() } else { 256 } }
    fn chunk_loaded(&self,x:i32,z:i32)->bool {
        if self.dimension == crate::storage::DimensionKey::Overworld { self.world.chunk(x,z).is_some() }
        else { self.view.is_some_and(|v| v.chunk_loaded(self.dimension,x,z)) }
    }
    fn block(&self,pos:crate::block_interaction::Pos)->Option<u32> {
        if self.dimension == crate::storage::DimensionKey::Overworld { self.world.block(pos) }
        else { self.view?.state_at(self.dimension,pos).and_then(crate::block_states::block_of_state) }
    }
    fn state_at(&self,pos:crate::block_interaction::Pos)->u32 {
        if self.dimension == crate::storage::DimensionKey::Overworld { self.world.state_at(pos) }
        else { self.view.and_then(|v| v.state_at(self.dimension,pos)).unwrap_or(0) }
    }
    fn fluid_occupancy_state(&self,pos:crate::block_interaction::Pos)->Option<crate::fluid_dynamics::FluidState> {
        use crate::fluid_dynamics::FluidState;
        use crate::fluids::FluidKind;
        if self.dimension == crate::storage::DimensionKey::Overworld { return self.world.fluid_occupancy_state(pos); }
        let state=self.view?.state_at(self.dimension,pos)?;
        let block=crate::block_states::block_of_state(state)?;
        let kind=if block==crate::worldgen::WATER { FluidKind::Water }
            else if block==crate::worldgen::LAVA { FluidKind::Lava }
            else if crate::state_props::state_value(state,"waterlogged")==Some("true") { return Some(FluidState::source(FluidKind::Water)); }
            else { return None };
        let level=crate::state_props::state_value(state,"level")?.parse::<u8>().ok()?;
        if level==0 { Some(FluidState::source(kind)) }
        else if level<=15 { Some(FluidState::flowing(kind,8-(level&7),level>=8)) }
        else { None }
    }
}

/// `EntityFluidInteraction#update` eye test for an experience orb. `None` is
/// marks unsupported samples (including support states the pinned table marks
/// Unknown); missing chunk neighborhoods follow Native's reset-then-return-false
/// tracker behavior.
fn eye_is_in_water(world: &crate::block_interaction::BlockWorld, orb: &ExperienceOrb) -> Option<bool> {
    eye_is_in_water_with_table(world, orb, component_core::sturdy_faces::table().ok())
}

fn eye_is_in_water_with_table(
    world: &dyn crate::block_interaction::PlayerFluidView,
    orb: &ExperienceOrb,
    sturdy_table: Option<&component_core::sturdy_faces::SturdyFaceTable>,
) -> Option<bool> {
    const DEFLATE: f64 = 0.001;
    let entity_type = crate::entity_types::ENTITY_TYPES.by_id(entity_type_id() as usize)?;
    let width = entity_type.width as f64;
    let height = entity_type.height as f64;
    let eye_height = entity_type.eye_height.unwrap_or(entity_type.height * 0.85) as f64;
    let eye_y = orb.y + eye_height;
    let (min_x, max_x) = (orb.x - width * 0.5 + DEFLATE, orb.x + width * 0.5 - DEFLATE);
    let (min_y, max_y) = (orb.y + DEFLATE, orb.y + height - DEFLATE);
    let (min_z, max_z) = (orb.z - width * 0.5 + DEFLATE, orb.z + width * 0.5 - DEFLATE);
    let floor_cell = |value: f64| -> Option<i32> {
        (value.is_finite() && value >= i32::MIN as f64 && value < i32::MAX as f64)
            .then(|| value.floor() as i32)
    };
    let ceil_last_cell = |value: f64| -> Option<i32> {
        (value.is_finite() && value > i32::MIN as f64 && value <= i32::MAX as f64)
            .then(|| value.ceil() as i32 - 1)
    };
    let (x0, x1) = (floor_cell(min_x)?, ceil_last_cell(max_x)?);
    let (y0, y1) = (floor_cell(min_y)?, ceil_last_cell(max_y)?);
    let (z0, z1) = (floor_cell(min_z)?, ceil_last_cell(max_z)?);

    // Native calls hasFluidAndLoaded with x/z expanded by one block and uses
    // getChunk(FULL, false). Missing chunks clear the trackers before this gate,
    // so the observable eye-water state is false for that tick.
    let (cx0, cx1) = (x0.checked_sub(1)? >> 4, x1.checked_add(1)? >> 4);
    let (cz0, cz1) = (z0.checked_sub(1)? >> 4, z1.checked_add(1)? >> 4);
    for cx in cx0..=cx1 {
        for cz in cz0..=cz1 {
            if !world.chunk_loaded(cx, cz) {
                return Some(false);
            }
        }
    }

    let eye_x = floor_cell(orb.x)?;
    let eye_z = floor_cell(orb.z)?;
    let mut eye_unknown = false;
    for by in y0..=y1 {
        if eye_x < x0 || eye_x > x1 || eye_z < z0 || eye_z > z1 || eye_y < by as f64 {
            continue;
        }
        let pos = (eye_x, by, eye_z);
        let Some(fluid) = world.fluid_occupancy_state(pos)
            .filter(|fluid| fluid.kind == crate::fluids::FluidKind::Water)
        else { continue };
        let own_top = by as f64 + fluid.own_height() as f64;
        // EntityFluidInteraction includes the exact surface (`eyeY <= fluidTop`).
        if eye_y <= own_top {
            return Some(true);
        }

        let above = (eye_x, by + 1, eye_z);
        if world.fluid_occupancy_state(above)
            .is_some_and(|above_fluid| above_fluid.kind == crate::fluids::FluidKind::Water)
        {
            if eye_y <= by as f64 + 1.0 {
                return Some(true);
            }
        } else if fluid.source && eye_y <= by as f64 + 1.0 {
            match sturdy_table?.full_down(world.state_at(above)) {
                Some(true) => return Some(true),
                Some(false) => {}
                None => eye_unknown = true,
            }
        }
    }
    if eye_unknown { None } else { Some(false) }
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
        self.award_experience_in_dimension(crate::storage::DimensionKey::Overworld,pos,amount)
    }

    pub(crate) fn award_experience_in_dimension(&mut self, dimension: crate::storage::DimensionKey, pos: (f64, f64, f64), amount: i32) -> Vec<u32> {
        let mut spawned = Vec::new();
        for value in split_amount(amount) {
            // `tryMergeToExisting`: random group id, then any orb in a 1.0 box.
            let group = (self.next_orb_random() % ORB_GROUPS as u32) as i32;
            let candidate = self
                .xp_orbs
                .values_mut()
                .find(|orb| orb.dimension == dimension && orb.can_merge(group, value) && orb.distance_sqr(pos) <= 0.5 * 0.5);
            if let Some(orb) = candidate {
                orb.count += 1;
                orb.age = 0;
                let data = orb.encode_data();
                let at = orb.pos();
                let id = orb.id;
                let range = tracking_range();
                self.broadcast_entity_except_in_dimension(CB_SET_ENTITY_DATA, data, at, range, None, dimension);
                spawned.push(id);
                continue;
            }
            let id = self.take_entity_id();
            let mut orb = ExperienceOrb::new(id, pos, value);
            orb.dimension = dimension;
            // `ExperienceOrb(Vec3 pos, Vec3 roughly, int value)`: a small
            // random impulse, mirrored here with the world's orb RNG.
            orb.vx = (self.next_orb_random() as f64 / u32::MAX as f64 - 0.5) * 0.2;
            orb.vy = (self.next_orb_random() as f64 / u32::MAX as f64) * 0.2;
            orb.vz = (self.next_orb_random() as f64 / u32::MAX as f64 - 0.5) * 0.2;
            let add = orb.encode_add();
            let data = orb.encode_data();
            let range = tracking_range();
            self.broadcast_entity_except_in_dimension(CB_ADD_ENTITY, add, pos, range, None, dimension);
            self.broadcast_entity_except_in_dimension(CB_SET_ENTITY_DATA, data, pos, range, None, dimension);
            self.xp_orbs.insert(id, orb);
            spawned.push(id);
        }
        if !spawned.is_empty() {
            // A matching orb may have been merged instead of spawning a new
            // entity, so `spawned` means the persisted entity state changed.
            self.xp_orbs_dirty = true;
        }
        spawned
    }

    /// `Level#tick` for every `ExperienceOrb`: motion, merge scan, pickup.
    pub fn tick_xp_orbs(&mut self) -> OrbTickOutcome {
        self.tick_xp_orbs_with_dimension_view(None)
    }

    pub(crate) fn tick_xp_orbs_with_dimension_view(&mut self, view: Option<&dyn crate::block_interaction::DimensionItemAccess>) -> OrbTickOutcome {
        let mut outcome = OrbTickOutcome::default();
        // Decrement `takeXpDelay` (vanilla ticks it in `Player.tick`).
        for delay in self.player_take_xp_delay.values_mut() {
            *delay = delay.saturating_sub(1);
        }
        let players: Vec<(u64, (f64, f64, f64))> =
            self.players.iter().map(|(k, p)| (*k, *p)).collect();
        let ids: Vec<u32> = self.xp_orbs.keys().copied().collect();
        // Freeze the fluid-support classification for this tick. Unknown orbs
        // must not participate in another orb's merge scan either.
        let water_samples: std::collections::BTreeMap<u32, Option<bool>> = ids
            .iter()
            .filter_map(|id| self.xp_orbs.get(id).map(|orb| {
                let fluid = OrbFluidView { world: self, view, dimension: orb.dimension };
                (*id, eye_is_in_water_with_table(&fluid, orb, component_core::sturdy_faces::table().ok()))
            }))
            .collect();
        if !ids.is_empty() {
            // Age/motion changes each world tick; pickups, merges and expiry
            // also mutate the saved list during this pass.
            self.xp_orbs_dirty = true;
        }
        let mut removed: Vec<u32> = Vec::new();
        let mut removed_by_dimension = std::collections::BTreeMap::<crate::storage::DimensionKey, Vec<u32>>::new();
        for id in ids {
            let Some(mut orb) = self.xp_orbs.get(&id).copied() else { continue };
            if orb.dimension != crate::storage::DimensionKey::Overworld {
                let Some(access)=view else { continue };
                if ![orb.x,orb.y,orb.z,orb.vx,orb.vy,orb.vz].into_iter().all(f64::is_finite) { continue; }
                let cx0=((orb.x.min(orb.x+orb.vx)-1.5)/16.0).floor() as i32;
                let cx1=((orb.x.max(orb.x+orb.vx)+1.5)/16.0).floor() as i32;
                let cz0=((orb.z.min(orb.z+orb.vz)-1.5)/16.0).floor() as i32;
                let cz1=((orb.z.max(orb.z+orb.vz)+1.5)/16.0).floor() as i32;
                if i64::from(cx1)-i64::from(cx0)>16 || i64::from(cz1)-i64::from(cz0)>16 ||
                    (cx0..=cx1).any(|x| (cz0..=cz1).any(|z| !access.chunk_loaded(orb.dimension,x,z))) { continue; }
            }
            // `followNearbyPlayer`: nearest non-spectator, non-dead player
            // within 8 blocks (eye height 1.62 is the vanilla player eye).
            let mut followers: Vec<(u64, (f64, f64, f64), f64)> = players
                .iter()
                .filter(|(key, _)| {
                    self.player_dimension(*key) == orb.dimension && self.vitals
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
            let dimension = orb.dimension;
            let collision_box = |x: i32, y: i32, z: i32| {
                let pos = (x, y, z);
                let state=if dimension == crate::storage::DimensionKey::Overworld {
                    self.block(pos).map(|_| self.state_at(pos))?
                } else { view?.state_at(dimension,pos)? };
                let id=crate::block_states::block_of_state(state)?;
                if !crate::worldgen::is_solid(id) {
                    return None;
                }
                let name = crate::worldgen::block_name(id);
                Some(BlockCollisionBox::for_block_state(&name, state))
            };
            let underwater = *water_samples.get(&id).expect("orb fluid sample for tick");
            let block_pos = (orb.x.floor() as i32, orb.y.floor() as i32, orb.z.floor() as i32);
            let fluid_view = OrbFluidView { world: self, view, dimension: orb.dimension };
            let lava_jitter = crate::block_interaction::PlayerFluidView::fluid_occupancy_state(&fluid_view, block_pos)
                .filter(|fluid| fluid.block_id() == crate::worldgen::LAVA)
                .map(|_| lava_jitter_for_orb(self.seed, orb.id, orb.age));
            match underwater {
                Some(underwater) => orb.tick_motion(eye, underwater, lava_jitter, &collision_box),
                None => {
                    // Non-native conservative fallback for a dynamic support
                    // shape or invalid pinned table: preserve motion state,
                    // but keep entity age and its ordinary non-motion tick work advancing.
                    orb.age += 1;
                }
            }
            if orb.age >= LIFETIME {
                // `Entity#discard()`: the orb leaves the level in the same tick
                // it expires. Leaving it in the map would re-queue CB 78 on
                // every subsequent tick and keep the entity alive forever.
                self.xp_orbs.remove(&id);
                removed.push(id);
                removed_by_dimension.entry(orb.dimension).or_default().push(id);
                continue;
            }
            // `scanForMerges` every 20 ticks: same value + same `id % 40`.
            if underwater.is_some() && orb.age % 20 == 1 {
                let group = i32::try_from(orb.id).unwrap_or(i32::MAX);
                let other = self
                    .xp_orbs
                    .values()
                    .find(|o| o.id != orb.id && o.dimension == orb.dimension && o.can_merge(group, orb.value)
                        && matches!(water_samples.get(&o.id), Some(Some(_)))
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
                        removed_by_dimension.entry(orb.dimension).or_default().push(other_id);
                    }
                }
            }
            // `ServerEntity.sendChanges` advances its per-entity update phase
            // on every surviving tick, whether the orb is moving or is touched.
            // Keep both the phase and the last-sent baseline in the world map.
            let moved = (orb.x - before.0).abs() > 1.0e-6
                || (orb.y - before.1).abs() > 1.0e-6
                || (orb.z - before.2).abs() > 1.0e-6;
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
                self.broadcast_entity_except_in_dimension(
                    crate::game_packets_data::CB_MOVE_ENTITY_POS, payload, orb.pos(), range, None, orb.dimension,
                );
            }
            self.xp_orbs.insert(id, orb);
            if underwater.is_none() {
                // Dynamic camera support is outside the pinned model. Keep
                // age/expiry and sync phase moving, but don't use the retained
                // position for pickup or merging this tick.
                continue;
            }
            // `playerTouch`: the orb is inside the player's 0.6 box.
            let pickup = players.iter().find(|(key, pos)| {
                let dist = orb.distance_sqr((pos.0, pos.1 + 0.9, pos.2));
                self.player_dimension(*key) == orb.dimension && dist <= 1.0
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
                self.broadcast_entity_except_in_dimension(
                    crate::game_packets_data::CB_TAKE_ITEM_ENTITY, buf, orb.pos(), tracking_range(), None, orb.dimension,
                );
                outcome.taken.push((id, key, orb.value));
                orb.count -= 1;
                if orb.count <= 0 {
                    removed.push(id);
                    removed_by_dimension.entry(orb.dimension).or_default().push(id);
                    self.xp_orbs.remove(&id);
                } else {
                    self.xp_orbs.insert(id, orb);
                }
                continue;
            }
        }
        removed.sort_unstable();
        removed.dedup();
        if !removed.is_empty() {
            for (dimension, ids) in removed_by_dimension {
                let payload=encode_remove(&ids);
                let viewers:Vec<_>=self.broadcast_cursors.keys().copied()
                    .filter(|key| self.player_dimension(*key)==dimension).collect();
                for viewer in viewers { self.send_to(viewer,CB_REMOVE_ENTITIES,payload.clone()); }
                for id in ids { self.entity_seen_by.remove(&id); }
            }
            outcome.removed = removed;
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world_with_orb_fluid_halo(seed: u64) -> crate::block_interaction::BlockWorld {
        let mut world = crate::block_interaction::BlockWorld::new(seed);
        // Orb tests use x/z=0.5, whose native one-block halo touches chunk -1.
        for cx in -1..=0 {
            for cz in -1..=0 {
                world.get_or_generate(cx, cz);
            }
        }
        world
    }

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
    fn horizontal_collision_clips_orb_at_full_cube() {
        let mut orb = ExperienceOrb::new(84, (0.5, 64.0, 0.5), 1);
        orb.on_ground = true;
        orb.vx = 0.8;
        let wall = |x, y, z| {
            ((x, y, z) == (1, 64, 0)).then_some(BlockCollisionBox::FULL_BLOCK)
        };

        orb.tick_motion(None, false, None, &wall);

        assert!((orb.x - 0.75).abs() < 1.0e-9, "orb bbox must stop at the wall: x={}", orb.x);
        assert_eq!(orb.vx, 0.0, "Entity.move clears velocity on a clipped axis");
    }

    #[test]
    fn horizontal_collision_clips_in_both_directions() {
        let mut orb = ExperienceOrb::new(85, (1.5, 64.0, 0.5), 1);
        orb.on_ground = true;
        orb.vx = -1.0;
        let wall = |x, y, z| {
            ((x, y, z) == (0, 64, 0)).then_some(BlockCollisionBox::FULL_BLOCK)
        };

        orb.tick_motion(None, false, None, &wall);

        assert!((orb.x - 1.25).abs() < 1.0e-9, "orb bbox must stop at the wall: x={}", orb.x);
        assert_eq!(orb.vx, 0.0, "Entity.move clears velocity on a clipped axis");
    }

    #[test]
    fn bottom_slab_does_not_collide_with_the_empty_upper_half() {
        let mut orb = ExperienceOrb::new(93, (0.5, 65.1, 0.5), 1);
        orb.vy = -0.2;
        // The old collision callback reports the slab as a full solid cube.
        let slab_block = |x, y, z| {
            ((x, y, z) == (0, 64, 0)).then_some(BlockCollisionBox::BOTTOM_SLAB)
        };

        orb.tick_motion(None, false, None, &slab_block);

        assert!(
            (orb.y - 64.87).abs() < 1.0e-9,
            "a bottom slab only occupies y=64..64.5, so the orb should pass through its upper half: y={}",
            orb.y,
        );
    }

    #[test]
    fn bottom_slab_collision_clips_at_half_height() {
        let mut orb = ExperienceOrb::new(94, (0.5, 64.7, 0.5), 1);
        orb.vy = -0.2;
        let slab = |x, y, z| {
            ((x, y, z) == (0, 64, 0)).then_some(BlockCollisionBox::BOTTOM_SLAB)
        };

        orb.tick_motion(None, false, None, &slab);

        assert!((orb.y - 64.5).abs() < 1.0e-9, "bottom slab top is y=64.5: {}", orb.y);
        assert!((orb.vy - 0.092).abs() < 1.0e-9, "slab collision keeps the vanilla bounce");
        assert!(!orb.on_ground, "the orb is airborne after bouncing");
    }

    #[test]
    fn world_tick_uses_the_slab_block_state_collision_shape() {
        let mut world = crate::block_interaction::BlockWorld::new(0);
        world.get_or_generate(0, 0);
        let slab_id = crate::block_interaction::block_registry()
            .id_of("stone_slab")
            .expect("vanilla stone_slab block") as u32;
        assert!(world.set_block_with_props(
            (0, 64, 0),
            slab_id,
            &[("type", "bottom"), ("waterlogged", "false")],
        ));
        assert_eq!(
            crate::state_props::state_value(world.state_at((0, 64, 0)), "type"),
            Some("bottom"),
        );

        let mut orb = ExperienceOrb::new(95, (0.5, 65.1, 0.5), 1);
        orb.vy = -0.2;
        world.xp_orbs.insert(orb.id, orb);
        world.tick_xp_orbs();

        let orb = world.xp_orbs.get(&95).expect("orb remains in the world");
        assert!((orb.y - 64.87).abs() < 1.0e-9, "orb falls through empty slab half: {}", orb.y);
    }

    #[test]
    fn slab_collision_box_matches_bottom_top_and_double_states() {
        let slab_id = crate::block_interaction::block_registry()
            .id_of("stone_slab")
            .expect("vanilla stone_slab block") as u32;

        for (kind, expected) in [
            ("bottom", BlockCollisionBox::BOTTOM_SLAB),
            ("top", BlockCollisionBox::TOP_SLAB),
            ("double", BlockCollisionBox::FULL_BLOCK),
        ] {
            let state_id = crate::state_props::state_id(slab_id, &[("type", kind)])
                .expect("valid vanilla slab state");
            assert_eq!(
                BlockCollisionBox::for_block_state("stone_slab", state_id),
                expected,
                "collision shape for {kind} slab",
            );
        }
    }

    #[test]
    fn edge_support_uses_the_full_orb_bbox_and_bounce_leaves_ground() {
        let ledge = |x, y, z| {
            ((x, y, z) == (0, 63, 0)).then_some(BlockCollisionBox::FULL_BLOCK)
        };
        let mut resting = ExperienceOrb::new(86, (1.1, 64.0, 0.5), 1);
        resting.on_ground = true;
        resting.tick_motion(None, false, None, &ledge);
        assert!(resting.on_ground, "overlapping the ledge with the bbox provides support");

        let mut falling = ExperienceOrb::new(87, (0.5, 64.02, 0.5), 1);
        falling.vy = -0.2;
        falling.tick_motion(None, false, None, &ledge);
        assert!((falling.y - 64.0).abs() < 1.0e-9);
        assert!((falling.vy - 0.092).abs() < 1.0e-9, "downward collision retains vanilla bounce");
        assert!(!falling.on_ground, "an orb that has bounced is airborne");
    }

    #[test]
    fn lava_block_pushes_experience_orb_upward() {
        let mut world = crate::block_interaction::BlockWorld::new(0);
        world.get_or_generate(0, 0);
        assert!(world.set_block((0, 64, 0), crate::worldgen::LAVA));

        let orb = ExperienceOrb::new(96, (0.5, 64.25, 0.5), 1);
        world.xp_orbs.insert(orb.id, orb);
        world.tick_xp_orbs();

        let orb = world.xp_orbs.get(&96).expect("orb remains in lava");
        let (lava_vx, lava_vz) = lava_jitter_for_orb(0, 96, 0);
        assert!((orb.y - (64.25 + LAVA_VERTICAL_VELOCITY)).abs() < 1.0e-8,
            "vanilla's lava tick replaces gravity with +0.2 y motion: {}", orb.y);
        assert!((orb.x - (0.5 + lava_vx)).abs() < 1.0e-9);
        assert!((orb.z - (0.5 + lava_vz)).abs() < 1.0e-9);
        assert!((orb.vy - LAVA_VERTICAL_VELOCITY * AIR_DRAG).abs() < 1.0e-9);
        assert!(lava_vx.abs() < 0.2 && lava_vz.abs() < 0.2);
        assert_eq!(lava_jitter_for_orb(0, 96, 0), (lava_vx, lava_vz));
        assert_ne!(lava_jitter_for_orb(0, 96, 0), lava_jitter_for_orb(0, 96, 1));
    }

    #[test]
    fn moving_orb_persists_server_entity_sync_phase() {
        let mut world = crate::block_interaction::BlockWorld::new(0);
        world.get_or_generate(0, 0);
        world.register_broadcast_listener(1);
        for y in 64..=80 {
            assert!(world.set_block((0, y, 0), crate::worldgen::LAVA));
        }

        let orb = ExperienceOrb::new(96, (0.5, 64.25, 0.5), 1);
        world.xp_orbs.insert(orb.id, orb);
        for tick in 1..20 {
            world.tick_xp_orbs();
            assert_eq!(world.xp_orbs[&96].sync_ticks, tick,
                "ServerEntity tickCount must persist after world tick {tick}");
            assert!(!world.broadcast_log.iter().any(|entry| {
                entry.packet_id == crate::game_packets_data::CB_MOVE_ENTITY_POS
            }));
        }

        world.tick_xp_orbs();
        let orb = world.xp_orbs.get(&96).expect("orb remains in lava column");
        assert_eq!(orb.sync_ticks, 20);
        assert_eq!(orb.last_sent, orb.pos());
        assert_eq!(
            world.broadcast_log.iter()
                .filter(|entry| entry.packet_id == crate::game_packets_data::CB_MOVE_ENTITY_POS)
                .count(),
            1,
            "a moved orb must publish once at its 20-tick update interval",
        );
    }

    #[test]
    fn overworld_orb_ignores_other_dimension_players_for_following_and_pickup() {
        use crate::storage::DimensionKey::{TheEnd,TheNether};
        let run=|dimension| {
            let mut world=crate::block_interaction::BlockWorld::new(0);
            world.players.insert(1,(0.5,64.25,0.5));
            world.test_set_player_dimension(1,dimension);
            world.xp_orbs.insert(96,ExperienceOrb::new(96,(0.5,64.25,0.5),1));
            let outcome=world.tick_xp_orbs();
            (outcome.taken,world.xp_orbs.get(&96).copied())
        };
        let mut baseline=crate::block_interaction::BlockWorld::new(0);
        baseline.xp_orbs.insert(96,ExperienceOrb::new(96,(0.5,64.25,0.5),1));
        baseline.tick_xp_orbs();
        let expected=baseline.xp_orbs[&96];
        for dimension in [TheNether,TheEnd] {
            let (taken,orb)=run(dimension);
            assert!(taken.is_empty()); assert_eq!(orb,Some(expected),"other-dimension player cannot attract the orb");
        }
        let (taken,_)=run(crate::storage::DimensionKey::Overworld);
        assert_eq!(taken,vec![(96,1,1)]);
    }

    #[test]
    fn partial_orb_pickup_still_advances_server_entity_sync_phase() {
        let mut world = crate::block_interaction::BlockWorld::new(0);
        world.players.insert(1, (0.5, 64.25, 0.5));

        let mut orb = ExperienceOrb::new(96, (0.5, 64.25, 0.5), 1);
        orb.count = 2;
        world.xp_orbs.insert(orb.id, orb);
        let outcome = world.tick_xp_orbs();

        assert_eq!(outcome.taken, vec![(96, 1, 1)]);
        let orb = world.xp_orbs.get(&96).expect("merged orb remains after one touch");
        assert_eq!(orb.count, 1);
        assert_eq!(orb.sync_ticks, 1,
            "a live orb's update interval advances even on a player-touch tick");
    }

    #[test]
    fn lava_motion_is_applied_before_player_following() {
        let mut orb = ExperienceOrb::new(97, (0.5, 64.25, 0.5), 1);
        let no_collision = |_: i32, _: i32, _: i32| None;

        orb.tick_motion(
            Some((0.5, 65.25, 0.5)),
            false,
            Some((0.1, -0.1)),
            &no_collision,
        );

        let follow_y = (1.0 - 1.0 / MAX_FOLLOW_DIST).powi(2) * 0.1;
        let expected_vy = (LAVA_VERTICAL_VELOCITY + follow_y) * AIR_DRAG;
        assert!((orb.y - (64.25 + LAVA_VERTICAL_VELOCITY + follow_y)).abs() < 1.0e-9);
        assert!((orb.vy - expected_vy).abs() < 1.0e-9);
        assert!((orb.vx - 0.1 * AIR_DRAG).abs() < 1.0e-9);
        assert!((orb.vz + 0.1 * AIR_DRAG).abs() < 1.0e-9);
    }

    #[test]
    fn an_experience_orb_in_water_uses_buoyancy_before_gravity() {
        let mut world = world_with_orb_fluid_halo(0);
        assert!(world.set_block((0, 64, 0), crate::worldgen::WATER));
        let mut orb = ExperienceOrb::new(88, (0.5, 64.0, 0.5), 1);
        orb.vx = 0.1;
        world.xp_orbs.insert(orb.id, orb);

        world.tick_xp_orbs();

        let orb = world.xp_orbs.get(&88).expect("orb remains alive");
        assert!(
            (orb.x - 0.599).abs() < 1.0e-9,
            "underwater x drag happens before movement: {}",
            orb.x
        );
        assert!(
            (orb.y - 64.0005).abs() < 1.0e-9,
            "water applies upward motion: {}",
            orb.y
        );
        assert!(
            (orb.vx - 0.09702).abs() < 1.0e-9,
            "water drag and air drag both apply: {}",
            orb.vx
        );
        assert!(
            (orb.vy - 0.00049).abs() < 1.0e-9,
            "water buoyancy replaces gravity: {}",
            orb.vy
        );
    }

    #[test]
    fn experience_orb_water_eye_obeys_flow_height_and_same_fluid_above() {
        let mut world = world_with_orb_fluid_halo(0);
        assert!(world.set_fluid_raw(
            (0, 64, 0),
            crate::fluid_dynamics::FluidState::flowing(
                crate::fluids::FluidKind::Water,
                6,
                false,
            ),
        ));

        let inside_partial_flow = ExperienceOrb::new(89, (0.5, 64.1, 0.5), 1);
        let above_partial_flow = ExperienceOrb::new(90, (0.5, 64.3, 0.5), 1);
        assert_eq!(eye_is_in_water(&world, &inside_partial_flow), Some(true));
        assert_eq!(eye_is_in_water(&world, &above_partial_flow), Some(false));

        assert!(world.set_block((0, 65, 0), crate::worldgen::WATER));
        let extended_source = ExperienceOrb::new(91, (0.5, 64.5, 0.5), 1);
        assert_eq!(
            eye_is_in_water(&world, &extended_source), Some(true),
            "same water above raises the source fluid surface to the cell top"
        );
    }

    #[test]
    fn experience_orb_eye_samples_waterlogged_stair_fluid_height() {
        let mut world = world_with_orb_fluid_halo(0);
        let mut dry_world = world_with_orb_fluid_halo(0);
        let stairs = crate::worldgen::block_id("oak_stairs").expect("oak stairs");
        let pos = (0, 64, 0);
        assert!(dry_world.set_block_with_props(pos, stairs, &[
            ("facing", "north"), ("half", "bottom"), ("shape", "straight"), ("waterlogged", "false"),
        ]));
        assert!(world.set_block_with_props(pos, stairs, &[
            ("facing", "north"), ("half", "bottom"), ("shape", "straight"), ("waterlogged", "true"),
        ]));

        let eye_below_source_surface = ExperienceOrb::new(92, (0.5, 64.3, 0.5), 1);
        let eye_above_source_surface = ExperienceOrb::new(93, (0.5, 64.5, 0.5), 1);
        assert_eq!(eye_is_in_water(&dry_world, &eye_below_source_surface), Some(false), "dry stair has no fluid state");
        assert_eq!(eye_is_in_water(&world, &eye_below_source_surface), Some(true));
        assert_eq!(eye_is_in_water(&world, &eye_above_source_surface), Some(false),
            "source water in a waterlogged stair has 8/9 height without same fluid above");
        assert!(world.fluid_state(pos).is_none(), "the fluid tick map remains separate");

        assert!(world.set_block_with_props((0, 65, 0), stairs, &[
            ("facing", "north"), ("half", "bottom"), ("shape", "straight"), ("waterlogged", "true"),
        ]));
        assert_eq!(eye_is_in_water(&world, &eye_above_source_surface), Some(true),
            "same water above extends the lower source surface to the cell top");
    }

    #[test]
    fn experience_orb_camera_height_uses_full_down_support_table() {
        let fixtures = [
            ("air", crate::worldgen::AIR, None, Some(false)),
            ("stone", crate::worldgen::STONE, None, Some(true)),
            ("stone_slab_bottom", crate::worldgen::block_id("stone_slab").unwrap(), Some("bottom"), Some(true)),
            ("stone_slab_top", crate::worldgen::block_id("stone_slab").unwrap(), Some("top"), Some(false)),
        ];
        let support = component_core::sturdy_faces::table().expect("pinned sturdy table");
        for (index, (label, above_id, slab_type, expected)) in fixtures.into_iter().enumerate() {
            let mut world = world_with_orb_fluid_halo(0x8910 + index as u64);
            let stairs = crate::worldgen::block_id("oak_stairs").expect("oak stairs");
            assert!(world.set_block_with_props((0, 64, 0), stairs, &[
                ("facing", "north"), ("half", "bottom"), ("shape", "straight"), ("waterlogged", "true"),
            ]));
            if let Some(kind) = slab_type {
                assert!(world.set_block_with_props((0, 65, 0), above_id, &[("type", kind), ("waterlogged", "false")]));
            } else {
                assert!(world.set_block((0, 65, 0), above_id));
            }
            let orb = ExperienceOrb::new(100 + index as u32, (0.5, 64.5, 0.5), 1);
            assert_eq!(
                eye_is_in_water_with_table(&world, &orb, Some(support)),
                expected,
                "camera FULL/DOWN result for {label}",
            );
        }
    }

    #[test]
    fn experience_orb_same_water_above_precedes_support_answer_and_unknowns_fail_closed() {
        let mut world = world_with_orb_fluid_halo(0x8915);
        let stairs = crate::worldgen::block_id("oak_stairs").expect("oak stairs");
        let slab = crate::worldgen::block_id("stone_slab").expect("stone slab");
        assert!(world.set_block_with_props((0, 64, 0), stairs, &[
            ("facing", "north"), ("half", "bottom"), ("shape", "straight"), ("waterlogged", "true"),
        ]));
        assert!(world.set_block_with_props((0, 65, 0), slab, &[("type", "top"), ("waterlogged", "true")]));
        let orb = ExperienceOrb::new(110, (0.5, 64.5, 0.5), 1);
        let table = component_core::sturdy_faces::table().expect("pinned sturdy table");
        let upper_state = world.state_at((0, 65, 0));
        assert_eq!(table.full_down(upper_state), Some(false), "top slab is not full-sturdy DOWN");
        assert_eq!(eye_is_in_water(&world, &orb), Some(true),
            "same water above extends height before the sturdy-face query");
        assert!(world.fluid_state((0, 65, 0)).is_none(), "waterlogged occupancy stays outside fluid ticking");

        assert!(world.set_block((0, 65, 0), crate::worldgen::block_id("powder_snow").unwrap()));
        assert_eq!(eye_is_in_water(&world, &orb), None,
            "dynamic sturdy states are Unknown rather than dry");

        assert!(world.set_block((0, 65, 0), crate::worldgen::STONE));
        assert_eq!(eye_is_in_water_with_table(&world, &orb, None), None,
            "a missing or invalid sturdy table is Unknown when camera height needs it");
    }

    #[test]
    fn experience_orb_eye_surface_comparison_is_inclusive_and_checks_integer_top_cell() {
        let mut world = world_with_orb_fluid_halo(0x8916);
        let water = crate::worldgen::block_id("water").expect("water");
        assert!(world.set_block((0, 64, 0), water));
        assert!(world.set_block((0, 65, 0), crate::worldgen::AIR));
        let eye_height = (0.5_f32 * 0.85_f32) as f64;
        let surface = 64.0 + crate::fluids::own_height(8) as f64;
        let exactly_at_surface = ExperienceOrb::new(111, (0.5, surface - eye_height, 0.5), 1);
        assert_eq!(eye_is_in_water(&world, &exactly_at_surface), Some(true),
            "Native compares eyeY <= fluidTop");

        let at_cell_top = ExperienceOrb::new(112, (0.5, 65.0 - eye_height, 0.5), 1);
        assert_eq!(eye_is_in_water(&world, &at_cell_top), Some(false),
            "floor(eyeY) selects y=65, while lower source ends at 8/9");
        assert!(world.set_block((0, 65, 0), water));
        assert_eq!(eye_is_in_water(&world, &at_cell_top), Some(true),
            "the lower fluid cell is included at the exact integer top when water continues above");
    }

    #[test]
    fn experience_orb_unloaded_margin_matches_native_reset_to_dry() {
        let mut world = crate::block_interaction::BlockWorld::new(0x8917);
        world.get_or_generate(0, 0);
        assert!(world.set_block((14, 64, 8), crate::worldgen::WATER));
        assert!(world.set_block((14, 65, 8), crate::worldgen::STONE));
        let orb = ExperienceOrb::new(113, (14.8, 64.5, 8.5), 1);
        let loaded_chunks = world.chunks.len();
        assert_eq!(eye_is_in_water(&world, &orb), Some(false),
            "Native resets the prior tracker before missing hasFluidAndLoaded returns");
        assert_eq!(world.chunks.len(), loaded_chunks, "sampler must not load the missing margin chunk");
    }

    #[test]
    fn experience_orb_height_limits_match_void_air_and_empty_fluid() {
        let mut world = world_with_orb_fluid_halo(0x8919);
        let eye_height = (0.5_f32 * 0.85_f32) as f64;
        let min_y = world.min_y();
        let max_y = world.max_y();
        assert!(world.set_block((0, min_y, 0), crate::worldgen::WATER));
        let orb_at_bottom = ExperienceOrb::new(115, (0.5, min_y as f64 - eye_height, 0.5), 1);
        assert_eq!(eye_is_in_water(&world, &orb_at_bottom), Some(true),
            "the in-range cell at min build height still exposes its water fluid state");

        assert!(world.set_block((0, max_y - 1, 0), crate::worldgen::WATER));
        let orb_at_top = ExperienceOrb::new(116, (0.5, max_y as f64 - eye_height, 0.5), 1);
        assert_eq!(eye_is_in_water(&world, &orb_at_top), Some(false),
            "the above cell is outside build height: Native returns VOID_AIR/EMPTY (the horizontal halo is loaded), so it is neither water nor FULL/DOWN-sturdy");
    }

    #[test]
    fn unknown_dynamic_camera_support_preserves_orb_motion_in_real_world_tick() {
        let mut world = world_with_orb_fluid_halo(0x8918);
        let stairs = crate::worldgen::block_id("oak_stairs").expect("oak stairs");
        let powder_snow = crate::worldgen::block_id("powder_snow").expect("dynamic powder snow");
        assert!(world.set_block_with_props((0, 64, 0), stairs, &[
            ("facing", "north"), ("half", "bottom"), ("shape", "straight"), ("waterlogged", "true"),
        ]));
        assert!(world.set_block((0, 65, 0), powder_snow));
        let mut orb = ExperienceOrb::new(114, (0.5, 64.5, 0.5), 1);
        orb.vx = 0.2;
        orb.vy = 0.3;
        orb.vz = -0.4;
        let initial = (orb.pos(), orb.vx, orb.vy, orb.vz, orb.on_ground);
        assert_eq!(eye_is_in_water(&world, &orb), None);
        world.xp_orbs.insert(orb.id, orb);

        world.tick_xp_orbs();

        let ticked = world.xp_orbs.get(&orb.id).expect("orb remains in the world");
        assert_eq!((ticked.pos(), ticked.vx, ticked.vy, ticked.vz, ticked.on_ground), initial,
            "Unknown support preserves position and motion state");
        assert_eq!(ticked.age, 1, "entity age still advances while the motion fallback is isolated");
        assert_eq!(ticked.sync_ticks, 1, "entity tracking tick still advances");
    }

    #[test]
    fn unknown_dynamic_camera_support_does_not_pick_up_at_retained_position() {
        let mut world = world_with_orb_fluid_halo(0x8920);
        let stairs = crate::worldgen::block_id("oak_stairs").expect("oak stairs");
        let powder_snow = crate::worldgen::block_id("powder_snow").expect("dynamic powder snow");
        assert!(world.set_block_with_props((0, 64, 0), stairs, &[
            ("facing", "north"), ("half", "bottom"), ("shape", "straight"), ("waterlogged", "true"),
        ]));
        assert!(world.set_block((0, 65, 0), powder_snow));
        world.players.insert(1, (0.5, 64.0, 0.5));
        world.vitals.insert(1, crate::vitals::Vitals::default());
        world.player_take_xp_delay.insert(1, 0);
        let orb = ExperienceOrb::new(120, (0.5, 64.5, 0.5), 7);
        assert_eq!(eye_is_in_water(&world, &orb), None);
        world.xp_orbs.insert(orb.id, orb);

        let outcome = world.tick_xp_orbs();

        assert!(outcome.taken.is_empty(), "Unknown position must not cause playerTouch");
        assert_eq!(world.vitals[&1].xp_total, 0, "no experience is awarded at the retained position");
        assert_eq!(world.player_take_xp_delay[&1], 0, "pickup cooldown is unchanged");
        assert_eq!(world.xp_orbs[&120].count, 1, "the orb remains available");
    }

    #[test]
    fn known_orb_does_not_merge_into_unknown_dynamic_camera_orb() {
        let mut world = world_with_orb_fluid_halo(0x8921);
        let stairs = crate::worldgen::block_id("oak_stairs").expect("oak stairs");
        let powder_snow = crate::worldgen::block_id("powder_snow").expect("dynamic powder snow");
        assert!(world.set_block_with_props((0, 64, 0), stairs, &[
            ("facing", "north"), ("half", "bottom"), ("shape", "straight"), ("waterlogged", "true"),
        ]));
        assert!(world.set_block((0, 65, 0), powder_snow));
        let unknown = ExperienceOrb::new(120, (0.6, 64.5, 0.5), 7);
        let known = ExperienceOrb::new(160, (1.05, 64.5, 0.5), 7);
        assert_eq!(eye_is_in_water(&world, &unknown), None);
        assert_eq!(eye_is_in_water(&world, &known), Some(false));
        world.xp_orbs.insert(unknown.id, unknown);
        world.xp_orbs.insert(known.id, known);

        let outcome = world.tick_xp_orbs();

        assert!(outcome.removed.is_empty(), "a known orb cannot consume an Unknown-position orb");
        assert_eq!(world.xp_orbs.len(), 2);
        assert_eq!(world.xp_orbs[&120].count, 1);
        assert_eq!(world.xp_orbs[&160].count, 1);
        assert_eq!(world.xp_orbs[&120].age, 1);
        assert_eq!(world.xp_orbs[&160].age, 1);
    }

    #[test]
    fn underwater_player_following_is_applied_after_buoyancy() {
        let mut orb = ExperienceOrb::new(92, (0.5, 64.0, 0.5), 1);
        let no_collision = |_: i32, _: i32, _: i32| None;

        orb.tick_motion(Some((0.5, 64.5, 0.5)), true, None, &no_collision);

        let expected_vy = (0.0005000000237487257 + 0.087890625) * 0.98;
        assert!(
            (orb.vy - expected_vy).abs() < 1.0e-9,
            "water update precedes follow acceleration; vy={} expected={}",
            orb.vy,
            expected_vy
        );
    }

    #[test]
    fn experience_orb_registry_row_is_pinned() {
        // `entity_types_data.rs` field order == registry id: the probe uses 50.
        assert_eq!(entity_type_id(), 50);
        let kind = crate::entity_types::ENTITY_TYPES
            .by_id(entity_type_id() as usize)
            .expect("registry row");
        assert_eq!(kind.width, 0.5);
        assert_eq!(kind.height, 0.5);
        assert_eq!(kind.path, "experience_orb");
        assert_eq!(kind.update_interval, 20, "positions sync every 20 ticks");
        assert_eq!(kind.client_tracking_range, 6);
        assert_eq!(tracking_range(), 96.0);
    }

    /// E391: `ExperienceOrb#tick` ends with `if (this.age >= 6000) discard();`.
    /// The expiry branch must therefore drop the orb from the world, not only
    /// queue a CB 78 removal: a leaked orb stays in `xp_orbs`, is re-queued for
    /// removal on every later tick and keeps re-broadcasting CB 78 forever.
    #[test]
    fn expired_orb_is_removed_from_the_world() {
        let mut world = crate::block_interaction::BlockWorld::new(0);
        let mut orb = ExperienceOrb::new(95, (0.5, 64.25, 0.5), 3);
        orb.age = LIFETIME;
        world.xp_orbs.insert(orb.id, orb);

        let outcome = world.tick_xp_orbs();
        assert_eq!(outcome.removed, vec![95], "the expiry tick broadcasts CB 78");
        assert!(
            !world.xp_orbs.contains_key(&95),
            "an expired orb must leave the world, not linger in xp_orbs"
        );

        // The next tick must be silent: nothing left to expire or broadcast.
        let again = world.tick_xp_orbs();
        assert!(
            again.removed.is_empty(),
            "an expired orb must not be re-removed every tick, got {:?}",
            again.removed
        );
        assert!(
            !world.xp_orbs.contains_key(&95),
            "the expired orb must stay gone"
        );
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
