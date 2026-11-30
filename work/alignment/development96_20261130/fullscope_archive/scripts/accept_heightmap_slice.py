"""Root acceptance of the current heightmap source/data and targeted test artifacts."""
import hashlib
import json
from pathlib import Path
import re
import subprocess

ROOT = Path('D:/workspace/re_minecraft')
EVIDENCE = Path('F:/Temp/mcx_java26_3_fullscope_20261129/heightmap_export')
def sha(p):
    return hashlib.sha256(Path(p).read_bytes()).hexdigest()
receipt = json.loads((EVIDENCE/'cargo_test_receipt.json').read_text())
exe = Path(receipt['running_exe'])
assert sha(exe) == receipt['running_exe_sha256']
names = set()
for row in receipt['tests']:
    log = Path(row['stdout_file'])
    assert sha(log) == row['stdout_sha256'] and row['exit_code'] == 0
    text = log.read_text(encoding='utf-8', errors='replace')
    assert '0 failed' in text and 'test result: ok.' in text
    names.update(re.findall(r'^test (\S+) \.\.\. ok\s*$', text, re.MULTILINE))
assert len(names) == receipt['unique_tests_passed'] == 12, names
assert any('native_heightmaps_use_tags_fluids_and_state_overrides' in n for n in names)
assert any('updating_neighbor_column_preserves_waterlogged_cell_sharing_packed_long' in n for n in names)
paths = ['rust_server/src/main.rs', 'rust_server/src/worldgen.rs',
    'rust_server/src/block_interaction.rs', 'rust_server/src/heightmap_predicates.rs',
    'rust_server/data/heightmap_predicates_26_3.bin', 'tools/gen_heightmap_predicates.py']
source_rows = [dict(path=p, bytes=(ROOT/p).stat().st_size, sha256=sha(ROOT/p)) for p in paths]
data = (ROOT/paths[4]).read_bytes()
assert len(data)==35735 and data[:4]==b'HMP1'
assert int.from_bytes(data[4:8],'big')==777 and int.from_bytes(data[8:12],'big')==35723
export = json.loads((EVIDENCE/'receipt.json').read_text())
assert sha(ROOT/paths[4]) == export['output']['sha256'] == '32e4df4a83e07b954f731c3d2031fcbb77c26e1f0ae90fe1bfc753f156d523c1'
assert export['jar_sha256']=='a362163eec5d1612d520772bc16e5b39c09e3b234fdc045f56bf544284ee8ae6'
assert sha(ROOT/'rust_server/Cargo.lock') == receipt['lockfile_sha256_after']
check = subprocess.run(['git','diff','--check'], cwd=ROOT, capture_output=True, text=True)
assert check.returncode == 0, check.stdout+check.stderr
result = dict(result='ROOT_ACCEPTED_NATIVE_BUILTIN_HEIGHTMAP_IMPLEMENTATION',
    test_names=sorted(names), unique_basic_tests_passed=12,
    data_sha256=sha(ROOT/paths[4]), source_files=source_rows,
    test_artifact=dict(path=str(exe), sha256=sha(exe)),
    scope='Native built-in predicates and state-aware column updates only; no GUI or final gameplay parity claim',
    remaining='Custom datapack/tag reload integration remains open',
    unrelated_component_work_preserved=True, push=False)
out=EVIDENCE/'ROOT_ACCEPTANCE.json'
out.write_text(json.dumps(result,indent=2)+'\n')
print(json.dumps(dict(result=result['result'],unique_basic_tests_passed=12,source_paths=paths,data_sha256=result['data_sha256'])))
