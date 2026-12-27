# How to use twinpatch

> **Early version.** Tested with real Claude Code: `ask`, the permission question, and that the project stays unchanged. Tested only with the fake agent of the tests: race, cross-tests, review and team. Codex has not finished a task yet. Use a test project first. Open problems are in [PROGRESS.md](PROGRESS.md).

## Before you start

1. Use Linux. Install git, Node.js 22 or newer, and Rust 1.88 or newer.
2. Install and sign in to each agent with its own official command.
3. Install twinpatch from this folder: `cargo install --locked --path .`
4. Go to a git project that has a commit and no uncommitted changes.

## Interactive session

```bash
twinpatch
```

Without a command in a real terminal, twinpatch opens one prompt box and stays open until you quit. Without a real terminal, twinpatch prints the help text.

- Type a task and press `Enter` to see a summary first. `Enter` never starts a race. Only `r` on the summary starts it (after 0.3 seconds).
- A paste only puts text into the prompt box. It never starts anything.
- Press `Up` and `Down` to bring back old tasks from this session. Old tasks stay in memory only, unless `[history] save_prompt = true` is set.
- Type `/` to open the command list: `demo`, `ask`, `stats`, `agents`, `setup`, `help`, and `quit`. The list filters as you type, and `Tab` completes a command.
- Press `@` (when the box is empty) or run `/agents` to pick two agents for this session. `twinpatch.toml` does not change.
- Run `/ask` (or `/ask <prompt>`) to ask one agent in a temporary copy. Like a race, it shows a summary and waits for `r`.
- Run `/setup` to see the computer checks and your `twinpatch.toml` (or write a suggested one when none exists).
- If a git project has no `twinpatch.toml`, twinpatch opens a first-start screen that shows a suggested file (`w` to write it, `e` for the full file) and offers the demo (`d`).
- After a race or ask finishes, you return to the prompt box with one line about the result. Press `Ctrl+C` or run `/quit` to leave.

## Try the demo

```bash
twinpatch demo
twinpatch demo --plain    # text only, no screen
```

The demo is a full race with two fake agents. It takes about 30 seconds. You answer one permission question, and you see one cross-test that fails. It needs no sign-in, no Node.js and no network, and it uses no credits. You can start it in any folder. It works in its own temporary folder, which is deleted at the end. Your projects and your statistics do not change.

## Set up (v0.1)

```bash
twinpatch init      # makes twinpatch.toml
twinpatch doctor    # checks git, Node.js and each agent
```

```toml
# twinpatch.toml
[project]
setup = "npm ci"            # runs once in each worktree
check = "npm test"          # decides pass or fail
check_timeout_minutes = 10

[race]
agents = ["claude", "codex"]
timeout_minutes = 30

[screen]
motion = true               # false: no spinner and no finish reveal. The clock still counts.
twins = true                # false: hide the two ASCII characters. The text stays the same.

[agents.claude]
command = "npx --yes @agentclientprotocol/claude-agent-acp@0.120.1"

[agents.codex]
command = "npx --yes @agentclientprotocol/codex-acp@2.18.0"
```

Never put an API key or token in this file. A race ignores a new, untracked `twinpatch.toml` in the project root, and nothing else. A tracked file with uncommitted changes still blocks a race. If an agent also creates a `twinpatch.toml`, twinpatch does not replace your file and shows a clear message.

If the environment variable `NO_COLOR` is set to a non-empty value, twinpatch uses no colors on any screen.

twinpatch runs the commands in this file. In a project from someone else, read the file first.

`timeout_minutes` also counts the time in which an agent waits for your answer.

`setup` and `check` cannot leave a server running. When such a command ends, twinpatch stops everything that it started. If your tests need a server, start it inside `check`.

### Fast setup

If the setup is slow, name the folders with your installed packages:

```toml
[project]
setup = "npm ci"
copy = ["node_modules"]     # "web/node_modules" works too
```

Then twinpatch copies these folders from your project into each worktree, and the setup does not run. A copy is fast, because the disk shares the data until someone changes it ("copy-on-write"). An agent that changes a copy never changes your real files. twinpatch makes no hard links and no links to your folders.

The normal setup runs if:

- your disk has no copy-on-write. Btrfs has it, and XFS often has it. Ext4 and macOS do not work here. Your project and `~/.cache` must be on the same disk.
- a folder is missing, is a link, is already in the worktree, or has a link that leads out of the project
- a cross-test or a team task starts from code with a changed dependency file or lock file

