import sys, collections
sys.stdout.reconfigure(encoding="utf-8")

# ---------- recipe types + serializers ----------
TYPES = ["crafting", "smelting", "blasting", "smoking", "campfire_cooking", "stonecutting", "smithing", "brewing"]
SERIALIZERS = ["crafting_shaped", "crafting_shapeless", "crafting_dye", "crafting_imbue", "crafting_transmute",
               "crafting_decorated_pot", "crafting_special_bookcloning", "crafting_special_mapextending",
               "crafting_special_firework_rocket", "crafting_special_firework_star", "crafting_special_firework_star_fade",
               "crafting_special_bannerduplicate", "crafting_special_shielddecoration", "crafting_special_repairitem",
               "smelting", "blasting", "smoking", "campfire_cooking", "stonecutting", "smithing_transform",
               "brewing", "smithing_trim"]
o = []
o.append("// AUTO-GENERATED from RecipeType.java (8 built-in types) and RecipeSerializers.bootstrap() (22 serializers),")
o.append("// decompiled server-26.3.jar. Field order == registry ID. 26.3 dropped the old SCHEDULED /")
o.append("// SMITHING_TRANSFORM-as-type split: smithing is one type, smithing_transform a serializer only.")
o.append("")
o.append(f"pub const RECIPE_TYPES: [&str; {len(TYPES)}] = [")
for i, t in enumerate(TYPES):
    o.append(f'    "{t}", // {i}')
o.append("];")
o.append("")
o.append(f"pub const RECIPE_SERIALIZERS: [&str; {len(SERIALIZERS)}] = [")
for i, s in enumerate(SERIALIZERS):
    o.append(f'    "{s}", // {i}')
o.append("];")
open(r"D:\workspace\re_minecraft\rust_server\src\recipe_types_data.rs", "w", encoding="utf-8").write("\n".join(o) + "\n")
print("recipe types:", len(TYPES), "serializers:", len(SERIALIZERS))

# ---------- tag constants ----------
rows = [l.split("\t") for l in open(r"D:\workspace\re_minecraft\work\tag_constants_full.txt", encoding="utf-8").read().splitlines() if l.strip()]
cnt = collections.Counter(d for d, _, _ in rows)
# jar JSON counts (zipfile scan of server-26.3.jar data/minecraft/tags/)
JSON_COUNTS = {"block": 300, "item": 236, "worldgen/biome": 86, "villager_trade": 73, "entity_type": 49,
               "damage_type": 36, "enchantment": 22, "banner_pattern": 11, "fluid": 10, "game_event": 5,
               "potion": 5, "timeline": 4, "instrument": 3, "point_of_interest_type": 3, "dialog": 2,
               "painting_variant": 1, "worldgen/feature": 1, "worldgen/flat_level_generator_preset": 1,
               "worldgen/structure": 33, "worldgen/world_preset": 2}
o2 = []
o2.append("// AUTO-GENERATED from tags/*.java (decompiled server-26.3.jar): 857 TagKey constants across")
o2.append("// 20 tag registries. Row = (json_dir, tag_path). The jar holds 883 tag JSON files; constants")
o2.append("// and JSONs track closely (block 284 const / 300 json, item 219 / 236); enchantment runs the")
o2.append("// other way (29 const / 22 json — some tags are Java-only with no vanilla JSON).")
o2.append("// BlockItemTagId two-arg creates (standing_signs/signs, ceiling_hanging_signs/hanging_signs,")
o2.append("// bee_attractive/bee_food) are resolved per .block()/.item() side.")
o2.append("")
o2.append(f"pub const TAG_PATHS: [(&str, &str); {len(rows)}] = [")
for d, _c, p in rows:
    o2.append(f'    ("{d}", "{p}"),')
o2.append("];")
o2.append("")
o2.append(f"pub const TAG_JSON_COUNTS: [(&str, u32); {len(JSON_COUNTS)}] = [")
for d, c in sorted(JSON_COUNTS.items()):
    o2.append(f'    ("{d}", {c}),')
o2.append("];")
open(r"D:\workspace\re_minecraft\rust_server\src\tags_data.rs", "w", encoding="utf-8").write("\n".join(o2) + "\n")
print("tag rows:", len(rows))
