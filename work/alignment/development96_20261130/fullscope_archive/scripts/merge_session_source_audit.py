import json
import re
from pathlib import Path

base = Path('F:/Temp/mcx_java26_3_fullscope_20261129')
audit = json.loads((base / 'server_session_source_audit.json').read_text(encoding='utf-8'))
path = base / 'server_features.json'
catalogue = json.loads(path.read_text(encoding='utf-8'))
by_id = {row['feature_id']: row for row in audit['features']}
for row in catalogue['features']:
    report = by_id.get(row['feature_id'])
    if report is None:
        continue
    assert report['implementation_state'] == 'PARTIAL'
    row['implementation_state'] = report['implementation_state']
    row['rust_evidence'] = sorted(set(re.findall(r'rust_server/src/[A-Za-z0-9_/]+\.rs', '\n'.join(report['reachable_source']))))
    row['current_source_audit'] = {
        'evidence': 'server_session_source_audit.json',
        'source_head': audit['repository_head'],
        'reachable_callers': report['reachable_source'],
        'implemented': report['source_implemented'],
        'remaining': report['source_gaps_or_divergences'],
        'new_tests_run_for_audit': False,
        'gui_or_normal_account_evidence': 'NOT_RUN; recorded separately from implementation status.',
    }
    if row['feature_id'] == 'server.keepalive':
        row['current_source_audit']['remaining'].append('Root confirmed configuration keepalive writes to_le_bytes; Native network long must be big-endian.')
path.write_text(json.dumps(catalogue, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')
print('Merged 5 source audits; no implementation completion credit added.')
