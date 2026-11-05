//! The vanilla biome registry ordering (global registry ids), extracted from
//! the decompiled `BiomeData.bootstrap` by `work/extract_biome_registry.py`
//! and compiled in with `include_str!`.
//!
//! The registration order is *hard-coded* in `BiomeData.bootstrap` (67 biome
//! `context.register` calls), so every biome's global registry id is recoverable
//! straight from the decompiled sources — no datapack registry sync required.
//! The wire biome palette (`LevelChunkSection.write`) stores these global ids,
//! and a vanilla client can resolve them against its own built-in biome
//! registry (which is populated from the same hard-coded order).
//!
//! Evidence (work/FINDINGS_LEDGER.md E46): `id 0 = the_void`,
//! `id 1 = plains`, `id 8 = forest`, `id 46 = ocean`, `id 66 = end_barrens`.

use serde::Deserialize;

/// `data/biome_registry.json` — `{"order": [...67 names...], "count": 67}`.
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

/// Global registry id of a biome name (registration order in
/// `BiomeData.bootstrap`). The first 67 names map to ids 0..66.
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
    fn registry_has_67_biomes_in_vanilla_order() {
        assert_eq!(count(), 67);
        // Pinned against work/extract_biome_registry.py.
        assert_eq!(name(0), "the_void");
        assert_eq!(name(1), "plains");
        assert_eq!(name(8), "forest");
        assert_eq!(name(46), "ocean");
        assert_eq!(name(66), "end_barrens");
    }

    #[test]
    fn name_to_id_round_trip() {
        for (i, n) in registry().order.iter().enumerate() {
            assert_eq!(id(n), i as u32, "biome {n}");
        }
    }
}
