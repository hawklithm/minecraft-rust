//! Player / entity movement physics (C2), ported from Pomme's `physics/`
//! (aabb.rs + collision.rs + movement.rs) with live local-player attributes.
//! The generic 26.3 movement_speed registry default is .7, but
//! Player.createAttributes overrides it to widened float(.1); physics retains
//! that Player base until CB 134 supplies current base/modifier state. Gravity,
//! jump, sneak speed and step height likewise consume player attribute values.
//!
//! Boundaries (documented, honest):
//!  - Block collision scan is **full-cube**: every non-air block produces the
//!    unit cube of its cell. Special collision shapes (slabs, fences,
//!    scaffolding, powder-snow, shulker lids, moving pistons) are NOT modeled —
//!    that's Pomme's `block_shape.rs` / `CollisionContext`, deferred to C3+.
//!  - Unloaded chunks read as air (no collision), matching world.rs.
//!  - `World.block` only consults loaded chunks; this is the documented C3
//!    boundary (no streaming / frustum / void handling).
//!  - Vanilla mixes float and double physics: input/accel is f32, position/
//!    velocity/aabb are f64, mirroring the float→double widening Pomme keeps.

use crate::world::World;

// ---- vanilla movement constants (26.3) ------------------------------------
// From rust_server/src/attributes_data.rs ATTRIBUTE_DEFAULTS (E29). The client
// re-declares these independently; the unit tests pin them equal to the
// server-side values (same physical constants, not shared code).
pub const PLAYER_MOVEMENT_SPEED: f64 = 0.10000000149011612; // Player.createAttributes overrides generic .7 with widened float(.1)
pub const SPRINT_SPEED_MODIFIER: f64 = 0.30000001192092896; // LivingEntity SPEED_MODIFIER_SPRINTING, ADD_MULTIPLIED_TOTAL
pub const SNEAKING_SPEED: f32 = 0.3;
pub const GRAVITY: f64 = 0.08; // attribute default
pub const JUMP_STRENGTH: f64 = 0.41999998688697815; // generic Player/LivingEntity attribute default
pub const STEP_HEIGHT: f32 = 0.6; // attribute default (f64, cast to f32 by maxUpStep)
pub const SAFE_FALL_DISTANCE: f64 = 3.0;
// Vanilla Player/LivingEntity travel math (Pomme movement.rs, version-agnostic):
const VERTICAL_DRAG: f32 = 0.98;
const HORIZONTAL_DRAG: f32 = 0.91;
const GROUND_ACCEL_FACTOR: f32 = 0.216_000_02;
const AIR_ACCELERATION: f32 = 0.02;
const SPRINT_AIR_ACCELERATION: f32 = 0.025_999_999;
const SPRINT_JUMP_BOOST: f64 = 0.2;
const WATER_ACCELERATION: f32 = 0.02;
const WATER_HORIZONTAL_DRAG: f32 = 0.8;
const WATER_HORIZONTAL_DRAG_SPRINT: f32 = 0.9;
const WATER_VERTICAL_DRAG: f32 = 0.8;
const LIQUID_JUMP_ACCELERATION: f32 = 0.04;
const FLUID_JUMP_THRESHOLD: f64 = 0.4;
const JUMP_DELAY_TICKS: u32 = 10;
// AABB collision slop (vanilla `1.0E-7` in Aabb.clip / voxel collide).
const EPSILON: f64 = 1.0e-7;
// Mth.equal(double,double) widened float EPSILON (vanilla float 1.0E-5f).
const MTH_EQUAL_EPSILON: f64 = 1.0e-5;
const AIR_DRAG_H: f64 = 0.91;
const GROUND_FRICTION: f32 = 0.6; // standard block movement_friction (vanilla 0.6f)
const DEG_TO_RAD: f32 = std::f32::consts::PI / 180.0;
const PLAYER_HALF_WIDTH: f64 = 0.3;

/// Native 26.3 attribute values retained from the server snapshot. `base` is
/// needed because respawn may copy base values while dropping modifiers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AttributeValue {
    pub base: f64,
    pub effective: f64,
}

/// Attribute inputs with active consumers in this physics slice. Creative
/// flight uses packet abilities rather than the generic FLYING_SPEED attribute.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerMovementAttributes {
    pub movement_speed: AttributeValue,
    pub movement_speed_without_sprint: f64,
    pub sprint_modifier: Option<f64>,
    pub gravity: AttributeValue,
    pub jump_strength: AttributeValue,
    pub sneaking_speed: AttributeValue,
    pub step_height: AttributeValue,
}

impl Default for PlayerMovementAttributes {
    fn default() -> Self {
        let speed = PLAYER_MOVEMENT_SPEED;
        let gravity = GRAVITY;
        let jump = JUMP_STRENGTH;
        let sneak = SNEAKING_SPEED as f64;
        let step = STEP_HEIGHT as f64;
        Self {
            movement_speed: AttributeValue { base: speed, effective: speed },
            movement_speed_without_sprint: speed,
            sprint_modifier: None,
            gravity: AttributeValue { base: gravity, effective: gravity },
            jump_strength: AttributeValue { base: jump, effective: jump },
            sneaking_speed: AttributeValue { base: sneak, effective: sneak },
            step_height: AttributeValue { base: step, effective: step },
        }
    }
}

impl PlayerMovementAttributes {
    /// `ClientPacketListener` assignBaseValues path: all modifier effects are
    /// discarded while each old attribute base is copied to the new player.
    pub fn restore_base_values(&mut self) {
        self.movement_speed.effective = sanitize_attribute(self.movement_speed.base, 0.0, 1024.0);
        self.movement_speed_without_sprint = sanitize_attribute(self.movement_speed.base, 0.0, 1024.0);
        self.sprint_modifier = None;
        self.gravity.effective = sanitize_attribute(self.gravity.base, -1.0, 1.0);
        self.jump_strength.effective = sanitize_attribute(self.jump_strength.base, 0.0, 32.0);
        self.sneaking_speed.effective = sanitize_attribute(self.sneaking_speed.base, 0.0, 1.0);
        self.step_height.effective = sanitize_attribute(self.step_height.base, 0.0, 10.0);
    }

    // shortcut: CB134's effective sprint modifier is split from the snapshot
    // and re-applied from local sprint input each tick. Native uses an
    // AttributeInstance modifier lifecycle (remove/add transient modifier) and
    // server overwrite timing; that prediction/overwrite model remains partial.
    pub fn movement_speed_for(&self, sprinting: bool) -> f32 {
        let mut speed = self.movement_speed_without_sprint;
        if sprinting {
            speed *= 1.0 + self.sprint_modifier.unwrap_or(SPRINT_SPEED_MODIFIER);
        }
        speed.clamp(0.0, 1024.0) as f32
    }

