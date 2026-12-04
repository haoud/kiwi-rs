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
#   KIWI_TEST_TIME_SCALE  factor by which the timeouts are multiplied, from 1
#                      (the default) to 100, for a slow machine such as a CI
#                      runner: the timeout of each test, the timeouts of the
#                      waits of the tests (`ktest.time_scale`), and
#                      KIWI_TEST_TIMEOUT
#   KIWI_TEST_SMP      number of processors of each virtual machine (4)
#   KIWI_TEST_MEMORY   memory of each virtual machine, in MiB (128)
#   KIWI_TEST_ACCEL    QEMU accelerator, e.g. `kvm` (`tcg` by default)
#   KIWI_TEST_OUTPUT   what is displayed of the output of the tests:
#                        - `pretty` (default in an interactive terminal): like
#                          `summary`, with a spinner that shows the number of
#                          tests finished out of the total while they run;
#                        - `summary` (default otherwise: in a CI pipeline, i.e.
#                          when `CI` is set, with `TERM=dumb`, or when the
#                          standard error is not a terminal): only the tests
#                          that did not pass, each one limited to
#                          KIWI_TEST_MAX_LINES lines, and the summary;
#                        - `tests`: the result line of every test as well;
#                        - `full`: the whole output of the tests, with the
#                          logs of the kernel.
#                      The whole serial output of each boot is always kept in
#                      `kernel/target/ktest/<kernel ELF>/`.
#   KIWI_TEST_MAX_LINES  maximum number of lines displayed for a test that did
#                      not pass (60): the last lines are kept, since they
#                      contain the panic
#   KIWI_TEST_VERBOSE  if set, display the whole serial output of each boot
#                      while it runs, boot log included (implies `full`)
#
# Set by `test-kernel.sh`, which runs every test binary of the kernel:
#   KIWI_TEST_SUITE    the suite run, e.g. `3/8 heap`, written at the start of
#                      the line of the spinner and of the summary
#   KIWI_TEST_RESULTS  a file to which the numbers of tests passed and failed
#                      are added, separated by a space

# The values written by the kernel to the `isa-debug-exit` device. QEMU exits
# with `(value << 1) | 1`. They must match the ones of `kernel/src/test/qemu.rs`.
SUCCESS=$(((0x10 << 1) | 1))
FAILURE=$(((0x11 << 1) | 1))
CONTINUE=$(((0x12 << 1) | 1))

# The status used when the kernel did not complete in time (the exit code of
# GNU `timeout`).
TIMEOUT=124

. "$(dirname "$0")/progress.sh"
. "$(dirname "$0")/common.sh"

# Check that we have at least one argument: the kernel to run. It must be a
# file: its name is used for the directory of its logs, which is emptied.
if [ $# -lt 1 ]; then
    echo "Usage: $0 <kernel ELF> [filter...]" 1>&2;
    exit 1;
fi
if [ ! -f "$1" ]; then
    fail "the kernel $1 does not exist or is not a file"
fi
require_commands realpath od awk sed qemu-system-x86_64 xorriso

KERNEL=$(realpath "$1")
shift

# The filters: the arguments and `KIWI_TEST_FILTER`, separated by commas. They
# are written on the command line of the kernel, split on spaces, in the
# configuration of Limine: only the characters of the names of the tests are
# allowed, so that a filter cannot add an option or a line.
FILTER=${KIWI_TEST_FILTER:-}
for argument in "$@"; do
    case "$argument" in
        -*) echo "qemu-test: ignoring the option $argument" 1>&2; continue ;;
    esac
    FILTER="${FILTER:+$FILTER,}$argument"
done
case "$FILTER" in
    *[!A-Za-z0-9_:,.-]*) fail "a filter can only contain letters, digits, '_', ':', '.' and '-' (filters separated by commas): $FILTER" ;;
esac

# What is displayed of the output of the tests. The spinner of the `pretty`
# level is drawn with control characters on the standard error: by default,
# it is only used if the standard error is an interactive terminal, outside of
# a CI pipeline, where the control characters would only clutter the output.
select_output_level
if [ "$OUTPUT_LEVEL" = pretty ]; then
    PROGRESS_ENABLED=1
fi
MAX_LINES=${KIWI_TEST_MAX_LINES:-60}
require_number KIWI_TEST_MAX_LINES "$MAX_LINES" 0

