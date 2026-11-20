use component_core::{component_ids::*, Patch, Tag, Value, WireStack};

fn blob_pointer(value: &Value) -> *const u8 {
    let Value::CustomData(Tag::Compound(fields)) = value else { panic!("custom data") };
    let Tag::Bytes(bytes) = &fields[&"blob0".encode_utf16().collect::<Vec<_>>()] else { panic!("blob") };
    bytes.as_ptr()
}

fn large_patch() -> Patch {
    let fields = (0..8).map(|index| (
        format!("blob{index}").encode_utf16().collect(), Tag::Bytes(vec![0x5a; 65536])
    )).collect();
    let mut patch = Patch::default(); patch.set(CUSTOM_DATA, Value::CustomData(Tag::Compound(fields)));
    patch
}

#[test]
fn patch_snapshots_share_large_immutable_values_and_isolate_edits() {
    let original = large_patch();
    let mut copy = original.clone();
    let stack = WireStack { item: Some(1), count: 1, patch: original.clone() };
    assert!(component_core::encoded_stack_len(&stack, 1658).is_ok(), "the512KiB payload is inside supported wire limits");
    assert_eq!(blob_pointer(&original.added[&CUSTOM_DATA]), blob_pointer(&copy.added[&CUSTOM_DATA]),
        "a metadata snapshot must not deep-copy the512KiB immutable payload");
    copy.set(DAMAGE, Value::Int(7));
    assert!(!original.added.contains_key(&DAMAGE));
    assert!(copy.added.contains_key(&DAMAGE));
    copy.remove(CUSTOM_DATA);
    assert!(original.added.contains_key(&CUSTOM_DATA));
    assert!(!copy.added.contains_key(&CUSTOM_DATA));
}

#[test]
fn user_values_are_released_after_the_last_snapshot() {
    let original = large_patch();
    let weak = std::sync::Arc::downgrade(&original.added[&CUSTOM_DATA]);
    let copy = original.clone();
    drop(original);
    assert!(weak.upgrade().is_some());
    drop(copy);
    assert!(weak.upgrade().is_none(), "user payloads must not remain in a process-global interner");
}
