//! Reset retires pending work, never the fact that an earlier write was durable.
use std::sync::OnceLock;

#[derive(Debug, Default)]
pub(crate) struct Epoch {
    retired: OnceLock<Retired>,
}

#[derive(Debug)]
struct Retired {
    durable: u64,
    reason: String,
}

impl Epoch {
    pub(crate) fn retire(&self, durable: u64, reason: &str) {
        self.retired.get_or_init(|| Retired { durable, reason: reason.into() });
    }

    pub(crate) fn result(&self, sequence: u64) -> Option<Result<(), String>> {
        self.retired.get().map(|retired| {
            if sequence <= retired.durable { Ok(()) } else { Err(retired.reason.clone()) }
        })
    }
}
