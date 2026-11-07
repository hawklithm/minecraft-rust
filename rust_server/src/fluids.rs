//! Fluids (L2-204 part 1), replicated from `world/level/material` of the
//! decompiled server-26.3.jar.
//!
//! Evidence (work/FINDINGS_LEDGER.md E19):
//!  - 5 built-in fluids, registration order in Fluids.java:
//!    empty=0, flowing_water=1, water=2, flowing_lava=3, lava=4
//!    (FluidIds.java L9-13, all plain "minecraft:<name>").
//!  - 26.3 dropped the old `flowDistance` field: FlowingFluid now exposes
//!    `getSlopeFindDistance(level)` + `getDropOff(level)` + `getTickDelay(level)`.
//!    WaterFluid: slope 4 / dropOff 1 / tick 5 (WaterFluid.java L81-103).
//!    LavaFluid: dimension-dependent via `isFastLava(level)` which reads
//!    `EnvironmentAttributes.FAST_LAVA` (LavaFluid.java L220-222):
//!    fast (Nether): slope 4 / dropOff 1 / tick 10; slow (Overworld):
//!    slope 2 / dropOff 2 / tick 30 (L143-170).
//!  - Lava's spread delay gets ×4 when a non-falling liquid gains height and
//!    `random.nextInt(4) == 0` (LavaFluid.getSpreadDelay L173-178).
//!  - Amount/height: Source amount = 8 (WaterFluid$Source L121-131, same for
//!    lava); flowing amount = LEVEL 1..7; `getOwnHeight = amount / 9.0f`,
//!    `getHeight = 1.0` when the same fluid is directly above, else ownHeight
//!    (FlowingFluid.java L509-519).
//!  - Legacy level: source -> 0 (LEVEL property absent); flowing ->
//!    `8 - min(amount,8)`, +8 when FALLING (FlowingFluid.getLegacyLevel L497-502).
//!    This is the classic 1..7 (+8 falling) scheme used by NBT/protocol.
//!  - Fluid states are indexed in a separate `FLUID_STATE_REGISTRY`
//!    IdMapper (Fluid.java L29) — built from every fluid's state definition
//!    (Fluids.java static block). Source state: no properties. Flowing:
//!    LEVEL (1..8, 8=source-equivalent amount) + FALLING boolean.

use crate::registry::{Identifier, Registry};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FluidKind {
    Empty,
    Water,
    Lava,
}

#[derive(Debug, Clone, Copy)]
pub struct Fluid {
    pub id: usize,
    pub path: &'static str,
    /// `getFlowing()` target (source -> flowing, flowing -> itself, empty -> itself).
    pub flowing_id: usize,
    /// `getSource()` target.
    pub source_id: usize,
    pub kind: FluidKind,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlowParams {
    pub slope_find_distance: u32,
    pub drop_off: u32,
    pub tick_delay: u32,
}

#[derive(Debug, Clone)]
pub struct FluidRegistry {
    registry: Registry<Fluid>,
}

impl FluidRegistry {
    pub fn builtin() -> Self {
        // Fluids.java declaration order: EMPTY, FLOWING_WATER, WATER, FLOWING_LAVA, LAVA
        let fluids: [Fluid; 5] = [
            Fluid { id: 0, path: "empty", flowing_id: 0, source_id: 0, kind: FluidKind::Empty },
            Fluid { id: 1, path: "flowing_water", flowing_id: 1, source_id: 2, kind: FluidKind::Water },
            Fluid { id: 2, path: "water", flowing_id: 1, source_id: 2, kind: FluidKind::Water },
            Fluid { id: 3, path: "flowing_lava", flowing_id: 3, source_id: 4, kind: FluidKind::Lava },
            Fluid { id: 4, path: "lava", flowing_id: 3, source_id: 4, kind: FluidKind::Lava },
        ];
        let mut registry = Registry::new(Identifier::literal("minecraft", "fluid"));
        for f in fluids {
            registry.register(Identifier::literal("minecraft", f.path), f).expect("duplicate fluid");
        }
        registry.freeze();
        FluidRegistry { registry }
    }

    pub fn len(&self) -> usize {
        self.registry.len()
    }

    pub fn by_id(&self, id: usize) -> Option<&Fluid> {
        self.registry.by_id(id)
    }

    pub fn id_of(&self, path: &str) -> Option<usize> {
        Identifier::try_parse(&format!("minecraft:{path}"))
            .and_then(|ident| self.registry.get_id(&ident))
    }

    /// Flow parameters for a fluid at a given dimension. `fast_lava` mirrors
    /// EnvironmentAttributes.FAST_LAVA (Nether = true, Overworld = false).
    pub fn flow_params(&self, id: usize, fast_lava: bool) -> Option<FlowParams> {
        let f = self.by_id(id)?;
        match f.kind {
            FluidKind::Empty => None,
            FluidKind::Water => Some(FlowParams { slope_find_distance: 4, drop_off: 1, tick_delay: 5 }),
            FluidKind::Lava => Some(FlowParams {
                slope_find_distance: if fast_lava { 4 } else { 2 },
                drop_off: if fast_lava { 1 } else { 2 },
                tick_delay: if fast_lava { 10 } else { 30 },
            }),
        }
    }

