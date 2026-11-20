use super::*;
fn hex(value: &str) -> Vec<u8> {
    value
        .as_bytes()
        .chunks_exact(2)
        .map(|b| u8::from_str_radix(std::str::from_utf8(b).unwrap(), 16).unwrap())
        .collect()
}
fn check(name: &str) {
    let rows: serde_json::Value =
        serde_json::from_str(include_str!("../testdata/nbt_canonical_26_3.json")).unwrap();
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == name)
        .unwrap();
    let value = hex(row
        .get("input_wire")
        .unwrap_or(&row["network_wire"])
        .as_str()
        .unwrap());
    let mut named = vec![10, 0, 0, value[0], 0, 5];
    named.extend(b"value");
    named.extend(&value[1..]);
    named.push(0);
    let (name, root) = from_bytes(&named).unwrap();
    assert!(name.is_empty());
    assert_eq!(
        to_bytes(&root, ""),
        hex(row["named_file_wire"].as_str().unwrap()),
        "native persistent canonical form"
    );
}
macro_rules! case {
    ($name:ident) => {
        #[test]
        fn $name() {
            check(stringify!($name));
        }
    };
}
case!(mixed_string_int);
case!(mixed_byte_string_compound);
case!(compound_empty_key_list);
case!(compound_empty_key_two_fields_mixed);
case!(nested_mixed);
case!(unpaired_string);
case!(unpaired_compound_key);
case!(float_negative_zero);
case!(double_negative_zero);
case!(float_nan_payload);
case!(double_nan_payload);
case!(empty_list_declared_long);
case!(duplicate_compound_key);
case!(wire_compound_wrapper_list);
#[test]
fn production_mixed_list_writer_matches_native() {
    let mut root = Compound::new();
    root.put_list("value", vec![Tag::String("one".into()), Tag::Int(2)]);
    let rows: serde_json::Value =
        serde_json::from_str(include_str!("../testdata/nbt_canonical_26_3.json")).unwrap();
    let expected = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "mixed_string_int")
        .unwrap();
    assert_eq!(
        to_bytes(&root, ""),
        hex(expected["named_file_wire"].as_str().unwrap())
    );
}

#[test]
fn native_negative_and_oversized_lengths_are_rejected() {
    let rows: serde_json::Value =
        serde_json::from_str(include_str!("../testdata/nbt_native_lengths_26_3.json")).unwrap();
    for row in rows.as_array().unwrap() {
        let result = from_bytes(&hex(row["wire"].as_str().unwrap()));
        assert_eq!(
            result.is_ok(),
            row["accepted"].as_bool().unwrap(),
            "{}: {result:?}",
            row["name"]
        );
    }
}

