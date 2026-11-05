//! GoldSource-Style (GS4) server query over UDP, replicated byte-for-byte from
//! `net.minecraft.server.rcon.thread.QueryThreadGs4`:
//!  - magic `0xFE 0xFD` (processPacket L95: `-2 != buf[0] || -3 != buf[1]`);
//!  - type at buf[2]: `9` = challenge request, `0` = data request;
//!  - ident = buf[3..7];
//!  - challenge response (RequestChallenge L288): `\t` + ident + challenge_decimal + `\0`;
//!  - data/status response (processPacket case 0): `\0` + ident +
//!    `name\0gamedata\0worldname\0players\0maxplayers\0port\0hostip`;
//!  - rules response (case 0, len == 15): `\0` + ident + k/v pairs (splitnum=128,
//!    hostname, gametype=SMP, game_id=MINECRAFT, version, plugins, map,
//!    numplayers, maxplayers, hostport, hostip, player_N list), cached 5s.
//! Gated by `enable-query=true`, UDP port `query.port` (default 25565).

use crate::server::ServerState;
use rand::Rng;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::net::UdpSocket;

const RESPONSE_CACHE_TIME_MS: u64 = 5000;
const GAME_TYPE: &str = "SMP";
const GAME_ID: &str = "MINECRAFT";

#[derive(Clone)]
struct Challenge {
    ident: [u8; 4],
    challenge: u32,
}

pub async fn serve_query(state: Arc<ServerState>) {
    let port: u16 = state
        .properties
        .get("query.port")
        .and_then(|v| v.parse().ok())
        .unwrap_or(25565);
    let socket = match UdpSocket::bind((std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED), port)).await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Failed to bind query port {}: {}", port, e);
            return;
        }
    };
    eprintln!("Query running on UDP {}:{}", "0.0.0.0", port);
    let mut challenges: HashMap<std::net::SocketAddr, Challenge> = HashMap::new();
    let mut buf = [0u8; 1024];
    let mut rules_cache: (u64, Vec<u8>) = (0, Vec::new());
    loop {
        if state.stop_requested.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        match socket.recv_from(&mut buf).await {
            Ok((n, addr)) => {
                handle_datagram(&buf[..n], addr, &state, &mut challenges, &mut rules_cache, &socket).await;
            }
            Err(e) => eprintln!("query recv: {}", e),
        }
    }
}

async fn handle_datagram(
    data: &[u8],
    addr: std::net::SocketAddr,
    state: &Arc<ServerState>,
    challenges: &mut HashMap<std::net::SocketAddr, Challenge>,
    rules_cache: &mut (u64, Vec<u8>),
    socket: &UdpSocket,
) {
    // processPacket: require len>=3, buf[0]==0xFE(-2), buf[1]==0xFD(-3)
    if data.len() < 3 || data[0] != 0xFE || data[1] != 0xFD {
        return;
    }
    let typ = data[2];
    let ident: [u8; 4] = if data.len() >= 7 {
        [data[3], data[4], data[5], data[6]]
    } else {
        return;
    };
    match typ {
        9 => {
            // challenge request -> "\t" + ident + challenge + "\0"
            let challenge = {
                let mut rng = rand::thread_rng();
                rng.gen_range(0..16777216)
            }; // rng dropped before the send_to await (ThreadRng is not Send)
            challenges.insert(addr, Challenge { ident, challenge });
            let resp = format!("\t{}{}", String::from_utf8_lossy(&ident), challenge);
            let mut out = Vec::new();
            out.extend_from_slice(resp.as_bytes());
            out.push(0);
            let _ = socket.send_to(&out, addr).await;
        }
        0 => {
            // data request: validate the challenge (data[7..11] little-endian)
            let c = match challenges.get(&addr) {
                Some(c) => c.clone(),
                None => return,
            };
            if data.len() < 11 {
                return;
            }
            let recv_challenge = u32::from_le_bytes([data[7], data[8], data[9], data[10]]);
            if recv_challenge != c.challenge {
                return;
            }
            if data.len() == 15 {
                // rules request
                let now = now_ms();
                let resp = if now - rules_cache.0 < RESPONSE_CACHE_TIME_MS && !rules_cache.1.is_empty() {
                    let mut r = rules_cache.1.clone();
                    // patch ident bytes (data[1..5]) per QueryThreadGs4 L147-151
                    r[1..5].copy_from_slice(&c.ident);
                    r
                } else {
                    let r = build_rules(state, c.ident);
                    rules_cache.0 = now;
                    rules_cache.1 = r.clone();
                    r
                };
                let _ = socket.send_to(&resp, addr).await;
            } else {
                // full status request
                let mut resp = vec![0x00];
                resp.extend_from_slice(&c.ident);
                let status = format!(
                    "{}\0{}\0{}\0{}\0{}\0{}\0{}",
                    state.motd(),
                    GAME_TYPE,
                    state.level_name(),
                    state.player_count(),
                    state.max_players,
                    game_port(state),
                    host_ip(state)
                );
                resp.extend_from_slice(status.as_bytes());
                let _ = socket.send_to(&resp, addr).await;
            }
        }
        _ => {}
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn build_rules(state: &Arc<ServerState>, ident: [u8; 4]) -> Vec<u8> {
    let mut resp = vec![0x00];
    resp.extend_from_slice(&ident);
    let mut body = Vec::new();
    let mut kv = |k: &str, v: &str| {
        body.push(0);
        body.extend_from_slice(k.as_bytes());
        body.push(0);
        body.extend_from_slice(v.as_bytes());
    };
    kv("splitnum", "128");
    kv("hostname", &state.motd());
    kv("gametype", GAME_TYPE);
    kv("game_id", GAME_ID);
    kv("version", crate::server::VERSION_NAME);
    kv("plugins", "Vanilla");
    kv("map", &state.level_name());
    kv("numplayers", &state.player_count().to_string());
    kv("maxplayers", &state.max_players.to_string());
    kv("hostport", &game_port(state).to_string());
    kv("hostip", &host_ip(state));
    body.push(0);
    body.push(1);
    body.extend_from_slice(b"player_");
    body.push(0);
    if let Ok(players) = state.players_mutex.lock() {
        for p in players.iter() {
            body.extend_from_slice(p.name.as_bytes());
            body.push(0);
        }
    }
    body.push(0);
    resp.extend_from_slice(&body);
    resp
}

fn game_port(state: &Arc<ServerState>) -> u16 {
    state
        .properties
        .get("server-port")
        .and_then(|v| v.parse().ok())
        .unwrap_or(25565)
}

fn host_ip(state: &Arc<ServerState>) -> String {
    state
        .properties
        .get("server-ip")
        .cloned()
        .unwrap_or_default()
}
