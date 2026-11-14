//! E109: lookups over `sound_particle_data.rs` — particle type ids, sound event
//! ids and per-block dig sounds, all dumped from the real 26.3 registry order.
//!
//! Wire notes (verified in the decompiled codecs):
//! - CB 48's particle dispatch writes the PARTICLE id as-is (`ByteBufCodecs
//!   .registry(...).dispatch`), followed by the type payload (nothing for a
//!   `SimpleParticleType`, a VAR_INT state id for `block`).
//! - A `Holder<SoundEvent>` writes `registry id + 1` (`ByteBufCodecs.holder`,
//!   `DIRECT_HOLDER_ID = 0` reserves 0 for a direct (non-registry) holder).
//!   The +1 is applied by `sound_holder_wire_id`, never stored here.

use std::collections::HashMap;
use std::sync::OnceLock;

/// `Level.soundSeedGenerator` (26.3) uses `ThreadSafeLegacyRandomSource` and
/// consumes one `nextLong` per `playSound` call. The world mutex serializes
/// accesses here, so the Java AtomicLong's CAS loop reduces to this state step.
#[derive(Debug, Clone)]
pub struct SoundSeedGenerator {
    seed: u64,
}

impl SoundSeedGenerator {
    const MASK: u64 = (1u64 << 48) - 1;
    const MULTIPLIER: u64 = 25_214_903_917;
    const INCREMENT: u64 = 11;

    /// Java `RandomSupport.generateUniqueSeed()` supplies each Level RNG seed.
    pub fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};
        static SEED_UNIQUIFIER: AtomicU64 = AtomicU64::new(8_682_522_807_148_012);
        const UNIQUE_MULTIPLIER: u64 = 1_181_783_497_276_652_981;
        let old = SEED_UNIQUIFIER
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                Some(value.wrapping_mul(UNIQUE_MULTIPLIER))
            })
            .expect("seed uniquifier update always succeeds");
        let unique = old.wrapping_mul(UNIQUE_MULTIPLIER);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64;
        Self::from_seed((unique ^ nanos) as i64)
    }

    /// Seeded constructor used to pin Java's legacy LCG sequence in unit tests.
    pub fn from_seed(seed: i64) -> Self {
        Self { seed: ((seed as u64) ^ Self::MULTIPLIER) & Self::MASK }
    }

    fn next_bits(&mut self, bits: u32) -> u32 {
        self.seed = self.seed.wrapping_mul(Self::MULTIPLIER)
            .wrapping_add(Self::INCREMENT) & Self::MASK;
        (self.seed >> (48 - bits)) as u32
    }

    /// `BitRandomSource.nextLong`: two signed 32-bit draws combined by addition.
    pub fn next_long(&mut self) -> i64 {
        let upper = self.next_bits(32) as i32 as i64;
        let lower = self.next_bits(32) as i32 as i64;
        upper.wrapping_shl(32).wrapping_add(lower)
    }
}

impl Default for SoundSeedGenerator {
    fn default() -> Self { Self::new() }
}

/// Per-block dig/place sound: (`sound key`, `volume`, `pitch`) — `SoundType`
/// of the block's default state.
type DigSound = (&'static str, f32, f32);

struct Tables {
    particles: HashMap<&'static str, u32>,
    sounds: HashMap<&'static str, u32>,
    digs: HashMap<&'static str, DigSound>,
    places: HashMap<&'static str, DigSound>,
}

fn parse_ids(raw: &'static str) -> HashMap<&'static str, u32> {
    raw.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let (name, id) = l.split_once('|').expect("id row must be `name|id`");
            (name, id.parse::<u32>().expect("registry id must be an integer"))
        })
        .collect()
}

fn parse_dig_rows(raw: &'static str) -> HashMap<&'static str, DigSound> {
    raw.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            // `l` is a slice of a `&'static str`, so every field here is
            // `&'static str` already — no leaking needed.
            let mut parts = l.split('|');
            let block = parts.next().expect("row must be `block|sound|vol|pitch`");
            let sound = parts.next().expect("row missing sound");
            let volume: f32 = parts.next().expect("row missing volume").parse().unwrap();
            let pitch: f32 = parts.next().expect("row missing pitch").parse().unwrap();
            (block, (sound, volume, pitch))
        })
        .collect()
}

