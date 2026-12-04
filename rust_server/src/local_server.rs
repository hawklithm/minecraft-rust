use crate::{food::Difficulty, server::ServerState, vitals::GameMode};
use futures_util::FutureExt;
use rand::Rng;
use std::{
    collections::BTreeMap,
    error::Error,
    fmt,
    fs::{File, OpenOptions},
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

static RETAINED_LOCAL_SERVER_STATES: OnceLock<Mutex<Vec<Arc<ServerState>>>> = OnceLock::new();

fn retain_local_server_state(state: &Arc<ServerState>) {
    let retained = RETAINED_LOCAL_SERVER_STATES.get_or_init(|| Mutex::new(Vec::new()));
    let mut retained = retained.lock().unwrap_or_else(|error| error.into_inner());
    if !retained.iter().any(|existing| Arc::ptr_eq(existing, state)) {
        retained.push(state.clone());
    }
}

fn release_local_server_state(state: &Arc<ServerState>) {
    if let Some(retained) = RETAINED_LOCAL_SERVER_STATES.get() {
        retained.lock().unwrap_or_else(|error| error.into_inner())
            .retain(|existing| !Arc::ptr_eq(existing, state));
    }
}
use tokio::{
    net::TcpListener,
    sync::{mpsc, watch},
    task::{JoinHandle, JoinSet},
};

#[derive(Debug, Clone)]
pub struct LocalWorldConfig {
    pub world_dir: PathBuf,
    pub level_name: String,
    /// Native seed text. An empty or Java-trim-blank value requests a random seed.
    pub seed: String,
    pub game_mode: GameMode,
    pub difficulty: Difficulty,
    pub hardcore: bool,
    pub allow_commands: bool,
    pub difficulty_locked: bool,
    pub world_preset: crate::world_gen_saved_data::WorldPreset,
}

impl LocalWorldConfig {
    pub fn new(
        world_dir: PathBuf,
        level_name: String,
        seed: String,
        game_mode: GameMode,
        difficulty: Difficulty,
        hardcore: bool,
        allow_commands: bool,
        difficulty_locked: bool,
    ) -> Self {
        Self {
            world_dir, level_name, seed, game_mode, difficulty, hardcore,
            allow_commands, difficulty_locked,
            world_preset: crate::world_gen_saved_data::WorldPreset::Normal,
        }
    }

    pub fn with_world_preset(
        mut self,
        world_preset: crate::world_gen_saved_data::WorldPreset,
    ) -> Self {
        self.world_preset = world_preset;
        self
    }
}

#[derive(Debug)]
pub enum LocalServerError {
    InvalidConfig(String),
    WorldAlreadyRunning(PathBuf),
    Io(std::io::Error),
    Initialization(String),
    Task(String),
    ForcedWithoutSaving,
}

impl fmt::Display for LocalServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(message) => write!(f, "invalid local world config: {message}"),
            Self::WorldAlreadyRunning(path) => write!(f, "world is already open: {}", path.display()),
            Self::Io(error) => write!(f, "local server I/O: {error}"),
            Self::Initialization(message) => write!(f, "local world initialization: {message}"),
            Self::Task(message) => write!(f, "local server task: {message}"),
            Self::ForcedWithoutSaving => write!(f, "local server was explicitly stopped without saving; pending world changes may be lost"),
        }
    }
}

impl Error for LocalServerError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self { Self::Io(error) => Some(error), _ => None }
    }
}

impl From<std::io::Error> for LocalServerError {
    fn from(value: std::io::Error) -> Self { Self::Io(value) }
}

pub struct LocalServerHandle {
    address: SocketAddr,
    host_stream: Option<std::net::TcpStream>,
    commands: mpsc::UnboundedSender<LocalServerCommand>,
    events: mpsc::UnboundedReceiver<LocalServerEvent>,
    task: Option<JoinHandle<Result<(), LocalServerError>>>,
    shutdown_started: bool,
    retry_available: bool,
    #[cfg(test)]
    test_save_failures: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(test)]
    test_runner_panic: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(test)]
    test_ticker_panic: watch::Sender<bool>,
    #[cfg(test)]
    test_state: Option<Arc<ServerState>>,
}

#[derive(Debug)]
enum LocalServerCommand {
    BeginShutdown,
    RetrySave,
    ForceStop,
}

/// A failed attempt is nonterminal: the handle still owns the same runner,
/// world state, pending player snapshots, and OS lock and may retry its save.
#[derive(Debug)]
pub enum LocalServerEvent {
    ShutdownAttemptFailed { attempt: u64, error: String },
    Stopped(Result<(), LocalServerError>),
    StoppedWithoutSaving,
}

