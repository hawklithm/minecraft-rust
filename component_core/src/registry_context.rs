//! Connection/world-scoped names and NBT metadata collected from actual
//! RegistryData payloads. Fixed references use audited protocol builtin ids.
use crate::persistent::RegistryIds;
use crate::value_hash::{ReferenceRegistry, RegistryNames};
use crate::{Cursor, Error, Tag, MAX_WIRE_BYTES};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
mod builtin {
    include!("reference_names.rs");
}
mod sound_events {
    include!("sound_event_names_26_3.rs");
}
pub use builtin::{MOB_EFFECT_NAMES, POTION_NAMES};
// Native Java 26.3 registry order: consume_effect_type (census registry ids).
const CONSUME_EFFECT_TYPE_NAMES: [&str; 5] = [
    "minecraft:apply_effects",
    "minecraft:remove_effects",
    "minecraft:clear_all_effects",
    "minecraft:teleport_randomly",
    "minecraft:play_sound",
];
// The native `Consumable` default references GENERIC_EAT. The pinned 26.3
// sound_event registry reports it at protocol id 702.
const DEFAULT_CONSUME_SOUND: (u32, &str) = (702, "minecraft:entity.generic.eat");
const MAX_ENTRIES: usize = 65536;
const MAX_REGISTRIES: usize = 256;
const MAX_CONTEXT_BYTES: usize = 16 * 1024 * 1024;
const MAX_CONTEXT_NODES: usize = 262144;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegistryEntry {
    pub name: Arc<str>,
    pub data: Option<Arc<Tag>>,
}
#[derive(Clone, Debug, PartialEq, Eq, Default)]
struct RegistryTable {
    entries: Vec<RegistryEntry>,
    ids: BTreeMap<Arc<str>, u32>,
}
#[derive(Clone, PartialEq, Eq, Default)]
pub struct RegistryContext {
    tables: BTreeMap<String, Arc<RegistryTable>>,
    bytes: usize,
    nodes: usize,
    entries: usize,
}
impl std::fmt::Debug for RegistryContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegistryContext")
            .field("registries", &self.tables.len())
            .field("entries", &self.entries)
            .field("bytes", &self.bytes)
            .field("nodes", &self.nodes)
            .finish()
    }
}
fn read_identifier(cursor: &mut Cursor<'_>) -> Result<String, Error> {
    let size = cursor.varint()? as usize;
    if size > 32767 * 3 {
        return Err(Error::Limit);
    }
    let value = std::str::from_utf8(cursor.take(size)?).map_err(|_| Error::Invalid)?;
    if value.encode_utf16().count() > 32767 {
        return Err(Error::Limit);
    }
    crate::identifier::canonical(value)
}
impl RegistryContext {
    pub fn registry_keys(&self) -> impl Iterator<Item = &str> {
        self.tables.keys().map(String::as_str)
    }
    pub fn entries(&self, registry: &str) -> Option<&[RegistryEntry]> {
        self.tables.get(registry).map(|v| v.entries.as_slice())
    }
    pub fn name_by_registry(&self, registry: &str, id: u32) -> Option<&str> {
        let index = id as usize;
        match registry {
            "minecraft:potion" => POTION_NAMES.get(index).copied(),
            "minecraft:mob_effect" => MOB_EFFECT_NAMES.get(index).copied(),
            "minecraft:consume_effect_type" => match self.tables.get(registry) {
                Some(table) => table.entries.get(index).map(|entry| entry.name.as_ref()),
                None => CONSUME_EFFECT_TYPE_NAMES.get(index).copied(),
            },
            "minecraft:sound_event" => match self.tables.get(registry) {
                Some(table) => table.entries.get(index).map(|entry| entry.name.as_ref()),
                None => sound_events::SOUND_EVENT_NAMES_26_3.get(index).copied(),
            },
            _ => self
                .tables
                .get(registry)?
                .entries
                .get(index)
                .map(|entry| entry.name.as_ref()),
        }
    }
    pub fn id_by_registry(&self, registry: &str, name: &str) -> Option<u32> {
        match registry {
            "minecraft:potion" => POTION_NAMES
                .iter()
                .position(|v| *v == name)
                .map(|v| v as u32),
            "minecraft:mob_effect" => MOB_EFFECT_NAMES
                .iter()
                .position(|v| *v == name)
                .map(|v| v as u32),
            "minecraft:consume_effect_type" => match self.tables.get(registry) {
                Some(table) => table.ids.get(name).copied(),
                None => CONSUME_EFFECT_TYPE_NAMES.iter().position(|v| *v == name).map(|v| v as u32),
            },
            "minecraft:sound_event" => match self.tables.get(registry) {
                Some(table) => table.ids.get(name).copied(),
                None => sound_events::SOUND_EVENT_NAMES_26_3.iter().position(|v| *v == name).map(|v| v as u32),
            },
            _ => self.tables.get(registry)?.ids.get(name).copied(),
        }
    }
    /// RegistryData can arrive in multiple packets for one registry. Native
    /// configuration collects these in order; ids are assigned by that order.
    /// Metadata and names commit only after the entire bounded frame validates.
    pub fn observe_registry_data(&mut self, payload: &[u8]) -> Result<(), Error> {
        if payload.len() > MAX_WIRE_BYTES
            || self.bytes.checked_add(payload.len()).ok_or(Error::Limit)? > MAX_CONTEXT_BYTES
        {
            return Err(Error::Limit);
        }
        let mut cursor = Cursor::new(payload, 0);
        let registry = read_identifier(&mut cursor)?;
        let count = cursor.varint()? as usize;
        if count > MAX_ENTRIES || self.entries.checked_add(count).ok_or(Error::Limit)? > MAX_ENTRIES
        {
            return Err(Error::Limit);
        }
        if !self.tables.contains_key(&registry) && self.tables.len() >= MAX_REGISTRIES {
            return Err(Error::Limit);
        }
        let previous = self.tables.get(&registry);
        let previous_len = previous.map(|t| t.entries.len()).unwrap_or(0);
        let mut entries = Vec::with_capacity(count.min(4096));
        let mut names = BTreeSet::new();
        for _ in 0..count {
            let name = read_identifier(&mut cursor)?;
            if !names.insert(name.clone())
                || previous.is_some_and(|table| table.ids.contains_key(name.as_str()))
            {
                return Err(Error::Invalid);
            }
            // ByteBuf.readBoolean treats every nonzero byte as true.
            let data = if cursor.byte()? != 0 {
                Some(Arc::new(cursor.nbt()?))
            } else {
                None
            };
            entries.push(RegistryEntry {
                name: Arc::from(name),
                data,
            });
        }
        if cursor.remaining() != 0 {
            return Err(Error::Invalid);
        }
        let nodes = self.nodes.checked_add(cursor.nodes).ok_or(Error::Limit)?;
        if nodes > MAX_CONTEXT_NODES {
            return Err(Error::Limit);
        }
        let mut table = previous.map(|v| v.as_ref().clone()).unwrap_or_default();
        for (index, entry) in entries.into_iter().enumerate() {
            table
                .ids
                .insert(entry.name.clone(), (previous_len + index) as u32);
            table.entries.push(entry);
        }
        self.tables.insert(registry, Arc::new(table));
        self.bytes += payload.len();
        self.nodes = nodes;
        self.entries += count;
        Ok(())
    }
}
fn registry_key(registry: ReferenceRegistry) -> &'static str {
    match registry {
        ReferenceRegistry::Enchantment => "minecraft:enchantment",
        ReferenceRegistry::Potion => "minecraft:potion",
        ReferenceRegistry::MobEffect => "minecraft:mob_effect",
        ReferenceRegistry::TrimMaterial => "minecraft:trim_material",
        ReferenceRegistry::TrimPattern => "minecraft:trim_pattern",
        ReferenceRegistry::SoundEvent => "minecraft:sound_event",
        ReferenceRegistry::ConsumeEffectType => "minecraft:consume_effect_type",
    }
}
impl RegistryNames for RegistryContext {
    fn name(&self, registry: ReferenceRegistry, id: u32) -> Option<&str> {
        self.name_by_registry(registry_key(registry), id)
    }
}
impl RegistryIds for RegistryContext {
    fn id(&self, registry: ReferenceRegistry, name: &str) -> Option<u32> {
        self.id_by_registry(registry_key(registry), name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry_frame(registry: &str, names: &[&str]) -> Vec<u8> {
        let mut bytes = Vec::new();
        crate::varint(&mut bytes, registry.len() as u32);
        bytes.extend_from_slice(registry.as_bytes());
        crate::varint(&mut bytes, names.len() as u32);
        for name in names {
            crate::varint(&mut bytes, name.len() as u32);
            bytes.extend_from_slice(name.as_bytes());
            bytes.push(0); // no registry entry metadata
        }
        bytes
    }

    #[test]
    fn consumable_native_default_sound_and_effect_ids_match_26_3_registry() {
        let context = RegistryContext::default();
        assert_eq!(context.name_by_registry("minecraft:sound_event", DEFAULT_CONSUME_SOUND.0), Some(DEFAULT_CONSUME_SOUND.1));
        assert_eq!(context.id_by_registry("minecraft:sound_event", DEFAULT_CONSUME_SOUND.1), Some(DEFAULT_CONSUME_SOUND.0));
        for (id, name) in CONSUME_EFFECT_TYPE_NAMES.iter().enumerate() {
            assert_eq!(context.name_by_registry("minecraft:consume_effect_type", id as u32), Some(*name));
            assert_eq!(context.id_by_registry("minecraft:consume_effect_type", name), Some(id as u32));
        }
        assert_eq!(context.name_by_registry("minecraft:sound_event", 701), Some("minecraft:entity.generic.drink"));
        assert_eq!(context.name_by_registry("minecraft:sound_event", 844), Some("minecraft:item.honey_bottle.drink"));
        assert_eq!(context.id_by_registry("minecraft:sound_event", "minecraft:entity.generic.drink"), Some(701));
        assert_eq!(context.id_by_registry("minecraft:sound_event", "minecraft:item.honey_bottle.drink"), Some(844));
    }

    #[test]
    fn nondefault_honey_sound_persists_and_hashes_by_native_name() {
        let context = RegistryContext::default();
        let mut value = crate::Consumable::food_default();
        value.animation = 2;
        value.sound = crate::SoundEventHolder::Reference(844);
        let tag = value.encode_persistent(&context).unwrap();
        let restored = crate::Consumable::decode_persistent(&tag, &context).unwrap();
        assert_eq!(restored, value);
        let original_hash = crate::value_hash::hash(
            crate::component_ids::CONSUMABLE,
            &crate::Value::Consumable(value.clone()),
            &context,
        ).unwrap();
        let restored_hash = crate::value_hash::hash(
            crate::component_ids::CONSUMABLE,
            &crate::Value::Consumable(restored),
            &context,
        ).unwrap();
        assert_eq!(original_hash, restored_hash);
        let mut different = value;
        different.sound = crate::SoundEventHolder::Reference(701);
        let different_hash = crate::value_hash::hash(
            crate::component_ids::CONSUMABLE,
            &crate::Value::Consumable(different),
            &context,
        ).unwrap();
        assert_ne!(original_hash, different_hash);
    }

    #[test]
    fn observed_registry_is_authoritative_over_builtin_fallbacks() {
        let mut context = RegistryContext::default();
        context.observe_registry_data(&registry_frame(
            "minecraft:sound_event",
            &["minecraft:item.honey_bottle.drink", "minecraft:entity.generic.drink"],
        )).unwrap();
        assert_eq!(context.name_by_registry("minecraft:sound_event", 0), Some("minecraft:item.honey_bottle.drink"));
        assert_eq!(context.id_by_registry("minecraft:sound_event", "minecraft:item.honey_bottle.drink"), Some(0));
        assert_eq!(context.name_by_registry("minecraft:sound_event", 844), None);
        assert_eq!(context.id_by_registry("minecraft:sound_event", "minecraft:entity.generic.eat"), None);

        context.observe_registry_data(&registry_frame(
            "minecraft:consume_effect_type",
            &["minecraft:play_sound"],
        )).unwrap();
        assert_eq!(context.name_by_registry("minecraft:consume_effect_type", 0), Some("minecraft:play_sound"));
        assert_eq!(context.name_by_registry("minecraft:consume_effect_type", 4), None);
        assert_eq!(context.id_by_registry("minecraft:consume_effect_type", "minecraft:apply_effects"), None);
    }
}