    fn step_height_for_collision(&self) -> f64 { self.step_height.effective as f32 as f64 }
}

fn sanitize_attribute(value: f64, min: f64, max: f64) -> f64 {
    if value.is_nan() { min } else { value.clamp(min, max) }
}

pub const STANDING_HEIGHT: f64 = 1.8;
pub const CROUCH_HEIGHT: f64 = 1.5;
// Avatar.POSES（`Avatar.java:23`，26.3）：
//   STANDING  0.6 × 1.8  eye 1.62
//   CROUCHING 0.6 × 1.5  eye 1.27
//   SWIMMING / FALL_FLYING / SPIN_ATTACK 0.6 × 0.6  eye 0.4
pub const SWIMMING_HEIGHT: f64 = 0.6;
pub const STANDING_EYE_HEIGHT: f64 = 1.62;
pub const CROUCHING_EYE_HEIGHT: f64 = 1.27;
pub const SWIMMING_EYE_HEIGHT: f64 = 0.4;
/// `Entity#updateSwimming` 的起泳条件：`lookAngleY < -0.2` 用 0.085，否则 0.06
/// （`Player#travel` L1342-1348）。
const SWIM_TILT_STRONG: f64 = 0.085;
const SWIM_TILT_WEAK: f64 = 0.06;
// Air ids / fluid ids (26.3 block registry, see ledger E46/E33).
const AIR: u32 = 0;
const WATER: u32 = 37;
const LAVA: u32 = 38;

/// f64 vector (position / velocity / aabb bounds). Vanilla Vec3 is double-backed.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Vec3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Vec3 {
    pub fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }
    #[inline]
    pub fn add(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }
    #[inline]
    pub fn mul(self, s: f64) -> Vec3 {
        Vec3::new(self.x * s, self.y * s, self.z * s)
    }
}

impl std::ops::Add for Vec3 {
    type Output = Vec3;
    fn add(self, o: Vec3) -> Vec3 {
        self.add(o)
    }
}

impl std::ops::Sub for Vec3 {
    type Output = Vec3;
    fn sub(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}

/// Axis-aligned bounding box (vanilla `AABB`, double-backed).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb {
    pub fn new(min: Vec3, max: Vec3) -> Self {
        Self { min, max }
    }
    /// Unit cube occupying the block at the given coordinates.
    pub fn block(x: i32, y: i32, z: i32) -> Self {
        Self::new(
            Vec3::new(x as f64, y as f64, z as f64),
            Vec3::new((x + 1) as f64, (y + 1) as f64, (z + 1) as f64),
        )
    }
    /// Player box from center (feet), half-width and full height.
    pub fn player(center: Vec3, height: f64) -> Self {
        Self {
            min: Vec3::new(center.x - PLAYER_HALF_WIDTH, center.y, center.z - PLAYER_HALF_WIDTH),
            max: Vec3::new(center.x + PLAYER_HALF_WIDTH, center.y + height, center.z + PLAYER_HALF_WIDTH),
        }
    }
    pub fn offset(self, o: Vec3) -> Self {
        Self { min: self.min.add(o), max: self.max.add(o) }
    }
    /// Expand along each axis by the signed delta (vanilla `AABB.expand`).
    pub fn expand(self, d: Vec3) -> Self {
        let mut min = self.min;
        let mut max = self.max;
        if d.x < 0.0 { min.x += d.x; } else { max.x += d.x; }
        if d.y < 0.0 { min.y += d.y; } else { max.y += d.y; }
        if d.z < 0.0 { min.z += d.z; } else { max.z += d.z; }
        Self { min, max }
    }
    pub fn intersects(&self, o: &Aabb) -> bool {
        self.min.x < o.max.x && self.max.x > o.min.x
            && self.min.y < o.max.y && self.max.y > o.min.y
            && self.min.z < o.max.z && self.max.z > o.min.z
    }
    /// Vanilla `Aabb.clip_axis`: clip motion along one axis against `other`.
    fn clip_axis(&self, other: &Aabb, mut delta: f64, axis: u8) -> f64 {
        if delta.abs() < EPSILON {
            return 0.0;
        }
        let c1 = next_axis(axis);
        let c2 = next_axis(c1);
        for c in [c1, c2] {
            let om = comp(other.max, c) - EPSILON;
            let on = comp(other.min, c) + EPSILON;
            let sm = comp(self.min, c);
            let sn = comp(self.max, c);
            if om <= sm || on >= sn {
                return delta;
            }
        }
        if delta > 0.0 {
            let clip = comp(self.min, axis) - comp(other.max, axis);
            if clip >= -EPSILON && clip < delta {
                delta = clip;
            }
        } else {
            let clip = comp(self.max, axis) - comp(other.min, axis);
            if clip <= EPSILON && clip > delta {
                delta = clip;
            }
        }
        delta
    }
    pub fn clip_x_collide(&self, other: &Aabb, dx: f64) -> f64 {
        self.clip_axis(other, dx, 0)
    }
    pub fn clip_y_collide(&self, other: &Aabb, dy: f64) -> f64 {
        self.clip_axis(other, dy, 1)
    }
    pub fn clip_z_collide(&self, other: &Aabb, dz: f64) -> f64 {
        self.clip_axis(other, dz, 2)
    }
}

#[inline]
fn next_axis(a: u8) -> u8 {
    (a + 1) % 3
}

fn comp(v: Vec3, axis: u8) -> f64 {
    match axis {
        0 => v.x,
        1 => v.y,
        _ => v.z,
    }
}

/// Player physics state (the local player's position / velocity / flags).
#[derive(Debug, Clone)]
pub struct PlayerPhysics {
    pub position: Vec3,
    pub velocity: Vec3,
    pub on_ground: bool,
    pub in_water: bool,
    pub under_water: bool,
    pub swimming: bool,
    pub sprinting: bool,
    pub fall_distance: f64,
    pub no_jump_delay: u32,
    pub crouching: bool,
    pub attributes: PlayerMovementAttributes,
    pub abilities: crate::client::PlayerAbilities,
    pub jump_was_held: bool,
    pub jump_trigger_time: u8,
    pub no_physics: bool,
}

impl PlayerPhysics {
    pub fn new(position: Vec3) -> Self {
        Self {
            position,
            velocity: Vec3::new(0.0, 0.0, 0.0),
            on_ground: false,
            in_water: false,
            under_water: false,
            swimming: false,
            sprinting: false,
            fall_distance: 0.0,
            no_jump_delay: 0,
            crouching: false,
            attributes: PlayerMovementAttributes::default(),
            abilities: crate::client::PlayerAbilities::default(),
            jump_was_held: false,
            jump_trigger_time: 0,
            no_physics: false,
        }
    }
    /// Pose height (`Avatar.POSES`): 0.6 swimming, 1.5 crouching, 1.8 standing.
    pub fn pose_height(&self) -> f64 {
        if self.swimming {
            SWIMMING_HEIGHT
        } else if self.crouching {
            CROUCH_HEIGHT
        } else {
            STANDING_HEIGHT
        }
    }

