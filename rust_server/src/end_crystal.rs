//! Player-placed end crystals. Entity-region storage and dragon-fight integration
//! are not yet modeled; runtime IDs are recreated from the world sidecar.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EndCrystal {
    #[serde(skip)]
    pub id: u32,
    pub pos: (f64, f64, f64),
    pub show_bottom: bool,
}
impl EndCrystal {
    pub fn validate(&self) -> bool {
        self.pos.0.is_finite() && self.pos.1.is_finite() && self.pos.2.is_finite()
            && self.pos.0.abs() <= 30_000_000.0 && self.pos.2.abs() <= 30_000_000.0
            && self.pos.1.abs() <= 20_000_000.0
    }
    pub fn bounds(&self) -> crate::core::Aabb {
        crate::core::Aabb::new(self.pos.0 - 1.0, self.pos.1, self.pos.2 - 1.0,
            self.pos.0 + 1.0, self.pos.1 + 2.0, self.pos.2 + 1.0)
    }
    pub fn add_packet(&self) -> Vec<u8> {
        let kind = crate::entity_types::ENTITY_TYPES.id_of("end_crystal").expect("built-in end crystal");
        let mut uuid = [0u8; 16]; uuid[0..4].copy_from_slice(&self.id.to_be_bytes()); uuid[4] = 0x45; uuid[15] = 1;
        let mut packet = Vec::new();
        crate::entity_packets::AddEntityPacket { id: self.id, uuid, entity_type_id: kind as u32,
            x:self.pos.0, y:self.pos.1, z:self.pos.2, movement:(0.0,0.0,0.0),
            x_rot:0, y_rot:0, y_head_rot:0, data:0 }.encode(&mut packet);
        packet
    }
    pub fn metadata(&self) -> Option<Vec<u8>> {
        (!self.show_bottom).then(|| crate::e127::encode_metadata(self.id, &[(9, crate::e127::SER_BOOLEAN, vec![0])]))
    }
}
