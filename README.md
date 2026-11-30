<p align="center">
  <img src="docs/assets/agentgate-logo.png" alt="AgentGate" width="360">
</p>

<p align="center"><b>See and approve everything your AI agent does.</b><br>
A local firewall and flight recorder for MCP servers and Claude Code's built-in tools.</p>

---

AI coding agents run shell commands, edit files and call MCP tools on your behalf. AgentGate sits between the agent and those tools:

- **Policy**: allow, ask or deny each call with simple YAML rules. The most restrictive matching rule wins.
- **Approvals**: calls that need a human wait in a local dashboard. Approve once or "approve and remember".
- **Audit log**: every call, decision and result goes into a local SQLite log, with secrets redacted.
- **Tool pinning**: if an MCP server quietly changes a tool's description or schema after you trusted it (a known prompt-injection trick), AgentGate notices and can hold calls until you review the change.
- **Redaction**: API keys, tokens and private keys are masked in the log and, optionally, in tool results before the model sees them.

One binary, no cloud, no account. Nothing leaves your machine.

```
Claude Code ──stdio──▶ agentgate run ──stdio──▶ MCP server (github, filesystem, …)
     │                      │
     └─PreToolUse hook──▶ agentgate hook        (Bash, Read, Edit, Write, …)
                            │
                            ▼
                     ~/.agentgate/audit.db ◀── agentgate serve ──▶ dashboard (127.0.0.1)
```

## Install

```sh
npm install -g @layfate/agentgate      # downloads the native binary, verifies its SHA-256
```

