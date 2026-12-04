//! MC30-02 — serverbound `SB_ATTACK` admission, mirroring the pinned 26.3
//! `ServerGamePacketListenerImpl#handleAttack` bytecode (javap of
//! `server-26.3.jar`, `META-INF/versions/26.3/server-26.3.jar`).
//!
//! The vanilla handler runs these checks in order and returns at the first
//! failure, **before** `Player#attack` (so no swing, no damage, no attack-
//! strength reset):
//!
//! ```text
//! 0   PacketUtils.ensureRunningOnSameThread
//! 12  if (!hasClientLoaded() || player.isSpectator()) return;
//! 38  Entity target = level.getEntityOrPart(packet.entityId());
//! 47  player.resetLastActionTime();
//! 54  if (target == null || !level.getWorldBorder().isWithinBounds(target.blockPosition())) return;
//! 73  AABB bounds = target.getBoundingBox();
//! 79  ItemStack mainHand = player.getMainHandItem();
//! 88  if (!player.isWithinAttackRange(mainHand, bounds, 3.0)) return;
//! 106 if (mainHand.has(DataComponents.PIERCING_WEAPON)) return;
//! 118 if (target is ItemEntity || target is ExperienceOrb || target == player
//!         || (target is AbstractArrow && !target.isAttackable())) {
//!         disconnect("multiplayer.disconnect.invalid_entity_attacked"); return; }
//! 190 if (!mainHand.isItemEnabled(level.enabledFeatures())) return;
//! 203 if (player.cannotAttackWithItem(mainHand, 5)) return;
//! 217 player.attack(target);
//! ```
//!
//! `isWithinAttackRange` → `getAttackRangeWith(stack).isInRange(player, aabb, 3.0)`.
//! For an empty/ordinary item the range is `AttackRange.defaultFor(player)` =
//! `(min=0, max=ENTITY_INTERACTION_RANGE, minCreative=0, maxCreative=ENTITY_INTERACTION_RANGE,
//! hitboxMargin=0, mobFactor=1)`, i.e. the eye-to-AABB distance must be within
//! `[0, ENTITY_INTERACTION_RANGE + 3.0]` for survival, or `+2.0` for creative.
//! `AttackRange#isInRange` computes `sqrt(aabb.distanceToSqr(eyePosition))`.

/// `Player#DEFAULT_ENTITY_INTERACTION_RANGE` (`Player.java:141`).
pub const DEFAULT_ENTITY_INTERACTION_RANGE: f64 = 3.0;
/// `Player#CREATIVE_ENTITY_INTERACTION_RANGE_MODIFIER_VALUE` (`Player.java:153`).
pub const CREATIVE_ENTITY_INTERACTION_RANGE_MODIFIER: f64 = 2.0;
/// The buffer `handleAttack` passes to `isWithinAttackRange` (bytecode `3.0d`).
pub const ATTACK_RANGE_BUFFER: f64 = 3.0;

/// `AttackRange` (`world/item/component/AttackRange.java`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AttackRange {
    pub min_reach: f64,
    pub max_reach: f64,
    pub min_creative_reach: f64,
    pub max_creative_reach: f64,
    pub hitbox_margin: f64,
    pub mob_factor: f64,
}

impl AttackRange {
    /// `AttackRange.defaultFor(livingEntity)`: the range an item without an
    /// `ATTACK_RANGE` component gets, derived from `ENTITY_INTERACTION_RANGE`.
    pub fn default_for(entity_interaction_range: f64) -> Self {
        AttackRange {
            min_reach: 0.0,
            max_reach: entity_interaction_range,
            min_creative_reach: 0.0,
            max_creative_reach: entity_interaction_range,
            hitbox_margin: 0.0,
            mob_factor: 1.0,
        }
    }

    /// `AttackRange#effectiveMinRange`: creative players use the creative reach.
    pub fn effective_min_range(&self, creative: bool) -> f64 {
        if creative {
            self.min_creative_reach
        } else {
            self.min_reach
        }
    }

    /// `AttackRange#effectiveMaxRange`: creative players use the creative reach.
    pub fn effective_max_range(&self, creative: bool) -> f64 {
        if creative {
            self.max_creative_reach
        } else {
            self.max_reach
        }
    }

