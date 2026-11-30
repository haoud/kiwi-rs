#!/bin/sh
set -eu

# Runs a test kernel (the unit tests or an integration test, see the
# `kernel/src/test` module) in QEMU without any graphical interface. The codes
# written by the kernel to the `isa-debug-exit` device are turned into the exit
# code of this script, so that it can be used as a Cargo runner (`cargo test`)
# or in a CI pipeline.
#
# The options of the test runner of the kernel are written on its command line
# (`ktest.<option>=<value>`, see `kernel/src/test/options.rs`):
#   - the tests are shuffled with a seed, printed so that the order can be
#     replayed with `KIWI_TEST_SEED`;
#   - they can be filtered by name;
#   - they are split between several virtual machines run in parallel
#     (shards), each one running one test out of `KIWI_TEST_JOBS`;
#   - when a test panics, the kernel stops the virtual machine: this script
#     boots it again, asking it to skip the tests already run, so that every
#     test is run;
#   - the tests declared with `#[ktest(fresh_boot)]` are run at the end, each
#     one alone in a kernel booted only for it.
#
# Usage: qemu-test.sh <kernel ELF> [filter...]
#
# A test is run if its name contains one of the filters (all the tests are run
# without filter). `cargo test` passes its own arguments as filters, e.g.
# `cargo test --lib buddy`.
#
# Exit code: 0 if all the tests passed, 1 otherwise.
#
# Environment variables:
#   KIWI_TEST_FILTER   filters separated by commas, added to the arguments
#   KIWI_TEST_SEED     seed of the order of the tests (random by default),
#                      or `none` to run them in the order of the compiler
#   KIWI_TEST_JOBS     number of virtual machines run in parallel (by default
#                      the number of host processors divided by
#                      KIWI_TEST_SMP, at least 1)
#   KIWI_TEST_TIMEOUT  seconds without any output on the serial port before a
#                      boot is considered stuck (60). The kernel itself stops
#                      a test that exceeds its own timeout (30 s by default):
#                      this one only catches a kernel that cannot report it.
#   KIWI_TEST_SMP      number of processors of each virtual machine (4)
#   KIWI_TEST_MEMORY   memory of each virtual machine, in MiB (128)
#   KIWI_TEST_ACCEL    QEMU accelerator, e.g. `kvm` (`tcg` by default)
#   KIWI_TEST_VERBOSE  if set, display the whole serial output of each boot,
#                      boot log included

# The values written by the kernel to the `isa-debug-exit` device. QEMU exits
# with `(value << 1) | 1`. They must match the ones of `kernel/src/test/qemu.rs`.
SUCCESS=$(((0x10 << 1) | 1))
FAILURE=$(((0x11 << 1) | 1))
CONTINUE=$(((0x12 << 1) | 1))

# The status used when the kernel did not complete in time (the exit code of
# GNU `timeout`).
TIMEOUT=124

# Check that we have at least one argument: the kernel to run.
if [ $# -lt 1 ]; then
    echo "Usage: $0 <kernel ELF> [filter...]" 1>&2;
    exit 1;
fi

KERNEL=$(realpath "$1")
shift

# The filters: the arguments and `KIWI_TEST_FILTER`, separated by commas. The
# command line of the kernel is split on spaces, so a filter cannot have one.
FILTER=${KIWI_TEST_FILTER:-}
for argument in "$@"; do
    case "$argument" in
        -*) echo "qemu-test: ignoring the option $argument" 1>&2; continue ;;
        *\ *) echo "qemu-test: a filter cannot contain a space: $argument" 1>&2; exit 1 ;;
    esac
    FILTER="${FILTER:+$FILTER,}$argument"
done

# The seed of the order of the tests.
SEED=${KIWI_TEST_SEED:-$(od -An -N4 -tu4 /dev/urandom | tr -d ' ')}

# The number of virtual machines run in parallel.
SMP=${KIWI_TEST_SMP:-4}
if [ -z "${KIWI_TEST_JOBS:-}" ]; then
    CPUS=$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 1)
    KIWI_TEST_JOBS=$((CPUS / SMP))
fi
JOBS=$KIWI_TEST_JOBS
if [ "$JOBS" -lt 1 ]; then
    JOBS=1
