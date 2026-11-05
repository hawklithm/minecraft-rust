//! Game-protocol packet inventory (L5-501), replicated from
//! `net.minecraft.network.protocol.game.GamePacketTypes` (decompiled
//! server-26.3.jar).
//!
//! Evidence (work/FINDINGS_LEDGER.md E32):
//!  - 189 game-phase packets: 128 clientbound + 61 serverbound. The file
//!    declares 124 clientbound, then 61 serverbound, then 4 more clientbound
//!    (reset_score and friends) — packet IDs are assigned per direction in
//!    declaration order.
//!  - Notable 26.3 changes vs 1.21.x: bundle/bundle_delimiter packets (the
//!    new packet-batching layer, ids 0/1), chunk_batch_start/finished
//!    replacing the old chunk-data streaming split, set_score/reset_score
//!    replacing the old team-score packets, no keep_alive in the game phase
//!    (keepalive lives in the common connection protocol), chat signed by
//!    default (player_chat / chat / chat_ack triple).
//!  - Per-packet field codecs (the StreamCodec bodies) are the L5-502..505
//!    work; this module fixes the ID registry surface.

use crate::game_packets_data::{CLIENTBOUND_PACKETS, SERVERBOUND_PACKETS};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketDirection {
    Clientbound,
    Serverbound,
}

pub fn clientbound_count() -> usize {
    CLIENTBOUND_PACKETS.len()
}
pub fn serverbound_count() -> usize {
    SERVERBOUND_PACKETS.len()
}

/// Packet name by direction + id (None out of range).
pub fn packet_name(direction: PacketDirection, id: usize) -> Option<&'static str> {
    match direction {
        PacketDirection::Clientbound => CLIENTBOUND_PACKETS.get(id).copied(),
        PacketDirection::Serverbound => SERVERBOUND_PACKETS.get(id).copied(),
    }
}

/// Packet id by direction + name (None when absent).
pub fn packet_id(direction: PacketDirection, name: &str) -> Option<usize> {
    match direction {
        PacketDirection::Clientbound => CLIENTBOUND_PACKETS.iter().position(|n| *n == name),
        PacketDirection::Serverbound => SERVERBOUND_PACKETS.iter().position(|n| *n == name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_sizes() {
        assert_eq!(clientbound_count(), 128);
        assert_eq!(serverbound_count(), 61);
        assert_eq!(CLIENTBOUND_PACKETS.len(), 128);
        assert_eq!(SERVERBOUND_PACKETS.len(), 61);
    }

    #[test]
    fn bundle_layer_first_two_clientbound_ids() {
        assert_eq!(packet_name(PacketDirection::Clientbound, 0), Some("bundle"));
        assert_eq!(packet_name(PacketDirection::Clientbound, 1), Some("bundle_delimiter"));
        assert_eq!(packet_id(PacketDirection::Clientbound, "bundle"), Some(0));
    }

    #[test]
    fn known_clientbound_ids() {
        assert_eq!(packet_id(PacketDirection::Clientbound, "add_entity"), Some(2));
        assert_eq!(packet_id(PacketDirection::Clientbound, "player_chat"), Some(61));
        assert_eq!(packet_id(PacketDirection::Clientbound, "system_chat"), Some(111));
        assert_eq!(packet_id(PacketDirection::Clientbound, "chunk_batch_start"), Some(13));
        assert_eq!(packet_id(PacketDirection::Clientbound, "set_score"), Some(100));
        assert_eq!(packet_id(PacketDirection::Clientbound, "reset_score"), Some(123));
        assert_eq!(packet_name(PacketDirection::Clientbound, 127), Some("set_player_inventory"));
    }

    #[test]
    fn known_serverbound_ids() {
        assert_eq!(packet_id(PacketDirection::Serverbound, "chat"), Some(9));
        assert_eq!(packet_id(PacketDirection::Serverbound, "chat_session_update"), Some(10));
        assert_eq!(packet_id(PacketDirection::Serverbound, "accept_teleportation"), Some(0));
        assert_eq!(packet_id(PacketDirection::Serverbound, "use_item"), Some(60));
        assert_eq!(packet_name(PacketDirection::Serverbound, 60), Some("use_item"));
    }

    #[test]
    fn no_cross_direction_lookup() {
        assert_eq!(packet_id(PacketDirection::Serverbound, "add_entity"), None);
        assert_eq!(packet_id(PacketDirection::Clientbound, "accept_teleportation"), None);
        assert_eq!(packet_name(PacketDirection::Clientbound, 128), None);
        assert_eq!(packet_name(PacketDirection::Serverbound, 61), None);
    }

    #[test]
    fn no_game_phase_keepalive() {
        assert_eq!(packet_id(PacketDirection::Clientbound, "keep_alive"), None);
        assert_eq!(packet_id(PacketDirection::Serverbound, "keep_alive"), None);
    }
}
