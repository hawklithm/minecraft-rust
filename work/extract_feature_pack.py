"""Extract a compact, evidence-backed feature-pass datapack from server-26.3.jar.

Evidence (26.3 decompiled sources / jar data):
  - ChunkGenerator.applyBiomeDecoration L308-400: decorationSeed =
    WorldgenRandom.setDecorationSeed(levelSeed, chunkOriginX, chunkOriginZ);
    each feature gets setFeatureSeed(decorationSeed, globalIndex, stepIndex).
  - WorldgenRandom L50-64: xScale=nextLong()|1, zScale=nextLong()|1,
    result = (chunkX*xScale + chunkZ*zScale) ^ seed; featureSeed = seed + index + 10000*step.
  - OreFeature.doPlace L68-140: ellipsoid vein from `size` spheres.
  - placed_feature/*.json: count / in_square / height_range / biome modifiers.
  - feature/ore_*.json: size, discard_chance_on_air_exposure, targets.
  - feature/oak.json + placed_feature/trees_plains.json: tree shape / count.
  - structure/igloo/bottom.nbt: real StructureTemplate (gzip-compressed NBT),
    including block-entity `nbt` tags — used verbatim by structure_template.rs.

Output: rust_server/data/feature_pack.json (a generated *data resource*, compiled
into the binary with include_str!, like density_pack.json).
"""
import base64
import gzip
import json
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
JAR = ROOT / "work" / "server-26.3.jar"
OUT = ROOT / "rust_server" / "data" / "feature_pack.json"
MIN_Y, MAX_Y = -64, 320

ORE_PLACED = [
    "ore_coal_upper", "ore_coal_lower", "ore_iron_upper", "ore_iron_middle",
    "ore_iron_small", "ore_gold", "ore_gold_lower", "ore_redstone",
    "ore_redstone_lower", "ore_diamond", "ore_diamond_large",
    "ore_lapis", "ore_copper", "ore_copper_large", "ore_emerald",
]

IGLOO_STRUCTURES = (
    "top", "middle", "bottom",
)


def read_json(z, path):
    return json.loads(z.read(path))


def anchor(v):
    """VerticalAnchor -> absolute y (clamped to the overworld)."""
    if "absolute" in v:
        y = int(v["absolute"])
    elif "above_bottom" in v:
        y = MIN_Y + int(v["above_bottom"])
    elif "below_top" in v:
        y = MAX_Y - int(v["below_top"])
    else:
        raise ValueError(f"unknown vertical anchor {v}")
    return max(MIN_Y, min(MAX_Y - 1, y))


def count_value(c):
    if isinstance(c, int):
        return c
    if isinstance(c, dict):
        if "distribution" in c:  # weighted_list: use the maximum-data entry
            return max(int(e["data"]) for e in c["distribution"])
        if "max_inclusive" in c:  # uniform / biased int provider
            return int(c["max_inclusive"])
        if "value" in c:
            return int(c["value"])
    raise ValueError(f"unsupported count {c}")


def ore_rules(z):
    out = []
    for name in ORE_PLACED:
        placed = read_json(z, f"data/minecraft/worldgen/placed_feature/{name}.json")
        feature_key = placed["feature"].split(":", 1)[-1]
        cfg = read_json(z, f"data/minecraft/worldgen/feature/{feature_key}.json")
        if cfg.get("type") != "minecraft:ore":
            raise ValueError(f"{feature_key} is not an ore feature")
        count, min_y, max_y = None, MIN_Y, MAX_Y - 1
        height_type, plateau = "uniform", 0
        for mod in placed["placement"]:
            t = mod["type"]
            if t == "minecraft:count":
                count = count_value(mod["count"])
            elif t == "minecraft:height_range":
                h = mod["height"]
                lo, hi = h["min_inclusive"], h["max_inclusive"]
                min_y, max_y = anchor(lo), anchor(hi)
                height_type = h["type"].split(":", 1)[-1]
                plateau = int(h.get("plateau", 0))
        if count is None:
            # e.g. ore_diamond_large uses a rarity filter instead of count.
            continue
        states = [t["state"].split(":", 1)[-1] for t in cfg["targets"]]
        normal = next((s for s in states if not s.startswith("deepslate_")), states[0])
        deep = next((s for s in states if s.startswith("deepslate_")), normal)
        out.append({
            "name": name,
            "count": count,
            "min_y": min_y,
            "max_y": max_y,
            "height_type": height_type,
            "plateau": plateau,
            "size": int(cfg["size"]),
            "discard_chance": float(cfg.get("discard_chance_on_air_exposure", 0.0)),
            "block": normal,
            "deepslate_block": deep,
        })
    return out


def tree_rule(z):
    placed = read_json(z, "data/minecraft/worldgen/placed_feature/trees_plains.json")
    oak = read_json(z, "data/minecraft/worldgen/feature/oak.json")
    weights = []
    for mod in placed["placement"]:
        if mod["type"] == "minecraft:count":
            weights = [
                {"data": int(e["data"]), "weight": int(e["weight"])}
                for e in mod["count"]["distribution"]
            ]
    return {
        "placed_feature": "trees_plains",
        "configured_feature": "oak",
        "count_weights": weights,
        "trunk_block": oak["trunk_provider"]["id"].split(":", 1)[-1],
        "base_height": int(oak["trunk_placer"]["base_height"]),
        "height_rand_a": int(oak["trunk_placer"]["height_rand_a"]),
        "foliage_block": oak["foliage_provider"]["id"].split(":", 1)[-1],
        "foliage_radius": int(oak["foliage_placer"]["radius"]),
        "foliage_height": int(oak["foliage_placer"]["height"]),
    }


def main():
    z = zipfile.ZipFile(JAR)
    igloo_templates = {}
    for piece in IGLOO_STRUCTURES:
        path = f"data/minecraft/structure/igloo/{piece}.nbt"
        raw = z.read(path)
        nbt = gzip.decompress(raw)
        igloo_templates[piece] = {
            "name": path.split("/structure/")[-1],
            "compressed_bytes": len(raw),
            "nbt_bytes": len(nbt),
            "nbt_base64": base64.b64encode(nbt).decode("ascii"),
        }
    bottom = igloo_templates["bottom"]
    pack = {
        "jar": "server-26.3.jar",
        "ores": ore_rules(z),
        "tree": tree_rule(z),
        "structure": bottom,  # compatibility alias for existing consumers
        "igloo_templates": list(igloo_templates.values()),
    }
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(json.dumps(pack, separators=(",", ":")), encoding="utf-8")
    print(f"wrote {OUT} ({OUT.stat().st_size} bytes)")
    print(f"ores={len(pack['ores'])} tree_weights={pack['tree']['count_weights']}")
    print("igloo template nbt bytes=" + repr({k: v["nbt_bytes"] for k, v in igloo_templates.items()}))
    for r in pack["ores"][:4]:
        print("  ", r)


if __name__ == "__main__":
    main()
