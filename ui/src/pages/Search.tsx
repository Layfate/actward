import { useEffect, useState } from "react";
import { api } from "../api";
import { EventDetail, EventTable, Empty } from "../components";
import type { EventRow } from "../types";

export function Search({ initial }: { initial: string }) {
  const [q, setQ] = useState(initial);
  const [results, setResults] = useState<EventRow[] | null>(null);
  const [selected, setSelected] = useState<EventRow | null>(null);

  useEffect(() => {
    const term = q.trim();
    if (!term) return setResults(null);
    const t = window.setTimeout(() => {
      history.replaceState(null, "", `#/search?q=${encodeURIComponent(term)}`);
      api<EventRow[]>(`/search?q=${encodeURIComponent(term)}&limit=300`)
        .then(setResults)
        .catch(() => setResults([]));
    }, 200);
    return () => window.clearTimeout(t);
  }, [q]);

  return (
    <div className="page">
      <header className="page-head">
        <div>
          <h1>Search</h1>
          <p className="muted">Full-text search over tool names, arguments and results in the audit log.</p>
        </div>
      </header>
      <input
        className="search-input"
        autoFocus
        placeholder="git push, .env, create_issue, a file name…"
        value={q}
        onChange={(e) => setQ(e.target.value)}
        aria-label="Search the audit log"
      />
      {results === null ? (
        <Empty title="Type to search">Words are matched exactly; results are newest first.</Empty>
      ) : results.length === 0 ? (
        <Empty title="No matches" />
      ) : (
        <>
          <div className="muted small result-count">{results.length} events</div>
          <EventTable events={results} onSelect={setSelected} selected={selected?.id} showSession />
        </>
      )}
      {selected && <EventDetail event={selected} onClose={() => setSelected(null)} />}
    </div>
  );
}
