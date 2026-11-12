#!/usr/bin/env python3
"""Extract real 26.3 block textures into a 16x16-tile atlas (M5-1).

Input : work/client-26.3.jar  (assets/minecraft/textures/block/*.png)
        rust_server/src/blocks_data.rs  (block registry order == the ids we
        put on the wire)
Output: work/mc-assets/atlas_blocks.png   1024x1024 RGBA (64x64 tiles of 16px)
        work/mc-assets/sprites.json       {"tile_count":16,"tile_px":16,
                                           "sprites":[[block ids per tile]]}

Tile 0 is the "missing texture" tile. Every other tile holds one block's real
vanilla texture, chosen by walking the block registry in id order and keeping
the first 255 blocks that resolve to a PNG. That ordering means the atlas is
filled with exactly the blocks that actually show up in a normal world.
"""
import io
import json
import os
import re
import sys
import zipfile

from PIL import Image

HERE = os.path.dirname(os.path.abspath(__file__))
JAR = os.path.join(HERE, "client-26.3.jar")
OUT_DIR = os.path.join(HERE, "mc-assets")
BLOCKS_RS = os.path.join(HERE, "..", "rust_server", "src", "blocks_data.rs")

TILE_PX = 16
# E124: 16x16 = 256 个 tile 只能覆盖 255 个方块，而注册表有 1286 个方块
# （35321 个 state）→ 后面的方块全落到"缺失贴图"。改成 64x64 = 4096 个 tile
# （图集 1024x1024），sprite 字段 13 位（8191）装得下。
GRID = 64
MAX_TILES = GRID * GRID

# Block name → texture name fallbacks (vanilla keeps several block textures
# under a different file name than the block id).
SPECIAL = {
    "grass_block": "grass_block_top",
    "water": "water_still",
    "lava": "lava_still",
    "fire": "fire_0",
    "soul_fire": "soul_fire_0",
    "bubble_column": "water_still",
    "frosted_ice": "frosted_ice_0",
    "magma_block": "magma",
    "note_block": "note_block",
    "redstone_wire": "redstone_dust_dot",
    "tripwire": "tripwire",
    "cobweb": "cobweb",
    "spawner": "spawner",
    "farmland": "farmland",
    "dirt_path": "dirt_path",
    "podzol": "podzol_top",
    "mycelium": "mycelium_top",
    "crimson_nylium": "crimson_nylium",
    "warped_nylium": "warped_nylium",
    "suspicious_sand": "sand",
    "suspicious_gravel": "gravel",
}

SUFFIX_STRIP = (
    "_wall_sign", "_wall_hanging_sign", "_hanging_sign", "_wall_banner",
    "_wall_torch", "_wall", "_fence_gate", "_fence", "_pressure_plate",
    "_button", "_slab", "_stairs", "_pane", "_door", "_trapdoor", "_carpet",
    "_sign", "_torch", "_head", "_stem", "_plant", "_bud", "_candle_cake",
)

SKIP_PREFIX = ("potted_", "infested_", "waxed_", "attached_", "wall_")
SKIP_EXACT = {"air", "cave_air", "void_air", "moving_piston", "piston_head",
              "bubble_column", "light", "barrier", "structure_void"}


def block_names():
    src = io.open(BLOCKS_RS, encoding="utf-8").read()
    return re.findall(r'^\s*\("([a-z0-9_]+)",', src, re.M)


def candidates(name):
    """Texture names to try, most specific first."""
    out = []
    # `oak_wood` / `stripped_oak_wood` reuse the log side texture.
    if name.endswith("_wood"):
        out.append(name[:-5] + "_log")
    if name.startswith("stripped_") and name.endswith("_wood"):
        out.append(name[:-5] + "_log")
    if name in SPECIAL:
        out.append(SPECIAL[name])
    out.append(name)
    if name.endswith("_block"):
        out.append(name[:-6])
    for suffix in SUFFIX_STRIP:
        if name.endswith(suffix):
            out.append(name[: -len(suffix)])
    if name.endswith("s") and name[:-1] + "" in SPECIAL:
        out.append(name[:-1])
    out.append(name + "_top")
    out.append(name.replace("_block", "") + "_top")
    return out


def load_tile(zf, tex_name):
    path = "assets/minecraft/textures/block/%s.png" % tex_name
    try:
        data = zf.read(path)
    except KeyError:
        return None
    try:
        img = Image.open(io.BytesIO(data)).convert("RGBA")
    except Exception:
        return None
    if img.size != (TILE_PX, TILE_PX):
        # Animated textures are 16 x (16*n); take the first frame.
        if img.width == TILE_PX and img.height % TILE_PX == 0:
            img = img.crop((0, 0, TILE_PX, TILE_PX))
        else:
            img = img.resize((TILE_PX, TILE_PX), Image.NEAREST)
    return img


def main():
    if not os.path.exists(JAR):
        sys.exit("missing client jar: %s" % JAR)
    names = block_names()
    os.makedirs(OUT_DIR, exist_ok=True)

    atlas = Image.new("RGBA", (GRID * TILE_PX, GRID * TILE_PX), (0, 0, 0, 0))
    # Tile 0: classic magenta/black "missing texture" checker.
    missing = Image.new("RGBA", (TILE_PX, TILE_PX), (0, 0, 0, 255))
    for y in range(0, TILE_PX, 8):
        for x in range(0, TILE_PX, 8):
            if (x // 8 + y // 8) % 2 == 0:
                for dy in range(8):
                    for dx in range(8):
                        missing.putpixel((x + dx, y + dy), (248, 0, 248, 255))
    atlas.paste(missing, (0, 0))

    sprites = [[] for _ in range(MAX_TILES)]
    used = 0
    unmapped = []
    with zipfile.ZipFile(JAR) as zf:
        for block_id, name in enumerate(names):
            if name in SKIP_EXACT or name.startswith(SKIP_PREFIX):
                unmapped.append(name)
                continue
            if used + 1 >= MAX_TILES:
                break
            img = None
            for tex in candidates(name):
                img = load_tile(zf, tex)
                if img is not None:
                    break
            if img is None:
                unmapped.append(name)
                continue
            used += 1
            tx, ty = used % GRID, used // GRID
            atlas.paste(img, (tx * TILE_PX, ty * TILE_PX))
            sprites[used].append(block_id)

    atlas.save(os.path.join(OUT_DIR, "atlas_blocks.png"))
    with open(os.path.join(OUT_DIR, "sprites.json"), "w", encoding="utf-8") as fh:
        json.dump({
            "tile_count": GRID,
            "tile_px": TILE_PX,
            "sprites": sprites,
        }, fh)
    print("blocks=%d mapped=%d unmapped=%d -> %s/atlas_blocks.png"
          % (len(names), used, len(unmapped), OUT_DIR))
    print("first unmapped:", unmapped[:12])


if __name__ == "__main__":
    main()
