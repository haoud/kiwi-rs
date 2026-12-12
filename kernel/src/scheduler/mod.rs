use alloc::{boxed::Box, sync::Arc, vec::Vec};
use core::cell::Cell;

use macros::{init, per_cpu};

use crate::{
    arch::{self, thread::KernelThreadStart},
    future::{self, executor::ThreadAction},
    library::lock::spin::Spinlock,
    scheduler::task::{Task, TaskState, ThreadFn},
    time::{duration::Duration, instant::Instant},
};

pub mod join;
pub mod load;
pub mod policy;
pub mod preempt;
pub mod task;

pub use join::{JoinError, JoinHandle};

/// A trait that defines the behavior of a scheduler policy. A scheduler policy
/// is responsible for determining which task to run next and how to manage the
/// state of tasks in the system. The policy is set during kernel initialization
/// and is used by the scheduler to make scheduling decisions.
///
/// The policy is protected by a global lock shared by all CPUs, so it never
/// runs a task itself: it only makes decisions, and the generic scheduler code
/// runs the task without holding the policy lock. Every time the running task
/// traps back into the scheduler (at least once per timer tick), the policy is
/// informed of the time consumed by the task through [`Policy::task_tick`] and
/// decides whether the task should be preempted. This allows to implement
/// many kinds of policies with the same interface:
/// - A round-robin policy preempts the task once its time slice is consumed.
/// - A priority-based policy preempts the task as soon as a task with a higher
///   priority has become runnable.
/// - A fair policy (e.g. CFS or EEVDF) updates the virtual runtime of the task
///   and preempts it when another task has an earlier virtual deadline.
pub trait Policy {
    /// Called when a task becomes runnable (newly created, woken up or
    /// preempted). The task must be returned later by [`Policy::next_task`].
    fn task_runnable(&mut self, task: Arc<Task>);

    /// Called when a task is blocked and can no longer be run until it
    /// becomes runnable again.
    fn task_blocked(&mut self, task: Arc<Task>);

    /// Called when a task has terminated and will never run again.
    fn task_terminated(&mut self, task: Arc<Task>);

    /// Selects the next task to run on the current CPU, removing it from the
    /// runnable tasks of the policy, or returns `None` if there is no task to
    /// run.
    fn next_task(&mut self) -> Option<Arc<Task>>;

    /// Called every time the running task traps back into the scheduler, with
    /// information about the time it has consumed. Returns whether the task
    /// should keep running or be preempted.
    ///
    /// This function is called very frequently, so it should be fast.
    fn task_tick(&mut self, task: &Arc<Task>, tick: &TaskSlice) -> Preemption;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskSlice {
    /// The current time.
    now: Instant,

    /// The time when the task was selected to run on this CPU.
    start: Instant,

    /// The time consumed by the task since the previous tick, or since it
    /// started to run if this is the first tick. This is useful for policies
    /// that account the runtime of tasks (e.g. virtual runtime).
    delta: Duration,

    /// The time consumed by the task since it was selected to run on this
    /// CPU. This is useful for policies that use time slices.
    elapsed: Duration,
}

impl TaskSlice {
    #[must_use]
    pub fn new() -> Self {
        let now = Instant::now();
        Self {
            now,
            start: now,
            delta: Duration::ZERO,
            elapsed: Duration::ZERO,
        }
    }

    pub fn update(&mut self, now: Instant) {
        let delta = now.duration_since(self.now);
        let elapsed = now.duration_since(self.start);
        self.now = now;
        self.delta = delta;
        self.elapsed = elapsed;
    }

    /// Returns the time when the task was interrupted and returned to the
    /// scheduler, which is more or less the current time.
    #[must_use]
    pub fn now(&self) -> Instant {
        self.now
    }

    /// Returns the time when the task was selected to run on this CPU.
    #[must_use]
    pub fn start(&self) -> Instant {
        self.start
    }

    /// Returns the time consumed by the task since the previous tick, or since
    /// it started to run if this is the first tick.
    #[must_use]
    pub fn delta(&self) -> Duration {
        self.delta
    }

