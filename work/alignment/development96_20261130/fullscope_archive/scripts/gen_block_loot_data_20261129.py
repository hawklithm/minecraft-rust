import json
import zipfile
from collections import Counter
from pathlib import Path

jar = Path(r"D:/workspace/re_minecraft/work/server-26.3.jar")
out = Path(r"D:/workspace/re_minecraft/rust_server/src/loot_tables_data.rs")
prefix = "data/minecraft/loot_table/blocks/"
with zipfile.ZipFile(jar) as z:
    rows = []
    distributions = {key: Counter() for key in ("types", "entries", "conditions", "functions", "number_providers")}
    for filename in sorted(z.namelist()):
        if not filename.startswith(prefix) or not filename.endswith(".json"):
            continue
        name = filename[len(prefix):-5]
        text = z.read(filename).decode("utf-8")
        value = json.loads(text)
        distributions["types"][value.get("type", "<absent>")] += 1
        def walk(node):
            if isinstance(node, dict):
                if "type" in node and isinstance(node["type"], str):
                    kind = node["type"]
                    if kind.startswith("minecraft:item") or node.get("name") and kind not in ("minecraft:block",):
                        pass
                    if kind.rsplit(":", 1)[-1] in ("item", "alternatives", "sequence", "group", "empty", "tag", "loot_table", "dynamic"):
                        distributions["entries"][kind] += 1
                    elif kind.rsplit(":", 1)[-1] in ("all_of", "any_of", "inverted", "random_chance", "random_chance_with_looting", "table_bonus", "match_tool", "has_property", "entity_properties", "survives_explosion"):
                        distributions["conditions"][kind] += 1
                    elif kind.rsplit(":", 1)[-1] in ("sequence", "set_count", "set_item", "explosion_decay", "apply_bonus", "uniform_bonus_drops", "binomial", "limit_count"):
                        distributions["functions"][kind] += 1
                    elif kind.rsplit(":", 1)[-1] in ("uniform", "binomial", "constant"):
                        distributions["number_providers"][kind] += 1
                for v in node.values():
                    walk(v)
            elif isinstance(node, list):
                for v in node:
                    walk(v)
        walk(value)
        compact = json.dumps(value, ensure_ascii=False, separators=(",", ":"))
        assert '"##' not in compact
        rows.append(f'    ("{name}", r##"{compact}"##),')

report = Path(r"F:/Temp/mcx_java26_3_fullscope_20261129/native_block_loot_distribution_20261129.json")
report.write_text(json.dumps({k: dict(sorted(v.items())) for k, v in distributions.items()}, indent=2) + "\n", encoding="utf-8")
content = """//! Pinned vanilla 26.3 block loot-table JSON, extracted verbatim from
//! server-26.3.jar data/minecraft/loot_table/blocks/<name>.json.
//! Generated from the pinned jar; JSON values are unchanged, only whitespace is compacted.
//! Blocks intentionally absent from the jar have no loot table.

pub static BLOCK_LOOT_JSON: &[(&str, &str)] = &[
""" + "\n".join(rows) + """
];

pub fn table_for(name: &str) -> Option<&'static str> {
    BLOCK_LOOT_JSON.iter().find(|(n, _)| *n == name).map(|(_, j)| *j)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pinned_native_block_table_is_embedded_and_parses() {
        assert_eq!(BLOCK_LOOT_JSON.len(), %d);
        for (_, json) in BLOCK_LOOT_JSON {
            let _: serde_json::Value = serde_json::from_str(json).unwrap();
        }
        assert!(table_for("bedrock").is_none());
        assert!(table_for("stone").is_some());
        assert!(table_for("diamond_ore").is_some());
    }
}
""" % len(rows)
out.write_text(content, encoding="utf-8")
print(f"wrote {out}: {len(rows)} tables, {out.stat().st_size} bytes")
print(report)
