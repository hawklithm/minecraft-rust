#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Extract the 26.3 natural-mob-spawn data into rust_server/data/spawn_pack.json.

Evidence (work/FINDINGS_LEDGER.md E57):
 - 26.3 moved the biome spawn table out of the top-level `spawners` /
   `spawn_costs` keys into an *environment attribute*:
   `biome.attributes["minecraft:gameplay/natural_mob_spawns"].argument`
   = MobSpawnSettings codec `{spawns_by_category, spawn_costs}`
   (MobSpawnSettings.java L53-72; NaturalSpawner.java L111 uses
   `environmentAttributes().getValue(NATURAL_MOB_SPAWNS, pos)`).
 - Each entry is `{type, weight, count}` where count is an int (ConstantInt)
   or `{type: uniform, min_inclusive, max_inclusive}`.
 - Entity type ids come from work/entity_types_full.txt (registration order ==
   registry id); biome ids from data/biome_registry.json.

Output:
  {"biomes": [{"biome": <global id>, "name": "...",
               "spawns": {"monster": [[entity_id, weight, min, max], ...]},
               "costs": [[entity_id, energy_budget, charge], ...]}, ...],
   "count": N}
"""
import json
import os
import sys
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))
JAR = os.path.join(HERE, "server-26.3.jar")
OUT = os.path.join(HERE, "..", "rust_server", "data", "spawn_pack.json")
CATEGORIES = [
    "monster", "creature", "ambient", "axolotls",
    "underground_water_creature", "water_creature", "water_ambient", "misc",
]


def load_entities():
    ids = {}
    with open(os.path.join(HERE, "entity_types_full.txt"), encoding="utf-8") as f:
        for line in f:
            parts = line.rstrip("\n").split("\t")
            if len(parts) >= 2 and parts[0].isdigit():
                ids[parts[1]] = int(parts[0])
    return ids


def load_biome_order():
    with open(os.path.join(HERE, "..", "rust_server", "data", "biome_registry.json"), encoding="utf-8") as f:
        return json.load(f)["order"]


def count_range(count):
    if isinstance(count, int):
        return count, count
    if isinstance(count, dict):
        t = count.get("type", "")
        if t.endswith("constant"):
            v = count.get("value", count.get("min_inclusive", 0))
            return v, v
        return int(count["min_inclusive"]), int(count["max_inclusive"])
    raise ValueError(f"bad count {count!r}")


RULE_MARKERS = [
    ("checkSurfaceMonstersSpawnRules", "monster_surface"),
    ("checkAnyLightMonsterSpawnRules", "monster_any_light"),
    ("checkDrownedSpawnRules", "drowned"),
    ("checkSlimeSpawnRules", "slime"),
    ("checkMonsterSpawnRules", "monster"),
    ("checkAnimalSpawnRules", "animal"),
    ("checkSurfaceWaterAnimalSpawnRules", "water_surface"),
    ("checkSurfaceAgeableWaterCreatureSpawnRules", "water_surface"),
    ("checkBatSpawnRules", "bat"),
    ("checkAxolotlSpawnRules", "axolotl"),
    ("checkGlowSquidSpawnRules", "glow_squid"),
    ("checkTropicalFishSpawnRules", "tropical_fish"),
    ("checkMobSpawnRules", "generic"),
]
PLACEMENTS = ["ON_GROUND", "IN_WATER", "IN_LAVA", "NO_RESTRICTIONS"]


def load_placements(ents):
    """Parse the `SpawnPlacements` static block: entity -> (placement, rule).

    Each registration is `register(EntityTypes.X, SpawnPlacementTypes.P,
    Heightmap.Types.H, <predicate>);` and lambdas may span lines, so split on
    the next registration marker instead of matching parentheses.
    """
    path = os.path.join(HERE, "jadx-out", "sources", "net", "minecraft",
                        "world", "entity", "SpawnPlacements.java")
    src = open(path, encoding="utf-8").read()
    start = src.index("static {")
    body = src[start:]
    chunks = body.split("register(EntityTypes.")[1:]
    out = {}
    for ch in chunks:
        name = ch.split(",", 1)[0].strip().lower()
        placement = next((p for p in PLACEMENTS if f"SpawnPlacementTypes.{p}" in ch), None)
        rule = next((r for marker, r in RULE_MARKERS if marker in ch), "generic")
        if placement is None or name not in ents:
            continue
        out[str(ents[name])] = [placement.lower(), rule]
    return out


def main():
    ents = load_entities()
    order = load_biome_order()
    z = zipfile.ZipFile(JAR)
    biomes = []
    missing = []
    for biome_id, name in enumerate(order):
        path = f"data/minecraft/worldgen/biome/{name}.json"
        try:
            d = json.loads(z.read(path))
        except KeyError:
            missing.append(name)
            continue
        attr = d.get("attributes", {}).get("minecraft:gameplay/natural_mob_spawns")
        spawns = {c: [] for c in CATEGORIES}
        costs = []
        if attr is not None:
            arg = attr.get("argument", {})
            for cat, lst in (arg.get("spawns_by_category") or {}).items():
                if cat not in spawns:
                    raise ValueError(f"unknown category {cat} in {name}")
                for e in lst:
                    etype = e["type"].split(":")[-1]
                    if etype not in ents:
                        raise ValueError(f"unknown entity {etype} in {name}")
                    lo, hi = count_range(e.get("count", e.get("minCount", 1)))
                    spawns[cat].append([ents[etype], int(e.get("weight", 1)), lo, hi])
            for etype, cost in (arg.get("spawn_costs") or {}).items():
                short = etype.split(":")[-1]
                costs.append([ents[short], float(cost["energy_budget"]), float(cost["charge"])])
        # Drop empty categories so the pack stays small.
        spawns = {c: v for c, v in spawns.items() if v}
        biomes.append({"biome": biome_id, "name": name, "spawns": spawns, "costs": costs})
    placements = load_placements(ents)
    out = {"biomes": biomes, "placements": placements, "count": len(biomes)}
    with open(OUT, "w", encoding="utf-8", newline="\n") as f:
        json.dump(out, f, indent=1, sort_keys=True)
        f.write("\n")
    total = sum(len(v) for b in biomes for v in b["spawns"].values())
    print(f"wrote {OUT}: {len(biomes)} biomes, {total} spawn entries, {len(placements)} placements")
    for n in ("cod", "squid", "zombie", "cow", "bat", "slime", "drowned", "glow_squid"):
        print("  ", n, placements.get(str(ents[n])))
    if missing:
        print(f"WARNING: {len(missing)} biomes had no datapack JSON: {missing[:5]}...", file=sys.stderr)
    # Spot-check a few pinned rows (plains monster spider weight 100, ocean cod 10).
    for b in biomes:
        if b["name"] == "plains":
            print("plains monster:", [e for e in b["spawns"].get("monster", []) if e[0] == ents["spider"]])
        if b["name"] == "ocean":
            print("ocean water_ambient:", b["spawns"].get("water_ambient"))


if __name__ == "__main__":
    main()
