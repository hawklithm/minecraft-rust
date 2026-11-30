"""Add explicit native behavior subcontracts to the first world-domain outline."""
import hashlib
import json
from pathlib import Path

ROOT = Path('F:/Temp/mcx_java26_3_fullscope_20261129')
path = ROOT / 'world_features.json'
before = path.read_bytes()
catalogue = json.loads(before)
jars = json.loads((ROOT / 'native_census/jars.json').read_text())
native = next(j for j in jars if j['label'] == 'server')
classes = set(native['classes'])
registries = {r['registry']: r for r in json.loads((ROOT / 'native_census/registries.json').read_text())}
features = catalogue['features']
ids = {f['feature_id'] for f in features}
added = []

def add(key, group, name, contract, owners, parent=None, registry=None):
    feature_id = 'world.' + key
    assert feature_id not in ids, feature_id
    evidence = []
    for owner in owners:
        matches = sorted(p for p in classes if p.endswith('/' + owner + '.class'))
        assert len(matches) == 1, (owner, matches)
        evidence.append('work/server-libs/server-26.3.jar!/' + matches[0])
    variants = None
    if registry:
        row = registries[registry]
        evidence.append('native_census/registries.json#' + registry)
        variants = {'expected_count': row['count'], 'covered_count': None,
                    'source': 'native_census/registries.json#' + registry}
    row = dict(feature_id=feature_id, group=group, name=name, contract=contract,
        native_evidence=evidence, rust_evidence='UNKNOWN', implementation_state='UNKNOWN',
        basic_unit_state='NOT_RUN', legacy_task_ids=[], dependencies=[], variants=variants,
        scoring_role='subfeature' if parent else 'feature')
    if parent:
        assert parent in ids
        row['parent_feature_id'] = parent
    features.append(row)
    ids.add(feature_id)
    added.append(feature_id)

add('worldgen.aquifer', 'worldgen', 'Aquifer pressure and fluid selection',
    ['Resolve aquifer fluid levels, pressure barriers, lava/water decisions and scheduled-fluid outcomes using the native density/noise inputs and positional random streams.'],
    ['Aquifer', 'NoiseChunk'], 'world.worldgen.noise_density')
add('worldgen.blending', 'worldgen', 'Old/new terrain and biome blending',
    ['Blend old chunk density, height and biome boundaries with newly generated terrain without discontinuities; use the native blending-data neighborhood.'], ['Blender'])
add('worldgen.retrogen', 'worldgen', 'Below-zero retrogen',
    ['Apply below-zero regeneration and old-world boundary masks while preserving existing generated blocks and chunk status.'], ['BelowZeroRetrogen'])
add('worldgen.random_streams', 'worldgen', 'World generation random streams',
    ['Reproduce legacy and xoroshiro sources, bounded draws, positional forks, noise factories, seed salts and consumption order used by generation.'],
    ['RandomState', 'XoroshiroRandomSource', 'LegacyRandomSource'], 'world.worldgen.noise_density')
add('worldgen.generator_types', 'worldgen', 'Noise, flat and debug generators',
    ['Load each native generator codec and world preset, honor generator-specific height/biome/spawn rules, and generate the corresponding terrain.'],
    ['NoiseBasedChunkGenerator', 'FlatLevelSource', 'DebugLevelSource'], registry='minecraft:worldgen/chunk_generator')
add('biomes.source_types', 'biome', 'Biome source algorithms',
    ['Implement fixed, multi-noise, checkerboard and End biome sources with their codecs, seed behavior and quart-coordinate queries.'],
    ['MultiNoiseBiomeSource', 'CheckerboardColumnBiomeSource', 'FixedBiomeSource', 'TheEndBiomeSource'],
    'world.biomes.climate', 'minecraft:worldgen/biome_source')
add('worldgen.density_types', 'worldgen', 'Density function dispatch and evaluation',
    ['Decode and evaluate all native density-function types, noise inputs, interpolation/caching context and arithmetic/clamping boundaries.'],
    ['NoiseChunk', 'RandomState'], 'world.worldgen.noise_density', 'minecraft:worldgen/density_function_type')
