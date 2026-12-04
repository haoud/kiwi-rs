#!/bin/sh
set -e

# Used exclusively by cargo, not intended to be run manually
# This script allow us to run our kernel with cargo run as if it was a normal binary
cd ..

# The test binaries built by `cargo test` are in the `deps` directory: they are
# run headless by the test runner, with the arguments given to `cargo test`
# after the name of the tests (the filters).
case "$1" in
    /*/deps/*) exec ./scripts/qemu-test.sh "$@" ;;
    */deps/*) KERNEL="kernel/$1"; shift; exec ./scripts/qemu-test.sh "$KERNEL" "$@" ;;
esac

./scripts/build_iso.sh "kernel/$1"
./scripts/run_iso.sh
