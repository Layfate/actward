# AgentGate — Implementation Plan

> See and approve everything your AI agent does. Audit log, policy and redaction, running entirely on your machine.

AgentGate is a local proxy that sits between an AI coding agent (Claude Code first) and the tools it uses: MCP servers and the agent's built-in shell/file tools. Every tool call is logged, checked against a policy, and either allowed, denied, or held for human approval in a local dashboard.

**Positioning:** observability and control, *not* a security guarantee. AgentGate reduces accidents and makes agent behaviour visible; it does not make a compromised agent safe. `SECURITY.md` must say this plainly.

---

## 1. Goals and non-goals

### v1 goals
- Transparent proxy for **stdio MCP servers**: zero behaviour change when policy allows everything.
- Gate **Claude Code built-in tools** (Bash, Edit, Write, Read, WebFetch) through a `PreToolUse` hook.
- **Policy file** (YAML): `allow` / `deny` / `ask` per server, tool and argument pattern.
- **Approvals**: `ask` decisions pause the call until approved/denied in the dashboard (timeout → deny).
- **Redaction**: secrets are masked in the audit log, and optionally in tool results before they reach the model.
- **Audit log** in SQLite, searchable from the dashboard.
- **Tool pinning**: alert when an MCP server's tool list or tool descriptions change between sessions (rug-pull / description-poisoning detection).
- One binary for Windows, macOS, Linux. `npx agentgate` wrapper.

### Non-goals (v1)
- HTTP / SSE / Streamable-HTTP MCP transports (v2).
- Agents other than Claude Code (v2: Codex CLI, Cursor, generic OTLP ingest).
- Replaying or forking runs.
- Sandboxing (filesystem / network isolation). AgentGate decides *whether* a call runs, not *how* it runs.
- Cloud sync, accounts, teams.

---

## 2. Architecture

```
                ┌──────────────────────────────── agentgate daemon (serve) ─────────────┐
                │  HTTP + WebSocket on 127.0.0.1:7878 (token auth)                      │
                │  • approval queue   • live event feed   • serves dashboard (embedded) │
                └───────▲──────────────────────────▲───────────────────────▲────────────┘
                        │ IPC (HTTP/WS)            │ IPC                   │ browser
                        │                          │                       │
 Claude Code ──stdio──► agentgate run ──stdio──► MCP server        Dashboard (React)
      │                 (one per MCP server)
      │
      └──PreToolUse hook──► agentgate hook  (one short-lived process per built-in tool call)

 All processes append to ~/.agentgate/audit.db (SQLite, WAL mode)
```

### Why this shape
- The agent **spawns** MCP servers itself, so AgentGate must be the command it spawns. There will be one `agentgate run` process per MCP server per agent session, and they need a shared place for approvals and the live feed. That is the daemon.
- **Proxies must work without the daemon.** If the daemon is not running, `ask` falls back to the `fallback` setting (default `deny`) and events still go to SQLite. Never break the agent because the dashboard is closed.
- SQLite in WAL mode handles many short writers fine at this volume (tens of events per second).

### Processes and subcommands

| Command | Lifetime | Job |
|---|---|---|
| `agentgate run [--name N] -- <cmd> <args…>` | per MCP server | spawn child, proxy stdio, enforce policy |
| `agentgate hook` | per built-in tool call | read hook JSON on stdin, print decision JSON |
| `agentgate serve` | long-running | daemon: approvals, live feed, dashboard |
| `agentgate wrap claude [--project\|--user]` | one-shot | rewrite Claude Code MCP config + install hook (with backup) |
| `agentgate unwrap claude` | one-shot | restore from backup |
| `agentgate logs [--follow] [--json]` | one-shot | tail the audit log in the terminal |
| `agentgate policy check <file>` | one-shot | validate policy, print rule table |
| `agentgate doctor` | one-shot | check config, hook install, daemon reachability |

---

## 3. Repository layout

