"""Update catalogue states for entries materially advanced after the 2026-11-29 audit."""
import json
from pathlib import Path

CAT = Path(r"D:\workspace\re_minecraft\work\alignment\development95_20261129\RE_MINECRAFT_JAVA_26_3_FULL_FEATURE_CATALOGUE_2026-11-29.json")
cat = json.loads(CAT.read_text(encoding="utf-8"))

# Conservative updates: only entries whose named contract is now backed by a
# real production path in committed source. Remaining guards keep them PARTIAL.
changes = {
    "server.sleep": ("PARTIAL", "rust_server/src/block_interaction.rs: try_start_sleeping/stop_sleeping/bed_respawn + world tick dawn skip; rust_server/src/connection.rs: SB 66 bed entry + SB 42 action 0 wake"),
    "world.portals.geometry": ("PARTIAL", "rust_server/src/portals.rs: PortalShape frame search + createPortalBlocks; rust_server/src/block_interaction.rs: try_light_portal from flint_and_steel"),
    "world.gamerules.registry": ("PARTIAL", "rust_server/src/block_interaction.rs: 9 rule consumers now restored on load incl. water/lava source conversion"),
    "world.weather.cycle": ("PARTIAL", "rust_server/src/block_interaction.rs + mob_ai.rs: rain extinguishes mob fire; still no lightning/crop effects"),
}
for feature in cat["features"]:
    if feature["feature_id"] in changes:
        state, evidence = changes[feature["feature_id"]]
        feature["implementation_state"] = state
        feature["rust_evidence"] = evidence
        feature["implementation_rationale"] = "Updated after audit-closing slices; see task list and acceptance JSON files."

counts = {}
domains = {}
for f in cat["features"]:
    state = f["implementation_state"]
    counts[state] = counts.get(state, 0) + 1
    d = f["domain"]
    domains.setdefault(d, {}).setdefault(state, 0)
    domains[d][state] += 1
total = len(cat["features"])
percent = round(100.0 * counts.get("IMPLEMENTED", 0) / total, 2)
cat["implementation_percentage"] = percent
cat["percentage_reason"] = (
    f"Current-source audit plus post-audit slice updates. {counts.get('IMPLEMENTED',0)}/{total} entries "
    "have full production-contract evidence; PARTIAL/UNKNOWN receive no credit. 98% gate not met."
)
cat["summary"]["implementation_percentage"] = percent
cat["summary"]["states"] = counts
cat["summary"]["percentage_reason"] = cat["percentage_reason"]
cat["summary"]["domains"] = {
    d: {
        "entries": sum(s.values()),
        "states": s,
        "implemented": s.get("IMPLEMENTED", 0),
        "percent": round(100.0 * s.get("IMPLEMENTED", 0) / sum(s.values()), 2),
    }
    for d, s in sorted(domains.items())
}
cat["coverage_measure"]["current_percentage"] = percent
cat["coverage_measure"]["current_percentage_reason"] = cat["percentage_reason"]
CAT.write_text(json.dumps(cat, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
print(json.dumps({"counts": counts, "percent": percent}, ensure_ascii=False))
