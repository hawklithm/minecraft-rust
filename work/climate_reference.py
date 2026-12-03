#!/usr/bin/env python3
"""Independent Python mirror of the vanilla biome climate lookup (E46).

Replicates OverworldBiomeBuilder's hard-coded decision tree plus
Climate.ParameterList's brute-force nearest-neighbour lookup, then prints
reference biome names for a grid of climate inputs so the Rust tests can be
pinned to an independent result.

The decision tree is transcribed straight from
work/jadx-out/sources/net/minecraft/world/level/biome/OverworldBiomeBuilder.java;
the fitness/distance math from Climate.java. Biome registry wire IDs are
assigned by the captured official 26.3 synchronization order in
work/alignment/evidence/A03/biome_registry_wire_26_3.json; source bootstrap
registration order is not the wire order.
"""
from dataclasses import dataclass

QUANT = 10000.0


def q(v: float) -> int:
    return int(v * QUANT)


@dataclass
class Parameter:
    min: int
    max: int

    @staticmethod
    def span(a: float, b: float) -> "Parameter":
        return Parameter(q(a), q(b))

    @staticmethod
    def point(v: float) -> "Parameter":
        return Parameter(q(v), q(v))

    @staticmethod
    def join(a: "Parameter", b: "Parameter") -> "Parameter":
        return Parameter(min(a.min, b.min), max(a.max, b.max))

    def distance(self, target: int) -> int:
        above = target - self.max
        below = self.min - target
        return above if above > 0 else max(below, 0)


@dataclass
class ParameterPoint:
    temperature: Parameter
    humidity: Parameter
    continentalness: Parameter
    erosion: Parameter
    depth: Parameter
    weirdness: Parameter
    offset: int

    def fitness(self, t: "Target") -> int:
        d = self.offset * self.offset
        for p, v in (
            (self.temperature, t.temperature),
            (self.humidity, t.humidity),
            (self.continentalness, t.continentalness),
            (self.erosion, t.erosion),
            (self.depth, t.depth),
            (self.weirdness, t.weirdness),
        ):
            d += p.distance(v) * p.distance(v)
        return d


@dataclass
class Target:
    temperature: int
    humidity: int
    continentalness: int
    erosion: int
    depth: int
    weirdness: int


def target(t, h, c, e, d, w) -> Target:
    return Target(q(t), q(h), q(c), q(e), q(d), q(w))


# ---- matrices (OverworldBiomeBuilder L58-63) -------------------------------
OCEANS = [
    ["deep_frozen_ocean", "deep_cold_ocean", "deep_ocean", "deep_lukewarm_ocean", "warm_ocean"],
    ["frozen_ocean", "cold_ocean", "ocean", "lukewarm_ocean", "warm_ocean"],
]
MIDDLE_BIOMES = [
    ["snowy_plains", "snowy_plains", "snowy_plains", "snowy_taiga", "taiga"],
    ["plains", "plains", "forest", "taiga", "old_growth_spruce_taiga"],
    ["flower_forest", "plains", "forest", "birch_forest", "dark_forest"],
    ["savanna", "savanna", "forest", "jungle", "jungle"],
    ["desert", "desert", "desert", "desert", "desert"],
]
MIDDLE_BIOMES_VARIANT = [
    ["ice_spikes", None, "snowy_taiga", None, None],
    ["dappled_forest", None, None, None, "old_growth_pine_taiga"],
    ["sunflower_plains", None, None, "old_growth_birch_forest", None],
    [None, None, "plains", "sparse_jungle", "bamboo_jungle"],
    [None, None, None, None, None],
]
PLATEAU_BIOMES = [
    ["snowy_plains", "snowy_plains", "snowy_plains", "snowy_taiga", "snowy_taiga"],
    ["meadow", "meadow", "forest", "taiga", "old_growth_spruce_taiga"],
    ["meadow", "meadow", "meadow", "meadow", "pale_garden"],
    ["savanna_plateau", "savanna_plateau", "forest", "forest", "jungle"],
    ["badlands", "badlands", "badlands", "wooded_badlands", "wooded_badlands"],
]
PLATEAU_BIOMES_VARIANT = [
    ["ice_spikes", None, None, None, None],
    ["cherry_grove", None, "meadow", "meadow", "old_growth_pine_taiga"],
    ["cherry_grove", "cherry_grove", "forest", "birch_forest", None],
    [None, None, None, None, None],
    ["eroded_badlands", "eroded_badlands", None, None, None],
]
SHATTERED_BIOMES = [
    ["windswept_gravelly_hills", "windswept_gravelly_hills", "windswept_hills", "windswept_forest", "windswept_forest"],
    ["windswept_gravelly_hills", "windswept_gravelly_hills", "windswept_hills", "windswept_forest", "windswept_forest"],
    ["windswept_hills", "windswept_hills", "windswept_hills", "windswept_forest", "windswept_forest"],
    [None, None, None, None, None],
    [None, None, None, None, None],
]

