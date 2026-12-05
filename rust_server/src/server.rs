//! Server core replicated from `net.minecraft.server.MinecraftServer` /
//! `net.minecraft.server.dedicated.DedicatedServer`:
//!  - status construction (`buildServerStatus`, MinecraftServer.java L1087-1090);
//!  - player sample selection (max 12, random offset, shuffle - `buildPlayerStatus`);
//!  - 20 TPS tick loop (`TICKS_PER_SECOND`, SharedConstants);
//!  - "Starting minecraft server version 26.3", "Loading properties",
//!    "Preparing level \"world\"", "Done (X.XXXs)! For help, type \"help\""
//!    (DedicatedServer.java L180/184/222/226).

use crate::crypt;
use rand::seq::SliceRandom;
use rand::Rng;
use rsa::{RsaPrivateKey, RsaPublicKey};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, RwLock};

fn parse_ops_player_limit_bypass(raw: &str) -> HashSet<[u8; 16]> {
    crate::server_access::parse_ops_json(raw).bypasses_player_limit
}

pub const VERSION_NAME: &str = "26.3";
pub const PROTOCOL_VERSION: i32 = 777;
pub const WORLD_VERSION: u32 = 5023;
pub const OUTDATED_CLIENT_THRESHOLD: i32 = 754; // below this -> "outdated_client"

fn acquire_persistent_world_lock(
    requested: &std::path::Path,
) -> Result<(std::path::PathBuf, std::fs::File), String> {
    let absolute = if requested.is_absolute() {
        requested.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| format!("resolve world path: {error}"))?
            .join(requested)
    };
    let canonical = crate::local_server::canonical_world_path(&absolute)
        .map_err(|error| error.to_string())?;
    let lock = crate::local_server::acquire_world_lock(&canonical)
        .map_err(|error| error.to_string())?;
    Ok((canonical, lock))
}

#[derive(Clone)]
pub struct GameProfile {
    pub uuid: [u8; 16],
    pub name: String,
}

/// Held for the full duration of a mutating server command. This is an owned
/// guard so command handlers can keep it across helper calls without retaining
/// the admission mutex itself.
pub struct ServerCommandGuard {
    _guard: crate::session::CommandReadGuard,
}

/// Build the function library from the selected packs
/// (`ServerFunctionLibrary.reload`). Discovery/parse failures are reported on
/// stderr and the rest of the library still loads.
fn load_function_library(
    repository: &crate::packs::PackRepository,
) -> crate::function::FunctionLibrary {
    let set = repository.pack_set();
    let (mut library, errors) = crate::function::FunctionLibrary::load(&set);
    for error in &errors {
        eprintln!("Failed to load function {error}");
    }
    for error in library.load_tags(&set) {
        eprintln!("Failed to load function tag {error}");
    }
    library
}

impl ServerState {
    /// Re-read the datapack directory, rebuild the pack selection and reload
    /// the function library + tags from the selected packs. Returns the number
    /// of loaded functions.
    pub fn reload_data_packs(&self) -> Result<usize, String> {
        let set = {
            let mut repository = self
                .pack_repository
                .write()
                .unwrap_or_else(|error| error.into_inner());
            repository.reload()?;
            repository.pack_set()
        };
        let (mut library, errors) = crate::function::FunctionLibrary::load(&set);
        let tag_errors = library.load_tags(&set);
        let count = library.len();
        *self
            .function_library
            .write()
            .unwrap_or_else(|error| error.into_inner()) = library;
        for error in errors.iter().chain(tag_errors.iter()) {
            eprintln!("Failed to load function {error}");
        }
        Ok(count)
    }
}

/// Mutable server state shared by the console loop and the network listeners.
pub struct ServerState {
    pub properties: BTreeMap<String, String>,
    pub players_mutex: Mutex<Vec<GameProfile>>,
    /// Serializes pre-login capacity/kick decisions, final admission, command
    /// gate transitions and token-owned session publication/removal.
    pub(crate) admission_mutex: Mutex<crate::session::AdmissionRegistry>,
    pub max_players: u32,
    /// Live Native access-list state. Nested order is command gate -> admission
    /// -> access -> online profiles -> World. Admission-only login/session
    /// paths may start at admission but must never acquire the command gate.
    pub(crate) access: RwLock<crate::server_access::ServerAccess>,
    pub(crate) properties_path: std::path::PathBuf,
    pub(crate) access_directory: std::path::PathBuf,
    pub(crate) operator_player_limit_bypass: HashSet<[u8; 16]>,
    pub session_id: [u8; 16],
    pub rsa_public: RsaPublicKey,
    pub rsa_private: RsaPrivateKey,
    /// console command queue drained by the 20 TPS loop (RCON/management inject here)
    pub console_commands: Mutex<VecDeque<String>>,
    pub stop_requested: std::sync::atomic::AtomicBool,
    pub chat_message_index: std::sync::atomic::AtomicU32,
    pub status_heartbeat_interval: u64, // status-heartbeat-interval (seconds, 0=off)
    /// The server's root-owned WorldSet. Existing consumers temporarily
    /// dereference to its one legacy Overworld; Native Nether chunk storage is
    /// accessed only through explicit dimension-keyed methods.
    pub world: Mutex<crate::world_set::WorldSet>,
    /// Live data-pack registry: discovery / priority / reload lifecycle
    /// (`net.minecraft.server.packs.repository.PackRepository`). Shared by the
    /// console loop, the network listeners and the `/datapack` command.
    pub(crate) pack_repository: std::sync::RwLock<crate::packs::PackRepository>,
    /// Datapack function library (`ServerFunctionLibrary`): every loaded
    /// `.mcfunction` plus the `#minecraft:load` / `#minecraft:tick` tags.
    /// Rebuilt by `/reload` and by `/datapack reload`.
    pub(crate) function_library: std::sync::RwLock<crate::function::FunctionLibrary>,
    pub registry_snapshot: Result<Arc<crate::registry_snapshot::RegistrySnapshot>,String>,
    /// Keeps the canonical world directory's OS lock alive for every task that
    /// retains this shared server state.
    pub(crate) _world_lock: Option<Arc<std::fs::File>>,
}

impl ServerState {
    pub fn new(properties: BTreeMap<String, String>) -> Arc<Self> {
        Self::new_with_properties_path(properties, std::path::PathBuf::from("server.properties"))
    }

    pub fn new_with_properties_path(
        properties: BTreeMap<String, String>,
        properties_path: std::path::PathBuf,
    ) -> Arc<Self> {
        Self::try_new_with_properties_path_at_world(
            properties,
            properties_path,
            world_directory(),
        ).expect("dedicated server state initialization")
    }

    /// Dedicated frontend constructor that honors CLI `--universe/--world`
    /// instead of silently selecting `world_directory()` again.
    pub fn new_with_properties_path_at_world(
        properties: BTreeMap<String, String>,
        properties_path: std::path::PathBuf,
        world_dir: std::path::PathBuf,
    ) -> Arc<Self> {
        Self::try_new_with_properties_path_at_world(properties, properties_path, world_dir)
            .expect("dedicated server state initialization")
    }

    /// Checked dedicated frontend constructor for startup paths that can
    /// report world storage errors to the user instead of panicking.
    pub fn try_new_with_properties_path_at_world(
        properties: BTreeMap<String, String>,
        properties_path: std::path::PathBuf,
        world_dir: std::path::PathBuf,
    ) -> Result<Arc<Self>, String> {
        let (world_dir, world_lock) = acquire_persistent_world_lock(&world_dir)?;
        Self::build_with_world_directory(
            properties,
            properties_path,
            world_dir,
            crate::registry_snapshot::RegistrySnapshot::from_env().map(Arc::new),
            false,
            true,
            Some(world_lock),
        )
    }

    /// Dedicated entry point for callers that already hold the shared world
    /// lock before reading world metadata. The supplied handle is transferred
    /// into the returned state without opening or locking the path again.
    pub(crate) fn try_new_with_properties_path_at_world_locked(
        properties: BTreeMap<String, String>,
        properties_path: std::path::PathBuf,
        world_dir: std::path::PathBuf,
        world_lock: std::fs::File,
    ) -> Result<Arc<Self>, String> {
        Self::build_with_world_directory(
            properties,
            properties_path,
            world_dir,
            crate::registry_snapshot::RegistrySnapshot::from_env().map(Arc::new),
            false,
            true,
            Some(world_lock),
        )
    }

    /// Local runtime constructor: every external input is explicit and the
    /// embedded registry profile is injected without consulting the process environment.
    pub fn try_new_with_world_and_registry(
        properties: BTreeMap<String, String>,
        properties_path: std::path::PathBuf,
        world_dir: std::path::PathBuf,
        registry_snapshot: Arc<crate::registry_snapshot::RegistrySnapshot>,
    ) -> Result<Arc<Self>, String> {
        let (world_dir, world_lock) = acquire_persistent_world_lock(&world_dir)?;
        Self::try_new_with_world_and_registry_locked(
            properties, properties_path, world_dir, registry_snapshot, world_lock,
        )
    }

    pub(crate) fn try_new_with_world_and_registry_locked(
        properties: BTreeMap<String, String>,
        properties_path: std::path::PathBuf,
        world_dir: std::path::PathBuf,
        registry_snapshot: Arc<crate::registry_snapshot::RegistrySnapshot>,
        world_lock: std::fs::File,
    ) -> Result<Arc<Self>, String> {
        Self::build_with_world_directory(
            properties,
            properties_path,
            world_dir,
            Ok(registry_snapshot),
            true,
            false,
            Some(world_lock),
        )
    }

