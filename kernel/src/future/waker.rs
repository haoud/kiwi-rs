use core::sync::atomic::{AtomicBool, Ordering};

use alloc::sync::Arc;

use crate::future::{self, executor::LocalExecutor};

/// A waker that can wake up a task.
pub struct LocalWaker {
    /// The executor that owns the task to wake up.
    executor: Arc<LocalExecutor>,

    /// Whether the task is already in the ready queue of its executor. This
    /// avoids pushing the same task multiple times into the ready queue if it
    /// is woken up several times before being polled.
    queued: AtomicBool,

    /// The identifier of the task to wake up.
    id: future::task::Identifier,
}

impl LocalWaker {
    /// Create a new waker.
    #[must_use]
    pub fn new(executor: Arc<LocalExecutor>, id: future::task::Identifier) -> Self {
        LocalWaker {
            executor,
            queued: AtomicBool::new(false),
            id,
        }
    }

    /// Returns the executor that owns the task to wake up.
    #[must_use]
    pub fn executor(&self) -> &Arc<LocalExecutor> {
        &self.executor
    }

    /// Returns the identifier of the task to wake up.
    #[must_use]
    pub fn id(&self) -> future::task::Identifier {
        self.id
    }

    /// Marks the task as no longer being in the ready queue. This must be
    /// called by the executor right before polling the task.
    pub fn clear_queued(&self) {
        self.queued.store(false, Ordering::Release);
    }

    /// Marks the task as completed: this waker will never push its task into
    /// the ready queue again, even if a clone of it is kept and woken up long
    /// after the task has completed. This must be called by the executor once
    /// the task has completed.
    ///
    /// Returns true if the identifier of the task may still be in the ready
    /// queue, because the task was woken up during its last poll. The executor
    /// then finds this stale identifier and ignores it.
    #[must_use]
    pub fn retire(&self) -> bool {
        self.queued.swap(true, Ordering::AcqRel)
    }
}

impl alloc::task::Wake for LocalWaker {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        // This can run in an interrupt handler (e.g. a timer callback), so it
        // must never allocate: the `queued` flag ensures that the identifier
        // is pushed at most once until the task is polled again, and never
        // after the task has completed, which is what the executor relies on
        // to reserve room for it in advance (see `LocalExecutor::push_ready`).
        if !self.queued.swap(true, Ordering::AcqRel) {
            self.executor.push_ready(self.id);
        }
    }
}
