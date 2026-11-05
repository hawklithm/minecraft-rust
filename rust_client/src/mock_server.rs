//! Minimal Minecraft 1.7.10 mock server used to verify the Rust client's
//! protocol surface byte-for-byte (see work/CLIENT_FINDINGS.md).
//!
//! It independently re-derives what a correct client must send (RSA-decrypt the
//! shared key, AES-CFB8-decrypt the verify token and check it equals its own
//! challenge, check framing/strings/blobs) and reports PASS/FAIL per stage.
//!
//! Usage: mc_mock_server <port> [--online]

use mc_client::cfb8::Cfb8;
use mc_client::protocol as p;
use rand::Rng;
use rsa::pkcs1v15::Pkcs1v15Encrypt;
use rsa::RsaPrivateKey;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let port: u16 = args.first().and_then(|a| a.parse().ok()).unwrap_or(25565);
    let online = args.iter().any(|a| a == "--online");
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(serve(port, online));
}

async fn serve(port: u16, online: bool) {
    let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    println!("mock 1.7.10 server listening on 127.0.0.1:{} (online={})", port, online);

    // RSA-512 key pair (server side)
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
    // --- read C00Handshake
    let (id, payload) = read_frame(&mut stream, &mut None, compressed, threshold).await.unwrap();
    check!("handshake.id==0x00", id == 0x00);
    let mut off = 0usize;
    let proto = p::read_varint(&payload, &mut off);
    check!("handshake.protocol==4", proto == 4);
    let (_addr_str, o2) = p::read_old_string(&payload, off);
    off = o2;
    let sport = u16::from_be_bytes([payload[off], payload[off + 1]]);
    off += 2;
    check!("handshake.port", sport == port);
    let next = p::read_varint(&payload, &mut off);
    check!("handshake.nextState==1", next == 1);

    // --- read C00PacketLoginStart
    let (id, payload) = read_frame(&mut stream, &mut None, compressed, threshold).await.unwrap();
    check!("loginstart.id==0x00", id == 0x00);
    let (name, _) = p::read_old_string(&payload, 0);
    check!("loginstart.name-not-empty", !name.is_empty());
    println!("  (client name = {})", name);

    let mut enc_in: Option<Cfb8> = None;
    let mut enc_out: Option<Cfb8> = None;

    if online {
        // --- S01PacketEncryptionRequest
        let mut server_id = "mockserver".to_string();
        let _ = &mut server_id;
        let mut challenge = [0u8; 8];
        rand::thread_rng().fill(&mut challenge[..]);
        let mut enc_req = Vec::new();
        p::write_old_string(&mut enc_req, &server_id);
        p::write_blob(&mut enc_req, &public_der);
        p::write_blob(&mut enc_req, &challenge);
        write_frame(&mut stream, &mut None, compressed, threshold, 0x01, &enc_req).await;

        // --- read C01PacketEncryptionResponse
        let (id, payload) = read_frame(&mut stream, &mut None, compressed, threshold).await.unwrap();
        check!("encresp.id==0x01", id == 0x01);
        let mut off = 0usize;
        let enc_key = p::read_blob(&payload, &mut off);
        let enc_verify = p::read_blob(&payload, &mut off);
        // RSA-decrypt the shared key
        let shared = private.decrypt(Pkcs1v15Encrypt, &enc_key).unwrap();
        check!("encresp.shared-key-16B", shared.len() == 16);
        let shared: [u8; 16] = shared[..16].try_into().unwrap();
        // AES-CFB8-decrypt the verify token; must equal our challenge
        let mut dec_verify = enc_verify.clone();
        Cfb8::new_decryptor(&shared).process(&mut dec_verify);
        check!("encresp.verify-matches-challenge", dec_verify == challenge);
        // switch to encrypted
        enc_in = Some(Cfb8::new_decryptor(&shared));
        enc_out = Some(Cfb8::new_encryptor(&shared));
    }

    // --- S27PacketCompress (threshold 256)
    let mut comp = Vec::new();
    comp.extend_from_slice(&256i16.to_be_bytes());
    write_frame(&mut stream, &mut enc_out, compressed, threshold, 0x1B, &comp).await;
    compressed = true;
    threshold = 256;

    // --- S02PacketLoginSuccess (uuid 36 + name)
    let uuid = "069a79f4-44e9-4726-a5be-fca90e38aaf5";
    let mut success = Vec::new();
    p::write_old_string(&mut success, uuid);
    p::write_old_string(&mut success, &name);
    write_frame(&mut stream, &mut enc_out, compressed, threshold, 0x02, &success).await;

    // --- S01PacketJoinGame (varint gamemode + float x y z)
    let mut join = Vec::new();
    p::write_varint(&mut join, 0); // survival
    p::write_float(&mut join, 128.0);
    p::write_float(&mut join, 64.0);
    p::write_float(&mut join, 128.0);
    write_frame(&mut stream, &mut enc_out, compressed, threshold, 0x01, &join).await;

    // --- S00PacketKeepAlive (int) then read C00PacketKeepAlive echo
    let ka: i32 = 0x12345678;
    let mut ka_out = Vec::new();
    ka_out.extend_from_slice(&ka.to_be_bytes());
    write_frame(&mut stream, &mut enc_out, compressed, threshold, 0x00, &ka_out).await;
    let (id, payload) = read_frame(&mut stream, &mut enc_in, compressed, threshold).await.unwrap();
    check!("keepalive.id==0x00", id == 0x00);
    let echo = i32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
    check!("keepalive.echo-matches", echo == ka);

    // --- read Eldaria REGISTER C17PacketCustomPayload (0x17)
    let (id, payload) = read_frame(&mut stream, &mut enc_in, compressed, threshold).await.unwrap();
    check!("eldaria.id==0x17", id == 0x17);
    let (channel, mut o2) = p::read_old_string(&payload, 0);
    check!("eldaria.channel==EldariaClient", channel == "EldariaClient");
    let blob = p::read_blob(&payload, &mut o2);
    check!("eldaria.payload==REGISTER", blob == b"REGISTER");

    println!("\n=== mock server: {}/{} byte-level checks passed ===", pass, total);
    std::process::exit(if pass == total { 0 } else { 1 });
}

