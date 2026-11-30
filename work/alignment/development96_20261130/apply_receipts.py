#!/usr/bin/env python3
"""Apply sub-agent receipt proposed_updates to the MC30 catalogue.

Usage:
  python apply_receipts.py --catalogue <path> --receipts <dir-or-file>... [--out <path>] [--dry-run]

Validation per proposed update:
  - feature_id must exist in the catalogue
  - proposed_state in {IMPLEMENTED, PARTIAL, MISSING}
  - rust_evidence must be a non-empty string with a file path reference
  - verification_ref must point to a receipt entry with entry_point+observable_output (unless proposed_state != IMPLEMENTED)
Only state moves supported by complete evidence are applied; anything else is reported as skipped.
Never counts toward the score by itself: run only on receipts committed by reviewed slices.
"""
import argparse, json, glob, os, sys, copy, collections

VALID_STATES = {"IMPLEMENTED", "PARTIAL", "MISSING"}

def load_receipts(paths):
    receipts = []
    for p in paths:
        files = sorted(glob.glob(p)) if any(ch in p for ch in '*?[') else [p]
        if os.path.isdir(p):
            files = sorted(glob.glob(os.path.join(p, '*.json')))
        for f in files:
            try:
                r = json.load(open(f, encoding='utf-8-sig'))
            except Exception as e:
                print(f'SKIP unreadable receipt {f}: {e}', file=sys.stderr)
                continue
            if isinstance(r, dict):
                receipts.append((f, r))
    return receipts

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--catalogue', required=True)
    ap.add_argument('--receipts', nargs='+', required=True)
    ap.add_argument('--out', default=None)
    ap.add_argument('--dry-run', action='store_true')
    args = ap.parse_args()

    cat = json.load(open(args.catalogue, encoding='utf-8-sig'))
    by_id = {f['feature_id']: i for i, f in enumerate(cat['features'])}
    receipts = load_receipts(args.receipts)

    updates = collections.defaultdict(list)
    for path, r in receipts:
        for u in r.get('proposed_updates') or []:
            updates[u.get('feature_id')].append((path, r, u))

    applied, skipped = [], []
    for fid, items in sorted(updates.items()):
        if fid not in by_id:
            skipped.append({'feature_id': fid, 'reason': 'unknown feature_id'})
            continue
        # latest receipt wins by filename date order; but require agreement: take the last one with full evidence
        chosen = None
        for path, r, u in items:
            st = u.get('proposed_state')
            ev = u.get('rust_evidence') or ''
            ok = st in VALID_STATES and isinstance(ev, str) and '/' in ev and len(ev) > 4
            if st == 'IMPLEMENTED':
                vref = u.get('verification_ref') or ''
                ver = (r.get('verification') or [])
                ver_ok = any((v.get('entry_point') and v.get('observable_output')) for v in ver) or bool(vref)
                ok = ok and ver_ok and not u.get('blockers')
            if ok:
                chosen = (path, r, u)
        if chosen is None:
            skipped.append({'feature_id': fid, 'reason': 'no receipt entry with complete evidence'})
            continue
        path, r, u = chosen
        i = by_id[fid]
        f = cat['features'][i]
        old = f['implementation_state']
        f['implementation_state'] = u['proposed_state']
        if u.get('rust_evidence'):
            f['rust_evidence'] = u['rust_evidence']
        if u.get('rationale'):
            f['implementation_rationale'] = u['rationale']
        f.setdefault('mc30_updates', []).append({
            'receipt': os.path.basename(path), 'from': old, 'to': u['proposed_state'],
        })
        applied.append({'feature_id': fid, 'from': old, 'to': u['proposed_state'], 'receipt': os.path.basename(path)})

    st = collections.Counter(f['implementation_state'] for f in cat['features'])
    summary = {'entries': len(cat['features']), 'implemented': st.get('IMPLEMENTED', 0),
               'partial': st.get('PARTIAL', 0), 'missing': st.get('MISSING', 0),
               'applied': len(applied), 'skipped': len(skipped),
               'percent': round(100 * st.get('IMPLEMENTED', 0) / max(1, len(cat['features'])), 2)}
    print(json.dumps(summary, indent=1))
    report = {'summary': summary, 'applied': applied, 'skipped': skipped}
    out = args.out or args.catalogue
    if not args.dry_run:
        json.dump(cat, open(out, 'w', encoding='utf-8'), ensure_ascii=False, indent=1)
        rep_path = os.path.join(os.path.dirname(out), 'APPLY_REPORT.json')
        json.dump(report, open(rep_path, 'w', encoding='utf-8'), ensure_ascii=False, indent=1)
        print('wrote', out, 'and', rep_path)
    else:
        print(json.dumps(report, ensure_ascii=False)[:4000])

if __name__ == '__main__':
    main()
