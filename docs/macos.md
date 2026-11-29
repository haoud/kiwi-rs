# Building Kiwi on macOS

These steps work on Apple Silicon and Intel Macs running macOS 13 (Ventura) or
later. Run every command in the Terminal.

## 1. Install the tools

Apple's Command Line Tools provide `git`, `make` and a C compiler:

```sh
xcode-select --install
```

[Homebrew](https://brew.sh) installs the other packages:

```sh
/bin/bash -c "$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)"
```

On Apple Silicon, Homebrew is installed in `/opt/homebrew`: add it to your
`PATH` as the installer says at the end.

```sh
echo 'eval "$(/opt/homebrew/bin/brew shellenv)"' >> ~/.zprofile
eval "$(/opt/homebrew/bin/brew shellenv)"
```

Install Rust with [rustup](https://rustup.rs) (choose the default
installation), not with `brew install rust`, which does not support nightly
toolchains:

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source "$HOME/.cargo/env"
```

The nightly toolchain pinned in `kernel/rust-toolchain.toml` is installed
automatically on the first build.

## 2. Get the code and the dependencies

```sh
git clone https://github.com/haoud/kiwi-rs.git
cd kiwi-rs
brew bundle    # installs qemu and xorriso from the Brewfile
```

Avoid folders synced with iCloud (such as *Desktop* or *Documents*): the build
creates many files in `kernel/target`.

## 3. Build and run

```sh
make build      # the first build downloads the toolchain and takes a while
make run        # boots Kiwi in QEMU
make run-debug  # the same, with the debug console
make test       # runs the tests
```

QEMU uses the native Cocoa display on macOS (the Homebrew build has no SDL);
set `KIWI_DISPLAY` to choose another one. Press <kbd>Ctrl</kbd> +
<kbd>Option</kbd> + <kbd>G</kbd> to release the mouse, and type `keyb fr` in
the debug console for an AZERTY keyboard.

On Apple Silicon, QEMU emulates the x86_64 processor, so Kiwi runs slower than
on an x86_64 machine.

## Troubleshooting

- `command not found: brew`: run the two `eval` commands above, then open a
  new Terminal.
- `command not found: cargo`: run `source "$HOME/.cargo/env"` or open a new
  Terminal.
- `xcrun: error: invalid active developer path`: run
  `xcode-select --install` again (often needed after a macOS update).
- An error while building Limine: remove `bin/src/limine` and run `make run`
  again.
