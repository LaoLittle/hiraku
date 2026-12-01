use super::*;

#[test]
fn rejected_owned_depth_and_member_growth_preserve_live_values() {
    let mut heap = ValueHeap::default();
    let mut deep = Value::Int(7);
    for _ in 0..20_000 { deep = Value::Optional(Some(Box::new(deep))); }
    assert!(matches!(heap.pack(deep), Err(crate::VmError::ResourceLimit(_))));
    let mut record = Value::Map(BTreeMap::from([("field".into(), Value::Int(7))]));
    for _ in 0..crate::limits::MAX_VALUE_DEPTH - 1 {
        record = Value::Typed { type_id: SymbolId(0), value: Box::new(record) };
    }
    let record = heap.pack(record).unwrap();
    assert!(matches!(heap.set_member(record, "field", Value::Optional(Some(Box::new(Value::Int(9)))), (crate::limits::MAX_GRAPH_VALUES, crate::limits::MAX_VALUE_BYTES)),
        Err(crate::VmError::ResourceLimit(_))));
    assert_eq!(heap.member(record, "field").unwrap(), Value::Int(7));
    heap.set_member(record, "field", Value::Int(11), (crate::limits::MAX_GRAPH_VALUES, crate::limits::MAX_VALUE_BYTES)).unwrap();
    assert_eq!(heap.member(record, "field").unwrap(), Value::Int(11));
    heap.release(record);
    assert_eq!(heap.usage(), (0, 0));
}

#[test]
fn interned_root_copies_are_admitted_by_payload_bytes_not_slot_count() {
    let strings = crate::SharedStrings::with_budget(crate::limits::MAX_VALUE_BYTES);
    let text_len = crate::limits::MAX_VALUE_BYTES / 32 - crate::objects::graph::STRING_OVERHEAD;
    let text = "x".repeat(text_len);
    strings.intern(&text).unwrap();
    let mut frame = crate::RegisterFrame::with_len(40, strings);
    frame.write(crate::Register(0), Value::String(text)).unwrap();
    for index in 1..32 { frame.copy(crate::Register(index), crate::Register(0)).unwrap(); }
    assert!(matches!(frame.copy(crate::Register(32), crate::Register(0)), Err(crate::VmError::ResourceLimit(_))));
    assert_eq!(frame.read(crate::Register(32)), Some(Value::Uninitialized));
    frame.write(crate::Register(0), Value::String("recovered".into())).unwrap();
    frame.copy(crate::Register(32), crate::Register(0)).unwrap();
    assert_eq!(frame.read(crate::Register(32)), Some(Value::String("recovered".into())));
    let Some(Value::String(retained)) = frame.read(crate::Register(1)) else { panic!("string") };
    assert_eq!(retained.len(), text_len);
}
