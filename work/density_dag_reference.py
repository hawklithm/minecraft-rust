"""Independent Python mirror of the 26.3 NormalNoise / NoiseStack path.

Mirrors, line-for-line from the decompiled Java (no Rust code is read):
  RandomSupport.java        : seedFromHashOf = MD5(UTF-8), big-endian halves
  XoroshiroPositionalRandomFactory.java : fromHashOf XORs factory seeds,
                                          constructs an UNMIXED 128-bit state
  XoroshiroRandomSource.java: forkPositional consumes two longs
  NormalNoise.java          : buildOctaves / normalization / two Perlin layers
  NoiseStack.java           : value += amplitude * noise.get(x*freq, ...)
  GradientNoise.java / PerlinNoise.java : see noise_reference.py

Usage:  cd work && python density_dag_reference.py
Output values are pinned into rust_server/src/density_dag.rs unit tests.
"""
import hashlib
import json
import pathlib
import zipfile

from noise_reference import Perlin, i64, ulongs, U64, M64

ROOT = pathlib.Path(__file__).resolve().parent
JAR = ROOT / "server-26.3.jar"

INPUT_FACTOR = 1.0181268882175227
PERLIN_STDDEV = 0.2702247831245211
TARGET_DEVIATION = 0.3333333333333333
GOLDEN = -7046029254386353131
SILVER = 7640891576956012809


class Xoroshiro:
    """Xoroshiro128PlusPlus seeded directly with a 128-bit pair (no mixing)."""

    def __init__(self, lo, hi):
        lo, hi = i64(lo), i64(hi)
        if (ulongs(lo) | ulongs(hi)) == 0:
            lo, hi = GOLDEN, SILVER
        self.lo, self.hi = ulongs(lo), ulongs(hi)

    @classmethod
    def from_hash_of(cls, name, seed_lo, seed_hi):
        digest = hashlib.md5(name.encode("utf-8")).digest()
        lo = int.from_bytes(digest[:8], "big", signed=True)
        hi = int.from_bytes(digest[8:], "big", signed=True)
        return cls(lo ^ seed_lo, hi ^ seed_hi)

    def next_long(self):
        s0, s1 = self.lo, self.hi
        sa = ulongs(s0 + s1)
        result = ulongs(ulongs(((sa << 17) | (sa >> 47)) & M64) + s0)
        s2 = ulongs(s1 ^ s0)
        s0_rot49 = ulongs((s0 << 49) | (s0 >> 15))
        self.lo = ulongs(s0_rot49 ^ s2 ^ ((s2 << 21) & M64))
        self.hi = ulongs((s2 << 28) | (s2 >> 36))
        return i64(result)

    def fork_positional(self):
        return self.next_long(), self.next_long()

    def next_double(self):
        return ((self.next_long() & 0xFFFFFFFFFFFF8000) >> 11) / 9007199254740992.0

    def next_int(self, bound):
        start = (2 ** 32) % bound
        product = (self.next_long() & 0xFFFFFFFF) * bound
        while (product & 0xFFFFFFFF) < start:
            product = (self.next_long() & 0xFFFFFFFF) * bound
        return product >> 32


def positional_factory(seed):
    """`upgradeSeedTo128bit(seed)` then forkPositional: two nextLong calls."""
    from noise_reference import Xoroshiro as Seeded
    r = Seeded(seed)
    # XoroshiroRandomSource.forkPositional() consumes exactly two longs.
    return r.next_long(), r.next_long()


def noise_params(name, z):
    raw = z.read(f"data/minecraft/worldgen/noise/{name}.json")
    d = json.loads(raw)
    n = d.get("octave_count", 1)
    normalize = d.get("normalize", True)  # Parameters.CODEC default ENABLED
    return {
        "base_amplitude": d.get("base_amplitude", 1.0),
        "base_octave": d["base_octave"],
        "octave_count": n,
        "normalize": normalize,
        "amplitude_modifiers": d.get("amplitude_modifiers", []),
    }


