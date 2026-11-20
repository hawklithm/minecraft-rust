"""Generate fixed holder names from the actual runtime RegistryContextOracle."""
import json,sys
from pathlib import Path
source=Path(sys.argv[1]);target=Path(sys.argv[2]);data=json.loads(source.read_text(encoding='utf8'))
text='// Generated from actual26.3 BuiltInRegistries ids by E247 RegistryContextOracle.\n'
for name,constant in [('potion','POTION_NAMES'),('mob_effect','MOB_EFFECT_NAMES')]:
 rows=data[name];assert[r['id']for r in rows]==list(range(len(rows)))
 text+='pub const '+constant+': [&str; '+str(len(rows))+'] = [\n'+''.join('    '+json.dumps(r['name'])+',\n'for r in rows)+'];\n'
target.write_text(text,encoding='utf8')