#[test]
fn native_java_utf_units_and_malformed_sequences() {
    let rows: serde_json::Value =
        serde_json::from_str(include_str!("../testdata/nbt_java_utf_26_3.json")).unwrap();
    for row in rows.as_array().unwrap() {
        let bytes = hex(row["wire"].as_str().unwrap());
        let mut off = 0;
        let value = read_java_utf16(&bytes, &mut off);
        assert_eq!(value.is_ok(), row["accepted"].as_bool().unwrap(), "{row}");
        if let Ok(units) = value {
            assert_eq!(
                units,
                row["units"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_u64().unwrap() as u16)
                    .collect::<Vec<_>>()
            );
            assert_eq!(off, bytes.len());
        } else {
            assert_eq!(
                off, 0,
                "rejected units must leave the local cursor untouched"
            );
        }
    }
}
#[test]
fn native_named_utf16_limits_and_checked_output() {
    let rows: serde_json::Value =
        serde_json::from_str(include_str!("../testdata/nbt_named_limits_26_3.json")).unwrap();
    for row in rows.as_array().unwrap() {
        let name = if row["name"] == "unpaired_root" {
            vec![0xd800, 0, 0xdc00]
        } else {
            vec![0; row["units"].as_u64().unwrap() as usize]
        };
        let result = to_bytes_utf16_checked(&Compound::new(), &name);
        assert_eq!(result.is_ok(), row["accepted"].as_bool().unwrap());
        if let Ok(bytes) = result {
            assert_eq!(bytes.len(), row["encoded_bytes"].as_u64().unwrap() as usize);
            if let Some(wire) = row.get("wire") {
                assert_eq!(bytes, hex(wire.as_str().unwrap()));
            }
            let (actual, root) = from_bytes_utf16(&bytes).unwrap();
            assert_eq!(actual, name);
            assert!(root.is_empty());
        }
    }
    let mut out = vec![42];
    assert_eq!(
        write_java_utf16_checked(&mut out, &vec![0; 32768]),
        Err(NbtError::StringTooLong)
    );
    assert_eq!(out, [42]);
    let mut root = Compound::new();
    root.put_string("too_long", &"x".repeat(65536));
    assert_eq!(to_bytes_checked(&root, ""), Err(NbtError::StringTooLong));
    assert_eq!(
        write_nbt_network_checked(&mut out, &Tag::Compound(root)),
        Err(NbtError::StringTooLong)
    );
    assert_eq!(out, [42]);
}
#[test]
fn native14_shared_bridge_and_checked_file_network_forms() {
    let rows: serde_json::Value =
        serde_json::from_str(include_str!("../testdata/nbt_canonical_26_3.json")).unwrap();
    let mut rewritten = Vec::new();
    for row in rows.as_array().unwrap() {
        let network = hex(row["network_wire"].as_str().unwrap());
        let expected = component_core::Cursor::new(&network, 0).nbt().unwrap();
        let legacy = Tag::from_shared(&expected).unwrap();
        assert_eq!(legacy.to_shared().unwrap(), expected, "{}", row["name"]);
        let mut wire = Vec::new();
        write_nbt_network_checked(&mut wire, &legacy).unwrap();
        assert_eq!(wire, network, "{}", row["name"]);
        let mut root = Compound::new();
        root.put("value", legacy);
        let named = to_bytes_checked(&root, "").unwrap();
        assert_eq!(
            named,
            hex(row["named_file_wire"].as_str().unwrap()),
            "{}",
            row["name"]
        );
        let file = if let Some(value) = root.get("value") {
            let mut bytes = Vec::new();
            bytes.push(value.type_id());
            super::write_tag_payload_mode(value, &mut bytes, true);
            bytes
        } else {
            unreachable!()
        };
        assert_eq!(file, hex(row["file_wire"].as_str().unwrap()));
        rewritten.push(serde_json::json!({"name":row["name"],"wire":wire.iter().map(|b|format!("{b:02x}")).collect::<String>(),"file_wire":file.iter().map(|b|format!("{b:02x}")).collect::<String>(),"named_file_wire":named.iter().map(|b|format!("{b:02x}")).collect::<String>()}));
    }
    if let Ok(path) = std::env::var("MC_SERVER_NBT_REWRITES") {
        std::fs::write(path, serde_json::to_vec_pretty(&rewritten).unwrap()).unwrap();
    }
}

#[test]
fn production_chunk_reader_accepts_native_unpaired_root_name() {
    let mut root = Compound::new();
    root.put_int("value", 7);
    let bytes = to_bytes_utf16_checked(&root, &[0xd800]).unwrap();
    assert_eq!(
        crate::chunk_nbt::chunk_from_bytes(&bytes)
            .unwrap()
            .get_int("value"),
        Some(7)
    );
}

#[test]
fn native_compound_merge_replaces_lists_and_recurses_objects() {
    let rows: serde_json::Value =
        serde_json::from_str(include_str!("../testdata/nbt_native_merge_26_3.json")).unwrap();
    for row in rows.as_array().unwrap() {
        let (_, mut left) = from_bytes_utf16(&hex(row["left"].as_str().unwrap())).unwrap();
        let (_, right) = from_bytes_utf16(&hex(row["right"].as_str().unwrap())).unwrap();
        let (_, expected) = from_bytes_utf16(&hex(row["expected"].as_str().unwrap())).unwrap();
        left.merge(&right);
        assert_eq!(
            Tag::Compound(left).to_shared().unwrap(),
            Tag::Compound(expected).to_shared().unwrap(),
            "{}",
            row["name"]
        );
    }
}
