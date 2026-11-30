import { useEffect, useState } from "react";
import { api } from "../api";
import { Empty } from "../components";
import { dateTime } from "../format";
import { useLive } from "../live";
import type { PinRow, ServerPins } from "../types";

export function Tools() {
  const { pinsVersion } = useLive();
  const [servers, setServers] = useState<ServerPins[] | null>(null);
  const [busy, setBusy] = useState<string | null>(null);

  const load = () => api<ServerPins[]>("/pins").then(setServers).catch(() => setServers([]));
  useEffect(() => {
    load();
  }, [pinsVersion]);

  const accept = async (server: string) => {
    setBusy(server);
    try {
      await api(`/pins/${encodeURIComponent(server)}/accept`, { method: "POST" });
      await load();
    } finally {
      setBusy(null);
    }
  };

  const changed = servers?.filter((s) => s.diff.added.length + s.diff.changed.length + s.diff.removed.length > 0) ?? [];
  return (
    <div className="page">
      <header className="page-head">
        <div>
          <h1>Tools</h1>
          <p className="muted">
            The first time AgentGate sees an MCP server, it pins each tool's name, description and schema. If a server later
            changes a tool, for example to slip hidden instructions into its description, it shows up here.
          </p>
        </div>
      </header>
      {servers === null ? (
        <div className="muted">Loading…</div>
      ) : servers.length === 0 ? (
        <Empty title="No MCP servers seen yet">Tools are pinned the first time an agent lists them.</Empty>
      ) : (
        <>
          {changed.length > 0 && (
            <div className="banner banner-warn" role="alert">
              {changed.length} server{changed.length > 1 ? "s have" : " has"} changed tool definitions. Review the
              differences before accepting them.
            </div>
          )}
          <div className="server-grid">
            {servers.map((s) => (
              <ServerCard key={s.server} s={s} busy={busy === s.server} onAccept={() => accept(s.server)} />
            ))}
          </div>
        </>
      )}
    </div>
  );
}

function ServerCard({ s, busy, onAccept }: { s: ServerPins; busy: boolean; onAccept: () => void }) {
  const { added, changed, removed } = s.diff;
  const dirty = added.length + changed.length + removed.length > 0;
  const pinned = new Map(s.pinned.map((p) => [p.tool, p]));
  const seen = new Map(s.seen.map((p) => [p.tool, p]));
  const [open, setOpen] = useState(dirty);
  return (
    <article className={`server-card ${dirty ? "dirty" : ""}`}>
      <header className="server-head">
        <div>
          <h3 className="mono">{s.server}</h3>
          <div className="muted small">
            {s.pinned.length} tools pinned
            {s.pinned[0] && ` · ${dateTime(s.pinned[0].at)}`}
          </div>
        </div>
        {dirty ? <span className="badge badge-ask">changed</span> : <span className="badge badge-allow">unchanged</span>}
      </header>

      {dirty && (
        <div className="diff">
          {changed.map((t) => (
            <DiffRow key={t} label="changed" tool={t} before={pinned.get(t)} after={seen.get(t)} />
          ))}
          {added.map((t) => (
            <DiffRow key={t} label="added" tool={t} after={seen.get(t)} />
          ))}
          {removed.map((t) => (
            <DiffRow key={t} label="removed" tool={t} before={pinned.get(t)} />
          ))}
          <button className="btn" disabled={busy} onClick={onAccept}>
            {busy ? "Accepting…" : "I reviewed this, accept the new definitions"}
          </button>
        </div>
      )}

      <button className="link-btn" onClick={() => setOpen(!open)}>
        {open ? "Hide" : "Show"} all tools
      </button>
      {open && (
        <ul className="tool-list">
          {(s.seen.length ? s.seen : s.pinned).map((t) => (
            <li key={t.tool}>
              <span className="mono">{t.tool}</span>
              <span className="muted small">{t.definition.description}</span>
            </li>
          ))}
        </ul>
      )}
    </article>
  );
}

function DiffRow({ label, tool, before, after }: { label: string; tool: string; before?: PinRow; after?: PinRow }) {
  const b = before?.definition.description ?? "";
  const a = after?.definition.description ?? "";
  const schemaChanged = JSON.stringify(before?.definition.inputSchema) !== JSON.stringify(after?.definition.inputSchema);
  return (
    <div className="diff-row">
      <div>
        <span className={`kind kind-${label}`}>{label}</span> <span className="mono">{tool}</span>
        {label === "changed" && schemaChanged && <span className="muted small"> · input schema changed</span>}
      </div>
      {before && (b !== a || label === "removed") && <pre className="diff-old">− {b || "(no description)"}</pre>}
      {after && (b !== a || label === "added") && <pre className="diff-new">+ {a || "(no description)"}</pre>}
    </div>
  );
}
