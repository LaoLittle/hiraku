use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
};

use bevy::tasks::{ConditionalSendFuture, IoTaskPool, Task};

struct State<T> {
    output: Option<Result<T, String>>,
    waker: Option<Waker>,
}

/// A wake must never race ahead of its observable result, including unwinding.
struct Completion<T> {
    state: Arc<Mutex<State<T>>>,
    published: bool,
}

impl<T> Completion<T> {
    fn publish(&mut self, result: Result<T, String>) {
        let waker = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.output = Some(result);
            self.published = true;
            state.waker.take()
        };
        if let Some(waker) = waker { waker.wake(); }
    }
}

impl<T> Drop for Completion<T> {
    fn drop(&mut self) {
        if !self.published {
            let reason = if std::thread::panicking() {
                "background storage task panicked; see the host panic diagnostic"
            } else {
                "background storage task was cancelled before producing a result"
            };
            self.publish(Err(reason.into()));
        }
        hiraku_storage::notify_runtime();
    }
}

pub(crate) struct StorageTask<T> {
    state: Arc<Mutex<State<T>>>,
    _task: Task<()>,
}

impl<T: Send + 'static> StorageTask<T> {
    pub(crate) fn spawn(work: impl ConditionalSendFuture<Output = Result<T, String>> + 'static) -> Self {
        let state = Arc::new(Mutex::new(State { output: None, waker: None }));
        let mut completion = Completion { state: state.clone(), published: false };
        let task = IoTaskPool::get().spawn(async move {
            completion.publish(work.await);
            drop(completion);
        });
        Self { state, _task: task }
    }

    pub(crate) fn take(&mut self) -> Option<Result<T, String>> {
        self.state.lock().unwrap_or_else(|error| error.into_inner()).output.take()
    }
}

impl<T> Future for StorageTask<T> {
    type Output = Result<T, String>;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(result) = state.output.take() { return Poll::Ready(result); }
        if state.waker.as_ref().is_none_or(|waker| !waker.will_wake(context.waker())) {
            state.waker = Some(context.waker().clone());
        }
        Poll::Pending
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::{sync::mpsc, task::Wake, time::Duration};

    struct Notifier(mpsc::Sender<()>);
    impl Wake for Notifier {
        fn wake(self: Arc<Self>) { let _ = self.0.send(()); }
    }

    #[test]
    fn awaiting_observes_the_result_on_the_first_completion_wake_including_panics() {
        IoTaskPool::get_or_init(Default::default);
        for should_panic in [false, true] {
            let (started, running) = mpsc::channel();
            let (release, resume) = mpsc::channel();
            let mut task = Box::pin(StorageTask::spawn(async move {
                started.send(()).unwrap();
                resume.recv().unwrap();
                if should_panic { panic!("synthetic awaited storage panic"); }
                Ok(43u32)
            }));
            running.recv_timeout(Duration::from_secs(10)).unwrap();
            let (wake, ready) = mpsc::channel();
            let waker = Waker::from(Arc::new(Notifier(wake)));
            let mut context = Context::from_waker(&waker);
            assert!(task.as_mut().poll(&mut context).is_pending());
            release.send(()).unwrap();
            ready.recv_timeout(Duration::from_secs(10)).unwrap();
            let Poll::Ready(result) = task.as_mut().poll(&mut context) else {
                panic!("completion woke its consumer before publishing a result");
            };
            if should_panic { assert!(result.unwrap_err().contains("panicked")); }
            else { assert_eq!(result.unwrap(), 43); }
        }
    }
}