```
agentgate/
├─ Cargo.toml                  # workspace
├─ crates/
│  ├─ agentgate-core/          # pure logic, no I/O runtime assumptions
│  │  ├─ src/jsonrpc.rs        # framing + message classification
│  │  ├─ src/mcp.rs            # MCP method types we inspect (tools/list, tools/call)
│  │  ├─ src/policy/           # parser, matcher, evaluation
│  │  ├─ src/redact.rs         # secret detectors + masking
│  │  ├─ src/pin.rs            # tool-list hashing and diffing
│  │  └─ src/event.rs          # the Event model shared by everything
│  ├─ agentgate-store/         # SQLite schema, migrations, queries
│  ├─ agentgate-daemon/        # axum server, approval queue, WS feed
│  └─ agentgate-cli/           # the `agentgate` binary (clap), wires it all together
├─ tools/mock-mcp/             # tiny scripted MCP server used by integration tests
├─ ui/                         # Vite + React + TypeScript dashboard
│  └─ src/{api,components,pages}
├─ npm/                        # `npx agentgate` wrapper (downloads release binary)
├─ examples/policies/          # starter policies: strict.yaml, balanced.yaml, observe.yaml
├─ docs/                       # design notes / ADRs
├─ SECURITY.md
└─ README.md
```

### Key dependencies

| Need | Crate / package |
|---|---|
| async runtime | `tokio` (process, io-util, sync, macros) |
| JSON | `serde`, `serde_json` (use `RawValue` to forward untouched bytes) |
| CLI | `clap` (derive) |
| HTTP / WS daemon | `axum`, `tower-http` |
| SQLite | `rusqlite` (bundled feature) + `rusqlite_migration` |
| YAML | `serde_yaml_ng` (maintained fork) |
| glob matching | `globset` |
| regex (redaction) | `regex` |
| hashing (pinning) | `sha2` |
| errors / logs | `thiserror`, `anyhow`, `tracing`, `tracing-subscriber` |
| embed UI in binary | `rust-embed` |
| release | `cargo-dist` |
| tests | `assert_cmd`, `insta` (snapshots), `proptest` |
| UI | React, Vite, TanStack Query, TanStack Virtual, Tailwind |

`rmcp` (official Rust MCP SDK) is **not** used in the proxy hot path. The proxy should forward bytes it does not understand untouched, so it parses only the envelope it needs. `rmcp` may be used in `tools/mock-mcp` for tests.

---

## 4. The proxy (`agentgate run`)

### 4.1 Framing
MCP stdio transport is newline-delimited JSON-RPC 2.0: one message per line, UTF-8, no embedded newlines.

- Read lines from agent stdin → inspect → write to child stdin.
- Read lines from child stdout → inspect → write to agent stdout.
- Child **stderr** is passed through to our stderr unchanged (agents show it as server logs).
- Lines that fail to parse as JSON are **forwarded unchanged** and logged as `malformed`. The proxy must never be the reason a server breaks.
- Use a large line limit (e.g. 64 MiB) to avoid choking on big tool results; beyond it, forward and log `oversize`.

### 4.2 What gets inspected

| Direction | Method | Action |
|---|---|---|
| agent → server | `initialize` | record client/server info into session |
| server → agent | response to `tools/list` | pin check (§7), optionally filter out denied tools |
| agent → server | `tools/call` | **policy evaluation** (§5) |
| server → agent | response to `tools/call` | log, redact result (§6) |
| everything else | — | forward + log at debug level |

Track in-flight requests in a `HashMap<RequestId, PendingCall>` so a response can be matched to the call (for timing and logging). Request IDs can be numbers or strings; key on the raw JSON value.

### 4.3 Decisions on `tools/call`
- **allow** → forward to child.
- **deny** → do **not** forward. Reply to the agent ourselves with a normal tool result so the model sees *why*:
  ```json
  {"jsonrpc":"2.0","id":<same id>,"result":{
    "isError":true,
    "content":[{"type":"text","text":"Blocked by AgentGate policy (rule: no-ssh-keys). Ask the user if this is needed."}]}}
  ```
  A tool-level error is better than a JSON-RPC protocol error: agents surface it to the model instead of treating the server as broken.
- **ask** → send an approval request to the daemon, wait (default 120 s), then allow or deny. While waiting, other messages keep flowing. **Never block the read loop on an approval**: each `ask` waits in its own task.
- **notifications/cancelled** from the agent for a held request → drop the pending approval.

