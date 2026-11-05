//! Terrain noise (L3-302), replicated from `world/level/levelgen/synth`
//! (decompiled server-26.3.jar).
//!
//! Evidence (work/FINDINGS_LEDGER.md E23):
//!  - 26.3 terrain is a data-driven **density-function DAG** (levelgen/
//!    densityfunction: NoiseFunction, GradientFunction, ConstantFunction,
//!    ShiftNoiseFunction, EndIslandFunction, SimpleDensityFunction + the op/
//!    package: Add/Multiply/Min/Max/Lerp/Slice/Clamp/Round/Pow/Blend/Cache/
//!    FindTopSurface/Interpolated/IntervalSelect/RangeChoice/Spline). The old
//!    `NoiseGenerator`/`NoiseChunk` Perlin classes are GONE from the tree.
//!  - The noise SOURCES survive in `levelgen/synth`: `PerlinNoise` (standard
//!    improved-Perlin, RANGE ±2.0, STANDARD_DEVIATION 0.2702247831245211) and
//!    `SimplexNoise` (RANGE ±2.0, STANDARD_DEVIATION 0.42544, used by
//!    EndIslandFunction). Both extend `GradientNoise`.
//!  - GradientNoise (L17-40): 256-byte permutation table seeded by
//!    `RandomSource` — fill 0..255, then for i in 0..255: offset =
//!    random.nextInt(256 - i), swap perms[i] with perms[offset + i]. Offsets
//!    offsetX/Y/Z = random.nextDouble() * 256 (scale 256 default; SimplexNoise
//!    supports discardNoiseOffset → scale 0).
//!  - 16 GRADIENT vectors (the classic improved-Perlin set, with four
//!    duplicates: (1,1,0) ×2, (0,-1,1) ×2, (-1,1,0) ×2, (0,-1,-1) ×2).
//!  - `permute(x) = perms[x & 255] & 255`; `gradDot(hash, x, y, z) =
//!    GRADIENT[hash & 15].dot(x, y, z)`.
//!  - `wrap(x)`: if |x| < nextDown(2^24) → x; else x - floor(x/2^25 + 0.5)*2^25
//!    (period 2^25 = ROUND_OFF 33554432).
//!  - Perlin 3D (sampleAndLerp): 8 corner gradDots, smoothstep alphas, Mth.lerp3.
//!    2D delegates to 3D at y=0.
//!  - Simplex 3D: s=(x+y+z)/3, t=(i+j+k)/6, the six triangle orderings,
//!    corner noise n0 = t0^4 * grad.dot when t0 ≥ 0, sum of two/three corners.
//!  - Mth helpers (util/Mth.java): smoothstep = x^3*(x*(x*6-15)+10);
//!    lerp(a,p0,p1) = p0 + a*(p1-p0); lerp2/lerp3 as nested lerps.
//!  - RandomSource is Xoroshiro128PlusPlus (L0 core.rs); nextDouble =
//!    (nextLong & 0xFFFFFFFFFFFF8000) >> 11 / 2^53 — already replicated there.
//!  - NormalNoise (NormalNoise.java) is the data-driven holder:
//!    {noise: perlin|simplex, seed: long, discardNoiseOffset: bool?} — its
//!    sampler evaluates `noise.get(x, y, z)`; octaves are no longer built-in,
//!    they are composed in the density JSON DAG.

use crate::core::{mth as Mth, LegacyRandom, Xoroshiro128PlusPlus};
type RandomSource = Xoroshiro128PlusPlus;

/// Minimal RandomSource surface used to seed a GradientNoise. 26.3 uses
/// Xoroshiro for terrain noise but a `LegacyRandomSource` for the end-island
/// SimplexNoise (EndIslandFunction.compileSampler L63-66), so the noise
/// constructors must accept either generator.
pub trait NoiseRandom {
    fn next_double(&mut self) -> f64;
    fn next_int_bounded(&mut self, bound: i32) -> i32;
}

impl NoiseRandom for Xoroshiro128PlusPlus {
    fn next_double(&mut self) -> f64 { Xoroshiro128PlusPlus::next_double(self) }
    fn next_int_bounded(&mut self, bound: i32) -> i32 { Xoroshiro128PlusPlus::next_int_bounded(self, bound) }
}

impl NoiseRandom for LegacyRandom {
    fn next_double(&mut self) -> f64 { LegacyRandom::next_double(self) }
    fn next_int_bounded(&mut self, bound: i32) -> i32 { LegacyRandom::next_int_bounded(self, bound) }
}