impl LocalServerHandle {
    pub async fn start(config: LocalWorldConfig) -> Result<Self, LocalServerError> {
        let world_dir = canonical_world_path(&config.world_dir)?;
        if config.level_name.trim().is_empty() {
            return Err(LocalServerError::InvalidConfig("level name cannot be empty".into()));
        }

        // A sibling lock file is OS-locked, so a crash releases ownership and
        // cannot strand a create-new sentinel inside the user's save.
        let world_lock = acquire_world_lock(&world_dir)?;
        let saved_level = crate::storage::WorldStorage::read_level_checked(&world_dir)
            .map_err(LocalServerError::Initialization)?;
        let fresh_world = saved_level.is_none();
        let (effective_name, effective_mode, effective_difficulty, effective_hardcore, effective_commands, effective_difficulty_locked) =
            if let Some(level) = saved_level {
                if level.data_version != crate::server::WORLD_VERSION as i32 {
                    return Err(LocalServerError::Initialization(format!(
                        "unsupported owned world DataVersion {} (expected {})",
                        level.data_version, crate::server::WORLD_VERSION,
                    )));
                }
                let mode = GameMode::from_id(level.game_type)
                    .ok_or_else(|| LocalServerError::Initialization(format!("unsupported saved game type {}", level.game_type)))?;
                let difficulty = Difficulty::from_id(level.difficulty)
                    .ok_or_else(|| LocalServerError::Initialization(format!("unsupported saved difficulty {}", level.difficulty)))?;
                (
                    level.level_name,
                    mode,
                    difficulty,
                    level.hardcore,
                    level.allow_commands,
                    level.difficulty_locked,
                )
            } else {
                (
                    config.level_name.clone(),
                    if config.hardcore && config.game_mode == GameMode::Creative {
                        GameMode::Survival
                    } else {
                        config.game_mode
                    },
                    if config.hardcore { Difficulty::Hard } else { config.difficulty },
                    config.hardcore,
                    config.allow_commands && !config.hardcore,
                    config.difficulty_locked || config.hardcore,
                )
            };
        let seed_text = config.seed.trim_matches(|ch: char| (ch as u32) <= 0x20);
        let seed_text = if seed_text.is_empty() {
            rand::thread_rng().gen::<i64>().to_string()
        } else {
            seed_text.to_owned()
        };

        if fresh_world {
            let seed = crate::server::parse_level_seed(Some(&seed_text));
            let mut storage = crate::storage::WorldStorage::try_open_with_seed_and_preset(
                &world_dir,
                seed,
                config.world_preset,
            ).map_err(LocalServerError::Initialization)?;
            storage.level.level_name = effective_name.clone();
            storage.level.game_type = effective_mode.id();
            storage.level.difficulty = effective_difficulty.id();
            storage.level.hardcore = effective_hardcore;
            storage.level.allow_commands = effective_commands;
            storage.level.difficulty_locked = effective_difficulty_locked;
            storage.save_level().map_err(LocalServerError::Initialization)?;
        }

        let mut properties: BTreeMap<String, String> = crate::properties::default_properties("local");
        properties.insert("server-ip".into(), "127.0.0.1".into());
        properties.insert("server-port".into(), "0".into());
        properties.insert("online-mode".into(), "false".into());
        properties.insert("white-list".into(), "false".into());
        properties.insert("max-players".into(), "1".into());
        properties.insert("network-compression-threshold".into(), "-1".into());
        properties.insert("enable-rcon".into(), "false".into());
        properties.insert("enable-query".into(), "false".into());
        properties.insert("management-server-enabled".into(), "false".into());
        properties.insert("level-name".into(), effective_name.clone());
        properties.insert("level-seed".into(), seed_text);
        properties.insert("gamemode".into(), effective_mode.name().into());
        properties.insert("difficulty".into(), effective_difficulty.name().into());
        properties.insert("hardcore".into(), effective_hardcore.to_string());
        properties.insert("allow-commands".into(), effective_commands.to_string());
        properties.insert("difficulty-locked".into(), effective_difficulty_locked.to_string());

        let registry = Arc::new(
            crate::registry_snapshot::RegistrySnapshot::embedded_26_3()
                .map_err(LocalServerError::Initialization)?,
        );
        let state = ServerState::try_new_with_world_and_registry_locked(
            properties,
            world_dir.join("server.properties"),
            world_dir.clone(),
            registry,
            world_lock,
        ).map_err(LocalServerError::Initialization)?;

        {
            let mut world = state.world.lock().unwrap_or_else(|error| error.into_inner());
            world.seed_fresh_level_settings(
                &effective_name,
                effective_mode,
                effective_difficulty,
                effective_hardcore,
                effective_commands,
                effective_difficulty_locked,
            ).map_err(LocalServerError::Initialization)?;
            world.try_ensure_region((0, 0), crate::mob_spawn::SPAWN_REGION_RADIUS)
                .map_err(LocalServerError::Initialization)?;
            world.save_world().map_err(LocalServerError::Initialization)?;
        }

        let listener = std::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
        let address = listener.local_addr()?;
        // Create both ends here, before publishing the address. An accepted
        // connection is the host only when its peer is the socket we own.
        let host_stream = std::net::TcpStream::connect(address)?;
        let host_address = host_stream.local_addr()?;
        let host_server_stream = loop {
            let (stream, peer) = listener.accept()?;
            if peer == host_address { break stream; }
        };
        listener.set_nonblocking(true)?;
        host_stream.set_nonblocking(true)?;
        host_server_stream.set_nonblocking(true)?;
        let listener = TcpListener::from_std(listener)?;
        let host_server_stream = tokio::net::TcpStream::from_std(host_server_stream)?;
        let (shutdown, _receiver) = watch::channel(false);
        let (commands, command_receiver) = mpsc::unbounded_channel();
        let (event_sender, events) = mpsc::unbounded_channel();
        #[cfg(test)]
        let test_save_failures = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        #[cfg(test)]
        let task_save_failures = test_save_failures.clone();
        #[cfg(test)]
        let test_runner_panic = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        #[cfg(test)]
        let task_runner_panic = test_runner_panic.clone();
        let (ticker_panic, ticker_panic_rx) = watch::channel(false);
        #[cfg(test)]
        let test_ticker_panic = ticker_panic.clone();
        #[cfg(test)]
        let test_state = Some(state.clone());
        #[cfg(not(test))]
        let task_save_failures = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        #[cfg(not(test))]
        let task_runner_panic = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        // Keep the world lock independently of both the handle and runner task.
        // Only a completed save or an explicitly confirmed force-stop releases it.
        retain_local_server_state(&state);
        let task = tokio::spawn(run_local_server(
            listener, state, shutdown, command_receiver, event_sender, task_save_failures,
            task_runner_panic, ticker_panic, ticker_panic_rx, host_server_stream, effective_commands,
        ));
        Ok(Self {
            address,
            host_stream: Some(host_stream),
            commands,
            events,
            task: Some(task),
            shutdown_started: false,
            retry_available: false,
            #[cfg(test)]
            test_save_failures,
            #[cfg(test)]
            test_runner_panic,
            #[cfg(test)]
            test_ticker_panic,
            #[cfg(test)]
            test_state,
        })
    }

    pub fn local_addr(&self) -> SocketAddr { self.address }

    /// Transfer the one socket created with this local server to its UI owner.
    pub fn take_host_stream(&mut self) -> Option<std::net::TcpStream> { self.host_stream.take() }

    /// Begin quiescing without consuming the handle. A save failure is
    /// returned as a retryable event and leaves this handle usable. Calling
    /// this again after that event explicitly starts the next save attempt.
    pub async fn shutdown_attempt(&mut self) -> LocalServerEvent {
        if self.retry_available {
            if let Err(error) = self.retry_shutdown() {
                return LocalServerEvent::Stopped(Err(error));
            }
        } else if let Err(error) = self.request_shutdown() {
            return LocalServerEvent::Stopped(Err(error));
        }
        self.next_event().await
    }

    /// Idempotently stop accepting and ticking, then drain owned connections.
    pub fn request_shutdown(&mut self) -> Result<(), LocalServerError> {
        if self.shutdown_started {
            return Ok(());
        }
        self.commands.send(LocalServerCommand::BeginShutdown)
            .map_err(|_| LocalServerError::Task("local server runner has already stopped".into()))?;
        self.shutdown_started = true;
        Ok(())
    }

    /// Request one serialized retry after a nonterminal failed save event.
    pub fn retry_shutdown(&mut self) -> Result<(), LocalServerError> {
        if !self.retry_available {
            return Err(LocalServerError::Task("no failed shutdown save is awaiting retry".into()));
        }
        self.commands.send(LocalServerCommand::RetrySave)
            .map_err(|_| LocalServerError::Task("local server runner has already stopped".into()))?;
        self.retry_available = false;
        Ok(())
    }

    /// Explicitly abandon the quiesced runner without another save attempt.
    /// Callers must gate this behind a separate destructive confirmation.
    pub fn force_stop(&mut self) -> Result<(), LocalServerError> {
        if !self.retry_available {
            return Err(LocalServerError::Task("force stop is only available after a failed shutdown save".into()));
        }
        self.commands.send(LocalServerCommand::ForceStop)
            .map_err(|_| LocalServerError::Task("local server runner has already stopped".into()))?;
        self.retry_available = false;
        Ok(())
    }

    /// Wait for the next save-failure or terminal runner event. Only terminal
    /// events join/take the runner task.
    pub async fn next_event(&mut self) -> LocalServerEvent {
        let mut events_open = true;
        loop {
            match self.events.try_recv() {
                Ok(event) => {
                    self.retry_available = true;
                    return event;
                }
                Err(mpsc::error::TryRecvError::Disconnected) => events_open = false,
                Err(mpsc::error::TryRecvError::Empty) => {}
            }
            let Some(task) = self.task.as_mut() else {
                return LocalServerEvent::Stopped(Err(LocalServerError::Task("local server runner was already joined".into())));
            };
            enum Wake {
                Event(Option<LocalServerEvent>),
                Joined(Result<Result<(), LocalServerError>, tokio::task::JoinError>),
            }
            let wake = tokio::select! {
                event = self.events.recv(), if events_open => Wake::Event(event),
                joined = task => Wake::Joined(joined),
            };
            match wake {
                Wake::Event(Some(event)) => {
                    self.retry_available = true;
                    return event;
                }
                Wake::Event(None) => events_open = false,
                Wake::Joined(joined) => {
                    self.task.take();
                    self.retry_available = false;
                    #[cfg(test)]
                    { self.test_state.take(); }
                    let result = match joined {
                        Ok(result) => result,
                        Err(error) => Err(LocalServerError::Task(format!(
                            "runner stranded: task exited unexpectedly ({error}); connection join/save status is unknown and world lock is retained",
                        ))),
                    };
                    if matches!(&result, Err(LocalServerError::ForcedWithoutSaving)) {
                        return LocalServerEvent::StoppedWithoutSaving;
                    }
                    return LocalServerEvent::Stopped(result);
                }
            }
        }
    }

    #[cfg(test)]
    fn inject_save_failures(&self, count: usize) {
        self.test_save_failures.store(count, std::sync::atomic::Ordering::SeqCst);
    }

    #[cfg(test)]
    fn inject_runner_panic(&self, phase: usize) {
        self.test_runner_panic.store(phase, std::sync::atomic::Ordering::SeqCst);
    }

