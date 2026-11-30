# 2. One stdio proxy per MCP server, plus an optional daemon

Status: accepted

## Context

Claude Code launches each MCP server itself from its config. To see and control the traffic, AgentGate has to be the command Claude Code launches. That means one AgentGate process per server per agent session, all needing a shared place for approvals and a live feed.

## Decision

- `agentgate run -- <server…>` is a transparent stdio proxy. It spawns the real server, forwards bytes, and only parses enough JSON-RPC to recognise `tools/call`, `tools/list` and cancellations. Allowed messages are forwarded byte for byte, not re-serialized.
- `agentgate serve` is a separate, optional daemon for the dashboard, approvals and the live feed.
- Proxies must work without the daemon. If it is not running, `ask` becomes `settings.fallback` (default `deny`) and events still go to SQLite.
- The child server's lifetime is tied to the proxy (a Job Object on Windows, `kill_on_drop` elsewhere), so closing the agent never leaves orphaned servers.

## Consequences

- No config beyond putting `agentgate run` in front of the server command. `wrap claude` does that automatically and reversibly.
- Closing the dashboard never breaks the agent.
- Byte-exact forwarding means AgentGate cannot change the protocol by accident; a test checks this explicitly.
- HTTP / Streamable-HTTP MCP servers are not covered in v1; they need a reverse-proxy mode.
