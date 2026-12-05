//! S3 natural mob spawning (E57): the `NaturalSpawner` pipeline, ported from
//! the decompiled server-26.3.jar.
//!
//! Evidence (work/FINDINGS_LEDGER.md E57):
//!  - **Spawn data is now an environment attribute** (26.3 change):
//!    `biome.attributes["minecraft:gameplay/natural_mob_spawns"].argument`
//!    = `MobSpawnSettings {spawns_by_category, spawn_costs}`
//!    (MobSpawnSettings.java L53-72); `NaturalSpawner` reads it through
//!    `level.environmentAttributes().getValue(NATURAL_MOB_SPAWNS, pos)` (L111).
//!    Extracted for all 67 biomes by `work/extract_spawn_pack.py` into
//!    `data/spawn_pack.json` (811 weighted entries).
//!  - **Category caps** (`MobCategory.java`): monster 70, creature 10,
//!    ambient 15, axolotls 5, underground_water_creature 5, water_creature 5,
//!    water_ambient 20, misc -1; despawn distance 128 (water_ambient 64),
//!    no-despawn distance 32.
//!  - **Global cap** (`NaturalSpawner$SpawnState.canSpawnForCategoryGlobal`
//!    L152-155): `maxMobCount = maxInstancesPerChunk * spawnableChunkCount /
//!    17² (MAGIC_NUMBER = 289)`, spawn only while `count < maxMobCount`.
//!  - **Category filter** (`getFilteredSpawningCategories` L194-202):
//!    `(spawnEnemies || category.isFriendly()) &&
//!     (spawnPersistent || !category.isPersistent()) && globalCap`.
//!    `spawnPersistent = level.getGameTime() % 400 == 0` (ServerChunkCache
//!    L338) — persistent categories (CREATURE, MISC) only spawn on those ticks.
//!  - **Per-chunk driver** (`spawnCategoryForChunk` L220-226): a random start
//!    inside the chunk (`getRandomPosWithin` L370-377: x/z uniform in the
//!    chunk, `y = randomBetweenInclusive(minY, getHeight(WORLD_SURFACE)+1)`),
//!    rejected when `y < minY + 1` or the start block is a redstone conductor.
//!  - **Group loop** (`spawnCategoryForPosition` L236-299): 3 groups;
//!    `max = ceil(nextFloat * 4)`; each step jitters `±nextInt(6)` on x and z;
//!    `isRightDistanceToPlayerAndSpawnPoint` L301-311 requires
//!    `nearestPlayerDistanceSqr > 576` (24 blocks) and > 24 blocks from the
//!    world spawn point; the weight table is rolled once per group
//!    (`getRandomSpawnMobAt` L343-349) and `count` is sampled from it;
//!    `clusterSize >= mob.getMaxSpawnClusterSize()` (4, Mob.java L845) aborts
//!    the whole category, `mob.isMaxGroupSizeReached(groupSize)` (false by
//!    default) breaks the group.
//!  - **Placement** (`SpawnPlacementTypes.java`): ON_GROUND = below
//!    `isValidSpawn` (= sturdy face UP and light emission < 14) plus both the
//!    cell and the cell above being `isValidEmptySpawnBlock` (no full collision
//!    shape, no signal source, empty fluid, not PREVENT_MOB_SPAWNING_INSIDE);
//!    IN_WATER = water here and no redstone conductor above; IN_LAVA = lava
//!    here; NO_RESTRICTIONS = true. Per-type placement + predicate are
//!    extracted from the `SpawnPlacements` static block by the same script.
//!  - **Light rules**: `Monster.isDarkEnoughToSpawn` (L85-96) — sky light must
//!    not exceed `nextInt(32)`, block light must be <=
//!    `monster_spawn_block_light_limit` (**0** in 26.3 overworld,
//!    `dimension_type/overworld.json`), and
//!    `max(sky - skyDarken, block) <= sample(uniform 0..7)`.
//!    `Animal.isBrightEnoughToSpawn` = raw brightness > 8 (Animal.java
//!    L116-123) and the block below in `#minecraft:animals_spawnable_on`
//!    (only `minecraft:grass_block`).
//!    `WaterAnimal.checkSurfaceWaterAnimalSpawnRules` (L75-79) = y within
//!    [seaLevel-13, seaLevel], water below and water above.
//!    `GlowSquid.checkGlowSquidSpawnRules` = y <= seaLevel-33, raw brightness
//!    0, water block here.
//!    `Bat.checkBatSpawnRules` = y below the surface height, `!nextBoolean()`,
//!    light <= nextInt(4), below in `#minecraft:bats_spawnable_on`.
//!    `Slime.checkSlimeSpawnRules` = biome in `#allows_surface_slime_spawns`
//!    (swamp, mangrove_swamp), y in 51..69, `nextFloat <
//!    surface_slime_spawn_chance`, light <= nextInt(8).
//!    `Drowned.checkDrownedSpawnRules` = water below, dark enough, water here.
//!  - **Despawn** (`Mob.checkDespawn`, simplified): beyond
//!    `category.getDespawnDistance()` the mob is removed. Vanilla additionally
//!    rolls `nextInt(800) == 0` per tick; that probabilistic gate belongs to
//!    the S4 mob tick and is documented here.
//!
//! Documented boundaries:
//!  - Block light is never computed by this server (worldgen writes only the
//!    sky-light layer and nothing emits light), so `block_light` reads 0
//!    everywhere — consistent with a world whose only light source is the sky.
//!  - `canSeeSky` is approximated by `sky light == 15` (our heightmap-based
//!    sky exposure).
//!  - The local (per-player) mob cap is modelled as a per-category counter
//!    within one spawn pass (`LocalMobCapCalculator.MobCounts.canSpawn`), not
//!    per player: this world has one simulated player per connection and the
//!    counters are rebuilt every tick.
//!  - Slime chunk seeding, structure-spawn overrides (nether fortress,
//!    ocean monument), patrols / wandering traders and `spawn_costs` potential
//!    energy are not implemented. Every extracted biome has an empty
//!    `spawn_costs` map, so the energy budget never constrains a spawn here
//!    (`MobSpawnCost == null` -> allowed).
//!  - Mob AI/movement is S4: mobs are static spawn points this round.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;

use crate::block_interaction::{BlockWorld, Pos};
use crate::entity_types::{MobCategory, ENTITY_TYPES};

