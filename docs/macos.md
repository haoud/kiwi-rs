# Building and running Kiwi on macOS

This guide starts from a Mac with no development tools at all and ends with
Kiwi running in QEMU. It works on **Apple Silicon** Macs (M1, M2, M3, M4…
chips) as well as on **Intel** Macs. It takes about 20 to 30 minutes, mostly
spent downloading.

Every command is typed in the **Terminal**. To open it, press
<kbd>Cmd</kbd> + <kbd>Space</kbd>, type `Terminal`, then press
<kbd>Enter</kbd>. Copy each block of commands, paste it in the Terminal
(<kbd>Cmd</kbd> + <kbd>V</kbd>) and press <kbd>Enter</kbd>.

> [!NOTE]
> You need **macOS 13 (Ventura) or later**. To check your version, open the
>  menu > *About This Mac*.

## Quick summary

If you already know your way around, here is the whole guide in a few lines:

```sh
xcode-select --install                     # git, make, C compiler
/bin/bash -c "$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)"
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
git clone https://github.com/haoud/kiwi-rs.git && cd kiwi-rs
brew bundle                                # qemu and xorriso
make run
```

The steps below explain each of these commands.

## 1. Find out which kind of Mac you have

```sh
uname -m
```

- `arm64`: an **Apple Silicon** Mac.
- `x86_64`: an **Intel** Mac.

