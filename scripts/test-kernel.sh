#!/bin/sh
set -eu

# Builds and runs every test binary of the kernel in QEMU (see `qemu-test.sh`):
# the unit tests first, then each file of `kernel/tests/`. This is what
# `make test-kernel` runs.
#
# Unlike `cargo test`, which runs `qemu-test.sh` once per test binary as its
# runner, this script knows the number of test binaries (the suites): each one
# is shown with its position, e.g. `[3/8 heap]`. The output of Cargo is only
# displayed if the build fails.
#
# Usage: test-kernel.sh [--release] [filter...]
#
# The filters are given to each suite (see `qemu-test.sh`), as well as the
# environment variables of `qemu-test.sh`.
#
# Exit code: 0 if all the tests passed, 1 otherwise.

ROOT=$(realpath "$(dirname "$0")/..")
. "$ROOT/scripts/progress.sh"

PROFILE=""
if [ "${1:-}" = "--release" ]; then
    PROFILE="--release"
    shift
fi

# Same default output level as `qemu-test.sh`: the spinner is only drawn in an
# interactive terminal.
if progress_interactive; then
    OUTPUT_LEVEL=${KIWI_TEST_OUTPUT:-pretty}
else
    OUTPUT_LEVEL=${KIWI_TEST_OUTPUT:-summary}
fi
if [ "$OUTPUT_LEVEL" = pretty ] && [ -z "${KIWI_TEST_VERBOSE:-}" ]; then
    PROGRESS_ENABLED=1
fi

WORK=$(mktemp -d "${TMPDIR:-/tmp}/kiwi-test-kernel.XXXXXX")
cleanup() {
    progress_stop
    rm -rf "$WORK"
}
trap cleanup EXIT
trap 'exit 1' INT TERM

# The text of the spinner while the tests are built.
progress_text() {
    echo "building the tests"
}

# Build all the test binaries. The messages of Cargo in JSON (on the standard
# output) give the path of each test executable, and its usual output (on the
# standard error) is only displayed if the build fails.
progress_start
STATUS=0
(cd "$ROOT/kernel" && cargo test --no-run $PROFILE \
    --message-format=json-render-diagnostics) \
    > "$WORK/build.json" 2> "$WORK/build.log" || STATUS=$?
progress_stop
if [ "$STATUS" -ne 0 ]; then
    cat "$WORK/build.log" 1>&2
    echo "test-kernel: the build of the tests failed" 1>&2
    exit 1
fi

# The test executables, named after their test binary without the hash added by
# Cargo: the unit tests (`kernel`) first, then the integration tests in
# alphabetical order.
grep '"reason":"compiler-artifact"' "$WORK/build.json" |
    grep -E '"profile":\{[^}]*"test":true' |
    sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' |
    sort -u |
    while read -r EXECUTABLE; do
        NAME=$(basename "$EXECUTABLE" | sed 's/-[0-9a-f]*$//')
        if [ "$NAME" = kernel ]; then
            ORDER=0
        else
            ORDER=1
        fi
        echo "$ORDER $NAME $EXECUTABLE"
    done | sort > "$WORK/suites"

COUNT=$(wc -l < "$WORK/suites" | tr -d ' ')
if [ "$COUNT" -eq 0 ]; then
    echo "test-kernel: no test binary was built" 1>&2
    exit 1
fi

# Run each suite, even if a previous one failed.
: > "$WORK/results"
INDEX=0
FAILED_SUITES=0
while read -r ORDER NAME EXECUTABLE; do
    INDEX=$((INDEX + 1))
    KIWI_TEST_SUITE="$INDEX/$COUNT $NAME" KIWI_TEST_RESULTS="$WORK/results" \
        "$ROOT/scripts/qemu-test.sh" "$EXECUTABLE" "$@" < /dev/null ||
        FAILED_SUITES=$((FAILED_SUITES + 1))
done < "$WORK/suites"

# Summary of all the suites.
set -- $(awk '{ passed += $1; failed += $2 } END { print passed + 0, failed + 0 }' "$WORK/results")
PASSED=$1
FAILED=$2
if [ "$FAILED_SUITES" -gt 0 ]; then
    echo "test-kernel: FAILED, $COUNT suites, $PASSED tests passed, $FAILED failed in $FAILED_SUITES suite(s)" 1>&2
    exit 1
fi
echo "test-kernel: $COUNT suites, $PASSED tests passed" 1>&2
