//! E140：战斗投射物（`AbstractArrow`）运行时。
//!
//! 反编译依据 `work/jadx-out/sources/net/minecraft/world/entity/projectile/arrow/AbstractArrow.java`：
//!  - `ARROW_BASE_DAMAGE = 2.0`（L114）；
//!  - `getAirDrag() = 0.99`（L271-274）、`getDefaultGravity() = 0.05`（L330-333）；
//!  - `WATER_INERTIA = 0.6`（L117），水中每 tick 先乘该惯性；
//!  - 每 tick 顺序：先按 `deltaMovement` 位移（带碰撞裁剪），再乘空气阻力，最后加重力（L236-268）；
//!  - 命中方块：`pos -= sign(v) * 0.05`、`deltaMovement = ZERO`、`inGround = true`（L544-551）；
//!  - 命中实体：`damage = ceil(clamp(|v| * baseDamage, 0, i32::MAX))`，穿透等级 0 时立即
//!    `discard()`（L413-427 / L486-489）；
//!  - `tickDespawn`：插地后 `life++`，到 1200 tick 移除（L367-372）。
//!
//! 边界（与 FINDINGS_LEDGER.md E140 一致）：服务端没有逐方块碰撞形状表，方块命中用
//! 「非空气/非流体 = 实心立方体」的近似，以 0.1 格步进采样并二分首碰；实体使用线段
//! 与碰撞盒首交，碰撞盒按 `ProjectileUtil` 的 0.3 格膨胀。

use crate::block_interaction::BlockWorld;
use crate::entity_types::ENTITY_TYPES;

/// `EntityType.ARROW` 的注册表 id。E144 修正：此前硬编码的 7 是错的——注册顺序
/// 是 acacia_boat=0 … armor_stand=5、**arrow=6**（`entity_types_data.rs`）。
pub fn arrow_entity_type_id() -> u32 {
    crate::entity_types::ENTITY_TYPES.id_of("arrow").unwrap_or(6) as u32
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ArrowKind {
    #[default]
    Normal,
    Spectral,
}

pub fn projectile_entity_type_id(kind: ArrowKind) -> u32 {
    let name = match kind { ArrowKind::Normal => "arrow", ArrowKind::Spectral => "spectral_arrow" };
    crate::entity_types::ENTITY_TYPES.id_of(name).unwrap_or_else(|| match kind { ArrowKind::Normal => 6, ArrowKind::Spectral => 7 }) as u32
}
pub const ARROW_GRAVITY: f64 = 0.05;
pub const ARROW_AIR_DRAG: f64 = 0.99;
pub const ARROW_WATER_DRAG: f64 = 0.6;
pub const ARROW_BASE_DAMAGE: f32 = 2.0;
/// `tickDespawn`：插地后 1200 tick 消失。
pub const ARROW_LIFETIME: u32 = 1200;
/// `EntityType.ARROW` 的尺寸（0.5 × 0.5）。
pub const ARROW_WIDTH: f64 = 0.5;
pub const ARROW_HEIGHT: f64 = 0.5;
/// `ProjectileUtil.getEntityHitResult` 把实体碰撞盒向外膨胀 0.3。
pub const ARROW_HIT_INFLATE: f64 = 0.3;
/// `AbstractArrow.FLAG_CRIT` in the inherited arrow entity-data flags byte.
pub const ARROW_CRITICAL_METADATA_FLAG: u8 = 0x01;
/// 扫掠判定步长（格）。
const SWEEP_STEP: f64 = 0.1;

/// Native `AbstractArrow.Pickup` subset required by ordinary and creative bow shots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrowPickup {
    Allowed,
    CreativeOnly,
}

/// 一支飞行中的箭（`AbstractArrow` 的服务端状态）。
#[derive(Debug, Clone)]
pub struct Arrow {
    pub id: u32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
    /// 发射者（连接 key）；`None` = 无主（例如发射者已离线）。
    pub owner: Option<u64>,
    /// Native Projectile.leftOwner: once the swept arrow box no longer overlaps
    /// the owner's root vehicle/passenger collision group, owner immunity ends.
    pub left_owner: bool,
    /// Native `AbstractArrow.isCritArrow()` state, synchronized in the flags byte.
    pub critical: bool,
    /// Native pickup policy; creative arrows must not enter survival inventories.
    pub pickup: ArrowPickup,
    pub kind: ArrowKind,
    /// One-count selected arrow stack restored by successful ground pickup.
    pub pickup_stack: Option<crate::inventory::Stack>,
    pub in_ground: bool,
    /// Native `AbstractArrow.shakeTime`: ground pickup stays blocked until
    /// seven ticks after landing have elapsed.
    pub shake_time: u8,
    pub in_ground_time: u32,
    /// 上一 tick 已广播给客户端的坐标（`ServerEntity` 的 lastSentPos）。
    pub last_sent: (f64, f64, f64),
    /// 刚生成：本 tick 只入队 CB 2，不参与物理（vanilla 下一 tick 才 tick）。
    pub spawn_tick_pending: bool,
    /// E149: 存活 tick 计数，用于 `update_interval`（箭 = 20）门控。
    pub sync_ticks: u32,
    /// `Entity.random` approximation, independent from the level loot RNG.
    pub critical_rng: crate::core::Xoroshiro128PlusPlus,
}

impl Arrow {
    pub fn pos(&self) -> (f64, f64, f64) {
        (self.x, self.y, self.z)
    }

    pub fn velocity(&self) -> (f64, f64, f64) {
        (self.vx, self.vy, self.vz)
    }

    /// Value for the `AbstractArrow.ID_FLAGS` metadata byte at spawn/pairing.
    pub fn entity_flags_byte(&self) -> u8 {
        if self.critical { ARROW_CRITICAL_METADATA_FLAG } else { 0 }
    }

    fn speed(&self) -> f64 {
        (self.vx * self.vx + self.vy * self.vy + self.vz * self.vz).sqrt()
    }
}

/// Minimal live thrown pearl state; owner is the stable player runtime key.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ThrownPearl {
    #[serde(skip)] pub id: u32,
    pub owner: u64,
    pub pos: (f64, f64, f64),
    pub velocity: (f64, f64, f64),
    #[serde(skip)] pub spawn_tick_pending: bool,
}
impl ThrownPearl {
    pub fn validate(&self) -> bool {
        [self.pos.0,self.pos.1,self.pos.2,self.velocity.0,self.velocity.1,self.velocity.2].iter().all(|v| v.is_finite())
            && self.pos.0.abs() <= 30_000_000.0 && self.pos.2.abs() <= 30_000_000.0
            && self.pos.1.abs() <= 20_000_000.0 && self.velocity.0.abs() <= 100.0
            && self.velocity.1.abs() <= 100.0 && self.velocity.2.abs() <= 100.0
    }
    pub fn add_packet(&self, owner_id: Option<u32>) -> Vec<u8> {
        let mut uuid = [0u8;16]; uuid[..4].copy_from_slice(&self.id.to_be_bytes()); uuid[4]=0x50; uuid[15]=1;
        let kind=crate::entity_types::ENTITY_TYPES.id_of("ender_pearl").expect("ender pearl type") as u32;
        let mut out=Vec::new();
        crate::entity_packets::AddEntityPacket { id:self.id, uuid, entity_type_id:kind,
            x:self.pos.0,y:self.pos.1,z:self.pos.2,movement:self.velocity,
            x_rot:0,y_rot:0,y_head_rot:0,data:owner_id.unwrap_or(0) }.encode(&mut out); out
    }
}

/// 命中一个生物。
#[derive(Debug, Clone)]
pub struct ArrowHit {
    pub arrow: u32,
    pub victim: u32,
    /// `ceil(|v| * 2.0)`（`AbstractArrow#onHitEntity`）。
    pub amount: f32,
    pub died: bool,
    pub pos: (f64, f64, f64),
    pub drops: Vec<(u32, u32)>,
    pub hurt_yaw: f32,
    pub spectral: bool,
}

#[derive(Debug, Default)]
pub struct ProjectileOutcome {
    /// 本 tick 新生成的箭（连接层发 CB 2 `add_entity`）。
    pub spawned: Vec<Arrow>,
    pub(crate) spawned_pearls: Vec<ThrownPearl>,
    pub(crate) pearl_moves: Vec<(u32,(f64,f64,f64))>,
    /// 位移：`(id, dx, dy, dz)`，相对 `last_sent` 的增量。
    pub moves: Vec<(u32, f64, f64, f64)>,
    pub removed: Vec<u32>,
    pub hits: Vec<ArrowHit>,
    pub player_hits: Vec<PlayerArrowHit>,
    pub(crate) crystal_explosions: Vec<crate::mob_ai::AiOutcome>,
}

/// Native `Player.aiStep` asks `Level#getEntities` for entities intersecting
/// the walking player's bounding box inflated by (1.0, 0.5, 1.0). The pinned
/// 26.3 entity dimensions are player 0.6x1.8 and arrow 0.5x0.5. Entity queries
/// use strict AABB intersection, so touching exactly at a boundary is not a
/// pickup candidate.
fn arrow_intersects_walking_player_pickup_query(
    arrow: &Arrow,
    player: &(f64, f64, f64),
) -> bool {
    const PLAYER_HALF_WIDTH: f64 = 0.3;
    const PLAYER_HEIGHT: f64 = 1.8;
    const PLAYER_QUERY_XZ_INFLATE: f64 = 1.0;
    const PLAYER_QUERY_Y_INFLATE: f64 = 0.5;
    const ARROW_HALF_WIDTH: f64 = 0.25;
    const ARROW_HEIGHT: f64 = 0.5;

    let player_query_min = (
        player.0 - PLAYER_HALF_WIDTH - PLAYER_QUERY_XZ_INFLATE,
        player.1 - PLAYER_QUERY_Y_INFLATE,
        player.2 - PLAYER_HALF_WIDTH - PLAYER_QUERY_XZ_INFLATE,
    );
    let player_query_max = (
        player.0 + PLAYER_HALF_WIDTH + PLAYER_QUERY_XZ_INFLATE,
        player.1 + PLAYER_HEIGHT + PLAYER_QUERY_Y_INFLATE,
        player.2 + PLAYER_HALF_WIDTH + PLAYER_QUERY_XZ_INFLATE,
    );
    let arrow_min = (arrow.x - ARROW_HALF_WIDTH, arrow.y, arrow.z - ARROW_HALF_WIDTH);
    let arrow_max = (arrow.x + ARROW_HALF_WIDTH, arrow.y + ARROW_HEIGHT, arrow.z + ARROW_HALF_WIDTH);

    player_query_min.0 < arrow_max.0
        && player_query_max.0 > arrow_min.0
        && player_query_min.1 < arrow_max.1
        && player_query_max.1 > arrow_min.1
        && player_query_min.2 < arrow_max.2
        && player_query_max.2 > arrow_min.2
}

