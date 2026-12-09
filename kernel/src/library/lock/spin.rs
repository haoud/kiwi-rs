use core::{
    cell::UnsafeCell,
    fmt::Debug,
    ops::{Deref, DerefMut},
    sync::atomic::{AtomicBool, Ordering},
};

use crate::arch;

/// A simple spinlock implementation that provides interior mutability and can
/// be safely shared across thread boundaries as long as `T` is `Send`.
pub struct Spinlock<T: ?Sized> {
    lock: AtomicBool,
    data: UnsafeCell<T>,
}

/// SAFETY: A `Spinlock<T>` provides interior mutability and can be safely
/// shared across thread boundaries as long as `T` is `Send` since the spinlock
/// ensures that only one thread can access the data at a time, preventing any
/// data races or undefined behavior if multiple threads access the same
/// `Spinlock<T>` concurrently.
unsafe impl<T: ?Sized + Send> Sync for Spinlock<T> {}

/// SAFETY: A `Spinlock<T>` can be sent across thread boundaries as long as `T`
/// is `Send` since a spinlock can be safely transferred to another thread
/// without issues if the data it protects can also be safely transferred.
unsafe impl<T: ?Sized + Send> Send for Spinlock<T> {}

impl<T> Spinlock<T> {
    /// Create a new unlocked `Spinlock` containing the given data.
    #[must_use]
    pub const fn new(data: T) -> Self {
        Self {
            lock: AtomicBool::new(false),
            data: UnsafeCell::new(data),
        }
    }
}

impl<T: ?Sized> Spinlock<T> {
    /// Check if the lock is currently held or not. Due to the relaxed memory
    /// ordering, the result of this function should be treated as outdated
    /// immediately after it is returned, and should not be used for
    /// synchronization purposes, but rather as a hint for optimization.
    #[must_use]
    pub fn is_locked(&self) -> bool {
        self.lock.load(Ordering::Relaxed)
    }

    /// Force unlock this [`Spinlock`].
    ///
    /// # Safety
    ///
    /// This is *extremely* unsafe if the lock is not held by the current
    /// thread, but can be useful in some instances for exposing the lock
    /// to FFI that doesn't know how to deal with RAII.
    ///
    /// This only releases the lock, and does not touch the interrupts. Do not
    /// forget the guard (e.g. with [`core::mem::forget`]) before calling it:
    /// a forgotten guard stays counted in the nesting of the interrupt guards
    /// of its CPU, which never restores the interrupts again.
    pub unsafe fn force_unlock(&self) {
        self.lock.store(false, Ordering::Release);
    }

    /// Try to acquire the lock and return a guard that provides access to the
    /// protected data if successful. If the lock is already held, this method
    /// returns `None` immediately without blocking.
    ///
    /// Like [`Spinlock::lock`], the interrupts are disabled while the guard
    /// exists, and their previous state is restored when it is dropped (or
    /// immediately if the lock cannot be acquired).
    pub fn try_lock(&self) -> Option<SpinlockGuard<'_, T>> {
        // Attempt to acquire the lock by updating atomically from `false` to
        // `true` if the current value is `false`. A weak compare-and-exchange
        // is used here to allow for spurious failures even if the lock is not
        // currently held, but can improve performance on some platforms.
        let irq_guard = arch::irq::IrqGuard::new();
        if self
            .lock
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
        {
            Some(SpinlockGuard {
                // SAFETY: We have successfully acquired the lock meaning that
                // we have exclusive access to the data: it is safe to create a
                // mutable reference to the inner data.
                data: unsafe { self.data.as_mut_unchecked() },
                lock: &self.lock,
                irq_guard,
            })
        } else {
            None
        }
    }

    /// Locks the [`Spinlock`] and returns a guard that permits an exclusive
    /// access to the inner data. The lock will be automatically released when
    /// the guard will fall out of scope.
    ///
    /// The interrupts of the current CPU are disabled while the guard exists,
    /// and their previous state is restored when it is dropped. This disables
    /// the preemption too, without a preemption guard (see
    /// [`crate::scheduler::preempt`]). This is what makes a spinlock safe to
    /// use anywhere:
    /// - an interrupt handler cannot try to take a lock already held by the
    ///   code it interrupted on the same CPU, which would deadlock;
    /// - a thread cannot be preempted by the timer while it holds a lock: the
    ///   scheduler of the same CPU would otherwise wait forever for a lock held
    ///   by the suspended thread.
    ///
    /// If the lock is currently held by another CPU, this method will loop
    /// until the lock becomes available, wasting precious CPU cycles in the
    /// meantime.
    ///
    /// TODO: Disabling the interrupts for every lock increases the interrupt
    /// latency, and costs a few cycles even for the locks that are never used
    /// by an interrupt handler nor by the scheduler. Only the locks shared
    /// with interrupt handlers need to disable the interrupts: the others only
    /// need to disable the preemption, with a variant of the lock that takes
    /// a [`PreemptGuard`](crate::scheduler::preempt::PreemptGuard) instead.
    pub fn lock(&self) -> SpinlockGuard<'_, T> {
        loop {
            if let Some(guard) = self.try_lock() {
                return guard;
            }

            while self.lock.load(Ordering::Relaxed) {
                core::hint::spin_loop();
            }
        }
    }

    /// Locks the [`Spinlock`] and executes the given closure with a mutable
    /// reference to the inner data. The lock will be automatically released
    /// and the previous interrupt state will be restored when the closure
    /// returns.
    ///
    /// This method is a convenient wrapper around `lock` that allows for a
    /// more precise control over the scope of the lock, and can help to avoid
    /// accidentally holding the lock for longer than necessary.
    pub fn with_lock<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let mut guard = self.lock();
        f(&mut *guard)
    }
}

