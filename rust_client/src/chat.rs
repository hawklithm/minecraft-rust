//! Minecraft 26.3 client chat and command packet encoding.

use crate::packet_ids::{SB_CHAT, SB_CHAT_COMMAND, SB_COMMAND_SUGGESTION};

use std::collections::{HashSet, VecDeque};

const CB_DELETE_CHAT: u32 = crate::packet_ids::CB_DELETE_CHAT;
const CB_DISGUISED_CHAT: u32 = crate::packet_ids::CB_DISGUISED_CHAT;
const CB_COMMAND_SUGGESTIONS: u32 = crate::packet_ids::CB_COMMAND_SUGGESTIONS;
const CB_PLAYER_CHAT: u32 = crate::packet_ids::CB_PLAYER_CHAT;
const CB_SYSTEM_CHAT: u32 = crate::packet_ids::CB_SYSTEM_CHAT;
const CHAT_HISTORY_LIMIT: usize = 100;
const MESSAGE_SIGNATURE_CACHE: usize = 128;
const INPUT_HISTORY_LIMIT: usize = 100;

/// Current wall-clock time in milliseconds since the Unix epoch.
fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

/// Format a millisecond timestamp as the native `HH:MM` chat timestamp.
fn format_timestamp(millis: i64) -> String {
    chrono::DateTime::from_timestamp_millis(millis)
        .map(|dt| dt.format("%H:%M").to_string())
        .unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    pub text: String,
    pub overlay: bool,
    pub source: ChatSource,
    pub message_id: u64,
    /// Wall-clock receive time in milliseconds since the Unix epoch. Set on
    /// insert when the message arrives; used for the optional chat timestamps.
    pub timestamp_millis: i64,
    signature: Option<[u8; 256]>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ChatSource {
    Player([u8; 16]),
    System,
    Disguised,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSuggestion {
    pub text: String,
    pub tooltip: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSuggestions {
    pub transaction_id: u32,
    pub start: u32,
    pub length: u32,
    pub entries: Vec<CommandSuggestion>,
}

#[derive(Debug, Default)]
pub struct ChatInputHistory {
    submitted: Vec<String>,
    cursor: usize,
    draft: String,
}

impl ChatInputHistory {
    pub fn begin(&mut self) { self.cursor = self.submitted.len(); self.draft.clear(); }
    pub fn record(&mut self, text: &str) {
        if text.trim().is_empty() { return; }
        self.submitted.push(text.to_owned());
        if self.submitted.len() > INPUT_HISTORY_LIMIT { self.submitted.remove(0); }
        self.begin();
    }
    pub fn previous(&mut self, input: &mut String) {
        if self.cursor == self.submitted.len() { self.draft = input.clone(); }
        if self.cursor > 0 { self.cursor -= 1; *input = self.submitted[self.cursor].clone(); }
    }
    pub fn next(&mut self, input: &mut String) {
        if self.cursor < self.submitted.len() {
            self.cursor += 1;
            *input = if self.cursor == self.submitted.len() { self.draft.clone() } else { self.submitted[self.cursor].clone() };
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum MessageKey {
    Player([u8; 16], u32),
    Local(ChatSource, u64),
}

#[derive(Debug)]
pub struct ChatHistory {
    entries: VecDeque<ChatMessage>,
    keys: HashSet<MessageKey>,
    signatures: [Option<[u8; 256]>; MESSAGE_SIGNATURE_CACHE],
    next_local_id: u64,
    pub suggestions: Option<CommandSuggestions>,
}

impl Default for ChatHistory {
    fn default() -> Self {
        Self {
            entries: VecDeque::new(),
            keys: HashSet::new(),
            signatures: std::array::from_fn(|_| None),
            next_local_id: 0,
            suggestions: None,
        }
    }
}

impl ChatHistory {
    pub fn entries(&self) -> &VecDeque<ChatMessage> {
        &self.entries
    }
    pub fn lines(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|entry| entry.text.clone())
            .collect()
    }

    pub fn receive(&mut self, packet_id: u32, payload: &[u8]) -> bool {
        let mut r = ChatReader::new(payload);
        match packet_id {
            CB_SYSTEM_CHAT => {
                let Some(text) = r.component() else {
                    return false;
                };
                let Some(overlay) = r.byte() else {
                    return false;
                };
                if overlay > 1 || r.offset != payload.len() { return false; }
                let id = self.local_id();
                self.insert(
                    ChatMessage {
                        text,
                        overlay: overlay != 0,
                        source: ChatSource::System,
                        message_id: id,
                        timestamp_millis: 0,
                        signature: None,
                    },
                    MessageKey::Local(ChatSource::System, id),
                );
                true
            }
            CB_DISGUISED_CHAT => {
                let Some(text) = r.component() else {
                    return false;
                };
                let Some(text) = r.bound_text(text) else { return false; };
                if r.offset != payload.len() { return false; }
                let id = self.local_id();
                self.insert(
                    ChatMessage {
                        text,
                        overlay: false,
                        source: ChatSource::Disguised,
                        message_id: id,
                        timestamp_millis: 0,
                        signature: None,
                    },
                    MessageKey::Local(ChatSource::Disguised, id),
                );
                true
            }
            CB_PLAYER_CHAT => self.receive_player(&mut r),
            CB_DELETE_CHAT => self.receive_delete(&mut r),
            CB_COMMAND_SUGGESTIONS => self.receive_suggestions(&mut r),
            _ => false,
        }
    }

    fn receive_player(&mut self, r: &mut ChatReader<'_>) -> bool {
        let Some(_global_index) = r.varint() else {
            return false;
        };
        let Some(uuid) = r.take(16) else { return false };
        let mut sender = [0u8; 16];
        sender.copy_from_slice(uuid);
        let Some(message_id) = r.varint() else {
            return false;
        };
        let key = MessageKey::Player(sender, message_id);
        let signature = match r.byte() {
            Some(0) => None,
            Some(1) => {
                let Some(bytes) = r.take(256) else {
                    return false;
                };
                let mut sig = [0; 256];
                sig.copy_from_slice(bytes);
                Some(sig)
            }
            _ => return false,
        };
        let Some(signed_text) = r.string() else {
            return false;
        };
        if r.take(16).is_none() {
            return false;
        } // timestamp + salt
        let Some(count) = r.varint() else {
            return false;
        };
        if count > 20 {
            return false;
        }
        let mut last_seen = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let Some(packed_id) = r.varint() else {
                return false;
            };
            if packed_id == 0 {
                let Some(bytes) = r.take(256) else {
                    return false;
                };
                let mut sig = [0; 256];
                sig.copy_from_slice(bytes);
                last_seen.push(sig);
            } else if let Some(Some(sig)) = self.signatures.get((packed_id - 1) as usize) {
                last_seen.push(*sig);
            } else {
                return false;
            }
        }
        let unsigned = match r.byte() {
            Some(0) => None,
            Some(1) => match r.component() {
                Some(v) => Some(v),
                None => return false,
            },
            _ => return false,
        };
        let Some(filter) = r.varint() else {
            return false;
        };
        let bits = if filter == 2 {
            let Some(n) = r.varint() else { return false };
            if n > 1024 {
                return false;
            };
            let Some(b) = r.take(n as usize) else {
                return false;
            };
            // 26.3 BIT_SET is a length-prefixed byte array, not a LongArray.
            b.to_vec()
        } else {
            Vec::new()
        };
        if filter > 2 {
            return false;
        }
        let Some(bound) = r.bound() else { return false; };
        if r.offset != r.bytes.len() { return false; }
        self.push_signatures(last_seen, signature);
        if filter == 1 {
            return true;
        }
        let mut text = unsigned.unwrap_or(signed_text);
        if filter == 2 {
            text = apply_filter_mask(&text, &bits);
        }
        let Some(text) = decorate_bound(bound, text) else { return false; };
        self.insert(
            ChatMessage {
                text,
                overlay: false,
                source: ChatSource::Player(sender),
                message_id: message_id as u64,
                timestamp_millis: 0,
                signature,
            },
            key,
        );
        true
    }

    fn receive_delete(&mut self, r: &mut ChatReader<'_>) -> bool {
        let Some(id) = r.varint() else { return false };
        let sig = if id == 0 {
            let Some(bytes) = r.take(256) else {
                return false;
            };
            let mut s = [0; 256];
            s.copy_from_slice(bytes);
            s
        } else if let Some(Some(s)) = self.signatures.get((id - 1) as usize) {
            *s
        } else {
            return false;
        };
        if let Some(i) = self
            .entries
            .iter()
            .position(|m| m.signature.as_ref() == Some(&sig))
        {
            if let Some(old) = self.entries.remove(i) {
                if let ChatSource::Player(uuid) = old.source {
                    self.keys
                        .remove(&MessageKey::Player(uuid, old.message_id as u32));
                }
            }
        }
        true
    }

    fn receive_suggestions(&mut self, r: &mut ChatReader<'_>) -> bool {
        let Some(transaction_id) = r.varint() else {
            return false;
        };
        let Some(start) = r.varint() else {
            return false;
        };
        let Some(length) = r.varint() else {
            return false;
        };
        let Some(count) = r.varint() else {
            return false;
        };
        if count > 256 {
            return false;
        };
        let mut entries = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let Some(text) = r.string() else { return false };
            let tooltip = match r.byte() {
                Some(0) => None,
                Some(1) => match r.component() {
                    Some(v) => Some(v),
                    None => return false,
                },
                _ => return false,
            };
            entries.push(CommandSuggestion { text, tooltip });
        }
        self.suggestions = Some(CommandSuggestions {
            transaction_id,
            start,
            length,
            entries,
        });
        true
    }

    fn local_id(&mut self) -> u64 {
        let id = self.next_local_id;
        self.next_local_id = self.next_local_id.wrapping_add(1);
        id
    }
    fn insert(&mut self, mut message: ChatMessage, key: MessageKey) {
        if !self.keys.insert(key) {
            return;
        }
        if message.timestamp_millis == 0 {
            message.timestamp_millis = now_millis();
        }
        self.entries.push_back(message);
        while self.entries.len() > CHAT_HISTORY_LIMIT {
            if let Some(old) = self.entries.pop_front() {
                match old.source {
                    ChatSource::Player(uuid) => {
                        self.keys
                            .remove(&MessageKey::Player(uuid, old.message_id as u32));
                    }
                    source => {
                        self.keys.remove(&MessageKey::Local(source, old.message_id));
                    }
                }
            }
        }
    }

    /// Chat lines, optionally prefixed with a `HH:MM` timestamp when the
    /// chat-timestamps option is enabled.
    pub fn lines_with_timestamps(&self, show_timestamps: bool) -> Vec<String> {
        self.entries
            .iter()
            .map(|entry| {
                if show_timestamps && entry.timestamp_millis > 0 {
                    format!("{} {}", format_timestamp(entry.timestamp_millis), entry.text)
                } else {
                    entry.text.clone()
                }
            })
            .collect()
    }
    fn push_signatures(&mut self, last_seen: Vec<[u8; 256]>, current: Option<[u8; 256]>) {
        let mut queue: VecDeque<[u8; 256]> = last_seen.into();
        if let Some(sig) = current {
            queue.push_back(sig);
        }
        let retained: HashSet<[u8; 256]> = queue.iter().copied().collect();
        for slot in &mut self.signatures {
            let old = slot.take();
            *slot = queue.pop_back();
            if let Some(old) = old {
                if !retained.contains(&old) {
                    queue.push_front(old);
                }
            }
        }
    }
}

fn apply_filter_mask(text: &str, bits: &[u8]) -> String {
    let mut offset = 0usize;
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        let width = ch.len_utf16();
        let masked = (offset..offset + width)
            .any(|i| bits.get(i / 8).map_or(false, |b| b & (1 << (i % 8)) != 0));
        out.push(if masked { '#' } else { ch });
        offset += width;
    }
    out
}

struct ChatReader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

/// Decode the local death-screen message carried by player_combat_kill.
pub(crate) fn decode_player_combat_kill(payload: &[u8]) -> Option<(i32, String)> {
    let mut reader = ChatReader::new(payload);
    let player_id = reader.varint()? as i32;
    let message = reader.component()?;
    (reader.offset == payload.len()).then_some((player_id, message))
}

impl<'a> ChatReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.offset.checked_add(n)?;
        let out = self.bytes.get(self.offset..end)?;
        self.offset = end;
        Some(out)
    }
    fn byte(&mut self) -> Option<u8> {
        Some(*self.take(1)?.first()?)
    }
    fn varint(&mut self) -> Option<u32> {
        let mut value = 0u32;
        for shift in (0..35).step_by(7) {
            let b = self.byte()?;
            if shift == 28 && b & 0xf0 != 0 { return None; }
            value |= ((b & 127) as u32).checked_shl(shift)?;
            if b & 128 == 0 {
                return Some(value);
            }
        }
        None
    }
    fn string(&mut self) -> Option<String> {
        let n = self.varint()? as usize;
        if n > 1_048_576 {
            return None;
        };
        Some(std::str::from_utf8(self.take(n)?).ok()?.to_owned())
    }
    fn nbt_string(&mut self) -> Option<String> {
        let n = u16::from_be_bytes(self.take(2)?.try_into().ok()?) as usize;
        decode_mutf8(self.take(n)?)
    }
    fn bound(&mut self) -> Option<(u32, String, Option<String>)> {
        let holder = self.varint()?;
        // The default seven entries are pinned to the captured 26.3 registry.
        // Direct/custom chat types need the registry/resource reload path.
        if !(1..=7).contains(&holder) { return None; }
        let name = self.component()?;
        let target = match self.byte()? {
            0 => None, 1 => Some(self.component()?), _ => return None,
        };
        if matches!(holder, 4 | 6 | 7) && target.is_none() { return None; }
        Some((holder, name, target))
    }
    fn bound_text(&mut self, text: String) -> Option<String> {
        decorate_bound(self.bound()?, text)
    }
    fn component(&mut self) -> Option<String> {
        let kind = self.byte()?;
        self.component_payload(kind, 0)
    }
    fn component_payload(&mut self, kind: u8, depth: u8) -> Option<String> {
        if depth > 32 {
            return None;
        }
        match kind {
            8 => self.nbt_string(),
            9 => {
                let elem = self.byte()?;
                let n = i32::from_be_bytes(self.take(4)?.try_into().ok()?);
                if !(0..=4096).contains(&n) {
                    return None;
                }
                let mut s = String::new();
                for _ in 0..n {
                    s.push_str(&self.component_payload(elem, depth + 1)?)
                }
                Some(s)
            }
            10 => {
                let (mut text, mut fallback, mut translate) = (None, None, None);
                let mut extra = String::new();
                let mut with: Vec<String> = Vec::new();
                loop {
                    let t = self.byte()?;
                    if t == 0 {
                        break;
                    }
                    let name = self.nbt_string()?;
                    match (name.as_str(), t) {
                        ("text", 8) | ("keybind", 8) | ("selector", 8) => {
                            text = Some(self.nbt_string()?)
                        }
                        ("fallback", 8) => fallback = Some(self.nbt_string()?),
                        ("translate", 8) => translate = Some(self.nbt_string()?),
                        ("with", 9) => {
                            // `TranslatableContents` arguments: each is itself a
                            // component and is substituted into the format string,
                            // never concatenated after it.
                            let elem = self.byte()?;
                            let n = i32::from_be_bytes(self.take(4)?.try_into().ok()?);
                            if !(0..=4096).contains(&n) {
                                return None;
                            }
                            for _ in 0..n {
                                with.push(self.component_payload(elem, depth + 1)?)
                            }
                        }
                        ("extra", 9) => {
                            let elem = self.byte()?;
                            let n = i32::from_be_bytes(self.take(4)?.try_into().ok()?);
                            if !(0..=4096).contains(&n) {
                                return None;
                            }
                            for _ in 0..n {
                                extra.push_str(&self.component_payload(elem, depth + 1)?)
                            }
                        }
                        (_, other) => self.skip(other, depth + 1)?,
                    }
                }
                // `TranslatableContents#visit`: look the key up in the language
                // table and substitute the arguments.  `fallback` is only used
                // when the key is absent from the table (26.3 semantics), and an
                // unknown key with no fallback renders as the key itself.
                let mut s = match translate {
                    Some(key) => crate::lang::translate_with_args(&key, &with)
                        .or(fallback)
                        .unwrap_or(key),
                    None => text.unwrap_or_default(),
                };
                s.push_str(&extra);
                Some(s)
            }
            other => {
                self.skip(other, depth + 1)?;
                Some(String::new())
            }
        }
    }
    fn skip(&mut self, t: u8, d: u8) -> Option<()> {
        if d > 32 {
            return None;
        }
        match t {
            0 => {}
            1 => {
                self.take(1)?;
            }
            2 => {
                self.take(2)?;
            }
            3 | 5 => {
                self.take(4)?;
            }
            4 | 6 => {
                self.take(8)?;
            }
            7 => {
                let n = i32::from_be_bytes(self.take(4)?.try_into().ok()?);
                if !(0..=1_048_576).contains(&n) {
                    return None;
                }
                self.take(n as usize)?;
            }
            8 => {
                self.nbt_string()?;
            }
            9 => {
                let e = self.byte()?;
                let n = i32::from_be_bytes(self.take(4)?.try_into().ok()?);
                if !(0..=4096).contains(&n) {
                    return None;
                }
                for _ in 0..n {
                    self.skip(e, d + 1)?;
                }
            }
            10 => loop {
                let e = self.byte()?;
                if e == 0 {
                    break;
                }
                self.nbt_string()?;
                self.skip(e, d + 1)?;
            },
            11 | 12 => {
                let n = i32::from_be_bytes(self.take(4)?.try_into().ok()?);
                if !(0..=1_048_576).contains(&n) {
                    return None;
                }
                self.take((n as usize).checked_mul(if t == 11 { 4 } else { 8 })?)?;
            }
            _ => return None,
        }
        Some(())
    }
}

