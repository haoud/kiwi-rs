# Helpers shared by the test scripts (`qemu-test.sh`, `test-kernel.sh` and
# `test-console.sh`). This file is sourced, not run, after `progress.sh`.
#
# The messages are prefixed by the name of the script that sources this file,
# without its extension (e.g. `qemu-test:`).

SCRIPT_NAME=$(basename "$0" .sh)

# Prints the given message on the standard error and exits with the code 1.
# It only stops the whole script when it is called from its main process, not
# from a subshell.
fail() {
    echo "$SCRIPT_NAME: $*" 1>&2
    exit 1
}

# Exits with an error if one of the given commands cannot be found, before
# anything is done.
require_commands() {
    for COMMAND in "$@"; do
        if ! command -v "$COMMAND" > /dev/null 2>&1; then
            fail "$COMMAND is required but could not be found"
        fi
    done
}

# Exits with an error if the given value is not a decimal integer greater than
# or equal to the given minimum. The name of the variable is used in the
# message.
require_number() {
    case "$2" in
        ''|*[!0-9]*) fail "$1 must be a number: $2" ;;
    esac
    if [ "$2" -lt "$3" ]; then
        fail "$1 must be at least $3: $2"
    fi
}

# Sets `OUTPUT_LEVEL` from `KIWI_TEST_OUTPUT` and `KIWI_TEST_VERBOSE` (see
# `qemu-test.sh`), and exits with an error if the level is unknown. The default
# level is `pretty` in an interactive terminal, `summary` otherwise.
select_output_level() {
    if progress_interactive; then
        OUTPUT_LEVEL=${KIWI_TEST_OUTPUT:-pretty}
    else
        OUTPUT_LEVEL=${KIWI_TEST_OUTPUT:-summary}
    fi
    if [ -n "${KIWI_TEST_VERBOSE:-}" ]; then
        OUTPUT_LEVEL=full
    fi
    case "$OUTPUT_LEVEL" in
        pretty|summary|tests|full) ;;
        *) fail "unknown KIWI_TEST_OUTPUT: $OUTPUT_LEVEL (pretty, summary, tests or full)" ;;
    esac
}