T = [Parameter.span(-1.0, -0.45), Parameter.span(-0.45, -0.15), Parameter.span(-0.15, 0.2),
     Parameter.span(0.2, 0.55), Parameter.span(0.55, 1.0)]
H = [Parameter.span(-1.0, -0.35), Parameter.span(-0.35, -0.1), Parameter.span(-0.1, 0.1),
     Parameter.span(0.1, 0.3), Parameter.span(0.3, 1.0)]
E = [Parameter.span(-1.0, -0.78), Parameter.span(-0.78, -0.375), Parameter.span(-0.375, -0.2225),
     Parameter.span(-0.2225, 0.05), Parameter.span(0.05, 0.45), Parameter.span(0.45, 0.55),
     Parameter.span(0.55, 1.0)]
MUSH = Parameter.span(-1.2, -1.05)
DEEP_OCEAN = Parameter.span(-1.05, -0.455)
OCEAN = Parameter.span(-0.455, -0.19)
COAST = Parameter.span(-0.19, -0.11)
INLAND = Parameter.span(-0.11, 0.55)
NEAR = Parameter.span(-0.11, 0.03)
MID = Parameter.span(0.03, 0.3)
FAR = Parameter.span(0.3, 1.0)
FULL = Parameter.span(-1.0, 1.0)
FROZEN = T[0]
UNFROZEN = Parameter.join(T[1], T[4])
LOW_START, HIGH_END, PEAK_START, PEAK_END = 0.26666668, 0.93333334, 0.56666666, 0.7666667


def point(v):
    return Parameter.point(v)


def pick_middle(ti, hi, weird):
    if weird.max < 0:
        return MIDDLE_BIOMES[ti][hi]
    return MIDDLE_BIOMES_VARIANT[ti][hi] or MIDDLE_BIOMES[ti][hi]


def pick_middle_bad_hot(ti, hi, weird):
    return pick_badlands(hi, weird) if ti == 4 else pick_middle(ti, hi, weird)


def pick_middle_bad_hot_slope_cold(ti, hi, weird):
    return pick_slope(ti, hi, weird) if ti == 0 else pick_middle_bad_hot(ti, hi, weird)


def maybe_ws(ti, hi, weird, base):
    return "windswept_savanna" if (ti > 1 and hi < 4 and weird.max >= 0) else base


def pick_shattered_coast(ti, hi, weird):
    base = pick_middle(ti, hi, weird) if weird.max >= 0 else pick_beach(ti, hi)
    return maybe_ws(ti, hi, weird, base)


def pick_beach(ti, hi):
    return "snowy_beach" if ti == 0 else ("desert" if ti == 4 else "beach")


def pick_badlands(hi, weird):
    if hi < 2:
        return "badlands" if weird.max < 0 else "eroded_badlands"
    return "badlands" if hi < 3 else "wooded_badlands"


def pick_plateau(ti, hi, weird):
    if weird.max >= 0 and PLATEAU_BIOMES_VARIANT[ti][hi]:
        return PLATEAU_BIOMES_VARIANT[ti][hi]
    return PLATEAU_BIOMES[ti][hi]


def pick_peak(ti, hi, weird):
    if ti <= 2:
        return "jagged_peaks" if weird.max < 0 else "frozen_peaks"
    if ti == 3:
        return "stony_peaks"
    return pick_badlands(hi, weird)


def pick_slope(ti, hi, weird):
    if ti >= 3:
        return pick_plateau(ti, hi, weird)
    return "snowy_slopes" if hi <= 1 else "grove"


def pick_shattered(ti, hi, weird):
    return SHATTERED_BIOMES[ti][hi] or pick_middle(ti, hi, weird)


ENTRIES = []


