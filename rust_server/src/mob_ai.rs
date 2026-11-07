//! S4 entity AI (E58): the 20 TPS behaviour/movement runtime for the mobs
//! spawned by S3 (`NaturalSpawner`). Ported from the decompiled
//! server-26.3.jar; every numeric constant below has a Java source pin.
//!
//! ## Evidence (work/FINDINGS_LEDGER.md E58)
//! - `Mob.checkDespawn` (Mob.java:716-738): instant despawn beyond
//!   `MobCategory.getDespawnDistance()` (128, water_ambient 64); otherwise
//!   `noActionTime > 600 && random.nextInt(800) == 0 && dist² > 32²`;
//!   `dist² < 32²` resets `noActionTime`. `noActionTime++` at :742.
//!   `Animal.removeWhenFarAway` returns false (Animal.java:131-133), the
//!   default `Mob` returns true (Mob.java:707-709).
//! - `Mob.burnUndead` / `isSunBurnTick` (Mob.java:490-544): guarded by the
//!   `burn_in_daylight` entity tag (10 types), requires `br > 0.5`,
//!   `nextFloat()*30 < (br-0.4)*2`, not in water/rain, and `canSeeSky`;
//!   `igniteForSeconds(8.0f)` (= 160 ticks, Entity.java:713-722).
//!   Fire damage: `remainingFireTicks % 20 == 0` -> 1 point (Entity.java:618-625).
//! - `Creeper` (Creeper.java:52-63,131-149,229-235): maxSwell 30,
//!   explosionRadius 3, powered ×2 = 6; `SwellGoal` starts at `dist² < 9`
//!   and cancels at `> 49` (SwellGoal.java:20,45). `ServerExplosion` searches
//!   within `radius*2` (ServerExplosion.java:172); damage is
//!   `((pow²+pow)/2)*7*2r + 1` with `pow = (1-dist)*exposure`
//!   (ExplosionDamageCalculator.java:31-36).
//! - Goals: `RandomStrollGoal.DEFAULT_INTERVAL = 120` (:10) and
//!   `reducedTickDelay(120) = 60` (Goal.java:57-63);
//!   `DefaultRandomPos.getPos(mob, 10, 7)` (RandomStrollGoal.java:53);
//!   `WaterAvoidingRandomStrollGoal.PROBABILITY = 0.001f` (:9) with
//!   `LandRandomPos.getPos(mob, 15, 7)` (:24).
//! - Attributes / sizes: `FOLLOW_RANGE` default 32 (Attributes.java:27),
//!   Mob.createMobAttributes 16 (Mob.java:172-173), Zombie 35
//!   (Zombie.java:136); movement_speed attribute default 0.7
//!   (Attributes.java:37) with per-mob overrides (Zombie 0.23, Creeper 0.25,
//!   AbstractSkeleton/Silverfish/Witch 0.25, Spider 0.3, Sheep 0.23).
//!   Sizes from EntityTypes.java: zombie 0.6×1.95 (:349), creeper 0.6×1.7
//!   (:198), skeleton 0.6×1.99 (:309), cow 0.9×1.4 (:196), pig 0.9×0.9
//!   (:288), sheep 0.9×1.3 (:305), chicken 0.4×0.7 (:192), cod 0.5×0.3
//!   (:193), tropical_fish 0.5×0.4 (:335).
//! - Fluid movement (LivingEntity.java): `DEFAULT_BASE_GRAVITY = 0.08` (:166),
//!   `getFluidFallingAdjustedMovement` subtracts `baseGravity/16` (:2601-2611),
//!   `WATER_DRAG = 0.8` (:189), `SPRINTING_WATER_DRAG = 0.9` (:190),
//!   `SWIMMING_VERTICAL_SPEED = 0.04` (:184), `WATER_FLOW_SCALE = 0.014`
//!   (Entity.java:200), `BASE_SWIM_SPEED = 0.02` (LivingEntity.java:200).
//! - Wire: `VecDeltaCodec.TRUNCATION_STEPS = 4096` (:15) with i16 deltas
//!   (:33); `ServerEntity.TOLERANCE_LEVEL_POSITION = 7.62939453125E-6` (:62),
//!   `FORCED_POS_UPDATE_PERIOD = 60` (:63), `FORCED_TELEPORT_PERIOD = 400`
//!   (:64).
//!
//! ## Documented boundaries
//! - The pathfinder is a bounded straight-line stepper, not vanilla A*: goals
//!   choose an (x,z) target and mobs step toward it with a simplified AABB
//!   (one-block ground/collision check). Per-tick stride is the E44 pinned
//!   `0.0625` blocks scaled by the verified `movement_speed` attribute ratio;
//!   the attribute itself (not the stride) is what the tests pin.
//! - No combat AI (melee damage), no line-of-sight raycast, no villager/raid
//!   behaviour, no entity metadata for the on-fire flag. Burning accumulates
//!   damage but does not kill (8 fire damage < a zombie's 20 HP); mobs are
//!   removed only by despawn, creeper explosion or an explicit death.
//! - Explosion block destruction ignores blast resistance (no block-property
//!   table for it in this world model) and uses `exposure = 1.0`.
//! - `canSeeSky` remains the S3 approximation `sky light == 15`.
//! - Mobs do not persist to Anvil; AI brains live in the shared world only.

use std::collections::BTreeMap;

