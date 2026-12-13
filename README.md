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

- Boots with [Limine](https://github.com/limine-bootloader/limine) on BIOS and
  UEFI, and uses every CPU (SMP).
- Interrupts through the Local and I/O APIC, with lines requested at run time
  ([docs/interrupts.md](docs/interrupts.md)).
- CPU exceptions reported with the registers and a backtrace
  ([docs/exceptions.md](docs/exceptions.md)).
- Physical memory managed by a buddy allocator, and a kernel heap with per-CPU
  caches.
- Per-CPU variables set up as the first action of each CPU, with constant
  initializers ([docs/percpu.md](docs/percpu.md)).
- A 1000 Hz timer on each CPU, with one-shot and periodic timers.
- A preemptive scheduler for kernel threads, whose preemption can be disabled
  without disabling the interrupts ([docs/preemption.md](docs/preemption.md)),
  wait queues to block threads ([docs/scheduler.md](docs/scheduler.md)), and a
  per-CPU async executor.
- PS/2 keyboard (QWERTY and AZERTY), framebuffer and serial logs.
- An optional debug console with a text user interface
  ([Ratatui](https://ratatui.rs)), enabled with `make run-debug`: it monitors
  the CPUs, the memory, the interrupts and the kernel heap.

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
│   │   ├── mm/             Physical memory: page metadata, buddy allocator, heap
│   │   ├── scheduler/      Scheduler, tasks and scheduling policies
│   │   ├── future/         Per-CPU async executor
│   │   ├── time/           Instant, Duration and timers
│   │   ├── driver/         Device drivers (PS/2 keyboard)
│   │   ├── video/          Framebuffer and PSF fonts
│   │   ├── debug/          Kernel side of the debug console
│   │   ├── library/        Kernel library (locks, channels, wait queues...)
│   │   ├── test/           Test framework of the kernel
│   │   └── config.rs       Compile-time configuration
│   ├── tests/              Integration tests, run in QEMU
│   ├── crates/
│   │   ├── console/        The debug console, independent from the kernel
│   │   ├── macros/         Procedural macros (e.g. #[init])
│   │   └── ring/           Ring buffers (lock-free SPSC included), no_std
│   └── assets/fonts/       Embedded Terminus fonts
├── user/                   Userspace programs (empty for now)
├── iso/                    Files copied into the bootable ISO (Limine config)
├── scripts/                Scripts to build the ISO and run QEMU
└── Makefile
```

<p align="right">(<a href="#readme-top">back to top</a>)</p>

## Getting Started

### Prerequisites

Kiwi needs **Rust** (installed with `rustup`, which installs the pinned nightly
toolchain on the first build), **QEMU**, **xorriso**, **git**, **make** and a
**C compiler**. Follow the guide for your system:

- [Linux (and WSL 2)](docs/linux.md)
- [macOS](docs/macos.md)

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

Please make sure that `make lint` and `make test` pass: the project enables
the `pedantic` lints, and every `unsafe` block must have a `// SAFETY:`
comment.

The documentation is written in English.

The rules of the project (code, tests, commits) are in
[AGENTS.md](AGENTS.md), which coding agents read too.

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
