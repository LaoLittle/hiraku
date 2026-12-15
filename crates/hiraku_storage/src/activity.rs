use std::sync::{
    Arc, LazyLock, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use event_listener::Event;

use crate::StorageError;

const MAX_PENDING: usize = 256;

#[derive(Default)]
struct Epoch {
    pending: AtomicUsize,
    retired: AtomicBool,
    changed: Event,
}

static CURRENT: LazyLock<Mutex<Arc<Epoch>>> =
    LazyLock::new(|| Mutex::new(Arc::new(Epoch::default())));

/// Tracks preparation which has not yet produced an accepted byte publication.
/// Keep the guard until its result is published or cancelled on the host thread.
/// This closes the gap between screenshot/serialization work and byte receipts.
pub struct RuntimeActivity(Arc<Epoch>);

impl RuntimeActivity {
    pub fn is_current(&self) -> bool {
        !self.0.retired.load(Ordering::Acquire)
    }
}

impl Drop for RuntimeActivity {
    fn drop(&mut self) {
        if self.0.pending.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.0.changed.notify(usize::MAX);
        }
        crate::notify_runtime();
    }
}

fn rejected(kind: std::io::ErrorKind, message: &str) -> StorageError {
    std::io::Error::new(kind, message).into()
}

impl Epoch {
    fn begin(self: &Arc<Self>) -> Result<RuntimeActivity, StorageError> {
        if self.retired.load(Ordering::Acquire) {
            return Err(rejected(std::io::ErrorKind::Interrupted, "storage preparation session was reset"));
        }
        self.pending.try_update(Ordering::AcqRel, Ordering::Acquire, |pending| {
            (pending < MAX_PENDING).then_some(pending + 1)
        }).map_err(|_| rejected(std::io::ErrorKind::WouldBlock, "storage preparation queue is full"))?;
        Ok(RuntimeActivity(self.clone()))
    }

    async fn wait_idle(&self) -> Result<(), StorageError> {
        loop {
            let changed = self.changed.listen();
            self.check_current()?;
            if self.pending.load(Ordering::Acquire) == 0 {
                return Ok(());
            }
            changed.await;
        }
    }

    fn check_current(&self) -> Result<(), StorageError> {
        if self.retired.load(Ordering::Acquire) {
            Err(rejected(std::io::ErrorKind::Interrupted, "storage preparation session was reset"))
        } else {
            Ok(())
        }
    }

    #[cfg(test)]
    fn retire(&self) {
        self.retired.store(true, Ordering::Release);
        self.changed.notify(usize::MAX);
    }
}

pub fn begin_runtime_activity() -> Result<RuntimeActivity, StorageError> {
    let current = CURRENT.lock().unwrap_or_else(|error| error.into_inner());
    let activity = current.begin()?;
    drop(current);
    crate::notify_runtime();
    Ok(activity)
}

pub(crate) fn reset() {
    let previous = {
        let mut current = CURRENT.lock().unwrap_or_else(|error| error.into_inner());
        current.retired.store(true, Ordering::Release);
        std::mem::replace(&mut *current, Arc::new(Epoch::default()))
    };
    previous.changed.notify(usize::MAX);
}

pub(crate) fn pending() -> bool {
    CURRENT.lock().unwrap_or_else(|error| error.into_inner())
        .pending.load(Ordering::Acquire) != 0
}

pub async fn wait_for_durability() -> Result<(), StorageError> {
    let epoch = CURRENT.lock().unwrap_or_else(|error| error.into_inner()).clone();
    loop {
        epoch.wait_idle().await?;
        crate::platform::wait_for_durability().await?;
        epoch.check_current()?;
        if epoch.pending.load(Ordering::Acquire) == 0 {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_lite::future::{block_on, poll_once};

    #[test]
    fn durability_wait_covers_every_preparation_and_reuses_released_capacity() {
        let epoch = Arc::new(Epoch::default());
        let mut guards = (0..MAX_PENDING).map(|_| epoch.begin().unwrap()).collect::<Vec<_>>();
        assert!(epoch.begin().is_err());
        let mut waiting = std::pin::pin!(epoch.wait_idle());
        assert!(block_on(poll_once(waiting.as_mut())).is_none());
        guards.pop();
        guards.push(epoch.begin().expect("released capacity"));
        assert!(block_on(poll_once(waiting.as_mut())).is_none());
        drop(guards);
        block_on(waiting).expect("all preparations finished");
    }

    #[test]
    fn reset_cancels_old_waiters_without_releasing_new_work() {
        let old = Arc::new(Epoch::default());
        let guard = old.begin().unwrap();
        let mut waiting = std::pin::pin!(old.wait_idle());
        assert!(block_on(poll_once(waiting.as_mut())).is_none());
        old.retire();
        assert!(!guard.is_current());
        assert!(block_on(waiting).is_err());
        let next = Arc::new(Epoch::default());
        let current = next.begin().unwrap();
        let mut waiting = std::pin::pin!(next.wait_idle());
        drop(guard);
        assert!(block_on(poll_once(waiting.as_mut())).is_none());
        drop(current);
        block_on(waiting).expect("new epoch owns its own completion");
    }
}
