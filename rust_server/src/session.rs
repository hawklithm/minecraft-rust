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

/// Native `ServerCommonPacketListenerImpl` keep-alive lifecycle.
///
/// Times are monotonic milliseconds supplied by the connection loop so this
/// state can be tested without waiting on wall clock time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeepAliveState {
    keep_alive_time_ms: i64,
    pending_challenge: Option<i64>,
    latency_ms: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepAliveTick {
    Wait,
    Send(i64),
    Disconnect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepAliveResponse {
    Accepted(i32),
    IgnoredOwner,
    Disconnect,
}

impl KeepAliveState {
    pub const INTERVAL_MS: i64 = 15_000;

    pub fn new(now_ms: i64, latency_ms: i32) -> Self {
        Self { keep_alive_time_ms: now_ms, pending_challenge: None, latency_ms }
    }

    /// A new Native listener (configuration -> play) restarts its timer and
    /// clears pending state while carrying latency through the cookie.
    pub fn reset_phase(&mut self, now_ms: i64) {
        self.keep_alive_time_ms = now_ms;
        self.pending_challenge = None;
    }

    pub fn latency_ms(&self) -> i32 { self.latency_ms }

    pub fn tick(&mut self, now_ms: i64, owner_exempt: bool) -> KeepAliveTick {
        if owner_exempt || now_ms.wrapping_sub(self.keep_alive_time_ms) < Self::INTERVAL_MS {
            return KeepAliveTick::Wait;
        }
        if self.pending_challenge.is_some() {
            return KeepAliveTick::Disconnect;
        }
        self.keep_alive_time_ms = now_ms;
        self.pending_challenge = Some(now_ms);
        KeepAliveTick::Send(now_ms)
    }

    pub fn receive(&mut self, now_ms: i64, challenge: i64, owner_exempt: bool) -> KeepAliveResponse {
        if self.pending_challenge == Some(challenge) {
            let elapsed = now_ms.wrapping_sub(self.keep_alive_time_ms) as i32;
            self.latency_ms = self.latency_ms.wrapping_mul(3).wrapping_add(elapsed) / 4;
            self.pending_challenge = None;
            KeepAliveResponse::Accepted(self.latency_ms)
        } else if owner_exempt {
            KeepAliveResponse::IgnoredOwner
        } else {
            KeepAliveResponse::Disconnect
        }
    }
}

/// Both configuration and play keep-alive packets carry exactly one network
/// `long`; PacketDecoder rejects unread trailing bytes.
pub fn decode_keep_alive_response(payload: &[u8]) -> Option<i64> {
    let bytes: [u8; 8] = payload.try_into().ok()?;
    Some(i64::from_be_bytes(bytes))
}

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

/// Connection-owned gates and latest-position teleport state from
/// `ServerGamePacketListenerImpl` (26.3). This is deliberately separate from
/// `game_entered`: joining the play protocol does not mean the client has sent
/// `player_loaded`.
#[derive(Debug, Clone, PartialEq)]
pub struct MovementSessionState {
    tick_count: u64,
    client_loaded_timeout: i32,
    waiting_for_respawn: bool,
    received_position_this_tick: bool,
    next_teleport_id: u32,
    pending_teleport: Option<PendingPosition>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PendingPosition {
    pub teleport_id: u32,
    /// Resolved server-authoritative destination, never taken from an ack.
    pub target: (f64, f64, f64),
    pub yaw: f32,
    pub pitch: f32,
    pub sent_tick: u64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PositionResend {
    pub teleport_id: u32,
    pub target: (f64, f64, f64),
    pub yaw: f32,
    pub pitch: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TeleportAckResult {
    Stale,
    Invalid,
    Accepted(PendingPosition),
}

impl MovementSessionState {
    /// Native constructor calls `restartClientLoadTimerAfterRespawn`.
    pub fn new() -> Self {
        Self {
            tick_count: 0,
            client_loaded_timeout: 60,
            waiting_for_respawn: false,
            received_position_this_tick: false,
            next_teleport_id: 0,
            pending_teleport: None,
        }
    }

    pub fn tick_count(&self) -> u64 { self.tick_count }
    pub fn has_client_loaded(&self) -> bool {
        !self.waiting_for_respawn && self.client_loaded_timeout <= 0
    }
    pub fn pending_teleport(&self) -> Option<PendingPosition> { self.pending_teleport }

    /// Returns false on a second position-bearing movement report before
    /// `client_tick_end`, matching Native's per-client-tick guard.
    pub fn receive_position(&mut self) -> bool {
        if self.received_position_this_tick { return false; }
        self.received_position_this_tick = true;
        true
    }

    pub fn client_tick_end(&mut self) { self.received_position_this_tick = false; }
    pub fn mark_client_loaded(&mut self) { self.client_loaded_timeout = 0; }
    pub fn mark_client_unloaded_after_death(&mut self) { self.waiting_for_respawn = true; }
    pub fn restart_client_load_timer_after_respawn(&mut self) {
        self.waiting_for_respawn = false;
        self.client_loaded_timeout = 60;
    }

    /// One Native server tick. The initial/respawn load timer counts down to 0.
    pub fn tick(&mut self) {
        self.tick_count = self.tick_count.saturating_add(1);
        if self.client_loaded_timeout > 0 { self.client_loaded_timeout -= 1; }
    }

    fn allocate_teleport_id(&mut self) -> u32 {
        let next = self.next_teleport_id.saturating_add(1);
        self.next_teleport_id = if next >= i32::MAX as u32 {
            0
        } else {
            next
        };
        self.next_teleport_id
    }

    pub fn begin_teleport(
        &mut self,
        target: (f64, f64, f64),
        yaw: f32,
        pitch: f32,
    ) -> PendingPosition {
        let pending = PendingPosition {
            teleport_id: self.allocate_teleport_id(),
            target,
            yaw,
            pitch,
            sent_tick: self.tick_count,
        };
        self.pending_teleport = Some(pending);
        pending
    }

    /// Native updateAwaitingTeleport: only a movement packet asks for an
    /// update; after strictly more than 20 ticks resend the same target with
    /// current server rotation and a newly allocated id. Every pending case
    /// suppresses ordinary movement admission.
    pub fn update_awaiting_teleport(
        &mut self,
        current_yaw: f32,
        current_pitch: f32,
    ) -> Option<Option<PositionResend>> {
        let Some(old) = self.pending_teleport else { return None; };
        if self.tick_count.saturating_sub(old.sent_tick) <= 20 {
            return Some(None);
        }
        let pending = PendingPosition {
            teleport_id: self.allocate_teleport_id(),
            target: old.target,
            yaw: current_yaw,
            pitch: current_pitch,
            sent_tick: self.tick_count,
        };
        self.pending_teleport = Some(pending);
        Some(Some(PositionResend {
            teleport_id: pending.teleport_id,
            target: pending.target,
            yaw: pending.yaw,
            pitch: pending.pitch,
        }))
    }

    /// Stale ids are ignored. Only a matching ack is value-checked and clears
    /// the latest target; xyz infinities remain for the Native coordinate
    /// clamp, while xyz NaN and non-finite angles disconnect.
    pub fn acknowledge(&mut self, ack: TeleportAck) -> TeleportAckResult {
        if self.next_teleport_id != ack.teleport_id { return TeleportAckResult::Stale; }
        let Some(pending) = self.pending_teleport else { return TeleportAckResult::Invalid; };
        if ack.pos.0.is_nan() || ack.pos.1.is_nan() || ack.pos.2.is_nan()
            || !ack.yaw.is_finite() || !ack.pitch.is_finite()
        {
            return TeleportAckResult::Invalid;
        }
        self.pending_teleport = None;
        TeleportAckResult::Accepted(pending)
    }
}

impl Default for MovementSessionState {
    fn default() -> Self { Self::new() }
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

    #[test]
    fn keepalive_challenges_timeout_match_exact_ids_and_smooth_latency() {
        let mut s = KeepAliveState::new(0, 100);
        assert_eq!(s.tick(14_999, false), KeepAliveTick::Wait);
        assert_eq!(s.tick(15_000, false), KeepAliveTick::Send(15_000));
        assert_eq!(s.receive(15_040, 14_999, false), KeepAliveResponse::Disconnect);
        assert_eq!(s.receive(15_040, 15_000, false), KeepAliveResponse::Accepted(85));
        assert_eq!(s.receive(15_041, 15_000, false), KeepAliveResponse::Disconnect,
            "a duplicate response arrives with no pending challenge");

        assert_eq!(s.tick(30_040, false), KeepAliveTick::Send(30_040));
        assert_eq!(s.tick(45_039, false), KeepAliveTick::Wait);
        assert_eq!(s.tick(45_040, false), KeepAliveTick::Disconnect,
            "a second interval with an unanswered challenge disconnects");
    }

    #[test]
    fn keepalive_phase_reset_clears_pending_and_retains_latency() {
        let mut s = KeepAliveState::new(0, 120);
        assert_eq!(s.tick(15_000, false), KeepAliveTick::Send(15_000));
        s.reset_phase(16_000);
        assert_eq!(s.latency_ms(), 120);
        assert_eq!(s.tick(30_999, false), KeepAliveTick::Wait);
        assert_eq!(s.tick(31_000, false), KeepAliveTick::Send(31_000));
    }

    #[test]
    fn keepalive_owner_exemption_and_exact_big_endian_payload() {
        let mut s = KeepAliveState::new(0, 0);
        assert_eq!(s.tick(90_000, true), KeepAliveTick::Wait);
        assert_eq!(s.receive(90_000, i64::MIN, true), KeepAliveResponse::IgnoredOwner);
        assert_eq!(decode_keep_alive_response(&0x0102_0304_0506_0708i64.to_be_bytes()),
            Some(0x0102_0304_0506_0708));
        assert_eq!(decode_keep_alive_response(&[0; 7]), None);
        assert_eq!(decode_keep_alive_response(&[0; 9]), None);
    }

    #[test]
    fn loaded_and_one_position_per_client_tick_are_separate_gates() {
        let mut s = MovementSessionState::new();
        assert!(!s.has_client_loaded());
        for _ in 0..59 { s.tick(); }
        assert!(!s.has_client_loaded());
        s.tick();
        assert!(s.has_client_loaded());
        assert!(s.receive_position());
        assert!(!s.receive_position());
        s.client_tick_end();
        assert!(s.receive_position());
        s.mark_client_loaded();
        s.mark_client_unloaded_after_death();
        assert!(!s.has_client_loaded());
        s.restart_client_load_timer_after_respawn();
        assert!(!s.has_client_loaded());
        s.mark_client_loaded();
        assert!(s.has_client_loaded());
    }

    #[test]
    fn latest_teleport_id_owns_ack_and_resend_after_twenty_ticks() {
        let mut s = MovementSessionState::new();
        let first = s.begin_teleport((1.0, 64.0, 2.0), 30.0, 10.0);
        let second = s.begin_teleport((9.0, 70.0, 8.0), 40.0, 5.0);
        assert_eq!(second.teleport_id, first.teleport_id + 1);
        assert_eq!(s.acknowledge(TeleportAck {
            teleport_id: first.teleport_id, pos: first.target, yaw: first.yaw, pitch: first.pitch,
        }), TeleportAckResult::Stale);
        for _ in 0..20 { s.tick(); }
        assert_eq!(s.update_awaiting_teleport(41.0, 4.0), Some(None));
        s.tick();
        let resent = s.update_awaiting_teleport(41.0, 4.0).flatten().unwrap();
        assert_eq!(resent.target, second.target);
        assert_eq!(resent.yaw, 41.0);
        assert_eq!(resent.teleport_id, second.teleport_id + 1);
        let accepted = s.acknowledge(TeleportAck {
            teleport_id: resent.teleport_id,
            pos: (f64::NAN, 70.0, 8.0),
            yaw: resent.yaw,
            pitch: resent.pitch,
        });
        assert_eq!(accepted, TeleportAckResult::Invalid);
        assert_eq!(s.pending_teleport().unwrap().teleport_id, resent.teleport_id);
        let expected = s.pending_teleport().unwrap();
        let accepted = s.acknowledge(TeleportAck {
            teleport_id: resent.teleport_id,
            pos: resent.target,
            yaw: resent.yaw,
            pitch: resent.pitch,
        });
        assert_eq!(accepted, TeleportAckResult::Accepted(expected));
        assert!(s.pending_teleport().is_none());
        assert_eq!(s.acknowledge(TeleportAck {
            teleport_id: resent.teleport_id,
            pos: resent.target,
            yaw: resent.yaw,
            pitch: resent.pitch,
        }), TeleportAckResult::Invalid, "latest id without a pending target is Native-invalid");

        s.next_teleport_id = i32::MAX as u32 - 2;
        assert_eq!(s.begin_teleport((0.0, 0.0, 0.0), 0.0, 0.0).teleport_id, i32::MAX as u32 - 1);
        assert_eq!(s.begin_teleport((1.0, 0.0, 0.0), 0.0, 0.0).teleport_id, 0,
            "Native increments, then wraps on Integer.MAX_VALUE, skipping that id");
    }
}
