use component_core::{
    persistent::{self, RegistryIds},
    value_hash::{ReferenceRegistry, RegistryNames},
    Cursor,
};
struct Context(Vec<(ReferenceRegistry, u32, String)>);
impl RegistryNames for Context {
    fn name(&self, r: ReferenceRegistry, id: u32) -> Option<&str> {
        self.0
            .iter()
            .find(|(k, i, _)| *k == r && *i == id)
            .map(|(_, _, v)| v.as_str())
    }
}
impl RegistryIds for Context {
    fn id(&self, r: ReferenceRegistry, name: &str) -> Option<u32> {
        self.0
            .iter()
            .find(|(k, _, v)| *k == r && v == name)
            .map(|(_, i, _)| *i)
    }
}
fn context() -> Context {
    let rows: serde_json::Value = serde_json::from_str(include_str!(
        "fixtures/persistent_components_enchantments_26_3.json"
    ))
    .unwrap();
    let mut context = Context(vec![
        (ReferenceRegistry::Potion, 24, "minecraft:healing".into()),
        (ReferenceRegistry::MobEffect, 0, "minecraft:speed".into()),
    ]);
    for row in rows.as_array().unwrap() {
        context.0.push((
            ReferenceRegistry::Enchantment,
            row["id"].as_u64().unwrap() as u32,
            row["key"].as_str().unwrap().into(),
        ));
    }
    context
}
fn cases() -> Vec<serde_json::Value> {
    serde_json::from_str(include_str!("fixtures/persistent_components_26_3.json")).unwrap()
}
#[test]
fn native_dye_and_firework_patches_round_trip_through_persistent_values() {
    let rows:serde_json::Value=serde_json::from_str(include_str!("data/native_dye_firework_tints_26_3.json")).unwrap();
    let context=context();
    for row in rows["items"].as_array().unwrap() {
        let wire=hex::decode(row["patch"].as_str().unwrap()).unwrap();
        let mut cursor=Cursor::new(&wire,0);let patch=cursor.patch().unwrap();assert_eq!(cursor.remaining(),0);
        let tag=persistent::encode_patch(&patch,&context).unwrap_or_else(|e|panic!("{} encode: {e:?}",row["name"]));
        let decoded=persistent::decode_patch(&tag,&context).unwrap_or_else(|e|panic!("{} decode: {e:?}",row["name"]));
        assert_eq!(decoded,patch,"{}",row["name"]);
        let mut rewritten=Vec::new();component_core::write_patch(&mut rewritten,&decoded);
        assert_eq!(rewritten,wire,"{}",row["name"]);
    }
}
#[test]
fn official24_persistent_decode_equals_native_wire_patch() {
    let context = context();
    for row in cases() {
        let wire = hex::decode(row["wire"].as_str().unwrap()).unwrap();
        let mut off = 0;
        let stack = component_core::read_stack(&wire, &mut off, 1658).unwrap();
        assert_eq!(off, wire.len());
        let bytes = hex::decode(row["persistent_patch_hex"].as_str().unwrap()).unwrap();
        let mut cursor = Cursor::new(&bytes, 0);
        let tag = cursor.nbt().unwrap();
        assert_eq!(cursor.pos, bytes.len());
        let patch = persistent::decode_patch(&tag, &context)
            .unwrap_or_else(|e| panic!("{}: {e:?}", row["name"]));
        assert_eq!(patch, stack.patch, "{}", row["name"]);
    }
}
#[test]
fn official24_wire_patch_encode_equals_native_persistent_value() {
    let context = context();
    let mut rewritten = Vec::new();
    for row in cases() {
        let wire = hex::decode(row["wire"].as_str().unwrap()).unwrap();
        let mut off = 0;
        let stack = component_core::read_stack(&wire, &mut off, 1658).unwrap();
        let bytes = hex::decode(row["persistent_patch_hex"].as_str().unwrap()).unwrap();
        let expected = Cursor::new(&bytes, 0).nbt().unwrap();
        let actual = persistent::encode_patch(&stack.patch, &context)
            .unwrap_or_else(|e| panic!("{}: {e:?}", row["name"]));
        assert_eq!(actual, expected, "{}", row["name"]);
        let mut output = Vec::new();
        component_core::write_nbt_file_checked(&mut output, &actual).unwrap();
        rewritten.push(serde_json::json!({"name":row["name"],"wire":row["wire"],"persistent_patch_hex":hex::encode(output)}));
    }
    if let Ok(path) = std::env::var("MC_PERSISTENT_PATCH_REWRITES") {
        std::fs::write(path, serde_json::to_vec_pretty(&rewritten).unwrap()).unwrap();
    }
}

