use super::{GraphValidator, IdScope, ObjectHeap};
use crate::{VmError, limits::{MAX_GRAPH_VALUES, MAX_VALUE_BYTES}};
use std::sync::{Arc, OnceLock};

#[derive(Clone, Copy)]
pub(super) struct HeapProof {
    pub values: usize,
    pub bytes: usize,
    pub depth: usize,
    pub copy_bytes: usize,
}

#[derive(Clone, Default)]
pub(super) struct ValidationCache(OnceLock<HeapProof>);

impl ObjectHeap {
    // A proof describes only immutable internal data. External roots are always
    // checked independently, and failures are never memoized.
    pub(super) fn internal_proof(&self) -> Result<HeapProof, VmError> {
        if let Some(&proof) = self.validation.0.get() {
            return Ok(proof);
        }
        let mut validator = GraphValidator::default();
        let scope = IdScope::Heap(&self.objects);
        validator.scope(scope, self.next_id, &self.read_only)?;
        for slot in self.objects.values() {
            validator.value(&self.storage.unpack(*slot), scope, 0)?;
        }
        let proof = HeapProof {
            values: MAX_GRAPH_VALUES - validator.remaining,
            bytes: MAX_VALUE_BYTES - validator.remaining_bytes,
            depth: validator.max_depth,
            copy_bytes: validator.copy_bytes,
        };
        let _ = self.validation.0.set(proof);
        Ok(proof)
    }

    pub(super) fn invalidate_validation(&mut self) -> Result<(), VmError> {
        if let Some(cache) = Arc::get_mut(&mut self.validation) {
            cache.0.take();
        } else {
            self.validation = Arc::new(ValidationCache::default());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{IndexMap, ObjectId, Value};

    #[test]
    fn root_failures_and_mutable_generations_never_reuse_an_inapplicable_proof() {
        let mut heap = ObjectHeap::default();
        let root = heap.import(Value::Map(IndexMap::from([("child".into(), Value::Int(7))]))).unwrap();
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

    #[test]
    fn validation_cache_clone_and_concurrent_reads_share_proof_cleanly() {
        let mut heap = ObjectHeap::default();
        let root = heap
            .import(Value::Map(IndexMap::from([("x".into(), Value::Int(42))])))
            .unwrap();
        let unvalidated_cache_clone = (*heap.validation).clone();
        assert!(unvalidated_cache_clone.0.get().is_none());

        let handles: Vec<_> = (0..4)
            .map(|_| {
                let snapshot = heap.clone();
                let root = root.clone();
                std::thread::spawn(move || {
                    for _ in 0..64 {
                        snapshot.validate_roots([&root]).unwrap();
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }

        let validated_cache_clone = (*heap.validation).clone();
        assert!(validated_cache_clone.0.get().is_some());
    }
}
