//! Owns the local server's Tokio runtime for the full world session.

use rust_server::{LocalServerHandle, LocalWorldConfig};
use std::net::SocketAddr;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread::{self, JoinHandle};
use tokio::sync::oneshot;

#[derive(Debug)]
pub enum IntegratedServerEvent {
    Ready(SocketAddr),
    Failed(String),
    Stopped(Result<(), String>),
}

/// The runtime thread stays alive while the server handle owns its listener and
/// connection tasks. The UI only sends stop requests and polls completion.
pub struct IntegratedServerController {
    stop: Option<oneshot::Sender<()>>,
    events: Receiver<IntegratedServerEvent>,
    worker: Option<JoinHandle<()>>,
    pending_event: Option<IntegratedServerEvent>,
    stopped: bool,
}

impl IntegratedServerController {
    pub fn start(config: LocalWorldConfig) -> Result<Self, String> {
        let (stop, stop_rx) = oneshot::channel();
        let (events_tx, events) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("integrated-minecraft-server".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        let _ = events_tx.send(IntegratedServerEvent::Failed(format!("Start server runtime: {error}")));
                        let _ = events_tx.send(IntegratedServerEvent::Stopped(Err(error.to_string())));
                        return;
                    }
                };
                runtime.block_on(async move {
                    let handle = match LocalServerHandle::start(config).await {
                        Ok(handle) => handle,
                        Err(error) => {
                            let message = error.to_string();
                            let _ = events_tx.send(IntegratedServerEvent::Failed(message.clone()));
                            let _ = events_tx.send(IntegratedServerEvent::Stopped(Err(message)));
                            return;
                        }
                    };
                    let address = handle.local_addr();
                    if events_tx.send(IntegratedServerEvent::Ready(address)).is_err() {
                        let result = handle.shutdown().await.map_err(|error| error.to_string());
                        let _ = events_tx.send(IntegratedServerEvent::Stopped(result));
                        return;
                    }
                    let _ = stop_rx.await;
                    let result = handle.shutdown().await.map_err(|error| error.to_string());
                    let _ = events_tx.send(IntegratedServerEvent::Stopped(result));
                });
            })
            .map_err(|error| format!("Start integrated server worker: {error}"))?;
        Ok(Self { stop: Some(stop), events, worker: Some(worker), pending_event: None, stopped: false })
    }

    pub fn request_shutdown(&mut self) {
        if let Some(stop) = self.stop.take() { let _ = stop.send(()); }
    }

    pub fn try_event(&mut self) -> Result<IntegratedServerEvent, TryRecvError> {
        let event = match self.pending_event.take() {
            Some(event) => event,
            None => match self.events.try_recv() {
                Ok(event) => event,
                Err(TryRecvError::Disconnected) => {
                    if self.worker.as_ref().is_some_and(|worker| !worker.is_finished()) {
                        return Err(TryRecvError::Empty);
                    }
                    return self.join_after_worker_exit(IntegratedServerEvent::Stopped(Err(
                        "integrated server worker ended without a shutdown result".into(),
                    )));
                }
                Err(error) => return Err(error),
            },
        };
        if matches!(&event, IntegratedServerEvent::Stopped(_)) {
            if self.worker.as_ref().is_some_and(|worker| !worker.is_finished()) {
                self.pending_event = Some(event);
                return Err(TryRecvError::Empty);
            }
            return self.join_after_worker_exit(event);
        }
        Ok(event)
    }

    fn join_after_worker_exit(&mut self, event: IntegratedServerEvent) -> Result<IntegratedServerEvent, TryRecvError> {
        self.stopped = true;
        if let Some(worker) = self.worker.take() {
            if worker.join().is_err() {
                return Ok(IntegratedServerEvent::Stopped(Err("integrated server worker panicked".into())));
            }
        }
        Ok(event)
    }

    pub fn is_stopped(&self) -> bool { self.stopped }

    /// Final guard for event-loop failures or other exits that bypass the normal
    /// UI state machine. Called only after client network workers have joined.
    pub fn shutdown_blocking(&mut self) -> Result<(), String> {
        self.request_shutdown();
        loop {
            match self.try_event() {
                Ok(IntegratedServerEvent::Stopped(result)) => return result,
                Ok(IntegratedServerEvent::Ready(_)) | Ok(IntegratedServerEvent::Failed(_))
                | Err(TryRecvError::Empty) => thread::sleep(std::time::Duration::from_millis(10)),
                Err(TryRecvError::Disconnected) => return Err("integrated server event channel disconnected".into()),
            }
        }
    }
}