    /// Returns the time consumed by the task since it was selected to run on
    /// this CPU.
    #[must_use]
    pub fn elapsed(&self) -> Duration {
        self.elapsed
    }
}

impl Default for TaskSlice {
    fn default() -> Self {
        Self::new()
    }
}

/// The decision made by the policy each time the running task traps back into
/// the scheduler.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Preemption {
    /// The task can continue to run on this CPU.
    Continue,

    /// The task must be preempted: it will be put back into the runnable
    /// tasks of the policy, and another task will be selected.
    Preempt,
}

/// A global list of all tasks that currently exist in the system. This list
/// is used for tracking and managing tasks.
static TASKS: Spinlock<Vec<Arc<Task>>> = Spinlock::new(Vec::new());

/// A global scheduler policy that determines how tasks are scheduled and
/// executed. This policy is set during kernel initialization and is used by
/// the scheduler to determine which task to run next.
static POLICY: Spinlock<Option<Box<dyn Policy + Send + Sync>>> = Spinlock::new(None);

/// The current task that is running on this CPU.
#[per_cpu]
static CURRENT_TASK: Spinlock<Option<Arc<Task>>> = Spinlock::new(None);

/// A flag indicating whether the current task needs to be rescheduled.
#[per_cpu]
static NEED_RESCHEDULE: Cell<bool> = Cell::new(false);

/// Sets up the scheduler
///
/// # Safety
/// This function should only be called from the kernel initialization code
/// once, before any threads are created or scheduled
#[init]
pub unsafe fn setup() {
    POLICY
        .lock()
        .replace(Box::new(policy::rr::RoundRobin::new()));
}

/// Spawns a new kernel thread that will execute the given function. The
/// returned handle can be used to wait for the thread to exit, or dropped.
///
/// # Panics
/// This function panics if there is no scheduler policy set, which indicates
/// that the scheduler has not been properly initialized or configured.
pub fn spawn_fn(function: ThreadFn) -> JoinHandle<()> {
    let task = Task::new(arch::thread::Thread::kernel(function));
    // The function never returns: there is no value to wait for.
    let handle = JoinHandle::new(&task, Arc::new(Spinlock::new(Some(()))));
    add_task(task);
    handle
}

/// Spawns a new kernel thread that will execute the given closure. The
/// returned handle can be used to wait for the thread and get the value
/// returned by the closure, or dropped to let the thread run on its own.
///
/// # Panics
/// This function panics if there is no scheduler policy set, which indicates
/// that the scheduler has not been properly initialized or configured.
pub fn spawn<F, T>(f: F) -> JoinHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let value = Arc::new(Spinlock::new(None));
    let result = Arc::clone(&value);
    let closure = move || {
        let output = f();
        result.lock().set(Some(output));
    };
    let task = Task::new(arch::thread::Thread::from_closure(
        kthread_runner,
        Box::new(closure),
    ));
    let handle = JoinHandle::new(&task, value);
    add_task(task);
    handle
}

/// Returns the number of tasks that currently exist in the system. A
/// terminated task stops being counted only once its memory, including its
/// kernel stack, has been freed.
#[must_use]
pub fn task_count() -> usize {
    TASKS.lock().len()
}

/// Returns the identifier of the task running on the current CPU, if any.
#[must_use]
pub fn current_task_id() -> Option<usize> {
    CURRENT_TASK
        .local()
        .lock()
        .as_ref()
        .map(|task| usize::from(task.id().clone()))
}

/// Returns the identifier of the task running on the current CPU, if any and
/// if it can be known without waiting: `None` is also returned if the current
/// task is locked. This is meant for the code that cannot wait for a lock,
/// such as an exception handler that may have interrupted the owner of the
/// lock on the same CPU.
#[must_use]
pub fn try_current_task_id() -> Option<usize> {
    CURRENT_TASK
        .local()
        .try_lock()?
        .as_ref()
        .map(|task| usize::from(task.id().clone()))
}

