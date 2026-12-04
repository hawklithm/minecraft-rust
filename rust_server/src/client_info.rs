//! E92 / G1.6 + G1.10: `client_information` and command suggestions.
//!
//! Evidence (decompiled server-26.3.jar):
//!  - `ClientInformation.java` L88-102 (`read`/`write`):
//!    `[string language][byte viewDistance][varint ChatVisiblity][bool chatColors]
//!     [ubyte modelCustomisation][varint HumanoidArm][bool textFiltering]
//!     [bool allowsListing][varint ParticleStatus]`.
//!    The three enums use `ByteBufCodecs.idMapper` → varint ordinal
//!    (`HumanoidArm.java` L21).
//!  - `ServerboundCommandSuggestionPacket.createStreamCodec` L67-75:
//!    `[varint id][stringUtf8 command]`.
//!  - `ClientboundCommandSuggestionsPacket.STREAM_CODEC` L26-36:
//!    `[varint id][varint start][varint length][list<Entry>]`, and
//!    `Entry.STREAM_CODEC` L103-106 = `[string text][optional Component tooltip]`.
//!    An absent tooltip is the single byte `0` (`ByteBufCodecs.optional`).
//!
//! Both packets were previously swallowed by the "unknown serverbound" branch
//! (E78), which counts but never answers.  A vanilla 26.3 client sends
//! `client_information` right after login and asks for Tab completions while
//! typing a command — answering them is a T2 prerequisite.

use crate::commands::COMMANDS;
use crate::protocol as p;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientInformation {
    pub language: String,
    pub view_distance: i8,
    pub chat_visibility: u8,
    pub chat_colors: bool,
    pub model_customisation: u8,
    pub main_hand: u8,
    pub text_filtering_enabled: bool,
    pub allows_listing: bool,
    pub particle_status: u8,
}

impl Default for ClientInformation {
    fn default() -> Self {
        // ClientInformation.createDefault(): "en_us", 2, FULL(0), true, 0,
        // RIGHT, false, false, ALL(0). HumanoidArm.java L14-15: LEFT=0,
        // RIGHT=1 (idMapper uses that id, not a separate wire ordinal).
        ClientInformation {
            language: "en_us".to_string(),
            view_distance: 2,
            chat_visibility: 0,
            chat_colors: true,
            model_customisation: 0,
            main_hand: 1,
            text_filtering_enabled: false,
            allows_listing: false,
            particle_status: 0,
        }
    }
}

#[inline]
fn enough(buf: &[u8], off: usize, n: usize) -> bool {
    off.checked_add(n).map_or(false, |end| end <= buf.len())
}

#[inline]
fn byte(buf: &[u8], off: &mut usize) -> Option<u8> {
    if !enough(buf, *off, 1) { return None; }
    let v = buf[*off];
    *off += 1;
    Some(v)
}

/// Bounds-checked varint: `protocol::read_varint` panics on truncation, but
/// a malicious/partial client packet must never take the server down (T2).
#[inline]
fn varint(buf: &[u8], off: &mut usize) -> Option<u32> {
    let mut result = 0u32;
    let mut shift = 0u32;
    loop {
        let b = byte(buf, off)?;
        result |= ((b & 0x7f) as u32) << shift;
        if b & 0x80 == 0 { break; }
        shift += 7;
        if shift >= 35 { return None; }
    }
    Some(result)
}

/// Bounds-checked `readUtf(maxLength)` from Minecraft 26.3 `Utf8String.read`:
/// a VarInt byte length, strict UTF-8, and a UTF-16-unit limit (Java
/// `String.length()`), not a byte limit.  Netty replaces malformed input with
/// U+FFFD rather than throwing; Rust's `from_utf8_lossy` matches that behaviour
/// while still enforcing the encoded-length and decoded-length bounds.
#[inline]
fn read_string_checked_max(buf: &[u8], off: &mut usize, max_length: usize) -> Option<String> {
    let len = varint(buf, off)? as usize;
    // ByteBufUtil.utf8MaxBytes(maxLength) is 3 * maxLength for normal UTF-16
    // units.  Reject oversized encoded buffers before looking at the payload.
    if len > max_length.saturating_mul(3) || !enough(buf, *off, len) {
        return None;
    }
    let s = String::from_utf8_lossy(&buf[*off..*off + len]).into_owned();
    *off += len;
    if s.encode_utf16().count() > max_length {
        return None;
    }
    Some(s)
}

