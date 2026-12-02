//! Entry point replicated from `net.minecraft.server.Main` (L75-208):
//!  - jopt-simple CLI: --nogui --initSettings --demo --bonusChest --forceUpgrade
//!    --eraseCache --recreateRegionFiles --safeMode --help --universe <dir>
//!    --world <name> --port <int> --serverId <id> --jfrProfile --pidFile <path>
//!  - pid file, version detect, server.properties force-save (create w/ defaults),
//!    eula.txt agreement gate, "Starting minecraft server version 26.3",
//!    "Loading properties", "Preparing level \"world\"",
//!    "Done (X.XXXs)! For help, type \"help\"".
//!
//! The Rust binary plays the role of BOTH the bundler hand-off target and the
//! dedicated server itself (see bundler.rs for the extraction semantics).

use crate::{bundler, connection, eula, management, mob_spawn, properties, query, rcon, server};
use crate::properties::{parse_java_properties, to_java_properties_file};
use crate::server::ServerState;
use std::collections::BTreeMap;
use std::sync::Arc;

struct Cli {
    nogui: bool,
    init_settings: bool,
    demo: bool,
    bonus_chest: bool,
    force_upgrade: bool,
    erase_cache: bool,
    recreate_region_files: bool,
    safe_mode: bool,
    help: bool,
    universe: String,
    universe_explicit: bool,
    world: Option<String>,
    port: i32,
    server_id: Option<String>,
    jfr_profile: bool,
    pid_file: Option<String>,
    bundler: Option<String>, // `rust_server --bundler <server.jar>` mode
}

fn parse_cli(args: &[String]) -> Cli {
    let mut c = Cli {
        nogui: false,
        init_settings: false,
        demo: false,
        bonus_chest: false,
        force_upgrade: false,
        erase_cache: false,
        recreate_region_files: false,
        safe_mode: false,
        help: false,
        universe: ".".to_string(),
        universe_explicit: false,
        world: None,
        port: -1,
        server_id: None,
        jfr_profile: false,
        pid_file: None,
        bundler: None,
    };
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        macro_rules! next_arg {
            () => {{
                i += 1;
                args.get(i).cloned().unwrap_or_default()
            }};
        }
        match a.as_str() {
            "--nogui" => c.nogui = true,
            "--initSettings" => c.init_settings = true,
            "--demo" => c.demo = true,
            "--bonusChest" => c.bonus_chest = true,
            "--forceUpgrade" => c.force_upgrade = true,
            "--eraseCache" => c.erase_cache = true,
            "--recreateRegionFiles" => c.recreate_region_files = true,
            "--safeMode" => c.safe_mode = true,
            "--help" => c.help = true,
            "--universe" => {
                c.universe = next_arg!();
                c.universe_explicit = true;
            }
            "--world" => c.world = Some(next_arg!()),
            "--port" => c.port = next_arg!().parse().unwrap_or(-1),
            "--serverId" => c.server_id = Some(next_arg!()),
            "--jfrProfile" => c.jfr_profile = true,
            "--pidFile" => c.pid_file = Some(next_arg!()),
            "--bundler" => c.bundler = Some(next_arg!()),
            "nogui" => c.nogui = true, // non-option "nogui" (Main.java L188)
            _ => {}
        }
        i += 1;
    }
    c
}

fn print_help() {
    println!("Usage: java -Xmx4G -Xms4G -jar server.jar [options]");
    println!("Options:");
    println!("  --nogui                 Runs the server without a GUI window");
    println!("  --initSettings          Initializes 'server.properties' and 'eula.txt', then quits");
    println!("  --demo                  Starts the server in demo mode");
    println!("  --bonusChest            Adds the bonus chest on world creation");
    println!("  --forceUpgrade          Forces world upgrade (converts to latest version)");
    println!("  --eraseCache            Clears the world data cache on upgrade");
    println!("  --recreateRegionFiles   Recreates region files on upgrade");
    println!("  --safeMode              Loads level with vanilla datapack only");
    println!("  --help                  Displays help and exits");
    println!("  --universe <path>       Universe root (default: .)");
    println!("  --world <name>          Level name (overrides server.properties)");
    println!("  --port <int>            Server port (overrides server.properties)");
    println!("  --serverId <id>         Unique server id");
    println!("  --jfrProfile            Enables JFR profiling");
    println!("  --pidFile <path>        Writes the process id to the given file");
    println!("  --bundler <server.jar>  Bundler mode: extract & verify the inner server jar");
}

