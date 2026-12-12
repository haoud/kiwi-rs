//! Kernel threads and the scheduler running on all the processors.
#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![test_runner(kernel::test::runner)]
#![reexport_test_harness_main = "test_main"]
// The tests panic when they fail: there is nothing to document.
#![allow(clippy::missing_panics_doc)]

extern crate alloc;

use alloc::{sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use kernel::{
    arch::{irq, smp},
    config::TIMER_HZ,
    future, scheduler,
    test::{ktest, wait},
    time::{duration::Duration, instant::Instant},
};

kernel::test_harness!();

const TIMEOUT: Duration = Duration::from_secs(5);

#[ktest]
fn spawned_threads_run_to_completion() {
    let done = Arc::new(AtomicUsize::new(0));
    for _ in 0..16 {
        let done = Arc::clone(&done);
        scheduler::spawn(move || {
            done.fetch_add(1, Ordering::SeqCst);
        });
    }
    assert!(wait::until(TIMEOUT, || done.load(Ordering::SeqCst) == 16));
}

#[ktest]
fn finished_threads_are_removed() {
    let before = scheduler::task_count();
    let done = Arc::new(AtomicUsize::new(0));
    for _ in 0..8 {
        let done = Arc::clone(&done);
        scheduler::spawn(move || {
            done.fetch_add(1, Ordering::SeqCst);
        });
    }
    assert!(wait::until(TIMEOUT, || done.load(Ordering::SeqCst) == 8));
    // The threads of the previous tests may still be terminating when
    // `before` is read, and be removed meanwhile: the number of tasks must go
    // back to at most its initial value.
    assert!(
        wait::until(TIMEOUT, || scheduler::task_count() <= before),
        "{} tasks remain instead of at most {before}",
        scheduler::task_count()
    );
}

#[ktest]
fn task_count_counts_the_living_threads() {
    // Threads that wait for a signal are alive: they are counted, and listed
    // by `scheduler::tasks`, until they terminate.
    const THREADS: usize = 8;
    let release = Arc::new(AtomicBool::new(false));
    let started = Arc::new(AtomicUsize::new(0));
    let exited = Arc::new(AtomicUsize::new(0));
    for _ in 0..THREADS {
        let (release, started, exited) = (
            Arc::clone(&release),
            Arc::clone(&started),
            Arc::clone(&exited),
        );
        scheduler::spawn(move || {
            started.fetch_add(1, Ordering::SeqCst);
            while !release.load(Ordering::SeqCst) {
                core::hint::spin_loop();
            }
            exited.fetch_add(1, Ordering::SeqCst);
        });
    }
    assert!(wait::until(TIMEOUT, || started.load(Ordering::SeqCst) == THREADS));

    // This thread and the waiting ones are alive. The other threads may
    // terminate meanwhile, but none of these ones.
    let alive = scheduler::task_count();
    assert!(
        alive > THREADS,
        "{alive} tasks counted while {THREADS} threads and this one are alive"
    );
    assert_eq!(scheduler::tasks().len(), alive);

    // When one of the threads terminates, only it is removed.
    release.store(true, Ordering::SeqCst);
    assert!(wait::until(TIMEOUT, || exited.load(Ordering::SeqCst) == THREADS));
    assert!(
        wait::until(TIMEOUT, || scheduler::task_count() <= alive - THREADS),
        "{} tasks remain, {alive} before {THREADS} threads terminated",
        scheduler::task_count()
    );
    assert!(scheduler::task_count() >= 1, "This thread is not counted");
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
    for _ in 0..4 {
        scheduler::spawn_fn(counting_thread);
    }
    assert!(
        wait::until(TIMEOUT, || COUNTING_THREAD_RUNS.load(Ordering::SeqCst)
            == before + 4),
        "{} threads out of 4 ran",
        COUNTING_THREAD_RUNS.load(Ordering::SeqCst) - before
    );
}

#[ktest(smp)]
fn busy_threads_are_preempted() {
    // Twice more threads than processors, that never yield: only preemption
    // can let all of them (and this thread) run.
    let threads = 2 * smp::cpu_count();
    let stop = Arc::new(AtomicBool::new(false));
    let progress: Arc<Vec<AtomicU64>> = Arc::new((0..threads).map(|_| AtomicU64::new(0)).collect());
    let exited = Arc::new(AtomicUsize::new(0));
    for i in 0..threads {
        let (stop, progress, exited) = (
            Arc::clone(&stop),
            Arc::clone(&progress),
            Arc::clone(&exited),
        );
        scheduler::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                progress[i].fetch_add(1, Ordering::Relaxed);
                core::hint::spin_loop();
            }
            exited.fetch_add(1, Ordering::SeqCst);
        });
    }

    let all_progressed = wait::until(TIMEOUT, || {
        progress.iter().all(|p| p.load(Ordering::Relaxed) > 0)
    });
    stop.store(true, Ordering::Relaxed);
    assert!(wait::until(TIMEOUT, || exited.load(Ordering::SeqCst) == threads));
    assert!(all_progressed, "Some busy threads never ran");
}

