use crate::{food::Difficulty, server::ServerState, vitals::GameMode};
use rand::Rng;
use std::{
    collections::BTreeMap,
    error::Error,
    fmt,
    fs::{File, OpenOptions},
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    net::TcpListener,
    sync::watch,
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
}

impl fmt::Display for LocalServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(message) => write!(f, "invalid local world config: {message}"),
            Self::WorldAlreadyRunning(path) => write!(f, "world is already open: {}", path.display()),
            Self::Io(error) => write!(f, "local server I/O: {error}"),
            Self::Initialization(message) => write!(f, "local world initialization: {message}"),
            Self::Task(message) => write!(f, "local server task: {message}"),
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
    shutdown: Option<watch::Sender<bool>>,
    task: Option<JoinHandle<Result<(), LocalServerError>>>,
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

        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).await?;
        let address = listener.local_addr()?;
        let (shutdown, receiver) = watch::channel(false);
        let task = tokio::spawn(run_local_server(listener, state, receiver));
        Ok(Self { address, shutdown: Some(shutdown), task: Some(task) })
    }

    pub fn local_addr(&self) -> SocketAddr { self.address }

    pub async fn shutdown(mut self) -> Result<(), LocalServerError> {
        self.request_shutdown();
        let task = self.task.take().expect("runtime task is owned until shutdown");
        task.await.map_err(|error| LocalServerError::Task(error.to_string()))?
    }

    fn request_shutdown(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            shutdown.send_replace(true);
        }
    }
}

impl Drop for LocalServerHandle {
    fn drop(&mut self) { self.request_shutdown(); }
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
        let server = LocalServerHandle::start(LocalWorldConfig::new(
            world_dir.clone(), "Hardcore Test".into(), "1234".into(),
            GameMode::Creative, Difficulty::Easy, true, true, false,
        )).await.unwrap();
        assert!(matches!(
            LocalServerHandle::start(config(world_dir.clone())).await,
            Err(LocalServerError::WorldAlreadyRunning(_)),
        ));
        server.shutdown().await.unwrap();
        let level = WorldStorage::read_level_checked(&world_dir).unwrap().unwrap();
        assert_eq!(level.level_name, "Hardcore Test");
        assert_eq!(level.game_type, GameMode::Survival.id());
        assert_eq!(level.difficulty, Difficulty::Hard.id());
        assert!(level.hardcore);
        assert!(!level.allow_commands);
        assert!(level.difficulty_locked);

        let reopened = LocalServerHandle::start(config(world_dir.clone())).await.unwrap();
        reopened.shutdown().await.unwrap();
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
        let server = LocalServerHandle::start(LocalWorldConfig::new(
            world_dir.clone(), "Flat Hardcore".into(), "55".into(),
            GameMode::Creative, Difficulty::Easy, true, true, false,
        ).with_world_preset(crate::world_gen_saved_data::WorldPreset::Flat)).await.unwrap();
        server.shutdown().await.unwrap();
        let level = WorldStorage::read_level_checked(&world_dir).unwrap().unwrap();
        assert_eq!(level.level_name, "Flat Hardcore");
        assert_eq!(level.game_type, GameMode::Survival.id());
        assert_eq!(level.difficulty, Difficulty::Hard.id());
        assert!(level.hardcore);
        assert!(!level.allow_commands);
        assert!(level.difficulty_locked);
        assert_eq!((level.shared_spawn.x, level.shared_spawn.y, level.shared_spawn.z), (8, -60, 8));

        let reopened = LocalServerHandle::start(config(world_dir.clone())).await.unwrap();
        reopened.shutdown().await.unwrap();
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
        let server = LocalServerHandle::start(flat).await.unwrap();
        server.shutdown().await.unwrap();
        let sidecar = crate::world_gen_saved_data::sidecar_path(&world_dir);
        let saved = crate::world_gen_saved_data::WorldGenSavedData::read(&sidecar).unwrap();
        assert_eq!(saved.seed(), 8675309);
        assert_eq!(
            crate::worldgen_plan::WorldgenPlan::from_saved_data(&saved).unwrap().profile(),
            crate::terrain::DimensionProfile::FLAT,
        );

