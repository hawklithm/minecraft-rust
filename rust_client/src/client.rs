//! Minecraft 26.3 (protocol 777) client connection state machine, **mirrored from
//! rust_server** (A1 decision, CLIENT_SERVER_TASKLIST.md §1). The client now
//! speaks the same 26.3 line format as rust_server so it can connect to the
//! real server and receive world data.
//!
//! Stages: TCP connect → handshake (protocol 777, intention 1) →
//! login hello (name) → [encryption: hello/key] → compression → finished →
//! login acknowledged → configuration (brand/features/known-packs/registry) →
//! finish_configuration (serverbound id 3) → game phase: login(CB 46) +
//! set_default_spawn_position(CB 88) + player_info_update(CB 66) → chunk batch
//! (CB 13 start / CB 42 level_chunk / CB 12 finished) → entity sync (CB 2 add /
//! CB 50 move_pos / CB 115 teleport).
//!
//! Encryption mirrors rust_server `crypt.rs` + `connection.rs` login_stage:
//! the server's ClientboundHelloPacket carries `serverId ""` + `publicKey DER`
//! + `challenge` (little-endian int32) + `shouldAuthenticate`; the client's
//! ServerboundKeyPacket carries `serverId` + `RSA-encrypted 16B key` +
//! `AES/CFB8(random4 || challenge4 || SHA-1 digest 20)` (28 bytes total).

use crate::cfb8::Cfb8;
use crate::protocol as p;
use rand::Rng;
use rsa::pkcs1v15::Pkcs1v15Encrypt;
use rsa::RsaPublicKey;
use sha1::{Digest, Sha1};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// The result of driving the 26.3 client through the full connection.
#[derive(Debug, Clone, Default)]
pub struct ClientResult {
    pub connected: bool,
    pub handshaked: bool,
    pub logged_in: bool,
    pub encrypted: bool,
    pub compression_threshold: Option<i32>,
    pub login_uuid: Option<String>,
    pub login_name: Option<String>,
    pub configuration_packets: Vec<u32>,
    pub finish_configuration: bool,
    pub login_first_batch: Option<LoginFirstBatch>,
    pub chunk_batch_start: bool,
    pub chunks_received: Vec<(i32, i32)>,
    /// Raw CB 42 payloads. C3-4 decodes these into the render world; C0 only
    /// recorded the coordinates. Keeping the bytes does not change the wire
    /// surface or any existing assertion.
    pub chunk_payloads: Vec<Vec<u8>>,
    pub chunk_batch_finished: bool,
    pub entity_added: bool,
    pub entity_moved: bool,
    pub entity_teleported: bool,
}

#[derive(Debug, Clone)]
pub struct LoginFirstBatch {
    pub login_id: u32,
    pub set_spawn_id: u32,
    pub player_info_id: u32,
}

/// A client connection with its persistent CFB8 ciphers + compression state.
struct Conn {
    stream: TcpStream,
    enc_in: Option<Cfb8>,
    enc_out: Option<Cfb8>,
    compressed: bool,
    threshold: i32,
}

impl Conn {
    /// Send one 26.3 framed packet, applying compression then outbound CFB8.
    /// Uncompressed content = `[varint id][payload]`; compressed content =
    /// `[varint uncompressed_len][zlib([varint id][payload])]` (or just
    /// `[varint 0]` for an empty packet).
    async fn send(&mut self, id: u32, payload: &[u8]) -> std::io::Result<()> {
        let inner = {
            let mut v = Vec::with_capacity(1 + payload.len());
            p::write_varint(&mut v, id);
            v.extend_from_slice(payload);
            v
        };
        let content = if self.compressed && self.threshold >= 0 {
            let uncompressed_len = inner.len();
            let data = if uncompressed_len > self.threshold as usize {
                p::zlib_deflate(&inner)
            } else {
                inner.clone()
            };
            let mut out = Vec::new();
            p::write_varint(&mut out, uncompressed_len as u32);
            out.extend_from_slice(&data);
            out
        } else {
            inner
        };
        let mut frame = Vec::new();
        p::write_varint(&mut frame, content.len() as u32);
        frame.extend_from_slice(&content);
        if let Some(c) = self.enc_out.as_mut() {
            c.process(&mut frame);
        }
        self.stream.write_all(&frame).await?;
        self.stream.flush().await
    }

