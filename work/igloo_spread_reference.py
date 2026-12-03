"""Independent Java LegacyRandom reference for igloo random-spread placement."""
MASK48 = (1 << 48) - 1
MASK64 = (1 << 64) - 1
MULT = 25_214_903_917
INC = 11
SPACING = 32
SEPARATION = 8
SALT = 14_357_618


class LegacyRandom:
    def __init__(self, seed):
        self.seed = ((seed & MASK64) ^ MULT) & MASK48

    def next(self, bits):
        self.seed = (self.seed * MULT + INC) & MASK48
        return self.seed >> (48 - bits)

    def next_int(self, bound):
        if bound & (bound - 1) == 0:
            return (bound * self.next(31)) >> 31
        while True:
            sample = self.next(31)
            modulo = sample % bound
            if sample - modulo + bound - 1 < (1 << 31):
                return modulo


def candidate_chunk(seed, source_x, source_z):
    grid_x = source_x // SPACING
    grid_z = source_z // SPACING
    mixed = (grid_x * 341_873_128_712 + grid_z * 132_897_987_541 + seed + SALT) & MASK64
    rng = LegacyRandom(mixed)
    limit = SPACING - SEPARATION
    return grid_x * SPACING + rng.next_int(limit), grid_z * SPACING + rng.next_int(limit)


def next_long(rng):
    # BitRandomSource.nextLong adds signed Java ints; it is not bitwise OR.
    upper = rng.next(32)
    lower = rng.next(32)
    value = ((upper << 32) + lower) & MASK64
    return value - (1 << 64) if value >> 63 else value


def next_double(rng):
    return ((rng.next(26) << 27) + rng.next(27)) / (1 << 53)


def basement_depth(seed, chunk_x, chunk_z):
    seed_rng = LegacyRandom(seed)
    x_scale = next_long(seed_rng)
    z_scale = next_long(seed_rng)
    mixed = (chunk_x * x_scale ^ chunk_z * z_scale ^ seed) & MASK64
    rng = LegacyRandom(mixed)
    rotation = rng.next_int(4)
    roll = next_double(rng)
    if roll >= 0.5:
        return rotation, roll, None
    return rotation, roll, (rng.next_int(8) + 4) * 3


if __name__ == "__main__":
    for vector in [(42, 0, 0), (42, -1, -1), (12345, 33, -2), (0, -65, 97)]:
        print(vector, "->", candidate_chunk(*vector))