pub async fn run_dedicated() {
    use tokio::io::AsyncBufReadExt;

    let args: Vec<String> = std::env::args().skip(1).collect();
    let cli = parse_cli(&args);
    if cli.help {
        print_help();
        return;
    }
    if let Some(jar) = &cli.bundler {
        bundler_mode(jar, &cli.universe).await;
        return;
    }
    if let Some(pid) = &cli.pid_file {
        if let Err(e) = std::fs::write(pid, std::process::id().to_string()) {
            eprintln!("Failed to write pid file {}: {}", pid, e);
        }
    }
    // --- server.properties (Main.java L112-115: forceSave creates it) ---
    let props_path = std::path::Path::new("server.properties");
    let mut props: BTreeMap<String, String> = if props_path.exists() {
        let content = std::fs::read_to_string(props_path).unwrap_or_default();
        parse_java_properties(&content)
    } else {
        BTreeMap::new()
    };
    if props.is_empty() {
        let secret = generate_secret();
        props = properties::default_properties(&secret);
        let now = time::OffsetDateTime::now_utc();
        std::fs::write(props_path, to_java_properties_file(&props, now)).expect("write properties");
    }
    // CLI overrides
    if let Some(world) = &cli.world {
        props.insert("level-name".into(), world.clone());
    }
    if cli.port > 0 {
        props.insert("server-port".into(), cli.port.to_string());
    }
    // --- eula gate (Main.java L116-125) ---
    if cli.init_settings {
        if !std::path::Path::new("eula.txt").exists() {
            eula::load_eula(std::path::Path::new("eula.txt"));
        }
        println!("Initialized 'server.properties' and 'eula.txt'");
        return;
    }
    if !eula::load_eula(std::path::Path::new("eula.txt")) {
        println!("You need to agree to the EULA in order to run the server. Go to eula.txt for more info.");
        return;
    }
    // --- boot ---
    let start = std::time::Instant::now();
    println!("Starting minecraft server version {}", server::VERSION_NAME);
    println!("Loading properties");
    // create universe/world dirs
    let universe = std::path::Path::new(&cli.universe);
    let level = props.get("level-name").cloned().unwrap_or_else(|| "world".into());
    let explicit_world_path = cli.universe_explicit || cli.world.is_some();
    let world_dir = resolve_dedicated_world_dir(
        universe,
        &level,
        explicit_world_path,
        std::env::var_os("MC_WORLD_DIR").map(std::path::PathBuf::from),
    );
    let (world_dir, world_lock) = match acquire_dedicated_world_lock(&world_dir) {
        Ok(locked) => locked,
        Err(error) => {
            eprintln!("Failed to lock world {}: {error}", world_dir.display());
            return;
        }
    };
    println!("Preparing level \"{}\"", level);
    let state = match ServerState::try_new_with_properties_path_at_world_locked(
        props,
        props_path.to_path_buf(),
        world_dir,
        world_lock,
    ) {
        Ok(state) => state,
        Err(error) => {
            eprintln!("Failed to load world: {error}");
            return;
        }
    };
    if cli.safe_mode {
        eprintln!("Safe mode active, only vanilla datapack will be loaded");
    }
    // --- listeners ---
    let port: u16 = state
        .properties
        .get("server-port")
        .and_then(|v| v.parse().ok())
        .unwrap_or(25565);
    let server_ip = state
        .properties
        .get("server-ip")
        .map(String::as_str)
        .unwrap_or("");
    let server_addr = resolve_server_bind_addr(server_ip, port)
        .expect("server-ip must resolve to a bind address");
    let listener = tokio::net::TcpListener::bind(server_addr)
        .await
        .expect("bind game port");
    println!("Game listener bound to {}", server_addr);
    println!("Preparing spawn area");
    // R07.0: the log used to be printed without actually preparing the spawn
    // region. The first login therefore generated 5x5 chunks while holding
    // `world.lock()`, after the first CHUNK_BATCH_FINISHED had already told
    // clients/probes that join was complete. A concurrent RCON `respawn`
    // blocked on that lock for 9.8 s and exceeded the 10 s response deadline.
    // Do the work here, before any listener accepts a connection, which is
    // what vanilla's "Preparing spawn area" startup phase actually means.
    let spawn_prep_started = std::time::Instant::now();
    {
        let mut world = state.world.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(error) = world.try_ensure_region((0, 0), crate::mob_spawn::SPAWN_REGION_RADIUS) {
            eprintln!("Failed to prepare spawn region: {error}");
            return;
        }
    }
    let spawn_prep_ms = spawn_prep_started.elapsed().as_secs_f64() * 1000.0;
    if spawn_prep_ms >= 1000.0 {
        eprintln!("SPAWN_PREP_SLOW pid={} elapsed_ms={}", std::process::id(), spawn_prep_ms);
    }
    let elapsed = start.elapsed();
    println!(
        "Done ({:.3}s)! For help, type \"help\"",
        elapsed.as_secs_f64()
    );
    let (game_shutdown_tx, game_shutdown_rx) = tokio::sync::watch::channel(false);
    // Exactly one shared-world ticker for this dedicated server. It keeps
    // advancing the world with zero players and is joined before the final
    // save barrier.
    let mut world_ticker = tokio::spawn(connection::run_world_ticker(
        state.clone(),
        game_shutdown_rx.clone(),
    ));
    let game_listener = tokio::spawn(run_game_listener(
        listener,
        state.clone(),
        game_shutdown_rx,
    ));
    if state.properties.get("enable-rcon").map(|v| v == "true").unwrap_or(false) {
        // R07.0: vanilla 26.3 runs RCON on a dedicated OS thread — both
        // `RconThread` (listener) and `RconClient` (per connection) extend
        // `GenericThread`, with a blocking listener independent of the game
        // and network threads (`RconThread.create/run`, `RconClient.run`).
        // Our previous `tokio::spawn` put RCON on the same multi-thread worker
        // pool as the 20 TPS game tick and player worldgen; under sustained
        // load the AUTH response could be starved for seconds, surfacing as
        // the full-run `response_header` timeouts. Give RCON its own thread +
        // runtime so management traffic is isolated from simulation ticks.
        // Protocol semantics are unchanged (same serve_rcon/handle_client).
        let rcon_state = state.clone();
        std::thread::Builder::new()
            .name("RCON Listener".to_string())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("build dedicated RCON runtime");
                rt.block_on(rcon::serve_rcon(rcon_state));
            })
            .expect("spawn RCON listener thread");
    }
    if state.properties.get("enable-query").map(|v| v == "true").unwrap_or(false) {
        tokio::spawn(query::serve_query(state.clone()));
    }
    if state.properties.get("management-server-enabled").map(|v| v == "true").unwrap_or(false) {
        tokio::spawn(management::serve_management(state.clone()));
    }
    // Keep the same stdin reader across the running and save-recovery phases;
    // dropping `Lines<Stdin>` after stop can discard already-buffered retries.
    let stdin = tokio::io::stdin();
    let mut console = tokio::io::BufReader::new(stdin).lines();
    let console_result = tokio::select! {
        biased;
        result = &mut world_ticker => Some(result),
        _ = run_console_loop(state.clone(), &mut console) => None,
    };
    let ticker_completed_in_supervisor = console_result.is_some();
    let mut ticker_failure = console_result.and_then(|result| {
        classify_ticker_completion(
            result,
            state.stop_requested.load(std::sync::atomic::Ordering::SeqCst),
        )
    });

    // A console, RCON, or management stop command closes admission atomically.
    // Repeat it here for compatibility with callers that only set the legacy
    // stop flag, then interrupt and join every accepted game connection.
    state.begin_draining();
    state.stop_requested.store(true, std::sync::atomic::Ordering::SeqCst);
    game_shutdown_tx.send_replace(true);
    if !ticker_completed_in_supervisor {
        if let Err(error) = stop_and_join_world_ticker(
            &mut world_ticker,
            std::time::Duration::from_secs(5),
            std::time::Duration::from_secs(5),
        ).await {
            ticker_failure = Some(error);
        }
    }
    await_game_listener_drain(state.clone(), game_listener.await).await;

    if let Some(error) = ticker_failure {
        return strand_after_ticker_failure(state, world_ticker, error).await;
    }

    if let Err(error) = run_final_save_loop(&state, &mut console).await {
        eprintln!("Dedicated server stopped without a confirmed final save: {error}");
        return;
    }
    println!("Stopping the server...");
    println!("Server stopped.");
}

