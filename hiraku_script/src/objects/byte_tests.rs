use super::*;

#[test]
fn aliased_host_export_stops_before_copying_beyond_the_byte_budget() {
    let mut heap = ObjectHeap::default();
    let record = heap.import(Value::Map(BTreeMap::from([("payload".into(), Value::String("x".repeat(1024 * 1024)))]))).unwrap();
    let aliases = Value::List(vec![record.clone(); 64]);
    assert!(matches!(heap.export(&aliases), Err(crate::VmError::ResourceLimit(_))));
    let Value::Object(id) = record else { panic!("object") };
    heap.set_member(id, "payload", Value::String("recovered".into())).unwrap();
    let Value::List(values) = heap.export(&aliases).unwrap() else { panic!("list") };
    for value in values {
        let Value::Map(fields) = value else { panic!("record") };
        assert_eq!(fields["payload"], Value::String("recovered".into()));
    }
}

#[test]
fn full_generation_replacement_recovers_without_changing_a_held_checkpoint() {
    let mut heap = ObjectHeap::default();
    let half = MAX_VALUE_BYTES / 2 - graph::STRING_OVERHEAD;
    let first = heap.allocate(Value::String("a".repeat(half))).unwrap();
    let second = heap.allocate(Value::String("b".repeat(half))).unwrap();
    let saved = heap.clone();
    assert!(matches!(heap.allocate(Value::String("c".into())), Err(crate::VmError::ResourceLimit(_))));
    let Value::Object(id) = first else { panic!("object") };
    heap.replace(id, Value::String("c".repeat(half))).unwrap();
    let first_byte = |heap: &ObjectHeap, value: &Value| {
        let Value::String(text) = heap.export(value).unwrap() else { panic!("string") };
        text.as_bytes()[0]
    };
    assert_eq!(first_byte(&saved, &first), b'a');
    assert_eq!(first_byte(&heap, &first), b'c');
    assert_eq!(first_byte(&saved, &second), b'b');
    assert_eq!(first_byte(&heap, &second), b'b');
}
