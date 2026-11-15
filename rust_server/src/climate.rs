//! Vanilla biome climate lookup (E46), replicated from `OverworldBiomeBuilder`
//! + `Climate.ParameterList` (decompiled server-26.3.jar).
//!
//! Evidence (work/FINDINGS_LEDGER.md E46):
//!  - The overworld biome decision tree is **hard-coded** in
//!    `OverworldBiomeBuilder` (483 lines): 5 temperature spans, 5 humidity
//!    spans, 7 erosion spans, 8 continentalness spans, and six biome matrices
//!    (OCEANS / MIDDLE_BIOMES / PLATEAU_BIOMES / SHATTERED_BIOMES + their
//!    `_VARIANT` siblings). `addBiomes` = `addOffCoastBiomes` +
//!    `addInlandBiomes` + `addUndergroundBiomes`, each emitting
//!    `(Climate.ParameterPoint, biome)` pairs.
//!  - `Climate.ParameterList` picks the biome by **nearest-neighbour** in a
//!    7-parameter space (temperature, humidity, continentalness, erosion,
//!    depth, weirdness + a scalar `offset`). Each `Parameter` is a quantized
//!    `[min, max]` span; `distance(target)` is 0 inside the span and the
//!    distance to the nearest edge outside it. `ParameterPoint.fitness` is the
//!    sum of the six per-axis distances squared plus `offset^2` — the
//!    brute-force `findValueBruteForce` returns the biome with the lowest
//!    fitness.
//!  - `Climate.quantizeCoord(v) = (long)(v * 10000)`; the climate sampler
//!    (`Climate.Sampler.sample`) samples all six density roots at **block
//!    coordinates** (`QuartPos.toBlock(quart) = quart * 4`), so each 4×4×4
//!    cell resolves exactly one biome.
//!  - The six climate parameters bind to `noise_router` roots
//!    `temperature / vegetation(=humidity) / continents(=continentalness) /
//!    erosion / depth / ridges(=weirdness)` — all present in the density pack.
//!
//! This module only produces a biome **name** (the short identifier, e.g.
//! "plains"); mapping that name to the global registry id (registration order
//! in `BiomeData.bootstrap`, see `data/biome_registry.json`) is done by the
//! caller. That keeps the decision tree decoupled from registry ordering.

/// `Climate.quantizeCoord`: the fixed-point scale (v × 10000).
pub const QUANTIZATION: f32 = 10000.0;

#[inline]
pub fn quantize(v: f32) -> i64 {
    (v * QUANTIZATION) as i64
}

/// A quantized `[min, max]` parameter span (`Climate.Parameter`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Parameter {
    pub min: i64,
    pub max: i64,
}

impl Parameter {
    pub fn span(min: f32, max: f32) -> Self {
        Parameter { min: quantize(min), max: quantize(max) }
    }
    pub fn point(v: f32) -> Self {
        Parameter { min: quantize(v), max: quantize(v) }
    }
    /// `Climate.Parameter.span(Parameter, Parameter)`: the union of two
    /// spans (min of the mins, max of the maxes).
    pub fn join(a: &Self, b: &Self) -> Self {
        Parameter { min: a.min.min(b.min), max: a.max.max(b.max) }
    }
    /// `Climate.Parameter.distance`: 0 inside the span, else the distance to
    /// the nearest edge (above the max, or below the min).
    #[inline]
    pub fn distance(&self, target: i64) -> i64 {
        let above = target - self.max;
        let below = self.min - target;
        if above > 0 {
            above
        } else {
            below.max(0)
        }
    }
}

/// A 7-parameter climate point (`Climate.ParameterPoint`).
#[derive(Debug, Clone)]
pub struct ParameterPoint {
    pub temperature: Parameter,
    pub humidity: Parameter,
    pub continentalness: Parameter,
    pub erosion: Parameter,
    pub depth: Parameter,
    pub weirdness: Parameter,
    pub offset: i64,
}

impl ParameterPoint {
    pub fn new(
        temperature: Parameter,
        humidity: Parameter,
        continentalness: Parameter,
        erosion: Parameter,
        depth: Parameter,
        weirdness: Parameter,
        offset: f32,
    ) -> Self {
        ParameterPoint {
            temperature,
            humidity,
            continentalness,
            erosion,
            depth,
            weirdness,
            offset: quantize(offset),
        }
    }