    fn build_with_world_directory(
        properties: BTreeMap<String, String>,
        properties_path: std::path::PathBuf,
        world_dir: std::path::PathBuf,
        registry_snapshot: Result<Arc<crate::registry_snapshot::RegistrySnapshot>, String>,
        strict_storage: bool,
        apply_property_settings: bool,
        // Production callers pass a lock acquired before this routine reads
        // world files; None is reserved for private isolated test fixtures.
        world_lock: Option<std::fs::File>,
    ) -> Result<Arc<Self>, String> {
        let saved_level = crate::storage::WorldStorage::read_level_checked(&world_dir)?;
        if let Some(level) = saved_level {
            if level.data_version != WORLD_VERSION as i32 {
                return Err(format!(
                    "unsupported world DataVersion {} (expected {})",
                    level.data_version, WORLD_VERSION,
                ));
            }
        }
        if strict_storage {
            if !world_dir.is_absolute() || !properties_path.is_absolute() {
                return Err("local server paths must be absolute".into());
            }
        }
        let properties_path = if properties_path.is_absolute() {
            properties_path
        } else {
            std::env::current_dir().unwrap_or_default().join(properties_path)
        };
        let (pub_key, priv_key) = crypt::generate_key_pair();
        let max_players = properties
            .get("max-players")
            .and_then(|v| v.parse().ok())
            .unwrap_or(20) as u32;
        let heartbeat = properties
            .get("status-heartbeat-interval")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        // E121: 新世界用 `server.properties` 的 `difficulty` 初始化 `level.dat`
        // （已有世界以磁盘值为准，与原版 `PrimaryLevelData` 的加载顺序一致）。
        // 必须在 `properties` 被 move 进结构体之前取出来。
        let difficulty_name = properties
            .get("difficulty")
            .cloned()
            .unwrap_or_else(|| "easy".to_string());
        // R03.1: `gamemode` seeds a brand-new player's `playerGameType`; a
        // returning player keeps the persisted value.  Vanilla's default is
        // survival when the property is absent or unparseable.
        let default_game_mode = properties
            .get("gamemode")
            .and_then(|value| crate::vitals::GameMode::from_property(value))
            .unwrap_or(crate::vitals::GameMode::Survival);
        let fresh_seed = parse_level_seed(properties.get("level-seed").map(String::as_str));
        let whitelist_enabled = properties
            .get("white-list")
            .map(|value| value == "true")
            .unwrap_or(true);
        // Native PlayerList resolves ops/whitelist/ban filenames against the
        // process server directory, independently of settings' source path.
        let access_directory = if strict_storage {
            world_dir.clone()
        } else {
            std::env::current_dir().unwrap_or_default()
        };
        let access = crate::server_access::ServerAccess::load(
            &access_directory,
            whitelist_enabled,
        );
        let operator_player_limit_bypass = access.operator_access().bypasses_player_limit;
        let component_context=registry_snapshot.as_ref().map(|s|s.context.clone()).unwrap_or_else(|_|Arc::new(component_core::registry_context::RegistryContext::default()));
        let mut world = crate::block_interaction::BlockWorld::try_with_storage_context(
            fresh_seed as u64,
            &world_dir,
            component_context,
        )?;
        if strict_storage {
            if let Some(error) = &world.component_storage_error {
                return Err(error.clone());
            }
        }
        if apply_property_settings {
            // These are independent Native defaults. An invalid difficulty
            // must not suppress a valid gamemode on a brand-new world, and
            // failure to persist either setting aborts startup.
            world
                .seed_fresh_level_difficulty_checked(&difficulty_name)?;
            world.persist_default_game_mode_checked(default_game_mode)?;
        }
        // Data-pack discovery (`PackRepository`). Vanilla's
        // `createPackRepository(levelSourceAccess)` resolves
        // `LevelResource.DATAPACK_DIR` under the world root. A discovery
        // failure must not abort startup: vanilla logs it and continues with
        // the vanilla pack only.
        let datapack_dir = world_dir.join(crate::packs::DATAPACK_DIR);
        let pack_repository = match crate::packs::PackRepository::discover(&datapack_dir) {
            Ok(repository) => repository,
            Err(error) => {
                eprintln!(
                    "Failed to discover data packs under {}: {error}; using the vanilla pack only",
                    datapack_dir.display()
                );
                crate::packs::PackRepository::vanilla_only(&datapack_dir)
            }
        };
        let function_library = load_function_library(&pack_repository);
        Ok(Arc::new(Self {
            registry_snapshot,
            properties,
            players_mutex: Mutex::new(Vec::new()),
            admission_mutex: Mutex::new(crate::session::AdmissionRegistry::default()),
            max_players,
            access: RwLock::new(access),
            properties_path,
            access_directory,
            operator_player_limit_bypass,
            session_id: crypt::random_session_uuid(),
            rsa_public: pub_key,
            rsa_private: priv_key,
            console_commands: Mutex::new(VecDeque::new()),
            stop_requested: std::sync::atomic::AtomicBool::new(false),
            chat_message_index: std::sync::atomic::AtomicU32::new(0),
            status_heartbeat_interval: heartbeat,
            world: Mutex::new(crate::world_set::WorldSet::from_legacy_overworld(world)),
            pack_repository: std::sync::RwLock::new(pack_repository),
            function_library: std::sync::RwLock::new(function_library),
            _world_lock: world_lock.map(Arc::new),
        }))
    }

    /// Load or generate one Nether chunk through the production WorldSet.
    /// Disk lookup and publication use the world mutex, while CPU generation
    /// runs after releasing it so concurrent Overworld work is not serialized.
    pub fn prepare_nether_chunk(&self, chunk_x: i32, chunk_z: i32) -> Result<(), String> {
        let request = {
            let mut worlds = self.world.lock().unwrap_or_else(|error| error.into_inner());
            worlds.request_nether_chunk(chunk_x, chunk_z)?
        };
        if let crate::world_set::NetherChunkRequest::Generate(job) = request {
            let generated = job.generate();
            self.world.lock().unwrap_or_else(|error| error.into_inner())
                .publish_nether_chunk_if_missing(generated)?;
        }
        Ok(())
    }

    /// Prepare an End chunk outside the shared world lock when generation is required.
    pub fn prepare_end_chunk(&self, chunk_x: i32, chunk_z: i32) -> Result<(), String> {
        let request = self.world.lock().unwrap_or_else(|error| error.into_inner())
            .request_end_chunk(chunk_x, chunk_z)?;
        if let crate::world_set::EndChunkRequest::Generate(job) = request {
            let generated = job.generate();
            self.world.lock().unwrap_or_else(|error| error.into_inner())
                .publish_end_chunk_if_missing(generated)?;
        }
        Ok(())
    }

    pub fn end_block(&self, pos: crate::block_interaction::Pos) -> Option<u32> {
        self.world.lock().unwrap_or_else(|error| error.into_inner()).end_block(pos)
    }
    pub fn set_end_block(&self, pos: crate::block_interaction::Pos, block: u32) -> Result<bool, String> {
        self.world.lock().unwrap_or_else(|error| error.into_inner()).set_end_block(pos, block)
    }

    pub fn set_nether_block(
        &self,
        pos: crate::block_interaction::Pos,
        state_id: u32,
    ) -> Result<bool, String> {
        self.world.lock().unwrap_or_else(|error| error.into_inner())
            .set_nether_block(pos, state_id)
    }

    pub fn nether_block(&self, pos: crate::block_interaction::Pos) -> Option<u32> {
        self.world.lock().unwrap_or_else(|error| error.into_inner())
            .nether_block(pos)
    }

    pub fn save_nether_runtime(&self) -> Result<(), String> {
        self.world.lock().unwrap_or_else(|error| error.into_inner())
            .save_nether_runtime()
    }

    pub fn save_worlds(&self) -> Result<(), String> {
        self.world.lock().unwrap_or_else(|error| error.into_inner())
            .save_world()
    }

    pub fn player_count(&self) -> usize {
        self.players_mutex.lock().map(|v| v.len()).unwrap_or(0)
    }

    pub fn is_full(&self) -> bool {
        (self.player_count() as u32) >= self.max_players
    }

    pub fn new_player_session(
        &self,
        uuid: [u8; 16],
        runtime_key: u64,
    ) -> crate::session::PlayerSessionLease {
        self.admission_mutex
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .new_lease(uuid, runtime_key)
    }

    pub fn player_bypasses_limit(&self, uuid: &[u8; 16]) -> bool {
        self.access.read().unwrap_or_else(|error| error.into_inner()).operator_bypasses_limit(uuid)
    }

    pub fn change_online_operator(&self, name: &str, grant: bool) -> Result<bool, String> {
        let _admission = self.admission_mutex.lock().unwrap_or_else(|error| error.into_inner());
        let mut access = self.access.write().unwrap_or_else(|error| error.into_inner());
        let online = self.players_mutex.lock().unwrap_or_else(|error| error.into_inner());
        let profile = online.iter().find(|profile| profile.name.eq_ignore_ascii_case(name)).ok_or("Player is not online")?;
        let level = grant.then(|| self.properties.get("op-permission-level")
            .and_then(|value| value.parse::<u8>().ok()).filter(|level| *level <= 4).unwrap_or(4));
        access.set_operator_file(&self.access_directory.join("ops.json"), profile.uuid, &profile.name, level)
    }

    pub fn player_operator_level(&self, uuid: &[u8; 16]) -> Option<u8> {
        self.access.read().unwrap_or_else(|error| error.into_inner())
            .operator_level(uuid)
    }

    pub fn login_access_denial(
        &self,
        uuid: &[u8; 16],
        peer: std::net::SocketAddr,
    ) -> Option<crate::server_access::LoginDenial> {
        self.access
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .check_login(uuid, peer, current_time_millis())
    }

    fn enforce_whitelist(&self) -> bool {
        self.properties.get("enforce-whitelist").is_some_and(|value| value == "true")
    }

    fn kick_unlisted_locked(
        &self,
        admission: &mut crate::session::AdmissionRegistry,
        access: &crate::server_access::ServerAccess,
    ) -> usize {
        if !self.enforce_whitelist() || !access.whitelist_enabled() {
            return 0;
        }
        let profiles = self.players_mutex.lock().unwrap_or_else(|error| error.into_inner());
        profiles.iter().filter(|profile| !access.is_literal_whitelist_member(&profile.uuid))
            .filter(|profile| admission.request_disconnect(
                profile.uuid,
                crate::session::SessionKickReason::Whitelist,
            ))
            .count()
    }

    fn persist_whitelist_setting(&self, enabled: bool) {
        let mut properties = self.properties.clone();
        properties.insert("white-list".to_owned(), enabled.to_string());
        let output = crate::properties::to_java_properties_file(
            &properties,
            time::OffsetDateTime::now_utc(),
        );
        if let Err(error) = std::fs::write(&self.properties_path, output) {
            // Settings.MutableValue.update installs the changed runtime
            // properties before best-effort store; a failed store does not
            // roll the runtime setting back.
            eprintln!("Failed to store server properties: {error}");
        }
    }

    /// None means the requested state already matched. Native settings are
    /// updated before best-effort persistence; enabled state kicks only when
    /// enforce-whitelist is also set, and uses literal membership (no ops bypass).
    pub fn set_whitelist_enabled(&self, enabled: bool) -> Option<usize> {
        let mut admission = self.admission_mutex.lock().unwrap_or_else(|error| error.into_inner());
        let mut access = self.access.write().unwrap_or_else(|error| error.into_inner());
        if access.whitelist_enabled() == enabled {
            return None;
        }
        access.set_whitelist_enabled(enabled);
        self.persist_whitelist_setting(enabled);
        let kicked = self.kick_unlisted_locked(&mut admission, &access);
        Some(kicked)
    }

    /// Reload only whitelist.json. Native keeps the old list when the file is
    /// missing or cannot be opened; a parse error leaves the map cleared. The
    /// command still applies enforce-whitelist kicks after a load error.
    pub fn reload_whitelist(&self) -> (Result<(), String>, usize) {
        let mut admission = self.admission_mutex.lock().unwrap_or_else(|error| error.into_inner());
        let mut access = self.access.write().unwrap_or_else(|error| error.into_inner());
        let path = self.access_directory.join("whitelist.json");
        let reload = access.reload_whitelist_file(&path);
        if let Err(error) = &reload {
            eprintln!("Failed to load white-list: {error}");
        }
        let kicked = self.kick_unlisted_locked(&mut admission, &access);
        (reload, kicked)
    }

    pub fn whitelist_names(&self) -> Vec<String> {
        self.access.read().unwrap_or_else(|error| error.into_inner()).whitelist_names()
    }

    /// Match Native ordering: capacity first, then signal every active session
    /// for this UUID and return a receiver for completed cleanup.
    pub fn pre_login_admission(
        &self,
        uuid: [u8; 16],
    ) -> Result<Option<tokio::sync::watch::Receiver<bool>>, crate::session::AdmissionFailure> {
        let mut admission = self.admission_mutex.lock().unwrap_or_else(|error| error.into_inner());
        if admission.is_draining() {
            return Err(crate::session::AdmissionFailure::ServerStopping);
        }
        let bypass = self.player_bypasses_limit(&uuid);
        let online = self.players_mutex.lock().unwrap_or_else(|error| error.into_inner());
        admission.capacity_then_request_duplicate_disconnect(
            uuid,
            online.len(),
            self.max_players,
            bypass,
        )
    }