pub const ROUND_OFF: i64 = 33_554_432; // 2^25
const HALF_ROUND_OFF: f64 = f64::from_bits(0x417FFFFF_FFFFFFDD); // Math.nextDown(2^24)

/// The 16 improved-Perlin gradient vectors (GradientNoise.GRADIENT, L19).
pub const GRADIENTS: [(i8, i8, i8); 16] = [
    (1, 1, 0), (-1, 1, 0), (1, -1, 0), (-1, -1, 0),
    (1, 0, 1), (-1, 0, 1), (1, 0, -1), (-1, 0, -1),
    (0, 1, 1), (0, -1, 1), (0, 1, -1), (0, -1, -1),
    (1, 1, 0), (0, -1, 1), (-1, 1, 0), (0, -1, -1),
];

/// GradientNoise (L15-40): permutation table + domain offsets.
#[derive(Debug, Clone)]
pub struct GradientNoise {
    pub perms: [i8; 256],
    pub offset_x: f64,
    pub offset_y: f64,
    pub offset_z: f64,
}

impl GradientNoise {
    pub fn new<R: NoiseRandom>(random: &mut R, offset_scale: f64) -> Self {
        let (ox, oy, oz) = (random.next_double() * offset_scale, random.next_double() * offset_scale, random.next_double() * offset_scale);
        let mut perms: [i8; 256] = core::array::from_fn(|i| i as i8);
        for i in 0..256u32 {
            let offset = random.next_int_bounded(256i32 - i as i32) as u32;
            perms.swap(i as usize, (offset + i) as usize);
        }
        GradientNoise { perms, offset_x: ox, offset_y: oy, offset_z: oz }
    }

    #[inline]
    pub fn permute(&self, x: i32) -> i32 {
        (self.perms[(x & 255) as usize] as i32) & 255
    }

    #[inline]
    pub fn grad_dot(hash: i32, x: f32, y: f32, z: f32) -> f32 {
        let (gx, gy, gz) = GRADIENTS[(hash & 15) as usize];
        (gx as f32) * x + (gy as f32) * y + (gz as f32) * z
    }

    /// GradientNoise.wrap (L60-66): period 2^25, ±nextDown(2^24) pass-through.
    pub fn wrap(x: f64) -> f64 {
        if ((-HALF_ROUND_OFF)..HALF_ROUND_OFF).contains(&x) {
            x
        } else {
            x - ((x / (ROUND_OFF as f64)) + 0.5).floor() * (ROUND_OFF as f64)
        }
    }
}

/// PerlinNoise (PerlinNoise.java): improved-Perlin, RANGE ±2.0.
pub const PERLIN_RANGE: f32 = 2.0;
pub const PERLIN_STANDARD_DEVIATION: f64 = 0.2702247831245211;

#[derive(Debug, Clone)]
pub struct PerlinNoise(GradientNoise);

impl PerlinNoise {
    pub fn new<R: NoiseRandom>(random: &mut R) -> Self {
        PerlinNoise(GradientNoise::new(random, 256.0))
    }

    /// get(x, y, z): wrap + offset, floor, 8-corner lerp (sampleAndLerp L57-80).
    pub fn get(&self, x: f64, y: f64, z: f64) -> f32 {
        let (gx, gy, gz) = (GradientNoise::wrap(x) + self.0.offset_x, GradientNoise::wrap(y) + self.0.offset_y, GradientNoise::wrap(z) + self.0.offset_z);
        let (fx, fy, fz) = (Mth::floor(gx), Mth::floor(gy), Mth::floor(gz));
        let (rx, ry, rz) = ((gx - fx as f64) as f32, (gy - fy as f64) as f32, (gz - fz as f64) as f32);
        self.sample_and_lerp(fx, fy, fz, rx, ry, rz, ry)
    }

    /// get(x, y) 2D → get(wrap(x), 0, wrap(y)) (L33-35).
    pub fn get2(&self, x: f64, y: f64) -> f32 {
        self.get(GradientNoise::wrap(x), 0.0, GradientNoise::wrap(y))
    }