    /// `AttackRange#isInRange(attacker, aabb, extraBuffer)`.
    ///
    /// `eye` is the attacker's eye position; `distance` is the Euclidean
    /// distance from the eye to the nearest point of `bounds` (vanilla's
    /// `AABB#distanceToSqr(Vec3)` then `sqrt`).
    pub fn is_in_range(
        &self,
        eye: (f64, f64, f64),
        bounds: &crate::core::Aabb,
        extra_buffer: f64,
        creative: bool,
    ) -> bool {
        let distance = aabb_distance_to(eye, bounds);
        let min_reach = (self.effective_min_range(creative) - self.hitbox_margin) - extra_buffer;
        let max_reach = (self.effective_max_range(creative) + self.hitbox_margin) + extra_buffer;
        distance >= min_reach && distance <= max_reach
    }
}

/// `AABB#distanceToSqr(Vec3)` followed by `Math.sqrt`, matching
/// `AttackRange#isInRange`'s `sqrt(distanceFunction.applyAsDouble(eye))`.
pub fn aabb_distance_to(point: (f64, f64, f64), bounds: &crate::core::Aabb) -> f64 {
    let (px, py, pz) = point;
    let dx = (bounds.min_x - px).max(0.0).max(px - bounds.max_x);
    let dy = (bounds.min_y - py).max(0.0).max(py - bounds.max_y);
    let dz = (bounds.min_z - pz).max(0.0).max(pz - bounds.max_z);
    (dx * dx + dy * dy + dz * dz).sqrt()
}

/// The entity class the packet targets, as far as `handleAttack`'s
/// invalid-entity check is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttackTargetClass {
    /// `ItemEntity` — always an invalid attack target (vanilla disconnects).
    ItemEntity,
    /// `ExperienceOrb` — always invalid.
    ExperienceOrb,
    /// `AbstractArrow`; `attackable` mirrors `AbstractArrow#isAttackable`.
    Arrow { attackable: bool },
    /// The attacker's own entity id — invalid.
    SelfEntity,
    /// A mob (`Mob`/`LivingEntity`) — valid.
    Mob,
    /// A minecart or other tracked entity — valid.
    Other,
    /// No entity with that id exists.
    Unknown,
}

impl AttackTargetClass {
    /// `handleAttack`'s `multiplayer.disconnect.invalid_entity_attacked` branch.
    pub fn is_invalid_entity(self) -> bool {
        match self {
            AttackTargetClass::ItemEntity
            | AttackTargetClass::ExperienceOrb
            | AttackTargetClass::SelfEntity => true,
            AttackTargetClass::Arrow { attackable } => !attackable,
            AttackTargetClass::Mob | AttackTargetClass::Other => false,
            AttackTargetClass::Unknown => false,
        }
    }
}

/// `Player#cannotAttackWithItem(stack, 5)` (`Player.java`, javap):
///
/// ```text
/// float minimumAttackCharge = stack.getOrDefault(MINIMUM_ATTACK_CHARGE, 0.0f);
/// float attackStrength = (attackStrengthTicker + 5) / getCurrentItemAttackStrengthDelay();
/// return minimumAttackCharge > 0.0f && attackStrength < minimumAttackCharge;
/// ```
pub fn cannot_attack_with_item(
    minimum_attack_charge: f32,
    attack_strength_ticker: u32,
    attack_strength_delay: f32,
    tick_offset: u32,
) -> bool {
    if attack_strength_delay <= 0.0 {
        return false;
    }
    let strength = (attack_strength_ticker + tick_offset) as f32 / attack_strength_delay;
    minimum_attack_charge > 0.0 && strength < minimum_attack_charge
}

/// `Player#attack`'s `fullStrengthAttack = attackStrengthScale > 0.9f`.
pub const FULL_STRENGTH_THRESHOLD: f32 = 0.9;

/// The player pose facts `Player#canCriticalAttack` consults.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CriticalAttackPose {
    /// `Player#fallDistance`.
    pub fall_distance: f64,
    pub on_ground: bool,
    pub on_climbable: bool,
    pub in_water: bool,
    /// `Player#isMobilityRestricted()` — `hasEffect(BLINDNESS)`.
    pub mobility_restricted: bool,
    pub is_passenger: bool,
    /// Whether the target is a `LivingEntity` (mobs are; vehicles are not).
    pub target_is_living: bool,
    pub sprinting: bool,
}

