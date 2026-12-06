pub mod executor;
pub mod sleep;
pub mod task;
pub mod waker;

use core::{
    pin::Pin,
    task::{Context, Poll},
};

pub use executor::spawn;
pub use sleep::sleep;

/// A future that yields once before completing. This future can be useful
/// when a proper wake-up mechanism cannot be implemented for X or Y reason,
/// or simply for testing purposes.
#[derive(Debug)]
pub struct YieldFuture {
    polled: bool,
}

impl YieldFuture {
    /// Creates a new `YieldFuture`.
    #[must_use]
    pub fn new() -> Self {
        Self { polled: false }
    }
}

impl Default for YieldFuture {
    fn default() -> Self {
        Self::new()
    }
}

impl Future for YieldFuture {
    type Output = ();

    /// Polls the future. If the future has already been polled, it will
    /// return `Poll::Ready(())`. Otherwise, it will return `Poll::Pending`,
    /// but wake up the waker before doing so. The next time the future is
    /// polled, it will return `Poll::Ready(())`.
    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        if self.polled {
            Poll::Ready(())
        } else {
            self.get_mut().polled = true;
            context.waker().wake_by_ref();
            Poll::Pending
        }
    }
}

/// Yields once before completing.
pub async fn yield_once() {
    YieldFuture::new().await;
}

/// Tests of the executor driving the kernel futures, its wakers and
/// [`YieldFuture`].
///
/// The expected behaviors are the documented contract of `LocalExecutor` and
/// the general contract of `core::task::Waker`:
/// - a spawned task is polled by the next run of its executor;
/// - a run only polls the tasks that were ready when it started: a task woken
///   up during a run (even by itself) is polled by the next run;
/// - a task woken up several times before being polled is polled once;
/// - a completed task is dropped and never polled again;
/// - a task can be woken up from any thread.
#[cfg(test)]
mod tests {
    use alloc::{collections::BTreeSet, sync::Arc, task::Wake, vec::Vec};
    use core::{
        future::Future,
        pin::Pin,
        sync::atomic::{AtomicBool, AtomicUsize, Ordering},
        task::{Context, Poll, Waker},
    };

    use super::{YieldFuture, executor::LocalExecutor, task::Identifier};
    use crate::{
        library::lock::spin::Spinlock,
        scheduler,
        test::{ktest, wait},
        time::duration::Duration,
    };

    /// A future that records how many times it was polled, stores its waker,
    /// and completes once `complete` is set.
    struct Probe {
        state: Arc<ProbeState>,
    }

    #[derive(Default)]
    struct ProbeState {
        polls: AtomicUsize,
        complete: AtomicBool,
        waker: Spinlock<Option<Waker>>,
        dropped: AtomicBool,
    }

    impl ProbeState {
        fn polls(&self) -> usize {
            self.polls.load(Ordering::SeqCst)
        }

        fn wake(&self) {
            self.waker
                .lock()
                .as_ref()
                .expect("Never polled")
                .wake_by_ref();
        }
    }

    impl Future for Probe {
        type Output = ();

        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
            self.state.polls.fetch_add(1, Ordering::SeqCst);
            *self.state.waker.lock() = Some(cx.waker().clone());
            if self.state.complete.load(Ordering::SeqCst) {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        }
    }

    impl Drop for Probe {
        fn drop(&mut self) {
            self.state.dropped.store(true, Ordering::SeqCst);
        }
    }

    fn spawn_probe(executor: &Arc<LocalExecutor>) -> Arc<ProbeState> {
        let state = Arc::new(ProbeState::default());
        executor.spawn(Probe {
            state: Arc::clone(&state),
        });
        state
    }

    fn run(executor: &LocalExecutor) {
        let _ = executor.run();
    }

    #[ktest]
    fn spawned_task_is_polled_by_the_next_run() {
        let executor = Arc::new(LocalExecutor::new());
        assert!(!executor.has_ready_tasks());
        let probe = spawn_probe(&executor);
        assert!(executor.has_ready_tasks());
        assert_eq!(probe.polls(), 0, "Task polled before the executor runs");
        run(&executor);
        assert_eq!(probe.polls(), 1);
        assert!(!executor.has_ready_tasks());
    }

    #[ktest]
    fn pending_task_is_not_polled_until_woken_up() {
        let executor = Arc::new(LocalExecutor::new());
        let probe = spawn_probe(&executor);
        run(&executor);
        run(&executor);
        run(&executor);
        assert_eq!(
            probe.polls(),
            1,
            "A pending task was polled without being woken up"
        );

        probe.wake();
        assert!(executor.has_ready_tasks());
        run(&executor);
        assert_eq!(probe.polls(), 2);
    }

    #[ktest]
    fn multiple_wake_ups_before_a_poll_poll_the_task_once() {
        let executor = Arc::new(LocalExecutor::new());
        let probe = spawn_probe(&executor);
        run(&executor);
        for _ in 0..10 {
            probe.wake();
        }
        run(&executor);
        assert_eq!(probe.polls(), 2);
        run(&executor);
        assert_eq!(
            probe.polls(),
            2,
            "Duplicated wake-ups polled the task again"
        );
    }