        let reopened = LocalServerHandle::start(config(world_dir.clone())).await.unwrap();
        reopened.shutdown().await.unwrap();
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

        let server = LocalServerHandle::start(config(world_dir.clone())).await.unwrap();
        server.shutdown().await.unwrap();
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
        let region_path = world_dir.join("region/r.-1.-1.mca");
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
        let server = tokio::time::timeout(
            Duration::from_secs(30),
            LocalServerHandle::start(config(world_dir.clone())),
        ).await.expect("local server startup timed out").unwrap();
        let mut socket = tokio::time::timeout(
            Duration::from_secs(5),
            TcpStream::connect(server.local_addr()),
        ).await.expect("idle socket connect timed out").unwrap();

        // Let the accept loop register the connection before exercising shutdown.
        tokio::time::sleep(Duration::from_millis(50)).await;
        tokio::time::timeout(Duration::from_secs(10), server.shutdown())
            .await.expect("shutdown did not join the idle connection").unwrap();
        let mut buffer = [0; 1];
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), socket.read(&mut buffer))
            .await.expect("idle socket was not closed after shutdown").unwrap(), 0);
        std::fs::remove_dir_all(&world_dir).unwrap();
    }

    #[tokio::test]
    async fn shutdown_joins_with_a_half_handshake_socket() {
        let world_dir = temp_world("half_handshake_shutdown");
        let server = tokio::time::timeout(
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
        tokio::time::timeout(Duration::from_secs(10), server.shutdown())
            .await.expect("shutdown did not join the half-handshake connection").unwrap();
        let mut buffer = [0; 1];
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), socket.read(&mut buffer))
            .await.expect("half-handshake socket was not closed after shutdown").unwrap(), 0);
        std::fs::remove_dir_all(&world_dir).unwrap();
    }
}

async fn run_local_server(
    listener: TcpListener,
    state: Arc<ServerState>,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(), LocalServerError> {
    let mut connections = JoinSet::new();
    let mut task_errors = Vec::new();
    let mut ticks = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_millis(50),
        Duration::from_millis(50),
    );
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow_and_update() { break; }
            }
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    let _ = stream.set_nodelay(true);
                    let rate_limit = state.properties.get("rate-limit")
                        .and_then(|value| value.parse().ok()).unwrap_or(0);
                    let connection = crate::connection::GameConnection::new_with_shutdown(
                        stream, rate_limit, shutdown.clone(),
                    );
                    let connection_state = state.clone();
                    let connection_shutdown = shutdown.clone();
                    connections.spawn(async move {
                        crate::connection::handle_connection_with_shutdown(
                            connection, connection_state, connection_shutdown,
                        ).await
                    });
                }
                Err(error) => {
                    task_errors.push(format!("accept: {error}"));
                    // Repeated accept failures otherwise spin at full CPU.
                    // Stop admission, drain owned connections and report it
                    // after the final save attempt.
                    break;
                }
            },
            joined = connections.join_next(), if !connections.is_empty() => {
                if let Some(result) = joined {
                    match result {
                        Ok(Ok(())) => {},
                        Ok(Err(error)) => task_errors.push(error),
                        Err(error) => task_errors.push(format!("connection task: {error}")),
                    }
                }
            }
            _ = ticks.tick() => {
                let mut world = state.world.lock().unwrap_or_else(|error| error.into_inner());
                world.tick_world_at(Instant::now());
            }
        }
    }

    state.stop_requested.store(true, std::sync::atomic::Ordering::SeqCst);
    drop(listener);
    while let Some(result) = connections.join_next().await {
        match result {
            Ok(Ok(())) => {},
            Ok(Err(error)) => task_errors.push(error),
            Err(error) => task_errors.push(format!("connection task: {error}")),
        }
    }
    state.world.lock().unwrap_or_else(|error| error.into_inner())
        .save_world().map_err(LocalServerError::Initialization)?;
    if !task_errors.is_empty() {
        return Err(LocalServerError::Task(task_errors.join("; ")));
    }
    Ok(())
}
