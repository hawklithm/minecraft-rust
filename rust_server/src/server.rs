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

#[derive(Clone)]
pub struct GameProfile {
    pub uuid: [u8; 16],
    pub name: String,
}

/// Mutable server state shared by the console loop and the network listeners.
pub struct ServerState {
    pub properties: BTreeMap<String, String>,
    pub players_mutex: Mutex<Vec<GameProfile>>,
    /// Serializes pre-login capacity/kick decisions, final admission and the
    /// token-owned World commit/removal that publishes an online player.
    pub(crate) admission_mutex: Mutex<crate::session::AdmissionRegistry>,
    pub max_players: u32,
    /// Live Native access-list state. Lock order when combined with other
    /// session locks is admission -> access -> online profiles -> World.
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
    /// S1 (E55): the live server world — lazily generated chunks + block
    /// edits, shared by every game-phase connection. Fresh-world seed comes
    /// from `level-seed`; existing worlds keep the seed in level.dat.
    pub world: Mutex<crate::block_interaction::BlockWorld>,
    pub registry_snapshot: Result<Arc<crate::registry_snapshot::RegistrySnapshot>,String>,
}

impl ServerState {
    pub fn new(properties: BTreeMap<String, String>) -> Arc<Self> {
        Self::new_with_properties_path(properties, std::path::PathBuf::from("server.properties"))
    }

    pub fn new_with_properties_path(
        properties: BTreeMap<String, String>,
        properties_path: std::path::PathBuf,
    ) -> Arc<Self> {
        Self::build_with_world_directory(
            properties,
            properties_path,
            world_directory(),
            crate::registry_snapshot::RegistrySnapshot::from_env().map(Arc::new),
            false,
            true,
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
        Self::build_with_world_directory(
            properties,
            properties_path,
            world_dir,
            crate::registry_snapshot::RegistrySnapshot::from_env().map(Arc::new),
            false,
            true,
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
        Self::build_with_world_directory(
            properties,
            properties_path,
            world_dir,
            Ok(registry_snapshot),
            true,
            false,
        )
    }

    fn build_with_world_directory(
        properties: BTreeMap<String, String>,
        properties_path: std::path::PathBuf,
        world_dir: std::path::PathBuf,
        registry_snapshot: Result<Arc<crate::registry_snapshot::RegistrySnapshot>, String>,
        strict_storage: bool,
        apply_property_settings: bool,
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
            std::fs::create_dir_all(world_dir.join("region"))
                .map_err(|error| format!("create local world directory: {error}"))?;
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
        let mut world = crate::block_interaction::BlockWorld::with_storage_context(
            fresh_seed as u64,
            &world_dir,
            component_context,
        );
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
            world: Mutex::new(world),
        }))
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
        self.operator_player_limit_bypass.contains(uuid)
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
        let online = self.players_mutex.lock().unwrap_or_else(|error| error.into_inner());
        admission.capacity_then_request_duplicate_disconnect(
            uuid,
            online.len(),
            self.max_players,
            self.player_bypasses_limit(&uuid),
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
                self.player_bypasses_limit(&lease.uuid),
            )
            .map_err(PlayerActivationError::Admission)?;
        let mut world = self.world.lock().unwrap_or_else(|error| error.into_inner());
        let committed = commit_world(&mut world).map_err(PlayerActivationError::World)?;
        admission
            .activate(lease)
            .expect("validated admission cannot change while its mutex is held");
        online.push(profile.clone());
        Ok(committed)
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
fn parse_level_seed(value: Option<&str>) -> i64 {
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
        u64::from_be_bytes({
            let mut b = [0u8; 8];
            b.copy_from_slice(&uuid[10..16]);
            b
        })
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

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
        let props: std::collections::BTreeMap<String, String> =
            crate::properties::default_properties("s");
        let s = ServerState::new(props);
        let json = s.status_json(None);
        assert!(json.contains(r#""name":"26.3""#));
        assert!(json.contains(r#""protocol":777"#));
        assert!(json.contains(r#""max":20"#));
        assert!(json.contains(r#""enforcesSecureChat":true"#));
    }
}

/// E65: world directory (`MC_WORLD_DIR`, default `world`), matching vanilla's
/// `--world`/`level-name` behaviour of resolving against the server directory.
pub fn world_directory() -> std::path::PathBuf {
    std::env::var("MC_WORLD_DIR").map(std::path::PathBuf::from).unwrap_or_else(|_| "world".into())
}
