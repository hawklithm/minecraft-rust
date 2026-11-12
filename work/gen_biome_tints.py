#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""E125: 生成"群系 → 染色颜色"表，供客户端 mesher 给带 `tintindex` 的面染色。

原版链路（已逐条取证）：
  `BiomeColors.GRASS_COLOR_RESOLVER`  → `Biome.getGrassColor(x, z)`
  `Biome.getGrassColor` = `grassColorModifier().modifyColor(x, z, baseGrassColor)`
  `baseGrassColor` = `grassColorOverride`（有则直用）否则 `GrassColor.get(temp, rain)`
  `GrassColor.get(temp, rain)` = `ColorMapColorUtil.get(temp, rain, pixels, -65281)`
      x = (int)((1 - temp) * 255) ; y = (int)((1 - rain*temp) * 255)
      index = (y << 8) | x        ; pixels[index]  （colormap/grass.png）
  `temp = clamp(climateSettings.temperature, 0, 1)`, `rain = clamp(downfall, 0, 1)`

  群系混合（`ClientLevel.calculateBlockTint`，默认 biomeBlendRadius = 2）：
  在 (x±r, z±r) 的 (2r+1)² 个方块上取每个群系的颜色，按 RGB 分量求和后
  各自整除 (2r+1)²。

产出 `work/mc-assets/biome_tints.bin`：
  magic 'BTN1' | u32 count
  count × { u32 biome_id, u8[3] grass, u8[3] foliage, u8[3] dry_foliage,
            u8[3] water, u8 grass_modifier }
  grass_modifier: 0 = none, 1 = swamp, 2 = dark_forest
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
ASSETS = os.path.join(HERE, "mc-assets")
SERVER_JAR = os.path.join(HERE, "server-26.3.jar")
CLIENT_JAR = os.path.join(HERE, "client-26.3.jar")

BIOME_JSON_PREFIX = "data/minecraft/worldgen/biome/"

# `FoliageColor.FOLIAGE_DEFAULT` = -12012264（0xFF48B518）
FOLIAGE_DEFAULT = 0xFF48B518
# `GrassColor.get` 的 defaultMapColor = -65281（0xFFFF00FF）
GRASS_DEFAULT = 0xFFFF00FF
# `DryFoliageColor` 默认值（BlockTintSources$7 的 ldc -10732494）
DRY_FOLIAGE_DEFAULT = 0xFF5C6B3C

# `BiomeSpecialEffects.GrassColorModifier` 的枚举序（javap 常量池顺序）
GRASS_MODIFIERS = {"none": 0, "dark_forest": 1, "swamp": 2}

# 已知群系全局 id（`work/FINDINGS_LEDGER.md` E46：BiomeData.bootstrap 注册序）
BIOME_ORDER_JSON = os.path.join(HERE, "..", "rust_server", "data", "biome_registry.json")


def load_colormap(name):
    with zipfile.ZipFile(CLIENT_JAR) as z:
        data = z.read("assets/minecraft/textures/colormap/%s.png" % name)
    img = Image.open(io.BytesIO(data)).convert("RGB")
    if img.size != (256, 256):
        raise SystemExit("colormap %s is %s, expected 256x256" % (name, img.size))
    return img.load()


def colormap_color(pixels, temp, rain, default):
    """`ColorMapColorUtil.get` 的逐字移植。"""
    x = int((1.0 - temp) * 255.0)
    y = int((1.0 - rain * temp) * 255.0)
    index = (y << 8) | x
    if index >= 256 * 256:
        return default
    r, g, b = pixels[index % 256, index // 256]
    return 0xFF000000 | (r << 16) | (g << 8) | b


def clamp01(v):
    return max(0.0, min(1.0, float(v)))


def parse_hex_color(text, default):
    if not isinstance(text, str):
        return default
    m = re.match(r"^#([0-9a-fA-F]{6})$", text.strip())
    if not m:
        return default
    return 0xFF000000 | int(m.group(1), 16)


def biome_ids():
    """群系名 → 全局注册 id（注册序来自 server 侧 BiomeData.bootstrap）。"""
    with io.open(BIOME_ORDER_JSON, encoding="utf-8") as fh:
        reg = json.load(fh)
    return {name: i for i, name in enumerate(reg["order"])}


def main():
    grass_px = load_colormap("grass")
    foliage_px = load_colormap("foliage")
    dry_px = load_colormap("dry_foliage")

    ids = biome_ids()
    rows = {}
    with zipfile.ZipFile(SERVER_JAR) as z:
        names = [n for n in z.namelist()
                 if n.startswith(BIOME_JSON_PREFIX) and n.endswith(".json")]
        for path in names:
            short = path[len(BIOME_JSON_PREFIX):-5]
            data = json.loads(z.read(path).decode("utf-8"))
            temp = clamp01(data.get("temperature", 0.5))
            rain = clamp01(data.get("downfall", 0.5))
            effects = data.get("effects") or {}

            grass = parse_hex_color(effects.get("grass_color"), None)
            if grass is None:
                grass = colormap_color(grass_px, temp, rain, GRASS_DEFAULT)
            foliage = parse_hex_color(effects.get("foliage_color"), None)
            if foliage is None:
                foliage = colormap_color(foliage_px, temp, rain, FOLIAGE_DEFAULT)
            dry = parse_hex_color(effects.get("dry_foliage_color"), None)
            if dry is None:
                dry = colormap_color(dry_px, temp, rain, DRY_FOLIAGE_DEFAULT)
            water = parse_hex_color(effects.get("water_color"), 0xFF3F76E4)
            modifier = GRASS_MODIFIERS.get(effects.get("grass_color_modifier") or "none", 0)

            if short not in ids:
                continue
            rows[ids[short]] = (grass, foliage, dry, water, modifier)

    missing = [n for n, i in ids.items() if i not in rows]
    if missing:
        print("WARNING: biomes without json:", missing)

    os.makedirs(ASSETS, exist_ok=True)
    out = bytearray()
    out += b"BTN1"
    count = max(rows) + 1 if rows else 0
    out += struct.pack("<I", count)
    for i in range(count):
        g, f, d, w, mod = rows.get(i, (GRASS_DEFAULT, FOLIAGE_DEFAULT,
                                       DRY_FOLIAGE_DEFAULT, 0xFF3F76E4, 0))
        out += struct.pack("<I", i)
        for color in (g, f, d, w):
            out += bytes(((color >> 16) & 0xFF, (color >> 8) & 0xFF, color & 0xFF))
        out += bytes([mod])

    with open(os.path.join(ASSETS, "biome_tints.bin"), "wb") as fh:
        fh.write(out)

    meta = {
        "count": count,
        "bytes": len(out),
        "samples": {},
    }
    by_name = {n: i for n, i in ids.items()}
    for name in ("plains", "forest", "ocean", "desert", "swamp",
                 "dark_forest", "snowy_plains", "jungle", "badlands", "cherry_grove"):
        if name in by_name:
            i = by_name[name]
            g, f, d, w, mod = rows[i]
            meta["samples"][name] = {
                "id": i,
                "grass": "#%06x" % (g & 0xFFFFFF),
                "foliage": "#%06x" % (f & 0xFFFFFF),
                "water": "#%06x" % (w & 0xFFFFFF),
                "modifier": mod,
            }
    with open(os.path.join(ASSETS, "biome_tints_meta.json"), "w", encoding="utf-8") as fh:
        json.dump(meta, fh, indent=1, ensure_ascii=False)

    print("biomes=%d bytes=%d -> %s/biome_tints.bin" % (count, len(out), ASSETS))
    print(json.dumps(meta["samples"], indent=1, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())