fn acquire_dedicated_world_lock(
    requested: &std::path::Path,
) -> Result<(std::path::PathBuf, std::fs::File), String> {
    std::fs::create_dir_all(requested)
        .map_err(|error| format!("create {}: {error}", requested.display()))?;
    let canonical = std::fs::canonicalize(requested)
        .map_err(|error| format!("canonicalize {}: {error}", requested.display()))?;
    let lock = crate::local_server::acquire_world_lock(&canonical)
        .map_err(|error| error.to_string())?;
    Ok((canonical, lock))
}

fn generate_secret() -> String {
    use rand::RngCore;
    let mut b = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut b);
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(b)
}

async fn run_game_listener(
    listener: tokio::net::TcpListener,
    state: Arc<ServerState>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) -> Result<(), String> {
    let mut connections = tokio::task::JoinSet::new();
    let mut errors = Vec::new();
    loop {
        if *shutdown.borrow_and_update() {
            break;
        }
        tokio::select! {
            biased;
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow_and_update() { break; }
            }
            accepted = listener.accept() => match accepted {
                Ok((stream, _addr)) => {
                    let _ = stream.set_nodelay(true); // TCP_NODELAY (ServerConnectionListener L75)
                    let rate_limit = state.properties.get("rate-limit")
                        .and_then(|value| value.parse().ok()).unwrap_or(0);
                    let connection_shutdown = shutdown.clone();
                    let handler_shutdown = connection_shutdown.clone();
                    let connection = connection::GameConnection::new_with_shutdown(
                        stream, rate_limit, connection_shutdown,
                    );
                    let connection_state = state.clone();
                    connections.spawn(async move {
                        connection::handle_connection_with_shutdown(
                            connection, connection_state, handler_shutdown,
                        ).await
                    });
                }
                Err(error) => errors.push(format!("accept: {error}")),
            },
            joined = connections.join_next(), if !connections.is_empty() => {
                if let Some(result) = joined {
                    match result {
                        Ok(Ok(())) => {}
                        Ok(Err(error)) => errors.push(error),
                        Err(error) => errors.push(format!("connection task: {error}")),
                    }
                }
            }
        }
    }
    while let Some(result) = connections.join_next().await {
        match result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => errors.push(error),
            Err(error) => errors.push(format!("connection task: {error}")),
        }
    }
    if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) }
}