    #[cfg(test)]
    fn inject_ticker_panic(&self) {
        self.test_ticker_panic.send_replace(true);
    }
}

impl Drop for LocalServerHandle {
    fn drop(&mut self) {
        if self.task.is_some() {
            // Best effort only: start quiescing and queue one additional save
            // attempt if the first one fails. Never force-stop on Drop.
            if !self.shutdown_started {
                let _ = self.commands.send(LocalServerCommand::BeginShutdown);
            }
            let _ = self.commands.send(LocalServerCommand::RetrySave);
        }
    }
}

pub(crate) fn canonical_world_path(path: &Path) -> Result<PathBuf, LocalServerError> {
    if !path.is_absolute() {
        return Err(LocalServerError::InvalidConfig("world_dir must be absolute".into()));
    }
    let parent = path.parent().ok_or_else(|| LocalServerError::InvalidConfig("world_dir needs a parent".into()))?;
    std::fs::create_dir_all(parent)?;
    let parent = std::fs::canonicalize(parent)?;
    let name = path.file_name().ok_or_else(|| LocalServerError::InvalidConfig("world_dir needs a final component".into()))?;
    let candidate = parent.join(name);
    if candidate.exists() { Ok(std::fs::canonicalize(candidate)?) } else { Ok(candidate) }
}

pub(crate) fn acquire_world_lock(world_dir: &Path) -> Result<File, LocalServerError> {
    let lock_path = world_lock_path(world_dir)?;
    let lock = OpenOptions::new().read(true).write(true).create(true).open(&lock_path)?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(std::fs::TryLockError::WouldBlock) => Err(LocalServerError::WorldAlreadyRunning(world_dir.to_path_buf())),
        Err(std::fs::TryLockError::Error(error)) => Err(LocalServerError::Io(error)),
    }
}

