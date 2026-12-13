//! Kernel threads and the scheduler running on all the processors.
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

use alloc::{collections::BTreeSet, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use kernel::{
    arch::{irq, smp},
    config::TIMER_HZ,
    future,
    scheduler::{self, task::TaskState},
    test::{ktest, thread, wait},
    time::{duration::Duration, instant::Instant},
};

kernel::test_harness!();

const TIMEOUT: Duration = Duration::from_secs(5);

#[ktest]
fn spawned_threads_run_to_completion() {
    let values = thread::spawn_many(16, |index| index).join();
    assert_eq!(values, (0..16).collect::<Vec<_>>());
}

#[ktest]
fn finished_threads_are_removed() {
    let before = scheduler::task_count();
    thread::spawn_many(8, |_| ()).join();
    assert_eq!(scheduler::task_count(), before);
}

#[ktest]
fn task_count_counts_the_living_threads() {
    const THREADS: usize = 8;
    let before = scheduler::task_count();
    let release = Arc::new(AtomicBool::new(false));
    let waiting = thread::spawn_many(THREADS, {
        let release = Arc::clone(&release);
        move |_| {
            while !release.load(Ordering::SeqCst) {
                scheduler::schedule();
            }
        }
    });

    // The other CPUs are parked, and the policy is round-robin: each thread
    // starts, then yields until it is released.
    scheduler::schedule();

    // The threads are alive until they are released: they are counted, and
    // listed by `scheduler::tasks`, like this one.
    assert!(before >= 1, "This thread is not counted");
    assert_eq!(scheduler::task_count(), before + THREADS);
    assert!(
        scheduler::tasks()
            .iter()
            .all(|&(_, state)| state != TaskState::Created),
        "A thread did not start"
    );
    assert_eq!(scheduler::tasks().len(), before + THREADS);

    release.store(true, Ordering::SeqCst);
    waiting.join();
    assert_eq!(scheduler::task_count(), before);
}

/// The number of runs of `counting_thread`.
static COUNTING_THREAD_RUNS: AtomicUsize = AtomicUsize::new(0);

/// A thread started with `scheduler::spawn_fn`, which never returns.
fn counting_thread() -> ! {
    COUNTING_THREAD_RUNS.fetch_add(1, Ordering::SeqCst);
    kernel::arch::thread::exit()
}

#[ktest]
fn threads_spawned_from_a_function_run() {
    let before = COUNTING_THREAD_RUNS.load(Ordering::SeqCst);
    let threads: Vec<_> = (0..4)
        .map(|_| scheduler::spawn_fn(counting_thread))
        .collect();
    for thread in threads {
        assert_eq!(thread.join(), Ok(()));
    }
    assert_eq!(COUNTING_THREAD_RUNS.load(Ordering::SeqCst), before + 4);
}

#[ktest(smp)]
fn busy_threads_are_preempted() {
    // Twice more threads than processors, that never yield: only preemption
    // can let all of them (and this thread) run.
    let count = 2 * smp::cpu_count();
    let stop = Arc::new(AtomicBool::new(false));
    let progress: Arc<Vec<AtomicU64>> = Arc::new((0..count).map(|_| AtomicU64::new(0)).collect());
    let busy = thread::spawn_many(count, {
        let (stop, progress) = (Arc::clone(&stop), Arc::clone(&progress));
        move |index| {
            while !stop.load(Ordering::Relaxed) {
                progress[index].fetch_add(1, Ordering::Relaxed);
                core::hint::spin_loop();
            }
        }
    });

    let all_progressed = wait::until(TIMEOUT, || {
        progress.iter().all(|p| p.load(Ordering::Relaxed) > 0)
    });
    stop.store(true, Ordering::Relaxed);
    busy.join();
    assert!(all_progressed, "Some busy threads never ran");
}

#[ktest(smp)]
fn threads_run_on_several_processors() {
    let count = smp::cpu_count();
    if count < 2 {
        log::warn!("Nothing to check: there is a single processor");
        return;
    }

    // Busy threads, each one returning the processor it ran on.
    let processors: BTreeSet<u8> = thread::spawn_many(2 * count, |_| {
        wait::for_duration(Duration::from_millis(100));
        irq::without(smp::cpu_identifier)
    })
    .join()
    .into_iter()
    .collect();
    assert!(
        processors.len() >= 2,
        "All the threads ran on a single processor"
    );
}

#[ktest]
fn yielding_threads_do_not_make_their_processor_idle() {
    // A thread that gives up its turn is not idle: the thread that runs next
    // on its processor must not find the processor idle either.
    let count = smp::cpu_count();
    let stop = Arc::new(AtomicBool::new(false));
    // Each observer returns how many times it found its processor idle.
    let observers = thread::spawn_many(count, {
        let stop = Arc::clone(&stop);
        move |_| {
            let mut idle_seen = 0;
            while !stop.load(Ordering::SeqCst) {
                if scheduler::load::is_idle() {
                    idle_seen += 1;
                }
                core::hint::spin_loop();
            }
            idle_seen
        }
    });

    // After each yield, a thread waits for the quantum of the observers.
    thread::spawn_many(count, |_| {
        for _ in 0..10 {
            scheduler::schedule();
        }
    })
    .join();

    stop.store(true, Ordering::SeqCst);
    let idle_seen: usize = observers.join().into_iter().sum();
    assert_eq!(idle_seen, 0, "A running thread found its processor idle");
}

#[ktest]
fn schedule_does_not_wait_for_a_timer_tick() {
    // A thread that waited for the next tick to be rescheduled would need at
    // least one tick per call.
    const YIELDS: u32 = 1000;
    let tick = Duration::from_millis(1000 / u64::from(TIMER_HZ.as_hertz()));
    let start = Instant::now();
    for _ in 0..YIELDS {
        scheduler::schedule();
    }
    let elapsed = Instant::now().duration_since(start);
    assert!(irq::enabled());
    assert!(
        elapsed < tick * (YIELDS / 2),
        "{YIELDS} calls to `schedule` took {elapsed:?}"
    );
}

#[ktest(should_panic(expected = "Rescheduling with the interrupts or the preemption disabled"))]
fn schedule_with_the_interrupts_disabled_panics() {
    irq::without(scheduler::schedule);
}

#[ktest(should_panic(expected = "Rescheduling with the interrupts or the preemption disabled"))]
fn schedule_with_the_preemption_disabled_panics() {
    scheduler::preempt::without(scheduler::schedule);
}

#[ktest]
fn schedule_runs_the_other_threads_first() {
    // The other CPUs are parked, and the policy is round-robin: the spawned
    // thread runs, and terminates, before this one gets the CPU back.
    let thread = scheduler::spawn(|| ());
    scheduler::schedule();
    assert!(thread.is_finished());
}

#[ktest]
fn futures_are_polled_with_interrupts_enabled_while_a_thread_runs() {
    // The test thread is running when its future is polled, by the scheduler
    // of its processor right after it traps.
    let enabled = Arc::new(AtomicBool::new(false));
    let polled = Arc::new(AtomicBool::new(false));
    future::spawn({
        let (enabled, polled) = (Arc::clone(&enabled), Arc::clone(&polled));
        async move {
            enabled.store(irq::enabled(), Ordering::SeqCst);
            polled.store(true, Ordering::SeqCst);
        }
    });
    assert!(wait::until(TIMEOUT, || polled.load(Ordering::SeqCst)));
    assert!(
        enabled.load(Ordering::SeqCst),
        "A future was polled with the interrupts disabled"
    );
}

#[ktest]
fn futures_are_polled_with_interrupts_enabled_after_their_thread_ends() {
    // The future is spawned by a thread that ends right after: it is first
    // polled when the thread traps for the last time, then again each time the
    // executor runs. Once the processor has no thread to run, these polls come
    // from the idle path of the scheduler, which is likely but not guaranteed
    // (another thread may be runnable on the processor).
    let enabled = Arc::new(AtomicBool::new(true));
    let polled = Arc::new(AtomicBool::new(false));
    let spawner = scheduler::spawn({
        let (enabled, polled) = (Arc::clone(&enabled), Arc::clone(&polled));
        move || {
            future::spawn(async move {
                for _ in 0..3 {
                    if !irq::enabled() {
                        enabled.store(false, Ordering::SeqCst);
                    }
                    future::yield_once().await;
                }
                polled.store(true, Ordering::SeqCst);
            });
        }
    });
    assert_eq!(spawner.join(), Ok(()));
    assert!(wait::until(TIMEOUT, || polled.load(Ordering::SeqCst)));
    assert!(
        enabled.load(Ordering::SeqCst),
        "A future was polled with the interrupts disabled"
    );
}

#[ktest]
fn locks_of_a_thread_restore_its_interrupts() {
    // The scheduler keeps no guard alive while a thread runs, so the locks of
    // the thread restore the interrupts of the thread, not the scheduler's.
    let thread = scheduler::spawn(|| {
        drop(irq::IrqGuard::new());
        irq::enabled()
    });
    assert_eq!(thread.join(), Ok(true));
}

#[ktest]
fn futures_run_to_completion() {
    let done = Arc::new(AtomicUsize::new(0));
    for _ in 0..32 {
        let done = Arc::clone(&done);
        future::spawn(async move {
            future::yield_once().await;
            future::yield_once().await;
            done.fetch_add(1, Ordering::SeqCst);
        });
    }
    assert!(wait::until(TIMEOUT, || done.load(Ordering::SeqCst) == 32));
}

#[ktest(smp)]
fn spawning_many_threads_never_deadlocks() {
    // Threads are spawned by a preemptible thread: an interrupt may arrive at
    // any time during `spawn`, which must still never block the scheduler.
    let before = scheduler::task_count();
    for _ in 0..30 {
        thread::spawn_many(100, |_| ()).join();
        // Even when the threads run on other processors, none of them exists
        // once joined.
        assert_eq!(scheduler::task_count(), before);
    }
}

#[ktest(smp)]
fn a_joining_thread_is_blocked_until_the_other_one_ends() {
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
        wait::until(TIMEOUT, || scheduler::tasks()
            .contains(&(id, TaskState::Blocked))),
        "The joining thread is not blocked"
    );

    release.store(true, Ordering::SeqCst);
    assert_eq!(joiner.join(), Ok(Ok(())));
}