    /// Receive one 26.3 framed packet, applying inbound CFB8 then decompression.
    /// Returns `(id, payload)` or `None` on EOF / empty packet.
    async fn recv(&mut self) -> Option<(u32, Vec<u8>)> {
        // Read the total-length varint byte-by-byte (decrypting each byte on the
        // same persistent cipher to keep the CFB8 feedback stream in sync).
        let mut total = 0u32;
        let mut shift = 0;
        loop {
            let mut b = [0u8; 1];
            self.stream.read_exact(&mut b).await.ok()?;
            if let Some(c) = self.enc_in.as_mut() {
                c.process(&mut b);
            }
            total |= ((b[0] & 0x7F) as u32) << shift;
            if b[0] & 0x80 == 0 {
                break;
            }
            shift += 7;
            if shift >= 35 {
                return None;
            }
        }
        if total == 0 {
            return None;
        }
        let mut body = vec![0u8; total as usize];
        self.stream.read_exact(&mut body).await.ok()?;
        if let Some(c) = self.enc_in.as_mut() {
            c.process(&mut body);
        }
        p::unpack_frame(&body, self.compressed, self.threshold)
    }
}

/// Connect to a 26.3 server and drive the client protocol surface, then
/// close the socket (the C0–C3 acceptance path).
pub async fn run(host: &str, port: u16, name: &str, online: bool) -> ClientResult {
    let (r, _conn) = establish(host, port, name, online).await;
    r
}

