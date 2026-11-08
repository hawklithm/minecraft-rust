//! E75 — 死亡与重生（M1-3）：`ServerPlayer#die` / `#respawn` 的线格式与服务端状态。
//!
//! 在此之前 `health == 0` 只是一个数字：没有死亡动画、没有死亡消息、不掉落物品，
//! 也没有 `respawn`(CB 75) —— 原版客户端会停在死亡屏（它自己根据 `set_health`
//! 的 0 值弹屏），发 `client_command(PERFORM_RESPAWN)`（SB 12）过来，服务端却不理。
//!
//! Vanilla reference points（`work/jadx-out/sources`，26.3）：
//!  - `ServerPlayer#die`：`dropAllDeathLoot`（非 `keepInventory` 时掉落整包）
//!    → 死亡消息（`DamageSource#getLocalizedDeathMessage` 用 `death.attack.<type>`
//!    翻译键）→ `broadcastEntityEvent(this, 3)`（死亡动画）→ 等待客户端重生请求。
//!  - `ClientboundEntityEventPacket#write` = `[int entityId][byte eventId]`，
//!    死亡动画 eventId = **3**（`EntityEvent.DEATH`）。
//!  - `ClientboundSystemChatPacket` = `[Component][bool overlay]`
//!    （`ClientboundSystemChatPacket.java:18-24`）；`ComponentSerialization.TRUSTED_STREAM_CODEC`
//!    接受裸 NBT 字符串作为 literal 文本（本仓 `containers.rs` 的标题也用同一招）。
//!  - `ServerboundClientCommandPacket` = `[varint Action]`，`PERFORM_RESPAWN = 0`、
//!    `REQUEST_STATS = 1`（`ServerboundClientCommandPacket$Action`）。
//!  - `ClientboundRespawnPacket` = `[CommonPlayerSpawnInfo][byte dataToKeep]`
//!    （`ClientboundRespawnPacket.java:15-25`），`dataToKeep`：1 保持属性修饰符、
//!    2 保持实体数据。
//!  - `ClientboundPlayerPositionPacket` = `[varint teleportId][Vec3 pos][Vec3 delta]
//!    [f32 yRot][f32 xRot][int relativeFlags]`
//!    （`ClientboundPlayerPositionPacket` + `PositionMoveRotation.STREAM_CODEC`；
//!    `Relative` 的位：X=0 Y=1 Z=2 Y_ROT=3 X_ROT=4 …）。重生后必须紧跟这个包，
//!    否则客户端留在原地。
//!
//! **有界声明**：
//! 1. 死亡消息发的是**字面文本**（`"Steve was slain"`），不是
//!    `{"translate":"death.attack.generic"}` —— 翻译组件需要 NBT 复合构造，
//!    属 M5 的 UI 面；原版客户端会原样显示这行英文。
//! 2. 掉落是「整包原地掉落」（每槽一个掉落物实体，CB 2 由 tick 广播），
//!    没有 `keepInventory` 开关、没有随机散射速度、没有经验掉落。
//! 3. 重生位置固定为世界出生点（0.5, 64, 0.5），没有床/重生锚。

use crate::protocol as p;

/// `EntityEvent.DEATH` —— CB 32 的 eventId。
pub const ENTITY_EVENT_DEATH: u8 = 3;
/// `ServerboundClientCommandPacket.Action.PERFORM_RESPAWN`。
pub const CLIENT_COMMAND_PERFORM_RESPAWN: u32 = 0;
/// `ClientboundRespawnPacket.KEEP_*`。
pub const KEEP_NOTHING: u8 = 0;
/// `Relative.SET_STREAM_CODEC` 的空集。
pub const RELATIVE_NONE: i32 = 0;
/// 重生落点（= `set_default_spawn_position` 广播的 BlockPos(0,64,0) 中心）。
pub const WORLD_SPAWN: (f64, f64, f64) = (0.5, 64.0, 0.5);

/// `DamageSource#getLocalizedDeathMessage` 用的翻译键。
pub fn death_message_key(damage_type: &str) -> String {
    format!("death.attack.{damage_type}")
}

/// 死亡消息的**字面文本**（本仓不发翻译组件，见模块头的边界 1）。
///
/// vanilla 的英文兜底大致是 `"<name> was slain"` / `"<name> was slain by <type>"`；
/// 这里退化成 `<name> was slain (<type>)`，保证每种伤害都能区分。
pub fn death_message(player_name: &str, damage_type: &str) -> String {
    if damage_type == "generic" {
        format!("{player_name} was slain")
    } else {
        format!("{player_name} was slain ({damage_type})")
    }
}

/// CB 32 `entity_event`：`[int entityId][byte eventId]`。
pub fn encode_entity_event(entity_id: i32, event_id: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(5);
    out.extend_from_slice(&entity_id.to_be_bytes());
    out.push(event_id);
    out
}

/// CB 111 `system_chat`：`[Component][bool overlay]`。
///
/// 组件用裸字符串（`containers.rs` 的标题同理）：TAG_String = `0x08` +
/// 大端 `u16` 长度 + UTF-8 字节。
pub fn encode_system_chat(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(8); // TAG_String
    let bytes = text.as_bytes();
    out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
    out.extend_from_slice(bytes);
    out.push(0); // overlay = false
    out
}

