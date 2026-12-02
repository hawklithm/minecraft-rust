//! E96/E160/E161: `RandomTick` state for crops, cactus, and sugar cane.
//!
//! Vanilla path: `ServerLevel.tickChunk` rolls `randomTickSpeed` positions per
//! section, and `CropBlock.randomTick` does
//! `if (random.nextInt((int)(25.0F / getGrowthSpeed(...)) + 1) == 0) grow()`.
//!
//! Boundaries (documented):
//! * only the four `CropBlock` subclasses plus cactus AGE are stored here;
//! * the growth-speed term is pinned to `1.0F` (the slowest case — bare dirt /
//!   no light bonuses), so the roll is `nextInt(26) == 0`;
//! * crops are sampled per *section that actually contains a crop*, not every
//!   loaded section — same per-crop probability shape, bounded cost.
//!
//! The Native palette is the durable/wire state; `BlockWorld.crops.ages` is the
//! random-tick index and is seeded from each loaded Native AGE property. Tick
//! updates are written back to the palette before being broadcast. The pinned
//! `work/state_props.tsv` lists wheat/carrots/potatoes with 8 AGE values,
//! beetroots with 4, and cactus/sugar cane with 16.

use std::collections::{BTreeSet, HashMap};
use std::sync::OnceLock;

use crate::block_interaction::Pos;

/// `CropBlock` subclass definition.
#[derive(Debug, Clone, Copy)]
pub struct CropDef {
    pub block_id: u32,
    pub block_name: &'static str,
    /// `CropBlock.getMaxAge()` — wheat/carrots/potatoes 7, beetroots 3.
    pub max_age: u8,
}

/// The four supported crops, resolved against the block registry once.
pub fn crop_defs() -> &'static [CropDef] {
    static DEFS: OnceLock<Vec<CropDef>> = OnceLock::new();
    DEFS.get_or_init(|| {
        [
            ("wheat", 7u8),
            ("carrots", 7),
            ("potatoes", 7),
            ("beetroots", 3),
        ]
        .iter()
        .filter_map(|(name, max_age)| {
            crate::worldgen::block_id(name).map(|block_id| CropDef {
                block_id,
                block_name: name,
                max_age: *max_age,
            })
        })
        .collect()
    })
}

/// Index into [`crop_defs`] when `block_id` is one of the supported crops.
pub fn crop_index(block_id: u32) -> Option<usize> {
    crop_defs().iter().position(|d| d.block_id == block_id)
}

pub fn crop_def(block_id: u32) -> Option<&'static CropDef> {
    crop_index(block_id).map(|i| &crop_defs()[i])
}

/// Age-bearing random-tick blocks modeled by `BlockWorld`. The four
/// `CropBlock` subclasses are listed in `crop_defs`; cactus and sugar cane use
/// the separate `AGE_15` path in `random_tick_other`.
pub fn native_age_block(block_id: u32) -> bool {
    static AGE_BLOCK_IDS: OnceLock<Vec<u32>> = OnceLock::new();
    AGE_BLOCK_IDS.get_or_init(|| {
        let mut ids: Vec<u32> = crop_defs().iter().map(|def| def.block_id).collect();
        ids.extend(["cactus", "sugar_cane"].into_iter()
            .filter_map(crate::worldgen::block_id));
        ids
    }).contains(&block_id)
}

/// Sapling species for which the current random-tick runtime models the Native
/// `stage` property and has a concrete growth handler. Potted saplings do not
/// random-tick as saplings, and dark/pale oak need tree features not modeled
/// here; those blocks remain palette-backed but are not registered as supported
/// random-tick behavior.
pub fn native_sapling_random_tick_block(block_id: u32) -> bool {
    static SAPLING_IDS: OnceLock<Vec<u32>> = OnceLock::new();
    SAPLING_IDS.get_or_init(|| [
        "oak_sapling", "spruce_sapling", "birch_sapling", "jungle_sapling",
        "acacia_sapling", "cherry_sapling", "azalea_sapling", "poplar_sapling",
    ].into_iter().filter_map(crate::worldgen::block_id).collect())
        .contains(&block_id)
}

/// Decode the value consumed by the modeled random-tick runtime. CropBlock,
/// cactus, and sugar cane use `AGE`; supported saplings use `stage`.
pub fn native_random_tick_stage(block_id: u32, state_id: u32) -> Option<u8> {
    if let Some(age) = native_age(block_id, state_id) {
        return Some(age);
    }
    if !native_sapling_random_tick_block(block_id)
        || crate::block_states::block_of_state(state_id) != Some(block_id)
    {
        return None;
    }
    let stage = crate::state_props::state_value(state_id, "stage")?.parse::<u8>().ok()?;
    (stage <= 1).then_some(stage)
}