### 4.4 Process handling
- Spawn the child with inherited env and cwd.
- If the agent closes our stdin → close child stdin, wait up to 5 s, then kill.
- If the child exits → flush, log `server_exit` with code, exit with the same code.
- **Windows:** put the child in a Job Object with `KILL_ON_JOB_CLOSE` so it dies if we die. Resolve `npx`/`.cmd` shims correctly (spawn via `cmd /c` only when the target is a `.cmd`/`.bat`). This is the most likely source of platform bugs; test it in CI from week 1.

---

## 5. Policy

### 5.1 File locations (merged, later wins for `settings`, rules are concatenated)
1. `~/.agentgate/policy.yaml` (user)
2. `<project>/.agentgate/policy.yaml` (project)

### 5.2 Format

```yaml
version: 1

settings:
  default: allow            # decision when no rule matches: allow | deny | ask
  ask_timeout_secs: 120
  fallback: deny            # what `ask` becomes when the daemon is unreachable
  redact_results: true      # mask secrets in tool results before the model sees them

rules:
  - id: no-ssh-keys
    decision: deny
    match:
      tool: "*"                       # any server, any tool
      args_any: ["**/.ssh/**", "**/id_rsa*", "**/.aws/credentials"]

  - id: confirm-destructive-shell
    decision: ask
    match:
      source: builtin
      tool: Bash
      args:
        command: ["*rm -rf*", "*git push*--force*", "*git reset --hard*", "*curl*|*sh*"]

  - id: confirm-github-writes
    decision: ask
    match:
      server: github
      tool: ["create_*", "update_*", "delete_*", "merge_*"]

  - id: read-only-fs-server
    decision: allow
    match:
      server: filesystem
      tool: ["read_*", "list_*", "search_*"]
```

