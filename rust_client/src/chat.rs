//! Minecraft 26.3 client chat and command packet encoding.

use crate::packet_ids::{SB_CHAT, SB_CHAT_COMMAND};

/// Encode a submitted chat line. Plain messages use the unsigned 26.3 chat
/// packet with an empty LastSeenMessages update; slash-prefixed input uses the
/// unsigned chat-command packet (without the leading slash).
pub fn encode_submission(
    input: &str,
    timestamp_millis: i64,
    salt: i64,
) -> Option<(u32, Vec<u8>)> {
    if input.trim().is_empty() || input.chars().count() > 256 {
        return None;
    }
    if let Some(command) = input.strip_prefix('/') {
        if command.is_empty() || command.chars().count() > 256 {
            return None;
        }
        let mut payload = Vec::with_capacity(command.len() + 5);
        write_string(&mut payload, command);
        return Some((SB_CHAT_COMMAND, payload));
    }

    let mut payload = Vec::with_capacity(input.len() + 36);
    write_string(&mut payload, input);
    payload.extend_from_slice(&timestamp_millis.to_be_bytes());
    payload.extend_from_slice(&salt.to_be_bytes());
    payload.push(0); // optional signature absent for an offline unsigned message
    payload.push(0); // LastSeenMessages.Update offset
    payload.extend_from_slice(&[0; 20]); // 20 acknowledged message bits
    payload.push(0); // LastSeenMessages.Update IGNORE_CHECKSUM
    Some((SB_CHAT, payload))
}

fn write_string(out: &mut Vec<u8>, value: &str) {
    crate::protocol::write_varint(out, value.len() as u32);
    out.extend_from_slice(value.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_varint(bytes: &[u8], offset: &mut usize) -> u32 {
        crate::protocol::read_varint(bytes, offset)
    }

    fn read_string(bytes: &[u8], offset: &mut usize) -> String {
        let len = read_varint(bytes, offset) as usize;
        let text = String::from_utf8(bytes[*offset..*offset + len].to_vec()).unwrap();
        *offset += len;
        text
    }

    #[test]
    fn plain_unicode_chat_matches_vanilla_26_3_unsigned_layout() {
        let text = "你好 Minecraft 🌱";
        let (packet, payload) = encode_submission(text, 1_800_000_123_456, 0x1122_3344_5566_7788).unwrap();
        assert_eq!(packet, SB_CHAT);
        let mut offset = 0;
        assert_eq!(read_string(&payload, &mut offset), text);
        assert_eq!(i64::from_be_bytes(payload[offset..offset + 8].try_into().unwrap()), 1_800_000_123_456);
        offset += 8;
        assert_eq!(i64::from_be_bytes(payload[offset..offset + 8].try_into().unwrap()), 0x1122_3344_5566_7788);
        offset += 8;
        assert_eq!(payload[offset], 0, "unsigned messages carry no signature");
        offset += 1;
        assert_eq!(read_varint(&payload, &mut offset), 0, "empty last-seen offset");
        assert_eq!(&payload[offset..offset + 20], &[0; 20]);
        offset += 20;
        assert_eq!(payload[offset], 0, "empty last-seen checksum");
        offset += 1;
        assert_eq!(offset, payload.len());
    }

    #[test]
    fn slash_command_uses_unsigned_command_packet_without_slash() {
        let (packet, payload) = encode_submission("/say 你好", 0, 0).unwrap();
        assert_eq!(packet, SB_CHAT_COMMAND);
        let mut offset = 0;
        assert_eq!(read_string(&payload, &mut offset), "say 你好");
        assert_eq!(offset, payload.len());
    }

    #[test]
    fn empty_and_overlong_chat_are_not_encoded() {
        assert!(encode_submission("   ", 0, 0).is_none());
        assert!(encode_submission("/", 0, 0).is_none());
        assert!(encode_submission(&"界".repeat(257), 0, 0).is_none());
    }
}