    /// Eye height for the current pose (`Avatar.POSES`): 0.4 / 1.27 / 1.62.
    pub fn eye_height(&self) -> f64 {
        if self.swimming {
            SWIMMING_EYE_HEIGHT
        } else if self.crouching {
            CROUCHING_EYE_HEIGHT
        } else {
            STANDING_EYE_HEIGHT
        }
    }

    /// The player's bounding box for the current pose.
    pub fn bounding_box(&self) -> Aabb {
        Aabb::player(self.position, self.pose_height())
    }
}

/// Block collision scan using native state geometry at its owning BlockPos.
/// Dynamic states deliberately retain the previous conservative unit-cube
/// behavior until their world/entity collision context is available.
pub fn block_aabbs(world: &World, region: &Aabb) -> Vec<Aabb> {
    let table = component_core::voxel::table().ok();
    let max_offset = table.map(|t| t.max_offset()).unwrap_or([1.0; 3]);
    let min_offset = table.map(|t| t.min_offset()).unwrap_or([0.0; 3]);
    // A shape can extend outside its owner cell (oak fences reach 1.5 blocks
    // high), so include source cells below/above the queried player region.
    let x0 = (region.min.x - max_offset[0] - EPSILON).floor() as i32;
    let x1 = (region.max.x - min_offset[0] + EPSILON).floor() as i32;
    let y0 = (region.min.y - max_offset[1] - EPSILON).floor() as i32;
    let y1 = (region.max.y - min_offset[1] + EPSILON).floor() as i32;
    let z0 = (region.min.z - max_offset[2] - EPSILON).floor() as i32;
    let z1 = (region.max.z - min_offset[2] + EPSILON).floor() as i32;
    let mut out = Vec::new();
    for x in x0..=x1 {
        for y in y0..=y1 {
            for z in z0..=z1 {
                if let Some(id) = world.block(x, y, z) {
                    if let Some(shape) = table.and_then(|t| t.shape_at(id, [x, y, z])) {
                        let origin = Vec3::new(x as f64, y as f64, z as f64);
                        let offset = shape.offset();
                        out.extend(shape.boxes().iter().map(|b| Aabb::new(
                            origin.add(Vec3::new(b.min[0] + offset[0], b.min[1] + offset[1], b.min[2] + offset[2])),
                            origin.add(Vec3::new(b.max[0] + offset[0], b.max[1] + offset[1], b.max[2] + offset[2])),
                        )).filter(|collider| collider.intersects(region)));
                    } else if id != AIR && id != WATER && id != LAVA {
                        // ContextRequired states (shulker boxes, moving piston,
                        // powder snow and scaffolding) use the legacy collision
                        // policy. Their stored empty-context samples are never
                        // mistaken for exact runtime results.
                        let fallback = Aabb::block(x, y, z);
                        if fallback.intersects(region) { out.push(fallback); }
                    }
                }
            }
        }
    }
    out
}

pub fn no_collision(world: &World, aabb: &Aabb) -> bool {
    block_aabbs(world, aabb).is_empty()
}

/// Vanilla `Entity.collectCandidateStepUpHeights`: colliders' Y faces within
/// reach, deduplicated, sorted.
fn step_up_heights(grounded: &Aabb, colliders: &[Aabb], max_step: f64, skip: f64) -> Vec<f64> {
    let mut c: Vec<f32> = Vec::new();
    for col in colliders {
        for coord in [col.min.y, col.max.y] {
            let rel = (coord - grounded.min.y) as f32;
            if rel < 0.0 || (rel as f64) == skip || rel > max_step as f32 {
                continue;
            }
            if !c.contains(&rel) {
                c.push(rel);
            }
        }
    }
    c.sort_by(f32::total_cmp);
    c.into_iter().map(f64::from).collect()
}

/// Vanilla `Entity.collide` along the three axes (vanilla order: Y first, then
/// X/Z by |velocity|), returning the resolved movement and on-ground flag.
fn collide_along_axes(boxes: &[Aabb], player: Aabb, vx: f64, vy: f64, vz: f64) -> (Vec3, bool) {
    let original_y = vy;
    let mut y = vy;
    for b in boxes {
        y = b.clip_y_collide(&player, y);
    }
    let mut resolved = player.offset(Vec3::new(0.0, y, 0.0));
    let x_first = vx.abs() >= vz.abs();
    let mut x = vx;
    let mut z = vz;
    if x_first {
        for b in boxes {
            x = b.clip_x_collide(&resolved, x);
        }
        resolved = resolved.offset(Vec3::new(x, 0.0, 0.0));
        for b in boxes {
            z = b.clip_z_collide(&resolved, z);
        }
    } else {
        for b in boxes {
            z = b.clip_z_collide(&resolved, z);
        }
        resolved = resolved.offset(Vec3::new(0.0, 0.0, z));
        for b in boxes {
            x = b.clip_x_collide(&resolved, x);
        }
    }
    let on_ground = original_y < 0.0 && y != original_y;
    (Vec3::new(x, y, z), on_ground)
}

/// Vanilla `Entity.collide` with step-up: after the axis collision, if
/// horizontally blocked and (on-ground after or was on-ground), try stepping up
/// onto nearby collider Y-faces within `max_step_height`.
pub fn resolve_collision(
    world: &World,
    player: Aabb,
    vel: Vec3,
    max_step_height: f64,
    was_on_ground: bool,
) -> (Vec3, bool) {
    let expanded = player.expand(vel);
    let boxes = block_aabbs(world, &expanded);
    let (movement_step, on_ground_after) = collide_along_axes(&boxes, player, vel.x, vel.y, vel.z);
    let horizontal_blocked = movement_step.x != vel.x || movement_step.z != vel.z;
    let mut resolved = movement_step;
    if max_step_height > 0.0
        && (on_ground_after || was_on_ground)
        && horizontal_blocked
    {
        let grounded = if on_ground_after {
            player.offset(Vec3::new(0.0, movement_step.y, 0.0))
        } else {
            player
        };
        let mut region = grounded.expand(Vec3::new(vel.x, max_step_height, vel.z));
        if !on_ground_after {
            region = region.expand(Vec3::new(0.0, -1.0e-5, 0.0));
        }
        let step_boxes = block_aabbs(world, &region);
        let candidates = step_up_heights(&grounded, &step_boxes, max_step_height, movement_step.y);
        let base_h2 = movement_step.x * movement_step.x + movement_step.z * movement_step.z;
        for cand in candidates {
            let (step_from, _) =
                collide_along_axes(&step_boxes, grounded, vel.x, cand, vel.z);
            let step_h2 = step_from.x * step_from.x + step_from.z * step_from.z;
            if step_h2 > base_h2 {
                let dist_to_ground = player.min.y - grounded.min.y;
                resolved = step_from - Vec3::new(0.0, dist_to_ground, 0.0);
                break;
            }
        }
    }
    let on_ground = vel.y < 0.0 && resolved.y != vel.y;
    (resolved, on_ground)
}