fn world_lock_path(world_dir: &Path) -> Result<PathBuf, LocalServerError> {
    let parent = world_dir.parent().ok_or_else(|| LocalServerError::InvalidConfig("world_dir needs a parent".into()))?;
    let name = world_dir.file_name().ok_or_else(|| LocalServerError::InvalidConfig("world_dir needs a final component".into()))?;
    Ok(parent.join(format!(".{}.rust-local-server.lock", name.to_string_lossy())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{food::Difficulty, storage::WorldStorage, vitals::GameMode};
    use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpStream};

    fn temp_world(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "re_minecraft_local_server_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap().as_nanos(),
        ))
    }

    fn remove_temp_world_safely(path: &Path) {
        let resolved = std::fs::canonicalize(path).unwrap();
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        assert!(resolved.starts_with(&temp), "test cleanup escaped temp: {}", resolved.display());
        assert!(resolved.file_name().and_then(|name| name.to_str()).unwrap_or_default()
            .starts_with("re_minecraft_local_server_"));
        std::fs::remove_dir_all(resolved).unwrap();
    }

    fn config(world_dir: PathBuf) -> LocalWorldConfig {
        LocalWorldConfig::new(
            world_dir, "Requested Name".into(), "8675309".into(),
            GameMode::Survival, Difficulty::Easy, false, true, false,
        )
    }

    async fn shutdown_succeeds(server: &mut LocalServerHandle) {
        match server.shutdown_attempt().await {
            LocalServerEvent::Stopped(Ok(())) => {}
            LocalServerEvent::Stopped(Err(error)) => panic!("local shutdown failed: {error}"),
            LocalServerEvent::StoppedWithoutSaving => panic!("unexpected forced stop without save"),
            LocalServerEvent::ShutdownAttemptFailed { attempt, error } => {
                panic!("unexpected retryable shutdown failure at attempt {attempt}: {error}")
            }
        }
    }

    #[test]
    fn world_lock_rejects_a_second_owner_and_releases_on_drop() {
        let world = temp_world("lock");
        std::fs::create_dir_all(world.parent().unwrap()).unwrap();
        let first = acquire_world_lock(&world).unwrap();
        assert!(matches!(acquire_world_lock(&world), Err(LocalServerError::WorldAlreadyRunning(_))));
        drop(first);
        let second = acquire_world_lock(&world).unwrap();
        drop(second);
        let _ = std::fs::remove_file(world_lock_path(&world).unwrap());
    }

    const WORLD_LOCK_CHILD_WORLD: &str = "RE_MINECRAFT_WORLD_LOCK_CHILD_WORLD_20261202";
    const WORLD_LOCK_CHILD_ACTION: &str = "RE_MINECRAFT_WORLD_LOCK_CHILD_ACTION_20261202";
    const WORLD_LOCK_CHILD_READY: &str = "RE_MINECRAFT_WORLD_LOCK_CHILD_READY_20261202";

    #[test]
    fn world_lock_subprocess_helper() {
        let Some(raw_world) = std::env::var_os(WORLD_LOCK_CHILD_WORLD) else { return };
        let raw_world = PathBuf::from(raw_world);
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let world = canonical_world_path(&raw_world).expect("child world path must canonicalize");
        assert!(world.starts_with(&temp), "subprocess fixture must stay in temp: {}", world.display());
        assert!(world.file_name().and_then(|name| name.to_str()).unwrap_or_default().starts_with("world_lock_"));
        let action = std::env::var(WORLD_LOCK_CHILD_ACTION).expect("child action");
        match action.as_str() {
            "hold" => {
                let _lock = acquire_world_lock(&world).expect("child acquires world lock");
                std::fs::write(std::env::var_os(WORLD_LOCK_CHILD_READY).unwrap(), b"locked").unwrap();
                loop { std::thread::sleep(Duration::from_secs(30)); }
            }
            "contend" => assert!(
                matches!(acquire_world_lock(&world), Err(LocalServerError::WorldAlreadyRunning(_))),
                "child must observe the existing OS lock"
            ),
            _ => panic!("unknown world lock subprocess action"),
        }
    }

    fn start_world_lock_child(world: &Path, action: &str, ready: Option<&Path>) -> std::process::Child {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .arg("world_lock_subprocess_helper")
            .arg("--nocapture")
            .env(WORLD_LOCK_CHILD_WORLD, world)
            .env(WORLD_LOCK_CHILD_ACTION, action);
        if let Some(ready) = ready {
            command.env(WORLD_LOCK_CHILD_READY, ready);
        }
        command.spawn().expect("launch world lock subprocess")
    }

    struct LockHolderChild(Option<std::process::Child>);

    impl LockHolderChild {
        fn new(child: std::process::Child) -> Self { Self(Some(child)) }

        fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
            self.0.as_mut().expect("child is still owned").try_wait()
        }

        fn terminate(&mut self) {
            if let Some(mut child) = self.0.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    impl Drop for LockHolderChild {
        fn drop(&mut self) { self.terminate(); }
    }

    #[test]
    fn world_lock_is_shared_across_processes_and_canonical_path_aliases() {
        let root = temp_world("world_lock_process");
        let world = root.join("world_lock_save");
        let alias_parent = root.join("alias_parent");
        std::fs::create_dir_all(&world).unwrap();
        std::fs::create_dir_all(&alias_parent).unwrap();
        let world = std::fs::canonicalize(world).unwrap();
        let alias = alias_parent.join("..").join("world_lock_save");
        let ready = root.join("holder.ready");

        let mut holder = LockHolderChild::new(start_world_lock_child(&world, "hold", Some(&ready)));
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while !ready.exists() {
            if let Some(status) = holder.try_wait().unwrap() {
                panic!("lock holder exited before acquiring lock: {status}");
            }
            assert!(std::time::Instant::now() < deadline, "timed out waiting for child lock acquisition");
            std::thread::sleep(Duration::from_millis(10));
        }

        let contender = start_world_lock_child(&alias, "contend", None).wait_with_output().unwrap();
        assert!(contender.status.success(), "canonical alias did not contend on the same lock\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&contender.stdout), String::from_utf8_lossy(&contender.stderr));
        holder.terminate();

        let reacquired = acquire_world_lock(&world).expect("OS releases lock after abnormal process exit");
        drop(reacquired);
        let _ = std::fs::remove_file(world_lock_path(&world).unwrap());
        remove_temp_world_safely(&root);
    }

    #[tokio::test]
    async fn startup_failure_releases_world_lock() {
        let world = temp_world("world_lock_startup_failure");
        std::fs::create_dir_all(&world).unwrap();
        std::fs::write(world.join("level.dat"), b"invalid level data").unwrap();
        let result = LocalServerHandle::start(config(world.clone())).await;
        assert!(result.is_err(), "corrupt world must fail startup while holding the lock");
        let error = result.err().unwrap();
        assert!(error.to_string().contains("world"));
        let canonical = canonical_world_path(&world).unwrap();
        let reacquired = acquire_world_lock(&canonical).expect("startup error must drop its local guard");
        drop(reacquired);
        let _ = std::fs::remove_file(world_lock_path(&canonical).unwrap());
        remove_temp_world_safely(&world);
    }

    #[tokio::test]
    async fn new_hardcore_world_persists_consistent_native_settings() {
        let world_dir = temp_world("hardcore");
        let mut server = LocalServerHandle::start(LocalWorldConfig::new(
            world_dir.clone(), "Hardcore Test".into(), "1234".into(),
            GameMode::Creative, Difficulty::Easy, true, true, false,
        )).await.unwrap();
        assert!(matches!(
            LocalServerHandle::start(config(world_dir.clone())).await,
            Err(LocalServerError::WorldAlreadyRunning(_)),
        ));
        shutdown_succeeds(&mut server).await;
        let level = WorldStorage::read_level_checked(&world_dir).unwrap().unwrap();
        assert_eq!(level.level_name, "Hardcore Test");
        assert_eq!(level.game_type, GameMode::Survival.id());
        assert_eq!(level.difficulty, Difficulty::Hard.id());
        assert!(level.hardcore);
        assert!(!level.allow_commands);
        assert!(level.difficulty_locked);

        let mut reopened = LocalServerHandle::start(config(world_dir.clone())).await.unwrap();
        shutdown_succeeds(&mut reopened).await;
        let cold = WorldStorage::read_level_checked(&world_dir).unwrap().unwrap();
        assert_eq!(cold.level_name, "Hardcore Test");
        assert_eq!(cold.game_type, GameMode::Survival.id());
        assert_eq!(cold.difficulty, Difficulty::Hard.id());
        assert!(cold.hardcore);
        assert!(!cold.allow_commands);
        assert!(cold.difficulty_locked);
        let _ = std::fs::remove_dir_all(&world_dir);
    }

    #[tokio::test]
    async fn fresh_flat_hardcore_settings_are_written_before_the_second_open() {
        let world_dir = temp_world("flat_hardcore");
        let mut server = LocalServerHandle::start(LocalWorldConfig::new(
            world_dir.clone(), "Flat Hardcore".into(), "55".into(),
            GameMode::Creative, Difficulty::Easy, true, true, false,
        ).with_world_preset(crate::world_gen_saved_data::WorldPreset::Flat)).await.unwrap();
        shutdown_succeeds(&mut server).await;
        let level = WorldStorage::read_level_checked(&world_dir).unwrap().unwrap();
        assert_eq!(level.level_name, "Flat Hardcore");
        assert_eq!(level.game_type, GameMode::Survival.id());
        assert_eq!(level.difficulty, Difficulty::Hard.id());
        assert!(level.hardcore);
        assert!(!level.allow_commands);
        assert!(level.difficulty_locked);
        assert_eq!((level.shared_spawn.x, level.shared_spawn.y, level.shared_spawn.z), (8, -60, 8));

        let mut reopened = LocalServerHandle::start(config(world_dir.clone())).await.unwrap();
        shutdown_succeeds(&mut reopened).await;
        let cold = WorldStorage::read_level_checked(&world_dir).unwrap().unwrap();
        assert_eq!(cold.level_name, "Flat Hardcore");
        assert_eq!(cold.game_type, GameMode::Survival.id());
        assert_eq!(cold.difficulty, Difficulty::Hard.id());
        assert!(cold.hardcore);
        assert!(!cold.allow_commands);
        assert!(cold.difficulty_locked);
        let _ = std::fs::remove_dir_all(&world_dir);
    }

    #[tokio::test]
    async fn flat_world_creation_saves_and_reopens_the_saved_preset() {
        use crate::world_gen_saved_data::WorldPreset;
        let world_dir = temp_world("flat_create_reopen");
        let mut flat = config(world_dir.clone());
        flat.world_preset = WorldPreset::Flat;
        let mut server = LocalServerHandle::start(flat).await.unwrap();
        shutdown_succeeds(&mut server).await;
        let sidecar = crate::world_gen_saved_data::sidecar_path(&world_dir);
        let saved = crate::world_gen_saved_data::WorldGenSavedData::read(&sidecar).unwrap();
        assert_eq!(saved.seed(), 8675309);
        assert_eq!(
            crate::worldgen_plan::WorldgenPlan::from_saved_data(&saved).unwrap().profile(),
            crate::terrain::DimensionProfile::FLAT,
        );

        let mut reopened = LocalServerHandle::start(config(world_dir.clone())).await.unwrap();
        shutdown_succeeds(&mut reopened).await;
        assert_eq!(
            crate::world_gen_saved_data::WorldGenSavedData::read(&sidecar).unwrap().root(),
            saved.root(),
        );
        let mut storage = WorldStorage::try_open_with_seed(&world_dir, 1).unwrap();
        let chunk = storage.load_chunk_checked(0, 0).unwrap().expect("spawn chunk saved");
        assert_eq!(chunk.block_at(0, -61, 0), crate::worldgen::GRASS_BLOCK);
        assert_eq!(chunk.height_surface(0, 0), -60);
        let level = WorldStorage::read_level_checked(&world_dir).unwrap().unwrap();
        assert_eq!(level.shared_spawn.x, 8);
        assert_eq!(level.shared_spawn.y, -60);
        assert_eq!(level.shared_spawn.z, 8);
        let _ = std::fs::remove_dir_all(&world_dir);
    }

    #[tokio::test]
    async fn saved_world_settings_win_and_are_saved_again_on_shutdown() {
        let world_dir = temp_world("reopen");
        let mut storage = WorldStorage::open_with_seed(&world_dir, 41);
        storage.level.level_name = "Saved Name".into();
        storage.level.game_type = GameMode::Creative.id();
        storage.level.difficulty = Difficulty::Normal.id();
        storage.level.hardcore = false;
        storage.level.allow_commands = false;
        storage.level.difficulty_locked = true;
        storage.level.seed = 41;
        storage.save_level().unwrap();
        drop(storage);

        let mut server = LocalServerHandle::start(config(world_dir.clone())).await.unwrap();
        shutdown_succeeds(&mut server).await;
        let reopened = WorldStorage::read_level_checked(&world_dir).unwrap().unwrap();
        assert_eq!(reopened.level_name, "Saved Name");
        assert_eq!(reopened.game_type, GameMode::Creative.id());
        assert_eq!(reopened.difficulty, Difficulty::Normal.id());
        assert!(!reopened.hardcore);
        assert!(!reopened.allow_commands);
        assert!(reopened.difficulty_locked);
        assert_eq!(reopened.seed, 41);
        let _ = std::fs::remove_dir_all(&world_dir);
    }

    #[tokio::test]
    async fn corrupt_spawn_region_fails_before_saving_existing_world() {
        let world_dir = temp_world("corrupt_spawn");
        let storage = WorldStorage::open_with_seed(&world_dir, 41);
        drop(storage);
        let level_path = world_dir.join("level.dat");
        let before_level = std::fs::read(&level_path).unwrap();
        let region_path = world_dir.join("dimensions/minecraft/overworld/region/r.-1.-1.mca");
        std::fs::write(&region_path, b"damaged region").unwrap();
        let sidecar_path = world_dir.join("state_overrides.bin");
        std::fs::write(&sidecar_path, b"retain sidecar").unwrap();
        let result = LocalServerHandle::start(config(world_dir.clone())).await;
        assert!(result.is_err());
        assert_eq!(std::fs::read(&level_path).unwrap(), before_level);
        assert_eq!(std::fs::read(&region_path).unwrap(), b"damaged region");
        assert_eq!(std::fs::read(&sidecar_path).unwrap(), b"retain sidecar");
        let _ = std::fs::remove_dir_all(&world_dir);
    }

    #[tokio::test]
    async fn shutdown_joins_with_an_idle_socket() {
        let world_dir = temp_world("idle_socket_shutdown");
        let mut server = tokio::time::timeout(
            Duration::from_secs(30),
            LocalServerHandle::start(config(world_dir.clone())),
        ).await.expect("local server startup timed out").unwrap();
        let mut socket = tokio::time::timeout(
            Duration::from_secs(5),
            TcpStream::connect(server.local_addr()),
        ).await.expect("idle socket connect timed out").unwrap();

        // Let the accept loop register the connection before exercising shutdown.
        tokio::time::sleep(Duration::from_millis(50)).await;
        tokio::time::timeout(Duration::from_secs(10), shutdown_succeeds(&mut server))
            .await.expect("shutdown did not join the idle connection");
        let mut buffer = [0; 1];
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), socket.read(&mut buffer))
            .await.expect("idle socket was not closed after shutdown").unwrap(), 0);
        std::fs::remove_dir_all(&world_dir).unwrap();
    }

    #[tokio::test]
    async fn shutdown_joins_with_a_half_handshake_socket() {
        let world_dir = temp_world("half_handshake_shutdown");
        let mut server = tokio::time::timeout(
            Duration::from_secs(30),
            LocalServerHandle::start(config(world_dir.clone())),
        ).await.expect("local server startup timed out").unwrap();
        let mut socket = tokio::time::timeout(
            Duration::from_secs(5),
            TcpStream::connect(server.local_addr()),
        ).await.expect("half-handshake socket connect timed out").unwrap();
        // Declares a five-byte packet but sends only its handshake packet ID.
        socket.write_all(&[0x05, 0x00]).await.unwrap();

        // Let the accept loop register the connection and begin reading its frame.
        tokio::time::sleep(Duration::from_millis(50)).await;
        tokio::time::timeout(Duration::from_secs(10), shutdown_succeeds(&mut server))
            .await.expect("shutdown did not join the half-handshake connection");
        let mut buffer = [0; 1];
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), socket.read(&mut buffer))
            .await.expect("half-handshake socket was not closed after shutdown").unwrap(), 0);
        std::fs::remove_dir_all(&world_dir).unwrap();
    }

    #[tokio::test]
    async fn local_player_stop_command_runs_runner_drain_and_cold_saves_world() {
        let world_dir = temp_world("player_stop_command");
        let mut server = LocalServerHandle::start(config(world_dir.clone())).await.unwrap();
        let state = server.test_state.as_ref().expect("test runner state").clone();
        let pos = (8, 300, 8);
        let uuid = [0xF2; 16];
        let runtime_key = 0xD2_6D;
        let profile = crate::server::GameProfile { uuid, name: "DrainRecovery".into() };
        let mut lease = state.new_player_session(uuid, runtime_key);
        let prepared = state.world.lock().unwrap_or_else(|error| error.into_inner())
            .prepare_player_session_state(uuid, &profile.name).unwrap();
        lease.bind_prepared_dimension(prepared.dimension).unwrap();
        let token = lease.token;
        let player_name = profile.name.clone();
        state.activate_player_session(
            &lease,
            &profile,
            "127.0.0.1:25565".parse().unwrap(),
            move |world| world.commit_player_session_state(runtime_key, token, &player_name, uuid, prepared),
        ).unwrap();
        let diamond = crate::block_interaction::item_id_of("diamond").unwrap() as u32;
        let oak_log = crate::block_interaction::item_id_of("oak_log").unwrap() as u32;
        let stick = crate::block_interaction::item_id_of("stick").unwrap() as u32;
        {
            let mut worlds = state.world.lock().unwrap_or_else(|error| error.into_inner());
            let world = worlds.legacy_overworld_mut();
            assert!(world.set_block(pos, crate::worldgen::STONE));
            world.set_player_pos(runtime_key, (8.5, 70.0, 8.5));
            let inventory = world.inventories.get_mut(&runtime_key).expect("committed inventory");
            for slot in 0..crate::inventory::SLOT_COUNT {
                inventory.set_slot(slot, crate::inventory::Stack::of(diamond, 64));
            }
            let crafting = world.crafting.entry(runtime_key).or_default();
            crafting.set_slot(crate::crafting::GRID_MENU_FIRST, crate::inventory::Stack::of(oak_log, 2));
            crafting.carried = crate::inventory::Stack::of(stick, 3);
        }
        // Simulate a connection task that panicked after activation: its lease
        // drops without the normal finish_player_session cleanup.
        drop(lease);
        server.inject_save_failures(1);

        assert_eq!(crate::connection::run_command(&state, "stop"),
            "Stopping the server after draining connected players");
        let event = tokio::time::timeout(Duration::from_secs(10), server.next_event())
            .await.expect("player stop command did not drive the local runner to recover");
        assert!(matches!(event, LocalServerEvent::ShutdownAttemptFailed { attempt: 1, .. }),
            "the injected first save failure must leave recovery retryable, got {event:?}");
        assert!(state.is_draining());
        assert_eq!(state.player_count(), 0,
            "the token-owned active session is detached only after its UUID snapshot is captured");
        {
            let worlds = state.world.lock().unwrap_or_else(|error| error.into_inner());
            assert_eq!(worlds.legacy_overworld().dropped_items.values()
                .map(|item| item.stack.count).sum::<u32>(), 5,
                "the full inventory routes the two grid items and cursor to persisted drops once");
        }
        let event = tokio::time::timeout(Duration::from_secs(10), server.shutdown_attempt())
            .await.expect("retrying a recovered session save did not stop the runner");
        assert!(matches!(event, LocalServerEvent::Stopped(Ok(()))),
            "player stop must complete through the runner-owned recovery and retry path, got {event:?}");
        assert!(matches!(state.pre_login_admission([0xF1; 16]),
            Err(crate::session::AdmissionFailure::ServerStopping)));

        let mut storage = WorldStorage::try_open_with_seed(&world_dir, 8675309).unwrap();
        storage.component_context = std::sync::Arc::new(crate::inventory::native_component_context());
        let cold = storage.load_chunk_checked(0, 0).unwrap().expect("saved spawn chunk");
        assert_eq!(cold.block_at(pos.0 as usize, pos.1, pos.2 as usize), crate::worldgen::STONE);
        let player = storage.load_player_uuid_checked(&uuid).unwrap().expect("recovered UUID playerdata");
        assert_eq!(player.pos, Some((8.5, 70.0, 8.5)));
        assert_eq!(player.inventory.slot(0), crate::inventory::Stack::of(diamond, 64));
        let dropped = WorldStorage::load_dropped_items_checked(&world_dir, storage.component_context.as_ref())
            .unwrap();
        assert_eq!(dropped.iter().map(|item| item.stack.count).sum::<u32>(), 5,
            "cold reopen retains the full-inventory crafting grid and cursor overflow");
        drop(storage);
        drop(state);
        remove_temp_world_safely(&world_dir);
    }

    #[tokio::test]
    async fn inner_runner_panic_joins_then_saves_and_releases_world_lock() {
        let world_dir = temp_world("inner_runner_panic");
        let mut server = LocalServerHandle::start(config(world_dir.clone())).await.unwrap();
        let state = server.test_state.as_ref().expect("test runner state").clone();
        let pos = (9, 300, 9);
        state.world.lock().unwrap().legacy_overworld_mut()
            .set_block(pos, crate::worldgen::STONE);
        server.inject_runner_panic(1);
        server.request_shutdown().unwrap();

        let event = tokio::time::timeout(Duration::from_secs(10), server.next_event())
            .await.expect("caught runner-loop panic did not finish its bounded shutdown");
        match event {
            LocalServerEvent::Stopped(Err(LocalServerError::Task(error))) => {
                assert!(error.contains("shutdown save completed successfully"));
                assert!(error.contains("runner event loop panicked"));
            }
            other => panic!("runner panic must be reported after a confirmed save, got {other:?}"),
        }
        assert!(state.is_draining());
        let mut storage = WorldStorage::try_open_with_seed(&world_dir, 8675309).unwrap();
        let cold = storage.load_chunk_checked(0, 0).unwrap().expect("saved spawn chunk");
        assert_eq!(cold.block_at(pos.0 as usize, pos.1, pos.2 as usize), crate::worldgen::STONE);
        drop(storage);
        drop(state);

        // The registry owner is released only after save confirmation.
        let mut reopened = LocalServerHandle::start(config(world_dir.clone())).await.unwrap();
        shutdown_succeeds(&mut reopened).await;
        remove_temp_world_safely(&world_dir);
    }

    #[tokio::test]
    async fn ticker_panic_drains_connections_and_strands_without_final_save() {
        let world_dir = temp_world("ticker_panic_stranded");
        let mut server = LocalServerHandle::start(config(world_dir.clone())).await.unwrap();
        let state = server.test_state.as_ref().expect("test runner state").clone();
        let pos = (11, 300, 11);
        state.world.lock().unwrap_or_else(|error| error.into_inner())
            .legacy_overworld_mut().set_block(pos, crate::worldgen::STONE);
        let level_path = world_dir.join("level.dat");
        let sentinel = b"must remain unchanged after an unverified ticker panic".to_vec();
        std::fs::write(&level_path, &sentinel).unwrap();

        server.inject_ticker_panic();
        let event = tokio::time::timeout(Duration::from_secs(10), server.next_event())
            .await.expect("ticker failure did not reach the local runner");
        match event {
            LocalServerEvent::Stopped(Err(LocalServerError::Task(error))) => {
                assert!(error.contains("runner stranded"), "ticker failure must be terminal: {error}");
                assert!(error.contains("final save was skipped"), "partial tick state must not be committed: {error}");
                assert!(error.contains("world lock retained"));
            }
            other => panic!("ticker panic must strand the world without saving, got {other:?}"),
        }
        assert!(state.is_draining(), "ticker failure must close admission before returning");
        assert!(matches!(state.pre_login_admission([0xD3; 16]),
            Err(crate::session::AdmissionFailure::ServerStopping)));
        assert!(tokio::net::TcpStream::connect(server.local_addr()).await.is_err(),
            "the listener must be closed after the ticker fails");
        assert_eq!(std::fs::read(&level_path).unwrap(), sentinel,
            "uncertain tick state must not overwrite the on-disk world");
        assert!(matches!(
            LocalServerHandle::start(config(world_dir.clone())).await,
            Err(LocalServerError::WorldAlreadyRunning(_)),
        ), "stranded ticker owner must retain the OS world lock");

        drop(server);
        release_local_server_state(&state);
        drop(state);
        remove_temp_world_safely(&world_dir);
    }

    #[tokio::test]
    async fn outer_runner_panic_stays_stranded_and_retains_lock_after_handle_drop() {
        let world_dir = temp_world("outer_runner_panic_stranded");
        let mut server = LocalServerHandle::start(config(world_dir.clone())).await.unwrap();
        let state = server.test_state.as_ref().expect("test runner state").clone();
        let retained_state = state.clone();
        let uuid = [0xF5; 16];
        let runtime_key = 0xF5_6D;
        let profile = crate::server::GameProfile { uuid, name: "StrandedRunner".into() };
        let mut lease = state.new_player_session(uuid, runtime_key);
        let prepared = state.world.lock().unwrap().prepare_player_session_state(uuid, &profile.name).unwrap();
        lease.bind_prepared_dimension(prepared.dimension).unwrap();
        let token = lease.token;
        let name = profile.name.clone();
        state.activate_player_session(
            &lease,
            &profile,
            "127.0.0.1:25565".parse().unwrap(),
            move |world| world.commit_player_session_state(runtime_key, token, &name, uuid, prepared),
        ).unwrap();
        drop(lease);

        server.inject_runner_panic(2);
        let event = tokio::time::timeout(Duration::from_secs(10), server.shutdown_attempt())
            .await.expect("stranded supervisor did not report its terminal failure");
        match event {
            LocalServerEvent::Stopped(Err(LocalServerError::Task(error))) => {
                assert!(error.contains("runner stranded"), "must not report ordinary save success: {error}");
                assert!(error.contains("world lock retained"));
            }
            other => panic!("outer supervisor panic must fail closed as stranded, got {other:?}"),
        }
        assert_eq!(state.player_count(), 1, "no after-join recovery may run before connection joins are confirmed");
        assert!(server.force_stop().is_err(), "ordinary force-stop is unavailable for a stranded runner");
        drop(server);
        drop(state);
        assert!(matches!(
            LocalServerHandle::start(config(world_dir.clone())).await,
            Err(LocalServerError::WorldAlreadyRunning(_)),
        ), "the independent owner retains the lock after the handle disappears");

        // Test-only release avoids leaking this intentionally stranded owner to
        // unrelated tests; production has no automatic stranded-state release.
        release_local_server_state(&retained_state);
        drop(retained_state);
        remove_temp_world_safely(&world_dir);
    }

    #[tokio::test]
    async fn explicit_force_stop_releases_owner_only_after_confirmed_abandonment() {
        let world_dir = temp_world("force_stop_owner_release");
        let mut server = LocalServerHandle::start(config(world_dir.clone())).await.unwrap();
        server.inject_save_failures(1);
        assert!(matches!(server.shutdown_attempt().await,
            LocalServerEvent::ShutdownAttemptFailed { attempt: 1, .. }));
        server.force_stop().unwrap();
        assert!(matches!(server.next_event().await, LocalServerEvent::StoppedWithoutSaving));

        let mut reopened = LocalServerHandle::start(config(world_dir.clone())).await.unwrap();
        shutdown_succeeds(&mut reopened).await;
        remove_temp_world_safely(&world_dir);
    }

    #[tokio::test]
    async fn failed_shutdown_save_retains_lock_and_dirty_world_for_retry() {
        let world_dir = temp_world("retryable_shutdown");
        let mut server = LocalServerHandle::start(config(world_dir.clone())).await.unwrap();
        let pos = (8, 300, 8);
        {
            let state = server.test_state.as_ref().expect("test runner state");
            let mut worlds = state.world.lock().unwrap_or_else(|error| error.into_inner());
            assert!(worlds.legacy_overworld_mut().set_block(pos, crate::worldgen::STONE));
        }
        server.inject_save_failures(1);

        match server.shutdown_attempt().await {
            LocalServerEvent::ShutdownAttemptFailed { attempt, error } => {
                assert_eq!(attempt, 1);
                assert!(error.contains("injected transient save I/O failure"));
            }
            event => panic!("expected nonterminal save failure, got {event:?}"),
        }
        let state = server.test_state.as_ref().expect("test runner state");
        assert!(state.is_draining(), "a parked failed-save runner remains quiesced");
        assert!(matches!(state.pre_login_admission([0xE1; 16]),
            Err(crate::session::AdmissionFailure::ServerStopping)),
            "local shutdown must reject login attempts throughout save retry");
        assert!(matches!(
            LocalServerHandle::start(config(world_dir.clone())).await,
            Err(LocalServerError::WorldAlreadyRunning(_)),
        ), "the failed runner must retain the canonical world lock");
        assert_eq!(
            server.test_state.as_ref().unwrap().world.lock()
                .unwrap_or_else(|error| error.into_inner())
                .legacy_overworld().block(pos),
            Some(crate::worldgen::STONE),
            "the unsaved in-memory edit remains owned by the parked runner",
        );

        assert!(matches!(server.shutdown_attempt().await, LocalServerEvent::Stopped(Ok(()))),
            "repeating shutdown_attempt after a retryable failure starts the next save instead of waiting forever");

        let mut storage = WorldStorage::try_open_with_seed(&world_dir, 8675309).unwrap();
        let cold = storage.load_chunk_checked(0, 0).unwrap().expect("saved spawn chunk");
        assert_eq!(cold.block_at(pos.0 as usize, pos.1, pos.2 as usize), crate::worldgen::STONE);
        drop(storage);

        // A fresh server can now acquire the lock and cold-load the committed edit.
        let mut reopened = LocalServerHandle::start(config(world_dir.clone())).await.unwrap();
        {
            let state = reopened.test_state.as_ref().unwrap();
            let mut worlds = state.world.lock().unwrap_or_else(|error| error.into_inner());
            assert_eq!(worlds.legacy_overworld_mut().block(pos), Some(crate::worldgen::STONE));
        }
        shutdown_succeeds(&mut reopened).await;
        remove_temp_world_safely(&world_dir);
    }

    #[tokio::test]
    async fn dropped_local_handle_retries_failed_saves_until_repair_and_cold_reopen() {
        let world_dir = temp_world("dropped_handle_retry");
        let mut server = LocalServerHandle::start(config(world_dir.clone())).await.unwrap();
        let pos = (8, 300, 8);
        let drop_stack = crate::inventory::Stack::of(
            crate::block_interaction::item_id_of("diamond").expect("registered item") as u32,
            3,
        );
        {
            let state = server.test_state.as_ref().expect("test runner state");
            let mut worlds = state.world.lock().unwrap_or_else(|error| error.into_inner());
            assert!(worlds.legacy_overworld_mut().set_block(pos, crate::worldgen::STONE));
            worlds.legacy_overworld_mut().spawn_scattered_drop(
                (8.5, 301.0, 8.5),
                drop_stack.clone(),
            );
        }

        // Keep the test's original empty sidecar intact while a directory at
        // the destination injects a persistent, real filesystem write failure.
        let dropped_items = world_dir.join("dropped_items.dat");
        let original_dropped_items = world_dir.join("dropped_items.before_retry_test");
        if dropped_items.exists() {
            std::fs::rename(&dropped_items, &original_dropped_items).unwrap();
        }
        std::fs::create_dir(&dropped_items).unwrap();
        server.inject_save_failures(2);
        let remaining_injected_failures = server.test_save_failures.clone();
        let canonical = canonical_world_path(&world_dir).unwrap();
        drop(server);

        let failures_deadline = Instant::now() + Duration::from_secs(5);
        while remaining_injected_failures.load(std::sync::atomic::Ordering::SeqCst) != 0 {
            assert!(Instant::now() < failures_deadline, "drop did not drive the first two failed save attempts");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(matches!(
            acquire_world_lock(&canonical),
            Err(LocalServerError::WorldAlreadyRunning(_)),
        ), "the receiver-closed retry loop must retain the world lock during repeated failures");

        std::fs::remove_dir(&dropped_items).unwrap();
        let release_deadline = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < release_deadline, "closed-owner save retry did not succeed after filesystem repair");
            match acquire_world_lock(&canonical) {
                Ok(lock) => { drop(lock); break; }
                Err(LocalServerError::WorldAlreadyRunning(_)) => tokio::time::sleep(Duration::from_millis(50)).await,
                Err(error) => panic!("could not verify released world lock: {error}"),
            }
        }

        let mut storage = WorldStorage::try_open_with_seed(&world_dir, 8675309).unwrap();
        let cold = storage.load_chunk_checked(0, 0).unwrap().expect("saved spawn chunk");
        assert_eq!(cold.block_at(pos.0 as usize, pos.1, pos.2 as usize), crate::worldgen::STONE);
        drop(storage);

        // A retry that only released the lock would still lose the in-memory
        // entity snapshot. Reopen through the production server loader and
        // verify the item sidecar now contains the exact pending stack.
        let mut reopened = LocalServerHandle::start(config(world_dir.clone())).await.unwrap();
        {
            let state = reopened.test_state.as_ref().expect("reopened server state");
            let worlds = state.world.lock().unwrap_or_else(|error| error.into_inner());
            assert!(worlds.legacy_overworld().dropped_items.values().any(|item| item.stack == drop_stack),
                "closed-owner retry must persist the dropped-item snapshot before releasing the world lock");
        }
        shutdown_succeeds(&mut reopened).await;
        remove_temp_world_safely(&world_dir);
    }
}

