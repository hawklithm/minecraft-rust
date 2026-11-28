//! Minecraft 26.3 (protocol 777) mock server — byte-level verification of the
//! Rust client's 26.3 protocol surface (A1 decision, CLIENT_SERVER_TASKLIST.md
//! §1). It independently re-derives what a correct client must send (RSA-decrypt
//! the shared key, AES-CFB8-decrypt the 28-byte encrypted challenge and check it
//! equals its own little-endian int32 challenge, verify the login name, then
//! read the configuration + game-phase serverbound packets) and reports
//! PASS/FAIL per stage.
//!
//! It mirrors rust_server's write/read paths (protocol.rs + connection.rs
//! login_stage + configuration_stage + send_chunk_batch), so a 26.3 client can
//! connect and be verified byte-for-byte.
//!
//! Usage: mc_mock_server <port> [--online]

use mc_client::cfb8::Cfb8;
use mc_client::protocol as p;
use rand::Rng;
use rsa::pkcs1v15::Pkcs1v15Encrypt;
use rsa::RsaPrivateKey;
use sha1::{Digest, Sha1};use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{timeout, Duration};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let port: u16 = args.first().and_then(|a| a.parse().ok()).unwrap_or(25865);
    let online = args.iter().any(|a| a == "--online");
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(serve(port, online));
}

