# Progress

Branch `build/v0.5`. Most parts were tested only with the fake agent. The next step is the rest of [REAL-TEST.md](REAL-TEST.md).

## Tests with real agents

State on 27 December 2026:

| Test | Result |
|---|---|
| `ask` with real Claude Code | Passed |
| Permission question with real Claude Code | Passed |
| The project stays unchanged | Passed |
| Ctrl+C with real Claude Code | Claude stopped. Not confirmed that no process stayed open |
| Codex | No task finished. It refused the models `gpt-6.3-astra` and `gpt-6.2-sol` on the ChatGPT account of the owner |
| Race, cross-tests, review and team | No real test yet |

## Steps

| Step | Status |
|---|---|
| 2. Talk to one agent | Done with the fake agent and with real Claude Code. Open: confirm that Ctrl+C leaves no real agent process open |
| 3. Worktree, diff, check | Done |
| 4. Race (v0.1) | Done with the fake agent. Three real tasks are open |
| 5. Terminal screen (v0.2) | Done with the fake agent |
| 6. History and cost (v0.3) | Done with the fake agent. Which real agents report a cost is not tested |
| 7. Team mode (v0.4) | Done with the fake agent. One real goal, and the comparison of time and cost with one agent, are open |
| 7b. Cross-tests in a race | Done with the fake agent. Three real races are open |
| 7c. Guided mode | Part 1, `twinpatch demo`, is done. The home menu and the guided race are open |
| v0.5, 1: small fixes | Done with the fake agent |
| v0.5, 2: decision screen | Done with the fake agent |
| v0.5, 3: fast setup and ports | Done with the fake agent. Copy-on-write tested by hand on Btrfs |
| v0.5, 4: advice from history | Done with the fake agent |
| v0.5, 5: review mode | Done with the fake agent. A real review is open |

## Decisions

### Step 2

- **The fake agent is in `examples/`, not `tests/`.** Cargo runs every file in `tests/` as a test.
- **`config.rs` starts here.** No step in the roadmap names it. The tests need it to use the fake agent.
- **twinpatch changes the permission mode of an agent.** The pinned Claude adapter starts in `auto` and the Codex adapter in `agent`. In both, the agent decides many permissions by itself. twinpatch switches to `default` (Claude) or `workspace-write` (Codex), where the user decides. It warns if it does not know the modes of an agent.
- **A "guard" process starts every agent** (`src/process.rs`). It stops the agent even if twinpatch is killed hard. When its program ends, it always stops everything else in its group. It does not trust that twinpatch does this, because a program that was killed still looks alive for a few milliseconds. It also lets each agent start inside its own folder.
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

### Step 7

- **Two questions, not one.** The first comes before the planner, because the planner already uses credits. The second shows the task list. No task runs before the second "y".
- **The check of a task never goes to a shell,** because it comes from an AI. twinpatch splits it at spaces and rejects quotes, pipes, `&&`, variables and wildcards. You still have to read it: `rm` is also a simple command.
- **The planner and the reviewer only read.** They get the mode `read-only` if the agent has it (Codex), else `default` (Claude). twinpatch answers every permission question of them with "no". They work in their own worktree, and twinpatch throws away what they change there.
- **At most 8 tasks, 3 workers at the same time, and 1 retry.** After the retry, twinpatch asks you before each new try.
- **Tasks run one after the other if they name the same file,** or if one names a folder that contains a file of the other.
- **If two results do not fit together,** the second task starts again on top of the first one, one time.
- **A worker can change files that are not in its list.** twinpatch shows a warning, but keeps the change.
- **If a task is not done, the tasks that need it do not run.** The others do, and you can still apply their result.
- **Without `[roles.reviewer]` the planner's agent also reviews.** You can add your own roles for workers. The planner sees their names.
- **Internal commits.** twinpatch puts the results together in git commits that no branch points to. They have the author "twinpatch". git removes them later by itself.
- **Team mode uses plain text,** and its runs are not in `stats`, because `stats` is about which agent wins a race.
- **"Time" is the planner's time plus the time from your approval to the review.** It includes the time in which twinpatch waits for your answers in between. The line "Agents" counts only the work.
- **Bugs found in this step, each with a test now:**
  - An open question could stop the other agent in plain text, and the wait counted as its work.
  - After some conflicts, git left a file in your project. twinpatch now tries every result in an empty folder of its own.
  - After a failed setup, the retry worked without the setup.
  - A role or model name in `twinpatch.toml` could contain terminal control codes, and so change what you see before you approve. Such names are an error now.

### Step 7b

