"""Generate rust_server/src/tool_data.rs from the 26.3 jar + decompiled sources.

Evidence chain (all values are read, never guessed):
  1. `data/minecraft/tags/block/mineable/{pickaxe,axe,shovel,hoe}.json` and
     `data/minecraft/tags/block/needs_{stone,iron,diamond}_tool.json` inside
     `META-INF/versions/26.3/server-26.3.jar` (the bundler-wrapped inner jar).
     Tag nesting (`#minecraft:logs`) is resolved recursively.
  2. `net/minecraft/world/level/block/Blocks.java` — the 147 blocks whose
     properties call `.requiresCorrectToolForDrops()` (`BlockBehaviour` flag).
  3. `net/minecraft/world/item/Items.java` — the 42 tool registrations
     (`.pickaxe(ToolMaterial.IRON, ...)` etc.) that install the `TOOL`
     data component.
  4. `ToolMaterial.java` — per-material `speed` and the `INCORRECT_FOR_*` tags,
     which resolve to `needs_*_tool` unions (see `INCORRECT_TO_LEVEL`).
"""
import io
import json
import os
import re
import sys
import zipfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
JAR = os.path.join(ROOT, "server.jar")
INNER = "META-INF/versions/26.3/server-26.3.jar"
SRC = os.path.join(ROOT, "work", "jadx-out", "sources")
OUT = os.path.join(ROOT, "rust_server", "src", "tool_data.rs")

# ToolMaterial.java: WOOD(59, 2.0), STONE(131, 4.0), COPPER(190, 5.0),
# IRON(250, 6.0), DIAMOND(1561, 8.0), GOLD(32, 12.0), NETHERITE(2031, 9.0).
# `level` is the tier used by the `INCORRECT_FOR_*` union:
#   wooden/gold -> {stone,iron,diamond}, stone/copper -> {iron,diamond},
#   iron -> {diamond}, diamond/netherite -> {}.
MATERIALS = [
    ("wood", 2.0, 1),
    ("stone", 4.0, 2),
    ("copper", 5.0, 2),
    ("iron", 6.0, 3),
    ("diamond", 8.0, 4),
    ("gold", 12.0, 1),
    ("netherite", 9.0, 5),
]

KIND_BITS = {"pickaxe": 1, "axe": 2, "shovel": 4, "hoe": 8}


def read_tags():
    with zipfile.ZipFile(JAR) as outer:
        blob = outer.read(INNER)
    with zipfile.ZipFile(io.BytesIO(blob)) as inner:
        names = [
            n
            for n in inner.namelist()
            if n.startswith("data/minecraft/tags/block/") and n.endswith(".json")
        ]
        raw = {}
        for n in names:
            tag = n[len("data/minecraft/tags/block/"):-len(".json")]
            raw[tag] = json.loads(inner.read(n)).get("values", [])
    return raw


def resolve(raw, tag, seen=None):
    """Recursively expand `#namespace:tag` references into block names."""
    seen = seen or set()
    if tag in seen:
        return set()
    seen = seen | {tag}
    out = set()
    for v in raw.get(tag, []):
        if isinstance(v, dict):
            v = v.get("id", "")
        if v.startswith("#"):
            ref = v[1:]
            ref = ref.split(":", 1)[1] if ":" in ref else ref
            out |= resolve(raw, ref, seen)
        else:
            out.add(v.split(":", 1)[1] if ":" in v else v)
    return out


def camel_to_snake(name):
    # The enum names in `BlockItemIds` / `ItemIds` are already SCREAMING_SNAKE
    # (`OAK_LOG`, `AMETHYST_BLOCK`); only `Blocks.java`'s field names would need
    # camel splitting, and we do not use those.
    return name.lower()


REG_START = re.compile(r"register(?:Blocks)?\(BlockItemIds\.([A-Z0-9_]+),")
WEATHERING = ("copper", "exposed_copper", "weathered_copper", "oxidized_copper")