    /// LavaFluid.getSpreadDelay (L173-178): base tick delay, ×4 when both the
    /// old and the new state are non-empty / non-falling, the new height is
    /// greater, and `random.nextInt(4) != 0` (i.e. 3 of 4 rolls). E56 corrected
    /// the inverted roll this helper used to encode.
    pub fn lava_spread_delay(&self, fast_lava: bool, gains_height: bool, roll: u32) -> u32 {
        let base = if fast_lava { 10 } else { 30 };
        if gains_height && roll != 0 {
            base * 4
        } else {
            base
        }
    }
}

/// FlowingFluid.getOwnHeight (L517-519): amount/9.0f.
#[inline]
pub fn own_height(amount: u8) -> f32 {
    amount as f32 / 9.0
}

/// FlowingFluid.getHeight (L509-515): 1.0 when the same fluid sits directly
/// above, otherwise own height.
#[inline]
pub fn fluid_height(amount: u8, same_fluid_above: bool) -> f32 {
    if same_fluid_above {
        1.0
    } else {
        own_height(amount)
    }
}

/// FlowingFluid.getLegacyLevel (L497-502): source -> 0; flowing ->
/// 8 - min(amount,8), +8 when falling. Classic 1..7 (+8) scheme.
#[inline]
pub fn legacy_level(source: bool, amount: u8, falling: bool) -> u8 {
    if source {
        0
    } else {
        let base = 8u16.saturating_sub(amount as u16);
        let v = base + if falling { 8 } else { 0 };
        v as u8
    }
}

/// Source amount (WaterFluid$Source.getAmount L121-126, same for lava).
pub const SOURCE_AMOUNT: u8 = 8;
/// Flowing LEVEL property range: 1..7.
pub const FLOWING_LEVEL_RANGE: std::ops::RangeInclusive<u8> = 1..=7;

#[cfg(test)]
mod tests {
    use super::*;

    fn reg() -> FluidRegistry {
        FluidRegistry::builtin()
    }

    #[test]
    fn registry_size_and_ids() {
        let r = reg();
        assert_eq!(r.len(), 5);
        assert_eq!(r.by_id(0).unwrap().path, "empty");
        assert_eq!(r.by_id(1).unwrap().path, "flowing_water");
        assert_eq!(r.by_id(2).unwrap().path, "water");
        assert_eq!(r.by_id(3).unwrap().path, "flowing_lava");
        assert_eq!(r.by_id(4).unwrap().path, "lava");
        assert_eq!(r.id_of("water"), Some(2));
        assert_eq!(r.id_of("flowing_lava"), Some(3));
    }

    #[test]
    fn source_and_flowing_links() {
        let r = reg();
        assert_eq!(r.by_id(2).unwrap().flowing_id, 1); // water -> flowing_water
        assert_eq!(r.by_id(2).unwrap().source_id, 2);
        assert_eq!(r.by_id(1).unwrap().source_id, 2); // flowing -> water
        assert_eq!(r.by_id(4).unwrap().flowing_id, 3);
    }

    #[test]
    fn water_flow_params_constant() {
        let r = reg();
        let p = r.flow_params(2, false).unwrap();
        assert_eq!((p.slope_find_distance, p.drop_off, p.tick_delay), (4, 1, 5));
        assert_eq!(p, r.flow_params(2, true).unwrap()); // water ignores fast-lava
        assert_eq!(r.flow_params(0, false), None); // empty
    }

    #[test]
    fn lava_flow_params_dimension_dependent() {
        let r = reg();
        let slow = r.flow_params(4, false).unwrap();
        assert_eq!((slow.slope_find_distance, slow.drop_off, slow.tick_delay), (2, 2, 30));
        let fast = r.flow_params(4, true).unwrap();
        assert_eq!((fast.slope_find_distance, fast.drop_off, fast.tick_delay), (4, 1, 10));
    }

    #[test]
    fn lava_spread_delay_x4_rule() {
        // LavaFluid.getSpreadDelay: ×4 when nextInt(4) != 0 (3 of 4 rolls).
        let r = reg();
        assert_eq!(r.lava_spread_delay(false, true, 0), 30);
        assert_eq!(r.lava_spread_delay(false, true, 1), 120);
        assert_eq!(r.lava_spread_delay(false, true, 3), 120);
        assert_eq!(r.lava_spread_delay(false, false, 1), 30);
        assert_eq!(r.lava_spread_delay(true, true, 1), 40);
    }

    #[test]
    fn height_and_amount() {
        assert!((own_height(8) - 8.0 / 9.0).abs() < 1e-6);
        assert!((fluid_height(7, false) - 7.0 / 9.0).abs() < 1e-6);
        assert_eq!(fluid_height(3, true), 1.0);
        assert_eq!(SOURCE_AMOUNT, 8);
        assert_eq!(*FLOWING_LEVEL_RANGE.start(), 1);
        assert_eq!(*FLOWING_LEVEL_RANGE.end(), 7);
    }

    #[test]
    fn legacy_level_mapping() {
        assert_eq!(legacy_level(true, 8, false), 0); // source: no LEVEL property
        assert_eq!(legacy_level(false, 7, false), 1);
        assert_eq!(legacy_level(false, 1, false), 7);
        assert_eq!(legacy_level(false, 1, true), 15); // 7 + 8 falling
        assert_eq!(legacy_level(false, 8, false), 0); // clamp min(amount,8)
    }
}
