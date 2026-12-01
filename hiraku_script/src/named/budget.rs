use crate::{
    CompileError, Span,
    limits::{MAX_TYPE_WORK, MAX_VALUE_BYTES},
};
use std::cell::Cell;

/// Project-wide namespace operations and aggregate string-copy/scan bytes.
/// Byte lengths are not type-work items; each has its own finite ceiling.
pub(crate) struct Budget {
    work: Cell<usize>,
    bytes: Cell<usize>,
}

impl Budget {
    pub(crate) fn new(initial_bytes: usize) -> Result<Self, CompileError> {
        if initial_bytes > MAX_VALUE_BYTES {
            return Err(CompileError {
                message: "namespace resolution byte budget exceeded".into(),
                span: None,
            });
        }
        Ok(Self {
            work: Cell::new(0),
            bytes: Cell::new(initial_bytes),
        })
    }

    pub(super) fn work(&self, cost: usize, span: Span) -> Result<(), CompileError> {
        if cost > MAX_TYPE_WORK.saturating_sub(self.work.get()) {
            return Err(CompileError {
                message: "namespace resolution work budget exceeded".into(),
                span: Some(span),
            });
        }
        self.work.set(self.work.get() + cost);
        Ok(())
    }

    pub(super) fn bytes(&self, cost: usize, span: Span) -> Result<(), CompileError> {
        if cost > MAX_VALUE_BYTES.saturating_sub(self.bytes.get()) {
            return Err(CompileError {
                message: "namespace resolution byte budget exceeded".into(),
                span: Some(span),
            });
        }
        self.work(1, span)?;
        self.bytes.set(self.bytes.get() + cost);
        Ok(())
    }
}

#[cfg(test)]
#[path = "budget_tests.rs"]
mod tests;