impl ProjectileOutcome {
    pub fn merge(&mut self, other: ProjectileOutcome) {
        self.spawned.extend(other.spawned);
        self.spawned_pearls.extend(other.spawned_pearls);
        self.pearl_moves.extend(other.pearl_moves);
        self.moves.extend(other.moves);
        self.removed.extend(other.removed);
        self.hits.extend(other.hits);
        self.player_hits.extend(other.player_hits);
        self.crystal_explosions.extend(other.crystal_explosions);
    }

    pub fn is_empty(&self) -> bool {
        self.spawned.is_empty()
            && self.spawned_pearls.is_empty()
            && self.pearl_moves.is_empty()
            && self.moves.is_empty()
            && self.removed.is_empty()
            && self.hits.is_empty()
            && self.player_hits.is_empty()
            && self.crystal_explosions.is_empty()
    }
}

/// `Mth.ceil(clamp(speed * ARROW_BASE_DAMAGE, 0, i32::MAX))`。
pub fn arrow_damage(speed: f64) -> f32 {
    (speed * ARROW_BASE_DAMAGE as f64).clamp(0.0, i32::MAX as f64).ceil() as f32
}

fn arrow_damage_with_critical_roll(
    base: i32,
    critical: bool,
    next_int: impl FnOnce(i32) -> i32,
) -> i32 {
    if !critical {
        return base;
    }
    let bound = base / 2 + 2;
    let bonus = next_int(bound);
    (i64::from(base) + i64::from(bonus)).min(i64::from(i32::MAX)) as i32
}

fn arrow_damage_with_rng(
    speed: f64,
    critical: bool,
    rng: &mut crate::core::Xoroshiro128PlusPlus,
) -> f32 {
    let base = arrow_damage(speed) as i32;
    arrow_damage_with_critical_roll(base, critical, |bound| rng.next_int_bounded(bound)) as f32
}

fn is_solid_at(world: &BlockWorld, pos: (i32, i32, i32)) -> bool {
    world
        .block(pos)
        .is_some_and(crate::worldgen::is_solid)
}

fn is_water_at(world: &BlockWorld, pos: (f64, f64, f64)) -> bool {
    let p = (pos.0.floor() as i32, pos.1.floor() as i32, pos.2.floor() as i32);
    matches!(world.block(p), Some(id) if id == crate::worldgen::WATER)
}

/// 箭的 0.5×0.5 碰撞盒是否与实心方块相交。采样 8 个角点；一个角落在实心块里
/// 就算命中（服务端没有精确 VoxelShape，见模块注释的边界说明）。
fn arrow_hits_block(world: &BlockWorld, pos: (f64, f64, f64)) -> bool {
    let hx = ARROW_WIDTH * 0.5;
    for &dx in &[-hx, hx] {
        for &dy in &[0.0, ARROW_HEIGHT] {
            for &dz in &[-hx, hx] {
                let p = (
                    (pos.0 + dx).floor() as i32,
                    (pos.1 + dy).floor() as i32,
                    (pos.2 + dz).floor() as i32,
                );
                if is_solid_at(world, p) {
                    return true;
                }
            }
        }
    }
    false
}

/// First segment parameter entering an axis-aligned box.
fn segment_aabb_t(
    start: (f64, f64, f64),
    end: (f64, f64, f64),
    min: (f64, f64, f64),
    max: (f64, f64, f64),
) -> Option<f64> {
    let mut near: f64 = 0.0;
    let mut far: f64 = 1.0;
    for axis in 0..3 {
        let origin = [start.0, start.1, start.2][axis];
        let delta = [end.0 - start.0, end.1 - start.1, end.2 - start.2][axis];
        let low = [min.0, min.1, min.2][axis];
        let high = [max.0, max.1, max.2][axis];
        if delta.abs() < 1e-12 {
            if origin < low || origin > high { return None; }
            continue;
        }
        let a = (low - origin) / delta;
        let b = (high - origin) / delta;
        near = near.max(a.min(b));
        far = far.min(a.max(b));
        if near > far { return None; }
    }
    (far >= 0.0 && near <= 1.0).then_some(near.clamp(0.0, 1.0))
}

fn mob_hit_t(world: &BlockWorld, id: u32, start: (f64, f64, f64), end: (f64, f64, f64)) -> Option<f64> {
    if world.is_mob_dying(id) {
        return None;
    }
    let Some(mob) = world.mobs.get(&id) else { return None };
    let Some(t) = ENTITY_TYPES.by_id(mob.entity_type as usize) else { return None };
    let hw = t.width as f64 * 0.5 + ARROW_HIT_INFLATE;
    let h = t.height as f64 + ARROW_HIT_INFLATE;
    segment_aabb_t(
        start, end,
        (mob.x - hw, mob.y - ARROW_HIT_INFLATE, mob.z - hw),
        (mob.x + hw, mob.y + h, mob.z + hw),
    )
}

fn player_hit_t(world: &BlockWorld, key: u64, start: (f64, f64, f64), end: (f64, f64, f64)) -> Option<f64> {
    // This projectile collection belongs to the legacy Overworld.
    if world.player_dimension(key) != crate::storage::DimensionKey::Overworld { return None; }
    let pos = world.players.get(&key)?;
    let hw = 0.3 + ARROW_HIT_INFLATE;
    segment_aabb_t(
        start, end,
        (pos.0 - hw, pos.1 - ARROW_HIT_INFLATE, pos.2 - hw),
        (pos.0 + hw, pos.1 + 1.8 + ARROW_HIT_INFLATE, pos.2 + hw),
    )
}

fn first_block_hit_t(
    world: &BlockWorld,
    start: (f64, f64, f64),
    end: (f64, f64, f64),
    steps: u32,
) -> Option<f64> {
    let at = |t: f64| (
        start.0 + (end.0 - start.0) * t,
        start.1 + (end.1 - start.1) * t,
        start.2 + (end.2 - start.2) * t,
    );
    let mut previous = 0.0;
    for i in 1..=steps {
        let current = i as f64 / steps as f64;
        if arrow_hits_block(world, at(current)) {
            let (mut low, mut high) = (previous, current);
            for _ in 0..16 {
                let middle = (low + high) * 0.5;
                if arrow_hits_block(world, at(middle)) { high = middle; } else { low = middle; }
            }
            return Some(high);
        }
        previous = current;
    }
    None
}

/// Native `Projectile#isOutsideOwnerCollisionRange`: expand the arrow AABB
/// toward its current movement, inflate by one block, then test the owner's
/// root vehicle and pickable passengers. The world currently models player
/// owners and a single minecart rider; boats and general passenger graphs are
/// outside this projectile model.
fn arrow_left_owner(world: &BlockWorld, arrow: &Arrow) -> bool {
    let Some(owner) = arrow.owner else { return true; };
    if !world.player_entity_ids.contains_key(&owner) {
        // A stale position entry is not a resolved Native entity reference.
        return true;
    }
    let Some(&(px, py, pz)) = world.players.get(&owner) else {
        // EntityReference#getEntity resolves to null after the owner leaves.
        return true;
    };
    let h = ARROW_WIDTH * 0.5;
    let mut min = (arrow.x - h, arrow.y, arrow.z - h);
    let mut max = (arrow.x + h, arrow.y + ARROW_HEIGHT, arrow.z + h);
    min.0 += arrow.vx.min(0.0);
    min.1 += arrow.vy.min(0.0);
    min.2 += arrow.vz.min(0.0);
    max.0 += arrow.vx.max(0.0);
    max.1 += arrow.vy.max(0.0);
    max.2 += arrow.vz.max(0.0);
    min.0 -= 1.0; min.1 -= 1.0; min.2 -= 1.0;
    max.0 += 1.0; max.1 += 1.0; max.2 += 1.0;

    let intersects = |other_min: (f64, f64, f64), other_max: (f64, f64, f64)| {
        min.0 < other_max.0 && max.0 > other_min.0
            && min.1 < other_max.1 && max.1 > other_min.1
            && min.2 < other_max.2 && max.2 > other_min.2
    };
    let player_half = 0.3;
    if intersects((px - player_half, py, pz - player_half),
                  (px + player_half, py + 1.8, pz + player_half)) {
        return false;
    }
    // Minecart is the only modeled vehicle/passenger link. Approximate its
    // native 0.98 x 0.7 body from the current cart position; collision shapes,
    // additional passengers, and boats are not represented in this world model.
    if let Some(cart) = world.minecarts.values().find(|cart| cart.rider == Some(owner)) {
        let half = crate::minecart::MINECART_WIDTH * 0.5;
        if intersects((cart.x - half, cart.y, cart.z - half),
                      (cart.x + half, cart.y + crate::minecart::MINECART_HEIGHT, cart.z + half)) {
            return false;
        }
    }
    true
}

fn arrow_can_hit_player_from_state(world: &BlockWorld, arrow: &Arrow, target: u64) -> bool {
    if arrow.owner == Some(target) {
        // Native ServerPlayer#hurtServer still gates arrow-owner damage through
        // canHarmPlayer, hence PvP must be enabled even for a returning arrow.
        let pvp_enabled = match world.game_rules.get("minecraft:pvp") {
            Ok(Some(crate::game_rules_saved_data::RuleValue::Bool(enabled))) => enabled,
            Ok(None) => true,
            _ => false,
        };
        return arrow.left_owner && pvp_enabled && world.players_team_can_harm(target, target);
    }
    world.arrow_can_hit_player(arrow.owner, target)
}

impl BlockWorld {
    pub(crate) fn spawn_ender_pearl(&mut self, owner: u64, pos: (f64,f64,f64), velocity: (f64,f64,f64)) -> bool {
        let id = self.take_entity_id();
        let pearl = ThrownPearl { id, owner, pos, velocity, spawn_tick_pending: true };
        if !pearl.validate() { return false; }
        self.ender_pearls.insert(id, pearl);
        self.ender_pearls_dirty = true;
        true
    }

    /// `Projectile#shoot` + `AbstractArrow(level, owner, x, eyeY - 0.1, z)`：
    /// 从 `origin` 以 `velocity`（格/tick）发射一支箭，返回实体 id。
    pub fn shoot_arrow(
        &mut self,
        owner: Option<u64>,
        origin: (f64, f64, f64),
        velocity: (f64, f64, f64),
    ) -> u32 {
        self.spawn_arrow(owner, origin, velocity, false, ArrowPickup::Allowed, ArrowKind::Normal,
            crate::items::item_registry().id_of("arrow").map(|id| crate::inventory::Stack::of(id as u32, 1)))
    }

