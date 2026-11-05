//! JSON-RPC management server (WebSocket) replicated from
//! `net.minecraft.server.jsonrpc.ManagementServer` (L98-123):
//!  - binds `management-server-host:management-server-port` (port 0 = random),
//!    only when `management-server-enabled=true`;
//!  - pipeline: HTTP upgrade -> auth -> WebSocket at path "/" with subprotocol
//!    "minecraft-v1"; auth = `Authorization: Bearer <management-server-secret>`
//!    (AuthenticationHandler L77-126); 401 on failure.
//!  - API version "3.1.0" (SharedConstants.RPC_MANAGEMENT_SERVER_API_VERSION).
//!
//! The HTTP upgrade + Bearer/subprotocol auth is done manually here, then a
//! minimal WebSocket text-frame codec carries the JSON-RPC 2.0 envelopes
//! (documented approximation of IncomingRpcMethods; see FINDINGS_LEDGER.md E13).

use crate::server::ServerState;
use base64::{Engine as _, Engine};
use sha1::{Digest, Sha1};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

pub async fn serve_management(state: Arc<ServerState>) {
    let host = state
        .properties
        .get("management-server-host")
        .cloned()
        .unwrap_or_else(|| "localhost".to_string());
    let port: u16 = state
        .properties
        .get("management-server-port")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let secret = state
        .properties
        .get("management-server-secret")
        .cloned()
        .unwrap_or_default();
    let ip: std::net::IpAddr = host
        .parse()
        .unwrap_or(std::net::IpAddr::V4(std::net::Ipv4Addr::new(127, 0, 0, 1)));
    let listener = match TcpListener::bind((ip, port)).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Failed to bind management server {}: {}: {}", host, port, e);
            return;
        }
    };
    let actual_port = listener.local_addr().unwrap().port();
    eprintln!(
        "Json-RPC Management connection listening on {}:{}",
        host, actual_port
    );
    loop {
        if state.stop_requested.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        match listener.accept().await {
            Ok((stream, _addr)) => {
                tokio::spawn(handle_ws(stream, state.clone(), secret.clone()));
            }
            Err(e) => eprintln!("management accept: {}", e),
        }
    }
}

async fn handle_ws(stream: TcpStream, state: Arc<ServerState>, secret: String) {
    let mut stream = stream;
    // Read the HTTP upgrade request head.
    let head = match read_head(&mut stream).await {
        Some(h) => h,
        None => return,
    };
    let lines: Vec<&str> = head.split("\r\n").collect();
    let request_line = lines.first().copied().unwrap_or("");
    let mut auth = "";
    let mut proto = "";
    let mut ws_key = "";
    for l in lines.iter().skip(1) {
        if l.is_empty() {
            break;
        }
        let (k, v) = match l.split_once(':') {
            Some((a, b)) => (a.trim(), b.trim()),
            None => continue,
        };
        match k.to_ascii_lowercase().as_str() {
            "authorization" => auth = v,
            "sec-websocket-protocol" => proto = v,
            "sec-websocket-key" => ws_key = v,
            _ => {}
        }
    }
    // Bearer auth (AuthenticationHandler): 401 unless the secret matches.
    if auth != format!("Bearer {}", secret) {
        let _ = stream
            .write_all(
                b"HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: 24\r\nConnection: close\r\n\r\n{\"error\":\"unauthorized\"}",
            )
            .await;
        return;
    }
    if !proto.contains("minecraft-v1") {
        let _ = stream
            .write_all(
                b"HTTP/1.1 426 Upgrade Required\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await;
        return;
    }
    // RFC6455 accept key.
    let accept = base64::engine::general_purpose::STANDARD
        .encode(Sha1::digest(format!("{}{}", ws_key, WS_GUID).as_bytes()));
    let response = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\nSec-WebSocket-Protocol: minecraft-v1\r\n\r\n",
        accept
    );
    if stream.write_all(response.as_bytes()).await.is_err() {
        return;
    }
    // JSON-RPC text-frame loop.
    loop {
        match read_text_frame(&mut stream).await {
            Some(text) => {
                let reply = handle_rpc(&state, &text);
                if write_text_frame(&mut stream, &reply).await.is_err() {
                    break;
                }
            }
            None => break, // close / error / EOF
        }
    }
}

