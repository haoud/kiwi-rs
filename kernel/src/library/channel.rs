//! Bounded asynchronous channels, to pass elements from a single sender to a
//! single receiver: see [`Channel`].
//!
//! A channel is built on a lock-free [`Spsc`] queue and remembers the task
//! waiting on each side, so that a task can wait for elements (or for free
//! slots) without polling. The sender can be an interrupt handler: the
//! non-blocking operations never wait, and only take a lock with interrupts
//! disabled for the time needed to take a waker. They do not allocate memory
//! themselves, but wake up the waiting task, which runs the code of its
//! executor: they never allocate as long as waking a task does not, which is
//! the case for the tasks of the kernel executor ([`crate::future`]).
//!
//! Not supported yet:
//! - closing a channel (an end of file for pipes);
//! - several concurrent senders or receivers, which would need a MPSC or MPMC
//!   queue;
//! - storing the wakers without a lock (an `AtomicWaker`).
use alloc::boxed::Box;
use core::{
    fmt,
    future::{Future, poll_fn},
    pin::Pin,
    task::{Context, Poll, Waker},
};

use ring::{Array, Consumer, Producer, Slot, Spsc, Storage};

use crate::library::lock::spin::Spinlock;

/// A channel with an inline storage of `N` elements.
pub type ArrayChannel<T, const N: usize> = Channel<T, Array<T, N>>;

/// A channel whose storage is allocated on the heap.
pub type HeapChannel<T> = Channel<T, Box<[Slot<T>]>>;

/// A bounded first-in, first-out channel with a single sender and a single
/// receiver. See the [module documentation](self).
///
/// All the methods take `&self`, so a channel can be a `static` or shared
/// with an `Arc`, but **at most one task (or interrupt handler) may send and
/// at most one may receive at the same time**:
/// - The non-blocking methods ([`try_send`](Self::try_send),
///   [`try_recv`](Self::try_recv)...) can be called from interrupt handlers.
///   They fail if the other user of their side is in the middle of an
///   operation, instead of waiting for it, which could deadlock.
/// - The asynchronous methods ([`send`](Self::send), [`recv`](Self::recv)...)
///   must only be called from tasks. If another task is in the middle of an
///   operation on their side (which only happens if the contract above is
///   broken, or if that task was preempted), they spin until it is done.
///
/// The channel only remembers one waiting task per side: the last one that
/// polled.
pub struct Channel<T, S: Storage<T>> {
    /// The elements sent and not received yet.
    queue: Spsc<T, S>,

    /// The task waiting for an element, if any. The lock disables the
    /// interrupts, since it may be taken from interrupt handlers.
    receiver: Spinlock<Option<Waker>>,

    /// The task waiting for a free slot, if any.
    sender: Spinlock<Option<Waker>>,
}

impl<T, const N: usize> Channel<T, Array<T, N>> {
    /// Creates an empty channel of capacity `N`, without allocating memory.
    ///
    /// # Panics
    /// Panics if `N` is not a power of two.
    #[must_use]
    pub const fn new() -> Self {
        Self::from_queue(Spsc::new())
    }
}

impl<T, const N: usize> Default for Channel<T, Array<T, N>> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Channel<T, Box<[Slot<T>]>> {
    /// Creates an empty channel whose storage of `capacity` elements is
    /// allocated on the heap.
    ///
    /// # Panics
    /// Panics if `capacity` is not a power of two.
    #[must_use]
    #[track_caller]
    pub fn with_capacity(capacity: usize) -> Self {
        Self::from_queue(Spsc::with_capacity(capacity))
    }
}

impl<T, S: Storage<T>> Channel<T, S> {
    const fn from_queue(queue: Spsc<T, S>) -> Self {
        Self {
            queue,
            receiver: Spinlock::new(None),
            sender: Spinlock::new(None),
        }
    }

