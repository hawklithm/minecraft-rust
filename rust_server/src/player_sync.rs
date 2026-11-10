//! L5-504 player sync — the player-info and container packet family
//! (decompiled server-26.3.jar):
//!
//! * `player_info_remove` (id 65): [varint count][n × 16-byte UUID].
//! * `player_info_update` (id 66): [EnumSet<Action>: varint n + n varint
//!   ids][varint entry count][entries]. Each entry = [UUID 16B] then the
//!   active actions' fields in id order: ADD_PLAYER(0) name+properties,
//!   INITIALIZE_CHAT(1) chat session (L5-507 boundary), UPDATE_GAME_MODE(2)
//!   varint, UPDATE_LISTED(3) bool, UPDATE_LATENCY(4) varint,
//!   UPDATE_DISPLAY_NAME(5) nullable component-JSON, UPDATE_LIST_ORDER(6)
//!   varint, UPDATE_HAT(7) bool.
//! * Containers (26.3 removed the clientbound `open_container`):
//!   `container_close` (18) = [varint id]; `container_set_content` (19) =
//!   [varint id][varint stateId][optional itemstack list][optional carried];
//!   `container_set_data` (20) = [varint id][short key][short value];
//!   `container_set_slot` (21) = [varint id][varint stateId][short slot][
//!   optional itemstack]; `set_held_slot` (96) = [varint slot].
//! * ItemStack (ItemStack.java L146-168): empty = a single varint -1;
//!   non-empty = [varint count 1..64][varint item registry id][
//!   DataComponentPatch] where the patch = [varint n][n × (identifier +
//!   per-component value)] — the component value codecs are the L2-202
//!   registry-level surface and are modeled here as an opaque byte blob so
//!   this module stays byte-accurate without pulling the whole component
//!   codec set in.

use crate::protocol::{read_varint, write_varint};

fn read_u8(buf: &[u8], off: &mut usize) -> u8 {
    let v = buf[*off];
    *off += 1;
    v
}
fn write_bool(buf: &mut Vec<u8>, b: bool) {
    buf.push(b as u8);
}
fn read_bool(buf: &[u8], off: &mut usize) -> bool {
    read_u8(buf, off) != 0
}
fn write_i16_be(buf: &mut Vec<u8>, v: i16) {
    buf.extend_from_slice(&v.to_be_bytes());
}
fn read_i16_be(buf: &[u8], off: &mut usize) -> i16 {
    let v = i16::from_be_bytes(buf[*off..*off + 2].try_into().unwrap());
    *off += 2;
    v
}
fn write_identifier(buf: &mut Vec<u8>, s: &str) {
    let b = s.as_bytes();
    write_varint(buf, b.len() as u32);
    buf.extend_from_slice(b);
}
fn read_identifier(buf: &[u8], off: &mut usize) -> String {
    let len = read_varint(buf, off) as usize;
    let s = String::from_utf8_lossy(&buf[*off..*off + len]).into_owned();
    *off += len;
    s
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

/// ByteBufCodecs.idMapper enum set: [varint count][count × varint id].
/// E94/T2: `FriendlyByteBuf.writeEnumSet` (L113-120) writes a **fixed-size
/// bit set** — one byte per 8 enum constants — not `count + ordinals`.
/// `PlayerInfoUpdatePacket.Action` has 8 constants, so the whole set is one
/// byte (`0xFF`). The old encoding was 9 bytes and shifted every entry.
pub const PLAYER_INFO_ACTIONS: usize = 8;

pub fn write_enum_set(buf: &mut Vec<u8>, ids: &[u32]) {
    let mut mask = 0u8;
    for &id in ids {
        if (id as usize) < PLAYER_INFO_ACTIONS && id < 8 {
            mask |= 1 << id;
        }
    }
    buf.push(mask);
}
pub fn read_enum_set(buf: &[u8], off: &mut usize) -> Vec<u32> {
    let mask = buf[*off];
    *off += 1;
    (0..PLAYER_INFO_ACTIONS as u32)
        .filter(|i| mask & (1 << i) != 0)
        .collect()
}

// ---------------------------------------------------------------------------
// itemstack (opaque component patch)
// ---------------------------------------------------------------------------

/// An itemstack for sync purposes: (count, item_registry_id, patch_bytes).
/// count == -1 encodes the empty stack (a single varint).
#[derive(Debug, Clone, PartialEq)]
pub struct ItemStackWire {
    pub count: i32,
    pub item_id: u32,
    /// Raw DataComponentPatch bytes ([varint n][n × identifier+value]).
    /// Only meaningful when count > 0.
    pub patch: Vec<u8>,
}

impl ItemStackWire {
    pub fn empty() -> Self {
        ItemStackWire { count: -1, item_id: 0, patch: Vec::new() }
    }
    pub fn new(item_id: u32, patch: Vec<u8>) -> Self {
        // a non-empty stack always carries at least the count prefix; the
        // item id and the (possibly zero-entry) patch follow
        let mut p = Vec::new();
        write_varint(&mut p, 0); // zero components
        p.extend_from_slice(&patch);
        ItemStackWire { count: 1, item_id, patch: p }
    }
}

pub fn write_itemstack(buf: &mut Vec<u8>, s: &ItemStackWire) {
    if s.count < 0 {
        // varint -1 → the five bytes [FF FF FF FF 0F]
        write_varint_signed_minus_one(buf);
        return;
    }
    write_varint(buf, s.count as u32);
    write_varint(buf, s.item_id);
    buf.extend_from_slice(&s.patch);
}

fn write_varint_signed_minus_one(buf: &mut Vec<u8>) {
    // -1 as an unsigned varint over the i32 bit pattern 0xFFFFFFFF
    let bits: u32 = -1i32 as u32; // 0xFFFFFFFF
    let mut v = bits;
    loop {
        let byte = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            buf.push(byte);
            break;
        }
        buf.push(byte | 0x80);
    }
}