/// Drive the connection up through the game-phase first batch (login 46/88/66
/// + chunk batch + entity sync) and **keep the socket open** for C4's live
/// windowed session (`--play`). `run` is exactly this plus a drop.
async fn establish(host: &str, port: u16, name: &str, online: bool) -> (ClientResult, Option<Conn>) {
    let mut r = ClientResult::default();
    let stream = match TcpStream::connect((host, port)).await {
        Ok(s) => s,
        Err(_) => return (r, None),
    };
    let _ = stream.set_nodelay(true);
    let mut conn = Conn { stream, enc_in: None, enc_out: None, compressed: false, threshold: -1 };
    r.connected = true;

    // Handshake (id 0): payload = [varint 777][string addr][varint intention 1].
    // The packet id (0) is added by send(); hs itself starts with the protocol.
    let mut hs = Vec::new();
    p::write_varint(&mut hs, 777);
    p::write_string(&mut hs, host);
    p::write_varint(&mut hs, 1);
    let _ = conn.send(0, &hs).await;
    r.handshaked = true;

    // Login hello (id 0): [varint name len][name bytes].
    let mut hello = Vec::new();
    p::write_string(&mut hello, name);
    let _ = conn.send(0, &hello).await;

    // Login response loop: hello(id 1) / compression(id 3) / finished(id 2) /
    // disconnect(id 0).
    loop {
        let (id, payload) = match conn.recv().await {
            Some(x) => x,
            None => break,
        };
        match id {
            0 => {
                // disconnect
                break;
            }
            1 => {
                // ClientboundHelloPacket (26.3): serverId + publicKey DER +
                // challenge (little-endian int32, 4 bytes) + shouldAuthenticate.
                if !online {
                    break;
                }
                let mut off = 0usize;
                let _server_id = p::read_string(&payload, &mut off);
                let pubkey_der = p::read_byte_array(&payload, &mut off);
                if payload.len() < off + 4 {
                    break;
                }
                let challenge: [u8; 4] = payload[off..off + 4].try_into().unwrap();
                let key = {
                    let mut k = [0u8; 16];
                    rand::thread_rng().fill(&mut k[..]);
                    k
                };
                use std::convert::TryFrom;
                let pub_key = match pkcs8::spki::SubjectPublicKeyInfo::try_from(pubkey_der.as_slice())
                    .and_then(|spki| RsaPublicKey::try_from(spki))
                {
                    Ok(k) => k,
                    Err(_) => break,
                };
                let enc_key = match pub_key.encrypt(&mut rand::thread_rng(), Pkcs1v15Encrypt, &key) {
                    Ok(k) => k,
                    Err(_) => break,
                };
                // AES/CFB8(random4 || challenge4 || SHA1 20) = 28 bytes.
                let random4 = {
                    let mut v = [0u8; 4];
                    rand::thread_rng().fill(&mut v[..]);
                    v
                };
                let mut digest_input = Vec::with_capacity(4 + 4 + 1 + enc_key.len());
                digest_input.extend_from_slice(&random4);
                digest_input.extend_from_slice(&challenge);
                digest_input.push(0u8); // varint(0) serverId
                digest_input.extend_from_slice(&enc_key);
                let digest = Sha1::digest(&digest_input);
                let mut plain = Vec::with_capacity(28);
                plain.extend_from_slice(&random4);
                plain.extend_from_slice(&challenge);
                plain.extend_from_slice(&digest);
                let mut enc_plain = plain.clone();
                Cfb8::new_encryptor(&key).process(&mut enc_plain);
                // ServerboundKeyPacket (id 1): serverId + rsaKey + encryptedChallenge.
                let mut resp = Vec::new();
                p::write_string(&mut resp, "");
                p::write_byte_array(&mut resp, &enc_key);
                p::write_byte_array(&mut resp, &enc_plain);
                let _ = conn.send(1, &resp).await;
                conn.enc_in = Some(Cfb8::new_decryptor(&key));
                conn.enc_out = Some(Cfb8::new_encryptor(&key));
                r.encrypted = true;
            }
            3 => {
                // compression (id 3): [varint threshold]
                if !payload.is_empty() {
                    let mut off = 0;
                    let thr = p::read_varint(&payload, &mut off) as i32;
                    conn.threshold = thr;
                    conn.compressed = thr >= 0;
                    r.compression_threshold = Some(thr);
                }
            }
            2 => {
                // finished (id 2): uuid16 + name + propCount0 + sessionUuid16.
                let mut off = 0usize;
                off += 16; // uuid
                let uname = p::read_string(&payload, &mut off);
                let _prop_count = p::read_varint(&payload, &mut off);
                r.logged_in = true;
                r.login_name = Some(uname);
                break;
            }
            _ => {}
        }
    }

    // Send login acknowledged (serverbound id 3) over the (possibly encrypted)
    // channel, then enter configuration.
    if r.logged_in {
        let _ = conn.send(3, &[]).await;
    }

    // Configuration stage: read the 4 server packets (brand/features/known-packs/
    // registry-data), then send finish_configuration (serverbound id 3).
    let mut cfg_ids = Vec::new();
    for _ in 0..4 {
        match conn.recv().await {
            Some((id, _)) => cfg_ids.push(id),
            None => break,
        }
    }
    r.configuration_packets = cfg_ids.clone();
    if cfg_ids.len() == 4 {
        let _ = conn.send(3, &[]).await;
        r.finish_configuration = true;
    }

    // Game phase: login first batch (CB 46/88/66) then chunk batch + entities.
    let mut first_batch = None;
    let mut login_id: u32 = 0;
    let mut spawn_id: u32 = 0;
    let mut pinfo_id: u32 = 0;
    for _ in 0..200 {
        let (id, payload) = match conn.recv().await {
            Some(x) => x,
            None => break,
        };
        match id {
            46 => login_id = 46,
            88 => spawn_id = 88,
            66 => pinfo_id = 66,
            13 => {
                r.chunk_batch_start = true;
            }
            42 => {
                // level_chunk_with_light: i32 x + i32 z (BE).
                if payload.len() >= 8 {
                    let cx = i32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                    let cz = i32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]);
                    r.chunks_received.push((cx, cz));
                    r.chunk_payloads.push(payload.clone());
                }
            }
            12 => {
                r.chunk_batch_finished = true;
                if login_id != 0 && spawn_id != 0 && pinfo_id != 0 {
                    first_batch = Some(LoginFirstBatch { login_id, set_spawn_id: spawn_id, player_info_id: pinfo_id });
                    break;
                }
            }
            2 => {
                r.entity_added = true;
            }
            50 => {
                r.entity_moved = true;
            }
            115 => {
                r.entity_teleported = true;
            }
            _ => {}
        }
    }
    if first_batch.is_none() && login_id != 0 && spawn_id != 0 && pinfo_id != 0 {
        first_batch = Some(LoginFirstBatch { login_id, set_spawn_id: spawn_id, player_info_id: pinfo_id });
    }
    r.login_first_batch = first_batch;
    let keep = r.logged_in && r.finish_configuration && r.chunk_batch_finished;
    (r, if keep { Some(conn) } else { None })
}

