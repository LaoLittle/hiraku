use super::{GraphValidator, IdScope, ObjectHeap};
use crate::{VmError, limits::{MAX_GRAPH_VALUES, MAX_VALUE_BYTES}};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy)]
pub(super) struct HeapProof {
    pub values: usize,
    pub bytes: usize,
    pub depth: usize,
    pub copy_bytes: usize,
}

#[derive(Default)]
pub(super) struct ValidationCache(Mutex<Option<HeapProof>>);

impl ObjectHeap {
    // A proof describes only immutable internal data. External roots are always
    // checked independently, and failures are never memoized.
    pub(super) fn internal_proof(&self) -> Result<HeapProof, VmError> {
        let mut cache = self.validation.0.lock().map_err(|_| VmError::ResourceLimit("heap validation cache poisoned"))?;
        if let Some(proof) = *cache { return Ok(proof); }
        let mut validator = GraphValidator::default();
        let scope = IdScope::Heap(&self.objects);
        validator.scope(scope, self.next_id, &self.read_only)?;
        for slot in self.objects.values() { validator.value(&self.storage.unpack(*slot), scope, 0)?; }
        let proof = HeapProof {
            values: MAX_GRAPH_VALUES - validator.remaining,
            bytes: MAX_VALUE_BYTES - validator.remaining_bytes,
            depth: validator.max_depth,
            copy_bytes: validator.copy_bytes,
        };
        *cache = Some(proof);
        Ok(proof)
    }

    pub(super) fn invalidate_validation(&mut self) -> Result<(), VmError> {
        if let Some(cache) = Arc::get_mut(&mut self.validation) {
            *cache.0.get_mut().map_err(|_| VmError::ResourceLimit("heap validation cache poisoned"))? = None;
        } else {
            self.validation = Arc::new(ValidationCache::default());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ObjectId, Value};
    use std::collections::BTreeMap;

    #[test]
    fn root_failures_and_mutable_generations_never_reuse_an_inapplicable_proof() {
        let mut heap = ObjectHeap::default();
        let root = heap.import(Value::Map(BTreeMap::from([("child".into(), Value::Int(7))]))).unwrap();
        heap.validate_roots([&root]).unwrap();
        assert_eq!(heap.validate_roots([&Value::Object(ObjectId(99))]), Err(VmError::InvalidObject(ObjectId(99))));
        heap.validate_roots([&root]).unwrap();
        let retained = heap.clone();
        let invalid = heap.allocate(Value::Object(ObjectId(500))).unwrap();
        assert_eq!(heap.validate_roots([&root]), Err(VmError::InvalidObject(ObjectId(500))));
        retained.validate_roots([&root]).unwrap();
        let Value::Object(invalid_id) = invalid else { panic!("object") };
        heap.replace(invalid_id, Value::Unit).unwrap();
        heap.validate_roots([&root]).unwrap();
        heap.collect([&root]).unwrap();
        let Value::Object(id) = root else { panic!("object") };
        heap.set_member(id, "child", Value::Object(ObjectId(999))).unwrap();
        assert_eq!(heap.validate_roots([&root]), Err(VmError::InvalidObject(ObjectId(999))));
        assert_eq!(retained.member(id, "child").unwrap(), Value::Int(7));
        heap.set_member(id, "child", Value::Int(11)).unwrap();
        heap.validate_roots([&root]).unwrap();
        assert_eq!(heap.member(id, "child").unwrap(), Value::Int(11));
    }

    #[test]
    fn an_internal_depth_proof_does_not_authorize_a_deeper_owned_heap_scope() {
        let mut value = Value::Unit;
        for _ in 0..crate::limits::MAX_VALUE_DEPTH { value = Value::Optional(Some(Box::new(value))); }
        let mut inner = ObjectHeap::default();
        inner.allocate(value).unwrap();
        inner.validate_roots([]).unwrap();
        let closure = Value::Closure { type_bindings: vec![], module: None, region: 0,
            captures: vec![], objects: Some(Box::new(inner)) };
        let mut outer = ObjectHeap::default();
        assert!(matches!(outer.allocate(closure), Err(VmError::ResourceLimit(_))));
        let reference = outer.allocate(Value::Int(19)).unwrap();
        assert_eq!(outer.export(&reference).unwrap(), Value::Int(19));
    }
}