async fn run_local_server(
    listener: TcpListener,
    state: Arc<ServerState>,
    shutdown: watch::Sender<bool>,
    commands: mpsc::UnboundedReceiver<LocalServerCommand>,
    events: mpsc::UnboundedSender<LocalServerEvent>,
    save_failures: Arc<std::sync::atomic::AtomicUsize>,
    panic_injection: Arc<std::sync::atomic::AtomicUsize>,
    ticker_panic: watch::Sender<bool>,
    ticker_panic_rx: watch::Receiver<bool>,
    host_stream: tokio::net::TcpStream,
    host_commands: bool,
) -> Result<(), LocalServerError> {
    match std::panic::AssertUnwindSafe(run_local_server_supervisor(
        listener, state, shutdown, commands, events, save_failures, panic_injection,
        ticker_panic, ticker_panic_rx, host_stream, host_commands,
    )).catch_unwind().await {
        Ok(result) => result,
        Err(_) => Err(LocalServerError::Task(
            "runner stranded: supervisor panicked before connection join/save confirmation; world lock retained".into(),
        )),
    }
}

async fn run_local_server_supervisor(
    listener: TcpListener,
    state: Arc<ServerState>,
    shutdown: watch::Sender<bool>,
    mut commands: mpsc::UnboundedReceiver<LocalServerCommand>,
    events: mpsc::UnboundedSender<LocalServerEvent>,
    save_failures: Arc<std::sync::atomic::AtomicUsize>,
    panic_injection: Arc<std::sync::atomic::AtomicUsize>,
    ticker_panic: watch::Sender<bool>,
    mut ticker_panic_rx: watch::Receiver<bool>,
    host_stream: tokio::net::TcpStream,
    host_commands: bool,
) -> Result<(), LocalServerError> {
    let _keep_ticker_panic_sender_alive = &ticker_panic;
    let mut connections = JoinSet::new();
    let mut host_connection = crate::connection::GameConnection::new_with_shutdown(
        host_stream, 0, shutdown.subscribe(),
    );
    if host_commands { host_connection.enable_local_host_commands(); }
    let host_state = state.clone();
    let host_shutdown = shutdown.subscribe();
    connections.spawn(async move {
        crate::connection::handle_connection_with_shutdown(host_connection, host_state, host_shutdown).await
    });
    let mut task_errors = Vec::new();
    let mut ticks = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_millis(50),
        Duration::from_millis(50),
    );
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // Exactly one shared-world ticker for this local server. Connection
    // handlers only flush per-connection output and never advance world time.
    let ticker_state = state.clone();
    let ticker_shutdown = shutdown.subscribe();
    let mut world_ticker = tokio::spawn(async move {
        tokio::select! {
            changed = ticker_panic_rx.changed() => {
                if changed.is_ok() && *ticker_panic_rx.borrow_and_update() {
                    panic!("injected world ticker panic");
                }
            }
            _ = crate::connection::run_world_ticker(ticker_state, ticker_shutdown) => {}
        }
    });

    let loop_result = std::panic::AssertUnwindSafe(run_local_accept_tick_loop(
        &listener, &state, &shutdown, &mut commands, &mut connections, &mut task_errors,
        &mut ticks, &panic_injection, &mut world_ticker,
    )).catch_unwind().await;
    let (ticker_joined, observed_ticker_failure) = match loop_result {
        Ok(result) => result,
        Err(_) => {
            task_errors.push("runner event loop panicked; shutdown recovery will continue".into());
            (false, None)
        }
    };

    // Test-only outer-supervisor panic models the boundary where JoinSet
    // ownership is no longer known. The outer catch returns stranded without
    // joining connections or invoking after-join recovery.
    if panic_injection.compare_exchange(2, 0, std::sync::atomic::Ordering::SeqCst,
        std::sync::atomic::Ordering::SeqCst).is_ok() {
        panic!("injected outer local-server supervisor panic");
    }

    state.begin_draining();
    state.stop_requested.store(true, std::sync::atomic::Ordering::SeqCst);
    shutdown.send_replace(true);
    drop(listener);
    let ticker_failure = match observed_ticker_failure {
        Some(error) => Some(error),
        None if ticker_joined => None,
        None => stop_and_join_world_ticker(&mut world_ticker).await.err(),
    };

    let graceful_joined = tokio::time::timeout(
        Duration::from_secs(10), join_local_connections(&mut connections, &mut task_errors),
    ).await.is_ok();
    if !graceful_joined {
        connections.abort_all();
        let aborted_joined = tokio::time::timeout(
            Duration::from_secs(2), join_local_connections(&mut connections, &mut task_errors),
        ).await.is_ok();
        if !aborted_joined {
            // No player recovery or save is safe until every connection task
            // is confirmed joined. The independent registry keeps the lock.
            return Err(LocalServerError::Task(
                "runner stranded: connection tasks did not join after shutdown/abort; world lock retained".into(),
            ));
        }
    }

    if let Some(error) = ticker_failure {
        return Err(LocalServerError::Task(format!(
            "runner stranded: world ticker did not complete a verified shutdown boundary ({error}); connections were joined, final save was skipped, world lock retained",
        )));
    }

    let mut attempt = 1u64;
    loop {
        let save_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let recovery_result = state.recover_draining_player_sessions_after_join();
            let injected_failure = save_failures.fetch_update(
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
                |remaining| (remaining > 0).then(|| remaining - 1),
            ).is_ok();
            match recovery_result {
                Err(error) => Err(format!("draining player recovery failed: {error}")),
                Ok(()) if injected_failure => Err("injected transient save I/O failure".to_string()),
                Ok(()) => state.world.lock().unwrap_or_else(|error| error.into_inner())
                    .save_world(),
            }
        })).unwrap_or_else(|_| Err(
            "panic during recovery/final-save attempt; state and world lock retained for retry".into(),
        ));
        match save_result {
            Ok(()) => {
                release_local_server_state(&state);
                break;
            }
            Err(error) => {
                let _ = events.send(LocalServerEvent::ShutdownAttemptFailed { attempt, error });
                loop {
                    match commands.recv().await {
                        Some(LocalServerCommand::RetrySave) => {
                            attempt = attempt.saturating_add(1);
                            break;
                        }
                        Some(LocalServerCommand::ForceStop) => {
                            release_local_server_state(&state);
                            return Err(LocalServerError::ForcedWithoutSaving);
                        }
                        Some(LocalServerCommand::BeginShutdown) => {}
                        None => {
                            eprintln!("local server shutdown save failed after its handle was dropped; retaining world lock and retrying in one second");
                            tokio::time::sleep(Duration::from_secs(1)).await;
                            attempt = attempt.saturating_add(1);
                            break;
                        }
                    }
                }
            }
        };
    }
    if !task_errors.is_empty() {
        // Save was confirmed, so the lock may be released even though the
        // runner reports the recovered event-loop/connection fault.
        return Err(LocalServerError::Task(format!(
            "shutdown save completed successfully; connection/accept errors: {}",
            task_errors.join("; "),
        )));
    }
    Ok(())
}

