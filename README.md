# twinpatch

twinpatch is not a coding agent. It runs the coding agents you already have.

twinpatch gives one coding task to Claude Code and Codex, and you compare the results and keep one.

twinpatch is a terminal app. It runs on your computer, inside your project folder. There is no account, server or desktop app. You only need your own sign-in for each agent.

A race has four steps for you:

1. **Type the task:** `twinpatch race "Add pagination to GET /orders"`. You see which commands will run, and you type `y` to start.
2. **Watch both agents work,** side by side. Each one has its own copy of your project. You answer their permission questions.
3. **Compare the results:** tests, cross-tests, time, changed files and the full diffs.
4. **Pick one.** Press `a` to apply it, or `q` twice to keep none. twinpatch does not commit it.

## Status

This is an early version (0.5.0). There is no release, so you install it from source. Use a test project first.

- **Tested with real Claude Code:** `ask`, the permission question, and that the project stays unchanged.
- **Tested only with a fake agent:** race, cross-tests, review and team. The fake agent is a small test program without AI.
- **Codex has not finished a task yet.** The ChatGPT account of the author could not use the default Codex model.

## Example

The task was "Add limit and offset to orders()". This is real output of `twinpatch race --plain`, shortened. The two agents are fake: they write fixed files, so the time is zero and there is no cost.

```text
          fake-a              fake-b
Tests     pass                pass
Time      0m 00s              0m 00s
Files     2                   2
Lines     +8 -1               +6 -1
Cost      not reported        not reported

Cross-tests              Result                 First failing test
fake-a tests on fake-a   pass                   -
fake-a tests on fake-b   fail (1)               rejects limit 0
fake-b tests on fake-a   pass                   -
fake-b tests on fake-b   pass                   -
A failure is a question for you, not a verdict. The tests can be wrong or too strict.

[1] show fake-a diff   [2] show fake-b diff   [a] apply one   [q] keep none
```

Both results pass their own tests. Only the cross-test shows that `fake-b` accepts `limit: 0`. Now you know what to look at before you pick one.

## Why

You pay for two agents, and for each task you guess which one is better. A race shows you both results for the same task.

Cross-testing is the special part:

1. Each agent writes code, and often new tests for it.
2. twinpatch runs the new tests of each agent on the code of the other one.
3. A failure shows where the two results behave differently. You decide who is right.

## Install

You need:

- Linux. Nobody tested macOS. Windows does not work.
- git, and Rust 1.88 or newer
- Node.js 22 or newer, because `npx` downloads and starts the connection to each agent
- Claude Code and Codex, each signed in with its own official command

```bash
git clone https://github.com/Shivanshu49/twinpatch.git
cd twinpatch
cargo install --locked --path .
```

## Quick start

`twinpatch demo` shows a full race with two fake agents. It needs no sign-in and uses no credits. It works in a temporary folder, and deletes it at the end.

To open the interactive session inside a git project, run `twinpatch` with no arguments:

```bash
twinpatch
```

If the project has no `twinpatch.toml`, twinpatch suggests one, checks your computer, and offers the demo. You type a task, review the summary, and press `r` to start a race. You can also run `/demo`, `/ask`, `/stats`, `/agents`, `/setup`, `/help`, and `/quit` inside the session.

All subcommands also work directly from your shell or scripts:

```bash
twinpatch init      # makes twinpatch.toml. Open it and set `setup` and `check`
twinpatch race "Add pagination to GET /orders"
```

A race ignores a new, untracked `twinpatch.toml` in the project root. `check` is the command that decides pass or fail, for example `npm test`. After you apply a result, read it with `git diff` and commit it yourself, for example with `git commit -a`.

If something does not work, run `twinpatch doctor`. To try one agent first, use `twinpatch ask claude "What does this project do?"`.

## Commands