impl<T: ?Sized + Debug> Debug for Spinlock<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self.try_lock() {
            Some(guard) => write!(f, "Spinlock {{ data: ")
                .and_then(|()| guard.fmt(f))
                .and_then(|()| write!(f, " }}")),
            None => write!(f, "Spinlock {{ <locked> }}"),
        }
    }
}

impl<T: Default> Default for Spinlock<T> {
    fn default() -> Self {
        Self::new(Default::default())
    }
}

impl<T: ?Sized> Drop for Spinlock<T> {
    fn drop(&mut self) {}
}

#[must_use = "Locking a spinlock without using the guard is likely a mistake since the \
    lock will be immediately released when the guard is dropped"]
pub struct SpinlockGuard<'a, T: ?Sized> {
    lock: &'a AtomicBool,
    data: &'a mut T,

    /// Restores the previous interrupt state when the guard is dropped, after
    /// the lock is released (the fields are dropped after `Drop::drop`).
    #[allow(unused)]
    irq_guard: arch::irq::IrqGuard,
}

impl<T: Sized> SpinlockGuard<'_, T> {
    /// Sets the value of the inner data to the given value.
    pub fn set(&mut self, value: T) {
        *self.data = value;
    }
}

impl<T: Sized + Copy> SpinlockGuard<'_, T> {
    /// Gets a copy of the inner data without consuming the guard.
    #[must_use]
    pub fn copy(&self) -> T {
        *self.data
    }
}

impl<T: ?Sized> Deref for SpinlockGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        self.data
    }
}

impl<T: ?Sized> DerefMut for SpinlockGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.data
    }
}

impl<T: ?Sized> Drop for SpinlockGuard<'_, T> {
    fn drop(&mut self) {
        // Release the lock. The previous interrupt state is restored just
        // after, when the `IrqGuard` is dropped.
        self.lock.store(false, Ordering::Release);
    }
}

/// Tests of [`Spinlock`], a mutual exclusion lock.
///
/// Expected behaviors: only one guard can exist at a time, the lock is
/// released when the guard is dropped, and the interrupts of the processor are
/// disabled while a guard exists, then restored to their previous state
/// (enabled or not) when it is dropped, like `spin_lock_irqsave` and
/// `spin_unlock_irqrestore` in Linux.
#[cfg(test)]
mod tests {
    use alloc::{format, sync::Arc, vec};
    use core::sync::atomic::{AtomicUsize, Ordering};

    use static_assertions::assert_not_impl_any;

    use super::{Spinlock, SpinlockGuard};
    use crate::{
        arch::{irq, smp},
        scheduler,
        test::{ktest, wait},
        time::duration::Duration,
    };

