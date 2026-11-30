//! Minecraft 26.3 (protocol 777) client — connects to a 26.3 server and drives
//! the protocol surface 1:1 (A1 decision, CLIENT_SERVER_TASKLIST.md §1).
//! The client mirrors rust_server's codec so it can connect to the real 26.3
//! server and receive login first-batch + chunk batch + entity sync packets.
//!
//! Usage:
//!   mc_client [--online] <host> <port> <name>           # protocol surface
//!   mc_client --render [--online] <host> <port> <name>  # + decode chunks,
//!                                                       #   render offscreen
//!                                                       #   and save a PNG
//!   mc_client --play [--frames N] <host> <port> <name>  # C4 windowed session
//!   mc_client --menu [--frames N] <host> <port> <name>  # server list, connect on click
//!
//! `--render` is C3-4's end-to-end acceptance: it decodes every CB 42 payload
//! into `World`, meshes it (greedy meshing + sky light + procedural atlas) and
//! draws it with Vulkan, then writes `work/c3_render.png`.
//! `--play` is C4's: a winit window + swapchain present loop, mouse-look +
//! WASD physics at 20 TPS, HUD overlay, and `move_player_pos_rot` reports
//! back to the server. `--frames N` auto-exits after N presented frames and
//! saves the last presented swapchain image to work/c4_render.png.

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut online = false;
    let mut render = false;
    let mut play = false;
    let mut menu_first = false;
    let mut title_first = false;
    let mut frames: Option<u64> = None;
    let mut pos: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--online" => online = true,
            "--render" => render = true,
            "--play" => play = true,
            "--menu" => menu_first = true,
            "--title" => title_first = true,
            "--frames" => {
                i += 1;
                frames = args.get(i).and_then(|v| v.parse().ok());
                if frames.is_none() {
                    eprintln!("--frames requires a number");
                    std::process::exit(2);
                }
            }
            _ => pos.push(args[i].clone()),
        }
        i += 1;
    }
    if title_first || (pos.is_empty() && !render && !play) {
        run_title(frames);
        return;
    }
    if pos.len() < 3 {
        eprintln!("Usage: mc_client [--render|--play|--menu] [--online] [--frames N] <host> <port> <name>");
        std::process::exit(2);
    }
    let host = pos[0].clone();
    let port: u16 = pos[1].parse().unwrap_or(25765); // default to rust_server's port
    let name = pos[2].clone();
    if menu_first {
        run_menu_first(&host, port, &name, online, frames);
        return;
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    if play {
        run_play(&host, port, &name, online, &rt, frames);
        return;
    }
    let result = rt.block_on(mc_client::MinecraftClient::connect(&host, port, &name, online));
    println!("connected              : {}", result.connected);
    println!("handshaked             : {}", result.handshaked);
    println!("logged_in              : {}", result.logged_in);
    println!("encrypted              : {}", result.encrypted);
    println!("compression_threshold  : {:?}", result.compression_threshold);
    println!("login_name             : {:?}", result.login_name);
    println!(
        "configuration_packets    : {:?}",
        result.configuration_packets
    );
    println!("finish_configuration   : {}", result.finish_configuration);
    println!(
        "login_first_batch      : {:?}",
        result.login_first_batch
    );
    println!("chunk_batch_start      : {}", result.chunk_batch_start);
    println!("chunks_received        : {:?}", result.chunks_received);
    println!("chunk_batch_finished   : {}", result.chunk_batch_finished);
    println!("entity_added           : {}", result.entity_added);
    println!("entity_moved           : {}", result.entity_moved);
    println!("entity_teleported      : {}", result.entity_teleported);

    if render {
        let mut world = mc_client::world::World::new();
        let min_y = result.initial_spawn_info.as_ref()
            .and_then(|spawn| spawn.dimension.valid_bounds())
            .map_or(-64, |(min_y, _)| min_y);
        for payload in &result.chunk_payloads {
            let chunk = mc_client::world::decode_level_chunk_with_light_at(payload, min_y);
            println!("decoded chunk          : ({}, {})", chunk.x, chunk.z);
            world.insert_chunk(chunk);
        }
        if world.is_empty() {
            eprintln!("render: no chunk payloads received; is the server running?");
            std::process::exit(1);
        }
        let out = Path::new("work/c3_render.png");
        match mc_client::renderer::frame::render_world_and_save(&world, out) {
            Ok(frame) => {
                println!("render gpu             : {}", frame.gpu_name);
                println!("render                 : {}x{}", frame.width, frame.height);
                println!(
                    "chunks / quads         : {} / {}",
                    frame.chunks, frame.quads
                );
                println!(
                    "vertices / indices     : {} / {}",
                    frame.vertices, frame.indices
                );
                println!("painted pixels         : {}", frame.painted_pixels);
                println!("screenshot             : {}", out.display());
            }
        Err(e) => {
            eprintln!("render failed: {e}");
            std::process::exit(1);
        }
    }
}

// ── C4 windowed session (--play) ────────────────────────────────────────────

fn run_play(
    host: &str,
    port: u16,
    name: &str,
    online: bool,
    rt: &tokio::runtime::Runtime,
    frames: Option<u64>,
) {
    // 1. live connect (same handshake as `run`, socket stays open)
    let (result, live) = rt.block_on(mc_client::client::LiveClient::connect(host, port, name, online));
    eprintln!("[play] initial_game_mode={:?} initial_player_abilities={:?}", result.game_mode, result.player_abilities);
    println!("connected              : {}", result.connected);
    println!("logged_in              : {}", result.logged_in);
    println!("encrypted              : {}", result.encrypted);
    println!("finish_configuration   : {}", result.finish_configuration);
    println!("chunk_batch_finished   : {}", result.chunk_batch_finished);
    let Some(live) = live else {
        eprintln!("play: connection did not reach the game phase");
        std::process::exit(1);
    };

    // 2. decode the initial chunk batch into the shared world
    let mut world = mc_client::world::World::new();
    let min_y = result.initial_spawn_info.as_ref()
        .and_then(|spawn| spawn.dimension.valid_bounds())
        .map_or(-64, |(min_y, _)| min_y);
    for payload in &result.chunk_payloads {
        let chunk = mc_client::world::decode_level_chunk_with_light_at(payload, min_y);
        println!("decoded chunk          : ({}, {})", chunk.x, chunk.z);
        world.insert_chunk(chunk);
    }
    if world.is_empty() {
        eprintln!("play: no chunk payloads received; is the server running?");
        std::process::exit(1);
    }

    // 3. session + net thread
    let initial_position = result.player_position;
    let spawn = initial_position
        .map(|position| mc_client::physics::Vec3::new(position.pos.0, position.pos.1, position.pos.2))
        .unwrap_or_else(|| mc_client::physics::Vec3::new(8.5, 88.0, 8.5));
    let mut session = mc_client::game::GameSession::new(world, spawn);
    session.set_initial_player_state(result.game_mode, result.player_abilities);
    if let Some(position) = initial_position {
        session.player.velocity = mc_client::physics::Vec3::new(
            position.velocity.0,
            position.velocity.1,
            position.velocity.2,
        );
        session.yaw = position.yaw;
        session.pitch = position.pitch.clamp(-90.0, 90.0);
    }
    session.reset_net_baseline();
    let stop = Arc::new(AtomicBool::new(false));
    let net_packets = Arc::new(AtomicU64::new(0));
    let chunks_streamed = Arc::new(AtomicU64::new(0));
    let net_thread = mc_client::game::spawn_net_thread(
        live,
        session.net_state(),
        session.world.clone(),
        session.world_dirty.clone(),
        session.entities.clone(),
        session.entities_dirty.clone(),
        session.inventory.clone(),
        session.mining.clone(),
        session.chat.clone(),
        session.player_mode.clone(),
        stop.clone(),
        net_packets.clone(),
        chunks_streamed.clone(),
    );

    // E91 (M5): explicit gate before the first presented frame.
    // `LiveClient::connect` returns the initial chunk batch, but the net
    // thread streams the surrounding view right after it. Opening the window
    // (and taking the `--frames` screenshot) before that stream lands paints
    // a HUD-only image (~22218 px). Wait for the first streamed chunk with a
    // bounded timeout, so a server that streams nothing still opens normally.
    let gate_deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while chunks_streamed.load(std::sync::atomic::Ordering::Relaxed) == 0
        && std::time::Instant::now() < gate_deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    println!(
        "first-frame gate         : streamed={} loaded={}",
        chunks_streamed.load(std::sync::atomic::Ordering::Relaxed),
        session.world.lock().unwrap().chunk_count()
    );

    // 4. windowed present loop (blocks until window close or --frames N)
    let cfg = mc_client::renderer::window::PlayConfig {
        width: 1024,
        height: 768,
        frames,
        // E68: `MC_SHOT` overrides the screenshot path so each acceptance run
        // keeps its own image instead of overwriting the C4 evidence.
        screenshot_path: Some(
            std::env::var("MC_SHOT")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|_| Path::new("work/c4_render.png").to_path_buf()),
        ),
        menu_first: false,
        initial_server_address: None,
    };
    match mc_client::renderer::window::run_windowed(
        session,
        cfg,
        stop.clone(),
        net_packets.clone(),
        chunks_streamed.clone(),
        Some(net_thread),
        name.to_owned(),
        online,
    ) {
        Ok(stats) => {
            println!("gpu                    : {}", stats.gpu_name);
            println!("frames presented       : {}", stats.frames_presented);
            println!("session ticks          : {}", stats.session_ticks);
            println!("swapchain recreations  : {}", stats.swapchain_recreations);
            println!("net packets received   : {}", net_packets.load(std::sync::atomic::Ordering::Relaxed));
            println!("chunks streamed        : {}", chunks_streamed.load(std::sync::atomic::Ordering::Relaxed));
        }
        Err(e) => {
            eprintln!("play failed: {e}");
            std::process::exit(1);
        }
    }
}