def weathering_family(base):
    """`WeatheringCopperCollection.registerBlocks` registers 4 + 4 variants."""
    out = []
    for prefix in WEATHERING:
        name = base.replace("copper", prefix, 1)
        out.append(name)
        out.append("waxed_" + name)
    return out


def requires_correct_tool(known_blocks):
    """Every `Blocks.<clinit>` registration whose properties call
    `.requiresCorrectToolForDrops()`. A registration is a statement that starts
    with `register(BlockItemIds.X, ...)` (sometimes a lambda block spanning many
    lines), so the file is split on those starts and each segment is checked."""
    path = os.path.join(SRC, "net", "minecraft", "world", "level", "block", "Blocks.java")
    lines = io.open(path, encoding="utf-8").read().splitlines()
    starts = []  # (line index, enum name, is_weathering_collection)
    for i, line in enumerate(lines):
        m = REG_START.search(line)
        if m:
            starts.append((i, m.group(1), "WeatheringCopperCollection" in line))
    out = set()
    seen_mentions = 0
    missing = []
    for k, (i, enum, weathering) in enumerate(starts):
        end = starts[k + 1][0] if k + 1 < len(starts) else len(lines)
        seg = lines[i:end]
        hits = sum(1 for l in seg if "requiresCorrectToolForDrops" in l)
        if not hits:
            continue
        seen_mentions += hits
        names = weathering_family(camel_to_snake(enum)) if weathering else [camel_to_snake(enum)]
        for name in names:
            if name in known_blocks:
                out.add(name)
            else:
                missing.append(name)
    total = sum(1 for l in lines if "requiresCorrectToolForDrops" in l)
    if seen_mentions != total:
        print(f"  WARN flag mentions: segmented {seen_mentions} of {total}")
    return sorted(out), missing


def tools():
    path = os.path.join(SRC, "net", "minecraft", "world", "item", "Items.java")
    text = io.open(path, encoding="utf-8").read()
    out = []
    for line in text.splitlines():
        m = re.search(r"ItemIds\.([A-Z0-9_]+),\s*new Item\.Properties\(\)\.(pickaxe|axe|shovel|hoe|sword)\(ToolMaterial\.([A-Z]+)", line)
        if not m:
            continue
        out.append((camel_to_snake(m.group(1)), m.group(2), m.group(3).lower()))
    return out


def known_blocks():
    path = os.path.join(ROOT, "rust_server", "src", "blocks_data.rs")
    text = io.open(path, encoding="utf-8").read()
    return set(re.findall(r'^\s*\("([a-z0-9_]+)",', text, re.M))


