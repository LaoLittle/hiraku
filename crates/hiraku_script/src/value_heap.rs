//! Owning, compact value storage. Slots never escape their owning heap.
//! Mutable script identity remains ObjectId; value payload nodes have unique
//! ownership and are reclaimed immediately, including their nested slots.
use crate::{IndexMap, SharedStrings, SymbolId, Value, nanbox::Slot};
use lasso::{Key, Spur};
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
mod pages;
#[cfg(test)]
mod boundary_tests;
use pages::Pages;

const NODE: u16 = 7;
pub(crate) const STRING: u16 = 10;
pub(crate) const SYMBOL: u16 = 11;
pub(crate) const SELECTOR: u16 = 12;
const INT64: u16 = 13;
const UINT64: u16 = 14;
const TASK: u16 = 16;
const DURATION64: u16 = 18;
pub(crate) const MODULE: u16 = 19;

// Record keys share their UTF-8 payload when a checkpointed map is edited.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct FieldName(Arc<String>);
impl Hash for FieldName {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.as_str().hash(state);
    }
}
impl std::borrow::Borrow<str> for FieldName {
    fn borrow(&self) -> &str { self.0.as_str() }
}
impl std::ops::Deref for FieldName {
    type Target = str;
    fn deref(&self) -> &str { self.0.as_str() }
}

#[derive(Clone, Debug)]
enum Node {
    String(Arc<String>),
    Symbol(Arc<String>),
    Selector(Arc<String>),
    Module(Arc<String>),
    Optional(Slot),
    Typed(SymbolId, Slot),
    Tuple(Arc<Vec<Slot>>),
    List(Arc<Vec<Slot>>),
    Map(Arc<IndexMap<FieldName, Slot>>),
    Function {
        module: Option<u32>,
        symbol: SymbolId,
    },
    Handle {
        type_id: u32,
        id: u64,
    },
    Template {
        source: Slot,
        id: Option<Arc<str>>,
        captures: std::sync::Arc<BTreeMap<String, Value>>,
    },
    Closure(Arc<ClosurePayload>),
}


pub(crate) fn has_payload(slot: Slot) -> bool {
    matches!(slot.tag(), Some(NODE | INT64 | UINT64 | TASK | DURATION64))
}

impl Node {
    fn bytes(&self, heap: &ValueHeap) -> usize {
        let immediate = |slot: &Slot| heap.immediate_bytes(*slot);
        match self {
            Node::String(text) | Node::Symbol(text) | Node::Selector(text) | Node::Module(text) => text.len() + crate::objects::graph::STRING_OVERHEAD,
            Node::Optional(value) | Node::Typed(_, value) => immediate(value),
            Node::Tuple(values) | Node::List(values) => crate::objects::graph::packed_vec_bytes(values.len()) + values.iter().map(immediate).sum::<usize>(),
            Node::Map(fields) => crate::objects::graph::packed_map_bytes(fields.len()) + fields.iter().map(|(key, value)| key.len() + immediate(value)).sum::<usize>(),
            Node::Template { source, id, captures } => crate::objects::graph::packed_map_bytes(captures.len()) + immediate(source) + id.as_ref().map_or(0, |id| id.len()) + captures.iter().map(|(key, value)| key.len() + crate::objects::graph::admit_work(value).expect("admitted template capture").bytes).sum::<usize>(),
            Node::Closure(closure) => closure.shallow_bytes,
            _ => 0,
        }
    }

    fn work(&self) -> usize {
        let immediate = |slot: &Slot| usize::from(!has_payload(*slot));
        1 + match self {
            Node::Optional(value) | Node::Typed(_, value) => immediate(value),
            Node::Tuple(values) | Node::List(values) => values.iter().map(immediate).sum(),
            Node::Map(fields) => fields.values().map(immediate).sum(),
            Node::Closure(closure) => return closure.shallow_work,
            Node::Template { source, captures, .. } => {
                let captures = captures.values().map(|value| crate::objects::graph::admit(value).expect("admitted template capture")).sum::<usize>();
                return captures + usize::from(!has_payload(*source));
            }
            _ => 0,
        }
    }
}

// Keep rarely used callable metadata from inflating every payload node.
#[derive(Clone, Debug)]
struct ClosurePayload {
    module: Option<u32>,
    region: u32,
    captures: Vec<Slot>,
    type_bindings: Vec<(SymbolId, crate::ScriptType)>,
    objects: Option<Box<crate::ObjectHeap>>,
    shallow_work: usize,
    shallow_bytes: usize,
    total_work: usize,
    total_bytes: usize,
    has_payload_captures: bool,
}

