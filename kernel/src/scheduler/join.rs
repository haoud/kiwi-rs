//! Waiting for a kernel thread to terminate, like `std::thread::JoinHandle`.
//!
//! [`spawn`](super::spawn) returns a [`JoinHandle`], used to wait for the
//! thread and to get the value returned by its closure. The handle does not
//! keep the task alive: it only shares with it a [`Completion`], which the
//! scheduler signals once the task is removed and its memory is freed. A thread
//! that joins another one is blocked until then.
//!
//! Unlike in `std`, a panic is not reported by [`JoinHandle::join`]: it stops
//! the whole kernel. A thread killed by a CPU fault is reported instead.
use alloc::sync::Arc;

use crate::{
    library::{lock::spin::Spinlock, wait::WaitQueue},
    scheduler::{
        preempt,
        task::{Task, TaskState},
    },
};

/// How a task terminated, shared between the task and its [`JoinHandle`].
#[derive(Debug)]
pub(crate) struct Completion {
    /// The final state of the task, or `None` as long as it exists.
    state: Spinlock<Option<TaskState>>,

    /// The threads waiting for the task to terminate.
    waiters: WaitQueue,
}

impl Completion {
    /// Creates the completion of a task that has not terminated.
    pub(crate) const fn new() -> Self {
        Self {
            state: Spinlock::new(None),
            waiters: WaitQueue::new(),
        }
    }

    /// Records that the task terminated in the given state, and wakes up the
    /// threads waiting for it. It must be called once the task no longer
    /// exists.
    pub(crate) fn finish(&self, state: TaskState) {
        debug_assert!(state.is_terminated());
        *self.state.lock() = Some(state);
        self.waiters.wake_all();
    }

    /// Blocks the current thread until the task has terminated.
    fn wait(&self) {
        self.waiters.wait_until(|| self.state().is_some());
    }

    /// Returns the final state of the task, if it has terminated.
    fn state(&self) -> Option<TaskState> {
        *self.state.lock()
    }
}

/// Why a thread did not return a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinError {
    /// The thread was killed by the kernel, because of a CPU fault.
    Killed,

    /// The thread exited with [`arch::thread::exit`](crate::arch::thread::exit)
    /// before its closure returned.
    Exited,
}

/// A handle to wait for a kernel thread to terminate. Dropping it detaches the
/// thread, which keeps running.
#[derive(Debug)]
pub struct JoinHandle<T> {
    /// The identifier of the task of the thread.
    id: usize,

    /// How the thread terminated, once it has.
    completion: Arc<Completion>,

    /// The value returned by the thread, written by the thread before it
    /// exits.
    value: Arc<Spinlock<Option<T>>>,
}

impl<T> JoinHandle<T> {
    /// Returns the identifier of the task of the thread, as returned by
    /// [`current_task_id`](super::current_task_id) in the thread.
    #[must_use]
    pub fn id(&self) -> usize {
        self.id
    }

    /// Returns true if the thread has terminated: its task no longer exists,
    /// and [`join`](Self::join) returns without waiting.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.completion.state().is_some()
    }

    /// Waits for the thread to terminate, and returns the value returned by
    /// its closure. The task of the thread no longer exists once this function
    /// returns: it is not counted by [`task_count`](super::task_count), and
    /// its kernel stack has been freed.
    ///
    /// The calling thread is blocked while it waits.
    ///
    /// # Errors
    /// Returns an error if the thread terminated without returning a value:
    /// it was killed, or it exited before the end of its closure.
    ///
    /// # Panics
    /// Panics if the interrupts or the preemption are disabled, or if it has
    /// to wait and is not called from a thread.
    pub fn join(self) -> Result<T, JoinError> {
        // Checked even if the thread has already finished, so that a misuse
        // does not depend on the timing.
        assert!(
            preempt::enabled(),
            "Joining a thread with the interrupts or the preemption disabled"
        );
        self.completion.wait();
        if self.completion.state() == Some(TaskState::Killed) {
            return Err(JoinError::Killed);
        }
        self.value.lock().take().ok_or(JoinError::Exited)
    }

    /// Creates the handle of a task, whose thread writes its result in
    /// `value`.
    pub(super) fn new(task: &Task, value: Arc<Spinlock<Option<T>>>) -> Self {
        Self {
            id: usize::from(task.id().clone()),
            completion: Arc::clone(task.completion()),
            value,
        }
    }
}

