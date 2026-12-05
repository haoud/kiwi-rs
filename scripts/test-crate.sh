#!/bin/sh
set -eu

# Builds and runs the tests of a crate of `kernel/crates` that does not depend
# on the kernel (such as the debug console) on the host. This is what
# `make test-console` runs.
#
# The output of Cargo and of the test harness is only displayed if the build or
# a test fails: otherwise, a single summary line is written, in the style of
# `qemu-test.sh`. In an interactive terminal, a spinner is drawn while the
# tests are built and run (see `progress.sh`).
#
# Usage: test-crate.sh <crate> [cargo test arguments...]
#
# The arguments are given to `cargo test` (e.g. a filter on the names of the
# tests). The output level is chosen with `KIWI_TEST_OUTPUT`, like for the tests
# of the kernel: `full` displays the whole output of Cargo, the other levels
# only the summary (and the output if a test fails). The toolchain is chosen
# with `TOOLCHAIN` (e.g. `nightly-2026-02-02`), if set.
#
# The tests are run from the root of the repository, so that the configuration
# of the kernel (target and build-std) does not apply.
#
# Exit code: 0 if all the tests passed, 1 otherwise.

. "$(dirname "$0")/progress.sh"
. "$(dirname "$0")/common.sh"
require_commands realpath cargo awk
ROOT=$(realpath "$(dirname "$0")/..")
select_output_level

if [ $# -eq 0 ]; then
    echo "usage: test-crate.sh <crate> [cargo test arguments...]" 1>&2
    exit 1
fi
CRATE=$1
shift
MANIFEST="kernel/crates/$CRATE/Cargo.toml"
if [ ! -f "$ROOT/$MANIFEST" ]; then
    echo "test-crate: no crate $CRATE ($MANIFEST)" 1>&2
    exit 1
fi

# Runs Cargo with the given arguments, with the toolchain `TOOLCHAIN` if set.
run_cargo() {
    if [ -n "${TOOLCHAIN:-}" ]; then
        cargo "+$TOOLCHAIN" "$@"
    else
        cargo "$@"
    fi
}

# The whole output of Cargo is wanted: nothing to hide.
if [ "$OUTPUT_LEVEL" = full ]; then
    cd "$ROOT"
    run_cargo test --manifest-path "$MANIFEST" "$@" || exit 1
    exit 0
fi

if [ "$OUTPUT_LEVEL" = pretty ]; then
    PROGRESS_ENABLED=1
fi
PROGRESS_PREFIX="[$CRATE] "

WORK=$(mktemp -d "${TMPDIR:-/tmp}/kiwi-test-$CRATE.XXXXXX")
cleanup() {
    progress_stop
    rm -rf "$WORK"
}
trap cleanup EXIT
trap 'exit 1' INT TERM

# The text of the spinner while the tests are built and run.
progress_text() {
    echo "building and running the tests"
}

progress_start
STATUS=0
(cd "$ROOT" && run_cargo test -q --manifest-path "$MANIFEST" "$@") \
    > "$WORK/output.log" 2>&1 || STATUS=$?
progress_stop

# The numbers of tests passed and failed, summed over the test binaries (the
# unit tests and the documentation tests).
set -- $(awk '/^test result:/ {
        for (i = 1; i < NF; i++) {
            if ($(i + 1) ~ /^passed/) passed += $i
            if ($(i + 1) ~ /^failed/) failed += $i
        }
    }
    END { print passed + 0, failed + 0 }' "$WORK/output.log")
PASSED=$1
FAILED=$2

if [ "$STATUS" -ne 0 ]; then
    cat "$WORK/output.log" 1>&2
    if [ "$FAILED" -gt 0 ]; then
        fail "FAILED, $PASSED passed, $FAILED failed"
    fi
    fail "FAILED, the tests could not be built or run"
fi
if [ "$PASSED" -eq 0 ]; then
    echo "test-$CRATE: no test matched the filters" 1>&2
    exit 0
fi
echo "test-$CRATE: all the $PASSED tests passed" 1>&2