#[inline]
fn read_string_checked(buf: &[u8], off: &mut usize) -> Option<String> {
    read_string_checked_max(buf, off, 32767)
}

/// Decode SB 14 `client_information`. Malformed/truncated packets return
/// `None` so the connection can keep going instead of panicking (T2).
pub fn decode_client_information(buf: &[u8]) -> Option<ClientInformation> {
    let mut off = 0usize;
    let language = read_string_checked_max(buf, &mut off, 16)?; // readUtf(16)
    let view_distance = byte(buf, &mut off)? as i8;
    // ChatVisiblity.STREAM_CODEC uses ByIdMap.continuous(..., WRAP).
    let chat_visibility = (varint(buf, &mut off)? as i32).rem_euclid(3) as u8;
    let chat_colors = byte(buf, &mut off)? != 0;
    let model_customisation = byte(buf, &mut off)?;
    // HumanoidArm.STREAM_CODEC uses ByIdMap.continuous(..., ZERO): any id
    // outside 0..1 is LEFT (0), not a truncated invalid value.
    let arm_id = varint(buf, &mut off)?;
    let main_hand = if arm_id == 1 { 1 } else { 0 };
    let text_filtering_enabled = byte(buf, &mut off)? != 0;
    let allows_listing = byte(buf, &mut off)? != 0;
    // ParticleStatus.STREAM_CODEC uses ByIdMap.continuous(..., WRAP).
    let particle_status = (varint(buf, &mut off)? as i32).rem_euclid(3) as u8;
    // `PacketDecoder#decode` throws when bytes remain after the packet codec.
    if off != buf.len() {
        return None;
    }
    Some(ClientInformation {
        language, view_distance, chat_visibility, chat_colors,
        model_customisation, main_hand, text_filtering_enabled,
        allows_listing, particle_status,
    })
}

/// Encode the same layout (used by the unit tests and the offline T2 probe).
pub fn encode_client_information(i: &ClientInformation) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_string(&mut out, &i.language);
    out.push(i.view_distance as u8);
    p::write_varint(&mut out, i.chat_visibility as u32);
    out.push(i.chat_colors as u8);
    out.push(i.model_customisation);
    p::write_varint(&mut out, i.main_hand as u32);
    out.push(i.text_filtering_enabled as u8);
    out.push(i.allows_listing as u8);
    p::write_varint(&mut out, i.particle_status as u32);
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSuggestionRequest {
    pub id: i32,
    pub command: String,
}

/// Decode SB 15 `command_suggestion` = `[varint id][string command]`.
pub fn decode_command_suggestion(buf: &[u8]) -> Option<CommandSuggestionRequest> {
    let mut off = 0usize;
    let id = varint(buf, &mut off)? as i32;
    let command = read_string_checked(buf, &mut off)?;
    if off != buf.len() {
        return None;
    }
    Some(CommandSuggestionRequest { id, command })
}

/// Build the `(start, length, suggestions)` triple for a typed command.
///
/// Vanilla asks for completions of the **last whitespace-separated token**;
/// `start`/`length` are UTF-16 code-unit offsets, matching Brigadier.
/// Root command names come from the real 26.3 registry (`commands_data.rs`,
/// 87 roots), so this is evidence-driven rather than a hardcoded list.
pub fn suggestions_for(command: &str) -> (usize, usize, Vec<String>) {
    let (start, token) = match command.rfind(char::is_whitespace) {
        Some(i) => (i + 1, &command[i + 1..]),
        None => (0usize, command),
    };
    let (token_start, bare) = if token.starts_with('/') {
        (start + 1, &token[1..])
    } else {
        (start, token)
    };
    let mut names: Vec<String> = COMMANDS
        .iter()
        .map(|c| c.name)
        .filter(|name| name.starts_with(bare))
        .take(64)
        .map(str::to_string)
        .collect();
    names.sort();
    (command[..token_start].encode_utf16().count(), bare.encode_utf16().count(), names)
}

/// Encode CB 15 `command_suggestions` with no tooltips.
pub fn encode_command_suggestions(
    id: i32,
    start: usize,
    length: usize,
    suggestions: &[String],
) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_varint(&mut out, id as u32);
    p::write_varint(&mut out, start as u32);
    p::write_varint(&mut out, length as u32);
    p::write_varint(&mut out, suggestions.len() as u32);
    for text in suggestions {
        p::write_string(&mut out, text);
        out.push(0); // Optional<Component> tooltip = empty
    }
    out
}

