//! The logical Value budget is checked before serde descends into children.
//! A wire-format depth ceiling alone cannot account for enum/heap envelopes.
use super::Value;
use crate::{
    ScriptType, SymbolId,
    limits::{MAX_GRAPH_VALUES, MAX_VALUE_DEPTH},
};
use serde::{Deserialize, Deserializer, Serialize, Serializer, ser::SerializeStructVariant};
use std::cell::Cell;
#[cfg(test)]
use std::collections::BTreeMap;

mod decode;

#[derive(Clone, Copy)]
struct SerdeBudget {
    depth: usize,
    remaining: usize,
}
thread_local! {
    static DECODE_BUDGET: Cell<SerdeBudget> = const { Cell::new(SerdeBudget { depth: 0, remaining: MAX_GRAPH_VALUES }) };
    static ENCODE_BUDGET: Cell<SerdeBudget> = const { Cell::new(SerdeBudget { depth: 0, remaining: MAX_GRAPH_VALUES }) };
}
struct ValueSerdeGuard {
    encode: bool,
}
impl ValueSerdeGuard {
    fn enter(encode: bool) -> Result<Self, &'static str> {
        let budget = if encode {
            &ENCODE_BUDGET
        } else {
            &DECODE_BUDGET
        };
        budget.with(|budget| {
            let mut current = budget.get();
            if current.depth == 0 {
                current.remaining = MAX_GRAPH_VALUES;
            }
            if current.depth > MAX_VALUE_DEPTH || current.remaining == 0 {
                return Err("value serde exceeds the nesting or work budget");
            }
            current.depth += 1;
            current.remaining -= 1;
            budget.set(current);
            Ok(Self { encode })
        })
    }
}
impl Drop for ValueSerdeGuard {
    fn drop(&mut self) {
        let budget = if self.encode {
            &ENCODE_BUDGET
        } else {
            &DECODE_BUDGET
        };
        budget.with(|budget| {
            let mut current = budget.get();
            current.depth -= 1;
            budget.set(current);
        });
    }
}

impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let _guard =
            ValueSerdeGuard::enter(false).map_err(<D::Error as serde::de::Error>::custom)?;
        let _semantic_scope = crate::limits::semantic_value_scope();
        decode::deserialize(deserializer)
    }
}

impl Serialize for Value {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let _guard =
            ValueSerdeGuard::enter(true).map_err(<S::Error as serde::ser::Error>::custom)?;
        let _semantic_scope = crate::limits::semantic_value_scope();
        match self {
            Value::Object(value) => serialize_newtype(serializer, 0, "Object", value),
            Value::Unit | Value::Null | Value::Uninitialized | Value::Ellipsis => {
                let (index, name) = match self {
                    Value::Unit => (1, "Unit"),
                    Value::Null => (3, "Null"),
                    Value::Uninitialized => (4, "Uninitialized"),
                    _ => (5, "Ellipsis"),
                };
                serialize_unit(serializer, index, name)
            }
            Value::Optional(value) => serialize_newtype(serializer, 2, "Optional", value),
            Value::Bool(value) => serialize_newtype(serializer, 6, "Bool", value),
            Value::Int(value) => serialize_newtype(serializer, 7, "Int", value),
            Value::UInt(value) | Value::Task(value) => {
                let (index, name) = if matches!(self, Value::UInt(_)) {
                    (8, "UInt")
                } else {
                    (20, "Task")
                };
                serialize_newtype(serializer, index, name, value)
            }
            Value::Number(value) | Value::Percent(value) => {
                let (index, name) = if matches!(self, Value::Number(_)) {
                    (9, "Number")
                } else {
                    (10, "Percent")
                };
                serialize_newtype(serializer, index, name, value)
            }
            Value::Duration(value) => serialize_newtype(serializer, 11, "Duration", value),
            Value::String(value)
            | Value::Symbol(value)
            | Value::Selector(value)
            | Value::Module(value) => {
                let (index, name) = match self {
                    Value::String(_) => (12, "String"),
                    Value::Symbol(_) => (14, "Symbol"),
                    Value::Selector(_) => (15, "Selector"),
                    _ => (24, "Module"),
                };
                serialize_newtype(serializer, index, name, value)
            }
            Value::TextTemplate(value) => serialize_newtype(serializer, 13, "TextTemplate", value),
            Value::Function { module, symbol } => serialize_function(serializer, module, symbol),
            Value::Closure {
                type_bindings,
                objects,
                module,
                region,
                captures,
            } => serialize_closure(serializer, type_bindings, objects, module, region, captures),
            Value::Typed { type_id, value } => serialize_typed(serializer, type_id, value),
            Value::Handle { type_id, id } => serialize_handle(serializer, type_id, id),
            Value::Tuple(value) | Value::List(value) => {
                let (index, name) = if matches!(self, Value::Tuple(_)) {
                    (21, "Tuple")
                } else {
                    (22, "List")
                };
                serialize_newtype(serializer, index, name, value)
            }
            Value::Map(value) => serialize_newtype(serializer, 23, "Map", value),
        }
    }
}

// Keep serializer states in non-inlined helpers: recursive children must retain
// only their active variant's state, not stack slots for every dispatch arm.
// This holds for generic serializers and unoptimized builds as well.
#[inline(never)]
fn serialize_unit<S: Serializer>(
    serializer: S,
    index: u32,
    name: &'static str,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_unit_variant("Value", index, name)
}

#[inline(never)]
fn serialize_newtype<S: Serializer, T: Serialize + ?Sized>(
    serializer: S,
    index: u32,
    name: &'static str,
    value: &T,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_newtype_variant("Value", index, name, value)
}