fn run_menu_first(host: &str, port: u16, name: &str, online: bool, frames: Option<u64>) {
    let session = mc_client::game::GameSession::new(
        mc_client::world::World::new(),
        mc_client::physics::Vec3::new(8.5, 88.0, 8.5),
    );
    let stop = Arc::new(AtomicBool::new(false));
    let net_packets = Arc::new(AtomicU64::new(0));
    let chunks_streamed = Arc::new(AtomicU64::new(0));
    let cfg = mc_client::renderer::window::PlayConfig {
        width: 1024,
        height: 768,
        frames,
        screenshot_path: std::env::var_os("MC_SHOT").map(std::path::PathBuf::from),
        menu_first: true,
        initial_server_address: Some(format!("{host}:{port}")),
    };
    match mc_client::renderer::window::run_windowed(
        session,
        cfg,
        stop,
        net_packets.clone(),
        chunks_streamed.clone(),
        None,
        name.to_owned(),
        online,
    ) {
        Ok(stats) => {
            println!("gpu                    : {}", stats.gpu_name);
            println!("frames presented       : {}", stats.frames_presented);
        }
        Err(error) => {
            eprintln!("menu-first client failed: {error}");
            std::process::exit(1);
        }
    }
}

fn run_title(frames: Option<u64>) {
    let session = mc_client::game::GameSession::new(
        mc_client::world::World::new(),
        mc_client::physics::Vec3::new(8.5, 88.0, 8.5),
    );
    let stop = Arc::new(AtomicBool::new(false));
    let cfg = mc_client::renderer::window::PlayConfig {
        width: 1024,
        height: 768,
        frames,
        screenshot_path: std::env::var_os("MC_SHOT").map(std::path::PathBuf::from),
        menu_first: true,
        initial_server_address: None,
    };
    if let Err(error) = mc_client::renderer::window::run_windowed(
        session,
        cfg,
        stop,
        Arc::new(AtomicU64::new(0)),
        Arc::new(AtomicU64::new(0)),
        None,
        "Player".into(),
        false,
    ) {
        eprintln!("title client failed: {error}");
        std::process::exit(1);
    }
}
}