    /// Final configuration-finish admission. Lock order is admission -> access
    /// -> online profiles -> World, matching whitelist administration.
    pub fn activate_player_session<T>(
        &self,
        lease: &crate::session::PlayerSessionLease,
        profile: &GameProfile,
        peer: std::net::SocketAddr,
        commit_world: impl FnOnce(&mut crate::block_interaction::BlockWorld) -> Result<T, String>,
    ) -> Result<T, PlayerActivationError> {
        if profile.uuid != lease.uuid {
            return Err(PlayerActivationError::Admission(crate::session::AdmissionFailure::StaleSession));
        }
        let mut admission = self.admission_mutex.lock().unwrap_or_else(|error| error.into_inner());
        if admission.is_draining() {
            return Err(PlayerActivationError::Admission(crate::session::AdmissionFailure::ServerStopping));
        }
        if admission.has_active_uuid(&lease.uuid) {
            return Err(PlayerActivationError::Admission(crate::session::AdmissionFailure::DuplicateUuid));
        }
        let access = self.access.read().unwrap_or_else(|error| error.into_inner());
        if let Some(denial) = access.check_login(&profile.uuid, peer, current_time_millis()) {
            return Err(PlayerActivationError::Access(denial));
        }
        let mut online = self.players_mutex.lock().unwrap_or_else(|error| error.into_inner());
        admission
            .validate_activation(
                lease,
                online.len(),
                self.max_players,
                access.operator_bypasses_limit(&lease.uuid),
            )
            .map_err(PlayerActivationError::Admission)?;
        lease.prepared_dimension()
            .ok_or(PlayerActivationError::Admission(crate::session::AdmissionFailure::DimensionNotPrepared))?;
        let mut world = self.world.lock().unwrap_or_else(|error| error.into_inner());
        let committed = commit_world(&mut world).map_err(PlayerActivationError::World)?;
        admission
            .activate(lease)
            .expect("validated admission cannot change while its mutex is held");
        online.push(profile.clone());
        Ok(committed)
    }

    /// Atomically close player admission relative to pre-login and final
    /// activation. If activation already holds the admission lock, it commits
    /// first; otherwise it observes the draining state and fails closed.
    pub fn begin_draining(&self) {
        let gate = self.admission_mutex.lock().unwrap_or_else(|error| error.into_inner())
            .command_gate();
        let _exclusive = gate.write();
        self.admission_mutex.lock().unwrap_or_else(|error| error.into_inner()).set_draining(true);
    }

    /// Reopen admission after a caller cancels shutdown before the server has
    /// stopped accepting connections. Failed save retries should keep drain
    /// active while the runner remains quiesced.
    pub fn cancel_draining(&self) {
        let gate = self.admission_mutex.lock().unwrap_or_else(|error| error.into_inner())
            .command_gate();
        let _exclusive = gate.write();
        self.admission_mutex.lock().unwrap_or_else(|error| error.into_inner()).set_draining(false);
    }

    pub fn is_draining(&self) -> bool {
        self.admission_mutex.lock().unwrap_or_else(|error| error.into_inner()).is_draining()
    }

    /// Acquire a shared command guard, then validate admission while that guard
    /// is held. The short initial admission lock only clones the stable gate
    /// Arc; nested locking always follows command-gate -> admission order.
    pub fn try_command_guard(&self) -> Result<ServerCommandGuard, crate::session::AdmissionFailure> {
        let gate = self.admission_mutex.lock().unwrap_or_else(|error| error.into_inner())
            .command_gate();
        let guard = gate.read();
        if self.admission_mutex.lock().unwrap_or_else(|error| error.into_inner()).is_draining() {
            return Err(crate::session::AdmissionFailure::ServerStopping);
        }
        Ok(ServerCommandGuard { _guard: guard })
    }

    /// Reconcile sessions left active after their connection tasks have been
    /// joined (for example, a task panic skipped its normal cleanup). Callers
    /// must stop accepting and join every connection first. Inconsistent
    /// ownership or a pre-save failure returns an error without releasing the
    /// affected session; the caller must retain this state and world lock.
    pub fn recover_draining_player_sessions_after_join(&self) -> Result<(), String> {
        let gate = self.admission_mutex.lock().unwrap_or_else(|error| error.into_inner())
            .command_gate();
        let _exclusive = gate.write();
        let mut admission = self.admission_mutex.lock().unwrap_or_else(|error| error.into_inner());
        let sessions = admission.draining_player_sessions()?;
        let mut online = self.players_mutex.lock().unwrap_or_else(|error| error.into_inner());

        if online.len() != sessions.len() {
            return Err(format!(
                "drain recovery found {} online profiles for {} owned sessions",
                online.len(), sessions.len(),
            ));
        }
        for session in &sessions {
            let profiles = online.iter().filter(|profile| profile.uuid == session.uuid).count();
            if profiles != 1 {
                return Err(format!(
                    "drain recovery found {profiles} profiles for owned UUID {}",
                    crate::server::uuid_hex(&session.uuid),
                ));
            }
        }

        let mut worlds = self.world.lock().unwrap_or_else(|error| error.into_inner());
        {
            let overworld = worlds.legacy_overworld();
            let has_unowned_runtime_state = |keys: Vec<u64>| {
                keys.into_iter().any(|runtime_key| !sessions.iter()
                    .any(|session| session.runtime_key == runtime_key))
            };
            if overworld.player_uuids.len() != sessions.len()
                || overworld.player_names.len() != sessions.len()
                || overworld.inventories.len() != sessions.len()
                || has_unowned_runtime_state(overworld.player_uuids.keys().copied().collect())
                || has_unowned_runtime_state(overworld.player_names.keys().copied().collect())
                || has_unowned_runtime_state(overworld.inventories.keys().copied().collect())
            {
                return Err(format!(
                    "World has player runtime state not owned by its {} draining sessions",
                    sessions.len(),
                ));
            }
            for session in &sessions {
                if overworld.player_dimension(session.runtime_key) != session.dimension {
                    return Err(format!("World dimension does not match draining session {}", session.runtime_key));
                }
                if overworld.player_uuids.get(&session.runtime_key) != Some(&session.uuid) {
                    return Err(format!(
                        "World UUID does not match draining owner for runtime key {}",
                        session.runtime_key,
                    ));
                }
                if !overworld.player_names.contains_key(&session.runtime_key) {
                    return Err(format!(
                        "World name is missing for draining runtime key {}",
                        session.runtime_key,
                    ));
                }
                let profile = online.iter().find(|profile| profile.uuid == session.uuid)
                    .expect("profile cardinality was validated above");
                if overworld.player_names.get(&session.runtime_key) != Some(&profile.name) {
                    return Err(format!(
                        "World name does not match draining profile for runtime key {}",
                        session.runtime_key,
                    ));
                }
            }
        }

        // Return menu-owned inputs/cursor before the preflight write. If a
        // component write fails, the player remains in memory and retry sees
        // these already-returned items exactly once.
        for session in &sessions {
            let overworld = worlds.legacy_overworld_mut();
            overworld.close_container(session.runtime_key);
            overworld.close_player_window(session.runtime_key);
        }
        // save_player_state validates the live player fields while preserving
        // them. Do this for all records before detaching any one of them; a
        // failure therefore leaves every unprocessed session recoverable.
        for session in &sessions {
            worlds.legacy_overworld_mut().save_player_state(session.runtime_key)
                .map_err(|error| format!(
                    "pre-save draining player {}: {error}",
                    crate::server::uuid_hex(&session.uuid),
                ))?;
        }

        for session in sessions {
            let cleanup = worlds.legacy_overworld_mut()
                .leave_player_session(session.runtime_key, session.token, true)
                .ok_or_else(|| format!(
                    "World session token mismatch for draining runtime key {}; retained admission owner",
                    session.runtime_key,
                ))?;
            admission.release_draining_player_session(session)?;
            online.retain(|profile| profile.uuid != session.uuid);
            if let Some(error) = cleanup.save_error {
                // leave_player_session keeps its UUID snapshot pending when
                // component persistence fails; the ordinary final save retries it.
                eprintln!(
                    "[player-save] drain recovery queued retry for {}: {error}",
                    crate::server::uuid_hex(&session.uuid),
                );
            }
        }
        Ok(())
    }

    /// Return the dimension only while this exact connection token owns the
    /// active UUID and runtime key.
    pub fn player_session_dimension(
        &self,
        lease: &crate::session::PlayerSessionLease,
    ) -> Option<crate::storage::DimensionKey> {
        self.admission_mutex.lock().unwrap_or_else(|error| error.into_inner())
            .dimension_for(lease)
    }

    /// Prepare the packet and commit session and World dimension under the admission lock.
    pub(crate) fn commit_player_dimension_transfer<T>(
        &self,
        lease: &crate::session::PlayerSessionLease,
        from: crate::storage::DimensionKey,
        to: crate::storage::DimensionKey,
        position: (f64, f64, f64),
        yaw: f32,
        prepare: impl FnOnce(&crate::block_interaction::BlockWorld) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut admission = self.admission_mutex.lock().unwrap_or_else(|error| error.into_inner());
        if admission.is_draining() { return Err("server is stopping".into()); }
        if admission.dimension_for(lease) != Some(from) { return Err("session is stale or changed dimension".into()); }
        let mut worlds = self.world.lock().unwrap_or_else(|error| error.into_inner());
        let world = worlds.legacy_overworld_mut();
        if !world.owns_player_session(lease.runtime_key, lease.token) || world.player_dimension(lease.runtime_key) != from {
            return Err("player runtime ownership or dimension changed".into());
        }
        let prepared = prepare(world)?;
        admission.set_dimension_for(lease, to)?;
        world.commit_dimension_travel(lease.runtime_key, to, position, yaw);
        Ok(prepared)
    }

