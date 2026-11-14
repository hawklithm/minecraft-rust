//! Entity-type registry (L2-203 part 1), replicated from
//! `net.minecraft.world.entity.EntityTypes` + `EntityTypeIds` (decompiled server-26.3.jar).
//!
//! Evidence (work/FINDINGS_LEDGER.md E18):
//!  - 161 built-in entity types; static-field declaration order in
//!    EntityTypes.java == registry ID (acacia_boat=0 ... player=159,
//!    fishing_bobber=160). The two files' orders agree (e.g. splash_potion=108
//!    precedes lingering_potion=109 in both).
//!  - Non-literal ID: `ITEM = create(DecoratedPotBlockEntity.TAG_ITEM)` with
//!    TAG_ITEM = "item" (DecoratedPotBlockEntity.java L29) — same pattern as
//!    LOCK for data components.
//!  - Boats/rafts are per-wood entity types (11 woods × boat/chest-boat,
//!    plus bamboo raft pair): no color-variant entity ids.
//!  - EntityType.Builder defaults (EntityType.java L464ff): clientTrackingRange=5,
//!    updateInterval=3, serialize/summon/peaceful/trackDeltas=true;
//!    noUpdateInterval() → Integer.MAX_VALUE (no periodic position sync).
//!  - MobCategory ordinals (MobCategory.java): MONSTER=0, CREATURE=1, AMBIENT=2,
//!    AXOLOTLS=3, UNDERGROUND_WATER_CREATURE=4, WATER_CREATURE=5,
//!    WATER_AMBIENT=6, MISC=7; per-category spawn caps 70/10/15/5/5/5/20/-1.
//!  - Spawn-egg linkage: Items.java createSpawnEgg(EntityTypeIds.X) produces
//!    "<entity path>_spawn_egg" — validated against the item registry in tests.

use crate::entity_types_data::ENTITY_DATA;
use crate::registry::{Identifier, Registry};
use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MobCategory {
    Monster,
    Creature,
    Ambient,
    Axolotls,
    UndergroundWaterCreature,
    WaterCreature,
    WaterAmbient,
    Misc,
}

impl MobCategory {
    pub const fn from_ordinal(v: u8) -> Self {
        match v {
            0 => Self::Monster,
            1 => Self::Creature,
            2 => Self::Ambient,
            3 => Self::Axolotls,
            4 => Self::UndergroundWaterCreature,
            5 => Self::WaterCreature,
            6 => Self::WaterAmbient,
            _ => Self::Misc,
        }
    }

    /// Per-category simultaneous-spawn cap (`max` in MobCategory.java);
    /// `None` = no cap (MISC).
    pub const fn max_count(self) -> Option<u8> {
        match self {
            Self::Monster => Some(70),
            Self::Creature => Some(10),
            Self::Ambient => Some(15),
            Self::Axolotls | Self::UndergroundWaterCreature | Self::WaterCreature => Some(5),
            Self::WaterAmbient => Some(20),
            Self::Misc => None,
        }
    }

    /// `MobCategory.ordinal()` (MONSTER=0 … MISC=7).
    pub const fn ordinal(self) -> usize {
        match self {
            Self::Monster => 0,
            Self::Creature => 1,
            Self::Ambient => 2,
            Self::Axolotls => 3,
            Self::UndergroundWaterCreature => 4,
            Self::WaterCreature => 5,
            Self::WaterAmbient => 6,
            Self::Misc => 7,
        }
    }

    /// `MobCategory.isFriendly` (only MONSTER is not).
    pub const fn is_friendly(self) -> bool {
        !matches!(self, Self::Monster)
    }

    /// `MobCategory.isPersistent` (CREATURE and MISC).
    pub const fn is_persistent(self) -> bool {
        matches!(self, Self::Creature | Self::Misc)
    }

    /// `MobCategory.getDespawnDistance` — 128 for every category except
    /// WATER_AMBIENT (64). `/getNoDespawnDistance` is 32 for all of them.
    pub const fn despawn_distance(self) -> i32 {
        match self {
            Self::WaterAmbient => 64,
            _ => 128,
        }
    }

