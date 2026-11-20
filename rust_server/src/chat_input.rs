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

pub fn decode(buf: &[u8]) -> Result<UnsignedChat, DecodeError> {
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
    let (message, signed) = checked(buf).ok_or(DecodeError::Invalid)?;
    if signed { return Err(DecodeError::SignedSessionRequired); }
    Ok(message)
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