    /// Resolve and commit a dead player's respawn while admission and world are locked.
    /// The caller prepares the anchor's neighboring chunks outside these locks.
    pub(crate) fn commit_player_respawn<T>(
        &self, lease: &crate::session::PlayerSessionLease,
        expected: Option<(crate::storage::DimensionKey, crate::block_interaction::Pos, f32, f32, bool)>,
        prepare: impl FnOnce(&crate::block_interaction::BlockWorld, crate::storage::DimensionKey) -> Result<T, String>,
    ) -> Result<Option<(T, (f64, f64, f64), (f32, f32), bool)>, String> {
        use crate::storage::DimensionKey;
        let mut admission = self.admission_mutex.lock().unwrap_or_else(|error| error.into_inner());
        if admission.is_draining() { return Err("server is stopping".into()); }
        let from = admission.dimension_for(lease).ok_or("session is stale or not active")?;
        let mut worlds = self.world.lock().unwrap_or_else(|error| error.into_inner());
        let world = worlds.legacy_overworld_mut();
        if !world.owns_player_session(lease.runtime_key, lease.token) || world.player_dimension(lease.runtime_key) != from {
            return Err("player runtime ownership or dimension changed".into());
        }
        if world.player_vitals(lease.runtime_key).is_none_or(|v| !v.is_dead()) { return Ok(None); }
        let config = world.respawn_configuration(lease.runtime_key);
        if config != expected { return Err("respawn point changed while preparing chunks".into()); }
        if DimensionKey::from_resource_location(&world.shared_spawn().dimension)? != DimensionKey::Overworld {
            return Err("respawn into a non-Overworld shared spawn is not implemented".into());
        }
        let mut target = None;
        let mut anchor_update = None;
        if let Some((dimension, pos, yaw, pitch, forced)) = config {
            if dimension == DimensionKey::TheNether {
                for dx in -2i32..=2 { for dz in -2i32..=2 {
                    let x = pos.0.checked_add(dx).ok_or("respawn x overflow")?;
                    let z = pos.2.checked_add(dz).ok_or("respawn z overflow")?;
                    if worlds.loaded_dimension_chunk(dimension, x >> 4, z >> 4).is_none() {
                        return Err("respawn destination chunks were not prepared".into());
                    }
                }}
                let block = worlds.nether_block(pos);
                let anchor = crate::worldgen::block_id("respawn_anchor");
                if block == anchor {
                    let state = worlds.nether_state(pos).ok_or("missing respawn anchor state")?;
                    let charges = crate::state_props::state_value(state, "charges").and_then(|v| v.parse::<u8>().ok()).filter(|n| *n <= 4).ok_or("invalid respawn anchor charges")?;
                    if charges > 0 || forced {
                        if let Some(position) = crate::respawn_anchor::find_stand_up(&worlds,pos)? {
                            let dx = pos.0 as f64 + 0.5 - position.0;
                            let dz = pos.2 as f64 + 0.5 - position.2;
                            let angle = (dz.atan2(dx).to_degrees() - 90.0 + 180.0).rem_euclid(360.0) - 180.0;
                            target = Some((position,(angle as f32,0.0)));
                            if !forced {
                                let next = (charges - 1).to_string();
                                anchor_update = Some((pos,crate::state_props::state_id(anchor.unwrap(), &[("charges", &next)]).ok_or("missing anchor state")?));
                            }
                        }
                    }
                }
            }
            if forced && dimension == DimensionKey::TheEnd && worlds.loaded_dimension_chunk(dimension, pos.0 >> 4, pos.2 >> 4).is_none() {
                return Err("respawn destination chunk was not prepared".into());
            }
            if forced && target.is_none() && !(dimension == DimensionKey::TheNether && worlds.nether_block(pos) == crate::worldgen::block_id("respawn_anchor")) {
                let above = pos.1.checked_add(1).map(|y| (pos.0, y, pos.2));
                let state_at = |p| match dimension {
                    DimensionKey::Overworld => worlds.block(p).map(|_| worlds.state_at(p)),
                    DimensionKey::TheNether => worlds.nether_state(p),
                    DimensionKey::TheEnd => worlds.end_state(p),
                };
                let first = state_at(pos).ok_or("forced respawn block is not loaded")?;
                let second = above.and_then(state_at).ok_or("forced respawn block above is not loaded")?;
                let allowed = |state| crate::respawn_predicates::allows(state)
                    .ok_or_else(|| format!("unknown forced respawn state {state}"));
                if allowed(first)? && allowed(second)? {
                    target = Some(((pos.0 as f64 + 0.5, pos.1 as f64 + 0.1, pos.2 as f64 + 0.5), (yaw, pitch)));
                }
            }
        }
        let destination = if target.is_some() { config.expect("target has a respawn configuration").0 } else { DimensionKey::Overworld };
        let prepared = prepare(worlds.legacy_overworld_mut(), destination)?;
        if let Some((pos, state)) = anchor_update {
            let lights = crate::connection::snapshot_dimension_light(&worlds, destination, [(pos.0 >> 4, pos.2 >> 4)]);
            if let Err(error) = worlds.set_nether_state(pos, state) {
                if worlds.nether_state(pos) != Some(state) { return Err(error); }
                eprintln!("respawn anchor relight failed after state change: {error}");
            }
            worlds.broadcast_block_in_dimension(crate::block_interaction::CB_BLOCK_UPDATE,
                crate::block_interaction::encode_block_update_state(pos, state), pos, destination);
            crate::connection::broadcast_dimension_light_changes(&mut worlds, destination, lights);
        }
        admission.set_dimension_for(lease, destination)?;
        let world = worlds.legacy_overworld_mut();
        if let Some((position, rotation)) = target {
            assert!(world.respawn_player_at(lease.runtime_key, position, rotation));
        } else {
            if config.is_some_and(|(dimension,_,_,_,_)| dimension != DimensionKey::Overworld) {
                world.clear_respawn_configuration(lease.runtime_key);
            }
            assert!(world.respawn_player(lease.runtime_key));
        }
        let missing_respawn_block = config.is_some() && world.respawn_configuration(lease.runtime_key).is_none();
        let position = world.players[&lease.runtime_key];
        let rotation = world.player_rot[&lease.runtime_key];
        if from != destination { world.commit_dimension_travel(lease.runtime_key, destination, position, rotation.0); }
        else { world.set_player_tracked_chunks(lease.runtime_key, &std::collections::BTreeSet::new()); }
        Ok(Some((prepared, position, rotation, missing_respawn_block)))
    }

    /// Token-own the complete World cleanup, online-list removal and done
    /// notification. A stale connection cannot remove a replacement session.
    pub fn finish_player_session<T>(
        &self,
        lease: &crate::session::PlayerSessionLease,
        cleanup_world: impl FnOnce(&mut crate::block_interaction::BlockWorld, bool) -> Option<T>,
    ) -> Option<Option<T>> {
        let mut admission = self.admission_mutex.lock().unwrap_or_else(|error| error.into_inner());
        if !admission.owns_runtime_key(lease) {
            lease.signal_done();
            return None;
        }
        let mut online = self.players_mutex.lock().unwrap_or_else(|error| error.into_inner());
        let was_active = admission.is_active(lease);
        let mut world = self.world.lock().unwrap_or_else(|error| error.into_inner());
        let result = cleanup_world(&mut world, was_active);
        if result.is_none() {
            return None;
        }
        let removed_active = admission.release(lease);
        if removed_active {
            online.retain(|profile| profile.uuid != lease.uuid);
        }
        lease.signal_done();
        Some(result)
    }

    /// buildPlayerStatus (MinecraftServer.java L1080+): sample up to 12 names from a
    /// random offset, then shuffle. `hide-online-players` empties the sample.
    pub fn player_sample(&self) -> Vec<GameProfile> {
        let hide = self
            .properties
            .get("hide-online-players")
            .map(|v| v == "true")
            .unwrap_or(false);
        let online = self.players_mutex.lock().unwrap_or_else(|e| e.into_inner());
        if hide || online.is_empty() {
            return Vec::new();
        }
        let n = online.len();
        let sample_size = std::cmp::min(n, 12);
        let offset: usize = if n > sample_size {
            rand::thread_rng().gen_range(0..n - sample_size + 1)
        } else {
            0
        };
        let mut sample: Vec<GameProfile> = online[offset..offset + sample_size]
            .iter()
            .cloned()
            .collect();
        sample.shuffle(&mut rand::thread_rng());
        sample
    }

    pub fn motd(&self) -> String {
        self.properties
            .get("motd")
            .cloned()
            .unwrap_or_else(|| "A Minecraft Server".to_string())
    }

    pub fn level_name(&self) -> String {
        self.properties
            .get("level-name")
            .cloned()
            .unwrap_or_else(|| "world".to_string())
    }

    pub fn online_mode(&self) -> bool {
        self.properties
            .get("online-mode")
            .map(|v| v == "true")
            .unwrap_or(true)
    }

    pub fn compression_threshold(&self) -> i32 {
        self.properties
            .get("network-compression-threshold")
            .and_then(|v| v.parse().ok())
            .unwrap_or(256)
    }

    pub fn enforce_secure_profile(&self) -> bool {
        self.properties
            .get("enforce-secure-profile")
            .map(|v| v == "true")
            .unwrap_or(true)
    }

    pub fn replies_to_status(&self) -> bool {
        self.properties
            .get("enable-status")
            .map(|v| v == "true")
            .unwrap_or(true)
    }

    pub fn accepts_transfers(&self) -> bool {
        self.properties
            .get("accepts-transfers")
            .map(|v| v == "true")
            .unwrap_or(false)
    }

    /// Status JSON replicated from the ServerStatus codec (ServerStatus.java L29-42):
    /// description (motd as a plain string), players, version, favicon (optional),
    /// enforcesSecureChat.
    pub fn status_json(&self, favicon_b64: Option<&str>) -> String {
        let sample = self.player_sample();
        let sample_json: Vec<String> = sample
            .iter()
            .map(|p| format!("[\"{}\",\"{}\"]", p.name, uuid_hex(&p.uuid)))
            .collect();
        let sample_str = if sample_json.is_empty() {
            "[]".to_string()
        } else {
            format!("[{}]", sample_json.join(","))
        };
        let mut parts = Vec::new();
        parts.push(format!("\"description\":{}", serde_json::to_string(&self.motd()).unwrap()));
        parts.push(format!(
            "\"players\":{{\"max\":{},\"online\":{},\"sample\":{}}}",
            self.max_players,
            self.player_count(),
            sample_str
        ));
        parts.push(format!(
            "\"version\":{{\"name\":\"{}\",\"protocol\":{}}}",
            VERSION_NAME, PROTOCOL_VERSION
        ));
        if let Some(fav) = favicon_b64 {
            parts.push(format!("\"favicon\":\"{}\"", fav));
        }
        parts.push(format!("\"enforcesSecureChat\":{}", self.enforce_secure_profile()));
        format!("{{{}}}", parts.join(","))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum PlayerActivationError {
    Admission(crate::session::AdmissionFailure),
    Access(crate::server_access::LoginDenial),
    World(String),
}

fn current_time_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}

/// Mirrors Native `WorldOptions.parseSeed` for explicit server.properties values.
/// Empty/absent values retain the repository's reproducible seed-42 default.
pub(crate) fn parse_level_seed(value: Option<&str>) -> i64 {
    let Some(value) = value
        .map(|value| value.trim_matches(|ch: char| (ch as u32) <= 0x20))
        .filter(|value| !value.is_empty())
    else {
        return 42;
    };
    if let Ok(seed) = value.parse::<i64>() {
        return seed;
    }
    // Java String.hashCode uses UTF-16 code units and signed 32-bit wrapping.
    value.encode_utf16().fold(0i32, |hash, unit| {
        hash.wrapping_mul(31).wrapping_add(unit as i32)
    }) as i64
}

pub fn uuid_hex(uuid: &[u8; 16]) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        u32::from_be_bytes([uuid[0], uuid[1], uuid[2], uuid[3]]),
        u16::from_be_bytes([uuid[4], uuid[5]]),
        u16::from_be_bytes([uuid[6], uuid[7]]),
        u16::from_be_bytes([uuid[8], uuid[9]]),
        u64::from_be_bytes([0, 0, uuid[10], uuid[11], uuid[12], uuid[13], uuid[14], uuid[15]])
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn persisted_test_state(root: &std::path::Path) -> Arc<ServerState> {
        std::fs::create_dir_all(root).unwrap();
        let mut properties = BTreeMap::new();
        properties.insert("level-seed".to_string(), "42".to_string());
        ServerState::build_with_world_directory(
            properties,
            root.join("server.properties"),
            root.to_path_buf(),
            Err("test registry snapshot unavailable".into()),
            false,
            false,
            None,
        ).expect("construct production ServerState against the test world root")
    }

    fn player_session_test_state(root: &std::path::Path) -> Arc<ServerState> {
        std::fs::create_dir_all(root).unwrap();
        let properties = BTreeMap::from([
            ("level-seed".to_string(), "42".to_string()),
            ("white-list".to_string(), "false".to_string()),
        ]);
        let mut state = ServerState::build_with_world_directory(
            properties,
            root.join("server.properties"),
            root.to_path_buf(),
            Err("test registry snapshot unavailable".into()),
            false,
            false,
            None,
        ).expect("construct isolated player-session test ServerState");
        let server = Arc::get_mut(&mut state).expect("test state has one owner before use");
        let access = crate::server_access::ServerAccess::load(root, false);
        server.operator_player_limit_bypass = access.operator_access().bypasses_player_limit;
        server.access_directory = root.to_path_buf();
        server.access = std::sync::RwLock::new(access);
        state
    }

    #[test]
    fn uuid_hex_formats_six_byte_suffix_without_slice_overrun() {
        assert_eq!(uuid_hex(&[
            0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
        ]), "00010203-0405-0607-0809-0a0b0c0d0e0f");
    }