If you use `copy`, keep your installed packages up to date. twinpatch does not check this. If the setup does more than install packages, for example make a database, do not use `copy`.

### A port for each worktree

Each worktree has its own free port in the variable `PORT`. Your setup, your check and the agent get the same number. Use it in your tests, so that two servers do not use the same port. Example: `check = "npm test -- --port $PORT"`.

## Try one agent (v0.1)

```bash
twinpatch ask claude "What does this project do?"
```

The agent works in a temporary copy. twinpatch shows its changes, but never applies them.

If an agent says "Invalid API key", check the variable `ANTHROPIC_API_KEY` (Claude) or `OPENAI_API_KEY` (Codex) in your terminal. twinpatch never reads these variables. It hides a key if an agent writes one in its answer or in an error.

## Run a race (v0.1)

```bash
twinpatch race "Add pagination to GET /orders"
twinpatch race --plain "Add pagination to GET /orders"    # text only, no screen
twinpatch race --no-cross "Add pagination to GET /orders" # without cross-tests
```

Before the question "Start the race?", twinpatch shows how often each agent won in this project, for example `claude won 3 of 5, codex won 1 of 5`. Below 10 races it says that this is only a hint. A race without a chosen result counts as a race, but nobody won it. twinpatch never skips a race and never picks an agent because of these numbers.

Example of the result. The numbers are invented:

```text
              claude          codex
Tests         pass            fail (2)
Time          4m 10s          3m 02s
Files         3               5
Lines         +84 -12         +141 -30
Cost          $0.42           not reported

[1] show claude diff   [2] show codex diff   [a] apply one   [q] keep none
```

Above the menu, twinpatch shows only what is different. Example, with invented results:

```text
What is different
codex fails a test that claude wrote: orders > rejects limit 0.
Look at both diffs and decide who is right.

Tests           claude pass, codex pass
Cross-tests     claude tests on codex: fail (1), orders > rejects limit 0
Only claude     src/orders/page.ts, tests/page.test.ts
Only codex      package-lock.json, src/orders/orders.ts
Risk of claude  new dependency: zod (package.json)
Risk of codex   deleted test file: tests/old.test.ts
                lock file: package-lock.json
```

- The first sentence is there only if a cross-test failed. The test can be wrong too, so read it before you decide.
- "Only claude" are the files that only claude changed. A long list is cut. The diff has all files.
- A risk is a place to look at, not a mistake. twinpatch knows: new dependency, changed dependency file, deleted test file, fewer tests, skipped test, CI, lock file, config, and a very large diff (1000 lines or more).
- The risks are a guess from file names and changed lines. "No risk was found" is not a promise.
- You see a full diff only if you ask for it.

After you apply a result, the last page shows what changed. Nothing is committed. Read the changes with `git diff`. Then commit them yourself, for example with `git commit -a`. A `git commit` without `-a` has nothing to commit, because twinpatch does not stage the changes.

To put it away instead, use `git add -A` and then `git stash`. Without `git add -A`, git refuses to stash the new files.

## Cross-tests

When both agents are finished, twinpatch runs the new tests of each agent on the code of the other one. A failure shows where the two results behave differently. Example, with invented results:

```text
Cross-tests              Result           First failing test
claude tests on claude   pass             -
claude tests on codex    fail (1)         orders > rejects limit 0
codex tests on claude    not comparable   codex added no test files
codex tests on codex     not comparable   codex added no test files
A failure is a question for you, not a verdict. The tests can be wrong or too strict.
```

- twinpatch never picks a winner. A test from an AI can be wrong.
- "claude tests on codex" means: the full result of codex, with the test files that claude added or changed on top. If both have the same file, the file of claude wins.
- Cross-tests use no credits, but they can run your setup and check up to two more times. Turn them off with `--no-cross`.
- "Not comparable" always has a reason. For example, an agent added no test files, or the code already fails its own check.
- "pass (not confirmed)" means: the check passed, but its output does not name a copied test file. Maybe your check did not run it. For example, `go test ./...` never names its files.
- "May be a different name, not a different behaviour" is a hint. The output looks like a missing name, a missing import or a compile error. The result is still "fail".

**Limits:**