/// Decode CB 15 (unit tests + offline probes).
pub fn decode_command_suggestions(
    buf: &[u8],
) -> Option<(i32, i32, i32, Vec<(String, Option<String>)>)> {
    let mut off = 0usize;
    let id = varint(buf, &mut off)? as i32;
    let start = varint(buf, &mut off)? as i32;
    let length = varint(buf, &mut off)? as i32;
    let count = varint(buf, &mut off)? as usize;
    // Each Entry is at least two bytes: a one-byte UTF-8 string length and the
    // optional-tooltip presence byte.  Reject declared counts the payload
    // cannot support before allocating or looping (ByteBufCodecs.list must not
    // become a remote allocation/loop amplifier).
    if count > usize::MAX / 2 || count.saturating_mul(2) > buf.len().saturating_sub(off) {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let text = read_string_checked(buf, &mut off)?;
        let present = byte(buf, &mut off)? != 0;
        // A present tooltip is a serialized Component (NBT), not a string.
        // Our encoder never emits one; mark it as present without
        // mis-parsing the following bytes.
        let tooltip = if present { Some(String::new()) } else { None };
        out.push((text, tooltip));
    }
    if off != buf.len() {
        return None;
    }
    Some((id, start, length, out))
}

// ---- E93 / G1.7: in-game chat commands -------------------------------------

/// Decode SB 7 `chat_command` = `[stringUtf8 command]`
/// (`ServerboundChatCommandPacket.write` L45-47).
pub fn decode_chat_command(buf: &[u8]) -> Option<String> {
    let mut off = 0usize;
    let command = read_string_checked_max(buf, &mut off, 256)?; // stringUtf8(256)
    if off != buf.len() {
        return None;
    }
    Some(command)
}

#[inline]
fn read_java_utf_checked(buf: &[u8], off: &mut usize) -> Option<String> {
    if !enough(buf, *off, 2) { return None; }
    let len = u16::from_be_bytes([buf[*off], buf[*off + 1]]) as usize;
    *off += 2;
    if !enough(buf, *off, len) { return None; }
    let s = String::from_utf8_lossy(&buf[*off..*off + len]).into_owned();
    *off += len;
    Some(s)
}

/// Encode CB 124 `system_chat` = `[Component][bool overlay]`.
///
/// `ClientboundSystemChatPacket.STREAM_CODEC` L18-24 uses
/// `ComponentSerialization.TRUSTED_STREAM_CODEC`; that codec is
/// `Codec.either(Codec.STRING, ...)`, so the shortest legal Component is a
/// plain NBT `TAG_String` (no root name) rather than a compound.
/// `FriendlyByteBuf.writeNbt` writes `[type id][payload]` — exactly what
/// `nbt::to_bytes_unnamed` does for compounds.
pub fn encode_system_chat(text: &str, overlay: bool) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(crate::nbt::TAG_STRING);
    crate::nbt::write_java_utf(&mut out, text);
    out.push(overlay as u8);
    out
}