add('worldgen.material_rules', 'worldgen', 'Material rule dispatch',
    ['Decode and execute native ordered material rules, context variables and nested references before selecting the final surface/underground block.'],
    ['MaterialRules', 'MaterialRuleContext'], 'world.worldgen.surface_rules', 'minecraft:worldgen/material_rule_type')
add('worldgen.material_conditions', 'worldgen', 'Material condition dispatch',
    ['Evaluate every native material condition against biome, height, water, steepness, preliminary surface and positional random context.'],
    ['MaterialRules', 'MaterialRuleContext'], 'world.worldgen.surface_rules', 'minecraft:worldgen/material_condition_type')
add('worldgen.placement_modifiers', 'worldgen', 'Feature placement modifiers',
    ['Compose all native placement modifiers in order, including count, rarity, height, biome, environment and block predicates, with native random consumption.'],
    ['PlacementModifier'], 'world.worldgen.features', 'minecraft:worldgen/placement_modifier_type')
add('worldgen.feature_types', 'worldgen', 'Configured feature algorithms',
    ['Decode and execute all native feature-type algorithms, nested feature references, neighborhood writes, success results and update semantics.'],
    ['Feature'], 'world.worldgen.features', 'minecraft:worldgen/feature_type')
add('worldgen.tree_trunks', 'worldgen', 'Tree trunk placement',
    ['Execute every native trunk placer with its configuration, random branches, attachment positions and replaceability/support rules.'],
    ['TrunkPlacer'], 'world.worldgen.features', 'minecraft:worldgen/trunk_placer_type')
add('worldgen.tree_foliage', 'worldgen', 'Tree foliage placement',
    ['Execute every native foliage placer with its radius/height distributions, attachment context, leaf placement and survival behavior.'],
    ['FoliagePlacer'], 'world.worldgen.features', 'minecraft:worldgen/foliage_placer_type')
add('worldgen.tree_roots', 'worldgen', 'Tree root placement',
    ['Execute native root placement, supported growth area and waterlogged/root block substitutions.'],
    ['RootPlacer'], 'world.worldgen.features', 'minecraft:worldgen/root_placer_type')
add('worldgen.tree_decorators', 'worldgen', 'Tree decorators',
    ['Apply every native tree decorator to the generated trunk/foliage/root context using the configured probability, block state and random stream.'],
    ['TreeDecorator'], 'world.worldgen.features', 'minecraft:worldgen/tree_decorator_type')
add('structures.templates', 'structures', 'Structure template placement',
    ['Place template palettes, rotated/mirrored states, block entities and entities within the native bounding/update rules; preserve native placement data.'],
    ['StructureTemplate'], 'world.structures.pieces')
add('structures.processors', 'structures', 'Structure processor dispatch',
    ['Execute all native processors in order, including rule tests, positional tests, block-entity modifiers and loot/random seeds.'],
    ['StructureProcessor'], 'world.structures.pieces', 'minecraft:worldgen/structure_processor')
add('structures.placement', 'structures', 'Structure placement algorithms',
    ['Select candidate chunks using every native structure-placement algorithm, seed salt, separation/spread/ring rules and biome constraints.'],
    ['StructurePlacement'], 'world.worldgen.structures', 'minecraft:worldgen/structure_placement')
add('structures.jigsaw_pools', 'structures', 'Jigsaw pools and aliases',
    ['Expand native template pools and pool aliases using weights, depth/distance limits, connectors, projection and bounding-box collision rules.'],
    ['JigsawPlacement', 'StructurePoolElement'], 'world.structures.pieces', 'minecraft:worldgen/structure_pool_element')
add('structures.type_algorithms', 'structures', 'Structure generation families',
    ['Execute each native structure-type generator with its settings, piece construction, terrain adaptation and chunk references.'],
    ['Structure'], 'world.worldgen.structures', 'minecraft:worldgen/structure_type')
add('worldgen.ore_veins', 'worldgen', 'Ore vein material rule',
    ['Select ore veins, filler/raw blocks and gaps from the native material-rule context and random thresholds.'],
    ['OreVeinRule'], 'world.worldgen.surface_slime')
add('physics.shape_context', 'physics', 'Shape contexts and positional offsets',
    ['Evaluate collision, support and interaction shapes with the required block position, neighbors, entity/item context and positional offsets; do not substitute render or outline geometry.'],
    ['BlockBehaviour', 'CollisionContext'], 'world.physics.voxel_shapes')
