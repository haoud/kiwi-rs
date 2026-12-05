<a name="readme-top"></a>

<div align="center">
  <a href="https://github.com/haoud/kiwi-rs">
    <img src="images/logo.svg" alt="Kiwi logo" width="128" height="128">
  </a>

  <h1 align="center">Kiwi</h1>

  <p align="center">
    A hybrid kernel written in Rust, built for the desktop with a focus on
    stability, performance and security.
    <br />
    <br />
    <a href="#getting-started"><strong>Getting started »</strong></a>
    ·
    <a href="https://github.com/haoud/kiwi-rs/issues">Report Bug</a>
    ·
    <a href="https://github.com/haoud/kiwi-rs/issues">Request Feature</a>
  </p>

  <p align="center">
    <img src="https://img.shields.io/badge/language-Rust-b7410e?logo=rust" alt="Rust">
    <img src="https://img.shields.io/badge/toolchain-nightly-orange" alt="Nightly toolchain">
    <img src="https://img.shields.io/badge/arch-x86__64-6db33f" alt="x86_64">
    <img src="https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-blue" alt="MIT / Apache-2.0">
  </p>
</div>

<!-- TABLE OF CONTENTS -->
<details>
  <summary>Table of Contents</summary>
  <ol>
    <li><a href="#about-the-project">About The Project</a></li>
    <li><a href="#features">Features</a></li>
    <li><a href="#roadmap">Roadmap</a></li>
    <li><a href="#project-layout">Project Layout</a></li>
    <li>
      <a href="#getting-started">Getting Started</a>
      <ul>
        <li><a href="#prerequisites">Prerequisites</a></li>
        <li><a href="#building-and-running">Building and Running</a></li>
        <li><a href="#configuration">Configuration</a></li>
      </ul>
    </li>
    <li><a href="#contributing">Contributing</a></li>
    <li><a href="#license">License</a></li>
    <li><a href="#acknowledgments">Acknowledgments</a></li>
  </ol>
</details>

## About The Project

Kiwi is an operating system kernel written from scratch in Rust. It is
designed for desktop use, and puts the emphasis on three goals:

- **Stability**: the kernel is written in Rust with as little `unsafe` code as
  possible, and every `unsafe` block must be documented
  (`clippy::undocumented_unsafe_blocks`).
- **Performance**: the kernel is designed for the machines found on a desk,
  with a few cores to a few dozen of them, a 1000 Hz timer for responsiveness
  and per-CPU data structures to avoid contention.
- **Security**: Kiwi follows a hybrid model. Performance-critical parts stay
  in the kernel, while the other services are meant to run as isolated
  userspace servers.

Kiwi targets **x86_64** first. Support for **RISC-V** and **ARM** (and maybe
32-bit x86) is planned later, which is why the kernel separates the
architecture-specific code (`kernel/src/arch/x86_64`) from a generic interface
(`kernel/src/arch/generic`).

> [!NOTE]
> Kiwi is in an early stage of development. The kernel boots, manages memory,
> schedules kernel threads on every CPU and provides a debug console, but there
> is no userspace yet.

<p align="right">(<a href="#readme-top">back to top</a>)</p>

## Features

