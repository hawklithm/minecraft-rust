//! Vanilla 26.3 defaults projected onto the modeled component codecs.
//! Only built-in immutable data is cached; user-created values are never interned.
use std::sync::OnceLock;
use crate::{Cursor, Patch, Value};
mod data { include!("item_prototypes_data.rs"); }
mod enchantability { include!("enchantability_26_3.rs"); }
pub use data::ITEM_KEYS;
static PROTOTYPES: OnceLock<Vec<Patch>> = OnceLock::new();

/// Unknown IDs have no guessed fallback. AIR's item prototype is still present.
pub fn item(item: u32) -> Option<&'static Patch> {
    if item as usize >= ITEM_KEYS.len() { return None; }
    let all=PROTOTYPES.get_or_init(|| {
        let bytes=include_bytes!("item_prototypes.bin");
        let mut patches: Vec<Patch> = data::OFFSETS.windows(2).map(|range| {
            let wire=&bytes[range[0]..range[1]];
            let mut cursor=Cursor::new(wire,0);
            let patch=cursor.patch().expect("generated built-in prototype must decode");
            assert_eq!(cursor.remaining(),0,"generated prototype has trailing bytes");
            assert!(patch.removed.is_empty(),"prototype contains a removal");
            patch
        }).collect();
        use crate::{component_ids::{ATTACK_RANGE, PIERCING_WEAPON, MINIMUM_ATTACK_CHARGE}, AttackRange, PiercingWeapon, SoundEventHolder};
        let registry = crate::registry_context::RegistryContext::default();
        // `Item.Properties.spear` in the pinned 26.3 jar sets these typed defaults;
        // IDs come from the protocol-ID-sorted pinned sound registry. This overlay
        // fills the prior generated baseline while preserving per-stack overrides.
        for (id, name, wood) in [
            (1447, "minecraft:wooden_spear", true), (1448, "minecraft:stone_spear", false),
            (1449, "minecraft:copper_spear", false), (1450, "minecraft:iron_spear", false),
            (1451, "minecraft:golden_spear", false), (1452, "minecraft:diamond_spear", false),
            (1453, "minecraft:netherite_spear", false),
        ] {
            assert_eq!(data::ITEM_KEYS[id], name, "26.3 spear prototype item id changed");
            let (attack, hit) = if wood { ("minecraft:item.spear_wood.attack", "minecraft:item.spear_wood.hit") }
                else { ("minecraft:item.spear.attack", "minecraft:item.spear.hit") };
            let sound_id = registry.id_by_registry("minecraft:sound_event", attack).expect("26.3 built-in spear attack sound");
            let hit_id = registry.id_by_registry("minecraft:sound_event", hit).expect("26.3 built-in spear hit sound");
            patches[id].set(PIERCING_WEAPON, crate::Value::PiercingWeapon(PiercingWeapon {
                deals_knockback: true, dismounts: false,
                sound: Some(SoundEventHolder::Reference(sound_id)),
                hit_sound: Some(SoundEventHolder::Reference(hit_id)),
            }));
            patches[id].set(ATTACK_RANGE, crate::Value::AttackRange(AttackRange::spear_default()));
            patches[id].set(MINIMUM_ATTACK_CHARGE, Value::Float(crate::FloatBits::from_bits(1.0f32.to_bits())));
        }
        for &(name, value) in enchantability::ITEM_ENCHANTABILITY {
            let id = data::ITEM_KEYS.iter().position(|key| *key == name)
                .expect("pinned enchantable item must exist");
            patches[id].set(crate::component_ids::ENCHANTABLE, Value::Int(value));
        }
        patches
    });
    all.get(item as usize)
}

impl Patch {
    pub fn effective_from<'a>(&'a self,id:u32,prototype:&'a Patch)->Option<&'a Value>{
        if self.removed.contains(&id) {None} else {self.added_value(id).or_else(||prototype.added_value(id))}
    }

    /// PatchedDataComponentMap.fromPatch/applyPatch drops additions equal to the
    /// prototype and removals for absent defaults. Raw wire patches remain raw
    /// until a runtime owner explicitly applies this normalization.
    pub fn normalize(&mut self,prototype:&Patch){
        self.added.retain(|id,value| prototype.added.get(id)!=Some(value));
        self.removed.retain(|id| prototype.added.contains_key(id));
    }
}
