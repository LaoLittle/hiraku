use crate::{Value, VmError};
use crate::limits::{MAX_GRAPH_VALUES, MAX_VALUE_DEPTH, MAX_VALUE_BYTES};
use std::collections::{BTreeMap, BTreeSet};
use super::ObjectId;

pub(crate) fn budget_error() -> VmError {
    VmError::ResourceLimit("value graph exceeds its admission budget")
}

#[derive(Clone, Copy, Default)]
pub(crate) struct ValueWork { pub(crate) values: usize, pub(crate) bytes: usize, pub(crate) copy_bytes: usize }
impl ValueWork {
    fn add(&mut self, other: Self) -> Result<(), VmError> {
        self.values = self.values.saturating_add(other.values);
        self.bytes = self.bytes.saturating_add(other.bytes);
        self.copy_bytes = self.copy_bytes.saturating_add(other.copy_bytes);
        if self.values > MAX_GRAPH_VALUES || self.bytes > MAX_VALUE_BYTES { return Err(budget_error()); }
        Ok(())
    }
}

pub(crate) const STRING_OVERHEAD: usize = std::mem::size_of::<String>() + 2 * std::mem::size_of::<usize>();

// Map nodes reserve spare key/value capacity. Four slots per entry plus
// one small root table conservatively covers sparse and dense maps alike.
pub(crate) fn map_metadata_bytes(entries: usize, entry_size: usize) -> usize {
    if entries == 0 { return 0; }
    entries.saturating_mul(4).max(11).saturating_mul(entry_size.saturating_add(2 * std::mem::size_of::<usize>()))
        .saturating_add(std::mem::size_of::<crate::IndexMap<String, Value>>() + 2 * std::mem::size_of::<usize>())
}

pub(crate) fn packed_map_bytes(entries: usize) -> usize {
    map_metadata_bytes(entries, std::mem::size_of::<(std::sync::Arc<String>, crate::nanbox::Slot)>())
        .saturating_add(entries.saturating_mul(STRING_OVERHEAD))
}

pub(crate) fn packed_vec_bytes(entries: usize) -> usize {
    if entries == 0 { 0 } else { entries.saturating_mul(std::mem::size_of::<crate::nanbox::Slot>())
        .saturating_add(std::mem::size_of::<Vec<crate::nanbox::Slot>>() + 2 * std::mem::size_of::<usize>()) }
}

pub(crate) fn closure_bytes(bindings: usize, captures: usize, objects: bool) -> usize {
    let extra_binding = std::mem::size_of::<(crate::SymbolId, crate::ScriptType)>() - std::mem::size_of::<crate::ScriptType>();
    crate::value_heap::CLOSURE_BYTES.saturating_add(bindings.saturating_mul(extra_binding))
        .saturating_add(captures.saturating_mul(std::mem::size_of::<crate::nanbox::Slot>()))
        .saturating_add(if objects { std::mem::size_of::<super::ObjectHeap>() + std::mem::size_of::<crate::value_heap::ValueHeap>()
            + std::mem::size_of::<BTreeSet<ObjectId>>() + std::mem::size_of::<BTreeMap<u32, u32>>()
            + std::mem::size_of::<super::validation::ValidationCache>() + 8 * std::mem::size_of::<usize>() } else { 0 })
}

pub(crate) fn copy_metadata(value: &Value) -> usize {
    std::mem::size_of::<Value>().saturating_add(match value {
        Value::Map(fields) => map_metadata_bytes(fields.len(), std::mem::size_of::<(String, Value)>()),
        Value::TextTemplate(template) => map_metadata_bytes(template.captures.len(), std::mem::size_of::<(String, Value)>()),
        _ => 0,
    })
}

