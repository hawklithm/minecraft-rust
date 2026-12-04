mod blocks;
mod aquifer;
mod blocks_data;
mod worldgen;
mod heightmap_predicates;
mod density_dag;
mod feature_placement;
mod bundler;
mod connection;
mod crypt;
mod data_components;
mod components_data;
mod eula;
mod entity_data;
mod entity_data_serializers_data;
mod entity_types;
mod entity_types_data;
mod fluids;
mod fluid_dynamics;
mod mob_spawn;
mod mob_ai;
mod primed_tnt;
mod end_crystal;
mod projectile;
mod piercing;
mod attack_admission;
mod debug_sub;
mod waypoint;
mod dialog;
mod minecart;
mod redstone_runtime;
mod portals;
mod fire_flammable_data;
mod loot_tables_data;
mod block_entities;
mod chunk_streaming;
mod inventory;
mod containers;
mod tools;
mod tool_data;
mod items;
mod items_data;
mod lighting;
mod light_engine;
mod client_info;
mod chat_input;
mod block_light_data;
mod light_dampening_data;
mod loot_tables;
mod builtin_loot_tables_data;
mod mob_effects;
mod mob_effects_data;
mod enchantments;
mod enchantments_data;
mod smithing;
mod banner_pattern;
mod beacon;
mod resource_pack;
mod dimension_travel;
mod maps;
mod recipes;
mod recipe_types_data;
mod tags;
mod tags_data;
mod chunk_status;
mod anvil;
mod chunk_nbt;
mod storage;
mod world_set;
mod world_gen_saved_data;
mod worldgen_plan;
mod clock_saved_data;
mod game_rules_saved_data;
mod world_border_saved_data;
mod noise;
mod density;
mod structure_types;
mod structure_template;
mod feature_types;
mod feature_types_data;
mod terrain;
mod redstone;
mod redstone_devices;
mod combat;
mod player_physics;
mod attributes_data;
mod commands;
mod commands_data;
mod game_rule_data;
mod scores;
mod game_packets;
mod game_packets_data;
mod chunk_packet;
mod entity_packets;
mod entity_sync;
mod chat_session;
mod configuration_packets;
mod player_sync;
mod movement_packets;
mod simulation;
mod block_interaction;
mod block_ticks;
mod block_ticks_saved_data;
mod crop_growth;
mod game_packets_extra;
mod state_props;
mod state_props_data;
mod sound_particle;
mod sound_particle_data;
mod block_states;
mod block_states_data;
mod vitals;
mod damage;
mod death;
mod player_stats;
mod worldclock;
mod food;
mod food_data;
mod session;
mod crafting;
mod crafting_data;
mod recipe_advancement_data;
mod stonecutting_data;
mod armor_data;
mod damage_tags_data;
mod furnace;
mod brewing;
mod xp_orb;
mod climate;
mod biome_registry;
mod game_login;
mod management;
mod mojang_session;
mod e127;
mod nbt;
mod registry;
mod registry_snapshot;
mod chat;
mod core;
mod random_sequences;
mod packs;
mod properties;
mod protocol;
mod query;
mod rcon;
mod server;
mod server_access;
pub mod dedicated;
pub mod local_server;

pub use food::Difficulty;
pub use density_dag::NetherDensitySampler;
pub use storage::WorldStorage;
pub use world_set::WorldSet;
pub use terrain::DimensionProfile;
pub use world_gen_saved_data::{sidecar_path, WorldGenSavedData, WorldPreset};
pub use worldgen::{generate_nether_chunk, GRASS_BLOCK};
pub use worldgen_plan::WorldgenPlan;
pub use local_server::{LocalServerError, LocalServerHandle, LocalWorldConfig};
pub use vitals::GameMode;

/// Read-only dimensions for a network entity-type registry id.
///
/// EntityType IDs are assigned in registry registration order and are the IDs
/// carried by AddEntityPacket's `entity_type_id` field.
pub fn entity_dimensions_by_id(id: u32) -> Option<(f32, f32)> {
    let entity_type = entity_types::ENTITY_TYPES.by_id(id as usize)?;
    Some((entity_type.width, entity_type.height))
}

#[cfg(test)]
mod entity_dimensions_api_tests {
    #[test]
    fn network_entity_type_ids_resolve_dimensions_read_only() {
        // AddEntityPacket's entity_type_id is the synchronized EntityType ID.
        assert_eq!(super::entity_dimensions_by_id(118), Some((0.6, 1.99)));
        assert_eq!(super::entity_dimensions_by_id(u32::MAX), None);
    }
}
