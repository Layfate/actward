# Changelog

## 0.2.0 (unreleased)

The first release under the Actward name (0.1.0 shipped as AgentGate). Binaries are now `actward-<target>`, which the npm launcher downloads.

- Built-in tool results are logged. `wrap claude` also installs `PostToolUse` and `PostToolUseFailure` hooks, so the audit log and dashboard show what Bash, Read, Edit and the other built-in tools returned, with secrets redacted, the run time, and the error for failed calls. Strings over 32 KiB are cut in the log after redaction. The model's view of the result is unchanged. Re-run `actward wrap claude` to add the hooks to an existing setup; `actward doctor` reports when they are missing.
- Remembered approvals can be revoked: `actward grants` lists the current project's grants, `actward grants --revoke <id>` removes one, and the dashboard's Policy page has a Revoke button (`DELETE /api/policy/grants/{id}`).
- Release: the npm publish job now fails when it cannot publish, instead of skipping with a warning, and checks the package is visible on npm afterwards. It authenticates with `NPM_TOKEN` or, without it, npm trusted publishing.

## 0.1.0 (2026-11-30)

First release.

- `actward run`: stdio MCP proxy with byte-exact pass-through for allowed calls, `isError` results for denied calls, and held calls for `ask`.
- Policy: YAML rules with `allow` / `ask` / `deny`, most restrictive match wins, user + project files (project can only tighten), hot reload, `policy check`.
- `actward hook`: Claude Code `PreToolUse` hook for built-in tools.
- `actward wrap claude` / `unwrap claude`, with backups.
- Tool pinning with `on_tool_change: warn | ask | deny`.
- Secret redaction in the audit log, the live feed and (optionally) tool results.
- `actward serve`: local dashboard with live feed, approvals ("approve and remember"), sessions, full-text search, pinned tools and policy view.
- `actward logs`, `doctor`, `init` (balanced / strict / observe templates), `pins`.
- Audit writes are batched on a background thread: about 0.07 ms added per allowed MCP call.
- npm launcher `@layfate/actward` that downloads and verifies the native binary.