# The seed of the order of the tests.
SEED=${KIWI_TEST_SEED:-$(od -An -N4 -tu4 /dev/urandom | tr -d ' ')}
if [ "$SEED" != none ]; then
    require_number KIWI_TEST_SEED "$SEED" 0
fi

# The resources of each virtual machine, and the time without output after
# which it is considered stuck.
SMP=${KIWI_TEST_SMP:-4}
require_number KIWI_TEST_SMP "$SMP" 1
require_number KIWI_TEST_MEMORY "${KIWI_TEST_MEMORY:-128}" 1
require_number KIWI_TEST_TIMEOUT "${KIWI_TEST_TIMEOUT:-60}" 1

# The factor by which the timeouts are multiplied on a slow machine, given to
# the kernel. The largest one matches `MAX_TIME_SCALE` in
# `kernel/src/test/options.rs`.
TIME_SCALE=${KIWI_TEST_TIME_SCALE:-1}
require_number KIWI_TEST_TIME_SCALE "$TIME_SCALE" 1
if [ "$TIME_SCALE" -gt 100 ]; then
    fail "KIWI_TEST_TIME_SCALE must be at most 100: $TIME_SCALE"
fi
# The seconds without any output on the serial port before a boot is
# considered stuck: a longer test stays silent longer.
WATCHDOG_TIMEOUT=$((${KIWI_TEST_TIMEOUT:-60} * TIME_SCALE))

# The number of virtual machines run in parallel.
if [ -z "${KIWI_TEST_JOBS:-}" ]; then
    CPUS=$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 1)
    case "$CPUS" in
        ''|*[!0-9]*) CPUS=1 ;;
    esac
    KIWI_TEST_JOBS=$((CPUS / SMP))
fi
require_number KIWI_TEST_JOBS "$KIWI_TEST_JOBS" 0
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

# The suite run by this script, when it is run by `test-kernel.sh` (e.g. `3/8
# heap`): it starts the line of the spinner and the messages of the summary.
SUITE=""
if [ -n "${KIWI_TEST_SUITE:-}" ]; then
    SUITE="[$KIWI_TEST_SUITE] "
fi
PROGRESS_PREFIX=$SUITE