fi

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
# the script exits, and the virtual machines still running are stopped.
WORK=$(mktemp -d "${TMPDIR:-/tmp}/kiwi-test.XXXXXX")
cleanup() {
    for pid in $(jobs -p); do
        kill "$pid" 2>/dev/null || true
    done
    rm -rf "$WORK"
}
trap cleanup EXIT
trap 'exit 1' INT TERM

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

# Builds the ISO image of the kernel in the given directory, with the same
# bootloader and the same configuration as the real kernel, and the given
# command line.
build_iso() {
    ISO_DIR=$1
    ISO_CMDLINE=$2
    rm -rf "$ISO_DIR/iso" "$ISO_DIR/kiwi.iso"
    mkdir -p "$ISO_DIR/iso/boot"

    # Add the command line after the path of the kernel in the configuration,
    # with the same indentation. `awk` is used instead of `sed` because a
    # newline in a replacement is not portable (BSD sed on macOS).
    awk -v cmdline="$ISO_CMDLINE" '
        { print }
        /^[[:space:]]*path:/ {
            match($0, /^[[:space:]]*/)
            print substr($0, 1, RLENGTH) "cmdline: " cmdline
        }
    ' "$ROOT/iso/boot/limine.conf" > "$ISO_DIR/iso/boot/limine.conf"

    # Copy the bootloader and the kernel inside the ISO directory
    cp                                      \
        "$LIMINE/limine-bios-cd.bin"        \
        "$LIMINE/limine-uefi-cd.bin"        \
        "$LIMINE/limine-bios.sys"           \
        "$ISO_DIR/iso/boot/"
    cp "$KERNEL" "$ISO_DIR/iso/boot/kiwi.elf"

    # Create the ISO and deploy Limine to it
    xorriso -as mkisofs -quiet -b boot/limine-bios-cd.bin   \
        -no-emul-boot -boot-load-size 4 -boot-info-table    \
        --efi-boot boot/limine-uefi-cd.bin                  \
        -efi-boot-part --efi-boot-image                     \
        --protective-msdos-label "$ISO_DIR/iso"                 \
        -o "$ISO_DIR/kiwi.iso" 2>/dev/null
    "$LIMINE/limine" bios-install "$ISO_DIR/kiwi.iso" >/dev/null 2>&1
}

# Returns the size of a file in bytes.
size_of() {
    wc -c < "$1" | tr -d ' '
}

# Boots the kernel in the given directory with the given command line, and
# stores the exit code of QEMU in `STATUS`. The serial output is saved in
# `<directory>/serial.log`.
boot() {
    BOOT_DIR=$1
    build_iso "$BOOT_DIR" "$2"
    SERIAL="$BOOT_DIR/serial.log"
    : > "$SERIAL"

    # `-no-reboot` turns a triple fault into an exit with the code 0, which is
    # not one of the codes written by the kernel.
    qemu-system-x86_64                                          \
        -accel "${KIWI_TEST_ACCEL:-tcg}"                        \
        -m "${KIWI_TEST_MEMORY:-128}"                           \
        -smp "$SMP"                                             \
        -drive format=raw,media=cdrom,file="$BOOT_DIR/kiwi.iso"      \
        -device isa-debug-exit,iobase=0xf4,iosize=0x04          \
        -serial file:"$SERIAL"                                  \
        -display none                                           \
        -monitor none                                           \
        -no-reboot                                              \
        </dev/null &
    QEMU=$!

    # Stop QEMU if the kernel writes nothing for too long. This watchdog
    # replaces `timeout`, that is not available on macOS without GNU
    # coreutils. It checks every tenth of a second whether QEMU is still
    # running, so that it ends shortly after QEMU, and leaves a mark in the
    # directory so that a timeout can be told apart from another exit.
    rm -f "$BOOT_DIR/timeout"
    (
        LIMIT=$((${KIWI_TEST_TIMEOUT:-60} * 10))
        LEFT=$LIMIT
        LAST=0
        TICK=0
        while kill -0 $QEMU 2>/dev/null; do
            TICK=$((TICK + 1))
            if [ $((TICK % 10)) -eq 0 ]; then
                CURRENT=$(size_of "$SERIAL")
                if [ "$CURRENT" -ne "$LAST" ]; then
                    LAST=$CURRENT
                    LEFT=$LIMIT
                fi
            fi
            if [ "$LEFT" -le 0 ]; then
                : > "$BOOT_DIR/timeout"
                kill $QEMU 2>/dev/null
                break
            fi
            LEFT=$((LEFT - 1))
            sleep 0.1
        done
    ) </dev/null >/dev/null 2>&1 &
    WATCHDOG=$!

    # Display the serial output while the kernel runs if requested. `tail`
    # is stopped once QEMU exits (`tail --pid` is not available on macOS).
    TAIL=""
    if [ -n "${KIWI_TEST_VERBOSE:-}" ]; then
        tail -f "$SERIAL" 2>/dev/null &
        TAIL=$!
    fi

    STATUS=0
    wait $QEMU || STATUS=$?

    wait $WATCHDOG 2>/dev/null || true
    if [ -e "$BOOT_DIR/timeout" ]; then
        STATUS=$TIMEOUT
    fi

    if [ -n "$TAIL" ]; then
        sleep 0.2
        kill $TAIL 2>/dev/null || true
        wait $TAIL 2>/dev/null || true
    fi
}

