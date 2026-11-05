//! L5-507 chat-signature protocol surface (decompiled server-26.3.jar).
//!
//! The signed-chat wire is a chain of codecs; this module replicates the
//! *byte-level framing* exactly, and leaves ECDSA signature verification as
//! the bounded boundary (the crypto itself is not part of the protocol sync):
//!
//! * `RemoteChatSession.Data` (the player_info_update INITIALIZE_CHAT payload,
//!   Action id 1) = [UUID][varint64 INSTANT expiresAt][byteArray≤512 key][
//!   byteArray≤4096 keySignature].
//! * `player_chat` (id 61) = [varint globalIndex][UUID sender][varint
//!   index][optional 256B MessageSignature][SignedMessageBody.Packed][
//!   optional unsigned Component-JSON][FilterMask][ChatType.Bound]. The last
//!   two are registry/dispatch codecs and are carried here as opaque blobs.
//! * `SignedMessageBody.Packed` = [string≤256 content][varint64 INSTANT
//!   timeStamp][varint64 salt][LastSeenMessages.Packed].
//! * `LastSeenMessages.Packed` = [varint n≤20][n × MessageSignature.Packed].
//! * `MessageSignature` = a fixed 256-byte ECDSA-SHA256 signature.
//! * `MessageSignature.Packed` = [varint id+1]; if id+1==0 a full 256B
//!   signature follows, otherwise the varint is a 1-based reference into the
//!   preceding full signatures (FULL_SIGNATURE id == -1 ↔ varint 0).
//! * `ByteBufCodecs.byteArray(n)` = [varint length][length bytes]; `INSTANT`
//!   = varint64 epoch seconds; `PUBLIC_KEY` = byteArray(512).

use crate::protocol::{read_varint, read_varint64, write_varint};

fn write_varlong(buf: &mut Vec<u8>, v: i64) {
    let mut bits = v as u64;
    loop {
        let byte = (bits & 0x7F) as u8;
        bits >>= 7;
        if bits == 0 {
            buf.push(byte);
            break;
        }
        buf.push(byte | 0x80);
    }
}

fn write_byte_array(buf: &mut Vec<u8>, bytes: &[u8]) {
    write_varint(buf, bytes.len() as u32);
    buf.extend_from_slice(bytes);
}
fn read_byte_array(buf: &[u8], off: &mut usize) -> Vec<u8> {
    let len = read_varint(buf, off) as usize;
    let out = buf[*off..*off + len].to_vec();
    *off += len;
    out
}
fn write_uuid(buf: &mut Vec<u8>, msb: u64, lsb: u64) {
    buf.extend_from_slice(&msb.to_be_bytes());
    buf.extend_from_slice(&lsb.to_be_bytes());
}
fn read_uuid(buf: &[u8], off: &mut usize) -> (u64, u64) {
    let msb = u64::from_be_bytes(buf[*off..*off + 8].try_into().unwrap());
    *off += 8;
    let lsb = u64::from_be_bytes(buf[*off..*off + 8].try_into().unwrap());
    *off += 8;
    (msb, lsb)
}
fn write_string(buf: &mut Vec<u8>, s: &str) {
    let b = s.as_bytes();
    write_varint(buf, b.len() as u32);
    buf.extend_from_slice(b);
}
fn read_string(buf: &[u8], off: &mut usize) -> String {
    let len = read_varint(buf, off) as usize;
    let s = String::from_utf8_lossy(&buf[*off..*off + len]).into_owned();
    *off += len;
    s
}
fn read_u8(buf: &[u8], off: &mut usize) -> u8 {
    let v = buf[*off];
    *off += 1;
    v
}

// ---------------------------------------------------------------------------
// RemoteChatSession.Data
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct ChatSessionData {
    pub session_id: (u64, u64),
    /// ProfilePublicKey.Data.expiresAt — epoch seconds (ByteBufCodecs.INSTANT).
    pub expires_at: i64,
    /// RSA/EC public key DER (byteArray ≤ 512).
    pub key: Vec<u8>,
    /// Signature of the key (byteArray ≤ 4096).
    pub key_signature: Vec<u8>,
}

pub fn encode_chat_session(d: &ChatSessionData) -> Vec<u8> {
    let mut out = Vec::new();
    write_uuid(&mut out, d.session_id.0, d.session_id.1);
    write_varlong(&mut out, d.expires_at);
    write_byte_array(&mut out, &d.key);
    write_byte_array(&mut out, &d.key_signature);
    out
}

