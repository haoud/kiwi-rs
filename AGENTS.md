# Guidelines for coding agents

Kiwi is a kernel written in Rust, for x86_64 first (RISC-V and ARM later),
aimed at desktops: stability, performance and security first. This file holds
the rules of the project for every coding agent (Claude Code reads it through
`CLAUDE.md`). The README describes the project and its layout.

## Commands

Run them from the root of the repository:

| Command                    | When                                                    |
|----------------------------|---------------------------------------------------------|
| `make lint`                | After every change: rustfmt check and clippy (`-D warnings`) on every configuration, tests included |
| `make test`                | After a change of behavior: host crates and kernel tests in QEMU |
| `make test-kernel-release` | Also after a change of behavior in the kernel           |
| `cd kernel && cargo fmt --all` | Format the code                                     |

`make lint` compiles everything, so it is enough after a rename or a change of
the documentation only: the kernel tests in QEMU are slow and add nothing then.
Before proposing a commit, `make lint` must pass, and `make test` too for a
change of behavior. The CI (`.github/workflows/tests.yml`) runs them all.

## Code

- Formatting is rustfmt's (`kernel/rustfmt.toml`), never by hand. The other
  files follow `.editorconfig`.
- The workspace enables `clippy::pedantic` and `undocumented_unsafe_blocks`
  (`kernel/Cargo.toml`). Fix a lint rather than `allow` it; when an `allow` is
  needed, scope it to the item and explain why in a comment.
- Every `unsafe` block has a `// SAFETY:` comment saying why it is sound.
- Every public item has `///` documentation. A function documents a `# Safety`
  section if it is `unsafe`, and a `# Panics` section if it can panic.
- In an `impl` block, the public functions come first, the private ones last.
- Sections without interrupts use `arch::irq::without`. Compile-time checks use
  the `static_assertions` crate.
- A structure generic enough to be reused goes in a generic form in
  `kernel/src/library/` if it depends on the kernel, or in a new crate in
  `kernel/crates/` if other projects could use it; the feature then uses it.
- Code, comments, documentation, commit messages and pull requests are in
  English.

## Tests

See `kernel/tests/README.md` for the details.

- Every addition or fix comes with tests.
- When a test fails, fix the code, not the test. Change a test only if the
  test itself is wrong (for example, it checks a behavior that was never
  intended), and say why. Never weaken, skip or remove a test just to make it
  pass.
- Unit tests go in a `#[cfg(test)] mod tests` at the end of the file they test,
  never in a separate file, and use `#[ktest]`. They run in the kernel, in
  QEMU: do not move them to a crate to run them on the host.
- Integration tests use only the public API of the kernel, one file per
  feature in `kernel/tests/`.
- Only the crates that do not depend on the kernel (`kernel/crates/console`,
  `kernel/crates/ring`) are tested on the host.

## Workflow

- Before a new feature, present a plan and wait for it to be approved. Point
  out the structures that could be made generic (see above).
- One branch per task, never a commit on `master`.
- Do not commit until the author has reviewed the diff and asks for it. Then
  split the work into small commits, one per logical step, each of which
  builds, with a message that explains why.
- Commits use the git identity of the repository. An agent appears only as a
  `Co-authored-by` trailer: no session link or other trailer.
- No pull request unless asked. Its description follows
  `.github/pull_request_template.md` and is not hard-wrapped: GitHub renders
  each newline as a line break, so write one line per paragraph or item.
- Keep `docs/` and the README up to date when a feature changes.
