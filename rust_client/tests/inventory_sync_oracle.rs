use mc_client::inventory::{InventoryState, Stack};
use mc_client::packet_ids::*;

fn cases() -> Vec<serde_json::Value> {
    serde_json::from_str(include_str!("fixtures/inventory_standalone_26_3.json")).unwrap()
}

#[test]
fn official_standalone_packets_preserve_all_component_cases() {
    for row in cases() {
        let expected = mc_client::inventory::decode_set_cursor_checked(
            &hex::decode(row["wire"].as_str().unwrap()).unwrap()
        ).unwrap();
        let mut inventory = InventoryState::default();
        let cursor = hex::decode(row["cursor_wire"].as_str().unwrap()).unwrap();
        assert_eq!(inventory.apply_packet(CB_SET_CURSOR_ITEM, &cursor), Ok(true));
        assert_eq!(inventory.player_carried, expected, "{}", row["name"]);
        assert_eq!(inventory.cursor_packets, 1);
        let slot = hex::decode(row["player_inventory_wire"].as_str().unwrap()).unwrap();
        inventory.apply_packet(CB_SET_PLAYER_INVENTORY, &slot).unwrap();
        assert_eq!(inventory.player[9], expected);
        assert_eq!(inventory.player_inventory_packets, 1);
        if let Some(stack) = expected {
            assert_eq!(stack.item as u64, row["item_id"].as_u64().unwrap());
            assert_eq!(stack.count as u64, row["count"].as_u64().unwrap());
        }
    }
}

#[test]
fn official_raw_inventory_slots_map_to_menu_and_extra_equipment() {
    let packets: std::collections::BTreeMap<String, String> = serde_json::from_str(
        include_str!("fixtures/inventory_raw_slots_26_3.json")
    ).unwrap();
    assert_eq!(packets.len(), 43);
    for raw in 0..43 {
        let mut inventory = InventoryState::default();
        inventory.open_window(7, 2, "Chest".into());
        let wire = hex::decode(&packets[&format!("raw_slot_{raw}")]).unwrap();
        inventory.apply_packet(CB_SET_PLAYER_INVENTORY, &wire).unwrap();
        let expected = Some(Stack::of(1, 3));
        let target = match raw {
            0..=8 => Some(36 + raw), 9..=35 => Some(raw),
            36..=39 => Some(44 - raw), 40 => Some(45), _ => None,
        };
        if let Some(menu) = target {
            assert_eq!(inventory.player[menu], expected, "raw slot {raw}");
            assert_eq!(inventory.player.iter().flatten().count(), 1);
            if (9..=44).contains(&menu) {
                let window_slot = if raw < 9 { 54 + raw } else { 27 + raw - 9 };
                assert_eq!(inventory.window.as_ref().unwrap().slots[window_slot], expected);
            }
        } else {
            assert_eq!(inventory.extra_equipment[raw - 41], expected);
            assert!(inventory.player.iter().all(Option::is_none));
        }
        assert_eq!(inventory.player_state_id, 0, "standalone packet has no state id");
    }
}

#[test]
fn current_menu_cursor_and_inventory_menu_cursor_are_separate() {
    let mut inventory = InventoryState::default();
    let player_cursor = Some(Stack::of(1, 2));
    let chest_cursor = Some(Stack::of(55, 3));
    inventory.apply_content(0, 8, vec![None; 46], player_cursor.clone());
    inventory.open_window(7, 2, "Chest".into());
    inventory.apply_cursor(chest_cursor.clone());
    assert_eq!(inventory.player_carried, player_cursor);
    inventory.apply_content(0, 9, vec![None; 46], None);
    assert_eq!(inventory.player_state_id, 9);
    assert_eq!(inventory.window.as_ref().unwrap().carried, chest_cursor);
    inventory.close_window(7);
    assert_eq!(inventory.player_carried, None);
    inventory.apply_cursor(player_cursor.clone());
    assert_eq!(inventory.player_carried, player_cursor);
}

#[test]
fn player_half_of_open_menus_is_synchronized_in_both_directions() {
    let row = cases().into_iter().find(|r| r["name"] == "custom_data").unwrap();
    let stack = mc_client::inventory::decode_set_cursor_checked(
        &hex::decode(row["cursor_wire"].as_str().unwrap()).unwrap()
    ).unwrap();
    for (kind, base) in [(2, 27), (12, 10), (14, 3), (16, 5), (19, 3), (24, 2)] {
        let mut inventory = InventoryState::default();
        inventory.open_window(7, kind, "Menu".into());
        inventory.apply_slot(0, 11, 36, stack.clone());
        assert_eq!(inventory.window.as_ref().unwrap().slots[base + 27], stack);
        inventory.apply_slot(7, 12, (base + 27) as i16, None);
        assert_eq!(inventory.hotbar(0), None);
        let mut slots = vec![None; base + 36];
        slots[base] = stack.clone(); slots[base + 35] = stack.clone();
        inventory.apply_content(7, 13, slots, None);
        assert_eq!(inventory.player[9], stack);
        assert_eq!(inventory.hotbar(8), stack);
        inventory.close_window(7);
        assert_eq!(inventory.hotbar(8), stack);
    }
}

#[test]
fn malformed_standalone_packets_never_partially_mutate_inventory() {
    for row in cases() {
        for (id, key) in [(CB_SET_CURSOR_ITEM, "cursor_wire"), (CB_SET_PLAYER_INVENTORY, "player_inventory_wire")] {
            let wire = hex::decode(row[key].as_str().unwrap()).unwrap();
            let mut inventory = InventoryState::default();
            inventory.apply_cursor(Some(Stack::of(55, 3)));
            let before = inventory.clone();
            for end in 0..wire.len() {
                assert!(inventory.apply_packet(id, &wire[..end]).is_err(), "{} prefix {end}", row["name"]);
                assert_eq!(inventory, before);
            }
            let mut trailing = wire; trailing.push(0);
            assert!(inventory.apply_packet(id, &trailing).is_err());
            assert_eq!(inventory, before);
        }
    }
    let mut inventory = InventoryState::default();
    let before = inventory.clone();
    for wire in [&[43, 0][..], &[255, 255, 255, 255, 15, 0][..], &[128, 128, 128, 128, 128, 0][..]] {
        assert!(inventory.apply_packet(CB_SET_PLAYER_INVENTORY, wire).is_err());
        assert_eq!(inventory, before);
    }
    assert_eq!(inventory.apply_packet(9999, &[]), Ok(false));
    assert_eq!(inventory, before);
}

#[test]
fn negative_menu_slot_does_not_overwrite_slot_zero() {
    let mut inventory = InventoryState::default();
    inventory.apply_slot(0, 3, 0, Some(Stack::of(1, 2)));
    let before = inventory.player.clone();
    inventory.apply_slot(0, 4, -1, Some(Stack::of(55, 1)));
    assert_eq!(inventory.player, before);
}
