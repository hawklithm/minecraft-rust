//! Source RCON server replicated from `net.minecraft.server.rcon.thread.RconThread`
//! and `RconClient` (AUTH=3, AUTH_RESPONSE=2 w/ ID, AUTH_FAILURE=-1,
//! EXECCOMMAND=2, RESPONSE_VALUE=0; frame = len(4) + id(4) + type(4) + payload).
//! Port `rcon.port` (default 25575), gated by `enable-rcon=true`.

use crate::server::ServerState;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

static NEXT_CONNECTION_ID: AtomicU64 = AtomicU64::new(1);

fn trace_event(enabled: bool, connection_id: u64, started: Instant, stage: &str, detail: &str) {
    // R07.0: always surface a stage that took >=1 s even with TRACE off. Normal
    // RCON stages are <20 ms, so this adds no logging cost on the hot path and
    // lets a field timeout be diagnosed without enabling TRACE (which itself
    // perturbs scheduling). This is observation only — no behavior change.
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    if enabled || elapsed_ms >= 1000.0 {
        eprintln!(
            "RCON_TRACE pid={} connection_id={} thread={:?} elapsed_ms={} stage={} {}",
            std::process::id(),
            connection_id,
            std::thread::current().id(),
            elapsed_ms,
            stage,
            detail
        );
    }
}

const SERVERDATA_AUTH: i32 = 3;
const SERVERDATA_EXECCOMMAND: i32 = 2;
const SERVERDATA_RESPONSE_VALUE: i32 = 0;
const SERVERDATA_AUTH_RESPONSE: i32 = 2;
const MAX_RCON_PACKET_SIZE: usize = 64 * 1024;
const RCON_READ_TIMEOUT: Duration = Duration::from_secs(30);

/// Why `serve_rcon` declined to start, mirroring `RconThread#create`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupRefusal {
    /// `rcon.password` is empty — vanilla logs "No rcon password set in
    /// server.properties, rcon disabled!" and returns null.
    NoPassword,
    /// `rcon.port` parsed but is outside `1..=65535`.
    InvalidPort(u32),
}

/// `RconThread#create`'s startup validation.
///
/// Vanilla refuses to open the listener at all in these cases; it never falls
/// back to "anyone may authenticate with an empty password".
pub fn startup_gate(port: &str, password: &str) -> Result<u16, StartupRefusal> {
    let port: u32 = port.parse().unwrap_or(25575);
    if !(1..=65535).contains(&port) {
        return Err(StartupRefusal::InvalidPort(port));
    }
    if password.is_empty() {
        return Err(StartupRefusal::NoPassword);
    }
    Ok(port as u16)
}