impl Drop for IntegratedServerController {
    fn drop(&mut self) {
        // Dropping the sender wakes the worker even if the UI exits unexpectedly;
        // normal shutdown still polls Stopped and joins explicitly.
        self.request_shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_server::{Difficulty, GameMode, LocalWorldConfig};
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    struct TestWorld(PathBuf);

    impl TestWorld {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "re-minecraft-integrated-client-{}-{}",
                std::process::id(),
                rand::random::<u64>()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestWorld {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn config(world: &TestWorld) -> LocalWorldConfig {
        LocalWorldConfig::new(
            world.0.clone(), "Integrated client test".into(), "42".into(),
            GameMode::Survival, Difficulty::Normal, false, false, false,
        )
    }

    fn wait_ready(server: &mut IntegratedServerController) -> SocketAddr {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            assert!(Instant::now() < deadline, "integrated server did not become ready");
            match server.try_event() {
                Ok(IntegratedServerEvent::Ready(address)) => return address,
                Ok(IntegratedServerEvent::Failed(error)) => panic!("integrated server failed: {error}"),
                Ok(IntegratedServerEvent::Stopped(result)) => panic!("server stopped before ready: {result:?}"),
                Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(10)),
                Err(TryRecvError::Disconnected) => panic!("integrated server worker disconnected"),
            }
        }
    }

    fn wait_stopped(server: &mut IntegratedServerController) -> Result<(), String> {
        server.request_shutdown();
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            assert!(Instant::now() < deadline, "integrated server did not stop");
            match server.try_event() {
                Ok(IntegratedServerEvent::Stopped(result)) => return result,
                Ok(IntegratedServerEvent::Ready(_)) | Ok(IntegratedServerEvent::Failed(_))
                | Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(10)),
                Err(TryRecvError::Disconnected) => return Err("event channel disconnected".into()),
            }
        }
    }

    fn connect_live(address: SocketAddr) -> crate::client::ClientResult {
        let (result, live) = attempt_live(address);
        assert!(result.connected && result.logged_in && result.finish_configuration,
            "normal LiveClient connection failed: {result:?}");
        drop(live.expect("successful login keeps the live connection"));
        result
    }

    fn attempt_live(address: SocketAddr) -> (crate::client::ClientResult, Option<crate::client::LiveClient>) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(crate::client::LiveClient::connect(
            &address.ip().to_string(), address.port(), "IntegratedTest", false,
        ))
    }

    #[test]
    fn normal_live_client_admission_saves_uuid_player_and_reopens_world() {
        use md5::Digest;

        let world = TestWorld::new();
        let mut server = IntegratedServerController::start(config(&world)).unwrap();
        connect_live(wait_ready(&mut server));
        wait_stopped(&mut server).expect("disconnect cleanup and world save succeed");

        let mut digest = md5::Md5::new();
        digest.update(b"OfflinePlayer:IntegratedTest");
        let mut uuid: [u8; 16] = digest.finalize().into();
        uuid[6] = (uuid[6] & 0x0f) | 0x30;
        uuid[8] = (uuid[8] & 0x3f) | 0x80;
        let hex = hex::encode(uuid);
        let player_id = format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32]);
        let player_file = world.0.join("playerdata").join(format!("{player_id}.dat"));
        assert!(player_file.is_file(),
            "normal offline admission must save UUID-keyed playerdata before shutdown completes");
        assert!(std::fs::metadata(&player_file).unwrap().len() > 0,
            "UUID playerdata must contain the saved player state");

        let saved_playerdata = std::fs::read(&player_file).unwrap();
        let corrupt_playerdata = [0u8, 1, 2, 3];
        std::fs::write(&player_file, corrupt_playerdata).unwrap();

        let mut corrupt_reopen = IntegratedServerController::start(config(&world)).unwrap();
        let address = wait_ready(&mut corrupt_reopen);
        let (rejected, live) = attempt_live(address);
        drop(live);
        wait_stopped(&mut corrupt_reopen).expect("corrupt player read must not break server shutdown");
        assert!(
            !rejected.finish_configuration
                && rejected.local_player_entity_id.is_none()
                && rejected.player_position.is_none(),
            "malformed persisted player state must prevent configuration completion and play admission: {rejected:?}"
        );
        assert_eq!(std::fs::read(&player_file).unwrap(), corrupt_playerdata,
            "failed UUID playerdata load must not overwrite the source file");

        std::fs::write(&player_file, &saved_playerdata).unwrap();
        let mut reopened = IntegratedServerController::start(config(&world)).unwrap();
        connect_live(wait_ready(&mut reopened));
        wait_stopped(&mut reopened).expect("reopened world shuts down cleanly");
    }

    fn connect_flat_spawn(address: SocketAddr) -> (crate::client::ClientResult, crate::client::PlayerPosition) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let (result, mut live) = crate::client::LiveClient::connect(
                &address.ip().to_string(), address.port(), "IntegratedTest", false,
            ).await;
            assert!(result.connected && result.logged_in && result.finish_configuration,
                "normal LiveClient connection failed: {result:?}");
            let min_y = result.initial_spawn_info.as_ref()
                .and_then(|spawn| spawn.dimension.valid_bounds())
                .map_or(-64, |(min_y, _)| min_y);
            assert_eq!(min_y, -64, "Native default flat keeps overworld dimension bounds");
            let spawn_info = result.initial_spawn_info.as_ref().unwrap();
            assert!(spawn_info.is_flat);
            assert_eq!(spawn_info.sea_level, -63);
            assert_eq!(spawn_info.dimension.dimension_key, "minecraft:overworld");
            assert_eq!(spawn_info.dimension.holder_id, 0);
            let mut decoded = crate::world::World::new();
            for payload in &result.chunk_payloads {
                decoded.insert_chunk(crate::world::decode_level_chunk_with_light_at(payload, min_y));
            }
            // Wire chunk palettes carry block-state ids, not block ids:
            // grass_block default state is 9 (block id 8).
            assert_eq!(decoded.block(8, -61, 8), Some(9),
                "real flat chunk payload must decode grass at absolute Y=-61");
            assert_eq!(decoded.block(8, -60, 8), Some(crate::mining::AIR));
            assert_eq!(decoded.block(8, -65, 8), None);
            assert_eq!(decoded.block(8, 320, 8), None);
            let mut live = live.expect("successful login keeps the live connection");
            let deadline = Instant::now() + Duration::from_secs(120);
            loop {
                assert!(Instant::now() < deadline, "flat client did not receive authoritative spawn");
                for event in live.poll_game_events(Duration::from_millis(100)).await {
                    if let crate::client::GameEvent::PlayerPosition(position) = event {
                        return (result, position);
                    }
                }
            }
        })
    }

    #[test]
    fn flat_world_live_client_saves_and_cold_reopens_at_native_spawn() {
        let world = TestWorld::new();
        let mut flat = config(&world);
        flat.world_preset = rust_server::WorldPreset::Flat;
        let mut server = IntegratedServerController::start(flat.clone()).unwrap();
        let (_, spawn) = connect_flat_spawn(wait_ready(&mut server));
        let (x, y, z) = spawn.pos;
        assert_eq!((x, y, z), (8.5, -60.0, 8.5));
        wait_stopped(&mut server).expect("flat world normal-exit save succeeds");

        let sidecar = rust_server::sidecar_path(&world.0);
        let saved = rust_server::WorldGenSavedData::read(&sidecar).unwrap();
        assert_eq!(saved.seed(), 42);
        assert_eq!(
            rust_server::WorldgenPlan::from_saved_data(&saved).unwrap().profile(),
            rust_server::DimensionProfile::FLAT,
        );
        let mut storage = rust_server::WorldStorage::try_open_with_seed(&world.0, 99).unwrap();
        let chunk = storage.load_chunk_checked(0, 0).unwrap().expect("flat spawn chunk saved");
        assert_eq!(chunk.sections[0].y, -4);
        assert_eq!(chunk.sections[23].y, 19);
        assert_eq!(chunk.block_at(8, -61, 8), rust_server::GRASS_BLOCK);
        assert_eq!(chunk.height_surface(8, 8), -60);
        let level = rust_server::WorldStorage::read_level_checked(&world.0).unwrap().unwrap();
        assert_eq!((level.shared_spawn.x, level.shared_spawn.y, level.shared_spawn.z), (8, -60, 8));

        flat.world_preset = rust_server::WorldPreset::Normal;
        let mut reopened = IntegratedServerController::start(flat).unwrap();
        let (_, spawn) = connect_flat_spawn(wait_ready(&mut reopened));
        assert_eq!(spawn.pos, (8.5, -60.0, 8.5));
        wait_stopped(&mut reopened).expect("cold flat reopen succeeds");
        assert_eq!(
            rust_server::WorldGenSavedData::read(&sidecar).unwrap().root(),
            saved.root(),
        );
    }

    #[test]
    fn startup_failure_is_joined_and_a_new_controller_can_retry() {
        let world = TestWorld::new();
        let mut invalid = config(&world);
        invalid.level_name.clear();
        let mut failed = IntegratedServerController::start(invalid.clone()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut saw_failure = false;
        let mut saw_stopped = false;
        while Instant::now() < deadline && !saw_stopped {
            match failed.try_event() {
                Ok(IntegratedServerEvent::Failed(_)) => saw_failure = true,
                Ok(IntegratedServerEvent::Stopped(Err(_))) => saw_stopped = true,
                Ok(IntegratedServerEvent::Stopped(Ok(()))) => panic!("invalid config unexpectedly started"),
                Ok(IntegratedServerEvent::Ready(_)) => panic!("invalid config unexpectedly became ready"),
                Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(10)),
                Err(TryRecvError::Disconnected) => panic!("failed worker disconnected before terminal event"),
            }
        }
        assert!(saw_failure && saw_stopped, "startup failure must report and join its worker");
        assert!(failed.is_stopped());

        let mut retry = IntegratedServerController::start(config(&world)).unwrap();
        let address = wait_ready(&mut retry);
        assert!(address.ip().is_loopback());
        wait_stopped(&mut retry).expect("retry shuts down cleanly");
    }
}