fn tables() -> &'static Tables {
    static TABLES: OnceLock<Tables> = OnceLock::new();
    TABLES.get_or_init(|| Tables {
        particles: parse_ids(crate::sound_particle_data::PARTICLE_IDS_RAW),
        sounds: parse_ids(crate::sound_particle_data::SOUND_IDS_RAW),
        digs: parse_dig_rows(crate::sound_particle_data::BLOCK_DIG_RAW),
        places: parse_dig_rows(crate::sound_particle_data::BLOCK_PLACE_RAW),
    })
}

/// Registry id of a particle type (`minecraft:` prefix optional). `None` for
/// payload-carrying particle types we do not encode yet (dust, vibration, ...).
pub fn particle_id(name: &str) -> Option<u32> {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    tables().particles.get(name).copied()
}

/// Registry id of a sound event (`minecraft:` prefix optional).
pub fn sound_id(name: &str) -> Option<u32> {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    tables().sounds.get(name).copied()
}

/// What `SoundType.getBreakSound/getVolume/getPitch` give for a block. The
/// break sound itself is played client-side from CB 47 `levelEvent(2001)`
/// (`PARTICLES_AND_SOUND_DESTROY_BLOCK`) — the server sends no CB 119 here.
pub fn block_dig_sound(block: &str) -> Option<DigSound> {
    let block = block.strip_prefix("minecraft:").unwrap_or(block);
    tables().digs.get(block).copied()
}

/// `SoundType.getPlaceSound()` — `BlockItem.place` plays it as CB 119 with
/// volume `(v + 1) / 2` and pitch `p * 0.8` (both applied by the caller).
pub fn block_place_sound(block: &str) -> Option<DigSound> {
    let block = block.strip_prefix("minecraft:").unwrap_or(block);
    tables().places.get(block).copied()
}

/// `Holder<SoundEvent>` wire id = registry id + 1 (0 = direct holder).
pub fn sound_holder_wire_id(name: &str) -> Option<u32> {
    sound_id(name).map(|id| id + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn particle_ids_match_the_dump() {
        assert_eq!(particle_id("block"), Some(1));
        assert_eq!(particle_id("minecraft:explosion"), Some(30));
        assert_eq!(particle_id("explosion_emitter"), Some(29));
        assert_eq!(particle_id("cloud"), Some(11));
        assert_eq!(particle_id("not_a_particle"), None);
    }

    #[test]
    fn sound_ids_match_the_dump() {
        assert_eq!(sound_id("block.stone.break"), Some(1600));
        assert_eq!(sound_id("minecraft:block.grass.break"), Some(759));
        assert_eq!(sound_id("entity.generic.explode"), Some(703));
    }

    #[test]
    fn dig_sounds_follow_sound_type() {
        // `stone` uses the stone sound group; `dirt` the gravel one; both at
        // vanilla volume/pitch 1.0 (checked in particles_sounds.tsv).
        assert_eq!(block_dig_sound("stone"), Some(("block.stone.break", 1.0, 1.0)));
        assert_eq!(block_dig_sound("dirt"), Some(("block.gravel.break", 1.0, 1.0)));
        assert_eq!(block_dig_sound("grass_block"), Some(("block.grass.break", 1.0, 1.0)));
        assert_eq!(block_dig_sound("no_such_block"), None);
    }

    #[test]
    fn place_sounds_follow_sound_type() {
        assert_eq!(block_place_sound("stone"), Some(("block.stone.place", 1.0, 1.0)));
        assert_eq!(block_place_sound("dirt"), Some(("block.gravel.place", 1.0, 1.0)));
        assert_eq!(block_place_sound("no_such_block"), None);
    }

    #[test]
    fn holder_wire_id_adds_one() {
        assert_eq!(sound_holder_wire_id("block.stone.break"), Some(1601));
        assert_eq!(sound_holder_wire_id("missing"), None);
    }

    #[test]
    fn sound_seed_generator_matches_java_thread_safe_legacy_random() {
        let mut rng = SoundSeedGenerator::from_seed(0);
        assert_eq!(rng.next_long(), -4_962_768_465_676_381_896);
        assert_eq!(rng.next_long(), 4_437_113_781_045_784_766);
    }

    #[test]
    fn sound_seed_generators_are_independent() {
        let mut left = SoundSeedGenerator::from_seed(7);
        let mut right = SoundSeedGenerator::from_seed(7);
        assert_eq!(left.next_long(), right.next_long());
        assert_ne!(left.next_long(), SoundSeedGenerator::from_seed(8).next_long());
    }
}
