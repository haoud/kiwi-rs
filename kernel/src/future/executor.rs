use alloc::{
    boxed::Box,
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};
use core::cell::LazyCell;

use macros::per_cpu;

use crate::{
    future::{self, task::LocalTask},
    library::lock::spin::Spinlock,
};

/// The queue of the tasks that are ready to be polled.
///
/// A task can be woken up from an interrupt handler, so pushing into this
/// queue must never allocate: the deque always has room for every identifier
/// that can be pushed into it. An identifier is pushed at most once until its
/// task is polled again (see the `queued` flag of [`LocalWaker`]), and never
/// after its task has completed (see [`LocalWaker::retire`]). The queue can
/// therefore hold at most one identifier per task that has not completed,
/// plus one stale identifier per completed task that was woken up during its
/// last poll, until the executor pops it. This number is counted in `slots`,
/// and the capacity of the deque is reserved for it when a task is spawned,
/// where allocating is fine.
///
/// [`LocalWaker`]: crate::future::waker::LocalWaker
/// [`LocalWaker::retire`]: crate::future::waker::LocalWaker::retire
struct ReadyQueue {
    /// The identifiers of the tasks that are ready to be polled, in the order
    /// they were woken up.
    ids: VecDeque<future::task::Identifier>,

    /// The number of identifiers that can be in `ids` at the same time. The
    /// capacity of `ids` is never lower than this number.
    slots: usize,
}

impl ReadyQueue {
    /// Creates an empty queue.
    const fn new() -> Self {
        Self {
            ids: VecDeque::new(),
            slots: 0,
        }
    }

    /// Releases the slot of a task whose identifier cannot be pushed into the
    /// queue anymore. The capacity of the deque is kept, so that the next
    /// spawned tasks reuse it without allocating again.
    fn release_slot(&mut self) {
        debug_assert!(self.slots > 0, "Released more slots than reserved");
        self.slots -= 1;
    }
}

/// A per-CPU executor that drives kernel futures to completion. Each CPU has
/// its own executor, and a future spawned on a CPU will always be polled on
/// that same CPU, which avoids any synchronization between CPUs when polling
/// futures and keeps the data used by a future hot in the CPU caches.
///
/// However, a future can be woken up from any CPU (or from an interrupt
/// handler) since the wakers only push the identifier of the task into the
/// ready queue of the executor that owns the task.
pub struct LocalExecutor {
    /// The tasks that are ready to be polled. A task is pushed into this queue
    /// when it is spawned and every time it is woken up by its waker.
    ready: Spinlock<ReadyQueue>,

    /// All the tasks owned by this executor that have not completed yet. A
    /// task is temporarily removed from this map while it is being polled, so
    /// that the lock is not held during the poll. This allows a future to
    /// spawn new tasks on the same executor without deadlocking.
    tasks: Spinlock<BTreeMap<future::task::Identifier, LocalTask>>,
}

impl LocalExecutor {
    /// Creates a new executor without any task.
    #[must_use]
    pub fn new() -> Self {
        Self {
            ready: Spinlock::new(ReadyQueue::new()),
            tasks: Spinlock::new(BTreeMap::new()),
        }
    }

    /// Adds a new task to this executor and immediately marks it as ready to
    /// be polled.
    ///
    /// This reserves room in the ready queue for the new task, so that waking
    /// it up later never allocates. It must therefore not be called from an
    /// interrupt handler.
    pub fn spawn(self: &Arc<Self>, future: impl Future<Output = ()> + Send + 'static) {
        let task = LocalTask::new(Arc::clone(self), Box::pin(future));
        let id = task.id();

        self.tasks.lock().insert(id, task);

        let mut ready = self.ready.lock();
        ready.slots += 1;
        let additional = ready.slots - ready.ids.len();
        ready.ids.reserve(additional);
        ready.ids.push_back(id);
    }

    /// Pushes the identifier of a task woken up by its waker into the ready
    /// queue. This never allocates, so it can be called from an interrupt
    /// handler.
    ///
    /// # Panics
    /// In debug builds, panics if no room was reserved for the identifier,
    /// which would mean that a waker pushed its task twice before it was
    /// polled, or after it completed.
    pub(super) fn push_ready(&self, id: future::task::Identifier) {
        let mut ready = self.ready.lock();
        debug_assert!(
            ready.ids.len() < ready.slots && ready.ids.len() < ready.ids.capacity(),
            "No room reserved in the ready queue for task {id}"
        );
        ready.ids.push_back(id);
    }

    /// Returns true if at least one task is waiting to be polled.
    #[must_use]
    pub fn has_ready_tasks(&self) -> bool {
        !self.ready.lock().ids.is_empty()
    }

    /// Polls all the tasks that are ready at the time this function is called.
    ///
    /// Tasks that are woken up during this run (including a task that wakes
    /// itself up) will only be polled during the next run. This bounds the
    /// time spent in this function and prevents a task that always wakes
    /// itself up from starving the threads of this CPU.
    pub fn run(&self) -> ThreadAction {
        let pending = self.ready.lock().ids.len();

        for _ in 0..pending {
            let Some(id) = self.ready.lock().ids.pop_front() else {
                break;
            };

            // The task has already completed if it was woken up during its
            // last poll: this stale identifier is ignored, and its slot in the
            // ready queue is released since it cannot be pushed again.
            let Some(mut task) = self.tasks.lock().remove(&id) else {
                self.ready.lock().release_slot();
                continue;
            };

            // Poll the task without holding any lock, and put it back into
            // the task list if it has not completed yet. If it has completed,
            // the task is dropped here, along with its future. Its slot in
            // the ready queue is released now, unless its identifier is still
            // in the queue: the slot is then released when it is popped.
            if task.poll().is_pending() {
                self.tasks.lock().insert(id, task);
            } else if !task.retire() {
                self.ready.lock().release_slot();
            }
        }

        ThreadAction::Continue
    }
}

