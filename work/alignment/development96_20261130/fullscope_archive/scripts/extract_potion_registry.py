import json, pathlib, re
native = pathlib.Path(r'F:/Temp/mcx_java26_3_fullscope_20261129/potion_registry_native_javap.txt').read_text()
ref = pathlib.Path(r'D:/workspace/re_minecraft/component_core/src/reference_names.rs').read_text()
name_block = ref.split('pub const POTION_NAMES', 1)[1].split('];', 1)[0]
names = re.findall(r'"minecraft:([^"]+)"', name_block)
lines = native.splitlines()
starts = [i for i, line in enumerate(lines) if 'PotionIds.' in line]
output = []
for raw_id, start in enumerate(starts):
    block = lines[start:starts[raw_id + 1] if raw_id + 1 < len(starts) else len(lines)]
    field = re.search(r'PotionIds\.([A-Z_]+)', lines[start]).group(1).lower()
    potion_name = next((m.group(1) for line in block if (m := re.search(r'// String ([a-z_]+)$', line))), '')
    effects = []
    for i, line in enumerate(block):
        match = re.search(r'MobEffects\.([A-Z_]+):', line)
        if not match:
            continue
        ctor = next((j for j in range(i + 1, min(i + 20, len(block))) if 'MobEffectInstance."<init>"' in block[j]), None)
        if ctor is None:
            continue
        two = 'Holder;II)V' in block[ctor]
        one = 'Holder;I)V' in block[ctor]
        if not (one or two):
            continue
        values = []
        for ins in block[i + 1:ctor]:
            if m := re.search(r'iconst_m1', ins): values.append(-1)
            elif m := re.search(r'iconst_([0-5])', ins): values.append(int(m.group(1)))
            elif m := re.search(r'(?:bipush|sipush)\s+(-?\d+)', ins): values.append(int(m.group(1)))
            elif m := re.search(r'ldc(?:_w)?\s+#\d+\s+// int (-?\d+)', ins): values.append(int(m.group(1)))
        if len(values) < (2 if two else 1):
            raise RuntimeError((field, match.group(1), block[i:ctor]))
        effects.append({'effect_field': match.group(1), 'duration': values[-2] if two else values[-1], 'amplifier': values[-1] if two else 0})
    output.append({'raw_id': raw_id, 'name': names[raw_id] if raw_id < len(names) else None, 'potion_name': potion_name, 'effects': effects})
path = pathlib.Path(r'F:/Temp/mcx_java26_3_fullscope_20261129/native_potion_effects_26_3.json')
path.write_text(json.dumps(output, indent=2) + '\n')
print('entries', len(output), 'with effects', sum(bool(e['effects']) for e in output), 'output', path)