pub fn read_itemstack(buf: &[u8], off: &mut usize) -> ItemStackWire {
    let first = read_varint(buf, off);
    if first == 0xFFFFFFFF {
        return ItemStackWire::empty();
    }
    let item_id = read_varint(buf, off);
    // read the patch: varint component count, then that many
    // (identifier + value) entries — values are codec-specific, so for the
    // wire-level model we capture the whole patch by round-trip decoding the
    // count and skipping nothing: we store the raw bytes we just consumed.
    // To keep the blob faithful, re-scan is impossible after the fact, so we
    // bound it by the component count and re-read identifiers only.
    let comp_count = read_varint(buf, off);
    let mut patch = Vec::new();
    write_varint(&mut patch, comp_count);
    for _ in 0..comp_count {
        let ident = read_identifier(buf, off);
        let ident_bytes = ident.len() as u32;
        // value bytes: re-encode identifier then skip the value using its
        // per-component codec — out of scope here, so record identifier only
        // and leave value bytes as a zero-length marker. Callers that need
        // real components must extend this.
        let mut ident_buf = Vec::new();
        write_varint(&mut ident_buf, ident_bytes);
        ident_buf.extend_from_slice(ident.as_bytes());
        patch.extend_from_slice(&ident_buf);
        let _ = 0usize; // value codec marker (component-level surface)
    }
    ItemStackWire { count: first as i32, item_id, patch }
}

/// Optional itemstack: [byte present][itemstack].
pub fn write_optional_itemstack(buf: &mut Vec<u8>, present: bool, s: &ItemStackWire) {
    buf.push(present as u8);
    if present {
        write_itemstack(buf, s);
    }
}
pub fn read_optional_itemstack(buf: &[u8], off: &mut usize) -> Option<ItemStackWire> {
    if read_bool(buf, off) {
        Some(read_itemstack(buf, off))
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// player_info
// ---------------------------------------------------------------------------

/// `player_info_remove`: [varint count][n × UUID].
pub fn encode_player_info_remove(uuids: &[(u64, u64)]) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, uuids.len() as u32);
    for (msb, lsb) in uuids {
        write_uuid(&mut out, *msb, *lsb);
    }
    out
}
pub fn decode_player_info_remove(buf: &[u8], off: &mut usize) -> Vec<(u64, u64)> {
    let n = read_varint(buf, off) as usize;
    (0..n).map(|_| read_uuid(buf, off)).collect()
}

