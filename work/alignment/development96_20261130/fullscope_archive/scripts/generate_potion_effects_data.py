import json, pathlib, re
root = pathlib.Path(r'D:/workspace/re_minecraft')
context = pathlib.Path(r'F:/Temp/mcx_java26_3_fullscope_20261129')
raw = json.loads((context/'native_potion_effects_26_3.json').read_text())
refs = (root/'component_core/src/reference_names.rs').read_text()
def names(section):
    body = refs.split(f'pub const {section}', 1)[1].split('];', 1)[0]
    return [m.group(1) for m in re.finditer(r'"minecraft:([^"]+)"', body)]
potions = names('POTION_NAMES')
effects = names('MOB_EFFECT_NAMES')
if len(raw) != len(potions): raise SystemExit(f'raw potion table {len(raw)} != registry {len(potions)}')
rows = []
for i, potion in enumerate(raw):
    if potion['raw_id'] != i or potion['name'] != potions[i]: raise SystemExit(f'raw id/name mismatch at {i}: {potion}')
    encoded = []
    for effect in potion['effects']:
        path = effect['effect_field'].lower()
        if path not in effects: raise SystemExit(f'unknown Native MobEffect {path} for {potion}')
        encoded.append(f'PotionEffectPrototype {{ effect_id: {effects.index(path)}, duration: {effect["duration"]}, amplifier: {effect["amplifier"]} }}')
    rows.append('&[' + ', '.join(encoded) + ']')
text = '// Generated from fixed Java 26.3 Potions.<clinit> native javap dump.\n'
text += '// potion raw IDs follow component_core::registry_context::POTION_NAMES; effect IDs follow MOB_EFFECT_NAMES.\n'
text += '// Native jar SHA256: a362163eec5d1612d520772bc16e5b39c09e3b234fdc045f56bf544284ee8ae6\n'
text += 'use super::PotionEffectPrototype;\n\n'
text += 'pub const POTION_EFFECTS_26_3: [&[PotionEffectPrototype]; 46] = [\n'
for i, row in enumerate(rows): text += f'    // raw potion id {i}: {potions[i]}\n    {row},\n'
text += '];\n'
path = root/'rust_server/src/potion_effects_data.rs'
path.write_text(text)
print('generated', path, 'rows', len(rows), 'effect instances', sum(len(p['effects']) for p in raw))