/// Returns the identifier and the state of every task that currently exists
/// in the system.
#[must_use]
pub fn tasks() -> Vec<(usize, TaskState)> {
    TASKS
        .lock()
        .iter()
        .map(|task| (usize::from(task.id().clone()), *task.state().lock()))
        .collect()
}

/// Changes the state of the current task to the given state. Be careful
/// when using this function, as changing the state of the current task can
/// lead to unexpected behavior if not done correctly...
///
/// # Panics
/// This function panics if there is no current task, which indicates that the
/// scheduler is not running or has not been properly initialized.
pub fn change_current_task_state(state: TaskState) {
    CURRENT_TASK
        .local()
        .lock()
        .as_mut()
        .expect("No current task to change state for")
        .state()
        .lock()
        .set(state);
}

/// Sets the flag indicating that the current task needs to be rescheduled.
/// This does not immediately cause a context switch, but rather sets a flag
/// that will be checked by the scheduler at the next opportunity: when the
/// current task traps, or returns to the scheduler on its own, as it does
/// when it drops its last preemption guard (see [`preempt`]).
pub fn set_need_reschedule(reschedule: bool) {
    NEED_RESCHEDULE.local().set(reschedule);
}

/// Returns true if the current task needs to be rescheduled, false otherwise.
#[must_use]
pub fn need_reschedule() -> bool {
    NEED_RESCHEDULE.local().get()
}

/// Schedules the next task to run.
///
/// This function sets the `NEED_RESCHEDULE` flag to true and then returns to
/// the scheduler immediately (see [`arch::thread::yield_now`]), which puts the
/// current task back into the runnable tasks of the policy. It returns once
/// the task is selected to run again.
///
/// # Panics
/// This function panics if interrupts are not enabled, which indicates that
/// the scheduler cannot safely perform a context switch at this time because
/// the caller is in a critical section or has disabled interrupts for some
/// other reason that can make a context switch unsafe. It also panics if a
/// preemption guard is alive (see [`preempt::enabled`], which checks both),
/// or if it is not called from a thread.
pub fn schedule() {
    assert!(
        preempt::enabled(),
        "Rescheduling with the interrupts or the preemption disabled"
    );
    // A timer interrupt may serve the request before the thread yields: it
    // then yields once for nothing, which is harmless.
    set_need_reschedule(true);
    arch::thread::yield_now();
}

/// Marks the current task as [`TaskState::Blocking`], and returns it so that
/// it can be woken up with [`wake`]. The thread keeps running until it calls
/// [`block_current`]. This is the low-level part of blocking: use a
/// [`WaitQueue`](crate::library::wait::WaitQueue) to block a thread.
///
/// The caller must make the returned task reachable by whoever wakes it up
/// before that thread can look for it: once blocked, a thread that nobody can
/// wake up never runs again.
///
/// # Panics
/// This function panics if there is no current task.
pub(crate) fn prepare_to_block() -> Arc<Task> {
    let task = Arc::clone(
        CURRENT_TASK
            .local()
            .lock()
            .as_ref()
            .expect("No current task to block"),
    );
    task.state().lock().block();
    task
}

/// Gives up the CPU until the current task, returned by [`prepare_to_block`],
/// is woken up. Returns immediately if it has already been.
///
/// Like [`schedule`], this returns to the scheduler immediately.
///
/// # Panics
/// This function panics if the interrupts or the preemption are disabled, since
/// the thread could never leave its CPU. It also panics if it has to block and
/// is not called from a thread.
pub(crate) fn block_current(task: &Task) {
    assert!(
        preempt::enabled(),
        "Blocking with the interrupts or the preemption disabled"
    );
    loop {
        // The interrupts are disabled so that the request is made to the CPU
        // that runs the thread: it cannot move in between.
        let blocking = arch::irq::without(|| {
            let blocking = *task.state().lock() == TaskState::Blocking;
            if blocking {
                set_need_reschedule(true);
            }
            blocking
        });

        // Once the thread has left the CPU, it only runs again after being
        // woken up, so it is not blocking anymore.
        if !blocking {
            break;
        }
        // A timer interrupt may serve the request before the thread yields: it
        // is then already woken up, and yields once for nothing.
        arch::thread::yield_now();
    }
}