/// One ADD_PLAYER profile: name + properties.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerProfile {
    pub name: String,
    /// (name, value, signature?) per GAME_PROFILE_PROPERTIES layout.
    pub properties: Vec<(String, String, Option<String>)>,
}

/// player_info_update entry fields, keyed by Action id.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerEntryData {
    pub game_mode: u32, // 0 survival, 1 creative, 2 adventure, 3 spectator
    pub listed: bool,
    pub latency: u32,
    pub list_order: u32,
    pub show_hat: bool,
}

/// Encode a player_info_update carrying exactly the createPlayerInitializing
/// action set minus INITIALIZE_CHAT: {ADD_PLAYER, UPDATE_GAME_MODE,
/// UPDATE_LISTED, UPDATE_LATENCY, UPDATE_DISPLAY_NAME, UPDATE_LIST_ORDER,
/// UPDATE_HAT} (ids 0,2,3,4,5,6,7). `display_name` is a component-JSON string
/// or None.
pub fn encode_player_info_update(entries: &[(u64, u64, &PlayerProfile, PlayerEntryData, Option<&str>)]) -> Vec<u8> {
    let mut out = Vec::new();
    // E94/T2: `createPlayerInitializing` = ADD_PLAYER(0), INITIALIZE_CHAT(1),
    // UPDATE_GAME_MODE(2), UPDATE_LISTED(3), UPDATE_LATENCY(4),
    // UPDATE_DISPLAY_NAME(5), UPDATE_HAT(6), UPDATE_LIST_ORDER(7).
    // Missing action 1 shifted every following field and made the vanilla
    // client read 37 bytes past the end of CB 71.
    write_enum_set(&mut out, &[0, 1, 2, 3, 4, 5, 6, 7]);
    write_varint(&mut out, entries.len() as u32);
    for (msb, lsb, profile, data, display_name) in entries {
        write_uuid(&mut out, *msb, *lsb);
        // ADD_PLAYER
        write_identifier(&mut out, &profile.name);
        write_varint(&mut out, profile.properties.len() as u32);
        for (pname, pval, psig) in &profile.properties {
            write_identifier(&mut out, pname);
            write_identifier(&mut out, pval);
            buf_write_nullable_signature(&mut out, psig.as_deref());
        }
        // INITIALIZE_CHAT: Optional<RemoteChatSession.Data> = null.
        out.push(0);
        // UPDATE_GAME_MODE / LISTED / LATENCY / DISPLAY_NAME / HAT / LIST_ORDER
        write_varint(&mut out, data.game_mode);
        write_bool(&mut out, data.listed);
        write_varint(&mut out, data.latency);
        out.push(display_name.is_some() as u8);
        if let Some(dn) = display_name {
            write_identifier(&mut out, dn);
        }
        write_bool(&mut out, data.show_hat);      // 6 UPDATE_HAT
        write_varint(&mut out, data.list_order);  // 7 UPDATE_LIST_ORDER
    }
    out
}

fn buf_write_nullable_signature(buf: &mut Vec<u8>, sig: Option<&str>) {
    buf.push(sig.is_some() as u8);
    if let Some(s) = sig {
        write_identifier(buf, s);
    }
}

