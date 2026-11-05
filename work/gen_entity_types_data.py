import sys
sys.stdout.reconfigure(encoding="utf-8")
CAT = {"MONSTER":0,"CREATURE":1,"AMBIENT":2,"AXOLOTLS":3,"UNDERGROUND_WATER_CREATURE":4,"WATER_CREATURE":5,"WATER_AMBIENT":6,"MISC":7}
FLAG = {"save":1,"summon":2,"fire":4,"peaceful":8,"deltas":16,"farspawn":32}

rows = []
for line in open(r"D:\workspace\re_minecraft\work\entity_types_full.txt", encoding="utf-8").read().splitlines():
    i, path, cat, w, h, eye, track, up, flags, sds = line.split("\t")
    fl = 0
    for f in [x for x in flags.split(",") if x]:
        fl |= FLAG[f]
    rows.append((path, CAT[cat], float(w), float(h),
                 None if eye == "None" else float(eye),
                 int(track), int(up), fl,
                 None if sds == "None" else float(sds)))

out = []
out.append("// AUTO-GENERATED from EntityTypes.java / EntityTypeIds.java (decompiled server-26.3.jar).")
out.append("// Field order == entity-type registry ID (acacia_boat=0 ... fishing_bobber=160).")
out.append("// Row: (path, mobCategory, width, height, eyeHeight?, clientTrackingRange, updateInterval (u32::MAX=noUpdateInterval), flags, spawnDimensionsScale?)")
out.append("// flags bits: 1=noSave 2=noSummon 4=fireImmune 8=!peaceful 16=!trackDeltas 32=canSpawnFarFromPlayer")
out.append("// Non-literal id: ITEM = DecoratedPotBlockEntity.TAG_ITEM = \"item\" (L29). Do not edit by hand.")
out.append("")
out.append(f"pub const ENTITY_DATA: [(&str, u8, f32, f32, Option<f32>, u32, u32, u8, Option<f32>); {len(rows)}] = [")
for p, c, w, h, e, t, u, fl, s in rows:
    es = "None" if e is None else f"Some({e})"
    ss = "None" if s is None else f"Some({s})"
    out.append(f'    ("{p}", {c}, {w}, {h}, {es}, {t}, {u}, {fl}, {ss}),')
out.append("];")
open(r"D:\workspace\re_minecraft\rust_server\src\entity_types_data.rs", "w", encoding="utf-8").write("\n".join(out) + "\n")
print("entity_types_data rows:", len(rows))

sers = [l.split("\t")[1] for l in open(r"D:\workspace\re_minecraft\work\entity_data_serializers_order.txt", encoding="utf-8").read().splitlines()]
o2 = []
o2.append("// AUTO-GENERATED from EntityDataSerializers.java static block (decompiled server-26.3.jar).")
o2.append("// Order == registerSerializer(...) call order == metadata serializer wire ID (BYTE=0 ... DYE_COLOR=43).")
o2.append("// NOTE: this is NOT field declaration order (e.g. BLOCK_STATE declares early but registers at 14). Do not edit by hand.")
o2.append("")
o2.append(f"pub const SERIALIZER_NAMES: [&str; {len(sers)}] = [")
for i, n in enumerate(sers):
    o2.append(f'    "{n}", // {i}')
o2.append("];")
open(r"D:\workspace\re_minecraft\rust_server\src\entity_data_serializers_data.rs", "w", encoding="utf-8").write("\n".join(o2) + "\n")
print("serializers:", len(sers))