/// Wakes up a task that is blocking or blocked, and does nothing otherwise.
///
/// This must not be called from an interrupt handler, since giving a task back
/// to the policy may allocate memory.
///
/// # Panics
/// This function panics if there is no scheduler policy set.
pub(crate) fn wake(task: &Arc<Task>) {
    let mut state = task.state().lock();
    if state.wake() {
        POLICY
            .lock()
            .as_mut()
            .expect("No scheduler policy set")
            .task_runnable(Arc::clone(task));
    }
}

/// Returns the next runnable task from the scheduler policy. If there are no
/// runnable tasks, this function will block until one becomes available. The
/// returned task will have its state changed to `Running` before being
/// returned to the caller.
///
/// While there is no runnable task, the executor of the current CPU is run so
/// that kernel futures can make progress even if no thread is running on this
/// CPU. If supported by the architecture, this function will then put the CPU
/// into a low-power state until an interrupt occurs in order to save power and
/// reduce heat generation, unless the executor still has ready tasks.
///
/// # Panics
/// This function panics if there is no scheduler policy set, which indicates
/// that the scheduler has not been properly initialized or configured.
pub fn get_runnable_task() -> Arc<Task> {
    loop {
        // The policy is unlocked before the state of the task is locked:
        // `wake` takes these two locks in the other order.
        let next = POLICY
            .lock()
            .as_mut()
            .expect("No scheduler policy set")
            .next_task();
        if let Some(thread) = next {
            thread.state().lock().running();
            break thread;
        }

        // There is no thread to run on this CPU: Use this time to run the
        // kernel futures. There is no current thread, so the returned action
        // is meaningless and is ignored.
        let _ = future::executor::run();
        if !future::executor::has_ready_tasks() {
            load::idle_wait();
        }
    }
}

/// Runs the given thread until it needs to be rescheduled. This function is
/// responsible for executing the thread's code and managing deferred work,
/// and lets the scheduler policy decide when the thread must be preempted.
///
/// The policy lock is never held while the thread is running, but only for
/// the short time needed by the policy to make its decision after each trap.
/// Otherwise, the lock would be held for the whole execution of the thread,
/// preventing the other CPUs from scheduling their own threads (and running
/// their executor), and deadlocking if the thread tries to spawn a thread.
///
/// Since each CPU receives a periodic timer interrupt, the thread traps at
/// least once per timer tick, so the policy can preempt it with the precision
/// of a tick, on the CPU that is actually running it. A thread can also trap
/// on its own, to give up the CPU without waiting (see [`schedule`]).
/// TODO: When a task with a higher priority becomes runnable, the policy can
/// only preempt the running task at its next trap (at most one tick later).
/// An IPI could be sent to the CPU to preempt the task immediately.
///
/// # Panics
/// Panics if the interrupts are disabled, since the futures would then be
/// polled with the interrupts disabled. Also panics if there is no scheduler
/// policy set, or if a future panicked.
fn run_thread(thread: &Arc<Task>) {
    assert!(arch::irq::enabled());
    let mut slice = TaskSlice::new();

    CURRENT_TASK.local().lock().replace(Arc::clone(thread));
    loop {
        // The request to reschedule is checked, and the thread resumed, with
        // the interrupts disabled: the timer interrupt that sets it must not
        // arrive in between, otherwise the thread would run for a whole tick
        // more. The interrupts are disabled without a guard, because the locks
        // of a thread resumed with a guard alive would nest with it, and would
        // never enable the interrupts again.
        let reschedule = arch::irq::without_noguard(|| {
            if need_reschedule() {
                return true;
            }
            arch::thread::execute(thread.thread());
            preempt::clear_pending();
            slice.update(Instant::now());
            false
        });

        if reschedule {
            break;
        }

        match future::executor::run() {
            ThreadAction::Continue => (),
            ThreadAction::Sleep => {
                thread.state().lock().block();
                break;
            }
            ThreadAction::Abort => panic!("A future panicked inside the scheduler"),
        }

        // Inform the policy of the time consumed by the thread, and let
        // it decide whether the thread should be preempted.
        let preemption = POLICY
            .lock()
            .as_mut()
            .expect("No scheduler policy set")
            .task_tick(thread, &slice);
        if preemption == Preemption::Preempt {
            break;
        }
    }

    // The request is served now, since the thread is leaving the CPU. One that
    // arrives between the end of the loop and here is dropped with it, which
    // is harmless for the same reason.
    set_need_reschedule(false);
    CURRENT_TASK.local().lock().take();
}

