#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""E137: `Block#skipRendering` 互不渲染表（客户端 state → 组 + 遮挡位）。

取证（`work/jadx-out/sources`，26.3）：
  * `BlockBehaviour#skipRendering` 默认 false（L177-179）。
  * `Block.shouldRenderFace`（Block.java L312-321）：邻居的
    `getFaceOcclusionShape` 是满块，或 `state.skipRendering(neighbor, dir)`
    为 true 时不出面。
  * `HalfTransparentBlock#skipRendering`（L14-18）：`neighbor.is(this)`；
    `TransparentBlock extends HalfTransparentBlock`，所以玻璃/染色玻璃/
    遮光玻璃/冰/蓝冰/浮冰/黏液块/蜂蜜块/铜格栅都只和**同一种方块**互不渲染。
  * `IronBarsBlock#skipRendering`（L61-71）：铁栏杆族（铁栏杆、玻璃板、
    染色玻璃板、铜栏杆）之间 —— 竖直面永远互不渲染；水平面要求两边都朝
    该方向连接（需要 state 属性，客户端未建模，见边界）。
  * `PowderSnowBlock#skipRendering`（L52-57）：同方块。
  * `MangroveRootsBlock#skipRendering`（L27-29）：同方块且仅 Y 轴。
  * `LiquidBlock#skipRendering`（L114-116）：同种流体。
  * `LeavesBlock#skipRendering`（L47-52）只在 `cutoutLeaves=false`
    （快画质）生效；本客户端固定精细画质，故不写入。

产物 `work/mc-assets/state_skip.bin`：

```
magic "SKP1"
u32 state_count
state_count × u16:
    bits 0..=11  skip group（0 = 不参与）
    bit  15      no-occlusion（该 state 的 `getFaceOcclusionShape` 为空）
```

组号约定：`0x0001..` 半透明方块（每方块一组 = `is(this)`）；
`0x0100` 栏杆族；`0x0200` 细雪；`0x0300` 红树根；`0x0400/0x0401` 水/岩浆。
"""
import os
import struct
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ASSETS = os.path.join(HERE, "mc-assets")
BLOCK_STATES_TSV = os.path.join(HERE, "block_states.tsv")

COLORS = ("white", "orange", "magenta", "light_blue", "yellow", "lime",
          "pink", "gray", "light_gray", "cyan", "purple", "blue", "brown",
          "green", "red", "black")

HALF_TRANSPARENT = (
    ["glass", "tinted_glass", "ice", "frosted_ice", "blue_ice",
     "slime_block", "honey_block"]
    + ["%s_stained_glass" % c for c in COLORS]
    + ["copper_grate", "exposed_copper_grate", "weathered_copper_grate",
       "oxidized_copper_grate", "waxed_copper_grate",
       "waxed_exposed_copper_grate", "waxed_weathered_copper_grate",
       "waxed_oxidized_copper_grate"]
)

BARS = (
    ["iron_bars", "glass_pane"]
    + ["%s_stained_glass_pane" % c for c in COLORS]
    + ["copper_bars", "exposed_copper_bars", "weathered_copper_bars",
       "oxidized_copper_bars", "waxed_copper_bars", "waxed_exposed_copper_bars",
       "waxed_weathered_copper_bars", "waxed_oxidized_copper_bars"]
)

GROUP_BARS = 0x0100
GROUP_POWDER_SNOW = 0x0200
GROUP_MANGROVE_ROOTS = 0x0300
GROUP_WATER = 0x0400
GROUP_LAVA = 0x0401
NO_OCCLUSION = 0x8000


def read_blocks():
    rows = []
    with open(BLOCK_STATES_TSV, "r", encoding="utf-8") as fh:
        for line in fh:
            parts = line.rstrip("\n").split("\t")
            if len(parts) < 4:
                continue
            name = parts[1].split(":")[-1]
            rows.append((name, int(parts[2]), int(parts[3])))
    return rows


def main():
    rows = read_blocks()
    state_count = max(base + count for _n, base, count in rows)
    values = [0] * state_count
    known = set()

    def put(name, value, occludes=False):
        for n, base, count in rows:
            if n == name:
                for s in range(base, base + count):
                    values[s] = value | (NO_OCCLUSION if not occludes else 0)
                known.add(name)
                return
        sys.exit("block not found: %s" % name)

    # 半透明方块：每个方块一组（`neighborState.is(this)`），且不遮挡。
    group = 1
    for name in HALF_TRANSPARENT:
        put(name, group, occludes=False)
        group += 1
    for name in BARS:
        put(name, GROUP_BARS, occludes=False)
    put("powder_snow", GROUP_POWDER_SNOW)
    put("mangrove_roots", GROUP_MANGROVE_ROOTS)
    put("water", GROUP_WATER)
    put("lava", GROUP_LAVA)

    out = bytearray(b"SKP1")
    out += struct.pack("<I", state_count)
    for v in values:
        out += struct.pack("<H", v)
    os.makedirs(ASSETS, exist_ok=True)
    path = os.path.join(ASSETS, "state_skip.bin")
    with open(path, "wb") as fh:
        fh.write(out)
    print("wrote %s (%d bytes, %d states, %d named blocks)"
          % (path, len(out), state_count, len(known)))


if __name__ == "__main__":
    main()
