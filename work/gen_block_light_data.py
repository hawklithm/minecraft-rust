import sys
sys.stdout.reconfigure(encoding="utf-8")

# path -> (kind, value, Blocks.java line)  — evidence from work/light_level_sites.txt + lambda bodies
CONST = {  # state -> { return N; }
 "lava": 15, "brown_mushroom": 1, "torch": 14, "wall_torch": 14, "fire": 15,
 "soul_fire": 10, "soul_torch": 10, "soul_wall_torch": 10, "copper_torch": 14,
 "copper_wall_torch": 14, "glowstone": 15, "nether_portal": 11, "jack_o_lantern": 15,
 "glow_lichen": 7, "enchanting_table": 7, "brewing_stand": 1, "lava_cauldron": 15,
 "end_portal": 15, "end_portal_frame": 1, "dragon_egg": 1, "ender_chest": 7,
 "beacon": 15, "sea_lantern": 15, "end_rod": 14, "end_gateway": 15, "magma_block": 3,
 "conduit": 15, "lantern": 15, "soul_lantern": 10, "copper_lantern": 15,
 "shroomlight": 15, "crying_obsidian": 10, "cave_vines": 14, "cave_vines_plant": 14,
 "ochre_froglight": 15, "verdant_froglight": 15, "pearlescent_froglight": 15,
 "firefly_bush": 2, "sculk_sensor": 1, "sculk_catalyst": 6,
 "amethyst_cluster": 5, "large_amethyst_bud": 4, "medium_amethyst_bud": 2,
 "small_amethyst_bud": 1,
}
LITONLY = {  # litBlockEmission(n): LIT state ? n : 0
 "furnace": 13, "redstone_ore": 9, "redstone_torch": 7, "redstone_wall_torch": 7,
 "redstone_lamp": 15, "smoker": 13, "blast_furnace": 13, "campfire": 15,
 "soul_campfire": 10, "candle_cake": 3,
}
COPPER_BULB = {  # litBlockEmission(i) per weathering state (Blocks.java L1755-1772)
 "copper_bulb": 15, "exposed_copper_bulb": 12, "weathered_copper_bulb": 8, "oxidized_copper_bulb": 4,
}
# kind codes: 0 const, 1 lit-only, 2 light LEVEL prop, 3 candle LIT?3*CANDLES:0,
# 4 sea_pickle dead?0:3+3*PICKLES, 5 respawn_anchor floor(charge/4*15), 6 state-driven
rows = [(p, 0, v) for p, v in CONST.items()]
rows += [(p, 1, v) for p, v in LITONLY.items()]
rows += [(p, 1, v) for p, v in COPPER_BULB.items()]
rows += [("light", 2, 15)]
rows += [("candle", 3, 4)]
rows += [(f"{c}_candle", 3, 4) for c in ["orange", "magenta", "light_blue", "yellow", "lime", "pink", "gray", "light_gray", "cyan", "purple", "blue", "brown", "green", "red", "white"]]
rows += [("sea_pickle", 4, 12)]
rows += [("respawn_anchor", 5, 15)]
rows += [("trial_spawner", 6, 0), ("vault", 6, 0)]

out = []
out.append("// AUTO-GENERATED evidence: Blocks.java .lightLevel(...) call sites (work/light_level_sites.txt, 61 real sites).")
out.append("// kind: 0=const  1=litBlockEmission (LIT state ? v : 0)  2=light LEVEL property (1..15)")
out.append("//       3=candles (LIT ? 3*CANDLES : 0)  4=sea_pickle (dead?0 : 3+3*PICKLES)")
out.append("//       5=respawn_anchor (floor(charge/4*15))  6=state-driven (trial_spawner/vault, value at runtime)")
out.append(f"pub const BLOCK_LIGHT: [(&str, u8, u8); {len(rows)}] = [")
for p, k, v in rows:
    out.append(f'    ("{p}", {k}, {v}),')
out.append("];")
open(r"D:\workspace\re_minecraft\rust_server\src\block_light_data.rs", "w", encoding="utf-8").write("\n".join(out) + "\n")
# verify every path exists in the 1286-block registry
reg = set(l.split("\t")[1] for l in open(r"D:\workspace\re_minecraft\work\block_registry_full.txt", encoding="utf-8").read().splitlines() if l.strip())
missing = [p for p, _, _ in rows if p not in reg]
assert not missing, f"paths missing from block registry: {missing}"
print("emission rows:", len(rows), "all paths verified in 1286 registry")

# dampening overrides: LeavesBlock.getLightDampening -> 1 (14 leaf blocks, Blocks.java L221-260
# all extend LeavesBlock via Tinted/UntintedParticleLeavesBlock), snow -> 1 (Blocks.java L626
# forceSolidOff), TintedGlassBlock.getLightDampening -> 15 (L1641).
leaves = ["oak_leaves","spruce_leaves","birch_leaves","jungle_leaves","acacia_leaves","cherry_leaves",
          "dark_oak_leaves","pale_oak_leaves","mangrove_leaves","red_poplar_leaves","orange_poplar_leaves",
          "yellow_poplar_leaves","azalea_leaves","flowering_azalea_leaves"]
o2 = []
o2.append("// AUTO-GENERATED evidence: LeavesBlock.getLightDampening -> 1 (L86-88) for all 14 leaf blocks;")
o2.append("// TintedGlassBlock.getLightDampening -> 15 (L18-20). Everything else follows the base rule in")
o2.append("// BlockBehaviour.getLightDampening (L302-306): isSolidRender ? 15 : propagatesSkylightDown ? 0 : 1.")
o2.append("")
o2.append(f"pub const DAMPENING_OVERRIDES: [(&str, u8); {len(leaves)+2}] = [")
for p in leaves:
    o2.append(f'    ("{p}", 1),')
o2.append('    ("snow", 1),')
o2.append('    ("tinted_glass", 15),')
o2.append("];")
open(r"D:\workspace\re_minecraft\rust_server\src\light_dampening_data.rs", "w", encoding="utf-8").write("\n".join(o2) + "\n")
for p in leaves + ["snow", "tinted_glass"]:
    assert p in reg, f"dampening path {p} missing from registry"
print("dampening overrides:", len(leaves) + 2, "all paths verified")