add('physics.block_contacts', 'physics', 'Entity/block contact movement effects',
    ['Apply native contact effects for sticky, bouncy, slowing, climbing, damaging and sinking blocks, including pose and fall-state interactions.'],
    ['BlockBehaviour', 'SlimeBlock', 'HoneyBlock', 'WebBlock', 'PowderSnowBlock'])
add('blocks.growth', 'blocks', 'Plant, crop and tree growth',
    ['Handle staged crops/stems/saplings/growing plants, bonemeal, light/soil/space predicates and resulting neighbor updates with native random-tick behavior.'],
    ['CropBlock', 'SaplingBlock', 'GrowingPlantHeadBlock'], 'world.blocks.dynamic_behavior')
add('blocks.falling', 'blocks', 'Gravity and falling block transitions',
    ['Convert unsupported falling blocks to entities, resolve landing/replacement and block-entity data, and apply native dropping or damage outcomes.'],
    ['FallingBlock'], 'world.blocks.dynamic_behavior')
add('blocks.fire', 'blocks', 'Fire and extinguishing behavior',
    ['Apply fire survival, age/spread, flammability, weather/fluid extinguishing and dimension-specific rules.'],
    ['FireBlock', 'BaseFireBlock'], 'world.blocks.dynamic_behavior')
add('blocks.vibration', 'blocks', 'Sculk and vibration propagation',
    ['Schedule and route game-event vibrations with delay, range, occlusion and listener rules; update native sensor/sculk state and emitted signals.'],
    ['VibrationSystem', 'SculkSensorBlock'], 'world.blocks.dynamic_behavior')
add('redstone.pistons', 'redstone', 'Piston movement and moving blocks',
    ['Resolve push limits, sticky reactions, moved block entities, collision during movement, retraction and native block-event ordering.'],
    ['PistonBaseBlock', 'PistonMovingBlockEntity'], 'world.redstone.devices')
add('redstone.hoppers', 'redstone', 'Hopper transport and cooldowns',
    ['Transfer items across inventory/block/item-entity boundaries using native cooldown, power lock, slot/filter and conservation rules.'],
    ['HopperBlockEntity'], 'world.redstone.devices')
add('time.native_clocks', 'timeweather', 'Native world clocks and timelines',
    ['Load native world clocks, tick/rate state and timeline references; persist and synchronize clock values and their dimension/environment consumers.'],
    ['WorldClock', 'WorldClocks'], 'world.time.game')
add('biomes.environment_attributes', 'biome', 'Environment attribute evaluation',
    ['Resolve registered environment attributes and layered biome/dimension/timeline values for gameplay, weather, lighting, fog and audio consumers.'],
    ['EnvironmentAttributeSystem', 'EnvironmentAttributes'], 'world.biomes.effects', 'minecraft:environment_attribute')
add('spawn.initial_finder', 'physics', 'Native initial player spawn finder',
    ['Use the complete spawn suggestion, game type, respawn-radius rule, border and native random candidate order; query native heightmaps/support/AABB/fluid predicates and apply original-suggestion height fixup on exhaustion. Saved-player placement and death respawn remain distinct consumers.'],
    ['PlayerSpawnFinder'])

for feature in features:
    feature.setdefault('scoring_role', 'feature')
catalogue['completeness_note'] = 'Expanded native outline; subfeatures are explicit implementation obligations, not extra equal-weight credit for their parent. Current-source audit remains incomplete.'
path.write_text(json.dumps(catalogue, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')
receipt = dict(result='EXPANDED_WORLD_NATIVE_CONTRACTS', original_sha256=hashlib.sha256(before).hexdigest(),
    result_sha256=hashlib.sha256(path.read_bytes()).hexdigest(), added_feature_ids=added,
    total_entries=len(features), scored_families=sum(f['scoring_role']=='feature' for f in features),
    native_class_anchors_resolved=True, implementation_percentage=None)
(ROOT/'world_catalogue_expansion_receipt.json').write_text(json.dumps(receipt,indent=2)+'\n')
print(json.dumps(receipt))