/// Decode CB 124 (unit tests + offline probes).
pub fn decode_system_chat(buf: &[u8]) -> Option<(String, bool)> {
    let mut off = 0usize;
    if byte(buf, &mut off)? != crate::nbt::TAG_STRING {
        return None;
    }
    let text = read_java_utf_checked(buf, &mut off)?;
    let overlay = byte(buf, &mut off)? != 0;
    // `PacketDecoder#decode` throws when bytes remain after the codec.
    if off != buf.len() {
        return None;
    }
    Some((text, overlay))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_information_round_trip_with_vanilla_layout() {
        let info = ClientInformation {
            language: "zh_cn".into(), view_distance: 12, chat_visibility: 2,
            chat_colors: false, model_customisation: 0x7f, main_hand: 0,
            text_filtering_enabled: true, allows_listing: true, particle_status: 1,
        };
        let wire = encode_client_information(&info);
        // string(5+1) + byte + varint + bool + ubyte + varint + 2 bools + varint
        assert_eq!(wire.len(), 6 + 1 + 1 + 1 + 1 + 1 + 2 + 1);
        assert_eq!(decode_client_information(&wire), Some(info));
    }

    #[test]
    fn default_client_information_decodes() {
        let d = ClientInformation::default();
        assert_eq!(decode_client_information(&encode_client_information(&d)), Some(d));
    }

    #[test]
    fn e349_read_utf_enforces_java_utf16_length_and_bounded_encoded_length() {
        // "你好" is two Java UTF-16 units but six UTF-8 bytes: a byte-length
        // limit of 2 would wrongly reject it.
        let mut info = ClientInformation::default();
        info.language = "你好".into();
        let wire = encode_client_information(&info);
        assert_eq!(decode_client_information(&wire), Some(info));

        // Seventeen Java units exceed readUtf(16) by one, even though the
        // encoded byte length is below utf8MaxBytes(16) for BMP non-ASCII.
        let mut over = ClientInformation::default();
        over.language = "一二三四五六七八九十一二三四五六七".into();
        let wire = encode_client_information(&over);
        assert_eq!(decode_client_information(&wire), None);

        // A declared length larger than utf8MaxBytes(maxLength) is rejected
        // before the payload is consumed.
        let lang: Vec<u8> = vec![49, 0, 0]; // Java readUtf(16): 3*16 = 48 max
        assert_eq!(decode_client_information(&lang), None);

        // chat_command uses stringUtf8(256); 257 UTF-16 units are rejected.
        let mut command = Vec::new();
        p::write_string(&mut command, &"你".repeat(257));
        assert_eq!(decode_chat_command(&command), None);

        // Malformed UTF-8 is replaced, as Netty's ByteBuf.toString(UTF_8),
        // but a wrong encoded-length prefix still cannot read past the slice.
        assert!(decode_chat_command(&[1, 0xff]).is_some());
        assert_eq!(decode_chat_command(&[2, 0xff]), None);
    }

    #[test]
    fn e355_client_information_enum_ids_match_native_id_map_strategy() {
        let mut buf = Vec::new();
        p::write_string(&mut buf, "en_us");
        buf.push(8); // view distance
        p::write_varint(&mut buf, 5); // ChatVisiblity WRAP: 5 % 3 = 2
        buf.push(1); // chat colors
        buf.push(0); // model customisation
        p::write_varint(&mut buf, 259); // HumanoidArm ZERO: LEFT (0)
        buf.push(0);
        buf.push(0);
        p::write_varint(&mut buf, 4); // ParticleStatus WRAP: 4 % 3 = 1
        let info = decode_client_information(&buf).unwrap();
        assert_eq!(info.chat_visibility, 2);
        assert_eq!(info.main_hand, 0);
        assert_eq!(info.particle_status, 1);

        // VarInt is signed in Java; -1 wraps to 2 for a 3-entry continuous WRAP.
        let mut signed = Vec::new();
        p::write_string(&mut signed, "en_us");
        signed.push(8);
        p::write_varint(&mut signed, (-1i32) as u32);
        signed.push(1);
        signed.push(0);
        p::write_varint(&mut signed, 1);
        signed.push(0);
        signed.push(0);
        p::write_varint(&mut signed, (-1i32) as u32);
        let signed_info = decode_client_information(&signed).unwrap();
        assert_eq!(signed_info.chat_visibility, 2);
        assert_eq!(signed_info.particle_status, 2);
    }

    #[test]
    fn e373_trailing_bytes_are_rejected_like_packet_decoder() {
        // `PacketDecoder#decode` throws when bytes remain after the codec, so a
        // packet with trailing data must be rejected rather than silently
        // accepted with the tail ignored.
        let info = ClientInformation::default();
        let mut wire = encode_client_information(&info);
        assert_eq!(decode_client_information(&wire), Some(info));
        wire.push(0);
        assert_eq!(decode_client_information(&wire), None);

        let mut suggestion = Vec::new();
        p::write_varint(&mut suggestion, 7);
        p::write_string(&mut suggestion, "/ti");
        assert!(decode_command_suggestion(&suggestion).is_some());
        suggestion.push(0);
        assert_eq!(decode_command_suggestion(&suggestion), None);

        let mut command = Vec::new();
        p::write_string(&mut command, "list");
        assert_eq!(decode_chat_command(&command), Some("list".into()));
        command.push(0);
        assert_eq!(decode_chat_command(&command), None);
    }

    #[test]
    fn truncated_packets_are_rejected_without_panicking() {
        assert_eq!(decode_client_information(&[]), None);
        assert_eq!(decode_client_information(&[3, b'e', b'n']), None);
        assert_eq!(decode_command_suggestion(&[]), None);
        assert_eq!(decode_command_suggestions(&[]), None);
    }

    #[test]
    fn command_suggestion_request_round_trip() {
        let mut buf = Vec::new();
        p::write_varint(&mut buf, 7);
        p::write_string(&mut buf, "/ti");
        assert_eq!(
            decode_command_suggestion(&buf),
            Some(CommandSuggestionRequest { id: 7, command: "/ti".into() })
        );
    }

    #[test]
    fn suggestions_come_from_the_real_command_registry() {
        let (start, length, names) = suggestions_for("ti");
        assert_eq!((start, length), (0, 2));
        // 26.3's real 87-root registry has `tick` + `title` (there is no
        // `time` root command in this version — commands_data.rs is generated
        // from the decompiled `server/commands/*.java` registrations).
        assert_eq!(names, vec!["tick".to_string(), "title".to_string()]);
        assert!(names.iter().all(|n| n.starts_with("ti")));

        let (start, length, names) = suggestions_for("/ga");
        assert_eq!((start, length), (1, 2));
        assert_eq!(names, vec!["gamemode".to_string()]);

        let (start, length, names) = suggestions_for("time set no");
        assert_eq!((start, length), (9, 2));
        assert!(names.is_empty()); // sub-command arguments are not root names
    }

    #[test]
    fn chat_command_decodes_and_rejects_truncation() {
        let mut buf = Vec::new();
        p::write_string(&mut buf, "list");
        assert_eq!(decode_chat_command(&buf), Some("list".into()));
        assert_eq!(decode_chat_command(&[]), None);
        assert_eq!(decode_chat_command(&[9, b'a', b'b']), None);
    }

    /// E385: the CB 124 probe decoder must also reject trailing bytes, matching
    /// `PacketDecoder#decode`.
    #[test]
    fn e385_system_chat_rejects_trailing_bytes() {
        let wire = encode_system_chat("hi", false);
        assert_eq!(decode_system_chat(&wire), Some(("hi".into(), false)));
        let mut padded = wire;
        padded.push(0);
        assert_eq!(decode_system_chat(&padded), None);
    }

    #[test]
    fn system_chat_uses_a_plain_nbt_string_component() {
        let wire = encode_system_chat("2 player(s) online", false);
        assert_eq!(wire[0], 8, "TAG_String id");
        assert_eq!(wire[1..3], [0, 18]); // u16 length of the ASCII text
        assert_eq!(*wire.last().unwrap(), 0, "overlay = false");
        assert_eq!(
            decode_system_chat(&wire),
            Some(("2 player(s) online".into(), false))
        );
        let overlay = encode_system_chat("hi", true);
        assert_eq!(decode_system_chat(&overlay), Some(("hi".into(), true)));
        assert_eq!(decode_system_chat(&[]), None);
        assert_eq!(decode_system_chat(&[10, 0]), None); // TAG_Compound, unsupported here
    }

    #[test]
    fn e351_suggestion_list_rejects_oversized_count_and_trailing_bytes() {
        let valid = encode_command_suggestions(7, 1, 2, &["tick".into(), "title".into()]);
        assert!(decode_command_suggestions(&valid).is_some());

        let mut trailing = valid;
        trailing.push(0);
        assert_eq!(decode_command_suggestions(&trailing), None);

        let mut oversized = Vec::new();
        p::write_varint(&mut oversized, 1);
        p::write_varint(&mut oversized, 0);
        p::write_varint(&mut oversized, 0);
        p::write_varint(&mut oversized, u32::MAX);
        assert_eq!(decode_command_suggestions(&oversized), None);

        // One entry needs at least string length 0 + optional byte 0.
        let mut too_short = Vec::new();
        p::write_varint(&mut too_short, 1);
        p::write_varint(&mut too_short, 0);
        p::write_varint(&mut too_short, 0);
        p::write_varint(&mut too_short, 1);
        too_short.push(0);
        assert_eq!(decode_command_suggestions(&too_short), None);
    }

    #[test]
    fn command_suggestions_wire_round_trip() {
        let wire = encode_command_suggestions(7, 1, 2, &["tick".into(), "title".into()]);
        let (id, start, length, entries) = decode_command_suggestions(&wire).unwrap();
        assert_eq!((id, start, length), (7, 1, 2));
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0], ("tick".into(), None));
        assert_eq!(entries[1], ("title".into(), None));
        // Empty suggestion list is still a valid vanilla answer.
        let empty = encode_command_suggestions(9, 0, 0, &[]);
        assert_eq!(decode_command_suggestions(&empty).unwrap().3.len(), 0);
    }
}