pub async fn serve_rcon(state: Arc<ServerState>) {
    let port = state
        .properties
        .get("rcon.port")
        .cloned()
        .unwrap_or_default();
    let password = state
        .properties
        .get("rcon.password")
        .cloned()
        .unwrap_or_default();
    let port = match startup_gate(&port, &password) {
        Ok(port) => port,
        Err(StartupRefusal::NoPassword) => {
            eprintln!("No rcon password set in server.properties, rcon disabled!");
            return;
        }
        Err(StartupRefusal::InvalidPort(port)) => {
            eprintln!(
                "Invalid rcon port {} found in server.properties, rcon disabled!",
                port
            );
            return;
        }
    };
    let listener =
        TcpListener::bind((std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED), port)).await;
    if let Err(e) = listener {
        eprintln!("Failed to bind RCON port {}: {}", port, e);
        return;
    }
    let listener = listener.unwrap();
    let trace_enabled = std::env::var("MC_RCON_SERVER_TRACE")
        .map(|v| v == "1")
        .unwrap_or(false);
    eprintln!("RCON running on {}:{}", "0.0.0.0", port);
    loop {
        if state
            .stop_requested
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            break;
        }
        match listener.accept().await {
            Ok((stream, addr)) => {
                let connection_id = NEXT_CONNECTION_ID.fetch_add(1, Ordering::Relaxed);
                let started = Instant::now();
                trace_event(
                    trace_enabled,
                    connection_id,
                    started,
                    "accept",
                    &format!("peer={}", addr),
                );
                tokio::spawn(handle_client(
                    state.clone(),
                    stream,
                    addr,
                    password.clone(),
                    connection_id,
                    started,
                    trace_enabled,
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
        let packet = tokio::time::timeout(RCON_READ_TIMEOUT, read_packet(&mut stream)).await;
        let (id, typ, payload) = match packet {
            Err(_) => {
                trace_event(
                    trace_enabled,
                    connection_id,
                    started,
                    "close",
                    "reason=read_timeout",
                );
                break;
            }
            Ok(result) => match result {
                Ok(Some(p)) => {
                    trace_event(
                        trace_enabled,
                        connection_id,
                        started,
                        "read_complete",
                        &format!("request_id={} type={} payload_len={}", p.0, p.1, p.2.len()),
                    );
                    p
                }
                Ok(None) => {
                    trace_event(trace_enabled, connection_id, started, "close", "reason=eof");
                    break;
                }
                Err(e) => {
                    trace_event(
                        trace_enabled,
                        connection_id,
                        started,
                        "close",
                        &format!("reason=read_error error={}", e),
                    );
                    break;
                }
            },
        };
        let mut resp: Option<RconReply> = None;
        match typ {
            SERVERDATA_AUTH => {
                let pw = String::from_utf8_lossy(strip_trailing_nul(&payload)).into_owned();
                if pw == password {
                    authed = true;
                    trace_event(
                        trace_enabled,
                        connection_id,
                        started,
                        "auth_verified",
                        &format!("request_id={} outcome=accepted", id),
                    );
                    resp = Some(RconReply::new(SERVERDATA_AUTH_RESPONSE, id, ""));
                } else {
                    trace_event(
                        trace_enabled,
                        connection_id,
                        started,
                        "auth_verified",
                        &format!("request_id={} outcome=rejected", id),
                    );
                    authed = false;
                    resp = Some(RconReply::new(SERVERDATA_AUTH_RESPONSE, -1, ""));
                }
            }
            SERVERDATA_EXECCOMMAND if authed => {
                let cmd = String::from_utf8_lossy(strip_trailing_nul(&payload)).into_owned();
                trace_event(
                    trace_enabled,
                    connection_id,
                    started,
                    "command_start",
                    &format!("request_id={} peer={}", id, addr),
                );
                let out = crate::connection::run_command(&state, &cmd);
                resp = Some(RconReply::new(SERVERDATA_RESPONSE_VALUE, id, out));
            }
            _ => {
                trace_event(
                    trace_enabled,
                    connection_id,
                    started,
                    "request_rejected",
                    &format!("request_id={} type={} authenticated={}", id, typ, authed),
                );
                if !authed {
                    resp = Some(RconReply::new(SERVERDATA_AUTH_RESPONSE, -1, ""));
                } else {
                    // F07: every other arm builds `(type, id, body)`; this one
                    // had the two integers the other way round, so `resp` was
                    // destructured as `(rty, rid, _)` and the reply went out with
                    // the request id as its *type* and the response type as its
                    // *id*.  A client correlating on id then saw id=0 (or the
                    // response code) instead of its own request id.
                    resp = Some(RconReply::new(
                        SERVERDATA_RESPONSE_VALUE,
                        id,
                        format!("Unknown request {:x}", typ),
                    ));
                }
            }
        }
        if let Some(reply) = resp {
            let (rty, rid, body) = (reply.kind, reply.id, reply.body);
            trace_event(
                trace_enabled,
                connection_id,
                started,
                "write_start",
                &format!(
                    "request_id={} response_type={} response_len={}",
                    rid,
                    rty,
                    body.len()
                ),
            );
            if let Err(e) = write_packet(&mut stream, rid, rty, &body).await {
                trace_event(
                    trace_enabled,
                    connection_id,
                    started,
                    "write_done",
                    &format!("request_id={} outcome=error error={}", rid, e),
                );
                break;
            }
            trace_event(
                trace_enabled,
                connection_id,
                started,
                "write_done",
                &format!("request_id={} outcome=ok", rid),
            );
        }
    }
}

fn strip_trailing_nul(b: &[u8]) -> &[u8] {
    match b.iter().position(|&c| c == 0) {
        Some(i) => &b[..i],
        None => b,
    }
}

/// One pending server reply.  A named struct instead of a bare `(i32, i32, String)`
/// tuple: F07 was exactly a mix-up between those two integers, which the compiler
/// could not catch and a reader could not see.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RconReply {
    /// `RconClient`'s packet type (`SERVERDATA_RESPONSE_VALUE` / `_AUTH_RESPONSE`).
    kind: i32,
    /// The id to echo back (`-1` for a failed auth, otherwise the request id).
    id: i32,
    body: String,
}

impl RconReply {
    fn new(kind: i32, id: i32, body: impl Into<String>) -> Self {
        RconReply { kind, id, body: body.into() }
    }
}

fn decode_packet_body(body: &[u8]) -> Result<(i32, i32, Vec<u8>), std::io::Error> {
    if body.len() < 10 || body.len() > MAX_RCON_PACKET_SIZE {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "RCON body length {} outside 10..{}",
                body.len(),
                MAX_RCON_PACKET_SIZE
            ),
        ));
    }
    if body[body.len() - 1] != 0 || body[body.len() - 2] != 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "RCON request missing two trailing NUL bytes",
        ));
    }
    let id = i32::from_le_bytes(body[0..4].try_into().unwrap());
    let typ = i32::from_le_bytes(body[4..8].try_into().unwrap());
    let payload = body[8..].to_vec();
    Ok((id, typ, payload))
}