/// `Player#canCriticalAttack(Entity)` (pinned 26.3):
///
/// ```text
/// return (fallDistance <= 0.0 || onGround() || onClimbable() || isInWater()
///         || isMobilityRestricted() || isPassenger()
///         || !(entity instanceof LivingEntity) || isSprinting()) ? false : true;
/// ```
///
/// Combined with `Player#attack`'s `criticalAttack = fullStrengthAttack &&
/// canCriticalAttack(entity)`, the old Rust gate of `!on_ground` alone both
/// admitted weak (partially charged) hits and ignored the pose exclusions.
pub fn can_critical_attack(pose: &CriticalAttackPose, full_strength_attack: bool) -> bool {
    if !full_strength_attack {
        return false;
    }
    if pose.fall_distance <= 0.0
        || pose.on_ground
        || pose.on_climbable
        || pose.in_water
        || pose.mobility_restricted
        || pose.is_passenger
        || !pose.target_is_living
        || pose.sprinting
    {
        return false;
    }
    true
}

/// `Player#isSweepAttack(fullStrengthAttack, criticalAttack, knockbackAttack)`
/// with the `SWORDS` item-tag and horizontal-speed gate.
///
/// ```text
/// if (fullStrengthAttack && !criticalAttack && !knockbackAttack && onGround()) {
///     if (knownMovement.horizontalDistanceSqr() < square(getSpeed() * 2.5))
///         return getItemInHand(MAIN_HAND).is(ItemTags.SWORDS);
///     return false;
/// }
/// return false;
/// ```
pub fn is_sweep_attack(
    full_strength_attack: bool,
    critical_attack: bool,
    knockback_attack: bool,
    on_ground: bool,
    horizontal_speed_sqr: f64,
    player_speed: f64,
    main_hand_is_sword: bool,
) -> bool {
    if !(full_strength_attack && !critical_attack && !knockback_attack && on_ground) {
        return false;
    }
    let max_speed = player_speed * 2.5;
    horizontal_speed_sqr < max_speed * max_speed && main_hand_is_sword
}

