//! Owns the local server's Tokio runtime for the full world session.

use rust_server::{local_server::LocalServerEvent, LocalServerHandle, LocalWorldConfig};
use std::net::SocketAddr;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread::{self, JoinHandle};
use tokio::sync::mpsc as tokio_mpsc;

#[cfg(test)]
static ORPHANED_SAVE_FAILURES: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

async fn retain_orphaned_server_until_terminal(
    handle: &mut LocalServerHandle,
    initial: Option<LocalServerEvent>,
) {
    let mut event = match initial {
        Some(event) => event,
        None => handle.shutdown_attempt().await,
    };
    loop {
        match event {
            LocalServerEvent::ShutdownAttemptFailed { attempt, error } => {
                #[cfg(test)]
                ORPHANED_SAVE_FAILURES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                eprintln!("[integrated-server] controller channel closed; save attempt {attempt} failed; retaining runtime/world lock and retrying: {error}");
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                if let Err(retry_error) = handle.retry_shutdown() {
                    eprintln!("[integrated-server] orphaned retry request failed; retaining runtime/world lock while awaiting runner terminal state: {retry_error}");
                }
                event = handle.next_event().await;
            }
            LocalServerEvent::Stopped(_) | LocalServerEvent::StoppedWithoutSaving => return,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum ServerCommand {
    BeginShutdown,
    RetrySave,
    ForceStop,
}

#[derive(Debug)]
pub enum IntegratedServerEvent {
    Ready(SocketAddr),
    Failed(String),
    ShutdownAttemptFailed { attempt: u64, error: String },
    Stopped(Result<(), String>),
    StoppedWithoutSaving,
}

/// The runtime thread stays alive while the server handle owns its listener and
/// connection tasks. The UI only sends stop requests and polls completion.
pub struct IntegratedServerController {
    host_stream: std::sync::Arc<std::sync::Mutex<Option<std::net::TcpStream>>>,
    commands: Option<tokio_mpsc::UnboundedSender<ServerCommand>>,
    events: Receiver<IntegratedServerEvent>,
    worker: Option<JoinHandle<()>>,
    pending_event: Option<IntegratedServerEvent>,
    stopped: bool,
    shutdown_started: bool,
    retry_pending: Option<(u64, String)>,
}

impl IntegratedServerController {
    pub fn start(config: LocalWorldConfig) -> Result<Self, String> {
        let (commands, mut command_rx) = tokio_mpsc::unbounded_channel();
        let (events_tx, events) = mpsc::channel();
        let host_stream = std::sync::Arc::new(std::sync::Mutex::new(None));
        let worker_host_stream = host_stream.clone();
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
                    let mut handle = match LocalServerHandle::start(config).await {
                        Ok(handle) => handle,
                        Err(error) => {
                            let message = error.to_string();
                            let _ = events_tx.send(IntegratedServerEvent::Failed(message.clone()));
                            let _ = events_tx.send(IntegratedServerEvent::Stopped(Err(message)));
                            return;
                        }
                    };
                    let address = handle.local_addr();
                    *worker_host_stream.lock().unwrap_or_else(|error| error.into_inner()) = handle.take_host_stream();
                    if events_tx.send(IntegratedServerEvent::Ready(address)).is_err() {
                        retain_orphaned_server_until_terminal(&mut handle, None).await;
                        return;
                    }
                    loop {
                        let Some(command) = command_rx.recv().await else {
                            // Keep Tokio's runtime, server handle, world state,
                            // and world lock alive through shutdown. A closed UI
                            // channel is not authorization to abandon in-memory
                            // data or force-stop the server.
                            retain_orphaned_server_until_terminal(&mut handle, None).await;
                            return;
                        };
                        let event = match command {
                            ServerCommand::BeginShutdown => handle.shutdown_attempt().await,
                            ServerCommand::RetrySave => match handle.retry_shutdown() {
                                Ok(()) => handle.next_event().await,
                                Err(error) => LocalServerEvent::Stopped(Err(error)),
                            },
                            ServerCommand::ForceStop => match handle.force_stop() {
                                Ok(()) => handle.next_event().await,
                                Err(error) => LocalServerEvent::Stopped(Err(error)),
                            },
                        };
                        let terminal = match event {
                            LocalServerEvent::ShutdownAttemptFailed { attempt, error } => {
                                if events_tx.send(IntegratedServerEvent::ShutdownAttemptFailed { attempt, error: error.clone() }).is_err() {
                                    retain_orphaned_server_until_terminal(
                                        &mut handle,
                                        Some(LocalServerEvent::ShutdownAttemptFailed { attempt, error }),
                                    ).await;
                                    return;
                                }
                                false
                            }
                            LocalServerEvent::Stopped(result) => {
                                let result = result.map_err(|error| error.to_string());
                                let _ = events_tx.send(IntegratedServerEvent::Stopped(result));
                                true
                            }
                            LocalServerEvent::StoppedWithoutSaving => {
                                let _ = events_tx.send(IntegratedServerEvent::StoppedWithoutSaving);
                                true
                            }
                        };
                        if terminal { return; }
                    }
                });
            })
            .map_err(|error| format!("Start integrated server worker: {error}"))?;
        Ok(Self {
            host_stream,
            commands: Some(commands),
            events,
            worker: Some(worker),
            pending_event: None,
            stopped: false,
            shutdown_started: false,
            retry_pending: None,
        })
    }

    pub fn take_host_stream(&mut self) -> Option<std::net::TcpStream> {
        self.host_stream.lock().unwrap_or_else(|error| error.into_inner()).take()
    }

    pub fn request_shutdown(&mut self) {
        if self.shutdown_started || self.stopped { return; }
        if self.send_command(ServerCommand::BeginShutdown).is_ok() {
            self.shutdown_started = true;
        }
    }

    pub fn retry_shutdown(&mut self) -> Result<(), String> {
        if self.retry_pending.is_none() {
            return Err("no failed local world save is awaiting retry".into());
        }
        self.send_command(ServerCommand::RetrySave)?;
        self.retry_pending = None;
        Ok(())
    }

    pub fn force_stop(&mut self) -> Result<(), String> {
        if self.retry_pending.is_none() {
            return Err("force stop is only available after a failed local world save".into());
        }
        self.send_command(ServerCommand::ForceStop)?;
        self.retry_pending = None;
        Ok(())
    }

    fn send_command(&self, command: ServerCommand) -> Result<(), String> {
        self.commands.as_ref()
            .ok_or_else(|| "integrated server controller is already stopped".to_string())?
            .send(command)
            .map_err(|_| "integrated server worker is no longer accepting commands".to_string())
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
        if let IntegratedServerEvent::ShutdownAttemptFailed { attempt, error } = &event {
            self.retry_pending = Some((*attempt, error.clone()));
        }
        if matches!(&event, IntegratedServerEvent::Stopped(_) | IntegratedServerEvent::StoppedWithoutSaving) {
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
        self.retry_pending = None;
        self.commands.take();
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
        if let Some((attempt, error)) = self.retry_pending.as_ref() {
            self.pending_event = None;
            eprintln!("[integrated-server] event loop ended with save attempt {attempt} failed; retrying every second until a terminal save result: {error}");
            self.retry_shutdown_after_delay();
        }
        loop {
            match self.try_event() {
                Ok(IntegratedServerEvent::Stopped(result)) => return result,
                Ok(IntegratedServerEvent::StoppedWithoutSaving) => {
                    return Err("local server stopped without saving after explicit force confirmation".into());
                }
                Ok(IntegratedServerEvent::ShutdownAttemptFailed { attempt, error }) => {
                    eprintln!("[integrated-server] event loop ended with save attempt {attempt} failed; retaining owner and retrying every second without force: {error}");
                    self.retry_shutdown_after_delay();
                }
                Ok(IntegratedServerEvent::Ready(_)) | Ok(IntegratedServerEvent::Failed(_))
                | Err(TryRecvError::Empty) => thread::sleep(std::time::Duration::from_millis(10)),
                Err(TryRecvError::Disconnected) => return Err("integrated server event channel disconnected".into()),
            }
        }
    }

    fn retry_shutdown_after_delay(&mut self) {
        loop {
            thread::sleep(std::time::Duration::from_secs(1));
            match self.retry_shutdown() {
                Ok(()) => return,
                Err(error) => eprintln!("[integrated-server] automatic save retry request failed; retaining owner and checking runner state: {error}"),
            }
            match self.try_event() {
                Ok(IntegratedServerEvent::ShutdownAttemptFailed { attempt, error }) => {
                    self.retry_pending = Some((attempt, error.clone()));
                    eprintln!("[integrated-server] retryable save failure {attempt}: {error}");
                }
                Ok(event @ IntegratedServerEvent::Stopped(_))
                | Ok(event @ IntegratedServerEvent::StoppedWithoutSaving) => {
                    self.pending_event = Some(event);
                    return;
                }
                Ok(IntegratedServerEvent::Ready(_)) | Ok(IntegratedServerEvent::Failed(_))
                | Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => {}
            }
        }
    }
}

