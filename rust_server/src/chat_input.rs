//! Bounded offline chat wire path. Authenticated signatures are a separate session.
use crate::protocol as p;

#[derive(Debug, PartialEq, Eq)]
pub struct UnsignedChat {
    pub text: String,
    pub timestamp: i64,
    pub salt: i64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DecodeError { Invalid, SignedSessionRequired }

fn varint(buf: &[u8], off: &mut usize) -> Option<u32> {
    let mut value = 0;
    for shift in (0..35).step_by(7) {
        let b = *buf.get(*off)?;
        *off += 1;
        if shift == 28 && b & 0xf0 != 0 { return None; }
        value |= ((b & 0x7f) as u32) << shift;
        if b & 0x80 == 0 { return Some(value); }
    }
    None
}

fn checked(buf: &[u8]) -> Option<(UnsignedChat, bool)> {
        let mut off = 0;
        let size = varint(buf, &mut off)? as usize;
        if size > 256 * 3 { return None; }
        let raw = buf.get(off..off.checked_add(size)?)?;
        off += size;
        let text = std::str::from_utf8(raw).ok()?;
        if text.encode_utf16().count() > 256
            || text.chars().any(|c| c < ' ' || c == '\u{7f}' || c == '\u{a7}') {
            return None;
        }
        let timestamp = i64::from_be_bytes(buf.get(off..off + 8)?.try_into().ok()?);
        off += 8;
        let salt = i64::from_be_bytes(buf.get(off..off + 8)?.try_into().ok()?);
        off += 8;
        let signed = match *buf.get(off)? { 0 => false, 1 => true, _ => return None };
        off += 1;
        if signed { buf.get(off..off + 256)?; off += 256; }
        let seen_offset = varint(buf, &mut off)?;
        if seen_offset > i32::MAX as u32 { return None; }
        let acknowledged = buf.get(off..off + 3)?;
        off += 3;
        let checksum = *buf.get(off)?;
        off += 1;
        if off != buf.len() || acknowledged[2] & 0xf0 != 0 { return None; }
        // An unsigned session cannot acknowledge signatures it never received.
        let needs_signed_session = signed || seen_offset != 0
            || acknowledged != [0, 0, 0] || checksum != 0;
        // 26.3 passes packet.message() to SignedMessageBody unchanged.
        Some((UnsignedChat { text: text.to_owned(), timestamp, salt }, needs_signed_session))
}

pub fn decode(buf: &[u8]) -> Result<UnsignedChat, DecodeError> {
    let (message, signed) = checked(buf).ok_or(DecodeError::Invalid)?;
    if signed { return Err(DecodeError::SignedSessionRequired); }
    Ok(message)
}

/// Offline mode has no authenticated chat key. Accept the bounded message text
/// but discard signatures and last-seen claims; callers must forward it unsigned.
pub fn decode_offline(buf: &[u8]) -> Result<UnsignedChat, DecodeError> {
    checked(buf).map(|(message, _)| message).ok_or(DecodeError::Invalid)
}

pub struct Session {
    last_timestamp: Option<i64>,
    spam: u32,
    decay: std::time::Instant,
    pub next_index: u32,
}

impl Session {
    pub fn new() -> Self {
        Self { last_timestamp: None, spam: 0, decay: std::time::Instant::now(), next_index: 0 }
    }
    pub fn admit(&mut self, message: &UnsignedChat) -> Result<(), &'static str> {
        if self.last_timestamp.is_some_and(|last| message.timestamp < last) {
            return Err("Out-of-order chat message");
        }
        let ticks = (self.decay.elapsed().as_millis() / 50).min(u32::MAX as u128) as u32;
        self.decay += std::time::Duration::from_millis(ticks as u64 * 50);
        self.spam = self.spam.saturating_sub(ticks).saturating_add(20);
        if self.spam > 200 { return Err("Chat message rate exceeded"); }
        if self.next_index >= i32::MAX as u32 { return Err("Chat session exhausted"); }
        self.last_timestamp = Some(message.timestamp);
        Ok(())
    }
}

pub fn encode_player(global: u32, sender: [u8; 16], index: u32,
                     message: &UnsignedChat, name: &str) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_varint(&mut out, global);
    out.extend_from_slice(&sender);
    p::write_varint(&mut out, index);
    out.push(0); // no signature; never manufacture a signed identity
    p::write_string(&mut out, &message.text);
    out.extend_from_slice(&message.timestamp.to_be_bytes());
    out.extend_from_slice(&message.salt.to_be_bytes());
    out.push(0); // last-seen packed entries
    out.push(0); // unsigned component override absent
    out.push(0); // pass-through filter
    out.push(1); // official captured minecraft:chat holder id0 + 1
    out.extend_from_slice(&crate::game_packets_extra::text_component(name));
    out.push(0); // target absent
    out
}

/// Vanilla's offline chat decoder creates an unsigned link at index zero and
/// builds its body with the server's current timestamp, zero salt, and no
/// acknowledged signatures. The packet-level global index still advances.
pub fn encode_offline_player(global: u32, sender: [u8; 16], text: &str, name: &str) -> Vec<u8> {
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64;
    let message = UnsignedChat { text: text.to_owned(), timestamp, salt: 0 };
    encode_player(global, sender, 0, &message, name)
}

