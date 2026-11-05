import re, sys
sys.stdout.reconfigure(encoding="utf-8")

# ---------- mob effects ----------
eff = [l.split("\t") for l in open(r"D:\workspace\re_minecraft\work\mob_effects_full.txt", encoding="utf-8").read().splitlines() if l.strip()]
CAT = {"BENEFICIAL": 0, "HARMFUL": 1, "NEUTRAL": 2}
OP = {"ADD_VALUE": 0, "ADD_MULTIPLIED_BASE": 1, "ADD_MULTIPLIED_TOTAL": 2}
out = []
out.append("// AUTO-GENERATED from MobEffects.java (decompiled server-26.3.jar).")
out.append("// Field order == built-in mob-effect registry ID (speed=0 ... breath_of_the_nautilus=39).")
out.append("// category: 0=BENEFICIAL 1=HARMFUL 2=NEUTRAL (MobEffectCategory.java ordinal).")
out.append("// Optional modifier: (Attributes.X, \"effect.<name>\", value, op 0=ADD_VALUE 1=ADD_MULTIPLIED_BASE 2=ADD_MULTIPLIED_TOTAL).")
out.append(f"pub const MOB_EFFECT_DATA: [(&str, u8, u32, Option<(&str, &str, f32, u8)>); {len(eff)}] = [")
for i, p, c, col, mods in eff:
    if mods:
        a, n, v, o = mods.split("|")
        row = f'Some(("{a}", "{n}", {v}, {OP[o]}))'
    else:
        row = "None"
    out.append(f'    ("{p}", {CAT[c]}, {col}, {row}),')
out.append("];")
open(r"D:\workspace\re_minecraft\rust_server\src\mob_effects_data.rs", "w", encoding="utf-8").write("\n".join(out) + "\n")
print("effects:", len(eff))

# ---------- enchantments ----------
enc = [l.split("\t") for l in open(r"D:\workspace\re_minecraft\work\enchantments_full.txt", encoding="utf-8").read().splitlines() if l.strip()]
GROUP = {"ANY": 0, "MAINHAND": 1, "OFFHAND": 2, "HAND": 3, "FEET": 4, "LEGS": 5, "CHEST": 6, "HEAD": 7, "ARMOR": 8}
o2 = []
o2.append("// AUTO-GENERATED from Enchantments.java bootstrap (decompiled server-26.3.jar).")
o2.append("// Field order == register(context, ...) call order == data-registry order (protection=0 ... vanishing_curse=42).")
o2.append("// Row: (path, supported_item_tags, exclusive_tags, weight, maxLevel, (kind,base,per) minCost, (kind,base,per) maxCost, anvilCost, slotMask, cursed)")
o2.append("// cost kind: 0=constantCost(base)  1=dynamicCost(base, perLevel)  [base at level 1, +perLevel per further level]")
o2.append("// slotMask bits == EquipmentSlotGroup ordinals (ANY=0 MAINHAND=1 OFFHAND=2 HAND=3 FEET=4 LEGS=5 CHEST=6 HEAD=7 ARMOR=8)")
o2.append(f"pub const ENCHANTMENT_DATA: [(&str, &str, &str, u16, u8, (u8, u16, u16), (u8, u16, u16), u8, u8, u8); {len(enc)}] = [")
for i, path, tags, w, ml, c1, c2, anvil, slots, ex, cur in enc:
    def cost(s):
        k, rest = s.split(":", 1)
        b, p = rest.split(",")
        return (0, int(b), 0) if k == "const" else (1, int(b), int(p))
    k1, b1, p1 = cost(c1)
    k2, b2, p2 = cost(c2)
    mask = 0
    if slots:
        for s in slots.split("+"):
            mask |= 1 << GROUP[s]
    o2.append(f'    ("{path}", "{tags}", "{ex or "-"}", {w}, {ml}, ({k1}, {b1}, {p1}), ({k2}, {b2}, {p2}), {anvil}, {mask}, {1 if cur == "1" else 0}),')
o2.append("];")
open(r"D:\workspace\re_minecraft\rust_server\src\enchantments_data.rs", "w", encoding="utf-8").write("\n".join(o2) + "\n")
print("enchantments:", len(enc))

# ---------- built-in loot tables ----------
L = open(r"D:\workspace\re_minecraft\work\jadx-out\sources\net\minecraft\world\level\storage\loot\BuiltInLootTables.java", encoding="utf-8").read()
locs = [m for m in re.findall(r'register\("([^"]+)"\)', L)]
dyes = ["white","orange","magenta","light_blue","yellow","lime","pink","gray","light_gray","cyan","purple","blue","brown","green","red","black"]
all_locs = sorted(set(locs) | {f"entities/sheep/{d}" for d in dyes} | {f"shearing/sheep/{d}" for d in dyes})
o3 = []
o3.append("// AUTO-GENERATED from BuiltInLootTables.java (decompiled server-26.3.jar).")
o3.append("// Built-in loot tables are a location SET (HashSet, no registry IDs) — data-driven,")
o3.append("// used for vanilla-data validation. 153 locations (121 literals + 16 sheep + 16 dyed-sheep).")
o3.append(f"pub const BUILTIN_LOOT_TABLES: [&str; {len(all_locs)}] = [")
for l in all_locs:
    o3.append(f'    "{l}",')
o3.append("];")
o3.append("")
o3.append("/// data/minecraft/loot_table/<dir> file counts inside the embedded server-26.3.jar")
o3.append("/// (zipfile scan). The old `item/` prefix is GONE in 26.3 — block and item drops both")
o3.append("/// live under `blocks/` (1202 tables). Root (\"\" = loot_table root) holds 1 table.")
o3.append("pub const JAR_LOOT_TABLE_DIR_COUNTS: [(&str, u32); 17] = [")
for d, c in [("", 1), ("archaeology", 7), ("barrels", 2), ("blocks", 1202), ("brush", 2), ("carve", 2), ("charged_creeper", 7), ("chests", 61), ("dispensers", 5), ("entities", 111), ("equipment", 4), ("gameplay", 29), ("harvest", 4), ("pots", 3), ("shearing", 25), ("spawners", 9), ("till", 2)]:
    o3.append(f'    ("{d}", {c}),')
o3.append("];")
open(r"D:\workspace\re_minecraft\rust_server\src\builtin_loot_tables_data.rs", "w", encoding="utf-8").write("\n".join(o3) + "\n")
print("builtin loot locations:", len(all_locs))