- **"A's tests on B" is the full result of B, with A's new or changed test files on top.** The other test files of B stay, because B can have updated an old test for a good reason.
- **A on A and B on B use the check from the race.** Only the two mixed results need a new run. They run one after the other, because two checks at the same time could use the same port.
- **The setup runs after the files are there,** so that packages that B added get installed.
- **git copies the test files,** and it never follows a link. If a file or a link is in the place of a folder, the result is "not comparable".
- **If B fails its own check, A's tests on B are "not comparable".** Nobody could see which failure is new.
- **The first failing test, the test files and the hint about a different name are guesses** from the output and the paths. USAGE.md lists what twinpatch knows.
- **Rust files in `src/` never count as test files,** also `src/orders/tests.rs`. Such a file runs only if the code names it, so a copy could "pass" without running.
- **In the terminal screen you can apply a result before the cross-tests end.** This stops them, and they are saved as "not comparable".
- **No answer to "Did the cross-tests change your choice?" is not a "no".** `stats` counts only clear answers.

### Step 7c, part 1: demo

- **`twinpatch demo` is a normal race with other settings.** It makes a temporary project and starts twinpatch a second time in it. The second one gets its own folders for history and worktrees, so your statistics do not change.
- **The settings of the demo are in the program, not in a file.** So the demo can never start a real agent.
- **The two fake agents of the demo are in `src/demo.rs`** and play a fixed story. `examples/fake_agent.rs` stays for the tests, because it can also crash, hang and delete files.
- **The ACP crate has the feature `stdio` now,** so that a fake agent can talk over stdin and stdout. It adds three small crates to the program: `blocking`, `piper` and `atomic-waker`.
- **`scripts/demo.sh` is gone.** `twinpatch demo` tells the same story.
- **A failed cross-test comes first, in simple words.** The sentence never says that an agent is wrong, because the test can be wrong.
- **The last page says `git commit -a`,** not only `git commit`. twinpatch stages nothing, so without `-a` git has nothing to commit.
- **twinpatch stops the agents before it shows the last page.** So no agent uses credits while you read. After Ctrl+C there is no last page.

### v0.5, 1: small fixes

- **"Invalid API key" gives a warning or an error that names the variable.** Some agents send an error. Others write a short text and stop normally. twinpatch cannot be sure about a text, so there it is only a warning.
- **twinpatch hides text that looks like a key** (`sk-...` with a number) in answers and errors of agents. If an agent sends a key in two parts, twinpatch does not see it.
- **A cross-test that passed is "pass (not confirmed)" if the output does not name a copied test file.** The history saves the same words.

### v0.5, 2: decision screen

- **The table with time, files, lines and cost stays.** The new part comes after it, directly above the menu. In the terminal screen it is a page that opens by itself when both agents are finished.
- **The risks come from file names and changed lines,** without an AI and without a new dependency. For `package.json`, `Cargo.toml`, `pyproject.toml`, `go.mod` and `requirements*.txt`, twinpatch reads the names of the packages. For other files of this kind, for example `pom.xml`, it only says that the file changed.
- **A new version of a package is not a new dependency.** The file is then shown as "config".
- **"Fewer tests" counts lines that start a test,** for example `#[test]`, `def test_` or `it(`. If tests move to another file, you see it too.
- **"Very large" is 1000 changed lines or more.** Lock files count too.
- **`a` works on this page too.** The page says which agent it applies, because it covers both panels.

### v0.5, 3: fast setup and ports

- **twinpatch uses the program `cp` with `--reflink=always`.** This fails if the disk has no copy-on-write, so there is never a slow normal copy. Rust has no function for this without a new dependency or `unsafe` code.
- **On macOS the normal setup always runs,** because its `cp` has other options. Nobody tested this.
- **If a copy works, the setup does not run at all.** If one of the folders cannot be copied, twinpatch deletes the copies in the worktree and runs the normal setup.
- **A link in a folder is copied as a link.** If one link is absolute or leads out of the project, twinpatch does not copy the folder. With such a link, an agent could change files outside its worktree.
- **The automatic tests use a small program in place of `cp`,** so that they work on every disk. By hand, on Btrfs: 20,000 files and 200 MB, two worktrees, 1.5 seconds for the full race with fake agents. A change in a copy did not change the real file.
- **A port is free when twinpatch picks it.** Another program can take it before your server starts. This is rare.
- **`PORT` replaces a `PORT` from your terminal** for the programs in a worktree.

### v0.5, 4: advice from history

