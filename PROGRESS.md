# Progress

Branch `build/v0.4`. Everything here was tested only with the fake agent, never with a real one.

| Step | Status |
|---|---|
| 2. Talk to one agent | Done with the fake agent. The check with real Claude Code is open |
| 3. Worktree, diff, check | Done |
| 4. Race (v0.1) | Done with the fake agent. Three real tasks are open |
| 5. Terminal screen (v0.2) | Done with the fake agent |
| 6. History and cost (v0.3) | Done with the fake agent. Which real agents report a cost is not tested |
| 7. Team mode (v0.4) | Not started |

## Decisions

### Step 2

- **The fake agent is in `examples/`, not `tests/`.** Cargo runs every file in `tests/` as a test.
- **`config.rs` starts here.** No step in the roadmap names it. The tests need it to use the fake agent.
- **twinpatch changes the permission mode of an agent.** The pinned Claude adapter starts in `auto` and the Codex adapter in `agent`. In both, the agent decides many permissions by itself. twinpatch switches to `default` (Claude) or `workspace-write` (Codex), where the user decides. It warns if it does not know the modes of an agent.
- **A "guard" process starts every agent** (`src/process.rs`). It stops the agent even if twinpatch is killed hard. It also lets each agent start inside its own folder.
- **No `serde_json` dependency.** PLAN.md does not list it, and AGENTS.md says to ask first. JSON uses the value type that the ACP crate already makes public.

### Step 3

- **`ask` works in a temporary worktree.** The roadmap names no command for this step, and this keeps `ask` safe. It shows the diff and the check result, and changes nothing in your project. So `ask` also needs a git project without uncommitted changes.
- **The diff starts after the setup command.** Files that the setup makes are not part of the agent's work.
- **The setup command uses `timeout_minutes` as its limit**, because USAGE.md has no own setting for it.
- **The check does not run if the agent changed nothing.**
- **Timeouts can be fractions**, for example `0.5`. The tests use this to be fast.
- **git hooks do not run** for the internal git commands of twinpatch.

### Step 4

- **A race asks before it starts** (PLAN.md section 10) and shows every command from `twinpatch.toml`.
- **twinpatch tries a result on a copy of the git index first.** If there is a conflict, your project does not change, and the changes are saved in `~/.cache/twinpatch/saved/`.
- **twinpatch does not apply over uncommitted work.** It asks you to commit or stash first, and you can choose again.
- **After "apply", new files are marked with `git add -N`,** so that `git diff` shows them, as USAGE.md says. Because of this, `git stash` needs `git add -A` first.
- **An agent that fails has no result to apply,** also if it changed some files before it failed.
- **`doctor` does not start agents.** It only looks for their programs. It cannot see if you are signed in.
- **The cost row comes in Step 6.** USAGE.md shows it in v0.1, but PLAN.md puts it in v0.3.
- **Memory:** about 14 MB for twinpatch and 9 MB for each of the two guards, measured in a debug build with fake agents. The target is less than 50 MB.

### Step 5

- **`race` uses the screen if it runs in a terminal.** `race --plain` keeps the plain text output.
- **`crossterm` is not a direct dependency.** `ratatui` already contains it.
- **`q` must be pressed twice**, because it deletes results that are not applied.
- **`a` works only when no agent is working any more.** Wait for the other agent, or stop it with `x`.
- **`y` works only after the end of the question was visible.** A long command cannot hide its last part.
- **The unit tests draw to a test terminal of 80x24.** A script also drove the real program in a pseudo terminal: apply, question, stop, quit, Ctrl+C, kill and a forced crash. The terminal was normal again each time. This script is not in the repository, because it needs Python.

### Step 6

- **The history is in `~/.local/share/twinpatch/history.jsonl`.** Only your user can read it. It has names, numbers and the folder of the project, but no prompt and no code.
- **Two new settings, both off:** `save_prompt` and `save_code` in `[history]`.
- **A race is saved if at least one agent finished,** also if you keep none. A race that you stop with Ctrl+C is not saved.
- **The win rate is wins divided by all races of the agent,** including races where you kept none.
- **The cost is the last total that the agent reported.** A total over many races says how many of them had a cost.
- **PLAN.md section 11 wants to know if you chose a different agent than you expected.** No step asks for this, so twinpatch does not record it. Write it down yourself during the 20 tasks.

## Open problems

- **The terms of OpenAI for Codex are not checked.** The roadmap says to read them before Step 4. Read them before you use Codex here. A web search on 27 December 2026 found no text from OpenAI about ACP or other clients. Start at https://help.openai.com/en/articles/11369540 and https://developers.openai.com/codex/auth.

- **`twinpatch.toml` names commands that twinpatch runs**, like a `Makefile`. Read this file before you use twinpatch in a project from someone else. `race` and `team` show the commands before they start. `ask` does not.

- The user's own Claude or Codex settings can contain "allow" rules. Then the agent does not ask, and twinpatch cannot see that.
- A program that moves itself out of its process group can stay open after a stop.
