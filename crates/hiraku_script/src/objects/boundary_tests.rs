use super::*;

#[test]
fn exhausted_ids_reject_snapshots_and_allocations_without_losing_existing_values() {
    let encode = |next_id| crate::hson::to_string(&HeapSnapshot {
        objects: vec![(ObjectId(0), Value::Int(7))], next_id, read_only: BTreeSet::new(),
    }).unwrap();
    assert!(crate::hson::from_str::<ObjectHeap>(&encode(u32::MAX)).is_err());
    let mut heap: ObjectHeap = crate::hson::from_str(&encode(u32::MAX - 2)).unwrap();
    let last = heap.allocate(Value::Int(11)).unwrap();
    for _ in 0..2 { assert!(matches!(heap.allocate(Value::Unit), Err(crate::VmError::ResourceLimit(_)))); }
    assert_eq!(heap.export(&last).unwrap(), Value::Int(11));
    heap.replace(ObjectId(0), Value::Int(19)).unwrap();
    let saved = crate::hson::to_string(&heap).unwrap();
    let restored: ObjectHeap = crate::hson::from_str(&saved).unwrap();
    assert_eq!(restored.get(ObjectId(0)).unwrap(), Value::Int(19));
    assert_eq!(restored.export(&last).unwrap(), Value::Int(11));
}

#[test]
fn export_chases_long_scalar_chains_but_rejects_a_cycle() {
    let mut heap = ObjectHeap::default();
    let first = heap.allocate(Value::Int(7)).unwrap();
    let mut tail = first.clone();
    for _ in 0..4096 { tail = heap.allocate(tail).unwrap(); }
    assert_eq!(heap.export(&tail).unwrap(), Value::Int(7));
    let Value::Object(id) = first else { panic!("object") };
    heap.replace(id, tail.clone()).unwrap();
    assert_eq!(heap.export(&tail), Err(crate::VmError::CyclicHostValue));
    heap.replace(id, Value::Int(23)).unwrap();
    assert_eq!(heap.export(&tail).unwrap(), Value::Int(23));
}

#[test]
fn portable_long_cycle_retains_capture_aliases_after_import() {
    let mut heap = ObjectHeap::default();
    let first = heap.allocate(Value::Unit).unwrap();
    let mut tail = first.clone();
    for _ in 0..4096 { tail = heap.allocate(Value::Map(IndexMap::from([("next".into(), tail)]))).unwrap(); }
    let Value::Object(id) = first else { panic!("object") };
    heap.replace(id, tail.clone()).unwrap();
    let closure = Value::Closure { type_bindings: vec![], module: None, region: 0,
        captures: vec![tail.clone(), tail], objects: None };
    let portable = heap.export(&closure).unwrap();
    let mut target = ObjectHeap::default();
    let Value::Closure { captures, .. } = target.import(portable).unwrap() else { panic!("closure") };
    assert_eq!(captures[0], captures[1]);
    let mut value = captures[0].clone();
    for _ in 0..4097 {
        let Value::Object(id) = value else { panic!("object") };
        value = match target.get(id).unwrap() {
            Value::Map(mut fields) => fields.shift_remove("next").unwrap(),
            value => value,
        };
    }
    assert_eq!(value, captures[0]);
    target.collect([&captures[0]]).unwrap();
    assert!(target.export(&captures[0]).is_err());
}

#[test]
fn held_checkpoint_keeps_values_across_object_and_payload_pages() {
    let mut heap = ObjectHeap::default();
    let roots: Vec<_> = (0..600).map(|index| heap.import(Value::Map(IndexMap::from([
        ("number".into(), Value::UInt(u64::MAX - index)),
        ("name".into(), Value::String(format!("record-{index}"))),
    ]))).unwrap()).collect();
    let saved = heap.clone();
    for index in [255, 256, 511, 512] {
        let Value::Object(id) = roots[index] else { panic!("object") };
        heap.set_member(id, "number", Value::UInt(index as u64)).unwrap();
        assert_eq!(saved.member(id, "number").unwrap(), Value::UInt(u64::MAX - index as u64));
        assert_eq!(heap.member(id, "number").unwrap(), Value::UInt(index as u64));
    }
    heap.collect([&roots[256], &roots[512]]).unwrap();
    let Value::Map(old) = saved.export(&roots[255]).unwrap() else { panic!("record") };
    assert_eq!(old["name"], Value::String("record-255".into()));
    let Value::Map(live) = heap.export(&roots[512]).unwrap() else { panic!("record") };
    assert_eq!(live["number"], Value::UInt(512));
    let restored: ObjectHeap = crate::hson::from_str(&crate::hson::to_string(&saved).unwrap()).unwrap();
    assert_eq!(restored.export(&roots[255]).unwrap(), Value::Map(old));
}

#[test]
fn oversized_owned_input_is_dismantled_and_the_heap_remains_usable() {
    let mut heap = ObjectHeap::default();
    let mut deep = Value::Int(7);
    for _ in 0..20_000 { deep = Value::Optional(Some(Box::new(deep))); }
    assert!(matches!(heap.import(deep), Err(crate::VmError::ResourceLimit(_))));
    let mut boundary = Value::Int(19);
    for _ in 0..MAX_VALUE_DEPTH { boundary = Value::Optional(Some(Box::new(boundary))); }
    let mut value = heap.import(boundary).unwrap();
    for _ in 0..MAX_VALUE_DEPTH { let Value::Optional(Some(inner)) = value else { panic!("optional") }; value = *inner; }
    assert_eq!(value, Value::Int(19));
    let value = heap.import(Value::Map(IndexMap::from([("answer".into(), Value::Int(42))]))).unwrap();
    let Value::Map(fields) = heap.export(&value).unwrap() else { panic!("record") };
    assert_eq!(fields["answer"], Value::Int(42));
}