def surface(t, h, c, e, w, biome):
    ENTRIES.append((ParameterPoint(t, h, c, e, point(0.0), w, 0), biome))
    ENTRIES.append((ParameterPoint(t, h, c, e, point(1.0), w, 0), biome))


def underground(t, h, c, e, w, biome):
    ENTRIES.append((ParameterPoint(t, h, c, e, Parameter.span(0.2, 0.9), w, 0), biome))


def bottom(t, h, c, e, w, biome):
    ENTRIES.append((ParameterPoint(t, h, c, e, point(1.1), w, 0), biome))


def add_off_coast():
    surface(FULL, FULL, MUSH, FULL, FULL, "mushroom_fields")
    for ti in range(5):
        surface(T[ti], FULL, DEEP_OCEAN, FULL, FULL, OCEANS[0][ti])
        surface(T[ti], FULL, OCEAN, FULL, FULL, OCEANS[1][ti])


def add_mid_slice(weird):
    surface(FULL, FULL, COAST, Parameter.join(E[0], E[2]), weird, "stony_shore")
    surface(Parameter.join(T[1], T[2]), FULL, Parameter.join(NEAR, FAR), E[6], weird, "swamp")
    surface(Parameter.join(T[3], T[4]), FULL, Parameter.join(NEAR, FAR), E[6], weird, "mangrove_swamp")
    for ti in range(5):
        for hi in range(5):
            t, h = T[ti], H[hi]
            mid = pick_middle(ti, hi, weird)
            mbh = pick_middle_bad_hot(ti, hi, weird)
            mbhs = pick_middle_bad_hot_slope_cold(ti, hi, weird)
            sh = pick_shattered(ti, hi, weird)
            pl = pick_plateau(ti, hi, weird)
            beach = pick_beach(ti, hi)
            mw = maybe_ws(ti, hi, weird, mid)
            sc = pick_shattered_coast(ti, hi, weird)
            sl = pick_slope(ti, hi, weird)
            surface(t, h, Parameter.join(NEAR, FAR), E[0], weird, sl)
            surface(t, h, Parameter.join(NEAR, MID), E[1], weird, mbhs)
            surface(t, h, FAR, E[1], weird, sl if ti == 0 else pl)
            surface(t, h, NEAR, E[2], weird, mid)
            surface(t, h, MID, E[2], weird, mbh)
            surface(t, h, FAR, E[2], weird, pl)
            surface(t, h, Parameter.join(COAST, NEAR), E[3], weird, mid)
            surface(t, h, Parameter.join(MID, FAR), E[3], weird, mbh)
            if weird.max < 0:
                surface(t, h, COAST, E[4], weird, beach)
                surface(t, h, Parameter.join(NEAR, FAR), E[4], weird, mid)
            else:
                surface(t, h, Parameter.join(COAST, FAR), E[4], weird, mid)
            surface(t, h, COAST, E[5], weird, sc)
            surface(t, h, NEAR, E[5], weird, mw)
            surface(t, h, Parameter.join(MID, FAR), E[5], weird, sh)
            if weird.max < 0:
                surface(t, h, COAST, E[6], weird, beach)
            else:
                surface(t, h, COAST, E[6], weird, mid)
            if ti == 0:
                surface(t, h, Parameter.join(NEAR, FAR), E[6], weird, mid)


def add_high_slice(weird):
    for ti in range(5):
        for hi in range(5):
            t, h = T[ti], H[hi]
            mid = pick_middle(ti, hi, weird)
            mbh = pick_middle_bad_hot(ti, hi, weird)
            mbhs = pick_middle_bad_hot_slope_cold(ti, hi, weird)
            pl = pick_plateau(ti, hi, weird)
            sh = pick_shattered(ti, hi, weird)
            mw = maybe_ws(ti, hi, weird, mid)
            sl = pick_slope(ti, hi, weird)
            pk = pick_peak(ti, hi, weird)
            surface(t, h, COAST, Parameter.join(E[0], E[1]), weird, mid)
            surface(t, h, NEAR, E[0], weird, sl)
            surface(t, h, Parameter.join(MID, FAR), E[0], weird, pk)
            surface(t, h, NEAR, E[1], weird, mbhs)
            surface(t, h, Parameter.join(MID, FAR), E[1], weird, sl)
            surface(t, h, Parameter.join(COAST, NEAR), Parameter.join(E[2], E[3]), weird, mid)
            surface(t, h, Parameter.join(MID, FAR), E[2], weird, pl)
            surface(t, h, MID, E[3], weird, mbh)
            surface(t, h, FAR, E[3], weird, pl)
            surface(t, h, Parameter.join(COAST, FAR), E[4], weird, mid)
            surface(t, h, Parameter.join(COAST, NEAR), E[5], weird, mw)
            surface(t, h, Parameter.join(MID, FAR), E[5], weird, sh)
            surface(t, h, Parameter.join(COAST, FAR), E[6], weird, mid)


