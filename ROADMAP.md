# Roadmap

---

## Step 0. Test the idea (3 to 4 hours, no code)

1. Pick three real tasks from your own projects.
2. Do them with `multi-agent-workbench` or Claude Squad. Read its safety notes first, because multi-agent-workbench starts agents with permission questions turned off. Use a test project.
3. For each task, write down what was annoying, and whether you wanted to compare two results.

**Go** if you can name two problems that the existing tools do not solve.
**Stop** if one tool is good enough. Use it and contribute to it.

## Step 1. Learn basic Rust (about 10 hours)

1. Read chapters 1 to 9 of The Rust Programming Language: https://doc.rust-lang.org/book/
2. Do the matching Rustlings exercises.
3. Write a small program that runs `git status` and prints the result.

**Done when** you can explain ownership, `Result` and `?` in your own words.

## Step 2. Talk to one agent

Do this first, without your own code:

```bash
git clone https://github.com/agentclientprotocol/rust-sdk
cd rust-sdk
cargo run -p agent-client-protocol --example yolo_one_shot_client --features process -- \
  --command "npx @agentclientprotocol/claude-agent-acp" "What is 2+2?"
```

This example approves every permission request. Use it only with a harmless question.

**Prompt for your agent:**

```text
Read AGENTS.md and PLAN.md. Work only on Step 2 of ROADMAP.md.
Create the Rust project. Add `twinpatch ask <agent> "<prompt>"`, which starts one ACP agent, sends the prompt and prints the answer.
Write a small fake ACP agent for the tests first. Print permission requests and ask me y or n.
Tell me your plan and wait for me before you write code.
```

**Done when** `ask` works with the fake agent and with Claude Code, and Ctrl+C leaves no agent process open.

## Step 3. Worktree, diff and check

```text
Work only on Step 3 of ROADMAP.md.
Add workspace.rs and check.rs as described in PLAN.md section 7: create a worktree, run setup, run one agent in it, collect the diff with new files, run the check, then clean up.
Refuse to start if the project has uncommitted changes. Test with temporary git repos.
Tell me your plan and wait for me before you write code.
```

**Done when** one agent changes files only in its worktree, and your own folder stays clean.

## Step 4. Race (v0.1)

First read OpenAI's current terms for Codex.

```text
Work only on Step 4 of ROADMAP.md.
Add `twinpatch init`, `doctor`, `race` and `clean` as shown in USAGE.md, with plain text output.
Run both agents at the same time. If one fails, the other must continue.
Apply the chosen diff without a commit. Handle an apply conflict with a clear message.
Tell me your plan and wait for me before you write code.
```

**Done when** you finish three real tasks with `race`.

## Step 5. Terminal screen (v0.2)

```text
Work only on Step 5 of ROADMAP.md.
Add a ratatui screen with two agent panels, permission questions, diff view, apply and cancel. Use the keys in USAGE.md.
The screen must restore the terminal after a crash and work at 80x24.
Tell me your plan and wait for me before you write code.
```

**Done when** you prefer the screen to the plain output.

## Step 6. History and cost (v0.3)

```text
Work only on Step 6 of ROADMAP.md.
Save each race to a JSON Lines file. Do not save the full prompt or code unless I turn that on.
Read cost from ACP usage updates. Show "not reported" when it is missing. Add `twinpatch stats`.
Tell me your plan and wait for me before you write code.
```

**Checkpoint:** look at PLAN.md section 11. If racing does not change your choices, stop here and think again.

## Step 7. Team mode (v0.4)

Build it in this order: planner, approval screen, workers one at a time, workers in parallel, reviewer.

```text
Work only on Step 7 of ROADMAP.md, first part: the planner and the approval screen.
Follow PLAN.md section 8. Validate the JSON, reject cycles and unknown fields, and run nothing before I approve.
Tell me your plan and wait for me before you write code.
```

**Done when** team mode finishes one real goal, and you compared its time and cost with one agent on the same goal.

## Step 7b. Cross-tests in a race

The owner added this step on 27 December 2026.

1. After a race, run the new tests of each agent on the code of the other one, in a temporary worktree.
2. Show four results and the first failing test of each. Never pick a winner.
3. Say "not comparable", with the reason, if a comparison is not possible.

**Done when** three real races had cross-tests, and you know if they changed your choice (`twinpatch stats`).

## Step 7c. Guided mode

The owner added this step on 27 December 2026. It is for people who use twinpatch for the first time. Build one part at a time:

1. `twinpatch demo`: a full race with two built-in fake agents in a temporary project. It has one permission question and one cross-test failure. Say "DEMO" on every screen, and delete the folder at the end.
2. Home menu: `twinpatch` without arguments offers the demo, a race and the statistics. Without a real terminal, it prints the help text. All current commands stay the same.
3. Guided race: check the computer, suggest `twinpatch.toml`, ask for the task, show what will run, start.

Later: "Fix my setup", "Ask one agent" and the mouse.

Rules for all parts:

- Every screen works at 80x24, shows at most five keys at the bottom, and has `?` for help. Never use only a color to show something.
- Show a suggested file before you write it. Never run a suggested command before the user accepts it.
- Only `src/demo.rs` can use ACP besides `src/agent.rs`, and only for the two stories of the demo.
- In part 3, a race ignores a new, untracked `twinpatch.toml` in the project root, and nothing else. A changed, tracked one still blocks the race. If an agent also makes a `twinpatch.toml`, do not replace the file of the user. Show a clear message.

**Done when** a person who never saw twinpatch finishes the demo and one real race without help.

## Step 8. Release

1. Read the rules of each vendor again. Ask Anthropic about your use (PLAN.md section 9).
2. Check that the name is still free. Pick a licence, for example MIT or Apache-2.0.
3. Remove all "does not work yet" notes from USAGE.md, and test each command.
4. Record a one-minute demo of a real race.
5. Publish on GitHub and crates.io. Ask five developers to try it.