/// 26.3 各生物 `createAttributes().add(Attributes.MAX_HEALTH, …)` 的有界子集。
///
/// 取 `Monster` / `Animal` / `AbstractVillager` 里的常见值；未列出的回落 20.0
/// （等于 `Zombie` 的默认值，不会因为缺表把怪变成一击必杀）。
pub fn max_health(path: &str) -> f32 {
    match path {
        "zombie" | "husk" | "drowned" | "zombie_villager" | "skeleton" | "stray"
        | "bogged" | "creeper" | "witch" | "pillager" | "vindicator" | "evoker" => 20.0,
        "spider" => 16.0,
        "cave_spider" => 12.0,
        "enderman" => 40.0,
        "slime" | "magma_cube" => 16.0,
        "blaze" => 20.0,
        "ghast" => 10.0,
        "cow" | "mooshroom" | "pig" => 10.0,
        "sheep" => 8.0,
        "chicken" => 4.0,
        "rabbit" => 3.0,
        "wolf" | "cat" | "ocelot" | "fox" => 10.0,
        "horse" | "donkey" | "mule" => 15.0,
        "villager" | "wandering_trader" => 20.0,
        "iron_golem" => 100.0,
        "snow_golem" => 4.0,
        "tropical_fish" | "cod" | "salmon" => 3.0,
        "squid" | "glow_squid" => 10.0,
        "bat" => 6.0,
        _ => 20.0,
    }
}

/// 26.3 生物战利品表的有界子集（`(item path, min, max)`）。
///
/// 原版走 `data/minecraft/loot_table/entities/*.json`；本仓没有战利品表执行器，
/// 这里按原版固定掉落列一张表（不含抢夺附魔与随机概率分支，见台账边界）。
pub fn loot_for(path: &str) -> &'static [(&'static str, u32, u32)] {
    match path {
        "zombie" | "husk" | "drowned" | "zombie_villager" => &[("rotten_flesh", 0, 2)],
        "skeleton" | "stray" | "bogged" => &[("bone", 0, 2), ("arrow", 0, 2)],
        "creeper" => &[("gunpowder", 0, 2)],
        "spider" => &[("string", 0, 2)],
        "cave_spider" => &[("string", 0, 2)],
        "enderman" => &[("ender_pearl", 0, 1)],
        "witch" => &[("glowstone_dust", 0, 2)],
        "blaze" => &[("blaze_rod", 0, 1)],
        "ghast" => &[("gunpowder", 0, 2), ("ghast_tear", 0, 1)],
        "cow" | "mooshroom" => &[("leather", 0, 2), ("beef", 1, 3)],
        "pig" => &[("porkchop", 1, 3)],
        "sheep" => &[("mutton", 1, 2), ("white_wool", 1, 1)],
        "chicken" => &[("chicken", 1, 1), ("feather", 0, 2)],
        "rabbit" => &[("rabbit", 0, 1), ("rabbit_hide", 0, 1)],
        "slime" | "magma_cube" => &[("slime_ball", 0, 2)],
        // `WitherBoss#dropCustomDeathLoot` always spawns one nether star (with
        // `setExtendedLifetime()`); the star itself is not part of a loot table.
        "wither" => &[("nether_star", 1, 1)],
        _ => &[],
    }
}
use crate::worldgen::{is_solid, AIR, LAVA, WATER, WorldChunk, MIN_Y};

/// `NaturalSpawner.MAGIC_NUMBER` = 17².
pub const MAGIC_NUMBER: i32 = 289;
/// `NaturalSpawner.MIN_SPAWN_DISTANCE` = 24 blocks from a player (squared).
pub const MIN_SPAWN_DISTANCE_SQR: f64 = 576.0;
/// `NaturalSpawner.SPAWN_DISTANCE_CHUNK` — the natural-spawn chunk radius.
pub const SPAWN_DISTANCE_CHUNK: i32 = 8;
/// S3 wiring: the chunk region this server streams and generates around spawn
/// (chebyshev radius in chunks, 5x5 = 25 chunks). The vanilla category caps are
/// `max * chunkCount / 289`, so 25 chunks give monster 6 / ambient 1 /
/// water_ambient 1 — the smallest region where spawning is actually possible.
pub const SPAWN_REGION_RADIUS: i32 = 2;
/// `dimension_type/overworld.json`: monster_spawn_light_level uniform 0..7,
/// monster_spawn_block_light_limit 0.
pub const MONSTER_SPAWN_BLOCK_LIGHT_LIMIT: u8 = 0;
pub const MONSTER_SPAWN_LIGHT_MIN: i32 = 0;
pub const MONSTER_SPAWN_LIGHT_MAX: i32 = 7;
/// `Mob.getMaxSpawnClusterSize` default.
pub const MAX_SPAWN_CLUSTER_SIZE: i32 = 4;
/// `MobSpawnSettings.DEFAULT_CREATURE_WORLD_GEN_SPAWN_PROBABILITY` (unused here,
/// kept as evidence for the chunk-generation spawn pass).
pub const CREATURE_WORLD_GEN_SPAWN_PROBABILITY: f32 = 0.1;
const CATEGORIES: [&str; 8] = [
    "monster",
    "creature",
    "ambient",
    "axolotls",
    "underground_water_creature",
    "water_creature",
    "water_ambient",
    "misc",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    OnGround,
    InWater,
    InLava,
    NoRestrictions,
}

/// The `SpawnPlacements` predicate families that matter for this world.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    Monster,
    MonsterSurface,
    MonsterAnyLight,
    Drowned,
    Slime,
    Animal,
    WaterSurface,
    TropicalFish,
    Bat,
    Axolotl,
    GlowSquid,
    Generic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpawnEntry {
    pub entity_type: u32,
    pub weight: u32,
    pub min: i32,
    pub max: i32,
}

#[derive(Debug, Default, Clone)]
pub struct BiomeSpawns {
    by_category: [Vec<SpawnEntry>; 8],
}

impl BiomeSpawns {
    pub fn entries(&self, category: MobCategory) -> &[SpawnEntry] {
        &self.by_category[category.ordinal()]
    }
}

#[derive(Deserialize)]
struct BiomeJson {
    biome: u32,
    spawns: HashMap<String, Vec<(u32, u32, i32, i32)>>,
}

#[derive(Deserialize)]
struct PackJson {
    biomes: Vec<BiomeJson>,
    placements: HashMap<String, (String, String)>,
}

pub struct SpawnPack {
    biomes: HashMap<u32, BiomeSpawns>,
    placements: HashMap<u32, (Placement, Rule)>,
}

const PACK_JSON: &str = include_str!("../data/spawn_pack.json");

pub fn spawn_pack() -> &'static SpawnPack {
    static PACK: OnceLock<SpawnPack> = OnceLock::new();
    PACK.get_or_init(|| {
        let raw: PackJson =
            serde_json::from_str(PACK_JSON).expect("data/spawn_pack.json must parse");
        let mut biomes = HashMap::new();
        for b in raw.biomes {
            let mut out = BiomeSpawns::default();
            for (cat, list) in b.spawns {
                let idx = CATEGORIES
                    .iter()
                    .position(|c| *c == cat)
                    .unwrap_or_else(|| panic!("unknown spawn category {cat}"));
                out.by_category[idx] = list
                    .into_iter()
                    .map(|(entity_type, weight, min, max)| SpawnEntry { entity_type, weight, min, max })
                    .collect();
            }
            biomes.insert(b.biome, out);
        }
        let placements = raw
            .placements
            .into_iter()
            .map(|(id, (placement, rule))| {
                let placement = match placement.as_str() {
                    "on_ground" => Placement::OnGround,
                    "in_water" => Placement::InWater,
                    "in_lava" => Placement::InLava,
                    _ => Placement::NoRestrictions,
                };
                let rule = match rule.as_str() {
                    "monster" => Rule::Monster,
                    "monster_surface" => Rule::MonsterSurface,
                    "monster_any_light" => Rule::MonsterAnyLight,
                    "drowned" => Rule::Drowned,
                    "slime" => Rule::Slime,
                    "animal" => Rule::Animal,
                    "water_surface" => Rule::WaterSurface,
                    "tropical_fish" => Rule::TropicalFish,
                    "bat" => Rule::Bat,
                    "axolotl" => Rule::Axolotl,
                    "glow_squid" => Rule::GlowSquid,
                    _ => Rule::Generic,
                };
                (id.parse::<u32>().expect("entity id"), (placement, rule))
            })
            .collect();
        SpawnPack { biomes, placements }
    })
}