    // Releasing a lock restores the interrupts of the CPU that runs it: its
    // guard cannot move to another CPU.
    assert_not_impl_any!(SpinlockGuard<'static, u32>: Send, Sync);

    #[ktest]
    fn guard_gives_access_to_the_data() {
        let lock = Spinlock::new(41);
        *lock.lock() += 1;
        assert_eq!(*lock.lock(), 42);
        let mut guard = lock.lock();
        guard.set(7);
        assert_eq!(guard.copy(), 7);
    }

    #[ktest]
    fn lock_is_exclusive_until_the_guard_is_dropped() {
        let lock = Spinlock::new(());
        assert!(!lock.is_locked());
        let guard = lock.lock();
        assert!(lock.is_locked());
        assert!(
            lock.try_lock().is_none(),
            "Two guards exist at the same time"
        );
        drop(guard);
        assert!(!lock.is_locked());
        assert!(lock.try_lock().is_some());
    }

    #[ktest]
    fn try_lock_succeeds_on_a_free_lock() {
        let lock = Spinlock::new(0);
        for _ in 0..10_000 {
            assert!(
                lock.try_lock().is_some(),
                "try_lock failed although the lock is free"
            );
        }
    }

    #[ktest]
    fn with_lock_returns_the_result_of_the_closure() {
        let lock = Spinlock::new(vec![1, 2, 3]);
        let sum: i32 = lock.with_lock(|v| {
            v.push(4);
            v.iter().sum()
        });
        assert_eq!(sum, 10);
        assert!(!lock.is_locked());
    }

    #[ktest]
    fn lock_disables_and_restores_enabled_interrupts() {
        // SAFETY: The interrupts are enabled in the test threads.
        unsafe { irq::enable() };
        let lock = Spinlock::new(());
        {
            let _guard = lock.lock();
            assert!(!irq::enabled());
        }
        assert!(irq::enabled());
        assert!(!lock.with_lock(|()| irq::enabled()));
        assert!(irq::enabled());
        {
            let _guard = lock.try_lock().unwrap();
            assert!(!irq::enabled());
        }
        assert!(irq::enabled());
    }

    #[ktest]
    fn lock_keeps_disabled_interrupts_disabled() {
        irq::disable();
        let lock = Spinlock::new(());
        drop(lock.lock());
        let state = irq::enabled();
        // SAFETY: The interrupts are enabled in the test threads.
        unsafe { irq::enable() };
        assert!(!state, "The lock enabled the interrupts");
    }

    #[ktest]
    fn nested_locks_restore_interrupts_only_at_the_end() {
        // SAFETY: The interrupts are enabled in the test threads.
        unsafe { irq::enable() };
        let (a, b) = (Spinlock::new(()), Spinlock::new(()));
        let guard_a = a.lock();
        let guard_b = b.lock();
        drop(guard_b);
        assert!(!irq::enabled());
        drop(guard_a);
        assert!(irq::enabled());
    }

    #[ktest]
    fn failed_try_lock_leaves_the_interrupts_as_it_found_them() {
        // SAFETY: The interrupts are enabled in the test threads.
        unsafe { irq::enable() };
        let lock = Spinlock::new(());
        let guard = lock.lock();
        let guards = irq::guards();

        // The failed guard is nested in the first one: it must neither enable
        // the interrupts nor stay counted.
        assert!(lock.try_lock().is_none());
        assert!(!irq::enabled());
        assert_eq!(irq::guards(), guards);
        drop(guard);
        assert!(irq::enabled());
    }

    #[ktest]
    fn locks_can_be_released_in_any_order() {
        // SAFETY: The interrupts are enabled in the test threads.
        unsafe { irq::enable() };
        let (a, b) = (Spinlock::new(()), Spinlock::new(()));
        let guard_a = a.lock();
        let guard_b = b.lock();
        drop(guard_a);
        assert!(!irq::enabled(), "The outer lock enabled the interrupts");
        drop(guard_b);
        assert!(irq::enabled());
    }

    #[ktest]
    fn force_unlock_releases_the_lock() {
        let lock = Spinlock::new(());
        let guard = lock.lock();
        assert!(lock.is_locked());
        // SAFETY: Nobody accesses the data meanwhile, and the guard releases
        // the lock again when it is dropped.
        unsafe { lock.force_unlock() };
        assert!(!lock.is_locked());
        drop(guard);
        assert!(irq::enabled());
        assert!(lock.try_lock().is_some());
    }

    #[ktest]
    fn debug_shows_the_data_or_the_lock_state() {
        let lock = Spinlock::new(5);
        assert_eq!(format!("{lock:?}"), "Spinlock { data: 5 }");
        let _guard = lock.lock();
        assert_eq!(format!("{lock:?}"), "Spinlock { <locked> }");
    }

    #[ktest]
    fn default_lock_contains_the_default_value() {
        let lock: Spinlock<u32> = Spinlock::default();
        assert_eq!(*lock.lock(), 0);
    }

    #[ktest(smp)]
    fn lock_provides_mutual_exclusion_between_processors() {
        const INCREMENTS: usize = 20_000;
        let threads = 2 * smp::cpu_count();
        let counter = Arc::new(Spinlock::new(0usize));
        let done = Arc::new(AtomicUsize::new(0));
        for i in 0..threads {
            let (counter, done) = (Arc::clone(&counter), Arc::clone(&done));
            scheduler::spawn(move || {
                for _ in 0..INCREMENTS {
                    // A non-atomic read-modify-write: increments are lost
                    // without mutual exclusion.
                    if i % 2 == 0 {
                        let mut guard = counter.lock();
                        let value = core::hint::black_box(*guard);
                        *guard = value + 1;
                    } else {
                        counter.with_lock(|value| *value = core::hint::black_box(*value) + 1);
                    }
                }
                done.fetch_add(1, Ordering::SeqCst);
            });
        }
        assert!(wait::until(Duration::from_secs(30), || done
            .load(Ordering::SeqCst)
            == threads));
        assert_eq!(*counter.lock(), threads * INCREMENTS);
    }
}
