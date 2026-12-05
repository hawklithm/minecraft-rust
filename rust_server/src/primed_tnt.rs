//! Runtime and sidecar representation for primed TNT. Native entity-region
//! persistence and portal transitions remain to be implemented.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrimedTnt {
    #[serde(skip)]
    pub id: u32,
    pub pos: (f64, f64, f64),
    pub velocity: (f64, f64, f64),
    pub fuse: i32,
    /// Absent from older project sidecars, where every TNT belonged to Overworld.
    #[serde(default)]
    pub dimension: crate::storage::DimensionKey,
    // Session entity ids are not stable across a restart.
    #[serde(skip)]
    pub owner: Option<u32>,
}

impl PrimedTnt {
    pub fn add_packet(&self) -> Vec<u8> {
        let kind = crate::entity_types::ENTITY_TYPES.id_of("tnt").expect("built-in TNT");
        let mut uuid = [0u8; 16];
        uuid[0..4].copy_from_slice(&self.id.to_be_bytes()); uuid[4] = 0x54; uuid[15] = 1;
        let mut packet = Vec::new();
        crate::entity_packets::AddEntityPacket { id: self.id, uuid, entity_type_id: kind as u32,
            x: self.pos.0, y: self.pos.1, z: self.pos.2, movement: self.velocity,
            x_rot: 0, y_rot: 0, y_head_rot: 0, data: 0 }.encode(&mut packet);
        packet
    }

    pub fn fuse_packet(&self) -> Vec<u8> {
        let mut value = Vec::new();
        crate::protocol::write_varint(&mut value, self.fuse as u32);
        crate::e127::encode_metadata(self.id, &[(8, crate::e127::SER_INT, value)])
    }

    pub fn validate(&self) -> bool {
        self.pos.0.is_finite() && self.pos.1.is_finite() && self.pos.2.is_finite()
            && self.velocity.0.is_finite() && self.velocity.1.is_finite() && self.velocity.2.is_finite()
            && self.pos.0.abs() <= 30_000_000.0 && self.pos.2.abs() <= 30_000_000.0
            && self.pos.1.abs() <= 20_000_000.0 && (1..=80).contains(&self.fuse)
            && self.velocity.0.abs() <= 100.0 && self.velocity.1.abs() <= 100.0 && self.velocity.2.abs() <= 100.0
    }
}
