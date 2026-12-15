use super::HsonError;
use std::cell::Cell;

thread_local! {
    static DEPTH: Cell<usize> = const { Cell::new(0) };
}

pub(super) struct Scope;

pub(super) fn enter() -> Result<Scope, HsonError> {
    DEPTH.with(|depth| {
        let current = depth.get();
        if current >= crate::limits::deserialization_depth_limit() {
            return Err(HsonError::new("deserialization exceeds depth budget"));
        }
        depth.set(current + 1);
        Ok(Scope)
    })
}

impl Drop for Scope {
    fn drop(&mut self) {
        DEPTH.with(|depth| depth.set(depth.get() - 1));
    }
}