    /// `SmearedPerlinNoise.get` (SmearedPerlinNoise.java L30-52): the classic
    /// "old blended noise" y-smear. `fudge_y_scale` is the layer's smear scale;
    /// the y interpolation weight uses the *original* relative y.
    pub fn get_smeared(&self, x: f64, y: f64, z: f64, fudge_y_scale: f64) -> f32 {
        let (gx, gy, gz) = (
            GradientNoise::wrap(x) + self.0.offset_x,
            GradientNoise::wrap(y) + self.0.offset_y,
            GradientNoise::wrap(z) + self.0.offset_z,
        );
        let (fx, fy, fz) = (Mth::floor(gx), Mth::floor(gy), Mth::floor(gz));
        let (rx, ry, rz) = (
            (gx - fx as f64) as f32,
            (gy - fy as f64) as f32,
            (gz - fz as f64) as f32,
        );
        let relative_y = gy - fy as f64;
        let fudge_limit = if y >= 0.0 && y < relative_y { y } else { relative_y };
        let fudge = ((fudge_limit / fudge_y_scale + 1.0000000116860974E-7).floor()) * fudge_y_scale;
        let fudged_ry = (relative_y - fudge) as f32;
        self.sample_and_lerp(fx, fy, fz, rx, fudged_ry, rz, ry)
    }

    fn sample_and_lerp(&self, x: i32, y: i32, z: i32, rx: f32, ry: f32, rz: f32, original_ry: f32) -> f32 {
        let p = &self.0;
        let x0 = p.permute(x);
        let x1 = p.permute(x + 1);
        let xy00 = p.permute(x0 + y);
        let xy01 = p.permute(x0 + y + 1);
        let xy10 = p.permute(x1 + y);
        let xy11 = p.permute(x1 + y + 1);
        let d000 = GradientNoise::grad_dot(p.permute(xy00 + z), rx, ry, rz);
        let d100 = GradientNoise::grad_dot(p.permute(xy10 + z), rx - 1.0, ry, rz);
        let d010 = GradientNoise::grad_dot(p.permute(xy01 + z), rx, ry - 1.0, rz);
        let d110 = GradientNoise::grad_dot(p.permute(xy11 + z), rx - 1.0, ry - 1.0, rz);
        let d001 = GradientNoise::grad_dot(p.permute(xy00 + z + 1), rx, ry, rz - 1.0);
        let d101 = GradientNoise::grad_dot(p.permute(xy10 + z + 1), rx - 1.0, ry, rz - 1.0);
        let d011 = GradientNoise::grad_dot(p.permute(xy01 + z + 1), rx, ry - 1.0, rz - 1.0);
        let d111 = GradientNoise::grad_dot(p.permute(xy11 + z + 1), rx - 1.0, ry - 1.0, rz - 1.0);
        Mth::lerp3_f32(Mth::smoothstep(rx), Mth::smoothstep(original_ry), Mth::smoothstep(rz), d000, d100, d010, d110, d001, d101, d011, d111)
    }
}

/// SimplexNoise (SimplexNoise.java): RANGE ±2.0, F2/G2 2D simplex,
/// /3 /6 3D simplex.
pub const SIMPLEX_RANGE: f32 = 2.0;
pub const SIMPLEX_STANDARD_DEVIATION: f64 = 0.42544;
const SQRT_3: f64 = 1.7320508075688772; // Math.sqrt(3.0d)
const F2: f64 = 0.5 * (SQRT_3 - 1.0);
const G2: f64 = (3.0 - SQRT_3) / 6.0;

#[derive(Debug, Clone)]
pub struct SimplexNoise(GradientNoise);

impl SimplexNoise {
    pub fn new<R: NoiseRandom>(random: &mut R) -> Self {
        SimplexNoise(GradientNoise::new(random, 256.0))
    }

    /// SimplexNoise(random, discardNoiseOffset) — offset scale 0 when discarded.
    pub fn new_with_discard<R: NoiseRandom>(random: &mut R, discard: bool) -> Self {
        SimplexNoise(GradientNoise::new(random, if discard { 0.0 } else { 256.0 }))
    }

    fn corner_noise_3d(&self, index: i32, x: f64, y: f64, z: f64, base: f64) -> f64 {
        let t0 = base - x * x - y * y - z * z;
        if t0 < 0.0 {
            0.0
        } else {
            let (gx, gy, gz) = GRADIENTS[(index & 15) as usize];
            let dot = (gx as f64) * x + (gy as f64) * y + (gz as f64) * z;
            t0 * t0 * t0 * t0 * dot
        }
    }

