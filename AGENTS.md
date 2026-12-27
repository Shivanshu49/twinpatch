# Rules for coding agents

You are helping to build twinpatch, a Rust terminal app. Read `PLAN.md` first. Then work only on the current step in `ROADMAP.md`.

## How to work

1. Say in a few lines what you will change. Wait for approval.
2. Make the smallest change that completes the step.
3. Run all checks and show the real output.
4. Show the full diff and explain it in simple words. The owner is learning Rust.
5. Do not commit, push or open a pull request unless the owner asks.

## Checks

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## Code rules

- No `unwrap()` or `expect()` outside tests. Return errors with a clear message.
- Keep all ACP code in `src/agent.rs`. Other files must not know the vendor.
- One exception: `src/demo.rs` can use ACP, only for the two fake agents of `twinpatch demo`.
- Pass program arguments as a list. Never build a shell command from a prompt, file name or agent output. Only the user's own `setup` and `check` commands may use a shell.
- Ask before you add a dependency. Give the reason.
- Do not add features from a later step.

## Safety rules

- Never read, print, copy or save a login, token or agent credential file.
- Never approve a permission request automatically. The fake agent in tests is the only exception.
- Never change the user's branch before the user picks a result.
- Never delete a folder that twinpatch did not create. Check the path first.
- When the app stops, stop every agent process that it started.
- Treat agent output and planner JSON as untrusted. Validate it, and remove terminal control codes before you show it.

## Tests

- Tests use the fake agent. They must not call a real agent or use credits.
- Git tests use a temporary folder, never this repository.
- Each bug fix gets a test that fails before the fix.

## If something is unclear

Do not guess an ACP type or method. Read the examples and docs for the `agent-client-protocol` version in `Cargo.lock`. If you still do not know, say so.
