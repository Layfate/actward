# Compatibility

## Claude Code

| | |
|---|---|
| Hook schema checked against | Claude Code hooks documentation, November 2026 |
| Claude Code version installed during development | 2.1.332 |
| End-to-end session with Claude Code | **not yet verified**; to do before the 0.1.0 tag |

What AgentGate relies on:

- **`PreToolUse` command hooks** in `.claude/settings.local.json` (project) or `~/.claude/settings.json` (user). `wrap` installs the hook in *exec form*: `"command"` is the binary's absolute path and `"args": ["hook"]`, so paths with spaces work without shell quoting. The matcher is `"*"`, and the timeout is `ask_timeout_secs + 30` seconds so a dashboard approval can finish.
- **Hook input** on stdin: `session_id`, `cwd`, `hook_event_name`, `tool_name`, `tool_input`, `tool_use_id`, `permission_mode`. Unknown fields are ignored. Events other than `PreToolUse`, and `mcp__*` tools (already covered by the proxy), pass through untouched.
- **Hook output** on stdout: `{"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "allow" | "deny" | "ask", "permissionDecisionReason": "…"}}`. When AgentGate has no opinion, it prints nothing and Claude Code's normal permission flow applies.
- **MCP config**: stdio servers in `.mcp.json` (project) and `~/.claude.json` (user, `mcpServers`). Servers with `type: http` or `sse` are skipped.

`crates/agentgate-cli/tests/hook.rs` checks the exact output JSON, so a schema change on AgentGate's side shows up as a failing test. A schema change on Claude Code's side has to be caught by re-checking the docs and the end-to-end session above for each tested version.

## MCP

Protocol revision `2025-06-18` over stdio, newline-delimited JSON-RPC, including batches. Messages AgentGate does not inspect are forwarded byte for byte.

## Platforms

CI runs the full test suite on Linux, macOS and Windows. Release binaries: Windows x64/arm64, macOS x64/arm64, Linux x64/arm64 (static musl).