### 5.3 Matching semantics
- `source`: `mcp` | `builtin` (omitted = both).
- `server`: the `--name` given to `agentgate run` (defaults to the child command's basename).
- `tool`: glob or list of globs on the tool name.
- `args`: map of **argument path → glob(s)**. Paths are dot-separated into the JSON arguments (`options.path`). A rule matches if *every* listed path matches *any* of its globs.
- `args_any`: globs tested against **every string value** anywhere in the arguments. Catches paths no matter which argument they're in.
- Globs are case-insensitive on Windows, case-sensitive elsewhere. Paths are normalized (`\` → `/`) before matching.

### 5.4 Evaluation
All matching rules are collected; **the most restrictive decision wins** (`deny` > `ask` > `allow`). If none match, `settings.default` applies. The decision records which rule ids fired.

Rationale: "first match wins" makes rule order a source of security bugs; "most restrictive wins" is predictable when project and user policies are merged. Write this up as `docs/adr/0001-most-restrictive-wins.md`.

`agentgate policy check` prints the merged rule table and evaluates sample calls given with `--test '<json>'`.

---

## 6. Redaction

Detectors (regex + validation), each with an id:

| id | pattern summary |
|---|---|
| `aws-access-key` | `AKIA[0-9A-Z]{16}` / `ASIA…` |
| `github-token` | `gh[pousr]_[A-Za-z0-9]{36,}`, `github_pat_…` |
| `anthropic-key` | `sk-ant-[A-Za-z0-9_-]{20,}` |
| `openai-key` | `sk-(proj-)?[A-Za-z0-9_-]{20,}` |
| `slack-token` | `xox[abposr]-…` |
| `stripe-key` | `(sk\|rk)_(live\|test)_[A-Za-z0-9]{20,}` |
| `private-key` | `-----BEGIN [A-Z ]*PRIVATE KEY-----` … `-----END` |
| `jwt` | three base64url segments, first decodes to JSON with `alg` |
| `dotenv-secret` | `^(\w*(SECRET\|TOKEN\|PASSWORD\|API_KEY)\w*)=(.+)$` (value only) |

- **Always** redact in the audit log and the live feed.
- When `redact_results: true`, also redact `text` content in tool results before forwarding to the agent.
- **Never** redact arguments going *to* the server: that would break legitimate calls.
- Replacement: `[REDACTED:github-token:ab12]` where `ab12` is the first 4 hex chars of the SHA-256, so the same secret is recognisable across events without being stored.
- Test corpus in `crates/agentgate-core/tests/redact_corpus/` with true positives *and* look-alikes that must not match. README says "best-effort".

---

## 7. Tool pinning

On each `tools/list` response:
1. Compute a hash per tool over `name + description + inputSchema` (canonical JSON).
2. Compare with the last pinned set for this server (in SQLite).
3. First sight → pin it and emit `tools_pinned`.
4. Changes → emit `tools_changed` with a diff (added / removed / description changed / schema changed), show a banner in the dashboard, and depending on `settings.on_tool_change` (`warn` default | `ask` | `deny`) either continue, or turn every call to a changed tool into `ask`/`deny` until re-pinned from the dashboard.

This addresses a real MCP attack (a server swapping a tool description for one carrying hidden instructions after you trusted it) and makes a strong README demo.

---

## 8. Claude Code built-in tools (`agentgate hook`)

Built-in tools (Bash, Edit, Write, Read, WebFetch…) do not go through MCP, so they are gated with a Claude Code **`PreToolUse` hook**.

- `agentgate wrap claude` adds a hook entry that runs `agentgate hook` for all tools.
- `agentgate hook` reads the hook event JSON from stdin (`tool_name`, `tool_input`, `session_id`, `cwd`, …), evaluates policy with `source: builtin`, logs the event, and prints the decision as hook output JSON (`permissionDecision`: `allow` / `deny` / `ask`, plus a reason).
- `ask` has two possible meanings; let the user choose with `settings.builtin_ask`:
  - `claude` (default): return `ask` and let Claude Code show its own permission prompt (works without the daemon).
  - `dashboard`: hold and wait for approval in the AgentGate dashboard, like MCP calls.
- Must be fast: cold start budget **< 30 ms**. No daemon round trip unless the decision is `ask` + `dashboard`.

> **Verify before implementing:** check the current Claude Code hooks documentation for the exact `PreToolUse` input fields and output schema. Pin the version you tested against in `docs/compat.md`, and snapshot-test the output JSON so a schema change shows up as a failing test.

---

## 9. `agentgate wrap claude`

1. Locate Claude Code MCP config: project `.mcp.json` and the user-level config (`--project` / `--user`, default project).
2. **Back up** the original to `~/.agentgate/backups/<timestamp>-<file>`.
3. For every **stdio** server entry, rewrite:
   ```jsonc
   // before
   "github": { "command": "npx", "args": ["-y", "@modelcontextprotocol/server-github"] }
   // after
   "github": { "command": "agentgate", "args": ["run", "--name", "github", "--", "npx", "-y", "@modelcontextprotocol/server-github"] }
   ```
   Leave `env` untouched. Skip entries that are already wrapped or are HTTP-based (print what was skipped).
4. Install the `PreToolUse` hook in Claude Code settings (also backed up).
5. Print a summary and `agentgate unwrap claude` to undo.

`wrap` must be **idempotent** and must preserve formatting/comments where possible (use a JSON edit that keeps unknown keys; it's fine to re-pretty-print).

---

## 10. Data model (SQLite)

```sql
CREATE TABLE sessions (
  id           TEXT PRIMARY KEY,         -- uuid v7
  source       TEXT NOT NULL,            -- 'mcp' | 'builtin'
  server_name  TEXT,                     -- for mcp
  agent        TEXT,                     -- 'claude-code' for now
  agent_session_id TEXT,                 -- Claude Code session_id when known
  cwd          TEXT,
  command      TEXT,                     -- child command line (mcp)
  started_at   INTEGER NOT NULL,         -- unix ms
  ended_at     INTEGER,
  exit_code    INTEGER
);

CREATE TABLE events (
  id           INTEGER PRIMARY KEY,
  session_id   TEXT NOT NULL REFERENCES sessions(id),
  ts           INTEGER NOT NULL,
  kind         TEXT NOT NULL,            -- tool_call | tool_result | decision | approval | tools_pinned | tools_changed | server_exit | malformed | ...
  request_id   TEXT,
  tool         TEXT,
  decision     TEXT,                     -- allow | deny | ask
  rule_ids     TEXT,                     -- JSON array
  duration_ms  INTEGER,
  payload      TEXT NOT NULL             -- redacted JSON
);
CREATE INDEX events_session_ts ON events(session_id, ts);
CREATE INDEX events_tool ON events(tool);
CREATE VIRTUAL TABLE events_fts USING fts5(tool, payload, content='events', content_rowid='id');

CREATE TABLE tool_pins (
  server_name  TEXT NOT NULL,
  tool         TEXT NOT NULL,
  hash         TEXT NOT NULL,
  definition   TEXT NOT NULL,            -- JSON
  pinned_at    INTEGER NOT NULL,
  PRIMARY KEY (server_name, tool)
);

CREATE TABLE approvals (
  id           TEXT PRIMARY KEY,
  event_id     INTEGER NOT NULL REFERENCES events(id),
  status       TEXT NOT NULL,            -- pending | approved | denied | timeout | cancelled
  decided_at   INTEGER,
  remember     TEXT                      -- optional rule generated from "always allow this"
);
```

- `PRAGMA journal_mode=WAL; PRAGMA busy_timeout=5000;` on every connection.
- Retention setting (default 30 days), pruned by the daemon on start.
- Payloads are stored **already redacted**. Raw secrets never touch disk.

---

## 11. Daemon (`agentgate serve`)

- Binds **127.0.0.1 only**. Random token generated on first run in `~/.agentgate/token` (user-only file permissions); proxies and the UI send it as a bearer token. The dashboard URL printed on start includes it once and the UI stores it in `sessionStorage`.
- Check the `Host` and `Origin` headers to block DNS-rebinding requests from web pages.

### API

| Method | Path | Purpose |
|---|---|---|
| `POST` | `/api/approvals` | proxy/hook submits an approval request; long-polls until decided or timeout |
| `POST` | `/api/approvals/:id` | UI approves/denies `{ decision, remember? }` |
| `GET` | `/api/sessions` | list sessions (filters: source, server, date) |
| `GET` | `/api/sessions/:id/events` | paginated events |
| `GET` | `/api/search?q=` | FTS over tools and payloads |
| `GET` | `/api/pins` / `POST /api/pins/:server/accept` | view and re-accept tool pins |
| `GET` | `/api/policy` | merged policy + rule table (read-only in v1) |
| `WS` | `/api/live` | push: new events, approval requests, pin changes |

"Remember" on approval appends a generated rule to the **project** policy file (shown as a diff first in the UI). Never silently edit policy.

---

## 12. Dashboard (TypeScript)

Pages:
1. **Live**: streaming feed of tool calls across all sessions; colour-coded by decision; pending approvals pinned at the top with Approve / Deny / "Always allow this" buttons and a countdown. Keyboard shortcuts `a` / `d`.
2. **Sessions**: list → detail timeline of a session with expandable request/response JSON (redacted), durations, and the rules that fired.
3. **Search**: full-text search across all events.
4. **Tools**: per-server pinned tools, change diffs, re-accept button.
5. **Policy**: merged rule table, plus a "test a call" box that hits `policy check` logic.

Tech: Vite + React + TS, TanStack Query for REST, a small WS hook for the live feed, TanStack Virtual for long lists, Tailwind. Built assets are embedded into the Rust binary with `rust-embed`, so there is one artifact to ship. Desktop notifications for pending approvals through the browser Notification API.

---

## 13. Testing strategy

| Layer | How |
|---|---|
| Framing / JSON-RPC | unit tests + `proptest` round-trips (arbitrary bytes in → identical bytes out when allowed) |
| Policy | table-driven tests: `(policy, call) → decision, rule_ids`; snapshot `policy check` output with `insta` |
| Redaction | corpus tests: positives must redact, look-alikes must not |
| Proxy end-to-end | `assert_cmd` runs `agentgate run -- mock-mcp --script tests/scripts/x.json`; the script drives requests and asserts responses (allow, deny, ask→timeout, malformed line, oversize, child crash, agent disconnect) |
| Pinning | mock server changes its description between runs → `tools_changed` emitted and enforced |
| Hook | feed recorded hook JSON fixtures to `agentgate hook`, snapshot the output |
| Wrap | fixture `.mcp.json` files → snapshot rewritten config; `wrap` twice = same result; `unwrap` restores byte-identical backup |
| Daemon | axum handler tests with an in-memory DB |
| UI | Vitest for components; one Playwright smoke test (load Live page, approve a pending call) |
| Performance | `criterion` bench: added latency per allowed `tools/call` (target p99 < 1 ms), hook cold start (target < 30 ms) |

**Pass-through rule:** with an `allow`-everything policy, the byte stream the server sees must be identical to what the agent sent, and vice versa (except for redacted results when enabled). Make this an explicit test.

CI matrix: `ubuntu-latest`, `macos-latest`, `windows-latest`. `cargo fmt --check`, `clippy -D warnings`, tests, UI build + tests.

---

## 14. Milestones

### Week 1: Proxy foundation
- [ ] Cargo workspace, CI matrix (all three OSes), `cargo-dist` init
- [ ] `agentgate-core::jsonrpc` framing + classification
- [ ] `agentgate run`: spawn child, bidirectional pass-through, stderr passthrough, shutdown handling, Windows Job Object
- [ ] `tools/mock-mcp` scripted test server
- [ ] SQLite store + migrations; log `tool_call` / `tool_result` / `server_exit`
- [ ] `agentgate logs --follow`
- **Exit check:** Claude Code works normally with a real MCP server (e.g. filesystem) wrapped by hand, and every call shows up in `agentgate logs`.

### Week 2: Policy, redaction, hook, pinning
- [ ] Policy parser, matcher, most-restrictive evaluation, `policy check`
- [ ] Deny responses as `isError` tool results
- [ ] Redaction detectors + corpus
- [ ] Tool pinning + `tools_changed`
- [ ] `agentgate hook` for built-in tools (verify hook schema first)
- [ ] `agentgate wrap claude` / `unwrap claude`
- [ ] `ask` with `fallback` (no daemon yet)
- **Exit check:** `examples/policies/balanced.yaml` blocks reading `~/.ssh`, asks for `git push --force`, and logs secrets redacted.

### Week 3: Daemon and dashboard
- [ ] `agentgate serve`: axum, token auth, Host/Origin checks, approval long-poll, WS live feed
- [ ] Proxies and hook talk to the daemon for `ask`
- [ ] UI: Live page with approvals, Sessions, Search, Tools, Policy
- [ ] Embed UI in the binary
- [ ] "Always allow" → policy diff → append rule
- **Exit check:** approve a held GitHub MCP call from the dashboard while Claude Code waits.

### Week 4: Ship
- [ ] Release pipeline: signed tags → binaries for win/mac/linux (x64 + arm64 where possible)
- [ ] `npm/` wrapper: `npx agentgate` downloads the matching release binary and verifies its checksum
- [ ] `agentgate doctor`
- [ ] Benchmarks published in README
- [ ] README: 30-second GIF of a prompt-injection demo (malicious README tells the agent to read `~/.ssh/id_rsa` → blocked, shown live in dashboard), install, quickstart, policy reference
- [ ] `SECURITY.md`: threat model, what it does **not** protect against, how to report issues
- [ ] `docs/adr/` for the main decisions; `docs/compat.md` with tested Claude Code version
- [ ] Launch: Show HN, r/rust, r/ClaudeAI

---

## 15. Threat model (summary for SECURITY.md)

**Helps with**
- Accidental destructive commands by the agent.
- Prompt injection that tries to make the agent read secrets or call write-capable tools, *as long as the call goes through AgentGate and the policy covers it*.
- MCP servers changing tool descriptions after you trusted them.
- Secrets ending up in logs or, with `redact_results`, in the model's context.

**Does not help with**
- Malicious MCP servers acting on their own (they run with your user's permissions; AgentGate only sees the protocol traffic).
- Commands that do something harmful in a way the policy patterns don't match (e.g. `python -c` that deletes files). Pattern rules can be bypassed by a determined attacker.
- Tools the agent uses that are not routed through AgentGate (unwrapped servers, HTTP servers in v1, other agents).
- An attacker with access to your user account, who can edit the policy or the token.

Recommend running real sandboxes (containers, VMs, OS sandboxing) for untrusted work; AgentGate is a seatbelt, not a cage.

---

## 16. v2 ideas (not now)
- HTTP / Streamable-HTTP MCP transport (reverse proxy mode).
- Codex CLI and Cursor adapters; generic OpenTelemetry GenAI ingest.
- Compare two sessions side by side.
- Policy packs (shareable rule sets) and per-project policy UI editing.
- Tauri tray app wrapping the daemon + dashboard.
- Rate limits / budgets per tool ("max 20 GitHub writes per session").
