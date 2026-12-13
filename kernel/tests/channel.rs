//! Bounded asynchronous channels, used across processors: a thread sends and
//! an asynchronous task receives, each one possibly on its own processor.
#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![test_runner(kernel::test::runner)]
#![reexport_test_harness_main = "test_main"]
// The tests panic when they fail: there is nothing to document.
#![allow(clippy::missing_panics_doc)]

extern crate alloc;

use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use kernel::{
    future,
    library::channel::{ArrayChannel, HeapChannel},
    scheduler,
    test::{ktest, wait},
    time::duration::Duration,
};

kernel::test_harness!();

const TIMEOUT: Duration = Duration::from_secs(20);

/// The number of elements sent by each test.
const COUNT: u64 = 20_000;

/// The state shared by the receiving task and the test.
#[derive(Default)]
struct Progress {
    /// The number of elements received in order.
    received: AtomicU64,

    /// Whether an element was received out of order.
    disordered: AtomicBool,
}

impl Progress {
    /// Records the reception of `value`, which must be the next element.
    fn record(&self, value: u64) {
        if value != self.received.load(Ordering::SeqCst) {
            self.disordered.store(true, Ordering::SeqCst);
        }
        self.received.fetch_add(1, Ordering::SeqCst);
    }

    /// Waits until all the elements are received, and checks their order.
    fn wait(&self) {
        assert!(
            wait::until(TIMEOUT, || self.received.load(Ordering::SeqCst) == COUNT),
            "Only {} elements of {COUNT} were received",
            self.received.load(Ordering::SeqCst)
        );
        assert!(
            !self.disordered.load(Ordering::SeqCst),
            "The elements were received out of order"
        );
    }
}

#[ktest(smp)]
fn elements_sent_by_a_thread_are_received_in_order() {
    static CHANNEL: ArrayChannel<u64, 64> = ArrayChannel::new();
    let progress = Arc::new(Progress::default());

    let receiver = Arc::clone(&progress);
    future::spawn(async move {
        for _ in 0..COUNT {
            receiver.record(CHANNEL.recv().await);
        }
    });

    // The sender never waits: it retries until the receiver makes room, like
    // an interrupt handler would drop the element instead.
    let sender = scheduler::spawn(|| {
        let mut next = 0;
        while next < COUNT {
            if CHANNEL.try_send(next).is_ok() {
                next += 1;
            } else {
                core::hint::spin_loop();
            }
        }
    });

    progress.wait();
    assert_eq!(sender.join(), Ok(()));
    assert!(CHANNEL.is_empty());
}

#[ktest(smp)]
fn slices_are_received_in_order() {
    let channel = Arc::new(HeapChannel::<u64>::with_capacity(32));
    let progress = Arc::new(Progress::default());

    let (recorder, rx) = (Arc::clone(&progress), Arc::clone(&channel));
    future::spawn(async move {
        let mut buffer = [0; 7];
        let mut remaining = COUNT;
        while remaining > 0 {
            let count = rx.recv_slice(&mut buffer).await;
            for value in &buffer[..count] {
                recorder.record(*value);
            }
            remaining -= count as u64;
        }
    });

    let tx = Arc::clone(&channel);
    let sender = scheduler::spawn(move || {
        let mut next = 0;
        while next < COUNT {
            let batch: [u64; 5] = core::array::from_fn(|i| next + i as u64);
            let len = usize::try_from((COUNT - next).min(5)).unwrap();
            next += tx.try_send_slice(&batch[..len]) as u64;
        }
    });

    progress.wait();
    assert_eq!(sender.join(), Ok(()));
    assert!(channel.is_empty());
}