impl SpawnPack {
    pub fn biome(&self, biome_id: u32) -> Option<&BiomeSpawns> {
        self.biomes.get(&biome_id)
    }

    pub fn placement(&self, entity_type: u32) -> Placement {
        self.placements
            .get(&entity_type)
            .map(|p| p.0)
            .unwrap_or(Placement::NoRestrictions)
    }

    pub fn rule(&self, entity_type: u32) -> Rule {
        self.placements
            .get(&entity_type)
            .map(|p| p.1)
            .unwrap_or(Rule::Generic)
    }

    pub fn biome_count(&self) -> usize {
        self.biomes.len()
    }

    pub fn placement_count(&self) -> usize {
        self.placements.len()
    }
}

/// A spawned mob (`Mob` in vanilla). AI/movement is S4.
#[derive(Debug, Clone, Copy)]
pub struct Mob {
    pub id: u32,
    pub entity_type: u32,
    pub category: MobCategory,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// E122: `AgeableMob#age` —— 负数 = 幼崽（-24000 起步），0 = 成年。
    /// 每 tick +1（`AgeableMob#aiStep`），到 0 即成年。
    pub age: i32,
}

impl Mob {
    pub fn pos(&self) -> (f64, f64, f64) {
        (self.x, self.y, self.z)
    }

    /// `AgeableMob#isBaby` = `age < 0`。
    pub fn is_baby(&self) -> bool {
        self.age < 0
    }

    pub fn block_pos(&self) -> Pos {
        (self.x.floor() as i32, self.y.floor() as i32, self.z.floor() as i32)
    }
}

#[derive(Debug, Default)]
pub struct SpawnOutcome {
    pub spawned: Vec<Mob>,
    pub removed: Vec<u32>,
}

/// The `NaturalSpawner` runtime state (per level).
#[derive(Debug, Clone)]
pub struct MobSpawner {
    rng: u64,
    /// `Level#getGameTime()` as seen by the spawner (ticks advanced).
    pub game_time: u64,
    /// Diagnostics: spawn passes and successful spawns.
    pub passes: u64,
    pub spawned_total: u64,
}

impl Default for MobSpawner {
    fn default() -> Self {
        MobSpawner::new(0)
    }
}

impl MobSpawner {
    pub fn new(seed: u64) -> Self {
        MobSpawner {
            rng: seed ^ 0x5DEE_CE66_D1CE_4E5B,
            game_time: 0,
            passes: 0,
            spawned_total: 0,
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        x
    }

    /// `RandomSource#nextInt(bound)`.
    fn next_int(&mut self, bound: i32) -> i32 {
        if bound <= 0 {
            return 0;
        }
        (self.next_u64() % bound as u64) as i32
    }

    /// `RandomSource#nextFloat()`.
    fn next_float(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32)
    }

    fn next_bool(&mut self) -> bool {
        self.next_u64() & 1 == 1
    }

    /// `Mth.randomBetweenInclusive`.
    fn random_between_inclusive(&mut self, lo: i32, hi: i32) -> i32 {
        if hi <= lo {
            return lo;
        }
        lo + self.next_int(hi - lo + 1)
    }

    /// One server tick of `ServerChunkCache.tickChunks` + `NaturalSpawner`.
    pub fn tick(&mut self, world: &mut BlockWorld, spawn_enemies: bool) -> SpawnOutcome {
        let mut outcome = SpawnOutcome::default();
        let players: Vec<(f64, f64, f64)> = world.player_positions();
        if players.is_empty() {
            self.game_time += 1;
            return outcome;
        }
        let chunks = world.spawn_chunks(&players);
        if chunks.is_empty() {
            self.game_time += 1;
            return outcome;
        }
        let chunk_count = chunks.len() as i32;
        self.passes += 1;
        self.despawn(world, &players, &mut outcome);
        let mut counts = [0i32; 8];
        for mob in world.mobs.values() {
            counts[mob.category.ordinal()] += 1;
        }
        // ServerChunkCache.tickChunks: spawnPersistent every 400 game ticks.
        let spawn_persistent = self.game_time % 400 == 0;
        let categories: Vec<MobCategory> = MobCategory::SPAWNING
            .iter()
            .copied()
            .filter(|cat| {
                (spawn_enemies || cat.is_friendly())
                    && (spawn_persistent || !cat.is_persistent())
                    && can_spawn_for_category_global(*cat, counts[cat.ordinal()], chunk_count)
            })
            .collect();
        if categories.is_empty() {
            self.game_time += 1;
            return outcome;
        }
        // `Util.shuffle(spawningChunks, random)`: deterministic shuffle so a
        // fixed seed replays identically.
        let mut order: Vec<usize> = (0..chunks.len()).collect();
        for i in (1..order.len()).rev() {
            let j = self.next_int(i as i32 + 1) as usize;
            order.swap(i, j);
        }
        let mut pass_counts = [0i32; 8];
        for idx in order {
            let (cx, cz) = chunks[idx];
            for cat in &categories {
                // LocalMobCapCalculator.MobCounts.canSpawn
                let max = cat.max_count().unwrap_or(0) as i32;
                if pass_counts[cat.ordinal()] >= max {
                    continue;
                }
                self.spawn_for_chunk(world, cx, cz, *cat, &mut pass_counts, &mut outcome);
            }
        }
        self.spawned_total += outcome.spawned.len() as u64;
        self.game_time += 1;
        outcome
    }

    /// `NaturalSpawner.spawnForChunk` + `spawnCategoryForChunk`.
    fn spawn_for_chunk(
        &mut self,
        world: &mut BlockWorld,
        cx: i32,
        cz: i32,
        category: MobCategory,
        pass_counts: &mut [i32; 8],
        outcome: &mut SpawnOutcome,
    ) {
        let start = self.get_random_pos_within(world, cx, cz);
        if start.1 < world.min_y() + 1 {
            return;
        }
        self.spawn_category_for_position(world, category, start, pass_counts, outcome);
    }

