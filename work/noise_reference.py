"""Independent reference for the Rust noise.rs tests — mirrors the Java source
line-for-line (Xoroshiro128PlusPlus seed upgrade + Perlin/Simplex math).
Computed in double/float32-rounded; Rust uses float internally, assertions use 1e-6."""
import math, struct

SILVER = 7640891576956012809
GOLDEN = -7046029254386353131
M1 = -4658895280553007687
M2 = -7723592293110705685
U64 = 1 << 64
M64 = U64 - 1

def i64(v):
    v &= M64
    return v - U64 if v >= U64 // 2 else v

def ulongs(v):  # to unsigned 0..2^64-1
    return v & M64

def stafford13(z):
    z = ulongs(z)
    z = ulongs(z ^ (z >> 30))
    z = i64(z * M1)
    z = ulongs(z ^ (ulongs(z) >> 27))
    z = i64(z * M2)
    return ulongs(z ^ (ulongs(z) >> 31))

def upgrade(seed):
    low = i64(ulongs(seed) ^ SILVER)
    high = i64(low + GOLDEN)
    return stafford13(low), stafford13(high)

def jmod(a, b):  # Java % (truncated)
    r = abs(a) % b
    return -r if a < 0 else r

class Xoroshiro:
    def __init__(self, seed):
        self.lo, self.hi = upgrade(seed)
    def next_long(self):
        s0, s1 = self.lo, self.hi
        sa = ulongs(s0 + s1)
        result = ulongs(ulongs(((sa << 17) | (sa >> 47)) & M64) + s0)
        s2 = ulongs(s1 ^ s0)
        s0_rot49 = ulongs((s0 << 49) | (s0 >> 15))
        self.lo = ulongs(s0_rot49 ^ s2 ^ ((s2 << 21) & M64))
        self.hi = ulongs((s2 << 28) | (s2 >> 36))
        return i64(result)
    def next_double(self):
        return ((self.next_long() & 0xFFFFFFFFFFFF8000) >> 11) / 9007199254740992.0
    def next_int(self, bound):
        # XoroshiroRandomSource.nextInt(bound) (26.3): multiplication-based
        b = bound
        start = (2**32) % b  # remainderUnsigned((bound^-1)+1, bound)
        product = (self._next_u32() * b)
        frac = product & 0xFFFFFFFF
        while frac < start:
            product = (self._next_u32() * b)
            frac = product & 0xFFFFFFFF
        return (product >> 32)
    def _next_u32(self):
        u = self.next_long() & 0xFFFFFFFF
        return u

GRAD = [(1,1,0),(-1,1,0),(1,-1,0),(-1,-1,0),(1,0,1),(-1,0,1),(1,0,-1),(-1,0,-1),
        (0,1,1),(0,-1,1),(0,1,-1),(0,-1,-1),(1,1,0),(0,-1,1),(-1,1,0),(0,-1,-1)]
ROUND_OFF = 33554432.0
HALF = math.nextafter(2**24, 0.0)

def wrap(x):
    if -HALF <= x < HALF:
        return x
    return x - (math.floor(x / ROUND_OFF + 0.5) * ROUND_OFF)

class GradientNoise:
    def __init__(self, random, scale=256.0):
        self.ox = random.next_double() * scale
        self.oy = random.next_double() * scale
        self.oz = random.next_double() * scale
        self.perms = list(range(256))
        for i in range(256):
            off = random.next_int(256 - i)
            self.perms[i], self.perms[off + i] = self.perms[off + i], self.perms[i]
    def permute(self, x):
        return self.perms[x & 255]

def f32(x):
    return struct.unpack('f', struct.pack('f', x))[0]

def smoothstep(x):
    x = f32(x)
    t1 = f32(x * 6.0) - 15.0
    t1 = f32(t1)
    t2 = f32(x * t1) + 10.0
    t2 = f32(t2)
    return f32(f32(x * x) * f32(x * t2))

def lerp(a, p0, p1):
    return f32(p0 + f32(a * f32(p1 - p0)))

def lerp2(a1, a2, x00, x10, x01, x11):
    return lerp(a2, lerp(a1, x00, x10), lerp(a1, x01, x11))

def lerp3(a1, a2, a3, x000, x100, x010, x110, x001, x101, x011, x111):
    return lerp(a3, lerp2(a1, a2, x000, x100, x010, x110), lerp2(a1, a2, x001, x101, x011, x111))

def grad_dot(h, x, y, z):
    gx, gy, gz = GRAD[h & 15]
    return f32(f32(f32(gx * x) + f32(gy * y)) + f32(gz * z))

class Perlin(GradientNoise):
    def get(self, x, y, z):
        gx, gy, gz = wrap(x) + self.ox, wrap(y) + self.oy, wrap(z) + self.oz
        fx, fy, fz = int(math.floor(gx)), int(math.floor(gy)), int(math.floor(gz))
        rx, ry, rz = f32(gx - fx), f32(gy - fy), f32(gz - fz)
        p = self.permute
        x0, x1 = p(fx), p(fx + 1)
        xy00, xy01, xy10, xy11 = p(x0 + fy), p(x0 + fy + 1), p(x1 + fy), p(x1 + fy + 1)
        d000 = grad_dot(p(xy00 + fz), rx, ry, rz)
        d100 = grad_dot(p(xy10 + fz), f32(rx - 1.0), ry, rz)
        d010 = grad_dot(p(xy01 + fz), rx, f32(ry - 1.0), rz)
        d110 = grad_dot(p(xy11 + fz), f32(rx - 1.0), f32(ry - 1.0), rz)
        d001 = grad_dot(p(xy00 + fz + 1), rx, ry, f32(rz - 1.0))
        d101 = grad_dot(p(xy10 + fz + 1), f32(rx - 1.0), ry, f32(rz - 1.0))
        d011 = grad_dot(p(xy01 + fz + 1), rx, f32(ry - 1.0), f32(rz - 1.0))
        d111 = grad_dot(p(xy11 + fz + 1), f32(rx - 1.0), f32(ry - 1.0), f32(rz - 1.0))
        return lerp3(smoothstep(rx), smoothstep(ry), smoothstep(rz), d000, d100, d010, d110, d001, d101, d011, d111)

