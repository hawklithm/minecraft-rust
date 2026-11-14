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
//! The `age` lives in `BlockWorld.crops.ages` because the world stores plain
//! block ids; the wire state id is `state_of(block) + age` (each of these blocks
//! has a single `age` property, verified against `work/block_states.tsv`:
//! wheat/carrots/potatoes 8 states, beetroots 4, cactus/sugar cane 16).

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
        self.ages.insert(pos, 0);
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
