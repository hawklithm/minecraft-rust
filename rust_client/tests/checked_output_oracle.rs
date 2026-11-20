use component_core::{Cursor, WireStack, Patch, Tag, Value, Error, CheckedWireStack,
    write_stack_checked, write_nbt_checked, component_ids::*, MAX_WIRE_BYTES};

#[test]
fn official_stack_count_and_registry_boundaries_match() {
    let rows: Vec<serde_json::Value> = serde_json::from_str(
        include_str!("fixtures/stack_boundaries_26_3.json")
    ).unwrap();
    assert_eq!(rows.len(), 11);
    for row in rows {
        let input = hex::decode(row["input"].as_str().unwrap()).unwrap();
        let mut off = 0;
        let result = component_core::read_stack(&input, &mut off, 1658);
        assert_eq!(result.is_ok(), row["accepted"].as_bool().unwrap(), "{}", row["name"]);
        if let Ok(stack) = result {
            assert_eq!(input.len() - off, row["remaining"].as_u64().unwrap() as usize);
            assert_eq!(stack.count as u64, row["count"].as_u64().unwrap());
            assert_eq!(stack.item.unwrap_or(0) as u64, row["item"].as_u64().unwrap());
            let mut output = Vec::new();
            write_stack_checked(&mut output, &stack, 1658).unwrap();
            assert_eq!(hex::encode(output), row["canonical"].as_str().unwrap());
        }
    }
}

#[test]
fn checked_component_packets_match_the_official_corpus() {
    let rows: Vec<serde_json::Value> = serde_json::from_str(include_str!("fixtures/component_hash_expanded_26_3.json")).unwrap();
    assert_eq!(rows.len(), 24);
    let mut rewritten = Vec::new();
    for row in rows {
        let wire = hex::decode(row["wire"].as_str().unwrap()).unwrap();
        let mut off = 0;
        let stack = component_core::read_stack(&wire, &mut off, 1658).unwrap();
        let checked = CheckedWireStack::new(stack.clone(), 1658).unwrap();
        let mut output = Vec::new();
        checked.write_to(&mut output).unwrap();
        assert_eq!(output.len(), checked.encoded_len());
        let mut end = 0;
        assert_eq!(component_core::read_stack(&output, &mut end, 1658).unwrap(), stack);
        assert_eq!(end, output.len());
        rewritten.push(serde_json::json!({"name":row["name"],"wire":hex::encode(output)}));
    }
    if let Ok(path) = std::env::var("MC_CHECKED_OUTPUT_ROUNDTRIP") {
        std::fs::write(path, serde_json::to_vec_pretty(&rewritten).unwrap()).unwrap();
    }
}

#[test]
fn checked_nbt_preserves_every_official_tag_kind() {
    let rows: Vec<serde_json::Value> = serde_json::from_str(include_str!("fixtures/hash_ops_26_3.json")).unwrap();
    let mut rewritten = Vec::new();
    for row in rows.into_iter().filter(|row| row["kind"] == "nbt") {
        let wire = hex::decode(row["wire"].as_str().unwrap()).unwrap();
        let tag = Cursor::new(&wire, 0).nbt().unwrap();
        let mut output = Vec::new(); write_nbt_checked(&mut output, &tag).unwrap();
        let mut cursor = Cursor::new(&output, 0);
        assert_eq!(cursor.nbt().unwrap(), tag);
        assert_eq!(cursor.remaining(), 0);
        if !matches!(tag, Tag::Compound(_)) { assert_eq!(output, wire, "{}", row["name"]); }
        rewritten.push(serde_json::json!({"name":row["name"],"wire":hex::encode(output)}));
    }
    assert_eq!(rewritten.len(), 32);
    if let Ok(path) = std::env::var("MC_CHECKED_NBT_ROUNDTRIP") {
        std::fs::write(path, serde_json::to_vec_pretty(&rewritten).unwrap()).unwrap();
    }
}

#[test]
fn modified_utf8_boundaries_match_java_without_partial_output() {
    let rows: Vec<serde_json::Value> = serde_json::from_str(include_str!("fixtures/mutf8_boundaries_26_3.json")).unwrap();
    for row in rows {
        let units = row["nul_units"].as_u64().unwrap() as usize;
        let mut output = vec![0xab, 0xcd];
        let result = write_nbt_checked(&mut output, &Tag::String(vec![0; units]));
        assert_eq!(result.is_ok(), row["accepted"].as_bool().unwrap());
        if result.is_ok() {
            assert_eq!(output.len(), row["bytes"].as_u64().unwrap() as usize + 2);
        } else {
            assert_eq!(result, Err(Error::Limit)); assert_eq!(output, [0xab, 0xcd]);
        }
    }
}

fn stack_with(id: u32, value: Value) -> WireStack {
    WireStack { item: Some(1), count: 1, patch: Patch { added: [(id, value)].into(), removed: Default::default() } }
}