pub fn encode_announcement(message: &str, name: &str) -> Vec<u8> {
    let mut out = crate::game_packets_extra::text_component(message);
    out.push(5); // official captured minecraft:say_command holder id4 + 1
    out.extend_from_slice(&crate::game_packets_extra::text_component(name));
    out.push(0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> serde_json::Value {
        serde_json::from_str(include_str!("../tests/fixtures/chat_wire_26_3.json")).unwrap()
    }
    fn incoming(text: &str) -> Vec<u8> {
        let mut out = Vec::new(); p::write_string(&mut out, text);
        out.extend_from_slice(&[0; 22]); out
    }
    #[test]
    fn official_unsigned_chat_both_directions_and_say() {
        let v = fixture();
        let message = decode(&hex::decode(v["serverbound_chat"].as_str().unwrap()).unwrap()).unwrap();
        assert_eq!(message, UnsignedChat { text: v["text"].as_str().unwrap().into(), timestamp: 1800000123456, salt: 0x1122334455667788 });
        assert_eq!(encode_player(3, 0x10000000000000002u128.to_be_bytes(), 2, &message, "Alice"), hex::decode(v["player_chat"].as_str().unwrap()).unwrap());
        assert_eq!(encode_announcement(&message.text, "Server"), hex::decode(v["say"].as_str().unwrap()).unwrap());
    }
    #[test]
    fn truncation_overflow_invalid_utf8_and_trailing_bytes_are_rejected() {
        let valid = incoming("hello");
        for n in 0..valid.len() { assert_eq!(decode(&valid[..n]), Err(DecodeError::Invalid), "cut {n}"); }
        let mut trailing = valid.clone(); trailing.push(0);
        assert_eq!(decode(&trailing), Err(DecodeError::Invalid));
        assert_eq!(decode(&[0xff,0xff,0xff,0xff,0x7f]), Err(DecodeError::Invalid));
        let mut invalid = incoming("a"); invalid[1] = 0xff;
        assert_eq!(decode(&invalid), Err(DecodeError::Invalid));
        for text in ["hello\nworld", "\u{a7}red", "\0"] { assert_eq!(decode(&incoming(text)), Err(DecodeError::Invalid)); }
    }
    #[test]
    fn utf16_limits_and_signed_session_are_explicit() {
        assert!(decode(&incoming(&"a".repeat(256))).is_ok());
        assert!(decode(&incoming(&"🌍".repeat(128))).is_ok());
        assert_eq!(decode(&incoming(&"🌍".repeat(129))), Err(DecodeError::Invalid));
        let mut ack = incoming("hello"); let n = ack.len(); ack[n-4] = 1;
        assert_eq!(decode(&ack), Err(DecodeError::SignedSessionRequired));
        let spaces = "  a\u{a0}\u{a0}b\u{85}c  ";
        assert_eq!(decode(&incoming(spaces)).unwrap().text, spaces);
    }

    #[test]
    fn offline_mode_accepts_text_but_discards_unverified_signature_data() {
        let mut packet = incoming("offline marker");
        let signature_flag = packet.len() - 6;
        packet[signature_flag] = 1;
        packet.splice(signature_flag + 1..signature_flag + 1, vec![0; 256]);

        assert_eq!(decode(&packet), Err(DecodeError::SignedSessionRequired));
        assert_eq!(decode_offline(&packet).unwrap().text, "offline marker");
        assert_eq!(decode_offline(&packet[..packet.len() - 1]), Err(DecodeError::Invalid));
    }

    #[test]
    fn consecutive_offline_packets_keep_global_index_but_use_unsigned_link_zero() {
        fn fields(packet: &[u8], expected_global: u32, expected_text: &str) -> i64 {
            let mut off = 0;
            assert_eq!(p::read_varint(packet, &mut off), expected_global);
            assert_eq!(&packet[off..off + 16], &[0x42; 16]);
            off += 16;
            assert_eq!(p::read_varint(packet, &mut off), 0, "offline link index");
            assert_eq!(packet[off], 0, "unsigned signature absent"); off += 1;
            assert_eq!(p::read_string(packet, &mut off), expected_text);
            let timestamp = i64::from_be_bytes(packet[off..off + 8].try_into().unwrap()); off += 8;
            assert_eq!(i64::from_be_bytes(packet[off..off + 8].try_into().unwrap()), 0); off += 8;
            assert_eq!(packet[off], 0, "empty last-seen list");
            assert!(timestamp > 0);
            timestamp
        }
        let before = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
        let first = encode_offline_player(17, [0x42; 16], "first", "Alice");
        let second = encode_offline_player(18, [0x42; 16], "second", "Alice");
        let first_ts = fields(&first, 17, "first");
        let second_ts = fields(&second, 18, "second");
        let after = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
        assert!((before..=after).contains(&first_ts));
        assert!((before..=after).contains(&second_ts));
    }

    #[test]
    fn order_and_rate_are_session_scoped() {
        let mut session = Session::new();
        let mut msg = UnsignedChat { text: "ok".into(), timestamp: 10, salt: 0 };
        assert!(session.admit(&msg).is_ok()); msg.timestamp = 9;
        assert_eq!(session.admit(&msg), Err("Out-of-order chat message"));
        msg.timestamp = 10;
        for _ in 0..9 { assert!(session.admit(&msg).is_ok()); }
        assert_eq!(session.admit(&msg), Err("Chat message rate exceeded"));
        assert!(Session::new().admit(&msg).is_ok());
    }
}
