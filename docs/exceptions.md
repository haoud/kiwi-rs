# CPU exceptions

The exceptions of the CPU are handled in `kernel/src/arch/x86_64/trap/`.

## What happens on an exception

| Exception                                   | Behaviour                                                         |
|---------------------------------------------|-------------------------------------------------------------------|
| Breakpoint (`int3`, #BP), debug (#DB)        | Logged with a full report, then the code resumes                  |
| Non-maskable interrupt (NMI)                 | Freezes the CPU if the kernel is panicking, logged otherwise      |
| Double fault (#DF), machine check (#MC)      | The kernel panics                                                 |
| Any other fault, in a kernel thread          | The thread is killed, the kernel continues                        |
| Any other fault, anywhere else               | The kernel panics                                                 |

A fault in a kernel thread only kills the thread when the thread runs with the
interrupts and the preemption enabled (see [preemption](preemption.md)),
outside of a trap handler. Otherwise, the thread may hold a
spinlock (spinlocks disable the interrupts) or be in a section under
`arch::irq::without`, or the fault occurred in a trap handler, which only
borrows the stack of the thread, even if it enabled the interrupts: the kernel
cannot know which locks would never be released, so it panics, like Linux. What a killed thread owned (its
closure, the memory it allocated) is leaked, since the kernel cannot unwind its
stack (`panic = "abort"`).

## Interrupt stacks

The double fault, the NMI and the machine check are handled on their own stack
(an entry of the Interrupt Stack Table of the TSS), allocated for each CPU at
boot. A double fault caused by an unusable stack (a kernel stack overflow, for
example) is therefore reported, instead of resetting the machine with a triple
fault.

A handler that runs on an interrupt stack always resumes the interrupted code
directly (`TrapExit::Resume`): if a thread was interrupted, its context must
not be saved on the interrupt stack, which the next exception would overwrite.

## Panics

The first CPU that panics logs the panic, then sends an NMI to every other CPU,
which freezes. A CPU that panics while the kernel is already panicking freezes
immediately, so that the first report is not mixed with its consequences.

## Reading a report

```
Page fault (#PF) (vector 14) on CPU 1, task 3
rip 0xffffffff80003a52  rsp 0xffff8000001ffee0  error 0x2
kernel write at 0xffffc00000000000: page not present (PageFaultError(WRITE))
cs  0x0008  ss  0x0010  rflags 0x282 Flags(RESERVED | SF | IF)
rax ...  (the 15 general purpose registers)
cr0 ...  cr2 ...  cr3 ...  cr4 ...
backtrace:
  #0  0xffffffff80003a52
  #1  0xffffffff8000b55d
  ...
```

The error code is decoded for the page faults and for the exceptions related
to a segment (#TS, #NP, #SS, #GP), whose error code names a selector.

The backtrace follows the chain of frame pointers (`rbp`): the target of the
kernel keeps them in every function, including the ones of `core` and `alloc`
(`"frame-pointer": "always"` in `kernel/src/arch/x86_64/config/kernel.json`).
Its addresses are printed raw. To resolve them, use a kernel binary that is not
stripped: the debug build (`cargo build` in `kernel/`), or the release build
with `strip = false` in `[profile.release]` of `kernel/Cargo.toml`. Then:

```sh
addr2line -f -C -e kernel/target/kernel/debug/kernel 0xffffffff80003a52 0xffffffff8000b55d
```