def add_peaks(weird):
    for ti in range(5):
        for hi in range(5):
            t, h = T[ti], H[hi]
            mid = pick_middle(ti, hi, weird)
            mbh = pick_middle_bad_hot(ti, hi, weird)
            mbhs = pick_middle_bad_hot_slope_cold(ti, hi, weird)
            pl = pick_plateau(ti, hi, weird)
            sh = pick_shattered(ti, hi, weird)
            sws = maybe_ws(ti, hi, weird, sh)
            pk = pick_peak(ti, hi, weird)
            surface(t, h, Parameter.join(COAST, FAR), E[0], weird, pk)
            surface(t, h, Parameter.join(COAST, NEAR), E[1], weird, mbhs)
            surface(t, h, Parameter.join(MID, FAR), E[1], weird, pk)
            surface(t, h, Parameter.join(COAST, NEAR), Parameter.join(E[2], E[3]), weird, mid)
            surface(t, h, Parameter.join(MID, FAR), E[2], weird, pl)
            surface(t, h, MID, E[3], weird, mbh)
            surface(t, h, FAR, E[3], weird, pl)
            surface(t, h, Parameter.join(COAST, FAR), E[4], weird, mid)
            surface(t, h, Parameter.join(COAST, NEAR), E[5], weird, sws)
            surface(t, h, Parameter.join(MID, FAR), E[5], weird, sh)
            surface(t, h, Parameter.join(COAST, FAR), E[6], weird, mid)


def add_low_slice(weird):
    surface(FULL, FULL, COAST, Parameter.join(E[0], E[2]), weird, "stony_shore")
    surface(Parameter.join(T[1], T[2]), FULL, Parameter.join(NEAR, FAR), E[6], weird, "swamp")
    surface(Parameter.join(T[3], T[4]), FULL, Parameter.join(NEAR, FAR), E[6], weird, "mangrove_swamp")
    for ti in range(5):
        for hi in range(5):
            t, h = T[ti], H[hi]
            mid = pick_middle(ti, hi, weird)
            mbh = pick_middle_bad_hot(ti, hi, weird)
            mbhs = pick_middle_bad_hot_slope_cold(ti, hi, weird)
            beach = pick_beach(ti, hi)
            mw = maybe_ws(ti, hi, weird, mid)
            sc = pick_shattered_coast(ti, hi, weird)
            surface(t, h, NEAR, Parameter.join(E[0], E[1]), weird, mbh)
            surface(t, h, Parameter.join(MID, FAR), Parameter.join(E[0], E[1]), weird, mbhs)
            surface(t, h, NEAR, Parameter.join(E[2], E[3]), weird, mid)
            surface(t, h, Parameter.join(MID, FAR), Parameter.join(E[2], E[3]), weird, mbh)
            surface(t, h, COAST, Parameter.join(E[3], E[4]), weird, beach)
            surface(t, h, Parameter.join(NEAR, FAR), E[4], weird, mid)
            surface(t, h, COAST, E[5], weird, sc)
            surface(t, h, NEAR, E[5], weird, mw)
            surface(t, h, Parameter.join(MID, FAR), E[5], weird, mid)
            surface(t, h, COAST, E[6], weird, beach)
            if ti == 0:
                surface(t, h, Parameter.join(NEAR, FAR), E[6], weird, mid)