/// Tests of the join handles. The expectations come from the contract of
/// `std::thread::JoinHandle`, and from the documentation of [`JoinHandle`] for
/// what differs (killed threads).
#[cfg(test)]
mod tests {
    use alloc::{string::String, sync::Arc};
    use core::sync::atomic::{AtomicBool, Ordering};

    use super::JoinError;
    use crate::{
        arch,
        scheduler::{self, task::TaskState},
        test::{ktest, wait},
        time::duration::Duration,
    };

    /// Returns true if a task with this identifier exists.
    fn exists(id: usize) -> bool {
        scheduler::tasks().iter().any(|&(task, _)| task == id)
    }

    #[ktest]
    fn join_returns_the_value_of_the_closure() {
        assert_eq!(scheduler::spawn(|| 6 * 7).join(), Ok(42));
        let text = scheduler::spawn(|| String::from("kiwi")).join();
        assert_eq!(text.as_deref(), Ok("kiwi"));
    }

    #[ktest]
    fn the_handle_gives_the_identifier_of_the_thread() {
        let handle = scheduler::spawn(scheduler::current_task_id);
        let id = handle.id();
        assert_eq!(handle.join(), Ok(Some(id)));
    }

    #[ktest]
    fn a_thread_is_finished_only_once_it_has_terminated() {
        let release = Arc::new(AtomicBool::new(false));
        let handle = scheduler::spawn({
            let release = Arc::clone(&release);
            move || {
                while !release.load(Ordering::SeqCst) {
                    scheduler::schedule();
                }
            }
        });
        let id = handle.id();
        scheduler::schedule();
        assert!(!handle.is_finished());
        assert!(exists(id));

        release.store(true, Ordering::SeqCst);
        while !handle.is_finished() {
            scheduler::schedule();
        }
        assert!(!exists(id), "A finished thread still has a task");
        assert_eq!(handle.join(), Ok(()));
    }

    #[ktest]
    fn the_task_no_longer_exists_once_joined() {
        let handle = scheduler::spawn(|| ());
        let id = handle.id();
        assert_eq!(handle.join(), Ok(()));
        assert!(!exists(id));
    }

    #[ktest]
    fn a_thread_is_blocked_while_it_joins_another_one() {
        let release = Arc::new(AtomicBool::new(false));
        let target = scheduler::spawn({
            let release = Arc::clone(&release);
            move || {
                while !release.load(Ordering::SeqCst) {
                    scheduler::schedule();
                }
            }
        });
        let joiner = scheduler::spawn(move || target.join());
        let id = joiner.id();
        assert!(
            wait::until(Duration::from_secs(1), || {
                scheduler::tasks().contains(&(id, TaskState::Blocked))
            }),
            "The joining thread is not blocked"
        );

        release.store(true, Ordering::SeqCst);
        assert_eq!(joiner.join(), Ok(Ok(())));
    }

    #[ktest]
    fn join_reports_a_killed_thread() {
        let handle = scheduler::spawn(|| {
            // SAFETY: The instruction only raises an exception.
            unsafe { core::arch::asm!("ud2") };
        });
        assert_eq!(handle.join(), Err(JoinError::Killed));
    }

    #[ktest]
    fn join_reports_a_thread_that_exits_before_returning() {
        let handle = scheduler::spawn(|| -> u32 { arch::thread::exit() });
        assert_eq!(handle.join(), Err(JoinError::Exited));
    }

    #[ktest]
    fn a_thread_spawned_from_a_function_can_be_joined() {
        fn exit() -> ! {
            arch::thread::exit()
        }
        assert_eq!(scheduler::spawn_fn(exit).join(), Ok(()));
    }

    #[ktest]
    fn a_detached_thread_keeps_running() {
        let ran = Arc::new(AtomicBool::new(false));
        let handle = scheduler::spawn({
            let ran = Arc::clone(&ran);
            move || ran.store(true, Ordering::SeqCst)
        });
        let id = handle.id();
        drop(handle);
        // The thread runs, and is removed like any other.
        while exists(id) {
            scheduler::schedule();
        }
        assert!(ran.load(Ordering::SeqCst));
    }

    #[ktest(should_panic(expected = "preemption disabled"))]
    fn joining_with_the_preemption_disabled_panics() {
        let handle = scheduler::spawn(|| ());
        crate::scheduler::preempt::without(|| handle.join()).ok();
    }
}
