//! C4 game session (E54): the glue between the windowed renderer, the input
//! system, C2's vanilla player physics and the live 26.3 connection.
//!
//! Layout:
//!  * [`GameSession`] owns the local player state (C2 [`PlayerPhysics`] +
//!    yaw/pitch + keyboard state) and ticks it at a fixed 20 TPS, exactly the
//!    server's tick rate. Eye height 1.62 (vanilla standing eye offset).
//!  * [`spawn_net_thread`] drives a background tokio runtime that reports the
//!    latest position/rotation to the server every 50 ms (SB 31
//!    `move_player_pos_rot`, the vanilla client's position report cadence)
//!    and folds late-arriving CB 46 chunk payloads into the shared world —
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

use crate::client::{GameEvent, LiveClient};
use crate::packet_ids::*;
use crate::physics::{self, PlayerPhysics, Vec3};
use crate::world::{
    decode_add_entity, decode_block_update, decode_forget_level_chunk,
    decode_level_chunk_with_light, decode_light_update, decode_move_entity_pos, decode_remove_entities,
    decode_teleport_entity_pos, EntityTable, World,
};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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

/// Position/rotation state the session publishes for the net thread
/// (opaque: read through `snapshot`, written only by `GameSession`), plus the
/// E68 serverbound outbox (hotbar selection / container clicks).
pub struct NetState {
    snapshot: Option<NetSnapshot>,
    outbox: std::collections::VecDeque<(u32, Vec<u8>)>,
}

/// The live game session: player physics + look angles + input + shared world.
pub struct GameSession {
    pub world: Arc<Mutex<World>>,
    pub player: PlayerPhysics,
    pub yaw: f32,
    pub pitch: f32,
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
    pub ticks: u64,
}

/// Session tick rate: vanilla is 20 TPS and rust_server's game loop ticks at
/// 20 TPS, so the client integrates physics at the same fixed rate.
pub const SESSION_TPS: u64 = 20;
/// Milliseconds per tick (1000 / 20).
pub const TICK_MS: u64 = 1000 / SESSION_TPS;

impl Default for NetState {
    fn default() -> Self {
        NetState { snapshot: None, outbox: std::collections::VecDeque::new() }
    }
}

impl NetState {
    /// The latest published snapshot, if any.
    pub fn snapshot(&self) -> Option<NetSnapshot> {
        self.snapshot
    }

    /// Publish the latest position/rotation without dropping the outbox.
    pub fn publish(&mut self, snap: NetSnapshot) {
        self.snapshot = Some(snap);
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
}

impl GameSession {
    /// Create a session over `world`, spawning the player at `spawn`.
    /// Returns the session plus the shared net state + world-dirty flag the
    /// net thread and the renderer communicate through.
    pub fn new(world: World, spawn: Vec3) -> Self {
        let net = Arc::new(Mutex::new(NetState::default()));
        let dirty = Arc::new(AtomicBool::new(true)); // first frame must mesh
        GameSession {
            world: Arc::new(Mutex::new(world)),
            player: PlayerPhysics::new(spawn),
            yaw: 0.0,
            // Spawn looking down. Vanilla pitch is POSITIVE-down (xRot: +90
            // = straight down, -90 = straight up — see the view_dir pin), so
            // +35 tilts the view onto the terrain below the fall path.
            pitch: 35.0,
            input: InputState::default(),
            selected_slot: 0,
            net,
            world_dirty: dirty,
            entities: Arc::new(Mutex::new(EntityTable::default())),
            entities_dirty: Arc::new(AtomicBool::new(false)),
            inventory: Arc::new(Mutex::new(crate::inventory::InventoryState::default())),
            mining: Arc::new(Mutex::new(crate::mining::MiningState::default())),
            chat: Arc::new(Mutex::new(crate::chat::ChatHistory::default())),
            ticks: 0,
        }
    }

    pub fn net_state(&self) -> Arc<Mutex<NetState>> {
        self.net.clone()
    }

    /// Queue one serverbound game packet (E68: SB 47 / SB 17 / SB 18).
    pub fn queue_packet(&self, id: u32, payload: Vec<u8>) {
        if let Ok(mut net) = self.net.lock() {
            net.queue(id, payload);
        }
    }

    /// Apply mouse motion (pixels) to yaw/pitch. Called per render frame,
    /// not per tick (vanilla applies look per frame too).
    pub fn apply_mouse(&mut self, dx: f64, dy: f64) {
        self.apply_mouse_with_sensitivity(dx, dy, 0.5);
    }