    /// Bow-specific spawn API. Creative shots use Native's CREATIVE_ONLY pickup
    /// policy; survival shots remain ordinary pickup-allowed arrows.
    pub fn shoot_bow_arrow(
        &mut self,
        owner: Option<u64>,
        origin: (f64, f64, f64),
        velocity: (f64, f64, f64),
        critical: bool,
        creative: bool,
    ) -> u32 {
        self.spawn_arrow(
            owner, origin, velocity, critical,
            if creative { ArrowPickup::CreativeOnly } else { ArrowPickup::Allowed },
            ArrowKind::Normal,
            crate::items::item_registry().id_of("arrow").map(|id| crate::inventory::Stack::of(id as u32, 1)),
        )
    }

    pub fn shoot_bow_projectile(
        &mut self,
        owner: Option<u64>,
        origin: (f64, f64, f64),
        velocity: (f64, f64, f64),
        critical: bool,
        creative: bool,
        kind: ArrowKind,
        pickup_stack: crate::inventory::Stack,
    ) -> u32 {
        self.spawn_arrow(
            owner,
            origin,
            velocity,
            critical,
            if creative { ArrowPickup::CreativeOnly } else { ArrowPickup::Allowed },
            kind,
            Some(pickup_stack.with_count(1)),
        )
    }

    fn spawn_arrow(
        &mut self,
        owner: Option<u64>,
        origin: (f64, f64, f64),
        velocity: (f64, f64, f64),
        critical: bool,
        pickup: ArrowPickup,
        kind: ArrowKind,
        pickup_stack: Option<crate::inventory::Stack>,
    ) -> u32 {
        let id = self.take_entity_id();
        self.projectiles.insert(
            id,
            Arrow {
                id,
                x: origin.0,
                y: origin.1,
                z: origin.2,
                vx: velocity.0,
                vy: velocity.1,
                vz: velocity.2,
                owner,
                left_owner: false,
                critical,
                pickup,
                kind,
                pickup_stack,
                in_ground: false,
                shake_time: 0,
                in_ground_time: 0,
                last_sent: origin,
                spawn_tick_pending: true,
                sync_ticks: 0,
                // shortcut: Native Entity.random is independently seeded; use a
                // per-arrow seed so critical hits do not consume level loot RNG.
                critical_rng: crate::core::Xoroshiro128PlusPlus::new(
                    (self.seed ^ (id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)) as i64,
                ),
            },
        );
        self.pending_arrow_spawns.push(id);
        id
    }

    pub fn arrow_count(&self) -> usize {
        self.projectiles.len()
    }

    pub fn arrow_pos(&self, id: u32) -> Option<(f64, f64, f64)> {
        self.projectiles.get(&id).map(|a| a.pos())
    }

    pub fn arrow_in_ground(&self, id: u32) -> Option<bool> {
        self.projectiles.get(&id).map(|a| a.in_ground)
    }

    /// `AbstractArrow#playerTouch`: `Inventory.add` must accept the whole pickup
    /// stack before the arrow is removed. Inventory dirty/state sync runs through
    /// the existing connection tick path.
    fn pickup_ground_arrow(&mut self, arrow: &Arrow) -> bool {
        // `AbstractArrow.playerTouch` rejects grounded arrows throughout the
        // post-hit shake interval, even though the world tick still advances it.
        if !arrow.in_ground || arrow.shake_time > 0 {
            return false;
        }
        let touching = |key: &u64, pos: &(f64, f64, f64)| {
            if self.player_dimension(*key) != crate::storage::DimensionKey::Overworld { return false; }
            let vitals = self.vitals.get(key);
            let alive = vitals.map_or(true, |v| !v.is_dead());
            let not_spectator = vitals.map_or(true, |v| {
                v.game_mode != crate::vitals::GameMode::Spectator
            });
            // Native passenger queries use the union of player and vehicle
            // AABBs. Keep the existing passenger approximation until vehicle
            // dimensions/pose are modeled; ordinary walking uses the exact query.
            let in_pickup_query = if self.cart_ridden_by(*key).is_some() {
                (arrow.x - pos.0).abs() <= 1.0
                    && (arrow.z - pos.2).abs() <= 1.0
                    && arrow.y >= pos.1 - 0.5
                    && arrow.y <= pos.1 + 2.0
            } else {
                arrow_intersects_walking_player_pickup_query(arrow, pos)
            };
            alive && not_spectator && in_pickup_query
        };
        if arrow.pickup == ArrowPickup::CreativeOnly {
            // Native `tryPickup(CREATIVE_ONLY)` only returns hasInfiniteMaterials;
            // it removes the arrow without adding any item to any inventory.
            let Some(key) = self.players.iter().find_map(|(key, pos)| {
                (touching(key, pos)
                    && self.vitals.get(key).is_some_and(|v| {
                        v.game_mode == crate::vitals::GameMode::Creative
                    })).then_some(*key)
            }) else { return false };
            self.broadcast_arrow_pickup(arrow, key);
            return true;
        }
        let Some(pickup_stack) = arrow.pickup_stack.clone() else { return false };
        if pickup_stack.is_empty() {
            return false;
        }
        let mut candidates: Vec<(u64, f64)> = self.players.iter()
            .filter_map(|(key, pos)| {
                touching(key, pos).then_some((
                    *key,
                    (arrow.x - pos.0).powi(2) + (arrow.y - pos.1).powi(2)
                        + (arrow.z - pos.2).powi(2),
                ))
            })
            .collect();
        candidates.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        for (key, _) in candidates {
            let Some(inv) = self.inventories.get_mut(&key) else { continue };
            if inv.space_for(&pickup_stack) < pickup_stack.count {
                continue;
            }
            let before_inventory = inv.clone();
            let before: Vec<_> = (0..crate::inventory::SLOT_COUNT)
                .map(|slot| inv.slot(slot)).collect();
            let leftover = inv.add_stack(pickup_stack.clone());
            if leftover != 0 {
                *inv = before_inventory;
                continue;
            }
            let changed = (0..crate::inventory::SLOT_COUNT)
                .any(|slot| inv.slot(slot) != before[slot]);
            if !changed {
                *inv = before_inventory;
                continue;
            }
            inv.bump_state();
            inv.pickups = inv.pickups.saturating_add(1);
            self.broadcast_arrow_pickup(arrow, key);
            return true;
        }
        false
    }

    fn broadcast_arrow_pickup(&mut self, arrow: &Arrow, player_key: u64) {
        let Some(player_id) = self.player_entity_ids.get(&player_key).copied() else { return };
        let mut payload = Vec::new();
        crate::protocol::write_varint(&mut payload, arrow.id);
        crate::protocol::write_varint(&mut payload, player_id);
        crate::protocol::write_varint(&mut payload, 1);
        let range = crate::entity_types::ENTITY_TYPES
            .by_id(projectile_entity_type_id(arrow.kind) as usize)
            .map(|entity_type| entity_type.client_tracking_range as f64 * 16.0)
            .unwrap_or(512.0);
        self.broadcast_entity(
            crate::game_packets_data::CB_TAKE_ITEM_ENTITY,
            payload,
            arrow.pos(),
            range,
        );
    }

    /// 20 Hz 门控（与 fluid/spawn/AI/redstone 相同的模式）。
    pub fn tick_projectiles_at(&mut self, now: std::time::Instant) -> ProjectileOutcome {
        const STEP: std::time::Duration = std::time::Duration::from_millis(50);
        const MAX_CATCH_UP: u32 = 4;
        let mut outcome = ProjectileOutcome::default();
        let Some(mut last) = self.last_projectile_tick else {
            self.last_projectile_tick = Some(now);
            return outcome;
        };
        let mut ran = 0;
        while now.duration_since(last) >= STEP && ran < MAX_CATCH_UP {
            outcome.merge(self.tick_projectiles());
            last += STEP;
            ran += 1;
        }
        if ran > 0 {
            self.last_projectile_tick = Some(last);
        }
        outcome
    }