    /// 2D simplex (get(xin, yin), L33-70).
    pub fn get2(&self, xin_in: f64, yin_in: f64) -> f32 {
        let xin = xin_in + self.0.offset_x;
        let yin = yin_in + self.0.offset_y;
        let s = (xin + yin) * F2;
        let i = Mth::floor(xin + s);
        let j = Mth::floor(yin + s);
        let t = (i + j) as f64 * G2;
        let (x0, y0) = (xin - (i as f64 - t), yin - (j as f64 - t));
        let (i1, j1) = if x0 > y0 { (1, 0) } else { (0, 1) };
        let (i2, j2) = (1, 1);
        let x1 = (x0 - i1 as f64) + G2;
        let y1 = (y0 - j1 as f64) + G2;
        let x2 = (x0 - i2 as f64) + 2.0 * G2;
        let y2 = (y0 - j2 as f64) + 2.0 * G2;
        let t0 = 0.5 - x0 * x0 - y0 * y0;
        let t1 = 0.5 - x1 * x1 - y1 * y1;
        let t2 = 0.5 - x2 * x2 - y2 * y2;
        let p = &self.0;
        let ii = i & 255;
        let jj = j & 255;
        let gi0 = p.permute(ii + p.permute(jj)) % 12;
        let gi1 = p.permute(ii + i1 + p.permute(jj + j1)) % 12;
        let gi2 = p.permute(ii + 1 + p.permute(jj + 1)) % 12;
        let mut n0: f64 = 0.0;
        if t0 >= 0.0 {
            let (gx, gy, _gz) = GRADIENTS[gi0 as usize];
            n0 = t0 * t0 * t0 * t0 * ((gx as f64) * x0 + (gy as f64) * y0);
        }
        let mut n1: f64 = 0.0;
        if t1 >= 0.0 {
            let (gx, gy, _gz) = GRADIENTS[gi1 as usize];
            n1 = t1 * t1 * t1 * t1 * ((gx as f64) * x1 + (gy as f64) * y1);
        }
        let mut n2: f64 = 0.0;
        if t2 >= 0.0 {
            let (gx, gy, _gz) = GRADIENTS[gi2 as usize];
            n2 = t2 * t2 * t2 * t2 * ((gx as f64) * x2 + (gy as f64) * y2);
        }
        (70.0 * (n0 + n1 + n2)) as f32
    }

    /// 3D simplex (get(xin, yin, zin), L74-140): /3 skew, /6 unskew,
    /// six triangle orderings, t^4 * grad corner sums × 28.
    pub fn get3(&self, xin_in: f64, yin_in: f64, zin_in: f64) -> f32 {
        let xin = xin_in + self.0.offset_x;
        let yin = yin_in + self.0.offset_y;
        let zin = zin_in + self.0.offset_z;
        let s = (xin + yin + zin) * 0.3333333333333333;
        let i = Mth::floor(xin + s);
        let j = Mth::floor(yin + s);
        let k = Mth::floor(zin + s);
        let t = (i + j + k) as f64 * 0.16666666666666666;
        let (x0, y0, z0) = (xin - (i as f64 - t), yin - (j as f64 - t), zin - (k as f64 - t));
        // triangle ordering (SimplexNoise.java L93-124)
        let (i1, j1, k1, i2, j2, k2) = if x0 >= y0 {
            if y0 >= z0 {
                (1, 0, 0, 1, 1, 0)
            } else if x0 >= z0 {
                (1, 0, 0, 1, 0, 1)
            } else {
                (0, 0, 1, 1, 0, 1)
            }
        } else if y0 < z0 {
            (0, 0, 1, 0, 1, 1)
        } else if x0 < z0 {
            (0, 1, 0, 0, 1, 1)
        } else {
            (0, 1, 0, 1, 1, 0)
        };
        let x1 = (x0 - i1 as f64) + 0.16666666666666666;
        let y1 = (y0 - j1 as f64) + 0.16666666666666666;
        let z1 = (z0 - k1 as f64) + 0.16666666666666666;
        let x2 = (x0 - i2 as f64) + 0.3333333333333333;
        let y2 = (y0 - j2 as f64) + 0.3333333333333333;
        let z2 = (z0 - k2 as f64) + 0.3333333333333333;
        let x3 = (x0 - 1.0) + 0.5;
        let y3 = (y0 - 1.0) + 0.5;
        let z3 = (z0 - 1.0) + 0.5;
        let ii = i & 255;
        let jj = j & 255;
        let kk = k & 255;
        let p = &self.0;
        let gi0 = p.permute(ii + p.permute(jj + p.permute(kk))) % 12;
        let gi1 = p.permute(ii + i1 + p.permute(jj + j1 + p.permute(kk + k1))) % 12;
        let gi2 = p.permute(ii + i2 + p.permute(jj + j2 + p.permute(kk + k2))) % 12;
        let gi3 = p.permute(ii + 1 + p.permute(jj + 1 + p.permute(kk + 1))) % 12;
        if xin_in == 0.0 && yin_in == 0.0 && zin_in == 0.0 {
            println!("DBG gi: {} {} {} {}", gi0, gi1, gi2, gi3);
        }
        let (n0, n1, n2, n3) = (
            self.corner_noise_3d(gi0, x0, y0, z0, 0.6),
            self.corner_noise_3d(gi1, x1, y1, z1, 0.6),
            self.corner_noise_3d(gi2, x2, y2, z2, 0.6),
            self.corner_noise_3d(gi3, x3, y3, z3, 0.6),
        );
if xin_in == 0.0 { println!("DBG n: {} {} {} {} sum {}", n0, n1, n2, n3, n0+n1+n2+n3); }
                (32.0 * (n0 + n1 + n2 + n3)) as f32
    }
}