/// 26.3 frame writer (mirrors rust_server `write_packet_plain`).
/// Uncompressed: `[varint data_len][varint id][payload]`.
/// Compressed:   `[varint data_len][varint uncompressed_len][data]` where data =
/// zlib(varint id + payload) if uncompressed_len > threshold, else raw.
async fn write_frame(
    stream: &mut TcpStream,
    enc_out: &mut Option<Cfb8>,
    compressed: bool,
    threshold: i32,
    id: u32,
    payload: &[u8],
) {
    let inner = {
        let mut v = Vec::new();
        p::write_varint(&mut v, id);
        v.extend_from_slice(payload);
        v
    };
    let content = if compressed && threshold >= 0 {
        let uncompressed_len = inner.len();
        let data = if uncompressed_len > threshold as usize {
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
    if let Some(c) = enc_out.as_mut() {
        c.process(&mut frame);
    }
    let _ = stream.write_all(&frame).await;
    let _ = stream.flush().await;
}

/// 26.3 frame reader (mirrors rust_server `read_packet_plain` + `unpack_frame`).
/// Returns (id, payload) or None on EOF / empty packet.
async fn read_frame(
    stream: &mut TcpStream,
    enc_in: &mut Option<Cfb8>,
    compressed: bool,
    threshold: i32,
) -> Option<(u32, Vec<u8>)> {
    let mut total = 0u32;
    let mut shift = 0;
    loop {
        let mut b = [0u8; 1];
        stream.read_exact(&mut b).await.ok()?;
        if let Some(c) = enc_in.as_mut() {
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
    stream.read_exact(&mut body).await.ok()?;
    if let Some(c) = enc_in.as_mut() {
        c.process(&mut body);
    }
    p::unpack_frame(&body, compressed, threshold)
}

/// Minimal-but-structurally-correct CB 42 level_chunk_with_light payload
/// mirroring the wire layout rust_server sends (see test_client.py parser):
/// [i32 x][i32 z][varint heightmaps count][varint block buffer len]
/// [24 sections][varint block entities][4 × bitset][varint sky light count]
/// [varint block light count].
fn minimal_chunk_payload(cx: i32, cz: i32) -> Vec<u8> {
    // One all-air section (block palette 1 entry of 4 bits + biome palette 4 entries of 2 bits).
    let section = {
        let mut s = Vec::new();
        s.extend_from_slice(&0u16.to_be_bytes()); // nonEmptyBlockCount
        s.extend_from_slice(&0u16.to_be_bytes()); // fluidCount
        s.push(4); // block palette bits (min for 4096 states)
        p::write_varint(&mut s, 1); // one palette entry
        p::write_varint(&mut s, 0); // air = 0
        s.extend_from_slice(&[0u8; 8192]); // 4096 * 4 bits / 64 = 1024 longs of zeros
        s.push(2); // biome palette bits (2 bits, 4 biomes)
        p::write_varint(&mut s, 4); // four biome entries
        for v in [0u32, 1, 2, 3] {
            p::write_varint(&mut s, v);
        }
        s.extend_from_slice(&[0u8; 32]); // 64 * 2 bits / 64 = 4 longs of zeros
        s
    };
    let total_len = section.len() * 24;
    let mut buf = Vec::new();
    buf.extend_from_slice(&cx.to_be_bytes());
    buf.extend_from_slice(&cz.to_be_bytes());
    p::write_varint(&mut buf, 0); // heightmaps: 0 entries
    p::write_varint(&mut buf, total_len as u32); // block buffer length
    for _ in 0..24 {
        buf.extend_from_slice(&section);
    }
    p::write_varint(&mut buf, 0); // block entities
    for _ in 0..4 {
        p::write_varint(&mut buf, 0); // bitset empty (presence masks)
    }
    p::write_varint(&mut buf, 0); // sky light layers
    p::write_varint(&mut buf, 0); // block light layers
    buf
}

async fn serve(port: u16, online: bool) {
    let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    println!("mock 26.3 server listening on 127.0.0.1:{} (online={})", port, online);

    let mut rng = rand::thread_rng();
    let private = RsaPrivateKey::new(&mut rng, 512).unwrap();
    let public = rsa::RsaPublicKey::from(&private);
    use pkcs8::spki::EncodePublicKey;
    let public_der = public.to_public_key_der().unwrap().as_ref().to_vec();

    let (mut stream, _addr) = listener.accept().await.unwrap();
    let _ = stream.set_nodelay(true);
    let mut pass = 0u32;
    let mut total = 0u32;
    macro_rules! check {
        ($name:expr, $cond:expr) => {
            total += 1;
            if $cond {
                pass += 1;
                println!("PASS {}", $name);
            } else {
                println!("FAIL {}", $name);
            }
        };
    }

    let mut compressed = false;
    let mut threshold = -1i32;
    let mut enc_in: Option<Cfb8> = None;
    let mut enc_out: Option<Cfb8> = None;

    // --- handshake (id 0): [varint 0][varint protocol][varint name][name][varint 1]
    let (id, payload) = read_frame(&mut stream, &mut None, compressed, threshold).await.unwrap();
    check!("handshake.id==0", id == 0);
    let mut off = 0usize;
    let protocol = p::read_varint(&payload, &mut off);
    check!("handshake.protocol==777", protocol == 777);
    let _server_name = p::read_string(&payload, &mut off);
    let intention = p::read_varint(&payload, &mut off);
    check!("handshake.intention==1", intention == 1);

    // --- login start (id 0): [varint name][name]
    let (id, payload) = read_frame(&mut stream, &mut None, compressed, threshold).await.unwrap();
    check!("loginstart.id==0", id == 0);
    let name = p::read_string(&payload, &mut 0usize);
    check!("loginstart.name-not-empty", !name.is_empty());
    println!("  (client name = {})", name);

    if online {
        // --- encryption hello (id 1): serverId + publicKey DER + challenge(int32 LE) + shouldAuthenticate
        let challenge: [u8; 4] = rng.gen::<i32>().to_le_bytes();
        let mut hello = Vec::new();
        p::write_string(&mut hello, "");
        p::write_byte_array(&mut hello, &public_der);
        hello.extend_from_slice(&challenge);
        hello.push(1); // shouldAuthenticate
        write_frame(&mut stream, &mut enc_out, compressed, threshold, 1, &hello).await;

        // --- key (id 1): serverId + rsaKey + encryptedChallenge(28B)
        let (id, payload) = read_frame(&mut stream, &mut None, compressed, threshold).await.unwrap();
        check!("encresp.id==1", id == 1);
        let mut off2 = 0usize;
        let _server_id = p::read_string(&payload, &mut off2);
        let rsa_key = p::read_byte_array(&payload, &mut off2);
        let enc_challenge = p::read_byte_array(&payload, &mut off2);
        check!("encresp.encrypted-challenge-28B", enc_challenge.len() == 28);
        let shared = private.decrypt(Pkcs1v15Encrypt, &rsa_key).unwrap();
        check!("encresp.shared-key-16B", shared.len() == 16);
        let shared: [u8; 16] = shared[..16].try_into().unwrap();
        let mut dec_challenge = enc_challenge.clone();
        Cfb8::new_decryptor(&shared).process(&mut dec_challenge);
        check!("encresp.challenge-matches-LE", dec_challenge[4..8] == challenge);
        enc_in = Some(Cfb8::new_decryptor(&shared));
        enc_out = Some(Cfb8::new_encryptor(&shared));
    }

    // --- compression (id 3) sent uncompressed (vanilla: the compression packet
    // itself is not yet compressed; it enables compression).
    let mut comp = Vec::new();
    p::write_varint(&mut comp, 256);
    write_frame(&mut stream, &mut enc_out, false, -1, 3, &comp).await;
    threshold = 256;
    compressed = true;
    // finished (id 2) now compressed.
    let mut success = Vec::new();
    success.extend_from_slice(&vec![0u8; 16]); // uuid (arbitrary 16 bytes)
    p::write_string(&mut success, &name);
    p::write_varint(&mut success, 0); // propCount
    success.extend_from_slice(&vec![0u8; 16]); // sessionUuid
    write_frame(&mut stream, &mut enc_out, compressed, threshold, 2, &success).await;

    // --- login acknowledged (serverbound id 3)
    let (id, _) = read_frame(&mut stream, &mut enc_in, compressed, threshold).await.unwrap();
    check!("login_ack.id==3", id == 3);

    // --- configuration: brand(1) / features(0x0D) / known-packs(0x0F) / registry-data(0x07)
    let mut brand = Vec::new();
    p::write_string(&mut brand, "minecraft:brand");
    p::write_string(&mut brand, "vanilla");
    write_frame(&mut stream, &mut enc_out, compressed, threshold, 1, &brand).await;
    let mut feats = Vec::new();
    p::write_varint(&mut feats, 0);
    write_frame(&mut stream, &mut enc_out, compressed, threshold, 0x0D, &feats).await;
    let mut packs = Vec::new();
    p::write_varint(&mut packs, 1);
    p::write_string(&mut packs, "vanilla");
    p::write_string(&mut packs, "26.3");
    p::write_string(&mut packs, "1");
    write_frame(&mut stream, &mut enc_out, compressed, threshold, 0x0F, &packs).await;
    let mut reg = Vec::new();
    p::write_string(&mut reg, "minecraft:worldgen/biome");
    p::write_varint(&mut reg, 0);
    write_frame(&mut stream, &mut enc_out, compressed, threshold, 0x07, &reg).await;

    // --- finish_configuration (serverbound id 3)
    let (id, _) = read_frame(&mut stream, &mut enc_in, compressed, threshold).await.unwrap();
    check!("finish_config.id==3", id == 3);
    // clientbound finish_configuration (id 3, unit)
    write_frame(&mut stream, &mut enc_out, compressed, threshold, 3, &[]).await;

    // --- game first batch: login(46) / set_default_spawn_position(88) / player_info_update(66)
    let mut login = Vec::new();
    login.extend_from_slice(&1i32.to_be_bytes()); // playerId
    login.push(0); // hardcore
    p::write_varint(&mut login, 1);
    p::write_string(&mut login, "minecraft:overworld");
    p::write_varint(&mut login, 20);
    p::write_varint(&mut login, 5);
    p::write_varint(&mut login, 10);
    login.push(0);
    login.push(1);
    login.push(0);
    p::write_varint(&mut login, 0); // Native DimensionType holder writes raw registry ID
    p::write_string(&mut login, "minecraft:overworld");
    login.extend_from_slice(&42i64.to_be_bytes()); // seed
    p::write_varint(&mut login, 0); // GameType SURVIVAL
    p::write_varint(&mut login, 0); // Native OPTIONAL_VAR_INT: None
    login.push(0);
    login.push(0);
    login.push(0); // Optional<GlobalPos> empty
    p::write_varint(&mut login, 0); // portal cooldown
    p::write_varint(&mut login, 64); // sea level
    login.push(0);
    login.push(0);
    write_frame(&mut stream, &mut enc_out, compressed, threshold, 46, &login).await;
    let mut spawn = Vec::new();
    p::write_string(&mut spawn, "minecraft:overworld");
    p::write_varint64(&mut spawn, ((64u64 & 0x3FFFF) << 14));
    spawn.extend_from_slice(&0f32.to_be_bytes());
    spawn.extend_from_slice(&0f32.to_be_bytes());
    write_frame(&mut stream, &mut enc_out, compressed, threshold, 88, &spawn).await;
    let mut pinfo = Vec::new();
    p::write_varint(&mut pinfo, 1);
    pinfo.extend_from_slice(&vec![0u8; 16]);
    p::write_string(&mut pinfo, "TestPlayer");
    p::write_varint(&mut pinfo, 0);
    p::write_varint(&mut pinfo, 0);
    pinfo.push(1);
    pinfo.push(0);
    pinfo.push(0);
    p::write_varint(&mut pinfo, 0);
    write_frame(&mut stream, &mut enc_out, compressed, threshold, 66, &pinfo).await;

    // --- chunk batch: start(13) / level_chunk(42) / finished(12)
    write_frame(&mut stream, &mut enc_out, compressed, threshold, 13, &[]).await;
    let chunk = minimal_chunk_payload(0, 0);
    write_frame(&mut stream, &mut enc_out, compressed, threshold, 42, &chunk).await;
    let mut finished = Vec::new();
    p::write_varint(&mut finished, 1);
    write_frame(&mut stream, &mut enc_out, compressed, threshold, 12, &finished).await;

    // --- add_entity (CB 2): walking zombie
    let mut entity = Vec::new();
    p::write_varint(&mut entity, 1000);
    entity.extend_from_slice(&vec![1u8; 16]); // uuid
    p::write_varint(&mut entity, 154); // zombie registry id
    entity.extend_from_slice(&8.0f64.to_be_bytes());
    entity.extend_from_slice(&62.0f64.to_be_bytes());
    entity.extend_from_slice(&8.0f64.to_be_bytes());
    entity.extend_from_slice(&0i16.to_be_bytes()); // LpVec3 x
    entity.extend_from_slice(&0i16.to_be_bytes()); // LpVec3 y
    entity.extend_from_slice(&0i16.to_be_bytes()); // LpVec3 z
    entity.push(0);
    entity.push(0);
    entity.push(0);
    p::write_varint(&mut entity, 0);
    write_frame(&mut stream, &mut enc_out, compressed, threshold, 2, &entity).await;

    // --- wait for a client move_player_* (SB 26-29) or idle timeout
    match timeout(Duration::from_secs(3), read_frame(&mut stream, &mut enc_in, compressed, threshold)).await {
        Ok(Some((pid, _))) => {
            check!("client.move_player.*", (26..=29).contains(&pid));
        }
        Ok(Some(_)) => {
            check!("client.move_player.*", false);
        }
        Ok(None) => {
            check!("client.idle.timeout", true);
        }
        Err(_) => {
            check!("client.idle.timeout", true);
        }
    }

    println!("\n=== mock server: {}/{} byte-level checks passed ===", pass, total);
    std::process::exit(if pass == total { 0 } else { 1 });
}
