#!/bin/sh
set -eu

# Runs a test kernel (the unit tests or an integration test, see the
# `kernel/src/test` module) in QEMU without any graphical interface. The codes
# written by the kernel to the `isa-debug-exit` device are turned into the exit
# code of this script, so that it can be used as a Cargo runner (`cargo test`)
# or in a CI pipeline.
#
# When a test panics, the kernel stops the virtual machine. This script then
# boots the kernel again, asking it to skip the tests already run (with
# `ktest.skip=<index>` on its command line), so that every test is run.
#
# Usage: qemu-test.sh <kernel ELF> [extra QEMU arguments...]
#
# Exit code: 0 if all the tests passed, 1 otherwise.
#
# Environment variables:
#   KIWI_TEST_TIMEOUT  seconds before a boot is considered stuck (60)
#   KIWI_TEST_SMP      number of processors of the virtual machine (4)
#   KIWI_TEST_MEMORY   memory of the virtual machine, in MiB (128)
#   KIWI_TEST_ACCEL    QEMU accelerator, e.g. `kvm` (`tcg` by default)
#   KIWI_TEST_VERBOSE  if set, display the whole serial output while the
#                      kernel runs, boot log included

# The values written by the kernel to the `isa-debug-exit` device. QEMU exits
# with `(value << 1) | 1`. They must match the ones of `kernel/src/test/qemu.rs`.
SUCCESS=$(((0x10 << 1) | 1))
FAILURE=$(((0x11 << 1) | 1))
CONTINUE=$(((0x12 << 1) | 1))

# The exit code of `timeout` when the command did not complete in time.
TIMEOUT=124