/// `ServerPlayer#isWithinAttackRange(mainHand, bounds, buffer)`.
///
/// `AttackRange.defaultFor(entity)` derives its reach from
/// `ENTITY_INTERACTION_RANGE`; vanilla gives creative players a `+2.0`
/// modifier on that attribute, so the effective range is
/// `entity_interaction_range + (creative ? 2.0 : 0.0)`.
pub fn is_within_attack_range(
    eye: (f64, f64, f64),
    bounds: &crate::core::Aabb,
    buffer: f64,
    creative: bool,
    attack_range: Option<AttackRange>,
    entity_interaction_range: f64,
) -> bool {
    let effective_interaction_range = entity_interaction_range
        + if creative {
            CREATIVE_ENTITY_INTERACTION_RANGE_MODIFIER
        } else {
            0.0
        };
    let range =
        attack_range.unwrap_or_else(|| AttackRange::default_for(effective_interaction_range));
    range.is_in_range(eye, bounds, buffer, creative)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Aabb;

    fn unit_box_at(x: f64, y: f64, z: f64) -> Aabb {
        // Player/mob-sized 0.6 x 1.8 box whose feet sit at (x, y, z).
        Aabb::new(x - 0.3, y, z - 0.3, x + 0.3, y + 1.8, z + 0.3)
    }

    #[test]
    fn aabb_distance_is_zero_inside_and_euclidean_outside() {
        let b = unit_box_at(0.0, 0.0, 0.0);
        assert_eq!(aabb_distance_to((0.0, 1.0, 0.0), &b), 0.0, "inside the box");
        // 3 blocks away on +X, at mid height: distance is exactly 3.
        assert!((aabb_distance_to((3.3, 1.0, 0.0), &b) - 3.0).abs() < 1e-9);
        // Corner distance uses all three axes.
        let d = aabb_distance_to((1.3, 2.8, 0.3), &b);
        assert!((d - (1.0f64 * 1.0 + 1.0 * 1.0).sqrt()).abs() < 1e-9, "d={d}");
    }

    #[test]
    fn survival_reach_is_interaction_range_plus_the_handler_buffer() {
        let b = unit_box_at(0.0, 0.0, 0.0);
        // Eye at y=1.62 (standing player), target 6 blocks away on +X.
        // Survival: max = 3.0 + 3.0 = 6.0 → exactly at the boundary is in range.
        assert!(is_within_attack_range(
            (6.3, 1.62, 0.0),
            &b,
            ATTACK_RANGE_BUFFER,
            false,
            None,
            DEFAULT_ENTITY_INTERACTION_RANGE,
        ));
        // One millimetre further is out of range.
        assert!(!is_within_attack_range(
            (6.301, 1.62, 0.0),
            &b,
            ATTACK_RANGE_BUFFER,
            false,
            None,
            DEFAULT_ENTITY_INTERACTION_RANGE,
        ));
    }

    #[test]
    fn creative_reach_is_two_blocks_longer() {
        let b = unit_box_at(0.0, 0.0, 0.0);
        // Creative: max = (3.0 + 2.0) + 3.0 = 8.0.
        assert!(is_within_attack_range(
            (8.3, 1.62, 0.0),
            &b,
            ATTACK_RANGE_BUFFER,
            true,
            None,
            DEFAULT_ENTITY_INTERACTION_RANGE,
        ));
        assert!(!is_within_attack_range(
            (8.301, 1.62, 0.0),
            &b,
            ATTACK_RANGE_BUFFER,
            true,
            None,
            DEFAULT_ENTITY_INTERACTION_RANGE,
        ));
    }

    #[test]
    fn a_weapon_attack_range_component_overrides_the_default() {
        // A spear-like ATTACK_RANGE (min 2.0, max 4.5, creative 2.0/6.5, margin 0.125).
        let spear = AttackRange {
            min_reach: 2.0,
            max_reach: 4.5,
            min_creative_reach: 2.0,
            max_creative_reach: 6.5,
            hitbox_margin: 0.125,
            mob_factor: 0.5,
        };
        let b = unit_box_at(0.0, 0.0, 0.0);
        // Too close: distance 1.0 < min 2.0 - margin 0.125 - buffer 3.0 = -1.125?
        // The handler buffer widens the window, so this still admits; the
        // interesting boundary is the far one.
        assert!(is_within_attack_range(
            (0.0, 1.62, 0.0),
            &b,
            ATTACK_RANGE_BUFFER,
            false,
            Some(spear),
            DEFAULT_ENTITY_INTERACTION_RANGE,
        ));
        // Far boundary: max 4.5 + 0.125 + 3.0 = 7.625.
        assert!(is_within_attack_range(
            (7.925, 1.62, 0.0),
            &b,
            ATTACK_RANGE_BUFFER,
            false,
            Some(spear),
            DEFAULT_ENTITY_INTERACTION_RANGE,
        ));
        assert!(!is_within_attack_range(
            (7.926, 1.62, 0.0),
            &b,
            ATTACK_RANGE_BUFFER,
            false,
            Some(spear),
            DEFAULT_ENTITY_INTERACTION_RANGE,
        ));
    }

    #[test]
    fn invalid_entity_classes_disconnect_like_vanilla() {
        assert!(AttackTargetClass::ItemEntity.is_invalid_entity());
        assert!(AttackTargetClass::ExperienceOrb.is_invalid_entity());
        assert!(AttackTargetClass::SelfEntity.is_invalid_entity());
        assert!(AttackTargetClass::Arrow { attackable: false }.is_invalid_entity());
        assert!(!AttackTargetClass::Arrow { attackable: true }.is_invalid_entity());
        assert!(!AttackTargetClass::Mob.is_invalid_entity());
        assert!(!AttackTargetClass::Other.is_invalid_entity());
        // A missing entity is handled by the earlier null check, not this one.
        assert!(!AttackTargetClass::Unknown.is_invalid_entity());
    }

    #[test]
    fn minimum_attack_charge_gates_the_attack() {
        // A spear with MINIMUM_ATTACK_CHARGE 1.0 and a 10-tick delay: the
        // handler's +5 tick offset means a fresh ticker (0) still gives 0.5.
        assert!(cannot_attack_with_item(1.0, 0, 10.0, 5));
        // After 5 more ticks the strength reaches 1.0 and the attack is allowed.
        assert!(!cannot_attack_with_item(1.0, 5, 10.0, 5));
        // Items without the component are never gated.
        assert!(!cannot_attack_with_item(0.0, 0, 10.0, 5));
    }
}
