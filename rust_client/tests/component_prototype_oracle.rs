use component_core::{component_ids::*,prototypes,Cursor,Patch,Value,Tag,WireStack};
use std::{collections::BTreeSet,sync::Arc};

#[test]
fn all_official_modeled_item_defaults_match_and_reencode() {
    let rows:serde_json::Value=serde_json::from_str(include_str!("fixtures/modeled_item_prototypes_26_3.json")).unwrap();
    let mut seen=BTreeSet::new();
    for row in rows.as_array().unwrap(){
        let id=row["id"].as_u64().unwrap()as u32;
        assert_eq!(prototypes::ITEM_KEYS[id as usize],row["key"].as_str().unwrap());
        let wire=hex::decode(row["wire"].as_str().unwrap()).unwrap();
        let mut cursor=Cursor::new(&wire,0);let expected=cursor.patch().unwrap();assert_eq!(cursor.remaining(),0);
        let actual=prototypes::item(id).unwrap();
        // The pinned fixture predates these two typed spear components; compare
        // its covered fields, then exercise the added defaults below/in core tests.
        let mut covered=actual.clone();covered.added.remove(&PIERCING_WEAPON);covered.added.remove(&ATTACK_RANGE);
        assert_eq!(covered,expected,"item {id}");
        seen.extend(actual.added.keys().copied());
        assert!(!actual.added.is_empty());
        assert_eq!(prototypes::item(id).unwrap()as *const Patch,actual as *const Patch);
        let mut out=Vec::new();component_core::write_stack_checked(&mut out,&WireStack{item:Some(id),count:1,patch:actual.clone()},1658).unwrap();
        if id!=0{let mut offset=0;let read=component_core::read_stack(&out,&mut offset,1658).unwrap();assert_eq!(read.patch,*actual);assert_eq!(offset,out.len());}
    }
    assert_eq!(rows.as_array().unwrap().len(),1658);
    assert_eq!(seen,BTreeSet::from([MAX_STACK_SIZE,MAX_DAMAGE,DAMAGE,ITEM_NAME,LORE,RARITY,ENCHANTMENTS,REPAIR_COST,FOOD,CONSUMABLE,USE_REMAINDER,USE_COOLDOWN,PIERCING_WEAPON,ATTACK_RANGE,POTION_CONTENTS,POTION_DURATION_SCALE,STORED_ENCHANTMENTS]));
    assert!(prototypes::item(1658).is_none());assert!(prototypes::item(u32::MAX).is_none());
}

#[test]
fn actual_runtime_patch_normalization_cases_and_override_isolation(){
    let rows:serde_json::Value=serde_json::from_str(include_str!("fixtures/item_normalization_26_3.json")).unwrap();
    for row in rows.as_array().unwrap(){
        let item=prototypes::ITEM_KEYS.iter().position(|key|*key==row["key"].as_str().unwrap()).unwrap()as u32;
        let defaults=prototypes::item(item).unwrap();let id=row["component"].as_u64().unwrap()as u32;
        assert_eq!(defaults.added.contains_key(&id),row["default_present"].as_bool().unwrap());
        let mut patch=Patch::default();
        if row["remove"].as_bool().unwrap(){patch.remove(id);}else if let Some(value)=defaults.added.get(&id){patch.added.insert(id,Arc::clone(value));}
        patch.normalize(defaults);
        assert_eq!(patch.added.is_empty()&&patch.removed.is_empty(),row["normalized_empty"].as_bool().unwrap(),"{row}");
        assert_eq!(patch.effective_from(id,defaults).is_some(),!row["remove"].as_bool().unwrap()&&row["default_present"].as_bool().unwrap());
    }
    assert_eq!(rows.as_array().unwrap().len(),252);
    let stone=prototypes::item(1).unwrap();let mut a=Patch::default();a.set(MAX_STACK_SIZE,Value::Int(16));a.set(CUSTOM_NAME,Value::Component(Tag::literal("owned")));a.remove(ITEM_NAME);
    a.normalize(stone);assert_eq!(a.effective_from(MAX_STACK_SIZE,stone),Some(&Value::Int(16)));assert!(a.effective_from(ITEM_NAME,stone).is_none());
    let b=a.clone();a.set(MAX_STACK_SIZE,Value::Int(64));a.normalize(stone);
    assert!(!a.added.contains_key(&MAX_STACK_SIZE));assert_eq!(b.effective_from(MAX_STACK_SIZE,stone),Some(&Value::Int(16)));assert_eq!(stone.added_value(MAX_STACK_SIZE),Some(&Value::Int(64)));
}