    /// `Climate.ParameterPoint.fitness`: sum of the six per-axis distances
    /// squared, plus the scalar offset squared (offset is a point, so its
    /// "distance" to itself is 0 and the term is `offset^2`).
    #[inline]
    pub fn fitness(&self, target: &Target) -> i64 {
        let mut d = self.offset.wrapping_mul(self.offset);
        d += self.temperature.distance(target.temperature).wrapping_mul(self.temperature.distance(target.temperature));
        d += self.humidity.distance(target.humidity).wrapping_mul(self.humidity.distance(target.humidity));
        d += self.continentalness.distance(target.continentalness).wrapping_mul(self.continentalness.distance(target.continentalness));
        d += self.erosion.distance(target.erosion).wrapping_mul(self.erosion.distance(target.erosion));
        d += self.depth.distance(target.depth).wrapping_mul(self.depth.distance(target.depth));
        d += self.weirdness.distance(target.weirdness).wrapping_mul(self.weirdness.distance(target.weirdness));
        d
    }
}

/// A quantized 6-parameter climate target (`Climate.TargetPoint`).
#[derive(Debug, Clone, Copy)]
pub struct Target {
    pub temperature: i64,
    pub humidity: i64,
    pub continentalness: i64,
    pub erosion: i64,
    pub depth: i64,
    pub weirdness: i64,
}

pub fn target(t: f32, h: f32, c: f32, e: f32, d: f32, w: f32) -> Target {
    Target {
        temperature: quantize(t),
        humidity: quantize(h),
        continentalness: quantize(c),
        erosion: quantize(e),
        depth: quantize(d),
        weirdness: quantize(w),
    }
}