class Simplex(GradientNoise):
    def corner3(self, index, x, y, z, base):
        t0 = base - x * x - y * y - z * z
        if t0 < 0:
            return 0.0
        gx, gy, gz = GRAD[index]
        return t0 * t0 * t0 * t0 * (gx * x + gy * y + gz * z)
    def get3(self, xin, yin, zin):
        xin += self.ox; yin += self.oy; zin += self.oz
        s = (xin + yin + zin) * 0.3333333333333333
        i, j, k = int(math.floor(xin + s)), int(math.floor(yin + s)), int(math.floor(zin + s))
        t = (i + j + k) * 0.16666666666666666
        x0, y0, z0 = xin - (i - t), yin - (j - t), zin - (k - t)
        if x0 >= y0:
            if y0 >= z0: i1,j1,k1,i2,j2,k2 = 1,0,0,1,1,0
            elif x0 >= z0: i1,j1,k1,i2,j2,k2 = 1,0,0,1,0,1
            else: i1,j1,k1,i2,j2,k2 = 0,0,1,1,0,1
        elif y0 < z0: i1,j1,k1,i2,j2,k2 = 0,0,1,0,1,1
        elif x0 < z0: i1,j1,k1,i2,j2,k2 = 0,1,0,0,1,1
        else: i1,j1,k1,i2,j2,k2 = 0,1,0,1,1,0
        x1,y1,z1 = (x0-i1)+0.16666666666666666, (y0-j1)+0.16666666666666666, (z0-k1)+0.16666666666666666
        x2,y2,z2 = (x0-i2)+0.3333333333333333, (y0-j2)+0.3333333333333333, (z0-k2)+0.3333333333333333
        x3,y3,z3 = (x0-1.0)+0.5, (y0-1.0)+0.5, (z0-1.0)+0.5
        ii,jj,kk = i & 255, j & 255, k & 255
        gi0 = self.permute(ii + self.permute(jj + self.permute(kk))) % 12
        gi1 = self.permute((ii+i1) + self.permute((jj+j1) + self.permute(kk+k1))) % 12
        gi2 = self.permute((ii+i2) + self.permute((jj+j2) + self.permute(kk+k2))) % 12
        gi3 = self.permute((ii+1) + self.permute((jj+1) + self.permute(kk+1))) % 12
        n = (self.corner3(gi0,x0,y0,z0,0.6) + self.corner3(gi1,x1,y1,z1,0.6)
             + self.corner3(gi2,x2,y2,z2,0.6) + self.corner3(gi3,x3,y3,z3,0.6))
        return f32(32.0 * n)

def main():
    print("PERLIN seed 42:")
    p = Perlin(Xoroshiro(42))
    for (x,y,z) in [(0.5,0.5,0.5),(1.7,-2.3,4.1),(-3.0,8.0,0.25),(100.0,100.0,100.0)]:
        print(f"  ({x},{y},{z}) = {p.get(x,y,z)!r}")
    print("SIMPLEX seed 7:")
    s = Simplex(Xoroshiro(7))
    for (x,y,z) in [(0.0,0.0,0.0),(0.5,0.5,0.5),(3.3,-1.2,7.7)]:
        print(f"  ({x},{y},{z}) = {s.get3(x,y,z)!r}")
    # L6 worldgen density reference (work/NEXT_HANDOFF.md §3).
    # Mirrors rust_server/src/worldgen.rs::DensityModel: the vanilla
    # overworld/depth.json gradient + the -0.50375 offset constant from
    # overworld/offset.json, plus two Perlin octaves at the vanilla scales
    # (temperature/vegetation xz_scale 0.25, base_3d_noise y_scale 0.125).
    print("WORLDGEN seed 42 density:")
    surf = Perlin(Xoroshiro(42))
    det = Perlin(Xoroshiro(43))
    temp = Perlin(Xoroshiro(44))
    def depth(y):
        return 1.5 + (y + 64) * (-3.0 / 384.0)
    def density(x, y, z):
        return (depth(y) - 0.50375
                + surf.get(x * 0.25, 0.0, z * 0.25) * 0.25
                + det.get(x * 0.25, y * 0.125, z * 0.25) * 0.1)
    for (x, y, z) in [(0, 64, 0), (0, 0, 0), (8, 63, 8), (-16, 100, 32), (100, 320, 100)]:
        print(f"  ({x},{y},{z}) = {density(x,y,z)!r}")
    print("WORLDGEN seed 42 temperature:")
    for (x, z) in [(0, 0), (8, 8), (-16, 32)]:
        print(f"  ({x},{z}) = {temp.get(x * 0.25, 0.0, z * 0.25)!r}")

if __name__ == "__main__":
    main()