pub(crate) const CLOSURE_BYTES: usize = std::mem::size_of::<ClosurePayload>() + 2 * std::mem::size_of::<usize>();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_payloads_roundtrip_and_reuse_all_storage() {
        let mut heap = ValueHeap::default();
        let values = Value::List(vec![
            Value::Int(i64::MIN),
            Value::UInt(u64::MAX),
            Value::Task(u64::MAX),
            Value::Duration(crate::ScriptDuration::from_nanos(i64::MIN)),
            Value::Duration(crate::ScriptDuration::from_nanos(i64::MAX)),
            Value::Tuple(vec![
                Value::String("alice".into()),
                Value::Selector("left".into()),
            ]),
            Value::Optional(Some(Box::new(Value::UInt(u64::MAX)))),
            Value::Typed {
                type_id: SymbolId(3),
                value: Box::new(Value::Map(IndexMap::from([(
                    "name".into(),
                    Value::String("bob".into()),
                )]))),
            },
            Value::Function {
                module: Some(2),
                symbol: SymbolId(1),
            },
            Value::Handle {
                type_id: 3,
                id: u64::MAX,
            },
            Value::Closure {
                module: None,
                region: 1,
                type_bindings: vec![],
                objects: None,
                captures: vec![Value::Int(i64::MAX)],
            },
        ]);
        let slot = heap.pack(values.clone()).expect("pack admitted value");
        let capacity = (heap.nodes.len(), heap.numbers.len());
        assert_eq!(heap.unpack(slot), values);
        heap.release(slot);
        for _ in 0..1000 {
            let slot = heap.pack(values.clone()).expect("pack admitted value");
            assert_eq!(heap.unpack(slot), values);
            heap.release(slot);
        }
        assert_eq!(heap.usage(), (0, 0));
        assert_eq!((heap.nodes.len(), heap.numbers.len()), capacity);
    }

    #[test]
    fn shared_literals_do_not_retain_transient_strings() {
        let strings = SharedStrings::with_budget(4096);
        strings.intern("alice").expect("pool capacity");
        let mut first = ValueHeap::with_strings(strings.clone());
        let mut second = ValueHeap::with_strings(strings.clone());
        let a = first.pack(Value::String("alice".into())).expect("pack admitted value");
        let b = second.pack(Value::String("alice".into())).expect("pack admitted value");
        assert_eq!(a, b);
        assert_eq!(a.tag(), Some(STRING));
        for index in 0..1000 {
            let value = first.pack(Value::String(format!("temporary-{index}"))).expect("pack admitted value");
            first.release(value);
        }
        assert_eq!(strings.len(), 1);
        assert_eq!(first.usage(), (0, 0));
        assert_eq!(first.nodes.len(), 1);
        assert_eq!(second.unpack(b), Value::String("alice".into()));
    }

    #[test]
    fn wide_integers_use_only_dense_scalar_lane() {
        let mut heap = ValueHeap::default();
        for _ in 0..1000 {
            let slot = heap.pack(Value::UInt(u64::MAX)).expect("pack admitted value");
            assert_eq!(heap.unpack(slot), Value::UInt(u64::MAX));
            heap.release(slot);
        }
        assert!(heap.nodes.is_empty());
        assert_eq!(heap.numbers.len(), 1);
        assert_eq!(heap.usage(), (0, 0));
    }

    #[test]
    fn field_mutation_releases_only_replaced_payload() {
        let mut heap = ValueHeap::default();
        let record = heap.pack(Value::Map(IndexMap::from([
            ("left".into(), Value::UInt(u64::MAX)),
            ("right".into(), Value::Int(i64::MIN)),
        ]))).expect("pack admitted value");
        for _ in 0..1000 {
            heap.set_member(record, "left", Value::Int(i64::MAX), (crate::limits::MAX_GRAPH_VALUES, crate::limits::MAX_VALUE_BYTES))
                .expect("field");
        }
        assert_eq!(
            heap.member(record, "right").expect("field"),
            Value::Int(i64::MIN)
        );
        assert_eq!(heap.usage(), (1, 2));
        assert_eq!(heap.member(record, "left").expect("replaced field"), Value::Int(i64::MAX));
        heap.release(record);
        assert_eq!(heap.usage(), (0, 0));
    }

    #[test]
    fn duration_immediates_and_wide_copies_preserve_storage_ownership() {
        let mut first = ValueHeap::default();
        let mut second = ValueHeap::default();
        for nanos in [
            i32::MIN as i64 * 1_000_000,
            -1_000_000,
            0,
            1_000_000,
            i32::MAX as i64 * 1_000_000,
        ] {
            let value = Value::Duration(crate::ScriptDuration::from_nanos(nanos));
            let slot = first.pack(value.clone()).expect("pack admitted value");
            let copied = second.copy_from(&first, slot).expect("copy admitted slot");
            assert_eq!(first.unpack(slot), value);
            assert_eq!(second.unpack(copied), value);
            first.release(slot);
            second.release(copied);
        }
        assert!(first.nodes.is_empty() && first.numbers.is_empty());
        assert!(second.nodes.is_empty() && second.numbers.is_empty());
        for nanos in [-1, 1, i64::MIN, i64::MAX] {
            let value = Value::Duration(crate::ScriptDuration::from_nanos(nanos));
            let original = first.pack(value.clone()).expect("pack admitted value");
            let duplicate = first.duplicate(original).expect("duplicate admitted slot");
            let copied = second.copy_from(&first, original).expect("copy admitted slot");
            first.release(original);
            assert_eq!(first.unpack(duplicate), value);
            assert_eq!(second.unpack(copied), value);
            first.release(duplicate);
            second.release(copied);
        }
        assert_eq!(first.usage(), (0, 0));
        assert_eq!(second.usage(), (0, 0));
        assert!(first.nodes.is_empty() && second.nodes.is_empty());
    }

    #[test]
    fn compact_and_wide_durations_behave_identically_across_mixed_comparisons_and_arithmetic() {
        use crate::{BinaryOp as B, Register, RegisterFrame, ScriptDuration, VmError};

        const MS: i64 = 1_000_000;
        let dur = |nanos: i64| Value::Duration(ScriptDuration::from_nanos(nanos));

        // Strictly ascending sequence interleaving wide (DURATION64) and compact (i32 ms) values:
        // negative i64::MIN, out-of-i32-ms, i32::MIN boundary +/- 1ns, negative ms +/- 1ns,
        // negative sub-ms, zero, positive sub-ms, positive ms +/- 1ns, i32::MAX boundary +/- 1ns,
        // out-of-i32-ms, and i64::MAX.
        let ordered_nanos: &[i64] = &[
            i64::MIN,
            (i64::from(i32::MIN) - 1) * MS,
            i64::from(i32::MIN) * MS - 1,
            i64::from(i32::MIN) * MS,
            i64::from(i32::MIN) * MS + 1,
            (i64::from(i32::MIN) + 1) * MS,
            -1_000 * MS - 1,
            -1_000 * MS,
            -1_000 * MS + 1,
            -MS - 1,
            -MS,
            -MS + 1,
            -500_000,
            -1,
            0,
            1,
            500_000,
            MS - 1,
            MS,
            MS + 1,
            1_000 * MS - 1,
            1_000 * MS,
            1_000 * MS + 1,
            (i64::from(i32::MAX) - 1) * MS,
            i64::from(i32::MAX) * MS - 1,
            i64::from(i32::MAX) * MS,
            i64::from(i32::MAX) * MS + 1,
            (i64::from(i32::MAX) + 1) * MS,
            i64::MAX,
        ];

        let mut heap = ValueHeap::default();
        let mut frame = RegisterFrame::new(4);
        let eval_reg = |frame: &mut RegisterFrame, op: B, lhs: i64, rhs: i64| -> Result<Value, VmError> {
            frame.write(Register(0), dur(lhs))?;
            frame.write(Register(1), dur(rhs))?;
            frame.binary(Register(2), op, Register(0), Register(1))?;
            Ok(frame.read(Register(2)).expect("destination register"))
        };

        for (i, &lhs) in ordered_nanos.iter().enumerate() {
            let lhs_is_compact = (lhs % MS == 0) && i32::try_from(lhs / MS).is_ok();
            let packed = heap.pack(dur(lhs)).expect("pack duration");
            assert_eq!(packed.tag() == Some(DURATION64), !lhs_is_compact);
            heap.release(packed);

            for (j, &rhs) in ordered_nanos.iter().enumerate() {
                assert!(i >= j || lhs < rhs);

                // 1. Mixed compact/wide ordering & equality.
                for (op, expected_bool) in [
                    (B::Equal, i == j),
                    (B::NotEqual, i != j),
                    (B::Less, i < j),
                    (B::LessEqual, i <= j),
                    (B::Greater, i > j),
                    (B::GreaterEqual, i >= j),
                ] {
                    assert_eq!(
                        eval_reg(&mut frame, op, lhs, rhs),
                        Ok(Value::Bool(expected_bool)),
                        "comparison failed for {lhs}ns {op:?} {rhs}ns"
                    );
                }

                // 2. Addition & subtraction across compact/wide & i64 overflow boundaries.
                for (op, checked) in [(B::Add, lhs.checked_add(rhs)), (B::Subtract, lhs.checked_sub(rhs))] {
                    let actual = eval_reg(&mut frame, op, lhs, rhs);
                    match checked {
                        Some(expected_ns) => {
                            assert_eq!(
                                actual,
                                Ok(dur(expected_ns)),
                                "arithmetic mismatch for {lhs}ns {op:?} {rhs}ns"
                            );
                        }
                        None => {
                            assert!(
                                matches!(actual, Err(VmError::DurationArithmetic(_))),
                                "expected DurationArithmetic overflow for {lhs}ns {op:?} {rhs}ns, got {actual:?}"
                            );
                        }
                    }
                }

                // 3. Division (Duration / Duration -> Float ratio or DivisionByZero).
                let div_actual = eval_reg(&mut frame, B::Divide, lhs, rhs);
                if rhs == 0 {
                    assert_eq!(div_actual, Err(VmError::DivisionByZero));
                } else {
                    let Ok(Value::Number(ratio)) = div_actual else {
                        panic!("expected Number ratio for {lhs}ns / {rhs}ns, got {div_actual:?}");
                    };
                    let expected_ratio = (lhs as f64) / (rhs as f64);
                    assert_eq!(
                        ratio.to_bits(),
                        expected_ratio.to_bits(),
                        "division ratio mismatch for {lhs}ns / {rhs}ns"
                    );
                }
            }
        }

        // 4. Sub-millisecond remainder cancellation re-compacts back to zero-heap immediate,
        //    and scalar multiply/divide preserve exact nanosecond semantics across representations.
        frame.write(Register(0), dur(500_000)).unwrap();
        frame.write(Register(1), dur(500_000)).unwrap();
        frame.binary(Register(2), B::Add, Register(0), Register(1)).unwrap();
        assert_eq!(frame.read(Register(2)), Some(dur(MS)));

        frame.write(Register(0), dur(-750_000)).unwrap();
        frame.write(Register(1), Value::Int(4)).unwrap();
        frame.binary(Register(2), B::Multiply, Register(0), Register(1)).unwrap();
        assert_eq!(frame.read(Register(2)), Some(dur(-3 * MS)));

        frame.write(Register(0), dur(3 * MS)).unwrap();
        frame.write(Register(1), Value::Int(2)).unwrap();
        frame.binary(Register(2), B::Divide, Register(0), Register(1)).unwrap();
        assert_eq!(frame.read(Register(2)), Some(dur(1_500_000)));

        for reg in 0..4 {
            frame.write(Register(reg), Value::Unit).unwrap();
        }
        assert_eq!(heap.usage(), (0, 0));
    }

    #[test]
    fn slot_matches_type_performs_zero_heap_allocations_and_detects_cycles() {
        use crate::ScriptType as T;
        use std::collections::BTreeMap;

        let mut heap = ValueHeap::default();
        let mut objects = crate::ObjectHeap::default();

        let list_slot = heap
            .pack(Value::List(vec![
                Value::String("alpha".into()),
                Value::String("beta".into()),
            ]))
            .unwrap();
        let opt_int_slot = heap
            .pack(Value::Optional(Some(Box::new(Value::Int(42)))))
            .unwrap();
        let float_slot = Slot::immediate(&Value::Number(42.0)).unwrap();
        let int_slot = Slot::immediate(&Value::Int(42)).unwrap();

        let record_obj = objects
            .allocate(Value::Map(IndexMap::from([
                ("a".into(), Value::Int(1)),
                ("b".into(), Value::String("two".into())),
            ])))
            .unwrap();
        let record_slot = Slot::immediate(&record_obj).unwrap();

        let alloc_work_before = heap.total_allocated_work();
        let alloc_bytes_before = heap.total_allocated_bytes();

        let resolver = crate::vm::CallableResolver::none();
        assert!(slot_matches_type(int_slot, &heap, &T::Int, &objects, &resolver).unwrap());
        assert!(!slot_matches_type(int_slot, &heap, &T::Float, &objects, &resolver).unwrap());
        assert!(slot_matches_type(float_slot, &heap, &T::Float, &objects, &resolver).unwrap());
        assert!(!slot_matches_type(float_slot, &heap, &T::Int, &objects, &resolver).unwrap());
        assert!(slot_matches_type(opt_int_slot, &heap, &T::Int, &objects, &resolver).unwrap());
        assert!(!slot_matches_type(opt_int_slot, &heap, &T::String, &objects, &resolver).unwrap());
        assert!(
            slot_matches_type(
                list_slot,
                &heap,
                &T::List(Box::new(T::String)),
                &objects,
                &resolver,
            )
            .unwrap()
        );
        assert!(
            slot_matches_type(
                record_slot,
                &heap,
                &T::Record(BTreeMap::from([
                    ("a".into(), T::Int),
                    ("b".into(), T::String),
                ])),
                &objects,
                &resolver,
            )
            .unwrap()
        );

        assert_eq!(heap.total_allocated_work(), alloc_work_before);
        assert_eq!(heap.total_allocated_bytes(), alloc_bytes_before);

        // Cyclic ObjectHeap entry raises CyclicHostValue cleanly.
        let cyclic = objects.allocate(Value::Int(0)).unwrap();
        let Value::Object(cyclic_id) = cyclic else {
            unreachable!()
        };
        objects.replace(cyclic_id, cyclic.clone()).unwrap();
        let cyclic_slot = Slot::immediate(&cyclic).unwrap();
        assert_eq!(
            slot_matches_type(cyclic_slot, &heap, &T::Int, &objects, &resolver),
            Err(crate::VmError::CyclicHostValue)
        );
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ValueHeap {
    pub(crate) strings: SharedStrings,
    nodes: Pages<Option<Node>>,
    free_nodes: Pages<u32>,
    // Dense scalar lane: no Value discriminant, object header or per-int Box.
    numbers: Pages<u64>,
    free_numbers: Pages<u32>,
    live_work: usize,
    live_bytes: usize,
    total_allocated_work: usize,
    total_allocated_bytes: usize,
}

impl ValueHeap {
    /// Transfer ownership into another arena without materializing scalar Values.
    /// Heap indices are local; only immediates and shared interner keys may be copied verbatim.
    pub(crate) fn copy_from(&mut self, source: &Self, slot: Slot) -> Result<Slot, crate::VmError> {
        let same_strings = self.strings.shares_storage_with(&source.strings);
        match slot.tag() {
            Some(INT64 | UINT64 | TASK | DURATION64) => {
                self.reserve(1, 0)?;
                Ok(self.number(slot.tag().expect("numeric tag"), source.numbers[slot.payload() as usize]))
            }
            Some(STRING | SYMBOL | SELECTOR | MODULE) if same_strings => Ok(slot),
            Some(STRING | SYMBOL | SELECTOR | MODULE) => self.pack(source.unpack(slot)),
            Some(NODE) => {
                if !same_strings {
                    return self.pack(source.unpack(slot));
                }
                let needed_work = source.value_work(slot);
                let needed_bytes = source.value_bytes(slot);
                self.reserve(needed_work, needed_bytes)?;
                self.total_allocated_bytes = self.total_allocated_bytes.saturating_add(needed_bytes);
                Ok(self.clone_slot_from_same_strings(source, slot))
            }
            _ => Ok(slot),
        }
    }

    pub(crate) fn duplicate(&mut self, slot: Slot) -> Result<Slot, crate::VmError> {
        match slot.tag() {
            Some(INT64 | UINT64 | TASK | DURATION64) => {
                self.reserve(1, 0)?;
                Ok(self.number(slot.tag().expect("numeric tag"), self.numbers[slot.payload() as usize]))
            }
            Some(NODE) => {
                let needed_work = self.value_work(slot);
                let needed_bytes = self.value_bytes(slot);
                self.reserve(needed_work, needed_bytes)?;
                self.total_allocated_bytes = self.total_allocated_bytes.saturating_add(needed_bytes);
                Ok(self.clone_slot_same_heap(slot))
            }
            _ => Ok(slot),
        }
    }

    fn alloc_node(&mut self, node: Node) -> Slot {
        let work = node.work();
        let bytes = node.bytes(self);
        self.charge(work, bytes);
        let id = if let Some(id) = self.free_nodes.pop() {
            self.nodes[id as usize] = Some(node);
            id
        } else {
            let id = u32::try_from(self.nodes.len()).expect("value heap exhausted u32 indices");
            self.nodes.push(Some(node));
            id
        };
        Slot::tagged(NODE, id)
    }

    fn clone_slot_from_same_strings(&mut self, source: &Self, slot: Slot) -> Slot {
        match slot.tag() {
            Some(INT64 | UINT64 | TASK | DURATION64) => {
                self.number(slot.tag().expect("numeric tag"), source.numbers[slot.payload() as usize])
            }
            Some(NODE) => {
                let node = match source.nodes[slot.payload() as usize].as_ref().expect("live node") {
                    Node::String(s) => Node::String(Arc::clone(s)),
                    Node::Symbol(s) => Node::Symbol(Arc::clone(s)),
                    Node::Selector(s) => Node::Selector(Arc::clone(s)),
                    Node::Module(s) => Node::Module(Arc::clone(s)),
                    Node::Function { module, symbol } => Node::Function { module: *module, symbol: *symbol },
                    Node::Handle { type_id, id } => Node::Handle { type_id: *type_id, id: *id },
                    Node::Optional(inner) => Node::Optional(self.clone_slot_from_same_strings(source, *inner)),
                    Node::Typed(ty, inner) => Node::Typed(*ty, self.clone_slot_from_same_strings(source, *inner)),
                    Node::Tuple(items) => {
                        if items.iter().all(|s| !has_payload(*s)) {
                            Node::Tuple(Arc::clone(items))
                        } else {
                            Node::Tuple(Arc::new(items.iter().map(|s| self.clone_slot_from_same_strings(source, *s)).collect()))
                        }
                    }
                    Node::List(items) => {
                        if items.iter().all(|s| !has_payload(*s)) {
                            Node::List(Arc::clone(items))
                        } else {
                            Node::List(Arc::new(items.iter().map(|s| self.clone_slot_from_same_strings(source, *s)).collect()))
                        }
                    }
                    Node::Map(fields) => {
                        if fields.values().all(|s| !has_payload(*s)) {
                            Node::Map(Arc::clone(fields))
                        } else {
                            Node::Map(Arc::new(fields.iter().map(|(k, v)| (k.clone(), self.clone_slot_from_same_strings(source, *v))).collect()))
                        }
                    }
                    Node::Template { source: s, id, captures } => Node::Template {
                        source: self.clone_slot_from_same_strings(source, *s),
                        id: id.clone(),
                        captures: captures.clone(),
                    },
                    Node::Closure(closure) => {
                        if !closure.has_payload_captures {
                            Node::Closure(Arc::clone(closure))
                        } else {
                            let mut captures = closure.captures.clone();
                            for s in &mut captures {
                                if has_payload(*s) {
                                    *s = self.clone_slot_from_same_strings(source, *s);
                                }
                            }
                            Node::Closure(Arc::new(ClosurePayload {
                                module: closure.module,
                                region: closure.region,
                                captures,
                                type_bindings: closure.type_bindings.clone(),
                                objects: closure.objects.clone(),
                                shallow_work: closure.shallow_work,
                                shallow_bytes: closure.shallow_bytes,
                                total_work: closure.total_work,
                                total_bytes: closure.total_bytes,
                                has_payload_captures: true,
                            }))
                        }
                    }
                };
                self.alloc_node(node)
            }
            _ => slot,
        }
    }

    fn clone_slot_same_heap(&mut self, slot: Slot) -> Slot {
        match slot.tag() {
            Some(INT64 | UINT64 | TASK | DURATION64) => {
                let value = self.numbers[slot.payload() as usize];
                self.number(slot.tag().expect("numeric tag"), value)
            }
            Some(NODE) => {
                let existing = self.nodes[slot.payload() as usize].as_ref().expect("live node").clone();
                let node = match existing {
                    Node::String(s) => Node::String(s),
                    Node::Symbol(s) => Node::Symbol(s),
                    Node::Selector(s) => Node::Selector(s),
                    Node::Module(s) => Node::Module(s),
                    Node::Function { module, symbol } => Node::Function { module, symbol },
                    Node::Handle { type_id, id } => Node::Handle { type_id, id },
                    Node::Optional(inner) => Node::Optional(self.clone_slot_same_heap(inner)),
                    Node::Typed(ty, inner) => Node::Typed(ty, self.clone_slot_same_heap(inner)),
                    Node::Tuple(items) => {
                        if items.iter().all(|s| !has_payload(*s)) {
                            Node::Tuple(items)
                        } else {
                            Node::Tuple(Arc::new(items.iter().map(|s| self.clone_slot_same_heap(*s)).collect()))
                        }
                    }
                    Node::List(items) => {
                        if items.iter().all(|s| !has_payload(*s)) {
                            Node::List(items)
                        } else {
                            Node::List(Arc::new(items.iter().map(|s| self.clone_slot_same_heap(*s)).collect()))
                        }
                    }
                    Node::Map(fields) => {
                        if fields.values().all(|s| !has_payload(*s)) {
                            Node::Map(fields)
                        } else {
                            Node::Map(Arc::new(fields.iter().map(|(k, v)| (k.clone(), self.clone_slot_same_heap(*v))).collect()))
                        }
                    }
                    Node::Template { source: s, id, captures } => Node::Template {
                        source: self.clone_slot_same_heap(s),
                        id,
                        captures,
                    },
                    Node::Closure(closure) => {
                        if !closure.has_payload_captures {
                            Node::Closure(closure)
                        } else {
                            let mut captures = closure.captures.clone();
                            for s in &mut captures {
                                if has_payload(*s) {
                                    *s = self.clone_slot_same_heap(*s);
                                }
                            }
                            Node::Closure(Arc::new(ClosurePayload {
                                module: closure.module,
                                region: closure.region,
                                captures,
                                type_bindings: closure.type_bindings.clone(),
                                objects: closure.objects.clone(),
                                shallow_work: closure.shallow_work,
                                shallow_bytes: closure.shallow_bytes,
                                total_work: closure.total_work,
                                total_bytes: closure.total_bytes,
                                has_payload_captures: true,
                            }))
                        }
                    }
                };
                self.alloc_node(node)
            }
            _ => slot,
        }
    }

    pub(crate) fn with_strings(strings: SharedStrings) -> Self {
        Self {
            strings,
            ..Self::default()
        }
    }

    pub(crate) fn pack(&mut self, value: Value) -> Result<Slot, crate::VmError> {
        if let Some(slot) = Slot::immediate(&value) { return Ok(slot); }
        let admission = crate::objects::graph::admit_work(&value).and_then(|work| self.reserve(work.values, work.bytes).map(|()| work.bytes));
        let bytes = match admission { Ok(bytes) => bytes, Err(error) => { crate::objects::graph::discard(value); return Err(error); } };
        self.total_allocated_bytes = self.total_allocated_bytes.saturating_add(bytes);
        Ok(self.pack_inner(value))
    }

    fn reserve(&self, count: usize, bytes: usize) -> Result<(), crate::VmError> {
        if self.allocated_work().saturating_add(count) > crate::limits::MAX_GRAPH_VALUES
            || self.live_bytes.saturating_add(bytes) > crate::limits::MAX_VALUE_BYTES {
            return Err(crate::objects::graph::budget_error());
        }
        Ok(())
    }

    pub(crate) fn allocated_work(&self) -> usize {
        self.live_work
    }

    pub(crate) fn total_allocated_work(&self) -> usize { self.total_allocated_work }
    pub(crate) fn total_allocated_bytes(&self) -> usize { self.total_allocated_bytes }

    pub(crate) fn allocated_bytes(&self) -> usize { self.live_bytes }

    fn charge(&mut self, work: usize, bytes: usize) {
        self.live_bytes += bytes;
        self.live_work += work;
        self.total_allocated_work = self.total_allocated_work.saturating_add(work);
    }

    fn pack_inner(&mut self, value: Value) -> Slot {
        if let Some(slot) = Slot::immediate(&value) {
            return slot;
        }
        let node = match value {
            Value::Int(n) => return self.number(INT64, n as u64),
            Value::UInt(n) => return self.number(UINT64, n),
            Value::Task(n) => return self.number(TASK, n),
            Value::Duration(n) => return self.number(DURATION64, n.as_nanos() as u64),
            Value::String(s) => {
                if let Some(key) = self.strings.get(&s) {
                    return Slot::tagged(STRING, key.into_usize() as u32);
                }
                Node::String(Arc::new(s))
            }
            Value::Symbol(s) => {
                if let Some(key) = self.strings.intern(&s) {
                    return Slot::tagged(SYMBOL, key.into_usize() as u32);
                }
                Node::Symbol(Arc::new(s))
            }
            Value::Selector(s) => {
                if let Some(key) = self.strings.intern(&s) {
                    return Slot::tagged(SELECTOR, key.into_usize() as u32);
                }
                Node::Selector(Arc::new(s))
            }
            Value::Module(s) => {
                if let Some(key) = self.strings.intern(&s) {
                    return Slot::tagged(MODULE, key.into_usize() as u32);
                }
                Node::Module(Arc::new(s))
            }
            Value::Optional(Some(v)) => Node::Optional(self.pack_inner(*v)),
            Value::Typed { type_id, value } => Node::Typed(type_id, self.pack_inner(*value)),
            Value::Tuple(v) => Node::Tuple(Arc::new(self.pack_many(v))),
            Value::List(v) => Node::List(Arc::new(self.pack_many(v))),
            Value::Map(v) => Node::Map(Arc::new(v.into_iter().map(|(k, v)| (FieldName(Arc::new(k)), self.pack_inner(v))).collect())),
            Value::Function { module, symbol } => Node::Function { module, symbol },
            Value::Handle { type_id, id } => Node::Handle { type_id, id },
            Value::TextTemplate(v) => Node::Template {
                source: self.pack_inner(Value::String(v.source)),
                id: v.id.map(Arc::from),
                captures: v.captures,
            },
            Value::Closure {
                type_bindings,
                module,
                region,
                captures,
                objects,
            } => {
                let packed_captures = self.pack_many(captures);
                let mut imm_count = 0usize;
                let mut imm_bytes = 0usize;
                let mut has_payload_captures = false;
                let mut child_work = 0usize;
                let mut child_bytes = 0usize;
                for &s in &packed_captures {
                    if has_payload(s) {
                        has_payload_captures = true;
                        child_work += self.value_work(s);
                        child_bytes += self.value_bytes(s);
                    } else {
                        imm_count += 1;
                        imm_bytes += self.immediate_bytes(s);
                    }
                }
                let type_bytes = if type_bindings.is_empty() {
                    0
                } else {
                    crate::objects::graph::admit_types(type_bindings.iter().map(|(_, ty)| ty))
                        .expect("admitted closure metadata")
                        .1
                };
                let obj_work = objects.as_ref().map_or(0, |heap| heap.graph_work());
                let obj_bytes = objects.as_ref().map_or(0, |heap| heap.value_bytes());
                let shallow_work = 1 + imm_count + obj_work;
                let shallow_bytes = crate::objects::graph::closure_bytes(
                    type_bindings.len(),
                    packed_captures.len(),
                    objects.is_some(),
                ) + type_bytes
                    + obj_bytes
                    + imm_bytes;
                Node::Closure(Arc::new(ClosurePayload {
                    type_bindings,
                    module,
                    region,
                    objects,
                    captures: packed_captures,
                    shallow_work,
                    shallow_bytes,
                    total_work: shallow_work + child_work,
                    total_bytes: shallow_bytes + child_bytes,
                    has_payload_captures,
                }))
            }
            _ => unreachable!("all remaining variants are immediate"),
        };
        let work = node.work();
        let bytes = node.bytes(self);
        self.charge(work, bytes);
        let id = if let Some(id) = self.free_nodes.pop() {
            self.nodes[id as usize] = Some(node);
            id
        } else {
            let id = u32::try_from(self.nodes.len()).expect("value heap exhausted u32 indices");
            self.nodes.push(Some(node));
            id
        };
        Slot::tagged(NODE, id)
    }

    fn pack_many(&mut self, values: Vec<Value>) -> Vec<Slot> {
        values.into_iter().map(|v| self.pack_inner(v)).collect()
    }
    fn number(&mut self, tag: u16, value: u64) -> Slot {
        self.charge(1, 0);
        let id = if let Some(id) = self.free_numbers.pop() {
            self.numbers[id as usize] = value;
            id
        } else {
            let id = u32::try_from(self.numbers.len()).expect("integer heap exhausted u32 indices");
            self.numbers.push(value);
            id
        };
        Slot::tagged(tag, id)
    }

    pub(crate) fn string(&self, slot: Slot) -> Option<&str> {
        match slot.tag() {
            Some(STRING) => Some(self.strings.resolve(
                Spur::try_from_usize(slot.payload() as usize).expect("interned key"),
            )),
            Some(NODE) => match self.nodes[slot.payload() as usize].as_ref().expect("live heap node") {
                Node::String(text) => Some(text),
                _ => None,
            },
            _ => None,
        }
    }

    pub(crate) fn symbol_str(&self, slot: Slot) -> Option<&str> {
        match slot.tag() {
            Some(SYMBOL) => Some(self.strings.resolve(
                Spur::try_from_usize(slot.payload() as usize).expect("interned key"),
            )),
            Some(NODE) => match self.nodes[slot.payload() as usize].as_ref().expect("live heap node") {
                Node::Symbol(text) => Some(text),
                _ => None,
            },
            _ => None,
        }
    }

    pub(crate) fn unpack(&self, slot: Slot) -> Value {
        let index = slot.payload() as usize;
        match slot.tag() {
            Some(STRING | SYMBOL | SELECTOR | MODULE) => {
                let text = self
                    .strings
                    .resolve(Spur::try_from_usize(index).expect("interned key"))
                    .to_owned();
                match slot.tag() {
                    Some(STRING) => Value::String(text),
                    Some(SYMBOL) => Value::Symbol(text),
                    Some(SELECTOR) => Value::Selector(text),
                    _ => Value::Module(text),
                }
            }
            Some(INT64) => Value::Int(self.numbers[index] as i64),
            Some(UINT64) => Value::UInt(self.numbers[index]),
            Some(TASK) => Value::Task(self.numbers[index]),
            Some(DURATION64) => Value::Duration(crate::ScriptDuration::from_nanos(self.numbers[index] as i64)),
            Some(NODE) => match self.nodes[index].as_ref().expect("live heap node") {
                Node::String(v) => Value::String(v.as_ref().clone()),
                Node::Symbol(v) => Value::Symbol(v.as_ref().clone()),
                Node::Selector(v) => Value::Selector(v.as_ref().clone()),
                Node::Module(v) => Value::Module(v.as_ref().clone()),
                Node::Optional(v) => Value::Optional(Some(Box::new(self.unpack(*v)))),
                Node::Typed(type_id, v) => Value::Typed {
                    type_id: *type_id,
                    value: Box::new(self.unpack(*v)),
                },
                Node::Tuple(v) => Value::Tuple(self.unpack_many(v)),
                Node::List(v) => Value::List(self.unpack_many(v)),
                Node::Map(v) => Value::Map(
                    v.iter()
                        .map(|(k, v)| (k.0.as_ref().clone(), self.unpack(*v)))
                        .collect(),
                ),
                Node::Function { module, symbol } => Value::Function {
                    module: *module,
                    symbol: *symbol,
                },
                Node::Handle { type_id, id } => Value::Handle {
                    type_id: *type_id,
                    id: *id,
                },
                Node::Template { source, id, captures } => {
                    let Value::String(source) = self.unpack(*source) else {
                        unreachable!("template source")
                    };
                    Value::TextTemplate(crate::runtime::TemplateValue {
                        source,
                        id: id.as_deref().map(str::to_owned),
                        captures: captures.clone(),
                    })
                }
                Node::Closure(closure) => Value::Closure {
                    module: closure.module,
                    region: closure.region,
                    captures: self.unpack_many(&closure.captures),
                    type_bindings: closure.type_bindings.clone(),
                    objects: closure.objects.clone(),
                },
            },
            _ => slot.decode_immediate(),
        }
    }

    fn unpack_many(&self, values: &[Slot]) -> Vec<Value> {
        values.iter().map(|v| self.unpack(*v)).collect()
    }

    pub(crate) fn immediate_bytes(&self, slot: Slot) -> usize {
        match slot.tag() {
            Some(STRING | SYMBOL | SELECTOR | MODULE) => self.strings.resolve(Spur::try_from_usize(slot.payload() as usize).expect("interned key")).len() + crate::objects::graph::STRING_OVERHEAD,
            _ => 0,
        }
    }

    pub(crate) fn copy_bytes(&self, slot: Slot) -> usize {
        let mut total = self.value_bytes(slot).saturating_add(self.value_work(slot).saturating_mul(std::mem::size_of::<Value>()));
        if slot.tag() != Some(NODE) { return total; }
        let mut pending = vec![slot];
        while let Some(slot) = pending.pop() {
            if slot.tag() != Some(NODE) { continue; }
            match self.nodes[slot.payload() as usize].as_ref().expect("live node") {
                Node::Map(fields) => { total = total.saturating_add(crate::objects::graph::map_metadata_bytes(fields.len(), std::mem::size_of::<(String, Value)>())); pending.extend(fields.values().copied()); }
                Node::Template { captures, .. } => total = total.saturating_add(crate::objects::graph::map_metadata_bytes(captures.len(), std::mem::size_of::<(String, Value)>())),
                Node::Optional(value) | Node::Typed(_, value) => pending.push(*value),
                Node::Tuple(values) | Node::List(values) => pending.extend(values.iter().copied()),
                Node::Closure(closure) if closure.has_payload_captures => {
                    pending.extend(closure.captures.iter().copied().filter(|s| has_payload(*s)));
                }
                _ => {}
            }
        }
        total
    }

    pub(crate) fn value_bytes(&self, slot: Slot) -> usize {
        if slot.tag() != Some(NODE) { return self.immediate_bytes(slot); }
        let first = self.nodes[slot.payload() as usize].as_ref().expect("live node");
        match first {
            Node::Closure(closure) => return closure.total_bytes,
            Node::String(_) | Node::Symbol(_) | Node::Selector(_) | Node::Module(_)
            | Node::Function { .. } | Node::Handle { .. } => return first.bytes(self),
            _ => {}
        }
        let mut total = 0usize;
        let mut pending = vec![slot];
        while let Some(slot) = pending.pop() {
            if slot.tag() != Some(NODE) { continue; }
            let node = self.nodes[slot.payload() as usize].as_ref().expect("live node");
            if let Node::Closure(closure) = node {
                total += closure.total_bytes;
                continue;
            }
            total += node.bytes(self);
            match node {
                Node::Optional(value) | Node::Typed(_, value) => pending.push(*value),
                Node::Tuple(values) | Node::List(values) => pending.extend(values.iter().copied()),
                Node::Map(fields) => pending.extend(fields.values().copied()),
                Node::Template { source, .. } => pending.push(*source),
                _ => {}
            }
        }
        total
    }

    pub(crate) fn replace(&mut self, previous: Slot, value: Value, outside_values: usize, outside_bytes: usize) -> Result<Slot, crate::VmError> {
        let admission = crate::objects::graph::admit_work(&value).and_then(|work| {
            let old_values = if has_payload(previous) { self.value_work(previous) } else { 0 };
            let old_bytes = if has_payload(previous) { self.value_bytes(previous) } else { 0 };
            if outside_values.saturating_add(self.live_work).saturating_sub(old_values).saturating_add(work.values) > crate::limits::MAX_GRAPH_VALUES
                || outside_bytes.saturating_add(self.live_bytes).saturating_sub(old_bytes).saturating_add(work.bytes) > crate::limits::MAX_VALUE_BYTES
            { Err(crate::objects::graph::budget_error()) } else { Ok(work.bytes) }
        });
        let bytes = match admission { Ok(bytes) => bytes, Err(error) => { crate::objects::graph::discard(value); return Err(error); } };
        self.total_allocated_bytes = self.total_allocated_bytes.saturating_add(bytes);
        self.release(previous);
        Ok(self.pack_inner(value))
    }

    /// Directly packs a closure from a caller's local `Slot` array without
    /// materializing `local_count` `Value::Uninitialized` entries.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn pack_closure_from_locals(
        &mut self,
        previous: Slot,
        source_slots: &[Slot],
        source_heap: &ValueHeap,
        capture_locals: &[u32],
        local_count: usize,
        module: Option<u32>,
        region: u32,
        type_bindings: Vec<(SymbolId, crate::ScriptType)>,
        type_bytes: usize,
        outside_values: usize,
        outside_bytes: usize,
    ) -> Result<Slot, crate::VmError> {
        // Pre-validate budget using source slots before mutating `self`.
        let mut child_work = 0usize;
        let mut child_bytes = 0usize;
        let mut payload_count = 0usize;
        let mut imm_bytes = 0usize;
        for &local in capture_locals {
            let slot = *source_slots
                .get(local as usize)
                .ok_or(crate::VmError::InvalidLocal(local))?;
            if has_payload(slot) {
                payload_count += 1;
                child_work = child_work.saturating_add(source_heap.value_work(slot));
                child_bytes = child_bytes.saturating_add(source_heap.value_bytes(slot));
            } else {
                imm_bytes = imm_bytes.saturating_add(source_heap.immediate_bytes(slot));
            }
        }
        let shallow_work = 1usize.saturating_add(local_count.saturating_sub(payload_count));
        let shallow_bytes = crate::objects::graph::closure_bytes(
            type_bindings.len(),
            local_count,
            false,
        )
        .saturating_add(type_bytes)
        .saturating_add(imm_bytes);
        let total_work = shallow_work.saturating_add(child_work);
        let total_bytes = shallow_bytes.saturating_add(child_bytes);
        let old_values = if has_payload(previous) {
            self.value_work(previous)
        } else {
            0
        };
        let old_bytes = if has_payload(previous) {
            self.value_bytes(previous)
        } else {
            0
        };
        if outside_values
            .saturating_add(self.live_work)
            .saturating_sub(old_values)
            .saturating_add(total_work)
            > crate::limits::MAX_GRAPH_VALUES
            || outside_bytes
                .saturating_add(self.live_bytes)
                .saturating_sub(old_bytes)
                .saturating_add(total_bytes)
                > crate::limits::MAX_VALUE_BYTES
        {
            return Err(crate::objects::graph::budget_error());
        }
        self.release(previous);
        let same_strings = self.strings.shares_storage_with(&source_heap.strings);
        let mut captures = vec![Slot::EMPTY; local_count];
        let mut has_payload_captures = false;
        let mut copied_imm_bytes = 0usize;
        let mut copied_payload_count = 0usize;
        let mut copied_child_work = 0usize;
        let mut copied_child_bytes = 0usize;
        for &local in capture_locals {
            let idx = local as usize;
            let src_slot = source_slots[idx];
            if src_slot == Slot::EMPTY {
                continue;
            }
            let dst_slot = if !has_payload(src_slot)
                && (same_strings
                    || !matches!(
                        src_slot.tag(),
                        Some(STRING | SYMBOL | SELECTOR | MODULE)
                    )) {
                src_slot
            } else {
                match self.copy_from(source_heap, src_slot) {
                    Ok(slot) => slot,
                    Err(error) => {
                        for slot in captures {
                            self.release(slot);
                        }
                        return Err(error);
                    }
                }
            };
            if has_payload(dst_slot) {
                has_payload_captures = true;
                copied_payload_count += 1;
                copied_child_work += self.value_work(dst_slot);
                copied_child_bytes += self.value_bytes(dst_slot);
            } else {
                copied_imm_bytes += self.immediate_bytes(dst_slot);
            }
            captures[idx] = dst_slot;
        }
        let final_shallow_work = 1 + (local_count - copied_payload_count);
        let final_shallow_bytes =
            crate::objects::graph::closure_bytes(type_bindings.len(), local_count, false)
                + type_bytes
                + copied_imm_bytes;
        self.total_allocated_bytes = self.total_allocated_bytes.saturating_add(final_shallow_bytes);
        let node = Node::Closure(Arc::new(ClosurePayload {
            module,
            region,
            captures,
            type_bindings,
            objects: None,
            shallow_work: final_shallow_work,
            shallow_bytes: final_shallow_bytes,
            total_work: final_shallow_work + copied_child_work,
            total_bytes: final_shallow_bytes + copied_child_bytes,
            has_payload_captures,
        }));
        Ok(self.alloc_node(node))
    }

    pub(crate) fn value_work(&self, slot: Slot) -> usize {
        if slot.tag() != Some(NODE) { return 1; }
        let first = self.nodes[slot.payload() as usize].as_ref().expect("live node");
        match first {
            Node::Closure(closure) => return closure.total_work,
            Node::String(_) | Node::Symbol(_) | Node::Selector(_) | Node::Module(_)
            | Node::Function { .. } | Node::Handle { .. } => return first.work(),
            _ => {}
        }
        let mut work = 0usize;
        let mut pending = vec![slot];
        while let Some(slot) = pending.pop() {
            match slot.tag() {
                Some(INT64 | UINT64 | TASK | DURATION64) => work += 1,
                Some(NODE) => {
                    let node = self.nodes[slot.payload() as usize].as_ref().expect("live node");
                    if let Node::Closure(closure) = node {
                        work += closure.total_work;
                        continue;
                    }
                    work += node.work();
                    let mut push = |slot: &Slot| { if has_payload(*slot) { pending.push(*slot); } };
                    match node {
                        Node::Optional(value) | Node::Typed(_, value) => push(value),
                        Node::List(values) | Node::Tuple(values) => values.iter().for_each(&mut push),
                        Node::Map(fields) => fields.values().for_each(&mut push),
                        Node::Template { source, .. } => push(source),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        work
    }

    pub(crate) fn visit_objects(&self, slot: Slot, pending: &mut Vec<Slot>, visit: &mut (impl FnMut(crate::ObjectId) + ?Sized)) {
        if slot.tag() == Some(5) { visit(crate::ObjectId(slot.payload())); return; }
        if slot.tag() != Some(NODE) { return; }
        pending.push(slot);
        while let Some(slot) = pending.pop() {
            if slot.tag() == Some(5) { visit(crate::ObjectId(slot.payload())); continue; }
            if slot.tag() != Some(NODE) { continue; }
            match self.nodes[slot.payload() as usize].as_ref().expect("live node") {
                Node::Typed(_, value) | Node::Optional(value) => pending.push(*value),
                Node::List(values) | Node::Tuple(values) => pending.extend(values.iter().copied()),
                Node::Closure(closure) if closure.objects.is_none() => pending.extend(closure.captures.iter().copied()),
                Node::Template { captures, .. } => {
                    for value in captures.values() { visit_value_objects(value, visit); }
                }
                Node::Map(fields) => pending.extend(fields.values().copied()),
                _ => {}
            }
        }
    }

    // Field access must not unpack/repack every sibling in a record.
    pub(crate) fn member(&self, slot: Slot, name: &str) -> Result<Value, crate::VmError> {
        self.optional_member(slot, name)?
            .ok_or_else(|| crate::VmError::UnknownMember(name.to_owned()))
    }

    pub(crate) fn optional_member_bytes(&self, mut slot: Slot, name: &str) -> Result<Option<usize>, crate::VmError> {
        loop {
            match self.nodes.get(slot.payload() as usize).and_then(Option::as_ref).filter(|_| slot.tag() == Some(NODE)) {
                Some(Node::Typed(_, inner)) => slot = *inner,
                Some(Node::Map(fields)) => return Ok(fields.get(name).map(|slot| self.value_bytes(*slot))),
                _ => return Err(crate::VmError::TypeMismatch("member access expects an object")),
            }
        }
    }

    pub(crate) fn optional_member(&self, slot: Slot, name: &str) -> Result<Option<Value>, crate::VmError> {
        match self
            .nodes
            .get(slot.payload() as usize)
            .and_then(Option::as_ref)
            .filter(|_| slot.tag() == Some(NODE))
        {
            Some(Node::Typed(_, value)) => self.optional_member(*value, name),
            Some(Node::Map(fields)) => Ok(fields.get(name).map(|v| self.unpack(*v))),
            _ => Err(crate::VmError::TypeMismatch(
                "member access expects an object",
            )),
        }
    }

    pub(crate) fn set_member(
        &mut self,
        mut slot: Slot,
        name: &str,
        value: Value,
        budget: (usize, usize),
    ) -> Result<(), crate::VmError> {
        let mut depth = 0usize;
        let (index, previous) = loop {
            let node = self.nodes.get(slot.payload() as usize).and_then(Option::as_ref)
                .filter(|_| slot.tag() == Some(NODE));
            match node {
                Some(Node::Typed(_, inner)) => { slot = *inner; depth += 1; }
                Some(Node::Map(fields)) => match fields.get(name) {
                    Some(previous) => break (slot.payload() as usize, *previous),
                    None => { crate::objects::graph::discard(value); return Err(crate::VmError::UnknownMember(name.to_owned())); }
                },
                _ => { crate::objects::graph::discard(value); return Err(crate::VmError::TypeMismatch("member assignment expects an object")); }
            }
        };
        let admission = crate::objects::graph::admit_work_at_depth(&value, depth + 1).and_then(|work| {
            if self.live_work.saturating_sub(self.value_work(previous)).saturating_add(work.values) > budget.0
                || self.live_bytes.saturating_sub(self.value_bytes(previous)).saturating_add(work.bytes) > budget.1 {
                Err(crate::objects::graph::budget_error())
            } else { Ok(work.bytes) }
        });
        let bytes = match admission { Ok(bytes) => bytes, Err(error) => { crate::objects::graph::discard(value); return Err(error); } };
        self.total_allocated_bytes = self.total_allocated_bytes.saturating_add(bytes);
        // All fallible work is complete. Free the old subtree before packing,
        // so a same-size replacement at the admission ceiling can recover.
        self.release(previous);
        self.live_work -= usize::from(!has_payload(previous));
        self.live_bytes -= self.immediate_bytes(previous);
        let next = self.pack_inner(value);
        self.live_work += usize::from(!has_payload(next));
        self.live_bytes += self.immediate_bytes(next);
        let Some(Node::Map(fields)) = self.nodes[index].as_mut() else { unreachable!("validated map") };
        *Arc::make_mut(fields).get_mut(name).expect("validated member") = next;
        Ok(())
    }

    pub(crate) fn release(&mut self, slot: Slot) {
        if !has_payload(slot) { return; }
        if matches!(slot.tag(), Some(INT64 | UINT64 | TASK | DURATION64)) { self.live_work -= 1; self.free_numbers.push(slot.payload()); return; }
        // Fast path leaf nodes and closures with no payload captures without allocating `pending`.
        if slot.tag() == Some(NODE) {
            let idx = slot.payload() as usize;
            let is_leaf = matches!(
                self.nodes[idx].as_ref().expect("uniquely owned heap node"),
                Node::String(_)
                    | Node::Symbol(_)
                    | Node::Selector(_)
                    | Node::Module(_)
                    | Node::Function { .. }
                    | Node::Handle { .. }
            ) || matches!(
                self.nodes[idx].as_ref().expect("uniquely owned heap node"),
                Node::Closure(c) if !c.has_payload_captures
            );
            if is_leaf {
                let node = self.nodes[idx].take().expect("uniquely owned heap node");
                self.live_bytes -= node.bytes(self);
                self.live_work -= node.work();
                self.free_nodes.push(slot.payload());
                return;
            }
        }
        let mut pending = vec![slot];
        while let Some(slot) = pending.pop() {
            match slot.tag() {
                Some(INT64 | UINT64 | TASK | DURATION64) => { self.live_work -= 1; self.free_numbers.push(slot.payload()); }
                Some(NODE) => {
                    let node = self.nodes[slot.payload() as usize].take().expect("uniquely owned heap node");
                    let bytes = node.bytes(self);
                    self.live_bytes -= bytes;
                    self.live_work -= node.work();
                    self.free_nodes.push(slot.payload());
                    // A checkpoint may still own this payload. Enumerate borrowed
                    // children without cloning their maps, strings, or captures.
                    match &node {
                        Node::Optional(value) | Node::Typed(_, value) => pending.push(*value),
                        Node::Tuple(values) | Node::List(values) => pending.extend(values.iter().copied()),
                        Node::Closure(value) if value.has_payload_captures => {
                            pending.extend(value.captures.iter().copied().filter(|s| has_payload(*s)));
                        }
                        Node::Map(values) => pending.extend(values.values().copied()),
                        Node::Template { source, .. } => pending.push(*source),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn usage(&self) -> (usize, usize) {
        (
            self.nodes.len() - self.free_nodes.len(),
            self.numbers.len() - self.free_numbers.len(),
        )
    }
}

pub(crate) fn visit_value_objects(value: &Value, visit: &mut (impl FnMut(crate::ObjectId) + ?Sized)) {
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match value {
            Value::Object(id) => visit(*id),
            Value::Typed { value, .. } | Value::Optional(Some(value)) => pending.push(value),
            Value::List(values) | Value::Tuple(values) => pending.extend(values),
            Value::Map(values) => pending.extend(values.values()),
            Value::TextTemplate(template) => pending.extend(template.captures.values()),
            Value::Closure { captures, objects: None, .. } => pending.extend(captures),
            _ => {}
        }
    }
}

enum SlotMatchWork<'a> {
    Check(Slot, &'a ValueHeap, &'a crate::ScriptType, usize),
    All(Vec<(Slot, &'a ValueHeap, &'a crate::ScriptType)>, usize),
    AllResult(Vec<(Slot, &'a ValueHeap, &'a crate::ScriptType)>, usize),
    Union(Slot, &'a ValueHeap, &'a [crate::ScriptType], usize, usize),
    UnionResult(Slot, &'a ValueHeap, &'a [crate::ScriptType], usize, usize),
    Leave(crate::ObjectId),
}

#[inline]
fn live_node(heap: &ValueHeap, slot: Slot) -> Option<&Node> {
    (slot.tag() == Some(NODE)).then(|| {
        heap.nodes[slot.payload() as usize]
            .as_ref()
            .expect("live heap node")
    })
}

/// Zero-allocation, non-coercing runtime type predicate for `is` / `!is`.
/// Compile-time `validate_type_test` has already rejected erased container/callable
/// signatures unless uniquely determined by the top-level runtime tag.
pub(crate) fn slot_matches_type(
    slot: Slot,
    heap: &ValueHeap,
    target: &crate::ScriptType,
    objects: &crate::ObjectHeap,
    resolver: &crate::vm::CallableResolver<'_>,
) -> Result<bool, crate::VmError> {
    use crate::ScriptType as T;
    use crate::limits::{MAX_TYPE_WORK, MAX_VALUE_DEPTH};

    let mut pending = vec![SlotMatchWork::Check(slot, heap, target, 0)];
    let mut results = Vec::new();
    let mut visiting = std::collections::BTreeSet::new();
    let mut remaining = MAX_TYPE_WORK;

    while let Some(work) = pending.pop() {
        match work {
            SlotMatchWork::Leave(id) => {
                visiting.remove(&id);
            }
            SlotMatchWork::All(mut children, depth) => {
                if let Some((child_slot, child_heap, child_ty)) = children.pop() {
                    pending.push(SlotMatchWork::AllResult(children, depth));
                    pending.push(SlotMatchWork::Check(child_slot, child_heap, child_ty, depth));
                } else {
                    results.push(true);
                }
            }
            SlotMatchWork::AllResult(children, depth) => {
                if results.pop().expect("structural slot match result") {
                    pending.push(SlotMatchWork::All(children, depth));
                } else {
                    results.push(false);
                }
            }
            SlotMatchWork::Union(u_slot, u_heap, types, index, depth) => {
                if let Some(ty) = types.get(index) {
                    pending.push(SlotMatchWork::UnionResult(u_slot, u_heap, types, index, depth));
                    pending.push(SlotMatchWork::Check(u_slot, u_heap, ty, depth + 1));
                } else {
                    results.push(false);
                }
            }
            SlotMatchWork::UnionResult(u_slot, u_heap, types, index, depth) => {
                if results.pop().expect("union slot match result") {
                    results.push(true);
                } else {
                    pending.push(SlotMatchWork::Union(u_slot, u_heap, types, index + 1, depth));
                }
            }
            SlotMatchWork::Check(cur_slot, cur_heap, ty, depth) => {
                if depth > MAX_VALUE_DEPTH || remaining == 0 {
                    return Err(crate::objects::graph::budget_error());
                }
                remaining -= 1;

                // Tag 2 is `UNINITIALIZED` (`Slot::EMPTY`).
                if cur_slot.tag() == Some(2) {
                    results.push(false);
                    continue;
                }
                if *ty == T::Any {
                    results.push(true);
                    continue;
                }
                if *ty == T::Never {
                    results.push(false);
                    continue;
                }
                if matches!(ty, T::TypeParameter(_)) {
                    return Err(crate::VmError::CastFailed(
                        "type test target contains an unresolved generic parameter".into(),
                    ));
                }
                // Tag 5 is `OBJECT` (`Value::Object(ObjectId)`).
                if cur_slot.tag() == Some(5) {
                    let id = crate::ObjectId(cur_slot.payload());
                    if !visiting.insert(id) {
                        return Err(crate::VmError::CyclicHostValue);
                    }
                    let (obj_slot, obj_heap) = objects.slot_and_heap(id)?;
                    pending.push(SlotMatchWork::Leave(id));
                    pending.push(SlotMatchWork::Check(obj_slot, obj_heap, ty, depth));
                    continue;
                }
                if !matches!(ty, T::Optional(_))
                    && let Some(Node::Optional(inner_slot)) = live_node(cur_heap, cur_slot)
                {
                    pending.push(SlotMatchWork::Check(*inner_slot, cur_heap, ty, depth + 1));
                    continue;
                }

                match ty {
                    T::Optional(inner) => {
                        // Tag 1 is `NULL`, tag 6 is `NONE` (`Optional(None)`).
                        if matches!(cur_slot.tag(), Some(1 | 6)) {
                            results.push(true);
                        } else if let Some(Node::Optional(inner_slot)) =
                            live_node(cur_heap, cur_slot)
                        {
                            pending.push(SlotMatchWork::Check(
                                *inner_slot,
                                cur_heap,
                                inner,
                                depth + 1,
                            ));
                        } else {
                            pending.push(SlotMatchWork::Check(cur_slot, cur_heap, inner, depth + 1));
                        }
                    }
                    T::Union(arms) => {
                        pending.push(SlotMatchWork::Union(cur_slot, cur_heap, arms, 0, depth));
                    }
                    T::Float => results.push(cur_slot.tag().is_none()),
                    T::Unit => results.push(cur_slot.tag() == Some(0)),
                    T::Ellipsis => results.push(cur_slot.tag() == Some(3)),
                    T::Bool => results.push(cur_slot.tag() == Some(4)),
                    T::Int => results.push(matches!(cur_slot.tag(), Some(8 | INT64))),
                    T::UInt => results.push(matches!(cur_slot.tag(), Some(9 | UINT64))),
                    T::Task => results.push(cur_slot.tag() == Some(TASK)),
                    T::Duration => results.push(matches!(cur_slot.tag(), Some(17 | DURATION64))),
                    T::String => results.push(cur_heap.string(cur_slot).is_some()),
                    T::TextTemplate => results.push(
                        cur_heap.string(cur_slot).is_some()
                            || matches!(live_node(cur_heap, cur_slot), Some(Node::Template { .. })),
                    ),
                    T::Symbol => results.push(cur_heap.symbol_str(cur_slot).is_some()),
                    T::Selector => results.push(
                        cur_slot.tag() == Some(SELECTOR)
                            || matches!(live_node(cur_heap, cur_slot), Some(Node::Selector(_))),
                    ),
                    T::Module => results.push(
                        cur_slot.tag() == Some(MODULE)
                            || matches!(live_node(cur_heap, cur_slot), Some(Node::Module(_))),
                    ),
                    T::Function | T::Callable { .. } => {
                        let ok = match live_node(cur_heap, cur_slot) {
                            Some(Node::Function { module, symbol }) => resolver
                                .resolve(*module, crate::vm::CallableTarget::Function(*symbol))
                                .is_some_and(|actual| ty.accepts(&actual)),
                            Some(Node::Closure(closure)) => resolver
                                .resolve(
                                    closure.module,
                                    crate::vm::CallableTarget::Closure {
                                        region: closure.region,
                                        type_bindings: &closure.type_bindings,
                                    },
                                )
                                .is_some_and(|actual| ty.accepts(&actual)),
                            _ => false,
                        };
                        results.push(ok);
                    }
                    T::Tuple => results.push(matches!(
                        live_node(cur_heap, cur_slot),
                        Some(Node::Tuple(_))
                    )),
                    T::List(_) => results.push(matches!(
                        live_node(cur_heap, cur_slot),
                        Some(Node::List(_))
                    )),
                    T::Map(key, _) => results.push(
                        **key == T::String
                            && matches!(live_node(cur_heap, cur_slot), Some(Node::Map(_))),
                    ),
                    T::Named(expected) => results.push(match live_node(cur_heap, cur_slot) {
                        Some(Node::Typed(type_id, _)) => *type_id == *expected,
                        Some(Node::Handle { type_id, .. }) => *type_id == expected.0,
                        _ => false,
                    }),
                    T::Struct { name, .. } | T::Enum { name, .. } => {
                        results.push(matches!(
                            live_node(cur_heap, cur_slot),
                            Some(Node::Typed(type_id, _)) if *type_id == *name
                        ));
                    }
                    T::TupleOf(types) => {
                        let Some(Node::Tuple(items)) = live_node(cur_heap, cur_slot) else {
                            results.push(false);
                            continue;
                        };
                        if items.len() != types.len() {
                            results.push(false);
                            continue;
                        }
                        if items.len() > remaining {
                            return Err(crate::objects::graph::budget_error());
                        }
                        let mut children: Vec<(Slot, &ValueHeap, &T)> = items
                            .iter()
                            .copied()
                            .zip(types.iter())
                            .map(|(s, t)| (s, cur_heap, t))
                            .collect();
                        children.reverse();
                        pending.push(SlotMatchWork::All(children, depth + 1));
                    }
                    T::Record(fields) => {
                        let Some(Node::Map(entries)) = live_node(cur_heap, cur_slot) else {
                            results.push(false);
                            continue;
                        };
                        if entries.len() != fields.len()
                            || !fields.keys().all(|k| entries.contains_key(k.as_str()))
                        {
                            results.push(false);
                            continue;
                        }
                        if entries.len() > remaining {
                            return Err(crate::objects::graph::budget_error());
                        }
                        let mut children: Vec<(Slot, &ValueHeap, &T)> = entries
                            .iter()
                            .map(|(k, s)| (*s, cur_heap, &fields[&**k]))
                            .collect();
                        children.reverse();
                        pending.push(SlotMatchWork::All(children, depth + 1));
                    }
                    T::PartialRecord(fields) => {
                        let Some(Node::Map(entries)) = live_node(cur_heap, cur_slot) else {
                            results.push(false);
                            continue;
                        };
                        if !entries.keys().all(|k| fields.contains_key(&**k)) {
                            results.push(false);
                            continue;
                        }
                        if entries.len() > remaining {
                            return Err(crate::objects::graph::budget_error());
                        }
                        let mut children: Vec<(Slot, &ValueHeap, &T)> = entries
                            .iter()
                            .map(|(k, s)| (*s, cur_heap, &fields[&**k]))
                            .collect();
                        children.reverse();
                        pending.push(SlotMatchWork::All(children, depth + 1));
                    }
                    T::Any | T::Never | T::TypeParameter(_) => unreachable!(),
                }
            }
        }
    }
    Ok(results.pop().expect("slot_matches_type result"))
}

/// Zero-allocation runtime argument type check matching `vm::matching::argument_matches`
/// directly on compact `RegisterFrame` / `ObjectHeap` slots without unpacking closures.
pub(crate) fn slot_matches_argument<'a>(
    slot: Slot,
    heap: &'a ValueHeap,
    target: &'a crate::ScriptType,
    objects: &'a crate::ObjectHeap,
    resolver: &crate::vm::CallableResolver<'_>,
) -> Result<bool, crate::VmError> {
    use crate::ScriptType as T;
    use crate::limits::{MAX_TYPE_WORK, MAX_VALUE_DEPTH};

    // Fast path the most common flat parameter types without allocating work vectors.
    if slot.tag() == Some(2) {
        return Ok(false);
    }
    match target {
        T::Any | T::TypeParameter(_) => return Ok(true),
        T::Unit if slot.tag() == Some(0) => return Ok(true),
        T::Bool if slot.tag() == Some(4) => return Ok(true),
        T::Int if matches!(slot.tag(), Some(8 | INT64)) => return Ok(true),
        T::UInt if matches!(slot.tag(), Some(9 | UINT64)) => return Ok(true),
        T::Float if slot.tag().is_none() => return Ok(true),
        T::Duration if matches!(slot.tag(), Some(17 | DURATION64)) => return Ok(true),
        T::String if heap.string(slot).is_some() => return Ok(true),
        T::TextTemplate
            if heap.string(slot).is_some()
                || matches!(live_node(heap, slot), Some(Node::Template { .. })) =>
        {
            return Ok(true);
        }
        T::Named(_)
            if matches!(
                live_node(heap, slot),
                Some(Node::Handle { .. } | Node::Typed(_, _))
            ) =>
        {
            return Ok(true);
        }
        T::Function | T::Callable { .. } => {
            if let Some(node) = live_node(heap, slot) {
                match node {
                    Node::Function { module, symbol } => {
                        return Ok(if resolver.has_context() {
                            resolver
                                .resolve(*module, crate::vm::CallableTarget::Function(*symbol))
                                .is_some_and(|actual| target.accepts(&actual))
                        } else {
                            matches!(target, T::Function)
                                || matches!(target, T::Callable { contexts, .. } if contexts.is_empty())
                        });
                    }
                    Node::Closure(closure) => {
                        return Ok(if resolver.has_context() {
                            resolver
                                .resolve(
                                    closure.module,
                                    crate::vm::CallableTarget::Closure {
                                        region: closure.region,
                                        type_bindings: &closure.type_bindings,
                                    },
                                )
                                .is_some_and(|actual| target.accepts(&actual))
                        } else {
                            matches!(target, T::Function)
                                || matches!(target, T::Callable { contexts, .. } if contexts.is_empty())
                        });
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }

    let mut pending = vec![SlotMatchWork::Check(slot, heap, target, 0)];
    let mut results = Vec::new();
    let mut visiting = std::collections::BTreeSet::new();
    let mut remaining = MAX_TYPE_WORK;

    while let Some(work) = pending.pop() {
        match work {
            SlotMatchWork::Leave(id) => {
                visiting.remove(&id);
            }
            SlotMatchWork::All(mut children, depth) => {
                if let Some((child_slot, child_heap, child_ty)) = children.pop() {
                    pending.push(SlotMatchWork::AllResult(children, depth));
                    pending.push(SlotMatchWork::Check(child_slot, child_heap, child_ty, depth));
                } else {
                    results.push(true);
                }
            }
            SlotMatchWork::AllResult(children, depth) => {
                if results.pop().expect("structural argument match result") {
                    pending.push(SlotMatchWork::All(children, depth));
                } else {
                    results.push(false);
                }
            }
            SlotMatchWork::Union(u_slot, u_heap, types, index, depth) => {
                if let Some(ty) = types.get(index) {
                    pending.push(SlotMatchWork::UnionResult(u_slot, u_heap, types, index, depth));
                    pending.push(SlotMatchWork::Check(u_slot, u_heap, ty, depth + 1));
                } else {
                    results.push(false);
                }
            }
            SlotMatchWork::UnionResult(u_slot, u_heap, types, index, depth) => {
                if results.pop().expect("union argument match result") {
                    results.push(true);
                } else {
                    pending.push(SlotMatchWork::Union(u_slot, u_heap, types, index + 1, depth));
                }
            }
            SlotMatchWork::Check(cur_slot, cur_heap, ty, depth) => {
                if depth > MAX_VALUE_DEPTH || remaining == 0 {
                    return Err(crate::objects::graph::budget_error());
                }
                remaining -= 1;
                if matches!(ty, T::Any | T::TypeParameter(_)) {
                    results.push(cur_slot.tag() != Some(2));
                    continue;
                }
                if cur_slot.tag() == Some(2) {
                    results.push(false);
                    continue;
                }
                if cur_slot.tag() == Some(5) {
                    let id = crate::ObjectId(cur_slot.payload());
                    if !visiting.insert(id) {
                        return Err(crate::VmError::CyclicHostValue);
                    }
                    let (obj_slot, obj_heap) = objects.slot_and_heap(id)?;
                    pending.push(SlotMatchWork::Leave(id));
                    pending.push(SlotMatchWork::Check(obj_slot, obj_heap, ty, depth));
                    continue;
                }
                let chase_object_to_map = |mut s: Slot,
                                           mut h: &'a ValueHeap,
                                           rem: &mut usize|
                 -> Result<Option<(&'a IndexMap<FieldName, Slot>, &'a ValueHeap)>, crate::VmError> {
                    let mut seen = std::collections::BTreeSet::new();
                    while s.tag() == Some(5) {
                        *rem = rem
                            .checked_sub(1)
                            .ok_or_else(crate::objects::graph::budget_error)?;
                        let id = crate::ObjectId(s.payload());
                        if !seen.insert(id) {
                            return Err(crate::VmError::CyclicHostValue);
                        }
                        let (next_slot, next_heap) = objects.slot_and_heap(id)?;
                        s = next_slot;
                        h = next_heap;
                    }
                    match live_node(h, s) {
                        Some(Node::Map(entries)) => Ok(Some((entries.as_ref(), h))),
                        _ => Ok(None),
                    }
                };
                match ty {
                    T::Unit => results.push(cur_slot.tag() == Some(0)),
                    T::Ellipsis => results.push(cur_slot.tag() == Some(3)),
                    T::Bool => results.push(cur_slot.tag() == Some(4)),
                    T::Float => results.push(cur_slot.tag().is_none()),
                    T::Int => results.push(matches!(cur_slot.tag(), Some(8 | INT64))),
                    T::UInt => results.push(matches!(cur_slot.tag(), Some(9 | UINT64))),
                    T::Task => results.push(cur_slot.tag() == Some(TASK)),
                    T::Duration => results.push(matches!(cur_slot.tag(), Some(17 | DURATION64))),
                    T::String => results.push(cur_heap.string(cur_slot).is_some()),
                    T::TextTemplate => results.push(
                        cur_heap.string(cur_slot).is_some()
                            || matches!(live_node(cur_heap, cur_slot), Some(Node::Template { .. })),
                    ),
                    T::Symbol => results.push(cur_heap.symbol_str(cur_slot).is_some()),
                    T::Selector => results.push(
                        cur_slot.tag() == Some(SELECTOR)
                            || matches!(live_node(cur_heap, cur_slot), Some(Node::Selector(_))),
                    ),
                    T::Module => results.push(
                        cur_slot.tag() == Some(MODULE)
                            || matches!(live_node(cur_heap, cur_slot), Some(Node::Module(_))),
                    ),
                    T::Tuple => results.push(matches!(
                        live_node(cur_heap, cur_slot),
                        Some(Node::Tuple(_))
                    )),
                    T::Named(_) => results.push(matches!(
                        live_node(cur_heap, cur_slot),
                        Some(Node::Handle { .. } | Node::Typed(_, _))
                    )),
                    T::Function | T::Callable { .. } => {
                        let ok = match live_node(cur_heap, cur_slot) {
                            Some(Node::Function { module, symbol }) => {
                                if resolver.has_context() {
                                    resolver
                                        .resolve(*module, crate::vm::CallableTarget::Function(*symbol))
                                        .is_some_and(|actual| ty.accepts(&actual))
                                } else {
                                    matches!(ty, T::Function)
                                        || matches!(ty, T::Callable { contexts, .. } if contexts.is_empty())
                                }
                            }
                            Some(Node::Closure(closure)) => {
                                if resolver.has_context() {
                                    resolver
                                        .resolve(
                                            closure.module,
                                            crate::vm::CallableTarget::Closure {
                                                region: closure.region,
                                                type_bindings: &closure.type_bindings,
                                            },
                                        )
                                        .is_some_and(|actual| ty.accepts(&actual))
                                } else {
                                    matches!(ty, T::Function)
                                        || matches!(ty, T::Callable { contexts, .. } if contexts.is_empty())
                                }
                            }
                            _ => false,
                        };
                        results.push(ok);
                    }
                    T::Optional(inner) => {
                        if matches!(cur_slot.tag(), Some(1 | 6)) {
                            results.push(true);
                        } else if let Some(Node::Optional(inner_slot)) =
                            live_node(cur_heap, cur_slot)
                        {
                            pending.push(SlotMatchWork::Check(
                                *inner_slot,
                                cur_heap,
                                inner,
                                depth + 1,
                            ));
                        } else {
                            pending.push(SlotMatchWork::Check(cur_slot, cur_heap, inner, depth + 1));
                        }
                    }
                    T::Union(arms) => {
                        pending.push(SlotMatchWork::Union(cur_slot, cur_heap, arms, 0, depth));
                    }
                    T::TupleOf(types) => {
                        let Some(Node::Tuple(items)) = live_node(cur_heap, cur_slot) else {
                            results.push(false);
                            continue;
                        };
                        if items.len() != types.len() {
                            results.push(false);
                            continue;
                        }
                        if items.len() > remaining {
                            return Err(crate::objects::graph::budget_error());
                        }
                        let mut children: Vec<(Slot, &ValueHeap, &T)> = items
                            .iter()
                            .copied()
                            .zip(types.iter())
                            .map(|(s, t)| (s, cur_heap, t))
                            .collect();
                        children.reverse();
                        pending.push(SlotMatchWork::All(children, depth + 1));
                    }
                    T::List(element) => {
                        let Some(Node::List(items)) = live_node(cur_heap, cur_slot) else {
                            results.push(false);
                            continue;
                        };
                        if items.len() > remaining {
                            return Err(crate::objects::graph::budget_error());
                        }
                        let mut children: Vec<(Slot, &ValueHeap, &T)> = items
                            .iter()
                            .copied()
                            .map(|s| (s, cur_heap, element.as_ref()))
                            .collect();
                        children.reverse();
                        pending.push(SlotMatchWork::All(children, depth + 1));
                    }
                    T::Record(fields) => {
                        let map = match live_node(cur_heap, cur_slot) {
                            Some(Node::Map(entries)) => Some((entries.as_ref(), cur_heap)),
                            Some(Node::Typed(_, inner)) => {
                                chase_object_to_map(*inner, cur_heap, &mut remaining)?
                            }
                            _ => None,
                        };
                        let Some((entries, entry_heap)) = map else {
                            results.push(false);
                            continue;
                        };
                        if entries.len() != fields.len()
                            || !entries.keys().all(|k| fields.contains_key(&**k))
                        {
                            results.push(false);
                            continue;
                        }
                        if entries.len() > remaining {
                            return Err(crate::objects::graph::budget_error());
                        }
                        let mut children: Vec<(Slot, &ValueHeap, &T)> = entries
                            .iter()
                            .map(|(k, s)| (*s, entry_heap, &fields[&**k]))
                            .collect();
                        children.reverse();
                        pending.push(SlotMatchWork::All(children, depth + 1));
                    }
                    T::PartialRecord(fields) => {
                        let map = match live_node(cur_heap, cur_slot) {
                            Some(Node::Map(entries)) => Some((entries.as_ref(), cur_heap)),
                            Some(Node::Typed(_, inner)) => {
                                chase_object_to_map(*inner, cur_heap, &mut remaining)?
                            }
                            _ => None,
                        };
                        let Some((entries, entry_heap)) = map else {
                            results.push(false);
                            continue;
                        };
                        if !entries.keys().all(|k| fields.contains_key(&**k)) {
                            results.push(false);
                            continue;
                        }
                        if entries.len() > remaining {
                            return Err(crate::objects::graph::budget_error());
                        }
                        let mut children: Vec<(Slot, &ValueHeap, &T)> = entries
                            .iter()
                            .map(|(k, s)| (*s, entry_heap, &fields[&**k]))
                            .collect();
                        children.reverse();
                        pending.push(SlotMatchWork::All(children, depth + 1));
                    }
                    T::Map(key, element) if **key == T::String => {
                        let Some(Node::Map(entries)) = live_node(cur_heap, cur_slot) else {
                            results.push(false);
                            continue;
                        };
                        if entries.len() > remaining {
                            return Err(crate::objects::graph::budget_error());
                        }
                        let mut children: Vec<(Slot, &ValueHeap, &T)> = entries
                            .values()
                            .copied()
                            .map(|s| (s, cur_heap, element.as_ref()))
                            .collect();
                        children.reverse();
                        pending.push(SlotMatchWork::All(children, depth + 1));
                    }
                    T::Enum { name, variants, .. } => {
                        let Some(Node::Typed(type_id, payload)) = live_node(cur_heap, cur_slot)
                        else {
                            results.push(false);
                            continue;
                        };
                        if type_id != name {
                            results.push(false);
                            continue;
                        }
                        let Some(Node::Tuple(fields)) = live_node(cur_heap, *payload) else {
                            results.push(false);
                            continue;
                        };
                        let Some(first) = fields.first() else {
                            results.push(false);
                            continue;
                        };
                        let Some(tag) = cur_heap.symbol_str(*first) else {
                            results.push(false);
                            continue;
                        };
                        let Some(types) = variants.get(tag) else {
                            results.push(false);
                            continue;
                        };
                        if types.len().checked_add(1) != Some(fields.len()) {
                            results.push(false);
                            continue;
                        }
                        if types.len() > remaining {
                            return Err(crate::objects::graph::budget_error());
                        }
                        let mut children: Vec<(Slot, &ValueHeap, &T)> = fields[1..]
                            .iter()
                            .copied()
                            .zip(types.iter())
                            .map(|(s, t)| (s, cur_heap, t))
                            .collect();
                        children.reverse();
                        pending.push(SlotMatchWork::All(children, depth + 1));
                    }
                    T::Struct { name, fields, .. } => {
                        let Some(Node::Typed(type_id, inner)) = live_node(cur_heap, cur_slot)
                        else {
                            results.push(false);
                            continue;
                        };
                        if type_id != name {
                            results.push(false);
                            continue;
                        }
                        let Some((entries, entry_heap)) =
                            chase_object_to_map(*inner, cur_heap, &mut remaining)?
                        else {
                            results.push(false);
                            continue;
                        };
                        if entries.len() != fields.len()
                            || !entries.keys().all(|k| fields.contains_key(&**k))
                        {
                            results.push(false);
                            continue;
                        }
                        if entries.len() > remaining {
                            return Err(crate::objects::graph::budget_error());
                        }
                        let mut children: Vec<(Slot, &ValueHeap, &T)> = entries
                            .iter()
                            .map(|(k, s)| (*s, entry_heap, &fields[&**k]))
                            .collect();
                        children.reverse();
                        pending.push(SlotMatchWork::All(children, depth + 1));
                    }
                    _ => results.push(false),
                }
            }
        }
    }
    Ok(results.pop().expect("argument match result"))
}
