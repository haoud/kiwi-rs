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
    /// This only releases the lock: the interrupt state saved by the guard
    /// that was forgotten (e.g. with [`core::mem::forget`]) is not restored,
    /// so the interrupts stay disabled on the current CPU. The caller must
    /// restore them itself if needed.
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
    /// and their previous state is restored when it is dropped. This is what
    /// makes a spinlock safe to use anywhere:
    /// - an interrupt handler cannot try to take a lock already held by the
    ///   code it interrupted on the same CPU, which would deadlock;
    /// - a thread cannot be preempted by the timer while it holds a lock: the
    ///   scheduler of the same CPU would otherwise wait forever for a lock
    ///   held by the suspended thread.
    ///
    /// If the lock is currently held by another CPU, this method will loop
    /// until the lock becomes available, wasting precious CPU cycles in the
    /// meantime.
    ///
    /// TODO: Disabling the interrupts for every lock increases the interrupt
    /// latency, and costs a few cycles even for the locks that are never used
    /// by an interrupt handler nor by the scheduler. Once the kernel has a
    /// per-CPU preemption counter (incremented while a lock is held, so that
    /// the scheduler never preempts a thread holding a lock), only the locks
    /// shared with interrupt handlers will need to disable the interrupts.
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
