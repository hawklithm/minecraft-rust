use component_core::{
    persistent::RegistryIds,
    registry_context::RegistryContext,
    value_hash::{ReferenceRegistry, RegistryNames},
};
fn fixture() -> serde_json::Value {
    serde_json::from_str(include_str!("fixtures/registry_context_26_3.json")).unwrap()
}
fn enchantment() -> Vec<u8> {
    let data = fixture();
    hex::decode(
        data["frames"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["registry"] == "minecraft:enchantment")
            .unwrap()["wire_hex"]
            .as_str()
            .unwrap(),
    )
    .unwrap()
}
#[test]
fn actual_fixed_reference_ids_match_all_native_names() {
    let data = fixture();
    let context = RegistryContext::default();
    for (key, registry) in [
        ("potion", ReferenceRegistry::Potion),
        ("mob_effect", ReferenceRegistry::MobEffect),
    ] {
        for row in data[key].as_array().unwrap() {
            let id = row["id"].as_u64().unwrap() as u32;
            let name = row["name"].as_str().unwrap();
            assert_eq!(context.name(registry, id), Some(name));
            assert_eq!(context.id(registry, name), Some(id));
        }
    }
    assert_eq!(
        context.name(ReferenceRegistry::Enchantment, 33),
        None,
        "bootstrap ordinals must not substitute for network ids"
    );
}
#[test]
fn actual32_registry_payloads_bind_names_and_own_metadata() {
    let data = fixture();
    let mut context = RegistryContext::default();
    for row in data["frames"].as_array().unwrap() {
        let bytes = hex::decode(row["wire_hex"].as_str().unwrap()).unwrap();
        context
            .observe_registry_data(&bytes)
            .unwrap_or_else(|error| panic!("{} {error:?}", row["registry"]));
        let key = row["registry"].as_str().unwrap();
        let entries = context.entries(key).unwrap();
        assert_eq!(entries.len(), row["names"].as_array().unwrap().len());
        assert_eq!(
            entries.iter().filter(|e| e.data.is_some()).count(),
            row["data_present"].as_u64().unwrap() as usize
        );
        for (index, name) in row["names"].as_array().unwrap().iter().enumerate() {
            assert_eq!(entries[index].name.as_ref(), name.as_str().unwrap());
            assert_eq!(context.name_by_registry(key, index as u32), name.as_str());
            assert_eq!(
                context.id_by_registry(key, name.as_str().unwrap()),
                Some(index as u32)
            );
        }
    }
    assert_eq!(context.registry_keys().count(), 32);
    assert_eq!(
        context.name(ReferenceRegistry::Enchantment, 33),
        Some("minecraft:sharpness")
    );
}
#[test]
fn native_identifier_default_and_empty_paths_are_preserved() {
    let data: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/registry_identifiers_26_3.json")).unwrap();
    for row in data.as_array().unwrap() {
        let actual = component_core::identifier::canonical(row["input"].as_str().unwrap());
        assert_eq!(actual.is_ok(), row["accepted"].as_bool().unwrap());
        if let Ok(name) = actual {
            assert_eq!(name, row["name"].as_str().unwrap());
        }
    }
}
fn utf(out: &mut Vec<u8>, value: &str) {
    component_core::varint(out, value.len() as u32);
    out.extend(value.as_bytes());
}
#[test]
fn rejected_registry_frames_leave_the_previous_epoch_untouched() {
    let bytes = enchantment();
    let mut context = RegistryContext::default();
    context.observe_registry_data(&bytes).unwrap();
    let before = context.clone();
    let mut bad = vec![vec![], vec![255; 6], bytes[..bytes.len() - 1].to_vec()];
    let mut trailing = bytes.clone();
    trailing.push(1);
    bad.push(trailing);
    let mut duplicate = Vec::new();
    utf(&mut duplicate, "minecraft:new_registry");
    component_core::varint(&mut duplicate, 2);
    for name in ["x", "minecraft:x"] {
        utf(&mut duplicate, name);
        duplicate.push(0);
    }
    bad.push(duplicate);
    let mut count = Vec::new();
    utf(&mut count, "minecraft:new_registry");
    component_core::varint(&mut count, 65537);
    bad.push(count);
    for input in bad {
        assert!(context.observe_registry_data(&input).is_err());
        assert_eq!(context, before);
    }
}
#[test]
fn metadata_is_released_after_the_final_context_snapshot() {
    let mut context = RegistryContext::default();
    context.observe_registry_data(&enchantment()).unwrap();
    let weak = std::sync::Arc::downgrade(
        context.entries("minecraft:enchantment").unwrap()[0]
            .data
            .as_ref()
            .unwrap(),
    );
    let snapshot = context.clone();
    drop(context);
    assert!(weak.upgrade().is_some());
    drop(snapshot);
    assert!(weak.upgrade().is_none());
}

#[test]
fn native_split_registry_packets_append_and_nonzero_presence_is_true() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/registry_split_26_3.json")).unwrap();
    let mut whole = RegistryContext::default();
    whole.observe_registry_data(&enchantment()).unwrap();
    let mut split = RegistryContext::default();
    for wire in fixture["split"].as_array().unwrap() {
        split
            .observe_registry_data(&hex::decode(wire.as_str().unwrap()).unwrap())
            .unwrap();
    }
    assert_eq!(
        split.entries("minecraft:enchantment"),
        whole.entries("minecraft:enchantment")
    );
    assert_eq!(
        split.id(ReferenceRegistry::Enchantment, "minecraft:sharpness"),
        Some(33)
    );
    let mut nonzero = RegistryContext::default();
    nonzero
        .observe_registry_data(
            &hex::decode(fixture["nonzero_presence_wire"].as_str().unwrap()).unwrap(),
        )
        .unwrap();
    assert_eq!(nonzero, whole);
}