    #[test]
    fn dimension_transfer_commits_only_for_live_owner_after_packet_preparation() {
        use crate::storage::DimensionKey::{Overworld, TheEnd, TheNether};
        let root = worldset_test_dir("transfer_atomic");
        let state = player_session_test_state(&root);
        let uuid = [0xAC; 16];
        let key = 0xD170;
        let profile = GameProfile { uuid, name: "TransferAtomic".into() };
        let mut lease = state.new_player_session(uuid, key);
        let prepared = state.world.lock().unwrap().prepare_player_session_state(uuid, &profile.name).unwrap();
        lease.bind_prepared_dimension(prepared.dimension).unwrap();
        let token = lease.token;
        state.activate_player_session(&lease, &profile, "127.0.0.1:25565".parse().unwrap(),
            |world| world.commit_player_session_state(key, token, &profile.name, uuid, prepared)).unwrap();
        state.world.lock().unwrap().set_player_pos(key, (4.0, 70.0, 8.0));
        let destination = (10.0, 80.0, 20.0);
        assert!(state.commit_player_dimension_transfer(&lease, Overworld, TheEnd, destination, 90.0,
            |_| Err::<(), _>("packet registry unavailable".into())).is_err());
        assert!(state.commit_player_dimension_transfer(&lease, TheNether, TheEnd, destination, 90.0,
            |_| Ok(())).is_err());
        assert_eq!(state.player_session_dimension(&lease), Some(Overworld));
        {
            let world = state.world.lock().unwrap();
            assert_eq!(world.player_dimension(key), Overworld);
            assert_eq!(world.players[&key], (4.0, 70.0, 8.0));
        }
        assert_eq!(state.commit_player_dimension_transfer(&lease, Overworld, TheEnd, destination, 90.0,
            |_| Ok("ready")).unwrap(), "ready");
        assert_eq!(state.player_session_dimension(&lease), Some(TheEnd));
        {
            let world = state.world.lock().unwrap();
            assert_eq!(world.player_dimension(key), TheEnd);
            assert_eq!(world.players[&key], destination);
        }
        let stale = state.new_player_session(uuid, key);
        assert!(state.commit_player_dimension_transfer(&stale, TheEnd, TheNether, (1.0, 2.0, 3.0), 0.0,
            |_| Ok(())).is_err());
        assert_eq!(state.player_session_dimension(&lease), Some(TheEnd));
        assert_eq!(state.world.lock().unwrap().players[&key], destination);
        drop(state);
        let resolved = std::fs::canonicalize(&root).unwrap();
        assert!(resolved.starts_with(std::fs::canonicalize(std::env::temp_dir()).unwrap()));
        std::fs::remove_dir_all(resolved).unwrap();
    }

    #[test]
    fn prepared_overworld_dimension_is_session_owned_saved_and_cold_reopened() {
        let root = worldset_test_dir("session_dimension_cold_reopen");
        let state = player_session_test_state(&root);
        let uuid = [0xA7; 16];
        let runtime_key = 0xD1_6D;
        let profile = GameProfile { uuid, name: "DimensionSession".into() };

        let mut first = state.new_player_session(uuid, runtime_key);
        let prepared = state.world.lock().unwrap().prepare_player_session_state(uuid, &profile.name).unwrap();
        first.bind_prepared_dimension(prepared.dimension).unwrap();
        let first_token = first.token;
        let player_name = profile.name.clone();
        state.activate_player_session(
            &first,
            &profile,
            "127.0.0.1:25565".parse().unwrap(),
            move |world| world.commit_player_session_state(runtime_key, first_token, &player_name, uuid, prepared),
        ).unwrap();
        assert_eq!(state.player_session_dimension(&first), Some(crate::storage::DimensionKey::Overworld));
        state.world.lock().unwrap().set_player_pos(runtime_key, (4.5, 70.0, -2.5));

        let first_cleanup = state.finish_player_session(&first, |world, active| {
            assert!(active);
            Some(world.leave_player_session(runtime_key, first.token, true)
                .expect("owning lease removes the committed player"))
        }).expect("first lease owns its runtime key").expect("active session was removed");
        assert!(first_cleanup.save_error.is_none());
        assert_eq!(state.player_session_dimension(&first), None);

        let mut replacement = state.new_player_session(uuid, runtime_key);
        let prepared = state.world.lock().unwrap().prepare_player_session_state(uuid, &profile.name).unwrap();
        replacement.bind_prepared_dimension(prepared.dimension).unwrap();
        let replacement_token = replacement.token;
        let player_name = profile.name.clone();
        state.activate_player_session(
            &replacement,
            &profile,
            "127.0.0.1:25565".parse().unwrap(),
            move |world| world.commit_player_session_state(runtime_key, replacement_token, &player_name, uuid, prepared),
        ).unwrap();
        state.world.lock().unwrap().set_player_pos(runtime_key, (9.5, 72.0, 3.5));

        let mut stale_cleanup_called = false;
        assert_eq!(state.finish_player_session(&first, |_, _| {
            stale_cleanup_called = true;
            Some(())
        }), None);
        assert!(!stale_cleanup_called, "stale token cannot enter World cleanup or save");
        assert_eq!(state.player_session_dimension(&first), None);
        assert_eq!(state.player_session_dimension(&replacement), Some(crate::storage::DimensionKey::Overworld));
        assert_eq!(state.player_count(), 1);

        let replacement_cleanup = state.finish_player_session(&replacement, |world, active| {
            assert!(active);
            Some(world.leave_player_session(runtime_key, replacement.token, true)
                .expect("replacement owns the runtime player"))
        }).expect("replacement lease owns the key").expect("replacement session removed");
        assert!(replacement_cleanup.save_error.is_none());
        drop(state);

        let reopened = player_session_test_state(&root);
        let restored = reopened.world.lock().unwrap()
            .prepare_player_session_state(uuid, &profile.name).unwrap();
        assert_eq!(restored.dimension, crate::storage::DimensionKey::Overworld);
        drop(reopened);
        let mut cold_storage = crate::storage::WorldStorage::open(&root);
        let restored = cold_storage.load_player_uuid_checked(&uuid).unwrap().unwrap();
        assert_eq!(restored.dimension, crate::storage::DimensionKey::Overworld);
        assert_eq!(restored.pos, Some((9.5, 72.0, 3.5)));
        let resolved = std::fs::canonicalize(&root).unwrap();
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        assert!(resolved.starts_with(&temp), "test cleanup escaped temp: {}", resolved.display());
        let name = resolved.file_name().unwrap().to_string_lossy();
        let _ = std::fs::remove_file(resolved.parent().unwrap().join(format!(".{name}.rust-local-server.lock")));
        std::fs::remove_dir_all(resolved).unwrap();
    }

    #[test]
    fn owning_disconnect_removes_online_entity_but_keeps_failed_uuid_save_for_world_save_retry() {
        let root = worldset_test_dir("disconnect_save_retry");
        let state = player_session_test_state(&root);
        let uuid = [0xD7; 16];
        let runtime_key = 0xD15C_0A;
        let name = "DisconnectedRetry";
        let profile = GameProfile { uuid, name: name.into() };
        let peer = "127.0.0.1:25565".parse().unwrap();
        let mut lease = state.new_player_session(uuid, runtime_key);
        let prepared = state.world.lock().unwrap()
            .prepare_player_session_state(uuid, name).unwrap();
        lease.bind_prepared_dimension(prepared.dimension).unwrap();
        let token = lease.token;
        state.activate_player_session(&lease, &profile, peer, move |world| {
            world.commit_player_session_state(runtime_key, token, name, uuid, prepared)?;
            world.join_player_entity(runtime_key);
            let stone = crate::items::item_registry().id_of("stone").unwrap() as u32;
            world.inventories.get_mut(&runtime_key).unwrap()
                .set_slot(0, crate::inventory::Stack::of(stone, 11));
            world.player_stats.get_mut(&runtime_key).unwrap().increment_item_used("minecraft:apple");
            assert_eq!(world.test_newly_known_recipe_ids(
                runtime_key,
                vec!["minecraft:iron_ingot_from_smelting_raw_iron"],
            ), vec!["minecraft:iron_ingot_from_smelting_raw_iron"]);
            Ok(())
        }).unwrap();

        let playerdata = root.join("playerdata");
        if playerdata.is_dir() { std::fs::remove_dir_all(&playerdata).unwrap(); }
        else if playerdata.exists() { std::fs::remove_file(&playerdata).unwrap(); }
        std::fs::write(&playerdata, b"injected playerdata directory blocker").unwrap();
        let cleanup = state.finish_player_session(&lease, |world, active| {
            assert!(active);
            Some(world.leave_player_session(runtime_key, lease.token, true)
                .expect("only owning token leaves the player"))
        }).expect("owning connection cleanup").expect("active cleanup result");
        assert!(cleanup.save_error.is_some());
        assert_eq!(state.player_count(), 0, "failed save does not leave a fake online profile");
        assert!(state.player_session_dimension(&lease).is_none());
        assert!(!state.world.lock().unwrap().player_entity_ids.contains_key(&runtime_key),
            "failed persistence still removes the gameplay entity");

        std::fs::remove_file(playerdata).unwrap();
        state.save_worlds().expect("explicit/shutdown path retries detached UUID snapshot");
        drop(state);
        let mut cold = crate::storage::WorldStorage::open(&root);
        let restored = cold.load_player_uuid_checked(&uuid).unwrap().unwrap();
        assert_eq!(restored.inventory.total_items(), 11);
        assert_eq!(cold.load_player_stats_uuid_checked(&uuid).unwrap()
            .value("minecraft:used", "minecraft:apple"), 1);
        assert!(cold.load_recipe_advancement_progress(&uuid)
            .contains_key("minecraft:recipes/misc/iron_ingot_from_smelting_raw_iron"));
        drop(cold);
        let resolved = std::fs::canonicalize(&root).unwrap();
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        assert!(resolved.starts_with(&temp));
        let world_name = resolved.file_name().unwrap().to_string_lossy();
        let _ = std::fs::remove_file(resolved.parent().unwrap()
            .join(format!(".{world_name}.rust-local-server.lock")));
        std::fs::remove_dir_all(resolved).unwrap();
    }

    #[test]
    fn respawn_from_other_dimensions_commits_world_and_session_together() {
        use crate::storage::DimensionKey::{Overworld, TheEnd, TheNether};
        for dimension in [TheEnd, TheNether] {
            let root = worldset_test_dir("dimension_respawn");
            let state = player_session_test_state(&root);
            let uuid = [0xAE; 16]; let key = 0xABCD;
            let profile = GameProfile { uuid, name: "RespawnDimension".into() };
            let mut lease = state.new_player_session(uuid, key);
            let prepared = state.world.lock().unwrap().prepare_player_session_state(uuid, &profile.name).unwrap();
            lease.bind_prepared_dimension(prepared.dimension).unwrap();
            let token = lease.token; let name = profile.name.clone();
            state.activate_player_session(&lease, &profile, "127.0.0.1:25565".parse().unwrap(),
                move |world| world.commit_player_session_state(key,token,&name,uuid,prepared)).unwrap();
            state.world.lock().unwrap().set_player_pos(key,(8.5,100.0,8.5));
            state.commit_player_dimension_transfer(&lease,Overworld,dimension,(8.5,100.0,8.5),0.0, |_| Ok(())).unwrap();
            assert!(state.commit_player_respawn(&lease, None, |_, _| Ok(())).unwrap().is_none(), "living player cannot respawn");
            state.world.lock().unwrap().join_vitals(key).health = 0.0;
            assert!(state.commit_player_respawn::<()>(&lease, None, |_, _| Err("encoding failed".into())).is_err());
            assert_eq!(state.player_session_dimension(&lease),Some(dimension));
            assert!(state.world.lock().unwrap().player_vitals(key).unwrap().is_dead());
            let (prepared,position,rotation,missing) = state.commit_player_respawn(&lease, None, |_, _| Ok(17)).unwrap().unwrap();
            assert!(!missing); assert_eq!(prepared,17); assert_eq!(state.player_session_dimension(&lease),Some(Overworld));
            let worlds = state.world.lock().unwrap();
            assert_eq!(worlds.player_dimension(key),Overworld); assert_eq!(worlds.players[&key],position);
            assert_eq!(worlds.player_rot[&key],rotation); assert!(!worlds.player_vitals(key).unwrap().is_dead());
            drop(worlds);
            let cleanup = state.finish_player_session(&lease, |world,_| world.leave_player_session(key,token,true)).unwrap().unwrap();
            assert!(cleanup.save_error.is_none()); drop(state);
            let resolved = std::fs::canonicalize(&root).unwrap();
            assert!(resolved.starts_with(std::fs::canonicalize(std::env::temp_dir()).unwrap()));
            let name=resolved.file_name().unwrap().to_string_lossy();
            let _=std::fs::remove_file(resolved.parent().unwrap().join(format!(".{name}.rust-local-server.lock")));
            std::fs::remove_dir_all(resolved).unwrap();
        }
    }