/// Decode Java's NBT string form, including surrogate pairs and encoded NUL.
fn decode_mutf8(bytes: &[u8]) -> Option<String> {
    let mut units = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let a = bytes[i]; i += 1;
        let unit = if a < 0x80 { a as u16 }
        else if a & 0xe0 == 0xc0 {
            let b = *bytes.get(i)?; i += 1;
            if b & 0xc0 != 0x80 { return None; }
            let u = (((a & 0x1f) as u16) << 6) | (b & 0x3f) as u16;
            if u < 0x80 && u != 0 { return None; } u
        } else if a & 0xf0 == 0xe0 {
            let b = *bytes.get(i)?; let c = *bytes.get(i + 1)?; i += 2;
            if b & 0xc0 != 0x80 || c & 0xc0 != 0x80 { return None; }
            let u = (((a & 0xf) as u16) << 12) | (((b & 0x3f) as u16) << 6) | (c & 0x3f) as u16;
            if u < 0x800 { return None; } u
        } else { return None; };
        units.push(unit);
    }
    String::from_utf16(&units).ok()
}

// Default en_us decorations, in the exact captured 26.3 registry order.
// Styling, other languages and custom/direct registry entries remain resource scope.
fn decorate_bound(bound: (u32, String, Option<String>), text: String) -> Option<String> {
    let (holder, name, target) = bound;
    Some(match holder {
        1 => format!("<{name}> {text}"),
        2 => format!("* {name} {text}"),
        3 => format!("{name} whispers to you: {text}"),
        4 => format!("You whisper to {}: {text}", target?),
        5 => format!("[{name}] {text}"),
        6 => format!("-> {} <{name}> {text}", target?),
        7 => format!("{} <{name}> {text}", target?),
        _ => return None,
    })
}