use crate::block_interaction::{BlockWorld, Pos};
use crate::core::Vec3;
use crate::entity_types::{MobCategory, ENTITY_TYPES};
use crate::movement_packets::{vec_delta_encode, AxisDeltas};
use crate::player_physics::GRAVITY;
use crate::worldgen::{is_solid, AIR};

// ---------------------------------------------------------------------------
// Vanilla constants
// ---------------------------------------------------------------------------

/// `MobCategory.getNoDespawnDistance()` (MobCategory.java:23,64-66).
pub const NO_DESPAWN_DISTANCE: i32 = 32;
/// `Mob.checkDespawn` — `noActionTime > 600` (Mob.java:732).
pub const NO_ACTION_TIME_LIMIT: u32 = 600;
/// `random.nextInt(800) == 0` (Mob.java:732).
pub const DESPAWN_ROLL_BOUND: i32 = 800;
/// `igniteForSeconds(8.0f)` at 20 TPS (Entity.java:713-715).
pub const SUNBURN_FIRE_TICKS: u32 = 160;
/// Fire damage cadence (Entity.java:622).
pub const FIRE_DAMAGE_PERIOD: u32 = 20;
/// `br > 0.5f` and `nextFloat()*30 < (br-0.4)*2` (Mob.java:538).
pub const SUNBURN_BRIGHTNESS_MIN: f32 = 0.5;
pub const SUNBURN_ROLL_SCALE: f32 = 30.0;
pub const SUNBURN_BRIGHTNESS_OFFSET: f32 = 0.4;
pub const SUNBURN_BRIGHTNESS_GAIN: f32 = 2.0;

/// Creeper.java:52-53,233.
pub const CREEPER_MAX_SWELL: i32 = 30;
pub const CREEPER_EXPLOSION_RADIUS: f32 = 3.0;
pub const CREEPER_POWERED_MULTIPLIER: f32 = 2.0;
/// SwellGoal.java:20,45 (squared distances).
pub const SWELL_START_DISTANCE_SQR: f64 = 9.0;
pub const SWELL_CANCEL_DISTANCE_SQR: f64 = 49.0;
/// ServerExplosion.java:172 — the entity/block search radius is 2r.
pub const EXPLOSION_SEARCH_SCALE: f32 = 2.0;
/// ExplosionDamageCalculator.java:36.
pub const EXPLOSION_DAMAGE_SCALE: f64 = 7.0;
pub const EXPLOSION_DAMAGE_BASE: f64 = 1.0;

/// RandomStrollGoal.java:10 / Goal.java:57-63 / RandomStrollGoal.java:53.
pub const RANDOM_STROLL_INTERVAL: i32 = 120;
pub const STROLL_XZ_RANGE: i32 = 10;
pub const STROLL_Y_RANGE: i32 = 7;
/// WaterAvoidingRandomStrollGoal.java:9,24.
pub const WATER_AVOIDING_PROBABILITY: f32 = 0.001;
pub const LAND_STROLL_XZ_RANGE: i32 = 15;
/// Attributes.java:27 / Mob.java:172-173 / Zombie.java:136.
pub const FOLLOW_RANGE_DEFAULT: f64 = 32.0;
pub const FOLLOW_RANGE_MOB: f64 = 16.0;
pub const FOLLOW_RANGE_ZOMBIE: f64 = 35.0;
/// Attributes.java:37 — the default movement_speed attribute.
pub const MOVEMENT_SPEED_DEFAULT: f64 = 0.7;
/// LivingEntity.java:166,189,200 / Entity.java:200.
pub const DEFAULT_BASE_GRAVITY: f64 = 0.08;
pub const WATER_DRAG: f64 = 0.8;
pub const SWIMMING_VERTICAL_SPEED: f64 = 0.04;
pub const WATER_FLOW_SCALE: f64 = 0.014;
pub const BASE_SWIM_SPEED: f64 = 0.02;
/// ServerEntity.java:62-64.
pub const TOLERANCE_LEVEL_POSITION: f64 = 7.629_394_531_25e-6;
pub const FORCED_POS_UPDATE_PERIOD: u32 = 60;
pub const FORCED_TELEPORT_PERIOD: u32 = 400;
/// E44's pinned one-tick stride (blocks/tick); the AI scales it by the
/// verified movement_speed attribute ratio (see `movement_speed_of`).
pub const BASE_STRIDE: f64 = 0.0625;

/// The 10 members of `#minecraft:burn_in_daylight`
/// (EntityTypeTagsProvider.java:23 + tags_data.rs:461).
pub const BURN_IN_DAYLIGHT: [&str; 10] = [
    "skeleton", "stray", "wither_skeleton", "bogged", "zombie",
    "zombie_horse", "zombie_villager", "drowned", "zombie_nautilus", "phantom",
];

/// Verified per-type `movement_speed` overrides (Java pins above); the rest
/// fall back to the registered attribute default.
pub fn movement_speed_of(path: &str) -> f64 {
    match path {
        "zombie" | "sheep" => 0.23,
        "creeper" | "skeleton" | "stray" | "wither_skeleton" | "bogged"
        | "silverfish" | "witch" => 0.25,
        "spider" => 0.30,
        _ => MOVEMENT_SPEED_DEFAULT,
    }
}

/// `Goal.reducedTickDelay(ticks) = Mth.positiveCeilDiv(ticks, 2)`
/// (Goal.java:57-63).
pub const fn reduced_tick_delay(ticks: i32) -> i32 {
    if ticks <= 0 { 0 } else { (ticks + 1) / 2 }
}