    #[test]
    fn nether_anchor_respawn_consumes_only_after_packet_preparation_and_falls_back_when_empty() {
        use crate::storage::DimensionKey::{Overworld, TheNether};
        let root = worldset_test_dir("anchor_respawn");
        let state = player_session_test_state(&root);
        let uuid = [0xAD;16]; let key = 0xAAD;
        let profile = GameProfile { uuid, name: "AnchorRespawn".into() };
        let mut lease = state.new_player_session(uuid,key);
        let prepared = state.world.lock().unwrap().prepare_player_session_state(uuid,&profile.name).unwrap();
        lease.bind_prepared_dimension(prepared.dimension).unwrap();
        let token=lease.token; let name=profile.name.clone();
        state.activate_player_session(&lease,&profile,"127.0.0.1:25565".parse().unwrap(),
            move |world| world.commit_player_session_state(key,token,&name,uuid,prepared)).unwrap();
        let pos=(8,100,8);
        let anchor=crate::worldgen::block_id("respawn_anchor").unwrap();
        let charged=crate::state_props::state_id(anchor,&[("charges","1")]).unwrap();
        let empty=crate::state_props::state_id(anchor,&[("charges","0")]).unwrap();
        {
            let mut worlds=state.world.lock().unwrap();
            let job=worlds.request_dimension_chunk(TheNether,0,0).unwrap().unwrap();
            worlds.publish_dimension_chunk(TheNether,0,0,job.generate()).unwrap();
            let stone=crate::block_states::state_of(crate::worldgen::STONE);
            let air=crate::block_states::state_of(crate::worldgen::AIR);
            worlds.set_dimension_states_batch(TheNether,&[(pos,charged),((8,99,7),stone),((8,100,7),air),((8,101,7),air)]).unwrap();
            worlds.set_player_pos(key,(0.5,80.0,0.5));
            worlds.set_dimension_respawn_point(key,TheNether,pos,45.0,0.0,false);
            worlds.join_vitals(key).health=0.0;
        }
        let config=state.world.lock().unwrap().respawn_configuration(key);
        assert!(state.commit_player_respawn::<()>(&lease,config,|_,_| Err("packet preparation failed".into())).is_err());
        assert_eq!(state.world.lock().unwrap().nether_state(pos),Some(charged));
        assert_eq!(state.player_session_dimension(&lease),Some(Overworld));
        let (dimension,position,rotation,missing)=state.commit_player_respawn(&lease,config,|_,dimension| Ok(dimension)).unwrap().unwrap();
        assert!(!missing); assert_eq!(dimension,TheNether); assert_eq!(position,(8.5,100.0,7.5)); assert!((rotation.0).abs() < 0.001); assert_eq!(rotation.1,0.0);
        assert_eq!(state.player_session_dimension(&lease),Some(TheNether));
        {
            let mut worlds=state.world.lock().unwrap();
            assert_eq!(worlds.nether_state(pos),Some(empty));
            assert_eq!(worlds.respawn_configuration(key),config);
            let slab=crate::worldgen::block_id("stone_slab").unwrap();
            let slab=crate::state_props::state_id(slab,&[("type","bottom"),("waterlogged","false")]).unwrap();
            let air=crate::block_states::state_of(crate::worldgen::AIR);
            worlds.set_dimension_states_batch(TheNether,&[(pos,charged),((8,100,7),slab),((8,101,7),air),((8,102,7),air)]).unwrap();
            worlds.join_vitals(key).health=0.0;
        }
        let (dimension,slab_position,_,missing)=state.commit_player_respawn(&lease,config,|_,dimension| Ok(dimension)).unwrap().unwrap();
        assert_eq!(dimension,TheNether); assert!(!missing); assert_eq!(slab_position,(8.5,100.5,7.5));
        {
            let mut worlds=state.world.lock().unwrap();
            assert_eq!(worlds.nether_state(pos),Some(empty));
            let magma=crate::block_states::state_of_name("magma_block").unwrap();
            let obsidian=crate::block_states::state_of_name("obsidian").unwrap();
            let air=crate::block_states::state_of(crate::worldgen::AIR);
            worlds.set_dimension_states_batch(TheNether,&[(pos,charged),((8,99,7),magma),((8,100,7),air),
                ((7,99,8),obsidian),((7,100,8),air),((7,101,8),air),((7,102,8),air)]).unwrap();
            worlds.join_vitals(key).health=0.0;
        }
        let (dimension,safe_position,_,missing)=state.commit_player_respawn(&lease,config,|_,dimension| Ok(dimension)).unwrap().unwrap();
        assert_eq!(dimension,TheNether); assert!(!missing); assert_eq!(safe_position,(7.5,100.0,8.5));
        {
            let mut worlds=state.world.lock().unwrap();
            assert_eq!(worlds.nether_state(pos),Some(empty));
            worlds.join_vitals(key).health=0.0;
        }
        let (dimension,_,_,missing)=state.commit_player_respawn(&lease,config,|_,dimension| Ok(dimension)).unwrap().unwrap();
        assert!(missing); assert_eq!(dimension,Overworld); assert_eq!(state.player_session_dimension(&lease),Some(Overworld));
        assert_eq!(state.world.lock().unwrap().respawn_configuration(key),None);
        let cleanup=state.finish_player_session(&lease,|world,_| world.leave_player_session(key,token,true)).unwrap().unwrap();
        assert!(cleanup.save_error.is_none()); drop(state);
        let resolved=std::fs::canonicalize(&root).unwrap();
        assert!(resolved.starts_with(std::fs::canonicalize(std::env::temp_dir()).unwrap()));
        let name=resolved.file_name().unwrap().to_string_lossy();
        let _=std::fs::remove_file(resolved.parent().unwrap().join(format!(".{name}.rust-local-server.lock")));
        std::fs::remove_dir_all(resolved).unwrap();
    }

    #[test]
    fn forced_respawn_in_nether_and_end_accepts_native_non_solid_and_rejects_obstruction() {
        use crate::storage::DimensionKey::{Overworld, TheEnd, TheNether};
        let root=worldset_test_dir("forced_respawn");
        let state=player_session_test_state(&root);
        let uuid=[0xAB;16]; let key=0xAAB;
        let profile=GameProfile { uuid, name:"ForcedRespawn".into() };
        let mut lease=state.new_player_session(uuid,key);
        let prepared=state.world.lock().unwrap().prepare_player_session_state(uuid,&profile.name).unwrap();
        lease.bind_prepared_dimension(prepared.dimension).unwrap();
        let token=lease.token; let name=profile.name.clone();
        state.activate_player_session(&lease,&profile,"127.0.0.1:25565".parse().unwrap(),
            move |world| world.commit_player_session_state(key,token,&name,uuid,prepared)).unwrap();
        let pos=(8,100,8); let air=crate::block_states::state_of(crate::worldgen::AIR);
        let stone=crate::block_states::state_of(crate::worldgen::STONE);
        state.world.lock().unwrap().set_player_pos(key,(0.5,80.0,0.5));
        for dimension in [TheNether,TheEnd] {
            {
                let mut worlds=state.world.lock().unwrap();
                let job=worlds.request_dimension_chunk(dimension,0,0).unwrap().unwrap();
                worlds.publish_dimension_chunk(dimension,0,0,job.generate()).unwrap();
                let grass=crate::block_states::state_of_name("short_grass").unwrap();
                worlds.set_dimension_states_batch(dimension,&[(pos,grass),((8,101,8),air)]).unwrap();
                worlds.set_dimension_respawn_point(key,dimension,pos,35.0,12.0,true);
                worlds.join_vitals(key).health=0.0;
            }
            let config=state.world.lock().unwrap().respawn_configuration(key);
            let (resolved,position,rotation,missing)=state.commit_player_respawn(&lease,config,|_,dim| Ok(dim)).unwrap().unwrap();
            assert_eq!(resolved,dimension); assert_eq!(position,(8.5,100.1,8.5));
            assert_eq!(rotation,(35.0,12.0)); assert!(!missing);
            assert_eq!(state.player_session_dimension(&lease),Some(dimension));
            {
                let mut worlds=state.world.lock().unwrap();
                worlds.set_dimension_states_batch(dimension,&[(pos,stone)]).unwrap();
                worlds.join_vitals(key).health=0.0;
            }
            let (resolved,_,_,missing)=state.commit_player_respawn(&lease,config,|_,dim| Ok(dim)).unwrap().unwrap();
            assert_eq!(resolved,Overworld); assert!(missing);
            assert_eq!(state.player_session_dimension(&lease),Some(Overworld));
        }
        let cleanup=state.finish_player_session(&lease,|world,_| world.leave_player_session(key,token,true)).unwrap().unwrap();
        assert!(cleanup.save_error.is_none()); drop(state);
        let resolved=std::fs::canonicalize(&root).unwrap();
        assert!(resolved.starts_with(std::fs::canonicalize(std::env::temp_dir()).unwrap()));
        let name=resolved.file_name().unwrap().to_string_lossy();
        let _=std::fs::remove_file(resolved.parent().unwrap().join(format!(".{name}.rust-local-server.lock")));
        std::fs::remove_dir_all(resolved).unwrap();
    }