/// Vanilla `Entity.getFluidFallingAdjustedMovement`: water-fall velocity
/// adjustment (the `movement_y - gravity/16` with the -0.003 clamp).
fn water_falling_adjusted_y(movement_y: f64, base_gravity: f64, is_falling: bool, sprinting: bool) -> f64 {
    if base_gravity == 0.0 || sprinting {
        return movement_y;
    }
    if is_falling
        && (movement_y - 0.005).abs() >= 0.003
        && (movement_y - base_gravity / 16.0).abs() < 0.003
    {
        -0.003
    } else {
        movement_y - base_gravity / 16.0
    }
}

/// `friction_influenced_speed` (Pomme movement.rs): ground / air / sprint / fly
/// accel, given the (possibly sprinting) movement speed and the ground friction.
fn friction_influenced_speed(speed: f32, on_ground: bool, flying: bool, sprinting: bool, block_friction: f32) -> f32 {
    if on_ground {
        if block_friction as f64 > 0.6 {
            speed * (GROUND_ACCEL_FACTOR / (block_friction * block_friction * block_friction))
        } else {
            speed
        }
    } else if flying {
        0.0 // fly_speed not modeled in this boundary
    } else if sprinting {
        SPRINT_AIR_ACCELERATION
    } else {
        AIR_ACCELERATION
    }
}

/// Vanilla `Player.getBlockSpeedFactor` simplified: 1.0 (no block speed factors
/// modeled; water speed handled by tick_water). Boundary, documented.
#[allow(dead_code)]
fn block_speed_factor(_flying: bool) -> f32 {
    1.0
}

/// Vanilla `Mth.equal(double, double)`.
fn mth_equal(a: f64, b: f64) -> bool {
    (b - a).abs() < MTH_EQUAL_EPSILON
}

/// Vanilla `Entity.moveRelative`: add the input-implied horizontal accel to
/// velocity, rotated by yaw. `forward`/`strafe` are the (already damped and
/// square-remapped) input, `speed` the accel factor.
fn move_relative(p: &mut PlayerPhysics, forward: f32, strafe: f32, speed: f32, sin: f32, cos: f32) {
    let mut x = strafe as f64;
    let mut z = forward as f64;
    let l2 = x * x + z * z;
    if l2 < 1.0e-7 {
        return;
    }
    if l2 > 1.0 {
        let l = l2.sqrt();
        x /= l;
        z /= l;
    }
    let sp = speed as f64;
    x *= sp;
    z *= sp;
    let s = sin as f64;
    let c = cos as f64;
    p.velocity.x += x * c - z * s;
    p.velocity.z += z * c + x * s;
}

/// Vanilla yaw sin/cos (Mth.sin/cos widened; simplified to f64 sin/cos of the
/// radians, which matches vanilla's table for whole-degree yaws used here).
fn yaw_sin_cos(yaw_degrees: f32) -> (f32, f32) {
    let a = yaw_degrees * DEG_TO_RAD;
    (a.sin(), a.cos())
}

/// `LivingEntity.aiStep` jump: ground or shallow-fluid jump.
fn jump_from_ground(p: &mut PlayerPhysics, sin: f32, cos: f32) {
    let jump_velocity = p.attributes.jump_strength.effective as f32 as f64;
    p.velocity.y = jump_velocity.max(p.velocity.y);
    if p.sprinting {
        p.velocity.x += (-sin as f64) * SPRINT_JUMP_BOOST;
        p.velocity.z += (cos as f64) * SPRINT_JUMP_BOOST;
    }
}

/// Land travel (vanilla `travelInAir` → `move` → gravity → drag).
fn tick_land(
    p: &mut PlayerPhysics,
    world: &World,
    forward: f32,
    strafe: f32,
    sin: f32,
    cos: f32,
) {
    let on_ground_at_start = p.on_ground;
    let block_friction = if on_ground_at_start { GROUND_FRICTION } else { 1.0 };
    let speed = movement_speed(&p.attributes, p.sprinting);
    let accel = friction_influenced_speed(speed, on_ground_at_start, false, p.sprinting, block_friction);
    move_relative(p, forward, strafe, accel, sin, cos);
    // collision
    let aabb = p.bounding_box();
    let (resolved, on_ground) =
        resolve_collision(world, aabb, p.velocity, p.attributes.step_height_for_collision(), p.on_ground);
    let collided_x = !mth_equal(p.velocity.x, resolved.x);
    let collided_z = !mth_equal(p.velocity.z, resolved.z);
    p.position = p.position.add(resolved);
    p.on_ground = on_ground;
    // gravity + vertical drag (before horizontal drag)
    p.velocity.y -= p.attributes.gravity.effective;
    p.velocity.y *= VERTICAL_DRAG as f64;
    let h = if on_ground_at_start {
        (GROUND_FRICTION * HORIZONTAL_DRAG) as f64
    } else {
        AIR_DRAG_H
    };
    p.velocity.x *= h;
    p.velocity.z *= h;
    // stop collided axes (vanilla Entity.move)
    if collided_x {
        p.velocity.x = 0.0;
    }
    if collided_z {
        p.velocity.z = 0.0;
    }
    if resolved.y < p.velocity.y && p.velocity.y < 0.0 {
        p.velocity.y = 0.0;
    }
    // fall distance
    if !p.in_water && resolved.y < 0.0 {
        p.fall_distance -= resolved.y as f32 as f64;
    }
    if p.on_ground {
        p.fall_distance = 0.0;
    }
}

