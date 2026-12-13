//! Blocking threads until an event occurs: see [`WaitQueue`].
use alloc::{collections::VecDeque, sync::Arc};

use crate::{
    library::lock::spin::Spinlock,
    scheduler::{self, preempt, task::Task},
};

/// A queue of threads blocked until a condition becomes true, like a wait queue
/// in Linux.
///
/// A thread waits with [`wait_until`](Self::wait_until). Whoever makes the
/// condition true must then call [`wake_all`](Self::wake_all): a blocked thread
/// does not run, and therefore does not check its condition, until it is woken
/// up.
///
/// ```ignore
/// static READY: AtomicBool = AtomicBool::new(false);
/// static QUEUE: WaitQueue = WaitQueue::new();
///
/// // The thread that waits:
/// QUEUE.wait_until(|| READY.load(Ordering::Acquire));
///
/// // The thread that wakes it up:
/// READY.store(true, Ordering::Release);
/// QUEUE.wake_all();
/// ```
///
/// A wake-up is never lost. A thread checks its condition and enters the queue
/// while holding the lock of the queue, which [`wake_all`](Self::wake_all)
/// takes too: either the thread sees the condition true, or it is in the queue
/// when it is woken up.
#[derive(Debug, Default)]
pub struct WaitQueue {
    /// The threads waiting to be woken up.
    waiters: Spinlock<VecDeque<Arc<Task>>>,
}

impl WaitQueue {
    /// Creates an empty queue, without allocating memory.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            waiters: Spinlock::new(VecDeque::new()),
        }
    }

    /// Blocks the current thread until `condition` returns true. Returns
    /// immediately, without blocking, if it already does.
    ///
    /// The condition is checked again every time the thread is woken up. It is
    /// called with the queue locked and the interrupts disabled: it must be
    /// short, and must not use this queue.
    ///
    /// # Panics
    /// Panics if the interrupts or the preemption are disabled, or if it has to
    /// block and is not called from a thread.
    pub fn wait_until(&self, mut condition: impl FnMut() -> bool) {
        assert!(
            preempt::enabled(),
            "Waiting with the interrupts or the preemption disabled"
        );
        while let Some(task) = self.enqueue_unless(&mut condition) {
            scheduler::block_current(&task);
        }
    }

    /// Wakes up every thread waiting in this queue, which then checks its
    /// condition again.
    ///
    /// This must not be called from an interrupt handler (yet), since making a
    /// thread runnable may allocate memory.
    ///
    /// # Panics
    /// Panics if a thread is waiting and there is no scheduler policy set.
    pub fn wake_all(&self) {
        // The queue stays locked, so that a thread woken up on another CPU
        // cannot enter it again before this loop ends.
        self.waiters
            .lock()
            .drain(..)
            .for_each(|task| scheduler::wake(&task));
    }

    /// Returns `None` if the condition is true. Otherwise, adds the current
    /// thread to the queue and marks it as blocking, then returns its task,
    /// which must be given to [`scheduler::block_current`].
    fn enqueue_unless(&self, condition: &mut impl FnMut() -> bool) -> Option<Arc<Task>> {
        let mut waiters = self.waiters.lock();
        if condition() {
            return None;
        }
        let task = scheduler::prepare_to_block();
        waiters.push_back(Arc::clone(&task));
        Some(task)
    }
}

/// Tests of [`WaitQueue`]. The expectations come from its documentation: a
/// waiting thread does not run until it is woken up, it returns only once its
/// condition is true, and a wake-up is never lost.
#[cfg(test)]
mod tests {
    use alloc::sync::Arc;
    use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use super::WaitQueue;
    use crate::{
        arch::smp,
        scheduler::{self, preempt, task::TaskState},
        test::{ktest, thread, wait},
        time::duration::Duration,
    };

    /// A condition that a thread waits for, counting how many times it was
    /// checked.
    #[derive(Default)]
    struct Event {
        queue: WaitQueue,
        happened: AtomicBool,
        checks: AtomicUsize,
    }

    impl Event {
        fn wait(&self) {
            self.queue.wait_until(|| {
                self.checks.fetch_add(1, Ordering::SeqCst);
                self.happened.load(Ordering::SeqCst)
            });
        }

        fn checks(&self) -> usize {
            self.checks.load(Ordering::SeqCst)
        }
    }

    /// Waits until the task is blocked.
    fn wait_until_blocked(id: usize) {
        assert!(
            wait::until(Duration::from_secs(1), || is_blocked(id)),
            "The thread is not blocked"
        );
    }