Or download a binary from [Releases](https://github.com/Layfate/agentgate/releases) (Windows, macOS and Linux, x64 and arm64), or build from source:

```sh
npm --prefix ui ci && npm --prefix ui run build    # dashboard, embedded into the binary
cargo install --path crates/agentgate-cli
```

## Quickstart (Claude Code)

```sh
agentgate init              # writes ~/.agentgate/policy.yaml (the "balanced" template)
agentgate wrap claude       # routes this project's MCP servers and built-in tools through AgentGate
agentgate serve --open      # dashboard with live feed and approvals
```

Restart Claude Code. Every tool call now shows up in the dashboard and in `agentgate logs -f`.

`wrap claude` rewrites each stdio server in `.mcp.json` to run through `agentgate run`, and installs a `PreToolUse` hook in `.claude/settings.local.json`. Both files are backed up to `~/.agentgate/backups/` first. Use `--scope user` for your user-level config, `--dry-run` to preview, and `agentgate unwrap claude` to undo. `agentgate doctor` checks the whole setup.

To wrap a single MCP server by hand, put `agentgate run` in front of its command:

```json
"github": {
  "command": "agentgate",
  "args": ["run", "--name", "github", "--", "npx", "-y", "@modelcontextprotocol/server-github"]
}
```

## Policy

Policy is YAML, loaded from `~/.agentgate/policy.yaml` (user) and `<project>/.agentgate/policy.yaml` (project). Rules from both are combined. A project file can only make settings stricter, so a cloned repository cannot loosen your policy (looser values are ignored and reported by `policy check`). Edits apply immediately, with no restart. If an edit is invalid, the previous policy stays in effect and the error is logged.

```yaml
version: 1

settings:
  default: allow            # decision when no rule matches: allow | ask | deny
  ask_timeout_secs: 120     # how long an `ask` waits in the dashboard
  fallback: deny            # what `ask` becomes when the dashboard is not running (MCP)
  redact_results: true      # mask secrets in tool results before the model sees them
  on_tool_change: ask       # an MCP tool definition changed: warn | ask | deny
  builtin_ask: claude       # built-in tools: Claude Code prompts (`claude`) or the dashboard (`dashboard`)

rules:
  - id: no-ssh-keys
    decision: deny
    reason: credential files never go to the model
    match:
      args_any: ["**/.ssh/**", "**/id_rsa*", "**/.aws/credentials"]

  - id: confirm-destructive-shell
    decision: ask
    match:
      source: builtin
      tool: Bash
      args:
        command: ["*rm -rf*", "*git push*--force*", "*git reset --hard*"]

  - id: confirm-github-writes
    decision: ask
    match:
      server: github
      tool: ["create_*", "update_*", "delete_*", "merge_*"]
```

| Match key | Meaning |
|---|---|
| `source` | `mcp` or `builtin` (Claude Code's own tools). Omit for both. |
| `server` | The MCP server name (`--name` given to `agentgate run`). |
| `tool` | Glob or list of globs on the tool name. |
| `args` | Map of argument path (dot-separated, e.g. `options.path`) to glob(s). Every listed path must match. |
| `args_any` | Glob(s) tested against every string anywhere in the arguments. |

Globs are case-insensitive on Windows, and `\` is normalized to `/` before matching. When several rules match, **the most restrictive decision wins** (`deny` > `ask` > `allow`), so rule order never matters ([why](docs/adr/0001-most-restrictive-wins.md)).

Templates: `agentgate init --template balanced|strict|observe` ([examples/policies](examples/policies)). `observe` changes nothing and only records, which is a good way to see what your agent actually does before writing rules.

Test a policy without running an agent:

```sh
$ agentgate policy check --tool Bash --args '{"command":"git push --force origin main"}'
  → ASK  (rule: confirm-destructive-shell)
```

### How decisions reach the agent

- **MCP tools**: a denied call never reaches the server. The agent gets a normal tool result with `isError: true` explaining which rule blocked it, so it can adapt instead of crashing. An `ask` holds the call until you answer in the dashboard. If you don't answer in time, or the dashboard isn't running, the `fallback` setting decides.
- **Built-in tools** (Bash, Read, Edit, …): the hook returns Claude Code's own `allow` / `deny` / `ask` decision. By default an `ask` shows Claude Code's normal permission prompt. Set `builtin_ask: dashboard` to approve these in the dashboard as well.

## Dashboard

`agentgate serve` starts the dashboard on `127.0.0.1:7878` (change it with `--port`). The page needs a random token, which `serve --open` and `agentgate ui` put in the URL for you. Pages:

- **Live**: the call stream as it happens, plus pending approvals (approve, deny, approve and remember).
- **Sessions**: every agent and server session with its full event timeline.
- **Search**: full-text search over tool names and payloads.
- **Tools**: pinned MCP tool definitions; review and accept changed ones.
- **Policy**: the merged rules and which files they came from.

"Approve and remember" writes a narrow grant for the current project to `~/.agentgate/grants/` (for shell commands, the exact command; for other tools, that tool on that server). Grants live in your home directory, never in the project, so a repository cannot ship pre-approved calls, and your policy files are never edited.

## Performance

Measured on Windows 11, release build, 2,000 calls after warm-up:

| | median | p99 |
|---|---|---|
| Added latency per allowed MCP `tools/call` | 0.07 ms | 0.09 ms |
| Built-in tool hook, dashboard running | 16 ms | 18 ms |
| Built-in tool hook, dashboard not running | 30 ms | 31 ms |

The hook is a new process per call; about 7 ms of it is process start-up on Windows. Audit writes happen on a background thread, batched into one transaction, so SQLite never sits on the proxy's request path.

## What it does not protect against

AgentGate is a seatbelt, not a cage. It only sees calls that go through it, and pattern rules can be evaded by a determined attacker (for example a `python -c` one-liner that deletes files). It does not stop a malicious MCP server from acting on its own, since the server runs with your permissions. For untrusted work, use a real sandbox (container, VM or OS sandbox). See [SECURITY.md](SECURITY.md) for the full threat model.

## Commands

| Command | |
|---|---|
| `agentgate run --name N -- <cmd…>` | Proxy one stdio MCP server |
| `agentgate hook` | Claude Code `PreToolUse` hook (installed by `wrap`) |
| `agentgate wrap claude` / `unwrap claude` | Route Claude Code through AgentGate, or undo it |
| `agentgate serve [--open] [--port P]` | Dashboard and approval daemon |
| `agentgate ui` | Print or open the dashboard URL |
| `agentgate logs [-f] [--json] [-n N] [--session ID]` | Read the audit log |
| `agentgate policy check [--tool T --args JSON]` | Validate the merged policy, or evaluate a sample call |
| `agentgate init [--template T] [--project]` | Write a starter policy |
| `agentgate pins [--accept SERVER]` | List pinned MCP tools, accept changed definitions |
| `agentgate doctor` | Check the installation |

Data lives in `~/.agentgate/` (set `AGENTGATE_HOME` to move it): `policy.yaml`, `audit.db`, `grants/`, `backups/` and the dashboard token.

## Development

```sh
npm --prefix ui ci && npm --prefix ui run build
cargo test                      # unit + end-to-end tests (proxy, hook, wrap, approvals)
npm --prefix ui test            # dashboard
npm --prefix npm test           # npm launcher
npm --prefix ui run dev         # dashboard with hot reload; run `agentgate serve` with
                                # AGENTGATE_DEV_ORIGIN=http://localhost:5173 alongside it
```

Design notes: [IMPLEMENTATION.md](IMPLEMENTATION.md) and [docs/adr](docs/adr). Tested Claude Code versions: [docs/compat.md](docs/compat.md).

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your option.