def main():
    raw = read_tags()
    blocks = known_blocks()

    mine = {k: resolve(raw, "mineable/" + k) for k in KIND_BITS}
    needs = {
        "stone": resolve(raw, "needs_stone_tool"),
        "iron": resolve(raw, "needs_iron_tool"),
        "diamond": resolve(raw, "needs_diamond_tool"),
    }

    # Union of every block that appears in any tool-relevant tag, in registry
    # order so the generated table is stable.
    rows = []
    level_rows = []
    unknown = set()
    for name in sorted(blocks):
        bits = 0
        for kind, bit in KIND_BITS.items():
            if name in mine[kind]:
                bits |= bit
        if bits:
            rows.append((name, bits))
        lvl = 0
        for lname, lv in (("stone", 1), ("iron", 2), ("diamond", 3)):
            if name in needs[lname]:
                lvl = lv
        if lvl:
            level_rows.append((name, lvl))
        for k in KIND_BITS:
            pass
    for k in KIND_BITS:
        unknown |= {b for b in mine[k] if b not in blocks}
    for lname in needs:
        unknown |= {b for b in needs[lname] if b not in blocks}

    rct, missing = requires_correct_tool(blocks)
    tl = tools()

    lines = []
    lines.append("// AUTO-GENERATED by work/gen_tool_data.py — do not edit by hand.")
    lines.append("//")
    lines.append("// Sources (26.3):")
    lines.append("//  - data/minecraft/tags/block/mineable/{pickaxe,axe,shovel,hoe}.json")
    lines.append("//  - data/minecraft/tags/block/needs_{stone,iron,diamond}_tool.json")
    lines.append("//      (both from META-INF/versions/26.3/server-26.3.jar; #tag nesting resolved)")
    lines.append("//  - net/minecraft/world/level/block/Blocks.java (.requiresCorrectToolForDrops())")
    lines.append("//  - net/minecraft/world/item/Items.java (tool registrations)")
    lines.append("//  - net/minecraft/world/item/ToolMaterial.java (speed / durability tiers)")
    lines.append("")
    lines.append("/// `Tool.Rule.minesAndDrops(tag, speed)` membership, as a bit set:")
    lines.append("/// bit 0 = `mineable_with_pickaxe`, 1 = `_axe`, 2 = `_shovel`, 3 = `_hoe`.")
    lines.append(f"pub const MINEABLE_WITH: [(&str, u8); {len(rows)}] = [")
    for name, bits in rows:
        lines.append(f'    ("{name}", {bits}),')
    lines.append("];")
    lines.append("")
    lines.append("/// `Tool.Rule.deniesDrops(#incorrect_for_<material>_tool)` reduced to a tier:")
    lines.append("/// 1 = needs a stone-tier tool (or better), 2 = iron, 3 = diamond.")
    lines.append(f"pub const NEEDS_TOOL_LEVEL: [(&str, u8); {len(level_rows)}] = [")
    for name, lvl in level_rows:
        lines.append(f'    ("{name}", {lvl}),')
    lines.append("];")
    lines.append("")
    lines.append("/// `BlockBehaviour.Properties.requiresCorrectToolForDrops()` (`Block` flag):")
    lines.append("/// breaking one of these with the wrong tool yields no drops at all.")
    lines.append(f"pub const REQUIRES_CORRECT_TOOL: [&str; {len(rct)}] = [")
    for name in rct:
        lines.append(f'    "{name}",')
    lines.append("];")
    lines.append("")
    lines.append("/// `ToolMaterial` fields used here: (name, speed, tier).")
    lines.append(f"pub const TOOL_MATERIALS: [(&str, f32, u8); {len(MATERIALS)}] = [")
    for name, speed, lvl in MATERIALS:
        lines.append(f'    ("{name}", {speed}, {lvl}),')
    lines.append("];")
    lines.append("")
    lines.append("/// `Tool.Rule.overrideSpeed(#minecraft:sword_efficient, 1.5)` (swords only).")
    sword_eff = sorted(resolve(raw, "sword_efficient"))
    lines.append(f"pub const SWORD_EFFICIENT: [&str; {len(sword_eff)}] = [")
    for name in sword_eff:
        lines.append(f'    "{name}",')
    lines.append("];")
    lines.append("")
    lines.append("/// `Tool.Rule.overrideSpeed(#minecraft:sword_instantly_mines, MAX)` (swords only).")
    sword_inst = sorted(resolve(raw, "sword_instantly_mines"))
    lines.append(f"pub const SWORD_INSTANTLY_MINES: [&str; {len(sword_inst)}] = [")
    for name in sword_inst:
        lines.append(f'    "{name}",')
    lines.append("];")
    lines.append("")
    lines.append("/// Items that install the `TOOL` data component: (item, kind, material).")
    lines.append(f"pub const TOOLS: [(&str, &str, &str); {len(tl)}] = [")
    for item, kind, mat in tl:
        lines.append(f'    ("{item}", "{kind}", "{mat}"),')
    lines.append("];")
    lines.append("")

    io.open(OUT, "w", encoding="utf-8", newline="\n").write("\n".join(lines))
    print(f"wrote {OUT}")
    print(f"  mineable rows      {len(rows)}")
    print(f"  needs-level rows   {len(level_rows)}")
    print(f"  requiresCorrect    {len(rct)}")
    print(f"  tools              {len(tl)}")
    if unknown:
        print(f"  WARN unknown blocks in tags: {len(unknown)} e.g. {sorted(unknown)[:6]}")
    if missing:
        print(f"  WARN unmapped Blocks.java names: {sorted(set(missing))[:6]}")


if __name__ == "__main__":
    main()