/// Water travel (vanilla `travelInWater` → `getFluidFallingAdjustedMovement`).
fn tick_water(
    p: &mut PlayerPhysics,
    world: &World,
    forward: f32,
    strafe: f32,
    sin: f32,
    cos: f32,
) {
    let is_falling = p.velocity.y <= 0.0;
    let old_y = p.position.y;
    let saved_vy = p.velocity.y;
    move_relative(p, forward, strafe, WATER_ACCELERATION, sin, cos);
    let aabb = p.bounding_box();
    let (resolved, on_ground) =
        resolve_collision(world, aabb, p.velocity, p.attributes.step_height_for_collision(), p.on_ground);
    let collided_x = !mth_equal(p.velocity.x, resolved.x);
    let collided_z = !mth_equal(p.velocity.z, resolved.z);
    p.position = p.position.add(resolved);
    p.on_ground = on_ground;
    let slow = if p.sprinting { WATER_HORIZONTAL_DRAG_SPRINT } else { WATER_HORIZONTAL_DRAG };
    p.velocity.x *= slow as f64;
    p.velocity.y *= WATER_VERTICAL_DRAG as f64;
    p.velocity.z *= slow as f64;
    p.velocity.y = water_falling_adjusted_y(p.velocity.y, p.attributes.gravity.effective, is_falling, p.sprinting);
    // jump out of fluid on horizontal collision
    if collided_x || collided_z {
        let y_off = p.velocity.y + p.attributes.step_height_for_collision() - p.position.y + old_y;
        let probe = aabb.offset(Vec3::new(p.velocity.x, y_off, p.velocity.z));
        if no_collision(world, &probe) {
            p.velocity.y = 0.3_f32 as f64;
        }
    }
    if collided_x {
        p.velocity.x = 0.0;
    }
    if collided_z {
        p.velocity.z = 0.0;
    }
    if resolved.y < p.velocity.y && p.velocity.y < 0.0 {
        p.velocity.y = 0.0;
    }
    // fall distance (reset in water)
    p.fall_distance = 0.0;
    let _ = saved_vy;
}

/// The movement speed input (vanilla `Player.getSpeed`) from current player attributes.
pub fn movement_speed(attributes: &PlayerMovementAttributes, sprinting: bool) -> f32 {
    attributes.movement_speed_for(sprinting)
}

/// The full per-tick player physics step (vanilla `Player.tick` +
/// `LivingEntity.aiStep` + `Entity.move`): fluid state, jump, travel, drag.
/// `jump_held` and `sneak_held` are this tick's inputs.
pub fn tick(
    p: &mut PlayerPhysics,
    world: &World,
    mut forward: f32,
    mut strafe: f32,
    yaw: f32,
    pitch: f32,
    jump_held: bool,
    sneak_held: bool,
) {
    if p.flying() {
        p.crouching = false;
        p.swimming = false;
        tick_flying(p, world, forward, strafe, yaw, jump_held, sneak_held);
        p.jump_was_held = jump_held;
        return;
    }
    // Input flags first: the pose drives water state / eye height this tick.
    p.crouching = sneak_held;
    // LocalPlayer.modifyInput scales the normalized movement vector by the
    // SNEAKING_SPEED attribute while crouching/crawling. Normalize before the
    // scale so diagonal sneak input remains slower instead of being renormalized.
    let input_length = (forward * forward + strafe * strafe).sqrt();
    if input_length > 1.0 { forward /= input_length; strafe /= input_length; }
    if p.crouching {
        forward *= p.attributes.sneaking_speed.effective as f32;
        strafe *= p.attributes.sneaking_speed.effective as f32;
    }
    p.update_water_state(world);
    if p.no_jump_delay > 0 {
        p.no_jump_delay -= 1;
    }
    // jump / swim (vanilla LivingEntity.aiStep)
    let (sin, cos) = yaw_sin_cos(yaw);
    if jump_held {
        if p.in_water && (p.fluid_height() > FLUID_JUMP_THRESHOLD || !p.on_ground) {
            p.velocity.y += LIQUID_JUMP_ACCELERATION as f64;
        } else if p.on_ground && p.no_jump_delay == 0 {
            jump_from_ground(p, sin, cos);
            p.no_jump_delay = JUMP_DELAY_TICKS;
        }
    } else {
        p.no_jump_delay = 0;
    }
    p.jump_was_held = jump_held;
    // `Player#travel` L1342-1348：游泳时把垂直速度拉向视线方向。
    if p.swimming {
        let look_y = -((pitch * DEG_TO_RAD).sin()) as f64;
        let multiplier = if look_y < -0.2 {
            SWIM_TILT_STRONG
        } else {
            SWIM_TILT_WEAK
        };
        let head_y = (p.position.y + 1.0 - 0.1).floor() as i32;
        let fluid_above = matches!(
            world.block(
                p.position.x.floor() as i32,
                head_y,
                p.position.z.floor() as i32
            ),
            Some(WATER) | Some(LAVA)
        );
        if look_y <= 0.0 || jump_held || fluid_above {
            p.velocity.y += (look_y - p.velocity.y) * multiplier;
        }
    }
    if p.in_water {
        tick_water(p, world, forward, strafe, sin, cos);
    } else {
        tick_land(p, world, forward, strafe, sin, cos);
    }
}

/// Native Player.travel flight branch: vertical key input is applied before
/// travel, then the prior vertical velocity is restored with 0.6 damping.
// shortcut: grounded flight uses the standard .6 friction constant rather than
// querying the block below the player; special block friction and the complete
// travel solver remain outside this slice.
fn tick_flying(p: &mut PlayerPhysics, world: &World, mut forward: f32, mut strafe: f32,
    yaw: f32, jump_held: bool, sneak_held: bool) {
    let input_length = (forward * forward + strafe * strafe).sqrt();
    if input_length > 1.0 { forward /= input_length; strafe /= input_length; }
    let flying_speed = p.abilities.flying_speed;
    let on_ground_at_start = p.on_ground;
    let vertical = jump_held as i8 as f32 - sneak_held as i8 as f32;
    p.velocity.y += (vertical * flying_speed * 3.0) as f64;
    let vertical_after_input = p.velocity.y;
    // Native Player.getFrictionInfluencedSpeed uses getSpeed() while grounded,
    // and Abilities.flyingSpeed while airborne. The .6 standard block friction
    // is at the <=.6 threshold, so the grounded value is the movement attribute.
    let horizontal_speed = if on_ground_at_start {
        movement_speed(&p.attributes, p.sprinting)
    } else if p.sprinting {
        flying_speed * 2.0
    } else {
        flying_speed
    };
    let (sin, cos) = yaw_sin_cos(yaw);
    move_relative(p, forward, strafe, horizontal_speed, sin, cos);
    let old_velocity = p.velocity;
    let (resolved, on_ground) = if p.no_physics {
        // Native spectator entities use Entity.noPhysics and bypass block
        // collision rather than merely receiving creative flight abilities.
        (p.velocity, false)
    } else {
        resolve_collision(
            world, p.bounding_box(), p.velocity, p.attributes.step_height_for_collision(), p.on_ground)
    };
    p.position = p.position.add(resolved);
    p.on_ground = on_ground;
    let horizontal_drag = if on_ground_at_start {
        (GROUND_FRICTION * HORIZONTAL_DRAG) as f64
    } else {
        HORIZONTAL_DRAG as f64
    };
    p.velocity.x = if !mth_equal(old_velocity.x, resolved.x) { 0.0 } else { resolved.x * horizontal_drag };
    p.velocity.z = if !mth_equal(old_velocity.z, resolved.z) { 0.0 } else { resolved.z * horizontal_drag };
    p.velocity.y = vertical_after_input * 0.6;
}