#[ktest(smp)]
fn threads_run_on_several_processors() {
    let count = smp::cpu_count();
    if count < 2 {
        return;
    }

    // Busy threads, each one recording the processors it ran on.
    let seen = Arc::new(AtomicU64::new(0));
    let done = Arc::new(AtomicUsize::new(0));
    for _ in 0..2 * count {
        let (seen, done) = (Arc::clone(&seen), Arc::clone(&done));
        scheduler::spawn(move || {
            wait::for_duration(Duration::from_millis(100));
            let cpu = irq::without(smp::cpu_identifier);
            seen.fetch_or(1 << cpu, Ordering::SeqCst);
            done.fetch_add(1, Ordering::SeqCst);
        });
    }
    assert!(wait::until(TIMEOUT, || done.load(Ordering::SeqCst) == 2 * count));
    let processors = seen.load(Ordering::SeqCst).count_ones();
    assert!(processors >= 2, "All the threads ran on a single processor");
}

#[ktest]
fn yielding_threads_do_not_make_their_processor_idle() {
    // A thread that gives up its turn is not idle: the thread that runs next
    // on its processor must not find the processor idle either.
    let count = smp::cpu_count();
    let stop = Arc::new(AtomicBool::new(false));
    let idle_seen = Arc::new(AtomicUsize::new(0));
    let yielded = Arc::new(AtomicUsize::new(0));
    for _ in 0..count {
        let (stop, idle_seen) = (Arc::clone(&stop), Arc::clone(&idle_seen));
        scheduler::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                if scheduler::load::is_idle() {
                    idle_seen.fetch_add(1, Ordering::SeqCst);
                }
                core::hint::spin_loop();
            }
        });
        let yielded = Arc::clone(&yielded);
        scheduler::spawn(move || {
            for _ in 0..10 {
                scheduler::schedule();
            }
            yielded.fetch_add(1, Ordering::SeqCst);
        });
    }
    // After each yield, a thread waits for the quantum of the busy threads.
    let completed = wait::until(Duration::from_secs(30), || {
        yielded.load(Ordering::SeqCst) == count
    });
    stop.store(true, Ordering::SeqCst);
    assert!(completed, "The yielding threads did not complete");
    assert_eq!(
        idle_seen.load(Ordering::SeqCst),
        0,
        "A running thread found its processor idle"
    );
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
    // thread runs before this one gets the CPU back.
    let ran = Arc::new(AtomicBool::new(false));
    scheduler::spawn({
        let ran = Arc::clone(&ran);
        move || ran.store(true, Ordering::SeqCst)
    });
    scheduler::schedule();
    assert!(ran.load(Ordering::SeqCst));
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
    scheduler::spawn({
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
    let enabled = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    scheduler::spawn({
        let (enabled, done) = (Arc::clone(&enabled), Arc::clone(&done));
        move || {
            drop(irq::IrqGuard::new());
            enabled.store(irq::enabled(), Ordering::SeqCst);
            done.store(true, Ordering::SeqCst);
        }
    });
    assert!(wait::until(TIMEOUT, || done.load(Ordering::SeqCst)));
    assert!(enabled.load(Ordering::SeqCst));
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
    for _ in 0..30 {
        let done = Arc::new(AtomicUsize::new(0));
        for _ in 0..100 {
            let done = Arc::clone(&done);
            scheduler::spawn(move || {
                done.fetch_add(1, Ordering::SeqCst);
            });
        }
        assert!(wait::until(TIMEOUT, || done.load(Ordering::SeqCst) == 100));
    }
}