    #[test]
    fn non_overworld_player_session_restores_saves_and_cold_reopens() {
        use crate::storage::DimensionKey::{TheEnd, TheNether};
        for (index, dimension) in [TheNether, TheEnd].into_iter().enumerate() {
            let root = worldset_test_dir("session_restore_dimension");
            let state = player_session_test_state(&root);
            let uuid = [0xC0 + index as u8; 16]; let key = 100 + index as u64;
            let profile = GameProfile { uuid, name: format!("DimensionRestore{index}") };
            let pos = (8.5, 90.0, 8.5);
            {
                let mut worlds = state.world.lock().unwrap();
                let mut stored = crate::storage::StoredPlayer::default();
                stored.dimension = dimension; stored.pos = Some(pos); stored.rotation = Some((42.0, 10.0));
                stored.respawn = Some((3, 70, 4, 22.0, 5.0, true)); stored.respawn_dimension = Some(TheNether);
                worlds.storage.as_mut().unwrap().save_player_uuid(&uuid, &stored).unwrap();
            }
            let mut lease = state.new_player_session(uuid, key);
            let prepared = state.world.lock().unwrap().prepare_player_session_state(uuid, &profile.name).unwrap();
            assert_eq!(prepared.dimension, dimension);
            lease.bind_prepared_dimension(dimension).unwrap();
            let name = profile.name.clone(); let token = lease.token;
            state.activate_player_session(&lease, &profile, "127.0.0.1:25565".parse().unwrap(),
                move |world| world.commit_player_session_state(key, token, &name, uuid, prepared)).unwrap();
            assert_eq!(state.player_session_dimension(&lease), Some(dimension));
            {
                let mut worlds = state.world.lock().unwrap();
                assert_eq!(worlds.player_dimension(key), dimension);
                assert_eq!(worlds.take_restored_pose(key), Some((pos,(42.0,10.0))));
            }
            state.save_worlds().expect("online players in either level must not block a world save");
            {
                let mut cold = crate::storage::WorldStorage::open(&root);
                let saved = cold.load_player_uuid_checked(&uuid).unwrap().unwrap();
                assert_eq!(saved.dimension, dimension); assert_eq!(saved.pos, Some(pos));
                assert_eq!(saved.respawn_dimension, Some(TheNether));
                assert_eq!(saved.respawn, Some((3,70,4,22.0,5.0,true)));
            }
            if dimension == TheEnd {
                state.begin_draining();
                state.recover_draining_player_sessions_after_join().unwrap();
                assert_eq!(state.player_count(), 0);
            } else {
                let cleanup = state.finish_player_session(&lease, |world, active| {
                    assert!(active); world.leave_player_session(key, token, true)
                }).unwrap().unwrap();
                assert!(cleanup.save_error.is_none());
            }
            drop(state);
            let mut cold = crate::storage::WorldStorage::open(&root);
            let restored = cold.load_player_uuid_checked(&uuid).unwrap().unwrap();
            assert_eq!(restored.dimension, dimension); assert_eq!(restored.pos, Some(pos));
            assert_eq!(restored.respawn_dimension, Some(TheNether));
            assert_eq!(restored.respawn, Some((3,70,4,22.0,5.0,true)));
            drop(cold);
            let resolved = std::fs::canonicalize(&root).unwrap();
            assert!(resolved.starts_with(std::fs::canonicalize(std::env::temp_dir()).unwrap()));
            let name = resolved.file_name().unwrap().to_string_lossy();
            let _ = std::fs::remove_file(resolved.parent().unwrap().join(format!(".{name}.rust-local-server.lock")));
            std::fs::remove_dir_all(resolved).unwrap();
        }
    }

    #[test]
    fn final_player_activation_rejects_unprepared_dimension_before_commit() {
        let root = worldset_test_dir("session_dimension_final_gate");
        let state = player_session_test_state(&root);
        let uuid = [0xA8; 16];
        let profile = GameProfile { uuid, name: "DimensionGate".into() };
        let peer = "127.0.0.1:25565".parse().unwrap();

        let mut unprepared = state.new_player_session(uuid, 0xD1_6E);
        let mut invoked = false;
        assert_eq!(state.activate_player_session(&unprepared, &profile, peer, |_| {
            invoked = true;
            Ok(())
        }), Err(PlayerActivationError::Admission(crate::session::AdmissionFailure::DimensionNotPrepared)));
        assert!(!invoked);

        assert_eq!(state.player_count(), 0);
        assert_eq!(state.player_session_dimension(&unprepared), None);
        drop(state);
        let resolved = std::fs::canonicalize(&root).unwrap();
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        assert!(resolved.starts_with(&temp));
        let name = resolved.file_name().unwrap().to_string_lossy();
        let _ = std::fs::remove_file(resolved.parent().unwrap().join(format!(".{name}.rust-local-server.lock")));
        std::fs::remove_dir_all(resolved).unwrap();
    }

    #[test]
    fn draining_linearizes_with_activation_and_rejects_later_admission() {
        let root = worldset_test_dir("session_admission_draining");
        let state = player_session_test_state(&root);
        let peer = "127.0.0.1:25565".parse().unwrap();
        let uuid = [0xB4; 16];
        let profile = GameProfile { uuid, name: "DrainRace".into() };
        let mut lease = state.new_player_session(uuid, 0xD4A1);
        let prepared = state.world.lock().unwrap()
            .prepare_player_session_state(uuid, &profile.name).unwrap();
        lease.bind_prepared_dimension(prepared.dimension).unwrap();

        // Hold activation inside World commit while it owns admission_mutex.
        // The concurrent drain request cannot linearize until the activation
        // has committed or failed.
        let entered_commit = Arc::new(std::sync::Barrier::new(2));
        let release_commit = Arc::new(std::sync::Barrier::new(2));
        let activation_state = state.clone();
        let activation_entered = entered_commit.clone();
        let activation_release = release_commit.clone();
        let activation_profile = profile.clone();
        let activation = std::thread::spawn(move || {
            activation_state.activate_player_session(
                &lease,
                &activation_profile,
                peer,
                move |_| {
                    activation_entered.wait();
                    activation_release.wait();
                    Ok(())
                },
            )
        });
        entered_commit.wait();

        let drain_state = state.clone();
        let (drain_started_tx, drain_started_rx) = std::sync::mpsc::channel();
        let drain = std::thread::spawn(move || {
            assert!(matches!(drain_state.admission_mutex.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)),
                "activation commit still owns the shared admission lock");
            drain_started_tx.send(()).unwrap();
            drain_state.begin_draining();
        });
        drain_started_rx.recv().unwrap();
        release_commit.wait();

        assert!(activation.join().unwrap().is_ok(),
            "activation that already owns the admission lock linearizes before draining");
        drain.join().unwrap();
        assert!(state.is_draining());

        assert!(matches!(state.pre_login_admission([0xB5; 16]),
            Err(crate::session::AdmissionFailure::ServerStopping)));
        let later_uuid = [0xB6; 16];
        let later_profile = GameProfile { uuid: later_uuid, name: "AfterDrain".into() };
        let mut later = state.new_player_session(later_uuid, 0xD4A2);
        let later_prepared = state.world.lock().unwrap()
            .prepare_player_session_state(later_uuid, &later_profile.name).unwrap();
        later.bind_prepared_dimension(later_prepared.dimension).unwrap();
        let mut commit_called = false;
        assert_eq!(state.activate_player_session(&later, &later_profile, peer, |_| {
            commit_called = true;
            Ok(())
        }), Err(PlayerActivationError::Admission(crate::session::AdmissionFailure::ServerStopping)));
        assert!(!commit_called, "draining rejects before any World commit");
        assert_eq!(state.player_count(), 1);

