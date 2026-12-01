//! Core math + positional types + RNGs, replicated from decompiled 26.3 source
//! (see work/FINDINGS_LEDGER.md E18).
//!
//!  - `BlockPos.asLong`: 26-bit X @ offset 38, 12-bit Y @ 0, 26-bit Z @ 12
//!    (BlockPos L56-L121; MAX_LEVEL_SIZE=30_000_000 -> horizontal length 26).
//!  - `SectionPos.asLong`: 18-bit X @ 42, 12-bit Y @ 0, 18-bit Z @ 20 (SectionPos L221-224).
//!  - `ChunkPos.asLong`: `((x as i64) << 32) | (z as i64 & 0xFFFFFFFF)`.
//!  - `Xoroshiro128PlusPlus` (default RNG, L32-41) + `RandomSupport` constants
//!    (GOLDEN_RATIO_64=-7046029254386353131, SILVER_RATIO_64=7640891576956012809,
//!    mixStafford13, upgradeSeedTo128bit).
//!  - `LegacyRandomSource` LCG (48-bit, multiplier 25214903917, increment 11,
//!    `next(bits)=(newSeed >> (48-bits)) as i32`; `nextLong=next(32)<<32 + next(32)`).

pub const GOLDEN_RATIO_64: i64 = -7_046_029_254_386_353_131;
pub const SILVER_RATIO_64: i64 = 7_640_891_576_956_012_809;

// ---------------------------------------------------------------------------
// BlockPos
// ---------------------------------------------------------------------------

