# How to use twinpatch

> This is the design for the finished tool. **These commands do not work yet.** Each section shows the version that adds it.

## Before you start

1. Install git and Node.js.
2. Install and sign in to each agent with its own official command.
3. Go to a git project with no uncommitted changes.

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
command = "npx @agentclientprotocol/claude-agent-acp@0.120.1"

[agents.codex]
command = "npx @agentclientprotocol/codex-acp@2.18.0"
```

Never put an API key or token in this file.

## Run a race (v0.1)

```bash
twinpatch race "Add pagination to GET /orders"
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

## Terminal screen (v0.2)

| Key | Action |
|---|---|
| `Tab` | Go to the other agent |
| `y` / `n` | Allow or reject a permission question |
| `d` | Show the diff |
| `a` | Apply this result |
| `x` | Stop this agent |
| `q` | Quit and clean up |

## See which agent wins (v0.3)

```bash
twinpatch stats
twinpatch stats --project
```

With fewer than 10 races, the result is only a hint.

## Team mode (v0.4)

```toml
[roles.planner]
agent = "claude"
model = "<strong model>"

[roles.worker]
agent = "claude"
model = "<cheaper model>"
```

```bash
twinpatch team "Build the orders page with filters and export"
```

twinpatch shows the task list first. Nothing runs until you approve it.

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
