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

use serde::{Deserialize, Deserializer};
use serde_json::{Map as JsonMap, Value as JsonValue};
use std::collections::{BTreeMap, VecDeque};

/// Chest tables extracted from the pinned 26.3 server data pack. The evaluator
/// still rejects unsupported functions and conditions before changing a chest.
pub fn builtin_chest_table(id: &str) -> Option<&'static str> {
    static TABLES: std::sync::OnceLock<BTreeMap<String, String>> = std::sync::OnceLock::new();
    TABLES.get_or_init(|| serde_json::from_str(include_str!("../data/chest_loot_26_3.json"))
        .expect("pinned chest loot tables must be valid JSON"))
        .get(id).map(String::as_str)
}

pub trait LootRandom {
    fn next_float(&mut self) -> f32;
    fn next_int_bounded(&mut self, bound: i32) -> i32;
    fn next_double(&mut self) -> f64;
    fn next_boolean(&mut self) -> bool { self.next_int_bounded(2) != 0 }
}

impl LootRandom for crate::core::Xoroshiro128PlusPlus {
    fn next_boolean(&mut self) -> bool { self.next_bool() }
    fn next_float(&mut self) -> f32 {
        crate::core::Xoroshiro128PlusPlus::next_float(self)
    }

    fn next_int_bounded(&mut self, bound: i32) -> i32 {
        crate::core::Xoroshiro128PlusPlus::next_int_bounded(self, bound)
    }

    fn next_double(&mut self) -> f64 {
        crate::core::Xoroshiro128PlusPlus::next_double(self)
    }
}

impl LootRandom for crate::core::LegacyRandom {
    fn next_boolean(&mut self) -> bool { self.next_bool() }
    fn next_float(&mut self) -> f32 {
        crate::core::LegacyRandom::next_float(self)
    }

    fn next_int_bounded(&mut self, bound: i32) -> i32 {
        crate::core::LegacyRandom::next_int_bounded(self, bound)
    }

    fn next_double(&mut self) -> f64 {
        crate::core::LegacyRandom::next_double(self)
    }
}

#[derive(Debug, Clone)]
pub struct BlockProbe {
    pub name: &'static str,
    pub properties: Vec<(&'static str, &'static str)>,
}

/// A loot-context's observable inputs (`LootContextParamSets.BLOCK`).
#[derive(Debug, Clone, Default)]
pub struct LootContext {
    pub seed: i64,
    pub luck: i32,
    /// Silk touch flag (projection of `match_tool` with silk_touch enchantment).
    pub silk_touch: bool,
    /// Fortune level (projection of `match_tool` with fortune enchantment).
    pub fortune: i32,
    pub tool_present: bool,
    pub tool_name: Option<&'static str>,
    pub can_shear: bool,
    pub can_harvest: bool,
    pub has_this_entity: bool,
    pub explosion_radius: Option<f32>,
    pub block_name: Option<&'static str>,
    pub block_properties: Vec<(&'static str, &'static str)>,
    pub above: Option<BlockProbe>,
    pub below: Option<BlockProbe>,
    pub block_entity: Option<BlockEntityComponents>,
    pub registry_context: Option<std::sync::Arc<component_core::registry_context::RegistryContext>>,
}

#[derive(Debug, Clone)]
struct EvalState {
    complete: bool,
}

impl EvalState {
    fn new() -> Self {
        Self { complete: true }
    }

