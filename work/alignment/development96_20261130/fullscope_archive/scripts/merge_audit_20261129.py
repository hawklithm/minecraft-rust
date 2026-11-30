"""Merge the seven read-only subagent audits into the full-scope catalogue.

The audit reports are evidence files under F:/Temp; this script is a local
tool and its output (the updated catalogue) stays in the ignored work dir.
"""
import json
from pathlib import Path

ROOT = Path(r"D:\workspace\re_minecraft")
CAT = ROOT / "work" / "alignment" / "development95_20261129" / "RE_MINECRAFT_JAVA_26_3_FULL_FEATURE_CATALOGUE_2026-11-29.json"
EVID = Path(r"F:\Temp\mcx_java26_3_fullscope_20261129")
AUDIT_FILES = [
    "audit_client_even.json", "audit_client_odd.json",
    "audit_client_3.json", "audit_client_4.json",
    "audit_server_even.json", "audit_server_odd.json",
    "audit_world.json",
]

cat = json.loads(CAT.read_text(encoding="utf-8"))
audit = {}
for name in AUDIT_FILES:
    for row in json.loads((EVID / name).read_text(encoding="utf-8")):
        # Two client auditors independently covered the even half. Later files
        # (the odd half and the two dedicated half-B/A files) take precedence;
        # audit-client-2's file already includes all of its own corrections.
        audit[row["feature_id"]] = row

features = cat["features"]
ids = {f["feature_id"] for f in features}
if set(audit) != ids:
    missing = sorted(ids - set(audit))
    extra = sorted(set(audit) - ids)
    raise SystemExit(f"audit/catalogue mismatch: missing={missing[:5]} extra={extra[:5]}")

VALID = {"IMPLEMENTED", "PARTIAL", "MISSING", "UNKNOWN"}
counts = {}
domains = {}
for f in features:
    a = audit[f["feature_id"]]
    state = a["implementation_state"]
    if state not in VALID:
        raise SystemExit(f"invalid state {state!r} for {f['feature_id']}")
    f["implementation_state"] = state
    f["rust_evidence"] = a.get("rust_evidence", "")
    f["implementation_rationale"] = a.get("rationale", "")
    f["basic_unit_state"] = "CONFIRMED" if state != "UNKNOWN" else "NOT_RUN"
    d = f["domain"]
    domains.setdefault(d, {}).setdefault(state, 0)
    domains[d][state] += 1
    counts[state] = counts.get(state, 0) + 1

total = len(features)
implemented = counts.get("IMPLEMENTED", 0)
percent = round(100.0 * implemented / total, 2)

cat["catalogue_status"] = "FULL_SCOPE_CURRENT_SOURCE_AUDITED_2026-11-29"
cat["implementation_percentage"] = percent
cat["percentage_reason"] = (
    "All 253 canonical entries audited against current source by seven read-only subagents. "
    "Only IMPLEMENTED entries receive credit; PARTIAL and UNKNOWN receive none. "
    f"{implemented}/{total} entries have full production-contract evidence. "
    "The 98% phase-B gate is NOT met."
)
cat["summary"]["implementation_percentage"] = percent
cat["summary"]["states"] = counts
cat["summary"]["percentage_reason"] = cat["percentage_reason"]
cat["summary"]["domains"] = {
    domain: {
        "entries": sum(states.values()),
        "states": states,
        "implemented": states.get("IMPLEMENTED", 0),
        "percent": round(100.0 * states.get("IMPLEMENTED", 0) / sum(states.values()), 2),
    }
    for domain, states in sorted(domains.items())
}
cat["summary"]["audit_evidence"] = {
    "date": "2026-11-29",
    "files": AUDIT_FILES,
    "method": "7 read-only subagents, current-source production-caller evidence, no registry/test-count credit",
}
cat["development_validation"]["basic_tests_are_not_final_acceptance"] = True
cat["coverage_measure"]["current_percentage"] = percent
cat["coverage_measure"]["current_percentage_reason"] = cat["percentage_reason"]
cat["coverage_measure"]["granularity_review_open"] = False

CAT.write_text(json.dumps(cat, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
print(json.dumps({"total": total, "counts": counts, "percent": percent, "domains": cat["summary"]["domains"]}, ensure_ascii=False, indent=2))
