# 3. SQLite (WAL) as the audit log, written off the request path

Status: accepted

## Context

Many short-lived writers (one proxy per server, one hook process per built-in tool call) and one long-lived reader (the dashboard) share the audit log. It has to survive crashes, support full-text search, and add as little latency to tool calls as possible.

## Decision

- One SQLite database, `~/.agentgate/audit.db`, in WAL mode with `synchronous=NORMAL`, plus an FTS5 index over tool names and payloads.
- Payloads are redacted before they are written.
- The proxy writes events on a dedicated thread that batches whatever is queued into one transaction. The request path only pushes to a channel. When an approval needs the event's id, the proxy waits for that one write.
- The WAL is persistent (`SQLITE_FCNTL_PERSIST_WAL`). Otherwise every hook process recreates and deletes the `-wal`/`-shm` files, which cost about 10 ms per call on Windows.
- The daemon follows new events by polling `id > last_id`. It does not need a notification channel from the writers.

## Consequences

- Added latency per allowed MCP call dropped from 0.53 ms median / 19 ms p99 (synchronous writes, including occasional checkpoints) to 0.07 ms / 0.09 ms.
- A crash can lose the last batch of events that was queued but not yet committed: at most a few milliseconds of events. That is acceptable for an audit log of a local tool; decisions are enforced before logging, not after.
- The hook still writes synchronously, because it is a one-shot process. When the daemon is running, its open connection keeps the WAL warm and the hook takes about 16 ms. Without it, the last connection's checkpoint on close brings it to about 30 ms.
