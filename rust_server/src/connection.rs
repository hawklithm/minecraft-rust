//! Game-port connection pipeline replicated from:
//!  - `ServerConnectionListener` (TCP_NODELAY, ReadTimeoutHandler(30),
//!    LegacyQueryHandler when enable-status, optional RateKickingConnection);
//!  - `ServerHandshakePacketListenerImpl.handleIntention` (stage routing);
//!  - `ServerStatusPacketListenerImpl` (status JSON + ping/pong, one-shot);
//!  - `ServerLoginPacketListenerImpl` (hello/key/finished/compression/ack);
//!  - `LegacyQueryHandler` (0xFE ping on the game port).
//!
//! Design notes (documented approximation, see FINDINGS_LEDGER.md):
//!  - The connection reads into an explicit pending buffer so the 0xFE probe can
//!    push bytes back for the handshake, exactly as Netty's resetReaderIndex does.
//!  - Post-encryption frames are decrypted with a single CFB8 stream cipher kept
//!    in position alignment across the whole connection (CFB8 keystream is
//!    stateful; splitting decrypt calls mid-connection would desync it).

use crate::core::Vec3;
use crate::crypt;
use crate::game_packets_data::*;

/// Configuration-phase ids (a **separate** space from the play ids; E90).
/// `ConfigurationProtocols` clientbound: 0 cookie_request, 1 custom_payload,
/// 2 disconnect, 3 finish_configuration, 4 keep_alive, 5 ping, 7 registry_data,
/// 13 update_enabled_features, 15 select_known_packs, 20 code_of_conduct.
const CONFIG_CB_FINISH_CONFIGURATION: u32 = 3;
const CONFIG_CB_DISCONNECT: u32 = 2;
const CONFIG_CB_KEEP_ALIVE: u32 = 4;
const CONFIG_SB_KEEP_ALIVE: u32 = 4;
/// `ConfigurationProtocols.SERVERBOUND` id 6 is `ServerboundResourcePackPacket`.
const CONFIG_SB_RESOURCE_PACK: u32 = 6;
use crate::protocol as p;
use crate::server::{ServerState, OUTDATED_CLIENT_THRESHOLD, PROTOCOL_VERSION, VERSION_NAME};
use crate::crypt::Cfb8;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn e153_trace(event: &str, detail: impl std::fmt::Display) {
    if std::env::var_os("MC_E153_TRACE").is_some() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        eprintln!("[e153] at_ms={} event={} {}", now, event, detail);
    }
}

fn e153_slow_duration(elapsed: std::time::Duration) -> bool {
    elapsed >= std::time::Duration::from_millis(250)
}

/// Movement classification currently has no authoritative player pose.
/// Airborne body-water samples are ambiguous between swimming and falling, so
/// skip their water-dependent accounting until a swim pose is modeled.
fn movement_kind_for_water_sample(
    sample: Option<crate::block_interaction::PlayerWaterSample>,
    on_ground: bool,
    sprinting: bool,
    is_passenger: bool,
    sleeping: bool,
    shift_key_down: bool,
) -> Option<crate::food::MovementKind> {
    // Native ServerPlayer#checkMovementStatistics returns for passengers.
    // Sleeping players also skip movement statistics. Shift is only an input
    // bit here, not a resolved pose; do not apply the standing box while
    // crouch may be active.
    if is_passenger || sleeping || shift_key_down {
        return None;
    }
    let sample = sample?;
    if sample.body_in_water && !on_ground {
        return None;
    }
    Some(if sample.eye_in_water {
        crate::food::MovementKind::UnderWater
    } else if sample.body_in_water {
        crate::food::MovementKind::InWater
    } else if !on_ground {
        crate::food::MovementKind::Airborne
    } else if sprinting {
        crate::food::MovementKind::Sprinting
    } else {
        crate::food::MovementKind::Walking
    })
}

fn movement_kind_for_player_tracker(
    tracker: crate::block_interaction::PlayerWaterTracker,
    on_ground: bool,
    sprinting: bool,
    is_passenger: bool,
    sleeping: bool,
    shift_key_down: bool,
) -> Option<crate::food::MovementKind> {
    let sample = match (tracker.pose, tracker.knowledge) {
        (crate::block_interaction::PlayerPoseKnowledge::Standing,
         crate::block_interaction::PlayerWaterKnowledge::Known(sample)) => Some(sample),
        _ => None,
    };
    movement_kind_for_water_sample(sample, on_ground, sprinting, is_passenger, sleeping, shift_key_down)
}

#[cfg(test)]
mod player_water_movement_tests {
    use super::*;

    #[test]
    fn unknown_water_sample_skips_movement_exhaustion_classification() {
        assert_eq!(movement_kind_for_water_sample(None, false, true, false, false, false), None);
        assert_eq!(movement_kind_for_water_sample(None, true, false, false, false, false), None);
    }

    #[test]
    fn only_known_grounded_water_samples_are_classified() {
        let sample = crate::block_interaction::PlayerWaterSample {
            body_in_water: true,
            eye_in_water: false,
        };
        assert_eq!(movement_kind_for_water_sample(Some(sample), false, false, false, false, false), None,
            "airborne body-water does not prove the vanilla swimming pose");
        assert_eq!(movement_kind_for_water_sample(Some(sample), true, false, false, false, false),
            Some(crate::food::MovementKind::InWater));
        assert_eq!(movement_kind_for_water_sample(Some(sample), true, false, true, false, false), None,
            "native movement statistics skip passengers");
        assert_eq!(movement_kind_for_water_sample(Some(sample), true, false, false, false, true), None,
            "held shift leaves the resolved player pose unknown");
        assert_eq!(movement_kind_for_water_sample(Some(sample), true, false, false, true, false), None,
            "native sleeping movement skips statistics");
    }

    #[test]
    fn accepted_movement_uses_the_previous_tick_tracker_snapshot() {
        let tracker = crate::block_interaction::PlayerWaterTracker {
            knowledge: crate::block_interaction::PlayerWaterKnowledge::Known(
                crate::block_interaction::PlayerWaterSample { body_in_water: true, eye_in_water: false },
            ),
            pose: crate::block_interaction::PlayerPoseKnowledge::Standing,
            sampled_game_time: Some(12),
        };
        // The movement handler passes its snapshot captured before applying p;
        // the classifier has no candidate-position parameter to re-sample.
        let kind = movement_kind_for_player_tracker(tracker, true, false, false, false, false);
        assert_eq!(kind, Some(crate::food::MovementKind::InWater));
        assert_eq!(tracker.sampled_game_time, Some(12));
        assert_eq!(movement_kind_for_player_tracker(crate::block_interaction::PlayerWaterTracker {
            knowledge: crate::block_interaction::PlayerWaterKnowledge::Unknown,
            pose: crate::block_interaction::PlayerPoseKnowledge::Standing,
            sampled_game_time: Some(13),
        }, true, false, false, false, false), None,
            "Unknown suppresses movement accounting, not accepted position application");
    }
}

fn attack_end_crystal(world: &mut crate::block_interaction::BlockWorld, player_key: u64, player_id: u32, target: u32) -> bool {
    let Some(outcome) = world.detonate_end_crystal(target, Some(player_id)) else { return false };
    world.reset_attack_ticks(player_key);
    queue_ai_outcome(world, &outcome);
    true
}

/// Packet-level `SB_ATTACK` preflight used directly by the connection handler.
/// 26.3 returns for an effective `PIERCING_WEAPON` before `Player#attack`; the
/// server keeps that stack out of ordinary damage until the complete STAB path
/// is modeled.
fn sb_attack_piercing_gate(
    world: &crate::block_interaction::BlockWorld,
    player_key: u64,
    payload: &[u8],
) -> (Option<u32>, bool) {
    let mut offset = 0;
    let target = read_checked_varint(payload, &mut offset)
        .filter(|_| offset == payload.len());
    let piercing = target.is_some()
        && world.inventories.get(&player_key).is_some_and(|inventory| {
            matches!(
                inventory.held().effective_value(component_core::component_ids::PIERCING_WEAPON),
                Some(component_core::Value::PiercingWeapon(_))
            )
        });
    (target, piercing)
}

/// The pinned `ServerGamePacketListenerImpl#handleAttack` admission chain, in
/// vanilla order. `Admitted` is the only value that reaches `Player#attack`.
///
/// Bytecode reference (`server-26.3.jar`, javap):
/// `target == null || !worldBorder.isWithinBounds(target.blockPosition())`
/// → `isWithinAttackRange(mainHand, bounds, 3.0)` → piercing return
/// → invalid entity (disconnect) → `cannotAttackWithItem(mainHand, 5)`.
fn sb_attack_admission(
    world: &crate::block_interaction::BlockWorld,
    player_key: u64,
    target: u32,
    piercing: bool,
) -> AttackAdmission {
    let Some((class, _, block_pos)) = world.attack_target_facts(player_key, target) else {
        return AttackAdmission::NoTarget;
    };
    // `WorldBorder#isWithinBounds(BlockPos)` uses the raw block X/Z
    // (`WorldBorder.java:286-288`), not the block centre.
    if !world.border_contains(f64::from(block_pos.0), f64::from(block_pos.2)) {
        return AttackAdmission::OutsideBorder;
    }
    if !world.player_within_attack_range(
        player_key,
        target,
        crate::attack_admission::ATTACK_RANGE_BUFFER,
    ) {
        return AttackAdmission::OutOfRange;
    }
    if piercing {
        return AttackAdmission::PiercingWeapon;
    }
    if class.is_invalid_entity() {
        return AttackAdmission::InvalidEntity;
    }
    if world.player_cannot_attack_with_item(player_key) {
        return AttackAdmission::MinimumCharge;
    }
    AttackAdmission::Admitted
}

/// Apply an admitted player-versus-player melee hit through the same damage
/// and death queue used by other player damage. Team rules remain unmodeled.
fn attack_other_player(
    world: &mut crate::block_interaction::BlockWorld,
    attacker: u64,
    victim: u64,
    attacker_entity: u32,
    victim_entity: u32,
    on_ground: bool,
) -> Option<crate::damage::DamageOutcome> {
    if !world.arrow_can_hit_player(Some(attacker), victim) {
        return None;
    }
    let base = world.player_attack_damage(attacker);
    let (sharp, smite, bane) = world.inventories.get(&attacker)
        .map(|inv| crate::enchantments::damage_levels_with_context(&inv.held(), &world.component_context))
        .unwrap_or((0, 0, 0));
    let bonus = crate::enchantments::damage_bonus(sharp, smite, bane, false, false);
    let strength = world.attack_strength_scale(attacker);
    let pose = world.critical_attack_pose(attacker, true, on_ground);
    let critical = crate::attack_admission::can_critical_attack(
        &pose, strength > crate::attack_admission::FULL_STRENGTH_THRESHOLD,
    );
    let amount = crate::damage::total_attack_damage(base, bonus, strength, critical);
    let position = world.players.get(&attacker).copied()?;
    let victim_pos = world.players.get(&victim).copied()?;
    world.reset_attack_ticks(attacker);
    if amount <= 0.0 { return None; }
    let source = crate::damage::DamageSource {
        position: Some(position),
        cause_entity: Some(attacker_entity as i32),
        direct_entity: Some(attacker_entity as i32),
        cause_kind: crate::damage::DamageEntityKind::Player,
        ..crate::damage::DamageSource::of_type("player_attack")
    };
    let power = melee_knockback_power(world, attacker, pose.sprinting, strength);
    let mut outcome = world.hurt_player(victim, amount, &source)?;
    if power > 0.0 {
        let yaw = world.player_rot.get(&attacker).map(|rotation| rotation.0).unwrap_or(0.0);
        let armor: Vec<_> = (36..=39).map(|slot| world.inventories.get(&victim)
            .map(|inventory| inventory.slot(slot)).unwrap_or_default()).collect();
        let resistance = f64::from(crate::armor_data::total_armor(&armor).2);
        let grounded = world.player_on_ground.get(&victim).copied().unwrap_or(true);
        let velocity = attack_knockback(outcome.knockback.unwrap_or((0.0, 0.0, 0.0)), yaw, resistance, grounded, power);
        if outcome.took_full_damage { outcome.knockback = Some(velocity); }
        else if resistance < 1.0 { world.send_to(victim, CB_SET_ENTITY_MOTION, crate::damage::encode_set_entity_motion(victim_entity as i32, velocity)); }
        world.set_player_sprinting(attacker, false);
    }
    perform_sword_sweep(world, attacker, attacker_entity, victim_entity, on_ground, pose.sprinting, critical, strength, base);
    finish_melee_hit(world, attacker, outcome.health_lost);
    publish_player_melee_hit(world, victim, victim_entity, victim_pos, &source, &outcome);
    Some(outcome)
}

fn publish_player_melee_hit(
    world: &mut crate::block_interaction::BlockWorld, victim: u64, victim_entity: u32,
    victim_pos: (f64, f64, f64), source: &crate::damage::DamageSource,
    outcome: &crate::damage::DamageOutcome,
) {
    let dimension = world.player_dimension(victim);
    // Queue combat visuals to all tracking players, while the shared death
    // queue still owns death messages and drop materialization exactly once.
    if let Some(event) = world.pending_damage.iter_mut().rev().find(|event|
        event.victim == victim && event.source == *source && !event.combat_packets_broadcast)
    {
        event.combat_packets_broadcast = true;
    }
    if outcome.took_full_damage {
        let payload = crate::damage::encode_damage_event(victim_entity as i32, source, source.position);
        world.broadcast_entity_except_in_dimension(CB_DAMAGE_EVENT, payload, victim_pos, 160.0, None, dimension);
        let payload = crate::damage::encode_hurt_animation(victim_entity as i32, outcome.hurt_yaw);
        world.broadcast_entity_except_in_dimension(CB_HURT_ANIMATION, payload, victim_pos, 160.0, None, dimension);
        let payload = crate::game_packets_extra::encode_animate(victim_entity, 1);
        world.broadcast_entity_except_in_dimension(CB_ANIMATE, payload, victim_pos, 160.0, None, dimension);
        if let Some(velocity) = outcome.knockback {
            let payload = crate::damage::encode_set_entity_motion(victim_entity as i32, velocity);
            world.broadcast_entity_except_in_dimension(CB_SET_ENTITY_MOTION, payload, victim_pos, 160.0, None, dimension);
        }
    }
    if outcome.died {
        let payload = crate::death::encode_entity_event(victim_entity as i32, crate::death::ENTITY_EVENT_DEATH);
        world.broadcast_entity_except_in_dimension(CB_ENTITY_EVENT, payload, victim_pos, 160.0, None, dimension);
    }
}

/// Common Player.attack effects after a living target accepts a hit.
fn finish_melee_hit(world: &mut crate::block_interaction::BlockWorld, attacker: u64, health_lost: f32) {
    if let Some(stack) = world.inventories.get(&attacker).map(|inventory| inventory.held()) {
        if stack.builtin_weapon_damage_per_attack().is_some() {
            world.award_item_used(attacker, &stack);
        }
    }
    wear_melee_weapon(world, attacker);
    world.award_melee_damage_dealt(attacker, health_lost);
    world.cause_exhaustion(attacker, crate::food::EXHAUSTION_ATTACK);
}

/// Apply built-in WEAPON post-hit durability and publish hand changes.
fn wear_melee_weapon(world: &mut crate::block_interaction::BlockWorld, attacker: u64) {
    let Some(before) = world.inventories.get(&attacker).map(|inventory| inventory.held()) else { return };
    let Some(amount) = before.builtin_weapon_damage_per_attack() else { return };
    let broke = world.hurt_held_tool(attacker, amount).is_some();
    let Some(after) = world.inventories.get(&attacker).map(|inventory| inventory.held()) else { return };
    if before == after { return; }
    if broke {
        if let (Some(&id), Some(&position)) = (world.player_entity_ids.get(&attacker), world.players.get(&attacker)) {
            world.broadcast_entity(CB_ENTITY_EVENT, crate::death::encode_entity_event(id as i32, 47), position, 160.0);
        }
    }
    queue_player_hands_equipment_update(world, attacker);
}

/// Apply the base piercing push after the target's ordinary damage knockback.
fn attack_knockback(velocity: (f64, f64, f64), yaw: f32, resistance: f64, on_ground: bool, power: f64) -> (f64, f64, f64) {
    let power = power * (1.0 - resistance.clamp(0.0, 1.0));
    if power <= 0.0 { return velocity; }
    let radians = f64::from(yaw).to_radians();
    (velocity.0 / 2.0 - radians.sin() * power,
     if on_ground { (velocity.1 / 2.0 + power).min(0.4) } else { velocity.1 },
     velocity.2 / 2.0 + radians.cos() * power)
}

fn piercing_knockback(velocity: (f64, f64, f64), yaw: f32, resistance: f64, on_ground: bool) -> (f64, f64, f64) {
    attack_knockback(velocity, yaw, resistance, on_ground, 0.4)
}

/// Player.attack's sweep after a successful primary hit. This consumes the
/// authoritative held stack, movement, target boxes and damage pipelines.
fn perform_sword_sweep(world: &mut crate::block_interaction::BlockWorld, attacker: u64,
    attacker_id: u32, primary_id: u32, on_ground: bool, sprinting: bool, critical: bool,
    strength: f32, base: f32) {
    let Some(stack) = world.inventories.get(&attacker).map(|inventory| inventory.held()) else { return };
    let sword = stack.item.and_then(|id| crate::items::item_registry().name_of(id as usize))
        .is_some_and(|name| matches!(name, "wooden_sword" | "stone_sword" | "copper_sword" |
            "iron_sword" | "golden_sword" | "diamond_sword" | "netherite_sword"));
    let movement = world.player_known_movement.get(&attacker).copied().unwrap_or((0.0, 0.0, 0.0));
    let speed = world.player_vitals(attacker).map_or(0.1, |v| v.movement_speed_base)
        * world.player_movement_speed_multiplier(attacker);
    let full = strength > crate::attack_admission::FULL_STRENGTH_THRESHOLD;
    if !crate::attack_admission::is_sweep_attack(full, critical, sprinting && full, on_ground,
        movement.0 * movement.0 + movement.2 * movement.2, speed, sword) { return; }
    let Some(position) = world.players.get(&attacker).copied() else { return };
    let Some((_, bounds, _)) = world.attack_target_facts(attacker, primary_id) else { return };
    let area = crate::core::Aabb::new(bounds.min_x - 1.0, bounds.min_y - 0.25, bounds.min_z - 1.0,
        bounds.max_x + 1.0, bounds.max_y + 0.25, bounds.max_z + 1.0);
    let in_range = |pos: (f64, f64, f64)|
        (pos.0 - position.0).powi(2) + (pos.1 - position.1).powi(2) + (pos.2 - position.2).powi(2) < 9.0;
    let players: Vec<_> = world.player_entity_ids.iter().filter_map(|(&key, &id)| {
        let pos = *world.players.get(&key)?;
        let same_team = world.player_names.get(&attacker).and_then(|name| world.scoreboard.team_of(name))
            .zip(world.player_names.get(&key).and_then(|name| world.scoreboard.team_of(name)))
            .is_some_and(|(a, b)| a == b);
        (key != attacker && id != primary_id && !same_team && world.arrow_can_hit_player(Some(attacker), key)
            && in_range(pos) && area.intersects(&crate::block_interaction::player_aabb(pos)))
            .then_some((key, id, pos))
    }).collect();
    let mobs: Vec<_> = world.mobs.values().filter(|mob| world.player_dimension(attacker) == crate::storage::DimensionKey::Overworld
        && mob.id != primary_id && in_range(mob.pos())
        && area.intersects(&crate::block_interaction::mob_aabb(mob.pos(), mob.entity_type)))
        .map(|mob| (mob.id, mob.entity_type)).collect();
    let level = crate::enchantments::level_with_context(&stack, "sweeping_edge", &world.component_context);
    let ratio = if level == 0 { 0.0 } else { level as f32 / (level as f32 + 1.0) };
    let sweep_damage = 1.0 + ratio * base * (0.2 + strength * strength * 0.8);
    let (sharp, smite, bane) = crate::enchantments::damage_levels_with_context(&stack, &world.component_context);
    let source = crate::damage::DamageSource { position: Some(position), cause_entity: Some(attacker_id as i32),
        direct_entity: Some(attacker_id as i32), cause_kind: crate::damage::DamageEntityKind::Player,
        ..crate::damage::DamageSource::of_type("player_attack") };
    let yaw = world.player_rot.get(&attacker).map_or(0.0, |rotation| rotation.0);
    for (key, id, pos) in players {
        let amount = (sweep_damage + crate::enchantments::damage_bonus(sharp, smite, bane, false, false)) * strength;
        if let Some(mut outcome) = world.hurt_player(key, amount, &source) {
            let armor: Vec<_> = (36..=39).map(|slot| world.inventories.get(&key)
                .map(|inventory| inventory.slot(slot)).unwrap_or_default()).collect();
            let resistance = f64::from(crate::armor_data::total_armor(&armor).2);
            let grounded = world.player_on_ground.get(&key).copied().unwrap_or(true);
            let velocity = attack_knockback(outcome.knockback.unwrap_or((0.0, 0.0, 0.0)), yaw, resistance, grounded, 0.4);
            if outcome.took_full_damage { outcome.knockback = Some(velocity); }
            else if resistance < 1.0 { world.send_to(key, CB_SET_ENTITY_MOTION, crate::damage::encode_set_entity_motion(id as i32, velocity)); }
            publish_player_melee_hit(world, key, id, pos, &source, &outcome);
        }
    }
    for (id, entity_type) in mobs {
        let path = crate::entity_types::ENTITY_TYPES.by_id(entity_type as usize).map(|kind| kind.path);
        let bonus = crate::enchantments::damage_bonus(sharp, smite, bane,
            crate::enchantments::target_is_smite_sensitive(path), crate::enchantments::target_is_arthropod(path));
        if let Some(mut hit) = world.hurt_mob(id, (sweep_damage + bonus) * strength, &source) {
            // Sweep knockback does not cancel the attacker's sprint state.
            let brain = world.mob_ai.brains.entry(id).or_insert_with(|| crate::mob_ai::MobBrain::new(hit.pos));
            let y = hit.outcome.knockback.map_or(brain.vel_y, |velocity| velocity.1);
            let velocity = attack_knockback((brain.kb_x, y, brain.kb_z), yaw, 0.0, brain.on_ground, 0.4);
            (brain.kb_x, brain.vel_y, brain.kb_z) = velocity;
            hit.outcome.knockback = Some(velocity);
            world.broadcast_entity(CB_DAMAGE_EVENT, crate::damage::encode_damage_event(id as i32, &source, source.position), hit.pos, 160.0);
            if hit.outcome.took_full_damage {
                world.broadcast_entity(CB_HURT_ANIMATION, crate::damage::encode_hurt_animation(id as i32, hit.outcome.hurt_yaw), hit.pos, 160.0);
            }
            world.broadcast_entity(CB_SET_ENTITY_MOTION, crate::damage::encode_set_entity_motion(id as i32, velocity), hit.pos, 160.0);
            for (index, (item, count)) in hit.drops.iter().enumerate() {
                let drop_id = world.take_entity_id();
                let offset = 0.25 * (index as f64 % 4.0) - 0.375;
                let pos = (hit.pos.0 + offset, hit.pos.1 + 0.25, hit.pos.2 - offset);
                let mut dropped = crate::inventory::DroppedItem::new(drop_id, pos, *item, *count);
                dropped.extended_lifetime = hit.extended_drops.contains(item);
                world.dropped_items.insert(drop_id, dropped);
                let range = entity_range(crate::block_interaction::item_entity_type_id());
                world.broadcast_entity(CB_ADD_ENTITY, crate::block_interaction::encode_item_entity_add(drop_id, pos.0, pos.1, pos.2), pos, range);
                world.broadcast_entity(CB_SET_ENTITY_DATA, crate::block_interaction::encode_item_entity_data(drop_id, *item, *count), pos, range);
            }
        }
    }
    world.play_piercing_sound(attacker, &component_core::SoundEventHolder::Direct(component_core::SoundEventData {
        location: "minecraft:entity.player.attack.sweep".into(), fixed_range_bits: None,
    }), false);
}

/// Built-in knockback enchantment adds its level before Native halves the result.
fn weapon_knockback(world: &crate::block_interaction::BlockWorld, stack: &crate::inventory::Stack) -> f64 {
    let registry = &world.component_context;
    let id = match registry.entries("minecraft:enchantment") {
        Some(_) => registry.id_by_registry("minecraft:enchantment", "minecraft:knockback"),
        None => crate::enchantments::ENCHANTMENTS.id_of("knockback").map(|id| id as u32),
    };
    match (id, stack.effective_value(component_core::component_ids::ENCHANTMENTS)) {
        (Some(id), Some(component_core::Value::Enchantments(levels))) => f64::from(levels.get(&id).copied().unwrap_or(0)) / 2.0,
        _ => 0.0,
    }
}

fn melee_knockback_power(world: &crate::block_interaction::BlockWorld, attacker: u64, sprinting: bool, strength: f32) -> f64 {
    let enchantment = world.inventories.get(&attacker)
        .map(|inventory| weapon_knockback(world, &inventory.held())).unwrap_or(0.0);
    enchantment + if sprinting && strength > crate::attack_admission::FULL_STRENGTH_THRESHOLD { 0.5 } else { 0.0 }
}

fn apply_mob_melee_knockback(world: &mut crate::block_interaction::BlockWorld, attacker: u64, id: u32,
    hit: &mut crate::block_interaction::MobHit, power: f64, attacker_gets_direct_motion: bool) {
    if power <= 0.0 { return; }
    let yaw = world.player_rot.get(&attacker).map(|rotation| rotation.0).unwrap_or(0.0);
    let brain = world.mob_ai.brains.entry(id).or_insert_with(|| crate::mob_ai::MobBrain::new(hit.pos));
    let prior_y = hit.outcome.knockback.map_or(brain.vel_y, |velocity| velocity.1);
    let velocity = attack_knockback((brain.kb_x, prior_y, brain.kb_z), yaw, 0.0, brain.on_ground, power);
    (brain.kb_x, brain.vel_y, brain.kb_z) = velocity;
    hit.outcome.knockback = Some(velocity);
    world.broadcast_entity_except(CB_SET_ENTITY_MOTION, crate::damage::encode_set_entity_motion(id as i32, velocity),
        hit.pos, 160.0, if hit.outcome.took_full_damage && attacker_gets_direct_motion { Some(attacker) } else { None });
    world.set_player_sprinting(attacker, false);
}

/// Serverbound STAB: use the held component and the world ray, never a
/// client-supplied entity id. Remaining special-entity effects are documented
/// separately from this living-entity attack path.
fn perform_stab(world: &mut crate::block_interaction::BlockWorld, attacker: u64) {
    if world.player_vitals(attacker).is_some_and(|v| v.game_mode == crate::vitals::GameMode::Spectator)
        || world.player_cannot_attack_with_item(attacker) { return; }
    let Some(stack) = world.inventories.get(&attacker).map(|inventory| inventory.held()) else { return };
    let Some(component_core::Value::PiercingWeapon(weapon)) =
        stack.effective_value(component_core::component_ids::PIERCING_WEAPON) else { return };
    let (Some(&entity_id), Some(&position)) = (world.player_entity_ids.get(&attacker), world.players.get(&attacker)) else { return };
    let targets = crate::piercing::living_targets(world, attacker);
    let base = world.player_attack_damage(attacker);
    let strength = world.attack_strength_scale(attacker);
    let using_item = world.use_item_remaining.contains_key(&attacker)
        && world.use_item_snapshot.get(&attacker).is_some_and(|snapshot| snapshot.hand == 0);
    let held_name = stack.item.and_then(|id| crate::items::item_registry().name_of(id as usize));
    let damage_type = if held_name.is_some_and(|name| name.ends_with("_spear")) { "spear" } else { "player_attack" };
    let source = crate::damage::DamageSource {
        position: Some(position), cause_entity: Some(entity_id as i32),
        direct_entity: Some(entity_id as i32), cause_kind: crate::damage::DamageEntityKind::Player,
        ..crate::damage::DamageSource::of_type(damage_type)
    };
    let mut hit_something = false;
    let yaw = world.player_rot.get(&attacker).map(|rotation| rotation.0).unwrap_or(0.0);
    for target in targets {
        // Native reports a hit when knockback is requested even if damage is rejected.
        hit_something |= weapon.deals_knockback;
        let (sharp, smite, bane) = world.inventories.get(&attacker)
            .map(|inventory| crate::enchantments::damage_levels_with_context(&inventory.held(), &world.component_context)).unwrap_or((0, 0, 0));
        let target_path = match target {
            crate::piercing::Target::Mob(id) => world.mobs.get(&id)
                .and_then(|mob| crate::entity_types::ENTITY_TYPES.by_id(mob.entity_type as usize))
                .map(|entity| entity.path),
            crate::piercing::Target::Player(_) => None,
        };
        let bonus = crate::enchantments::damage_bonus(sharp, smite, bane,
            crate::enchantments::target_is_smite_sensitive(target_path),
            crate::enchantments::target_is_arthropod(target_path));
        let amount = if using_item { base + bonus } else { crate::damage::total_attack_damage(base, bonus, strength, false) };
        let enchantment_knockback = world.inventories.get(&attacker)
            .map(|inventory| weapon_knockback(world, &inventory.held())).unwrap_or(0.0);
        match target {
            crate::piercing::Target::Player(key) => {
                let Some(&id) = world.player_entity_ids.get(&key) else { continue };
                let Some(&pos) = world.players.get(&key) else { continue };
                let mut outcome = world.hurt_player(key, amount, &source);
                if weapon.deals_knockback {
                    let armor: Vec<_> = (36..=39).map(|slot| world.inventories.get(&key)
                        .map(|inventory| inventory.slot(slot)).unwrap_or_default()).collect();
                    let resistance = f64::from(crate::armor_data::total_armor(&armor).2);
                    let on_ground = world.player_on_ground.get(&key).copied().unwrap_or(true);
                    let velocity = piercing_knockback(outcome.as_ref().and_then(|hit| hit.knockback)
                        .unwrap_or((0.0, 0.0, 0.0)), yaw, resistance, on_ground);
                    let velocity = attack_knockback(velocity, yaw, resistance, on_ground, enchantment_knockback);
                    if let Some(hit) = outcome.as_mut() {
                        if hit.took_full_damage { hit.knockback = Some(velocity); }
                        else if resistance < 1.0 { world.send_to(key, CB_SET_ENTITY_MOTION, crate::damage::encode_set_entity_motion(id as i32, velocity)); }
                    } else if resistance < 1.0 {
                        world.send_to(key, CB_SET_ENTITY_MOTION, crate::damage::encode_set_entity_motion(id as i32, velocity));
                    }
                    world.set_player_sprinting(attacker, false);
                }
                if let Some(outcome) = outcome {
                    hit_something = true;
                    finish_melee_hit(world, attacker, outcome.health_lost);
                    publish_player_melee_hit(world, key, id, pos, &source, &outcome);
                }
            }
            crate::piercing::Target::Mob(id) => {
                let mut hit = world.hurt_mob(id, amount, &source);
                if weapon.deals_knockback {
                    if let Some(pos) = world.mobs.get(&id).map(|mob| mob.pos()) {
                        let brain = world.mob_ai.brains.entry(id)
                            .or_insert_with(|| crate::mob_ai::MobBrain::new(pos));
                        let prior_y = hit.as_ref().filter(|result| result.outcome.took_full_damage)
                            .and_then(|result| result.outcome.knockback).map_or(brain.vel_y, |velocity| velocity.1);
                        let velocity = piercing_knockback((brain.kb_x, prior_y, brain.kb_z), yaw, 0.0, brain.on_ground);
                        let velocity = attack_knockback(velocity, yaw, 0.0, brain.on_ground, enchantment_knockback);
                        (brain.kb_x, brain.vel_y, brain.kb_z) = velocity;
                        if let Some(result) = hit.as_mut() { result.outcome.knockback = Some(velocity); }
                        if hit.as_ref().is_none_or(|result| !result.outcome.took_full_damage) {
                            world.broadcast_entity(CB_SET_ENTITY_MOTION, crate::damage::encode_set_entity_motion(id as i32, velocity), pos, 160.0);
                        }
                        world.set_player_sprinting(attacker, false);
                    }
                }
                if let Some(hit) = hit {
                    hit_something = true;
                    finish_melee_hit(world, attacker, hit.outcome.health_lost);
                    world.broadcast_entity(CB_DAMAGE_EVENT, crate::damage::encode_damage_event(id as i32, &source, source.position), hit.pos, 160.0);
                    if hit.outcome.took_full_damage {
                        world.broadcast_entity(CB_HURT_ANIMATION, crate::damage::encode_hurt_animation(id as i32, hit.outcome.hurt_yaw), hit.pos, 160.0);
                        if let Some(velocity) = hit.outcome.knockback {
                            world.broadcast_entity(CB_SET_ENTITY_MOTION, crate::damage::encode_set_entity_motion(id as i32, velocity), hit.pos, 160.0);
                        }
                    }
                    for (index, (item, count)) in hit.drops.iter().enumerate() {
                        let drop_id = world.take_entity_id();
                        let offset = 0.25 * (index as f64 % 4.0) - 0.375;
                        let pos = (hit.pos.0 + offset, hit.pos.1 + 0.25, hit.pos.2 - offset);
                        let mut dropped = crate::inventory::DroppedItem::new(drop_id, pos, *item, *count);
                        dropped.extended_lifetime = hit.extended_drops.contains(item);
                        world.dropped_items.insert(drop_id, dropped);
                        let range = entity_range(crate::block_interaction::item_entity_type_id());
                        world.broadcast_entity(CB_ADD_ENTITY, crate::block_interaction::encode_item_entity_add(drop_id, pos.0, pos.1, pos.2), pos, range);
                        world.broadcast_entity(CB_SET_ENTITY_DATA, crate::block_interaction::encode_item_entity_data(drop_id, *item, *count), pos, range);
                    }
                }
            }
        }
    }
    world.reset_attack_ticks(attacker);
    if hit_something {
        if let Some(sound) = &weapon.hit_sound { world.play_piercing_sound(attacker, sound, false); }
    }
    if let Some(sound) = &weapon.sound { world.play_piercing_sound(attacker, sound, true); }
    world.broadcast_entity(CB_ANIMATE, crate::block_interaction::encode_animate(entity_id, 0), position, 160.0);
}

/// The outcome of the pinned `ServerGamePacketListenerImpl#handleAttack`
/// admission chain. `Admitted` is the only value that reaches `Player#attack`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AttackAdmission {
    /// `target == null`: silent return.
    NoTarget,
    /// `!worldBorder.isWithinBounds(target.blockPosition())`: silent return.
    OutsideBorder,
    /// `isWithinAttackRange(mainHand, bounds, 3.0)` failed: silent return.
    OutOfRange,
    /// Piercing weapons use the separate STAB action, not this packet.
    PiercingWeapon,
    /// `cannotAttackWithItem(mainHand, 5)`: silent return.
    MinimumCharge,
    /// ItemEntity / ExperienceOrb / self / non-attackable arrow: disconnect.
    InvalidEntity,
    /// Every check passed; run `Player#attack`.
    Admitted,
}

#[cfg(test)]
mod e153_timing_diagnostic_tests {
    #[test]
    fn slow_loop_diagnostic_uses_a_quarter_second_threshold() {
        assert!(!super::e153_slow_duration(std::time::Duration::from_millis(249)));
        assert!(super::e153_slow_duration(std::time::Duration::from_millis(250)));
    }
}

#[cfg(test)]
mod player_dimension_configuration_preflight_tests {
    use super::*;

    #[test]
    fn configuration_admits_only_supported_overworld_player_dimension() {
        assert!(player_dimension_configuration_preflight(crate::storage::DimensionKey::Overworld).is_ok());
        let error = player_dimension_configuration_preflight(crate::storage::DimensionKey::TheNether).unwrap_err();
        assert!(error.contains("minecraft:the_nether"));
        let end_error = player_dimension_configuration_preflight(crate::storage::DimensionKey::TheEnd).unwrap_err();
        assert!(end_error.contains("minecraft:the_end"));
    }

    #[test]
    fn nether_configuration_preflight_preserves_real_uuid_files() {
        let dir = std::env::temp_dir().join(format!(
            "re_minecraft_nether_config_gate_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        let uuid = [0xD4; 16];
        let mut stored = crate::storage::StoredPlayer::default();
        stored.dimension = crate::storage::DimensionKey::TheNether;
        {
            let mut storage = crate::storage::WorldStorage::open(&dir);
            storage.save_player_uuid(&uuid, &stored).unwrap();
            storage.save_player_uuid(&uuid, &stored).unwrap();
        }
        let uuid_hex = uuid.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
        let id = format!("{}-{}-{}-{}-{}", &uuid_hex[0..8], &uuid_hex[8..12], &uuid_hex[12..16], &uuid_hex[16..20], &uuid_hex[20..32]);
        let path = dir.join("playerdata").join(format!("{id}.dat"));
        let backup = dir.join("playerdata").join(format!("{id}.dat_old"));
        let dat_before = std::fs::read(&path).unwrap();
        let backup_before = std::fs::read(&backup).unwrap();

        let mut world = crate::block_interaction::BlockWorld::with_storage(42, &dir);
        let prepared = world.prepare_player_session_state(uuid, "NetherPlayer").unwrap();
        assert_eq!(prepared.dimension, crate::storage::DimensionKey::TheNether);
        assert!(player_dimension_configuration_preflight(prepared.dimension).is_err());
        assert!(!world.player_uuids.values().any(|saved_uuid| saved_uuid == &uuid));
        assert_eq!(std::fs::read(&path).unwrap(), dat_before);
        assert_eq!(std::fs::read(&backup).unwrap(), backup_before);
        let _ = std::fs::remove_dir_all(dir);
    }
}

fn keepalive_now_ms() -> i64 {
    static SERVER_START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    SERVER_START.get_or_init(std::time::Instant::now)
        .elapsed().as_millis().min(i64::MAX as u128) as i64
}

fn player_stats_request_payload(
    world: &mut crate::block_interaction::BlockWorld,
    player_key: u64,
) -> Vec<u8> {
    crate::game_packets_extra::encode_award_stats(
        &world.take_player_stats_update(player_key),
    )
}

#[cfg(test)]
mod player_stats_request_tests {
    use super::*;

    #[test]
    fn request_stats_encodes_and_drains_native_dirty_item_used_rows() {
        let key = 0x571A;
        let mut world = crate::block_interaction::BlockWorld::new(42);
        world.player_stats.entry(key).or_default().increment_item_used("minecraft:apple");
        assert_eq!(crate::death::decode_client_command(&[1]), Some(1));
        assert_eq!(player_stats_request_payload(&mut world, key), [1, 2, 0xef, 0x07, 1]);
        assert_eq!(player_stats_request_payload(&mut world, key), [0], "Native sends an empty update after draining");
    }
}

fn read_login_varint(payload: &[u8], offset: &mut usize) -> Option<u32> {
    let mut value = 0u32;
    for index in 0..5 {
        let byte = *payload.get(*offset)?;
        *offset += 1;
        value |= u32::from(byte & 0x7F) << (index * 7);
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

/// Native ServerboundHelloPacket is exactly [UTF-8 name][UUID]; the handler
/// authenticates the name and intentionally does not use the supplied UUID.
fn decode_login_hello(payload: &[u8]) -> Option<(String, [u8; 16])> {
    let mut offset = 0;
    let name_len = read_login_varint(payload, &mut offset)? as usize;
    if name_len > 48 {
        return None;
    }
    let name_end = offset.checked_add(name_len)?;
    let name = std::str::from_utf8(payload.get(offset..name_end)?).ok()?.to_owned();
    let java_chars: Vec<u16> = name.encode_utf16().collect();
    if java_chars.len() > 16 || java_chars.iter().any(|&c| c <= 32 || c >= 127) {
        return None;
    }
    offset = name_end;
    let uuid_end = offset.checked_add(16)?;
    let uuid = payload.get(offset..uuid_end)?.try_into().ok()?;
    (uuid_end == payload.len()).then_some((name, uuid))
}

fn is_login_ack_packet(packet: Option<(u32, Vec<u8>)>) -> bool {
    matches!(packet, Some((3, payload)) if payload.is_empty())
}

async fn send_login_admission_disconnect(
    conn: &mut GameConnection,
    reason: &str,
) -> Result<(), std::io::Error> {
    // ClientboundLoginDisconnectPacket uses a length-prefixed JSON Component,
    // not the configuration/PLAY NBT Component layout.
    let mut payload = Vec::new();
    p::write_string(&mut payload, &crate::chat::Component::translatable(reason).to_json_string());
    conn.write_packet_plain(0, &payload).await
}

fn access_denial_component(denial: &crate::server_access::LoginDenial) -> crate::chat::Component {
    use crate::chat::Component;
    use crate::server_access::LoginDenial;

    fn ban_component(
        key: &str,
        expiry_key: &str,
        ban: &crate::server_access::BanRecord,
    ) -> Component {
        let reason = match ban.reason.as_deref() {
            Some(reason) => Component::literal(reason),
            None => Component::translatable("multiplayer.disconnect.banned.reason.default"),
        };
        let mut extra = Vec::new();
        if let Some(expiry_ms) = ban.expires_at_ms {
            if let Some(expiry) = time::OffsetDateTime::from_unix_timestamp_nanos(
                (expiry_ms as i128) * 1_000_000,
            ).ok() {
                let format = time::format_description::parse(
                    "[year]-[month]-[day] at [hour]:[minute]:[second] UTC",
                ).expect("static expiration format");
                let text = expiry.format(&format).unwrap_or_else(|_| "unknown".to_string());
                extra.push(Component::translatable_args(
                    expiry_key,
                    vec![Component::literal(text)],
                ));
            }
        }
        Component::Translatable {
            key: key.to_owned(),
            fallback: None,
            args: vec![reason],
            style: crate::chat::Style::empty(),
            extra,
        }
    }

    match denial {
        LoginDenial::UserBanned(ban) => ban_component(
            "multiplayer.disconnect.banned.reason",
            "multiplayer.disconnect.banned.expiration",
            ban,
        ),
        LoginDenial::NotWhitelisted => {
            Component::translatable("multiplayer.disconnect.not_whitelisted")
        }
        LoginDenial::IpBanned(ban) => ban_component(
            "multiplayer.disconnect.banned_ip.reason",
            "multiplayer.disconnect.banned_ip.expiration",
            ban,
        ),
    }
}

fn component_json_to_nbt(value: &serde_json::Value) -> crate::nbt::Tag {
    use crate::nbt::{Compound, Tag};
    match value {
        serde_json::Value::Object(fields) => {
            let mut compound = Compound::new();
            for (key, value) in fields {
                compound.put(key, component_json_to_nbt(value));
            }
            Tag::Compound(compound)
        }
        serde_json::Value::Array(values) => {
            Tag::List(values.iter().map(component_json_to_nbt).collect())
        }
        serde_json::Value::String(text) => Tag::String(text.clone()),
        serde_json::Value::Bool(value) => Tag::Byte(i8::from(*value)),
        serde_json::Value::Number(value) => value
            .as_i64()
            .map(Tag::Long)
            .or_else(|| value.as_f64().map(Tag::Double))
            .unwrap_or(Tag::Long(0)),
        serde_json::Value::Null => Tag::String(String::new()),
    }
}

fn encode_access_denial_disconnect(denial: &crate::server_access::LoginDenial) -> Vec<u8> {
    match component_json_to_nbt(&access_denial_component(denial).to_json()) {
        crate::nbt::Tag::Compound(component) => crate::nbt::to_bytes_unnamed(&component),
        _ => unreachable!("chat component JSON root is an object"),
    }
}

async fn send_login_access_disconnect(
    conn: &mut GameConnection,
    denial: &crate::server_access::LoginDenial,
    packet_id: u32,
) -> Result<(), std::io::Error> {
    let payload = encode_access_denial_disconnect(denial);
    conn.write_packet_plain(packet_id, &payload).await
}

#[cfg(test)]
mod login_access_packet_tests {
    use super::*;

    #[test]
    fn access_denial_wire_component_carries_ban_reason_and_expiration() {
        let expiry_ms = 1_800_000_000_000;
        let payload = encode_access_denial_disconnect(&crate::server_access::LoginDenial::UserBanned(
            crate::server_access::BanRecord {
                reason: Some("test reason".into()),
                expires_at_ms: Some(expiry_ms),
            },
        ));
        let component = crate::nbt::from_bytes_unnamed(&payload).unwrap();
        assert_eq!(component.get_string("translate"), Some("multiplayer.disconnect.banned.reason"));
        let args = component.get_list("with").unwrap();
        let crate::nbt::Tag::Compound(reason) = &args[0] else { panic!("reason component") };
        assert_eq!(reason.get_string("text"), Some("test reason"));
        let extra = component.get_list("extra").unwrap();
        let crate::nbt::Tag::Compound(expiration) = &extra[0] else { panic!("expiration component") };
        assert_eq!(expiration.get_string("translate"), Some("multiplayer.disconnect.banned.expiration"));
        let expiry_args = expiration.get_list("with").unwrap();
        let crate::nbt::Tag::Compound(text) = &expiry_args[0] else { panic!("expiration text") };
        assert!(text.get_string("text").unwrap().ends_with("UTC"));

        let empty_reason = encode_access_denial_disconnect(&crate::server_access::LoginDenial::UserBanned(
            crate::server_access::BanRecord { reason: Some(String::new()), expires_at_ms: None },
        ));
        let empty_component = crate::nbt::from_bytes_unnamed(&empty_reason).unwrap();
        let empty_args = empty_component.get_list("with").unwrap();
        let crate::nbt::Tag::Compound(empty_reason) = &empty_args[0] else { panic!("literal reason") };
        assert_eq!(empty_reason.get_string("text"), Some(""));

        let missing_reason = encode_access_denial_disconnect(&crate::server_access::LoginDenial::UserBanned(
            crate::server_access::BanRecord { reason: None, expires_at_ms: None },
        ));
        let missing_component = crate::nbt::from_bytes_unnamed(&missing_reason).unwrap();
        let missing_args = missing_component.get_list("with").unwrap();
        let crate::nbt::Tag::Compound(default_reason) = &missing_args[0] else { panic!("default reason") };
        assert_eq!(default_reason.get_string("translate"), Some("multiplayer.disconnect.banned.reason.default"));
    }
}

/// Native checks capacity before kicking a duplicate UUID and waits for the
/// previous player's completed removal before sending LoginFinished. The
/// timeout is a wall-clock projection of 600 Native server ticks; exact tick
/// scheduling remains a follow-up because this login path has no server-tick
/// callback while awaiting the old connection.
async fn pre_login_admission(
    conn: &mut GameConnection,
    state: &ServerState,
    uuid: [u8; 16],
) -> Result<bool, std::io::Error> {
    let peer = conn.peer_addr()?;
    if let Some(denial) = state.login_access_denial(&uuid, peer) {
        send_login_access_disconnect(conn, &denial, 0).await?;
        return Ok(false);
    }
    let done = match state.pre_login_admission(uuid) {
        Ok(done) => done,
        Err(crate::session::AdmissionFailure::ServerFull) => {
            send_login_admission_disconnect(conn, "multiplayer.disconnect.server_full").await?;
            return Ok(false);
        }
        Err(crate::session::AdmissionFailure::ServerStopping) => {
            send_login_admission_disconnect(conn, "multiplayer.disconnect.server_shutdown").await?;
            return Ok(false);
        }
        Err(_) => {
            send_login_admission_disconnect(conn, "multiplayer.disconnect.duplicate_login").await?;
            return Ok(false);
        }
    };
    if let Some(mut done) = done {
        let completed = tokio::time::timeout(std::time::Duration::from_secs(30), async move {
            loop {
                if *done.borrow_and_update() { return true; }
                if done.changed().await.is_err() { return false; }
            }
        }).await.unwrap_or(false);
        if !completed {
            send_login_admission_disconnect(conn, "multiplayer.disconnect.slow_login").await?;
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod login_packet_validation_tests {
    use super::*;

    #[test]
    fn login_hello_requires_valid_name_uuid_and_no_tail() {
        let uuid = [0xA5; 16];
        let mut payload = Vec::new();
        p::write_string(&mut payload, "Alice");
        payload.extend_from_slice(&uuid);
        assert_eq!(decode_login_hello(&payload), Some(("Alice".into(), uuid)));

        assert_eq!(decode_login_hello(&payload[..payload.len() - 1]), None, "truncated UUID");
        let mut tailed = payload.clone();
        tailed.push(0);
        assert_eq!(decode_login_hello(&tailed), None, "Native PacketDecoder rejects tail bytes");
        assert_eq!(decode_login_hello(&[0x80]), None, "unterminated name length");

        let mut punctuation_name = Vec::new();
        p::write_string(&mut punctuation_name, "ab!");
        punctuation_name.extend_from_slice(&uuid);
        assert_eq!(decode_login_hello(&punctuation_name), Some(("ab!".into(), uuid)));
        let mut empty_name = Vec::new();
        p::write_string(&mut empty_name, "");
        empty_name.extend_from_slice(&uuid);
        assert_eq!(decode_login_hello(&empty_name), Some(("".into(), uuid)));
        let mut control_name = Vec::new();
        p::write_string(&mut control_name, "ab\n");
        control_name.extend_from_slice(&uuid);
        assert_eq!(decode_login_hello(&control_name), None);
    }

    #[test]
    fn login_ack_must_be_packet_three_with_unit_body() {
        assert!(is_login_ack_packet(Some((3, Vec::new()))));
        assert!(!is_login_ack_packet(Some((2, Vec::new()))));
        assert!(!is_login_ack_packet(Some((3, vec![0]))));
        assert!(!is_login_ack_packet(None));
    }
}

fn encode_self_player_info(uuid: [u8; 16], name: &str, game_mode: u32, latency: u32) -> Vec<u8> {
    let profile = crate::player_sync::PlayerProfile { name: name.to_owned(), properties: Vec::new() };
    let data = crate::player_sync::PlayerEntryData {
        game_mode, listed: true, latency, list_order: 0, show_hat: false,
    };
    crate::player_sync::encode_player_info_update(&[(
        u64::from_be_bytes(uuid[..8].try_into().unwrap()),
        u64::from_be_bytes(uuid[8..].try_into().unwrap()),
        &profile, data, None,
    )])
}

fn encode_player_latency_update(entries: &[([u8; 16], u32)]) -> Vec<u8> {
    let mut out = Vec::new();
    crate::player_sync::write_enum_set(&mut out, &[4]); // UPDATE_LATENCY only
    p::write_varint(&mut out, entries.len() as u32);
    for (uuid, latency) in entries {
        out.extend_from_slice(uuid);
        p::write_varint(&mut out, *latency);
    }
    out
}

fn keepalive_packet_for_phase(game_entered: bool, challenge: i64) -> (u32, Vec<u8>) {
    let packet_id = if game_entered { CB_KEEP_ALIVE } else { CONFIG_CB_KEEP_ALIVE };
    (packet_id, crate::game_packets_extra::encode_keep_alive(challenge))
}

fn accept_play_keepalive(
    state: &std::sync::Mutex<crate::session::KeepAliveState>,
    trace_pending: &std::sync::Mutex<Option<i64>>,
    latency_update: &std::sync::atomic::AtomicI32,
    now_ms: i64,
    challenge: i64,
) -> Result<(i32, Option<i64>), &'static str> {
    let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
    if state.pending_timed_out(now_ms)
        || !matches!(state.tick(now_ms, false), crate::session::KeepAliveTick::Wait)
    {
        return Err("disconnect.timeout");
    }
    match state.receive(now_ms, challenge, false) {
        crate::session::KeepAliveResponse::Accepted(latency) => {
            let sent = trace_pending.lock().unwrap_or_else(|error| error.into_inner()).take();
            latency_update.store(latency, std::sync::atomic::Ordering::Release);
            Ok((latency, sent))
        }
        _ => Err("keep-alive challenge mismatch"),
    }
}

#[cfg(test)]
mod player_latency_update_tests {
    use super::*;

    #[test]
    fn latency_update_packet_contains_only_update_latency() {
        let uuid = [0xA5; 16];
        let payload = encode_player_latency_update(&[(uuid, 42)]);
        assert_eq!(payload[0], 1 << 4, "action set is UPDATE_LATENCY only");
        assert_eq!(payload[1], 1, "one player entry");
        assert_eq!(&payload[2..18], &uuid);
        assert_eq!(&payload[18..], &[42]);
    }
}

#[cfg(test)]
mod keepalive_phase_packet_tests {
    use super::*;

    #[test]
    fn challenge_uses_phase_packet_id_and_signed_big_endian_long() {
        let challenge = -0x0102_0304_0506_0708i64;
        let (config_id, config_payload) = keepalive_packet_for_phase(false, challenge);
        let (play_id, play_payload) = keepalive_packet_for_phase(true, challenge);
        assert_eq!(config_id, CONFIG_CB_KEEP_ALIVE);
        assert_eq!(play_id, CB_KEEP_ALIVE);
        assert_eq!(config_payload, challenge.to_be_bytes());
        assert_eq!(play_payload, config_payload);
    }
}

#[cfg(test)]
mod self_player_info_tests {
    use super::*;

    #[test]
    fn self_player_info_uses_the_login_identity_used_by_chat() {
        let uuid = crypt::offline_player_uuid("Alice");
        let payload = encode_self_player_info(uuid, "Alice", 1, 37);
        let mut off = 0;
        let entries = crate::player_sync::decode_player_info_update(&payload, &mut off);
        assert_eq!(off, payload.len());
        assert_eq!(entries.len(), 1);
        let (msb, lsb, profile, data, _) = &entries[0];
        assert_eq!(data.latency, 37);
        let info_uuid = [msb.to_be_bytes(), lsb.to_be_bytes()].concat();
        assert_eq!(info_uuid, uuid);
        assert_eq!(profile.name, "Alice");
        assert_eq!(uuid, crypt::offline_player_uuid(&profile.name));
        let chat = crate::chat_input::encode_offline_player(0, uuid, "hello", "Alice");
        assert_eq!(&chat[1..17], info_uuid.as_slice(), "PlayerChat sender matches self PlayerInfo UUID");
    }
}

fn decode_creative_slot_request(
    payload: &[u8],
    context: &component_core::registry_context::RegistryContext,
) -> Result<(i16, crate::inventory::Stack), &'static str> {
    if payload.len() < 2 {
        return Err("truncated-slot");
    }
    let slot = i16::from_be_bytes([payload[0], payload[1]]);
    let mut offset = 2;
    let wire = component_core::read_stack(
        payload,
        &mut offset,
        crate::items::item_registry().len() as u32,
    )
    .map_err(|_| "invalid-stack")?;
    if offset != payload.len() {
        return Err("trailing-stack-bytes");
    }
    if wire.item.is_none() {
        if wire.count != 0 || !wire.patch.added.is_empty() || !wire.patch.removed.is_empty() {
            return Err("invalid-empty-stack");
        }
        return Ok((slot, crate::inventory::Stack::EMPTY));
    }
    let item = wire.item.ok_or("missing-item")?;
    if crate::items::item_registry().name_of(item as usize).is_none() {
        return Err("unknown-item");
    }
    let stack = crate::inventory::Stack::with_patch(item, wire.count, wire.patch);
    if stack.count > stack.max_stack_size() {
        return Err("stack-count-exceeds-maximum");
    }
    // Admit only component patches that this server can persist without loss.
    // This also resolves registry-backed values through the exact context sent
    // to this client, rather than accepting dangling numeric references.
    crate::inventory::components_to_nbt(&stack, context).map_err(|_| "unsupported-components")?;
    Ok((slot, stack))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CreativeSlotOutcome {
    SetInventorySlot(usize),
    Dropped(u32),
    EmptyDrop,
}

fn apply_creative_slot(
    world: &mut crate::block_interaction::BlockWorld,
    player_key: u64,
    slot: i16,
    stack: crate::inventory::Stack,
) -> Result<CreativeSlotOutcome, &'static str> {
    // Both accepted writes and refusals need a full authoritative menu update:
    // the vanilla client predicts creative inventory changes locally.
    world.join_inventory(player_key).dirty = true;
    if !world.player_has_infinite_materials(player_key) {
        return Err("not-creative");
    }
    if stack.count > stack.max_stack_size() {
        return Err("stack-count-exceeds-maximum");
    }
    if slot < 0 {
        if stack.is_empty() {
            return Ok(CreativeSlotOutcome::EmptyDrop);
        }
        let pos = world.players.get(&player_key).copied().ok_or("player-position-missing")?;
        let id = world.spawn_scattered_drop(pos, stack);
        return Ok(CreativeSlotOutcome::Dropped(id));
    }
    let inventory_slot = crate::containers::player_menu_inventory_slot(slot)
        .ok_or("unsupported-player-menu-slot")?;
    if inventory_slot >= crate::inventory::SLOT_COUNT {
        return Err("unsupported-player-inventory-slot");
    }
    // The creative catalog is the authority for which items a creative client
    // may place: vanilla's creative screen only offers catalog entries, so an
    // item outside every tab is refused here rather than trusted.
    if !stack.is_empty() {
        if let Some(item) = stack.item {
            if item != 0 && !crate::creative::catalog_contains(item) {
                return Err("item-not-in-creative-catalog");
            }
        }
    }
    world.join_inventory(player_key).set_slot(inventory_slot, stack);
    Ok(CreativeSlotOutcome::SetInventorySlot(inventory_slot))
}

/// SB 40 carries only `Abilities#flying` in the byte's bit 1.
fn decode_player_flying_request(payload: &[u8]) -> Option<bool> {
    (payload.len() == 1).then(|| payload[0] & 0x02 != 0)
}

/// Remember the client-requested flying change without marking unrelated
/// vitals as sent. Native does not answer SB 40 with a CB 65 packet.
fn remember_client_flying_request(
    last_sent: &mut Option<crate::vitals::Vitals>,
    abilities: Option<crate::vitals::Abilities>,
) {
    if let (Some(last_sent), Some(abilities)) = (last_sent.as_mut(), abilities) {
        last_sent.abilities.flying = abilities.flying;
    }
}

#[cfg(test)]
mod player_abilities_request_tests {
    use super::*;

    #[test]
    fn serverbound_flight_updates_only_its_sync_baseline_without_echo() {
        assert_eq!(decode_player_flying_request(&[0x02]), Some(true));
        assert_eq!(decode_player_flying_request(&[0x00]), Some(false));
        assert_eq!(decode_player_flying_request(&[]), None);
        assert_eq!(decode_player_flying_request(&[0x02, 0x00]), None);

        let mut last_sent = Some(crate::vitals::Vitals::default());
        last_sent.as_mut().unwrap().abilities.may_fly = true;
        let mut current = last_sent.unwrap();
        current.abilities.flying = decode_player_flying_request(&[0x02]).unwrap();
        current.health = 12.0;
        current.food = 16;
        current.xp_total = 9;
        remember_client_flying_request(&mut last_sent, Some(current.abilities));

        let baseline = last_sent.unwrap();
        let ids: Vec<_> = crate::vitals::changed_packets(&baseline, &current)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert!(!ids.contains(&crate::game_packets_data::CB_PLAYER_ABILITIES));
        assert!(ids.contains(&crate::game_packets_data::CB_SET_HEALTH));
        assert!(ids.contains(&crate::game_packets_data::CB_SET_EXPERIENCE));
        assert!(baseline.abilities.flying);

        let mut other_ability_changed = current;
        other_ability_changed.abilities.instabuild = true;
        assert!(crate::vitals::changed_packets(&baseline, &other_ability_changed)
            .iter()
            .any(|(id, _)| *id == crate::game_packets_data::CB_PLAYER_ABILITIES),
            "a later real ability change must still produce CB 65");
    }
}

pub struct GameConnection {
    local_host_commands: bool,
    reader: Option<tokio::net::tcp::OwnedReadHalf>,
    stream: tokio::net::tcp::OwnedWriteHalf,
    /// Persistent write buffer. A future cancelled mid-write (for example the
    /// configuration loop's 20 ms timeout firing during a rate-limit kick)
    /// leaves the unflushed suffix here; the next write resumes it before
    /// appending a new frame, so the wire never contains a half packet.
    write_buf: Vec<u8>,
    write_pos: usize,
    peer_addr: Option<std::net::SocketAddr>,
    pending: Vec<u8>,
    read_pos: usize,
    partial_frame: Option<PartialFrameRead>,
    /// Wall-clock budget to complete one configuration/login frame after its
    /// first prefix byte. Native's 30 s read timeout would otherwise be reset
    /// by a client that trickles one byte at a time.
    frame_trickle_deadline: std::time::Duration,
    enc: Option<Cfb8>,
    dec: Option<Cfb8>,
    compressed: bool,
    threshold: i32,
    rate_limit: u32,
    pkts_this_second: u32,
    second_started: std::time::Instant,
    shutdown_rx: Option<tokio::sync::watch::Receiver<bool>>,
    cleanup_error: Option<String>,
    play_packets: Option<tokio::sync::mpsc::Receiver<QueuedPlayPacket>>,
    play_reader_stop: Option<tokio::sync::watch::Sender<bool>>,
    play_reader_task: Option<tokio::task::JoinHandle<()>>,
    play_reader_failure: Option<tokio::sync::watch::Receiver<Option<String>>>,
}

struct PartialFrameRead {
    encrypted: bool,
    prefix: Vec<u8>,
    total: Option<usize>,
    body: Vec<u8>,
    rate_checked: bool,
    rate_exceeded: bool,
    started: std::time::Instant,
}

const PLAY_PACKET_QUEUE_CAPACITY: usize = 8192;
const PLAY_PACKET_QUEUE_BYTES: usize = 16 * 1024 * 1024;
const MAX_PROTOCOL_FRAME_BYTES: usize = (1 << 21) - 1;
const MAX_DECOMPRESSED_PACKET_BYTES: usize = 8 * 1024 * 1024;

fn read_play_varint(bytes: &[u8], offset: &mut usize) -> Result<u32, std::io::Error> {
    let mut value = 0u32;
    for index in 0..5 {
        let byte = *bytes.get(*offset).ok_or_else(|| std::io::Error::new(
            std::io::ErrorKind::InvalidData, "truncated packet varint"))?;
        *offset += 1;
        if index == 4 && byte & 0xF0 != 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "packet varint overflow"));
        }
        value |= ((byte & 0x7F) as u32) << (7 * index);
        if byte & 0x80 == 0 { return Ok(value); }
    }
    Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "packet varint exceeds five bytes"))
}

fn unpack_packet_frame(
    frame: &[u8],
    compressed: bool,
    threshold: i32,
) -> Result<(u32, Vec<u8>), std::io::Error> {
    let inner = if compressed {
        let mut offset = 0usize;
        let length = read_play_varint(frame, &mut offset)? as usize;
        if length > MAX_DECOMPRESSED_PACKET_BYTES {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "decompressed packet exceeds 8 MiB limit"));
        }
        if length == 0 {
            frame[offset..].to_vec()
        } else if length < threshold.max(0) as usize {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "nonzero compressed packet length is below compression threshold",
            ));
        } else {
            use std::io::Read;
            let decoder = flate2::read::ZlibDecoder::new(&frame[offset..]);
            let mut limited = decoder.take((length + 1) as u64);
            let mut output = Vec::with_capacity(length.min(64 * 1024));
            limited.read_to_end(&mut output)
                .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
            if output.len() != length {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "compressed frame length mismatch"));
            }
            output
        }
    } else {
        frame.to_vec()
    };
    if inner.is_empty() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "empty packet frame"));
    }
    let mut offset = 0usize;
    let id = read_play_varint(&inner, &mut offset)?;
    Ok((id, inner[offset..].to_vec()))
}

struct QueuedPlayPacket {
    packet: (u32, Vec<u8>),
    queued_bytes: Arc<std::sync::atomic::AtomicUsize>,
    bytes: usize,
}

impl Drop for QueuedPlayPacket {
    fn drop(&mut self) {
        self.queued_bytes.fetch_sub(self.bytes, std::sync::atomic::Ordering::AcqRel);
    }
}

impl QueuedPlayPacket {
    fn into_packet(mut self) -> (u32, Vec<u8>) {
        std::mem::replace(&mut self.packet, (0, Vec::new()))
    }
}

struct PlayPacketReader {
    stream: tokio::net::tcp::OwnedReadHalf,
    pending: Vec<u8>,
    read_pos: usize,
    dec: Option<Cfb8>,
    compressed: bool,
    threshold: i32,
    rate_limit: u32,
    packets_this_second: u32,
    second_started: std::time::Instant,
    shutdown_rx: Option<tokio::sync::watch::Receiver<bool>>,
}

impl PlayPacketReader {
    async fn read_more(&mut self) -> Result<(), std::io::Error> {
        let mut bytes = [0u8; 4096];
        let count = if let Some(shutdown) = self.shutdown_rx.as_mut() {
            if *shutdown.borrow() { return Err(GameConnection::shutdown_error()); }
            tokio::select! {
                biased;
                _ = shutdown.changed() => return Err(GameConnection::shutdown_error()),
                result = self.stream.read(&mut bytes) => result?,
            }
        } else {
            self.stream.read(&mut bytes).await?
        };
        if count == 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "eof"));
        }
        self.pending.extend_from_slice(&bytes[..count]);
        Ok(())
    }

    async fn read_exact_n(&mut self, count: usize) -> Result<Vec<u8>, std::io::Error> {
        while self.pending.len().saturating_sub(self.read_pos) < count {
            self.read_more().await?;
        }
        let end = self.read_pos + count;
        let bytes = self.pending[self.read_pos..end].to_vec();
        self.read_pos = end;
        if self.read_pos > 4096 || self.read_pos * 2 >= self.pending.len() {
            self.pending.drain(..self.read_pos);
            self.read_pos = 0;
        }
        Ok(bytes)
    }

    fn unpack_frame(&self, frame: &[u8]) -> Result<(u32, Vec<u8>), std::io::Error> {
        unpack_packet_frame(frame, self.compressed, self.threshold)
    }

    async fn next_packet(&mut self) -> Result<(u32, Vec<u8>), std::io::Error> {
        let mut prefix = Vec::with_capacity(3);
        let length = loop {
            let mut byte = self.read_exact_n(1).await?;
            if let Some(cipher) = self.dec.as_mut() { cipher.process(&mut byte); }
            let value = byte[0];
            prefix.push(value);
            if value & 0x80 == 0 { break GameConnection::frame_length(&prefix)?; }
            if prefix.len() >= 3 {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "frame length wider than 21 bits"));
            }
        };
        let mut frame = self.read_exact_n(length as usize).await?;
        if let Some(cipher) = self.dec.as_mut() { cipher.process(&mut frame); }
        if self.rate_limit > 0 {
            let now = std::time::Instant::now();
            if now.duration_since(self.second_started) >= std::time::Duration::from_secs(1) {
                self.second_started = now;
                self.packets_this_second = 0;
            }
            self.packets_this_second = self.packets_this_second.saturating_add(1);
            if self.packets_this_second > self.rate_limit {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "disconnect.exceeded_packet_rate",
                ));
            }
        }
        self.unpack_frame(&frame)
    }
}

impl GameConnection {
    pub(crate) fn peer_addr(&self) -> Result<std::net::SocketAddr, std::io::Error> {
        self.peer_addr.ok_or_else(|| std::io::Error::new(
            std::io::ErrorKind::NotConnected, "peer address unavailable"))
    }

    pub fn new(stream: TcpStream, rate_limit: u32) -> Self {
        Self::new_inner(stream, rate_limit, None)
    }

    pub fn new_with_shutdown(
        stream: TcpStream,
        rate_limit: u32,
        shutdown_rx: tokio::sync::watch::Receiver<bool>,
    ) -> Self {
        Self::new_inner(stream, rate_limit, Some(shutdown_rx))
    }

    fn new_inner(
        stream: TcpStream,
        rate_limit: u32,
        shutdown_rx: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Self {
        let peer_addr = stream.peer_addr().ok();
        let (reader, stream) = stream.into_split();
        Self {
            local_host_commands: false,
            reader: Some(reader),
            stream,
            write_buf: Vec::new(),
            write_pos: 0,
            peer_addr,
            pending: Vec::new(),
            read_pos: 0,
            partial_frame: None,
            frame_trickle_deadline: std::time::Duration::from_secs(30),
            enc: None,
            dec: None,
            compressed: false,
            threshold: -1,
            rate_limit,
            pkts_this_second: 0,
            second_started: std::time::Instant::now(),
            shutdown_rx,
            cleanup_error: None,
            play_packets: None,
            play_reader_stop: None,
            play_reader_task: None,
            play_reader_failure: None,
        }
    }

    pub(crate) fn enable_local_host_commands(&mut self) {
        self.local_host_commands = true;
    }

    fn operator_level(&self, state: &ServerState, uuid: &[u8; 16]) -> Option<u8> {
        if self.local_host_commands { Some(4) } else { state.player_operator_level(uuid) }
    }

    fn shutdown_error() -> std::io::Error {
        std::io::Error::new(std::io::ErrorKind::Interrupted, "server shutdown")
    }

    fn is_shutdown(&self) -> bool {
        self.shutdown_rx
            .as_ref()
            .is_some_and(|receiver| *receiver.borrow())
    }

    fn start_play_reader(
        &mut self,
        keep_alive: Arc<std::sync::Mutex<crate::session::KeepAliveState>>,
        trace_pending: Arc<std::sync::Mutex<Option<i64>>>,
        latency_update: Arc<std::sync::atomic::AtomicI32>,
    ) -> Result<(), std::io::Error> {
        self.start_play_reader_with_clock(
            keep_alive,
            trace_pending,
            latency_update,
            Arc::new(keepalive_now_ms),
        )
    }

    fn start_play_reader_with_clock(
        &mut self,
        keep_alive: Arc<std::sync::Mutex<crate::session::KeepAliveState>>,
        trace_pending: Arc<std::sync::Mutex<Option<i64>>>,
        latency_update: Arc<std::sync::atomic::AtomicI32>,
        clock_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Result<(), std::io::Error> {
        if self.play_packets.is_some() {
            return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "play reader already started"));
        }
        if self.partial_frame.is_some() {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "phase handoff attempted mid-frame"));
        }
        let stream = self.reader.take().ok_or_else(|| std::io::Error::new(
            std::io::ErrorKind::NotConnected, "connection reader unavailable"))?;
        let reader = PlayPacketReader {
            stream,
            pending: std::mem::take(&mut self.pending),
            read_pos: self.read_pos,
            dec: self.dec.take(),
            compressed: self.compressed,
            threshold: self.threshold,
            rate_limit: self.rate_limit,
            packets_this_second: self.pkts_this_second,
            second_started: self.second_started,
            shutdown_rx: self.shutdown_rx.clone(),
        };
        self.read_pos = 0;
        let (tx, rx) = tokio::sync::mpsc::channel(PLAY_PACKET_QUEUE_CAPACITY);
        let (stop_tx, mut stop_rx) = tokio::sync::watch::channel(false);
        let (failure_tx, failure_rx) = tokio::sync::watch::channel(None::<String>);
        let queued_bytes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let budget = queued_bytes.clone();
        let reader_clock = clock_ms.clone();
        self.play_packets = Some(rx);
        self.play_reader_stop = Some(stop_tx);
        self.play_reader_failure = Some(failure_rx);
        self.play_reader_task = Some(tokio::spawn(async move {
            let mut reader = reader;
            let mut deadline_watchdog = tokio::time::interval(std::time::Duration::from_millis(50));
            deadline_watchdog.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            // Keep this exact frame future alive across watchdog wakes. Dropping
            // it mid-prefix/body would lose parser bytes and CFB8 position.
            let mut next_packet = Box::pin(reader.next_packet());
            loop {
                let packet = tokio::select! {
                    biased;
                    _ = stop_rx.changed() => break,
                    result = &mut next_packet => match result {
                        Ok(packet) => packet,
                        Err(error) => {
                            let message = error.to_string();
                            let _ = failure_tx.send(Some(message.clone()));
                            e153_trace("play_reader_failed", format!("reason={message}"));
                            break;
                        }
                    },
                    _ = deadline_watchdog.tick() => {
                        let now_ms = reader_clock();
                        let timed_out = keep_alive.lock().unwrap_or_else(|error| error.into_inner())
                            .pending_timed_out(now_ms);
                        if timed_out {
                            let _ = failure_tx.send(Some("disconnect.timeout".into()));
                            e153_trace("keepalive_timeout", format!(
                                "mono_ms={} branch=reader_deadline phase=play", now_ms));
                            break;
                        }
                        continue;
                    },
                };
                drop(next_packet);
                let (id, payload) = packet;
                let size = payload.len().saturating_add(std::mem::size_of::<u32>());
                let current = budget.load(std::sync::atomic::Ordering::Acquire);
                if tx.capacity() == 0 || current.saturating_add(size) > PLAY_PACKET_QUEUE_BYTES {
                    let _ = failure_tx.send(Some("play packet queue limit exceeded".into()));
                    e153_trace("play_reader_overload", format!(
                        "queued_packets_or_bytes={} queued_bytes={} next_packet_bytes={} max_bytes={}",
                        PLAY_PACKET_QUEUE_CAPACITY - tx.capacity(), current, size, PLAY_PACKET_QUEUE_BYTES));
                    break;
                }
                if id == SB_KEEP_ALIVE {
                    let Some(challenge) = crate::session::decode_keep_alive_response(&payload) else {
                        let _ = failure_tx.send(Some("malformed play keep-alive".into()));
                        e153_trace("keepalive_response", format!(
                            "mono_ms={} result=malformed phase=play payload_len={}", keepalive_now_ms(), payload.len()));
                        break;
                    };
                    let now_ms = reader_clock();
                    match accept_play_keepalive(&keep_alive, &trace_pending, &latency_update, now_ms, challenge) {
                        Ok((_latency, sent)) => {
                            e153_trace("keepalive_response", format!(
                                "mono_ms={} result=accepted phase=play rtt_ms={:?}", now_ms,
                                sent.map(|value| now_ms.saturating_sub(value))));
                        }
                        Err(reason) => {
                            let _ = failure_tx.send(Some(reason.into()));
                            e153_trace("keepalive_timeout", format!(
                                "mono_ms={} branch=reader_deadline_or_mismatch phase=play challenge_ms={}", now_ms, challenge));
                            break;
                        }
                    }
                    next_packet = Box::pin(reader.next_packet());
                    continue;
                }
                budget.fetch_add(size, std::sync::atomic::Ordering::AcqRel);
                let queued = QueuedPlayPacket { packet: (id, payload), queued_bytes: budget.clone(), bytes: size };
                if let Err(error) = tx.try_send(queued) {
                    drop(error.into_inner());
                    let _ = failure_tx.send(Some("play packet queue full".into()));
                    e153_trace("play_reader_overload", format!("queue_capacity={}", PLAY_PACKET_QUEUE_CAPACITY));
                    break;
                }
                next_packet = Box::pin(reader.next_packet());
            }
        }));
        e153_trace("play_reader_started", format!(
            "queue_capacity={} queue_bytes={}", PLAY_PACKET_QUEUE_CAPACITY, PLAY_PACKET_QUEUE_BYTES));
        Ok(())
    }

    async fn stop_play_reader(&mut self) {
        if let Some(stop) = self.play_reader_stop.take() { stop.send_replace(true); }
        if let Some(task) = self.play_reader_task.take() { let _ = task.await; }
    }

    async fn read_stream(&mut self, buf: &mut [u8]) -> Result<usize, std::io::Error> {
        if self.is_shutdown() {
            return Err(Self::shutdown_error());
        }
        let Some(receiver) = self.shutdown_rx.as_mut() else {
            return self.reader.as_mut().expect("connection reader already transferred").read(buf).await;
        };
        tokio::select! {
            biased;
            _ = receiver.changed() => Err(Self::shutdown_error()),
            result = self.reader.as_mut().expect("connection reader already transferred").read(buf) => result,
        }
    }

    async fn write_all_stream(&mut self, buf: &[u8]) -> Result<(), std::io::Error> {
        if self.is_shutdown() {
            return Err(Self::shutdown_error());
        }
        let Some(receiver) = self.shutdown_rx.as_mut() else {
            return self.stream.write_all(buf).await;
        };
        tokio::select! {
            biased;
            _ = receiver.changed() => Err(Self::shutdown_error()),
            result = self.stream.write_all(buf) => result,
        }
    }

    async fn flush_stream(&mut self) -> Result<(), std::io::Error> {
        if self.is_shutdown() {
            return Err(Self::shutdown_error());
        }
        let Some(receiver) = self.shutdown_rx.as_mut() else {
            return self.stream.flush().await;
        };
        tokio::select! {
            biased;
            _ = receiver.changed() => Err(Self::shutdown_error()),
            result = self.stream.flush() => result,
        }
    }

    /// Complete any bytes left by a cancelled write, then flush.
    async fn flush_write_buf(&mut self) -> Result<(), std::io::Error> {
        while self.write_pos < self.write_buf.len() {
            if self.is_shutdown() {
                return Err(Self::shutdown_error());
            }
            let written = if let Some(receiver) = self.shutdown_rx.as_mut() {
                tokio::select! {
                    biased;
                    _ = receiver.changed() => return Err(Self::shutdown_error()),
                    result = self.stream.write(&self.write_buf[self.write_pos..]) => result?,
                }
            } else {
                self.stream.write(&self.write_buf[self.write_pos..]).await?
            };
            if written == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "connection stopped accepting bytes",
                ));
            }
            self.write_pos += written;
        }
        self.flush_stream().await?;
        self.write_buf.clear();
        self.write_pos = 0;
        Ok(())
    }

    /// Fill the pending buffer up to `need` bytes; returns the number available.
    async fn ensure(&mut self, need: usize) -> Result<usize, std::io::Error> {
        loop {
            if self.pending.len() - self.read_pos >= need {
                break;
            }
            let before = self.pending.len();
            let mut buf = [0u8; 4096];
            let n = self.read_stream(&mut buf).await?;
            if n == 0 {
                // EOF
                self.read_pos = self.pending.len();
                return Ok(0);
            }
            self.pending.extend_from_slice(&buf[..n]);
            if self.read_pos == before {
                // no unread data yet
            }
        }
        Ok(self.pending.len() - self.read_pos)
    }

    /// Read `n` raw bytes from the pending buffer (advancing read_pos).
    fn take(&mut self, n: usize) -> &[u8] {
        let end = (self.read_pos + n).min(self.pending.len());
        let s = &self.pending[self.read_pos..end];
        self.read_pos = end;
        s
    }

    /// Peek the first pending byte without consuming.
    fn peek(&self) -> Option<u8> {
        self.pending.get(self.read_pos).copied()
    }

    /// Consume the read window (drop already-consumed bytes).
    fn compact(&mut self) {
        if self.read_pos > 4096 || self.read_pos * 2 >= self.pending.len() {
            self.pending.drain(..self.read_pos);
            self.read_pos = 0;
        }
    }

    async fn read_exact_n(&mut self, n: usize) -> Result<Vec<u8>, std::io::Error> {
        loop {
            let avail = self.pending.len() - self.read_pos;
            if avail >= n {
                let s = self.take(n).to_vec();
                self.compact();
                return Ok(s);
            }
            if avail == 0 && self.pending.is_empty() {
                // stream closed
                let mut b = [0u8; 1];
                let r = self.read_stream(&mut b).await?;
                if r == 0 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "eof",
                    ));
                }
                self.pending.extend_from_slice(&b[..r]);
            } else {
                let mut b = [0u8; 4096];
                let r = self.read_stream(&mut b).await?;
                if r == 0 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "eof",
                    ));
                }
                self.pending.extend_from_slice(&b[..r]);
            }
        }
    }

    /// Decode a Minecraft 26.3 frame length prefix.  `Varint21FrameDecoder`
    /// allows at most three bytes (21 bits) and rejects zero-length frames.
    pub fn frame_length(bytes: &[u8]) -> Result<u32, std::io::Error> {
        let mut total = 0u32;
        for (index, byte) in bytes.iter().enumerate() {
            total |= ((byte & 0x7f) as u32) << (7 * index);
            if byte & 0x80 == 0 {
                if total == 0 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "zero-len",
                    ));
                }
                return Ok(total);
            }
            if index + 1 >= 3 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "frame length wider than 21 bits",
                ));
            }
        }
        Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "eof"))
    }

    /// Read one plain (unencrypted) framed packet.
    async fn read_packet_plain(&mut self) -> Result<Option<(u32, Vec<u8>)>, std::io::Error> {
        self.read_packet_incremental(false).await
    }

    /// Read part of the current configuration/login frame, aborting when the
    /// per-frame wall-clock budget is exhausted. The partial frame is cleared
    /// because the peer is going to be disconnected; a valid peer always
    /// completes its frame within Native's 30 s read timeout.
    async fn read_frame_bytes(&mut self, count: usize) -> Result<Vec<u8>, std::io::Error> {
        let remaining = {
            let frame = self.partial_frame.as_ref().ok_or_else(|| std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "frame read without an active frame",
            ))?;
            self.frame_trickle_deadline.checked_sub(frame.started.elapsed())
        };
        let Some(remaining) = remaining else {
            self.partial_frame = None;
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "configuration frame trickle deadline exceeded",
            ));
        };
        match tokio::time::timeout(remaining, self.read_exact_n(count)).await {
            Ok(result) => result,
            Err(_) => {
                self.partial_frame = None;
                Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "configuration frame trickle deadline exceeded",
                ))
            }
        }
    }

    async fn read_packet_incremental(
        &mut self,
        encrypted: bool,
    ) -> Result<Option<(u32, Vec<u8>)>, std::io::Error> {
        if encrypted != self.dec.is_some() {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "connection phase changed mid-frame"));
        }
        if let Some(frame) = self.partial_frame.as_ref() {
            if frame.encrypted != encrypted {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "connection phase changed mid-frame"));
            }
        } else {
            self.partial_frame = Some(PartialFrameRead {
                encrypted,
                prefix: Vec::with_capacity(3),
                total: None,
                body: Vec::new(),
                rate_checked: false,
                rate_exceeded: false,
                started: std::time::Instant::now(),
            });
        }

        loop {
            let needs_header = self.partial_frame.as_ref().unwrap().total.is_none();
            if needs_header {
                let mut byte = self.read_frame_bytes(1).await?;
                if encrypted {
                    self.dec.as_mut().ok_or_else(|| std::io::Error::new(
                        std::io::ErrorKind::InvalidData, "missing decryptor"))?.process(&mut byte);
                }
                self.partial_frame.as_mut().unwrap().prefix.push(byte[0]);
                if byte[0] & 0x80 == 0 {
                    let length = Self::frame_length(&self.partial_frame.as_ref().unwrap().prefix);
                    match length {
                        Ok(total) => self.partial_frame.as_mut().unwrap().total = Some(total as usize),
                        Err(error) => { self.partial_frame = None; return Err(error); }
                    }
                } else if self.partial_frame.as_ref().unwrap().prefix.len() >= 3 {
                    self.partial_frame = None;
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "frame length wider than 21 bits",
                    ));
                }
                continue;
            }

            if !self.partial_frame.as_ref().unwrap().rate_checked {
                let rate_exceeded = if self.rate_limit > 0 {
                    let now = std::time::Instant::now();
                    if now.duration_since(self.second_started) >= std::time::Duration::from_secs(1) {
                        self.second_started = now;
                        self.pkts_this_second = 0;
                    }
                    self.pkts_this_second = self.pkts_this_second.saturating_add(1);
                    self.pkts_this_second > self.rate_limit
                } else { false };
                let frame = self.partial_frame.as_mut().unwrap();
                frame.rate_checked = true;
                frame.rate_exceeded = rate_exceeded;
            }
            if self.partial_frame.as_ref().unwrap().rate_exceeded {
                // Never write the kick inside this cancellable read path. The
                // caller sends exactly one native disconnect frame outside its
                // 20 ms poll timeout, so a cancelled poll cannot leave a
                // half-written frame or a duplicate kick state behind.
                self.partial_frame = None;
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "disconnect.exceeded_packet_rate",
                ));
            }

            let (total, have) = {
                let frame = self.partial_frame.as_ref().unwrap();
                (frame.total.unwrap(), frame.body.len())
            };
            if have < total {
                let mut bytes = self.read_frame_bytes((total - have).min(4096)).await?;
                if encrypted {
                    self.dec.as_mut().ok_or_else(|| std::io::Error::new(
                        std::io::ErrorKind::InvalidData, "missing decryptor"))?.process(&mut bytes);
                }
                self.partial_frame.as_mut().unwrap().body.extend_from_slice(&bytes);
                continue;
            }

            let body = std::mem::take(&mut self.partial_frame.as_mut().unwrap().body);
            self.partial_frame = None;
            let packet = self.unpack_frame(&body)?;
            return Ok(Some(packet));
        }
    }

    /// Split a frame (already outer-length-stripped) into (packet_id, data).
    ///  - uncompressed: frame = `[varint id][data]`.
    ///  - compressed: frame = `[varint uncompressed_len][data]`; zero length
    ///    marks raw data, otherwise data is zlib-compressed at or above threshold.
    fn unpack_frame(&mut self, buf: &[u8]) -> Result<(u32, Vec<u8>), std::io::Error> {
        unpack_packet_frame(buf, self.compressed, self.threshold)
    }

    /// Read one encrypted framed packet (post-login). In vanilla the whole stream
    /// (length varint included) is encrypted with a single persistent CFB8 cipher,
    /// so we decrypt byte-by-byte on the same instance to keep feedback state.
    async fn read_packet_encrypted(&mut self) -> Result<Option<(u32, Vec<u8>)>, std::io::Error> {
        self.read_packet_incremental(true).await
    }

    async fn write_packet_plain(&mut self, id: u32, payload: &[u8]) -> Result<(), std::io::Error> {
        if std::env::var_os("MC_DEBUG_INTERACT").is_some()
            && matches!(id, 6 | 8 | 47 | 48 | 119)
        {
            let shown = payload.len().min(48);
            let hex = payload[..shown]
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<Vec<_>>()
                .join("");
            println!(
                "[interact] wire_out id={} len={} payload_hex={}{}",
                id,
                payload.len(),
                hex,
                if shown < payload.len() { "..." } else { "" },
            );
        }
        let mut inner = Vec::new();
        p::write_varint(&mut inner, id);
        inner.extend_from_slice(payload);
        let out = if self.compressed && self.threshold >= 0 {
            // Vanilla `CompressionEncoder`: below the threshold the frame is
            // `[varint 0][raw id+data]`; at or above it, `[varint uncompressed_len]
            // [zlib(id+data)]`.  Writing the true length for a small packet makes
            // vanilla throw "Badly compressed packet" (E90).
            let uncompressed_len = inner.len();
            let mut v = Vec::new();
            if (uncompressed_len as i32) >= self.threshold {
                let data = p::zlib_deflate(&inner)
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
                p::write_varint(&mut v, uncompressed_len as u32);
                v.extend_from_slice(&data);
            } else {
                p::write_varint(&mut v, 0);
                v.extend_from_slice(&inner);
            }
            // outer length prefix
            let mut framed = Vec::new();
            p::write_varint(&mut framed, v.len() as u32);
            framed.extend_from_slice(&v);
            framed
        } else {
            // Uncompressed: [varint data_len][varint id][payload]
            let mut v = Vec::new();
            p::write_varint(&mut v, inner.len() as u32);
            v.extend_from_slice(&inner);
            v
        };
        let mut out = out;
        if let Some(enc) = self.enc.as_mut() {
            enc.process(&mut out);
        }
        // Finish any suffix from a previously cancelled write first so frame
        // ordering is preserved even when the caller's timeout fires mid-write.
        self.flush_write_buf().await?;
        self.write_buf = out;
        self.write_pos = 0;
        self.flush_write_buf().await?;
        Ok(())
    }
}

impl Drop for GameConnection {
    fn drop(&mut self) {
        if let Some(stop) = self.play_reader_stop.take() { stop.send_replace(true); }
        if let Some(task) = self.play_reader_task.take() { task.abort(); }
    }
}

/// Legacy 0xFE ping probe + handshake + stages.
pub async fn handle_connection(mut conn: GameConnection, state: Arc<ServerState>) {
    let _ = connection_flow(&mut conn, state).await;
}

pub async fn handle_connection_with_shutdown(
    mut conn: GameConnection,
    state: Arc<ServerState>,
    shutdown_rx: tokio::sync::watch::Receiver<bool>,
) -> Result<(), String> {
    conn.shutdown_rx = Some(shutdown_rx);
    let flow_result = connection_flow(&mut conn, state).await;
    if let Some(error) = conn.cleanup_error.take() {
        Err(error)
    } else {
        match flow_result {
            Ok(()) => Ok(()),
            // EOF, malformed protocol, and requested server shutdown are normal
            // connection termination. Save failures are captured separately
            // after token-owned cleanup and take precedence above.
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::UnexpectedEof
                        | std::io::ErrorKind::InvalidData
                        | std::io::ErrorKind::Interrupted
                        | std::io::ErrorKind::ConnectionAborted
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::BrokenPipe
                        | std::io::ErrorKind::NotConnected
                        | std::io::ErrorKind::TimedOut
                ) => Ok(()),
            Err(error) => Err(format!("connection I/O failed: {error}")),
        }
    }
}

async fn connection_flow(
    conn: &mut GameConnection,
    state: Arc<ServerState>,
) -> Result<(), std::io::Error> {
    // Probe for a legacy ping (0xFE) before consuming anything else.
    let first = conn.read_exact_n(1).await?;
    if first[0] == 0xFE {
        return legacy_ping_flow(conn, state).await;
    }
    // Not a legacy ping: push the byte back for the handshake reader. compact()
    // already drained the consumed byte (read_pos == 0), so re-inserting at 0 puts
    // it back in front of the read position without any index arithmetic.
    conn.pending.insert(0, first[0]);
    // Handshake stage.
    handshake_flow(conn, state).await
}

/// LegacyQueryHandler.channelRead (L23-91).
async fn legacy_ping_flow(
    conn: &mut GameConnection,
    state: Arc<ServerState>,
) -> Result<(), std::io::Error> {
    // Try to read one more byte to distinguish 0xFE-alone vs 0xFE 0x01 ...
    // Vanilla marks the reader index and reads the rest of the datagram; over
    // TCP the legacy ping arrives in one segment. Read whatever else is pending.
    let mut extra = Vec::new();
    if let Ok(b) = tokio::time::timeout(
        std::time::Duration::from_millis(50),
        async {
            let mut buf = [0u8; 64];
            let n = conn.read_stream(&mut buf).await?;
            Ok::<Vec<u8>, std::io::Error>(buf[..n].to_vec())
        },
    )
    .await
    {
        extra = b.unwrap_or_default();
    }
    if extra.is_empty() {
        // version 0: {motd}§{online}§{max}
        let body = format!(
            "{}§{}§{}",
            state.motd(),
            state.player_count(),
            state.max_players
        );
        let mut out = vec![0xFFu8];
        p::legacy_write_string(&mut out, &body);
        conn.write_all_stream(&out).await?;
        conn.flush_stream().await?;
    } else {
        let rest = &extra[0..];
        if rest[0] == 0x01 {
            if rest.len() == 1 {
                let body = version1_response(state);
                let mut out = vec![0xFFu8];
                p::legacy_write_string(&mut out, &body);
                conn.write_all_stream(&out).await?;
                conn.flush_stream().await?;
            } else if let Some(valid) = parse_16_ping(&rest[1..]) {
                if valid {
                    let body = version1_response(state);
                    let mut out = vec![0xFFu8];
                    p::legacy_write_string(&mut out, &body);
                    conn.write_all_stream(&out).await?;
                    conn.flush_stream().await?;
                    return Ok(());
                }
                // 0xFE 0x01 0xFA but invalid 1.6 ping -> not legacy; fall through
                // to normal handshake with all buffered bytes.
                conn.pending.insert(0, 0xFE);
                conn.pending.insert(1, rest[0]);
                conn.read_pos = 0;
                return handshake_flow(conn, state).await;
            } else {
                // 0xFE 0x01 with unparseable payload -> vanilla treats it as a
                // normal connection (re-injects bytes).
                conn.pending.insert(0, 0xFE);
                conn.pending.insert(1, rest[0]);
                for b in &rest[1..] {
                    conn.pending.push(*b);
                }
                conn.read_pos = 0;
                return handshake_flow(conn, state).await;
            }
        } else {
            // 0xFE followed by something else -> normal handshake.
            conn.pending.insert(0, 0xFE);
            for b in rest {
                conn.pending.push(*b);
            }
            conn.read_pos = 0;
            return handshake_flow(conn, state).await;
        }
    }
    Ok(())
}

fn version1_response(state: Arc<ServerState>) -> String {
    // LegacyQueryHandler L122-124
    format!(
        "§1\x00{}\x00{}\x00{}\x00{}\x00{}",
        127,
        VERSION_NAME,
        state.motd(),
        state.player_count(),
        state.max_players
    )
}

/// LegacyQueryHandler.readCustomPayloadPacket (L93-116).
fn parse_16_ping(data: &[u8]) -> Option<bool> {
    if data.len() < 4 || data[0] != 0xFA {
        return Some(false);
    }
    let mut off = 1;
    let channel = p::legacy_read_string(data, &mut off);
    if channel != "MC|Ping" {
        return Some(false);
    }
    if data.len() < off + 2 {
        return Some(false);
    }
    let payload_size = u16::from_be_bytes([data[off], data[off + 1]]) as usize;
    off += 2;
    if data.len() - off != payload_size {
        return Some(false);
    }
    if payload_size < 5 {
        return Some(false);
    }
    let protocol_version = data[off] as i32;
    if protocol_version < 73 {
        return Some(false);
    }
    off += 1;
    let mut soff = off;
    let _server = p::legacy_read_string(data, &mut soff);
    let port_off = soff;
    if port_off + 4 > data.len() {
        return Some(false);
    }
    let port = i32::from_be_bytes([
        data[port_off],
        data[port_off + 1],
        data[port_off + 2],
        data[port_off + 3],
    ]);
    Some(port <= 65535)
}

/// ServerHandshakePacketListenerImpl.handleIntention (L27-55).
async fn handshake_flow(
    conn: &mut GameConnection,
    state: Arc<ServerState>,
) -> Result<(), std::io::Error> {
    let packet = match conn.read_packet_plain().await? {
        Some(p) => p,
        None => return Ok(()),
    };
    if packet.0 != 0 {
        return Ok(());
    }
    let mut off = 0usize;
    let protocol = p::read_varint(&packet.1, &mut off) as i32;
    let _server_name = p::read_string(&packet.1, &mut off);
    // 26.3 `ServerboundHandshakePacket` = `[varint protocol][string host]
    // [u16 port][varint intention]`.  E90: this parser used to jump straight to
    // the intention, so every client that sent the vanilla four-field form had
    // its port's first byte read as the intention (100 for 25765) and the
    // connection was dropped without a packet.  Older in-repo probes omit the
    // port; disambiguate by requiring the vanilla layout to consume the buffer
    // exactly and yield a sane intention.
    let rest = &packet.1[off.min(packet.1.len())..];
    let intention = if rest.len() >= 3 {
        let mut o = 2usize; // skip the u16 port
        let cand = p::read_varint(rest, &mut o);
        if o == rest.len() && cand <= 3 {
            cand as u32
        } else {
            let mut o2 = 0usize;
            p::read_varint(rest, &mut o2) as u32
        }
    } else {
        let mut o2 = 0usize;
        p::read_varint(rest, &mut o2) as u32
    };
    match intention {
        // Vanilla `ServerboundHandshakePacket.Intention`: 1 = STATUS,
        // 2 = LOGIN, 3 = TRANSFER (E90: the mapping used to be 0/1/2).
        1 => {
            // STATUS
            if state.replies_to_status() {
                status_stage(conn, state).await?;
            } else {
                // disconnect with "disconnect.ignoring_status_request"
                let mut reason = Vec::new();
                p::write_string(&mut reason, "disconnect.ignoring_status_request");
                conn.write_packet_plain(0, &reason).await?;
            }
            Ok(())
        }
        2 | 3 => {
            // LOGIN / TRANSFER
            if intention == 3 && !state.accepts_transfers() {
                let mut body = Vec::new();
                p::write_string(&mut body, "multiplayer.disconnect.transfers_disabled");
                conn.write_packet_plain(0, &body).await?;
                return Ok(());
            }
            if protocol != PROTOCOL_VERSION {
                let reason = if protocol < OUTDATED_CLIENT_THRESHOLD {
                    format!("multiplayer.disconnect.outdated_client,{}", VERSION_NAME)
                } else {
                    format!("multiplayer.disconnect.incompatible,{}", VERSION_NAME)
                };
                let mut body = Vec::new();
                p::write_string(&mut body, &reason);
                conn.write_packet_plain(0, &body).await?;
                return Ok(());
            }
            login_stage(conn, state).await
        }
        _ => {
            // invalid intention -> vanilla throws UnsupportedOperationException
            Ok(())
        }
    }
}

/// ServerStatusPacketListenerImpl (L35-48).
async fn status_stage(conn: &mut GameConnection, state: Arc<ServerState>) -> Result<(), std::io::Error> {
    let packet = match conn.read_packet_plain().await? {
        Some(p) => p,
        None => return Ok(()),
    };
    match packet.0 {
        0 => {
            // status request -> JSON response (one-shot)
            let favicon = load_favicon();
            let json = state.status_json(favicon.as_deref());
            let mut body = Vec::new();
            p::write_string(&mut body, &json);
            conn.write_packet_plain(0, &body).await?;
            // wait for the follow-up ping (or a second status request)
            if let Some(next) = conn.read_packet_plain().await? {
                match next.0 {
                    0 => {
                        // second status request -> "multiplayer.status.request_handled"
                        let mut reason = Vec::new();
                        p::write_string(&mut reason, "multiplayer.status.request_handled");
                        conn.write_packet_plain(0, &reason).await?;
                    }
                    1 => {
                        // ping time is a raw int64 (8 bytes), not a varint
                        let t = i64::from_le_bytes(next.1[..8].try_into().unwrap());
                        conn.write_packet_plain(1, &t.to_le_bytes()).await?;
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        1 => {
            // ping without prior status request -> pong then disconnect
            // ping time is a raw int64 (8 bytes), not a varint
            let t = i64::from_le_bytes(packet.1[..8].try_into().unwrap());
            conn.write_packet_plain(1, &t.to_le_bytes()).await?;
            Ok(())
        }
        _ => Ok(()),
    }
}

fn load_favicon() -> Option<String> {
    let path = std::path::Path::new("server-icon.png");
    if !path.is_file() {
        return None;
    }
    use std::io::Read;
    let mut f = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes).ok()?;
    if bytes.len() < 24 {
        return None;
    }
    let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if w != 64 || h != 64 {
        return None;
    }
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Some(format!("data:image/png;base64,{}", b64))
}

/// ServerLoginPacketListenerImpl (L130-256).
async fn login_stage(conn: &mut GameConnection, state: Arc<ServerState>) -> Result<(), std::io::Error> {
    let packet = match conn.read_packet_plain().await? {
        Some(p) => p,
        None => return Ok(()),
    };
    if packet.0 != 0 {
        return Ok(());
    }
    let Some((name, _client_profile_uuid)) = decode_login_hello(&packet.1) else {
        return Ok(());
    };
    let threshold = state.compression_threshold();
    let profile_uuid;

    if state.online_mode() {
        // encryption handshake: ClientboundHelloPacket id 0x01
        let challenge = crypt::random_int32_le();
        let public_key = crypt::public_key_der(&state.rsa_public);
        let body = component_core::login_crypto::encode_hello(&component_core::login_crypto::Hello {
            server_id: "", public_key: &public_key, challenge: &challenge, should_authenticate: true,
        }).map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("encryption hello: {error:?}")))?;
        conn.write_packet_plain(1, &body).await?;

        // ServerboundKeyPacket id 0x01
        let packet = match conn.read_packet_plain().await? {
            Some(p) => p,
            None => return Ok(()),
        };
        if packet.0 != 1 {
            return Ok(());
        }
        let shared = match crypt::login_shared_secret(&state.rsa_private, &packet.1, &challenge) {
            Some(k) => k,
            None => return Ok(()),
        };
        // switch the connection to encrypted mode (keystream-aligned ciphers)
        let enc = Cfb8::new_encryptor(&shared);
        let dec = Cfb8::new_decryptor(&shared);
        conn.enc = Some(enc);
        conn.dec = Some(dec);
        let digest_hex = crypt::session_digest("", &shared, &public_key);
        let ip = if state
            .properties
            .get("prevent-proxy-connections")
            .map(|v| v == "true")
            .unwrap_or(false)
        {
            Some(conn.peer_addr()?.ip().to_string())
        } else {
            None
        };
        if conn.is_shutdown() {
            return Err(GameConnection::shutdown_error());
        }
        let verification = if let Some(receiver) = conn.shutdown_rx.as_mut() {
            tokio::select! {
                biased;
                _ = receiver.changed() => return Err(GameConnection::shutdown_error()),
                result = crate::mojang_session::session_check(&name, &digest_hex, ip.as_deref()) => result,
            }
        } else {
            crate::mojang_session::session_check(&name, &digest_hex, ip.as_deref()).await
        };
        let verified = match verification {
            Ok(p) => p,
            Err(crate::mojang_session::SessionError::Unverified) => {
                eprintln!("Username '{}' tried to join with an invalid session", name);
                disconnect_encrypted(conn, "multiplayer.disconnect.unverified_username").await?;
                return Ok(());
            }
            Err(crate::mojang_session::SessionError::Unavailable) => {
                eprintln!("Couldn't verify username because servers are unavailable");
                disconnect_encrypted(conn, "multiplayer.disconnect.authservers_down").await?;
                return Ok(());
            }
        };
        profile_uuid = verified.uuid;
        if !pre_login_admission(conn, &state, profile_uuid).await? {
            return Ok(());
        }
        // compression (id 0x03) then finished (id 0x02), both encrypted
        if threshold >= 0 {
            let mut comp = Vec::new();
            p::write_varint(&mut comp, threshold as u32);
            conn.write_packet_plain(3, &comp).await?;
            conn.threshold = threshold;
            conn.compressed = true;
        }
        let mut finished = Vec::new();
        finished.extend_from_slice(&profile_uuid);
        p::write_string(&mut finished, &name);
        p::write_varint(&mut finished, 0);
        finished.extend_from_slice(&state.session_id);
        conn.write_packet_plain(2, &finished).await?;
        // LoginFinished moves Native to PROTOCOL_SWITCHING; the next packet
        // must be the unit login acknowledgement (id 3) before configuration.
        if !is_login_ack_packet(conn.read_packet_encrypted().await?) {
            return Ok(());
        }
    } else {
        // offline: compression (0x03) then finished (0x02)
        profile_uuid = crypt::offline_player_uuid(&name);
        if !pre_login_admission(conn, &state, profile_uuid).await? {
            return Ok(());
        }
        if threshold >= 0 {
            let mut comp = Vec::new();
            p::write_varint(&mut comp, threshold as u32);
            conn.write_packet_plain(3, &comp).await?;
            conn.threshold = threshold;
            conn.compressed = true;
        }
        let mut finished = Vec::new();
        finished.extend_from_slice(&profile_uuid);
        p::write_string(&mut finished, &name);
        p::write_varint(&mut finished, 0);
        finished.extend_from_slice(&state.session_id);
        conn.write_packet_plain(2, &finished).await?;
        if !is_login_ack_packet(conn.read_packet_plain().await?) {
            return Ok(());
        }
    }
    // An unavailable configuration epoch must fail before registering a player.
    state.registry_snapshot.as_ref().map_err(|error|std::io::Error::new(std::io::ErrorKind::InvalidData,error.clone()))?;
    let player_key = player_key(&name);
    let mut lease = state.new_player_session(profile_uuid, player_key);
    let profile = crate::server::GameProfile { uuid: profile_uuid, name: name.clone() };
    // Configuration and playerdata preparation remain connection-local until
    // Native's final duplicate/capacity gate accepts the finish packet.
    let result = configuration_stage(
        conn,
        state.clone(),
        player_key,
        &name,
        profile_uuid,
        &profile,
        &mut lease,
    ).await;
    let cleanup = state.finish_player_session(&lease, |world, active| {
        let viewers: Vec<u64> = if active {
            world.player_entity_ids.keys().copied().filter(|key| *key != player_key).collect()
        } else {
            Vec::new()
        };
        world.leave_player_session(player_key, lease.token, active).map(|cleanup| {
            if active {
                let uuid = u128::from_be_bytes(lease.uuid);
                let payload = crate::game_packets_extra::encode_player_info_remove(&[uuid]);
                for viewer in viewers {
                    world.send_to(viewer, crate::game_packets_data::CB_PLAYER_INFO_REMOVE, payload.clone());
                }
            }
            if let Some(id) = cleanup.removed_entity {
                let mut payload = Vec::new();
                p::write_varint(&mut payload, 1);
                p::write_varint(&mut payload, id);
                world.broadcast(CB_REMOVE_ENTITIES, payload);
            }
            cleanup
        })
    });
    if let Some(Some(cleanup)) = cleanup {
        if let Some(error) = cleanup.save_error {
            eprintln!("[player-save] component save failed for {player_key}: {error}");
            conn.cleanup_error = Some(format!("player component save failed for {player_key}: {error}"));
        }
    }
    result
}

/// Consume the one-byte 26.3 `Input` flags from SB_PLAYER_INPUT. The shift bit
/// is retained as input state for every player; it is not itself a pose update.
fn handle_player_input_payload(
    world: &mut crate::block_interaction::BlockWorld,
    player_key: u64,
    payload: &[u8],
    client_loaded: bool,
) -> Result<(), std::io::Error> {
    if payload.len() != 1 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid SB_PLAYER_INPUT payload length",
        ));
    }
    let shift = payload[0] & 0x20 != 0;
    if client_loaded {
        world.set_player_shift_key_down(player_key, shift);
    }
    if shift {
        if let Some(cart) = world.cart_ridden_by(player_key) {
            world.dismount_minecart(cart, player_key);
            if let Some(pos) = world.minecart_pos(cart) {
                world.set_player_pos(player_key, pos);
                let pkt = crate::game_packets_extra::encode_set_passengers(cart, &[]);
                world.broadcast_entity(
                    crate::game_packets_data::CB_SET_PASSENGERS,
                    pkt,
                    pos,
                    entity_range(crate::minecart::minecart_entity_type_id()),
                );
            }
        }
    }
    Ok(())
}

/// ServerConfigurationPacketListenerImpl.startConfiguration (L65-78) approximation.
async fn configuration_stage(
    conn: &mut GameConnection,
    state: Arc<ServerState>,
    player_key: u64,
    player_name: &str,
    player_uuid: [u8; 16],
    profile: &crate::server::GameProfile,
    lease: &mut crate::session::PlayerSessionLease,
) -> Result<(), std::io::Error> {
    // S3 (E57): `spawn-monsters` / difficulty gate for the natural-spawn
    // categories (`ServerLevel.spawnEnemies`, L1719).
    let difficulty = state
        .properties
        .get("difficulty")
        .cloned()
        .unwrap_or_else(|| "easy".to_string());
    let spawn_enemies = difficulty != "peaceful";
    // BrandPayload "minecraft:brand" = "vanilla" (custom payload, config id 0x01).
    // Format: channel (varint string) + payload (varint string).
    let mut cp = Vec::new();
    p::write_string(&mut cp, "minecraft:brand");
    p::write_string(&mut cp, "vanilla");
    conn.write_packet_plain(1, &cp).await?;
    // 26.3 vanilla worlds enable the `minecraft:vanilla` feature flag.
    let features = crate::configuration_packets::VANILLA_ENABLED_FEATURES
        .iter()
        .map(|feature| (*feature).to_string())
        .collect::<Vec<_>>();
    let feats = crate::configuration_packets::encode_update_enabled_features(&features);
    conn.write_packet_plain(0x0D, &feats).await?;
    // The selected built-in data pack advertises KnownPack(minecraft, core, 26.3).
    let packs = crate::configuration_packets::encode_select_known_packs(&[
        crate::configuration_packets::KnownPack::vanilla(
            crate::configuration_packets::VANILLA_CORE_PACK_ID,
            VERSION_NAME,
        ),
    ]);
    conn.write_packet_plain(0x0F, &packs).await?;
    // Replay the same immutable bytes that established the world's reference
    // context at startup. A later filesystem edit cannot rebind one peer.
    let snapshot=state.registry_snapshot.as_ref().map_err(|error|std::io::Error::new(std::io::ErrorKind::InvalidData,error.clone()))?;
    for payload in &snapshot.packets{conn.write_packet_plain(0x07,payload.as_ref()).await?;}
    if !snapshot.legacy{println!("[registry] replayed {} registry_data packets (epoch {:08x})",snapshot.packets.len(),snapshot.wire_crc32c);}
    if let Some(tags)=&snapshot.tags{conn.write_packet_plain(0x0E,tags.as_ref()).await?;println!("[registry] replayed update_tags ({} bytes)",tags.len());}
    // Native PrepareSpawnTask starts after earlier configuration tasks and
    // reads playerdata before JoinWorldTask sends finish_configuration. Keep
    // the snapshot local until final admission; it must not touch World maps.
    let prepared_result = {
        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
        world.prepare_player_session_state(player_uuid, player_name)
    };
    let prepared = match prepared_result {
        Ok(prepared) => prepared,
        Err(error) => {
            let payload = crate::game_packets_extra::encode_disconnect(&format!("Player data cannot be safely loaded: {error}"));
            conn.write_packet_plain(CONFIG_CB_DISCONNECT, &payload).await?;
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, error));
        }
    };
    if let Err(error) = player_dimension_configuration_preflight(prepared.dimension) {
        let payload = crate::game_packets_extra::encode_disconnect(&error);
        conn.write_packet_plain(CONFIG_CB_DISCONNECT, &payload).await?;
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, error));
    }
    if let Err(error) = lease.bind_prepared_dimension(prepared.dimension) {
        let payload = crate::game_packets_extra::encode_disconnect(&error);
        conn.write_packet_plain(CONFIG_CB_DISCONNECT, &payload).await?;
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, error));
    }
    let mut prepared_player = Some(prepared);
    // `ServerResourcePackConfigurationTask`: push the configured pack before
    // `finish_configuration`, so a required pack is accepted or declined while
    // the connection is still in the configuration phase.
    let resource_pack = crate::resource_pack::server_pack_info(&state.properties);
    if let Some(info) = &resource_pack {
        let payload = crate::resource_pack::encode_push(info);
        conn.write_packet_plain(CB_RESOURCE_PACK_PUSH, &payload).await?;
    }
    // E90: vanilla `ServerConfigurationPacketListenerImpl` ends the configuration
    // phase by sending `ClientboundFinishConfigurationPacket` (config id 3) and
    // *then* waiting for the client's `ServerboundFinishConfigurationPacket`.
    // This used to be reply-only, which deadlocked every client that follows the
    // vanilla order (our own Rust client included).
    conn.write_packet_plain(CONFIG_CB_FINISH_CONFIGURATION, &[]).await?;
    // Keepalive loop over the encrypted/plain channel until the client
    // disconnects or the server stops (documented boundary: full registry sync
    // requires the vanilla datapack, see FINDINGS_LEDGER.md E9).
    //
    // L6 hook: `ServerboundFinishConfigurationPacket` is the 4th declaration
    // in ConfigurationProtocols.SERVERBOUND (id 3). On receipt the vanilla
    // server answers with clientbound `finish_configuration` (id 3, unit)
    // and switches to the game phase. We then stream one generated chunk.
    // L6 hook: `ServerboundFinishConfigurationPacket` is the 4th declaration
    // in ConfigurationProtocols.SERVERBOUND (id 3). On receipt the vanilla
    // server answers with clientbound `finish_configuration` (id 3, unit)
    // and switches to the game phase. We then stream one generated chunk.
    // This path is opt-in: the frozen L1 protocol tests never send id 3 in
    // the configuration phase, so their byte surface is unchanged.
    //
    // T4 (E44): the game phase is a real 20 TPS loop driving a simulation
    // entity (a walking zombie) + a closed-loop player. The chunk batch is
    // sent first (L6), then the entity appears and walks at 20 ticks/sec;
    // incoming `move_player_*` packets are decoded, integrated, and fed back
    // as a `teleport_entity` self-correction when the integrated position
    // drifts past the 0.05 tolerance (the server's canonical self-correction).
    let mut last_ka = std::time::Instant::now();
    let keep_alive_state = Arc::new(std::sync::Mutex::new({
        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
        crate::session::KeepAliveState::new(
            keepalive_now_ms(), world.player_latency_ms(player_key) as i32,
        )
    }));
    // Diagnostic-only mirror of the outstanding challenge. The protocol state
    // remains authoritative; this value is used solely to explain timeout
    // branches when MC_E153_TRACE is enabled.
    let trace_keepalive = std::env::var_os("MC_E153_TRACE").is_some();
    let trace_pending_keepalive = Arc::new(std::sync::Mutex::new(None::<i64>));
    let latency_update = Arc::new(std::sync::atomic::AtomicI32::new(-1));
    let mut previous_loop_start = trace_keepalive.then(std::time::Instant::now);
    let mut game_entered = false;
    let mut last_command_level: Option<Option<u8>> = None;
    let mut player_entity_id: Option<u32> = None;
    let mut sim_player: Option<crate::simulation::SimPlayer> = None;
    // S1 (E55): per-player block interaction runtime (dig/place/drop).
    // E70: bound to this player so the runtime can read the selected hotbar
    // stack (dig speed / tool tier / placement consumption) from the world.
    let mut interaction = {
        let mut it = crate::block_interaction::PlayerInteraction::new();
        it.player_key = Some(player_key);
        it
    };
    // P2 (E64): the chunk view this connection has already received. The
    // initial two batches stream exactly `view_for((0,0), 2)` = 25 chunks.
    let mut sent_chunks: std::collections::BTreeSet<(i32, i32)> =
        std::collections::BTreeSet::new();
    let mut view_center: Option<(i32, i32)> = None;
    let mut chunk_generation: Option<ChunkGenerationTask> = None;
    let mut chat_session = crate::chat_input::Session::new();
    // E73: the vitals this connection has already been told about (`None` until
    // the first sync, so a returning player's restored state is pushed).
    let mut last_sent_vitals: Option<crate::vitals::Vitals> = None;
    // E76: 每 20 tick（1 s）发一次空 map 的 set_time（原版 `tickCount % 20`）。
    let mut last_time_sync = std::time::Instant::now();
    // E141: CB 30 `debug_sample`（TICK_TIME）的 1 s 采样计时。
    let mut last_debug_sample = std::time::Instant::now();
    // Native listener state is connection-local and starts with its 60-tick
    // client-load timeout even though the protocol phase is already PLAY.
    let mut movement_session = crate::session::MovementSessionState::new();
    loop {
        if let Some(previous) = previous_loop_start {
            let loop_start = std::time::Instant::now();
            let gap = loop_start.duration_since(previous);
            let gap_ms = gap.as_millis();
            if e153_slow_duration(gap) {
                e153_trace(
                    "connection_loop_slow",
                    format!("mono_ms={} gap_ms={} threshold_ms=250 phase={}",
                        keepalive_now_ms(), gap_ms, if game_entered { "play" } else { "configuration" }),
                );
            }
            previous_loop_start = Some(loop_start);
        }
        if let Some(kick_reason) = lease.take_kick() {
            let reason_key = match kick_reason {
                crate::session::SessionKickReason::DuplicateLogin => "multiplayer.disconnect.duplicate_login",
                crate::session::SessionKickReason::Whitelist => "multiplayer.disconnect.not_whitelisted",
            };
            let reason = crate::game_packets_extra::encode_translatable_disconnect(reason_key);
            let _ = conn.write_packet_plain(CB_DISCONNECT, &reason).await;
            break;
        }
        if state.stop_requested.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        let received_latency = latency_update.swap(-1, std::sync::atomic::Ordering::AcqRel);
        if received_latency >= 0 {
            state.world.lock().unwrap_or_else(|e| e.into_inner())
                .set_player_latency_ms(player_key, received_latency as u32);
        }
        let keepalive_tick_ms = keepalive_now_ms();
        let keepalive_tick = keep_alive_state.lock().unwrap_or_else(|e| e.into_inner())
            .tick(keepalive_tick_ms, false);
        match keepalive_tick {
            crate::session::KeepAliveTick::Send(challenge) => {
                *trace_pending_keepalive.lock().unwrap_or_else(|e| e.into_inner()) = Some(challenge);
                let send_started = trace_keepalive.then(std::time::Instant::now);
                let (packet_id, payload) = keepalive_packet_for_phase(game_entered, challenge);
                if conn.write_packet_plain(packet_id, &payload).await.is_err() {
                    e153_trace("keepalive_send", format!(
                        "mono_ms={} challenge_ms={} result=write_failed write_ms={:?} phase={}",
                        keepalive_now_ms(), challenge,
                        send_started.map(|started| started.elapsed().as_millis()),
                        if game_entered { "play" } else { "configuration" }));
                    break;
                }
                e153_trace(
                    "keepalive_send",
                    format!("mono_ms={} challenge_ms={} result=sent write_ms={:?} phase={} interval_ms={}",
                        keepalive_now_ms(), challenge,
                        send_started.map(|started| started.elapsed().as_millis()),
                        if game_entered { "play" } else { "configuration" },
                        crate::session::KeepAliveState::INTERVAL_MS),
                );
            }
            crate::session::KeepAliveTick::Disconnect => {
                let pending = *trace_pending_keepalive.lock().unwrap_or_else(|e| e.into_inner());
                let pending_age_ms = pending
                    .map(|sent| keepalive_tick_ms.saturating_sub(sent));
                e153_trace(
                    "keepalive_timeout",
                    format!("mono_ms={} branch=tick_pending pending={} pending_age_ms={:?} threshold_ms={} phase={}",
                        keepalive_tick_ms, pending.is_some(), pending_age_ms,
                        crate::session::KeepAliveState::INTERVAL_MS,
                        if game_entered { "play" } else { "configuration" }),
                );
                let reason = crate::game_packets_extra::encode_translatable_disconnect("disconnect.timeout");
                let packet_id = if game_entered { CB_DISCONNECT } else { CONFIG_CB_DISCONNECT };
                let _ = conn.write_packet_plain(packet_id, &reason).await;
                break;
            }
            crate::session::KeepAliveTick::Wait => {}
        }
        if let Some(error)=state.world.lock().unwrap_or_else(|e|e.into_inner()).component_storage_error.clone(){return Err(std::io::Error::new(std::io::ErrorKind::InvalidData,error));}
        if game_entered {
            // Connection-side 20 TPS flush. World simulation is advanced by the
            // unique `run_world_ticker`; this loop only performs per-connection
            // interaction, visibility, chunk-view and inventory/menu sync.
            if last_ka.elapsed().as_millis() >= 50 {
                last_ka = std::time::Instant::now();
                let flush_started = trace_keepalive.then(std::time::Instant::now);
                movement_session.tick();
                let operator_level = conn.operator_level(&state, &player_uuid);
                if last_command_level != Some(operator_level) {
                    if let Some(entity_id) = player_entity_id {
                        let permission = crate::death::encode_entity_event(entity_id as i32, 24 + operator_level.unwrap_or(0).min(4));
                        conn.write_packet_plain(CB_ENTITY_EVENT, &permission).await?;
                        conn.write_packet_plain(crate::game_packets_data::CB_COMMANDS, &session_command_tree(operator_level)).await?;
                        last_command_level = Some(operator_level);
                    }
                }
                // E150: 补发进入视图的既有实体要在本 tick 的实体/掉落物更新之前处理，
                // 让重入时序稳定；精确 chunk watcher 由上一轮 chunk 同步发布。
                {
                    let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    queue_entity_tracking(&mut world, player_key);
                }
                // S1: advance the block-interaction runtime (dig progress +
                // coalesced ack flush), then emit the effects on the wire.
                let effects = {
                    let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    if world.player_dimension(player_key) != crate::storage::DimensionKey::Overworld {
                        interaction.cancel_pending_block_break();
                    }
                    interaction.creative = world
                        .player_vitals(player_key)
                        .unwrap_or_default()
                        .game_mode
                        == crate::vitals::GameMode::Creative;
                    interaction.tick(&mut world)
                };
                send_effects(conn, &state, player_key, &effects).await;
                // E142: 航点（CB 141）—— 其他玩家的 locator bar 标记。
                let waypoint_payloads = {
                    let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    world.sync_waypoints_for(player_key)
                };
                for payload in waypoint_payloads {
                    let _ = conn
                        .write_packet_plain(crate::game_packets_data::CB_WAYPOINT, &payload)
                        .await;
                }
                // E78: `rotate` debug command -> CB 69 on this connection.
                let rotation = {
                    let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    world.take_rotation()
                };
                if let Some((yaw, pitch)) = rotation {
                    let payload = crate::session::encode_player_rotation(yaw, false, pitch, false);
                    let _ = conn.write_packet_plain(CB_PLAYER_ROTATION, &payload).await;
                }
                // E141: `dedicated_server_tick_time` 订阅者每 20 tick 收一条
                // CB 30 `debug_sample`。完整 tick 的墙钟由唯一 ticker 推进。
                if last_debug_sample.elapsed().as_millis() >= 1000 {
                    let elapsed = last_debug_sample.elapsed();
                    last_debug_sample = std::time::Instant::now();
                    let subscribed = {
                        let w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        w.debug_subscribed(
                            player_key,
                            crate::debug_sub::SUB_DEDICATED_SERVER_TICK_TIME,
                        )
                    };
                    if subscribed {
                        let full = (elapsed.as_nanos() as i64) / 20;
                        let idle = (50_000_000i64 - full).max(0);
                        let sample = [full, full, 0, idle];
                        let payload = crate::debug_sub::encode_debug_sample(&sample, 0);
                        let _ = conn
                            .write_packet_plain(crate::game_packets_data::CB_DEBUG_SAMPLE, &payload)
                            .await;
                    }
                }
                // P2 (E64): ChunkMap.move() — stream the chunks that entered
                // the player's tracking view and forget those that left.
                let mut dimension = state.player_session_dimension(lease).ok_or_else(||
                    std::io::Error::other("player session lost dimension ownership before chunk streaming"))?;
                // `Entity.handlePortal` completed a transition: perform the
                // dimension move before this tick's chunk view is computed.
                if let Some(request) = {
                    let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    world.pending_dimension_travel.remove(&player_key)
                } {
                    perform_dimension_travel(
                        conn, &state, lease, player_key, dimension, request,
                        &mut sent_chunks, &mut view_center, &mut chunk_generation,
                        &mut movement_session, &mut sim_player,
                    ).await?;
                    dimension = state.player_session_dimension(lease).ok_or_else(||
                        std::io::Error::other("player session lost dimension ownership after transfer"))?;
                }
                sync_chunk_view(
                    conn,
                    &state,
                    player_key,
                    dimension,
                    &mut sent_chunks,
                    &mut view_center,
                    &mut chunk_generation,
                )
                .await?;
                flush_player_teleport_intents(
                    conn, &state, player_key, &mut movement_session, &mut sim_player,
                ).await?;
                // Native marks the client unloaded after a death until the
                // serverbound respawn action; keep that timer on the connection.
                {
                    let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    if world.player_vitals(player_key).is_some_and(|v| v.is_dead()) {
                        movement_session.mark_client_unloaded_after_death();
                    }
                }
                sync_vitals(conn, &state, player_key, &mut last_sent_vitals).await;
                sync_inventory(conn, &state, player_key).await;
                sync_menu_slot_changes(conn, &state, player_key).await;
                sync_furnace_data(conn, &state, player_key).await;
                sync_brewing_data(conn, &state, player_key).await;
                if let Some(started) = flush_started {
                    let elapsed = started.elapsed();
                    if e153_slow_duration(elapsed) {
                        e153_trace(
                            "connection_flush_slow",
                            format!("mono_ms={} elapsed_ms={} threshold_ms=250", keepalive_now_ms(), elapsed.as_millis()),
                        );
                    }
                }
            }
            // Drain the unique ticker's ordered broadcast log every loop
            // iteration so a burst of step packets does not wait for the next
            // 50 ms connection flush and never accumulates on idle worlds.
            flush_world_broadcasts(conn, &state, player_key).await?;
        }
        // wait for a client packet with a short timeout to keep the tick loop
        // advancing even when the client is idle.
        match tokio::time::timeout(
            std::time::Duration::from_millis(20),
            read_one(conn),
        )
        .await
        {
            Ok(Ok(Some((0, payload)))) if !game_entered => {
                // ConfigurationProtocols serverbound 0 is client_information;
                // the PLAY id-14 path below cannot see this packet.
                if let Some(info) = crate::client_info::decode_client_information(&payload) {
                    state.world.lock().unwrap_or_else(|e| e.into_inner())
                        .set_client_information(player_key, info);
                }
            }
            Ok(Ok(Some((CONFIG_SB_KEEP_ALIVE, payload)))) if !game_entered => {
                let Some(challenge) = crate::session::decode_keep_alive_response(&payload) else {
                    e153_trace("keepalive_response", format!(
                        "mono_ms={} result=malformed phase=configuration payload_len={}",
                        keepalive_now_ms(), payload.len()));
                    break;
                };
                let now_ms = keepalive_now_ms();
                let pending = *trace_pending_keepalive.lock().unwrap_or_else(|e| e.into_inner());
                let matched_pending = pending == Some(challenge);
                let response = keep_alive_state.lock().unwrap_or_else(|e| e.into_inner())
                    .receive(now_ms, challenge, false);
                match response {
                    crate::session::KeepAliveResponse::Accepted(latency) => {
                        let rtt_ms = pending
                            .map(|sent| now_ms.saturating_sub(sent));
                        *trace_pending_keepalive.lock().unwrap_or_else(|e| e.into_inner()) = None;
                        e153_trace("keepalive_response", format!(
                            "mono_ms={} result=accepted phase=configuration matched_pending={} rtt_ms={:?}",
                            now_ms, matched_pending, rtt_ms));
                        state.world.lock().unwrap_or_else(|e| e.into_inner())
                            .set_player_latency_ms(player_key, latency as u32);
                    }
                    crate::session::KeepAliveResponse::Disconnect => {
                        let pending_age_ms = pending
                            .map(|sent| now_ms.saturating_sub(sent));
                        e153_trace("keepalive_timeout", format!(
                            "mono_ms={} branch=response_mismatch phase=configuration matched_pending={} pending={} pending_age_ms={:?} payload_len={}",
                            now_ms, matched_pending, pending.is_some(),
                            pending_age_ms, payload.len()));
                        let reason = crate::game_packets_extra::encode_translatable_disconnect("disconnect.timeout");
                        let _ = conn.write_packet_plain(CONFIG_CB_DISCONNECT, &reason).await;
                        break;
                    }
                    crate::session::KeepAliveResponse::IgnoredOwner => {
                        e153_trace("keepalive_response", format!(
                            "mono_ms={} result=ignored_owner phase=configuration payload_len={}",
                            now_ms, payload.len()));
                    }
                }
            }
            // `ServerboundResourcePackPacket`: a required pack that the client
            // declines disconnects during configuration.
            Ok(Ok(Some((CONFIG_SB_RESOURCE_PACK, payload)))) if !game_entered => {
                let Some((_id, action)) = crate::resource_pack::decode_response(&payload) else {
                    continue;
                };
                if crate::resource_pack::decline_is_fatal(resource_pack.as_ref(), action) {
                    let reason = crate::game_packets_extra::encode_translatable_disconnect(
                        "multiplayer.requiredTexturePrompt.disconnect",
                    );
                    let _ = conn.write_packet_plain(CONFIG_CB_DISCONNECT, &reason).await;
                    break;
                }
            }
            Ok(Ok(Some((3, payload)))) if !game_entered && payload.is_empty() => {
                // ServerboundFinishConfigurationPacket → game phase.  The
                // clientbound finish_configuration was already sent when the
                // configuration stage ended (E90).
                // Final admission is Native ordered: duplicate UUID first,
                // then bans/whitelist/IP, then capacity; only the winner commits.
                let prepared = prepared_player.take().expect("one configuration finish per session");
                let peer = conn.peer_addr()?;
                let activation = state.activate_player_session(lease, profile, peer, |world| {
                    world.commit_player_session_state(
                        player_key,
                        lease.token,
                        player_name,
                        player_uuid,
                        prepared,
                    )?;
                    world.register_player_name(player_key, player_name);
                    let player_entity_id = world.join_player_entity(player_key);
                    world.player_uuids.insert(player_key, player_uuid);
                    world.clear_waypoints_for(player_key);
                    // Start receiving world broadcasts only after the player is
                    // admitted and has an entity in the shared World.
                    world.register_broadcast_listener(player_key);
                    queue_team_snapshot(world, player_key);
                    queue_scoreboard_snapshot(world, player_key);
                    world.set_player_tracked_chunks(player_key, &std::collections::BTreeSet::new());
                    let vitals = *world.join_vitals(player_key);
                    let latency = world.player_latency_ms(player_key);
                    Ok((vitals, player_uuid, latency, player_entity_id))
                });
                let (initial_vitals, login_uuid, login_latency, admitted_entity_id) = match activation {
                    Ok(initial) => {
                        initial
                    }
                    Err(crate::server::PlayerActivationError::Admission(error)) => {
                        let packet = match error {
                            crate::session::AdmissionFailure::ServerFull =>
                                crate::game_packets_extra::encode_translatable_disconnect("multiplayer.disconnect.server_full"),
                            crate::session::AdmissionFailure::ServerStopping =>
                                crate::game_packets_extra::encode_translatable_disconnect("multiplayer.disconnect.server_shutdown"),
                            crate::session::AdmissionFailure::DuplicateUuid
                            | crate::session::AdmissionFailure::RuntimeKeyOccupied
                            | crate::session::AdmissionFailure::StaleSession =>
                                crate::game_packets_extra::encode_translatable_disconnect("multiplayer.disconnect.duplicate_login"),
                            crate::session::AdmissionFailure::DimensionNotPrepared
                            | crate::session::AdmissionFailure::UnsupportedPlayerDimension =>
                                crate::game_packets_extra::encode_disconnect("Player dimension is not available for this session."),
                        };
                        let _ = conn.write_packet_plain(CB_DISCONNECT, &packet).await;
                        break;
                    }
                    Err(crate::server::PlayerActivationError::Access(denial)) => {
                        send_login_access_disconnect(conn, &denial, CB_DISCONNECT).await?;
                        break;
                    }
                    Err(crate::server::PlayerActivationError::World(error)) => {
                        eprintln!("player session activation failed for {player_key}: {error}");
                        break;
                    }
                };
                player_entity_id = Some(admitted_entity_id);
                let session_dimension = state.player_session_dimension(lease).ok_or_else(||
                    std::io::Error::other("player session lost dimension ownership before login"))?;
                let login_spawn = {
                    let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    let mut shared_spawn = world.shared_spawn();
                    let restored_pose = world.take_restored_pose(player_key);
                    let placement = select_initial_player_placement(
                        &mut world,
                        &shared_spawn,
                        restored_pose,
                        64,
                    ).map_err(std::io::Error::other)?;
                    if let Some((position, rotation)) = placement {
                        if restored_pose.is_none() {
                            let mut updated = shared_spawn.clone();
                            updated.x = position.0.floor() as i32;
                            updated.y = position.1.floor() as i32;
                            updated.z = position.2.floor() as i32;
                            world.set_shared_spawn(updated.clone());
                            shared_spawn = updated;
                        }
                        let plan = world.worldgen_plan.clone();
                        let hardcore = world.storage.as_ref()
                            .map_or(false, |storage| storage.level.hardcore);
                        let metadata = crate::game_login::SpawnMetadata::for_dimension(&plan, session_dimension);
                        Some((position, rotation, shared_spawn, world.seed as i64, hardcore, metadata))
                    } else {
                        None
                    }
                };
                let Some((mut spawn_pos, mut spawn_rot, shared_spawn, login_seed, hardcore, spawn_metadata)) = login_spawn else {
                    let payload = crate::game_packets_extra::encode_disconnect(
                        "No safe spawn position is available in this world.",
                    );
                    conn.write_packet_plain(crate::game_packets_data::CB_DISCONNECT, &payload)
                        .await?;
                    return Ok(());
                };
                // E45: the vanilla game-phase login first batch, sent before the
                // chunk stream: login (CB 46), set_default_spawn_position (CB 88),
                // player_info_update (CB 66).
                let last_death = state.world.lock().unwrap_or_else(|e| e.into_inner())
                    .death_global_position(player_key);
                let registry=&state.registry_snapshot.as_ref().map_err(|error|std::io::Error::other(error.clone()))?.context;
                let login=crate::game_login::encode_login_for_dimension(
                    admitted_entity_id as i32, login_seed, initial_vitals.game_mode.id(), hardcore, spawn_metadata,
                    last_death.as_ref().map(|(dimension, pos)| (dimension.as_str(), *pos)), session_dimension, registry,
                ).map_err(std::io::Error::other)?;
                conn.write_packet_plain(CB_LOGIN, &login).await?;
                // Vanilla sends PlayerAbilities unconditionally after login, including
                // the all-zero survival abilities the client otherwise assumes.
                let abilities = crate::vitals::encode_player_abilities(&initial_vitals);
                let _ = conn.write_packet_plain(crate::game_packets_data::CB_PLAYER_ABILITIES, &abilities).await;
                let operator_level = conn.operator_level(&state, &player_uuid);
                let permission = crate::death::encode_entity_event(admitted_entity_id as i32, 24 + operator_level.unwrap_or(0).min(4));
                conn.write_packet_plain(CB_ENTITY_EVENT, &permission).await?;
                let commands = session_command_tree(operator_level);
                conn.write_packet_plain(crate::game_packets_data::CB_COMMANDS, &commands).await?;
                last_command_level = Some(operator_level);
                let default_spawn_packet =
                    crate::game_login::encode_set_default_spawn_position(&shared_spawn);
                let _ = conn
                    .write_packet_plain(CB_SET_DEFAULT_SPAWN_POSITION, &default_spawn_packet)
                    .await;
                let player_info = encode_self_player_info(
                    login_uuid, player_name, initial_vitals.game_mode.id() as u32, login_latency,
                );
                let _ = conn.write_packet_plain(CB_PLAYER_INFO_UPDATE, &player_info).await;
                // R07.0: the player's inventory/state must exist *before* the
                // chunk batch is streamed. Probes (and vanilla clients) treat
                // CHUNK_BATCH_FINISHED as the join-ready signal and immediately
                // issue RCON commands (gamerule/hurt/respawn) that operate on
                // `world.inventories`. Previously `join_inventory` ran only
                // *after* send_chunk_batch, so a fast RCON command could land
                // in the window where `inventories` was still empty and get
                // "No player is online" under load. Creating it early is
                // idempotent — the restored-inventory block below reuses it.
                {
                    let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    world.join_inventory(player_key);
                }
                let (known_recipes, highlighted_recipes, recipe_book_settings) = {
                    let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    world.recipe_book_state(player_key)
                };
                // Vanilla ServerRecipeBook#sendInitialRecipeBook sends the
                // settings and a replace=true full snapshot for every player,
                // including a fresh book with no known recipes.
                let settings = crate::game_packets_extra::encode_recipe_book_settings(
                    recipe_book_settings[0],
                    recipe_book_settings[1],
                    recipe_book_settings[2],
                    recipe_book_settings[3],
                    recipe_book_settings[4],
                    recipe_book_settings[5],
                    recipe_book_settings[6],
                    recipe_book_settings[7],
                );
                let _ = conn
                    .write_packet_plain(crate::game_packets_data::CB_RECIPE_BOOK_SETTINGS, &settings)
                    .await;
                let recipes = encode_cooking_recipe_book_state(
                    &known_recipes,
                    &highlighted_recipes,
                );
                let _ = conn
                    .write_packet_plain(crate::game_packets_data::CB_RECIPE_BOOK_ADD, &recipes)
                    .await;
                let dimension = state.player_session_dimension(lease).ok_or_else(||
                    std::io::Error::other("player session lost dimension ownership before initial chunks"))?;
                let initial_center = crate::chunk_streaming::chunk_center_of(spawn_pos);
                send_chunk_batch(conn, &state, player_key, dimension, initial_center).await?;
                // Publish only the successfully delivered view, at the actual restored/spawn position.
                sent_chunks = crate::chunk_streaming::view_for(initial_center, crate::chunk_streaming::VIEW_RADIUS);
                view_center = Some(initial_center);
                state.world.lock().unwrap_or_else(|e| e.into_inner()).set_player_tracked_chunks(player_key, &sent_chunks);
                // E66: create the player inventory. The content packet is sent
                // lazily on the first change (see `sync_inventory`), so the
                // join sequence stays byte-identical for the existing probes —
                // a fresh client starts from the same all-empty assumption the
                // vanilla `InventoryMenu` would send anyway.
                // E72: a returning player must actually see the restored
                // hotbar. An empty inventory stays silent (so a first join is
                // byte-identical to pre-E66 behaviour); a non-empty one gets the
                // full `container_set_content`, and a restored selection is
                // pushed because the client starts at slot 0. The guard is
                // dropped before the awaits (the future must stay `Send`).
                let restored: Option<(Vec<u8>, Option<Vec<u8>>)> = {
                    let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    // The filename for `playerdata/<name>.dat`; the inventory
                    // itself is loaded by `join_inventory` on the first join of
                    // this session.
                    world.register_player_name(player_key, player_name);
                    world.join_inventory(player_key);
                    let lenient = world.craft_state(player_key);
                    let empty = lenient.grid.iter().all(|s| s.is_empty())
                        && lenient.result.is_empty()
                        && lenient.carried.is_empty()
                        && world
                            .inventories
                            .get(&player_key)
                            .map(|inv| inv.total_items() == 0)
                            .unwrap_or(true);
                    if empty {
                        // Preserve the pre-R02 behaviour: an empty inventory
                        // sends nothing at join (vanilla `sendInitialData` does,
                        // but several probes assert a silent fresh join). The
                        // first tick must not sneak an empty CB 19 in either.
                        if let Some(inv) = world.inventories.get_mut(&player_key) {
                            inv.dirty = false;
                        }
                        None
                    } else {
                        // R02: the container 0 snapshot must carry the real
                        // crafting grid/result and the authoritative cursor with
                        // the player-menu state id, not just the 36 slots.
                        let content = world.player_menu_content_payload(player_key);
                        let selected = world
                            .inventories
                            .get(&player_key)
                            .map(|inv| inv.selected())
                            .unwrap_or(0);
                        let held = (selected != 0)
                            .then(|| crate::inventory::encode_set_held_slot(selected));
                        Some((content, held))
                    }
                };
                if let Some((content, held)) = restored {
                    let _ = conn.write_packet_plain(CB_CONTAINER_SET_CONTENT, &content).await;
                    if let Some(held) = held {
                        let _ = conn.write_packet_plain(CB_SET_HELD_SLOT, &held).await;
                    }
                }
                // `PlayerList#sendLevelInfo` 的顺序：先 CB 44 完整边界状态，再时钟
                // 同步，最后（下雨时）天气。客户端进服就知道了真实边界。
                {
                    let payload = {
                        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        border_initialize_payload(&world)
                    };
                    let _ = conn
                        .write_packet_plain(crate::game_packets_data::CB_INITIALIZE_BORDER, &payload)
                        .await;
                }
                // E76: 进服发**全量**时钟同步（一个 overworld 条目），对应
                // `PlayerList#placeNewPlayer` 的 `createFullSyncPacket()`。
                {
                    let (clock, network_rate) = {
                        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        (world.clock, world.network_clock_rate())
                    };
                    let payload = crate::worldclock::encode_set_time(
                        clock.game_time,
                        Some((clock.day_time, clock.partial_tick, network_rate)),
                    );
                    let _ = conn.write_packet_plain(CB_SET_TIME, &payload).await;
                    last_time_sync = std::time::Instant::now();
                }
                // `PlayerList#sendLevelInfo`: a player joining while it rains gets
                // START_RAINING plus the current smoothed rain/thunder levels.
                {
                    let (raining, rain_level, thunder_level) = {
                        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        (
                            world.weather.raining,
                            world.weather.rain_level,
                            world.weather.thunder_level,
                        )
                    };
                    for (event, param) in
                        crate::worldclock::join_weather_events(raining, rain_level, thunder_level)
                    {
                        let payload = crate::worldclock::encode_game_event(event, param);
                        let _ = conn.write_packet_plain(CB_GAME_EVENT, &payload).await;
                    }
                }
                // E73: the restored vitals go out with the same rule as the
                // inventory — only when they differ from the client's built-in
                // defaults, so a fresh join stays byte-identical to pre-E73.
                let vitals = {
                    let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    // E74: 存档里是 0 血（上一轮被打死且还没实现 CB 75）→ 先复活，
                    // 否则玩家一进来就是"死的但还能动"。
                    world.join_vitals(player_key); // 先从盘里读一次
                    if world.player_vitals(player_key).map_or(false, |v| v.is_dead()) {
                        world.respawn_player(player_key);
                    }
                    let vitals = *world.join_vitals(player_key);
                    (!vitals.is_client_default()).then(|| {
                        crate::vitals::changed_packets(&crate::vitals::Vitals::default(), &vitals)
                    })
                };
                let joined_vitals = match vitals {
                    Some(packets) => {
                        for (id, payload) in packets {
                            let _ = conn.write_packet_plain(id, &payload).await;
                        }
                        None
                    }
                    None => Some(crate::vitals::Vitals::default()),
                };
                // Seed the change detector: either "already sent" or "client
                // already holds the defaults", both mean the tick must not resend.
                last_sent_vitals = joined_vitals.or_else(|| {
                    let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    world.player_vitals(player_key)
                });
                // E399 (T2): vanilla `PlayerList#placeNewPlayer` always calls
                // `ServerPlayer#teleport(...)` for the initial placement, which
                // sends `ClientboundPlayerPositionPacket` (CB 73) right after the
                // chunk batches. A fresh join previously skipped it and the real
                // 26.3 client then never left `ReceivingLevelScreen`
                // ("Loading terrain..."): `LevelLoadTracker` stays in
                // `WaitingForPlayerChunk` until the camera has a block position
                // and the player section is compiled, which only happens once the
                // position sync arrives. The reference capture (same-version
                // vanilla server, one real client) shows id=73 as the 10th play
                // packet, 61 bytes, teleport id 1.
                // Match Native teleport ordering: resolve the authoritative
                // player pose before queuing the position packet/ack target.
                let spawn_vec = Vec3::new(spawn_pos.0, spawn_pos.1, spawn_pos.2);
                sim_player = Some(crate::simulation::SimPlayer::new(spawn_vec));
                {
                    let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    world.set_player_pos(player_key, spawn_pos);
                    world.set_player_rot(player_key, spawn_rot.0, spawn_rot.1);
                }
                let pending = movement_session.begin_teleport(spawn_pos, spawn_rot.0, spawn_rot.1);
                let payload = crate::death::encode_player_position(
                    pending.teleport_id,
                    spawn_pos,
                    (0.0, 0.0, 0.0),
                    spawn_rot.0,
                    spawn_rot.1,
                    crate::death::RELATIVE_NONE,
                );
                e153_trace("own_position_packet", format!("player={} teleport={} x={:.3} y={:.3} z={:.3} yaw={:.2} pitch={:.2} reason=spawn", player_key, pending.teleport_id, spawn_pos.0, spawn_pos.1, spawn_pos.2, spawn_rot.0, spawn_rot.1));
                let _ = conn.write_packet_plain(CB_PLAYER_POSITION, &payload).await;
                // E399 (T2): `PlayerList#sendLevelInfo` also emits
                // `game_event` (CB 39) with `LEVEL_CHUNKS_LOAD_START` (event 13,
                // param 0). The real 26.3 client only leaves its
                // `WaitingForServer` state on that event
                // (`ClientPacketListener#handleGameEvent` →
                // `LevelLoadTracker#loadingPacketsReceived`), so without it the
                // join screen stops at "Loading terrain..." forever even though
                // every chunk arrived. Reference capture: id=39, 5 bytes,
                // payload `0d 00000000`.
                let _ = conn
                    .write_packet_plain(
                        CB_GAME_EVENT,
                        &crate::worldclock::encode_game_event(13, 0.0),
                    )
                    .await;
                let _ = spawn_rot;
                // Replay the active status snapshot for the re-entering player.
                // The regular tracker excludes the local player by design.
                let own_effects = {
                    let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    world.active_effect_packets(admitted_entity_id)
                };
                for (packet_id, packet) in own_effects {
                    let _ = conn.write_packet_plain(packet_id, &packet).await;
                }
                // E139: `server_data` (MOTD; 26.3 dropped the secure-chat flag).
                let motd = state.motd();
                let _ = conn
                    .write_packet_plain(
                        crate::game_packets_data::CB_SERVER_DATA,
                        &crate::game_packets_extra::encode_server_data(&motd, None),
                    )
                    .await;
                // E139: authoritative contents of the held slot
                // (`RemoteSlotSynchronizer`; the client starts from an empty
                // hotbar, so a restored stack must be pushed explicitly).
                let held_stack = {
                    let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    world
                        .inventories
                        .get(&player_key)
                        .map(|inv| (inv.selected() as u32, inv.slot(inv.selected())))
                };
                if let Some((slot, stack)) = held_stack {
                    let _ = conn
                        .write_packet_plain(
                            crate::game_packets_data::CB_SET_PLAYER_INVENTORY,
                            &crate::game_packets_extra::encode_set_player_inventory(
                                slot, &stack,
                            ),
                        )
                        .await;
                }
                game_entered = true;
                keep_alive_state.lock().unwrap_or_else(|e| e.into_inner()).reset_phase(keepalive_now_ms());
                *trace_pending_keepalive.lock().unwrap_or_else(|e| e.into_inner()) = None;
                conn.start_play_reader(
                    keep_alive_state.clone(),
                    trace_pending_keepalive.clone(),
                    latency_update.clone(),
                )?;
            }
            Ok(Ok(Some((3, _)))) if !game_entered => break,
            Ok(Ok(Some((SB_KEEP_ALIVE, payload)))) if game_entered => {
                let Some(challenge) = crate::session::decode_keep_alive_response(&payload) else {
                    e153_trace("keepalive_response", format!(
                        "mono_ms={} result=malformed phase=play payload_len={}",
                        keepalive_now_ms(), payload.len()));
                    break;
                };
                let now_ms = keepalive_now_ms();
                let pending = *trace_pending_keepalive.lock().unwrap_or_else(|e| e.into_inner());
                let matched_pending = pending == Some(challenge);
                let response = keep_alive_state.lock().unwrap_or_else(|e| e.into_inner())
                    .receive(now_ms, challenge, false);
                match response {
                    crate::session::KeepAliveResponse::Accepted(latency) => {
                        let rtt_ms = pending
                            .map(|sent| now_ms.saturating_sub(sent));
                        *trace_pending_keepalive.lock().unwrap_or_else(|e| e.into_inner()) = None;
                        e153_trace("keepalive_response", format!(
                            "mono_ms={} result=accepted phase=play matched_pending={} rtt_ms={:?}",
                            now_ms, matched_pending, rtt_ms));
                        state.world.lock().unwrap_or_else(|e| e.into_inner())
                            .set_player_latency_ms(player_key, latency as u32);
                    }
                    crate::session::KeepAliveResponse::Disconnect => {
                        let pending_age_ms = pending
                            .map(|sent| now_ms.saturating_sub(sent));
                        e153_trace("keepalive_timeout", format!(
                            "mono_ms={} branch=response_mismatch phase=play matched_pending={} pending={} pending_age_ms={:?} payload_len={}",
                            now_ms, matched_pending, pending.is_some(),
                            pending_age_ms, payload.len()));
                        let reason = crate::game_packets_extra::encode_translatable_disconnect("disconnect.timeout");
                        let _ = conn.write_packet_plain(CB_DISCONNECT, &reason).await;
                        break;
                    }
                    crate::session::KeepAliveResponse::IgnoredOwner => {
                        e153_trace("keepalive_response", format!(
                            "mono_ms={} result=ignored_owner phase=play payload_len={}",
                            now_ms, payload.len()));
                    }
                }
            }
            Ok(Ok(Some((pid, payload)))) if game_entered && (SB_MOVE_PLAYER_POS..=SB_MOVE_PLAYER_STATUS_ONLY).contains(&pid) => {
                // Decode and apply the Native invalid-value contract before
                // touching simulation, rotation, world position, or visibility.
                let report = match decode_move_player(pid, &payload) {
                    Ok(report) => report,
                    Err(error) => {
                        e153_trace("move_rejected", format!("player={} packet={} error={:?}", player_key, pid, error));
                        let reason = crate::game_packets_extra::encode_translatable_disconnect(
                            "multiplayer.disconnect.invalid_player_movement",
                        );
                        // A failed disconnect write must still reach the common
                        // save/leave cleanup below the receive loop.
                        let _ = conn.write_packet_plain(CB_DISCONNECT, &reason).await;
                        break;
                    }
                };
                if report.position.is_some() && !movement_session.receive_position() {
                    let reason = crate::game_packets_extra::encode_translatable_disconnect(
                        "multiplayer.disconnect.invalid_player_movement",
                    );
                    let _ = conn.write_packet_plain(CB_DISCONNECT, &reason).await;
                    break;
                }
                // `game_entered` only identifies the packet phase. Native also
                // waits for the per-listener 60-tick client-load timer or the
                // explicit SB_PLAYER_LOADED signal.
                if !movement_session.has_client_loaded() {
                    continue;
                }
                let current_rotation = {
                    let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    world.player_rot.get(&player_key).copied().unwrap_or((0.0, 0.0))
                };
                if let Some(resend) = movement_session.update_awaiting_teleport(
                    current_rotation.0,
                    current_rotation.1,
                ) {
                    if let Some(resend) = resend {
                        let payload = crate::death::encode_player_position(
                            resend.teleport_id,
                            resend.target,
                            (0.0, 0.0, 0.0),
                            resend.yaw,
                            resend.pitch,
                            crate::death::RELATIVE_NONE,
                        );
                        let _ = conn.write_packet_plain(CB_PLAYER_POSITION, &payload).await;
                    }
                    // Native still applies the incoming yaw/pitch while a
                    // position teleport is pending, but never its position.
                    if let Some((yaw, pitch)) = report.rotation {
                        let yaw = crate::movement_packets::wrap_native_rotation(yaw);
                        let pitch = crate::movement_packets::wrap_native_rotation(pitch);
                        state.world.lock().unwrap_or_else(|e| e.into_inner())
                            .set_player_rot(player_key, yaw, pitch);
                    }
                    // Native updateAwaitingTeleport suppresses ordinary move
                    // admission while a current position id remains pending.
                    continue;
                }
                let pos = report.position.map(crate::movement_packets::clamp_native_player_position);
                let on_ground = report.on_ground;
                let rot = report.rotation.map(|(yaw, pitch)| (
                    crate::movement_packets::wrap_native_rotation(yaw),
                    crate::movement_packets::wrap_native_rotation(pitch),
                ));
                // Serverbound move_player_* (L5-504). Integrate the reported
                // position and let the next tick emit a teleport_entity
                // self-correction if it drifts past tolerance.
                let player = sim_player.get_or_insert_with(|| crate::simulation::SimPlayer::new(Vec3::new(0.0, 64.0, 0.0)));
                let move_payload_hex = payload.iter().map(|b| format!("{b:02x}")).collect::<String>();
                e153_trace(
                    "move_ground",
                    format!("player={} packet={} on_ground={} horizontal_collision={} has_position={} has_rotation={} payload_hex={}",
                        player_key, pid, on_ground, report.horizontal_collision, pos.is_some(), rot.is_some(), move_payload_hex),
                );
                if let Some(p) = pos {
                    e153_trace("move_received", format!("player={} packet={} x={:.3} y={:.3} z={:.3}", player_key, pid, p.x, p.y, p.z));
                }
                {
                    let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some((y_rot, x_rot)) = rot {
                        world.set_player_rot(player_key, y_rot, x_rot);
                    }
                    let known_movement = match (pos, world.players.get(&player_key)) {
                        (Some(p), Some(previous)) => (p.x - previous.0, p.y - previous.1, p.z - previous.2),
                        _ => (0.0, 0.0, 0.0),
                    };
                    world.player_known_movement.insert(player_key, known_movement);
                    world.player_on_ground.insert(player_key, on_ground);
                    movement_session.record_known_movement();
                    if let Some(p) = pos {
                        // E77: `ServerPlayer#checkMovementStatistics` —— 冲刺
                        // 0.1/米、游泳 0.01/米，走路/潜行是 0。
                        let previous = player.reported.unwrap_or_else(|| p.clone());
                        let (dx, dy, dz) =
                            (p.x - previous.x, p.y - previous.y, p.z - previous.z);
                        // Apply only movement branches whose pose/fluid sample is known;
                        // airborne body-water is skipped until swimming pose is modeled.
                        let is_passenger = world.cart_ridden_by(player_key).is_some();
                        let sleeping = world.sleeping_pos.contains_key(&player_key);
                        let shift_key_down = world.player_shift_key_down(player_key);
                        // Native reads the snapshot last refreshed by
                        // Entity.baseTick; it does not sample this packet's
                        // candidate position inside checkMovementStatistics.
                        let tracker = world.player_water_tracker(player_key);
                        if let Some(kind) = movement_kind_for_player_tracker(
                            tracker, on_ground, player.sprinting, is_passenger, sleeping, shift_key_down,
                        ) {
                            let exhaustion = crate::food::movement_exhaustion(kind, dx, dy, dz);
                            if exhaustion > 0.0 {
                                world.cause_exhaustion(player_key, exhaustion);
                            }
                        }
                        player.report(p.clone(), on_ground);
                        let previous_pos = world.players.get(&player_key).copied();
                        // MC30-02: server-side fall damage from the reported Y
                        // delta, mirroring `LivingEntity#checkFallDamage`. The
                        // tracker reads the pre-update position for the water
                        // sample, so this runs before `set_player_pos`.
                        if let Some(prev) = previous_pos {
                            world.record_player_fall(player_key, prev.1, p.y, on_ground);
                        }
                        world.set_player_pos(player_key, (p.x, p.y, p.z));
                        let accepted_chunk = (
                            (p.x / 16.0).floor() as i32,
                            (p.z / 16.0).floor() as i32,
                        );
                        let watching = world.player_tracked_chunks.get(&player_key)
                            .map(|chunks| chunks.contains(&accepted_chunk)).unwrap_or(false);
                        e153_trace(
                            "position_applied",
                            format!("player={} x={:.3} y={:.3} z={:.3} chunk=({}, {}) watcher={} tracked_chunks={}", player_key, p.x, p.y, p.z, accepted_chunk.0, accepted_chunk.1, watching, world.player_tracked_chunks.get(&player_key).map_or(0, |s| s.len())),
                        );
                        // E153/E156: a player-position packet changes that player's
                        // entity visibility to every other viewer immediately, as
                        // ChunkMap.move does; chunk watchers still gate each add.
                        let viewers: Vec<u64> = world.player_entity_ids.keys().copied()
                            .filter(|&viewer| viewer != player_key)
                            .collect();
                        for viewer in viewers {
                            let player_range = crate::entity_types::ENTITY_TYPES
                                .id_of("player")
                                .map(|id| entity_range(id as u32))
                                .unwrap_or(128.0);
                            let now_visible = world.entity_visible_in_dimension(viewer, world.player_dimension(player_key), (p.x, p.y, p.z), player_range)
                                && world.player_entity_ids.get(&player_key).copied()
                                    .map(|id| world.player_entity_broadcast_to(id, viewer))
                                    .unwrap_or(false);
                            let was_visible = previous_pos
                                .map(|old| world.entity_visible_in_dimension(viewer, world.player_dimension(player_key), old, player_range)
                                    && world.player_entity_ids.get(&player_key).copied()
                                        .map(|id| world.player_entity_broadcast_to(id, viewer))
                                        .unwrap_or(false))
                                .unwrap_or(false);
                            // Reconcile a visibility edge from the movement packet
                            // itself; this repairs stale seenBy state if a tick was
                            // skipped while the player crossed chunk views.
                            if !was_visible && now_visible {
                                if let Some(&id) = world.player_entity_ids.get(&player_key) {
                                    world.set_entity_seen_by(id, viewer, false);
                                }
                            }
                            queue_player_entity_tracking(&mut world, viewer, player_key);
                        }
                    }
                }
                if pos.is_none() {
                    player.on_ground = on_ground;
                }
            }
            Ok(Ok(Some((crate::game_packets_data::SB_SET_CREATIVE_MODE_SLOT, payload)))) if game_entered => {
                let (mode, request, result, authoritative) = {
                    let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    let mode = world.player_vitals(player_key).unwrap_or_default().game_mode;
                    let context = world.component_context.clone();
                    let request = decode_creative_slot_request(&payload, &context);
                    let request_summary = request.as_ref().ok().map(|(slot, stack)| (
                        *slot,
                        stack.item.and_then(|id| crate::items::item_registry().name_of(id as usize)),
                        stack.count,
                    ));
                    let result = match request {
                        Ok((slot, stack)) => apply_creative_slot(&mut world, player_key, slot, stack),
                        Err(reason) => Err(reason),
                    };
                    // Always return the authoritative player menu, including on
                    // rejected creative-only packets, so a client prediction is
                    // rolled back rather than left visible as a ghost stack.
                    let inventory = world.join_inventory(player_key);
                    inventory.dirty = true;
                    let authoritative = request_summary.and_then(|(slot, _, _)| {
                        crate::containers::player_menu_inventory_slot(slot)
                            .map(|index| (index, inventory.slot(index)))
                    });
                    (mode, request_summary, result, authoritative)
                };
                if std::env::var_os("MC_DEBUG_INTERACT").is_some() {
                    let (slot, item, count) = request.unwrap_or((i16::MIN, None, 0));
                    let item = item.unwrap_or("air");
                    let outcome = match result {
                        Ok(CreativeSlotOutcome::SetInventorySlot(index)) => format!("set:{index}"),
                        Ok(CreativeSlotOutcome::Dropped(id)) => format!("drop:{id}"),
                        Ok(CreativeSlotOutcome::EmptyDrop) => "empty-drop".to_string(),
                        Err(reason) => format!("rejected:{reason}"),
                    };
                    let authority = authoritative.map(|(index, stack)| {
                        let name = stack.item
                            .and_then(|id| crate::items::item_registry().name_of(id as usize))
                            .unwrap_or("air");
                        format!("slot:{index},item:{name},count:{}", stack.count)
                    }).unwrap_or_else(|| "slot:none".to_string());
                    println!(
                        "[interact] creative_slot player={} mode={} slot={} item={} count={} accepted={} outcome={} authoritative={}",
                        player_key,
                        mode.name(),
                        slot,
                        item,
                        count,
                        result.is_ok(),
                        outcome,
                        authority,
                    );
                }
                sync_inventory(conn, &state, player_key).await;
            }
            Ok(Ok(Some((crate::block_interaction::SB_PLAYER_ACTION, payload))))
                if game_entered => {
                // S1 (E55): serverbound player_action — the dig/placement
                // action surface. Effects go out immediately; the sequence
                // ack is coalesced into the next mode tick (vanilla
                // ServerGamePacketListenerImpl.tick).
                if let Some(packet) = crate::block_interaction::decode_player_action(&payload) {
                    if is_block_destroy_action(packet.action) {
                        let correction = {
                            let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                            let correction = dimension_block_correction(&world, player_key, packet.pos);
                            if correction.is_some() && movement_session.has_client_loaded() {
                                try_dimension_creative_destroy(&mut world, &interaction, player_key, &packet);
                                dimension_block_correction(&world, player_key, packet.pos)
                            } else { correction }
                        };
                        if let Some(state_id) = correction {
                            interaction.cancel_pending_block_break();
                            if movement_session.has_client_loaded() {
                                interaction.acknowledge_sequence(packet.sequence);
                                if let Some(state_id) = state_id {
                                    conn.write_packet_plain(crate::block_interaction::CB_BLOCK_UPDATE,
                                        &crate::block_interaction::encode_block_update_state(packet.pos, state_id)).await?;
                                }
                            }
                            continue;
                        }
                    }
                }
                if let Some(dispatched) = {
                        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        dispatch_player_action_payload(
                            &mut world,
                            &mut interaction,
                            player_key,
                            movement_session.has_client_loaded(),
                            &payload,
                        )
                    } {
                    if let Some(player) = sim_player.as_mut() { player.sprinting = dispatched.sprinting; }
                    if std::env::var_os("MC_DEBUG_INTERACT").is_some() {
                        let describe = |id: Option<u32>| id.map_or_else(
                            || "unloaded".to_string(),
                            |id| format!("{}#{id}", crate::worldgen::block_name(id)),
                        );
                        let outcome = if dispatched.before != dispatched.after {
                            "block-state-changed"
                        } else {
                            "no-block-state-change"
                        };
                        println!(
                            "[interact] player_action player={} mode={} action={:?} pos={},{},{} direction={} sequence={} before={} after={} outcome={} effects={}",
                            player_key,
                            dispatched.mode.name(),
                            dispatched.packet.action,
                            dispatched.packet.pos.0,
                            dispatched.packet.pos.1,
                            dispatched.packet.pos.2,
                            dispatched.packet.direction,
                            dispatched.packet.sequence,
                            describe(dispatched.before),
                            describe(dispatched.after),
                            outcome,
                            dispatched.effects.len(),
                        );
                    }
                    send_effects(conn, &state, player_key, &dispatched.effects).await;
                    sync_inventory(conn, &state, player_key).await;
                }
            }
            Ok(Ok(Some((crate::block_interaction::SB_USE_ITEM_ON, payload)))) if game_entered => {
                // S1 (E55): serverbound use_item_on — placement surface.
                // The live held-item resolution needs the inventory runtime;
                // the default PlayerInteraction has an empty hand (vanilla
                // PASS) and still records the sequence ack.
                if let Some(hit) = crate::block_interaction::decode_use_item_on(&payload) {
                    let corrections = {
                        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        if dimension_block_correction(&world, player_key, hit.pos).is_some()
                            && admit_use_item_on(&world, &mut interaction, hit, movement_session.has_client_loaded()) {
                            try_dimension_block_placement(&mut world, player_key, hit);
                        }
                        dimension_block_correction(&world, player_key, hit.pos).map(|clicked| {
                            let mut corrections = vec![(hit.pos, clicked)];
                            let offset = match hit.direction {
                                0 => Some((0, -1, 0)), 1 => Some((0, 1, 0)),
                                2 => Some((0, 0, -1)), 3 => Some((0, 0, 1)),
                                4 => Some((-1, 0, 0)), 5 => Some((1, 0, 0)), _ => None,
                            };
                            if let Some((dx, dy, dz)) = offset {
                                if let (Some(x), Some(y), Some(z)) = (hit.pos.0.checked_add(dx), hit.pos.1.checked_add(dy), hit.pos.2.checked_add(dz)) {
                                    let target = (x, y, z);
                                    corrections.push((target, dimension_block_correction(&world, player_key, target).flatten()));
                                }
                            }
                            corrections
                        })
                    };
                    if let Some(corrections) = corrections {
                        if movement_session.has_client_loaded() {
                            interaction.acknowledge_sequence(hit.sequence);
                            for (pos, state_id) in corrections {
                                if let Some(state_id) = state_id {
                                    conn.write_packet_plain(crate::block_interaction::CB_BLOCK_UPDATE,
                                        &crate::block_interaction::encode_block_update_state(pos, state_id)).await?;
                                }
                            }
                        }
                        sync_inventory(conn, &state, player_key).await;
                        continue;
                    }
                    // E67: a right-click on a chest/hopper opens its menu
                    // (`ChestBlock#useWithoutItem` → `ServerPlayer#openMenu`)
                    // instead of the placement path.
                    let (opened, mode, clicked_before, target, target_before, selected_before, hands_before) = {
                        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        if !admit_use_item_on(&world, &mut interaction, hit, movement_session.has_client_loaded()) {
                            continue;
                        }
                        let mode = world.player_vitals(player_key).unwrap_or_default().game_mode;
                        interaction.creative = mode == crate::vitals::GameMode::Creative;
                        let clicked_before = world.block(hit.pos);
                        let (dx, dy, dz) = match hit.direction {
                            0 => (0, -1, 0),
                            1 => (0, 1, 0),
                            2 => (0, 0, -1),
                            3 => (0, 0, 1),
                            4 => (-1, 0, 0),
                            5 => (1, 0, 0),
                            _ => (0, 0, 0),
                        };
                        let replaceable = clicked_before.is_some_and(|id|
                            id == crate::worldgen::AIR || crate::worldgen::is_fluid(id));
                        let target = if replaceable {
                            hit.pos
                        } else {
                            (hit.pos.0 + dx, hit.pos.1 + dy, hit.pos.2 + dz)
                        };
                        let target_before = world.block(target);
                        let selected_before = world.inventories.get(&player_key).map(|inv| {
                            let slot = inv.selected();
                            (slot, inv.slot(slot))
                        });
                        let hands_before = world.inventories.get(&player_key).map(|inv| (
                            inv.held(), inv.slot(crate::inventory::SLOT_OFFHAND)));
                        let kind = world
                            .block(hit.pos)
                            .map(|id| crate::worldgen::block_name(id))
                            .and_then(|name| {
                                let bare = name.strip_prefix("minecraft:").unwrap_or(&name).to_string();
                                crate::containers::MenuKind::of_block(&bare)
                            });
                        if kind.is_some() && world.materialize_container_loot(hit.pos).is_err() {
                            // Do not open an apparently empty menu over an
                            // unresolved generated loot table.
                            continue;
                        }
                        let opened = kind.map(|kind| (world.open_container(player_key, hit.pos, kind), kind));
                        (opened, mode, clicked_before, target, target_before, selected_before, hands_before)
                    };
                    if let Some((container_id, kind)) = opened {
                        let payload = crate::containers::encode_open_screen(container_id, kind);
                        let _ = conn.write_packet_plain(CB_OPEN_SCREEN, &payload).await;
                        sync_menu(conn, &state, player_key).await;
                        // R04.2/R04.3a1: `sendInitialData` also pushes the data slots.
                        if kind.is_furnace() {
                            sync_furnace_data(conn, &state, player_key).await;
                        }
                        if kind == crate::containers::MenuKind::BrewingStand {
                            sync_brewing_data(conn, &state, player_key).await;
                        }
                        if kind == crate::containers::MenuKind::Stonecutter {
                            sync_stonecutter_data(conn, &state, player_key).await;
                        }
                        if kind == crate::containers::MenuKind::Anvil {
                            sync_anvil_data(conn, &state, player_key).await;
                        }
                        if kind == crate::containers::MenuKind::Enchanting {
                            sync_enchanting_data(conn, &state, player_key).await;
                        }
                        if kind == crate::containers::MenuKind::Smithing {
                            sync_smithing_data(conn, &state, player_key).await;
                        }
                        if kind == crate::containers::MenuKind::Loom {
                            sync_loom_data(conn, &state, player_key).await;
                        }
                        if kind == crate::containers::MenuKind::Beacon {
                            sync_beacon_data(conn, &state, player_key).await;
                        }
                    } else {
                        // 原生空手右击床：`AbstractBedBlock#useWithoutItem` 进入
                        // 睡眠（`ServerPlayer#startSleepInBed`）而非放置。床状态
                        // 与 sleepCounter 由 `BlockWorld` 维护；这里补发 CB 73
                        // 把玩家摆到床面（原生 `connection.teleport`）。
                        let bed_sleep = {
                            let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                            if !interaction.within_interaction_reach(&world, hit.pos) { continue; }
                            let is_bed = world.block(hit.pos).map_or(false, |id| {
                                let name = crate::worldgen::block_name(id);
                                name.strip_prefix("minecraft:").unwrap_or(&name).ends_with("_bed")
                            });
                            let empty_hand = world.inventories.get(&player_key)
                                .and_then(|inv| inv.slot(inv.selected()).item)
                                .is_none();
                            if is_bed && empty_hand {
                                world.try_start_sleeping(player_key, hit.pos)
                            } else {
                                None
                            }
                        };
                        if let Some(head) = bed_sleep {
                            let (pos, rot) = {
                                let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                                (world.players.get(&player_key).copied().unwrap_or((0.0, 0.0, 0.0)),
                                 world.player_rot.get(&player_key).copied().unwrap_or((0.0, 0.0)))
                            };
                            let teleport = movement_session.begin_teleport(pos, rot.0, rot.1);
                            let payload = crate::death::encode_player_position(
                                teleport.teleport_id, pos, (0.0, 0.0, 0.0),
                                rot.0, rot.1, crate::death::RELATIVE_NONE,
                            );
                            let _ = conn.write_packet_plain(CB_PLAYER_POSITION, &payload).await;
                            sim_player = Some(crate::simulation::SimPlayer::new(crate::core::Vec3::new(pos.0, pos.1, pos.2)));
                        }
                        let (effects, target_after, selected_after) = {
                            let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                            interaction.creative = mode == crate::vitals::GameMode::Creative;
                            let effects = if bed_sleep.is_none() {
                                interaction.handle_use_item_on(&mut world, hit)
                            } else {
                                Vec::new()
                            };
                            let hands_after = world.inventories.get(&player_key).map(|inv| (
                                inv.held(), inv.slot(crate::inventory::SLOT_OFFHAND)));
                            if hands_before != hands_after {
                                queue_player_hands_equipment_update(&mut world, player_key);
                            }
                            let target_after = world.block(target);
                            let selected_after = world.inventories.get(&player_key).map(|inv| {
                                let slot = inv.selected();
                                (slot, inv.slot(slot))
                            });
                            (effects, target_after, selected_after)
                        };
                        if std::env::var_os("MC_DEBUG_INTERACT").is_some() {
                            let describe_block = |id: Option<u32>| id.map_or_else(
                                || "unloaded".to_string(),
                                |id| format!("{}#{id}", crate::worldgen::block_name(id)),
                            );
                            let describe_stack = |selected: Option<(usize, crate::inventory::Stack)>| {
                                selected.map_or_else(|| "slot:none".to_string(), |(slot, stack)| {
                                    let item = stack.item
                                        .and_then(|id| crate::items::item_registry().name_of(id as usize))
                                        .unwrap_or("air");
                                    format!("slot:{slot},item:{item},count:{}", stack.count)
                                })
                            };
                            let outcome = if target_before != target_after {
                                "block-state-changed"
                            } else if selected_before != selected_after {
                                "inventory-changed"
                            } else {
                                "no-state-change"
                            };
                            println!(
                                "[interact] use_item_on player={} mode={} hand={} face={} hit={},{},{} click={:.3},{:.3},{:.3} inside={} world_border={} sequence={} clicked_before={} target={},{},{} target_before={} target_after={} selected_before={} selected_after={} outcome={} effects={}",
                                player_key,
                                mode.name(),
                                hit.hand,
                                hit.direction,
                                hit.pos.0,
                                hit.pos.1,
                                hit.pos.2,
                                hit.click.0,
                                hit.click.1,
                                hit.click.2,
                                hit.inside,
                                hit.world_border_hit,
                                hit.sequence,
                                describe_block(clicked_before),
                                target.0,
                                target.1,
                                target.2,
                                describe_block(target_before),
                                describe_block(target_after),
                                describe_stack(selected_before),
                                describe_stack(selected_after),
                                outcome,
                                effects.len(),
                            );
                        }
                        send_effects(conn, &state, player_key, &effects).await;
                        sync_inventory(conn, &state, player_key).await;
                    }
                }
            }
            // E86 (M3-2): serverbound `attack` (SB 1) = `[varint entityId]`。
            //
            // 26.3 把攻击从 `interact` 拆了出来（`ServerboundAttackPacket`），
            // `interact`(SB 23) 只剩右键交互语义。
            Ok(Ok(Some((SB_ATTACK, payload)))) if game_entered => {
                let Some(player_entity_id) = player_entity_id else { continue };
                // MC30-02: mirror `ServerGamePacketListenerImpl#handleAttack`
                // (pinned 26.3 bytecode). Every check below returns before
                // `Player#attack`, so a rejected attack must not swing, damage,
                // destroy a minecart or reset the attack strength.
                if !movement_session.has_client_loaded() {
                    continue;
                }
                let (target, admission) = {
                    let w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    if w.player_vitals(player_key).is_some_and(|v| v.game_mode == crate::vitals::GameMode::Spectator) {
                        continue;
                    }
                    let (target, piercing) = sb_attack_piercing_gate(&w, player_key, &payload);
                    let admission = target.map(|id| sb_attack_admission(&w, player_key, id, piercing));
                    (target, admission)
                };
                if let (Some(target), Some(admission)) = (target, admission) {
                    match admission {
                        AttackAdmission::Admitted => {}
                        AttackAdmission::InvalidEntity => {
                            // `multiplayer.disconnect.invalid_entity_attacked`
                            let reason = crate::game_packets_extra::encode_translatable_disconnect(
                                "multiplayer.disconnect.invalid_entity_attacked",
                            );
                            let _ = conn.write_packet_plain(CB_DISCONNECT, &reason).await;
                            break;
                        }
                        // The remaining rejections are silent early returns.
                        AttackAdmission::NoTarget
                        | AttackAdmission::OutsideBorder
                        | AttackAdmission::OutOfRange
                        | AttackAdmission::PiercingWeapon
                        | AttackAdmission::MinimumCharge => continue,
                    }
                    let victim = {
                        let w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        w.player_entity_ids.iter()
                            .find_map(|(&key, &id)| (key != player_key && id == target).then_some(key))
                    };
                    if let Some(victim) = victim {
                        let on_ground = sim_player.as_ref().map_or(true, |player| player.on_ground);
                        let sprinting = {
                            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                            attack_other_player(&mut w, player_key, victim, player_entity_id, target, on_ground);
                            w.critical_attack_pose(player_key, true, on_ground).sprinting
                        };
                        if let Some(player) = sim_player.as_mut() { player.sprinting = sprinting; }
                        let swing = crate::block_interaction::encode_animate(player_entity_id, 0);
                        let _ = conn.write_packet_plain(CB_ANIMATE, &swing).await;
                        continue;
                    }
                    let crystal_hit = {
                        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        attack_end_crystal(&mut world, player_key, player_entity_id, target)
                    };
                    if crystal_hit {
                        let swing = crate::block_interaction::encode_animate(player_entity_id, 0);
                        let _ = conn.write_packet_plain(CB_ANIMATE, &swing).await;
                        continue;
                    }
                    let stand_hit = {
                        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        if world.armor_stands.contains_key(&target) {
                            let mode = world.player_vitals(player_key).unwrap_or_default().game_mode;
                            let creative = mode == crate::vitals::GameMode::Creative;
                            let may_build = !matches!(
                                mode,
                                crate::vitals::GameMode::Adventure | crate::vitals::GameMode::Spectator
                            );
                            let source = crate::damage::DamageSource::of_type("player_attack");
                            world.hurt_armor_stand(target, &source, creative, may_build)
                        } else {
                            false
                        }
                    };
                    if stand_hit {
                        let swing = crate::block_interaction::encode_animate(player_entity_id, 0);
                        let _ = conn.write_packet_plain(CB_ANIMATE, &swing).await;
                        continue;
                    }
                    // MC30 decorative entities: `Display.hurtServer` and
                    // `Interaction.hurtServer` both return false, so the attack
                    // is accepted (no `invalid_entity_attacked` disconnect) but
                    // deals no damage. `Interaction#skipAttackInteraction` still
                    // records the attacker for its targeting state.
                    let decorative_hit = {
                        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        if world.displays.contains_key(&target) {
                            true
                        } else if world.interactions.contains_key(&target) {
                            world.interaction_skip_attack(player_key, target);
                            true
                        } else {
                            false
                        }
                    };
                    if decorative_hit {
                        let swing = crate::block_interaction::encode_animate(player_entity_id, 0);
                        let _ = conn.write_packet_plain(CB_ANIMATE, &swing).await;
                        continue;
                    }
                    // E151: 攻击矿车 → 破坏 + 掉落 minecart 物品（CB 73 + CB 1 + CB 101）。
                    let cart_pos = {
                        let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        w.destroy_minecart(target).map(|pos| {
                            let mut buf = Vec::new();
                            crate::protocol::write_varint(&mut buf, 1);
                            crate::protocol::write_varint(&mut buf, target);
                            w.broadcast(crate::game_packets_data::CB_REMOVE_ENTITIES, buf);
                            pos
                        })
                    };
                    if let Some(pos) = cart_pos {
                        let swing = crate::block_interaction::encode_animate(player_entity_id, 0);
                        let _ = conn.write_packet_plain(CB_ANIMATE, &swing).await;
                        if let Some(item_id) = crate::block_interaction::item_id_of("minecart") {
                            let stack_pos = (pos.0, pos.1 + 0.1, pos.2);
                            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                            let entity_id = w.take_entity_id();
                            let add = crate::block_interaction::encode_item_entity_add(
                                entity_id, stack_pos.0, stack_pos.1, stack_pos.2,
                            );
                            let data = crate::block_interaction::encode_item_entity_data(
                                entity_id, item_id as u32, 1,
                            );
                            w.dropped_items.insert(
                                entity_id,
                                crate::inventory::DroppedItem::new(
                                    entity_id, stack_pos, item_id as u32, 1,
                                ),
                            );
                            let range = entity_range(crate::block_interaction::item_entity_type_id());
                            w.broadcast_entity(CB_ADD_ENTITY, add, stack_pos, range);
                            w.broadcast_entity(CB_SET_ENTITY_DATA, data, stack_pos, range);
                        }
                        continue;
                    }
                    // `Player#attack`：伤害 = 物品攻击力 × 强度系数 ×（暴击 1.5）。
                    let hit = {
                        let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        let base = w.player_attack_damage(player_key);
                        // E339: `Player#attack` (Player.java:906-929) keeps the weapon's
                        // charge scale and the enchantment `magicBoost` SEPARATE:
                        //   s = getAttackStrengthScale(0.5)
                        //   baseDamage2 = baseDamage * (0.2 + s²*0.8)   [baseDamageScaleFactor]
                        //   baseDamage3 = baseDamage2 + itemBonus; if crit: *= 1.5
                        //   magicBoost  = s * (getEnchantedDamage - baseDamage)
                        //   totalDamage = baseDamage3 + magicBoost
                        // The E331 wiring added `bonus` to `base` BEFORE both the quadratic
                        // scale and the crit multiplier, so a partial-charge Sharpness hit was
                        // scaled by s² instead of s and a crit doubled the bonus.  Fixed here.
                        let target_path = w
                            .mobs
                            .get(&target)
                            .and_then(|mob| {
                                crate::entity_types::ENTITY_TYPES
                                    .by_id(mob.entity_type as usize)
                            })
                            .map(|kind| kind.path);
                        let (sharp, smite, bane) = w
                            .inventories
                            .get(&player_key)
                            .map(|inv| {
                                let slot = inv.selected();
                                crate::enchantments::damage_levels_with_context(&inv.slot(slot), &w.component_context)
                            })
                            .unwrap_or((0, 0, 0));
                        let bonus = crate::enchantments::damage_bonus(
                            sharp,
                            smite,
                            bane,
                            crate::enchantments::target_is_smite_sensitive(target_path),
                            crate::enchantments::target_is_arthropod(target_path),
                        );
                        let strength = w.attack_strength_scale(player_key);
                        // 暴击判定用服务端跟踪的位姿（`SimPlayer` 只在
                        // 移动包处理时可变借用，这里读世界里的权威坐标）。
                        let (ppos, on_ground) = (
                            w.players.get(&player_key).copied().unwrap_or((0.0, 64.0, 0.0)),
                            sim_player.as_ref().map_or(true, |p| p.on_ground),
                        );
                        // `Player#attack`: `fullStrengthAttack = scale > 0.9f` and
                        // `criticalAttack = fullStrengthAttack && canCriticalAttack`.
                        // The previous gate was `!on_ground` alone, which admitted
                        // partially charged hits and ignored the pose exclusions
                        // (water, climbing, blindness, passenger, sprinting).
                        let full_strength =
                            strength > crate::attack_admission::FULL_STRENGTH_THRESHOLD;
                        let pose = w.critical_attack_pose(
                            player_key,
                            target_path.is_some(),
                            on_ground,
                        );
                        let crit = crate::attack_admission::can_critical_attack(
                            &pose,
                            full_strength,
                        );
                        let amount = crate::damage::total_attack_damage(base, bonus, strength, crit);
                        w.reset_attack_ticks(player_key);
                        let source = crate::damage::DamageSource {
                            position: Some(ppos),
                            cause_kind: crate::damage::DamageEntityKind::PreScaledDifficulty,
                            ..crate::damage::DamageSource::of_type("player_attack")
                        };
                        let track_deltas = w.mobs
                            .get(&target)
                            .and_then(|mob| crate::entity_types::ENTITY_TYPES
                                .by_id(mob.entity_type as usize))
                            .map(|kind| kind.track_deltas)
                            .unwrap_or(true);
                        if amount > 0.0 {
                            let power = melee_knockback_power(&w, player_key, pose.sprinting, strength);
                            let mut hit = w.hurt_mob(target, amount, &source);
                            if let Some(hit) = &mut hit {
                                apply_mob_melee_knockback(&mut w, player_key, target, hit, power, track_deltas);
                                perform_sword_sweep(&mut w, player_key, player_entity_id, target,
                                    on_ground, pose.sprinting, crit, strength, base);
                                finish_melee_hit(&mut w, player_key, hit.outcome.health_lost);
                            }
                            let sprinting = w.critical_attack_pose(player_key, true, on_ground).sprinting;
                            hit.map(|h| (h, crit, track_deltas, sprinting))
                        } else {
                            None
                        }
                    };
                    // 挥臂（CB 3 SWING_MAIN_HAND）
                    let swing = crate::block_interaction::encode_animate(player_entity_id, 0);
                    let _ = conn.write_packet_plain(CB_ANIMATE, &swing).await;
                    if let Some((hit, crit, track_deltas, sprinting)) = hit {
                        if let Some(player) = sim_player.as_mut() { player.sprinting = sprinting; }
                        let eid = target as i32;
                        if crit {
                            let payload = crate::block_interaction::encode_animate(eid as u32, 4);
                            let _ = conn.write_packet_plain(CB_ANIMATE, &payload).await;
                        }
                        let payload = crate::damage::encode_damage_event(
                            eid,
                            &crate::damage::DamageSource::of_type("player_attack"),
                            Some(hit.pos),
                        );
                        let _ = conn.write_packet_plain(CB_DAMAGE_EVENT, &payload).await;
                        if hit.outcome.took_full_damage {
                            let payload =
                                crate::damage::encode_hurt_animation(eid, hit.outcome.hurt_yaw);
                            let _ = conn.write_packet_plain(CB_HURT_ANIMATION, &payload).await;
                            if track_deltas {
                                if let Some(v) = hit.outcome.knockback {
                                    let payload =
                                        crate::damage::encode_set_entity_motion(eid, v);
                                    let _ = conn
                                        .write_packet_plain(CB_SET_ENTITY_MOTION, &payload)
                                        .await;
                                }
                            }
                        }
                        if hit.died {
                            // hurt_mob queued the shared death event. Keep the mob tracked
                            // for its Native 20-tick death window; materialize drops here.
                            // 先把掉落实体建好、把载荷算出来，再放锁发包
                            // （MutexGuard 不能跨 await）。
                            let drop_packets: Vec<(Vec<u8>, Vec<u8>)> = {
                                let mut w =
                                    state.world.lock().unwrap_or_else(|e| e.into_inner());
                                let mut packets = Vec::with_capacity(hit.drops.len());
                                for (index, (item, count)) in hit.drops.iter().enumerate() {
                                    let id = w.take_entity_id();
                                    let offset = 0.25 * (index as f64 % 4.0) - 0.375;
                                    let pos =
                                        (hit.pos.0 + offset, hit.pos.1 + 0.25, hit.pos.2 - offset);
                                    let mut dropped =
                                        crate::inventory::DroppedItem::new(id, pos, *item, *count);
                                    // `WitherBoss` marks its nether star with
                                    // `setExtendedLifetime()`.
                                    if hit.extended_drops.contains(item) {
                                        dropped.extended_lifetime = true;
                                    }
                                    w.dropped_items.insert(id, dropped);
                                    packets.push((
                                        crate::block_interaction::encode_item_entity_add(
                                            id, pos.0, pos.1, pos.2,
                                        ),
                                        crate::block_interaction::encode_item_entity_data(
                                            id, *item, *count,
                                        ),
                                    ));
                                }
                                packets
                            };
                            for (add, data) in drop_packets {
                                let _ = conn.write_packet_plain(CB_ADD_ENTITY, &add).await;
                                let _ = conn.write_packet_plain(CB_SET_ENTITY_DATA, &data).await;
                            }
                        }
                    }
                }
            }
            // E75: serverbound `client_command` (SB 12) = `[varint Action]`.
            // `PERFORM_RESPAWN(0)` 是原版客户端在死亡屏上点「重生」时发的；
            // 服务端回 CB 75 `respawn` + CB 68 `player_position`，并重置区块视图。
            Ok(Ok(Some((SB_CLIENT_COMMAND, payload)))) if game_entered => {
                let action = crate::death::decode_client_command(&payload);
                if action == Some(crate::death::CLIENT_COMMAND_PERFORM_RESPAWN) {
                    let respawn = {
                        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        let restored = world.respawn_player(player_key);
                        let seed = world.seed as i64;
                        let mode = world.player_vitals(player_key).map_or(0, |v| v.game_mode.id());
                        let last_death = world.death_global_position(player_key);
                        let dimension=world.player_dimension(player_key);
                        let metadata=crate::game_login::SpawnMetadata::for_dimension(&world.worldgen_plan,dimension);
                        let target = world.players.get(&player_key).copied();
                        let rotation = world.player_rot.get(&player_key).copied();
                        restored.then_some((seed, mode, last_death, metadata, target, rotation, dimension))
                    };
                    if let Some((seed, mode, last_death, metadata, target, rotation, dimension)) = respawn {
                        if state.player_session_dimension(lease) != Some(dimension) {
                            return Err(std::io::Error::other("player runtime and session dimensions differ during respawn"));
                        }
                        let registry=&state.registry_snapshot.as_ref().map_err(|error|std::io::Error::other(error.clone()))?.context;
                        let payload = crate::game_login::encode_respawn_for_dimension(
                            seed, mode, last_death.as_ref().map(|(dimension, pos)| (dimension.as_str(), *pos)),
                            crate::death::KEEP_NOTHING, metadata, dimension, registry,
                        ).map_err(std::io::Error::other)?;
                        let _ = conn.write_packet_plain(CB_RESPAWN, &payload).await;
                        let shared_spawn = state.world.lock().unwrap_or_else(|e| e.into_inner()).shared_spawn();
                        let _ = conn.write_packet_plain(CB_SET_DEFAULT_SPAWN_POSITION,
                            &crate::game_login::encode_set_default_spawn_position(&shared_spawn)).await;
                        movement_session.restart_client_load_timer_after_respawn();
                        let (Some(target), Some((yaw, pitch))) = (target, rotation) else { continue };
                        let pending = movement_session.begin_teleport(target, yaw, pitch);
                        let respawn_vec = Vec3::new(target.0, target.1, target.2);
                        sim_player = Some(crate::simulation::SimPlayer::new(respawn_vec));
                        let payload = crate::death::encode_player_position(
                            pending.teleport_id,
                            target,
                            (0.0, 0.0, 0.0),
                            yaw,
                            pitch,
                            crate::death::RELATIVE_NONE,
                        );
                        e153_trace("own_position_packet", format!("player={} teleport={} x={:.3} y={:.3} z={:.3} yaw={:.2} pitch={:.2} reason=respawn", player_key, pending.teleport_id, target.0, target.1, target.2, yaw, pitch));
                        let _ = conn.write_packet_plain(CB_PLAYER_POSITION, &payload).await;
                        // 位置变了 → 区块视图必须重建（下一次 tick 重新发 25 块）。
                        sent_chunks.clear();
                        view_center = None;
                        // Native PlayerList.respawn -> sendLevelInfo restarts
                        // client loading before the replacement chunk stream.
                        let _ = conn.write_packet_plain(CB_GAME_EVENT,
                            &crate::worldclock::encode_game_event(13, 0.0)).await;
                    }
                } else if action == Some(1) { // REQUEST_STATS
                    let payload = {
                        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        player_stats_request_payload(&mut world, player_key)
                    };
                    let _ = conn.write_packet_plain(CB_AWARD_STATS, &payload).await;
                } else if action == Some(2) {
                    // `REQUEST_GAMERULE_VALUES`：原生
                    // `ServerGamePacketListenerImpl#sendGameRuleValues` 只在收到
                    // 这个请求、且玩家具备 `COMMANDS_GAMEMASTERS`（operator
                    // level >= 2）时回 CB 40 `game_rule_values`。它**不在**
                    // `PlayerList#sendLevelInfo` 里，进服不会自动发。
                    if conn
                        .operator_level(&state, &player_uuid)
                        .is_some_and(|level| level >= 2)
                    {
                        let (payload, _) = {
                            let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                            game_rule_values_payload(&world)
                        };
                        let _ = conn
                            .write_packet_plain(CB_GAME_RULE_VALUES, &payload)
                            .await;
                    }
                }
            }
            // E78 (M1-6): 会话必需包。原版客户端每 tick 都会发其中的一部分；
            // 服务端必须收下并计入统计，否则 T2 链路无法确认没有丢包。
            Ok(Ok(Some((SB_ACCEPT_TELEPORTATION, payload)))) if game_entered => {
                // `accept_teleportation` = [varint id][f64×3][f32×2]（26.3）
                if let Some(ack) = crate::session::decode_accept_teleportation(&payload) {
                    {
                        let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        w.session_counters.teleport_acks += 1;
                        w.session_counters.last_teleport_ack = ack.teleport_id as i32;
                    }
                    match movement_session.acknowledge(ack) {
                        crate::session::TeleportAckResult::Stale => {}
                        crate::session::TeleportAckResult::Invalid => {
                            let reason = crate::game_packets_extra::encode_translatable_disconnect(
                                "multiplayer.disconnect.invalid_player_movement",
                            );
                            let _ = conn.write_packet_plain(CB_DISCONNECT, &reason).await;
                            break;
                        }
                        crate::session::TeleportAckResult::Accepted(pending) => {
                            // shortcut: keep the saved target until ack-reported
                            // movement can use the full Native admission solver.
                            let target = crate::movement_packets::clamp_native_player_position(
                                Vec3::new(pending.target.0, pending.target.1, pending.target.2),
                            );
                            let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                            // Native `WorldBorder` is a collision shape
                            // (`Entity#collectCollidersIgnoringWorldBorder`): an
                            // entity cannot stand outside it. Hold the authoritative
                            // position inside the border; the next teleport intent
                            // corrects the client.
                            let target = clamp_accepted_position_to_border(&world, target);
                            world.set_player_pos(player_key, (target.x, target.y, target.z));
                            // The player may have turned during the wait. Native
                            // snaps position to the saved target but keeps its
                            // current rotation before ack movement admission.
                            update_sim_after_teleport_ack(&mut sim_player, target);
                        }
                    }
                }
            }
            Ok(Ok(Some((SB_CHUNK_BATCH_RECEIVED, payload)))) if game_entered => {
                // `chunk_batch_received` = [f32 desiredChunksPerTick]
                if let Some(rate) = crate::session::decode_chunk_batch_received(&payload) {
                    let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    w.session_counters.chunk_batch_acks += 1;
                    w.session_counters.desired_chunks_per_tick_x100 = (rate * 100.0) as u32;
                }
            }
            Ok(Ok(Some((SB_PLAYER_ABILITIES, payload)))) if game_entered => {
                let Some(requested_flying) = decode_player_flying_request(&payload) else {
                    break;
                };
                let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                if world.request_player_flying(player_key, requested_flying) {
                    // Native does not echo SB 40. Keep this one bit out of the
                    // next changed-vitals comparison without swallowing other diffs.
                    remember_client_flying_request(
                        &mut last_sent_vitals,
                        world.player_abilities(player_key),
                    );
                }
            }
            // E76: serverbound `set_game_rule` (SB 58) = `[varint count]
            // {Identifier key, utf8 value}×count`. Native
            // `ServerGamePacketListenerImpl#handleSetGameRule` gates on
            // `COMMANDS_GAMEMASTERS`, skips rules that are not in the
            // GAME_RULE registry, and silently ignores values that fail to
            // deserialize. `apply_game_rule` performs the same type-checked
            // write and triggers the native `onGameRuleChanged` side effects.
            Ok(Ok(Some((SB_SET_GAME_RULE, payload)))) if game_entered => {
                if conn
                    .operator_level(&state, &player_uuid)
                    .is_some_and(|level| level >= 2)
                {
                    let entries = crate::game_packets_extra::decode_set_game_rule(&payload);
                    let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    for (key, value) in entries {
                        let known = crate::game_rule_data::GAME_RULE_DEFAULTS
                            .iter()
                            .any(|(k, _)| *k == key)
                            || crate::game_rule_data::GAME_RULE_TYPES
                                .iter()
                                .any(|(k, _)| *k == key);
                        if !known {
                            continue;
                        }
                        let _ = world.apply_game_rule(&key, Some(&value));
                    }
                }
            }
            Ok(Ok(Some((SB_CLIENT_TICK_END, payload)))) if game_entered => {
                // `client_tick_end` = unit codec（空载荷），每 tick 一条。
                if !payload.is_empty() { break; }
                let reset_movement = movement_session.client_tick_end();
                let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                if reset_movement { w.player_known_movement.remove(&player_key); }
                w.session_counters.client_tick_ends += 1;
            }
            Ok(Ok(Some((crate::game_packets_data::SB_RECIPE_BOOK_CHANGE_SETTINGS, payload))))
                if game_entered =>
            {
                // 26.3: `[varint RecipeBookType][bool open][bool filtering]`.
                if payload.len() >= 3 {
                    let mut off = 0usize;
                    let book_type = p::read_varint(&payload, &mut off);
                    if off + 2 == payload.len() {
                        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        world.set_recipe_book_setting(
                            player_key,
                            book_type,
                            payload[off] != 0,
                            payload[off + 1] != 0,
                        );
                    }
                }
            }
            Ok(Ok(Some((crate::game_packets_data::SB_RECIPE_BOOK_SEEN_RECIPE, payload))))
                if game_entered =>
            {
                // 26.3: `RecipeDisplayId` is a single VarInt; the vanilla
                // handler removes that display's parent recipe from highlights.
                if !payload.is_empty() {
                    let mut off = 0usize;
                    let display_id = p::read_varint(&payload, &mut off);
                    if off == payload.len() {
                        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        world.mark_recipe_book_display_seen(player_key, display_id);
                    }
                }
            }
            Ok(Ok(Some((SB_PLAYER_LOADED, payload)))) if game_entered => {
                // `player_loaded` = unit codec（进服后一条）。
                if !payload.is_empty() { break; }
                movement_session.mark_client_loaded();
                let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                w.session_counters.player_loaded += 1;
            }
            // E82: serverbound `use_item` (SB 60) =
            // `[varint hand][varint sequence][f32 yRot][f32 xRot]`。
            // 主手拿着食物且饥饿未满 → `FoodData#eat` + 消耗 1 个。
            Ok(Ok(Some((SB_USE_ITEM, payload)))) if game_entered => {
                {
                    let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    dispatch_use_item_payload(&mut w, &mut interaction, player_key, &payload);
                }
                sync_inventory(conn, &state, player_key).await;
                flush_player_teleport_intents(
                    conn, &state, player_key, &mut movement_session, &mut sim_player,
                ).await?;
            }
            // E122/E127: serverbound `interact`（SB 26）。E122 喂食繁殖；
            // E127 同一入口补驯服（wolf/cat）与村民交易。
            Ok(Ok(Some((SB_INTERACT, payload)))) if game_entered => {
                let Some(player_entity_id) = player_entity_id else { continue };
                if let Some((entity, hand, loc, secondary)) =
                    crate::block_interaction::decode_interact(&payload)
                {
                    let eid = entity.max(0) as u32;
                    // E151: 右击矿车 → 上车；再次右击 → 下车（CB 109）。
                    let cart_action: Option<(Vec<u32>, (f64, f64, f64))> = {
                        let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        match w.minecart_pos(eid) {
                            Some(pos) => {
                                let passengers = if w.minecart_rider(eid) == Some(player_key) {
                                    w.dismount_minecart(eid, player_key);
                                    Some(Vec::new())
                                } else {
                                    match w.seat_minecart(eid, player_key) {
                                        Some(true) => Some(vec![player_entity_id]),
                                        _ => None,
                                    }
                                };
                                passengers.map(|p| (p, pos))
                            }
                            None => None,
                        }
                    };
                    if let Some((passengers, pos)) = cart_action {
                        let pkt = crate::game_packets_extra::encode_set_passengers(eid, &passengers);
                        let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        w.broadcast_entity(
                            crate::game_packets_data::CB_SET_PASSENGERS,
                            pkt,
                            pos,
                            entity_range(crate::minecart::minecart_entity_type_id()),
                        );
                        if passengers.is_empty() {
                            w.set_player_pos(player_key, pos);
                        }
                        continue;
                    }
                    let stand_result: Option<bool> = {
                        let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        // `ArmorStand.interact` mutates the stand's equipment
                        // and the player's hand; the inventory sync below sends
                        // both the CB 104 broadcast and the hand correction.
                        w.armor_stands
                            .contains_key(&eid)
                            .then(|| w.armor_stand_interact(player_key, eid, hand, loc))
                    };
                    if let Some(changed) = stand_result {
                        if changed {
                            sync_inventory(conn, &state, player_key).await;
                        }
                        continue;
                    }
                    // MC30 decorative entities: `Interaction#interact` records
                    // the `PlayerAction` and returns CONSUME; `Display` does not
                    // override `Entity#interact`, so its right-click is a PASS
                    // with no server state change.
                    let decorative_result: Option<bool> = {
                        let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        if w.interactions.contains_key(&eid) {
                            Some(w.interaction_interact(player_key, eid, hand))
                        } else if w.displays.contains_key(&eid) {
                            Some(false)
                        } else {
                            None
                        }
                    };
                    if decorative_result.is_some() {
                        continue;
                    }
                    let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    if w.is_mob_dying(eid) {
                        // A dying mob no longer accepts feeding, taming, or a
                        // trade-screen open request.
                        continue;
                    }
                    let inv = w.join_inventory(player_key);
                    let selected = inv.selected();
                    let held = inv.slot(selected);
                    let item_id = held.item;
                    let item_path = item_id
                        .and_then(|i| crate::items::item_registry().name_of(i as usize))
                        .unwrap_or("")
                        .to_string();
                    let mob_path = w.mob_path(eid).unwrap_or("").to_string();
                    if std::env::var_os("MC_DEBUG_INTERACT").is_some() {
                        let item = held.item
                            .and_then(|id| crate::items::item_registry().name_of(id as usize))
                            .unwrap_or("air");
                        println!(
                            "[interact] entity_interact player={} target={} mob={} hand={} location={:.3},{:.3},{:.3} secondary={} selected_before={} item_before={} count_before={}",
                            player_key, eid, mob_path, hand, loc.0, loc.1, loc.2, secondary,
                            selected, item, held.count,
                        );
                    }
                    let player_uuid = w.player_uuids.get(&player_key).copied()
                        .unwrap_or(crypt::offline_player_uuid("Player"));
                    let tick = w.mob_ai.game_time;

                    // ── E127 驯服（TamableAnimal#mobInteract）────────────────
                    if mob_path == "wolf" || mob_path == "cat" {
                        let (outcome, consume) = crate::e127::tame_interact(
                            &mob_path, eid, Some(&item_path), player_uuid,
                            w.tame_states.get(&eid).copied(), w.seed, tick,
                        );
                        if consume {
                            if let Some(item) = item_id {
                                let left = held.count.saturating_sub(1);
                                let inv = w.join_inventory(player_key);
                                inv.set_slot(selected, if left == 0 {
                                    crate::inventory::Stack::EMPTY
                                } else {
                                    crate::inventory::Stack::of(item, left)
                                });
                                inv.dirty = true;
                            }
                        }
                        match outcome {
                            crate::e127::TameOutcome::Tamed(state)
                            | crate::e127::TameOutcome::ToggleSit(state) => {
                                w.tame_states.insert(eid, state);
                                w.pending_client_packets.push((
                                    CB_SET_ENTITY_DATA,
                                    crate::e127::encode_tame(eid, state.flags,
                                                             state.owner.as_ref()),
                                ));
                                w.pending_client_packets.push((
                                    CB_ENTITY_EVENT,
                                    crate::death::encode_entity_event(eid as i32, 7),
                                ));
                            }
                            crate::e127::TameOutcome::Failed => {
                                w.pending_client_packets.push((
                                    CB_ENTITY_EVENT,
                                    crate::death::encode_entity_event(eid as i32, 6),
                                ));
                            }
                            crate::e127::TameOutcome::CollarChanged(state) => {
                                w.tame_states.insert(eid, state);
                                w.pending_client_packets.push((
                                    CB_SET_ENTITY_DATA,
                                    crate::e127::encode_collar(eid, state.collar),
                                ));
                            }
                            crate::e127::TameOutcome::Healed(state, amount) => {
                                w.tame_states.insert(eid, state);
                                if let Some(v) = w.mob_vitals.get_mut(&eid) {
                                    v.heal(amount as f32);
                                }
                                w.pending_client_packets.push((
                                    CB_ENTITY_EVENT,
                                    crate::death::encode_entity_event(eid as i32, 7),
                                ));
                            }
                            _ => {}
                        }
                    // ── E127 村民交易（Merchant#openTradingScreen）───────────
                    } else if mob_path == "villager" {
                        let is_baby = w.mobs.get(&eid).map(|m| m.is_baby()).unwrap_or(false);
                        if !is_baby {
                            // `Merchant#openTradingScreen`: CB 60 open_screen
                            // -> CB 101 villager data -> CB 53 merchant_offers.
                            let container = w.open_merchant_menu(player_key, eid);
                            let profession = w.villager_profession(eid);
                            let (level, xp) = {
                                let m = w.open_merchant(eid, profession);
                                (m.villager_level, m.villager_xp)
                            };
                            w.pending_client_packets.push((
                                CB_OPEN_SCREEN,
                                crate::e127::encode_open_merchant_screen(container),
                            ));
                            // CB 101: `DATA_VILLAGER_DATA` (type / profession /
                            // level) — the client needs it for the trade UI.
                            w.pending_client_packets.push((
                                CB_SET_ENTITY_DATA,
                                crate::e127::encode_villager_metadata(
                                    eid,
                                    crate::e127::villager_type_for_entity(eid),
                                    crate::e127::profession_id(profession),
                                    level,
                                ),
                            ));
                            let offers = {
                                let m = w.open_merchant(eid, profession);
                                m.wire_offers()
                            };
                            w.pending_client_packets.push((
                                CB_MERCHANT_OFFERS,
                                crate::game_packets_extra::encode_merchant_offers(
                                    container, &offers, level, xp, true, true,
                                ),
                            ));
                        }
                        if !is_baby {
                            let profession = w.villager_profession(eid);
                            let container = 1u32;
                            // vanilla 顺序：CB 60 open_screen → CB 53 merchant_offers
                            w.pending_client_packets.push((
                                CB_OPEN_SCREEN,
                                crate::e127::encode_open_merchant_screen(container),
                            ));
                            w.pending_client_packets.push((
                                CB_MERCHANT_OFFERS,
                                crate::e127::encode_villager_offers(container, profession),
                            ));
                        }
                    // ── E122 喂食繁殖（Animal#mobInteract）──────────────────
                    } else if let Some(item) = item_id {
                        match w.feed_mob(eid, &item_path) {
                            crate::block_interaction::FeedOutcome::Loved => {
                                let left = held.count.saturating_sub(1);
                                let inv = w.join_inventory(player_key);
                                inv.set_slot(
                                    selected,
                                    if left == 0 {
                                        crate::inventory::Stack::EMPTY
                                    } else {
                                        crate::inventory::Stack::of(item, left)
                                    },
                                );
                                inv.dirty = true;
                                if let Some(pos) = w.mobs.get(&eid).map(|m| m.pos()) {
                                    let payload = crate::game_packets_extra::encode_level_particles(
                                        &crate::game_packets_extra::simple_particle(
                                            crate::sound_particle::particle_id("heart").unwrap_or(0),
                                        ),
                                        false,
                                        false,
                                        pos,
                                        (0.3, 0.3, 0.3),
                                        (0.0, 0.0, 0.0),
                                        3,
                                        0,
                                    );
                                    w.pending_client_packets
                                        .push((crate::game_packets_data::CB_LEVEL_PARTICLES, payload));
                                }
                            }
                            other => {
                                if std::env::var("MC_DEBUG_INTERACT").is_ok() {
                                    println!("[interact] mob {eid} item {item_path} -> {}",
                                              other.name());
                                }
                            }
                        }
                    }
                    if std::env::var_os("MC_DEBUG_INTERACT").is_some() {
                        let after = w.inventories.get(&player_key).map(|inv| inv.slot(selected))
                            .unwrap_or(crate::inventory::Stack::EMPTY);
                        let item = after.item
                            .and_then(|id| crate::items::item_registry().name_of(id as usize))
                            .unwrap_or("air");
                        println!(
                            "[interact] entity_interact_result player={} target={} mob={} selected_after={} item_after={} count_after={}",
                            player_key, eid, mob_path, selected, item, after.count,
                        );
                    }
                }
            }
            // E127: serverbound `select_trade` (SB 52) = 单个 varint offer 下标。
            // `MerchantMenu#setSelectionHint` 只校验范围、把背包物品挪进支付槽，
            // 不在这里扣款成交（成交走 container_click）。
            Ok(Ok(Some((SB_SELECT_TRADE, payload)))) if game_entered => {
                let mut off = 0usize;
                let index = p::read_varint(&payload, &mut off);
                let updated = {
                    let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    let menu = world
                        .open_menu(player_key)
                        .map(|m| (m.kind, m.pos.0 as u32));
                    match menu {
                        Some((crate::containers::MenuKind::Merchant, villager)) => {
                            // E136: validate against this villager's actual
                            // offer list (professions have 2–3 offers).
                            if world.is_mob_dying(villager) {
                                false
                            } else {
                            let profession = world.villager_profession(villager);
                            let offers = world.open_merchant(villager, profession).offers.len() as u32;
                            if index < offers {
                                world.selected_trades.insert(player_key, index);
                                // `MerchantContainer#setSelectionHint` ->
                                // `updateSellItem`.
                                world.refresh_merchant_result(player_key, villager, index);
                                true
                            } else {
                                false
                            }
                            }
                        }
                        _ => false,
                    }
                };
                if updated {
                    sync_menu(conn, &state, player_key).await;
                }
            }
            // Serverbound `player_input` (SB 43) is the 26.3 one-byte Input
            // flags record; retain shift presses and releases independently
            // of the existing minecart stopRiding behavior.
            Ok(Ok(Some((SB_PLAYER_INPUT, payload)))) if game_entered => {
                let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                handle_player_input_payload(
                    &mut world,
                    player_key,
                    &payload,
                    movement_session.has_client_loaded(),
                )?;
            }
            // E77: serverbound `player_command` (SB 37) =
            // `[varint entityId][varint Action][varint data]`。
            // `Action`：0 STOP_SLEEPING / 1 START_SPRINTING / 2 STOP_SPRINTING /
            // 3 START_RIDING_JUMP / 4 STOP_RIDING_JUMP / 5 OPEN_INVENTORY /
            // 6 START_FALL_FLYING。这里只关心冲刺（疲劳来源）。
            Ok(Ok(Some((SB_PLAYER_COMMAND, payload)))) if game_entered => {
                if let Some((action, _data)) = crate::death::decode_player_command(&payload) {
                    if action == 0 {
                        // 原生 `ServerGamePacketListenerImpl#handlePlayerCommand`：
                        // action 0 STOP_SLEEPING 主动起床（不是 client_command）。
                        // 成功时给追踪者与自己发 CB 2 animate action 0，并
                        // 用 CB 73 把站姿位置同步回客户端。
                        let woke = {
                            let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                            world.stop_sleeping(player_key, false)
                        };
                        if woke {
                            let entity_id = {
                                let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                                world.player_entity_ids.get(&player_key).copied().unwrap_or(0)
                            };
                            let mut animate = Vec::new();
                            crate::protocol::write_varint(&mut animate, entity_id);
                            animate.push(0);
                            let _ = conn.write_packet_plain(CB_ANIMATE, &animate).await;
                            let (pos, rot) = {
                                let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                                (world.players.get(&player_key).copied().unwrap_or((0.0, 0.0, 0.0)),
                                 world.player_rot.get(&player_key).copied().unwrap_or((0.0, 0.0)))
                            };
                            let teleport = movement_session.begin_teleport(pos, rot.0, rot.1);
                            let payload = crate::death::encode_player_position(
                                teleport.teleport_id, pos, (0.0, 0.0, 0.0),
                                rot.0, rot.1, crate::death::RELATIVE_NONE,
                            );
                            let _ = conn.write_packet_plain(CB_PLAYER_POSITION, &payload).await;
                            sim_player = Some(crate::simulation::SimPlayer::new(crate::core::Vec3::new(pos.0, pos.1, pos.2)));
                        }
                        continue;
                    }
                    let player = sim_player
                        .get_or_insert_with(|| crate::simulation::SimPlayer::new(Vec3::new(0.0, 64.0, 0.0)));
                    match action {
                        1 => player.sprinting = true,
                        2 => player.sprinting = false,
                        _ => {}
                    }
                    if action == 1 || action == 2 {
                        state.world.lock().unwrap_or_else(|e| e.into_inner())
                            .set_player_sprinting(player_key, action == 1);
                    } else if action == 6 {
                        // START_FALL_FLYING changes dimensions; no collider/pose
                        // resolver exists yet, so keep fluid classification Unknown.
                        state.world.lock().unwrap_or_else(|e| e.into_inner())
                            .mark_player_pose_unknown(player_key);
                    }
                }
            }
            // E66: serverbound `set_carried_item` (SB 47) = `[short slot]`.
            Ok(Ok(Some((SB_SET_CARRIED_ITEM, payload)))) if game_entered => {
                if let Some(slot) = crate::inventory::decode_set_carried_item(&payload) {
                    {
                        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        match world.inventories.get_mut(&player_key) {
                            Some(inv) => inv.set_selected(slot),
                            None => false,
                        };
                    }
                    // Vanilla updates the selected slot silently; it does not
                    // echo a clientbound `set_held_slot` packet here.
                }
            }
            // R04.3a1: 26.3 `ServerboundContainerButtonClickPacket` (SB 17)
            // = `[varint containerId][varint buttonId]`. Vanilla ignores a
            // wrong window/spectator/invalid menu before touching the recipe.
            // R04.3a2: SB 49 carries one UTF-8 FriendlyByteBuf string and
            // operates on the current AnvilMenu.
            Ok(Ok(Some((SB_RENAME_ITEM, payload)))) if game_entered => {
                let mut off = 0usize;
                let Some(name) = p::read_string_bounded(&payload, &mut off, 32_767 * 3, 32_767)
                else {
                    continue;
                };
                if off != payload.len() {
                    continue;
                }
                let update = {
                    let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    world.set_anvil_item_name(player_key, &name)
                };
                let Some((container_id, state_id, result, cost)) = update else {
                    continue;
                };
                let result_packet = crate::inventory::encode_set_slot(
                    container_id,
                    state_id,
                    crate::containers::ANVIL_RESULT_SLOT as i32,
                    &result,
                );
                let _ = conn
                    .write_packet_plain(CB_CONTAINER_SET_SLOT, &result_packet)
                    .await;
                let data_packet = crate::furnace::encode_container_set_data(
                    container_id,
                    0,
                    cost as u16,
                );
                let _ = conn
                    .write_packet_plain(CB_CONTAINER_SET_DATA, &data_packet)
                    .await;
            }
            Ok(Ok(Some((SB_CONTAINER_BUTTON_CLICK, payload)))) if game_entered => {
                let Some(button) = crate::containers::decode_button_click(&payload) else {
                    continue;
                };
                let open = {
                    let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    world.open_menu(player_key).map(|menu| (menu.container_id, menu.kind))
                };
                if let Some((cid, crate::containers::MenuKind::Enchanting)) = open {
                    if cid != button.container_id { continue; }
                    let outcome = {
                        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        world.click_enchantment_button(
                            player_key, button.button_id,
                        )
                    };
                    let Some((state_id, updates)) = outcome else {
                        continue;
                    };
                    for (slot, stack) in &updates {
                        let payload = crate::inventory::encode_set_slot(
                            cid, state_id, *slot as i32, stack,
                        );
                        let _ = conn.write_packet_plain(CB_CONTAINER_SET_SLOT, &payload).await;
                    }
                    sync_menu(conn, &state, player_key).await;
                    sync_inventory(conn, &state, player_key).await;
                    sync_enchanting_data(conn, &state, player_key).await;
                    continue;
                }
                match open {
                    Some((cid, crate::containers::MenuKind::Stonecutter))
                        if cid == button.container_id => {}
                    _ => continue,
                }
                if button.button_id < i16::MIN as i32 || button.button_id > i16::MAX as i32 {
                    continue;
                }
                let (state_id, result) = {
                    let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    let Some((result, _input)) =
                        world.select_stonecutter_recipe(player_key, button.button_id as i16)
                    else {
                        // Duplicate selection or out-of-range index: vanilla
                        // either returns false or acknowledges without a
                        // state change, so no CB 19/CB 20 is emitted.
                        continue;
                    };
                    let state_id = match world.menus.get_mut(&player_key) {
                        Some(menu) => {
                            menu.state_id = (menu.state_id + 1) & 0x7fff;
                            menu.state_id
                        }
                        None => continue,
                    };
                    (state_id, result)
                };
                let cid = button.container_id;
                let payload = crate::furnace::encode_container_set_data(
                    cid,
                    0,
                    button.button_id as i16 as u16,
                );
                let _ = conn.write_packet_plain(CB_CONTAINER_SET_DATA, &payload).await;
                let payload = crate::inventory::encode_set_slot(
                    cid,
                    state_id,
                    crate::containers::STONECUTTER_RESULT_SLOT as i32,
                    &result,
                );
                let _ = conn.write_packet_plain(CB_CONTAINER_SET_SLOT, &payload).await;
            }
            // `ServerboundSetBeaconPacket`: the open `BeaconMenu` validates the
            // two effects against the beacon level and consumes the payment.
            Ok(Ok(Some((SB_SET_BEACON, payload)))) if game_entered => {
                let Some((primary, secondary)) = crate::beacon::decode_set_beacon(&payload) else {
                    continue;
                };
                let name_of = |registry_id: u32| {
                    let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    world.component_context
                        .name_by_registry("minecraft:mob_effect", registry_id)
                        .map(|name| name.strip_prefix("minecraft:").unwrap_or(name).to_string())
                        .or_else(|| crate::mob_effects::MOB_EFFECTS.by_id(registry_id as usize)
                            .map(|effect| effect.path.to_string()))
                };
                let primary_name = primary.and_then(name_of);
                let secondary_name = secondary.and_then(name_of);
                let applied = {
                    let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    world.beacon_apply_effects(
                        player_key, primary_name.as_deref(), secondary_name.as_deref())
                };
                if applied {
                    sync_menu(conn, &state, player_key).await;
                    sync_inventory(conn, &state, player_key).await;
                    sync_beacon_data(conn, &state, player_key).await;
                }
            }
            // E67: serverbound `container_click` (SB 18 in 26.3).
            Ok(Ok(Some((SB_CONTAINER_CLICK, payload)))) if game_entered => {
                if let Some(click) = crate::containers::decode_click(&payload) {
                    // R02: one authoritative entry for every container click.
                    //
                    // Vanilla `handleContainerClick` (:2003) drops a packet whose
                    // container id is not this player's current menu, (:2015)
                    // drops an out-of-range slot, and a stale state id is
                    // *applied* and then answered with `broadcastFullState`
                    // (:2019/:2029). The client's changed-slot map and carried
                    // stack are only ever a prediction.
                    let open_menu = {
                        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        world
                            .open_menu(player_key)
                            .map(|menu| (menu.container_id, menu.kind, menu.state_id))
                    };
                    match open_menu {
                        Some((container_id, _, _)) if container_id != click.container_id => {
                            continue;
                        }
                        None if click.container_id != crate::inventory::PLAYER_CONTAINER_ID => {
                            continue;
                        }
                        _ => {}
                    }
                    if click.container_id == crate::inventory::PLAYER_CONTAINER_ID
                        && open_menu.is_none()
                    {
                        // Container 0: server grid/result/cursor are authoritative.
                        let outcome = {
                            let mut world =
                                state.world.lock().unwrap_or_else(|e| e.into_inner());
                            world.click_player_menu(player_key, &click)
                        };
                        let Some(outcome) = outcome else {
                            // Invalid slot/input: no authoritative mutation.
                            continue;
                        };
                        for (slot, stack) in &outcome.updates {
                            let payload = crate::inventory::encode_set_slot(
                                crate::inventory::PLAYER_CONTAINER_ID,
                                outcome.state_id,
                                *slot as i32,
                                stack,
                            );
                            let _ =
                                conn.write_packet_plain(CB_CONTAINER_SET_SLOT, &payload).await;
                        }
                        // The cursor only travels inside CB 19, so corrections
                        // and cursor changes are one full container 0 sync.
                        if outcome.applied || outcome.needs_full_resync() {
                            {
                                let mut world =
                                    state.world.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some(inv) = world.inventories.get_mut(&player_key) {
                                    inv.dirty = true;
                                }
                            }
                            sync_inventory(conn, &state, player_key).await;
                            // R04.4: an armor-slot change must also update every
                            // observer's entity equipment (CB 104).
                            let armor_touched = outcome.updates.iter().any(|(slot, _)| {
                                (crate::containers::PLAYER_ARMOR_SLOT_START
                                    ..crate::containers::PLAYER_ARMOR_SLOT_END)
                                    .contains(slot)
                            });
                            if armor_touched {
                                sync_player_equipment(conn, &state, player_key).await;
                            }
                        }
                        // Thrown / dropped stacks became real item entities in
                        // `world.dropped_items`; the entity tracker spawns them.
                        continue;
                    }
                    let ctx = {
                        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        world
                            .open_menu(player_key)
                            .map(|menu| crate::containers::MenuContext {
                                container_id: menu.container_id,
                                state_id: menu.state_id,
                                slot_count: menu.kind.total_slots() as i16,
                                kind: Some(menu.kind),
                            })
                    };
                    // R04: official semantics for every menu
                    // (`handleContainerClick` :2003/:2015 drop the packet,
                    // :2019 applies a stale click and resyncs afterwards).
                    if let Some(ctx) = &ctx {
                        if let crate::containers::ClickVerdict::Reject(_) =
                            crate::containers::judge_menu_click(ctx, &click)
                        {
                            continue;
                        }
                    }
                    // R04.2: the furnace menu (input/fuel/result) runs through
                    // the same authoritative engine.
                    let furnace_menu = {
                        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        world
                            .open_menu(player_key)
                            .filter(|m| m.kind.is_furnace())
                            .map(|m| m.container_id)
                    };
                    if let Some(container_id) = furnace_menu {
                        let outcome = {
                            let mut world =
                                state.world.lock().unwrap_or_else(|e| e.into_inner());
                            world.click_furnace(player_key, &click)
                        };
                        let Some(outcome) = outcome else {
                            continue;
                        };
                        if !outcome.awarded_recipes.is_empty() {
                            let payload = encode_cooking_recipe_awards(&outcome.awarded_recipes);
                            conn.write_packet_plain(
                                crate::game_packets_data::CB_RECIPE_BOOK_ADD,
                                &payload,
                            )
                            .await?;
                        }
                        for (slot, stack) in &outcome.updates {
                            let payload = crate::inventory::encode_set_slot(
                                container_id,
                                outcome.state_id,
                                *slot as i32,
                                stack,
                            );
                            let _ =
                                conn.write_packet_plain(CB_CONTAINER_SET_SLOT, &payload).await;
                        }
                        if outcome.applied || outcome.needs_full_resync() {
                            {
                                let mut world =
                                    state.world.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some(inv) = world.inventories.get_mut(&player_key) {
                                    inv.dirty = true;
                                }
                            }
                            sync_menu(conn, &state, player_key).await;
                            sync_inventory(conn, &state, player_key).await;
                        }
                        sync_furnace_data(conn, &state, player_key).await;
                        continue;
                    }

                    let brewing_menu = {
                        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        world.open_menu(player_key)
                            .filter(|menu| menu.kind == crate::containers::MenuKind::BrewingStand)
                            .map(|menu| menu.container_id)
                    };
                    if let Some(container_id) = brewing_menu {
                        let outcome = {
                            let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                            world.click_brewing_stand(player_key, &click)
                        };
                        let Some(outcome) = outcome else { continue };
                        for (slot, stack) in &outcome.updates {
                            let payload = crate::inventory::encode_set_slot(
                                container_id,
                                outcome.state_id,
                                *slot as i32,
                                stack,
                            );
                            let _ = conn.write_packet_plain(CB_CONTAINER_SET_SLOT, &payload).await;
                        }
                        if outcome.applied || outcome.needs_full_resync() {
                            {
                                let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some(inv) = world.inventories.get_mut(&player_key) {
                                    inv.dirty = true;
                                }
                            }
                            sync_menu(conn, &state, player_key).await;
                            sync_inventory(conn, &state, player_key).await;
                        }
                        sync_brewing_data(conn, &state, player_key).await;
                        continue;
                    }

                    // R04.3a: the stonecutter menu (1 ingredient + result)
                    // runs through its own authoritative SlotAccess view.
                    let stonecutter_menu = {
                        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        world
                            .open_menu(player_key)
                            .filter(|m| m.kind == crate::containers::MenuKind::Stonecutter)
                            .map(|m| m.container_id)
                    };
                    if let Some(container_id) = stonecutter_menu {
                        let outcome = {
                            let mut world =
                                state.world.lock().unwrap_or_else(|e| e.into_inner());
                            world.click_stonecutter(player_key, &click)
                        };
                        let Some(outcome) = outcome else {
                            continue;
                        };
                        for (slot, stack) in &outcome.updates {
                            let payload = crate::inventory::encode_set_slot(
                                container_id,
                                outcome.state_id,
                                *slot as i32,
                                stack,
                            );
                            let _ =
                                conn.write_packet_plain(CB_CONTAINER_SET_SLOT, &payload).await;
                        }
                        if outcome.applied || outcome.needs_full_resync() {
                            {
                                let mut world =
                                    state.world.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some(inv) = world.inventories.get_mut(&player_key) {
                                    inv.dirty = true;
                                }
                            }
                            sync_menu(conn, &state, player_key).await;
                            sync_inventory(conn, &state, player_key).await;
                        }
                        sync_stonecutter_data(conn, &state, player_key).await;
                        continue;
                    }

                    // `EnchantmentMenu`: item/lapis slots plus the three
                    // derived offers (`enchantment` MenuType 13).
                    let crafter_menu = {
                        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        world.open_menu(player_key)
                            .filter(|m| m.kind == crate::containers::MenuKind::Crafter)
                            .map(|m| m.container_id)
                    };
                    if let Some(container_id) = crafter_menu {
                        let outcome = {
                            let mut world =
                                state.world.lock().unwrap_or_else(|e| e.into_inner());
                            world.click_crafter(player_key, &click)
                        };
                        let Some(outcome) = outcome else {
                            continue;
                        };
                        for (slot, stack) in &outcome.updates {
                            let payload = crate::inventory::encode_set_slot(
                                container_id, outcome.state_id, *slot as i32, stack);
                            let _ = conn.write_packet_plain(CB_CONTAINER_SET_SLOT, &payload).await;
                        }
                        if outcome.applied || outcome.needs_full_resync() {
                            {
                                let mut world =
                                    state.world.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some(inv) = world.inventories.get_mut(&player_key) {
                                    inv.dirty = true;
                                }
                            }
                            sync_menu(conn, &state, player_key).await;
                            sync_inventory(conn, &state, player_key).await;
                        }
                        sync_crafter_data(conn, &state, player_key).await;
                        continue;
                    }

                    let cartography_menu = {
                        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        world.open_menu(player_key)
                            .filter(|m| m.kind == crate::containers::MenuKind::Cartography)
                            .map(|m| m.container_id)
                    };
                    if let Some(container_id) = cartography_menu {
                        let outcome = {
                            let mut world =
                                state.world.lock().unwrap_or_else(|e| e.into_inner());
                            world.click_cartography(player_key, &click)
                        };
                        let Some(outcome) = outcome else {
                            continue;
                        };
                        for (slot, stack) in &outcome.updates {
                            let payload = crate::inventory::encode_set_slot(
                                container_id,
                                outcome.state_id,
                                *slot as i32,
                                stack,
                            );
                            let _ =
                                conn.write_packet_plain(CB_CONTAINER_SET_SLOT, &payload).await;
                        }
                        if outcome.applied || outcome.needs_full_resync() {
                            {
                                let mut world =
                                    state.world.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some(inv) = world.inventories.get_mut(&player_key) {
                                    inv.dirty = true;
                                }
                            }
                            sync_menu(conn, &state, player_key).await;
                            sync_inventory(conn, &state, player_key).await;
                        }
                        continue;
                    }

                    let beacon_menu = {
                        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        world.open_menu(player_key)
                            .filter(|m| m.kind == crate::containers::MenuKind::Beacon)
                            .map(|m| m.container_id)
                    };
                    if let Some(container_id) = beacon_menu {
                        let outcome = {
                            let mut world =
                                state.world.lock().unwrap_or_else(|e| e.into_inner());
                            world.click_beacon(player_key, &click)
                        };
                        let Some(outcome) = outcome else {
                            continue;
                        };
                        for (slot, stack) in &outcome.updates {
                            let payload = crate::inventory::encode_set_slot(
                                container_id,
                                outcome.state_id,
                                *slot as i32,
                                stack,
                            );
                            let _ =
                                conn.write_packet_plain(CB_CONTAINER_SET_SLOT, &payload).await;
                        }
                        if outcome.applied || outcome.needs_full_resync() {
                            {
                                let mut world =
                                    state.world.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some(inv) = world.inventories.get_mut(&player_key) {
                                    inv.dirty = true;
                                }
                            }
                            sync_menu(conn, &state, player_key).await;
                            sync_inventory(conn, &state, player_key).await;
                        }
                        sync_beacon_data(conn, &state, player_key).await;
                        continue;
                    }

                    let loom_menu = {
                        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        world.open_menu(player_key)
                            .filter(|m| m.kind == crate::containers::MenuKind::Loom)
                            .map(|m| m.container_id)
                    };
                    if let Some(container_id) = loom_menu {
                        let outcome = {
                            let mut world =
                                state.world.lock().unwrap_or_else(|e| e.into_inner());
                            world.click_loom(player_key, &click)
                        };
                        let Some(outcome) = outcome else {
                            continue;
                        };
                        for (slot, stack) in &outcome.updates {
                            let payload = crate::inventory::encode_set_slot(
                                container_id,
                                outcome.state_id,
                                *slot as i32,
                                stack,
                            );
                            let _ =
                                conn.write_packet_plain(CB_CONTAINER_SET_SLOT, &payload).await;
                        }
                        if outcome.applied || outcome.needs_full_resync() {
                            {
                                let mut world =
                                    state.world.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some(inv) = world.inventories.get_mut(&player_key) {
                                    inv.dirty = true;
                                }
                            }
                            sync_menu(conn, &state, player_key).await;
                            sync_inventory(conn, &state, player_key).await;
                        }
                        sync_loom_data(conn, &state, player_key).await;
                        continue;
                    }

                    let smithing_menu = {
                        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        world.open_menu(player_key)
                            .filter(|m| m.kind == crate::containers::MenuKind::Smithing)
                            .map(|m| m.container_id)
                    };
                    if let Some(container_id) = smithing_menu {
                        let outcome = {
                            let mut world =
                                state.world.lock().unwrap_or_else(|e| e.into_inner());
                            world.click_smithing(player_key, &click)
                        };
                        let Some(outcome) = outcome else {
                            continue;
                        };
                        for (slot, stack) in &outcome.updates {
                            let payload = crate::inventory::encode_set_slot(
                                container_id,
                                outcome.state_id,
                                *slot as i32,
                                stack,
                            );
                            let _ =
                                conn.write_packet_plain(CB_CONTAINER_SET_SLOT, &payload).await;
                        }
                        if outcome.applied || outcome.needs_full_resync() {
                            {
                                let mut world =
                                    state.world.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some(inv) = world.inventories.get_mut(&player_key) {
                                    inv.dirty = true;
                                }
                            }
                            sync_menu(conn, &state, player_key).await;
                            sync_inventory(conn, &state, player_key).await;
                        }
                        sync_smithing_data(conn, &state, player_key).await;
                        continue;
                    }

                    let grindstone_menu = {
                        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        world.open_menu(player_key)
                            .filter(|m| m.kind == crate::containers::MenuKind::Grindstone)
                            .map(|m| m.container_id)
                    };
                    if let Some(container_id) = grindstone_menu {
                        let outcome = {
                            let mut world =
                                state.world.lock().unwrap_or_else(|e| e.into_inner());
                            world.click_grindstone(player_key, &click)
                        };
                        let Some(outcome) = outcome else {
                            continue;
                        };
                        for (slot, stack) in &outcome.updates {
                            let payload = crate::inventory::encode_set_slot(
                                container_id,
                                outcome.state_id,
                                *slot as i32,
                                stack,
                            );
                            let _ =
                                conn.write_packet_plain(CB_CONTAINER_SET_SLOT, &payload).await;
                        }
                        if outcome.applied || outcome.needs_full_resync() {
                            {
                                let mut world =
                                    state.world.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some(inv) = world.inventories.get_mut(&player_key) {
                                    inv.dirty = true;
                                }
                            }
                            sync_menu(conn, &state, player_key).await;
                            sync_inventory(conn, &state, player_key).await;
                        }
                        continue;
                    }

                    let enchanting_menu = {
                        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        world.open_menu(player_key)
                            .filter(|m| m.kind == crate::containers::MenuKind::Enchanting)
                            .map(|m| m.container_id)
                    };
                    if let Some(container_id) = enchanting_menu {
                        let outcome = {
                            let mut world =
                                state.world.lock().unwrap_or_else(|e| e.into_inner());
                            world.click_enchanting(player_key, &click)
                        };
                        let Some(outcome) = outcome else {
                            continue;
                        };
                        for (slot, stack) in &outcome.updates {
                            let payload = crate::inventory::encode_set_slot(
                                container_id,
                                outcome.state_id,
                                *slot as i32,
                                stack,
                            );
                            let _ =
                                conn.write_packet_plain(CB_CONTAINER_SET_SLOT, &payload).await;
                        }
                        if outcome.applied || outcome.needs_full_resync() {
                            {
                                let mut world =
                                    state.world.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some(inv) = world.inventories.get_mut(&player_key) {
                                    inv.dirty = true;
                                }
                            }
                            sync_menu(conn, &state, player_key).await;
                            sync_inventory(conn, &state, player_key).await;
                        }
                        sync_enchanting_data(conn, &state, player_key).await;
                        continue;
                    }

                    // R04.1: the crafting table (3×3) runs through the same
                    // authoritative engine as container 0.
                    let crafting_menu = {
                        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        world
                            .open_menu(player_key)
                            .filter(|m| m.kind == crate::containers::MenuKind::Crafting)
                            .map(|m| m.container_id)
                    };
                    if let Some(container_id) = crafting_menu {
                        let outcome = {
                            let mut world =
                                state.world.lock().unwrap_or_else(|e| e.into_inner());
                            world.click_crafting_table(player_key, &click)
                        };
                        let Some(outcome) = outcome else {
                            continue;
                        };
                        for (slot, stack) in &outcome.updates {
                            let payload = crate::inventory::encode_set_slot(
                                container_id,
                                outcome.state_id,
                                *slot as i32,
                                stack,
                            );
                            let _ =
                                conn.write_packet_plain(CB_CONTAINER_SET_SLOT, &payload).await;
                        }
                        // The cursor and the full grid only travel in CB 19.
                        if outcome.applied || outcome.needs_full_resync() {
                            {
                                let mut world =
                                    state.world.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some(inv) = world.inventories.get_mut(&player_key) {
                                    inv.dirty = true;
                                }
                            }
                            sync_menu(conn, &state, player_key).await;
                            sync_inventory(conn, &state, player_key).await;
                        }
                        continue;
                    }

                    // E129: a merchant window click on RESULT (slot 2)
                    // settles the trade (`MerchantResultSlot#onTake`).
                    let merchant_villager = {
                        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        match world.open_menu(player_key) {
                            Some(m) if m.kind == crate::containers::MenuKind::Merchant => {
                                Some((m.container_id, m.pos.0 as u32))
                            }
                            _ => None,
                        }
                    };
                    if let Some((container_id, _villager)) = merchant_villager {
                        if click.container_id == container_id
                            && click.slot == crate::containers::MERCHANT_RESULT_SLOT
                        {
                            // E136: settle from the MerchantContainer payment
                            // slots (`MerchantResultSlot#onTake`), not from the
                            // player inventory.
                            let traded = {
                                let mut world =
                                    state.world.lock().unwrap_or_else(|e| e.into_inner());
                                world.take_merchant_result(player_key)
                            };
                            // The refreshed CB 53 (uses / demand / sold-out) was
                            // queued by the settlement; the window contents and
                            // the player inventory both change, so re-sync both.
                            sync_menu(conn, &state, player_key).await;
                            sync_inventory(conn, &state, player_key).await;
                            // RESULT is never handlable by the generic click
                            // path (`MerchantResultSlot#mayPlace`/`mayPickup`),
                            // so this click is fully consumed here.
                            let _ = traded;
                            continue;
                        }
                    }

                    let (outcome, anvil_cost_changed) = {
                        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                        let before = world.anvil_cost(player_key);
                        let outcome = world.click_menu(player_key, &click);
                        let after = world.anvil_cost(player_key);
                        (outcome, before != after)
                    };
                    if let Some(crate::containers::MenuClickResult::ResyncRequired) = outcome {
                        sync_menu(conn, &state, player_key).await;
                        sync_inventory(conn, &state, player_key).await;
                        continue;
                    }
                    if let Some(crate::containers::MenuClickResult::Applied {
                        state_id,
                        updates,
                        full_resync,
                    }) = outcome
                    {
                        // `updates` is empty for a no-op click, which therefore
                        // sends nothing at all (vanilla `broadcastChanges`).
                        let container_id = {
                            let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                            world.open_menu(player_key).map(|m| m.container_id).unwrap_or(0)
                        };
                        for (slot, stack) in updates {
                            let payload = crate::inventory::encode_set_slot(
                                container_id,
                                state_id,
                                slot as i32,
                                &stack,
                            );
                            let _ = conn.write_packet_plain(CB_CONTAINER_SET_SLOT, &payload).await;
                        }
                        // The carried stack only travels inside CB 19, so the
                        // menu is re-sent after every click. A stale client
                        // state id additionally forces vanilla's
                        // `broadcastFullState` (same packet, same snapshot).
                        let _ = full_resync;
                        sync_menu(conn, &state, player_key).await;
                        // The player half is the same inventory the hotbar
                        // mirrors, so container 0 needs a refresh too.
                        sync_inventory(conn, &state, player_key).await;
                        if anvil_cost_changed {
                            sync_anvil_data(conn, &state, player_key).await;
                        }
                        sync_vitals(conn, &state, player_key, &mut last_sent_vitals).await;
                    }
                }
            }
            // E67: serverbound `container_close` (SB 18) = `[CONTAINER_ID]`.
            Ok(Ok(Some((SB_CONTAINER_CLOSE, payload)))) if game_entered => {
                let container_id = payload.first().copied().unwrap_or(0) as u32;
                {
                    let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    close_current_menu(&mut world, player_key, container_id);
                }
                // Native handles this packet by closing the current menu without
                // inspecting its container id or echoing a clientbound close.
                // Once the active remote menu is gone, the container-0 snapshot
                // can safely clear returned player-menu inputs/cursor.
                sync_inventory(conn, &state, player_key).await;
            }
            // E92 (G1.6): serverbound `client_information` (SB 14). A vanilla
            // client sends this right after login; keep the decoded settings
            // for view-distance / main-hand negotiation (T2 prerequisite).
            Ok(Ok(Some((SB_CLIENT_INFORMATION, payload)))) if game_entered => {
                if let Some(info) = crate::client_info::decode_client_information(&payload) {
                    let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    w.set_client_information(player_key, info);
                }
            }
            // E92 (G1.10): `command_suggestion` (SB 15) -> CB 15 answer.
            // Root names come from the real 26.3 command registry, so a
            // vanilla client typing `/ti` gets `time`/`title` back.
            Ok(Ok(Some((SB_COMMAND_SUGGESTION, payload)))) if game_entered => {
                if let Some(req) = crate::client_info::decode_command_suggestion(&payload) {
                    let level = conn.operator_level(&state, &player_uuid);
                    let (start, length, names) = {
                        let world = state.world.lock().unwrap_or_else(|error| error.into_inner());
                        player_command_suggestions(&world, player_name, level, &req.command)
                    };
                    let answer = crate::client_info::encode_command_suggestions(
                        req.id, start, length, &names,
                    );
                    let _ = conn.write_packet_plain(CB_COMMAND_SUGGESTIONS, &answer).await;
                }
            }
            Ok(Ok(Some((SB_CHAT, payload)))) if game_entered => {
                let online_mode = state.properties.get("online-mode")
                    .map(|value| value.eq_ignore_ascii_case("true"))
                    .unwrap_or(true);
                let decoded = if online_mode {
                    crate::chat_input::decode(&payload)
                } else {
                    // Offline mode cannot authenticate profile signatures. Keep
                    // only the bounded text and forward it as unsigned chat.
                    crate::chat_input::decode_offline(&payload)
                };
                let message = match decoded {
                    Ok(message) => message,
                    Err(crate::chat_input::DecodeError::SignedSessionRequired) => {
                        let reply = crate::client_info::encode_system_chat(
                            "Signed chat requires an authenticated chat session", false);
                        conn.write_packet_plain(CB_SYSTEM_CHAT, &reply).await?;
                        continue;
                    }
                    Err(crate::chat_input::DecodeError::Invalid) => {
                        conn.write_packet_plain(CB_DISCONNECT,
                            &crate::game_packets_extra::encode_disconnect("Invalid chat packet")).await?;
                        break;
                    }
                };
                if let Err(reason) = chat_session.admit(&message) {
                    conn.write_packet_plain(CB_DISCONNECT,
                        &crate::game_packets_extra::encode_disconnect(reason)).await?;
                    break;
                }
                let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                if world.client_information.get(&player_key).is_some_and(|info| info.chat_visibility == 2) {
                    world.send_to(player_key, CB_SYSTEM_CHAT,
                        crate::client_info::encode_system_chat("Chat disabled in client options.", false));
                    continue;
                }
                let Some(sender) = world.player_uuids.get(&player_key).copied() else { continue };
                let Ok(global) = state.chat_message_index.fetch_update(
                    std::sync::atomic::Ordering::Relaxed, std::sync::atomic::Ordering::Relaxed,
                    |index| (index < i32::MAX as u32).then_some(index + 1)) else { continue };
                let packet = if state.online_mode() {
                    let packet = crate::chat_input::encode_player(global, sender,
                        chat_session.next_index, &message, player_name);
                    chat_session.next_index += 1;
                    packet
                } else {
                    crate::chat_input::encode_offline_player(
                        global, sender, &message.text, player_name,
                    )
                };
                queue_chat_packet(&mut world, CB_PLAYER_CHAT, packet, false);
            }
            // E93 (G1.7): `chat_command` (SB 7) -> execute through the same
            // `run_command` surface RCON uses, then answer with CB 124
            // `system_chat`. The Component is a plain NBT String
            // (`ComponentSerialization.CODEC` accepts `Codec.STRING`).
            Ok(Ok(Some((SB_CHAT_COMMAND, payload)))) if game_entered => {
                if let Some(command) = crate::client_info::decode_chat_command(&payload) {
                    // The player source stays explicit through authorization and
                    // execution; trusted console/RCON/management calls use the
                    // legacy `run_command` entry below.
                    let reply = dispatch_command(
                        &state,
                        if conn.local_host_commands { CommandSource::LocalHost { uuid: player_uuid, name: player_name } }
                        else { CommandSource::Player { uuid: player_uuid, name: player_name } },
                        &command,
                    );
                    if let Some(reply) = reply {
                        let answer = crate::client_info::encode_system_chat(&reply, false);
                        let _ = conn.write_packet_plain(CB_SYSTEM_CHAT, &answer).await;
                    }
                }
            }
            Ok(Ok(Some((SB_DEBUG_SUBSCRIPTION_REQUEST, payload)))) if game_entered => {
                // E141: debug 订阅请求（SB 23）→ 保存集合并补发当前值
                // （vanilla `startTrackingChunk` / `startTrackingEntity`）。
                let subs = crate::debug_sub::decode_subscription_request(&payload);
                let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                w.set_debug_subscriptions(player_key, subs);
                w.queue_initial_debug_values(player_key);
            }
            Ok(Ok(Some((id, _)))) => {
                // E78: 未知/暂不实现的入站包——静默收下（T2 的关键：原版客户端
                // 会发很多我们还没实现的包，绝不能断连），但计数供诊断。
                let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                w.session_counters.unknown_packets += 1;
                let _ = id;
            }
            Ok(Ok(None)) => break, // closed
            Ok(Err(error)) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                let packet_id = if game_entered { CB_DISCONNECT } else { CONFIG_CB_DISCONNECT };
                let reason = crate::game_packets_extra::encode_translatable_disconnect(
                    "disconnect.exceeded_packet_rate",
                );
                let _ = conn.write_packet_plain(packet_id, &reason).await;
                break;
            }
            Ok(Err(_)) => break,
            Err(_) => {} // tick timeout -> advance the 20 TPS clock
        }
    }
    conn.stop_play_reader().await;
    Ok(())
}

fn player_dimension_configuration_preflight(dimension: crate::storage::DimensionKey) -> Result<(), String> {
    if dimension == crate::storage::DimensionKey::Overworld {
        Ok(())
    } else {
        Err(format!("Player dimension {} is not supported by this server session yet.", dimension.as_resource_location()))
    }
}

/// L6 minimal playable chain: generate one chunk with a fixed seed/position,
/// encode it with the L3 NBT + L5 wire formats and stream it as a vanilla
/// 26.3 chunk batch (`chunk_batch_start` / `level_chunk_with_light` /
/// `chunk_batch_finished`). Packet ids come from GamePacketTypes.java
/// declaration order (see game_packets_data.rs).
///
/// S3 (E57): a second batch streams the natural-spawn region around the spawn
/// chunk (`SPAWN_REGION_RADIUS`), because the vanilla category caps scale with
/// the spawnable chunk count (`max * chunks / 289`) — with a single chunk every
/// cap rounds to 0 and nothing could ever spawn. The first batch stays exactly
/// one chunk so the pinned chunk bytes / batch payload are unchanged.
/// P2 (E64): `ChunkMap.move(ServerPlayer)` → `applyChunkTrackingView`.
/// Streams the chunks entering the player's 5×5 view (one vanilla chunk batch)
/// and emits `forget_level_chunk` for those leaving it. Runs from the 20 TPS
/// tick without waiting for cold generation, and completes pending batches even
/// when the player's chunk centre has not changed.
struct ChunkGenerationTask {
    dimension: crate::storage::DimensionKey,
    handle: tokio::task::JoinHandle<Vec<(i32, i32, crate::worldgen::WorldChunk)>>,
    cold: std::collections::BTreeSet<(i32, i32)>,
}
impl ChunkGenerationTask {
    fn new(cold: impl IntoIterator<Item = (i32, i32)>,
        handle: tokio::task::JoinHandle<Vec<(i32, i32, crate::worldgen::WorldChunk)>>) -> Self {
        Self::for_dimension(crate::storage::DimensionKey::Overworld, cold, handle)
    }
    fn for_dimension(dimension: crate::storage::DimensionKey, cold: impl IntoIterator<Item = (i32,i32)>,
        handle: tokio::task::JoinHandle<Vec<(i32,i32,crate::worldgen::WorldChunk)>>) -> Self {
        Self { dimension, handle, cold: cold.into_iter().collect() }
    }
    fn is_finished(&self) -> bool { self.handle.is_finished() }
}
impl std::future::Future for ChunkGenerationTask {
    type Output = Result<Vec<(i32, i32, crate::worldgen::WorldChunk)>, tokio::task::JoinError>;
    fn poll(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>)
        -> std::task::Poll<Self::Output> {
        std::pin::Pin::new(&mut self.handle).poll(cx)
    }
}
impl Drop for ChunkGenerationTask {
    fn drop(&mut self) {
        // JoinSet drops cancel its async children. Blocking closures already in
        // flight remain bounded by the permits THEY own until real completion.
        self.handle.abort();
    }
}
// Bound CPU work across ALL connections, including a task whose owner leaves.
static VIEW_GENERATION_WORKERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

fn spawn_dimension_chunk_generation(dimension: crate::storage::DimensionKey,
    jobs: Vec<crate::world_set::DimensionChunkGenerationJob>) -> Result<ChunkGenerationTask,String> {
    if jobs.iter().any(|job| job.dimension() != dimension) { return Err("mixed dimension chunk-generation batch".into()); }
    let coordinates=jobs.iter().map(|job| job.coords()).collect::<Vec<_>>();
    Ok(ChunkGenerationTask::for_dimension(dimension,coordinates,tokio::spawn(async move {
        let mut tasks=tokio::task::JoinSet::new();
        for job in jobs {
            tasks.spawn(async move {
                let perf=crate::aquifer::perf_trace_enabled();
                let permit_wait_started=perf.then(std::time::Instant::now);
                let permit=VIEW_GENERATION_WORKERS.acquire().await.expect("view generation semaphore closed");
                let permit_wait_us=permit_wait_started.map_or(0,|started| started.elapsed().as_micros());
                tokio::task::spawn_blocking(move || {
                    let _permit=permit;
                    let (x,z)=job.coords();
                    let started=perf.then(std::time::Instant::now);
                    let chunk=job.generate();
                    let marker_count=if perf { chunk.generated_fluid_postprocess.len() } else { 0 };
                    if let Some(started)=started { crate::aquifer::perf_trace("chunk_worker_generation",
                        &format!("permit_wait_us={permit_wait_us} generation_us={} marker_count={marker_count}", started.elapsed().as_micros())); }
                    (x,z,chunk)
                }).await.expect("chunk generation task panicked")
            });
        }
        let mut generated=Vec::new();
        while let Some(result)=tasks.join_next().await { generated.push(result.expect("view generation task panicked")); }
        generated.sort_by_key(|(x,z,_)|(*x,*z)); generated
    })))
}

async fn sync_chunk_view(
    conn: &mut GameConnection,
    state: &Arc<ServerState>,
    player_key: u64,
    dimension: crate::storage::DimensionKey,
    sent: &mut std::collections::BTreeSet<(i32, i32)>,
    center: &mut Option<(i32, i32)>,
    generation: &mut Option<ChunkGenerationTask>,
) -> Result<(), std::io::Error> {
    if generation.as_ref().is_some_and(|job| job.dimension != dimension) { *generation = None; }
    use crate::chunk_streaming as cs;
    // Session ownership and world-side dimension must agree before any output.
    // Clear old watcher membership before a dimension change can expose an
    // identically numbered chunk in the destination world.
    let departed = {
        let mut world=state.world.lock().unwrap_or_else(|error| error.into_inner());
        if world.player_dimension(player_key) != dimension {
            return Err(std::io::Error::other("player runtime and session dimensions differ"));
        }
        if world.tracked_chunk_dimension(player_key).is_some_and(|old| old != dimension) {
            world.set_player_tracked_chunks(player_key,&std::collections::BTreeSet::new());
            *center=None;
            std::mem::take(sent)
        } else { std::collections::BTreeSet::new() }
    };
    for key in departed {
        conn.write_packet_plain(cs::ID_FORGET_LEVEL_CHUNK,&cs::encode_forget_level_chunk(key)).await?;
    }
    use crate::worldgen::{
        ID_CHUNK_BATCH_FINISHED, ID_CHUNK_BATCH_START, ID_LEVEL_CHUNK_WITH_LIGHT,
    };
    // Collect only completed work, then sample the CURRENT position. Pending
    // generation must not delay pruning the logical view's departed chunks.
    if generation.as_ref().is_some_and(|job| job.is_finished()) {
        let generated = generation.take().unwrap().await.map_err(std::io::Error::other)?;
        let perf = crate::aquifer::perf_trace_enabled();
        let chunk_count = generated.len();
        let marker_count: usize = if perf { generated.iter().map(|(_, _, chunk)| chunk.generated_fluid_postprocess.len()).sum() } else { 0 };
        let wait_started = perf.then(std::time::Instant::now);
        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
        let lock_wait_us = wait_started.map_or(0, |started| started.elapsed().as_micros());
        let hold_started = perf.then(std::time::Instant::now);
        for (cx, cz, chunk) in generated {
            world.publish_dimension_chunk(dimension, cx, cz, chunk).map_err(std::io::Error::other)?;
        }
        let lock_hold_us = hold_started.map_or(0, |started| started.elapsed().as_micros());
        drop(world);
        if perf {
            crate::aquifer::perf_trace(
                "generated_chunk_publish",
                &format!("chunk_count={chunk_count} marker_count={marker_count} mutex_wait_us={lock_wait_us} mutex_hold_us={lock_hold_us}"),
            );
        }
    }
    let pos = {
        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
        world.players.get(&player_key).copied()
    };
    let Some(pos) = pos else { *generation = None; return Ok(()) };
    let new_center = cs::chunk_center_of(pos);
    let sync_started = std::time::Instant::now();
    let next = cs::view_for(new_center, cs::VIEW_RADIUS);
    let (add, remove) = cs::diff(sent, &next);
    let old_center = *center;
    let center_changed = *center != Some(new_center);
    if center_changed || !remove.is_empty() {
        sent.retain(|chunk| next.contains(chunk));
        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
        // ChunkMap.isChunkTracked = current view AND not pending delivery.
        // The retained intersection satisfies both, without admitting new chunks.
        world.set_player_tracked_chunks(player_key, sent);
    }
    if center_changed {
        conn.write_packet_plain(cs::ID_SET_CHUNK_CACHE_CENTER,
            &cs::encode_set_chunk_cache_center(new_center)).await?;
        *center = Some(new_center);
    }
    for key in &remove {
        conn.write_packet_plain(cs::ID_FORGET_LEVEL_CHUNK,
            &cs::encode_forget_level_chunk(*key)).await?;
    }
    // Retained chunks stay usable while CPU work is held; entering chunks
    // remain pending. A center match alone does not imply a complete batch.
    let perf = crate::aquifer::perf_trace_enabled();
    let cold_lookup_wait_started = perf.then(std::time::Instant::now);
    let cold: Vec<_> = {
        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
        let lock_wait_us = cold_lookup_wait_started.map_or(0, |started| started.elapsed().as_micros());
        let lock_hold_started = perf.then(std::time::Instant::now);
        let mut cold = Vec::new();
        for &(cx, cz) in &add {
            if let Some(job) = world
                .request_dimension_chunk(dimension, cx, cz)
                .map_err(std::io::Error::other)?
            {
                cold.push(job);
            }
        }
        let lock_hold_us = lock_hold_started.map_or(0, |started| started.elapsed().as_micros());
        drop(world);
        if perf {
            crate::aquifer::perf_trace(
                "cold_chunk_lookup",
                &format!("requested_chunk_count={} cold_chunk_count={} mutex_wait_us={lock_wait_us} mutex_hold_us={lock_hold_us}", add.len(), cold.len()),
            );
        }
        cold
    };
    if let Some(job) = generation.as_ref() {
        if cold.iter().any(|cold| job.cold.contains(&cold.coords())) {
            return Ok(()); // Useful overlap: never restart the same queue each tick.
        }
        *generation = None; // Wholly obsolete, including a fully cached return view.
    }
    if add.is_empty() && !center_changed && remove.is_empty() { return Ok(()); }
    if !cold.is_empty() {
        *generation = Some(spawn_dimension_chunk_generation(dimension, cold).map_err(std::io::Error::other)?);
        return Ok(());
    }
    e153_trace(
        "chunk_sync_begin",
        format!("player={} old_center={:?} new_center={:?} pending_add={} leaving={} sent_before={}", player_key, old_center, new_center, add.len(), remove.len(), sent.len()),
    );
    if !add.is_empty() {
        // All required chunks are ready. Build and publish the batch only now.
        let payload_lock_wait_started = perf.then(std::time::Instant::now);
        let mut payload_lock_wait_us = 0u128;
        let mut payload_lock_hold_us = 0u128;
        let mut light_settle_us = 0u128;
        let mut payload_build_us = 0u128;
        let payloads: Vec<Vec<u8>> = {
            let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
            payload_lock_wait_us = payload_lock_wait_started.map_or(0, |started| started.elapsed().as_micros());
            let lock_hold_started = perf.then(std::time::Instant::now);
            // A newly loaded/generated chunk can carry stale stored light.
            // Settle its loaded neighborhood before freezing any CB 46 bytes.
            let light_started = perf.then(std::time::Instant::now);
            if dimension == crate::storage::DimensionKey::Overworld { world.settle_light_before_chunk_send(); }
            // Native dimension runtimes relight at their own load/publish points.
            light_settle_us = light_started.map_or(0, |started| started.elapsed().as_micros());
            let payload_started = perf.then(std::time::Instant::now);
            let mut payloads = Vec::with_capacity(add.len());
            for &(cx, cz) in &add {
                payloads.push(dimension_chunk_payload(&mut world, dimension, cx, cz).map_err(std::io::Error::other)?);
            }
            payload_build_us = payload_started.map_or(0, |started| started.elapsed().as_micros());
            payload_lock_hold_us = lock_hold_started.map_or(0, |started| started.elapsed().as_micros());
            payloads
        };
        let payload_bytes: usize = if perf { payloads.iter().map(Vec::len).sum() } else { 0 };
        if perf {
            crate::aquifer::perf_trace(
                "chunk_payload_batch",
                &format!("chunk_count={} bytes={payload_bytes} mutex_wait_us={payload_lock_wait_us} mutex_hold_us={payload_lock_hold_us} light_settle_us={light_settle_us} payload_build_us={payload_build_us}", payloads.len()),
            );
        }
        let packet_write_started = perf.then(std::time::Instant::now);
        conn.write_packet_plain(ID_CHUNK_BATCH_START, &[]).await?;
        for payload in &payloads {
            conn.write_packet_plain(ID_LEVEL_CHUNK_WITH_LIGHT, payload).await?;
        }
        conn.write_packet_plain(ID_CHUNK_BATCH_FINISHED,
            &cs::encode_chunk_batch_finished(payloads.len())).await?;
        let packet_write_us = packet_write_started.map_or(0, |started| started.elapsed().as_micros());
        // E139: biome data for the chunks that just entered the view.
        let biome_lock_wait_started = perf.then(std::time::Instant::now);
        let mut biome_lock_wait_us = 0u128;
        let mut biome_lock_hold_us = 0u128;
        let mut biome_build_us = 0u128;
        let biomes = {
            let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
            biome_lock_wait_us = biome_lock_wait_started.map_or(0, |started| started.elapsed().as_micros());
            let lock_hold_started = perf.then(std::time::Instant::now);
            let build_started = perf.then(std::time::Instant::now);
            let biomes = dimension_biomes_payload(&mut world, dimension, &add).map_err(std::io::Error::other)?;
            biome_build_us = build_started.map_or(0, |started| started.elapsed().as_micros());
            biome_lock_hold_us = lock_hold_started.map_or(0, |started| started.elapsed().as_micros());
            biomes
        };
        if perf {
            crate::aquifer::perf_trace(
                "biome_payload_batch",
                &format!("chunk_count={} bytes={} mutex_wait_us={biome_lock_wait_us} mutex_hold_us={biome_lock_hold_us} payload_build_us={biome_build_us} chunk_packet_write_us={packet_write_us}", add.len(), biomes.len()),
            );
        }
        let biome_write_started = perf.then(std::time::Instant::now);
        conn.write_packet_plain(crate::game_packets_data::CB_CHUNKS_BIOMES, &biomes).await?;
        if let Some(started) = biome_write_started {
            crate::aquifer::perf_trace(
                "biome_packet_write",
                &format!("bytes={} elapsed_us={}", biomes.len(), started.elapsed().as_micros()),
            );
        }
    }
    *sent = next;
    // Entering membership is published only after successful delivery. Departed
    // chunks were already pruned before any generation wait or socket writes.
    {
        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
        world.set_player_tracked_chunks(player_key, sent);
    }
    *center = Some(new_center);
    e153_trace(
        "chunk_watchers_published",
        format!("player={} center=({}, {}) tracked={} pending_add=0 leaving={} write_failures=0 elapsed_ms={}", player_key, new_center.0, new_center.1, sent.len(), remove.len(), sync_started.elapsed().as_millis()),
    );
    Ok(())
}

async fn send_chunk_batch(conn: &mut GameConnection, state: &Arc<ServerState>, player_key: u64,
    dimension: crate::storage::DimensionKey, center: (i32,i32)) -> Result<(), std::io::Error> {
    use crate::worldgen::{ID_CHUNK_BATCH_FINISHED, ID_CHUNK_BATCH_START, ID_LEVEL_CHUNK_WITH_LIGHT};
    let perf=crate::aquifer::perf_trace_enabled();
    let prepare_started=perf.then(std::time::Instant::now);
    let keys: Vec<_> = crate::chunk_streaming::view_for(center, crate::chunk_streaming::VIEW_RADIUS).into_iter().collect();
    // Load or request under the world lock, but never execute CPU generation while holding it.
    let jobs = {
        let mut world=state.world.lock().unwrap_or_else(|e|e.into_inner());
        if world.player_dimension(player_key) != dimension { return Err(std::io::Error::other("player runtime and session dimensions differ")); }
        let mut jobs=Vec::new();
        for &(cx,cz) in &keys {
            if let Some(job)=world.request_dimension_chunk(dimension,cx,cz).map_err(std::io::Error::other)? { jobs.push(job); }
        }
        jobs
    };
    if !jobs.is_empty() {
        let mut task=spawn_dimension_chunk_generation(dimension,jobs).map_err(std::io::Error::other)?;
        if conn.is_shutdown() { return Err(GameConnection::shutdown_error()); }
        let generated=if let Some(shutdown)=conn.shutdown_rx.as_mut() {
            tokio::select! {
                biased;
                _ = shutdown.changed() => return Err(GameConnection::shutdown_error()),
                result = &mut task => result.map_err(std::io::Error::other)?,
            }
        } else { task.await.map_err(std::io::Error::other)? };
        let mut world=state.world.lock().unwrap_or_else(|e|e.into_inner());
        if world.player_dimension(player_key) != dimension { return Err(std::io::Error::other("player dimension changed during initial generation")); }
        for (cx,cz,chunk) in generated {
            world.publish_dimension_chunk(dimension,cx,cz,chunk).map_err(std::io::Error::other)?;
        }
    }
    // Freeze all payloads before publishing the first completed batch.
    let (center_payload,region,biomes) = {
        let mut world=state.world.lock().unwrap_or_else(|e|e.into_inner());
        if world.player_dimension(player_key) != dimension { return Err(std::io::Error::other("player dimension changed before initial chunk encoding")); }
        if dimension == crate::storage::DimensionKey::Overworld { world.settle_light_before_chunk_send(); }
        let first=dimension_chunk_payload(&mut world,dimension,center.0,center.1).map_err(std::io::Error::other)?;
        let mut region=Vec::with_capacity(keys.len().saturating_sub(1));
        for &(cx,cz) in &keys { if (cx,cz)!=center {
            region.push(dimension_chunk_payload(&mut world,dimension,cx,cz).map_err(std::io::Error::other)?);
        } }
        let biomes=dimension_biomes_payload(&mut world,dimension,&keys).map_err(std::io::Error::other)?;
        (first,region,biomes)
    };
    let payload_bytes=if perf { center_payload.len()+region.iter().map(Vec::len).sum::<usize>()+biomes.len() } else { 0 };
    if let Some(started)=prepare_started { crate::aquifer::perf_trace("initial_chunk_batch_prepare",
        &format!("chunk_count={} bytes={payload_bytes} elapsed_us={}",keys.len(),started.elapsed().as_micros())); }
    let write_started=perf.then(std::time::Instant::now);
    if center != (0,0) {
        conn.write_packet_plain(crate::chunk_streaming::ID_SET_CHUNK_CACHE_CENTER,
            &crate::chunk_streaming::encode_set_chunk_cache_center(center)).await?;
    }
    conn.write_packet_plain(ID_CHUNK_BATCH_START,&[]).await?;
    conn.write_packet_plain(ID_LEVEL_CHUNK_WITH_LIGHT,&center_payload).await?;
    conn.write_packet_plain(ID_CHUNK_BATCH_FINISHED,&crate::chunk_streaming::encode_chunk_batch_finished(1)).await?;
    if !region.is_empty() {
        conn.write_packet_plain(ID_CHUNK_BATCH_START,&[]).await?;
        for payload in &region { conn.write_packet_plain(ID_LEVEL_CHUNK_WITH_LIGHT,payload).await?; }
        conn.write_packet_plain(ID_CHUNK_BATCH_FINISHED,&crate::chunk_streaming::encode_chunk_batch_finished(region.len())).await?;
    }
    conn.write_packet_plain(crate::game_packets_data::CB_CHUNKS_BIOMES,&biomes).await?;
    if let Some(started)=write_started { crate::aquifer::perf_trace("initial_chunk_batch_write",
        &format!("chunk_count={} bytes={payload_bytes} elapsed_us={}",keys.len(),started.elapsed().as_micros())); }
    Ok(())
}

/// E139: `ClientboundChunksBiomesPacket` entries for `keys`.
///
/// `ChunkBiomeData.extractChunkData` = every section's
/// `PalettedContainer<Biome>.write`, so the buffer is exactly the biome
/// palette stream of the chunk (same bytes the level-chunk packet carries).
fn chunks_biomes_payload(
    world: &mut crate::block_interaction::BlockWorld,
    keys: &[(i32, i32)],
) -> Result<Vec<u8>, String> {
    let mut entries = Vec::with_capacity(keys.len());
    for &(cx, cz) in keys {
        world.try_get_or_generate(cx, cz)?;
        let Some(chunk) = world.chunk(cx, cz) else { continue };
        let buf = chunk.biome_data_buffer();
        entries.push((cx, cz, buf));
    }
    Ok(crate::game_packets_extra::encode_chunks_biomes(&entries))
}

/// E146: 实体可见半径（`EntityType.client_tracking_range` 的单位是区块）。
fn entity_range(entity_type: u32) -> f64 {
    crate::entity_types::ENTITY_TYPES
        .by_id(entity_type as usize)
        .map(|t| t.client_tracking_range as f64 * 16.0)
        .unwrap_or(160.0)
}

fn player_teleport_intent_packets(
    intents: Vec<crate::block_interaction::PlayerTeleportIntent>,
    rotation: (f32, f32),
    movement_session: &mut crate::session::MovementSessionState,
    sim_player: &mut Option<crate::simulation::SimPlayer>,
) -> Vec<(u32, Vec<u8>)> {
    let mut packets = Vec::new();
    for intent in intents {
        let target_rotation = intent.rotation.unwrap_or(rotation);
        let pending = movement_session.begin_teleport(intent.target, target_rotation.0, target_rotation.1);
        let target = crate::core::Vec3::new(intent.target.0, intent.target.1, intent.target.2);
        if let Some(sim) = sim_player.as_mut() {
            // Relative DELTA leaves velocity and ground state alone; only the
            // absolute position baseline moves.
            sim.pos = target;
            sim.reported = Some(target);
            if let Some((relative_x, relative_z)) = intent.command_relative_velocity {
                if !relative_x { sim.vel.x = 0.0; }
                sim.vel.y = 0.0;
                if !relative_z { sim.vel.z = 0.0; }
                sim.on_ground = true;
            }
        }
        let mut flags = match intent.command_relative_velocity {
            None => 0x1f8,
            Some((relative_x, relative_z)) => 0x18 | if relative_x { 0x20 } else { 0 } | if relative_z { 0x80 } else { 0 },
        };
        if intent.rotation.is_some() { flags &= !0x18; }
        packets.push((CB_PLAYER_POSITION, crate::death::encode_player_position(
            pending.teleport_id,
            intent.target,
            (0.0, 0.0, 0.0),
            intent.rotation.map_or(0.0, |value| value.0),
            intent.rotation.map_or(0.0, |value| value.1),
            flags,
        )));
        packets.extend(intent.side_effect_packets);
    }
    packets
}

fn update_sim_after_teleport_ack(sim_player: &mut Option<crate::simulation::SimPlayer>, target: crate::core::Vec3) {
    if let Some(sim) = sim_player.as_mut() {
        sim.pos = target;
        sim.reported = Some(target);
    } else {
        *sim_player = Some(crate::simulation::SimPlayer::new(target));
    }
}

/// Load or generate destination chunks without holding the world mutex during CPU work.
async fn prepare_travel_chunks(
    state: &Arc<ServerState>, dimension: crate::storage::DimensionKey,
    chunks: std::collections::BTreeSet<(i32, i32)>,
) -> Result<(), std::io::Error> {
    let jobs = {
        let mut worlds = state.world.lock().unwrap_or_else(|e| e.into_inner());
        let mut jobs = Vec::new();
        for (x, z) in chunks {
            if let Some(job) = worlds.request_dimension_chunk(dimension, x, z)
                .map_err(std::io::Error::other)? { jobs.push(job); }
        }
        jobs
    };
    if !jobs.is_empty() {
        let task = spawn_dimension_chunk_generation(dimension, jobs)
            .map_err(std::io::Error::other)?;
        let generated = task.await.map_err(std::io::Error::other)?;
        let mut worlds = state.world.lock().unwrap_or_else(|e| e.into_inner());
        for (x, z, chunk) in generated {
            worlds.publish_dimension_chunk(dimension, x, z, chunk)
                .map_err(std::io::Error::other)?;
        }
    }
    Ok(())
}

// Capture loaded light fields around every affected chunk before a batch edit.
// Dimension relighting can change neighboring chunks up to two chunks away.
fn snapshot_dimension_light(
    worlds: &crate::world_set::WorldSet, dimension: crate::storage::DimensionKey,
    centers: impl IntoIterator<Item = (i32, i32)>,
) -> Vec<((i32, i32), crate::chunk_packet::LightUpdateData)> {
    let profile = match dimension {
        crate::storage::DimensionKey::TheNether => crate::terrain::DimensionProfile::THE_NETHER,
        crate::storage::DimensionKey::TheEnd => crate::terrain::DimensionProfile::THE_END,
        crate::storage::DimensionKey::Overworld => return Vec::new(),
    };
    let mut coordinates = std::collections::BTreeSet::new();
    for (cx, cz) in centers { for dx in -2..=2 { for dz in -2..=2 {
        if let (Some(x), Some(z)) = (cx.checked_add(dx), cz.checked_add(dz)) { coordinates.insert((x, z)); }
    }}}
    coordinates.into_iter().filter_map(|(x, z)| worlds.loaded_dimension_chunk(dimension, x, z)
        .map(|chunk| ((x, z), chunk.light_data_with_profile(profile)))).collect()
}

fn broadcast_dimension_light_changes(
    worlds: &mut crate::world_set::WorldSet, dimension: crate::storage::DimensionKey,
    previous: Vec<((i32, i32), crate::chunk_packet::LightUpdateData)>,
) {
    let profile = match dimension {
        crate::storage::DimensionKey::TheNether => crate::terrain::DimensionProfile::THE_NETHER,
        crate::storage::DimensionKey::TheEnd => crate::terrain::DimensionProfile::THE_END,
        crate::storage::DimensionKey::Overworld => return,
    };
    for ((x, z), old) in previous {
        let Some(chunk) = worlds.loaded_dimension_chunk(dimension, x, z) else { continue; };
        let updated = chunk.light_data_with_profile(profile);
        if updated == old { continue; }
        let mut payload = Vec::new();
        crate::protocol::write_varint(&mut payload, x as u32);
        crate::protocol::write_varint(&mut payload, z as u32);
        crate::chunk_packet::write_light_data(&mut payload, &updated);
        // Chunks outside representable block coordinates cannot have watchers.
        if let (Some(bx), Some(bz)) = (x.checked_mul(16), z.checked_mul(16)) {
            worlds.broadcast_block_in_dimension(crate::game_packets_data::CB_LIGHT_UPDATE, payload, (bx, 0, bz), dimension);
        }
    }
}

/// Load the platform chunks before changing the player's dimension.
async fn prepare_end_platform(state: &Arc<ServerState>) -> Result<(), std::io::Error> {
    let spawn = crate::dimension_travel::END_SPAWN_POINT;
    let blocks = crate::dimension_travel::end_platform((spawn.0, spawn.1 - 1, spawn.2));
    let chunks = blocks.iter().map(|(x, _, z, _)| (x >> 4, z >> 4)).collect();
    prepare_travel_chunks(state, crate::storage::DimensionKey::TheEnd, chunks).await?;
    let obsidian = crate::worldgen::block_id("obsidian")
        .ok_or_else(|| std::io::Error::other("obsidian is not registered"))?;
    let mut worlds = state.world.lock().unwrap_or_else(|e| e.into_inner());
    let dimension = crate::storage::DimensionKey::TheEnd;
    let lights = snapshot_dimension_light(&worlds, dimension, blocks.iter().map(|(x, _, z, _)| (x >> 4, z >> 4)));
    let edits: Vec<_> = blocks.into_iter().map(|(x, y, z, is_obsidian)| ((x, y, z),
        crate::block_states::state_of(if is_obsidian { obsidian } else { crate::worldgen::AIR }))).collect();
    let previous: Vec<_> = edits.iter().map(|(pos, _)| (*pos, worlds.end_state(*pos))).collect();
    let result = worlds.set_dimension_states_batch(dimension, &edits).map_err(std::io::Error::other);
    for (pos, before) in previous {
        let after = worlds.end_state(pos);
        if after != before {
            if let Some(after) = after { worlds.broadcast_block_in_dimension(crate::block_interaction::CB_BLOCK_UPDATE,
                crate::block_interaction::encode_block_update_state(pos, after), pos, dimension); }
        }
    }
    broadcast_dimension_light_changes(&mut worlds, dimension, lights);
    result
}

async fn prepare_fallback_portal(
    state: &Arc<ServerState>, dimension: crate::storage::DimensionKey,
    corner: (i32, i32, i32), axis: crate::portals::Axis,
) -> Result<(), std::io::Error> {
    use crate::storage::DimensionKey;
    if !matches!(dimension, DimensionKey::Overworld | DimensionKey::TheNether) {
        return Err(std::io::Error::other("unsupported Nether portal destination"));
    }
    let obsidian = crate::worldgen::block_id("obsidian").ok_or_else(|| std::io::Error::other("obsidian missing"))?;
    let portal = crate::worldgen::block_id("nether_portal").ok_or_else(|| std::io::Error::other("nether portal missing"))?;
    let portal_state = crate::state_props::state_id(portal, &[("axis", axis.axis_name())])
        .ok_or_else(|| std::io::Error::other("nether portal axis state missing"))?;
    let mut blocks = Vec::new();
    let mut push = |offset: (i32, i32, i32), state: u32| -> Result<(), std::io::Error> {
        let pos = (corner.0.checked_add(offset.0), corner.1.checked_add(offset.1), corner.2.checked_add(offset.2));
        let (Some(x), Some(y), Some(z)) = pos else { return Err(std::io::Error::other("portal coordinate overflow")); };
        blocks.push(((x, y, z), state));
        Ok(())
    };
    for offset in crate::dimension_travel::frame_offsets(axis) { push(offset, crate::block_states::state_of(obsidian))?; }
    let (dx, dz) = match axis { crate::portals::Axis::X => (1, 0), crate::portals::Axis::Z => (0, 1) };
    for width in 0..crate::dimension_travel::PORTAL_INTERIOR_WIDTH {
        for height in 0..crate::dimension_travel::PORTAL_INTERIOR_HEIGHT {
            push((width * dx, height, width * dz), portal_state)?;
        }
    }
    let chunks = blocks.iter().map(|((x, _, z), _)| (x >> 4, z >> 4)).collect();
    prepare_travel_chunks(state, dimension, chunks).await?;
    let mut worlds = state.world.lock().unwrap_or_else(|e| e.into_inner());
    let lights = snapshot_dimension_light(&worlds, dimension, blocks.iter().map(|(pos, _)| (pos.0 >> 4, pos.2 >> 4)));
    if dimension == DimensionKey::TheNether {
        let previous: Vec<_> = blocks.iter().map(|(pos, _)| (*pos, worlds.nether_state(*pos))).collect();
        let result = worlds.set_dimension_states_batch(dimension, &blocks).map_err(std::io::Error::other);
        for (pos, before) in previous {
            let after = worlds.nether_state(pos);
            if after != before {
                if let Some(after) = after { worlds.broadcast_block_in_dimension(crate::block_interaction::CB_BLOCK_UPDATE,
                    crate::block_interaction::encode_block_update_state(pos, after), pos, dimension); }
            }
        }
        broadcast_dimension_light_changes(&mut worlds, dimension, lights);
        return result;
    }
    let mut result = Ok(());
    for (pos, desired) in blocks {
        match dimension {
            DimensionKey::TheNether => unreachable!(),
            DimensionKey::Overworld => {
                let id = crate::block_states::block_of_state(desired).ok_or_else(|| std::io::Error::other("portal state missing"))?;
                let before = worlds.legacy_overworld().block(pos).map(|_| worlds.legacy_overworld().state_at(pos));
                if id == portal {
                    worlds.legacy_overworld_mut().set_block_with_props(pos, id, &[("axis", axis.axis_name())]);
                } else {
                    worlds.legacy_overworld_mut().set_block(pos, id);
                }
                let after = worlds.legacy_overworld().block(pos).map(|_| worlds.legacy_overworld().state_at(pos));
                if after != before {
                    if let Some(after) = after { worlds.broadcast_block_in_dimension(crate::block_interaction::CB_BLOCK_UPDATE,
                        crate::block_interaction::encode_block_update_state(pos, after), pos, dimension); }
                }
                if after != Some(desired) {
                    result = Err(std::io::Error::other(format!("failed to place portal block at {pos:?}"))); break;
                }
            }
            DimensionKey::TheEnd => unreachable!(),
        }
    }
    broadcast_dimension_light_changes(&mut worlds, dimension, lights);
    result
}

/// Search loaded and saved chunks without generating missing terrain.
async fn find_existing_travel_portal(
    state: &Arc<ServerState>, dimension: crate::storage::DimensionKey, origin: (i32, i32, i32),
) -> Result<Option<((i32, i32, i32), crate::portals::Axis)>, std::io::Error> {
    let state = Arc::clone(state);
    tokio::task::spawn_blocking(move || {
        let radius = crate::dimension_travel::search_radius(dimension == crate::storage::DimensionKey::TheNether);
        let portal = crate::worldgen::block_id("nether_portal").ok_or_else(|| std::io::Error::other("nether portal missing"))?;
        let min_x = origin.0.saturating_sub(radius) >> 4;
        let max_x = origin.0.saturating_add(radius) >> 4;
        let min_z = origin.2.saturating_sub(radius) >> 4;
        let max_z = origin.2.saturating_add(radius) >> 4;
        let mut best = None;
        for cx in min_x..=max_x {
            for cz in min_z..=max_z {
                let mut worlds = state.world.lock().unwrap_or_else(|e| e.into_inner());
                if worlds.request_dimension_chunk(dimension, cx, cz).map_err(std::io::Error::other)?.is_some() { continue; }
                let Some(chunk) = worlds.loaded_dimension_chunk(dimension, cx, cz) else { continue };
                for section in &chunk.sections {
                    for (i, block) in section.blocks.iter().enumerate() {
                        if *block != portal { continue; }
                        let x = i64::from(cx) * 16 + (i & 15) as i64;
                        let y = i64::from(section.y) * 16 + (i >> 8) as i64;
                        let z = i64::from(cz) * 16 + ((i >> 4) & 15) as i64;
                        let dx = x - i64::from(origin.0);
                        let dy = y - i64::from(origin.1);
                        let dz = z - i64::from(origin.2);
                        if dx.abs() > i64::from(radius) || dz.abs() > i64::from(radius) { continue; }
                        let Some(raw_state) = section.state_ids.get(i).copied() else { continue };
                        let state_id = if dimension == crate::storage::DimensionKey::Overworld {
                            worlds.legacy_overworld().state_at((x as i32, y as i32, z as i32))
                        } else { raw_state };
                        let axis = match crate::state_props::state_value(state_id, "axis") {
                            Some("x") => crate::portals::Axis::X,
                            Some("z") => crate::portals::Axis::Z,
                            _ => continue,
                        };
                        let order = (dx * dx + dy * dy + dz * dz, y, x, z);
                        if best.as_ref().is_none_or(|(previous, _)| order < *previous) {
                            best = Some((order, axis));
                        }
                    }
                }
            }
        }
        Ok(best.map(|((_, y, x, z), axis)| ((x as i32, y as i32, z as i32), axis)))
    }).await.map_err(std::io::Error::other)?
}

fn travel_portal_rectangle(
    worlds: &crate::world_set::WorldSet, dimension: crate::storage::DimensionKey,
    position: (i32, i32, i32), axis: crate::portals::Axis,
) -> crate::dimension_travel::PortalRectangle {
    let state_at = |pos| match dimension {
        crate::storage::DimensionKey::Overworld => worlds.legacy_overworld().block(pos)
            .map(|_| worlds.legacy_overworld().state_at(pos)),
        crate::storage::DimensionKey::TheNether => worlds.nether_state(pos),
        crate::storage::DimensionKey::TheEnd => worlds.end_state(pos),
    };
    let state = state_at(position);
    let offset = |pos: (i32, i32, i32), horizontal: i32, vertical: i32| {
        let (dx, dz) = match axis { crate::portals::Axis::X => (horizontal, 0), crate::portals::Axis::Z => (0, horizontal) };
        Some((pos.0.checked_add(dx)?, pos.1.checked_add(vertical)?, pos.2.checked_add(dz)?))
    };
    let mut corner = position;
    for _ in 0..20 {
        match offset(corner, 0, -1) { Some(next) if state_at(next) == state && state.is_some() => corner = next, _ => break }
    }
    for _ in 0..20 {
        match offset(corner, -1, 0) { Some(next) if state_at(next) == state && state.is_some() => corner = next, _ => break }
    }
    let mut width = 0;
    for x in 0..21 {
        if offset(corner, x, 0).is_some_and(|pos| state_at(pos) == state && state.is_some()) { width += 1; }
        else { break; }
    }
    let mut height = 0;
    for y in 0..21 {
        if (0..width).all(|x| offset(corner, x, y).is_some_and(|pos| state_at(pos) == state && state.is_some())) { height += 1; }
        else { break; }
    }
    crate::dimension_travel::PortalRectangle { min_corner: corner, axis1_size: width.max(1), axis2_size: height.max(1) }
}

#[cfg(test)]
mod end_platform_transfer_tests {
    use super::*;

    #[tokio::test]
    async fn saved_unloaded_portals_choose_closest_and_recover_exit_axis() {
        let root = std::env::temp_dir().join(format!("mc_portal_search_{}_{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let create = || crate::server::ServerState::new_with_properties_path_at_world(
            Default::default(), root.join("server.properties"), root.clone());
        let state = create();
        prepare_fallback_portal(&state, crate::storage::DimensionKey::TheNether, (-12, 90, 0), crate::portals::Axis::X).await.unwrap();
        prepare_fallback_portal(&state, crate::storage::DimensionKey::TheNether, (4, 90, 0), crate::portals::Axis::Z).await.unwrap();
        state.save_worlds().unwrap();
        drop(state);
        let cold = create();
        assert_eq!(cold.world.lock().unwrap().nether_block((4, 90, 0)), None);
        let (found, axis) = find_existing_travel_portal(&cold, crate::storage::DimensionKey::TheNether, (0, 90, 0)).await.unwrap().unwrap();
        assert_eq!(found, (4, 90, 0));
        assert_eq!(axis, crate::portals::Axis::Z);
        let worlds = cold.world.lock().unwrap();
        let rectangle = travel_portal_rectangle(&worlds, crate::storage::DimensionKey::TheNether, found, axis);
        assert_eq!((rectangle.min_corner, rectangle.axis1_size, rectangle.axis2_size), ((4, 90, 0), 2, 3));
        drop(worlds);
        drop(cold);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn cold_nether_exit_builds_axis_z_across_chunk_boundary_and_persists() {
        let root = std::env::temp_dir().join(format!("mc_nether_exit_{}_{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let state = crate::server::ServerState::new_with_properties_path_at_world(
            Default::default(), root.join("server.properties"), root.clone());
        let corner = (8, 90, 15);
        {
            use crate::storage::DimensionKey::{Overworld, TheNether};
            let mut worlds = state.world.lock().unwrap();
            for (key, dimension, chunk) in [(1, TheNether, (0, 0)), (2, TheNether, (0, 1)), (3, Overworld, (0, 0))] {
                worlds.register_broadcast_listener(key);
                worlds.test_set_player_dimension(key, dimension);
                worlds.set_player_pos(key, (8.5, 90.0, 15.5));
                worlds.set_player_tracked_chunks(key, &[chunk].into_iter().collect());
            }
        }
        prepare_fallback_portal(&state, crate::storage::DimensionKey::TheNether, corner, crate::portals::Axis::Z).await.unwrap();
        let portal = crate::worldgen::block_id("nether_portal").unwrap();
        let expected = crate::state_props::state_id(portal, &[("axis", "z")]).unwrap();
        let seed = {
            let mut worlds = state.world.lock().unwrap();
            for z in 15..=16 { for y in 90..=92 {
                assert_eq!(worlds.nether_state((8, y, z)), Some(expected));
            } }
            for (key, z) in [(1, 15), (2, 16)] {
                let payload = crate::block_interaction::encode_block_update_state((8, 90, z), expected);
                assert!(worlds.take_broadcast(key).contains(&(crate::block_interaction::CB_BLOCK_UPDATE, payload)),
                    "portal block reaches its chunk watcher");
            }
            assert!(!worlds.take_broadcast(3).iter().any(|(id, _)| *id == crate::block_interaction::CB_BLOCK_UPDATE),
                "same coordinates in Overworld must not receive Nether changes");
            worlds.save_nether_runtime().unwrap();
            worlds.seed
        };
        drop(state);
        let mut cold = crate::world_set::WorldSet::from_legacy_overworld(
            crate::block_interaction::BlockWorld::with_storage(seed, &root));
        for z in [0, 1] { assert!(matches!(cold.request_nether_chunk(0, z).unwrap(), crate::world_set::NetherChunkRequest::Ready)); }
        for z in 15..=16 { for y in 90..=92 { assert_eq!(cold.nether_state((8, y, z)), Some(expected)); } }
        drop(cold);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn cold_destination_generates_both_chunks_before_building_platform() {
        let root = std::env::temp_dir().join(format!("mc_end_platform_{}_{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let state = crate::server::ServerState::new_with_properties_path_at_world(
            Default::default(), root.join("server.properties"), root.clone());
        {
            use crate::storage::DimensionKey::{Overworld, TheEnd};
            let mut worlds = state.world.lock().unwrap();
            for (key, dimension) in [(1, TheEnd), (2, Overworld)] {
                worlds.register_broadcast_listener(key);
                worlds.test_set_player_dimension(key, dimension);
                worlds.set_player_pos(key, (100.5, 50.0, 0.5));
                worlds.set_player_tracked_chunks(key, &[(6, 0)].into_iter().collect());
            }
        }
        prepare_travel_chunks(&state, crate::storage::DimensionKey::TheEnd, [(6, 0)].into_iter().collect()).await.unwrap();
        state.world.lock().unwrap().set_end_block((100, 48, 0), crate::worldgen::STONE).unwrap();
        prepare_end_platform(&state).await.unwrap();
        let mut worlds = state.world.lock().unwrap();
        let obsidian = crate::worldgen::block_id("obsidian").unwrap();
        for (x, y, z, is_floor) in crate::dimension_travel::end_platform((100, 49, 0)) {
            assert_eq!(worlds.end_block((x, y, z)), Some(if is_floor { obsidian } else { crate::worldgen::AIR }));
        }
        let payload = crate::block_interaction::encode_block_update_state((100, 48, 0), crate::block_states::state_of(obsidian));
        let packets = worlds.take_broadcast(1);
        assert!(packets.contains(&(crate::block_interaction::CB_BLOCK_UPDATE, payload)), "received packets: {:?}", packets.iter().filter(|(id, _)| *id == crate::block_interaction::CB_BLOCK_UPDATE).collect::<Vec<_>>());
        assert!(!worlds.take_broadcast(2).iter().any(|(id, _)| *id == crate::block_interaction::CB_BLOCK_UPDATE));
        drop(worlds);
        drop(state);
        std::fs::remove_dir_all(root).unwrap();
    }
}

/// Resolve the destination and send respawn and position packets.
#[allow(clippy::too_many_arguments)]
async fn perform_dimension_travel(
    conn: &mut GameConnection,
    state: &Arc<ServerState>,
    lease: &crate::session::PlayerSessionLease,
    player_key: u64,
    current_dimension: crate::storage::DimensionKey,
    request: crate::dimension_travel::PendingTravel,
    sent_chunks: &mut std::collections::BTreeSet<(i32, i32)>,
    view_center: &mut Option<(i32, i32)>,
    chunk_generation: &mut Option<ChunkGenerationTask>,
    movement_session: &mut crate::session::MovementSessionState,
    sim_player: &mut Option<crate::simulation::SimPlayer>,
) -> Result<(), std::io::Error> {
    use crate::dimension_travel as travel;
    if request.from != current_dimension {
        return Err(std::io::Error::other(
            "queued dimension travel does not match the session dimension"));
    }
    let to = request.to;
    let entity = (
        request.entity.0 as f64, request.entity.1 as f64, request.entity.2 as f64);
    // `EndPortalBlock.getPortalDestination` does not search for an exit: it
    // builds the 5x5 End platform and lands on its centre, or returns to the
    // shared respawn point. Only the Nether path runs `PortalForcer`.
    if request.kind == travel::PortalKind::End {
        let (position, yaw) = if to == crate::storage::DimensionKey::TheEnd {
            let spawn = travel::END_SPAWN_POINT;
            // `spawnPos` is the platform centre; `createEndPlatform` fills the
            // obsidian floor one block below it and air above.
            let (position, _) = ((
                f64::from(spawn.0) + 0.5,
                f64::from(spawn.1),
                f64::from(spawn.2) + 0.5,
            ), 0.0f32);
            // A `ServerPlayer` is lowered one block so it stands on the floor.
            let position = (position.0, position.1 - 1.0, position.2);
            let yaw = -90.0; // Direction.WEST.toYRot()
            prepare_end_platform(state).await?;
            (position, yaw)
        } else {
            let spawn = state.world.lock().unwrap_or_else(|e| e.into_inner()).shared_spawn();
            (
                (f64::from(spawn.x) + 0.5, f64::from(spawn.y), f64::from(spawn.z) + 0.5),
                spawn.yaw,
            )
        };
        return finish_dimension_transfer(
            conn, state, lease, player_key, current_dimension, to, (position, yaw),
            sent_chunks, view_center, chunk_generation, movement_session, sim_player).await;
    }
    let approximate = travel::approximate_exit(request.from, to, entity);
    let found = find_existing_travel_portal(state, to, approximate).await?;
    let (exit, exit_axis) = if let Some((position, axis)) = found {
        (position, axis)
    } else {
        let (min_y, max_y) = {
            let worlds = state.world.lock().unwrap_or_else(|e| e.into_inner());
            match to {
                crate::storage::DimensionKey::Overworld => (worlds.legacy_overworld().min_y(), worlds.legacy_overworld().max_y()),
                crate::storage::DimensionKey::TheNether => (crate::terrain::DimensionProfile::THE_NETHER.min_y, crate::terrain::DimensionProfile::THE_NETHER.max_y()),
                crate::storage::DimensionKey::TheEnd => return Err(std::io::Error::other("unsupported Nether portal destination")),
            }
        };
        let y = travel::fallback_y(approximate.1, min_y, max_y)
            .ok_or_else(|| std::io::Error::other("no valid portal height"))?;
        let corner = (approximate.0, y, approximate.2);
        prepare_fallback_portal(state, to, corner, request.entry_axis).await?;
        (corner, request.entry_axis)
    };
    let (position, yaw) = {
        let worlds = state.world.lock().unwrap_or_else(|e| e.into_inner());
        let rectangle = travel_portal_rectangle(&worlds, to, exit, exit_axis);
        let entry_rectangle = travel::PortalRectangle {
            min_corner: request.entry_portal,
            axis1_size: travel::PORTAL_INTERIOR_WIDTH,
            axis2_size: travel::PORTAL_INTERIOR_HEIGHT,
        };
        let offset = travel::relative_portal_position(entity, entry_rectangle, request.entry_axis);
        let resolved = travel::exit_transition(
            rectangle, request.entry_axis, exit_axis, offset, 0.6, 1.8);
        resolved
    };
    finish_dimension_transfer(
        conn, state, lease, player_key, current_dimension, to, (position, yaw),
        sent_chunks, view_center, chunk_generation, movement_session, sim_player).await
}

/// The packet half of a dimension change: `respawn`, the shared spawn point,
/// the teleport and the chunk-view reset, in native order.
#[allow(clippy::too_many_arguments)]
async fn finish_dimension_transfer(
    conn: &mut GameConnection,
    state: &Arc<ServerState>,
    lease: &crate::session::PlayerSessionLease,
    player_key: u64,
    from: crate::storage::DimensionKey,
    to: crate::storage::DimensionKey,
    resolved: ((f64, f64, f64), f32),
    sent_chunks: &mut std::collections::BTreeSet<(i32, i32)>,
    view_center: &mut Option<(i32, i32)>,
    chunk_generation: &mut Option<ChunkGenerationTask>,
    movement_session: &mut crate::session::MovementSessionState,
    sim_player: &mut Option<crate::simulation::SimPlayer>,
) -> Result<(), std::io::Error> {
    let (position, yaw) = resolved;
    if player_key != lease.runtime_key { return Err(std::io::Error::other("player key does not own session")); }
    let (payload, shared_spawn) = state.commit_player_dimension_transfer(lease, from, to, position, yaw, |world| {
        let seed = world.seed as i64;
        let mode = world.player_vitals(player_key).map_or(0, |v| v.game_mode.id());
        let metadata = crate::game_login::SpawnMetadata::for_dimension(&world.worldgen_plan, to);
        let registry = &state.registry_snapshot.as_ref().map_err(|error| error.clone())?.context;
        let payload = crate::game_login::encode_respawn_for_dimension(
            seed, mode, None, crate::death::KEEP_NOTHING, metadata, to, registry,
        )?;
        Ok((payload, world.shared_spawn()))
    }).map_err(std::io::Error::other)?;
    conn.write_packet_plain(CB_RESPAWN, &payload).await?;
    conn.write_packet_plain(CB_SET_DEFAULT_SPAWN_POSITION,
        &crate::game_login::encode_set_default_spawn_position(&shared_spawn)).await?;
    movement_session.restart_client_load_timer_after_respawn();
    let pending = movement_session.begin_teleport(position, yaw, 0.0);
    *sim_player = Some(crate::simulation::SimPlayer::new(
        crate::core::Vec3::new(position.0, position.1, position.2)));
    let position_payload = crate::death::encode_player_position(
        pending.teleport_id, position, (0.0, 0.0, 0.0), yaw, 0.0, crate::death::RELATIVE_NONE);
    conn.write_packet_plain(CB_PLAYER_POSITION, &position_payload).await?;
    sent_chunks.clear();
    *view_center = None;
    *chunk_generation = None;
    conn.write_packet_plain(CB_GAME_EVENT,
        &crate::worldclock::encode_game_event(13, 0.0)).await?;
    Ok(())
}

/// Drain successful world intents under the mutex, then send after releasing
/// it. Each ordered intent gets its own id; the final id owns acknowledgement.
async fn flush_player_teleport_intents(
    conn: &mut GameConnection,
    state: &Arc<ServerState>,
    player_key: u64,
    movement_session: &mut crate::session::MovementSessionState,
    sim_player: &mut Option<crate::simulation::SimPlayer>,
) -> Result<(), std::io::Error> {
    let (intents, rotation) = {
        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
        (
            world.take_player_teleport_intents(player_key),
            world.player_rot.get(&player_key).copied().unwrap_or((0.0, 0.0)),
        )
    };
    for (packet_id, payload) in player_teleport_intent_packets(
        intents, rotation, movement_session, sim_player,
    ) {
        conn.write_packet_plain(packet_id, &payload).await?;
    }
    Ok(())
}

#[cfg(test)]
mod player_teleport_intent_tests {
    use super::*;

    #[test]
    fn command_teleport_resets_vertical_and_absolute_axis_velocities() {
        let intent = crate::block_interaction::PlayerTeleportIntent {
            target: (3.5, 80.0, 7.5), rotation: None, command_relative_velocity: Some((true, false)), side_effect_packets: Vec::new(),
        };
        let mut movement = crate::session::MovementSessionState::new();
        let mut sim = Some(crate::simulation::SimPlayer::new(crate::core::Vec3::new(0.0, 64.0, 0.0)));
        sim.as_mut().unwrap().vel = crate::core::Vec3::new(0.4, -0.3, 0.2);
        sim.as_mut().unwrap().on_ground = false;
        let packets = player_teleport_intent_packets(vec![intent], (10.0, 5.0), &mut movement, &mut sim);
        assert_eq!(packets.len(), 1);
        assert_eq!(sim.as_ref().unwrap().vel, crate::core::Vec3::new(0.4, 0.0, 0.0));
        assert!(sim.as_ref().unwrap().on_ground);
        assert_eq!(&packets[0].1[packets[0].1.len()-4..], &0x38i32.to_be_bytes());
        assert_eq!(movement.pending_teleport().unwrap().target, (3.5, 80.0, 7.5));
        super::update_sim_after_teleport_ack(&mut sim, crate::core::Vec3::new(3.5, 80.0, 7.5));
        assert_eq!(sim.as_ref().unwrap().vel, crate::core::Vec3::new(0.4, 0.0, 0.0));
    }

    #[test]
    fn ordered_teleports_advance_ack_id_and_ignore_the_stale_first_ack() {
        let first = crate::block_interaction::PlayerTeleportIntent {
            target: (12.0, 70.0, -4.0),
            rotation: None,
            command_relative_velocity: None,
            side_effect_packets: vec![(901, vec![1])],
        };
        let second = crate::block_interaction::PlayerTeleportIntent {
            target: (-8.0, 66.0, 21.0),
            rotation: None,
            command_relative_velocity: None,
            side_effect_packets: vec![(902, vec![2])],
        };
        let mut session = crate::session::MovementSessionState::new();
        let mut sim = Some(crate::simulation::SimPlayer::new(
            crate::core::Vec3::new(1.0, 64.0, 1.0),
        ));
        sim.as_mut().unwrap().vel = crate::core::Vec3::new(0.25, -0.5, 0.75);

        let packets = player_teleport_intent_packets(
            vec![first.clone(), second.clone()], (30.0, 10.0), &mut session, &mut sim,
        );
        assert_eq!(packets.iter().map(|(id, _)| *id).collect::<Vec<_>>(), vec![
            CB_PLAYER_POSITION, 901, CB_PLAYER_POSITION, 902,
        ]);
        let mut offset = 0;
        let first_id = crate::protocol::read_varint(&packets[0].1, &mut offset);
        offset = 0;
        let second_id = crate::protocol::read_varint(&packets[2].1, &mut offset);
        assert_eq!(second_id, first_id + 1);
        assert_eq!(session.pending_teleport().unwrap().teleport_id, second_id);
        assert_eq!(session.pending_teleport().unwrap().target, second.target);
        let sim = sim.unwrap();
        assert_eq!(sim.pos, crate::core::Vec3::new(-8.0, 66.0, 21.0));
        assert_eq!(sim.reported, Some(sim.pos));
        assert_eq!(sim.vel, crate::core::Vec3::new(0.25, -0.5, 0.75));
        assert_eq!(session.acknowledge(crate::session::TeleportAck {
            teleport_id: first_id,
            pos: first.target,
            yaw: 30.0,
            pitch: 10.0,
        }), crate::session::TeleportAckResult::Stale);
        assert_eq!(session.pending_teleport().unwrap().target, second.target);
    }
}

#[cfg(test)]
mod piercing_sb_attack_gate_tests {
    use super::sb_attack_piercing_gate;
    use crate::block_interaction::BlockWorld;
    use crate::inventory::{PlayerInventory, Stack};
    use component_core::{component_ids::PIERCING_WEAPON, Patch, Value};

    fn packet_target(id: u32) -> Vec<u8> {
        let mut payload = Vec::new();
        crate::protocol::write_varint(&mut payload, id);
        payload
    }

    #[test]
    fn airborne_player_stab_uses_reported_ground_state_and_clears_on_respawn() {
        let mut world = BlockWorld::new(9);
        world.get_or_generate(0, 0);
        for x in 5..=10 { for y in 99..=103 { for z in 6..=13 {
            world.set_block((x, y, z), crate::worldgen::AIR);
        } } }
        let (attacker, victim) = (21, 22);
        for (key, z) in [(attacker, 8.0), (victim, 11.0)] {
            world.set_player_pos(key, (8.0, 100.0, z));
            world.join_vitals(key); world.join_inventory(key); world.join_player_entity(key);
            world.register_broadcast_listener(key);
        }
        world.set_player_rot(attacker, 0.0, 0.0);
        world.player_on_ground.insert(victim, false);
        let spear = crate::items::item_registry().id_of("iron_spear").unwrap() as u32;
        world.inventories.get_mut(&attacker).unwrap().set_slot(0, Stack::of(spear, 1));
        super::perform_stab(&mut world, attacker);
        let id = world.player_entity_ids[&victim];
        let expected = crate::damage::encode_set_entity_motion(id as i32, (0.0, 0.0, 0.6));
        assert!(world.broadcast_log.iter().any(|event| event.packet_id == crate::game_packets_data::CB_SET_ENTITY_MOTION
            && event.payload == expected), "airborne target has no artificial upward impulse");
        assert!(world.respawn_player(victim));
        assert!(!world.player_on_ground.contains_key(&victim));
        world.player_on_ground.insert(victim, false);
        world.leave_player_entity(victim);
        assert!(!world.player_on_ground.contains_key(&victim));
    }

    #[test]
    fn melee_enchantment_and_sprint_push_players_and_mobs_after_damage() {
        let mut world = BlockWorld::new(9);
        let (attacker, victim) = (21, 22);
        for (key, z) in [(attacker, 8.0), (victim, 10.0)] {
            world.set_player_pos(key, (8.0, 100.0, z));
            world.join_vitals(key); world.join_inventory(key); world.join_player_entity(key);
            world.register_broadcast_listener(key);
        }
        world.set_player_rot(attacker, 0.0, 0.0);
        let sword = crate::items::item_registry().id_of("iron_sword").unwrap() as u32;
        let mut levels = std::collections::BTreeMap::new();
        levels.insert(crate::enchantments::ENCHANTMENTS.id_of("knockback").unwrap() as u32, 1);
        let mut patch = component_core::Patch::default();
        patch.set(component_core::component_ids::ENCHANTMENTS, component_core::Value::Enchantments(levels));
        world.inventories.get_mut(&attacker).unwrap().set_slot(0, Stack::with_patch(sword, 1, patch));
        world.set_player_sprinting(attacker, true);
        let attacker_id = world.player_entity_ids[&attacker];
        let victim_id = world.player_entity_ids[&victim];
        let hit = super::attack_other_player(&mut world, attacker, victim, attacker_id, victim_id, true).unwrap();
        assert!((hit.knockback.unwrap().2 - 1.2).abs() < 1e-6);
        assert!(!world.critical_attack_pose(attacker, true, true).sprinting);
        let kind = crate::entity_types::ENTITY_TYPES.id_of("zombie").unwrap();
        let category = crate::entity_types::ENTITY_TYPES.by_id(kind).unwrap().category;
        world.mobs.insert(600, crate::mob_spawn::Mob { id: 600, entity_type: kind as u32, category,
            x: 8.0, y: 100.0, z: 11.0, age: 0 });
        let source = crate::damage::DamageSource { position: Some((8.0, 100.0, 8.0)),
            ..crate::damage::DamageSource::of_type("player_attack") };
        let power = super::melee_knockback_power(&world, attacker, false, 1.0);
        let mut hit = world.hurt_mob(600, 1.0, &source).unwrap();
        super::apply_mob_melee_knockback(&mut world, attacker, 600, &mut hit, power, true);
        assert!((world.mob_ai.brains[&600].kb_z - 0.7).abs() < 1e-6);
        assert_eq!(power, 0.5);
        assert_eq!(super::melee_knockback_power(&world, attacker, true, 0.5), 0.5);
    }

    #[test]
    fn stab_knockback_uses_current_enchantment_registry_ids() {
        let mut world = BlockWorld::new(9);
        let mut frame = Vec::new();
        crate::protocol::write_string(&mut frame, "minecraft:enchantment");
        crate::protocol::write_varint(&mut frame, 2);
        crate::protocol::write_string(&mut frame, "minecraft:knockback"); frame.push(0);
        crate::protocol::write_string(&mut frame, "minecraft:sharpness"); frame.push(0);
        let mut registry = component_core::registry_context::RegistryContext::default();
        registry.observe_registry_data(&frame).unwrap();
        world.component_context = std::sync::Arc::new(registry);
        let mut levels = std::collections::BTreeMap::new();
        levels.insert(0, 2);
        let mut patch = component_core::Patch::default();
        patch.set(component_core::component_ids::ENCHANTMENTS, component_core::Value::Enchantments(levels));
        let spear = crate::items::item_registry().id_of("iron_spear").unwrap() as u32;
        assert_eq!(super::weapon_knockback(&world, &Stack::with_patch(spear, 1, patch)), 1.0);
    }

    #[test]
    fn stab_extra_knockback_updates_mob_even_when_damage_is_on_cooldown() {
        let mut world = BlockWorld::new(9);
        world.get_or_generate(0, 0);
        for x in 3..=10 { for y in 99..=103 { for z in 6..=10 {
            world.set_block((x, y, z), crate::worldgen::AIR);
        } } }
        let attacker = 21;
        world.set_player_pos(attacker, (8.0, 100.0, 8.0));
        world.join_vitals(attacker); world.join_inventory(attacker); world.join_player_entity(attacker);
        world.register_broadcast_listener(attacker);
        world.set_player_rot(attacker, 90.0, 0.0);
        let spear = crate::items::item_registry().id_of("iron_spear").unwrap() as u32;
        let mut patch = component_core::Patch::default();
        patch.set(component_core::component_ids::PIERCING_WEAPON,
            component_core::Value::PiercingWeapon(component_core::PiercingWeapon {
                deals_knockback: true, dismounts: false, sound: None, hit_sound: None,
            }));
        world.inventories.get_mut(&attacker).unwrap().set_slot(0, Stack::with_patch(spear, 1, patch));
        let id = 600;
        let kind = crate::entity_types::ENTITY_TYPES.id_of("zombie").unwrap();
        let category = crate::entity_types::ENTITY_TYPES.by_id(kind).unwrap().category;
        world.mobs.insert(id, crate::mob_spawn::Mob { id, entity_type: kind as u32, category,
            x: 5.0, y: 100.0, z: 8.0, age: 0 });
        super::perform_stab(&mut world, attacker);
        let health = world.mob_vitals[&id].health;
        let first = world.mob_ai.brains[&id].kb_x;
        assert!(first < -0.59, "ordinary and piercing pushes combine: {first}");
        world.attack_ticks.insert(attacker, 100);
        super::perform_stab(&mut world, attacker);
        assert_eq!(world.mob_vitals[&id].health, health, "damage cooldown rejects repeated damage");
        let second = world.mob_ai.brains[&id].kb_x;
        assert!(second < first, "piercing still applies its extra push: {second}");
        let mut levels = std::collections::BTreeMap::new();
        levels.insert(crate::enchantments::ENCHANTMENTS.id_of("knockback").unwrap() as u32, 1);
        let mut patch = component_core::Patch::default();
        patch.set(component_core::component_ids::ENCHANTMENTS, component_core::Value::Enchantments(levels));
        patch.set(component_core::component_ids::PIERCING_WEAPON,
            component_core::Value::PiercingWeapon(component_core::PiercingWeapon {
                deals_knockback: true, dismounts: false, sound: None, hit_sound: None,
            }));
        world.inventories.get_mut(&attacker).unwrap().set_slot(0, Stack::with_patch(spear, 1, patch));
        world.attack_ticks.insert(attacker, 100);
        super::perform_stab(&mut world, attacker);
        let enchanted = world.mob_ai.brains[&id].kb_x;
        assert!((enchanted - ((second / 2.0 - 0.4) / 2.0 - 0.5)).abs() < 1e-6,
            "base and enchantment are separate knockbacks: {enchanted}");
        let grounded = super::piercing_knockback((0.0, 0.0, 0.0), 0.0, 0.5, true);
        assert!((grounded.1 - 0.2).abs() < 1e-9 && (grounded.2 - 0.2).abs() < 1e-9);
        assert_eq!(super::piercing_knockback((1.0, 2.0, 3.0), 0.0, 1.0, true), (1.0, 2.0, 3.0));
    }

    #[test]
    fn stab_component_sounds_reach_expected_listeners_on_miss_and_hit() {
        let mut world = BlockWorld::new(9);
        world.get_or_generate(0, 0);
        for x in 5..=10 { for y in 99..=103 { for z in 6..=15 {
            world.set_block((x, y, z), crate::worldgen::AIR);
        } } }
        let (attacker, listener, distant) = (21, 22, 23);
        for (key, pos) in [(attacker, (8.0, 100.0, 8.0)), (listener, (9.0, 100.0, 11.0)), (distant, (40.0, 100.0, 8.0))] {
            world.set_player_pos(key, pos);
            world.join_vitals(key);
            world.join_inventory(key);
            world.join_player_entity(key);
            world.register_broadcast_listener(key);
        }
        world.set_player_rot(attacker, 0.0, 0.0);
        let sound = |name: &str| component_core::SoundEventHolder::Direct(component_core::SoundEventData {
            location: name.into(), fixed_range_bits: None,
        });
        let mut patch = component_core::Patch::default();
        patch.set(component_core::component_ids::PIERCING_WEAPON,
            component_core::Value::PiercingWeapon(component_core::PiercingWeapon {
                deals_knockback: false, dismounts: false,
                sound: Some(sound("minecraft:test.stab")), hit_sound: Some(sound("minecraft:test.hit")),
            }));
        let spear = crate::items::item_registry().id_of("iron_spear").unwrap() as u32;
        let stack = Stack::with_patch(spear, 1, patch);
        world.inventories.get_mut(&attacker).unwrap().set_slot(0, stack);
        let sounds = |world: &mut BlockWorld, key| world.take_broadcast(key).into_iter()
            .filter(|(id, _)| *id == crate::game_packets_data::CB_SOUND)
            .map(|(_, bytes)| bytes).collect::<Vec<_>>();
        super::perform_stab(&mut world, attacker);
        assert!(sounds(&mut world, attacker).is_empty());
        let miss = sounds(&mut world, listener);
        assert_eq!(miss.len(), 1);
        assert!(miss[0].windows(b"minecraft:test.stab".len()).any(|w| w == b"minecraft:test.stab"));
        assert!(sounds(&mut world, distant).is_empty());
        world.set_player_pos(listener, (8.0, 100.0, 11.0));
        world.attack_ticks.insert(attacker, 100);
        super::perform_stab(&mut world, attacker);
        let own = sounds(&mut world, attacker);
        let heard = sounds(&mut world, listener);
        assert_eq!((own.len(), heard.len()), (1, 2));
        assert!(own[0].windows(b"minecraft:test.hit".len()).any(|w| w == b"minecraft:test.hit"));
        assert_eq!(own[0], heard[0]);
        assert!(heard[1].windows(b"minecraft:test.stab".len()).any(|w| w == b"minecraft:test.stab"));
        assert!(sounds(&mut world, distant).is_empty());
    }

    #[test]
    fn stab_action_hits_multiple_living_targets_and_respects_wall_and_charge() {
        let mut world = BlockWorld::new(9);
        world.get_or_generate(0, 0);
        for x in 5..=10 { for y in 99..=103 { for z in 6..=15 {
            world.set_block((x, y, z), crate::worldgen::AIR);
        } } }
        let (attacker, victim) = (21, 22);
        for (key, z) in [(attacker, 8.0), (victim, 11.0)] {
            world.set_player_pos(key, (8.0, 100.0, z));
            world.join_vitals(key);
            world.join_inventory(key);
            world.join_player_entity(key);
            world.register_broadcast_listener(key);
            world.set_player_tracked_chunks(key, &[(0, 0)].into_iter().collect());
        }
        world.set_player_rot(attacker, 0.0, 0.0);
        let spear = crate::items::item_registry().id_of("iron_spear").unwrap() as u32;
        world.inventories.get_mut(&attacker).unwrap().set_slot(0, Stack::of(spear, 1));
        let id = 600;
        let kind = crate::entity_types::ENTITY_TYPES.id_of("zombie").unwrap();
        let category = crate::entity_types::ENTITY_TYPES.by_id(kind).unwrap().category;
        world.mobs.insert(id, crate::mob_spawn::Mob { id, entity_type: kind as u32, category,
            x: 8.0, y: 100.0, z: 12.0, age: 0 });
        let mut interaction = crate::block_interaction::PlayerInteraction::new();
        interaction.player_key = Some(attacker);
        let mut packet = vec![8];
        packet.extend_from_slice(&0u64.to_be_bytes());
        packet.extend_from_slice(&[0, 0]);
        world.set_player_sprinting(attacker, true);
        assert!(super::dispatch_player_action_payload(&mut world, &mut interaction, attacker, false, &packet).is_none());
        assert!(world.player_is_sprinting(attacker), "unloaded client does not change sprint state");
        assert_eq!(world.player_vitals(victim).unwrap().health, 20.0);
        let result = super::dispatch_player_action_payload(&mut world, &mut interaction, attacker, true, &packet).unwrap();
        assert!(!result.sprinting, "connection receives the state after the stab push");
        assert!(world.player_vitals(victim).unwrap().health < 20.0, "first player hit");
        let victim_id = world.player_entity_ids[&victim];
        let velocity = super::piercing_knockback((0.0, 0.4, 0.4), 0.0, 0.0, true);
        assert!(world.broadcast_log.iter().any(|event| event.packet_id == crate::game_packets_data::CB_SET_ENTITY_MOTION
            && event.payload == crate::damage::encode_set_entity_motion(victim_id as i32, velocity)), "victim receives combined knockback");
        assert!(world.mob_vitals[&id].health < crate::mob_spawn::max_health("zombie"), "second mob hit through player");
        assert_eq!(world.inventories[&attacker].held().damage(), 2, "each living hit wears the spear");
        let victim_health = world.player_vitals(victim).unwrap().health;
        let mob_health = world.mob_vitals[&id].health;
        super::dispatch_player_action_payload(&mut world, &mut interaction, attacker, true, &packet).unwrap();
        assert_eq!(world.player_vitals(victim).unwrap().health, victim_health, "uncharged second stab is rejected");
        assert_eq!(world.mob_vitals[&id].health, mob_health);
        world.attack_ticks.insert(attacker, 100);
        world.set_block((8, 101, 10), crate::worldgen::STONE);
        world.set_player_sprinting(attacker, true);
        world.vitals.get_mut(&victim).unwrap().damage_cooldown = 0.0;
        world.mob_vitals.get_mut(&id).unwrap().damage_cooldown = 0.0;
        let result = super::dispatch_player_action_payload(&mut world, &mut interaction, attacker, true, &packet).unwrap();
        assert!(result.sprinting, "a blocked stab does not stop sprinting");
        assert_eq!(world.player_vitals(victim).unwrap().health, victim_health, "wall blocks the ray");
        assert_eq!(world.mob_vitals[&id].health, mob_health);
        world.set_block((8, 101, 10), crate::worldgen::AIR);
        world.apply_game_rule("pvp", Some("false")).unwrap();
        world.attack_ticks.insert(attacker, 100);
        world.mob_vitals.get_mut(&id).unwrap().health = 0.1;
        super::dispatch_player_action_payload(&mut world, &mut interaction, attacker, true, &packet).unwrap();
        assert_eq!(world.player_vitals(victim).unwrap().health, victim_health, "PvP rule prevents the player hit");
        assert!(world.is_mob_dying(id), "a lethal stab enters the shared mob-death lifecycle");
        assert!(world.broadcast_log.iter().any(|event| event.packet_id == crate::game_packets_data::CB_ENTITY_EVENT
            && event.payload == crate::death::encode_entity_event(id as i32, crate::death::ENTITY_EVENT_DEATH)));
    }

    #[test]
    fn spear_charge_and_damage_follow_builtin_material_and_patch() {
        let mut world = BlockWorld::new(9);
        let key = 0x68;
        let cases = [
            ("wooden_spear", 1.0, 0.65f32), ("stone_spear", 2.0, 0.75),
            ("copper_spear", 2.0, 0.85), ("iron_spear", 3.0, 0.95),
            ("golden_spear", 1.0, 0.95), ("diamond_spear", 4.0, 1.05),
            ("netherite_spear", 5.0, 1.15),
        ];
        for (name, base, duration) in cases {
            let item = crate::items::item_registry().id_of(name).unwrap() as u32;
            world.join_inventory(key).set_slot(0, Stack::of(item, 1));
            assert_eq!(world.player_attack_damage(key), base, "{name}");
            let delay = crate::damage::attack_delay_ticks(Some(name));
            assert!((delay - 20.0 / (1.0 / duration)).abs() < 1e-5, "{name}");
            world.attack_ticks.insert(key, 0);
            assert!(world.player_cannot_attack_with_item(key), "{name} starts uncharged");
            world.attack_ticks.insert(key, delay.ceil() as u32);
            assert!(!world.player_cannot_attack_with_item(key), "{name} finishes charging");
        }
        let iron = crate::items::item_registry().id_of("iron_spear").unwrap() as u32;
        let mut patch = Patch::default();
        patch.remove(component_core::component_ids::MINIMUM_ATTACK_CHARGE);
        world.inventories.get_mut(&key).unwrap().set_slot(0, Stack::with_patch(iron, 1, patch));
        world.attack_ticks.insert(key, 0);
        assert!(!world.player_cannot_attack_with_item(key), "removed component suppresses the default gate");
    }

    #[test]
    fn attack_admission_uses_the_weapon_attack_range_component() {
        // `Player#getAttackRangeWith(weaponItem)`: a spear carries ATTACK_RANGE
        // (2.0 / 4.5 / 2.0 / 6.5 / 0.125 / 0.5), so its reach is far shorter
        // than the default ENTITY_INTERACTION_RANGE (3.0) used by bare hands.
        let player_key = 0x68;
        let mut world = BlockWorld::new(9);
        world.set_player_pos(player_key, (8.0, 62.0, 8.0));
        let zombie = crate::entity_types::ENTITY_TYPES.id_of("zombie").unwrap() as u32;
        let category = crate::entity_types::ENTITY_TYPES
            .by_id(zombie as usize)
            .unwrap()
            .category;
        world.mobs.insert(
            902,
            crate::mob_spawn::Mob {
                id: 902,
                entity_type: zombie,
                category,
                x: 8.0 + 6.0,
                y: 62.0,
                z: 8.0,
                age: 0,
            },
        );
        // Bare hands: default range 3.0 + buffer 3.0 = 6.0 from the eye; a
        // target whose AABB starts 5.7 away is admitted.
        world.join_inventory(player_key).set_slot(0, Stack::of(1, 1));
        assert!(world.player_within_attack_range(
            player_key,
            902,
            crate::attack_admission::ATTACK_RANGE_BUFFER
        ));

        // The same distance with an iron spear: max 4.5 + margin 0.125 + buffer
        // 3.0 = 7.625 from the eye, but the min range is 2.0 - 0.125 - 3.0, so
        // the far bound still admits; check the component is actually read.
        let spear = 1450u32;
        world.inventories.get_mut(&player_key).unwrap().set_slot(0, Stack::of(spear, 1));
        let range = world.main_hand_attack_range(player_key, false);
        assert!(
            (range.max_reach - 4.5).abs() < 1e-6,
            "the spear ATTACK_RANGE component must override the default: {range:?}"
        );
        assert!((range.hitbox_margin - 0.125).abs() < 1e-6);

        // A plain item still uses the default interaction range.
        world.inventories.get_mut(&player_key).unwrap().set_slot(0, Stack::of(1, 1));
        let plain = world.main_hand_attack_range(player_key, false);
        assert!((plain.max_reach - 3.0).abs() < 1e-6);
        assert_eq!(plain.hitbox_margin, 0.0);
    }

    #[test]
    fn attack_admission_rejects_out_of_range_targets_and_admits_close_ones() {
        // Pinned `handleAttack`: `isWithinAttackRange(mainHand, bounds, 3.0)`
        // rejects before `Player#attack`, so nothing is damaged or swung.
        let player_key = 0x66;
        let mut world = BlockWorld::new(7);
        world.set_player_pos(player_key, (8.0, 62.0, 8.0));
        world.join_inventory(player_key).set_slot(0, Stack::of(1, 1));
        let zombie = crate::entity_types::ENTITY_TYPES.id_of("zombie").unwrap() as u32;
        let category = crate::entity_types::ENTITY_TYPES
            .by_id(zombie as usize)
            .unwrap()
            .category;
        // A zombie 10 blocks away: eye-to-AABB distance ~9.7 > 3.0 + 3.0.
        world.mobs.insert(
            900,
            crate::mob_spawn::Mob {
                id: 900,
                entity_type: zombie,
                category,
                x: 18.0,
                y: 62.0,
                z: 8.0,
                age: 0,
            },
        );
        assert!(
            !world.player_within_attack_range(
                player_key,
                900,
                crate::attack_admission::ATTACK_RANGE_BUFFER
            ),
            "a target 10 blocks away is outside the native attack range"
        );

        // Move it adjacent: the eye-to-AABB distance is now ~0.7.
        world.mobs.get_mut(&900).unwrap().x = 9.0;
        assert!(
            world.player_within_attack_range(
                player_key,
                900,
                crate::attack_admission::ATTACK_RANGE_BUFFER
            ),
            "an adjacent target is inside the native attack range"
        );
    }

    #[test]
    fn attack_admission_classifies_invalid_targets_like_vanilla() {
        let player_key = 0x67;
        let mut world = BlockWorld::new(8);
        world.set_player_pos(player_key, (8.0, 62.0, 8.0));
        // A dropped item is an invalid attack target (vanilla disconnects).
        world.dropped_items.insert(
            901,
            crate::inventory::DroppedItem::new(901, (8.5, 62.0, 8.5), 1, 1),
        );
        let (class, _, _) = world.attack_target_facts(player_key, 901).unwrap();
        assert!(class.is_invalid_entity());
        // An unknown id is the `target == null` early return, not a disconnect.
        assert!(world.attack_target_facts(player_key, 999_999).is_none());
    }

    #[test]
    fn sb_attack_packet_preflight_gates_all_spears_and_leaves_regular_items_on_existing_path() {
        let player_key = 0x55;
        let payload = packet_target(77);
        let mut world = BlockWorld::new(1);
        let mut inventory = PlayerInventory::new();
        for item in 1447..=1453 {
            inventory.set_slot(0, Stack::of(item, 1));
            world.inventories.insert(player_key, inventory.clone());
            assert_eq!(
                sb_attack_piercing_gate(&world, player_key, &payload),
                (Some(77), true),
                "native spear item {item} must short-circuit ordinary SB_ATTACK damage"
            );
        }

        inventory.set_slot(0, Stack::of(1, 1));
        world.inventories.insert(player_key, inventory);
        assert_eq!(sb_attack_piercing_gate(&world, player_key, &payload), (Some(77), false));
        assert_eq!(sb_attack_piercing_gate(&world, player_key, &[]), (None, false));
        assert_eq!(sb_attack_piercing_gate(&world, player_key, &[0x80]), (None, false));
        assert_eq!(sb_attack_piercing_gate(&world, player_key, &[77, 0]), (None, false));
    }

    #[test]
    fn sb_attack_gate_uses_effective_component_override_and_removal() {
        let player_key = 0x55;
        let payload = packet_target(77);
        let item = 1450;
        let native = component_core::prototypes::item(item)
            .and_then(|patch| patch.added_value(PIERCING_WEAPON))
            .expect("iron spear prototype must define PIERCING_WEAPON");
        let Value::PiercingWeapon(mut override_value) = native.clone() else {
            panic!("PIERCING_WEAPON must use its typed value");
        };
        // A real per-stack override still follows the native component branch;
        // detection depends on effective presence, not on the prototype ID.
        override_value.dismounts = !override_value.dismounts;
        let mut override_patch = Patch::default();
        override_patch.set(PIERCING_WEAPON, Value::PiercingWeapon(override_value));
        let overridden = Stack::with_patch(item, 1, override_patch);
        let mut world = BlockWorld::new(1);
        let mut inventory = PlayerInventory::new();
        inventory.set_slot(0, overridden);
        world.inventories.insert(player_key, inventory.clone());
        assert_eq!(sb_attack_piercing_gate(&world, player_key, &payload), (Some(77), true));

        // Removing the prototype component restores the ordinary SB_ATTACK path.
        let mut removal_patch = Patch::default();
        removal_patch.remove(PIERCING_WEAPON);
        let removed = Stack::with_patch(item, 1, removal_patch);
        inventory.set_slot(0, removed);
        world.inventories.insert(player_key, inventory);
        assert_eq!(sb_attack_piercing_gate(&world, player_key, &payload), (Some(77), false));
    }
}

fn queue_scoreboard_snapshot(world: &mut crate::block_interaction::BlockWorld, viewer: u64) {
    let mut packets = Vec::new();
    let mut names: Vec<_> = world.scoreboard.objectives.keys().collect(); names.sort();
    for name in names {
        let criterion = &world.scoreboard.objectives[name];
        let display = world.scoreboard.objective_displays.get(name).map(String::as_str).unwrap_or(name);
        packets.push((crate::game_packets_data::CB_SET_OBJECTIVE,
            crate::game_packets_extra::encode_set_objective(name, 0, display, u32::from(criterion == "health"))));
        let mut holders: Vec<_> = world.scoreboard.scores.iter().filter_map(|(holder, scores)| scores.get(name).map(|value| (holder, *value))).collect();
        holders.sort_by(|a, b| a.0.cmp(b.0));
        for (holder, value) in holders {
            packets.push((crate::game_packets_data::CB_SET_SCORE, crate::game_packets_extra::encode_set_score(holder, name, value)));
        }
    }
    let mut slots: Vec<_> = world.scoreboard.displays.iter().collect(); slots.sort_by_key(|(slot, _)| **slot);
    for (slot, name) in slots {
        if world.scoreboard.objectives.contains_key(name) {
            packets.push((crate::game_packets_data::CB_SET_DISPLAY_OBJECTIVE,
                crate::game_packets_extra::encode_set_display_objective(*slot as u32, name)));
        }
    }
    for (id, payload) in packets { world.send_to(viewer, id, payload); }
}

fn queue_team_snapshot(world: &mut crate::block_interaction::BlockWorld, viewer: u64) {
    let snapshots: Vec<_> = world.scoreboard.teams.iter().map(|(name, team)| {
        let mut packet = crate::game_packets_extra::encode_set_player_team_add(
            name, name, "", "", 0, 0, 0, if team.friendly_fire { 3 } else { 2 });
        crate::protocol::write_varint(&mut packet, team.members.len() as u32);
        for member in &team.members { crate::protocol::write_string(&mut packet, member); }
        packet
    }).collect();
    for packet in snapshots { world.send_to(viewer, crate::game_packets_data::CB_SET_PLAYER_TEAM, packet); }
}

/// E150：`ChunkMap.TrackedEntity.updatePlayers` —— 玩家进入视图时补发
/// CB 1 + metadata，离开视图时补发 CB 73。
///
/// 生成时的广播已经给“当时可见”的连接记入了 `seenBy`（
/// `BlockInteraction::broadcast_entity`），所以本函数只处理两类缺口：
///  * 实体在视图外生成、随后玩家走进视图；
///  * 玩家登录/移动时，视图内已存在的实体（含登录前就在的）。
fn queue_entity_tracking(
    world: &mut crate::block_interaction::BlockWorld,
    player_key: u64,
) {
    use crate::entity_packets::AddEntityPacket;
    struct TrackedAdd {
        id: u32,
        origin: (f64, f64, f64),
        range: f64,
        add: Vec<u8>,
        pairing_packets: Vec<(u32, Vec<u8>)>,
    }
    // E150：还没走完“延迟生成”广播的实体（箭/生物掉落物）先跳过 —— 它们的
    // CB 1 会在同一 tick 的 `tick_projectiles_at` / `take_item_spawns` 里入队
    // 并记录 seenBy，否则这里会抢先补发一次，客户端收到两条 CB 1。
    let pending: std::collections::BTreeSet<u32> = world
        .pending_arrow_spawns
        .iter()
        .copied()
        .chain(world.pending_item_spawns.iter().copied())
        .collect();
    let mut tracked: Vec<TrackedAdd> = Vec::new();
    // 生物（首包包含当前生命、幼崽/驯服状态、职业及已建模装备）。
    let mobs: Vec<_> = world.mobs.values().copied().collect();
    for mob in mobs {
        let yaw = world
            .mob_ai
            .brains
            .get(&mob.id)
            .map(|b| b.yaw)
            .unwrap_or(0.0);
        let mut buf = Vec::new();
        AddEntityPacket {
            id: mob.id,
            uuid: mob_uuid(mob.id),
            entity_type_id: mob.entity_type,
            x: mob.x,
            y: mob.y,
            z: mob.z,
            movement: (0.0, 0.0, 0.0),
            x_rot: 0,
            y_rot: crate::entity_packets::pack_degrees(yaw),
            y_head_rot: crate::entity_packets::pack_degrees(yaw),
            data: 0,
        }
        .encode(&mut buf);
        let mut pairing_packets = Vec::new();
        if let Some(data) = entity_pairing_metadata(world, mob.id, mob.entity_type, mob.is_baby()) {
            pairing_packets.push((CB_SET_ENTITY_DATA, data));
        }
        if let Some(equipment) = encode_pairing_equipment(world, mob.id, None) {
            pairing_packets.push((CB_SET_EQUIPMENT, equipment));
        }
        // Late trackers receive the retained entity's current death state.
        if world.is_mob_dying(mob.id) {
            pairing_packets.push((
                CB_ENTITY_EVENT,
                crate::death::encode_entity_event(mob.id as i32, crate::death::ENTITY_EVENT_DEATH),
            ));
        }
        pairing_packets.extend(world.active_effect_packets(mob.id));
        tracked.push(TrackedAdd {
            id: mob.id,
            origin: mob.pos(),
            range: entity_range(mob.entity_type),
            add: buf,
            pairing_packets,
        });
    }
    for tnt in world.primed_tnt.values() {
        let kind = crate::entity_types::ENTITY_TYPES.id_of("tnt").expect("built-in TNT") as u32;
        tracked.push(TrackedAdd { id: tnt.id, origin: tnt.pos, range: entity_range(kind),
            add: tnt.add_packet(), pairing_packets: vec![(CB_SET_ENTITY_DATA, tnt.fuse_packet())] });
    }
    for pearl in world.ender_pearls.values() {
        let kind = crate::entity_types::ENTITY_TYPES.id_of("ender_pearl").expect("ender pearl") as u32;
        tracked.push(TrackedAdd { id: pearl.id, origin: pearl.pos, range: entity_range(kind),
            add: pearl.add_packet(world.player_entity_ids.get(&pearl.owner).copied()), pairing_packets: Vec::new() });
    }
    for crystal in world.end_crystals.values() {
        let kind = crate::entity_types::ENTITY_TYPES.id_of("end_crystal").expect("built-in end crystal") as u32;
        tracked.push(TrackedAdd { id: crystal.id, origin: crystal.pos, range: entity_range(kind),
            add: crystal.add_packet(), pairing_packets: crystal.metadata().into_iter().map(|data| (CB_SET_ENTITY_DATA, data)).collect() });
    }
    // 矿车。
    for cart in world.minecarts.values() {
        let mut buf = Vec::new();
        AddEntityPacket {
            id: cart.id,
            uuid: mob_uuid(cart.id),
            entity_type_id: crate::minecart::minecart_entity_type_id(),
            x: cart.x,
            y: cart.y,
            z: cart.z,
            movement: (cart.vx, 0.0, cart.vz),
            x_rot: crate::entity_packets::pack_degrees(cart.x_rot),
            y_rot: crate::entity_packets::pack_degrees(cart.y_rot),
            y_head_rot: crate::entity_packets::pack_degrees(cart.y_rot),
            data: 0,
        }
        .encode(&mut buf);
        tracked.push(TrackedAdd {
            id: cart.id,
            origin: cart.pos(),
            range: entity_range(crate::minecart::minecart_entity_type_id()),
            add: buf,
            pairing_packets: encode_pairing_equipment(world, cart.id, None)
                .map(|v| vec![(CB_SET_EQUIPMENT, v)]).unwrap_or_default(),
        });
    }
    // 箭。
    for a in world.projectiles.values() {
        let (vx, vy, vz) = a.velocity();
        let horiz = (vx * vx + vz * vz).sqrt();
        let yaw = vx.atan2(vz).to_degrees() as f32;
        let pitch = vy.atan2(horiz).to_degrees() as f32;
        let mut buf = Vec::new();
        AddEntityPacket {
            id: a.id,
            uuid: arrow_uuid(a.id),
            entity_type_id: crate::projectile::projectile_entity_type_id(a.kind),
            x: a.x,
            y: a.y,
            z: a.z,
            movement: (vx, vy, vz),
            x_rot: crate::entity_packets::pack_degrees(pitch),
            y_rot: crate::entity_packets::pack_degrees(yaw),
            y_head_rot: crate::entity_packets::pack_degrees(yaw),
            data: 0,
        }
        .encode(&mut buf);
        let mut pairing_packets = Vec::new();
        if a.entity_flags_byte() != 0 {
            pairing_packets.push((CB_SET_ENTITY_DATA, crate::e127::encode_metadata(
                a.id,
                &[(8, crate::e127::SER_BYTE, vec![a.entity_flags_byte()])],
            )));
        }
        if let Some(equipment) = encode_pairing_equipment(world, a.id, None) {
            pairing_packets.push((CB_SET_EQUIPMENT, equipment));
        }
        tracked.push(TrackedAdd {
            id: a.id,
            origin: a.pos(),
            range: entity_range(crate::projectile::projectile_entity_type_id(a.kind)),
            add: buf,
            pairing_packets,
        });
    }
    // 掉落物（CB 1 + CB 101 item stack）。
    for item in world.dropped_items.values() {
        let add = crate::block_interaction::encode_item_entity_add_with_motion(
            item.entity_id,
            item.pos.0,
            item.pos.1,
            item.pos.2,
            (item.vx, item.vy, item.vz),
        );
        let data = crate::block_interaction::encode_item_entity_stack(
            item.entity_id,
            &item.stack,
        );
        tracked.push(TrackedAdd {
            id: item.entity_id,
            origin: item.pos,
            range: entity_range(crate::block_interaction::item_entity_type_id()),
            add,
            pairing_packets: vec![(CB_SET_ENTITY_DATA, data)],
        });
    }
    for t in tracked {
        if pending.contains(&t.id) {
            continue;
        }
        let visible = world.entity_visible_to(player_key, t.origin, t.range);
        let seen = world.is_entity_seen_by(t.id, player_key);
        if visible && !seen {
            world.set_entity_seen_by(t.id, player_key, true);
            world.send_to(player_key, CB_ADD_ENTITY, t.add);
            for (packet_id, payload) in t.pairing_packets {
                world.send_to(player_key, packet_id, payload);
            }
        } else if !visible && seen {
            world.set_entity_seen_by(t.id, player_key, false);
            let mut buf = Vec::new();
            p::write_varint(&mut buf, 1);
            p::write_varint(&mut buf, t.id);
            world.send_to(player_key, CB_REMOVE_ENTITIES, buf);
        }
    }

    // E153: players are entities too. The local player is created from CB 46
    // and must not be re-added to itself; other live players need their profile
    // before CB 2 so the client can resolve the player entity.
    let player_keys: Vec<u64> = world.player_entity_ids.keys().copied()
        .filter(|&key| key != player_key)
        .collect();
    for subject_key in player_keys {
        queue_player_entity_tracking(world, player_key, subject_key);
    }
}

/// E153/E156: update one moving player's visibility for one already-connected
/// viewer. Called from both the normal tracker tick and the movement handler.
pub(crate) fn queue_player_entity_tracking(
    world: &mut crate::block_interaction::BlockWorld,
    viewer_key: u64,
    subject_key: u64,
) {
    use crate::entity_packets::AddEntityPacket;
    if viewer_key == subject_key {
        return;
    }
    let Some(&id) = world.player_entity_ids.get(&subject_key) else { return };
    let Some(&origin) = world.players.get(&subject_key) else { return };
    let Some(name) = world.player_names.get(&subject_key).cloned() else { return };
    let Some(&uuid) = world.player_uuids.get(&subject_key) else { return };
    let player_range = crate::entity_types::ENTITY_TYPES
        .id_of("player")
        .map(|id| entity_range(id as u32))
        .unwrap_or(128.0);
    let visible = world.entity_visible_in_dimension(viewer_key, world.player_dimension(subject_key), origin, player_range)
        && world.player_entity_broadcast_to(id, viewer_key);
    let seen = world.is_entity_seen_by(id, viewer_key);
    let subject_chunk = (
        (origin.0 / 16.0).floor() as i32,
        (origin.2 / 16.0).floor() as i32,
    );
    let watcher = world.player_tracked_chunks.get(&viewer_key)
            .map(|chunks| chunks.contains(&subject_chunk)).unwrap_or(false);
    e153_trace(
        "visibility_eval",
        format!("viewer={} subject={} entity={} chunk=({}, {}) watcher={} visible={} seen={}", viewer_key, subject_key, id, subject_chunk.0, subject_chunk.1, watcher, visible, seen),
    );
    if visible && !seen {
        world.set_entity_seen_by(id, viewer_key, true);
        let profile = crate::player_sync::PlayerProfile {
            name,
            properties: Vec::new(),
        };
        let info = crate::player_sync::encode_player_info_update(&[(
            u64::from_be_bytes(uuid[..8].try_into().unwrap()),
            u64::from_be_bytes(uuid[8..].try_into().unwrap()),
            &profile,
            crate::player_sync::PlayerEntryData {
                game_mode: 0,
                listed: true,
                latency: world.player_latency_ms(subject_key),
                list_order: 0,
                show_hat: false,
            },
            None,
        )]);
        world.send_to(viewer_key, CB_PLAYER_INFO_UPDATE, info);
        let mut add = Vec::new();
        AddEntityPacket {
            id,
            uuid,
            entity_type_id: crate::entity_types::ENTITY_TYPES
                .id_of("player")
                .unwrap_or(0) as u32,
            x: origin.0,
            y: origin.1,
            z: origin.2,
            movement: (0.0, 0.0, 0.0),
            x_rot: 0,
            y_rot: 0,
            y_head_rot: 0,
            data: 0,
        }
        .encode(&mut add);
        world.send_to(viewer_key, CB_ADD_ENTITY, add);
        let mut metadata = Vec::new();
        if let Some(vitals) = world.player_vitals(subject_key) {
            metadata.push((crate::e127::DATA_HEALTH_ID, crate::e127::SER_FLOAT,
                vitals.health.to_be_bytes().to_vec()));
        }
        if !metadata.is_empty() {
            world.send_to(viewer_key, CB_SET_ENTITY_DATA,
                crate::e127::encode_metadata(id, &metadata));
        }
        if let Some(equipment) = encode_pairing_equipment(world, id, Some(subject_key)) {
            world.send_to(viewer_key, CB_SET_EQUIPMENT, equipment);
        }
        for (packet_id, payload) in world.active_effect_packets(id) {
            world.send_to(viewer_key, packet_id, payload);
        }
        e153_trace(
            "player_add_queued",
            format!("viewer={} subject={} entity={}", viewer_key, subject_key, id),
        );
    } else if !visible && seen {
        world.set_entity_seen_by(id, viewer_key, false);
        let mut buf = Vec::new();
        p::write_varint(&mut buf, 1);
        p::write_varint(&mut buf, id);
        world.send_to(viewer_key, CB_REMOVE_ENTITIES, buf);
        e153_trace(
            "remove_queued",
            format!("viewer={} subject={} entity={}", viewer_key, subject_key, id),
        );
    }
}

/// E154: the state a vanilla `ServerEntity.sendPairingData` snapshot exposes
/// for entity kinds represented by this runtime.
fn entity_pairing_metadata(
    world: &mut crate::block_interaction::BlockWorld,
    entity_id: u32,
    entity_type: u32,
    baby: bool,
) -> Option<Vec<u8>> {
    let mut items = Vec::new();
    if baby {
        items.push((crate::e127::DATA_BABY_ID, crate::e127::SER_BOOLEAN, vec![1]));
    }
    if let Some(health) = world.mob_health(entity_id) {
        items.push((crate::e127::DATA_HEALTH_ID, crate::e127::SER_FLOAT,
            health.to_be_bytes().to_vec()));
    }
    if let Some(tame) = world.tame_states.get(&entity_id) {
        let mut owner = Vec::with_capacity(17);
        if let Some(uuid) = tame.owner {
            owner.push(1);
            owner.extend_from_slice(&uuid);
        } else {
            owner.push(0);
        }
        items.push((crate::e127::DATA_TAME_FLAGS, crate::e127::SER_BYTE,
            vec![tame.flags]));
        items.push((crate::e127::DATA_OWNER_UUID,
            crate::e127::SER_OPTIONAL_LIVING_ENTITY_REFERENCE, owner));
        items.push((crate::e127::DATA_WOLF_COLLAR_COLOR, crate::e127::SER_BYTE,
            vec![tame.collar]));
    }
    if crate::entity_types::ENTITY_TYPES.by_id(entity_type as usize)
        .map(|t| t.path == "villager").unwrap_or(false)
    {
        let profession = world.villager_profession(entity_id);
        items.push((crate::e127::DATA_VILLAGER_DATA, crate::e127::SER_VILLAGER_DATA,
            crate::e127::villager_data_value(
                crate::e127::villager_type_for_entity(entity_id),
                crate::e127::profession_id(profession),
                1,
            )));
    }
    (!items.is_empty()).then(|| crate::e127::encode_metadata(entity_id, &items))
}

/// E154: replay populated equipment slots, including the 26.3 saddle slot.
/// Current player inventory models hands; entity_equipment carries any modeled
/// armor/body/saddle slots. Empty slots are omitted as in ServerEntity.
fn encode_pairing_equipment(
    world: &crate::block_interaction::BlockWorld,
    entity_id: u32,
    inventory_key: Option<u64>,
) -> Option<Vec<u8>> {
    let mut slots = world.entity_equipment.get(&entity_id).cloned().unwrap_or_default();
    if let Some(key) = inventory_key {
        if let Some(inventory) = world.inventories.get(&key) {
            let main = inventory.held();
            let offhand = inventory.slot(crate::inventory::SLOT_OFFHAND);
            if !main.is_empty() { slots.insert(0, main); }
            if !offhand.is_empty() { slots.insert(5, offhand); }
        }
    }
    if slots.is_empty() {
        return None;
    }
    let entries: Vec<_> = slots.into_iter().collect();
    let mut out = Vec::new();
    p::write_varint(&mut out, entity_id);
    for (index, (slot, stack)) in entries.iter().enumerate() {
        out.push(*slot | if index + 1 < entries.len() { 0x80 } else { 0 });
        crate::inventory::write_stack(&mut out, stack);
    }
    Some(out)
}

/// S3 (E57): translate a spawn tick into the entity lifecycle packets:
/// `add_entity` (CB 2) for new mobs, `remove_entities` (CB 73) for despawns.
/// E145: 改为写入世界广播队列，所有在线连接都会收到。
fn queue_spawn_outcome(
    world: &mut crate::block_interaction::BlockWorld,
    outcome: &crate::mob_spawn::SpawnOutcome,
) {
    use crate::entity_packets::AddEntityPacket;
    for mob in &outcome.spawned {
        e153_trace("entity_spawn", format!("entity={} type={} x={:.3} y={:.3} z={:.3}", mob.id, mob.entity_type, mob.x, mob.y, mob.z));
        let mut buf = Vec::new();
        AddEntityPacket {
            id: mob.id,
            uuid: mob_uuid(mob.id),
            entity_type_id: mob.entity_type,
            x: mob.x,
            y: mob.y,
            z: mob.z,
            movement: (0.0, 0.0, 0.0),
            x_rot: 0,
            y_rot: 0,
            y_head_rot: 0,
            data: 0,
        }
        .encode(&mut buf);
        world.broadcast_entity(
            CB_ADD_ENTITY,
            buf,
            (mob.x, mob.y, mob.z),
            entity_range(mob.entity_type),
        );
        if let Some(data) = entity_pairing_metadata(world, mob.id, mob.entity_type, mob.is_baby()) {
            world.broadcast_entity(CB_SET_ENTITY_DATA, data, mob.pos(), entity_range(mob.entity_type));
        }
        if let Some(equipment) = encode_pairing_equipment(world, mob.id, None) {
            world.broadcast_entity(CB_SET_EQUIPMENT, equipment, mob.pos(), entity_range(mob.entity_type));
        }
    }
    if !outcome.removed.is_empty() {
        let mut buf = Vec::new();
        p::write_varint(&mut buf, outcome.removed.len() as u32);
        for id in &outcome.removed {
            p::write_varint(&mut buf, *id);
        }
        world.broadcast(CB_REMOVE_ENTITIES, buf); // 移除对所有人生效
    }
}

/// E145: 方块更新 → CB 9（`send_effects` 的 BlockUpdate 分支的广播版本）。
fn queue_block_updates(
    world: &mut crate::block_interaction::BlockWorld,
    updates: &[(crate::block_interaction::Pos, u32)],
) {
    for (pos, _block_id) in updates {
        let state = world.state_at(*pos);
        let payload = crate::block_interaction::encode_block_update_state(*pos, state);
        // E150: CB 9 只发给跟踪该区块的连接。
        world.broadcast_block(CB_BLOCK_UPDATE, payload, *pos);
    }
}

/// S4 (E58): translate one AI tick into entity movement / lifecycle packets.
/// `move_entity_pos` carries the 1:4096 VecDelta from the last broadcast
/// base; absolute resyncs use `teleport_entity`; despawns use
/// `remove_entities`; creeper destruction reuses the S1 block-update effect.
/// E145: 写入世界广播队列。
fn queue_ai_outcome(
    world: &mut crate::block_interaction::BlockWorld,
    outcome: &crate::mob_ai::AiOutcome,
) {
    // E122: 新生幼崽先发 CB 1 add_entity（客户端必须先有这个实体），
    // 再补心形粒子 —— vanilla `Animal#spawnChildFromBreeding` 在双亲位置
    // 各放一波 `ParticleTypes.HEART`。
    for (baby_id, entity_type, x, y, z) in &outcome.babies {
        let mut buf = Vec::new();
        crate::entity_packets::AddEntityPacket {
            id: *baby_id,
            uuid: mob_uuid(*baby_id),
            entity_type_id: *entity_type,
            x: *x,
            y: *y,
            z: *z,
            movement: (0.0, 0.0, 0.0),
            x_rot: 0,
            y_rot: 0,
            y_head_rot: 0,
            data: 0,
        }
        .encode(&mut buf);
        world.broadcast_entity(
            CB_ADD_ENTITY,
            buf,
            (*x, *y, *z),
            entity_range(*entity_type),
        );
        // E127: `ServerEntity` 首次同步发 `getNonDefaultValues()`，
        // 幼崽的 `AgeableMob.DATA_BABY_ID`(16, BOOLEAN=8) 是唯一非默认项。
        // 26.3 的 set_entity_data 是 CB 101（旧文档的 CB 90 是历史号）。
        if let Some(data) = entity_pairing_metadata(world, *baby_id, *entity_type, true) {
            world.broadcast_entity(CB_SET_ENTITY_DATA, data, (*x, *y, *z), entity_range(*entity_type));
        }
        if let Some(equipment) = encode_pairing_equipment(world, *baby_id, None) {
            world.broadcast_entity(CB_SET_EQUIPMENT, equipment, (*x, *y, *z), entity_range(*entity_type));
        }
        let payload = crate::game_packets_extra::encode_level_particles(
            &crate::game_packets_extra::simple_particle(
                crate::sound_particle::particle_id("heart").unwrap_or(0),
            ),
            false,
            false,
            (*x, *y, *z),
            (0.3, 0.3, 0.3),
            (0.0, 0.0, 0.0),
            5,
            0,
        );
        world.broadcast_entity(
            crate::game_packets_data::CB_LEVEL_PARTICLES,
            payload,
            (*x, *y, *z),
            entity_range(*entity_type),
        );
    }
    for m in &outcome.moves {
        let payload = crate::movement_packets::encode_move_entity_pos(m.id, m.on_ground, &m.delta);
        match world.mobs.get(&m.id) {
            Some(mob) => world.broadcast_entity(
                CB_MOVE_ENTITY_POS,
                payload,
                mob.pos(),
                entity_range(mob.entity_type),
            ),
            None => world.broadcast(CB_MOVE_ENTITY_POS, payload),
        }
    }
    for (id, pos, on_ground) in &outcome.teleports {
        let p = Vec3::new(pos.0, pos.1, pos.2);
        let d = Vec3::new(0.0, 0.0, 0.0);
        let payload = crate::entity_sync::encode_teleport_entity(
            *id, &p, &d, 0.0, 0.0, 0, *on_ground,
        );
        let range = world
            .mobs
            .get(id)
            .map(|mob| entity_range(mob.entity_type))
            .unwrap_or(160.0);
        world.broadcast_entity(CB_TELEPORT_ENTITY, payload, *pos, range);
    }
    if !outcome.removed.is_empty() {
        let mut buf = Vec::new();
        p::write_varint(&mut buf, outcome.removed.len() as u32);
        for id in &outcome.removed {
            p::write_varint(&mut buf, *id);
        }
        world.broadcast(CB_REMOVE_ENTITIES, buf);
    }
    if !outcome.block_updates.is_empty() {
        queue_block_updates(world, &outcome.block_updates);
    }
    for explosion in &outcome.explosions {
        let particle = if explosion.radius < 2.0 || !explosion.interacts_with_blocks {
            "explosion"
        } else { "explosion_emitter" };
        let (Some(particle), Some(sound), Some(poof), Some(smoke)) = (
            crate::sound_particle::particle_id(particle),
            crate::sound_particle::sound_holder_wire_id("entity.generic.explode"),
            crate::sound_particle::particle_id("poof"),
            crate::sound_particle::particle_id("smoke"),
        ) else { continue };
        let particle = crate::game_packets_extra::simple_particle(particle);
        let poof = crate::game_packets_extra::simple_particle(poof);
        let smoke = crate::game_packets_extra::simple_particle(smoke);
        let recipients: Vec<u64> = world.players.iter().filter_map(|(&key, &pos)| {
            let distance = (pos.0 - explosion.pos.0).powi(2)
                + (pos.1 - explosion.pos.1).powi(2) + (pos.2 - explosion.pos.2).powi(2);
            (distance < 4096.0).then_some(key)
        }).collect();
        for key in recipients {
            let knockback = explosion.player_knockback.iter().find_map(|(victim, value)|
                (*victim == key).then_some(*value));
            let payload = crate::game_packets_extra::encode_explode(explosion.pos, explosion.radius,
                explosion.block_count, knockback, &particle, sound,
                &[(&poof, 0.5, 1.0), (&smoke, 1.0, 1.0)], true);
            world.send_to(key, crate::game_packets_data::CB_EXPLODE, payload);
        }
    }
}

#[cfg(test)]
mod creeper_explosion_delivery_tests {
    #[test]
    fn live_ai_explosion_sends_personalized_knockback_only_within_sixty_four_blocks() {
        let mut world = crate::block_interaction::BlockWorld::new(42);
        for (key, pos) in [(1, (8.0, 100.0, 8.0)), (2, (38.0, 100.0, 8.0)), (3, (78.0, 100.0, 8.0))] {
            world.set_player_pos(key, pos);
            world.register_broadcast_listener(key);
        }
        world.get_or_generate(0, 0);
        let kind = crate::entity_types::ENTITY_TYPES.id_of("creeper").unwrap();
        let category = crate::entity_types::ENTITY_TYPES.by_id(kind).unwrap().category;
        world.mobs.insert(2003, crate::mob_spawn::Mob { id: 2003, entity_type: kind as u32,
            category, x: 9.0, y: 100.0, z: 8.0, age: 0 });
        let mut brain = crate::mob_ai::MobBrain::new((9.0, 100.0, 8.0));
        brain.fuse = crate::mob_ai::CREEPER_MAX_SWELL - 1;
        world.mob_ai.brains.insert(2003, brain);
        let outcome = world.tick_ai();
        assert_eq!(outcome.explosions.len(), 1);
        super::queue_ai_outcome(&mut world, &outcome);
        let packets: Vec<_> = world.broadcast_log.iter().filter(|entry|
            entry.packet_id == crate::game_packets_data::CB_EXPLODE).collect();
        assert_eq!(packets.len(), 2);
        assert_eq!(packets.iter().find(|entry| entry.only == Some(1)).unwrap().payload[32], 1);
        assert_eq!(packets.iter().find(|entry| entry.only == Some(2)).unwrap().payload[32], 0);
        assert!(packets.iter().all(|entry| entry.only != Some(3)));
    }

    #[test]
    fn end_crystal_tracks_late_viewer_and_attack_explodes_once() {
        let mut world = crate::block_interaction::BlockWorld::new(42);
        world.get_or_generate(0, 0);
        world.apply_game_rule("mob_griefing", Some("false")).unwrap();
        world.set_block((9, 101, 8), crate::worldgen::STONE);
        let crystal = crate::end_crystal::EndCrystal { id: 2010, pos: (8.5, 101.0, 8.5), show_bottom: false };
        world.end_crystals.insert(crystal.id, crystal.clone());
        world.register_broadcast_listener(10);
        world.set_player_pos(10, (8.5, 100.0, 6.5));
        world.join_vitals(10); world.join_inventory(10); world.join_player_entity(10);
        world.set_player_chunk_view(10, (0, 0));
        super::queue_entity_tracking(&mut world, 10);
        let packets = world.take_broadcast(10);
        assert!(packets.iter().any(|(id, body)| *id == super::CB_ADD_ENTITY && *body == crystal.add_packet()));
        assert!(packets.iter().any(|(id, body)| *id == super::CB_SET_ENTITY_DATA && Some(body.clone()) == crystal.metadata()));
        assert_eq!(super::sb_attack_admission(&world, 10, crystal.id, false), super::AttackAdmission::Admitted);
        let player_id = world.player_entity_ids[&10];
        assert!(super::attack_end_crystal(&mut world, 10, player_id, crystal.id));
        assert!(!world.end_crystals.contains_key(&crystal.id));
        assert!(!super::attack_end_crystal(&mut world, 10, player_id, crystal.id));
        let packets = world.take_broadcast(10);
        assert!(packets.iter().any(|(id, _)| *id == super::CB_REMOVE_ENTITIES));
        assert!(packets.iter().any(|(id, _)| *id == crate::game_packets_data::CB_EXPLODE));
        assert!(world.player_vitals(10).unwrap().health < 20.0);
        assert_eq!(world.block((9, 101, 8)), Some(crate::worldgen::AIR),
            "block-type crystal blasts do not obey the mob-griefing toggle");
    }

    #[test]
    fn projectile_crystal_blast_publishes_arrow_and_crystal_removal() {
        let mut world = crate::block_interaction::BlockWorld::new(42);
        world.get_or_generate(0,0);
        for x in 4..=10 { world.set_block((x,100,8), crate::worldgen::AIR); }
        world.set_player_pos(10, (4.5,100.0,6.5)); world.join_vitals(10);
        world.register_broadcast_listener(10); world.set_player_chunk_view(10,(0,0));
        let crystal = crate::end_crystal::EndCrystal { id: 5000, pos: (8.5,100.0,8.5), show_bottom:false };
        world.end_crystals.insert(crystal.id, crystal);
        let arrow = world.shoot_arrow(None, (4.5,101.0,8.5), (7.0,0.0,0.0));
        let spawn = world.tick_projectiles(); super::queue_projectile_outcome(&mut world, &spawn);
        world.take_broadcast(10);
        let outcome = world.tick_projectiles();
        assert!(outcome.removed.contains(&arrow));
        super::queue_projectile_outcome(&mut world, &outcome);
        let packets = world.take_broadcast(10);
        assert!(packets.iter().any(|(id,_)| *id == crate::game_packets_data::CB_EXPLODE));
        assert!(packets.iter().filter(|(id,_)| *id == super::CB_REMOVE_ENTITIES).count() >= 2);
    }

    #[test]
    fn late_viewer_receives_primed_tnt_and_current_fuse() {
        let mut world = crate::block_interaction::BlockWorld::new(42);
        let pos = (8, 100, 8);
        let tnt = crate::block_interaction::block_registry().id_of("tnt").unwrap() as u32;
        world.set_block(pos, tnt);
        assert!(world.prime_tnt(pos, None, 23, false));
        let entity = world.primed_tnt.values().next().unwrap().clone();
        world.register_broadcast_listener(10);
        world.set_player_pos(10, (8.0, 100.0, 8.0));
        world.set_player_chunk_view(10, (0, 0));
        super::queue_entity_tracking(&mut world, 10);
        let packets = world.take_broadcast(10);
        assert!(packets.iter().any(|(id, body)| *id == super::CB_ADD_ENTITY && *body == entity.add_packet()));
        assert!(packets.iter().any(|(id, body)| *id == super::CB_SET_ENTITY_DATA && *body == entity.fuse_packet()));
        super::queue_entity_tracking(&mut world, 10);
        assert!(world.take_broadcast(10).iter().all(|(id, _)| *id != super::CB_ADD_ENTITY));
    }
}

/// E140: 投射物 tick 的包面：CB 2 `add_entity`（type 6 = arrow）、CB 50
/// `move_entity_pos`（VecDelta 1:4096）、CB 43 `hurt_animation`、死亡时
/// CB 37 `entity_event` + CB 73 `remove_entities`。掉落实体由 `pending_item_spawns`
/// 走既有的 CB 1 + CB 92 通道。E145: 写入世界广播队列。
fn queue_projectile_outcome(
    world: &mut crate::block_interaction::BlockWorld,
    outcome: &crate::projectile::ProjectileOutcome,
) {
    for explosion in &outcome.crystal_explosions { queue_ai_outcome(world, explosion); }
    for pearl in &outcome.spawned_pearls {
        world.broadcast_entity(CB_ADD_ENTITY, pearl.add_packet(world.player_entity_ids.get(&pearl.owner).copied()), pearl.pos, 160.0);
    }
    for (id, pos) in &outcome.pearl_moves {
        let position=Vec3::new(pos.0,pos.1,pos.2); let delta=Vec3::new(0.0,0.0,0.0);
        world.broadcast_entity(CB_TELEPORT_ENTITY,
            crate::entity_sync::encode_teleport_entity(*id,&position,&delta,0.0,0.0,0,false), *pos,160.0);
    }

    for a in &outcome.spawned {
        let (vx, vy, vz) = a.velocity();
        let horiz = (vx * vx + vz * vz).sqrt();
        let yaw = vx.atan2(vz).to_degrees() as f32;
        let pitch = vy.atan2(horiz).to_degrees() as f32;
        let mut buf = Vec::new();
        crate::entity_packets::AddEntityPacket {
            id: a.id,
            uuid: arrow_uuid(a.id),
            entity_type_id: crate::projectile::projectile_entity_type_id(a.kind),
            x: a.x,
            y: a.y,
            z: a.z,
            movement: (vx, vy, vz),
            x_rot: crate::entity_packets::pack_degrees(pitch),
            y_rot: crate::entity_packets::pack_degrees(yaw),
            y_head_rot: crate::entity_packets::pack_degrees(yaw),
            data: 0,
        }
        .encode(&mut buf);
        world.broadcast_entity(
            CB_ADD_ENTITY,
            buf,
            (a.x, a.y, a.z),
            entity_range(crate::projectile::projectile_entity_type_id(a.kind)),
        );
        crate::block_interaction::bow_trace(
            "arrow_add_queued",
            || format!("arrow_id={} x={:.3} y={:.3} z={:.3} vx={:.5} vy={:.5} vz={:.5}", a.id, a.x, a.y, a.z, vx, vy, vz),
        );
        if a.entity_flags_byte() != 0 {
            let metadata = crate::e127::encode_metadata(
                a.id,
                &[(8, crate::e127::SER_BYTE, vec![a.entity_flags_byte()])],
            );
            world.broadcast_entity(
                CB_SET_ENTITY_DATA,
                metadata,
                (a.x, a.y, a.z),
                entity_range(crate::projectile::projectile_entity_type_id(a.kind)),
            );
        }
    }
    for (id, dx, dy, dz) in &outcome.moves {
        let d = crate::movement_packets::AxisDeltas {
            x: crate::movement_packets::vec_delta_encode(*dx),
            y: crate::movement_packets::vec_delta_encode(*dy),
            z: crate::movement_packets::vec_delta_encode(*dz),
        };
        let payload = crate::movement_packets::encode_move_entity_pos(*id, false, &d);
        match world.projectiles.get(id) {
            Some(arrow) => world.broadcast_entity(
                CB_MOVE_ENTITY_POS,
                payload,
                arrow.pos(),
                entity_range(crate::projectile::projectile_entity_type_id(arrow.kind)),
            ),
            None => world.broadcast(CB_MOVE_ENTITY_POS, payload),
        }
        crate::block_interaction::bow_trace(
            "arrow_move_queued",
            || format!("arrow_id={id} dx={dx:.5} dy={dy:.5} dz={dz:.5}"),
        );
    }
    for hit in &outcome.hits {
        crate::block_interaction::bow_trace(
            "arrow_mob_hit",
            || format!("arrow_id={} victim_entity={} amount={:.2} died={} x={:.3} y={:.3} z={:.3}", hit.arrow, hit.victim, hit.amount, hit.died, hit.pos.0, hit.pos.1, hit.pos.2),
        );
        let source = crate::damage::DamageSource::of_type("arrow");
        let payload = crate::damage::encode_damage_event(
            hit.victim as i32, &source, Some(hit.pos),
        );
        world.broadcast_entity(CB_DAMAGE_EVENT, payload, hit.pos, 160.0);
        let payload = crate::damage::encode_hurt_animation(hit.victim as i32, hit.hurt_yaw);
        world.broadcast_entity(CB_HURT_ANIMATION, payload, hit.pos, 160.0);
        crate::block_interaction::bow_trace(
            "arrow_mob_damage_queued",
            || format!("arrow_id={} victim_entity={} damage_event_packet={} hurt_animation_packet={}", hit.arrow, hit.victim, CB_DAMAGE_EVENT, CB_HURT_ANIMATION),
        );
        if hit.spectral {
            // The simulation tick already applied the glow; this serializer
            // must not apply it a second time (it would refresh duration).
        }
    }
    for hit in &outcome.player_hits {
        crate::block_interaction::bow_trace(
            "arrow_player_hit",
            || format!("arrow_id={} victim_key={} victim_entity={} amount={:.2} took_full_damage={} died={} x={:.3} y={:.3} z={:.3}", hit.arrow, hit.victim_key, hit.victim_entity_id, hit.amount, hit.outcome.took_full_damage, hit.outcome.died, hit.pos.0, hit.pos.1, hit.pos.2),
        );
        if hit.outcome.took_full_damage {
            let payload = crate::damage::encode_damage_event(
                hit.victim_entity_id, &hit.source, Some(hit.pos),
            );
            world.broadcast_entity(CB_DAMAGE_EVENT, payload, hit.pos, 160.0);
            let payload = crate::damage::encode_hurt_animation(
                hit.victim_entity_id, hit.outcome.hurt_yaw,
            );
            world.broadcast_entity(CB_HURT_ANIMATION, payload, hit.pos, 160.0);
            crate::block_interaction::bow_trace(
                "arrow_player_damage_queued",
                || format!("arrow_id={} victim_entity={} damage_event_packet={} hurt_animation_packet={}", hit.arrow, hit.victim_entity_id, CB_DAMAGE_EVENT, CB_HURT_ANIMATION),
            );
            let payload = crate::game_packets_extra::encode_animate(
                hit.victim_entity_id as u32, 1,
            );
            world.broadcast_entity(CB_ANIMATE, payload, hit.pos, 160.0);
            if let Some(velocity) = hit.outcome.knockback {
                let payload = crate::damage::encode_set_entity_motion(
                    hit.victim_entity_id, velocity,
                );
                world.broadcast_entity(CB_SET_ENTITY_MOTION, payload, hit.pos, 160.0);
            }
        }
        if hit.outcome.died {
            let payload = crate::death::encode_entity_event(
                hit.victim_entity_id, crate::death::ENTITY_EVENT_DEATH,
            );
            world.broadcast_entity(CB_ENTITY_EVENT, payload, hit.pos, 160.0);
        }
        if hit.spectral {
            // Applied by `tick_projectiles`; never replay it during serialization.
        }
    }
    if !outcome.removed.is_empty() {
        for id in &outcome.removed {
            let reason = if outcome.hits.iter().any(|hit| hit.arrow == *id)
                || outcome.player_hits.iter().any(|hit| hit.arrow == *id)
            { "entity_hit" } else { "ground_pickup_or_lifetime" };
            crate::block_interaction::bow_trace(
                "arrow_remove_queued",
                || format!("arrow_id={id} reason={reason} packet={CB_REMOVE_ENTITIES}"),
            );
        }
        let mut buf = Vec::new();
        p::write_varint(&mut buf, outcome.removed.len() as u32);
        for id in &outcome.removed {
            p::write_varint(&mut buf, *id);
        }
        world.broadcast(CB_REMOVE_ENTITIES, buf);
    }
}

/// E144: minecart movement is a per-step outcome; queue its wire packets
/// immediately so the packet reflects this step's position, not a later one.
fn queue_minecart_outcome(
    world: &mut crate::block_interaction::BlockWorld,
    steps: &[(u32, Vec<crate::game_packets_extra::MinecartStep>)],
) {
    for (id, cart_steps) in steps {
        if cart_steps.is_empty() {
            continue;
        }
        let payload = crate::game_packets_extra::encode_move_minecart_along_track(*id, cart_steps);
        let origin = cart_steps.last().map(|step| step.position).unwrap_or((0.0, 0.0, 0.0));
        world.broadcast_entity(
            crate::game_packets_data::CB_MOVE_MINECART_ALONG_TRACK,
            payload,
            origin,
            entity_range(crate::minecart::minecart_entity_type_id()),
        );
    }
}

/// E66/E84: pickup output is the only per-victim inventory animation and
/// inventory-set-slot stream. The unique ticker writes it through the
/// broadcast log so only the collecting connection drains it.
fn queue_pickup_outcome_for_world(
    world: &mut crate::block_interaction::BlockWorld,
    pickup: &crate::inventory::PickupOutcome,
) {
    for (item_entity, key, amount) in &pickup.taken {
        let player_id = world.player_entity_ids.get(key).copied().unwrap_or(0);
        let mut buf = Vec::new();
        crate::protocol::write_varint(&mut buf, *item_entity);
        crate::protocol::write_varint(&mut buf, player_id);
        crate::protocol::write_varint(&mut buf, *amount);
        world.send_to(*key, CB_TAKE_ITEM_ENTITY, buf);
    }
    for (key, slot, stack) in &pickup.slots {
        let Some(menu_slot) = crate::inventory::inventory_slot_to_menu(*slot) else {
            continue;
        };
        let state_id = world.inventories.get(key).map_or(0, |inventory| inventory.state_id());
        let payload = crate::inventory::encode_set_slot(
            crate::inventory::PLAYER_CONTAINER_ID,
            state_id,
            menu_slot as i32,
            stack,
        );
        world.send_to(*key, CB_CONTAINER_SET_SLOT, payload);
    }
    if !pickup.removed.is_empty() {
        let mut buf = Vec::new();
        crate::protocol::write_varint(&mut buf, pickup.removed.len() as u32);
        for id in &pickup.removed {
            crate::protocol::write_varint(&mut buf, *id);
        }
        world.broadcast(CB_REMOVE_ENTITIES, buf);
    }
    for item in &pickup.updated {
        let payload = crate::block_interaction::encode_item_entity_stack(item.entity_id, &item.stack);
        world.broadcast_entity(
            CB_SET_ENTITY_DATA,
            payload,
            item.pos,
            entity_range(crate::block_interaction::item_entity_type_id()),
        );
    }
}

/// E74/E75: drain damage/death events produced by one simulation step. The
/// projectile path already broadcast its combat packet set, so it only needs
/// the victim's death message and drops here; every other source sends the
/// victim-directed combat packets exactly once.
fn queue_damage_events_for_world(world: &mut crate::block_interaction::BlockWorld) {
    for event in world.take_all_damage_events() {
        let victim = event.victim;
        if !event.combat_packets_broadcast && !event.outcome.took_full_damage && !event.outcome.died {
            continue;
        }
        if !event.combat_packets_broadcast && event.outcome.took_full_damage {
            let payload = crate::damage::encode_damage_event(
                event.entity_id,
                &event.source,
                event.source.position,
            );
            world.send_to(victim, CB_DAMAGE_EVENT, payload);
            let payload = crate::damage::encode_hurt_animation(event.entity_id, event.outcome.hurt_yaw);
            world.send_to(victim, CB_HURT_ANIMATION, payload);
            let payload = crate::game_packets_extra::encode_animate(event.entity_id as u32, 1);
            world.send_to(victim, crate::game_packets_data::CB_ANIMATE, payload);
            if let Some(velocity) = event.outcome.knockback {
                let payload = crate::damage::encode_set_entity_motion(event.entity_id, velocity);
                world.send_to(victim, CB_SET_ENTITY_MOTION, payload);
            }
        }
        if event.outcome.died {
            if !event.combat_packets_broadcast {
                let payload = crate::death::encode_entity_event(
                    event.entity_id,
                    crate::death::ENTITY_EVENT_DEATH,
                );
                world.send_to(victim, CB_ENTITY_EVENT, payload);
            }
            // ServerPlayer.die always sends the victim a combat-kill packet;
            // SHOW_DEATH_MESSAGES controls its text and the global chat message.
            let show_message = !matches!(
                world.game_rules.get("minecraft:show_death_messages"),
                Ok(Some(crate::game_rules_saved_data::RuleValue::Bool(false)))
            );
            let name = world.player_names.get(&victim).map(String::as_str).unwrap_or("Player");
            let attacker_name = event.source.cause_entity.and_then(|id| {
                world.player_entity_ids.iter().find_map(|(key, entity)|
                    (*entity as i32 == id).then(|| world.player_names.get(key)).flatten())
            });
            let text = if !show_message {
                String::new()
            } else if event.source.type_name == "player_attack" && attacker_name.is_some() {
                format!("{name} was slain by {}", attacker_name.unwrap())
            } else {
                crate::death::death_message(name, event.source.type_name)
            };
            let payload = crate::game_packets_extra::encode_player_combat_kill(event.entity_id as u32, &text);
            world.send_to(victim, crate::game_packets_data::CB_PLAYER_COMBAT_KILL, payload);
            if show_message {
                world.broadcast(CB_SYSTEM_CHAT, crate::death::encode_system_chat(&text));
            }
            // record_death queues the spawned items for the shared broadcast below.
            world.record_death(victim);
        }
    }
}

fn queue_debug_packets_for_world(world: &mut crate::block_interaction::BlockWorld) {
    for (subscription, packet_id, payload) in world.take_debug_packets() {
        let listeners: Vec<u64> = world.broadcast_cursors.keys().copied().collect();
        for key in listeners {
            if world.debug_subscribed(key, subscription) {
                world.send_to(key, packet_id, payload.clone());
            }
        }
    }
}

/// One shared-world simulation step -> ordered wire snapshot. Called by the
/// unique ticker while the step's world state is still current, never while a
/// socket write is pending. `send_to` entries keep victim-only pickup/combat/
/// death packets out of every other connection; `broadcast*` entries use the
/// existing chunk/entity visibility filters.
pub(crate) fn apply_world_simulation_step(
    world: &mut crate::block_interaction::BlockWorld,
    step: &crate::block_interaction::WorldSimulationStep,
) {
    for (pos, _) in &step.fluid_updates {
        let payload = crate::block_interaction::encode_block_update_state(*pos, world.state_at(*pos));
        world.broadcast_block(CB_BLOCK_UPDATE, payload, *pos);
    }
    let entity_started = std::time::Instant::now();
    queue_spawn_outcome(world, &step.spawns);
    queue_ai_outcome(world, &step.ai);
    queue_projectile_outcome(world, &step.projectiles);
    queue_minecart_outcome(world, &step.minecarts);
    world.sim_phase_timings.entity_packet_us = world
        .sim_phase_timings.entity_packet_us
        .saturating_add(entity_started.elapsed().as_micros() as u64);
    queue_block_updates(world, &step.redstone.block_updates);
    for (entity_id, dy) in &step.item_moves {
        if (dy * 4096.0).round().abs() < 1.0 {
            continue;
        }
        let deltas = crate::movement_packets::AxisDeltas { x: 0.0, y: *dy, z: 0.0 };
        let payload = crate::movement_packets::encode_move_entity_pos(*entity_id, false, &deltas);
        match world.dropped_items.get(entity_id).map(|item| item.pos) {
            Some(pos) => {
                let range = entity_range(
                    crate::entity_types::ENTITY_TYPES.id_of("item").unwrap_or(0) as u32,
                );
                world.broadcast_entity(CB_MOVE_ENTITY_POS, payload, pos, range);
            }
            None => world.broadcast(CB_MOVE_ENTITY_POS, payload),
        }
    }
    queue_pickup_outcome_for_world(world, &step.pickup);
    queue_block_updates(world, &step.gravity_updates);
    queue_block_updates(world, &step.scheduled_block_updates);
    if !step.scheduled_block_updates.is_empty() {
        world.session_counters.block_ticks_removed = world
            .session_counters
            .block_ticks_removed
            .saturating_add(step.scheduled_block_updates.len() as u32);
    }
    for (pos, state_id) in &step.random_tick_updates {
        let payload = crate::block_interaction::encode_block_update_state(*pos, *state_id);
        world.broadcast_block(CB_BLOCK_UPDATE, payload, *pos);
    }
    queue_damage_events_for_world(world);
    if let Some((game_time, total_ticks, partial_tick, rate)) = world.take_time_update() {
        world.broadcast(
            CB_SET_TIME,
            crate::worldclock::encode_set_time(game_time, Some((total_ticks, partial_tick, rate))),
        );
    }
    for (event, param) in world.take_game_events() {
        let payload = crate::worldclock::encode_game_event(event, param);
        world.broadcast(CB_GAME_EVENT, payload);
    }
    let light_started = std::time::Instant::now();
    for (cx, cz, data) in world.take_light_updates() {
        let mut payload = Vec::new();
        crate::protocol::write_varint(&mut payload, cx as u32);
        crate::protocol::write_varint(&mut payload, cz as u32);
        crate::chunk_packet::write_light_data(&mut payload, &data);
        world.broadcast_chunk(CB_LIGHT_UPDATE, payload, (cx, cz));
    }
    world.sim_phase_timings.light_us = world
        .sim_phase_timings.light_us
        .saturating_add(light_started.elapsed().as_micros() as u64);
    if world.take_player_latency_update_due() {
        let latencies: Vec<([u8; 16], u32)> = world
            .player_entity_ids
            .keys()
            .filter_map(|key| Some((*world.player_uuids.get(key)?, world.player_latency_ms(*key))))
            .collect();
        if !latencies.is_empty() {
            world.broadcast(CB_PLAYER_INFO_UPDATE, encode_player_latency_update(&latencies));
        }
    }
    for (pos, state_id) in world.take_prop_broadcast() {
        let payload = crate::block_interaction::encode_block_update_state(pos, state_id);
        world.broadcast_block(CB_BLOCK_UPDATE, payload, pos);
    }
    for (packet_id, payload) in world.take_client_packets() {
        world.broadcast(packet_id, payload);
    }
    let item_spawns = world.take_item_spawns();
    let packets: Vec<((f64, f64, f64), Vec<u8>, Vec<u8>)> = item_spawns
        .into_iter()
        .filter_map(|id| {
            world.dropped_items.get(&id).map(|item| {
                (
                    item.pos,
                    crate::block_interaction::encode_item_entity_add_with_motion(
                        id,
                        item.pos.0,
                        item.pos.1,
                        item.pos.2,
                        (item.vx, item.vy, item.vz),
                    ),
                    crate::block_interaction::encode_item_entity_stack(id, &item.stack),
                )
            })
        })
        .collect();
    for (pos, add, data) in packets {
        let range = entity_range(
            crate::entity_types::ENTITY_TYPES.id_of("item").unwrap_or(0) as u32,
        );
        world.broadcast_entity(CB_ADD_ENTITY, add, pos, range);
        world.broadcast_entity(CB_SET_ENTITY_DATA, data, pos, range);
    }
    // Furnace container data is per-menu state; `sync_furnace_data` below the
    // connection loop compares and sends it to the actual menu holder. Do not
    // broadcast the global diagnostic queue here (old code gave it to
    // whichever connection happened to run the tick).
    let _ = &step.block_entities;
    queue_debug_packets_for_world(world);
}

/// The single shared-world ticker. Local worlds and the dedicated server each
/// spawn exactly one instance; no connection handler may advance world time or
/// call a legacy `tick_*_at` driver after this task starts.
pub async fn run_world_ticker(
    state: Arc<ServerState>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let mut ticks = tokio::time::interval_at(
        tokio::time::Instant::now() + std::time::Duration::from_millis(50),
        std::time::Duration::from_millis(50),
    );
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let trace = std::env::var_os("MC_TICK_TRACE").is_some();
    let mut last_time_sync = std::time::Instant::now();
    loop {
        tokio::select! {
            biased;
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow_and_update() {
                    break;
                }
            }
            _ = ticks.tick() => {
                if state.stop_requested.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }
                let tick_started = std::time::Instant::now();
                let lock_started = std::time::Instant::now();
                let mut world = state.world.lock().unwrap_or_else(|error| error.into_inner());
                let lock_wait = lock_started.elapsed();
                let sim_started = std::time::Instant::now();
                world.refresh_dimension_player_samples();
                let batch = world.tick_simulation_at_with(tick_started, |world, step| {
                    apply_world_simulation_step(world, step);
                });
                let sim = sim_started.elapsed();
                world.reclaim_broadcast_if_idle();
                let autosave_started = std::time::Instant::now();
                match world.maybe_autosave(std::time::Instant::now()) {
                    Ok(true) => println!("[world] autosaved"),
                    Ok(false) => {}
                    Err(error) => eprintln!("[world] autosave failed: {error}"),
                }
                let autosave = autosave_started.elapsed();
                if last_time_sync.elapsed() >= std::time::Duration::from_secs(1) {
                    last_time_sync = std::time::Instant::now();
                    let payload = crate::worldclock::encode_set_time(world.clock.game_time, None);
                    world.broadcast(CB_SET_TIME, payload);
                }
                let log_entries = world.broadcast_log.len();
                let timings = world.sim_phase_timings;
                drop(world);
                // `ServerFunctionManager.tick`: the `#minecraft:tick` tag runs
                // every server tick. It is executed outside the world lock so a
                // function command can take the lock itself.
                run_function_tag(&state, crate::function::TICK_FUNCTION_TAG);
                if trace {
                    eprintln!(
                        "[world-ticker] lock_wait_us={} sim_us={} autosave_us={} steps={} dropped_backlog={} log_entries={} preflight_us={} world_us={} vitals_us={} gravity_us={} block_ticks_us={} random_ticks_us={} snapshot_us={} entity_packet_us={} light_us={}",
                        lock_wait.as_micros(),
                        sim.as_micros(),
                        autosave.as_micros(),
                        batch.steps.len(),
                        batch.dropped_backlog,
                        log_entries,
                        timings.preflight_us,
                        timings.world_us,
                        timings.vitals_us,
                        timings.gravity_us,
                        timings.block_ticks_us,
                        timings.random_ticks_us,
                        timings.snapshot_us,
                        timings.entity_packet_us,
                        timings.light_us,
                    );
                }
            }
        }
    }
}

/// Deliver the unique ticker's ordered world broadcast log to one connection.
/// The write happens outside the world lock. A failed or stalled write ends the
/// connection because its broadcast cursor has already advanced.
async fn flush_world_broadcasts(
    conn: &mut GameConnection,
    state: &Arc<ServerState>,
    player_key: u64,
) -> std::io::Result<()> {
    let started = std::time::Instant::now();
    let world_packets = {
        let mut world = state.world.lock().unwrap_or_else(|error| error.into_inner());
        world.take_broadcast_checked(player_key).map_err(|_| std::io::Error::new(
            std::io::ErrorKind::Other, "world broadcast backlog exceeded"))?
    };
    let packet_count = world_packets.len();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    for (packet_id, payload) in world_packets {
        let is_remove = packet_id == CB_REMOVE_ENTITIES;
        let ids = if is_remove {
            let mut offset = 0usize;
            let count = p::read_varint(&payload, &mut offset).min(4096);
            (0..count)
                .filter_map(|_| {
                    if offset >= payload.len() {
                        return None;
                    }
                    Some(p::read_varint(&payload, &mut offset))
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let result = tokio::time::timeout_at(
            deadline,
            conn.write_packet_plain(packet_id, &payload),
        ).await.map_err(|_| std::io::Error::new(
            std::io::ErrorKind::TimedOut, "world broadcast write timed out"))?;
        if is_remove {
            e153_trace(
                "remove_delivery",
                format!(
                    "viewer={} ids={:?} result={}",
                    player_key,
                    ids,
                    if result.is_ok() { "ok" } else { "error" }
                ),
            );
        }
        result?;
    }
    if std::env::var_os("MC_TICK_TRACE").is_some() && e153_slow_duration(started.elapsed()) {
        eprintln!("[conn-flush] player={} packets={} elapsed_us={}", player_key, packet_count, started.elapsed().as_micros());
    }
    Ok(())
}

#[cfg(test)]
mod player_projectile_packet_tests {
    use super::*;

    fn spectral_world() -> (crate::block_interaction::BlockWorld, u32) {
        let mut world = crate::block_interaction::BlockWorld::new(91);
        world.get_or_generate(0, 0);
        let shooter = 11;
        let target = 22;
        world.players.insert(shooter, (0.0, 100.0, 0.0));
        world.players.insert(target, (0.0, 100.0, 4.0));
        world.join_vitals(shooter);
        world.join_vitals(target);
        world.join_player_entity(shooter);
        let target_id = world.join_player_entity(target);
        world.set_player_tracked_chunks(22, &[(0, 0)].into_iter().collect());
        (world, target_id)
    }

    #[test]
    fn player_arrow_hit_queues_one_world_combat_packet_set_and_arrow_removal() {
        let mut world = crate::block_interaction::BlockWorld::new(91);
        world.get_or_generate(0, 0);
        world.players.insert(11, (0.0, 100.0, 0.0));
        world.players.insert(22, (0.0, 100.0, 4.0));
        world.join_vitals(11);
        world.join_vitals(22);
        world.join_player_entity(11);
        world.join_player_entity(22);
        world.register_broadcast_listener(11);
        world.register_broadcast_listener(22);
        let arrow = world.shoot_arrow(Some(11), (0.0, 101.0, 0.5), (0.0, 0.0, 5.0));
        let spawn = world.tick_projectiles();
        queue_projectile_outcome(&mut world, &spawn);
        let outcome = world.tick_projectiles();
        assert_eq!(outcome.player_hits.len(), 1);

        queue_projectile_outcome(&mut world, &outcome);
        let packet_ids: Vec<u32> = world.broadcast_log.iter().map(|entry| entry.packet_id).collect();
        for id in [CB_DAMAGE_EVENT, CB_HURT_ANIMATION, CB_ANIMATE, CB_SET_ENTITY_MOTION] {
            assert_eq!(packet_ids.iter().filter(|packet| **packet == id).count(), 1, "packet {id}");
        }
        assert!(packet_ids.contains(&CB_ADD_ENTITY));
        assert!(packet_ids.contains(&CB_REMOVE_ENTITIES));
        assert_eq!(outcome.removed, vec![arrow]);
        let pending = world.take_damage_events(22);
        assert_eq!(pending.len(), 1);
        assert!(pending[0].combat_packets_broadcast);
    }

    #[test]
    fn spectral_player_hit_uses_spectral_entity_and_publishes_glowing_once() {
        let (mut world, _target_entity) = spectral_world();
        world.players.insert(33, (12.0, 100.0, 0.0));
        world.join_vitals(33);
        world.join_player_entity(33);
        world.set_player_tracked_chunks(33, &[(0, 0)].into_iter().collect());
        let _ = world.take_broadcast(22);
        let _ = world.take_broadcast(33);
        let spectral_item = crate::items::item_registry().id_of("spectral_arrow").unwrap() as u32;
        let arrow = world.shoot_bow_projectile(
            Some(11), (0.0, 101.0, 0.5), (0.0, 0.0, 5.0), false, false,
            crate::projectile::ArrowKind::Spectral, crate::inventory::Stack::of(spectral_item, 1),
        );
        let spawn = world.tick_projectiles();
        queue_projectile_outcome(&mut world, &spawn);
        let spawn_packet = world.broadcast_log.iter().find(|entry| entry.packet_id == CB_ADD_ENTITY)
            .expect("spectral add-entity packet");
        let mut offset = 0;
        assert_eq!(p::read_varint(&spawn_packet.payload, &mut offset), arrow);
        offset += 16; // UUID
        assert_eq!(p::read_varint(&spawn_packet.payload, &mut offset),
            crate::projectile::projectile_entity_type_id(crate::projectile::ArrowKind::Spectral));

        let outcome = world.tick_projectiles();
        assert_eq!(outcome.player_hits.len(), 1);
        assert!(outcome.player_hits[0].spectral);
        assert!(outcome.removed.contains(&arrow), "accepted entity hit removes the projectile in the physics outcome");
        queue_projectile_outcome(&mut world, &outcome);
        let glowing = crate::mob_effects::MOB_EFFECTS.id_of("glowing").unwrap() as u32;
        let effect = world.player_active_effects[&22].get(glowing).expect("glowing applied");
        assert_eq!(effect.details.amplifier, 0);
        assert_eq!(effect.details.duration, 200);
        assert!(!effect.details.ambient && effect.details.particles && effect.details.icon);
        assert_eq!(effect.details.ambient as u8 | ((effect.details.particles as u8) << 1)
            | ((effect.details.icon as u8) << 2), 6);
        let target_packets = world.take_broadcast(22);
        let target_updates = target_packets.iter()
            .filter(|(id, _)| *id == CB_UPDATE_MOB_EFFECT).count();
        assert_eq!(target_updates, 1, "direct target delivery must not duplicate shared broadcast");
        let observer_packets = world.take_broadcast(33);
        let observer_updates = observer_packets.iter()
            .filter(|(id, _)| *id == CB_UPDATE_MOB_EFFECT).count();
        assert_eq!(observer_updates, 1, "tracking observer receives the same effect once");
        let removes_arrow = |payload: &[u8]| {
            let mut offset = 0;
            let count = p::read_varint(payload, &mut offset);
            count == 1 && p::read_varint(payload, &mut offset) == arrow
        };
        assert!(target_packets.iter().any(|(id, payload)|
            *id == CB_REMOVE_ENTITIES && removes_arrow(payload)),
            "target receives removal for the same projectile");
        assert!(observer_packets.iter().any(|(id, payload)|
            *id == CB_REMOVE_ENTITIES && removes_arrow(payload)),
            "tracking observer receives removal for the same projectile");
    }

    #[test]
    fn spectral_mob_hit_applies_glowing_and_queues_one_update() {
        let mut world = crate::block_interaction::BlockWorld::new(92);
        world.get_or_generate(0, 0);
        let mob_id = world.take_entity_id();
        let type_id = crate::entity_types::ENTITY_TYPES.id_of("zombie").unwrap();
        let category = crate::entity_types::ENTITY_TYPES.by_id(type_id).unwrap().category;
        world.mobs.insert(mob_id, crate::mob_spawn::Mob {
            id: mob_id, entity_type: type_id as u32, category,
            x: 2.0, y: 100.0, z: 0.0, age: 0,
        });
        world.register_broadcast_listener(1);
        let spectral_item = crate::items::item_registry().id_of("spectral_arrow").unwrap() as u32;
        let arrow = world.shoot_bow_projectile(
            None, (0.0, 101.0, 0.0), (3.0, 0.0, 0.0), false, false,
            crate::projectile::ArrowKind::Spectral, crate::inventory::Stack::of(spectral_item, 1),
        );
        let spawn = world.tick_projectiles();
        queue_projectile_outcome(&mut world, &spawn);
        let outcome = world.tick_projectiles();
        assert_eq!(outcome.hits.len(), 1);
        assert!(outcome.hits[0].spectral && !outcome.hits[0].died);
        queue_projectile_outcome(&mut world, &outcome);
        let glowing = crate::mob_effects::MOB_EFFECTS.id_of("glowing").unwrap() as u32;
        assert_eq!(world.mob_active_effects[&mob_id].get(glowing).unwrap().details.duration, 200);
        assert!(outcome.removed.contains(&arrow));
        assert_eq!(world.broadcast_log.iter().filter(|entry|
            entry.packet_id == CB_UPDATE_MOB_EFFECT
                && entry.payload == crate::game_packets_extra::encode_update_mob_effect(mob_id, glowing, 0, 200, 6)
        ).count(), 1);
    }

    #[test]
    fn lethal_spectral_mob_hit_keeps_glowing_through_shared_death_window() {
        let mut world = crate::block_interaction::BlockWorld::new(93);
        world.get_or_generate(0, 0);
        let mob_id = world.take_entity_id();
        let type_id = crate::entity_types::ENTITY_TYPES.id_of("zombie").unwrap();
        let category = crate::entity_types::ENTITY_TYPES.by_id(type_id).unwrap().category;
        world.mobs.insert(mob_id, crate::mob_spawn::Mob {
            id: mob_id, entity_type: type_id as u32, category,
            x: 2.0, y: 100.0, z: 0.0, age: 0,
        });
        world.register_broadcast_listener(1);
        let mut vitals = crate::vitals::Vitals::default();
        vitals.health = 0.25;
        world.mob_vitals.insert(mob_id, vitals);
        let spectral_item = crate::items::item_registry().id_of("spectral_arrow").unwrap() as u32;
        let arrow = world.shoot_bow_projectile(
            None, (0.0, 101.0, 0.0), (3.0, 0.0, 0.0), false, false,
            crate::projectile::ArrowKind::Spectral, crate::inventory::Stack::of(spectral_item, 1),
        );
        let spawn = world.tick_projectiles();
        queue_projectile_outcome(&mut world, &spawn);
        let outcome = world.tick_projectiles();
        assert_eq!(outcome.hits.len(), 1);
        assert!(outcome.hits[0].spectral && outcome.hits[0].died);
        queue_projectile_outcome(&mut world, &outcome);

        let glowing = crate::mob_effects::MOB_EFFECTS.id_of("glowing").unwrap() as u32;
        assert!(world.is_mob_dying(mob_id));
        assert!(world.mobs.contains_key(&mob_id));
        assert_eq!(world.mob_active_effects[&mob_id].get(glowing).unwrap().details.duration, 200);
        assert_eq!(world.broadcast_log.iter().filter(|entry|
            entry.packet_id == CB_ENTITY_EVENT
                && entry.payload == crate::death::encode_entity_event(mob_id as i32, crate::death::ENTITY_EVENT_DEATH)
        ).count(), 1, "central lethal-hit path emits one death event");
        assert_eq!(world.broadcast_log.iter().filter(|entry|
            entry.packet_id == CB_UPDATE_MOB_EFFECT
                && entry.payload == crate::game_packets_extra::encode_update_mob_effect(mob_id, glowing, 0, 200, 6)
        ).count(), 1, "accepted lethal hit still applies the spectral effect");
        let removes_same_arrow = |payload: &[u8]| {
            let mut offset = 0;
            p::read_varint(payload, &mut offset) == 1
                && p::read_varint(payload, &mut offset) == arrow
        };
        let removals: Vec<_> = world.broadcast_log.iter()
            .filter(|entry| entry.packet_id == CB_REMOVE_ENTITIES).collect();
        assert_eq!(removals.len(), 1, "impact emits exactly one removal packet");
        assert!(removes_same_arrow(&removals[0].payload), "the removal names this arrow ID");
    }
}

/// E140: 投射物的确定性 uuid（与 `mob_uuid` 同一思路，marker 0x5B）。
fn arrow_uuid(id: u32) -> [u8; 16] {
    let mut uuid = [0u8; 16];
    uuid[0..4].copy_from_slice(&id.to_be_bytes());
    uuid[4] = 0x5B;
    uuid[15] = 0x01;
    uuid
}

/// E66: flush a changed inventory as one `container_set_content` (CB 19).
/// The client mirrors container 0 in `InventoryMenu` order, so the whole menu is
/// re-sent whenever any slot changed (`PlayerInventory::dirty`).
/// E73: push `set_health` / `set_experience` / `player_abilities` whenever the
/// player's vitals differ from what this connection last saw.
///
/// 与 E66/E72 同一套「变化才发」约定：新建号等于客户端内置默认值时**一个包都
/// 不发**，所以既有探针的 join 字节序列保持不变；`hurt` / `xp` / `gamemode`
/// 命令或后续伤害管线改了状态才会补包。原版是无条件发送，两条路径在客户端上
/// 等价（默认值覆盖默认值）——偏差已在 `vitals.rs` 头部声明。
async fn sync_vitals(
    conn: &mut GameConnection,
    state: &Arc<ServerState>,
    player_key: u64,
    last_sent: &mut Option<crate::vitals::Vitals>,
) {
    let current = {
        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
        world.player_vitals(player_key)
    };
    let Some(current) = current else { return };
    if last_sent.as_ref() == Some(&current) {
        return;
    }
    let previous = last_sent.unwrap_or_default();
    for (id, payload) in crate::vitals::changed_packets(&previous, &current) {
        let _ = conn.write_packet_plain(id, &payload).await;
    }
    *last_sent = Some(current);
}

struct PlayerActionDispatch {
    sprinting: bool,
    packet: crate::block_interaction::PlayerAction,
    mode: crate::vitals::GameMode,
    before: Option<u32>,
    after: Option<u32>,
    effects: Vec<crate::block_interaction::Effect>,
}

fn is_block_destroy_action(action: crate::block_interaction::Action) -> bool {
    use crate::block_interaction::Action::*;
    matches!(action, StartDestroyBlock | ChangeDestroyDirection | AbortDestroyBlock | StopDestroyBlock)
}

// None means the legacy Overworld handler is applicable. Some(None) means the
// other level has no loaded state; it must never fall back to the Overworld.
fn dimension_block_correction(
    worlds: &crate::world_set::WorldSet, player_key: u64, pos: crate::block_interaction::Pos,
) -> Option<Option<u32>> {
    use crate::storage::DimensionKey;
    match worlds.player_dimension(player_key) {
        DimensionKey::Overworld => None,
        DimensionKey::TheNether => Some(worlds.nether_state(pos)),
        DimensionKey::TheEnd => Some(worlds.end_state(pos)),
    }
}

/// Creative destruction in a non-Overworld level. Block entities and level
/// side effects remain the responsibility of the dimension runtime; its setter
/// rejects unsupported block-entity replacement rather than erasing NBT.
fn try_dimension_creative_destroy(
    worlds: &mut crate::world_set::WorldSet, interaction: &crate::block_interaction::PlayerInteraction,
    player_key: u64, packet: &crate::block_interaction::PlayerAction,
) {
    use crate::storage::DimensionKey;
    use crate::block_interaction::Action;
    let dimension = worlds.player_dimension(player_key);
    if dimension == DimensionKey::Overworld || packet.action != Action::StartDestroyBlock
        || worlds.player_vitals(player_key).map(|v| v.game_mode) != Some(crate::vitals::GameMode::Creative)
        || !interaction.within_interaction_reach(worlds.legacy_overworld(), packet.pos)
    { return; }
    let Some(before) = dimension_block_correction(worlds, player_key, packet.pos).flatten() else { return; };
    let air = crate::block_states::state_of(crate::worldgen::AIR);
    if before == air { return; }
    let replacement = if crate::state_props::state_values(before).is_some_and(|(_, properties)|
        properties.iter().any(|(name, value)| *name == "waterlogged" && *value == "true")) {
        crate::worldgen::block_id("water").map(crate::block_states::state_of).unwrap_or(air)
    } else { air };
    let center = (packet.pos.0 >> 4, packet.pos.2 >> 4);
    let old_light = snapshot_dimension_light(worlds, dimension, [center]);
    let result = match dimension {
        DimensionKey::TheNether => worlds.set_nether_state(packet.pos, replacement),
        DimensionKey::TheEnd => worlds.set_end_state(packet.pos, replacement),
        DimensionKey::Overworld => unreachable!(),
    };
    // A relight error may occur after the setter changed the chunk; announce
    // the actual state in either case, while retaining the error for operators.
    if let Err(error) = result { eprintln!("dimension block destruction failed: {error}"); }
    if let Some(after) = dimension_block_correction(worlds, player_key, packet.pos).flatten() {
        if after != before {
            worlds.broadcast_block_in_dimension(crate::block_interaction::CB_BLOCK_UPDATE,
                crate::block_interaction::encode_block_update_state(packet.pos, after), packet.pos, dimension);
            let event = crate::game_packets_extra::encode_level_event(2001, packet.pos, before as i32, false);
            worlds.broadcast_entity_except_in_dimension(crate::game_packets_data::CB_LEVEL_EVENT, event,
                (packet.pos.0 as f64, packet.pos.1 as f64, packet.pos.2 as f64), 64.0, Some(player_key), dimension);
            broadcast_dimension_light_changes(worlds, dimension, old_light);
        }
    }
}

// These full cubes have no block entity, falling behavior or interaction.
// Rotated pillars use the face-derived axis; other block families stay on the correction path
// until their dimension-owned placement and lifecycle logic is implemented.
fn supported_dimension_cube(name: &str) -> bool {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    matches!(name, "stone" | "cobblestone" | "cobbled_deepslate" | "dirt" | "coarse_dirt" |
        "netherrack" | "end_stone" | "obsidian" | "crying_obsidian" | "bedrock" | "bricks" |
        "stone_bricks" | "nether_bricks" | "red_nether_bricks" | "end_stone_bricks" |
        "glass" | "tinted_glass" | "moss_block" | "mud_bricks" | "packed_mud")
        || name.ends_with("_planks") || name.ends_with("_concrete") || name.ends_with("_wool")
        || (name.ends_with("_terracotta") && !name.ends_with("_glazed_terracotta")) || name.ends_with("_stained_glass")
        || crate::block_interaction::rotated_pillar_placement(name)
}

fn try_dimension_block_placement(
    worlds: &mut crate::world_set::WorldSet, player_key: u64, hit: crate::block_interaction::BlockHit,
) -> bool {
    use crate::storage::DimensionKey;
    let dimension = worlds.player_dimension(player_key);
    if dimension == DimensionKey::Overworld { return false; }
    let mode = worlds.player_vitals(player_key).map(|v| v.game_mode);
    if !matches!(mode, Some(crate::vitals::GameMode::Survival | crate::vitals::GameMode::Creative)) { return false; }
    let Some(inv) = worlds.inventories.get(&player_key) else { return false; };
    let slot = match hit.hand { 0 => inv.selected(), 1 => crate::inventory::SLOT_OFFHAND, _ => return false };
    let stack = inv.slot(slot);
    if stack.count == 0 { return false; }
    let Some(item) = stack.item.and_then(|id| crate::items::item_registry().by_id(id as usize)) else { return false; };
    let Some(block_name) = item.block_name else { return false; };
    let is_slab = block_name.ends_with("_slab");
    if !is_slab && !supported_dimension_cube(block_name) { return false; }
    let Some(block_id) = crate::worldgen::block_id(block_name) else { return false; };
    let clicked = match dimension { DimensionKey::TheNether => worlds.nether_block(hit.pos),
        DimensionKey::TheEnd => worlds.end_block(hit.pos), DimensionKey::Overworld => None };
    let Some(clicked) = clicked else { return false; };
    // Do not override the use behavior of unsupported interactive blocks.
    let clicked_name = crate::worldgen::block_name(clicked);
    if clicked != crate::worldgen::AIR && !crate::worldgen::is_fluid(clicked)
        && !supported_dimension_cube(&clicked_name) && !clicked_name.ends_with("_slab") { return false; }
    let clicked_state = dimension_block_correction(worlds, player_key, hit.pos).flatten();
    let merge_clicked = if is_slab && clicked == block_id {
        match clicked_state.and_then(|state| crate::state_props::state_value(state, "type")) {
            Some("bottom") => hit.direction == 1 || (hit.direction >= 2 && hit.click.1 > 0.5),
            Some("top") => hit.direction == 0 || (hit.direction >= 2 && hit.click.1 <= 0.5),
            _ => false,
        }
    } else { false };
    let target = if merge_clicked || clicked == crate::worldgen::AIR || crate::worldgen::is_fluid(clicked) { hit.pos } else {
        let (dx,dy,dz) = match hit.direction { 0 => (0,-1,0), 1 => (0,1,0), 2 => (0,0,-1),
            3 => (0,0,1), 4 => (-1,0,0), 5 => (1,0,0), _ => return false };
        let (Some(x), Some(y), Some(z)) = (hit.pos.0.checked_add(dx), hit.pos.1.checked_add(dy), hit.pos.2.checked_add(dz)) else { return false; };
        (x,y,z)
    };
    let existing = match dimension { DimensionKey::TheNether => worlds.nether_block(target),
        DimensionKey::TheEnd => worlds.end_block(target), DimensionKey::Overworld => None };
    let Some(existing) = existing else { return false; };
    let before = dimension_block_correction(worlds, player_key, target).flatten();
    let same_slab = is_slab && existing == block_id && before
        .and_then(|state| crate::state_props::state_value(state, "type"))
        .is_some_and(|kind| kind == "top" || kind == "bottom") && (target != hit.pos || merge_clicked);
    if !same_slab && existing != crate::worldgen::AIR && !crate::worldgen::is_fluid(existing) { return false; }
    let (state, min_y, max_y) = if is_slab {
        let kind = if same_slab { "double" } else if hit.direction == 0 || (hit.direction != 1 && hit.click.1 > 0.5) { "top" } else { "bottom" };
        let wet = !same_slab && existing == crate::worldgen::WATER;
        let Some(state) = crate::state_props::state_id(block_id, &[("type", kind), ("waterlogged", if wet { "true" } else { "false" })]) else { return false; };
        let (low, high) = match kind { "top" => (0.5, 1.0), "bottom" => (0.0, 0.5), _ => (0.0, 1.0) };
        (state, low, high)
    } else {
        let props = crate::block_interaction::placement_props(block_name, hit.direction);
        let state = if props.is_empty() { crate::block_states::state_of(block_id) }
            else { let Some(state) = crate::state_props::state_id(block_id, &props) else { return false; }; state };
        (state, 0.0, 1.0)
    };
    // Check the resulting collision shape against players in this dimension.
    if worlds.players.iter().any(|(key, &(x,y,z))| worlds.player_dimension(*key) == dimension
        && worlds.player_vitals(*key).is_none_or(|v| v.game_mode != crate::vitals::GameMode::Spectator)
        && x + 0.3 > target.0 as f64 && x - 0.3 < target.0 as f64 + 1.0
        && y + 1.8 > target.1 as f64 + min_y && y < target.1 as f64 + max_y
        && z + 0.3 > target.2 as f64 && z - 0.3 < target.2 as f64 + 1.0) { return false; }
    let lights = snapshot_dimension_light(worlds, dimension, [(target.0 >> 4, target.2 >> 4)]);
    let result = worlds.set_dimension_states_batch(dimension, &[(target, state)]);
    let after = dimension_block_correction(worlds, player_key, target).flatten();
    if let Err(error) = result { eprintln!("dimension placement failed: {error}"); }
    if after == before || after != Some(state) { return false; }
    if mode == Some(crate::vitals::GameMode::Survival) {
        if let Some(inv) = worlds.inventories.get_mut(&player_key) {
            inv.set_slot(slot, stack.with_count(stack.count - 1));
            inv.bump_state();
        }
        queue_player_hands_equipment_update(worlds.legacy_overworld_mut(), player_key);
    }
    worlds.broadcast_block_in_dimension(crate::block_interaction::CB_BLOCK_UPDATE,
        crate::block_interaction::encode_block_update_state(target, state), target, dimension);
    if let Some((sound, volume, pitch)) = crate::sound_particle::block_place_sound(block_name) {
        if let Some(wire_id) = crate::sound_particle::sound_holder_wire_id(sound) {
            let volume = (volume + 1.0) / 2.0;
            let pitch = pitch * 0.8;
            let origin = (target.0 as f64 + 0.5, target.1 as f64 + 0.5, target.2 as f64 + 0.5);
            let seed = worlds.next_sound_seed();
            let payload = crate::game_packets_extra::encode_sound(wire_id, 4, origin, volume, pitch, seed);
            let range = if volume > 1.0 { 16.0 * volume as f64 } else { 16.0 };
            worlds.broadcast_entity_except_in_dimension(crate::game_packets_data::CB_SOUND, payload,
                origin, range, Some(player_key), dimension);
        }
    }
    broadcast_dimension_light_changes(worlds, dimension, lights);
    true
}

fn admit_use_item_on(
    world: &crate::block_interaction::BlockWorld,
    interaction: &mut crate::block_interaction::PlayerInteraction,
    hit: crate::block_interaction::BlockHit,
    client_loaded: bool,
) -> bool {
    if !client_loaded { return false; }
    // Native acknowledges before checking reach and the click location.
    interaction.acknowledge_sequence(hit.sequence);
    hit.hand <= 1 && hit.direction <= 5
        && interaction.within_interaction_reach(world, hit.pos)
        && [hit.click.0, hit.click.1, hit.click.2].into_iter().all(|coordinate| {
            coordinate.is_finite() && ((coordinate as f64) - 0.5).abs() < 1.0000001
        })
}

fn dispatch_player_action_payload(
    world: &mut crate::block_interaction::BlockWorld,
    interaction: &mut crate::block_interaction::PlayerInteraction,
    player_key: u64,
    client_loaded: bool,
    payload: &[u8],
) -> Option<PlayerActionDispatch> {
    if !client_loaded {
        if crate::block_interaction::decode_player_action(payload)
            .is_some_and(|packet| packet.action == crate::block_interaction::Action::ReleaseUseItem)
        {
            crate::block_interaction::bow_trace(
                "release_packet_rejected",
                || format!("player_key={player_key} reason=client_not_loaded"),
            );
        }
        return None;
    }
    let packet = crate::block_interaction::decode_player_action(payload)?;
    if packet.action == crate::block_interaction::Action::ReleaseUseItem {
        crate::block_interaction::bow_trace(
            "release_packet_received",
            || format!("player_key={player_key} sequence={} client_loaded={client_loaded}", packet.sequence),
        );
    }
    let mode = world.player_vitals(player_key).unwrap_or_default().game_mode;
    if packet.action == crate::block_interaction::Action::Stab {
        perform_stab(world, player_key);
    }
    interaction.creative = mode == crate::vitals::GameMode::Creative;
    let swap_hands = packet.action == crate::block_interaction::Action::SwapItemWithOffhand
        && mode != crate::vitals::GameMode::Spectator;
    let equipment_may_change = swap_hands
        || packet.action == crate::block_interaction::Action::ReleaseUseItem;
    let block_action = matches!(
        packet.action,
        crate::block_interaction::Action::StartDestroyBlock
            | crate::block_interaction::Action::ChangeDestroyDirection
            | crate::block_interaction::Action::AbortDestroyBlock
            | crate::block_interaction::Action::StopDestroyBlock
    );
    let before = block_action.then(|| world.block(packet.pos)).flatten();
    let hands_before = equipment_may_change.then(|| {
        world.inventories.get(&player_key).map(|inventory| (
            inventory.slot(inventory.selected()),
            inventory.slot(crate::inventory::SLOT_OFFHAND),
        ))
    }).flatten();
    let effects = interaction.handle_player_action(world, packet.clone());
    let hands_changed = hands_before.is_some_and(|before| {
        world.inventories.get(&player_key).is_some_and(|inventory| {
            (inventory.slot(inventory.selected()), inventory.slot(crate::inventory::SLOT_OFFHAND)) != before
        })
    });
    if hands_changed {
        queue_player_hands_equipment_update(world, player_key);
    }
    let after = block_action.then(|| world.block(packet.pos)).flatten();
    Some(PlayerActionDispatch { sprinting: world.player_is_sprinting(player_key), packet, mode, before, after, effects })
}

fn decode_use_item_payload(payload: &[u8]) -> Option<(u32, u32, f32, f32)> {
    let mut off = 0usize;
    let hand = read_checked_varint(payload, &mut off)?;
    let sequence = read_checked_varint(payload, &mut off)?;
    let end = off.checked_add(8)?;
    if hand > 1 || sequence > i32::MAX as u32 || end != payload.len() { return None; }
    let yaw = f32::from_be_bytes(payload[off..off + 4].try_into().ok()?);
    let pitch = f32::from_be_bytes(payload[off + 4..end].try_into().ok()?);
    if !yaw.is_finite() || !pitch.is_finite() { return None; }
    Some((hand, sequence, yaw, pitch))
}

/// Checked protocol VarInt decoder for untrusted packets. Unlike the legacy
/// protocol helper this never indexes past the payload or shifts past u32.
fn read_checked_varint(payload: &[u8], offset: &mut usize) -> Option<u32> {
    let mut value = 0u32;
    for shift in (0..35).step_by(7) {
        let byte = *payload.get(*offset)?;
        *offset += 1;
        if shift == 28 && byte & 0xf0 != 0 { return None; }
        value |= ((byte & 0x7f) as u32) << shift;
        if byte & 0x80 == 0 { return Some(value); }
    }
    None
}

fn dispatch_use_item_payload(
    world: &mut crate::block_interaction::BlockWorld,
    interaction: &mut crate::block_interaction::PlayerInteraction,
    player_key: u64,
    payload: &[u8],
) -> bool {
    let Some((hand, sequence, yaw, pitch)) = decode_use_item_payload(payload) else {
        crate::block_interaction::bow_trace(
            "use_packet_rejected",
            || format!("player_key={player_key} reason=malformed_payload bytes={}", payload.len()),
        );
        return false;
    };
    world.set_player_rot(player_key, yaw, pitch);
    interaction.acknowledge_sequence(sequence);
    interaction.creative = world.player_has_infinite_materials(player_key);
    crate::block_interaction::bow_trace(
        "use_packet_received",
        || format!("player_key={player_key} hand={hand} sequence={sequence} yaw={yaw:.2} pitch={pitch:.2}"),
    );
    let accepted = world.start_using_item(player_key, hand);
    if crate::block_interaction::bow_trace_enabled() {
        let active = world.use_item_remaining_ticks(player_key).is_some();
        let held = world.inventories.get(&player_key).map(|inventory| {
            let slot = if hand == 0 { inventory.selected() } else { crate::inventory::SLOT_OFFHAND };
            inventory.slot(slot)
        }).unwrap_or_default();
        let is_bow = held.item == crate::items::item_registry().id_of("bow").map(|id| id as u32);
        let cooldown = world.item_on_cooldown(player_key, &held);
        let arrow_id = crate::items::item_registry().id_of("arrow").map(|id| id as u32);
        let ammo_available = world.inventories.get(&player_key).is_some_and(|inventory| {
            arrow_id.is_some_and(|arrow| (0..crate::inventory::SLOT_COUNT)
                .any(|slot| inventory.slot(slot).item == Some(arrow)))
        });
        let reason = if accepted { "accepted" }
            else if active { "already_using_or_active_state_retained" }
            else if !is_bow { "not_bow_or_unusable_item" }
            else if cooldown { "cooldown" }
            else if !ammo_available && !interaction.creative { "no_ammo" }
            else { "other_rejection" };
        crate::block_interaction::bow_trace(
            "use_start_result",
            || format!("player_key={player_key} hand={hand} sequence={sequence} accepted={accepted} reason={reason} active_remaining={:?} ammo_available={ammo_available} creative={}",
                world.use_item_remaining_ticks(player_key), interaction.creative),
        );
    }
    accepted
}

/// Native ServerEntity equipment changes go to currently tracking viewers.
/// Both hand entries are explicit so an empty hand clears stale client state;
/// the acting player's inventory is corrected by the normal SB action sync.
fn queue_player_hands_equipment_update(
    world: &mut crate::block_interaction::BlockWorld,
    subject_key: u64,
) {
    let Some(entity_id) = world.player_entity_ids.get(&subject_key).copied() else { return };
    let Some(inventory) = world.inventories.get(&subject_key) else { return };
    let mut payload = Vec::new();
    p::write_varint(&mut payload, entity_id);
    payload.push(0x80); // MAINHAND; OFFHAND follows.
    crate::inventory::write_stack(&mut payload, &inventory.held());
    payload.push(5); // OFFHAND.
    crate::inventory::write_stack(&mut payload, &inventory.slot(crate::inventory::SLOT_OFFHAND));
    let viewers: Vec<u64> = world.player_entity_ids.keys().copied()
        .filter(|&viewer| viewer != subject_key && world.is_entity_seen_by(entity_id, viewer))
        .collect();
    for viewer in viewers {
        world.send_to(viewer, CB_SET_EQUIPMENT, payload.clone());
    }
}

#[cfg(test)]
mod player_action_drop_dispatch_tests {
    use super::*;

    #[test]
    fn dimension_slab_placement_merges_and_preserves_water_state() {
        use crate::storage::DimensionKey::{TheEnd,TheNether};
        use crate::world_set::{EndChunkRequest,NetherChunkRequest,WorldSet};
        let root = std::env::temp_dir().join(format!("minecraft_dimension_slab_{}_{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut worlds = WorldSet::from_legacy_overworld(crate::block_interaction::BlockWorld::with_storage(42, &root));
        let EndChunkRequest::Generate(job) = worlds.request_end_chunk(0,0).unwrap() else { panic!("fresh End"); };
        worlds.publish_end_chunk_if_missing(job.generate()).unwrap();
        let NetherChunkRequest::Generate(job) = worlds.request_nether_chunk(0,0).unwrap() else { panic!("fresh Nether"); };
        worlds.publish_nether_chunk_if_missing(job.generate()).unwrap();
        let slab = crate::worldgen::block_id("oak_slab").unwrap();
        let slab_item = crate::items::item_registry().id_of("oak_slab").unwrap() as u32;
        let base = (8,100,8); let target = (9,100,8);
        for (key,dimension) in [(1,TheEnd),(2,TheNether)] {
            worlds.test_set_player_dimension(key,dimension); worlds.set_player_pos(key,(7.5,100.0,6.5));
            worlds.join_vitals(key); worlds.join_inventory(key).set_slot(0,crate::inventory::Stack::of(slab_item,8));
            match dimension { TheEnd => { worlds.set_end_block(base,crate::worldgen::STONE).unwrap(); worlds.set_end_block(target,crate::worldgen::AIR).unwrap(); },
                TheNether => { worlds.set_nether_block(base,crate::worldgen::STONE).unwrap(); worlds.set_nether_block(target,crate::worldgen::AIR).unwrap(); }, _=>unreachable!() }
            let hit = crate::block_interaction::BlockHit { hand:0,pos:base,direction:5,click:(1.0,0.25,0.5),inside:false,world_border_hit:false,sequence:1 };
            assert!(try_dimension_block_placement(&mut worlds,key,hit));
            assert_eq!(dimension_block_correction(&worlds,key,target).flatten(), crate::state_props::state_id(slab,&[("type","bottom"),("waterlogged","false")]));
            let merge = crate::block_interaction::BlockHit { pos:target,direction:1,click:(0.5,0.5,0.5),..hit };
            assert!(try_dimension_block_placement(&mut worlds,key,merge));
            assert_eq!(dimension_block_correction(&worlds,key,target).flatten(), crate::state_props::state_id(slab,&[("type","double"),("waterlogged","false")]));
            assert_eq!(worlds.inventories[&key].slot(0).count,6);
        }
        worlds.set_end_block(target,crate::worldgen::WATER).unwrap();
        let wet_hit = crate::block_interaction::BlockHit { hand:0,pos:target,direction:0,click:(0.5,1.0,0.5),inside:false,world_border_hit:false,sequence:3 };
        assert!(try_dimension_block_placement(&mut worlds,1,wet_hit));
        let wet_state = crate::state_props::state_id(slab,&[("type","top"),("waterlogged","true")]).unwrap();
        let double_state = crate::state_props::state_id(slab,&[("type","double"),("waterlogged","false")]).unwrap();
        assert_eq!(worlds.end_state(target), Some(wet_state));
        worlds.save_world().unwrap();
        drop(worlds);
        let mut cold = WorldSet::from_legacy_overworld(crate::block_interaction::BlockWorld::with_storage(42, &root));
        assert!(matches!(cold.request_end_chunk(0,0).unwrap(), EndChunkRequest::Ready));
        assert!(matches!(cold.request_nether_chunk(0,0).unwrap(), NetherChunkRequest::Ready));
        assert_eq!(cold.end_state(target), Some(wet_state));
        assert_eq!(cold.nether_state(target), Some(double_state));
        drop(cold); let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn dimension_plain_placement_consumes_correct_hand_and_isolates_watchers() {
        use crate::storage::DimensionKey::{Overworld, TheEnd, TheNether};
        use crate::world_set::{EndChunkRequest, NetherChunkRequest, WorldSet};
        let root = std::env::temp_dir().join(format!("minecraft_dimension_placement_{}_{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut worlds = WorldSet::from_legacy_overworld(crate::block_interaction::BlockWorld::with_storage(42, &root));
        let EndChunkRequest::Generate(job) = worlds.request_end_chunk(0,0).unwrap() else { panic!("fresh End"); };
        worlds.publish_end_chunk_if_missing(job.generate()).unwrap();
        let NetherChunkRequest::Generate(job) = worlds.request_nether_chunk(0,0).unwrap() else { panic!("fresh Nether"); };
        worlds.publish_nether_chunk_if_missing(job.generate()).unwrap();
        let clicked = (8, 100, 8); let target = (9, 100, 8);
        for dimension in [TheEnd, TheNether] {
            match dimension {
                TheEnd => { worlds.set_end_block(clicked, crate::worldgen::STONE).unwrap(); worlds.set_end_block(target, crate::worldgen::AIR).unwrap(); }
                TheNether => { worlds.set_nether_block(clicked, crate::worldgen::STONE).unwrap(); worlds.set_nether_block(target, crate::worldgen::AIR).unwrap(); }
                _ => unreachable!(),
            }
        }
        for (key, dimension) in [(1,TheEnd),(2,TheEnd),(3,Overworld),(4,TheNether)] {
            worlds.register_broadcast_listener(key); worlds.test_set_player_dimension(key, dimension);
            worlds.set_player_pos(key,(8.5,100.0,6.5)); worlds.set_player_tracked_chunks(key,&[(0,0)].into_iter().collect());
        }
        worlds.join_vitals(1); worlds.join_vitals(4);
        let dirt = crate::items::item_registry().id_of("dirt").unwrap() as u32;
        worlds.join_inventory(1).set_slot(crate::inventory::SLOT_OFFHAND, crate::inventory::Stack::of(dirt,2));
        let mut interaction = crate::block_interaction::PlayerInteraction::new(); interaction.player_key = Some(1);
        let hit = crate::block_interaction::BlockHit { hand: 1, pos: clicked, direction: 5, click: (1.0,0.5,0.5), inside: false, world_border_hit: false, sequence: 1 };
        assert!(!admit_use_item_on(&worlds, &mut interaction, hit, false));
        assert!(!admit_use_item_on(&worlds, &mut interaction, crate::block_interaction::BlockHit { pos: (100, 100, 100), ..hit }, true));
        assert!(admit_use_item_on(&worlds, &mut interaction, hit, true));
        worlds.set_player_pos(2, (9.5, 100.0, 8.5));
        assert!(!try_dimension_block_placement(&mut worlds,1,hit), "player collision rejects placement");
        assert_eq!(worlds.inventories[&1].slot(crate::inventory::SLOT_OFFHAND).count,2);
        worlds.set_player_pos(2, (8.5, 100.0, 6.5));
        assert!(try_dimension_block_placement(&mut worlds,1,hit));
        assert_eq!(worlds.end_block(target),Some(crate::worldgen::DIRT));
        assert_eq!(worlds.nether_block(target),Some(crate::worldgen::AIR));
        assert_eq!(worlds.inventories[&1].slot(crate::inventory::SLOT_OFFHAND).count,1);
        let update = crate::block_interaction::encode_block_update_state(target,crate::block_states::state_of(crate::worldgen::DIRT));
        for key in [1,2] { assert!(worlds.take_broadcast(key).contains(&(crate::block_interaction::CB_BLOCK_UPDATE,update.clone()))); }
        for key in [3,4] { assert!(!worlds.take_broadcast(key).iter().any(|(id,_)| *id == crate::block_interaction::CB_BLOCK_UPDATE)); }
        worlds.set_player_game_mode(4,crate::vitals::GameMode::Creative);
        worlds.join_inventory(4).set_slot(0,crate::inventory::Stack::of(dirt,2));
        let main_hit = crate::block_interaction::BlockHit { hand: 0, ..hit };
        assert!(try_dimension_block_placement(&mut worlds,4,main_hit));
        assert_eq!(worlds.nether_block(target),Some(crate::worldgen::DIRT));
        assert_eq!(worlds.inventories[&4].slot(0).count,2);
        assert!(!try_dimension_block_placement(&mut worlds,4,main_hit), "occupied target");
        assert!(!supported_dimension_cube("red_glazed_terracotta"));
        assert!(!supported_dimension_cube("chest"));
        let log = crate::worldgen::block_id("oak_log").unwrap();
        let log_item = crate::items::item_registry().id_of("oak_log").unwrap() as u32;
        worlds.set_end_block((8,100,7),crate::worldgen::AIR).unwrap();
        worlds.inventories.get_mut(&1).unwrap().set_slot(crate::inventory::SLOT_OFFHAND,crate::inventory::Stack::of(log_item,2));
        let log_hit = crate::block_interaction::BlockHit { direction: 2, ..hit };
        assert!(try_dimension_block_placement(&mut worlds,1,log_hit));
        assert_eq!(worlds.end_state((8,100,7)),crate::state_props::state_id(log,&[("axis","z")]));
        let packets = worlds.take_broadcast(2);
        assert!(packets.iter().any(|(id,_)| *id == crate::game_packets_data::CB_SOUND), "nearby same-dimension player hears placement");
        assert!(!worlds.take_broadcast(3).iter().any(|(id,_)| *id == crate::game_packets_data::CB_SOUND));
        drop(worlds); let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn creative_destroy_updates_only_the_players_dimension_and_watchers() {
        use crate::storage::DimensionKey::{Overworld, TheEnd, TheNether};
        use crate::world_set::{EndChunkRequest, WorldSet};
        use crate::block_interaction::{Action, PlayerAction, PlayerInteraction};
        let root = std::env::temp_dir().join(format!("minecraft_dimension_destroy_{}_{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut worlds = WorldSet::from_legacy_overworld(crate::block_interaction::BlockWorld::with_storage(42, &root));
        let EndChunkRequest::Generate(job) = worlds.request_end_chunk(0, 0).unwrap() else { panic!("fresh End"); };
        worlds.publish_end_chunk_if_missing(job.generate()).unwrap();
        let pos = (8, 100, 8);
        let glowstone = crate::worldgen::block_id("glowstone").unwrap();
        worlds.set_end_block(pos, glowstone).unwrap();
        for (key, dimension, chunk) in [(1, TheEnd, (0,0)), (2, TheEnd, (0,0)), (3, Overworld, (0,0)), (4, TheNether, (0,0)), (5, TheEnd, (1,0))] {
            worlds.register_broadcast_listener(key);
            worlds.test_set_player_dimension(key, dimension);
            worlds.set_player_pos(key, (8.5, 100.0, 8.5));
            worlds.set_player_tracked_chunks(key, &[chunk].into_iter().collect());
        }
        worlds.join_vitals(1);
        let mut interaction = PlayerInteraction::new(); interaction.player_key = Some(1);
        let packet = PlayerAction { action: Action::StartDestroyBlock, pos, direction: 1, sequence: 4 };
        let before = worlds.end_state(pos).unwrap();
        try_dimension_creative_destroy(&mut worlds, &interaction, 1, &packet);
        assert_eq!(worlds.end_state(pos), Some(before), "survival must not instant break");
        worlds.set_player_game_mode(1, crate::vitals::GameMode::Creative);
        worlds.set_player_pos(1, (80.0, 100.0, 80.0));
        try_dimension_creative_destroy(&mut worlds, &interaction, 1, &packet);
        assert_eq!(worlds.end_state(pos), Some(before), "out of reach must not break");
        worlds.set_player_pos(1, (8.5, 100.0, 8.5));
        try_dimension_creative_destroy(&mut worlds, &interaction, 1, &PlayerAction { action: Action::StopDestroyBlock, ..packet.clone() });
        assert_eq!(worlds.end_state(pos), Some(before), "only the start action breaks in creative");
        try_dimension_creative_destroy(&mut worlds, &interaction, 1, &packet);
        let air = crate::block_states::state_of(crate::worldgen::AIR);
        assert_eq!(worlds.end_state(pos), Some(air));
        let payload = crate::block_interaction::encode_block_update_state(pos, air);
        for key in [1,2] {
            let packets = worlds.take_broadcast(key);
            assert!(packets.contains(&(crate::block_interaction::CB_BLOCK_UPDATE,payload.clone())));
            let light_packet = packets.iter().find(|(id, _)| *id == crate::game_packets_data::CB_LIGHT_UPDATE)
                .expect("changed lighting sent to watcher");
            let mut offset = 0;
            assert_eq!(crate::protocol::read_varint(&light_packet.1, &mut offset), 0);
            assert_eq!(crate::protocol::read_varint(&light_packet.1, &mut offset), 0);
            let actual_light = crate::chunk_packet::read_light_data(&light_packet.1, &mut offset);
            assert_eq!(offset, light_packet.1.len());
            assert_eq!(actual_light, worlds.loaded_dimension_chunk(TheEnd, 0, 0).unwrap()
                .light_data_with_profile(crate::terrain::DimensionProfile::THE_END));
            let expected_event = crate::game_packets_extra::encode_level_event(2001, pos, before as i32, false);
            assert_eq!(packets.contains(&(crate::game_packets_data::CB_LEVEL_EVENT, expected_event)), key == 2,
                "break event is delivered to nearby peers and excludes actor");
        }
        for key in [3,4,5] {
            assert!(!worlds.take_broadcast(key).iter().any(|(id, _)| [crate::block_interaction::CB_BLOCK_UPDATE, crate::game_packets_data::CB_LIGHT_UPDATE, crate::game_packets_data::CB_LEVEL_EVENT].contains(id)));
        }
        let crate::world_set::NetherChunkRequest::Generate(job) = worlds.request_nether_chunk(0, 0).unwrap() else { panic!("fresh Nether"); };
        worlds.publish_nether_chunk_if_missing(job.generate()).unwrap();
        worlds.set_nether_block(pos, crate::worldgen::block_id("netherrack").unwrap()).unwrap();
        worlds.join_vitals(4);
        worlds.set_player_game_mode(4, crate::vitals::GameMode::Creative);
        interaction.player_key = Some(4);
        try_dimension_creative_destroy(&mut worlds, &interaction, 4, &packet);
        assert_eq!(worlds.nether_state(pos), Some(air));
        assert_eq!(worlds.end_state(pos), Some(air));
        assert!(worlds.take_broadcast(4).contains(&(crate::block_interaction::CB_BLOCK_UPDATE,payload)));
        for key in [1,2,3,5] {
            assert!(!worlds.take_broadcast(key).iter().any(|(id, _)| *id == crate::block_interaction::CB_BLOCK_UPDATE));
        }
        drop(worlds); let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn cross_dimension_block_correction_never_uses_overworld_state() {
        use crate::storage::DimensionKey;
        use crate::world_set::{EndChunkRequest, NetherChunkRequest, WorldSet};
        let root = std::env::temp_dir().join(format!("minecraft_dimension_correction_{}", std::process::id()));
        let mut worlds = WorldSet::from_legacy_overworld(crate::block_interaction::BlockWorld::with_storage(42, &root));
        let EndChunkRequest::Generate(job) = worlds.request_end_chunk(0, 0).unwrap() else { panic!("fresh End"); };
        worlds.publish_end_chunk_if_missing(job.generate()).unwrap();
        let NetherChunkRequest::Generate(job) = worlds.request_nether_chunk(0, 0).unwrap() else { panic!("fresh Nether"); };
        worlds.publish_nether_chunk_if_missing(job.generate()).unwrap();
        let pos = (8, 100, 8);
        let end = crate::worldgen::block_id("end_stone").unwrap();
        let nether = crate::worldgen::block_id("netherrack").unwrap();
        worlds.set_end_block(pos, end).unwrap();
        worlds.set_nether_block(pos, nether).unwrap();
        worlds.legacy_overworld_mut().test_set_player_dimension(1, DimensionKey::TheEnd);
        worlds.legacy_overworld_mut().test_set_player_dimension(2, DimensionKey::TheNether);
        assert_eq!(dimension_block_correction(&worlds, 1, pos), Some(worlds.end_state(pos)));
        assert_eq!(dimension_block_correction(&worlds, 2, pos), Some(worlds.nether_state(pos)));
        assert_ne!(worlds.end_state(pos), worlds.nether_state(pos));
        assert_eq!(dimension_block_correction(&worlds, 1, (1000, 100, 1000)), Some(None));
        assert_eq!(dimension_block_correction(&worlds, 3, pos), None);
        use crate::block_interaction::Action::*;
        for action in [StartDestroyBlock, ChangeDestroyDirection, AbortDestroyBlock, StopDestroyBlock] { assert!(is_block_destroy_action(action)); }
        for action in [DropItem, SwapItemWithOffhand, ReleaseUseItem, Stab] { assert!(!is_block_destroy_action(action)); }
        drop(worlds);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn use_item_on_admission_checks_loaded_reach_and_hit_coordinates() {
        let mut world = crate::block_interaction::BlockWorld::new(42);
        world.set_player_pos(1, (0.5, 64.0, 0.5));
        let mut interaction = crate::block_interaction::PlayerInteraction::new();
        interaction.player_key = Some(1);
        let hit = crate::block_interaction::BlockHit { hand: 0, pos: (1, 65, 0), direction: 1,
            click: (0.5, 1.0, 0.5), inside: false, world_border_hit: false, sequence: 4 };
        assert!(!admit_use_item_on(&world, &mut interaction, hit, false));
        assert!(admit_use_item_on(&world, &mut interaction, hit, true));
        assert!(!admit_use_item_on(&world, &mut interaction, crate::block_interaction::BlockHit { pos: (20, 65, 0), ..hit }, true));
        assert!(!admit_use_item_on(&world, &mut interaction, crate::block_interaction::BlockHit { click: (f32::NAN, 0.5, 0.5), ..hit }, true));
        assert!(!admit_use_item_on(&world, &mut interaction, crate::block_interaction::BlockHit { click: (1.5001, 0.5, 0.5), ..hit }, true));
        assert!(admit_use_item_on(&world, &mut interaction, crate::block_interaction::BlockHit { click: (1.5, 0.5, 0.5), ..hit }, true));
        assert!(!admit_use_item_on(&world, &mut interaction, crate::block_interaction::BlockHit { hand: 2, ..hit }, true));
    }

    fn player_action_payload(action: u8) -> Vec<u8> {
        let mut payload = vec![action];
        payload.extend_from_slice(&[0; 8]); // packed block position
        payload.push(0); // direction
        payload.push(1); // sequence
        payload
    }

    fn hand_entries(payload: &[u8]) -> (u32, Vec<(u8, crate::inventory::Stack)>) {
        let mut offset = 0;
        let entity_id = p::read_varint(payload, &mut offset);
        let mut entries = Vec::new();
        loop {
            let slot = payload[offset];
            offset += 1;
            let more = slot & 0x80 != 0;
            let stack = crate::inventory::read_stack(payload, &mut offset).unwrap();
            entries.push((slot & 0x7f, stack));
            if !more { break; }
        }
        assert_eq!(offset, payload.len());
        (entity_id, entries)
    }

    #[test]
    fn player_action_drop_requires_loaded_client_and_dispatches_authoritative_drop() {
        let key = 0xD09;
        let paper = crate::items::item_registry().id_of("paper").unwrap() as u32;
        let mut world = crate::block_interaction::BlockWorld::new(42);
        world.join_vitals(key);
        world.set_player_pos(key, (8.0, 62.0, 8.0));
        let mut stack = crate::inventory::Stack::of(paper, 2);
        stack.set_custom_name(
            crate::inventory::ItemName::from_anvil_request("drop dispatch").unwrap(),
        );
        world.join_inventory(key).set_slot(0, stack.clone());
        let mut interaction = crate::block_interaction::PlayerInteraction::new();
        interaction.player_key = Some(key);

        assert!(dispatch_player_action_payload(
            &mut world,
            &mut interaction,
            key,
            false,
            &player_action_payload(5),
        )
        .is_none());
        assert_eq!(world.inventories[&key].slot(0), stack);
        assert!(world.dropped_items.is_empty());

        let dispatch = dispatch_player_action_payload(
            &mut world,
            &mut interaction,
            key,
            true,
            &player_action_payload(5),
        )
        .expect("loaded client dispatches the decoded DropItem action");
        assert_eq!(dispatch.packet.action, crate::block_interaction::Action::DropItem);
        assert!(dispatch.effects.is_empty(), "Native drop has no sequence acknowledgement");
        assert_eq!(world.inventories[&key].slot(0), stack.with_count(1));
        let dropped = world.dropped_items.values().next().unwrap();
        assert_eq!(dropped.stack, stack.with_count(1));
        assert_eq!(dropped.pickup_delay, crate::inventory::PLAYER_DROP_PICKUP_DELAY_TICKS);
    }

    #[test]
    fn player_action_swap_corrects_inventory_cancels_use_and_updates_tracking_peers() {
        let key = 0xF01;
        let viewer = 0xF02;
        let untracked = 0xF03;
        let apple = crate::items::item_registry().id_of("apple").unwrap() as u32;
        let paper = crate::items::item_registry().id_of("paper").unwrap() as u32;
        let mut world = crate::block_interaction::BlockWorld::new(42);
        world.join_vitals(key).food = 19;
        world.set_player_pos(key, (8.0, 62.0, 8.0));
        let mut main = crate::inventory::Stack::of(apple, 1);
        main.set_custom_name(crate::inventory::ItemName::from_anvil_request("main hand").unwrap());
        let mut off = crate::inventory::Stack::of(paper, 3);
        off.set_custom_name(crate::inventory::ItemName::from_anvil_request("off hand").unwrap());
        {
            let inventory = world.join_inventory(key);
            inventory.set_slot(0, main.clone());
            inventory.set_slot(crate::inventory::SLOT_OFFHAND, off.clone());
            inventory.dirty = false;
        }
        assert!(world.start_using_item(key, 0), "the main hand is actively usable");
        let subject_entity = world.join_player_entity(key);
        world.join_player_entity(viewer);
        world.join_player_entity(untracked);
        world.set_entity_seen_by(subject_entity, viewer, true);
        world.register_broadcast_listener(viewer);
        world.register_broadcast_listener(untracked);
        let mut interaction = crate::block_interaction::PlayerInteraction::new();
        interaction.player_key = Some(key);

        let dispatch = dispatch_player_action_payload(
            &mut world,
            &mut interaction,
            key,
            true,
            &player_action_payload(7),
        ).expect("loaded player action is dispatched");

        assert_eq!(dispatch.packet.action, crate::block_interaction::Action::SwapItemWithOffhand);
        assert!(dispatch.effects.is_empty(), "Native swap does not acknowledge a sequence");
        assert!(dispatch.before.is_none() && dispatch.after.is_none(), "F's zero BlockPos is ignored");
        assert_eq!(world.inventories[&key].slot(0), off);
        assert_eq!(world.inventories[&key].slot(crate::inventory::SLOT_OFFHAND), main);
        assert!(world.inventories[&key].dirty, "normal action path will send authoritative inventory content");
        assert_eq!(world.use_item_remaining_ticks(key), None);
        assert!(!world.use_item_snapshot.contains_key(&key));

        let packets = world.take_broadcast(viewer);
        let equipment = packets.iter().find(|(id, _)| *id == CB_SET_EQUIPMENT)
            .expect("tracked viewer gets updated hands");
        assert_eq!(hand_entries(&equipment.1), (subject_entity, vec![(0, off), (5, main)]));
        assert!(world.take_broadcast(untracked).iter().all(|(id, _)| *id != CB_SET_EQUIPMENT));
    }

    #[test]
    fn player_action_swap_sends_empty_hand_entries_to_clear_and_restore_equipment() {
        let key = 0xF21;
        let viewer = 0xF22;
        let apple = crate::items::item_registry().id_of("apple").unwrap() as u32;
        let mut main = crate::inventory::Stack::of(apple, 1);
        main.set_custom_name(crate::inventory::ItemName::from_anvil_request("named apple").unwrap());
        let mut world = crate::block_interaction::BlockWorld::new(42);
        world.join_vitals(key);
        {
            let inventory = world.join_inventory(key);
            inventory.set_slot(0, main.clone());
            inventory.dirty = false;
        }
        let entity_id = world.join_player_entity(key);
        world.join_player_entity(viewer);
        world.set_entity_seen_by(entity_id, viewer, true);
        world.register_broadcast_listener(viewer);
        let mut interaction = crate::block_interaction::PlayerInteraction::new();
        interaction.player_key = Some(key);

        for expected in [
            vec![(0, crate::inventory::Stack::EMPTY), (5, main.clone())],
            vec![(0, main.clone()), (5, crate::inventory::Stack::EMPTY)],
        ] {
            assert!(dispatch_player_action_payload(
                &mut world, &mut interaction, key, true, &player_action_payload(7),
            ).is_some());
            let equipment = world.take_broadcast(viewer).into_iter()
                .find(|(id, _)| *id == CB_SET_EQUIPMENT)
                .expect("both swaps update the tracked equipment");
            assert_eq!(hand_entries(&equipment.1), (entity_id, expected));
        }
    }

    #[test]
    fn player_action_swap_of_equal_hands_still_cancels_use_without_peer_update() {
        let key = 0xF11;
        let viewer = 0xF12;
        let apple = crate::items::item_registry().id_of("apple").unwrap() as u32;
        let stack = crate::inventory::Stack::of(apple, 1);
        let mut world = crate::block_interaction::BlockWorld::new(42);
        world.join_vitals(key).food = 19;
        world.join_inventory(key).set_slot(0, stack.clone());
        world.inventories.get_mut(&key).unwrap()
            .set_slot(crate::inventory::SLOT_OFFHAND, stack);
        assert!(world.start_using_item(key, 0));
        let subject_entity = world.join_player_entity(key);
        world.join_player_entity(viewer);
        world.set_entity_seen_by(subject_entity, viewer, true);
        world.register_broadcast_listener(viewer);
        let mut interaction = crate::block_interaction::PlayerInteraction::new();
        interaction.player_key = Some(key);

        let dispatch = dispatch_player_action_payload(
            &mut world,
            &mut interaction,
            key,
            true,
            &player_action_payload(7),
        ).expect("loaded player action is dispatched");

        assert!(dispatch.effects.is_empty());
        assert_eq!(world.use_item_remaining_ticks(key), None,
            "Native stops use even when both hand stacks compare equal");
        assert!(!world.use_item_snapshot.contains_key(&key));
        assert!(world.take_broadcast(viewer).iter().all(|(id, _)| *id != CB_SET_EQUIPMENT),
            "unchanged hands do not create an equipment update");
    }
}

async fn sync_inventory(
    conn: &mut GameConnection,
    state: &Arc<ServerState>,
    player_key: u64,
) {
    let payload = {
        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
        player_menu_sync_payload(&mut world, player_key)
    };
    if let Some(payload) = payload {
        let _ = conn.write_packet_plain(CB_CONTAINER_SET_CONTENT, &payload).await;
    }
}

fn player_menu_sync_payload(
    world: &mut crate::block_interaction::BlockWorld,
    player_key: u64,
) -> Option<Vec<u8>> {
    // A remote menu is the client's active container. Keep container-0
    // dirtiness pending until that menu closes; a mismatched content packet
    // may be ignored by the client and would otherwise consume the dirty bit.
    let remote_menu_open = world.open_menu(player_key).is_some();
    let dirty = world.inventories.get(&player_key)
        .map(|inventory| inventory.dirty)
        .unwrap_or(false);
    if dirty && !remote_menu_open {
        Some(world.player_menu_content_payload(player_key))
    } else {
        None
    }
}

fn close_current_menu(
    world: &mut crate::block_interaction::BlockWorld,
    player_key: u64,
    _packet_container_id: u32,
) {
    if world.open_menu(player_key).is_some() {
        // Native doCloseContainer removes only the active remote menu. The
        // hidden InventoryMenu and its 2x2 grid remain owned by the player.
        world.close_container(player_key);
    } else {
        // When InventoryMenu itself is active, its removed() returns the grid
        // and cursor. Ignore the packet id just as Native does.
        world.close_player_window(player_key);
    }
}

#[cfg(test)]
mod player_menu_sync_tests {
    use super::*;

    #[test]
    fn dirty_player_menu_sync_waits_for_remote_window_to_close() {
        let key = 0x510C;
        let mut world = crate::block_interaction::BlockWorld::new(42);
        world.join_inventory(key);
        world.inventories.get_mut(&key).unwrap().dirty = true;
        world.open_container(key, (0, 64, 0), crate::containers::MenuKind::Chest);

        assert!(player_menu_sync_payload(&mut world, key).is_none());
        assert!(world.inventories[&key].dirty,
            "remote window must not consume a pending container-0 snapshot");

        world.close_container(key).expect("remote window closes");
        let payload = player_menu_sync_payload(&mut world, key).expect("container-0 sync is now deliverable");
        assert_eq!(payload.first().copied(), Some(0), "full snapshot targets container 0");
        assert!(!world.inventories[&key].dirty);
    }

    #[test]
    fn container_close_uses_current_menu_and_stale_ids_preserve_item_ownership() {
        let key = 0x510D;
        let mut world = crate::block_interaction::BlockWorld::new(42);
        world.join_inventory(key);
        let stone = crate::block_interaction::item_id_of("stone").unwrap() as u32;
        let diamond = crate::block_interaction::item_id_of("diamond").unwrap() as u32;
        let log = crate::block_interaction::item_id_of("oak_log").unwrap() as u32;
        let planks = crate::block_interaction::item_id_of("oak_planks").unwrap() as u32;
        for slot in 0..crate::inventory::SLOT_COUNT {
            world.inventories.get_mut(&key).unwrap()
                .set_slot(slot, crate::inventory::Stack::of(diamond, 64));
        }
        world.inventories.get_mut(&key).unwrap().dirty = false;
        world.crafting.entry(key).or_default().set_slot(
            crate::crafting::GRID_MENU_FIRST,
            crate::inventory::Stack::of(log, 2),
        );
        world.crafting.entry(key).or_default().carried = crate::inventory::Stack::of(stone, 1);

        world.open_container(key, (0, 64, 0), crate::containers::MenuKind::Chest);
        world.menus.get_mut(&key).unwrap().carried = crate::inventory::Stack::of(stone, 3);

        // An id-0 close arrives while a remote menu is active. Native closes the
        // current remote menu and does not drain the hidden InventoryMenu.
        close_current_menu(&mut world, key, crate::inventory::PLAYER_CONTAINER_ID);
        assert!(world.open_menu(key).is_none());
        assert_eq!(world.craft_state(key).grid[0], crate::inventory::Stack::of(log, 2));
        assert_eq!(world.craft_state(key).carried, crate::inventory::Stack::of(stone, 1));
        assert_eq!(world.dropped_items.values().map(|drop| drop.stack.count).sum::<u32>(), 3,
            "only the active remote cursor overflows on this close");

        // A stale remote id now closes the actual current player menu, matching
        // Native's id-independent doCloseContainer call. A replay sees empty
        // inputs and cannot duplicate them.
        close_current_menu(&mut world, key, 77);
        assert!(world.craft_state(key).grid.iter().all(|stack| stack.is_empty()));
        assert!(world.craft_state(key).carried.is_empty());
        assert_eq!(world.dropped_items.values().map(|drop| drop.stack.count).sum::<u32>(), 6);
        assert_eq!(world.dropped_items.values()
            .filter(|drop| drop.stack.item == Some(planks))
            .map(|drop| drop.stack.count).sum::<u32>(), 0,
            "the derived crafting result is not returned as extra items");

        close_current_menu(&mut world, key, crate::inventory::PLAYER_CONTAINER_ID);
        assert_eq!(world.dropped_items.values().map(|drop| drop.stack.count).sum::<u32>(), 6,
            "replayed close cannot duplicate the remote cursor, player cursor, or grid");
        assert!(world.inventories[&key].dirty,
            "the player-menu clear remains eligible for a full inventory sync");
    }
}

/// E67: flush an open container window as one `container_set_content` (CB 19).
/// Unlike the player inventory this always sends — the carried stack only ever
/// travels inside CB 19, so the client cannot converge without it.
async fn sync_menu(conn: &mut GameConnection, state: &Arc<ServerState>, player_key: u64) {
    let payload = {
        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
        world.menu_content_payload(player_key)
    };
    if let Some(payload) = payload {
        let _ = conn.write_packet_plain(CB_CONTAINER_SET_CONTENT, &payload).await;
    }
}

async fn sync_menu_slot_changes(
    conn: &mut GameConnection,
    state: &Arc<ServerState>,
    player_key: u64,
) {
    let updates = {
        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
        world.take_menu_slot_changes(player_key)
    };
    for (container_id, state_id, slot, stack) in updates {
        let payload = crate::inventory::encode_set_slot(
            container_id,
            state_id,
            slot as i32,
            &stack,
        );
        let _ = conn.write_packet_plain(CB_CONTAINER_SET_SLOT, &payload).await;
    }
}

/// R04.2: push `AbstractFurnaceMenu` data slots (CB 20) when they change.
async fn sync_furnace_data(conn: &mut GameConnection, state: &Arc<ServerState>, player_key: u64) {
    let payloads = {
        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
        let props = world.furnace_properties(player_key);
        let open = world
            .open_menu(player_key)
            .map(|menu| (menu.kind, menu.container_id, menu.last_furnace_data));
        match open {
            Some((kind, container_id, last))
                if kind.is_furnace() && last != Some(props) =>
            {
                if let Some(menu) = world.menus.get_mut(&player_key) {
                    menu.last_furnace_data = Some(props);
                }
                props
                    .iter()
                    .enumerate()
                    .map(|(index, value)| {
                        crate::furnace::encode_container_set_data(
                            container_id,
                            index as u16,
                            *value,
                        )
                    })
                    .collect::<Vec<_>>()
            }
            _ => Vec::new(),
        }
    };
    for payload in payloads {
        let _ = conn.write_packet_plain(CB_CONTAINER_SET_DATA, &payload).await;
    }
}

/// R04.5: push the four `BrewingStandMenu` data properties on open and change.
async fn sync_brewing_data(conn: &mut GameConnection, state: &Arc<ServerState>, player_key: u64) {
    let payloads = {
        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
        let props = world.brewing_properties(player_key);
        let open = world.open_menu(player_key)
            .map(|menu| (menu.kind, menu.container_id, menu.last_furnace_data));
        match open {
            Some((kind, container_id, last))
                if kind == crate::containers::MenuKind::BrewingStand && last != Some(props) =>
            {
                if let Some(menu) = world.menus.get_mut(&player_key) {
                    menu.last_furnace_data = Some(props);
                }
                props.iter().enumerate().map(|(index, value)| {
                    crate::furnace::encode_container_set_data(container_id, index as u16, *value)
                }).collect::<Vec<_>>()
            }
            _ => Vec::new(),
        }
    };
    for payload in payloads {
        let _ = conn.write_packet_plain(CB_CONTAINER_SET_DATA, &payload).await;
    }
}

/// R04.3a2: push `AnvilMenu` data slot 0 (`cost`) on open and after a
/// successful input/result transition.
async fn sync_anvil_data(conn: &mut GameConnection, state: &Arc<ServerState>, player_key: u64) {
    let payload = {
        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
        let Some(menu) = world.open_menu(player_key) else {
            return;
        };
        if menu.kind != crate::containers::MenuKind::Anvil {
            return;
        }
        crate::furnace::encode_container_set_data(
            menu.container_id,
            0,
            world.anvil_cost(player_key).unwrap_or(0),
        )
    };
    let _ = conn.write_packet_plain(CB_CONTAINER_SET_DATA, &payload).await;
}

/// R04.3a1: `StonecutterMenu.addDataSlot(selectedRecipeIndex)` (CB 19 property
/// 0). Vanilla sends the initial `-1` on open and refreshes it after the
/// ingredient or a button click changes the derived result.
async fn sync_stonecutter_data(conn: &mut GameConnection, state: &Arc<ServerState>, player_key: u64) {
    let payload = {
        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
        let Some(menu) = world.open_menu(player_key) else {
            return;
        };
        if menu.kind != crate::containers::MenuKind::Stonecutter {
            return;
        }
        let selected = world
            .stonecutters
            .get(&player_key)
            .map(|rt| rt.selected as u16)
            .unwrap_or(u16::MAX); // -1
        crate::furnace::encode_container_set_data(menu.container_id, 0, selected)
    };
    let _ = conn.write_packet_plain(CB_CONTAINER_SET_DATA, &payload).await;
}

/// `EnchantmentMenu` data slots: `costs[0..3]` (0..2), then
/// `enchantmentSeed` (3), `enchantClue[0..3]` (4..6) and `levelClue[0..3]`
/// (7..9), exactly the `addDataSlot` order in the native menu.
async fn sync_enchanting_data(conn: &mut GameConnection, state: &Arc<ServerState>, player_key: u64) {
    let payloads = {
        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
        let Some(menu) = world.open_menu(player_key) else {
            return;
        };
        if menu.kind != crate::containers::MenuKind::Enchanting {
            return;
        }
        let offers = world.enchanting_offers.get(&player_key).copied().unwrap_or_default();
        let mut values: Vec<u16> = offers.rows.iter().map(|row| row.cost.max(0) as u16).collect();
        values.push(offers.seed as u16);
        values.extend(offers.rows.iter().map(|row| row.clue as u16));
        values.extend(offers.rows.iter().map(|row| row.level as u16));
        values.into_iter().enumerate()
            .map(|(index, value)| {
                crate::furnace::encode_container_set_data(menu.container_id, index as u16, value)
            })
            .collect::<Vec<_>>()
    };
    for payload in payloads {
        let _ = conn.write_packet_plain(CB_CONTAINER_SET_DATA, &payload).await;
    }
}

/// `SmithingMenu.addDataSlot(hasRecipeError)` (CB 20 property 0). It is 1 only
/// when all three inputs are filled and no recipe matched.
async fn sync_smithing_data(conn: &mut GameConnection, state: &Arc<ServerState>, player_key: u64) {
    let payload = {
        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
        let Some(menu) = world.open_menu(player_key) else {
            return;
        };
        if menu.kind != crate::containers::MenuKind::Smithing {
            return;
        }
        let error = world.smithing_has_recipe_error(player_key).unwrap_or(false);
        crate::furnace::encode_container_set_data(menu.container_id, 0, u16::from(error))
    };
    let _ = conn.write_packet_plain(CB_CONTAINER_SET_DATA, &payload).await;
}

/// `LoomMenu.addDataSlot(selectedBannerPatternIndex)` (CB 20 property 0).
async fn sync_loom_data(conn: &mut GameConnection, state: &Arc<ServerState>, player_key: u64) {
    let payload = {
        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
        let Some(menu) = world.open_menu(player_key) else {
            return;
        };
        if menu.kind != crate::containers::MenuKind::Loom {
            return;
        }
        let selected = world.loom_patterns.get(&player_key)
            .map(|(_, selected)| *selected)
            .unwrap_or(-1);
        crate::furnace::encode_container_set_data(
            menu.container_id, 0, selected as i16 as u16)
    };
    let _ = conn.write_packet_plain(CB_CONTAINER_SET_DATA, &payload).await;
}

/// `CrafterMenu.addDataSlots`: 0..8 slot disabled flags, 9 the triggered bit.
async fn sync_crafter_data(conn: &mut GameConnection, state: &Arc<ServerState>, player_key: u64) {
    let payloads = {
        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
        let Some(menu) = world.open_menu(player_key) else {
            return;
        };
        if menu.kind != crate::containers::MenuKind::Crafter {
            return;
        }
        let Some(values) = world.crafter_data(player_key) else { return };
        values.into_iter().enumerate()
            .map(|(index, value)| {
                crate::furnace::encode_container_set_data(menu.container_id, index as u16, value)
            })
            .collect::<Vec<_>>()
    };
    for payload in payloads {
        let _ = conn.write_packet_plain(CB_CONTAINER_SET_DATA, &payload).await;
    }
}

/// `BeaconMenu.addDataSlots`: levels, then the encoded primary/secondary effect
/// ids (`BeaconMenu.encodeEffect` = registry id + 1, `0` = none).
async fn sync_beacon_data(conn: &mut GameConnection, state: &Arc<ServerState>, player_key: u64) {
    let payloads = {
        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
        let Some(menu) = world.open_menu(player_key) else {
            return;
        };
        if menu.kind != crate::containers::MenuKind::Beacon {
            return;
        }
        let levels = world.beacon_levels_at(menu.pos);
        let effects = world.beacon_effects.get(&menu.pos).cloned().unwrap_or_default();
        let context = world.component_context.clone();
        let registry_id = |name: Option<&str>| name.and_then(|name| {
            context.id_by_registry("minecraft:mob_effect", &format!("minecraft:{name}"))
        }).or_else(|| {
            // Worlds without a registry snapshot keep the static effect order.
            name.and_then(|name| crate::mob_effects::MOB_EFFECTS.id_of(name).map(|id| id as u32))
        });
        let primary = crate::beacon::encode_effect(registry_id(effects.0.as_deref()));
        let secondary = crate::beacon::encode_effect(registry_id(effects.1.as_deref()));
        [levels.max(0) as u16, primary, secondary].into_iter().enumerate()
            .map(|(index, value)| {
                crate::furnace::encode_container_set_data(menu.container_id, index as u16, value)
            })
            .collect::<Vec<_>>()
    };
    for payload in payloads {
        let _ = conn.write_packet_plain(CB_CONTAINER_SET_DATA, &payload).await;
    }
}

/// R04.4: broadcast the player's four armor slots as CB 104 `set_equipment`
/// after an armor change, so every nearby client updates the worn model.
async fn sync_player_equipment(conn: &mut GameConnection, state: &Arc<ServerState>, player_key: u64) {
    let payload = {
        let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entity_id) = world.player_entity_ids.get(&player_key).copied() else {
            return;
        };
        let inv = world.inventories.get(&player_key);
        // Wire slot ids: FEET=1, LEGS=2, CHEST=3, HEAD=4 (EquipmentSlot.java).
        let mut slots = Vec::with_capacity(4);
        for (inv_slot, wire_slot) in [(36u8, 1u8), (37, 2), (38, 3), (39, 4)] {
            let stack = inv.map(|v| v.slot(inv_slot as usize)).unwrap_or_default();
            let item = stack.item.and_then(|id| {
                crate::items::item_registry()
                    .name_of(id as usize)
                    .map(|name| (name, id))
            });
            slots.push(crate::game_packets_extra::EquipmentSlot {
                slot: wire_slot,
                item,
                count: stack.count,
            });
        }
        crate::game_packets_extra::encode_set_equipment(entity_id, &slots)
    };
    let _ = conn.write_packet_plain(CB_SET_EQUIPMENT, &payload).await;
}

/// S3 (E57): stable per-connection key for the player-position table.
fn player_key(name: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in name.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

#[cfg(test)]
mod bow_connection_entry_tests {
    use super::*;

    fn use_item(hand: u32, sequence: u32, yaw: f32, pitch: f32) -> Vec<u8> {
        let mut payload = Vec::new();
        p::write_varint(&mut payload, hand);
        p::write_varint(&mut payload, sequence);
        payload.extend_from_slice(&yaw.to_be_bytes());
        payload.extend_from_slice(&pitch.to_be_bytes());
        payload
    }

    fn release_item(sequence: u32) -> Vec<u8> {
        let mut payload = vec![6]; // PlayerAction.ReleaseUseItem
        payload.extend_from_slice(&[0; 8]); // BlockPos ignored by Native release branch
        payload.push(0); // direction
        p::write_varint(&mut payload, sequence);
        payload
    }

    #[test]
    fn ender_pearl_use_packet_throws_hits_and_teleports_owner() {
        let key=0xB161;
        let mut world=crate::block_interaction::BlockWorld::new(42);
        world.get_or_generate(0,0);
        for z in 7..=13 { world.set_block((8,101,z),crate::worldgen::AIR); world.set_block((8,102,z),crate::worldgen::AIR); }
        world.set_block((8,101,12),crate::worldgen::STONE);
        world.join_vitals(key); world.join_player_entity(key); world.set_player_pos(key,(8.5,100.0,8.5));
        world.register_broadcast_listener(key); world.set_player_chunk_view(key,(0,0));
        let pearl=crate::items::item_registry().id_of("ender_pearl").unwrap() as u32;
        world.join_inventory(key).set_slot(0,crate::inventory::Stack::of(pearl,2));
        let mut interaction=crate::block_interaction::PlayerInteraction::new(); interaction.player_key=Some(key);
        assert!(dispatch_use_item_payload(&mut world,&mut interaction,key,&use_item(0,1,0.0,0.0)));
        assert_eq!(world.inventories[&key].held().count,1);
        assert!(world.item_on_cooldown(key,&world.inventories[&key].held()));
        assert!(!dispatch_use_item_payload(&mut world,&mut interaction,key,&use_item(0,2,0.0,0.0)));
        assert_eq!(world.ender_pearls.len(),1);
        let spawn=world.tick_projectiles(); queue_projectile_outcome(&mut world,&spawn);
        assert!(world.take_broadcast(key).iter().any(|(id,_)| *id==CB_ADD_ENTITY));
        for _ in 0..10 { let outcome=world.tick_projectiles(); queue_projectile_outcome(&mut world,&outcome); if world.ender_pearls.is_empty() { break; } }
        assert!(world.ender_pearls.is_empty());
        let intents=world.take_player_teleport_intents(key);
        assert_eq!(intents.len(),1);
        assert!(intents[0].target.2>8.5 && intents[0].target.2<12.0);
        assert_eq!(world.players[&key],intents[0].target);
        let target=intents[0].target;
        let mut movement=crate::session::MovementSessionState::new();
        let mut sim=Some(crate::simulation::SimPlayer::new(crate::core::Vec3::new(8.5,100.0,8.5)));
        let packets=player_teleport_intent_packets(intents,(0.0,0.0),&mut movement,&mut sim);
        assert_eq!(packets[0].0,CB_PLAYER_POSITION);
        assert_eq!(movement.pending_teleport().unwrap().target,target);
        assert!((world.player_vitals(key).unwrap().health-15.0).abs()<1e-5);
        assert!(world.take_broadcast(key).iter().any(|(id,_)| *id==CB_REMOVE_ENTITIES));
    }

    #[test]
    fn normal_sb60_start_and_sb36_release_reach_authoritative_bow_use() {
        let key = 0xB160;
        let mut world = crate::block_interaction::BlockWorld::new(42);
        world.join_vitals(key);
        world.set_player_pos(key, (0.0, 64.0, 0.0));
        let bow = crate::block_interaction::item_id_of("bow").unwrap() as u32;
        let arrow = crate::block_interaction::item_id_of("arrow").unwrap() as u32;
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(bow, 1));
        world.join_inventory(key).set_slot(3, crate::inventory::Stack::of(arrow, 1));
        let mut interaction = crate::block_interaction::PlayerInteraction::new();
        interaction.player_key = Some(key);

        assert!(dispatch_use_item_payload(&mut world, &mut interaction, key, &use_item(0, 23, 90.0, 0.0)));
        assert_eq!(world.player_rot[&key], (90.0, 0.0));
        for _ in 0..20 { world.tick_using_item(key); }
        assert!(dispatch_player_action_payload(
            &mut world, &mut interaction, key, true, &release_item(24),
        ).is_some());
        assert_eq!(world.projectiles.len(), 1);
        let velocity = world.projectiles.values().next().unwrap().velocity();
        assert!(velocity.0 < -2.9, "SB60 yaw snapshot steers the server arrow");
        assert!(world.inventories[&key].slot(3).is_empty());
        assert_eq!(world.inventories[&key].slot(0).damage(), 1);
        assert!(interaction.tick(&mut world).iter().any(|effect|
            matches!(effect, crate::block_interaction::Effect::Ack { sequence: 24 })));
    }

    #[test]
    fn sb60_decoder_rejects_trailing_nonfinite_and_invalid_hand_payloads() {
        let good = use_item(0, 1, 0.0, 0.0);
        assert_eq!(decode_use_item_payload(&good), Some((0, 1, 0.0, 0.0)));
        let mut trailing = good.clone(); trailing.push(0);
        assert!(decode_use_item_payload(&trailing).is_none());
        assert!(decode_use_item_payload(&use_item(2, 1, 0.0, 0.0)).is_none());
        assert!(decode_use_item_payload(&use_item(0, 1, f32::NAN, 0.0)).is_none());
        assert!(decode_use_item_payload(&[]).is_none());
        assert!(decode_use_item_payload(&[0x80]).is_none(), "unterminated hand VarInt");
        assert!(decode_use_item_payload(&[0x80; 10]).is_none(), "overlong continuation sequence");
        assert!(decode_use_item_payload(&[0, 0x80]).is_none(), "unterminated sequence VarInt");
        assert!(decode_use_item_payload(&[0x80, 0x80, 0x80, 0x80, 0x10]).is_none(),
            "fifth-byte overflow is rejected");
        assert!(decode_use_item_payload(&use_item(0, i32::MAX as u32 + 1, 0.0, 0.0)).is_none(),
            "negative signed sequence values are not valid client sequence numbers");
    }

    #[test]
    fn malformed_sb60_dispatch_does_not_mutate_world_or_ack_state() {
        let key = 0xBAD0;
        let mut world = crate::block_interaction::BlockWorld::new(42);
        world.join_vitals(key);
        world.set_player_rot(key, 12.0, 34.0);
        let bow = crate::block_interaction::item_id_of("bow").unwrap() as u32;
        world.join_inventory(key).set_slot(0, crate::inventory::Stack::of(bow, 1));
        let before = world.inventories[&key].slot(0);
        let mut interaction = crate::block_interaction::PlayerInteraction::new();
        interaction.player_key = Some(key);

        for malformed in [&[][..], &[0x80][..], &[0x80; 10][..], &[0, 0x80][..]] {
            assert!(!dispatch_use_item_payload(&mut world, &mut interaction, key, malformed));
            assert_eq!(world.player_rot[&key], (12.0, 34.0));
            assert_eq!(world.inventories[&key].slot(0), before);
            assert_eq!(world.use_item_remaining_ticks(key), None);
            assert!(!world.use_item_snapshot.contains_key(&key));
            assert!(interaction.tick(&mut world).iter().all(|effect|
                !matches!(effect, crate::block_interaction::Effect::Ack { .. })));
        }
    }
}

/// Encode a chunk from its owning dimension. Non-Overworld chunks must
/// already have been loaded or generated through WorldSet; never substitute an
/// Overworld chunk or silently drop unmodeled block entities.
fn dimension_chunk_payload(worlds: &mut crate::world_set::WorldSet, dimension: crate::storage::DimensionKey,
    cx: i32, cz: i32) -> Result<Vec<u8>, String> {
    use crate::storage::DimensionKey;
    if dimension == DimensionKey::Overworld { return chunk_payload(worlds.legacy_overworld_mut(), cx, cz); }
    let chunk = worlds.load_chunk_checked(dimension, cx, cz)?
        .ok_or_else(|| format!("{} chunk ({cx},{cz}) is not prepared", dimension.as_resource_location()))?;
    if !chunk.block_entities.is_empty() {
        return Err(format!("{} chunk ({cx},{cz}) has unsupported block-entity synchronization", dimension.as_resource_location()));
    }
    let profile = match dimension { DimensionKey::TheNether => crate::terrain::DimensionProfile::THE_NETHER,
        DimensionKey::TheEnd => crate::terrain::DimensionProfile::THE_END, DimensionKey::Overworld => unreachable!() };
    if chunk.sections.len() != profile.sections() as usize || chunk.sections.first().map(|s| s.y as i32 * 16) != Some(profile.min_y) {
        return Err(format!("{} chunk ({cx},{cz}) has wrong geometry",dimension.as_resource_location()));
    }
    Ok(chunk.level_chunk_payload_with_profile(profile))
}

fn dimension_biomes_payload(worlds: &mut crate::world_set::WorldSet, dimension: crate::storage::DimensionKey,
    keys: &[(i32,i32)]) -> Result<Vec<u8>, String> {
    if dimension == crate::storage::DimensionKey::Overworld { return chunks_biomes_payload(worlds.legacy_overworld_mut(), keys); }
    let mut entries = Vec::with_capacity(keys.len());
    for &(cx,cz) in keys {
        let chunk=worlds.load_chunk_checked(dimension,cx,cz)?
            .ok_or_else(|| format!("{} chunk ({cx},{cz}) is not prepared",dimension.as_resource_location()))?;
        entries.push((cx,cz,chunk.biome_data_buffer()));
    }
    Ok(crate::game_packets_extra::encode_chunks_biomes(&entries))
}

/// E104: `level_chunk_payload` with the world's per-position state overlay
/// applied (`wall_torch[facing=east]` survives a chunk reload).
///
/// With an empty overlay this takes the plain path, so the initial chunk bytes
/// stay byte-identical and the `test_client.py` SHA pin is unaffected.
fn chunk_payload(
    world: &mut crate::block_interaction::BlockWorld,
    cx: i32,
    cz: i32,
) -> Result<Vec<u8>, String> {
    world.try_get_or_generate(cx, cz)?;
    // State overrides are an auxiliary overlay; the chunk palette remains the
    // fallback. Raw block writes (including fire expiry) can leave an old
    // override behind, so only emit entries that are valid Native states of
    // the block currently occupying this position.
    let overlay: std::collections::HashMap<crate::block_interaction::Pos, u32> = world.states
        .iter()
        .filter_map(|(&pos, &state)| {
            if (pos.0 >> 4, pos.2 >> 4) != (cx, cz) { return None; }
            let block = world.block(pos)?;
            (crate::block_states::block_of_state(state) == Some(block)).then_some((pos, state))
        })
        .collect();
    let block_entities = chunk_block_entity_infos(world, cx, cz);
    let chunk = world.chunk(cx, cz).ok_or_else(|| format!("chunk ({cx},{cz}) missing after successful load"))?;
    Ok(if overlay.is_empty() {
        chunk.level_chunk_payload_with_block_entities(&block_entities)
    } else {
        chunk.level_chunk_payload_with_overlay_and_block_entities(
            |x, y, z| overlay.get(&(x, y, z)).copied(),
            &block_entities,
        )
    })
}

#[cfg(test)]
mod dimension_chunk_payload_tests {
    use super::*;
    use crate::storage::DimensionKey;

    fn dimension_chunk(marker: u32, biome: u32) -> crate::worldgen::WorldChunk {
        let mut sections: Vec<_> = (0..16).map(crate::worldgen::WorldSection::empty).collect();
        sections[4].set(1,0,1,marker);
        for section in &mut sections { section.biomes.fill(biome); }
        let heightmaps=crate::worldgen::compute_heightmaps_for_min_y(&sections,0,&std::collections::HashMap::new());
        crate::worldgen::WorldChunk { x:0,z:0,seed:42,sections,heightmaps,block_entities:Vec::new(),
            generated_fluid_postprocess:Vec::new(),native_last_update:0,native_inhabited_time:0,
            native_light_on:false,native_block_ticks:Some(Vec::new()),native_fluid_ticks:Some(Vec::new()),native_structures:None }
    }

    #[test]
    fn network_chunk_and_biomes_are_selected_from_the_requested_dimension() {
        let root=std::env::temp_dir().join(format!("re_minecraft_dimension_packets_{}_{}",std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut worlds=crate::world_set::WorldSet::from_legacy_overworld(crate::block_interaction::BlockWorld::with_storage(42,&root));
        worlds.legacy_overworld_mut().set_block((1,64,1),crate::worldgen::STONE);
        let nether=dimension_chunk(crate::worldgen::block_id("netherrack").unwrap(),crate::biome_registry::id("nether_wastes"));
        let end=dimension_chunk(crate::worldgen::block_id("end_stone").unwrap(),crate::biome_registry::id("the_end"));
        worlds.save_chunk(DimensionKey::TheNether,&nether).unwrap();
        worlds.save_chunk(DimensionKey::TheEnd,&end).unwrap();
        let overworld_packet=dimension_chunk_payload(&mut worlds,DimensionKey::Overworld,0,0).unwrap();
        let nether_packet=dimension_chunk_payload(&mut worlds,DimensionKey::TheNether,0,0).unwrap();
        let end_packet=dimension_chunk_payload(&mut worlds,DimensionKey::TheEnd,0,0).unwrap();
        assert_ne!(nether_packet,end_packet); assert_ne!(overworld_packet,nether_packet);
        for (packet,sky) in [(&nether_packet,false),(&end_packet,true)] {
            let mut off=8;
            let _=crate::chunk_packet::read_heightmaps(packet,&mut off);
            off+=crate::protocol::read_varint(packet,&mut off) as usize;
            assert_eq!(crate::protocol::read_varint(packet,&mut off),0);
            let light=crate::chunk_packet::read_light_data(packet,&mut off);
            assert_eq!(!light.sky_updates.is_empty(),sky); assert_eq!(off,packet.len());
        }
        let nether_biomes=dimension_biomes_payload(&mut worlds,DimensionKey::TheNether,&[(0,0)]).unwrap();
        let end_biomes=dimension_biomes_payload(&mut worlds,DimensionKey::TheEnd,&[(0,0)]).unwrap();
        assert_ne!(nether_biomes,end_biomes);
        assert!(dimension_chunk_payload(&mut worlds,DimensionKey::TheEnd,2,2).is_err());
        assert!(dimension_biomes_payload(&mut worlds,DimensionKey::TheEnd,&[(2,2)]).is_err());
        drop(worlds);
        let temp=std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let resolved=std::fs::canonicalize(&root).unwrap();
        assert_ne!(resolved,temp); assert!(resolved.starts_with(temp)); std::fs::remove_dir_all(resolved).unwrap();
    }
}

/// Build only the supported chest entries for one chunk's initial/re-entry
/// packet. The container runtime is authoritative for occupancy; the block
/// state distinguishes normal from trapped chests for the native registry id.
fn chunk_block_entity_infos(
    world: &crate::block_interaction::BlockWorld,
    cx: i32,
    cz: i32,
) -> Vec<crate::chunk_packet::ChunkBlockEntityInfo> {
    let mut by_pos = std::collections::BTreeMap::new();
    for (pos, container) in &world.block_entities.containers {
        if pos.0 >> 4 != cx || pos.2 >> 4 != cz
            || container.kind != crate::block_entities::ContainerKind::Chest
        {
            continue;
        }
        let Some(block_id) = world.block(*pos) else { continue };
        let type_id = match crate::worldgen::block_name(block_id).as_str() {
            "minecraft:chest" => crate::chunk_packet::BLOCK_ENTITY_CHEST_TYPE,
            "minecraft:trapped_chest" => crate::chunk_packet::BLOCK_ENTITY_TRAPPED_CHEST_TYPE,
            _ => continue,
        };
        by_pos.entry(*pos).or_insert(type_id);
    }
    by_pos
        .into_iter()
        .map(|(pos, type_id)| crate::chunk_packet::ChunkBlockEntityInfo { pos, type_id })
        .collect()
}

/// Deterministic per-mob uuid (the same derivation S1 uses for item entities).
fn mob_uuid(id: u32) -> [u8; 16] {
    let mut uuid = [0u8; 16];
    uuid[0..4].copy_from_slice(&id.to_be_bytes());
    uuid[4] = 0x5A; // "S3 mob" marker
    uuid[15] = 0x01;
    uuid
}

fn select_initial_player_placement(
    world: &mut crate::block_interaction::BlockWorld,
    shared_spawn: &crate::storage::SharedSpawn,
    restored_pose: Option<((f64, f64, f64), (f32, f32))>,
    search_radius: i32,
) -> Result<Option<((f64, f64, f64), (f32, f32))>, String> {
    if let Some(pose) = restored_pose {
        return Ok(Some(pose));
    }

    // This consumer currently supports overworld placement only. Other
    // dimensions retain the previous origin/zero-angle fallback behavior.
    let (anchor, rotation) = if shared_spawn.dimension == "minecraft:overworld" {
        ((shared_spawn.x, shared_spawn.z), (shared_spawn.yaw, shared_spawn.pitch))
    } else {
        ((0, 0), (0.0, 0.0))
    };
    Ok(world.find_player_spawn_with_radius_from(anchor, search_radius)?
        .map(|position| (position, rotation)))
}

#[cfg(test)]
mod spawn_safety_tests {
    use super::*;
    use crate::worldgen::{AIR, MIN_Y, STONE, WATER};

    fn is_safe_spawn_column(
        world: &crate::block_interaction::BlockWorld,
        _x: i32,
        _z: i32,
        top: i32,
        support: u32,
    ) -> bool {
        top + 2 < world.max_y()
            && crate::block_interaction::BlockWorld::is_spawn_support_block(support)
            && world.block((_x, top + 1, _z)) == Some(AIR)
            && world.block((_x, top + 2, _z)) == Some(AIR)
    }

    fn column_world() -> crate::block_interaction::BlockWorld {
        let mut world = crate::block_interaction::BlockWorld::new(42);
        world.get_or_generate(0, 0);
        for y in MIN_Y..crate::worldgen::MAX_Y {
            world.set_block((0, y, 0), AIR);
        }
        world
    }

    fn install_safe_column(
        world: &mut crate::block_interaction::BlockWorld,
        x: i32,
        z: i32,
        top: i32,
    ) {
        world.get_or_generate(x >> 4, z >> 4);
        for y in MIN_Y..crate::worldgen::MAX_Y {
            world.set_block((x, y, z), AIR);
        }
        world.set_block((x, top, z), STONE);
    }

    #[test]
    fn flat_spawn_uses_grass_top_minus_sixty_one_and_feet_minus_sixty() {
        let mut world = crate::block_interaction::BlockWorld::new(42);
        world.worldgen_plan = crate::worldgen_plan::WorldgenPlan::from_saved_data(
            &crate::world_gen_saved_data::WorldGenSavedData::fresh_with_preset(
                42, crate::world_gen_saved_data::WorldPreset::Flat,
            ).unwrap(),
        ).unwrap();
        let spawn = world.find_player_spawn_with_radius_from((8, 8), 0)
            .unwrap().expect("flat grass is a safe spawn support");
        assert_eq!(spawn, (8.5, -60.0, 8.5));
    }

    #[test]
    fn seed_42_spawn_has_full_support_and_clear_feet_and_head() {
        let mut world = crate::block_interaction::BlockWorld::new(42);
        let spawn = select_initial_player_placement(
            &mut world,
            &crate::storage::SharedSpawn::default(),
            None,
            64,
        ).unwrap().expect("seed 42 should have a safe candidate").0;
        let (x, y, z) = (spawn.0.floor() as i32, spawn.1 as i32, spawn.2.floor() as i32);
        assert!(y > crate::worldgen::SEA_LEVEL);
        assert!(crate::block_interaction::BlockWorld::is_spawn_support_block(world.block((x, y - 1, z)).unwrap()));
        assert_eq!(world.block((x, y, z)), Some(AIR));
        assert_eq!(world.block((x, y + 1, z)), Some(AIR));
        // The vanilla 26.3 oracle is (-32, 71, 0); this bounded safety search
        // does not claim vanilla coordinate or selection-rule parity.
    }

    #[test]
    fn initial_placement_uses_shared_non_origin_anchor_and_rotation() {
        let mut world = column_world();
        let (x, z) = (21, 17);
        let top = crate::worldgen::SEA_LEVEL + 3;
        install_safe_column(&mut world, x, z, top);
        let shared = crate::storage::SharedSpawn {
            dimension: "minecraft:overworld".to_owned(),
            x,
            y: -400,
            z,
            yaw: 37.5,
            pitch: -12.25,
        };

        // At radius 0 the origin column is unsafe while the shared anchor is safe.
        assert_eq!(select_initial_player_placement(
            &mut world,
            &crate::storage::SharedSpawn::default(),
            None,
            0,
        ).unwrap(), None);
        let (position, rotation) = select_initial_player_placement(
            &mut world, &shared, None, 0,
        ).unwrap().expect("the safe shared-spawn column must be selected");
        assert_eq!(position, (x as f64 + 0.5, (top + 1) as f64, z as f64 + 0.5));
        assert_eq!(rotation, (shared.yaw, shared.pitch));
    }

    #[test]
    fn initial_placement_preserves_restored_pose_before_shared_spawn() {
        let mut world = column_world();
        let shared = crate::storage::SharedSpawn {
            dimension: "minecraft:the_nether".to_owned(),
            x: 900,
            y: 64,
            z: -700,
            yaw: 90.0,
            pitch: 30.0,
        };
        let restored = ((123.25, 72.0, -45.5), (-91.0, 17.25));
        assert_eq!(select_initial_player_placement(&mut world, &shared, Some(restored), 64).unwrap(), Some(restored));
        assert!(world.chunks.len() <= 1, "restored pose must bypass first-placement search");
    }

    #[test]
    fn initial_placement_rejects_when_shared_anchor_has_no_safe_column() {
        let mut world = column_world();
        let shared = crate::storage::SharedSpawn {
            dimension: "minecraft:overworld".to_owned(),
            x: 0,
            y: 64,
            z: 0,
            yaw: 0.0,
            pitch: 0.0,
        };
        assert_eq!(select_initial_player_placement(
            &mut world,
            &shared,
            None,
            0,
        ).unwrap(), None);
    }

    #[test]
    fn spawn_search_returns_none_when_no_safe_column_exists() {
        let mut world = column_world();
        world.set_block((0, MIN_Y, 0), STONE);
        assert_eq!(
            select_initial_player_placement(
                &mut world,
                &crate::storage::SharedSpawn::default(),
                None,
                0,
            ).unwrap(),
            None,
        );
    }

    #[test]
    fn spawn_column_predicate_rejects_blocked_or_fluid_feet_and_head() {
        let mut world = column_world();
        let top = crate::worldgen::SEA_LEVEL + 2;
        world.set_block((0, top, 0), STONE);
        assert!(is_safe_spawn_column(&world, 0, 0, top, STONE));

        world.set_block((0, top + 1, 0), STONE);
        assert!(!is_safe_spawn_column(&world, 0, 0, top, STONE));
        world.set_block((0, top + 1, 0), WATER);
        assert!(!is_safe_spawn_column(&world, 0, 0, top, STONE));

        world.set_block((0, top + 1, 0), AIR);
        world.set_block((0, top + 2, 0), STONE);
        assert!(!is_safe_spawn_column(&world, 0, 0, top, STONE));
        world.set_block((0, top + 2, 0), WATER);
        assert!(!is_safe_spawn_column(&world, 0, 0, top, STONE));
    }

    #[test]
    fn spawn_column_predicate_rejects_missing_or_non_full_support() {
        let mut world = column_world();
        let top = crate::worldgen::SEA_LEVEL + 2;
        world.set_block((0, top + 1, 0), AIR);
        world.set_block((0, top + 2, 0), AIR);
        assert!(!is_safe_spawn_column(&world, 0, 0, top, AIR));

        // A solid but non-whitelisted block is conservatively not accepted.
        let leaves = crate::worldgen::block_id("oak_leaves").unwrap();
        assert!(!is_safe_spawn_column(&world, 0, 0, top, leaves));
    }

    #[test]
    fn spawn_column_predicate_rejects_non_full_height_support() {
        let mut world = column_world();
        let top = crate::worldgen::SEA_LEVEL + 2;
        world.set_block((0, top + 1, 0), AIR);
        world.set_block((0, top + 2, 0), AIR);
        let mud = crate::worldgen::block_id("mud").unwrap();
        assert!(!crate::block_interaction::BlockWorld::is_spawn_support_block(mud));
        assert!(!is_safe_spawn_column(&world, 0, 0, top, mud));
    }
}

#[cfg(test)]
mod chunk_block_entity_tests {
    use super::chunk_block_entity_infos;
    use crate::{block_entities::ContainerKind, block_interaction::BlockWorld, chunk_packet::ChunkBlockEntityInfo, worldgen};

    #[test]
    fn chest_block_entities_are_sorted_and_filtered_by_negative_chunk() {
        let mut world = BlockWorld::new(42);
        let trapped = (-4, 66, -1);
        let chest = (-3, 66, -1);
        let adjacent = (-17, 66, -1);
        for (pos, name) in [
            (trapped, "trapped_chest"),
            (chest, "chest"),
            (adjacent, "trapped_chest"),
        ] {
            world.set_block(pos, worldgen::block_id(name).unwrap());
            world.block_entities.ensure_container(pos, ContainerKind::Chest);
        }

        assert_eq!(
            chunk_block_entity_infos(&world, -1, -1),
            vec![
                ChunkBlockEntityInfo { pos: trapped, type_id: crate::chunk_packet::BLOCK_ENTITY_TRAPPED_CHEST_TYPE },
                ChunkBlockEntityInfo { pos: chest, type_id: crate::chunk_packet::BLOCK_ENTITY_CHEST_TYPE },
            ]
        );
        assert_eq!(
            chunk_block_entity_infos(&world, -2, -1),
            vec![ChunkBlockEntityInfo {
                pos: adjacent,
                type_id: crate::chunk_packet::BLOCK_ENTITY_TRAPPED_CHEST_TYPE,
            }]
        );
        assert!(chunk_block_entity_infos(&world, 0, 0).is_empty());
    }
}
#[cfg(test)]
mod e153_player_entity_tests {
    use super::*;

    #[test]
    fn player_entities_are_added_removed_and_readded_per_view() {
        let mut world = crate::block_interaction::BlockWorld::new(153);
        for key in [10u64, 20] {
            world.register_broadcast_listener(key);
            world.register_player_name(key, if key == 10 { "First" } else { "Second" });
            world.player_uuids.insert(key, [key as u8; 16]);
            world.join_player_entity(key);
            world.set_player_chunk_view(key, (0, 0));
        }
        let first = world.player_entity_ids[&10];
        let second = world.player_entity_ids[&20];
        assert_ne!(first, second);
        world.set_player_pos(10, (8.0, 64.0, 8.0));
        world.set_player_pos(20, (10.0, 64.0, 8.0));

        queue_entity_tracking(&mut world, 10);
        let packets = world.take_broadcast(10);
        assert!(packets.iter().any(|(id, _)| *id == CB_PLAYER_INFO_UPDATE));
        let added = packets.iter().find(|(id, _)| *id == CB_ADD_ENTITY).unwrap();
        let mut off = 0;
        assert_eq!(p::read_varint(&added.1, &mut off), second);
        assert!(!world.is_entity_seen_by(first, 10));
        assert!(world.is_entity_seen_by(second, 10));

        queue_entity_tracking(&mut world, 20);
        let packets = world.take_broadcast(20);
        let added = packets.iter().find(|(id, _)| *id == CB_ADD_ENTITY).unwrap();
        let mut off = 0;
        assert_eq!(p::read_varint(&added.1, &mut off), first);

        world.set_player_pos(10, (1000.0, 64.0, 1000.0));
        queue_entity_tracking(&mut world, 20);
        let packets = world.take_broadcast(20);
        let removed = packets.iter().find(|(id, _)| *id == CB_REMOVE_ENTITIES).unwrap();
        let mut off = 0;
        assert_eq!(p::read_varint(&removed.1, &mut off), 1);
        assert_eq!(p::read_varint(&removed.1, &mut off), first);
        assert!(!world.is_entity_seen_by(first, 20));

        world.set_player_pos(10, (8.0, 64.0, 8.0));
        queue_entity_tracking(&mut world, 20);
        let packets = world.take_broadcast(20);
        let added = packets.iter().find(|(id, _)| *id == CB_ADD_ENTITY).unwrap();
        let mut off = 0;
        assert_eq!(p::read_varint(&added.1, &mut off), first);
        assert!(world.is_entity_seen_by(first, 20));
    }

    #[test]
    fn entity_pairing_replays_villager_health_profession_and_saddle() {
        let mut world = crate::block_interaction::BlockWorld::new(154);
        let viewer = 10u64;
        world.register_broadcast_listener(viewer);
        world.set_player_pos(viewer, (0.5, 64.0, 0.5));
        world.set_player_chunk_view(viewer, (0, 0));
        let entity_type = crate::entity_types::ENTITY_TYPES.id_of("villager").unwrap() as u32;
        let category = crate::entity_types::ENTITY_TYPES.by_id(entity_type as usize).unwrap().category;
        let id = world.take_entity_id();
        world.mobs.insert(id, crate::mob_spawn::Mob {
            id, entity_type, category, x: 2.0, y: 64.0, z: 2.0, age: 0,
        });
        let mut vitals = crate::vitals::Vitals::default();
        vitals.health = 7.5;
        world.mob_vitals.insert(id, vitals);
        world.villager_professions.insert(id, "librarian");
        let saddle = crate::items::ItemRegistry::builtin().get("saddle").unwrap().id as u32;
        world.set_entity_equipment(id, 7, crate::inventory::Stack::of(saddle, 1));

        queue_entity_tracking(&mut world, viewer);
        let packets = world.take_broadcast(viewer);
        let metadata = packets.iter().find(|(pid, payload)|
            *pid == CB_SET_ENTITY_DATA && !payload.is_empty()).unwrap();
        let expected = crate::e127::encode_metadata(id, &[
            (crate::e127::DATA_HEALTH_ID, crate::e127::SER_FLOAT, 7.5f32.to_be_bytes().to_vec()),
            (crate::e127::DATA_VILLAGER_DATA, crate::e127::SER_VILLAGER_DATA,
                crate::e127::villager_data_value(
                    crate::e127::VILLAGER_TYPE_PLAINS,
                    crate::e127::profession_id("librarian"), 1,
                )),
        ]);
        assert_eq!(metadata.1, expected);
        let equipment = packets.iter().find(|(pid, _)| *pid == CB_SET_EQUIPMENT).unwrap();
        let mut expected_equipment = Vec::new();
        p::write_varint(&mut expected_equipment, id);
        expected_equipment.push(7); // EquipmentSlot.SADDLE (26.3)
        crate::inventory::write_stack(&mut expected_equipment,
            &crate::inventory::Stack::of(saddle, 1));
        assert_eq!(equipment.1, expected_equipment);
    }

    #[test]
    fn item_entities_use_the_registered_six_chunk_tracking_range() {
        let item_type = crate::block_interaction::item_entity_type_id();
        let kind = crate::entity_types::ENTITY_TYPES.by_id(item_type as usize).unwrap();
        assert_eq!(kind.path, "item");
        assert_eq!(kind.client_tracking_range, 6);
        assert_eq!(entity_range(item_type), 96.0);
        assert_eq!(kind.update_interval, 20);
    }

    #[test]
    fn player_pairing_obeys_spectator_broadcast_filter() {
        let mut world = crate::block_interaction::BlockWorld::new(155);
        for key in [10u64, 20] {
            world.join_vitals(key);
            world.register_player_name(key, "Spectator");
            world.join_player_entity(key);
        }
        let spectator_id = world.player_entity_ids[&10];
        let target_id = world.player_entity_ids[&20];
        world.set_player_game_mode(10, crate::vitals::GameMode::Spectator);
        world.player_camera_entities.insert(10, target_id);
        assert!(world.player_entity_broadcast_to(target_id, 10));
        assert!(!world.player_entity_broadcast_to(spectator_id, 10));
        assert!(!world.player_entity_broadcast_to(spectator_id, 20));
        world.set_player_game_mode(20, crate::vitals::GameMode::Spectator);
        assert!(world.player_entity_broadcast_to(target_id, 10));
    }
}


/// S1 (E55): translate interaction effects into game-phase packets.
///
/// E147: 世界可见的效果（方块更新、破坏进度、破坏粒子、方块音效、掉落物）
/// 改走世界广播队列，对齐 vanilla 的三条广播路径：
///  - `Level.sendBlockUpdated` → 所有跟踪该位置的玩家（含发起者）；
///  - `ServerLevel.destroyBlockProgress` → 32 格内、排除破坏者；
///  - `ServerLevel.levelEvent` / `playSeededSound` →
///    `PlayerList.broadcast(except, ..., range)`（64 格 / `SoundEvent#getRange`），
///    排除动作发起者。`Ack`（CB 5）仍是 per-player。
async fn send_effects(
    conn: &mut GameConnection,
    state: &Arc<ServerState>,
    player_key: u64,
    effects: &[crate::block_interaction::Effect],
) {
    use crate::block_interaction::{
        encode_block_changed_ack, encode_block_destruction, encode_block_update,
        encode_item_entity_add, item_entity_type_id, item_id_of, Effect,
        CB_ADD_ENTITY, CB_BLOCK_CHANGED_ACK, CB_BLOCK_DESTRUCTION, CB_BLOCK_UPDATE,
        CB_SET_ENTITY_DATA,
    };
    for e in effects {
        match e {
            Effect::BlockUpdate { pos, block_id } => {
                // vanilla `sendBlockUpdated` → 所有跟踪该 chunk 的玩家。
                let payload = encode_block_update(*pos, *block_id);
                let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                world.broadcast_block(CB_BLOCK_UPDATE, payload, *pos);
            }
            Effect::Ack { sequence } => {
                let _ = conn.write_packet_plain(CB_BLOCK_CHANGED_ACK, &encode_block_changed_ack(*sequence)).await;
            }
            Effect::Destruction { breaker_id, pos, progress } => {
                // `ServerLevel.destroyBlockProgress`: 32 格内、排除破坏者。
                let payload = encode_block_destruction(*breaker_id, *pos, *progress);
                let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                world.broadcast_entity_except(
                    CB_BLOCK_DESTRUCTION,
                    payload,
                    (pos.0 as f64, pos.1 as f64, pos.2 as f64),
                    32.0,
                    Some(player_key),
                );
            }
            Effect::SpawnItem { entity_id, pos, item, count, components } => {
                let Some(item_id) = item_id_of(item) else { continue };
                // 掉落实体：item 的 tracking range（10 区块 = 160 格）。
                let add = encode_item_entity_add(*entity_id, pos.0, pos.1, pos.2);
                let stack = crate::inventory::Stack::with_patch(item_id as u32, *count, components.clone());
                let data = crate::block_interaction::encode_item_entity_stack(*entity_id, &stack);
                let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                let range = entity_range(item_entity_type_id());
                world.broadcast_entity(CB_ADD_ENTITY, add, *pos, range);
                world.broadcast_entity(CB_SET_ENTITY_DATA, data, *pos, range);
            }
            Effect::LevelEvent { event, pos, data } => {
                // E109: CB 47 (2001 = block break particles + client-side sound).
                // E147: vanilla `levelEvent` → 64 格内、排除发起者。
                let payload =
                    crate::game_packets_extra::encode_level_event(*event, *pos, *data, false);
                let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                world.broadcast_entity_except(
                    crate::game_packets_data::CB_LEVEL_EVENT,
                    payload,
                    (pos.0 as f64, pos.1 as f64, pos.2 as f64),
                    64.0,
                    Some(player_key),
                );
            }
            Effect::Sound { sound, pos, volume, pitch, seed } => {
                // E109: CB 119 positioned sound, SoundSource BLOCKS (ordinal 4).
                let Some(wire_id) = crate::sound_particle::sound_holder_wire_id(sound) else {
                    continue;
                };
                // `SoundEvent#getRange(volume)`: volume > 1 ? 16*volume : 16。
                let range = if *volume > 1.0 { 16.0 * volume } else { 16.0 };
                let payload =
                    crate::game_packets_extra::encode_sound(wire_id, 4, *pos, *volume, *pitch, *seed);
                let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                world.broadcast_entity_except(
                    crate::game_packets_data::CB_SOUND,
                    payload,
                    *pos,
                    range as f64,
                    Some(player_key),
                );
            }
        }
    }
}

/// Dispatch a serverbound `move_player_*` packet (serverbound ids 26–29) to
/// the L5 decoders. Also validates the Native invalid-value contract; position
/// (absent for rot-only/status-only) and rotation (absent for pos-only) remain
/// independently optional, and E74 consumes yaw for CB 40's `hurtDir`.
fn decode_move_player(
    id: u32,
    payload: &[u8],
) -> Result<crate::movement_packets::MovePlayerReport, crate::movement_packets::MovePlayerDecodeError> {
    crate::movement_packets::decode_move_player_checked(id, payload)
}

async fn read_one(conn: &mut GameConnection) -> Result<Option<(u32, Vec<u8>)>, std::io::Error> {
    if conn.play_packets.is_some() {
        if let Some(failure) = conn.play_reader_failure.as_ref()
            .and_then(|failure| failure.borrow().clone())
        {
            let kind = if failure == "disconnect.exceeded_packet_rate" {
                std::io::ErrorKind::PermissionDenied
            } else {
                std::io::ErrorKind::InvalidData
            };
            return Err(std::io::Error::new(kind, failure));
        }
        let packets = conn.play_packets.as_mut().expect("play receiver checked");
        let failure = conn.play_reader_failure.as_mut().expect("play failure watcher checked");
        tokio::select! {
            biased;
            changed = failure.changed() => {
                if changed.is_ok() {
                    if let Some(message) = failure.borrow().clone() {
                        let kind = if message == "disconnect.exceeded_packet_rate" {
                            std::io::ErrorKind::PermissionDenied
                        } else {
                            std::io::ErrorKind::InvalidData
                        };
                        return Err(std::io::Error::new(kind, message));
                    }
                }
                Ok(packets.recv().await.map(QueuedPlayPacket::into_packet))
            }
            packet = packets.recv() => Ok(packet.map(QueuedPlayPacket::into_packet)),
        }
    } else if conn.enc.is_some() {
        conn.read_packet_encrypted().await
    } else {
        conn.read_packet_plain().await
    }
}


/// Send an encrypted login-disconnect (id 0x00) with a translatable reason key.
async fn disconnect_encrypted(
    conn: &mut GameConnection,
    reason: &str,
) -> Result<(), std::io::Error> {
    let mut body = Vec::new();
    p::write_string(&mut body, &crate::chat::Component::translatable(reason).to_json_string());
    conn.write_packet_plain(0, &body).await
}

/// Build the `ClientboundRecipeBookAddPacket.Entry` for a cooking recipe.
fn cooking_recipe_book_entry(
    recipe: &crate::crafting_data::CookingRecipe,
    id: u32,
    highlight: bool,
) -> (u32, crate::game_packets_extra::RecipeBookEntryWire, u32) {
    use crate::game_packets_extra::{RecipeBookEntryWire, RecipeDisplayWire};
    let station_name = match recipe.kind {
        1 => "blast_furnace",
        2 => "smoker",
        3 => "campfire",
        _ => "furnace",
    };
    let category = match recipe.kind {
        1 => crate::game_packets_extra::RCAT_BLAST_MISC,
        2 => crate::game_packets_extra::RCAT_SMOKER_FOOD,
        3 => crate::game_packets_extra::RCAT_CAMPFIRE,
        _ => crate::game_packets_extra::RCAT_FURNACE_MISC,
    };
    let ingredient = crate::crafting_data::CELL_SETS[recipe.ingredient as usize][0] as u32;
    let station = crate::items::item_registry().id_of(station_name).unwrap_or(0) as u32;
    (
        id,
        RecipeBookEntryWire {
            display: RecipeDisplayWire::Furnace {
                ingredient: (ingredient, 1),
                result: (recipe.result, recipe.count),
                station,
                duration: recipe.cooking_time,
                experience: recipe.experience,
            },
            notification: true,
            highlight,
        },
        category,
    )
}

fn encode_cooking_recipe_book_state(
    known: &std::collections::BTreeSet<String>,
    highlighted: &std::collections::BTreeSet<String>,
) -> Vec<u8> {
    let base_id = (crate::crafting_data::SHAPED.len()
        + crate::crafting_data::SHAPELESS.len()) as u32;
    let mut entries = Vec::new();
    for (index, recipe) in crate::crafting_data::COOKING.iter().enumerate() {
        if !known.contains(recipe.id) {
            continue;
        }
        let (id, mut entry, category) = cooking_recipe_book_entry(
            recipe,
            base_id + index as u32,
            highlighted.contains(recipe.id),
        );
        entry.notification = false;
        entries.push((id, entry, category));
    }
    let refs: Vec<(u32, &crate::game_packets_extra::RecipeBookEntryWire, u32)> = entries
        .iter()
        .map(|(id, entry, category)| (*id, entry, *category))
        .collect();
    crate::game_packets_extra::encode_recipe_book_add(&refs, true)
}

fn encode_cooking_recipe_awards(recipe_ids: &[&'static str]) -> Vec<u8> {
    let base_id = (crate::crafting_data::SHAPED.len()
        + crate::crafting_data::SHAPELESS.len()) as u32;
    let mut entries = Vec::with_capacity(recipe_ids.len());
    for recipe_id in recipe_ids {
        let Some((index, recipe)) = crate::crafting_data::COOKING
            .iter()
            .enumerate()
            .find(|(_, recipe)| recipe.id == *recipe_id)
        else {
            continue;
        };
        entries.push(cooking_recipe_book_entry(recipe, base_id + index as u32, true));
    }
    let refs: Vec<(u32, &crate::game_packets_extra::RecipeBookEntryWire, u32)> = entries
        .iter()
        .map(|(id, entry, category)| (*id, entry, *category))
        .collect();
    crate::game_packets_extra::encode_recipe_book_add(&refs, false)
}

/// Route chat only to recipients whose negotiated visibility accepts it.
fn queue_chat_packet(world: &mut crate::block_interaction::BlockWorld,
                     packet_id: u32, payload: Vec<u8>, system: bool) {
    let recipients: Vec<_> = world.player_names.keys().copied().filter(|key| {
        let visibility = world.client_information.get(key).map_or(0, |info| info.chat_visibility);
        visibility == 0 || (system && visibility == 1)
    }).collect();
    for key in recipients { world.send_to(key, packet_id, payload.clone()); }
}

#[derive(Clone, Copy)]
enum CommandSource<'a> {
    Player { uuid: [u8; 16], name: &'a str },
    LocalHost { uuid: [u8; 16], name: &'a str },
    Trusted,
}

fn player_command_allowed(operator_level: Option<u8>, command: &str) -> bool {
    let Some(root) = command.split_whitespace().next() else { return true };
    let Some(required) = crate::commands::COMMANDS.required_level(root) else {
        // Internal probe commands are not part of the player command tree.
        // Only registered roots have an audited player permission requirement.
        return false;
    };
    // `Player` is the census marker for no root LEVEL_* requirement. Exact
    // permission atoms/nested predicates remain outside this root-level slice.
    required == crate::commands::PermissionLevel::Player
        || operator_level.unwrap_or(0) >= required as u8
}

fn session_command_tree(operator_level: Option<u8>) -> Vec<u8> {
    let names: Vec<_> = crate::commands::COMMANDS.iter()
        .filter(|command| player_command_allowed(operator_level, command.name))
        .map(|command| command.name).collect();
    crate::game_packets_extra::encode_session_commands(&names)
}

fn player_command_suggestions(
    world: &crate::block_interaction::BlockWorld, player: &str, level: Option<u8>, command: &str,
) -> (usize, usize, Vec<String>) {
    let start = command.char_indices().rev().find(|(_, ch)| ch.is_whitespace())
        .map_or(0, |(index, ch)| index + ch.len_utf8());
    let mut token_start = start;
    let mut prefix = &command[start..];
    if start == 0 && prefix.starts_with('/') { token_start += 1; prefix = &prefix[1..]; }
    let preceding = command[..start].trim_start_matches('/').split_whitespace().collect::<Vec<_>>();
    let mut candidates: Vec<String> = match preceding.as_slice() {
        [] => crate::commands::COMMANDS.iter().filter(|item| player_command_allowed(level, item.name))
            .map(|item| item.name.to_owned()).collect(),
        ["trigger"] => world.scoreboard.objectives.iter()
            .filter(|(name, criterion)| criterion.as_str() == "trigger" && world.scoreboard.score_locked(player, name) == Some(false))
            .map(|(name, _)| name.clone()).collect(),
        ["trigger", _] => vec!["add".into(), "set".into()],
        ["scoreboard"] if player_command_allowed(level, "scoreboard") => vec!["objectives".into(), "players".into()],
        ["scoreboard", "objectives"] if player_command_allowed(level, "scoreboard") => ["add", "list", "remove", "setdisplay"].iter().map(|s| (*s).into()).collect(),
        ["scoreboard", "players"] if player_command_allowed(level, "scoreboard") => ["set", "add", "remove", "get", "reset", "enable", "operation"].iter().map(|s| (*s).into()).collect(),
        ["scoreboard", "objectives", "remove"] if player_command_allowed(level, "scoreboard") => world.scoreboard.objectives.keys().cloned().collect(),
        ["scoreboard", "players", "get" | "set" | "add" | "remove" | "reset" | "enable", _] if player_command_allowed(level, "scoreboard") => world.scoreboard.objectives.keys().cloned().collect(),
        ["team"] if player_command_allowed(level, "team") => ["add", "remove", "join", "leave", "modify"].iter().map(|s| (*s).into()).collect(),
        ["team", "join" | "remove" | "modify"] if player_command_allowed(level, "team") => world.scoreboard.teams.keys().cloned().collect(),
        _ => Vec::new(),
    };
    candidates.retain(|candidate| candidate.starts_with(prefix));
    candidates.sort(); candidates.dedup(); candidates.truncate(64);
    (command[..token_start].encode_utf16().count(), prefix.encode_utf16().count(), candidates)
}

/// CB 44 `initialize_border` 的负载：来自世界真实的边界状态。
///
/// 原版 `ClientboundInitializeBorderPacket(WorldBorder)` 的字段语义是
/// `oldSize = border.getSize()`（**当前**尺寸）、`newSize = border.getLerpTarget()`
/// （插值目标，静态时等于当前尺寸）、`lerpTime = border.getLerpTime()`（剩余）。
fn border_initialize_payload(world: &crate::block_interaction::BlockWorld) -> Vec<u8> {
    let extent = world.border_extent;
    let remaining = (extent.lerp_end - world.clock.game_time).max(0);
    let lerp_target = if extent.is_lerping() {
        extent.to
    } else {
        extent.size
    };
    crate::game_packets_extra::encode_initialize_border(
        (world.border.center_x, world.border.center_z),
        extent.size,
        lerp_target,
        remaining,
        crate::world_border_saved_data::ABSOLUTE_MAX_WORLD_SIZE as u32,
        world.border.warning_blocks.max(0) as u32,
        world.border.warning_time.max(0) as u32,
    )
}

/// 原生 `WorldBorder` 是碰撞体（`Entity#collectCollidersIgnoringWorldBorder`
/// 在实体靠近边界时把 `WorldBorder#getCollisionShape` 加入碰撞列表），实体因此
/// 无法站到边界外。服务端在认可移动时对权威位置执行同一约束，下一条 teleport
/// intent 会把修正后的位置发给客户端。
fn clamp_accepted_position_to_border(
    world: &crate::block_interaction::BlockWorld,
    position: Vec3,
) -> Vec3 {
    let (x, _, z) = world.border_clamp_position(position.x, position.y, position.z);
    Vec3::new(x, position.y, z)
}

/// CB 40 `game_rule_values` 的负载：把固定的注册表默认表用世界实际存储的
/// 规则值覆盖（未在默认表里的规则追加在后），与原生
/// `GameRules#availableRules` + `rule.serialize(gameRules.get(rule))`
/// 的语义一致。返回负载与其条目数。`gamerules_sync` 调试命令与
/// SB 12 `REQUEST_GAMERULE_VALUES` 共用这一份构造。
fn game_rule_values_payload(
    world: &crate::block_interaction::BlockWorld,
) -> (Vec<u8>, usize) {
    let mut rules: Vec<(String, String)> = crate::game_rule_data::GAME_RULE_DEFAULTS
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    for (key, value) in world.game_rules.entries() {
        if let Some(slot) = rules.iter_mut().find(|(k, _)| *k == key) {
            slot.1 = value.as_wire_string();
        } else {
            rules.push((key, value.as_wire_string()));
        }
    }
    let borrowed: Vec<(&str, &str)> =
        rules.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let payload = crate::game_packets_extra::encode_game_rule_values(&borrowed);
    (payload, rules.len())
}

fn dispatch_command(
    state: &Arc<ServerState>,
    source: CommandSource<'_>,
    command: &str,
) -> Option<String> {
    let player = match source {
        CommandSource::Trusted => None,
        CommandSource::Player { uuid, name } | CommandSource::LocalHost { uuid, name } => {
            let level = if matches!(source, CommandSource::LocalHost { .. }) { Some(4) }
                else { state.player_operator_level(&uuid) };
            if !player_command_allowed(level, command) {
                return Some("You do not have permission to use this command".to_owned());
            }
            Some((uuid, name))
        }
    };

    // Stop is the drain's linearization point and must not hold a shared
    // command guard while waiting for the exclusive gate in begin_draining.
    if is_stop_command(command) {
        if player.is_some() {
            // Count the player request under the shared guard, then release it
            // before begin_draining obtains the exclusive command gate.
            let _command_guard = match state.try_command_guard() {
                Ok(guard) => guard,
                Err(crate::session::AdmissionFailure::ServerStopping) => {
                    return Some("Server is stopping; commands are unavailable until the final save succeeds".into());
                }
                Err(_) => return Some("Command admission failed".into()),
            };
            state.world.lock().unwrap_or_else(|error| error.into_inner())
                .session_counters.chat_commands_executed += 1;
        }
        if state.is_draining() {
            return Some("Server is stopping; commands are unavailable until the final save succeeds".into());
        }
        state.begin_draining();
        state.stop_requested.store(true, std::sync::atomic::Ordering::SeqCst);
        return Some("Stopping the server after draining connected players".into());
    }

    // Hold this for the complete command, including world waits/mutations.
    // This makes begin_draining wait for every command that passed admission.
    let _command_guard = match state.try_command_guard() {
        Ok(guard) => guard,
        Err(crate::session::AdmissionFailure::ServerStopping) => {
            return Some("Server is stopping; commands are unavailable until the final save succeeds".into());
        }
        Err(_) => return Some("Command admission failed".into()),
    };

    if player.is_some() {
        state.world.lock().unwrap_or_else(|error| error.into_inner())
            .session_counters.chat_commands_executed += 1;
    }

    if command.split_whitespace().next() == Some("gamemode") {
        let parts = command.split_whitespace().skip(1).collect::<Vec<_>>();
        return Some(gamemode_command(state, player.map(|(uuid, _)| uuid), &parts));
    }
    if matches!(command.split_whitespace().next(), Some("tp" | "teleport")) {
        let parts = command.split_whitespace().skip(1).collect::<Vec<_>>();
        return Some(teleport_command(state, player.map(|(uuid, _)| uuid), &parts));
    }
    if command.split_whitespace().next() == Some("give") {
        let parts = command.split_whitespace().skip(1).collect::<Vec<_>>();
        // Keep the historical console probe syntax while routing standard
        // target-first commands and every player command through the real path.
        let legacy_console = player.is_none() && (parts.len() == 1
            || (parts.len() == 2 && parts[1].parse::<u32>().is_ok()));
        if !legacy_console {
            return Some(give_command(state, player.map(|(uuid, _)| uuid), &parts));
        }
    }

    match player {
        None => Some(run_command_unchecked(state, command)),
        Some((_uuid, name)) if command.split_whitespace().next() == Some("trigger") => {
            let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
            let parts: Vec<_> = command.split_whitespace().skip(1).collect();
            Some(trigger_command(&mut world, name, &parts))
        }
        Some((_uuid, name)) if command.split_whitespace().next() == Some("say") => {
            let message = command.trim_start().strip_prefix("say").unwrap().trim();
            if message.is_empty() {
                return Some("Usage: say <message>".to_owned());
            }
            let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
            queue_chat_packet(
                &mut world,
                CB_DISGUISED_CHAT,
                crate::chat_input::encode_announcement(message, name),
                true,
            );
            None
        }
        Some(_) => Some(run_command_unchecked(state, command)),
    }
}

fn gamemode_command(state: &Arc<ServerState>, source: Option<[u8; 16]>, parts: &[&str]) -> String {
    use crate::vitals::GameMode;
    let mode = match parts.first().copied() {
        Some("survival") => GameMode::Survival,
        Some("creative") => GameMode::Creative,
        Some("adventure") => GameMode::Adventure,
        Some("spectator") => GameMode::Spectator,
        _ => return "Usage: gamemode <survival|creative|adventure|spectator> [player|@s|@a|@p]".into(),
    };
    if parts.len() > 2 { return "Too many arguments".into(); }
    let mut world = state.world.lock().unwrap_or_else(|error| error.into_inner());
    let targets = match resolve_command_players(&world, source, parts.get(1).copied().unwrap_or("@s")) {
        Ok(targets) => targets, Err(error) => return error,
    };
    let mut changed = 0;
    for key in targets {
        if world.player_vitals(key).is_some_and(|vitals| vitals.game_mode != mode) {
            world.set_player_game_mode(key, mode);
            changed += 1;
        }
    }
    if changed == 0 { "No players changed game mode".into() }
    else { format!("Set game mode to {} for {changed} player(s)", mode.name()) }
}

fn teleport_coordinate(text: &str, origin: Option<f64>, center: bool) -> Option<(f64, bool)> {
    let (number, relative) = match text.strip_prefix('~') { Some(rest) => (rest, true), None => (text, false) };
    if number.is_empty() && !relative { return None; }
    if !number.bytes().all(|ch| ch.is_ascii_digit() || ch == b'-' || ch == b'.') { return None; }
    let value = if number.is_empty() { 0.0 } else { number.parse::<f64>().ok()? };
    let value = if relative { origin? + value }
        else { value + if center && !number.contains('.') { 0.5 } else { 0.0 } };
    value.is_finite().then_some((value, relative))
}

fn teleport_local_coordinates(parts: &[&str], origin: (f64, f64, f64), rotation: (f32, f32)) -> Option<(f64, f64, f64)> {
    if parts.len() != 3 { return None; }
    let mut values = [0.0; 3];
    for (index, text) in parts.iter().enumerate() {
        let number = text.strip_prefix('^')?;
        if !number.bytes().all(|ch| ch.is_ascii_digit() || ch == b'-' || ch == b'.') { return None; }
        values[index] = if number.is_empty() { 0.0 } else { number.parse::<f64>().ok()? };
        if !values[index].is_finite() { return None; }
    }
    use component_core::minecraft_math::{cos, sin};
    let yaw = f64::from((rotation.0 + 90.0) * 0.017453292_f32);
    let pitch = f64::from(-rotation.1 * 0.017453292_f32);
    let pitch_up = f64::from((-rotation.1 + 90.0) * 0.017453292_f32);
    let (yc, ys, xc, xs, uc, us) = (cos(yaw), sin(yaw), cos(pitch), sin(pitch), cos(pitch_up), sin(pitch_up));
    let forward = [f64::from(yc * xc), f64::from(xs), f64::from(ys * xc)];
    let up = [f64::from(yc * uc), f64::from(us), f64::from(ys * uc)];
    let left = [forward[2] * up[1] - forward[1] * up[2],
        forward[0] * up[2] - forward[2] * up[0], forward[1] * up[0] - forward[0] * up[1]];
    let mut result = [origin.0, origin.1, origin.2];
    for axis in 0..3 { result[axis] += forward[axis] * values[2] + up[axis] * values[1] + left[axis] * values[0]; }
    result.iter().all(|value| value.is_finite()).then_some((result[0], result[1], result[2]))
}

fn wrap_command_angle(value: f64) -> Option<f32> {
    let value = value as f32;
    if !value.is_finite() { return None; }
    let mut wrapped = value % 360.0;
    if wrapped >= 180.0 { wrapped -= 360.0; }
    if wrapped < -180.0 { wrapped += 360.0; }
    Some(wrapped)
}

fn teleport_command(state: &Arc<ServerState>, source: Option<[u8; 16]>, parts: &[&str]) -> String {
    let (target_spec, destination) = match parts.len() {
        1 | 3 => ("@s", parts),
        2 | 4 | 6 => (parts[0], &parts[1..]),
        _ => return "Usage: tp [targets] <player|x y z [yaw pitch]>".into(),
    };
    let mut world = state.world.lock().unwrap_or_else(|error| error.into_inner());
    let targets = match resolve_command_players(&world, source, target_spec) {
        Ok(targets) => targets, Err(error) => return error,
    };
    let source_key = source.and_then(|uuid| world.player_uuids.iter()
        .find_map(|(&key, &candidate)| (candidate == uuid).then_some(key)));
    let source_pos = source_key.and_then(|key| world.players.get(&key).copied());
    let source_rotation = source_key.and_then(|key| world.player_rot.get(&key).copied()).unwrap_or((0.0, 0.0));
    let (target, relative_x, relative_z, rotation) = if destination.len() == 1 {
        let matches = match resolve_command_players(&world, source, destination[0]) {
            Ok(matches) => matches, Err(error) => return error,
        };
        if matches.len() != 1 { return "Destination must select one player".into(); }
        let Some(pos) = world.players.get(&matches[0]).copied() else { return "Destination position unavailable".into() };
        (pos, false, false, Some(world.player_rot.get(&matches[0]).copied().unwrap_or((0.0, 0.0))))
    } else {
        let (pos, rx, rz) = if destination[0].starts_with('^') {
            let Some(origin) = source_pos else { return "Local coordinates require a player source".into() };
            let Some(pos) = teleport_local_coordinates(&destination[..3], origin, source_rotation) else { return "Invalid local coordinates".into() };
            (pos, true, true)
        } else {
            let Some((x, rx)) = teleport_coordinate(destination[0], source_pos.map(|p| p.0), true) else { return "Invalid x coordinate".into() };
            let Some((y, _)) = teleport_coordinate(destination[1], source_pos.map(|p| p.1), false) else { return "Invalid y coordinate".into() };
            let Some((z, rz)) = teleport_coordinate(destination[2], source_pos.map(|p| p.2), true) else { return "Invalid z coordinate".into() };
            ((x, y, z), rx, rz)
        };
        let rotation = if destination.len() == 5 {
            let Some((yaw, _)) = teleport_coordinate(destination[3], source.map(|_| f64::from(source_rotation.0)), false) else { return "Invalid yaw".into() };
            let Some((pitch, _)) = teleport_coordinate(destination[4], source.map(|_| f64::from(source_rotation.1)), false) else { return "Invalid pitch".into() };
            let Some(yaw) = wrap_command_angle(yaw) else { return "Invalid yaw".into() };
            let Some(pitch) = wrap_command_angle(pitch) else { return "Invalid pitch".into() };
            Some((yaw, pitch))
        } else { None };
        (pos, rx, rz, rotation)
    };
    if !(-30_000_000.0..30_000_000.0).contains(&target.0.floor())
        || !(-20_000_000.0..20_000_000.0).contains(&target.1.floor())
        || !(-30_000_000.0..30_000_000.0).contains(&target.2.floor()) {
        return "Teleport position is outside the world".into();
    }
    if targets.iter().any(|key| !world.players.contains_key(key) || !world.player_entity_ids.contains_key(key)) {
        return "Target position unavailable".into();
    }
    for key in &targets { world.queue_command_teleport(*key, target, relative_x, relative_z, rotation); }
    format!("Teleported {} player(s) to {:.2} {:.2} {:.2}", targets.len(), target.0, target.1, target.2)
}

fn resolve_command_players(world: &crate::block_interaction::BlockWorld, source: Option<[u8; 16]>, target: &str) -> Result<Vec<u64>, String> {
    let source_key = source.and_then(|uuid| world.player_uuids.iter()
        .find_map(|(&key, &candidate)| (candidate == uuid
            && world.player_names.contains_key(&key) && world.inventories.contains_key(&key)).then_some(key)));
    let online = world.player_names.iter()
        .filter(|(key, _)| world.inventories.contains_key(key))
        .map(|(&key, name)| (key, name.clone())).collect::<Vec<_>>();
    // `EntitySelectorParser`: `@s` is the executing entity and ignores every
    // other match, so it is resolved directly.
    let selector = crate::selectors::Selector::parse(target)?;
    if selector.kind == crate::selectors::SelectorKind::SelfEntity && selector.name.is_none() {
        return source_key.map(|key| vec![key]).ok_or_else(|| "No matching player".into());
    }
    let origin = source_key.and_then(|key| world.players.get(&key).copied())
        .unwrap_or((0.0, 64.0, 0.0));
    let mut candidates: Vec<crate::selectors::SelectorCandidate> = online.iter()
        .map(|(key, name)| crate::selectors::SelectorCandidate {
            key: *key,
            name: name.clone(),
            gamemode: world.player_vitals(*key).map(|vitals| match vitals.game_mode {
                crate::vitals::GameMode::Survival => crate::selectors::GamemodeFilter::Survival,
                crate::vitals::GameMode::Creative => crate::selectors::GamemodeFilter::Creative,
                crate::vitals::GameMode::Adventure => crate::selectors::GamemodeFilter::Adventure,
                crate::vitals::GameMode::Spectator => crate::selectors::GamemodeFilter::Spectator,
            }),
            position: world.players.get(key).copied().unwrap_or((0.0, 64.0, 0.0)),
            rotation: world.player_rot.get(key).map(|(yaw, pitch)| {
                (f64::from(*yaw), f64::from(*pitch))
            }).unwrap_or((0.0, 0.0)),
            entity_type: "minecraft:player".into(),
            tags: Vec::new(),
            // `EntitySelectorOptions.team` reads `Team.getName` through the
            // scoreboard; `level` reads the experience level.
            team: world.player_names.get(key)
                .and_then(|name| world.scoreboard.team_of(name))
                .map(str::to_string),
            level: world.player_vitals(*key).map_or(0, |vitals| vitals.xp_level),
        })
        .collect();
    // `@e` must not enter this player-keyed resolver: its ids are mob entity ids,
    // and every caller here treats the result as a player key, so a numeric
    // collision would mutate a real player. Non-player entities are exposed
    // through `resolve_command_entities` instead.
    if selector.kind == crate::selectors::SelectorKind::AllEntities {
        return Err("Use an entity-targeting command for @e".into());
    }
    let targets = crate::selectors::resolve(&selector, &candidates, origin);
    if targets.is_empty() { Err("No matching player".into()) } else { Ok(targets) }

}

/// A resolved command target that remembers whether it names a player runtime
/// key or a mob entity id, so callers never confuse the two id spaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandEntity {
    Player(u64),
    Mob(u32),
}

/// `EntitySelector.findEntities` over players **and** the Overworld mob runtime.
/// Unlike `resolve_command_players`, the result carries its id space.
pub(crate) fn resolve_command_entities(
    world: &crate::block_interaction::BlockWorld,
    source: Option<[u8; 16]>,
    target: &str,
) -> Result<Vec<CommandEntity>, String> {
    let selector = crate::selectors::Selector::parse(target)?;
    let source_key = source.and_then(|uuid| world.player_uuids.iter()
        .find_map(|(&key, &candidate)| (candidate == uuid
            && world.player_names.contains_key(&key) && world.inventories.contains_key(&key)).then_some(key)));
    if selector.kind == crate::selectors::SelectorKind::SelfEntity && selector.name.is_none() {
        return source_key.map(|key| vec![CommandEntity::Player(key)])
            .ok_or_else(|| "No matching entity".into());
    }
    let origin = source_key.and_then(|key| world.players.get(&key).copied())
        .unwrap_or((0.0, 64.0, 0.0));
    // Only the Overworld runtime is addressable here; a non-Overworld executor
    // sees its own dimension's players but not the shared Overworld mob map.
    let over_world = source_key.map(|key| world.player_dimension(key))
        .is_none_or(|dimension| dimension == crate::storage::DimensionKey::Overworld);
    let mut candidates: Vec<crate::selectors::SelectorCandidate> = Vec::new();
    for (&key, name) in &world.player_names {
        if !world.inventories.contains_key(&key) { continue; }
        candidates.push(crate::selectors::SelectorCandidate {
            key,
            name: name.clone(),
            gamemode: world.player_vitals(key).map(|vitals| match vitals.game_mode {
                crate::vitals::GameMode::Survival => crate::selectors::GamemodeFilter::Survival,
                crate::vitals::GameMode::Creative => crate::selectors::GamemodeFilter::Creative,
                crate::vitals::GameMode::Adventure => crate::selectors::GamemodeFilter::Adventure,
                crate::vitals::GameMode::Spectator => crate::selectors::GamemodeFilter::Spectator,
            }),
            position: world.players.get(&key).copied().unwrap_or((0.0, 64.0, 0.0)),
            rotation: world.player_rot.get(&key).map(|(yaw, pitch)| {
                (f64::from(*yaw), f64::from(*pitch))
            }).unwrap_or((0.0, 0.0)),
            entity_type: "minecraft:player".into(),
            tags: Vec::new(),
            team: world.scoreboard.team_of(name).map(str::to_string),
            level: world.player_vitals(key).map_or(0, |vitals| vitals.xp_level),
        });
    }
    if over_world && selector.kind == crate::selectors::SelectorKind::AllEntities {
        for (&entity_id, mob) in &world.mobs {
            let path = crate::entity_types::ENTITY_TYPES.by_id(mob.entity_type as usize)
                .map(|entity| format!("minecraft:{}", entity.path))
                .unwrap_or_default();
            candidates.push(crate::selectors::SelectorCandidate {
                key: u64::from(entity_id),
                name: String::new(),
                gamemode: None,
                position: mob.pos(),
                rotation: (0.0, 0.0),
                entity_type: path,
                tags: Vec::new(),
                team: None,
                level: 0,
            });
        }
    }
    let resolved = crate::selectors::resolve(&selector, &candidates, origin);
    if resolved.is_empty() { return Err("No matching entity".into()); }
    Ok(resolved.into_iter().map(|key| {
        // A candidate key is a player key when an online player owns it.
        if world.inventories.contains_key(&key) {
            CommandEntity::Player(key)
        } else {
            CommandEntity::Mob(key as u32)
        }
    }).collect())
}

fn give_command(state: &Arc<ServerState>, source: Option<[u8; 16]>, parts: &[&str]) -> String {
    if !(2..=3).contains(&parts.len()) { return "Usage: give <targets> <item> [count]".into(); }
    let name = parts[1].strip_prefix("minecraft:").unwrap_or(parts[1]);
    let Some(item) = crate::block_interaction::item_id_of(name).map(|id| id as u32) else {
        return format!("Unknown item: {}", parts[1]);
    };
    let prototype = crate::inventory::Stack::of(item, 1);
    if prototype.is_empty() { return format!("Cannot give item: {}", parts[1]); }
    let count = match parts.get(2) {
        None => 1,
        Some(value) => match value.parse::<u32>() {
            Ok(value) if value > 0 && value <= i32::MAX as u32 => value,
            _ => return "Count must be a positive integer".into(),
        },
    };
    let max_stack = prototype.max_stack_size();
    if max_stack == 0 || count > max_stack.saturating_mul(100) {
        return format!("Cannot give more than {} of this item", max_stack.saturating_mul(100));
    }
    let mut world = state.world.lock().unwrap_or_else(|error| error.into_inner());
    let targets = match resolve_command_players(&world, source, parts[0]) {
        Ok(targets) => targets, Err(error) => return error,
    };
    // If a detached/test player cannot spawn a remainder, reject before any
    // mutation instead of silently destroying items.
    for key in &targets {
        if !world.players.contains_key(key) && world.inventories[key].space_for(&prototype) < count {
            return "Player position unavailable for overflow".into();
        }
    }
    for &key in &targets {
        let mut remaining = count;
        while remaining > 0 {
            let batch = remaining.min(max_stack);
            remaining -= batch;
            let left = world.inventories.get_mut(&key).expect("resolved online inventory").add(item, batch);
            if left > 0 {
                let dropped = world.drop_from_player(key, crate::inventory::Stack::of(item, left), false, false)
                    .expect("resolved player position was checked");
                if let Some(entity) = world.dropped_items.get_mut(&dropped) { entity.pickup_delay = 0; }
            }
        }
    }
    format!("Gave {name} x{count} to {} player(s)", targets.len())
}

fn is_stop_command(command: &str) -> bool {
    command.split_whitespace().next() == Some("stop")
}

#[cfg(test)]
mod dispatch_player_command_tests {
    use super::*;

    #[test]
    fn unregistered_probe_commands_are_not_available_to_players() {
        for level in [None, Some(2), Some(4)] {
            assert!(!player_command_allowed(level, "getstate 0 64 0"));
            assert!(!player_command_allowed(level, "getblock 0 64 0"));
            assert!(player_command_allowed(level, "trigger quest"));
        }
        assert!(!player_command_allowed(None, "setblock 0 64 0 stone"));
        assert!(player_command_allowed(Some(2), "setblock 0 64 0 stone"));
        assert!(!player_command_allowed(None, "gamemode creative"));
        assert!(player_command_allowed(Some(2), "gamemode creative"));
        let (state, dir) = state_with_ops();
        for uuid in [[0x22; 16], [0x44; 16]] {
            assert_eq!(dispatch_command(&state, CommandSource::Player { uuid, name: "Player" }, "getstate")
                .as_deref(), Some("You do not have permission to use this command"));
        }
        assert!(run_command(&state, "getstate").starts_with("Usage:"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn command_selectors_filter_sort_and_limit_online_players() {
        let (state, dir) = state_with_ops();
        {
            let mut world = state.world.lock().unwrap();
            for (key, name, uuid, x) in [
                (1, "Gamemaster", [0x11; 16], 0.0),
                (2, "Alice", [0x22; 16], 10.0),
                (3, "Bob", [0x33; 16], 3.0),
            ] {
                world.register_player_name(key, name);
                world.player_uuids.insert(key, uuid);
                world.set_player_pos(key, (x, 64.0, 0.0));
                world.join_inventory(key);
                world.join_vitals(key);
                world.register_broadcast_listener(key);
            }
        }
        let source = CommandSource::Player { uuid: [0x11; 16], name: "Gamemaster" };
        // `@a` reaches every online player.
        assert!(dispatch_command(&state, source, "gamemode creative @a")
            .unwrap().contains("3 player"), "the selector matches all players");
        // `distance` and `limit` narrow the set from the executor's position.
        assert!(dispatch_command(&state, source, "gamemode survival @a[distance=..5]")
            .unwrap().contains("2 player"), "Bob at 3 blocks and the source at 0 match");
        let nearest = dispatch_command(&state, source, "gamemode spectator @a[limit=1,sort=nearest]").unwrap();
        assert!(nearest.contains("1 player"), "the nearest single player, got {nearest:?}");
        // `name` matches a single player.
        assert!(dispatch_command(&state, source, "gamemode adventure @a[name=Alice]")
            .unwrap().contains("1 player"));
        // `gamemode` filters the current mode.
        {
            let mut world = state.world.lock().unwrap();
            world.legacy_overworld_mut()
                .set_player_game_mode(2, crate::vitals::GameMode::Creative);
        }
        assert!(dispatch_command(&state, source, "gamemode survival @a[gamemode=creative]")
            .unwrap().contains("1 player"), "only Alice is still creative");
        // An unknown option is rejected rather than silently ignored.
        let rejected = dispatch_command(&state, source, "gamemode creative @a[bogus=1]").unwrap();
        assert!(rejected.contains("unknown selector option"), "got {rejected:?}");
        // A selector matching nobody reports the native failure.
        let empty = dispatch_command(&state, source, "gamemode creative @a[name=Nobody]").unwrap();
        assert!(empty.contains("No matching player"), "got {empty:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn kill_command_consumes_typed_entity_targets() {
        let (state, dir) = state_with_ops();
        {
            let mut world = state.world.lock().unwrap();
            for (key, name, uuid) in [
                (1, "Gamemaster", [0x11; 16]),
                (2, "Alice", [0x22; 16]),
            ] {
                world.register_player_name(key, name);
                world.player_uuids.insert(key, uuid);
                world.set_player_pos(key, (key as f64, 64.0, 0.0));
                world.join_inventory(key);
                world.join_vitals(key);
                world.register_broadcast_listener(key);
            }
            let zombie = crate::entity_types::ENTITY_TYPES.id_of("zombie").unwrap() as u32;
            world.mobs.insert(7001, crate::mob_spawn::Mob {
                id: 7001, entity_type: zombie, category: crate::entity_types::MobCategory::Monster,
                x: 5.0, y: 64.0, z: 0.0, age: 0,
            });
        }
        // `/kill @e[type=zombie]` kills the mob and leaves both players alive.
        let response = run_command(&state, "kill @e[type=zombie]");
        assert!(response.contains("Killed 1"), "got {response:?}");
        {
            let world = state.world.lock().unwrap();
            assert!(world.is_mob_dying(7001), "the zombie entered its death animation");
            assert!(world.player_vitals(1).unwrap().health > 0.0, "the source player survives");
            assert!(world.player_vitals(2).unwrap().health > 0.0, "Alice survives");
        }
        // `/kill Alice` kills that player.
        let response = run_command(&state, "kill Alice");
        assert!(response.contains("Killed 1"), "got {response:?}");
        {
            let world = state.world.lock().unwrap();
            assert!(world.player_vitals(2).unwrap().health <= 0.0, "Alice died");
            assert!(world.player_vitals(1).unwrap().health > 0.0, "the source is untouched");
        }
        // An unmatched selector reports the native failure message.
        let response = run_command(&state, "kill @e[type=creeper]");
        assert!(response.contains("No matching entity"), "got {response:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn summon_command_spawns_decorative_entities() {
        let (state, dir) = state_with_ops();
        {
            let mut world = state.world.lock().unwrap();
            world.register_player_name(1, "Gamemaster");
            world.player_uuids.insert(1, [0x11; 16]);
            world.set_player_pos(1, (8.5, 100.0, 8.5));
            world.join_inventory(1);
            world.join_vitals(1);
            world.register_broadcast_listener(1);
        }
        for kind in ["block_display", "item_display", "text_display", "interaction"] {
            let response = run_command(&state, &format!("summon {kind} 8 100 8"));
            assert!(response.contains("Summoned"), "got {response:?}");
        }
        {
            let mut world = state.world.lock().unwrap();
            assert_eq!(world.displays.len(), 3);
            assert_eq!(world.interactions.len(), 1);
            let kinds: Vec<_> = world.displays.values().map(|d| d.kind).collect();
            assert_eq!(
                kinds,
                vec![
                    crate::display::DisplayKind::Block,
                    crate::display::DisplayKind::Item,
                    crate::display::DisplayKind::Text,
                ]
            );
            for display in world.displays.values() {
                assert_eq!(display.pos, (8.0, 100.0, 8.0));
            }
            assert_eq!(
                world.interactions.values().next().unwrap().pos,
                (8.0, 100.0, 8.0)
            );
            // The spawn reached the registered viewer as CB 1.
            let packets = world.take_broadcast(1);
            assert_eq!(
                packets.iter().filter(|(id, _)| *id == crate::game_packets_data::CB_ADD_ENTITY).count(),
                4,
                "CB 1 spawn for each summoned decorative entity"
            );
        }
        // Bad usage and unsupported types are rejected without spawning.
        assert!(run_command(&state, "summon block_display").contains("Usage"));
        assert!(run_command(&state, "summon block_display 1 2").contains("Usage"));
        assert!(run_command(&state, "summon pig 1 2 3").contains("Unsupported"));
        {
            let world = state.world.lock().unwrap();
            assert_eq!(world.displays.len(), 3, "rejected commands spawn nothing");
            assert_eq!(world.interactions.len(), 1, "rejected commands spawn nothing");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn function_command_runs_datapack_functions_and_reload_picks_up_new_ones() {
        let dir = std::env::temp_dir().join(format!(
            "re_minecraft_function_cmd_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        std::fs::create_dir_all(dir.join("datapacks/mypack/data/mypack/function")).unwrap();
        std::fs::write(
            dir.join("datapacks/mypack/pack.mcmeta"),
            r#"{"pack":{"description":"mypack","pack_format":1}}"#,
        )
        .unwrap();
        // A plain function that runs an observable command.
        std::fs::write(
            dir.join("datapacks/mypack/data/mypack/function/hello.mcfunction"),
            "say from function",
        )
        .unwrap();
        // A function that calls another function.
        std::fs::write(
            dir.join("datapacks/mypack/data/mypack/function/nested.mcfunction"),
            "function mypack:hello\nsay after nested",
        )
        .unwrap();
        // A self-recursive function is refused by the call-stack guard.
        std::fs::write(
            dir.join("datapacks/mypack/data/mypack/function/loop.mcfunction"),
            "function mypack:loop",
        )
        .unwrap();

        let properties =
            std::collections::BTreeMap::from([("level-seed".to_string(), "42".to_string())]);
        let state = ServerState::try_new_with_properties_path_at_world(
            properties,
            dir.join("server.properties"),
            dir.clone(),
        )
        .expect("build server state against the function test root");

        {
            let library = state.function_library.read().unwrap();
            assert_eq!(library.len(), 3, "three functions loaded");
            assert!(library.get("mypack:hello").is_some());
        }

        // `/function` runs the instantiated command list.
        let response = run_command(&state, "function mypack:hello");
        assert!(response.contains("Ran 1 command"), "got {response:?}");
        let response = run_command(&state, "function mypack:nested");
        assert!(response.contains("Ran 2 command"), "got {response:?}");
        // An unknown id is rejected.
        assert!(run_command(&state, "function mypack:missing").contains("Unknown function"));
        assert!(run_command(&state, "function").contains("Usage"));

        // `/reload` re-reads the datapack directory.
        std::fs::write(
            dir.join("datapacks/mypack/data/mypack/function/added.mcfunction"),
            "say added",
        )
        .unwrap();
        let response = run_command(&state, "reload");
        assert!(response.contains("Reloaded 4 function"), "got {response:?}");
        assert!(run_command(&state, "function mypack:added").contains("Ran 1 command"));

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn tick_function_tag_runs_through_the_production_tag_path() {
        let dir = std::env::temp_dir().join(format!(
            "re_minecraft_tick_tag_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        let pack = dir.join("datapacks/ticking");
        std::fs::create_dir_all(pack.join("data/mypack/function")).unwrap();
        std::fs::create_dir_all(pack.join("data/minecraft/tags/function")).unwrap();
        std::fs::write(
            pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"ticking","pack_format":1}}"#,
        )
        .unwrap();
        std::fs::write(pack.join("data/mypack/function/per_tick.mcfunction"), "say tick").unwrap();
        std::fs::write(
            pack.join("data/minecraft/tags/function/tick.json"),
            r#"{"values":["mypack:per_tick"]}"#,
        )
        .unwrap();

        let properties =
            std::collections::BTreeMap::from([("level-seed".to_string(), "42".to_string())]);
        let state = ServerState::try_new_with_properties_path_at_world(
            properties,
            dir.join("server.properties"),
            dir.clone(),
        )
        .expect("build server state against the tick-tag test root");

        {
            let library = state.function_library.read().unwrap();
            let ticking = library.tag(crate::function::TICK_FUNCTION_TAG);
            assert_eq!(ticking.len(), 1, "the tick tag resolves the function");
            assert_eq!(ticking[0].id, "mypack:per_tick");
        }
        // The tick runner executes the tag's functions.
        assert_eq!(super::run_function_tag(&state, crate::function::TICK_FUNCTION_TAG), 1);
        // A tag that resolves nothing runs nothing.
        assert_eq!(super::run_function_tag(&state, crate::function::LOAD_FUNCTION_TAG), 0);

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn creative_command_exposes_the_tab_catalog_and_search() {
        let (state, dir) = state_with_ops();
        let response = run_command(&state, "creative tabs");
        assert!(response.contains("14 creative tabs"), "got {response:?}");
        assert!(response.contains("building_blocks"), "got {response:?}");
        assert!(response.contains("op_blocks"), "got {response:?}");

        // A populated category reports its display-stack count.
        let blocks = run_command(&state, "creative items building_blocks");
        assert!(blocks.contains("display stack(s)"), "got {blocks:?}");
        assert!(!blocks.contains("builds 0 "), "building_blocks must not be empty");
        // A tab that generates no server contents reports zero.
        assert!(run_command(&state, "creative items hotbar").contains("builds 0 "));
        // Unknown tabs are rejected.
        assert!(run_command(&state, "creative items nope").contains("Unknown creative tab"));

        // Search is case-insensitive and reports item names.
        let hits = run_command(&state, "creative search diamond");
        assert!(hits.contains("result(s)"), "got {hits:?}");
        assert!(hits.to_ascii_lowercase().contains("diamond"), "got {hits:?}");
        assert!(run_command(&state, "creative search zzzz_nothing").contains("No creative search"));

        // Bad usage is rejected.
        assert!(run_command(&state, "creative").contains("Usage"));
        assert!(run_command(&state, "creative items").contains("Usage"));
        assert!(run_command(&state, "creative search").contains("Usage"));

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn datapack_command_lists_reloads_and_toggles_packs() {
        let dir = std::env::temp_dir().join(format!(
            "re_minecraft_datapack_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        std::fs::create_dir_all(dir.join("datapacks/alpha")).unwrap();
        std::fs::write(
            dir.join("datapacks/alpha/pack.mcmeta"),
            r#"{"pack":{"description":"alpha","pack_format":1}}"#,
        )
        .unwrap();
        let properties =
            std::collections::BTreeMap::from([("level-seed".to_string(), "42".to_string())]);
        let state = ServerState::try_new_with_properties_path_at_world(
            properties,
            dir.join("server.properties"),
            dir.clone(),
        )
        .expect("build server state against the datapack test root");

        let response = run_command(&state, "datapack list");
        assert!(response.contains("alpha"), "got {response:?}");
        assert!(response.contains("vanilla"), "got {response:?}");

        // The vanilla pack is required and cannot be disabled.
        assert!(run_command(&state, "datapack disable vanilla").contains("Could not"));
        assert!(run_command(&state, "datapack disable alpha").contains("Disabled"));
        assert!(run_command(&state, "datapack enable alpha").contains("Enabled"));
        // Enabling an unknown pack fails.
        assert!(run_command(&state, "datapack enable missing").contains("Could not"));

        // Reload picks up a pack added to disk.
        std::fs::create_dir_all(dir.join("datapacks/beta")).unwrap();
        std::fs::write(
            dir.join("datapacks/beta/pack.mcmeta"),
            r#"{"pack":{"description":"beta","pack_format":1}}"#,
        )
        .unwrap();
        let response = run_command(&state, "datapack reload");
        assert!(response.contains("Reloaded"), "got {response:?}");
        let response = run_command(&state, "datapack list");
        assert!(response.contains("beta"), "got {response:?}");

        // Bad usage is rejected.
        assert!(run_command(&state, "datapack").contains("Usage"));
        assert!(run_command(&state, "datapack bogus").contains("Usage"));

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn at_e_sees_mobs_without_confusing_their_ids_for_player_keys() {
        let (state, dir) = state_with_ops();
        {
            let mut world = state.world.lock().unwrap();
            for (key, name, uuid, x) in [
                (1, "Gamemaster", [0x11; 16], 0.0),
                (2, "Alice", [0x22; 16], 2.0),
            ] {
                world.register_player_name(key, name);
                world.player_uuids.insert(key, uuid);
                world.set_player_pos(key, (x, 64.0, 0.0));
                world.join_inventory(key);
                world.join_vitals(key);
                world.register_broadcast_listener(key);
            }
            // A zombie at (6,64,0) in the shared Overworld mob runtime.
            let zombie = crate::entity_types::ENTITY_TYPES.id_of("zombie").unwrap() as u32;
            world.mobs.insert(5001, crate::mob_spawn::Mob {
                id: 5001, entity_type: zombie, category: crate::entity_types::MobCategory::Monster,
                x: 6.0, y: 64.0, z: 0.0, age: 0,
            });
        }
        let source = CommandSource::Player { uuid: [0x11; 16], name: "Gamemaster" };
        let source_uuid = Some([0x11; 16]);
        {
            let world = state.world.lock().unwrap();
            // `@e` finds the two players and the zombie.
            let all = resolve_command_entities(&world, source_uuid, "@e").unwrap();
            assert_eq!(all.len(), 3, "players and the mob are all entities");
            assert_eq!(all.iter().filter(|entry| matches!(entry, CommandEntity::Player(_))).count(), 2);
            assert_eq!(all.iter().filter(|entry| matches!(entry, CommandEntity::Mob(_))).count(), 1);
            // The mob id is reported in the mob space, not as a player key.
            assert!(all.contains(&CommandEntity::Mob(5001)));
            // `type=zombie` narrows to the mob only.
            let zombies = resolve_command_entities(&world, source_uuid, "@e[type=zombie]").unwrap();
            assert_eq!(zombies, vec![CommandEntity::Mob(5001)]);
            // `@a` still only matches players.
            let players = resolve_command_entities(&world, source_uuid, "@a").unwrap();
            assert_eq!(players.len(), 2);
            assert!(players.iter().all(|entry| matches!(entry, CommandEntity::Player(_))));
            // `distance` is measured from the executor.
            let near = resolve_command_entities(&world, source_uuid, "@e[distance=..3]").unwrap();
            assert_eq!(near.len(), 2, "the source and Alice, not the zombie at 6");
        }
        // The player-only resolver refuses `@e` instead of returning mob ids as
        // player keys, which would mutate real players on an id collision.
        {
            let world = state.world.lock().unwrap();
            let error = resolve_command_players(&world, source_uuid, "@e").unwrap_err();
            assert!(error.contains("Use an entity-targeting command"), "got {error:?}");
        }
        // `@e` through a player command must not silently change a player.
        let response = dispatch_command(&state, source, "gamemode creative @e").unwrap();
        assert!(response.contains("Use an entity-targeting command"), "got {response:?}");
        {
            let world = state.world.lock().unwrap();
            assert_eq!(world.player_vitals(2).unwrap().game_mode, crate::vitals::GameMode::Survival,
                "no player was mutated by the rejected @e");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn gamemode_targets_sender_or_selected_players_and_emits_mode_packets() {
        let (state, dir) = state_with_ops();
        {
            let mut world = state.world.lock().unwrap();
            for (key, name, uuid, x) in [(1, "Gamemaster", [0x11; 16], 0.0), (2, "Alice", [0x22; 16], 3.0)] {
                world.register_player_name(key, name);
                world.player_uuids.insert(key, uuid);
                world.set_player_pos(key, (x, 64.0, 0.0));
                world.join_inventory(key);
                world.join_vitals(key);
                world.register_broadcast_listener(key);
            }
        }
        let source = CommandSource::Player { uuid: [0x11; 16], name: "Gamemaster" };
        assert!(dispatch_command(&state, source, "gamemode creative").unwrap().contains("1 player"));
        {
            let mut world = state.world.lock().unwrap();
            assert_eq!(world.player_vitals(1).unwrap().game_mode, crate::vitals::GameMode::Creative);
            assert_eq!(world.player_vitals(2).unwrap().game_mode, crate::vitals::GameMode::Survival);
            let own = world.take_broadcast(1);
            assert!(own.iter().any(|(id, payload)| *id == CB_GAME_EVENT && payload == &crate::worldclock::encode_game_event(3, 1.0)));
            assert!(own.iter().any(|(id, _)| *id == crate::game_packets_data::CB_PLAYER_ABILITIES));
            assert!(world.take_broadcast(2).iter().any(|(id, payload)|
                *id == crate::game_packets_data::CB_PLAYER_INFO_UPDATE && payload.first() == Some(&4)));
        }
        assert!(dispatch_command(&state, source, "gamemode spectator Alice").unwrap().contains("1 player"));
        assert_eq!(state.world.lock().unwrap().player_vitals(2).unwrap().game_mode, crate::vitals::GameMode::Spectator);
        assert_eq!(run_command(&state, "gamemode survival"), "No matching player");
        assert!(run_command(&state, "gamemode survival @a").contains("2 player"));
        assert!(dispatch_command(&state, CommandSource::Player { uuid: [0x22; 16], name: "Alice" }, "gamemode creative").unwrap().contains("permission"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn give_targets_players_validates_counts_and_preserves_overflow() {
        let (state, dir) = state_with_ops();
        {
            let mut world = state.world.lock().unwrap();
            for (key, name, uuid) in [(1, "Gamemaster", [0x11; 16]), (2, "Alice", [0x22; 16])] {
                world.register_player_name(key, name);
                world.player_uuids.insert(key, uuid);
                world.set_player_pos(key, (key as f64, 65.0, 0.0));
                world.join_inventory(key);
            }
        }
        let source = CommandSource::Player { uuid: [0x11; 16], name: "Gamemaster" };
        assert!(dispatch_command(&state, source, "give @s minecraft:diamond 3").unwrap().contains("x3"));
        {
            let mut world = state.world.lock().unwrap();
            assert_eq!(world.inventories[&1].total_items(), 3);
            assert_eq!(world.inventories[&2].total_items(), 0);
            let dirt = crate::block_interaction::item_id_of("dirt").unwrap() as u32;
            for slot in 0..crate::inventory::MAIN_SLOT_COUNT {
                world.inventories.get_mut(&2).unwrap().set_slot(slot, crate::inventory::Stack::of(dirt, 64));
            }
        }
        assert!(dispatch_command(&state, source, "give Alice diamond 70").unwrap().contains("x70"));
        {
            let world = state.world.lock().unwrap();
            let mut drops: Vec<_> = world.dropped_items.values().map(|item| (item.stack.count(), item.pickup_delay)).collect();
            drops.sort_unstable();
            assert_eq!(drops, vec![(6, 0), (64, 0)]);
        }
        assert!(dispatch_command(&state, source, "give Alice diamond 6401").unwrap().contains("more than"));
        assert!(dispatch_command(&state, source, "give Alice diamond 0").unwrap().contains("positive"));
        assert!(dispatch_command(&state, source, "give Alice diamond[bad=1]").unwrap().contains("Unknown item"));
        assert!(dispatch_command(&state, CommandSource::Player { uuid: [0x22; 16], name: "Alice" }, "give @s diamond")
            .unwrap().contains("permission"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn teleport_commands_target_players_and_validate_coordinates_before_mutation() {
        let (state, dir) = state_with_ops();
        {
            let mut world = state.world.lock().unwrap();
            for (key, name, uuid, pos) in [(1, "Gamemaster", [0x11; 16], (10.0, 70.0, 20.0)),
                (2, "Alice", [0x22; 16], (3.0, 64.0, 4.0))] {
                world.register_player_name(key, name);
                world.player_uuids.insert(key, uuid);
                world.set_player_pos(key, pos);
                world.join_vitals(key);
                world.join_inventory(key);
                world.join_player_entity(key);
            }
        }
        let source = CommandSource::Player { uuid: [0x11; 16], name: "Gamemaster" };
        assert!(dispatch_command(&state, source, "tp Alice ~1 ~ ~-2").unwrap().starts_with("Teleported"));
        {
            let mut world = state.world.lock().unwrap();
            assert_eq!(world.players[&1], (10.0, 70.0, 20.0));
            assert_eq!(world.players[&2], (11.0, 70.0, 18.0));
            let intents = world.take_player_teleport_intents(2);
            assert_eq!(intents.len(), 1);
            assert_eq!(intents[0].command_relative_velocity, Some((true, true)));
        }
        assert!(dispatch_command(&state, source, "teleport 2 80 3").unwrap().starts_with("Teleported"));
        assert_eq!(state.world.lock().unwrap().players[&1], (2.5, 80.0, 3.5));
        state.world.lock().unwrap().set_player_rot(1, 0.0, 0.0);
        assert!(dispatch_command(&state, source, "tp Alice ^ ^ ^2 ~90 ~-10").unwrap().starts_with("Teleported"));
        {
            let mut world = state.world.lock().unwrap();
            let pos = world.players[&2];
            assert!((pos.0 - 2.5).abs() < 1e-4 && (pos.1 - 80.0).abs() < 1e-4 && (pos.2 - 5.5).abs() < 1e-4);
            assert_eq!(world.player_rot[&2], (90.0, -10.0));
            assert_eq!(world.take_player_teleport_intents(2)[0].rotation, Some((90.0, -10.0)));
        }
        assert!(dispatch_command(&state, source, "tp Alice ^ ~ ^").unwrap().contains("Invalid"));
        state.world.lock().unwrap().set_player_rot(1, 35.0, 12.0);
        assert!(dispatch_command(&state, source, "tp Alice Gamemaster").unwrap().starts_with("Teleported"));
        assert_eq!(state.world.lock().unwrap().player_rot[&2], (35.0, 12.0), "entity destination copies facing");
        assert!(dispatch_command(&state, source, "tp Alice 30000000 80 3").unwrap().contains("outside"));
        assert_eq!(state.world.lock().unwrap().players[&2], (2.5, 80.0, 3.5));
        assert!(dispatch_command(&state, CommandSource::Player { uuid: [0x22; 16], name: "Alice" }, "tp @s 1 80 1")
            .unwrap().contains("permission"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn state_with_ops() -> (Arc<ServerState>, std::path::PathBuf) {
        let state = super::r07_chunk_generation_tests::isolated_state();
        let dir = std::env::temp_dir().join(format!(
            "re_minecraft_player_command_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("ops.json"),
            r#"[
                {"uuid":"11111111-1111-1111-1111-111111111111","name":"Gamemaster","level":2,"bypassesPlayerLimit":false},
                {"uuid":"33333333-3333-3333-3333-333333333333","name":"Admin","level":3,"bypassesPlayerLimit":false},
                {"uuid":"44444444-4444-4444-4444-444444444444","name":"Owner","level":4,"bypassesPlayerLimit":false}
            ]"#,
        )
        .unwrap();
        *state.access.write().unwrap() = crate::server_access::ServerAccess::load(&dir, false);
        (state, dir)
    }

    #[test]
    fn player_dispatch_gates_native_root_levels_before_side_effects() {
        let (state, dir) = state_with_ops();
        let player = [0x22; 16];
        let gamemaster = [0x11; 16];
        let admin = [0x33; 16];
        {
            let mut world = state.world.lock().unwrap();
            world.join_inventory(1);
            world.player_names.insert(1, "Viewer".into());
            world.register_broadcast_listener(1);
        }

        for command in ["give stone 7", "say blocked", "whitelist on", "stop"] {
            assert_eq!(
                dispatch_command(&state, CommandSource::Player { uuid: player, name: "Player" }, command)
                    .as_deref(),
                Some("You do not have permission to use this command"),
                "non-op must be denied before {command} dispatch",
            );
        }
        {
            let world = state.world.lock().unwrap();
            assert_eq!(world.inventories[&1].slot(0).count(), 0, "denied give changed inventory");
            assert!(world.broadcast_log.is_empty(), "denied say emitted a packet");
        }
        assert!(!state.stop_requested.load(std::sync::atomic::Ordering::SeqCst));
        assert!(!state.access.read().unwrap().whitelist_enabled());

        assert_eq!(
            dispatch_command(&state, CommandSource::Player { uuid: player, name: "Player" }, "help")
                .as_deref(),
            Some("Available commands: list, say, stop, sim, help"),
            "Native HelpCommand has no root permission predicate",
        );
        assert_eq!(
            dispatch_command(&state, CommandSource::Player { uuid: player, name: "Player" }, "list")
                .as_deref(),
            Some("0 player(s) online"),
            "Native ListPlayersCommand has no root permission predicate",
        );
        assert!(!player_command_allowed(None, "sim"),
            "unregistered internal probes are unavailable to players");

        assert_eq!(
            dispatch_command(&state, CommandSource::Player { uuid: gamemaster, name: "Gamemaster" }, "give Viewer stone 2")
                .as_deref(),
            Some("Gave stone x2 to 1 player(s)"),
        );
        assert_eq!(state.world.lock().unwrap().inventories[&1].slot(0).count(), 2);
        assert_eq!(
            dispatch_command(&state, CommandSource::Player { uuid: gamemaster, name: "Gamemaster" }, "say allowed"),
            None,
            "Native GAMEMASTERS level is enough for say and its broadcast is the response",
        );
        assert_eq!(state.world.lock().unwrap().broadcast_log.last().unwrap().packet_id, CB_DISGUISED_CHAT);
        assert_eq!(
            dispatch_command(&state, CommandSource::Player { uuid: gamemaster, name: "Gamemaster" }, "whitelist on")
                .as_deref(),
            Some("You do not have permission to use this command"),
            "GAMEMASTERS is below Native ADMINS",
        );
        assert_eq!(
            dispatch_command(&state, CommandSource::Player { uuid: admin, name: "Admin" }, "whitelist list")
                .as_deref(),
            Some("There are no whitelisted players"),
            "ADMINS may dispatch whitelist",
        );
        assert!(!player_command_allowed(Some(2), "whitelist on"));
        assert!(player_command_allowed(Some(3), "whitelist on"));
        assert!(!player_command_allowed(Some(3), "stop"));
        assert!(player_command_allowed(Some(4), "stop"));

        // The old trusted entry keeps its established management semantics.
        assert_eq!(run_command(&state, "give stone 3"), "Gave stone x3 to 1 player(s)");
        assert_eq!(state.world.lock().unwrap().inventories[&1].slot(0).count(), 5);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn draining_command_gate_rejects_player_console_and_trusted_mutations() {
        let (state, dir) = state_with_ops();
        let admin = [0x33; 16];
        let game_time = state.world.lock().unwrap().clock.game_time;
        state.begin_draining();

        assert_eq!(
            run_command(&state, "time set 800"),
            "Server is stopping; commands are unavailable until the final save succeeds",
            "RCON/management/console share the guarded trusted command entry",
        );
        assert_eq!(state.world.lock().unwrap().clock.game_time, game_time,
            "a trusted mutation rejected during drain must not change the world");
        assert_eq!(
            dispatch_command(&state, CommandSource::Player { uuid: admin, name: "Admin" }, "say too late")
                .as_deref(),
            Some("Server is stopping; commands are unavailable until the final save succeeds"),
            "player commands use the same drain guard after permission checks",
        );
        assert!(state.world.lock().unwrap().broadcast_log.is_empty(),
            "a rejected player command must not broadcast");
        assert_eq!(state.world.lock().unwrap().session_counters.chat_commands_executed, 0,
            "a packet arriving after the drain gate cannot perform its post-dispatch world write");

        assert_eq!(run_command(&state, "stop"), "Final save retry requested");
        assert_eq!(state.console_commands.lock().unwrap().pop_front().as_deref(),
            Some(DEDICATED_FINAL_SAVE_RETRY),
            "only the trusted stop entry can request a final-save retry while draining");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_join_border_packet_reflects_the_world_state() {
        let (state, dir) = state_with_ops();
        {
            let mut world = state.world.lock().unwrap();
            world.join_inventory(1);
            world.player_names.insert(1, "Viewer".into());
        }
        // Default border: max size, no lerp.
        {
            let world = state.world.lock().unwrap();
            let payload = border_initialize_payload(&world);
            let mut off = 0;
            let read_f64 = |payload: &[u8], off: &mut usize| {
                let v = f64::from_be_bytes(payload[*off..*off + 8].try_into().unwrap());
                *off += 8;
                v
            };
            assert_eq!(read_f64(&payload, &mut off), 0.0, "center x");
            assert_eq!(read_f64(&payload, &mut off), 0.0, "center z");
            assert_eq!(
                read_f64(&payload, &mut off),
                crate::world_border_saved_data::MAX_SIZE,
                "old size"
            );
            assert_eq!(
                read_f64(&payload, &mut off),
                crate::world_border_saved_data::MAX_SIZE,
                "new size"
            );
            assert_eq!(crate::protocol::read_varint64(&payload, &mut off), 0, "no lerp");
            assert_eq!(
                crate::protocol::read_varint(&payload, &mut off),
                crate::world_border_saved_data::ABSOLUTE_MAX_WORLD_SIZE as u32
            );
            assert_eq!(crate::protocol::read_varint(&payload, &mut off), 5, "warning blocks");
            assert_eq!(crate::protocol::read_varint(&payload, &mut off), 300, "warning time");
        }

        // After a timed move the packet carries the live size as `oldSize` and the
        // lerp target as `newSize` (the native constructor's semantics).
        run_command(&state, "worldborder set 500 5s");
        {
            let world = state.world.lock().unwrap();
            let payload = border_initialize_payload(&world);
            let mut off = 8 + 8;
            let old = f64::from_be_bytes(payload[off..off + 8].try_into().unwrap());
            off += 8;
            let new = f64::from_be_bytes(payload[off..off + 8].try_into().unwrap());
            off += 8;
            assert_eq!(
                old,
                crate::world_border_saved_data::MAX_SIZE,
                "oldSize is the current size (the lerp has not ticked yet)"
            );
            assert_eq!(new, 500.0, "newSize is the lerp target");
            let lerp = crate::protocol::read_varint64(&payload, &mut off);
            assert_eq!(lerp, 100, "5 s at 20 Hz");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn worldborder_command_drives_the_native_settings_and_broadcasts_packets() {
        let (state, dir) = state_with_ops();
        {
            let mut world = state.world.lock().unwrap();
            world.join_inventory(1);
            world.player_names.insert(1, "Viewer".into());
        }
        // `get` reports the native default (MAX_SIZE wide).
        let reply = run_command(&state, "worldborder get");
        assert!(reply.contains("59999968"), "{reply}");

        let reply = run_command(&state, "worldborder set 1000");
        assert_eq!(reply, "Set world border to 1000 blocks wide");
        {
            let mut world = state.world.lock().unwrap();
            assert_eq!(world.border_extent.size, 1000.0);
            let ids: Vec<u32> = world
                .pending_client_packets
                .iter()
                .map(|(id, _)| *id)
                .collect();
            assert!(ids.contains(&crate::game_packets_data::CB_SET_BORDER_SIZE), "{ids:?}");
            assert!(
                ids.contains(&crate::game_packets_data::CB_SET_BORDER_CENTER),
                "{ids:?}"
            );
            assert!(
                ids.contains(&crate::game_packets_data::CB_SET_BORDER_WARNING_DELAY),
                "{ids:?}"
            );
            assert!(
                ids.contains(&crate::game_packets_data::CB_SET_BORDER_WARNING_DISTANCE),
                "{ids:?}"
            );
            world.pending_client_packets.clear();
        }

        // A timed change becomes a lerp and broadcasts CB 91 instead of CB 92.
        let reply = run_command(&state, "worldborder set 200 10s");
        assert!(reply.contains("200"), "{reply}");
        {
            let world = state.world.lock().unwrap();
            assert!(world.border_extent.is_lerping());
            assert_eq!(world.border_extent.lerp_end, world.clock.game_time + 200);
            let ids: Vec<u32> = world
                .pending_client_packets
                .iter()
                .map(|(id, _)| *id)
                .collect();
            assert!(
                ids.contains(&crate::game_packets_data::CB_SET_BORDER_LERP_SIZE),
                "{ids:?}"
            );
            assert!(!ids.contains(&crate::game_packets_data::CB_SET_BORDER_SIZE), "{ids:?}");
        }

        // Centre and damage/warning subcommands.
        assert_eq!(
            run_command(&state, "worldborder center 100 -50"),
            "Set world border center to 100, -50"
        );
        let reply = run_command(&state, "worldborder damage amount 0.5");
        assert_eq!(reply, "Set world border damage to 0.5 per block");
        assert_eq!(
            run_command(&state, "worldborder warning distance 15"),
            "Set world border warning distance to 15"
        );
        assert_eq!(
            run_command(&state, "worldborder warning time 40"),
            "Set world border warning time to 40"
        );
        {
            let world = state.world.lock().unwrap();
            assert_eq!(world.border.center_x, 100.0);
            assert_eq!(world.border.center_z, -50.0);
            assert_eq!(world.border.damage_per_block, 0.5);
            assert_eq!(world.border.warning_blocks, 15);
            assert_eq!(world.border.warning_time, 40);
        }
        // Bad input is reported, not silently defaulted.
        assert!(run_command(&state, "worldborder set nonsense").starts_with("Usage:"));
        assert!(run_command(&state, "worldborder center 1").starts_with("Usage:"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn time_command_uses_native_arguments_and_absolute_totals() {
        let (state, dir) = state_with_ops();
        {
            let mut world = state.world.lock().unwrap();
            world.join_inventory(1);
            world.player_names.insert(1, "Viewer".into());
        }
        let reply = run_command(&state, "time set 1000");
        assert!(reply.starts_with("Set the time to 1000"), "{reply}");
        assert_eq!(state.world.lock().unwrap().clock.day_time, 1000);

        // Setting the current value is reported instead of re-sent.
        let reply = run_command(&state, "time set 1000");
        assert!(reply.starts_with("Time is already 1000"), "{reply}");

        // Native `TimeArgument` units: `s` is 20 ticks, `t` and a bare number
        // are ticks. `50s` parses to 1000, which is already the value.
        let reply = run_command(&state, "time set 50s");
        assert!(reply.starts_with("Time is already 1000"), "{reply}");

        let reply = run_command(&state, "time set 1200t");
        assert!(reply.starts_with("Set the time to 1200"), "{reply}");
        assert_eq!(state.world.lock().unwrap().clock.day_time, 1200);

        let reply = run_command(&state, "time add 100t");
        assert!(reply.starts_with("Added 100 ticks"), "{reply}");
        assert_eq!(state.world.lock().unwrap().clock.day_time, 1300);
        assert!(run_command(&state, "time set nonsense").starts_with("Usage:"));
        assert!(run_command(&state, "time add 5m").starts_with("Usage:"));
        assert!(run_command(&state, "time query daytime").contains("phase 1300"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn time_command_pause_resume_and_rate_follow_native_semantics() {
        let (state, dir) = state_with_ops();
        {
            let mut world = state.world.lock().unwrap();
            world.join_inventory(1);
            world.player_names.insert(1, "Viewer".into());
        }

        // `pause` freezes `day_time` and drops the wire rate to 0.0.
        let reply = run_command(&state, "time pause");
        assert!(reply.contains("paused"), "{reply}");
        {
            let mut world = state.world.lock().unwrap();
            assert!(world.clock.paused);
            assert!(
                world.take_time_update().is_some(),
                "pause queues a full clock sync like modifyClock"
            );
            assert_eq!(world.network_clock_rate(), 0.0);
        }
        // Native `commands.time.pause.already_paused`: no state change, no resend.
        let reply = run_command(&state, "time pause");
        assert!(reply.contains("already paused"), "{reply}");

        // `resume` unfreezes; resuming a running clock is reported.
        let reply = run_command(&state, "time resume");
        assert!(reply.contains("resumed"), "{reply}");
        assert!(run_command(&state, "time resume").contains("already running"));

        // `rate` changes the stored rate and queues a sync.
        let reply = run_command(&state, "time rate 0.5");
        assert!(reply.contains("0.5"), "{reply}");
        {
            let mut world = state.world.lock().unwrap();
            assert_eq!(world.clock.rate, 0.5);
            assert!(world.take_time_update().is_some());
            assert_eq!(world.network_clock_rate(), 0.5);
        }
        // Native `commands.time.rate.already_same`.
        assert!(run_command(&state, "time rate 0.5").contains("already"));
        // `FloatArgumentType.floatArg(1e-5, 1000)` rejects the out-of-range and
        // non-numeric forms with a syntax error.
        assert!(run_command(&state, "time rate 1001").starts_with("Usage:"));
        assert!(run_command(&state, "time rate 0").starts_with("Usage:"));
        assert!(run_command(&state, "time rate nonsense").starts_with("Usage:"));

        // A paused clock keeps its stored rate but reports 0.0 on the wire.
        run_command(&state, "time pause");
        {
            let world = state.world.lock().unwrap();
            assert_eq!(world.clock.rate, 0.5, "the saved rate is untouched");
            assert_eq!(world.network_clock_rate(), 0.0);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Minimal CB 40 decoder: `[varint count] {identifier, utf8 value}×count`.
    fn decode_game_rule_values(payload: &[u8]) -> Vec<(String, String)> {
        use crate::protocol as p;
        let mut off = 0usize;
        let count = p::read_varint(payload, &mut off);
        let mut out = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let len = p::read_varint(payload, &mut off) as usize;
            let key = String::from_utf8(payload[off..off + len].to_vec()).unwrap();
            off += len;
            let value = p::read_string(payload, &mut off);
            out.push((key, value));
        }
        out
    }

    #[test]
    fn game_rule_values_payload_carries_world_state_not_just_defaults() {
        let (state, dir) = state_with_ops();
        {
            let mut world = state.world.lock().unwrap();
            world.join_inventory(1);
            world.player_names.insert(1, "Viewer".into());
        }

        let (payload, count) = {
            let world = state.world.lock().unwrap();
            super::game_rule_values_payload(&world)
        };
        assert_eq!(count, crate::game_rule_data::GAME_RULE_DEFAULTS.len());
        let rules = decode_game_rule_values(&payload);
        assert_eq!(rules.len(), count);
        assert_eq!(
            rules
                .iter()
                .find(|(k, _)| k == "minecraft:random_tick_speed")
                .map(|(_, v)| v.as_str()),
            Some("3"),
            "the registry default is present on the wire"
        );

        // A stored override replaces the default in the CB 40 payload.
        let (payload, count) = {
            let mut world = state.world.lock().unwrap();
            world.apply_game_rule("randomTickSpeed", Some("7")).unwrap();
            super::game_rule_values_payload(&world)
        };
        assert_eq!(count, crate::game_rule_data::GAME_RULE_DEFAULTS.len());
        let rules = decode_game_rule_values(&payload);
        assert_eq!(
            rules
                .iter()
                .find(|(k, _)| k == "minecraft:random_tick_speed")
                .map(|(_, v)| v.as_str()),
            Some("7")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn tick_command_drives_the_server_tick_rate_manager() {
        let (state, dir) = state_with_ops();
        {
            let w = state.world.lock().unwrap();
            assert_eq!(w.tick_rate, 20.0);
            assert!(!w.tick_frozen);
        }

        assert!(run_command(&state, "tick rate 30").contains("30"));
        {
            let mut w = state.world.lock().unwrap();
            assert_eq!(w.tick_rate, 30.0);
            w.take_time_update();
            assert!(w.pending_client_packets.iter().any(|(id, _)| *id == CB_TICKING_STATE));
            w.pending_client_packets.clear();
        }
        assert!(run_command(&state, "tick rate 0").starts_with("Usage:"));
        assert!(run_command(&state, "tick rate 10001").starts_with("Usage:"));

        assert!(run_command(&state, "tick freeze").contains("frozen"));
        {
            let w = state.world.lock().unwrap();
            assert!(w.tick_frozen);
        }
        // A frozen world does not advance on wall-clock time alone.
        let t0 = std::time::Instant::now();
        {
            let mut w = state.world.lock().unwrap();
            assert_eq!(w.tick_world_at(t0), 0);
            assert_eq!(w.tick_world_at(t0 + std::time::Duration::from_millis(500)), 0);
            assert_eq!(w.clock.game_time, 0);
        }
        // `tick step 2s` queues exactly 40 ticks even while frozen. Continue
        // from the last observed instant (t0+500ms), not an earlier one.
        assert!(run_command(&state, "tick step 2s").contains("40"));
        {
            let mut w = state.world.lock().unwrap();
            assert_eq!(w.tick_steps_remaining, 40);
            // The rate was set to 30 TPS earlier, so one step is 1/30 s.
            let mut now = t0 + std::time::Duration::from_millis(500);
            for _ in 0..20 {
                now += std::time::Duration::from_secs_f64(1.0 / 30.0);
                assert_eq!(w.tick_world_at(now), 1);
            }
            assert_eq!(w.clock.game_time, 20);
            assert_eq!(w.tick_steps_remaining, 20);
        }
        // `tick step stop` cancels the remainder; `unfreeze` resumes wall-clock.
        assert!(run_command(&state, "tick step stop").contains("Stopped"));
        assert!(run_command(&state, "tick unfreeze").contains("running"));
        {
            let mut w = state.world.lock().unwrap();
            assert!(!w.tick_frozen);
            assert_eq!(w.tick_steps_remaining, 0);
        }
        assert!(run_command(&state, "tick query").contains("Tick rate: 30"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_accepted_position_outside_the_border_is_clamped_back_inside() {
        let (state, dir) = state_with_ops();
        {
            let mut world = state.world.lock().unwrap();
            world.apply_world_border("set", &["100"]).unwrap();
        }

        // A client that acks a position far outside the border must not be
        // authoritatively placed there: the border is a collision shape.
        let clamped = {
            let world = state.world.lock().unwrap();
            super::clamp_accepted_position_to_border(
                &world,
                crate::core::Vec3::new(500.0, 64.0, -500.0),
            )
        };
        {
            let world = state.world.lock().unwrap();
            assert!(
                world.border_contains(clamped.x, clamped.z),
                "the accepted X/Z is held inside the border"
            );
            assert_eq!(clamped.y, 64.0, "the border does not constrain Y");
        }

        // An already-inside position passes through unchanged.
        let inside = {
            let world = state.world.lock().unwrap();
            super::clamp_accepted_position_to_border(
                &world,
                crate::core::Vec3::new(10.0, 70.0, -20.0),
            )
        };
        assert_eq!(
            inside,
            crate::core::Vec3::new(10.0, 70.0, -20.0),
            "a position inside the border is untouched"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}

pub(crate) const DEDICATED_FINAL_SAVE_RETRY: &str = "\0dedicated_final_save_retry";

pub fn run_command(state: &Arc<ServerState>, cmd: &str) -> String {
    if is_stop_command(cmd) && state.is_draining() {
        state.console_commands.lock().unwrap_or_else(|error| error.into_inner())
            .push_back(DEDICATED_FINAL_SAVE_RETRY.to_string());
        return "Final save retry requested".into();
    }
    dispatch_command(state, CommandSource::Trusted, cmd).unwrap_or_default()
}

fn trigger_command(world: &mut crate::block_interaction::BlockWorld, player: &str, args: &[&str]) -> String {
    let (objective, mode, amount) = match args {
        [objective] => (*objective, "add", 1),
        [objective, mode @ ("add" | "set"), value] => {
            let Ok(amount) = value.parse::<i32>() else { return "Invalid trigger value".into() };
            (*objective, *mode, amount)
        }
        _ => return "Usage: trigger <objective> [add|set <value>]".into(),
    };
    if world.scoreboard.objectives.get(objective).map(String::as_str) != Some("trigger") { return "Invalid trigger objective".into(); }
    if world.scoreboard.score_locked(player, objective) != Some(false) { return "Trigger is not enabled".into(); }
    let old = world.scoreboard.score_of(player, objective).unwrap_or(0);
    let value = if mode == "set" { amount } else { old.wrapping_add(amount) };
    world.scoreboard.set_score_locked(player, objective, true);
    world.scoreboard.set_score(player, objective, value);
    world.broadcast(crate::game_packets_data::CB_SET_SCORE, crate::game_packets_extra::encode_set_score(player, objective, value));
    format!("Trigger {objective} = {value}")
}

fn scoreboard_command(world: &mut crate::block_interaction::BlockWorld, args: &[&str]) -> String {
    use crate::game_packets_data::{CB_RESET_SCORE, CB_SET_DISPLAY_OBJECTIVE, CB_SET_OBJECTIVE, CB_SET_SCORE};
    match args {
        ["objectives", "add", name, criterion] | ["objectives", "add", name, criterion, _] => {
            if name.is_empty() || name.chars().count() > 16 { return "Invalid objective name".into(); }
            let display = args.get(4).copied().unwrap_or(name);
            if let Err(error) = world.scoreboard.add_objective(name, criterion) { return error; }
            world.scoreboard.objective_displays.insert((*name).into(), display.into());
            world.broadcast(CB_SET_OBJECTIVE, crate::game_packets_extra::encode_set_objective(name, 0, display, u32::from(*criterion == "health")));
            format!("Added objective {name}")
        }
        ["objectives", "remove", name] => {
            if world.scoreboard.objectives.remove(*name).is_none() { return "Unknown objective".into(); }
            world.scoreboard.objective_displays.remove(*name);
            world.scoreboard.score_locks.retain(|(_, objective), _| objective != name);
            for scores in world.scoreboard.scores.values_mut() { scores.remove(*name); }
            world.scoreboard.scores.retain(|_, scores| !scores.is_empty());
            let slots: Vec<u8> = world.scoreboard.displays.iter().filter_map(|(&slot, objective)| (objective == name).then_some(slot)).collect();
            for slot in slots {
                world.scoreboard.displays.remove(&slot);
                world.broadcast(CB_SET_DISPLAY_OBJECTIVE, crate::game_packets_extra::encode_set_display_objective(slot as u32, ""));
            }
            world.team_saved_data.forget_objective(name);
            world.broadcast(CB_SET_OBJECTIVE, crate::game_packets_extra::encode_set_objective(name, 1, "", 0));
            format!("Removed objective {name}")
        }
        ["objectives", "list"] => {
            let mut names: Vec<_> = world.scoreboard.objectives.keys().cloned().collect(); names.sort(); names.join(", ")
        }
        ["objectives", "setdisplay", slot] | ["objectives", "setdisplay", slot, _] => {
            let Some(index) = crate::scores::display_slot_id(slot) else { return "Unknown display slot".into() };
            let objective = args.get(3).copied();
            if let Some(name) = objective {
                if !world.scoreboard.objectives.contains_key(name) { return "Unknown objective".into(); }
                world.scoreboard.displays.insert(index, name.into());
            } else { world.scoreboard.displays.remove(&index); }
            world.broadcast(CB_SET_DISPLAY_OBJECTIVE, crate::game_packets_extra::encode_set_display_objective(index as u32, objective.unwrap_or("")));
            format!("Display {slot} = {}", objective.unwrap_or(""))
        }
        ["players", "set" | "add" | "remove", holder, objective, raw] => {
            if holder.starts_with('@') { return "Score selectors are not supported yet".into(); }
            let Some(criterion) = world.scoreboard.objectives.get(*objective) else { return "Unknown objective".into() };
            if crate::scores::is_read_only(criterion) { return "Objective is read-only".into(); }
            let Ok(value) = raw.parse::<i32>() else { return "Invalid score".into() };
            if args[1] != "set" && value < 0 { return "Score delta must be nonnegative".into(); }
            let old = world.scoreboard.score_of(holder, objective).unwrap_or(0);
            let result = match args[1] { "set" => value, "add" => old.wrapping_add(value), _ => old.wrapping_sub(value) };
            world.scoreboard.set_score(holder, objective, result);
            world.broadcast(CB_SET_SCORE, crate::game_packets_extra::encode_set_score(holder, objective, result));
            format!("Score {holder} {objective} = {result}")
        }
        ["players", "enable", holder, objective] => {
            if holder.starts_with('@') { return "Score selectors are not supported yet".into(); }
            if world.scoreboard.objectives.get(*objective).map(String::as_str) != Some("trigger") { return "Invalid trigger objective".into(); }
            if world.scoreboard.score_of(holder, objective).is_none() { world.scoreboard.set_score(holder, objective, 0); }
            if world.scoreboard.score_locked(holder, objective) == Some(false) { return "Trigger already enabled".into(); }
            world.scoreboard.set_score_locked(holder, objective, false);
            format!("Enabled {objective} for {holder}")
        }
        ["players", "operation", target, target_objective, operation, source, source_objective] => {
            if target.starts_with('@') || source.starts_with('@') { return "Score selectors are not supported yet".into(); }
            let Some(criterion) = world.scoreboard.objectives.get(*target_objective) else { return "Unknown target objective".into() };
            if crate::scores::is_read_only(criterion) { return "Objective is read-only".into(); }
            if !world.scoreboard.objectives.contains_key(*source_objective) { return "Unknown source objective".into(); }
            if !matches!(*operation, "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "<" | ">" | "><") { return "Invalid score operation".into(); }
            let left = world.scoreboard.score_of(target, target_objective).unwrap_or(0);
            let right = world.scoreboard.score_of(source, source_objective).unwrap_or(0);
            // Native creates both score entries before the operation, including a failed division.
            if world.scoreboard.score_of(target, target_objective).is_none() { world.scoreboard.set_score(target, target_objective, 0); }
            if world.scoreboard.score_of(source, source_objective).is_none() { world.scoreboard.set_score(source, source_objective, 0); }
            if (*operation == "/=" || *operation == "%=") && right == 0 { return "Division by zero".into(); }
            let result = match *operation {
                "=" | "><" => right,
                "+=" => left.wrapping_add(right), "-=" => left.wrapping_sub(right), "*=" => left.wrapping_mul(right),
                "/=" | "%=" => {
                    let (a, b) = (i64::from(left), i64::from(right));
                    let (mut quotient, remainder) = (a / b, a % b);
                    if remainder != 0 && (a < 0) != (b < 0) { quotient -= 1; }
                    if *operation == "/=" { quotient as i32 } else { (a - quotient * b) as i32 }
                }
                "<" => left.min(right), ">" => left.max(right), _ => unreachable!(),
            };
            world.scoreboard.set_score(target, target_objective, result);
            world.broadcast(CB_SET_SCORE, crate::game_packets_extra::encode_set_score(target, target_objective, result));
            if *operation == "><" && crate::scores::is_read_only(&world.scoreboard.objectives[*source_objective]) {
                return "Source objective is read-only".into();
            }
            if *operation == "><" && (target != source || target_objective != source_objective) {
                world.scoreboard.set_score(source, source_objective, left);
                world.broadcast(CB_SET_SCORE, crate::game_packets_extra::encode_set_score(source, source_objective, left));
            }
            format!("Score {target} {target_objective} = {result}")
        }
        ["players", "get", holder, objective] => {
            if holder.starts_with('@') { return "Score selectors are not supported yet".into(); }
            match world.scoreboard.score_of(holder, objective) { Some(value) => format!("Score {holder} {objective} = {value}"), None => "Score not found".into() }
        }
        ["players", "reset", holder] | ["players", "reset", holder, _] => {
            if holder.starts_with('@') { return "Score selectors are not supported yet".into(); }
            let objective = args.get(3).copied();
            if let Some(name) = objective {
                if !world.scoreboard.objectives.contains_key(name) { return "Unknown objective".into(); }
                world.scoreboard.reset_score(holder, name);
            } else {
                world.scoreboard.scores.remove(*holder);
                world.scoreboard.score_locks.retain(|(name, _), _| name != holder);
            }
            world.team_saved_data.forget_scores(holder, objective);
            world.broadcast(CB_RESET_SCORE, crate::game_packets_extra::encode_reset_score(holder, objective));
            format!("Reset scores for {holder}")
        }
        _ => "Usage: scoreboard objectives|players ...".into(),
    }
}

/// Run a datapack function's instantiated command list in order. A failing
/// command does not abort the rest (`ExecutionContext` keeps draining the
/// queue); the first error is reported alongside the success count.
fn run_function_commands(state: &Arc<ServerState>, commands: &[String]) -> String {
    let mut ran = 0usize;
    let mut first_error: Option<String> = None;
    for command in commands {
        let result = run_command_unchecked(state, command);
        ran += 1;
        if first_error.is_none() && !result.is_empty() {
            // A non-empty result is informational for most commands; only
            // surface it when the command explicitly failed.
            if result.starts_with("Unknown")
                || result.starts_with("Usage")
                || result.starts_with("Failed")
                || result.contains("not found")
            {
                first_error = Some(result);
            }
        }
    }
    match first_error {
        Some(error) => format!("Ran {ran} command(s); first error: {error}"),
        None => format!("Ran {ran} command(s)"),
    }
}

/// `ServerFunctionManager.tick`: run the `#minecraft:tick` function tag once
/// per server tick. The `#minecraft:load` tag runs once after a reload.
fn run_function_tag(state: &Arc<ServerState>, tag: &str) -> usize {
    let functions: Vec<crate::function::CommandFunction> = {
        let library = state.function_library.read().unwrap_or_else(|e| e.into_inner());
        library.tag(tag).into_iter().cloned().collect()
    };
    let mut ran = 0usize;
    let mut stack = crate::function::CallStack::new();
    for function in functions {
        if stack.push(&function.id).is_err() {
            continue;
        }
        if let Ok(commands) = function.instantiate(None) {
            run_function_commands(state, &commands);
            ran += 1;
        }
        stack.pop();
    }
    ran
}

fn run_command_unchecked(state: &Arc<ServerState>, cmd: &str) -> String {
    // R07.0: low-disturbance timing — only surfaces a command that itself took
    // >=1 s (normal commands are <30 ms). Diagnoses whether a RCON
    // `response_header` timeout originates inside run_command (e.g. waiting on
    // world.lock) without enabling TRACE or changing behavior.
    struct CmdTiming(std::time::Instant, String);
    impl Drop for CmdTiming {
        fn drop(&mut self) {
            let ms = self.0.elapsed().as_secs_f64() * 1000.0;
            if ms >= 1000.0 {
                eprintln!("RCON_CMD_SLOW pid={} cmd={} elapsed_ms={}",
                          std::process::id(), self.1, ms);
            }
        }
    }
    let _cmd_timing = CmdTiming(std::time::Instant::now(), cmd.to_string());
    let mut parts: Vec<&str> = cmd.trim().split_whitespace().collect();
    let head = parts.first().copied().unwrap_or("");
    match head {
        // `/kill [<targets>]`: `out_of_world` damage through the full pipeline.
        // Targets may be players or, through `@e`, mobs — the typed
        // `CommandEntity` keeps the two id spaces apart.
        "kill" => {
            // Without a command source (console/RCON) `@s` cannot resolve, so
            // the default mirrors the native "all entities" behaviour for an
            // executor-less source.
            let target = parts.get(1).copied().unwrap_or("@a");
            if parts.len() > 2 { return "Usage: kill [<targets>]".into(); }
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            let targets = match resolve_command_entities(&w, None, target) {
                Ok(targets) => targets,
                Err(error) => return error,
            };
            let source = crate::damage::DamageSource::of_type("out_of_world");
            let mut killed = 0;
            for target in targets {
                match target {
                    CommandEntity::Player(key) => {
                        if w.hurt_player(key, 1000.0, &source).is_some() { killed += 1; }
                    }
                    CommandEntity::Mob(id) => {
                        if w.hurt_mob(id, 1000.0, &source).is_some() { killed += 1; }
                    }
                }
            }
            if killed == 0 { "No entity was killed".into() }
            else { format!("Killed {killed} entity(ies)") }
        }
        // `/function <id>` — instantiate from the datapack function library and
        // run every resulting command through this same dispatcher.
        "function" => {
            let Some(id) = parts.get(1).copied() else {
                return "Usage: function <namespace:path>".into();
            };
            if parts.len() > 2 {
                return "Usage: function <namespace:path>".into();
            }
            let function = {
                let library =
                    state.function_library.read().unwrap_or_else(|e| e.into_inner());
                library.get(id).cloned()
            };
            let Some(function) = function else {
                return format!("Unknown function {id}");
            };
            match function.instantiate(None) {
                Ok(commands) => run_function_commands(state, &commands),
                Err(error) => format!("Failed to instantiate {id}: {error}"),
            }
        }
        // `/reload` — re-read the datapack directory and rebuild the pack
        // selection plus the function library and tags
        // (`MinecraftServer.reloadResources`).
        "reload" => {
            if parts.len() > 1 {
                return "Usage: reload".into();
            }
            match state.reload_data_packs() {
                Ok(count) => {
                    // `ServerFunctionManager.postReload`: the `#minecraft:load`
                    // tag runs once after a reload.
                    let loaded = run_function_tag(state, crate::function::LOAD_FUNCTION_TAG);
                    format!("Reloaded {count} function(s); ran {loaded} load function(s)")
                }
                Err(error) => format!("Reload failed: {error}"),
            }
        }
        // `CreativeModeTabs` catalog inspection: `/creative tabs` lists the 14
        // registered tabs with their row/column, `/creative items <tab>` reports
        // how many display stacks the tab builds for the caller's permissions,
        // and `/creative search <query>` returns the creative search hits.
        "creative" => match parts.get(1).copied() {
            Some("tabs") => {
                if parts.len() > 2 {
                    return "Usage: creative tabs".into();
                }
                let rows: Vec<String> = crate::creative::CREATIVE_TABS
                    .iter()
                    .map(|tab| {
                        format!(
                            "{} ({:?} {})",
                            tab.id,
                            tab.row,
                            tab.column
                        )
                    })
                    .collect();
                format!("{} creative tabs: {}", rows.len(), rows.join(", "))
            }
            Some("items") => {
                let Some(id) = parts.get(2).copied() else {
                    return "Usage: creative items <tab>".into();
                };
                if parts.len() > 3 {
                    return "Usage: creative items <tab>".into();
                }
                let Some(tab) = crate::creative::tab(id) else {
                    return format!("Unknown creative tab {id}");
                };
                let params = crate::creative::DisplayParameters {
                    has_permissions: true,
                };
                let contents = crate::creative::build_contents(tab, params);
                format!("{} builds {} display stack(s)", tab.id, contents.len())
            }
            Some("search") => {
                let Some(query) = parts.get(2).copied() else {
                    return "Usage: creative search <query>".into();
                };
                let hits = crate::creative::search(query);
                if hits.is_empty() {
                    format!("No creative search results for {query}")
                } else {
                    let names: Vec<String> = hits
                        .iter()
                        .filter_map(|stack| {
                            stack
                                .item
                                .and_then(|id| crate::items::item_registry().name_of(id as usize))
                                .map(str::to_string)
                        })
                        .collect();
                    format!("{} creative search result(s): {}", hits.len(), names.join(", "))
                }
            }
            _ => "Usage: creative <tabs|items <tab>|search <query>>".into(),
        },
        // MC30 decorative entities: `/summon <type> <x> <y> <z>` for the
        // display / interaction entity types. Vanilla's `SummonCommand` also
        // takes an NBT argument; this slice spawns the position-only form and
        // leaves the NBT argument unmodeled (documented boundary).
        "summon" => {
            let Some(kind) = parts.get(1).copied() else {
                return "Usage: summon <block_display|item_display|text_display|interaction> <x> <y> <z>".into();
            };
            if parts.len() != 5 {
                return "Usage: summon <block_display|item_display|text_display|interaction> <x> <y> <z>".into();
            }
            let coord = |index: usize| parts.get(index).and_then(|v| v.parse::<f64>().ok());
            let (Some(x), Some(y), Some(z)) = (coord(2), coord(3), coord(4)) else {
                return "Usage: summon <type> <x> <y> <z> (coordinates must be numbers)".into();
            };
            let pos = (x, y, z);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            let spawned = match kind {
                "block_display" => {
                    w.spawn_display(crate::display::DisplayEntity::new(0, pos, 0.0, crate::display::DisplayKind::Block))
                }
                "item_display" => {
                    w.spawn_display(crate::display::DisplayEntity::new(0, pos, 0.0, crate::display::DisplayKind::Item))
                }
                "text_display" => {
                    w.spawn_display(crate::display::DisplayEntity::new(0, pos, 0.0, crate::display::DisplayKind::Text))
                }
                "interaction" => {
                    w.spawn_interaction(crate::display::Interaction::new(0, pos, 0.0))
                }
                _ => {
                    return format!("Unsupported summon type: {kind}");
                }
            };
            if spawned {
                format!("Summoned {kind} at {x}, {y}, {z}")
            } else {
                format!("Could not summon {kind} at {x}, {y}, {z}")
            }
        }
        // `PackRepository` lifecycle: `/datapack list|reload|enable|disable`.
        // Vanilla's `DataPackCommand` is GAMEMASTERS (`ROOT_COMMANDS` level
        // 2), which `dispatch_command` already gates before this arm runs.
        "datapack" => {
            let action = parts.get(1).copied().unwrap_or("");
            match action {
                "list" => {
                    let repository =
                        state.pack_repository.read().unwrap_or_else(|e| e.into_inner());
                    let available = repository.available_ids();
                    let selected = repository.selected_ids();
                    if available.is_empty() {
                        "No packs available".into()
                    } else {
                        format!(
                            "Available packs ({}): {}\nSelected packs ({}): {}",
                            available.len(),
                            available.join(", "),
                            selected.len(),
                            selected.join(", ")
                        )
                    }
                }
                "reload" => {
                    let mut repository =
                        state.pack_repository.write().unwrap_or_else(|e| e.into_inner());
                    match repository.reload() {
                        Ok(()) => {
                            let selected = repository.selected_ids();
                            format!(
                                "Reloaded packs; {} selected: {}",
                                selected.len(),
                                selected.join(", ")
                            )
                        }
                        Err(error) => format!("Pack reload failed: {error}"),
                    }
                }
                "enable" => {
                    let Some(id) = parts.get(2).copied() else {
                        return "Usage: datapack enable <pack>".into();
                    };
                    if parts.len() > 3 {
                        return "Usage: datapack enable <pack>".into();
                    }
                    let mut repository =
                        state.pack_repository.write().unwrap_or_else(|e| e.into_inner());
                    if repository.enable(id) {
                        format!("Enabled pack {id}")
                    } else {
                        format!("Could not enable pack {id}")
                    }
                }
                "disable" => {
                    let Some(id) = parts.get(2).copied() else {
                        return "Usage: datapack disable <pack>".into();
                    };
                    if parts.len() > 3 {
                        return "Usage: datapack disable <pack>".into();
                    }
                    let mut repository =
                        state.pack_repository.write().unwrap_or_else(|e| e.into_inner());
                    if repository.disable(id) {
                        format!("Disabled pack {id}")
                    } else {
                        format!("Could not disable pack {id}")
                    }
                }
                _ => "Usage: datapack <list|reload|enable|disable>".into(),
            }
        }
        "op" | "deop" => {
            if parts.len() != 2 || parts[1].starts_with('@') { return "Usage: op|deop <online player>".into(); }
            let grant = head == "op";
            match state.change_online_operator(parts[1], grant) {
                Ok(true) => format!("{} {}", if grant { "Granted operator to" } else { "Revoked operator from" }, parts[1]),
                Ok(false) => if grant { "Player is already an operator".into() } else { "Player is not an operator".into() },
                Err(error) => format!("Operator change failed: {error}"),
            }
        }
        "whitelist" => {
            if parts.len() != 2 {
                return "Usage: whitelist <on|off|list|reload>".to_owned();
            }
            match parts.get(1).copied() {
                Some("on") => match state.set_whitelist_enabled(true) {
                    Some(_) => "Whitelist is now enabled".to_owned(),
                    None => "Whitelist is already enabled".to_owned(),
                },
                Some("off") => match state.set_whitelist_enabled(false) {
                    Some(_) => "Whitelist is now disabled".to_owned(),
                    None => "Whitelist is already disabled".to_owned(),
                },
                Some("list") => {
                    let names = state.whitelist_names();
                    if names.is_empty() {
                        "There are no whitelisted players".to_owned()
                    } else {
                        format!("There are {} whitelisted player(s): {}", names.len(), names.join(", "))
                    }
                }
                Some("reload") => {
                    let _ = state.reload_whitelist();
                    "Whitelist reloaded".to_owned()
                }
                _ => "Usage: whitelist <on|off|list|reload>".to_owned(),
            }
        }
        "list" => {
            let players = state.players_mutex.lock().unwrap();
            let names: Vec<String> = players.iter().map(|p| p.name.clone()).collect();
            let count = players.len();
            if parts.len() > 1 && parts[1] == "players" {
                format!(
                    "There are {} of a max of {} players online: {}",
                    count,
                    state.max_players,
                    names.join(", ")
                )
            } else {
                format!("{} player(s) online", count)
            }
        }
        "say" => {
            let msg = parts[1..].join(" ");
            if msg.is_empty() { return "Usage: say <message>".to_string(); }
            let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
            queue_chat_packet(&mut world, CB_DISGUISED_CHAT,
                crate::chat_input::encode_announcement(&msg, "Server"), true);
            format!("[Server] {}", msg)
        }
        "stop" => {
            // All command entrypoints route this before acquiring the shared
            // command guard. Keep this branch defensive in case a future
            // internal caller bypasses dispatch_command.
            "Stop must be handled by the command dispatcher".into()
        }
        // E65: `setblock <x> <y> <z> <block>` / `getblock <x> <y> <z>` —
        // the vanilla `SetBlockCommand` / `DataCommands.getBlock` surface,
        // reduced to what a probe needs. `setblock` goes through
        // `Level#setBlockAndUpdate` (S2 neighbour notifications included) and
        // marks the chunk dirty for the Anvil save.
        "setblock" | "getblock" | "getstate" => {
            let num = |i: usize| parts.get(i).and_then(|s| s.parse::<i32>().ok());
            let pos = match (num(1), num(2), num(3)) {
                (Some(x), Some(y), Some(z)) => (x, y, z),
                _ => {
                    return "Usage: setblock <x> <y> <z> [block] | getblock|getstate <x> <y> <z>"
                        .into()
                }
            };
            // E96: `getblock` plus the wire state id and the out-of-band crop
            // `age` that id is built from.
            if head == "getstate" {
                let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                if let Err(error) = w.try_get_or_generate(pos.0 >> 4, pos.2 >> 4) {
                    return format!("Chunk storage error: {error}");
                }
                return match w.block(pos) {
                    Some(id) => {
                        let state = w.state_at(pos);
                        let name = crate::worldgen::block_name(id);
                        match crate::state_props::state_values(state) {
                            Some((_, pairs)) if !pairs.is_empty() => format!(
                                "{}[{}] state={} block_light={}",
                                name,
                                pairs
                                    .iter()
                                    .map(|(k, v)| format!("{k}={v}"))
                                    .collect::<Vec<_>>()
                                    .join(","),
                                state,
                                w.block_light_at(pos)
                            ),
                            _ => format!("{} state={} block_light={}", name, state, w.block_light_at(pos)),
                        }
                    }
                    None => "outside the world".into(),
                };
            }
            if head == "getblock" {
                // `Level#getBlock` loads the chunk on demand, so this also
                // exercises the E65 read path from the region file.
                let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                if let Err(error) = w.try_get_or_generate(pos.0 >> 4, pos.2 >> 4) {
                    return format!("Chunk storage error: {error}");
                }
                return match w.block(pos) {
                    Some(id) => crate::worldgen::block_name(id),
                    None => "outside the world".into(),
                };
            }
            // E97: `wall_torch[facing=east]` — split the property list off.
            let spec = parts.get(4).copied().unwrap_or("air");
            let (name, props) = match spec.split_once('[') {
                Some((n, rest)) => {
                    let mut list = Vec::new();
                    for kv in rest.trim_end_matches(']').split(',') {
                        if let Some((k, v)) = kv.split_once('=') {
                            list.push((k.trim(), v.trim()));
                        }
                    }
                    (n, list)
                }
                None => (spec, Vec::new()),
            };
            let Some(id) = crate::worldgen::block_id(name) else {
                return format!("Unknown block: {name}");
            };
            let ok = {
                let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                if let Err(error) = w.try_get_or_generate(pos.0 >> 4, pos.2 >> 4) {
                    return format!("Chunk storage error: {error}");
                }
                if props.is_empty() {
                    w.set_block(pos, id)
                } else {
                    w.set_block_with_props(pos, id, &props)
                }
            };
            if ok {
                format!("Changed the block at {}, {}, {} to {}", pos.0, pos.1, pos.2, name)
            } else {
                format!("Cannot place block outside of the world at {}, {}, {}", pos.0, pos.1, pos.2)
            }
        }
        // E66: `give <item> [count]` — the vanilla `GiveCommand` reduced to
        // "put it in every online inventory" (the probe uses it to exercise the
        // inventory wire without a creative client).
        // E71: `damage <n>` — wear the selected stack of every online player.
        // A test hook for the durability bar: mining 32 blocks through the
        // window harness is not feasible, but the wire path (CB 19 with the
        // DAMAGE component) is exactly the same one.
        "damage" => {
            let amount: u32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(1);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            if w.inventories.is_empty() {
                return "No player is online".into();
            }
            let keys: Vec<u64> = w.inventories.keys().copied().collect();
            let mut broke = 0;
            for k in &keys {
                if w.hurt_held_tool(*k, amount).is_some() {
                    broke += 1;
                }
            }
            format!("Damaged the held item by {} ({} broke)", amount, broke)
        }
        // E73: player vitals surface (M1-1). The tick loop pushes the change
        // out as CB 59/95/94 on the next 20 Hz step.
        // E76: `/time` 与 `/weather`（事件进队列，下一 tick 广播 CB 103/37）。
        "time" => {
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            match parts.get(1).copied() {
                Some("set") => {
                    let raw = parts.get(2).copied().unwrap_or("day");
                    let Some(target) = crate::worldclock::named_time(raw)
                        .or_else(|| crate::worldclock::parse_time_ticks(raw).ok())
                    else {
                        return "Usage: time set <day|noon|night|midnight|ticks[t|s]>".into();
                    };
                    if w.clock.day_time == target {
                        return format!(
                            "Time is already {} (phase {}, gameTime {})",
                            target,
                            w.clock.phase(),
                            w.clock.game_time
                        )
                        .into();
                    }
                    w.set_time(target);
                    let clock = w.clock;
                    format!(
                        "Set the time to {} (phase {}, gameTime {})",
                        target,
                        clock.phase(),
                        clock.game_time
                    )
                }
                Some("add") => {
                    let raw = parts.get(2).copied().unwrap_or("0");
                    match crate::worldclock::parse_time_ticks(raw) {
                        Ok(ticks) => {
                            w.add_time(ticks);
                            format!(
                                "Added {} ticks (phase {}, total {})",
                                ticks,
                                w.clock.phase(),
                                w.clock.day_time
                            )
                        }
                        Err(_) => "Usage: time add <ticks[t|s]>".into(),
                    }
                }
                // Native `TimeCommand#setPaused`：已是目标状态时抛
                // `commands.time.pause.already_paused` / `already_running`，
                // 否则改 `ClockState.paused` 并广播一次完整时钟同步。
                Some("pause") => {
                    if w.clock.paused {
                        "Time is already paused".into()
                    } else {
                        w.set_clock_paused(true);
                        "Time paused".into()
                    }
                }
                Some("resume") => {
                    if !w.clock.paused {
                        "Time is already running".into()
                    } else {
                        w.set_clock_paused(false);
                        "Time resumed".into()
                    }
                }
                // Native `TimeCommand#setRate`：`FloatArgumentType.floatArg`
                // 的合法区间是 `[1e-5, 1000]`（`MAX_CLOCK_RATE`），已是同值时
                // 抛 `commands.time.rate.already_same`。
                Some("rate") => {
                    let raw = parts.get(2).copied().unwrap_or("");
                    let Ok(rate) = raw.parse::<f32>() else {
                        return "Usage: time rate <rate>".into();
                    };
                    if !(1.0e-5f32..=1000.0f32).contains(&rate) || !rate.is_finite() {
                        return "Usage: time rate <rate>".into();
                    }
                    if w.clock.rate == rate {
                        format!("Time rate is already {rate}")
                    } else {
                        w.set_clock_rate(rate);
                        format!("Set the time rate to {rate}")
                    }
                }
                // vanilla `/time query daytime` 打印的就是 `dayTime`
                _ => format!(
                    "The time is {} (phase {}, day {}, {}, gameTime {})",
                    w.clock.day_time,
                    w.clock.phase(),
                    w.clock.day_time / crate::worldclock::TICKS_PER_DAY,
                    if w.clock.is_night() { "night" } else { "day" },
                    w.clock.game_time
                ),
            }
        }
        "weather" => {
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            let kind = parts.get(1).copied().unwrap_or("clear");
            let requested = parts.get(2).map(|s| s.parse::<i32>());
            match kind {
                // 原生 `WeatherCommand`：clear 设置 `clear_weather_time`，
                // rain/thunder 清零它并同时设置 rain 与 thunder 的时长。
                "clear" => {
                    let duration = match requested {
                        Some(Ok(value)) => value,
                        Some(Err(_)) => return "Usage: weather <clear|rain|thunder> [ticks]".into(),
                        None => w.sample_weather_duration(
                            crate::worldclock::RAIN_DELAY_MIN,
                            crate::worldclock::RAIN_DELAY_MAX,
                        ),
                    };
                    w.set_weather(duration, 0, false, false);
                    "Weather changed to clear".into()
                }
                "rain" => {
                    let duration = match requested {
                        Some(Ok(value)) => value,
                        Some(Err(_)) => return "Usage: weather <clear|rain|thunder> [ticks]".into(),
                        None => w.sample_weather_duration(
                            crate::worldclock::RAIN_DURATION_MIN,
                            crate::worldclock::RAIN_DURATION_MAX,
                        ),
                    };
                    w.set_weather(0, duration, true, false);
                    "Weather changed to rain".into()
                }
                "thunder" => {
                    let duration = match requested {
                        Some(Ok(value)) => value,
                        Some(Err(_)) => return "Usage: weather <clear|rain|thunder> [ticks]".into(),
                        None => w.sample_weather_duration(
                            crate::worldclock::THUNDER_DURATION_MIN,
                            crate::worldclock::THUNDER_DURATION_MAX,
                        ),
                    };
                    w.set_weather(0, duration, true, true);
                    "Weather changed to thunder".into()
                }
                _ => "Usage: weather <clear|rain|thunder> [ticks]".into(),
            }
        }
        // 原生 `TickCommand`：服务端 tickrate / freeze / step / sprint。
        // `ServerTickRateManager` 的状态放在 `BlockWorld`，由 `tick_world_at`
        // 消费；任何改变都通过 CB 130 `ticking_state` 通知客户端
        // （`ServerTickRateManager#updateJoiningPlayer` / `broadcast...`）。
        "tick" => {
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            let sub = parts.get(1).copied().unwrap_or("query");
            let mut state_changed = false;
            let reply = match sub {
                "query" => format!(
                    "Tick rate: {} (frozen {}, {} step(s), {} sprint tick(s) left)",
                    w.tick_rate, w.tick_frozen, w.tick_steps_remaining, w.tick_sprint_remaining
                ),
                "rate" => {
                    let raw = parts.get(2).copied().unwrap_or("");
                    let Ok(rate) = raw.parse::<f32>() else {
                        return "Usage: tick rate <1..10000>".into();
                    };
                    if !(1.0f32..=10_000.0f32).contains(&rate) || !rate.is_finite() {
                        return "Usage: tick rate <1..10000>".into();
                    }
                    w.tick_rate = rate;
                    state_changed = true;
                    format!("Set the tick rate to {rate}")
                }
                "freeze" | "unfreeze" => {
                    let freeze = sub == "freeze";
                    if freeze {
                        w.tick_steps_remaining = 0;
                        w.tick_sprint_remaining = 0;
                    }
                    w.tick_frozen = freeze;
                    state_changed = true;
                    format!("The server is now {}", if freeze { "frozen" } else { "running" })
                }
                "step" => {
                    if parts.get(2).copied() == Some("stop") {
                        if w.tick_steps_remaining == 0 {
                            return "Not stepping forward".into();
                        }
                        w.tick_steps_remaining = 0;
                        "Stopped stepping forward".into()
                    } else {
                        let raw = parts.get(2).copied().unwrap_or("1");
                        let Ok(ticks) = crate::worldclock::parse_time_ticks(raw) else {
                            return "Usage: tick step [time]".into();
                        };
                        if ticks < 1 {
                            return "Usage: tick step [time]".into();
                        }
                        if !w.tick_frozen {
                            return "Cannot step: the server is not frozen".into();
                        }
                        w.tick_steps_remaining = ticks as u32;
                        state_changed = true;
                        format!("Stepping {ticks} tick(s) forward")
                    }
                }
                "sprint" => {
                    if parts.get(2).copied() == Some("stop") {
                        if w.tick_sprint_remaining == 0 {
                            return "Not sprinting".into();
                        }
                        w.tick_sprint_remaining = 0;
                        state_changed = true;
                        "Stopped sprinting".into()
                    } else {
                        let raw = parts.get(2).copied().unwrap_or("60s");
                        let Ok(ticks) = crate::worldclock::parse_time_ticks(raw) else {
                            return "Usage: tick sprint [time]".into();
                        };
                        if ticks < 1 {
                            return "Usage: tick sprint [time]".into();
                        }
                        w.tick_sprint_remaining = ticks as u32;
                        state_changed = true;
                        format!("Sprinting for {ticks} tick(s)")
                    }
                }
                _ => "Usage: tick <query|rate|freeze|unfreeze|step|sprint>".into(),
            };
            if state_changed {
                let payload = crate::game_packets_extra::encode_ticking_state(
                    w.tick_rate,
                    w.tick_frozen,
                );
                w.pending_client_packets
                    .push((crate::game_packets_data::CB_TICKING_STATE, payload));
            }
            reply
        }
        "worldborder" => {
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            // 原生 `WorldBorderCommand` 的根子命令：get / set / center / damage /
            // warning / add。`damage|warning` 下的二级词由这里合并处理。
            let sub = parts.get(1).copied().unwrap_or("get");
            let (action, args) = match sub {
                // `damage amount <n>` / `damage buffer <n>`: the second word selects.
                "damage" => match parts.get(2).copied() {
                    Some("buffer") => ("damage_buffer", parts.get(3..).unwrap_or(&[]).to_vec()),
                    _ => ("damage", parts.get(3..).unwrap_or(&[]).to_vec()),
                },
                "warning" => match parts.get(2).copied() {
                    Some("time") => ("warning_time", parts.get(3..).unwrap_or(&[]).to_vec()),
                    _ => ("warning", parts.get(3..).unwrap_or(&[]).to_vec()),
                },
                other => (other, parts.get(2..).unwrap_or(&[]).to_vec()),
            };
            match w.apply_world_border(action, &args) {
                Ok(message) => {
                    // 改完立即向在线客户端广播新边界状态（原版由
                    // `BorderChangeListener` 产生 44/90/91/92/93/94）。
                    let center = (w.border.center_x, w.border.center_z);
                    let size = w.border_extent.size;
                    let from = w.border_extent.from;
                    let to = w.border_extent.to;
                    let lerping = w.border_extent.is_lerping();
                    let remaining = (w.border_extent.lerp_end - w.clock.game_time).max(0);
                    let warning_time = w.border.warning_time.max(0) as u32;
                    let warning_blocks = w.border.warning_blocks.max(0) as u32;
                    w.pending_client_packets.push((
                        crate::game_packets_data::CB_SET_BORDER_CENTER,
                        crate::game_packets_extra::encode_set_border_center(center),
                    ));
                    if lerping {
                        w.pending_client_packets.push((
                            crate::game_packets_data::CB_SET_BORDER_LERP_SIZE,
                            crate::game_packets_extra::encode_set_border_lerp_size(
                                from, to, remaining,
                            ),
                        ));
                    } else {
                        w.pending_client_packets.push((
                            crate::game_packets_data::CB_SET_BORDER_SIZE,
                            crate::game_packets_extra::encode_set_border_size(size),
                        ));
                    }
                    w.pending_client_packets.push((
                        crate::game_packets_data::CB_SET_BORDER_WARNING_DELAY,
                        crate::game_packets_extra::encode_set_border_warning_delay(warning_time),
                    ));
                    w.pending_client_packets.push((
                        crate::game_packets_data::CB_SET_BORDER_WARNING_DISTANCE,
                        crate::game_packets_extra::encode_set_border_warning_distance(
                            warning_blocks,
                        ),
                    ));
                    message
                }
                Err(error) => error,
            }
        }
        "hurt" | "hurtat" | "heal" | "xp" | "defaultgamemode" | "vitals" | "respawn" | "kill"
        | "mobs" | "mobhurt" | "spawnmob" | "ignite" | "mobpos" | "feed"
        | "shoot" | "arrows"
        | "debug"
        | "dialog"
        | "minecart"
        | "tame" | "baby" | "trade" | "select_trade"
        | "food" | "eat" | "difficulty" | "exhaust" | "gamerule" | "session" | "rotate"
        | "pos" | "craft" | "craft3" | "furnace" | "inv" | "container" => {
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            if w.inventories.is_empty() {
                return "No player is online".into();
            }
            let keys: Vec<u64> = w.inventories.keys().copied().collect();
            let mut lines = Vec::new();
            match head {
                "hurt" => {
                    // `hurt <amount> [damage_type]` — E74 完整管线
                    // （护甲/抗性/吸收/冷却/击退）。
                    let amount: f32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(1.0);
                    let type_name: &'static str = parts
                        .get(2)
                        .and_then(|t| crate::combat::DAMAGE_TYPES.iter().copied().find(|n| n == t))
                        .unwrap_or("generic");
                    let source = crate::damage::DamageSource::of_type(type_name);
                    for k in &keys {
                        match w.hurt_player(*k, amount, &source) {
                            Some(outcome) => {
                                let v = w.player_vitals(*k).unwrap_or_default();
                                lines.push(format!(
                                    "hurt {} {:.1} (absorbed {:.1}) -> health {:.1}",
                                    type_name, outcome.health_lost, outcome.absorbed, v.health
                                ));
                            }
                            None => {
                                let v = w.player_vitals(*k).unwrap_or_default();
                                lines.push(format!(
                                    "hurt {} ignored (immune/cooldown) -> health {:.1}",
                                    type_name, v.health
                                ));
                            }
                        }
                    }
                }

                "inv" => {
                    for k in &keys {
                        if let Some(inv) = w.inventories.get(k) {
                            let parts: Vec<String> = inv
                                .entries()
                                .iter()
                                .map(|(slot, stack)| {
                                    let name = stack
                                        .item
                                        .and_then(|i| crate::items::item_registry()
                                            .name_of(i as usize))
                                        .unwrap_or("air");
                                    format!("{}:{name}x{}", slot, stack.count)
                                })
                                .collect();
                            lines.push(format!("inv {}", parts.join(" ")));
                        }
                    }
                }
                "container" => {
                    // `container install <x> <y> <z> [chest|hopper]`
                    // `container put <x> <y> <z> <slot> <item> <count>`
                    // `container show <x> <y> <z>`
                    let num = |i: usize| parts.get(i).and_then(|v| v.parse::<i32>().ok());
                    let pos = match (num(2), num(3), num(4)) {
                        (Some(x), Some(y), Some(z)) => (x, y, z),
                        _ => { lines.push("usage: container <install|put|show> <x> <y> <z> ...".to_string()); return lines.join("
"); }
                    };
                    match parts.get(1).copied().unwrap_or("show") {
                        "install" => {
                            let kind = parts.get(5).copied().unwrap_or("chest");
                            let id = if kind == "hopper" { "minecraft:hopper" } else { "minecraft:chest" };
                            let cx = pos.0 >> 4;
                            let cz = pos.2 >> 4;
                            let chunk = match w.try_get_or_generate(cx, cz) {
                                Ok(chunk) => chunk,
                                Err(error) => {
                                    lines.push(format!("Chunk storage error: {error}"));
                                    return lines.join("\n");
                                }
                            };
                            if !chunk.block_entities.iter().any(|be| (be.x, be.y, be.z) == pos) {
                                chunk.block_entities.push(
                                    crate::feature_placement::BlockEntity {
                                        x: pos.0, y: pos.1, z: pos.2,
                                        id: id.to_string(),
                                        data: crate::nbt::Compound::new(),
                                    },
                                );
                            }
                            w.mark_chunk_dirty(cx, cz);
                            w.block_entities.ensure_container(
                                pos,
                                if kind == "hopper" {
                                    crate::block_entities::ContainerKind::Hopper
                                } else {
                                    crate::block_entities::ContainerKind::Chest
                                },
                            );
                            lines.push(format!("container installed at {:?} ({id})", pos));
                        }
                        "put" => {
                            let slot: usize = parts.get(5).and_then(|v| v.parse().ok()).unwrap_or(0);
                            let name = parts.get(6).copied().unwrap_or("dirt");
                            let count: u32 = parts.get(7).and_then(|v| v.parse().ok()).unwrap_or(1);
                            match crate::items::item_registry().id_of(name) {
                                Some(item) => {
                                    let mut slots = w.block_entities.slots_of(pos).unwrap_or_default();
                                    if slot >= slots.len() {
                                        slots.resize(slot + 1, crate::block_entities::ItemStack::EMPTY);
                                    }
                                    slots[slot] = crate::block_entities::ItemStack::of(item as u32, count);
                                    w.block_entities.set_slots(pos, &slots);
                                    w.mark_chunk_dirty(pos.0 >> 4, pos.2 >> 4);
                                    lines.push(format!("container put {name} x{count} at slot {slot}"));
                                }
                                None => lines.push(format!("unknown item: {name}")),
                            }
                        }
                        _ => {
                            match w.block_entities.slots_of(pos) {
                                Some(slots) => {
                                    let entries: Vec<String> = slots.iter().enumerate()
                                        .filter(|(_, s)| !s.is_empty())
                                        .map(|(i, s)| {
                                            let name = crate::items::item_registry()
                                                .name_of(s.item.unwrap_or(0) as usize).unwrap_or("air");
                                            format!("{}:{}x{}", i, name, s.count)
                                        }).collect();
                                    lines.push(format!("container {:?} [{}]", pos, entries.join(" ")));
                                }
                                None => lines.push(format!("no container at {:?}", pos)),
                            }
                        }
                    }
                }
                "trade" => {
                    // `trade show|select <idx>|do|profession <name>`
                    let key = *keys.first().unwrap_or(&0);
                    let sub = parts.get(1).copied().unwrap_or("show");
                    // Legacy `trade <id> [profession]` (E127 probe): an
                    // open-trading-screen request, not an E129 sub-command.
                    if sub.parse::<u32>().is_ok() {
                        // E127 debug: `trade <id> [profession]` —— 顺序发 CB 60 + CB 53。
                        let id: u32 = parts.get(1).and_then(|v| v.parse().ok()).unwrap_or(0);
                        let profession = match parts.get(2).copied() {
                            Some(p) if crate::e127::profession_id(p) != 0 || p == "none" => p,
                            _ => crate::e127::profession_for_entity(id),
                        };
                        let chosen = if profession == "none" { "farmer" } else { profession };
                        let p: &'static str =
                            crate::e127::profession_by_name(chosen).unwrap_or("farmer");
                        w.villager_professions.insert(id, p);
                        w.pending_client_packets.push((
                            CB_OPEN_SCREEN, crate::e127::encode_open_merchant_screen(1),
                        ));
                        w.pending_client_packets.push((
                            CB_MERCHANT_OFFERS, crate::e127::encode_villager_offers(1, p),
                        ));
                        lines.push(format!("trade {id} {p}"));
                    } else {
                    match sub {
                        "select" => {
                            let idx: u32 = parts.get(2).and_then(|v| v.parse().ok()).unwrap_or(0);
                            w.selected_trades.insert(key, idx);
                            lines.push(format!("trade select {idx}"));
                        }
                        "profession" => {
                            let name = parts.get(2).copied().unwrap_or("farmer");
                            let Some(villager) = w.trading_villager(key) else {
                                lines.push("trade profession: no open merchant".into());
                                return lines.join("\n");
                            };
                            let p: &'static str =
                                crate::e127::profession_by_name(name).unwrap_or("farmer");
                            w.villager_professions.insert(villager, p);
                            // Rebuild the cached offers so the new
                            // profession's price ladder takes effect.
                            w.merchants.remove(&villager);
                            let offers = w.open_merchant(villager, p).wire_offers();
                            lines.push(format!("trade profession {p} ({} offers)", offers.len()));
                        }
                        "do" => {
                            let Some(villager) = w.trading_villager(key) else {
                                lines.push("trade do: no open merchant".into());
                                return lines.join("\n");
                            };
                            let selected = w.selected_trades.get(&key).copied().unwrap_or(0);
                            match w.try_trade(key, villager, selected) {
                                Some((a, b, item, count, xp)) => {
                                    let name = crate::items::item_registry()
                                        .name_of(item as usize)
                                        .unwrap_or("air")
                                        .to_string();
                                    lines.push(format!(
                                        "trade ok spent_a {a} spent_b {b} -> {name} x{count} xp {xp}"
                                    ));
                                }
                                None => lines.push("trade refused".into()),
                            }
                        }
                        _ => {
                            let Some(villager) = w.trading_villager(key) else {
                                lines.push("trade: no open merchant".into());
                                return lines.join("\n");
                            };
                            let profession = w.villager_profession(villager);
                            let (level, xp, rows) = {
                                let m = w.open_merchant(villager, profession);
                                let rows: Vec<(u32, u32, u32, u32, i32, u32, bool)> = m
                                    .offers
                                    .iter()
                                    .map(|o| {
                                        (
                                            o.cost_a.0,
                                            o.cost_a_count(),
                                            o.uses,
                                            o.max_uses,
                                            o.demand,
                                            o.xp,
                                            o.is_out_of_stock(),
                                        )
                                    })
                                    .collect();
                                (m.villager_level, m.villager_xp, rows)
                            };
                            let selected = w.selected_trades.get(&key).copied().unwrap_or(0);
                            let mut text = format!(
                                "trade villager {villager} profession {profession} level {level} xp {xp} selected {selected}"
                            );
                            for (i, (cost_a, need_a, uses, max_uses, demand, xp, out)) in
                                rows.iter().enumerate()
                            {
                                text.push_str(&format!(
                                    "\n  [{i}] cost_a {cost_a}x{need_a} uses {uses}/{max_uses} demand {demand} xp {xp} stock {}",
                                    if *out { "out" } else { "in" },
                                ));
                            }
                            lines.push(text);
                        }
                    }
                    }
                }

                "furnace" => {
                    let key = *keys.first().unwrap_or(&0);
                    // R04.2c: debug commands target the BE the player is
                    // currently viewing (or the sentinel debug position),
                    // never a per-player furnace runtime.
                    let fkey = w.furnace_debug_key(key);
                    let sub = parts.get(1).copied().unwrap_or("show");
                    match sub {
                        "put" => {
                            let slot: i16 = parts.get(2).and_then(|v| v.parse().ok()).unwrap_or(0);
                            let name = parts.get(3).copied().unwrap_or("air");
                            let count: u32 = parts.get(4).and_then(|v| v.parse().ok()).unwrap_or(1);
                            let item = crate::items::item_registry().id_of(name);
                            match item {
                                Some(item) => {
                                    let stack = if count == 0 {
                                        crate::inventory::Stack::EMPTY
                                    } else {
                                        crate::inventory::Stack::of(item as u32, count)
                                    };
                                    let f = w.furnaces.entry(fkey).or_insert_with(
                                        || crate::furnace::FurnaceRuntime::new(0));
                                    let ok = f.set_slot(slot, stack);
                                    lines.push(format!("furnace put {slot} {name} x{count} -> {ok}"));
                                }
                                None => lines.push(format!("unknown item: {name}")),
                            }
                        }
                        "kind" => {
                            let kind: u8 = parts.get(2).and_then(|v| v.parse().ok()).unwrap_or(0);
                            w.furnaces.insert(fkey, crate::furnace::FurnaceRuntime::new(kind.min(3)));
                            lines.push(format!("furnace kind {kind}"));
                        }
                        "fast" => {
                            let ticks: u32 = parts.get(2).and_then(|v| v.parse().ok()).unwrap_or(200);
                            w.fast_forward_furnace(key, ticks.min(20_000));
                            lines.push(format!("furnace fast {ticks}"));
                        }
                        _ => {
                            let f = w.furnaces.entry(fkey).or_insert_with(
                                || crate::furnace::FurnaceRuntime::new(0));
                            let name = |s: crate::inventory::Stack| {
                                s.item
                                    .and_then(|i| crate::items::item_registry().name_of(i as usize))
                                    .unwrap_or("air")
                                    .to_string()
                            };
                            lines.push(format!(
                                "furnace kind {} input {}x{} fuel {}x{} output {}x{} burn {} progress {} xp {:.2}",
                                f.kind, name(f.input.clone()), f.input.count,
                                name(f.fuel.clone()), f.fuel.count,
                                name(f.output.clone()), f.output.count,
                                f.burn_time, f.cook_progress, f.pending_experience()
                            ));
                        }
                    }
                }
                "craft3" => {
                    let key = *keys.first().unwrap_or(&0);
                    let sub = parts.get(1).copied().unwrap_or("show");
                    match sub {
                        "put" => {
                            let slot: i16 = parts.get(2).and_then(|v| v.parse().ok()).unwrap_or(1);
                            let name = parts.get(3).copied().unwrap_or("air");
                            let count: u32 = parts.get(4).and_then(|v| v.parse().ok()).unwrap_or(1);
                            let item = crate::items::item_registry().id_of(name);
                            match item {
                                Some(item) => {
                                    let stack = if count == 0 {
                                        crate::inventory::Stack::EMPTY
                                    } else {
                                        crate::inventory::Stack::of(item as u32, count)
                                    };
                                    let ok = w.workbenches.entry(key).or_default()
                                        .set_slot(slot, stack);
                                    lines.push(format!("craft3 put {slot} {name} x{count} -> {ok}"));
                                }
                                None => lines.push(format!("unknown item: {name}")),
                            }
                        }
                        "take" => {
                            let produced = {
                                let wb = w.workbenches.entry(key).or_default();
                                wb.take_result(&crate::inventory::Stack::EMPTY)
                            };
                            match produced {
                                Some((stack, _)) => {
                                    w.join_inventory(key).add(
                                        stack.item.expect("result has an item"),
                                        stack.count - 0,
                                    );
                                    lines.push(format!("craft3 take -> x{}", stack.count));
                                }
                                None => lines.push("craft3 take -> no result".to_string()),
                            }
                        }
                        _ => {
                            let wb = w.workbenches.entry(key).or_default();
                            let name = |s: crate::inventory::Stack| {
                                s.item
                                    .and_then(|i| crate::items::item_registry().name_of(i as usize))
                                    .unwrap_or("air")
                                    .to_string()
                            };
                            let cells: Vec<String> = wb.grid.iter()
                                .map(|s| format!("{}x{}", name(s.clone()), s.count)).collect();
                            lines.push(format!(
                                "craft3 grid [{}] result {} x{}",
                                cells.join(" "), name(wb.result.clone()), wb.result.count
                            ));
                        }
                    }
                }
                "craft" => {
                    // `craft put <menuSlot 1..4> <item> [count]` /
                    // `craft take` / `craft show`
                    match parts.get(1).copied().unwrap_or("show") {
                        "put" => {
                            let slot: i16 = parts.get(2).and_then(|v| v.parse().ok()).unwrap_or(1);
                            let name = parts.get(3).copied().unwrap_or("dirt");
                            let count: u32 = parts.get(4).and_then(|v| v.parse().ok()).unwrap_or(1);
                            let item = crate::items::item_registry().id_of(name);
                            match item {
                                Some(item) => {
                                    let stack = crate::inventory::Stack::of(item as u32, count);
                                    let ok = w.craft_set(*keys.first().unwrap_or(&0), slot, stack);
                                    lines.push(format!("craft put {slot} {name} x{count} -> {ok}"));
                                }
                                None => lines.push(format!("unknown item: {name}")),
                            }
                        }
                        "take" => {
                            let key = *keys.first().unwrap_or(&0);
                            // R02: the RCON debug path goes through the same
                            // authoritative engine, then moves the produced
                            // stack from the cursor into the inventory (and
                            // clears the cursor) so nothing is duplicated.
                            let state_id = w.craft_state(key).state_id as u32;
                            let outcome = w.click_player_menu(
                                key,
                                &crate::containers::Click {
                                    container_id: 0,
                                    state_id,
                                    slot: 0,
                                    button: 0,
                                    input: 0,
                                    changed_slots: Vec::new(),
                                    carried: crate::inventory::Stack::EMPTY,
                                    changed_hashed: Vec::new(),
                                    carried_hashed: crate::containers::HashedStack::EMPTY,
                                },
                            );
                            match outcome {
                                Some(o) if o.carried.item.is_some() => {
                                    let carried = o.carried;
                                    let left = w.join_inventory(key).add(
                                        carried.item.unwrap_or(0),
                                        carried.count,
                                    );
                                    w.crafting.entry(key).or_default().carried =
                                        crate::inventory::Stack::EMPTY;
                                    lines.push(format!(
                                        "craft take -> {} x{}",
                                        carried
                                            .item
                                            .and_then(|i| crate::items::item_registry()
                                                .name_of(i as usize))
                                            .unwrap_or("nothing"),
                                        carried.count - left
                                    ))
                                }
                                _ => lines.push("craft take -> no result".to_string()),
                            }
                        }
                        _ => {
                            let rt = w.craft_state(*keys.first().unwrap_or(&0));
                            let name = |s: crate::inventory::Stack| {
                                s.item
                                    .and_then(|i| crate::items::item_registry().name_of(i as usize))
                                    .unwrap_or("air")
                                    .to_string()
                            };
                            lines.push(format!(
                                "craft grid [{} x{}, {} x{}, {} x{}, {} x{}] result {} x{}",
                                name(rt.grid[0].clone()), rt.grid[0].count,
                                name(rt.grid[1].clone()), rt.grid[1].count,
                                name(rt.grid[2].clone()), rt.grid[2].count,
                                name(rt.grid[3].clone()), rt.grid[3].count,
                                name(rt.result.clone()), rt.result.count
                            ));
                        }
                    }
                }
                "pos" => {
                    for k in &keys {
                        let p = w.players.get(k).copied().unwrap_or((0.0, 0.0, 0.0));
                        let r = w.player_rot.get(k).copied().unwrap_or((0.0, 0.0));
                        lines.push(format!(
                            "pos {:.3} {:.3} {:.3} yaw {:.3} pitch {:.3}",
                            p.0, p.1, p.2, r.0, r.1
                        ));
                    }
                }
                "session" => {
                    let c = w.session_counters;
                    lines.push(format!(
                        "session teleport_acks {} chunk_batch_acks {} client_tick_ends {} \
                         player_loaded {} unknown_packets {} desired_x100 {} last_ack {} \
                         client_info {} view {} hand {} lang_len {} chat_cmds {} \
                         block_ticks {}",
                        c.teleport_acks, c.chunk_batch_acks, c.client_tick_ends,
                        c.player_loaded, c.unknown_packets,
                        c.desired_chunks_per_tick_x100, c.last_teleport_ack,
                        c.client_information_seen, c.client_view_distance,
                        c.client_main_hand, c.client_language_len,
                        c.chat_commands_executed, c.block_ticks_removed
                    ));
                }
                "rotate" => {
                    let yaw: f32 = parts.get(1).and_then(|v| v.parse().ok()).unwrap_or(0.0);
                    let pitch: f32 = parts.get(2).and_then(|v| v.parse().ok()).unwrap_or(0.0);
                    w.pending_rotation = Some((yaw, pitch));
                    lines.push(format!("rotate -> yaw {yaw} pitch {pitch} (CB 69)"));
                }
                "gamerule" => {
                    // Native `data/minecraft/game_rules.dat` 是权威值；命令只读写
                    // 这一张表，两个已有消费者（自然回血、randomTickSpeed）
                    // 由 `apply_game_rule` 一并同步。
                    let name = parts.get(1).copied().unwrap_or("");
                    if name.is_empty() {
                        // 原生 `gamerule` 无参数时列出全部规则。
                        let mut all: Vec<(String, String)> = w
                            .game_rules
                            .entries()
                            .into_iter()
                            .map(|(key, value)| (key, value.as_wire_string()))
                            .collect();
                        all.sort();
                        for (key, value) in all {
                            lines.push(format!("{key} = {value}"));
                        }
                    } else {
                        match w.apply_game_rule(name, parts.get(2).copied()) {
                            Ok(Some(value)) => lines.push(format!("{name} = {value}")),
                            Ok(None) => lines.push(format!("unknown gamerule: {name}")),
                            Err(error) => lines.push(error),
                        }
                    }
                }
                "food" => {
                    // `food <level> [saturation]`
                    let level: i32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(20);
                    let saturation: Option<f32> =
                        parts.get(2).and_then(|s| s.parse::<f32>().ok());
                    for k in &keys {
                        let ok = w.set_food(*k, level, saturation);
                        let v = w.player_vitals(*k).unwrap_or_default();
                        lines.push(format!(
                            "food {ok} -> food {} saturation {:.2} exhaustion {:.3}",
                            v.food, v.saturation, v.exhaustion
                        ));
                    }
                }
                "eat" => {
                    // `eat <nutrition> <saturation_modifier>`
                    let nutrition: i32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(4);
                    let modifier: f32 =
                        parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0.6);
                    for k in &keys {
                        let ok = w.eat_food(*k, nutrition, modifier);
                        let v = w.player_vitals(*k).unwrap_or_default();
                        lines.push(format!(
                            "eat {ok} -> food {} saturation {:.2}",
                            v.food, v.saturation
                        ));
                    }
                }
                "exhaust" => {
                    // `exhaust <amount>` —— 直接累积疲劳（调试/探针用）。
                    let amount: f32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(4.0);
                    for k in &keys {
                        w.cause_exhaustion(*k, amount);
                        let v = w.player_vitals(*k).unwrap_or_default();
                        lines.push(format!(
                            "exhaust -> food {} saturation {:.2} exhaustion {:.3}",
                            v.food, v.saturation, v.exhaustion
                        ));
                    }
                }
                "difficulty" => {
                    // `difficulty <0-3>` 或 `difficulty peaceful|easy|normal|hard`
                    let parsed = parts.get(1).map(|s| s.to_ascii_lowercase());
                    let difficulty = parsed.as_deref().and_then(|name| {
                        crate::food::Difficulty::from_id(
                            match name {
                                "peaceful" | "0" => 0,
                                "easy" | "1" => 1,
                                "normal" | "2" => 2,
                                "hard" | "3" => 3,
                                _ => return None,
                            },
                        )
                    });
                    match difficulty {
                        Some(d) => {
                            w.difficulty = d;
                            // E118: the difficulty change now also reaches the
                            // client as CB 10 (E107 encoder, real send site).
                            w.pending_client_packets.push((
                                crate::game_packets_data::CB_CHANGE_DIFFICULTY,
                                crate::game_packets_extra::encode_change_difficulty(
                                    d.id() as u32,
                                    false,
                                ),
                            ));
                            lines.push(format!("difficulty {}", d.name()));
                        }
                        None => lines.push(
                            "usage: difficulty <peaceful|easy|normal|hard>".to_string(),
                        ),
                    }
                }
                "spawnmob" => {
                    // `spawnmob <path> [dx] [dy] [dz]` —— 在玩家身边放一只生物，
                    // 让探针有一个确定的实体 id 与血量（不依赖 S3 的自然生成）。
                    let path = parts.get(1).copied().unwrap_or("zombie");
                    let Some(type_id) = crate::entity_types::ENTITY_TYPES.id_of(path) else {
                        lines.push(format!("unknown entity: {path}"));
                        return lines.join("
");
                    };
                    let base = w.players.get(&keys[0]).copied().unwrap_or((0.0, 64.0, 0.0));
                    let dx: f64 = parts.get(2).and_then(|v| v.parse().ok()).unwrap_or(2.0);
                    let dy: f64 = parts.get(3).and_then(|v| v.parse().ok()).unwrap_or(0.0);
                    let dz: f64 = parts.get(4).and_then(|v| v.parse().ok()).unwrap_or(0.0);
                    let category = crate::entity_types::ENTITY_TYPES
                        .by_id(type_id)
                        .map(|t| t.category)
                        .unwrap_or(crate::entity_types::MobCategory::Monster);
                    let id = w.take_entity_id();
                    // E120:  — with the
                    //  flag, place a stone block under the mob first so
                    // it stands on ground instead of splashing into the
                    // world's water (which stirs fluid/light storms).
                    let solid = parts.iter().any(|s| *s == "solid");
                    let spawn_pos = (base.0 + dx, base.1 + dy, base.2 + dz);
                    if solid {
                        let floor = (
                            spawn_pos.0.floor() as i32,
                            spawn_pos.1.floor() as i32 - 1,
                            spawn_pos.2.floor() as i32,
                        );
                        w.set_block_with_props(floor, 1, &[]);
                    }
                    w.mobs.insert(
                        id,
                        crate::mob_spawn::Mob {
                            id,
                            entity_type: type_id as u32,
                            category,
                            x: spawn_pos.0,
                            y: spawn_pos.1,
                            z: spawn_pos.2,
                            age: 0,
                        },
                    );
                    // E135: materialise the profession now (`VillagerData`), so
                    // it is real state from this point on.
                    if path == "villager" {
                        w.villager_profession(id);
                    }
                    // E141: 订阅了 `brains` 的玩家在实体生成时收到一条调试值。
                    w.queue_entity_debug_values(id);
                    let hp = w.mob_health(id).unwrap_or(0.0);
                    lines.push(format!("spawned {path} id {id} hp {hp:.1} at {:.1} {:.1} {:.1}",
                        base.0 + dx, base.1 + dy, base.2 + dz));
                }
                "mobs" => {
                    // `mobs` —— 列出世界里的生物（id / 类型 / 血量 / 坐标）。
                    // RCON 只回一行 → 生物列表压成单行 `id:path:hp` 三段式。
                    let ids: Vec<u32> = w.mobs.keys().copied().collect();
                    if ids.is_empty() {
                        lines.push("mobs".to_string());
                    } else {
                        let mut entries = Vec::with_capacity(ids.len());
                        for id in ids {
                            let path = w.mob_path(id).unwrap_or("?");
                            let hp = w.mob_health(id).unwrap_or(0.0);
                            entries.push(format!("{id}:{path}:{hp:.2}"));
                        }
                        lines.push(format!("mobs {}", entries.join(" ")));
                    }
                }
                "shoot" => {
                    // E140 debug: `shoot [vx vy vz | speed]` —— 从玩家眼位发射一支箭。
                    // 三个分量按「格/tick」直接作为初速度（探针要确定性）；只给一个数
                    // 时按玩家朝向 × 该速度（默认 3.0 ≈ 满蓄力弓）。
                    let base = w.players.get(&keys[0]).copied().unwrap_or((0.0, 64.0, 0.0));
                    let (vx, vy, vz) = if parts.len() >= 4 {
                        (
                            parts[1].parse::<f64>().unwrap_or(0.0),
                            parts[2].parse::<f64>().unwrap_or(0.0),
                            parts[3].parse::<f64>().unwrap_or(0.0),
                        )
                    } else {
                        let speed = parts
                            .get(1)
                            .and_then(|s| s.parse::<f64>().ok())
                            .unwrap_or(3.0);
                        let (yaw, pitch) =
                            w.player_rot.get(&keys[0]).copied().unwrap_or((0.0, 0.0));
                        let yaw = (yaw as f64).to_radians();
                        let pitch = (pitch as f64).to_radians();
                        (
                            -yaw.sin() * pitch.cos() * speed,
                            -pitch.sin() * speed,
                            yaw.cos() * pitch.cos() * speed,
                        )
                    };
                    // `AbstractArrow(type, mob, level, ...)`：`mob.getEyeY() - 0.1`。
                    let origin = (base.0, base.1 + 1.62 - 0.1, base.2);
                    let id = w.shoot_arrow(Some(keys[0]), origin, (vx, vy, vz));
                    lines.push(format!(
                        "shot arrow {id} at {:.2} {:.2} {:.2} v {:.3} {:.3} {:.3}",
                        origin.0, origin.1, origin.2, vx, vy, vz
                    ));
                }
                "arrows" => {
                    // `arrows` —— 飞行/插地中的箭（探针用来确认物理状态）。
                    let entries: Vec<String> = w
                        .projectiles
                        .values()
                        .map(|a| {
                            format!(
                                "{}:{:.2},{:.2},{:.2}:{}",
                                a.id,
                                a.x,
                                a.y,
                                a.z,
                                if a.in_ground { "ground" } else { "air" }
                            )
                        })
                        .collect();
                    if entries.is_empty() {
                        lines.push("arrows".to_string());
                    } else {
                        lines.push(format!("arrows {}", entries.join(" ")));
                    }
                }
                "debug" => {
                    // E141 debug：`debug [sub <name...>|unsub|subs]` —— 与 SB 23
                    // 完全相同的订阅集合，方便 RCON 侧调试。
                    use crate::debug_sub::{id_of, name_of, SUBSCRIPTIONS};
                    match parts.get(1).copied() {
                        Some("sub") => {
                            let mut subs = w
                                .debug_subscriptions
                                .get(&keys[0])
                                .cloned()
                                .unwrap_or_default();
                            let mut added = Vec::new();
                            for name in &parts[2..] {
                                match id_of(name) {
                                    Some(id) => {
                                        subs.insert(id);
                                        added.push(*name);
                                    }
                                    None => lines.push(format!("unknown subscription {name}")),
                                }
                            }
                            w.set_debug_subscriptions(keys[0], subs);
                            w.queue_initial_debug_values(keys[0]);
                            lines.push(format!("debug subscribed {}", added.join(",")));
                        }
                        Some("unsub") | Some("clear") => {
                            w.set_debug_subscriptions(keys[0], Default::default());
                            lines.push("debug subscriptions cleared".to_string());
                        }
                        _ => {
                            let subs = w
                                .debug_subscriptions
                                .get(&keys[0])
                                .cloned()
                                .unwrap_or_default();
                            let names: Vec<&str> =
                                subs.iter().filter_map(|id| name_of(*id)).collect();
                            lines.push(format!(
                                "debug subs [{}] ({} registered)",
                                names.join(","),
                                SUBSCRIPTIONS.len()
                            ));
                        }
                    }
                }
                "minecart" => {
                    // E144 debug：`minecart <x> <y> <z> [vx vz]` 在直轨上方生成
                    // 矿车；`minecart stop <id>` / `minecart remove <id>`。
                    match parts.get(1).copied() {
                        Some("stop") => {
                            let id = parts.get(2).and_then(|v| v.parse().ok()).unwrap_or(0);
                            lines.push(if w.stop_minecart(id) {
                                format!("minecart {id} stopped")
                            } else {
                                format!("minecart {id} not found")
                            });
                        }
                        Some("remove") => {
                            let id = parts.get(2).and_then(|v| v.parse().ok()).unwrap_or(0);
                            if w.remove_minecart(id) {
                                let mut buf = Vec::new();
                                crate::protocol::write_varint(&mut buf, 1);
                                crate::protocol::write_varint(&mut buf, id);
                                w.pending_client_packets
                                    .push((crate::game_packets_data::CB_REMOVE_ENTITIES, buf));
                                lines.push(format!("minecart {id} removed"));
                            } else {
                                lines.push(format!("minecart {id} not found"));
                            }
                        }
                        Some(_) => {
                            let num = |i: usize| parts.get(i).and_then(|s| s.parse::<i32>().ok());
                            let (Some(x), Some(y), Some(z)) = (num(1), num(2), num(3)) else {
                                lines.push(
                                    "usage: minecart <x> <y> <z> [vx vz] | stop <id> | remove <id>"
                                        .to_string(),
                                );
                                return lines.join("\n");
                            };
                            let vx = parts.get(4).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                            let vz = parts.get(5).and_then(|s| s.parse().ok()).unwrap_or(0.0);
                            let id = w.spawn_minecart((x, y, z), vx, vz);
                            let (px, py, pz) =
                                w.minecart_pos(id).unwrap_or((x as f64 + 0.5, y as f64 + 0.1, z as f64 + 0.5));
                            let yaw = crate::minecart::cart_yaw(vx, vz);
                            let mut buf = Vec::new();
                            crate::entity_packets::AddEntityPacket {
                                id,
                                uuid: mob_uuid(id),
                                entity_type_id: crate::minecart::minecart_entity_type_id(),
                                x: px,
                                y: py,
                                z: pz,
                                movement: (vx, 0.0, vz),
                                x_rot: 0,
                                y_rot: crate::entity_packets::pack_degrees(yaw),
                                y_head_rot: crate::entity_packets::pack_degrees(yaw),
                                data: 0,
                            }
                            .encode(&mut buf);
                            // E146: 只发给 tracking range 内的连接。
                            w.broadcast_entity(
                                crate::game_packets_data::CB_ADD_ENTITY,
                                buf,
                                (px, py, pz),
                                entity_range(crate::minecart::minecart_entity_type_id()),
                            );
                            lines.push(format!(
                                "minecart {id} at {:.2} {:.2} {:.2} v {vx} {vz}",
                                px, py, pz
                            ));
                        }
                        None => lines.push(
                            "usage: minecart <x> <y> <z> [vx vz] | stop <id> | remove <id>"
                                .to_string(),
                        ),
                    }
                }
                "dialog" => {
                    // E143 debug：`dialog <title...>` / `dialog clear` ——
                    // `/dialog show|clear` 的测试面。show 走 CB 143
                    // （Holder.direct + NBT NoticeDialog）。
                    match parts.get(1).copied() {
                        Some("clear") => {
                            w.pending_client_packets.push((
                                crate::game_packets_data::CB_CLEAR_DIALOG,
                                Vec::new(),
                            ));
                            lines.push("dialog cleared".to_string());
                        }
                        Some(_) => {
                            let title = parts[1..].join(" ");
                            let payload = crate::dialog::encode_show_dialog(&title);
                            w.pending_client_packets.push((
                                crate::game_packets_data::CB_SHOW_DIALOG,
                                payload,
                            ));
                            lines.push(format!("dialog shown: {title}"));
                        }
                        None => lines.push("usage: dialog <title...> | dialog clear".to_string()),
                    }
                }
                "mobhurt" => {
                    // `mobhurt <id> <amount> [type]` —— 直接走 `hurt_mob` 管线。
                    let id: u32 = parts.get(1).and_then(|v| v.parse().ok()).unwrap_or(0);
                    let amount: f32 = parts.get(2).and_then(|v| v.parse().ok()).unwrap_or(1.0);
                    let type_name: &'static str = parts
                        .get(3)
                        .and_then(|t| crate::combat::DAMAGE_TYPES.iter().copied().find(|n| n == t))
                        .unwrap_or("player_attack");
                    let source = crate::damage::DamageSource::of_type(type_name);
                    match w.hurt_mob(id, amount, &source) {
                        Some(hit) => lines.push(format!(
                            "mobhurt {id} {type_name} died {} drops {:?}",
                            hit.died, hit.drops
                        )),
                        None => lines.push(format!("mobhurt {id} ignored (no such mob/prone)")),
                    }
                }
                "feed" => {
                    // E122 debug: `feed <id> [item]` —— 走与 SB 26 `interact`
                    // 完全相同的 `BlockWorld::feed_mob` 路径（探针用，免得为了
                    // 一只牛去摆弄背包）。不给 item 时按生物的食物表取第一种。
                    let id: u32 = parts.get(1).and_then(|v| v.parse().ok()).unwrap_or(0);
                    let item = match parts.get(2).copied() {
                        Some(name) => name.to_string(),
                        None => w
                            .mob_path(id)
                            .and_then(|path| crate::mob_ai::breeding_food(path).first().copied())
                            .unwrap_or("")
                            .to_string(),
                    };
                    let outcome = w.feed_mob(id, &item);
                    let love = w.mob_ai.brains.get(&id).map(|b| b.love_ticks).unwrap_or(0);
                    let age = w.mobs.get(&id).map(|m| m.age).unwrap_or(0);
                    lines.push(format!(
                        "feed {id} {item} -> {} (love {love} age {age})",
                        outcome.name()
                    ));
                }
                "tame" => {
                    // E127 debug: `tame <id>` —— 与 SB 26 同一条
                    // `e127::tame_interact` 路径，但绕过 1/3 随机（探针要稳定）。
                    let id: u32 = parts.get(1).and_then(|v| v.parse().ok()).unwrap_or(0);
                    let owner = w.player_uuids.get(&keys[0]).copied()
                        .unwrap_or(crypt::offline_player_uuid("Player"));
                    let state = crate::e127::TameState {
                        flags: crate::e127::TAME_FLAG | crate::e127::SIT_FLAG,
                        owner: Some(owner),
                        collar: 0,
                    };
                    w.tame_states.insert(id, state);
                    w.pending_client_packets.push((
                        CB_SET_ENTITY_DATA,
                        crate::e127::encode_tame(id, state.flags, state.owner.as_ref()),
                    ));
                    w.pending_client_packets.push((
                        CB_ENTITY_EVENT,
                        crate::death::encode_entity_event(id as i32, 7),
                    ));
                    lines.push(format!("tamed {id} flags {:#04x}", state.flags));
                }
                "baby" => {
                    // E127 debug: `baby <id> <0|1>` —— 直接补发一条 CB 101。
                    let id: u32 = parts.get(1).and_then(|v| v.parse().ok()).unwrap_or(0);
                    let is_baby = parts.get(2).map(|v| *v != "0").unwrap_or(true);
                    if let Some(m) = w.mobs.get_mut(&id) {
                        m.age = if is_baby { -24000 } else { 0 };
                    }
                    w.pending_client_packets.push((
                        CB_SET_ENTITY_DATA, crate::e127::encode_baby(id, is_baby),
                    ));
                    lines.push(format!("baby {id} {is_baby}"));
                }
                "select_trade" => {
                    // E127 debug: `select_trade <index>` —— 与 SB 52 同语义。
                    let idx: u32 = parts.get(1).and_then(|v| v.parse().ok()).unwrap_or(0);
                    w.selected_trades.insert(keys[0], idx);
                    lines.push(format!("selected_trade {idx}"));
                }
                "ignite" => {
                    // E120 debug: `ignite <id>` — set the mob on fire, which                    // arms the PanicGoal trigger inside the AI tick.
                    // E121: brains 是首次 AI tick **惰性创建**的（`tick_ai_at`
                    // 里的 `entry(id).or_insert_with`），所以刚 spawnmob 出来、
                    // 还没过 tick 的生物查不到 brain —— 以前这里静默回
                    // "ignored (no brain)"，探针的 ignite 于是无效。这里补上
                    // 同样的惰性创建，语义与 AI tick 完全一致。
                    let id: u32 = parts.get(1).and_then(|v| v.parse().ok()).unwrap_or(0);
                    let pos = w.mobs.get(&id).map(|m| m.pos());
                    match pos {
                        Some(pos) => {
                            let brain = w
                                .mob_ai
                                .brains
                                .entry(id)
                                .or_insert_with(|| crate::mob_ai::MobBrain::new(pos));
                            brain.fire_ticks = 40;
                            lines.push(format!("ignite {id} fire_ticks=40"));
                        }
                        None => lines.push(format!("ignite {id} ignored (no such mob)")),
                    }
                }
                "mobpos" => {                    // E120 debug: `mobpos <id>` — current mob position.
                    let id: u32 = parts.get(1).and_then(|v| v.parse().ok()).unwrap_or(0);
                    match w.mobs.get(&id) {
                        Some(m) => lines.push(format!(
                            "mobpos {id} {:.2} {:.2} {:.2}",
                            m.x, m.y, m.z
                        )),
                        None => lines.push(format!("mobpos {id} no such mob")),
                    }
                }
                "kill" => {
                    // `/kill` → `out_of_world` 巨伤（走完整管线；死亡副作用由连接层发）
                    let source = crate::damage::DamageSource::of_type("out_of_world");
                    for k in &keys {
                        match w.hurt_player(*k, 1000.0, &source) {
                            Some(outcome) => {
                                let health = w.player_vitals(*k).map_or(0.0, |v| v.health);
                                lines.push(format!(
                                    "kill -> health {health:.1} died {}",
                                    outcome.died
                                ));
                            }
                            None => lines.push("kill ignored (already dead/immune)".to_string()),
                        }
                    }
                }
                "hurtat" => {
                    // `hurtat <x> <y> <z> <amount> [damage_type]` — 带伤害源坐标，
                    // 击退方向与 CB 40 的 hurtDir 因此是确定的（探针要用）。
                    let pos = (
                        parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0.0),
                        parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0.0),
                        parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0.0),
                    );
                    let amount: f32 = parts.get(4).and_then(|s| s.parse().ok()).unwrap_or(1.0);
                    let type_name: &'static str = parts
                        .get(5)
                        .and_then(|t| crate::combat::DAMAGE_TYPES.iter().copied().find(|n| n == t))
                        .unwrap_or("generic");
                    let source = crate::damage::DamageSource {
                        position: Some(pos),
                        ..crate::damage::DamageSource::of_type(type_name)
                    };
                    for k in &keys {
                        match w.hurt_player(*k, amount, &source) {
                            Some(outcome) => {
                                let v = w.player_vitals(*k).unwrap_or_default();
                                lines.push(format!(
                                    "hurtat {} {:.1} -> health {:.1} yaw {:.1}",
                                    type_name, amount, v.health, outcome.hurt_yaw
                                ));
                            }
                            None => lines.push("hurtat ignored (immune/cooldown)".to_string()),
                        }
                    }
                }
                "vitals" => {
                    // `vitals` - read the player vitals (probe surface).
                    for k in &keys {
                        let v = w.player_vitals(*k).unwrap_or_default();
                        lines.push(format!(
                            "health {:.1}/{} food {} sat {:.2} xp level {} total {} mode {}",
                            v.health,
                            crate::vitals::MAX_HEALTH,
                            v.food,
                            v.saturation,
                            v.xp_level,
                            v.xp_total,
                            v.game_mode.name()
                        ));
                    }
                }
                "heal" => {
                    let amount: f32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(20.0);
                    for k in &keys {
                        let mut v = w.player_vitals(*k).unwrap_or_default();
                        let applied = v.heal(amount);
                        *w.join_vitals(*k) = v;
                        lines.push(format!("heal {applied:.1} -> health {:.1}", v.health));
                    }
                }
                "xp" => {
                    let points: i32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(1);
                    for k in &keys {
                        w.give_player_experience(*k, points);
                        let v = w.player_vitals(*k).unwrap_or_default();
                        lines.push(format!(
                            "xp {} -> level {} ({:.2} / {}) total {}",
                            points, v.xp_level, v.xp_progress, crate::vitals::xp_needed_for_next_level(v.xp_level), v.xp_total
                        ));
                    }
                }
                "respawn" => {
                    for k in &keys {
                        let ok = w.respawn_player(*k);
                        let v = w.player_vitals(*k).unwrap_or_default();
                        lines.push(format!("respawn {ok} -> health {:.1}", v.health));
                    }
                }
                "defaultgamemode" => {
                    // `DefaultGameModeCommands`: sets `LevelSettings.gameType` and
                    // applies it to every online player.  New players then inherit
                    // it through `BlockWorld.default_game_mode`.
                    let Some(mode) = parts
                        .get(1)
                        .and_then(|s| crate::vitals::GameMode::from_property(s))
                    else {
                        return "Usage: defaultgamemode <survival|creative|adventure|spectator>".into();
                    };
                    // Persist to `level.dat` (`LevelSettings.gameType`) as well as
                    // in memory, so a restart keeps the new default.
                    let persisted = w.persist_default_game_mode(mode);
                    for k in &keys {
                        w.set_player_game_mode(*k, mode);
                        lines.push(format!(
                            "defaultgamemode {}{}",
                            mode.name(),
                            if persisted { "" } else { " (not persisted)" }
                        ));
                    }
                }
                _ => {
                    for k in &keys {
                        let v = w.player_vitals(*k).unwrap_or_default();
                        lines.push(format!(
                            "health {:.1}/{:.0} food {} sat {:.2} xp level {} ({:.2}) total {} mode {}",
                            v.health,
                            crate::vitals::MAX_HEALTH,
                            v.food,
                            v.saturation,
                            v.xp_level,
                            v.xp_progress,
                            v.xp_total,
                            v.game_mode.name()
                        ));
                    }
                }
            }
            lines.join("; ")
        }
        // E107: debug surface for clientbound events we cannot trigger
        // naturally yet. `levelevent <type> <x> <y> <z> <data> [global]`.
        "levelevent" => {
            let kind = parts.get(1).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
            let x = parts.get(2).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
            let y = parts.get(3).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
            let z = parts.get(4).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
            let data = parts.get(5).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
            let global = parts
                .get(6)
                .is_some_and(|s| *s == "1" || s.eq_ignore_ascii_case("true"));
            let payload =
                crate::game_packets_extra::encode_level_event(kind, (x, y, z), data, global);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_LEVEL_EVENT, payload));
            format!("level_event {kind} at {x} {y} {z} (data {data}, global {global})")
        }
        // `blockevent <x> <y> <z> <b0> <b1>` — the block id is read from the world.
        "blockevent" => {
            let x = parts.get(1).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
            let y = parts.get(2).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
            let z = parts.get(3).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
            let b0 = parts.get(4).and_then(|s| s.parse::<u8>().ok()).unwrap_or(0);
            let b1 = parts.get(5).and_then(|s| s.parse::<u8>().ok()).unwrap_or(0);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            let block_id = w.block((x, y, z)).unwrap_or(0);
            let payload =
                crate::game_packets_extra::encode_block_event((x, y, z), block_id, b0, b1);
            w.pending_client_packets
                .push((crate::game_packets_data::CB_BLOCK_EVENT, payload));
            format!("block_event at {x} {y} {z} (b0 {b0}, b1 {b1}, block {block_id})")
        }
        // E109: `particle <name> <x> <y> <z> [count] [dist]` — CB 48 with a
        // simple (no-payload) particle type from the dumped registry order.
        "particle" => {
            let Some(name) = parts.get(1).copied() else {
                return "Usage: particle <name> <x> <y> <z> [count] [dist]".into();
            };
            let x = parts.get(2).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let y = parts.get(3).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let z = parts.get(4).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let count = parts.get(5).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1);
            let dist = parts.get(6).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
            let Some(particle_id) = crate::sound_particle::particle_id(name) else {
                return format!("unknown particle {name}");
            };
            let payload = crate::game_packets_extra::encode_level_particles(
                &crate::game_packets_extra::simple_particle(particle_id),
                false,
                false,
                (x, y, z),
                (dist, dist, dist),
                (0.0, 0.0, 0.0),
                count,
                0,
            );
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_LEVEL_PARTICLES, payload));
            format!("level_particles {name}({particle_id}) at {x} {y} {z} count {count}")
        }
        // E109: `explode <x> <y> <z> [radius] [kbx kby kbz]` — CB 36 with the
        // vanilla explosion particle + sound. World destruction stays M3 scope.
        "explode" => {
            let x = parts.get(1).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let y = parts.get(2).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let z = parts.get(3).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let radius = parts.get(4).and_then(|s| s.parse::<f32>().ok()).unwrap_or(4.0);
            let knockback = match (
                parts.get(5).and_then(|s| s.parse::<f64>().ok()),
                parts.get(6).and_then(|s| s.parse::<f64>().ok()),
                parts.get(7).and_then(|s| s.parse::<f64>().ok()),
            ) {
                (Some(kx), Some(ky), Some(kz)) => Some((kx, ky, kz)),
                _ => None,
            };
            let Some(particle_id) = crate::sound_particle::particle_id("explosion") else {
                return "explosion particle missing from registry dump".into();
            };
            let Some(sound_id) = crate::sound_particle::sound_holder_wire_id("entity.generic.explode") else {
                return "entity.generic.explode missing from registry dump".into();
            };
            let payload = crate::game_packets_extra::encode_explode(
                (x, y, z),
                radius,
                0,
                knockback,
                &crate::game_packets_extra::simple_particle(particle_id),
                sound_id,
                &[],
                true,
            );
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_EXPLODE, payload));
            format!(
                "explode at {x} {y} {z} radius {radius} kb {}",
                knockback.map(|k| format!("{:?}", k)).unwrap_or_else(|| "none".into())
            )
        }
        // E109: `soundentity <sound> <entityId> [volume] [pitch]` — CB 118.
        "soundentity" => {
            let Some(name) = parts.get(1).copied() else {
                return "Usage: soundentity <sound> <entityId> [volume] [pitch]".into();
            };
            let entity_id = parts.get(2).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1);
            let volume = parts.get(3).and_then(|s| s.parse::<f32>().ok()).unwrap_or(1.0);
            let pitch = parts.get(4).and_then(|s| s.parse::<f32>().ok()).unwrap_or(1.0);
            let Some(wire_id) = crate::sound_particle::sound_holder_wire_id(name) else {
                return format!("unknown sound {name}");
            };
            let payload = crate::game_packets_extra::encode_sound_entity(
                wire_id, 4, entity_id, volume, pitch, 0,
            );
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_SOUND_ENTITY, payload));
            format!("sound_entity {name} on entity {entity_id} (vol {volume}, pitch {pitch})")
        }
        // E110: `objectives add <name> <criterion> [display]` — CB 108 method 0.
        "trigger" => "Trigger requires a player".into(),
        "scoreboard" => {
            let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
            scoreboard_command(&mut world, &parts[1..])
        }
        "objectives" => {
            let sub = parts.get(1).copied().unwrap_or("");
            if sub == "add" {
                let Some(name) = parts.get(2).copied() else {
                    return "Usage: objectives add <name> <criterion> [display]".into();
                };
                let criterion = parts.get(3).copied().unwrap_or("dummy");
                let display = parts.get(4).copied().unwrap_or(name);
                let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                if let Err(e) = w.scoreboard.add_objective(name, criterion) {
                    return format!("error: {e}");
                }
                w.scoreboard.objective_displays.insert(name.to_owned(), display.to_owned());
                // RenderType follows the criterion default: health → HEARTS(1).
                let render = if criterion == "health" { 1 } else { 0 };
                let payload = crate::game_packets_extra::encode_set_objective(name, 0, display, render);
                w.pending_client_packets
                    .push((crate::game_packets_data::CB_SET_OBJECTIVE, payload));
                format!("objective {name} ({criterion}) added")
            } else if sub == "setdisplay" {
                let slot = parts
                    .get(2)
                    .and_then(|s| s.parse::<u8>().ok())
                    .unwrap_or(1); // SIDEBAR
                if slot > 18 { return "error: invalid display slot".into(); }
                let Some(name) = parts.get(3).copied() else {
                    return "Usage: objectives setdisplay <slot> <objective>".into();
                };
                let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                if !w.scoreboard.objectives.contains_key(name) {
                    return format!("error: unknown objective {name}");
                }
                w.scoreboard.displays.insert(slot, name.to_string());
                let payload = crate::game_packets_extra::encode_set_display_objective(slot as u32, name);
                w.pending_client_packets
                    .push((crate::game_packets_data::CB_SET_DISPLAY_OBJECTIVE, payload));
                format!("display slot {slot} -> {name}")
            } else {
                "Usage: objectives add <name> <criterion> [display] | objectives setdisplay <slot> <objective>".into()
            }
        }
        // E110: `score <holder> <objective> <value>` — CB 112.
        "score" => {
            let (Some(holder), Some(objective), Some(value)) = (
                parts.get(1).copied(),
                parts.get(2).copied(),
                parts.get(3).and_then(|s| s.parse::<i32>().ok()),
            ) else {
                return "Usage: score <holder> <objective> <value>".into();
            };
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            if !w.scoreboard.objectives.contains_key(objective) {
                return format!("error: unknown objective {objective}");
            }
            let value = w.scoreboard.set_score(holder, objective, value);
            let payload = crate::game_packets_extra::encode_set_score(holder, objective, value);
            w.pending_client_packets
                .push((crate::game_packets_data::CB_SET_SCORE, payload));
            format!("score {holder} {objective} = {value}")
        }
        // E110: `title <title|subtitle|actionbar> <text...>` — CB 116/114/89.
        "title" => {
            let Some(kind) = parts.get(1).copied() else {
                return "Usage: title <title|subtitle|actionbar> <text...>".into();
            };
            let text = parts[2..].join(" ");
            if text.is_empty() {
                return "Usage: title <title|subtitle|actionbar> <text...>".into();
            }
            let label = match kind {
                "title" | "subtitle" | "actionbar" => kind,
                other => return format!("unknown title kind {other}"),
            };
            let payload = crate::game_packets_extra::encode_title_text(&text);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            // Literal pushes keep the cb_coverage send-site accounting honest.
            match kind {
                "title" => w
                    .pending_client_packets
                    .push((crate::game_packets_data::CB_SET_TITLE_TEXT, payload)),
                "subtitle" => w
                    .pending_client_packets
                    .push((crate::game_packets_data::CB_SET_SUBTITLE_TEXT, payload)),
                _ => w
                    .pending_client_packets
                    .push((crate::game_packets_data::CB_SET_ACTION_BAR_TEXT, payload)),
            }
            format!("{label} set: {text}")
        }
        // E110: `titletimes <fadeIn> <stay> <fadeOut>` — CB 117 (ticks).
        "titletimes" => {
            let fade_in = parts.get(1).and_then(|s| s.parse::<i32>().ok()).unwrap_or(10);
            let stay = parts.get(2).and_then(|s| s.parse::<i32>().ok()).unwrap_or(70);
            let fade_out = parts.get(3).and_then(|s| s.parse::<i32>().ok()).unwrap_or(20);
            let payload =
                crate::game_packets_extra::encode_titles_animation(fade_in, stay, fade_out);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_SET_TITLES_ANIMATION, payload));
            format!("title times {fade_in}/{stay}/{fade_out}")
        }
        // E111: `recipes_sync` — CB 136 (empty item sets + empty stonecutter)
        // + CB 77 (all-false recipe book settings). The T2 vanilla client
        // expects both to exist; the full recipe book rides on CB 75 later.
        "recipes_sync" => {
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets.push((
                crate::game_packets_data::CB_UPDATE_RECIPES,
                crate::game_packets_extra::encode_update_recipes_minimal(),
            ));
            w.pending_client_packets.push((
                crate::game_packets_data::CB_RECIPE_BOOK_SETTINGS,
                crate::game_packets_extra::encode_recipe_book_settings(
                    false, false, false, false, false, false, false, false,
                ),
            ));
            "update_recipes (minimal) + recipe_book_settings queued".into()
        }
        // E111: `recipebook_remove <index>...` — CB 76.
        "recipebook_remove" => {
            let indices: Vec<u32> = parts[1..].iter().filter_map(|s| s.parse().ok()).collect();
            if indices.is_empty() {
                return "Usage: recipebook_remove <index>...".into();
            }
            let payload = crate::game_packets_extra::encode_recipe_book_remove(&indices);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_RECIPE_BOOK_REMOVE, payload));
            format!("recipe_book_remove {} entries", indices.len())
        }
        // E111: `advancement <id> <x> <y>` — CB 133 with one undisplayed
        // advancement (empty requirements, no progress). The display form
        // needs a real advancement tree; the probe asserts the wire shape.
        "advancement" => {
            let Some(id) = parts.get(1).copied() else {
                return "Usage: advancement <id> [x] [y]".into();
            };
            let x = parts.get(2).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
            let y = parts.get(3).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
            let entry = crate::game_packets_extra::AdvancementAdd {
                id,
                parent: None,
                display: None,
                x,
                y,
                requirements: &[],
                progress: &[],
            };
            let payload = crate::game_packets_extra::encode_update_advancements(
                true, &[entry], &[], false,
            );
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_UPDATE_ADVANCEMENTS, payload));
            format!("update_advancements {id} at {x} {y} (undisplayed)")
        }
        // E111: `advtab <id|none>` — CB 87.
        "advtab" => match parts.get(1).copied() {
            Some("none") | None => {
                let payload = crate::game_packets_extra::encode_select_advancements_tab(None);
                let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                w.pending_client_packets
                    .push((crate::game_packets_data::CB_SELECT_ADVANCEMENTS_TAB, payload));
                "select_advancements_tab closed".into()
            }
            Some(id) => {
                let payload = crate::game_packets_extra::encode_select_advancements_tab(Some(id));
                let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                w.pending_client_packets
                    .push((crate::game_packets_data::CB_SELECT_ADVANCEMENTS_TAB, payload));
                format!("select_advancements_tab {id}")
            }
        }
        // E112: `commands_sync` — CB 16, the Brigadier tree built from the
        // 87-root registry (`commands_data::ROOT_COMMANDS`).
        "commands_sync" => {
            let payload =
                crate::game_packets_extra::encode_commands_tree(&crate::commands_data::ROOT_COMMANDS);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_COMMANDS, payload));
            format!("commands tree: {} roots", crate::commands_data::ROOT_COMMANDS.len())
        }
        // E112: `gamerules_sync` — CB 40, the full GAME_RULE map. The dumped
        // defaults are overridden by the world's live rule state.
        "gamerules_sync" => {
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            // The world's Native rule map is authoritative; the pinned registry
            // table only supplies rules the world has not stored yet.
            let (payload, count) = game_rule_values_payload(&w);
            w.pending_client_packets
                .push((crate::game_packets_data::CB_GAME_RULE_VALUES, payload));
            format!("game_rule_values: {} rules", count)
        }
        // E113: `bundle` — CB 0, the bare bundle delimiter.
        "bundle" => {
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_BUNDLE_DELIMITER, Vec::new()));
            "bundle_delimiter queued".into()
        }
        // E113: `cookiereq <key>` — CB 21.
        "cookiereq" => {
            let Some(key) = parts.get(1).copied() else {
                return "Usage: cookiereq <key>".into();
            };
            let payload = crate::game_packets_extra::encode_cookie_request(key);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_COOKIE_REQUEST, payload));
            format!("cookie_request {key}")
        }
        // E113: `brand [name]` — CB 24 with the minecraft:brand channel.
        "brand" => {
            let name = parts.get(1).copied().unwrap_or("re_minecraft");
            let payload = crate::game_packets_extra::encode_custom_payload_brand(name);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_CUSTOM_PAYLOAD, payload));
            format!("custom_payload brand {name}")
        }
        // E113: `disconnectmsg <reason...>` — CB 32 (packet only; the
        // connection is NOT closed by this debug command).
        "disconnectmsg" => {
            let reason = parts[1..].join(" ");
            if reason.is_empty() {
                return "Usage: disconnectmsg <reason...>".into();
            }
            let payload = crate::game_packets_extra::encode_disconnect(&reason);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_DISCONNECT, payload));
            format!("disconnect packet queued: {reason}")
        }
        // E113: `ping <id>` — CB 62.
        "ping" => {
            let id = parts.get(1).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
            let payload = crate::game_packets_extra::encode_ping(id);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_PING, payload));
            format!("ping {id}")
        }
        // E113: `openbook [hand]` — CB 59 (0 mainhand / 1 offhand).
        "openbook" => {
            let hand = parts.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
            if hand > 1 {
                return "Usage: openbook [0 mainhand|1 offhand]".into();
            }
            let payload = crate::game_packets_extra::encode_open_book(hand);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_OPEN_BOOK, payload));
            format!("open_book hand {hand}")
        }
        // E113: `equipment <entity> <slot> <item|empty> [count]` — CB 104.
        "equipment" => {
            let entity = parts.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1);
            let slot = parts.get(2).and_then(|s| s.parse::<u8>().ok()).unwrap_or(0);
            let Some(item) = parts.get(3).copied() else {
                return "Usage: equipment <entity> <slot 0..5> <item|empty> [count]".into();
            };
            let count = parts.get(4).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1);
            let slots = if item == "empty" {
                vec![crate::game_packets_extra::EquipmentSlot {
                    slot,
                    item: None,
                    count: 0,
                }]
            } else {
                let Some(id) = crate::items::item_registry().id_of(item) else {
                    return format!("unknown item {item}");
                };
                vec![crate::game_packets_extra::EquipmentSlot {
                    slot,
                    item: Some((item, id as u32)),
                    count,
                }]
            };
            let payload = crate::game_packets_extra::encode_set_equipment(entity, &slots);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_SET_EQUIPMENT, payload));
            format!("set_equipment entity {entity} slot {slot} {item} x{count}")
        }
        // E113: `mapdata <id> <scale> <locked> <w> <h> <x> <y> <hex colors>` — CB 52.
        "mapdata" => {
            let num = |i: usize| parts.get(i).and_then(|s| s.parse::<i32>().ok());
            let (Some(id), Some(scale), Some(locked), Some(width), Some(height), Some(start_x), Some(start_y)) =
                (num(1).map(|v| v as u32), num(2).map(|v| v as u8), num(3), num(4).map(|v| v as u8), num(5).map(|v| v as u8), num(6).map(|v| v as u8), num(7).map(|v| v as u8))
            else {
                return "Usage: mapdata <id> <scale> <locked 0|1> <w> <h> <x> <y> <hex colors>".into();
            };
            let hex = parts.get(8).copied().unwrap_or("");
            let mut colors = Vec::with_capacity(hex.len() / 2);
            let bytes = hex.as_bytes();
            let mut i = 0;
            while i + 1 < bytes.len() {
                let hi = (bytes[i] as char).to_digit(16);
                let lo = (bytes[i + 1] as char).to_digit(16);
                match (hi, lo) {
                    (Some(h), Some(l)) => colors.push((h * 16 + l) as u8),
                    _ => return format!("bad hex at byte {i}"),
                }
                i += 2;
            }
            if colors.len() != (width as usize) * (height as usize) {
                return format!(
                    "hex length {} does not match {}x{}={}",
                    colors.len(),
                    width,
                    height,
                    (width as usize) * (height as usize)
                );
            }
            let payload = crate::game_packets_extra::encode_map_item_data(
                id,
                scale,
                locked != 0,
                Some((width, height, start_x, start_y, &colors)),
            );
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_MAP_ITEM_DATA, payload));
            format!("map_item_data id {id} scale {scale} locked {locked} patch {width}x{height}")
        }
        // E114: `attributes <entity> <attrId> <base>` — CB 134 with a single
        // undecorated snapshot. The full attribute set rides on the mob system.
        "attributes" => {
            let Some(entity) = parts.get(1).and_then(|s| s.parse::<u32>().ok()) else {
                return "Usage: attributes <entity> <attrId> <base>".into();
            };
            let attr_id = parts.get(2).and_then(|s| s.parse::<u32>().ok()).unwrap_or(16);
            let base = parts.get(3).and_then(|s| s.parse::<f64>().ok()).unwrap_or(20.0);
            let snapshots = [crate::game_packets_extra::AttributeSnapshotWire {
                attribute_id: attr_id,
                base,
                modifiers: &[],
            }];
            let payload = crate::game_packets_extra::encode_update_attributes(entity, &snapshots);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_UPDATE_ATTRIBUTES, payload));
            format!("update_attributes entity {entity} attr {attr_id} base {base}")
        }
        // E114: `effect <entity> <effectId> <amplifier> <duration> [flags]` — CB 135.
        "effect" => {
            let Some(entity) = parts.get(1).and_then(|s| s.parse::<u32>().ok()) else {
                return "Usage: effect <entity> <effectId> <amplifier> <duration> [flags]".into();
            };
            let effect_id = parts.get(2).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1);
            let amplifier = parts.get(3).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
            let duration = parts.get(4).and_then(|s| s.parse::<u32>().ok()).unwrap_or(400);
            let flags = parts
                .get(5)
                .and_then(|s| s.parse::<u8>().ok())
                .unwrap_or(0b111); // ambient | visible | show icon
            let payload = crate::game_packets_extra::encode_update_mob_effect(
                entity, effect_id, amplifier, duration, flags,
            );
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_UPDATE_MOB_EFFECT, payload));
            format!("update_mob_effect entity {entity} effect {effect_id} amp {amplifier} dur {duration}")
        }
        // E114: `remove_effect <entity> <effectId>` — CB 79.
        "remove_effect" => {
            let Some(entity) = parts.get(1).and_then(|s| s.parse::<u32>().ok()) else {
                return "Usage: remove_effect <entity> <effectId>".into();
            };
            let effect_id = parts.get(2).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1);
            let payload =
                crate::game_packets_extra::encode_remove_mob_effect(entity, effect_id);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_REMOVE_MOB_EFFECT, payload));
            format!("remove_mob_effect entity {entity} effect {effect_id}")
        }
        // E114: `passengers <vehicle> <ids comma separated>` — CB 109.
        "passengers" => {
            let Some(vehicle) = parts.get(1).and_then(|s| s.parse::<u32>().ok()) else {
                return "Usage: passengers <vehicle> <id,id,...>".into();
            };
            let ids: Vec<u32> = parts
                .get(2)
                .map(|s| s.split(',').filter_map(|p| p.parse().ok()).collect())
                .unwrap_or_default();
            let payload = crate::game_packets_extra::encode_set_passengers(vehicle, &ids);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_SET_PASSENGERS, payload));
            format!("set_passengers vehicle {vehicle} n {}", ids.len())
        }
        // E114: `link <source> <dest|0>` — CB 102.
        "link" => {
            let source = parts.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
            let dest = parts.get(2).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
            let payload = crate::game_packets_extra::encode_set_entity_link(source, dest);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_SET_ENTITY_LINK, payload));
            format!("set_entity_link {source} -> {dest}")
        }
        // E114: `motion <entity> <dx> <dy> <dz>` — CB 103 (LpVec3).
        "motion" => {
            let Some(entity) = parts.get(1).and_then(|s| s.parse::<u32>().ok()) else {
                return "Usage: motion <entity> <dx> <dy> <dz>".into();
            };
            let f = |i: usize| parts.get(i).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let payload = crate::game_packets_extra::encode_set_entity_motion(
                entity,
                (f(2), f(3), f(4)),
            );
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_SET_ENTITY_MOTION, payload));
            format!("set_entity_motion entity {entity}")
        }
        // E114: `tp_entity <entity> <x> <y> <z> [yRot] [xRot]` — CB 128.
        "tp_entity" => {
            let Some(entity) = parts.get(1).and_then(|s| s.parse::<u32>().ok()) else {
                return "Usage: tp_entity <entity> <x> <y> <z> [yRot] [xRot]".into();
            };
            let f = |i: usize| parts.get(i).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let pos = (f(2), f(3), f(4));
            let y_rot = parts.get(5).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
            let x_rot = parts.get(6).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
            let payload = crate::game_packets_extra::encode_teleport_entity(
                entity,
                pos,
                (0.0, 0.0, 0.0),
                y_rot,
                x_rot,
                0,
                false,
            );
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_TELEPORT_ENTITY, payload));
            format!("teleport_entity entity {entity} to {:?}", pos)
        }
        // E115: the small-packet batch. Each maps 1:1 onto a debug command.
        "chunkcenter" => {
            let x = parts.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
            let z = parts.get(2).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
            let payload = crate::game_packets_extra::encode_set_chunk_cache_center(x, z);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_SET_CHUNK_CACHE_CENTER, payload));
            format!("chunk_cache_center {x} {z}")
        }
        "chunkradius" => {
            let r = parts.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(5);
            let payload = crate::game_packets_extra::encode_set_chunk_cache_radius(r);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_SET_CHUNK_CACHE_RADIUS, payload));
            format!("chunk_cache_radius {r}")
        }
        "simdistance" => {
            let d = parts.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(10);
            let payload = crate::game_packets_extra::encode_set_simulation_distance(d);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_SET_SIMULATION_DISTANCE, payload));
            format!("simulation_distance {d}")
        }
        "camera" => {
            let e = parts.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
            let payload = crate::game_packets_extra::encode_set_camera(e);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_SET_CAMERA, payload));
            format!("set_camera {e}")
        }
        "tickingstate" => {
            let rate = parts.get(1).and_then(|s| s.parse::<f32>().ok()).unwrap_or(20.0);
            let frozen = parts.get(2).map(|s| *s == "1" || *s == "true").unwrap_or(false);
            let payload = crate::game_packets_extra::encode_ticking_state(rate, frozen);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_TICKING_STATE, payload));
            format!("ticking_state rate {rate} frozen {frozen}")
        }
        "tickingstep" => {
            let n = parts.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1);
            let payload = crate::game_packets_extra::encode_ticking_step(n);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_TICKING_STEP, payload));
            format!("ticking_step {n}")
        }
        "cooldown" => {
            let group = parts.get(1).copied().unwrap_or("minecraft:ender_pearl");
            let duration = parts.get(2).and_then(|s| s.parse::<u32>().ok()).unwrap_or(20);
            let payload = crate::game_packets_extra::encode_cooldown(group, duration);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_COOLDOWN, payload));
            format!("cooldown {group} {duration}")
        }
        "stopsound" => {
            let source = parts.get(1).and_then(|s| s.parse::<u32>().ok());
            let name = parts.get(2).copied();
            let payload = crate::game_packets_extra::encode_stop_sound(source, name);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_STOP_SOUND, payload));
            "stop_sound queued".into()
        }
        "tablist" => {
            let header = parts.get(1).copied().unwrap_or("");
            let footer = parts.get(2).copied().unwrap_or("");
            let payload = crate::game_packets_extra::encode_tab_list(header, footer);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_TAB_LIST, payload));
            format!("tab_list {header} / {footer}")
        }
        "cleartitles" => {
            let reset = parts.get(1).map(|s| *s == "1" || *s == "true").unwrap_or(false);
            let payload = crate::game_packets_extra::encode_clear_titles(reset);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_CLEAR_TITLES, payload));
            format!("clear_titles reset {reset}")
        }
        "storecookie" => {
            let key = parts.get(1).copied().unwrap_or("minecraft:probe");
            let payload = crate::game_packets_extra::encode_store_cookie(key, &[1, 2, 3]);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_STORE_COOKIE, payload));
            format!("store_cookie {key}")
        }
        "transfer" => {
            let host = parts.get(1).copied().unwrap_or("localhost");
            let port = parts.get(2).and_then(|s| s.parse::<u32>().ok()).unwrap_or(25565);
            let payload = crate::game_packets_extra::encode_transfer(host, port);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_TRANSFER, payload));
            format!("transfer {host}:{port}")
        }
        "abilities" => {
            let flags = parts.get(1).and_then(|s| s.parse::<u8>().ok()).unwrap_or(0);
            let payload = crate::game_packets_extra::encode_player_abilities(
                flags & 1 != 0,
                flags & 2 != 0,
                flags & 4 != 0,
                flags & 8 != 0,
                0.05,
                0.1,
            );
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_PLAYER_ABILITIES, payload));
            format!("player_abilities flags {flags}")
        }
        "opensign" => {
            let i = |n: usize| parts.get(n).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
            let pos = (i(1), i(2), i(3));
            let slot = parts.get(4).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
            let payload = crate::game_packets_extra::encode_open_sign_editor(pos, slot);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_OPEN_SIGN_EDITOR, payload));
            format!("open_sign_editor at {pos:?} slot {slot}")
        }
        "swing" => {
            let entity = parts.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1);
            let hand = parts.get(2).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
            let animation = parts.get(3).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1);
            let payload =
                crate::game_packets_extra::encode_swing_animation(entity, hand, animation);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_SWING_ANIMATION, payload));
            format!("swing_animation entity {entity} hand {hand} type {animation}")
        }
        "inforemove" => {
            // `inforemove <uuid high> <uuid low>` — one entry per two args is
            // overkill for a probe; send a single deterministic uuid.
            let uuid = parts
                .get(1)
                .and_then(|s| s.parse::<u128>().ok())
                .unwrap_or(0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10);
            let payload = crate::game_packets_extra::encode_player_info_remove(&[uuid]);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_PLAYER_INFO_REMOVE, payload));
            format!("player_info_remove 1 entry")
        }
        "move_rot" => {
            let entity = parts.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1);
            let on_ground = parts.get(2).map(|s| *s == "1").unwrap_or(false);
            let y = parts.get(3).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
            let x = parts.get(4).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
            let payload =
                crate::game_packets_extra::encode_move_entity_rot(entity, on_ground, y, x);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_MOVE_ENTITY_ROT, payload));
            format!("move_entity_rot entity {entity}")
        }
        "move_pos_rot" => {
            let entity = parts.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1);
            let f = |n: usize| parts.get(n).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let base = (f(2), f(3), f(4));
            let target = (f(5), f(6), f(7));
            let payload = crate::game_packets_extra::encode_move_entity_pos_rot(
                entity, false, base, target, 0, 0.0, 0.0,
            );
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_MOVE_ENTITY_POS_ROT, payload));
            format!("move_entity_pos_rot entity {entity}")
        }
        "pong" => {
            let id = parts.get(1).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
            let payload = crate::game_packets_extra::encode_pong_response(id);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_PONG_RESPONSE, payload));
            format!("pong_response {id}")
        }
        "cursoritem" => {
            match parts.get(1).and_then(|s| crate::items::item_registry().id_of(s)) {
                Some(id) => {
                    let count = parts.get(2).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1);
                    let payload =
                        crate::game_packets_extra::encode_set_cursor_item(Some(id as u32), count);
                    let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    w.pending_client_packets
                        .push((crate::game_packets_data::CB_SET_CURSOR_ITEM, payload));
                    format!("set_cursor_item {} x{count}", parts.get(1).unwrap())
                }
                None if parts.get(1).map(|s| *s == "empty").unwrap_or(false) => {
                    let payload = crate::game_packets_extra::encode_set_cursor_item(None, 0);
                    let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    w.pending_client_packets
                        .push((crate::game_packets_data::CB_SET_CURSOR_ITEM, payload));
                    "set_cursor_item empty".into()
                }
                _ => "Usage: cursoritem <item|empty> [count]".into(),
            }
        }
        // E116: the medium-packet batch.
        "bossadd" => {
            let name = parts.get(1).copied().unwrap_or("Wither");
            let progress = parts
                .get(2)
                .and_then(|s| s.parse::<f32>().ok())
                .unwrap_or(0.5);
            let payload = crate::game_packets_extra::encode_boss_event_add(
                0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10,
                name,
                progress,
                2, // RED
                0, // PROGRESS
                true, false, false,
            );
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_BOSS_EVENT, payload));
            format!("boss_event add {name} {progress}")
        }
        "bossremove" => {
            let payload = crate::game_packets_extra::encode_boss_event_remove(
                0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10,
            );
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_BOSS_EVENT, payload));
            "boss_event remove".into()
        }
        "awardstats" => {
            let payload = crate::game_packets_extra::encode_award_stats(&[(8, 1, 3), (8, 2, 1)]);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_AWARD_STATS, payload));
            "award_stats 2 entries".into()
        }
        "tagquery" => {
            let tx = parts.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1);
            let payload = crate::game_packets_extra::encode_tag_query(tx, "probe");
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_TAG_QUERY, payload));
            format!("tag_query tx {tx}")
        }
        "lookat" => {
            let f = |n: usize| parts.get(n).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let payload = crate::game_packets_extra::encode_player_look_at(
                0,
                (f(1), f(2), f(3)),
                None,
            );
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_PLAYER_LOOK_AT, payload));
            "player_look_at pos".into()
        }
        "packpush" => {
            let url = parts.get(1).copied().unwrap_or("http://localhost/pack.zip");
            let payload =
                crate::game_packets_extra::encode_resource_pack_push(1, url, "deadbeef", false);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_RESOURCE_PACK_PUSH, payload));
            format!("resource_pack_push {url}")
        }
        "packpop" => {
            let payload = crate::game_packets_extra::encode_resource_pack_pop(None);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_RESOURCE_PACK_POP, payload));
            "resource_pack_pop".into()
        }
        "chatcompletions" => {
            let action = parts.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
            let entries: Vec<&str> = parts[2..].to_vec();
            let payload =
                crate::game_packets_extra::encode_custom_chat_completions(action, &entries);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_CUSTOM_CHAT_COMPLETIONS, payload));
            format!("custom_chat_completions action {action} n {}", entries.len())
        }
        "deletechat" => {
            let id = parts.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
            let payload = crate::game_packets_extra::encode_delete_chat(id);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_DELETE_CHAT, payload));
            format!("delete_chat sig {id}")
        }
        "combatend" => {
            let duration = parts.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(40);
            let payload = crate::game_packets_extra::encode_player_combat_end(duration);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_PLAYER_COMBAT_END, payload));
            format!("player_combat_end {duration}")
        }
        "combatenter" => {
            let payload = crate::game_packets_extra::encode_player_combat_enter();
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_PLAYER_COMBAT_ENTER, payload));
            "player_combat_enter".into()
        }
        "combatkill" => {
            let entity = parts.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1);
            let message = parts.get(2).copied().unwrap_or("slain");
            let payload = crate::game_packets_extra::encode_player_combat_kill(entity, message);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_PLAYER_COMBAT_KILL, payload));
            format!("player_combat_kill entity {entity}")
        }
        "forchunk" => {
            let cx = parts.get(1).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
            let cz = parts.get(2).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
            let payload = crate::game_packets_extra::encode_forget_level_chunk(cx, cz);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_FORGET_LEVEL_CHUNK, payload));
            format!("forget_level_chunk {cx} {cz}")
        }
        "sectionblocks" => {
            let section = parts
                .get(1)
                .and_then(|s| i64::from_str_radix(s.trim_start_matches("0x"), 16).ok())
                .unwrap_or(0);
            let payload = crate::game_packets_extra::encode_section_blocks_update(
                section,
                &[(0x123, 45)],
            );
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_SECTION_BLOCKS_UPDATE, payload));
            format!("section_blocks_update 1 change")
        }
        "team" => {
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            let args = &parts[1..];
            match args {
                ["add", name] => {
                    if name.is_empty() || name.chars().count() > 16 { return "Invalid team name".into(); }
                    if let Err(error) = w.scoreboard.add_team(name) { return error; }
                    let mut packet = crate::game_packets_extra::encode_set_player_team_add(name, name, "", "", 0, 0, 0, 3);
                    crate::protocol::write_varint(&mut packet, 0);
                    w.broadcast(crate::game_packets_data::CB_SET_PLAYER_TEAM, packet);
                    format!("Created team {name}")
                }
                ["remove", name] => {
                    if w.scoreboard.teams.remove(*name).is_none() { return "Unknown team".into(); }
                    w.team_saved_data.forget_team(name);
                    w.broadcast(crate::game_packets_data::CB_SET_PLAYER_TEAM, crate::game_packets_extra::encode_set_player_team_team_remove(name));
                    format!("Removed team {name}")
                }
                ["modify", name, "friendlyFire", setting] => {
                    let value = match *setting { "true" => true, "false" => false, _ => return "Expected true or false".into() };
                    let Some(team) = w.scoreboard.teams.get_mut(*name) else { return "Unknown team".into() };
                    team.friendly_fire = value;
                    let mut packet = crate::game_packets_extra::encode_set_player_team_add(name, name, "", "", 0, 0, 0, if value { 3 } else { 2 });
                    let mut header = Vec::new(); crate::protocol::write_string(&mut header, name);
                    packet[header.len()] = 2;
                    w.broadcast(crate::game_packets_data::CB_SET_PLAYER_TEAM, packet);
                    format!("Team {name} friendlyFire = {value}")
                }
                ["join", name, members @ ..] if !members.is_empty() => {
                    if !w.scoreboard.teams.contains_key(*name) { return "Unknown team".into(); }
                    if members.iter().any(|m| m.starts_with('@')) { return "Team selectors are not supported yet".into(); }
                    for member in members {
                        if let Some(old) = w.scoreboard.team_of(member).map(str::to_owned) {
                            if old != *name {
                                w.broadcast(crate::game_packets_data::CB_SET_PLAYER_TEAM, crate::game_packets_extra::encode_set_player_team_members(4, &old, &[member]));
                            }
                        }
                        w.scoreboard.join_team(name, member).expect("team was checked");
                    }
                    w.broadcast(crate::game_packets_data::CB_SET_PLAYER_TEAM, crate::game_packets_extra::encode_set_player_team_members(3, name, members));
                    format!("Joined team {name}")
                }
                ["leave", members @ ..] if !members.is_empty() => {
                    if members.iter().any(|m| m.starts_with('@')) { return "Team selectors are not supported yet".into(); }
                    for member in members {
                        if let Some(old) = w.scoreboard.team_of(member).map(str::to_owned) {
                            w.scoreboard.teams.get_mut(&old).unwrap().members.retain(|m| m != member);
                            w.broadcast(crate::game_packets_data::CB_SET_PLAYER_TEAM, crate::game_packets_extra::encode_set_player_team_members(4, &old, &[member]));
                        }
                    }
                    "Left team".into()
                }
                _ => "Usage: team add|remove|join|leave|modify".into(),
            }
        }
        "teamremove" => {
            let name = parts.get(1).copied().unwrap_or("red");
            let payload = crate::game_packets_extra::encode_set_player_team_team_remove(name);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_SET_PLAYER_TEAM, payload));
            format!("set_player_team remove {name}")
        }
        "teamjoin" => {
            let name = parts.get(1).copied().unwrap_or("red");
            let players: Vec<&str> = parts[2..].to_vec();
            let payload =
                crate::game_packets_extra::encode_set_player_team_members(3, name, &players);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_SET_PLAYER_TEAM, payload));
            format!("set_player_team join {name} n {}", players.len())
        }
        // E117: border family + rotation/hurt/mount/vehicle/merchant.
        "borderinit" => {
            let payload = {
                let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
                border_initialize_payload(&world)
            };
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_INITIALIZE_BORDER, payload));
            "initialize_border queued".into()
        }
        "bordercenter" => {
            let f = |n: usize| parts.get(n).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let payload = crate::game_packets_extra::encode_set_border_center((f(1), f(2)));
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_SET_BORDER_CENTER, payload));
            format!("set_border_center {} {}", f(1), f(2))
        }
        "bordersize" => {
            let size = parts.get(1).and_then(|s| s.parse::<f64>().ok()).unwrap_or(100.0);
            let payload = crate::game_packets_extra::encode_set_border_size(size);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_SET_BORDER_SIZE, payload));
            format!("set_border_size {size}")
        }
        "borderlerp" => {
            let old = parts.get(1).and_then(|s| s.parse::<f64>().ok()).unwrap_or(100.0);
            let new = parts.get(2).and_then(|s| s.parse::<f64>().ok()).unwrap_or(200.0);
            let time = parts.get(3).and_then(|s| s.parse::<i64>().ok()).unwrap_or(1000);
            let payload = crate::game_packets_extra::encode_set_border_lerp_size(old, new, time);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_SET_BORDER_LERP_SIZE, payload));
            format!("set_border_lerp_size {old}->{new} over {time}")
        }
        "borderwarn" => {
            let delay = parts.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(5);
            let blocks = parts.get(2).and_then(|s| s.parse::<u32>().ok()).unwrap_or(10);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets.push((
                crate::game_packets_data::CB_SET_BORDER_WARNING_DELAY,
                crate::game_packets_extra::encode_set_border_warning_delay(delay),
            ));
            w.pending_client_packets.push((
                crate::game_packets_data::CB_SET_BORDER_WARNING_DISTANCE,
                crate::game_packets_extra::encode_set_border_warning_distance(blocks),
            ));
            format!("border warnings delay {delay} blocks {blocks}")
        }
        "playerrotation" => {
            let y = parts.get(1).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
            let x = parts.get(2).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
            let payload = crate::game_packets_extra::encode_player_rotation(y, false, x, false);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_PLAYER_ROTATION, payload));
            format!("player_rotation {y} {x}")
        }
        "hurtanim" => {
            let entity = parts.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1);
            let yaw = parts.get(2).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
            let payload = crate::game_packets_extra::encode_hurt_animation(entity, yaw);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_HURT_ANIMATION, payload));
            format!("hurt_animation entity {entity} yaw {yaw}")
        }
        "mountscreen" => {
            let container = parts.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1);
            let columns = parts.get(2).and_then(|s| s.parse::<u32>().ok()).unwrap_or(2);
            let entity = parts.get(3).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1);
            let payload =
                crate::game_packets_extra::encode_mount_screen_open(container, columns, entity);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_MOUNT_SCREEN_OPEN, payload));
            format!("mount_screen_open container {container}")
        }
        "vehiclemove" => {
            let f = |n: usize| parts.get(n).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let payload = crate::game_packets_extra::encode_move_vehicle(
                (f(1), f(2), f(3)),
                parts.get(4).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0),
                parts.get(5).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0),
            );
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_MOVE_VEHICLE, payload));
            "move_vehicle queued".into()
        }
        "merchantoffers" => {
            let offer = crate::game_packets_extra::MerchantOfferWire {
                cost_a: (339, 1), // emerald
                cost_b: None,
                result: (7788, 2),
                out_of_stock: false,
                uses: 0,
                max_uses: 4,
                xp: 2,
                special_price_diff: 0,
                price_multiplier: 0.05,
                demand: 0,
            };
            let payload = crate::game_packets_extra::encode_merchant_offers(
                1, &[offer], 2, 10, false, false,
            );
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_MERCHANT_OFFERS, payload));
            "merchant_offers 1 offer (emerald -> 2x#7788)".into()
        }
        // E118: the tail batch.
        "resetscore" => {
            let owner = parts.get(1).copied().unwrap_or("S1Probe");
            let objective = parts.get(2).copied();
            let payload = crate::game_packets_extra::encode_reset_score(owner, objective);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_RESET_SCORE, payload));
            match objective {
                Some(obj) => format!("reset_score {owner} obj {obj}"),
                None => format!("reset_score {owner} all"),
            }
        }
        "serverlinks" => {
            let payload = crate::game_packets_extra::encode_server_links(&[(
                0, // known type BUG_REPORT
                "http://localhost/bug",
            )]);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_SERVER_LINKS, payload));
            "server_links 1 entry".into()
        }
        "reportdetails" => {
            let payload = crate::game_packets_extra::encode_custom_report_details(&[
                ("server", "re_minecraft"),
            ]);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_CUSTOM_REPORT_DETAILS, payload));
            "custom_report_details 1 entry".into()
        }
        "lowdisk" => {
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_LOW_DISK_SPACE_WARNING, Vec::new()));
            "low_disk_space_warning queued".into()
        }
        "posteffects" => {
            let payload = crate::game_packets_extra::encode_post_effects(&["minecraft:speed"]);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_POST_EFFECTS, payload));
            "post_effects speed".into()
        }
        "projectilepower" => {
            let entity = parts.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1);
            let accel = parts.get(2).and_then(|s| s.parse::<f64>().ok()).unwrap_or(3.0);
            let payload = crate::game_packets_extra::encode_projectile_power(entity, accel);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_PROJECTILE_POWER, payload));
            format!("projectile_power entity {entity} accel {accel}")
        }
        "gametesthighlight" => {
            let i = |n: usize| parts.get(n).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
            let payload = crate::game_packets_extra::encode_game_test_highlight_pos(
                (i(1), i(2), i(3)),
                (i(4), i(5), i(6)),
            );
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_GAME_TEST_HIGHLIGHT_POS, payload));
            "game_test_highlight_pos queued".into()
        }
        "teststatus" => {
            let status = parts.get(1).copied().unwrap_or("ok");
            let size = parts.get(2).and_then(|s| s.parse::<i32>().ok()).map(|x| {
                (
                    x,
                    parts.get(3).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0),
                    parts.get(4).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0),
                )
            });
            let payload = crate::game_packets_extra::encode_test_instance_block_status(status, size);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_TEST_INSTANCE_BLOCK_STATUS, payload));
            format!("test_instance_block_status {status}")
        }
        "transientblock" => {
            let i = |n: usize| parts.get(n).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
            let state_id = parts.get(4).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1);
            let payload = crate::game_packets_extra::encode_add_transient_block(
                (i(1), i(2), i(3)),
                state_id,
            );
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_ADD_TRANSIENT_BLOCK, payload));
            format!("add_transient_block state {state_id}")
        }
        "possync" => {
            let entity = parts.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1);
            let f = |n: usize| parts.get(n).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let payload = crate::game_packets_extra::encode_entity_position_sync(
                entity,
                (f(2), f(3), f(4)),
                parts.get(5).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0),
                parts.get(6).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0),
                true,
            );
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_ENTITY_POSITION_SYNC, payload));
            format!("entity_position_sync entity {entity}")
        }
        "playerchat" => {
            let content = parts[1..].join(" ");
            if content.is_empty() {
                return "Usage: playerchat <message...>".into();
            }
            let payload = crate::game_packets_extra::encode_player_chat(
                1,
                0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10,
                1,
                &content,
                0, // CHAT
            );
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_PLAYER_CHAT, payload));
            format!("player_chat {content}")
        }
        "disguisedchat" => {
            let message = parts[1..].join(" ");
            if message.is_empty() {
                return "Usage: disguisedchat <message...>".into();
            }
            let payload = crate::game_packets_extra::encode_disguised_chat(&message, 0);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_DISGUISED_CHAT, payload));
            format!("disguised_chat {message}")
        }
        "teamadd" => {
            let name = parts.get(1).copied().unwrap_or("red");
            let payload = crate::game_packets_extra::encode_set_player_team_add(
                name,
                name,
                "[",
                "]",
                0, // always
                0, // always
                14, // RED
                3, // friendly fire + see invisible
            );
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_SET_PLAYER_TEAM, payload));
            format!("set_player_team add {name}")
        }
        // E118: real send sites for the E107-era encoders that only had tests.
        "rotatehead" => {
            let entity = parts.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(1);
            let yaw = parts.get(2).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
            let payload = crate::game_packets_extra::encode_rotate_head(entity, yaw);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_ROTATE_HEAD, payload));
            format!("rotate_head entity {entity} yaw {yaw}")
        }
        "bedata" => {
            let i = |n: usize| parts.get(n).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
            let pos = (i(1), i(2), i(3));
            let text = parts.get(4).copied().unwrap_or("");
            // A sign's front text as a block-entity NBT payload (TAG compound
            // with two string fields would be the full form; the probe asserts
            // the header, so keep the payload deterministic but minimal).
            let mut nbt = Vec::new();
            nbt.push(10); // TAG_Compound
            nbt.extend_from_slice(&0u16.to_be_bytes()); // empty root name
            nbt.push(8); // TAG_String
            nbt.extend_from_slice(&0u16.to_be_bytes()); // empty field name
            crate::protocol::write_string(&mut nbt, text);
            nbt.push(0); // compound end
            let payload = crate::game_packets_extra::encode_block_entity_data(pos, 9, &nbt);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_BLOCK_ENTITY_DATA, payload));
            format!("block_entity_data at {pos:?}")
        }
        // E119: `recipebook` — CB 75 with every crafting_data recipe mapped to
        // a RecipeDisplayEntry (shaped/shapeless → crafting_misc, cooking →
        // furnace-family categories by kind).
        "recipebook" => {
            let mut entries: Vec<(u32, crate::game_packets_extra::RecipeBookEntryWire, u32)> =
                Vec::new();
            let mut id = 0u32;
            for recipe in crate::crafting_data::SHAPED {
                let mut cells = Vec::with_capacity(recipe.cells.len());
                for &cell in recipe.cells {
                    if cell == 0xFFFF {
                        cells.push(None);
                    } else {
                        let item =
                            crate::crafting_data::CELL_SETS[cell as usize][0] as u32;
                        cells.push(Some((item, 1)));
                    }
                }
                entries.push((
                    id,
                    crate::game_packets_extra::RecipeBookEntryWire {
                        display: crate::game_packets_extra::RecipeDisplayWire::Shaped {
                            width: recipe.width as u32,
                            height: recipe.height as u32,
                            cells,
                            result: (recipe.result, recipe.count),
                            station: crate::items::item_registry().id_of("crafting_table").unwrap_or(0) as u32,
                        },
                        notification: true,
                        highlight: false,
                    },
                    crate::game_packets_extra::RCAT_CRAFTING_MISC,
                ));
                id += 1;
            }
            for recipe in crate::crafting_data::SHAPELESS {
                let ingredients: Vec<(u32, u32)> = recipe
                    .ingredients
                    .iter()
                    .map(|&cell| {
                        (crate::crafting_data::CELL_SETS[cell as usize][0] as u32, 1)
                    })
                    .collect();
                entries.push((
                    id,
                    crate::game_packets_extra::RecipeBookEntryWire {
                        display: crate::game_packets_extra::RecipeDisplayWire::Shapeless {
                            ingredients,
                            result: (recipe.result, recipe.count),
                            station: crate::items::item_registry().id_of("crafting_table").unwrap_or(0) as u32,
                        },
                        notification: true,
                        highlight: false,
                    },
                    crate::game_packets_extra::RCAT_CRAFTING_MISC,
                ));
                id += 1;
            }
            for recipe in crate::crafting_data::COOKING {
                entries.push(cooking_recipe_book_entry(recipe, id, false));
                id += 1;
            }
            let n = entries.len();
            let refs: Vec<(u32, &crate::game_packets_extra::RecipeBookEntryWire, u32)> =
                entries.iter().map(|(i, e, c)| (*i, e, *c)).collect();
            let payload = crate::game_packets_extra::encode_recipe_book_add(&refs, true);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_RECIPE_BOOK_ADD, payload));
            format!("recipe_book_add {n} entries (replace)")
        }
        // E119: `ghostrecipe <containerId> <shaped|furnace>` — CB 64 with a
        // representative display (first shaped recipe / first furnace recipe).
        "ghostrecipe" => {
            let container = parts.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
            let kind = parts.get(2).copied().unwrap_or("shaped");
            let display = if kind == "furnace" {
                let recipe = &crate::crafting_data::COOKING[0];
                crate::game_packets_extra::RecipeDisplayWire::Furnace {
                    ingredient: (
                        crate::crafting_data::CELL_SETS[recipe.ingredient as usize][0] as u32,
                        1,
                    ),
                    result: (recipe.result, recipe.count),
                    station: crate::items::item_registry().id_of("furnace").unwrap_or(0) as u32,
                    duration: recipe.cooking_time,
                    experience: recipe.experience,
                }
            } else {
                let recipe = &crate::crafting_data::SHAPED[0];
                let mut cells = Vec::with_capacity(recipe.cells.len());
                for &cell in recipe.cells {
                    if cell == 0xFFFF {
                        cells.push(None);
                    } else {
                        let item = crate::crafting_data::CELL_SETS[cell as usize][0] as u32;
                        cells.push(Some((item, 1)));
                    }
                }
                crate::game_packets_extra::RecipeDisplayWire::Shaped {
                    width: recipe.width as u32,
                    height: recipe.height as u32,
                    cells,
                    result: (recipe.result, recipe.count),
                    station: crate::items::item_registry().id_of("crafting_table").unwrap_or(0) as u32,
                }
            };
            let payload = crate::game_packets_extra::encode_place_ghost_recipe(container, &display);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_PLACE_GHOST_RECIPE, payload));
            format!("place_ghost_recipe container {container} {kind}")
        }
        // E119: `startconfig` — CB 120 (empty; asks the client to switch to
        // the configuration phase).
        "startconfig" => {
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_START_CONFIGURATION, Vec::new()));
            "start_configuration queued".into()
        }
        // E119: `cleardialog` — CB 142 (empty).
        "cleardialog" => {
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_CLEAR_DIALOG, Vec::new()));
            "clear_dialog queued".into()
        }
        // E119: `updatetags` — CB 137 with one representative block tag
        // (minecraft:logs = [oak_log, spruce_log] registry ids).
        "updatetags" => {
            let oak = crate::block_interaction::block_registry().id_of("oak_log").unwrap_or(0);
            let spruce = crate::block_interaction::block_registry().id_of("spruce_log").unwrap_or(0);
            let registries = vec![(
                "minecraft:block",
                vec![("minecraft:logs", vec![oak as u32, spruce as u32])],
            )];
            let payload = crate::game_packets_extra::encode_update_tags(&registries);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            w.pending_client_packets
                .push((crate::game_packets_data::CB_UPDATE_TAGS, payload));
            "update_tags 1 registry 1 tag".into()
        }
        // E102: inspect the dropped-item entities (used by the canSurvive probe
        // to prove a block that lost its support actually drops its loot).
        "items" => {
            let w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            if w.dropped_items.is_empty() {
                return "no dropped items".into();
            }
            let mut lines: Vec<String> = w
                .dropped_items
                .values()
                .map(|it| {
                    let name = crate::items::item_registry()
                        .name_of(it.stack.item.unwrap_or(0) as usize)
                        .unwrap_or("?");
                    format!(
                        "#{} {} x{} at {:.1} {:.1} {:.1}",
                        it.entity_id, name, it.stack.count, it.pos.0, it.pos.1, it.pos.2
                    )
                })
                .collect();
            lines.sort();
            lines.join("\n")
        }
        // E102: switch the hotbar selection (SB 9 `set_carried_item` without a
        // client round-trip). Probes need it because dropped loot can occupy
        // slot 0 before they hand the player a specific item.
        "select" => {
            let slot: usize = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            if w.inventories.is_empty() {
                return "No player is online".into();
            }
            let mut n = 0;
            for inv in w.inventories.values_mut() {
                if inv.set_selected(slot) {
                    n += 1;
                }
                inv.bump_state();
            }
            format!("selected slot {slot} for {n} player(s)")
        }
        "give" => {
            let name = parts.get(1).copied().unwrap_or("");
            let count: u32 = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(1);
            let Some(item_id) = crate::block_interaction::item_id_of(name) else {
                return format!("Unknown item: {name}");
            };
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            if w.inventories.is_empty() {
                return "No player is online".into();
            }
            // `GiveCommand#giveItem` (`:59-67`): when `add` cannot take the
            // whole stack, the remainder is spawned at the player
            // (`createItemStackToDrop(...).setNoPickUpDelay()`), never lost.
            let keys: Vec<u64> = w.inventories.keys().copied().collect();
            let mut leftover = 0;
            let mut n = 0;
            for key in keys {
                let (left, at) = {
                    let inv = w.inventories.get_mut(&key).unwrap();
                    let left = inv.add(item_id as u32, count);
                    inv.bump_state();
                    (left, w.players.get(&key).copied())
                };
                if left > 0 {
                    if let Some(at) = at {
                        let overflow = crate::inventory::Stack::of(item_id as u32, left);
                        if let Some(id) = w.drop_from_player(key, overflow, false, false) {
                            if let Some(item) = w.dropped_items.get_mut(&id) {
                                // `ItemEntity#setNoPickUpDelay`.
                                item.pickup_delay = 0;
                            }
                        } else {
                            w.spawn_scattered_drop(at, crate::inventory::Stack::of(item_id as u32, left));
                        }
                    } else {
                        leftover = left;
                    }
                }
                n += 1;
            }
            if leftover > 0 {
                format!("Gave {} x{} to {} player(s), {} did not fit", name, count - leftover, n, leftover)
            } else {
                format!("Gave {} x{} to {} player(s)", name, count, n)
            }
        }
        // E65: `save-all` (vanilla `SaveAllCommand`).
        "save-all" => {
            let out = {
                let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                w.save_world()
            };
            match out {
                Ok(()) => "Saved the game".into(),
                Err(e) => format!("Save failed: {e}"),
            }
        }
        // S5/S6 (E59/E60): the world-simulation debug surface used by
        // `work/test_s4_s7_runtime.py`. It installs a small circuit in chunk
        // (2,2) — the pinned chunk(0,0) SHA-256 is untouched — and reports
        // the runtime state over the existing console/RCON text surface.
        "sim" => {
            match parts.get(1).copied().unwrap_or("help") {
                "install" => {
                    let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    let mut rt = std::mem::take(&mut w.redstone);
                    rt.install_debug_circuit(&mut w);
                    w.redstone = rt;
                    let mut be = std::mem::take(&mut w.block_entities);
                    be.install_debug_containers(&mut w);
                    w.block_entities = be;
                    "sim installed: redstone chain (32..44,64,32) + chest/hopper (36,64..66,36)".into()
                }
                "toggle" => {
                    let power = parts.get(2).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
                    let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    w.redstone.set_source_power((32, 64, 32), power);
                    format!("sim source power = {}", power.clamp(0, 15))
                }
                "state" => {
                    let w = state.world.lock().unwrap_or_else(|e| e.into_inner());
                    let chain: Vec<String> = (33..=39)
                        .map(|x| format!("{}:{}", x, w.redstone.wire_power((x, 64, 32))))
                        .collect();
                    let rep = w.redstone.devices.get(&(40, 64, 32));
                    let piston = w.redstone.devices.get(&(44, 64, 32));
                    let source = w
                        .block_entities
                        .contents((36, 66, 36))
                        .map(|s| s.iter().map(|i| i.count).sum::<u32>())
                        .unwrap_or(0);
                    let dest = w
                        .block_entities
                        .contents((36, 64, 36))
                        .map(|s| s.iter().map(|i| i.count).sum::<u32>())
                        .unwrap_or(0);
                    let hopper = w
                        .block_entities
                        .contents((36, 65, 36))
                        .map(|s| s.iter().map(|i| i.count).sum::<u32>())
                        .unwrap_or(0);
                    format!(
                        "sim state rt={} be={} chain={} source={} repeater_powered={} repeater_delay={} piston_extended={} hopper_moves={} chest_source={} chest_hopper={} chest_dest={}",
                        w.redstone.game_time,
                        w.block_entities.game_time,
                        chain.join(","),
                        w.redstone.devices.get(&(32, 64, 32)).map_or(0, |d| d.power),
                        rep.map_or(0, |d| d.powered as i32),
                        rep.map_or(0, |d| crate::redstone_devices::repeater_ticks(d.delay)),
                        piston.map_or(0, |d| d.powered as i32),
                        w.block_entities.total_moves,
                        source,
                        hopper,
                        dest,
                    )
                }
                _ => "sim commands: install | toggle <0..15> | state".into(),
            }
        }
        "invclear" => {
            // Empty every online player's inventory (probe / debug helper).
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<u64> = w.inventories.keys().copied().collect();
            for k in &keys {
                let inv = w.join_inventory(*k);
                for slot in 0..crate::inventory::SLOT_COUNT {
                    inv.set_slot(slot, crate::inventory::Stack::EMPTY);
                }
                inv.dirty = true;
            }
            format!("invclear {} player(s)", keys.len())
        }
        "stateid" => {
            // `stateid <x> <y> <z>` - the wire state id at a position plus its
            // property list (probe surface for client/server id agreement).
            let nums: Vec<i32> = parts
                .iter()
                .skip(1)
                .filter_map(|s| s.parse().ok())
                .collect();
            if nums.len() < 3 {
                return "usage: stateid <x> <y> <z>".into();
            }
            let pos = (nums[0], nums[1], nums[2]);
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            let Some(id) = w.block(pos) else {
                return format!("stateid: no chunk at {pos:?}");
            };
            let sid = w.state_at(pos);
            let name = crate::worldgen::block_name(id);
            let props = crate::state_props::state_values(sid)
                .map(|(_, v)| {
                    v.iter()
                        .map(|(k, val)| format!("{k}={val}"))
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .unwrap_or_default();
            format!("stateid {sid} block {name} props [{props}]")
        }
        "villager" => {
            // E135: `villager <id>` — the persisted `VillagerData` / `Xp` /
            // `Offers` readback (probe surface for the restart round trip).
            let Some(id) = parts.get(1).and_then(|s| s.parse::<u32>().ok()) else {
                return "usage: villager <id>".into();
            };
            let mut w = state.world.lock().unwrap_or_else(|e| e.into_inner());
            if w.mob_path(id) != Some("villager") {
                return format!("villager: no villager with id {id}");
            }
            let profession = w.villager_profession(id);
            let (level, xp, offers) = {
                let m = w.open_merchant(id, profession);
                (m.villager_level, m.villager_xp, m.offers.len())
            };
            format!(
                "villager {id} profession {profession} level {level} xp {xp} offers {offers}"
            )
        }

        "help" => "Available commands: list, say, stop, sim, help".into(),
        _ => format!("Unknown command: {}", head),
    }
}


#[cfg(test)]
mod r07_chunk_generation_tests {
    use super::*;
    use std::collections::{BTreeMap, VecDeque};
    use std::sync::Mutex;

    #[test]
    fn trigger_lock_state_and_value_survive_cold_reopen() {
        let dir = std::env::temp_dir().join(format!("mc_trigger_{}_{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let context = std::sync::Arc::new(component_core::registry_context::RegistryContext::default());
        let mut world = crate::block_interaction::BlockWorld::try_with_storage_context(42, &dir, context.clone()).unwrap();
        assert_eq!(super::scoreboard_command(&mut world, &["objectives", "add", "vote", "trigger"]), "Added objective vote");
        assert_eq!(super::trigger_command(&mut world, "Alice", &["vote"]), "Trigger is not enabled");
        assert_eq!(super::scoreboard_command(&mut world, &["players", "enable", "Alice", "vote"]), "Enabled vote for Alice");
        assert_eq!(world.scoreboard.score_locked("Alice", "vote"), Some(false));
        world.save_world().unwrap(); drop(world);
        let mut world = crate::block_interaction::BlockWorld::try_with_storage_context(42, &dir, context.clone()).unwrap();
        assert_eq!(world.scoreboard.score_locked("Alice", "vote"), Some(false));
        assert_eq!(super::trigger_command(&mut world, "Alice", &["vote", "add", "-3"]), "Trigger vote = -3");
        assert_eq!(super::trigger_command(&mut world, "Alice", &["vote"]), "Trigger is not enabled");
        world.save_world().unwrap(); drop(world);
        let mut world = crate::block_interaction::BlockWorld::try_with_storage_context(42, &dir, context.clone()).unwrap();
        assert_eq!(world.scoreboard.score_locked("Alice", "vote"), Some(true));
        assert_eq!(world.scoreboard.score_of("Alice", "vote"), Some(-3));
        assert_eq!(super::scoreboard_command(&mut world, &["players", "enable", "Alice", "vote"]), "Enabled vote for Alice");
        assert_eq!(super::trigger_command(&mut world, "Alice", &["vote", "set", "17"]), "Trigger vote = 17");
        assert_eq!(world.scoreboard.score_locked("Alice", "vote"), Some(true));
        drop(world); std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn operator_commands_persist_and_update_authoritative_permissions() {
        let dir = std::env::temp_dir().join(format!("mc_ops_{}_{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut state = isolated_state();
        Arc::get_mut(&mut state).unwrap().access_directory = dir.clone();
        let uuid = [0x42; 16];
        state.players_mutex.lock().unwrap().push(crate::server::GameProfile { uuid, name: "Alice".into() });
        std::fs::write(dir.join("ops.json"), b"[{\"uuid\":\"bad\",\"name\":\"retained\",\"extra\":123}]").unwrap();
        assert_eq!(super::run_command(&state, "op Alice"), "Granted operator to Alice");
        assert_eq!(state.player_operator_level(&uuid), Some(4));
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("ops.json")).unwrap()).unwrap();
        assert_eq!(saved.as_array().unwrap().len(), 2);
        assert_eq!(saved[0]["extra"], 123);
        assert_eq!(crate::server_access::ServerAccess::load(&dir, false).operator_level(&uuid), Some(4));
        assert!(super::player_command_allowed(state.player_operator_level(&uuid), "scoreboard objectives list"));
        assert_eq!(super::run_command(&state, "deop Alice"), "Revoked operator from Alice");
        assert_eq!(state.player_operator_level(&uuid), None);
        assert!(!super::player_command_allowed(state.player_operator_level(&uuid), "scoreboard objectives list"));
        assert_eq!(crate::server_access::ServerAccess::load(&dir, false).operator_level(&uuid), None);
        std::fs::write(dir.join("ops.json"), b"not json").unwrap();
        assert!(super::run_command(&state, "op Alice").contains("invalid ops.json"));
        assert_eq!(state.player_operator_level(&uuid), None);
        assert_eq!(std::fs::read(dir.join("ops.json")).unwrap(), b"not json");
        drop(state); std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn contextual_command_suggestions_respect_permissions_trigger_state_and_utf16() {
        let mut world = crate::block_interaction::BlockWorld::new(9);
        world.scoreboard.add_objective("vote", "trigger").unwrap();
        world.scoreboard.add_objective("other", "trigger").unwrap();
        world.scoreboard.add_objective("points", "dummy").unwrap();
        world.scoreboard.set_score("Alice", "vote", 0);
        world.scoreboard.set_score_locked("Alice", "vote", false);
        let (_, _, names) = super::player_command_suggestions(&world, "Alice", None, "/trigger v");
        assert_eq!(names, vec!["vote"]);
        assert!(super::player_command_suggestions(&world, "Bob", None, "/trigger v").2.is_empty());
        assert!(super::player_command_suggestions(&world, "Alice", None, "/scoreboard players ").2.is_empty());
        assert!(super::player_command_suggestions(&world, "Alice", None, "/sc").2.is_empty());
        assert!(super::player_command_suggestions(&world, "Alice", Some(2), "/sc").2.contains(&"scoreboard".into()));
        let input = "/scoreboard players get 😀 po";
        let (start, length, names) = super::player_command_suggestions(&world, "Alice", Some(2), input);
        assert_eq!(start, "/scoreboard players get 😀 ".encode_utf16().count());
        assert_eq!(length, 2); assert_eq!(names, vec!["points"]);
        world.scoreboard.set_score_locked("Alice", "vote", true);
        assert!(super::player_command_suggestions(&world, "Alice", None, "/trigger v").2.is_empty());
    }

    #[test]
    fn session_tree_respects_player_command_permissions() {
        let plain = super::session_command_tree(None);
        let operator = super::session_command_tree(Some(2));
        let has = |bytes: &[u8], text: &[u8]| bytes.windows(text.len()).any(|part| part == text);
        assert!(has(&plain, b"trigger"));
        assert!(!has(&plain, b"scoreboard"));
        assert!(has(&operator, b"scoreboard"));
        assert!(!has(&operator, b"whitelist"));
    }

    #[test]
    fn trigger_dispatch_uses_the_actual_player_identity() {
        let state = isolated_state();
        assert_eq!(super::run_command(&state, "scoreboard objectives add vote trigger"), "Added objective vote");
        assert_eq!(super::run_command(&state, "scoreboard players enable Alice vote"), "Enabled vote for Alice");
        let alice = super::CommandSource::Player { uuid: [4; 16], name: "Alice" };
        let bob = super::CommandSource::Player { uuid: [5; 16], name: "Bob" };
        assert_eq!(super::dispatch_command(&state, bob, "trigger vote").as_deref(), Some("Trigger is not enabled"));
        assert_eq!(super::dispatch_command(&state, alice, "trigger vote").as_deref(), Some("Trigger vote = 1"));
        assert_eq!(super::run_command(&state, "trigger vote"), "Trigger requires a player");
    }

    #[test]
    fn scoreboard_operations_follow_native_integer_rules_and_survive_reopen() {
        let dir = std::env::temp_dir().join(format!("mc_score_ops_{}_{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let context = std::sync::Arc::new(component_core::registry_context::RegistryContext::default());
        let mut world = crate::block_interaction::BlockWorld::try_with_storage_context(42, &dir, context.clone()).unwrap();
        world.register_broadcast_listener(1);
        let run = |world: &mut crate::block_interaction::BlockWorld, text: &str| {
            super::scoreboard_command(world, &text.split_whitespace().collect::<Vec<_>>())
        };
        run(&mut world, "objectives add a dummy"); run(&mut world, "objectives add b dummy");
        for (op, left, right, expected) in [("=", 7, 3, 3), ("+=", 7, 3, 10), ("-=", 7, 3, 4),
            ("*=", 7, 3, 21), ("/=", -7, 3, -3), ("%=", -7, 3, 2), ("/=", 7, -3, -3),
            ("%=", 7, -3, -2), ("<", 7, 3, 3), (">", 7, 3, 7), ("+=", i32::MAX, 1, i32::MIN),
            ("/=", i32::MIN, -1, i32::MIN)] {
            world.scoreboard.set_score("Alice", "a", left); world.scoreboard.set_score("Bob", "b", right);
            run(&mut world, &format!("players operation Alice a {op} Bob b"));
            assert_eq!(world.scoreboard.score_of("Alice", "a"), Some(expected), "{left} {op} {right}");
        }
        world.scoreboard.set_score("Alice", "a", 8); world.scoreboard.set_score("Bob", "b", 3);
        run(&mut world, "players operation Alice a >< Bob b");
        assert_eq!((world.scoreboard.score_of("Alice", "a"), world.scoreboard.score_of("Bob", "b")), (Some(3), Some(8)));
        assert_eq!(run(&mut world, "players operation Alice a /= Missing b"), "Division by zero");
        assert_eq!(world.scoreboard.score_of("Missing", "b"), Some(0));
        assert_eq!(world.scoreboard.score_of("Alice", "a"), Some(3));
        world.save_world().unwrap(); drop(world);
        let reopened = crate::block_interaction::BlockWorld::try_with_storage_context(42, &dir, context).unwrap();
        assert_eq!((reopened.scoreboard.score_of("Alice", "a"), reopened.scoreboard.score_of("Bob", "b")), (Some(3), Some(8)));
        drop(reopened); std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn scoreboard_root_dispatch_uses_production_command_path() {
        let state = isolated_state();
        assert_eq!(super::run_command(&state, "scoreboard objectives add points dummy"), "Added objective points");
        assert_eq!(super::run_command(&state, "scoreboard players set Alice points 8"), "Score Alice points = 8");
        assert_eq!(super::run_command(&state, "scoreboard players get Alice points"), "Score Alice points = 8");
    }

    #[test]
    fn scoreboard_commands_update_broadcast_and_cold_reopen() {
        let dir = std::env::temp_dir().join(format!("mc_score_command_{}_{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let context = std::sync::Arc::new(component_core::registry_context::RegistryContext::default());
        let mut world = crate::block_interaction::BlockWorld::try_with_storage_context(42, &dir, context.clone()).unwrap();
        world.register_broadcast_listener(1);
        let run = |world: &mut crate::block_interaction::BlockWorld, text: &str| {
            super::scoreboard_command(world, &text.split_whitespace().collect::<Vec<_>>())
        };
        assert_eq!(run(&mut world, "objectives add points dummy"), "Added objective points");
        assert_eq!(run(&mut world, "players set Alice points 4"), "Score Alice points = 4");
        assert_eq!(run(&mut world, "players add Alice points 6"), "Score Alice points = 10");
        assert_eq!(run(&mut world, "players remove Alice points 3"), "Score Alice points = 7");
        assert_eq!(run(&mut world, "objectives setdisplay sidebar points"), "Display sidebar = points");
        assert_eq!(run(&mut world, "objectives add hp health"), "Added objective hp");
        assert_eq!(run(&mut world, "players set Alice hp 3"), "Objective is read-only");
        assert_eq!(run(&mut world, "players set @a points 3"), "Score selectors are not supported yet");
        let ids = world.take_broadcast(1).into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        assert_eq!(ids.iter().filter(|&&id| id == crate::game_packets_data::CB_SET_SCORE).count(), 3);
        world.save_world().unwrap(); drop(world);
        let mut world = crate::block_interaction::BlockWorld::try_with_storage_context(42, &dir, context.clone()).unwrap();
        assert_eq!(run(&mut world, "players get Alice points"), "Score Alice points = 7");
        assert_eq!(world.scoreboard.displays.get(&1).map(String::as_str), Some("points"));
        assert_eq!(run(&mut world, "players reset Alice points"), "Reset scores for Alice");
        assert_eq!(run(&mut world, "objectives remove points"), "Removed objective points");
        assert!(world.scoreboard.displays.is_empty());
        assert_eq!(run(&mut world, "objectives add points dummy"), "Added objective points");
        assert_eq!(run(&mut world, "players get Alice points"), "Score not found");
        world.save_world().unwrap(); drop(world);
        let reopened = crate::block_interaction::BlockWorld::try_with_storage_context(42, &dir, context).unwrap();
        assert_eq!(reopened.scoreboard.score_of("Alice", "points"), None);
        assert!(reopened.scoreboard.displays.is_empty());
        drop(reopened); std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn team_commands_control_real_player_and_arrow_admission() {
        let state = isolated_state();
        assert_eq!(super::run_command(&state, "team add red"), "Created team red");
        assert_eq!(super::run_command(&state, "team join red Alice Bob"), "Joined team red");
        {
            let mut world = state.world.lock().unwrap();
            world.register_player_name(1, "Alice"); world.register_player_name(2, "Bob");
            assert!(world.arrow_can_hit_player(Some(1), 2), "native teams allow friendly fire by default");
        }
        assert_eq!(super::run_command(&state, "team modify red friendlyFire false"), "Team red friendlyFire = false");
        {
            let mut world = state.world.lock().unwrap();
            for (key, z) in [(1, 8.0), (2, 10.0)] {
                world.set_player_pos(key, (8.0, 100.0, z));
                world.join_vitals(key); world.join_inventory(key); world.join_player_entity(key);
            }
            assert!(!world.arrow_can_hit_player(Some(1), 2));
            world.get_or_generate(0, 0);
            for x in 6..=10 { for y in 99..=103 { for z in 7..=12 {
                world.set_block((x, y, z), crate::worldgen::AIR);
            } } }
            world.set_player_rot(1, 0.0, 0.0);
            let spear = crate::items::item_registry().id_of("iron_spear").unwrap() as u32;
            world.inventories.get_mut(&1).unwrap().set_slot(0, crate::inventory::Stack::of(spear, 1));
            assert!(!crate::piercing::living_targets(&world, 1).contains(&crate::piercing::Target::Player(2)));
            let (attacker_id, victim_id) = (world.player_entity_ids[&1], world.player_entity_ids[&2]);
            assert!(super::attack_other_player(&mut world, 1, 2, attacker_id, victim_id, true).is_none());
            assert_eq!(world.player_vitals(2).unwrap().health, 20.0);
        }
        assert_eq!(super::run_command(&state, "team add blue"), "Created team blue");
        assert_eq!(super::run_command(&state, "team join blue Bob"), "Joined team blue");
        assert!(state.world.lock().unwrap().arrow_can_hit_player(Some(1), 2));
        {
            let mut world = state.world.lock().unwrap();
            world.register_broadcast_listener(3);
            super::queue_team_snapshot(&mut world, 3);
            let snapshots = world.take_broadcast(3).into_iter().filter(|(id, _)| *id == crate::game_packets_data::CB_SET_PLAYER_TEAM).collect::<Vec<_>>();
            assert_eq!(snapshots.len(), 2, "new listener receives both current teams");
            assert!(snapshots.iter().any(|(_, data)| data.windows(5).any(|bytes| bytes == b"Alice")));
            assert!(snapshots.iter().any(|(_, data)| data.windows(3).any(|bytes| bytes == b"Bob")));
        }
        assert_eq!(super::run_command(&state, "objectives add points dummy Points"), "objective points (dummy) added");
        assert_eq!(super::run_command(&state, "score Alice points 13"), "score Alice points = 13");
        assert_eq!(super::run_command(&state, "objectives setdisplay 1 points"), "display slot 1 -> points");
        {
            let mut world = state.world.lock().unwrap();
            world.register_broadcast_listener(4);
            super::queue_scoreboard_snapshot(&mut world, 4);
            let packets = world.take_broadcast(4);
            assert_eq!(packets.iter().map(|(id, _)| *id).collect::<Vec<_>>(), vec![
                crate::game_packets_data::CB_SET_OBJECTIVE, crate::game_packets_data::CB_SET_SCORE,
                crate::game_packets_data::CB_SET_DISPLAY_OBJECTIVE]);
        }
        assert_eq!(super::run_command(&state, "team join red @a"), "Team selectors are not supported yet");
        assert_eq!(state.world.lock().unwrap().scoreboard.team_of("Bob"), Some("blue"));
    }

    pub(super) fn isolated_state() -> Arc<ServerState> {
        let (rsa_public, rsa_private) = crate::crypt::generate_key_pair();
        let mut world = crate::block_interaction::BlockWorld::new(42);
        world.players.insert(1, (8.5, 64.0, 8.5));
        let registry_snapshot=Arc::new(crate::registry_snapshot::RegistrySnapshot::legacy_fixture());
        world.component_context=registry_snapshot.context.clone();
        Arc::new(ServerState {
            registry_snapshot:Ok(registry_snapshot),
            properties: BTreeMap::new(), players_mutex: Mutex::new(Vec::new()),
            admission_mutex: Mutex::new(crate::session::AdmissionRegistry::default()),
            access: std::sync::RwLock::new(crate::server_access::ServerAccess::default()),
            properties_path: std::path::PathBuf::from("server.properties"),
            access_directory: std::path::PathBuf::from("."),
            max_players: 20, operator_player_limit_bypass: std::collections::HashSet::new(),
            session_id: [0; 16], rsa_public, rsa_private,
            console_commands: Mutex::new(VecDeque::new()),
            stop_requested: std::sync::atomic::AtomicBool::new(false),
            chat_message_index: std::sync::atomic::AtomicU32::new(0),
            status_heartbeat_interval: 0, world: Mutex::new(crate::world_set::WorldSet::from_legacy_overworld(world)),
            pack_repository: std::sync::RwLock::new(crate::packs::PackRepository::vanilla_only(&std::path::PathBuf::from("datapacks"))),
            function_library: std::sync::RwLock::new(crate::function::FunctionLibrary::default()),
            _world_lock: None,
        })
    }

    #[test]
    fn stop_drains_admission_and_queues_retry_without_claiming_a_save() {
        let root = std::env::temp_dir().join(format!(
            "re_minecraft_stop_retry_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        std::fs::create_dir_all(&root).unwrap();
        let state = isolated_state();
        state.access.write().unwrap().set_whitelist_enabled(false);
        {
            let mut world = state.world.lock().unwrap();
            world.storage = Some(crate::storage::WorldStorage::open(&root));
        }

        let uuid = [0xB6; 16];
        let key = 0x5700;
        let name = "StopRetry";
        let profile = crate::server::GameProfile { uuid, name: name.into() };
        let mut lease = state.new_player_session(uuid, key);
        let prepared = state.world.lock().unwrap()
            .prepare_player_session_state(uuid, name).expect("prepare real storage-backed player snapshot");
        lease.bind_prepared_dimension(prepared.dimension).unwrap();
        let token = lease.token;
        state.activate_player_session(
            &lease,
            &profile,
            "127.0.0.1:25565".parse().unwrap(),
            move |world| world.commit_player_session_state(key, token, name, uuid, prepared),
        ).expect("activate test player through the production admission path");

        // Cause the first component write in the detached UUID bundle to fail
        // after disconnect cleanup has retained the snapshot in memory.
        let playerdata = root.join("playerdata");
        std::fs::write(&playerdata, b"injected I/O blocker").unwrap();
        let cleanup = state.finish_player_session(&lease, |world, active| {
            assert!(active);
            Some(world.leave_player_session(key, lease.token, true).expect("owner cleanup"))
        }).expect("lease owns its runtime player").expect("active player was removed");
        assert!(cleanup.save_error.is_some(), "injected UUID file failure must leave a retryable snapshot");

        let requested = run_command(&state, "stop");
        assert_eq!(requested, "Stopping the server after draining connected players");
        assert!(state.is_draining(), "stop closes admission before listener drain begins");
        assert!(state.stop_requested.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(std::fs::read(&playerdata).unwrap(), b"injected I/O blocker",
            "stop request must not claim to save or overwrite the blocked player component file");
        assert!(matches!(state.pre_login_admission([0xC7; 16]),
            Err(crate::session::AdmissionFailure::ServerStopping)),
            "new login admission is rejected after stop linearizes");

        std::fs::remove_file(&playerdata).unwrap();
        let retried = run_command(&state, "stop");
        assert_eq!(retried, "Final save retry requested");
        assert_eq!(state.console_commands.lock().unwrap().pop_front().as_deref(),
            Some(DEDICATED_FINAL_SAVE_RETRY),
            "a repeated stop during SaveFailed queues the authoritative runner retry");
        state.world.lock().unwrap().save_world().expect("final retry saves the retained player snapshot");

        let mut storage = crate::storage::WorldStorage::open(&root);
        assert!(storage.load_player_uuid_checked(&uuid).unwrap().is_some(),
            "retry must persist the detached playerdata before stopping");
        let uuid_hex: String = uuid.iter().map(|byte| format!("{byte:02x}")).collect();
        let uuid_text = format!("{}-{}-{}-{}-{}", &uuid_hex[0..8], &uuid_hex[8..12],
            &uuid_hex[12..16], &uuid_hex[16..20], &uuid_hex[20..32]);
        assert!(root.join("stats").join(format!("{uuid_text}.json")).is_file(),
            "the component bundle includes statistics");
        assert!(root.join("advancements").join(format!("{uuid_text}.json")).is_file(),
            "the component bundle includes advancements");
        assert_eq!(storage.load_recipe_advancement_progress(&uuid), std::collections::BTreeMap::new(),
            "the component bundle includes the advancement snapshot");

        let resolved = std::fs::canonicalize(&root).unwrap();
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        assert!(resolved.starts_with(&temp), "test cleanup escaped temp: {}", resolved.display());
        std::fs::remove_dir_all(resolved).unwrap();
    }

    fn chunk_payload_state(payload: &[u8], pos: crate::block_interaction::Pos) -> u32 {
        let mut offset = 8; // chunk X/Z
        let _heightmaps = crate::chunk_packet::read_heightmaps(payload, &mut offset);
        let data_len = crate::protocol::read_varint(payload, &mut offset) as usize;
        let data_end = offset.checked_add(data_len).expect("chunk data end");
        assert!(data_end <= payload.len(), "complete chunk section buffer");
        let section_index = ((pos.1 - crate::worldgen::MIN_Y) / 16) as usize;
        let mut blocks = None;
        for index in 0..=section_index {
            let (_, _, palette, _) = crate::chunk_packet::read_section(&payload[..data_end], &mut offset);
            if index == section_index { blocks = Some(palette); }
        }
        let palette = blocks.expect("requested chunk section");
        let local_y = ((pos.1 - crate::worldgen::MIN_Y) & 15) as usize;
        let index = ((local_y << 4) | ((pos.2 & 15) as usize)) << 4 | ((pos.0 & 15) as usize);
        palette.entry_ids[palette.values[index] as usize]
    }

    #[test]
    fn chunk_payload_discards_stale_and_unknown_state_overlays() {
        let mut world = crate::block_interaction::BlockWorld::new(42);
        let fire = crate::worldgen::block_id("fire").expect("fire block");
        let stale_pos = (8, 80, 8);
        let unknown_pos = (9, 80, 8);
        let valid_pos = (10, 80, 8);
        world.get_or_generate(0, 0);

        let fire_state = crate::state_props::state_id(fire, &[
            ("age", "0"), ("north", "false"), ("east", "false"),
            ("south", "false"), ("west", "false"), ("up", "false"),
        ]).expect("valid fire state");
        assert!(world.set_block_raw(stale_pos, fire));
        world.states.insert(stale_pos, fire_state);
        // The current raw setter removes stale overlays when the block type
        // changes. First assert that production cleanup, then inject the old
        // sidecar shape explicitly to exercise the wire fallback for legacy
        // data created before that cleanup existed.
        assert!(world.set_block_raw(stale_pos, crate::worldgen::AIR));
        assert!(!world.states.contains_key(&stale_pos),
            "changing fire to AIR clears the fire-specific overlay");
        world.states.insert(stale_pos, fire_state);
        world.states.insert(unknown_pos, u32::MAX);

        let stairs = crate::worldgen::block_id("oak_stairs").expect("stairs");
        assert!(world.set_block_with_props(valid_pos, stairs, &[
            ("facing", "east"), ("half", "top"), ("shape", "straight"), ("waterlogged", "false"),
        ]));
        let valid_state = world.state_at(valid_pos);
        assert_eq!(world.states.get(&stale_pos), Some(&fire_state), "fixture retains the stale fire overlay");
        assert_eq!(world.states.get(&unknown_pos), Some(&u32::MAX), "fixture retains the unknown overlay");

        let payload = super::chunk_payload(&mut world, 0, 0).expect("production chunk payload");
        assert_eq!(chunk_payload_state(&payload, stale_pos), crate::block_states::state_of(crate::worldgen::AIR),
            "stale fire state must fall back to the current Native AIR state");
        assert_eq!(chunk_payload_state(&payload, unknown_pos), crate::block_states::state_of(crate::worldgen::AIR),
            "unknown sidecar state must fall back to the chunk palette");
        assert_eq!(chunk_payload_state(&payload, valid_pos), valid_state,
            "a valid state override for the current block remains on the wire");
    }

    /// R03.1: `/defaultgamemode` must set the world default AND apply to online
    /// players; `/gamemode` must accept a name as well as a numeric id.
    ///
    /// `defaultgamemode` was registered in `commands_data.rs` but had no handler, so
    /// the command silently fell through to the vitals dump.  Both commands now go
    /// through `run_command`, i.e. the real RCON/console path.
    #[test]
    fn e291_defaultgamemode_sets_the_world_default_and_applies_to_players() {
        let state = isolated_state();
        let key = 1u64;
        {
            let mut w = state.world.lock().unwrap();
            w.join_inventory(key); // create the inventory so the command has a target
            assert_eq!(
                w.default_game_mode,
                crate::vitals::GameMode::Survival,
                "sanity: the test world starts on the survival default"
            );
        }

        // `/defaultgamemode creative` sets the default and the online player.
        let reply = run_command(&state, "defaultgamemode creative");
        assert!(reply.contains("defaultgamemode creative"), "reply was {reply:?}");
        {
            let w = state.world.lock().unwrap();
            assert_eq!(
                w.default_game_mode,
                crate::vitals::GameMode::Creative,
                "the world default must change"
            );
            assert_eq!(
                w.player_vitals(key).map(|v| v.game_mode),
                Some(crate::vitals::GameMode::Creative),
                "online players are moved to the new default"
            );
        }

        // A player who joins afterwards inherits it.
        {
            let mut w = state.world.lock().unwrap();
            let fresh = 2u64;
            w.join_inventory(fresh);
            assert_eq!(
                w.player_vitals(fresh).map(|v| v.game_mode),
                Some(crate::vitals::GameMode::Creative),
                "a newly joining player must inherit the world default"
            );
            assert!(w.player_has_infinite_materials(fresh));
        }

        // `/defaultgamemode` also accepts the numeric form.
        let reply = run_command(&state, "defaultgamemode 0");
        assert!(reply.contains("defaultgamemode survival"), "reply was {reply:?}");
        assert_eq!(
            state.world.lock().unwrap().default_game_mode,
            crate::vitals::GameMode::Survival
        );

        // Junk is refused with usage text and changes nothing.
        let reply = run_command(&state, "defaultgamemode notamode");
        assert!(reply.starts_with("Usage: defaultgamemode"), "reply was {reply:?}");
        assert_eq!(
            state.world.lock().unwrap().default_game_mode,
            crate::vitals::GameMode::Survival,
            "a refused command must not change the default"
        );
    }

    /// The command grammar uses named modes and an explicit target for console.
    #[test]
    fn e291_gamemode_accepts_names_and_rejects_junk() {
        let state = isolated_state();
        let key = 1u64;
        {
            let mut world = state.world.lock().unwrap();
            world.join_inventory(key);
            world.join_vitals(key);
            world.register_player_name(key, "Target");
        }

        for (arg, expected) in [
            ("creative", crate::vitals::GameMode::Creative),
            ("adventure", crate::vitals::GameMode::Adventure),
            ("spectator", crate::vitals::GameMode::Spectator),
            ("survival", crate::vitals::GameMode::Survival),
        ] {
            let reply = run_command(&state, &format!("gamemode {arg} Target"));
            assert!(
                reply.contains(expected.name()),
                "gamemode {arg}: reply was {reply:?}"
            );
            assert_eq!(
                state
                    .world
                    .lock()
                    .unwrap()
                    .player_vitals(key)
                    .map(|v| v.game_mode),
                Some(expected),
                "gamemode {arg} must apply"
            );
        }

        // Junk is refused and the player's mode is unchanged.
        state
            .world
            .lock()
            .unwrap()
            .set_player_game_mode(key, crate::vitals::GameMode::Adventure);
        let reply = run_command(&state, "gamemode nonsense");
        assert!(reply.starts_with("Usage: gamemode"), "reply was {reply:?}");
        assert_eq!(
            state
                .world
                .lock()
                .unwrap()
                .player_vitals(key)
                .map(|v| v.game_mode),
            Some(crate::vitals::GameMode::Adventure),
            "a refused gamemode must not change the player"
        );
    }

    async fn socket_pair() -> (TcpStream, GameConnection) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let (server, _) = listener.accept().await.unwrap();
        (client, GameConnection::new(server, 0))
    }

    #[tokio::test]
    async fn non_overworld_player_stream_fails_before_sending_or_mutating_view() {
        let (client, mut conn)=socket_pair().await;
        let state=isolated_state();
        let mut sent=std::collections::BTreeSet::from([(0,0)]);
        let mut center=Some((0,0)); let mut job=None;
        let result=sync_chunk_view(&mut conn,&state,1,crate::storage::DimensionKey::TheEnd,
            &mut sent,&mut center,&mut job).await;
        assert!(result.is_err());
        assert_eq!(sent,std::collections::BTreeSet::from([(0,0)])); assert_eq!(center,Some((0,0))); assert!(job.is_none());
        assert!(send_chunk_batch(&mut conn,&state,1,crate::storage::DimensionKey::TheNether,(0,0)).await.is_err());
        let mut byte=[0u8;1];
        assert_eq!(client.try_read(&mut byte).unwrap_err().kind(),std::io::ErrorKind::WouldBlock);
    }

    #[tokio::test]
    async fn dimension_owned_workers_generate_and_publish_without_cross_world_overwrite() {
        use crate::storage::DimensionKey;
        let root=std::env::temp_dir().join(format!("re_minecraft_dimension_jobs_{}_{}",std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut worlds=crate::world_set::WorldSet::from_legacy_overworld(crate::block_interaction::BlockWorld::with_storage(42,&root));
        let nether=worlds.request_dimension_chunk(DimensionKey::TheNether,0,0).unwrap().unwrap();
        let end=worlds.request_dimension_chunk(DimensionKey::TheEnd,0,0).unwrap().unwrap();
        assert!(spawn_dimension_chunk_generation(DimensionKey::TheEnd,vec![nether.clone(),end.clone()]).is_err());
        let nether_worker=spawn_dimension_chunk_generation(DimensionKey::TheNether,vec![nether]).unwrap();
        let end_worker=spawn_dimension_chunk_generation(DimensionKey::TheEnd,vec![end]).unwrap();
        assert_eq!(nether_worker.dimension,DimensionKey::TheNether);
        assert_eq!(end_worker.dimension,DimensionKey::TheEnd);
        let (nether_result,end_result)=tokio::join!(nether_worker,end_worker);
        let (_,_,nether)=nether_result.unwrap().pop().unwrap();
        let (_,_,end)=end_result.unwrap().pop().unwrap();
        assert!(worlds.publish_dimension_chunk(DimensionKey::TheEnd,1,0,end.clone()).is_err());
        let mut invalid=end.clone(); invalid.sections.pop();
        assert!(worlds.publish_dimension_chunk(DimensionKey::TheEnd,0,0,invalid).is_err());
        assert!(worlds.publish_dimension_chunk(DimensionKey::TheNether,0,0,nether).unwrap());
        assert!(worlds.publish_dimension_chunk(DimensionKey::TheEnd,0,0,end.clone()).unwrap());
        let marker=crate::worldgen::block_id("diamond_block").unwrap();
        worlds.set_end_block((1,100,1),marker).unwrap();
        assert!(!worlds.publish_dimension_chunk(DimensionKey::TheEnd,0,0,end).unwrap());
        assert_eq!(worlds.end_block((1,100,1)),Some(marker));
        assert_ne!(worlds.nether_block((1,100,1)),Some(marker));
        assert!(worlds.request_dimension_chunk(DimensionKey::TheNether,0,0).unwrap().is_none());
        assert!(worlds.request_dimension_chunk(DimensionKey::TheEnd,0,0).unwrap().is_none());
        drop(worlds);
        let temp=std::fs::canonicalize(std::env::temp_dir()).unwrap(); let path=std::fs::canonicalize(&root).unwrap();
        assert_ne!(path,temp); assert!(path.starts_with(temp)); std::fs::remove_dir_all(path).unwrap();
    }

    #[tokio::test]
    async fn dimension_change_cancels_stale_view_generation_before_guard() {
        let (_client, mut conn)=socket_pair().await; let state=isolated_state();
        let mut generation=Some(ChunkGenerationTask::new([(0,0)],tokio::spawn(async {
            std::future::pending::<Vec<(i32,i32,crate::worldgen::WorldChunk)>>().await
        })));
        let mut sent=std::collections::BTreeSet::new(); let mut center=None;
        assert!(sync_chunk_view(&mut conn,&state,1,crate::storage::DimensionKey::TheEnd,
            &mut sent,&mut center,&mut generation).await.is_err());
        assert!(generation.is_none()); assert!(sent.is_empty()); assert!(center.is_none());
    }

    #[tokio::test]
    async fn non_overworld_view_streams_its_own_generated_chunk_and_light() {
        use crate::storage::DimensionKey;
        for dimension in [DimensionKey::TheNether, DimensionKey::TheEnd] {
            let (client,mut conn)=socket_pair().await;
            let state=isolated_state();
            let root=std::env::temp_dir().join(format!("re_minecraft_dimension_stream_{}_{}_{dimension:?}",std::process::id(),
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
            let mut world=crate::block_interaction::BlockWorld::with_storage(42,&root);
            world.players.insert(1,(8.5,64.0,8.5)); world.test_set_player_dimension(1,dimension);
            let desired=crate::chunk_streaming::view_for((0,0),crate::chunk_streaming::VIEW_RADIUS);
            let mut sent=desired.clone(); sent.remove(&(0,0)); world.set_player_tracked_chunks(1,&sent);
            state.world.lock().unwrap().replace_legacy_overworld(world).unwrap();
            let mut center=Some((0,0)); let mut generation=None;
            sync_chunk_view(&mut conn,&state,1,dimension,&mut sent,&mut center,&mut generation).await.unwrap();
            assert_eq!(generation.as_ref().unwrap().dimension,dimension);
            tokio::time::timeout(std::time::Duration::from_secs(30),async {
                while !generation.as_ref().unwrap().is_finished() { tokio::task::yield_now().await; }
            }).await.expect("dimension worker finished");
            let reader=tokio::spawn(async move {
                let mut peer=GameConnection::new(client,0); let mut packets=Vec::new();
                for _ in 0..4 { packets.push(peer.read_packet_plain().await.unwrap().unwrap()); }
                packets
            });
            sync_chunk_view(&mut conn,&state,1,dimension,&mut sent,&mut center,&mut generation).await.unwrap();
            let packets=reader.await.unwrap();
            assert_eq!(packets[0].0,crate::worldgen::ID_CHUNK_BATCH_START);
            assert_eq!(packets[1].0,crate::worldgen::ID_LEVEL_CHUNK_WITH_LIGHT);
            assert_eq!(packets[2].0,crate::worldgen::ID_CHUNK_BATCH_FINISHED);
            assert_eq!(packets[3].0,crate::game_packets_data::CB_CHUNKS_BIOMES);
            let payload=&packets[1].1; let mut off=8;
            let _=crate::chunk_packet::read_heightmaps(payload,&mut off);
            off+=p::read_varint(payload,&mut off) as usize;
            assert_eq!(p::read_varint(payload,&mut off),0);
            let light=crate::chunk_packet::read_light_data(payload,&mut off);
            assert_eq!(!light.sky_updates.is_empty(),dimension==DimensionKey::TheEnd);
            assert_eq!(off,payload.len()); assert_eq!(sent,desired);
            assert!(state.world.lock().unwrap().chunk_tracking_players.get(&(dimension,0,0)).unwrap().contains(&1));
            drop(conn); drop(state);
            let temp=std::fs::canonicalize(std::env::temp_dir()).unwrap(); let path=std::fs::canonicalize(&root).unwrap();
            assert_ne!(path,temp); assert!(path.starts_with(temp)); std::fs::remove_dir_all(path).unwrap();
        }
    }

    #[tokio::test]
    async fn initial_chunk_generation_wait_is_cancelled_on_shutdown_without_world_lock() {
        let (_client,mut conn)=socket_pair().await; let state=isolated_state();
        let permit=VIEW_GENERATION_WORKERS.acquire_many(4).await.unwrap();
        let (shutdown_tx,shutdown_rx)=tokio::sync::watch::channel(false); conn.shutdown_rx=Some(shutdown_rx);
        let shared=state.clone();
        let handle=tokio::spawn(async move {
            send_chunk_batch(&mut conn,&shared,1,crate::storage::DimensionKey::Overworld,(0,0)).await
        });
        for _ in 0..20 { tokio::task::yield_now().await; }
        assert!(!handle.is_finished(),"generation cannot run while all CPU permits are held");
        assert!(state.world.try_lock().is_ok(),"waiting for a worker must not retain the world mutex");
        shutdown_tx.send_replace(true);
        let result=tokio::time::timeout(std::time::Duration::from_secs(2),handle).await.unwrap().unwrap();
        assert_eq!(result.unwrap_err().kind(),std::io::ErrorKind::Interrupted);
        drop(permit);
    }

    #[tokio::test]
    async fn initial_overworld_batch_uses_restored_player_chunk() {
        let (client,mut conn)=socket_pair().await; let state=isolated_state();
        let center=(-3,3);
        {
            let mut world=state.world.lock().unwrap();
            let settings=crate::world_gen_saved_data::WorldGenSavedData::fresh_with_preset(42,
                crate::world_gen_saved_data::WorldPreset::Flat).unwrap();
            world.worldgen_plan=crate::worldgen_plan::WorldgenPlan::from_saved_data(&settings).unwrap();
            world.players.insert(1,(-40.5,70.0,55.5));
            world.set_player_tracked_chunks(1,&std::collections::BTreeSet::new());
        }
        let reader=tokio::spawn(async move {
            let mut peer=GameConnection::new(client,0); let mut packets=Vec::new();
            for _ in 0..31 { packets.push(peer.read_packet_plain().await.unwrap().unwrap()); } packets
        });
        send_chunk_batch(&mut conn,&state,1,crate::storage::DimensionKey::Overworld,center).await.unwrap();
        let packets=tokio::time::timeout(std::time::Duration::from_secs(30),reader).await.unwrap().unwrap();
        assert_eq!(packets[0],(crate::chunk_streaming::ID_SET_CHUNK_CACHE_CENTER,
            crate::chunk_streaming::encode_set_chunk_cache_center(center)));
        let chunks:Vec<_>=packets.iter().filter(|(id,_)| *id==crate::worldgen::ID_LEVEL_CHUNK_WITH_LIGHT).collect();
        assert_eq!(chunks.len(),25);
        assert_eq!((i32::from_be_bytes(chunks[0].1[0..4].try_into().unwrap()),
            i32::from_be_bytes(chunks[0].1[4..8].try_into().unwrap())),center);
        let world=state.world.lock().unwrap();
        assert!(world.player_tracked_chunks[&1].is_empty(),"view publication follows successful sends");
        assert!(!world.chunks.contains_key(&(0,0)),"unrelated origin chunks are not substituted");
    }

    #[tokio::test]
    async fn initial_end_batch_uses_nonzero_player_center_and_dimension() {
        use crate::storage::DimensionKey;
        let (client,mut conn)=socket_pair().await; let state=isolated_state();
        let root=std::env::temp_dir().join(format!("re_minecraft_initial_end_{}_{}",std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut world=crate::block_interaction::BlockWorld::with_storage(42,&root);
        let position=(-40.5,70.0,55.5); let center=crate::chunk_streaming::chunk_center_of(position);
        assert_eq!(center,(-3,3));
        world.players.insert(1,position); world.test_set_player_dimension(1,DimensionKey::TheEnd);
        world.set_player_tracked_chunks(1,&std::collections::BTreeSet::new());
        state.world.lock().unwrap().replace_legacy_overworld(world).unwrap();
        let reader=tokio::spawn(async move {
            let mut peer=GameConnection::new(client,0); let mut packets=Vec::new();
            for _ in 0..31 { packets.push(peer.read_packet_plain().await.unwrap().unwrap()); } packets
        });
        send_chunk_batch(&mut conn,&state,1,DimensionKey::TheEnd,center).await.unwrap();
        let packets=tokio::time::timeout(std::time::Duration::from_secs(30),reader).await.unwrap().unwrap();
        assert_eq!(packets[0],(crate::chunk_streaming::ID_SET_CHUNK_CACHE_CENTER,
            crate::chunk_streaming::encode_set_chunk_cache_center(center)));
        assert_eq!(packets[1].0,crate::worldgen::ID_CHUNK_BATCH_START);
        assert_eq!(packets[2].0,crate::worldgen::ID_LEVEL_CHUNK_WITH_LIGHT);
        let first=&packets[2].1;
        assert_eq!(i32::from_be_bytes(first[0..4].try_into().unwrap()),center.0);
        assert_eq!(i32::from_be_bytes(first[4..8].try_into().unwrap()),center.1);
        let positions:std::collections::BTreeSet<_>=packets.iter().filter(|(id,_)| *id==crate::worldgen::ID_LEVEL_CHUNK_WITH_LIGHT)
            .map(|(_,body)|(i32::from_be_bytes(body[0..4].try_into().unwrap()),i32::from_be_bytes(body[4..8].try_into().unwrap()))).collect();
        assert_eq!(positions,crate::chunk_streaming::view_for(center,crate::chunk_streaming::VIEW_RADIUS));
        let world=state.world.lock().unwrap();
        assert!(world.player_tracked_chunks[&1].is_empty(),"caller publishes tracking after successful batch");
        assert!(world.chunks.is_empty(),"End initial view cannot write Overworld chunks");
        drop(world); drop(conn); drop(state);
        let temp=std::fs::canonicalize(std::env::temp_dir()).unwrap(); let path=std::fs::canonicalize(&root).unwrap();
        assert_ne!(path,temp); assert!(path.starts_with(temp)); std::fs::remove_dir_all(path).unwrap();
    }

    #[tokio::test]
    async fn end_view_streams_full_cold_batch_to_loopback_client() {
        use crate::storage::DimensionKey;
        let (client,mut conn)=socket_pair().await; let state=isolated_state();
        let root=std::env::temp_dir().join(format!("re_minecraft_full_end_view_{}_{}",std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut world=crate::block_interaction::BlockWorld::with_storage(42,&root);
        world.players.insert(1,(8.5,64.0,8.5)); world.test_set_player_dimension(1,DimensionKey::TheEnd);
        state.world.lock().unwrap().replace_legacy_overworld(world).unwrap();
        let mut sent=std::collections::BTreeSet::new(); let mut center=None; let mut generation=None;
        let reader=tokio::spawn(async move {
            let mut peer=GameConnection::new(client,0); let mut ids=Vec::new();
            for _ in 0..29 { ids.push(peer.read_packet_plain().await.unwrap().unwrap().0); } ids
        });
        sync_chunk_view(&mut conn,&state,1,DimensionKey::TheEnd,&mut sent,&mut center,&mut generation).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(120),async {
            while !generation.as_ref().unwrap().is_finished() { tokio::task::yield_now().await; }
        }).await.expect("full End view generation completed");
        sync_chunk_view(&mut conn,&state,1,DimensionKey::TheEnd,&mut sent,&mut center,&mut generation).await.unwrap();
        let ids=tokio::time::timeout(std::time::Duration::from_secs(30),reader).await.unwrap().unwrap();
        assert_eq!(ids.iter().filter(|&&id| id==crate::worldgen::ID_LEVEL_CHUNK_WITH_LIGHT).count(),25);
        assert_eq!(ids.iter().filter(|&&id| id==crate::game_packets_data::CB_CHUNKS_BIOMES).count(),1);
        assert_eq!(sent.len(),25); assert!(generation.is_none());
        let world=state.world.lock().unwrap();
        assert_eq!(world.player_tracked_chunks[&1].len(),25);
        assert!(world.chunks.is_empty(),"End generation must not publish into Overworld");
        drop(world); drop(conn); drop(state);
        let temp=std::fs::canonicalize(std::env::temp_dir()).unwrap(); let path=std::fs::canonicalize(&root).unwrap();
        assert_ne!(path,temp); assert!(path.starts_with(temp)); std::fs::remove_dir_all(path).unwrap();
    }

    #[tokio::test]
    async fn dimension_switch_forgets_old_chunks_before_new_generation() {
        use crate::storage::DimensionKey;
        let (client,mut conn)=socket_pair().await; let state=isolated_state();
        let root=std::env::temp_dir().join(format!("re_minecraft_dimension_switch_{}_{}",std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut world=crate::block_interaction::BlockWorld::with_storage(42,&root);
        world.players.insert(1,(8.5,64.0,8.5));
        let mut sent=std::collections::BTreeSet::from([(0,0)]); world.set_player_tracked_chunks(1,&sent);
        world.test_set_player_dimension(1,DimensionKey::TheEnd);
        state.world.lock().unwrap().replace_legacy_overworld(world).unwrap();
        let mut center=Some((0,0)); let mut generation=None;
        sync_chunk_view(&mut conn,&state,1,DimensionKey::TheEnd,&mut sent,&mut center,&mut generation).await.unwrap();
        let mut peer=GameConnection::new(client,0);
        assert_eq!(peer.read_packet_plain().await.unwrap().unwrap().0,crate::chunk_streaming::ID_FORGET_LEVEL_CHUNK);
        assert_eq!(peer.read_packet_plain().await.unwrap().unwrap().0,crate::chunk_streaming::ID_SET_CHUNK_CACHE_CENTER);
        assert!(sent.is_empty()); assert_eq!(generation.as_ref().unwrap().dimension,DimensionKey::TheEnd);
        let world=state.world.lock().unwrap();
        assert!(!world.chunk_tracking_players.contains_key(&(DimensionKey::Overworld,0,0)));
        assert!(!world.chunk_tracking_players.contains_key(&(DimensionKey::TheEnd,0,0)));
        drop(world); drop(generation); drop(conn); drop(state);
        let temp=std::fs::canonicalize(std::env::temp_dir()).unwrap(); let path=std::fs::canonicalize(&root).unwrap();
        assert_ne!(path,temp); assert!(path.starts_with(temp)); std::fs::remove_dir_all(path).unwrap();
    }

    #[tokio::test]
    async fn native_cold_view_generation_consumes_the_validated_worldgen_plan() {
        let (client, mut conn) = socket_pair().await;
        let state = isolated_state();
        let desired = crate::chunk_streaming::view_for((0, 0), crate::chunk_streaming::VIEW_RADIUS);
        let mut sent = desired.clone();
        sent.remove(&(0, 0));
        let mut center = Some((0, 0));
        {
            let mut world = state.world.lock().unwrap();
            world.players.insert(1, (8.5, 64.0, 8.5));
        }

        let mut generation = None;
        sync_chunk_view(&mut conn, &state, 1, crate::storage::DimensionKey::Overworld, &mut sent, &mut center, &mut generation)
            .await.unwrap();
        let job = generation.as_mut().unwrap();
        assert_eq!(job.cold, std::collections::BTreeSet::from([(0, 0)]));
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            while !generation.as_ref().unwrap().is_finished() {
                tokio::task::yield_now().await;
            }
        }).await.expect("native cold generation did not finish");

        let read = tokio::spawn(async move {
            let mut observer = GameConnection::new(client, 0);
            let mut ids = Vec::new();
            for _ in 0..4 {
                ids.push(observer.read_packet_plain().await.unwrap().unwrap().0);
            }
            ids
        });
        sync_chunk_view(&mut conn, &state, 1, crate::storage::DimensionKey::Overworld, &mut sent, &mut center, &mut generation)
            .await.unwrap();
        assert!(generation.is_none());
        assert_eq!(sent, desired);
        assert_eq!(tokio::time::timeout(std::time::Duration::from_secs(5), read).await.unwrap().unwrap(), vec![
            crate::worldgen::ID_CHUNK_BATCH_START, crate::worldgen::ID_LEVEL_CHUNK_WITH_LIGHT,
            crate::worldgen::ID_CHUNK_BATCH_FINISHED, crate::game_packets_data::CB_CHUNKS_BIOMES]);

        let world = state.world.lock().unwrap();
        let plan = world.worldgen_plan.clone();
        let expected = plan.generate_chunk(0, 0, world.seed);
        let mut settled = crate::block_interaction::BlockWorld::new(world.seed);
        settled.component_context = world.component_context.clone();
        settled.worldgen_plan = plan;
        settled.insert_generated_chunk_if_missing(0, 0, expected);
        settled.settle_light_before_chunk_send();
        let expected = settled.chunks.get(&(0, 0)).unwrap();
        let actual = world.chunks.get(&(0, 0)).unwrap();
        assert_eq!(actual.seed, expected.seed);
        assert_eq!(actual.heightmaps, expected.heightmaps);
        for (actual_section, expected_section) in actual.sections.iter().zip(&expected.sections) {
            assert_eq!(actual_section.blocks, expected_section.blocks);
            assert_eq!(actual_section.biomes, expected_section.biomes);
            assert_eq!(actual_section.sky_light, expected_section.sky_light);
            assert_eq!(actual_section.block_light, expected_section.block_light);
        }
    }

    #[tokio::test]
    async fn corrupt_region_view_sync_returns_error_without_generating_replacement() {
        let (client, mut conn) = socket_pair().await;
        let state = isolated_state();
        let dir = std::env::temp_dir().join(format!(
            "re_minecraft_corrupt_region_sync_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        std::fs::create_dir_all(dir.join("region")).unwrap();
        std::fs::write(dir.join("region/r.0.0.mca"), [0u8]).unwrap();
        let context = state.registry_snapshot.as_ref().unwrap().context.clone();
        let mut world = crate::block_interaction::BlockWorld::try_with_storage_context(42, &dir, context).unwrap();
        world.players.insert(1, (8.5, 64.0, 8.5));
        state.world.lock().unwrap().replace_legacy_overworld(world).unwrap();

        let mut sent = crate::chunk_streaming::view_for((0, 0), crate::chunk_streaming::VIEW_RADIUS);
        sent.remove(&(0, 0));
        let mut center = Some((0, 0));
        let mut generation = None;
        let error = sync_chunk_view(&mut conn, &state, 1, crate::storage::DimensionKey::Overworld, &mut sent, &mut center, &mut generation)
            .await
            .expect_err("invalid region data must reach the network handler");
        assert!(error.to_string().contains("region"), "unexpected error: {error}");
        assert!(generation.is_none(), "corrupt data must fail before queuing cold generation");
        assert!(!sent.contains(&(0, 0)), "failed chunk must not be published as tracked");
        {
            let world = state.world.lock().unwrap();
            assert!(!world.chunks.contains_key(&(0, 0)), "corrupt region was replaced by generated terrain");
            assert!(world.component_storage_error.is_some(), "storage error latch must be preserved");
        }
        assert!(run_command(&state, "getblock 0 64 0").starts_with("Chunk storage error:"),
            "a storage failure from a chunk-reading command must reach its caller");
        assert!(run_command(&state, "setblock 0 64 0 stone").starts_with("Chunk storage error:"),
            "a storage failure must stop a mutating chunk command before mutation");
        assert!(!state.world.lock().unwrap().chunks.contains_key(&(0, 0)),
            "command retries must not generate a replacement chunk");
        assert_eq!(client.try_read(&mut [0; 1]).unwrap_err().kind(), std::io::ErrorKind::WouldBlock,
            "no chunk batch bytes are sent for a failed storage read");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn r07_pending_generation_keeps_real_socket_input_responsive() {
        let (mut client, mut conn) = socket_pair().await;
        let state = isolated_state();
        let (release, held) = tokio::sync::oneshot::channel::<()>();
        let mut job: Option<ChunkGenerationTask> = Some(ChunkGenerationTask::new([(0,0), (3,0)], tokio::spawn(async move {
            let _ = held.await;
            Vec::new()
        })));
        let mut sent = crate::chunk_streaming::view_for((0, 0), crate::chunk_streaming::VIEW_RADIUS);
        sent.remove(&(0,0));
        let mut center = Some((0, 0));
        tokio::time::timeout(std::time::Duration::from_millis(50),
            sync_chunk_view(&mut conn, &state, 1, crate::storage::DimensionKey::Overworld, &mut sent, &mut center, &mut job))
            .await.expect("view synchronization waited for the held generation job").unwrap();
        assert!(job.as_ref().is_some_and(|job| !job.is_finished()));
        let mut frame = Vec::new();
        crate::protocol::write_varint(&mut frame, 2);
        crate::protocol::write_varint(&mut frame, crate::game_packets_data::SB_PLAYER_INPUT);
        frame.push(0x20);
        client.write_all(&frame).await.unwrap();
        let packet = tokio::time::timeout(std::time::Duration::from_millis(50), conn.read_packet_plain())
            .await.expect("input stalled behind generation").unwrap().unwrap();
        assert_eq!(packet, (crate::game_packets_data::SB_PLAYER_INPUT, vec![0x20]));
        release.send(()).unwrap();
        job.take().unwrap().await.unwrap();
    }

    #[tokio::test]
    async fn sb43_player_input_retains_shift_press_release_and_minecart_dismount() {
        let (mut client, mut conn) = socket_pair().await;
        let key = 7;
        let mut world = crate::block_interaction::BlockWorld::new(42);
        world.set_player_pos(key, (1.0, 64.0, 1.0));

        // `Input$1` in pinned 26.3 writes one byte: shift=0x20, sprint=0x40.
        // Go through the production frame reader before the same handler used
        // by the live SB_PLAYER_INPUT branch.
        for (flags, expected_shift) in [(0x20, true), (0x40, false)] {
            let mut frame = Vec::new();
            crate::protocol::write_varint(&mut frame, 2);
            crate::protocol::write_varint(&mut frame, SB_PLAYER_INPUT);
            frame.push(flags);
            client.write_all(&frame).await.unwrap();
            let (packet_id, payload) = tokio::time::timeout(
                std::time::Duration::from_millis(100), conn.read_packet_plain(),
            ).await.unwrap().unwrap().unwrap();
            assert_eq!(packet_id, SB_PLAYER_INPUT);
            handle_player_input_payload(&mut world, key, &payload, true).unwrap();
            assert_eq!(world.player_shift_key_down(key), expected_shift);
            assert_eq!(world.cart_ridden_by(key), None, "unmounted input only updates the key state");
        }

        let cart_id = 900;
        world.register_broadcast_listener(key);
        world.minecarts.insert(cart_id, crate::minecart::Cart {
            id: cart_id,
            x: 1.0, y: 64.0, z: 1.0,
            vx: 0.0, vz: 0.0, y_rot: 0.0, x_rot: 0.0, age: 0,
            rider: Some(key), vy: 0.0, on_ground: true,
        });
        for (flags, expected_shift, expected_rider) in [
            (0x00, false, Some(key)),
            (0x20, true, None),
        ] {
            let mut frame = Vec::new();
            crate::protocol::write_varint(&mut frame, 2);
            crate::protocol::write_varint(&mut frame, SB_PLAYER_INPUT);
            frame.push(flags);
            client.write_all(&frame).await.unwrap();
            let (packet_id, payload) = conn.read_packet_plain().await.unwrap().unwrap();
            assert_eq!(packet_id, SB_PLAYER_INPUT);
            handle_player_input_payload(&mut world, key, &payload, true).unwrap();
            assert_eq!(world.player_shift_key_down(key), expected_shift);
            assert_eq!(world.minecart_rider(cart_id), expected_rider);
        }
        assert_eq!(world.players[&key], (1.0, 64.0, 1.0));
        assert!(world.take_broadcast(key).iter().any(|(packet_id, _)| {
            *packet_id == crate::game_packets_data::CB_SET_PASSENGERS
        }), "shift press must preserve the passenger update when dismounting");

        let before = world.player_shift_key_down(key);
        assert!(handle_player_input_payload(&mut world, key, &[], true).is_err());
        assert!(handle_player_input_payload(&mut world, key, &[0x20, 0], true).is_err());
        assert_eq!(world.player_shift_key_down(key), before, "malformed input cannot mutate retained state");
    }

    #[tokio::test]
    async fn sb43_shift_state_ignores_press_and_release_until_client_loaded() {
        let (mut client, mut conn) = socket_pair().await;
        let key = 8;
        let mut world = crate::block_interaction::BlockWorld::new(42);
        world.set_player_shift_key_down(key, true);
        let cart_id = 901;
        world.set_player_pos(key, (1.0, 64.0, 1.0));
        world.minecarts.insert(cart_id, crate::minecart::Cart {
            id: cart_id,
            x: 1.0, y: 64.0, z: 1.0,
            vx: 0.0, vz: 0.0, y_rot: 0.0, x_rot: 0.0, age: 0,
            rider: Some(key), vy: 0.0, on_ground: true,
        });

        for flags in [0x00, 0x20] {
            let mut frame = Vec::new();
            crate::protocol::write_varint(&mut frame, 2);
            crate::protocol::write_varint(&mut frame, SB_PLAYER_INPUT);
            frame.push(flags);
            client.write_all(&frame).await.unwrap();
            let (packet_id, payload) = conn.read_packet_plain().await.unwrap().unwrap();
            assert_eq!(packet_id, SB_PLAYER_INPUT);
            handle_player_input_payload(&mut world, key, &payload, false).unwrap();
            assert!(world.player_shift_key_down(key), "unloaded input does not change retained shift state");
            assert_eq!(world.minecart_rider(cart_id), if flags == 0x00 { Some(key) } else { None },
                "loaded gating does not alter the prior shift-to-dismount behavior");
        }

        for (flags, expected) in [(0x00, false), (0x20, true)] {
            let mut frame = Vec::new();
            crate::protocol::write_varint(&mut frame, 2);
            crate::protocol::write_varint(&mut frame, SB_PLAYER_INPUT);
            frame.push(flags);
            client.write_all(&frame).await.unwrap();
            let (packet_id, payload) = conn.read_packet_plain().await.unwrap().unwrap();
            assert_eq!(packet_id, SB_PLAYER_INPUT);
            handle_player_input_payload(&mut world, key, &payload, true).unwrap();
            assert_eq!(world.player_shift_key_down(key), expected,
                "input updates after the client-loaded gate opens");
        }
    }

    #[tokio::test]
    async fn r08_pending_view_prunes_leaving_chunks_before_generation_finishes() {
        let (client, mut conn) = socket_pair().await;
        let state = isolated_state();
        let mut sent = crate::chunk_streaming::view_for((0, 0), crate::chunk_streaming::VIEW_RADIUS);
        let desired = crate::chunk_streaming::view_for((3, 0), crate::chunk_streaming::VIEW_RADIUS);
        let retained = sent.intersection(&desired).copied().collect::<std::collections::BTreeSet<_>>();
        {
            let mut world = state.world.lock().unwrap();
            world.set_player_tracked_chunks(1, &sent);
            world.players.insert(1, (60.5, 64.0, 8.5));
            assert!(world.entity_visible_to(1, (12.0, 62.0, 8.0), 128.0));
        }
        let (release, held) = tokio::sync::oneshot::channel::<()>();
        let mut job: Option<ChunkGenerationTask> = Some(ChunkGenerationTask::new([(0,0), (3,0)], tokio::spawn(async move {
            let _ = held.await;
            Vec::new()
        })));
        let mut center = Some((0, 0));
        tokio::time::timeout(std::time::Duration::from_millis(50),
            sync_chunk_view(&mut conn, &state, 1, crate::storage::DimensionKey::Overworld, &mut sent, &mut center, &mut job))
            .await.expect("leaving-view cleanup waited for generation").unwrap();
        {
            let world = state.world.lock().unwrap();
            assert!(!world.entity_visible_to(1, (12.0, 62.0, 8.0), 128.0),
                "old chunk0 remained visible during held cold generation");
            assert!(!world.entity_visible_to(1, (62.0, 62.0, 8.0), 128.0),
                "new chunk3 must remain untracked until its batch is sent");
            assert_eq!(world.player_tracked_chunks.get(&1), Some(&retained));
        }
        assert_eq!(sent, retained);
        assert_eq!(center, Some((3, 0)));
        assert!(job.as_ref().is_some_and(|job| !job.is_finished()));
        let mut observer = GameConnection::new(client, 0);
        let center_packet = observer.read_packet_plain().await.unwrap().unwrap();
        assert_eq!(center_packet, (crate::chunk_streaming::ID_SET_CHUNK_CACHE_CENTER,
            crate::chunk_streaming::encode_set_chunk_cache_center((3,0))));
        for _ in 0..15 {
            let packet = observer.read_packet_plain().await.unwrap().unwrap();
            assert_eq!(packet.0, crate::chunk_streaming::ID_FORGET_LEVEL_CHUNK);
        }
        release.send(()).unwrap();
        job.take().unwrap().await.unwrap();
    }

    #[tokio::test]
    async fn r08_failed_view_write_does_not_admit_unsent_chunks() {
        let (_client, mut conn) = socket_pair().await;
        let state = isolated_state();
        let mut sent = crate::chunk_streaming::view_for((0, 0), crate::chunk_streaming::VIEW_RADIUS);
        {
            let mut world = state.world.lock().unwrap();
            world.set_player_tracked_chunks(1, &sent);
            world.players.insert(1, (60.5, 64.0, 8.5));
        }
        conn.stream.shutdown().await.unwrap();
        let mut center = Some((0,0));
        let mut job = None;
        assert!(sync_chunk_view(&mut conn, &state, 1, crate::storage::DimensionKey::Overworld, &mut sent, &mut center, &mut job).await.is_err());
        let world = state.world.lock().unwrap();
        assert!(!world.entity_visible_to(1, (62.0,62.0,8.0),128.0));
        assert!(!world.entity_visible_to(1, (12.0,62.0,8.0),128.0));
        assert!(job.is_none());
    }

    #[tokio::test]
    async fn r07_completed_obsolete_generation_does_not_publish_an_old_view() {
        let (client, mut conn) = socket_pair().await;
        let state = isolated_state();
        let mut job: Option<ChunkGenerationTask> = Some(ChunkGenerationTask::new([], tokio::spawn(async { Vec::new() })));
        while !job.as_ref().unwrap().is_finished() { tokio::task::yield_now().await; }
        let mut sent = crate::chunk_streaming::view_for((0, 0), crate::chunk_streaming::VIEW_RADIUS);
        let expected = sent.clone();
        let mut center = Some((0, 0));
        sync_chunk_view(&mut conn, &state, 1, crate::storage::DimensionKey::Overworld, &mut sent, &mut center, &mut job).await.unwrap();
        assert!(job.is_none());
        assert_eq!(center, Some((0, 0)));
        assert_eq!(sent, expected);
        assert!(state.world.lock().unwrap().player_tracked_chunks.get(&1).is_none());
        assert_eq!(client.try_read(&mut [0; 1]).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }
    #[tokio::test]
    async fn r08_owned_generation_drop_cancels_pending_work() {
        struct Notice(tokio::sync::oneshot::Sender<()>);
        impl Drop for Notice {
            fn drop(&mut self) { let _ = std::mem::replace(&mut self.0, tokio::sync::oneshot::channel().0).send(()); }
        }
        let (started_tx, started) = tokio::sync::oneshot::channel();
        let (stopped_tx, stopped) = tokio::sync::oneshot::channel();
        let job = ChunkGenerationTask::new([(50,50)], tokio::spawn(async move {
            let _notice = Notice(stopped_tx);
            started_tx.send(()).unwrap();
            std::future::pending::<()>().await;
            Vec::new()
        }));
        started.await.unwrap();
        drop(job);
        tokio::time::timeout(std::time::Duration::from_millis(250), stopped).await
            .expect("dropping the view owner detached pending work").unwrap();
    }

    #[tokio::test]
    async fn r08_unrelated_pending_generation_does_not_block_warm_view() {
        let (client, mut conn) = socket_pair().await;
        let state = isolated_state();
        let mut sent = crate::chunk_streaming::view_for((0, 0), crate::chunk_streaming::VIEW_RADIUS);
        sent.remove(&(0,0));
        {
            let mut world = state.world.lock().unwrap();
            world.get_or_generate(0,0);
            world.set_player_tracked_chunks(1, &sent);
        }
        let mut job: Option<ChunkGenerationTask> = Some(ChunkGenerationTask::new([(50,50)], tokio::spawn(async {
            std::future::pending::<()>().await;
            Vec::new()
        })));
        let mut center = Some((0,0));
        let read = tokio::spawn(async move {
            let mut observer = GameConnection::new(client, 0);
            let mut ids = Vec::new();
            for _ in 0..4 { ids.push(observer.read_packet_plain().await.unwrap().unwrap().0); }
            ids
        });
        tokio::time::timeout(std::time::Duration::from_secs(2),
            sync_chunk_view(&mut conn, &state, 1, crate::storage::DimensionKey::Overworld, &mut sent, &mut center, &mut job)).await.unwrap().unwrap();
        assert!(sent.contains(&(0,0)), "cached entering chunk remained blocked by unrelated generation");
        assert!(job.is_none());
        assert!(state.world.lock().unwrap().entity_visible_to(1, (8.5,64.0,8.5),128.0));
        assert_eq!(tokio::time::timeout(std::time::Duration::from_secs(2), read).await.unwrap().unwrap(), vec![
            crate::worldgen::ID_CHUNK_BATCH_START, crate::worldgen::ID_LEVEL_CHUNK_WITH_LIGHT,
            crate::worldgen::ID_CHUNK_BATCH_FINISHED, crate::game_packets_data::CB_CHUNKS_BIOMES]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r08_cancelled_owner_keeps_blocking_permit_until_cpu_exit() {
        let semaphore = Arc::new(tokio::sync::Semaphore::new(1));
        let owned = semaphore.clone();
        let (started_tx, started) = tokio::sync::oneshot::channel();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let job = ChunkGenerationTask::new([(50,50)], tokio::spawn(async move {
            let permit = owned.acquire_owned().await.unwrap();
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                started_tx.send(()).unwrap();
                let _ = held.recv();
            }).await.unwrap();
            Vec::new()
        }));
        started.await.unwrap();
        drop(job);
        tokio::task::yield_now().await;
        assert!(semaphore.try_acquire().is_err(), "cancellation released a still-running CPU permit");
        release.send(()).unwrap();
        let _permit = tokio::time::timeout(std::time::Duration::from_secs(2), semaphore.acquire()).await
            .expect("completed CPU work did not release its permit").unwrap();
    }

}

#[cfg(test)]
mod whitelist_runtime_command_tests {
    use super::*;

    fn state_in_temp_dir(properties: std::collections::BTreeMap<String, String>, label: &str) -> (Arc<ServerState>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "re_minecraft_whitelist_cmd_{}_{}_{}",
            label,
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut state = super::r07_chunk_generation_tests::isolated_state();
        let state_mut = Arc::get_mut(&mut state).unwrap();
        state_mut.properties = properties;
        state_mut.properties_path = dir.join("server.properties");
        state_mut.access_directory = dir.clone();
        (state, dir)
    }

    #[test]
    fn whitelist_commands_persist_toggle_enforce_kick_and_exact_arity() {
        let mut properties = std::collections::BTreeMap::new();
        properties.insert("enforce-whitelist".into(), "true".into());
        let (state, dir) = state_in_temp_dir(properties, "enforce");
        let uuid = [0x81; 16];
        let profile = crate::server::GameProfile { uuid, name: "WhitelistTarget".into() };
        let mut lease = state.new_player_session(uuid, 8123);
        lease.bind_prepared_dimension(crate::storage::DimensionKey::Overworld).unwrap();
        std::fs::write(dir.join("whitelist.json"), r#"[{"uuid":"81818181-8181-8181-8181-818181818181","name":"WhitelistTarget"}]"#).unwrap();
        assert_eq!(run_command(&state, "whitelist reload extra"), "Usage: whitelist <on|off|list|reload>");
        assert!(state.whitelist_names().is_empty(), "extra token must not reload whitelist.json");
        state.activate_player_session(
            &lease,
            &profile,
            "127.0.0.1:25565".parse().unwrap(),
            |_| Ok(()),
        ).unwrap();

        assert_eq!(state.login_access_denial(&uuid, "127.0.0.1:25565".parse().unwrap()), None);
        assert_eq!(run_command(&state, "whitelist on extra"), "Usage: whitelist <on|off|list|reload>");
        assert_eq!(run_command(&state, "whitelist off extra"), "Usage: whitelist <on|off|list|reload>");
        assert!(!state.access.read().unwrap().whitelist_enabled(), "invalid arity must not mutate state");
        assert_eq!(lease.take_kick(), None);

        assert_eq!(run_command(&state, "whitelist on"), "Whitelist is now enabled");
        assert_eq!(state.login_access_denial(&uuid, "127.0.0.1:25565".parse().unwrap()), Some(crate::server_access::LoginDenial::NotWhitelisted));
        assert_eq!(lease.take_kick(), Some(crate::session::SessionKickReason::Whitelist));
        assert_eq!(std::fs::read_to_string(dir.join("server.properties")).unwrap().contains("white-list=true"), true);

        let cleaned = state.finish_player_session(&lease, |_, active| {
            assert!(active);
            Some(())
        });
        assert_eq!(cleaned, Some(Some(())));
        assert_eq!(state.player_count(), 0, "kick cleanup uses the original token-owned leave path");

        assert_eq!(run_command(&state, "whitelist off"), "Whitelist is now disabled");
        assert_eq!(state.login_access_denial(&uuid, "127.0.0.1:25565".parse().unwrap()), None);
        let saved = std::fs::read_to_string(dir.join("server.properties")).unwrap();
        assert!(saved.contains("white-list=false"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn whitelist_reload_command_uses_server_directory_without_enforcement_side_effects() {
        let (state, dir) = state_in_temp_dir(std::collections::BTreeMap::new(), "reload");
        let uuid = "00112233-4455-6677-8899-aabbccddeeff";
        std::fs::write(dir.join("whitelist.json"), format!(r#"[{{"uuid":"{uuid}","name":"Listed"}}]"#)).unwrap();
        assert_eq!(run_command(&state, "whitelist reload"), "Whitelist reloaded");
        assert_eq!(state.whitelist_names(), vec!["Listed"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn enabling_whitelist_does_not_kick_when_enforcement_is_off() {
        let (state, dir) = state_in_temp_dir(std::collections::BTreeMap::new(), "no_enforce");
        let uuid = [0x82; 16];
        let profile = crate::server::GameProfile { uuid, name: "StillOnline".into() };
        let mut lease = state.new_player_session(uuid, 8124);
        lease.bind_prepared_dimension(crate::storage::DimensionKey::Overworld).unwrap();
        state.activate_player_session(
            &lease,
            &profile,
            "127.0.0.1:25565".parse().unwrap(),
            |_| Ok(()),
        ).unwrap();
        assert_eq!(run_command(&state, "whitelist on"), "Whitelist is now enabled");
        assert_eq!(lease.take_kick(), None);
        assert_eq!(state.finish_player_session(&lease, |_, active| {
            assert!(active);
            Some(())
        }), Some(Some(())));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod e399_join_readiness_tests {
    //! E399: the two packets a real 26.3 client needs before it leaves
    //! "Loading terrain...". Both were missing for a first join and only a
    //! real official client surfaced it; these pin the wire bytes against the
    //! same-version reference capture
    //! (`work/alignment/remaining_20261120/R00.2/20261125_E398_f04_slot_domain/official_capture_r1.json`).

    use crate::death::{encode_player_position, RELATIVE_NONE};
    use crate::worldclock::encode_game_event;

    /// Reference: `id=73 clientbound len=61`.
    #[test]
    fn join_player_position_matches_reference_length() {
        let payload = encode_player_position(
            1,
            (8.0, 62.0, 8.0),
            (0.0, 0.0, 0.0),
            0.0,
            0.0,
            RELATIVE_NONE,
        );
        assert_eq!(payload.len(), 61, "vanilla join player_position is 61 bytes");
        // teleportId = 1 (the first id the connection hands out)
        assert_eq!(payload[0], 1);
        // position follows as three BE f64
        assert_eq!(&payload[1..9], &8.0f64.to_be_bytes());
        assert_eq!(&payload[9..17], &62.0f64.to_be_bytes());
        assert_eq!(&payload[17..25], &8.0f64.to_be_bytes());
    }

    /// Reference: `id=39 clientbound len=5 hex 0d00000000`.
    #[test]
    fn join_level_chunks_load_start_matches_reference_bytes() {
        let payload = encode_game_event(13, 0.0);
        assert_eq!(payload, vec![0x0d, 0x00, 0x00, 0x00, 0x00]);
        assert_eq!(
            crate::game_packets_data::CB_GAME_EVENT,
            39,
            "game_event clientbound id in 26.3"
        );
        assert_eq!(crate::game_packets_data::CB_PLAYER_POSITION, 73);
    }

    /// `LEVEL_CHUNKS_LOAD_START` is `Type` ordinal 13 in 26.3
    /// (`ClientboundGameEventPacket` field order); the weather events the
    /// server already sends must keep their ids.
    #[test]
    fn game_event_ids_stay_stable() {
        assert_eq!(encode_game_event(1, 0.0)[0], 1); // START_RAINING
        assert_eq!(encode_game_event(2, 0.0)[0], 2); // STOP_RAINING
        assert_eq!(encode_game_event(7, 1.0)[0], 7); // RAIN_LEVEL_CHANGE
        assert_eq!(encode_game_event(8, 1.0)[0], 8); // THUNDER_LEVEL_CHANGE
        assert_eq!(encode_game_event(13, 0.0)[0], 13); // LEVEL_CHUNKS_LOAD_START
    }
}

#[cfg(test)]
mod e357_frame_length_tests {
    use super::GameConnection;

    #[test]
    fn e357_frame_length_prefix_matches_varint21_decoder() {
        assert_eq!(GameConnection::frame_length(&[1]).unwrap(), 1);
        assert_eq!(GameConnection::frame_length(&[0xff, 0x7f]).unwrap(), 16383);
        assert_eq!(GameConnection::frame_length(&[0xff, 0xff, 0x7f]).unwrap(), 2097151);
        assert!(GameConnection::frame_length(&[0x80, 0x80, 0x80]).is_err());
        assert!(GameConnection::frame_length(&[0x80, 0x80, 0x80, 0x01]).is_err());
        assert!(GameConnection::frame_length(&[0]).is_err());
        assert!(GameConnection::frame_length(&[]).is_err());
    }
}

#[cfg(test)]
mod creative_inventory_packet_tests {
    use super::*;

    const PLAYER: u64 = 0x4352_4541_5449_5645;

    fn packet(slot: i16, stack: &crate::inventory::Stack) -> Vec<u8> {
        let mut payload = slot.to_be_bytes().to_vec();
        crate::inventory::write_stack(&mut payload, stack);
        payload
    }

    fn synced_stack(payload: &[u8], menu_slot: usize) -> component_core::WireStack {
        let mut offset = 0;
        assert_eq!(p::read_varint(payload, &mut offset), crate::inventory::PLAYER_CONTAINER_ID);
        let _state_id = p::read_varint(payload, &mut offset);
        let count = p::read_varint(payload, &mut offset) as usize;
        let mut selected = None;
        for index in 0..count {
            let stack = component_core::read_stack(
                payload,
                &mut offset,
                crate::items::item_registry().len() as u32,
            ).unwrap();
            if index == menu_slot {
                selected = Some(stack);
            }
        }
        let _carried = component_core::read_stack(
            payload,
            &mut offset,
            crate::items::item_registry().len() as u32,
        ).unwrap();
        assert_eq!(offset, payload.len());
        selected.expect("menu slot exists in full content sync")
    }

    fn named_trapped_chest() -> crate::inventory::Stack {
        let item = crate::items::item_registry().id_of("trapped_chest").expect("trapped chest item");
        let mut stack = crate::inventory::Stack::of(item as u32, 1);
        stack.set_custom_name(crate::inventory::ItemName::from_anvil_request("Creative chest").unwrap());
        stack
    }

    #[test]
    fn creative_slot_refuses_items_outside_the_catalog() {
        let mut world = crate::block_interaction::BlockWorld::new(42);
        world.register_player_name(PLAYER, "CatalogGate");
        world.set_player_game_mode(PLAYER, crate::vitals::GameMode::Creative);
        let stone = crate::items::item_registry().id_of_persisted("minecraft:stone").unwrap() as u32;

        // A catalog item is accepted.
        assert_eq!(
            apply_creative_slot(&mut world, PLAYER, 36, crate::inventory::Stack::of(stone, 64)),
            Ok(CreativeSlotOutcome::SetInventorySlot(0))
        );
        // An item id outside the item registry is refused by the catalog gate.
        let bogus = crate::items::item_registry().len() as u32 + 100;
        assert_eq!(
            apply_creative_slot(&mut world, PLAYER, 37, crate::inventory::Stack::of(bogus, 1)),
            Err("item-not-in-creative-catalog")
        );
        // The refusal did not overwrite the slot.
        assert!(world.inventories[&PLAYER].slot(1).is_empty());
        // An empty stack (clearing a slot) is still allowed.
        assert_eq!(
            apply_creative_slot(&mut world, PLAYER, 36, crate::inventory::Stack::EMPTY),
            Ok(CreativeSlotOutcome::SetInventorySlot(0))
        );
        assert!(world.inventories[&PLAYER].slot(0).is_empty());
    }

    #[test]
    fn creative_slot_36_maps_to_hotbar_zero_and_component_survives_reconnect() {
        let context = Arc::new(crate::inventory::native_component_context());
        let dir = std::env::temp_dir().join(format!(
            "re_minecraft_creative_slot_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let stack = named_trapped_chest();
        let uuid = crate::crypt::offline_player_uuid("CreativeSlotReconnect");
        {
            let mut world = crate::block_interaction::BlockWorld::with_storage_context(42, &dir, context.clone());
            world.register_player_name(PLAYER, "CreativeSlotReconnect");
            world.player_uuids.insert(PLAYER, uuid);
            world.set_player_game_mode(PLAYER, crate::vitals::GameMode::Creative);
            let payload = packet(36, &stack);
            let (slot, decoded) = decode_creative_slot_request(&payload, context.as_ref()).unwrap();
            assert_eq!(slot, 36);
            assert_eq!(decoded, stack);
            assert_eq!(
                apply_creative_slot(&mut world, PLAYER, slot, decoded),
                Ok(CreativeSlotOutcome::SetInventorySlot(0))
            );
            assert_eq!(world.inventories[&PLAYER].slot(0), stack);

            let sync_payload = world.player_menu_content_payload(PLAYER);
            let synced = synced_stack(&sync_payload, 36);
            assert_eq!(synced.item, stack.item);
            assert_eq!(synced.count, 1);
            world.save_world().expect("save creative player inventory");
            assert!(!dir.join("playerdata/CreativeSlotReconnect.dat").exists(),
                "player state uses the UUID file even when the display name is unchanged");
        }

        let mut restored = crate::block_interaction::BlockWorld::with_storage_context(42, &dir, context);
        restored.register_player_name(PLAYER, "CreativeSlotReconnect");
        restored.player_uuids.insert(PLAYER, uuid);
        assert_eq!(restored.join_inventory(PLAYER).slot(0), stack);
        assert_eq!(
            restored.player_vitals(PLAYER).unwrap().game_mode,
            crate::vitals::GameMode::Creative,
            "reconnect restores the authoritative player game mode"
        );
        drop(restored);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn creative_slot_45_maps_to_offhand_and_survival_rejection_resyncs_authority() {
        let mut world = crate::block_interaction::BlockWorld::new(42);
        world.set_player_game_mode(PLAYER, crate::vitals::GameMode::Creative);
        let stone = crate::items::item_registry().id_of("stone").expect("stone item") as u32;
        let stack = crate::inventory::Stack::of(stone, 1);
        assert_eq!(crate::containers::player_menu_inventory_slot(45), Some(crate::inventory::SLOT_OFFHAND));
        assert_eq!(
            apply_creative_slot(&mut world, PLAYER, 45, stack),
            Ok(CreativeSlotOutcome::SetInventorySlot(crate::inventory::SLOT_OFFHAND))
        );
        assert_eq!(world.inventories[&PLAYER].slot(crate::inventory::SLOT_OFFHAND).item, Some(stone));

        world.inventories.get_mut(&PLAYER).unwrap().dirty = false;
        assert_eq!(
            apply_creative_slot(&mut world, PLAYER, 1, crate::inventory::Stack::of(stone, 1)),
            Err("unsupported-player-menu-slot")
        );
        assert!(world.inventories[&PLAYER].dirty, "invalid menu slots must schedule authoritative menu sync");
        assert!(world.inventories[&PLAYER].slot(0).is_empty());

        world.set_player_game_mode(PLAYER, crate::vitals::GameMode::Survival);
        world.inventories.get_mut(&PLAYER).unwrap().dirty = false;
        let ghost = crate::inventory::Stack::of(stone, 1);
        assert_eq!(apply_creative_slot(&mut world, PLAYER, 36, ghost), Err("not-creative"));
        assert!(world.inventories[&PLAYER].dirty, "rejection must schedule authoritative menu sync");
        assert!(world.inventories[&PLAYER].slot(0).is_empty());

        let sync_payload = world.player_menu_content_payload(PLAYER);
        let synced = synced_stack(&sync_payload, 36);
        assert_eq!(synced.item, None, "the rejected client prediction is absent from the authority snapshot");
    }
}

#[cfg(test)]
mod shutdown_socket_tests {
    use super::*;

    async fn connected_pair() -> (TcpStream, TcpStream) {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let (server, _) = listener.accept().await.unwrap();
        (server, client)
    }

    fn frame(id: u32, payload: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        p::write_varint(&mut body, id);
        body.extend_from_slice(payload);
        let mut framed = Vec::new();
        p::write_varint(&mut framed, body.len() as u32);
        framed.extend_from_slice(&body);
        framed
    }

    fn compressed_frame(id: u32, payload: &[u8]) -> Vec<u8> {
        let mut inner = Vec::new();
        p::write_varint(&mut inner, id);
        inner.extend_from_slice(payload);
        let mut compressed = Vec::new();
        p::write_varint(&mut compressed, inner.len() as u32);
        compressed.extend_from_slice(&p::zlib_deflate(&inner).unwrap());
        let mut framed = Vec::new();
        p::write_varint(&mut framed, compressed.len() as u32);
        framed.extend_from_slice(&compressed);
        framed
    }

    fn clock(value: Arc<std::sync::atomic::AtomicI64>) -> Arc<dyn Fn() -> i64 + Send + Sync> {
        Arc::new(move || value.load(std::sync::atomic::Ordering::Acquire))
    }

    fn keepalive_fixture() -> (
        Arc<std::sync::Mutex<crate::session::KeepAliveState>>,
        Arc<std::sync::Mutex<Option<i64>>>,
        Arc<std::sync::atomic::AtomicI32>,
    ) {
        let mut state = crate::session::KeepAliveState::new(0, 60);
        assert_eq!(state.tick(15_000, false), crate::session::KeepAliveTick::Send(15_000));
        (
            Arc::new(std::sync::Mutex::new(state)),
            Arc::new(std::sync::Mutex::new(Some(15_000))),
            Arc::new(std::sync::atomic::AtomicI32::new(-1)),
        )
    }

    #[tokio::test]
    async fn play_reader_acknowledges_keepalive_during_consumer_stall_and_keeps_fifo() {
        let (stream, mut peer) = connected_pair().await;
        let mut conn = GameConnection::new(stream, 0);
        let (keepalive, trace_pending, latency) = keepalive_fixture();
        let now = Arc::new(std::sync::atomic::AtomicI64::new(15_050));
        conn.start_play_reader_with_clock(
            keepalive.clone(), trace_pending.clone(), latency.clone(), clock(now),
        ).unwrap();
        let mut bytes = frame(44, b"first");
        bytes.extend(frame(45, b"second"));
        bytes.extend(frame(SB_KEEP_ALIVE, &15_000i64.to_be_bytes()));
        peer.write_all(&bytes).await.unwrap();
        // Models a world tick blocking the packet consumer while the independent
        // reader continues to consume and validate the reply.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(latency.load(std::sync::atomic::Ordering::Acquire), 57);
        assert_eq!(*trace_pending.lock().unwrap(), None);
        assert_eq!(keepalive.lock().unwrap().tick(15_051, false), crate::session::KeepAliveTick::Wait);
        assert_eq!(read_one(&mut conn).await.unwrap(), Some((44, b"first".to_vec())));
        assert_eq!(read_one(&mut conn).await.unwrap(), Some((45, b"second".to_vec())));
        conn.stop_play_reader().await;
    }

    #[tokio::test]
    async fn play_reader_keeps_fragmented_encrypted_compressed_frames_in_cfb_order() {
        let (stream, mut peer) = connected_pair().await;
        let mut conn = GameConnection::new(stream, 0);
        let key = [0x5Au8; 16];
        conn.dec = Some(Cfb8::new_decryptor(&key));
        conn.compressed = true;
        conn.threshold = 1;
        let (keepalive, trace_pending, latency) = keepalive_fixture();
        conn.start_play_reader_with_clock(
            keepalive, trace_pending, latency,
            Arc::new(|| 15_050),
        ).unwrap();

        let payload = vec![0xA5; 512];
        let mut inner = Vec::new();
        p::write_varint(&mut inner, 77);
        inner.extend_from_slice(&payload);
        let compressed = p::zlib_deflate(&inner).unwrap();
        let mut content = Vec::new();
        p::write_varint(&mut content, inner.len() as u32);
        content.extend_from_slice(&compressed);
        let mut framed = Vec::new();
        p::write_varint(&mut framed, content.len() as u32);
        framed.extend_from_slice(&content);
        let mut cipher = Cfb8::new_encryptor(&key);
        cipher.process(&mut framed);
        for part in framed.chunks(3) {
            peer.write_all(part).await.unwrap();
            tokio::task::yield_now().await;
        }
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(1), read_one(&mut conn)).await.unwrap().unwrap(),
            Some((77, payload)),
        );
        conn.stop_play_reader().await;
    }

    #[tokio::test]
    async fn play_reader_accepts_threshold_and_large_decompressed_packets_with_native_cap() {
        let (stream, mut peer) = connected_pair().await;
        let mut conn = GameConnection::new(stream, 0);
        conn.compressed = true;
        conn.threshold = 256;
        let (keepalive, trace_pending, latency) = keepalive_fixture();
        conn.start_play_reader_with_clock(
            keepalive, trace_pending, latency, Arc::new(|| 15_050),
        ).unwrap();

        // Inner packet id (one byte) + payload is exactly the negotiated threshold.
        let at_threshold = compressed_frame(77, &[0x31; 255]);
        assert!(at_threshold.len() < MAX_PROTOCOL_FRAME_BYTES);
        peer.write_all(&at_threshold).await.unwrap();
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(1), read_one(&mut conn)).await.unwrap().unwrap(),
            Some((77, vec![0x31; 255])),
        );

        // The wire frame stays below the 21-bit outer limit while zlib expands
        // its inner packet beyond 2 MiB, which Native permits up to 8 MiB.
        let large_payload = vec![0x5A; 3 * 1024 * 1024];
        let large_frame = compressed_frame(78, &large_payload);
        assert!(large_frame.len() < MAX_PROTOCOL_FRAME_BYTES);
        peer.write_all(&large_frame).await.unwrap();
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(2), read_one(&mut conn)).await.unwrap().unwrap(),
            Some((78, large_payload)),
        );
        conn.stop_play_reader().await;

        let (stream, mut peer) = connected_pair().await;
        let mut conn = GameConnection::new(stream, 0);
        conn.compressed = true;
        conn.threshold = 256;
        let (keepalive, trace_pending, latency) = keepalive_fixture();
        conn.start_play_reader_with_clock(
            keepalive, trace_pending, latency, Arc::new(|| 15_050),
        ).unwrap();
        let below_threshold = compressed_frame(79, &[0x22; 254]);
        peer.write_all(&below_threshold).await.unwrap();
        let error = tokio::time::timeout(std::time::Duration::from_secs(1), read_one(&mut conn))
            .await.unwrap().unwrap_err();
        assert!(error.to_string().contains("below compression threshold"));
        conn.stop_play_reader().await;

        // An announced expanded packet above Native's 8 MiB decoder limit is
        // rejected before inflate, even if the compressed bytes are tiny.
        let (stream, mut peer) = connected_pair().await;
        let mut conn = GameConnection::new(stream, 0);
        conn.compressed = true;
        conn.threshold = 0;
        let (keepalive, trace_pending, latency) = keepalive_fixture();
        conn.start_play_reader_with_clock(
            keepalive, trace_pending, latency, Arc::new(|| 15_050),
        ).unwrap();
        let mut content = Vec::new();
        p::write_varint(&mut content, (MAX_DECOMPRESSED_PACKET_BYTES + 1) as u32);
        content.extend_from_slice(&p::zlib_deflate(b"small").unwrap());
        let mut oversized = Vec::new();
        p::write_varint(&mut oversized, content.len() as u32);
        oversized.extend_from_slice(&content);
        peer.write_all(&oversized).await.unwrap();
        let error = tokio::time::timeout(std::time::Duration::from_secs(1), read_one(&mut conn))
            .await.unwrap().unwrap_err();
        assert!(error.to_string().contains("8 MiB"));
        conn.stop_play_reader().await;
    }

    #[tokio::test]
    async fn play_reader_deadline_and_mismatch_fail_closed_and_flood_is_bounded() {
        let (stream, _peer) = connected_pair().await;
        let mut conn = GameConnection::new(stream, 0);
        let (keepalive, trace_pending, latency) = keepalive_fixture();
        let now = Arc::new(std::sync::atomic::AtomicI64::new(29_999));
        conn.start_play_reader_with_clock(
            keepalive, trace_pending, latency, clock(now.clone()),
        ).unwrap();
        now.store(30_000, std::sync::atomic::Ordering::Release);
        tokio::time::sleep(std::time::Duration::from_millis(75)).await;
        let error = read_one(&mut conn).await.unwrap_err();
        assert!(error.to_string().contains("disconnect.timeout"));
        conn.stop_play_reader().await;

        let (stream, mut peer) = connected_pair().await;
        let mut conn = GameConnection::new(stream, 0);
        let (keepalive, trace_pending, latency) = keepalive_fixture();
        conn.start_play_reader_with_clock(
            keepalive, trace_pending, latency, Arc::new(|| 15_050),
        ).unwrap();
        peer.write_all(&frame(SB_KEEP_ALIVE, &14_999i64.to_be_bytes())).await.unwrap();
        let error = tokio::time::timeout(std::time::Duration::from_secs(1), read_one(&mut conn))
            .await.unwrap().unwrap_err();
        assert!(error.to_string().contains("mismatch"));
        conn.stop_play_reader().await;

        let (stream, mut peer) = connected_pair().await;
        let mut conn = GameConnection::new(stream, 0);
        let (keepalive, trace_pending, latency) = keepalive_fixture();
        conn.start_play_reader_with_clock(
            keepalive, trace_pending, latency, Arc::new(|| 15_050),
        ).unwrap();
        let packet = frame(44, b"x");
        let mut flood = Vec::with_capacity(packet.len() * (PLAY_PACKET_QUEUE_CAPACITY + 1));
        for _ in 0..=PLAY_PACKET_QUEUE_CAPACITY { flood.extend_from_slice(&packet); }
        peer.write_all(&flood).await.unwrap();
        let error = tokio::time::timeout(std::time::Duration::from_secs(1), read_one(&mut conn))
            .await.unwrap().unwrap_err();
        assert!(error.to_string().contains("queue"));
        conn.stop_play_reader().await;
    }

    #[tokio::test]
    async fn play_reader_shutdown_is_joined_and_does_not_leave_a_read_task() {
        let (stream, _peer) = connected_pair().await;
        let (shutdown, receiver) = tokio::sync::watch::channel(false);
        let mut conn = GameConnection::new_with_shutdown(stream, 0, receiver);
        let (keepalive, trace_pending, latency) = keepalive_fixture();
        conn.start_play_reader_with_clock(
            keepalive, trace_pending, latency, Arc::new(|| 15_050),
        ).unwrap();
        shutdown.send_replace(true);
        let error = tokio::time::timeout(std::time::Duration::from_secs(1), read_one(&mut conn))
            .await.unwrap().unwrap_err();
        assert!(error.to_string().contains("server shutdown"));
        conn.stop_play_reader().await;
        assert!(conn.play_reader_task.is_none());
    }

    #[tokio::test]
    async fn shutdown_interrupts_plain_and_encrypted_packet_reads() {
        for encrypted in [false, true] {
            let (stream, _peer) = connected_pair().await;
            let (shutdown, receiver) = tokio::sync::watch::channel(false);
            let mut conn = GameConnection::new_with_shutdown(stream, 0, receiver);
            if encrypted {
                conn.dec = Some(Cfb8::new_decryptor(&[0x42; 16]));
            }
            let read = tokio::spawn(async move {
                if encrypted {
                    conn.read_packet_encrypted().await
                } else {
                    conn.read_packet_plain().await
                }
            });
            tokio::task::yield_now().await;
            shutdown.send_replace(true);
            let error = read.await.unwrap().unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::Interrupted);
        }
    }

    #[tokio::test]
    async fn configuration_plain_frame_survives_timeouts_in_prefix_and_body() {
        let (stream, mut peer) = connected_pair().await;
        let mut conn = GameConnection::new(stream, 0);
        let payload = vec![0x39; 10_000];
        let wire = frame(77, &payload);

        peer.write_all(&wire[..1]).await.unwrap();
        assert!(tokio::time::timeout(std::time::Duration::from_millis(20), conn.read_packet_plain())
            .await.is_err());
        assert_eq!(conn.partial_frame.as_ref().unwrap().prefix.len(), 1);

        peer.write_all(&wire[1..4098]).await.unwrap();
        assert!(tokio::time::timeout(std::time::Duration::from_millis(20), conn.read_packet_plain())
            .await.is_err());
        assert_eq!(conn.partial_frame.as_ref().unwrap().body.len(), 4096);

        peer.write_all(&wire[4098..]).await.unwrap();
        assert_eq!(conn.read_packet_plain().await.unwrap(), Some((77, payload)));
        assert!(conn.partial_frame.is_none());
    }

    #[tokio::test]
    async fn configuration_encrypted_frame_keeps_cfb_state_across_timeouts() {
        let (stream, mut peer) = connected_pair().await;
        let mut conn = GameConnection::new(stream, 0);
        let key = [0x63; 16];
        conn.dec = Some(Cfb8::new_decryptor(&key));
        let payload = vec![0x71; 10_000];
        let mut wire = frame(78, &payload);
        let mut client_cipher = Cfb8::new_encryptor(&key);
        client_cipher.process(&mut wire);

        peer.write_all(&wire[..1]).await.unwrap();
        assert!(tokio::time::timeout(std::time::Duration::from_millis(20), conn.read_packet_encrypted())
            .await.is_err());
        assert_eq!(conn.partial_frame.as_ref().unwrap().prefix.len(), 1);

        peer.write_all(&wire[1..4098]).await.unwrap();
        assert!(tokio::time::timeout(std::time::Duration::from_millis(20), conn.read_packet_encrypted())
            .await.is_err());
        assert_eq!(conn.partial_frame.as_ref().unwrap().body.len(), 4096);

        peer.write_all(&wire[4098..]).await.unwrap();
        assert_eq!(conn.read_packet_encrypted().await.unwrap(), Some((78, payload)));
        assert!(conn.partial_frame.is_none());
    }

    #[tokio::test]
    async fn completed_configuration_frame_hands_buffered_next_packet_to_play_reader() {
        let (stream, mut peer) = connected_pair().await;
        let mut conn = GameConnection::new(stream, 0);
        let large_unknown_config = frame(99, &[0x44; 6000]);
        let finish_configuration = frame(3, &[]);
        let play_packet = frame(44, b"play");
        let mut wire = large_unknown_config;
        wire.extend_from_slice(&finish_configuration);
        wire.extend_from_slice(&play_packet);
        peer.write_all(&wire).await.unwrap();

        assert_eq!(conn.read_packet_plain().await.unwrap(), Some((99, vec![0x44; 6000])));
        assert_eq!(conn.read_packet_plain().await.unwrap(), Some((3, Vec::new())));
        assert!(conn.partial_frame.is_none());
        assert!(conn.pending.len() > conn.read_pos, "next PLAY packet should remain buffered at phase handoff");

        let (keepalive, pending, latency) = keepalive_fixture();
        conn.start_play_reader_with_clock(keepalive, pending, latency, Arc::new(|| 15_050)).unwrap();
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(1), read_one(&mut conn)).await.unwrap().unwrap(),
            Some((44, b"play".to_vec())),
        );
        conn.stop_play_reader().await;
    }

    #[tokio::test]
    async fn configuration_compressed_decoder_matches_native_threshold_and_cap() {
        let (stream, mut peer) = connected_pair().await;
        let mut conn = GameConnection::new(stream, 0);
        conn.compressed = true;
        conn.threshold = 256;
        peer.write_all(&compressed_frame(77, &[0x31; 255])).await.unwrap();
        assert_eq!(conn.read_packet_plain().await.unwrap(), Some((77, vec![0x31; 255])));
        let large_payload = vec![0x5A; 3 * 1024 * 1024];
        let large = compressed_frame(78, &large_payload);
        assert!(large.len() < MAX_PROTOCOL_FRAME_BYTES);
        peer.write_all(&large).await.unwrap();
        assert_eq!(conn.read_packet_plain().await.unwrap(), Some((78, large_payload)));

        let (stream, mut peer) = connected_pair().await;
        let mut conn = GameConnection::new(stream, 0);
        conn.compressed = true;
        conn.threshold = 256;
        let oversized_declaration = {
            let mut payload = Vec::new();
            p::write_varint(&mut payload, (MAX_DECOMPRESSED_PACKET_BYTES + 1) as u32);
            payload.extend_from_slice(&p::zlib_deflate(b"small").unwrap());
            let mut packet = Vec::new();
            p::write_varint(&mut packet, payload.len() as u32);
            packet.extend_from_slice(&payload);
            packet
        };
        peer.write_all(&oversized_declaration).await.unwrap();
        assert!(conn.read_packet_plain().await.unwrap_err().to_string().contains("8 MiB"));

        let (stream, mut peer) = connected_pair().await;
        let mut conn = GameConnection::new(stream, 0);
        conn.compressed = true;
        conn.threshold = 256;
        peer.write_all(&compressed_frame(79, &[0x22; 254])).await.unwrap();
        assert!(conn.read_packet_plain().await.unwrap_err().to_string().contains("below compression threshold"));

        let (stream, mut peer) = connected_pair().await;
        let mut conn = GameConnection::new(stream, 0);
        conn.compressed = true;
        conn.threshold = 256;
        let mut bad_content = Vec::new();
        p::write_varint(&mut bad_content, 256);
        let mut actual_inner = Vec::new();
        p::write_varint(&mut actual_inner, 82);
        actual_inner.extend_from_slice(b"short");
        bad_content.extend_from_slice(&p::zlib_deflate(&actual_inner).unwrap());
        let mut bad_packet = Vec::new();
        p::write_varint(&mut bad_packet, bad_content.len() as u32);
        bad_packet.extend_from_slice(&bad_content);
        peer.write_all(&bad_packet).await.unwrap();
        assert!(conn.read_packet_plain().await.unwrap_err().to_string().contains("length mismatch"));

        assert!(unpack_packet_frame(&[0x80], true, 256).is_err(), "truncated compressed header varint fails closed");
        assert!(unpack_packet_frame(&[0, 0x80], true, 256).is_err(), "truncated packet id varint fails closed");
    }

    #[tokio::test]
    async fn configuration_encrypted_compressed_frame_uses_the_shared_decoder() {
        let (stream, mut peer) = connected_pair().await;
        let mut conn = GameConnection::new(stream, 0);
        let key = [0x29; 16];
        conn.dec = Some(Cfb8::new_decryptor(&key));
        conn.compressed = true;
        conn.threshold = 256;
        let mut wire = compressed_frame(81, &[0x6B; 255]);
        let mut cipher = Cfb8::new_encryptor(&key);
        cipher.process(&mut wire);
        peer.write_all(&wire).await.unwrap();
        assert_eq!(conn.read_packet_encrypted().await.unwrap(), Some((81, vec![0x6B; 255])));
    }

    #[tokio::test]
    async fn plain_rate_limit_is_counted_once_when_a_fragmented_frame_times_out() {
        let (stream, mut peer) = connected_pair().await;
        let mut conn = GameConnection::new(stream, 1);
        let payload = vec![0x2A; 5000];
        let first = frame(88, &payload);
        peer.write_all(&first[..4098]).await.unwrap();
        assert!(tokio::time::timeout(std::time::Duration::from_millis(20), conn.read_packet_plain())
            .await.is_err());
        assert!(conn.partial_frame.as_ref().unwrap().rate_checked);
        peer.write_all(&first[4098..]).await.unwrap();
        assert_eq!(conn.read_packet_plain().await.unwrap(), Some((88, payload)));

        peer.write_all(&frame(89, b"second")).await.unwrap();
        let error = conn.read_packet_plain().await.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(error.to_string(), "disconnect.exceeded_packet_rate");
    }

    #[tokio::test]
    async fn shutdown_interrupts_writes_and_flushes() {
        let (stream, _peer) = connected_pair().await;
        let (shutdown, receiver) = tokio::sync::watch::channel(false);
        let mut conn = GameConnection::new_with_shutdown(stream, 0, receiver);
        shutdown.send_replace(true);
        assert_eq!(conn.write_all_stream(b"x").await.unwrap_err().kind(), std::io::ErrorKind::Interrupted);
        assert_eq!(conn.flush_stream().await.unwrap_err().kind(), std::io::ErrorKind::Interrupted);
    }

    #[tokio::test]
    async fn configuration_frame_trickle_deadline_aborts_a_stalled_frame() {
        let (stream, mut peer) = connected_pair().await;
        let mut conn = GameConnection::new(stream, 0);
        conn.frame_trickle_deadline = std::time::Duration::from_millis(40);
        let wire = frame(77, &[0x4C; 64]);
        peer.write_all(&wire[..1]).await.unwrap();
        let started = std::time::Instant::now();
        let error = conn.read_packet_plain().await.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() < std::time::Duration::from_millis(500));
        assert!(conn.partial_frame.is_none(), "timed-out frame must not leave a half parser");
    }

    async fn read_plain_frame_from(peer: &mut TcpStream) -> (u32, Vec<u8>) {
        let mut length = 0u32;
        for shift in (0..35).step_by(7) {
            let mut byte = [0u8; 1];
            peer.read_exact(&mut byte).await.unwrap();
            length |= ((byte[0] & 0x7F) as u32) << shift;
            if byte[0] & 0x80 == 0 {
                break;
            }
        }
        let mut body = vec![0u8; length as usize];
        peer.read_exact(&mut body).await.unwrap();
        let mut offset = 0usize;
        let id = p::read_varint(&body, &mut offset);
        (id, body[offset..].to_vec())
    }

    #[tokio::test]
    async fn cancelled_plain_write_resumes_the_same_frame_before_the_next_one() {
        let (stream, mut peer) = connected_pair().await;
        let mut conn = GameConnection::new(stream, 0);
        let large = vec![0x5A; 4 * 1024 * 1024];
        // Model a write future cancelled after the frame was queued but before
        // any of it reached the socket. The persistent buffer must send the
        // exact same frame before appending the next one.
        let first_frame = frame(1, &large);
        conn.write_buf = first_frame;
        conn.write_pos = 0;

        let writer = conn.write_packet_plain(2, b"second");
        let reader = async {
            let (id1, payload1) = read_plain_frame_from(&mut peer).await;
            let (id2, payload2) = read_plain_frame_from(&mut peer).await;
            (id1, payload1, id2, payload2)
        };
        let (write_result, received) = tokio::join!(writer, reader);
        write_result.unwrap();
        assert_eq!(received.0, 1);
        assert_eq!(received.1, large, "the resumed suffix must be byte-identical");
        assert_eq!(received.2, 2);
        assert_eq!(received.3, b"second");
    }

    #[tokio::test]
    async fn production_read_one_keeps_encrypted_compressed_config_frames_in_order() {
        let (stream, mut peer) = connected_pair().await;
        let mut conn = GameConnection::new(stream, 0);
        let key = [0x3Du8; 16];
        conn.enc = Some(Cfb8::new_encryptor(&key));
        conn.dec = Some(Cfb8::new_decryptor(&key));
        conn.compressed = true;
        conn.threshold = 256;
        let payload = vec![0x6Du8; 4000];
        let mut wire = compressed_frame(88, &payload);
        let mut client_cipher = Cfb8::new_encryptor(&key);
        client_cipher.process(&mut wire);

        peer.write_all(&wire[..1]).await.unwrap();
        let rest = wire[1..].to_vec();
        let (packet, ()) = tokio::join!(
            read_one(&mut conn),
            async {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                peer.write_all(&rest).await.unwrap();
            },
        );
        assert_eq!(packet.unwrap(), Some((88, payload)));
        assert!(conn.partial_frame.is_none());
    }

    fn offline_pipeline_state(storage_root: &std::path::Path) -> Arc<ServerState> {
        let (rsa_public, rsa_private) = crate::crypt::generate_key_pair();
        let mut world = crate::block_interaction::BlockWorld::new(42);
        world.players.insert(1, (8.5, 64.0, 8.5));
        world.storage = Some(crate::storage::WorldStorage::open(storage_root));
        let snapshot = Arc::new(crate::registry_snapshot::RegistrySnapshot::legacy_fixture());
        world.component_context = snapshot.context.clone();
        let mut access = crate::server_access::ServerAccess::default();
        access.set_whitelist_enabled(false);
        Arc::new(ServerState {
            properties: std::collections::BTreeMap::from([
                ("online-mode".to_string(), "false".to_string()),
                ("network-compression-threshold".to_string(), "256".to_string()),
                ("white-list".to_string(), "false".to_string()),
            ]),
            players_mutex: std::sync::Mutex::new(Vec::new()),
            admission_mutex: std::sync::Mutex::new(crate::session::AdmissionRegistry::default()),
            access: std::sync::RwLock::new(access),
            properties_path: std::path::PathBuf::from("server.properties"),
            access_directory: std::path::PathBuf::from("."),
            max_players: 20,
            operator_player_limit_bypass: std::collections::HashSet::new(),
            session_id: [7; 16],
            rsa_public,
            rsa_private,
            console_commands: std::sync::Mutex::new(std::collections::VecDeque::new()),
            stop_requested: std::sync::atomic::AtomicBool::new(false),
            chat_message_index: std::sync::atomic::AtomicU32::new(0),
            status_heartbeat_interval: 0,
            world: std::sync::Mutex::new(crate::world_set::WorldSet::from_legacy_overworld(world)),
            pack_repository: std::sync::RwLock::new(crate::packs::PackRepository::vanilla_only(&std::path::PathBuf::from("datapacks"))),
            function_library: std::sync::RwLock::new(crate::function::FunctionLibrary::default()),
            registry_snapshot: Ok(snapshot),
            _world_lock: None,
        })
    }

    async fn read_client_frame(
        peer: &mut TcpStream,
        compressed: bool,
        threshold: i32,
    ) -> (u32, Vec<u8>) {
        let mut length = 0u32;
        for shift in (0..35).step_by(7) {
            let mut byte = [0u8; 1];
            peer.read_exact(&mut byte).await.unwrap();
            length |= ((byte[0] & 0x7F) as u32) << shift;
            if byte[0] & 0x80 == 0 {
                break;
            }
        }
        let mut body = vec![0u8; length as usize];
        peer.read_exact(&mut body).await.unwrap();
        let inner = if compressed {
            let mut offset = 0usize;
            let declared = p::read_varint(&body, &mut offset) as usize;
            if declared == 0 {
                body[offset..].to_vec()
            } else {
                let inflated = p::zlib_inflate(&body[offset..]).expect("client zlib decode");
                assert_eq!(inflated.len(), declared, "compressed frame length");
                assert!(declared >= threshold.max(0) as usize);
                inflated
            }
        } else {
            body
        };
        let mut offset = 0usize;
        (p::read_varint(&inner, &mut offset), inner[offset..].to_vec())
    }

    fn client_frame(compressed: bool, threshold: i32, id: u32, payload: &[u8]) -> Vec<u8> {
        let mut inner = Vec::new();
        p::write_varint(&mut inner, id);
        inner.extend_from_slice(payload);
        if !compressed {
            let mut framed = Vec::new();
            p::write_varint(&mut framed, inner.len() as u32);
            framed.extend_from_slice(&inner);
            return framed;
        }
        let mut content = Vec::new();
        if (inner.len() as i32) >= threshold {
            p::write_varint(&mut content, inner.len() as u32);
            content.extend_from_slice(&p::zlib_deflate(&inner).unwrap());
        } else {
            p::write_varint(&mut content, 0);
            content.extend_from_slice(&inner);
        }
        let mut framed = Vec::new();
        p::write_varint(&mut framed, content.len() as u32);
        framed.extend_from_slice(&content);
        framed
    }

    #[tokio::test]
    async fn configuration_pushes_the_configured_resource_pack_and_enforces_it() {
        let storage_root = std::env::temp_dir().join(format!(
            "re_minecraft_resource_pack_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        std::fs::create_dir_all(&storage_root).unwrap();
        let state = offline_pipeline_state(&storage_root);
        {
            let mut properties = state.properties.clone();
            properties.insert("resource-pack".into(), "https://example.invalid/pack.zip".into());
            properties.insert("resource-pack-sha1".into(),
                "0123456789abcdef0123456789abcdef01234567".into());
            properties.insert("require-resource-pack".into(), "true".into());
            // `offline_pipeline_state` builds an immutable map, so re-derive the
            // push payload from the same property keys the server reads.
            let info = crate::resource_pack::server_pack_info(&properties).unwrap();
            assert!(info.required);
            let push = crate::resource_pack::encode_push(&info);
            let mut offset = 0usize;
            let id = u128::from_be_bytes(push.get(0..16).unwrap().try_into().unwrap());
            assert_eq!(id, info.id);
            offset = 16;
            assert_eq!(p::read_string(&push, &mut offset), info.url);
            assert_eq!(p::read_string(&push, &mut offset), info.hash);
            assert_eq!(push[offset], 1, "required flag");

            // A decline of a required pack is fatal; the optional pack is not.
            let mut decline = info.id.to_be_bytes().to_vec();
            decline.push(1);
            let (decoded_id, action) = crate::resource_pack::decode_response(&decline).unwrap();
            assert_eq!(decoded_id, info.id);
            assert!(crate::resource_pack::decline_is_fatal(Some(&info), action));
            let optional = crate::resource_pack::ServerResourcePackInfo { required: false, ..info };
            assert!(!crate::resource_pack::decline_is_fatal(Some(&optional), action));
        }
        // The unconfigured pipeline keeps no pack, so no push is queued.
        assert!(crate::resource_pack::server_pack_info(&state.properties).is_none());
        let _ = std::fs::remove_dir_all(&storage_root);
    }

    #[tokio::test]
    async fn production_offline_handshake_login_configuration_reaches_play() {
        let storage_root = std::env::temp_dir().join(format!(
            "re_minecraft_pipeline_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        std::fs::create_dir_all(&storage_root).unwrap();
        let state = offline_pipeline_state(&storage_root);
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let server_shutdown_tx = shutdown_tx.clone();
        let server_state = state.clone();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let conn = GameConnection::new_with_shutdown(stream, 0, shutdown_rx);
            let result = handle_connection_with_shutdown(
                conn,
                server_state,
                server_shutdown_tx.subscribe(),
            )
            .await;
            eprintln!("[pipeline-test] server flow result: {result:?}");
            result
        });

        let mut peer = TcpStream::connect(addr).await.unwrap();
        // Handshake: protocol 777, host, port, intention=LOGIN(2).
        let mut handshake = Vec::new();
        p::write_varint(&mut handshake, PROTOCOL_VERSION as u32);
        p::write_string(&mut handshake, "localhost");
        handshake.extend_from_slice(&25565u16.to_be_bytes());
        p::write_varint(&mut handshake, 2);
        peer.write_all(&client_frame(false, -1, 0, &handshake)).await.unwrap();

        // Login hello: name + UUID.
        let mut hello = Vec::new();
        p::write_string(&mut hello, "PipelineProbe");
        hello.extend_from_slice(&[0x44; 16]);
        peer.write_all(&client_frame(false, -1, 0, &hello)).await.unwrap();

        let (set_compression, payload) =
            tokio::time::timeout(std::time::Duration::from_secs(5), read_client_frame(&mut peer, false, -1))
                .await.expect("set compression arrives");
        assert_eq!(set_compression, 3);
        let mut offset = 0usize;
        let threshold = p::read_varint(&payload, &mut offset) as i32;
        assert_eq!(threshold, 256);
        let (login_success, _) =
            tokio::time::timeout(std::time::Duration::from_secs(5), read_client_frame(&mut peer, true, threshold))
                .await.expect("login success arrives");
        assert_eq!(login_success, 2);
        peer.write_all(&client_frame(true, threshold, 3, &[])).await.unwrap();

        let mut saw_brand = false;
        let mut saw_features = false;
        let finish = loop {
            let (id, _) = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                read_client_frame(&mut peer, true, threshold),
            )
            .await
            .expect("configuration frame arrives");
            if id == 1 {
                saw_brand = true;
            }
            if id == 13 {
                saw_features = true;
            }
            if id == 3 {
                break id;
            }
        };
        assert_eq!(finish, 3);
        assert!(saw_brand, "configuration must open with the brand payload");
        assert!(saw_features, "configuration must advertise enabled features");
        peer.write_all(&client_frame(true, threshold, 3, &[])).await.unwrap();

        let mut saw_play_packet = false;
        for _ in 0..200 {
            let (id, _) = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                read_client_frame(&mut peer, true, threshold),
            )
            .await
            .expect("play packet arrives");
            if id == 50 || id == 39 || id == 73 {
                saw_play_packet = true;
                break;
            }
        }
        assert!(saw_play_packet, "PLAY phase must start after finish_configuration");

        shutdown_tx.send_replace(true);
        drop(peer);
        let result = tokio::time::timeout(std::time::Duration::from_secs(10), server)
            .await
            .expect("connection task finishes")
            .expect("connection task did not panic");
        assert!(result.is_ok(), "pipeline connection must clean up: {result:?}");
        assert!(state.world.lock().unwrap().player_entity_ids.is_empty(),
            "shutdown cleanup must remove the admitted player");
        let _ = std::fs::remove_dir_all(storage_root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn production_ticker_enters_end_portal_and_streams_destination() {
        let storage_root = std::env::temp_dir().join(format!(
            "re_minecraft_transfer_pipeline_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        std::fs::create_dir_all(&storage_root).unwrap();
        let mut state = offline_pipeline_state(&storage_root);
        let snapshot = Arc::new(crate::registry_snapshot::RegistrySnapshot::embedded_26_3().unwrap());
        Arc::get_mut(&mut state).unwrap().registry_snapshot = Ok(snapshot.clone());
        state.world.lock().unwrap().component_context = snapshot.context.clone();
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let server_shutdown_tx = shutdown_tx.clone();
        let server_state = state.clone();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let conn = GameConnection::new_with_shutdown(stream, 0, shutdown_rx);
            let result = handle_connection_with_shutdown(
                conn,
                server_state,
                server_shutdown_tx.subscribe(),
            )
            .await;
            eprintln!("[pipeline-test] server flow result: {result:?}");
            result
        });

        let mut peer = TcpStream::connect(addr).await.unwrap();
        // Handshake: protocol 777, host, port, intention=LOGIN(2).
        let mut handshake = Vec::new();
        p::write_varint(&mut handshake, PROTOCOL_VERSION as u32);
        p::write_string(&mut handshake, "localhost");
        handshake.extend_from_slice(&25565u16.to_be_bytes());
        p::write_varint(&mut handshake, 2);
        peer.write_all(&client_frame(false, -1, 0, &handshake)).await.unwrap();

        // Login hello: name + UUID.
        let mut hello = Vec::new();
        p::write_string(&mut hello, "PipelineProbe");
        hello.extend_from_slice(&[0x44; 16]);
        peer.write_all(&client_frame(false, -1, 0, &hello)).await.unwrap();

        let (set_compression, payload) =
            tokio::time::timeout(std::time::Duration::from_secs(5), read_client_frame(&mut peer, false, -1))
                .await.expect("set compression arrives");
        assert_eq!(set_compression, 3);
        let mut offset = 0usize;
        let threshold = p::read_varint(&payload, &mut offset) as i32;
        assert_eq!(threshold, 256);
        let (login_success, _) =
            tokio::time::timeout(std::time::Duration::from_secs(5), read_client_frame(&mut peer, true, threshold))
                .await.expect("login success arrives");
        assert_eq!(login_success, 2);
        peer.write_all(&client_frame(true, threshold, 3, &[])).await.unwrap();

        let mut saw_brand = false;
        let mut saw_features = false;
        let finish = loop {
            let (id, _) = tokio::time::timeout(
                std::time::Duration::from_secs(90),
                read_client_frame(&mut peer, true, threshold),
            )
            .await
            .expect("configuration frame arrives");
            if id == 1 {
                saw_brand = true;
            }
            if id == 13 {
                saw_features = true;
            }
            if id == 3 {
                break id;
            }
        };
        assert_eq!(finish, 3);
        assert!(saw_brand, "configuration must open with the brand payload");
        assert!(saw_features, "configuration must advertise enabled features");
        peer.write_all(&client_frame(true, threshold, 3, &[])).await.unwrap();

        let mut saw_play_packet = false;
        for _ in 0..200 {
            let (id, payload) = tokio::time::timeout(
                std::time::Duration::from_secs(90),
                read_client_frame(&mut peer, true, threshold),
            )
            .await
            .expect("play packet arrives");
            if id == CB_KEEP_ALIVE { peer.write_all(&client_frame(true, threshold, SB_KEEP_ALIVE, &payload)).await.unwrap(); }
            if id == CB_PLAYER_POSITION {
                let mut offset = 0;
                let teleport = p::read_varint(&payload, &mut offset);
                let mut ack = Vec::new(); p::write_varint(&mut ack, teleport);
                peer.write_all(&client_frame(true, threshold, SB_ACCEPT_TELEPORTATION, &ack)).await.unwrap();
                saw_play_packet = true;
                break;
            }
        }
        assert!(saw_play_packet, "PLAY phase must start after finish_configuration");

        let player_key = *state.world.lock().unwrap().player_entity_ids.keys().next().expect("admitted player");
        {
            let mut world = state.world.lock().unwrap();
            let position = world.players[&player_key];
            let cell = (position.0.floor() as i32, position.1.floor() as i32, position.2.floor() as i32);
            let portal = crate::worldgen::block_id("end_portal").unwrap();
            assert!(world.set_block(cell, portal), "place the test portal in the isolated world");
        }
        let ticker = tokio::spawn(run_world_ticker(state.clone(), shutdown_tx.subscribe()));
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(90);
        let mut saw_respawn = false;
        let mut saw_end_center = false;
        for _ in 0..1000 {
            let (id, payload) = tokio::time::timeout_at(deadline,
                read_client_frame(&mut peer, true, threshold)).await.unwrap_or_else(|_| {
                    if let Ok(world) = state.world.try_lock() { eprintln!("[portal-diagnostic] clock={} player={:?} pending={:?} process={:?} dimension={:?}", world.clock.game_time, world.players.get(&player_key), world.pending_dimension_travel.get(&player_key), world.player_portal_processes.get(&player_key), world.player_dimension(player_key)); }
                    else { eprintln!("[portal-diagnostic] world mutex held at deadline"); }
                    panic!("transfer deadline elapsed")
                });
            if id == CB_KEEP_ALIVE { peer.write_all(&client_frame(true, threshold, SB_KEEP_ALIVE, &payload)).await.unwrap(); }
            if id == CB_PLAYER_POSITION {
                let mut offset = 0; let teleport = p::read_varint(&payload, &mut offset);
                let mut ack = Vec::new(); p::write_varint(&mut ack, teleport);
                peer.write_all(&client_frame(true, threshold, SB_ACCEPT_TELEPORTATION, &ack)).await.unwrap();
            }
            if id == CB_RESPAWN {
                let mut off = 0;
                assert_eq!(p::read_varint(&payload, &mut off), 2);
                assert_eq!(p::read_string(&payload, &mut off), "minecraft:the_end");
                saw_respawn = true;
            } else if saw_respawn && id == crate::game_packets_data::CB_SET_CHUNK_CACHE_CENTER {
                let mut off = 0;
                assert_eq!((p::read_varint(&payload, &mut off), p::read_varint(&payload, &mut off)), (6, 0));
                saw_end_center = true;
                break;
            }
        }
        assert!(saw_respawn && saw_end_center, "connection must reach target dimension streaming");
        assert_eq!(state.world.lock().unwrap().player_dimension(player_key), crate::storage::DimensionKey::TheEnd);

        let mut end_chunks = std::collections::BTreeSet::new();
        loop {
            let (id, payload) = tokio::time::timeout(std::time::Duration::from_secs(120),
                read_client_frame(&mut peer, true, threshold)).await.expect("End chunk batch arrives");
            if id == CB_KEEP_ALIVE { peer.write_all(&client_frame(true, threshold, SB_KEEP_ALIVE, &payload)).await.unwrap(); }
            if id == crate::game_packets_data::CB_LEVEL_CHUNK_WITH_LIGHT {
                assert!(payload.len() >= 8);
                let x = i32::from_be_bytes(payload[0..4].try_into().unwrap());
                let z = i32::from_be_bytes(payload[4..8].try_into().unwrap());
                end_chunks.insert((x, z));
            } else if id == crate::game_packets_data::CB_CHUNK_BATCH_FINISHED {
                break;
            }
        }
        assert_eq!(end_chunks, crate::chunk_streaming::view_for((6, 0), crate::chunk_streaming::VIEW_RADIUS));

        shutdown_tx.send_replace(true);
        drop(peer);
        tokio::time::timeout(std::time::Duration::from_secs(30), ticker).await.expect("ticker shutdown").unwrap();
        let result = tokio::time::timeout(std::time::Duration::from_secs(10), server)
            .await
            .expect("connection task finishes")
            .expect("connection task did not panic");
        assert!(result.is_ok(), "pipeline connection must clean up: {result:?}");
        assert!(state.world.lock().unwrap().player_entity_ids.is_empty(),
            "shutdown cleanup must remove the admitted player");
        let _ = std::fs::remove_dir_all(storage_root);
    }

    #[tokio::test]
    async fn world_ticker_advances_an_empty_server_and_honours_freeze_and_shutdown() {
        let storage_root = std::env::temp_dir().join(format!(
            "re_minecraft_ticker_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        std::fs::create_dir_all(&storage_root).unwrap();
        let state = offline_pipeline_state(&storage_root);
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let ticker = tokio::spawn(run_world_ticker(state.clone(), shutdown_rx));

        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let advanced = {
            let world = state.world.lock().unwrap_or_else(|e| e.into_inner());
            (world.clock.game_time, world.fluid.ticks, world.broadcast_log.len())
        };
        assert!(advanced.0 >= 2, "empty server ticker must advance the clock: {advanced:?}");
        assert!(advanced.1 >= 2, "empty server ticker must advance fluid: {advanced:?}");
        assert_eq!(advanced.2, 0, "no listeners must reclaim the broadcast log");

        {
            let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
            world.tick_frozen = true;
            world.tick_steps_remaining = 0;
        }
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        let frozen = state.world.lock().unwrap_or_else(|e| e.into_inner()).clock.game_time;
        assert_eq!(frozen, advanced.0, "freeze must stop wall-clock stepping");

        state.world.lock().unwrap_or_else(|e| e.into_inner()).tick_steps_remaining = 2;
        tokio::time::sleep(std::time::Duration::from_millis(180)).await;
        let stepped = state.world.lock().unwrap_or_else(|e| e.into_inner()).clock.game_time;
        assert_eq!(stepped, frozen + 2, "exactly two explicit steps must run");

        shutdown_tx.send_replace(true);
        tokio::time::timeout(std::time::Duration::from_secs(2), ticker)
            .await
            .expect("world ticker stops at the shutdown barrier")
            .expect("world ticker did not panic");
        let stopped_at = state.world.lock().unwrap_or_else(|e| e.into_inner()).clock.game_time;
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        assert_eq!(state.world.lock().unwrap_or_else(|e| e.into_inner()).clock.game_time, stopped_at,
            "no step may run after the ticker joined");
        let _ = std::fs::remove_dir_all(storage_root);
    }

    #[test]
    fn per_step_snapshot_uses_the_step_state_not_the_final_state() {
        let mut world = crate::block_interaction::BlockWorld::new(42);
        world.get_or_generate(0, 0);
        world.register_broadcast_listener(1);
        world.set_player_tracked_chunks(1, &[(0, 0)].into_iter().collect());
        let pos = (8, 300, 8); // above the generated surface, away from random-tick fixtures
        let stone = crate::block_states::state_of(crate::worldgen::STONE);
        let dirt = crate::block_states::state_of(crate::worldgen::DIRT);
        world.set_block(pos, crate::worldgen::AIR);
        let t0 = std::time::Instant::now();
        world.tick_simulation_at_with(t0, |_, _| {}); // seed the shared tick baseline
        let batch = world.tick_simulation_at_with(
            t0 + std::time::Duration::from_millis(100),
            |world, step| {
                // The simulation fixture deterministically changes one block
                // on each logical step. Feed that step through the same
                // production serializer immediately, before the next fixture
                // mutation can replace its state.
                let (block, expected_state) = match step.game_time {
                    1 => (crate::worldgen::STONE, stone),
                    2 => (crate::worldgen::DIRT, dirt),
                    other => panic!("unexpected fixture game time {other}"),
                };
                assert!(world.set_block(pos, block));
                assert_eq!(world.state_at(pos), expected_state);
                let fixture_outcome = crate::block_interaction::WorldSimulationStep {
                    // `fluid_updates` serialize `world.state_at(pos)`, making
                    // the packet reflect this callback's current world state.
                    fluid_updates: vec![(pos, 0)],
                    game_time: step.game_time,
                    ..Default::default()
                };
                apply_world_simulation_step(world, &fixture_outcome);
            },
        );
        assert_eq!(batch.steps.len(), 2, "fixture must exercise two logical steps");
        let packets = world.take_broadcast(1);
        let packed_pos = (((pos.0 as i64) & 0x3ff_ffff) << 38)
            | (((pos.2 as i64) & 0x3ff_ffff) << 12)
            | ((pos.1 as i64) & 0xfff);
        let states: Vec<u32> = packets
            .iter()
            .filter(|(id, payload)| {
                *id == CB_BLOCK_UPDATE
                    && payload.len() >= 8
                    && i64::from_be_bytes(payload[..8].try_into().unwrap()) == packed_pos
            })
            .map(|(_, payload)| {
                let mut offset = 8; // packed block position
                p::read_varint(payload, &mut offset)
            })
            .collect();
        assert_eq!(states, vec![stone, dirt], "each step packet must carry its own state");
        assert_eq!(world.state_at(pos), dirt, "the second fixture step leaves the final state");
    }

    #[test]
    fn pickup_animation_and_slot_updates_are_victim_only() {
        let mut world = crate::block_interaction::BlockWorld::new(42);
        world.get_or_generate(0, 0);
        world.register_broadcast_listener(1);
        world.register_broadcast_listener(2);
        world.set_player_tracked_chunks(1, &[(0, 0)].into_iter().collect());
        world.set_player_tracked_chunks(2, &[(0, 0)].into_iter().collect());
        world.join_vitals(1);
        world.join_vitals(2);
        world.join_player_entity(1);
        world.join_player_entity(2);
        let pickup = crate::inventory::PickupOutcome {
            taken: vec![(99, 1, 3)],
            ..Default::default()
        };
        queue_pickup_outcome_for_world(&mut world, &pickup);
        let victim = world.take_broadcast(1);
        let observer = world.take_broadcast(2);
        assert!(victim.iter().any(|(id, _)| *id == CB_TAKE_ITEM_ENTITY));
        assert!(!observer.iter().any(|(id, _)| *id == CB_TAKE_ITEM_ENTITY),
            "pickup animation must not leak to an observer");
    }

    #[tokio::test]
    async fn broadcast_write_failure_is_returned_to_end_the_connection() {
        let storage_root = std::env::temp_dir().join(format!(
            "re_minecraft_broadcast_write_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        std::fs::create_dir_all(&storage_root).unwrap();
        let state = offline_pipeline_state(&storage_root);
        let (stream, _peer) = connected_pair().await;
        let (shutdown, receiver) = tokio::sync::watch::channel(false);
        let mut conn = GameConnection::new_with_shutdown(stream, 0, receiver);
        {
            let mut world = state.world.lock().unwrap();
            world.register_broadcast_listener(1);
            world.send_to(1, CB_SYSTEM_CHAT, vec![1]);
        }
        shutdown.send_replace(true);
        let error = flush_world_broadcasts(&mut conn, &state, 1).await.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::Interrupted);
        drop(state);
        let _ = std::fs::remove_dir_all(storage_root);
    }

    #[tokio::test]
    async fn overflowed_broadcast_listener_fails_before_writing_later_packets() {
        let storage_root = std::env::temp_dir().join(format!(
            "re_minecraft_broadcast_overflow_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        std::fs::create_dir_all(&storage_root).unwrap();
        let state = offline_pipeline_state(&storage_root);
        let (stream, mut peer) = connected_pair().await;
        let mut conn = GameConnection::new(stream, 0);
        {
            let mut world = state.world.lock().unwrap();
            world.register_broadcast_listener(1);
            world.send_to(1, CB_SYSTEM_CHAT, vec![0; crate::block_interaction::MAX_BROADCAST_LOG_PAYLOAD_BYTES + 1]);
            assert!(world.broadcast_listener_overflowed(1));
        }
        let error = flush_world_broadcasts(&mut conn, &state, 1).await.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::Other);
        let mut byte = [0u8; 1];
        assert!(tokio::time::timeout(std::time::Duration::from_millis(30), peer.read(&mut byte)).await.is_err(),
            "an overflowed connection must not continue writing the later stream");
        drop(conn);
        drop(state);
        let _ = std::fs::remove_dir_all(storage_root);
    }

    #[test]
    fn native_registry_sharpness_increases_real_player_melee_damage() {
        let hit = |enchanted: bool| {
            let mut world = crate::block_interaction::BlockWorld::new(12);
            world.component_context = std::sync::Arc::new(crate::inventory::native_component_context());
            for (key, x) in [(21, 8.0), (22, 9.0)] {
                world.set_player_pos(key, (x, 65.0, 8.0));
                world.join_vitals(key); world.join_inventory(key); world.join_player_entity(key);
            }
            let sword = crate::items::item_registry().id_of("iron_sword").unwrap() as u32;
            let mut patch = component_core::Patch::default();
            if enchanted {
                let id = world.component_context.id_by_registry("minecraft:enchantment", "minecraft:sharpness").unwrap();
                assert_ne!(id, crate::enchantments::SHARPNESS_ID as u32);
                patch.set(component_core::component_ids::ENCHANTMENTS,
                    component_core::Value::Enchantments(std::collections::BTreeMap::from([(id, 3)])));
            }
            world.inventories.get_mut(&21).unwrap().set_slot(0, crate::inventory::Stack::with_patch(sword, 1, patch));
            let attacker = world.player_entity_ids[&21];
            let victim = world.player_entity_ids[&22];
            super::attack_other_player(&mut world, 21, 22, attacker, victim, true).unwrap().health_lost
        };
        assert!((hit(true) - hit(false) - 2.0).abs() < 1e-5);
    }

    #[test]
    fn melee_targets_and_damage_events_stay_in_the_same_dimension() {
        use crate::storage::DimensionKey::{Overworld, TheEnd, TheNether};
        let mut world = crate::block_interaction::BlockWorld::new(12);
        for (key, dimension, x) in [(1, TheEnd, 8.0), (2, TheEnd, 9.0), (3, Overworld, 9.0), (4, TheNether, 9.0)] {
            world.set_player_pos(key, (x, 65.0, 8.0)); world.join_vitals(key);
            world.join_inventory(key); world.join_player_entity(key); world.register_broadcast_listener(key);
            world.test_set_player_dimension(key, dimension);
            world.set_player_tracked_chunks(key, &[(0,0)].into_iter().collect());
        }
        let attacker = world.player_entity_ids[&1]; let victim = world.player_entity_ids[&2];
        for key in [3,4] {
            assert_eq!(super::sb_attack_admission(&world, 1, world.player_entity_ids[&key], false), super::AttackAdmission::NoTarget);
            assert!(!world.arrow_can_hit_player(Some(1), key));
        }
        assert_eq!(super::sb_attack_admission(&world, 1, victim, false), super::AttackAdmission::Admitted);
        assert!(super::attack_other_player(&mut world, 1, 2, attacker, victim, true).unwrap().health_lost > 0.0);
        for key in [1,2] {
            assert!(world.take_broadcast(key).iter().any(|(id,_)| *id == CB_DAMAGE_EVENT));
        }
        for key in [3,4] {
            assert!(!world.take_broadcast(key).iter().any(|(id,_)| *id == CB_DAMAGE_EVENT));
            assert_eq!(world.player_vitals(key).unwrap().health,20.0);
        }
        world.test_set_player_dimension(2, TheNether);
        let health = world.player_vitals(2).unwrap().health;
        assert!(super::attack_other_player(&mut world, 1, 2, attacker, victim, true).is_none());
        assert_eq!(world.player_vitals(2).unwrap().health, health, "dimension change between admission and damage must be rechecked");
        assert!(crate::piercing::living_targets(&world, 1).is_empty(), "other dimensions must not use Overworld terrain for spear rays");
    }

    #[test]
    fn admitted_player_melee_routes_damage_to_victim_and_observers() {
        let mut world = crate::block_interaction::BlockWorld::new(12);
        world.get_or_generate(0, 0);
        let (attacker, victim, observer) = (21, 22, 23);
        for (key, x) in [(attacker, 8.0), (victim, 9.0), (observer, 10.0)] {
            world.set_player_pos(key, (x, 65.0, 8.0));
            world.join_vitals(key);
            world.join_inventory(key);
            world.join_player_entity(key);
            world.register_broadcast_listener(key);
            world.set_player_tracked_chunks(key, &[(0, 0)].into_iter().collect());
        }
        let attacker_id = world.player_entity_ids[&attacker];
        let victim_id = world.player_entity_ids[&victim];
        assert_eq!(super::sb_attack_admission(&world, attacker, victim_id, false),
            super::AttackAdmission::Admitted);
        let outcome = super::attack_other_player(&mut world, attacker, victim, attacker_id, victim_id, true)
            .expect("a permitted nearby player attack reaches the player damage pipeline");
        assert!(outcome.health_lost > 0.0);
        assert!(world.player_vitals(victim).unwrap().health < 20.0);
        for key in [attacker, victim, observer] {
            assert!(world.take_broadcast(key).iter().any(|(id, _)| *id == CB_DAMAGE_EVENT),
                "each tracking player should receive the damage event");
        }
        let pending = world.take_damage_events(victim);
        assert_eq!(pending.len(), 1);
        assert!(pending[0].combat_packets_broadcast);
        assert_eq!(pending[0].source.cause_entity, Some(attacker_id as i32));
        assert_eq!(pending[0].source.direct_entity, Some(attacker_id as i32));

        world.apply_game_rule("pvp", Some("false")).unwrap();
        let health = world.player_vitals(victim).unwrap().health;
        assert!(super::attack_other_player(&mut world, attacker, victim, attacker_id, victim_id, true).is_none());
        assert_eq!(world.player_vitals(victim).unwrap().health, health);
        assert!(world.take_damage_events(victim).is_empty());
    }

    #[test]
    fn sword_sweep_hits_nearby_living_targets_but_not_allies_or_distant_players() {
        let mut world = crate::block_interaction::BlockWorld::new(12);
        for (key, name, x, z) in [(1, "Alex", 0.0, 0.0), (2, "Primary", 1.0, 0.0),
            (3, "Nearby", 1.0, 0.8), (4, "Ally", 1.0, -0.8), (5, "Far", 4.0, 0.0)] {
            world.set_player_pos(key, (x, 65.0, z));
            world.register_player_name(key, name);
            world.join_vitals(key);
            world.join_inventory(key);
            world.join_player_entity(key);
            world.register_broadcast_listener(key);
        }
        let mut team = crate::scores::Team::default();
        team.members = vec!["Alex".into(), "Ally".into()];
        world.scoreboard.teams.insert("friends".into(), team);
        let sword = crate::items::item_registry().id_of("iron_sword").unwrap() as u32;
        world.inventories.get_mut(&1).unwrap().set_slot(0, crate::inventory::Stack::of(sword, 1));
        let zombie = crate::entity_types::ENTITY_TYPES.id_of("zombie").unwrap();
        let category = crate::entity_types::ENTITY_TYPES.by_id(zombie).unwrap().category;
        world.mobs.insert(600, crate::mob_spawn::Mob { id: 600, entity_type: zombie as u32,
            category, x: 1.2, y: 65.0, z: 0.3, age: 0 });
        let attacker_id = world.player_entity_ids[&1];
        let primary_id = world.player_entity_ids[&2];
        let hit = super::attack_other_player(&mut world, 1, 2, attacker_id, primary_id, true).unwrap();
        assert!(hit.health_lost > 0.0);
        assert!(world.player_vitals(3).unwrap().health < 20.0, "nearby player took sweep damage");
        assert_eq!(world.player_vitals(4).unwrap().health, 20.0, "allies are excluded even with friendly fire enabled");
        assert_eq!(world.player_vitals(5).unwrap().health, 20.0);
        assert!(world.mob_health(600).unwrap() < 20.0, "nearby zombie took sweep damage");
        assert!(world.mob_ai.brains[&600].kb_z > 0.0, "sweep knockback reaches mob simulation");
        let nearby_health = world.player_vitals(3).unwrap().health;
        world.vitals.get_mut(&3).unwrap().damage_cooldown = 0.0;
        super::perform_sword_sweep(&mut world, 1, attacker_id, primary_id, true, true, false, 1.0, 6.0);
        assert_eq!(world.player_vitals(3).unwrap().health, nearby_health, "sprinting suppresses sweeping");
        world.player_known_movement.insert(1, (1.0, 0.0, 0.0));
        super::perform_sword_sweep(&mut world, 1, attacker_id, primary_id, true, false, false, 1.0, 6.0);
        assert_eq!(world.player_vitals(3).unwrap().health, nearby_health, "fast movement suppresses sweeping");
    }

    #[test]
    fn sweeping_edge_scales_secondary_damage_from_the_held_enchantment() {
        let mut world = crate::block_interaction::BlockWorld::new(12);
        for (key, x, z) in [(1, 0.0, 0.0), (2, 1.0, 0.0), (3, 1.0, 0.8)] {
            world.set_player_pos(key, (x, 65.0, z));
            world.join_vitals(key);
            world.join_inventory(key);
            world.join_player_entity(key);
        }
        let sword = crate::items::item_registry().id_of("iron_sword").unwrap() as u32;
        let enchantment = crate::enchantments::ENCHANTMENTS.id_of("sweeping_edge").unwrap() as u32;
        let mut levels = std::collections::BTreeMap::new();
        levels.insert(enchantment, 3);
        let mut patch = component_core::Patch::default();
        patch.set(component_core::component_ids::ENCHANTMENTS, component_core::Value::Enchantments(levels));
        world.inventories.get_mut(&1).unwrap().set_slot(0, crate::inventory::Stack::with_patch(sword, 1, patch));
        let attacker = world.player_entity_ids[&1];
        let primary = world.player_entity_ids[&2];
        super::attack_other_player(&mut world, 1, 2, attacker, primary, true).unwrap();
        assert!((world.player_vitals(3).unwrap().health - 14.5).abs() < 1e-5,
            "level III is 1 + 3/4 times six attack damage");
    }

    #[test]
    fn player_melee_uses_strength_and_weakness_attributes() {
        let mut world = crate::block_interaction::BlockWorld::new(12);
        let (attacker, victim) = (21, 22);
        for (key, x) in [(attacker, 8.0), (victim, 9.0)] {
            world.set_player_pos(key, (x, 65.0, 8.0));
            world.join_vitals(key);
            world.join_inventory(key);
            world.join_player_entity(key);
        }
        let strength = crate::mob_effects::MOB_EFFECTS.id_of("strength").unwrap() as u32;
        let weakness = crate::mob_effects::MOB_EFFECTS.id_of("weakness").unwrap() as u32;
        let effect = |id, amplifier| crate::mob_effects::ActiveEffect {
            id,
            details: component_core::EffectDetails {
                amplifier, duration: 200, ambient: false, particles: true, icon: true, hidden: None,
            },
        };
        assert_eq!(world.player_attack_damage(attacker), 1.0);
        world.player_active_effects.entry(attacker).or_default().apply(effect(strength, 1));
        assert_eq!(world.player_attack_damage(attacker), 7.0);
        let attacker_id = world.player_entity_ids[&attacker];
        let victim_id = world.player_entity_ids[&victim];
        let scale = world.attack_strength_scale(attacker);
        let expected = crate::damage::total_attack_damage(7.0, 0.0, scale, false);
        let hit = super::attack_other_player(&mut world, attacker, victim, attacker_id, victim_id, true).unwrap();
        assert!((hit.health_lost - expected).abs() < 1e-5);
        world.player_active_effects.get_mut(&attacker).unwrap().remove(strength);
        world.player_active_effects.get_mut(&attacker).unwrap().apply(effect(weakness, 0));
        assert_eq!(world.player_attack_damage(attacker), 0.0);
        let before = world.player_vitals(victim).unwrap();
        let pending = world.take_damage_events(victim).len();
        assert_eq!(pending, 1);
        assert!(super::attack_other_player(&mut world, attacker, victim, attacker_id, victim_id, true).is_none());
        assert_eq!(world.player_vitals(victim).unwrap(), before);
        assert!(world.take_damage_events(victim).is_empty());
        world.player_active_effects.get_mut(&attacker).unwrap().apply(effect(strength, 1));
        assert_eq!(world.player_attack_damage(attacker), 3.0, "strength and weakness stack additively");
        world.player_active_effects.get_mut(&attacker).unwrap().remove(weakness);
        world.player_active_effects.get_mut(&attacker).unwrap().remove(strength);
        assert_eq!(world.player_attack_damage(attacker), 1.0);
    }

    #[test]
    fn melee_weapon_wear_follows_successful_living_hits_and_breaks() {
        for (name, wear, creative_attacker, creative_victim, nearly_broken) in [
            ("iron_sword", 1, false, false, false),
            ("iron_axe", 2, false, false, false),
            ("iron_sword", 0, true, false, false),
            ("iron_sword", 0, false, true, false),
            ("iron_sword", 1, false, false, true),
            ("stick", 0, false, false, false),
        ] {
            let mut world = crate::block_interaction::BlockWorld::new(12);
            let (attacker, victim, observer) = (21, 22, 23);
            for (key, x) in [(attacker, 8.0), (victim, 9.0), (observer, 10.0)] {
                world.set_player_pos(key, (x, 65.0, 8.0));
                world.join_vitals(key);
                world.join_inventory(key);
                world.join_player_entity(key);
                world.register_broadcast_listener(key);
                world.set_player_tracked_chunks(key, &[(0, 0)].into_iter().collect());
            }
            if creative_attacker { world.set_player_game_mode(attacker, crate::vitals::GameMode::Creative); }
            if creative_victim { world.set_player_game_mode(victim, crate::vitals::GameMode::Creative); }
            let item = crate::items::item_registry().id_of(name).unwrap() as u32;
            let fresh = crate::inventory::Stack::of(item, 1);
            let start_damage = if nearly_broken { fresh.max_damage() - 1 } else { 0 };
            let stack = crate::inventory::Stack::damaged(item, 1, start_damage);
            world.inventories.get_mut(&attacker).unwrap().set_slot(0, stack);
            world.inventories.get_mut(&attacker).unwrap().dirty = false;
            let attacker_id = world.player_entity_ids[&attacker];
            let victim_id = world.player_entity_ids[&victim];
            world.set_entity_seen_by(attacker_id, observer, true);
            let hit = super::attack_other_player(&mut world, attacker, victim, attacker_id, victim_id, true);
            assert_eq!(hit.is_some(), !creative_victim, "{name}");
            let fatigue = world.player_vitals(attacker).unwrap().exhaustion;
            let expected_fatigue = if hit.is_some() && !creative_attacker { 0.1 } else { 0.0 };
            assert!((fatigue - expected_fatigue).abs() < 1e-6, "{name}");
            if let Some(outcome) = &hit {
                let stats = &world.player_stats[&attacker];
                let used = stats.value("minecraft:used", &format!("minecraft:{name}"));
                assert_eq!(used, i32::from(name != "stick"), "{name}");
                let dealt = (outcome.health_lost * 10.0 + 0.5).floor() as i32;
                assert_eq!(stats.value("minecraft:custom", "minecraft:damage_dealt"), dealt);
                assert!(!world.take_player_stats_update(attacker).is_empty());
            } else {
                assert!(world.take_player_stats_update(attacker).is_empty());
            }
            let held = world.inventories[&attacker].held();
            assert_eq!(held.is_empty(), nearly_broken, "{name}");
            if !nearly_broken { assert_eq!(held.damage(), start_damage + wear, "{name}"); }
            assert_eq!(world.inventories[&attacker].dirty, wear > 0, "{name}");
            let packets = world.take_broadcast(observer);
            assert_eq!(packets.iter().filter(|(id, _)| *id == CB_SET_EQUIPMENT).count(), usize::from(wear > 0));
            assert_eq!(packets.iter().filter(|(id, payload)| *id == CB_ENTITY_EVENT && payload.last() == Some(&47)).count(), usize::from(nearly_broken));
        }
        let sword = crate::items::item_registry().id_of("iron_sword").unwrap() as u32;
        let mut patch = component_core::Patch::default();
        patch.remove(component_core::component_ids::WEAPON);
        let modified = crate::inventory::Stack::with_patch(sword, 1, patch);
        assert_eq!(modified.builtin_weapon_damage_per_attack(), None);
    }

    #[test]
    fn player_melee_death_sends_kill_packet_and_drops_once_with_death_rule() {
        for show_message in [true, false] {
            let mut world = crate::block_interaction::BlockWorld::new(12);
            world.get_or_generate(0, 0);
            let (attacker, victim, observer) = (21, 22, 23);
            for (key, name, x) in [(attacker, "Alex", 8.0), (victim, "Steve", 9.0), (observer, "Observer", 10.0)] {
                world.set_player_pos(key, (x, 65.0, 8.0));
                world.register_player_name(key, name);
                world.join_vitals(key);
                world.join_inventory(key);
                world.join_player_entity(key);
                world.register_broadcast_listener(key);
                world.set_player_tracked_chunks(key, &[(0, 0)].into_iter().collect());
            }
            if !show_message {
                world.apply_game_rule("show_death_messages", Some("false")).unwrap();
            }
            let stone = crate::items::item_registry().id_of("stone").unwrap() as u32;
            world.inventories.get_mut(&victim).unwrap().set_slot(0, crate::inventory::Stack::of(stone, 2));
            world.vitals.get_mut(&victim).unwrap().health = 0.1;
            let attacker_id = world.player_entity_ids[&attacker];
            let victim_id = world.player_entity_ids[&victim];
            assert_eq!(super::sb_attack_admission(&world, attacker, victim_id, false), super::AttackAdmission::Admitted);
            assert!(super::attack_other_player(&mut world, attacker, victim, attacker_id, victim_id, true).unwrap().died);
            super::queue_damage_events_for_world(&mut world);
            let expected = if show_message { "Steve was slain by Alex" } else { "" };
            for key in [attacker, victim, observer] {
                let packets = world.take_broadcast(key);
                let kills: Vec<_> = packets.iter().filter(|(id, _)| *id == crate::game_packets_data::CB_PLAYER_COMBAT_KILL).collect();
                assert_eq!(kills.len(), usize::from(key == victim));
                if key == victim {
                    assert_eq!(kills[0].1, crate::game_packets_extra::encode_player_combat_kill(victim_id, expected));
                }
                assert_eq!(packets.iter().filter(|(id, _)| *id == CB_SYSTEM_CHAT).count(), usize::from(show_message));
            }
            assert!(world.inventories[&victim].slot(0).is_empty());
            assert_eq!(world.dropped_items.len(), 1);
            assert_eq!(world.dropped_items.values().next().unwrap().stack.count, 2);
            super::queue_damage_events_for_world(&mut world);
            assert_eq!(world.dropped_items.len(), 1);
            assert!(world.take_broadcast(victim).is_empty());
        }
    }

    #[test]
    fn lethal_increment_during_damage_cooldown_still_finishes_death() {
        let mut world = crate::block_interaction::BlockWorld::new(12);
        let victim = 22;
        world.set_player_pos(victim, (8.0, 65.0, 8.0));
        world.register_player_name(victim, "Steve");
        world.join_vitals(victim).health = 2.0;
        world.join_inventory(victim);
        world.join_player_entity(victim);
        world.register_broadcast_listener(victim);
        let stone = crate::items::item_registry().id_of("stone").unwrap() as u32;
        world.inventories.get_mut(&victim).unwrap().set_slot(0, crate::inventory::Stack::of(stone, 1));
        let source = crate::damage::DamageSource::of_type("generic");
        assert!(!world.hurt_player(victim, 1.0, &source).unwrap().died);
        super::queue_damage_events_for_world(&mut world);
        world.take_broadcast(victim);
        let outcome = world.hurt_player(victim, 3.0, &source).unwrap();
        assert!(!outcome.took_full_damage && outcome.died);
        super::queue_damage_events_for_world(&mut world);
        let packets = world.take_broadcast(victim);
        assert_eq!(packets.iter().filter(|(id, _)| *id == crate::game_packets_data::CB_PLAYER_COMBAT_KILL).count(), 1);
        assert!(world.inventories[&victim].slot(0).is_empty());
        assert_eq!(world.dropped_items.len(), 1);
    }

    #[test]
    fn sb_attack_admission_obeys_vanilla_check_order() {
        // Exercise the same admission function used by the packet handler.
        let mut world = crate::block_interaction::BlockWorld::new(11);
        world.get_or_generate(0, 0);
        let attacker = 0x70;
        let observer = 0x71;
        for key in [attacker, observer] {
            world.set_player_pos(key, (8.0, 65.0, 8.0));
            world.join_vitals(key);
            world.join_player_entity(key);
            world.register_broadcast_listener(key);
            world.set_player_tracked_chunks(key, &[(0, 0)].into_iter().collect());
        }
        world.join_inventory(attacker).set_slot(0, crate::inventory::Stack::of(1, 1));
        let zombie_type = crate::entity_types::ENTITY_TYPES.id_of("zombie").unwrap() as u32;
        let category = crate::entity_types::ENTITY_TYPES
            .by_id(zombie_type as usize)
            .unwrap()
            .category;
        let spawn_zombie = |world: &mut crate::block_interaction::BlockWorld, x: f64| {
            world.mobs.insert(
                700,
                crate::mob_spawn::Mob {
                    id: 700,
                    entity_type: zombie_type,
                    category,
                    x,
                    y: 65.0,
                    z: 8.0,
                    age: 0,
                },
            );
        };

        // 1. Out of range: silent, no damage, no swing, no broadcast.
        spawn_zombie(&mut world, 20.0);
        assert_eq!(super::sb_attack_admission(&world, attacker, 700, false), super::AttackAdmission::OutOfRange);
        assert_eq!(world.mob_health(700), Some(crate::mob_spawn::max_health("zombie")));
        let _ = world.take_broadcast(observer);

        // 2. In range: admitted, damage lands, and the observer sees the
        //    damage event through the shared broadcast step.
        spawn_zombie(&mut world, 9.0);
        assert_eq!(super::sb_attack_admission(&world, attacker, 700, false), super::AttackAdmission::Admitted);
        let source = crate::damage::DamageSource::of_type("player_attack");
        let hit = world.hurt_mob(700, 4.0, &source).expect("admitted hit lands");
        assert!(!hit.died);
        assert!(world.mob_health(700).unwrap() < crate::mob_spawn::max_health("zombie"));

        // 3. Invalid entity: a dropped item must be rejected with the
        //    disconnect class, never damaged.
        let stone = crate::block_interaction::item_id_of("stone").unwrap() as u32;
        world.dropped_items.insert(
            701,
            crate::inventory::DroppedItem::new(701, (9.0, 65.0, 8.0), stone, 1),
        );
        assert_eq!(
            super::sb_attack_admission(&world, attacker, 701, false),
            super::AttackAdmission::InvalidEntity
        );
        assert_eq!(
            super::sb_attack_admission(&world, attacker, 701, true),
            super::AttackAdmission::PiercingWeapon,
            "piercing returns before invalid-entity disconnect"
        );
        world.dropped_items.get_mut(&701).unwrap().pos.0 = 30.0;
        for piercing in [false, true] {
            assert_eq!(
                super::sb_attack_admission(&world, attacker, 701, piercing),
                super::AttackAdmission::OutOfRange,
                "range is checked before both piercing and invalid-entity handling"
            );
        }

        // 4. Unknown id: the `target == null` silent return.
        assert_eq!(
            super::sb_attack_admission(&world, attacker, 999_999, false),
            super::AttackAdmission::NoTarget
        );
    }

    #[test]
    fn death_drop_is_spawned_once_for_victim_and_observer() {
        let mut world = crate::block_interaction::BlockWorld::new(42);
        world.get_or_generate(0, 0);
        for key in [1, 2] {
            world.set_player_pos(key, (8.0, 65.0, 8.0));
            world.join_vitals(key);
            world.join_player_entity(key);
            world.register_broadcast_listener(key);
            world.set_player_tracked_chunks(key, &[(0, 0)].into_iter().collect());
        }
        let stone = crate::block_interaction::item_id_of("stone").unwrap() as u32;
        world.join_inventory(1).set_slot(0, crate::inventory::Stack::of(stone, 7));
        let source = crate::damage::DamageSource::of_type("generic");
        assert!(world.hurt_player(1, 1000.0, &source).unwrap().died);

        apply_world_simulation_step(&mut world, &Default::default());
        let drop_id = *world.dropped_items.keys().next().expect("death dropped an item");
        for key in [1, 2] {
            let count = world.take_broadcast(key).iter().filter(|(id, payload)| {
                if *id != CB_ADD_ENTITY { return false; }
                let mut offset = 0;
                p::read_varint(payload, &mut offset) == drop_id
            }).count();
            assert_eq!(count, 1, "each watcher sees exactly one spawn for the death drop");
        }
    }
}
