//! Minecraft 1.7.10 (Eldaria) client connection state machine, replicated 1:1 from
//! `NetHandlerPlayClient` / `NetworkManager` / `CryptManager` / `CustomPacketHandler`
//! (see work/CLIENT_FINDINGS.md).
//!
//! Stages: TCP connect -> C00Handshake -> C00PacketLoginStart -> [encryption] ->
//! [compression] -> S02PacketLoginSuccess -> play (S01PacketJoinGame, keepalive) ->
//! Eldaria "EldariaClient" REGISTER custom payload.

use crate::cfb8::Cfb8;
use crate::protocol as p;
use rand::Rng;
use rsa::pkcs1v15::Pkcs1v15Encrypt;
use rsa::RsaPublicKey;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

#[derive(Debug, Clone)]
pub struct ClientResult {
    pub connected: bool,
    pub handshaked: bool,
    pub logged_in: bool,
    pub encrypted: bool,
    pub compression_threshold: Option<i32>,
    pub login_success_uuid: Option<String>,
    pub login_success_name: Option<String>,
    pub join_game: Option<JoinGame>,
    pub keepalive_ack: bool,
    pub eldaria_registered: bool,
}

#[derive(Debug, Clone)]
pub struct JoinGame {
    pub gamemode: i32,
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

const ELDARIA_CHANNEL: &str = "EldariaClient";

/// A client connection with its persistent ciphers + compression state.
struct Conn {
    stream: TcpStream,
    enc_in: Option<Cfb8>,
    enc_out: Option<Cfb8>,
    compressed: bool,
    threshold: i32,
}

impl Conn {
    /// Send one framed packet, applying compression then outbound CFB8.
    /// Uncompressed content = `[id][payload]`. Compressed content =
    /// `varint(uncompressed_len) + zlib([id][payload])` (or just `varint(0)`).
    async fn send(&mut self, id: u8, payload: &[u8]) -> std::io::Result<()> {
        let mut content = Vec::new();
        if self.compressed && self.threshold >= 0 {
            let ulen = 1 + payload.len(); // id + payload
            p::write_varint(&mut content, ulen as u32);
            if ulen > 0 {
                let mut framed = vec![id];
                framed.extend_from_slice(payload);
                content.extend_from_slice(&p::zlib_deflate(&framed));
            }
        } else {
            content.push(id);
            content.extend_from_slice(payload);
        }
        let mut frame = p::prepend_len(&content);
        if let Some(c) = self.enc_out.as_mut() {
            c.process(&mut frame);
        }
        self.stream.write_all(&frame).await?;
        self.stream.flush().await
    }