**Boot and CPU**
- Boots with the [Limine](https://github.com/limine-bootloader/limine)
  bootloader, from an ISO image that works with both BIOS and UEFI.
- SMP support: every CPU found by the bootloader is started and used by the
  scheduler (up to 64 CPUs by default, see `MAX_CPUS`).
- GDT, TSS and IDT setup. CPU exceptions are reported with the registers, the
  decoded error code and a backtrace (see [docs/exceptions.md](docs/exceptions.md)):
  a fault in a kernel thread kills only that thread, and the others make the
  kernel panic. The double fault, the NMI and the machine check run on their
  own stacks, so that a kernel stack overflow is still reported.
- A panic on one CPU stops all the other CPUs.
- Interrupts through the Local APIC and the I/O APIC (the legacy PIC is
  disabled), with vectors allocated on demand and a handler per interrupt
  line registered at run time (see [docs/interrupts.md](docs/interrupts.md)).

**Memory**
- A metadata table that tracks the state of every physical page.
- A buddy allocator for physical memory (blocks of up to 16 MiB).
- A kernel heap, so that the kernel can use `alloc` (`Box`, `Vec`...): size
  classes with per-CPU caches, and the buddy allocator for large allocations.

**Time**
- The Local APIC timer, calibrated with the PIT, ticks at 1000 Hz on each CPU.
- `Instant` and `Duration` types with a better resolution than a timer tick.
- Per-CPU one-shot and periodic timers, which can be rearmed or cancelled from
  their own callback.

**Scheduling and concurrency**
- A preemptive scheduler for kernel threads, with pluggable scheduling
  policies. The current policy is a simple round-robin with a 50 ms time slice.
- Accounting of the busy and idle time of each CPU.
- A per-CPU asynchronous executor to run kernel `Future`s, with an async
  `sleep`.
- Spinlocks that disable interrupts while they are held, so that an interrupt
  handler can never deadlock on a lock held by the code it interrupted.

**Devices**
- A PS/2 keyboard driver, with US (QWERTY) and French (AZERTY) layouts.
- A framebuffer driver with PSF1 and PSF2 bitmap fonts (the Terminus font is
  embedded in the kernel).
- Kernel logs on the serial port.

**Debug console** (optional, enabled with `make run-debug`)
- A text user interface drawn on the framebuffer with
  [Ratatui](https://ratatui.rs), with line editing, command history and
  scrollback.
- A sidebar that monitors the CPU load and the memory usage, and a scrolling
  memory dump.
- Built-in commands: `help`, `cls`, `echo`, `history`, `mem`, `cpu`, `uptime`,
  `ver`, `ps`, `stress`, `keyb` (to change the keyboard layout) and `reboot`.

<p align="right">(<a href="#readme-top">back to top</a>)</p>

## Roadmap

- [x] Boot on x86_64 with Limine (BIOS and UEFI)
- [x] SMP, APIC and timers
- [x] Physical memory management and kernel heap
- [x] Preemptive scheduler and async executor
- [x] Keyboard, framebuffer and debug console
- [ ] Give the unused pages of the kernel heap back to the buddy allocator
- [ ] A fairer scheduling policy, with priorities
- [ ] Userspace: processes, system calls and virtual memory per process
- [ ] Inter-process communication and userspace servers
- [ ] Ports to RISC-V and ARM

<p align="right">(<a href="#readme-top">back to top</a>)</p>

## Project Layout

```
kiwi-rs/
├── kernel/                 The kernel (Cargo workspace)
│   ├── src/
│   │   ├── arch/           Architecture code: generic interface and x86_64
│   │   ├── mm/             Physical memory: page table, buddy allocator, heap
│   │   ├── scheduler/      Scheduler, tasks and scheduling policies
│   │   ├── future/         Per-CPU async executor
│   │   ├── time/           Instant, Duration and timers
│   │   ├── driver/         Device drivers (PS/2 keyboard)
│   │   ├── video/          Framebuffer and PSF fonts
│   │   ├── debug/          Kernel side of the debug console
│   │   ├── library/        Kernel library (locks, stacks, alignment...)
│   │   └── config.rs       Compile-time configuration
│   ├── crates/
│   │   ├── console/        The debug console, independent from the kernel
│   │   └── macros/         Procedural macros (e.g. #[init])
│   └── assets/fonts/       Embedded Terminus fonts
├── user/                   Userspace programs (empty for now)
├── iso/                    Files copied into the bootable ISO (Limine config)
├── scripts/                Scripts to build the ISO and run QEMU
└── Makefile
```

<p align="right">(<a href="#readme-top">back to top</a>)</p>

## Getting Started

### Prerequisites

- **Rust** with `rustup`, which you can install by following the instructions
  on the [official website](https://www.rust-lang.org/tools/install). You do
  not need to install the toolchain yourself: `rustup` reads
  `kernel/rust-toolchain.toml` and installs the right nightly toolchain, with
  `rust-src` and the `x86_64-unknown-none` target, on the first build.
- **QEMU** (`qemu-system-x86_64`) with SDL support, to run the kernel in a
  virtual machine.
- **xorriso**, to create the bootable ISO image.
- **git**, **make** and a **C compiler**: the first run downloads and builds
  the Limine tools in `bin/src/limine`.

On Debian or Ubuntu (including WSL 2), you can install them with:

```sh
sudo apt install qemu-system-x86 qemu-system-gui xorriso git make build-essential
```

> [!TIP]
> On WSL 2, the QEMU window is displayed with WSLg, available out of the box on
> Windows 11 and recent versions of Windows 10.

On macOS, follow [docs/macos.md](docs/macos.md).

### Building and Running

Clone the repository:
```sh
git clone https://github.com/haoud/kiwi-rs.git
cd kiwi-rs
```

Build the kernel and the userland programs:
```sh
make build
```

Run the kernel in QEMU:
```sh
make run
```

Run the kernel with the debug console:
```sh
make run-debug
```

Run the tests (unit and integration tests of the kernel in QEMU, and the tests
of the debug console on the host):
```sh
make test
```

| Command            | Description                                                    |
| ------------------ | -------------------------------------------------------------- |
| `make build`       | Build the kernel and the userland programs                     |
| `make run`         | Build the ISO image and run it in QEMU                         |
| `make build-debug` | Build the kernel with the debug console                        |
| `make run-debug`   | Build and run the kernel with the debug console                |
| `make test`        | Run all the tests (see [kernel/tests](kernel/tests/README.md)) |
| `make lint`        | Check the formatting and the lints (rustfmt, clippy)           |
| `make clean`       | Remove the build files                                         |

`make run` builds the ISO image in `bin/kiwi.iso`, then starts QEMU with 4
CPUs and 128 MiB of memory. The kernel logs are written on the serial port,
which QEMU redirects to your terminal.

### Configuration

A few parameters of the kernel are compile-time constants in
[`kernel/src/config.rs`](kernel/src/config.rs):

| Constant      | Default  | Description                                 |
| ------------- | -------- | ------------------------------------------- |
| `MAX_CPUS`    | 64       | Maximum number of CPUs used by the kernel   |
| `TIMER_HZ`    | 1000 Hz  | Frequency of the timer tick on each CPU     |
| `MAX_THREADS` | 32,768   | Maximum number of threads at the same time  |

The QEMU options (memory, number of CPUs, display) are in
[`scripts/run_iso.sh`](scripts/run_iso.sh).

<p align="right">(<a href="#readme-top">back to top</a>)</p>

## Contributing

Contributions are what make the open source community such an amazing place to
learn, inspire, and create. Any contributions you make are **greatly
appreciated**.

If you have a suggestion that would make this better, please fork the repo and
create a pull request. You can also simply open an issue with the tag
"enhancement". Don't forget to give the project a star! Thanks again!

1. Fork the Project
2. Create your Feature Branch (`git checkout -b feature/AmazingFeature`)
3. Commit your Changes (`git commit -m 'Add some AmazingFeature'`)
4. Push to the Branch (`git push origin feature/AmazingFeature`)
5. Open a Pull Request

Please make sure that `cargo clippy` (run in `kernel/`) does not report new
warnings: the project enables the `pedantic` lints, and every `unsafe` block
must have a `// SAFETY:` comment.

The documentation is written in English.

<p align="right">(<a href="#readme-top">back to top</a>)</p>

## License

Kiwi is dual-licensed under the Apache License, Version 2.0 and the MIT license.
See [LICENSE-APACHE](LICENSE-APACHE) and [LICENSE-MIT](LICENSE-MIT) for details.

The embedded Terminus font is distributed under the SIL Open Font License 1.1,
see [kernel/assets/fonts/README.md](kernel/assets/fonts/README.md).

<p align="right">(<a href="#readme-top">back to top</a>)</p>

## Acknowledgments

* [Limine](https://github.com/limine-bootloader/limine), the bootloader
* [Ratatui](https://ratatui.rs), for the debug console
* [pc-keyboard](https://github.com/rust-embedded-community/pc-keyboard), for the scancodes and keyboard layouts
* [Terminus Font](https://terminus-font.sourceforge.net/), by Dimitar Toshkov Zhekov
* [OSDev Wiki](https://wiki.osdev.org), an invaluable source of information
* [README Template](https://github.com/othneildrew/Best-README-Template)

<p align="right">(<a href="#readme-top">back to top</a>)</p>