| Command | What it does |
|---|---|
| `twinpatch` | Opens the interactive session in a terminal, or prints help without a terminal |
| `twinpatch demo` | Shows a race with two fake agents, without a sign-in and without credits |
| `twinpatch init` | Makes the settings file `twinpatch.toml` |
| `twinpatch doctor` | Looks for git, Node.js and the start command of each agent. It cannot see if you are signed in |
| `twinpatch ask <agent> "<prompt>"` | Sends one prompt to one agent. Shows its changes, but never applies them |
| `twinpatch race "<task>"` | Two agents do the same task. You pick a result. Options: `--plain` (no full screen), `--no-cross` (no cross-tests) |
| `twinpatch review "<task>"` | One agent writes, the other one reviews and can repair. You pick the version |
| `twinpatch team "<goal>"` | A planner makes a task list, you approve it, and workers do the tasks. Needs [roles](USAGE.md#team-mode-v04) in `twinpatch.toml` |
| `twinpatch stats` | Shows how often each agent won. `--project` counts only this project |
| `twinpatch clean` | Removes worktrees and stops processes that a crash left behind |

## Safety

What twinpatch does:

- Each agent starts in its own git worktree, a second copy of your project.
- twinpatch changes your files only after you pick a result. It never commits to your branch, and it never pushes.
- It shows you the permission questions of the agents, and it never says "yes" for you. In team mode, the planner and the reviewer always get a "no".
- When it stops, it also stops the agents.

What it does not protect:

- **A worktree is not a sandbox.** An agent runs with your rights. It can reach other files on your computer and the network.
- **Your own "allow" rules can skip the permission question.** If your Claude or Codex settings allow something, the agent does not ask, and twinpatch cannot see that.
- A program that an agent moves into its own session can stay open after twinpatch stops.
- **`setup` and `check` run on your computer,** without a sandbox. `check` also runs code that an agent wrote.
- In a project from someone else, read `twinpatch.toml` first. twinpatch runs the commands in it.

## Sign-in and cost

- Each agent uses its own official sign-in. twinpatch never reads, saves or sends a login, token or API key.
- A race uses about double the credits, because two agents do the same work. Cross-tests use no credits.
- twinpatch shows a cost only if the agent reports one. If not, you see "not reported".
- We cannot promise that you may use a plan login (Claude Pro, ChatGPT Plus and so on) with a tool like this. Read the terms first: [Anthropic](https://code.claude.com/docs/en/legal-and-compliance), [OpenAI](https://openai.com/policies/) and [Codex with a ChatGPT plan](https://help.openai.com/en/articles/11369540).

## Limits

- A race always has two agents. Only Claude Code and Codex are set up.
- Cross-tests need a `check` command and new or changed test files. Rust tests inside `src/*.rs` do not count.
- twinpatch finds test files, failing tests and risks by simple rules. It can be wrong.
- `review` and `team` have only plain text, no full screen.

## Similar tools

The first three already run one task on several agents or models. We read their pages in December 2026, but did not test the tools.

- [Claudexor](https://github.com/razzant/claudexor): use it if AI reviewers must help to pick the winner, or if you want spending limits, more agents or a macOS app.
- [Cursor's `/best-of-n`](https://docs.grok.com/build/agents-window/configuration/worktrees): use it if you already work in Cursor, which is now called Grok Build. It runs one task on several models, and you pick the winner.
- [Pragma](https://github.com/pragma-sh/pragma): use it if you want a desktop app that shows several attempts at one prompt side by side.
- [multi-agent-workbench](https://github.com/ruhul0/multi-agent-workbench): use it to split a big plan between agents, with cost limits and a web dashboard. It turns the permission questions of the agents off.

What is different here: twinpatch runs each agent's new tests on the other agent's code. We did not find this on their pages.

## More

- [USAGE.md](USAGE.md): all settings, keys and details
- [docs/HOW-IT-WORKS.md](docs/HOW-IT-WORKS.md): how a race and team mode work inside
- [docs/RESEARCH.md](docs/RESEARCH.md): sources about similar tools and login rules
- [PROGRESS.md](PROGRESS.md): real test results, decisions and open problems
- License: [MIT](LICENSE)