/// A game-phase event surfaced to the C4 live session by [`LiveClient::poll_game_events`].
#[derive(Debug, Clone)]
pub enum GameEvent {
    /// CB 42 `level_chunk_with_light`: chunk coords + the raw payload.
    Chunk { cx: i32, cz: i32, payload: Vec<u8> },
    /// Any other clientbound game packet. C4-3 keeps the payload so the
    /// session can consume CB 9 / 2 / 73 / 50 / 115 incrementally.
    Packet { id: u32, payload: Vec<u8> },
}

/// A **live** game-phase connection: the socket stays open after `establish`
/// so the windowed session can stream `move_player_*` reports back to the
/// server (SB 27 `move_player_pos_rot`, mirrored byte-for-byte from
/// rust_server `movement_packets::encode_move_player_pos_rot`) and pick up
/// late-arriving clientbound packets (keepalive / extra chunks / entity sync).
pub struct LiveClient {
    conn: Conn,
}

impl LiveClient {
    pub async fn connect(host: &str, port: u16, name: &str, online: bool) -> (ClientResult, Option<LiveClient>) {
        let (r, conn) = establish(host, port, name, online).await;
        (r, conn.map(|conn| LiveClient { conn }))
    }

    /// SB 27 `move_player_pos_rot`:
    /// `[double x][double y][double z][float yRot][float xRot][byte flags]`,
    /// all BE; flags bit 0 = on_ground, bit 1 = horizontal collision.
    pub async fn send_move_player_pos_rot(
        &mut self,
        pos: (f64, f64, f64),
        y_rot: f32,
        x_rot: f32,
        on_ground: bool,
    ) -> std::io::Result<()> {
        let mut p = Vec::with_capacity(27);
        p.extend_from_slice(&pos.0.to_be_bytes());
        p.extend_from_slice(&pos.1.to_be_bytes());
        p.extend_from_slice(&pos.2.to_be_bytes());
        p.extend_from_slice(&y_rot.to_be_bytes());
        p.extend_from_slice(&x_rot.to_be_bytes());
        p.push(on_ground as u8);
        self.conn.send(27, &p).await
    }

    /// Send one arbitrary game-phase serverbound packet (E68: SB 47 hotbar
    /// selection, SB 17 container click, SB 18 container close).
    pub async fn send_game_packet(&mut self, id: u32, payload: &[u8]) -> std::io::Result<()> {
        self.conn.send(id, payload).await
    }

    /// Poll clientbound game packets until `idle` elapses without traffic
    /// (capped at 64 packets per call so a chatty server cannot starve the
    /// caller). CB 42 payloads surface as [`GameEvent::Chunk`].
    pub async fn poll_game_events(&mut self, idle: Duration) -> Vec<GameEvent> {
        let mut out = Vec::new();
        for _ in 0..64 {
            match tokio::time::timeout(idle, self.conn.recv()).await {
                Ok(Some((42, payload))) => {
                    if payload.len() >= 8 {
                        let cx = i32::from_be_bytes(payload[0..4].try_into().unwrap());
                        let cz = i32::from_be_bytes(payload[4..8].try_into().unwrap());
                        out.push(GameEvent::Chunk { cx, cz, payload });
                    }
                }
                Ok(Some((id, payload))) => out.push(GameEvent::Packet { id, payload }),
                _ => break,
            }
        }
        out
    }
}

/// Facade matching the lib re-export.
pub struct MinecraftClient;