/// The overworld biome decision tree. `biome()` is the brute-force
/// nearest-neighbour lookup (`findValueBruteForce`).
pub struct BiomeClimate {
    /// (ParameterPoint, biome name) pairs emitted by `addBiomes`.
    entries: Vec<(ParameterPoint, &'static str)>,
}

// The six biome matrices (OverworldBiomeBuilder L58-63), as biome names.
// `None` means the variant cell falls back to the base matrix.
type Opt = Option<&'static str>;

const OCEANS: [[&'static str; 5]; 2] = [
    ["deep_frozen_ocean", "deep_cold_ocean", "deep_ocean", "deep_lukewarm_ocean", "warm_ocean"],
    ["frozen_ocean", "cold_ocean", "ocean", "lukewarm_ocean", "warm_ocean"],
];
const MIDDLE_BIOMES: [[&'static str; 5]; 5] = [
    ["snowy_plains", "snowy_plains", "snowy_plains", "snowy_taiga", "taiga"],
    ["plains", "plains", "forest", "taiga", "old_growth_spruce_taiga"],
    ["flower_forest", "plains", "forest", "birch_forest", "dark_forest"],
    ["savanna", "savanna", "forest", "jungle", "jungle"],
    ["desert", "desert", "desert", "desert", "desert"],
];
const MIDDLE_BIOMES_VARIANT: [[Opt; 5]; 5] = [
    [Some("ice_spikes"), None, Some("snowy_taiga"), None, None],
    [Some("dappled_forest"), None, None, None, Some("old_growth_pine_taiga")],
    [Some("sunflower_plains"), None, None, Some("old_growth_birch_forest"), None],
    [None, None, Some("plains"), Some("sparse_jungle"), Some("bamboo_jungle")],
    [None, None, None, None, None],
];
const PLATEAU_BIOMES: [[&'static str; 5]; 5] = [
    ["snowy_plains", "snowy_plains", "snowy_plains", "snowy_taiga", "snowy_taiga"],
    ["meadow", "meadow", "forest", "taiga", "old_growth_spruce_taiga"],
    ["meadow", "meadow", "meadow", "meadow", "pale_garden"],
    ["savanna_plateau", "savanna_plateau", "forest", "forest", "jungle"],
    ["badlands", "badlands", "badlands", "wooded_badlands", "wooded_badlands"],
];
const PLATEAU_BIOMES_VARIANT: [[Opt; 5]; 5] = [
    [Some("ice_spikes"), None, None, None, None],
    [Some("cherry_grove"), None, Some("meadow"), Some("meadow"), Some("old_growth_pine_taiga")],
    [Some("cherry_grove"), Some("cherry_grove"), Some("forest"), Some("birch_forest"), None],
    [None, None, None, None, None],
    [Some("eroded_badlands"), Some("eroded_badlands"), None, None, None],
];
const SHATTERED_BIOMES: [[Opt; 5]; 5] = [
    [Some("windswept_gravelly_hills"), Some("windswept_gravelly_hills"), Some("windswept_hills"), Some("windswept_forest"), Some("windswept_forest")],
    [Some("windswept_gravelly_hills"), Some("windswept_gravelly_hills"), Some("windswept_hills"), Some("windswept_forest"), Some("windswept_forest")],
    [Some("windswept_hills"), Some("windswept_hills"), Some("windswept_hills"), Some("windswept_forest"), Some("windswept_forest")],
    [None, None, None, None, None],
    [None, None, None, None, None],
];

// 6 span bounds for 5 temperature spans; 6 for 5 humidity; 8 for 7 erosion.
const TEMPERATURES: [f32; 6] = [-1.0, -0.45, -0.15, 0.2, 0.55, 1.0];
const HUMIDITIES: [f32; 6] = [-1.0, -0.35, -0.1, 0.1, 0.3, 1.0];
const EROSIONS: [f32; 8] = [-1.0, -0.78, -0.375, -0.2225, 0.05, 0.45, 0.55, 1.0];

const MUSHROOM_CONTINENTAL: (f32, f32) = (-1.2, -1.05);
const DEEP_OCEAN_CONTINENTAL: (f32, f32) = (-1.05, -0.455);
const OCEAN_CONTINENTAL: (f32, f32) = (-0.455, -0.19);
const COAST_CONTINENTAL: (f32, f32) = (-0.19, -0.11);
const INLAND_CONTINENTAL: (f32, f32) = (-0.11, 0.55);
const NEAR_INLAND_CONTINENTAL: (f32, f32) = (-0.11, 0.03);
const MID_INLAND_CONTINENTAL: (f32, f32) = (0.03, 0.3);
const FAR_INLAND_CONTINENTAL: (f32, f32) = (0.3, 1.0);

const LOW_START: f32 = 0.26666668;
const HIGH_END: f32 = 0.93333334;
const PEAK_START: f32 = 0.56666666;
const PEAK_END: f32 = 0.7666667;

fn temperature_span(i: usize) -> Parameter {
    let t = TEMPERATURES;
    Parameter::span(t[i], t[i + 1])
}
fn humidity_span(i: usize) -> Parameter {
    let h = HUMIDITIES;
    Parameter::span(h[i], h[i + 1])
}
fn erosion_span(i: usize) -> Parameter {
    let e = EROSIONS;
    Parameter::span(e[i], e[i + 1])
}
fn continental_span(range: (f32, f32)) -> Parameter {
    Parameter::span(range.0, range.1)
}
fn span2(a: Parameter, b: Parameter) -> Parameter {
    Parameter::join(&a, &b)
}
fn point(v: f32) -> Parameter {
    Parameter::point(v)
}
fn full() -> Parameter {
    Parameter::span(-1.0, 1.0)
}
fn frozen() -> Parameter {
    temperature_span(0)
}
fn unfrozen() -> Parameter {
    // Climate.Parameter.span(temperatures[1], temperatures[4]) → the
    // combined interval from the min of span[1] to the max of span[4].
    Parameter { min: temperature_span(1).min, max: temperature_span(4).max }
}

/// A tiny builder collecting (ParameterPoint, biome) pairs.
#[derive(Default)]
struct Builder {
    entries: Vec<(ParameterPoint, &'static str)>,
}
impl Builder {
    /// `addSurfaceBiome`: emits two entries (depth = point(0) and point(1)).
    fn surface(&mut self, t: Parameter, h: Parameter, c: Parameter, e: Parameter, w: Parameter, biome: &'static str) {
        self.entries.push((ParameterPoint::new(t, h, c, e, point(0.0), w, 0.0), biome));
        self.entries.push((ParameterPoint::new(t, h, c, e, point(1.0), w, 0.0), biome));
    }
    fn underground(&mut self, t: Parameter, h: Parameter, c: Parameter, e: Parameter, w: Parameter, biome: &'static str) {
        self.entries.push((ParameterPoint::new(t, h, c, e, Parameter::span(0.2, 0.9), w, 0.0), biome));
    }
    fn bottom(&mut self, t: Parameter, h: Parameter, c: Parameter, e: Parameter, w: Parameter, biome: &'static str) {
        self.entries.push((ParameterPoint::new(t, h, c, e, point(1.1), w, 0.0), biome));
    }
}

impl BiomeClimate {
    pub fn new() -> Self {
        let mut b = Builder::default();
        Self::add_off_coast(&mut b);
        Self::add_inland(&mut b);
        Self::add_underground(&mut b);
        BiomeClimate { entries: b.entries }
    }

    /// Brute-force nearest-neighbour biome lookup (`findValueBruteForce`).
    /// `the_void` is the deterministic fallback for degenerate climate (the
    /// first registered biome, id 0).
    pub fn biome(&self, t: f32, h: f32, c: f32, e: f32, d: f32, w: f32) -> &'static str {
        let target = target(t, h, c, e, d, w);
        let mut best: i64 = i64::MAX;
        let mut best_biome = "the_void";
        for (point, name) in &self.entries {
            let f = point.fitness(&target);
            if f < best {
                best = f;
                best_biome = name;
            }
        }
        best_biome
    }

    // ---- addOffCoastBiomes (L105-112) -------------------------------------
    fn add_off_coast(b: &mut Builder) {
        // MUSHROOM_FIELDS on the mushroom-fields continentalness span.
        b.surface(full(), full(), continental_span(MUSHROOM_CONTINENTAL), full(), full(), "mushroom_fields");
        for ti in 0..5 {
            let temperature = temperature_span(ti);
            b.surface(temperature, full(), continental_span(DEEP_OCEAN_CONTINENTAL), full(), full(), OCEANS[0][ti]);
            b.surface(temperature, full(), continental_span(OCEAN_CONTINENTAL), full(), full(), OCEANS[1][ti]);
        }
    }

    // ---- addInlandBiomes (L114-128) ----------------------------------------
    fn add_inland(b: &mut Builder) {
        Self::add_mid_slice(b, Parameter::span(-1.0, -0.93333334));
        Self::add_high_slice(b, Parameter::span(-0.93333334, -0.7666667));
        Self::add_peaks(b, Parameter::span(-0.7666667, -0.56666666));
        Self::add_high_slice(b, Parameter::span(-0.56666666, -0.4));
        Self::add_mid_slice(b, Parameter::span(-0.4, -0.26666668));
        Self::add_low_slice(b, Parameter::span(-0.26666668, -0.05));
        Self::add_valleys(b, Parameter::span(-0.05, 0.05));
        Self::add_low_slice(b, Parameter::span(0.05, LOW_START));
        Self::add_mid_slice(b, Parameter::span(LOW_START, 0.4));
        Self::add_high_slice(b, Parameter::span(0.4, PEAK_START));
        Self::add_peaks(b, Parameter::span(PEAK_START, PEAK_END));
        Self::add_high_slice(b, Parameter::span(PEAK_END, HIGH_END));
        Self::add_mid_slice(b, Parameter::span(HIGH_END, 1.0));
    }

    // ---- pick* helpers (L295-374) ------------------------------------------
    fn pick_middle(ti: usize, hi: usize, weird: Parameter) -> &'static str {
        if weird.max < 0 {
            MIDDLE_BIOMES[ti][hi]
        } else {
            MIDDLE_BIOMES_VARIANT[ti][hi].unwrap_or(MIDDLE_BIOMES[ti][hi])
        }
    }
    fn pick_middle_or_badlands_hot(ti: usize, hi: usize, weird: Parameter) -> &'static str {
        if ti == 4 {
            Self::pick_badlands(hi, weird)
        } else {
            Self::pick_middle(ti, hi, weird)
        }
    }
    fn pick_middle_or_badlands_hot_or_slope_cold(ti: usize, hi: usize, weird: Parameter) -> &'static str {
        if ti == 0 {
            Self::pick_slope(ti, hi, weird)
        } else {
            Self::pick_middle_or_badlands_hot(ti, hi, weird)
        }
    }
    fn maybe_windswept_savanna(ti: usize, hi: usize, weird: Parameter, underlying: &'static str) -> &'static str {
        if ti > 1 && hi < 4 && weird.max >= 0 {
            "windswept_savanna"
        } else {
            underlying
        }
    }
    fn pick_shattered_coast(ti: usize, hi: usize, weird: Parameter) -> &'static str {
        let beach_or_middle = if weird.max >= 0 {
            Self::pick_middle(ti, hi, weird)
        } else {
            Self::pick_beach(ti, hi)
        };
        Self::maybe_windswept_savanna(ti, hi, weird, beach_or_middle)
    }
    fn pick_beach(ti: usize, _hi: usize) -> &'static str {
        if ti == 0 {
            "snowy_beach"
        } else if ti == 4 {
            "desert"
        } else {
            "beach"
        }
    }
    fn pick_badlands(hi: usize, weird: Parameter) -> &'static str {
        if hi < 2 {
            if weird.max < 0 {
                "badlands"
            } else {
                "eroded_badlands"
            }
        } else if hi < 3 {
            "badlands"
        } else {
            "wooded_badlands"
        }
    }
    fn pick_plateau(ti: usize, hi: usize, weird: Parameter) -> &'static str {
        if weird.max >= 0 {
            if let Some(v) = PLATEAU_BIOMES_VARIANT[ti][hi] {
                return v;
            }
        }
        PLATEAU_BIOMES[ti][hi]
    }
    fn pick_peak(ti: usize, hi: usize, weird: Parameter) -> &'static str {
        if ti <= 2 {
            if weird.max < 0 {
                "jagged_peaks"
            } else {
                "frozen_peaks"
            }
        } else if ti == 3 {
            "stony_peaks"
        } else {
            Self::pick_badlands(hi, weird)
        }
    }
    fn pick_slope(ti: usize, hi: usize, weird: Parameter) -> &'static str {
        if ti >= 3 {
            Self::pick_plateau(ti, hi, weird)
        } else if hi <= 1 {
            "snowy_slopes"
        } else {
            "grove"
        }
    }
    fn pick_shattered(ti: usize, hi: usize, weird: Parameter) -> &'static str {
        SHATTERED_BIOMES[ti][hi].unwrap_or(Self::pick_middle(ti, hi, weird))
    }

    // ---- addPeaks (L130-155) -----------------------------------------------
    fn add_peaks(b: &mut Builder, weird: Parameter) {
        for ti in 0..5 {
            let temperature = temperature_span(ti);
            for hi in 0..5 {
                let humidity = humidity_span(hi);
                let middle = Self::pick_middle(ti, hi, weird);
                let middle_or_bad = Self::pick_middle_or_badlands_hot(ti, hi, weird);
                let middle_or_bad_or_slope = Self::pick_middle_or_badlands_hot_or_slope_cold(ti, hi, weird);
                let plateau = Self::pick_plateau(ti, hi, weird);
                let shattered = Self::pick_shattered(ti, hi, weird);
                let shattered_or_ws = Self::maybe_windswept_savanna(ti, hi, weird, shattered);
                let peak = Self::pick_peak(ti, hi, weird);
                b.surface(temperature, humidity, span2(continental_span(COAST_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(0), weird, peak);
                b.surface(temperature, humidity, span2(continental_span(COAST_CONTINENTAL), continental_span(NEAR_INLAND_CONTINENTAL)), erosion_span(1), weird, middle_or_bad_or_slope);
                b.surface(temperature, humidity, span2(continental_span(MID_INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(1), weird, peak);
                b.surface(temperature, humidity, span2(continental_span(COAST_CONTINENTAL), continental_span(NEAR_INLAND_CONTINENTAL)), span2(erosion_span(2), erosion_span(3)), weird, middle);
                b.surface(temperature, humidity, span2(continental_span(MID_INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(2), weird, plateau);
                b.surface(temperature, humidity, continental_span(MID_INLAND_CONTINENTAL), erosion_span(3), weird, middle_or_bad);
                b.surface(temperature, humidity, continental_span(FAR_INLAND_CONTINENTAL), erosion_span(3), weird, plateau);
                b.surface(temperature, humidity, span2(continental_span(COAST_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(4), weird, middle);
                b.surface(temperature, humidity, span2(continental_span(COAST_CONTINENTAL), continental_span(NEAR_INLAND_CONTINENTAL)), erosion_span(5), weird, shattered_or_ws);
                b.surface(temperature, humidity, span2(continental_span(MID_INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(5), weird, shattered);
                b.surface(temperature, humidity, span2(continental_span(COAST_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(6), weird, middle);
            }
        }
    }

    // ---- addHighSlice (L157-185) -------------------------------------------
    fn add_high_slice(b: &mut Builder, weird: Parameter) {
        for ti in 0..5 {
            let temperature = temperature_span(ti);
            for hi in 0..5 {
                let humidity = humidity_span(hi);
                let middle = Self::pick_middle(ti, hi, weird);
                let middle_or_bad = Self::pick_middle_or_badlands_hot(ti, hi, weird);
                let middle_or_bad_or_slope = Self::pick_middle_or_badlands_hot_or_slope_cold(ti, hi, weird);
                let plateau = Self::pick_plateau(ti, hi, weird);
                let shattered = Self::pick_shattered(ti, hi, weird);
                let middle_or_ws = Self::maybe_windswept_savanna(ti, hi, weird, middle);
                let slope = Self::pick_slope(ti, hi, weird);
                let peak = Self::pick_peak(ti, hi, weird);
                b.surface(temperature, humidity, continental_span(COAST_CONTINENTAL), span2(erosion_span(0), erosion_span(1)), weird, middle);
                b.surface(temperature, humidity, continental_span(NEAR_INLAND_CONTINENTAL), erosion_span(0), weird, slope);
                b.surface(temperature, humidity, span2(continental_span(MID_INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(0), weird, peak);
                b.surface(temperature, humidity, continental_span(NEAR_INLAND_CONTINENTAL), erosion_span(1), weird, middle_or_bad_or_slope);
                b.surface(temperature, humidity, span2(continental_span(MID_INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(1), weird, slope);
                b.surface(temperature, humidity, span2(continental_span(COAST_CONTINENTAL), continental_span(NEAR_INLAND_CONTINENTAL)), span2(erosion_span(2), erosion_span(3)), weird, middle);
                b.surface(temperature, humidity, span2(continental_span(MID_INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(2), weird, plateau);
                b.surface(temperature, humidity, continental_span(MID_INLAND_CONTINENTAL), erosion_span(3), weird, middle_or_bad);
                b.surface(temperature, humidity, continental_span(FAR_INLAND_CONTINENTAL), erosion_span(3), weird, plateau);
                b.surface(temperature, humidity, span2(continental_span(COAST_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(4), weird, middle);
                b.surface(temperature, humidity, span2(continental_span(COAST_CONTINENTAL), continental_span(NEAR_INLAND_CONTINENTAL)), erosion_span(5), weird, middle_or_ws);
                b.surface(temperature, humidity, span2(continental_span(MID_INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(5), weird, shattered);
                b.surface(temperature, humidity, span2(continental_span(COAST_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(6), weird, middle);
            }
        }
    }

    // ---- addMidSlice (L187-233) --------------------------------------------
    fn add_mid_slice(b: &mut Builder, weird: Parameter) {
        b.surface(full(), full(), continental_span(COAST_CONTINENTAL), span2(erosion_span(0), erosion_span(2)), weird, "stony_shore");
        b.surface(span2(temperature_span(1), temperature_span(2)), full(), span2(continental_span(NEAR_INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(6), weird, "swamp");
        b.surface(span2(temperature_span(3), temperature_span(4)), full(), span2(continental_span(NEAR_INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(6), weird, "mangrove_swamp");
        for ti in 0..5 {
            let temperature = temperature_span(ti);
            for hi in 0..5 {
                let humidity = humidity_span(hi);
                let middle = Self::pick_middle(ti, hi, weird);
                let middle_or_bad = Self::pick_middle_or_badlands_hot(ti, hi, weird);
                let middle_or_bad_or_slope = Self::pick_middle_or_badlands_hot_or_slope_cold(ti, hi, weird);
                let shattered = Self::pick_shattered(ti, hi, weird);
                let plateau = Self::pick_plateau(ti, hi, weird);
                let beach = Self::pick_beach(ti, hi);
                let middle_or_ws = Self::maybe_windswept_savanna(ti, hi, weird, middle);
                let shattered_coast = Self::pick_shattered_coast(ti, hi, weird);
                let slope = Self::pick_slope(ti, hi, weird);
                b.surface(temperature, humidity, span2(continental_span(NEAR_INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(0), weird, slope);
                b.surface(temperature, humidity, span2(continental_span(NEAR_INLAND_CONTINENTAL), continental_span(MID_INLAND_CONTINENTAL)), erosion_span(1), weird, middle_or_bad_or_slope);
                b.surface(temperature, humidity, continental_span(FAR_INLAND_CONTINENTAL), erosion_span(1), weird, if ti == 0 { slope } else { plateau });
                b.surface(temperature, humidity, continental_span(NEAR_INLAND_CONTINENTAL), erosion_span(2), weird, middle);
                b.surface(temperature, humidity, continental_span(MID_INLAND_CONTINENTAL), erosion_span(2), weird, middle_or_bad);
                b.surface(temperature, humidity, continental_span(FAR_INLAND_CONTINENTAL), erosion_span(2), weird, plateau);
                b.surface(temperature, humidity, span2(continental_span(COAST_CONTINENTAL), continental_span(NEAR_INLAND_CONTINENTAL)), erosion_span(3), weird, middle);
                b.surface(temperature, humidity, span2(continental_span(MID_INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(3), weird, middle_or_bad);
                if weird.max < 0 {
                    b.surface(temperature, humidity, continental_span(COAST_CONTINENTAL), erosion_span(4), weird, beach);
                    b.surface(temperature, humidity, span2(continental_span(NEAR_INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(4), weird, middle);
                } else {
                    b.surface(temperature, humidity, span2(continental_span(COAST_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(4), weird, middle);
                }
                b.surface(temperature, humidity, continental_span(COAST_CONTINENTAL), erosion_span(5), weird, shattered_coast);
                b.surface(temperature, humidity, continental_span(NEAR_INLAND_CONTINENTAL), erosion_span(5), weird, middle_or_ws);
                b.surface(temperature, humidity, span2(continental_span(MID_INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(5), weird, shattered);
                if weird.max < 0 {
                    b.surface(temperature, humidity, continental_span(COAST_CONTINENTAL), erosion_span(6), weird, beach);
                } else {
                    b.surface(temperature, humidity, continental_span(COAST_CONTINENTAL), erosion_span(6), weird, middle);
                }
                if ti == 0 {
                    b.surface(temperature, humidity, span2(continental_span(NEAR_INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(6), weird, middle);
                }
            }
        }
    }

    // ---- addLowSlice (L235-264) ---------------------------------------------
    fn add_low_slice(b: &mut Builder, weird: Parameter) {
        b.surface(full(), full(), continental_span(COAST_CONTINENTAL), span2(erosion_span(0), erosion_span(2)), weird, "stony_shore");
        b.surface(span2(temperature_span(1), temperature_span(2)), full(), span2(continental_span(NEAR_INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(6), weird, "swamp");
        b.surface(span2(temperature_span(3), temperature_span(4)), full(), span2(continental_span(NEAR_INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(6), weird, "mangrove_swamp");
        for ti in 0..5 {
            let temperature = temperature_span(ti);
            for hi in 0..5 {
                let humidity = humidity_span(hi);
                let middle = Self::pick_middle(ti, hi, weird);
                let middle_or_bad = Self::pick_middle_or_badlands_hot(ti, hi, weird);
                let middle_or_bad_or_slope = Self::pick_middle_or_badlands_hot_or_slope_cold(ti, hi, weird);
                let beach = Self::pick_beach(ti, hi);
                let middle_or_ws = Self::maybe_windswept_savanna(ti, hi, weird, middle);
                let shattered_coast = Self::pick_shattered_coast(ti, hi, weird);
                b.surface(temperature, humidity, continental_span(NEAR_INLAND_CONTINENTAL), span2(erosion_span(0), erosion_span(1)), weird, middle_or_bad);
                b.surface(temperature, humidity, span2(continental_span(MID_INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), span2(erosion_span(0), erosion_span(1)), weird, middle_or_bad_or_slope);
                b.surface(temperature, humidity, continental_span(NEAR_INLAND_CONTINENTAL), span2(erosion_span(2), erosion_span(3)), weird, middle);
                b.surface(temperature, humidity, span2(continental_span(MID_INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), span2(erosion_span(2), erosion_span(3)), weird, middle_or_bad);
                b.surface(temperature, humidity, continental_span(COAST_CONTINENTAL), span2(erosion_span(3), erosion_span(4)), weird, beach);
                b.surface(temperature, humidity, span2(continental_span(NEAR_INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(4), weird, middle);
                b.surface(temperature, humidity, continental_span(COAST_CONTINENTAL), erosion_span(5), weird, shattered_coast);
                b.surface(temperature, humidity, continental_span(NEAR_INLAND_CONTINENTAL), erosion_span(5), weird, middle_or_ws);
                b.surface(temperature, humidity, span2(continental_span(MID_INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(5), weird, middle);
                b.surface(temperature, humidity, continental_span(COAST_CONTINENTAL), erosion_span(6), weird, beach);
                if ti == 0 {
                    b.surface(temperature, humidity, span2(continental_span(NEAR_INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(6), weird, middle);
                }
            }
        }
    }

    // ---- addValleys (L266-286) ---------------------------------------------
    fn add_valleys(b: &mut Builder, weird: Parameter) {
        b.surface(frozen(), full(), continental_span(COAST_CONTINENTAL), span2(erosion_span(0), erosion_span(1)), weird, if weird.max < 0 { "stony_shore" } else { "frozen_river" });
        b.surface(unfrozen(), full(), continental_span(COAST_CONTINENTAL), span2(erosion_span(0), erosion_span(1)), weird, if weird.max < 0 { "stony_shore" } else { "river" });
        b.surface(frozen(), full(), continental_span(NEAR_INLAND_CONTINENTAL), span2(erosion_span(0), erosion_span(1)), weird, "frozen_river");
        b.surface(unfrozen(), full(), continental_span(NEAR_INLAND_CONTINENTAL), span2(erosion_span(0), erosion_span(1)), weird, "river");
        b.surface(frozen(), full(), span2(continental_span(COAST_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), span2(erosion_span(2), erosion_span(5)), weird, "frozen_river");
        b.surface(unfrozen(), full(), span2(continental_span(COAST_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), span2(erosion_span(2), erosion_span(5)), weird, "river");
        b.surface(frozen(), full(), continental_span(COAST_CONTINENTAL), erosion_span(6), weird, "frozen_river");
        b.surface(unfrozen(), full(), continental_span(COAST_CONTINENTAL), erosion_span(6), weird, "river");
        b.surface(span2(temperature_span(1), temperature_span(2)), full(), span2(continental_span(INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(6), weird, "swamp");
        b.surface(span2(temperature_span(3), temperature_span(4)), full(), span2(continental_span(INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(6), weird, "mangrove_swamp");
        b.surface(frozen(), full(), span2(continental_span(INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), erosion_span(6), weird, "frozen_river");
        for ti in 0..5 {
            let temperature = temperature_span(ti);
            for hi in 0..5 {
                let humidity = humidity_span(hi);
                let middle_or_bad = Self::pick_middle_or_badlands_hot(ti, hi, weird);
                b.surface(temperature, humidity, span2(continental_span(MID_INLAND_CONTINENTAL), continental_span(FAR_INLAND_CONTINENTAL)), span2(erosion_span(0), erosion_span(1)), weird, middle_or_bad);
            }
        }
    }

    // ---- addUndergroundBiomes (L288-293) ------------------------------------
    fn add_underground(b: &mut Builder) {
        b.underground(full(), full(), continental_span((0.8, 1.0)), full(), full(), "dripstone_caves");
        b.underground(full(), continental_span((0.7, 1.0)), full(), full(), full(), "lush_caves");
        b.underground(full(), full(), span2(continental_span(COAST_CONTINENTAL), continental_span(INLAND_CONTINENTAL)), span2(erosion_span(5), erosion_span(6)), continental_span((-1.1, -0.85)), "sulfur_caves");
        b.bottom(full(), full(), full(), span2(erosion_span(0), erosion_span(1)), full(), "deep_dark");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pinned against `work/climate_reference.py` (independent Python mirror of
    /// the OverworldBiomeBuilder tree + Climate brute-force lookup). Each row
    /// is `(t, h, c, e, w, depth, expected biome)`.
    const REFERENCE: [(f32, f32, f32, f32, f32, f32, &str); 10] = [
        (-0.3, -0.5, -0.75, 0.0, 0.0, 0.0, "deep_cold_ocean"),
        (-0.3, -0.5, -0.3, 0.0, 0.0, 0.0, "cold_ocean"),
        (0.7, -0.5, 0.5, -0.5, 0.0, 0.0, "eroded_badlands"),
        (-0.6, 0.0, -0.3, 0.0, 0.0, 0.0, "frozen_ocean"),
        (-0.05, 0.1, 0.5, -0.5, 0.0, 0.0, "forest"),
        (-0.5, 0.0, 0.5, -0.5, -0.7, 0.0, "jagged_peaks"),
        (-0.5, 0.0, 0.5, -0.5, 0.65, 0.0, "frozen_peaks"),
        (0.4, 0.2, 0.5, -0.2, 0.0, 0.0, "river"),
        (0.1, -0.5, 0.5, -0.5, 0.0, 0.0, "sunflower_plains"),
        (-0.05, 0.1, 0.5, 0.3, 0.0, 0.0, "river"),
    ];

    #[test]
    fn matches_the_independent_python_reference() {
        let c = BiomeClimate::new();
        for (t, h, cc, e, w, d, want) in REFERENCE {
            assert_eq!(c.biome(t, h, cc, e, d, w), want,
                "climate ({t},{h},{cc},{e},{w},{d}) != {want}");
        }
    }

    #[test]
    fn quantize_matches_vanilla_float_multiply_and_truncate() {
        // Official Climate.quantizeCoord is fmul(10000.0f) then f2l.
        assert_eq!(quantize(-1.05_f32), -10500);
        assert_eq!(quantize(1.05_f32), 10500);
        assert_eq!(quantize(-0.78_f32), -7799);
        let c = BiomeClimate::new();
        assert_eq!(c.entries[0].0.continentalness.max, -10500);
        assert_eq!(c.entries[28].0.erosion.max, -7799);
    }

    #[test]
    fn entry_count_is_nonempty_and_deterministic() {
        let c = BiomeClimate::new();
        // 7594 (ParameterPoint, biome) pairs: 2 per addSurfaceBiome call.
        assert_eq!(c.entries.len(), 7594);
        // Brute-force nearest neighbour is a pure function of the inputs.
        let a = c.biome(0.1, -0.1, 0.5, -0.5, 0.0, 0.0);
        let b = c.biome(0.1, -0.1, 0.5, -0.5, 0.0, 0.0);
        assert_eq!(a, b);
    }
}
