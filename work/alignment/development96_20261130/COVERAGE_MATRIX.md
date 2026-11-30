# MC30 coverage matrix (skeleton, generated 2026-11-30)

Fields: ID | 功能族 | 域 | 当前状态 | 目标入口(待填) | 证据/构建(待填) | 阻塞(待填)

Baseline: 58/253 IMPLEMENTED (22.92%); gate: >=248 and all key chains pass.

| client.accessibility_onboarding_and_controls | input_accessibility | client | MISSING | | | |
| client.accessibility_options | options_persistence | client | MISSING | | | |
| client.advancement_screen | progression_services | client | MISSING | | | |
| client.advancement_toast_and_cues | progression_services | client | MISSING | | | |
| client.audio_options | options_persistence | client | PARTIAL | | | |
| client.audio_resource_loading | audio | client | PARTIAL | | | |
| client.block_and_model_rendering | world_rendering | client | PARTIAL | | | |
| client.block_entity_rendering | world_rendering | client | MISSING | | | |
| client.bootstrap_and_runtime_readiness | startup_title | client | PARTIAL | | | |
| client.boss_and_mount_hud | hud_debug | client | MISSING | | | |
| client.camera_modes_and_transitions | entity_player_rendering | client | IMPLEMENTED | | | |
| client.chat_display_and_history | session_chat | client | IMPLEMENTED | ordered/scrollable 100-entry history + optional HH:MM timestamps via option | chat 14/14 + options 9/9 + HUD 19/19 + screens 7/7 + menu 17/17 + release smoke exit 0 | grouping (the other "or" branch) not implemented; timestamps satisfy the written contract |
| client.chat_input_and_suggestions | session_chat | client | PARTIAL | | | |
| client.chunk_visibility_and_terrain_rendering | world_rendering | client | IMPLEMENTED | live mesh collector uses persisted RENDER_DISTANCE option | frame suite 10/10 incl. near/far visibility; options 1/1; HUD 17/17; release client smoke exit 0 | particle families are separate ledger entries |
| client.command_execution_feedback | session_chat | client | IMPLEMENTED | real SB_CHAT_COMMAND from client probe; disconnected local feedback | no-connection test 1/1 + socket/RCON probe 10/10 (list/unknown/permission/truncated) | server-side gamerule visibility parity remains separate server entry |
| client.connection_and_disconnect_errors | multiplayer_realms | client | PARTIAL | | | |
| client.container_interaction_semantics | containers_inventory | client | IMPLEMENTED | | | |
| client.controls_and_mouse_options | options_persistence | client | IMPLEMENTED | options screen toggles + applied mouse-motion inversion | options 8/8, menu input 15/15, HUD 17/17, release client smoke exit 0 | none for this written contract |
| client.crafting_table_container | containers_inventory | client | IMPLEMENTED | | | |
| client.crash_and_client_error_reporting_ui | progression_services | client | MISSING | | | |
| client.creative_inventory_and_tabs | containers_inventory | client | IMPLEMENTED | | | |
| client.creative_item_search | containers_inventory | client | IMPLEMENTED | | | |
| client.credits_and_attribution | session_chat | client | MISSING | | | |
| client.crosshair_and_target_indicators | hud_debug | client | PARTIAL | | | |
| client.death_and_respawn | session_chat | client | IMPLEMENTED | death screen + RESPAWN (SB12 PERFORM_RESPAWN) / TITLE actions | death state 1/1, overlay 1/1, actions 1/1, HUD 19/19, screens 7/7, menu 17/17, server death 13/13, release smoke exit 0 | death-screen visuals are a custom overlay, not the vanilla GUI sprite set |
| client.debug_information_overlay | hud_debug | client | IMPLEMENTED | F3 toggle + 9-line live player/world/render diagnostic set on a 20-frame refresh | overlay growth 1/1, HUD 20/20, screens 7/7, menu 17/17, release smoke exit 0 | native F3 also has advanced debug subscriptions; this covers the written diagnostic contract |
| client.direct_server_connection | multiplayer_realms | client | IMPLEMENTED | | | |
| client.entity_animation_and_pose | entity_player_rendering | client | MISSING | | | |
| client.entity_renderer_catalogue | entity_player_rendering | client | MISSING | | | |
| client.entity_rendering_variants | entity_player_rendering | client | MISSING | | | |
| client.entity_shadows_and_nameplates | entity_player_rendering | client | MISSING | | | |
| client.equipment_and_held_item_layers | entity_player_rendering | client | MISSING | | | |
| client.first_person_hand_and_item_rendering | entity_player_rendering | client | MISSING | | | |
| client.fluid_rendering | world_rendering | client | PARTIAL | | | |
| client.font_providers_and_glyph_fallback | resources_language | client | PARTIAL | | | |
| client.furnace_and_processing_containers | containers_inventory | client | IMPLEMENTED | | | |
| client.held_item_and_action_feedback | hud_debug | client | IMPLEMENTED | local attack-cooldown timer + CB 22 use-cooldown bars in HUD | decoder/state/HUD 3/3, server CB22 1/1, socket/RCON probe 6/6, release client smoke exit 0 | per-item attack speed is a simplified 20-tick baseline, not item-derived |
| client.horse_and_mount_inventory | containers_inventory | client | PARTIAL | | | |
| client.in_game_dialog_screens | progression_services | client | MISSING | | | |
| client.in_game_pause_menu | session_chat | client | IMPLEMENTED | in-game Esc menu → QUIT GAME → QUIT GAME/CANCEL confirmation | cargo tests: pause_quit_requires_explicit_confirmation + hud/window/menu regressions; release mc_client window smoke | none; title QUIT is intentionally unchanged |
| client.input_method_composition | input_accessibility | client | PARTIAL | | | |
| client.integrated_singleplayer_lifecycle | startup_title | client | IMPLEMENTED | | | |
| client.key_bindings | input_accessibility | client | IMPLEMENTED | | | |
| client.keyboard_and_character_input | input_accessibility | client | IMPLEMENTED | | | |
| client.language_and_region_options | options_persistence | client | PARTIAL | | | |
| client.language_selection_and_reload | resources_language | client | PARTIAL | | | |
| client.lighting_and_light_updates | world_rendering | client | PARTIAL | | | |
| client.merchant_trading_screen | containers_inventory | client | PARTIAL | | | |
| client.mouse_pointer_and_buttons | input_accessibility | client | IMPLEMENTED | | | |
| client.multiplayer_server_list | multiplayer_realms | client | IMPLEMENTED | | | |
| client.music_playback | audio | client | MISSING | | | |
| client.narration_and_screen_reader_feedback | input_accessibility | client | MISSING | | | |
| client.native_screen_family_completeness | gui_completeness | client | MISSING | | | |
| client.options_persistence_and_migration | options_persistence | client | IMPLEMENTED | | | |
| client.options_screen_navigation | options_persistence | client | PARTIAL | | | |
| client.pack_discovery_and_metadata | resources_language | client | MISSING | | | |
| client.particle_families | world_rendering | client | MISSING | | | |
| client.player_and_skin_rendering | entity_player_rendering | client | PARTIAL | | | |
| client.player_inventory | containers_inventory | client | IMPLEMENTED | | | |
| client.privacy_and_consent_screens | progression_services | client | MISSING | | | |
| client.realms_entry_and_status | multiplayer_realms | client | MISSING | | | |
| client.realms_membership_and_invitations | multiplayer_realms | client | MISSING | | | |
| client.realms_upload_and_download_tasks | multiplayer_realms | client | MISSING | | | |
| client.realms_world_configuration | multiplayer_realms | client | MISSING | | | |
| client.recipe_book | containers_inventory | client | MISSING | | | |
| client.registry_backed_client_content | native_data_coverage | client | PARTIAL | | | |
| client.resource_pack_selection | resources_language | client | MISSING | | | |
| client.resource_reload_lifecycle | resources_language | client | MISSING | | | |
| client.server_status_and_ping | multiplayer_realms | client | IMPLEMENTED | multiplayer server list status refresh | renderer::servers tests 8/8 incl. real localhost 26.3 status ping; HUD 17/17; release client menu smoke exit 0 | none for this slice; Realms-specific services remain separate entries |
| client.server_transfer | multiplayer_realms | client | MISSING | | | |
| client.session_and_account_service_states | progression_services | client | PARTIAL | | | |
| client.sky_and_celestial_rendering | world_rendering | client | MISSING | | | |
| client.sound_event_playback | audio | client | PARTIAL | | | |
| client.sound_subtitles | audio | client | MISSING | | | |
| client.spatial_and_ambient_audio | audio | client | PARTIAL | | | |
| client.specialized_workstation_containers | containers_inventory | client | PARTIAL | | | |
| client.statistics_screen | progression_services | client | IMPLEMENTED | | | |
| client.storage_containers | containers_inventory | client | IMPLEMENTED | | | |
| client.survival_status_hud | hud_debug | client | PARTIAL | | | |
| client.title_screen_navigation | startup_title | client | PARTIAL | | | |
| client.toast_and_system_notifications | session_chat | client | MISSING | | | |
| client.tooltips_and_item_details | hud_debug | client | PARTIAL | | | |
| client.touch_and_gesture_controls | input_accessibility | client | MISSING | | | |
| client.tutorial_hints_and_prompts | hud_debug | client | MISSING | | | |
| client.video_and_graphics_options | options_persistence | client | PARTIAL | | | |
| client.weather_fog_and_atmosphere | world_rendering | client | MISSING | | | |
| client.world_creation_flow | startup_title | client | PARTIAL | | | |
| client.world_generation_presets | startup_title | client | MISSING | | | |
| client.world_loading_and_progress | startup_title | client | PARTIAL | | | |
| client.world_overlays_and_post_effects | world_rendering | client | PARTIAL | | | |
| client.world_selection_and_management | startup_title | client | IMPLEMENTED | saves list + create/load + two-step DELETE + BACKUP + RECOVER | local_worlds 4/4 + menu 16/16 + screens 7/7 + HUD 18/18 + release client smoke exit 0 | arbitrary Java-world import remains separate |
| server.advancement_stats | player_survival | server | PARTIAL | | | |
| server.anvil_smithing | menus | server | PARTIAL | | | |
| server.authority | session_authority | server | PARTIAL | | | |
| server.beacon | menus | server | MISSING | | | |
| server.block_entity | block_interaction | server | PARTIAL | | | |
| server.bosses | entities_ai | server | PARTIAL | | | |
| server.breeding_taming | entities_ai | server | IMPLEMENTED | | | |
| server.brewing | menus | server | PARTIAL | | | |
| server.cartography | menus | server | MISSING | | | |
| server.chat | multiplayer | server | IMPLEMENTED | | | |
| server.chests | menus | server | PARTIAL | | | |
| server.chunk_lifecycle | persistence | server | PARTIAL | | | |
| server.chunk_nbt | persistence | server | PARTIAL | | | |
| server.command_families | commands | server | PARTIAL | | | |
| server.command_permissions | commands | server | IMPLEMENTED | | | |
| server.command_tree | commands | server | MISSING | | | |
| server.components | items_components | server | IMPLEMENTED | | | |
| server.configuration_phase | session_authority | server | IMPLEMENTED | | | |
| server.control_inputs | player_survival | server | PARTIAL | | | |
| server.cookies_transfer | session_authority | server | PARTIAL | | | |
| server.crafter | menus | server | MISSING | | | |
| server.crafting | menus | server | IMPLEMENTED | | | |
| server.creative_catalog | player_survival | server | MISSING | | | |
| server.damage_death | player_survival | server | IMPLEMENTED | RCON kill + inv with keep_inventory true; normal death drops | targeted armor/damage/death tests 8/8; keep-inventory test 1/1; socket/RCON probe 5/5 | broader armor variant coverage outside this written contract not claimed |
| server.data_upgrade_recovery | persistence | server | PARTIAL | | | |
| server.datapack_reload | commands | server | MISSING | | | |
| server.decorative_display_entities | entities_ai | server | MISSING | | | |
| server.dedicated_startup | session_authority | server | IMPLEMENTED | | | |
| server.dialog_commands | commands | server | MISSING | | | |
| server.drops | block_interaction | server | PARTIAL | | | |
| server.durability | items_components | server | IMPLEMENTED | | | |
| server.effects | player_survival | server | IMPLEMENTED | | | |
| server.enchanting | menus | server | MISSING | | | |
| server.enchantments | items_components | server | IMPLEMENTED | production registry/effect hooks in combat and mining | enchantments suite 20/20 (levels, conflicts, costs, effect hooks from real stacks) | enchanting-table interaction/offer generation is separate server.enchanting MISSING entry |
| server.entity_lifecycle | entities_ai | server | IMPLEMENTED | | | |
| server.entity_types | entities_ai | server | PARTIAL | | | |
| server.environment_attributes | player_survival | server | PARTIAL | | | |
| server.equipment | items_components | server | MISSING | | | |
| server.event_triggers | player_survival | server | PARTIAL | | | |
| server.experience | player_survival | server | IMPLEMENTED | | | |
| server.food | player_survival | server | IMPLEMENTED | | | |
| server.function_macros | commands | server | MISSING | | | |
| server.furnace | menus | server | IMPLEMENTED | | | |
| server.integrated_lan | session_authority | server | PARTIAL | | | |
| server.inventory | menus | server | IMPLEMENTED | | | |
| server.item_entity_lifecycle | entities_ai | server | IMPLEMENTED | | | |
| server.item_use | items_components | server | IMPLEMENTED | | | |
| server.keepalive | session_authority | server | IMPLEMENTED | | | |
| server.login | session_authority | server | IMPLEMENTED | | | |
| server.loom | menus | server | MISSING | | | |
| server.loot_functions | commands | server | PARTIAL | | | |
| server.loot_tables | persistence | server | PARTIAL | | | |
| server.maps | player_survival | server | MISSING | | | |
| server.melee | entities_ai | server | IMPLEMENTED | mob melee via RCON spawnmob near real client | melee 1/1 + damage 25/25 + combat 7/7 + socket probe 4/4 with health and SetEntityMotion | no claim beyond written target/reach/cooldown/attributes/enchantments/knockback/damage contract |
| server.menu_sync | menus | server | IMPLEMENTED | | | |
| server.menu_types | menus | server | PARTIAL | | | |
| server.mining | block_interaction | server | IMPLEMENTED | real socket SB_PLAYER_ACTION after move + teleport ack | cargo dig tests 4/4 + unbreakable 1/1; work/test_mining_reach.py 7/7 with RCON getblock + MC_E153_TRACE position_applied | arbitrary attribute-modified reach remains out of scope for this pinned default box |
| server.mob_ai | entities_ai | server | PARTIAL | | | |
| server.network_encryption | session_authority | server | IMPLEMENTED | | | |
| server.network_framing | session_authority | server | IMPLEMENTED | | | |
| server.placement | block_interaction | server | IMPLEMENTED | real socket SB use_item_on near/far with RCON getblock | production test 1/1 + dig reach suite 4/4 + local socket probe 11/11 | arbitrary attribute-modified reach is outside this default-box contract |
| server.play_protocol | session_authority | server | IMPLEMENTED | | | |
| server.player_lifecycle | session_authority | server | IMPLEMENTED | | | |
| server.player_list | multiplayer | server | IMPLEMENTED | | | |
| server.player_save | persistence | server | IMPLEMENTED | | | |
| server.portals | dimensions | server | MISSING | | | |
| server.predicates_conditions | commands | server | PARTIAL | | | |
| server.projectiles | entities_ai | server | IMPLEMENTED | arrow spawn/owner/velocity, flight, hit/effects, pickup, despawn | projectile suite 6/6 + real socket/RCON pickup probe 5/5 | other projectile types outside this written contract |
| server.raids | entities_ai | server | MISSING | | | |
| server.rcon_query | session_authority | server | IMPLEMENTED | | | |
| server.recipe_book | menus | server | IMPLEMENTED | | | |
| server.recipe_serializers | menus | server | PARTIAL | | | |
| server.resource_pack_negotiation | session_authority | server | MISSING | | | |
| server.rpc_debug_subscriptions | session_authority | server | IMPLEMENTED | | | |
| server.scheduled_ticks | persistence | server | IMPLEMENTED | production world save/cold reopen; RCON save-all | sidecar round trip 1/1 + world save/reopen 1/1 + block_ticks suite 8/8 + fluid suite 30/30 + real server save-all/cold reopen | byte-identical vanilla chunk-NBT tick placement remains a separate storage-format concern |
| server.scoreboards | multiplayer | server | PARTIAL | | | |
| server.selectors | commands | server | MISSING | | | |
| server.server_access | multiplayer | server | IMPLEMENTED | | | |
| server.signed_chat | multiplayer | server | PARTIAL | | | |
| server.sleep | player_survival | server | IMPLEMENTED | real bed use on night client + RCON time query | five targeted sleep/spawn tests 1/1 each; socket/RCON probe 7/7 with night→dawn time 24061 | broader BedRule/monster/overlay variants outside this written contract not claimed |
| server.stack | items_components | server | IMPLEMENTED | | | |
| server.status_ping | session_authority | server | IMPLEMENTED | | | |
| server.stonecutter | menus | server | IMPLEMENTED | | | |
| server.tick_control | persistence | server | IMPLEMENTED | RCON /tick rate/freeze/step/sprint/query | production command test 1/1; real RCON transcript; cold reopen returns native runtime defaults | tick-rate manager is runtime-only in native; clock/weather sidecars persist separately |
| server.trading | menus | server | IMPLEMENTED | | | |
| server.travel | dimensions | server | MISSING | | | |
| server.use_interaction | block_interaction | server | IMPLEMENTED | | | |
| server.vehicles | entities_ai | server | PARTIAL | | | |
| server.villagers | entities_ai | server | PARTIAL | | | |
| server.world_save | persistence | server | IMPLEMENTED | | | |
| server.xp_orbs | entities_ai | server | IMPLEMENTED | | | |
| world.biomes.climate | biome | world | PARTIAL | | | |
| world.biomes.effects | biome | world | MISSING | | | |
| world.biomes.environment_attributes | biome | world | PARTIAL | | | |
| world.biomes.source_types | biome | world | PARTIAL | | | |
| world.blocks.dynamic_behavior | blocks | world | PARTIAL | | | |
| world.blocks.falling | blocks | world | PARTIAL | | | |
| world.blocks.fire | blocks | world | MISSING | | | |
| world.blocks.fluid_containers | blocks | world | PARTIAL | | | |
| world.blocks.growth | blocks | world | PARTIAL | | | |
| world.blocks.state_palette | blocks | world | PARTIAL | | | |
| world.blocks.vibration | blocks | world | MISSING | | | |
| world.border.runtime | gamerules | world | IMPLEMENTED | | | |
| world.fluid.flow | fluid | world | IMPLEMENTED | production FluidRuntime schedule/tick/spread | fluid test filter 30/30 incl. exact water/lava spread, falling, source formation and replacement | per-block fluid state, containers and tick-NBT parity are separate entries |
| world.fluid.interaction | fluid | world | PARTIAL | | | |
| world.fluid.state | fluid | world | PARTIAL | | | |
| world.gamerules.registry | gamerules | world | IMPLEMENTED | native game_rules.dat envelope, pinned defaults, unknown-rule preservation, load/save/consumers | saved_data 13/13 + gamerule consumers/wire suites all pass | remaining 50+ rules have no runtime consumer; alias grammar not full |
| world.heightmap.block_tags | heightmap | world | IMPLEMENTED | built-in heightmap predicates in generation/runtime updates | tag predicate tests 3/3 + native tag/fluid/override generation 1/1 + archived native acceptance 12 tests | custom datapack/tag reload is outside this written contract |
| world.heightmap.types | heightmap | world | IMPLEMENTED | | | |
| world.light.block | light | world | PARTIAL | | | |
| world.light.sky | light | world | PARTIAL | | | |
| world.physics.block_contacts | physics | world | MISSING | | | |
| world.physics.block_support | physics | world | PARTIAL | | | |
| world.physics.entity_collision | physics | world | PARTIAL | | | |
| world.physics.entity_travel | physics | world | PARTIAL | | | |
| world.physics.player_movement_authority | physics | world | PARTIAL | | | |
| world.physics.shape_context | physics | world | PARTIAL | | | |
| world.physics.voxel_shapes | physics | world | PARTIAL | | | |
| world.portals.geometry | portals | world | IMPLEMENTED | PortalShape frame search, axis/rectangle, portal-block creation, flint-and-steel wiring | portals 5/5 + flint_and_steel 1/1; archived acceptance receipt | PortalForcer/cross-dimension/frame-collapse outside this contract |
| world.redstone.devices | redstone | world | PARTIAL | | | |
| world.redstone.hoppers | redstone | world | PARTIAL | | | |
| world.redstone.pistons | redstone | world | PARTIAL | | | |
| world.redstone.signal | redstone | world | IMPLEMENTED | | | |
| world.spawn.initial_finder | physics | world | PARTIAL | | | |
| world.structures.jigsaw_pools | structures | world | MISSING | | | |
| world.structures.pieces | structures | world | PARTIAL | | | |
| world.structures.placement | structures | world | PARTIAL | | | |
| world.structures.processors | structures | world | PARTIAL | | | |
| world.structures.references | structures | world | MISSING | | | |
| world.structures.templates | structures | world | PARTIAL | | | |
| world.structures.type_algorithms | structures | world | MISSING | | | |
| world.ticks.block | scheduledticks | world | PARTIAL | | | |
| world.ticks.fluid | scheduledticks | world | IMPLEMENTED | native (trigger,priority,subTickOrder) queue + SavedTick `p` sidecar | fluid 31/31 + block_ticks 8/8 + scheduled_tick 4/4 + cold-reopen 1/1 each + real server smoke | chunk-section bucketing still approximated by a deterministic BTreeMap |
| world.ticks.random | scheduledticks | world | PARTIAL | | | |
| world.time.game | timeweather | world | IMPLEMENTED | | | |
| world.time.native_clocks | timeweather | world | IMPLEMENTED | | | |
| world.weather.cycle | timeweather | world | IMPLEMENTED | production world tick + /weather + cold reopen | nine current-tree weather tests 1/1 each; archived ROOT_NATIVE_CLOCK_RUNTIME_ACCEPTANCE weather 14/14 and clock 51/51 | time markers/timelines/end clock and exact java.util.Random samples are outside this written contract |
| world.world.chunk_biomes | biome | world | IMPLEMENTED | | | |
| world.world.chunk_status | worldgen | world | PARTIAL | | | |
| world.world.heightmap_packing | heightmap | world | IMPLEMENTED | chunk generation/wire/NBT heightmaps | 9-bit layout, serialization keys, wire round trip, payload consistency and NBT reload tests each 1/1 + archived native acceptance 12 tests | custom datapack/tag reload outside this written contract |
| world.worldgen.aquifer | worldgen | world | MISSING | | | |
| world.worldgen.bedrock | worldgen | world | PARTIAL | | | |
| world.worldgen.blending | worldgen | world | PARTIAL | | | |
| world.worldgen.carvers | worldgen | world | MISSING | | | |
| world.worldgen.density_types | worldgen | world | PARTIAL | | | |
| world.worldgen.feature_types | worldgen | world | PARTIAL | | | |
| world.worldgen.features | worldgen | world | PARTIAL | | | |
| world.worldgen.generator_types | worldgen | world | PARTIAL | | | |
| world.worldgen.material_conditions | worldgen | world | PARTIAL | | | |
| world.worldgen.material_rules | worldgen | world | PARTIAL | | | |
| world.worldgen.noise_density | worldgen | world | PARTIAL | | | |
| world.worldgen.ore_veins | worldgen | world | PARTIAL | | | |
| world.worldgen.placement_modifiers | worldgen | world | PARTIAL | | | |
| world.worldgen.random_streams | worldgen | world | PARTIAL | | | |
| world.worldgen.retrogen | worldgen | world | MISSING | | | |
| world.worldgen.structures | structures | world | PARTIAL | | | |
| world.worldgen.surface_rules | worldgen | world | PARTIAL | | | |
| world.worldgen.surface_slime | worldgen | world | PARTIAL | | | |
| world.worldgen.tree_decorators | worldgen | world | MISSING | | | |
| world.worldgen.tree_foliage | worldgen | world | PARTIAL | | | |
| world.worldgen.tree_roots | worldgen | world | MISSING | | | |
| world.worldgen.tree_trunks | worldgen | world | PARTIAL | | | |