async fn run_local_accept_tick_loop(
    listener: &TcpListener,
    state: &Arc<ServerState>,
    shutdown: &watch::Sender<bool>,
    commands: &mut mpsc::UnboundedReceiver<LocalServerCommand>,
    connections: &mut JoinSet<Result<(), String>>,
    task_errors: &mut Vec<String>,
    ticks: &mut tokio::time::Interval,
    panic_injection: &std::sync::atomic::AtomicUsize,
    world_ticker: &mut JoinHandle<()>,
) -> (bool, Option<String>) {
    loop {
        tokio::select! {
            biased;
            result = &mut *world_ticker => {
                let expected_stop = state.stop_requested.load(std::sync::atomic::Ordering::SeqCst);
                let failure = classify_ticker_completion(result, expected_stop);
                state.begin_draining();
                state.stop_requested.store(true, std::sync::atomic::Ordering::SeqCst);
                shutdown.send_replace(true);
                break (true, failure);
            }
            command = commands.recv() => {
                if panic_injection.compare_exchange(1, 0, std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst).is_ok() {
                    panic!("injected local-server event-loop panic");
                }
                match command {
                    Some(LocalServerCommand::BeginShutdown) | None => {
                        state.begin_draining();
                        shutdown.send_replace(true);
                        break (false, None);
                    }
                    Some(LocalServerCommand::RetrySave | LocalServerCommand::ForceStop) => {}
                }
            }
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    let _ = stream.set_nodelay(true);
                    let rate_limit = state.properties.get("rate-limit")
                        .and_then(|value| value.parse().ok()).unwrap_or(0);
                    let connection = crate::connection::GameConnection::new_with_shutdown(
                        stream, rate_limit, shutdown.subscribe(),
                    );
                    let connection_state = state.clone();
                    let connection_shutdown = shutdown.subscribe();
                    connections.spawn(async move {
                        crate::connection::handle_connection_with_shutdown(
                            connection, connection_state, connection_shutdown,
                        ).await
                    });
                }
                Err(error) => {
                    task_errors.push(format!("accept: {error}"));
                    state.begin_draining();
                    break (false, None);
                }
            },
            joined = connections.join_next(), if !connections.is_empty() => {
                if let Some(result) = joined {
                    record_local_connection_result(result, task_errors);
                }
            }
            _ = ticks.tick() => {
                if state.stop_requested.load(std::sync::atomic::Ordering::SeqCst) {
                    state.begin_draining();
                    shutdown.send_replace(true);
                    break (false, None);
                }
                // The shared world ticker owns simulation; this loop only
                // checks the stop barrier and accepts connections.
            }
        }
    }
}