The difference only matters in step 3 (Homebrew) and for the speed of QEMU
(see [below](#apple-silicon-and-intel)).

## 2. Install Apple's Command Line Tools

They provide `git` (to download the code), `make` (to start the build) and
`clang` (a C compiler, used to build the tool of the Limine bootloader).

```sh
xcode-select --install
```

A window opens: click **Install** and accept the license. You do not need to
install the whole Xcode application. When it is done, check that it works:

```sh
git --version
make --version
```

> [!TIP]
> If the command answers *"command line tools are already installed"*, you
> already have them: go to the next step.

## 3. Install Homebrew

[Homebrew](https://brew.sh) is the most widely used package manager on macOS.
It installs QEMU and xorriso, like `apt` does on Linux.

```sh
/bin/bash -c "$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)"
```

The script asks for your login password (nothing is displayed while you type
it, this is normal), then for <kbd>Enter</kbd> to confirm.

**On an Apple Silicon Mac only**, Homebrew is installed in `/opt/homebrew`,
which the Terminal does not know about yet. At the end, the script displays a
*"Next steps"* section with these commands. Run them once:

```sh
echo 'eval "$(/opt/homebrew/bin/brew shellenv)"' >> ~/.zprofile
eval "$(/opt/homebrew/bin/brew shellenv)"
```

On an Intel Mac, Homebrew is installed in `/usr/local`, which the Terminal
already knows: there is nothing to do.

Check that everything works:

```sh
brew --version
```

## 4. Install Rust with rustup

Kiwi uses a specific *nightly* version of Rust, set in
`kernel/rust-toolchain.toml`. `rustup` downloads it automatically on the first
build, along with the `x86_64-unknown-none` target and `rust-src`.

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

When the script asks, type `1` (default installation) and press
<kbd>Enter</kbd>. Then, so that the current Terminal finds `cargo`:

```sh
source "$HOME/.cargo/env"
cargo --version
```

New Terminal windows will find it on their own.

> [!WARNING]
> Do not install Rust with `brew install rust`: that version does not support
> the nightly toolchains or the extra targets the kernel needs. If you already
> installed it, remove it with `brew uninstall rust`.

## 5. Get the code of Kiwi

Put the project in a folder that is **not** synced with iCloud (avoid
*Desktop* and *Documents* if "Desktop & Documents Folders" is enabled in
iCloud): the build creates thousands of files in `kernel/target`. For
example, in `~/Developer`:

```sh
mkdir -p ~/Developer
cd ~/Developer
git clone https://github.com/haoud/kiwi-rs.git
cd kiwi-rs
```

## 6. Install QEMU and xorriso

From the `kiwi-rs` folder, the [`Brewfile`](../Brewfile) lists the packages
that are needed:

```sh
brew bundle
```

This is the same as `brew install qemu xorriso`. QEMU emulates an x86_64 PC in
which the kernel boots, and xorriso creates the bootable ISO image.

## 7. Build

```sh
make build
```

The first build is slow (several minutes): `rustup` downloads the nightly
toolchain, then Cargo downloads and builds the dependencies. After that, only
what you changed is rebuilt.

## 8. Run Kiwi in QEMU

```sh
make run
```

On the first run, the script downloads and builds Limine (the bootloader) in
`bin/src/limine`, then creates the `bin/kiwi.iso` image. A QEMU window opens
with the screen of Kiwi, and the kernel logs are displayed in the Terminal
(QEMU redirects the serial port to it).

To run the debug console (a text interface with commands):

```sh
make run-debug
```

Good to know in the QEMU window:

- **Quit**: close the window, or press <kbd>Ctrl</kbd> + <kbd>C</kbd> in the
  Terminal.
- **Release the mouse** if QEMU captured it: <kbd>Ctrl</kbd> +
  <kbd>Option</kbd> + <kbd>G</kbd>.
- **Keyboard layout**: the kernel starts in US QWERTY. In the debug console,
  type `keyb fr` for French AZERTY. QEMU sends the physical position of the
  keys, like a PC keyboard: a few symbols of a Mac keyboard (such as `@` or
  `<` on a French Mac keyboard) are not where their label says.

> [!TIP]
> On macOS, the QEMU window uses the native display (`cocoa`) instead of SDL,
> which is not included in the QEMU of Homebrew. To choose another one:
> `KIWI_DISPLAY=<display> make run`.

## 9. Run the tests

```sh
make test
```

The tests of the kernel boot Kiwi in QEMU without a window, and the tests of
the debug console run directly on the Mac. See
[kernel/tests/README.md](../kernel/tests/README.md) for the details.

## Command summary

| Command            | What it does                                        |
| ------------------ | --------------------------------------------------- |
| `make build`       | Build the kernel                                    |
| `make run`         | Build, create the ISO and run Kiwi in QEMU          |
| `make run-debug`   | The same, with the debug console                    |
| `make test`        | Run all the tests                                   |
| `make lint`        | Check the formatting and the lints (rustfmt, clippy)|
| `make clean`       | Remove the build files                              |

To update the code later: `git pull`, then `make run`.

## Apple Silicon and Intel

Kiwi is an **x86_64** kernel. On an Apple Silicon (ARM) Mac, QEMU cannot use
hardware virtualization: it emulates the whole processor (TCG mode). This
works well, but it is slower than a real x86_64 machine. The tests are written
for this mode anyway, and the continuous integration uses it too.

Building is fast on both: Rust compiles for the x86_64 target from any Mac,
with its own linker (`rust-lld`), without any extra tool.

## Troubleshooting

| Message                                                  | Solution |
| -------------------------------------------------------- | -------- |
| `zsh: command not found: brew`                           | On Apple Silicon, run the two `eval` commands of [step 3](#3-install-homebrew), then open a new Terminal. |
| `zsh: command not found: cargo`                          | Run `source "$HOME/.cargo/env"` or open a new Terminal. |
| `xcrun: error: invalid active developer path`            | Apple's tools were removed (often after a macOS update): run `xcode-select --install` again. |
| `qemu-system-x86_64: command not found` or `xorriso: command not found` | Run `brew bundle` again from the `kiwi-rs` folder. |
| `realpath: command not found`                            | macOS is too old: you need macOS 13 or later. |
| An error during *"Building limine..."*                   | Remove the folder with `rm -rf bin/src/limine` and run `make run` again. |
| A confusing Rust error after a `git pull`                | Run `make clean`, then build again. |

## Going further: an editor

[Visual Studio Code](https://code.visualstudio.com/) with the
**rust-analyzer** extension works out of the box: the repository already
contains its configuration in `.vscode/`.

```sh
brew install --cask visual-studio-code
code .
```