#[inline(never)]
fn serialize_function<S: Serializer>(
    serializer: S,
    module: &Option<u32>,
    symbol: &SymbolId,
) -> Result<S::Ok, S::Error> {
    let mut state = serializer.serialize_struct_variant("Value", 16, "Function", 2)?;
    state.serialize_field("module", module)?;
    state.serialize_field("symbol", symbol)?;
    state.end()
}

#[inline(never)]
fn serialize_closure<S: Serializer>(
    serializer: S,
    type_bindings: &Vec<(SymbolId, ScriptType)>,
    objects: &Option<Box<crate::ObjectHeap>>,
    module: &Option<u32>,
    region: &u32,
    captures: &Vec<Value>,
) -> Result<S::Ok, S::Error> {
    let mut state = serializer.serialize_struct_variant("Value", 17, "Closure", 5)?;
    state.serialize_field("type_bindings", type_bindings)?;
    state.serialize_field("objects", objects)?;
    state.serialize_field("module", module)?;
    state.serialize_field("region", region)?;
    state.serialize_field("captures", captures)?;
    state.end()
}

#[inline(never)]
fn serialize_typed<S: Serializer>(
    serializer: S,
    type_id: &SymbolId,
    value: &Box<Value>,
) -> Result<S::Ok, S::Error> {
    let mut state = serializer.serialize_struct_variant("Value", 18, "Typed", 2)?;
    state.serialize_field("type_id", type_id)?;
    state.serialize_field("value", value)?;
    state.end()
}

#[inline(never)]
fn serialize_handle<S: Serializer>(
    serializer: S,
    type_id: &u32,
    id: &u64,
) -> Result<S::Ok, S::Error> {
    let mut state = serializer.serialize_struct_variant("Value", 19, "Handle", 2)?;
    state.serialize_field("type_id", type_id)?;
    state.serialize_field("id", id)?;
    state.end()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logical_decode_depth_rejects_before_building_an_oversized_owned_tree_and_resets() {
        let mut value = Value::Int(7);
        for _ in 0..MAX_VALUE_DEPTH {
            value = Value::Optional(Some(Box::new(value)));
        }
        let bytes = crate::bhson::to_vec(&value).unwrap();
        assert_eq!(crate::bhson::from_slice::<Value>(&bytes).unwrap(), value);
        let too_deep = Value::Optional(Some(Box::new(value)));
        assert!(crate::bhson::to_vec(&too_deep).is_err());
        let wire = format!(
            "{}{{\"Int\":7}}{}",
            "{\"Optional\":".repeat(MAX_VALUE_DEPTH + 1),
            "}".repeat(MAX_VALUE_DEPTH + 1)
        );
        assert!(crate::hson::from_str::<Value>(&wire).is_err());
        assert_eq!(
            crate::bhson::from_slice::<Value>(&crate::bhson::to_vec(&Value::Int(19)).unwrap())
                .unwrap(),
            Value::Int(19)
        );
    }

    #[test]
    fn portable_heap_and_enum_envelopes_roundtrip_at_both_logical_boundaries() {
        let mut ty = ScriptType::Int;
        for _ in 0..crate::limits::MAX_SYNTAX_DEPTH {
            ty = ScriptType::Enum {
                name: SymbolId(0),
                arguments: vec![],
                variants: BTreeMap::from([("V".into(), vec![ty])]),
            };
        }
        let mut value = Value::Closure {
            type_bindings: vec![(SymbolId(0), ty)],
            module: None,
            region: 0,
            objects: None,
            captures: vec![],
        };
        for _ in 0..MAX_VALUE_DEPTH {
            let mut heap = crate::ObjectHeap::default();
            let reference = heap.allocate(value).unwrap();
            value = Value::Closure {
                type_bindings: vec![],
                module: None,
                region: 0,
                objects: Some(Box::new(heap)),
                captures: vec![reference],
            };
        }
        let bytes = crate::bhson::to_vec(&value).unwrap();
        assert!(value.admitted_bytes().is_ok());
        let mut heap = crate::ObjectHeap::default();
        let reference = heap.allocate(value).unwrap();
        heap.validate_roots([&reference]).unwrap();
        assert!(heap.export(&reference).is_ok());
        let too_deep = Value::Closure {
            type_bindings: vec![],
            module: None,
            region: 0,
            objects: Some(Box::new(heap)),
            captures: vec![reference],
        };
        assert!(too_deep.admitted_bytes().is_err());
        assert!(crate::bhson::to_vec(&too_deep).is_err());
        let mut outer = crate::ObjectHeap::default();
        assert!(outer.export(&too_deep).is_err());
        assert!(outer.allocate(too_deep).is_err());
        let mut restored: Value = crate::bhson::from_slice(&bytes).unwrap();
        for _ in 0..MAX_VALUE_DEPTH {
            let Value::Closure {
                objects: Some(heap),
                captures,
                ..
            } = restored
            else {
                panic!("portable closure")
            };
            let Value::Object(id) = captures[0] else {
                panic!("capture identity")
            };
            restored = heap.get(id).unwrap();
        }
        let Value::Closure {
            mut type_bindings, ..
        } = restored
        else {
            panic!("typed closure")
        };
        let mut ty = type_bindings.pop().unwrap().1;
        for _ in 0..crate::limits::MAX_SYNTAX_DEPTH {
            let ScriptType::Enum { variants, .. } = ty else {
                panic!("enum type")
            };
            ty = variants
                .into_values()
                .next()
                .unwrap()
                .into_iter()
                .next()
                .unwrap();
        }
        assert_eq!(ty, ScriptType::Int);
    }
}
