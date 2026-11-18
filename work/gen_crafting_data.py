"""Generate rust_server/src/crafting_data.rs from server-26.3.jar.

Sources (all 26.3 vanilla data, no hand-written recipes):
  data/minecraft/recipe/*.json          shaped / shapeless crafting recipes
  data/minecraft/tags/item/*.json       ingredient tags (recursively expanded)
  rust_server/src/items_data.rs         item registry id (registration order)

Output is a compact static table: every distinct "ingredient candidate set"
is interned into CELL_SETS, recipes reference them by u16 index.
"""

import json
import os
import re
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
JAR = os.path.join(ROOT, "work", "server-26.3.jar")
OUT = os.path.join(ROOT, "rust_server", "src", "crafting_data.rs")


def item_ids():
    src = open(os.path.join(ROOT, "rust_server", "src", "items_data.rs"), encoding="utf-8").read()
    names = re.findall(r'^\s*\("([a-z0-9_]+)",', src, re.M)
    return {name: i for i, name in enumerate(names)}


def main():
    ids = item_ids()
    z = zipfile.ZipFile(JAR)

    # ---------------------------------------------------------------- tags --
    raw_tags = {}
    for n in z.namelist():
        if n.startswith("data/minecraft/tags/item/") and n.endswith(".json"):
            tag = "minecraft:" + n.rsplit("/", 1)[1][:-5]
            raw_tags[tag] = json.loads(z.read(n)).get("values", [])

    def expand_tag(tag, seen=None):
        seen = seen or set()
        if tag in seen:
            return []
        seen = seen | {tag}
        out = []
        for entry in raw_tags.get(tag, []):
            if isinstance(entry, str):
                if entry.startswith("#"):
                    out.extend(expand_tag(entry[1:], seen))
                else:
                    out.append(entry)
            elif isinstance(entry, dict) and "id" in entry:
                out.append(entry["id"])
        return out

    # ------------------------------------------------------------ recipes --
    shaped, shapeless, cooking = [], [], []
    skipped = 0
    COOKING_KINDS = {
        "minecraft:smelting": 0,
        "minecraft:blasting": 1,
        "minecraft:smoking": 2,
        "minecraft:campfire_cooking": 3,
    }
    for n in sorted(z.namelist()):
        if not (n.startswith("data/minecraft/recipe/") and n.endswith(".json")):
            continue
        d = json.loads(z.read(n))
        typ = d.get("type")
        if typ not in ("minecraft:crafting_shaped", "minecraft:crafting_shapeless")                 and typ not in COOKING_KINDS:
            continue
        result = d.get("result")
        if not isinstance(result, dict) or "id" not in result:
            skipped += 1
            continue
        rid = result["id"].split(":")[-1]
        if rid not in ids:
            skipped += 1
            continue
        count = int(result.get("count", 1))

        if typ in COOKING_KINDS:
            group = candidates(d.get("ingredient", []))
            if not group:
                skipped += 1
                continue
            cooking.append((
                COOKING_KINDS[typ], group, ids[rid], count,
                int(d.get("cookingtime", 200)), float(d.get("experience", 0.0)),
                "minecraft:" + n.rsplit("/", 1)[-1][:-len(".json")],
            ))
            continue

        def candidates(entry):
            """Always return a sorted list of item registry ids."""
            if isinstance(entry, list):
                out = []
                for e in entry:
                    for i in candidates(e):
                        if i not in out:
                            out.append(i)
                return sorted(out)
            if isinstance(entry, dict):
                return candidates(entry.get("item", entry.get("tag", entry.get("id", ""))))
            if not isinstance(entry, str):
                return []
            items = expand_tag(entry[1:]) if entry.startswith("#") else [entry]
            out = []
            for it in items:
                if not isinstance(it, str):
                    continue
                name = it.split(":")[-1]
                if name in ids and ids[name] not in out:
                    out.append(ids[name])
            return sorted(out)

        if typ == "minecraft:crafting_shaped":
            pattern = d.get("pattern", [])
            key = d.get("key", {})
            if not pattern or not key:
                skipped += 1
                continue
            width = max(len(row) for row in pattern)
            cells = []
            valid = True
            for row in pattern:
                for ch in row:
                    if ch == " ":
                        cells.append(None)
                    else:
                        c = candidates(key.get(ch, []))
                        if not c:
                            valid = False
                        cells.append(c or None)
                for _ in range(width - len(row)):
                    cells.append(None)
            if not valid:
                skipped += 1
                continue
            shaped.append((width, len(pattern), cells, ids[rid], count))
        else:
            ingredients = d.get("ingredients", [])
            groups = [candidates(i) for i in ingredients]
            if not groups or any(not g for g in groups):
                skipped += 1
                continue
            shapeless.append((groups, ids[rid], count))

    # ------------------------------------------------------- intern sets ---
    sets = {}
    order = []

    def intern(group):
        t = tuple(group)
        if t not in sets:
            sets[t] = len(order)
            order.append(t)
        return sets[t]

    shaped_rows = []
    for width, height, cells, rid, count in shaped:
        row = [0xFFFF if c is None else intern(c) for c in cells]
        shaped_rows.append((width, height, row, rid, count))
    shapeless_rows = []
    for groups, rid, count in shapeless:
        shapeless_rows.append(([intern(g) for g in groups], rid, count))
    cooking_rows = []
    for kind, group, rid, count, time, xp, recipe_id in cooking:
        cooking_rows.append((kind, intern(group), rid, count, time, xp, recipe_id))

    # -------------------------------------------------------------- emit ---
    lines = [
        "// AUTO-GENERATED by work/gen_crafting_data.py from work/server-26.3.jar.",
        "// Source: data/minecraft/recipe/*.json (shaped + shapeless) and",
        "// data/minecraft/tags/item/*.json. Item ids follow items_data.rs.",
        "// Do not edit by hand.",
        "",
        "/// Distinct ingredient candidate sets (item registry ids).",
        "pub static CELL_SETS: &[&[u32]] = &[",
    ]
    for group in order:
        lines.append("    &[%s]," % ", ".join(str(x) for x in group))
    lines += ["];", "", "/// `minecraft:crafting_shaped` recipes.", "#[derive(Debug, Clone, Copy)]",
              "pub struct ShapedRecipe {",
              "    pub width: u8,",
              "    pub height: u8,",
              "    /// Row-major `width * height` cells; `0xFFFF` = empty.",
              "    pub cells: &'static [u16],",
              "    pub result: u32,",
              "    pub count: u32,",
              "}",
              "pub static SHAPED: &[ShapedRecipe] = &["]
    for width, height, row, rid, count in shaped_rows:
        lines.append("    ShapedRecipe { width: %d, height: %d, cells: &[%s], result: %d, count: %d },"
                     % (width, height, ", ".join(str(x) for x in row), rid, count))
    lines += ["];", "", "/// `minecraft:crafting_shapeless` recipes.",
              "#[derive(Debug, Clone, Copy)]", "pub struct ShapelessRecipe {",
              "    pub ingredients: &'static [u16],", "    pub result: u32,",
              "    pub count: u32,", "}", "pub static SHAPELESS: &[ShapelessRecipe] = &["]
    for groups, rid, count in shapeless_rows:
        lines.append("    ShapelessRecipe { ingredients: &[%s], result: %d, count: %d },"
                     % (", ".join(str(x) for x in groups), rid, count))
    lines += ["];", "",
              "/// `minecraft:smelting` / `blasting` / `smoking` / `campfire_cooking`.",
              "#[derive(Debug, Clone, Copy)]", "pub struct CookingRecipe {",
              "    pub kind: u8,", "    pub ingredient: u16,",
              "    pub result: u32,", "    pub count: u32,",
              "    pub cooking_time: u32,", "    pub experience: f32,",
              "    /// Registry id from the recipe file name, used by",
              "    /// `AbstractFurnaceBlockEntity#RecipesUsed`.", "    pub id: &'static str,", "}",
              "pub static COOKING: &[CookingRecipe] = &["]
    for kind, group, rid, count, time, xp, recipe_id in cooking_rows:
        lines.append("    CookingRecipe { kind: %d, ingredient: %d, result: %d, count: %d, cooking_time: %d, experience: %s, id: %s },"
                     % (kind, group, rid, count, time, repr(xp), json.dumps(recipe_id)))
    lines += ["];", "",
              "/// `CookingFuel` 组件的有界子集（26.3 把燃料值做成 datapack 组件，",
              "/// 这里取原版常见值；(item_id, burn_ticks)）。",
              "pub static FUELS: &[(u32, u32)] = &["]
    FUELS = {
        "coal": 1600, "charcoal": 1600, "oak_planks": 300, "spruce_planks": 300,
        "oak_log": 300, "stick": 100, "blaze_rod": 2400, "lava_bucket": 20000,
        "dried_kelp_block": 4000, "bamboo": 50,
    }
    for name, ticks in FUELS.items():
        if name in ids:
            lines.append("    (%d, %d), // %s" % (ids[name], ticks, name))
    lines += ["];", ""]
    open(OUT, "w", encoding="utf-8").write("\n".join(lines))
    print("shaped=%d shapeless=%d cooking=%d cell_sets=%d skipped=%d -> %s"
          % (len(shaped), len(shapeless), len(cooking), len(order), skipped, OUT))


if __name__ == "__main__":
    main()