    /// Receive one framed packet, applying inbound CFB8 then decompression.
    /// After decryption the content is either `[id][payload]` (uncompressed) or
    /// `varint(uncompressed_len) + zlib([id][payload])` (compressed); the id is
    /// recovered only after decompression.
    async fn recv(&mut self) -> Option<(u8, Vec<u8>)> {
        let mut len = [0u8; 3];
        self.stream.read_exact(&mut len).await.ok()?;
        if let Some(c) = self.enc_in.as_mut() {
            c.process(&mut len);
        }
        let total = ((len[0] as usize) << 16) | ((len[1] as usize) << 8) | len[2] as usize;
        if total < 1 {
            return None;
        }
        let mut content = vec![0u8; total];
        self.stream.read_exact(&mut content).await.ok()?;
        if let Some(c) = self.enc_in.as_mut() {
            c.process(&mut content);
        }
        let content = if self.compressed && self.threshold >= 0 {
            let mut off = 0usize;
            let ulen = p::read_varint(&content, &mut off) as usize;
            if ulen > 0 {
                p::zlib_inflate(&content[off..]).ok()?
            } else {
                Vec::new()
            }
        } else {
            content
        };
        if content.is_empty() {
            return None;
        }
        let id = content[0];
        Some((id, content[1..].to_vec()))
    }
}

/// Connect to a 1.7.10 server and drive the client protocol surface.
pub async fn run(host: &str, port: u16, name: &str, online: bool) -> ClientResult {
    let mut r = ClientResult {
        connected: false,
        handshaked: false,
        logged_in: false,
        encrypted: false,
        compression_threshold: None,
        login_success_uuid: None,
        login_success_name: None,
        join_game: None,
        keepalive_ack: false,
        eldaria_registered: false,
    };
    let stream = match TcpStream::connect((host, port)).await {
        Ok(s) => s,
        Err(_) => return r,
    };
    let _ = stream.set_nodelay(true);
    let mut conn = Conn { stream, enc_in: None, enc_out: None, compressed: false, threshold: -1 };
    r.connected = true;

    // C00Handshake: varint(4) + oldstring(addr) + short(port BE) + varint(1)
    let mut hs = Vec::new();
    p::write_varint(&mut hs, 4);
    p::write_old_string(&mut hs, host);
    hs.extend_from_slice(&port.to_be_bytes());
    p::write_varint(&mut hs, 1);
    let _ = conn.send(0x00, &hs).await;
    r.handshaked = true;

    // C00PacketLoginStart: oldstring(name)
    let mut ls = Vec::new();
    p::write_old_string(&mut ls, name);
    let _ = conn.send(0x00, &ls).await;

    // login response loop: encryption (0x01) / compression (0x1B) / login success (0x02)
    loop {
        let (id, payload) = match conn.recv().await {
            Some(x) => x,
            None => break,
        };
        match id {
            0x01 => {
                if !online {
                    break;
                }
                let (_sid, o2) = p::read_old_string(&payload, 0);
                let mut off = o2;
                let pubkey_der = p::read_blob(&payload, &mut off);
                let verify = p::read_blob(&payload, &mut off); // 8 bytes
                let mut key = [0u8; 16];
                rand::thread_rng().fill(&mut key[..]);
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
                let mut enc_verify = verify.clone();
                Cfb8::new_encryptor(&key).process(&mut enc_verify);
                let mut resp = Vec::new();
                p::write_blob(&mut resp, &enc_key);
                p::write_blob(&mut resp, &enc_verify);
                let _ = conn.send(0x01, &resp).await;
                conn.enc_in = Some(Cfb8::new_decryptor(&key));
                conn.enc_out = Some(Cfb8::new_encryptor(&key));
                r.encrypted = true;
            }
            0x1B => {
                if payload.len() >= 2 {
                    let thr = i16::from_be_bytes([payload[0], payload[1]]) as i32;
                    conn.threshold = thr;
                    conn.compressed = thr >= 0;
                    r.compression_threshold = Some(thr);
                }
            }
            0x02 => {
                let (uuid, o2) = p::read_old_string(&payload, 0);
                let (uname, _) = p::read_old_string(&payload, o2);
                r.logged_in = true;
                r.login_success_uuid = Some(uuid);
                r.login_success_name = Some(uname);
                break;
            }
            _ => {}
        }
    }

    // play stage: S01PacketJoinGame (0x01) / S00PacketKeepAlive (0x00).
    // Record the join game but keep reading to also answer a keepalive, then stop.
    for _ in 0..60 {
        let (id, payload) = match conn.recv().await {
            Some(x) => x,
            None => break,
        };
        if id == 0x00 && payload.len() >= 4 {
            let ka = i32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
            let mut out = Vec::new();
            out.extend_from_slice(&ka.to_be_bytes());
            let _ = conn.send(0x00, &out).await;
            r.keepalive_ack = true;
            if r.join_game.is_some() {
                break; // got both join + keepalive
            }
        } else if id == 0x01 {
            let mut off = 0usize;
            let gamemode = p::read_varint(&payload, &mut off) as i32;
            let x = p::read_float(&payload, &mut off);
            let y = p::read_float(&payload, &mut off);
            let z = p::read_float(&payload, &mut off);
            r.join_game = Some(JoinGame { gamemode, x, y, z });
        }
    }

    // Eldaria REGISTER: C17PacketCustomPayload(0x17) oldstring(channel) + blob(payload)
    if r.logged_in {
        let mut reg = Vec::new();
        p::write_old_string(&mut reg, ELDARIA_CHANNEL);
        p::write_blob(&mut reg, b"REGISTER");
        let _ = conn.send(0x17, &reg).await;
        r.eldaria_registered = true;
    }
    r
}

/// Facade matching the lib re-export.
pub struct MinecraftClient;

impl MinecraftClient {
    pub async fn connect(host: &str, port: u16, name: &str, online: bool) -> ClientResult {
        run(host, port, name, online).await
    }
}