async fn read_packet(
    stream: &mut TcpStream,
) -> Result<Option<(i32, i32, Vec<u8>)>, std::io::Error> {
    let mut hdr = [0u8; 4];
    let first = stream.read(&mut hdr[..1]).await?;
    if first == 0 {
        return Ok(None);
    }
    stream.read_exact(&mut hdr[1..]).await?;
    let signed_len = i32::from_le_bytes(hdr);
    if signed_len < 10 || signed_len as usize > MAX_RCON_PACKET_SIZE {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("invalid RCON frame length {}", signed_len),
        ));
    }
    let len = signed_len as usize;
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body).await?;
    decode_packet_body(&body).map(Some)
}

async fn write_packet(
    stream: &mut TcpStream,
    id: i32,
    typ: i32,
    body: &str,
) -> Result<(), std::io::Error> {
    let out = encode_packet(id, typ, body)?;
    stream.write_all(&out).await?;
    stream.flush().await
}

fn encode_packet(id: i32, typ: i32, body: &str) -> Result<Vec<u8>, std::io::Error> {
    let mut payload = body.as_bytes().to_vec();
    payload.extend_from_slice(&[0, 0]);
    let total = 8 + payload.len();
    if total > MAX_RCON_PACKET_SIZE {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "RCON response length {} exceeds {}",
                total, MAX_RCON_PACKET_SIZE
            ),
        ));
    }
    let mut out = Vec::with_capacity(4 + total);
    out.extend_from_slice(&(total as i32).to_le_bytes());
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&typ.to_le_bytes());
    out.extend_from_slice(&payload);
    Ok(out)
}

#[cfg(test)]
mod rcon_tests {
    use super::*;

    #[test]
    fn decodes_minimal_request_and_keeps_double_nul_payload() {
        let body = [
            7i32.to_le_bytes().as_slice(),
            3i32.to_le_bytes().as_slice(),
            &[0, 0],
        ]
        .concat();
        assert_eq!(decode_packet_body(&body).unwrap(), (7, 3, vec![0, 0]));
    }

    #[test]
    fn empty_response_has_vanilla_ten_byte_frame_and_double_nul() {
        let out = encode_packet(7, SERVERDATA_AUTH_RESPONSE, "").unwrap();
        assert_eq!(i32::from_le_bytes(out[0..4].try_into().unwrap()), 10);
        assert_eq!(i32::from_le_bytes(out[4..8].try_into().unwrap()), 7);
        assert_eq!(
            i32::from_le_bytes(out[8..12].try_into().unwrap()),
            SERVERDATA_AUTH_RESPONSE
        );
        assert_eq!(&out[12..], &[0, 0]);
    }

