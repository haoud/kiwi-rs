# Blocking and waking up threads

A kernel thread that waits for an event is blocked: the scheduler does not run
it until it is woken up. Threads block in a wait queue,
`library::wait::WaitQueue` (`kernel/src/library/wait.rs`):

```rust
// The thread that waits:
queue.wait_until(|| ready.load(Ordering::Acquire));

// The thread that wakes it up, once the condition is true:
ready.store(true, Ordering::Release);
queue.wake_all();
```

`JoinHandle::join` uses one, woken up by the scheduler once the joined thread
is removed.

The condition is checked again after each wake-up, so a wake-up for another
reason is harmless. It is called with the queue locked and the interrupts
disabled: it must be short.

## Task states

| State      | Meaning                                  | Effect of a wake-up |
|------------|------------------------------------------|---------------------|
| `Blocking` | Wants to block, still running on its CPU | `Running` again     |
| `Blocked`  | Removed from its CPU                     | `Runnable`, given back to the policy |

A wake-up does nothing in the other states. The scheduler turns `Blocking` into
`Blocked` when it removes the thread from its CPU.

The two states exist because a thread can be woken up by another CPU before it
has left its own. Giving it back to the policy at this point would let a third
CPU run it while it is still running.

## No lost wake-up

A thread checks its condition, enters the queue and becomes `Blocking` while
holding the lock of the queue, which `wake_all` takes too. A wake-up therefore
happens either before the check, which then sees the condition true, or after
the thread is in the queue.

Likewise, the scheduler keeps the state of a task locked until it has told the
policy that the task is blocked or runnable, so that a wake-up cannot happen in
between.

## Lock order

Wait queue, then current task of the CPU, then state of the task, then policy.
The scheduler must not lock the state of a task while it holds the lock of the
policy.

The condition runs with the queue locked: a lock that it takes must never be
held while calling `wake_all` on the same queue. `Completion::finish`, used by
`join`, records the final state of the task and releases its lock before it
wakes up the waiting threads.

## Limitations

- `wake_all` must not be called from an interrupt handler: giving a task back to
  the policy may allocate memory. A timer callback, which runs in an interrupt
  handler, cannot wake up a thread yet. This is not checked: the kernel does
  not count the interrupt contexts yet (see the TODO in
  `kernel/src/scheduler/preempt.rs`).
- A thread woken up may wait for the next tick of an idle CPU, since no
  interrupt is sent to that CPU.
