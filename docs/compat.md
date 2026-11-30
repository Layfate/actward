# Compatibility

## Claude Code

| | |
|---|---|
| Hook schema checked against | Claude Code hooks documentation, November 2026 |
| Claude Code version installed during development | 2.1.332 |
| End-to-end session with Claude Code | verified 2026-11-30 on 2.1.332 (Windows 11), see below |

What AgentGate relies on:

- **`PreToolUse` command hooks** in `.claude/settings.local.json` (project) or `~/.claude/settings.json` (user). `wrap` installs the hook in *exec form*: `"command"` is the binary's absolute path and `"args": ["hook"]`, so paths with spaces work without shell quoting. The matcher is `"*"`, and the timeout is `ask_timeout_secs + 30` seconds so a dashboard approval can finish.
- **Hook input** on stdin: `session_id`, `cwd`, `hook_event_name`, `tool_name`, `tool_input`, `tool_use_id`, `permission_mode`. Unknown fields are ignored. Events other than `PreToolUse`, and `mcp__*` tools (already covered by the proxy), pass through untouched.
- **Hook output** on stdout: `{"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "allow" | "deny" | "ask", "permissionDecisionReason": "…"}}`. When AgentGate has no opinion, it prints nothing and Claude Code's normal permission flow applies.
- **MCP config**: stdio servers in `.mcp.json` (project) and `~/.claude.json` (user, `mcpServers`). Servers with `type: http` or `sse` are skipped.

`crates/agentgate-cli/tests/hook.rs` checks the exact output JSON, so a schema change on AgentGate's side shows up as a failing test. A schema change on Claude Code's side has to be caught by re-checking the docs and the end-to-end session above for each tested version.

### End-to-end check (2026-11-30, Claude Code 2.1.332, Windows 11)

A sandbox project ran through `agentgate wrap claude` (a mock MCP server plus the hook), then `claude -p` was asked to make four calls:

| Call | Expected | Result |
|---|---|---|
| `Bash: echo agentgate-e2e-blocked` (project rule `deny`) | blocked with the rule's reason | blocked: "Blocked by AgentGate policy (rule e2e-block-marker)…" |
| `Bash: echo agentgate-e2e-allowed` | runs normally | ran |
| `mcp__mock__echo {"hello":"world"}` via the proxy | passes through unchanged | `{"hello":"world"}` |
| `mcp__mock__leak_secret` (result contains a GitHub token) | token redacted before the model sees it | `[REDACTED:github-token:6ec3]` |

All four calls, plus the server start, tool pinning and server exit, appeared in `agentgate logs`.

## MCP

Protocol revision `2025-06-18` over stdio, newline-delimited JSON-RPC, including batches. Messages AgentGate does not inspect are forwarded byte for byte.

## Platforms

CI runs the full test suite on Linux, macOS and Windows. Release binaries: Windows x64/arm64, macOS x64/arm64, Linux x64/arm64 (static musl).