impl PlayerPhysics {
    /// `Entity#isUnderWater` = `isEyeInFluid(WATER)` (`Player#updateIsUnderwater`
    /// L307-309): the eye block, at the **pose** eye height.
    pub fn eyes_in_water(&self, world: &World) -> bool {
        let x = self.position.x.floor() as i32;
        let eye_y = (self.position.y + self.eye_height()).floor() as i32;
        let z = self.position.z.floor() as i32;
        matches!(world.block(x, eye_y, z), Some(WATER))
    }

    /// `Entity#updateFluidInteraction` + `Entity#updateSwimming`
    /// (Entity.java L1667-1673):
    ///
    /// ```text
    /// swimming = isSwimming()
    ///     ? sprinting && inWater && !passenger
    ///     : sprinting && underWater && feetBlock is water
    /// ```
    ///
    /// `in_water` here still covers lava (this client uses one travel path);
    /// the swim flag uses water only, like vanilla.
    pub fn update_water_state(&mut self, world: &World) {
        let feet_water = feet_is_water(self, world);
        self.in_water = feet_water || feet_is_lava(self, world);
        self.under_water = self.eyes_in_water(world);
        self.swimming = if self.swimming {
            self.sprinting && self.in_water
        } else {
            self.sprinting && self.under_water && feet_water
        };
    }
    /// `Entity#getFluidHeight` reduced to "the feet cell is a fluid" (boundary:
    /// no per-block fluid height, so it is 1.0 or 0.0).
    pub fn fluid_height(&self) -> f64 {
        if self.in_water { 1.0 } else { 0.0 }
    }
    pub fn flying(&self) -> bool {
        self.abilities.flying()
    }

    /// Native LocalPlayer calls the ordinary ground jump when flight is
    /// enabled while grounded, including the existing sprint impulse path.
    pub fn jump_for_flight_transition(&mut self, yaw: f32) {
        let (sin, cos) = yaw_sin_cos(yaw);
        jump_from_ground(self, sin, cos);
    }
}

/// Fluid check at the player's feet.
fn feet_is_water(p: &PlayerPhysics, world: &World) -> bool {
    let x = p.position.x.floor() as i32;
    let y = p.position.y.floor() as i32;
    let z = p.position.z.floor() as i32;
    matches!(world.block(x, y, z), Some(WATER))
}

