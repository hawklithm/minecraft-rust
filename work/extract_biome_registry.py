#!/usr/bin/env python3
"""Extract Minecraft 26.3 biome registry wire IDs and verify the biome set.

`BiomeData.bootstrap` supplies the 67 biome keys. It is not the wire ID order:
the official server's synchronized `minecraft:worldgen/biome` registry (captured
from `RegistrySynchronization.packRegistry` / `ClientboundRegistryDataPacket`)
is lexicographically ordered in 26.3. See
`work/alignment/evidence/A03/biome_registry_wire_26_3.json`.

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
    names = sorted(ident[c] for c in order)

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

    # Match the official 26.3 synchronized registry list order, not bootstrap
    # registration order. The wire biome palette indexes this client registry.
    for i, n in enumerate(names):
        print(f"  id {i:2d} = minecraft:{n}")

    with open(OUT, "w", encoding="utf-8") as f:
        json.dump({"order": names, "count": len(names)}, f, indent=1)
    print(f"wrote {OUT}: {len(names)} biomes")


if __name__ == "__main__":
    main()