# Check that we have at least one argument: the kernel to run.
if [ $# -lt 1 ]; then
    echo "Usage: $0 <kernel ELF> [extra QEMU arguments...]" 1>&2;
    exit 1;
fi

KERNEL=$(realpath "$1")
shift

# This script can be run from anywhere (Cargo runs it from the `kernel`
# directory), so every path is relative to the root of the project.
ROOT=$(realpath "$(dirname "$0")/..")
LIMINE="$ROOT/bin/src/limine"

# Check that limine is installed and build it if necessary
if [ ! -e "$LIMINE/limine-bios-cd.bin" ] ||
   [ ! -e "$LIMINE/limine-uefi-cd.bin" ] ||
   [ ! -e "$LIMINE/limine-bios.sys" ] ||
   [ ! -x "$LIMINE/limine" ]; then
    echo "Limine is not installed. Downloading and building it..." 1>&2;
    (cd "$ROOT" && ./scripts/build_limine.sh) 1>&2
fi

# Everything is built in a temporary directory, without touching `iso/` and
# `bin/kiwi.iso` that are used by `make run`. The directory is removed when
# the script exits.
WORK=$(mktemp -d "${TMPDIR:-/tmp}/kiwi-test.XXXXXX")
SERIAL="$WORK/serial.log"
trap 'rm -rf "$WORK"' EXIT INT TERM

# Copies its input, replacing consecutive repetitions of the same line (e.g.
# the same error logged in a loop) by this line and their number.
collapse() {
    awk '
        $0 == last {
            repeated++
            next
        }
        {
            if (repeated) print "    (previous line repeated " repeated " times)"
            print
            last = $0
            repeated = 0
        }
        END {
            if (repeated) print "    (previous line repeated " repeated " times)"
        }
    '
}

# Builds the ISO image of the kernel, with the same bootloader and the same
# configuration as the real kernel. The index of the first test to run is
# added to the command line of the kernel.
build_iso() {
    rm -rf "$WORK/iso" "$WORK/kiwi.iso"
    mkdir -p "$WORK/iso/boot"

    # Add the command line after the path of the kernel in the configuration
    sed "s|^\([[:space:]]*\)path:\(.*\)$|\1path:\2\n\1cmdline: ktest.skip=$1|" \
        "$ROOT/iso/boot/limine.conf" > "$WORK/iso/boot/limine.conf"

    # Copy the bootloader and the kernel inside the ISO directory
    cp                                      \
        "$LIMINE/limine-bios-cd.bin"        \
        "$LIMINE/limine-uefi-cd.bin"        \
        "$LIMINE/limine-bios.sys"           \
        "$WORK/iso/boot/"
    cp "$KERNEL" "$WORK/iso/boot/kiwi.elf"

    # Create the ISO and deploy Limine to it
    xorriso -as mkisofs -quiet -b boot/limine-bios-cd.bin   \
        -no-emul-boot -boot-load-size 4 -boot-info-table    \
        --efi-boot boot/limine-uefi-cd.bin                  \
        -efi-boot-part --efi-boot-image                     \
        --protective-msdos-label "$WORK/iso"                \
        -o "$WORK/kiwi.iso" 2>/dev/null
    "$LIMINE/limine" bios-install "$WORK/kiwi.iso" >/dev/null 2>&1
}

# Boots the kernel, running the tests from the given index, and stores the
# exit code of QEMU in `STATUS`. The serial output is saved in `SERIAL`.
boot() {
    FIRST_TEST=$1
    shift

    build_iso "$FIRST_TEST"
    : > "$SERIAL"

    # `-no-reboot` turns a triple fault into an exit with the code 0, which is
    # not one of the codes written by the kernel.
    timeout --foreground "${KIWI_TEST_TIMEOUT:-60}"             \
        qemu-system-x86_64                                      \
            -accel "${KIWI_TEST_ACCEL:-tcg}"                    \
            -m "${KIWI_TEST_MEMORY:-128}"                       \
            -smp "${KIWI_TEST_SMP:-4}"                          \
            -drive format=raw,media=cdrom,file="$WORK/kiwi.iso" \
            -device isa-debug-exit,iobase=0xf4,iosize=0x04      \
            -serial file:"$SERIAL"                              \
            -display none                                       \
            -monitor none                                       \
            -no-reboot                                          \
            "$@" &
    QEMU=$!

    # Display the serial output while the kernel runs if requested
    if [ -n "${KIWI_TEST_VERBOSE:-}" ]; then
        tail -f --pid=$QEMU "$SERIAL" 2>/dev/null &
    fi

    STATUS=0
    wait $QEMU || STATUS=$?
}

# Displays the output of the last boot. Only the output of the tests is
# displayed, without the boot log, unless the kernel failed before running
# any test.
show_output() {
    if [ -n "${KIWI_TEST_VERBOSE:-}" ]; then
        # The output was already displayed while the kernel was running.
        sleep 0.2
    elif grep -q "ktest:" "$SERIAL"; then
        sed -n '/ktest:/,$p' "$SERIAL" | collapse
    else
        collapse < "$SERIAL"
    fi
}

# Prints the index of the last test started during the last boot, or nothing
# if no test was started.
last_started() {
    sed -n 's/.*ktest: test \([0-9][0-9]*\) .*/\1/p' "$SERIAL" | tail -n 1
}

# Prints the name of the test with the given index, run during the last boot.
test_name() {
    sed -n "s/.*ktest: test $1 \([^ ]*\) .*/\1/p" "$SERIAL" | head -n 1
}

# Boot the kernel until all the tests have run. After each failure, the kernel
# is booted again to run the remaining tests.
FIRST=0
FAILED=""
while :; do
    boot "$FIRST" "$@"
    show_output

    # All the remaining tests have passed
    if [ "$STATUS" -eq "$SUCCESS" ]; then
        break
    fi

    # A test panicked as expected: continue with the next one
    INDEX=$(last_started)
    if [ "$STATUS" -eq "$CONTINUE" ]; then
        FIRST=$((INDEX + 1))
        continue
    fi

    # Otherwise, a test failed: it panicked, the kernel hang or crashed.
    if [ "$STATUS" -eq "$TIMEOUT" ]; then
        echo "qemu-test: timeout during test ${INDEX:-?}" 1>&2;
    elif [ "$STATUS" -ne "$FAILURE" ]; then
        echo "qemu-test: unexpected exit of QEMU (code $STATUS) during test ${INDEX:-?}" 1>&2;
    fi

    if [ -z "$INDEX" ]; then
        echo "qemu-test: the kernel failed before running any test" 1>&2;
        exit 1;
    fi

    FAILED="$FAILED
  - test $INDEX: $(test_name "$INDEX")"
    FIRST=$((INDEX + 1))
done

if [ -n "$FAILED" ]; then
    echo "qemu-test: FAILED, failing tests:$FAILED" 1>&2;
    exit 1;
fi

echo "qemu-test: all the tests passed" 1>&2;