    /// Returns the maximum number of elements in the channel.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.queue.capacity()
    }

    /// Returns the number of elements in the channel. The result may be
    /// outdated as soon as it is returned.
    #[must_use]
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    /// Returns true if the channel contains no element. The result may be
    /// outdated as soon as it is returned.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// Sends an element without waiting, and wakes up the receiver. This
    /// function can be called from an interrupt handler.
    ///
    /// # Errors
    /// Gives the element back if the channel is full, or if another sender is
    /// in the middle of an operation.
    pub fn try_send(&self, value: T) -> Result<(), T> {
        let Some(mut producer) = self.queue.producer() else {
            return Err(value);
        };
        producer.push(value)?;
        drop(producer);
        wake(&self.receiver);
        Ok(())
    }

    /// Receives an element without waiting, and wakes up the sender if an
    /// element was received. This function can be called from an interrupt
    /// handler. Returns `None` if the channel is empty, or if another receiver
    /// is in the middle of an operation.
    pub fn try_recv(&self) -> Option<T> {
        let value = self.queue.consumer()?.pop()?;
        wake(&self.sender);
        Some(value)
    }

    /// Attempts to receive an element. If the channel is empty, the task of
    /// the given context is woken up when an element is sent.
    ///
    /// This function must only be called from a task (see [`Channel`]).
    pub fn poll_recv(&self, cx: &mut Context<'_>) -> Poll<T> {
        self.poll_consumer(cx, Consumer::pop)
    }

    /// Waits for an element and receives it.
    ///
    /// This function must only be called from a task (see [`Channel`]).
    pub async fn recv(&self) -> T {
        poll_fn(|cx| self.poll_recv(cx)).await
    }

    /// Sends an element, waiting for a free slot if the channel is full.
    ///
    /// This function must only be called from a task (see [`Channel`]).
    pub fn send(&self, value: T) -> Send<'_, T, S> {
        Send {
            channel: self,
            value: Some(value),
        }
    }

    /// Takes the producer, spinning while another sender holds it.
    fn producer(&self) -> Producer<'_, T, S> {
        loop {
            if let Some(producer) = self.queue.producer() {
                return producer;
            }
            core::hint::spin_loop();
        }
    }

    /// Takes the consumer, spinning while another receiver holds it.
    fn consumer(&self) -> Consumer<'_, T, S> {
        loop {
            if let Some(consumer) = self.queue.consumer() {
                return consumer;
            }
            core::hint::spin_loop();
        }
    }

    /// Attempts to receive with `pop`, which returns `None` when nothing could
    /// be received. If so, the task of the given context is registered to be
    /// woken up when an element is sent. The sender is woken up when something
    /// was received.
    fn poll_consumer<'a, R>(
        &'a self,
        cx: &mut Context<'_>,
        mut pop: impl FnMut(&mut Consumer<'a, T, S>) -> Option<R>,
    ) -> Poll<R> {
        let mut consumer = self.consumer();
        let mut received = pop(&mut consumer);
        if received.is_none() {
            register(&self.receiver, cx);
            // An element may have been sent after the channel was found empty
            // but before the waker was registered, in which case the sender
            // did not wake anybody up: try again.
            received = pop(&mut consumer);
        }
        drop(consumer);

        match received {
            Some(received) => {
                wake(&self.sender);
                Poll::Ready(received)
            }
            None => Poll::Pending,
        }
    }

    /// Attempts to send `value`. If the channel is full, the task of the given
    /// context is registered to be woken up when an element is received, and
    /// the value is given back.
    fn poll_push(&self, cx: &mut Context<'_>, value: T) -> Result<(), T> {
        let mut producer = self.producer();
        let pushed = match producer.push(value) {
            Ok(()) => Ok(()),
            Err(value) => {
                register(&self.sender, cx);
                // A slot may have been freed after the channel was found full
                // but before the waker was registered: try again.
                producer.push(value)
            }
        };
        drop(producer);

        if pushed.is_ok() {
            wake(&self.receiver);
        }
        pushed
    }
}

impl<T: Copy, S: Storage<T>> Channel<T, S> {
    /// Sends as many elements of `values` as there are free slots, without
    /// waiting, and wakes up the receiver if any element was sent. Returns the
    /// number of elements sent, which is 0 if another sender is in the middle
    /// of an operation. This function can be called from an interrupt handler.
    pub fn try_send_slice(&self, values: &[T]) -> usize {
        let Some(mut producer) = self.queue.producer() else {
            return 0;
        };
        let sent = producer.push_slice(values);
        drop(producer);
        if sent > 0 {
            wake(&self.receiver);
        }
        sent
    }