    fn is_blocked(id: usize) -> bool {
        scheduler::tasks().contains(&(id, TaskState::Blocked))
    }

    #[ktest]
    fn a_true_condition_does_not_block() {
        let queue = WaitQueue::new();
        let mut checks = 0;
        queue.wait_until(|| {
            checks += 1;
            true
        });
        assert_eq!(checks, 1);
    }

    #[ktest]
    fn a_blocked_thread_does_not_run_until_woken_up() {
        let event = Arc::new(Event::default());
        let handle = scheduler::spawn({
            let event = Arc::clone(&event);
            move || event.wait()
        });
        let id = handle.id();
        wait_until_blocked(id);

        // Longer than a time slice: the thread would have been selected to run
        // if it was runnable. The condition being true is not enough.
        event.happened.store(true, Ordering::SeqCst);
        wait::for_duration(Duration::from_millis(100));
        assert!(is_blocked(id));
        assert_eq!(event.checks(), 1, "The blocked thread ran");

        event.queue.wake_all();
        assert_eq!(handle.join(), Ok(()));
        assert_eq!(event.checks(), 2);
    }

    #[ktest]
    fn a_thread_woken_up_too_early_blocks_again() {
        let event = Arc::new(Event::default());
        let handle = scheduler::spawn({
            let event = Arc::clone(&event);
            move || event.wait()
        });
        let id = handle.id();
        wait_until_blocked(id);

        event.queue.wake_all();
        assert!(wait::until(Duration::from_secs(1), || event.checks() == 2));
        wait_until_blocked(id);
        assert!(!handle.is_finished());

        event.happened.store(true, Ordering::SeqCst);
        event.queue.wake_all();
        assert_eq!(handle.join(), Ok(()));
    }

    /// The wake-up happens in the middle of the blocking: after the thread
    /// entered the queue, but before it gave up its CPU. If it was lost, the
    /// test would time out.
    #[ktest]
    fn a_wake_up_before_the_thread_leaves_its_cpu_is_not_lost() {
        let queue = WaitQueue::new();
        // The preemption is disabled, so that the thread cannot leave its CPU
        // before it is woken up: nobody else would wake it up.
        let task = preempt::without(|| {
            let task = queue.enqueue_unless(&mut || false).unwrap();
            assert_eq!(*task.state().lock(), TaskState::Blocking);
            queue.wake_all();
            assert_eq!(*task.state().lock(), TaskState::Running);
            task
        });
        scheduler::block_current(&task);
    }

    #[ktest(should_panic(expected = "preemption disabled"))]
    fn waiting_with_the_preemption_disabled_panics() {
        preempt::without(|| WaitQueue::new().wait_until(|| true));
    }

    #[ktest]
    fn wake_all_wakes_up_every_waiting_thread() {
        const THREADS: usize = 8;
        let event = Arc::new(Event::default());
        let threads = thread::spawn_many(THREADS, {
            let event = Arc::clone(&event);
            move |_| event.wait()
        });
        assert!(wait::until(Duration::from_secs(1), || {
            event.checks() == THREADS
        }));

        event.happened.store(true, Ordering::SeqCst);
        event.queue.wake_all();
        threads.join();
    }

    /// Pairs of threads take turns: each one blocks until the other gives it
    /// the turn, so the wake-ups race with the blocking on other processors. A
    /// lost wake-up makes the test time out, and a thread made runnable twice
    /// makes the kernel panic.
    #[ktest(smp)]
    fn wake_ups_from_other_processors_are_never_lost() {
        const TURNS: usize = 500;

        #[derive(Default)]
        struct Pair {
            queue: WaitQueue,
            turn: AtomicUsize,
        }

        let pairs: Arc<[Pair]> = (0..smp::cpu_count()).map(|_| Pair::default()).collect();
        thread::spawn_many(2 * pairs.len(), {
            let pairs = Arc::clone(&pairs);
            move |index| {
                let pair = &pairs[index / 2];
                let player = index % 2;
                for _ in 0..TURNS {
                    pair.queue
                        .wait_until(|| pair.turn.load(Ordering::SeqCst) % 2 == player);
                    pair.turn.fetch_add(1, Ordering::SeqCst);
                    pair.queue.wake_all();
                }
            }
        })
        .join();

        for pair in pairs.iter() {
            assert_eq!(pair.turn.load(Ordering::SeqCst), 2 * TURNS);
        }
    }
}