fn allowed_chat_character(c: char) -> bool {
    // StringUtil.isAllowedChatCharacter: C1 characters are permitted too.
    c >= ' ' && c != '\u{7f}' && c != '\u{a7}'
}

/// Encode offline chat with an empty last-seen update, or a slash command.
pub fn encode_submission(input: &str, timestamp_millis: i64, salt: i64) -> Option<(u32, Vec<u8>)> {
    if input.trim().is_empty() || input.encode_utf16().count() > 256
        || input.chars().any(|c| !allowed_chat_character(c)) {
        return None;
    }
    if let Some(command) = input.strip_prefix('/') {
        if command.is_empty() || command.encode_utf16().count() > 256 {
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
    payload.extend_from_slice(&[0; 3]); // FixedBitSet(20) has three wire bytes
    payload.push(0); // LastSeenMessages.Update IGNORE_CHECKSUM
    Some((SB_CHAT, payload))
}

/// Build the 26.3 `ServerboundCommandSuggestionPacket` request. The protocol
/// contains only the transaction id and full input string; the server derives
/// the suggestion cursor from the command text.
pub fn encode_suggestion_request(transaction_id: u32, input: &str) -> (u32, Vec<u8>) {
    let mut payload = Vec::with_capacity(input.len() + 12);
    crate::protocol::write_varint(&mut payload, transaction_id);
    write_string(&mut payload, input);
    (SB_COMMAND_SUGGESTION, payload)
}

/// Replace a Java-style UTF-16 character range while respecting valid UTF-8
/// boundaries. Returns None if the server span is outside the input text.
pub fn replace_utf16_range(text: &str, start: u32, length: u32, replacement: &str) -> Option<String> {
    let end = start.checked_add(length)?;
    let mut offsets = vec![0usize];
    let mut units = 0u32;
    for (byte_index, ch) in text.char_indices() {
        let width = ch.len_utf16() as u32;
        if width == 2 {
            offsets.push(byte_index);
            units += 1;
            offsets.push(byte_index + ch.len_utf8());
            units += 1;
        } else {
            offsets.push(byte_index + ch.len_utf8());
            units += 1;
        }
    }
    if end > units { return None; }
    let start_byte = *offsets.get(start as usize)?;
    let end_byte = *offsets.get(end as usize)?;
    if (start > 0 && offsets[start as usize] == offsets[start as usize - 1])
        || (end > 0 && offsets[end as usize] == offsets[end as usize - 1])
        || start_byte > end_byte || (start_byte < text.len() && !text.is_char_boundary(start_byte))
        || (end_byte < text.len() && !text.is_char_boundary(end_byte)) { return None; }
    let available = 256u32.checked_sub(units.checked_sub(length)?)? as usize;
    let mut inserted = String::new();
    let mut inserted_units = 0;
    for ch in replacement.chars().filter(|c| allowed_chat_character(*c)) {
        if inserted_units + ch.len_utf16() > available { break; }
        inserted.push(ch); inserted_units += ch.len_utf16();
    }
    Some(format!("{}{}{}", &text[..start_byte], inserted, &text[end_byte..]))
}

/// Append platform-provided text while keeping the vanilla input limit and
/// dropping control characters.
pub fn append_input_text(input: &mut String, text: &str) {
    let mut units = input.encode_utf16().count();
    for ch in text.chars() {
        if !allowed_chat_character(ch) { continue; }
        if units + ch.len_utf16() > 256 { break; }
        input.push(ch); units += ch.len_utf16();
    }
}

fn write_string(out: &mut Vec<u8>, value: &str) {
    crate::protocol::write_varint(out, value.len() as u32);
    out.extend_from_slice(value.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combat_kill_component_decodes_modified_utf_and_rejects_bad_frames() {
        // Entity 300 and a Java modified-UTF component containing NUL and 🌍.
        let packet = [0xac, 0x02, 8, 0, 8, 0xc0, 0x80, 0xed, 0xa0, 0xbc, 0xed, 0xbc, 0x8d];
        assert_eq!(decode_player_combat_kill(&packet), Some((300, "\0🌍".to_string())));
        for end in 0..packet.len() {
            assert_eq!(decode_player_combat_kill(&packet[..end]), None, "prefix {end}");
        }
        let mut trailing = packet.to_vec();
        trailing.push(0);
        assert_eq!(decode_player_combat_kill(&trailing), None);
        assert_eq!(decode_player_combat_kill(&[0x80, 0x80, 0x80, 0x80, 0x10, 8, 0, 0]), None);
    }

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
        let (packet, payload) =
            encode_submission(text, 1_800_000_123_456, 0x1122_3344_5566_7788).unwrap();
        assert_eq!(packet, SB_CHAT);
        let mut offset = 0;
        assert_eq!(read_string(&payload, &mut offset), text);
        assert_eq!(
            i64::from_be_bytes(payload[offset..offset + 8].try_into().unwrap()),
            1_800_000_123_456
        );
        offset += 8;
        assert_eq!(
            i64::from_be_bytes(payload[offset..offset + 8].try_into().unwrap()),
            0x1122_3344_5566_7788
        );
        offset += 8;
        assert_eq!(payload[offset], 0, "unsigned messages carry no signature");
        offset += 1;
        assert_eq!(
            read_varint(&payload, &mut offset),
            0,
            "empty last-seen offset"
        );
        assert_eq!(&payload[offset..offset + 3], &[0; 3]);
        offset += 3;
        assert_eq!(payload[offset], 0, "empty last-seen checksum");
        offset += 1;
        assert_eq!(offset, payload.len());
    }

    #[test]
    fn chat_lines_can_be_prefixed_with_timestamps() {
        let mut history = ChatHistory::default();
        // 1_700_000_000_000 ms == 2023-11-14 22:13:20 UTC -> "22:13".
        history.insert(
            ChatMessage {
                text: "hello".into(),
                overlay: false,
                source: ChatSource::System,
                message_id: 1,
                timestamp_millis: 1_700_000_000_000,
                signature: None,
            },
            MessageKey::Local(ChatSource::System, 1),
        );
        assert_eq!(history.lines_with_timestamps(false), vec!["hello".to_string()]);
        let with_ts = history.lines_with_timestamps(true);
        assert_eq!(with_ts, vec!["22:13 hello".to_string()]);

        // A zero timestamp is filled with the receive time on insert.
        let mut fresh = ChatHistory::default();
        fresh.insert(
            ChatMessage {
                text: "now".into(),
                overlay: false,
                source: ChatSource::System,
                message_id: 2,
                timestamp_millis: 0,
                signature: None,
            },
            MessageKey::Local(ChatSource::System, 2),
        );
        let line = fresh.lines_with_timestamps(true).remove(0);
        assert!(line.starts_with("00:00 ") || line.len() > 6, "auto timestamp: {line}");
        assert!(line.ends_with("now"));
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

    fn nbt_string(value: &str, out: &mut Vec<u8>) {
        out.push(8);
        out.extend_from_slice(&(value.len() as u16).to_be_bytes());
        out.extend_from_slice(value.as_bytes());
    }

    fn player_packet(sender: [u8; 16], index: u32, signature: [u8; 256], text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        crate::protocol::write_varint(&mut out, 0);
        out.extend_from_slice(&sender);
        crate::protocol::write_varint(&mut out, index);
        out.push(1);
        out.extend_from_slice(&signature);
        write_string(&mut out, text);
        out.extend_from_slice(&0i64.to_be_bytes());
        out.extend_from_slice(&0i64.to_be_bytes());
        crate::protocol::write_varint(&mut out, 0);
        out.push(0);
        crate::protocol::write_varint(&mut out, 0);
        default_bound(&mut out);
        out
    }

    fn default_bound(out: &mut Vec<u8>) {
        out.push(1);
        nbt_string("Alice", out);
        out.push(0);
    }

    #[test]
    fn decodes_system_disguised_and_command_suggestion_packets() {
        let mut history = ChatHistory::default();
        let mut system = Vec::new();
        nbt_string("action bar", &mut system);
        system.push(1);
        assert!(history.receive(CB_SYSTEM_CHAT, &system));
        assert!(history.entries()[0].overlay);
        let mut disguised = Vec::new();
        nbt_string("server message", &mut disguised);
        disguised.push(5);
        nbt_string("Server", &mut disguised);
        disguised.push(0);
        assert!(history.receive(CB_DISGUISED_CHAT, &disguised));
        assert_eq!(history.lines(), ["action bar", "[Server] server message"]);

        let mut suggestions = Vec::new();
        crate::protocol::write_varint(&mut suggestions, 19);
        crate::protocol::write_varint(&mut suggestions, 1);
        crate::protocol::write_varint(&mut suggestions, 3);
        crate::protocol::write_varint(&mut suggestions, 2);
        write_string(&mut suggestions, "help");
        suggestions.push(0);
        write_string(&mut suggestions, "hello");
        suggestions.push(1);
        nbt_string("greeting", &mut suggestions);
        assert!(history.receive(CB_COMMAND_SUGGESTIONS, &suggestions));
        let parsed = history.suggestions.as_ref().unwrap();
        assert_eq!(
            (parsed.transaction_id, parsed.start, parsed.length),
            (19, 1, 3)
        );
        assert_eq!(parsed.entries[1].tooltip.as_deref(), Some("greeting"));
    }

    #[test]
    fn player_chat_deduplicates_and_delete_resolves_cached_signature() {
        let mut history = ChatHistory::default();
        let signature = [0x5au8; 256];
        let packet = player_packet([0xabu8; 16], 7, signature, "hello");
        assert!(history.receive(CB_PLAYER_CHAT, &packet));
        assert!(history.receive(CB_PLAYER_CHAT, &packet));
        assert_eq!(history.lines(), ["<Alice> hello"]);
        let mut delete = Vec::new();
        crate::protocol::write_varint(&mut delete, 1);
        assert!(history.receive(CB_DELETE_CHAT, &delete));
        assert!(history.entries().is_empty());
        assert!(history.receive(CB_PLAYER_CHAT, &packet));
        assert_eq!(history.lines(), ["<Alice> hello"]);
    }

    #[test]
    fn player_chat_filter_mask_respects_utf16_offsets_without_invalid_unicode() {
        let mut packet = player_packet([2; 16], 1, [1; 256], "a🌱b");
        packet.truncate(packet.len() - 11); // old filter + complete Bound
        crate::protocol::write_varint(&mut packet, 2);
        crate::protocol::write_varint(&mut packet, 1);
        packet.push(2);
        default_bound(&mut packet);
        let mut history = ChatHistory::default();
        assert!(history.receive(CB_PLAYER_CHAT, &packet));
        assert_eq!(history.lines(), ["<Alice> a#b"]);
    }

    #[test]
    fn suggestion_request_uses_packet_id_and_only_vanilla_fields() {
        let (packet, payload) = encode_suggestion_request(17, "/say 🌱");
        assert_eq!(packet, SB_COMMAND_SUGGESTION);
        let mut offset = 0;
        assert_eq!(read_varint(&payload, &mut offset), 17);
        assert_eq!(read_string(&payload, &mut offset), "/say 🌱");
        assert_eq!(offset, payload.len());
    }

    #[test]
    fn suggestion_replacement_preserves_unicode_boundaries_and_input_filtering() {
        assert_eq!(replace_utf16_range("say 🌱", 4, 2, "hello").as_deref(), Some("say hello"));
        assert_eq!(replace_utf16_range("say 🌱", 4, 1, "#"), None);
        let mut input = String::new();
        append_input_text(&mut input, "hi\n🌱");
        assert_eq!(input, "hi🌱");
    }

    #[test]
    fn chat_input_history_navigates_and_restores_the_current_draft() {
        let mut history = ChatInputHistory::default();
        history.record("first");
        history.record("second");
        history.begin();
        let mut input = "unfinished".to_owned();
        history.previous(&mut input);
        assert_eq!(input, "second");
        history.previous(&mut input);
        assert_eq!(input, "first");
        history.next(&mut input);
        assert_eq!(input, "second");
        history.next(&mut input);
        assert_eq!(input, "unfinished");
    }
}
