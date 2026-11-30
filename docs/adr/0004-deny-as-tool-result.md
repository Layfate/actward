# 4. Denied MCP calls return an `isError` tool result, not a JSON-RPC error

Status: accepted

## Context

When policy blocks an MCP `tools/call`, the proxy has to answer the agent itself. It can send a JSON-RPC error (`{"error": {...}}`) or a successful response that carries a tool result with `isError: true`.

Agents treat these differently. A JSON-RPC error looks like a broken server or a protocol bug, and some clients surface it as a crash or retry it. An `isError` tool result is what the MCP spec uses for "the tool ran and failed": the text goes to the model, which can read why and change course.

## Decision

Denied calls, unanswered approvals and calls that time out all return a normal response with `result.isError: true` and a text content block that says which rule decided and what the user can do ("ask the user to allow it", "start `agentgate serve`").

## Consequences

- The model sees a clear reason and usually adapts: it explains the block to the user or tries something else, instead of looping.
- The audit log records the real decision (`deny`, `timeout`, `unreachable`), so a blocked call is never confused with a tool failure.
