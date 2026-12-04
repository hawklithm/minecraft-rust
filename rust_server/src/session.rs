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

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use tokio::sync::watch;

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

    /// True only when an outstanding challenge has reached the Native timeout
    /// deadline. Unlike `tick`, this never creates or advances a challenge.
    pub fn pending_timed_out(&self, now_ms: i64) -> bool {
        self.pending_challenge.is_some()
            && now_ms.wrapping_sub(self.keep_alive_time_ms) >= Self::INTERVAL_MS
    }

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
    received_movement_this_tick: bool,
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
            received_movement_this_tick: false,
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

    pub fn record_known_movement(&mut self) { self.received_movement_this_tick = true; }
    /// Returns whether the player's known movement must reset to zero.
    pub fn client_tick_end(&mut self) -> bool {
        self.received_position_this_tick = false;
        let reset_movement = !self.received_movement_this_tick;
        self.received_movement_this_tick = false;
        reset_movement
    }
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
    fn pending_keepalive_deadline_is_read_only_and_does_not_create_a_challenge() {
        let mut state = KeepAliveState::new(0, 0);
        assert!(!state.pending_timed_out(15_000));
        assert_eq!(state.tick(15_000, false), KeepAliveTick::Send(15_000));
        assert!(!state.pending_timed_out(29_999));
        assert!(state.pending_timed_out(30_000));
        assert_eq!(state.tick(30_000, false), KeepAliveTick::Disconnect);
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
    fn client_tick_end_clears_known_movement_only_after_an_idle_tick() {
        let mut session = MovementSessionState::new();
        session.record_known_movement();
        assert!(!session.client_tick_end(), "movement survives the tick that reported it");
        assert!(session.client_tick_end(), "the following idle tick clears movement");
        session.record_known_movement();
        assert!(!session.client_tick_end());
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

    #[test]
    fn login_capacity_precedes_duplicate_kick_and_done_follows_release() {
        let uuid = [7; 16];
        let mut registry = AdmissionRegistry::default();
        let mut lease = registry.new_lease(uuid, 41);
        lease.bind_prepared_dimension(crate::storage::DimensionKey::Overworld).unwrap();
        registry.validate_activation(&lease, 0, 2, false).unwrap();
        registry.activate(&lease).unwrap();

        assert_eq!(
            registry.capacity_then_request_duplicate_disconnect(uuid, 1, 1, false).err(),
            Some(AdmissionFailure::ServerFull),
            "Native rejects a full server before signalling the matching old UUID"
        );
        assert_eq!(lease.take_kick(), None);
        assert!(registry
            .capacity_then_request_duplicate_disconnect(uuid, 1, 1, true)
            .unwrap()
            .is_some(), "an ops.json bypass flag admits past max before requesting the kick");

        let mut done = registry
            .capacity_then_request_duplicate_disconnect(uuid, 1, 2, false)
            .unwrap()
            .expect("matching active UUID receives the kick");
        assert_eq!(lease.take_kick(), Some(SessionKickReason::DuplicateLogin));
        assert!(!*done.borrow());
        assert!(registry.release(&lease));
        lease.signal_done();
        assert!(done.has_changed().unwrap());
        assert!(*done.borrow_and_update());
    }

    #[test]
    fn whitelist_disconnect_reaches_only_current_active_lease() {
        let uuid = [0x53; 16];
        let mut registry = AdmissionRegistry::default();
        let mut active = registry.new_lease(uuid, 53);
        active.bind_prepared_dimension(crate::storage::DimensionKey::Overworld).unwrap();
        registry.activate(&active).unwrap();
        assert!(registry.request_disconnect(uuid, SessionKickReason::Whitelist));
        assert_eq!(active.take_kick(), Some(SessionKickReason::Whitelist));

        assert!(registry.release(&active));
        let mut replacement = registry.new_lease(uuid, 53);
        replacement.bind_prepared_dimension(crate::storage::DimensionKey::TheNether).unwrap();
        registry.activate(&replacement).unwrap();
        assert!(!registry.request_disconnect([0x54; 16], SessionKickReason::Whitelist));
        assert_eq!(replacement.take_kick(), None);
        assert!(!registry.release(&active), "a stale listener cannot clean the replacement");
        assert!(registry.is_active(&replacement));
        assert_eq!(registry.dimension_for(&active), None);
        assert_eq!(registry.dimension_for(&replacement), Some(crate::storage::DimensionKey::TheNether));
    }

    #[test]
    fn final_admission_checks_duplicate_then_capacity_and_runtime_key() {
        let mut registry = AdmissionRegistry::default();
        let mut first = registry.new_lease([1; 16], 10);
        let mut second_same_uuid = registry.new_lease([1; 16], 11);
        let mut second_same_key = registry.new_lease([2; 16], 10);
        for lease in [&mut first, &mut second_same_uuid, &mut second_same_key] {
            lease.bind_prepared_dimension(crate::storage::DimensionKey::Overworld).unwrap();
        }
        registry.validate_activation(&second_same_key, 0, 2, false).unwrap();
        registry.validate_activation(&first, 0, 1, false).unwrap();
        registry.activate(&first).unwrap();

        assert_eq!(
            registry.validate_activation(&second_same_uuid, 1, 1, false),
            Err(AdmissionFailure::DuplicateUuid),
            "duplicate UUID check precedes the final capacity check"
        );
        assert_eq!(
            registry.validate_activation(&second_same_key, 0, 2, false),
            Err(AdmissionFailure::RuntimeKeyOccupied),
            "the legacy name-key collision guard runs only at final admission"
        );
        assert!(!registry.release(&second_same_uuid));
        assert!(!registry.release(&second_same_key));
        assert!(registry.is_active(&first));
        assert!(registry.release(&first));
        first.signal_done();

        let mut replacement = registry.new_lease([3; 16], 10);
        replacement.bind_prepared_dimension(crate::storage::DimensionKey::Overworld).unwrap();
        registry.validate_activation(&replacement, 0, 1, false).unwrap();
        registry.activate(&replacement).unwrap();
        assert!(!registry.release(&first), "stale token cannot release the new key owner");
        assert!(registry.is_active(&replacement));
        assert!(registry.release(&replacement));
        replacement.signal_done();
    }

    #[test]
    fn activation_requires_one_immutable_prepared_dimension() {
        let mut registry = AdmissionRegistry::default();
        let mut lease = registry.new_lease([0xA1; 16], 91);
        assert_eq!(
            registry.validate_activation(&lease, 0, 10, false),
            Err(AdmissionFailure::DimensionNotPrepared),
        );
        assert_eq!(registry.activate(&lease), Err(AdmissionFailure::DimensionNotPrepared));

        lease.bind_prepared_dimension(crate::storage::DimensionKey::Overworld).unwrap();
        lease.bind_prepared_dimension(crate::storage::DimensionKey::Overworld).unwrap();
        assert!(lease.bind_prepared_dimension(crate::storage::DimensionKey::TheNether).is_err());
        registry.validate_activation(&lease, 0, 10, false).unwrap();
        registry.activate(&lease).unwrap();
        assert_eq!(registry.dimension_for(&lease), Some(crate::storage::DimensionKey::Overworld));
        assert!(lease.bind_prepared_dimension(crate::storage::DimensionKey::TheNether).is_err());
        assert_eq!(registry.dimension_for(&lease), Some(crate::storage::DimensionKey::Overworld));
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKickReason {
    DuplicateLogin,
    Whitelist,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmissionFailure {
    ServerFull,
    ServerStopping,
    DuplicateUuid,
    RuntimeKeyOccupied,
    StaleSession,
    DimensionNotPrepared,
    UnsupportedPlayerDimension,
}

struct RuntimeKeyOwner {
    uuid: [u8; 16],
    token: u64,
}

struct ActivePlayerSession {
    token: u64,
    dimension: crate::storage::DimensionKey,
    kick_tx: watch::Sender<Option<SessionKickReason>>,
    done_tx: watch::Sender<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DrainingPlayerSession {
    pub uuid: [u8; 16],
    pub runtime_key: u64,
    pub token: u64,
    pub dimension: crate::storage::DimensionKey,
}

#[derive(Default)]
struct CommandGateState {
    readers: usize,
    waiting_writers: usize,
    writer_active: bool,
}

/// Writer-preferring, owned read/write gate. Guards own an Arc so the gate
/// can live inside AdmissionRegistry while callers release its outer mutex.
pub(crate) struct CommandGate {
    state: Mutex<CommandGateState>,
    changed: Condvar,
}

impl CommandGate {
    fn new() -> Self {
        Self { state: Mutex::new(CommandGateState::default()), changed: Condvar::new() }
    }

    pub(crate) fn read(self: &Arc<Self>) -> CommandReadGuard {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        while state.writer_active || state.waiting_writers != 0 {
            state = self.changed.wait(state).unwrap_or_else(|error| error.into_inner());
        }
        state.readers += 1;
        CommandReadGuard { gate: self.clone() }
    }

    pub(crate) fn write(self: &Arc<Self>) -> CommandWriteGuard {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.waiting_writers += 1;
        self.changed.notify_all();
        while state.writer_active || state.readers != 0 {
            state = self.changed.wait(state).unwrap_or_else(|error| error.into_inner());
        }
        state.waiting_writers -= 1;
        state.writer_active = true;
        CommandWriteGuard { gate: self.clone() }
    }

    #[cfg(test)]
    pub(crate) fn wait_until_writer_pending(&self) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        while state.waiting_writers == 0 {
            state = self.changed.wait(state).unwrap_or_else(|error| error.into_inner());
        }
    }
}

pub(crate) struct CommandReadGuard { gate: Arc<CommandGate> }
impl Drop for CommandReadGuard {
    fn drop(&mut self) {
        let mut state = self.gate.state.lock().unwrap_or_else(|error| error.into_inner());
        state.readers -= 1;
        if state.readers == 0 { self.gate.changed.notify_all(); }
    }
}

pub(crate) struct CommandWriteGuard { gate: Arc<CommandGate> }
impl Drop for CommandWriteGuard {
    fn drop(&mut self) {
        let mut state = self.gate.state.lock().unwrap_or_else(|error| error.into_inner());
        state.writer_active = false;
        self.gate.changed.notify_all();
    }
}

/// Per-connection ownership used while legacy World maps are still keyed by
/// player name. The runtime-key claim is consumed by actual World setup and
/// cleanup; it is not an online-player reservation.
pub struct PlayerSessionLease {
    pub uuid: [u8; 16],
    pub runtime_key: u64,
    pub token: u64,
    prepared_dimension: Option<crate::storage::DimensionKey>,
    kick_tx: watch::Sender<Option<SessionKickReason>>,
    kick_rx: watch::Receiver<Option<SessionKickReason>>,
    done_tx: watch::Sender<bool>,
}

impl PlayerSessionLease {
    pub(crate) fn bind_prepared_dimension(
        &mut self,
        dimension: crate::storage::DimensionKey,
    ) -> Result<(), String> {
        match self.prepared_dimension {
            None => {
                self.prepared_dimension = Some(dimension);
                Ok(())
            }
            Some(bound) if bound == dimension => Ok(()),
            Some(_) => Err("player session dimension was already bound differently".into()),
        }
    }

    pub(crate) fn prepared_dimension(&self) -> Option<crate::storage::DimensionKey> {
        self.prepared_dimension
    }

    pub fn take_kick(&mut self) -> Option<SessionKickReason> {
        self.kick_rx.borrow_and_update().as_ref().copied()
    }

    pub fn signal_done(&self) {
        self.done_tx.send_replace(true);
    }
}

/// Server-side half of UUID admission and runtime-key ownership. Callers hold
/// ServerState's admission mutex while checking capacity and changing online
/// profiles, so those operations are linearized with session registration.
pub struct AdmissionRegistry {
    next_token: u64,
    runtime_keys: HashMap<u64, RuntimeKeyOwner>,
    active_by_uuid: HashMap<[u8; 16], ActivePlayerSession>,
    draining: bool,
    command_gate: Arc<CommandGate>,
}

impl Default for AdmissionRegistry {
    fn default() -> Self {
        Self {
            next_token: 1,
            runtime_keys: HashMap::new(),
            active_by_uuid: HashMap::new(),
            draining: false,
            command_gate: Arc::new(CommandGate::new()),
        }
    }
}

impl AdmissionRegistry {
    /// Shutdown admission gate. ServerState serializes these accesses with
    /// pre-login and final activation through the same mutex.
    pub fn set_draining(&mut self, draining: bool) { self.draining = draining; }
    pub fn is_draining(&self) -> bool { self.draining }

    pub(crate) fn command_gate(&self) -> Arc<CommandGate> { self.command_gate.clone() }

    /// Return only a bijective snapshot of active UUID sessions and their
    /// runtime-key owners. Recovery must not guess when either map disagrees.
    pub(crate) fn draining_player_sessions(&self) -> Result<Vec<DrainingPlayerSession>, String> {
        if !self.draining {
            return Err("cannot recover player sessions before admission is draining".into());
        }
        if self.runtime_keys.len() != self.active_by_uuid.len() {
            return Err(format!(
                "draining session registry mismatch: {} runtime owners for {} active UUIDs",
                self.runtime_keys.len(), self.active_by_uuid.len(),
            ));
        }

        let mut sessions = Vec::with_capacity(self.active_by_uuid.len());
        for (uuid, active) in &self.active_by_uuid {
            let owners: Vec<_> = self.runtime_keys.iter().filter_map(|(key, owner)| {
                (owner.uuid == *uuid && owner.token == active.token).then_some(*key)
            }).collect();
            let [runtime_key] = owners.as_slice() else {
                return Err(format!(
                    "active UUID {} has {} matching runtime owners during drain recovery",
                    crate::server::uuid_hex(uuid), owners.len(),
                ));
            };
            sessions.push(DrainingPlayerSession {
                uuid: *uuid,
                runtime_key: *runtime_key,
                token: active.token,
                dimension: active.dimension,
            });
        }
        for (runtime_key, owner) in &self.runtime_keys {
            if !self.active_by_uuid.get(&owner.uuid)
                .is_some_and(|active| active.token == owner.token)
            {
                return Err(format!(
                    "runtime key {runtime_key} has no matching active UUID during drain recovery"
                ));
            }
        }
        sessions.sort_by_key(|session| session.runtime_key);
        Ok(sessions)
    }

    /// Release one session already cleaned by the World owner. The token and
    /// draining state are revalidated before signaling its completion channel.
    pub(crate) fn release_draining_player_session(
        &mut self,
        session: DrainingPlayerSession,
    ) -> Result<(), String> {
        if !self.draining {
            return Err("cannot release a player session outside drain recovery".into());
        }
        if !self.runtime_keys.get(&session.runtime_key)
            .is_some_and(|owner| owner.uuid == session.uuid && owner.token == session.token)
        {
            return Err("runtime owner changed during drain recovery".into());
        }
        if !self.active_by_uuid.get(&session.uuid)
            .is_some_and(|active| active.token == session.token && active.dimension == session.dimension)
        {
            return Err("active session changed during drain recovery".into());
        }
        self.runtime_keys.remove(&session.runtime_key);
        let active = self.active_by_uuid.remove(&session.uuid)
            .ok_or("active session disappeared during drain recovery")?;
        active.done_tx.send_replace(true);
        Ok(())
    }

    /// Allocate connection-local identity/channels only. Shared runtime-key
    /// ownership begins in `activate`, alongside final admission and World commit.
    pub fn new_lease(
        &mut self,
        uuid: [u8; 16],
        runtime_key: u64,
    ) -> PlayerSessionLease {
        let token = self.next_token;
        self.next_token = self.next_token.checked_add(1).expect("player session token exhausted");
        let (kick_tx, kick_rx) = watch::channel(None);
        let (done_tx, _done_rx) = watch::channel(false);
        PlayerSessionLease {
            uuid, runtime_key, token, prepared_dimension: None, kick_tx, kick_rx, done_tx,
        }
    }

    /// Native canPlayerLogin runs before duplicate disconnect. This method
    /// preserves that order: a full server returns without signalling a kick.
    pub fn capacity_then_request_duplicate_disconnect(
        &mut self,
        uuid: [u8; 16],
        online_count: usize,
        max_players: u32,
        can_bypass_player_limit: bool,
    ) -> Result<Option<watch::Receiver<bool>>, AdmissionFailure> {
        if !can_bypass_player_limit && online_count as u64 >= u64::from(max_players) {
            return Err(AdmissionFailure::ServerFull);
        }
        let Some(active) = self.active_by_uuid.get(&uuid) else { return Ok(None) };
        let done_rx = active.done_tx.subscribe();
        active.kick_tx.send_replace(Some(SessionKickReason::DuplicateLogin));
        Ok(Some(done_rx))
    }

    /// Signal an active UUID session through its existing listener-owned
    /// cleanup path. The listener's lease token remains the authority for
    /// removing profiles and World state.
    pub fn request_disconnect(
        &mut self,
        uuid: [u8; 16],
        reason: SessionKickReason,
    ) -> bool {
        let Some(active) = self.active_by_uuid.get(&uuid) else { return false };
        active.kick_tx.send_replace(Some(reason));
        true
    }

    pub fn validate_activation(
        &self,
        lease: &PlayerSessionLease,
        online_count: usize,
        max_players: u32,
        can_bypass_player_limit: bool,
    ) -> Result<(), AdmissionFailure> {
        if self.active_by_uuid.contains_key(&lease.uuid) {
            return Err(AdmissionFailure::DuplicateUuid);
        }
        if !can_bypass_player_limit && online_count as u64 >= u64::from(max_players) {
            return Err(AdmissionFailure::ServerFull);
        }
        if self.runtime_keys.contains_key(&lease.runtime_key) {
            return Err(AdmissionFailure::RuntimeKeyOccupied);
        }
        if lease.prepared_dimension.is_none() {
            return Err(AdmissionFailure::DimensionNotPrepared);
        }
        Ok(())
    }

    /// Native configuration finish checks the UUID map before rerunning
    /// `canPlayerLogin`; callers hold the outer admission lock for this check.
    pub fn has_active_uuid(&self, uuid: &[u8; 16]) -> bool {
        self.active_by_uuid.contains_key(uuid)
    }

    pub fn activate(&mut self, lease: &PlayerSessionLease) -> Result<(), AdmissionFailure> {
        if self.active_by_uuid.contains_key(&lease.uuid) {
            return Err(AdmissionFailure::DuplicateUuid);
        }
        if self.runtime_keys.contains_key(&lease.runtime_key) {
            return Err(AdmissionFailure::RuntimeKeyOccupied);
        }
        let Some(dimension) = lease.prepared_dimension else {
            return Err(AdmissionFailure::DimensionNotPrepared);
        };
        self.runtime_keys.insert(lease.runtime_key, RuntimeKeyOwner { uuid: lease.uuid, token: lease.token });
        self.active_by_uuid.insert(lease.uuid, ActivePlayerSession {
            token: lease.token,
            dimension,
            kick_tx: lease.kick_tx.clone(),
            done_tx: lease.done_tx.clone(),
        });
        Ok(())
    }

    pub fn owns_runtime_key(&self, lease: &PlayerSessionLease) -> bool {
        self.runtime_keys.get(&lease.runtime_key)
            .is_some_and(|owner| owner.uuid == lease.uuid && owner.token == lease.token)
    }

    pub fn is_active(&self, lease: &PlayerSessionLease) -> bool {
        self.active_by_uuid.get(&lease.uuid).is_some_and(|session| session.token == lease.token)
    }

    pub fn dimension_for(&self, lease: &PlayerSessionLease) -> Option<crate::storage::DimensionKey> {
        if !self.owns_runtime_key(lease) {
            return None;
        }
        self.active_by_uuid.get(&lease.uuid)
            .filter(|session| session.token == lease.token)
            .map(|session| session.dimension)
    }

    /// `Entity.changeDimension`: rebind the active session's dimension. The
    /// token must still own both the runtime key and the UUID entry, so a stale
    /// connection can never move a replacement session.
    pub fn set_dimension_for(
        &mut self,
        lease: &PlayerSessionLease,
        dimension: crate::storage::DimensionKey,
    ) -> Result<(), String> {
        if !self.owns_runtime_key(lease) {
            return Err("stale session cannot change dimension".into());
        }
        let Some(session) = self.active_by_uuid.get_mut(&lease.uuid) else {
            return Err("inactive session cannot change dimension".into());
        };
        if session.token != lease.token {
            return Err("stale session cannot change dimension".into());
        }
        session.dimension = dimension;
        Ok(())
    }

    /// Remove only state owned by this connection token. Returns whether the
    /// online UUID entry was removed; callers remove its profile under the same
    /// outer admission lock and signal `done` after World cleanup completes.
    pub fn release(&mut self, lease: &PlayerSessionLease) -> bool {
        if !self.owns_runtime_key(lease) { return false; }
        self.runtime_keys.remove(&lease.runtime_key);
        if self.active_by_uuid.get(&lease.uuid).is_some_and(|session| session.token == lease.token) {
            self.active_by_uuid.remove(&lease.uuid);
            true
        } else {
            false
        }
    }
}
