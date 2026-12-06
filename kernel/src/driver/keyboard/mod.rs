//! The keyboard subsystem. Keyboard drivers (e.g. [`ps2`]) decode what the
//! hardware sends into [`KeyEvent`]s identifying the physical keys, and push
//! them into a queue with [`push_event`], usually from an interrupt handler.
//! The events are then consumed asynchronously with [`next_event`], and can be
//! translated into characters with an [`EventDecoder`] configured with the
//! current [`layout`].
//!
//! The key events, the decoding of the scancodes and the keyboard layouts
//! come from the `pc-keyboard` crate.
use core::task::{Context, Poll};

pub use pc_keyboard::{DecodedKey, EventDecoder, HandleControl, KeyCode, KeyEvent, KeyState};

use crate::library::channel::ArrayChannel;

pub mod layout;

#[cfg(target_arch = "x86_64")]
pub mod ps2;

/// The number of events that can be queued before new events are dropped.
const QUEUE_CAPACITY: usize = 64;

/// The key events not consumed yet, filled by the keyboard drivers and emptied
/// by the consumer of the events. Sending an event from an interrupt handler
/// never allocates memory nor waits for the consumer.
static EVENTS: ArrayChannel<KeyEvent, QUEUE_CAPACITY> = ArrayChannel::new();

/// Pushes a key event into the queue and wakes up the task waiting for it.
/// The event is dropped if the queue is full. This function can be called from
/// an interrupt handler.
pub fn push_event(event: KeyEvent) {
    // The queue is full when nobody consumes the events (e.g. when the
    // kernel is built without the debug console): drop the event. The send
    // also fails if two drivers push an event at the same time.
    if let Err(event) = EVENTS.try_send(event) {
        log::trace!("Keyboard: event queue full, dropping {:?}", event.code);
    }
}

/// Attempts to get the next key event. If there is none, the task of the given
/// context is woken up when a key event is pushed.
///
/// The queue only remembers one waker: the keyboard is meant to have a single
/// consumer, which receives all the key events.
pub fn poll_event(cx: &mut Context<'_>) -> Poll<KeyEvent> {
    EVENTS.poll_recv(cx)
}

/// Waits for the next key event.
pub async fn next_event() -> KeyEvent {
    EVENTS.recv().await
}

/// Tests of the queue of key events, documented as a FIFO of bounded capacity
/// that drops the new events when it is full, and wakes up the task waiting for
/// an event when an event is pushed. No key is pressed during the tests.
#[cfg(test)]
mod tests {
    use alloc::{sync::Arc, task::Wake, vec::Vec};
    use core::{
        sync::atomic::{AtomicUsize, Ordering},
        task::{Context, Poll, Waker},
    };

    use super::{KeyCode, KeyEvent, KeyState};
    use crate::test::ktest;

    /// A waker counting how many times it was woken up.
    struct CountingWaker(AtomicUsize);

    impl Wake for CountingWaker {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Pops an event without waiting, or returns `None` if the queue is empty.
    fn try_pop() -> Option<KeyEvent> {
        let mut context = Context::from_waker(Waker::noop());
        match super::poll_event(&mut context) {
            Poll::Ready(event) => Some(event),
            Poll::Pending => None,
        }
    }

    /// Empties the queue.
    fn drain() {
        while try_pop().is_some() {}
    }

    /// Returns a distinct event for each index.
    fn event(index: usize) -> KeyEvent {
        const CODES: [KeyCode; 4] = [KeyCode::A, KeyCode::B, KeyCode::C, KeyCode::D];
        let state = if (index / CODES.len()).is_multiple_of(2) {
            KeyState::Down
        } else {
            KeyState::Up
        };
        KeyEvent::new(CODES[index % CODES.len()], state)
    }

    #[ktest]
    fn events_are_received_in_order() {
        drain();
        for i in 0..10 {
            super::push_event(event(i));
        }
        for i in 0..10 {
            assert_eq!(try_pop(), Some(event(i)));
        }
        assert_eq!(try_pop(), None);
    }

    #[ktest]
    fn full_queue_drops_the_new_events() {
        drain();
        // Find the capacity of the queue: push events until one is dropped.
        let mut pushed = 0;
        for i in 0..1000 {
            super::push_event(event(i % 8));
            pushed += 1;
        }
        let mut received = Vec::new();
        while let Some(event) = try_pop() {
            received.push(event);
        }
        assert!(
            !received.is_empty() && received.len() < pushed,
            "The queue is not bounded"
        );
        // The oldest events are kept, in order.
        for (i, event) in received.iter().enumerate() {
            assert_eq!(*event, self::event(i % 8));
        }
    }

    #[ktest]
    fn pushing_an_event_wakes_up_the_waiting_task() {
        drain();
        let waker = Arc::new(CountingWaker(AtomicUsize::new(0)));
        let as_waker = Waker::from(Arc::clone(&waker));
        let mut context = Context::from_waker(&as_waker);
        assert!(super::poll_event(&mut context).is_pending());

        super::push_event(event(0));
        assert_eq!(
            waker.0.load(Ordering::SeqCst),
            1,
            "The waiting task was not woken up"
        );
        assert_eq!(super::poll_event(&mut context), Poll::Ready(event(0)));
    }
}
