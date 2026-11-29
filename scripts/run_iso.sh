#!/bin/bash
set -e

# Check if the script is run from the root of the project by looking for files
# that should only be present in the root of the project. This script must be run
# from the root of the project because it relies on relative paths to download
# and build the toolchain in the right directories.
if [ ! -e ./README.md ]; then
	echo "This script must be run from the root of the project" 1>&2;
	echo "Try `./scripts/toolchain.sh` from the root of the project" 1>&2;
	exit 1;
fi

# The display of QEMU: SDL on Linux, the native Cocoa window on macOS (the QEMU
# of Homebrew is not built with SDL). It can be changed with `KIWI_DISPLAY`,
# e.g. `KIWI_DISPLAY=gtk make run`.
if [ -z "${KIWI_DISPLAY:-}" ]; then
	case "$(uname -s)" in
		Darwin) KIWI_DISPLAY=cocoa ;;
		*) KIWI_DISPLAY=sdl ;;
	esac
fi

qemu-system-x86_64 -m 128                               \
    -drive format=raw,media=cdrom,file=bin/kiwi.iso     \
    -device isa-debug-exit                              \
    -serial stdio                                       \
    -no-shutdown                                        \
    -no-reboot                                          \
    -smp 4                                              \
    -display "$KIWI_DISPLAY"
