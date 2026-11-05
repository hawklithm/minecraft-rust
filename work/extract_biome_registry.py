#!/usr/bin/env python3
"""Extract the vanilla biome registry ordering (global registry ids) from the
decompiled sources, and verify it matches the biome JSONs in server-26.3.jar.

The biome registry order is *hard-coded* in `BiomeData.bootstrap` (the
`context.register(Biomes.X, ...)` call order), and each constant's identifier
lives in `Biomes.java` (`register("name")`). This means the global registry id
of every biome can be recovered straight from the decompiled sources — no
datapack registry sync required.

Output: rust_server/data/biome_registry.json
  { "order": ["the_void", "plains", ...], "count": 67 }
"""
import json
import re
import sys
import zipfile

JADX = "work/jadx-out/sources/net/minecraft/data/worldgen/biome/BiomeData.java"
BIOMES = "work/jadx-out/sources/net/minecraft/world/level/biome/Biomes.java"
JAR = "work/server-26.3.jar"
OUT = "rust_server/data/biome_registry.json"


def bootstrap_order():
    """Biomes.XXX constants in `context.register(Biomes.XXX, ...)` order."""
    src = open(JADX, encoding="utf-8").read()
    return re.findall(r"context\.register\(Biomes\.(\w+)", src)


def identifiers():
    """Biomes.XXX -> identifier string, from `XXX = register("name")`."""
    src = open(BIOMES, encoding="utf-8").read()
    return dict(re.findall(r"(\w+) = register\(\"([a-z_]+)\"\)", src))


def main():
    order = bootstrap_order()
    ident = identifiers()
    missing = [c for c in order if c not in ident]
    if missing:
        sys.exit(f"constants without identifiers: {missing}")
    names = [ident[c] for c in order]

    # Cross-check against the biome JSONs in the jar.
    z = zipfile.ZipFile(JAR)
    jar_biomes = {
        n.split("/")[-1][:-5]
        for n in z.namelist()
        if n.startswith("data/minecraft/worldgen/biome/") and n.endswith(".json")
    }
    extra_in_registry = [n for n in names if n not in jar_biomes]
    missing_from_registry = [n for n in jar_biomes if n not in names]
    print(f"bootstrap registers   : {len(order)}")
    print(f"jar biome JSONs       : {len(jar_biomes)}")
    print(f"registry-not-in-jar   : {extra_in_registry}")
    print(f"jar-not-in-registry   : {missing_from_registry}")
    if extra_in_registry or missing_from_registry:
        sys.exit("registry order and jar biome set disagree")

    # Print the full registry so the real ids can be read (hand-computed
    # indices are error-prone).
    for i, n in enumerate(names):
        print(f"  id {i:2d} = minecraft:{n}")

    with open(OUT, "w", encoding="utf-8") as f:
        json.dump({"order": names, "count": len(names)}, f, indent=1)
    print(f"wrote {OUT}: {len(names)} biomes")


if __name__ == "__main__":
    main()
