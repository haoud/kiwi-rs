# Preemption

A kernel thread is preempted when one of its traps returns to the scheduler:
the trap handler returns `TrapExit::Scheduler`, and `trap.asm` saves the
context of the thread and switches to the stack of the scheduler
(`scheduler::run_thread`). The scheduler then runs the futures of the
executor, accounts the time slice of the thread, and decides whether it keeps
the CPU or another thread runs.

The preemption of the current thread can be disabled without disabling the
interrupts, with `scheduler::preempt` (`kernel/src/scheduler/preempt.rs`).

## Preemption guards

`PreemptGuard` disables the preemption while it is alive, and
`scheduler::preempt::without` runs a closure with one. Each CPU counts the
guards alive on it, like `preempt_count` in Linux: the thread can be preempted
again once the last one is dropped, whatever the order they are dropped in.

- A guard is neither `Send` nor `Sync`: dropping it changes the counter of the
  CPU that runs it, which must be the one that created it.
- The counter is in the header of the per-CPU area (`PerCpuArchData`, at
  `gs:0x18` on x86_64), and updated with a single `inc` or `dec` relative to
  GS. An interrupt cannot split the instruction, so the thread cannot move to
  another CPU between finding the counter and updating it, which a per-CPU
  variable reached through its address would allow.
- The counter is per CPU rather than per thread, which is equivalent: a thread
  never leaves its CPU with a guard alive. `arch::thread::execute` and
  `arch::thread::exit` check it, and `scheduler::schedule` panics if the
  preemption is disabled, since its `hlt` would return without rescheduling.

## Disabled interrupts disable the preemption

Disabling the interrupts disables the preemption too, without a guard: no
interrupt can return to the scheduler, and the only exception that would (a
fault that kills the thread) requires the interrupts to be enabled (see below).
Like `preemptible()` in Linux, `preempt::enabled` therefore checks both the
counter and the interrupts, while `preempt::count` only counts the guards.

- A spinlock only holds an interrupt guard, which is enough to keep its thread
  on the CPU. A variant of the lock that only holds a preemption guard, for
  the locks never taken by an interrupt handler, is planned.
- A per-CPU access only holds an interrupt guard too: a preemption guard alone
  would not be enough, since some per-CPU variables are used by the interrupt
  handlers.
- A section that only needs to stay on its CPU, without touching the state of
  the interrupt handlers, uses `preempt::without` rather than `irq::without`.

## Trap handlers and the scheduler

A trap handler and the scheduler can never be preempted: only a trap that
interrupts a thread outside of a trap handler returns to the scheduler. While a
trap handler runs, `trap.asm` clears the stack pointer of the scheduler
(`gs:0x08`), so a nested trap resumes the handler; the scheduler runs with it
cleared too.

This rule is implicit: `preempt::enabled` does not detect these contexts, and
may return true there when the interrupts are enabled (the scheduler runs the
executor with the interrupts enabled). It must only be called from a thread.

TODO: Count the interrupt contexts in the per-CPU header, like the hardirq
count of Linux, once the kernel runs user threads. Their system calls will run
in a trap handler, where the stack pointer of the scheduler is cleared, and
must be preemptible, so it cannot be used for this. `preempt::enabled` will
then check this counter too, and a lock that only disables the preemption will
be able to check that it is never taken by an interrupt handler.

## The trap path

`trap_handler` turns `TrapExit::Scheduler` into `TrapExit::Resume` while the
counter is not zero: the interrupt is handled, then the thread resumes. The
scheduler is not entered at all, so the futures of the executor and the
accounting of the time slice wait too. When the last guard is dropped, the
thread is rescheduled at its next trap, at most one tick later: a request to
reschedule (`scheduler::set_need_reschedule`) stays pending until then.

A fault only returns `TrapExit::Scheduler` to kill the faulting thread. A thread
with a preemption guard alive is never killed (see [exceptions](exceptions.md)):
the trap would resume it at the faulting instruction, and its CPU would stay
unpreemptible for good. The kernel panics instead.

TODO: Reschedule the thread as soon as the last guard is dropped, if a request
is pending (with a software interrupt, for example), instead of waiting for the
next trap.
