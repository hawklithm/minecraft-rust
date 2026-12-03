"""Independent Python mirror of 26.3 WorldgenRandom decoration seeds.

Evidence: WorldgenRandom.java L50-64, XoroshiroRandomSource.setSeed L47-50
(upgradeSeedTo128bit), EnchantmentsByCostWithDifficulty.MAX_ALLOWED_VALUE_PART
= 10000. Uses the Xoroshiro implementation from noise_reference.py, which was
already cross-checked against the Rust `core.rs` port in E40.
"""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from noise_reference import Xoroshiro  # noqa: E402

M64 = (1 << 64) - 1


def i64(v):
    v &= M64
    return v - (1 << 64) if v >= (1 << 63) else v


def u64(v):
    return v & M64


def decoration_seed(seed, cx, cz):
    r = Xoroshiro(seed)
    x_scale = i64(u64(r.next_long()) | 1)
    z_scale = i64(u64(r.next_long()) | 1)
    mixed = u64(u64(cx * x_scale) + u64(cz * z_scale)) ^ u64(seed)
    return i64(mixed)


def feature_seed(decoration, index, step):
    return i64(u64(decoration) + index + 10000 * step)


if __name__ == "__main__":
    print("DECORATION SEEDS")
    for seed, cx, cz in [(42, 0, 0), (42, 1, 0), (42, -3, 7), (12345, 11, -5)]:
        d = decoration_seed(seed, cx, cz)
        print(f"  ({seed},{cx},{cz}) = {d}")
    print("FEATURE SEEDS")
    print(f"  feature_seed(1000,3,6) = {feature_seed(1000, 3, 6)}")
    print(f"  feature_seed(decoration_seed(42,1,0),7,9) = "
          f"{feature_seed(decoration_seed(42, 1, 0), 7, 9)}")