def add_valleys(weird):
    surface(FROZEN, FULL, COAST, Parameter.join(E[0], E[1]), weird, "stony_shore" if weird.max < 0 else "frozen_river")
    surface(UNFROZEN, FULL, COAST, Parameter.join(E[0], E[1]), weird, "stony_shore" if weird.max < 0 else "river")
    surface(FROZEN, FULL, NEAR, Parameter.join(E[0], E[1]), weird, "frozen_river")
    surface(UNFROZEN, FULL, NEAR, Parameter.join(E[0], E[1]), weird, "river")
    surface(FROZEN, FULL, Parameter.join(COAST, FAR), Parameter.join(E[2], E[5]), weird, "frozen_river")
    surface(UNFROZEN, FULL, Parameter.join(COAST, FAR), Parameter.join(E[2], E[5]), weird, "river")
    surface(FROZEN, FULL, COAST, E[6], weird, "frozen_river")
    surface(UNFROZEN, FULL, COAST, E[6], weird, "river")
    surface(Parameter.join(T[1], T[2]), FULL, Parameter.join(INLAND, FAR), E[6], weird, "swamp")
    surface(Parameter.join(T[3], T[4]), FULL, Parameter.join(INLAND, FAR), E[6], weird, "mangrove_swamp")
    surface(FROZEN, FULL, Parameter.join(INLAND, FAR), E[6], weird, "frozen_river")
    for ti in range(5):
        for hi in range(5):
            t, h = T[ti], H[hi]
            mbh = pick_middle_bad_hot(ti, hi, weird)
            surface(t, h, Parameter.join(MID, FAR), Parameter.join(E[0], E[1]), weird, mbh)


def add_inland():
    add_mid_slice(Parameter.span(-1.0, -0.93333334))
    add_high_slice(Parameter.span(-0.93333334, -0.7666667))
    add_peaks(Parameter.span(-0.7666667, -0.56666666))
    add_high_slice(Parameter.span(-0.56666666, -0.4))
    add_mid_slice(Parameter.span(-0.4, -0.26666668))
    add_low_slice(Parameter.span(-0.26666668, -0.05))
    add_valleys(Parameter.span(-0.05, 0.05))
    add_low_slice(Parameter.span(0.05, LOW_START))
    add_mid_slice(Parameter.span(LOW_START, 0.4))
    add_high_slice(Parameter.span(0.4, PEAK_START))
    add_peaks(Parameter.span(PEAK_START, PEAK_END))
    add_high_slice(Parameter.span(PEAK_END, HIGH_END))
    add_mid_slice(Parameter.span(HIGH_END, 1.0))


def add_underground():
    underground(FULL, FULL, Parameter.span(0.8, 1.0), FULL, FULL, "dripstone_caves")
    underground(FULL, Parameter.span(0.7, 1.0), FULL, FULL, FULL, "lush_caves")
    underground(FULL, FULL, Parameter.join(COAST, INLAND), Parameter.join(E[5], E[6]), Parameter.span(-1.1, -0.85), "sulfur_caves")
    bottom(FULL, FULL, FULL, Parameter.join(E[0], E[1]), FULL, "deep_dark")


def build():
    add_off_coast()
    add_inland()
    add_underground()


def biome(t, h, c, e, d, w) -> str:
    target_ = target(t, h, c, e, d, w)
    best, name = None, "the_void"
    for pp, b in ENTRIES:
        f = pp.fitness(target_)
        if best is None or f < best:
            best, name = f, b
    return name


if __name__ == "__main__":
    build()
    print(f"entries: {len(ENTRIES)}")
    # Reference grid for the Rust tests (depth kept at 0.0 = surface).
    for t, h, c, e, w, label in [
        (-0.3, -0.5, -0.75, 0.0, 0.0, "deep_cold_ocean probe"),
        (-0.3, -0.5, -0.3, 0.0, 0.0, "cold_ocean probe"),
        (0.7, -0.5, 0.5, -0.5, 0.0, "desert probe"),
        (-0.6, 0.0, -0.3, 0.0, 0.0, "frozen_ocean probe"),
        (-0.05, 0.1, 0.5, -0.5, 0.0, "plains/forest probe"),
        (-0.5, 0.0, 0.5, -0.5, -0.7, "jagged_peaks probe"),
        (-0.5, 0.0, 0.5, -0.5, 0.65, "frozen_peaks probe"),
        (0.4, 0.2, 0.5, -0.2, 0.0, "warm inland probe"),
        (0.1, -0.5, 0.5, -0.5, 0.0, "dry inland probe"),
        (-0.05, 0.1, 0.5, 0.3, 0.0, "high slice inland probe"),
    ]:
        print(f"  ({t},{h},{c},{e},{w}) = {biome(t,h,c,e,0.0,w)}   [{label}]")
