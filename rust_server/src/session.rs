//! 会话必需包（M1-6）：`accept_teleportation` / `chunk_batch_received` /
//! `client_tick_end` / `player_loaded` / `player_rotation`。
//!
//! 取证（26.3 反编译）：
//! - SB 0 `ServerboundAcceptTeleportationPacket`（`:20-33`）：
//!   **`[varint id][f64 x][f64 y][f64 z][f32 yRot][f32 xRot]`**——26.3 不再是
//!   旧版的单个 varint，客户端把确认后的完整位姿一起带回来。
//! - SB 11 `ServerboundChunkBatchReceivedPacket`（`:14-46`）：`[f32 desiredChunksPerTick]`。
//! - SB 13 `ServerboundClientTickEndPacket` / SB 39 `ServerboundPlayerLoadedPacket`：
//!   `StreamCodec.unit(...)`，**空载荷**。
//! - CB 69 `ClientboundPlayerRotationPacket`（`:16-24`）：
//!   `[f32 yRot][bool relativeY][f32 xRot][bool relativeX]`。
//!
//! 这些包是 T2（原版 26.3 客户端 → 自研 server）的硬前提：客户端每 tick 都会发
//! 13，收到 `player_position` 会回 0，区块批次结束会发 11。服务端不接就必须
//! 靠"未知包静默丢弃"蒙混，一旦有状态依赖就会卡住。

/// 先确认 varint 完整，再调 `protocol::read_varint`（后者越界会 panic）。
fn varint_at(payload: &[u8], offset: &mut usize) -> Option<u32> {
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
    let _ = n;
    Some(crate::protocol::read_varint(payload, offset))
}

/// 一次已确认的传送（SB 0）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TeleportAck {
    pub teleport_id: u32,
    pub pos: (f64, f64, f64),
    pub yaw: f32,
    pub pitch: f32,
}

/// 解码 SB 0。截断/空载荷返回 `None`。
pub fn decode_accept_teleportation(payload: &[u8]) -> Option<TeleportAck> {
    let mut off = 0usize;
    let teleport_id = varint_at(payload, &mut off)?;
    fn f64_at(buf: &[u8], off: &mut usize) -> Option<f64> {
        let bytes: [u8; 8] = buf.get(*off..*off + 8)?.try_into().ok()?;
        *off += 8;
        Some(f64::from_be_bytes(bytes))
    }
    fn f32_at(buf: &[u8], off: &mut usize) -> Option<f32> {
        let bytes: [u8; 4] = buf.get(*off..*off + 4)?.try_into().ok()?;
        *off += 4;
        Some(f32::from_be_bytes(bytes))
    }
    let x = f64_at(payload, &mut off)?;
    let y = f64_at(payload, &mut off)?;
    let z = f64_at(payload, &mut off)?;
    let yaw = f32_at(payload, &mut off)?;
    let pitch = f32_at(payload, &mut off)?;
    if off != payload.len() {
        return None; // 多余的尾字节说明解码错了包，别当成合法 ack
    }
    Some(TeleportAck { teleport_id, pos: (x, y, z), yaw, pitch })
}

/// SB 11：客户端希望的每 tick 区块数（服务端目前一次性发 25 块，只记录）。
pub fn decode_chunk_batch_received(payload: &[u8]) -> Option<f32> {
    let bytes: [u8; 4] = payload.get(0..4)?.try_into().ok()?;
    Some(f32::from_be_bytes(bytes))
}

/// CB 69：`[f32 yRot][bool relativeY][f32 xRot][bool relativeX]`。
pub fn encode_player_rotation(yaw: f32, relative_y: bool, pitch: f32, relative_x: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(10);
    out.extend_from_slice(&yaw.to_be_bytes());
    out.push(u8::from(relative_y));
    out.extend_from_slice(&pitch.to_be_bytes());
    out.push(u8::from(relative_x));
    out
}

/// 会话统计（调试面 `session` 命令用）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionCounters {
    pub teleport_acks: u32,
    pub chunk_batch_acks: u32,
    pub client_tick_ends: u32,
    pub player_loaded: u32,
    pub unknown_packets: u32,
    /// 最近一次 SB 11 报告的期望速率 ×100（避免浮点进调试输出）。
    pub desired_chunks_per_tick_x100: u32,
    /// 最近一次 SB 0 的 teleport id（服务端用来对齐 CB 68）。
    pub last_teleport_ack: i32,
    /// E92 (G1.6): SB 14 `client_information` — decoded settings used for
    /// view-distance / main-hand negotiation and exposed on the debug surface.
    pub client_information_seen: u32,
    pub client_view_distance: i8,
    pub client_main_hand: u8,
    pub client_language_len: u32,
    /// E93 (G1.7): SB 7 `chat_command` executions answered with CB 124.
    pub chat_commands_executed: u32,
    /// E95 (M4-3): blocks removed because `canSurvive` failed.
    pub block_ticks_removed: u32,
}

impl SessionCounters {
    pub fn new() -> Self {
        SessionCounters { last_teleport_ack: -1, ..Self::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn varint(mut v: u32) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let b = (v & 0x7F) as u8;
            v >>= 7;
            if v != 0 {
                out.push(b | 0x80);
            } else {
                out.push(b);
                break;
            }
        }
        out
    }

    #[test]
    fn accept_teleportation_decodes_all_six_fields() {
        let mut p = varint(7);
        p.extend_from_slice(&1.5f64.to_be_bytes());
        p.extend_from_slice(&64.0f64.to_be_bytes());
        p.extend_from_slice(&(-3.25f64).to_be_bytes());
        p.extend_from_slice(&90.0f32.to_be_bytes());
        p.extend_from_slice(&(-12.5f32).to_be_bytes());
        let ack = decode_accept_teleportation(&p).expect("decode");
        assert_eq!(ack.teleport_id, 7);
        assert_eq!(ack.pos, (1.5, 64.0, -3.25));
        assert_eq!(ack.yaw, 90.0);
        assert_eq!(ack.pitch, -12.5);
    }

    #[test]
    fn a_trailing_byte_is_rejected() {
        let mut p = varint(7);
        p.extend_from_slice(&[0u8; 32]);
        p.push(0xFF);
        assert_eq!(decode_accept_teleportation(&p), None);
    }

    #[test]
    fn truncated_and_empty_payloads_are_rejected() {
        assert_eq!(decode_accept_teleportation(&[]), None);
        assert_eq!(decode_accept_teleportation(&varint(1)), None);
        assert_eq!(decode_accept_teleportation(&[0x80]), None, "unterminated varint");
        assert_eq!(decode_chunk_batch_received(&[0, 0, 0]), None);
    }

    #[test]
    fn chunk_batch_received_is_a_single_float() {
        let p = 3.5f32.to_be_bytes();
        assert_eq!(decode_chunk_batch_received(&p), Some(3.5));
    }

    #[test]
    fn player_rotation_is_ten_bytes_with_bools_in_the_middle() {
        let out = encode_player_rotation(90.0, false, -45.0, true);
        assert_eq!(out.len(), 10);
        assert_eq!(&out[0..4], &90.0f32.to_be_bytes());
        assert_eq!(out[4], 0);
        assert_eq!(&out[5..9], &(-45.0f32).to_be_bytes());
        assert_eq!(out[9], 1);
    }

    #[test]
    fn session_counters_start_with_no_ack() {
        let c = SessionCounters::new();
        assert_eq!(c.last_teleport_ack, -1);
        assert_eq!(c.teleport_acks, 0);
    }
}
