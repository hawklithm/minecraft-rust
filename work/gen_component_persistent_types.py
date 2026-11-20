"""Generate persistent removal availability from actual native codec probes."""
import json,sys
from pathlib import Path
source=Path(sys.argv[1]);target=Path(sys.argv[2]);rows=json.loads(source.read_text(encoding='utf8'))
assert len(rows)==122 and sorted(int(r['name'].split('_')[1])for r in rows)==list(range(122))
ids=[int(r['name'].split('_')[1])for r in rows if r['accepted']]
target.write_text('// Generated from actual26.3 DataComponentPatch.CODEC removal probes; E245 official_removal_types.json.\n// A persistent removal codec does not imply an implemented added-value codec.\npub const PERSISTENT_COMPONENTS: [u32; '+str(len(ids))+'] = [\n    '+', '.join(map(str,ids))+'\n];\n',encoding='utf8')