# Displays the output of the last boot in the given directory. Only the
# output of the tests is displayed, without the boot log, unless the kernel
# failed before running any test.
show_output() {
    OUTPUT="$1/serial.log"
    if [ -n "${KIWI_TEST_VERBOSE:-}" ]; then
        # The output was already displayed while the kernel was running.
        :
    elif grep -q "ktest:" "$OUTPUT"; then
        sed -n '/ktest:/,$p' "$OUTPUT" | collapse
    else
        collapse < "$OUTPUT"
    fi
}

# Prints the position of the last test started during the last boot in the
# given directory, or nothing if no test was started.
last_started() {
    sed -n 's/.*ktest: test \([0-9][0-9]*\) .*/\1/p' "$1/serial.log" | tail -n 1
}

# Prints the name of the test at the given position, run during the last boot
# in the given directory.
test_name() {
    sed -n "s/.*ktest: test $2 \([^ ]*\) .*/\1/p" "$1/serial.log" | head -n 1
}

# Runs, in the given directory, the tests selected by the given command line
# until they have all run: after each panic, timeout or crash, the kernel is
# booted again to run the remaining tests. The output of the tests is written
# on the standard output, the names of the tests that failed in
# `<directory>/failed`, and the numbers of passed tests in `<directory>/passed`.
run_tests() {
    DIR=$1
    CMDLINE=$2
    mkdir -p "$DIR"
    : > "$DIR/failed"
    : > "$DIR/passed"
    : > "$DIR/first.log"
    FIRST=0
    while :; do
        boot "$DIR" "$CMDLINE ktest.skip=$FIRST"
        show_output "$DIR"
        if [ "$FIRST" -eq 0 ]; then
            cp "$DIR/serial.log" "$DIR/first.log"
        fi

        # The tests that failed without stopping the kernel, and those that
        # passed.
        sed -n 's/.*ktest: test [0-9][0-9]* \([^ ]*\) \.\.\. FAILED.*/\1/p' \
            "$DIR/serial.log" >> "$DIR/failed"
        grep -c 'ktest: test [0-9][0-9]* [^ ]* \.\.\. ok' "$DIR/serial.log" \
            >> "$DIR/passed" || true

        # All the remaining tests have run
        if [ "$STATUS" -eq "$SUCCESS" ]; then
            return
        fi

        # A test panicked as expected or failed: continue with the next one.
        # The kernel always starts at the requested test: a smaller position
        # means that it did not read its command line, and would loop.
        INDEX=$(last_started "$DIR")
        if [ -n "$INDEX" ] && [ "$INDEX" -lt "$FIRST" ]; then
            echo "qemu-test: the kernel ran the test $INDEX instead of $FIRST" 1>&2;
            echo "<boot> ($CMDLINE)" >> "$DIR/failed"
            return
        fi
        if [ "$STATUS" -eq "$CONTINUE" ] || [ "$STATUS" -eq "$FAILURE" ]; then
            if [ -z "$INDEX" ]; then
                echo "qemu-test: the kernel failed before running any test" 1>&2;
                echo "<boot> ($CMDLINE)" >> "$DIR/failed"
                return
            fi
            FIRST=$((INDEX + 1))
            continue
        fi

        # Otherwise, the kernel hang or crashed without reporting the test.
        if [ "$STATUS" -eq "$TIMEOUT" ]; then
            REASON="no output for ${KIWI_TEST_TIMEOUT:-60} s"
        else
            REASON="unexpected exit of QEMU (code $STATUS)"
        fi
        if [ -z "$INDEX" ]; then
            echo "qemu-test: $REASON before running any test" 1>&2;
            echo "<boot> ($CMDLINE)" >> "$DIR/failed"
            return
        fi
        echo "qemu-test: $REASON during test $INDEX" 1>&2;
        echo "$(test_name "$DIR" "$INDEX") ($REASON)" >> "$DIR/failed"
        FIRST=$((INDEX + 1))
    done
}

