//! Wait queues: threads blocked until a condition becomes true, woken up by
//! threads running on other processors.
//!
//! Every test joins the threads it spawns: no thread is left behind to change
//! the number of tasks seen by the next test.
#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![test_runner(kernel::test::runner)]
#![reexport_test_harness_main = "test_main"]
// The tests panic when they fail: there is nothing to document.
#![allow(clippy::missing_panics_doc)]

extern crate alloc;

use alloc::{sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use kernel::{
    arch::smp,
    library::wait::WaitQueue,
    scheduler::{self, JoinHandle, task::TaskState},
    test::{ktest, thread, wait},
    time::duration::Duration,
};

kernel::test_harness!();

const TIMEOUT: Duration = Duration::from_secs(5);

/// An event that threads wait for.
#[derive(Default)]
struct Event {
    queue: WaitQueue,
    happened: AtomicBool,
}

impl Event {
    fn wait(&self) {
        self.queue
            .wait_until(|| self.happened.load(Ordering::Acquire));
    }

    fn signal(&self) {
        self.happened.store(true, Ordering::Release);
        self.queue.wake_all();
    }
}

/// Returns true if all the tasks with these identifiers are blocked.
fn all_blocked(ids: &[usize]) -> bool {
    let tasks = scheduler::tasks();
    ids.iter()
        .all(|&id| tasks.contains(&(id, TaskState::Blocked)))
}

#[ktest]
fn waiting_for_a_true_condition_returns_immediately() {
    let event = Event::default();
    event.signal();
    event.wait();
}

#[ktest(smp)]
fn waiting_threads_are_blocked_until_the_event_is_signaled() {
    const THREADS: usize = 8;
    let event = Arc::new(Event::default());
    let waiting: Vec<_> = (0..THREADS)
        .map(|_| {
            let event = Arc::clone(&event);
            scheduler::spawn(move || event.wait())
        })
        .collect();
    let ids: Vec<_> = waiting.iter().map(JoinHandle::id).collect();

    // A blocked thread is not run: the threads stay blocked as long as the
    // event is not signaled.
    assert!(
        wait::until(TIMEOUT, || all_blocked(&ids)),
        "The waiting threads are not blocked"
    );
    wait::for_duration(Duration::from_millis(100));
    assert!(all_blocked(&ids), "A waiting thread was woken up");

    event.signal();
    for handle in waiting {
        assert_eq!(handle.join(), Ok(()));
    }
}

/// Each thread hands a token to the next one, on any processor, which blocks
/// until it receives it: a lost wake-up would make the test time out.
#[ktest(smp)]
fn a_token_passed_between_threads_is_never_lost() {
    const ROUNDS: usize = 200;

    #[derive(Default)]
    struct Ring {
        queue: WaitQueue,
        holder: AtomicUsize,
    }

    let threads = 2 * smp::cpu_count();
    let ring = Arc::new(Ring::default());
    thread::spawn_many(threads, {
        let ring = Arc::clone(&ring);
        move |index| {
            for round in 0..ROUNDS {
                let token = round * threads + index;
                ring.queue
                    .wait_until(|| ring.holder.load(Ordering::SeqCst) == token);
                ring.holder.store(token + 1, Ordering::SeqCst);
                ring.queue.wake_all();
            }
        }
    })
    .join();

    assert_eq!(ring.holder.load(Ordering::SeqCst), ROUNDS * threads);
}