- **The advice is one line before the question "Start the race?".** It uses the same history file as `twinpatch stats`.
- **The limit of 10 counts for each agent.** If one of the two agents has fewer than 10 races in this project, the line says "only a hint".
- **A race in which you kept nothing counts as a race without a winner.** So the wins together can be fewer than the races.
- **If twinpatch cannot read the history, you see a warning, and the race can still start.**

### v0.5, 5: review mode

- **The first agent in `[race]` writes, the second one reviews.** So there is no new setting. To change it, change the order.
- **The reviewer edits files in its own worktree,** which starts with the changes of the writer. So its suggestion is a real diff that your check can test, not a patch in a text. It asks for permission like every other agent.
- **Version 2 has the changes of both agents.** Its time and cost in the table are only for the review, and a line under the table says so.
- **Review mode has only plain text,** like team mode. The terminal screen shows two agents that work at the same time, and here they work one after the other.
- **A review is not in the history.** The win rate counts races, and a review has no two competing results.

### v0.5: problems that the last review found

Each of these has a test that failed before the fix.

- **A skipped test was missed** if the file name had a letter like "é". git writes such names in a different form.
- **The removal of a submodule was missing in the applied result** if the git settings had `diff.submodule = log`. This problem was older than v0.5.
- **A worktree stayed on the disk** if a copied folder had read-only folders in it.
- **Hundreds of new `package.json` files could block the screen.** twinpatch now reads the names in the first 20 dependency files of each agent. For the others it only says that they changed.
- **If there was no setup command, a warning still said that the setup runs.**
- **The warning about a folder that cannot be read named the wrong folder.**
- **One old test could wait forever,** because it did not read the output of twinpatch while it waited. Linux can give a pipe only 4 KB of space. The test now reads the output. Its checks are the same.

### Step 7c: interactive session

- **`twinpatch` with no arguments opens one interactive session** in a real terminal, and prints help without a terminal. All subcommands stay unchanged for scripts.
- **Enter never starts a race.** Enter opens a summary of the task, commands, credits, and project history. Only `r` (after 0.3 seconds) starts a race or `/ask`. Bracketed paste is enabled and disabled on exit and panic, so a paste only inserts single-line text into the prompt box.
- **Seven `/` commands:** `demo`, `ask`, `stats`, `agents` (also `@`), `setup`, `help`, and `quit`. `/agents` changes the pair in memory for the current session only. `/demo` drops the screen, runs `twinpatch demo` as a child process with an argument list, and reopens the screen.
- **Same race screen, with lanes, finish reveal, twins, and `NO_COLOR`.** Each agent has one lane above its panel with live changed-file count (`git status --porcelain` every 2 seconds), spinner, and clock. When idle, no timer ticks run. At the finish, own checks and cross-tests appear one by one in about 1 second; any key skips the reveal without doing anything else. `[screen] motion = false` turns off movement, and `[screen] twins = false` hides the ASCII twins.
- **First start and untracked `twinpatch.toml`.** Without `twinpatch.toml` in a git project, twinpatch shows a suggested file and computer checks before writing anything (`w`). Races ignore a new, untracked `twinpatch.toml` in the project root, block on a tracked changed one or nested one, and refuse to overwrite the user's untracked file if an agent also creates `twinpatch.toml`.

## Open problems

- **Codex has not finished a task yet.** It refused the models `gpt-6.3-astra` and `gpt-6.2-sol` on a ChatGPT account. Until this works, a real race between Claude and Codex is not possible.

- **Nobody confirmed that Ctrl+C leaves no process of a real agent open.** The tests confirm it only for the fake agent. Command 10 in REAL-TEST.md checks this.

- **A copied test can pass without running,** if your check has a fixed list of test files. twinpatch says "pass (not confirmed)" then. But if the output names the file for another reason, it says "pass".

- **Nobody measured if team mode saves anything.** PLAN.md section 8 says to measure this before you claim it.

- **The terms of OpenAI for Codex are not checked.** The roadmap says to read them before Step 4. Read them before you use Codex here. A web search on 27 December 2026 found no text from OpenAI about ACP or other clients. Start at https://help.openai.com/en/articles/11369540 and https://developers.openai.com/codex/auth.

- **`twinpatch.toml` names commands that twinpatch runs**, like a `Makefile`. Read this file before you use twinpatch in a project from someone else. `race`, `team`, and `/ask` inside the session show the commands before they start. CLI `twinpatch ask` does not.

- The user's own Claude or Codex settings can contain "allow" rules. Then the agent does not ask, and twinpatch cannot see that.
- A program that an agent moves into its own session can stay open after twinpatch stops. In Linux, the program `setsid` does this. twinpatch stops a whole process group, and such a program is not in the group any more. Nobody checked if a real agent does this.
