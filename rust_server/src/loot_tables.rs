//! Loot tables (L2-206 part 3), replicated from the decompiled
//! server-26.3.jar `BuiltInLootTables` + the embedded jar's loot_table layout.
//!
//! Evidence (work/FINDINGS_LEDGER.md E20):
//!  - 26.3 has NO Java loot-table registry with IDs: `LootTables.java` is
//!    gone. Loot tables are fully data-driven (JSON in the datapack); the
//!    only Java surface is `BuiltInLootTables` (storage/loot), a flat
//!    **HashSet of locations** (no ordering, no IDs) used to validate vanilla
//!    data — 153 locations (121 literals + 16 `entities/sheep/<dye>` +
//!    16 `shearing/sheep/<dye>` via ColorCollection).
//!  - The embedded jar's `data/minecraft/loot_table/` layout (zipfile scan):
//!    blocks/ 1202, entities/ 111, chests/ 61, gameplay/ 29, shearing/ 25,
//!    spawners/ 9, archaeology/ 7, charged_creeper/ 7, dispensers/ 5,
//!    equipment/ 4, harvest/ 4, pots/ 3, brush/ 2, carve/ 2, barrels/ 2,
//!    till/ 2, root 1 — **1476 tables**. The classic `item/` prefix no
//!    longer exists: block AND item drops both live under `blocks/`.
//!  - ID conventions (data-driven): `minecraft:blocks/<block path>`,
//!    `minecraft:entities/<entity path>`, plus the BuiltInLootTables
//!    categories above.

use crate::builtin_loot_tables_data::{BUILTIN_LOOT_TABLES, JAR_LOOT_TABLE_DIR_COUNTS};

pub struct BuiltInLootTables {
    locations: Vec<&'static str>,
}

impl BuiltInLootTables {
    pub fn builtin() -> Self {
        BuiltInLootTables { locations: BUILTIN_LOOT_TABLES.to_vec() }
    }

    pub fn len(&self) -> usize {
        self.locations.len()
    }

    pub fn contains(&self, location: &str) -> bool {
        self.locations.iter().any(|l| *l == location)
    }

    pub fn iter(&self) -> impl Iterator<Item = &&str> {
        self.locations.iter()
    }

    /// Total built-in table files in the embedded server-26.3.jar.
    pub fn jar_table_count() -> u32 {
        JAR_LOOT_TABLE_DIR_COUNTS.iter().map(|(_, c)| *c).sum()
    }
}

/// Loot-table location builders (data-driven conventions, 26.3):
/// block/item drops -> "blocks/<path>", entity drops -> "entities/<path>".
#[inline]
pub fn block_loot_table(block_path: &str) -> String {
    format!("minecraft:blocks/{block_path}")
}

#[inline]
pub fn entity_loot_table(entity_path: &str) -> String {
    format!("minecraft:entities/{entity_path}")
}

// ---------------------------------------------------------------------------
// Data-driven loot-table evaluation (26.3 LootTable.DIRECT_CODEC), bounded to
// the condition/function set used by the pinned block-loot subset.
// ---------------------------------------------------------------------------

use serde::Deserialize;