    fn unsupported(&mut self) {
        self.complete = false;
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum NumProvider {
    Const(i32),
    Typed {
        #[serde(rename = "type")] kind: String,
        min: Option<Box<NumProvider>>,
        max: Option<Box<NumProvider>>,
        n: Option<Box<NumProvider>>,
        p: Option<f32>,
        #[serde(flatten)] extra: JsonMap<String, JsonValue>,
    },
}

impl NumProvider {
    fn get(&self, rng: &mut (impl LootRandom + ?Sized), state: &mut EvalState) -> Option<i32> {
        match self {
            NumProvider::Const(v) => Some(*v),
            NumProvider::Typed { kind, min, max, n, p, extra } => {
                if !extra.is_empty() {
                    state.unsupported();
                    return None;
                }
                let value = match kind.rsplit(':').next().unwrap_or(kind) {
                    "uniform" => {
                        let (Some(min), Some(max)) = (min.as_deref(), max.as_deref()) else {
                            state.unsupported();
                            return None;
                        };
                        let min = min.get(rng, state)?;
                        let max = max.get(rng, state)?;
                        if min >= max {
                            min
                        } else {
                            let bound = max.wrapping_sub(min).wrapping_add(1);
                            if bound <= 0 {
                                state.unsupported();
                                return None;
                            }
                            min.wrapping_add(rng.next_int_bounded(bound))
                        }
                    }
                    "binomial" => {
                        let (Some(n), Some(p)) = (n.as_deref(), *p) else {
                            state.unsupported();
                            return None;
                        };
                        let n = n.get(rng, state)?;
                        let mut count = 0;
                        for _ in 0..n {
                            if rng.next_float() < p {
                                count += 1;
                            }
                        }
                        count
                    }
                    _ => {
                        state.unsupported();
                        return None;
                    }
                };
                Some(value)
            }
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum StringList {
    One(String),
    Many(Vec<String>),
}

impl StringList {
    fn contains(&self, name: &str) -> bool {
        match self {
            StringList::One(value) => bare_name(value) == bare_name(name),
            StringList::Many(values) => values.iter().any(|value| bare_name(value) == bare_name(name)),
        }
    }
}

fn bare_name(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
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
        #[serde(default)] looting_chance: Option<f32>,
        #[serde(default)] unenchanted_chance: Option<f32>,
        #[serde(default)] chances: Vec<f32>,
        #[serde(default)] enchantment: Option<String>,
        #[serde(default)] predicate: Option<JsonValue>,
        #[serde(default)] blocks: Option<StringList>,
        #[serde(default)] state: BTreeMap<String, String>,
        #[serde(default)] properties: BTreeMap<String, String>,
        #[serde(default)] property: Option<String>,
        #[serde(default)] value: Option<JsonValue>,
        #[serde(default)] entity: Option<String>,
        #[serde(default, rename = "enchanted_chance")] enchanted_chance: Option<JsonValue>,
        #[serde(default, rename = "offsetY")] offset_y: Option<i32>,
        #[serde(flatten)] extra: JsonMap<String, JsonValue>,
    },
}

impl Condition {
    /// Returns `(matches, supported)`; an unknown condition never matches, even
    /// when nested under `inverted`.
    fn matches(&self, ctx: &LootContext, rng: &mut (impl LootRandom + ?Sized), state: &mut EvalState) -> (bool, bool) {
        let result = self.matches_inner(ctx, rng, state);
        if !result.1 {
            state.unsupported();
        }
        result
    }

    fn matches_inner(&self, ctx: &LootContext, rng: &mut (impl LootRandom + ?Sized), state: &mut EvalState) -> (bool, bool) {
        match self {
            Condition::Named(name) => match name.rsplit('/').next().unwrap_or(name) {
                "can_silk_touch" => (ctx.silk_touch, true),
                "can_shear" => (ctx.can_shear, true),
                _ => (false, false),
            },
            Condition::Typed { kind, terms, term, chance, looting_chance, unenchanted_chance,
                chances, enchantment, predicate, blocks, state: block_state, properties,
                property, value, entity, enchanted_chance, offset_y, extra } => {
                if !extra.is_empty() {
                    return (false, false);
                }
                match kind.rsplit(':').next().unwrap_or(kind) {
                    "all_of" => {
                        for condition in terms {
                            let (matched, supported) = condition.matches(ctx, rng, state);
                            if !supported { return (false, false); }
                            if !matched { return (false, true); }
                        }
                        (true, true)
                    }
                    "any_of" => {
                        let mut complete = true;
                        for condition in terms {
                            let (matched, supported) = condition.matches(ctx, rng, state);
                            if !supported { complete = false; }
                            if matched { return (true, complete); }
                        }
                        (false, complete)
                    }
                    "inverted" => {
                        let Some(term) = term else { return (false, false); };
                        let (matched, supported) = term.matches(ctx, rng, state);
                        if supported { (!matched, true) } else { (false, false) }
                    }
                    "survives_explosion" => {
                        let matched = match ctx.explosion_radius {
                            None => true,
                            Some(radius) => rng.next_float() <= 1.0 / radius,
                        };
                        (matched, true)
                    }
                    "random_chance" => {
                        let Some(chance) = chance.filter(|v| v.is_finite()) else { return (false, false); };
                        (rng.next_float() < chance, true)
                    }
                    "random_chance_with_looting" => {
                        if enchantment.as_deref().is_some_and(|e| bare_name(e) != "fortune") {
                            return (false, false);
                        }
                        let chance = if let Some(looting_chance) = looting_chance {
                            chance.map(|base| base + looting_chance * ctx.fortune as f32)
                        } else if chances.is_empty() {
                            None
                        } else {
                            Some(chances[(ctx.fortune as usize).min(chances.len() - 1)])
                        };
                        let Some(chance) = chance.filter(|v| v.is_finite()) else { return (false, false); };
                        (rng.next_float() < chance, true)
                    }
                    "random_chance_with_enchanted_bonus" => {
                        if enchantment.as_deref().is_some_and(|e| bare_name(e) != "fortune") {
                            return (false, false);
                        }
                        if ctx.fortune <= 0 {
                            let Some(chance) = unenchanted_chance.filter(|v| v.is_finite()) else { return (false, false); };
                            (rng.next_float() < chance, true)
                        } else {
                            let Some(chance) = enchanted_chance.as_ref().and_then(|v| v.as_f64())
                                .map(|v| v as f32).filter(|v| v.is_finite()) else { return (false, false); };
                            (rng.next_float() < chance, true)
                        }
                    }
                    "table_bonus" => {
                        if enchantment.as_deref().is_none_or(|e| bare_name(e) != "fortune") || chances.is_empty() {
                            return (false, false);
                        }
                        let chance = chances[(ctx.fortune as usize).min(chances.len() - 1)];
                        if !chance.is_finite() { return (false, false); }
                        (rng.next_float() < chance, true)
                    }
                    "location_check" => location_check(
                        predicate.as_ref(),
                        offset_y.unwrap_or(0),
                        ctx,
                    ),
                    "match_tool" => match_tool(predicate.as_ref(), ctx),
                    "has_property" => {
                        if !properties.is_empty() {
                            return (properties.iter().all(|(key, value)| {
                                ctx.block_properties.iter().any(|(candidate, actual)| candidate == key && actual == value)
                            }), true);
                        }
                        let (Some(property), Some(value)) = (property, value) else { return (false, true); };
                        let Some(actual) = ctx.block_properties.iter().find(|(key, _)| key == property) else {
                            return (false, true);
                        };
                        let expected = value.as_str().map(str::to_string).or_else(|| {
                            value.as_bool().map(|v| v.to_string()).or_else(|| value.as_i64().map(|v| v.to_string()))
                        });
                        (expected.as_deref() == Some(actual.1), true)
                    }
                    "entity_properties" => {
                        if extra.keys().any(|key| key != "type" && key != "entity" && key != "predicate")
                            || entity.as_deref() != Some("this")
                        {
                            return (false, false);
                        }
                        let Some(predicate) = predicate else { return (false, false) };
                        let Some(predicate) = predicate.as_object() else { return (false, false) };
                        if !predicate.is_empty() {
                            return (false, false);
                        }
                        (ctx.has_this_entity, true)
                    }
                    "match_block" => {
                        if extra.keys().any(|key| key != "type" && key != "blocks" && key != "state") {
                            return (false, false);
                        }
                        let Some(blocks) = blocks else { return (false, false); };
                        let matched = ctx.block_name.is_some_and(|name| blocks.contains(name))
                            && block_state.iter().all(|(key, value)| {
                                ctx.block_properties.iter().any(|(candidate, actual)| candidate == key && actual == value)
                            });
                        (matched, true)
                    }
                    _ => (false, false),
                }
            }
        }
    }
}

fn location_check(predicate: Option<&JsonValue>, offset_y: i32, ctx: &LootContext) -> (bool, bool) {
    let Some(predicate) = predicate.as_ref().and_then(|value| value.as_object()) else {
        return (false, false);
    };
    if predicate.len() != 1 {
        return (false, false);
    }
    let Some(block) = predicate.get("block").and_then(JsonValue::as_object) else {
        return (false, false);
    };
    if block.keys().any(|key| key != "blocks" && key != "state") {
        return (false, false);
    }
    let Ok(blocks) = serde_json::from_value::<StringList>(
        block.get("blocks").cloned().unwrap_or_else(|| JsonValue::Null),
    ) else {
        return (false, false);
    };
    let Ok(expected_state) = serde_json::from_value::<BTreeMap<String, String>>(
        block.get("state").cloned().unwrap_or_else(|| JsonValue::Object(JsonMap::new())),
    ) else {
        return (false, false);
    };
    let current = ctx.block_name.map(|name| BlockProbe {
        name,
        properties: ctx.block_properties.clone(),
    });
    let probe = match offset_y {
        0 => current.as_ref(),
        1 => ctx.above.as_ref(),
        -1 => ctx.below.as_ref(),
        _ => return (false, false),
    };
    let Some(probe) = probe else { return (false, true) };
    (
        blocks.contains(probe.name)
            && expected_state.iter().all(|(key, value)| {
                probe.properties.iter().any(|(actual_key, actual)| actual_key == key && actual == value)
            }),
        true,
    )
}

fn match_tool(predicate: Option<&JsonValue>, ctx: &LootContext) -> (bool, bool) {
    if !ctx.tool_present {
        return (false, true);
    }
    let Some(predicate) = predicate else { return (true, true); };
    let Some(predicate) = predicate.as_object() else { return (false, false); };
    if predicate.keys().any(|key| key != "enchantments" && key != "components" && key != "items") {
        return (false, false);
    }
    let mut matched = true;
    if let Some(items) = predicate.get("items") {
        if let Some(tag) = items.as_str().and_then(|value| value.strip_prefix('#')) {
            if tag != "minecraft:cluster_max_harvestables" {
                return (false, false);
            }
            if !ctx.can_harvest {
                return (false, true);
            }
        } else {
            let Ok(items) = serde_json::from_value::<StringList>(items.clone()) else {
                return (false, false);
            };
            matched &= ctx.tool_name.is_some_and(|name| items.contains(name));
        }
    }
    if let Some(enchantments) = predicate.get("enchantments") {
        let (value, supported) = match_enchantments(enchantments, ctx);
        if !supported { return (false, false); }
        matched &= value;
    }
    if let Some(components) = predicate.get("components") {
        let Some(components) = components.as_object() else { return (false, false); };
        if components.len() != 1 { return (false, false); }
        let Some(enchantments) = components.get("minecraft:enchantments") else { return (false, false); };
        let (value, supported) = match_enchantments(enchantments, ctx);
        if !supported { return (false, false); }
        matched &= value;
    }
    (matched, true)
}

fn match_enchantments(value: &JsonValue, ctx: &LootContext) -> (bool, bool) {
    let Some(requirements) = value.as_array() else { return (false, false); };
    for requirement in requirements {
        let Some(requirement) = requirement.as_object() else { return (false, false); };
        if requirement.keys().any(|key| key != "enchantments" && key != "levels") {
            return (false, false);
        }
        let Some(enchantment) = requirement.get("enchantments").and_then(JsonValue::as_str) else {
            return (false, false);
        };
        let level = match bare_name(enchantment) {
            "fortune" => ctx.fortune,
            "silk_touch" => i32::from(ctx.silk_touch),
            _ => return (false, false),
        };
        if level <= 0 { return (false, true); }
        let Some(levels) = requirement.get("levels").and_then(JsonValue::as_object) else { return (false, false); };
        if levels.keys().any(|key| key != "min" && key != "max") { return (false, false); }
        let min = match levels.get("min") { Some(v) => v.as_i64(), None => Some(i64::MIN) };
        let max = match levels.get("max") { Some(v) => v.as_i64(), None => Some(i64::MAX) };
        let (Some(min), Some(max)) = (min, max) else { return (false, false); };
        if (level as i64) < min || (level as i64) > max { return (false, true); }
    }
    (!requirements.is_empty(), true)
}

#[derive(Debug, Clone, Default, Deserialize)]
struct IntLimit {
    min: Option<NumProvider>,
    max: Option<NumProvider>,
}

#[derive(Debug, Clone)]
enum Function {
    Typed(TypedFunction),
    Array(Vec<Function>),
}

#[derive(Debug, Clone, Deserialize)]
struct TypedFunction {
    #[serde(rename = "type")] kind: String,
    #[serde(default)] condition: Option<Condition>,
    #[serde(default)] count: Option<NumProvider>,
    #[serde(default)] damage: Option<JsonValue>,
    #[serde(default)] options: Option<JsonValue>,
    #[serde(default)] levels: Option<NumProvider>,
    #[serde(default)] only_compatible: Option<bool>,
    #[serde(default)] include_additional_cost_component: Option<bool>,
    #[serde(default)] id: Option<String>,
    #[serde(default)] functions: Vec<Function>,
    #[serde(default)] enchantment: Option<String>,
    #[serde(default)] formula: Option<String>,
    #[serde(default)] parameters: Option<JsonValue>,
    #[serde(default)] limit: Option<IntLimit>,
    #[serde(default)] add: Option<bool>,
    #[serde(default)] source: Option<String>,
    #[serde(default)] include: Vec<String>,
    #[serde(default)] exclude: Vec<String>,
    #[serde(default)] block: Option<String>,
    #[serde(default)] properties: Vec<String>,
    #[serde(flatten)] extra: JsonMap<String, JsonValue>,
}

impl<'de> Deserialize<'de> for Function {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsonValue::deserialize(deserializer)?;
        if value.is_array() {
            serde_json::from_value(value).map(Self::Array).map_err(serde::de::Error::custom)
        } else {
            serde_json::from_value(value).map(Self::Typed).map_err(serde::de::Error::custom)
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct BlockEntityComponents {
    pub values: std::collections::BTreeMap<u32, component_core::Tag>,
}

#[derive(Debug, Clone, Default)]
struct RawItem {
    name: String,
    count: i32,
    components: component_core::Patch,
}

#[derive(Debug, Clone)]
struct PendingItem {
    name: String,
    functions: Vec<Function>,
    weight: i32,
    quality: i32,
}

impl PendingItem {
    fn effective_weight(&self, luck: i32) -> i32 {
        ((self.weight as f32 + self.quality as f32 * luck as f32).floor() as i32).max(0)
    }

    fn apply(self, ctx: &LootContext, rng: &mut (impl LootRandom + ?Sized), state: &mut EvalState) -> RawItem {
        let mut item = RawItem { name: self.name, count: 1, components: Default::default() };
        Function::apply_all(&self.functions, std::slice::from_mut(&mut item), ctx, rng, state);
        item
    }
}

fn loot_float(value: &JsonValue, rng: &mut (impl LootRandom + ?Sized), state: &mut EvalState) -> Option<f32> {
    if let Some(number) = value.as_f64().map(|value| value as f32).filter(|value| value.is_finite()) {
        return Some(number);
    }
    let Some(object) = value.as_object() else { state.unsupported(); return None };
    match object.get("type").and_then(JsonValue::as_str).map(bare_name) {
        Some("uniform") if object.len() == 3 => {
            let min = loot_float(object.get("min")?, rng, state)?;
            let max = loot_float(object.get("max")?, rng, state)?;
            Some(if min >= max { min } else { rng.next_float() * (max - min) + min })
        }
        Some("constant") if object.len() == 2 => loot_float(object.get("value")?, rng, state),
        _ => { state.unsupported(); None }
    }
}

// Resolved from the pinned 26.3 server data pack, including nested item tags.
#[derive(Deserialize)]
struct LootEnchantmentData {
    random_loot: Vec<String>,
    enchantments: std::collections::BTreeMap<String, LootEnchantment>,
}
#[derive(Deserialize)]
struct LootEnchantment { max_level: u8, items: Vec<String>, primary_items: Vec<String>, exclusive: Vec<String> }
static LOOT_ENCHANTMENTS: std::sync::LazyLock<LootEnchantmentData> = std::sync::LazyLock::new(|| {
    serde_json::from_str(include_str!("../data/enchantment_loot_26_3.json"))
        .expect("valid pinned enchantment loot data")
});

/// Pinned per-enchantment definitions shared by the loot evaluator and the
/// enchanting table (primary items and native exclusive sets).
pub struct EnchantmentDefinition {
    pub max_level: u8,
    pub primary_items: Vec<String>,
    pub exclusive: Vec<String>,
}

pub fn enchantment_definition(name: &str) -> Option<EnchantmentDefinition> {
    let entry = LOOT_ENCHANTMENTS.enchantments.get(name)?;
    Some(EnchantmentDefinition {
        max_level: entry.max_level,
        primary_items: entry.primary_items.clone(),
        exclusive: entry.exclusive.clone(),
    })
}


impl Function {
    fn apply_all(functions: &[Function], items: &mut [RawItem], ctx: &LootContext, rng: &mut (impl LootRandom + ?Sized), state: &mut EvalState) {
        for function in functions {
            for item in items.iter_mut() {
                function.apply_to(item, ctx, rng, state);
            }
        }
    }

    fn apply_to(&self, item: &mut RawItem, ctx: &LootContext, rng: &mut (impl LootRandom + ?Sized), state: &mut EvalState) {
        if let Function::Array(functions) = self {
            Self::apply_all(functions, std::slice::from_mut(item), ctx, rng, state);
            return;
        }
        let Function::Typed(TypedFunction { kind, condition, functions, source, include, exclude, block, properties, damage, add, id, options, levels, only_compatible, include_additional_cost_component, extra, .. }) = self else {
            unreachable!()
        };
        if !extra.is_empty() {
            state.unsupported();
            return;
        }
        if let Some(condition) = condition {
            let (matched, supported) = condition.matches(ctx, rng, state);
            if !supported || !matched { return; }
        }
        match kind.rsplit(':').next().unwrap_or(kind) {
            "enchant_with_levels" => {
                if include_additional_cost_component.unwrap_or(false) { state.unsupported(); return; }
                let Some(registry) = ctx.registry_context.as_ref() else { state.unsupported(); return };
                let data = &*LOOT_ENCHANTMENTS;
                let parse_name = |value: &str| -> Option<String> {
                    let name = value.strip_prefix("minecraft:").unwrap_or(value);
                    if name.contains(':') || name.starts_with('#') || !data.enchantments.contains_key(name) { None }
                    else { Some(name.to_string()) }
                };
                let names: Option<Vec<String>> = match options {
                    None => registry.entries("minecraft:enchantment").map(|entries| entries.iter().map(|e| e.name.strip_prefix("minecraft:").unwrap_or(&e.name).to_string()).collect()),
                    Some(JsonValue::String(tag)) if tag == "#minecraft:on_random_loot" => Some(data.random_loot.clone()),
                    Some(JsonValue::String(name)) => parse_name(name).map(|name| vec![name]),
                    Some(JsonValue::Array(values)) => values.iter().map(|value| value.as_str().and_then(parse_name)).collect(),
                    _ => None,
                };
                let Some(names) = names else { state.unsupported(); return };
                let Some(mut power) = levels.as_ref().and_then(|level| level.get(rng, state)) else { state.unsupported(); return };
                let Some(item_id) = crate::items::item_registry().id_of(&item.name) else { state.unsupported(); return };
                let stack = crate::inventory::Stack::with_patch(item_id as u32, item.count.max(0) as u32, item.components.clone());
                let enchantability = match stack.effective_value(component_core::component_ids::ENCHANTABLE) {
                    Some(component_core::Value::Int(value)) if *value > 0 => Some(*value),
                    None => None,
                    _ => { state.unsupported(); return }
                };
                let mut chosen = Vec::new();
                if let Some(value) = enchantability {
                    let bound = value / 4 + 1;
                    power = power.saturating_add(1).saturating_add(rng.next_int_bounded(bound)).saturating_add(rng.next_int_bounded(bound));
                    let perturbation = (rng.next_float() + rng.next_float() - 1.0) * 0.15;
                    power = ((power as f32 + power as f32 * perturbation + 0.5).floor() as i32).max(1);
                    let mut candidates = Vec::new();
                    for name in names {
                        let Some(info) = data.enchantments.get(&name) else { state.unsupported(); return };
                        let Some(static_id) = crate::enchantments::ENCHANTMENTS.id_of(&name) else { state.unsupported(); return };
                        let Some(enchantment) = crate::enchantments::ENCHANTMENTS.by_id(static_id) else { state.unsupported(); return };
                        let Some(id) = registry.id_by_registry("minecraft:enchantment", &format!("minecraft:{name}")) else { state.unsupported(); return };
                        if item.name != "book" && !info.primary_items.iter().any(|v| v == &item.name) { continue; }
                        if let Some(level) = (1..=enchantment.max_level).rev().find(|&level|
                            power >= enchantment.min_cost.value_at_level(level) as i32 && power <= enchantment.max_cost.value_at_level(level) as i32) {
                            candidates.push((name, id, level, enchantment.weight as i32));
                        }
                    }
                    if !candidates.is_empty() {
                        loop {
                            let total: i32 = candidates.iter().map(|entry| entry.3).sum();
                            if total <= 0 { state.unsupported(); return; }
                            let mut pick = rng.next_int_bounded(total);
                            let mut index = 0;
                            while pick >= candidates[index].3 { pick -= candidates[index].3; index += 1; }
                            let selected = candidates[index].clone();
                            chosen.push((selected.1, selected.2 as u32));
                            if rng.next_int_bounded(50) > power { break; }
                            let selected_info = &data.enchantments[&selected.0];
                            candidates.retain(|candidate| candidate.0 != selected.0
                                && !selected_info.exclusive.contains(&candidate.0)
                                && !data.enchantments[&candidate.0].exclusive.contains(&selected.0));
                            if candidates.is_empty() { break; }
                            power /= 2;
                        }
                    }
                }
                if item.name == "book" { item.name = "enchanted_book".to_string(); item.count = 1; item.components = Default::default(); }
                if chosen.is_empty() { return; }
                let component = if item.name == "enchanted_book" { component_core::component_ids::STORED_ENCHANTMENTS } else { component_core::component_ids::ENCHANTMENTS };
                let Some(id) = crate::items::item_registry().id_of(&item.name) else { state.unsupported(); return };
                let stack = crate::inventory::Stack::with_patch(id as u32, item.count.max(0) as u32, item.components.clone());
                let mut result = match stack.effective_value(component) {
                    Some(component_core::Value::Enchantments(levels)) => levels.clone(),
                    None => return,
                    _ => { state.unsupported(); return }
                };
                result.extend(chosen);
                item.components.set(component, component_core::Value::Enchantments(result));
            }
            "enchant_randomly" => {
                // The optional additional-cost context is not implemented by this consumer.
                if include_additional_cost_component.unwrap_or(false) { state.unsupported(); return; }
                let data = &*LOOT_ENCHANTMENTS;
                let Some(registry) = ctx.registry_context.as_ref() else { state.unsupported(); return };
                let parse_name = |value: &str| -> Option<String> {
                    let name = value.strip_prefix("minecraft:").unwrap_or(value);
                    if name.contains(':') || name.starts_with('#') || !data.enchantments.contains_key(name) { None }
                    else { Some(name.to_string()) }
                };
                let names: Option<Vec<String>> = match options {
                    None => registry.entries("minecraft:enchantment").map(|entries| entries.iter().map(|e| e.name.strip_prefix("minecraft:").unwrap_or(&e.name).to_string()).collect()),
                    Some(JsonValue::String(tag)) if tag == "#minecraft:on_random_loot" => Some(data.random_loot.clone()),
                    Some(JsonValue::String(name)) => parse_name(name).map(|name| vec![name]),
                    Some(JsonValue::Array(values)) => values.iter().map(|value| value.as_str().and_then(parse_name)).collect(),
                    _ => None,
                };
                let Some(names) = names else { state.unsupported(); return };
                let book = item.name == "book";
                let compatible = !book && only_compatible.unwrap_or(true);
                let mut candidates = Vec::new();
                for name in names {
                    let Some(definition) = data.enchantments.get(&name) else { state.unsupported(); return };
                    let Some(id) = registry.id_by_registry("minecraft:enchantment", &format!("minecraft:{name}")) else { state.unsupported(); return };
                    if !compatible || definition.items.iter().any(|candidate| candidate == &item.name) {
                        candidates.push((id, definition.max_level));
                    }
                }
                if candidates.is_empty() { return; }
                let (id, max_level) = candidates[rng.next_int_bounded(candidates.len() as i32) as usize];
                let level = if max_level <= 1 { 1 } else { rng.next_int_bounded(max_level as i32) as u32 + 1 };
                if book { item.name = "enchanted_book".to_string(); item.count = 1; item.components = Default::default(); }
                let component = if item.name == "enchanted_book" { component_core::component_ids::STORED_ENCHANTMENTS } else { component_core::component_ids::ENCHANTMENTS };
                let Some(item_id) = crate::items::item_registry().id_of(&item.name) else { state.unsupported(); return };
                let stack = crate::inventory::Stack::with_patch(item_id as u32, item.count.max(0) as u32, item.components.clone());
                let mut levels = match stack.effective_value(component) {
                    Some(component_core::Value::Enchantments(levels)) => levels.clone(),
                    None => return,
                    _ => { state.unsupported(); return }
                };
                levels.insert(id, level);
                item.components.set(component, component_core::Value::Enchantments(levels));
            }
            "set_potion" => {
                let Some(potion) = id.as_deref().and_then(crate::brewing::potion_id) else { state.unsupported(); return };
                let Some(item_id) = crate::items::item_registry().id_of(&item.name) else { state.unsupported(); return };
                let stack = crate::inventory::Stack::with_patch(item_id as u32, item.count.max(0) as u32, item.components.clone());
                let mut contents = crate::brewing::potion_contents(&stack).unwrap_or(component_core::PotionContents {
                    potion: None, color: None, effects: Vec::new(), name: None,
                });
                contents.potion = Some(potion);
                item.components.set(component_core::component_ids::POTION_CONTENTS, component_core::Value::Potion(contents));
            }
            "set_damage" => {
                let Some(id) = crate::items::item_registry().id_of(&item.name) else { state.unsupported(); return };
                let stack = crate::inventory::Stack::with_patch(id as u32, item.count.max(0) as u32, item.components.clone());
                if !stack.is_damageable() { return; }
                let Some(value) = damage.as_ref().and_then(|value| loot_float(value, rng, state)) else {
                    state.unsupported(); return;
                };
                let maximum = stack.max_damage();
                if maximum == 0 { state.unsupported(); return; }
                let base = if add.unwrap_or(false) { 1.0 - stack.damage() as f32 / maximum as f32 } else { 0.0 };
                let damage = ((1.0 - (value + base).clamp(0.0, 1.0)) * maximum as f32).floor() as i32;
                item.components.set(component_core::component_ids::DAMAGE, component_core::Value::Int(damage));
            }
            "copy_components" => {
                if source.as_deref() != Some("block_entity") || (!include.is_empty() && !exclude.is_empty()) {
                    state.unsupported();
                    return;
                }
                let Some(components) = ctx.block_entity.as_ref() else { return };
                let selected = |name: &str| {
                    let id = component_core::component_ids::COMPONENT_PATHS.iter().position(|path| *path == bare_name(name)).map(|id| id as u32);
                    let selected = if !include.is_empty() { include.iter().any(|value| value == name) } else { !exclude.iter().any(|value| value == name) };
                    selected.then_some(id).flatten()
                };
                let ids: Vec<u32> = if !include.is_empty() {
                    include.iter().filter_map(|name| selected(name)).collect()
                } else {
                    components.values.keys().copied().filter(|id| exclude.iter().all(|name| {
                        component_core::component_ids::COMPONENT_PATHS.get(*id as usize).copied() != Some(bare_name(name))
                    })).collect()
                };
                for id in ids {
                    if let Some(value) = components.values.get(&id) {
                        item.components.set(id, component_core::Value::Component(value.clone()));
                    }
                }
            }
            "copy_state" => {
                let Some(block) = block else { state.unsupported(); return };
                if properties.is_empty() || bare_name(block) != ctx.block_name.unwrap_or("") {
                    state.unsupported();
                    return;
                }
                let mut values = crate::nbt::Compound::new();
                for property in properties {
                    let Some((_, value)) = ctx.block_properties.iter().find(|(name, _)| name == property) else {
                        state.unsupported();
                        return;
                    };
                    values.put_string(property, value);
                }
                let mut state_tag = crate::nbt::Compound::new();
                state_tag.put_compound("Properties", values);
                item.components.set(component_core::component_ids::BLOCK_STATE,
                    component_core::Value::Component(crate::nbt::Tag::Compound(state_tag).to_shared().expect("bounded block state component")));
            }
            "sequence" => Self::apply_all(functions, std::slice::from_mut(item), ctx, rng, state),
            _ => item.count = self.apply_count(item.count, ctx, rng, state),
        }
    }

    fn apply_count(&self, count: i32, ctx: &LootContext, rng: &mut (impl LootRandom + ?Sized), state: &mut EvalState) -> i32 {
        let Function::Typed(TypedFunction { kind, count: provider, functions, enchantment,
            formula, parameters, limit, add, extra, .. }) = self else {
            unreachable!()
        };
        if !extra.is_empty() {
            state.unsupported();
            return count;
        }
        match kind.rsplit(':').next().unwrap_or(kind) {
            "set_count" => {
                let Some(provider) = provider else { state.unsupported(); return count; };
                let Some(value) = provider.get(rng, state) else { return count; };
                (if add.unwrap_or(false) { count.wrapping_add(value) } else { value }).max(0)
            }
            "apply_bonus" => {
                if enchantment.as_deref().is_none_or(|e| bare_name(e) != "fortune") {
                    state.unsupported();
                    return count;
                }
                let Some(formula) = formula else { state.unsupported(); return count; };
                match bare_name(formula) {
                    "ore_drops" => {
                        if parameters.as_ref().is_some_and(|p| p.as_object().is_some_and(|p| !p.is_empty())) {
                            state.unsupported();
                            return count;
                        }
                        if ctx.fortune > 0 {
                            count.wrapping_mul(rng.next_int_bounded(ctx.fortune + 2).max(1))
                        } else {
                            count
                        }
                    }
                    "uniform_bonus_count" => {
                        let Some(multiplier) = parameters.as_ref().and_then(|p| p.get("bonusMultiplier"))
                            .and_then(JsonValue::as_i64).and_then(|v| i32::try_from(v).ok()) else {
                            state.unsupported();
                            return count;
                        };
                        count.wrapping_add(rng.next_int_bounded(multiplier.wrapping_mul(ctx.fortune).wrapping_add(1)))
                    }
                    "binomial_with_bonus_count" => {
                        let Some(parameters) = parameters.as_ref().and_then(JsonValue::as_object) else {
                            state.unsupported();
                            return count;
                        };
                        if parameters.len() != 2 { state.unsupported(); return count; }
                        let Some(extra) = parameters.get("extra").and_then(JsonValue::as_i64).and_then(|v| i32::try_from(v).ok()) else {
                            state.unsupported(); return count;
                        };
                        let Some(probability) = parameters.get("probability").and_then(JsonValue::as_f64).map(|v| v as f32)
                            .filter(|v| v.is_finite()) else { state.unsupported(); return count; };
                        let mut count = count;
                        for _ in 0..ctx.fortune.wrapping_add(extra) {
                            if rng.next_float() < probability { count = count.wrapping_add(1); }
                        }
                        count
                    }
                    _ => {
                        state.unsupported();
                        count
                    }
                }
            }
            "explosion_decay" => {
                let Some(radius) = ctx.explosion_radius else { return count; };
                let chance = 1.0 / radius;
                let mut remaining = 0;
                for _ in 0..count {
                    if rng.next_float() <= chance { remaining += 1; }
                }
                remaining
            }
            "limit_count" => {
                let Some(limit) = limit else { state.unsupported(); return count; };
                let min = match &limit.min {
                    Some(provider) => provider.get(rng, state),
                    None => Some(i32::MIN),
                };
                let max = match &limit.max {
                    Some(provider) => provider.get(rng, state),
                    None => Some(i32::MAX),
                };
                match (min, max) {
                    (Some(min), Some(max)) => count.max(min).min(max),
                    _ => count,
                }
            }
            _ => {
                state.unsupported();
                count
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
    #[serde(default = "default_weight")] weight: i32,
    #[serde(default)] quality: i32,
    #[serde(flatten)] extra: JsonMap<String, JsonValue>,
}

fn default_weight() -> i32 {
    1
}

impl Entry {
    fn expand(&self, ctx: &LootContext, rng: &mut (impl LootRandom + ?Sized), state: &mut EvalState) -> (bool, Vec<PendingItem>) {
        if !self.extra.is_empty() {
            state.unsupported();
        }
        if let Some(condition) = &self.condition {
            let (matched, _) = condition.matches(ctx, rng, state);
            if !matched { return (false, Vec::new()); }
        }
        let (expanded, mut items) = self.expand_raw(ctx, rng, state);
        if expanded {
            if let Some(modifier) = self.modifier.clone() {
                for item in &mut items {
                    item.functions.push(modifier.clone());
                }
            }
        }
        (expanded, items)
    }

    fn expand_raw(&self, ctx: &LootContext, rng: &mut (impl LootRandom + ?Sized), state: &mut EvalState) -> (bool, Vec<PendingItem>) {
        match self.kind.rsplit(':').next().unwrap_or(&self.kind) {
            "item" => {
                let Some(name) = &self.name else {
                    state.unsupported();
                    return (false, Vec::new());
                };
                (true, vec![PendingItem {
                    name: bare_name(name).to_string(),
                    functions: Vec::new(),
                    weight: self.weight,
                    quality: self.quality,
                }])
            }
            // Empty entries still participate in weighted selection; they
            // merely emit no item if chosen.
            "empty" => (true, vec![PendingItem {
                name: String::new(), functions: Vec::new(), weight: self.weight, quality: self.quality,
            }]),
            "alternatives" => {
                for child in &self.children {
                    let (expanded, items) = child.expand(ctx, rng, state);
                    if expanded { return (true, items); }
                }
                (false, Vec::new())
            }
            "sequence" => {
                let mut items = Vec::new();
                for child in &self.children {
                    let (expanded, child_items) = child.expand(ctx, rng, state);
                    if !expanded { return (false, Vec::new()); }
                    items.extend(child_items);
                }
                (true, items)
            }
            "group" => {
                let mut items = Vec::new();
                for child in &self.children {
                    let (_, child_items) = child.expand(ctx, rng, state);
                    items.extend(child_items);
                }
                (true, items)
            }
            _ => {
                state.unsupported();
                (false, Vec::new())
            }
        }
    }
}

fn select_weighted(entries: &[&Entry], ctx: &LootContext, rng: &mut (impl LootRandom + ?Sized), state: &mut EvalState)
    -> Vec<PendingItem>
{
    let mut candidates = Vec::new();
    let mut total = 0i32;
    for entry in entries {
        let (_, items) = entry.expand(ctx, rng, state);
        for item in items {
            let weight = item.effective_weight(ctx.luck);
            if weight > 0 {
                total = total.saturating_add(weight);
                candidates.push((weight, item));
            }
        }
    }
    if candidates.is_empty() { return Vec::new(); }
    if candidates.len() == 1 {
        let item = candidates.pop().expect("one candidate").1;
        return if item.name.is_empty() { Vec::new() } else { vec![item] };
    }
    let mut pick = rng.next_int_bounded(total);
    for (weight, item) in candidates {
        pick -= weight;
        if pick < 0 { return if item.name.is_empty() { Vec::new() } else { vec![item] }; }
    }
    Vec::new()
}

#[derive(Debug, Clone, Deserialize)]
struct Pool {
    #[serde(default)] entries: Vec<Entry>,
    #[serde(default)] condition: Option<Condition>,
    #[serde(default)] modifier: Option<Function>,
    rolls: NumProvider,
    #[serde(flatten)] extra: JsonMap<String, JsonValue>,
}

#[derive(Debug, Clone, Deserialize)]
struct Table {
    #[serde(rename = "type", default = "block_table_type")] kind: String,
    #[serde(default)] pools: Vec<Pool>,
    #[serde(default)] modifier: Option<Function>,
    #[serde(default)] random_sequence: Option<String>,
    #[serde(flatten)] extra: JsonMap<String, JsonValue>,
}

fn block_table_type() -> String {
    "minecraft:block".to_string()
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LootEvaluation {
    pub drops: Vec<(String, u32)>,
    pub component_patches: Vec<component_core::Patch>,
    /// False when a table used a structure outside the evaluator's supported
    /// subset. Callers must not treat those drops as a complete native result.
    pub complete: bool,
}

pub fn evaluate_with_random_status(json: &str, ctx: &LootContext, rng: &mut (impl LootRandom + ?Sized)) -> LootEvaluation {
    evaluate_table_with_random_status(json, ctx, rng, "minecraft:block")
}

pub fn evaluate_chest_with_random_status(json: &str, ctx: &LootContext, rng: &mut (impl LootRandom + ?Sized)) -> LootEvaluation {
    evaluate_table_with_random_status(json, ctx, rng, "minecraft:chest")
}

fn evaluate_table_with_random_status(json: &str, ctx: &LootContext, rng: &mut (impl LootRandom + ?Sized), kind: &str) -> LootEvaluation {
    let table: Table = match serde_json::from_str(json) {
        Ok(table) => table,
        Err(_) => return LootEvaluation::default(),
    };
    let mut state = EvalState::new();
    if table.kind != kind || !table.extra.is_empty() {
        state.unsupported();
    }
    let mut items = Vec::new();
    for pool in &table.pools {
        if !pool.extra.is_empty() {
            state.unsupported();
        }
        if let Some(condition) = &pool.condition {
            let (matched, _) = condition.matches(ctx, rng, &mut state);
            if !matched { continue; }
        }
        let Some(rolls) = pool.rolls.get(rng, &mut state).map(|v| v.max(0) as usize) else { continue; };
        for _ in 0..rolls {
            let entries = pool.entries.iter().collect::<Vec<_>>();
            for mut pending in select_weighted(&entries, ctx, rng, &mut state) {
                if let Some(modifier) = pool.modifier.clone() {
                    pending.functions.push(modifier);
                }
                items.push(pending.apply(ctx, rng, &mut state));
            }
        }
    }
    if let Some(modifier) = &table.modifier {
        for item in &mut items {
            modifier.apply_to(item, ctx, rng, &mut state);
        }
    }
    let mut drops = Vec::with_capacity(items.len());
    let mut component_patches = Vec::with_capacity(items.len());
    for item in items {
        drops.push((item.name, item.count.max(0) as u32));
        component_patches.push(item.components);
    }
    LootEvaluation { drops, component_patches, complete: state.complete }
}

/// Seeded chest loot uses Minecraft's LegacyRandomSource, whose bounded
/// sampling differs from the historical legacy helper used elsewhere here.
pub struct SeededChestRandom(pub crate::core::LegacyRandom);
impl LootRandom for SeededChestRandom {
    fn next_float(&mut self) -> f32 { self.0.next_float() }
    fn next_int_bounded(&mut self, bound: i32) -> i32 { self.0.next_int_bounded_vanilla(bound) }
    fn next_double(&mut self) -> f64 { self.0.next_double() }
    fn next_boolean(&mut self) -> bool { self.0.next_bool() }
}

/// Evaluate a chest table and apply Native LootTable.fill slot shuffling and
/// stack splitting to a copy, leaving the caller's inventory intact on error.
pub fn fill_chest_with_random(
    json: &str, ctx: &LootContext, rng: &mut dyn LootRandom, slots: &[crate::inventory::Stack],
) -> Result<Vec<crate::inventory::Stack>, String> {
    let evaluation = evaluate_chest_with_random_status(json, ctx, rng);
    if !evaluation.complete || evaluation.drops.len() != evaluation.component_patches.len() {
        return Err("unsupported chest loot table".into());
    }
    let mut items = Vec::new();
    for ((name, count), patch) in evaluation.drops.into_iter().zip(evaluation.component_patches) {
        if count == 0 { continue; }
        let id = crate::items::item_registry().id_of(&name).ok_or_else(|| format!("unknown chest loot item {name}"))?;
        items.push(crate::inventory::Stack::with_patch(id as u32, count, patch));
    }
    let mut available: Vec<usize> = slots.iter().enumerate().filter_map(|(i, item)| item.is_empty().then_some(i)).collect();
    for i in (1..available.len()).rev() {
        let j = rng.next_int_bounded((i + 1) as i32) as usize;
        available.swap(i, j);
    }
    let mut result = Vec::new();
    let mut split = Vec::new();
    for item in items { if item.count > 1 { split.push(item); } else { result.push(item); } }
    while available.len().saturating_sub(result.len() + split.len()) > 0 && !split.is_empty() {
        let i = if split.len() == 1 { 0 } else { rng.next_int_bounded(split.len() as i32) as usize };
        let mut item = split.remove(i);
        let half = item.count / 2;
        let count = if half == 1 { 1 } else { 1 + rng.next_int_bounded(half as i32) as u32 };
        let copy = item.with_count(count);
        item.count -= count;
        if item.count > 1 && rng.next_boolean() { split.push(item); } else { result.push(item); }
        if copy.count > 1 && rng.next_boolean() { split.push(copy); } else { result.push(copy); }
    }
    result.extend(split);
    for i in (1..result.len()).rev() {
        let j = rng.next_int_bounded((i + 1) as i32) as usize;
        result.swap(i, j);
    }
    if result.len() > available.len() { return Err("chest loot exceeds free slots".into()); }
    let mut output = slots.to_vec();
    for item in result { output[available.pop().unwrap()] = item; }
    Ok(output)
}

pub fn table_random_sequence(json: &str) -> Option<String> {
    let table: Table = serde_json::from_str(json).ok()?;
    table.random_sequence
}

/// Evaluate with the caller's live random source.
pub fn evaluate_with_random(json: &str, ctx: &LootContext, rng: &mut (impl LootRandom + ?Sized)) -> Vec<(String, u32)> {
    evaluate_with_random_status(json, ctx, rng).drops
}

/// Deterministic test wrapper; production must use `evaluate_with_random`.
pub fn evaluate(json: &str, ctx: &LootContext) -> Vec<(String, u32)> {
    evaluate_with_random(json, ctx, &mut crate::core::LegacyRandom::new(ctx.seed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::BlockRegistry;
    use crate::entity_types::EntityRegistry;

    #[derive(Default)]
    struct ScriptedRandom {
        floats: VecDeque<f32>,
        ints: VecDeque<i32>,
        bounds: Vec<i32>,
        float_calls: usize,
    }

    impl LootRandom for ScriptedRandom {
        fn next_float(&mut self) -> f32 {
            self.float_calls += 1;
            self.floats.pop_front().unwrap_or(0.0)
        }

        fn next_int_bounded(&mut self, bound: i32) -> i32 {
            self.bounds.push(bound);
            self.ints.pop_front().unwrap_or(0)
        }

        fn next_double(&mut self) -> f64 {
            panic!("loot evaluation must not request next_double")
        }
    }

    fn table(entry: &str) -> String {
        format!(r#"{{"pools":[{{"rolls":1,"entries":[{entry}]}}]}}"#)
    }

    fn item(name: &str) -> String {
        format!(r#"{{"type":"minecraft:item","name":"minecraft:{name}"}}"#)
    }

    #[test]
    fn enchant_with_levels_matches_native_book_sharpness_seed_vectors() {
        let function: Function = serde_json::from_str(r#"{"type":"minecraft:enchant_with_levels","levels":30,"options":"minecraft:sharpness"}"#).unwrap();
        let registry = std::sync::Arc::new(crate::inventory::native_component_context());
        let sharp = registry.id_by_registry("minecraft:enchantment", "minecraft:sharpness").unwrap();
        let ctx = LootContext { registry_context: Some(registry), ..Default::default() };
        for (seed, level) in [(1,3),(2,3),(3,3),(4,4),(5,3)] {
            let mut item = RawItem { name: "book".into(), count: 1, components: Default::default() };
            let mut rng = SeededChestRandom(crate::core::LegacyRandom::new(seed));
            let mut state = EvalState::new();
            function.apply_to(&mut item, &ctx, &mut rng, &mut state);
            assert!(state.complete);
            assert_eq!(item.name, "enchanted_book");
            let id = crate::items::item_registry().id_of(&item.name).unwrap() as u32;
            let stack = crate::inventory::Stack::with_patch(id, 1, item.components);
            let Some(component_core::Value::Enchantments(result)) = stack.effective_value(component_core::component_ids::STORED_ENCHANTMENTS) else { panic!("missing enchantments") };
            assert_eq!(result.get(&sharp), Some(&level), "seed {seed}");
        }
    }

    #[test]
    fn random_enchantment_uses_pinned_options_and_converts_books() {
        let json = r#"{"type":"minecraft:chest","pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:book","modifier":{"type":"minecraft:enchant_randomly","options":["minecraft:sharpness","minecraft:soul_speed"]}}]}]}"#;
        let ctx = LootContext { registry_context: Some(std::sync::Arc::new(crate::inventory::native_component_context())), ..Default::default() };
        let mut rng = ScriptedRandom { ints: VecDeque::from([0, 3]), ..Default::default() };
        let result = evaluate_chest_with_random_status(json, &ctx, &mut rng);
        assert!(result.complete);
        assert_eq!(result.drops, vec![("enchanted_book".to_string(), 1)]);
        let id = crate::items::item_registry().id_of("enchanted_book").unwrap() as u32;
        let stack = crate::inventory::Stack::with_patch(id, 1, result.component_patches[0].clone());
        let Some(component_core::Value::Enchantments(levels)) = stack.effective_value(component_core::component_ids::STORED_ENCHANTMENTS) else { panic!("missing stored enchantment") };
        assert_eq!(levels.get(&(ctx.registry_context.as_ref().unwrap().id_by_registry("minecraft:enchantment", "minecraft:sharpness").unwrap())), Some(&4));
        assert_eq!(rng.bounds, vec![2, 5]);
    }

    #[test]
    fn random_enchantment_filters_compatibility_and_checks_pinned_data() {
        for (id, _, enchantment) in crate::enchantments::ENCHANTMENTS.iter() {
            let data = LOOT_ENCHANTMENTS.enchantments.get(enchantment.path).unwrap();
            assert_eq!(data.max_level, enchantment.max_level, "{}", enchantment.path);
            assert_eq!(crate::enchantments::ENCHANTMENTS.id_of(enchantment.path), Some(id));
        }
        let json = r#"{"type":"minecraft:chest","pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:iron_sword","modifier":{"type":"minecraft:enchant_randomly","options":["minecraft:sharpness","minecraft:soul_speed"]}}]}]}"#;
        let ctx = LootContext { registry_context: Some(std::sync::Arc::new(crate::inventory::native_component_context())), ..Default::default() };
        let mut rng = ScriptedRandom::default();
        let result = evaluate_chest_with_random_status(json, &ctx, &mut rng);
        assert!(result.complete);
        assert_eq!(rng.bounds, vec![1, 5]);
        let id = crate::items::item_registry().id_of("iron_sword").unwrap() as u32;
        let stack = crate::inventory::Stack::with_patch(id, 1, result.component_patches[0].clone());
        let Some(component_core::Value::Enchantments(levels)) = stack.effective_value(component_core::component_ids::ENCHANTMENTS) else { panic!("missing enchantment") };
        assert_eq!(levels.len(), 1);
        assert_eq!(levels.get(&(ctx.registry_context.as_ref().unwrap().id_by_registry("minecraft:enchantment", "minecraft:sharpness").unwrap())), Some(&1));
        let unsupported = json.replace("minecraft:soul_speed", "#minecraft:unknown");
        assert!(!evaluate_chest_with_random_status(&unsupported, &ctx, &mut ScriptedRandom::default()).complete);
    }

    #[test]
    fn weighted_empty_entry_can_win_without_emitting_loot() {
        let json = r#"{"type":"minecraft:chest","pools":[{"rolls":1,"entries":[{"type":"minecraft:empty","weight":4},{"type":"minecraft:item","name":"minecraft:diamond","weight":1}]}]}"#;
        let mut empty = ScriptedRandom { ints: VecDeque::from([3]), ..Default::default() };
        let result = evaluate_chest_with_random_status(json, &LootContext::default(), &mut empty);
        assert!(result.complete);
        assert!(result.drops.is_empty());
        assert_eq!(empty.bounds, vec![5]);
        let mut item = ScriptedRandom { ints: VecDeque::from([4]), ..Default::default() };
        assert_eq!(evaluate_chest_with_random_status(json, &LootContext::default(), &mut item).drops,
            vec![("diamond".to_string(), 1)]);
    }

    #[test]
    fn chest_set_damage_uses_float_provider_and_item_durability() {
        let json = r#"{"type":"minecraft:chest","pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:iron_sword","modifier":{"type":"minecraft:set_damage","damage":{"type":"minecraft:uniform","min":0.1,"max":0.5}}}]}]}"#;
        let mut rng = ScriptedRandom { floats: VecDeque::from([0.5]), ..Default::default() };
        let result = evaluate_chest_with_random_status(json, &LootContext::default(), &mut rng);
        assert!(result.complete);
        let id = crate::items::item_registry().id_of("iron_sword").unwrap() as u32;
        let item = crate::inventory::Stack::with_patch(id, 1, result.component_patches[0].clone());
        assert_eq!(item.damage(), ((1.0f32 - (0.5f32 * (0.5 - 0.1) + 0.1)) * item.max_damage() as f32).floor() as u32);
        assert_eq!(rng.float_calls, 1);
        let undamageable = json.replace("iron_sword", "stone");
        let mut rng = ScriptedRandom::default();
        let result = evaluate_chest_with_random_status(&undamageable, &LootContext::default(), &mut rng);
        assert!(result.complete);
        assert_eq!(rng.float_calls, 0);
        let additive = r#"{"type":"minecraft:chest","pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:iron_sword","modifier":[{"type":"minecraft:set_damage","damage":0.5},{"type":"minecraft:set_damage","damage":0.25,"add":true}]}]}]}"#;
        let result = evaluate_chest_with_random_status(additive, &LootContext::default(), &mut ScriptedRandom::default());
        assert!(result.complete);
        let item = crate::inventory::Stack::with_patch(id, 1, result.component_patches[0].clone());
        let first_damage = (item.max_damage() as f32 * 0.5).floor();
        let remaining = 1.0 - first_damage / item.max_damage() as f32;
        assert_eq!(item.damage(), ((1.0 - (0.25 + remaining).clamp(0.0, 1.0)) * item.max_damage() as f32).floor() as u32);
    }

    #[test]
    fn chest_set_potion_preserves_count_and_rejects_unknown_potions() {
        let json = r#"{"type":"minecraft:chest","pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:tipped_arrow","modifier":[{"type":"minecraft:set_count","count":4},{"type":"minecraft:set_potion","id":"minecraft:poison"}]}]}]}"#;
        let result = evaluate_chest_with_random_status(json, &LootContext::default(), &mut ScriptedRandom::default());
        assert!(result.complete);
        assert_eq!(result.drops, vec![("tipped_arrow".to_string(), 4)]);
        let id = crate::items::item_registry().id_of("tipped_arrow").unwrap() as u32;
        let item = crate::inventory::Stack::with_patch(id, 4, result.component_patches[0].clone());
        assert_eq!(crate::brewing::potion_contents(&item).unwrap().potion, crate::brewing::potion_id("poison"));
        let unknown = json.replace("minecraft:poison", "minecraft:not_a_potion");
        assert!(!evaluate_chest_with_random_status(&unknown, &LootContext::default(), &mut ScriptedRandom::default()).complete);
    }

    #[test]
    fn trial_supply_table_can_produce_damaged_tools_and_potion_arrows() {
        let json = builtin_chest_table("minecraft:chests/trial_chambers/supply").unwrap();
        let mut saw_damaged = false;
        let mut saw_potion = false;
        for seed in 1..=200 {
            let mut rng = SeededChestRandom(crate::core::LegacyRandom::new(seed));
            let result = evaluate_chest_with_random_status(json, &LootContext::default(), &mut rng);
            if !result.complete { continue; }
            for ((name, count), patch) in result.drops.into_iter().zip(result.component_patches) {
                let Some(id) = crate::items::item_registry().id_of(&name) else { continue };
                let item = crate::inventory::Stack::with_patch(id as u32, count, patch);
                if name == "stone_pickaxe" && item.damage() > 0 { saw_damaged = true; }
                if name == "tipped_arrow" && crate::brewing::potion_contents(&item)
                    .is_some_and(|contents| contents.potion.is_some()) { saw_potion = true; }
            }
            if saw_damaged && saw_potion { break; }
        }
        assert!(saw_damaged && saw_potion, "actual pinned table must yield both modeled variants");
    }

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
        let ctx = |silk, fortune| LootContext { seed: 42, luck: 0, silk_touch: silk, fortune, ..Default::default() };
        let stone = crate::loot_tables_data::table_for("stone").unwrap();
        assert_eq!(evaluate(stone, &ctx(true, 0)), vec![("stone".to_string(), 1)]);
        assert_eq!(evaluate(stone, &ctx(false, 0)), vec![("cobblestone".to_string(), 1)]);
        let grass = crate::loot_tables_data::table_for("grass_block").unwrap();
        assert_eq!(evaluate(grass, &ctx(false, 0)), vec![("dirt".to_string(), 1)]);
        for name in ["dirt", "sand", "oak_log", "cobblestone", "cobbled_deepslate"] {
            let table = crate::loot_tables_data::table_for(name).unwrap();
            assert_eq!(evaluate(table, &ctx(false, 0)), vec![(name.to_string(), 1)], "{name}");
        }
    }

    #[test]
    fn evaluate_fortune_bonus_on_ore_uses_the_context_tool_level() {
        let coal = crate::loot_tables_data::table_for("coal_ore").unwrap();
        let base = evaluate(coal, &LootContext { seed: 7, luck: 0, silk_touch: false, fortune: 0, ..Default::default() });
        assert_eq!(base, vec![("coal".to_string(), 1)]);
        let lucky = evaluate(coal, &LootContext { seed: 7, luck: 0, silk_touch: false, fortune: 3, ..Default::default() });
        assert!(lucky.iter().any(|(item, count)| item == "coal" && *count >= 1),
            "fortune increases or preserves the coal count: {lucky:?}");
        let silk = evaluate(coal, &LootContext { seed: 7, luck: 0, silk_touch: true, fortune: 0, ..Default::default() });
        assert_eq!(silk, vec![("coal_ore".to_string(), 1)]);
    }

    #[test]
    fn pinned_block_tables_evaluate_without_unsupported_paths_in_common_contexts() {
        let contexts = [
            LootContext { seed: 42, tool_present: true, tool_name: Some("wooden_pickaxe"), can_harvest: true, has_this_entity: true, ..Default::default() },
            LootContext { seed: 42, silk_touch: true, tool_present: true, tool_name: Some("diamond_pickaxe"), can_harvest: true, has_this_entity: true, ..Default::default() },
            LootContext { seed: 42, fortune: 3, tool_present: true, tool_name: Some("diamond_pickaxe"), can_harvest: true, has_this_entity: true, ..Default::default() },
        ];
        let mut unsupported = Vec::new();
        for (name, _) in crate::loot_tables_data::BLOCK_LOOT_JSON {
            let Some(json) = crate::loot_tables_data::table_for(name) else { continue };
            for ctx in &contexts {
                let state_id = crate::worldgen::block_id(name)
                    .map(|id| crate::state_props::state_id_or_default(id, &[]));
                let properties = state_id.and_then(crate::state_props::state_values)
                    .map(|(_, values)| values).unwrap_or_default();
                let ctx = LootContext { block_name: Some(name), block_properties: properties, ..ctx.clone() };
                let result = evaluate_with_random_status(json, &ctx, &mut crate::core::LegacyRandom::new(ctx.seed));
                if !result.complete {
                    unsupported.push(format!("{name} (silk={}, fortune={})", ctx.silk_touch, ctx.fortune));
                }
            }
        }
        assert!(unsupported.is_empty(), "unsupported native block loot paths: {}", unsupported.join(", "));
    }

    #[test]
    fn block_drop_tables_exist_in_builtins_or_jar() {
        let blocks = BlockRegistry::builtin();
        assert_eq!(block_loot_table("oak_log"), "minecraft:blocks/oak_log");
        assert!(blocks.by_id(0).is_some());
        let entities = EntityRegistry::builtin();
        assert_eq!(entity_loot_table("skeleton"), "minecraft:entities/skeleton");
        assert!(entities.by_id(118).is_some());
    }

    #[test]
    fn real_xoroshiro_consumption_matches_native_long_stream() {
        let json = table(r#"{"type":"minecraft:item","name":"minecraft:stone","modifier":[{"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":0,"max":3}}]}"#);
        let mut rng = crate::core::Xoroshiro128PlusPlus::new(42);
        let parsed = serde_json::from_str::<Table>(&json);
        assert!(parsed.is_ok(), "uniform modifier decode failed: {:?}", parsed.err());
        let initial = rng.state();
        let drops = evaluate_with_random(&json, &LootContext::default(), &mut rng);
        assert_ne!(rng.state(), initial, "uniform modifier must advance the supplied random source");
        let mut expected = crate::core::Xoroshiro128PlusPlus::new(42);
        let after_evaluation = rng.state();
        let first = expected.next_long() as u64;
        assert_eq!(first, 13_750_795_694_971_935_007u64);
        assert_eq!(after_evaluation, expected.state(), "evaluation must consume exactly one long");
        let second = expected.next_long() as u64;
        assert_eq!(second, 7_341_713_790_291_473_579u64);
        assert_eq!(drops, vec![("stone".to_string(), ((first as u32 as u64 * 4) >> 32) as u32)]);
        assert_eq!(rng.next_long() as u64, second);
        assert_eq!(expected.next_long() as u64, 10_904_010_558_988_233_405u64);
    }

    #[test]
    fn deterministic_wrapper_uses_the_supplied_legacy_seed() {
        let json = table(r#"{"type":"minecraft:item","name":"minecraft:stone","modifier":{"type":"minecraft:set_count","count":{"type":"minecraft:binomial","n":4,"p":0.5}}}"#);
        let ctx = LootContext { seed: 99, ..Default::default() };
        let expected = evaluate_with_random(&json, &ctx, &mut crate::core::LegacyRandom::new(99));
        assert_eq!(evaluate(&json, &ctx), expected);
        assert_eq!(expected[0].1, 2);
    }

    #[test]
    fn uniform_is_inclusive_and_equal_bounds_do_not_consume_randomness() {
        let json = table(r#"{"type":"minecraft:item","name":"minecraft:stone","modifier":{"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":-2,"max":2}}}"#);
        let mut rng = ScriptedRandom { ints: VecDeque::from([2]), ..Default::default() };
        assert_eq!(evaluate_with_random(&json, &LootContext::default(), &mut rng), vec![("stone".to_string(), 0)]);
        assert_eq!(rng.bounds, vec![5]);
        let json = table(r#"{"type":"minecraft:item","name":"minecraft:stone","modifier":{"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":3,"max":3}}}"#);
        let mut rng = ScriptedRandom::default();
        assert_eq!(evaluate_with_random(&json, &LootContext::default(), &mut rng), vec![("stone".to_string(), 3)]);
        assert!(rng.bounds.is_empty());
    }

    #[test]
    fn binomial_samples_one_float_per_trial() {
        let json = table(r#"{"type":"minecraft:item","name":"minecraft:melon","modifier":{"type":"minecraft:set_count","count":{"type":"minecraft:binomial","n":3,"p":0.5}}}"#);
        let mut rng = ScriptedRandom { floats: VecDeque::from([0.1, 0.9, 0.2]), ..Default::default() };
        assert_eq!(evaluate_with_random(&json, &LootContext::default(), &mut rng), vec![("melon".to_string(), 2)]);
        assert_eq!(rng.float_calls, 3);
    }

    #[test]
    fn ore_drops_multiplies_the_count_by_next_int_fortune_plus_two() {
        let json = table(r#"{"type":"minecraft:item","name":"minecraft:coal","modifier":[{"type":"minecraft:set_count","count":4},{"type":"minecraft:apply_bonus","enchantment":"minecraft:fortune","formula":"minecraft:ore_drops"}]}"#);
        let mut rng = ScriptedRandom { ints: VecDeque::from([0]), ..Default::default() };
        let ctx = LootContext { fortune: 3, ..Default::default() };
        assert_eq!(evaluate_with_random(&json, &ctx, &mut rng), vec![("coal".to_string(), 4)]);
        assert_eq!(rng.bounds, vec![5]);
        let mut rng = ScriptedRandom { ints: VecDeque::from([4]), ..Default::default() };
        assert_eq!(evaluate_with_random(&json, &ctx, &mut rng), vec![("coal".to_string(), 16)]);
        let mut rng = ScriptedRandom::default();
        assert_eq!(evaluate_with_random(&json, &LootContext::default(), &mut rng), vec![("coal".to_string(), 4)]);
        assert!(rng.bounds.is_empty());
    }

    #[test]
    fn uniform_bonus_count_consumes_a_bounded_draw_even_without_fortune() {
        let json = table(r#"{"type":"minecraft:item","name":"minecraft:berries","modifier":[{"type":"minecraft:set_count","count":2},{"type":"minecraft:apply_bonus","enchantment":"minecraft:fortune","formula":"minecraft:uniform_bonus_count","parameters":{"bonusMultiplier":3}}]}"#);
        let mut rng = ScriptedRandom { ints: VecDeque::from([5]), ..Default::default() };
        let ctx = LootContext { fortune: 2, ..Default::default() };
        assert_eq!(evaluate_with_random(&json, &ctx, &mut rng), vec![("berries".to_string(), 7)]);
        assert_eq!(rng.bounds, vec![7]);
        let mut rng = ScriptedRandom::default();
        assert_eq!(evaluate_with_random(&json, &LootContext::default(), &mut rng), vec![("berries".to_string(), 2)]);
        assert_eq!(rng.bounds, vec![1]);
    }

    #[test]
    fn gravel_table_bonus_uses_fortune_index_and_fallback() {
        let gravel = crate::loot_tables_data::table_for("gravel").unwrap();
        let mut rng = ScriptedRandom { floats: VecDeque::from([0.5]), ..Default::default() };
        let ctx = LootContext { fortune: 3, ..Default::default() };
        assert_eq!(evaluate_with_random(gravel, &ctx, &mut rng), vec![("flint".to_string(), 1)]);
        let mut rng = ScriptedRandom { floats: VecDeque::from([0.5]), ..Default::default() };
        let ctx = LootContext::default();
        assert_eq!(evaluate_with_random(gravel, &ctx, &mut rng), vec![("gravel".to_string(), 1)]);
        let mut rng = ScriptedRandom::default();
        let ctx = LootContext { silk_touch: true, tool_present: true, ..Default::default() };
        assert_eq!(evaluate_with_random(gravel, &ctx, &mut rng), vec![("gravel".to_string(), 1)]);
        assert_eq!(rng.float_calls, 0);
    }

    #[test]
    fn group_draws_independently_for_each_pool_roll() {
        let json = r#"{"pools":[{"rolls":2,"entries":[{"type":"minecraft:group","children":[{"type":"minecraft:item","name":"minecraft:a","weight":1},{"type":"minecraft:item","name":"minecraft:b","weight":1}]}]}]}"#;
        let mut rng = ScriptedRandom { ints: VecDeque::from([0, 1]), ..Default::default() };
        assert_eq!(evaluate_with_random(json, &LootContext::default(), &mut rng), vec![("a".to_string(), 1), ("b".to_string(), 1)]);
        assert_eq!(rng.bounds, vec![2, 2]);
    }

    #[test]
    fn zero_weight_is_disabled_and_single_candidate_consumes_no_draw() {
        let json = r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:disabled","weight":0},{"type":"minecraft:item","name":"minecraft:enabled"}]}]}"#;
        let mut rng = ScriptedRandom::default();
        assert_eq!(evaluate_with_random(json, &LootContext::default(), &mut rng), vec![("enabled".to_string(), 1)]);
        assert!(rng.bounds.is_empty());

        let json = r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:alternatives","children":[{"type":"minecraft:item","name":"minecraft:disabled","weight":0},{"type":"minecraft:item","name":"minecraft:unreachable"}]},{"type":"minecraft:item","name":"minecraft:enabled"}]}]}"#;
        let mut rng = ScriptedRandom::default();
        assert_eq!(evaluate_with_random(json, &LootContext::default(), &mut rng), vec![("enabled".to_string(), 1)]);
        assert!(rng.bounds.is_empty());
    }

    #[test]
    fn composite_modifiers_run_after_descendant_modifiers() {
        let json = table(r#"{"type":"minecraft:alternatives","modifier":[{"type":"minecraft:set_count","count":10,"add":true}],"children":[{"type":"minecraft:item","name":"minecraft:stone","modifier":[{"type":"minecraft:set_count","count":2},{"type":"minecraft:set_count","count":3,"add":true}]}]}"#);
        let parsed = serde_json::from_str::<Table>(&json);
        assert!(parsed.is_ok(), "composite modifier decode failed: {:?}", parsed.err());
        let mut rng = ScriptedRandom::default();
        assert_eq!(evaluate_with_random(&json, &LootContext::default(), &mut rng), vec![("stone".to_string(), 15)]);
    }

    #[test]
    fn group_expands_every_leaf_before_the_pool_selects() {
        let json = r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:group","weight":100,"children":[{"type":"minecraft:item","name":"minecraft:a","weight":1},{"type":"minecraft:item","name":"minecraft:b","weight":9}]},{"type":"minecraft:item","name":"minecraft:c","weight":1}]}]}"#;
        let mut rng = ScriptedRandom { ints: VecDeque::from([9]), ..Default::default() };
        assert_eq!(evaluate_with_random(json, &LootContext::default(), &mut rng), vec![("b".to_string(), 1)]);
        assert_eq!(rng.bounds, vec![11]);
    }

    #[test]
    fn alternatives_choose_the_first_success_regardless_of_child_weights() {
        let json = table(r#"{"type":"minecraft:alternatives","children":[{"type":"minecraft:item","name":"minecraft:first","weight":0},{"type":"minecraft:item","name":"minecraft:second","weight":100}]}"#);
        let mut rng = ScriptedRandom::default();
        assert_eq!(evaluate_with_random(&json, &LootContext::default(), &mut rng), Vec::new());
        assert!(rng.bounds.is_empty());
    }

    #[test]
    fn native_item_modifiers_run_only_after_weighted_selection() {
        let json = r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:a","modifier":{"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":0,"max":4}}},{"type":"minecraft:item","name":"minecraft:b","modifier":{"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":0,"max":4}}}]}]}"#;
        let mut rng = ScriptedRandom { ints: VecDeque::from([1, 0]), ..Default::default() };
        assert_eq!(evaluate_with_random(json, &LootContext::default(), &mut rng), vec![("b".to_string(), 0)]);
        assert_eq!(rng.bounds, vec![2, 5]);
    }

    #[test]
    fn alternatives_and_sequence_consume_conditions_in_order() {
        let json = table(r#"{"type":"minecraft:alternatives","children":[{"type":"minecraft:item","name":"minecraft:a","condition":{"type":"minecraft:random_chance","chance":0.5}},{"type":"minecraft:item","name":"minecraft:b","condition":{"type":"minecraft:random_chance","chance":0.5}},{"type":"minecraft:item","name":"minecraft:c","condition":{"type":"minecraft:random_chance","chance":0.5}}]}"#);
        let mut rng = ScriptedRandom { floats: VecDeque::from([0.8, 0.2]), ..Default::default() };
        assert_eq!(evaluate_with_random(&json, &LootContext::default(), &mut rng), vec![("b".to_string(), 1)]);
        assert_eq!(rng.float_calls, 2);
        let json = table(r#"{"type":"minecraft:sequence","children":[{"type":"minecraft:item","name":"minecraft:a","condition":{"type":"minecraft:random_chance","chance":0.5}},{"type":"minecraft:item","name":"minecraft:b","condition":{"type":"minecraft:random_chance","chance":0.5}}]}"#);
        let mut rng = ScriptedRandom { floats: VecDeque::from([0.8]), ..Default::default() };
        assert_eq!(evaluate_with_random(&json, &LootContext::default(), &mut rng), Vec::new());
        assert_eq!(rng.float_calls, 1);
    }

    #[test]
    fn empty_entry_is_a_successful_empty_alternative() {
        let json = table(r#"{"type":"minecraft:alternatives","children":[{"type":"minecraft:empty"},{"type":"minecraft:item","name":"minecraft:unreachable"}]}"#);
        let mut rng = ScriptedRandom::default();
        assert_eq!(evaluate_with_random(&json, &LootContext::default(), &mut rng), Vec::new());
    }

    #[test]
    fn explosion_decay_rolls_once_per_item_and_survival_uses_inverse_radius() {
        let json = table(r#"{"type":"minecraft:item","name":"minecraft:stone","modifier":[{"type":"minecraft:set_count","count":3},{"type":"minecraft:explosion_decay"}]}"#);
        let mut rng = ScriptedRandom { floats: VecDeque::from([0.5, 0.6, 0.2]), ..Default::default() };
        let ctx = LootContext { explosion_radius: Some(2.0), ..Default::default() };
        assert_eq!(evaluate_with_random(&json, &ctx, &mut rng), vec![("stone".to_string(), 2)]);
        assert_eq!(rng.float_calls, 3);
        let mut rng = ScriptedRandom::default();
        assert_eq!(evaluate_with_random(&json, &LootContext::default(), &mut rng), vec![("stone".to_string(), 3)]);
        assert_eq!(rng.float_calls, 0);
        let json = table(r#"{"type":"minecraft:item","name":"minecraft:stone","condition":{"type":"minecraft:survives_explosion"}}"#);
        let mut rng = ScriptedRandom { floats: VecDeque::from([0.5]), ..Default::default() };
        assert_eq!(evaluate_with_random(&json, &ctx, &mut rng), vec![("stone".to_string(), 1)]);
        let mut rng = ScriptedRandom { floats: VecDeque::from([0.51]), ..Default::default() };
        assert!(evaluate_with_random(&json, &ctx, &mut rng).is_empty());
        let mut rng = ScriptedRandom { floats: VecDeque::from([0.49]), ..Default::default() };
        assert_eq!(evaluate_with_random(&json, &ctx, &mut rng), vec![("stone".to_string(), 1)]);
    }

    #[test]
    fn limit_count_clamps_after_negative_random_counts() {
        let json = crate::loot_tables_data::table_for("brown_mushroom_block").unwrap();
        let mut rng = ScriptedRandom { ints: VecDeque::from([0]), ..Default::default() };
        assert_eq!(evaluate_with_random(json, &LootContext::default(), &mut rng), vec![("brown_mushroom".to_string(), 0)]);
        assert_eq!(rng.bounds, vec![9]);
    }

    #[test]
    fn match_tool_supports_only_explicit_enchantment_requirements() {
        let fortune = table(r#"{"type":"minecraft:item","name":"minecraft:ore","condition":{"type":"minecraft:match_tool","predicate":{"enchantments":[{"enchantments":"minecraft:fortune","levels":{"min":2}}]}}}"#);
        let mut rng = ScriptedRandom::default();
        assert_eq!(evaluate_with_random(&fortune, &LootContext { fortune: 1, tool_present: true, ..Default::default() }, &mut rng), Vec::new());
        assert_eq!(evaluate_with_random(&fortune, &LootContext { fortune: 2, tool_present: true, ..Default::default() }, &mut rng), vec![("ore".to_string(), 1)]);
        let silk = table(r#"{"type":"minecraft:item","name":"minecraft:stone","condition":{"type":"minecraft:match_tool","predicate":{"components":{"minecraft:enchantments":[{"enchantments":"minecraft:silk_touch","levels":{"min":1}}]}}}}"#);
        assert_eq!(evaluate_with_random(&silk, &LootContext { silk_touch: true, tool_present: true, ..Default::default() }, &mut rng), vec![("stone".to_string(), 1)]);
        assert_eq!(evaluate_with_random(&silk, &LootContext::default(), &mut rng), Vec::new());
    }

    #[test]
    fn block_properties_support_has_property_and_match_block() {
        let json = table(r#"{"type":"minecraft:item","name":"minecraft:wheat","condition":{"type":"minecraft:has_property","property":"age","value":"7"}}"#);
        let mut rng = ScriptedRandom::default();
        let ctx = LootContext { block_name: Some("minecraft:wheat"), block_properties: vec![("age", "7")], ..Default::default() };
        assert_eq!(evaluate_with_random(&json, &ctx, &mut rng), vec![("wheat".to_string(), 1)]);
        let json = table(r#"{"type":"minecraft:item","name":"minecraft:wheat","condition":{"type":"minecraft:match_block","blocks":"minecraft:wheat","state":{"age":"7"}}}"#);
        assert_eq!(evaluate_with_random(&json, &ctx, &mut rng), vec![("wheat".to_string(), 1)]);
        assert_eq!(evaluate_with_random(&json, &LootContext::default(), &mut rng), Vec::new());
    }

    #[test]
    fn entity_properties_empty_this_predicate_uses_the_loot_context() {
        let json = table(r#"{"type":"minecraft:item","name":"minecraft:snow","condition":{"type":"minecraft:entity_properties","entity":"this","predicate":{}}}"#);
        let absent = evaluate_with_random_status(&json, &LootContext::default(), &mut ScriptedRandom::default());
        assert!(absent.drops.is_empty());
        assert!(absent.complete);
        let present = LootContext { has_this_entity: true, ..Default::default() };
        let result = evaluate_with_random_status(&json, &present, &mut ScriptedRandom::default());
        assert_eq!(result.drops, vec![("snow".to_string(), 1)]);
        assert!(result.complete);
    }

    #[test]
    fn unknown_entity_properties_predicates_fail_closed() {
        let json = table(r#"{"type":"minecraft:item","name":"minecraft:snow","condition":{"type":"minecraft:entity_properties","entity":"this","predicate":{"type":"minecraft:slime"}}}"#);
        let ctx = LootContext { has_this_entity: true, ..Default::default() };
        let result = evaluate_with_random_status(&json, &ctx, &mut ScriptedRandom::default());
        assert!(result.drops.is_empty());
        assert!(!result.complete);
    }

    #[test]
    fn random_chance_with_looting_uses_the_fortune_indexed_chance() {
        let json = table(r#"{"type":"minecraft:item","name":"minecraft:drop","condition":{"type":"minecraft:random_chance_with_looting","chances":[0.1,0.5,1.0]}}"#);
        let mut rng = ScriptedRandom { floats: VecDeque::from([0.75]), ..Default::default() };
        let ctx = LootContext { fortune: 2, ..Default::default() };
        assert_eq!(evaluate_with_random(&json, &ctx, &mut rng), vec![("drop".to_string(), 1)]);
        let mut rng = ScriptedRandom { floats: VecDeque::from([0.75]), ..Default::default() };
        assert!(evaluate_with_random(&json, &LootContext::default(), &mut rng).is_empty());
    }

    #[test]
    fn pool_rolls_use_the_random_number_provider() {
        let json = r#"{"pools":[{"rolls":{"type":"minecraft:uniform","min":1,"max":3},"entries":[{"type":"minecraft:item","name":"minecraft:stone"}]}]}"#;
        let mut rng = ScriptedRandom { ints: VecDeque::from([2]), ..Default::default() };
        assert_eq!(evaluate_with_random(json, &LootContext::default(), &mut rng), vec![("stone".to_string(), 1), ("stone".to_string(), 1), ("stone".to_string(), 1)]);
        assert_eq!(rng.bounds, vec![3]);
    }

    #[test]
    fn function_sequences_and_conditions_apply_in_order() {
        let json = table(r#"{"type":"minecraft:item","name":"minecraft:stone","modifier":{"type":"minecraft:sequence","functions":[{"type":"minecraft:set_count","count":2},{"type":"minecraft:set_count","count":{"type":"minecraft:binomial","n":2,"p":1.0},"add":true,"condition":{"type":"minecraft:survives_explosion"}}]}}"#);
        let mut rng = ScriptedRandom::default();
        assert_eq!(evaluate_with_random(&json, &LootContext::default(), &mut rng), vec![("stone".to_string(), 4)]);
        assert_eq!(rng.float_calls, 2);
    }

    #[test]
    fn numeric_modifier_condition_consumes_randomness_once() {
        let json = table(r#"{"type":"minecraft:item","name":"minecraft:stone","modifier":{"type":"minecraft:set_count","count":4,"condition":{"type":"minecraft:survives_explosion"}}}"#);
        let mut rng = ScriptedRandom { floats: VecDeque::from([0.1, 0.9]), ..Default::default() };
        let ctx = LootContext { explosion_radius: Some(2.0), ..Default::default() };
        assert_eq!(evaluate_with_random(&json, &ctx, &mut rng), vec![("stone".to_string(), 4)]);
        assert_eq!(rng.float_calls, 1);
    }

    #[test]
    fn binomial_bonus_adds_one_success_per_fortune_round() {
        let json = table(r#"{"type":"minecraft:item","name":"minecraft:beetroot","modifier":{"type":"minecraft:apply_bonus","enchantment":"minecraft:fortune","formula":"minecraft:binomial_with_bonus_count","parameters":{"extra":3,"probability":0.5}}}"#);
        let mut rng = ScriptedRandom { floats: VecDeque::from([0.1, 0.9, 0.2, 0.8, 0.3]), ..Default::default() };
        let ctx = LootContext { fortune: 2, ..Default::default() };
        assert_eq!(evaluate_with_random(&json, &ctx, &mut rng), vec![("beetroot".to_string(), 4)]);
        assert_eq!(rng.float_calls, 5);
    }

    #[test]
    fn composite_conditions_short_circuit_in_native_order() {
        let json = table(r#"{"type":"minecraft:item","name":"minecraft:stone","condition":{"type":"minecraft:all_of","terms":[{"type":"minecraft:inverted","term":"minecraft:tool/can_silk_touch"},{"type":"minecraft:any_of","terms":[{"type":"minecraft:random_chance","chance":0.5},"minecraft:tool/can_silk_touch"]}]}}"#);
        let mut rng = ScriptedRandom { floats: VecDeque::from([0.2]), ..Default::default() };
        assert_eq!(evaluate_with_random(&json, &LootContext::default(), &mut rng), vec![("stone".to_string(), 1)]);
        assert_eq!(rng.float_calls, 1);
        let mut rng = ScriptedRandom::default();
        assert!(evaluate_with_random(&json, &LootContext { silk_touch: true, ..Default::default() }, &mut rng).is_empty());
        assert_eq!(rng.float_calls, 0);
    }

    #[test]
    fn unknown_conditions_and_entries_fail_closed() {
        let mut rng = ScriptedRandom::default();
        let json = table(r#"{"type":"minecraft:item","name":"minecraft:bad","condition":{"type":"minecraft:unknown"}}"#);
        let result = evaluate_with_random_status(&json, &LootContext::default(), &mut rng);
        assert!(result.drops.is_empty());
        assert!(!result.complete);
        let json = table(r#"{"type":"minecraft:item","name":"minecraft:bad","condition":{"type":"minecraft:inverted","term":{"type":"minecraft:unknown"}}}"#);
        let result = evaluate_with_random_status(&json, &LootContext::default(), &mut rng);
        assert!(result.drops.is_empty());
        assert!(!result.complete);
        let json = table(r#"{"type":"minecraft:item","name":"minecraft:partial","condition":{"type":"minecraft:any_of","terms":[{"type":"minecraft:unknown"},"minecraft:tool/can_silk_touch"]}}"#);
        let result = evaluate_with_random_status(&json, &LootContext { silk_touch: true, ..Default::default() }, &mut rng);
        assert_eq!(result.drops, vec![("partial".to_string(), 1)]);
        assert!(!result.complete);
        let json = table(r#"{"type":"minecraft:unknown","name":"minecraft:bad"}"#);
        let result = evaluate_with_random_status(&json, &LootContext::default(), &mut rng);
        assert!(result.drops.is_empty());
        assert!(!result.complete);
        let result = evaluate_with_random_status("not json", &LootContext::default(), &mut rng);
        assert!(!result.complete);
        assert!(result.drops.is_empty());
    }

    #[test]
    fn unknown_providers_and_functions_do_not_invent_counts_or_drops() {
        let mut rng = ScriptedRandom::default();
        let json = r#"{"pools":[{"rolls":{"type":"minecraft:unknown"},"entries":[{"type":"minecraft:item","name":"minecraft:bad"}]}]}"#;
        let result = evaluate_with_random_status(json, &LootContext::default(), &mut rng);
        assert!(result.drops.is_empty());
        assert!(!result.complete);
        let json = table(r#"{"type":"minecraft:item","name":"minecraft:stone","modifier":[{"type":"minecraft:set_count","count":2},{"type":"minecraft:unknown"}]}"#);
        let result = evaluate_with_random_status(&json, &LootContext::default(), &mut rng);
        assert_eq!(result.drops, vec![("stone".to_string(), 2)]);
        assert!(!result.complete);
        let json = table(r#"{"type":"minecraft:item","name":"minecraft:stone","modifier":{"type":"minecraft:set_count","count":{"type":"minecraft:unknown"}}}"#);
        let result = evaluate_with_random_status(&json, &LootContext::default(), &mut rng);
        assert_eq!(result.drops, vec![("stone".to_string(), 1)]);
        assert!(!result.complete);
    }

    #[test]
    fn unknown_tool_predicates_fail_closed() {
        let json = table(r##"{"type":"minecraft:item","name":"minecraft:amethyst_shard","condition":{"type":"minecraft:match_tool","predicate":{"items":"#minecraft:unknown"}}}"##);
        let result = evaluate_with_random_status(&json, &LootContext { tool_present: true, can_harvest: true, ..Default::default() }, &mut ScriptedRandom::default());
        assert!(result.drops.is_empty());
        assert!(!result.complete);
    }

    #[test]
    fn native_location_check_requires_the_matching_other_half() {
        let json = crate::loot_tables_data::table_for("tall_grass").unwrap();
        let ctx = LootContext {
            tool_present: true,
            tool_name: Some("shears"),
            can_shear: true,
            block_name: Some("tall_grass"),
            block_properties: vec![("half", "lower")],
            above: Some(BlockProbe {
                name: "tall_grass",
                properties: vec![("half", "upper")],
            }),
            ..Default::default()
        };
        assert_eq!(evaluate_with_random(json, &ctx, &mut ScriptedRandom::default()), vec![("short_grass".to_string(), 2)]);
        assert!(evaluate_with_random(
            json,
            &LootContext { above: None, ..ctx },
            &mut ScriptedRandom::default(),
        ).is_empty());
    }

    #[test]
    fn shear_and_cluster_tool_predicates_use_the_held_tool() {
        let shears = table(r#"{"type":"minecraft:item","name":"minecraft:fern","condition":"minecraft:tool/can_shear"}"#);
        assert_eq!(evaluate(&shears, &LootContext { can_shear: true, ..Default::default() }), vec![("fern".to_string(), 1)]);
        let cluster = crate::loot_tables_data::table_for("amethyst_cluster").unwrap();
        let drops = evaluate(cluster, &LootContext { seed: 42, tool_present: true, tool_name: Some("diamond_pickaxe"), can_harvest: true, ..Default::default() });
        assert_eq!(drops, vec![("amethyst_shard".to_string(), 4)]);
    }
}