def build_stack(name, params, factory):
    random = Xoroshiro.from_hash_of(f"minecraft:{name}", factory[0], factory[1])
    first = random.fork_positional()
    second = random.fork_positional()

    n = params["octave_count"]
    freq = 2.0 ** params["base_octave"]
    amp = params["base_amplitude"]
    if params["normalize"]:
        amp *= (0.5 ** (-(n - 1))) / ((0.5 ** (-n)) - 1.0)
    mods = params["amplitude_modifiers"]
    octaves = []
    for i in range(n):
        mod = mods[i] if mods else 1.0
        if mod != 0.0:
            octaves.append((params["base_octave"] + i, freq, amp * mod))
        freq *= 2.0
        amp *= 0.5

    target = sum(abs(a) for _, _, a in octaves)
    variance = sum((PERLIN_STDDEV * abs(a)) ** 2 for _, _, a in octaves)
    deviation = variance ** 0.5
    norm = 0.0 if deviation == 0 else (target * TARGET_DEVIATION) / (deviation * (2.0 ** 0.5))

    layers = []
    for index, f, a in octaves:
        seed = f"octave_{index}"
        r1 = Xoroshiro.from_hash_of(seed, first[0], first[1])
        r2 = Xoroshiro.from_hash_of(seed, second[0], second[1])
        vf = norm * a
        layers.append((Perlin(r1), f, vf))
        layers.append((Perlin(r2), f * INPUT_FACTOR, vf))
    return layers


def stack_get(layers, x, y, z):
    import struct
    def f32(v):
        return struct.unpack("f", struct.pack("f", v))[0]
    total = f32(0.0)
    for noise, freq, amp in layers:
        total = f32(total + f32(f32(amp) * noise.get(x * freq, y * freq, z * freq)))
    return total


def main():
    seed = 42
    factory = positional_factory(seed)
    print(f"POSITIONAL FACTORY seed {seed}: {factory}")
    with zipfile.ZipFile(JAR) as z:
        names = ["continentalness", "erosion", "offset", "ridge", "temperature",
                 "cave_cheese", "jagged", "spaghetti_2d", "cave_layer"]
        print("NOISE STACK (seed 42), unscaled coordinates:")
        for name in names:
            p = noise_params(name, z)
            layers = build_stack(name, p, factory)
            print(f"  --- {name}: octaves={len(layers) // 2}, base_octave={p['base_octave']}, "
                  f"base_amp={p['base_amplitude']!r}")
            for (x, y, zz) in [(0.0, 0.0, 0.0), (0.25, 0.0, 0.25), (8.0, 64.0, -3.0)]:
                print(f"    ({x},{y},{zz}) = {stack_get(layers, x, y, zz)!r}")

        print("SHIFT NODES (cache(shift_a/b(minecraft:offset))), seed 42:")
        p = noise_params("offset", z)
        layers = build_stack("offset", p, factory)
        for (x, zz) in [(0, 0), (8, -3), (-16, 32)]:
            a = stack_get(layers, x * 0.25, 0.0, zz * 0.25) * 4.0
            b = stack_get(layers, zz * 0.25, x * 0.25, 0.0) * 4.0
            print(f"    (x={x},z={zz}): shift_a={a!r} shift_b={b!r}")

        print("MD5 SEED VECTORS:")
        for name in ["minecraft:continentalness", "minecraft:offset", "octave_-9", "minecraft:terrain"]:
            d = hashlib.md5(name.encode()).digest()
            print(f"    {name}: lo={int.from_bytes(d[:8], 'big', signed=True)} "
                  f"hi={int.from_bytes(d[8:], 'big', signed=True)}")

        print("NORMALIZATION FACTORS (seed-independent, Java double math):")
        for name in names[:5]:
            p = noise_params(name, z)
            n = p["octave_count"]
            freq = 2.0 ** p["base_octave"]
            amp = p["base_amplitude"]
            if p["normalize"]:
                amp *= (0.5 ** (-(n - 1))) / ((0.5 ** (-n)) - 1.0)
            mods = p["amplitude_modifiers"]
            octs = []
            for i in range(n):
                mod = mods[i] if mods else 1.0
                if mod != 0.0:
                    octs.append(amp * mod)
                freq *= 2.0
                amp *= 0.5
            target = sum(abs(a) for a in octs)
            dev = sum((PERLIN_STDDEV * abs(a)) ** 2 for a in octs) ** 0.5
            print(f"    {name}: target={target!r} dev={dev!r} factor="
                  f"{(target * TARGET_DEVIATION) / (dev * (2.0 ** 0.5))!r}")


if __name__ == "__main__":
    main()
