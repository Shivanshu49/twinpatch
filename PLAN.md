# Plan

Facts were checked on 26 December 2026. Sources are in [docs/RESEARCH.md](docs/RESEARCH.md).

## 1. Goal

A small terminal app in Rust that runs the same task on two coding agents and helps you keep the better result.

**First user:** you. The tool is a success if you use it for your own work every week.

## 2. Is there room for this?

Similar tools already exist, and some are close to this idea:

- **multi-agent-workbench** already has a planner, workers from different vendors, cost limits, tests and merging.
- **Claude Squad** is a terminal app that runs agents in worktrees.
- **Pragma** and **Claudexor** already run one task on several agents.
- **Agent Router** is a Rust tool that picks a model for each phase and reports cost.

So "many agents in one place" and "strong model plans, cheap models work" are not new. The possible gap is a combination:

1. **Compare first.** The main screen is two results side by side with test results, not a list of terminals.
2. **Your own win history.** After 20 tasks you know which agent wins on your code.
3. **ACP and permission questions.** You see each question, instead of agents that run with permissions turned off.
4. **One small binary.** No Electron, tmux or browser dashboard.

This is a guess until you test it. Step 0 in the roadmap tests it before you write code.

**Stop rule:** if an existing tool does what you want after three real tasks, use it. Then add the missing part there. That is also good open source work.

## 3. Scope

| Version | Contains |
|---|---|
| **v0.1** | `race` with two agents, worktrees, check command, diffs, apply. Plain text output |
| **v0.2** | Terminal screen (TUI), permission questions, cancel |
| **v0.3** | History and win rate, reported cost |
| **v0.4** | Team mode: planner, workers, reviewer |

**Not in scope:** a code editor, a desktop app, cloud runs, accounts, your own AI loop, a login screen, sharing one subscription between people.

## 4. Technology

| Part | Choice | Reason |
|---|---|---|
| Language | Rust, 2024 edition, 1.88 or later | Small binary. 1.88 is the minimum for the ACP crate |
| Agent connection | `agent-client-protocol` 5.x, feature `process` | Official ACP crate |
| Async | `tokio` | Used by the ACP examples |
| Screen | `ratatui` 0.30 and `crossterm` | Common choice for Rust terminal apps |
| Commands | `clap` 4 | Standard |
| Git | Call the `git` program | Simple, and easy to debug |
| Settings | `serde` and `toml` | Simple file |
| History | JSON Lines file | No database until you need one |

Run `cargo add` to get current versions. Commit `Cargo.lock`.

**Proof that the base works:** the official example `yolo_one_shot_client` was built and started an example agent with SDK 5.10.0. It was not tested with a real agent. That is Step 2.

## 5. Agents

| Agent | Start command | When |
|---|---|---|
| Fake agent | A small test program in this repo | Step 2. Free, and used by all tests |
| Claude Code | `npx @agentclientprotocol/claude-agent-acp` | Step 2 |
| Codex | `npx @agentclientprotocol/codex-acp` | Step 4 |
| Antigravity | `agy acp` | After v0.2, see section 9 |

Claude Code and Codex need Node.js because their adapters are npm packages. Pin the adapter version in the settings.

## 6. Structure

```text
src/
  main.rs        commands
  config.rs      reads twinpatch.toml
  agent.rs       starts an agent, sends the prompt, receives events (ACP)
  workspace.rs   git worktrees, diffs, apply, cleanup
  check.rs       runs your check command with a time limit
  race.rs        runs the full race
  cross.rs       runs the tests of each agent on the code of the other one
  copy.rs        checks if a folder with dependencies can be copied into a worktree
  decide.rs      finds what is different between the results, and what could be a risk
  review.rs      one agent writes, another one reviews (from v0.5)
  team.rs        runs a planner, workers and a reviewer (from v0.4)
  store.rs       saves history
  demo.rs        a race with two built-in fake agents in a temporary project
  process.rs     starts programs so that none stays open after a crash
  ui/            plain text output, and terminal screens (from v0.2)
examples/
  fake_agent.rs  test agent that speaks ACP (Cargo runs every file in tests/ as a test)
tests/
  race.rs        full test with two fake agents
  cross.rs       full test of the cross-tests with fake agents
  setup.rs       test of the fast setup and the ports
  decision.rs    test of the decision screen in plain text
  review.rs      full test of review mode with fake agents
  demo.rs        full test of the demo in plain text
  team.rs        full test of team mode with fake agents
```