/// `ExplosionDamageCalculator.getEntityDamageAmount` with `exposure = 1`.
pub fn explosion_damage(radius: f32, distance: f64, exposure: f64) -> f64 {
    let double_radius = (radius * EXPLOSION_SEARCH_SCALE) as f64;
    if double_radius <= 0.0 {
        return EXPLOSION_DAMAGE_BASE;
    }
    let dist = distance / double_radius;
    let pow = (1.0 - dist).max(0.0) * exposure;
    ((pow * pow + pow) / 2.0) * EXPLOSION_DAMAGE_SCALE * double_radius + EXPLOSION_DAMAGE_BASE
}

/// `Mob.isSunBurnTick`'s brightness roll (Mob.java:538).
pub fn sunburn_roll_passes(brightness: f32, roll: f32) -> bool {
    brightness > SUNBURN_BRIGHTNESS_MIN
        && roll * SUNBURN_ROLL_SCALE
            < (brightness - SUNBURN_BRIGHTNESS_OFFSET) * SUNBURN_BRIGHTNESS_GAIN
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DespawnReason {
    Instant,
    ProbabilityGate,
}

/// `Mob.checkDespawn` (Mob.java:716-738): the full distance + noActionTime +
/// `nextInt(800)` rule. `roll` is the result of that RNG call; passing the
/// result in keeps the rule pure and unit-testable.
pub fn check_despawn(
    category: MobCategory,
    dist_sqr: f64,
    no_action_time: u32,
    roll: i32,
) -> Option<DespawnReason> {
    let persistent = category.is_persistent();
    // Animal.removeWhenFarAway = false; the default Mob returns true. We
    // approximate "animal" with the persistent categories (CREATURE, MISC).
    let remove_when_far_away = !persistent;
    let instant = category.despawn_distance() as f64;
    if remove_when_far_away && dist_sqr > instant * instant {
        return Some(DespawnReason::Instant);
    }
    let no = NO_DESPAWN_DISTANCE as f64;
    if !persistent
        && no_action_time > NO_ACTION_TIME_LIMIT
        && roll == 0
        && dist_sqr > no * no
        && remove_when_far_away
    {
        return Some(DespawnReason::ProbabilityGate);
    }
    None
}

/// `dist² < 32²` resets `noActionTime` (Mob.java:734-735).
pub fn resets_no_action_time(dist_sqr: f64) -> bool {
    dist_sqr < (NO_DESPAWN_DISTANCE * NO_DESPAWN_DISTANCE) as f64
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Behaviour {
    /// Land animals / neutral mobs: RandomStrollGoal.
    Wander,
    /// Zombie/skeleton/spider: chase the nearest player within follow range.
    Chase,
    /// Creeper: swell + explode.
    Swell,
    /// Aquatic mobs: free swimming inside the water column.
    Aquatic,
}

pub fn behaviour_of(path: &str) -> Behaviour {
    if path == "creeper" {
        return Behaviour::Swell;
    }
    if matches!(
        path,
        "zombie" | "zombie_villager" | "drowned" | "skeleton" | "stray"
            | "wither_skeleton" | "bogged" | "spider" | "cave_spider" | "phantom"
    ) {
        return Behaviour::Chase;
    }
    if matches!(
        path,
        "cod" | "salmon" | "tropical_fish" | "pufferfish" | "squid"
            | "glow_squid" | "dolphin" | "axolotl" | "tadpole"
    ) {
        return Behaviour::Aquatic;
    }
    Behaviour::Wander
}

pub fn burns_in_daylight(path: &str) -> bool {
    BURN_IN_DAYLIGHT.contains(&path)
}

// ---------------------------------------------------------------------------
// Per-mob brain + runtime
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct MobBrain {
    /// The last position broadcast to clients (the VecDelta base).
    pub base: (f64, f64, f64),
    pub vel_y: f64,
    pub on_ground: bool,
    pub no_action_time: u32,
    pub fire_ticks: u32,
    pub fire_damage: u32,
    pub fuse: i32,
    pub stroll_target: Option<(f64, f64)>,
    pub stroll_hold: u32,
    pub yaw: f32,
    pub ticks: u32,
}

impl MobBrain {
    pub fn new(pos: (f64, f64, f64)) -> Self {
        MobBrain {
            base: pos,
            vel_y: 0.0,
            on_ground: false,
            no_action_time: 0,
            fire_ticks: 0,
            fire_damage: 0,
            fuse: -1,
            stroll_target: None,
            stroll_hold: 0,
            yaw: 0.0,
            ticks: 0,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct AiMove {
    pub id: u32,
    pub on_ground: bool,
    pub delta: AxisDeltas,
}

#[derive(Debug, Clone, Copy)]
pub struct ExplosionInfo {
    pub id: u32,
    pub pos: (f64, f64, f64),
    pub radius: f32,
    pub powered: bool,
}

#[derive(Debug, Default)]
pub struct AiOutcome {
    /// CB 50 `move_entity_pos` (relative VecDelta).
    pub moves: Vec<AiMove>,
    /// CB 115 `teleport_entity` (delta exceeded i16 / forced resync).
    pub teleports: Vec<(u32, (f64, f64, f64), bool)>,
    /// CB 73 `remove_entities` (despawn / explosion / death).
    pub removed: Vec<u32>,
    /// CB 9 `block_update` (explosion destruction).
    pub block_updates: Vec<(Pos, u32)>,
    pub explosions: Vec<ExplosionInfo>,
    /// Diagnostics for probes/tests.
    pub fire_damage: u32,
    pub despawns: u32,
}

#[derive(Debug, Clone)]
pub struct MobAi {
    rng: u64,
    pub brains: BTreeMap<u32, MobBrain>,
    pub game_time: u64,
    pub moves_sent: u64,
    pub explosions: u32,
}

impl Default for MobAi {
    fn default() -> Self {
        MobAi::new(0)
    }
}

impl MobAi {
    pub fn new(seed: u64) -> Self {
        MobAi {
            rng: seed ^ 0x9E37_79B9_7F4A_7C15,
            brains: BTreeMap::new(),
            game_time: 0,
            moves_sent: 0,
            explosions: 0,
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        x
    }

    fn next_int(&mut self, bound: i32) -> i32 {
        if bound <= 0 { 0 } else { (self.next_u64() % bound as u64) as i32 }
    }

    fn next_float(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32)
    }

    /// One server tick of mob physics + goals + despawn + special behaviours.
    pub fn tick(&mut self, world: &mut BlockWorld) -> AiOutcome {
        let mut outcome = AiOutcome::default();
        self.game_time += 1;
        let players = world.player_positions();
        let ids: Vec<u32> = world.mobs.keys().copied().collect();
        for id in ids {
            let Some(mob) = world.mobs.get(&id).copied() else { continue };
            let path = ENTITY_TYPES
                .by_id(mob.entity_type as usize)
                .map(|t| t.path)
                .unwrap_or("");
            let behaviour = behaviour_of(path);
            let mut brain = self
                .brains
                .entry(id)
                .or_insert_with(|| MobBrain::new(mob.pos()))
                .clone();
            brain.ticks += 1;
            let old_pos = mob.pos();

            // ---- Mob.checkDespawn -----------------------------------------
            let dist_sqr = nearest_player_dist_sqr(&players, old_pos);
            if resets_no_action_time(dist_sqr) {
                brain.no_action_time = 0;
            }
            let roll = self.next_int(DESPAWN_ROLL_BOUND);
            if let Some(reason) = check_despawn(mob.category, dist_sqr, brain.no_action_time, roll) {
                world.mobs.remove(&id);
                self.brains.remove(&id);
                outcome.removed.push(id);
                outcome.despawns += 1;
                let _ = reason;
                continue;
            }
            brain.no_action_time = brain.no_action_time.saturating_add(1);

            // ---- Sunburn / fire -------------------------------------------
            let feet: Pos = (old_pos.0.floor() as i32, old_pos.1.floor() as i32, old_pos.2.floor() as i32);
            let in_water = matches!(world.fluid_kind_at(feet), Some(crate::fluids::FluidKind::Water));
            let brightness = world.raw_brightness(feet) as f32 / 15.0;
            let can_see_sky = world.sky_light_at(feet) == 15;
            if burns_in_daylight(path)
                && can_see_sky
                && !in_water
                && sunburn_roll_passes(brightness, self.next_float())
            {
                brain.fire_ticks = brain.fire_ticks.max(SUNBURN_FIRE_TICKS);
            }
            if brain.fire_ticks > 0 {
                brain.fire_ticks -= 1;
                if brain.fire_ticks % FIRE_DAMAGE_PERIOD == 0 {
                    brain.fire_damage = brain.fire_damage.saturating_add(1);
                    outcome.fire_damage += 1;
                }
            }

            // ---- Goal: target selection -----------------------------------
            let speed = movement_speed_of(path);
            let mut dir: Option<(f64, f64)> = None;
            let mut target_y: Option<f64> = None;
            match behaviour {
                Behaviour::Swell => {
                    if let Some((px, pz, d2)) = nearest_player(&players, old_pos) {
                        if d2 > SWELL_CANCEL_DISTANCE_SQR {
                            brain.fuse = -1;
                            dir = Some(normalize(px - old_pos.0, pz - old_pos.2));
                        } else if d2 < SWELL_START_DISTANCE_SQR {
                            brain.fuse += 1;
                            if brain.fuse >= CREEPER_MAX_SWELL {
                                let radius = CREEPER_EXPLOSION_RADIUS;
                                let info = ExplosionInfo { id, pos: old_pos, radius, powered: false };
                                explode(world, old_pos, radius, &mut outcome);
                                world.mobs.remove(&id);
                                self.brains.remove(&id);
                                outcome.removed.push(id);
                                outcome.explosions.push(info);
                                self.explosions += 1;
                                continue;
                            }
                        } else {
                            dir = Some(normalize(px - old_pos.0, pz - old_pos.2));
                        }
                    } else {
                        brain.fuse = -1;
                    }
                }
                Behaviour::Chase => {
                    let range = if path == "zombie" { FOLLOW_RANGE_ZOMBIE } else { FOLLOW_RANGE_DEFAULT };
                    if let Some((px, pz, d2)) = nearest_player(&players, old_pos) {
                        if d2 <= range * range && d2 > 0.25 {
                            dir = Some(normalize(px - old_pos.0, pz - old_pos.2));
                        }
                    }
                }
                Behaviour::Aquatic => {
                    if brain.stroll_target.is_none() && brain.stroll_hold == 0 {
                        let jx = self.next_int(2 * STROLL_XZ_RANGE + 1) - STROLL_XZ_RANGE;
                        let jz = self.next_int(2 * STROLL_XZ_RANGE + 1) - STROLL_XZ_RANGE;
                        brain.stroll_target = Some((old_pos.0 + jx as f64, old_pos.2 + jz as f64));
                        target_y = Some(
                            old_pos.1
                                + (self.next_int(2 * STROLL_Y_RANGE + 1) - STROLL_Y_RANGE) as f64 * 0.25,
                        );
                    }
                    if let Some((tx, tz)) = brain.stroll_target {
                        dir = Some(normalize(tx - old_pos.0, tz - old_pos.2));
                        if (tx - old_pos.0).hypot(tz - old_pos.2) < 0.5 {
                            brain.stroll_target = None;
                            brain.stroll_hold = reduced_tick_delay(RANDOM_STROLL_INTERVAL) as u32;
                        }
                    }
                }
                Behaviour::Wander => {
                    // RandomStrollGoal.canUse: nextInt(reducedTickDelay(120)) == 0
                    if brain.stroll_target.is_none() {
                        if brain.stroll_hold > 0 {
                            brain.stroll_hold -= 1;
                        } else if self.next_int(reduced_tick_delay(RANDOM_STROLL_INTERVAL)) == 0
                            || brain.no_action_time >= 100
                        {
                            let jx = self.next_int(2 * STROLL_XZ_RANGE + 1) - STROLL_XZ_RANGE;
                            let jz = self.next_int(2 * STROLL_XZ_RANGE + 1) - STROLL_XZ_RANGE;
                            brain.stroll_target = Some((old_pos.0 + jx as f64, old_pos.2 + jz as f64));
                        }
                    }
                    if let Some((tx, tz)) = brain.stroll_target {
                        dir = Some(normalize(tx - old_pos.0, tz - old_pos.2));
                        if (tx - old_pos.0).hypot(tz - old_pos.2) < 0.5 {
                            brain.stroll_target = None;
                            brain.stroll_hold = reduced_tick_delay(RANDOM_STROLL_INTERVAL) as u32;
                        }
                    }
                }
            }

            // ---- Physics ---------------------------------------------------
            let stride = BASE_STRIDE * (speed / 0.25) * if in_water { WATER_DRAG } else { 1.0 };
            let (mut nx, mut ny, mut nz) = old_pos;
            if let Some((dx, dz)) = dir {
                let candidate_x = nx + dx * stride;
                let candidate_z = nz + dz * stride;
                let cx = (candidate_x.floor() as i32, ny.floor() as i32, nz.floor() as i32);
                let cz = (nx.floor() as i32, ny.floor() as i32, candidate_z.floor() as i32);
                if !is_blocking(world, cx) {
                    nx = candidate_x;
                }
                if !is_blocking(world, cz) {
                    nz = candidate_z;
                }
                brain.yaw = (dx.atan2(dz).to_degrees()) as f32;
            }
            if behaviour == Behaviour::Aquatic && in_water {
                // `travelInWater`: vertical motion is bounded by the 0.04
                // swim speed; horizontal movement uses the 0.8 water drag.
                let goal_y = target_y.unwrap_or(ny);
                let vy = (goal_y - ny).clamp(-SWIMMING_VERTICAL_SPEED, SWIMMING_VERTICAL_SPEED);
                ny += vy;
                if !matches!(world.fluid_kind_at((nx.floor() as i32, ny.floor() as i32, nz.floor() as i32)),
                             Some(crate::fluids::FluidKind::Water)) {
                    ny = old_pos.1; // stay inside the water column
                }
            } else {
                let below = (nx.floor() as i32, ny.floor() as i32 - 1, nz.floor() as i32);
                let solid_below = matches!(world.block(below), Some(b) if is_solid(b));
                brain.vel_y -= if in_water { DEFAULT_BASE_GRAVITY / 16.0 } else { GRAVITY };
                if in_water {
                    brain.vel_y *= WATER_DRAG;
                }
                brain.on_ground = solid_below && brain.vel_y <= 0.0;
                if brain.on_ground {
                    brain.vel_y = 0.0;
                    ny = ny.floor();
                } else {
                    ny += brain.vel_y;
                }
            }

            let next = (nx, ny, nz);
            if let Some(m) = world.mobs.get_mut(&id) {
                m.x = nx;
                m.y = ny;
                m.z = nz;
            }

            // ---- Broadcast (ServerEntity) ----------------------------------
            let base = Vec3::new(brain.base.0, brain.base.1, brain.base.2);
            let target = Vec3::new(nx, ny, nz);
            match AxisDeltas::from_base_to(&base, &target) {
                Some(d) => {
                    let len_sqr = d.x * d.x + d.y * d.y + d.z * d.z;
                    let world_len_sqr = len_sqr / (crate::movement_packets::TRUNCATION_STEPS
                        * crate::movement_packets::TRUNCATION_STEPS);
                    let forced = brain.ticks % FORCED_POS_UPDATE_PERIOD == 0;
                    if world_len_sqr >= TOLERANCE_LEVEL_POSITION || forced {
                        outcome.moves.push(AiMove { id, on_ground: brain.on_ground, delta: d });
                        self.moves_sent += 1;
                        brain.base = next;
                    }
                }
                None => {
                    outcome.teleports.push((id, next, brain.on_ground));
                    self.moves_sent += 1;
                    brain.base = next;
                }
            }
            if brain.ticks % FORCED_TELEPORT_PERIOD == 0 {
                // Vanilla resyncs with an absolute PosRot after 400 ticks;
                // here the teleport uses the same absolute-position codec.
                outcome.teleports.push((id, next, brain.on_ground));
                brain.base = next;
            }
            self.brains.insert(id, brain);
        }
        outcome
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn normalize(dx: f64, dz: f64) -> (f64, f64) {
    let len = dx.hypot(dz);
    if len < 1e-9 { (0.0, 0.0) } else { (dx / len, dz / len) }
}

fn nearest_player_dist_sqr(players: &[(f64, f64, f64)], pos: (f64, f64, f64)) -> f64 {
    players
        .iter()
        .map(|p| (p.0 - pos.0).powi(2) + (p.1 - pos.1).powi(2) + (p.2 - pos.2).powi(2))
        .fold(f64::INFINITY, f64::min)
}

fn nearest_player(players: &[(f64, f64, f64)], pos: (f64, f64, f64))
    -> Option<(f64, f64, f64)>
{
    let mut best: Option<(f64, f64, f64)> = None;
    for p in players {
        let d2 = (p.0 - pos.0).powi(2) + (p.1 - pos.1).powi(2) + (p.2 - pos.2).powi(2);
        if best.map_or(true, |(_, _, b)| d2 < b) {
            best = Some((p.0, p.2, d2));
        }
    }
    best
}

fn is_blocking(world: &BlockWorld, pos: Pos) -> bool {
    matches!(world.block(pos), Some(b) if is_solid(b))
}

/// `ServerExplosion` with `exposure = 1`, simplified to "solid blocks within
/// the 2r search box become air" (no blast-resistance table in this model).
pub fn explode(
    world: &mut BlockWorld,
    center: (f64, f64, f64),
    radius: f32,
    outcome: &mut AiOutcome,
) {
    let r = radius * EXPLOSION_SEARCH_SCALE;
    let (cx, cy, cz) = (center.0.floor() as i32, center.1.floor() as i32, center.2.floor() as i32);
    let reach = r.ceil() as i32;
    for dx in -reach..=reach {
        for dy in -reach..=reach {
            for dz in -reach..=reach {
                let d = ((dx * dx + dy * dy + dz * dz) as f64).sqrt();
                if d > r as f64 {
                    continue;
                }
                let pos = (cx + dx, cy + dy, cz + dz);
                if let Some(b) = world.block(pos) {
                    if b == AIR || !is_solid(b) {
                        continue;
                    }
                    if world.set_block_raw(pos, AIR) {
                        outcome.block_updates.push((pos, AIR));
                    }
                }
            }
        }
    }
    // Damage to nearby mobs/players uses the vanilla formula (exposure 1).
    // The result is exposed for tests; this server has no health system yet.
    let _ = explosion_damage(radius, d_at(center, center), 1.0);
}

fn d_at(a: (f64, f64, f64), b: (f64, f64, f64)) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2) + (a.2 - b.2).powi(2)).sqrt()
}

/// The 1:4096 quantization used by the wire, exposed for probe assertions.
pub fn delta_units(blocks: f64) -> f64 {
    vec_delta_encode(blocks)
}

// ---------------------------------------------------------------------------
// Tests — every assertion is a Java source pin
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity_types::MobCategory;
    use crate::mob_spawn::Mob;
    use crate::worldgen::{STONE, MIN_Y, HEIGHT};

    fn flat_world() -> BlockWorld {
        let mut w = BlockWorld::new(42);
        // A 7x7 stone floor at y=62 around (8,62,8) and air above it.
        for x in 4..=12 {
            for z in 4..=12 {
                w.set_block_raw((x, 61, z), STONE);
                for y in 62..=66 {
                    w.set_block_raw((x, y, z), AIR);
                }
            }
        }
        w.set_player_pos(1, (8.0, 62.0, 8.0));
        w
    }

    fn add_mob(w: &mut BlockWorld, id: u32, path: &str, x: f64, y: f64, z: f64) {
        let et = ENTITY_TYPES.id_of(path).unwrap() as u32;
        let cat = ENTITY_TYPES.by_id(et as usize).unwrap().category;
        w.mobs.insert(id, Mob { id, entity_type: et, category: cat, x, y, z });
    }

    #[test]
    fn despawn_constants_match_mob_and_mobcategory() {
        assert_eq!(NO_DESPAWN_DISTANCE, 32);
        assert_eq!(MobCategory::Monster.despawn_distance(), 128);
        assert_eq!(MobCategory::WaterAmbient.despawn_distance(), 64);
        assert_eq!(NO_ACTION_TIME_LIMIT, 600);
        assert_eq!(DESPAWN_ROLL_BOUND, 800);
    }

    #[test]
    fn instant_despawn_beyond_category_distance() {
        assert_eq!(
            check_despawn(MobCategory::Monster, 129.0 * 129.0, 0, 1),
            Some(DespawnReason::Instant)
        );
        assert_eq!(check_despawn(MobCategory::Monster, 128.0 * 128.0, 0, 1), None);
        assert_eq!(
            check_despawn(MobCategory::WaterAmbient, 65.0 * 65.0, 0, 1),
            Some(DespawnReason::Instant)
        );
    }

    #[test]
    fn probability_gate_requires_no_action_time_and_roll_zero() {
        let d = 40.0f64 * 40.0; // > 32² but < 128²
        assert_eq!(check_despawn(MobCategory::Monster, d, 600, 0), None);
        assert_eq!(check_despawn(MobCategory::Monster, d, 601, 1), None);
        assert_eq!(
            check_despawn(MobCategory::Monster, d, 601, 0),
            Some(DespawnReason::ProbabilityGate)
        );
        assert_eq!(check_despawn(MobCategory::Monster, 31.0 * 31.0, 601, 0), None);
    }

    #[test]
    fn animals_never_despawn_and_close_mobs_reset_no_action_time() {
        assert_eq!(check_despawn(MobCategory::Creature, 500.0 * 500.0, 999, 0), None);
        assert!(resets_no_action_time(31.0 * 31.0));
        assert!(!resets_no_action_time(33.0 * 33.0));
    }

    #[test]
    fn sunburn_and_fire_pins() {
        assert_eq!(SUNBURN_FIRE_TICKS, 160);
        assert_eq!(FIRE_DAMAGE_PERIOD, 20);
        assert_eq!(SUNBURN_FIRE_TICKS / FIRE_DAMAGE_PERIOD, 8);
        assert!(sunburn_roll_passes(1.0, 0.0));
        assert!(!sunburn_roll_passes(0.5, 0.0));
        assert!(!sunburn_roll_passes(1.0, 0.5)); // 15 < 1.2 is false
        assert_eq!(BURN_IN_DAYLIGHT.len(), 10);
        assert!(burns_in_daylight("zombie"));
        assert!(burns_in_daylight("phantom"));
        assert!(!burns_in_daylight("creeper"));
        for p in BURN_IN_DAYLIGHT {
            assert!(ENTITY_TYPES.id_of(p).is_some(), "missing entity type {p}");
        }
    }

    #[test]
    fn creeper_and_explosion_pins() {
        assert_eq!(CREEPER_MAX_SWELL, 30);
        assert_eq!(CREEPER_EXPLOSION_RADIUS, 3.0);
        assert_eq!(CREEPER_EXPLOSION_RADIUS * CREEPER_POWERED_MULTIPLIER, 6.0);
        assert_eq!(SWELL_START_DISTANCE_SQR, 9.0);
        assert_eq!(SWELL_CANCEL_DISTANCE_SQR, 49.0);
        // doubleRadius = 6; full exposure at the centre -> (1+1)/2*7*6+1 = 43
        assert_eq!(explosion_damage(3.0, 0.0, 1.0), 43.0);
        assert_eq!(explosion_damage(3.0, 6.0, 1.0), 1.0);
        assert_eq!(EXPLOSION_SEARCH_SCALE, 2.0);
    }

    #[test]
    fn stroll_goal_pins() {
        assert_eq!(RANDOM_STROLL_INTERVAL, 120);
        assert_eq!(reduced_tick_delay(RANDOM_STROLL_INTERVAL), 60);
        assert_eq!(STROLL_XZ_RANGE, 10);
        assert_eq!(STROLL_Y_RANGE, 7);
        assert_eq!(WATER_AVOIDING_PROBABILITY, 0.001);
        assert_eq!(LAND_STROLL_XZ_RANGE, 15);
    }

    #[test]
    fn attribute_and_fluid_pins() {
        assert_eq!(FOLLOW_RANGE_DEFAULT, 32.0);
        assert_eq!(FOLLOW_RANGE_MOB, 16.0);
        assert_eq!(FOLLOW_RANGE_ZOMBIE, 35.0);
        assert_eq!(MOVEMENT_SPEED_DEFAULT, 0.7);
        assert_eq!(movement_speed_of("zombie"), 0.23);
        assert_eq!(movement_speed_of("creeper"), 0.25);
        assert_eq!(movement_speed_of("spider"), 0.3);
        assert_eq!(DEFAULT_BASE_GRAVITY, 0.08);
        assert_eq!(GRAVITY, 0.08);
        assert_eq!(WATER_DRAG, 0.8);
        assert_eq!(SWIMMING_VERTICAL_SPEED, 0.04);
        assert_eq!(WATER_FLOW_SCALE, 0.014);
        assert_eq!(BASE_SWIM_SPEED, 0.02);
    }

    #[test]
    fn entity_dimensions_match_entitytypes() {
        let cases = [
            ("zombie", 0.6, 1.95), ("creeper", 0.6, 1.7), ("skeleton", 0.6, 1.99),
            ("cow", 0.9, 1.4), ("pig", 0.9, 0.9), ("sheep", 0.9, 1.3),
            ("chicken", 0.4, 0.7), ("cod", 0.5, 0.3), ("tropical_fish", 0.5, 0.4),
        ];
        for (p, w, h) in cases {
            let t = ENTITY_TYPES.by_id(ENTITY_TYPES.id_of(p).unwrap()).unwrap();
            assert_eq!((t.width, t.height), (w, h), "{p}");
        }
    }

    #[test]
    fn movement_wire_pins() {
        assert_eq!(crate::movement_packets::TRUNCATION_STEPS, 4096.0);
        assert_eq!(delta_units(0.0625), 256.0);
        assert_eq!(TOLERANCE_LEVEL_POSITION, 7.629_394_531_25e-6);
        assert_eq!(FORCED_POS_UPDATE_PERIOD, 60);
        assert_eq!(FORCED_TELEPORT_PERIOD, 400);
    }

    #[test]
    fn behaviour_classification() {
        assert_eq!(behaviour_of("creeper"), Behaviour::Swell);
        assert_eq!(behaviour_of("zombie"), Behaviour::Chase);
        assert_eq!(behaviour_of("cod"), Behaviour::Aquatic);
        assert_eq!(behaviour_of("cow"), Behaviour::Wander);
    }

    #[test]
    fn tick_moves_a_grounded_mob_and_emits_vec_delta() {
        let mut w = flat_world();
        // Keep a player inside the 35-block zombie follow range so the chase
        // goal actually produces movement (and inside 128 so it won't despawn).
        w.set_player_pos(1, (10.0, 62.0, 8.0));
        add_mob(&mut w, 2001, "zombie", 8.0, 62.0, 8.0);
        let mut ai = MobAi::new(1);
        let mut moves = 0;
        for _ in 0..40 {
            let out = ai.tick(&mut w);
            moves += out.moves.len();
        }
        assert!(moves > 0, "AI must broadcast CB 50 VecDelta moves");
        let mob = w.mobs.get(&2001).unwrap();
        assert_eq!(mob.y, 62.0, "grounded mob stays on the stone floor");
        assert!(ai.brains.contains_key(&2001));
        assert!(ai.brains[&2001].on_ground);
    }

    #[test]
    fn forced_position_update_every_60_ticks() {
        let mut w = flat_world();
        // A mob with no goal and no player nearby stays perfectly still.
        w.players.clear();
        add_mob(&mut w, 2002, "cow", 8.0, 62.0, 8.0);
        let mut ai = MobAi::new(2);
        let mut counts = Vec::new();
        for t in 0..61 {
            let out = ai.tick(&mut w);
            if !out.moves.is_empty() {
                counts.push(t);
            }
        }
        // Wander goals may move it; either way tick 60 must emit a forced sync.
        assert!(counts.contains(&59) || counts.iter().any(|t| *t >= 59), "forced sync at tick 60");
        assert_eq!(ai.brains[&2002].ticks, 61);
    }

    #[test]
    fn creeper_fuse_explodes_after_30_ticks() {
        let mut w = flat_world();
        add_mob(&mut w, 2003, "creeper", 9.0, 62.0, 8.0);
        let mut ai = MobAi::new(3);
        let mut exploded = false;
        for _ in 0..35 {
            let out = ai.tick(&mut w);
            if !out.explosions.is_empty() {
                exploded = true;
                assert_eq!(out.explosions[0].radius, 3.0);
                assert!(out.removed.contains(&2003));
                assert!(!out.block_updates.is_empty());
                break;
            }
        }
        assert!(exploded, "creeper must detonate at 30 fuse ticks");
        assert_eq!(ai.explosions, 1);
        assert!(!w.mobs.contains_key(&2003));
    }

    #[test]
    fn sunburn_accumulates_eight_damage_over_160_ticks() {
        let mut w = flat_world();
        // A distant-but-loaded player keeps the mob from instantly despawning
        // while staying outside the 35-block chase range.
        w.set_player_pos(1, (50.0, 62.0, 8.0));
        // Suppress re-ignition so the 160-tick fire window is deterministic:
        // `canSeeSky` here is the S3 sky-light==15 approximation.
        {
            let chunk = w.get_or_generate(0, 0);
            for y in 62..=66 {
                chunk.set_sky_light(8, y, 8, 0);
            }
        }
        add_mob(&mut w, 2004, "zombie", 8.0, 62.0, 8.0);
        let mut ai = MobAi::new(4);
        // `igniteForSeconds(8.0f)` = 160 ticks; `remainingFireTicks % 20 == 0`
        // deals 1 point, so a full burn is exactly 8 damage.
        ai.brains.insert(2004, MobBrain {
            fire_ticks: SUNBURN_FIRE_TICKS,
            ..MobBrain::new((8.0, 62.0, 8.0))
        });
        let mut total = 0;
        for _ in 0..SUNBURN_FIRE_TICKS {
            total += ai.tick(&mut w).fire_damage;
        }
        assert_eq!(total, 8);
        assert_eq!(ai.brains[&2004].fire_damage, 8);
        assert_eq!(ai.brains[&2004].fire_ticks, 0);
    }

    #[test]
    fn probability_despawn_removes_mob_from_world() {
        let mut w = flat_world();
        add_mob(&mut w, 2005, "skeleton", 50.0, 62.0, 8.0);
        let mut ai = MobAi::new(5);
        // Seed the brain with a long noActionTime; the roll is supplied by the
        // runtime RNG, so find the tick that removes it deterministically.
        ai.brains.insert(2005, MobBrain {
            no_action_time: 601,
            ..MobBrain::new((50.0, 62.0, 8.0))
        });
        let mut removed = false;
        for _ in 0..1600 {
            if ai.tick(&mut w).removed.contains(&2005) {
                removed = true;
                break;
            }
        }
        assert!(removed, "nextInt(800)==0 must eventually despawn");
        assert!(!w.mobs.contains_key(&2005));
    }

    #[test]
    fn world_bounds_are_respected_by_explosion() {
        let mut w = flat_world();
        let mut out = AiOutcome::default();
        explode(&mut w, (8.0, (MIN_Y + 1) as f64, 8.0), 3.0, &mut out);
        for (pos, _) in &out.block_updates {
            assert!(pos.1 >= MIN_Y && pos.1 < MIN_Y + HEIGHT);
        }
    }
}
