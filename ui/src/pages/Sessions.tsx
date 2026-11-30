import { useEffect, useState } from "react";
import { api } from "../api";
import { EventDetail, EventTable, Empty, useTick } from "../components";
import { ago, dateTime, shortPath } from "../format";
import { useLive } from "../live";
import type { EventRow, SessionRow } from "../types";

/** MCP sessions end when the server exits. Claude Code sessions never send
 * an end event, so treat them as live while events keep arriving. */
function isLive(s: SessionRow, now: number): boolean {
  if (s.ended_at) return false;
  if (s.source === "mcp") return true;
  return now - (s.last_event_at ?? s.started_at) < 10 * 60 * 1000;
}

export function Sessions({ id }: { id?: string }) {
  const { events: live } = useLive();
  const [sessions, setSessions] = useState<SessionRow[] | null>(null);
  const [events, setEvents] = useState<EventRow[]>([]);
  const [selected, setSelected] = useState<EventRow | null>(null);
  const now = useTick(15_000);

  // Refresh the list when new events arrive (throttled by the stream).
  const latest = live[0]?.id;
  useEffect(() => {
    api<SessionRow[]>("/sessions?limit=200").then(setSessions).catch(() => setSessions([]));
  }, [latest]);

  useEffect(() => {
    setSelected(null);
    if (!id) return setEvents([]);
    api<EventRow[]>(`/sessions/${encodeURIComponent(id)}/events?limit=5000`).then(setEvents).catch(() => setEvents([]));
  }, [id, latest]);

  const current = sessions?.find((s) => s.id === id);
  return (
    <div className="page split">
      <aside className="session-list" aria-label="Sessions">
        <header className="page-head compact">
          <h1>Sessions</h1>
        </header>
        {sessions === null ? (
          <div className="muted pad">Loading…</div>
        ) : sessions.length === 0 ? (
          <Empty title="No sessions yet" />
        ) : (
          sessions.map((s) => (
            <a key={s.id} href={`#/sessions/${s.id}`} className={`session-item ${s.id === id ? "active" : ""}`}>
              <div className="session-top">
                <span className={`dot ${isLive(s, now) ? "dot-live" : ""}`} />
                <span className="session-name">{s.server_name ?? "Claude Code built-ins"}</span>
                <span className="muted small">{ago(s.last_event_at ?? s.started_at, now)}</span>
              </div>
              <div className="session-meta muted small">
                <span>{shortPath(s.cwd, 2) || "—"}</span>
                <span>
                  {s.tool_calls} calls{s.denied ? ` · ${s.denied} blocked` : ""}
                </span>
              </div>
            </a>
          ))
        )}
      </aside>
      <section className="session-detail">
        {!current ? (
          <Empty title="Pick a session">Each MCP server process and each Claude Code session is one session.</Empty>
        ) : (
          <>
            <header className="page-head">
              <div>
                <h1>{current.server_name ?? "Claude Code built-in tools"}</h1>
                <p className="muted small">
                  {current.source === "mcp" ? "MCP server" : `Claude Code session ${current.agent_session_id ?? ""}`} ·
                  started {dateTime(current.started_at)}
                  {current.ended_at && ` · ended ${dateTime(current.ended_at)}`}
                  {current.exit_code != null && ` · exit ${current.exit_code}`}
                </p>
                {current.cwd && <p className="mono small muted">{current.cwd}</p>}
                {current.command && <p className="mono small muted">$ {current.command}</p>}
              </div>
              <div className="session-counts">
                <b>{current.tool_calls}</b> calls · <b className="deny-text">{current.denied}</b> blocked
              </div>
            </header>
            {events.length === 0 ? (
              <Empty title="No events in this session" />
            ) : (
              <EventTable events={[...events].reverse()} onSelect={setSelected} selected={selected?.id} />
            )}
          </>
        )}
      </section>
      {selected && <EventDetail event={selected} onClose={() => setSelected(null)} />}
    </div>
  );
}
