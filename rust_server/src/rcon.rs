//! Source RCON server replicated from `net.minecraft.server.rcon.thread.RconThread`
//! and `RconClient` (AUTH=3, AUTH_RESPONSE=2 w/ ID, AUTH_FAILURE=-1,
//! EXECCOMMAND=2, RESPONSE_VALUE=0; frame = len(4) + id(4) + type(4) + payload).
//! Port `rcon.port` (default 25575), gated by `enable-rcon=true`.

use crate::server::ServerState;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

static NEXT_CONNECTION_ID: AtomicU64 = AtomicU64::new(1);

fn trace_event(enabled: bool, connection_id: u64, started: Instant, stage: &str, detail: &str) {
    if enabled {
        eprintln!(
            "RCON_TRACE pid={} connection_id={} thread={:?} elapsed_ms={} stage={} {}",
            std::process::id(),
            connection_id,
            std::thread::current().id(),
            started.elapsed().as_secs_f64() * 1000.0,
            stage,
            detail
        );
    }
}

const SERVERDATA_AUTH: i32 = 3;
const SERVERDATA_EXECCOMMAND: i32 = 2;
const SERVERDATA_RESPONSE_VALUE: i32 = 0;
const SERVERDATA_AUTH_RESPONSE: i32 = 2;
const SERVERDATA_AUTH_FAILURE: i32 = -1;

pub async fn serve_rcon(state: Arc<ServerState>) {
    let port: u16 = state
        .properties
        .get("rcon.port")
        .and_then(|v| v.parse().ok())
        .unwrap_or(25575);
    let password = state
        .properties
        .get("rcon.password")
        .cloned()
        .unwrap_or_default();
    let listener = TcpListener::bind((std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED), port)).await;
    if let Err(e) = listener {
        eprintln!("Failed to bind RCON port {}: {}", port, e);
        return;
    }
    let listener = listener.unwrap();
    let trace_enabled = std::env::var("MC_RCON_SERVER_TRACE").map(|v| v == "1").unwrap_or(false);
    eprintln!("RCON running on {}:{}", "0.0.0.0", port);
    loop {
        if state.stop_requested.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        match listener.accept().await {
            Ok((stream, addr)) => {
                let connection_id = NEXT_CONNECTION_ID.fetch_add(1, Ordering::Relaxed);
                let started = Instant::now();
                trace_event(trace_enabled, connection_id, started, "accept", &format!("peer={}", addr));
                tokio::spawn(handle_client(
                    state.clone(), stream, addr, password.clone(), connection_id, started, trace_enabled,
                ));
            }
            Err(e) => {
                eprintln!("rcon accept: {}", e);
            }
        }
    }
}

async fn handle_client(
    state: Arc<ServerState>,
    stream: TcpStream,
    addr: SocketAddr,
    password: String,
    connection_id: u64,
    started: Instant,
    trace_enabled: bool,
) {
    let mut stream = stream;
    let mut authed = false;
    loop {
        trace_event(trace_enabled, connection_id, started, "read_start", "");
        let (id, typ, payload) = match read_packet(&mut stream).await {
            Ok(Some(p)) => {
                trace_event(trace_enabled, connection_id, started, "read_complete", &format!("request_id={} type={} payload_len={}", p.0, p.1, p.2.len()));
                p
            }
            Ok(None) => {
                trace_event(trace_enabled, connection_id, started, "close", "reason=eof");
                break;
            }
            Err(e) => {
                trace_event(trace_enabled, connection_id, started, "close", &format!("reason=read_error error={}", e));
                break;
            }
        };
        let mut resp: Option<(i32, i32, String)> = None;
        match typ {
            SERVERDATA_AUTH => {
                let pw = String::from_utf8_lossy(strip_trailing_nul(&payload)).into_owned();
                if pw == password {
                    authed = true;
                    trace_event(trace_enabled, connection_id, started, "auth_verified", &format!("request_id={} outcome=accepted", id));
                    resp = Some((SERVERDATA_AUTH_RESPONSE, id, String::new()));
                } else {
                    trace_event(trace_enabled, connection_id, started, "auth_verified", &format!("request_id={} outcome=rejected", id));
                    resp = Some((SERVERDATA_AUTH_FAILURE, id, String::new()));
                }
            }
            SERVERDATA_EXECCOMMAND if authed => {
                let cmd = String::from_utf8_lossy(strip_trailing_nul(&payload)).into_owned();
                trace_event(trace_enabled, connection_id, started, "command_start", &format!("request_id={} peer={}", id, addr));
                let out = crate::connection::run_command(&state, &cmd);
                resp = Some((SERVERDATA_RESPONSE_VALUE, id, out));
            }
            _ => {
                trace_event(trace_enabled, connection_id, started, "request_rejected", &format!("request_id={} type={} authenticated={}", id, typ, authed));
            }
        }
        if let Some((rty, rid, body)) = resp {
            trace_event(trace_enabled, connection_id, started, "write_start", &format!("request_id={} response_type={} response_len={}", rid, rty, body.len()));
            if let Err(e) = write_packet(&mut stream, rid, rty, &body).await {
                trace_event(trace_enabled, connection_id, started, "write_done", &format!("request_id={} outcome=error error={}", rid, e));
                break;
            }
            trace_event(trace_enabled, connection_id, started, "write_done", &format!("request_id={} outcome=ok", rid));
        }
    }
}

fn strip_trailing_nul(b: &[u8]) -> &[u8] {
    match b.iter().position(|&c| c == 0) {
        Some(i) => &b[..i],
        None => b,
    }
}

async fn read_packet(stream: &mut TcpStream) -> Result<Option<(i32, i32, Vec<u8>)>, std::io::Error> {
    let mut hdr = [0u8; 4];
    match stream.read_exact(&mut hdr).await {
        Ok(_) => {}
        Err(_) => return Ok(None),
    }
    let len = i32::from_le_bytes(hdr) as usize;
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body).await?;
    let id = i32::from_le_bytes([body[0], body[1], body[2], body[3]]);
    let typ = i32::from_le_bytes([body[4], body[5], body[6], body[7]]);
    let payload = body[8..].to_vec();
    Ok(Some((id, typ, payload)))
}

async fn write_packet(
    stream: &mut TcpStream,
    id: i32,
    typ: i32,
    body: &str,
) -> Result<(), std::io::Error> {
    let mut payload = body.as_bytes().to_vec();
    payload.push(0);
    let total = 8 + payload.len();
    let mut out = Vec::with_capacity(4 + total);
    out.extend_from_slice(&(total as i32).to_le_bytes());
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&typ.to_le_bytes());
    out.extend_from_slice(&payload);
    stream.write_all(&out).await?;
    stream.flush().await
}