/// Payload owned by this node, excluding child Values and separately scoped heaps.
pub(crate) fn shallow_bytes(value: &Value) -> Result<usize, VmError> {
    let bytes = match value {
        Value::String(text) | Value::Symbol(text) | Value::Selector(text) | Value::Module(text) => text.len().saturating_add(STRING_OVERHEAD),
        Value::Map(fields) => fields.keys().fold(packed_map_bytes(fields.len()), |bytes, key| bytes.saturating_add(key.len())),
        Value::Tuple(values) | Value::List(values) => packed_vec_bytes(values.len()),
        Value::TextTemplate(template) => template.captures.keys().fold(template.source.len().saturating_add(template.id.as_ref().map_or(0, String::len)).saturating_add(STRING_OVERHEAD).saturating_add(packed_map_bytes(template.captures.len())), |bytes, key| bytes.saturating_add(key.len())),
        Value::Closure { type_bindings, captures, objects, .. } => admit_types(type_bindings.iter().map(|(_, ty)| ty))?.1
            .saturating_add(closure_bytes(type_bindings.len(), captures.len(), objects.is_some())),
        _ => 0,
    };
    if bytes > MAX_VALUE_BYTES { return Err(budget_error()); }
    Ok(bytes)
}

pub(crate) fn admit(value: &Value) -> Result<usize, VmError> { Ok(admit_work(value)?.values) }
pub(crate) fn admit_work(value: &Value) -> Result<ValueWork, VmError> {
    match value {
        Value::Map(_) | Value::Tuple(_) | Value::List(_) | Value::Typed { .. }
        | Value::Optional(Some(_)) | Value::TextTemplate(_) | Value::Closure { .. } => admit_work_at_depth(value, 0),
        _ => { let bytes = shallow_bytes(value)?; Ok(ValueWork { values: 1, bytes, copy_bytes: bytes.saturating_add(copy_metadata(value)) }) },
    }
}
pub(crate) fn admit_work_at_depth<'a>(value: &'a Value, depth: usize) -> Result<ValueWork, VmError> {
    let mut pending = vec![(value, depth)];
    let mut total = ValueWork::default();
    let scalar_copy = std::mem::size_of::<Value>();
    while let Some((value, depth)) = pending.pop() {
        if depth > MAX_VALUE_DEPTH { return Err(budget_error()); }
        let children = match value {
            Value::Map(fields) => fields.len(),
            Value::Tuple(values) | Value::List(values) => values.len(),
            Value::Typed { .. } | Value::Optional(Some(_)) => 1,
            Value::TextTemplate(template) => template.captures.len(),
            Value::Closure { captures, objects, .. } => captures.len().saturating_add(objects.as_ref().map_or(0, |heap| heap.objects.len())),
            _ => 0,
        };
        if total.values.saturating_add(pending.len()).saturating_add(children).saturating_add(1) > MAX_GRAPH_VALUES { return Err(budget_error()); }
        let bytes = shallow_bytes(value)?;
        total.add(ValueWork { values: 1, bytes, copy_bytes: bytes.saturating_add(copy_metadata(value)) })?;
        let next_depth = depth + 1;
        let mut push_child = |child: &'a Value| -> Result<(), VmError> {
            match child {
                Value::Unit
                | Value::Null
                | Value::Ellipsis
                | Value::Bool(_)
                | Value::Int(_)
                | Value::UInt(_)
                | Value::Number(_)
                | Value::Duration(_)
                | Value::Function { .. }
                | Value::Handle { .. }
                | Value::Task(_)
                | Value::Uninitialized
                | Value::Object(_) => {
                    if next_depth > MAX_VALUE_DEPTH {
                        return Err(budget_error());
                    }
                    total.add(ValueWork {
                        values: 1,
                        bytes: 0,
                        copy_bytes: scalar_copy,
                    })
                }
                Value::String(text)
                | Value::Symbol(text)
                | Value::Selector(text)
                | Value::Module(text) => {
                    if next_depth > MAX_VALUE_DEPTH {
                        return Err(budget_error());
                    }
                    let b = text.len().saturating_add(STRING_OVERHEAD);
                    if b > MAX_VALUE_BYTES {
                        return Err(budget_error());
                    }
                    total.add(ValueWork {
                        values: 1,
                        bytes: b,
                        copy_bytes: b.saturating_add(scalar_copy),
                    })
                }
                _ => {
                    pending.push((child, next_depth));
                    Ok(())
                }
            }
        };
        match value {
            Value::Map(fields) => {
                for v in fields.values() { push_child(v)?; }
            }
            Value::Tuple(values) | Value::List(values) => {
                for v in values { push_child(v)?; }
            }
            Value::Typed { value, .. } | Value::Optional(Some(value)) => push_child(value)?,
            Value::TextTemplate(template) => {
                for v in template.captures.values() { push_child(v)?; }
            }
            Value::Closure { captures, objects, .. } => {
                if let Some(heap) = objects {
                    let mut validator = super::GraphValidator { remaining: MAX_GRAPH_VALUES - total.values, remaining_bytes: MAX_VALUE_BYTES - total.bytes, max_depth: 0, copy_bytes: 0 };
                    validator.heap(heap, captures, next_depth)?;
                    total.values = MAX_GRAPH_VALUES - validator.remaining;
                    total.bytes = MAX_VALUE_BYTES - validator.remaining_bytes;
                    total.copy_bytes = total.copy_bytes.saturating_add(validator.copy_bytes);
                } else {
                    for v in captures { push_child(v)?; }
                }
            }
            _ => {}
        }
        if pending.len() > MAX_GRAPH_VALUES.saturating_sub(total.values) { return Err(budget_error()); }
    }
    Ok(total)
}