/// Resolve the exact Native state emitted by the modeled random-tick runtime.
/// This keeps `state_at` and packet/palette commits independent of assumed
/// property ordering.
pub fn state_for_native_random_tick_stage(block_id: u32, stage: u8) -> Option<u32> {
    if native_age_block(block_id) {
        return state_for_native_age(block_id, stage);
    }
    if !native_sapling_random_tick_block(block_id) || stage > 1 {
        return None;
    }
    let stage_text = stage.to_string();
    crate::state_props::state_id(block_id, &[("stage", stage_text.as_str())])
}

/// Read the Native `AGE` property from an already validated global block
/// state. This deliberately decodes the property table instead of assuming
/// `state_id - state_of(block_id)` is an age, so a changed property ordering
/// cannot silently seed the runtime with the wrong age.
pub fn native_age(block_id: u32, state_id: u32) -> Option<u8> {
    if crate::block_states::block_of_state(state_id) != Some(block_id)
        || !native_age_block(block_id)
    {
        return None;
    }
    let age = crate::state_props::state_value(state_id, "age")?.parse::<u8>().ok()?;
    let max_age = crop_def(block_id).map_or(15, |def| def.max_age);
    (age <= max_age).then_some(age)
}

/// Resolve the exact Native global state ID for one modeled AGE value.
pub fn state_for_native_age(block_id: u32, age: u8) -> Option<u32> {
    if !native_age_block(block_id) {
        return None;
    }
    let max_age = crop_def(block_id).map_or(15, |def| def.max_age);
    if age > max_age {
        return None;
    }
    let age_text = age.to_string();
    crate::state_props::state_id(block_id, &[("age", age_text.as_str())])
}

/// Per-world crop state: `age` per position + the sections that need sampling.
#[derive(Debug, Clone)]
pub struct CropRuntime {
    pub ages: HashMap<Pos, u8>,
    /// Positions that participate in random ticks, including age-less blocks.
    active: BTreeSet<Pos>,
    /// Section coordinates (`pos >> 4`) that contain a random-tick block.
    pub sections: BTreeSet<(i32, i32, i32)>,
    /// `GameRules.RANDOM_TICK_SPEED`, default 3.
    pub random_tick_speed: u32,
    rng: u64,
}

impl Default for CropRuntime {
    fn default() -> Self {
        CropRuntime {
            ages: HashMap::new(),
            active: BTreeSet::new(),
            sections: BTreeSet::new(),
            random_tick_speed: 3,
            rng: 0x2545_F491_4F6C_DD1D,
        }
    }
}

