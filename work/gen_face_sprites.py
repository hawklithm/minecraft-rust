#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""E125: 把 `blockstates → model(parent 链) → faces[].texture` 解析成
"每个 block-state 的 6 个面各自的贴图 + tint 类型"。

背景（HANDOFF_E124 §5.1 第 1、2 条）：
  之前每个方块只有一个 tile —— 草方块侧面还是泥土色、原木顶面=侧面。
  原版是**按面**取贴图（`models/block/grass_block.json` 的 up=grass_block_top、
  down/side=dirt、side=grass_block_side），并且部分面带 `tintindex` 需要群系染色。

本脚本产出：
  work/mc-assets/face_sprites.bin
      header : u32 magic 'FSB1' | u32 state_count | u32 grid
      body   : state_count × 6 × u16 LE   （面序 down,up,north,south,west,east）
      tint   : state_count × 6 × u8       （TintKind 见下）
  work/mc-assets/face_sprites_meta.json   统计（便于单测断言）
  work/mc-assets/atlas_blocks.png         按面贴图重建的 64×64 图集（1024px）

面序与 `mesher::Face` 的 code 对齐：1=NegX(west) 2=PosX(east) 3=NegY(down)
4=PosY(up) 5=NegZ(north) 6=PosZ(south)。文件里按 [down, up, north, south,
west, east] 存，Rust 侧用 code-1 索引（见 face_index()）。

取证：
  * 模型/blockstate：`work/client-26.3.jar` 的 `assets/minecraft/{blockstates,models}`
  * 状态基址：`work/block_states.tsv`（base = 前面所有方块 stateCount 的累加）
  * 属性定义：`work/state_props.tsv`（PROPS 行，最后一个属性变化最快）
  * tint 来源：`javap net.minecraft.client.color.block.BlockColors` 的
    `createDefault()` 注册表（grass/foliage/dryFoliage/water/constant/…）