/// Do not recover player sessions or save after the listener failed to prove a
/// complete drain. A panicked listener may have dropped its JoinSet and aborted
/// connection cleanup, so retain `state` (and its world lock) fail-closed.
async fn await_game_listener_drain(
    state: Arc<ServerState>,
    listener_result: Result<Result<(), String>, tokio::task::JoinError>,
) {
    match listener_result {
        Ok(Ok(())) => return,
        // `run_game_listener` returns only after its JoinSet is empty. Its
        // aggregated connection/accept errors still have a completed join
        // barrier, so session recovery may reconcile any remaining state.
        Ok(Err(error)) => {
            eprintln!("Game connection drain completed with reported errors; attempting checked player recovery before final save: {error}");
            return;
        }
        Err(error) => {
            eprintln!("Dedicated shutdown is fail-closed; player recovery and final save were not attempted, and the server retains its world lock because the listener task ended before proving its JoinSet was drained: {error}");
        }
    }
    let _state = state;
    std::future::pending::<()>().await;
}

fn classify_ticker_completion(
    result: Result<(), tokio::task::JoinError>,
    expected_stop: bool,
) -> Option<String> {
    match result {
        Ok(()) if expected_stop => None,
        Ok(()) => Some("ticker exited while the dedicated server was accepting requests".into()),
        Err(error) => Some(format!("ticker task ended unexpectedly: {error}")),
    }
}

/// A stop timeout is only a request to cancel. The shutdown barrier advances
/// only after JoinHandle completion is observed. The ticker has no await while
/// it owns `world`, so cooperative cancellation lands between complete ticks.
async fn stop_and_join_world_ticker(
    ticker: &mut tokio::task::JoinHandle<()>,
    grace: std::time::Duration,
    cancel_grace: std::time::Duration,
) -> Result<(), String> {
    match tokio::time::timeout(grace, &mut *ticker).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(format!("ticker task ended unexpectedly: {error}")),
        Err(_) => {
            ticker.abort();
            match tokio::time::timeout(cancel_grace, &mut *ticker).await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(error)) if error.is_cancelled() => Ok(()),
                Ok(Err(error)) => Err(format!("ticker failed while stopping: {error}")),
                Err(_) => Err("ticker abort was requested but task termination was not confirmed".into()),
            }
        }
    }
}

/// Keep the dedicated owner and ticker handle alive when a tick may have
/// stopped partway through. The listener has already been joined; no session
/// recovery or final snapshot is safe after this point.
async fn strand_after_ticker_failure(
    state: Arc<ServerState>,
    ticker: tokio::task::JoinHandle<()>,
    error: String,
) {
    eprintln!("Dedicated server is stranded: world ticker termination was not a verified complete tick boundary ({error}); final save was skipped and the world lock remains held");
    let _state = state;
    let _ticker = ticker;
    std::future::pending::<()>().await;
}

/// Resolve the configured `server-ip`; an empty value retains Java's
/// wildcard-listener default. Keep the resolved socket address explicit so a
/// local fixture can bind loopback without changing machine firewall policy.
fn resolve_server_bind_addr(
    server_ip: &str,
    port: u16,
) -> std::io::Result<std::net::SocketAddr> {
    use std::net::ToSocketAddrs;

    let host = if server_ip.trim().is_empty() {
        "0.0.0.0"
    } else {
        server_ip.trim()
    };
    (host, port)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::AddrNotAvailable, "no bind address resolved"))
}

fn resolve_dedicated_world_dir(
    universe: &std::path::Path,
    level: &str,
    explicit_cli_path: bool,
    env_override: Option<std::path::PathBuf>,
) -> std::path::PathBuf {
    if !explicit_cli_path {
        if let Some(path) = env_override {
            return path;
        }
    }
    universe.join(level)
}

#[cfg(test)]
mod bind_address_tests {
    use super::resolve_server_bind_addr;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    const LOCK_CHILD_WORLD: &str = "RE_MINECRAFT_DEDICATED_LOCK_CHILD_WORLD_20261202";
    const LOCK_CHILD_ACTION: &str = "RE_MINECRAFT_DEDICATED_LOCK_CHILD_ACTION_20261202";

