#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""从反编译源码提取 26.3 完整物品注册表（顺序 = item registry ID）。

产物: work/item_registry_full.txt  (index, item_id, block_id 或 "-", stack_size, max_damage)
复用 extract_blocks.py 的字段深度扫描与集合顺序常量。
"""
import os, re, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import extract_blocks as eb

SRC = "jadx-out/sources/net/minecraft"
ITEMS  = f"{SRC}/world/item/Items.java"
IIDS   = f"{SRC}/references/ItemIds.java"
BIIDS  = f"{SRC}/references/BlockItemIds.java"
ETYPES = f"{SRC}/world/entity/EntityTypeIds.java"
SONGS  = f"{SRC}/world/item/JukeboxSongs.java"

def read(p): return open(p, encoding="utf-8").read()

def parse_etype_paths():
    d = {}
    for m in re.finditer(r'ResourceKey<EntityType<\?>>\s+([A-Z][A-Z0-9_]*)\s*=\s*create\("([^"]+)"\)', read(ETYPES)):
        d[m.group(1)] = m.group(2)
    return d

def parse_song_paths():
    d = {}
    txt = read(SONGS)
    for m in re.finditer(r'ResourceKey<JukeboxSong>\s+([A-Z][A-Z0-9_]*)\s*=\s*create\("([^"]+)"\)', txt):
        d[m.group(1)] = m.group(2)
    for m in re.finditer(r'ResourceKey<JukeboxSong>\s+([A-Z][A-Z0-9_]*)\s*=\s*create\(StructureTemplate\.BLOCKS_TAG\)', txt):
        d[m.group(1)] = "blocks"
    return d

def parse_item_ids():
    """ItemIds 常量 -> item 名"""
    d = {}
    etypes = parse_etype_paths()
    songs = parse_song_paths()
    txt = read(IIDS)
    for m in re.finditer(r'ResourceKey<Item>\s+([A-Z][A-Z0-9_]*)\s*=\s*create\("([^"]+)"\)', txt):
        d[m.group(1)] = m.group(2)
    for m in re.finditer(r'ResourceKey<Item>\s+([A-Z][A-Z0-9_]*)\s*=\s*createSpawnEgg\(EntityTypeIds\.([A-Z][A-Z0-9_]*)\)', txt):
        d[m.group(1)] = etypes[m.group(2)] + "_spawn_egg"
    for m in re.finditer(r'ResourceKey<Item>\s+([A-Z][A-Z0-9_]*)\s*=\s*createMusicDisc\(JukeboxSongs\.([A-Z][A-Z0-9_]*)\)', txt):
        d[m.group(1)] = "music_disc_" + songs[m.group(2)]
    for m in re.finditer(r'ColorCollection<ResourceKey<Item>>\s+([A-Z][A-Z0-9_]*)\s*=\s*createSimpleColored\("([^"]+)"\)', txt):
        d[m.group(1)] = ("color16", [f"{c}_{m.group(2)}" for c in eb.DYE_ORDER])
    # 盔甲附魔模板：pattern 名 + _smithing_template（SMITHING_TEMPLATE_SUFFIX 常量）
    trims = dict(re.findall(r'ResourceKey<TrimPattern>\s+([A-Z][A-Z0-9_]*)\s*=\s*registryKey\("([^"]+)"\)', read(f"{SRC}/world/item/equipment/trim/TrimPatterns.java")))
    for m in re.finditer(r'ResourceKey<Item>\s+([A-Z][A-Z0-9_]*)\s*=\s*createArmorTrimSmithingTemplate\(TrimPatterns\.([A-Z][A-Z0-9_]*)\)', txt):
        d[m.group(1)] = trims[m.group(2)] + "_smithing_template"
    # 陶片：pattern 名 + _pottery_sherd
    pots = dict(re.findall(r'ResourceKey<DecoratedPotPattern>\s+([A-Z][A-Z0-9_]*)\s*=\s*create\("([^"]+)"\)', read(f"{SRC}/world/level/block/entity/DecoratedPotPatterns.java")))
    for m in re.finditer(r'ResourceKey<Item>\s+([A-Z][A-Z0-9_]*)\s*=\s*createPotterySherd\(DecoratedPotPatterns\.([A-Z][A-Z0-9_]*)\)', txt):
        d[m.group(1)] = pots[m.group(2)] + "_pottery_sherd"
    unknown = re.findall(r'ResourceKey<Item>\s+([A-Z][A-Z0-9_]*)\s*=\s*([^\n]+)', txt)
    handled = {k for k, v in d.items() if isinstance(v, str)}
    for k, rhs in unknown:
        if k not in handled and not rhs.strip().startswith(("create(", "createSpawnEgg(", "createMusicDisc(", "createSimpleColored(", "createArmorTrimSmithingTemplate(", "createPotterySherd(")):
            print(f"WARN ItemIds unhandled: {k} = {rhs.strip()[:80]}", file=sys.stderr)
    return d

def parse_block_item_ids():
    """BlockItemIds 常量 -> (block 名, item 名) 或集合"""
    d = {}
    txt = read(BIIDS)
    for m in re.finditer(r'BlockItemId\s+([A-Z][A-Z0-9_]*)\s*=\s*BlockItemId\.create\("([^"]+)"\s*,\s*"([^"]+)"\)', txt):
        d[m.group(1)] = (m.group(2), m.group(3))
    for m in re.finditer(r'BlockItemId\s+([A-Z][A-Z0-9_]*)\s*=\s*BlockItemId\.create\("([^"]+)"\)', txt):
        d[m.group(1)] = (m.group(2), m.group(2))
    m = re.search(r'BlockItemId\s+TARGET\s*=\s*BlockItemId\.create\(JigsawBlockEntity\.TARGET\)', txt)
    if m: d["TARGET"] = ("target", "target")
    for m in re.finditer(r'ColorCollection<BlockItemId>\s+([A-Z][A-Z0-9_]*)\s*=\s*createSimpleColored\("([^"]+)"\)', txt):
        d[m.group(1)] = ("color16", [(f"{c}_{m.group(2)}",)*2 for c in eb.DYE_ORDER])
    for m in re.finditer(r'WeatheringCopperCollection<BlockItemId>\s+([A-Z][A-Z0-9_]*)\s*=\s*createSimpleCopper\("([^"]+)"\)', txt):
        d[m.group(1)] = ("copper8", [(f"{p}{m.group(2)}",)*2 for p in eb.COPPER_PREFIX])
    sm = re.search(r'ByState<String>\s+COPPER_BLOCK_SPECIAL_NAMES\s*=\s*new WeatheringCopperCollection\.ByState<>\("([^"]+)"\s*,\s*"([^"]+)"\s*,\s*"([^"]+)"\s*,\s*"([^"]+)"\)', txt)
    if sm:
        n0, n1 = sm.group(1), sm.group(2)
        pairs = [(n0,n0)] + [((f"{p}{n1}"),)*2 for p in ("exposed_","weathered_","oxidized_")] \
            + [("waxed_"+n0,"waxed_"+n0)] + [((f"waxed_{p}{n1}"),)*2 for p in ("exposed_","weathered_","oxidized_")]
        d["COPPER_BLOCK"] = ("copper8", pairs)
    return d

def item_props(expr):
    """durability(n) 优先 → (stack=1, max_damage=n)；工具材料 → (1, 材料耐久)；stacksTo(n) → (n,0)；默认 (64,0)"""
    m = re.search(r'\.durability\(\s*(\d+)\s*\)', expr)
    if m: return (1, int(m.group(1)))
    m = re.search(r'\.(?:sword|pickaxe|axe|shovel|hoe)\(ToolMaterial\.([A-Z][A-Z0-9_]*)', expr)
    if m: return (1, TOOL_MATERIAL_DURABILITY[m.group(1)])
    m = re.search(r'\.stacksTo\(\s*(\d+)\s*\)', expr)
    if m: return (int(m.group(1)), 0)
    return (64, 0)

# ToolMaterial.java 取证（Record 字段顺序: incorrectBlocksForDrops, durability, speed, attackDamageBonus, enchantmentValue, repairItems）
TOOL_MATERIAL_DURABILITY = {"WOOD": 59, "STONE": 131, "COPPER": 190, "IRON": 250, "DIAMOND": 1561, "GOLD": 32, "NETHERITE": 2031}

def parse_blocks_field_ids():
    """Blocks.java 字段名 -> 方块 ID（普通注册与 slab/wall/stair helper）"""
    d = {}
    bii = parse_block_item_ids()
    txt = read(eb.BLOCKS)
    for m in re.finditer(r'public static final\s+\w+(?:<[^>]*>)?\s+([A-Z][A-Z0-9_]*)\s*=\s*register(?:Slab|Wall|Stair|LegacyStair)?\((?:BlockItemIds|BlockIds)\.([A-Z][A-Z0-9_]*)', txt):
        v = bii.get(("BlockItemIds", m.group(2)))
        if isinstance(v, tuple):
            d[m.group(1)] = v[0]
    return d

def main():
    item_ids = parse_item_ids()
    bii = parse_block_item_ids()
    blocks_field_ids = parse_blocks_field_ids()
    entries = []  # (item_id, block_id, stack, max_damage)
    unresolved = []

    for name, expr in eb.iter_fields(ITEMS):
        # 1) 铜物品批量：WeatheringCopperCollection.registerItems(BlockItemIds.COLL, Blocks.BASE, ...)
        m = re.search(r'WeatheringCopperCollection\.registerItems\(BlockItemIds\.([A-Z][A-Z0-9_]*)\s*,\s*Blocks\.([A-Z][A-Z0-9_]*)', expr)
        if m:
            coll, base = m.group(1), m.group(2)
            if coll not in bii or bii[coll][0] != "copper8":
                unresolved.append(f"{name}: coll {coll} bad"); continue
            items, blocks = bii[coll][1], bii[base][1]
            for (i_id, _), (b_id, _) in zip(items, blocks):
                st, md = item_props(expr)
                entries.append((i_id, b_id, st, md))
            continue
        # 2) 颜色块物品：ColorCollection.registerBlockItems(BlockItemIds.COLL, ...)
        m = re.search(r'ColorCollection\.registerBlockItems\(BlockItemIds\.([A-Z][A-Z0-9_]*)', expr)
        if m:
            coll = m.group(1)
            if coll not in bii or bii[coll][0] != "color16":
                unresolved.append(f"{name}: coll {coll} bad"); continue
            for (i_id, _), (b_id, _) in zip(bii[coll][1], bii[coll][1]):
                st, md = item_props(expr)
                entries.append((i_id, b_id, st, md))
            continue
        # 3) 颜色物品：ColorCollection.registerItems(ItemIds.COLL, ...)
        m = re.search(r'ColorCollection\.registerItems\(ItemIds\.([A-Z][A-Z0-9_]*)', expr)
        if m:
            coll = m.group(1)
            v = item_ids.get(coll)
            if not v or v[0] != "color16":
                unresolved.append(f"{name}: coll {coll} bad"); continue
            for i_id in v[1]:
                st, md = item_props(expr)
                entries.append((i_id, "-", st, md))
            continue
        # 4) 单个注册
        m = re.search(r'(registerBlock|registerItem|registerSpawnEgg)\(\s*(BlockItemIds)\.([A-Z][A-Z0-9_]*)', expr)
        if m:
            const = m.group(3)
            if const not in bii or not isinstance(bii[const], tuple):
                unresolved.append(f"{name}: BlockItemIds.{const} not plain"); continue
            b_id, i_id = bii[const]
            block_item = m.group(1) == "registerBlock"
            # createBlockItemWithCustomItemName(Blocks.X)：registerItem 形态的块物品
            sm2 = re.search(r'createBlockItemWithCustomItemName\(Blocks\.([A-Z][A-Z0-9_]*)\)', expr)
            if sm2:
                block_item = True
                b_id = blocks_field_ids.get(sm2.group(1), b_id)
                if b_id is None:
                    unresolved.append(f"{name}: Blocks.{sm2.group(1)} field not mapped"); b_id = "-"
            st, md = item_props(expr)
            entries.append((i_id, b_id if block_item else "-", st, md))
            continue
        m = re.search(r'(registerItem|registerSpawnEgg)\(\s*(ItemIds)\.([A-Z][A-Z0-9_]*)', expr)
        if m:
            const = m.group(3)
            v = item_ids.get(const)
            if not isinstance(v, str):
                unresolved.append(f"{name}: ItemIds.{const} not plain"); continue
            st, md = item_props(expr)
            entries.append((v, "-", st, md))
            continue
        # AIR 特例：registerItem(BlockItemIds.AIR.item(), ...)
        m = re.search(r'registerItem\(\s*BlockItemIds\.([A-Z][A-Z0-9_]*)\.item\(\)', expr)
        if m:
            const = m.group(1)
            if const not in bii or not isinstance(bii[const], tuple):
                unresolved.append(f"{name}: .item() {const} bad"); continue
            _, i_id = bii[const]
            st, md = item_props(expr)
            entries.append((i_id, "-", st, md))
            continue
        if re.search(r'\bregister(?:Block|Item|SpawnEgg)\(', expr):
            unresolved.append(f"{name}: register form unrecognized ({expr[:70]}...)")

    ids = [e[0] for e in entries]
    dups = {i for i in set(ids) if ids.count(i) > 1}
    print(f"total items: {len(entries)}  duplicates: {sorted(dups) or 'none'}")
    with open("item_registry_full.txt", "w", encoding="utf-8") as f:
        for i, (iid, bid, st, md) in enumerate(entries):
            f.write(f"{i}\t{iid}\t{bid}\t{st}\t{md}\n")
    if unresolved:
        print("UNRESOLVED:")
        for u in unresolved: print("  " + u)
    print("block items:", sum(1 for e in entries if e[1] != "-"))
    print("with durability:", sum(1 for e in entries if e[3] > 0))
    print("stack != 64:", sum(1 for e in entries if e[2] != 64))

if __name__ == "__main__":
    os.chdir(os.path.dirname(os.path.abspath(__file__)))
    main()