pub fn decode_chat_session(buf: &[u8], off: &mut usize) -> ChatSessionData {
    let session_id = read_uuid(buf, off);
    let expires_at = read_varint64(buf, off) as i64;
    let key = read_byte_array(buf, off);
    let key_signature = read_byte_array(buf, off);
    ChatSessionData { session_id, expires_at, key, key_signature }
}

// ---------------------------------------------------------------------------
// SignedMessageBody.Packed
// ---------------------------------------------------------------------------

/// A single last-seen reference: either a full 256-byte signature (id -1) or
/// a 1-based reference into the list of full signatures seen so far.
#[derive(Debug, Clone, PartialEq)]
pub enum LastSeenEntry {
    /// Full signature (wire varint 0).
    Full([u8; 256]),
    /// Reference id 1..=19 (wire varint id+1).
    Ref(u32),
}

#[derive(Debug, Clone, PartialEq)]
pub struct SignedBodyPacked {
    pub content: String,
    /// timeStamp — epoch seconds.
    pub time_stamp: i64,
    pub salt: i64,
    pub last_seen: Vec<LastSeenEntry>,
}

pub fn encode_last_seen(buf: &mut Vec<u8>, e: &LastSeenEntry) {
    match e {
        LastSeenEntry::Full(sig) => {
            write_varint(buf, 0); // varint 0 == id -1 == full signature follows
            buf.extend_from_slice(sig);
        }
        LastSeenEntry::Ref(id) => write_varint(buf, *id + 1),
    }
}

pub fn read_last_seen(buf: &[u8], off: &mut usize) -> LastSeenEntry {
    let v = read_varint(buf, off);
    if v == 0 {
        let mut sig = [0u8; 256];
        sig.copy_from_slice(&buf[*off..*off + 256]);
        *off += 256;
        LastSeenEntry::Full(sig)
    } else {
        LastSeenEntry::Ref(v - 1)
    }
}

pub fn encode_signed_body(buf: &mut Vec<u8>, b: &SignedBodyPacked) {
    write_string(buf, &b.content);
    write_varlong(buf, b.time_stamp);
    write_varlong(buf, b.salt);
    write_varint(buf, b.last_seen.len() as u32);
    for e in &b.last_seen {
        encode_last_seen(buf, e);
    }
}

pub fn read_signed_body(buf: &[u8], off: &mut usize) -> SignedBodyPacked {
    let content = read_string(buf, off);
    let time_stamp = read_varint64(buf, off) as i64;
    let salt = read_varint64(buf, off) as i64;
    let n = read_varint(buf, off) as usize;
    let mut last_seen = Vec::with_capacity(n);
    for _ in 0..n {
        last_seen.push(read_last_seen(buf, off));
    }
    SignedBodyPacked { content, time_stamp, salt, last_seen }
}

// ---------------------------------------------------------------------------
// player_chat framing
// ---------------------------------------------------------------------------

/// The full player_chat packet. `unsigned_content` is the optional plain
/// component JSON (present when the server sent an unsigned message); when it
/// is None the message is signed and only the packed body + signature apply.
/// `filter_mask_and_chat_type` is the opaque trailing blob (FilterMask
/// dispatch + ChatType.Bound registry/component codec).
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerChatPacket {
    pub global_index: u32,
    pub sender: (u64, u64),
    pub index: u32,
    /// The 256-byte message signature, or None for an unsigned message.
    pub signature: Option<[u8; 256]>,
    pub body: SignedBodyPacked,
    /// Plain component JSON when the message is unsigned.
    pub unsigned_content: Option<String>,
    /// Opaque trailing bytes: FilterMask + ChatType.Bound.
    pub filter_mask_and_chat_type: Vec<u8>,
}

pub fn encode_player_chat(p: &PlayerChatPacket) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, p.global_index);
    write_uuid(&mut out, p.sender.0, p.sender.1);
    write_varint(&mut out, p.index);
    // optional MessageSignature (ByteBufCodecs::optional over a 256-byte body)
    out.push(p.signature.is_some() as u8);
    if let Some(sig) = p.signature {
        out.extend_from_slice(sig.as_slice());
    }
    encode_signed_body(&mut out, &p.body);
    // optional unsigned component JSON
    out.push(p.unsigned_content.is_some() as u8);
    if let Some(c) = &p.unsigned_content {
        write_string(&mut out, c);
    }
    out.extend_from_slice(&p.filter_mask_and_chat_type);
    out
}