    pub const fn no_despawn_distance(self) -> i32 {
        32
    }

    /// `NaturalSpawner.SPAWNING_CATEGORIES`: every category except MISC, in
    /// declaration (ordinal) order.
    pub const SPAWNING: [MobCategory; 7] = [
        Self::Monster,
        Self::Creature,
        Self::Ambient,
        Self::Axolotls,
        Self::UndergroundWaterCreature,
        Self::WaterCreature,
        Self::WaterAmbient,
    ];
}

#[derive(Debug, Clone, Copy)]
pub struct EntityType {
    pub id: usize,
    pub path: &'static str,
    pub category: MobCategory,
    pub width: f32,
    pub height: f32,
    pub eye_height: Option<f32>,
    pub client_tracking_range: u32,
    /// Integer.MAX_VALUE = noUpdateInterval() — positions are never synced.
    pub update_interval: u32,
    pub no_save: bool,
    pub no_summon: bool,
    pub fire_immune: bool,
    pub allowed_in_peaceful: bool,
    pub track_deltas: bool,
    pub can_spawn_far_from_player: bool,
    pub spawn_dimensions_scale: Option<f32>,
}

#[derive(Debug, Clone)]
pub struct EntityRegistry {
    registry: Registry<EntityType>,
}

impl EntityRegistry {
    pub fn builtin() -> Self {
        let mut registry = Registry::new(Identifier::literal("minecraft", "entity_type"));
        for (path, cat, w, h, eye, track, up, flags, sds) in ENTITY_DATA.iter().copied() {
            registry
                .register(
                    Identifier::literal("minecraft", path),
                    EntityType {
                        id: registry.len(),
                        path,
                        category: MobCategory::from_ordinal(cat),
                        width: w,
                        height: h,
                        eye_height: eye,
                        client_tracking_range: track,
                        update_interval: up,
                        no_save: flags & 1 != 0,
                        no_summon: flags & 2 != 0,
                        fire_immune: flags & 4 != 0,
                        allowed_in_peaceful: flags & 8 == 0,
                        track_deltas: flags & 16 == 0,
                        can_spawn_far_from_player: flags & 32 != 0,
                        spawn_dimensions_scale: sds,
                    },
                )
                .expect("duplicate entity type");
        }
        registry.freeze();
        EntityRegistry { registry }
    }

    pub fn len(&self) -> usize {
        self.registry.len()
    }

    pub fn by_id(&self, id: usize) -> Option<&EntityType> {
        self.registry.by_id(id)
    }

    pub fn id_of(&self, path: &str) -> Option<usize> {
        Identifier::parse(&format!("minecraft:{path}"))
            .ok()
            .and_then(|ident| self.registry.get_id(&ident))
    }

    /// Path of the spawn-egg item for this entity ("<path>_spawn_egg"),
    /// per Items.createSpawnEgg (Items.java L431ff). Caller checks item
    /// existence against the item registry.
    pub fn spawn_egg_path(&self, t: &EntityType) -> String {
        format!("{}{}", t.path, "_spawn_egg")
    }

    pub fn iter(&self) -> impl Iterator<Item = (usize, &Identifier, &EntityType)> + '_ {
        self.registry.iter()
    }
}

pub static ENTITY_TYPES: LazyLock<EntityRegistry> = LazyLock::new(EntityRegistry::builtin);

/// E149：`EntityType#updateInterval`（`u32::MAX` = `noUpdateInterval()`）。
/// 未知路径退回 `EntityType.Builder` 的默认值 3。
pub fn update_interval_of(path: &str) -> u32 {
    ENTITY_TYPES
        .id_of(path)
        .and_then(|id| ENTITY_TYPES.by_id(id))
        .map(|t| t.update_interval)
        .unwrap_or(3)
}