    /// Receives as many elements as fit in `out`, without waiting, and wakes
    /// up the sender if any element was received. Returns the number of
    /// elements received, which is 0 if another receiver is in the middle of
    /// an operation. This function can be called from an interrupt handler.
    pub fn try_recv_slice(&self, out: &mut [T]) -> usize {
        let Some(mut consumer) = self.queue.consumer() else {
            return 0;
        };
        let received = consumer.pop_slice(out);
        drop(consumer);
        if received > 0 {
            wake(&self.sender);
        }
        received
    }

    /// Attempts to receive as many elements as fit in `out`. If the channel is
    /// empty, the task of the given context is woken up when an element is
    /// sent. Returns immediately with 0 if `out` is empty.
    ///
    /// This function must only be called from a task (see [`Channel`]).
    pub fn poll_recv_slice(&self, cx: &mut Context<'_>, out: &mut [T]) -> Poll<usize> {
        if out.is_empty() {
            return Poll::Ready(0);
        }
        self.poll_consumer(cx, |consumer| match consumer.pop_slice(out) {
            0 => None,
            received => Some(received),
        })
    }

    /// Waits for at least one element, then receives as many elements as fit
    /// in `out`. Returns the number of elements received, which is 0 only if
    /// `out` is empty.
    ///
    /// This function must only be called from a task (see [`Channel`]).
    pub async fn recv_slice(&self, out: &mut [T]) -> usize {
        poll_fn(|cx| self.poll_recv_slice(cx, out)).await
    }
}

impl<T, S: Storage<T>> fmt::Debug for Channel<T, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Channel")
            .field("len", &self.len())
            .field("capacity", &self.capacity())
            .finish_non_exhaustive()
    }
}

/// The future of [`Channel::send`], which completes once the element has
/// been sent.
#[must_use = "futures do nothing unless polled"]
pub struct Send<'a, T, S: Storage<T>> {
    channel: &'a Channel<T, S>,

    /// The element to send, until it is sent.
    value: Option<T>,
}

// The element is never pinned: it is moved into the channel by value.
impl<T, S: Storage<T>> Unpin for Send<'_, T, S> {}

impl<T, S: Storage<T>> Future for Send<'_, T, S> {
    type Output = ();

    /// # Panics
    ///
    /// Panics if polled again after completion.
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = self.get_mut();
        let value = this.value.take().expect("Send polled after completion");
        match this.channel.poll_push(cx, value) {
            Ok(()) => Poll::Ready(()),
            Err(value) => {
                this.value = Some(value);
                Poll::Pending
            }
        }
    }
}

impl<T, S: Storage<T>> fmt::Debug for Send<'_, T, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Send")
            .field("sent", &self.value.is_none())
            .finish_non_exhaustive()
    }
}

/// Registers the waker of the given context in `slot`, cloning it only if it
/// would not wake up the same task as the registered one.
///
/// Cloning and dropping a waker run the code of its executor, which could
/// take the lock of `slot` again (e.g. by dropping a future that uses the
/// channel): both are done without holding the lock. Since there is a single
/// user per side, nobody else can register a waker in between, so the slot
/// only changes if the other side takes the waker to wake it up, which is
/// harmless.
fn register(slot: &Spinlock<Option<Waker>>, cx: &Context<'_>) {
    let registered = slot
        .lock()
        .as_ref()
        .is_some_and(|waker| waker.will_wake(cx.waker()));
    if registered {
        return;
    }

    let waker = cx.waker().clone();
    let previous = slot.lock().replace(waker);
    drop(previous);
}

/// Wakes up the task registered in `slot`, if any. The lock is released
/// before waking the task up, so that it is not held while the waker pushes
/// the task into its executor.
fn wake(slot: &Spinlock<Option<Waker>>) {
    let waker = slot.lock().take();
    if let Some(waker) = waker {
        waker.wake();
    }
}