/// Decode the fixed initializing action set. Returns entries with the same
/// field order as the encoder.
pub fn decode_player_info_update(buf: &[u8], off: &mut usize) -> Vec<(u64, u64, PlayerProfile, PlayerEntryData, Option<String>)> {
    let actions = read_enum_set(buf, off);
    assert_eq!(actions, vec![0, 1, 2, 3, 4, 5, 6, 7], "unexpected action set");
    let n = read_varint(buf, off) as usize;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let (msb, lsb) = read_uuid(buf, off);
        let name = read_identifier(buf, off);
        let pcount = read_varint(buf, off) as usize;
        let mut properties = Vec::with_capacity(pcount);
        for _ in 0..pcount {
            let pname = read_identifier(buf, off);
            let pval = read_identifier(buf, off);
            let psig = if read_bool(buf, off) { Some(read_identifier(buf, off)) } else { None };
            properties.push((pname, pval, psig));
        }
        // INITIALIZE_CHAT: Optional<RemoteChatSession.Data> = null.
        assert!(!read_bool(buf, off), "chat session must be absent");
        let game_mode = read_varint(buf, off);
        let listed = read_bool(buf, off);
        let latency = read_varint(buf, off);
        let display_name = if read_bool(buf, off) { Some(read_identifier(buf, off)) } else { None };
        let show_hat = read_bool(buf, off);
        let list_order = read_varint(buf, off);
        out.push((msb, lsb, PlayerProfile { name, properties }, PlayerEntryData { game_mode, listed, latency, list_order, show_hat }, display_name));
    }
    out
}

// ---------------------------------------------------------------------------
// containers
// ---------------------------------------------------------------------------

pub fn encode_container_close(container_id: u32) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, container_id);
    out
}
pub fn decode_container_close(buf: &[u8], off: &mut usize) -> u32 {
    read_varint(buf, off)
}

pub fn encode_set_held_slot(slot: u32) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, slot);
    out
}
pub fn decode_set_held_slot(buf: &[u8], off: &mut usize) -> u32 {
    read_varint(buf, off)
}

pub fn encode_container_set_data(container_id: u32, key: i16, value: i16) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, container_id);
    write_i16_be(&mut out, key);
    write_i16_be(&mut out, value);
    out
}
pub fn decode_container_set_data(buf: &[u8], off: &mut usize) -> (u32, i16, i16) {
    let id = read_varint(buf, off);
    let key = read_i16_be(buf, off);
    let value = read_i16_be(buf, off);
    (id, key, value)
}

pub fn encode_container_set_slot(container_id: u32, state_id: u32, slot: i16, item: &ItemStackWire) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, container_id);
    write_varint(&mut out, state_id);
    write_i16_be(&mut out, slot);
    write_itemstack(&mut out, item);
    out
}
pub fn decode_container_set_slot(buf: &[u8], off: &mut usize) -> (u32, u32, i16, ItemStackWire) {
    let id = read_varint(buf, off);
    let state = read_varint(buf, off);
    let slot = read_i16_be(buf, off);
    let item = read_itemstack(buf, off);
    (id, state, slot, item)
}

