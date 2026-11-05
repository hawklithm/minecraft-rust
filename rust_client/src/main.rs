//! Minecraft 1.7.10 (Eldaria) client — connects to a server and drives the
//! protocol surface 1:1 (see work/CLIENT_FINDINGS.md).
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
    let port: u16 = pos[1].parse().unwrap_or(25565);
    let name = pos[2].clone();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let result = rt.block_on(mc_client::MinecraftClient::connect(&host, port, &name, online));
    println!("connected        : {}", result.connected);
    println!("handshaked       : {}", result.handshaked);
    println!("logged_in        : {}", result.logged_in);
    println!("encrypted        : {}", result.encrypted);
    println!("compression      : {:?}", result.compression_threshold);
    println!("login uuid       : {:?}", result.login_success_uuid);
    println!("login name       : {:?}", result.login_success_name);
    println!("join_game        : {:?}", result.join_game);
    println!("keepalive ack    : {}", result.keepalive_ack);
    println!("eldaria register : {}", result.eldaria_registered);
}
