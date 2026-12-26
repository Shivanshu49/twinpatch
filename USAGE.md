# How to use twinpatch

> These commands work with the fake agent of the tests. **Nobody tried them with a real agent yet.** Use a test project first. Open problems are in [PROGRESS.md](PROGRESS.md).

## Before you start

1. Install git, Node.js and Rust 1.88 or newer.
2. Install and sign in to each agent with its own official command.
3. Install twinpatch from this folder: `cargo install --path .`
4. Go to a git project with no uncommitted changes.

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

[agents.claude]
command = "npx --yes @agentclientprotocol/claude-agent-acp@0.120.1"

[agents.codex]
command = "npx --yes @agentclientprotocol/codex-acp@2.18.0"
```

Never put an API key or token in this file. Commit the file before you start a race.

twinpatch runs the commands in this file. In a project from someone else, read the file first.

`timeout_minutes` also counts the time in which an agent waits for your answer.

## Try one agent (v0.1)

```bash
twinpatch ask claude "What does this project do?"
```

The agent works in a temporary copy. twinpatch shows its changes, but never applies them.

## Run a race (v0.1)

```bash
twinpatch race "Add pagination to GET /orders"
twinpatch race --plain "Add pagination to GET /orders"    # text only, no screen
```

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

After you apply a result, read it with `git diff`. Then commit it yourself.

To put it away instead, use `git add -A` and then `git stash`. Without `git add -A`, git refuses to stash the new files.

## Terminal screen (v0.2)

| Key | Action |
|---|---|
| `Tab` | Go to the other agent |
| `y` / `n` | Allow or reject a permission question |
| `d` | Show the diff |
| `a` | Apply this result, when no agent is working any more |
| `x` | Stop this agent |
| `q` | Quit and clean up. Press it twice, because it deletes the results |

## See which agent wins (v0.3)

```bash
twinpatch stats
twinpatch stats --project
```

With fewer than 10 races, the result is only a hint.

twinpatch saves names and numbers of each race on your computer, in `~/.local/share/twinpatch/history.jsonl`. It saves your prompt and the code only if you want that:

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

The planner and the reviewer cannot change your project. A check from the planner does not run in a shell, so it is one program with simple arguments, for example `npm test -- orders`.

## Clean up

```bash
twinpatch clean     # removes old worktrees and stops lost processes
```

## When to use which mode

| Task | Use |
|---|---|
| Small fix | One agent, without twinpatch |
| Important or unclear task | `race` |
| Large goal with separate parts | `team` |

A race uses about double the credits, because two agents do the same work.