# Prints the number of tests finished, failed, and to run in all, read from
# the serial output of the boots, written in `LOGS` while the kernel runs. The
# total is the sum of the tests announced by the first boot of each shard,
# and of the tests that need a fresh boot, listed by the first boot of the
# first shard.
progress_counts() {
    set -- "$LOGS"/*.log
    if [ ! -e "$1" ]; then
        echo "0 0 0"
        return
    fi
    awk '
        FNR == 1 {
            name = FILENAME
            sub(/.*\//, "", name)
        }
        /ktest: test [0-9]+ [^ ]+ \.\.\. (ok|FAILED)/ { finished++ }
        /ktest: test [0-9]+ [^ ]+ \.\.\. FAILED/ { failed++ }
        /ktest: running [0-9]+ tests/ && name ~ /^shard[0-9]+-boot0\.log$/ {
            for (i = 1; i < NF; i++) if ($i == "running") total += $(i + 1)
        }
        /ktest: fresh=/ && name == "shard0-boot0.log" { total++ }
        END { print finished + 0, failed + 0, total + 0 }
    ' "$@" 2>/dev/null || echo "0 0 0"
}

# The text of the spinner (see `progress.sh`): the number of tests finished out
# of the total, and of the tests that failed.
progress_text() {
    set -- $(progress_counts)
    if [ "$3" -eq 0 ]; then
        echo "starting"
    elif [ "$2" -gt 0 ]; then
        echo "$1/$3 tests, $2 failed"
    else
        echo "$1/$3 tests"
    fi
}

# Everything is built in a temporary directory, without touching `iso/` and
# `bin/kiwi.iso` that are used by `make run`. The directory is removed when
# the script exits, and the virtual machines still running are stopped.
WORK=$(mktemp -d "${TMPDIR:-/tmp}/kiwi-test.XXXXXX")
cleanup() {
    progress_stop
    for pid in $(jobs -p); do
        kill "$pid" 2>/dev/null || true
    done
    rm -rf "$WORK"
}
trap cleanup EXIT
trap 'exit 1' INT TERM

# The whole serial output of each boot is kept here, since only a part of it is
# displayed. The directory of this kernel is emptied first: Cargo runs one
# kernel per integration test file, whose logs are kept. The name of the kernel
# is the one of a file (checked above), so this is always a subdirectory of
# `ktest`.
LOGS="$ROOT/kernel/target/ktest/$(basename "$KERNEL")"
rm -rf "$LOGS"
mkdir -p "$LOGS"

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

    # Create the ISO and deploy Limine to it. Their output is only displayed
    # if they fail.
    if ! xorriso -as mkisofs -quiet -b boot/limine-bios-cd.bin  \
        -no-emul-boot -boot-load-size 4 -boot-info-table        \
        --efi-boot boot/limine-uefi-cd.bin                      \
        -efi-boot-part --efi-boot-image                         \
        --protective-msdos-label "$ISO_DIR/iso"                 \
        -o "$ISO_DIR/kiwi.iso" > "$ISO_DIR/xorriso.log" 2>&1; then
        cat "$ISO_DIR/xorriso.log" 1>&2
        echo "qemu-test: the ISO image could not be built" 1>&2
        return 1
    fi
    if ! "$LIMINE/limine" bios-install "$ISO_DIR/kiwi.iso" > "$ISO_DIR/limine.log" 2>&1; then
        cat "$ISO_DIR/limine.log" 1>&2
        echo "qemu-test: Limine could not be deployed to the ISO image" 1>&2
        return 1
    fi
}

# Returns the size of a file in bytes.
size_of() {
    wc -c < "$1" | tr -d ' '
}

# Boots the kernel in the given directory with the given command line, and
# stores the exit code of QEMU in `STATUS`. The serial output is written in the
# file given as third argument.
boot() {
    BOOT_DIR=$1
    build_iso "$BOOT_DIR" "$2" || return 1
    SERIAL=$3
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
        LIMIT=$((WATCHDOG_TIMEOUT * 10))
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

# Copies its input, keeping only its last `MAX_LINES` lines, preceded by the
# number of lines omitted.
last_lines() {
    awk -v max="$MAX_LINES" '
        { lines[NR] = $0 }
        END {
            first = 1
            if (NR > max) {
                print "    (" (NR - max) " lines omitted)"
                first = NR - max + 1
            }
            for (i = first; i <= NR; i++) print lines[i]
        }
    '
}

# Copies the output of the tests given in input, keeping only what is required
# by the output level (see `KIWI_TEST_OUTPUT`). The output is split in one part
# per test, from the line that starts it to the line that starts the next one:
# the part of a test that did not pass (no `... ok` line: it failed, panicked
# unexpectedly, or stopped the kernel) is displayed, limited to its first line
# and its last `MAX_LINES` lines. At the `tests` level, the result line of the
# tests that passed is displayed as well.
select_output() {
    awk -v level="$OUTPUT_LEVEL" -v max="$MAX_LINES" '
        function flush(    first, i) {
            if (count > 0 && !passed) {
                print part[1]
                first = 2
                if (count - 1 > max) {
                    print "    (" (count - 1 - max) " lines omitted)"
                    first = count - max + 1
                }
                for (i = first; i <= count; i++) print part[i]
            }
            count = 0
            passed = 0
        }
        { sub(/\r$/, "") }
        /ktest: test [0-9]+ [^ ]+ \.\.\.$/ {
            flush()
            part[++count] = $0
            next
        }
        /ktest: done/ {
            flush()
            next
        }
        count == 0 { next }
        {
            part[++count] = $0
            if ($0 ~ /ktest: test [0-9]+ [^ ]+ \.\.\. ok/) {
                passed = 1
                if (level == "tests") print
            }
        }
        END { flush() }
    '
}

# Displays the output of the last boot in the given directory, as required by
# the output level (see `KIWI_TEST_OUTPUT`). If the kernel failed before
# running any test, the end of the whole output is displayed instead.
show_output() {
    OUTPUT="$1/serial.log"
    if [ -n "${KIWI_TEST_VERBOSE:-}" ]; then
        # The output was already displayed while the kernel was running.
        :
    elif ! grep -q "ktest:" "$OUTPUT"; then
        collapse < "$OUTPUT" | last_lines
    elif [ "$OUTPUT_LEVEL" = full ]; then
        sed -n '/ktest:/,$p' "$OUTPUT" | collapse
    else
        collapse < "$OUTPUT" | select_output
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
    BOOTS=0
    while :; do
        progress_start
        # The serial output is written directly in the logs, where the
        # spinner reads it while the kernel runs, then copied for this script.
        LOG="$LOGS/$(basename "$DIR")-boot$BOOTS.log"
        if ! boot "$DIR" "$CMDLINE ktest.skip=$FIRST" "$LOG"; then
            progress_stop
            return 1
        fi
        progress_stop
        cp "$LOG" "$DIR/serial.log"
        BOOTS=$((BOOTS + 1))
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
            REASON="no output for $WATCHDOG_TIMEOUT s"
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

# Runs `run_tests` with the given arguments, then marks its directory as done.
# Since it is called in a condition, `set -e` does not apply to `run_tests`,
# which handles its errors itself.
# A directory without this mark at the end belongs to a job that stopped
# unexpectedly (e.g. the ISO image could not be built), and is reported as
# failed.
run_job() {
    run_tests "$@" || return 1
    : > "$1/done"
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
            run_job "$WORK/$PREFIX$NUMBER" "$CMDLINE" || true
        else
            progress_start
            # Wait for the oldest job when all the slots are taken.
            set -- $RUNNING
            if [ $# -ge "$JOBS" ]; then
                wait "$1" || true
                shift
                RUNNING="$*"
            fi
            mkdir -p "$WORK/$PREFIX$NUMBER"
            (IN_JOB=1 && run_job "$WORK/$PREFIX$NUMBER" "$CMDLINE") \
                > "$WORK/$PREFIX$NUMBER.out" 2>&1 &
            RUNNING="$RUNNING $!"
        fi
        NUMBER=$((NUMBER + 1))
    done
    for pid in ${RUNNING:-}; do
        wait "$pid" || true
    done
    progress_stop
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
if [ "$TIME_SCALE" -ne 1 ]; then
    OPTIONS="$OPTIONS ktest.time_scale=$TIME_SCALE"
fi
# The seed is also given in the summary when a test fails, the only case where
# it is needed: the `pretty` level does not repeat it here.
if [ "$OUTPUT_LEVEL" != pretty ]; then
    echo "qemu-test: ${SUITE}seed $SEED (replay this order with KIWI_TEST_SEED=$SEED), $JOBS job(s)" 1>&2;
fi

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
FRESH=""
if [ -e "$WORK/shard0/first.log" ]; then
    FRESH=$(sed -n 's/.*ktest: fresh=\([0-9][0-9]*\) .*/\1/p' "$WORK/shard0/first.log")
fi
for INDEX in $FRESH; do
    set -- "$@" "ktest.only=$INDEX"
done
if [ $# -gt 0 ]; then
    run_parallel fresh "$@"
fi

# Summary of all the boots. A job that did not finish is reported as failed.
for DIR in "$WORK"/*/; do
    DIR=${DIR%/}
    if [ ! -e "$DIR/done" ]; then
        echo "<$(basename "$DIR")> (stopped unexpectedly, see the errors above)" >> "$DIR/failed"
    fi
    if [ ! -e "$DIR/passed" ]; then
        : > "$DIR/passed"
    fi
done
FAILED=$(cat "$WORK"/*/failed)
PASSED=$(cat "$WORK"/*/passed | awk '{ total += $1 } END { print total + 0 }')
COUNT=0
if [ -n "$FAILED" ]; then
    COUNT=$(printf '%s\n' "$FAILED" | wc -l | tr -d ' ')
fi
# The numbers of tests passed and failed, for `test-kernel.sh`.
if [ -n "${KIWI_TEST_RESULTS:-}" ]; then
    echo "$PASSED $COUNT" >> "$KIWI_TEST_RESULTS"
fi
if [ -n "$FAILED" ]; then
    echo "qemu-test: ${SUITE}FAILED, $PASSED passed, $COUNT failed (seed $SEED):" 1>&2;
    printf '%s\n' "$FAILED" | sed 's/^/  - /' 1>&2;
    echo "qemu-test: full logs in ${LOGS#"$ROOT"/}/" 1>&2;
    exit 1;
fi

if [ "$PASSED" -eq 0 ]; then
    echo "qemu-test: ${SUITE}no test matched the filters" 1>&2;
    exit 0;
fi
echo "qemu-test: ${SUITE}all the $PASSED tests passed" 1>&2;