    pub fn apply_mouse_with_sensitivity(&mut self, dx: f64, dy: f64, sensitivity: f32) {
        let scale = crate::renderer::options::mouse_sensitivity_degrees_per_pixel(sensitivity);
        self.yaw = (self.yaw + (dx as f32) * scale).rem_euclid(360.0);
        self.pitch = (self.pitch + (dy as f32) * scale).clamp(-90.0, 90.0);
    }

    /// Vanilla look direction from yaw/pitch (decompiled
    /// `Entity.getViewVector(1.0)` / `calculateViewVector`):
    /// x = -sin(yaw)*cos(pitch), y = -sin(pitch), z = cos(yaw)*cos(pitch).
    pub fn view_dir(&self) -> [f32; 3] {
        let (y, p) = (self.yaw.to_radians(), self.pitch.to_radians());
        [-y.sin() * p.cos(), -p.sin(), y.cos() * p.cos()]
    }

    /// One fixed 20 TPS physics tick: map keys to vanilla
    /// forward/strafe input, sprint = Ctrl+W, integrate C2 physics against
    /// the shared world, publish the net snapshot.
    pub fn tick(&mut self) {
        let forward = (self.input.forward as i32 - self.input.back as i32) as f32;
        let strafe = (self.input.left as i32 - self.input.right as i32) as f32;
        self.player.sprinting = self.input.sprint && forward > 0.0;
        let world = self.world.lock().unwrap();
        physics::tick(
            &mut self.player,
            &world,
            forward,
            strafe,
            self.yaw,
            self.pitch,
            self.input.jump,
            self.input.sneak,
        );
        drop(world);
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
        self.net.lock().unwrap().publish(snap);
        self.ticks += 1;
    }

    /// The FPS camera for the renderer: eye at feet + the **pose** eye height
    /// (1.62 standing / 1.27 crouching / 0.4 swimming, `Avatar.POSES`),
    /// looking along the view direction. `frame.rs`'s `Camera` is eye/target
    /// based, so the target is eye + dir.
    pub fn camera_eye_target(&self) -> ([f32; 3], [f32; 3]) {
        let eye = [
            self.player.position.x as f32,
            (self.player.position.y + self.player.eye_height()) as f32,
            self.player.position.z as f32,
        ];
        let dir = self.view_dir();
        let target = [eye[0] + dir[0], eye[1] + dir[1], eye[2] + dir[2]];
        (eye, target)
    }
}

/// Spawn the background network thread for a live session: report position
/// at the vanilla 50 ms cadence, fold CB 42 chunks into the shared world,
/// count received packets for the debug HUD. Stops when `stop` is set or the
/// connection dies.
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
    stop: Arc<AtomicBool>,
    packets_seen: Arc<AtomicU64>,
    chunks_seen: Arc<AtomicU64>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().expect("net thread runtime");
        rt.block_on(async move {
            let mut live = live;
            let mut last_report = Instant::now();
            loop {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                // vanilla position report cadence: one per server tick (50 ms).
                if last_report.elapsed().as_millis() >= 50 {
                    last_report = Instant::now();
                    // E68: flush queued serverbound packets first.
                    let queued = net.lock().unwrap().drain_outbox();
                    for (id, payload) in queued {
                        if live.send_game_packet(id, &payload).await.is_err() {
                            stop.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                    let snap = net.lock().unwrap().snapshot;
                    if let Some(s) = snap {
                        if live
                            .send_move_player_pos_rot(s.pos, s.yaw, s.pitch, s.on_ground)
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                }
                for ev in live.poll_game_events(Duration::from_millis(10)).await {
                    packets_seen.fetch_add(1, Ordering::Relaxed);
                    match ev {
                        GameEvent::Chunk { payload, .. } => {
                            let chunk = decode_level_chunk_with_light(&payload);
                            world.lock().unwrap().insert_chunk(chunk);
                            chunks_seen.fetch_add(1, Ordering::Relaxed);
                            dirty.store(true, Ordering::Relaxed);
                        }
                        GameEvent::Packet { id, payload } => match id {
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
                            CB_CONTAINER_SET_CONTENT => {
                                if let Some((cid, state, slots, carried)) =
                                    crate::inventory::decode_set_content(&payload)
                                {
                                    inventory
                                        .lock()
                                        .unwrap()
                                        .apply_content(cid, state, slots, carried);
                                }
                            }
                            CB_CONTAINER_SET_SLOT => {
                                if let Some((cid, state, slot, stack)) =
                                    crate::inventory::decode_set_slot(&payload)
                                {
                                    inventory
                                        .lock()
                                        .unwrap()
                                        .apply_slot(cid, state, slot, stack);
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
            }
            stop.store(true, Ordering::Relaxed);
        });
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::physics::Vec3;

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