pub(crate) fn admit_types<'a>(types: impl IntoIterator<Item = &'a crate::ScriptType>) -> Result<(usize, usize), VmError> {
    types.into_iter().try_fold((0usize, 0usize), |(work, bytes), ty| {
        let admitted = crate::hir::admit_script_type(ty)?;
        let work = work.saturating_add(admitted.work);
        let bytes = bytes.saturating_add(admitted.bytes);
        if work > crate::limits::MAX_TYPE_WORK || bytes > MAX_VALUE_BYTES {
            Err(VmError::ResourceLimit("type metadata budget exceeded"))
        } else { Ok((work, bytes)) }
    })
}

pub(crate) fn admit_roots_work<'a>(values: impl IntoIterator<Item = &'a Value>) -> Result<ValueWork, VmError> {
    let mut total = ValueWork::default();
    for value in values { total.add(admit_work(value)?)?; }
    Ok(total)
}

pub(crate) fn admit_roots<'a>(values: impl IntoIterator<Item = &'a Value>) -> Result<usize, VmError> { Ok(admit_roots_work(values)?.values) }

pub(crate) fn admit_owned_values(values: &mut Vec<Value>) -> Result<(), VmError> {
    if let Err(error) = admit_roots(values.iter()) {
        for value in std::mem::take(values) { discard(value); }
        return Err(error);
    }
    Ok(())
}

/// Rejected host-owned trees may be deeper than Rust's stack. Dismantle those
/// trees rather than letting an error path recursively drop the original input.
pub(crate) fn discard(value: Value) {
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match value {
            Value::Map(fields) => pending.extend(fields.into_values()),
            Value::Tuple(values) | Value::List(values) => { if pending.is_empty() { pending = values; } else { pending.extend(values); } },
            Value::Typed { value, .. } | Value::Optional(Some(value)) => pending.push(*value),
            Value::Closure { captures, type_bindings, .. } => {
                pending.extend(captures);
                for (_, ty) in type_bindings { crate::hir::discard_script_type(ty); }
            },
            Value::TextTemplate(mut template) => {
                if let Some(fields) = std::sync::Arc::get_mut(&mut template.captures) {
                    pending.extend(std::mem::take(fields).into_values());
                }
            }
            _ => {}
        }
    }
}

pub(crate) struct RewriteBudget { values: usize, bytes: usize }
impl Default for RewriteBudget {
    fn default() -> Self { Self { values: MAX_GRAPH_VALUES, bytes: MAX_VALUE_BYTES } }
}
impl RewriteBudget {
    pub(crate) fn charge_bytes(&mut self, bytes: usize) -> Result<(), VmError> {
        self.bytes = self.bytes.checked_sub(bytes).ok_or_else(budget_error)?;
        Ok(())
    }
}

pub(super) enum ObjectAction { Keep(Value), Expand(Value) }

enum Build {
    Map(Vec<String>), List, Tuple, Typed(crate::SymbolId), Optional,
    Template(String, Option<String>, Vec<String>),
    Closure(Vec<(crate::SymbolId, crate::ScriptType)>, Option<u32>, u32, Option<Box<super::ObjectHeap>>),
}
enum Work { Visit(Value, usize, bool), Finish(Build, usize, bool), Leave(ObjectId) }