impl Drop for IntegratedServerController {
    fn drop(&mut self) {
        // Closing the command channel transfers the worker to its orphaned
        // save-and-retry path. That path retains the Tokio runtime and world
        // lock until a terminal result; process termination remains outside
        // this in-memory guarantee.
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
            if let (Ok(temp), Ok(dir)) = (std::fs::canonicalize(std::env::temp_dir()), std::fs::canonicalize(&self.0)) {
                if dir != temp && dir.starts_with(temp) { let _ = std::fs::remove_dir_all(dir); }
            }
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
                Ok(IntegratedServerEvent::ShutdownAttemptFailed { attempt, error }) => panic!("server save attempt {attempt} failed before ready: {error}"),
                Ok(IntegratedServerEvent::StoppedWithoutSaving) => panic!("server force-stopped before ready"),
                Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(10)),
                Err(TryRecvError::Disconnected) => panic!("integrated server worker disconnected"),
            }
        }
    }

    fn wait_start_result(server: &mut IntegratedServerController) -> Result<SocketAddr, String> {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            assert!(Instant::now() < deadline, "integrated server did not report startup");
            match server.try_event() {
                Ok(IntegratedServerEvent::Ready(address)) => return Ok(address),
                Ok(IntegratedServerEvent::Failed(error)) => return Err(error),
                Ok(IntegratedServerEvent::Stopped(result)) => return Err(format!("server stopped before ready: {result:?}")),
                Ok(IntegratedServerEvent::ShutdownAttemptFailed { attempt, error }) => return Err(format!("save attempt {attempt} before ready: {error}")),
                Ok(IntegratedServerEvent::StoppedWithoutSaving) => return Err("server force-stopped before ready".into()),
                Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(10)),
                Err(TryRecvError::Disconnected) => return Err("integrated server worker disconnected".into()),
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
                Ok(IntegratedServerEvent::ShutdownAttemptFailed { attempt, error }) => {
                    return Err(format!("server save attempt {attempt} failed: {error}"));
                }
                Ok(IntegratedServerEvent::StoppedWithoutSaving) => return Err("server stopped without saving".into()),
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

    fn local_command_reply(server: &mut IntegratedServerController, address: SocketAddr, host: bool) -> String {
        let stream = if host { Some(server.take_host_stream().expect("host socket exists")) } else { None };
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let (result, live) = match stream {
                Some(stream) => crate::client::LiveClient::connect_local(stream, "IntegratedOwner").await,
                None => crate::client::LiveClient::connect(&address.ip().to_string(), address.port(), "IntegratedOwner", false).await,
            };
            assert!(result.finish_configuration, "local connection failed: {result:?}");
            let mut live = live.expect("live client");
            let (id, payload) = crate::chat::encode_submission("/time add 1", 0, 0).unwrap();
            live.send_game_packet(id, &payload).await.unwrap();
            tokio::time::timeout(Duration::from_secs(30), async {
                loop {
                    for event in live.poll_game_events(Duration::from_millis(100)).await {
                        if let crate::client::GameEvent::Packet { id, payload } = event {
                            if id == crate::packet_ids::CB_SYSTEM_CHAT {
                                let text = String::from_utf8_lossy(&payload).into_owned();
                                if text.contains("Added 1 ticks") || text.contains("permission") { return text; }
                            }
                        }
                    }
                }
            }).await.expect("command response")
        })
    }

    #[test]
    fn local_host_command_permission_tracks_saved_world_and_connection() {
        for enabled in [false, true] {
            let world = TestWorld::new();
            let mut settings = config(&world);
            settings.world_preset = rust_server::WorldPreset::Flat;
            settings.allow_commands = enabled;
            for reopen in [false, true] {
                if reopen { settings.allow_commands = !enabled; }
                let mut server = IntegratedServerController::start(settings.clone()).unwrap();
                let address = wait_ready(&mut server);
                let level = rust_server::WorldStorage::read_level_checked(&world.0).unwrap().unwrap();
                assert_eq!(level.allow_commands, enabled, "saved setting changed: reopen={reopen}");
                if enabled && !reopen {
                    assert!(local_command_reply(&mut server, address, false).contains("permission"),
                        "an external loopback connection with the same name is not the host");
                    std::thread::sleep(Duration::from_millis(500));
                }
                let reply = local_command_reply(&mut server, address, true);
                if enabled { assert!(reply.contains("Added 1 ticks"), "{reply}"); }
                else { assert!(reply.contains("permission"), "{reply}"); }
                wait_stopped(&mut server).expect("local world saves on shutdown");
            }
        }
    }

    #[test]
    fn local_gamemode_command_updates_client_and_survives_cold_reopen() {
        let world = TestWorld::new();
        let mut settings = config(&world);
        settings.world_preset = rust_server::WorldPreset::Flat;
        settings.allow_commands = true;
        let mut server = IntegratedServerController::start(settings.clone()).unwrap();
        wait_ready(&mut server);
        let stream = server.take_host_stream().expect("host socket");
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let (initial, live) = crate::client::LiveClient::connect_local(stream, "ModeOwner").await;
            assert_eq!(initial.game_mode, Some(crate::client::GameMode::Survival));
            let mut live = live.expect("host joined");
            let (id, payload) = crate::chat::encode_submission("/gamemode creative", 0, 0).unwrap();
            live.send_game_packet(id, &payload).await.unwrap();
            tokio::time::timeout(Duration::from_secs(30), async {
                let (mut mode, mut abilities) = (false, false);
                while !(mode && abilities) {
                    for event in live.poll_game_events(Duration::from_millis(100)).await {
                        match event {
                            crate::client::GameEvent::GameModeChanged(crate::client::GameMode::Creative) => mode = true,
                            crate::client::GameEvent::PlayerAbilities(value) if value.instant_build() && value.may_fly() => abilities = true,
                            _ => {}
                        }
                    }
                }
            }).await.expect("mode and abilities updates");
        });
        wait_stopped(&mut server).expect("save mode");

        let mut reopened = IntegratedServerController::start(settings).unwrap();
        wait_ready(&mut reopened);
        let stream = reopened.take_host_stream().expect("reopened host socket");
        runtime.block_on(async {
            let (result, live) = crate::client::LiveClient::connect_local(stream, "ModeOwner").await;
            assert_eq!(result.game_mode, Some(crate::client::GameMode::Creative));
            drop(live.expect("reopened host joined"));
        });
        wait_stopped(&mut reopened).expect("save reopened world");
    }

    #[test]
    fn local_give_command_grants_target_and_persists_inventory() {
        use md5::Digest;
        let world = TestWorld::new();
        let mut settings = config(&world);
        settings.world_preset = rust_server::WorldPreset::Flat;
        settings.allow_commands = true;
        let mut server = IntegratedServerController::start(settings).unwrap();
        wait_ready(&mut server);
        let stream = server.take_host_stream().expect("host socket");
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let (result, live) = crate::client::LiveClient::connect_local(stream, "GiveOwner").await;
            assert!(result.finish_configuration);
            let mut live = live.expect("host joined");
            let (id, payload) = crate::chat::encode_submission("/give @s minecraft:diamond 3", 0, 0).unwrap();
            live.send_game_packet(id, &payload).await.unwrap();
            tokio::time::timeout(Duration::from_secs(30), async {
                loop {
                    for event in live.poll_game_events(Duration::from_millis(100)).await {
                        if let crate::client::GameEvent::Packet { id, payload } = event {
                            if id == crate::packet_ids::CB_SYSTEM_CHAT
                                && String::from_utf8_lossy(&payload).contains("Gave diamond x3") { return; }
                        }
                    }
                }
            }).await.expect("give command response");
        });
        wait_stopped(&mut server).expect("save player inventory");
        let mut hash = md5::Md5::new();
        hash.update(b"OfflinePlayer:GiveOwner");
        let mut uuid: [u8; 16] = hash.finalize().into();
        uuid[6] = (uuid[6] & 0x0f) | 0x30;
        uuid[8] = (uuid[8] & 0x3f) | 0x80;
        let mut storage = rust_server::WorldStorage::try_open_with_seed(&world.0, 42).unwrap();
        let player = storage.load_player_uuid_checked(&uuid).unwrap().expect("saved owner");
        assert_eq!(player.inventory.total_items(), 3);
    }

    #[test]
    fn local_login_keeps_cross_dimension_last_death_through_reconnect() {
        use md5::Digest;
        let world = TestWorld::new();
        let mut settings = config(&world);
        settings.world_preset = rust_server::WorldPreset::Flat;
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let mut first = IntegratedServerController::start(settings.clone()).unwrap();
        wait_ready(&mut first);
        let stream = first.take_host_stream().unwrap();
        runtime.block_on(async {
            let (result, live) = crate::client::LiveClient::connect_local(stream, "DeathOwner").await;
            assert!(result.finish_configuration);
            drop(live.expect("first join"));
        });
        wait_stopped(&mut first).expect("save first join");
        let mut hash = md5::Md5::new(); hash.update(b"OfflinePlayer:DeathOwner");
        let mut uuid: [u8; 16] = hash.finalize().into();
        uuid[6] = (uuid[6] & 0x0f) | 0x30;
        uuid[8] = (uuid[8] & 0x3f) | 0x80;
        {
            let mut storage = rust_server::WorldStorage::try_open_with_seed(&world.0, 42).unwrap();
            let mut player = storage.load_player_uuid_checked(&uuid).unwrap().unwrap();
            player.last_death = Some((-123, 65, 456));
            player.last_death_dimension = Some("minecraft:the_nether".to_string());
            storage.save_player_uuid(&uuid, &player).unwrap();
        }
        let mut second = IntegratedServerController::start(settings).unwrap();
        wait_ready(&mut second);
        let stream = second.take_host_stream().unwrap();
        runtime.block_on(async {
            let (result, live) = crate::client::LiveClient::connect_local(stream, "DeathOwner").await;
            assert!(result.finish_configuration);
            assert_eq!(result.initial_spawn_info.unwrap().last_death,
                Some(("minecraft:the_nether".to_string(), (-123, 65, 456))));
            drop(live.expect("rejoined"));
        });
        wait_stopped(&mut second).expect("save rejoined player");
        let mut storage = rust_server::WorldStorage::try_open_with_seed(&world.0, 42).unwrap();
        let saved = storage.load_player_uuid_checked(&uuid).unwrap().unwrap();
        assert_eq!(saved.last_death, Some((-123, 65, 456)));
        assert_eq!(saved.last_death_dimension.as_deref(), Some("minecraft:the_nether"));
    }

    #[test]
    fn local_tnt_ignition_reaches_explosion_packet_on_owned_socket() {
        local_tnt_ignition_on_hand(false);
    }

    #[test]
    fn local_offhand_tnt_ignition_reaches_explosion_packet_on_owned_socket() {
        local_tnt_ignition_on_hand(true);
    }

    fn local_tnt_ignition_on_hand(offhand: bool) {
        let world = TestWorld::new();
        let mut settings = config(&world);
        settings.world_preset = rust_server::WorldPreset::Flat;
        settings.allow_commands = true;
        let mut server = IntegratedServerController::start(settings).unwrap();
        wait_ready(&mut server);
        let stream = server.take_host_stream().expect("owned socket");
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let (result, live) = crate::client::LiveClient::connect_local(stream, "TntOwner").await;
            let mut live = live.expect("joined");
            live.send_game_packet(crate::packet_ids::SB_PLAYER_LOADED, &[]).await.unwrap();
            let spawn = if let Some(position) = result.player_position { position.pos } else {
                tokio::time::timeout(Duration::from_secs(30), async {
                    loop {
                        for event in live.poll_game_events(Duration::from_millis(100)).await {
                            if let crate::client::GameEvent::PlayerPosition(position) = event { return position.pos; }
                        }
                    }
                }).await.expect("spawn position")
            };
            let pos = (spawn.0.floor() as i32 + 1, spawn.1.floor() as i32, spawn.2.floor() as i32);
            for (command, expected) in [
                (format!("/setblock {} {} {} tnt", pos.0, pos.1, pos.2), "Changed the block"),
                ("/give @s minecraft:flint_and_steel 1".to_string(), "Gave flint_and_steel"),
            ] {
                let (id, body) = crate::chat::encode_submission(&command, 0, 0).unwrap();
                live.send_game_packet(id, &body).await.unwrap();
                tokio::time::timeout(Duration::from_secs(30), async {
                    loop {
                        for event in live.poll_game_events(Duration::from_millis(100)).await {
                            if let crate::client::GameEvent::Packet { id, payload } = event {
                                if id == crate::packet_ids::CB_SYSTEM_CHAT && String::from_utf8_lossy(&payload).contains(expected) { return; }
                            }
                        }
                    }
                }).await.expect("command response");
            }
            if offhand {
                let swap = crate::mining::encode_player_action(crate::mining::ACTION_SWAP_WITH_OFFHAND, (0, 0, 0), 0, 0);
                live.send_game_packet(crate::packet_ids::SB_PLAYER_ACTION, &swap).await.unwrap();
            }
            let packed = ((pos.0 as i64 as u64 & 0x3ff_ffff) << 38)
                | ((pos.2 as i64 as u64 & 0x3ff_ffff) << 12) | (pos.1 as i64 as u64 & 0xfff);
            let mut hit = vec![u8::from(offhand)]; hit.extend_from_slice(&packed.to_be_bytes()); hit.push(1);
            for value in [0.5f32, 1.0, 0.5] { hit.extend_from_slice(&value.to_be_bytes()); }
            hit.extend_from_slice(&[0, 0, 1]);
            live.send_game_packet(crate::packet_ids::SB_USE_ITEM_ON, &hit).await.unwrap();
            let registry = live.registry_context();
            let mut saw_tnt = false;
            tokio::time::timeout(Duration::from_secs(45), async {
                loop {
                    for event in live.poll_game_events(Duration::from_millis(100)).await {
                        if let crate::client::GameEvent::Packet { id, payload } = event {
                            if id == crate::packet_ids::CB_ADD_ENTITY {
                                if let Some(entity) = crate::world::decode_add_entity(&payload) {
                                    let tnt = include_str!("../../rust_server/src/entity_types_data.rs")
                                        .lines().filter(|line| line.trim_start().starts_with("(\""))
                                        .position(|line| line.trim_start().starts_with("(\"tnt\","));
                                    saw_tnt |= tnt == Some(entity.kind as usize);
                                }
                            }
                            if id == crate::packet_ids::CB_EXPLODE {
                                assert!(crate::audio::decode_explosion(&payload, registry.as_ref()).is_some());
                                return;
                            }
                        }
                    }
                }
            }).await.expect("TNT explosion packet");
            assert!(saw_tnt, "primed TNT entity must reach the client before detonation");
        });
        wait_stopped(&mut server).expect("save isolated world");
    }

    #[test]
    fn local_container_use_checks_loaded_and_distance_before_opening() {
        let world = TestWorld::new();
        let mut settings = config(&world);
        settings.world_preset = rust_server::WorldPreset::Flat;
        settings.allow_commands = true;
        let mut server = IntegratedServerController::start(settings).unwrap();
        wait_ready(&mut server);
        let stream = server.take_host_stream().expect("owned socket");
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let (result, live) = crate::client::LiveClient::connect_local(stream, "ReachOwner").await;
            let mut live = live.expect("joined");
            let spawn = if let Some(position) = result.player_position { position.pos } else {
                tokio::time::timeout(Duration::from_secs(30), async {
                    loop { for event in live.poll_game_events(Duration::from_millis(100)).await {
                        if let crate::client::GameEvent::PlayerPosition(position) = event { return position.pos; }
                    }}
                }).await.expect("spawn")
            };
            let near = (spawn.0.floor() as i32 + 2, spawn.1.floor() as i32, spawn.2.floor() as i32);
            let far = (spawn.0.floor() as i32 + 12, near.1, near.2);
            for pos in [near, far] {
                let command = format!("/setblock {} {} {} chest", pos.0, pos.1, pos.2);
                let (id, payload) = crate::chat::encode_submission(&command, 0, 0).unwrap();
                live.send_game_packet(id, &payload).await.unwrap();
                tokio::time::timeout(Duration::from_secs(30), async {
                    loop { for event in live.poll_game_events(Duration::from_millis(100)).await {
                        if let crate::client::GameEvent::Packet { id, payload } = event {
                            if id == crate::packet_ids::CB_SYSTEM_CHAT && String::from_utf8_lossy(&payload).contains("Changed the block") { return; }
                        }
                    }}
                }).await.expect("set chest");
            }
            let hit = |pos: (i32, i32, i32), seq: u8| {
                let packed = ((pos.0 as i64 as u64 & 0x3ff_ffff) << 38)
                    | ((pos.2 as i64 as u64 & 0x3ff_ffff) << 12) | (pos.1 as i64 as u64 & 0xfff);
                let mut payload = vec![0]; payload.extend_from_slice(&packed.to_be_bytes()); payload.push(1);
                for value in [0.5f32, 1.0, 0.5] { payload.extend_from_slice(&value.to_be_bytes()); }
                payload.extend_from_slice(&[0, 0, seq]); payload
            };
            live.send_game_packet(crate::packet_ids::SB_USE_ITEM_ON, &hit(near, 1)).await.unwrap();
            let _ = tokio::time::timeout(Duration::from_secs(1), async {
                loop { for event in live.poll_game_events(Duration::from_millis(100)).await {
                    assert!(!matches!(event, crate::client::GameEvent::Packet { id, .. } if id == crate::packet_ids::CB_OPEN_SCREEN), "unloaded player opened chest");
                }}
            }).await;
            live.send_game_packet(crate::packet_ids::SB_PLAYER_LOADED, &[]).await.unwrap();
            live.send_game_packet(crate::packet_ids::SB_USE_ITEM_ON, &hit(far, 2)).await.unwrap();
            tokio::time::timeout(Duration::from_secs(20), async {
                loop { for event in live.poll_game_events(Duration::from_millis(100)).await {
                    if let crate::client::GameEvent::Packet { id, payload } = event {
                        assert_ne!(id, crate::packet_ids::CB_OPEN_SCREEN, "distant chest opened");
                        if id == crate::packet_ids::CB_BLOCK_CHANGED_ACK && payload == [2] { return; }
                    }
                }}
            }).await.expect("distant click acknowledged");
            live.send_game_packet(crate::packet_ids::SB_USE_ITEM_ON, &hit(near, 3)).await.unwrap();
            tokio::time::timeout(Duration::from_secs(20), async {
                loop { for event in live.poll_game_events(Duration::from_millis(100)).await {
                    if matches!(event, crate::client::GameEvent::Packet { id, .. } if id == crate::packet_ids::CB_OPEN_SCREEN) { return; }
                }}
            }).await.expect("near chest opens after player loads");
        });
        wait_stopped(&mut server).expect("save isolated world");
    }

    #[test]
    fn local_powered_tnt_ignites_and_explodes_on_owned_socket() {
        local_powered_tnt_circuit(false);
    }

    #[test]
    fn local_redstone_wire_circuit_ignites_tnt_on_owned_socket() {
        local_powered_tnt_circuit(true);
    }

    fn local_powered_tnt_circuit(use_wire: bool) {
        let world = TestWorld::new();
        let mut settings = config(&world);
        settings.world_preset = rust_server::WorldPreset::Flat;
        settings.allow_commands = true;
        let mut server = IntegratedServerController::start(settings).unwrap();
        wait_ready(&mut server);
        let stream = server.take_host_stream().expect("owned socket");
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let (result, live) = crate::client::LiveClient::connect_local(stream, "RedstoneOwner").await;
            let mut live = live.expect("joined");
            let spawn = if let Some(position) = result.player_position { position.pos } else {
                tokio::time::timeout(Duration::from_secs(30), async {
                    loop {
                        for event in live.poll_game_events(Duration::from_millis(100)).await {
                            if let crate::client::GameEvent::PlayerPosition(position) = event { return position.pos; }
                        }
                    }
                }).await.expect("spawn position")
            };
            let pos = (spawn.0.floor() as i32 + 1, spawn.1.floor() as i32, spawn.2.floor() as i32);
            let blocks = if use_wire {
                vec![(pos.0, "tnt"), (pos.0 + 1, "redstone_wire"),
                    (pos.0 + 2, "redstone_wire"), (pos.0 + 3, "redstone_block")]
            } else { vec![(pos.0, "tnt"), (pos.0 + 1, "redstone_block")] };
            for (x, block) in blocks {
                let command = format!("/setblock {x} {} {} {block}", pos.1, pos.2);
                let (id, body) = crate::chat::encode_submission(&command, 0, 0).unwrap();
                live.send_game_packet(id, &body).await.unwrap();
                tokio::time::timeout(Duration::from_secs(30), async {
                    loop {
                        for event in live.poll_game_events(Duration::from_millis(100)).await {
                            if let crate::client::GameEvent::Packet { id, payload } = event {
                                if id == crate::packet_ids::CB_SYSTEM_CHAT
                                    && String::from_utf8_lossy(&payload).contains("Changed the block") { return; }
                            }
                        }
                    }
                }).await.expect("setblock response");
            }
            let registry = live.registry_context();
            tokio::time::timeout(Duration::from_secs(45), async {
                loop {
                    for event in live.poll_game_events(Duration::from_millis(100)).await {
                        if let crate::client::GameEvent::Packet { id, payload } = event {
                            if id == crate::packet_ids::CB_EXPLODE {
                                assert!(crate::audio::decode_explosion(&payload, registry.as_ref()).is_some());
                                return;
                            }
                        }
                    }
                }
            }).await.expect("powered TNT explosion packet");
        });
        wait_stopped(&mut server).expect("save isolated world");
    }

    #[test]
    fn local_redstone_lamp_circuit_sends_lit_state_and_light() {
        local_redstone_lamp_circuit(0);
    }

    #[test]
    fn local_button_press_powers_redstone_lamp() {
        local_redstone_lamp_circuit(1);
    }

    #[test]
    fn local_pressure_plate_powers_redstone_lamp() {
        local_redstone_lamp_circuit(2);
    }

    fn local_redstone_lamp_circuit(source_kind: u8) {
        let world = TestWorld::new();
        let mut settings = config(&world);
        settings.world_preset = rust_server::WorldPreset::Flat;
        settings.allow_commands = true;
        let mut server = IntegratedServerController::start(settings).unwrap();
        wait_ready(&mut server);
        let stream = server.take_host_stream().expect("owned socket");
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let (result, live) = crate::client::LiveClient::connect_local(stream, "LampOwner").await;
            let mut live = live.expect("joined");
            let spawn = if let Some(position) = result.player_position { position.pos } else {
                tokio::time::timeout(Duration::from_secs(30), async {
                    loop { for event in live.poll_game_events(Duration::from_millis(100)).await {
                        if let crate::client::GameEvent::PlayerPosition(position) = event { return position.pos; }
                    }}
                }).await.expect("spawn")
            };
            let lamp = (spawn.0.floor() as i32 + 1, spawn.1.floor() as i32, spawn.2.floor() as i32);
            // Pinned Native lamp state order is lit=true, lit=false (default).
            let lit_state = crate::native_block_states::default_state_for_block("redstone_lamp").unwrap() - 1;
            let (mut saw_lit, mut saw_light) = (false, false);
            for (x, block) in [(lamp.0, "redstone_lamp"), (lamp.0 + 1, "redstone_wire"),
                (lamp.0 + 2, match source_kind { 1 => "stone_button", 2 => "stone_pressure_plate", _ => "redstone_block" })] {
                let command = format!("/setblock {x} {} {} {block}", lamp.1, lamp.2);
                let (id, payload) = crate::chat::encode_submission(&command, 0, 0).unwrap();
                live.send_game_packet(id, &payload).await.unwrap();
                tokio::time::timeout(Duration::from_secs(30), async {
                    loop { for event in live.poll_game_events(Duration::from_millis(100)).await {
                        if let crate::client::GameEvent::Packet { id, payload } = event {
                            if id == crate::packet_ids::CB_BLOCK_UPDATE {
                                if let Some((pos, state)) = crate::world::decode_block_update(&payload) {
                                    saw_lit |= pos == lamp && state == lit_state;
                                }
                            }
                            if id == crate::packet_ids::CB_LIGHT_UPDATE && saw_lit { saw_light = true; }
                            if id == crate::packet_ids::CB_SYSTEM_CHAT && String::from_utf8_lossy(&payload).contains("Changed the block") { return; }
                        }
                    }}
                }).await.expect("setblock response");
            }
            if source_kind == 1 {
                live.send_game_packet(crate::packet_ids::SB_PLAYER_LOADED, &[]).await.unwrap();
                let pos = (lamp.0 + 2, lamp.1, lamp.2);
                let packed = ((pos.0 as i64 as u64 & 0x3ff_ffff) << 38)
                    | ((pos.2 as i64 as u64 & 0x3ff_ffff) << 12) | (pos.1 as i64 as u64 & 0xfff);
                let mut hit = vec![0]; hit.extend_from_slice(&packed.to_be_bytes()); hit.push(1);
                for value in [0.5f32, 1.0, 0.5] { hit.extend_from_slice(&value.to_be_bytes()); }
                hit.extend_from_slice(&[0, 0, 1]);
                live.send_game_packet(crate::packet_ids::SB_USE_ITEM_ON, &hit).await.unwrap();
            }
            if source_kind == 2 {
                live.send_game_packet(crate::packet_ids::SB_PLAYER_LOADED, &[]).await.unwrap();
                let command = format!("/tp @s {} {} {}", lamp.0 as f64 + 2.5,
                    lamp.1 as f64 + 0.0625, lamp.2 as f64 + 0.5);
                let (id, payload) = crate::chat::encode_submission(&command, 0, 0).unwrap();
                live.send_game_packet(id, &payload).await.unwrap();
            }
            tokio::time::timeout(Duration::from_secs(30), async {
                while !(saw_lit && saw_light) {
                    for event in live.poll_game_events(Duration::from_millis(100)).await {
                        if let crate::client::GameEvent::Packet { id, payload } = event {
                            if id == crate::packet_ids::CB_BLOCK_UPDATE {
                                if let Some((pos, state)) = crate::world::decode_block_update(&payload) {
                                    saw_lit |= pos == lamp && state == lit_state;
                                }
                            }
                            if id == crate::packet_ids::CB_LIGHT_UPDATE && saw_lit { saw_light = true; }
                        }
                    }
                }
            }).await.expect("lit lamp and light packets");
        });
        wait_stopped(&mut server).expect("save isolated world");
    }

    #[test]
    fn local_teleport_command_updates_client_and_saved_position() {
        use md5::Digest;
        let world = TestWorld::new();
        let mut settings = config(&world);
        settings.world_preset = rust_server::WorldPreset::Flat;
        settings.allow_commands = true;
        let mut server = IntegratedServerController::start(settings.clone()).unwrap();
        wait_ready(&mut server);
        let stream = server.take_host_stream().expect("host socket");
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let destination = runtime.block_on(async {
            let (initial, live) = crate::client::LiveClient::connect_local(stream, "TeleportOwner").await;
            assert!(initial.finish_configuration);
            let mut live = live.expect("host joined");
            let start = if let Some(pos) = initial.player_position { pos.pos } else {
                tokio::time::timeout(Duration::from_secs(30), async {
                    loop {
                        for event in live.poll_game_events(Duration::from_millis(100)).await {
                            if let crate::client::GameEvent::PlayerPosition(pos) = event { return pos.pos; }
                        }
                    }
                }).await.expect("initial position")
            };
            let expected = (start.0 + 2.0, start.1, start.2 + 1.0);
            let (id, payload) = crate::chat::encode_submission("/tp ~2 ~ ~1", 0, 0).unwrap();
            live.send_game_packet(id, &payload).await.unwrap();
            tokio::time::timeout(Duration::from_secs(30), async {
                loop {
                    for event in live.poll_game_events(Duration::from_millis(100)).await {
                        if let crate::client::GameEvent::PlayerPosition(pos) = event {
                            if pos.pos == expected { return; }
                        }
                    }
                }
            }).await.expect("command position update and client acknowledgement");
            let (id, payload) = crate::chat::encode_submission("/tp @s ^ ^ ^2 90 -10", 0, 0).unwrap();
            live.send_game_packet(id, &payload).await.unwrap();
            let local_destination = tokio::time::timeout(Duration::from_secs(30), async {
                loop {
                    for event in live.poll_game_events(Duration::from_millis(100)).await {
                        if let crate::client::GameEvent::PlayerPosition(pos) = event {
                            if (pos.yaw, pos.pitch) == (90.0, -10.0) { return pos.pos; }
                        }
                    }
                }
            }).await.expect("local-coordinate and rotation update");
            assert!((local_destination.0 - expected.0).abs() < 1e-4);
            assert!((local_destination.1 - expected.1).abs() < 1e-4);
            assert!((local_destination.2 - (expected.2 + 2.0)).abs() < 1e-4);
            tokio::time::sleep(Duration::from_millis(250)).await;
            local_destination
        });
        wait_stopped(&mut server).expect("save teleported player");
        let mut hash = md5::Md5::new();
        hash.update(b"OfflinePlayer:TeleportOwner");
        let mut uuid: [u8; 16] = hash.finalize().into();
        uuid[6] = (uuid[6] & 0x0f) | 0x30;
        uuid[8] = (uuid[8] & 0x3f) | 0x80;
        let mut storage = rust_server::WorldStorage::try_open_with_seed(&world.0, 42).unwrap();
        let player = storage.load_player_uuid_checked(&uuid).unwrap().expect("saved owner");
        assert_eq!(player.pos, Some(destination));
        assert_eq!(player.rotation, Some((90.0, -10.0)));
        drop(storage);
        let mut reopened = IntegratedServerController::start(settings).unwrap();
        wait_ready(&mut reopened);
        let stream = reopened.take_host_stream().expect("reopened host socket");
        runtime.block_on(async {
            let (initial, live) = crate::client::LiveClient::connect_local(stream, "TeleportOwner").await;
            assert!(initial.finish_configuration);
            let mut live = live.expect("reopened host joined");
            let restored = if let Some(pos) = initial.player_position { pos.pos } else {
                tokio::time::timeout(Duration::from_secs(30), async {
                    loop {
                        for event in live.poll_game_events(Duration::from_millis(100)).await {
                            if let crate::client::GameEvent::PlayerPosition(pos) = event { return pos.pos; }
                        }
                    }
                }).await.expect("restored position")
            };
            assert_eq!(restored, destination);
        });
        wait_stopped(&mut reopened).expect("save reopened player");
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
                Ok(IntegratedServerEvent::ShutdownAttemptFailed { attempt, error }) => panic!("invalid config save attempt {attempt} failed: {error}"),
                Ok(IntegratedServerEvent::StoppedWithoutSaving) => panic!("invalid config was force-stopped"),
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

    #[test]
    fn dropped_controller_keeps_runtime_and_world_lock_through_repeated_save_failures() {
        let world = TestWorld::new();
        let mut controller = IntegratedServerController::start(config(&world)).unwrap();
        wait_ready(&mut controller);

        // Force the shutdown writer to fail after the server has initialized.
        // The worker must keep its runtime and lock, then retry without a UI.
        let blocker = world.0.join("dropped_items.dat");
        if blocker.is_dir() {
            std::fs::remove_dir_all(&blocker).unwrap();
        } else if blocker.exists() {
            std::fs::remove_file(&blocker).unwrap();
        }
        std::fs::create_dir(&blocker).unwrap();
        let failures_before = ORPHANED_SAVE_FAILURES.load(std::sync::atomic::Ordering::SeqCst);
        drop(controller); // closes the command and event channels

        let failure_deadline = Instant::now() + Duration::from_secs(120);
        while ORPHANED_SAVE_FAILURES.load(std::sync::atomic::Ordering::SeqCst) < failures_before + 2 {
            assert!(Instant::now() < failure_deadline, "orphan worker did not retry a second failed save");
            thread::sleep(Duration::from_millis(50));
        }
        assert!(ORPHANED_SAVE_FAILURES.load(std::sync::atomic::Ordering::SeqCst) >= failures_before + 2,
            "orphan worker must observe repeated failed saves before recovery");
        let mut contender = IntegratedServerController::start(config(&world)).unwrap();
        let lock_error = wait_start_result(&mut contender).expect_err("orphaned server must retain the OS world lock after repeated save failures");
        assert!(lock_error.contains("already open"), "second owner must fail specifically on the world lock: {lock_error}");
        drop(contender);

        std::fs::remove_dir(&blocker).unwrap();
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut recovered = loop {
            assert!(Instant::now() < deadline, "orphaned server did not retry the repaired save and release its lock");
            let mut candidate = IntegratedServerController::start(config(&world)).unwrap();
            match wait_start_result(&mut candidate) {
                Ok(address) => {
                    assert!(address.ip().is_loopback());
                    break candidate;
                }
                Err(error) if error.contains("already open") => {
                    drop(candidate);
                    thread::sleep(Duration::from_millis(200));
                }
                Err(error) => panic!("world could not be reopened after orphan retry: {error}"),
            }
        };
        wait_stopped(&mut recovered).expect("reopened world saves and shuts down cleanly");
    }
}
