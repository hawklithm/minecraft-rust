//! Minecraft 26.3 player statistics used by `ServerStatsCounter`.

use std::collections::{BTreeMap, BTreeSet};

const DATA_VERSION: i32 = 5023;
const MAX_FILE_BYTES: usize = 16 * 1024 * 1024;
const REGISTRIES_26_3: &str = include_str!("../data/stat_registries_26_3.json");

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct StatKey {
    stat_type: String,
    value: String,
}

#[derive(Debug, Clone, Default)]
pub struct PlayerStats {
    values: BTreeMap<String, BTreeMap<String, i32>>,
    dirty: BTreeSet<StatKey>,
}

#[derive(Debug, Clone)]
struct StatTypeInfo {
    id: u32,
    value_registry: String,
}

#[derive(serde::Deserialize)]
struct NativeStatRegistries {
    protocol: u32,
    stat_types: Vec<NativeStatType>,
    custom_stats: Vec<NativeCustomStat>,
}
#[derive(serde::Deserialize)]
struct NativeStatType {
    id: u32,
    name: String,
    value_registry: String,
}
#[derive(serde::Deserialize)]
struct NativeCustomStat {
    id: u32,
    name: String,
}
struct RegistryIndexes {
    stat_types: BTreeMap<String, StatTypeInfo>,
    custom_stats: BTreeMap<String, u32>,
}

fn registry_indexes() -> &'static RegistryIndexes {
    static INDEXES: std::sync::OnceLock<RegistryIndexes> = std::sync::OnceLock::new();
    INDEXES.get_or_init(|| {
        let root: NativeStatRegistries = serde_json::from_str(REGISTRIES_26_3)
            .expect("pinned Native 26.3 statistic registry table");
        assert_eq!(root.protocol, 777);
        RegistryIndexes {
            stat_types: root
                .stat_types
                .into_iter()
                .map(|entry| {
                    (
                        entry.name,
                        StatTypeInfo {
                            id: entry.id,
                            value_registry: entry.value_registry,
                        },
                    )
                })
                .collect(),
            custom_stats: root
                .custom_stats
                .into_iter()
                .map(|entry| (entry.name, entry.id))
                .collect(),
        }
    })
}

fn raw_value_id(value_registry: &str, value: &str) -> Option<u32> {
    let value = component_core::identifier::canonical(value).ok()?;
    let path = value.strip_prefix("minecraft:").unwrap_or(&value);
    match value_registry {
        "minecraft:item" => crate::items::item_registry()
            .id_of(path)
            .map(|id| id as u32),
        "minecraft:block" => crate::block_interaction::block_registry()
            .id_of(path)
            .map(|id| id as u32),
        "minecraft:entity_type" => crate::entity_types::ENTITY_TYPES
            .id_of(path)
            .map(|id| id as u32),
        "minecraft:custom_stat" => registry_indexes().custom_stats.get(&value).copied(),
        _ => None,
    }
}

