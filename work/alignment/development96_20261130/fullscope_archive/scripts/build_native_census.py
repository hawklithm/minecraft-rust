"""Inventory pinned vanilla inputs; does not launch Java, a client, or a server."""
from collections import Counter
import hashlib
import json
from pathlib import Path
import zipfile

ROOT = Path('D:/workspace/re_minecraft')
OUT = Path('F:/Temp/mcx_java26_3_fullscope_20261129/native_census')
REPORTS = ROOT / 'work/alignment/remaining_20261120/R00.2/20261120_E226_scope/generated/reports'
PINS = {
    ROOT / 'work/server-libs/server-26.3.jar': 'a362163eec5d1612d520772bc16e5b39c09e3b234fdc045f56bf544284ee8ae6',
    ROOT / 'work/client-26.3.jar': '4508d006323f24fa02876310c192d739af56516eb259000ac50f0909a68c9a2d',
    REPORTS / 'registries.json': '51f62d56f8bd0e9134ee88dd9226b64e9e56cf6a32377540d44291bf47ecdac6',
    REPORTS / 'commands.json': '776c67b0209b88fabc20cd609d9e9967e147194f1f6dc165daaf2972fa1eae6e',
    REPORTS / 'blocks.json': '7a0de8aaf7b04d00c40b8ffdc4cfe75184cff2e821d336a020573201867105a4',
}

def digest(data):
    return hashlib.sha256(data).hexdigest()

def write(name, value):
    path = OUT / name
    assert not path.exists(), path
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')

def main():
    OUT.mkdir(parents=True, exist_ok=True)
    sources = []
    for path, expected in PINS.items():
        raw = path.read_bytes()
        assert digest(raw) == expected, path
        sources.append(dict(path=str(path), bytes=len(raw), sha256=expected))
    registries = json.loads((REPORTS / 'registries.json').read_text())
    registry_rows = []
    for key, registry in sorted(registries.items()):
        entries = registry['entries']
        ids = [entry['protocol_id'] for entry in entries.values()]
        assert len(ids) == len(set(ids)), key
        registry_rows.append(dict(registry=key, count=len(entries), entries=entries,
            default=registry.get('default'), source=str(REPORTS / 'registries.json')))
    commands = json.loads((REPORTS / 'commands.json').read_text())
    command_rows = []
    def walk(node, prefix):
        for name, child in sorted(node.get('children', {}).items()):
            path = prefix + [name]
            command_rows.append(dict(path=path, type=child.get('type'),
                executable=child.get('executable', False), parser=child.get('parser'),
                redirect=child.get('redirect'), properties=child.get('properties')))
            walk(child, path)
    walk(commands, [])
    blocks = json.loads((REPORTS / 'blocks.json').read_text())
    block_rows = []
    all_states = []
    for name, data in sorted(blocks.items()):
        states = data['states']
        all_states.extend(state['id'] for state in states)
        block_rows.append(dict(block=name, state_count=len(states),
            properties=data.get('properties', {}), states=states))
    assert len(all_states) == len(set(all_states))
    jars = []
    for label, path in [('server', ROOT/'work/server-libs/server-26.3.jar'),
                        ('client', ROOT/'work/client-26.3.jar')]:
        with zipfile.ZipFile(path) as jar:
            version = json.loads(jar.read('version.json'))
            assert version['id'] == '26.3' and version['protocol_version'] == 777
            members = [info.filename for info in jar.infolist() if not info.is_dir()]
            classes = sorted(p for p in members if p.endswith('.class'))
            top_classes = [p for p in classes if '$' not in p.rsplit('/', 1)[-1]]
            assets = sorted(p for p in members if p.startswith('assets/'))
            data = sorted(p for p in members if p.startswith('data/'))
            packages = Counter('/'.join(p.split('/')[:5]) for p in top_classes)
            resource_families = Counter('/'.join(p.split('/')[:3]) for p in assets + data)
            jars.append(dict(label=label, path=str(path), sha256=PINS[path], version=version,
                classes=classes, top_level_classes=top_classes, assets=assets, data=data,
                package_counts=dict(sorted(packages.items())),
                resource_family_counts=dict(sorted(resource_families.items()))))
    write('sources.json', sources)
    write('registries.json', registry_rows)
    write('commands.json', dict(root_commands=sorted(commands.get('children', {})), nodes=command_rows))
    write('blocks.json', block_rows)
    write('jars.json', jars)
    summary = dict(version='26.3', protocol=777, all_source_pins_match=True,
        registry_count=len(registry_rows), registry_entry_count=sum(r['count'] for r in registry_rows),
        command_count=len(commands.get('children', {})), command_node_count=len(command_rows),
        block_count=len(block_rows), block_state_count=len(all_states),
        jars=[dict(label=j['label'], classes=len(j['classes']), top_level_classes=len(j['top_level_classes']),
                   assets=len(j['assets']), data=len(j['data'])) for j in jars],
        scope='Native input census and catalogue completeness anchors; counts are not implementation percentages')
    write('summary.json', summary)
    print(json.dumps(summary))

if __name__ == '__main__':
    main()
