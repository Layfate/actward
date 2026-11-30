import { useEffect, useState } from "react";
import type { ReactNode } from "react";
import { clock, describe, duration, origin } from "./format";
import type { Decision, EventRow } from "./types";

export function DecisionBadge({ decision }: { decision: Decision | string | null }) {
  if (!decision) return null;
  const label = decision === "allow" ? "allowed" : decision === "deny" ? "blocked" : decision === "ask" ? "ask" : decision;
  return <span className={`badge badge-${decision}`}>{label}</span>;
}

export function KindTag({ kind }: { kind: string }) {
  const label: Record<string, string> = {
    tool_call: "call",
    tool_result: "result",
    approval: "approval",
    tools_pinned: "pinned",
    tools_changed: "changed",
    tools_list: "tools",
    server_start: "start",
    server_exit: "exit",
    malformed: "malformed",
    error: "error",
  };
  return <span className={`kind kind-${kind}`}>{label[kind] ?? kind}</span>;
}

export function SourceTag({ e }: { e: Pick<EventRow, "source" | "server_name"> }) {
  return (
    <span className={`source source-${e.source ?? "x"}`} title={e.source === "mcp" ? "MCP server" : "Built-in tool"}>
      {origin(e)}
    </span>
  );
}

export function JsonView({ value }: { value: unknown }) {
  const text = JSON.stringify(value, null, 2) ?? "";
  // Highlight redaction markers so they stand out.
  const parts = text.split(/(\[REDACTED:[a-z0-9-]+:[0-9a-f]{4}\])/g);
  return (
    <pre className="json">
      {parts.map((p, i) =>
        p.startsWith("[REDACTED:") ? (
          <mark key={i} className="redacted" title="Secret removed by AgentGate">
            {p}
          </mark>
        ) : (
          p
        ),
      )}
    </pre>
  );
}

export function Empty({ title, children }: { title: string; children?: ReactNode }) {
  return (
    <div className="empty">
      <div className="empty-title">{title}</div>
      {children && <div className="empty-body">{children}</div>}
    </div>
  );
}

export function EventTable({
  events,
  onSelect,
  selected,
  showSession = false,
}: {
  events: EventRow[];
  onSelect?: (e: EventRow) => void;
  selected?: number | null;
  showSession?: boolean;
}) {
  return (
    <div className="table-wrap">
      <table className="events">
        <thead>
          <tr>
            <th className="col-time">Time</th>
            <th className="col-kind">Kind</th>
            <th className="col-origin">From</th>
            <th className="col-tool">Tool</th>
            <th className="col-decision">Decision</th>
            <th>Details</th>
            <th className="col-dur">Took</th>
          </tr>
        </thead>
        <tbody>
          {events.map((e) => (
            <tr
              key={e.id}
              className={`row-${e.decision ?? "none"} ${e.is_error ? "row-error" : ""} ${selected === e.id ? "selected" : ""}`}
              onClick={() => onSelect?.(e)}
            >
              <td className="col-time mono">{clock(e.ts)}</td>
              <td className="col-kind">
                <KindTag kind={e.kind} />
              </td>
              <td className="col-origin">
                <SourceTag e={e} />
              </td>
              <td className="col-tool mono">{e.tool}</td>
              <td className="col-decision">
                {e.kind === "tool_call" && <DecisionBadge decision={e.decision} />}
              </td>
              <td className="col-details">
                <span className="details">{describe(e)}</span>
                {e.rule_ids.length > 0 && e.kind === "tool_call" && e.decision !== "allow" && (
                  <span className="rules">{e.rule_ids[0]}</span>
                )}
                {showSession && <span className="session-ref mono">{e.session_id.slice(-6)}</span>}
              </td>
              <td className="col-dur mono">{duration(e.duration_ms)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

export function EventDetail({ event, onClose }: { event: EventRow; onClose: () => void }) {
  useEffect(() => {
    const onKey = (k: KeyboardEvent) => k.key === "Escape" && onClose();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);
  return (
    <aside className="drawer" aria-label="Event details">
      <header className="drawer-head">
        <div>
          <div className="drawer-title">
            <KindTag kind={event.kind} /> <span className="mono">{event.tool ?? event.kind}</span>{" "}
            {event.kind === "tool_call" && <DecisionBadge decision={event.decision} />}
          </div>
          <div className="muted small">
            {new Date(event.ts).toLocaleString()} · <SourceTag e={event} /> · event #{event.id}
          </div>
        </div>
        <button className="icon-btn" onClick={onClose} aria-label="Close">
          ✕
        </button>
      </header>
      {event.rule_ids.length > 0 && (
        <div className="kv">
          <span>Rules</span>
          <span>
            {event.rule_ids.map((r) => (
              <code key={r} className="rule-chip">
                {r}
              </code>
            ))}
          </span>
        </div>
      )}
      {event.request_id && (
        <div className="kv">
          <span>Request</span>
          <code>{event.request_id}</code>
        </div>
      )}
      <div className="kv">
        <span>Session</span>
        <a className="mono" href={`#/sessions/${event.session_id}`}>
          {event.session_id}
        </a>
      </div>
      <JsonView value={event.payload} />
    </aside>
  );
}

/** Re-render every `ms` so relative times stay fresh. */
export function useTick(ms: number): number {
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    const t = window.setInterval(() => setNow(Date.now()), ms);
    return () => window.clearInterval(t);
  }, [ms]);
  return now;
}