# Runs the given commands lines in parallel, at most `JOBS` at a time, each one
# in its own directory `<prefix><number>`, and displays their output in order.
# The output of a single job is displayed while it runs.
run_parallel() {
    PREFIX=$1
    shift
    NUMBER=0
    RUNNING=""
    for CMDLINE in "$@"; do
        if [ "$JOBS" -eq 1 ]; then
            run_tests "$WORK/$PREFIX$NUMBER" "$CMDLINE"
        else
            # Wait for the oldest job when all the slots are taken.
            set -- $RUNNING
            if [ $# -ge "$JOBS" ]; then
                wait "$1" || true
                shift
                RUNNING="$*"
            fi
            mkdir -p "$WORK/$PREFIX$NUMBER"
            run_tests "$WORK/$PREFIX$NUMBER" "$CMDLINE" > "$WORK/$PREFIX$NUMBER.out" 2>&1 &
            RUNNING="$RUNNING $!"
        fi
        NUMBER=$((NUMBER + 1))
    done
    for pid in $RUNNING; do
        wait "$pid" || true
    done
    if [ "$JOBS" -gt 1 ]; then
        I=0
        while [ "$I" -lt "$NUMBER" ]; do
            cat "$WORK/$PREFIX$I.out"
            I=$((I + 1))
        done
    fi
}

# The options common to every boot.
OPTIONS=""
if [ "$SEED" != "none" ]; then
    OPTIONS="ktest.seed=$SEED"
fi
if [ -n "$FILTER" ]; then
    OPTIONS="$OPTIONS ktest.filter=$FILTER"
fi
echo "qemu-test: seed $SEED (replay this order with KIWI_TEST_SEED=$SEED), $JOBS job(s)" 1>&2;

# Run the tests, split between the virtual machines.
SHARDS=""
I=0
while [ "$I" -lt "$JOBS" ]; do
    SHARDS="$SHARDS $I"
    I=$((I + 1))
done
set --
for I in $SHARDS; do
    set -- "$@" "$OPTIONS ktest.shard=$I/$JOBS"
done
run_parallel shard "$@"

# Then the tests that need a fresh boot, listed by the first boot of the first
# shard.
set --
for INDEX in $(sed -n 's/.*ktest: fresh=\([0-9][0-9]*\) .*/\1/p' "$WORK/shard0/first.log"); do
    set -- "$@" "ktest.only=$INDEX"
done
if [ $# -gt 0 ]; then
    run_parallel fresh "$@"
fi

# Summary of all the boots.
FAILED=$(cat "$WORK"/*/failed)
PASSED=$(cat "$WORK"/*/passed | awk '{ total += $1 } END { print total + 0 }')
if [ -n "$FAILED" ]; then
    COUNT=$(printf '%s\n' "$FAILED" | wc -l | tr -d ' ')
    echo "qemu-test: FAILED, $PASSED passed, $COUNT failed (seed $SEED):" 1>&2;
    printf '%s\n' "$FAILED" | sed 's/^/  - /' 1>&2;
    exit 1;
fi

echo "qemu-test: all the $PASSED tests passed" 1>&2;