impl PlayerStats {
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_FILE_BYTES {
            return Err(format!("statistics file exceeds {MAX_FILE_BYTES} bytes"));
        }
        let root: serde_json::Value = serde_json::from_slice(bytes)
            .map_err(|error| format!("parse statistics JSON: {error}"))?;
        let data_version = root
            .get("DataVersion")
            .and_then(serde_json::Value::as_i64)
            .ok_or("statistics DataVersion is missing or invalid")?;
        if data_version != i64::from(DATA_VERSION) {
            return Err(format!("statistics DataVersion {data_version} needs Native DataFixer support; current is {DATA_VERSION}"));
        }
        let mut result = Self::default();
        let Some(stats) = root.get("stats") else {
            return Ok(result);
        };
        let stats = stats
            .as_object()
            .ok_or("statistics stats must be an object")?;
        for (stat_type, values) in stats {
            let stat_type = component_core::identifier::canonical(stat_type)
                .map_err(|_| format!("invalid statistic type identifier {stat_type}"))?;
            let info = registry_indexes()
                .stat_types
                .get(&stat_type)
                .ok_or_else(|| format!("unknown Native statistic type {stat_type}"))?;
            let values = values
                .as_object()
                .ok_or_else(|| format!("statistics category {stat_type} must be an object"))?;
            let mut parsed_values = BTreeMap::new();
            for (name, value) in values {
                let name = component_core::identifier::canonical(name)
                    .map_err(|_| format!("invalid statistic identifier {stat_type}/{name}"))?;
                let count = value
                    .as_i64()
                    .and_then(|value| i32::try_from(value).ok())
                    .ok_or_else(|| format!("statistic {stat_type}/{name} must be an i32"))?;
                if raw_value_id(&info.value_registry, &name).is_none() {
                    return Err(format!("unknown Native statistic value {stat_type}/{name}"));
                }
                parsed_values.insert(name, count);
            }
            result.values.insert(stat_type, parsed_values);
        }
        Ok(result)
    }

    pub fn to_json_bytes(&self) -> Result<Vec<u8>, String> {
        let root = serde_json::json!({"stats": self.values, "DataVersion": DATA_VERSION});
        let bytes = serde_json::to_vec_pretty(&root)
            .map_err(|error| format!("encode statistics JSON: {error}"))?;
        if bytes.len() > MAX_FILE_BYTES {
            return Err(format!("statistics file exceeds {MAX_FILE_BYTES} bytes"));
        }
        Ok(bytes)
    }

    pub fn increment_item_used(&mut self, item: &str) {
        let item = component_core::identifier::canonical(item)
            .expect("built-in item statistics use valid identifiers");
        self.increment("minecraft:used", &item, 1);
    }

    pub fn increment_damage_dealt(&mut self, damage: f32) {
        // Java Math.round(actualHealthLost * 10.0f), with saturating stat sum.
        let amount = (damage * 10.0 + 0.5).floor().clamp(0.0, i32::MAX as f32) as i32;
        self.increment("minecraft:custom", "minecraft:damage_dealt", amount);
    }

    pub fn increment_item_dropped(&mut self, item: &str, count: u32) {
        let item = component_core::identifier::canonical(item)
            .expect("built-in item statistics use valid identifiers");
        self.increment("minecraft:dropped", &item, count as i32);
    }

    pub fn increment_item_picked_up(&mut self, item: &str, count: u32) {
        let item = component_core::identifier::canonical(item)
            .expect("built-in item statistics use valid identifiers");
        self.increment("minecraft:picked_up", &item, count as i32);
    }

    pub fn increment_drop(&mut self) {
        self.increment("minecraft:custom", "minecraft:drop", 1);
    }

    /// One `minecraft:custom` statistic (for example `enchant_item`).
    pub fn increment_custom(&mut self, value: &str) {
        let value = component_core::identifier::canonical(value)
            .expect("built-in custom statistics use valid identifiers");
        self.increment("minecraft:custom", &value, 1);
    }

    fn increment(&mut self, stat_type: &str, value: &str, delta: i32) {
        let current = self
            .values
            .entry(stat_type.to_owned())
            .or_default()
            .entry(value.to_owned())
            .or_default();
        *current = ((*current as i64 + delta as i64).min(i64::from(i32::MAX))) as i32;
        self.dirty.insert(StatKey {
            stat_type: stat_type.to_owned(),
            value: value.to_owned(),
        });
    }

    pub fn mark_all_dirty(&mut self) {
        self.dirty
            .extend(self.values.iter().flat_map(|(stat_type, values)| {
                values.keys().map(|value| StatKey {
                    stat_type: stat_type.clone(),
                    value: value.clone(),
                })
            }));
    }

    /// Native `sendStats`: drain dirty stat entries as `[type id, value id, count]` rows.
    pub fn take_dirty_wire(&mut self) -> Vec<(u32, u32, u32)> {
        std::mem::take(&mut self.dirty)
            .into_iter()
            .filter_map(|key| {
                let stat_type = registry_indexes().stat_types.get(key.stat_type.as_str())?;
                let value_id = raw_value_id(&stat_type.value_registry, &key.value)?;
                let value = self.values.get(&key.stat_type)?.get(&key.value).copied()?;
                Some((stat_type.id, value_id, value as u32))
            })
            .collect()
    }

    pub fn value(&self, stat_type: &str, value: &str) -> i32 {
        self.values
            .get(stat_type)
            .and_then(|values| values.get(value))
            .copied()
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_26_3_stats_fixture_roundtrips_and_drains_all_supported_categories() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/player_stats_26_3.json")).unwrap();
        let native = &fixture["native_json"];
        let mut stats = PlayerStats::from_json_bytes(&serde_json::to_vec(native).unwrap()).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&stats.to_json_bytes().unwrap()).unwrap(),
            *native
        );
        assert!(
            stats.take_dirty_wire().is_empty(),
            "newly parsed Native stats start clean"
        );
        stats.mark_all_dirty();
        let dirty = stats.take_dirty_wire();
        assert_eq!(dirty.len(), 5);
        assert!(
            dirty.contains(&(2, 1007, 1)),
            "ITEM_USED apple uses Native raw IDs"
        );
        assert!(
            dirty.contains(&(2, 1067, 2)),
            "ITEM_USED bread uses Native raw IDs"
        );
        assert!(
            stats.take_dirty_wire().is_empty(),
            "Native getDirty drains its set"
        );
    }

    #[test]
    fn item_used_increment_matches_native_integer_clamp_and_wrap() {
        let mut stats = PlayerStats::default();
        stats.increment("minecraft:used", "minecraft:apple", i32::MAX);
        stats.increment_item_used("minecraft:apple");
        assert_eq!(stats.value("minecraft:used", "minecraft:apple"), i32::MAX);
        assert_eq!(stats.take_dirty_wire(), vec![(2, 1007, i32::MAX as u32)]);
        stats.increment("minecraft:used", "minecraft:apple", i32::MIN);
        stats.increment_item_used("minecraft:apple");
        assert_eq!(stats.value("minecraft:used", "minecraft:apple"), 0);
        let mut wrapped = PlayerStats::default();
        wrapped.increment("minecraft:used", "minecraft:apple", i32::MIN);
        wrapped.increment("minecraft:used", "minecraft:apple", -1);
        assert_eq!(
            wrapped.value("minecraft:used", "minecraft:apple"),
            i32::MAX,
            "Native casts a long underflow back to signed i32"
        );
    }

    #[test]
    fn native_item_drop_and_pickup_stats_use_registry_ids_and_counts() {
        let mut stats = PlayerStats::default();
        stats.increment_item_dropped("apple", 3);
        stats.increment_drop();
        stats.increment_item_picked_up("minecraft:apple", 2);
        assert_eq!(
            stats.take_dirty_wire(),
            vec![(8, 24, 1), (5, 1007, 3), (4, 1007, 2)],
        );
        assert_eq!(stats.take_dirty_wire(), Vec::new());
    }

    #[test]
    fn stat_identifiers_canonicalize_default_namespace_and_reject_old_item_aliases() {
        let missing_namespace: serde_json::Value =
            serde_json::json!({"DataVersion": DATA_VERSION, "stats": {"used": {"apple": 3}}});
        let stats =
            PlayerStats::from_json_bytes(&serde_json::to_vec(&missing_namespace).unwrap()).unwrap();
        assert_eq!(stats.value("minecraft:used", "minecraft:apple"), 3);
        let saved: serde_json::Value =
            serde_json::from_slice(&stats.to_json_bytes().unwrap()).unwrap();
        assert_eq!(
            saved["stats"]["minecraft:used"].as_object().unwrap().len(),
            1
        );
        assert_eq!(saved["stats"]["minecraft:used"]["minecraft:apple"], 3);
        let old_alias: serde_json::Value = serde_json::json!({"DataVersion": DATA_VERSION, "stats": {"minecraft:used": {"sentry_smithing_template": 1}}});
        assert!(
            PlayerStats::from_json_bytes(&serde_json::to_vec(&old_alias).unwrap()).is_err(),
            "Native stat registry lookup rejects storage-only historical item aliases"
        );
    }
}
