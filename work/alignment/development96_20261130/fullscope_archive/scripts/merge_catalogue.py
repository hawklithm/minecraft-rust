"""Validate and publish the local, untracked full-scope development catalogue."""
import collections
import hashlib
import json
from pathlib import Path
import shutil
import subprocess

SOURCE = Path('F:/Temp/mcx_java26_3_fullscope_20261129')
REPO = Path('D:/workspace/re_minecraft')
OUT = REPO / 'work/alignment/development95_20261129'
REQUIRED = {'feature_id', 'group', 'name', 'contract', 'native_evidence', 'rust_evidence',
            'implementation_state', 'basic_unit_state', 'legacy_task_ids', 'dependencies', 'variants'}
IMPL = {'UNKNOWN', 'MISSING', 'PARTIAL', 'IMPLEMENTED'}
UNIT = {'NOT_RUN', 'PASS', 'FAIL', 'PARTIAL'}
features, inputs, domain_counts = [], [], {}
for domain in ('client', 'server', 'world'):
    path = SOURCE / f'{domain}_features.json'
    raw = path.read_bytes()
    document = json.loads(raw)
    rows = document['features']
    assert rows
    for row in rows:
        assert REQUIRED <= row.keys(), (domain, row.get('feature_id'), REQUIRED-row.keys())
        assert row['feature_id'].startswith(domain + '.')
        assert row['implementation_state'] in IMPL
        assert row['basic_unit_state'] in UNIT
        assert isinstance(row['contract'], list) and row['contract'] and all(row['contract'])
        assert isinstance(row['native_evidence'], list) and row['native_evidence']
        assert isinstance(row['dependencies'], list)
        row.setdefault('scoring_role', 'feature')
        assert row['scoring_role'] in ('feature', 'subfeature')
        row['domain'] = domain
        row['catalogue_source'] = path.name
        if row['implementation_state'] == 'IMPLEMENTED':
            assert row['rust_evidence'] not in ('UNKNOWN', None, []), row['feature_id']
        features.append(row)
    domain_counts[domain] = dict(entries=len(rows),
        main_families=sum(row['scoring_role']=='feature' for row in rows),
        subfeatures=sum(row['scoring_role']=='subfeature' for row in rows),
        states=dict(collections.Counter(row['implementation_state'] for row in rows)))
    inputs.append(dict(path=path.name, bytes=len(raw), sha256=hashlib.sha256(raw).hexdigest()))

ids = [f['feature_id'] for f in features]
assert len(ids) == len(set(ids)), 'Duplicate canonical feature IDs'
id_set = set(ids)
for feature in features:
    parent = feature.get('parent_feature_id')
    if feature['scoring_role'] == 'subfeature':
        assert parent in id_set, (feature['feature_id'], parent)
        assert parent != feature['feature_id']
unresolved_dependencies = [dict(feature_id=f['feature_id'], dependency=d)
    for f in features for d in f['dependencies'] if d not in id_set]
native_registries = json.loads((SOURCE/'native_census/registries.json').read_text())
expected = {r['registry']: r['count'] for r in native_registries}
server = json.loads((SOURCE/'server_features.json').read_text())
mapping = server['registry_coverage']
assert len(mapping) == len(expected) == 95
assert {row['registry'] for row in mapping} == set(expected)
for row in mapping:
    assert row['expected_count'] == expected[row['registry']]
    if row.get('feature_id'):
        assert row['feature_id'] in id_set
    else:
        assert row.get('support_only_rationale'), row['registry']

contract = json.loads((SOURCE/'development_contract.json').read_text())
summary = dict(catalogue_entries=len(features),
    main_functional_families=sum(f['scoring_role']=='feature' for f in features),
    required_subfeatures=sum(f['scoring_role']=='subfeature' for f in features),
    domains=domain_counts, implementation_percentage=None,
    percentage_reason='Current-source implementation audit and catalogue completeness review remain open; UNKNOWN is not absent or completed.',
    native_registry_categories_accounted_for=len(mapping),
    unresolved_dependencies=unresolved_dependencies)
document = dict(schema_version=1, target=contract['target'],
    catalogue_status='FULL_SCOPE_BASELINE_DRAFT_IMPLEMENTATION_AUDIT_OPEN',
    phase=contract['phase'], user_direction=contract['user_direction'],
    native_scope=contract['native_scope'], implementation_credit=contract['implementation_credit'],
    coverage_measure=contract['coverage_measure'], development_validation=contract['development_validation'],
    execution_constraints=contract['execution_constraints'],
    native_census='native_census/summary.json', input_catalogues=inputs,
    summary=summary, features=sorted(features,key=lambda f:f['feature_id']),
    native_registry_coverage=mapping, resource_coverage=server.get('resource_coverage', []))
OUT.mkdir(parents=True, exist_ok=True)
for name in ('development_contract.json', 'client_features.json', 'server_features.json', 'world_features.json', 'client_completeness_inventory.json'):
    shutil.copyfile(SOURCE/name, OUT/name)
shutil.copytree(SOURCE/'native_census', OUT/'native_census', dirs_exist_ok=True)
destination = OUT / 'RE_MINECRAFT_JAVA_26_3_FULL_FEATURE_CATALOGUE_2026-11-29.json'
destination.write_text(json.dumps(document, ensure_ascii=False, indent=2)+'\n', encoding='utf-8')
assert subprocess.run(['git','check-ignore','--quiet','--',str(destination)],cwd=REPO).returncode == 0
receipt = dict(result='LOCAL_FULL_SCOPE_BASELINE_VALIDATED', output=str(destination),
    sha256=hashlib.sha256(destination.read_bytes()).hexdigest(), summary=summary,
    git_head=subprocess.check_output(['git','rev-parse','HEAD'],cwd=REPO,text=True).strip(),
    docs_tracked=False, production_functionality_completed_by_catalogue=False)
(SOURCE/'ROOT_CATALOGUE_BASELINE_RECEIPT.json').write_text(json.dumps(receipt,indent=2)+'\n')
print(json.dumps(receipt))