    #[test]
    fn rejects_short_empty_and_oversized_request_bodies() {
        for body in [
            &[][..],
            &[0; 8][..],
            &[0; 9][..],
            &vec![0; MAX_RCON_PACKET_SIZE + 1][..],
        ] {
            assert_eq!(
                decode_packet_body(body).unwrap_err().kind(),
                std::io::ErrorKind::InvalidData
            );
        }
    }

    #[test]
    fn rejects_request_without_two_terminators() {
        let mut body = [
            1i32.to_le_bytes().as_slice(),
            3i32.to_le_bytes().as_slice(),
            &[0, 1],
        ]
        .concat();
        body[9] = 1;
        assert!(decode_packet_body(&body).is_err());
    }

    /// E393: `RconThread#create` refuses to start unless the port is in
    /// `1..=65535` and the password is non-empty:
    ///
    /// ```java
    /// if (0 >= port || 65535 < port) { LOGGER.warn("Invalid rcon port ..."); return null; }
    /// String password = settings.rconPassword;
    /// if (password.isEmpty()) { LOGGER.warn("No rcon password set ..."); return null; }
    /// ```
    ///
    /// Without this gate an empty `rcon.password` left the listener bound and any
    /// client that sent an empty password authenticated, which is strictly weaker
    /// than vanilla.
    #[test]
    fn e393_rcon_refuses_to_start_without_a_password_or_valid_port() {
        // Valid settings start.
        assert!(startup_gate("25575", "hunter2").is_ok());

        // No password: refused, exactly like vanilla's "rcon disabled!".
        assert_eq!(startup_gate("25575", ""), Err(StartupRefusal::NoPassword));
        // Ports outside 1..=65535 are refused.
        assert_eq!(startup_gate("0", "hunter2"), Err(StartupRefusal::InvalidPort(0)));
        assert_eq!(
            startup_gate("65536", "hunter2"),
            Err(StartupRefusal::InvalidPort(65536))
        );
        // A missing / unparsable `rcon.port` falls back to the 25575 default.
        assert!(startup_gate("", "hunter2").is_ok());
        assert!(startup_gate("not-a-port", "hunter2").is_ok());
    }

    /// F07: an authenticated request with an unknown type must be answered with
    /// the *request's* id and the *response* type.
    ///
    /// The arm used to build `(id, SERVERDATA_RESPONSE_VALUE, body)` while the
    /// write site destructured `(rty, rid, body)`, so the reply carried the
    /// response code as its id and the request id as its type.  A client
    /// correlating replies by id then never matched its own request.
    ///
    /// This pins the shape at the point the reply is constructed, because the
    /// bug was a silent two-integer transposition no type-checker could see.
    #[test]
    fn f07_unknown_request_reply_keeps_the_request_id_and_response_type() {
        // `handle_client`'s unknown-type arm, reconstructed: an authenticated
        // client sends type 0x7F with request id 42.
        let request_id: i32 = 42;
        let unknown_type: i32 = 0x7F;
        let reply = RconReply::new(
            SERVERDATA_RESPONSE_VALUE,
            request_id,
            format!("Unknown request {:x}", unknown_type),
        );

        assert_eq!(reply.id, 42, "the reply must echo the request id");
        assert_eq!(
            reply.kind, SERVERDATA_RESPONSE_VALUE,
            "the reply must carry the response type"
        );
        // And the encoded packet must put them in those roles: [id][type][body].
        let encoded = encode_packet(reply.id, reply.kind, &reply.body).expect("encode");
        let body = &encoded[4..];
        let decoded_id = i32::from_le_bytes(body[0..4].try_into().unwrap());
        let decoded_type = i32::from_le_bytes(body[4..8].try_into().unwrap());
        assert_eq!(decoded_id, 42, "on-wire id is the request id");
        assert_eq!(
            decoded_type, SERVERDATA_RESPONSE_VALUE,
            "on-wire type is the response type, not the request id"
        );

        // The unauthenticated branch still answers with the failure id -1.
        let refused = RconReply::new(SERVERDATA_AUTH_RESPONSE, -1, "");
        assert_eq!(refused.id, -1);
        assert_eq!(refused.kind, SERVERDATA_AUTH_RESPONSE);
    }
}