/// Bounded, postorder rewriting. Expanded ObjectIds are tracked on the active
/// path, so aliases are allowed but flattening a cycle is deterministic.
pub(super) fn rewrite(
    value: Value,
    mut object: impl FnMut(ObjectId, &mut RewriteBudget) -> Result<ObjectAction, VmError>,
    mut finish: impl FnMut(Value, &mut RewriteBudget) -> Result<Value, VmError>,
    walk_closures: bool,
    budget: &mut RewriteBudget,
    charge_root: bool,
) -> Result<Value, VmError> {
    if charge_root { budget.charge_bytes(admit_work(&value)?.copy_bytes)?; }
    let mut pending = vec![Work::Visit(value, 0, false)];
    let mut output = Vec::new();
    let mut visiting = BTreeSet::new();
    while let Some(work) = pending.pop() {
        match work {
            Work::Leave(id) => { visiting.remove(&id); }
            Work::Visit(value, depth, inline_map) => {
                if depth > MAX_VALUE_DEPTH || budget.values == 0 {
                    discard(value);
                    for work in pending { if let Work::Visit(value, _, _) = work { discard(value); } }
                    return Err(budget_error());
                }
                budget.values -= 1;
                if let Value::Object(id) = value {
                    if !walk_closures && visiting.contains(&id) { return Err(VmError::CyclicHostValue); }
                    match object(id, budget)? {
                        ObjectAction::Keep(value) => output.push(value),
                        ObjectAction::Expand(value) => {
                            if !visiting.insert(id) { return Err(VmError::CyclicHostValue); }
                            pending.push(Work::Leave(id));
                            pending.push(Work::Visit(value, depth, inline_map));
                        }
                    }
                    continue;
                }
                let (build, values): (Build, Vec<Value>) = match value {
                    Value::Map(fields) => { let (keys, values) = fields.into_iter().unzip(); (Build::Map(keys), values) }
                    Value::Tuple(values) => (Build::Tuple, values),
                    Value::List(values) => (Build::List, values),
                    Value::Typed { type_id, value } => (Build::Typed(type_id), vec![*value]),
                    Value::Optional(Some(value)) => (Build::Optional, vec![*value]),
                    Value::TextTemplate(template) => {
                        let (keys, values) = std::sync::Arc::unwrap_or_clone(template.captures).into_iter().unzip();
                        (Build::Template(template.source, template.id, keys), values)
                    }
                    value @ Value::Closure { .. } if !walk_closures => { output.push(finish(value, budget)?); continue; }
                    value @ Value::Closure { objects: Some(_), .. } => { output.push(finish(value, budget)?); continue; }
                    Value::Closure { type_bindings, module, region, captures, objects } =>
                        (Build::Closure(type_bindings, module, region, objects), captures),
                    value => { output.push(finish(value, budget)?); continue; }
                };
                if values.len() > budget.values || pending.len().saturating_add(values.len()) > MAX_GRAPH_VALUES {
                    for value in values { discard(value); }
                    return Err(budget_error());
                }
                let typed_map = matches!(&build, Build::Typed(_)) && matches!(values.first(), Some(Value::Map(_)));
                pending.push(Work::Finish(build, values.len(), inline_map));
                pending.extend(values.into_iter().rev().map(|value| Work::Visit(value, depth + 1, typed_map)));
            }
            Work::Finish(build, count, inline_map) => {
                let values = output.split_off(output.len() - count);
                let value = match build {
                    Build::Map(keys) => Value::Map(keys.into_iter().zip(values).collect()),
                    Build::Tuple => Value::Tuple(values), Build::List => Value::List(values),
                    Build::Typed(type_id) => Value::Typed { type_id, value: Box::new(values.into_iter().next().expect("typed child")) },
                    Build::Optional => Value::Optional(Some(Box::new(values.into_iter().next().expect("optional child")))),
                    Build::Template(source, id, keys) => {
                        let captures = keys.into_iter().zip(values).collect::<BTreeMap<_, _>>();
                        Value::TextTemplate(crate::runtime::TemplateValue { source, id, captures: captures.into() })
                    }
                    Build::Closure(type_bindings, module, region, objects) => Value::Closure { type_bindings, module, region, captures: values, objects },
                };
                output.push(if inline_map { value } else { finish(value, budget)? });
            }
        }
    }
    Ok(output.pop().expect("rewritten root"))
}