    #[test]
    fn empty_server_ip_keeps_the_wildcard_default() {
        assert_eq!(
            resolve_server_bind_addr("", 25993).unwrap(),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 25993),
        );
    }

    #[test]
    fn configured_loopback_ip_is_honored() {
        assert_eq!(
            resolve_server_bind_addr("127.0.0.1", 25993).unwrap(),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25993),
        );
    }

    #[test]
    fn explicit_universe_and_world_override_probe_world_directory() {
        let root = std::path::Path::new("owned-universe");
        let probe = Some(std::path::PathBuf::from("probe-world"));
        assert_eq!(
            super::resolve_dedicated_world_dir(root, "save-a", true, probe.clone()),
            root.join("save-a"),
        );
        assert_eq!(
            super::resolve_dedicated_world_dir(root, "save-a", false, probe),
            std::path::PathBuf::from("probe-world"),
        );
    }

    #[test]
    fn dedicated_world_lock_subprocess_helper() {
        let Some(world) = std::env::var_os(LOCK_CHILD_WORLD) else { return };
        let world = std::path::PathBuf::from(world);
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        match std::env::var(LOCK_CHILD_ACTION).as_deref() {
            Ok("contend") => {
                let canonical = std::fs::canonicalize(&world).unwrap();
                assert!(canonical.starts_with(&temp));
                assert!(canonical.file_name().and_then(|name| name.to_str()).unwrap_or_default()
                    .starts_with("world_lock_"));
                assert!(super::acquire_dedicated_world_lock(&world)
                    .unwrap_err().contains("already open"),
                    "a second dedicated process must be refused before world construction");
            }
            Ok("public_constructor") => {
                let canonical = std::fs::canonicalize(&world).unwrap();
                assert!(canonical.starts_with(&temp));
                let result = crate::server::ServerState::try_new_with_properties_path_at_world(
                    std::collections::BTreeMap::new(),
                    canonical.join("server.properties"),
                    canonical,
                );
                let error = match result { Err(error) => error, Ok(_) => panic!("public constructor bypassed dedicated startup lock") };
                assert!(error.contains("already open"), "unexpected refusal: {error}");
            }
            _ => panic!("unknown dedicated world lock child action"),
        }
    }

    #[test]
    fn dedicated_startup_lock_refuses_second_process_through_path_alias() {
        let root = std::env::temp_dir().join(format!(
            "re_minecraft_dedicated_lock_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        let world = root.join("world_lock_save");
        let alias_parent = root.join("alias_parent");
        std::fs::create_dir_all(&world).unwrap();
        std::fs::create_dir_all(&alias_parent).unwrap();
        let alias = alias_parent.join("..").join("world_lock_save");
        let (canonical, lock) = super::acquire_dedicated_world_lock(&world)
            .expect("first dedicated startup owns the lock");

        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("dedicated_world_lock_subprocess_helper")
            .arg("--nocapture")
            .env(LOCK_CHILD_WORLD, &alias)
            .env(LOCK_CHILD_ACTION, "contend")
            .output().expect("launch a second dedicated startup process");
        assert!(child.status.success(), "second dedicated startup did not refuse the alias\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&child.stdout), String::from_utf8_lossy(&child.stderr));
        let public_child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("dedicated_world_lock_subprocess_helper")
            .arg("--nocapture")
            .env(LOCK_CHILD_WORLD, &alias)
            .env(LOCK_CHILD_ACTION, "public_constructor")
            .output().expect("launch a process through the public ServerState constructor");
        assert!(public_child.status.success(), "public constructor bypassed dedicated lock\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&public_child.stdout), String::from_utf8_lossy(&public_child.stderr));
        drop(lock);

        let (_, lock) = super::acquire_dedicated_world_lock(&canonical)
            .expect("first lock release allows a later dedicated startup");
        drop(lock);
        let name = canonical.file_name().unwrap().to_string_lossy();
        let _ = std::fs::remove_file(canonical.parent().unwrap()
            .join(format!(".{name}.rust-local-server.lock")));
        let resolved = std::fs::canonicalize(&root).unwrap();
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        assert!(resolved.starts_with(&temp));
        assert!(resolved.file_name().and_then(|name| name.to_str()).unwrap_or_default()
            .starts_with("re_minecraft_dedicated_lock_"));
        std::fs::remove_dir_all(resolved).unwrap();
    }

    #[test]
    fn dedicated_world_load_failure_releases_transferred_lock() {
        let root = std::env::temp_dir().join(format!(
            "re_minecraft_dedicated_lock_failure_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("level.dat"), b"invalid level data").unwrap();
        let (canonical, lock) = super::acquire_dedicated_world_lock(&root).unwrap();
        let result = crate::server::ServerState::try_new_with_properties_path_at_world_locked(
            std::collections::BTreeMap::new(), canonical.join("server.properties"),
            canonical.clone(), lock,
        );
        assert!(result.is_err(), "corrupt Native level must abort dedicated state construction");
        let (_, lock) = super::acquire_dedicated_world_lock(&canonical)
            .expect("failed state construction drops the transferred startup lock");
        drop(lock);

        let name = canonical.file_name().unwrap().to_string_lossy();
        let _ = std::fs::remove_file(canonical.parent().unwrap()
            .join(format!(".{name}.rust-local-server.lock")));
        let resolved = std::fs::canonicalize(&root).unwrap();
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        assert!(resolved.starts_with(&temp));
        assert!(resolved.file_name().and_then(|name| name.to_str()).unwrap_or_default()
            .starts_with("re_minecraft_dedicated_lock_failure_"));
        std::fs::remove_dir_all(resolved).unwrap();
    }
}

async fn run_console_loop<R>(
    state: Arc<ServerState>,
    console: &mut tokio::io::Lines<R>,
)
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    let tick = std::time::Duration::from_millis(50); // MILLIS_PER_TICK
    let mut console_eof = false;
    loop {
        if state.stop_requested.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        if console_eof {
            // stdin closed: keep the server running (vanilla behavior)
            tokio::time::sleep(tick).await;
            continue;
        }
        tokio::select! {
            line = console.next_line(), if !console_eof => match line {
                Ok(Some(l)) if !l.trim().is_empty() => {
                    let cmd = l.trim().to_string();
                    let out = connection::run_command(&state, &cmd);
                    if !out.is_empty() {
                        println!("{}", out);
                    }
                    if state.stop_requested.load(std::sync::atomic::Ordering::SeqCst) {
                        break;
                    }
                }
                _ => { console_eof = true; } // EOF / error: stop reading console
            },
            _ = tokio::time::sleep(tick) => {
                if state.stop_requested.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }
                // drain queued commands (from RCON/management injection)
                let queued = {
                    let mut queue = state.console_commands.lock().unwrap_or_else(|error| error.into_inner());
                    queue.drain(..).collect::<Vec<_>>()
                };
                for command in queued {
                    if command == connection::DEDICATED_FINAL_SAVE_RETRY {
                        state.console_commands.lock().unwrap_or_else(|error| error.into_inner())
                            .push_front(command);
                        break;
                    }
                    println!("[RCON] {command}");
                    let response = connection::run_command(&state, &command);
                    if !response.is_empty() { println!("{response}"); }
                    if state.stop_requested.load(std::sync::atomic::Ordering::SeqCst) {
                        break;
                    }
                }
            }
        }
    }
}

async fn run_final_save_loop<R>(
    state: &Arc<ServerState>,
    console: &mut tokio::io::Lines<R>,
) -> Result<(), String>
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    let mut console_eof = false;
    let mut attempt = 1u64;
    loop {
        match final_save_attempt(state) {
            Ok(()) => return Ok(()),
            Err(FinalSaveAttemptError::PlayerRecovery(error)) => {
                eprintln!("Final player recovery attempt {attempt} failed; no world save was attempted, and the server remains draining and owns the world lock: {error}");
                eprintln!("Repair the session state and issue `stop` again to retry recovery and the final save.");
                wait_for_final_save_retry(state, console, &mut console_eof).await;
                attempt = attempt.saturating_add(1);
            }
            Err(FinalSaveAttemptError::WorldSave(error)) => {
                eprintln!("Final world save attempt {attempt} failed; the server remains draining and owns the world lock: {error}");
                eprintln!("Repair the storage problem and issue `stop` again to retry the final save.");
                wait_for_final_save_retry(state, console, &mut console_eof).await;
                attempt = attempt.saturating_add(1);
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum FinalSaveAttemptError {
    PlayerRecovery(String),
    WorldSave(String),
}

/// Recover token-owned sessions only after the listener has joined every
/// connection task; never save a world snapshot that omits an unrecovered
/// online player or menu-owned item.
fn final_save_attempt(state: &Arc<ServerState>) -> Result<(), FinalSaveAttemptError> {
    state.recover_draining_player_sessions_after_join()
        .map_err(FinalSaveAttemptError::PlayerRecovery)?;
    state.world.lock().unwrap_or_else(|error| error.into_inner())
        .save_world()
        .map_err(FinalSaveAttemptError::WorldSave)
}

async fn wait_for_final_save_retry<R>(
    state: &Arc<ServerState>,
    console: &mut tokio::io::Lines<R>,
    console_eof: &mut bool,
)
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    loop {
        let mut retry_requested = false;
        {
            let mut commands = state.console_commands.lock().unwrap_or_else(|error| error.into_inner());
            while let Some(command) = commands.pop_front() {
                if command == connection::DEDICATED_FINAL_SAVE_RETRY {
                    retry_requested = true;
                } else {
                    eprintln!("Rejected queued command during dedicated save recovery: {command}");
                }
            }
        }
        if retry_requested {
            return;
        }
        if *console_eof {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            continue;
        }
        tokio::select! {
            line = console.next_line() => match line {
                Ok(Some(line)) if !line.trim().is_empty() => {
                    let response = connection::run_command(state, line.trim());
                    if !response.is_empty() { println!("{response}"); }
                }
                _ => *console_eof = true,
            },
            _ = tokio::time::sleep(std::time::Duration::from_millis(50)) => {}
        }
    }
}

#[cfg(test)]
mod final_save_tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn player_recovery_error_prevents_world_save_and_retry_recovers_before_saving() {
        let root = std::env::temp_dir().join(format!(
            "re_minecraft_dedicated_recovery_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        let world_dir = root.join("world");
        let state = ServerState::try_new_with_properties_path_at_world(
            BTreeMap::from([
                ("level-seed".to_string(), "42".to_string()),
                ("white-list".to_string(), "false".to_string()),
            ]),
            root.join("server.properties"),
            world_dir.clone(),
        ).expect("construct an isolated dedicated world");
        state.world.lock().unwrap_or_else(|error| error.into_inner())
            .save_world().expect("write a baseline world before injecting inconsistency");
        let level_path = world_dir.join("level.dat");
        let level_before = std::fs::read(&level_path).expect("baseline level.dat");

        state.begin_draining();
        state.players_mutex.lock().unwrap_or_else(|error| error.into_inner()).push(
            crate::server::GameProfile { uuid: [0xA7; 16], name: "OrphanProbe".into() },
        );
        let recovery_error = final_save_attempt(&state)
            .expect_err("unowned online profile must fail closed before world save");
        assert!(matches!(recovery_error, FinalSaveAttemptError::PlayerRecovery(_)),
            "recovery failure must be distinguished from storage failure: {recovery_error:?}");
        assert_eq!(std::fs::read(&level_path).unwrap(), level_before,
            "world save must not run after player recovery fails");
        assert!(acquire_dedicated_world_lock(&world_dir).unwrap_err().contains("already open"),
            "recovery failure keeps the dedicated world lock owned");

        state.players_mutex.lock().unwrap_or_else(|error| error.into_inner()).clear();
        final_save_attempt(&state).expect("retry after correcting the inconsistent test profile");

        drop(state);
        let name = world_dir.file_name().unwrap().to_string_lossy();
        let _ = std::fs::remove_file(root.join(format!(".{name}.rust-local-server.lock")));
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let resolved = std::fs::canonicalize(&root).unwrap();
        assert!(resolved.starts_with(temp));
        std::fs::remove_dir_all(resolved).unwrap();
    }

    #[tokio::test]
    async fn listener_task_join_error_keeps_lock_and_never_reaches_final_save() {
        let root = std::env::temp_dir().join(format!(
            "re_minecraft_dedicated_listener_join_error_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        let world_dir = root.join("world");
        let state = ServerState::try_new_with_properties_path_at_world(
            BTreeMap::from([("level-seed".to_string(), "42".to_string())]),
            root.join("server.properties"),
            world_dir.clone(),
        ).expect("construct isolated dedicated world");
        state.world.lock().unwrap_or_else(|error| error.into_inner())
            .save_world().expect("write baseline world");
        state.begin_draining();
        let level_path = world_dir.join("level.dat");
        let sentinel = b"do not overwrite after an unverified listener join".to_vec();
        std::fs::write(&level_path, &sentinel).unwrap();

        let join_error = tokio::spawn(async { panic!("injected listener task panic") })
            .await.expect_err("injected task must yield JoinError");
        assert!(join_error.is_panic());
        let parked = tokio::time::timeout(
            std::time::Duration::from_millis(20),
            await_game_listener_drain(state.clone(), Err(join_error)),
        ).await;
        assert!(parked.is_err(), "unverified listener task must remain fail-closed");
        assert_eq!(std::fs::read(&level_path).unwrap(), sentinel,
            "neither recovery nor final save may rewrite the world after listener JoinError");
        assert!(acquire_dedicated_world_lock(&world_dir).unwrap_err().contains("already open"),
            "the parked shutdown retains the world lock");

        // An ordinary listener result is returned only after run_game_listener
        // drains its JoinSet. Even when it reports a completed child error, the
        // checked recovery/final-save path remains available.
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            await_game_listener_drain(state.clone(), Ok(Err("joined connection error".into()))),
        ).await.expect("a completed listener Err must not park");
        final_save_attempt(&state).expect("completed JoinSet allows checked recovery and save");
        assert_ne!(std::fs::read(&level_path).unwrap(), sentinel,
            "the explicitly completed listener path reaches final save");

        drop(state);
        let name = world_dir.file_name().unwrap().to_string_lossy();
        let _ = std::fs::remove_file(root.join(format!(".{name}.rust-local-server.lock")));
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let resolved = std::fs::canonicalize(&root).unwrap();
        assert!(resolved.starts_with(temp));
        std::fs::remove_dir_all(resolved).unwrap();
    }

    #[tokio::test]
    async fn ticker_abort_is_joined_before_shutdown_barrier() {
        let mut ticker = tokio::spawn(std::future::pending::<()>());
        stop_and_join_world_ticker(
            &mut ticker,
            std::time::Duration::from_millis(1),
            std::time::Duration::from_secs(1),
        ).await.expect("abort completion must be awaited");
        assert!(ticker.is_finished(), "shutdown must not pass before ticker JoinHandle completes");
    }

    #[tokio::test]
    async fn ticker_panic_is_uncertain_even_after_shutdown_was_requested() {
        let join_error = tokio::spawn(async { panic!("injected mid-tick failure") })
            .await.expect_err("injected task must panic");
        assert!(join_error.is_panic());
        let failure = classify_ticker_completion(Err(join_error), true)
            .expect("panic during a stop request still means tick completion is unproven");
        assert!(failure.contains("ticker task ended unexpectedly"));

        assert!(classify_ticker_completion(Ok(()), false).is_some(),
            "normal early completion also closes admission as unexpected");
        assert!(classify_ticker_completion(Ok(()), true).is_none(),
            "only a clean exit after the stop barrier is normal");
    }

    #[tokio::test]
    async fn uncertain_ticker_failure_keeps_dedicated_lock_and_skips_final_save() {
        let root = std::env::temp_dir().join(format!(
            "re_minecraft_dedicated_ticker_stranded_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        let world_dir = root.join("world");
        let state = ServerState::try_new_with_properties_path_at_world(
            BTreeMap::from([("level-seed".to_string(), "42".to_string())]),
            root.join("server.properties"),
            world_dir.clone(),
        ).expect("construct isolated dedicated world");
        state.world.lock().unwrap_or_else(|error| error.into_inner())
            .save_world().expect("write baseline world");
        let level_path = world_dir.join("level.dat");
        let sentinel = b"uncertain tick must not be finalized".to_vec();
        std::fs::write(&level_path, &sentinel).unwrap();
        state.begin_draining();

        let mut ticker = tokio::spawn(async { panic!("injected tick panic") });
        let join_error = (&mut ticker).await.expect_err("injected ticker must panic");
        let failure = classify_ticker_completion(Err(join_error), true)
            .expect("a panic leaves tick completion uncertain even during stop");
        let mut strand_task = tokio::spawn(strand_after_ticker_failure(state, ticker, failure));
        // The strand task itself must be the only remaining owner of ServerState;
        // otherwise the caller's Arc would mask a missing lock retention.
        let parked = tokio::time::timeout(
            std::time::Duration::from_millis(20),
            &mut strand_task,
        ).await;
        assert!(parked.is_err(), "uncertain ticker failure must park without reporting success");
        assert!(!strand_task.is_finished(), "stranded owner task must remain parked");
        assert_eq!(std::fs::read(&level_path).unwrap(), sentinel,
            "the stranded path must not call final_save_attempt");
        assert!(acquire_dedicated_world_lock(&world_dir).unwrap_err().contains("already open"),
            "the parked world owner keeps the lock");

        strand_task.abort();
        let join_error = strand_task.await.expect_err("test must stop the parked owner task");
        assert!(join_error.is_cancelled());
        let (locked_world, lock_file) = acquire_dedicated_world_lock(&world_dir)
            .expect("world lock becomes available only after the strand task is joined");
        assert_eq!(locked_world, std::fs::canonicalize(&world_dir).unwrap());
        drop(lock_file);
        let name = world_dir.file_name().unwrap().to_string_lossy();
        let _ = std::fs::remove_file(root.join(format!(".{name}.rust-local-server.lock")));
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let resolved = std::fs::canonicalize(&root).unwrap();
        assert!(resolved.starts_with(temp));
        std::fs::remove_dir_all(resolved).unwrap();
    }
}

/// `rust_server --bundler <server.jar>` — replicates net.minecraft.bundler.Main.
async fn bundler_mode(jar: &str, universe: &str) {
    let cache = std::path::Path::new(universe).join(".mcbundler-cache");
    match bundler::run_bundler(std::path::Path::new(jar), &cache) {
        Ok(plan) => {
            println!(
                "Bundler OK: {} (protocol {}, world version {})",
                plan.version, plan.protocol, plan.world_version
            );
            println!("Verified SHA-1: {}", plan.sha1);
            println!("Extracted to: {}", plan.inner_path);
            println!("Vanilla would now launch: java -jar {} (with META-INF/libraries classpath)", plan.inner_path);
        }
        Err(e) => {
            eprintln!("Bundler failed: {}", e);
            std::process::exit(1);
        }
    }
}
