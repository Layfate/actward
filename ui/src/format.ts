import type { EventRow } from "./types";

export function clock(ms: number): string {
  return new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
}

export function dateTime(ms: number): string {
  const d = new Date(ms);
  const today = new Date();
  const sameDay = d.toDateString() === today.toDateString();
  return sameDay ? clock(ms) : `${d.toLocaleDateString([], { month: "short", day: "numeric" })} ${clock(ms)}`;
}

export function ago(ms: number, now = Date.now()): string {
  const s = Math.max(0, Math.round((now - ms) / 1000));
  if (s < 5) return "just now";
  if (s < 60) return `${s}s ago`;
  const m = Math.round(s / 60);
  if (m < 60) return `${m}m ago`;
  const h = Math.round(m / 60);
  if (h < 48) return `${h}h ago`;
  return `${Math.round(h / 24)}d ago`;
}

export function duration(ms: number | null | undefined): string {
  if (ms == null) return "";
  if (ms < 1000) return `${ms} ms`;
  return `${(ms / 1000).toFixed(ms < 10_000 ? 1 : 0)} s`;
}

export function shortPath(p: string | null | undefined, keep = 2): string {
  if (!p) return "";
  const parts = p.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts.length <= keep ? parts.join("/") : `…/${parts.slice(-keep).join("/")}`;
}

/** One-line summary of tool arguments, most informative field first. */
export function summarizeArgs(args: unknown, max = 140): string {
  if (args == null || typeof args !== "object") return args == null ? "" : String(args);
  const obj = args as Record<string, unknown>;
  for (const key of ["command", "file_path", "path", "url", "query", "pattern", "title", "name"]) {
    const v = obj[key];
    if (typeof v === "string" && v) return truncate(v.replace(/\s+/g, " "), max);
  }
  const s = JSON.stringify(obj);
  return s === "{}" ? "" : truncate(s, max);
}

export function truncate(s: string, max: number): string {
  return s.length <= max ? s : `${s.slice(0, max - 1)}…`;
}

export function origin(e: Pick<EventRow, "source" | "server_name">): string {
  if (e.server_name) return e.server_name;
  return e.source === "builtin" ? "claude code" : (e.source ?? "");
}

/** A human description of a non-call event. */
export function describe(e: EventRow): string {
  const p = e.payload as Record<string, any>;
  switch (e.kind) {
    case "tool_call":
      return summarizeArgs(p.arguments);
    case "tool_result": {
      // MCP errors carry a JSON-RPC error object; built-in failures a string.
      const head = p.interrupted
        ? "interrupted"
        : e.is_error
          ? typeof p.error === "string" && p.error.trim()
            ? `failed · ${truncate(p.error.trim().split("\n")[0], 100)}`
            : "returned an error"
          : "returned";
      const notes = [p.redactions ? `${p.redactions} secret(s) redacted` : "", p.truncated ? "truncated in the log" : ""];
      return [head, ...notes].filter(Boolean).join(" · ");
    }
    case "approval":
      return `approval ${p.status ?? ""}${p.detail ? ` · ${p.detail}` : ""}`;
    case "tools_pinned":
      return `pinned ${p.count ?? 0} tools`;
    case "tools_list":
      return `listed ${p.count ?? 0} tools`;
    case "tools_changed": {
      const d = p.diff ?? {};
      const parts = [
        d.changed?.length ? `changed: ${d.changed.join(", ")}` : "",
        d.added?.length ? `added: ${d.added.join(", ")}` : "",
        d.removed?.length ? `removed: ${d.removed.join(", ")}` : "",
      ].filter(Boolean);
      return `tool definitions changed · ${parts.join(" · ")}`;
    }
    case "server_start":
      return `started · ${truncate(String(p.command ?? ""), 120)}`;
    case "server_exit":
      return `exited with code ${p.exit_code ?? "?"}`;
    case "malformed":
      return `non-JSON line ${p.direction === "agent_to_server" ? "from agent" : "from server"}`;
    case "error":
      return String(p.error ?? "error");
    default:
      return e.kind;
  }
}
