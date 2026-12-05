# Building Kiwi on Linux

These steps are written for Debian and Ubuntu, and also work in WSL 2 on
Windows. On another distribution, install the same tools with its package
manager. Run every command in a terminal.

## 1. Install the tools

The package manager installs QEMU (with its SDL display), `xorriso`, `git`,
`make` and a C compiler:

```sh
sudo apt install qemu-system-x86 qemu-system-gui xorriso git make build-essential
```

Install Rust with [rustup](https://rustup.rs) (choose the default
installation), not with the `rustc` or `cargo` packages of the distribution,
which do not support nightly toolchains:

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source "$HOME/.cargo/env"
```

The nightly toolchain pinned in `kernel/rust-toolchain.toml` is installed
automatically on the first build, with `rust-src` and the
`x86_64-unknown-none` target.

## 2. Get the code

```sh
git clone https://github.com/haoud/kiwi-rs.git
cd kiwi-rs
```

The first run downloads and builds the Limine tools in `bin/src/limine`.

## 3. Build and run

```sh
make build      # the first build downloads the toolchain and takes a while
make run        # boots Kiwi in QEMU
make run-debug  # the same, with the debug console
make test       # runs the tests
```

QEMU uses its SDL display on Linux; set `KIWI_DISPLAY` to choose another one
(for example `KIWI_DISPLAY=gtk make run`). Type `keyb fr` in the debug console
for an AZERTY keyboard.

On WSL 2, the QEMU window is displayed with WSLg, available out of the box on
Windows 11 and recent versions of Windows 10. Keep the repository in the Linux
file system (such as `~/kiwi-rs`), not under `/mnt/c`: the build creates many
files in `kernel/target` and is much slower on the Windows file system.

## Troubleshooting

- `Display 'sdl' is not available`: install `qemu-system-gui`, or run
  `KIWI_DISPLAY=gtk make run`.
- `command not found: cargo`: run `source "$HOME/.cargo/env"` or open a new
  terminal.
- `xorriso: command not found` or an error from `cc`: install the packages of
  the first step again.
- An error while building Limine: remove `bin/src/limine` and run `make run`
  again.
