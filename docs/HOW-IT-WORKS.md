# How it works

> The file [how-it-works.excalidraw](how-it-works.excalidraw) is an old diagram. It is older than v0.5 and does not show cross-tests or review mode. This text is newer.

## Race mode

1. You type a task, for example "add pagination to GET /orders".
2. twinpatch makes two git worktrees from your current commit. A worktree is a second copy of your project folder on its own branch.
3. twinpatch starts agent A and agent B. It talks to them with ACP.
4. Each agent edits files in its own worktree. When an agent asks for permission, twinpatch shows you the question.
5. When an agent stops, twinpatch runs your check command, for example `npm test`.
6. When both agents are finished, twinpatch runs the new tests of A on the code of B, and the reverse. Each cross-test has its own temporary worktree and starts no agent. A failure is a question for you, not a verdict.
7. You compare the diffs, test results, time and reported cost.
8. You pick one. twinpatch applies its diff to your branch and leaves it uncommitted.
9. twinpatch saves the result, so that you can later see which agent wins on your projects.

## Team mode

1. You give a big goal.
2. A strong model reads the project and writes a task list. It cannot change files.
3. You approve or edit the list.
4. Cheaper agents do the tasks in parallel. Two tasks that change the same file never run at the same time.
5. Each task must pass its check. If it fails, twinpatch retries once and then asks you.
6. A reviewer agent reads the combined diff. You make the final decision.

## What is ACP?

ACP is the Agent Client Protocol. It is a standard way for a program to talk to a coding agent. The messages are JSON over standard input and output. twinpatch learns one protocol and can then use many agents.

```mermaid
sequenceDiagram
    participant T as twinpatch
    participant A as Agent
    T->>A: initialize
    T->>A: session/new (worktree path)
    T->>A: session/prompt (your task)
    A-->>T: session/update (text, edits, usage)
    A->>T: session/request_permission
    T->>A: allowed or rejected
    A-->>T: stop reason
```

## A worktree is not a sandbox

A worktree keeps the two results apart. It does not stop an agent from touching other files on your computer. The agent's own permission questions are the real protection, so twinpatch must always show them to you.
