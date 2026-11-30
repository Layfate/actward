# Security

AgentGate is a seatbelt, not a cage. This page says what it is designed to stop, what it cannot stop, and how to report a problem.

## What it helps with

- **Accidental destructive actions** by the agent: `rm -rf`, force pushes, dropped tables, published packages. Policy turns these into a prompt or a refusal.
- **Prompt injection that tries to misuse tools**, for example a README telling the agent to read `~/.ssh/id_rsa` or to call a write-capable GitHub tool. This works *as long as the call goes through AgentGate and a rule covers it*.
- **MCP servers changing tool definitions after you trusted them.** Tool descriptions and schemas are pinned by hash. A change is flagged, and with `on_tool_change: ask` or `deny` calls to the changed tool are held until you accept it.
- **Secrets in logs and in the model's context.** Known secret formats are redacted in the audit log and live feed, and with `redact_results: true` also in tool results before they reach the model.
- **Untrusted repositories loosening your rules.** A project policy can only tighten your user settings, and remembered approvals are stored in your home directory, never in the project.

## What it does not protect against

- **Malicious MCP servers acting on their own.** A server runs as your user. AgentGate sees its protocol traffic, not what it does on your machine.
- **Commands that do harm in a way the rules don't match.** Pattern rules are easy to evade on purpose (`python -c "…"`, base64-encoded scripts, aliases). Treat rules as protection against mistakes and unsophisticated injection, not against a determined attacker.
- **Tools that are not routed through AgentGate**: unwrapped servers, HTTP/remote MCP servers (not supported in v1), other agents, or anything run outside Claude Code.
- **An attacker who already has access to your user account.** They can edit the policy, the grants or the dashboard token.
- **Secret formats the detectors don't know.** Redaction is best-effort.

For untrusted work, use a real sandbox: a container, a VM, or your OS's sandboxing.

## How the local pieces are protected

- The dashboard binds to `127.0.0.1` only. Every API call needs a random token (244 bits from the OS RNG) stored in `~/.agentgate/token`. On Linux and macOS the file is mode `0600`; on Windows it inherits your profile directory's permissions.
- Requests with an unexpected `Host` or `Origin` header are rejected, which blocks DNS-rebinding and cross-site requests from web pages.
- If the dashboard is unreachable, `ask` falls back to `fallback` (default `deny`).
- Audit payloads are stored already redacted; raw secrets are not written to disk.

## Reporting a vulnerability

Please do not open a public issue. Use GitHub's private vulnerability reporting on this repository ("Security" tab → "Report a vulnerability"). Include steps to reproduce and the AgentGate version (`agentgate --version`). You should get a reply within a week.