- twinpatch finds test files by their path: a folder `test`, `tests`, `__tests__` or `testdata`, or a name like `orders.test.ts`, `orders.spec.ts`, `test_orders.py`, `tests.py`, `orders_test.go`, `order_spec.rb` or `OrderTest.java`.
- **Rust tests inside `src/*.rs` cannot be used.** They are in the same file as the code. You see "tests are inside code files". Rust tests in the folder `tests/` work.
- The first failing test is a guess from the output of your check. twinpatch knows cargo, pytest, go, jest, vitest, mocha and node. For other programs you see the first line with an error.

If a cross-test failed and you apply a result, twinpatch asks if the cross-tests changed your choice. `twinpatch stats` shows the total.

## Terminal screen (v0.2 and interactive session)

Above the two agent panels, each agent has a one-line lane with its ASCII twin, name, state, current action, clock, and count of changed files. Each agent keeps its own color and bracket shape (`[o_o]` or `(o_o)`) on every screen, and every state also appears in text. The active panel has a `>` sign and a heavy border.

When both agents finish, a finish view opens below the lanes. Own checks and cross-tests appear one by one in less than 2 seconds, followed by what is different. Any key skips the reveal and does nothing else.

The last line of the screen shows at most five keys. `?` shows all of them.

| Key | Action |
|---|---|
| `Tab` | Go to the other agent |
| `y` / `n` | Allow or reject a permission question |
| `c` | Compare: show only what is different |
| `d` | Show the diff |
| `t` | Show the cross-tests |
| `a` | Apply this result, when no agent is working any more. This also stops the cross-tests |
| `x` | Stop this agent |
| `?` | Show all keys |
| `Esc` | Close a page, or switch between the finish view and the logs |
| `q` | Quit and clean up. Press it twice in a race, because it deletes results that you did not apply |

## Review mode (v0.5)

```bash
twinpatch review "Add pagination to GET /orders"
```

1. The first agent in `agents` of `[race]` does the task. The second one reviews it.
2. The reviewer gets the task, the changes and the result of your check. It writes what it found. It can also repair problems directly, in its own worktree.
3. You see two versions with their test results. Version 1 is the work of the writer. Version 2, for example `claude+codex`, also has the changes of the reviewer.
4. `1` and `2` show the full diff of a version. `s` shows only what the reviewer changed. `a` applies one version, not committed. `q` keeps none.

If the reviewer changes nothing or fails, you can still apply version 1. To change who writes, change the order of `agents`.

Review mode uses credits of both agents, one after the other. It always uses plain text, and `twinpatch stats` does not count it.

## See which agent wins (v0.3)

```bash
twinpatch stats
twinpatch stats --project
```

With fewer than 10 races, the result is only a hint.

twinpatch saves names and numbers of each race on your computer, and the path of the project folder, in `~/.local/share/twinpatch/history.jsonl`. Of the cross-tests it saves only the four results (pass, pass (not confirmed), fail or not comparable) and your answer. It saves your prompt and the code only if you want that:

```toml
[history]
save_prompt = true
save_code = true
```

## Team mode (v0.4)

```toml
[roles.planner]
agent = "claude"
model = "<strong model>"

[roles.worker]
agent = "claude"
model = "<cheaper model>"

[roles.reviewer]            # optional. Without it, the planner also reviews.
agent = "codex"
```

If you leave out `model`, the agent uses its default model. If the name is wrong, twinpatch shows the models that the agent has.

```bash
twinpatch team "Build the orders page with filters and export"
```

1. The planner reads the project and makes a task list.
2. You see the list with all check commands. You can run it, edit it in your text editor (`$EDITOR`), or stop. No task runs until you approve it.
3. Up to three workers work at the same time. If a check fails, the worker gets one more try. After that, twinpatch asks you.
4. twinpatch runs the check of your project on the whole result, and the reviewer reads it.
5. You see the result as one diff. Apply it or keep none.

The planner and the reviewer must only read. twinpatch answers all their permission questions with "no" and throws away what they change in their worktree. But a worktree is not a sandbox: if your own settings allow something, the agent does not ask. A check from the planner does not run in a shell, so it is one program with simple arguments, for example `npm test -- orders`.

## Clean up

```bash
twinpatch clean     # removes old worktrees and stops lost processes
```

## When to use which mode

| Task | Use |
|---|---|
| Small fix | One agent, without twinpatch |
| Important or unclear task | `race` |
| One agent writes, and you want a second opinion | `review` |
| Large goal with separate parts | `team` |

A race uses about double the credits, because two agents do the same work.