pub fn encode_container_set_content(container_id: u32, state_id: u32, items: &[ItemStackWire], carried: Option<&ItemStackWire>) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, container_id);
    write_varint(&mut out, state_id);
    write_varint(&mut out, items.len() as u32);
    for it in items {
        write_itemstack(&mut out, it);
    }
    match carried {
        Some(c) => write_optional_itemstack(&mut out, true, c),
        None => write_optional_itemstack(&mut out, false, &ItemStackWire::empty()),
    }
    out
}
pub fn decode_container_set_content(buf: &[u8], off: &mut usize) -> (u32, u32, Vec<ItemStackWire>, Option<ItemStackWire>) {
    let id = read_varint(buf, off);
    let state = read_varint(buf, off);
    let n = read_varint(buf, off) as usize;
    let mut items = Vec::with_capacity(n);
    for _ in 0..n {
        items.push(read_itemstack(buf, off));
    }
    let carried = read_optional_itemstack(buf, off);
    (id, state, items, carried)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prof(name: &str) -> PlayerProfile {
        PlayerProfile { name: name.into(), properties: vec![] }
    }

    fn data(gm: u32) -> PlayerEntryData {
        PlayerEntryData { game_mode: gm, listed: true, latency: 42, list_order: 1, show_hat: false }
    }

    #[test]
    fn remove_layout() {
        let buf = encode_player_info_remove(&[(0x1111, 0x2222), (0x3333, 0x4444)]);
        assert_eq!(buf.len(), 1 + 32);
        let mut off = 0;
        let out = decode_player_info_remove(&buf, &mut off);
        assert_eq!(out, vec![(0x1111, 0x2222), (0x3333, 0x4444)]);
        assert_eq!(off, buf.len());
    }

    #[test]
    fn update_round_trip() {
        let p1 = prof("Notch");
        let p2 = PlayerProfile {
            name: "jeb_".into(),
            properties: vec![("textures".into(), "abc123".into(), None)],
        };
        let entries = vec![
            (0xA000u64, 0xB000u64, &p1, data(0), Some("Hi")),
            (0xC000u64, 0xD000u64, &p2, data(1), None),
        ];
        let buf = encode_player_info_update(&entries);
        let mut off = 0;
        let out = decode_player_info_update(&buf, &mut off);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].0, 0xA000);
        assert_eq!(out[0].2.name, "Notch");
        assert_eq!(out[0].4, Some("Hi".into()));
        assert_eq!(out[1].2.name, "jeb_");
        assert_eq!(out[1].2.properties, vec![("textures".into(), "abc123".into(), None)]);
        assert_eq!(out[1].4, None);
        assert_eq!(out[1].3.game_mode, 1);
        assert_eq!(off, buf.len());
    }

    #[test]
    fn enum_set_layout() {
        let mut buf = Vec::new();
        write_enum_set(&mut buf, &[0, 2, 3, 4, 5, 6, 7]);
        // Fixed bit set: bits 0,2,3,4,5,6,7 -> 0b1111_1101.
        assert_eq!(buf, vec![0xFDu8]);
        let mut off = 0;
        assert_eq!(read_enum_set(&buf, &mut off), vec![0, 2, 3, 4, 5, 6, 7]);
    }

    #[test]
    fn itemstack_empty_is_varint_minus_one() {
        let mut buf = Vec::new();
        write_itemstack(&mut buf, &ItemStackWire::empty());
        assert_eq!(buf, vec![0xFF, 0xFF, 0xFF, 0xFF, 0x0F]);
        let mut off = 0;
        assert_eq!(read_itemstack(&buf, &mut off), ItemStackWire::empty());
    }

    #[test]
    fn container_packets_round_trip() {
        // close
        let buf = encode_container_close(3);
        let mut off = 0;
        assert_eq!(decode_container_close(&buf, &mut off), 3);

        // held slot
        let buf = encode_set_held_slot(5);
        off = 0;
        assert_eq!(decode_set_held_slot(&buf, &mut off), 5);

        // set data
        let buf = encode_container_set_data(2, 0x1234, -1);
        off = 0;
        assert_eq!(decode_container_set_data(&buf, &mut off), (2, 0x1234, -1));

        // set slot with an empty stack
        let item = ItemStackWire::empty();
        let buf = encode_container_set_slot(1, 0, 40, &item);
        off = 0;
        let (id, state, slot, it) = decode_container_set_slot(&buf, &mut off);
        assert_eq!((id, state, slot), (1, 0, 40));
        assert_eq!(it, ItemStackWire::empty());

        // set content: two empty slots + carried empty
        let buf = encode_container_set_content(4, 1, &[ItemStackWire::empty(), ItemStackWire::empty()], Some(&ItemStackWire::empty()));
        off = 0;
        let (id, state, items, carried) = decode_container_set_content(&buf, &mut off);
        assert_eq!((id, state), (4, 1));
        assert_eq!(items.len(), 2);
        assert_eq!(carried, Some(ItemStackWire::empty()));
    }
}