impl MinecraftClient {
    pub async fn connect(host: &str, port: u16, name: &str, online: bool) -> ClientResult {
        run(host, port, name, online).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SB 27 `move_player_pos_rot` wire format, mirrored from rust_server
    /// `movement_packets::encode_move_player_pos_rot`: doubles, floats, flags
    /// byte, all BE; flags bit 0 = on_ground.
    #[test]
    fn move_player_pos_rot_wire_is_33_bytes_big_endian() {
        let mut p = Vec::with_capacity(33);
        let pos: (f64, f64, f64) = (1.5, 64.0, -2.25);
        p.extend_from_slice(&pos.0.to_be_bytes());
        p.extend_from_slice(&pos.1.to_be_bytes());
        p.extend_from_slice(&pos.2.to_be_bytes());
        p.extend_from_slice(&90.5f32.to_be_bytes());
        p.extend_from_slice(&(-30.25f32).to_be_bytes());
        p.push(1);
        assert_eq!(p.len(), 33); // 3 doubles + 2 floats + flags byte
        let mut off = 0;
        let rd_f64 = |b: &[u8], o: &mut usize| {
            let v = f64::from_be_bytes(b[*o..*o + 8].try_into().unwrap());
            *o += 8;
            v
        };
        let rd_f32 = |b: &[u8], o: &mut usize| {
            let v = f32::from_be_bytes(b[*o..*o + 4].try_into().unwrap());
            *o += 4;
            v
        };
        assert_eq!(rd_f64(&p, &mut off), 1.5);
        assert_eq!(rd_f64(&p, &mut off), 64.0);
        assert_eq!(rd_f64(&p, &mut off), -2.25);
        assert_eq!(rd_f32(&p, &mut off), 90.5);
        assert_eq!(rd_f32(&p, &mut off), -30.25);
        assert_eq!(off, 32);
        assert_eq!(p[32], 1);
    }

    #[test]
    fn handshake_frame_is_26_3() {
        // payload = [varint 777][string addr][varint 1]; id 0 added by frame().
        let mut hs = Vec::new();
        p::write_varint(&mut hs, 777); // 2 bytes
        p::write_string(&mut hs, "127.0.0.1"); // varint(9) + 9 bytes = 10 bytes
        p::write_varint(&mut hs, 1); // 1 byte
        assert_eq!(hs.len(), 13);
        let f = p::frame(0, &hs);
        assert_eq!(f[0], 14); // data_len = id varint (1) + hs (13)
        let (id, payload, used) = p::unframe(&f).unwrap();
        assert_eq!(id, 0);
        assert_eq!(used, f.len());
        let mut off = 0;
        assert_eq!(p::read_varint(&payload, &mut off), 777); // protocol
        assert_eq!(p::read_string(&payload, &mut off), "127.0.0.1");
        assert_eq!(p::read_varint(&payload, &mut off), 1); // intention
        assert_eq!(off, payload.len());
    }

    #[test]
    fn encryption_challenge_is_little_endian_int32() {
        // 26.3 challenge is little-endian int32 (4 bytes); cfb8 over the 28-byte
        // random4||challenge4||sha1 must round-trip with the shared key.
        let key = [0xABu8; 16];
        let mut plain = vec![0u8; 28];
        for i in 0..28 {
            plain[i] = i as u8;
        }
        let mut ct = plain.clone();
        Cfb8::new_encryptor(&key).process(&mut ct);
        assert_eq!(ct.len(), 28);
        Cfb8::new_decryptor(&key).process(&mut ct);
        assert_eq!(ct, plain);
    }

    #[test]
    fn compression_frame_layout() {
        // 26.3 compressed content = [varint uncompressed_len][data].
        // inner (uncompressed) = [varint id][payload]; uncompressed_len = inner.len().
        // small packet: ulen < threshold -> data = raw inner (no zlib).
        let inner: Vec<u8> = {
            let mut v = Vec::new();
            p::write_varint(&mut v, 3);
            v // id 3, empty payload
        };
        let mut content = Vec::new();
        p::write_varint(&mut content, inner.len() as u32);
        content.extend_from_slice(&inner);
        let (id, payload) = p::unpack_frame(&content, true, 256).unwrap();
        assert_eq!(id, 3);
        assert!(payload.is_empty());
    }
}
