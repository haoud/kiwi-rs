//! Helpers to run several threads in a test.
use alloc::{sync::Arc, vec::Vec};

use crate::scheduler::{self, JoinHandle};

/// A group of threads running the same code, created by [`spawn_many`].
#[derive(Debug)]
#[must_use = "A test must join its threads, so that they do not outlive it"]
pub struct Threads<T> {
    handles: Vec<JoinHandle<T>>,
}

impl<T> Threads<T> {
    /// Waits for all the threads, and returns their values in the order of
    /// their indices. A thread that never ends is caught by the timeout of the
    /// test.
    ///
    /// # Panics
    /// Panics if a thread was killed or exited before returning.
    // Threads are often joined only to wait for them, even when they return
    // values.
    #[allow(clippy::must_use_candidate)]
    pub fn join(self) -> Vec<T> {
        self.handles
            .into_iter()
            .enumerate()
            .map(|(index, handle)| match handle.join() {
                Ok(value) => value,
                Err(error) => panic!("Thread {index} did not return: {error:?}"),
            })
            .collect()
    }
}

/// Spawns `count` threads, each one running `f` with its index, from 0 to
/// `count - 1`.
pub fn spawn_many<F, T>(count: usize, f: F) -> Threads<T>
where
    F: Fn(usize) -> T + Send + Sync + 'static,
    T: Send + 'static,
{
    let f = Arc::new(f);
    let handles = (0..count)
        .map(|index| {
            let f = Arc::clone(&f);
            scheduler::spawn(move || f(index))
        })
        .collect();
    Threads { handles }
}

/// Tests of the thread helpers.
#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::spawn_many;
    use crate::{arch, test::ktest};

    #[ktest]
    fn values_are_returned_in_the_order_of_the_indices() {
        let values = spawn_many(8, |index| index * 2).join();
        assert_eq!(values, (0..8).map(|index| index * 2).collect::<Vec<_>>());
    }

    #[ktest(should_panic(expected = "Thread 2 did not return"))]
    fn joining_fails_if_a_thread_does_not_return() {
        spawn_many(4, |index| {
            if index == 2 {
                arch::thread::exit();
            }
        })
        .join();
    }
}
