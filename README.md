# twinpatch

Give one coding task to two AI agents. Compare the results. Keep the better one.

> **Status: v0.5, tested only with a fake agent.** No real agent ran yet, and there is no release. [PROGRESS.md](PROGRESS.md) lists what is open. `twinpatch` is a working name.

![How twinpatch works](docs/how-it-works.png)

## The problem

Many developers pay for more than one coding agent, such as Claude Code, Codex and Antigravity. Each agent has its own terminal, commands and settings. When you have a task, you guess which agent will do it best, and you cannot check the guess.

## What twinpatch does

1. You type one task.
2. Two agents work on it at the same time, each in its own git worktree.
3. twinpatch runs your tests on both results.
4. You see both diffs with test result, time and reported cost.
5. You pick one. twinpatch puts it in your branch, not committed.

**Review mode** lets one agent write and another one review and repair it. You pick the version.

**Team mode** lets a strong model plan a big goal and cheaper agents do the small tasks in parallel.

## Rules that do not change

- **Your logins stay with the agents.** twinpatch starts the official agents. It never reads, saves or sends a login or token.
- **You decide.** twinpatch never commits, pushes or merges by itself.
- **Honest numbers.** If an agent does not report its cost, twinpatch shows "not reported". It does not guess.
- **Light.** One Rust binary for twinpatch itself. The agents still use their own memory.

## Files in this folder

| File | What it is for |
|---|---|
| [PLAN.md](PLAN.md) | What to build, and how |
| [ROADMAP.md](ROADMAP.md) | Steps, dates and the prompt for each step |
| [PROGRESS.md](PROGRESS.md) | What is done, decisions and open problems |
| [USAGE.md](USAGE.md) | How to use the tool |
| [REAL-TEST.md](REAL-TEST.md) | Ten commands to test it with real Claude and Codex |
| [AGENTS.md](AGENTS.md) | Rules for the coding agent that builds this |
| [docs/HOW-IT-WORKS.md](docs/HOW-IT-WORKS.md) | The diagram, explained |
| [docs/RESEARCH.md](docs/RESEARCH.md) | Similar tools, login rules and sources |

To try it, read [USAGE.md](USAGE.md).
