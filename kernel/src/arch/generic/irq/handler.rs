//! The interrupt handlers, and what they return.
use alloc::boxed::Box;

use super::Context;

/// What an interrupt handler did with an interrupt.
///
/// The handler tells whether its device raised the interrupt, like
/// `IRQ_HANDLED` and `IRQ_NONE` in Linux. An interrupt that its handler does
/// not claim is logged: it may come from a device that is not configured, or
/// from a line stuck active.
///
/// This is not the end of the interrupt, which the interrupt controller is
/// told about separately (see [`Context::acknowledge_irq`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IrqStatus {
    /// The device of the handler raised the interrupt, which was handled.
    Handled,
    /// The device of the handler did not raise the interrupt.
    NotHandled,
}

/// A function called when an interrupt is received: either a plain function,
/// or a closure that owns or shares the state of the device it serves.
///
/// A handler runs with the interrupts disabled, on the stack of the
/// interrupted code: it must be short and must not block. To switch to
/// another thread, it asks the scheduler for a reschedule, which happens once
/// the handler has returned.
///
/// The end of the interrupt is signaled after the handler, unless the handler
/// signals it earlier with [`Context::acknowledge_irq`].
///
/// The handler of a line is called while holding its lock: a handler must
/// never request a line nor drop a [`Registration`](super::Registration),
/// which would wait for this lock.
pub enum Handler {
    /// A plain function, for a driver whose state is static (such as the
    /// keyboard). Calling it costs nothing more than an indirect call.
    Function(fn(&Context) -> IrqStatus),

    /// A boxed closure, for a driver with a state per device. It is allocated
    /// once, when the handler is created, and called by reference on each
    /// interrupt. It is dropped with its registration.
    Closure(Box<dyn Fn(&Context) -> IrqStatus + Send + Sync>),
}

impl Handler {
    /// Creates a handler that calls the plain function `function`.
    #[must_use]
    pub const fn function(function: fn(&Context) -> IrqStatus) -> Self {
        Self::Function(function)
    }

    /// Creates a handler that calls the closure `closure`.
    pub fn closure(closure: impl Fn(&Context) -> IrqStatus + Send + Sync + 'static) -> Self {
        Self::Closure(Box::new(closure))
    }

    /// Calls the handler with the context of the interrupt.
    #[must_use]
    pub fn call(&self, context: &Context) -> IrqStatus {
        match self {
            Self::Function(function) => function(context),
            Self::Closure(closure) => closure(context),
        }
    }
}

impl From<fn(&Context) -> IrqStatus> for Handler {
    fn from(function: fn(&Context) -> IrqStatus) -> Self {
        Self::Function(function)
    }
}

impl core::fmt::Debug for Handler {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Function(function) => f
                .debug_tuple("Function")
                .field(&(*function as *const ()))
                .finish(),
            Self::Closure(closure) => f
                .debug_tuple("Closure")
                .field(&core::ptr::from_ref(&**closure).cast::<()>())
                .finish(),
        }
    }
}
