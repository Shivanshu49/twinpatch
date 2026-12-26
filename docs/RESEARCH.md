# Research

Checked on 26 December 2026. Most tool details come from their own pages or from lists, not from tests. Some pages were stored copies from October or November 2026.

## Similar tools

| Tool | What it already does | Source |
|---|---|---|
| multi-agent-workbench | Planner, tasks for several vendors, cost limits, checks, merge, web dashboard. MIT | https://github.com/ruhul0/multi-agent-workbench |
| Claude Squad | Terminal app, tmux and worktrees. AGPL-3.0 | https://agentpedia.codes/blog/best-parallel-coding-agent-orchestrators-2026 |
| Agent Router | Rust tool. Model for each phase, budget and cost. Claude Code and Codex | https://github.com/FlorianBruniaux/agent-router |
| Pragma, Claudexor | Same task on several agents | https://github.com/andyrewlee/awesome-agent-orchestrators |
| Parallel Code | Desktop app, worktrees, diff review. MIT | https://github.com/johannesjo/parallel-code |

The last list has many more. Look at it again in Step 0.

## ACP

- Official Rust SDK, Apache-2.0: https://github.com/agentclientprotocol/rust-sdk
- Versions on the check date: `agent-client-protocol` 5.10.0, `claude-agent-acp` 0.120.1, `codex-acp` 2.18.0
- Agent list: https://github.com/agentclientprotocol/registry
- Start commands: https://agentrq.com/blog/which-coding-agents-support-acp-agent-client-protocol
- Usage and cost updates are stable since June 2026. Cost is optional: https://agentclientprotocol.com/rfds/session-usage
- Model selection uses session config options: https://agentclientprotocol.com/announcements/session-config-options-stabilized

## Login rules

- Anthropic, legal and compliance: https://code.claude.com/docs/en/legal-and-compliance
- Anthropic, plan use with the Agent SDK: https://support.claude.com/en/articles/15036540-use-the-claude-agent-sdk-with-your-claude-plan
- Antigravity terms, summary by another site: https://aq.dev/agents/antigravity/
- Antigravity terms, original: https://antigravity.google/terms (not read directly, so read it yourself)
- OpenAI Codex terms: not checked

## Still open

1. Can a public tool start the Claude adapter with a user's plan login? Ask Anthropic.
2. Which agents report cost over ACP? Test this in Step 6.
3. Can Antigravity change its model over ACP? Not documented in the sources above.
4. Is `twinpatch` free as a name? No crate, npm package or GitHub repository had it on the check date. Trademarks were not checked.