    /// `NaturalSpawner.getRandomPosWithin` (L370-377).
    fn get_random_pos_within(&mut self, world: &BlockWorld, cx: i32, cz: i32) -> Pos {
        let x = cx * 16 + self.next_int(16);
        let z = cz * 16 + self.next_int(16);
        let top_empty_y = world
            .chunk(cx, cz)
            .map(|c| c.height_surface((x & 15) as usize, (z & 15) as usize))
            .unwrap_or(world.min_y() + 1)
            + 1;
        let y = self.random_between_inclusive(world.min_y(), top_empty_y);
        (x, y, z)
    }

    /// `NaturalSpawner.spawnCategoryForPosition` (L236-299).
    fn spawn_category_for_position(
        &mut self,
        world: &mut BlockWorld,
        category: MobCategory,
        start: Pos,
        pass_counts: &mut [i32; 8],
        outcome: &mut SpawnOutcome,
    ) {
        let y_start = start.1;
        // `state.isRedstoneConductor(chunk, start)` — a full collision cube.
        if is_solid(world.block(start).unwrap_or(AIR)) {
            return;
        }
        let mut cluster_size = 0;
        for _group in 0..3 {
            let (mut x, mut z) = (start.0, start.2);
            let mut current: Option<SpawnEntry> = None;
            let mut group_size: i32 = 0;
            let mut max = (self.next_float() * 4.0).ceil() as i32;
            for _ in 0..max {
                x += self.next_int(6) - self.next_int(6);
                z += self.next_int(6) - self.next_int(6);
                let pos = (x, y_start, z);
                let xx = x as f64 + 0.5;
                let zz = z as f64 + 0.5;
                let Some(dist_sqr) = nearest_player_dist_sqr(world, xx, y_start as f64, zz) else {
                    continue;
                };
                if !is_right_distance_to_player_and_spawn_point(world, pos, dist_sqr) {
                    continue;
                }
                if current.is_none() {
                    match self.get_random_spawn_mob_at(world, category, pos) {
                        Some(entry) => {
                            max = self.random_between_inclusive(entry.min, entry.max);
                            current = Some(entry);
                        }
                        None => break,
                    }
                }
                let entry = current.expect("entry picked above");
                if !self.is_valid_spawn_position(world, category, entry, pos, dist_sqr) {
                    continue;
                }
                let id = world.next_entity_id;
                world.next_entity_id += 1;
                let mob = Mob {
                    id,
                    entity_type: entry.entity_type,
                    category,
                    x: xx,
                    y: y_start as f64,
                    z: zz,
                    age: 0,
                };
                world.mobs.insert(id, mob);
                outcome.spawned.push(mob);
                pass_counts[category.ordinal()] += 1;
                cluster_size += 1;
                group_size += 1;
                if cluster_size >= MAX_SPAWN_CLUSTER_SIZE {
                    return;
                }
                // `mob.isMaxGroupSizeReached(groupSize)` is false for every
                // built-in mob (Mob.java L849), so the group always runs the
                // full sampled `count`.
                let _ = group_size;
            }
        }
    }

    /// `NaturalSpawner.getRandomSpawnMobAt` (L343-349) — the weighted table of
    /// the biome the spawn cell belongs to.
    fn get_random_spawn_mob_at(
        &mut self,
        world: &BlockWorld,
        category: MobCategory,
        pos: Pos,
    ) -> Option<SpawnEntry> {
        let biome = world.biome_at(pos);
        let pack = spawn_pack();
        let entries = pack.biome(biome)?.entries(category);
        if entries.is_empty() {
            return None;
        }
        let total: u32 = entries.iter().map(|e| e.weight).sum();
        if total == 0 {
            return None;
        }
        let mut roll = self.next_int(total as i32) as u32 + 1;
        for e in entries {
            if roll <= e.weight {
                return Some(*e);
            }
            roll -= e.weight;
        }
        entries.last().copied()
    }

    /// `NaturalSpawner.isValidSpawnPostitionForType` (L313-322) +
    /// `isValidPositionForMob` (L339-341), reduced to this world model.
    fn is_valid_spawn_position(
        &mut self,
        world: &BlockWorld,
        category: MobCategory,
        entry: SpawnEntry,
        pos: Pos,
        dist_sqr: f64,
    ) -> bool {
        if category == MobCategory::Misc {
            return false;
        }
        let Some(etype) = ENTITY_TYPES.by_id(entry.entity_type as usize) else {
            return false;
        };
        if etype.category != category {
            return false;
        }
        let despawn = category.despawn_distance() as f64;
        if !etype.can_spawn_far_from_player && dist_sqr > despawn * despawn {
            return false;
        }
        if etype.no_summon {
            return false;
        }
        let pack = spawn_pack();
        if !is_spawn_position_ok(world, pack.placement(entry.entity_type), etype, pos) {
            return false;
        }
        if !self.check_spawn_rules(world, pack.rule(entry.entity_type), entry.entity_type, pos) {
            return false;
        }
        // `level.noCollision(type.getSpawnAABB(...))`: the mob box must fit.
        no_collision(world, pos, etype.width, etype.height)
    }

    /// `SpawnPlacements.checkSpawnRules` — the per-type predicate families.
    fn check_spawn_rules(&mut self, world: &BlockWorld, rule: Rule, _entity_type: u32, pos: Pos) -> bool {
        match rule {
            Rule::Monster => self.is_dark_enough_to_spawn(world, pos) && world.mob_spawn_below_ok(pos),
            Rule::MonsterSurface => {
                self.is_dark_enough_to_spawn(world, pos)
                    && world.mob_spawn_below_ok(pos)
                    && world.sky_light_at(pos) == 15
            }
            Rule::MonsterAnyLight => world.mob_spawn_below_ok(pos),
            Rule::Drowned => {
                world.fluid_kind_at((pos.0, pos.1 - 1, pos.2)) == Some(crate::fluids::FluidKind::Water)
                    && self.is_dark_enough_to_spawn(world, pos)
                    && world.fluid_kind_at(pos) == Some(crate::fluids::FluidKind::Water)
            }
            Rule::Slime => {
                // #allows_surface_slime_spawns = swamp, mangrove_swamp
                let biome = world.biome_at(pos);
                let name = crate::biome_registry::name(biome);
                let surface_ok = matches!(name, "swamp" | "mangrove_swamp");
                surface_ok
                    && pos.1 > 50
                    && pos.1 < 70
                    && self.next_float() < 0.1
                    && world.raw_brightness(pos) as i32 <= self.next_int(8)
                    && world.mob_spawn_below_ok(pos)
            }
            Rule::Animal => {
                world.block((pos.0, pos.1 - 1, pos.2)) == Some(crate::worldgen::GRASS_BLOCK)
                    && world.raw_brightness(pos) as i32 > 8
            }
            Rule::WaterSurface | Rule::Axolotl => {
                // WaterAnimal/AgeableWaterCreature surface rule.
                let (_, y, _) = pos;
                y >= world.worldgen_plan.profile().sea_level - 13
                    && y <= world.worldgen_plan.profile().sea_level
                    && world.fluid_kind_at((pos.0, y - 1, pos.2)) == Some(crate::fluids::FluidKind::Water)
                    && world.block((pos.0, y + 1, pos.2)) == Some(WATER)
            }
            Rule::TropicalFish => {
                // TropicalFish.checkTropicalFishSpawnRules: water below, water
                // above, and either the lush-caves "any height" tag or the
                // regular surface-water rule.
                let (_, y, _) = pos;
                let water_below =
                    world.fluid_kind_at((pos.0, y - 1, pos.2)) == Some(crate::fluids::FluidKind::Water);
                let water_above = world.block((pos.0, y + 1, pos.2)) == Some(WATER);
                let lush_caves = crate::biome_registry::name(world.biome_at(pos)) == "lush_caves";
                water_below
                    && water_above
                    && (lush_caves
                        || (y >= world.worldgen_plan.profile().sea_level - 13
                            && y <= world.worldgen_plan.profile().sea_level
                            && world.block(pos) == Some(WATER)))
            }
            Rule::GlowSquid => {
                let (_, y, _) = pos;
                y <= world.worldgen_plan.profile().sea_level - 33 && world.raw_brightness(pos) == 0 && world.block(pos) == Some(WATER)
            }
            Rule::Bat => {
                let surface = world.surface_height(pos);
                pos.1 < surface
                    && !self.next_bool()
                    && world.raw_brightness(pos) as i32 <= self.next_int(4)
                    && world.mob_spawn_below_ok(pos)
            }
            Rule::Generic => world.mob_spawn_below_ok(pos),
        }
    }

