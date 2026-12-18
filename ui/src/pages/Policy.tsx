import { useEffect, useState } from "react";
import { api } from "../api";
import { DecisionBadge, Empty } from "../components";
import type { Decision, PolicyView } from "../types";

interface TestResult {
  evaluation: { decision: Decision; rule_ids: string[]; reason: string | null; defaulted: boolean; granted_by: string | null };
  deciding_rule: string;
  summary: string;
}

export function Policy() {
  const [cwd, setCwd] = useState<string>("");
  const [view, setView] = useState<PolicyView | null>(null);
  const [version, setVersion] = useState(0);
  const [revokeError, setRevokeError] = useState<string | null>(null);

  const revoke = async (id: string) => {
    setRevokeError(null);
    try {
      await api(`/policy/grants/${encodeURIComponent(id)}${cwd ? `?cwd=${encodeURIComponent(cwd)}` : ""}`, {
        method: "DELETE",
      });
    } catch (e) {
      setRevokeError(`Could not revoke ${id}: ${String((e as Error).message)}`);
    }
    setVersion((v) => v + 1);
  };

  useEffect(() => {
    api<PolicyView>(`/policy${cwd ? `?cwd=${encodeURIComponent(cwd)}` : ""}`)
      .then((v) => {
        setView(v);
        if (!cwd && v.projects[0]) setCwd(v.projects[0]);
      })
      .catch((e) => setView({ error: String(e.message ?? e), projects: [] }));
  }, [cwd, version]);

  return (
    <div className="page">
      <header className="page-head">
        <div>
          <h1>Policy</h1>
          <p className="muted">
            Rules from all files are combined, and the <b>most restrictive</b> match wins. Edit the YAML files; changes
            apply to running agents immediately.
          </p>
        </div>
        {view && view.projects.length > 0 && (
          <label className="select-label">
            Project
            <select value={cwd} onChange={(e) => setCwd(e.target.value)}>
              {view.projects.map((p) => (
                <option key={p} value={p}>
                  {p}
                </option>
              ))}
            </select>
          </label>
        )}
      </header>

      {!view ? (
        <div className="muted">Loading…</div>
      ) : view.error ? (
        <div className="banner banner-deny" role="alert">
          The policy for this project is invalid, so new tool calls fail closed: {view.error}
        </div>
      ) : (
        <>
          <section className="policy-files">
            {view.files?.map((f) => (
              <div key={f.path} className={`file ${f.exists ? "" : "missing"}`}>
                <span className={`layer layer-${f.layer}`}>{f.layer}</span>
                <span className="mono small">{f.path}</span>
                {!f.exists && <span className="muted small">not present</span>}
              </div>
            ))}
          </section>

          {view.ignored_settings && view.ignored_settings.length > 0 && (
            <div className="banner banner-warn">
              Ignored project settings (a project can only tighten your policy): {view.ignored_settings.join("; ")}
            </div>
          )}

          <section>
            <h2>Settings</h2>
            <div className="settings-grid">
              {Object.entries(view.settings ?? {}).map(([k, v]) => (
                <div key={k} className="setting">
                  <span className="muted small mono">{k}</span>
                  <span className="mono">{String(v)}</span>
                </div>
              ))}
            </div>
          </section>

          <section>
            <h2>Rules ({view.rules?.length ?? 0})</h2>
            {view.rules?.length ? (
              <div className="table-wrap">
                <table className="rules-table">
                  <thead>
                    <tr>
                      <th>Decision</th>
                      <th>Rule</th>
                      <th>From</th>
                      <th>Matches</th>
                    </tr>
                  </thead>
                  <tbody>
                    {view.rules.map((r) => (
                      <tr key={`${r.layer}-${r.id}`}>
                        <td>
                          <DecisionBadge decision={r.decision} />
                        </td>
                        <td>
                          <div className="mono">{r.id}</div>
                          {r.reason && <div className="muted small">{r.reason}</div>}
                        </td>
                        <td>
                          <span className={`layer layer-${r.layer}`}>{r.layer}</span>
                        </td>
                        <td>
                          <MatchView m={r.match} />
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            ) : (
              <Empty title="No rules">Everything is allowed and logged. Run <code>actward init</code> for a starter policy.</Empty>
            )}
          </section>

          {view.grants && view.grants.length > 0 && (
            <section>
              <h2>Remembered approvals ({view.grants.length})</h2>
              <p className="muted small">
                Created by "Always allow". They answer "ask" rules only and never override a deny. Revoking one makes
                matching calls ask again.
              </p>
              {revokeError && <div className="banner banner-deny">{revokeError}</div>}
              {view.grants.map((g) => (
                <div key={g.id} className="grant">
                  <code>{g.id}</code> <MatchView m={g.match} />
                  <button className="btn ghost small grant-revoke" onClick={() => revoke(g.id)} title="Ask again for matching calls">
                    Revoke
                  </button>
                </div>
              ))}
            </section>
          )}

          <TestCall cwd={cwd} />
        </>
      )}
    </div>
  );
}

function MatchView({ m }: { m: Record<string, unknown> }) {
  return (
    <div className="match">
      {Object.entries(m).map(([k, v]) => (
        <span key={k} className="match-part">
          <span className="muted">{k}</span>{" "}
          <span className="mono">{typeof v === "string" ? v : JSON.stringify(v)}</span>
        </span>
      ))}
    </div>
  );
}

function TestCall({ cwd }: { cwd: string }) {
  const [source, setSource] = useState<"builtin" | "mcp">("builtin");
  const [server, setServer] = useState("");
  const [tool, setTool] = useState("Bash");
  const [args, setArgs] = useState('{"command": "git push --force"}');
  const [result, setResult] = useState<TestResult | null>(null);
  const [error, setError] = useState<string | null>(null);

  const run = async () => {
    setError(null);
    let parsed: unknown;
    try {
      parsed = args.trim() ? JSON.parse(args) : {};
    } catch {
      return setError("Arguments must be JSON");
    }
    try {
      setResult(
        await api<TestResult>("/policy/test", {
          method: "POST",
          body: { cwd: cwd || undefined, source, server: source === "mcp" ? server || null : null, tool, args: parsed },
        }),
      );
    } catch (e) {
      setError(String((e as Error).message));
    }
  };

  return (
    <section className="test-call">
      <h2>Try a call</h2>
      <div className="test-form">
        <label>
          Source
          <select value={source} onChange={(e) => setSource(e.target.value as "builtin" | "mcp")}>
            <option value="builtin">Built-in tool</option>
            <option value="mcp">MCP server</option>
          </select>
        </label>
        {source === "mcp" && (
          <label>
            Server
            <input value={server} onChange={(e) => setServer(e.target.value)} placeholder="github" />
          </label>
        )}
        <label>
          Tool
          <input value={tool} onChange={(e) => setTool(e.target.value)} />
        </label>
        <label className="grow">
          Arguments (JSON)
          <textarea rows={3} value={args} onChange={(e) => setArgs(e.target.value)} spellCheck={false} />
        </label>
        <button className="btn primary" onClick={run}>
          Evaluate
        </button>
      </div>
      {error && <div className="banner banner-deny">{error}</div>}
      {result && (
        <div className={`test-result result-${result.evaluation.decision}`}>
          <DecisionBadge decision={result.evaluation.decision} /> <b>{result.summary}</b> by{" "}
          <code>{result.deciding_rule}</code>
          {result.evaluation.rule_ids.length > 1 && (
            <span className="muted"> · also matched {result.evaluation.rule_ids.slice(1).join(", ")}</span>
          )}
          {result.evaluation.granted_by && <span className="muted"> · remembered approval {result.evaluation.granted_by}</span>}
          {result.evaluation.reason && <div className="muted small">{result.evaluation.reason}</div>}
        </div>
      )}
    </section>
  );
}
