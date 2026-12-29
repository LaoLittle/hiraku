use super::{CallableResolver, CallableTarget, Value, VmError};
use crate::{ScriptType as T, limits::{MAX_TYPE_WORK, MAX_VALUE_DEPTH}};
use std::collections::BTreeSet;

enum Work<'a> {
    Check(Value, &'a T, usize),
    All(Vec<(Value, &'a T)>, usize),
    AllResult(Vec<(Value, &'a T)>, usize),
    Union(Value, &'a [T], usize, usize),
    UnionResult(Value, &'a [T], usize, usize),
    Leave(crate::ObjectId),
}

pub(super) fn argument_matches(
    value: &Value,
    ty: &T,
    heap: &crate::ObjectHeap,
    resolver: &CallableResolver<'_>,
) -> Result<bool, VmError> {
    crate::objects::graph::admit(value)?;
    let mut pending = vec![Work::Check(value.clone(), ty, 0)];
    let mut results = Vec::new();
    let mut visiting = BTreeSet::new();
    let mut remaining = MAX_TYPE_WORK;
    while let Some(work) = pending.pop() {
        match work {
            Work::Leave(id) => { visiting.remove(&id); }
            Work::All(mut children, depth) => {
                if let Some((value, ty)) = children.pop() {
                    pending.push(Work::AllResult(children, depth));
                    pending.push(Work::Check(value, ty, depth));
                } else { results.push(true); }
            }
            Work::AllResult(children, depth) => {
                if results.pop().expect("structural result") { pending.push(Work::All(children, depth)); }
                else { results.push(false); }
            }
            Work::Union(value, types, index, depth) => {
                if let Some(ty) = types.get(index) {
                    pending.push(Work::UnionResult(value.clone(), types, index, depth));
                    pending.push(Work::Check(value, ty, depth + 1));
                } else { results.push(false); }
            }
            Work::UnionResult(value, types, index, depth) => {
                if results.pop().expect("union result") { results.push(true); }
                else { pending.push(Work::Union(value, types, index + 1, depth)); }
            }
            Work::Check(value, ty, depth) => {
                if depth > MAX_VALUE_DEPTH || remaining == 0 { return Err(crate::objects::graph::budget_error()); }
                remaining -= 1;
                if matches!(ty, T::Any | T::TypeParameter(_)) {
                    results.push(!matches!(value, Value::Uninitialized));
                    continue;
                }
                if let Value::Object(id) = value {
                    if !visiting.insert(id) { return Err(VmError::CyclicHostValue); }
                    pending.push(Work::Leave(id));
                    pending.push(Work::Check(heap.get(id)?, ty, depth));
                    continue;
                }
                let children: Vec<(Value, &T)> = match (ty, value) {
                    (T::Unit, Value::Unit) | (T::Ellipsis, Value::Ellipsis) | (T::Bool, Value::Bool(_))
                    | (T::Float, Value::Number(_)) | (T::Duration, Value::Duration(_))
                    | (T::String, Value::String(_)) | (T::TextTemplate, Value::TextTemplate(_) | Value::String(_))
                    | (T::Symbol, Value::Symbol(_)) | (T::Selector, Value::Selector(_)) | (T::Module, Value::Module(_)) | (T::Task, Value::Task(_))
                    | (T::Tuple, Value::Tuple(_)) | (T::Int, Value::Int(_)) | (T::UInt, Value::UInt(_))
                    | (T::Optional(_), Value::Optional(None) | Value::Null)
                    | (T::Named(_), Value::Handle { .. } | Value::Typed { .. }) => { results.push(true); continue; }
                    (T::Function | T::Callable { .. }, Value::Function { module, symbol }) => {
                        let ok = if resolver.has_context() {
                            resolver
                                .resolve(module, CallableTarget::Function(symbol))
                                .is_some_and(|actual| ty.accepts(&actual))
                        } else {
                            matches!(ty, T::Function)
                                || matches!(ty, T::Callable { contexts, .. } if contexts.is_empty())
                        };
                        results.push(ok);
                        continue;
                    }
                    (
                        T::Function | T::Callable { .. },
                        Value::Closure {
                            module,
                            region,
                            type_bindings,
                            ..
                        },
                    ) => {
                        let ok = if resolver.has_context() {
                            resolver
                                .resolve(
                                    module,
                                    CallableTarget::Closure {
                                        region,
                                        type_bindings: &type_bindings,
                                    },
                                )
                                .is_some_and(|actual| ty.accepts(&actual))
                        } else {
                            matches!(ty, T::Function)
                                || matches!(ty, T::Callable { contexts, .. } if contexts.is_empty())
                        };
                        results.push(ok);
                        continue;
                    }
                    (T::Optional(inner), Value::Optional(Some(value))) => vec![(*value, inner)],
                    (T::Optional(inner), value) => vec![(value, inner)],
                    (T::TupleOf(types), Value::Tuple(values)) if types.len() == values.len() => values.into_iter().zip(types).collect(),
                    (T::List(element), Value::List(values)) => values.into_iter().map(|value| (value, element.as_ref())).collect(),
                    (T::Record(fields), Value::Map(values)) if fields.len() == values.len() && values.keys().all(|name| fields.contains_key(name)) =>
                        values.into_iter().map(|(name, value)| (value, &fields[&name])).collect(),
                    (T::Record(fields), Value::Typed { value, .. }) => {
                        let mut value = *value;
                        let mut seen = BTreeSet::new();
                        while let Value::Object(id) = value {
                            remaining = remaining.checked_sub(1).ok_or_else(crate::objects::graph::budget_error)?;
                            if !seen.insert(id) { return Err(VmError::CyclicHostValue); }
                            value = heap.get(id)?;
                        }
                        let Value::Map(values) = value else { results.push(false); continue; };
                        if fields.len() != values.len() || !values.keys().all(|name| fields.contains_key(name)) { results.push(false); continue; }
                        values.into_iter().map(|(name, value)| (value, &fields[&name])).collect()
                    }
                    (T::PartialRecord(fields), Value::Map(values)) if values.keys().all(|name| fields.contains_key(name)) =>
                        values.into_iter().map(|(name, value)| (value, &fields[&name])).collect(),
                    (T::PartialRecord(fields), Value::Typed { value, .. }) => {
                        let mut value = *value;
                        let mut seen = BTreeSet::new();
                        while let Value::Object(id) = value {
                            remaining = remaining.checked_sub(1).ok_or_else(crate::objects::graph::budget_error)?;
                            if !seen.insert(id) { return Err(VmError::CyclicHostValue); }
                            value = heap.get(id)?;
                        }
                        let Value::Map(values) = value else { results.push(false); continue; };
                        if !values.keys().all(|name| fields.contains_key(name)) { results.push(false); continue; }
                        values.into_iter().map(|(name, value)| (value, &fields[&name])).collect()
                    }
                    (T::Map(key, element), Value::Map(values)) if **key == T::String =>
                        values.into_values().map(|value| (value, element.as_ref())).collect(),
                    (T::Union(types), value) => { pending.push(Work::Union(value, types, 0, depth)); continue; }
                    (T::Enum { name, variants, .. }, Value::Typed { type_id, value }) if *name == type_id => {
                        let Value::Tuple(mut fields) = *value else { results.push(false); continue; };
                        let Some(Value::Symbol(tag)) = fields.first() else { results.push(false); continue; };
                        let Some(types) = variants.get(tag) else { results.push(false); continue; };
                        if types.len().checked_add(1) != Some(fields.len()) { results.push(false); continue; }
                        fields.remove(0);
                        fields.into_iter().zip(types).collect()
                    }
                    (T::Struct { name, fields, .. }, Value::Typed { type_id, value }) if *name == type_id => {
                        // Reuse the structural case without constructing/cloning a type.
                        let mut value = *value;
                        let mut seen = BTreeSet::new();
                        while let Value::Object(id) = value {
                            remaining = remaining.checked_sub(1).ok_or_else(crate::objects::graph::budget_error)?;
                            if !seen.insert(id) { return Err(VmError::CyclicHostValue); }
                            value = heap.get(id)?;
                        }
                        let Value::Map(values) = value else { results.push(false); continue; };
                        if fields.len() != values.len() || !values.keys().all(|name| fields.contains_key(name)) { results.push(false); continue; }
                        values.into_iter().map(|(name, value)| (value, &fields[&name])).collect()
                    }
                    _ => { results.push(false); continue; }
                };
                if children.len() > remaining { return Err(crate::objects::graph::budget_error()); }
                let mut children = children;
                children.reverse();
                pending.push(Work::All(children, depth + 1));
            }
        }
    }
    Ok(results.pop().expect("boundary result"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computed_string_is_a_template_but_lazy_templates_are_not_strings() {
        let heap = crate::ObjectHeap::default();
        let resolver = CallableResolver::none();
        let computed = Value::String("#text(\"　森\")".into());
        assert!(argument_matches(&computed, &T::TextTemplate, &heap, &resolver).unwrap());
        let lazy = Value::TextTemplate("${name}".into());
        assert!(!argument_matches(&lazy, &T::String, &heap, &resolver).unwrap());
    }

    #[test]
    fn object_chasing_is_bounded_without_rejecting_long_acyclic_arguments() {
        let mut heap = crate::ObjectHeap::default();
        let resolver = CallableResolver::none();
        let first = heap.allocate(Value::Int(7)).unwrap();
        let mut tail = first.clone();
        for _ in 0..4096 { tail = heap.allocate(tail).unwrap(); }
        assert!(argument_matches(&tail, &T::Int, &heap, &resolver).unwrap());
        let Value::Object(id) = first else { panic!("object") };
        heap.replace(id, tail.clone()).unwrap();
        assert_eq!(argument_matches(&tail, &T::Int, &heap, &resolver), Err(VmError::CyclicHostValue));
        assert!(argument_matches(&tail, &T::Any, &heap, &resolver).unwrap());
        heap.replace(id, Value::String("recovered".into())).unwrap();
        assert!(argument_matches(&tail, &T::String, &heap, &resolver).unwrap());
    }
}