#[test]
fn output_rejects_bad_shapes_and_oversized_ownership_before_appending() {
    let mut duplicate = stack_with(DAMAGE, Value::Int(1)); duplicate.patch.removed.insert(DAMAGE);
    let mut unknown_remove = stack_with(DAMAGE, Value::Int(1)); unknown_remove.patch.removed.insert(122);
    let mut huge_count = stack_with(DAMAGE, Value::Int(1)); huge_count.count = u32::MAX;
    let mut unknown_item = stack_with(DAMAGE, Value::Int(1)); unknown_item.item = Some(1658);
    for (stack, expected) in [
        (stack_with(DAMAGE, Value::Unit), Error::Invalid),
        (stack_with(CUSTOM_DATA, Value::CustomData(Tag::Int(1))), Error::Invalid),
        (stack_with(RARITY, Value::Rarity(4)), Error::Invalid),
        (stack_with(7, Value::Int(1)), Error::Unsupported(7)),
        (stack_with(LORE, Value::Lore(vec![Tag::literal("x"); 257])), Error::Limit),
        (duplicate, Error::Duplicate(DAMAGE)), (unknown_remove, Error::Invalid),
        (huge_count, Error::Invalid), (unknown_item, Error::Invalid),
    ] {
        let mut output = vec![0x55];
        assert_eq!(write_stack_checked(&mut output, &stack, 1658), Err(expected.clone()));
        assert_eq!(output, [0x55]);
        assert_eq!(CheckedWireStack::new(stack, 1658), Err(expected));
    }
    let mut deep = Tag::Int(0);
    for _ in 0..65 { deep = Tag::List(deep.kind(), vec![deep]); }
    for (tag, expected) in [
        (Tag::List(1, vec![Tag::Int(1)]), Error::Invalid),
        (Tag::Bytes(vec![0; 65537]), Error::Limit), (deep, Error::Limit),
        (Tag::Compound([(vec![0; 32768], Tag::Int(1))].into()), Error::Limit),
    ] {
        let mut output = vec![0x55];
        assert_eq!(write_nbt_checked(&mut output, &tag), Err(expected));
        assert_eq!(output, [0x55]);
    }
}

#[test]
fn aggregate_and_packet_prefix_budgets_are_enforced_atomically() {
    let stack = stack_with(LORE, Value::Lore(vec![Tag::String(vec![b'a' as u16; 65535]); 32]));
    let mut output = vec![1, 2];
    assert_eq!(write_stack_checked(&mut output, &stack, 1658), Err(Error::Limit));
    assert_eq!(output, [1, 2]);
    let mut packet = vec![0x55; MAX_WIRE_BYTES - 3];
    let original = packet.clone();
    let plain = WireStack { item: Some(1), count: 1, patch: Patch::default() };
    assert_eq!(write_stack_checked(&mut packet, &plain, 1658), Err(Error::Limit));
    assert_eq!(packet, original);
    let mut exact = vec![0x55; MAX_WIRE_BYTES - 2];
    write_nbt_checked(&mut exact, &Tag::Byte(1)).unwrap();
    assert_eq!(exact.len(), MAX_WIRE_BYTES);
}

#[test]
fn checked_empty_normalization_and_all_removal_ids_are_retained() {
    let mut air = stack_with(7, Value::Unit); air.item = Some(0);
    let checked = CheckedWireStack::new(air, 1658).unwrap();
    assert_eq!(checked.as_wire(), &WireStack { item: None, count: 0, patch: Patch::default() });
    let mut output = Vec::new(); checked.write_to(&mut output).unwrap(); assert_eq!(output, [0]);
    let stack = WireStack { item: Some(1), count: 1, patch: Patch { added: Default::default(), removed: (0..122).collect() } };
    let checked = std::sync::Arc::new(CheckedWireStack::new(stack.clone(), 1658).unwrap());
    let copy = checked.clone(); assert!(std::sync::Arc::ptr_eq(&checked, &copy));
    let mut output = Vec::new(); copy.write_to(&mut output).unwrap();
    let mut off = 0; assert_eq!(component_core::read_stack(&output, &mut off, 1658), Ok(stack));
    assert_eq!(off, output.len());
}

#[test]
fn negative_empty_packets_and_invalid_trailing_bytes_preserve_session_state() {
    use mc_client::{inventory::{InventoryState, Stack}, packet_ids::CB_SET_CURSOR_ITEM};
    let mut inventory = InventoryState::default(); inventory.apply_cursor(Some(Stack::of(1, 3)));
    inventory.apply_packet(CB_SET_CURSOR_ITEM, &[255,255,255,255,15]).unwrap();
    assert_eq!(inventory.player_carried, None);
    let before = inventory.clone();
    assert!(inventory.apply_packet(CB_SET_CURSOR_ITEM, &[255,255,255,255,15,1,0,0]).is_err());
    assert_eq!(inventory, before);
    inventory.apply_packet(CB_SET_CURSOR_ITEM, &[3,1,0,0]).unwrap();
    assert_eq!(inventory.player_carried, Some(Stack::of(1,3)));
}