/// Read a full HTTP head (up to and including the blank line).
async fn read_head(stream: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match stream.read(&mut byte).await {
            Ok(1) => {
                buf.push(byte[0]);
                if buf.ends_with(b"\r\n\r\n") {
                    return String::from_utf8(buf).ok();
                }
                if buf.len() > 16384 {
                    return None;
                }
            }
            _ => return None,
        }
    }
}

/// Read one unmasked (server->client) or masked (client->server) text frame.
/// Returns the text payload, or None on close/error.
async fn read_text_frame(stream: &mut TcpStream) -> Option<String> {
    let mut hdr = [0u8; 2];
    stream.read_exact(&mut hdr).await.ok()?;
    let opcode = hdr[0] & 0x0F;
    if opcode == 0x8 {
        return None; // close
    }
    let masked = hdr[1] & 0x80 != 0;
    let mut len = (hdr[1] & 0x7F) as u64;
    if len == 126 {
        let mut ext = [0u8; 2];
        stream.read_exact(&mut ext).await.ok()?;
        len = u16::from_be_bytes(ext) as u64;
    } else if len == 127 {
        let mut ext = [0u8; 8];
        stream.read_exact(&mut ext).await.ok()?;
        len = u64::from_be_bytes(ext);
    }
    let mut mask = [0u8; 4];
    if masked {
        stream.read_exact(&mut mask).await.ok()?;
    }
    let mut payload = vec![0u8; len as usize];
    stream.read_exact(&mut payload).await.ok()?;
    if masked {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
    }
    String::from_utf8(payload).ok()
}

/// Write one unmasked server text frame (opcode 0x1).
async fn write_text_frame(stream: &mut TcpStream, text: &str) -> std::io::Result<()> {
    let len = text.len();
    let mut frame = Vec::new();
    frame.push(0x81); // FIN + text
    if len < 126 {
        frame.push(len as u8);
    } else if len < 65536 {
        frame.push(126);
        frame.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        frame.push(127);
        frame.extend_from_slice(&(len as u64).to_be_bytes());
    }
    frame.extend_from_slice(text.as_bytes());
    stream.write_all(&frame).await
}

/// JSON-RPC 2.0 dispatch (documented approximation of IncomingRpcMethods).
fn handle_rpc(state: &Arc<ServerState>, raw: &str) -> String {
    let req: serde_json::Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(e) => {
            return serde_json::json!({
                "jsonrpc": "2.0",
                "error": {"code": -32700, "message": format!("Parse error: {}", e)},
                "id": serde_json::Value::Null
            })
            .to_string();
        }
    };
    let id = req.get("id").cloned().unwrap_or(serde_json::Value::Null);
    let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
    match method {
        "get-server-info" => serde_json::json!({
            "jsonrpc": "2.0",
            "result": {
                "name": crate::server::VERSION_NAME,
                "protocol": crate::server::PROTOCOL_VERSION,
                "worldVersion": crate::server::WORLD_VERSION,
                "apiVersion": "3.1.0",
                "onlineMode": state.online_mode(),
                "maxPlayers": state.max_players,
                "motd": state.motd(),
                "levelName": state.level_name()
            },
            "id": id
        })
        .to_string(),
        "get-server-status" => serde_json::json!({
            "jsonrpc": "2.0",
            "result": {
                "online": true,
                "ticking": true,
                "playerCount": state.player_count(),
                "maxPlayers": state.max_players,
                "tps": 20.0,
                "difficulty": state.properties.get("difficulty").cloned().unwrap_or_default(),
                "gamemode": state.properties.get("gamemode").cloned().unwrap_or_default()
            },
            "id": id
        })
        .to_string(),
        "run-command" => {
            let cmd = req
                .get("params")
                .and_then(|p| p.get("command"))
                .and_then(|c| c.as_str())
                .unwrap_or("");
            let out = crate::connection::run_command(state, cmd);
            serde_json::json!({
                "jsonrpc": "2.0",
                "result": {"success": true, "output": out},
                "id": id
            })
            .to_string()
        }
        _ => serde_json::json!({
            "jsonrpc": "2.0",
            "error": {"code": -32601, "message": format!("Method not found: {}", method)},
            "id": id
        })
        .to_string(),
    }
}
