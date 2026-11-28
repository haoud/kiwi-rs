#!/bin/sh
# Runs a test kernel (unit tests or an integration test, see `kernel/src/test`)
# under QEMU without any graphical interface, and turns the codes written by
# the kernel to the `isa-debug-exit` device into the exit code of this script,
# so that it can be used as a Cargo runner (`cargo test`) or in a CI pipeline.
#
# When a test panics, the kernel stops the virtual machine. This script then
# boots the kernel again, asking it to skip the tests already run (with
# `ktest.skip=<index>` on its command line), so that every test is run.
#
# Usage: qemu-test.sh <kernel ELF> [extra QEMU arguments...]
#
# Exit codes: 0 if all the tests passed, 1 otherwise.
#
# Environment variables:
#   KIWI_TEST_TIMEOUT  seconds before a boot is considered stuck (60)
#   KIWI_TEST_SMP      number of processors of the virtual machine (4)
#   KIWI_TEST_MEMORY   memory of the virtual machine, in MiB (128)
#   KIWI_TEST_ACCEL    QEMU accelerator, e.g. `kvm` (`tcg`, the most portable)
#   KIWI_TEST_VERBOSE  if set, display the whole serial output (boot log
#                      included) while the kernel runs
set -eu

# The values written by the kernel to the `isa-debug-exit` device: QEMU exits
# with `(value << 1) | 1`. They must match `kernel/src/test/qemu.rs`.
SUCCESS=$(((0x10 << 1) | 1))
FAILURE=$(((0x11 << 1) | 1))
CONTINUE=$(((0x12 << 1) | 1))

if [ $# -lt 1 ]; then
    echo "Usage: $0 <kernel ELF> [extra QEMU arguments...]" 1>&2
    exit 1
fi
kernel=$(realpath "$1")
shift

root=$(realpath "$(dirname "$0")/..")
limine="$root/bin/src/limine"
if [ ! -e "$limine/limine-bios-cd.bin" ] || [ ! -e "$limine/limine-uefi-cd.bin" ] ||
   [ ! -e "$limine/limine-bios.sys" ] || [ ! -x "$limine/limine" ]; then
    echo "Limine is not installed. Downloading and building it..." 1>&2
    (cd "$root" && ./scripts/build_limine.sh) 1>&2
fi

# Everything is built in a temporary directory, without touching `iso/` and
# `bin/kiwi.iso` that are used by `make run`.
work=$(mktemp -d "${TMPDIR:-/tmp}/kiwi-test.XXXXXX")
trap 'rm -rf "$work"' EXIT INT TERM

# Copies its input, replacing consecutive repetitions of a line (e.g. the same
# error logged in a loop) by a single line and their number.
collapse() {
    awk '$0 == last { n++; next }
         { if (n) print "    (previous line repeated " n " times)"; print; last = $0; n = 0 }
         END { if (n) print "    (previous line repeated " n " times)" }'
}

# Boots the kernel, running the tests from the given index. The serial output
# is displayed and saved in `$work/serial.log`, and the exit code of QEMU is
# stored in `$status`.
boot() {
    first_test=$1
    shift
    rm -rf "$work/iso" "$work/kiwi.iso"
    mkdir -p "$work/iso/boot"
    # Same bootloader and configuration as the real kernel, plus the index of
    # the first test to run on the command line of the kernel.
    sed "s|^\([[:space:]]*\)path:\(.*\)$|\1path:\2\n\1cmdline: ktest.skip=$first_test|" \
        "$root/iso/boot/limine.conf" > "$work/iso/boot/limine.conf"
    cp "$limine/limine-bios-cd.bin" "$limine/limine-uefi-cd.bin" \
       "$limine/limine-bios.sys" "$work/iso/boot/"
    cp "$kernel" "$work/iso/boot/kiwi.elf"
    xorriso -as mkisofs -quiet -b boot/limine-bios-cd.bin  \
        -no-emul-boot -boot-load-size 4 -boot-info-table   \
        --efi-boot boot/limine-uefi-cd.bin                 \
        -efi-boot-part --efi-boot-image                    \
        --protective-msdos-label "$work/iso" -o "$work/kiwi.iso" 2>/dev/null
    "$limine/limine" bios-install "$work/kiwi.iso" >/dev/null 2>&1

    # `-no-reboot` turns a triple fault into an exit with the code 0, which is
    # not one of the codes written by the kernel.
    status=0
    timeout --foreground "${KIWI_TEST_TIMEOUT:-60}"                     \
        qemu-system-x86_64                                              \
            -accel "${KIWI_TEST_ACCEL:-tcg}"                            \
            -m "${KIWI_TEST_MEMORY:-128}"                               \
            -smp "${KIWI_TEST_SMP:-4}"                                  \
            -drive format=raw,media=cdrom,file="$work/kiwi.iso"         \
            -device isa-debug-exit,iobase=0xf4,iosize=0x04              \
            -serial file:"$work/serial.log"                             \
            -display none                                               \
            -monitor none                                               \
            -no-reboot                                                  \
            "$@" &
    qemu=$!
    if [ -n "${KIWI_TEST_VERBOSE:-}" ]; then
        tail -f --pid=$qemu "$work/serial.log" 2>/dev/null &
    fi
    wait $qemu || status=$?
    if [ -n "${KIWI_TEST_VERBOSE:-}" ]; then
        sleep 0.2
    elif grep -q "ktest:" "$work/serial.log"; then
        # Only display the output of the tests, not the boot log.
        sed -n '/ktest:/,$p' "$work/serial.log" | collapse
    else
        collapse < "$work/serial.log"
    fi
}

# Returns the index of the last test started during the last boot, or nothing.
last_started() {
    sed -n 's/.*ktest: test \([0-9][0-9]*\) .*/\1/p' "$work/serial.log" | tail -n 1
}

first=0
failed=""
while :; do
    : > "$work/serial.log"
    boot "$first" "$@"
    case $status in
        "$SUCCESS")
            break ;;
        "$CONTINUE")
            first=$(($(last_started) + 1)) ;;
        *)
            index=$(last_started)
            case $status in
                "$FAILURE") ;;
                124) echo "qemu-test: timeout during test ${index:-?}" 1>&2 ;;
                *)   echo "qemu-test: unexpected exit of QEMU (code $status) during test ${index:-?}" 1>&2 ;;
            esac
            if [ -z "$index" ]; then
                echo "qemu-test: the kernel failed before running any test" 1>&2
                exit 1
            fi
            name=$(sed -n "s/.*ktest: test $index \([^ ]*\) .*/\1/p" "$work/serial.log" | head -n 1)
            failed="$failed
  - test $index: ${name:-?}"
            first=$((index + 1)) ;;
    esac
done

if [ -n "$failed" ]; then
    echo "qemu-test: FAILED, failing tests:$failed" 1>&2
    exit 1
fi
echo "qemu-test: all the tests passed" 1>&2