const H_BITS: i32 = 26;
const Y_BITS: i32 = 12;
const X_OFFSET: i32 = 38;
const Z_OFFSET: i32 = 12;
const X_MASK: i64 = (1 << H_BITS) - 1;
const Y_MASK: i64 = (1 << Y_BITS) - 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockPos {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl BlockPos {
    pub fn new(x: i32, y: i32, z: i32) -> Self {
        BlockPos { x, y, z }
    }
    pub const ZERO: BlockPos = BlockPos { x: 0, y: 0, z: 0 };

    /// `BlockPos.asLong(x,y,z)` (L119-121).
    pub fn as_long(x: i32, y: i32, z: i32) -> i64 {
        let n = ((x as i64) & X_MASK) << X_OFFSET;
        n | (((y as i64) & Y_MASK) << 0) | (((z as i64) & X_MASK) << Z_OFFSET)
    }
    pub fn to_long(&self) -> i64 {
        BlockPos::as_long(self.x, self.y, self.z)
    }
    pub fn from_long(n: i64) -> BlockPos {
        // Vanilla unpack (BlockPos L84-L94): arithmetic right shift for sign extension.
        let x = ((n << (64 - X_OFFSET - H_BITS)) >> (64 - H_BITS)) as i32;
        let y = (n & Y_MASK) as i32;
        let z = ((n << (64 - Z_OFFSET - H_BITS)) >> (64 - H_BITS)) as i32;
        BlockPos { x, y, z }
    }
}

// ---------------------------------------------------------------------------
// ChunkPos / SectionPos
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ChunkPos {
    pub x: i32,
    pub z: i32,
}

impl ChunkPos {
    pub fn new(x: i32, z: i32) -> Self {
        Self { x, z }
    }
    pub fn as_long(x: i32, z: i32) -> i64 {
        ((x as i64) << 32) | (z as i64 & 0xFFFF_FFFF)
    }
    pub fn to_long(&self) -> i64 {
        ChunkPos::as_long(self.x, self.z)
    }
    pub fn from_long(n: i64) -> ChunkPos {
        ChunkPos {
            x: (n >> 32) as i32,
            z: n as i32,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SectionPos {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl SectionPos {
    /// `SectionPos.asLong` (L221-224): 18-bit X @42, 12-bit Y @0, 18-bit Z @20.
    pub fn as_long(x: i32, y: i32, z: i32) -> i64 {
        let n = ((x as i64) & 0x0003_FFFF) << 42;
        n | ((y as i64) & Y_MASK) | (((z as i64) & 0x0003_FFFF) << 20)
    }
    pub fn to_long(&self) -> i64 {
        SectionPos::as_long(self.x, self.y, self.z)
    }
    pub fn from_long(n: i64) -> SectionPos {
        // 18-bit signed x @42, 12-bit y @0, 18-bit signed z @20 (vanilla arithmetic shift).
        let x = (((n >> 42) & 0x3_FFFF) << 46 >> 46) as i32;
        let y = (n & Y_MASK) as i32;
        let z = (((n >> 20) & 0x3_FFFF) << 46 >> 46) as i32;
        SectionPos { x, y, z }
    }
}

// ---------------------------------------------------------------------------
// Direction (Vec3i) — six axis-aligned unit directions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    North,  // -Z
    South,  // +Z
    West,   // -X
    East,   // +X
    Down,   // -Y
    Up,     // +Y
}

impl Direction {
    pub fn as_vec(self) -> (i32, i32, i32) {
        match self {
            Direction::North => (0, 0, -1),
            Direction::South => (0, 0, 1),
            Direction::West => (-1, 0, 0),
            Direction::East => (1, 0, 0),
            Direction::Down => (0, -1, 0),
            Direction::Up => (0, 1, 0),
        }
    }
    pub fn opposite(self) -> Direction {
        match self {
            Direction::North => Direction::South,
            Direction::South => Direction::North,
            Direction::West => Direction::East,
            Direction::East => Direction::West,
            Direction::Down => Direction::Up,
            Direction::Up => Direction::Down,
        }
    }
}

// ---------------------------------------------------------------------------
// Vec3 + AABB (BlockBox)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vec3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Vec3 {
    pub fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }
    pub fn len_squared(self) -> f64 {
        self.x * self.x + self.y * self.y + self.z * self.z
    }
    pub fn add(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }
    pub fn sub(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb {
    pub min_x: f64,
    pub min_y: f64,
    pub min_z: f64,
    pub max_x: f64,
    pub max_y: f64,
    pub max_z: f64,
}

impl Aabb {
    pub fn new(min_x: f64, min_y: f64, min_z: f64, max_x: f64, max_y: f64, max_z: f64) -> Self {
        Aabb { min_x, min_y, min_z, max_x, max_y, max_z }
    }
    pub fn empty() -> Self {
        Aabb::new(f64::MAX, f64::MAX, f64::MAX, f64::MIN, f64::MIN, f64::MIN)
    }
    pub fn is_empty(&self) -> bool {
        self.min_x > self.max_x || self.min_y > self.max_y || self.min_z > self.max_z
    }
    pub fn with_offset(&self, dx: f64, dy: f64, dz: f64) -> Aabb {
        Aabb::new(
            self.min_x + dx,
            self.min_y + dy,
            self.min_z + dz,
            self.max_x + dx,
            self.max_y + dy,
            self.max_z + dz,
        )
    }
    pub fn intersects(&self, o: &Aabb) -> bool {
        o.min_x < self.max_x
            && o.max_x > self.min_x
            && o.min_y < self.max_y
            && o.max_y > self.min_y
            && o.min_z < self.max_z
            && o.max_z > self.min_z
    }
    /// Expand to contain `p`.
    pub fn enclose_point(mut self, p: Vec3) -> Aabb {
        self.min_x = self.min_x.min(p.x);
        self.max_x = self.max_x.max(p.x);
        self.min_y = self.min_y.min(p.y);
        self.max_y = self.max_y.max(p.y);
        self.min_z = self.min_z.min(p.z);
        self.max_z = self.max_z.max(p.z);
        self
    }
    pub fn size(&self) -> Vec3 {
        Vec3::new(self.max_x - self.min_x, self.max_y - self.min_y, self.max_z - self.min_z)
    }
    pub fn center(&self) -> Vec3 {
        Vec3::new((self.min_x + self.max_x) / 2.0, (self.min_y + self.max_y) / 2.0, (self.min_z + self.max_z) / 2.0)
    }
}

// ---------------------------------------------------------------------------
// Mth (net.minecraft.util.Mth)
// ---------------------------------------------------------------------------

pub mod mth {
    /// `Mth.clamp(v, a, b)`.
    #[inline]
    pub fn clamp<T: Ord>(v: T, lo: T, hi: T) -> T {
        if v < lo { lo } else if v > hi { hi } else { v }
    }
    /// `Mth.floorDiv` (mathematical floor division, not C truncation).
    pub fn floor_div(a: i32, b: i32) -> i32 {
        let r = a / b;
        if (a ^ b) < 0 && a % b != 0 {
            r - 1
        } else {
            r
        }
    }
    /// `Mth.floorMod`.
    pub fn floor_mod(a: i32, b: i32) -> i32 {
        let r = a % b;
        if r < 0 && b > 0 {
            r + b
        } else {
            r
        }
    }
    /// `Mth.lerp(factor, a, b)` = a + (b-a)*factor.
    pub fn lerp(factor: f64, a: f64, b: f64) -> f64 {
        a + (b - a) * factor
    }
    /// `Mth.lerp` (float overload, Mth.java L552-554): p0 + alpha*(p1-p0).
    #[inline]
    pub fn lerp_f32(alpha: f32, p0: f32, p1: f32) -> f32 {
        p0 + alpha * (p1 - p0)
    }
    /// `Mth.lerp2` (L556-558).
    #[inline]
    pub fn lerp2_f32(a1: f32, a2: f32, x00: f32, x10: f32, x01: f32, x11: f32) -> f32 {
        lerp_f32(a2, lerp_f32(a1, x00, x10), lerp_f32(a1, x01, x11))
    }
    /// `Mth.lerp3` (L560-562).
    pub fn lerp3_f32(
        a1: f32, a2: f32, a3: f32,
        x000: f32, x100: f32, x010: f32, x110: f32,
        x001: f32, x101: f32, x011: f32, x111: f32,
    ) -> f32 {
        lerp_f32(a3, lerp2_f32(a1, a2, x000, x100, x010, x110), lerp2_f32(a1, a2, x001, x101, x011, x111))
    }
    /// `Mth.smoothstep` (L584-586): x^3*(x*(x*6-15)+10).
    #[inline]
    pub fn smoothstep(x: f32) -> f32 {
        x * x * x * (x * (x * 6.0 - 15.0) + 10.0)
    }
    /// `Mth.smoothstepDerivative` (L588-590): 30*x*x*(x-1)^2.
    #[inline]
    pub fn smoothstep_derivative(x: f32) -> f32 {
        30.0 * x * x * (x - 1.0) * (x - 1.0)
    }
    /// `Mth.abs` (guard: abs(MIN_VALUE) wraps like Java).
    pub fn abs(v: i64) -> i64 {
        v.wrapping_abs()
    }
    /// `Mth.signum`.
    pub fn signum(v: i32) -> i32 {
        if v > 0 { 1 } else if v < 0 { -1 } else { 0 }
    }
    /// `Mth.square(x)` = x*x (float).
    pub fn square(x: f32) -> f32 {
        x * x
    }
    /// `Mth.largestCommonFactor` — Euclidean gcd for i32.
    pub fn gcd(mut a: i32, mut b: i32) -> i32 {
        a = a.unsigned_abs() as i32;
        b = b.unsigned_abs() as i32;
        while b != 0 {
            let t = a % b;
            a = b;
            b = t;
        }
        a
    }
    /// `Mth.smallestCommonMultiple` — lcm.
    pub fn lcm(a: i32, b: i32) -> i32 {
        a.checked_div(gcd(a, b)).map(|q| q * b).unwrap_or(0)
    }
    /// `Mth.ceil`.
    pub fn ceil(v: f64) -> i32 {
        v.ceil() as i32
    }
    /// `Mth.floor`.
    pub fn floor(v: f64) -> i32 {
        v.floor() as i32
    }
}

// ---------------------------------------------------------------------------
// Random sources
// ---------------------------------------------------------------------------

pub fn mix_stafford13(z: i64) -> i64 {
    // Java uses unsigned shifts (>>>): mirror with u64 casts
    let z1 = (z ^ ((z as u64 >> 30) as i64)).wrapping_mul(-4_658_895_280_553_007_687);
    let z2 = (z1 ^ ((z1 as u64 >> 27) as i64)).wrapping_mul(-7_723_592_293_110_705_685);
    z2 ^ ((z2 as u64 >> 31) as i64)
}

/// `RandomSupport.upgradeSeedTo128bit(seed)` -> mixed 128-bit seed pair.
pub fn upgrade_seed_to_128(seed: i64) -> (i64, i64) {
    let (lo, hi) = upgrade_seed_to_128_unmixed(seed);
    (mix_stafford13(lo), mix_stafford13(hi))
}

/// `RandomSupport.upgradeSeedTo128bitUnmixed(seed)`.
pub fn upgrade_seed_to_128_unmixed(seed: i64) -> (i64, i64) {
    let lo = seed ^ SILVER_RATIO_64;
    let hi = lo.wrapping_add(GOLDEN_RATIO_64);
    (lo, hi)
}

/// `Xoroshiro128PlusPlus` (levelgen L32-41).
#[derive(Debug, Clone)]
pub struct Xoroshiro128PlusPlus {
    lo: u64,
    hi: u64,
}

impl Xoroshiro128PlusPlus {
    pub fn new(seed: i64) -> Self {
        let (lo, hi) = upgrade_seed_to_128(seed);
        Xoroshiro128PlusPlus { lo: lo as u64, hi: hi as u64 }
    }

    /// `new XoroshiroRandomSource(Seed128bit)` / `new Xoroshiro128PlusPlus(lo, hi)`
    /// (Xoroshiro128PlusPlus.java L19-27): the pair is used *as-is* (no mixing),
    /// with the (0,0) degenerate pair replaced by the two golden-ratio constants.
    pub fn from_seed_pair(lo: i64, hi: i64) -> Self {
        let (lo, hi) = if (lo | hi) == 0 {
            (-7046029254386353131i64, 7640891576956012809i64)
        } else {
            (lo, hi)
        };
        Xoroshiro128PlusPlus { lo: lo as u64, hi: hi as u64 }
    }

    /// `RandomSequence.createSequence` with the default sequence settings.
    pub fn for_sequence(seed: i64, id: &str) -> Self {
        let (mut lo, mut hi) = upgrade_seed_to_128_unmixed(seed);
        use md5::{Digest, Md5};
        let digest = Md5::digest(id.as_bytes());
        lo ^= i64::from_be_bytes(digest[0..8].try_into().unwrap());
        hi ^= i64::from_be_bytes(digest[8..16].try_into().unwrap());
        Self::from_seed_pair(mix_stafford13(lo), mix_stafford13(hi))
    }

    pub fn state(&self) -> (u64, u64) {
        (self.lo, self.hi)
    }

    /// `RandomSource.forkPositional()` (XoroshiroRandomSource.java L52-55):
    /// consumes two longs which become the (seedLo, seedHi) of the factory.
    pub fn fork_positional(&mut self) -> (i64, i64) {
        (self.next_long(), self.next_long())
    }

    /// `PositionalRandomFactory.fromHashOf(String)` (L131-134):
    /// MD5(name) big-endian halves XOR the factory seeds. MD5 lives here so
    /// callers only need to supply the raw bytes.
    pub fn from_hash_of(name: &str, seed_lo: i64, seed_hi: i64) -> Self {
        use md5::{Digest, Md5};
        let digest = Md5::digest(name.as_bytes());
        let lo = i64::from_be_bytes(digest[0..8].try_into().unwrap());
        let hi = i64::from_be_bytes(digest[8..16].try_into().unwrap());
        Self::from_seed_pair(lo ^ seed_lo, hi ^ seed_hi)
    }

    /// Exact vanilla `nextLong`.
    pub fn next_long(&mut self) -> i64 {
        let s0 = self.lo as i64;
        let s1 = self.hi as i64;
        let result = s0.wrapping_add(s1).rotate_left(17).wrapping_add(s0);
        let s2 = s1 ^ s0;
        self.lo = ((s0.rotate_left(49) ^ s2) ^ s2.wrapping_shl(21)) as u64;
        self.hi = s2.rotate_left(28) as u64;
        result
    }
    /// Vanilla `nextInt()` = low 32 bits of nextLong.
    pub fn next_int(&mut self) -> i32 {
        self.next_long() as i32
    }
    /// `XoroshiroRandomSource.nextInt(bound)` (26.3): multiplication-based
    /// unbiased algorithm — NOT the old rejection sampling.
    /// randomBits*u32 * bound → frac = low32; redraw while frac < 2^32 % bound;
    /// result = high32 of the product (XoroshiroRandomSource.java L58-76).
    pub fn next_int_bounded(&mut self, bound: i32) -> i32 {
        assert!(bound > 0, "Bound must be positive");
        let b = bound as u32;
        let start = (4_294_967_296u64 % b as u64) as u32; // remainderUnsigned((bound^-1)+1, bound) == 2^32 mod bound
        let mut product = (self.next_long() as u32) as u64 * b as u64;
        let mut frac = product as u32;
        while frac < start {
            product = (self.next_long() as u32) as u64 * b as u64;
            frac = product as u32;
        }
        (product >> 32) as i32
    }
    pub fn next_float(&mut self) -> f32 {
        // XoroshiroRandomSource.nextFloat() consumes the highest 24 bits of
        // nextLong(), not the top byte of its low 32-bit cast.
        ((self.next_long() as u64 >> 40) as u32) as f32 * 5.960_464_5e-8f32
    }
    pub fn next_double(&mut self) -> f64 {
        (self.next_long() as u64 >> 11) as f64 / 9007199254740992.0
    }
    pub fn next_bool(&mut self) -> bool {
        self.next_long() & 1 != 0
    }
    /// `RandomSource.advanceRandom(n)` — consume n longs.
    pub fn advance(&mut self, n: u64) {
        for _ in 0..n {
            self.next_long();
        }
    }
}

/// `LegacyRandomSource` — java.util.Random-style 48-bit LCG (L11-L45).
#[derive(Debug, Clone)]
pub struct LegacyRandom {
    seed: u64, // 48-bit state
}

impl LegacyRandom {
    const MASK: u64 = 0x0000_FFFF_FFFF_FFFF; // (1 << 48) - 1 = 281474976710655
    const MULT: u64 = 25_214_903_917;
    const INC: u64 = 11;

    pub fn new(seed: i64) -> Self {
        LegacyRandom { seed: ((seed as u64) ^ Self::MULT) & Self::MASK }
    }
    /// `next(bits)` (L40-46).
    fn next_bits(&mut self, bits: u32) -> i32 {
        let old = self.seed;
        let new = ((old.wrapping_mul(Self::MULT)).wrapping_add(Self::INC)) & Self::MASK;
        self.seed = new;
        (new >> (48 - bits)) as i32
    }
    /// `nextLong` = next(32)<<32 + next(32) (BitRandomSource L35-39).
    pub fn next_long(&mut self) -> i64 {
        let upper = self.next_bits(32) as i64;
        let lower = self.next_bits(32) as i64;
        upper.wrapping_shl(32).wrapping_add(lower)
    }
    pub fn next_int(&mut self) -> i32 {
        self.next_bits(32)
    }
    pub fn next_int_bounded(&mut self, bound: i32) -> i32 {
        if bound <= 0 {
            return 0;
        }
        if bound & (bound - 1) == 0 {
            return (self.next_int() as u32 & (bound as u32 - 1)) as i32;
        }
        let mut r: i32;
        loop {
            r = self.next_int();
            let m = r % bound;
            if r - m + (bound - 1) >= 0 {
                return m;
            }
        }
    }
    /// `BitRandomSource.nextInt(bound)` (L18-L35), which samples 31 bits and
    /// uses multiply-high for powers of two. Kept separate from the older
    /// bounded helper so random-spread placement follows vanilla exactly.
    pub fn next_int_bounded_vanilla(&mut self, bound: i32) -> i32 {
        if bound <= 0 {
            return 0;
        }
        if bound & (bound - 1) == 0 {
            return (((bound as i64) * (self.next_bits(31) as i64)) >> 31) as i32;
        }
        loop {
            let sample = self.next_bits(31);
            let modulo = sample % bound;
            if sample.wrapping_sub(modulo).wrapping_add(bound - 1) >= 0 {
                return modulo;
            }
        }
    }
    pub fn next_float(&mut self) -> f32 {
        (self.next_bits(24) as u32) as f32 / 16_777_216.0
    }
    pub fn next_double(&mut self) -> f64 {
        ((self.next_bits(26) as u64) << 27 | self.next_bits(27) as u64) as f64 / 9_007_199_254_740_992.0
    }
    pub fn next_bool(&mut self) -> bool {
        self.next_bits(1) != 0
    }
    /// `advanceRandom(n)`.
    pub fn advance(&mut self, n: u64) {
        for _ in 0..n {
            self.next_long();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blockpos_packing_roundtrip() {
        for (x, y, z) in [
            (0, 0, 0),
            (-2097151, 0, 2097151),
            (1, 2047, -3),
            (1000, 128, -1000),
        ] {
            let p = BlockPos::from_long(BlockPos::as_long(x, y, z));
            assert_eq!((p.x, p.y, p.z), (x, y, z), "({x},{y},{z})");
        }
        // MAX_HORIZONTAL_COORDINATE = (1<<26)/2 - 1 = 2097151
        assert_eq!(BlockPos::as_long(1, 0, 1) & (0x0003_FFFF << 12), 1 << 12);
    }

    #[test]
    fn section_pos_packing() {
        let n = SectionPos::as_long(-5, 4, 9);
        let s = SectionPos::from_long(n);
        assert_eq!((s.x, s.y, s.z), (-5, 4, 9));
    }

    #[test]
    fn chunk_pos_packing() {
        let n = ChunkPos::as_long(-3, 7);
        let c = ChunkPos::from_long(n);
        assert_eq!((c.x, c.z), (-3, 7));
    }

    #[test]
    fn xoroshiro_deterministic() {
        let mut a = Xoroshiro128PlusPlus::new(42);
        let mut b = Xoroshiro128PlusPlus::new(42);
        let mut seq = Vec::new();
        for _ in 0..5 {
            let v = a.next_long();
            assert_eq!(v, b.next_long());
            seq.push(v);
        }
        assert_ne!(seq[0], seq[1], "no constant output");
    }

    #[test]
    fn xoroshiro_next_float_uses_vanilla_high_24_bits() {
        let mut rng = Xoroshiro128PlusPlus::new(42);
        let values = [
            0.745_432_1f32,
            0.397_995_05f32,
            0.591_107_55f32,
            0.265_027_23f32,
        ];
        for expected in values {
            assert_eq!(rng.next_float().to_bits(), expected.to_bits());
        }
    }

    #[test]
    fn xoroshiro_next_double_matches_native_raw_bits() {
        let fixtures = [
            (0, [
                0x3FC51652447B37A8, 0x3FE997845AE5D2F8, 0x3FD013992E09BD2E, 0x3FBDFBE5A84FB8F0,
            ]),
            (1, [
                0x3FEE34F5964CEC6B, 0x3FD6623C80CC75FA, 0x3FECD6EB0EA62611, 0x3FA8B47231560540,
            ]),
            (42, [
                0x3FE7DA947A8D38BB, 0x3FD978C072D43A3C, 0x3FE2EA5A7A9B7345, 0x3FD0F634C4DEDB80,
            ]),
            (-987_654_321, [
                0x3FE0B630D58463AF, 0x3FE1FF74D8F0F246, 0x3FDC11DE2B965626, 0x3FBF635A350E3DC0,
            ]),
            (i64::MIN, [
                0x3FD349CB3E3D9ABA, 0x3FCCB5821BD3E90C, 0x3FE94ACB8940ED77, 0x3FE835ECFF4B0F24,
            ]),
            (i64::MAX, [
                0x3FE87996B3ED4649, 0x3FE56B7139B79093, 0x3FD66D3CA7004078, 0x3FE2DB40C437B127,
            ]),
        ];
        for (seed, expected) in fixtures {
            let mut rng = Xoroshiro128PlusPlus::new(seed);
            for (index, bits) in expected.into_iter().enumerate() {
                assert_eq!(
                    rng.next_double().to_bits(),
                    bits,
                    "Native nextDouble mismatch for seed {seed}, sample {index}",
                );
            }
        }
    }

    #[test]
    fn legacy_lcg_deterministic() {
        let mut a = LegacyRandom::new(1);
        let mut b = LegacyRandom::new(1);
        for _ in 0..10 {
            assert_eq!(a.next_long(), b.next_long());
        }
        // bounded stays in range
        for _ in 0..100 {
            assert!((0..6).contains(&a.next_int_bounded(6)));
        }
    }

    #[test]
    fn legacy_next_long_and_double_match_java_random() {
        let mut long_rng = LegacyRandom::new(0);
        assert_eq!(long_rng.next_long(), -4_962_768_465_676_381_896);
        let mut double_rng = LegacyRandom::new(0);
        assert!((double_rng.next_double() - 0.730_967_787_376_657).abs() < f64::EPSILON);
    }

    #[test]
    fn aabb_intersection_and_enclose() {
        let a = Aabb::new(0.0, 0.0, 0.0, 2.0, 2.0, 2.0);
        let b = Aabb::new(1.0, 1.0, 1.0, 3.0, 3.0, 3.0);
        let c = Aabb::new(5.0, 5.0, 5.0, 6.0, 6.0, 6.0);
        assert!(a.intersects(&b));
        assert!(!a.intersects(&c));
        let e = a.enclose_point(Vec3::new(3.0, -1.0, 1.5));
        assert_eq!((e.min_x, e.max_x), (0.0, 3.0));
        assert_eq!(e.min_y, -1.0);
    }

    #[test]
    fn mth_helpers() {
        assert_eq!(mth::floor_div(-7, 2), -4);
        assert_eq!(mth::floor_mod(-7, 2), 1);
        assert_eq!(mth::clamp(15, 0, 10), 10);
        assert_eq!(mth::gcd(48, 36), 12);
        assert!((mth::lerp(0.5, 2.0, 4.0) - 3.0).abs() < 1e-9);
        assert_eq!(mth::signum(-5), -1);
    }

    #[test]
    fn direction_ops() {
        assert_eq!(Direction::North.as_vec(), (0, 0, -1));
        assert_eq!(Direction::Up.opposite(), Direction::Down);
    }

    /// Java-cross-checked values (work/noise_reference.py mirrors RandomSupport.java
    /// line-for-line; the earlier arithmetic-shift version of mix_stafford13 was a
    /// genuine L0 bug caught by this pin).
    #[test]
    fn stafford13_and_seed_upgrade_java_values() {
        assert_eq!(mix_stafford13(42), -6_387_817_139_659_442_654);
        assert_eq!(mix_stafford13(-123), 9_188_439_422_017_173_942i64);
        assert_eq!(mix_stafford13(7), 1_346_066_267_577_507_604);
        assert_eq!(upgrade_seed_to_128(42), (6_720_814_022_939_733_433, -2_851_323_883_594_622_011));
        assert_eq!(upgrade_seed_to_128(7), (3_289_223_769_585_499_172, -2_442_997_608_809_567_226));
        assert_eq!(upgrade_seed_to_128(1234), (-8_130_857_938_402_457_085, -4_079_312_777_098_371_923));
        assert_eq!(upgrade_seed_to_128(4321), (5_049_207_609_741_881_319, -2_339_168_596_334_210_612));
        assert_eq!(upgrade_seed_to_128_unmixed(42), (7_640_891_576_956_012_835, 594_862_322_569_659_704));
    }

    #[test]
    fn random_sequence_seed_matches_java_oracle() {
        let mut random = Xoroshiro128PlusPlus::for_sequence(42, "minecraft:random");
        assert_eq!(random.state(), (7_837_239_713_102_666_878u64, 8_397_253_079_421_039_822u64));
        assert_eq!(random.next_long(), 8_007_406_762_479_804_183);
        assert_eq!(random.next_long(), -1_883_559_729_832_246_606);
        assert_eq!(random.next_long(), 2_245_174_545_039_707_478);
        let mut negative = Xoroshiro128PlusPlus::for_sequence(-1_234_567_890_123_456_789, "minecraft:random");
        assert_eq!(negative.next_long(), -2_053_657_867_173_768_270);
        assert_eq!(negative.next_long(), -735_333_489_854_088_424);
    }
}
