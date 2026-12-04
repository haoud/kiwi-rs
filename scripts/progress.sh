# A spinner on a single line of the standard error, shared by the test scripts
# (`qemu-test.sh`, `test-kernel.sh` and `test-console.sh`). This file is
# sourced, not run.
#
# The script that sources it:
#   - after sourcing this file, sets `PROGRESS_ENABLED` to 1 to draw the
#     spinner (see `progress_interactive` to decide), and optionally
#     `PROGRESS_PREFIX`, written at the start of the line (e.g. `[3/8 heap] `);
#   - defines a function `progress_text`, which prints the text written after
#     the spinner. It is called twice per second by the process that draws the
#     spinner, so it must be cheap;
#   - calls `progress_start` and `progress_stop` around what takes time, and
#     `progress_stop` before displaying anything else, so that the line of the
#     spinner is never mixed with other output. `progress_stop` must also be
#     called when the script exits, to show the cursor again.
#
# Only the main process of a script controls the spinner: both functions do
# nothing in a process where `IN_JOB` is set, such as a job run in parallel
# whose output is written to a file.

# Not read from the environment, so that a value set outside of the scripts
# has no effect.
PROGRESS_ENABLED=0
PROGRESS_PREFIX=""
IN_JOB=""
PROGRESS_PID=""
PROGRESS_START=$(date +%s)
case "${LC_ALL:-${LC_CTYPE:-${LANG:-}}}" in
    *UTF-8*|*utf8*|*UTF8*|*utf-8*) PROGRESS_FRAMES="⠋ ⠙ ⠹ ⠸ ⠼ ⠴ ⠦ ⠧ ⠇ ⠏" ;;
    *) PROGRESS_FRAMES="| / - \\" ;;
esac

# Succeeds if a spinner can be drawn: the standard error is an interactive
# terminal, outside of a CI pipeline (most CI services set `CI`), where the
# control characters would only clutter the output.
progress_interactive() {
    [ -t 2 ] && [ -z "${CI:-}" ] && [ "${TERM:-dumb}" != dumb ]
}

# Starts (or resumes) the spinner. The elapsed time is counted from the moment
# this file was sourced, so it is not reset when the spinner is resumed.
progress_start() {
    if [ "$PROGRESS_ENABLED" -ne 1 ] || [ -n "${IN_JOB:-}" ] || [ -n "$PROGRESS_PID" ]; then
        return
    fi
    # Hide the cursor while the spinner is drawn.
    printf '\033[?25l' 1>&2
    (
        while :; do
            # The text is computed twice per second, the spinner turns faster.
            TEXT=$(progress_text)
            for FRAME in $PROGRESS_FRAMES; do
                ELAPSED=$(($(date +%s) - PROGRESS_START))
                printf '\r\033[K%s%s %s (%d s)' "$PROGRESS_PREFIX" "$FRAME" "$TEXT" "$ELAPSED"
                sleep 0.05
            done
        done
    ) </dev/null 1>&2 &
    PROGRESS_PID=$!
}

# Stops (or pauses) the spinner, erases its line and shows the cursor again.
progress_stop() {
    if [ -n "$PROGRESS_PID" ] && [ -z "${IN_JOB:-}" ]; then
        kill "$PROGRESS_PID" 2>/dev/null || true
        wait "$PROGRESS_PID" 2>/dev/null || true
        PROGRESS_PID=""
        printf '\r\033[K\033[?25h' 1>&2
    fi
}