fn classify_ticker_completion(
    result: Result<(), tokio::task::JoinError>,
    expected_stop: bool,
) -> Option<String> {
    match result {
        Ok(()) if expected_stop => None,
        Ok(()) => Some("ticker exited while the local server was accepting requests".into()),
        Err(error) => Some(format!("ticker task ended unexpectedly: {error}")),
    }
}

/// Wait for a graceful ticker stop. If it exceeds the grace period, request
/// cancellation and require a second, explicit JoinHandle completion before
/// the final-save barrier. The ticker performs no await while it owns the
/// std world mutex, so confirmed cancellation is between complete ticks.
async fn stop_and_join_world_ticker(ticker: &mut JoinHandle<()>) -> Result<(), String> {
    match tokio::time::timeout(Duration::from_secs(5), &mut *ticker).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(format!("ticker task ended unexpectedly: {error}")),
        Err(_) => {
            ticker.abort();
            match tokio::time::timeout(Duration::from_secs(5), &mut *ticker).await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(error)) if error.is_cancelled() => Ok(()),
                Ok(Err(error)) => Err(format!("ticker failed while stopping: {error}")),
                Err(_) => Err("ticker abort was requested but task termination was not confirmed".into()),
            }
        }
    }
}

async fn join_local_connections(
    connections: &mut JoinSet<Result<(), String>>,
    task_errors: &mut Vec<String>,
) {
    while let Some(result) = connections.join_next().await {
        record_local_connection_result(result, task_errors);
    }
}

fn record_local_connection_result(
    result: Result<Result<(), String>, tokio::task::JoinError>,
    task_errors: &mut Vec<String>,
) {
    match result {
        Ok(Ok(())) => {}
        Ok(Err(error)) => task_errors.push(error),
        Err(error) => task_errors.push(format!("connection task: {error}")),
    }
}
