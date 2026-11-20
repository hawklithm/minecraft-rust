use component_core::{component_ids::*, value_hash::{self, ReferenceRegistry, RegistryNames}, Error, Tag, Value};

struct Context { sharpness: u32, healing: u32, speed: u32 }
impl Context {
    fn fixture() -> Self {
        let ids: serde_json::Value = serde_json::from_str(include_str!("fixtures/component_references_26_3.json")).unwrap();
        Self { sharpness: ids["sharpness"].as_u64().unwrap() as u32,
            healing: ids["healing"].as_u64().unwrap() as u32, speed: ids["speed"].as_u64().unwrap() as u32 }
    }
}
impl RegistryNames for Context {
    fn name(&self, registry: ReferenceRegistry, id: u32) -> Option<&str> {
        match registry {
            ReferenceRegistry::Enchantment if id == self.sharpness => Some("minecraft:sharpness"),
            ReferenceRegistry::Potion if id == self.healing => Some("minecraft:healing"),
            ReferenceRegistry::MobEffect if id == self.speed => Some("minecraft:speed"), _ => None,
        }
    }
}

#[test]
fn all_thirteen_modeled_values_match_official_component_hashes() {
    let rows: Vec<serde_json::Value> = serde_json::from_str(include_str!("fixtures/component_patch_26_3.json")).unwrap();
    assert_eq!(rows.len(), 17);
    let mut verified = std::collections::BTreeSet::new();
    for row in rows {
        let wire = hex::decode(row["wire"].as_str().unwrap()).unwrap();
        let mut off = 0;
        let stack = component_core::read_stack(&wire, &mut off, 1658).unwrap();
        assert_eq!(off, wire.len());
        for (id, value) in &stack.patch.added {
            verified.insert(*id);
            let hash = value_hash::hash(*id, value, &Context::fixture()).unwrap_or_else(|e| panic!("{} component {id}: {e:?}", row["name"]));
            assert_eq!(hash as i32 as i64, row["hashes"][id.to_string()].as_i64().unwrap(), "{} component {id}", row["name"]);
        }
    }
    assert_eq!(verified, [0,1,2,3,4,6,9,11,12,13,19,45,53].into());
}

#[test]
fn references_require_the_actual_registry_context() {
    let value = Value::Enchantments([(9999, 1)].into());
    assert_eq!(value_hash::hash(ENCHANTMENTS, &value, &Context::fixture()), Err(Error::UnknownReference("minecraft:enchantment", 9999)));
}

#[test]
fn official_styles_hidden_effects_and_semantic_boundaries_match() {
    let rows: Vec<serde_json::Value> = serde_json::from_str(include_str!("fixtures/component_hash_expanded_26_3.json")).unwrap();
    assert_eq!(rows.len(), 24);
    let mut rewritten = Vec::new();
    let mut edge_cases = 0;
    for row in rows {
        let wire = hex::decode(row["wire"].as_str().unwrap()).unwrap();
        let mut off = 0;
        let stack = component_core::read_stack(&wire, &mut off, 1658).unwrap_or_else(|e| panic!("{}: {e:?}", row["name"]));
        assert_eq!(off, wire.len());
        if row["name"].as_str().unwrap().starts_with("hash_") { edge_cases += 1; }
        for (id, value) in &stack.patch.added {
            let hash = value_hash::hash(*id, value, &Context::fixture()).unwrap_or_else(|e| panic!("{} component {id}: {e:?}", row["name"]));
            assert_eq!(hash as i32 as i64, row["hashes"][id.to_string()].as_i64().unwrap(), "{} component {id}", row["name"]);
        }
        let mut bytes = Vec::new();
        component_core::write_stack(&mut bytes, &stack);
        rewritten.push(serde_json::json!({"name":row["name"],"wire":hex::encode(bytes)}));
    }
    assert_eq!(edge_cases, 7);
    if let Ok(path) = std::env::var("MC_COMPONENT_HASH_ROUNDTRIP") {
        std::fs::write(path, serde_json::to_vec_pretty(&rewritten).unwrap()).unwrap();
    }
}

#[test]
fn invalid_semantics_and_unimplemented_text_schemas_fail_explicitly() {
    let context = Context::fixture();
    for (id, value) in [(MAX_STACK_SIZE, Value::Int(0)), (MAX_STACK_SIZE, Value::Int(100)),
        (MAX_DAMAGE, Value::Int(0)), (DAMAGE, Value::Int(-1)), (REPAIR_COST, Value::Int(-1)),
        (RARITY, Value::Rarity(4)), (DAMAGE, Value::Unit),
        (ENCHANTMENTS, Value::Enchantments([(context.sharpness, 0)].into())),
        (ENCHANTMENTS, Value::Enchantments([(context.sharpness, 256)].into()))] {
        assert_eq!(value_hash::hash(id, &value, &context), Err(Error::Invalid));
    }
    let translation = Value::Component(Tag::Compound([
        ("translate".encode_utf16().collect(), Tag::literal("item.minecraft.stone"))
    ].into()));
    assert_eq!(value_hash::hash(CUSTOM_NAME, &translation, &context), Err(Error::Unsupported(CUSTOM_NAME)));
    assert_eq!(value_hash::hash(7, &Value::Unit, &context), Err(Error::Unsupported(7)));
}