fn feet_is_lava(p: &PlayerPhysics, world: &World) -> bool {
    let x = p.position.x.floor() as i32;
    let y = p.position.y.floor() as i32;
    let z = p.position.z.floor() as i32;
    matches!(world.block(x, y, z), Some(LAVA))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::{ChunkData, SectionData};

    fn flat_world_at(min_y: i32, floor_y: i32, block_id: u32) -> World {
        let mut world = World::new();
        let mut chunk = ChunkData {
            x: 0,
            z: 0,
            min_y,
            sections: (0..24)
                .map(|_| SectionData { blocks: vec![0u32; 4096], biomes: vec![0u32; 64] })
                .collect(),
            heightmaps: Vec::new(),
            sky_light: Vec::new(),
            block_light: Vec::new(),
            sky_y_mask: 0,
            block_y_mask: 0,
            empty_sky_y_mask: 0,
            empty_block_y_mask: 0,
        };
        for si in 0..chunk.sections.len() {
            let y0 = chunk.section_y(si);
            let section = &mut chunk.sections[si];
            for local in 0..16usize {
                if (y0 + local as i32) < floor_y {
                    for z in 0..16usize {
                        for x in 0..16usize {
                            section.blocks[((local << 4) | z) << 4 | x] = block_id;
                        }
                    }
                }
            }
        }
        world.insert_chunk(chunk);
        world
    }

    fn flat_world(floor_y: i32, block_id: u32) -> World {
        flat_world_at(-64, floor_y, block_id)
    }

    fn native_flat_world() -> World {
        let mut world = flat_world_at(-64, -64, 1);
        for (y, id) in [(-63, 2), (-62, 2), (-61, 9)] {
            for z in 0..16 {
                for x in 0..16 {
                    assert!(world.set_block(x, y, z, id));
                }
            }
        }
        world
    }

    /// E138：`Avatar.POSES`（`Avatar.java:23`）的三种玩家姿态。
    #[test]
    fn pose_eye_heights_match_avatar() {
        let mut p = PlayerPhysics::new(Vec3::new(0.0, 64.0, 0.0));
        assert!((p.eye_height() - 1.62).abs() < 1e-9);
        assert!((p.pose_height() - 1.8).abs() < 1e-9);
        p.crouching = true;
        assert!((p.eye_height() - 1.27).abs() < 1e-9, "CROUCHING eye");
        assert!((p.pose_height() - 1.5).abs() < 1e-9, "CROUCHING height");
        p.crouching = false;
        p.swimming = true;
        assert!((p.eye_height() - 0.4).abs() < 1e-9, "SWIMMING eye");
        assert!((p.pose_height() - 0.6).abs() < 1e-9, "SWIMMING height");
        // The swimming hitbox is 0.6 high, so the player fists under 1-block gaps.
        assert!((p.bounding_box().max.y - p.position.y - 0.6).abs() < 1e-9);
    }

    /// E138：`Entity#updateSwimming`（Entity.java L1667-1673）—— 起泳需要
    /// 冲刺 + 眼睛在水下 + 脚下是水；已经在游泳时只要停止冲刺就退出。
    #[test]
    fn swim_flag_requires_sprint_and_eyes_underwater() {
        let deep = water_world(64, 67);
        let mut p = PlayerPhysics::new(Vec3::new(8.0, 64.0, 8.0));
        assert!(!p.swimming, "not sprinting -> not swimming");
        p.sprinting = true;
        p.update_water_state(&deep);
        assert!(p.in_water && p.under_water);
        assert!(p.swimming, "sprint + underwater starts swimming");
        p.sprinting = false;
        p.update_water_state(&deep);
        assert!(!p.swimming, "stop sprinting -> stop swimming");

        // Feet in water but the eyes are above the surface.
        let shallow = water_world(64, 65);
        let mut s = PlayerPhysics::new(Vec3::new(8.0, 64.0, 8.0));
        s.sprinting = true;
        s.update_water_state(&shallow);
        assert!(s.in_water);
        assert!(!s.under_water, "eyes above the surface");
        assert!(!s.swimming, "underwater is required to start swimming");
    }

    /// E138：`Player#travel` L1342-1348 —— 游泳时视角向下会把垂直速度拉下去，
    /// 向上则拉上去。
    #[test]
    fn swimming_pulls_vertical_velocity_towards_the_look_direction() {
        let world = water_world(64, 67);
        let mut down = PlayerPhysics::new(Vec3::new(8.0, 64.0, 8.0));
        down.sprinting = true;
        tick(&mut down, &world, 0.0, 0.0, 0.0, 45.0, false, false);
        let mut up = PlayerPhysics::new(Vec3::new(8.0, 64.0, 8.0));
        up.sprinting = true;
        tick(&mut up, &world, 0.0, 0.0, 0.0, -45.0, false, false);
        assert!(down.swimming && up.swimming);
        assert!(
            down.velocity.y < up.velocity.y,
            "looking down must sink faster: down={} up={}",
            down.velocity.y,
            up.velocity.y
        );
    }

    /// Stone below `water_bottom`, water in `[water_bottom, water_top)`, air above.
    fn water_world(water_bottom: i32, water_top: i32) -> World {
        let mut world = World::new();
        let mut chunk = ChunkData {
            x: 0,
            z: 0,
            min_y: -64,
            sections: (0..24)
                .map(|_| SectionData { blocks: vec![0u32; 4096], biomes: vec![0u32; 64] })
                .collect(),
            heightmaps: Vec::new(),
            sky_light: Vec::new(),
            block_light: Vec::new(),
            sky_y_mask: 0,
            block_y_mask: 0,
            empty_sky_y_mask: 0,
            empty_block_y_mask: 0,
        };
        for si in 0..chunk.sections.len() {
            let y0 = chunk.section_y(si);
            let section = &mut chunk.sections[si];
            for local in 0..16usize {
                let y = y0 + local as i32;
                let id = if y < water_bottom {
                    1 // stone
                } else if y < water_top {
                    WATER
                } else {
                    AIR
                };
                if id == AIR {
                    continue;
                }
                for z in 0..16usize {
                    for x in 0..16usize {
                        section.blocks[((local << 4) | z) << 4 | x] = id;
                    }
                }
            }
        }
        world.insert_chunk(chunk);
        world
    }

    #[test]
    fn movement_constants_match_26_3() {
        // Pin the client's constants to the server's 26.3 values (E29): the
        // client re-declares them independently, these assert they agree.
        assert_eq!(PLAYER_MOVEMENT_SPEED, 0.10000000149011612);
        assert_eq!(GRAVITY, 0.08);
        assert_eq!(JUMP_STRENGTH, 0.41999998688697815);
        assert!((STEP_HEIGHT - 0.6).abs() < 1e-6);
        assert_eq!(SAFE_FALL_DISTANCE, 3.0);
    }

    #[test]
    fn movement_speed_sprint_factor() {
        // Native player base is .1 (generic registry .7); sprint is a separate
        // ADD_MULTIPLIED_TOTAL modifier, not a global travel-speed factor.
        let attributes = PlayerMovementAttributes::default();
        assert!((movement_speed(&attributes, false) - 0.1).abs() < 1e-6);
        assert!((movement_speed(&attributes, true) - 0.13).abs() < 1e-6);
    }

    #[test]
    fn movement_attributes_reach_speed_sneak_jump_and_gravity_consumers() {
        let mut attributes = PlayerMovementAttributes::default();
        attributes.movement_speed = AttributeValue { base: 0.1, effective: 0.39 };
        attributes.movement_speed_without_sprint = 0.3;
        attributes.sprint_modifier = Some(0.3);
        assert!((movement_speed(&attributes, false) - 0.3).abs() < 1e-6);
        assert!((movement_speed(&attributes, true) - 0.39).abs() < 1e-6);

        let world = World::new();
        let mut sneaking = PlayerPhysics::new(Vec3::new(0.0, 64.0, 0.0));
        sneaking.attributes = attributes;
        sneaking.attributes.sneaking_speed.effective = 0.25;
        tick(&mut sneaking, &world, 1.0, 0.0, 0.0, 0.0, false, true);
        assert!(sneaking.crouching);
        assert!((sneaking.velocity.z - 0.00455).abs() < 1e-6,
            "sneak attribute scales the normalized input before acceleration");

        let mut p = PlayerPhysics::new(Vec3::new(0.0, 64.0, 0.0));
        p.on_ground = true;
        p.attributes.jump_strength.effective = 0.7;
        p.attributes.gravity.effective = 0.05;
        tick(&mut p, &world, 0.0, 0.0, 0.0, 0.0, true, false);
        assert!((p.velocity.y - (0.7 - 0.05) * 0.98).abs() < 1e-6,
            "jump strength sets launch velocity and attribute gravity applies during travel");
    }

    #[test]
    fn aabb_clip_against_block_face() {
        let block = Aabb::block(0, 0, 0);
        // player box touching the block's +x face, moving +x: clipped to 0
        let player = Aabb::new(
            Vec3::new(-0.6, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 1.0),
        );
        assert_eq!(block.clip_x_collide(&player, 0.5), 0.0);
        // separated by a gap, moving +x: full delta
        let gap = Aabb::new(
            Vec3::new(-2.0, 0.0, 0.0),
            Vec3::new(-1.4, 1.0, 1.0),
        );
        assert!(block.clip_x_collide(&gap, 0.5) > 0.4);
    }

    #[test]
    fn walking_on_flat_ground_stays_at_floor() {
        let world = flat_world(64, 1); // stone floor at y<64, air above
        let mut p = PlayerPhysics::new(Vec3::new(8.0, 64.0, 8.0));
        p.on_ground = true;
        let mut z = 8.0;
        // A few ticks: the player must advance +z (forward at yaw=0) and stay
        // on the floor. (26.3 movement_speed=0.7 is a per-tick impulse, so the
        // player moves fast; keep it to 3 ticks so it never reaches the chunk
        // edge at z=15, where world.block returns None and reads as air.)
        for _ in 0..3 {
            tick(&mut p, &world, 1.0, 0.0, 0.0, 0.0, false, false);
            z = p.position.z;
            assert!(p.position.y >= 63.999, "sank: y={}", p.position.y);
        }
        assert!(z > 8.0, "did not advance: z={}", z);
        assert!(z < 15.0, "reached chunk edge: z={}", z);
        assert!(p.on_ground, "lost ground contact while walking");
    }

    #[test]
    fn native_flat_player_falls_and_lands_on_grass() {
        let world = native_flat_world();
        let mut p = PlayerPhysics::new(Vec3::new(8.5, -57.0, 8.5));
        for _ in 0..40 {
            tick(&mut p, &world, 0.0, 0.0, 0.0, 0.0, false, false);
        }
        assert!((p.position.y - -60.0).abs() < 1e-7, "native flat grass top is Y=-60: {}", p.position.y);
        assert!(p.on_ground, "player must collide with the Y=-61 grass block");
    }

    #[test]
    fn native_flat_collision_blocks_horizontal_movement() {
        let mut world = native_flat_world();
        // The wall must occupy the feet layer (Y=-60), not the grass layer below.
        assert!(world.set_block(9, -60, 8, 1));
        let player = Aabb::player(Vec3::new(8.5, -60.0, 8.5), STANDING_HEIGHT);
        let (resolved, _) = resolve_collision(
            &world,
            player,
            Vec3::new(1.0, 0.0, 0.0),
            STEP_HEIGHT as f64,
            true,
        );
        assert!((resolved.x - 0.2).abs() < 1e-7, "wall at X=9 stops the player: {resolved:?}");
        assert_eq!(resolved.y, 0.0);
        assert_eq!(resolved.z, 0.0);
    }

    #[test]
    fn native_flat_out_of_range_and_unloaded_y_are_safe_air() {
        let mut world = native_flat_world();
        assert!(world.set_block(8, 319, 8, 1));
        assert_eq!(world.block(8, 319, 8), Some(1));
        for y in [-65, 320] {
            assert_eq!(world.block(8, y, 8), None);
            assert!(!world.set_block(8, y, 8, 1));
            let region = Aabb::new(
                Vec3::new(8.2, y as f64, 8.2),
                Vec3::new(8.8, y as f64 + 0.6, 8.8),
            );
            assert!(block_aabbs(&world, &region).is_empty(), "Y={y} must have no colliders");
        }
        let below = Aabb::player(Vec3::new(8.5, -67.0, 8.5), STANDING_HEIGHT);
        let (movement, on_ground) = resolve_collision(
            &world,
            below,
            Vec3::new(0.0, -1.0, 0.0),
            STEP_HEIGHT as f64,
            false,
        );
        assert_eq!(movement, Vec3::new(0.0, -1.0, 0.0));
        assert!(!on_ground);
        assert!(no_collision(&World::new(), &below));
    }

    #[test]
    fn jump_rises_then_lands() {
        let world = flat_world(64, 1);
        let mut p = PlayerPhysics::new(Vec3::new(8.0, 64.0, 8.0));
        p.on_ground = true;
        let mut peak = f64::MIN;
        for t in 0..40usize {
            tick(&mut p, &world, 0.0, 0.0, 0.0, 0.0, t < 1, false);
            peak = peak.max(p.position.y);
        }
        assert!(peak > 64.0, "jump did not rise: peak={}", peak);
        // after 40 ticks, back on the floor
        assert!((p.position.y - 64.0).abs() < 0.5, "did not land: y={}", p.position.y);
        assert!(p.on_ground, "not on ground after landing");
    }

    #[test]
    fn fall_applies_gravity() {
        let world = flat_world(0, 0); // no floor (floor_y=0, everything air)
        let mut p = PlayerPhysics::new(Vec3::new(8.0, 100.0, 8.0));
        // Vanilla `Entity.move` applies the prior-tick velocity to position,
        // THEN applies gravity to the velocity for the next tick. So the
        // first tick with vy=0 does not move; gravity accumulates over ticks.
        let y0 = p.position.y;
        for _ in 0..5 {
            tick(&mut p, &world, 0.0, 0.0, 0.0, 0.0, false, false);
        }
        assert!(p.velocity.y < 0.0, "gravity did not build a fall velocity");
        assert!(p.position.y < y0, "did not fall over 5 ticks");
    }

    #[test]
    fn native_collision_shapes_drive_client_queries_across_negative_coords_and_state_changes() {
        let mut world = flat_world(-64, 0);
        assert!(world.set_block(0, 64, 0, 15_251)); // native bottom stone_slab state
        let upper_half = Aabb::new(Vec3::new(0.2, 64.6, 0.2), Vec3::new(0.8, 64.9, 0.8));
        assert!(block_aabbs(&world, &upper_half).is_empty(), "bottom slab has no collision in its upper half");
        let lower_half = Aabb::new(Vec3::new(0.2, 64.2, 0.2), Vec3::new(0.8, 64.4, 0.8));
        let slab_boxes = block_aabbs(&world, &lower_half);
        assert_eq!(slab_boxes.len(), 1);
        assert_eq!(slab_boxes[0].min.y, 64.0);
        assert_eq!(slab_boxes[0].max.y, 64.5);

        assert!(world.set_block(0, 64, 0, 1)); // stone replaces the slab state
        assert_eq!(block_aabbs(&world, &upper_half).len(), 1, "state change selects the new native shape");
        assert!(world.set_block(0, 64, 0, 89)); // water state
        assert!(block_aabbs(&world, &lower_half).is_empty(), "native fluid state has empty collision");

        assert!(world.set_block(0, 64, 0, 18_636));
        let shifted_bamboo = Aabb::new(Vec3::new(0.18, 64.2, 0.18), Vec3::new(0.22, 64.4, 0.22));
        let unshifted_center = Aabb::new(Vec3::new(0.48, 64.2, 0.48), Vec3::new(0.52, 64.4, 0.52));
        assert_eq!(block_aabbs(&world, &shifted_bamboo).len(), 1);
        assert!(block_aabbs(&world, &unshifted_center).is_empty(), "position-only bamboo is not a unit cube or centered outline");

        let mut negative = World::new();
        negative.insert_chunk(ChunkData {
            x: -1, z: -1,
            min_y: -64,
            sections: (0..24).map(|_| SectionData { blocks: vec![0; 4096], biomes: vec![0; 64] }).collect(),
            heightmaps: Vec::new(), sky_light: Vec::new(), block_light: Vec::new(),
            sky_y_mask: 0, block_y_mask: 0, empty_sky_y_mask: 0, empty_block_y_mask: 0,
        });
        assert!(negative.set_block(-1, 64, -1, 15_251));
        let above_negative_slab = Aabb::new(Vec3::new(-0.8, 64.6, -0.8), Vec3::new(-0.2, 64.9, -0.2));
        assert!(block_aabbs(&negative, &above_negative_slab).is_empty(), "negative owner cell is included in large-shape scan");
        let touching_negative_slab = Aabb::new(Vec3::new(-0.8, 64.2, -0.8), Vec3::new(-0.2, 64.4, -0.2));
        assert_eq!(block_aabbs(&negative, &touching_negative_slab).len(), 1);
    }
}