"""
import io
import json
import os
import re
import struct
import sys
import zipfile

from PIL import Image

HERE = os.path.dirname(os.path.abspath(__file__))
JAR = os.path.join(HERE, "client-26.3.jar")
ASSETS = os.path.join(HERE, "mc-assets")
BLOCK_STATES_TSV = os.path.join(HERE, "block_states.tsv")
STATE_PROPS_TSV = os.path.join(HERE, "state_props.tsv")

TILE_PX = 16
GRID = 64
MAX_TILES = GRID * GRID

# 面序：与 mesher::Face 的 code-1 对齐。
FACE_ORDER = ("down", "up", "north", "south", "west", "east")

# TintKind（写进 tint 字节）
TINT_NONE = 0
TINT_GRASS = 1
TINT_FOLIAGE = 2
TINT_DRY_FOLIAGE = 3
TINT_WATER = 4
TINT_CONSTANT = 5      # 具体颜色另存 constant 表（这里只用 0 个例外）
TINT_UNSUPPORTED = 255  # redstone / stem：有 tint 但本实现不模拟

# javap BlockColors.createDefault() 的注册结果（block name → 各 layer 的 tint 种类）。
# 依据：`javap -p -c net.minecraft.client.color.block.BlockColors`。
TINT_SOURCES = {
    "large_fern": [TINT_GRASS],
    "tall_grass": [TINT_GRASS],
    "fern": [TINT_GRASS],
    "short_grass": [TINT_GRASS],
    "potted_fern": [TINT_GRASS],
    "bush": [TINT_GRASS],
    "grass_block": [TINT_GRASS],
    "pink_petals": [TINT_NONE, TINT_GRASS],
    "wildflowers": [TINT_NONE, TINT_GRASS],
    "spruce_leaves": [TINT_CONSTANT],   # -10380959 FOLIAGE_EVERGREEN
    "birch_leaves": [TINT_CONSTANT],    # -8345771  FOLIAGE_BIRCH
    "oak_leaves": [TINT_FOLIAGE],
    "jungle_leaves": [TINT_FOLIAGE],
    "acacia_leaves": [TINT_FOLIAGE],
    "dark_oak_leaves": [TINT_FOLIAGE],
    "vine": [TINT_FOLIAGE],
    "mangrove_leaves": [TINT_FOLIAGE],
    "cherry_leaves": [TINT_FOLIAGE],
    "pale_oak_leaves": [TINT_FOLIAGE],
    "leaf_litter": [TINT_DRY_FOLIAGE],
    "water_cauldron": [TINT_WATER],
    "water": [TINT_WATER],
    "bubble_column": [TINT_WATER],
    "redstone_wire": [TINT_UNSUPPORTED],
    "sugar_cane": [TINT_GRASS],
    "attached_melon_stem": [TINT_CONSTANT],   # -2046180
    "attached_pumpkin_stem": [TINT_CONSTANT],  # -2046180
    "melon_stem": [TINT_UNSUPPORTED],
    "pumpkin_stem": [TINT_UNSUPPORTED],
    "lily_pad": [TINT_CONSTANT],        # LILY_PAD_IN_WORLD（-9321636）
    "powder_snow_cauldron": [TINT_CONSTANT],
    "lava_cauldron": [TINT_CONSTANT],
    "stonecutter": [TINT_CONSTANT],
}

# 常量 tint 的实际颜色（ARGB int，来自上面的 javap ldc）。
CONSTANT_TINT = {
    "spruce_leaves": 0xFF61A84A,       # -10380959
    "birch_leaves": 0xFF80A755,        # -8345771
    "attached_melon_stem": 0xFFE0C040, # -2046180
    "attached_pumpkin_stem": 0xFFE0C040,
    "lily_pad": 0xFF208030,            # LILY_PAD_IN_WORLD
    "powder_snow_cauldron": 0xFFE0E0E0,
    "lava_cauldron": 0xFFE0A020,
    "stonecutter": 0xFF7A7A7A,
}

# 方块名 → 贴图名的特例（与 extract_textures.py 的 SPECIAL 保持一致语义）
SPECIAL = {
    "grass_block": "grass_block_top",
    "water": "water_still",
    "lava": "lava_still",
    "fire": "fire_0",
    "soul_fire": "soul_fire_0",
    "bubble_column": "water_still",
    "frosted_ice": "frosted_ice_0",
    "magma_block": "magma",
    "redstone_wire": "redstone_dust_dot",
    "podzol": "podzol_top",
    "mycelium": "mycelium_top",
    "crimson_nylium": "crimson_nylium",
    "warped_nylium": "warped_nylium",
    "suspicious_sand": "sand",
    "suspicious_gravel": "gravel",
}

# 流体没有 `elements` —— 原版走 `FluidRenderer` 单独出几何（`models/block/water.json`
# 只有 `particle` 贴图）。这里给它们一个"六面同图"的兜底，图集里才查得到。
FLUID_FALLBACK = {
    "water": "block/water_still",
    "lava": "block/lava_still",
    "bubble_column": "block/water_still",
}

# 模型里 `texture` 字段可能写 `block/xxx`（无 minecraft: 前缀）
SKIP_BLOCKS = {"air", "cave_air", "void_air"}


def read_block_states():
    """`block_states.tsv`: id \\t minecraft:name \\t defaultState \\t stateCount."""
    out = []
    with io.open(BLOCK_STATES_TSV, encoding="utf-8") as fh:
        for line in fh:
            line = line.rstrip("\n")
            if not line:
                continue
            parts = line.split("\t")
            if len(parts) < 4:
                continue
            block_id = int(parts[0])
            name = parts[1].split(":")[-1]
            default_state = int(parts[2])
            count = int(parts[3])
            out.append((block_id, name, default_state, count))
    out.sort(key=lambda r: r[0])
    return out


def read_state_props():
    """`state_props.tsv` PROPS 行 → {block: [(prop, [values])]}（声明序）。"""
    out = {}
    with io.open(STATE_PROPS_TSV, encoding="utf-8") as fh:
        for line in fh:
            line = line.rstrip("\n")
            if not line.startswith("PROPS\t"):
                continue
            cells = line.split("\t")[1:]
            name = cells[0].split(":")[-1]
            props = []
            for cell in cells[1:]:
                if "=" not in cell:
                    continue
                pname, values = cell.split("=", 1)
                props.append((pname, values.split(",")))
            out[name] = props
    return out


class Pack:
    """client-26.3.jar 的模型/blockstate 解析（带缓存）。"""

    def __init__(self, path):
        self.z = zipfile.ZipFile(path)
        self.names = set(self.z.namelist())
        self._models = {}
        self._states = {}

    def json_at(self, path):
        try:
            return json.loads(self.z.read(path).decode("utf-8"))
        except (KeyError, ValueError):
            return None

    def model(self, ref):
        ref = ref.replace("minecraft:", "")
        if ref in self._models:
            return self._models[ref]
        data = self.json_at("assets/minecraft/models/%s.json" % ref)
        self._models[ref] = data
        return data

    def blockstate(self, name):
        if name in self._states:
            return self._states[name]
        data = self.json_at("assets/minecraft/blockstates/%s.json" % name)
        self._states[name] = data
        return data

    def textures(self, ref, seen=None):
        """父链累积的 textures 字典（子覆盖父）。"""
        seen = seen or set()
        if ref in seen:
            return {}
        seen.add(ref)
        m = self.model(ref)
        if not m:
            return {}
        out = {}
        parent = m.get("parent")
        if parent:
            out.update(self.textures(parent, seen))
        out.update(m.get("textures") or {})
        return out

    def elements(self, ref, seen=None):
        """`elements` 在父链上最先声明它的那个模型里。"""
        seen = seen or set()
        if ref in seen:
            return []
        seen.add(ref)
        m = self.model(ref)
        if not m:
            return []
        if m.get("elements"):
            return m["elements"]
        parent = m.get("parent")
        if parent:
            return self.elements(parent, seen)
        return []

    def png_exists(self, tex):
        tex = tex.replace("minecraft:", "")
        return ("assets/minecraft/textures/%s.png" % tex) in self.names

    def load_tile(self, tex):
        tex = tex.replace("minecraft:", "")
        path = "assets/minecraft/textures/%s.png" % tex
        try:
            data = self.z.read(path)
        except KeyError:
            return None
        try:
            img = Image.open(io.BytesIO(data)).convert("RGBA")
        except Exception:
            return None
        if img.size != (TILE_PX, TILE_PX):
            if img.width == TILE_PX and img.height % TILE_PX == 0:
                img = img.crop((0, 0, TILE_PX, TILE_PX))
            else:
                img = img.resize((TILE_PX, TILE_PX), Image.NEAREST)
        return img


def resolve_var(textures, val, depth=0):
    """`#side` → 具体贴图名。"""
    if depth > 8 or not isinstance(val, str):
        return None
    if val.startswith("#"):
        key = val[1:]
        if key in textures:
            return resolve_var(textures, textures[key], depth + 1)
        return None
    return val


def rotate_dir(direction, rot_x, rot_y):
    """模型 `x`/`y` 旋转下的面朝向（vanilla 26.3，**负** 90° 语义）。

    E128 修正：E125/E126 用的是正 90°（y=90: north→west），与 vanilla
    相反。jshell 实跑 `Quadrant.fromXYAngles` / `OctahedralGroup.rotate`：
      x=90 (ROT_90_X_NEG): up→north, down→south, north→down, south→up
      y=90 (ROT_90_Y_NEG): north→east, east→south, south→west, west→north
    组合顺序 `Ry(-y)·Rx(-x)`（先 x 后 y），与 `Quadrant.java:73-79`
    一致。全 16 组矩阵与方向映射见 `FINDINGS_LEDGER.md` E128。
    """
    d = direction
    for _ in range((rot_x // 90) % 4):
        d = {"up": "north", "down": "south", "north": "down", "south": "up",
             "east": "east", "west": "west"}[d]
    for _ in range((rot_y // 90) % 4):
        d = {"up": "up", "down": "down", "north": "east", "east": "south",
             "south": "west", "west": "north"}[d]
    return d


def variant_matches(key, props):
    """blockstate 的 variant key（"facing=north,half=bottom"）是否匹配 props。"""
    if not key:
        return True
    for part in key.split(","):
        if not part:
            continue
        if "=" not in part:
            return False
        name, value = part.split("=", 1)
        if props.get(name) != value:
            return False
    return True


def when_matches(cond, props):
    """multipart 的 `when` 条件（支持 AND 列表 / OR 列表 / 单键）。"""
    if not cond:
        return True
    if "OR" in cond:
        return any(when_matches(c, props) for c in cond["OR"])
    if "AND" in cond:
        return all(when_matches(c, props) for c in cond["AND"])
    for name, want in cond.items():
        got = props.get(name)
        if isinstance(want, list):
            if got not in want:
                return False
        elif got != want:
            return False
    return True


def collect_model_refs(bs, props):
    """给定一个 state 的属性，返回该 state 用到的 (model, rot_x, rot_y) 列表。"""
    if not bs:
        return []
    variants = bs.get("variants")
    if variants:
        for key, val in variants.items():
            if not variant_matches(key, props):
                continue
            entries = val if isinstance(val, list) else [val]
            out = []
            for e in entries:
                if isinstance(e, dict) and e.get("model"):
                    out.append((e["model"], int(e.get("x", 0)), int(e.get("y", 0))))
            if out:
                return out
        return []
    out = []
    for entry in bs.get("multipart") or []:
        if not when_matches(entry.get("when"), props):
            continue
        apply = entry.get("apply")
        entries = apply if isinstance(apply, list) else [apply]
        for e in entries:
            if isinstance(e, dict) and e.get("model"):
                out.append((e["model"], int(e.get("x", 0)), int(e.get("y", 0))))
    return out


def faces_of(pack, model_ref, rot_x, rot_y):
    """模型 → {方向: (贴图名, tintindex)}；只取**第一个**声明该方向的 element
    （elements[0] 是基础立方体，后面的 overlay 在本实现里忽略）。"""
    texs = pack.textures(model_ref)
    out = {}
    for el in pack.elements(model_ref):
        for fname, fdef in (el.get("faces") or {}).items():
            if fname not in FACE_ORDER:
                continue
            if not isinstance(fdef, dict):
                continue
            concrete = resolve_var(texs, fdef.get("texture"))
            if isinstance(concrete, dict):
                concrete = concrete.get("sprite")
            if not isinstance(concrete, str) or not concrete:
                continue
            # 注意：这里是按**世界方向**去重，不能用 `fname in out` 判重 ——
            # out 的键是世界方向，模型面名经过旋转后可能正好等于某个已存在的
            # 世界方向（oak_log axis=x 的 north/south 就因此被吞掉）。
            direction = rotate_dir(fname, rot_x, rot_y)
            if direction in out:
                continue
            out[direction] = (concrete.replace("minecraft:", ""),
                              int(fdef.get("tintindex", -1)))
    return out


def state_props_list(block_props, index):
    """笛卡尔下标 → {prop: value}（最后一个属性变化最快）。"""
    if not block_props:
        return {}
    out = {}
    idx = index
    for name, values in reversed(block_props):
        n = len(values)
        out[name] = values[idx % n]
        idx //= n
    return out


def main():
    if not os.path.exists(JAR):
        sys.exit("missing client jar: %s" % JAR)

    pack = Pack(JAR)
    blocks = read_block_states()
    props_by_block = read_state_props()

    # base = 前面所有方块 stateCount 的累加（与 block_states_data::STATE_BASE 一致）
    base_of = {}
    running = 0
    for block_id, name, _default, count in blocks:
        base_of[name] = running
        running += count
    total_states = running
    print("blocks=%d states=%d" % (len(blocks), total_states))

    # 1) 先收集所有被引用到的贴图名，分配 tile（1 起，0 = 缺失）
    tile_of = {}
    order = []
    per_state_faces = []   # [(block_name, {dir: (tex, tintidx)})]

    for block_id, name, _default, count in blocks:
        if name in SKIP_BLOCKS:
            per_state_faces.extend([(name, {}) for _ in range(count)])
            continue
        bs = pack.blockstate(name)
        bprops = props_by_block.get(name, [])
        entries = []
        for index in range(count):
            props = state_props_list(bprops, index)
            refs = collect_model_refs(bs, props)
            faces = {}
            if refs:
                # 多 model（例如 variants 列表里 4 个旋转）取第一个即可：
                # 整立方体的面集合相同，旋转只影响朝向。
                faces = faces_of(pack, refs[0][0], refs[0][1], refs[0][2])
            if not faces and name in FLUID_FALLBACK:
                tex = FLUID_FALLBACK[name]
                faces = {d: (tex, 0 if TINT_SOURCES.get(name) else -1)
                         for d in FACE_ORDER}
            entries.append((name, faces))
            for tex, _ti in faces.values():
                if tex not in tile_of:
                    tile_of[tex] = len(tile_of) + 1
                    order.append(tex)
        per_state_faces.extend(entries)

    print("distinct face textures=%d (atlas capacity %d)" % (len(tile_of), MAX_TILES - 1))
    if len(tile_of) + 1 > MAX_TILES:
        sys.exit("too many textures for a %dx%d atlas" % (GRID, GRID))

    # 2) 建图集
    atlas = Image.new("RGBA", (GRID * TILE_PX, GRID * TILE_PX), (0, 0, 0, 0))
    missing = Image.new("RGBA", (TILE_PX, TILE_PX), (0, 0, 0, 255))
    for y in range(0, TILE_PX, 8):
        for x in range(0, TILE_PX, 8):
            if (x // 8 + y // 8) % 2 == 0:
                for dy in range(8):
                    for dx in range(8):
                        missing.putpixel((x + dx, y + dy), (248, 0, 248, 255))
    atlas.paste(missing, (0, 0))

    not_found = []
    for tex, tile in tile_of.items():
        img = pack.load_tile(tex)
        if img is None:
            not_found.append(tex)
            continue
        tx, ty = tile % GRID, tile // GRID
        atlas.paste(img, (tx * TILE_PX, ty * TILE_PX))
    print("textures missing a png: %d %s" % (len(not_found), not_found[:6]))

    # 3) 写 face_sprites.bin
    body = bytearray()
    tint = bytearray()
    no_faces = 0
    for name, faces in per_state_faces:
        sources = TINT_SOURCES.get(name, [])
        if not faces:
            no_faces += 1
        for direction in FACE_ORDER:
            tex, ti = faces.get(direction, (None, -1))
            body += struct.pack("<H", tile_of.get(tex, 0) if tex else 0)
            if ti >= 0 and ti < len(sources):
                tint.append(sources[ti])
            else:
                tint.append(TINT_NONE)

    os.makedirs(ASSETS, exist_ok=True)
    with open(os.path.join(ASSETS, "face_sprites.bin"), "wb") as fh:
        fh.write(b"FSB1")
        fh.write(struct.pack("<II", total_states, GRID))
        fh.write(body)
        fh.write(tint)
    atlas.save(os.path.join(ASSETS, "atlas_blocks.png"))

    # 4) meta（单测断言用）—— 取样用**默认状态**（defaultState），不是 base
    # （oak_log 的 base 是 axis=x，默认是 axis=y，两者面朝向不同）。
    default_state_of = {name: default for _id, name, default, _c in blocks}

    def sprite(name, direction="up"):
        state = default_state_of.get(name)
        if state is None:
            return None
        faces = per_state_faces[state][1]
        tex, _ = faces.get(direction, (None, -1))
        return tile_of.get(tex, 0) if tex else 0

    meta = {
        "state_count": total_states,
        "grid": GRID,
        "tile_px": TILE_PX,
        "distinct_textures": len(tile_of),
        "states_without_faces": no_faces,
        "textures_missing_png": not_found,
        "constant_tint": CONSTANT_TINT,
        "samples": {
            "grass_block_top": sprite("grass_block", "up"),
            "grass_block_side": sprite("grass_block", "north"),
            "grass_block_down": sprite("grass_block", "down"),
            "oak_log_top": sprite("oak_log", "up"),
            "oak_log_side": sprite("oak_log", "north"),
            "stone": sprite("stone", "up"),
            "dirt": sprite("dirt", "up"),
            "water": sprite("water", "up"),
            "furnace_front": sprite("furnace", "north"),
            "furnace_top": sprite("furnace", "up"),
        },
    }
    with open(os.path.join(ASSETS, "face_sprites_meta.json"), "w", encoding="utf-8") as fh:
        json.dump(meta, fh, indent=1, ensure_ascii=False)

    print("atlas 64x64 -> %s/atlas_blocks.png" % ASSETS)
    print("face table -> %s/face_sprites.bin (%d bytes)"
          % (ASSETS, 12 + len(body) + len(tint)))
    print("samples:", json.dumps(meta["samples"], ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())
