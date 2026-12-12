# Interrupts

The interrupts of the devices are not bound to fixed vectors: a driver
requests an interrupt line with a handler, and the kernel allocates a vector,
routes the line to it and calls the handler. The vectors are never visible to
the drivers. The CPU exceptions are described in
[exceptions.md](exceptions.md).

## Layers

Like in Linux (`kernel/irq/` and the `irq_chip` of each interrupt
controller), the code is split in two layers:

| Layer | Code | Role |
|-------|------|------|
| Arch-neutral | `kernel/src/arch/generic/irq/` | The handler of each line (`descriptor`), its registration (`request`, `Registration`), its call (`handle`), the `Context` |
| Architecture | `kernel/src/arch/x86_64/irq/` | The interrupt controller (`chip`), the vectors, the dispatch of the interrupts received by the CPU |

The descriptors are indexed by **line**, not by vector: the vectors are a
detail of `x86_64`, which keeps the line of each vector, and translates the
vector of an interrupt into its line before calling `irq::handle`.

### Porting to a new architecture

Like the other modules of `arch`, the arch-neutral code calls functions of
the architecture, in `arch::target::irq`. An architecture provides:

| Item | Role |
|------|------|
| `check_line(line) -> Result<(), Error>` | Whether the line exists (`InvalidLine`) |
| `activate_line(line) -> Result<(), Error>` | Gives the line a vector (or what the architecture uses to tell the interrupts apart), routes it and unmasks it, when its handler is registered (`NoFreeVector`) |
| `deactivate_line(line)` | Masks the line and frees its vector, when its handler is unregistered |
| `end_of_interrupt()` | Signals the end of the current interrupt |
| `Frame` | The saved state of the interrupted code |
| `instruction_pointer(&Frame) -> usize` | The address of the interrupted instruction |
| `from_user(&Frame) -> bool` | Whether the interrupted code ran in user mode |

`check_line`, `activate_line` and `deactivate_line` are called while holding the lock of the
descriptor of the line, so never concurrently for the same line. The
architecture also receives the interrupts itself: it finds the line of an
interrupt, builds a `Context`, calls `irq::handle(line, &context)`, then
`context.acknowledge_irq()`.
It counts the interrupts without line (timer, spurious and unexpected
interrupts) with `irq::stats::record`, and provides the cycle counter used to
time the handlers (`arch::target::time::timestamp` and `timestamp_frequency`).