impl Default for LocalExecutor {
    fn default() -> Self {
        Self::new()
    }
}

/// The action that the scheduler should take for the current thread after
/// the executor has been run.
pub enum ThreadAction {
    /// The current thread can continue its execution.
    Continue,

    /// The current thread must be blocked until an event wakes it up. This is
    /// not produced yet, but will be used when the kernel work of a thread
    /// (e.g. a syscall) is executed as a future: the thread will sleep until
    /// the future completes.
    Sleep,

    /// A fatal error occurred while executing a future. Since the kernel is
    /// compiled with `panic = "abort"`, this is not produced yet either.
    Abort,
}

/// The executor of the current CPU. It is lazily created the first time it is
/// used, because per-CPU variables are initialized before the heap is set up.
#[per_cpu]
static EXECUTOR: LazyCell<Arc<LocalExecutor>> = LazyCell::new(|| Arc::new(LocalExecutor::new()));

/// Spawns a new kernel task on the executor of the current CPU. The task will
/// always be polled on this CPU, the next time the executor runs.
pub fn spawn(future: impl Future<Output = ()> + Send + 'static) {
    EXECUTOR.local().spawn(future);
}

/// Returns true if the executor of the current CPU has tasks ready to be
/// polled.
#[must_use]
pub fn has_ready_tasks() -> bool {
    EXECUTOR.local().has_ready_tasks()
}

/// Runs the executor of the current CPU, polling all tasks that are ready to
/// make progress. See [`LocalExecutor::run`] for more details.
///
/// The per-CPU guard is dropped before polling the tasks, so futures are
/// running with interrupts enabled and does not hold any lock on the executor.
#[must_use]
pub fn run() -> ThreadAction {
    let executor = Arc::clone(&EXECUTOR.local());
    executor.run()
}

#[cfg(test)]
mod tests {
    use alloc::{sync::Arc, vec::Vec};
    use core::task::{Poll, Waker};

    use super::LocalExecutor;
    use crate::{library::lock::spin::Spinlock, test::ktest};

    /// Returns the length, the capacity and the reserved slots of the ready
    /// queue of an executor.
    fn queue(executor: &LocalExecutor) -> (usize, usize, usize) {
        let ready = executor.ready.lock();
        (ready.ids.len(), ready.ids.capacity(), ready.slots)
    }

    /// Spawns a task that never completes and stores its waker in the
    /// returned slot.
    fn spawn_pending(executor: &Arc<LocalExecutor>) -> Arc<Spinlock<Option<Waker>>> {
        let waker = Arc::new(Spinlock::new(None));
        executor.spawn({
            let waker = Arc::clone(&waker);
            core::future::poll_fn(move |cx| {
                *waker.lock() = Some(cx.waker().clone());
                Poll::<()>::Pending
            })
        });
        waker
    }

    #[ktest]
    fn waking_up_every_task_does_not_grow_the_ready_queue() {
        let executor = Arc::new(LocalExecutor::new());
        let wakers: Vec<_> = (0..100).map(|_| spawn_pending(&executor)).collect();
        let _ = executor.run();

        let (len, capacity, slots) = queue(&executor);
        assert_eq!((len, slots), (0, 100));
        assert!(capacity >= 100);

        // Duplicated wake-ups must not push the tasks twice either.
        for _ in 0..2 {
            for waker in &wakers {
                waker.lock().as_ref().unwrap().wake_by_ref();
            }
        }
        assert_eq!(
            queue(&executor),
            (100, capacity, 100),
            "Waking up the tasks reallocated the ready queue"
        );
    }

    #[ktest]
    fn completed_task_releases_its_slot_and_is_never_queued_again() {
        let executor = Arc::new(LocalExecutor::new());
        let kept = Arc::new(Spinlock::new(None::<Waker>));

        // A task that wakes itself up during its last poll, which leaves a
        // stale identifier in the ready queue.
        executor.spawn({
            let kept = Arc::clone(&kept);
            core::future::poll_fn(move |cx| {
                cx.waker().wake_by_ref();
                *kept.lock() = Some(cx.waker().clone());
                Poll::Ready(())
            })
        });

        let _ = executor.run();
        let (len, _, slots) = queue(&executor);
        assert_eq!(len, 1, "The stale identifier was not queued");
        assert_eq!(slots, 1, "The slot was released too early");

        let _ = executor.run();
        let (len, _, slots) = queue(&executor);
        assert_eq!((len, slots), (0, 0));

        // A waker kept after the completion of its task never queues it.
        kept.lock().as_ref().unwrap().wake_by_ref();
        assert!(!executor.has_ready_tasks());
        assert_eq!(queue(&executor).2, 0);
    }

    #[ktest]
    fn completed_task_without_wake_up_releases_its_slot() {
        let executor = Arc::new(LocalExecutor::new());
        executor.spawn(async {});
        assert_eq!(queue(&executor).2, 1);
        let _ = executor.run();
        let (len, capacity, slots) = queue(&executor);
        assert_eq!((len, slots), (0, 0));

        // The capacity is kept and reused by the next spawned task.
        executor.spawn(async {});
        assert_eq!(queue(&executor), (1, capacity, 1));
    }
}
