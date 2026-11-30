import { useEffect, useMemo, useState } from "react";
import { EventDetail, EventTable, Empty, JsonView, SourceTag, useTick } from "../components";
import { useLive } from "../live";
import { shortPath } from "../format";
import type { ApprovalRow, EventRow } from "../types";

type Filter = "calls" | "blocked" | "asked" | "errors" | "all";

const FILTERS: { id: Filter; label: string; test: (e: EventRow) => boolean }[] = [
  { id: "calls", label: "Tool calls", test: (e) => e.kind === "tool_call" },
  { id: "blocked", label: "Blocked", test: (e) => e.kind === "tool_call" && e.decision === "deny" },
  { id: "asked", label: "Asked", test: (e) => e.kind === "approval" || (e.kind === "tool_call" && e.decision === "ask") },
  { id: "errors", label: "Errors & changes", test: (e) => e.is_error || e.kind === "tools_changed" },
  { id: "all", label: "Everything", test: () => true },
];

export function Live() {
  const { events, pending, stats, decide } = useLive();
  const [filter, setFilter] = useState<Filter>("calls");
  const [selected, setSelected] = useState<EventRow | null>(null);
  const [paused, setPaused] = useState<EventRow[] | null>(null);

  const shown = useMemo(() => {
    const f = FILTERS.find((x) => x.id === filter)!;
    return (paused ?? events).filter(f.test);
  }, [events, filter, paused]);

  // Keyboard: a = approve oldest pending, d = deny it.
  useEffect(() => {
    const onKey = (k: KeyboardEvent) => {
      if (k.target instanceof HTMLInputElement || k.target instanceof HTMLTextAreaElement) return;
      const first = pending[0];
      if (!first) return;
      if (k.key === "a") decide(first.id, true);
      if (k.key === "d") decide(first.id, false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [pending, decide]);

  const s = stats?.stats;
  return (
    <div className="page">
      <header className="page-head">
        <div>
          <h1>Live</h1>
          <p className="muted">Every tool call your agents make, as it happens.</p>
        </div>
      </header>

      <section className="stats" aria-label="Last 24 hours">
        <Stat label="Tool calls" value={s?.tool_calls_24h} hint="last 24 h" />
        <Stat label="Blocked" value={s?.denied_24h} tone="deny" hint="by policy" />
        <Stat label="Needed approval" value={s?.asked_24h} tone="ask" hint="last 24 h" />
        <Stat label="Secrets redacted" value={s?.redactions_24h} tone="accent" hint="in logged events" />
        <Stat label="Waiting for you" value={pending.length} tone={pending.length ? "ask" : undefined} hint="right now" />
      </section>

      {pending.length > 0 && (
        <section className="pending" aria-label="Pending approvals">
          <div className="section-head">
            <h2>Waiting for approval</h2>
            <span className="muted small">
              <kbd>A</kbd> approve · <kbd>D</kbd> deny the oldest
            </span>
            <NotifyButton />
          </div>
          {pending.map((a) => (
            <ApprovalCard key={a.id} a={a} onDecide={decide} />
          ))}
        </section>
      )}

      <section className="feed">
        <div className="section-head">
          <div className="chips" role="tablist">
            {FILTERS.map((f) => (
              <button
                key={f.id}
                role="tab"
                aria-selected={filter === f.id}
                className={`chip ${filter === f.id ? "active" : ""}`}
                onClick={() => setFilter(f.id)}
              >
                {f.label}
              </button>
            ))}
          </div>
          <button className="btn ghost" onClick={() => setPaused(paused ? null : events)}>
            {paused ? "▶ Resume" : "❚❚ Pause"}
          </button>
        </div>
        {shown.length === 0 ? (
          <Empty title={events.length ? "Nothing matches this filter" : "No tool calls yet"}>
            {!events.length && (
              <>
                Run <code>agentgate wrap claude</code> in a project, restart Claude Code, and its tool calls will stream
                in here.
              </>
            )}
          </Empty>
        ) : (
          <EventTable events={shown} onSelect={setSelected} selected={selected?.id} />
        )}
      </section>
      {selected && <EventDetail event={selected} onClose={() => setSelected(null)} />}
    </div>
  );
}

function Stat({ label, value, tone, hint }: { label: string; value?: number; tone?: string; hint: string }) {
  return (
    <div className={`stat ${tone ? `stat-${tone}` : ""}`}>
      <div className="stat-label">{label}</div>
      <div className="stat-value">{value ?? "–"}</div>
      <div className="stat-hint">{hint}</div>
    </div>
  );
}

function ApprovalCard({ a, onDecide }: { a: ApprovalRow; onDecide: (id: string, ok: boolean, remember?: boolean) => void }) {
  const now = useTick(1000);
  const left = Math.max(0, Math.round((a.expires_at - now) / 1000));
  const total = Math.max(1, Math.round((a.expires_at - a.created_at) / 1000));
  return (
    <article className="approval">
      <div className="approval-main">
        <div className="approval-title">
          <SourceTag e={{ source: a.source, server_name: a.server_name }} />
          <span className="mono tool-name">{a.tool}</span>
          {a.rule_ids.map((r) => (
            <code key={r} className="rule-chip">
              {r}
            </code>
          ))}
        </div>
        {a.reason && <div className="approval-reason">{a.reason}</div>}
        <JsonView value={a.args} />
        {a.cwd && <div className="muted small">in {shortPath(a.cwd, 3)}</div>}
      </div>
      <div className="approval-side">
        <div className="countdown" title="Denied automatically when this runs out">
          <div className="countdown-bar" style={{ width: `${(left / total) * 100}%` }} />
          <span>{left}s</span>
        </div>
        <button className="btn approve" onClick={() => onDecide(a.id, true)}>
          Approve
        </button>
        <button className="btn deny" onClick={() => onDecide(a.id, false)}>
          Deny
        </button>
        <button
          className="btn ghost small"
          onClick={() => onDecide(a.id, true, true)}
          title={
            a.source === "builtin" && a.tool === "Bash"
              ? "Approve this exact command from now on in this project"
              : "Approve this tool from now on in this project"
          }
        >
          Always allow
        </button>
      </div>
    </article>
  );
}

function NotifyButton() {
  const [perm, setPerm] = useState(typeof Notification === "undefined" ? "unsupported" : Notification.permission);
  if (perm !== "default") return null;
  return (
    <button className="btn ghost small" onClick={() => Notification.requestPermission().then(setPerm)}>
      Notify me in the background
    </button>
  );
}