/// Read one 1.7.10 frame (3-byte BE len + content), applying inbound CFB8 + decompression.
/// Content is `[id][payload]` when uncompressed, `varint(len)+zlib([id][payload])` when compressed.
async fn read_frame(
    stream: &mut TcpStream,
    enc_in: &mut Option<Cfb8>,
    compressed: bool,
    threshold: i32,
) -> Option<(u8, Vec<u8>)> {
    let mut len = [0u8; 3];
    stream.read_exact(&mut len).await.ok()?;
    if let Some(c) = enc_in.as_mut() {
        c.process(&mut len);
    }
    let total = ((len[0] as usize) << 16) | ((len[1] as usize) << 8) | len[2] as usize;
    if total < 1 {
        return None;
    }
    let mut content = vec![0u8; total];
    stream.read_exact(&mut content).await.ok()?;
    if let Some(c) = enc_in.as_mut() {
        c.process(&mut content);
    }
    let content = if compressed && threshold >= 0 {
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

/// Write one 1.7.10 frame, applying compression + outbound CFB8.
async fn write_frame(
    stream: &mut TcpStream,
    enc_out: &mut Option<Cfb8>,
    compressed: bool,
    threshold: i32,
    id: u8,
    payload: &[u8],
) {
    let mut content = Vec::new();
    if compressed && threshold >= 0 {
        let ulen = 1 + payload.len();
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
    if let Some(c) = enc_out.as_mut() {
        c.process(&mut frame);
    }
    let _ = stream.write_all(&frame).await;
    let _ = stream.flush().await;
}
