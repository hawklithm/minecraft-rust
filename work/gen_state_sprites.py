#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""E124: 把"方块 id"粒度的图集映射展开成"block-state id"粒度。

背景（E123 查出的错位）：客户端网格里存的是 **block-state id**（水=89、
泥土=10……共 35321 个），而 `sprites.json` 的键是 **方块 id**（water=36）。
用 state id 直接查方块表 → 水拿到的是 id 89 那个方块的贴图（粉色）——
这就是"水是粉色、贴图全错"的根因。

本脚本：
  1. 解析 `rust_server/src/blocks_data.rs` 的 BLOCK_DATA（注册表顺序 == 方块 id）；
  2. 解析 `rust_server/src/block_states_data.rs` 的 STATE_BASE
     （`state id = STATE_BASE[block] + 笛卡尔积下标`）；
  3. 反查 `work/mc-assets/sprites.json`（tile → [方块 id]）得到 方块 id → tile；
  4. 输出：
       work/mc-assets/sprites_by_state.bin  u16 LE × n_states（0 = 缺失贴图）
       work/mc-assets/fluids.json           流体的 state 区间（水/岩浆）
       work/mc-assets/state_sprites_meta.json  统计信息（便于测试断言）
"""
import json
import os
import re
import struct

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
BLOCKS_RS = os.path.join(ROOT, "rust_server", "src", "blocks_data.rs")
STATES_RS = os.path.join(ROOT, "rust_server", "src", "block_states_data.rs")
ASSETS = os.path.join(HERE, "mc-assets")

# 走"整块"渲染的流体；玻璃/树叶等后续再单独处理。
FLUIDS = ("water", "lava")


def parse_block_names() -> list:
    text = open(BLOCKS_RS, encoding="utf-8").read()
    body = re.search(r"pub const BLOCK_DATA: \[\(&str, f32, f32\); \d+\] = \[(.*?)\n\];",
                     text, re.S).group(1)
    return re.findall(r'\("([^"]+)"', body)


def parse_state_base() -> list:
    text = open(STATES_RS, encoding="utf-8").read()
    body = re.search(r"pub const STATE_BASE: \[u32; \d+\] = \[(.*?)\n\];", text, re.S).group(1)
    # 去掉 // 注释，避免把注释里的数字当成基址
    body = re.sub(r"//[^\n]*", "", body)
    body = re.sub(r"/\*.*?\*/", "", body, flags=re.S)
    return [int(x) for x in re.findall(r"\d+", body)]


def main() -> int:
    names = parse_block_names()
    bases = parse_state_base()
    assert len(names) == len(bases), f"blocks {len(names)} != bases {len(bases)}"
    n_states = bases[-1] + (0)  # 最后一个方块的基址 + 它的状态数由总量决定
    # STATE_BASE 只给基址，状态总数取最后一个方块的起点 + 1（单状态方块兜底）；
    # 真实总数从 state_props 的语义看是最后一个方块的状态数，这里用
    # "下一个基址 - 当前基址" 推出除最后一个之外的所有块的状态数。
    counts = [bases[i + 1] - bases[i] for i in range(len(bases) - 1)]
    last_count = 1
    n_states = bases[-1] + last_count

    tiles = json.load(open(os.path.join(ASSETS, "sprites.json"), encoding="utf-8"))["sprites"]
    block_tile = {}
    for tile, bucket in enumerate(tiles):
        for block_id in bucket:
            block_tile.setdefault(block_id, tile)

    table = bytearray(n_states * 2)
    missing = 0
    for block_id, base in enumerate(bases):
        count = counts[block_id] if block_id < len(counts) else last_count
        tile = block_tile.get(block_id, 0)
        if tile == 0:
            missing += count
        for k in range(count):
            state = base + k
            if state * 2 + 2 > len(table):
                table.extend(b"\x00\x00" * (state * 2 + 2 - len(table)))
            struct.pack_into("<H", table, state * 2, tile & 0xFFFF)

    open(os.path.join(ASSETS, "sprites_by_state.bin"), "wb").write(bytes(table))

    fluids = {}
    for name in FLUIDS:
        if name in names:
            idx = names.index(name)
            start = bases[idx]
            end = (bases[idx + 1] - 1) if idx + 1 < len(bases) else n_states - 1
            fluids[name] = {
                "block": idx,
                "states": [start, end],
                "tile": block_tile.get(idx, 0),
            }
    json.dump(fluids, open(os.path.join(ASSETS, "fluids.json"), "w", encoding="utf-8"),
              indent=2)
    # 客户端用的紧凑二进制：[u32 count][count x (u32 start, u32 end)]
    ranges = [v["states"] for v in fluids.values()]
    blob = struct.pack("<I", len(ranges))
    for start, end in ranges:
        blob += struct.pack("<II", start, end)
    open(os.path.join(ASSETS, "fluids.bin"), "wb").write(blob)

    meta = {
        "n_states": n_states,
        "n_blocks": len(names),
        "tiles_used": len(block_tile),
        "states_without_texture": missing,
        "fluids": fluids,
    }
    json.dump(meta, open(os.path.join(ASSETS, "state_sprites_meta.json"), "w", encoding="utf-8"),
              indent=2)
    print(json.dumps(meta, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