        state.cancel_draining();
        assert!(!state.is_draining());
        assert!(state.activate_player_session(&later, &later_profile, peer, |_| {
            commit_called = true;
            Ok(())
        }).is_ok(), "a caller-cancelled drain permits later activation");
        assert!(commit_called);
        drop(state);
        let resolved = std::fs::canonicalize(&root).unwrap();
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        assert!(resolved.starts_with(&temp));
        let name = resolved.file_name().unwrap().to_string_lossy();
        let _ = std::fs::remove_file(resolved.parent().unwrap()
            .join(format!(".{name}.rust-local-server.lock")));
        std::fs::remove_dir_all(resolved).unwrap();
    }

    #[test]
    fn command_drain_waits_for_inflight_guard_and_rejects_followup_commands() {
        let root = worldset_test_dir("command_gate_draining");
        let state = player_session_test_state(&root);
        let gate = state.admission_mutex.lock().unwrap_or_else(|error| error.into_inner())
            .command_gate();
        let active_command = state.try_command_guard().expect("initial command admitted");
        let begin_state = state.clone();
        let ready = Arc::new(std::sync::Barrier::new(2));
        let begin_ready = ready.clone();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let shutdown = std::thread::spawn(move || {
            begin_ready.wait();
            started_tx.send(()).unwrap();
            begin_state.begin_draining();
        });
        ready.wait();
        started_rx.recv().unwrap();
        gate.wait_until_writer_pending();
        assert!(!state.is_draining(), "drain linearizes only after active commands exit");

        drop(active_command);
        shutdown.join().unwrap();
        assert!(state.is_draining());
        assert!(matches!(state.try_command_guard(),
            Err(crate::session::AdmissionFailure::ServerStopping)));

        state.cancel_draining();
        assert!(state.try_command_guard().is_ok(), "cancel reopens command admission");
        drop(state);
        let resolved = std::fs::canonicalize(&root).unwrap();
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        assert!(resolved.starts_with(&temp));
        let name = resolved.file_name().unwrap().to_string_lossy();
        let _ = std::fs::remove_file(resolved.parent().unwrap()
            .join(format!(".{name}.rust-local-server.lock")));
        std::fs::remove_dir_all(resolved).unwrap();
    }

    #[test]
    fn public_persistent_constructor_acquires_and_retains_world_lock() {
        let root = worldset_test_dir("public_lock_constructor");
        std::fs::create_dir_all(&root).unwrap();
        let held = crate::local_server::acquire_world_lock(&root).unwrap();
        let refused = ServerState::try_new_with_properties_path_at_world(
            BTreeMap::new(), root.join("server.properties"), root.clone(),
        );
        let refused_error = match refused { Err(error) => error, Ok(_) => panic!("locked world was accepted") };
        assert!(refused_error.contains("already open"));
        assert!(!root.join("level.dat").exists(), "refused constructor must not read/write the world");
        drop(held);

        let state = ServerState::try_new_with_properties_path_at_world(
            BTreeMap::new(), root.join("server.properties"), root.clone(),
        ).expect("public persistent constructor acquires its own world lock");
        assert!(state._world_lock.is_some());
        let duplicate = ServerState::try_new_with_world_and_registry(
            BTreeMap::new(), root.join("server.properties"), root.clone(),
            Arc::new(crate::registry_snapshot::RegistrySnapshot::legacy_fixture()),
        );
        let duplicate_error = match duplicate { Err(error) => error, Ok(_) => panic!("duplicate lock was accepted") };
        assert!(duplicate_error.contains("already open"),
            "every public persistent constructor must share the same lock identity");
        drop(state);

        let lock = crate::local_server::acquire_world_lock(&root)
            .expect("dropping the public state releases its lock");
        drop(lock);
        let name = root.file_name().unwrap().to_string_lossy();
        let _ = std::fs::remove_file(root.parent().unwrap().join(format!(".{name}.rust-local-server.lock")));
        let resolved = std::fs::canonicalize(&root).unwrap();
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        assert!(resolved.starts_with(&temp));
        assert!(resolved.file_name().and_then(|name| name.to_str()).unwrap_or_default()
            .starts_with("re_minecraft_server_nether_public_lock_constructor_"));
        std::fs::remove_dir_all(resolved).unwrap();
    }

    #[test]
    fn draining_session_recovery_fails_closed_on_profile_mismatch_then_retries() {
        let root = worldset_test_dir("draining_recovery_profile_mismatch");
        let state = player_session_test_state(&root);
        let uuid = [0xD7; 16];
        let runtime_key = 0xD7_6D;
        let profile = GameProfile { uuid, name: "DrainMismatch".into() };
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
        state.begin_draining();

        state.players_mutex.lock().unwrap()[0].name = "DriftedName".into();
        let error = state.recover_draining_player_sessions_after_join()
            .expect_err("a profile with the right UUID but wrong World name must fail closed");
        assert!(error.contains("World name does not match"));
        assert_eq!(state.player_count(), 1, "the active UUID owner remains registered for retry");
        assert_eq!(state.player_session_dimension(&lease), Some(crate::storage::DimensionKey::Overworld));
        assert!(state.world.lock().unwrap().legacy_overworld().player_uuids.contains_key(&runtime_key),
            "a consistency failure must not detach the live world player");

        state.players_mutex.lock().unwrap()[0].name = profile.name.clone();
        state.recover_draining_player_sessions_after_join()
            .expect("restoring the exact profile permits a safe retry");
        assert_eq!(state.player_count(), 0);
        assert_eq!(state.player_session_dimension(&lease), None);
        drop(lease);
        drop(state);

        let resolved = std::fs::canonicalize(&root).unwrap();
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        assert!(resolved.starts_with(&temp), "test cleanup escaped temp: {}", resolved.display());
        assert!(resolved.file_name().and_then(|name| name.to_str()).unwrap_or_default()
            .starts_with("re_minecraft_server_nether_draining_recovery_profile_mismatch_"));
        std::fs::remove_dir_all(resolved).unwrap();
    }

    #[test]
    fn server_state_clone_retains_world_lock_until_last_owner_drops() {
        let root = worldset_test_dir("world_lock_lifetime");
        std::fs::create_dir_all(&root).unwrap();
        let lock = crate::local_server::acquire_world_lock(&root).unwrap();
        let mut state = persisted_test_state(&root);
        Arc::get_mut(&mut state).expect("new state has one owner")._world_lock = Some(Arc::new(lock));
        let task_state = state.clone();
        drop(state);

        assert!(matches!(
            crate::local_server::acquire_world_lock(&root),
            Err(crate::local_server::LocalServerError::WorldAlreadyRunning(_))
        ), "a task's Arc<ServerState> keeps the OS lock held");
        drop(task_state);

        let lock = crate::local_server::acquire_world_lock(&root)
            .expect("last ServerState owner drop releases the OS lock");
        drop(lock);
        let name = root.file_name().unwrap().to_string_lossy();
        let lock_path = root.parent().unwrap().join(format!(".{name}.rust-local-server.lock"));
        let _ = std::fs::remove_file(lock_path);
        let resolved = std::fs::canonicalize(&root).unwrap();
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        assert!(resolved.starts_with(&temp), "test cleanup escaped temp: {}", resolved.display());
        assert!(resolved.file_name().and_then(|name| name.to_str()).unwrap_or_default()
            .starts_with("re_minecraft_server_nether_world_lock_lifetime_"));
        std::fs::remove_dir_all(resolved).unwrap();
    }

    fn worldset_test_dir(label: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "re_minecraft_server_nether_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ))
    }

    #[test]
    fn level_seed_property_matches_vanilla_numeric_and_string_forms() {
        assert_eq!(parse_level_seed(Some("42")), 42);
        assert_eq!(parse_level_seed(Some(" -987654321 ")), -987654321);
        assert_eq!(parse_level_seed(Some("abc")), 96354); // Java String.hashCode
        assert_eq!(parse_level_seed(Some("  ")), 42);
        assert_eq!(parse_level_seed(None), 42);
    }

    #[test]
    fn level_seed_uses_java_control_trim_instead_of_unicode_whitespace_trim() {
        assert_eq!(parse_level_seed(Some("\u{00a0}")), 160);
        assert_eq!(parse_level_seed(Some("\u{2003}")), 8195);
    }

    #[test]
    fn ops_json_parses_only_authenticated_uuid_limit_bypass_flags() {
        let entries = r#"[
            {"uuid":"00112233-4455-6677-8899-aabbccddeeff","name":"OperatorA","level":4,"bypassesPlayerLimit":true},
            {"uuid":"ffeeddcc-bbaa-9988-7766-554433221100","name":"OperatorB","level":4,"bypassesPlayerLimit":true},
            {"uuid":"ffeeddcc-bbaa-9988-7766-554433221100","name":"RenamedEntry","level":4,"bypassesPlayerLimit":false},
            {"uuid":"10213243-5465-7687-98a9-bacbdcedfe0f","level":4,"bypassesPlayerLimit":true},
            {"uuid":"not-a-uuid","name":"Malformed","level":4,"bypassesPlayerLimit":true}
        ]"#;
        let parsed = parse_ops_player_limit_bypass(entries);
        assert_eq!(parsed, HashSet::from([[0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77,
            0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]]));
        assert!(parse_ops_player_limit_bypass("{}").is_empty());
    }

    #[test]
    fn status_json_shape() {
        let root = worldset_test_dir("status_json");
        let s = persisted_test_state(&root);
        let json = s.status_json(None);
        assert!(json.contains(r#""name":"26.3""#));
        assert!(json.contains(r#""protocol":777"#));
        assert!(json.contains(r#""max":20"#));
        assert!(json.contains(r#""enforcesSecureChat":true"#));
        drop(s);
        let resolved = std::fs::canonicalize(&root).unwrap();
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        assert!(resolved.starts_with(&temp));
        std::fs::remove_dir_all(resolved).unwrap();
    }

    #[test]
    fn server_state_nether_runtime_generation_cold_reopens_without_duplicate_playerdata() {
        const CHILD_ENV: &str = "RE_MINECRAFT_SERVER_NETHER_RUNTIME_ROOT_20261202";
        const CX: i32 = 3;
        const CZ: i32 = -2;
        const POS: crate::block_interaction::Pos = (48, 100, -30);
        if let Some(root) = std::env::var_os(CHILD_ENV) {
            let root = std::fs::canonicalize(root).expect("parent world root exists");
            let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
            assert!(root.starts_with(&temp));
            assert!(root.file_name().and_then(|s| s.to_str()).unwrap().starts_with("re_minecraft_server_nether_cold_"));
            let state = persisted_test_state(&root);
            state.prepare_nether_chunk(CX, CZ).expect("load Nether chunk through production ServerState API");
            assert_eq!(state.nether_block(POS), Some(crate::worldgen::SAND));
            {
                let mut worlds = state.world.lock().unwrap();
                worlds.legacy_overworld_mut().try_get_or_generate(CX, CZ).unwrap();
                assert_eq!(worlds.legacy_overworld().block(POS), Some(crate::worldgen::DEEPSLATE));
            }
            assert!(root.join("playerdata/WorldSetPlayer.dat").is_file());
            assert!(!root.join("dimensions/minecraft/the_nether/playerdata").exists());
            assert!(!root.join("dimensions/minecraft/the_nether/level.dat").exists());
            assert!(!root.join("dimensions/minecraft/the_nether/data").exists());
            return;
        }

        let root = worldset_test_dir("cold");
        let state = persisted_test_state(&root);
        {
            let mut worlds = state.world.lock().unwrap();
            let overworld = worlds.legacy_overworld_mut();
            overworld.try_get_or_generate(CX, CZ).unwrap();
            assert!(overworld.set_block(POS, crate::worldgen::DEEPSLATE));
            overworld.storage.as_mut().unwrap()
                .save_player("WorldSetPlayer", &crate::storage::StoredPlayer::default()).unwrap();
        }
        state.save_worlds().expect("save legacy root once before Nether mutation");
        let player_path = root.join("playerdata/WorldSetPlayer.dat");
        let player_bytes = std::fs::read(&player_path).unwrap();

        state.prepare_nether_chunk(CX, CZ).expect("generate Nether chunk through production ServerState API");
        assert!(state.set_nether_block(POS, crate::worldgen::SAND).unwrap());
        state.save_nether_runtime().expect("flush only the Nether Native region backend");
        let region = root.join("dimensions/minecraft/the_nether/region/r.0.-1.mca");
        assert!(region.is_file());
        assert_eq!(std::fs::read(&player_path).unwrap(), player_bytes);
        assert!(!root.join("dimensions/minecraft/the_nether/playerdata").exists());
        assert!(!root.join("dimensions/minecraft/the_nether/level.dat").exists());
        assert!(!root.join("dimensions/minecraft/the_nether/data").exists());
        let mut player_files = std::fs::read_dir(root.join("playerdata")).unwrap()
            .map(|entry| entry.unwrap().path()).collect::<Vec<_>>();
        player_files.sort();
        assert_eq!(player_files, vec![player_path.clone()], "playerdata has one root owner");

        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("server_state_nether_runtime_generation_cold_reopens_without_duplicate_playerdata")
            .arg("--nocapture")
            .env(CHILD_ENV, &root)
            .output().expect("launch cold-reopen child process");
        assert!(output.status.success(), "production ServerState cold reopen failed\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert_eq!(std::fs::read(&player_path).unwrap(), player_bytes);
        let resolved = std::fs::canonicalize(&root).unwrap();
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        assert!(resolved.starts_with(&temp));
        assert!(resolved.file_name().and_then(|s| s.to_str()).unwrap().starts_with("re_minecraft_server_nether_cold_"));
        std::fs::remove_dir_all(resolved).unwrap();
    }

    #[test]
    fn server_state_prepares_edits_and_reopens_end_chunk() {
        let root = worldset_test_dir("end_runtime");
        let state = persisted_test_state(&root);
        state.prepare_end_chunk(0,0).unwrap();
        let pos = (2,200,3);
        assert!(state.set_end_block(pos, crate::worldgen::STONE).unwrap());
        state.save_worlds().unwrap();
        drop(state);
        let cold = persisted_test_state(&root);
        cold.prepare_end_chunk(0,0).unwrap();
        assert_eq!(cold.end_block(pos), Some(crate::worldgen::STONE));
        drop(cold);
        let resolved = std::fs::canonicalize(&root).unwrap();
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        assert_ne!(resolved,temp); assert!(resolved.starts_with(&temp));
        std::fs::remove_dir_all(resolved).unwrap();
    }

    #[test]
    fn server_state_nether_runtime_bad_region_fails_closed_without_generation_or_rewrite() {
        let root = worldset_test_dir("bad_region");
        let region_dir = root.join("dimensions/minecraft/the_nether/region");
        std::fs::create_dir_all(&region_dir).unwrap();
        let path = region_dir.join("r.0.0.mca");
        let original = [0x80, 0x00, 0xFF];
        std::fs::write(&path, original).unwrap();
        let state = persisted_test_state(&root);
        let error = state.prepare_nether_chunk(0, 0).expect_err("corrupt Native region must reject request");
        assert!(error.contains("region"), "unexpected error: {error}");
        assert_eq!(std::fs::read(&path).unwrap(), original, "bad source bytes remain untouched");
        assert_eq!(state.nether_block((1, 64, 1)), None, "failed load must not generate or publish a replacement");
        assert!(!state.world.lock().unwrap().nether_runtime_is_dirty());
        let resolved = std::fs::canonicalize(&root).unwrap();
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        assert!(resolved.starts_with(&temp));
        std::fs::remove_dir_all(resolved).unwrap();
    }

    #[test]
    fn server_state_nether_runtime_save_failure_keeps_dirty_chunk_for_retry() {
        let root = worldset_test_dir("save_retry");
        let state = persisted_test_state(&root);
        state.prepare_nether_chunk(0, 0).expect("generate Nether chunk");
        assert!(state.set_nether_block((2, 100, 2), crate::worldgen::SAND).unwrap());
        let region = root.join("dimensions/minecraft/the_nether/region/r.0.0.mca");
        std::fs::create_dir_all(&region).unwrap();
        let error = state.save_nether_runtime().expect_err("directory collision must fail region installation");
        assert!(error.contains("install region"), "unexpected error: {error}");
        assert!(state.world.lock().unwrap().nether_runtime_is_dirty(), "failed flush must retain runtime/storage dirty state");
        std::fs::remove_dir(&region).unwrap();
        state.save_nether_runtime().expect("retry after removing test blocker");
        assert!(region.is_file());
        assert!(!state.world.lock().unwrap().nether_runtime_is_dirty());
        let loaded = state.world.lock().unwrap()
            .load_chunk_checked(crate::storage::DimensionKey::TheNether, 0, 0).unwrap().unwrap();
        assert_eq!(loaded.sections[6].get(2, 4, 2), crate::worldgen::SAND);
        let resolved = std::fs::canonicalize(&root).unwrap();
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        assert!(resolved.starts_with(&temp));
        std::fs::remove_dir_all(resolved).unwrap();
    }
}

/// E65: world directory (`MC_WORLD_DIR`, default `world`), matching vanilla's
/// `--world`/`level-name` behaviour of resolving against the server directory.
pub fn world_directory() -> std::path::PathBuf {
    std::env::var("MC_WORLD_DIR").map(std::path::PathBuf::from).unwrap_or_else(|_| "world".into())
}
