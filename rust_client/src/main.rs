//! Minecraft 26.3 (protocol 777) client — connects to a 26.3 server and drives
//! the protocol surface 1:1 (A1 decision, CLIENT_SERVER_TASKLIST.md §1).
//! The client mirrors rust_server's codec so it can connect to the real 26.3
//! server and receive login first-batch + chunk batch + entity sync packets.
//!
//! Usage:
//!   mc_client [--online] <host> <port> <name>           # protocol surface
//!   mc_client --render [--online] <host> <port> <name>  # + decode chunks,
//!                                                      #   render offscreen
//!                                                      #   and save a PNG
//!
//! `--render` is C3-4's end-to-end acceptance: it decodes every CB 42 payload
//! into `World`, meshes it (greedy meshing + sky light + procedural atlas) and
//! draws it with Vulkan, then writes `work/c3_render.png`.

use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut online = false;
    let mut render = false;
    let mut pos: Vec<String> = Vec::new();
    for a in &args {
        match a.as_str() {
            "--online" => online = true,
            "--render" => render = true,
            _ => pos.push(a.clone()),
        }
    }
    if pos.len() < 3 {
        eprintln!("Usage: mc_client [--render] [--online] <host> <port> <name>");
        std::process::exit(2);
    }
    let host = pos[0].clone();
    let port: u16 = pos[1].parse().unwrap_or(25765); // default to rust_server's port
    let name = pos[2].clone();
    let rt = tokio::runtime::Runtime::new().unwrap();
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
        for payload in &result.chunk_payloads {
            let chunk = mc_client::world::decode_level_chunk_with_light(payload);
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
}