    /// `Monster.isDarkEnoughToSpawn` (L85-96).
    fn is_dark_enough_to_spawn(&mut self, world: &BlockWorld, pos: Pos) -> bool {
        let sky = world.sky_light_at(pos) as i32;
        if sky > self.next_int(32) {
            return false;
        }
        let block = world.block_light_at(pos) as i32;
        if MONSTER_SPAWN_BLOCK_LIGHT_LIMIT < 15 && block > MONSTER_SPAWN_BLOCK_LIGHT_LIMIT as i32 {
            return false;
        }
        let brightness = world.raw_brightness(pos) as i32;
        let limit = self.random_between_inclusive(MONSTER_SPAWN_LIGHT_MIN, MONSTER_SPAWN_LIGHT_MAX);
        brightness <= limit
    }

    /// `Mob.checkDespawn` distance rule (the probabilistic `nextInt(800)` gate
    /// belongs to the S4 mob tick).
    fn despawn(&mut self, world: &mut BlockWorld, players: &[(f64, f64, f64)], outcome: &mut SpawnOutcome) {
        let mut remove = Vec::new();
        for mob in world.mobs.values() {
            // A lethal hit owns the entity until its 20-tick death animation
            // finishes; distance cleanup must not truncate that lifecycle.
            if world.is_mob_dying(mob.id) {
                continue;
            }
            let despawn = mob.category.despawn_distance() as f64;
            let mut far = true;
            for p in players {
                let (dx, dy, dz) = (mob.x - p.0, mob.y - p.1, mob.z - p.2);
                if dx * dx + dy * dy + dz * dz <= despawn * despawn {
                    far = false;
                    break;
                }
            }
            if far {
                remove.push(mob.id);
            }
        }
        for id in remove {
            world.mobs.remove(&id);
            outcome.removed.push(id);
        }
    }

    /// `NaturalSpawner.spawnCategoryForPosition` public entry (the
    /// `/debugmobspawning` surface) — used by the unit tests.
    #[cfg(test)]
    pub fn debug_spawn_at(&mut self, world: &mut BlockWorld, category: MobCategory, pos: Pos) -> Vec<Mob> {
        let mut outcome = SpawnOutcome::default();
        let mut pass_counts = [0i32; 8];
        self.spawn_category_for_position(world, category, pos, &mut pass_counts, &mut outcome);
        outcome.spawned
    }
}

/// `NaturalSpawner$SpawnState.canSpawnForCategoryGlobal` (L152-155).
pub fn can_spawn_for_category_global(category: MobCategory, count: i32, chunk_count: i32) -> bool {
    let max_per_chunk = category.max_count().unwrap_or(0) as i32;
    let max_mob_count = max_per_chunk * chunk_count / MAGIC_NUMBER;
    count < max_mob_count
}

fn nearest_player_dist_sqr(world: &BlockWorld, x: f64, y: f64, z: f64) -> Option<f64> {
    let mut best: Option<f64> = None;
    for p in world.player_positions() {
        let (dx, dy, dz) = (x - p.0, y - p.1, z - p.2);
        let d = dx * dx + dy * dy + dz * dz;
        best = Some(best.map_or(d, |b: f64| b.min(d)));
    }
    best
}

/// `NaturalSpawner.isRightDistanceToPlayerAndSpawnPoint` (L301-311).
fn is_right_distance_to_player_and_spawn_point(world: &BlockWorld, pos: Pos, dist_sqr: f64) -> bool {
    if dist_sqr <= MIN_SPAWN_DISTANCE_SQR {
        return false;
    }
    let spawn = world.shared_spawn();
    let dx = (pos.0 - spawn.x) as f64;
    let dy = (pos.1 - spawn.y) as f64;
    let dz = (pos.2 - spawn.z) as f64;
    if dx * dx + dy * dy + dz * dz < 24.0 * 24.0 {
        return false;
    }
    world.can_spawn_entities_in_chunk(pos)
}

/// `SpawnPlacementTypes` for one entity type.
fn is_spawn_position_ok(
    world: &BlockWorld,
    placement: Placement,
    etype: &crate::entity_types::EntityType,
    pos: Pos,
) -> bool {
    match placement {
        Placement::NoRestrictions => true,
        Placement::InWater => {
            world.block(pos) == Some(WATER)
                && !is_solid(world.block((pos.0, pos.1 + 1, pos.2)).unwrap_or(AIR))
        }
        Placement::InLava => world.block(pos) == Some(LAVA),
        Placement::OnGround => {
            world.mob_spawn_below_ok(pos)
                && is_valid_empty_spawn_block(world, pos, etype)
                && is_valid_empty_spawn_block(world, (pos.0, pos.1 + 1, pos.2), etype)
        }
    }
}

/// `NaturalSpawner.isValidEmptySpawnBlock` (L379-384).
fn is_valid_empty_spawn_block(
    world: &BlockWorld,
    pos: Pos,
    _etype: &crate::entity_types::EntityType,
) -> bool {
    // Full collision cube / signal source / non-empty fluid / dangerous block:
    // this world has none of the tagged blocks, so "air" is exact.
    world.block(pos) == Some(AIR)
}

