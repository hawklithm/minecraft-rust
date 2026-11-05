//! Minecraft 26.3 (protocol 777) client — connects to a 26.3 server and drives
//! the protocol surface 1:1 (A1 decision, CLIENT_SERVER_TASKLIST.md §1).
//! The client mirrors rust_server's codec so it can connect to the real 26.3
//! server and receive login first-batch + chunk batch + entity sync packets.
//!
//! Usage: mc_client [--online] <host> <port> <name>

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut online = false;
    let mut pos: Vec<String> = Vec::new();
    for a in &args {
        if a == "--online" {
            online = true;
        } else {
            pos.push(a.clone());
        }
    }
    if pos.len() < 3 {
        eprintln!("Usage: mc_client [--online] <host> <port> <name>");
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
}
