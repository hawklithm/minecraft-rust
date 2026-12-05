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
/// MC30-02: per-tick decay of the server-side knockback velocity carried by a
/// full-damage hit (vanilla integrates `deltaMovement` with drag each tick).
pub const KNOCKBACK_DECAY: f64 = 0.8;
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

// ---- E120: the behavior layer (PanicGoal / MeleeAttackGoal / jump) --------

/// `PanicGoal` speedModifier (PanicGoal.java:31) — panic runs at 2× the
/// mob's base movement speed.
pub const PANIC_SPEED_MODIFIER: f64 = 2.0;
/// `PanicGoal#isPanic` duration roll: 60 + nextInt(50) ticks.
pub const PANIC_DURATION_BASE: u32 = 60;
pub const PANIC_DURATION_SPREAD: u32 = 50;
/// Passive mobs that get `PanicGoal` (the ones this server spawns).
pub const PANICS: [&str; 12] = [
    "cow", "mooshroom", "pig", "sheep", "chicken", "rabbit", "villager",
    "horse", "donkey", "mule", "cat", "wolf",
];
/// `Zombie#zombieAttack`: 20-tick melee interval (Zombie.java).
pub const MELEE_ATTACK_INTERVAL: u32 = 20;
/// `MeleeAttackGoal#getAttackReachSqr`: reach ≈ 1.0 block (width 0.6 mob).
pub const MELEE_REACH_SQR: f64 = 1.0;
/// `LivingEntity` jump power (Entity.java jumpFromGround → 0.42).
pub const JUMP_POWER: f64 = 0.42;
/// The `MOB_ATTACK` damage-sources name (damage_type registry).
pub const DAMAGE_MOB_ATTACK: &str = "mob_attack";

// ---- E122: breeding (Animal#setInLove / canMate / spawnChildFromBreeding) --

/// `Animal#setInLove` → `inLoveTime = 600` ticks (Animal.java:90-96).
pub const LOVE_TICKS: u32 = 600;
/// `Animal#resetLove` / 生完后的 `setAge` 冷却 = 6000 ticks (Animal.java:60,150).
pub const BREEDING_COOLDOWN: u32 = 6000;
/// `AgeableMob#getBabyStartAge` = **-24000**：幼崽每 tick +1，到 0 成年。
pub const BABY_AGE: i32 = -24000;
/// `Animal#canMate` 的伙伴距离：8 格（`distanceToSqr(...) < 64.0`）。
pub const BREED_RANGE_SQR: f64 = 64.0;
/// `Mob#finalizeSpawn`/`AgeableMob#setAge` 的幼崽 HP 系数不建模，只记血量不变。

/// 每种可繁殖生物的食物（`Animal#isFood` → `ItemTags.COW_FOOD` 等）。
/// 只列本 server 会生成的种类；返回空表 = 不可用食物催情。
pub fn breeding_food(path: &str) -> &'static [&'static str] {
    match path {
        "cow" | "mooshroom" | "sheep" | "goat" => &["wheat"],
        "pig" => &["carrot", "potato", "beetroot"],
        "chicken" => &["wheat_seeds", "melon_seeds", "pumpkin_seeds", "beetroot_seeds"],
        "rabbit" => &["carrot", "golden_carrot", "dandelion"],
        "horse" | "donkey" | "mule" => &["golden_apple", "golden_carrot", "apple"],
        _ => &[],
    }
}

/// 该生物是否吃这个物品（`isFood`）。
pub fn is_breeding_food(path: &str, item: &str) -> bool {
    breeding_food(path).iter().any(|f| *f == item)
}

/// Melee attack damage per difficulty (Zombie attribute attack 3.0 with the
/// easy/hard difficulty multipliers; skeletons share the zombie values).
pub fn melee_damage_for(difficulty: crate::food::Difficulty) -> f32 {
    match difficulty {
        crate::food::Difficulty::Peaceful => 0.0,
        crate::food::Difficulty::Easy => 2.0,
        crate::food::Difficulty::Normal => 3.0,
        crate::food::Difficulty::Hard => 4.5,
    }
}

/// PanicGoal membership: passive mobs only.
pub fn panics_of(path: &str) -> bool {
    PANICS.contains(&path)
}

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
    /// E120: PanicGoal panic countdown (ticks left to flee).
    pub panic_ticks: u32,
    /// E120: MeleeAttackGoal attack cooldown (ticks until next swing).
    pub attack_cooldown: u32,
    /// E122: `Animal#inLove` countdown（吃到催情食物后 600 tick）。
    pub love_ticks: u32,
    /// E122: 生完之后 6000 tick 内不能再次发情（`Animal#resetLove`）。
    pub breed_cooldown: u32,
    /// MC30-02: server-side knockback velocity carried by a full-damage hit
    /// (`LivingEntity#dealDefaultKnockback`). The AI tick integrates it into
    /// the authoritative position and decays it; the client-only
    /// `set_entity_motion` packet is reverted by the next position broadcast.
    pub kb_x: f64,
    pub kb_z: f64,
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
            panic_ticks: 0,
            attack_cooldown: 0,
            love_ticks: 0,
            breed_cooldown: 0,
            kb_x: 0.0,
            kb_z: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct AiMove {
    pub id: u32,
    pub on_ground: bool,
    pub delta: AxisDeltas,
}

