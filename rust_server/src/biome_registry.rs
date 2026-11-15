//! Minecraft 26.3 biome registry ordering used by the wire palette, extracted
//! from biome keys in `BiomeData.bootstrap` and verified against the official
//! `minecraft:worldgen/biome` registry sync packet by
//! `work/extract_biome_registry.py`.
//!
//! The source registration order is *not* the synchronized order. In 26.3 the
//! official `RegistrySynchronization.packRegistry` emits biome entries in
//! lexicographic identifier order; client biome palette IDs refer to that list.
//! E180 captured the 67 entry order from an official configuration handshake
//! and verified it against a fresh vanilla chunk's biome palette.
//!
//! The former bootstrap-order IDs documented by E46 were superseded by E180's
//! direct official wire-registry capture; use `biome_registry_wire_26_3.json`.

use serde::Deserialize;

/// `data/biome_registry.json` — official 26.3 wire order, not bootstrap order.
const REGISTRY_JSON: &str = include_str!("../data/biome_registry.json");

#[derive(Deserialize)]
struct Registry {
    order: Vec<String>,
    count: usize,
}

fn registry() -> &'static Registry {
    use std::sync::OnceLock;
    static R: OnceLock<Registry> = OnceLock::new();
    R.get_or_init(|| {
        serde_json::from_str(REGISTRY_JSON)
            .expect("biome registry json must parse")
    })
}

/// Global registry id used by the official 26.3 synchronized biome registry.
pub fn id(name: &str) -> u32 {
    let reg = registry();
    let idx = reg
        .order
        .iter()
        .position(|n| n == name)
        .unwrap_or_else(|| panic!("biome {name} not in the 67-entry registry"));
    idx as u32
}

/// The biome name for a global registry id.
pub fn name(id: u32) -> &'static str {
    let reg = registry();
    reg.order[id as usize].as_str()
}

pub fn count() -> usize {
    registry().count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_has_67_biomes_in_official_wire_order() {
        assert_eq!(count(), 67);
        // Pinned against E180's official RegistryData packet capture.
        assert_eq!(name(0), "badlands");
        assert_eq!(name(9), "dark_forest");
        assert_eq!(name(31), "lush_caves");
        assert_eq!(name(42), "river");
        assert_eq!(name(66), "wooded_badlands");
        let names: Vec<&str> = registry().order.iter().map(String::as_str).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted, "official 26.3 wire registry is lexicographic");
    }

    #[test]
    fn name_to_id_round_trip() {
        for (i, n) in registry().order.iter().enumerate() {
            assert_eq!(id(n), i as u32, "biome {n}");
        }
    }
}