/// `Level#noCollision(AABB)` for the mob box. Cached and position-only blocks
/// use verified native collision boxes; other contextual states preserve this
/// caller's existing solid-block fallback until its entity/world context is
/// modeled.
pub(crate) fn no_collision(world: &BlockWorld, pos: Pos, width: f32, height: f32) -> bool {
    let x0 = pos.0 as f64 + 0.5 - width as f64 / 2.0;
    let x1 = pos.0 as f64 + 0.5 + width as f64 / 2.0;
    let z0 = pos.2 as f64 + 0.5 - width as f64 / 2.0;
    let z1 = pos.2 as f64 + 0.5 + width as f64 / 2.0;
    let y0 = pos.1 as f64;
    let y1 = pos.1 as f64 + height as f64;
    let table = component_core::voxel::table().ok();
    let max_offset = table.map(|t| t.max_offset()).unwrap_or([1.0; 3]);
    let min_offset = table.map(|t| t.min_offset()).unwrap_or([0.0; 3]);
    // Include owner cells whose native collision shapes extend beyond their
    // unit cell (for example fence rails reach 1.5 blocks above the ground).
    let min_x = (x0 - max_offset[0] - 1e-7).floor() as i32;
    let max_x = (x1 - min_offset[0] + 1e-7).floor() as i32;
    let min_z = (z0 - max_offset[2] - 1e-7).floor() as i32;
    let max_z = (z1 - min_offset[2] + 1e-7).floor() as i32;
    let min_y = (y0 - max_offset[1] - 1e-7).floor() as i32;
    let max_y = (y1 - min_offset[1] + 1e-7).floor() as i32;
    for x in min_x..=max_x {
        for y in min_y..=max_y {
            for z in min_z..=max_z {
                let cell = (x, y, z);
                let block_id = world.block(cell).unwrap_or(AIR);
                if let Some(shape) = table.and_then(|t| t.shape_at(world.state_at(cell), [x, y, z])) {
                    let offset = shape.offset();
                    for box_ in shape.boxes() {
                        let bx0 = x as f64 + (box_.min[0] + offset[0]);
                        let by0 = y as f64 + (box_.min[1] + offset[1]);
                        let bz0 = z as f64 + (box_.min[2] + offset[2]);
                        let bx1 = x as f64 + (box_.max[0] + offset[0]);
                        let by1 = y as f64 + (box_.max[1] + offset[1]);
                        let bz1 = z as f64 + (box_.max[2] + offset[2]);
                        if x0 < bx1 && x1 > bx0 && y0 < by1 && y1 > by0 && z0 < bz1 && z1 > bz0 {
                            return false;
                        }
                    }
                } else if is_solid(block_id)
                    && x0 < x as f64 + 1.0 && x1 > x as f64
                    && y0 < y as f64 + 1.0 && y1 > y as f64
                    && z0 < z as f64 + 1.0 && z1 > z as f64
                {
                    // Explicit context fallback: do not read the dynamic
                    // state's context-free sample as if it were exact.
                    return false;
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity_types::MobCategory;
    use crate::worldgen::STONE;

    /// A flat 3-chunk-wide ocean strip: stone floor at y=59, water 60..=62,
    /// air above — the shape the `WaterAnimal` surface rule needs.
    fn flat_ocean() -> BlockWorld {
        let mut w = BlockWorld::new(42);
        for cx in 0..3 {
            w.get_or_generate(cx, 0);
        }
        for cx in 0..3 {
            let chunk = w.chunks.get_mut(&(cx, 0)).unwrap();
            for x in 0..16 {
                for z in 0..16 {
                    put(chunk, x, 59, z, STONE);
                    for y in 60..=62 {
                        put(chunk, x, y, z, WATER);
                    }
                    for y in 63..66 {
                        put(chunk, x, y, z, AIR);
                    }
                }
            }
            force_biome(chunk, crate::biome_registry::id("ocean"));
            chunk.heightmaps = crate::worldgen::compute_heightmaps(&chunk.sections);
        }
        w.fluid.clear();
        w.fluid_levels.clear();
        w.set_player_pos(1, (8.0, 62.0, 8.0));
        w
    }

    /// A 3-chunk-wide dark hall at y=20..21 (stone floor 19, ceiling 22) with
    /// the plains biome forced on: the standard monster-spawn test bed.
    fn dark_hall_world() -> BlockWorld {
        let mut w = BlockWorld::new(42);
        for cx in 0..3 {
            w.get_or_generate(cx, 0);
        }
        for cx in 0..3 {
            let chunk = w.chunks.get_mut(&(cx, 0)).unwrap();
            for x in 0..16 {
                for z in 0..16 {
                    for y in 20..22 {
                        put(chunk, x, y, z, AIR);
                    }
                    put(chunk, x, 19, z, STONE);
                    put(chunk, x, 22, z, STONE);
                }
            }
            force_biome(chunk, crate::biome_registry::id("plains"));
            chunk.heightmaps = crate::worldgen::compute_heightmaps(&chunk.sections);
        }
        // The carved air keeps the sky light written at generation time: below
        // the surface that is 0, i.e. dark enough for monsters.
        w.set_player_pos(1, (8.0, 62.0, 8.0));
        w
    }

    #[test]
    fn native_collision_shape_no_collision_uses_state_id_and_large_shape_reach() {
        let mut world = BlockWorld::new(7);
        world.get_or_generate(-1, -1);
        let slab = crate::block_interaction::block_registry()
            .id_of("stone_slab")
            .expect("native stone slab") as u32;
        assert!(world.set_block_with_props(
            (-1, 64, -1), slab, &[ ("type", "bottom"), ("waterlogged", "false") ],
        ));
        let bottom_slab = crate::state_props::state_id(
            slab, &[("type", "bottom"), ("waterlogged", "false")],
        ).expect("native bottom slab state");
        assert_eq!(world.state_at((-1, 64, -1)), bottom_slab);
        assert!(
            no_collision(&world, (-1, 65, -1), 0.6, 1.8),
            "a mob standing above the slab has no collision; scan still checks the cell below its feet",
        );
        assert!(
            !no_collision(&world, (-1, 64, -1), 0.6, 1.8),
            "a mob overlapping the bottom slab must collide",
        );

        let fence = crate::block_interaction::block_registry()
            .id_of("oak_fence").expect("native fence") as u32;
        assert!(world.set_block((-1, 200, -1), fence));
        let fence_state = world.state_at((-1, 200, -1));
        let fence_shape = component_core::voxel::table().unwrap().state_local(fence_state).unwrap();
        assert_eq!(fence_shape.boxes().iter().map(|b| b.max[1]).fold(0.0, f64::max), 1.5);
        assert!(
            !no_collision(&world, (-1, 201, -1), 0.6, 1.8),
            "the mob AABB intersects the fence top rail in the owner cell below its feet",
        );

        let shulker = crate::block_interaction::block_registry()
            .id_of("shulker_box").expect("native shulker box") as u32;
        assert!(is_solid(shulker), "legacy fallback test requires a solid dynamic block");
        assert!(world.set_block((-1, 210, -1), shulker));
        let shulker_state = world.state_at((-1, 210, -1));
        assert_eq!(
            component_core::voxel::table().unwrap().recorded(shulker_state).unwrap().context(),
            component_core::voxel::ContextRequirement::RuntimeContext,
        );
        assert!(no_collision(&world, (-1, 212, -1), 0.6, 1.8), "nonintersecting dynamic unit fallback must not reject a spawn");
        assert!(!no_collision(&world, (-1, 210, -1), 0.6, 1.8), "intersecting dynamic fallback still rejects a spawn");

        world.get_or_generate(0, 0);
        let bamboo = crate::block_interaction::block_registry().id_of("bamboo").unwrap() as u32;
        assert!(world.set_block((0, 220, 0), bamboo));
        assert!(no_collision(&world, (0, 220, 0), 0.1, 0.5), "thin mob at cell center misses the native shifted bamboo shape");
        assert!(!no_collision(&world, (0, 220, 0), 0.6, 0.5), "wider mob overlaps the shifted bamboo shape");
    }

    fn force_biome(chunk: &mut WorldChunk, id: u32) {
        for section in &mut chunk.sections {
            for cell in &mut section.biomes {
                *cell = id;
            }
        }
    }

    /// The seeded chunk(0,0) with a 4x4x2 dark room carved at y=20 (sky light
    /// stays 0 — the light layer is only written at generation time).
    fn dark_room_world() -> BlockWorld {
        let mut w = BlockWorld::new(42);
        w.get_or_generate(0, 0);
        let chunk = w.chunks.get_mut(&(0, 0)).unwrap();
        for x in 0..4 {
            for z in 0..4 {
                for y in 20..22 {
                    put(chunk, x, y, z, AIR);
                }
                put(chunk, x, 19, z, STONE);
            }
        }
        chunk.heightmaps = crate::worldgen::compute_heightmaps(&chunk.sections);
        w.set_player_pos(1, (8.0, 62.0, 8.0));
        w
    }

    fn put(chunk: &mut WorldChunk, x: i32, y: i32, z: i32, id: u32) {
        let yi = (y - MIN_Y) as usize;
        chunk.sections[yi / 16].set(x as usize, yi % 16, z as usize, id);
    }

    #[test]
    fn spawn_pack_matches_the_jar_extract() {
        let pack = spawn_pack();
        assert_eq!(pack.biome_count(), 67);
        assert_eq!(pack.placement_count(), 83);
        let ocean = crate::biome_registry::id("ocean");
        let cod = ENTITY_TYPES.id_of("cod").unwrap() as u32;
        let entries = pack.biome(ocean).unwrap().entries(MobCategory::WaterAmbient);
        assert_eq!(entries.len(), 1, "ocean has exactly one water_ambient entry");
        assert_eq!(entries[0].entity_type, cod);
        assert_eq!(entries[0].weight, 10);
        assert_eq!((entries[0].min, entries[0].max), (3, 6), "uniform 3..6");
        // Placement + predicate table from the SpawnPlacements static block.
        assert_eq!(pack.placement(cod), Placement::InWater);
        assert_eq!(pack.rule(cod), Rule::WaterSurface);
        let zombie = ENTITY_TYPES.id_of("zombie").unwrap() as u32;
        assert_eq!(pack.placement(zombie), Placement::OnGround);
        assert_eq!(pack.rule(zombie), Rule::Monster);
        // Plains monster table matches the datapack weight of the spider.
        let plains = crate::biome_registry::id("plains");
        let spider = ENTITY_TYPES.id_of("spider").unwrap() as u32;
        let monster = pack.biome(plains).unwrap().entries(MobCategory::Monster);
        let spider_entry = monster.iter().find(|e| e.entity_type == spider).unwrap();
        assert_eq!((spider_entry.weight, spider_entry.min, spider_entry.max), (100, 4, 4));
    }

    #[test]
    fn global_cap_math_matches_vanilla() {
        // maxMobCount = maxPerChunk * chunkCount / 289
        assert!(!can_spawn_for_category_global(MobCategory::Monster, 0, 1));
        assert_eq!(70 * 25 / MAGIC_NUMBER, 6);
        assert!(can_spawn_for_category_global(MobCategory::Monster, 5, 25));
        assert!(!can_spawn_for_category_global(MobCategory::Monster, 6, 25));
        assert_eq!(20 * 25 / MAGIC_NUMBER, 1, "water_ambient cap = 1 in 25 chunks");
        assert_eq!(70 * 289 / MAGIC_NUMBER, 70);
    }

    #[test]
    fn category_metadata_matches_mob_category_java() {
        assert!(MobCategory::Creature.is_persistent());
        assert!(!MobCategory::Monster.is_persistent());
        assert!(!MobCategory::Monster.is_friendly());
        assert!(MobCategory::Creature.is_friendly());
        assert_eq!(MobCategory::Monster.max_count(), Some(70));
        assert_eq!(MobCategory::WaterAmbient.max_count(), Some(20));
        assert_eq!(MobCategory::Misc.max_count(), None);
        assert_eq!(MobCategory::SPAWNING.len(), 7, "every category except MISC");
    }

    #[test]
    fn monsters_need_darkness_and_a_solid_floor() {
        let mut w = dark_hall_world();
        let mut sp = MobSpawner::new(42);
        let start = (40, 20, 8);
        let spawned = sp.debug_spawn_at(&mut w, MobCategory::Monster, start);
        assert!(!spawned.is_empty(), "dark room must spawn monsters");
        for mob in &spawned {
            assert_eq!(mob.category, MobCategory::Monster);
            assert_eq!(mob.y, 20.0);
            let (mx, mz) = (mob.x.floor() as i32, mob.z.floor() as i32);
            assert_eq!(w.block((mx, 20, mz)), Some(AIR));
            assert!(w.chunks.contains_key(&(mx >> 4, mz >> 4)), "spawned inside a loaded chunk");
            assert!(crate::worldgen::is_solid(
                w.block((mob.x.floor() as i32, 19, mob.z.floor() as i32)).unwrap()
            ));
            let dx = mob.x - 8.5;
            let dz = mob.z - 8.5;
            let dy = mob.y - 62.0;
            assert!(
                dx * dx + dy * dy + dz * dz > MIN_SPAWN_DISTANCE_SQR,
                "> 24 blocks from the player"
            );
        }
    }

    #[test]
    fn daylight_blocks_monster_spawns() {
        let mut w = flat_ocean();
        let mut sp = MobSpawner::new(42);
        // y=63 is air above the water, sky light 15 -> isDarkEnoughToSpawn false.
        let spawned = sp.debug_spawn_at(&mut w, MobCategory::Monster, (40, 63, 8));
        assert!(spawned.is_empty(), "surface monsters cannot spawn in daylight");
    }

    /// A flat, sky-lit plains surface (stone at y=62, air above) with the
    /// standard monster spawn list, used to test the daylight cycle.
    fn flat_plains() -> BlockWorld {
        let mut w = BlockWorld::new(42);
        for cx in 0..3 {
            w.get_or_generate(cx, 0);
            let chunk = w.chunks.get_mut(&(cx, 0)).unwrap();
            for x in 0..16 {
                for z in 0..16 {
                    for y in 63..68 { put(chunk, x, y, z, AIR); }
                    put(chunk, x, 62, z, STONE);
                }
            }
            force_biome(chunk, crate::biome_registry::id("plains"));
            chunk.heightmaps = crate::worldgen::compute_heightmaps(&chunk.sections);
        }
        w.set_player_pos(1, (8.0, 63.0, 8.0));
        w
    }

    #[test]
    fn night_time_allows_surface_monster_spawns_and_day_blocks_them(){
        let mut w = flat_plains();
        let pos = (40, 63, 8);
        assert_eq!(w.sky_light_at(pos), 15, "surface still sees the sky");
        // Move the world clock to midnight: native skyDarken = 11 leaves
        // sky-light 15 at an effective brightness of 4.
        w.clock.set_total_ticks(18_000);
        assert_eq!(w.raw_brightness(pos), 4, "night leaves brightness 4");
        let mut sp = MobSpawner::new(42);
        let spawned = sp.debug_spawn_at(&mut w, MobCategory::Monster, pos);
        assert!(!spawned.is_empty(), "surface monsters spawn at night");

        // At noon the same column is bright and blocks monster spawning.
        w.clock.set_total_ticks(6_000);
        assert_eq!(w.raw_brightness(pos), 15, "noon is fully lit");
        let mut sp = MobSpawner::new(42);
        let spawned = sp.debug_spawn_at(&mut w, MobCategory::Monster, pos);
        assert!(spawned.is_empty(), "surface monsters cannot spawn in daylight");
    }

    #[test]
    fn cod_spawns_only_in_surface_water() {
        let mut w = flat_ocean();
        let mut sp = MobSpawner::new(1234);
        // 40 blocks away from the player -> beyond the 24-block exclusion.
        let spawned = sp.debug_spawn_at(&mut w, MobCategory::WaterAmbient, (40, 61, 8));
        assert!(!spawned.is_empty(), "water_ambient must spawn in the ocean");
        let cod = ENTITY_TYPES.id_of("cod").unwrap() as u32;
        for mob in &spawned {
            assert_eq!(mob.entity_type, cod, "ocean only lists cod for water_ambient");
            assert!(mob.y >= 50.0 && mob.y <= 63.0, "surface water band");
            assert_eq!(
                w.block((mob.x.floor() as i32, mob.y as i32, mob.z.floor() as i32)),
                Some(WATER)
            );
        }
        assert!(spawned.len() <= MAX_SPAWN_CLUSTER_SIZE as usize, "cluster limit 4");
    }

    #[test]
    fn spawns_never_inside_the_exclusion_radius() {
        let mut w = flat_ocean();
        let mut sp = MobSpawner::new(99);
        // Right next to the player (8,62,8): no spawn within 24 blocks.
        let spawned = sp.debug_spawn_at(&mut w, MobCategory::WaterAmbient, (9, 61, 9));
        assert!(spawned.is_empty(), "24-block exclusion radius");
    }

    #[test]
    fn full_tick_respects_the_global_cap() {
        let mut w = flat_ocean();
        // Three chunks -> monster cap 70*3/289 = 0, water_ambient 20*3/289 = 0.
        let outcome = w.tick_spawns(true);
        assert!(outcome.spawned.is_empty(), "no category has budget in 3 chunks");
        assert_eq!(w.spawner.passes, 1);
    }

    #[test]
    fn despawn_removes_mobs_far_from_every_player() {
        let mut w = flat_ocean();
        let mob = Mob {
            id: 500,
            entity_type: ENTITY_TYPES.id_of("cod").unwrap() as u32,
            category: MobCategory::WaterAmbient,
            x: 5000.0,
            y: 61.0,
            z: 5000.0,
            age: 0,
        };
        w.mobs.insert(mob.id, mob);
        let outcome = w.tick_spawns(true);
        assert_eq!(outcome.removed, vec![500]);
        assert!(w.mobs.is_empty());
        // water_ambient despawns at 64 blocks; every other category at 128.
        assert_eq!(MobCategory::WaterAmbient.despawn_distance(), 64);
        assert_eq!(MobCategory::Monster.despawn_distance(), 128);
        assert_eq!(MobCategory::Monster.no_despawn_distance(), 32);
    }

    #[test]
    fn natural_spawner_does_not_remove_mob_during_death_window() {
        let mut w = flat_ocean();
        let mob = Mob {
            id: 501,
            entity_type: ENTITY_TYPES.id_of("zombie").unwrap() as u32,
            category: MobCategory::Monster,
            x: 5000.0,
            y: 61.0,
            z: 5000.0,
            age: 0,
        };
        w.mobs.insert(mob.id, mob);
        let mut vitals = crate::vitals::Vitals::default();
        vitals.health = 0.1;
        w.mob_vitals.insert(mob.id, vitals);
        let lethal = w.hurt_mob(mob.id, 10.0, &crate::damage::DamageSource::of_type("player_attack"))
            .expect("lethal hit");
        assert!(lethal.died);

        let outcome = w.tick_spawns(true);
        assert!(!outcome.removed.contains(&mob.id));
        assert!(w.mobs.contains_key(&mob.id));
        assert!(w.is_mob_dying(mob.id));
    }

    #[test]
    fn spawn_chunk_list_is_the_loaded_radius_around_players() {
        let mut w = flat_ocean();
        let chunks = w.spawn_chunks(&w.player_positions());
        assert_eq!(chunks, vec![(0, 0), (1, 0), (2, 0)]);
        w.set_player_pos(2, (1000.0, 62.0, 1000.0));
        let chunks = w.spawn_chunks(&w.player_positions());
        assert_eq!(chunks.len(), 3, "far chunks count for the far player only");
    }

    #[test]
    fn weight_roll_respects_the_cumulative_table() {
        // A synthetic two-entry table: 1/4 vs 3/4 over many rolls.
        let mut sp = MobSpawner::new(3);
        let entries = [
            SpawnEntry { entity_type: 1, weight: 1, min: 1, max: 1 },
            SpawnEntry { entity_type: 2, weight: 3, min: 1, max: 1 },
        ];
        let total: u32 = entries.iter().map(|e| e.weight).sum();
        let mut first = 0;
        for _ in 0..4000 {
            let mut roll = sp.next_int(total as i32) as u32 + 1;
            let mut picked = entries[entries.len() - 1];
            for e in &entries {
                if roll <= e.weight {
                    picked = *e;
                    break;
                }
                roll -= e.weight;
            }
            if picked.entity_type == 1 {
                first += 1;
            }
        }
        assert!((800..1200).contains(&first), "1/4 of 4000 rolls ~ 1000, got {first}");
    }

    #[test]
    fn heightmap_drives_the_random_start() {
        let mut w = flat_ocean();
        let mut sp = MobSpawner::new(11);
        for _ in 0..64 {
            let (x, y, z) = sp.get_random_pos_within(&w, 2, 0);
            assert!((32..48).contains(&x));
            assert!((0..16).contains(&z));
            assert!(y >= MIN_Y && y <= 64, "y in [minY, surface+1], got {y}");
        }
        // getHeight(WORLD_SURFACE) + 1 = 63 for this flat water strip.
        assert_eq!(w.chunk(0, 0).unwrap().height_surface(0, 0), 63);
    }
}
