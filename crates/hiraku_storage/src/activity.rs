use std::sync::{
    Arc, LazyLock,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use arc_swap::ArcSwap;
use event_listener::Event;

use crate::StorageError;

const MAX_PENDING: usize = 256;

#[derive(Default)]
struct Epoch {
    pending: AtomicUsize,
    retired: AtomicBool,
    changed: Event,
}

enum BeginError {
    Retired,
    QueueFull,
}

static CURRENT: LazyLock<ArcSwap<Epoch>> =
    LazyLock::new(|| ArcSwap::from_pointee(Epoch::default()));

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
    fn try_begin(self: &Arc<Self>) -> Result<RuntimeActivity, BeginError> {
        if self.retired.load(Ordering::Acquire) {
            return Err(BeginError::Retired);
        }
        if self
            .pending
            .try_update(Ordering::SeqCst, Ordering::Acquire, |pending| {
                (pending < MAX_PENDING).then_some(pending + 1)
            })
            .is_err()
        {
            return if self.retired.load(Ordering::Acquire) {
                Err(BeginError::Retired)
            } else {
                Err(BeginError::QueueFull)
            };
        }
        // Re-check `retired` after incrementing `pending` so an epoch retired
        // concurrently by `reset` rolls back immediately and never accepts new leases.
        if self.retired.load(Ordering::SeqCst) {
            if self.pending.fetch_sub(1, Ordering::AcqRel) == 1 {
                self.changed.notify(usize::MAX);
            }
            return Err(BeginError::Retired);
        }
        Ok(RuntimeActivity(self.clone()))
    }

    #[cfg(test)]
    fn begin(self: &Arc<Self>) -> Result<RuntimeActivity, StorageError> {
        self.try_begin().map_err(|error| match error {
            BeginError::Retired => rejected(
                std::io::ErrorKind::Interrupted,
                "storage preparation session was reset",
            ),
            BeginError::QueueFull => rejected(
                std::io::ErrorKind::WouldBlock,
                "storage preparation queue is full",
            ),
        })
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
        self.retired.store(true, Ordering::SeqCst);
        self.changed.notify(usize::MAX);
    }
}

fn begin_in(current: &ArcSwap<Epoch>) -> Result<RuntimeActivity, StorageError> {
    loop {
        let epoch = current.load();
        match (*epoch).try_begin() {
            Ok(activity) => return Ok(activity),
            Err(BeginError::Retired) => continue,
            Err(BeginError::QueueFull) => {
                return Err(rejected(
                    std::io::ErrorKind::WouldBlock,
                    "storage preparation queue is full",
                ));
            }
        }
    }
}

fn reset_in(current: &ArcSwap<Epoch>) -> Arc<Epoch> {
    let previous = current.swap(Arc::new(Epoch::default()));
    previous.retired.store(true, Ordering::SeqCst);
    previous.changed.notify(usize::MAX);
    previous
}

fn pending_in(current: &ArcSwap<Epoch>) -> bool {
    current.load().pending.load(Ordering::Acquire) != 0
}

pub fn begin_runtime_activity() -> Result<RuntimeActivity, StorageError> {
    let activity = begin_in(&CURRENT)?;
    crate::notify_runtime();
    Ok(activity)
}

pub(crate) fn reset() {
    let _ = reset_in(&CURRENT);
}

pub(crate) fn pending() -> bool {
    pending_in(&CURRENT)
}

pub async fn wait_for_durability() -> Result<(), StorageError> {
    crate::run_pre_durability_flush()?;
    let epoch = CURRENT.load_full();
    loop {
        epoch.wait_idle().await?;
        crate::run_pre_durability_flush()?;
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
        assert!(old.begin().is_err(), "retired epoch rejects new leases");
        assert_eq!(old.pending.load(Ordering::Acquire), 1);
        let next = Arc::new(Epoch::default());
        let current = next.begin().unwrap();
        let mut waiting = std::pin::pin!(next.wait_idle());
        drop(guard);
        assert_eq!(old.pending.load(Ordering::Acquire), 0);
        assert!(block_on(poll_once(waiting.as_mut())).is_none());
        drop(current);
        block_on(waiting).expect("new epoch owns its own completion");
    }

    #[test]
    fn saturated_epoch_reset_isolates_pending_capacity_and_status() {
        let cell = ArcSwap::from_pointee(Epoch::default());
        let saturated: Vec<_> = (0..MAX_PENDING).map(|_| begin_in(&cell).unwrap()).collect();
        assert!(pending_in(&cell));
        assert!(begin_in(&cell).is_err());

        let retired = reset_in(&cell);
        assert!(!pending_in(&cell), "fresh epoch starts idle immediately after reset");
        assert!(saturated.iter().all(|guard| !guard.is_current()));

        let fresh = begin_in(&cell).expect("fresh epoch accepts work while old epoch is full");
        assert!(fresh.is_current());
        assert!(pending_in(&cell));

        drop(saturated);
        assert_eq!(retired.pending.load(Ordering::Acquire), 0);
        assert!(pending_in(&cell), "dropping old epoch leases never decrements fresh epoch");

        drop(fresh);
        assert!(!pending_in(&cell));
        block_on(cell.load_full().wait_idle()).expect("fresh epoch reaches idle cleanly");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn concurrent_epoch_resets_never_leak_or_accept_retired_leases() {
        let cell = Arc::new(ArcSwap::from_pointee(Epoch::default()));
        let barrier = Arc::new(std::sync::Barrier::new(9));
        let done = Arc::new(AtomicBool::new(false));

        let mut workers = Vec::new();
        for _ in 0..8 {
            let cell = cell.clone();
            let barrier = barrier.clone();
            let done = done.clone();
            workers.push(std::thread::spawn(move || {
                barrier.wait();
                let mut acquired = 0usize;
                while !done.load(Ordering::Relaxed) || acquired < 1_000 {
                    let guard = begin_in(&cell).expect("retry across concurrent resets must succeed");
                    std::thread::yield_now();
                    drop(guard);
                    acquired += 1;
                }
            }));
        }

        let mut retired_epochs = Vec::with_capacity(512);
        barrier.wait();
        for _ in 0..512 {
            let retired = reset_in(&cell);
            assert!(retired.retired.load(Ordering::Acquire));
            assert!(retired.begin().is_err());
            retired_epochs.push(retired);
            std::thread::yield_now();
        }
        done.store(true, Ordering::Relaxed);

        for worker in workers {
            worker.join().expect("worker thread panicked");
        }

        assert!(!pending_in(&cell));
        for retired in &retired_epochs {
            assert_eq!(
                retired.pending.load(Ordering::Acquire),
                0,
                "retired epoch leaked or underflowed pending counter"
            );
        }
        let active = cell.load_full();
        assert_eq!(active.pending.load(Ordering::Acquire), 0);
        block_on(active.wait_idle()).expect("final epoch idle");

        // Any lease acquired after resets stop must belong to the live current epoch.
        let post_reset = begin_in(&cell).expect("post-reset lease");
        assert!(post_reset.is_current());
        assert!(Arc::ptr_eq(&post_reset.0, &active));
        drop(post_reset);
        assert!(!pending_in(&cell));
    }
}