    pub fn tick_projectiles(&mut self) -> ProjectileOutcome {
        let mut out = ProjectileOutcome::default();
        // 本 tick 新生成的箭：只上报 CB 2，物理从下一 tick 开始。
        let pending: Vec<u32> = std::mem::take(&mut self.pending_arrow_spawns);
        for id in pending {
            if let Some(a) = self.projectiles.get(&id) {
                out.spawned.push(a.clone());
            }
        }
        let ids: Vec<u32> = self.projectiles.keys().copied().collect();
        for id in ids {
            let Some(mut a) = self.projectiles.get(&id).cloned() else { continue };
            if a.spawn_tick_pending {
                a.spawn_tick_pending = false;
                self.projectiles.insert(id, a);
                continue;
            }
            // Native Projectile#tick calls checkLeftOwner before AbstractArrow
            // movement. The flag is monotonic for this projectile's lifetime.
            if !a.left_owner && arrow_left_owner(self, &a) {
                a.left_owner = true;
            }
            let mut removed = false;
            if a.in_ground {
                // Native AbstractArrow.tick decrements shakeTime before the
                // grounded branch; playerTouch is eligible on the tick it
                // reaches zero.
                a.shake_time = a.shake_time.saturating_sub(1);
                // `tickDespawn`：插地后只累计计时，不再移动。
                a.in_ground_time += 1;
                if self.pickup_ground_arrow(&a) {
                    self.projectiles.remove(&id);
                    out.removed.push(id);
                    removed = true;
                } else if a.in_ground_time >= ARROW_LIFETIME {
                    self.projectiles.remove(&id);
                    out.removed.push(id);
                    removed = true;
                }
            } else if let Some(hit) = self.step_arrow(&mut a) {
                if let Some((target, pos, amount)) = hit.entity {
                    match target {
                        ArrowTarget::Mob(victim) => {
                            let source = crate::damage::DamageSource {
                                position: Some(pos),
                                cause_kind: crate::damage::DamageEntityKind::PreScaledDifficulty,
                                ..crate::damage::DamageSource::of_type("arrow")
                            };
                            if let Some(mob_hit) = self.hurt_mob(victim, amount, &source) {
                                if mob_hit.died {
                                    for (index, (item, count)) in mob_hit.drops.iter().enumerate() {
                                        let drop_id = self.take_entity_id();
                                        let offset = 0.25 * (index as f64 % 4.0) - 0.375;
                                        let drop_pos = (
                                            mob_hit.pos.0 + offset,
                                            mob_hit.pos.1 + 0.25,
                                            mob_hit.pos.2 - offset,
                                        );
                                        let mut dropped = crate::inventory::DroppedItem::new(
                                            drop_id, drop_pos, *item, *count,
                                        );
                                        if mob_hit.extended_drops.contains(item) {
                                            dropped.extended_lifetime = true;
                                        }
                                        self.dropped_items.insert(drop_id, dropped);
                                        self.pending_item_spawns.push(drop_id);
                                    }
                                }
                                out.hits.push(ArrowHit {
                                    arrow: id,
                                    victim,
                                    amount,
                                    died: mob_hit.died,
                                    pos: mob_hit.pos,
                                    drops: mob_hit.drops.clone(),
                                    hurt_yaw: mob_hit.outcome.hurt_yaw,
                                    spectral: a.kind == ArrowKind::Spectral,
                                });
                            }
                        }
                        ArrowTarget::Crystal(crystal_id) => {
                            let owner = a.owner.and_then(|key| self.player_entity_ids.get(&key).copied());
                            if let Some(explosion) = self.detonate_end_crystal(crystal_id, owner) {
                                out.crystal_explosions.push(explosion);
                            }
                        }
                        ArrowTarget::Player(victim_key) => {
                            let cause_entity = a.owner
                                .and_then(|owner| self.player_entity_ids.get(&owner).copied())
                                .map(|id| id as i32);
                            let victim_entity_id = self.player_entity_ids[&victim_key] as i32;
                            let source = crate::damage::DamageSource {
                                cause_entity,
                                direct_entity: Some(id as i32),
                                cause_kind: if cause_entity.is_some() {
                                    crate::damage::DamageEntityKind::Player
                                } else {
                                    crate::damage::DamageEntityKind::None
                                },
                                position: Some(pos),
                                ..crate::damage::DamageSource::of_type("arrow")
                            };
                            if let Some(outcome) = self.hurt_player_from_projectile(
                                victim_key, amount, &source,
                            ) {
                                out.player_hits.push(PlayerArrowHit {
                                    arrow: id,
                                    victim_key,
                                    victim_entity_id,
                                    amount,
                                    pos,
                                    source,
                                    outcome,
                                    spectral: a.kind == ArrowKind::Spectral,
                                });
                            }
                        }
                    }
                    a.x = pos.0;
                    a.y = pos.1;
                    a.z = pos.2;
                    self.projectiles.remove(&id);
                    out.removed.push(id);
                    removed = true;
                }
            }
            if removed {
                continue;
            }
            // 出界（`Entity#checkOutOfWorld` 的近似）。
            if a.y < -128.0 || a.x.abs() > 3.0e7 || a.z.abs() > 3.0e7 {
                self.projectiles.remove(&id);
                out.removed.push(id);
                continue;
            }
            // 位移广播（`ServerEntity#sendChanges` 的 VecDelta 基准）。
            // E149：`EntityType.ARROW.update_interval = 20` —— 只有到期 tick
            // 才发 CB 50；中间 tick 的位移累积在 `last_sent` 基准上。
            let interval = crate::entity_types::update_interval_of("arrow");
            let due = interval == 1 || (interval != u32::MAX && a.sync_ticks % interval == 0);
            let (dx, dy, dz) = (a.x - a.last_sent.0, a.y - a.last_sent.1, a.z - a.last_sent.2);
            let moved = (dx * 4096.0).round().abs() >= 1.0
                || (dy * 4096.0).round().abs() >= 1.0
                || (dz * 4096.0).round().abs() >= 1.0;
            if moved && due {
                a.last_sent = a.pos();
                out.moves.push((id, dx, dy, dz));
            }
            a.sync_ticks = a.sync_ticks.wrapping_add(1);
            self.projectiles.insert(id, a);
        }
        let pearl_ids: Vec<_> = self.ender_pearls.keys().copied().collect();
        for id in pearl_ids {
            let Some(mut pearl) = self.ender_pearls.get(&id).cloned() else { continue };
            let vanish = self.player_vitals(pearl.owner).is_some_and(|v| v.is_dead())
                && !matches!(self.game_rules.get("minecraft:ender_pearls_vanish_on_death"),
                    Ok(Some(crate::game_rules_saved_data::RuleValue::Bool(false))));
            if vanish { self.ender_pearls.remove(&id); self.ender_pearls_dirty=true; out.removed.push(id); continue; }
            if pearl.spawn_tick_pending {
                pearl.spawn_tick_pending = false;
                out.spawned_pearls.push(pearl.clone());
                self.ender_pearls.insert(id, pearl);
                continue;
            }
            let from = pearl.pos;
            let end = (from.0+pearl.velocity.0, from.1+pearl.velocity.1, from.2+pearl.velocity.2);
            if end.1 < self.min_y() as f64 - 64.0 || end.0.abs() > 30_000_000.0 || end.2.abs() > 30_000_000.0 {
                self.ender_pearls.remove(&id); self.ender_pearls_dirty=true; out.removed.push(id); continue;
            }
            let chunk=(end.0.floor() as i32 >> 4, end.2.floor() as i32 >> 4);
            if self.try_get_or_generate(chunk.0, chunk.1).is_err() { continue; }
            let speed=(pearl.velocity.0.powi(2)+pearl.velocity.1.powi(2)+pearl.velocity.2.powi(2)).sqrt();
            let block=first_block_hit_t(self, from, end, ((speed/SWEEP_STEP).ceil() as u32).max(1));
            let mut nearest: Option<(f64, Option<u32>)> = block.map(|t| (t,None));
            for mob in self.mobs.keys() {
                if let Some(t)=mob_hit_t(self,*mob,from,end) {
                    if nearest.is_none_or(|(old,_)|t<old) { nearest=Some((t,None)); }
                }
            }
            for &key in self.player_entity_ids.keys() {
                if key == pearl.owner || !self.arrow_can_hit_player(Some(pearl.owner), key) { continue; }
                if let Some(t)=player_hit_t(self,key,from,end) {
                    if nearest.is_none_or(|(old,_)|t<old) { nearest=Some((t,None)); }
                }
            }
            for crystal in self.end_crystals.values() {
                let b=crystal.bounds();
                if let Some(t)=segment_aabb_t(from,end,(b.min_x-0.3,b.min_y-0.3,b.min_z-0.3),(b.max_x+0.3,b.max_y+0.3,b.max_z+0.3)) {
                    if nearest.is_none_or(|(old,_)|t<old) { nearest=Some((t,Some(crystal.id))); }
                }
            }
            if let Some((_, crystal))=nearest {
                if let Some(crystal)=crystal {
                    let owner=self.player_entity_ids.get(&pearl.owner).copied();
                    if let Some(explosion)=self.detonate_end_crystal(crystal,owner) { out.crystal_explosions.push(explosion); }
                }
                if self.player_dimension(pearl.owner) == crate::storage::DimensionKey::Overworld
                    && self.player_vitals(pearl.owner).is_some_and(|v| !v.is_dead())
                    && self.queue_command_teleport(pearl.owner, from, false, false, None) {
                    let source=crate::damage::DamageSource::of_type("ender_pearl");
                    self.hurt_player(pearl.owner,5.0,&source);
                }
                self.ender_pearls.remove(&id); self.ender_pearls_dirty=true; out.removed.push(id);
            } else {
                pearl.pos=end;
                let drag=if is_water_at(self,from) { 0.8 } else { 0.99 };
                pearl.velocity=(pearl.velocity.0*drag, pearl.velocity.1*drag-0.03, pearl.velocity.2*drag);
                self.ender_pearls_dirty=true; out.pearl_moves.push((id,end));
                self.ender_pearls.insert(id,pearl);
            }
        }
        // Spectral arrow hits apply their glow in the simulation tick, not in
        // the packet serializer. Applying it here also guarantees the effect
        // advances through exactly the hit's own world step.
        for hit in &out.hits {
            if hit.spectral {
                self.apply_spectral_arrow_glowing_to_mob(hit.victim);
            }
        }
        for hit in &out.player_hits {
            if hit.spectral {
                self.apply_spectral_arrow_glowing_to_player(hit.victim_key);
            }
        }
        out
    }

    /// 单支箭的一 tick 物理。返回 `None` 表示继续飞行；返回 `EntityHit` 表示命中
    /// 实体（由调用方结算伤害），方块命中则原地把箭设为 inGround。
    fn step_arrow(&mut self, a: &mut Arrow) -> Option<StepHit> {
        // vanilla 先看箭当前所在方块是否已经包含它（生成在实体方块里）。
        if arrow_hits_block(self, (a.x, a.y, a.z)) {
            land(a);
            return None;
        }
        let in_water = is_water_at(self, (a.x, a.y, a.z));
        let mut vx = a.vx;
        let mut vy = a.vy;
        let mut vz = a.vz;
        if in_water {
            vx *= ARROW_WATER_DRAG;
            vy *= ARROW_WATER_DRAG;
            vz *= ARROW_WATER_DRAG;
        }
        let dist = (vx * vx + vy * vy + vz * vz).sqrt();
        let steps = ((dist / SWEEP_STEP).ceil() as u32).max(1);
        let (ox, oy, oz) = (a.x, a.y, a.z);
        let end = (ox + vx, oy + vy, oz + vz);
        let block_t = first_block_hit_t(self, (ox, oy, oz), end, steps);
        let mut nearest: Option<(f64, ArrowTarget)> = None;
        for &mid in self.mobs.keys() {
            if let Some(t) = mob_hit_t(self, mid, (ox, oy, oz), end) {
                if nearest.is_none_or(|(best, _)| t < best) {
                    nearest = Some((t, ArrowTarget::Mob(mid)));
                }
            }
        }
        for &key in self.player_entity_ids.keys() {
            if !arrow_can_hit_player_from_state(self, a, key) { continue; }
            if let Some(t) = player_hit_t(self, key, (ox, oy, oz), end) {
                if nearest.is_none_or(|(best, _)| t < best) {
                    nearest = Some((t, ArrowTarget::Player(key)));
                }
            }
        }
        for crystal in self.end_crystals.values() {
            let bounds = crystal.bounds();
            let inflate = ARROW_HIT_INFLATE;
            if let Some(t) = segment_aabb_t((ox, oy, oz), end,
                (bounds.min_x-inflate, bounds.min_y-inflate, bounds.min_z-inflate),
                (bounds.max_x+inflate, bounds.max_y+inflate, bounds.max_z+inflate)) {
                if nearest.is_none_or(|(best, _)| t < best) { nearest = Some((t, ArrowTarget::Crystal(crystal.id))); }
            }
        }
        if let Some((t, target)) = nearest.filter(|(t, _)| block_t.is_none_or(|block| *t < block)) {
            let pos = (ox + vx * t, oy + vy * t, oz + vz * t);
            let speed = (vx * vx + vy * vy + vz * vz).sqrt();
            return Some(StepHit {
                entity: Some((target, pos, arrow_damage_with_rng(speed, a.critical, &mut a.critical_rng))),
            });
        }
        if let Some(t) = block_t {
            a.x = ox + vx * t;
            a.y = oy + vy * t;
            a.z = oz + vz * t;
            land(a);
            return None;
        }
        a.x = ox + vx;
        a.y = oy + vy;
        a.z = oz + vz;
        a.vx = vx;
        a.vy = vy;
        a.vz = vz;
        if !in_water {
            a.vx *= ARROW_AIR_DRAG;
            a.vy *= ARROW_AIR_DRAG;
            a.vz *= ARROW_AIR_DRAG;
        }
        a.vy -= ARROW_GRAVITY;
        None
    }
}

