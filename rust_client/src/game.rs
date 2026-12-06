//! C4 game session (E54): the glue between the windowed renderer, the input
//! system, C2's vanilla player physics and the live 26.3 connection.
//!
//! Layout:
//!  * [`GameSession`] owns the local player state (C2 [`PlayerPhysics`] +
//!    yaw/pitch + keyboard state) and ticks it at a fixed 20 TPS, exactly the
//!    server's tick rate. Eye height 1.62 (vanilla standing eye offset).
//!  * [`spawn_net_thread`] drives a background tokio runtime that reports
//!    position/rotation only when the vanilla `LocalPlayer.sendPosition`
//!    rules require it, and folds late-arriving CB 46 chunk payloads into the shared world —
//!    the client-side half of multi-chunk streaming. (rust_server currently
//!    sends exactly one chunk per batch; the server-side send-more surface is
//!    an S-task and deliberately untouched here so the frozen L1/L6 byte
//!    surfaces and the chunk SHA-256 pin stay valid.)
//!
//! Vanilla input mapping (decompiled evidence, `work/jadx-out/sources`:
//! `net.minecraft.client.player.KeyboardInput`): W = forward, S = back,
//! A = strafe left (+1), D = strafe right (-1); forward is +Z at yaw 0 and
//! yaw increases turning right (0 = south/+Z, 90 = west/-X). `physics::tick`
//! already implements the matching `move_relative` rotation.
//!
//! Mouse-look: yaw += dx * sensitivity, pitch += dy * sensitivity clamped to
//! ±90°, pitch positive = looking down (vanilla `xRot` sign convention).

use crate::client::{decode_respawn_spawn_info, CommonSpawnInfo, GameEvent, GameMode, LiveClient, PlayerAbilities};
use crate::packet_ids::*;
use crate::physics::{self, PlayerPhysics, Vec3};
use crate::world::{
    decode_add_entity, decode_block_update, decode_forget_level_chunk,
    decode_level_chunk_with_light_at, decode_light_update, decode_move_entity_pos, decode_remove_entities,
    decode_teleport_entity_pos, EntityTable, World,
};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub(crate) static INPUT_TRACE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn trace_input_event(event: &str, details: std::fmt::Arguments<'_>) {
    if std::env::var_os("MC_INPUT_TRACE").is_none() { return; }
    let seq = INPUT_TRACE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let epoch_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    eprintln!("[MC_INPUT_TRACE] seq={seq} epoch_ms={epoch_ms} event={event} {details}");
}

#[cfg(test)]
mod entity_target_session_tests {
    use super::*;
    use crate::renderer::picking::{PickResult, TargetResult};
    use crate::world::ClientEntity;

    fn active_session(world: World) -> GameSession {
        let mut session = GameSession::new(world, Vec3::new(0.5, 64.0, 0.5));
        session.yaw = 0.0;
        session.pitch = 0.0;
        session.reset_net_baseline();
        {
            let mut net = session.net.lock().unwrap();
            net.begin_connection_generation(42);
            net.local_player_entity_id = Some(7);
        }
        session
    }

    fn player_kind() -> u32 {
        159 // pinned 26.3 EntityTypeIds: player
    }

    fn stone_world() -> World {
        use crate::world::{ChunkData, SectionData};
        let mut world = World::new();
        world.insert_chunk(ChunkData {
            x: 0, z: 0, min_y: -64,
            sections: (0..24).map(|_| SectionData { blocks: vec![0; 4096], biomes: vec![0; 64] }).collect(),
            heightmaps: Vec::new(), sky_light: Vec::new(), block_light: Vec::new(),
            sky_y_mask: 0, block_y_mask: 0, empty_sky_y_mask: 0, empty_block_y_mask: 0,
        });
        let stone = crate::native_block_states::default_state_for_block("stone").unwrap();
        assert!(world.set_block(0, 65, 1, stone));
        world
    }

    #[test]
    fn production_target_pick_uses_entity_table_positions_and_ignores_local_entity() {
        let session = active_session(World::new());
        {
            let mut entities = session.entities.lock().unwrap();
            entities.insert(ClientEntity { id: 7, kind: player_kind(), x: 0.5, y: 64.0, z: 0.5 });
            entities.insert(ClientEntity { id: 9, kind: player_kind(), x: 0.5, y: 64.0, z: 2.5 });
        }
        assert!(matches!(session.pick_target(1.0), TargetResult::Entity(hit) if hit.entity_id == 9));
        session.entities.lock().unwrap().remove(&[9]);
        assert!(matches!(session.pick_target(1.0), TargetResult::Miss));
        session.entities.lock().unwrap().insert(ClientEntity { id: 10, kind: player_kind(), x: 4.5, y: 64.0, z: 2.5 });
        assert!(matches!(session.pick_target(1.0), TargetResult::Miss), "off-axis remote entity is not a target");
    }

    #[test]
    fn production_target_pick_keeps_a_block_in_front_of_an_entity() {
        let session = active_session(stone_world());
        session.entities.lock().unwrap().insert(ClientEntity { id: 9, kind: player_kind(), x: 0.5, y: 64.0, z: 3.0 });
        assert!(matches!(session.pick_target(1.0), TargetResult::Block(PickResult::Exact(hit)) if hit.block == [0, 65, 1]));
    }

    #[test]
    fn target_pick_marks_unknown_local_identity_and_poisoned_entity_table_uncertain() {
        let unknown_id = active_session(stone_world());
        unknown_id.net.lock().unwrap().local_player_entity_id = None;
        assert!(matches!(unknown_id.pick_target(1.0), TargetResult::UncertainBlock(PickResult::Exact(_))));

        let poisoned = active_session(stone_world());
        let entities = poisoned.entities.clone();
        let _ = std::thread::spawn(move || {
            let _guard = entities.lock().unwrap();
            panic!("poison entity table for CPU check");
        }).join();
        assert!(matches!(poisoned.pick_target(1.0), TargetResult::UncertainBlock(PickResult::Exact(_))));
    }
}

/// Degrees of turn per pixel of mouse motion. Bounded simplification of
/// vanilla's `(0.6 * sens + 0.2)^3 * 8` curve at the default sensitivity
/// (~0.15 deg/px at the sweet spot); not evidence-pinned, documented.
pub const MOUSE_SENSITIVITY: f32 = 0.15;
/// Vanilla standing eye height above the feet (27.3 `Player` eye offset,
/// unchanged in 26.3; decompiled `Entity.getEyeHeight`).


/// Keyboard + accumulated mouse state for the current frame/tick.
#[derive(Debug, Default, Clone)]
pub struct InputState {
    pub forward: bool,
    pub back: bool,
    pub left: bool,
    pub right: bool,
    pub jump: bool,
    pub sneak: bool,
    pub sprint: bool,
    /// Accumulated mouse deltas since the last drain (pixels).
    pub mouse_dx: f64,
    pub mouse_dy: f64,
}

impl InputState {
    /// Drain the accumulated mouse deltas (call once per render frame).
    pub fn drain_mouse(&mut self) -> (f64, f64) {
        let d = (self.mouse_dx, self.mouse_dy);
        self.mouse_dx = 0.0;
        self.mouse_dy = 0.0;
        d
    }
    /// Drop pending look input. Used on a cursor-grab transition, where the OS's
    /// own cursor repositioning would otherwise be read as mouse-look.
    pub fn clear_mouse(&mut self) {
        self.mouse_dx = 0.0;
        self.mouse_dy = 0.0;
    }
    pub fn clear_keys(&mut self) {
        *self = InputState::default();
    }
}

/// The position/rotation snapshot the net thread reports to the server.
#[derive(Debug, Clone, Copy)]
pub struct NetSnapshot {
    pub pos: (f64, f64, f64),
    pub yaw: f32,
    pub pitch: f32,
    pub on_ground: bool,
}

/// The authoritative values from 26.3 `ClientboundSetExperiencePacket`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExperienceState {
    pub progress: f32,
    pub level: i32,
    pub total_experience: i32,
}

/// Connection-scoped survival values supplied by the authoritative server.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurvivalStatusState {
    pub health: f32,
    pub food: i32,
    pub saturation: f32,
    pub air: i32,
    pub armor: f32,
    pub armor_base: f32,
    pub max_health: f32,
    pub max_health_base: f32,
}
impl Default for SurvivalStatusState {
    fn default() -> Self { Self { health: 20.0, food: 20, saturation: 5.0, air: 300, armor: 0.0, armor_base: 0.0, max_health: 20.0, max_health_base: 20.0 } }
}

/// Native 26.3 CB 106: float health, VarInt food, float saturation.
pub fn decode_set_health(payload: &[u8]) -> Option<(f32, i32, f32)> {
    if payload.len() < 6 { return None; }
    let health = f32::from_be_bytes(payload[0..4].try_into().ok()?);
    let mut c = component_core::Cursor::new(payload, 4);
    let food = c.varint().ok()? as i32;
    let saturation = f32::from_be_bytes(payload.get(c.pos..c.pos.checked_add(4)?)?.try_into().ok()?);
    if c.pos + 4 != payload.len() || !health.is_finite() || !saturation.is_finite() { return None; }
    Some((health, food, saturation))
}