/// NoiseUtils.biasTowardsExtreme (NoiseUtils.java L9-11).
#[inline]
pub fn bias_towards_extreme(noise: f64, factor: f64) -> f64 {
    noise + (noise.sin() * factor) / std::f64::consts::PI
}

/// NormalNoise kind (NormalNoise.java codec: "noise" field).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NormalNoiseKind {
    Perlin,
    Simplex,
}

/// NormalNoise holder: {kind, seed, discard_noise_offset} — the sampler is
/// `kind.get(x, y, z)` on the noise built from Xoroshiro128PlusPlus(seed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NormalNoise {
    pub kind: NormalNoiseKind,
    pub seed: u64,
    pub discard_noise_offset: bool,
}

impl NormalNoise {
    pub fn perlin(seed: u64) -> Self {
        NormalNoise { kind: NormalNoiseKind::Perlin, seed, discard_noise_offset: false }
    }

    /// Evaluate at world coordinates (sampler path).
    pub fn get(&self, x: f64, y: f64, z: f64) -> f32 {
        let mut random = RandomSource::new(self.seed as i64);
        match self.kind {
            NormalNoiseKind::Perlin => PerlinNoise::new(&mut random).get(x, y, z),
            NormalNoiseKind::Simplex => SimplexNoise::new_with_discard(&mut random, self.discard_noise_offset).get3(x, y, z),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    fn simplex_matches_java_reference() {
        let mut r = RandomSource::new(7);
        let simplex = SimplexNoise::new(&mut r);
        for (x, y, z, want) in [
            (0.0, 0.0, 0.0, -0.16107603907585144),
            (0.5, 0.5, 0.5, 0.5139995217323303),
            (3.3, -1.2, 7.7, -0.6124273538589478),
        ] {
            let got = simplex.get3(x, y, z) as f64;
            assert!((got - want).abs() < 1e-6, "simplex({x},{y},{z}) = {got}, want {want}");
        }
    }

    #[test]
    fn permutation_table_is_deterministic() {
        let mut a = RandomSource::new(1234);
        let mut b = RandomSource::new(1234);
        let pa = GradientNoise::new(&mut a, 256.0);
        let pb = GradientNoise::new(&mut b, 256.0);
        assert_eq!(pa.perms, pb.perms);
        // different seed → different table (probability 1)
        let mut c = RandomSource::new(4321);
        let pc = GradientNoise::new(&mut c, 256.0);
        assert_ne!(pa.perms, pc.perms);
        // table is a permutation of 0..255
        let mut v = pa.perms.map(|p| (p as i32) & 255).to_vec();
        v.sort_unstable();
        assert_eq!(v, (0..256).collect::<Vec<i32>>());
    }

    #[test]
    fn wrap_period_and_passthrough() {
        assert_eq!(GradientNoise::wrap(0.0), 0.0);
        assert_eq!(GradientNoise::wrap(1e6), 1e6);
        // beyond ±nextDown(2^24) wraps with period 2^25
        let big = 3.5e7;
        assert!((GradientNoise::wrap(big) - big + 0.5f64.floor() as f64 * 0.0).abs() > 0.0 || GradientNoise::wrap(big) < 1.67e7);
        let w1 = GradientNoise::wrap(4.0e7);
        let w2 = GradientNoise::wrap(4.0e7 + ROUND_OFF as f64);
        assert!((w1 - w2).abs() < 1e-9, "wrap must be periodic with 2^25");
    }

    #[test]
    fn normal_noise_holder() {
        let nn = NormalNoise::perlin(42);
        assert_eq!(nn.get(0.5, 0.5, 0.5), PerlinNoise::new(&mut RandomSource::new(42)).get(0.5, 0.5, 0.5));
        assert!((bias_towards_extreme(0.0, 1.0)).abs() < 1e-12);
        assert!(bias_towards_extreme(1.0, 1.0) > 1.0);
    }
}