#[derive(Debug, Clone)]
pub struct ExplosionInfo {
    pub id: u32,
    pub pos: (f64, f64, f64),
    pub radius: f32,
    pub powered: bool,
    pub block_count: i32,
    pub player_knockback: Vec<(u64, (f64, f64, f64))>,
    pub interacts_with_blocks: bool,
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
    /// E120 diagnostics: `(mob id, player key, damage)` melee hits landed.
    pub melee_hits: Vec<(u32, u64, f32)>,
    /// E120 diagnostics: mobs currently in panic.
    pub panicking: u32,
    /// E120 diagnostics: jump-assists emitted.
    pub jumps: u32,
    /// E122: 新生幼崽 `(baby id, entity type id, x, y, z)` —— 连接层据此发
    /// CB 1 `add_entity`（客户端要先有实体才能渲染/收到后续移动）。
    pub babies: Vec<(u32, u32, f64, f64, f64)>,
    /// E122: 成功配对繁殖的次数（诊断 / 探针）。
    pub breeding: u32,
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
    /// E122: 成功繁殖次数（累计）。
    pub breeding: u32,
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
            breeding: 0,
        }
    }

    /// Forget the runtime brain when an entity is finally removed.
    pub fn remove_mob(&mut self, id: u32) {
        self.brains.remove(&id);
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
            if world.is_mob_dying(id) {
                continue;
            }
            let Some(mob) = world.mobs.get(&id).copied() else { continue };
            let path = ENTITY_TYPES
                .by_id(mob.entity_type as usize)
                .map(|t| t.path)
                .unwrap_or("");
            // E149：`ServerEntity.sendChanges` 的 updateInterval 门控
            // （默认 3；`u32::MAX` = noUpdateInterval，永不周期性同步）。
            let update_interval = ENTITY_TYPES
                .by_id(mob.entity_type as usize)
                .map(|t| t.update_interval)
                .unwrap_or(3);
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
            // 原生 `Entity#move` 在雨中 `clearFire()`（Entity.java:1033-1035），
            // 随后才递减 fire_ticks；这里按同一顺序处理燃烧中的生物。
            let head: Pos = (feet.0, old_pos.1.floor() as i32 + 1, feet.2);
            if brain.fire_ticks > 0 && (world.is_raining_at(feet) || world.is_raining_at(head)) {
                brain.fire_ticks = 0;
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
            let mut panic_speed = false;
            // E120: PanicGoal has priority over every other movement goal.
            if brain.panic_ticks > 0 {
                brain.panic_ticks -= 1;
                panic_speed = true;
                dir = match nearest_player(&players, old_pos) {
                    Some((px, pz, _)) => {
                        // Flee directly away from the nearest player.
                        let (dx, dz) = normalize(old_pos.0 - px, old_pos.2 - pz);
                        Some((dx, dz))
                    }
                    None => Some((
                        self.next_int(2001) as f64 / 1000.0 - 1.0,
                        self.next_int(2001) as f64 / 1000.0 - 1.0,
                    )),
                };
            }
            match behaviour {
                Behaviour::Swell => {
                    if let Some((px, pz, d2)) = nearest_player(&players, old_pos) {
                        if d2 > SWELL_CANCEL_DISTANCE_SQR {
                            brain.fuse = -1;
                            if dir.is_none() {
                                dir = Some(normalize(px - old_pos.0, pz - old_pos.2));
                            }
                        } else if d2 < SWELL_START_DISTANCE_SQR {
                            brain.fuse += 1;
                            if brain.fuse >= CREEPER_MAX_SWELL {
                                let radius = CREEPER_EXPLOSION_RADIUS;
                                let old_updates = outcome.block_updates.len();
                                let impulses = explode_with_random(world, old_pos, radius, Some(id), &mut outcome, || self.next_float());
                                for (target, pos, impulse) in impulses.mobs {
                                    let brain = self.brains.entry(target).or_insert_with(|| MobBrain::new(pos));
                                    brain.kb_x += impulse.0;
                                    brain.vel_y += impulse.1;
                                    brain.kb_z += impulse.2;
                                    let velocity = (brain.kb_x, brain.vel_y, brain.kb_z);
                                    world.broadcast_entity(crate::game_packets_data::CB_SET_ENTITY_MOTION,
                                        crate::damage::encode_set_entity_motion(target as i32, velocity), pos, 160.0);
                                }
                                let interacts_with_blocks = !matches!(world.game_rules.get("minecraft:mob_griefing"),
                                    Ok(Some(crate::game_rules_saved_data::RuleValue::Bool(false))));
                                let info = ExplosionInfo { id, pos: old_pos, radius, powered: false,
                                    block_count: (outcome.block_updates.len() - old_updates) as i32,
                                    player_knockback: impulses.players, interacts_with_blocks };
                                world.mobs.remove(&id);
                                self.brains.remove(&id);
                                outcome.removed.push(id);
                                outcome.explosions.push(info);
                                self.explosions += 1;
                                continue;
                            }
                        } else if dir.is_none() {
                            dir = Some(normalize(px - old_pos.0, pz - old_pos.2));
                        }
                    } else {
                        brain.fuse = -1;
                    }
                }
                Behaviour::Chase => {
                    let range = if path == "zombie" { FOLLOW_RANGE_ZOMBIE } else { FOLLOW_RANGE_DEFAULT };
                    if let Some((px, pz, d2)) = nearest_player(&players, old_pos) {
                        if d2 <= range * range && d2 > 0.25 && dir.is_none() {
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
            let mut stride = BASE_STRIDE * (speed / 0.25) * if in_water { WATER_DRAG } else { 1.0 };
            if panic_speed {
                stride *= PANIC_SPEED_MODIFIER;
            }
            let (mut nx, mut ny, mut nz) = old_pos;
            // MC30-02: apply the server-side knockback velocity accumulated by
            // a full-damage hit, then decay it. This moves the authoritative
            // position so the next position broadcast is not reverted by the
            // client-only `set_entity_motion` packet.
            if brain.kb_x != 0.0 || brain.kb_z != 0.0 {
                nx += brain.kb_x;
                nz += brain.kb_z;
                brain.kb_x *= KNOCKBACK_DECAY;
                brain.kb_z *= KNOCKBACK_DECAY;
                if brain.kb_x.abs() < 1e-9 {
                    brain.kb_x = 0.0;
                }
                if brain.kb_z.abs() < 1e-9 {
                    brain.kb_z = 0.0;
                }
            }
            if let Some((dx, dz)) = dir {
                let candidate_x = nx + dx * stride;
                let candidate_z = nz + dz * stride;
                let cx = (candidate_x.floor() as i32, ny.floor() as i32, nz.floor() as i32);
                let cz = (nx.floor() as i32, ny.floor() as i32, candidate_z.floor() as i32);
                let blocked_x = is_blocking(world, cx);
                let blocked_z = is_blocking(world, cz);
                if !blocked_x {
                    nx = candidate_x;
                }
                if !blocked_z {
                    nz = candidate_z;
                }
                brain.yaw = (dx.atan2(dz).to_degrees()) as f32;
                // E120: jump-assist — a grounded mob whose horizontal path is
                // blocked takes the vanilla ground-jump power to step up.
                if (blocked_x || blocked_z) && brain.on_ground && !in_water {
                    let head = (nx.floor() as i32, ny.floor() as i32 + 1, nz.floor() as i32);
                    if !is_blocking(world, head) {
                        brain.vel_y = JUMP_POWER;
                        brain.on_ground = false;
                        outcome.jumps += 1;
                    }
                }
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
                    // E149：未到期时不推进 `base`，位移在下一个到期 tick
                    // 累积成更大的 VecDelta（与 vanilla 一致）。
                    let interval_due = update_interval == 1
                        || (update_interval != u32::MAX
                            && brain.ticks % update_interval == 0);
                    if interval_due && (world_len_sqr >= TOLERANCE_LEVEL_POSITION || forced) {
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

            // ---- E120: MeleeAttackGoal ------------------------------------
            // Chase mobs within reach swing every 20 ticks; the damage scales
            // with the difficulty and lands through the standard E74 pipeline
            // (vitals + hurt animation + health sync).
            if behaviour == Behaviour::Chase && brain.attack_cooldown > 0 {
                brain.attack_cooldown -= 1;
            }
            if behaviour == Behaviour::Chase && brain.attack_cooldown == 0 {
                let reach = MELEE_REACH_SQR;
                if let Some((&key, &ppos)) = world
                    .players
                    .iter()
                    .min_by_key(|(_, p)| {
                        let (dx, dy, dz) = (p.0 - next.0, p.1 - next.1, p.2 - next.2);
                        (dx * dx + dy * dy + dz * dz) as u128
                    })
                {
                    let (dx, dy, dz) = (ppos.0 - next.0, ppos.1 - next.1, ppos.2 - next.2);
                    if dx * dx + dy * dy + dz * dz <= reach
                        && world.difficulty != crate::food::Difficulty::Peaceful
                    {
                        let damage = melee_damage_for(world.difficulty);
                        let source = crate::damage::DamageSource {
                            // `LivingEntity#hurtServer` receives the attacking entity as
                            // the damage source, so knockback points away from the mob.
                            position: Some(next),
                            cause_kind: crate::damage::DamageEntityKind::PreScaledDifficulty,
                            ..crate::damage::DamageSource::of_type(DAMAGE_MOB_ATTACK)
                        };
                        if world.hurt_player(key, damage, &source).is_some() {
                            outcome.melee_hits.push((id, key, damage));
                        }
                        brain.attack_cooldown = MELEE_ATTACK_INTERVAL;
                    }
                }
            }

            // ---- E120: PanicGoal trigger -----------------------------------
            // A burning passive mob panics (60 + nextInt(50) ticks) and sprints
            // away at 2× speed until the timer runs out.
            if brain.fire_ticks > 0 && panics_of(path) && brain.panic_ticks == 0 {
                brain.panic_ticks =
                    PANIC_DURATION_BASE + self.next_int(PANIC_DURATION_SPREAD as i32) as u32;
                brain.stroll_target = None;
                outcome.panicking += 1;
            }
            if brain.panic_ticks > 0 {
                outcome.panicking += 1;
            }

            // ---- E122: AgeableMob#aiStep + Animal love countdown -----------
            // 幼崽每 tick +1，到 0 成年；发情窗口与繁殖冷却各自倒计时。
            if brain.love_ticks > 0 {
                brain.love_ticks -= 1;
            }
            if brain.breed_cooldown > 0 {
                brain.breed_cooldown -= 1;
            }
            if let Some(m) = world.mobs.get_mut(&id) {
                if m.age < 0 {
                    m.age += 1;
                    if m.age == 0 {
                        // AgeableMob#setAge 跨 0 时 set(DATA_BABY_ID,false)，
                        // 由 20Hz tick 的 pending_client_packets 冲刷到各连接。
                        world.pending_client_packets.push((
                            crate::game_packets_data::CB_SET_ENTITY_DATA,
                            crate::e127::encode_baby(id, false),
                        ));
                    }
                }
            }

            self.brains.insert(id, brain);
        }

        // ---- E122: Animal#canMate → spawnChildFromBreeding ----------------
        // 两头同类、都在发情窗口内、距离 < 8 格 → 生一只幼崽，双方进 6000
        // tick 冷却（`Animal#spawnChildFromBreeding` → `resetLove`）。
        let ids: Vec<u32> = world.mobs.keys().copied().collect();
        let mut taken: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
        for i in 0..ids.len() {
            let a = ids[i];
            if taken.contains(&a) || world.is_mob_dying(a) {
                continue;
            }
            let (Some(ma), Some(ba)) = (world.mobs.get(&a).copied(), self.brains.get(&a).cloned())
            else {
                continue;
            };
            if ba.love_ticks == 0 || ba.breed_cooldown > 0 || ma.age < 0 {
                continue;
            }
            for &b in &ids[i + 1..] {
                if taken.contains(&b) || world.is_mob_dying(b)
                    || world.mobs.get(&b).map(|m| m.entity_type) != Some(ma.entity_type) {
                    continue;
                }
                let Some(bb) = self.brains.get(&b).cloned() else { continue };
                let Some(mb) = world.mobs.get(&b).copied() else { continue };
                if bb.love_ticks == 0 || bb.breed_cooldown > 0 || mb.age < 0 {
                    continue;
                }
                let d2 = (ma.x - mb.x).powi(2) + (ma.y - mb.y).powi(2) + (ma.z - mb.z).powi(2);
                if d2 >= BREED_RANGE_SQR {
                    continue;
                }
                // 幼崽落点 = 父母中点（vanilla `getBreedOffspring` 用随机 0.5
                // 混合；这里取中点，位置可预测，便于探针断言）。
                let baby_id = world.next_entity_id;
                world.next_entity_id += 1;
                let baby = crate::mob_spawn::Mob {
                    id: baby_id,
                    entity_type: ma.entity_type,
                    category: ma.category,
                    x: (ma.x + mb.x) / 2.0,
                    y: (ma.y + mb.y) / 2.0,
                    z: (ma.z + mb.z) / 2.0,
                    age: BABY_AGE,
                };
                let (bx, by, bz) = baby.pos();
                world.mobs.insert(baby_id, baby);
                self.brains.insert(baby_id, MobBrain::new((bx, by, bz)));
                for parent in [a, b] {
                    if let Some(pb) = self.brains.get_mut(&parent) {
                        pb.love_ticks = 0;
                        pb.breed_cooldown = BREEDING_COOLDOWN;
                    }
                }
                outcome.babies.push((baby_id, ma.entity_type, bx, by, bz));
                outcome.breeding += 1;
                self.breeding += 1;
                taken.insert(a);
                taken.insert(b);
                taken.insert(baby_id);
                break;
            }
        }
        self.tick_primed_tnt(world, &mut outcome);
        outcome
    }

    fn tick_primed_tnt(&mut self, world: &mut BlockWorld, outcome: &mut AiOutcome) {
        let ids: Vec<_> = world.primed_tnt.keys().copied().collect();
        for id in ids {
            let Some(mut tnt) = world.primed_tnt.get(&id).cloned() else { continue };
            // Other dimensions need their own terrain and explosion consumers.
            if tnt.dimension != crate::storage::DimensionKey::Overworld { continue; }
            let cell = (tnt.pos.0.floor() as i32, tnt.pos.1.floor() as i32, tnt.pos.2.floor() as i32);
            if world.block(cell).is_none() { continue; }
            tnt.velocity.1 -= 0.04;
            let mut next = (tnt.pos.0 + tnt.velocity.0, tnt.pos.1 + tnt.velocity.1, tnt.pos.2 + tnt.velocity.2);
            let next_cell = (next.0.floor() as i32, next.1.floor() as i32, next.2.floor() as i32);
            let grounded = tnt.velocity.1 < 0.0 && is_blocking(world, next_cell);
            if grounded {
                next.1 = next.1.floor() + 1.0;
                tnt.velocity.1 *= -0.5;
                tnt.velocity.0 *= 0.7;
                tnt.velocity.2 *= 0.7;
            }
            tnt.pos = next;
            tnt.velocity = (tnt.velocity.0 * 0.98, tnt.velocity.1 * 0.98, tnt.velocity.2 * 0.98);
            tnt.fuse -= 1;
            world.primed_tnt_dirty = true;
            if tnt.fuse > 0 {
                world.primed_tnt.insert(id, tnt.clone());
                outcome.teleports.push((id, tnt.pos, grounded));
                continue;
            }
            world.primed_tnt.remove(&id);
            outcome.removed.push(id);
            if matches!(world.game_rules.get("minecraft:tnt_explodes"),
                Ok(Some(crate::game_rules_saved_data::RuleValue::Bool(false)))) { continue; }
            let center = (tnt.pos.0, tnt.pos.1 + 0.06125, tnt.pos.2);
            let before = outcome.block_updates.len();
            let impulses = explode_impl(world, center, 4.0, Some(id), tnt.owner, true, false, None, outcome, || self.next_float());
            for (target, pos, impulse) in impulses.mobs {
                let brain = self.brains.entry(target).or_insert_with(|| MobBrain::new(pos));
                brain.kb_x += impulse.0; brain.vel_y += impulse.1; brain.kb_z += impulse.2;
                world.broadcast_entity(crate::game_packets_data::CB_SET_ENTITY_MOTION,
                    crate::damage::encode_set_entity_motion(target as i32, (brain.kb_x, brain.vel_y, brain.kb_z)), pos, 160.0);
            }
            outcome.explosions.push(ExplosionInfo { id, pos: center, radius: 4.0, powered: false,
                block_count: (outcome.block_updates.len() - before) as i32,
                player_knockback: impulses.players, interacts_with_blocks: true });
        }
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

/// Creeper blast with resistance-aware rays and modeled block loot. Entity
/// collision shapes, entity resistances and special block callbacks remain incomplete.
pub fn explode(
    world: &mut BlockWorld,
    center: (f64, f64, f64),
    radius: f32,
    outcome: &mut AiOutcome,
) {
    let mut random = MobAi::new(world.seed ^ world.clock.game_time as u64);
    let _ = explode_with_random(world, center, radius, None, outcome, || random.next_float());
}

/// End crystal blast through the same block and damage consumers as TNT.
pub(crate) fn explode_end_crystal(world: &mut BlockWorld, id: u32, center: (f64, f64, f64), owner: Option<u32>) -> AiOutcome {
    let mut random = MobAi::new(world.seed ^ world.clock.game_time as u64);
    let mut outcome = AiOutcome::default();
    let impulses = explode_impl(world, center, 6.0, Some(id), owner, false, true, None, &mut outcome, || random.next_float());
    for (target, pos, impulse) in impulses.mobs {
        let velocity = {
            let brain = world.mob_ai.brains.entry(target).or_insert_with(|| MobBrain::new(pos));
            brain.kb_x += impulse.0; brain.vel_y += impulse.1; brain.kb_z += impulse.2;
            (brain.kb_x, brain.vel_y, brain.kb_z)
        };
        world.broadcast_entity(crate::game_packets_data::CB_SET_ENTITY_MOTION,
            crate::damage::encode_set_entity_motion(target as i32, velocity), pos, 160.0);
    }
    outcome.removed.push(id);
    outcome.explosions.push(ExplosionInfo { id, pos: center, radius: 6.0, powered: false,
        block_count: outcome.block_updates.len() as i32, player_knockback: impulses.players, interacts_with_blocks: true });
    outcome
}

/// A block-type bad-respawn-point blast. The anchor is removed by the caller.
pub(crate) fn explode_respawn_anchor(world: &mut BlockWorld, pos: Pos, water_shielded: bool) -> AiOutcome {
    let center=(pos.0 as f64+0.5,pos.1 as f64+0.5,pos.2 as f64+0.5);
    let mut random=MobAi::new(world.seed ^ world.clock.game_time as u64);
    let mut outcome=AiOutcome::default();
    let impulses=explode_impl(world,center,5.0,None,None,false,true,Some((pos,water_shielded)),&mut outcome,|| random.next_float());
    for (target, pos, impulse) in impulses.mobs {
        let brain=world.mob_ai.brains.entry(target).or_insert_with(|| MobBrain::new(pos));
        brain.kb_x+=impulse.0; brain.vel_y+=impulse.1; brain.kb_z+=impulse.2;
        let velocity=(brain.kb_x,brain.vel_y,brain.kb_z);
        world.broadcast_entity(crate::game_packets_data::CB_SET_ENTITY_MOTION,
            crate::damage::encode_set_entity_motion(target as i32,velocity),pos,160.0);
    }
    outcome.explosions.push(ExplosionInfo { id:0,pos:center,radius:5.0,powered:false,
        block_count:outcome.block_updates.len() as i32,player_knockback:impulses.players,interacts_with_blocks:true });
    outcome
}

#[derive(Default)]
struct BlastImpulses {
    players: Vec<(u64, (f64, f64, f64))>,
    mobs: Vec<(u32, (f64, f64, f64), (f64, f64, f64))>,
}

pub(crate) fn blast_impulse(center: (f64, f64, f64), eye: (f64, f64, f64), distance: f64,
    radius: f64, exposure: f64) -> (f64, f64, f64) {
    let direction = (eye.0 - center.0, eye.1 - center.1, eye.2 - center.2);
    let length = (direction.0 * direction.0 + direction.1 * direction.1 + direction.2 * direction.2).sqrt();
    let scale = if length > 1e-9 { (1.0 - distance / radius) * exposure / length } else { 0.0 };
    (direction.0 * scale, direction.1 * scale, direction.2 * scale)
}

fn explode_with_random(
    world: &mut BlockWorld,
    center: (f64, f64, f64),
    radius: f32,
    source_id: Option<u32>,
    outcome: &mut AiOutcome,
    mut next_float: impl FnMut() -> f32,
) -> BlastImpulses {
    explode_impl(world, center, radius, source_id, source_id, false, false, None, outcome, &mut next_float)
}

fn explode_impl(
    world: &mut BlockWorld,
    center: (f64, f64, f64),
    radius: f32,
    source_id: Option<u32>,
    owner_id: Option<u32>,
    tnt: bool,
    block_explosion: bool,
    anchor_blast: Option<(Pos, bool)>,
    outcome: &mut AiOutcome,
    mut next_float: impl FnMut() -> f32,
) -> BlastImpulses {
    let r = radius * EXPLOSION_SEARCH_SCALE;
    if r <= 0.0 { return BlastImpulses::default(); }
    // Measure exposure before modifying the terrain, so a wall can shield a
    // player even when the blast subsequently destroys that wall.
    let victims: Vec<_> = world.players.iter().filter_map(|(&key, &pos)| {
        if world.player_dimension(key) != crate::storage::DimensionKey::Overworld { return None; }
        let distance = d_at(center, pos);
        (distance <= r as f64).then_some((key, pos, distance))
    }).collect();
    let source = crate::damage::DamageSource {
        position: Some(center), no_knockback: true,
        direct_entity: source_id.map(|id| id as i32),
        cause_entity: owner_id.map(|id| id as i32),
        cause_kind: if owner_id.is_some_and(|id| world.player_entity_ids.values().any(|player| *player == id)) {
            crate::damage::DamageEntityKind::Player
        } else if owner_id.is_some() { crate::damage::DamageEntityKind::NonPlayerLiving }
            else { crate::damage::DamageEntityKind::None },
        ..crate::damage::DamageSource::of_type(if anchor_blast.is_some() { "bad_respawn_point" } else if source_id.is_some() && owner_id.is_some() { "player_explosion" } else { "explosion" })
    };
    // Explosion damage removes other end crystals without detonating them again.
    let hit_crystals: Vec<_> = world.end_crystals.values().filter(|crystal|
        Some(crystal.id) != source_id && d_at(center, crystal.pos) <= r as f64)
        .map(|crystal| crystal.id).collect();
    for id in hit_crystals {
        world.end_crystals.remove(&id);
        world.end_crystals_dirty = true;
        outcome.removed.push(id);
    }
    let mut impulses = BlastImpulses::default();
    for (key, pos, distance) in victims {
        let exposure = blast_exposure(world, center, crate::block_interaction::player_aabb(pos));
        world.hurt_player(key, explosion_damage(radius, distance, exposure) as f32, &source);
        let vitals = world.player_vitals(key).unwrap_or_default();
        if vitals.game_mode != crate::vitals::GameMode::Spectator
            && !(vitals.game_mode == crate::vitals::GameMode::Creative && vitals.abilities().flying) {
            impulses.players.push((key, blast_impulse(center, (pos.0, pos.1 + 1.62, pos.2),
                distance, r as f64, exposure)));
        }
    }
    let mobs: Vec<_> = world.mobs.values().filter_map(|mob| {
        let distance = d_at(center, mob.pos());
        (Some(mob.id) != source_id && distance <= r as f64 && !world.is_mob_dying(mob.id))
            .then_some((mob.id, mob.pos(), mob.entity_type, distance))
    }).collect();
    for (id, pos, entity_type, distance) in mobs {
        let bounds = crate::block_interaction::mob_aabb(pos, entity_type);
        let exposure = blast_exposure(world, center, bounds);
        // Eye height varies by entity and pose. Until that runtime is wired,
        // use the living entity's usual 85% body-height estimate.
        let eye = (pos.0, pos.1 + (bounds.max_y - bounds.min_y) * 0.85, pos.2);
        impulses.mobs.push((id, pos, blast_impulse(center, eye, distance, r as f64, exposure)));
        if let Some(hit) = world.hurt_mob(id, explosion_damage(radius, distance, exposure) as f32, &source) {
            world.broadcast_entity(crate::game_packets_data::CB_DAMAGE_EVENT,
                crate::damage::encode_damage_event(id as i32, &source, source.position), hit.pos, 160.0);
            if hit.outcome.took_full_damage {
                world.broadcast_entity(crate::game_packets_data::CB_HURT_ANIMATION,
                    crate::damage::encode_hurt_animation(id as i32, hit.outcome.hurt_yaw), hit.pos, 160.0);
            }
            for (index, (item, count)) in hit.drops.iter().enumerate() {
                let drop_id = world.take_entity_id();
                let offset = 0.25 * (index as f64 % 4.0) - 0.375;
                let pos = (hit.pos.0 + offset, hit.pos.1 + 0.25, hit.pos.2 - offset);
                let mut dropped = crate::inventory::DroppedItem::new(drop_id, pos, *item, *count);
                dropped.extended_lifetime = hit.extended_drops.contains(item);
                world.dropped_items.insert(drop_id, dropped);
                world.pending_item_spawns.push(drop_id);
            }
        }
    }
    if !tnt && !block_explosion && matches!(world.game_rules.get("minecraft:mob_griefing"),
        Ok(Some(crate::game_rules_saved_data::RuleValue::Bool(false)))) { return impulses; }
    // ServerExplosion.calculateExplodedPositions traces the surface of a
    // 16-cube, draining power at each 0.3-block step. Compute the complete
    // set before mutating the world: one ray must not expose a later ray.
    let mut targets = std::collections::BTreeSet::new();
    for x in 0..16 { for y in 0..16 { for z in 0..16 {
        if x != 0 && x != 15 && y != 0 && y != 15 && z != 0 && z != 15 { continue; }
        let direction = ((x as f32 / 15.0 * 2.0 - 1.0) as f64,
            (y as f32 / 15.0 * 2.0 - 1.0) as f64,
            (z as f32 / 15.0 * 2.0 - 1.0) as f64);
        let length = (direction.0 * direction.0 + direction.1 * direction.1 + direction.2 * direction.2).sqrt();
        let step = (direction.0 / length * 0.30000001192092896,
            direction.1 / length * 0.30000001192092896, direction.2 / length * 0.30000001192092896);
        let mut power = radius * (0.7 + next_float() * 0.6);
        let mut point = center;
        while power > 0.0 {
            let pos = (point.0.floor() as i32, point.1.floor() as i32, point.2.floor() as i32);
            // Avoid generating chunks during an explosion. An unloaded edge
            // stops the ray until chunk management supplies that terrain.
            let Some(block) = world.block(pos) else { break };
            let fluid = world.fluid_occupancy_state(pos).is_some();
            if anchor_blast.is_some_and(|(anchor,wet)| wet && pos == anchor) {
                power -= (100.0 + 0.3) * 0.3;
            } else if block != AIR || fluid {
                let resistance = crate::block_interaction::block_registry().by_id(block as usize)
                    .map_or(0.0, |block| block.explosion_resistance)
                    .max(if fluid { 100.0 } else { 0.0 });
                power -= (resistance + 0.3) * 0.3;
            }
            if power > 0.0 && block != AIR { targets.insert(pos); }
            point = (point.0 + step.0, point.1 + step.1, point.2 + step.2);
            power -= 0.22500001;
        }
    } } }
    let fire_candidates = anchor_blast.map(|_| targets.iter().copied().collect::<Vec<_>>());
    for pos in targets {
        if world.block(pos).is_some_and(|id| crate::block_interaction::block_registry().name_of(id as usize) == Some("tnt")) {
            let fuse = 10 + (next_float() * 20.0) as i32;
            if world.prime_tnt(pos, owner_id, fuse, false) {
                outcome.block_updates.push((pos, AIR));
            } else if matches!(world.game_rules.get("minecraft:tnt_explodes"),
                Ok(Some(crate::game_rules_saved_data::RuleValue::Bool(false))))
                && world.set_block(pos, AIR) {
                outcome.block_updates.push((pos, AIR));
            }
            continue;
        }
        let decay_rule = if block_explosion { "minecraft:block_explosion_drop_decay" }
            else if tnt { "minecraft:tnt_explosion_drop_decay" } else { "minecraft:mob_explosion_drop_decay" };
        if world.destroy_block_by_explosion_with_rule(pos, radius, decay_rule).unwrap_or(false) {
            outcome.block_updates.push((pos, AIR));
        }
    }
    if let Some(candidates) = fire_candidates {
        for pos in candidates {
            let below = pos.1.checked_sub(1).map(|y| (pos.0,y,pos.2));
            if next_float() < 1.0 / 3.0 && below.and_then(|p| world.block(p)).is_some_and(crate::worldgen::is_solid) && world.place_fire(pos) {
                outcome.block_updates.push((pos, world.block(pos).unwrap_or(AIR)));
            }
        }
    }
    impulses
}

// Approximate native bounding-box sampling with block occupancy. Collision
// shapes and native explosion knockback still require a full implementation.
fn blast_exposure(world: &BlockWorld, center: (f64, f64, f64), bounds: crate::core::Aabb) -> f64 {
    blast_exposure_with(center,bounds,|pos| world.block(pos))
}

pub(crate) fn blast_exposure_with(center: (f64, f64, f64), bounds: crate::core::Aabb,
    block: impl Fn(Pos) -> Option<u32>) -> f64 {
    let mut visible = 0;
    let mut count = 0;
    for x in [0.0, 0.5, 1.0] {
        for y in [0.0, 0.25, 0.5, 0.75, 1.0] {
            for z in [0.0, 0.5, 1.0] {
                let start = (bounds.min_x + (bounds.max_x - bounds.min_x) * x,
                    bounds.min_y + (bounds.max_y - bounds.min_y) * y,
                    bounds.min_z + (bounds.max_z - bounds.min_z) * z);
                let steps = (d_at(start, center) * 10.0).ceil().max(1.0) as usize;
                let blocked = (0..steps).any(|step| {
                    let t = step as f64 / steps as f64;
                    let p = ((start.0 + (center.0 - start.0) * t).floor() as i32,
                        (start.1 + (center.1 - start.1) * t).floor() as i32,
                        (start.2 + (center.2 - start.2) * t).floor() as i32);
                    block(p).is_some_and(is_solid)
                });
                count += 1;
                if !blocked { visible += 1; }
            }
        }
    }
    visible as f64 / count as f64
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
        w.mobs.insert(id, Mob { id, entity_type: et, category: cat, x, y, z, age: 0 });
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
    fn behaviour_classification() {        assert_eq!(behaviour_of("creeper"), Behaviour::Swell);
        assert_eq!(behaviour_of("zombie"), Behaviour::Chase);
        assert_eq!(behaviour_of("cod"), Behaviour::Aquatic);
        assert_eq!(behaviour_of("cow"), Behaviour::Wander);
    }

    #[test]
    fn e120_panic_pins_and_flee_speed() {
        assert_eq!(PANIC_SPEED_MODIFIER, 2.0);
        assert_eq!(PANIC_DURATION_BASE, 60);
        assert_eq!(PANIC_DURATION_SPREAD, 50);
        assert!(panics_of("cow"));
        assert!(panics_of("villager"));
        assert!(!panics_of("zombie"));
        assert_eq!(JUMP_POWER, 0.42);
        assert_eq!(MELEE_ATTACK_INTERVAL, 20);
        assert_eq!(MELEE_REACH_SQR, 1.0);
        // Melee damage by difficulty.
        assert_eq!(melee_damage_for(crate::food::Difficulty::Peaceful), 0.0);
        assert_eq!(melee_damage_for(crate::food::Difficulty::Easy), 2.0);
        assert_eq!(melee_damage_for(crate::food::Difficulty::Normal), 3.0);
        assert_eq!(melee_damage_for(crate::food::Difficulty::Hard), 4.5);
    }

    #[test]
    fn e120_burning_cow_panics_and_flees_faster() {
        let mut w = flat_world();
        add_mob(&mut w, 3001, "cow", 8.0, 62.0, 8.0);
        let mut ai = MobAi::new(11);
        // Force the cow into fire so the PanicGoal trigger fires.
        ai.brains.insert(
            3001,
            {
                let mut b = MobBrain::new((8.0, 62.0, 8.0));
                b.fire_ticks = 30;
                b
            },
        );
        let out = ai.tick(&mut w);
        // The trigger re-arms while burning; panicking must be reported.
        assert!(out.panicking > 0, "burning cow must panic");
        assert!(ai.brains[&3001].panic_ticks >= PANIC_DURATION_BASE);
    }

    #[test]
    fn e120_zombie_melee_hits_player_and_cooldowns() {
        let mut w = flat_world();
        w.difficulty = crate::food::Difficulty::Normal;
        // Player within melee reach (1 block) of the zombie.
        w.set_player_pos(1, (8.4, 62.0, 8.0));
        add_mob(&mut w, 3002, "zombie", 8.0, 62.0, 8.0);
        let mut ai = MobAi::new(3);
        let out = ai.tick(&mut w);
        assert_eq!(out.melee_hits.len(), 1, "first tick must swing");
        assert_eq!(out.melee_hits[0], (3002, 1, 3.0));
        assert_eq!(ai.brains[&3002].attack_cooldown, MELEE_ATTACK_INTERVAL);
        // Cooldown blocks the immediate next swing.
        let out2 = ai.tick(&mut w);
        assert!(out2.melee_hits.is_empty(), "cooldown must gate the swing");
        // The player actually lost health through the E74 pipeline.
        let v = w.vitals.get(&1).unwrap();
        assert!(v.health < 20.0, "melee damage must reach vitals");
        let knockback = w.pending_damage.last()
            .and_then(|event| event.outcome.knockback)
            .expect("melee hit must emit knockback");
        assert!(knockback.0 > 0.0, "knockback must push away from the mob at x=8: {knockback:?}");
        assert!(knockback.1 > 0.0, "grounded knockback must include upward motion: {knockback:?}");
    }

    #[test]
    fn e120_zombie_does_not_swing_in_peaceful() {
        let mut w = flat_world();
        w.difficulty = crate::food::Difficulty::Peaceful;
        w.set_player_pos(1, (8.4, 62.0, 8.0));
        add_mob(&mut w, 3003, "zombie", 8.0, 62.0, 8.0);
        let mut ai = MobAi::new(4);
        let out = ai.tick(&mut w);
        assert!(out.melee_hits.is_empty(), "peaceful must disable melee");
    }

    #[test]
    fn dying_mob_skips_ai_tick_and_preserves_its_brain_until_cleanup() {
        let mut w = flat_world();
        add_mob(&mut w, 3007, "zombie", 8.0, 62.0, 8.0);
        let mut vitals = crate::vitals::Vitals::default();
        vitals.health = 0.1;
        w.mob_vitals.insert(3007, vitals);
        assert!(w.hurt_mob(3007, 10.0, &crate::damage::DamageSource::of_type("player_attack"))
            .expect("lethal hit").died);

        let mut ai = MobAi::new(47);
        let mut brain = MobBrain::new((8.0, 62.0, 8.0));
        brain.fuse = 17;
        brain.fire_ticks = 9;
        ai.brains.insert(3007, brain);
        let before = (w.mobs[&3007].x, w.mobs[&3007].y, w.mobs[&3007].z);
        let outcome = ai.tick(&mut w);
        assert!(outcome.moves.is_empty() && outcome.melee_hits.is_empty());
        assert_eq!((w.mobs[&3007].x, w.mobs[&3007].y, w.mobs[&3007].z), before);
        assert_eq!(ai.brains[&3007].ticks, 0);
        assert_eq!(ai.brains[&3007].fuse, 17);
        assert_eq!(ai.brains[&3007].fire_ticks, 9);
    }

    #[test]
    fn e120_blocked_ground_mob_jumps() {
        let mut w = flat_world();
        // A one-block wall directly in front of the walking zombie.
        let wall = (10i32, 62i32, 8i32);
        w.set_block_with_props(wall, 1, &[]);
        w.set_player_pos(1, (10.6, 62.0, 8.0));
        add_mob(&mut w, 3004, "zombie", 8.0, 62.0, 8.0);
        let mut ai = MobAi::new(5);
        let mut jumped = false;
        for _ in 0..120 {
            let out = ai.tick(&mut w);
            if out.jumps > 0 {
                jumped = true;
                break;
            }
        }
        assert!(jumped, "blocked mob must jump toward the player");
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
    fn full_damage_hit_knockback_moves_the_mob_authoritatively() {
        let mut w = flat_world();
        // A player far beyond the zombie chase range (35) but inside the monster
        // despawn range (128): no chase goal, so only knockback moves the mob.
        w.set_player_pos(1, (58.0, 62.0, 8.0));
        add_mob(&mut w, 2005, "zombie", 8.0, 62.0, 8.0);
        // Source on the +X side: the mob is knocked in -X (away from the source).
        let source = crate::damage::DamageSource {
            position: Some((12.0, 62.0, 8.0)),
            ..crate::damage::DamageSource::of_type("player_attack")
        };
        let hit = w.hurt_mob(2005, 1.0, &source).expect("a non-lethal hit");
        assert!(!hit.died);
        let kb_x = w
            .mob_ai
            .brains
            .get(&2005)
            .expect("brain created on hit")
            .kb_x;
        assert!(kb_x < 0.0, "knockback points away from the source: {kb_x}");
        assert_eq!(w.mob_ai.brains.get(&2005).unwrap().kb_z, 0.0);

        // Use the production `BlockWorld::tick_ai` path (which moves the
        // world's own `MobAi`, carrying the knockback brain, through a tick).
        let before = w.mobs.get(&2005).unwrap().x;
        w.tick_ai();
        let after = w.mobs.get(&2005).unwrap().x;
        assert!(
            after < before,
            "the AI tick integrates the knockback into the authoritative position"
        );
        let decayed = w.mob_ai.brains.get(&2005).unwrap().kb_x;
        assert!(decayed.abs() < kb_x.abs(), "the knockback velocity decays");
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
    fn creeper_blast_reaches_player_damage_pipeline_and_respects_creative() {
        let mut w = flat_world();
        w.set_player_pos(1, (11.5, 62.0, 8.0));
        w.set_player_pos(2, (11.0, 62.0, 9.0));
        w.set_player_game_mode(2, crate::vitals::GameMode::Creative);
        add_mob(&mut w, 2003, "creeper", 9.0, 62.0, 8.0);
        let mut ai = MobAi::new(3);
        let mut brain = MobBrain::new((9.0, 62.0, 8.0));
        brain.fuse = CREEPER_MAX_SWELL - 1;
        ai.brains.insert(2003, brain);
        // The creative player is close enough to trigger the fuse.
        let outcome = ai.tick(&mut w);
        assert_eq!(outcome.explosions.len(), 1);
        assert!(w.vitals[&1].health < 20.0);
        assert_eq!(w.vitals[&2].health, 20.0);
        assert!(w.pending_damage.iter().any(|event| event.victim == 1
            && event.source.type_name == "player_explosion"
            && event.source.cause_entity == Some(2003)));
    }

    #[test]
    fn world_ai_explosion_kills_nearby_mob_and_queues_its_death_and_drops_once() {
        let mut w = flat_world();
        w.register_broadcast_listener(1);
        w.apply_game_rule("mob_griefing", Some("false")).unwrap();
        add_mob(&mut w, 2003, "creeper", 9.0, 62.0, 8.0);
        add_mob(&mut w, 2004, "cow", 10.0, 62.0, 8.0);
        add_mob(&mut w, 2005, "cow", 16.0, 62.0, 8.0);
        let mut brain = MobBrain::new((9.0, 62.0, 8.0));
        brain.fuse = CREEPER_MAX_SWELL - 1;
        w.mob_ai.brains.insert(2003, brain);
        let outcome = w.tick_ai();
        assert_eq!(outcome.explosions.len(), 1);
        assert!(w.is_mob_dying(2004));
        assert!(!w.mob_vitals.contains_key(&2005), "out of range mob is not hurt");
        assert!(!w.is_mob_dying(2003), "source is excluded from its own explosion");
        assert_eq!(w.broadcast_log.iter().filter(|event|
            event.packet_id == crate::game_packets_data::CB_ENTITY_EVENT
            && event.payload == crate::death::encode_entity_event(2004, crate::death::ENTITY_EVENT_DEATH)).count(), 1);
        assert!(w.broadcast_log.iter().any(|event| event.packet_id == crate::game_packets_data::CB_DAMAGE_EVENT));
        assert!(!w.pending_item_spawns.is_empty(), "cow loot enters the normal item spawn path");
        let count = w.pending_item_spawns.len();
        w.tick_ai();
        assert_eq!(w.pending_item_spawns.len(), count, "death cannot drop twice");
    }

    #[test]
    fn live_creeper_blast_moves_surviving_mob_on_server_and_broadcasts_velocity() {
        let mut w = flat_world();
        w.register_broadcast_listener(1);
        w.apply_game_rule("mob_griefing", Some("false")).unwrap();
        add_mob(&mut w, 2003, "creeper", 9.0, 62.0, 8.0);
        add_mob(&mut w, 2004, "cow", 13.5, 62.0, 8.0);
        let mut brain = MobBrain::new((9.0, 62.0, 8.0));
        brain.fuse = CREEPER_MAX_SWELL - 1;
        w.mob_ai.brains.insert(2003, brain);
        w.tick_ai();
        assert!(!w.is_mob_dying(2004));
        assert!(w.mob_vitals[&2004].health < 10.0);
        assert!(w.mobs[&2004].x > 13.5, "world AI integrates outward impulse");
        assert!(w.mob_ai.brains[&2004].kb_x > 0.0, "impulse persists and decays on later ticks");
        assert!(w.broadcast_log.iter().any(|event| {
            let mut offset = 0;
            event.packet_id == crate::game_packets_data::CB_SET_ENTITY_MOTION
                && crate::protocol::read_varint(&event.payload, &mut offset) == 2004
        }), "the client is informed of the mob velocity");
    }

    #[test]
    fn wall_blocks_mob_blast_impulse_before_any_block_mutation() {
        let mut w = flat_world();
        w.apply_game_rule("mob_griefing", Some("false")).unwrap();
        let center = (7.0, 63.0, 8.0);
        for y in 61..=65 { for z in 6..=10 {
            w.set_block_raw((9, y, z), crate::worldgen::STONE);
        } }
        add_mob(&mut w, 2004, "cow", 11.0, 62.0, 8.0);
        let impulses = explode_with_random(&mut w, center, 3.0, None, &mut AiOutcome::default(), || 0.5);
        let impulse = impulses.mobs.iter().find(|(id, _, _)| *id == 2004).unwrap().2;
        assert_eq!(impulse, (0.0, 0.0, 0.0));
        assert_eq!(w.mob_vitals[&2004].health, 9.0);
    }

    #[test]
    fn overworld_explosion_does_not_damage_or_push_players_in_other_dimensions() {
        use crate::storage::DimensionKey::{TheEnd, TheNether};
        let mut world=flat_world();
        for (key,dimension) in [(2,TheNether),(3,TheEnd)] {
            world.set_player_pos(key,(8.0,62.0,8.0));
            world.join_vitals(key);
            world.test_set_player_dimension(key,dimension);
        }
        let impulses=explode_with_random(&mut world,(8.0,62.0,8.0),3.0,None,&mut AiOutcome::default(),|| 0.5);
        assert!(world.player_vitals(1).unwrap().health < 20.0);
        for key in [2,3] {
            assert_eq!(world.player_vitals(key).unwrap().health,20.0);
            assert!(!impulses.players.iter().any(|(victim,_)| *victim==key));
        }
    }

    #[test]
    fn creeper_blast_respects_griefing_rule_and_unbreakable_resistance() {
        let mut w = flat_world();
        let bedrock = crate::block_interaction::block_registry().id_of("bedrock").unwrap() as u32;
        let dirt = crate::block_interaction::block_registry().id_of("dirt").unwrap() as u32;
        let bedrock_pos = (9, 62, 8);
        let dirt_pos = (8, 62, 9);
        w.set_block_raw(bedrock_pos, bedrock);
        w.set_block_raw(dirt_pos, dirt);
        w.apply_game_rule("mob_griefing", Some("false")).unwrap();
        explode(&mut w, (8.0, 62.0, 8.0), 3.0, &mut AiOutcome::default());
        assert_eq!(w.block(dirt_pos), Some(dirt));
        assert!(w.vitals[&1].health < 20.0, "griefing does not suppress entity damage");
        w.apply_game_rule("mob_griefing", Some("true")).unwrap();
        explode(&mut w, (8.0, 62.0, 8.0), 3.0, &mut AiOutcome::default());
        assert_eq!(w.block(bedrock_pos), Some(bedrock));
        assert_eq!(w.block(dirt_pos), Some(AIR));
    }

    #[test]
    fn blast_exposure_uses_the_wall_before_terrain_destruction() {
        let mut w = flat_world();
        let center = (7.0, 63.0, 8.0);
        let player = (11.0, 62.0, 8.0);
        assert_eq!(blast_exposure(&w, center, crate::block_interaction::player_aabb(player)), 1.0);
        for y in 61..=65 { for z in 6..=10 {
            w.set_block_raw((9, y, z), crate::worldgen::STONE);
        } }
        assert_eq!(blast_exposure(&w, center, crate::block_interaction::player_aabb(player)), 0.0);
        w.set_player_pos(1, player);
        explode(&mut w, center, 3.0, &mut AiOutcome::default());
        assert_eq!(w.vitals[&1].health, 19.0);
    }

    #[test]
    fn blast_rays_are_stopped_by_bedrock_and_water() {
        let mut w = flat_world();
        for x in 2..=14 { for y in 58..=70 { for z in 2..=14 {
            w.set_block_raw((x, y, z), AIR);
        } } }
        let bedrock = crate::block_interaction::block_registry().id_of("bedrock").unwrap() as u32;
        let dirt = crate::block_interaction::block_registry().id_of("dirt").unwrap() as u32;
        for y in 58..=70 { for z in 2..=14 { w.set_block_raw((9, y, z), bedrock); } }
        w.set_block_raw((10, 64, 8), dirt);
        w.set_block_raw((8, 64, 9), dirt);
        explode_with_random(&mut w, (8.5, 64.5, 8.5), 3.0, None,
            &mut AiOutcome::default(), || 0.5);
        assert_eq!(w.block((10, 64, 8)), Some(dirt), "bedrock shields the far side");
        assert_eq!(w.block((8, 64, 9)), Some(AIR), "exposed dirt is destroyed");

        let water = crate::worldgen::WATER;
        for y in 58..=70 { for z in 2..=14 { w.set_block_raw((9, y, z), water); } }
        explode_with_random(&mut w, (8.5, 64.5, 8.5), 3.0, None,
            &mut AiOutcome::default(), || 0.5);
        assert_eq!(w.block((10, 64, 8)), Some(dirt), "water also absorbs ray energy");
        assert_eq!(w.block((9, 64, 8)), Some(water));
    }

    #[test]
    fn blast_drops_chest_contents_and_primes_nearby_tnt() {
        let mut w = flat_world();
        w.apply_game_rule("mob_explosion_drop_decay", Some("false")).unwrap();
        let chest = crate::block_interaction::block_registry().id_of("chest").unwrap() as u32;
        let tnt = crate::block_interaction::block_registry().id_of("tnt").unwrap() as u32;
        let dirt = crate::items::item_registry().id_of("dirt").unwrap() as u32;
        let pos = (8, 62, 8);
        w.set_block(pos, chest);
        w.set_block((9, 62, 8), tnt);
        let mut contents = crate::inventory::Stack::of(dirt, 3);
        contents.set_custom_name(crate::inventory::ItemName::from_anvil_request("Saved stack").unwrap());
        w.block_entities.containers.get_mut(&pos).unwrap().slots[0] = contents.clone();
        let mut out = AiOutcome::default();
        explode_with_random(&mut w, (8.5, 62.5, 8.5), 3.0, None, &mut out, || 0.5);
        assert_eq!(w.block(pos), Some(AIR));
        assert!(out.block_updates.contains(&(pos, AIR)));
        assert!(!w.block_entities.containers.contains_key(&pos));
        assert!(!w.get_or_generate(0, 0).block_entities.iter().any(|be| (be.x, be.y, be.z) == pos));
        assert_eq!(w.dropped_items.values().filter(|item| item.stack == contents).count(), 1);
        let chest_item = crate::items::item_registry().id_of("chest").unwrap() as u32;
        assert!(w.dropped_items.values().any(|item| item.stack.item == Some(chest_item)));
        assert_eq!(w.block((9, 62, 8)), Some(AIR));
        assert!(w.primed_tnt.values().any(|entity| (10..30).contains(&entity.fuse)));

        let mut no_block_drops = flat_world();
        no_block_drops.apply_game_rule("block_drops", Some("false")).unwrap();
        no_block_drops.set_block(pos, chest);
        no_block_drops.block_entities.containers.get_mut(&pos).unwrap().slots[0] = contents.clone();
        assert!(no_block_drops.destroy_block_by_mob_explosion(pos, 3.0).unwrap());
        assert_eq!(no_block_drops.dropped_items.len(), 1);
        assert_eq!(no_block_drops.dropped_items.values().next().unwrap().stack, contents,
            "container contents still eject when block loot is disabled");
    }

    #[test]
    fn primed_tnt_ignites_tnt_chain_even_when_mob_griefing_is_disabled() {
        let mut world = flat_world();
        world.apply_game_rule("mob_griefing", Some("false")).unwrap();
        let tnt = crate::block_interaction::block_registry().id_of("tnt").unwrap() as u32;
        let first = (8, 64, 8);
        let second = (9, 64, 8);
        world.set_block(first, tnt);
        world.set_block(second, tnt);
        assert!(world.prime_tnt(first, None, 1, false));
        let first_tick = world.tick_ai();
        assert_eq!(first_tick.explosions.len(), 1);
        assert_eq!(first_tick.explosions[0].radius, 4.0);
        assert_eq!(world.block(second), Some(AIR));
        let fuse = world.primed_tnt.values().next().expect("chain TNT").fuse;
        assert!((10..30).contains(&fuse));
        for _ in 1..fuse { assert!(world.tick_ai().explosions.is_empty()); }
        assert_eq!(world.tick_ai().explosions.len(), 1);
        assert!(world.primed_tnt.is_empty());
    }

    #[test]
    fn tnt_explodes_rule_prevents_priming_and_later_detonation() {
        let mut world = flat_world();
        let tnt = crate::block_interaction::block_registry().id_of("tnt").unwrap() as u32;
        let pos = (8, 64, 8);
        world.set_block(pos, tnt);
        world.apply_game_rule("tnt_explodes", Some("false")).unwrap();
        assert!(!world.prime_tnt(pos, None, 1, false));
        assert_eq!(world.block(pos), Some(tnt));
        world.apply_game_rule("tnt_explodes", Some("true")).unwrap();
        assert!(world.prime_tnt(pos, None, 1, false));
        world.apply_game_rule("tnt_explodes", Some("false")).unwrap();
        assert!(world.tick_ai().explosions.is_empty());
        assert!(world.primed_tnt.is_empty());
    }

    #[test]
    fn mob_explosion_drop_decay_rule_reaches_block_loot() {
        let mut w = flat_world();
        let dirt = crate::block_interaction::block_registry().id_of("dirt").unwrap() as u32;
        let pos = (8, 62, 8);
        w.apply_game_rule("mob_explosion_drop_decay", Some("false")).unwrap();
        for _ in 0..12 {
            w.set_block(pos, dirt);
            assert!(w.destroy_block_by_mob_explosion(pos, 3.0).unwrap());
        }
        assert_eq!(w.dropped_items.len(), 12);
        w.dropped_items.clear();
        w.apply_game_rule("mob_explosion_drop_decay", Some("true")).unwrap();
        for _ in 0..30 {
            w.set_block(pos, dirt);
            assert!(w.destroy_block_by_mob_explosion(pos, 3.0).unwrap());
        }
        assert!((1..30).contains(&w.dropped_items.len()), "radius decay applies per drop");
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
    fn rain_clear_fire_extinguishes_burning_mobs(){
        let mut w = flat_world();
        add_mob(&mut w, 2006, "zombie", 8.0, 62.0, 8.0);
        // `flat_world` writes block states directly, so its synthetic column
        // has no propagated sky light and the generated terrain above y=66
        // may still occlude it. Make x=8,z=8 a real open column above the
        // y=61 floor and initialize its direct sky light for feet/head checks.
        let sky_top = w.max_y();
        for y in 62..sky_top {
            assert!(w.set_block_raw((8, y, 8), crate::worldgen::AIR));
        }
        {
            let chunk = w.get_or_generate(0, 0);
            for y in 62..sky_top {
                chunk.set_sky_light(8, y, 8, 15);
            }
        }
        let mut ai = MobAi::new(41);
        ai.brains.insert(2006, MobBrain {
            fire_ticks: SUNBURN_FIRE_TICKS,
            ..MobBrain::new((8.0, 62.0, 8.0))
        });

        // Native Entity#move clears fire while standing in rain, before the
        // fire-tick damage decrement (Entity.java:1033-1035).
        w.weather.raining = true;
        w.weather.rain_level = 1.0;
        assert!(w.is_raining_at((8, 62, 8)));
        let outcome = ai.tick(&mut w);
        assert_eq!(ai.brains[&2006].fire_ticks, 0);
        assert_eq!(outcome.fire_damage, 0, "no burn damage on the extinguish tick");

        // Without rain the same burn continues and decrements normally.
        w.weather.raining = false;
        w.weather.rain_level = 0.0;
        ai.brains.get_mut(&2006).unwrap().fire_ticks = SUNBURN_FIRE_TICKS;
        ai.tick(&mut w);
        assert_eq!(ai.brains[&2006].fire_ticks, SUNBURN_FIRE_TICKS - 1);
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

#[cfg(test)]
mod breeding_tests {
    use super::*;
    use crate::entity_types::MobCategory;
    use crate::mob_spawn::Mob;
    use crate::worldgen::{AIR, STONE};

    fn flat_world() -> BlockWorld {
        let mut w = BlockWorld::new(42);
        for x in 0..=20 {
            for z in 0..=20 {
                w.set_block_raw((x, 61, z), STONE);
                for y in 62..=66 {
                    w.set_block_raw((x, y, z), AIR);
                }
            }
        }
        w.set_player_pos(1, (30.0, 62.0, 30.0));
        w
    }

    fn add(w: &mut BlockWorld, id: u32, path: &str, x: f64, z: f64) {
        let et = ENTITY_TYPES.id_of(path).unwrap() as u32;
        let cat = ENTITY_TYPES.by_id(et as usize).unwrap().category;
        w.mobs.insert(id, Mob { id, entity_type: et, category: cat, x, y: 62.0, z, age: 0 });
    }

    #[test]
    fn breeding_constants_match_vanilla_animal() {
        // Animal.java:90 (600), Animal.java:60/150 (6000), AgeableMob (‑24000).
        assert_eq!(LOVE_TICKS, 600);
        assert_eq!(BREEDING_COOLDOWN, 6000);
        assert_eq!(BABY_AGE, -24000);
        assert_eq!(BREED_RANGE_SQR, 64.0);
    }

    #[test]
    fn only_the_listed_food_starts_love() {
        assert!(is_breeding_food("cow", "wheat"));
        assert!(is_breeding_food("chicken", "wheat_seeds"));
        assert!(is_breeding_food("pig", "carrot"));
        assert!(!is_breeding_food("cow", "carrot"), "cow 不吃胡萝卜");
        assert!(!is_breeding_food("zombie", "wheat"), "僵尸没有繁殖食物");
        assert!(breeding_food("zombie").is_empty());
    }

    #[test]
    fn feeding_sets_the_love_window_then_refuses_seconds_and_reports_cooling() {
        let mut w = flat_world();
        add(&mut w, 101, "cow", 5.0, 5.0);
        assert_eq!(w.feed_mob(101, "carrot"), crate::block_interaction::FeedOutcome::NotFood);
        assert_eq!(w.feed_mob(101, "wheat"), crate::block_interaction::FeedOutcome::Loved);
        assert_eq!(w.mob_ai.brains[&101].love_ticks, LOVE_TICKS);
        // 同一窗口里再喂不重复计数。
        assert_eq!(
            w.feed_mob(101, "wheat"),
            crate::block_interaction::FeedOutcome::AlreadyInLove
        );
        assert_eq!(w.feed_mob(999, "wheat"), crate::block_interaction::FeedOutcome::NoSuchMob);
        // 冷却中。
        w.mob_ai.brains.get_mut(&101).unwrap().love_ticks = 0;
        w.mob_ai.brains.get_mut(&101).unwrap().breed_cooldown = 1;
        assert_eq!(w.feed_mob(101, "wheat"), crate::block_interaction::FeedOutcome::Cooling);
    }

    #[test]
    fn two_lovers_within_eight_blocks_produce_one_baby_then_cooldown() {
        let mut w = flat_world();
        add(&mut w, 201, "cow", 5.0, 5.0);
        add(&mut w, 202, "cow", 8.0, 5.0); // distance 3 < 8
        assert_eq!(w.feed_mob(201, "wheat"), crate::block_interaction::FeedOutcome::Loved);
        assert_eq!(w.feed_mob(202, "wheat"), crate::block_interaction::FeedOutcome::Loved);
        let outcome = w.tick_ai();
        assert_eq!(outcome.breeding, 1, "一次 tick 只应生一只");
        assert_eq!(outcome.babies.len(), 1);
        let (baby_id, et, bx, by, bz) = outcome.babies[0];
        let baby = w.mobs.get(&baby_id).expect("baby must exist");
        assert_eq!(baby.age, BABY_AGE, "幼崽以 -24000 起步");
        assert!(baby.is_baby());
        assert_eq!(baby.entity_type, et);
        // 落点是双亲中点。
        assert!((bx - 6.5).abs() < 1e-9 && (by - 62.0).abs() < 1e-9 && (bz - 5.0).abs() < 1e-9);
        // 双亲进 6000 tick 冷却、love 清零。
        for id in [201u32, 202] {
            let b = &w.mob_ai.brains[&id];
            assert_eq!(b.love_ticks, 0);
            assert_eq!(b.breed_cooldown, BREEDING_COOLDOWN);
        }
        // 冷却期内再喂：被拒。
        assert_eq!(w.feed_mob(201, "wheat"), crate::block_interaction::FeedOutcome::Cooling);
    }

    #[test]
    fn dying_animal_cannot_be_used_as_a_breeding_partner() {
        let mut w = flat_world();
        add(&mut w, 203, "cow", 5.0, 5.0);
        add(&mut w, 204, "cow", 8.0, 5.0);
        assert_eq!(w.feed_mob(203, "wheat"), crate::block_interaction::FeedOutcome::Loved);
        assert_eq!(w.feed_mob(204, "wheat"), crate::block_interaction::FeedOutcome::Loved);
        let mut vitals = crate::vitals::Vitals::default();
        vitals.health = 0.1;
        w.mob_vitals.insert(203, vitals);
        assert!(w.hurt_mob(203, 10.0, &crate::damage::DamageSource::of_type("player_attack"))
            .expect("lethal hit").died);

        let outcome = w.tick_ai();
        assert_eq!(outcome.breeding, 0);
        assert!(outcome.babies.is_empty());
        assert!(w.mobs.contains_key(&203), "dying parent remains until cleanup");
        assert!(w.is_mob_dying(203));
        assert!(w.mob_ai.brains[&204].love_ticks > 0,
            "living mate's love timer continues without producing a child");
    }

    #[test]
    fn lovers_too_far_apart_or_of_a_different_species_never_breed() {
        let mut w = flat_world();
        add(&mut w, 301, "cow", 2.0, 2.0);
        add(&mut w, 302, "cow", 12.0, 2.0); // 10 格 > 8
        add(&mut w, 303, "pig", 2.5, 2.5); // 不同种类
        for id in [301u32, 302, 303] {
            w.feed_mob(id, "wheat");
        }
        let outcome = w.tick_ai();
        assert_eq!(outcome.breeding, 0, "距离/种类不满足时不能繁殖");
        assert!(outcome.babies.is_empty());
    }

    #[test]
    fn a_baby_grows_one_tick_at_a_time_and_can_be_speed_up_by_feeding() {
        let mut w = flat_world();
        add(&mut w, 401, "cow", 5.0, 5.0);
        w.mobs.get_mut(&401).unwrap().age = -100;
        // 幼崽吃到食物 → 减掉剩余成长的 10%。
        assert_eq!(w.feed_mob(401, "wheat"), crate::block_interaction::FeedOutcome::BabyFed);
        assert_eq!(w.mobs[&401].age, -90, "-100 -> -90 (10%)");
        // 幼崽不能进入发情窗口。
        assert_eq!(w.mob_ai.brains.get(&401).map(|b| b.love_ticks), None);
        // tick 推进成长。
        let before = w.mobs[&401].age;
        w.tick_ai();
        assert_eq!(w.mobs[&401].age, before + 1);
    }
}