/// Native 26.3 CB 101 metadata: entity VarInt, entries (index byte, serializer
/// VarInt, value), terminated by 0xff. Entity air is metadata index 1, INT serializer 1.
pub fn decode_local_air_metadata(payload: &[u8], local_entity_id: i32) -> Option<i32> {
    let mut c = component_core::Cursor::new(payload, 0);
    if c.varint().ok()? as i32 != local_entity_id { return None; }
    let mut found = None;
    loop {
        let index = *payload.get(c.pos)?; c.pos += 1;
        if index == 0xff { break; }
        let serializer = c.varint().ok()?;
        if index == 0 && serializer == 0 { c.pos += 1; }
        else if index == 1 && serializer == 1 {
            found = Some(c.varint().ok()? as i32);
            // Values after this entry are unrelated metadata and may use
            // serializers with custom codecs; the target value is complete.
            return found;
        } else {
            return None; // Unknown serializer sizes cannot be skipped safely.
        }
    }
    (c.pos == payload.len()).then_some(found).flatten()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MovementSpeedAttribute {
    pub value: crate::physics::AttributeValue,
    pub effective_without_sprint: f64,
    pub sprint_modifier: Option<f64>,
}

#[cfg(test)]
mod statistics_state_tests {
    use super::*;
    #[test]
    fn statistics_request_deltas_and_generation_lifecycle_use_the_real_outbox() {
        let mut state = NetState::default();
        assert!(!state.request_statistics());
        state.begin_connection_generation(81);
        assert!(state.request_statistics());
        assert_eq!(state.drain_outbox(), vec![(SB_CLIENT_COMMAND, vec![1])]);
        let mut packet = Vec::new();
        for v in [1, 2, 1007, 7] { component_core::varint(&mut packet, v); }
        state.update_statistics(80, &packet);
        assert_eq!(state.statistics().value(2, 1007), 0);
        state.update_statistics(81, &packet);
        assert_eq!(state.statistics().value(2, 1007), 7);
        state.apply_respawn_data_to_keep(81, 0);
        assert_eq!(state.statistics().value(2, 1007), 7, "respawn keeps the same StatsCounter");
        state.clear_connection_generation(80);
        assert_eq!(state.statistics().value(2, 1007), 7);
        state.begin_connection_generation(82);
        state.update_statistics(81, &packet);
        assert_eq!(state.statistics().value(2, 1007), 0, "late old-session deltas cannot leak");
        state.clear_connection_generation(82);
        assert!(!state.request_statistics());
    }

    #[test]
    fn death_state_tracks_context_and_clears_on_respawn() {
        let mut state = NetState::default();
        state.begin_connection_generation(7);
        state.local_player_entity_id = Some(42);
        assert!(!state.is_dead());
        state.mark_dead("");
        assert!(state.is_dead());
        let packet = [42, 8, 0, 5, b's', b'l', b'a', b'i', b'n'];
        state.apply_combat_kill_packet(6, &packet);
        assert_eq!(state.death_message(), "");
        state.apply_combat_kill_packet(7, &packet);
        assert_eq!(state.death_message(), "slain");
        state.mark_dead("");
        assert_eq!(state.death_message(), "slain");
        state.apply_combat_kill_packet(7, &[41, 8, 0, 0]);
        assert_eq!(state.death_message(), "slain");
        state.apply_combat_kill_packet(7, &[42, 8, 0, 0, 0]);
        assert_eq!(state.death_message(), "slain");
        state.apply_combat_kill_packet(7, &[42, 8, 0, 0]);
        assert_eq!(state.death_message(), "");
        // Respawn clears the death state.
        state.clear_death();
        assert!(!state.is_dead());
        assert_eq!(state.death_message(), "");
        // A stale generation cannot resurrect a cleared death state.
        state.mark_dead("YOU DIED");
        state.clear_connection_generation(7);
        assert!(!state.is_dead(), "disconnect clears the death state");
    }

    #[test]
    fn cooldowns_count_down_and_expire_with_generation_guard() {
        let mut state = NetState::default();
        state.begin_connection_generation(90);
        state.update_cooldown(90, "minecraft:food".to_string(), 10);
        assert_eq!(state.cooldown_remaining("minecraft:food"), Some(10.0));
        assert_eq!(state.use_cooldown_group(), "minecraft:food");
        state.decrement_cooldowns();
        state.decrement_cooldowns();
        assert_eq!(state.cooldown_remaining("minecraft:food"), Some(8.0));
        // Ten decrements leave the group expired.
        for _ in 0..8 { state.decrement_cooldowns(); }
        assert_eq!(state.cooldown_remaining("minecraft:food"), None);
        // Stale generation cannot mutate or leak cooldowns.
        state.update_cooldown(89, "minecraft:stale".to_string(), 5);
        assert_eq!(state.cooldown_remaining("minecraft:stale"), None);
        // Zero duration clears the group.
        state.update_cooldown(90, "minecraft:food".to_string(), 3);
        state.update_cooldown(90, "minecraft:food".to_string(), 0);
        assert_eq!(state.cooldown_remaining("minecraft:food"), None);
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DecodedLocalAttributes {
    pub armor: Option<crate::physics::AttributeValue>,
    pub max_health: Option<crate::physics::AttributeValue>,
    pub movement_speed: Option<MovementSpeedAttribute>,
    pub gravity: Option<crate::physics::AttributeValue>,
    pub jump_strength: Option<crate::physics::AttributeValue>,
    pub sneaking_speed: Option<crate::physics::AttributeValue>,
    pub step_height: Option<crate::physics::AttributeValue>,
    pub camera_distance: Option<crate::physics::AttributeValue>,
    pub block_interaction_range: Option<crate::physics::AttributeValue>,
    pub scale: Option<crate::physics::AttributeValue>,
}

/// Decode native CB 134 local-player snapshots. IDs are protocol-777 raw
/// attribute registry IDs from the native 26.3 registry census.
pub fn decode_local_survival_attributes(payload: &[u8], local_id: i32) -> Option<DecodedLocalAttributes> {
    let mut c = component_core::Cursor::new(payload, 0);
    if c.varint().ok()? as i32 != local_id { return None; }
    let count = c.varint().ok()?;
    if count > 128 { return None; }
    let mut decoded = DecodedLocalAttributes::default();
    for _ in 0..count {
        let id = c.varint().ok()?;
        let base = f64::from_be_bytes(payload.get(c.pos..c.pos.checked_add(8)?)?.try_into().ok()?); c.pos += 8;
        let n = c.varint().ok()?;
        if n > 256 { return None; }
        let mut modifiers: Vec<(String, f64, u32)> = Vec::new();
        for _ in 0..n {
            let len = c.varint().ok()? as usize;
            let end = c.pos.checked_add(len)?;
            let modifier_id = std::str::from_utf8(payload.get(c.pos..end)?).ok()?.to_owned();
            c.pos = end;
            let amount = f64::from_be_bytes(payload.get(c.pos..c.pos.checked_add(8)?)?.try_into().ok()?); c.pos += 8;
            let operation = c.varint().ok()?;
            if operation > 2 { return None; }
            modifiers.push((modifier_id, amount, operation));
        }
        let (min, max) = match id {
            8 => (0.0, 64.0),       // block_interaction_range
            1 => (0.0, 30.0),       // armor
            18 => (-1.0, 1.0),      // gravity
            19 => (0.0, 32.0),      // jump_strength
            23 => (1.0, 1024.0),    // max_health
            26 => (0.0, 1024.0),    // movement_speed
            31 => (0.0, 1.0),       // sneaking_speed
            33 => (0.0, 10.0),      // step_height
            11 => (0.0, 32.0),      // camera_distance
            30 => (0.0625, 16.0),   // scale
            _ => continue,
        };
        // Native AttributeInstance retains the raw base and calculates all
        // modifiers from it; only getValue() applies RangedAttribute sanitizing.
        let effective = calculate_attribute_value(base, &modifiers, false);
        let value = crate::physics::AttributeValue { base, effective: sanitize_native_attribute(effective, min, max) };
        match id {
            8 => decoded.block_interaction_range = Some(value),
            1 => decoded.armor = Some(value),
            18 => decoded.gravity = Some(value),
            19 => decoded.jump_strength = Some(value),
            23 => decoded.max_health = Some(value),
            26 => {
                let without_sprint = calculate_attribute_value(base, &modifiers, true);
                let sprint_modifier = modifiers.iter().find_map(|(modifier_id, amount, operation)|
                    (modifier_id == "minecraft:sprinting" && *operation == 2).then_some(*amount));
                decoded.movement_speed = Some(MovementSpeedAttribute {
                    value,
                    effective_without_sprint: sanitize_native_attribute(without_sprint, min, max),
                    sprint_modifier,
                });
            }
            31 => decoded.sneaking_speed = Some(value),
            33 => decoded.step_height = Some(value),
            11 => decoded.camera_distance = Some(value),
            30 => decoded.scale = Some(value),
            _ => {}
        }
    }
    (c.pos == payload.len()).then_some(decoded)
}

/// Native AttributeInstance.calculateValue: add values, apply each base
/// modifier to the post-add value, then apply each total modifier in order.
fn calculate_attribute_value(base: f64, modifiers: &[(String, f64, u32)], skip_sprint: bool) -> f64 {
    let mut value = base;
    for (id, amount, op) in modifiers {
        if *op == 0 && !(skip_sprint && id == "minecraft:sprinting") { value += amount; }
    }
    let post_add = value;
    for (id, amount, op) in modifiers {
        if *op == 1 && !(skip_sprint && id == "minecraft:sprinting") { value += post_add * amount; }
    }
    for (id, amount, op) in modifiers {
        if *op == 2 && !(skip_sprint && id == "minecraft:sprinting") { value *= 1.0 + amount; }
    }
    value
}

fn sanitize_native_attribute(value: f64, min: f64, max: f64) -> f64 {
    if value.is_nan() { min } else { value.clamp(min, max) }
}

/// Respawn packet's trailing byte is `dataToKeep`; native mask bits are
/// KEEP_ATTRIBUTE_MODIFIERS=1 and KEEP_ENTITY_DATA=2.
pub fn decode_respawn_data_to_keep(payload: &[u8]) -> Option<u8> {
    decode_respawn_spawn_info(payload).map(|(_, flags)| flags)
}

/// Decode the 26.3 `ClientboundSetExperiencePacket` body (packet ID removed).
/// Native wire order is `[f32 progress][VarInt level][VarInt total XP]`.
pub fn decode_set_experience(payload: &[u8]) -> Option<ExperienceState> {
    let progress = f32::from_be_bytes(payload.get(..4)?.try_into().ok()?);
    let mut cursor = component_core::Cursor::new(payload, 4);
    let level = cursor.varint().ok()? as i32;
    let total_experience = cursor.varint().ok()? as i32;
    if cursor.pos != payload.len() {
        return None;
    }
    Some(ExperienceState { progress, level, total_experience })
}

/// Position/rotation state the session publishes for the net thread
/// (opaque: read through `snapshot`, written only by `GameSession`), plus the
/// E68 serverbound outbox (hotbar selection / container clicks).
pub struct NetState {
    snapshot: Option<NetSnapshot>,
    snapshot_revision: u64,
    teleport_revision: u64,
    outbox: std::collections::VecDeque<(u32, Vec<u8>)>,
    pending_player_position: Option<crate::client::PlayerPosition>,
    pending_player_velocity: Option<[f64; 3]>,
    pending_explosion_impulse: [f64; 3],
    connection_generation: Option<u64>,
    experience: Option<ExperienceState>,
    survival_status: SurvivalStatusState,
    movement_attributes: crate::physics::PlayerMovementAttributes,
    camera_distance: crate::physics::AttributeValue,
    block_interaction_range: crate::physics::AttributeValue,
    scale: crate::physics::AttributeValue,
    statistics: crate::statistics::StatisticsCounter,
    maps: crate::maps::MapState,
    audio_commands: std::collections::VecDeque<crate::audio::SoundCommand>,
    local_player_entity_id: Option<i32>,
    level_load: crate::level_loading::LevelLoadTracker,
    last_death_location: Option<(String, (i32, i32, i32))>,
    cooldown_ticks: std::collections::HashMap<String, u32>,
    use_cooldown_group: String,
    /// True while the local player is dead and awaiting a respawn/title choice.
    dead: bool,
    /// Death context text shown on the death screen.
    death_message: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PlayerModeState {
    pub game_mode: Option<GameMode>,
    pub abilities: Option<PlayerAbilities>,
    reset_jump_input: bool,
}

impl PlayerModeState {
    fn apply(&mut self, event: GameEvent) {
        match event {
            GameEvent::GameModeChanged(mode) => {
                self.game_mode = Some(mode);
                let mut abilities = self.abilities.unwrap_or_default();
                abilities.apply_game_mode(mode);
                self.abilities = Some(abilities);
            }
            GameEvent::PlayerAbilities(abilities) => self.abilities = Some(abilities),
            _ => {}
        }
    }

    fn rebuild_abilities_for_respawn(&mut self) {
        // Native constructs fresh defaults, then MultiPlayerGameMode.adjustPlayer
        // applies the current game mode. It does not wait for a later CB 65.
        let mut abilities = PlayerAbilities::default();
        if let Some(mode) = self.game_mode {
            abilities.apply_game_mode(mode);
        }
        self.abilities = Some(abilities);
        self.reset_jump_input = true;
    }

    fn apply_respawn_spawn_info(&mut self, payload: &[u8]) -> Option<u8> {
        let (mode, flags) = decode_respawn_spawn_info(payload)?;
        self.game_mode = Some(mode);
        self.rebuild_abilities_for_respawn();
        Some(flags)
    }
}

/// The live game session: player physics + look angles + input + shared world.
pub struct GameSession {
    pub world: Arc<Mutex<World>>,
    pub player: PlayerPhysics,
    pub yaw: f32,
    pub pitch: f32,
    pub camera_type: CameraType,
    previous_position: Vec3,
    previous_yaw: f32,
    previous_pitch: f32,
    eye_height_old: f64,
    eye_height_current: f64,
    pub input: InputState,
    /// Selected hotbar slot (0..8) for the HUD.
    pub selected_slot: usize,
    net: Arc<Mutex<NetState>>,
    pub world_dirty: Arc<AtomicBool>,
    /// C4-3 (E61): entities received on the wire (CB 2 / 73 / 50 / 115).
    pub entities: Arc<Mutex<EntityTable>>,
    /// C4-3: entity positions changed -> append the entity geometry on the
    /// next throttled remesh (the block geometry itself is unchanged).
    pub entities_dirty: Arc<AtomicBool>,
    /// E68: inventory + open container window, fed by CB 19/21/96/56/18.
    pub inventory: Arc<Mutex<crate::inventory::InventoryState>>,
    /// E69: the block being broken (CB 6 `block_destruction` broadcasts).
    pub mining: Arc<Mutex<crate::mining::MiningState>>,
    /// Decoded inbound chat history shared with the net thread and HUD.
    pub chat: Arc<Mutex<crate::chat::ChatHistory>>,
    /// Server game mode and abilities, shared with inbound packets and UI gates.
    pub player_mode: Arc<Mutex<PlayerModeState>>,
    pub ticks: u64,
    audio: crate::audio::AudioEngine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CameraType { #[default] FirstPerson, ThirdPersonBack, ThirdPersonFront }

/// Session tick rate: vanilla is 20 TPS and rust_server's game loop ticks at
/// 20 TPS, so the client integrates physics at the same fixed rate.
pub const SESSION_TPS: u64 = 20;
/// Milliseconds per tick (1000 / 20).
pub const TICK_MS: u64 = 1000 / SESSION_TPS;

impl Default for NetState {
    fn default() -> Self {
        NetState {
            snapshot: None,
            snapshot_revision: 0,
            teleport_revision: 0,
            outbox: std::collections::VecDeque::new(),
            pending_player_position: None,
            pending_player_velocity: None,
            pending_explosion_impulse: [0.0; 3],
            connection_generation: None,
            experience: None,
            survival_status: SurvivalStatusState::default(),
            movement_attributes: crate::physics::PlayerMovementAttributes::default(),
            camera_distance: crate::physics::AttributeValue { base: 4.0, effective: 4.0 },
            block_interaction_range: crate::physics::AttributeValue { base: 4.5, effective: 4.5 },
            scale: crate::physics::AttributeValue { base: 1.0, effective: 1.0 },
            statistics: Default::default(),
            maps: Default::default(),
            audio_commands: std::collections::VecDeque::new(),
            local_player_entity_id: None,
            level_load: Default::default(),
            last_death_location: None,
            cooldown_ticks: Default::default(),
            use_cooldown_group: String::new(),
            dead: false,
            death_message: String::new(),
        }
    }
}

impl NetState {
    fn begin_connection_generation(&mut self, generation: u64) {
        self.connection_generation = Some(generation);
        self.pending_player_velocity = None;
        self.pending_explosion_impulse = [0.0; 3];
        self.level_load.reset(generation);
        self.last_death_location = None;
        self.statistics = Default::default();
        self.maps.clear();
        self.audio_commands.clear();
        self.audio_commands.push_back(crate::audio::SoundCommand::Stop { category: None, event: None });
        self.experience = None;
        self.survival_status = SurvivalStatusState::default();
        self.movement_attributes = crate::physics::PlayerMovementAttributes::default();
        self.camera_distance = crate::physics::AttributeValue { base: 4.0, effective: 4.0 };
        self.block_interaction_range = crate::physics::AttributeValue { base: 4.5, effective: 4.5 };
        self.scale = crate::physics::AttributeValue { base: 1.0, effective: 1.0 };
        self.cooldown_ticks.clear();
        self.use_cooldown_group.clear();
        self.clear_death();
    }

    fn update_experience(&mut self, generation: u64, experience: ExperienceState) {
        if self.connection_generation == Some(generation) {
            self.experience = Some(experience);
        }
    }

    fn update_cooldown(&mut self, generation: u64, group: String, ticks: u32) {
        if self.connection_generation == Some(generation) {
            if ticks == 0 {
                self.cooldown_ticks.remove(&group);
            } else {
                self.cooldown_ticks.insert(group.clone(), ticks);
                self.use_cooldown_group = group;
            }
        }
    }

    /// Decrement every active cooldown by one tick and drop expired groups.
    pub fn decrement_cooldowns(&mut self) {
        self.cooldown_ticks.retain(|_, remaining| {
            *remaining = remaining.saturating_sub(1);
            *remaining > 0
        });
    }

    /// Remaining ticks for a cooldown group.
    pub fn cooldown_remaining(&self, group: &str) -> Option<f32> {
        self.cooldown_ticks.get(group).copied().map(|r| r as f32)
    }

    /// Name of the most recently broadcast cooldown group.
    pub fn use_cooldown_group(&self) -> &str {
        &self.use_cooldown_group
    }

    pub fn clear_cooldown_group(&mut self, group: &str) {
        self.cooldown_ticks.remove(group);
    }

    /// Mark the local player dead, retaining any already received kill message.
    pub fn mark_dead(&mut self, message: &str) {
        self.dead = true;
        if self.death_message.is_empty() {
            self.death_message = message.to_owned();
        }
    }

    /// Clear the death state after a respawn or a connection change.
    pub fn clear_death(&mut self) {
        self.dead = false;
        self.death_message.clear();
    }

    pub fn is_dead(&self) -> bool {
        self.dead
    }

    pub fn death_message(&self) -> &str {
        &self.death_message
    }

    fn apply_combat_kill_packet(&mut self, generation: u64, payload: &[u8]) {
        if self.connection_generation != Some(generation) { return; }
        let Some((player, message)) = crate::chat::decode_player_combat_kill(payload) else { return };
        if self.local_player_entity_id == Some(player) {
            self.dead = true;
            self.death_message = message;
        }
    }

    /// Current dimension key from the level-load tracker.
    pub fn dimension_key(&self) -> Option<&str> {
        self.level_load.dimension().map(|dimension| dimension.dimension_key.as_str())
    }

    pub fn last_death_location(&self) -> Option<(&str, (i32, i32, i32))> {
        self.last_death_location.as_ref().map(|(dimension, pos)| (dimension.as_str(), *pos))
    }

    fn clear_connection_generation(&mut self, generation: u64) {
        if self.connection_generation == Some(generation) {
            self.connection_generation = None;
            self.pending_player_velocity = None;
            self.pending_explosion_impulse = [0.0; 3];
            self.level_load.disconnect(generation);
            self.last_death_location = None;
            self.statistics = Default::default();
        self.maps.clear();
            self.audio_commands.clear();
            self.audio_commands.push_back(crate::audio::SoundCommand::Stop { category: None, event: None });
            self.experience = None;
            self.survival_status = SurvivalStatusState::default();
            self.movement_attributes = crate::physics::PlayerMovementAttributes::default();
            self.camera_distance = crate::physics::AttributeValue { base: 4.0, effective: 4.0 };
            self.block_interaction_range = crate::physics::AttributeValue { base: 4.5, effective: 4.5 };
            self.scale = crate::physics::AttributeValue { base: 1.0, effective: 1.0 };
            self.cooldown_ticks.clear();
            self.use_cooldown_group.clear();
            self.clear_death();
        }
    }

    fn begin_level_load_epoch(&mut self, generation: u64, spawn: CommonSpawnInfo) -> Option<bool> {
        if self.connection_generation != Some(generation) { return None; }
        let changed_dimension = self.level_load.dimension().is_some_and(|current| {
            current.holder_id != spawn.dimension.holder_id
                || current.dimension_key != spawn.dimension.dimension_key
        });
        self.last_death_location = spawn.last_death;
        // A queued acknowledgement belongs to the previous load epoch.
        self.outbox.retain(|(id, _)| *id != SB_PLAYER_LOADED);
        self.level_load.begin_epoch(generation, spawn.dimension, crate::level_loading::monotonic_millis());
        Some(changed_dimension)
    }

    fn level_chunks_load_start(&mut self, generation: u64) -> bool {
        let Some(epoch) = self.level_load.current_epoch(generation) else { return false };
        self.level_load.loading_packets_received(generation, epoch)
    }

    pub(crate) fn level_render_target(
        &mut self,
        section: crate::level_loading::SectionPos,
    ) -> Option<crate::level_loading::RenderTarget> {
        let generation = self.connection_generation?;
        self.level_load.render_target(generation, section)
    }

    pub(crate) fn level_section_compiled(&mut self, target: crate::level_loading::RenderTarget) -> bool {
        self.level_load.compiled_camera_section(target)
    }

    fn tick_level_load(
        &mut self,
        now_ms: u64,
        camera_block_y: i32,
        camera_section: Option<crate::level_loading::SectionPos>,
        spectator: bool,
        alive: bool,
    ) -> bool {
        let Some(generation) = self.connection_generation else { return false };
        self.level_load.tick(generation, now_ms, camera_block_y, camera_section, spectator, alive);
        let Some(epoch) = self.level_load.ready_epoch(generation) else { return false };
        if self.outbox.len() >= 64 { return false; }
        self.outbox.push_back((SB_PLAYER_LOADED, Vec::new()));
        self.level_load.acknowledge(generation, epoch)
    }

    /// Latest authoritative experience packet for the active connection.
    pub fn experience(&self) -> Option<ExperienceState> {
        self.experience
    }

    pub fn statistics(&self) -> crate::statistics::StatisticsCounter { self.statistics.clone() }
    pub fn has_active_connection(&self) -> bool { self.connection_generation.is_some() }
    pub fn request_statistics(&mut self) -> bool {
        if !self.has_active_connection() || self.outbox.len() >= 64 { return false; }
        self.queue(SB_CLIENT_COMMAND, vec![1]); // REQUEST_STATS ordinal
        true
    }
    fn update_statistics(&mut self, generation: u64, payload: &[u8]) {
        if self.connection_generation == Some(generation) { self.statistics.apply_packet(payload); }
    }

    pub fn map(&self, id: u32) -> Option<&crate::maps::ClientMap> { self.maps.get(id) }
    fn update_map(&mut self, generation: u64, payload: &[u8]) {
        if self.connection_generation == Some(generation) { let _ = self.maps.apply_packet(payload); }
    }

    pub fn survival_status(&self) -> SurvivalStatusState { self.survival_status }
    pub fn block_interaction_range(&self) -> f64 { self.block_interaction_range.effective }
    pub fn movement_attributes(&self) -> crate::physics::PlayerMovementAttributes { self.movement_attributes }
    fn update_local_attributes(&mut self, generation: u64, decoded: DecodedLocalAttributes) {
        if self.connection_generation != Some(generation) { return; }
        let mut status = self.survival_status;
        let mut movement = self.movement_attributes;
        if let Some(value) = decoded.armor {
            status.armor_base = value.base as f32;
            status.armor = value.effective as f32;
        }
        if let Some(value) = decoded.max_health {
            status.max_health_base = value.base as f32;
            status.max_health = value.effective as f32;
        }
        if let Some(value) = decoded.movement_speed {
            movement.movement_speed = value.value;
            movement.movement_speed_without_sprint = value.effective_without_sprint;
            movement.sprint_modifier = value.sprint_modifier;
        }
        if let Some(value) = decoded.gravity { movement.gravity = value; }
        if let Some(value) = decoded.jump_strength { movement.jump_strength = value; }
        if let Some(value) = decoded.sneaking_speed { movement.sneaking_speed = value; }
        if let Some(value) = decoded.step_height { movement.step_height = value; }
        if let Some(value) = decoded.camera_distance { self.camera_distance = value; }
        if let Some(value) = decoded.block_interaction_range { self.block_interaction_range = value; }
        if let Some(value) = decoded.scale { self.scale = value; }
        self.survival_status = status;
        self.movement_attributes = movement;
    }
    fn update_health_packet(&mut self, generation: u64, payload: &[u8]) {
        if self.connection_generation != Some(generation) { return; }
        if let Some((health, food, saturation)) = decode_set_health(payload) {
            self.survival_status.health = health;
            self.survival_status.food = food;
            self.survival_status.saturation = saturation;
        }
    }
    fn update_air(&mut self, generation: u64, air: i32) {
        if self.connection_generation == Some(generation) { self.survival_status.air = air; }
    }
    fn apply_respawn_data_to_keep(&mut self, generation: u64, flags: u8) {
        if self.connection_generation != Some(generation) { return; }
        // ClientPacketListener.handleRespawn copies non-default entity metadata
        // for bit 2 and all attribute values for bit 1. Food/saturation and XP
        // are not copied there, so they reset with the newly constructed player.
        if flags & 0x02 == 0 {
            self.survival_status.health = 20.0;
            self.survival_status.air = 300;
        }
        self.survival_status.food = 20;
        self.survival_status.saturation = 5.0;
        if flags & 0x01 == 0 {
            // Native assignBaseValues copies the prior base while omitting its
            // modifiers. Keep both facts so HUD values fall back to that base.
            self.survival_status.armor = sanitize_native_attribute(self.survival_status.armor_base as f64, 0.0, 30.0) as f32;
            self.survival_status.max_health = sanitize_native_attribute(self.survival_status.max_health_base as f64, 1.0, 1024.0) as f32;
            self.movement_attributes.restore_base_values();
            self.camera_distance.effective = sanitize_native_attribute(self.camera_distance.base, 0.0, 32.0);
            self.block_interaction_range.effective = sanitize_native_attribute(self.block_interaction_range.base, 0.0, 64.0);
            self.scale.effective = sanitize_native_attribute(self.scale.base, 0.0625, 16.0);
        }
        self.experience = None;
    }

    /// The latest published snapshot, if any.
    pub fn snapshot(&self) -> Option<NetSnapshot> {
        self.snapshot
    }

    /// Publish the latest position/rotation without dropping the outbox.
    pub fn publish(&mut self, snap: NetSnapshot) {
        self.snapshot = Some(snap);
        self.snapshot_revision = self.snapshot_revision.wrapping_add(1);
    }

    /// Install the initial pose before the network thread starts. This is the
    /// comparison baseline, not a client tick and therefore sends no packet.
    fn seed(&mut self, snap: NetSnapshot) {
        self.snapshot = Some(snap);
        self.snapshot_revision = 0;
    }

    /// Queue one serverbound game packet for the net thread.
    pub fn queue(&mut self, id: u32, payload: Vec<u8>) {
        // A dead connection must not grow the queue without bound.
        if self.outbox.len() < 64 {
            self.outbox.push_back((id, payload));
        }
    }

    /// Drain queued packets (called by the net thread once per report tick).
    pub fn drain_outbox(&mut self) -> Vec<(u32, Vec<u8>)> {
        self.outbox.drain(..).collect()
    }

    fn queue_audio(&mut self, generation: u64, command: crate::audio::SoundCommand) -> bool {
        if self.connection_generation != Some(generation) { return false; }
        self.audio_commands.push_back(command);
        true
    }

    fn queue_player_velocity(&mut self, generation: u64, entity_id: u32, velocity: [f64; 3]) {
        if self.connection_generation == Some(generation) && self.local_player_entity_id == Some(entity_id as i32) {
            // A set-motion packet replaces the previous velocity, including
            // any earlier explosion impulse in the same render interval.
            self.pending_player_velocity = Some(velocity);
            self.pending_explosion_impulse = [0.0; 3];
        }
    }

    fn apply_entity_motion_packet(&mut self, generation: u64, payload: &[u8]) {
        if let Some((entity_id, velocity)) = crate::world::decode_entity_motion(payload) {
            self.queue_player_velocity(generation, entity_id, velocity);
        }
    }

    fn drain_audio(&mut self) -> Vec<crate::audio::SoundCommand> {
        self.audio_commands.drain(..).collect()
    }

    fn take_pending_player_position(&mut self) -> Option<crate::client::PlayerPosition> {
        self.pending_player_position.take()
    }
}

#[cfg(test)]
mod level_load_packet_tests {
    use super::*;

    #[test]
    fn last_death_location_tracks_spawn_epoch_and_connection_generation() {
        let mut state = NetState::default();
        state.begin_connection_generation(17);
        let spawn = CommonSpawnInfo {
            game_mode: GameMode::Survival,
            dimension: crate::level_loading::SpawnDimension { holder_id: 0,
                dimension_key: "minecraft:overworld".into(), min_y: Some(-64), height: Some(384) },
            is_flat: false, sea_level: 63,
            last_death: Some(("minecraft:the_nether".into(), (-12, 65, 23))),
        };
        assert!(state.begin_level_load_epoch(17, spawn.clone()).is_some());
        assert_eq!(state.last_death_location(), Some(("minecraft:the_nether", (-12, 65, 23))));
        assert!(state.begin_level_load_epoch(18, CommonSpawnInfo { last_death: None, ..spawn }).is_none());
        assert_eq!(state.last_death_location(), Some(("minecraft:the_nether", (-12, 65, 23))));
        state.clear_connection_generation(17);
        assert_eq!(state.last_death_location(), None);
    }

    #[test]
    fn loaded_ack_is_queued_once_after_current_camera_mesh_upload() {
        let mut state = NetState::default();
        state.begin_connection_generation(17);
        let spawn = CommonSpawnInfo {
            game_mode: GameMode::Survival,
            dimension: crate::level_loading::SpawnDimension {
                holder_id: 0,
                dimension_key: "minecraft:overworld".into(),
                min_y: Some(-64),
                height: Some(384),
            },
            is_flat: false,
            sea_level: 64,
            last_death: None,
        };
        state.begin_level_load_epoch(17, spawn).unwrap();
        assert!(state.level_chunks_load_start(17));
        let section = crate::level_loading::SectionPos { x: -1, y: 4, z: 2 };
        let target = state.level_render_target(section).unwrap();

        let now = crate::level_loading::monotonic_millis();
        assert!(!state.tick_level_load(now, 64, Some(section), false, true));
        assert!(state.level_section_compiled(target));
        assert!(state.tick_level_load(now, 64, Some(section), false, true));
        assert!(!state.tick_level_load(now, 64, Some(section), false, true));
        assert_eq!(state.drain_outbox(), vec![(SB_PLAYER_LOADED, Vec::new())]);
    }

    #[test]
    fn full_outbox_delays_but_does_not_lose_level_load_ack() {
        let mut state = NetState::default();
        state.begin_connection_generation(18);
        state.begin_level_load_epoch(18, CommonSpawnInfo {
            game_mode: GameMode::Survival,
            dimension: crate::level_loading::SpawnDimension {
                holder_id: 0,
                dimension_key: "minecraft:overworld".into(),
                min_y: Some(-64),
                height: Some(384),
            },
            is_flat: false,
            sea_level: 64,
            last_death: None,
        }).unwrap();
        assert!(state.level_chunks_load_start(18));
        let section = crate::level_loading::SectionPos { x: 0, y: 4, z: 0 };
        let target = state.level_render_target(section).unwrap();
        assert!(state.level_section_compiled(target));
        for _ in 0..64 { state.queue(1, Vec::new()); }
        let now = crate::level_loading::monotonic_millis();
        assert!(!state.tick_level_load(now, 64, Some(section), false, true));
        state.drain_outbox();
        assert!(state.tick_level_load(now, 64, Some(section), false, true));
        assert_eq!(state.drain_outbox(), vec![(SB_PLAYER_LOADED, Vec::new())]);
    }

    #[test]
    fn new_same_dimension_epoch_discards_an_unsent_old_ack() {
        let mut state = NetState::default();
        state.begin_connection_generation(19);
        let dimension = crate::level_loading::SpawnDimension {
            holder_id: 0,
            dimension_key: "minecraft:overworld".into(),
            min_y: Some(-64),
            height: Some(384),
        };
        state.begin_level_load_epoch(19, CommonSpawnInfo {
            game_mode: GameMode::Survival,
            dimension: dimension.clone(),
            is_flat: false,
            sea_level: 64,
            last_death: None,
        }).unwrap();
        assert!(state.level_chunks_load_start(19));
        let now = crate::level_loading::monotonic_millis();
        assert!(state.tick_level_load(now, 64, None, true, true));

        assert_eq!(state.begin_level_load_epoch(19, CommonSpawnInfo {
            game_mode: GameMode::Survival,
            dimension,
            is_flat: false,
            sea_level: 64,
            last_death: None,
        }), Some(false), "same dimension still starts a fresh respawn epoch");
        assert!(state.drain_outbox().is_empty(), "the previous epoch's queued ack must not escape");
        assert!(state.level_chunks_load_start(19));
    }
}

impl GameSession {
    /// Create a session over `world`, spawning the player at `spawn`.
    /// Returns the session plus the shared net state + world-dirty flag the
    /// net thread and the renderer communicate through.
    pub fn new(world: World, spawn: Vec3) -> Self {
        let net = Arc::new(Mutex::new(NetState::default()));
        let dirty = Arc::new(AtomicBool::new(true)); // first frame must mesh
        let mut session = GameSession {
            world: Arc::new(Mutex::new(world)),
            player: PlayerPhysics::new(spawn),
            yaw: 0.0,
            // Spawn looking down. Vanilla pitch is POSITIVE-down (xRot: +90
            // = straight down, -90 = straight up — see the view_dir pin), so
            // +35 tilts the view onto the terrain below the fall path.
            pitch: 35.0,
            camera_type: CameraType::FirstPerson,
            previous_position: spawn,
            previous_yaw: 0.0,
            previous_pitch: 35.0,
            eye_height_old: 1.62,
            eye_height_current: 1.62,
            input: InputState::default(),
            selected_slot: 0,
            net,
            world_dirty: dirty,
            entities: Arc::new(Mutex::new(EntityTable::default())),
            entities_dirty: Arc::new(AtomicBool::new(false)),
            inventory: Arc::new(Mutex::new(crate::inventory::InventoryState::default())),
            mining: Arc::new(Mutex::new(crate::mining::MiningState::default())),
            chat: Arc::new(Mutex::new(crate::chat::ChatHistory::default())),
            player_mode: Arc::new(Mutex::new(PlayerModeState::default())),
            ticks: 0,
            audio: crate::audio::AudioEngine::default(),
        };
        session.reset_net_baseline();
        session
    }

    pub fn set_initial_player_state(
        &self,
        game_mode: Option<GameMode>,
        abilities: Option<PlayerAbilities>,
    ) {
        let mut state = self.player_mode.lock().unwrap();
        state.game_mode = game_mode;
        state.abilities = match (game_mode, abilities) {
            (Some(mode), None) => {
                let mut abilities = PlayerAbilities::default();
                abilities.apply_game_mode(mode);
                Some(abilities)
            }
            (_, abilities) => abilities,
        };
    }

    pub fn is_creative_mode(&self) -> bool {
        self.player_mode.lock().unwrap().game_mode == Some(GameMode::Creative)
    }

    pub fn shows_survival_hud(&self) -> bool {
        self.player_mode
            .lock()
            .unwrap()
            .game_mode
            .is_some_and(GameMode::shows_survival_hud)
    }

    #[cfg(test)]
    fn apply_player_mode_event(&self, event: GameEvent) {
        self.player_mode.lock().unwrap().apply(event);
    }

    /// Refresh the pre-thread report baseline after applying the server's
    /// authoritative login pose.
    pub fn reset_net_baseline(&mut self) {
        self.previous_position = self.player.position;
        self.previous_yaw = self.yaw;
        self.previous_pitch = self.pitch;
        let snapshot = NetSnapshot {
            pos: (
                self.player.position.x,
                self.player.position.y,
                self.player.position.z,
            ),
            yaw: self.yaw,
            pitch: self.pitch,
            on_ground: self.player.on_ground,
        };
        self.net.lock().unwrap().seed(snapshot);
    }

    pub fn net_state(&self) -> Arc<Mutex<NetState>> {
        self.net.clone()
    }

    /// The local entity id for this live connection generation. A stale or
    /// unavailable id is deliberately absent so conservative entity guards fail closed.
    pub fn local_player_entity_id(&self) -> Option<u32> {
        let net = self.net.lock().ok()?;
        if net.connection_generation.is_none() {
            return None;
        }
        u32::try_from(net.local_player_entity_id?).ok()
    }

    /// Queue one serverbound game packet (E68: SB 47 / SB 17 / SB 18).
    pub fn queue_packet(&self, id: u32, payload: Vec<u8>) {
        if let Ok(mut net) = self.net.lock() {
            net.queue(id, payload);
        }
    }

    pub fn set_audio_master_volume(&mut self, value: f32) {
        self.audio.set_master_volume(value);
    }

    /// Apply mouse motion (pixels) to yaw/pitch. Called per render frame,
    /// not per tick (vanilla applies look per frame too).
    pub fn apply_mouse(&mut self, dx: f64, dy: f64) {
        self.apply_mouse_with_sensitivity(dx, dy, 0.5);
    }

    pub fn apply_mouse_with_sensitivity(&mut self, dx: f64, dy: f64, sensitivity: f32) {
        let scale = crate::renderer::options::mouse_sensitivity_degrees_per_pixel(sensitivity);
        self.yaw += (dx as f32) * scale;
        self.pitch = (self.pitch + (dy as f32) * scale).clamp(-90.0, 90.0);
    }

    /// Vanilla look direction from yaw/pitch (decompiled
    /// `Entity.getViewVector(1.0)` / `calculateViewVector`):
    /// x = -sin(yaw)*cos(pitch), y = -sin(pitch), z = cos(yaw)*cos(pitch).
    pub fn view_dir(&self) -> [f32; 3] {
        component_core::minecraft_math::view_vector(self.pitch, self.yaw).map(|v| v as f32)
    }

    /// Entity.getEyePosition interpolates feet, then adds the current pose's
    /// eye height. Camera eye-height smoothing and detached views are separate.
    pub fn interaction_eye_position(&self, partial_tick: f32) -> [f64; 3] {
        let t = f64::from(partial_tick);
        let lerp = |a: f64, b: f64| a + (b - a) * t;
        let scale = self.net.lock().map(|net| net.scale.effective as f32).unwrap_or(1.0);
        let eye_height = f64::from((self.player.eye_height() as f32) * scale);
        [lerp(self.previous_position.x, self.player.position.x),
            lerp(self.previous_position.y, self.player.position.y) + eye_height,
            lerp(self.previous_position.z, self.player.position.z)]
    }

    pub fn block_interaction_range(&self) -> f64 {
        self.net.lock().map(|net| net.block_interaction_range()).unwrap_or(4.5)
    }

    pub fn block_pick_segment(&self, partial_tick: f32) -> ([f64; 3], [f64; 3]) {
        let pitch = if partial_tick == 1.0 { self.pitch }
            else { self.previous_pitch + partial_tick * (self.pitch - self.previous_pitch) };
        let yaw = if partial_tick == 1.0 { self.yaw }
            else { component_core::minecraft_math::rot_lerp(partial_tick, self.previous_yaw, self.yaw) };
        let direction = component_core::minecraft_math::view_vector(pitch, yaw);
        let origin = self.interaction_eye_position(partial_tick);
        let range = self.block_interaction_range();
        (origin, std::array::from_fn(|i| origin[i] + direction[i] * range))
    }

    pub fn pick_block(&self, partial_tick: f32) -> crate::renderer::picking::PickResult {
        let (from, to) = self.block_pick_segment(partial_tick);
        let Ok(world) = self.world.lock() else { return crate::renderer::picking::PickResult::Miss };
        let Ok(cache) = crate::renderer::picking::PickCache::embedded() else { return crate::renderer::picking::PickResult::Miss };
        crate::renderer::picking::pick(cache, from, to, |x, y, z| world.block(x, y, z))
    }

    /// Pick the nearest entity or block using the ordinary default entity
    /// reach. Entity bounds are generic client proxies; held-item ATTACK_RANGE
    /// components and per-type native shapes are not yet mirrored here.
    pub fn pick_target(&self, partial_tick: f32) -> crate::renderer::picking::TargetResult {
        use crate::renderer::picking::{PickResult, TargetResult};
        let block = self.pick_block(partial_tick);
        // An approximate block row has no trustworthy hit distance, so keep it
        // as an occluder rather than allowing an entity behind it to win.
        if matches!(block, PickResult::LegacyApproximate { .. }) {
            return TargetResult::Block(block);
        }
        let local_id = match self.local_player_entity_id() {
            Some(id) => id,
            None => return match block {
                PickResult::Miss => TargetResult::Miss,
                _ => TargetResult::UncertainBlock(block),
            },
        };
        let block_range = self.block_interaction_range();
        let entity_range = 3.0; // Native default ENTITY_INTERACTION_RANGE.
        if !block_range.is_finite() || block_range <= 0.0 {
            return match block {
                PickResult::Miss => TargetResult::Miss,
                _ => TargetResult::UncertainBlock(block),
            };
        }
        let (from, block_to) = self.block_pick_segment(partial_tick);
        let direction: [f64; 3] = std::array::from_fn(|i| (block_to[i] - from[i]) / block_range);
        let max_range = block_range.max(entity_range);
        let to = std::array::from_fn(|i| from[i] + direction[i] * max_range);
        let entities = match self.entities.lock() {
            Ok(entities) => entities.entities.values().copied().collect::<Vec<_>>(),
            Err(_) => return match block {
                PickResult::Miss => TargetResult::Miss,
                _ => TargetResult::UncertainBlock(block),
            },
        };
        let entity_hit = crate::renderer::picking::pick_entity(from, to, entities, local_id, entity_range);
        crate::renderer::picking::choose_target(block, entity_hit, from)
    }

    /// One fixed 20 TPS physics tick: map keys to vanilla
    /// forward/strafe input, sprint = Ctrl+W, integrate C2 physics against
    /// the shared world, publish the net snapshot.
    pub fn tick(&mut self) {
        self.previous_position = self.player.position;
        self.previous_yaw = self.yaw;
        self.previous_pitch = self.pitch;
        let (
            pending_position,
            pending_velocity,
            explosion_impulse,
            teleport_revision,
            movement_attributes,
            audio_commands,
            local_player_entity_id,
        ) = {
            let mut net = self.net.lock().unwrap();
            (
                net.take_pending_player_position(),
                net.pending_player_velocity.take(),
                std::mem::take(&mut net.pending_explosion_impulse),
                net.teleport_revision,
                net.movement_attributes(),
                net.drain_audio(),
                net.local_player_entity_id,
            )
        };
        self.player.attributes = movement_attributes;
        let (game_mode, abilities, spectator_flight_sync, reset_jump_input) = {
            let mut state = self.player_mode.lock().unwrap();
            let mut abilities = state.abilities.unwrap_or_default();
            let mut sync = false;
            let reset_jump_input = state.reset_jump_input || state.abilities.is_none();
            state.reset_jump_input = false;
            if state.game_mode == Some(GameMode::Spectator) && abilities.may_fly() && !abilities.flying() {
                abilities.set_flying(true);
                state.abilities = Some(abilities);
                sync = true;
            }
            (state.game_mode, state.abilities.unwrap_or(abilities), sync.then_some(abilities), reset_jump_input)
        };
        if reset_jump_input {
            self.player.jump_trigger_time = 0;
            self.player.jump_was_held = self.input.jump;
        }
        self.player.abilities = abilities;
        self.player.no_physics = game_mode == Some(GameMode::Spectator);
        if let Some(abilities) = spectator_flight_sync {
            self.queue_packet(SB_PLAYER_ABILITIES, abilities.encode_serverbound());
        }
        if let Some(position) = pending_position {
            let before_pos = (self.player.position.x, self.player.position.y, self.player.position.z);
            let before_velocity = (self.player.velocity.x, self.player.velocity.y, self.player.velocity.z);
            let before_rotation = (self.yaw, self.pitch);
            let before_on_ground = self.player.on_ground;
            self.player.position = Vec3::new(position.pos.0, position.pos.1, position.pos.2);
            self.previous_position = self.player.position;
            self.player.velocity = Vec3::new(
                position.velocity.0,
                position.velocity.1,
                position.velocity.2,
            );
            self.player.on_ground = false;
            self.yaw = position.yaw;
            self.pitch = position.pitch.clamp(-90.0, 90.0);
            self.previous_yaw = self.yaw;
            self.previous_pitch = self.pitch;
            trace_input_event("server_position_apply", format_args!(
                "tick={} revision={teleport_revision} pos={before_pos:?}->{:?} velocity={before_velocity:?}->{:?} rotation={before_rotation:?}->{:?} on_ground={before_on_ground}->false",
                self.ticks,
                (self.player.position.x, self.player.position.y, self.player.position.z),
                (self.player.velocity.x, self.player.velocity.y, self.player.velocity.z),
                (self.yaw, self.pitch),
            ));
        }
        if let Some(velocity) = pending_velocity {
            self.player.velocity = Vec3::new(velocity[0], velocity[1], velocity[2]);
        }
        self.player.velocity.x += explosion_impulse[0];
        self.player.velocity.y += explosion_impulse[1];
        self.player.velocity.z += explosion_impulse[2];
        let forward = (self.input.forward as i32 - self.input.back as i32) as f32;
        let strafe = (self.input.left as i32 - self.input.right as i32) as f32;
        self.player.sprinting = self.input.sprint && forward > 0.0;
        let jump_edge = self.input.jump && !self.player.jump_was_held;
        if self.player.jump_trigger_time > 0 {
            self.player.jump_trigger_time -= 1;
        }
        let mut toggled_flight = false;
        if self.player.abilities.may_fly() && game_mode != Some(GameMode::Spectator) && jump_edge {
            if self.player.jump_trigger_time > 0 {
                let mut abilities = self.player.abilities;
                abilities.set_flying(!abilities.flying());
                self.player.abilities = abilities;
                self.player_mode.lock().unwrap().abilities = Some(abilities);
                self.queue_packet(SB_PLAYER_ABILITIES, abilities.encode_serverbound());
                toggled_flight = true;
                if abilities.flying() && self.player.on_ground {
                    self.player.jump_for_flight_transition(self.yaw);
                }
                self.player.jump_trigger_time = 0;
            } else {
                self.player.jump_trigger_time = 7;
            }
        }
        let trace_input = std::env::var_os("MC_INPUT_TRACE").is_some();
        let before_physics = trace_input.then(|| (
            (self.player.position.x, self.player.position.y, self.player.position.z),
            (self.player.velocity.x, self.player.velocity.y, self.player.velocity.z),
            self.player.on_ground,
        ));
        let jump_for_physics = self.input.jump && !(toggled_flight && !self.player.abilities.flying());
        let held = (self.input.forward, self.input.back, self.input.left, self.input.right,
            self.input.jump, self.input.sneak, self.input.sprint);
        let world = self.world.lock().unwrap();
        physics::tick(
            &mut self.player,
            &world,
            forward,
            strafe,
            self.yaw,
            self.pitch,
            jump_for_physics,
            self.input.sneak,
        );
        // A flight toggle consumes Native's jump edge even when the ordinary
        // ground-jump path is suppressed on the same tick.
        self.player.jump_was_held = self.input.jump;
        drop(world);
        let local_player_position = [
            self.player.position.x,
            self.player.position.y,
            self.player.position.z,
        ];
        let listener = [
            local_player_position[0],
            local_player_position[1] + self.player.eye_height(),
            local_player_position[2],
        ];
        let entities = self.entities.lock().unwrap().entities.clone();
        self.audio
            .update_listener(listener, local_player_position, self.yaw, &entities, local_player_entity_id);
        for command in audio_commands {
            self.audio.consume(
                command,
                listener,
                local_player_position,
                self.yaw,
                &entities,
                local_player_entity_id,
            );
        }
        if self.player.flying()
            && self.player.on_ground
            && self.player.abilities.may_fly()
            && game_mode != Some(GameMode::Spectator)
        {
            // Native LocalPlayer exits flight immediately on landing and
            // synchronizes the flying bit through onUpdateAbilities.
            let mut abilities = self.player.abilities;
            abilities.set_flying(false);
            self.player.abilities = abilities;
            self.player_mode.lock().unwrap().abilities = Some(abilities);
            self.queue_packet(SB_PLAYER_ABILITIES, abilities.encode_serverbound());
        }
        if let Some((before_pos, before_velocity, before_on_ground)) = before_physics {
            let after_pos = (self.player.position.x, self.player.position.y, self.player.position.z);
            let after_velocity = (self.player.velocity.x, self.player.velocity.y, self.player.velocity.z);
            let after_on_ground = self.player.on_ground;
            if held.0 || held.1 || held.2 || held.3 || held.4 || held.5 || held.6
                || before_pos != after_pos
                || before_velocity != after_velocity
                || before_on_ground != after_on_ground
            {
                trace_input_event("local_physics_tick", format_args!(
                    "tick={} held=[forward={},back={},left={},right={},jump={},sneak={},sprint={}] pos={before_pos:?}->{after_pos:?} velocity={before_velocity:?}->{after_velocity:?} on_ground={before_on_ground}->{after_on_ground} rotation=({}, {})",
                    self.ticks, held.0, held.1, held.2, held.3, held.4, held.5, held.6, self.yaw, self.pitch,
                ));
            }
        }
        let snap = NetSnapshot {
            pos: (
                self.player.position.x,
                self.player.position.y,
                self.player.position.z,
            ),
            yaw: self.yaw,
            pitch: self.pitch,
            on_ground: self.player.on_ground,
        };
        let mut net = self.net.lock().unwrap();
        // A teleport can arrive while physics is integrating this tick. Drop
        // that stale pose; the pending server position is applied next tick.
        if net.teleport_revision == teleport_revision {
            net.publish(snap);
        }
        drop(net);
        let load_state = {
            let net = self.net.lock().unwrap();
            (net.survival_status.health > 0.0, net.connection_generation.is_some())
        };
        self.tick_camera_eye_height();
        if load_state.1 {
            let eye = if self.camera_type == CameraType::FirstPerson {
                self.camera_pose(1.0, None).0
            } else {
                let world = self.world.lock().unwrap();
                self.camera_pose(1.0, Some(&world)).0
            };
            let section = crate::level_loading::SectionPos::from_camera_block(
                f64::from(eye[0]), f64::from(eye[1]), f64::from(eye[2]),
            );
            let camera_block_y = eye[1].floor() as i32;
            let spectator = self.player_mode.lock().unwrap().game_mode == Some(GameMode::Spectator);
            self.net.lock().unwrap().tick_level_load(
                crate::level_loading::monotonic_millis(), camera_block_y, section, spectator, load_state.0,
            );
        }
        self.ticks += 1;
    }

    /// The FPS camera for the renderer: eye at feet + the **pose** eye height
    /// (1.62 standing / 1.27 crouching / 0.4 swimming, `Avatar.POSES`),
    /// looking along the view direction. `frame.rs`'s `Camera` is eye/target
    /// based, so the target is eye + dir.
    pub fn camera_eye_target(&self) -> ([f32; 3], [f32; 3]) {
        self.camera_pose(1.0, None)
    }

    pub fn cycle_camera_type(&mut self) {
        self.camera_type = match self.camera_type {
            CameraType::FirstPerson => CameraType::ThirdPersonBack,
            CameraType::ThirdPersonBack => CameraType::ThirdPersonFront,
            CameraType::ThirdPersonFront => CameraType::FirstPerson,
        };
    }

    /// Advance Native Camera.tick's half-step eye-height smoothing per 20 TPS client tick.
    fn tick_camera_eye_height(&mut self) {
        self.eye_height_old = self.eye_height_current;
        let scale = self.net.lock().map(|net| net.scale.effective as f32).unwrap_or(1.0);
        let target = f64::from((self.player.eye_height() as f32) * scale);
        self.eye_height_current += (target - self.eye_height_current) * 0.5;
    }

    pub fn camera_pose(&self, partial_tick: f32, world: Option<&World>) -> ([f32; 3], [f32; 3]) {
        let t = partial_tick.clamp(0.0, 1.0) as f64;
        let lerp = |a: f64, b: f64| a + (b-a)*t;
        let pos = [lerp(self.previous_position.x, self.player.position.x),
            lerp(self.previous_position.y, self.player.position.y),
            lerp(self.previous_position.z, self.player.position.z)];
        let scale = self.net.lock().map(|net| net.scale.effective as f32).unwrap_or(1.0);
        let eye_h = lerp(self.eye_height_old, self.eye_height_current);
        let mut eye = [pos[0], pos[1] + eye_h, pos[2]];
        let mut view_yaw = self.yaw;
        let mut view_pitch = self.pitch;
        if self.camera_type == CameraType::ThirdPersonFront {
            view_yaw = (view_yaw + 180.0).rem_euclid(360.0);
            view_pitch = -view_pitch;
        }
        let direction = view_vector(view_yaw, view_pitch);
        if self.camera_type != CameraType::FirstPerson {
            let camera_distance = self.net.lock().map(|net| net.camera_distance.effective as f32).unwrap_or(4.0);
            let requested = f64::from(camera_distance * scale);
            let distance = world.map(|w| crate::renderer::visual_shapes::clip_distance(w, eye, direction.map(f64::from), requested))
                .unwrap_or(requested);
            eye = [eye[0] - direction[0] as f64 * distance,
                eye[1] - direction[1] as f64 * distance,
                eye[2] - direction[2] as f64 * distance];
        }
        let target = [eye[0] as f32 + direction[0], eye[1] as f32 + direction[1], eye[2] as f32 + direction[2]];
        (eye.map(|value| value as f32), target)
    }
}

#[cfg(test)]
mod map_connection_tests {
    use super::*;
    #[test]
    fn map_updates_are_scoped_to_the_active_connection() {
        let mut net = NetState::default();
        net.begin_connection_generation(10);
        // Server wire form: map 4, locked scale 1, one off-map marker and one pixel.
        let payload = [4, 1, 1, 1, 1, 6, 127, 253, 4, 0, 1, 1, 8, 9, 1, 42];
        net.update_map(9, &payload);
        assert!(net.map(4).is_none());
        net.update_map(10, &payload);
        let map = net.map(4).unwrap();
        assert_eq!(map.colors[9 * 128 + 8], 42);
        assert_eq!((map.decorations[0].kind, map.decorations[0].y), (6, -3));
        net.begin_connection_generation(11);
        assert!(net.map(4).is_none());
        net.update_map(10, &payload);
        assert!(net.map(4).is_none());
        net.update_map(11, &payload);
        net.clear_connection_generation(11);
        assert!(net.map(4).is_none());
    }
}

#[cfg(test)]
mod interaction_range_tests {
    use super::*;
    fn packet(base: f64, modifiers: &[(f64, u32)]) -> Vec<u8> {
        let mut b = Vec::new();
        for v in [7, 1, 8] { component_core::varint(&mut b, v); }
        b.extend_from_slice(&base.to_be_bytes());
        component_core::varint(&mut b, modifiers.len() as u32);
        for (i, (amount, operation)) in modifiers.iter().enumerate() {
            let id = format!("test:range_{i}");
            component_core::varint(&mut b, id.len() as u32); b.extend_from_slice(id.as_bytes());
            b.extend_from_slice(&amount.to_be_bytes()); component_core::varint(&mut b, *operation);
        }
        b
    }
    #[test]
    fn native_range_wire_modifiers_respawn_and_generation_are_consumed() {
        let native: serde_json::Value = serde_json::from_str(include_str!("../../component_core/data/interaction_math_26_3.json")).unwrap();
        assert_eq!(native["block_interaction_range"], serde_json::json!({"id":8,"default":4.5,"min":0.0,"max":64.0}));
        let body = packet(4.5, &[(1.5, 0), (0.5, 1), (1.0, 2)]);
        let mut state = NetState::default(); state.begin_connection_generation(90);
        state.update_local_attributes(89, decode_local_survival_attributes(&body, 7).unwrap());
        assert_eq!(state.block_interaction_range(), 4.5);
        state.update_local_attributes(90, decode_local_survival_attributes(&body, 7).unwrap());
        assert_eq!(state.block_interaction_range(), 18.0);
        state.apply_respawn_data_to_keep(90, 1); assert_eq!(state.block_interaction_range(), 18.0);
        state.apply_respawn_data_to_keep(90, 0); assert_eq!(state.block_interaction_range(), 4.5);
        state.update_local_attributes(90, decode_local_survival_attributes(&packet(f64::INFINITY, &[]), 7).unwrap());
        assert_eq!(state.block_interaction_range(), 64.0);
        state.update_local_attributes(90, decode_local_survival_attributes(&packet(f64::NAN, &[]), 7).unwrap());
        assert_eq!(state.block_interaction_range(), 0.0);
        assert!(decode_local_survival_attributes(&body[..body.len()-1], 7).is_none());
        state.clear_connection_generation(90); assert_eq!(state.block_interaction_range(), 4.5);
    }
    #[test]
    fn authoritative_range_reaches_a_real_block_past_the_old_constant() {
        use crate::world::{ChunkData, SectionData};
        let mut world = World::new();
        world.insert_chunk(ChunkData { x:0, z:0, min_y: -64,
            sections: vec![SectionData { blocks:vec![0;4096], biomes:vec![0;64] };24],
            heightmaps:Vec::new(), sky_light:Vec::new(), block_light:Vec::new(),
            sky_y_mask:0, block_y_mask:0, empty_sky_y_mask:0, empty_block_y_mask:0 });
        assert!(world.set_block(0,65,6,1));
        let mut session = GameSession::new(world, Vec3::new(0.5,64.0,0.5));
        session.yaw=0.0; session.pitch=0.0; session.reset_net_baseline();
        assert!(matches!(session.pick_block(1.0), crate::renderer::picking::PickResult::Miss));
        {
            let mut net = session.net.lock().unwrap(); net.begin_connection_generation(91);
            net.update_local_attributes(91, decode_local_survival_attributes(&packet(6.0, &[]),7).unwrap());
        }
        let crate::renderer::picking::PickResult::Exact(hit) = session.pick_block(1.0) else { panic!("authoritative reach must feed the production pick") };
        assert_eq!(hit.block,[0,65,6]);
        // Extended rays may cross either build-height boundary. Such queries
        // must miss rather than panic in the shared world lookup.
        for (feet_y, pitch) in [(318.0, -90.0), (-63.0, 90.0)] {
            session.player.position.y = feet_y;
            session.pitch = pitch;
            session.reset_net_baseline();
            assert!(matches!(session.pick_block(1.0), crate::renderer::picking::PickResult::Miss));
        }
    }
    #[test]
    fn interaction_eye_uses_current_scaled_pose_without_camera_smoothing() {
        let mut session = GameSession::new(World::new(),Vec3::new(2.0,64.0,4.0));
        session.previous_position=Vec3::new(0.0,62.0,2.0);
        session.player.crouching=true;
        session.net.lock().unwrap().scale=crate::physics::AttributeValue{base:2.0,effective:2.0};
        session.eye_height_current=99.0;
        let eye=session.interaction_eye_position(0.5);
        assert_eq!(eye,[1.0,63.0+f64::from(1.27_f32*2.0),3.0]);
        session.camera_type=CameraType::ThirdPersonFront;
        assert_eq!(session.interaction_eye_position(0.5),eye);
        session.player.swimming=true;
        assert_eq!(session.interaction_eye_position(0.5)[1],63.0+f64::from(0.4_f32*2.0));
    }
}

fn view_vector(yaw: f32, pitch: f32) -> [f32; 3] {
    let (y,p) = (yaw.to_radians(), pitch.to_radians());
    [-y.sin()*p.cos(), -p.sin(), y.cos()*p.cos()]
}

#[cfg(test)]
mod explosion_feedback_tests {
    use super::*;

    #[test]
    fn pending_blast_impulse_reaches_player_physics_once_and_resets_on_reconnect() {
        let mut session = GameSession::new(World::new(), Vec3::new(0.0, 100.0, 0.0));
        {
            let mut net = session.net.lock().unwrap();
            net.begin_connection_generation(1);
            net.pending_explosion_impulse = [0.8, 0.4, 0.0];
        }
        session.tick();
        assert!(session.player.position.x > 0.0);
        assert_eq!(session.net.lock().unwrap().pending_explosion_impulse, [0.0; 3]);
        let mut net = session.net.lock().unwrap();
        net.pending_explosion_impulse = [2.0, 0.0, 0.0];
        net.clear_connection_generation(1);
        net.begin_connection_generation(2);
        assert_eq!(net.pending_explosion_impulse, [0.0; 3]);
    }

    #[test]
    fn local_motion_replaces_prior_impulse_and_preserves_later_explosion() {
        let mut session = GameSession::new(World::new(), Vec3::new(0.0, 100.0, 0.0));
        {
            let mut net = session.net.lock().unwrap();
            net.begin_connection_generation(5);
            net.local_player_entity_id = Some(9);
            net.pending_explosion_impulse = [8.0, 0.0, 0.0];
            net.queue_player_velocity(4, 9, [9.0, 0.0, 0.0]);
            net.queue_player_velocity(5, 10, [9.0, 0.0, 0.0]);
            assert!(net.pending_player_velocity.is_none());
            // A real protocol-777 motion frame, not a synthetic velocity call.
            net.apply_entity_motion_packet(5, &[9, 49, 51, 127, 255, 102, 97]);
            assert_eq!(net.pending_explosion_impulse, [0.0; 3]);
            net.pending_explosion_impulse = [1.3, 0.0, 0.0];
        }
        session.tick();
        assert!((session.player.position.x - 0.9).abs() < 1e-4);
        let net = session.net.lock().unwrap();
        assert!(net.pending_player_velocity.is_none());
        assert_eq!(net.pending_explosion_impulse, [0.0; 3]);
    }
}

#[cfg(test)]
mod camera_mode_tests {
    use super::*;

    #[test]
    fn perspective_cycles_and_consumes_authoritative_camera_attributes() {
        let mut session = GameSession::new(World::new(), Vec3::new(0.0, 64.0, 0.0));
        session.yaw = 0.0;
        session.pitch = 0.0;
        let first = session.camera_pose(1.0, None).0;
        assert!((first[2] - 0.0).abs() < 1e-6);
        session.cycle_camera_type();
        let back_default = session.camera_pose(1.0, None).0;
        assert!((back_default[2] + 4.0).abs() < 1e-6);
        session.cycle_camera_type();
        let front_default = session.camera_pose(1.0, None).0;
        assert!((front_default[2] - 4.0).abs() < 1e-6);

        let mut payload = vec![7, 2, 11];
        payload.extend_from_slice(&6.0f64.to_be_bytes());
        payload.push(0); // no modifiers
        payload.push(30);
        payload.extend_from_slice(&2.0f64.to_be_bytes());
        payload.push(0);
        let decoded = decode_local_survival_attributes(&payload, 7).unwrap();
        let mut net = session.net.lock().unwrap();
        net.begin_connection_generation(9);
        net.update_local_attributes(9, decoded);
        drop(net);
        session.cycle_camera_type(); // First person
        session.cycle_camera_type(); // Rear third person
        let scaled = session.camera_pose(1.0, None).0;
        assert!((scaled[2] + 12.0).abs() < 1e-6, "Native scale*camera_distance applies to the live camera: {scaled:?}");
    }
}

#[cfg(test)]
mod player_mode_state_tests {
    use super::*;

    #[test]
    fn login_and_live_mode_are_shared_without_abilities_overwriting_mode() {
        let session = GameSession::new(World::new(), Vec3::new(0.0, 0.0, 0.0));
        session.set_initial_player_state(Some(GameMode::Creative), None);
        assert!(session.is_creative_mode());
        assert!(!session.shows_survival_hud());

        session.apply_player_mode_event(GameEvent::PlayerAbilities(PlayerAbilities {
            flags: 0x0d,
            flying_speed: 0.05,
            walking_speed: 0.1,
        }));
        assert!(session.is_creative_mode());
        assert!(session.player_mode.lock().unwrap().abilities.unwrap().instant_build());

        session.apply_player_mode_event(GameEvent::GameModeChanged(GameMode::Survival));
        assert!(!session.is_creative_mode());
        assert!(session.shows_survival_hud());
        session.apply_player_mode_event(GameEvent::GameModeChanged(GameMode::Adventure));
        assert!(session.shows_survival_hud());
        session.apply_player_mode_event(GameEvent::GameModeChanged(GameMode::Spectator));
        assert!(!session.shows_survival_hud());

        let unknown = GameSession::new(World::new(), Vec3::new(0.0, 0.0, 0.0));
        unknown.set_initial_player_state(
            None,
            Some(PlayerAbilities { flags: 0x08, flying_speed: 0.05, walking_speed: 0.1 }),
        );
        assert!(!unknown.is_creative_mode(), "abilities alone do not grant game mode");
        assert!(!unknown.shows_survival_hud());
    }

    #[test]
    fn native_respawn_body_embedded_mode_rebuilds_abilities_without_cb65() {
        // Exact CommonPlayerSpawnInfo order from ClientboundRespawnPacket:
        // dimension holder, dimension key, seed, GameType, previous GameType,
        // debug/flat, optional death position, cooldown, sea level, dataToKeep.
        let mut body = vec![0, 19]; // raw overworld dimension-type registry ID + identifier length
        body.extend_from_slice(b"minecraft:overworld");
        body.extend_from_slice(&42i64.to_be_bytes());
        body.extend_from_slice(&[GameMode::Creative as u8, 4]); // current creative; Some(SPECTATOR) = id + 1
        body.extend_from_slice(&[0, 0, 1]); // debug, flat, has last-death position
        body.extend_from_slice(&[19]); // last-death dimension identifier length
        body.extend_from_slice(b"minecraft:overworld");
        body.extend_from_slice(&0i64.to_be_bytes()); // packed last-death BlockPos
        body.extend_from_slice(&[0, 64, 2]); // portal cooldown, sea level, KEEP_ENTITY_DATA

        let mut mode = PlayerModeState::default();
        mode.game_mode = Some(GameMode::Survival); // deliberately differs from packet
        mode.abilities = Some(PlayerAbilities { flags: 0x0f, flying_speed: 0.9, walking_speed: 0.8 });
        let flags = mode.apply_respawn_spawn_info(&body).unwrap();
        assert_eq!(flags, 0x02);
        assert_eq!(mode.game_mode, Some(GameMode::Creative));
        let abilities = mode.abilities.unwrap();
        assert_eq!(abilities.flags & 0x0f, 0x0d);
        assert!(abilities.may_fly() && !abilities.flying() && abilities.invulnerable());
        assert!(abilities.instant_build());
        assert_eq!((abilities.flying_speed, abilities.walking_speed), (0.05, 0.1));
        assert!(mode.reset_jump_input);

        let mut none_previous_mode = vec![0, 19];
        none_previous_mode.extend_from_slice(b"minecraft:overworld");
        none_previous_mode.extend_from_slice(&42i64.to_be_bytes());
        none_previous_mode.extend_from_slice(&[GameMode::Spectator as u8, 0]); // OPTIONAL_VAR_INT None
        none_previous_mode.extend_from_slice(&[0, 0, 0, 0, 64, 0]);
        assert_eq!(crate::client::decode_respawn_spawn_info(&none_previous_mode),
            Some((GameMode::Spectator, 0)), "Native OPTIONAL_VAR_INT encodes None as zero");

        assert!(mode.apply_respawn_spawn_info(&body[..body.len() - 1]).is_none(), "truncated tail rejected");
        let mut with_tail = body.clone();
        with_tail.push(0);
        assert!(mode.apply_respawn_spawn_info(&with_tail).is_none(), "unexpected trailing bytes rejected");
        assert_eq!(mode.game_mode, Some(GameMode::Creative), "malformed packets do not partially mutate mode");

        let login_hex: String = include_str!("../tests/fixtures/clientbound_login_creative_26_3.hex")
            .split_whitespace().collect();
        let login = hex::decode(login_hex).unwrap();
        assert_eq!(crate::client::decode_login_game_mode(&login), Some(GameMode::Creative),
            "the extracted CommonPlayerSpawnInfo parser remains shared with login");
    }

    #[test]
    fn native_flight_mode_lifecycle_adjusts_fresh_respawn_abilities_without_cb65() {
        let session = GameSession::new(World::new(), Vec3::new(0.0, 64.0, 0.0));
        session.set_initial_player_state(Some(GameMode::Creative), None);
        {
            let state = session.player_mode.lock().unwrap();
            let abilities = state.abilities.unwrap();
            assert!(abilities.may_fly() && abilities.instant_build() && abilities.invulnerable());
            assert!(!abilities.flying());
            assert_eq!((abilities.flying_speed, abilities.walking_speed), (0.05, 0.1));
        }

        {
            let mut state = session.player_mode.lock().unwrap();
            state.abilities = Some(PlayerAbilities { flags: 0x0f, flying_speed: 0.9, walking_speed: 0.8 });
            state.rebuild_abilities_for_respawn(); // Native fresh LocalPlayer + current GameType adjustment
            let abilities = state.abilities.unwrap();
            assert_eq!(abilities.flags & 0x0f, 0x0d, "creative respawn does not copy old flying");
            assert_eq!((abilities.flying_speed, abilities.walking_speed), (0.05, 0.1));
            assert!(state.reset_jump_input);
        }

        session.apply_player_mode_event(GameEvent::GameModeChanged(GameMode::Spectator));
        {
            let state = session.player_mode.lock().unwrap();
            let abilities = state.abilities.unwrap();
            assert_eq!(abilities.flags & 0x0f, 0x07, "spectator immediately grants flight/invulnerability");
            assert!(abilities.flying() && abilities.may_fly() && abilities.invulnerable());
            assert!(!abilities.instant_build());
        }

        session.apply_player_mode_event(GameEvent::GameModeChanged(GameMode::Survival));
        let abilities = session.player_mode.lock().unwrap().abilities.unwrap();
        assert_eq!(abilities.flags & 0x0f, 0, "ordinary mode clears all four mode ability bits");
    }

    #[test]
    fn creative_double_jump_predicts_flight_and_queues_native_ability_packet() {
        let mut session = GameSession::new(World::new(), Vec3::new(0.0, 64.0, 0.0));
        session.set_initial_player_state(
            Some(GameMode::Creative),
            Some(PlayerAbilities { flags: 0x04, flying_speed: 0.05, walking_speed: 0.1 }),
        );
        session.player.on_ground = true;
        session.input.jump = true;
        session.tick(); // first press starts Native's double-tap window
        assert!(!session.player.flying());
        assert!(session.net.lock().unwrap().drain_outbox().is_empty());

        session.input.jump = false;
        session.tick();
        session.input.jump = true;
        session.tick();

        assert!(session.player.flying());
        assert!(session.player.velocity.y > 0.0);
        assert_eq!(session.net.lock().unwrap().drain_outbox(), vec![(SB_PLAYER_ABILITIES, vec![0x02])]);
    }

    #[test]
    fn spectator_mayfly_auto_enables_and_syncs_flight() {
        let mut world = World::new();
        world.insert_chunk(crate::world::ChunkData {
            x: 0, z: 0, min_y: -64,
            sections: (0..24).map(|_| crate::world::SectionData {
                blocks: vec![0; 4096], biomes: vec![0; 64],
            }).collect(),
            heightmaps: Vec::new(), sky_light: Vec::new(), block_light: Vec::new(),
            sky_y_mask: 0, block_y_mask: 0, empty_sky_y_mask: 0, empty_block_y_mask: 0,
        });
        world.set_block(0, 64, 1, 1);
        let mut session = GameSession::new(world, Vec3::new(0.5, 64.0, 0.5));
        session.set_initial_player_state(
            Some(GameMode::Spectator),
            Some(PlayerAbilities { flags: 0x04, flying_speed: 0.05, walking_speed: 0.1 }),
        );
        session.player.velocity.z = 1.0;
        session.tick();
        assert!(session.player.flying());
        assert!(session.player.position.z > 1.4, "spectator noPhysics passes through the wall");
        assert_eq!(session.net.lock().unwrap().drain_outbox(), vec![(SB_PLAYER_ABILITIES, vec![0x02])]);
    }

    #[test]
    fn native_flight_uses_abilities_speed_for_vertical_motion() {
        let mut player = PlayerPhysics::new(Vec3::new(0.0, 64.0, 0.0));
        player.abilities = PlayerAbilities { flags: 0x02, flying_speed: 0.05, walking_speed: 0.1 };
        physics::tick(&mut player, &World::new(), 0.0, 0.0, 0.0, 0.0, true, false);
        assert!((player.position.y - 64.15).abs() < 1e-6,
            "jump contributes flyingSpeed * 3: position={} velocity={}", player.position.y, player.velocity.y);
        assert!((player.velocity.y - 0.09).abs() < 1e-6,
            "travel applies native 0.6 vertical damping: position={} velocity={}", player.position.y, player.velocity.y);

        let mut grounded = PlayerPhysics::new(Vec3::new(0.0, 64.0, 0.0));
        grounded.on_ground = true;
        grounded.abilities = PlayerAbilities { flags: 0x02, flying_speed: 0.05, walking_speed: 0.1 };
        physics::tick(&mut grounded, &World::new(), 1.0, 0.0, 0.0, 0.0, false, false);
        assert!((grounded.position.z - 0.1).abs() < 1e-6,
            "Native grounded flight uses Player.getSpeed instead of flyingSpeed");
    }

    #[test]
    fn creative_flight_landing_disables_and_sends_ability_update() {
        let mut world = World::new();
        world.insert_chunk(crate::world::ChunkData {
            x: 0, z: 0, min_y: -64,
            sections: (0..24).map(|_| crate::world::SectionData {
                blocks: vec![0; 4096], biomes: vec![0; 64],
            }).collect(),
            heightmaps: Vec::new(), sky_light: Vec::new(), block_light: Vec::new(),
            sky_y_mask: 0, block_y_mask: 0, empty_sky_y_mask: 0, empty_block_y_mask: 0,
        });
        world.set_block(0, 63, 0, 1);
        let mut session = GameSession::new(world, Vec3::new(0.5, 64.05, 0.5));
        session.set_initial_player_state(
            Some(GameMode::Creative),
            Some(PlayerAbilities { flags: 0x06, flying_speed: 0.05, walking_speed: 0.1 }),
        );
        session.player.velocity.y = -0.2;
        session.tick();
        assert!(session.player.on_ground);
        assert!(!session.player.flying());
        assert_eq!(session.net.lock().unwrap().drain_outbox(), vec![(SB_PLAYER_ABILITIES, vec![0x00])]);
    }
}

/// Spawn the background network thread for a live session. Position reports
/// follow the vanilla 20 TPS client tick and `LocalPlayer.sendPosition` delta
/// rules; CB 42 chunks are folded into the shared world and inbound packets
/// counted for the debug HUD.
pub fn spawn_net_thread(
    live: LiveClient,
    net: Arc<Mutex<NetState>>,
    world: Arc<Mutex<World>>,
    dirty: Arc<AtomicBool>,
    entities: Arc<Mutex<EntityTable>>,
    entities_dirty: Arc<AtomicBool>,
    inventory: Arc<Mutex<crate::inventory::InventoryState>>,
    mining: Arc<Mutex<crate::mining::MiningState>>,
    chat: Arc<Mutex<crate::chat::ChatHistory>>,
    player_mode: Arc<Mutex<PlayerModeState>>,
    stop: Arc<AtomicBool>,
    packets_seen: Arc<AtomicU64>,
    chunks_seen: Arc<AtomicU64>,
) -> std::thread::JoinHandle<()> {
    spawn_net_thread_inner(live, net, world, dirty, entities, entities_dirty, inventory,
        mining, chat, player_mode, stop, packets_seen, chunks_seen, 0, None, None)
}

pub fn spawn_net_thread_generation(
    live: LiveClient,
    net: Arc<Mutex<NetState>>,
    world: Arc<Mutex<World>>,
    dirty: Arc<AtomicBool>,
    entities: Arc<Mutex<EntityTable>>,
    entities_dirty: Arc<AtomicBool>,
    inventory: Arc<Mutex<crate::inventory::InventoryState>>,
    mining: Arc<Mutex<crate::mining::MiningState>>,
    chat: Arc<Mutex<crate::chat::ChatHistory>>,
    player_mode: Arc<Mutex<PlayerModeState>>,
    stop: Arc<AtomicBool>,
    packets_seen: Arc<AtomicU64>,
    chunks_seen: Arc<AtomicU64>,
    generation: u64,
) -> std::thread::JoinHandle<()> {
    spawn_net_thread_inner(live, net, world, dirty, entities, entities_dirty, inventory,
        mining, chat, player_mode, stop, packets_seen, chunks_seen, generation, None, None)
}

pub type NetTerminal = Arc<Mutex<Option<(u64, String)>>>;

pub fn spawn_net_thread_with_runtime(
    live: LiveClient,
    net: Arc<Mutex<NetState>>,
    world: Arc<Mutex<World>>,
    dirty: Arc<AtomicBool>,
    entities: Arc<Mutex<EntityTable>>,
    entities_dirty: Arc<AtomicBool>,
    inventory: Arc<Mutex<crate::inventory::InventoryState>>,
    mining: Arc<Mutex<crate::mining::MiningState>>,
    chat: Arc<Mutex<crate::chat::ChatHistory>>,
    player_mode: Arc<Mutex<PlayerModeState>>,
    stop: Arc<AtomicBool>,
    packets_seen: Arc<AtomicU64>,
    chunks_seen: Arc<AtomicU64>,
    generation: u64,
    runtime: tokio::runtime::Runtime,
    terminal: NetTerminal,
) -> std::thread::JoinHandle<()> {
    spawn_net_thread_inner(live, net, world, dirty, entities, entities_dirty, inventory,
        mining, chat, player_mode, stop, packets_seen, chunks_seen, generation,
        Some(runtime), Some(terminal))
}

fn publish_net_terminal(terminal: &Option<NetTerminal>, generation: u64, reason: String) {
    if let Some(terminal) = terminal {
        if let Ok(mut slot) = terminal.lock() {
            if slot.is_none() { *slot = Some((generation, reason)); }
        }
    }
}

fn spawn_net_thread_inner(
    live: LiveClient,
    net: Arc<Mutex<NetState>>,
    world: Arc<Mutex<World>>,
    dirty: Arc<AtomicBool>,
    entities: Arc<Mutex<EntityTable>>,
    entities_dirty: Arc<AtomicBool>,
    inventory: Arc<Mutex<crate::inventory::InventoryState>>,
    mining: Arc<Mutex<crate::mining::MiningState>>,
    chat: Arc<Mutex<crate::chat::ChatHistory>>,
    player_mode: Arc<Mutex<PlayerModeState>>,
    stop: Arc<AtomicBool>,
    packets_seen: Arc<AtomicU64>,
    chunks_seen: Arc<AtomicU64>,
    generation: u64,
    runtime: Option<tokio::runtime::Runtime>,
    terminal: Option<NetTerminal>,
) -> std::thread::JoinHandle<()> {
    eprintln!("[connection:{generation}] net_thread_spawn stop={}", stop.load(Ordering::Acquire));
    let initial_spawn = live.initial_spawn_info();
    if let Ok(mut state) = net.lock() {
        state.begin_connection_generation(generation);
        if let Some(spawn) = initial_spawn {
            state.begin_level_load_epoch(generation, spawn);
        }
    }
    let local_player_entity_id = live.local_player_entity_id();
    let registry_context = live.registry_context();
    if let Ok(mut state) = net.lock() {
        state.local_player_entity_id = local_player_entity_id;
    }
    inventory.lock().unwrap().registry_context = live.registry_context();
    std::thread::spawn(move || {
        struct NetThreadExit {
            generation: u64,
            stop: Arc<AtomicBool>,
            net: Arc<Mutex<NetState>>,
        }
        impl Drop for NetThreadExit {
            fn drop(&mut self) {
                if let Ok(mut state) = self.net.lock() {
                    state.clear_connection_generation(self.generation);
                }
                eprintln!("[connection:{}] net_thread_drop stop={}", self.generation, self.stop.load(Ordering::Acquire));
            }
        }
        let _exit = NetThreadExit { generation, stop: stop.clone(), net: net.clone() };
        let rt = runtime.unwrap_or_else(|| tokio::runtime::Runtime::new().expect("net thread runtime"));
        rt.block_on(async move {
            eprintln!("[connection:{generation}] net_loop_start");
            let mut live = live;
            let (mut last_revision, initial_snapshot) = {
                let state = net.lock().unwrap();
                (state.snapshot_revision, state.snapshot)
            };
            let mut reporter = PositionReporter::new(initial_snapshot);
            loop {
                if stop.load(Ordering::Relaxed) {
                    eprintln!("[connection:{generation}] net_loop_stop_flag");
                    break;
                }
                // E68: flush queued serverbound packets without tying input
                // latency to whether the player needs a movement report.
                let queued = net.lock().unwrap().drain_outbox();
                for (id, payload) in queued {
                    if let Err(error) = live.send_game_packet(id, &payload).await {
                        eprintln!("[connection:{generation}] socket_send_error source=queued packet_id={id} kind={:?} error={error}", error.kind());
                        publish_net_terminal(&terminal, generation, format!("queued_send_failed packet_id={id}: {error}"));
                        stop.store(true, Ordering::Relaxed);
                        break;
                    }
                }
                if stop.load(Ordering::Relaxed) { break; }

                let (revision, snapshot) = {
                    let state = net.lock().unwrap();
                    (state.snapshot_revision, state.snapshot)
                };
                let elapsed_ticks = revision.wrapping_sub(last_revision);
                if elapsed_ticks > 0 {
                    if let Some(snapshot) = snapshot {
                        // Snapshots coalesce while the socket is busy. Advance
                        // the vanilla reminder by the elapsed client ticks but
                        // emit at most one report for the latest pose; replaying
                        // one snapshot N times can put duplicate position
                        // packets in the same server tick and trigger the
                        // server's receivedPositionThisTick guard.
                        if let Some(packet) = reporter.on_client_ticks(snapshot, elapsed_ticks) {
                            if let Err(error) = live.send_game_packet(packet.id, &packet.payload).await {
                                eprintln!("[connection:{generation}] socket_send_error source=movement packet_id={} kind={:?} error={error}", packet.id, error.kind());
                                publish_net_terminal(&terminal, generation, format!("movement_send_failed packet_id={}: {error}", packet.id));
                                stop.store(true, Ordering::Relaxed);
                                break;
                            }
                        }
                        // 26.3's server resets receivedPositionThisTick only
                        // when it handles this empty packet, not once per
                        // server tick. Mirror the client's end-of-tick marker
                        // for every published client tick.
                        for _ in 0..elapsed_ticks {
                            let marker = client_tick_end_packet();
                            if let Err(error) = live.send_game_packet(marker.id, &marker.payload).await {
                                eprintln!("[connection:{generation}] socket_send_error source=tick_end packet_id={} kind={:?} error={error}", marker.id, error.kind());
                                publish_net_terminal(&terminal, generation, format!("tick_end_send_failed packet_id={}: {error}", marker.id));
                                stop.store(true, Ordering::Relaxed);
                                break;
                            }
                        }
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                    }
                    last_revision = revision;
                }
                let poll = live.poll_game_events_with_status(Duration::from_millis(10)).await;
                let poll_status = poll.status;
                for ev in poll.events {
                    packets_seen.fetch_add(1, Ordering::Relaxed);
                    match ev {
                        GameEvent::LevelLoadEpoch(spawn) => {
                            let changed_dimension = {
                                net.lock().unwrap().begin_level_load_epoch(generation, spawn)
                            };
                            if let Some(changed_dimension) = changed_dimension {
                                if changed_dimension {
                                    *world.lock().unwrap() = World::new();
                                    entities.lock().unwrap().entities.clear();
                                    entities_dirty.store(true, Ordering::Relaxed);
                                }
                                dirty.store(true, Ordering::Relaxed);
                            }
                        }
                        GameEvent::LevelChunksLoadStart => {
                            if net.lock().unwrap().level_chunks_load_start(generation) {
                                dirty.store(true, Ordering::Relaxed);
                            }
                        }
                        event @ (GameEvent::GameModeChanged(_) | GameEvent::PlayerAbilities(_)) => {
                            player_mode.lock().unwrap().apply(event);
                        }
                        GameEvent::Cooldown { group, ticks } => {
                            net.lock().unwrap().update_cooldown(generation, group, ticks);
                        }
                        GameEvent::Chunk { payload, .. } => {
                            let min_y = net.lock().unwrap().level_load.dimension()
                                .and_then(|dimension| dimension.valid_bounds())
                                .map_or(-64, |(min_y, _)| min_y);
                            let chunk = decode_level_chunk_with_light_at(&payload, min_y);
                            world.lock().unwrap().insert_chunk(chunk);
                            chunks_seen.fetch_add(1, Ordering::Relaxed);
                            dirty.store(true, Ordering::Relaxed);
                        }
                        GameEvent::PlayerPosition(position) => {
                            // Match vanilla's teleport reset: immediately
                            // discard snapshots from the old location, install
                            // the acknowledged pose as the reporter baseline,
                            // and let the next physics tick publish movement.
                            let snapshot = NetSnapshot {
                                pos: position.pos,
                                yaw: position.yaw,
                                pitch: position.pitch,
                                on_ground: false,
                            };
                            let mut state = net.lock().unwrap();
                            state.pending_player_position = Some(position);
                            state.pending_player_velocity = None;
                            state.pending_explosion_impulse = [0.0; 3];
                            state.snapshot = Some(snapshot);
                            state.snapshot_revision = state.snapshot_revision.wrapping_add(1);
                            state.teleport_revision = state.teleport_revision.wrapping_add(1);
                            last_revision = state.snapshot_revision;
                            reporter.reset(snapshot);
                        }
                        GameEvent::Packet { id, payload } => match id {
                            CB_SET_ENTITY_MOTION => net.lock().unwrap().apply_entity_motion_packet(generation, &payload),
                            CB_EXPLODE => {
                                if let Some((impulse, sound)) = crate::audio::decode_explosion(&payload, &registry_context) {
                                    let mut state = net.lock().unwrap();
                                    if state.connection_generation == Some(generation) {
                                        if let Some(impulse) = impulse {
                                            for (pending, value) in state.pending_explosion_impulse.iter_mut().zip(impulse) {
                                                *pending += value;
                                            }
                                        }
                                        if let Some(sound) = sound { state.queue_audio(generation, sound); }
                                    }
                                }
                            }
                            CB_SOUND => {
                                if let Some(command) = crate::audio::decode_sound(&payload, &registry_context) {
                                    net.lock().unwrap().queue_audio(generation, command);
                                }
                            }
                            CB_SOUND_ENTITY => {
                                if let Some((_entity, command)) = crate::audio::decode_sound_entity(&payload, &registry_context) {
                                    net.lock().unwrap().queue_audio(generation, command);
                                }
                            }
                            CB_STOP_SOUND => {
                                if let Some(command) = crate::audio::decode_stop_sound(&payload) {
                                    net.lock().unwrap().queue_audio(generation, command);
                                }
                            }
                            CB_SET_EXPERIENCE => {
                                if let Some(experience) = decode_set_experience(&payload) {
                                    net.lock().unwrap().update_experience(generation, experience);
                                }
                            }
                            CB_AWARD_STATS => net.lock().unwrap().update_statistics(generation, &payload),
                            CB_MAP_ITEM_DATA => net.lock().unwrap().update_map(generation, &payload),
                            CB_SET_HEALTH => net.lock().unwrap().update_health_packet(generation, &payload),
                            CB_SET_ENTITY_DATA => {
                                if let Some(entity_id) = local_player_entity_id {
                                    if let Some(air) = decode_local_air_metadata(&payload, entity_id) {
                                        net.lock().unwrap().update_air(generation, air);
                                    }
                                }
                            }
                            CB_UPDATE_ATTRIBUTES => {
                                if let Some(entity_id) = local_player_entity_id {
                                    if let Some(decoded) = decode_local_survival_attributes(&payload, entity_id) {
                                        if let Ok(mut net) = net.lock() {
                                            net.update_local_attributes(generation, decoded);
                                        }
                                    }
                                }
                            }
                            CB_ENTITY_EVENT => {
                                // `[int entityId][byte eventId]`; event 3 is
                                // `EntityEvent.DEATH`. Only the local player's
                                // death opens the death screen.
                                if payload.len() == 5 {
                                    let entity_id = i32::from_be_bytes(
                                        payload[0..4].try_into().unwrap_or([0, 0, 0, 0]),
                                    );
                                    if payload[4] == 3 {
                                        if let Ok(mut net) = net.lock() {
                                            if net.local_player_entity_id == Some(entity_id) {
                                                net.mark_dead("");
                                            }
                                        }
                                    }
                                }
                            }
                            CB_PLAYER_COMBAT_KILL => {
                                net.lock().unwrap().apply_combat_kill_packet(generation, &payload);
                            }
                            CB_RESPAWN => {
                                let flags = player_mode.lock().ok()
                                    .and_then(|mut mode| mode.apply_respawn_spawn_info(&payload));
                                if let Some(flags) = flags {
                                    if let Ok(mut state) = net.lock() {
                                        state.apply_respawn_data_to_keep(generation, flags);
                                        state.clear_death();
                                    }
                                }
                            }
                            CB_COMMAND_SUGGESTIONS | CB_DELETE_CHAT | CB_DISGUISED_CHAT | CB_PLAYER_CHAT | CB_SYSTEM_CHAT => {
                                chat.lock().unwrap().receive(id, &payload);
                            }
                            // CB 9 block_update: mutate the decoded chunk and
                            // request a full remesh (S1 digging / S2 fluids /
                            // S4 explosions / S5 POWER changes).
                            CB_BLOCK_UPDATE => {
                                if let Some(((x, y, z), block_id)) = decode_block_update(&payload) {
                                    if world.lock().unwrap().set_block(x, y, z, block_id) {
                                        dirty.store(true, Ordering::Relaxed);
                                    }
                                    // E69: the dig that produced this update is
                                    // over — clear the progress bar.
                                    mining.lock().unwrap().on_block_update((x, y, z));
                                }
                            }
                            // E91 (M4-2): CB 49 light_update — a placed or
                            // broken emitter changed the chunk's block light.
                            // Replace the block layers and request a remesh.
                            CB_LIGHT_UPDATE => {
                                if let Some(update) = decode_light_update(&payload) {
                                    if world.lock().unwrap().apply_light_update(update) {
                                        dirty.store(true, Ordering::Relaxed);
                                    }
                                }
                            }
                            // CB 2 / 73 / 50 / 115: entity lifecycle + motion.
                            CB_ADD_ENTITY => {
                                if let Some(e) = decode_add_entity(&payload) {
                                    entities.lock().unwrap().insert(e);
                                    entities_dirty.store(true, Ordering::Relaxed);
                                }
                            }
                            CB_REMOVE_ENTITIES => {
                                let ids = decode_remove_entities(&payload);
                                if !ids.is_empty() {
                                    entities.lock().unwrap().remove(&ids);
                                    entities_dirty.store(true, Ordering::Relaxed);
                                }
                            }
                            CB_MOVE_ENTITY_POS => {
                                if let Some((eid, _, delta)) = decode_move_entity_pos(&payload) {
                                    if entities.lock().unwrap().apply_delta(eid, delta) {
                                        entities_dirty.store(true, Ordering::Relaxed);
                                    }
                                }
                            }
                            CB_TELEPORT_ENTITY => {
                                if let Some((eid, pos)) = decode_teleport_entity_pos(&payload) {
                                    if entities.lock().unwrap().set_position(eid, pos) {
                                        entities_dirty.store(true, Ordering::Relaxed);
                                    }
                                }
                            }
                            // P2 (E64): `forget_level_chunk` — unload the chunk
                            // that left the tracked view, then remesh.
                            CB_FORGET_LEVEL_CHUNK => {
                                if let Some((cx, cz)) = decode_forget_level_chunk(&payload) {
                                    if world.lock().unwrap().remove_chunk(cx, cz) {
                                        dirty.store(true, Ordering::Relaxed);
                                    }
                                }
                            }
                            // E69: CB 6 block_destruction progress.
                            CB_BLOCK_DESTRUCTION => {
                                if let Some((_, pos, progress)) =
                                    crate::mining::decode_block_destruction(&payload)
                                {
                                    mining.lock().unwrap().apply_broadcast(pos, progress);
                                }
                            }
                            // E68: inventory + container window.
                            CB_CONTAINER_SET_CONTENT | CB_CONTAINER_SET_SLOT |
                            CB_SET_CURSOR_ITEM | CB_SET_PLAYER_INVENTORY => {
                                if let Err(error) = inventory.lock().unwrap().apply_packet(id, &payload) {
                                    eprintln!("[inventory] packet {id} rejected: {error:?}");
                                }
                            }
                            CB_CONTAINER_SET_DATA => {
                                if let Some((cid, property, value)) =
                                    crate::inventory::decode_set_data(&payload)
                                {
                                    inventory
                                        .lock()
                                        .unwrap()
                                        .apply_data(cid, property, value);
                                }
                            }
                            CB_SET_HELD_SLOT => {
                                if let Some(slot) = crate::inventory::decode_held_slot(&payload) {
                                    inventory.lock().unwrap().set_held_slot(slot);
                                }
                            }
                            CB_OPEN_SCREEN => {
                                if let Some((cid, menu, title)) =
                                    crate::inventory::decode_open_screen(&payload)
                                {
                                    inventory.lock().unwrap().open_window(cid, menu, title);
                                }
                            }
                            CB_CONTAINER_CLOSE => {
                                if let Some(cid) = crate::inventory::decode_close(&payload) {
                                    inventory.lock().unwrap().close_window(cid);
                                }
                            }
                            // `set_chunk_cache_center` (86) is informational:
                            // the client already tracks chunks by their CB 42
                            // coordinates, so nothing to apply here.
                            CB_SET_CHUNK_CACHE_CENTER => {}
                            _ => {}
                        },
                    }
                }
                if let crate::client::GamePollStatus::Closed(reason) = poll_status {
                    eprintln!("[connection:{generation}] socket_terminal source=receive reason={reason}");
                    publish_net_terminal(&terminal, generation, format!("receive_closed: {reason}"));
                    stop.store(true, Ordering::Relaxed);
                    break;
                }
            }
            stop.store(true, Ordering::Relaxed);
        });
        drop(rt);
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MovementPacket {
    id: u32,
    payload: Vec<u8>,
}

fn client_tick_end_packet() -> MovementPacket {
    MovementPacket { id: SB_CLIENT_TICK_END, payload: Vec::new() }
}

/// Mirrors the report bookkeeping in `LocalPlayer.sendPosition` from the
/// official 26.3 client: a 0.0002-block position threshold, rotation deltas,
/// ground/collision status changes, and a forced position after 20 ticks.
struct PositionReporter {
    last_position: (f64, f64, f64),
    last_yaw: f32,
    last_pitch: f32,
    last_on_ground: bool,
    last_horizontal_collision: bool,
    position_reminder: u32,
}

impl PositionReporter {
    fn new(initial: Option<NetSnapshot>) -> Self {
        let initial = initial.unwrap_or(NetSnapshot {
            pos: (0.0, 0.0, 0.0),
            yaw: 0.0,
            pitch: 0.0,
            on_ground: false,
        });
        PositionReporter {
            last_position: initial.pos,
            last_yaw: initial.yaw,
            last_pitch: initial.pitch,
            last_on_ground: initial.on_ground,
            last_horizontal_collision: false,
            position_reminder: 0,
        }
    }

    fn reset(&mut self, snapshot: NetSnapshot) {
        self.last_position = snapshot.pos;
        self.last_yaw = snapshot.yaw;
        self.last_pitch = snapshot.pitch;
        self.last_on_ground = snapshot.on_ground;
        self.last_horizontal_collision = false;
        self.position_reminder = 0;
    }

    #[cfg(test)]
    fn on_client_tick(&mut self, snapshot: NetSnapshot) -> Option<MovementPacket> {
        self.on_client_ticks(snapshot, 1)
    }

    fn on_client_ticks(&mut self, snapshot: NetSnapshot, elapsed_ticks: u64) -> Option<MovementPacket> {
        let elapsed_ticks = elapsed_ticks.min(u32::MAX as u64) as u32;
        self.position_reminder = self.position_reminder.saturating_add(elapsed_ticks);
        let dx = snapshot.pos.0 - self.last_position.0;
        let dy = snapshot.pos.1 - self.last_position.1;
        let dz = snapshot.pos.2 - self.last_position.2;
        let moved = dx * dx + dy * dy + dz * dz > 0.0002f64 * 0.0002f64
            || self.position_reminder >= 20;
        let rotated = snapshot.yaw != self.last_yaw || snapshot.pitch != self.last_pitch;
        let horizontal_collision = false;
        let status_changed = snapshot.on_ground != self.last_on_ground
            || horizontal_collision != self.last_horizontal_collision;

        let packet = if moved && rotated {
            Some(MovementPacket {
                id: SB_MOVE_PLAYER_POS_ROT,
                payload: encode_pos_rot(snapshot),
            })
        } else if moved {
            Some(MovementPacket {
                id: SB_MOVE_PLAYER_POS,
                payload: encode_pos(snapshot, horizontal_collision),
            })
        } else if rotated {
            Some(MovementPacket {
                id: SB_MOVE_PLAYER_ROT,
                payload: encode_rot(snapshot, horizontal_collision),
            })
        } else if status_changed {
            Some(MovementPacket {
                id: SB_MOVE_PLAYER_STATUS_ONLY,
                payload: encode_status(snapshot.on_ground, horizontal_collision),
            })
        } else {
            None
        };

        if moved {
            self.last_position = snapshot.pos;
            self.position_reminder = 0;
        }
        if rotated {
            self.last_yaw = snapshot.yaw;
            self.last_pitch = snapshot.pitch;
        }
        self.last_on_ground = snapshot.on_ground;
        self.last_horizontal_collision = horizontal_collision;
        packet
    }
}

fn movement_flags(on_ground: bool, horizontal_collision: bool) -> u8 {
    (on_ground as u8) | ((horizontal_collision as u8) << 1)
}

fn encode_pos(snapshot: NetSnapshot, horizontal_collision: bool) -> Vec<u8> {
    let mut payload = Vec::with_capacity(25);
    payload.extend_from_slice(&snapshot.pos.0.to_be_bytes());
    payload.extend_from_slice(&snapshot.pos.1.to_be_bytes());
    payload.extend_from_slice(&snapshot.pos.2.to_be_bytes());
    payload.push(movement_flags(snapshot.on_ground, horizontal_collision));
    payload
}

fn encode_rot(snapshot: NetSnapshot, horizontal_collision: bool) -> Vec<u8> {
    let mut payload = Vec::with_capacity(9);
    payload.extend_from_slice(&snapshot.yaw.to_be_bytes());
    payload.extend_from_slice(&snapshot.pitch.to_be_bytes());
    payload.push(movement_flags(snapshot.on_ground, horizontal_collision));
    payload
}

fn encode_status(on_ground: bool, horizontal_collision: bool) -> Vec<u8> {
    vec![movement_flags(on_ground, horizontal_collision)]
}

fn encode_pos_rot(snapshot: NetSnapshot) -> Vec<u8> {
    let mut payload = Vec::with_capacity(33);
    payload.extend_from_slice(&snapshot.pos.0.to_be_bytes());
    payload.extend_from_slice(&snapshot.pos.1.to_be_bytes());
    payload.extend_from_slice(&snapshot.pos.2.to_be_bytes());
    payload.extend_from_slice(&snapshot.yaw.to_be_bytes());
    payload.extend_from_slice(&snapshot.pitch.to_be_bytes());
    payload.push(movement_flags(snapshot.on_ground, false));
    payload
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::physics::Vec3;

    fn snap(x: f64, y: f64, z: f64, yaw: f32, pitch: f32, on_ground: bool) -> NetSnapshot {
        NetSnapshot { pos: (x, y, z), yaw, pitch, on_ground }
    }

    fn flat_world(floor_y: i32, block_id: u32) -> World {
        let mut world = World::new();
        let mut sections = Vec::with_capacity(24);
        for si in 0..24usize {
            let y0 = -64 + si as i32 * 16;
            let mut blocks = vec![0u32; 4096];
            for local in 0..16usize {
                if (y0 + local as i32) < floor_y {
                    for z in 0..16usize {
                        for x in 0..16usize {
                            blocks[((local << 4) | z) << 4 | x] = block_id;
                        }
                    }
                }
            }
            sections.push(crate::world::SectionData { blocks, biomes: vec![0u32; 64] });
        }
        world.insert_chunk(crate::world::ChunkData {
            x: 0,
            z: 0,
            min_y: -64,
            sections,
            heightmaps: Vec::new(),
            sky_light: Vec::new(),
            block_light: Vec::new(),
            sky_y_mask: 0,
            block_y_mask: 0,
            empty_sky_y_mask: 0,
            empty_block_y_mask: 0,
        });
        world
    }

    #[test]
    fn position_reporter_uses_vanilla_change_packet_types() {
        let initial = snap(4.0, 70.0, 2.0, 0.0, 0.0, false);

        let mut reporter = PositionReporter::new(Some(initial));
        assert!(reporter.on_client_tick(initial).is_none());
        let moved = reporter.on_client_tick(snap(4.1, 70.0, 2.0, 0.0, 0.0, false)).unwrap();
        assert_eq!(moved.id, SB_MOVE_PLAYER_POS);
        assert_eq!(moved.payload.len(), 25);

        let mut reporter = PositionReporter::new(Some(initial));
        let rotated = reporter.on_client_tick(snap(4.0, 70.0, 2.0, 12.0, 0.0, false)).unwrap();
        assert_eq!(rotated.id, SB_MOVE_PLAYER_ROT);
        assert_eq!(rotated.payload.len(), 9);

        let mut reporter = PositionReporter::new(Some(initial));
        let pos_rot = reporter.on_client_tick(snap(4.1, 70.0, 2.0, 12.0, -3.0, false)).unwrap();
        assert_eq!(pos_rot.id, SB_MOVE_PLAYER_POS_ROT);
        assert_eq!(pos_rot.payload.len(), 33);

        let mut reporter = PositionReporter::new(Some(initial));
        let status = reporter.on_client_tick(snap(4.0, 70.0, 2.0, 0.0, 0.0, true)).unwrap();
        assert_eq!(status.id, SB_MOVE_PLAYER_STATUS_ONLY);
        assert_eq!(status.payload, vec![1]);
    }

    #[test]
    fn client_tick_end_packet_uses_protocol_777_empty_payload() {
        let packet = client_tick_end_packet();
        assert_eq!(packet.id, 13);
        assert!(packet.payload.is_empty());
    }

    #[test]
    fn stationary_reporter_sends_position_at_twenty_ticks_only() {
        let initial = snap(4.0, 70.0, 2.0, 0.0, 0.0, true);
        let mut reporter = PositionReporter::new(Some(initial));
        for _ in 0..19 {
            assert!(reporter.on_client_tick(initial).is_none());
        }
        let heartbeat = reporter.on_client_tick(initial).unwrap();
        assert_eq!(heartbeat.id, SB_MOVE_PLAYER_POS);
        assert_eq!(heartbeat.payload.len(), 25);
        for _ in 0..19 {
            assert!(reporter.on_client_tick(initial).is_none());
        }
        assert_eq!(reporter.on_client_tick(initial).unwrap().id, SB_MOVE_PLAYER_POS);
    }

    #[test]
    fn coalesced_ticks_emit_only_one_report_for_the_latest_pose() {
        let initial = snap(4.0, 70.0, 2.0, 0.0, 0.0, true);
        let mut reporter = PositionReporter::new(Some(initial));
        let heartbeat = reporter.on_client_ticks(initial, 60).unwrap();
        assert_eq!(heartbeat.id, SB_MOVE_PLAYER_POS);
        assert_eq!(heartbeat.payload.len(), 25);
        assert!(reporter.on_client_tick(initial).is_none());
    }

    #[test]
    fn teleport_reset_replaces_report_baseline_and_timer() {
        let initial = snap(4.0, 70.0, 2.0, 0.0, 0.0, false);
        let teleported = snap(100.0, 80.0, -20.0, 90.0, 15.0, false);
        let mut reporter = PositionReporter::new(Some(initial));
        reporter.on_client_tick(snap(4.1, 70.0, 2.0, 0.0, 0.0, false)).unwrap();
        reporter.reset(teleported);
        assert!(reporter.on_client_tick(teleported).is_none());
        for _ in 0..18 {
            assert!(reporter.on_client_tick(teleported).is_none());
        }
        assert_eq!(reporter.on_client_tick(teleported).unwrap().id, SB_MOVE_PLAYER_POS);
    }

    /// Vanilla look-direction convention: yaw 0 / pitch 0 = +Z (south),
    /// yaw 90 = -X (west), pitch -90 = straight up, pitch +90 = straight down.
    #[test]
    fn view_dir_matches_vanilla_yaw_pitch() {
        let mut s = GameSession::new(World::new(), Vec3::new(0.0, 0.0, 0.0));
        s.yaw = 0.0;
        s.pitch = 0.0;
        let d = s.view_dir();
        assert!((d[0].abs()) < 1e-5 && (d[1].abs()) < 1e-5 && (d[2] - 1.0).abs() < 1e-5);
        s.yaw = 90.0;
        let d = s.view_dir();
        assert!((d[0] + 1.0).abs() < 1e-5, "yaw 90 must face west (-X)");
        s.yaw = 0.0;
        s.pitch = -90.0;
        let d = s.view_dir();
        assert!((d[1] - 1.0).abs() < 1e-5, "pitch -90 must face straight up");
    }

    /// Mouse right (dx > 0) must increase yaw (turn right); mouse down
    /// (dy > 0) must increase pitch (look down); pitch clamps at ±90.
    #[test]
    fn apply_mouse_turns_right_and_clamps_pitch() {
        let mut s = GameSession::new(World::new(), Vec3::new(0.0, 0.0, 0.0));
        s.apply_mouse(10.0, 0.0);
        assert!(s.yaw > 0.0, "mouse right must turn right (+yaw)");
        s.apply_mouse(0.0, 10.0);
        assert!(s.pitch > 0.0, "mouse down must look down (+pitch)");
        s.apply_mouse(0.0, 1.0e6);
        assert_eq!(s.pitch, 90.0);
        s.apply_mouse(0.0, -2.0e6);
        assert_eq!(s.pitch, -90.0);
    }


    /// Tick mapping: W walks forward (+Z at yaw 0) and stays on the floor;
    /// the net snapshot publishes the same position physics integrated.
    #[test]
    fn tick_walks_forward_and_publishes_snapshot() {
        let mut s = GameSession::new(flat_world(64, 1), Vec3::new(8.0, 64.0, 8.0));
        s.player.on_ground = true;
        s.input.forward = true;
        let net = s.net_state();
        for _ in 0..3 {
            s.tick();
        }
        assert!(s.player.position.z > 8.0, "W must advance +Z (z={})", s.player.position.z);
        assert!(s.player.position.y >= 63.999, "must stay on the floor");
        let snap = net.lock().unwrap().snapshot.expect("snapshot published");
        assert_eq!(snap.pos.2, s.player.position.z);
        assert!(snap.on_ground);
        assert_eq!(s.ticks, 3);
    }

    /// Sprint = Ctrl+W: 26.3 speed 0.7 × 1.3 sprint modifier must move the
    /// player farther than plain W over the same ticks.
    #[test]
    fn sprint_moves_farther_than_walk() {
        let walk = {
            let mut s = GameSession::new(flat_world(64, 1), Vec3::new(8.0, 64.0, 8.0));
            s.player.on_ground = true;
            s.input.forward = true;
            for _ in 0..3 {
                s.tick();
            }
            s.player.position.z
        };
        let sprint = {
            let mut s = GameSession::new(flat_world(64, 1), Vec3::new(8.0, 64.0, 8.0));
            s.player.on_ground = true;
            s.input.forward = true;
            s.input.sprint = true;
            for _ in 0..3 {
                s.tick();
            }
            s.player.position.z
        };
        assert!(
            sprint > walk + 0.5,
            "sprint z={sprint} must clearly beat walk z={walk}"
        );
    }

    /// A/D strafe at yaw 0: A (left) must push +X (east is on the left when
    /// facing south), D must push -X.
    #[test]
    fn strafe_keys_match_vanilla_sides() {
        let left = {
            let mut s = GameSession::new(flat_world(64, 1), Vec3::new(8.0, 64.0, 8.0));
            s.player.on_ground = true;
            s.input.left = true;
            for _ in 0..2 {
                s.tick();
            }
            s.player.position.x
        };
        let right = {
            let mut s = GameSession::new(flat_world(64, 1), Vec3::new(8.0, 64.0, 8.0));
            s.player.on_ground = true;
            s.input.right = true;
            for _ in 0..2 {
                s.tick();
            }
            s.player.position.x
        };
        assert!(left > 8.0, "A must strafe +X (left of south): {left}");
        assert!(right < 8.0, "D must strafe -X (right of south): {right}");
    }

    /// Camera eye sits at feet + 1.62 and looks along the view direction.
    #[test]
    fn camera_eye_target_uses_vanilla_eye_height() {
        let mut s = GameSession::new(World::new(), Vec3::new(3.0, 64.0, 9.0));
        s.pitch = 0.0;
        let (eye, target) = s.camera_eye_target();
        assert_eq!(eye[0], 3.0);
        assert!((eye[1] - 65.62).abs() < 1e-4, "eye height 1.62");
        assert_eq!(eye[2], 9.0);
        assert!(target[2] > eye[2], "yaw 0 looks +Z");
    }
}

#[cfg(test)]
mod experience_state_tests {
    use super::*;

    #[test]
    fn set_experience_decodes_official_26_3_stream_samples() {
        // Official STREAM_CODEC construction: progress=1/7,total=1,level=0.
        let first = decode_set_experience(&[0x3e, 0x12, 0x49, 0x25, 0x00, 0x01]).unwrap();
        assert_eq!(first.progress.to_bits(), (1.0f32 / 7.0).to_bits());
        assert_eq!(first.level, 0);
        assert_eq!(first.total_experience, 1);

        // Distinct values prove the two VarInt fields are not swapped.
        let second = decode_set_experience(&[0x3f, 0x00, 0x00, 0x00, 0x07, 0x7b]).unwrap();
        assert_eq!(second.progress, 0.5);
        assert_eq!(second.level, 7);
        assert_eq!(second.total_experience, 123);
    }

    #[test]
    fn set_experience_rejects_truncation_trailing_and_invalid_varints() {
        assert_eq!(decode_set_experience(&[]), None);
        assert_eq!(decode_set_experience(&[0; 5]), None, "missing total XP VarInt");
        assert_eq!(decode_set_experience(&[0; 4]), None, "missing level and total XP");
        assert_eq!(decode_set_experience(&[0; 4].into_iter().chain([0, 0, 0]).collect::<Vec<_>>()), None,
            "trailing payload bytes are rejected");
        assert_eq!(decode_set_experience(&[0, 0, 0, 0, 0x80]), None, "truncated VarInt");
        assert_eq!(decode_set_experience(&[0, 0, 0, 0, 0x80, 0x80, 0x80, 0x80, 0x10, 0]), None,
            "overflowing fifth VarInt byte");
        assert_eq!(decode_set_experience(&[0, 0, 0, 0, 0x80, 0x80, 0x80, 0x80, 0x80, 0x00, 0]), None,
            "more than five VarInt bytes");
    }

    #[test]
    fn experience_snapshot_is_generation_scoped_and_clears_on_disconnect() {
        let first = ExperienceState { progress: 1.0 / 7.0, level: 0, total_experience: 1 };
        let second = ExperienceState { progress: 0.5, level: 7, total_experience: 123 };
        let mut state = NetState::default();
        assert_eq!(state.experience(), None);

        state.begin_connection_generation(3);
        state.update_experience(3, first);
        assert_eq!(state.experience(), Some(first));

        state.begin_connection_generation(4);
        assert_eq!(state.experience(), None, "new connection cannot reuse stale XP");
        state.update_experience(3, first);
        assert_eq!(state.experience(), None, "stale connection update is ignored");
        state.update_experience(4, second);
        state.clear_connection_generation(3);
        assert_eq!(state.experience(), Some(second), "old connection cleanup cannot clear new XP");
        state.clear_connection_generation(4);
        assert_eq!(state.experience(), None, "disconnect clears authoritative XP");
    }

    #[test]
    fn native_survival_packets_decode_health_air_and_local_attributes() {
        let mut health = 18.5f32.to_be_bytes().to_vec();
        health.push(17); // food VarInt
        health.extend_from_slice(&3.25f32.to_be_bytes());
        assert_eq!(decode_set_health(&health), Some((18.5, 17, 3.25)));
        assert_eq!(decode_set_health(&health[..8]), None);

        // CB 101: entity 42, shared flags (index 0/BYTE), air (index 1/INT), terminator.
        assert_eq!(decode_local_air_metadata(&[42, 0, 0, 0, 1, 1, 240, 1, 0xff], 42), Some(240));
        assert_eq!(decode_local_air_metadata(&[42, 1, 1, 0xec, 0xff, 0xff, 0xff, 0x0f, 0xff], 42), Some(-20));
        assert_eq!(decode_local_air_metadata(&[41, 1, 0xff], 42), None);
        assert_eq!(decode_respawn_data_to_keep(&[0, 0, 3]), None, "a three-byte fragment is not a complete Native Respawn packet");

        // CB 134: entity 42, with Native raw registry IDs and modifier streams.
        fn append_attr(out: &mut Vec<u8>, id: u8, base: f64, mods: &[(&str, f64, u8)]) {
            out.push(id); out.extend_from_slice(&base.to_be_bytes()); out.push(mods.len() as u8);
            for (modifier_id, amount, operation) in mods {
                out.push(modifier_id.len() as u8); out.extend_from_slice(modifier_id.as_bytes());
                out.extend_from_slice(&amount.to_be_bytes()); out.push(*operation);
            }
        }
        let sprint = 0.30000001192092896;
        let mut attrs = vec![42, 7];
        append_attr(&mut attrs, 1, 5.0, &[]); // armor
        append_attr(&mut attrs, 23, 40.0, &[]); // max health
        append_attr(&mut attrs, 26, 0.10000000149011612, &[
            ("minecraft:speed", 0.2, 0), ("minecraft:sprinting", sprint, 2),
        ]);
        append_attr(&mut attrs, 18, 0.08, &[("minecraft:gravity_adjust", -0.03, 0)]);
        append_attr(&mut attrs, 19, 0.41999998688697815, &[("minecraft:jump_adjust", 0.1, 0)]);
        append_attr(&mut attrs, 31, 0.3, &[("minecraft:sneak_adjust", 0.2, 0)]);
        append_attr(&mut attrs, 33, 0.6, &[("minecraft:step_adjust", 0.4, 0)]);
        let decoded = decode_local_survival_attributes(&attrs, 42).unwrap();
        assert_eq!(decoded.armor, Some(crate::physics::AttributeValue { base: 5.0, effective: 5.0 }));
        assert_eq!(decoded.max_health, Some(crate::physics::AttributeValue { base: 40.0, effective: 40.0 }));
        let speed = decoded.movement_speed.unwrap();
        assert_eq!(speed.value.base, 0.10000000149011612);
        assert!((speed.value.effective - 0.3900000059604645).abs() < 0.000001);
        assert!((speed.effective_without_sprint - 0.3000000014901161).abs() < 0.000001);
        assert_eq!(speed.sprint_modifier, Some(sprint));
        assert!((decoded.gravity.unwrap().effective - 0.05).abs() < 0.000001);
        assert!((decoded.jump_strength.unwrap().effective - 0.5199999868869782).abs() < 0.000001);
        assert!((decoded.sneaking_speed.unwrap().effective - 0.5).abs() < 0.000001);
        assert!((decoded.step_height.unwrap().effective - 1.0).abs() < 0.000001);
        assert_eq!(decode_local_survival_attributes(&attrs, 41), None);

        // Native operation order: (5 + 2), then add 50% of the post-add
        // value, then multiply by (1 + 10%) = 11.55.
        let mut modified_attrs = vec![42, 1, 1];
        modified_attrs.extend_from_slice(&5.0f64.to_be_bytes());
        modified_attrs.push(3);
        for (amount, op) in [(2.0f64, 0u8), (0.5, 1), (0.1, 2)] {
            modified_attrs.push(1); modified_attrs.push(b'x');
            modified_attrs.extend_from_slice(&amount.to_be_bytes()); modified_attrs.push(op);
        }
        let decoded = decode_local_survival_attributes(&modified_attrs, 42).unwrap();
        let armor = decoded.armor.unwrap();
        assert_eq!(armor.base, 5.0);
        assert!((armor.effective - 11.55).abs() < 0.0001);

        // Native RangedAttribute limits: armor [0,30], max_health [1,1024].
        let mut extreme = vec![42, 2, 1];
        extreme.extend_from_slice(&1000.0f64.to_be_bytes()); extreme.push(0);
        extreme.push(23); extreme.extend_from_slice(&0.0f64.to_be_bytes()); extreme.push(0);
        let decoded = decode_local_survival_attributes(&extreme, 42).unwrap();
        assert_eq!(decoded.armor.unwrap().effective, 30.0);
        assert_eq!(decoded.max_health.unwrap().effective, 1.0);

        // Native modifiers use the unclamped raw base; sanitize only the
        // resulting value. A negative additive modifier brings armor back in range.
        let mut raw_base = vec![42, 1, 1];
        raw_base.extend_from_slice(&40.0f64.to_be_bytes());
        raw_base.push(1);
        raw_base.push(1); raw_base.push(b'x');
        raw_base.extend_from_slice(&(-20.0f64).to_be_bytes()); raw_base.push(0);
        let decoded = decode_local_survival_attributes(&raw_base, 42).unwrap();
        let armor = decoded.armor.unwrap();
        assert_eq!(armor.base, 40.0);
        assert_eq!(armor.effective, 20.0);
    }

    #[test]
    fn survival_status_is_connection_scoped_and_clears_on_respawn_disconnect() {
        let mut state = NetState::default();
        state.begin_connection_generation(5);
        state.update_health_packet(5, &[0x41, 0xa0, 0, 0, 20, 0x40, 0xa0, 0, 0]);
        assert_eq!(state.survival_status().health, 20.0);
        state.begin_connection_generation(6);
        assert_eq!(state.survival_status(), SurvivalStatusState::default());
        state.update_air(5, 0);
        assert_eq!(state.survival_status().air, 300, "stale generation is ignored");
        state.update_air(6, 0);
        assert_eq!(state.survival_status().air, 0);
        state.update_air(6, -20);
        assert_eq!(state.survival_status().air, -20, "negative native drowning counter is retained");
        state.clear_connection_generation(5);
        assert_eq!(state.survival_status().air, -20, "old cleanup cannot clear current generation");
        state.survival_status.armor = 11.55; // base 5 plus 3 native modifiers
        state.survival_status.armor_base = 5.0;
        state.survival_status.max_health = 40.0;
        state.survival_status.max_health_base = 20.0;
        state.survival_status.health = 6.5;
        state.survival_status.food = 8;
        state.survival_status.saturation = 1.0;
        state.movement_attributes = crate::physics::PlayerMovementAttributes {
            movement_speed: crate::physics::AttributeValue { base: 0.1, effective: 0.39 },
            movement_speed_without_sprint: 0.3,
            sprint_modifier: Some(0.3),
            gravity: crate::physics::AttributeValue { base: 0.08, effective: 0.05 },
            jump_strength: crate::physics::AttributeValue { base: 0.42, effective: 0.52 },
            sneaking_speed: crate::physics::AttributeValue { base: 0.3, effective: 0.5 },
            step_height: crate::physics::AttributeValue { base: 0.6, effective: 1.0 },
        };
        state.update_experience(6, ExperienceState { progress: 0.5, level: 2, total_experience: 12 });
        state.apply_respawn_data_to_keep(6, 0x03);
        assert_eq!(state.survival_status().air, -20);
        assert_eq!(state.survival_status().health, 6.5);
        assert!((state.survival_status().armor - 11.55).abs() < 0.0001);
        assert_eq!(state.survival_status().max_health, 40.0);
        assert_eq!(state.survival_status().food, 20);
        assert_eq!(state.experience(), None);
        assert_eq!(state.movement_attributes().movement_speed.effective, 0.39, "keep modifier bit retains movement modifiers");
        assert_eq!(state.movement_attributes().step_height.effective, 1.0);
        state.apply_respawn_data_to_keep(6, 0);
        assert_eq!(state.survival_status().armor, 5.0, "assignBaseValues keeps base but removes modifiers");
        assert_eq!(state.survival_status().max_health, 20.0, "effective max health falls back to retained base");
        assert_eq!(state.survival_status().armor_base, 5.0);
        assert_eq!(state.survival_status().max_health_base, 20.0);
        assert_eq!(state.survival_status().health, 20.0);
        assert_eq!(state.survival_status().air, 300);
        let movement = state.movement_attributes();
        assert_eq!(movement.movement_speed.effective, movement.movement_speed.base);
        assert_eq!(movement.movement_speed_without_sprint, movement.movement_speed.base);
        assert_eq!(movement.sprint_modifier, None);
        assert_eq!(movement.gravity.effective, movement.gravity.base);
        assert_eq!(movement.jump_strength.effective, movement.jump_strength.base);
        assert_eq!(movement.sneaking_speed.effective, movement.sneaking_speed.base);
        assert_eq!(movement.step_height.effective, movement.step_height.base);
        state.clear_connection_generation(6);
        assert_eq!(state.survival_status(), SurvivalStatusState::default());
    }

    #[test]
    fn active_connection_attributes_reach_player_physics_on_session_tick() {
        let mut session = GameSession::new(World::new(), Vec3::new(0.0, 64.0, 0.0));
        let expected = crate::physics::PlayerMovementAttributes {
            movement_speed: crate::physics::AttributeValue { base: 0.1, effective: 0.39 },
            movement_speed_without_sprint: 0.3,
            sprint_modifier: Some(0.3),
            gravity: crate::physics::AttributeValue { base: 0.08, effective: 0.05 },
            jump_strength: crate::physics::AttributeValue { base: 0.42, effective: 0.6 },
            sneaking_speed: crate::physics::AttributeValue { base: 0.3, effective: 0.5 },
            step_height: crate::physics::AttributeValue { base: 0.6, effective: 1.0 },
        };
        {
            let mut net = session.net.lock().unwrap();
            net.begin_connection_generation(12);
            net.update_local_attributes(12, DecodedLocalAttributes {
                movement_speed: Some(MovementSpeedAttribute {
                    value: expected.movement_speed,
                    effective_without_sprint: expected.movement_speed_without_sprint,
                    sprint_modifier: expected.sprint_modifier,
                }),
                gravity: Some(expected.gravity),
                jump_strength: Some(expected.jump_strength),
                sneaking_speed: Some(expected.sneaking_speed),
                step_height: Some(expected.step_height),
                ..DecodedLocalAttributes::default()
            });
        }
        session.tick();
        assert_eq!(session.player.attributes, expected);
    }

    #[test]
    fn audio_fifo_preserves_stop_under_pressure_and_connection_generation_boundaries() {
        let play = |event: &str| crate::audio::SoundCommand::Play {
            event: event.to_owned(),
            category: crate::audio::SoundSource::Blocks,
            position: Some([0.0, 0.0, 0.0]),
            source_entity: None,
            volume: 1.0,
            pitch: 1.0,
            seed: 0,
        };
        let stop = crate::audio::SoundCommand::Stop { category: None, event: None };
        let mut net = NetState::default();
        net.begin_connection_generation(21);
        assert_eq!(net.drain_audio(), vec![stop.clone()]);
        for i in 0..600 { assert!(net.queue_audio(21, play(&format!("minecraft:step_{i}")))); }
        assert!(net.queue_audio(21, stop.clone()));
        let queued = net.drain_audio();
        assert_eq!(queued.len(), 601);
        assert_eq!(queued.last(), Some(&stop));

        assert!(net.queue_audio(21, play("minecraft:old_generation")));
        net.begin_connection_generation(22);
        assert_eq!(net.drain_audio(), vec![stop.clone()], "reconnect replaces stale plays with an all-stop");
        assert!(!net.queue_audio(21, play("minecraft:stale")));
        assert!(net.queue_audio(22, play("minecraft:current")));
        net.clear_connection_generation(21);
        assert_eq!(net.drain_audio(), vec![play("minecraft:current")], "old worker cleanup cannot stop the new session");
        net.clear_connection_generation(22);
        assert_eq!(net.drain_audio(), vec![stop], "active voices receive a stop when the current connection ends");
    }
}