#[test]
fn official27_persistent_coercion_validation_and_defaults() {
    let rows: serde_json::Value = serde_json::from_str(include_str!(
        "fixtures/persistent_components_boundaries_26_3.json"
    ))
    .unwrap();
    let context = context();
    for row in rows.as_array().unwrap() {
        let bytes = hex::decode(row["input"].as_str().unwrap()).unwrap();
        let tag = Cursor::new(&bytes, 0).nbt().unwrap();
        let parsed = persistent::decode_patch(&tag, &context);
        assert_eq!(
            parsed.is_ok(),
            row["accepted"].as_bool().unwrap(),
            "{}: {parsed:?}",
            row["name"]
        );
        if let Ok(patch) = parsed {
            let wire = hex::decode(row["patch_wire"].as_str().unwrap()).unwrap();
            let mut cursor = Cursor::new(&wire, 0);
            let expected = cursor.patch().unwrap();
            assert_eq!(cursor.pos, wire.len());
            assert_eq!(patch, expected, "{}", row["name"]);
            let bytes = hex::decode(row["canonical"].as_str().unwrap()).unwrap();
            let expected = Cursor::new(&bytes, 0).nbt().unwrap();
            assert_eq!(
                persistent::encode_patch(&patch, &context).unwrap(),
                expected,
                "{}",
                row["name"]
            );
        }
    }
}

fn check_extra_boundaries(json: &str) {
    let rows: serde_json::Value = serde_json::from_str(json).unwrap();
    let context = context();
    for row in rows.as_array().unwrap() {
        let bytes = hex::decode(row["input"].as_str().unwrap()).unwrap();
        let tag = Cursor::new(&bytes, 0).nbt().unwrap();
        let parsed = persistent::decode_patch(&tag, &context);
        assert_eq!(
            parsed.is_ok(),
            row["accepted"].as_bool().unwrap(),
            "{}: {parsed:?}",
            row["name"]
        );
        if let Ok(patch) = parsed {
            let wire = hex::decode(row["patch_wire"].as_str().unwrap()).unwrap();
            let mut cursor = Cursor::new(&wire, 0);
            let expected = cursor.patch().unwrap();
            assert_eq!(cursor.pos, wire.len());
            assert_eq!(patch, expected, "{}", row["name"]);
            let bytes = hex::decode(row["canonical"].as_str().unwrap()).unwrap();
            let expected = Cursor::new(&bytes, 0).nbt().unwrap();
            assert_eq!(
                persistent::encode_patch(&patch, &context).unwrap(),
                expected,
                "{}",
                row["name"]
            );
        }
    }
}
#[test]
fn official16_persistent_component_canonicalization() {
    check_extra_boundaries(include_str!(
        "fixtures/persistent_components_extra_26_3.json"
    ));
}
#[test]
fn official122_persistent_removal_codec_types() {
    check_extra_boundaries(include_str!(
        "fixtures/persistent_component_removal_types_26_3.json"
    ));
}

#[test]
fn persistent_registry_references_require_explicit_bidirectional_context() {
    let context = context();
    for row in cases().into_iter().filter(|r| {
        ["stored_enchantment", "enchantment", "potion_custom"]
            .contains(&r["name"].as_str().unwrap())
    }) {
        let bytes = hex::decode(row["persistent_patch_hex"].as_str().unwrap()).unwrap();
        let tag = Cursor::new(&bytes, 0).nbt().unwrap();
        let patch = persistent::decode_patch(&tag, &context).unwrap();
        assert!(
            persistent::decode_patch(&tag, &()).is_err(),
            "no registry-id fallback for {}",
            row["name"]
        );
        assert!(
            persistent::encode_patch(&patch, &()).is_err(),
            "no registry-name fallback for {}",
            row["name"]
        );
    }
}
