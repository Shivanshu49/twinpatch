# Progress

Branch `build/v0.4`. Everything here was tested only with the fake agent, never with a real one.

| Step | Status |
|---|---|
| 2. Talk to one agent | Done with the fake agent. The check with real Claude Code is open |
| 3. Worktree, diff, check | Not started |
| 4. Race (v0.1) | Not started |
| 5. Terminal screen (v0.2) | Not started |
| 6. History and cost (v0.3) | Not started |
| 7. Team mode (v0.4) | Not started |

## Decisions

### Step 2

- **The fake agent is in `examples/`, not `tests/`.** Cargo runs every file in `tests/` as a test.
- **`config.rs` starts here.** No step in the roadmap names it. The tests need it to use the fake agent.
- **twinpatch changes the permission mode of an agent.** The pinned Claude adapter starts in `auto` and the Codex adapter in `agent`. In both, the agent decides many permissions by itself. twinpatch switches to `default` (Claude) or `workspace-write` (Codex), where the user decides. It warns if it does not know the modes of an agent.
- **A "guard" process starts every agent** (`src/process.rs`). It stops the agent even if twinpatch is killed hard. It also lets each agent start inside its own folder.
- **No `serde_json` dependency.** PLAN.md does not list it, and AGENTS.md says to ask first. JSON uses the value type that the ACP crate already makes public.

## Open problems

- The user's own Claude or Codex settings can contain "allow" rules. Then the agent does not ask, and twinpatch cannot see that.
- A program that moves itself out of its process group can stay open after a stop.
