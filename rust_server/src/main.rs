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

mod blocks;
mod blocks_data;
mod worldgen;
mod heightmap_predicates;
mod density_dag;
mod feature_placement;
mod bundler;
mod connection;
mod crypt;
mod data_components;
mod components_data;
mod eula;
mod entity_data;
mod entity_data_serializers_data;
mod entity_types;
mod entity_types_data;
mod fluids;
mod fluid_dynamics;
mod mob_spawn;
mod mob_ai;
mod projectile;
mod debug_sub;
mod waypoint;
mod dialog;
mod minecart;
mod redstone_runtime;
mod block_entities;
mod chunk_streaming;
mod inventory;
mod containers;
mod tools;
mod tool_data;
mod items;
mod items_data;
mod lighting;
mod light_engine;
mod client_info;
mod chat_input;
mod block_light_data;
mod light_dampening_data;
mod loot_tables;
mod builtin_loot_tables_data;
mod mob_effects;
mod mob_effects_data;
mod enchantments;
mod enchantments_data;
mod recipes;
mod recipe_types_data;
mod tags;
mod tags_data;
mod chunk_status;
mod anvil;
mod chunk_nbt;
mod storage;
mod noise;
mod density;
mod structure_types;
mod structure_template;
mod feature_types;
mod feature_types_data;
mod terrain;
mod redstone;
mod redstone_devices;
mod combat;
mod player_physics;
mod attributes_data;
mod commands;
mod commands_data;
mod game_rule_data;
mod scores;
mod game_packets;
mod game_packets_data;
mod chunk_packet;
mod entity_packets;
mod entity_sync;
mod chat_session;
mod configuration_packets;
mod player_sync;
mod movement_packets;
mod simulation;
mod block_interaction;
mod block_ticks;
mod crop_growth;
mod game_packets_extra;
mod state_props;
mod state_props_data;
mod sound_particle;
mod sound_particle_data;
mod block_states;
mod block_states_data;
mod vitals;
mod damage;
mod death;
mod player_stats;
mod worldclock;
mod food;
mod food_data;
mod session;
mod crafting;
mod crafting_data;
mod recipe_advancement_data;
mod stonecutting_data;
mod armor_data;
mod damage_tags_data;
mod furnace;
mod xp_orb;
mod climate;
mod biome_registry;
mod game_login;
mod management;
mod mojang_session;
mod e127;
mod nbt;
mod registry;
mod registry_snapshot;
mod chat;
mod core;
mod packs;
mod properties;
mod protocol;
mod query;
mod rcon;
mod server;
mod server_access;

use properties::{parse_java_properties, to_java_properties_file};
use server::ServerState;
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
            "--universe" => c.universe = next_arg!(),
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

#[tokio::main]
async fn main() {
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
    let state = ServerState::new_with_properties_path(props, props_path.to_path_buf());
    // create universe/world dirs
    let universe = std::path::Path::new(&cli.universe);
    let level = state.level_name();
    let world_dir = universe.join(&level);
    std::fs::create_dir_all(&world_dir).ok();
    println!("Preparing level \"{}\"", level);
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
        world.ensure_region((0, 0), crate::mob_spawn::SPAWN_REGION_RADIUS);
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
    tokio::spawn(run_game_listener(listener, state.clone()));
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
    // --- console loop @ 20 TPS (SharedConstants.TICKS_PER_SECOND) ---
    run_console_loop(state).await;
}

fn generate_secret() -> String {
    use rand::RngCore;
    let mut b = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut b);
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(b)
}

async fn run_game_listener(listener: tokio::net::TcpListener, state: Arc<ServerState>) {
    loop {
        match listener.accept().await {
            Ok((stream, addr)) => {
                let _ = stream.set_nodelay(true); // TCP_NODELAY (ServerConnectionListener L75)
                let rl = state
                    .properties
                    .get("rate-limit")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                let conn = connection::GameConnection::new(stream, rl);
                let st = state.clone();
                tokio::spawn(async move {
                    connection::handle_connection(conn, st).await;
                });
                let _ = addr;
            }
            Err(e) => {
                eprintln!("accept: {}", e);
            }
        }
    }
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

#[cfg(test)]
mod bind_address_tests {
    use super::resolve_server_bind_addr;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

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
}

async fn run_console_loop(state: Arc<ServerState>) {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let tick = std::time::Duration::from_millis(50); // MILLIS_PER_TICK
    let mut console = BufReader::new(tokio::io::stdin()).lines();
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
            line = console.next_line() => match line {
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
                // drain queued commands (from RCON/management injection)
                if let Ok(mut q) = state.console_commands.lock() {
                    while let Some(cmd) = q.pop_front() {
                        println!("[RCON] {}", cmd);
                        let out = connection::run_command(&state, &cmd);
                        if !out.is_empty() {
                            println!("{}", out);
                        }
                    }
                }
            }
        }
    }
    println!("Stopping the server...");
    println!("Server stopped.");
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