/// CB 68 `player_position`：
/// `[varint teleportId][3×f64 pos][3×f64 delta][f32 yRot][f32 xRot][int relatives]`。
pub fn encode_player_position(
    teleport_id: u32,
    pos: (f64, f64, f64),
    delta: (f64, f64, f64),
    yaw: f32,
    pitch: f32,
    relatives: i32,
) -> Vec<u8> {
    let mut out = Vec::new();
    p::write_varint(&mut out, teleport_id);
    for value in [pos.0, pos.1, pos.2] {
        out.extend_from_slice(&value.to_be_bytes());
    }
    for value in [delta.0, delta.1, delta.2] {
        out.extend_from_slice(&value.to_be_bytes());
    }
    out.extend_from_slice(&yaw.to_be_bytes());
    out.extend_from_slice(&pitch.to_be_bytes());
    out.extend_from_slice(&relatives.to_be_bytes());
    out
}

/// SB 37 `player_command`：`[varint entityId][varint Action][varint data]`。
///
/// `Action`（`ServerboundPlayerCommandPacket$Action`）：0 `STOP_SLEEPING`、
/// 1 `START_SPRINTING`、2 `STOP_SPRINTING`、3 `START_RIDING_JUMP`、
/// 4 `STOP_RIDING_JUMP`、5 `OPEN_INVENTORY`、6 `START_FALL_FLYING`。
/// 与 `decode_client_command` 一样先扫一遍 varint 长度，越界返回 `None`。
pub fn decode_player_command(payload: &[u8]) -> Option<(u32, u32)> {
    fn read(payload: &[u8], offset: &mut usize) -> Option<u32> {
        let mut n = 0usize;
        loop {
            let byte = *payload.get(*offset + n)?;
            n += 1;
            if byte & 0x80 == 0 {
                break;
            }
            if n >= 5 {
                return None;
            }
        }
        let value = crate::protocol::read_varint(payload, offset);
        *offset += n;
        Some(value)
    }
    let mut offset = 0usize;
    let _entity_id = read(payload, &mut offset)?;
    let action = read(payload, &mut offset)?;
    let data = read(payload, &mut offset).unwrap_or(0);
    Some((action, data))
}

/// SB 12 `client_command`：`[varint action]`。空/截断载荷返回 `None`。
///
/// `protocol::read_varint` 越界会 panic，所以先做一次「varint 是否完整」的扫描。
pub fn decode_client_command(payload: &[u8]) -> Option<u32> {
    let mut n = 0usize;
    loop {
        let byte = *payload.get(n)?;
        n += 1;
        if byte & 0x80 == 0 {
            break;
        }
        if n >= 5 {
            return None; // varint 最长 5 字节
        }
    }
    let mut off = 0usize;
    Some(crate::protocol::read_varint(payload, &mut off))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entity_event_is_int_plus_byte() {
        let bytes = encode_entity_event(1, ENTITY_EVENT_DEATH);
        assert_eq!(bytes, vec![0, 0, 0, 1, 3]);
    }

    #[test]
    fn system_chat_is_a_bare_string_component_then_overlay_flag() {
        let bytes = encode_system_chat("hi");
        // TAG_String, len 2 (BE), "hi", overlay=false
        assert_eq!(bytes, vec![8, 0, 2, b'h', b'i', 0]);
        let long = encode_system_chat("Steve was slain");
        assert_eq!(long[0], 8);
        assert_eq!(u16::from_be_bytes([long[1], long[2]]) as usize, "Steve was slain".len());
        assert_eq!(*long.last().unwrap(), 0);
    }

    #[test]
    fn death_messages_follow_the_vanilla_shape() {
        assert_eq!(death_message("Steve", "generic"), "Steve was slain");
        assert_eq!(death_message("Steve", "lava"), "Steve was slain (lava)");
        assert_eq!(death_message_key("player_attack"), "death.attack.player_attack");
    }

    #[test]
    fn player_position_layout_is_teleport_id_pos_delta_rot_relatives() {
        let bytes = encode_player_position(7, (0.5, 64.0, 0.5), (0.0, 0.0, 0.0), 90.0, 0.0, RELATIVE_NONE);
        assert_eq!(bytes.len(), 1 + 24 + 24 + 4 + 4 + 4);
        assert_eq!(bytes[0], 7);
        assert_eq!(f64::from_be_bytes(bytes[1..9].try_into().unwrap()), 0.5);
        assert_eq!(f64::from_be_bytes(bytes[9..17].try_into().unwrap()), 64.0);
        assert_eq!(f64::from_be_bytes(bytes[17..25].try_into().unwrap()), 0.5);
        // delta 全 0
        assert_eq!(bytes[25..49], [0u8; 24]);
        assert_eq!(f32::from_be_bytes(bytes[49..53].try_into().unwrap()), 90.0);
        assert_eq!(i32::from_be_bytes(bytes[57..61].try_into().unwrap()), 0);
    }

    #[test]
    fn client_command_actions_decode() {
        assert_eq!(decode_client_command(&[0]), Some(CLIENT_COMMAND_PERFORM_RESPAWN));
        assert_eq!(decode_client_command(&[1]), Some(1));
        assert_eq!(decode_client_command(&[0x80, 0x01]), Some(128));
        assert_eq!(decode_client_command(&[]), None);
    }

    #[test]
    fn respawn_packet_appends_the_keep_byte_to_the_spawn_info() {
        let info = crate::game_login::encode_common_player_spawn_info(42, 2, Some((1, 64, -3)));
        let packet = crate::game_login::encode_respawn(42, 2, Some((1, 64, -3)), KEEP_NOTHING);
        assert_eq!(packet.len(), info.len() + 1);
        assert_eq!(&packet[..info.len()], &info[..]);
        assert_eq!(*packet.last().unwrap(), KEEP_NOTHING);
    }
}
