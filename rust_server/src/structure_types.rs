//! Structure types (L3-303 part 1), replicated from
//! `net.minecraft.world.level.levelgen.structure.StructureType` (decompiled
//! server-26.3.jar).
//!
//! Evidence (work/FINDINGS_LEDGER.md E24):
//!  - 16 built-in structure types, declaration order == STRUCTURE_TYPE
//!    registry ID: buried_treasure=0, desert_pyramid=1, end_city=2,
//!    fortress=3, igloo=4, jigsaw=5, jungle_temple=6, mineshaft=7,
//!    nether_fossil=8, ocean_monument=9, ocean_ruin=10, ruined_portal=11,
//!    shipwreck=12, stronghold=13, swamp_hut=14, woodland_mansion=15
//!    (StructureType.java L12-27).
//!  - Structure PLACEMENTS are data-driven: 52 worldgen/structure/*.json in
//!    the embedded jar (zipfile scan) — village variants, abandoned_camp
//!    biome variants, ancient_city, trial_chambers, pillager_outpost,
//!    trail_ruins, ruined_portal variants, shipwreck[_beached],
//!    mineshaft[_mesa], ocean_ruin_cold/warm, etc. Instance names need not
//!    match type names (jungle_pyramid.json is a JUNGLE_TEMPLE instance,
//!    mansion.json → WOODLAND_MANSION, monument.json → OCEAN_MONUMENT).

pub const STRUCTURE_TYPE_IDS: [&str; 16] = [
    "buried_treasure", "desert_pyramid", "end_city", "fortress", "igloo", "jigsaw",
    "jungle_temple", "mineshaft", "nether_fossil", "ocean_monument", "ocean_ruin",
    "ruined_portal", "shipwreck", "stronghold", "swamp_hut", "woodland_mansion",
];

/// data/minecraft/worldgen/structure/*.json count in the embedded
/// server-26.3.jar (zipfile scan, 2026-11-05).
pub const JAR_STRUCTURE_JSON_COUNT: u32 = 52;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum StructureType {
    BuriedTreasure = 0,
    DesertPyramid = 1,
    EndCity = 2,
    Fortress = 3,
    Igloo = 4,
    Jigsaw = 5,
    JungleTemple = 6,
    Mineshaft = 7,
    NetherFossil = 8,
    OceanMonument = 9,
    OceanRuin = 10,
    RuinedPortal = 11,
    Shipwreck = 12,
    Stronghold = 13,
    SwampHut = 14,
    WoodlandMansion = 15,
}

impl StructureType {
    pub const ALL: [Self; 16] = [
        Self::BuriedTreasure, Self::DesertPyramid, Self::EndCity, Self::Fortress,
        Self::Igloo, Self::Jigsaw, Self::JungleTemple, Self::Mineshaft,
        Self::NetherFossil, Self::OceanMonument, Self::OceanRuin, Self::RuinedPortal,
        Self::Shipwreck, Self::Stronghold, Self::SwampHut, Self::WoodlandMansion,
    ];

    pub const fn id(self) -> u8 {
        self as u8
    }

    pub fn by_id(v: u8) -> Option<Self> {
        Self::ALL.get(v as usize).copied()
    }

    pub fn by_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|t| t.name() == name)
    }

    pub fn name(self) -> &'static str {
        STRUCTURE_TYPE_IDS[self.id() as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_order() {
        for (i, t) in StructureType::ALL.iter().enumerate() {
            assert_eq!(t.id() as usize, i);
            assert_eq!(t.name(), STRUCTURE_TYPE_IDS[i]);
        }
        assert_eq!(StructureType::by_name("jigsaw"), Some(StructureType::Jigsaw));
        assert_eq!(StructureType::by_name("bogus"), None);
        assert_eq!(StructureType::by_id(15), Some(StructureType::WoodlandMansion));
        assert_eq!(StructureType::by_id(16), None);
    }

    #[test]
    fn jar_instance_count() {
        assert_eq!(JAR_STRUCTURE_JSON_COUNT, 52);
    }
}