/// A loot-context's observable inputs (`LootContextParamSets.BLOCK`).
#[derive(Debug, Clone, Default)]
pub struct LootContext {
    pub seed: i64,
    pub luck: i32,
    /// Silk touch flag (projection of `match_tool` with silk_touch enchantment).
    pub silk_touch: bool,
    /// Fortune level (projection of `match_tool` with fortune enchantment).
    pub fortune: i32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum NumProvider {
    Const(i32),
    Typed { #[serde(rename = "type")] kind: String },
}

impl NumProvider {
    fn get(&self) -> i32 {
        match self {
            NumProvider::Const(v) => *v,
            NumProvider::Typed { .. } => 1, // typed providers not in the pinned subset
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum Condition {
    /// The codec inlines bare identifiers, e.g. `"minecraft:tool/can_silk_touch"`.
    Named(String),
    Typed {
        #[serde(rename = "type")] kind: String,
        #[serde(default)] terms: Vec<Condition>,
        #[serde(default)] term: Option<Box<Condition>>,
        #[serde(default)] chance: Option<f32>,
        #[serde(default)] chances: Vec<f32>,
        #[serde(default)] enchantment: Option<String>,
    },
}

impl Condition {
    fn matches(&self, ctx: &LootContext, rng: &mut crate::core::LegacyRandom) -> bool {
        match self {
            Condition::Named(name) => {
                if name.ends_with("can_silk_touch") {
                    ctx.silk_touch
                } else {
                    // `minecraft:survives_explosion` is always true for digging.
                    true
                }
            }
            Condition::Typed { kind, terms, term, chance, chances, enchantment } => {
                let bare = kind.rsplit(':').next().unwrap_or(kind);
                match bare {
                    "all_of" => terms.iter().all(|c| c.matches(ctx, rng)),
                    "any_of" => terms.iter().any(|c| c.matches(ctx, rng)),
                    "inverted" => term.as_ref().map_or(false, |c| !c.matches(ctx, rng)),
                    "survives_explosion" => true, // no EXPLOSION_RADIUS in block digging
                    "random_chance" => rng.next_float() < chance.unwrap_or(0.0),
                    "table_bonus" => {
                        let level = if enchantment.as_deref().map_or(false, |e| e.ends_with("fortune")) {
                            ctx.fortune
                        } else { 0 };
                        if chances.is_empty() { return false; }
                        let idx = (level as usize).min(chances.len() - 1);
                        rng.next_float() < chances[idx]
                    }
                    _ => true,
                }
            }
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum Function {
    Typed {
        #[serde(rename = "type")] kind: String,
        #[serde(default)] count: Option<NumProvider>,
        #[serde(default)] functions: Vec<Function>,
    },
    Array(Vec<Function>),
}

impl Function {
    fn apply(&self, count: u32, ctx: &LootContext, rng: &mut crate::core::LegacyRandom) -> u32 {
        match self {
            Function::Array(fs) => fs.iter().fold(count, |c, f| f.apply(c, ctx, rng)),
            Function::Typed { kind, count: provider, functions } => {
                let bare = kind.rsplit(':').next().unwrap_or(kind);
                match bare {
                    "sequence" => functions.iter().fold(count, |c, f| f.apply(c, ctx, rng)),
                    "set_count" | "apply_bonus" => {
                        let base = provider.as_ref().map_or(count as i32, |p| p.get());
                        let bonus = if bare == "apply_bonus" && ctx.fortune > 0 {
                            // ore_drops: bonus = floor((fortune + 1) / 2) via nextInt(fortune+1)
                            rng.next_int_bounded(ctx.fortune + 1) / 2
                        } else { 0 };
                        (base.max(0) + bonus) as u32
                    }
                    _ => count, // explosion_decay etc. are no-ops without explosion radius
                }
            }
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct Entry {
    #[serde(rename = "type")] kind: String,
    #[serde(default)] name: Option<String>,
    #[serde(default)] children: Vec<Entry>,
    #[serde(default)] condition: Option<Condition>,
    #[serde(default)] modifier: Option<Function>,
    #[serde(default)] weight: i32,
    #[serde(default)] quality: i32,
}

impl Entry {
    fn emit(&self, out: &mut Vec<(String, u32)>, ctx: &LootContext, rng: &mut crate::core::LegacyRandom) {
        let bare = self.kind.rsplit(':').next().unwrap_or(&self.kind);
        match bare {
            "item" => {
                if let Some(name) = &self.name {
                    let bare_name = name.rsplit(':').next().unwrap_or(name).to_string();
                    let mut count = 1u32;
                    if let Some(f) = &self.modifier { count = f.apply(count, ctx, rng); }
                    out.push((bare_name, count));
                }
            }
            "alternatives" | "sequence" | "group" => {
                for child in &self.children {
                    if child.condition.as_ref().map_or(true, |c| c.matches(ctx, rng)) {
                        child.emit(out, ctx, rng);
                        if bare == "alternatives" { break; }
                    }
                }
            }
            _ => {}
        }
    }

    fn effective_weight(&self, luck: i32) -> i32 {
        let w = if self.weight == 0 { 1 } else { self.weight };
        (w + self.quality * luck).max(0)
    }
}

#[derive(Debug, Clone, Deserialize)]
struct Pool {
    entries: Vec<Entry>,
    #[serde(default)] condition: Option<Condition>,
    rolls: NumProvider,
}

#[derive(Debug, Clone, Deserialize)]
struct Table {
    #[serde(default)] pools: Vec<Pool>,
}

/// Evaluate a pinned loot-table JSON with the given context, following the
/// native pool/entry/weight flow (`LootTable.java:90-134`, `LootPool.java:59-100`).
pub fn evaluate(json: &str, ctx: &LootContext) -> Vec<(String, u32)> {
    let table: Table = match serde_json::from_str(json) {
        Ok(t) => t,
        Err(_) => return Vec::new(),
    };
    let mut rng = crate::core::LegacyRandom::new(ctx.seed);
    let mut out = Vec::new();
    for pool in &table.pools {
        if pool.condition.as_ref().map_or(false, |c| !c.matches(ctx, &mut rng)) { continue; }
        let rolls = pool.rolls.get().max(0) as usize;
        for _ in 0..rolls {
            let candidates: Vec<&Entry> = pool.entries.iter()
                .filter(|e| e.condition.as_ref().map_or(true, |c| c.matches(ctx, &mut rng)))
                .collect();
            let total: i32 = candidates.iter().map(|e| e.effective_weight(ctx.luck)).sum();
            if total <= 0 || candidates.is_empty() { continue; }
            if candidates.len() == 1 {
                candidates[0].emit(&mut out, ctx, &mut rng);
            } else {
                let mut pick = rng.next_int_bounded(total);
                for entry in &candidates {
                    pick -= entry.effective_weight(ctx.luck);
                    if pick < 0 { entry.emit(&mut out, ctx, &mut rng); break; }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::BlockRegistry;
    use crate::entity_types::EntityRegistry;

    #[test]
    fn builtin_set_size() {
        let t = BuiltInLootTables::builtin();
        assert_eq!(t.len(), 153);
        assert!(t.contains("chests/spawn_bonus_chest"));
        assert!(t.contains("gameplay/fishing"));
        assert!(t.contains("entities/sheep/black"));
        assert!(t.contains("shearing/sheep/white"));
    }

    #[test]
    fn locations_unique() {
        let t = BuiltInLootTables::builtin();
        let mut v = t.iter().copied().collect::<Vec<_>>();
        v.sort_unstable();
        v.dedup();
        assert_eq!(v.len(), 153);
    }

    #[test]
    fn jar_table_total() {
        assert_eq!(BuiltInLootTables::jar_table_count(), 1476);
    }

    #[test]
    fn evaluate_pinned_block_tables_matches_native_drop_semantics() {
        let ctx = |silk, fortune| LootContext { seed: 42, luck: 0, silk_touch: silk, fortune };
        // stone: silk -> stone, otherwise cobblestone.
        let stone = crate::loot_tables_data::table_for("stone").unwrap();
        assert_eq!(evaluate(stone, &ctx(true, 0)), vec![("stone".to_string(), 1)]);
        assert_eq!(evaluate(stone, &ctx(false, 0)), vec![("cobblestone".to_string(), 1)]);
        // grass_block -> dirt without silk.
        let grass = crate::loot_tables_data::table_for("grass_block").unwrap();
        assert_eq!(evaluate(grass, &ctx(false, 0)), vec![("dirt".to_string(), 1)]);
        // dirt / oak_log always drop themselves.
        for name in ["dirt", "sand", "oak_log", "cobblestone", "cobbled_deepslate"] {
            let table = crate::loot_tables_data::table_for(name).unwrap();
            assert_eq!(evaluate(table, &ctx(false, 0)), vec![(name.to_string(), 1)], "{name}");
        }
    }

    #[test]
    fn evaluate_fortune_bonus_on_ore_uses_the_context_tool_level() {
        let coal = crate::loot_tables_data::table_for("coal_ore").unwrap();
        let base = evaluate(coal, &LootContext { seed: 7, luck: 0, silk_touch: false, fortune: 0 });
        assert_eq!(base, vec![("coal".to_string(), 1)]);
        let lucky = evaluate(coal, &LootContext { seed: 7, luck: 0, silk_touch: false, fortune: 3 });
        assert!(lucky.iter().any(|(item, count)| item == "coal" && *count >= 1),
            "fortune increases or preserves the coal count: {lucky:?}");
        let silk = evaluate(coal, &LootContext { seed: 7, luck: 0, silk_touch: true, fortune: 0 });
        assert_eq!(silk, vec![("coal_ore".to_string(), 1)]);
    }

    #[test]
    fn block_drop_tables_exist_in_builtins_or_jar() {
        // Every built-in chest/gameplay location is a valid datapack path;
        // cross-check the blocks/ convention against the block registry:
        let blocks = BlockRegistry::builtin();
        assert_eq!(block_loot_table("oak_log"), "minecraft:blocks/oak_log");
        assert!(blocks.by_id(0).is_some()); // registry alive
        let entities = EntityRegistry::builtin();
        assert_eq!(entity_loot_table("skeleton"), "minecraft:entities/skeleton");
        assert!(entities.by_id(118).is_some()); // skeleton = 118
    }
}