`agent.rs` sends events: text, tool call, permission question, usage, finished, failed. `race.rs` and `ui/` use only these events. They do not know which vendor is behind an agent.

## 7. How a race runs

1. Check that the folder is a git project. Stop if there are uncommitted changes.
2. Save the current commit ID as the base.
3. Make a run ID, for example `r-20270204-a1`.
4. Make worktrees in `~/.cache/twinpatch/<run>/<agent>`, on branches `twinpatch/<run>/<agent>`.
5. Run the setup command in each worktree, for example `npm ci`. A new worktree has no `node_modules`.
6. Start both agents with the same prompt.
7. When an agent stops, collect the diff against the base, including new files.
8. Run the check command. Save pass or fail, the exit code and the last 200 lines.
9. Show the comparison. Then run the cross-tests and show them too.
10. Apply the chosen diff with `git apply --3way`. Do not commit.
11. Remove the worktrees and branches. Keep the history.

## 8. Team mode data

The planner must return this JSON. twinpatch rejects anything else.

```json
{
  "goal": "Add pagination to orders",
  "tasks": [
    {
      "id": "T1",
      "title": "Add limit and cursor to the orders query",
      "files": ["src/orders/orders.service.ts"],
      "depends_on": [],
      "check": "npm test -- orders",
      "role": "worker"
    }
  ]
}
```

- Two tasks that name the same file run one after the other.
- `check` comes from an AI. Show it to the user, and never run it before the user approves the list.
- `role` maps to an agent and model in the settings.
- Set a maximum number of tasks (8) and retries (1), so that a run cannot use your full plan limit.

A strong planner can also cost more than it saves on a small task. Measure this before you claim any savings.

## 9. Login and vendor rules

1. twinpatch never opens a login page, and never reads files such as `~/.claude` or `~/.codex`.
2. If an agent is not signed in, show the official command and stop.
3. Do not change the official programs.
4. Do not advertise "use your subscription in twinpatch".

**Claude:** Anthropic does not permit other developers to offer Claude login or to send requests with a user's plan credentials. Its docs tell developers of products to use API keys. Its help page also says that the Agent SDK and third-party apps still use plan limits for now. These two texts do not settle your case. Personal use is the lower risk. **Before a public release, ask Anthropic** and support API key login as well.

**Antigravity:** the terms read in December 2026 permit the unmodified program through ACP and headless mode. They forbid use of its tokens in other software and use as a raw model proxy. One user reported a suspension while using ACP with a custom system prompt. So add it late, keep it optional, and send no custom system prompt.

**Codex:** read OpenAI's current terms before Step 4. They were not checked for this plan.

This is not legal advice. Rules change often, so read them again before each release.

## 10. Risks

| Risk | What to do |
|---|---|
| Existing tools are good enough | Step 0 and the stop rule |
| A vendor changes its rules | Keep agents replaceable. Support API keys |
| A race uses double the credits | Ask before each race. Suggest it only for tasks that matter |
| An agent changes files outside the worktree | Always show permission questions. Never add an "allow all" default |
| Agent processes stay open after a crash | Stop the full process group. Add `twinpatch clean` |
| Cost data is missing | Show "not reported" |
| ACP changes | Pin the version. Keep all ACP code in `agent.rs` |

## 11. How to know that it works

- You used `race` for 20 real tasks.
- In at least 5 of them, you chose a different agent than the one you expected.
- twinpatch itself uses less than 50 MB of memory during a race. This is a target, not a measurement.
- No race ever changed your branch before you picked a result.

If the second line is not true, comparing agents does not help you. Change the idea before you build team mode.
