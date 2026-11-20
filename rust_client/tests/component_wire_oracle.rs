use mc_client::inventory;
use component_core::{Patch,Value,Tag};
fn cases() -> Vec<serde_json::Value> {
    serde_json::from_str(include_str!("fixtures/component_patch_26_3.json")).unwrap()
}
#[test]
fn official_stacks_reach_the_active_inventory_decoder() {
    let mut rewritten=Vec::new();
    for row in cases() {
        let wire=hex::decode(row["wire"].as_str().unwrap()).unwrap();
        let mut packet=vec![0,0,0,36];packet.extend_from_slice(&wire);
        let (_,_,slot,decoded)=inventory::decode_set_slot_checked(&packet).unwrap_or_else(|e| panic!("official {}: {e:?}",row["name"]));
        assert_eq!(slot,36);
        if row["count"].as_u64()==Some(0) {
            assert!(decoded.is_none());rewritten.push(serde_json::json!({"name":row["name"],"wire":"00"}));continue;
        }
        let stack=decoded.unwrap();assert_eq!(stack.item,row["item_id"].as_u64().unwrap() as u32);
        let mut off=0;let original=component_core::read_stack(&wire,&mut off,1658).unwrap();assert_eq!(off,wire.len());
        assert_eq!(*stack.patch,original.patch);
        let mut state=inventory::InventoryState::default();
        state.apply_slot(0,1,36,Some(stack.clone()));assert_eq!(state.hotbar(0),Some(stack.clone()));
        let mut content=vec![0,2,1];content.extend_from_slice(&wire);content.push(0);
        let (cid,sid,slots,carried)=inventory::decode_set_content_checked(&content).unwrap();
        state.apply_content(cid,sid,slots,carried);assert_eq!(state.player[0],Some(stack.clone()));
        match row["name"].as_str().unwrap() {
            "legacy" => assert_eq!(stack.patch.added_value(6),Some(&Value::Component(Tag::literal("Rope\0😀")))),
            "lore" => assert!(matches!(stack.patch.added_value(11),Some(Value::Lore(v)) if v.len()==2)),
            "custom_data" => assert!(matches!(stack.patch.added_value(0),Some(Value::CustomData(Tag::Compound(_))))),
            "enchantment" => assert!(matches!(stack.patch.added_value(13),Some(Value::Enchantments(v)) if v.len()==1 && v.values().copied().next()==Some(5))),
            "potion" => assert!(matches!(stack.patch.added_value(53),Some(Value::Potion(p)) if p.potion.is_some())),
            "potion_custom" => {
                let Some(Value::Potion(p))=stack.patch.added_value(53) else { panic!("missing custom potion"); };
                assert_eq!(p.color,Some(16711935));assert_eq!(p.name.as_deref(),Some("E234药😀"));
                assert_eq!(p.effects.len(),1);assert_eq!(p.effects[0].0,0);
                assert_eq!(p.effects[0].1.amplifier,1);assert_eq!(p.effects[0].1.duration,200);
            },
            "max_damage" => {assert_eq!(stack.max_damage(),123);assert_eq!(stack.damage,7);},
            "item_name" => {assert!(matches!(stack.patch.added_value(component_core::component_ids::ITEM_NAME),Some(Value::Component(Tag::Compound(_)))));},
            "stored_enchantment" => {assert!(matches!(stack.patch.added_value(45),Some(Value::Enchantments(v)) if v.values().copied().next()==Some(4)));},
            "removed" => assert_eq!(stack.patch.removed,[3,19].into()),
            _=>{},
        }
        let mut encoded=Vec::new();component_core::write_stack(&mut encoded,&original);
        let mut off=0;assert_eq!(component_core::read_stack(&encoded,&mut off,1658),Ok(original));assert_eq!(off,encoded.len());
        rewritten.push(serde_json::json!({"name":row["name"],"wire":hex::encode(encoded)}));
    }
    if let Ok(path)=std::env::var("MC_COMPONENT_ROUNDTRIP_JSON") {
        std::fs::write(path,serde_json::to_vec_pretty(&rewritten).unwrap()).unwrap();
    }
}
#[test]
fn every_official_stack_prefix_and_trailing_byte_is_rejected_without_panicking() {
    for row in cases() {
        let wire=hex::decode(row["wire"].as_str().unwrap()).unwrap();
        let mut packet=vec![0,0,0,36];packet.extend_from_slice(&wire);
        for end in 0..packet.len() {
            assert!(std::panic::catch_unwind(||inventory::decode_set_slot_checked(&packet[..end])).unwrap().is_err(),"{} prefix{end}",row["name"]);
        }
        packet.push(0);assert!(inventory::decode_set_slot_checked(&packet).is_err());
    }
    for packet in [vec![0xff;8],vec![0,0,0xff,0xff,0xff,0xff,0x0f],vec![0,0,0,0,1,1,0xff,0xff,0xff,0xff,0x0f,1]] {
        assert!(std::panic::catch_unwind(||inventory::decode_set_content_checked(&packet)).unwrap().is_err());
    }
    let mut off=0;assert_eq!(component_core::read_stack(&[1,1,1,0,99],&mut off,1658),Err(component_core::Error::Unsupported(99)));assert_eq!(off,0);
}
#[test]
fn defaults_removal_explicit_zero_and_map_order_are_distinct() {
    let prototype=[(1,Value::Int(64)),(3,Value::Int(0))].into();
    let mut patch=Patch::default();assert_eq!(patch.effective(1,&prototype),Some(&Value::Int(64)));
    patch.remove(3);assert_eq!(patch.effective(3,&prototype),None);
    patch.set(3,Value::Int(0));assert_eq!(patch.effective(3,&prototype),Some(&Value::Int(0)));assert!(!patch.removed.contains(&3));
    let mut second=Patch::default();second.set(3,Value::Int(0));assert_eq!(patch,second);
    patch.set(1,Value::Int(16));assert_eq!(patch.effective(1,&prototype),Some(&Value::Int(16)));
}

#[test]
fn official_item_and_reference_ids_are_not_shifted() {
    let refs:serde_json::Value=serde_json::from_str(include_str!("fixtures/component_references_26_3.json")).unwrap();
    for row in cases() {
        if row["count"].as_u64()==Some(0) {continue;}
        let wire=hex::decode(row["wire"].as_str().unwrap()).unwrap();let mut off=0;
        let core=component_core::read_stack(&wire,&mut off,1658).unwrap();
        assert_eq!(core.item,Some(row["item_id"].as_u64().unwrap() as u32),"official item identity {}",row["name"]);
        let mut packet=vec![0,0,0,36];packet.extend_from_slice(&wire);
        let stack=inventory::decode_set_slot_checked(&packet).unwrap().3.unwrap();
        assert_eq!(stack.item,row["item_id"].as_u64().unwrap() as u32);
        if let Some(Value::Enchantments(map))=stack.patch.added_value(13).or_else(||stack.patch.added_value(45)) {
            assert_eq!(map.keys().copied().collect::<Vec<_>>(),vec![refs["sharpness"].as_u64().unwrap() as u32]);
        }
        if let Some(Value::Potion(p))=stack.patch.added_value(53) {assert_eq!(p.potion,Some(refs["healing"].as_u64().unwrap() as u32));}
    }
}
