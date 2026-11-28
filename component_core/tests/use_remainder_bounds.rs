use component_core::{component_ids, Cursor, Error, ItemStackTemplate, Patch, Value, WireStack};

#[test]
fn recursive_remainders_obey_all_checked_boundaries() {
    let context = component_core::registry_context::RegistryContext::default();
    let mut nested = Patch::default();
    for _ in 0..80 {
        let template = ItemStackTemplate { item: 1, count: 1, components: nested };
        nested = Patch::default();
        nested.set(component_ids::USE_REMAINDER, Value::UseRemainder(template));
    }

    let mut wire = Vec::new();
    component_core::write_patch(&mut wire, &nested);
    assert_eq!(Cursor::new(&wire, 0).patch(), Err(Error::Limit));
    let stack = WireStack { item: Some(1), count: 1, patch: nested.clone() };
    assert_eq!(component_core::encoded_stack_len(&stack, 1658), Err(Error::Limit));
    assert_eq!(component_core::persistent::encode_patch(&nested, &context), Err(Error::Limit));
    assert_eq!(component_core::value_hash::hash(
        component_ids::USE_REMAINDER,
        nested.added_value(component_ids::USE_REMAINDER).unwrap(),
        &context,
    ), Err(Error::Limit));

    let mut wrong_type = Patch::default();
    wrong_type.set(component_ids::MAX_STACK_SIZE, Value::UseRemainder(ItemStackTemplate {
        item: 1, count: 1, components: Patch::default(),
    }));
    assert!(component_core::persistent::encode_patch(&wrong_type, &context).is_err());
    assert!(component_core::encoded_stack_len(
        &WireStack { item: Some(1), count: 1, patch: wrong_type }, 1658,
    ).is_err());
}