/// Whether `ServerEntity` forwards velocity deltas for this registered type.
/// Unknown paths retain EntityType.Builder's default (`trackDeltas = true`).
pub fn track_deltas_of(path: &str) -> bool {
    ENTITY_TYPES
        .id_of(path)
        .and_then(|id| ENTITY_TYPES.by_id(id))
        .map(|t| t.track_deltas)
        .unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reg() -> EntityRegistry {
        EntityRegistry::builtin()
    }

    #[test]
    fn registry_size_and_bounds() {
        let r = reg();
        assert_eq!(r.len(), 161);
        assert_eq!(r.by_id(0).unwrap().path, "acacia_boat");
        assert_eq!(r.by_id(159).unwrap().path, "player");
        assert_eq!(r.by_id(160).unwrap().path, "fishing_bobber");
    }

    #[test]
    fn player_and_fishing_bobber_flags() {
        let r = reg();
        let player = r.by_id(159).unwrap();
        assert!(player.no_save && player.no_summon && !player.track_deltas);
        assert_eq!(player.client_tracking_range, 32);
        assert_eq!(player.update_interval, 2);
        assert_eq!(player.eye_height, Some(1.62));
        let bobber = r.by_id(160).unwrap();
        assert!(bobber.no_save && bobber.no_summon);
        assert!(bobber.track_deltas);
    }

    #[test]
    fn item_type_uses_decorated_pot_tag() {
        let r = reg();
        // ITEM = create(DecoratedPotBlockEntity.TAG_ITEM) and TAG_ITEM = "item"
        assert_eq!(r.by_id(72).unwrap().path, "item");
        assert_eq!(r.id_of("item"), Some(72));
    }

    #[test]
    fn potion_pair_out_of_alphabetical_order() {
        // EntityTypes.java L299-300: SPLASH_POTION registered before LINGERING_POTION
        let r = reg();
        assert_eq!(r.by_id(108).unwrap().path, "splash_potion");
        assert_eq!(r.by_id(109).unwrap().path, "lingering_potion");
    }

    #[test]
    fn no_update_interval_is_i32_max() {
        let r = reg();
        assert_eq!(r.by_id(3).unwrap().update_interval, u32::MAX); // area_effect_cloud
        assert_eq!(r.by_id(1).unwrap().update_interval, 3); // default
        assert_eq!(r.by_id(0).unwrap().client_tracking_range, 10);
    }

    #[test]
    fn track_deltas_matches_entity_type_builder_flag() {
        assert!(track_deltas_of("zombie"));
        assert!(!track_deltas_of("player"));
        assert!(!track_deltas_of("bat"));
        assert!(track_deltas_of("not_a_registered_entity"));
    }

    #[test]
    fn builder_defaults_applied() {
        let r = reg();
        // dolphin (L206): sized + eyeHeight only -> default tracking 5, update 3
        let d = r.by_id(36).unwrap();
        assert_eq!(d.path, "dolphin");
        assert_eq!(d.client_tracking_range, 5);
        assert_eq!(d.update_interval, 3);
        assert!(d.allowed_in_peaceful);
    }

    #[test]
    fn mob_category_spawns() {
        assert_eq!(MobCategory::Monster.max_count(), Some(70));
        assert_eq!(MobCategory::Creature.max_count(), Some(10));
        assert_eq!(MobCategory::Misc.max_count(), None);
    }

    #[test]
    fn every_spawn_egg_resolves_to_a_registered_entity() {
        use crate::items_data::ITEM_DATA;
        let r = reg();
        let eggs: Vec<_> = ITEM_DATA
            .iter()
            .filter(|(item, _, _, _)| item.ends_with("_spawn_egg"))
            .collect();
        assert_eq!(eggs.len(), 88);
        for (item, _, _, _) in &eggs {
            let path = &item[..item.len() - "_spawn_egg".len()];
            let id = r.id_of(path).unwrap_or_else(|| panic!("spawn egg {item} -> missing entity {path}"));
            assert_eq!(r.by_id(id).unwrap().path, path);
        }
    }
}