impl CropRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    /// Deterministic LCG (same shape as the mob/redstone runtimes).
    pub fn next_u32(&mut self) -> u32 {
        self.rng = self
            .rng
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.rng >> 33) as u32
    }

    fn section_of(pos: Pos) -> (i32, i32, i32) {
        (pos.0 >> 4, pos.1 >> 4, pos.2 >> 4)
    }

    /// Register a freshly placed crop (`age = 0`).
    pub fn plant(&mut self, pos: Pos) {
        self.register_native_age(pos, 0);
    }

    /// Register an exact age decoded from the chunk's Native block-state
    /// palette. Also used by newly planted crops with age zero.
    pub fn register_native_age(&mut self, pos: Pos, age: u8) {
        self.ages.insert(pos, age);
        self.active.insert(pos);
        self.sections.insert(Self::section_of(pos));
    }

    /// E106: register section without writing an `age` property.
    ///
    /// Used for age-less `grass_block` and `sugar_cane`; adding an age would
    /// make `state_at` compute the wrong wire state id.
    pub fn activate(&mut self, pos: Pos) {
        self.active.insert(pos);
        self.sections.insert(Self::section_of(pos));
    }

    /// Forget a position that is no longer a crop.
    pub fn remove(&mut self, pos: Pos) {
        self.ages.remove(&pos);
        self.active.remove(&pos);
        let sec = Self::section_of(pos);
        // Sections also contain age-less random-tick blocks such as grass.
        if !self.active.iter().any(|p| Self::section_of(*p) == sec) {
            self.sections.remove(&sec);
        }
    }

    pub fn age_at(&self, pos: Pos) -> Option<u8> {
        self.ages.get(&pos).copied()
    }

    pub fn set_age(&mut self, pos: Pos, age: u8) {
        self.ages.insert(pos, age);
    }

    pub fn pending(&self) -> usize {
        self.ages.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_four_crops_resolve_against_the_registry() {
        let defs = crop_defs();
        assert_eq!(defs.len(), 4, "{defs:?}");
        for d in defs {
            assert!(crop_index(d.block_id).is_some(), "{d:?}");
        }
        assert_eq!(crop_def(crate::worldgen::block_id("wheat").unwrap()).unwrap().max_age, 7);
        assert_eq!(crop_def(crate::worldgen::block_id("beetroots").unwrap()).unwrap().max_age, 3);
    }

    #[test]
    fn native_age_decoder_covers_cropblock_and_age15_exceptions() {
        for (name, max_age) in [
            ("wheat", 7u8), ("carrots", 7), ("potatoes", 7),
            ("beetroots", 3), ("cactus", 15), ("sugar_cane", 15),
        ] {
            let block = crate::worldgen::block_id(name).expect("registered age block");
            assert!(native_age_block(block), "{name}");
            for age in 0..=max_age {
                let age_text = age.to_string();
                let state = crate::state_props::state_id(block, &[("age", age_text.as_str())])
                    .expect("pinned AGE value");
                assert_eq!(native_age(block, state), Some(age), "{name} age {age}");
            }
        }
        let wheat = crate::worldgen::block_id("wheat").unwrap();
        let stone = crate::worldgen::STONE;
        assert_eq!(native_age(stone, crate::block_states::state_of(stone)), None);
        assert_eq!(native_age(wheat, crate::block_states::state_of(stone)), None,
            "a state owned by another block is not an age source");
    }

    #[test]
    fn native_random_tick_stage_decodes_only_modeled_age_and_sapling_states() {
        let oak = crate::worldgen::block_id("oak_sapling").expect("oak sapling");
        assert!(native_sapling_random_tick_block(oak));
        for stage in 0..=1 {
            let text = stage.to_string();
            let state = crate::state_props::state_id(oak, &[("stage", text.as_str())])
                .expect("Native sapling stage");
            assert_eq!(native_random_tick_stage(oak, state), Some(stage));
            assert_eq!(state_for_native_random_tick_stage(oak, stage), Some(state));
        }
        let bamboo = crate::worldgen::block_id("bamboo_sapling").expect("bamboo sapling");
        assert!(!native_sapling_random_tick_block(bamboo),
            "bamboo has separate Native growth semantics and no implemented handler");
        assert_eq!(native_random_tick_stage(bamboo, crate::block_states::state_of(bamboo)), None);
        for name in ["potted_oak_sapling", "dark_oak_sapling", "pale_oak_sapling"] {
            let block = crate::worldgen::block_id(name).expect("pinned registered sapling block");
            assert!(!native_sapling_random_tick_block(block), "{name}");
            assert_eq!(native_random_tick_stage(block, crate::block_states::state_of(block)), None,
                "{name} must not seed the modeled sapling stage runtime");
        }
        let stone = crate::worldgen::STONE;
        assert_eq!(native_random_tick_stage(oak, crate::block_states::state_of(stone)), None,
            "a foreign state cannot seed sapling runtime stage");
    }

    #[test]
    fn plant_remove_tracks_sections() {
        let mut rt = CropRuntime::new();
        rt.plant((1, 66, 1));
        rt.plant((2, 66, 2));
        assert_eq!(rt.pending(), 2);
        assert_eq!(rt.sections.len(), 1, "same section");
        rt.remove((1, 66, 1));
        assert_eq!(rt.sections.len(), 1, "section still has a crop");
        rt.remove((2, 66, 2));
        assert_eq!(rt.sections.len(), 0);
        assert_eq!(rt.pending(), 0);
    }

    #[test]
    fn ages_start_at_zero() {
        let mut rt = CropRuntime::new();
        rt.plant((5, 70, 5));
        assert_eq!(rt.age_at((5, 70, 5)), Some(0));
        rt.set_age((5, 70, 5), 3);
        assert_eq!(rt.age_at((5, 70, 5)), Some(3));
        assert_eq!(rt.age_at((0, 0, 0)), None);
    }

    #[test]
    fn removing_one_active_block_keeps_its_section_until_all_are_removed() {
        let mut rt = CropRuntime::new();
        let grass = (1, 66, 1);
        let cactus = (2, 66, 2);
        rt.activate(grass);
        rt.plant(cactus);
        assert_eq!(rt.sections.len(), 1);
        rt.remove(cactus);
        assert!(rt.sections.contains(&(0, 4, 0)), "grass still random-ticks");
        rt.remove(grass);
        assert!(rt.sections.is_empty());
    }
}
