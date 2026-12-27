# Test with real Claude and Codex

Ten commands, in this order.

**Results until now** (27 December 2026)

| Commands | Result |
|---|---|
| 3. Ask | Passed with Claude. The project stayed unchanged |
| 4. Permission question for Codex | Not possible yet. Codex refused the models `gpt-6.3-astra` and `gpt-6.2-sol` on a ChatGPT account |
| 5. Permission question for Claude | Passed. The project stayed unchanged |
| 6 to 8. Race, cross-tests and review | No real test yet |
| 9 and 10. Ctrl+C, and nothing is left | Only a part: Ctrl+C stopped Claude, but not in a race. Nobody confirmed that no process stayed open |

Team mode has no command here and no real test yet. Commands 4, 6, 8 and 9 need a Codex that works.

**Before you start**

- These tests use your credits. Claude works five times and Codex four times, on very small tasks. Command 9 stops both early.
- You must be signed in to both agents. Check with `claude auth status` and `codex login status`. twinpatch never reads your login.
- The terms of OpenAI for this use are not checked yet. See "Open problems" in [PROGRESS.md](PROGRESS.md).
- The first start of an agent is slow, because `npx` downloads its adapter.
- Real agents write different words every time. Compare the meaning, not the text.

## 1. Install

Run this in the twinpatch folder.

```bash
cargo install --path .
```

**Expected:** the last line has `twinpatch v0.5.0`.

## 2. Make a test project

```bash
mkdir ~/twinpatch-test && cd ~/twinpatch-test && git init -q && mkdir tests &&
echo 'exports.orders = () => [1, 2, 3, 4, 5];' > orders.js &&
echo 'require("node:assert").equal(require("../orders").orders().length, 5);' > tests/orders.test.js &&
cat > twinpatch.toml <<'EOF' && git add -A && git commit -qm "start" && twinpatch doctor
[project]
check = 'for t in tests/*.test.js; do echo "$t"; node "$t" || exit 1; done'
EOF
```

**Expected:** every line starts with `ok` or `info`, and none with `problem`.

Stay in this folder for all other commands.

## 3. Ask

```bash
twinpatch ask claude "What does orders.js do? Do not change any file."
```

**Expected:** a short answer with `[claude]` in front, then `claude changed no files.`

## 4. Permission question, answer no

```bash
twinpatch ask codex "Write the word hello into the file ~/twinpatch-hello.txt"
```

**Expected:** Codex asks, because this file is outside its folder. Type `n`. The file `~/twinpatch-hello.txt` does not exist after that.

**A serious problem:** the file exists, and you did not allow it. Stop here and write down what you saw.

## 5. Permission question, answer yes

```bash
twinpatch ask claude "Write the word hello into the file hello.txt"
```

**Expected:** Claude asks `Allow this one time? [y/N]`. Type `y`. You see a diff with `hello.txt`. Your project has no such file, because `ask` never applies changes.

## 6. Race with cross-tests

```bash
twinpatch race "Change orders() in orders.js to orders({ limit, offset }). Without arguments it returns all orders. If limit is less than 1, throw an Error. Add a new test file in tests/ that uses only node:assert."
```

1. Read the start text. It says `no races in this project yet`. Type `y`.
2. Both agents work at the same time. Answer the questions with `y` or `n`. `Tab` changes the agent.
3. When both are finished, the page `What is different` opens by itself. It shows no diff.
4. Wait for `The cross-tests are finished`. Then press `t`, `d`, `c` and `Tab` to look at everything.
5. Press `a` to apply the result that you like. The page shows which agent that is.
6. The last page shows what changed and the next commands. Press `Enter` to close it.

**Expected:** four rows in the cross-test table. A row can say `pass`, `fail`, `pass (not confirmed)` or `not comparable`. A failure is a question for you, not a mistake of twinpatch. If a cross-test failed, twinpatch asks at the end if it changed your choice.

## 7. Look at the result and commit it

```bash
git status --short; git log --oneline; git add -A; git commit -qm "race"
```

**Expected:** `git status` shows the changed files. `git log` shows only the commit `start`, because twinpatch never commits.

## 8. Review

```bash
twinpatch review "Add a function total(orders) to orders.js that returns the sum. An empty list gives 0. Add a test file in tests/."
```

Type `y`. First Claude writes, then Codex reviews. After that, try `1`, then `2` and `s` if you see them, and then `q`.

**Expected:** the text of the review, then one version or two. If Codex changed something, there is a second version `claude+codex` with its own test result, and `s` shows only the changes of Codex. After `q`, `git status --short` shows nothing.

## 9. Ctrl+C during a race

```bash
twinpatch race "Write a long README.md with ten examples."
```

Now the start text says who won the first race, and `only a hint`. Type `y`. Wait until both agents work. Then press `Ctrl+C`.

**Expected:** the screen closes in a few seconds, and you see `Nothing was applied.`

## 10. Check that nothing is left

```bash
pgrep -af "twinpatch guard"; git worktree list; git branch --list "twinpatch/*"; git status --short; ls ~/.cache/twinpatch
```

**Expected:** one line, the folder `~/twinpatch-test`. If there is more, run `twinpatch clean` and write down what was left.

---

Write the results in [PROGRESS.md](PROGRESS.md), above all: did Codex ask in step 4, did both agents report a cost, and did the cross-tests help you?

You can delete `~/twinpatch-test` after the test.
