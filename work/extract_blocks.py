#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""从反编译源码提取 26.3 完整方块注册表（顺序 = registry ID）。

产物: work/block_registry_full.txt   (index, block_id, destroy_time, explosion_resistance)
约定: 临时脚本放 work/，不进 rust_server 项目目录。
"""
import re, sys, os

SRC = "jadx-out/sources/net/minecraft"
BLOCKS = f"{SRC}/world/level/block/Blocks.java"
BII  = f"{SRC}/references/BlockItemIds.java"
BIDS = f"{SRC}/references/BlockIds.java"

DYE_ORDER = ["white","orange","magenta","light_blue","yellow","lime","pink",
             "gray","light_gray","cyan","purple","blue","brown","green","red","black"]
COPPER_PREFIX = ["", "exposed_", "weathered_", "oxidized_",
                 "waxed_", "waxed_exposed_", "waxed_weathered_", "waxed_oxidized_"]

def parse_id_classes():
    """BlockItemIds / BlockIds 常量 -> (kind, data)"""
    out = {}
    for path, prefix in ((BII, "BlockItemIds"), (BIDS, "BlockIds")):
        txt = open(path, encoding="utf-8").read()
        # plain: BlockItemId X = BlockItemId.create("a") / ("a","b")
        for m in re.finditer(r'(?:BlockItemId|ResourceKey<Block>)\s+([A-Z][A-Z0-9_]*)\s*=\s*(?:BlockItemId\.)?create\(\s*"([^"]+)"', txt):
            out[(prefix, m.group(1))] = ("single", m.group(2))
        # collection of plain ids: ColorCollection<X> C = createSimpleColored("base")
        for m in re.finditer(r'ColorCollection<(?:BlockItemId|ResourceKey<Block>)>\s+([A-Z][A-Z0-9_]*)\s*=\s*createSimpleColored\("([^"]+)"\)', txt):
            out[(prefix, m.group(1))] = ("color16", [f"{d}_{n}" for d, n in zip(DYE_ORDER, [m.group(2)]*16)])
        # copper: createSimpleCopper("base")
        for m in re.finditer(r'WeatheringCopperCollection<BlockItemId>\s+([A-Z][A-Z0-9_]*)\s*=\s*createSimpleCopper\("([^"]+)"\)', txt):
            out[(prefix, m.group(1))] = ("copper8", [f"{p}{m.group(2)}" for p in COPPER_PREFIX])
    # TARGET 常量引用 JigsawBlockEntity.TARGET = "target"
    m = re.search(r'BlockItemId\s+TARGET\s*=\s*BlockItemId\.create\(JigsawBlockEntity\.TARGET\)', open(BII, encoding="utf-8").read())
    if m:
        out[("BlockItemIds", "TARGET")] = ("single", "target")
    # special COPPER_BLOCK (ByState names)
    bii = open(BII, encoding="utf-8").read()
    sm = re.search(r'ByState<String>\s+COPPER_BLOCK_SPECIAL_NAMES\s*=\s*new WeatheringCopperCollection\.ByState<>\("([^"]+)"\s*,\s*"([^"]+)"\s*,\s*"([^"]+)"\s*,\s*"([^"]+)"\)', bii)
    if sm:
        names = sm.groups()  # ("copper_block","copper","copper","copper")
        ids = [names[0]] + [f"{p}{names[1]}" for p in ("exposed_","weathered_","oxidized_")] \
            + ["waxed_"+names[0]] + [f"waxed_{p}{names[1]}" for p in ("exposed_","weathered_","oxidized_")]
        out[("BlockItemIds","COPPER_BLOCK")] = ("copper8", ids)
    return out

def strip_strings_comments(s):
    s = re.sub(r'"(?:\\.|[^"\\])*"', '""', s)
    s = re.sub(r'//[^\n]*', '', s)
    s = re.sub(r'/\*.*?\*/', '', s, flags=re.S)
    return s

def iter_fields(path):
    """按声明顺序产出 (field_name, expr_text)。深度扫描：括号+大括号归零且遇 ; 截止。"""
    txt = open(path, encoding="utf-8").read()
    txt = strip_strings_comments(txt)
    for m in re.finditer(r'public static final\s+([^=;\n]+?)\s+=', txt):
        name_m = re.search(r'([A-Za-z_][A-Za-z0-9_]*)\s*=\s*$', m.group(0))
        if not name_m:
            continue
        name = name_m.group(1)
        i = m.end()
        depth_p = depth_b = 0
        end = None
        for j in range(i, len(txt)):
            c = txt[j]
            if c == '(': depth_p += 1
            elif c == ')': depth_p -= 1
            elif c == '{': depth_b += 1
            elif c == '}': depth_b -= 1
            elif c == ';' and depth_p == 0 and depth_b == 0:
                end = j; break
        if end is None:
            print(f"WARN: no terminator for field {name}", file=sys.stderr)
            continue
        yield name, txt[i:end].strip()

def find_strength(expr):
    """返回 (destroy_time, explosion_resistance)；显式 strength/instabreak/destroyTime；否则 None(=默认0,0)"""
    m = re.search(r'strength\(\s*(-?[\d.]+f?)\s*,\s*(-?[\d.]+f?)\s*\)', expr)
    if m:
        return (float(m.group(1).rstrip('f')), float(m.group(2).rstrip('f')))
    m = re.search(r'\binstabreak\(\s*\)', expr)
    if m:
        return (0.0, 0.0)
    m = re.search(r'strength\(\s*(-?[\d.]+f?)\s*\)', expr)
    if m:
        v = float(m.group(1).rstrip('f')); return (v, v)   # strength(a) == strength(a,a)
    m = re.search(r'destroyTime\(\s*(-?[\d.]+f?)\s*\)', expr)
    if m:
        return (float(m.group(1).rstrip('f')), None)  # 仅 dt 显式；er 需另行解析（helper 场景由调用方补 base.er）
    return None

# Blocks.java 私有/公共 Properties helper（1938-1990 行取证：全部为静态 strength）
HELPER_STRENGTH = {
    "logProperties": (2.0, 2.0),
    "netherStemProperties": (2.0, 2.0),
    "leavesProperties": (0.2, 0.2),
    "shulkerBoxProperties": (2.0, 2.0),
    "pistonProperties": (1.5, 1.5),
    "buttonProperties": (0.5, 0.5),
    "flowerPotProperties": (0.0, 0.0),  # instabreak()
    "candleProperties": (0.1, 0.1),
}

def resolve_strength(expr):
    """显式 strength 优先，否则 helper 后备，最终默认 (0.0, 0.0)"""
    st = find_strength(expr)
    if st is not None and st[1] is not None:
        return st
    if st is not None and st[1] is None:
        # 裸 destroyTime(a)：无 helper 上下文时 er 默认 0.0
        return (st[0], 0.0)
    for h, v in HELPER_STRENGTH.items():
        if re.search(r'\b' + h + r'\s*\(', expr):
            return v
    return (0.0, 0.0)

def main():
    ids = parse_id_classes()
    known_ids = {(p, c) for (p, c) in ids}
    field_info = {}   # (prefix, const) -> field name in Blocks.java (for base resolution)
    field_strength = {}  # field name -> (dt, er)
    entries = []      # (block_id, dt, er)
    strength_by_id = {}  # block_id -> (dt, er)
    unresolved = []

    for name, expr in iter_fields(BLOCKS):
        # 1) zipMap 派生 stair/slab 集合：16 个条目，ID 由 ids 字典给出，强度继承 base 集合同色块
        zm = re.search(r'ColorCollection\.zipMap\(ColorCollection\.VALUES,\s*(BlockItemIds)\.([A-Z][A-Z0-9_]*)\s*,\s*\(color, id\) ->\s*\{\s*return (registerStair|registerSlab)\(id,\s*([A-Z][A-Z0-9_]*)\.pick\(color\)\)', expr)
        if zm:
            prefix, coll, helper, base_field = zm.group(1), zm.group(2), zm.group(3), zm.group(4)
            key = (prefix, coll)
            if key not in ids:
                unresolved.append(f"{name}: zipMap coll {key} not found"); continue
            bid_list = ids[key][1]
            base_ids = [f"{d}_{base_field.lower().replace('concrete','concrete')}" for d in DYE_ORDER]  # 占位，下面用 base 集合真实 ID
            # base 集合的真实 ID：base_field 对应 BlockItemIds 里 createSimpleColored("xxx")
            base_key = (prefix, base_field)
            if base_key in ids and ids[base_key][0] == "color16":
                base_ids = ids[base_key][1]
            else:
                unresolved.append(f"{name}: base collection {base_key} not resolvable"); base_ids = None
            if base_ids:
                base_strength = {}
                for bid in base_ids:
                    base_strength[bid] = strength_by_id.get(bid, (0.0, 0.0))
                # bid_list 与 base_ids 同构（同色系前缀），逐一配对
                for bid, base_bid in zip(bid_list, base_ids):
                    # registerSlab(id, base) / registerStair(id, base) 均为 ofLegacyCopy/ofFullCopy → 复制 base 的 (dt,er)
                    entries.append((bid, *base_strength[base_bid]))
            field_info[key] = name
            continue
        # 2) collection registerBlocks
        m = re.search(r'(ColorCollection|WeatheringCopperCollection)\.registerBlocks\((?:BlockItemIds|BlockIds)\.([A-Z][A-Z0-9_]*)', expr)
        if m:
            kind = ("color16" if m.group(1) == "ColorCollection" else "copper8")
            prefix = "BlockItemIds" if "BlockItemIds." in expr[:60] else "BlockIds"
            key = (prefix, m.group(2))
            if key not in ids:
                unresolved.append(f"{name}: id const {key} not found"); continue
            data = ids[key][1]
            st = resolve_strength(expr)
            for bid in data:
                entries.append((bid, *st))
                strength_by_id[bid] = st
            field_info[key] = name
            continue
        # 2) plain BlockItemIds / BlockIds const in register or helpers
        cm = re.search(r'register(?:Slab|Wall|Stair|LegacyStair)?\((Block(?:Item)?Ids)\.([A-Z][A-Z0-9_]*)', expr)
        if cm:
            prefix, const = cm.group(1), cm.group(2)
            key = (prefix, const)
            if key not in ids:
                unresolved.append(f"{name}: id const {key} not found"); continue
            kind, data = ids[key]
            if kind != "single":
                unresolved.append(f"{name}: expected single id but got {kind}"); continue
            bid = data
            # helper forms
            hm = re.match(r'registerSlab\(\s*BlockItemIds\.[A-Z0-9_]+\s*,\s*([A-Za-z_][A-Za-z0-9_]*)\s*(?:,\s*(-?[\d.]+f?)\s*(?:,\s*(-?[\d.]+f?))?)?\)', expr)
            if hm:
                base = hm.group(1)
                bdt, ber = field_strength.get(base, (0.0, 0.0))
                dt = float(hm.group(2).rstrip('f')) if hm.group(2) else bdt
                er = float(hm.group(3).rstrip('f')) if hm.group(3) else ber
                entries.append((bid, dt, er))
                strength_by_id[bid] = (dt, er)
            else:
                # stair/wall 类 helper：ofFullCopy/ofLegacyCopy(base) → 强度 = base 方块强度
                sm2 = re.search(r'(?:registerStair|registerLegacyStair|registerWall)\(\s*BlockItemIds\.[A-Z0-9_]+\s*,\s*([A-Za-z_][A-Za-z0-9_]*)', expr)
                if sm2:
                    st = field_strength.get(sm2.group(1), (0.0, 0.0))
                else:
                    st = resolve_strength(expr)
                entries.append((bid, *st))
                strength_by_id[bid] = st
            field_info[key] = name
            # record resolved strength of this field for later base lookups
            last = entries[-1][1:]
            field_strength[name] = last
            continue
        # fields that are not block registrations (sets, predicates, helper constants)
        if not re.search(r'\bregister', expr):
            continue
        unresolved.append(f"{name}: register found but no BlockItemIds/BlockIds arg ({expr[:60]}...)")

    print(f"total entries: {len(entries)}")
    with open("block_registry_full.txt", "w", encoding="utf-8") as f:
        for i, (bid, dt, er) in enumerate(entries):
            f.write(f"{i}\t{bid}\t{dt}\t{er}\n")
    if unresolved:
        print("UNRESOLVED:")
        for u in unresolved:
            print("  " + u)
    # sanity: strength stats
    from collections import Counter
    print("with explicit strength:", sum(1 for _,d,e in entries if (d,e)!=(0.0,0.0)))
    print("indestructible (-1.0 dt):", sum(1 for _,d,e in entries if d == -1.0))

if __name__ == "__main__":
    os.chdir(os.path.dirname(os.path.abspath(__file__)))
    main()