pub fn decode_player_chat(buf: &[u8], off: &mut usize, trailing_len: usize) -> PlayerChatPacket {
    let global_index = read_varint(buf, off);
    let sender = read_uuid(buf, off);
    let index = read_varint(buf, off);
    let signature = if read_u8(buf, off) != 0 {
        let mut sig = [0u8; 256];
        sig.copy_from_slice(&buf[*off..*off + 256]);
        *off += 256;
        Some(sig)
    } else {
        None
    };
    let body = read_signed_body(buf, off);
    let unsigned_content = if read_u8(buf, off) != 0 {
        Some(read_string(buf, off))
    } else {
        None
    };
    let trailing = buf[*off..*off + trailing_len].to_vec();
    *off += trailing_len;
    PlayerChatPacket { global_index, sender, index, signature, body, unsigned_content, filter_mask_and_chat_type: trailing }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_session_round_trip() {
        let key = vec![0x30u8, 0x82, 0x01, 0x0a, 0x02, 0x03];
        let sig: Vec<u8> = (0..64).map(|i| i as u8).collect();
        let d = ChatSessionData { session_id: (0x1111111111111111, 0x2222222222222222), expires_at: 1_900_000_000, key: key.clone(), key_signature: sig.clone() };
        let buf = encode_chat_session(&d);
        let mut off = 0;
        let out = decode_chat_session(&buf, &mut off);
        assert_eq!(out, d);
        assert_eq!(off, buf.len());
    }

    #[test]
    fn last_seen_wire_encoding() {
        // full signature → varint 0 + 256 bytes
        let mut buf = Vec::new();
        encode_last_seen(&mut buf, &LastSeenEntry::Full([7u8; 256]));
        assert_eq!(buf[0], 0);
        assert_eq!(buf.len(), 1 + 256);
        // reference id 3 → varint 4
        buf.clear();
        encode_last_seen(&mut buf, &LastSeenEntry::Ref(3));
        assert_eq!(buf, vec![4u8]);
        let mut off = 0;
        assert_eq!(read_last_seen(&buf, &mut off), LastSeenEntry::Ref(3));
    }

    #[test]
    fn signed_body_round_trip() {
        let sig1 = [1u8; 256];
        let body = SignedBodyPacked {
            content: "hello world".into(),
            time_stamp: 1_800_000_000,
            salt: 0xdeadbeef,
            last_seen: vec![LastSeenEntry::Full(sig1), LastSeenEntry::Ref(1)],
        };
        let mut buf = Vec::new();
        encode_signed_body(&mut buf, &body);
        let mut off = 0;
        let out = read_signed_body(&buf, &mut off);
        assert_eq!(out, body);
        assert_eq!(off, buf.len());
    }

    #[test]
    fn player_chat_unsigned_round_trip() {
        let trailing = vec![0u8, 0x07, 0x04, 0x7b, 0x22u8]; // opaque FilterMask+ChatType.Bound
        let p = PlayerChatPacket {
            global_index: 5,
            sender: (0xA, 0xB),
            index: 2,
            signature: None,
            body: SignedBodyPacked { content: "hi".into(), time_stamp: 123, salt: 456, last_seen: vec![] },
            unsigned_content: Some(r#"{"text":"hi"}"#.into()),
            filter_mask_and_chat_type: trailing.clone(),
        };
        let buf = encode_player_chat(&p);
        let mut off = 0;
        let out = decode_player_chat(&buf, &mut off, trailing.len());
        assert_eq!(out, p);
        assert_eq!(off, buf.len());
    }

    #[test]
    fn player_chat_signed_round_trip() {
        let trailing = vec![1u8, 2u8, 3u8];
        let p = PlayerChatPacket {
            global_index: 9,
            sender: (0x1, 0x2),
            index: 0,
            signature: Some([9u8; 256]),
            body: SignedBodyPacked { content: "signed msg".into(), time_stamp: 999, salt: 1, last_seen: vec![LastSeenEntry::Full([5u8; 256])] },
            unsigned_content: None,
            filter_mask_and_chat_type: trailing.clone(),
        };
        let buf = encode_player_chat(&p);
        let mut off = 0;
        let out = decode_player_chat(&buf, &mut off, trailing.len());
        assert_eq!(out, p);
        assert_eq!(off, buf.len());
    }
}