/// The heart of the scheduler.
///
/// This function runs in an infinite loop, continuously checking for runnable
/// tasks and executing them. If there are no runnable tasks, it will put the
/// CPU into a low-power state until an interrupt occurs, at which point it
/// will check for runnable tasks again.
///
/// # Panics
/// This function panics if there is no scheduler policy set, which indicates
/// that the scheduler has not been properly initialized or configured.
pub fn run() -> ! {
    assert!(arch::irq::enabled());

    loop {
        let next = get_runnable_task();
        run_thread(&next);

        // Change the state of the task to indicate that it is no longer
        // running and is now suspended and inform the scheduler policy
        // of the new state of the task.
        //
        // The state stays locked until the policy knows about it. Otherwise,
        // another CPU could wake up a blocked task in between, and the policy
        // would be told that it is blocked after being told that it is
        // runnable: the task would never run again.
        let state = {
            let mut guard = next.state().lock();
            let state = guard.suspend();
            if state.is_runnable() {
                POLICY
                    .lock()
                    .as_mut()
                    .expect("No scheduler policy set")
                    .task_runnable(Arc::clone(&next));
            } else if state.is_blocked() {
                POLICY
                    .lock()
                    .as_mut()
                    .expect("No scheduler policy set")
                    .task_blocked(Arc::clone(&next));
            }
            state
        };

        if state.is_terminated() {
            POLICY
                .lock()
                .as_mut()
                .expect("No scheduler policy set")
                .task_terminated(Arc::clone(&next));

            let completion = Arc::clone(next.completion());

            // Free the task (and its kernel stack) before the lock is
            // released, so it is no longer counted only once its memory is
            // given back.
            {
                let mut tasks = TASKS.lock();
                tasks.retain(|t| !Arc::ptr_eq(t, &next));
                drop(next);
            }

            // Only now, so that a thread that joins this one finds it gone.
            completion.finish(state);
        }
    }
}

/// Registers a new task and makes it runnable.
///
/// # Panics
/// This function panics if there is no scheduler policy set.
fn add_task(task: Task) {
    let task = Arc::new(task);
    TASKS.lock().push(Arc::clone(&task));
    POLICY
        .lock()
        .as_mut()
        .expect("No scheduler policy set")
        .task_runnable(task);
}

/// A helper function that serves as the entry point for a kernel thread to
/// execute a closure.
///
/// # Safety
/// The function assumes that the pointer passed to it is non-null, valid and
/// points to a proper `KernelThreadStart` structure allocated on the heap and
/// then leaked as a raw pointer. The function takes ownership of the pointer
/// and is responsible for deallocating it.
///
/// # Panics
/// This function panics if the given closure panics, which will cause the
/// kernel thread to terminate (in the future) and may make the kernel unstable.
unsafe extern "C" fn kthread_runner(start: *mut KernelThreadStart) -> ! {
    // SAFETY: The pointer is guaranteed to be valid and non-null, since
    // it was deconstructed from a Box during the creation of the kernel
    // thread because we call this function from assembly and we must
    // use a fixed calling convention, that does not support passing a Box
    // as an argument easily (since it is a fat pointer).
    //
    // The box must be dropped before `exit`, which never returns: otherwise,
    // its memory would never be freed.
    let start = *unsafe { Box::from_raw(start) };
    start.run();
    arch::thread::exit();
}