    #[ktest]
    fn completed_task_is_dropped_and_never_polled_again() {
        let executor = Arc::new(LocalExecutor::new());
        let probe = spawn_probe(&executor);
        probe.complete.store(true, Ordering::SeqCst);
        run(&executor);
        assert_eq!(probe.polls(), 1);
        assert!(
            probe.dropped.load(Ordering::SeqCst),
            "A completed task was not dropped"
        );

        // Waking up a completed task is harmless.
        probe.wake();
        run(&executor);
        assert_eq!(probe.polls(), 1);
    }

    #[ktest]
    fn task_woken_up_during_a_run_is_polled_by_the_next_run() {
        let executor = Arc::new(LocalExecutor::new());
        let polls = Arc::new(AtomicUsize::new(0));
        // A task that always wakes itself up.
        executor.spawn({
            let polls = Arc::clone(&polls);
            core::future::poll_fn(move |cx| {
                polls.fetch_add(1, Ordering::SeqCst);
                cx.waker().wake_by_ref();
                Poll::<()>::Pending
            })
        });
        run(&executor);
        assert_eq!(
            polls.load(Ordering::SeqCst),
            1,
            "A run polled a task woken up during the run"
        );
        assert!(executor.has_ready_tasks());
        run(&executor);
        assert_eq!(polls.load(Ordering::SeqCst), 2);
    }

    #[ktest]
    fn task_spawned_by_a_task_runs_at_the_next_run() {
        let executor = Arc::new(LocalExecutor::new());
        let child = Arc::new(ProbeState::default());
        executor.spawn({
            let (executor, child) = (Arc::clone(&executor), Arc::clone(&child));
            async move {
                executor.spawn(Probe { state: child });
            }
        });
        run(&executor);
        assert_eq!(child.polls(), 0);
        run(&executor);
        assert_eq!(child.polls(), 1);
    }

    #[ktest]
    fn every_ready_task_is_polled_by_a_run() {
        let executor = Arc::new(LocalExecutor::new());
        let probes: Vec<_> = (0..50).map(|_| spawn_probe(&executor)).collect();
        run(&executor);
        assert!(probes.iter().all(|p| p.polls() == 1));
    }

    #[ktest]
    fn task_can_be_woken_up_from_another_thread() {
        let executor = Arc::new(LocalExecutor::new());
        let probe = spawn_probe(&executor);
        run(&executor);
        let waker = probe.waker.lock().clone().unwrap();
        let woken = Arc::new(AtomicBool::new(false));
        {
            let woken = Arc::clone(&woken);
            scheduler::spawn(move || {
                waker.wake();
                woken.store(true, Ordering::SeqCst);
            });
        }
        assert!(wait::until(Duration::from_secs(5), || woken.load(Ordering::SeqCst)));
        assert!(executor.has_ready_tasks());
        run(&executor);
        assert_eq!(probe.polls(), 2);
    }

    #[ktest]
    fn async_blocks_run_to_completion() {
        let executor = Arc::new(LocalExecutor::new());
        let done = Arc::new(AtomicUsize::new(0));
        executor.spawn({
            let done = Arc::clone(&done);
            async move {
                super::yield_once().await;
                super::yield_once().await;
                done.store(1, Ordering::SeqCst);
            }
        });
        for _ in 0..3 {
            run(&executor);
        }
        assert_eq!(done.load(Ordering::SeqCst), 1);
        assert!(!executor.has_ready_tasks());
    }

    #[ktest]
    fn yield_future_is_pending_once_and_wakes_its_task() {
        struct Count(AtomicUsize);
        impl Wake for Count {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let count = Arc::new(Count(AtomicUsize::new(0)));
        let waker = Waker::from(Arc::clone(&count));
        let mut context = Context::from_waker(&waker);
        let mut future = YieldFuture::default();
        assert!(Pin::new(&mut future).poll(&mut context).is_pending());
        assert_eq!(
            count.0.load(Ordering::SeqCst),
            1,
            "The task was not woken up"
        );
        assert!(Pin::new(&mut future).poll(&mut context).is_ready());
    }

    #[ktest]
    fn yield_once_is_pending_once() {
        struct Nothing;
        impl Wake for Nothing {
            fn wake(self: Arc<Self>) {}
        }
        let waker = Waker::from(Arc::new(Nothing));
        let mut context = Context::from_waker(&waker);
        let mut future = core::pin::pin!(super::yield_once());
        assert!(future.as_mut().poll(&mut context).is_pending());
        assert!(future.as_mut().poll(&mut context).is_ready());
    }

    #[ktest]
    fn task_identifiers_are_unique() {
        let ids: BTreeSet<usize> = (0..1000)
            .map(|_| usize::from(Identifier::generate()))
            .collect();
        assert_eq!(ids.len(), 1000);
    }
}
