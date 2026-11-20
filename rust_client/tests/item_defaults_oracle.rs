use mc_client::inventory::Stack;

#[test]
fn official_all_item_default_durability_values() {
    let rows: Vec<serde_json::Value> = serde_json::from_str(
        include_str!("fixtures/item_prototypes_26_3.json")
    ).unwrap();
    assert_eq!(rows.len(), 1658);
    assert_eq!(rows.iter().filter(|r| r["max_damage"].as_u64().unwrap() > 0).count(), 84);
    for row in rows {
        let stack = Stack::of(row["id"].as_u64().unwrap() as u32, 1);
        assert_eq!(stack.max_damage() as u64, row["max_damage"].as_u64().unwrap(), "{}", row["name"]);
    }
}