#[cfg(test)]
mod tests {
    use alloc::{sync::Arc, task::Wake, vec::Vec};
    use core::{
        pin::pin,
        sync::atomic::{AtomicUsize, Ordering},
        task::{Context, Poll, Waker},
    };

    use super::{ArrayChannel, HeapChannel};
    use crate::test::ktest;

    /// A waker counting how many times it was woken up.
    struct CountingWaker(AtomicUsize);

    impl CountingWaker {
        fn new() -> (Arc<Self>, Waker) {
            let counter = Arc::new(Self(AtomicUsize::new(0)));
            let waker = Waker::from(Arc::clone(&counter));
            (counter, waker)
        }

        fn count(&self) -> usize {
            self.0.load(Ordering::SeqCst)
        }
    }

    impl Wake for CountingWaker {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[ktest]
    fn elements_are_received_in_order() {
        let channel = ArrayChannel::<u32, 8>::new();
        for round in 0..10 {
            for i in 0..5 {
                channel.try_send(round * 10 + i).unwrap();
            }
            assert_eq!(channel.len(), 5);
            for i in 0..5 {
                assert_eq!(channel.try_recv(), Some(round * 10 + i));
            }
            assert_eq!(channel.try_recv(), None);
        }
    }

    #[ktest]
    fn full_channel_gives_the_element_back() {
        let channel = ArrayChannel::<u32, 4>::new();
        for i in 0..4 {
            channel.try_send(i).unwrap();
        }
        assert_eq!(channel.try_send(4), Err(4));
        assert_eq!(channel.try_recv(), Some(0));
    }

    #[ktest]
    fn sending_wakes_up_the_receiver() {
        let channel = ArrayChannel::<u32, 4>::new();
        let (counter, waker) = CountingWaker::new();
        let mut cx = Context::from_waker(&waker);
        assert!(channel.poll_recv(&mut cx).is_pending());
        assert_eq!(counter.count(), 0);

        channel.try_send(7).unwrap();
        assert_eq!(counter.count(), 1, "The receiver was not woken up");
        assert_eq!(channel.poll_recv(&mut cx), Poll::Ready(7));
    }

    #[ktest]
    fn receiving_wakes_up_the_sender() {
        let channel = ArrayChannel::<u32, 2>::new();
        channel.try_send(0).unwrap();
        channel.try_send(1).unwrap();

        let (counter, waker) = CountingWaker::new();
        let mut cx = Context::from_waker(&waker);
        let mut send = pin!(channel.send(2));
        assert!(send.as_mut().poll(&mut cx).is_pending());
        assert_eq!(counter.count(), 0);

        assert_eq!(channel.try_recv(), Some(0));
        assert_eq!(counter.count(), 1, "The sender was not woken up");
        assert!(send.as_mut().poll(&mut cx).is_ready());
        assert_eq!(channel.try_recv(), Some(1));
        assert_eq!(channel.try_recv(), Some(2));
    }

    #[ktest]
    fn slices_are_sent_and_received() {
        let channel = ArrayChannel::<u8, 8>::new();
        assert_eq!(channel.try_send_slice(b"hello world"), 8);
        let (_, waker) = CountingWaker::new();
        let mut cx = Context::from_waker(&waker);

        let mut out = [0; 5];
        assert_eq!(channel.poll_recv_slice(&mut cx, &mut out), Poll::Ready(5));
        assert_eq!(&out, b"hello");
        assert_eq!(channel.try_recv_slice(&mut out), 3);
        assert_eq!(&out[..3], b" wo");
        assert!(channel.poll_recv_slice(&mut cx, &mut out).is_pending());
        assert_eq!(channel.poll_recv_slice(&mut cx, &mut []), Poll::Ready(0));
    }

    #[ktest]
    fn heap_channel_has_the_given_capacity() {
        let channel = Arc::new(HeapChannel::<Vec<u32>>::with_capacity(16));
        assert_eq!(channel.capacity(), 16);
        for i in 0..16 {
            channel.try_send(alloc::vec![i]).unwrap();
        }
        assert!(channel.try_send(Vec::new()).is_err());
        assert_eq!(channel.try_recv(), Some(alloc::vec![0]));
    }
}
