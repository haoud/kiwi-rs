# Per-CPU variables

A static annotated with `#[per_cpu]` has one copy per CPU. The current CPU
reaches its own copy with `local()`, which returns a guard that disables the
interrupts of the CPU while it is alive, so that the thread can neither be
interrupted by code using the same copy nor move to another CPU:

```rust
#[per_cpu]
static NEED_RESCHEDULE: Cell<bool> = Cell::new(false);

NEED_RESCHEDULE.local().set(true);
```

The code lives in `kernel/src/arch/generic/percpu.rs`, the macro in
`kernel/crates/macros`, and the x86_64 part in
`kernel/src/arch/x86_64/percpu.rs` and `kernel/src/arch/x86_64/config/link.ld`.

## Layout

The linker gathers the per-CPU variables in the `.percpu` section. It is a
template that is never read nor written: each CPU has its own per-CPU area, as
large and as aligned as the section, and finds a variable in it at the same
offset as in the section. On x86_64, the GS segment of each CPU points to its
area.

- The area starts with a header that belongs to the architecture
  (`PerCpuArchData` on x86_64): the base of the area at offset 0, read by
  `local()` to find the area, the stack pointers used by the assembly code
  at offsets 0x08 and 0x10, and the counters of the preemption guards at
  offset 0x18 (see [preemption](preemption.md)) and of the interrupt guards at
  offset 0x20 (see [interrupts](interrupts.md#interrupt-guards)), each updated
  by a single instruction relative to GS. It is reserved by a static of its
  own, placed first by the linker, so the space reserved always matches the
  structure. Its layout is `repr(C)` and its offsets are checked at compile
  time.
- The section is aligned like its most aligned variable, as computed by the
  linker (`__percpu_align`), and so is each area: a variable aligned in the
  section stays aligned in every area. A variable cannot be aligned on more
  than a page, the largest alignment of the boot allocator: it does not
  compile.

## Setup

Every lock and interrupt guard uses the per-CPU area (the guards of a CPU are
counted in its header, see [interrupts](interrupts.md#interrupt-guards)), so
the per-CPU area of a CPU is set up as its first action, before any lock:

- The area of the bootstrap processor is reserved by the linker at the start
  of `.bss`, so it is set up (`arch::percpu::setup`) before any allocator
  exists.
- The bootstrap processor allocates the areas of all the application
  processors in a single block of the boot allocator before starting them, and
  each one sets up its own (`arch::percpu::setup_at`) as its first action.

Setting up an area writes its header, points the CPU to it, then runs the
constructor of each variable, which writes its initial value in the area. The
initializer of a per-CPU variable must be a constant expression, evaluated at
compile time: a constructor cannot read another per-CPU variable, which may not
be constructed yet, and the order of the constructors does not matter. A value
that must be computed at run time can use a `LazyCell`.

A known gap, deliberately ignored: a non-maskable interrupt, or a panic, before
`setup_at` writes the header would take an interrupt guard (the log is behind a
lock) while the per-CPU area of the CPU is not set up yet. The window is a few
instructions at the start of each CPU, before the kernel enables anything that
could send an NMI, so the risk is considered negligible.

## Rules

- The type of a per-CPU variable must be `Send`: a value can leave the copy of
  a CPU (cloned, or moved out with `Cell::take` or `RefCell::replace`) and then
  move to another CPU with its thread. An `Rc` cannot be a per-CPU variable,
  for example. A type that is only `!Send` because of raw pointers must justify
  an `unsafe impl Send`, like the cache of the kernel heap.
- The guard returned by `local()` is neither `Send` nor `Sync`: its reference
  is only valid on the CPU that created it.
- Code that cannot take a guard (the kernel heap) uses `local_unchecked()`,
  with the interrupts disabled. The interrupt guards use the header instead.
