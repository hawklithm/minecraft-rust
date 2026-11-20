use mc_client::chat::{ChatHistory, encode_submission};

fn fixture() -> serde_json::Value {
    serde_json::from_str(include_str!("fixtures/chat_wire_26_3.json")).unwrap()
}
#[test]
fn official_player_and_say_context_and_mutf8_survive() {
    let v = fixture();
    let text = v["text"].as_str().unwrap();
    let mut history = ChatHistory::default();
    assert!(history.receive(mc_client::packet_ids::CB_PLAYER_CHAT,
        &hex::decode(v["player_chat"].as_str().unwrap()).unwrap()));
    assert!(history.receive(mc_client::packet_ids::CB_DISGUISED_CHAT,
        &hex::decode(v["say"].as_str().unwrap()).unwrap()));
    assert_eq!(history.lines(), [format!("<Alice> {text}"), format!("[Server] {text}")]);
}
#[test]
fn outgoing_chat_equals_official_packet_and_uses_utf16_limit() {
    let v = fixture();
    assert_eq!(encode_submission(v["text"].as_str().unwrap(), 1800000123456,
        0x1122334455667788).unwrap().1,
        hex::decode(v["serverbound_chat"].as_str().unwrap()).unwrap());
    assert!(encode_submission(&"🌍".repeat(128), 0, 0).is_some());
    assert!(encode_submission(&"🌍".repeat(129), 0, 0).is_none());
}
#[test]
fn partial_or_trailing_context_never_inserts_a_message() {
    let v = fixture();
    for (field, id) in [("player_chat", mc_client::packet_ids::CB_PLAYER_CHAT),
                        ("say", mc_client::packet_ids::CB_DISGUISED_CHAT)] {
        let mut bytes = hex::decode(v[field].as_str().unwrap()).unwrap();
        for end in 0..bytes.len() {
            let mut history = ChatHistory::default();
            assert!(!history.receive(id, &bytes[..end]), "{field} prefix {end}");
            assert!(history.entries().is_empty());
        }
        bytes.push(0);
        let mut history = ChatHistory::default();
        assert!(!history.receive(id, &bytes));
        assert!(history.entries().is_empty());
    }
}

#[test]
fn text_append_and_completion_keep_surrogate_pairs_inside_the_protocol_limit() {
    let mut input = "a".repeat(255);
    mc_client::chat::append_input_text(&mut input, "🌍z");
    assert_eq!(input, "a".repeat(255));
    input = "🌍".repeat(127);
    mc_client::chat::append_input_text(&mut input, "🌍z");
    assert_eq!(input.encode_utf16().count(), 256);
    let replaced = mc_client::chat::replace_utf16_range(&"a".repeat(256), 10, 2, "🌍xy").unwrap();
    assert_eq!(replaced, format!("{}🌍{}", "a".repeat(10), "a".repeat(244)));
    assert!(encode_submission("hello\u{a7}red", 0, 0).is_none());
}

#[test]
fn official_filter_mask_is_applied_before_bound_decoration() {
    let v = fixture();
    let mut history = ChatHistory::default();
    assert!(history.receive(mc_client::packet_ids::CB_PLAYER_CHAT,
        &hex::decode(v["player_filtered"].as_str().unwrap()).unwrap()));
    assert_eq!(history.lines(), ["<Alice> a#b"]);
}

#[test]
fn input_character_policy_matches_official_string_util() {
    let v = fixture();
    for case in v["character_cases"].as_array().unwrap() {
        let ch = char::from_u32(case["code"].as_u64().unwrap() as u32).unwrap();
        let mut input = String::new();
        mc_client::chat::append_input_text(&mut input, &ch.to_string());
        assert_eq!(!input.is_empty(), case["allowed"].as_bool().unwrap(), "{ch:?}");
    }
}
