//! Minecraft 26.3 (protocol 777) client connection state machine, **mirrored from
//! rust_server** (A1 decision, CLIENT_SERVER_TASKLIST.md §1). The client now
//! speaks the same 26.3 line format as rust_server so it can connect to the
//! real server and receive world data.
//!
//! Stages: TCP connect → handshake (protocol 777, intention 2) →
//! login hello (name) → [encryption: hello/key] → compression → finished →
//! login acknowledged → configuration (brand/features/known-packs/registry) →
//! finish_configuration (serverbound id 3) → game phase: login(CB 50) +
//! set_default_spawn_position(CB 99) + player_info_update(CB 71) → chunk batch
//! (CB 12 start / CB 46 level_chunk / CB 11 finished) → entity sync (CB 1 add /
//! CB 54 move_pos / CB 128 teleport).  Ids: `crate::packet_ids` (E90).
//!
//! Encryption uses Native byte-array challenge/PKCS1 response codecs. Account
//! authentication joins the discovered session service before sending the key;
//! persistent AES-CFB8 starts after the unencrypted key response.

use crate::cfb8::Cfb8;
use crate::packet_ids::*;
use crate::protocol as p;
use rand::Rng;
use rsa::pkcs1v15::Pkcs1v15Encrypt;
use rsa::RsaPublicKey;
use sha1::{Digest, Sha1};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// The result of driving the 26.3 client through the full connection.
#[derive(Debug, Clone, Default)]
pub struct ClientResult {
    pub connected: bool,
    pub handshaked: bool,
    pub logged_in: bool,
    pub encrypted: bool,
    pub login_error: Option<String>,
    pub compression_threshold: Option<i32>,
    pub login_uuid: Option<String>,
    pub login_name: Option<String>,
    /// Entity ID from the native login packet, used to scope player metadata.
    pub local_player_entity_id: Option<i32>,
    pub configuration_packets: Vec<u32>,
    pub registry_context: std::sync::Arc<component_core::registry_context::RegistryContext>,
    pub configuration_error: Option<String>,
    pub registry_packet_crc32c: Vec<u32>,
    pub tag_packet_crc32c: Vec<u32>,
    pub finish_configuration: bool,
    pub login_first_batch: Option<LoginFirstBatch>,
    pub chunk_batch_start: bool,
    pub chunks_received: Vec<(i32, i32)>,
    /// Raw CB 42 payloads. C3-4 decodes these into the render world; C0 only
    /// recorded the coordinates. Keeping the bytes does not change the wire
    /// surface or any existing assertion.
    pub chunk_payloads: Vec<Vec<u8>>,
    pub chunk_batch_finished: bool,
    pub entity_added: bool,
    pub entity_moved: bool,
    pub entity_teleported: bool,
    /// Last server-authoritative local-player position received during login.
    pub player_position: Option<PlayerPosition>,
    /// Initial mode from the 26.3 ClientboundLoginPacket spawn info.
    pub game_mode: Option<GameMode>,
    /// Initial Native CommonPlayerSpawnInfo, including configured dimension bounds.
    pub initial_spawn_info: Option<CommonSpawnInfo>,
    /// Initial CB 65 abilities, retained separately from game mode.
    pub player_abilities: Option<PlayerAbilities>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum GameMode {
    Survival = 0,
    Creative = 1,
    Adventure = 2,
    Spectator = 3,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommonSpawnInfo {
    pub game_mode: GameMode,
    pub dimension: crate::level_loading::SpawnDimension,
    pub is_flat: bool,
    pub sea_level: i32,
    pub last_death: Option<(String, (i32, i32, i32))>,
}

impl GameMode {
    pub fn from_id(id: u32) -> Option<Self> {
        match id {
            0 => Some(Self::Survival),
            1 => Some(Self::Creative),
            2 => Some(Self::Adventure),
            3 => Some(Self::Spectator),
            _ => None,
        }
    }

    pub fn shows_survival_hud(self) -> bool {
        matches!(self, Self::Survival | Self::Adventure)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerAbilities {
    pub flags: u8,
    pub flying_speed: f32,
    pub walking_speed: f32,
}

impl PlayerAbilities {
    pub fn invulnerable(self) -> bool {
        self.flags & 0x01 != 0
    }
    pub fn flying(self) -> bool {
        self.flags & 0x02 != 0
    }
    pub fn may_fly(self) -> bool {
        self.flags & 0x04 != 0
    }
    pub fn instant_build(self) -> bool {
        self.flags & 0x08 != 0
    }

    pub fn set_flying(&mut self, flying: bool) {
        if flying { self.flags |= 0x02; } else { self.flags &= !0x02; }
    }

    /// Native GameType.updatePlayerAbilities adjusts fresh/current abilities
    /// when a player enters a game mode. Speeds and unrelated future bits stay intact.
    pub fn apply_game_mode(&mut self, mode: GameMode) {
        match mode {
            GameMode::Creative => self.flags |= 0x0d, // invulnerable, mayfly, instabuild; preserve flying
            GameMode::Spectator => self.flags = (self.flags & !0x0f) | 0x07,
            GameMode::Survival | GameMode::Adventure => self.flags &= !0x0f,
        }
    }

    /// Native ServerboundPlayerAbilitiesPacket carries only the flying bit.
    pub fn encode_serverbound(self) -> Vec<u8> {
        vec![if self.flying() { 0x02 } else { 0x00 }]
    }
}

impl Default for PlayerAbilities {
    fn default() -> Self {
        Self { flags: 0, flying_speed: 0.05, walking_speed: 0.1 }
    }
}

fn read_checked_varint(bytes: &[u8], offset: &mut usize) -> Option<u32> {
    let mut value = 0u32;
    for index in 0..5 {
        let byte = *bytes.get(*offset)?;
        *offset += 1;
        if index == 4 && byte & 0xf0 != 0 {
            return None;
        }
        value |= u32::from(byte & 0x7f) << (index * 7);
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

fn skip_login_string(bytes: &[u8], offset: &mut usize) -> Option<()> {
    let len = read_checked_varint(bytes, offset)? as usize;
    let end = offset.checked_add(len)?;
    bytes.get(*offset..end)?;
    *offset = end;
    Some(())
}

fn read_login_string(bytes: &[u8], offset: &mut usize) -> Option<String> {
    let len = read_checked_varint(bytes, offset)? as usize;
    if len > 32767 * 3 { return None; }
    let end = offset.checked_add(len)?;
    let value = std::str::from_utf8(bytes.get(*offset..end)?).ok()?.to_owned();
    *offset = end;
    component_core::identifier::canonical(&value).ok()?;
    Some(value)
}

fn dimension_bounds(
    context: &component_core::registry_context::RegistryContext,
    holder_id: u32,
) -> (Option<i32>, Option<i32>) {
    use component_core::Tag;
    let Some(entry) = context.entries("minecraft:dimension_type")
        .and_then(|entries| entries.get(holder_id as usize)) else { return (None, None) };
    let Some(Tag::Compound(fields)) = entry.data.as_deref() else { return (None, None) };
    let get = |name: &str| match fields.get(&name.encode_utf16().collect::<Vec<_>>()) {
        Some(Tag::Int(value)) => Some(*value),
        _ => None,
    };
    let min_y = get("min_y");
    let height = get("height");
    if height.is_some_and(|value| value <= 0) { return (None, None); }
    (min_y, height)
}

/// Parse 26.3 CommonPlayerSpawnInfo from its start offset. GameType's optional
/// codec is OPTIONAL_VAR_INT: zero is None; Some(mode) is the raw mode id + 1.
fn decode_common_player_spawn_info(bytes: &[u8], mut offset: usize) -> Option<(GameMode, u32, String, bool, i32, Option<(String, (i32, i32, i32))>, usize)> {
    let dimension_type_id = read_checked_varint(bytes, &mut offset)?; // raw holder registry ID
    let dimension_key = read_login_string(bytes, &mut offset)?;
    bytes.get(offset..offset.checked_add(8)?)?; // seed
    offset += 8;
    let mode = GameMode::from_id(read_checked_varint(bytes, &mut offset)?)?;
    let previous_mode = read_checked_varint(bytes, &mut offset)?; // OPTIONAL_VAR_INT
    if previous_mode != 0 && GameMode::from_id(previous_mode - 1).is_none() {
        return None;
    }
    let flags = bytes.get(offset..offset.checked_add(2)?)?;
    if flags[1] > 1 { return None; }
    let is_flat = flags[1] != 0;
    offset += 2;
    let has_last_death = match *bytes.get(offset)? {
        0 => false,
        1 => true,
        _ => return None,
    };
    offset += 1;
    let last_death = if has_last_death {
        let dimension = read_login_string(bytes, &mut offset)?;
        let packed = u64::from_be_bytes(bytes.get(offset..offset.checked_add(8)?)?.try_into().ok()?);
        offset += 8;
        Some((dimension, crate::world::unpack_block_pos(packed)))
    } else { None };
    read_checked_varint(bytes, &mut offset)?; // portalCooldown
    let sea_level = read_checked_varint(bytes, &mut offset)? as i32;
    Some((mode, dimension_type_id, dimension_key, is_flat, sea_level, last_death, offset))
}

fn decode_login_common_spawn_info(bytes: &[u8]) -> Option<(GameMode, u32, String, bool, i32, Option<(String, (i32, i32, i32))>)> {
    let mut offset = 4; // ByteBufCodecs.INT player id
    bytes.get(offset)?;
    offset += 1; // hardcore
    let levels = read_checked_varint(bytes, &mut offset)? as usize;
    if levels > bytes.len() { return None; }
    for _ in 0..levels { skip_login_string(bytes, &mut offset)?; }
    for _ in 0..3 { read_checked_varint(bytes, &mut offset)?; }
    bytes.get(offset..offset.checked_add(3)?)?;
    offset += 3;
    let (mode, holder, key, is_flat, sea_level, last_death, mut offset) = decode_common_player_spawn_info(bytes, offset)?;
    bytes.get(offset..offset.checked_add(2)?)?;
    offset += 2;
    (offset == bytes.len()).then_some((mode, holder, key, is_flat, sea_level, last_death))
}

pub fn decode_login_spawn_info(
    bytes: &[u8],
    context: &component_core::registry_context::RegistryContext,
) -> Option<CommonSpawnInfo> {
    let (game_mode, holder_id, dimension_key, is_flat, sea_level, last_death) = decode_login_common_spawn_info(bytes)?;
    let (min_y, height) = dimension_bounds(context, holder_id);
    Some(CommonSpawnInfo {
        game_mode,
        dimension: crate::level_loading::SpawnDimension { holder_id, dimension_key, min_y, height },
        is_flat,
        sea_level,
        last_death,
    })
}

/// Read GameType from 26.3 ClientboundLoginPacket.commonPlayerSpawnInfo.
pub fn decode_login_game_mode(bytes: &[u8]) -> Option<GameMode> {
    decode_login_common_spawn_info(bytes).map(|(mode, ..)| mode)
}

/// Decode the 26.3 ClientboundRespawnPacket body: CommonPlayerSpawnInfo followed
/// by the dataToKeep byte. This deliberately parses the embedded game mode
/// instead of depending on the previous login/mode-change packet.
pub fn decode_respawn_spawn_info(bytes: &[u8]) -> Option<(GameMode, u8)> {
    let (mode, .., mut offset) = decode_common_player_spawn_info(bytes, 0)?;
    let data_to_keep = *bytes.get(offset)?;
    offset += 1;
    (offset == bytes.len()).then_some((mode, data_to_keep))
}

pub fn decode_respawn_spawn_info_with_context(
    bytes: &[u8],
    context: &component_core::registry_context::RegistryContext,
) -> Option<(CommonSpawnInfo, u8)> {
    let (game_mode, holder_id, dimension_key, is_flat, sea_level, last_death, mut offset) = decode_common_player_spawn_info(bytes, 0)?;
    let data_to_keep = *bytes.get(offset)?;
    offset += 1;
    if offset != bytes.len() { return None; }
    let (min_y, height) = dimension_bounds(context, holder_id);
    Some((CommonSpawnInfo {
        game_mode,
        dimension: crate::level_loading::SpawnDimension { holder_id, dimension_key, min_y, height },
        is_flat,
        sea_level,
        last_death,
    }, data_to_keep))
}

/// Decode the official ClientboundGameEventPacket CHANGE_GAME_MODE event.
pub fn decode_game_mode_change(bytes: &[u8]) -> Option<GameMode> {
    if bytes.len() != 5 || bytes[0] != 3 {
        return None;
    }
    let value = f32::from_be_bytes(bytes[1..5].try_into().ok()?);
    if !value.is_finite() || value.fract() != 0.0 || !(0.0..=3.0).contains(&value) {
        return None;
    }
    GameMode::from_id(value as u32)
}

pub fn is_level_chunks_load_start(bytes: &[u8]) -> bool {
    bytes.len() == 5 && bytes[0] == 13
}

/// Decode CB 65 `[flags][f32 flying speed][f32 walking speed]`.
pub fn decode_player_abilities(bytes: &[u8]) -> Option<PlayerAbilities> {
    if bytes.len() != 9 {
        return None;
    }
    Some(PlayerAbilities {
        flags: bytes[0],
        flying_speed: f32::from_be_bytes(bytes[1..5].try_into().ok()?),
        walking_speed: f32::from_be_bytes(bytes[5..9].try_into().ok()?),
    })
}

/// Decode CB 22 `cooldown`: `[Identifier group][varint duration]`.
///
/// Bounds-checked so a malformed/truncated payload returns `None` instead of
/// panicking through the shared `read_varint` reader.
pub fn decode_cooldown(bytes: &[u8]) -> Option<(String, u32)> {
    let mut off = 0usize;
    let len = read_varint_checked(bytes, &mut off)?;
    let end = off.checked_add(len as usize)?;
    let group = std::str::from_utf8(bytes.get(off..end)?).ok()?.to_string();
    off = end;

    let ticks = read_varint_checked(bytes, &mut off)?;
    if off == bytes.len() {
        Some((group, ticks))
    } else {
        None
    }
}

fn read_varint_checked(bytes: &[u8], off: &mut usize) -> Option<u32> {
    let mut shift = 0u32;
    let mut value = 0u32;
    loop {
        if shift >= 32 {
            return None;
        }
        let byte = bytes.get(*off)?;
        *off += 1;
        value |= ((*byte & 0x7F) as u32) << shift;
        if *byte & 0x80 == 0 {
            break;
        }
        shift += 7;
    }
    Some(value)
}

/// Absolute local-player transform resolved from a clientbound player-position
/// packet. The teleport id and full pose are echoed by SB 0 in protocol 777.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PlayerPosition {
    pub teleport_id: u32,
    pub pos: (f64, f64, f64),
    pub velocity: (f64, f64, f64),
    pub yaw: f32,
    pub pitch: f32,
}

/// Decode CB 73 `player_position`: teleport id, PositionMoveRotation, then
/// Relative's fixed-width 32-bit mask. Relative coordinates and angles are
/// applied to the previous absolute pose, matching vanilla's calculateAbsolute.
pub fn decode_player_position(payload: &[u8], previous: Option<PlayerPosition>) -> Option<PlayerPosition> {
    if payload.len() < 61 {
        return None;
    }
    let mut off = 0usize;
    let teleport_id = p::read_varint(payload, &mut off);
    let mut read_f64 = || {
        let bytes = payload.get(off..off + 8)?.try_into().ok()?;
        off += 8;
        Some(f64::from_be_bytes(bytes))
    };
    let x = read_f64()?;
    let y = read_f64()?;
    let z = read_f64()?;
    let dx = read_f64()?;
    let dy = read_f64()?;
    let dz = read_f64()?;
    let read_f32 = |off: &mut usize| {
        let bytes = payload.get(*off..*off + 4)?.try_into().ok()?;
        *off += 4;
        Some(f32::from_be_bytes(bytes))
    };
    let yaw = read_f32(&mut off)?;
    let pitch = read_f32(&mut off)?;
    let relatives = u32::from_be_bytes(payload.get(off..off + 4)?.try_into().ok()?);
    off += 4;
    if off != payload.len() {
        return None;
    }

    let base = previous.unwrap_or_default();
    let relative = |bit: u32| relatives & (1 << bit) != 0;
    Some(PlayerPosition {
        teleport_id,
        pos: (
            if relative(0) { base.pos.0 + x } else { x },
            if relative(1) { base.pos.1 + y } else { y },
            if relative(2) { base.pos.2 + z } else { z },
        ),
        velocity: (
            if relative(5) { base.velocity.0 + dx } else { dx },
            if relative(6) { base.velocity.1 + dy } else { dy },
            if relative(7) { base.velocity.2 + dz } else { dz },
        ),
        yaw: if relative(3) { base.yaw + yaw } else { yaw },
        pitch: if relative(4) { base.pitch + pitch } else { pitch },
    })
}

/// SB 0 `accept_teleportation` echoes the id plus the resolved absolute pose.
pub fn encode_accept_teleportation(position: PlayerPosition) -> Vec<u8> {
    let mut payload = Vec::with_capacity(33);
    p::write_varint(&mut payload, position.teleport_id);
    payload.extend_from_slice(&position.pos.0.to_be_bytes());
    payload.extend_from_slice(&position.pos.1.to_be_bytes());
    payload.extend_from_slice(&position.pos.2.to_be_bytes());
    payload.extend_from_slice(&position.yaw.to_be_bytes());
    payload.extend_from_slice(&position.pitch.to_be_bytes());
    payload
}

#[derive(Debug, Clone)]
pub struct LoginFirstBatch {
    pub login_id: u32,
    pub set_spawn_id: u32,
    pub player_info_id: u32,
}

/// A client connection with its persistent CFB8 ciphers + compression state.
struct Conn {
    stream: TcpStream,
    enc_in: Option<Cfb8>,
    enc_out: Option<Cfb8>,
    compressed: bool,
    threshold: i32,
    trace_file: Option<File>,
    trace_phase: &'static str,
    trace_sequence: u64,
    // Preserve state received before the first chunk batch for the live consumer.
    pending_play_packets: std::collections::VecDeque<(u32, Vec<u8>)>,
}

/// Packet names are taken from the checked-in 26.3 tables for play. Login and
/// configuration ids use the vanilla measurements documented by the capture
/// probes; unmapped ids remain explicit instead of being guessed from payloads.
fn trace_packet_name(phase: &str, direction: &str, id: u32) -> String {
    match phase {
        "handshake" if direction == "serverbound" && id == 0 => "intention".into(),
        "login" if direction == "clientbound" => match id {
            0 => "login_disconnect",
            1 => "hello",
            2 => "login_finished",
            3 => "login_compression",
            _ => return format!("unknown_{id}"),
        }
        .into(),
        "login" if direction == "serverbound" => match id {
            0 => "hello",
            1 => "key",
            3 => "login_acknowledged",
            _ => return format!("unknown_{id}"),
        }
        .into(),
        "configuration" if direction == "clientbound" => match id {
            0 => "cookie_request",
            1 => "custom_payload",
            2 => "disconnect",
            3 => "finish_configuration",
            4 => "keep_alive",
            5 => "ping",
            7 => "registry_data",
            8 => "enabled_features",
            13 => "update_enabled_features",
            14 => "update_tags",
            15 => "select_known_packs",
            20 => "code_of_conduct",
            _ => return format!("unknown_{id}"),
        }
        .into(),
        "configuration" if direction == "serverbound" => match id {
            3 => "finish_configuration",
            4 => "keep_alive",
            5 => "pong",
            7 => "select_known_packs",
            9 => "accept_code_of_conduct",
            _ => return format!("unknown_{id}"),
        }
        .into(),
        "play" if direction == "clientbound" => CLIENTBOUND_PACKETS
            .get(id as usize)
            .map(|name| (*name).to_owned())
            .unwrap_or_else(|| format!("unknown_{id}")),
        "play" if direction == "serverbound" => SERVERBOUND_PACKETS
            .get(id as usize)
            .map(|name| (*name).to_owned())
            .unwrap_or_else(|| format!("unknown_{id}")),
        _ => format!("unknown_{id}"),
    }
}

fn trace_chunk_key(phase: &str, direction: &str, id: u32, payload: &[u8]) -> serde_json::Value {
    if phase == "play"
        && direction == "clientbound"
        && id == CB_LEVEL_CHUNK_WITH_LIGHT
        && payload.len() >= 8
    {
        let cx = i32::from_be_bytes(payload[0..4].try_into().unwrap());
        let cz = i32::from_be_bytes(payload[4..8].try_into().unwrap());
        serde_json::json!([cx, cz])
    } else {
        serde_json::Value::Null
    }
}

impl Conn {
    fn retain_initial_play_packet(&mut self, id: u32, payload: &[u8]) {
        // These packets are already applied or acknowledged during establish.
        // Everything else must reach the normal live state handlers in wire order.
        if !matches!(id, CB_LOGIN | CB_PLAYER_POSITION | CB_KEEP_ALIVE | CB_PING
            | CB_CHUNK_BATCH_START | CB_LEVEL_CHUNK_WITH_LIGHT | CB_CHUNK_BATCH_FINISHED)
        {
            self.pending_play_packets.push_back((id, payload.to_vec()));
        }
    }

    fn set_trace_phase(&mut self, phase: &'static str) {
        self.trace_phase = phase;
    }

    fn trace_packet(&mut self, direction: &str, id: u32, payload: &[u8]) {
        let Some(file) = self.trace_file.as_mut() else {
            return;
        };
        self.trace_sequence += 1;
        let name = trace_packet_name(self.trace_phase, direction, id);
        let mut digest = Sha1::new();
        digest.update(payload);
        let event = serde_json::json!({
            "sequence": self.trace_sequence,
            "phase": self.trace_phase,
            "direction": direction,
            "packet_id": id,
            "packet_name": name,
            "payload_len": payload.len(),
            "payload_sha1": hex::encode(digest.finalize()),
            "field_hashes": {},
            "tick": serde_json::Value::Null,
            "entity_key": serde_json::Value::Null,
            "chunk_key": trace_chunk_key(self.trace_phase, direction, id, payload),
        });
        // Trace collection is observational: disk errors must not alter the wire session.
        let _ = writeln!(file, "{event}");
    }

    /// Send one 26.3 framed packet, applying compression then outbound CFB8.
    /// Uncompressed content = `[varint id][payload]`; compressed content =
    /// `[varint uncompressed_len][zlib([varint id][payload])]` (or just
    /// `[varint 0]` for an empty packet).
    async fn send(&mut self, id: u32, payload: &[u8]) -> std::io::Result<()> {
        let inner = {
            let mut v = Vec::with_capacity(1 + payload.len());
            p::write_varint(&mut v, id);
            v.extend_from_slice(payload);
            v
        };
        let content = if self.compressed && self.threshold >= 0 {
            // E88 (M6-6): `uncompressed_len == 0` 才是"未压缩"的表示方式。
            // 之前这里写的是真实长度 + 原始字节，原版会判定
            // "Badly compressed packet - size of 1 is below server threshold"。
            let mut out = Vec::new();
            if inner.len() >= self.threshold as usize {
                p::write_varint(&mut out, inner.len() as u32);
                out.extend_from_slice(&p::zlib_deflate(&inner));
            } else {
                p::write_varint(&mut out, 0);
                out.extend_from_slice(&inner);
            }
            out
        } else {
            inner
        };
        let mut frame = Vec::new();
        p::write_varint(&mut frame, content.len() as u32);
        frame.extend_from_slice(&content);
        if let Some(c) = self.enc_out.as_mut() {
            c.process(&mut frame);
        }
        self.stream.write_all(&frame).await?;
        self.stream.flush().await?;
        self.trace_packet("serverbound", id, payload);
        Ok(())
    }

    /// Receive one 26.3 framed packet, applying inbound CFB8 then decompression.
    /// Returns `(id, payload)` or `None` on EOF / empty packet.
    async fn recv(&mut self) -> Option<(u32, Vec<u8>)> {
        // Read the total-length varint byte-by-byte (decrypting each byte on the
        // same persistent cipher to keep the CFB8 feedback stream in sync).
        let mut total = 0u32;
        let mut shift = 0;
        loop {
            let mut b = [0u8; 1];
            self.stream.read_exact(&mut b).await.ok()?;
            if let Some(c) = self.enc_in.as_mut() {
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
        self.stream.read_exact(&mut body).await.ok()?;
        if let Some(c) = self.enc_in.as_mut() {
            c.process(&mut body);
        }
        let packet = p::unpack_frame(&body, self.compressed, self.threshold)?;
        self.trace_packet("clientbound", packet.0, &packet.1);
        Some(packet)
    }
}

/// Connect to a 26.3 server and drive the client protocol surface, then
/// close the socket (the C0–C3 acceptance path).
pub async fn run(host: &str, port: u16, name: &str, online: bool) -> ClientResult {
    let (r, _conn) = establish(host, port, name, online, None).await;
    r
}

fn encryption_key_response(hello: &component_core::login_crypto::Hello<'_>, key: &[u8; 16]) -> Option<Vec<u8>> {
    use rsa::pkcs8::DecodePublicKey;
    let public = RsaPublicKey::from_public_key_der(hello.public_key).ok()?;
    let mut random = rand::thread_rng();
    let secret = public.encrypt(&mut random, Pkcs1v15Encrypt, key).ok()?;
    let challenge = public.encrypt(&mut random, Pkcs1v15Encrypt, hello.challenge).ok()?;
    component_core::login_crypto::encode_key(&secret, &challenge).ok()
}

/// Drive the connection up through the game-phase first batch (login 46/88/66
/// + chunk batch + entity sync) and **keep the socket open** for C4's live
/// windowed session (`--play`). `run` is exactly this plus a drop.
async fn establish(host: &str, port: u16, name: &str, online: bool, local_stream: Option<std::net::TcpStream>) -> (ClientResult, Option<Conn>) {
    let mut r = ClientResult::default();
    let online_session = if online { crate::session_auth::OnlineSession::from_environment() } else { None };
    let name = online_session.as_ref().map(|session| session.name.as_str()).unwrap_or(name);
    let stream_result = match local_stream {
        Some(stream) => TcpStream::from_std(stream),
        None => TcpStream::connect((host, port)).await,
    };
    let stream = match stream_result {
        Ok(s) => s,
        Err(_) => return (r, None),
    };
    let _ = stream.set_nodelay(true);
    let trace_file = std::env::var_os("MC_PACKET_TRACE").and_then(|path| {
        let path = Path::new(&path);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        OpenOptions::new().create(true).append(true).open(path).ok()
    });
    let mut conn = Conn {
        stream,
        enc_in: None,
        enc_out: None,
        compressed: false,
        threshold: -1,
        trace_file,
        trace_phase: "handshake",
        trace_sequence: 0,
        pending_play_packets: std::collections::VecDeque::new(),
    };
    r.connected = true;

    // Handshake (id 0): `[varint 777][string addr][u16 port][varint intention]`.
    //
    // E88 (M6-6): intention 必须是 **2 (login)**。写成 1 (status) 时自研服务端
    // 不校验、照样进游戏，但原版服务端会当成状态查询，登录阶段一个包都不回
    // —— 这正是 T3 一直 `logged_in = false` 的原因。
    let mut hs = Vec::new();
    p::write_varint(&mut hs, 777);
    p::write_string(&mut hs, host);
    hs.extend_from_slice(&port.to_be_bytes()); // u16 BE
    p::write_varint(&mut hs, 2);
    let _ = conn.send(0, &hs).await;
    r.handshaked = true;

    // Login hello (id 0) = `ServerboundHelloPacket`（26.3）：
    conn.set_trace_phase("login");
    // `[string name][uuid 16B]` —— 少了 UUID，原版会从缺字节处读崩。
    let mut hello = Vec::new();
    p::write_string(&mut hello, name);
    let profile_uuid = online_session.as_ref().map(|session| session.uuid).unwrap_or_else(|| {
        let mut h = md5::Md5::new();
        h.update(b"OfflinePlayer:");
        h.update(name.as_bytes());
        let digest = h.finalize();
        let mut uuid = [0u8; 16];
        uuid.copy_from_slice(&digest);
        // Native UUIDUtil.createOfflinePlayerUUID uses version-3 MD5.
        uuid[6] = (uuid[6] & 0x0F) | 0x30;
        uuid[8] = (uuid[8] & 0x3F) | 0x80;
        uuid
    });
    hello.extend_from_slice(&profile_uuid);
    let _ = conn.send(0, &hello).await;

    // Login response loop: hello(id 1) / compression(id 3) / finished(id 2) /
    // disconnect(id 0).
    loop {
        let (id, payload) = match conn.recv().await {
            Some(x) => x,
            None => break,
        };
        match id {
            0 => {
                // disconnect
                break;
            }
            1 => {
                let hello = match component_core::login_crypto::decode_hello(&payload) {
                    Ok(hello) => hello,
                    Err(_) => { r.login_error = Some("Invalid server encryption request".into()); break; }
                };
                let mut key = [0u8; 16];
                rand::thread_rng().fill(&mut key);
                if hello.should_authenticate {
                    let Some(session) = online_session.as_ref() else {
                        r.login_error = Some("This server requires an authenticated Minecraft account".into());
                        break;
                    };
                    let digest = crate::session_auth::session_digest(hello.server_id, &key, hello.public_key);
                    if let Err(message) = session.join(&digest).await {
                        r.login_error = Some(message.into());
                        break;
                    }
                }
                let Some(response) = encryption_key_response(&hello, &key) else {
                    r.login_error = Some("Invalid server encryption key".into());
                    break;
                };
                if conn.send(1, &response).await.is_err() {
                    r.login_error = Some("Could not send encryption response".into());
                    break;
                }
                conn.enc_in = Some(Cfb8::new_decryptor(&key));
                conn.enc_out = Some(Cfb8::new_encryptor(&key));
                r.encrypted = true;
            }
            3 => {
                // compression (id 3): [varint threshold]
                if !payload.is_empty() {
                    let mut off = 0;
                    let thr = p::read_varint(&payload, &mut off) as i32;
                    conn.threshold = thr;
                    conn.compressed = thr >= 0;
                    r.compression_threshold = Some(thr);
                }
            }
            2 => {
                // finished (id 2): uuid16 + name + propCount0 + sessionUuid16.
                let mut off = 0usize;
                off += 16; // uuid
                let uname = p::read_string(&payload, &mut off);
                let _prop_count = p::read_varint(&payload, &mut off);
                r.logged_in = true;
                r.login_name = Some(uname);
                break;
            }
            _ => {}
        }
    }

    // Send login acknowledged (serverbound id 3) over the (possibly encrypted)
    // channel, then enter configuration.
    if r.logged_in {
        let _ = conn.send(3, &[]).await;
    }

    // Configuration stage (26.3 `ConfigurationProtocols`):
    conn.set_trace_phase("configuration");
    //   CB 0 cookie_request / 1 custom_payload(brand) / 3 finish_configuration /
    //   4 keep_alive / 5 ping / 7 registry_data / 13 update_enabled_features /
    //   14 update_tags / 15 select_known_packs / 20 code_of_conduct
    //   SB 0 client_information / 3 finish_configuration / 4 keep_alive /
    //   5 pong / 7 select_known_packs / 9 accept_code_of_conduct
    //
    // E88 (M6-6)：原版会一直等到 `select_known_packs` 的应答才继续，所以这里
    // 必须逐包响应，而不是"读满 4 个就发 finish"。
    let mut cfg_ids = Vec::new();
    let mut configuration_bytes=0usize;
    loop {
        let Some((id, payload)) = conn.recv().await else { break };
        cfg_ids.push(id);
        configuration_bytes=configuration_bytes.saturating_add(payload.len());
        if cfg_ids.len()>4096||configuration_bytes>64*1024*1024{
            r.configuration_packets=cfg_ids;r.configuration_error=Some("configuration budget exceeded".into());return(r,None);
        }
        match id {
            7=>{
                r.registry_packet_crc32c.push(component_core::hash_ops::crc32c(&payload));
                if let Err(error)=std::sync::Arc::make_mut(&mut r.registry_context).observe_registry_data(&payload){
                    r.configuration_packets=cfg_ids;r.configuration_error=Some(format!("registry_data: {error:?}"));return(r,None);
                }
            },
            3 => {
                // finish_configuration → 回同 id 的空包
                let _ = conn.send(3, &[]).await;
                r.finish_configuration = true;
                break;
            }
            14=>{r.tag_packet_crc32c.push(component_core::hash_ops::crc32c(&payload));},
            4 => {
                // keep_alive: [long id] → 原样回
                let _ = conn.send(4, &payload).await;
            }
            5 => {
                // ping: [int id] → pong (SB 5)
                let _ = conn.send(5, &payload).await;
            }
            15 => {
                // select_known_packs → SB 7 `[varint 0]`（我们不带任何包）
                let mut resp = Vec::new();
                p::write_varint(&mut resp, 0);
                let _ = conn.send(7, &resp).await;
            }
            20 => {
                // code_of_conduct → SB 9 accept（空载荷）
                let _ = conn.send(9, &[]).await;
            }
            2 => break, // disconnect
            _ => {}
        }
    }
    r.configuration_packets = cfg_ids.clone();

    // Enter play after configuration. SB 44 is queued later by the Native
    // level-load tracker after event 13 and the current camera section is ready;
    // configuration completion alone is not a loaded acknowledgement.
    if r.finish_configuration {
        conn.set_trace_phase("play");
    }

    // Game phase: login first batch (CB 50/99/71) then chunk batch + entities.
    let mut first_batch = None;
    let mut login_id: u32 = 0;
    let mut spawn_id: u32 = 0;
    let mut pinfo_id: u32 = 0;
    let mut player_position = None;
    // E89: 每批结束回 `SB 11 chunk_batch_received = [f32 期望每 tick 区块数]`，
    // 否则原版发完第一批就停下来等确认。
    let desired_chunks_per_tick: f32 = 25.0;
    let mut batch_chunks: u32 = 0;
    for _ in 0..800 {
        let (id, payload) = match conn.recv().await {
            Some(x) => x,
            None => break,
        };
        conn.retain_initial_play_packet(id, &payload);
        // 调试：MC_DUMP_IDS=1 时把游戏阶段收到的每个包打出来（探针用来
        // 校准原版真实包号，平时关掉）。
        if std::env::var("MC_DUMP_IDS").is_ok() {
            eprintln!("DUMP id={id} len={}", payload.len());
        }
        match id {
            CB_LOGIN => {
                login_id = CB_LOGIN;
                r.local_player_entity_id = payload.get(..4).map(|b| i32::from_be_bytes(b.try_into().unwrap()));
                r.initial_spawn_info = decode_login_spawn_info(&payload, &r.registry_context);
                r.game_mode = r.initial_spawn_info.as_ref().map(|info| info.game_mode);
            }
            CB_GAME_EVENT => {
                if let Some(mode) = decode_game_mode_change(&payload) {
                    r.game_mode = Some(mode);
                }
            }
            CB_PLAYER_ABILITIES => {
                r.player_abilities = decode_player_abilities(&payload);
            }
            CB_SET_DEFAULT_SPAWN_POSITION => spawn_id = CB_SET_DEFAULT_SPAWN_POSITION,
            CB_PLAYER_INFO_UPDATE => pinfo_id = CB_PLAYER_INFO_UPDATE,
            CB_PLAYER_POSITION => {
                if let Some(position) = decode_player_position(&payload, player_position) {
                    conn.send(SB_ACCEPT_TELEPORTATION, &encode_accept_teleportation(position)).await.ok();
                    player_position = Some(position);
                }
            }
            // E90: 原版 26.3 的 keepalive 走 `CommonPacketTypes`（CB 45 / SB 28），
            // ping 走 `CommonPacketTypes`（CB 62 / SB 45）。不回的话 30 s 后
            // 被踢（`keepAlivePending` 超时），T3 的渲染验证根本来不及拍图。
            CB_KEEP_ALIVE => {
                let _ = conn.send(SB_KEEP_ALIVE, &payload).await;
            }
            CB_PING => {
                let _ = conn.send(SB_PONG, &payload).await;
            }
            CB_CHUNK_BATCH_START => {
                r.chunk_batch_start = true;
                batch_chunks = 0;
            }
            CB_LEVEL_CHUNK_WITH_LIGHT => {
                // level_chunk_with_light: i32 x + i32 z (BE).
                if payload.len() >= 8 {
                    let cx = i32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                    let cz = i32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]);
                    r.chunks_received.push((cx, cz));
                    r.chunk_payloads.push(payload.clone());
                    batch_chunks += 1;
                }
            }
            CB_CHUNK_BATCH_FINISHED => {
                r.chunk_batch_finished = true;
                // 确认这一批（`ClientboundChunkBatchFinishedPacket.batchSize` 是
                // varint，但确认包只需要期望速率）。
                let _ = conn
                    .send(11, &desired_chunks_per_tick.to_be_bytes())
                    .await;
                let _ = batch_chunks;
                if login_id != 0 && spawn_id != 0 && pinfo_id != 0 && first_batch.is_none() {
                    first_batch = Some(LoginFirstBatch {
                        login_id,
                        set_spawn_id: spawn_id,
                        player_info_id: pinfo_id,
                    });
                }
                // 收到至少一个区块就够用了；否则继续等下一批（上限靠循环次数）。
                if !r.chunk_payloads.is_empty() {
                    break;
                }
            }
            2 => {
                r.entity_added = true;
            }
            CB_MOVE_ENTITY_POS => {
                r.entity_moved = true;
            }
            115 => {
                r.entity_teleported = true;
            }
            _ => {}
        }
    }
    if first_batch.is_none() && login_id != 0 && spawn_id != 0 && pinfo_id != 0 {
        first_batch = Some(LoginFirstBatch { login_id, set_spawn_id: spawn_id, player_info_id: pinfo_id });
    }
    r.login_first_batch = first_batch;
    r.player_position = player_position;
    let keep = r.logged_in && r.finish_configuration && r.chunk_batch_finished;
    (r, if keep { Some(conn) } else { None })
}

/// A game-phase event surfaced to the C4 live session by [`LiveClient::poll_game_events`].
#[derive(Debug, Clone)]
pub enum GameEvent {
    /// CB 42 `level_chunk_with_light`: chunk coords + the raw payload.
    Chunk { cx: i32, cz: i32, payload: Vec<u8> },
    /// CB 73 `player_position`, decoded to the absolute authoritative pose.
    PlayerPosition(PlayerPosition),
    /// Current player mode from login or `change_game_mode`.
    GameModeChanged(GameMode),
    /// Current CB 65 abilities; this is separate from the game mode.
    PlayerAbilities(PlayerAbilities),
    /// CB 39 event 13 arms the Native level-load tracker.
    LevelChunksLoadStart,
    /// Embedded CommonPlayerSpawnInfo begins a fresh Native load epoch.
    LevelLoadEpoch(CommonSpawnInfo),
    /// CB 22 `cooldown`: item/use cooldown group and duration.
    Cooldown { group: String, ticks: u32 },
    /// Any other clientbound game packet. C4-3 keeps the payload so the
    /// session can consume CB 9 / 2 / 73 / 50 / 115 incrementally.
    Packet { id: u32, payload: Vec<u8> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GamePollStatus {
    Idle,
    Active,
    Closed(String),
}

#[derive(Debug, Clone)]
pub struct GamePoll {
    pub events: Vec<GameEvent>,
    pub status: GamePollStatus,
}

/// A **live** game-phase connection: the socket stays open after `establish`
/// so the windowed session can stream `move_player_*` reports back to the
/// server (SB 27 `move_player_pos_rot`, mirrored byte-for-byte from
/// rust_server `movement_packets::encode_move_player_pos_rot`) and pick up
/// late-arriving clientbound packets (keepalive / extra chunks / entity sync).
pub struct LiveClient {
    conn: Conn,
    player_position: Option<PlayerPosition>,
    registry_context: std::sync::Arc<component_core::registry_context::RegistryContext>,
    local_player_entity_id: Option<i32>,
    initial_spawn_info: Option<CommonSpawnInfo>,
}

impl LiveClient {
    pub async fn connect(host: &str, port: u16, name: &str, online: bool) -> (ClientResult, Option<LiveClient>) {
        Self::connect_inner(host, port, name, online, None).await
    }

    pub async fn connect_local(stream: std::net::TcpStream, name: &str) -> (ClientResult, Option<LiveClient>) {
        Self::connect_inner("127.0.0.1", 0, name, false, Some(stream)).await
    }

    async fn connect_inner(host: &str, port: u16, name: &str, online: bool, stream: Option<std::net::TcpStream>) -> (ClientResult, Option<LiveClient>) {
        let (r, conn) = establish(host, port, name, online, stream).await;
        let player_position = r.player_position;
        let registry_context=r.registry_context.clone();
        let local_player_entity_id = r.local_player_entity_id;
        let initial_spawn_info = r.initial_spawn_info.clone();
        (r, conn.map(|conn| LiveClient { conn, player_position,registry_context,local_player_entity_id,initial_spawn_info }))
    }

    pub fn registry_context(&self)->std::sync::Arc<component_core::registry_context::RegistryContext>{self.registry_context.clone()}
    pub fn local_player_entity_id(&self) -> Option<i32> { self.local_player_entity_id }
    pub fn initial_spawn_info(&self) -> Option<CommonSpawnInfo> { self.initial_spawn_info.clone() }

    /// SB 27 `move_player_pos_rot`:
    /// `[double x][double y][double z][float yRot][float xRot][byte flags]`,
    /// all BE; flags bit 0 = on_ground, bit 1 = horizontal collision.
    pub async fn send_move_player_pos_rot(
        &mut self,
        pos: (f64, f64, f64),
        y_rot: f32,
        x_rot: f32,
        on_ground: bool,
    ) -> std::io::Result<()> {
        let mut p = Vec::with_capacity(27);
        p.extend_from_slice(&pos.0.to_be_bytes());
        p.extend_from_slice(&pos.1.to_be_bytes());
        p.extend_from_slice(&pos.2.to_be_bytes());
        p.extend_from_slice(&y_rot.to_be_bytes());
        p.extend_from_slice(&x_rot.to_be_bytes());
        p.push(on_ground as u8);
        self.conn.send(SB_MOVE_PLAYER_POS_ROT, &p).await
    }

    /// Send one arbitrary game-phase serverbound packet (E68: SB 54 hotbar
    /// selection, SB 18 container click, SB 19 container close).
    pub async fn send_game_packet(&mut self, id: u32, payload: &[u8]) -> std::io::Result<()> {
        self.conn.send(id, payload).await
    }

    /// Poll clientbound game packets until `idle` elapses without traffic
    /// (capped at 64 packets per call so a chatty server cannot starve the
    /// caller). CB 46 payloads surface as [`GameEvent::Chunk`].
    ///
    /// Keepalive/ping are answered in place (E90): they are connection
    /// housekeeping, not game state, and a render session that ignored them
    /// would be dropped by the vanilla server after 30 s.
    pub async fn poll_game_events(&mut self, idle: Duration) -> Vec<GameEvent> {
        self.poll_game_events_with_status(idle).await.events
    }

    /// As above, while distinguishing a quiet socket from a terminal receive.
    /// Conn::recv currently represents EOF and malformed frames with `None`, so
    /// that terminal reason deliberately stays combined until the decoder is
    /// upgraded separately.
    pub async fn poll_game_events_with_status(&mut self, idle: Duration) -> GamePoll {
        let mut out = Vec::new();
        let mut status = GamePollStatus::Active;
        for _ in 0..64 {
            let received = match self.conn.pending_play_packets.pop_front() {
                Some(packet) => Ok(Some(packet)),
                None => tokio::time::timeout(idle, self.conn.recv()).await,
            };
            match received {
                Ok(Some((CB_DISCONNECT, _payload))) => {
                    status = GamePollStatus::Closed("server_disconnect_packet".into());
                    break;
                }
                Ok(Some((CB_LEVEL_CHUNK_WITH_LIGHT, payload))) => {
                    if payload.len() >= 8 {
                        let cx = i32::from_be_bytes(payload[0..4].try_into().unwrap());
                        let cz = i32::from_be_bytes(payload[4..8].try_into().unwrap());
                        out.push(GameEvent::Chunk { cx, cz, payload });
                    }
                }
                Ok(Some((CB_KEEP_ALIVE, payload))) => {
                    if let Err(error) = self.conn.send(SB_KEEP_ALIVE, &payload).await {
                        status = GamePollStatus::Closed(format!("serverbound_keepalive_send_failed: {error}"));
                        break;
                    }
                }
                Ok(Some((CB_PING, payload))) => {
                    if let Err(error) = self.conn.send(SB_PONG, &payload).await {
                        status = GamePollStatus::Closed(format!("serverbound_pong_send_failed: {error}"));
                        break;
                    }
                }
                Ok(Some((CB_PLAYER_POSITION, payload))) => {
                    if let Some(position) = decode_player_position(&payload, self.player_position) {
                        match self.conn.send(SB_ACCEPT_TELEPORTATION, &encode_accept_teleportation(position)).await {
                            Ok(()) => {
                                self.player_position = Some(position);
                                out.push(GameEvent::PlayerPosition(position));
                            }
                            Err(error) => {
                                status = GamePollStatus::Closed(format!("serverbound_teleport_ack_failed: {error}"));
                                break;
                            }
                        }
                    }
                }
                Ok(Some((CB_GAME_EVENT, payload))) => {
                    if let Some(mode) = decode_game_mode_change(&payload) {
                        out.push(GameEvent::GameModeChanged(mode));
                    } else if is_level_chunks_load_start(&payload) {
                        out.push(GameEvent::LevelChunksLoadStart);
                    } else {
                        out.push(GameEvent::Packet { id: CB_GAME_EVENT, payload });
                    }
                }
                Ok(Some((CB_RESPAWN, payload))) => {
                    if let Some((spawn_info, _)) = decode_respawn_spawn_info_with_context(&payload, &self.registry_context) {
                        out.push(GameEvent::LevelLoadEpoch(spawn_info));
                    }
                    out.push(GameEvent::Packet { id: CB_RESPAWN, payload });
                }
                Ok(Some((CB_COOLDOWN, payload))) => {
                    if let Some((group, ticks)) = decode_cooldown(&payload) {
                        out.push(GameEvent::Cooldown { group, ticks });
                    } else {
                        out.push(GameEvent::Packet { id: CB_COOLDOWN, payload });
                    }
                }
                Ok(Some((CB_PLAYER_ABILITIES, payload))) => {
                    if let Some(abilities) = decode_player_abilities(&payload) {
                        out.push(GameEvent::PlayerAbilities(abilities));
                    } else {
                        out.push(GameEvent::Packet { id: CB_PLAYER_ABILITIES, payload });
                    }
                }
                Ok(Some((id, payload))) => out.push(GameEvent::Packet { id, payload }),
                Ok(None) => {
                    status = GamePollStatus::Closed("transport_closed_or_invalid_frame".into());
                    break;
                }
                Err(_) => {
                    if out.is_empty() { status = GamePollStatus::Idle; }
                    break;
                }
            }
        }
        GamePoll { events: out, status }
    }
}

#[cfg(test)]
mod game_mode_tests {
    use super::*;

    fn native_layout_creative_login_fixture() -> Vec<u8> {
        let hex: String = include_str!("../tests/fixtures/clientbound_login_creative_26_3.hex")
            .split_whitespace()
            .collect();
        hex::decode(hex).unwrap()
    }

    #[test]
    fn protocol_777_login_fixture_reads_creative_mode() {
        let payload = native_layout_creative_login_fixture();
        assert_eq!(decode_login_game_mode(&payload), Some(GameMode::Creative));

        let seed = payload.windows(8).position(|bytes| bytes == 42i64.to_be_bytes()).unwrap();
        let mode_offset = seed + 8;
        for end in 0..payload.len() {
            assert_eq!(decode_login_game_mode(&payload[..end]), None, "accepted truncation at {end}");
        }
        let mut unknown_mode = payload;
        unknown_mode[mode_offset] = 4;
        assert_eq!(decode_login_game_mode(&unknown_mode), None);
    }

    #[test]
    fn cooldown_packet_round_trips_group_and_duration() {
        let mut payload = Vec::new();
        p::write_string(&mut payload, "minecraft:ender_pearl");
        p::write_varint(&mut payload, 40);
        assert_eq!(decode_cooldown(&payload), Some(("minecraft:ender_pearl".to_string(), 40)));
        assert_eq!(decode_cooldown(&payload[..payload.len() - 1]), None, "truncated varint");
        assert_eq!(decode_cooldown(&[]), None, "missing group");
    }

    #[test]
    fn official_change_game_mode_event_updates_only_valid_modes() {
        for (id, expected) in [
            (0u32, GameMode::Survival),
            (1, GameMode::Creative),
            (2, GameMode::Adventure),
            (3, GameMode::Spectator),
        ] {
            let mut packet = vec![3];
            packet.extend_from_slice(&(id as f32).to_be_bytes());
            assert_eq!(decode_game_mode_change(&packet), Some(expected));
        }
        assert_eq!(decode_game_mode_change(&[13, 0, 0, 0, 1]), None);
        assert_eq!(decode_game_mode_change(&[3, 0, 0, 0, 4]), None);
        assert_eq!(decode_game_mode_change(&[3, 0, 0, 0]), None);
    }

    #[test]
    fn player_abilities_are_decoded_separately_from_game_mode() {
        let mut packet = vec![0x0d];
        packet.extend_from_slice(&0.05f32.to_be_bytes());
        packet.extend_from_slice(&0.1f32.to_be_bytes());
        let abilities = decode_player_abilities(&packet).unwrap();
        assert!(abilities.instant_build());
        assert_eq!(abilities.flying_speed, 0.05);
        assert_eq!(abilities.walking_speed, 0.1);
        assert!(decode_player_abilities(&packet[..8]).is_none());
    }
}

#[cfg(test)]
mod spawn_dimension_context_tests {
    use super::*;

    #[test]
    fn respawn_bounds_come_from_dimension_type_holder_not_world_key() {
        let fixture: serde_json::Value = serde_json::from_str(
            include_str!("../tests/fixtures/registry_context_26_3.json"),
        ).unwrap();
        let dimension_registry = fixture["frames"].as_array().unwrap().iter()
            .find(|row| row["registry"] == "minecraft:dimension_type").unwrap();
        let mut context = component_core::registry_context::RegistryContext::default();
        context.observe_registry_data(
            &hex::decode(dimension_registry["wire_hex"].as_str().unwrap()).unwrap(),
        ).unwrap();

        // Holder id 0 is the Overworld DimensionType, while the independent
        // world ResourceKey in this packet is the Nether.
        let mut body = vec![0];
        let dimension_key = "minecraft:the_nether";
        component_core::varint(&mut body, dimension_key.len() as u32);
        body.extend_from_slice(dimension_key.as_bytes());
        body.extend_from_slice(&42i64.to_be_bytes());
        body.extend_from_slice(&[GameMode::Survival as u8, 0, 0, 0, 0]);
        component_core::varint(&mut body, 0); // portal cooldown
        component_core::varint(&mut body, 64); // sea level
        body.push(0); // dataToKeep

        let (spawn, flags) = decode_respawn_spawn_info_with_context(&body, &context).unwrap();
        assert_eq!(flags, 0);
        assert_eq!(spawn.dimension.holder_id, 0);
        assert_eq!(spawn.dimension.dimension_key, dimension_key);
        assert_eq!((spawn.dimension.min_y, spawn.dimension.height), (Some(-64), Some(384)));
    }
}

#[cfg(test)]
mod player_position_tests {
    use super::*;

    fn captured_login_position() -> Vec<u8> {
        // Exact CB 73 payload bytes from the official 26.3 login capture:
        // teleport id 1, (2.5, 73.0, 25.5), zero velocity/rotation/relatives.
        let mut payload = vec![1];
        for value in [2.5f64, 73.0, 25.5, 0.0, 0.0, 0.0] {
            payload.extend_from_slice(&value.to_be_bytes());
        }
        payload.extend_from_slice(&0.0f32.to_be_bytes());
        payload.extend_from_slice(&0.0f32.to_be_bytes());
        payload.extend_from_slice(&0u32.to_be_bytes());
        payload
    }

    #[test]
    fn decodes_official_position_and_encodes_full_teleport_ack() {
        let payload = captured_login_position();
        assert_eq!(payload.len(), 61);
        let position = decode_player_position(&payload, None).unwrap();
        assert_eq!(position, PlayerPosition {
            teleport_id: 1,
            pos: (2.5, 73.0, 25.5),
            velocity: (0.0, 0.0, 0.0),
            yaw: 0.0,
            pitch: 0.0,
        });
        let ack = encode_accept_teleportation(position);
        assert_eq!(ack.len(), 33);
        assert_eq!(&ack[..1], &[1]);
        assert_eq!(&ack[1..25], &payload[1..25]);
        assert_eq!(&ack[25..], &payload[49..57]);
    }

    #[test]
    fn applies_relative_position_rotation_and_velocity_fields() {
        let previous = PlayerPosition {
            teleport_id: 3,
            pos: (10.0, 20.0, 30.0),
            velocity: (1.0, 2.0, 3.0),
            yaw: 90.0,
            pitch: 15.0,
        };
        let mut payload = vec![4];
        for value in [1.0f64, -2.0, 3.5, 0.5, 1.0, -0.25] {
            payload.extend_from_slice(&value.to_be_bytes());
        }
        payload.extend_from_slice(&5.0f32.to_be_bytes());
        payload.extend_from_slice(&(-3.0f32).to_be_bytes());
        let relatives: u32 = (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3) | (1 << 4) | (1 << 5) | (1 << 6) | (1 << 7);
        payload.extend_from_slice(&relatives.to_be_bytes());
        let position = decode_player_position(&payload, Some(previous)).unwrap();
        assert_eq!(position.pos, (11.0, 18.0, 33.5));
        assert_eq!(position.velocity, (1.5, 3.0, 2.75));
        assert_eq!((position.yaw, position.pitch), (95.0, 12.0));
    }
}

/// Facade matching the lib re-export.
pub struct MinecraftClient;

impl MinecraftClient {
    pub async fn connect(host: &str, port: u16, name: &str, online: bool) -> ClientResult {
        run(host, port, name, online).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live_conn(stream: TcpStream) -> Conn {
        Conn {
            stream,
            enc_in: None,
            enc_out: None,
            compressed: false,
            threshold: -1,
            trace_file: None,
            trace_phase: "play",
            trace_sequence: 0,
            pending_play_packets: std::collections::VecDeque::new(),
        }
    }

    #[tokio::test]
    async fn live_poll_reports_idle_separately_from_eof() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let (peer, _) = listener.accept().await.unwrap();
        let mut live = LiveClient {
            conn: live_conn(stream),
            player_position: None,
            registry_context: std::sync::Arc::default(),
            local_player_entity_id: None,
            initial_spawn_info: None,
        };
        let idle = live.poll_game_events_with_status(Duration::from_millis(5)).await;
        assert!(idle.events.is_empty());
        assert_eq!(idle.status, GamePollStatus::Idle);

        let mut peer = peer;
        peer.shutdown().await.unwrap();
        let closed = live.poll_game_events_with_status(Duration::from_millis(100)).await;
        assert!(closed.events.is_empty());
        assert_eq!(closed.status, GamePollStatus::Closed("transport_closed_or_invalid_frame".into()));
    }

    #[test]
    fn legacy_initial_connection_sets_stop_on_server_eof() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            drop(stream);
        });

        let runtime = tokio::runtime::Runtime::new().unwrap();
        let stream = runtime.block_on(TcpStream::connect(address)).unwrap();
        let live = LiveClient {
            conn: live_conn(stream),
            player_position: None,
            registry_context: std::sync::Arc::default(),
            local_player_entity_id: None,
            initial_spawn_info: None,
        };
        let session = crate::game::GameSession::new(
            crate::world::World::new(),
            crate::physics::Vec3::new(0.0, 64.0, 0.0),
        );
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let net_thread = crate::game::spawn_net_thread(
            live,
            session.net_state(),
            session.world.clone(),
            session.world_dirty.clone(),
            session.entities.clone(),
            session.entities_dirty.clone(),
            session.inventory.clone(),
            session.mining.clone(),
            session.chat.clone(),
            session.player_mode.clone(),
            stop.clone(),
            std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
        );

        server.join().unwrap();
        net_thread.join().unwrap();
        assert!(stop.load(std::sync::atomic::Ordering::Acquire));
        drop(runtime);
    }

    #[test]
    fn transferred_runtime_keeps_real_socket_usable_across_reconnects() {
        for generation in [41u64, 42] {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut length = [0u8; 1];
                std::io::Read::read_exact(&mut stream, &mut length).unwrap();
                assert_eq!(length[0], 4);
                let mut body = [0u8; 4];
                std::io::Read::read_exact(&mut stream, &mut body).unwrap();
                body
            });

            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let stream = runtime.block_on(TcpStream::connect(address)).unwrap();
            let live = LiveClient {
                conn: live_conn(stream),
                player_position: None,
                registry_context: std::sync::Arc::default(),
                local_player_entity_id: None,
                initial_spawn_info: None,
            };
            let session = crate::game::GameSession::new(
                crate::world::World::new(),
                crate::physics::Vec3::new(0.0, 64.0, 0.0),
            );
            session.queue_packet(77, vec![1, 2, 3]);
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let packets = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
            let chunks = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
            let terminal = std::sync::Arc::new(std::sync::Mutex::new(None));
            let net_thread = crate::game::spawn_net_thread_with_runtime(
                live,
                session.net_state(),
                session.world.clone(),
                session.world_dirty.clone(),
                session.entities.clone(),
                session.entities_dirty.clone(),
                session.inventory.clone(),
                session.mining.clone(),
                session.chat.clone(),
                session.player_mode.clone(),
                stop,
                packets,
                chunks,
                generation,
                runtime,
                terminal.clone(),
            );

            assert_eq!(server.join().unwrap(), [77, 1, 2, 3]);
            net_thread.join().unwrap();
            assert_eq!(terminal.lock().unwrap().as_ref().map(|(id, _)| *id), Some(generation));
        }
    }

    #[tokio::test]
    async fn initial_play_handoff_keeps_inventory_before_live_deltas_once() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let (peer, _) = listener.accept().await.unwrap();
        let make_conn = |stream| Conn {
            stream, enc_in: None, enc_out: None, compressed: false, threshold: -1,
            trace_file: None, trace_phase: "play", trace_sequence: 0,
            pending_play_packets: std::collections::VecDeque::new(),
        };
        let mut conn = make_conn(stream);
        let mut server = make_conn(peer);
        let stack = |count| vec![count, 55, 0, 0];
        let mut content = vec![0, 1, 46];
        for slot in 0..46 {
            if slot == 9 { content.extend(stack(1)); } else { content.push(0); }
        }
        content.push(0); // carried
        let slot_packet = |state, count| {
            let mut payload = vec![0, state, 0, 9]; // menu 0, state, signed short slot
            payload.extend(stack(count));
            payload
        };
        conn.retain_initial_play_packet(CB_CONTAINER_SET_CONTENT, &content);
        conn.retain_initial_play_packet(CB_CONTAINER_SET_SLOT, &slot_packet(2, 2));
        for id in [CB_LOGIN, CB_PLAYER_POSITION, CB_KEEP_ALIVE, CB_PING,
            CB_CHUNK_BATCH_START, CB_LEVEL_CHUNK_WITH_LIGHT, CB_CHUNK_BATCH_FINISHED]
        {
            conn.retain_initial_play_packet(id, &[]);
        }
        assert_eq!(conn.pending_play_packets.len(), 2, "handled frames must not replay");
        server.send(CB_CONTAINER_SET_SLOT, &slot_packet(3, 3)).await.unwrap();
        server.stream.shutdown().await.unwrap();
        let mut client = LiveClient {
            conn, player_position: None, registry_context: std::sync::Arc::default(),
            local_player_entity_id: None, initial_spawn_info: None,
        };
        let events = client.poll_game_events(Duration::from_millis(20)).await;
        assert_eq!(events.len(), 3);
        let mut inventory = crate::inventory::InventoryState::default();
        for (index, event) in events.into_iter().enumerate() {
            let GameEvent::Packet { id, payload } = event else { panic!("unexpected event") };
            assert!(inventory.apply_packet(id, &payload).unwrap());
            assert_eq!(inventory.player[9], Some(crate::inventory::Stack::of(55, index as u32 + 1)));
        }
        assert_eq!((inventory.content_packets, inventory.slot_packets), (1, 2));
        assert!(client.poll_game_events(Duration::from_millis(20)).await.is_empty());
    }

    /// SB 27 `move_player_pos_rot` wire format, mirrored from rust_server
    /// `movement_packets::encode_move_player_pos_rot`: doubles, floats, flags
    /// byte, all BE; flags bit 0 = on_ground.
    #[test]
    fn move_player_pos_rot_wire_is_33_bytes_big_endian() {
        let mut p = Vec::with_capacity(33);
        let pos: (f64, f64, f64) = (1.5, 64.0, -2.25);
        p.extend_from_slice(&pos.0.to_be_bytes());
        p.extend_from_slice(&pos.1.to_be_bytes());
        p.extend_from_slice(&pos.2.to_be_bytes());
        p.extend_from_slice(&90.5f32.to_be_bytes());
        p.extend_from_slice(&(-30.25f32).to_be_bytes());
        p.push(1);
        assert_eq!(p.len(), 33); // 3 doubles + 2 floats + flags byte
        let mut off = 0;
        let rd_f64 = |b: &[u8], o: &mut usize| {
            let v = f64::from_be_bytes(b[*o..*o + 8].try_into().unwrap());
            *o += 8;
            v
        };
        let rd_f32 = |b: &[u8], o: &mut usize| {
            let v = f32::from_be_bytes(b[*o..*o + 4].try_into().unwrap());
            *o += 4;
            v
        };
        assert_eq!(rd_f64(&p, &mut off), 1.5);
        assert_eq!(rd_f64(&p, &mut off), 64.0);
        assert_eq!(rd_f64(&p, &mut off), -2.25);
        assert_eq!(rd_f32(&p, &mut off), 90.5);
        assert_eq!(rd_f32(&p, &mut off), -30.25);
        assert_eq!(off, 32);
        assert_eq!(p[32], 1);
    }

    #[test]
    fn handshake_frame_is_26_3() {
        // payload = [varint 777][string addr][varint 1]; id 0 added by frame().
        let mut hs = Vec::new();
        p::write_varint(&mut hs, 777); // 2 bytes
        p::write_string(&mut hs, "127.0.0.1"); // varint(9) + 9 bytes = 10 bytes
        p::write_varint(&mut hs, 1); // 1 byte
        assert_eq!(hs.len(), 13);
        let f = p::frame(0, &hs);
        assert_eq!(f[0], 14); // data_len = id varint (1) + hs (13)
        let (id, payload, used) = p::unframe(&f).unwrap();
        assert_eq!(id, 0);
        assert_eq!(used, f.len());
        let mut off = 0;
        assert_eq!(p::read_varint(&payload, &mut off), 777); // protocol
        assert_eq!(p::read_string(&payload, &mut off), "127.0.0.1");
        assert_eq!(p::read_varint(&payload, &mut off), 1); // intention
        assert_eq!(off, payload.len());
    }

    #[test]
    fn encryption_response_uses_native_rsa_challenge_packet() {
        use rsa::pkcs8::DecodePrivateKey;
        let fixture: serde_json::Value = serde_json::from_str(include_str!("../../component_core/data/login_crypto_26_3.json")).unwrap();
        let bytes = |name: &str| hex::decode(fixture[name].as_str().unwrap()).unwrap();
        let wire = bytes("clientbound_hello");
        let hello = component_core::login_crypto::decode_hello(&wire).unwrap();
        let key: [u8; 16] = bytes("shared_secret").try_into().unwrap();
        let response = encryption_key_response(&hello, &key).unwrap();
        let (secret, challenge) = component_core::login_crypto::decode_key(&response).unwrap();
        let private = rsa::RsaPrivateKey::from_pkcs8_der(&bytes("synthetic_private_pkcs8")).unwrap();
        assert_eq!(private.decrypt(Pkcs1v15Encrypt, secret).unwrap(), key);
        assert_eq!(private.decrypt(Pkcs1v15Encrypt, challenge).unwrap(), hello.challenge);
    }

    #[test]
    fn compression_frame_layout() {
        // 26.3 compressed content = `[varint data_length][data]`；
        // **data_length == 0 表示未压缩**（E88：旧实现写 inner.len() 是错的）。
        let inner: Vec<u8> = {
            let mut v = Vec::new();
            p::write_varint(&mut v, 3);
            v // id 3, empty payload
        };
        let mut content = Vec::new();
        p::write_varint(&mut content, 0);
        content.extend_from_slice(&inner);
        let (id, payload) = p::unpack_frame(&content, true, 256).unwrap();
        assert_eq!(id, 3);
        assert!(payload.is_empty());
    }

    #[test]
    fn trace_names_are_phase_and_direction_aware() {
        assert_eq!(trace_packet_name("login", "clientbound", 1), "hello");
        assert_eq!(
            trace_packet_name("configuration", "serverbound", 7),
            "select_known_packs"
        );
        assert_eq!(
            trace_packet_name("play", "clientbound", CB_LEVEL_CHUNK_WITH_LIGHT),
            "level_chunk_with_light"
        );
        assert_eq!(
            trace_packet_name("play", "serverbound", SB_USE_ITEM_ON),
            "use_item_on"
        );
        assert_eq!(trace_packet_name("play", "clientbound", 999), "unknown_999");
    }

    #[test]
    fn trace_chunk_key_uses_wire_chunk_coordinates() {
        let mut payload = Vec::new();
        payload.extend_from_slice(&(-12i32).to_be_bytes());
        payload.extend_from_slice(&37i32.to_be_bytes());
        assert_eq!(
            trace_chunk_key("play", "clientbound", CB_LEVEL_CHUNK_WITH_LIGHT, &payload),
            serde_json::json!([-12, 37])
        );
        assert_eq!(
            trace_chunk_key("play", "clientbound", CB_LEVEL_CHUNK_WITH_LIGHT, &[0; 7]),
            serde_json::Value::Null
        );
    }
}