struct StepHit {
    entity: Option<(ArrowTarget, (f64, f64, f64), f32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArrowTarget {
    Crystal(u32),
    Mob(u32),
    Player(u64),
}

#[derive(Debug, Clone)]
pub struct PlayerArrowHit {
    pub arrow: u32,
    pub victim_key: u64,
    pub victim_entity_id: i32,
    pub amount: f32,
    pub pos: (f64, f64, f64),
    pub source: crate::damage::DamageSource,
    pub outcome: crate::damage::DamageOutcome,
    pub spectral: bool,
}

/// `AbstractArrow#onHitBlock`：回缩 0.05、清零速度、插地。
fn land(a: &mut Arrow) {
    let sign = |v: f64| v.signum();
    a.x -= sign(a.vx) * 0.05;
    a.y -= sign(a.vy) * 0.05;
    a.z -= sign(a.vz) * 0.05;
    a.vx = 0.0;
    a.vy = 0.0;
    a.vz = 0.0;
    a.in_ground = true;
    a.shake_time = 7;
    a.in_ground_time = 0;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mob_spawn::Mob;

    fn air_world() -> BlockWorld {
        let mut w = BlockWorld::new(11);
        w.get_or_generate(0, 0);
        w
    }

    fn spawn_test_mob(w: &mut BlockWorld, path: &str, pos: (f64, f64, f64)) -> u32 {
        let id = w.take_entity_id();
        let t = ENTITY_TYPES.id_of(path).expect("entity type");
        let category = ENTITY_TYPES.by_id(t).expect("type").category;
        w.mobs.insert(
            id,
            Mob {
                id,
                entity_type: t as u32,
                category,
                x: pos.0,
                y: pos.1,
                z: pos.2,
                age: 0,
            },
        );
        id
    }

    fn spawn_test_player(w: &mut BlockWorld, key: u64, pos: (f64, f64, f64)) -> u32 {
        w.players.insert(key, pos);
        w.join_vitals(key);
        w.join_player_entity(key)
    }

    fn grounded_arrow_is_collected_at(player_pos: (f64, f64, f64), arrow_pos: (f64, f64, f64)) -> bool {
        let mut w = air_world();
        spawn_test_player(&mut w, 44, player_pos);
        let id = w.shoot_arrow(None, arrow_pos, (0.0, 0.0, 0.0));
        w.tick_projectiles(); // spawn only
        let arrow = w.projectiles.get_mut(&id).unwrap();
        arrow.in_ground = true;
        arrow.x = arrow_pos.0;
        arrow.y = arrow_pos.1;
        arrow.z = arrow_pos.2;
        w.tick_projectiles().removed.contains(&id)
    }

    #[test]
    fn overworld_arrow_cannot_hit_or_be_picked_up_across_dimensions() {
        use crate::storage::DimensionKey::{Overworld,TheEnd};
        let mut world = air_world();
        spawn_test_player(&mut world, 1, (0.0, 100.0, 0.0));
        world.test_set_player_dimension(1, TheEnd);
        let start = (0.0, 101.0, -1.0); let end = (0.0, 101.0, 1.0);
        assert!(player_hit_t(&world,1,start,end).is_none());
        let id = world.shoot_arrow(None, (0.0,100.0,0.0), (0.0,0.0,0.0));
        let mut arrow = world.projectiles[&id].clone(); arrow.in_ground = true; arrow.shake_time = 0;
        assert!(!world.pickup_ground_arrow(&arrow));
        world.test_set_player_dimension(1, Overworld);
        assert!(player_hit_t(&world,1,start,end).is_some());
        assert!(world.pickup_ground_arrow(&arrow));
    }

    #[test]
    fn arrow_hits_nearest_crystal_and_explosion_removes_nearby_crystals_without_chain_blasts() {
        let mut world = air_world();
        for x in 4..=15 { world.set_block((x,100,8), crate::worldgen::AIR); }
        let near = crate::end_crystal::EndCrystal { id: 5000, pos: (8.5,100.0,8.5), show_bottom:false };
        let neighbor = crate::end_crystal::EndCrystal { id: 5001, pos: (12.5,100.0,8.5), show_bottom:false };
        let distant = crate::end_crystal::EndCrystal { id: 5002, pos: (22.5,100.0,8.5), show_bottom:false };
        for crystal in [&near,&neighbor,&distant] { world.end_crystals.insert(crystal.id,crystal.clone()); }
        let arrow = world.shoot_arrow(None,(4.5,101.0,8.5),(8.0,0.0,0.0));
        world.tick_projectiles();
        let outcome = world.tick_projectiles();
        assert!(outcome.removed.contains(&arrow));
        assert_eq!(outcome.crystal_explosions.len(), 1);
        assert_eq!(outcome.crystal_explosions[0].explosions.len(), 1);
        assert!(outcome.crystal_explosions[0].removed.contains(&near.id));
        assert!(outcome.crystal_explosions[0].removed.contains(&neighbor.id));
        assert!(world.end_crystals.contains_key(&distant.id));
        assert!(world.end_crystals_dirty);
    }

    #[test]
    fn block_before_crystal_stops_arrow_without_detonation() {
        let mut world = air_world();
        for x in 4..=9 { world.set_block((x,100,8), crate::worldgen::AIR); }
        world.set_block((6,100,8), crate::worldgen::STONE);
        let crystal = crate::end_crystal::EndCrystal { id: 5000, pos: (9.5,100.0,8.5), show_bottom:false };
        world.end_crystals.insert(crystal.id, crystal.clone());
        let arrow = world.shoot_arrow(None,(4.5,100.5,8.5),(7.0,0.0,0.0));
        world.tick_projectiles();
        let outcome = world.tick_projectiles();
        assert!(outcome.crystal_explosions.is_empty());
        assert!(world.end_crystals.contains_key(&crystal.id));
        assert!(world.projectiles.get(&arrow).unwrap().in_ground);
    }

    #[test]
    fn grounded_arrow_pickup_matches_native_walking_player_aabb_query_boundaries() {
        for (label, player, arrow, expected) in [
            ("inside +x", (0.0, 100.0, 0.0), (1.549, 100.0, 0.0), true),
            ("exact +x edge", (0.0, 100.0, 0.0), (1.55, 100.0, 0.0), false),
            ("outside +x", (0.0, 100.0, 0.0), (1.551, 100.0, 0.0), false),
            ("inside -z", (0.0, 100.0, 0.0), (0.0, 100.0, -1.549), true),
            ("exact -z edge", (0.0, 100.0, 0.0), (0.0, 100.0, -1.55), false),
            ("inside lower y", (0.0, 100.0, 0.0), (0.0, 99.001, 0.0), true),
            ("exact lower y edge", (0.0, 100.0, 0.0), (0.0, 99.0, 0.0), false),
            ("inside upper y", (0.0, 100.0, 0.0), (0.0, 102.299, 0.0), true),
            ("exact upper y edge", (0.0, 100.0, 0.0), (0.0, 102.3, 0.0), false),
            ("negative x/z inside", (-10.5, 100.0, -20.5), (-12.049, 100.0, -22.049), true),
            ("negative x/z outside", (-10.5, 100.0, -20.5), (-12.051, 100.0, -22.051), false),
        ] {
            assert_eq!(grounded_arrow_is_collected_at(player, arrow), expected, "{label}");
        }
    }

    #[test]
    fn grounded_arrow_pickup_keeps_the_existing_rider_approximation() {
        let mut w = air_world();
        spawn_test_player(&mut w, 44, (0.0, 100.0, 0.0));
        let cart = w.spawn_minecart((0, 100, 0), 0.0, 0.0);
        assert_eq!(w.seat_minecart(cart, 44), Some(true));
        let id = w.shoot_arrow(None, (0.0, 100.0, 0.0), (0.0, 0.0, 0.0));
        w.tick_projectiles();
        w.projectiles.get_mut(&id).unwrap().in_ground = true;

        // Native uses the player/vehicle AABB union. This currently retains the
        // old proximity fallback for riders because vehicle query geometry is
        // outside this walking-player slice.
        assert!(w.tick_projectiles().removed.contains(&id));
        assert_eq!(w.inventories[&44].total_items(), 1);
    }

    #[test]
    fn arrow_damage_is_ceil_of_speed_times_two() {
        assert_eq!(arrow_damage(3.0), 6.0);
        assert_eq!(arrow_damage(0.1), 1.0);
        assert_eq!(arrow_damage(0.0), 0.0);
    }

    #[test]
    fn ordinary_arrow_damage_does_not_draw_a_critical_bonus() {
        let damage = arrow_damage_with_critical_roll(6, false, |_| {
            panic!("noncritical arrows do not call RandomSource.nextInt")
        });
        assert_eq!(damage, 6);
    }

    #[test]
    fn critical_arrow_uses_native_base_over_two_plus_two_random_bound() {
        let mut observed_bound = 0;
        let damage = arrow_damage_with_critical_roll(6, true, |bound| {
            observed_bound = bound;
            4
        });
        assert_eq!(observed_bound, 5, "nextInt(base / 2 + 2)");
        assert_eq!(damage, 10, "Native adds the sampled bonus; it is not a fixed multiplier");
    }

    #[test]
    fn critical_arrow_rng_produces_only_native_damage_range() {
        let mut rng = crate::core::Xoroshiro128PlusPlus::new(26_003);
        for _ in 0..128 {
            let damage = arrow_damage_with_rng(3.0, true, &mut rng);
            assert!((6.0..=10.0).contains(&damage), "critical damage was {damage}");
        }
    }

    #[test]
    fn critical_arrow_damage_saturates_at_i32_max() {
        let bound = i32::MAX / 2 + 2;
        let damage = arrow_damage_with_critical_roll(i32::MAX, true, |actual_bound| {
            assert_eq!(actual_bound, bound);
            actual_bound - 1
        });
        assert_eq!(damage, i32::MAX);
    }

    #[test]
    fn arrow_applies_drag_then_gravity() {
        let mut w = air_world();
        let id = w.shoot_arrow(Some(1), (0.0, 100.0, 0.0), (1.0, 0.0, 0.0));
        let first = w.tick_projectiles();
        assert_eq!(first.spawned.len(), 1, "生成 tick 只上报 CB 2");
        assert_eq!(w.arrow_pos(id), Some((0.0, 100.0, 0.0)), "生成 tick 不移动");
        let second = w.tick_projectiles();
        assert_eq!(second.moves.len(), 1);
        let a = w.projectiles.get(&id).expect("arrow");
        assert!((a.x - 1.0).abs() < 1e-9, "位移用未衰减速度: {}", a.x);
        assert!((a.vx - 0.99).abs() < 1e-9, "空气阻力 0.99: {}", a.vx);
        assert!((a.vy - -0.05).abs() < 1e-9, "重力 0.05: {}", a.vy);
        assert_eq!(a.in_ground, false);
    }

    #[test]
    fn bow_arrow_carries_native_critical_flag_and_pickup_policy() {
        let mut w = air_world();
        let normal = w.shoot_bow_arrow(Some(1), (0.0, 100.0, 0.0), (1.0, 0.0, 0.0), false, false);
        let critical = w.shoot_bow_arrow(Some(1), (0.0, 100.0, 0.0), (1.0, 0.0, 0.0), true, false);
        let creative = w.shoot_bow_arrow(Some(1), (0.0, 100.0, 0.0), (1.0, 0.0, 0.0), true, true);

        let normal = &w.projectiles[&normal];
        assert!(!normal.critical);
        assert_eq!(normal.entity_flags_byte(), 0);
        assert_eq!(normal.pickup, ArrowPickup::Allowed);

        let critical = &w.projectiles[&critical];
        assert!(critical.critical);
        assert_eq!(critical.entity_flags_byte(), ARROW_CRITICAL_METADATA_FLAG);
        assert_eq!(critical.pickup, ArrowPickup::Allowed);

        let creative = &w.projectiles[&creative];
        assert!(creative.critical);
        assert_eq!(creative.pickup, ArrowPickup::CreativeOnly);
    }

    #[test]
    fn spectral_projectile_uses_registered_entity_type_and_item_kind() {
        let mut world = air_world();
        let spectral_item = crate::items::item_registry().id_of("spectral_arrow").unwrap() as u32;
        let id = world.shoot_bow_projectile(
            Some(1), (0.0, 100.0, 0.0), (1.0, 0.0, 0.0), false, false,
            ArrowKind::Spectral, crate::inventory::Stack::of(spectral_item, 1),
        );
        let arrow = &world.projectiles[&id];
        assert_eq!(arrow.kind, ArrowKind::Spectral);
        assert_eq!(arrow.pickup_stack.as_ref().and_then(|stack| stack.item), Some(spectral_item));
        assert_eq!(projectile_entity_type_id(arrow.kind),
            crate::entity_types::ENTITY_TYPES.id_of("spectral_arrow").unwrap() as u32);
        assert_ne!(projectile_entity_type_id(arrow.kind), arrow_entity_type_id());
        assert_eq!(arrow.entity_flags_byte(), 0, "spectral arrows add no extra metadata");
    }

    #[test]
    fn creative_bow_arrow_is_never_picked_up_by_survival() {
        let mut w = air_world();
        w.players.insert(1, (0.0, 100.0, 0.0));
        w.players.insert(2, (0.0, 100.0, 0.0));
        w.vitals.insert(1, crate::vitals::Vitals::default());
        w.vitals.insert(2, crate::vitals::Vitals::default());
        w.inventories.insert(1, crate::inventory::PlayerInventory::default());
        w.inventories.insert(2, crate::inventory::PlayerInventory::default());

        let id = w.shoot_bow_arrow(Some(3), (0.0, 100.0, 0.0), (0.0, 0.0, 0.0), false, true);
        w.tick_projectiles();
        w.projectiles.get_mut(&id).unwrap().in_ground = true;
        w.tick_projectiles();
        assert!(w.projectiles.contains_key(&id));
        assert!(w.dropped_items.is_empty());

        w.set_player_game_mode(2, crate::vitals::GameMode::Creative);
        let out = w.tick_projectiles();
        assert!(out.removed.contains(&id), "creative-only arrows remain collectible in creative");
        assert!(w.dropped_items.is_empty(), "creative-only pickup never creates a survival-pickable item entity");
        assert!(w.inventories[&1].slot(0).is_empty(), "nearby survival player receives no arrow");
        assert!(w.inventories[&2].slot(0).is_empty(), "native CREATIVE_ONLY pickup adds no item to creative inventory");
    }

    #[test]
    fn creative_spectral_arrow_is_never_picked_up_by_survival() {
        let mut w = air_world();
        w.players.insert(1, (0.0, 100.0, 0.0));
        w.players.insert(2, (0.0, 100.0, 0.0));
        w.vitals.insert(1, crate::vitals::Vitals::default());
        w.vitals.insert(2, crate::vitals::Vitals::default());
        w.inventories.insert(1, crate::inventory::PlayerInventory::default());
        w.inventories.insert(2, crate::inventory::PlayerInventory::default());
        let spectral = crate::items::item_registry().id_of("spectral_arrow").unwrap() as u32;
        let id = w.shoot_bow_projectile(Some(3), (0.0, 100.0, 0.0), (0.0, 0.0, 0.0),
            false, true, ArrowKind::Spectral, crate::inventory::Stack::of(spectral, 1));
        w.tick_projectiles();
        w.projectiles.get_mut(&id).unwrap().in_ground = true;
        w.tick_projectiles();
        assert!(w.projectiles.contains_key(&id));
        assert!(w.dropped_items.is_empty());
        w.set_player_game_mode(2, crate::vitals::GameMode::Creative);
        assert!(w.tick_projectiles().removed.contains(&id));
        assert!(w.dropped_items.is_empty());
        assert!(w.inventories[&1].slot(0).is_empty());
        assert!(w.inventories[&2].slot(0).is_empty());
    }

    #[test]
    fn legacy_shoot_arrow_remains_pickup_allowed_and_noncritical() {
        let mut w = air_world();
        let id = w.shoot_arrow(Some(1), (0.0, 100.0, 0.0), (1.0, 0.0, 0.0));
        let arrow = &w.projectiles[&id];
        assert!(!arrow.critical);
        assert_eq!(arrow.pickup, ArrowPickup::Allowed);
    }

    #[test]
    fn grounded_arrow_is_inserted_directly_and_syncs_pickup() {
        let mut w = air_world();
        spawn_test_player(&mut w, 1, (0.0, 100.0, 0.0));
        w.register_broadcast_listener(1);
        w.inventories.get_mut(&1).unwrap().dirty = false;

        let id = w.shoot_arrow(Some(1), (0.0, 100.5, 0.0), (0.0, 0.0, 0.0));
        w.tick_projectiles(); // spawn tick
        {
            let arrow = w.projectiles.get_mut(&id).expect("grounded arrow");
            arrow.in_ground = true;
            arrow.x = 0.0;
            arrow.y = 100.0;
            arrow.z = 0.0;
        }
        let out = w.tick_projectiles();
        assert!(out.removed.contains(&id), "picked-up arrow is removed");
        assert_eq!(w.arrow_count(), 0);
        assert!(w.dropped_items.is_empty(), "arrow pickup creates no item entity");
        assert!(w.pending_item_spawns.is_empty(), "arrow pickup queues no item spawn");
        let arrow_item = crate::items::item_registry().id_of("arrow").unwrap() as u32;
        let inv = w.inventories.get(&1).expect("player inventory");
        let collected = (0..crate::inventory::SLOT_COUNT).any(|slot| {
            let stack = inv.slot(slot);
            stack.item == Some(arrow_item) && stack.count() == 1
        });
        assert!(collected, "arrow item reached the owner inventory");
        assert!(inv.dirty, "the existing connection inventory sync is triggered");
        assert_eq!(inv.state_id(), 1);

        let packets = w.take_broadcast(1);
        let take = packets.iter().find(|(packet, _)| {
            *packet == crate::game_packets_data::CB_TAKE_ITEM_ENTITY
        }).expect("Player.take sends the pickup animation to arrow trackers");
        let mut offset = 0;
        assert_eq!(crate::protocol::read_varint(&take.1, &mut offset), id);
        assert_eq!(crate::protocol::read_varint(&take.1, &mut offset), w.player_entity_ids[&1]);
        assert_eq!(crate::protocol::read_varint(&take.1, &mut offset), 1);
        assert_eq!(offset, take.1.len());
    }

    #[test]
    fn grounded_spectral_arrow_returns_a_spectral_item() {
        let mut w = air_world();
        spawn_test_player(&mut w, 1, (0.0, 100.0, 0.0));
        let spectral = crate::items::item_registry().id_of("spectral_arrow").unwrap() as u32;
        let id = w.shoot_bow_projectile(Some(1), (0.0, 100.5, 0.0), (0.0, 0.0, 0.0),
            false, false, ArrowKind::Spectral, crate::inventory::Stack::of(spectral, 1));
        w.tick_projectiles();
        let arrow = w.projectiles.get_mut(&id).unwrap();
        arrow.in_ground = true;
        arrow.x = 0.0;
        arrow.y = 100.0;
        arrow.z = 0.0;
        assert!(w.tick_projectiles().removed.contains(&id));
        assert!(w.dropped_items.is_empty());
        assert!((0..crate::inventory::SLOT_COUNT).any(|slot| {
            let stack = w.inventories[&1].slot(slot);
            stack.item == Some(spectral) && stack.count() == 1
        }));
    }

    #[test]
    fn grounded_arrow_with_full_inventory_stays_in_ground() {
        let mut w = air_world();
        spawn_test_player(&mut w, 1, (0.0, 100.0, 0.0));
        let stone = crate::items::item_registry().id_of("stone").unwrap() as u32;
        let inv = w.inventories.get_mut(&1).unwrap();
        for slot in 0..crate::inventory::SLOT_COUNT {
            inv.set_slot(slot, crate::inventory::Stack::of(stone, 64));
        }
        inv.dirty = false;
        let before: Vec<_> = (0..crate::inventory::SLOT_COUNT).map(|i| inv.slot(i)).collect();

        let id = w.shoot_arrow(Some(1), (0.0, 100.5, 0.0), (0.0, 0.0, 0.0));
        w.tick_projectiles();
        let arrow = w.projectiles.get_mut(&id).unwrap();
        arrow.in_ground = true;
        arrow.x = 0.0;
        arrow.y = 100.0;
        arrow.z = 0.0;

        let out = w.tick_projectiles();
        assert!(!out.removed.contains(&id));
        assert!(w.projectiles[&id].in_ground);
        assert_eq!((0..crate::inventory::SLOT_COUNT).map(|i| w.inventories[&1].slot(i)).collect::<Vec<_>>(), before);
        assert!(w.dropped_items.is_empty());
        assert!(!w.inventories[&1].dirty);
    }

    #[test]
    fn insufficient_partial_space_does_not_insert_or_remove_arrow() {
        let mut w = air_world();
        spawn_test_player(&mut w, 1, (0.0, 100.0, 0.0));
        let stone = crate::items::item_registry().id_of("stone").unwrap() as u32;
        let inv = w.inventories.get_mut(&1).unwrap();
        for slot in 0..crate::inventory::SLOT_COUNT {
            inv.set_slot(slot, crate::inventory::Stack::of(stone, 64));
        }
        inv.set_slot(0, crate::inventory::Stack::EMPTY);
        inv.dirty = false;
        let before: Vec<_> = (0..crate::inventory::SLOT_COUNT).map(|i| inv.slot(i)).collect();

        let id = w.shoot_arrow(Some(1), (0.0, 100.5, 0.0), (0.0, 0.0, 0.0));
        w.tick_projectiles();
        let arrow = w.projectiles.get_mut(&id).unwrap();
        arrow.in_ground = true;
        arrow.x = 0.0;
        arrow.y = 100.0;
        arrow.z = 0.0;
        arrow.pickup_stack = Some(crate::inventory::Stack::of(
            crate::items::item_registry().id_of("arrow").unwrap() as u32,
            65,
        ));

        let out = w.tick_projectiles();
        assert!(!out.removed.contains(&id));
        assert_eq!(w.inventories[&1].slot(0), before[0]);
        assert_eq!((1..crate::inventory::SLOT_COUNT).map(|i| w.inventories[&1].slot(i)).collect::<Vec<_>>(), before[1..].to_vec());
        assert!(w.projectiles[&id].in_ground);
        assert!(w.dropped_items.is_empty());
    }

    #[test]
    fn one_remaining_stack_space_accepts_one_arrow_and_preserves_components() {
        let mut w = air_world();
        spawn_test_player(&mut w, 1, (0.0, 100.0, 0.0));
        let arrow_item = crate::items::item_registry().id_of("arrow").unwrap() as u32;
        let inv = w.inventories.get_mut(&1).unwrap();
        for slot in 0..crate::inventory::SLOT_COUNT {
            inv.set_slot(slot, crate::inventory::Stack::of(arrow_item, 64));
        }
        let mut existing = crate::inventory::Stack::of(arrow_item, 63);
        let item_name = crate::inventory::ItemName::from_anvil_request("Named arrow").unwrap();
        existing.set_custom_name(item_name);
        inv.set_slot(0, existing);
        inv.dirty = false;

        let id = w.shoot_arrow(Some(1), (0.0, 100.5, 0.0), (0.0, 0.0, 0.0));
        w.tick_projectiles();
        let arrow = w.projectiles.get_mut(&id).unwrap();
        arrow.in_ground = true;
        arrow.x = 0.0;
        arrow.y = 100.0;
        arrow.z = 0.0;
        let mut pickup_stack = crate::inventory::Stack::of(arrow_item, 1);
        pickup_stack.set_custom_name(item_name);
        arrow.pickup_stack = Some(pickup_stack.clone());

        let out = w.tick_projectiles();
        assert!(out.removed.contains(&id));
        assert_eq!(w.inventories[&1].slot(0), pickup_stack.with_count(64));
        assert!(w.inventories[&1].dirty);
        assert!(w.dropped_items.is_empty());
    }

    #[test]
    fn arrow_skips_partial_inventory_and_is_collected_by_next_player() {
        let mut w = air_world();
        spawn_test_player(&mut w, 1, (0.0, 100.0, 0.0));
        spawn_test_player(&mut w, 2, (0.5, 100.0, 0.0));
        let stone = crate::items::item_registry().id_of("stone").unwrap() as u32;
        let first = w.inventories.get_mut(&1).unwrap();
        for slot in 0..crate::inventory::SLOT_COUNT {
            first.set_slot(slot, crate::inventory::Stack::of(stone, 64));
        }
        first.set_slot(0, crate::inventory::Stack::EMPTY);
        let first_before: Vec<_> = (0..crate::inventory::SLOT_COUNT).map(|i| first.slot(i)).collect();
        let second_before = w.inventories[&2].clone();

        let id = w.shoot_arrow(Some(1), (0.0, 100.5, 0.0), (0.0, 0.0, 0.0));
        w.tick_projectiles();
        let arrow = w.projectiles.get_mut(&id).unwrap();
        arrow.in_ground = true;
        arrow.x = 0.0;
        arrow.y = 100.0;
        arrow.z = 0.0;
        arrow.pickup_stack = Some(crate::inventory::Stack::of(
            crate::items::item_registry().id_of("arrow").unwrap() as u32,
            65,
        ));

        let out = w.tick_projectiles();
        assert!(out.removed.contains(&id));
        assert_eq!((0..crate::inventory::SLOT_COUNT).map(|i| w.inventories[&1].slot(i)).collect::<Vec<_>>(), first_before);
        assert_ne!(w.inventories[&2].total_items(), second_before.total_items());
        let collected: u32 = (0..crate::inventory::SLOT_COUNT)
            .map(|slot| w.inventories[&2].slot(slot))
            .filter(|stack| stack.item == Some(crate::items::item_registry().id_of("arrow").unwrap() as u32))
            .map(|stack| stack.count())
            .sum();
        assert_eq!(collected, 65);
        assert!(w.dropped_items.is_empty());
    }

    #[test]
    fn creative_only_arrow_is_removed_for_creative_without_inventory_insert() {
        let mut w = air_world();
        spawn_test_player(&mut w, 1, (0.0, 100.0, 0.0));
        w.register_broadcast_listener(1);
        w.vitals.get_mut(&1).unwrap().set_game_mode(crate::vitals::GameMode::Creative);
        let inventory_before = w.inventories[&1].clone();
        let spectral = crate::items::item_registry().id_of("spectral_arrow").unwrap() as u32;
        let id = w.shoot_bow_projectile(Some(1), (0.0, 100.5, 0.0), (0.0, 0.0, 0.0),
            false, true, ArrowKind::Spectral, crate::inventory::Stack::of(spectral, 1));
        w.tick_projectiles();
        let arrow = w.projectiles.get_mut(&id).unwrap();
        arrow.in_ground = true;
        arrow.x = 0.0;
        arrow.y = 100.0;
        arrow.z = 0.0;

        let out = w.tick_projectiles();
        assert!(out.removed.contains(&id));
        assert_eq!(w.inventories[&1].total_items(), inventory_before.total_items());
        assert_eq!(w.inventories[&1].state_id(), inventory_before.state_id());
        assert!(w.dropped_items.is_empty());
        assert!(w.take_broadcast(1).iter().any(|(packet, _)| {
            *packet == crate::game_packets_data::CB_TAKE_ITEM_ENTITY
        }), "Native Player.take sends the pickup animation even for CREATIVE_ONLY");
    }

    #[test]
    fn arrow_hits_mob_and_deals_speed_damage() {
        let mut w = air_world();
        let victim = spawn_test_mob(&mut w, "zombie", (2.0, 100.0, 0.0));
        let arrow = w.shoot_arrow(Some(1), (0.0, 101.0, 0.0), (3.0, 0.0, 0.0));
        w.tick_projectiles(); // 生成 tick
        let out = w.tick_projectiles();
        assert_eq!(out.hits.len(), 1, "应命中一次: {out:?}");
        let hit = &out.hits[0];
        assert_eq!(hit.victim, victim);
        assert_eq!(hit.amount, 6.0, "ceil(3.0 * 2.0)");
        assert!(!hit.died);
        assert_eq!(w.mob_health(victim), Some(14.0));
        assert!(out.removed.contains(&arrow), "非穿透箭命中即移除");
        assert_eq!(w.arrow_count(), 0);
    }

    #[test]
    fn ordinary_arrow_hits_player_through_hurt_pipeline_and_keeps_native_source_ids() {
        let mut w = air_world();
        let owner_entity = spawn_test_player(&mut w, 11, (0.0, 100.0, 0.0));
        let victim_entity = spawn_test_player(&mut w, 22, (0.0, 100.0, 4.0));
        let arrow = w.shoot_arrow(Some(11), (0.0, 101.0, 0.5), (0.0, 0.0, 5.0));
        w.tick_projectiles(); // spawn only
        let out = w.tick_projectiles();

        assert_eq!(out.player_hits.len(), 1);
        assert_eq!(out.player_hits[0].victim_key, 22);
        assert_eq!(out.player_hits[0].victim_entity_id, victim_entity as i32);
        assert!(w.vitals[&22].health < 20.0);
        assert!(out.removed.contains(&arrow));
        assert_eq!(out.player_hits[0].source.cause_entity, Some(owner_entity as i32));
        assert_eq!(out.player_hits[0].source.direct_entity, Some(arrow as i32));
        assert_eq!(out.player_hits[0].source.cause_kind, crate::damage::DamageEntityKind::Player);
        let pending = w.take_damage_events(22);
        assert_eq!(pending.len(), 1);
        assert!(pending[0].combat_packets_broadcast, "projectile packet queue owns combat visuals");
    }

    #[test]
    fn pvp_disabled_player_does_not_stop_arrow_or_take_damage() {
        let mut w = air_world();
        spawn_test_player(&mut w, 11, (0.0, 100.0, 0.0));
        spawn_test_player(&mut w, 22, (0.0, 100.0, 4.0));
        w.apply_game_rule("pvp", Some("false")).unwrap();
        let arrow = w.shoot_arrow(Some(11), (0.0, 101.0, 0.5), (0.0, 0.0, 5.0));
        w.tick_projectiles();
        let out = w.tick_projectiles();

        assert!(out.player_hits.is_empty());
        assert!(!out.removed.contains(&arrow));
        assert!(w.projectiles.contains_key(&arrow), "excluded player is not a collision stop");
        assert_eq!(w.vitals[&22].health, 20.0);
        assert!(w.take_damage_events(22).is_empty());
    }

    #[test]
    fn pvp_filtered_spectral_target_receives_no_effect_candidate_and_arrow_continues() {
        let mut w = air_world();
        spawn_test_player(&mut w, 11, (0.0, 100.0, 0.0));
        spawn_test_player(&mut w, 22, (0.0, 100.0, 4.0));
        w.apply_game_rule("pvp", Some("false")).unwrap();
        let spectral = crate::items::item_registry().id_of("spectral_arrow").unwrap() as u32;
        let arrow = w.shoot_bow_projectile(Some(11), (0.0, 101.0, 0.5), (0.0, 0.0, 5.0),
            false, false, ArrowKind::Spectral, crate::inventory::Stack::of(spectral, 1));
        w.tick_projectiles();
        let outcome = w.tick_projectiles();
        assert!(outcome.player_hits.is_empty());
        assert!(!outcome.removed.contains(&arrow));
        assert!(w.projectiles.contains_key(&arrow));
        assert!(w.player_active_effects.get(&22).is_none_or(|effects|
            effects.get(crate::mob_effects::MOB_EFFECTS.id_of("glowing").unwrap() as u32).is_none()));
    }

    #[test]
    fn pvp_disabled_still_blocks_player_arrow_after_owner_entity_leaves() {
        let mut w = air_world();
        spawn_test_player(&mut w, 11, (0.0, 100.0, 0.0));
        spawn_test_player(&mut w, 22, (0.0, 100.0, 4.0));
        w.apply_game_rule("pvp", Some("false")).unwrap();
        let arrow = w.shoot_arrow(Some(11), (0.0, 101.0, 0.5), (0.0, 0.0, 5.0));
        w.leave_player_entity(11);
        assert!(w.arrow_can_hit_player(None, 22), "ownerless arrows are not assigned a fake player owner");
        w.tick_projectiles();
        let out = w.tick_projectiles();

        assert!(out.player_hits.is_empty());
        assert!(!out.removed.contains(&arrow));
        assert!(w.projectiles.contains_key(&arrow));
        assert!(w.projectiles[&arrow].left_owner, "an unresolved owner is outside the collision group");
        assert_eq!(w.vitals[&22].health, 20.0);
        assert!(w.take_damage_events(22).is_empty());
    }

    #[test]
    fn player_behind_solid_block_is_not_hit() {
        let mut w = air_world();
        spawn_test_player(&mut w, 11, (0.0, 100.0, 0.0));
        spawn_test_player(&mut w, 22, (0.0, 100.0, 4.0));
        w.set_block((0, 101, 2), 1);
        let arrow = w.shoot_arrow(Some(11), (0.0, 101.0, 0.5), (0.0, 0.0, 5.0));
        w.tick_projectiles();
        let out = w.tick_projectiles();

        assert!(out.player_hits.is_empty());
        assert_eq!(w.vitals[&22].health, 20.0);
        assert!(w.projectiles[&arrow].in_ground, "wall receives the arrow first");
    }

    #[test]
    fn owner_stays_immune_while_swept_arrow_box_overlaps_owner() {
        let mut w = air_world();
        spawn_test_player(&mut w, 11, (0.0, 100.0, 0.0));
        let arrow = w.shoot_arrow(Some(11), (0.0, 101.0, 0.0), (0.0, 0.0, 2.0));
        w.tick_projectiles(); // spawn only
        w.tick_projectiles(); // arrow moves to z=2; swept+inflated box still touches owner
        assert!(!w.projectiles[&arrow].left_owner);
        assert!(w.tick_projectiles().player_hits.is_empty());
        assert!(w.projectiles[&arrow].left_owner, "leaving the swept owner range is monotonic");
    }

    #[test]
    fn minecart_rider_remains_in_owner_collision_group_until_arrow_clears_cart() {
        let mut w = air_world();
        spawn_test_player(&mut w, 11, (0.0, 100.0, 0.0));
        let cart = w.spawn_minecart((0, 100, 0), 0.0, 0.0);
        assert_eq!(w.seat_minecart(cart, 11), Some(true));
        // At x=1.7 the inflated arrow box misses the player's 0.6-wide AABB,
        // but still overlaps the 0.98-wide root minecart.
        let arrow = w.shoot_arrow(Some(11), (1.7, 101.0, 0.0), (0.0, 0.0, 0.0));
        w.tick_projectiles(); // spawn only
        w.tick_projectiles();
        assert!(!w.projectiles[&arrow].left_owner, "root minecart keeps owner immunity active");
    }

    #[test]
    fn arrow_may_hit_owner_after_leaving_then_returning_when_pvp_is_enabled() {
        let mut w = air_world();
        spawn_test_player(&mut w, 11, (0.0, 100.0, 0.0));
        let arrow = w.shoot_arrow(Some(11), (0.0, 101.0, 0.0), (0.0, 0.0, 2.0));
        w.tick_projectiles(); // spawn only
        w.tick_projectiles(); // z=2, still overlaps expanded owner range
        w.tick_projectiles(); // z=4, leftOwner is now true
        assert!(w.projectiles[&arrow].left_owner);
        w.projectiles.get_mut(&arrow).unwrap().vz = -4.0; // deflection back to shooter
        let out = w.tick_projectiles();

        assert_eq!(out.player_hits.len(), 1);
        assert_eq!(out.player_hits[0].victim_key, 11);
        assert!(out.removed.contains(&arrow));
        assert!(w.vitals[&11].health < 20.0);
    }

    #[test]
    fn returning_arrow_still_respects_pvp_rule() {
        let mut w = air_world();
        spawn_test_player(&mut w, 11, (0.0, 100.0, 0.0));
        let arrow = w.shoot_arrow(Some(11), (0.0, 101.0, 0.0), (0.0, 0.0, 2.0));
        w.tick_projectiles();
        w.tick_projectiles();
        w.tick_projectiles();
        assert!(w.projectiles[&arrow].left_owner);
        w.apply_game_rule("pvp", Some("false")).unwrap();
        w.projectiles.get_mut(&arrow).unwrap().vz = -4.0;
        let out = w.tick_projectiles();

        assert!(out.player_hits.is_empty());
        assert!(!out.removed.contains(&arrow));
        assert_eq!(w.vitals[&11].health, 20.0);
    }

    #[test]
    fn arrow_does_not_hit_its_owner_inside_initial_collision_range() {
        let mut w = air_world();
        spawn_test_player(&mut w, 11, (0.0, 100.0, 0.0));
        let arrow = w.shoot_arrow(Some(11), (0.0, 101.0, 0.0), (0.0, 0.0, 0.1));
        w.tick_projectiles();
        let out = w.tick_projectiles();

        assert!(out.player_hits.is_empty());
        assert_eq!(w.vitals[&11].health, 20.0);
        assert!(w.projectiles.contains_key(&arrow));
    }

    #[test]
    fn arrow_lands_in_ground_and_stops() {
        let mut w = air_world();
        w.set_block((3, 100, 0), 1); // stone
        let id = w.shoot_arrow(Some(1), (0.0, 100.5, 0.0), (3.0, 0.0, 0.0));
        w.tick_projectiles(); // 生成
        w.tick_projectiles(); // 飞行 → 撞墙
        let a = w.projectiles.get(&id).expect("arrow still there");
        assert!(a.in_ground, "撞墙后插地");
        assert_eq!(a.shake_time, 7, "Native onHitBlock starts the pickup shake");
        assert_eq!((a.vx, a.vy, a.vz), (0.0, 0.0, 0.0));
        assert!(a.x < 3.0, "回到方块表面前: {}", a.x);
        // 插地后不再移动。
        let out = w.tick_projectiles();
        assert!(out.moves.is_empty());
    }

    #[test]
    fn grounded_arrow_pickup_waits_six_ticks_and_succeeds_on_seventh() {
        let mut w = air_world();
        w.set_block((3, 100, 0), 1);
        let id = w.shoot_arrow(None, (0.0, 100.5, 0.0), (3.0, 0.0, 0.0));
        w.tick_projectiles(); // spawn only
        w.tick_projectiles(); // actual block hit; shake remains 7 this tick
        let landed_at = w.arrow_pos(id).expect("arrow landed");
        spawn_test_player(&mut w, 44, landed_at);
        // A freshly joined inventory starts dirty so the initial full sync can
        // be sent. Clear that setup state and compare the complete modeled
        // inventory state across every blocked shake tick.
        w.inventories.get_mut(&44).unwrap().dirty = false;
        let slots_before: Vec<_> = (0..crate::inventory::SLOT_COUNT)
            .map(|slot| w.inventories[&44].slot(slot))
            .collect();
        let state_id_before = w.inventories[&44].state_id();
        let pickups_before = w.inventories[&44].pickups;
        let total_before = w.inventories[&44].total_items();
        assert_eq!(w.projectiles[&id].shake_time, 7);

        for expected in (1..=6).rev() {
            let out = w.tick_projectiles();
            assert!(!out.removed.contains(&id), "shake {expected} still blocks pickup");
            assert_eq!(w.projectiles[&id].shake_time, expected);
            let inventory = &w.inventories[&44];
            assert_eq!((0..crate::inventory::SLOT_COUNT).map(|slot| inventory.slot(slot)).collect::<Vec<_>>(), slots_before);
            assert_eq!(inventory.state_id(), state_id_before);
            assert_eq!(inventory.pickups, pickups_before);
            assert_eq!(inventory.total_items(), total_before);
            assert!(!inventory.dirty, "no inventory sync is requested before shake clears");
        }

        let out = w.tick_projectiles();
        assert_eq!(w.projectiles.get(&id).map(|arrow| arrow.shake_time), None,
            "the seventh post-landing tick permits pickup and removes the arrow");
        assert!(out.removed.contains(&id));
        assert!(w.inventories[&44].dirty);
    }

    #[test]
    fn arrow_despawns_after_1200_ground_ticks() {
        let mut w = air_world();
        let id = w.shoot_arrow(Some(1), (0.0, 100.0, 0.0), (0.0, 0.0, 0.0));
        w.tick_projectiles();
        {
            let a = w.projectiles.get_mut(&id).expect("arrow");
            a.in_ground = true;
        }
        let out = w.tick_projectiles_at(std::time::Instant::now());
        assert!(out.is_empty());
        // 直接跑满 1200 tick 的插地计时。
        for _ in 0..ARROW_LIFETIME {
            w.tick_projectiles();
        }
        assert_eq!(w.arrow_count(), 0, "1200 tick 后移除");
    }
}
