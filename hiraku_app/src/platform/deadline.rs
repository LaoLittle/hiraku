//! Absolute wake deadlines do not mutate WinitSettings: changing its timeout
//! resets the runner's tick and can itself cause another immediate frame.
use bevy::{
    platform::time::Instant,
    prelude::*,
    tasks::{IoTaskPool, Task},
    winit::{EventLoopProxyWrapper, WinitUserEvent},
};
use hiraku_engine::RuntimeRedrawDeadline;

struct ScheduledWake {
    deadline: Instant,
    task: Task<()>,
}

fn update_pending<W: FnOnce() + Send + 'static>(
    pending: &mut Option<ScheduledWake>,
    deadline: Option<Instant>,
    make_wake: impl FnOnce() -> W,
) {
    let Some(deadline) = deadline else {
        // Dropping the task cancels a wake whose last observer disappeared.
        *pending = None;
        return;
    };
    if pending.as_ref().is_none_or(|pending| pending.task.is_finished() || pending.deadline > deadline) {
        *pending = Some(arm(deadline, make_wake()));
    }
}

fn arm(deadline: Instant, wake: impl FnOnce() + Send + 'static) -> ScheduledWake {
    ScheduledWake {
        deadline,
        task: IoTaskPool::get().spawn(async move {
            wait_until(deadline).await;
            wake();
        }),
    }
}

#[cfg(not(target_arch = "wasm32"))]
async fn wait_until(deadline: Instant) {
    async_io::Timer::at(deadline).await;
}

#[cfg(target_arch = "wasm32")]
async fn wait_until(deadline: Instant) {
    // JavaScript timers have millisecond resolution and a signed 32-bit limit.
    // Round up, then recheck the absolute deadline after each bounded chunk.
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() { return; }
        let millis = remaining.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as u32;
        gloo_timers::future::TimeoutFuture::new(millis).await;
    }
}

fn schedule(
    deadlines: Option<ResMut<RuntimeRedrawDeadline>>,
    host_waker: Option<Res<super::redraw::HostWaker>>,
    proxy: Option<Res<EventLoopProxyWrapper>>,
    mut pending: Local<Option<ScheduledWake>>,
) {
    let Some(mut deadlines) = deadlines else { return };
    if let Some(waker) = host_waker {
        update_pending(&mut pending, deadlines.take(), || {
            let wake = waker.0.clone();
            move || wake()
        });
        return;
    }
    let Some(proxy) = proxy else { return };
    update_pending(&mut pending, deadlines.take(), || {
        let proxy = (**proxy).clone();
        move || { let _ = proxy.send_event(WinitUserEvent::WakeUp); }
    });
}

pub(super) fn register(app: &mut App) {
    app.add_systems(Last, schedule.after(crate::display::pointer));
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};

    #[test]
    fn an_earlier_deadline_wakes_without_waiting_for_the_old_timer() {
        IoTaskPool::get_or_init(bevy::tasks::TaskPool::new);
        let now = Instant::now();
        let (old, obsolete) = mpsc::channel();
        let mut pending = Some(arm(now + Duration::from_secs(3600), move || { let _ = old.send(()); }));
        let (send, receive) = mpsc::channel();
        update_pending(&mut pending, Some(now), || move || { let _ = send.send(()); });
        receive.recv_timeout(Duration::from_secs(2)).expect("earlier wake delivered");
        assert_eq!(obsolete.recv_timeout(Duration::from_secs(2)), Err(mpsc::RecvTimeoutError::Disconnected));
        drop(pending);
    }

    #[test]
    fn a_completed_wake_can_be_armed_for_a_later_frame() {
        IoTaskPool::get_or_init(bevy::tasks::TaskPool::new);
        let (send, receive) = mpsc::channel();
        let mut pending = Some(arm(Instant::now(), move || { let _ = send.send(()); }));
        receive.recv_timeout(Duration::from_secs(2)).expect("first wake delivered");
        // Task completion is published after the callback, so wait for the task
        // itself rather than racing its completion flag against the channel.
        bevy::tasks::block_on(&mut pending.as_mut().unwrap().task);
        let (send, receive) = mpsc::channel();
        update_pending(&mut pending, Some(Instant::now() + Duration::from_millis(1)), || move || {
            let _ = send.send(());
        });
        receive.recv_timeout(Duration::from_secs(2)).expect("next frame wakes");
        drop(pending);
    }
}
