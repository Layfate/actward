# Changelog

## 0.1.0 (2026-11-30)

First release.

- `agentgate run`: stdio MCP proxy with byte-exact pass-through for allowed calls, `isError` results for denied calls, and held calls for `ask`.
- Policy: YAML rules with `allow` / `ask` / `deny`, most restrictive match wins, user + project files (project can only tighten), hot reload, `policy check`.
- `agentgate hook`: Claude Code `PreToolUse` hook for built-in tools.
- `agentgate wrap claude` / `unwrap claude`, with backups.
- Tool pinning with `on_tool_change: warn | ask | deny`.
- Secret redaction in the audit log, the live feed and (optionally) tool results.
- `agentgate serve`: local dashboard with live feed, approvals ("approve and remember"), sessions, full-text search, pinned tools and policy view.
- `agentgate logs`, `doctor`, `init` (balanced / strict / observe templates), `pins`.
- Audit writes are batched on a background thread: about 0.07 ms added per allowed MCP call.
- npm launcher `@layfate/agentgate` that downloads and verifies the native binary.