The [interrupt guards](#interrupt-guards) count themselves in the per-CPU
header with `arch::target::percpu::irq_guard_enter(enabled)`,
`irq_guard_exit() -> Option<bool>` (the state to restore after the last guard)
and `irq_guards()`.

## Requesting an interrupt line

```rust
use alloc::sync::Arc;
use kernel::arch::irq::{self, Context, Handler, IrqStatus, Line};

// A driver whose state is static: a plain function.
fn keyboard_irq(_: &Context) -> IrqStatus {
    // ...
    IrqStatus::Handled
}
irq::request(Line::new(1), "ps2-keyboard", Handler::function(keyboard_irq))?.never_unloaded();

// A driver with a state per device: a closure.
let device = Arc::new(Device::new());
let handler = {
    let device = Arc::clone(&device);
    Handler::closure(move |_context| {
        if !device.raised_the_interrupt() {
            return IrqStatus::NotHandled;
        }
        // ...
        IrqStatus::Handled
    })
};
let registration = irq::request(Line::new(11), "my-device", handler)?;
// ...
drop(registration); // unregisters the handler
```

- **`Line`** is an interrupt line of the platform, numbered like the global
  system interrupts of ACPI: on a PC, the input pin of the I/O APIC. The ISA
  interrupts are assumed to use the pin of the same number (line 1 is the
  keyboard).
- **The name** of the handler (e.g. `ps2-keyboard`) only helps debugging:
  the debug console displays it next to the number of the line, like the name
  given to `request_irq` in Linux. It is copied into the descriptor of the
  line, truncated to 24 bytes, so a driver loaded at run time can be unloaded
  with the text of its name. The descriptor keeps the name of the last handler
  after it is unregistered, since the statistics of the line are kept too.
- **`Handler`** is either a plain function (`Handler::Function`), which costs
  nothing more than an indirect call, or a boxed closure
  (`Handler::Closure`, a `Box<dyn Fn>`) that owns or shares the state of its
  device. A closure is allocated once, when it is created: calling it costs an
  indirect call too.
- **`Context`** describes what the interrupt interrupted: the line, the
  address of the interrupted instruction, and whether it ran in user mode. A
  handler cannot change the state of the interrupted code. The context also
  lets a handler signal the end of the interrupt early (see
  [Dispatch](#dispatch)).
- **`IrqStatus`** tells whether the device of the handler raised the
  interrupt (`Handled`) or not (`NotHandled`), like `IRQ_HANDLED` and `IRQ_NONE`
  in Linux.
- **`Registration`** keeps the handler registered: dropping it unregisters
  the handler and disables the line. Dropping it waits
  for its handler to return if it is running on another CPU, so the state of
  the handler can be freed right after. A driver that is never unloaded (the
  keyboard) consumes it with `Registration::never_unloaded`.

A handler runs with the interrupts disabled, on the stack of the interrupted
code: it must be short and must never block. To switch to another thread, it
asks the scheduler for a reschedule (`scheduler::set_need_reschedule`), which
happens once the handler has returned. Since it runs while holding the lock
of its line (see [Dispatch](#dispatch)), it must never request a line nor drop
a registration.

## One handler per line

The lines are not shared: requesting a line that already has a handler fails
with `Error::LineBusy`. The request of a line allocates its vector and unmasks
it; dropping its registration masks it and frees its vector.

Sharing a line is only needed by the legacy interrupts of PCI (INTx), whose
four pins per device are wired to a few lines of the I/O APIC. The ISA
interrupts have a line per device, and the MSI and MSI-X interrupts of PCI
have a vector per device (or per queue): the PCI drivers are expected to use
them. Sharing can be added back by keeping a list of handlers per line, all
called on each interrupt; `IrqStatus` already tells which one handled it.

## Vectors (`x86_64`)

| Vectors       | Use                                                              |
|---------------|------------------------------------------------------------------|
| `0x00..=0x1F` | CPU exceptions                                                   |
| `0x20..=0xDF` | Devices: allocated to the interrupt lines, from the lowest free one |
| `0xE0..=0xEF` | System interrupts of the CPU, at fixed vectors: the yield of a thread (`0xE0`), the timer (`0xEC`). `0xEF` is kept unused, for the tests |
| `0xF0..=0xFE` | Legacy PIC, remapped there and masked: only its spurious interrupts |
| `0xFF`        | Spurious interrupt of the local APIC, and of the IRQ 15 of the PIC |

The priority of an interrupt on the local APIC is the upper nibble of its
vector: the timer has a higher priority than the devices.

Like in Linux, the interrupts of the CPU itself (the timer, and later the
inter-processor interrupts) are not registered: they have a fixed vector, and
the dispatch calls their handler directly. Only the interrupt lines of the
devices get a vector on demand. The table of the vectors of `x86_64`
(`VECTORS`) keeps the line of each vector and the vector of each line: a
vector of the devices is free when it has no line.

## Dispatch

Every interrupt goes through `trap_handler`:

1. The vectors below `0x20` are exceptions (see [exceptions.md](exceptions.md)).
2. The yield vector is a software interrupt, raised by a thread to give up its
   CPU (`arch::thread::yield_now`, see [preemption](preemption.md)). It goes
   straight to step 7: it does not come from the local APIC, so there is no end
   of interrupt to signal.
3. The timer vector calls the handler of the timer directly.
4. The spurious vectors (legacy PIC and local APIC) are ignored, without an
   end of interrupt.
5. For a vector of the devices, the line of the vector is looked up, and
   `irq::handle` calls the handler of the line, by reference, while holding
   the lock of its descriptor. A vector without line, or a line without
   handler, is unexpected, and an interrupt that its handler does not claim
   (`NotHandled`) is unclaimed (see [Unclaimed interrupts](#unclaimed-interrupts)).
6. The end of interrupt is signaled to the local APIC, unless the handler
   already did it.
7. The trap returns to the scheduler, which decides whether the interrupted
   thread continues. A trap nested in a handler (one that enables the
   interrupts, like the parking loop of the tests) resumes that handler
   instead.

The end of interrupt is signaled after the handler, so that a
level-triggered interrupt is not raised again before its device was serviced
(Linux does the same for these interrupts, in `handle_fasteoi_irq`). A
handler that waits for another interrupt of the same or of a lower priority
before returning must signal it earlier with `Context::acknowledge_irq`, since the
local APIC delivers none of them until then. The timer does it first, like the
local timer of Linux: the tests park the CPUs in its handler until the next
tick. `Context::acknowledge_irq` signals the end of interrupt only once, even if
it is called several times.

The handler is called while holding the lock of its descriptor, which gives
the same guarantees as Linux without copying anything:

- A line is handled by one CPU at a time: if another CPU receives it, it
  waits until the handler returns (Linux marks the interrupt in progress with
  `IRQD_IRQ_INPROGRESS`).
- Dropping a registration takes this lock, so it waits for its handler to
  return: once dropped, the handler never runs again (Linux waits for it in
  `free_irq`, with `synchronize_irq`). The closure is freed after the lock
  is released, never in an interrupt.

In exchange, a handler must never request a line nor drop a registration: it
would wait for the lock it holds, or take the locks in the wrong order.

## Unclaimed interrupts

The spurious interrupts, the unexpected ones and the ones that a handler does
not claim may come in floods: a line stuck active, or a device that is not
configured, raises them as fast as they are handled. Writing a log line on the
serial port costs far more than handling an interrupt (about 500 times more
under QEMU), so logging each of them would freeze the CPU that receives them.

They are counted with a `ReportLimit` (`kernel/src/library/report.rs`), and
only the first 1000 are logged. The last message logged says that the next
ones will not be, so that their absence is not a surprise:

```text
Interrupt on line 1 not handled (#1)
...
Interrupt on line 1 not handled (#1000, the next ones are not logged anymore)
```

The unclaimed interrupts are counted per line, in its descriptor, and the
count starts again when a handler is registered: the limit only silences the
line that floods the log. The spurious and unexpected interrupts of `x86_64`
are counted in the dispatch, for all the vectors together. Linux counts the
unclaimed interrupts in a similar way (`note_interrupt`), and also disables a
line whose interrupts are almost never claimed, which Kiwi does not do yet.

## Statistics

The interrupts are counted for debugging, and the debug console displays them
(the Interrupts panel and the `irq` command). `kernel/src/arch/generic/irq/stats.rs`
gathers two kinds of counters:

- The interrupts of a line are counted by its descriptor, for all the CPUs
  together, since a line can be routed to any CPU. `irq::handle` times the call
  of the handler, while it already holds the lock of the descriptor, so the
  counters cost no atomic read-modify-write. They are kept when the handler of
  the line changes.
- The interrupts without line (the timer, the spurious and the unexpected
  interrupts) are counted by each CPU, which is the only writer of its
  counters. Only the timer is timed: the others have no handler. The timer
  also measures its jitter, the gap between its period and the time elapsed
  between two ticks.

The handlers are timed with the cycle counter of the CPU (the TSC on
`x86_64`), whose frequency is measured while calibrating the Local APIC timer
of the bootstrap processor. Both kinds of counters use `DurationStats`
(`kernel/src/library/stats.rs`): a count, a total, a maximum since the boot,
and a recent maximum that the console resets each time it reads it, which is
why the console must be its only reader.

## Interrupt guards

`arch::irq::IrqGuard` disables the interrupts of the current CPU while it is
alive, and every spinlock and per-CPU access holds one (as well as
`arch::irq::without`). The guards of a CPU are counted, like `preempt_count`
in Linux: the interrupts are restored, to the state they had before the first
guard, when the last one is dropped. The guards can therefore be dropped in any
order, and a lock can be released while another one is still held. To prevent
the preemption of a thread without disabling the interrupts, use a preemption
guard instead (see [preemption](preemption.md)).

- A guard is neither `Send` nor `Sync`: dropping it changes the interrupts of
  the CPU that runs it, which must be the one that created it. A future cannot
  hold a lock or a per-CPU access across an `.await`.
- A guard that is forgotten (`mem::forget`) stays counted forever: the
  interrupts of its CPU are never restored.
- The nesting is one word of the per-CPU header (`gs:0x20` on x86_64): bit 0
  is the state of the interrupts before the first guard, the other bits count
  the guards. The first guard writes both at once, and a guard is dropped with
  a single `xadd`, so a non-maskable interrupt that takes guards always finds
  a consistent nesting.
- The guards are counted from the first instruction of each CPU, which sets up
  its per-CPU area without a lock (see [per-CPU variables](percpu.md)).
- The scheduler resumes a thread (`arch::thread::execute`) with the interrupts
  disabled by `arch::irq::without_noguard`, not by a guard, and no guard alive:
  the thread restores the interrupts of its own context, and its locks nest
  from zero. The closure given to `without_noguard` must not return or keep a
  guard. The lock of the thread is not held while it runs, and the executor is
  polled with the interrupts enabled, like when the CPU has no thread to run.

## Locking

The I/O APIC is only reachable through the lock of `IO_APIC`: its methods take
`&mut self`, so its registers (selected, then read or written, in two steps)
are never accessed by two CPUs at the same time. The registers of the local
APIC are private to its module, which only exposes safe operations (end of
interrupt, IPIs, timer).

The locks are always taken in the same order: the descriptor of a line
(generic), then the vectors of the lines (`VECTORS`, in `x86_64`), then the
I/O APIC. The dispatch reads the line of a vector and releases `VECTORS`
before taking the descriptor. If the line is disabled meanwhile, the
interrupt finds the line without handler and is only logged; if the line was
even requested again, its new handler is called once for nothing, and returns
`NotHandled`.

## Comparison with other kernels

- **Linux** separates the IRQ number given to the driver by its bus (ACPI,
  PCI), the hierarchy of `irq_domain` that translates it, and the vector,
  allocated per CPU by the vector domain when the interrupt is activated.
  Drivers call `request_irq(irq, handler, flags, name, dev_id)`, and the
  shared handlers (`IRQF_SHARED`) are chained on the same `irq_desc`.
- **Windows** assigns the interrupt resources with the Plug and Play manager
  and the arbiters of the HAL; a driver connects its interrupt service
  routine with `IoConnectInterruptEx`, which returns `TRUE` if its device
  raised the interrupt.
- **Kiwi** follows the same principle on a smaller scale: the driver gives a
  line, and the vector is an internal detail of the architecture. Unlike
  Linux and Windows, a line has a single handler.

## Limitations

- The address of the I/O APIC is fixed, and the interrupt source overrides of
  ACPI are not read: a single I/O APIC is supported, and the ISA interrupts
  must use the pin of the same number.
- Every line is edge-triggered, active high, and delivered to the bootstrap
  processor. The level-triggered interrupts (PCI) will need the trigger mode
  and the polarity given by the ACPI tables.
- The vectors are global, not per CPU as in Linux: the affinity of an
  interrupt cannot be changed yet.
- An interrupt that no handler claims is only counted, and logged up to a
  limit: a line stuck active is not disabled, unlike in Linux
  (`note_interrupt`).
- The lines are not shared (see [One handler per line](#one-handler-per-line)).
- No MSI or MSI-X, and no deferred work (bottom halves, threaded handlers).
- The durations of the handlers assume that every CPU counts cycles at the
  frequency measured on the bootstrap processor.
