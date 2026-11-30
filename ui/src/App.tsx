import { useEffect, useState } from "react";
import { LiveProvider, useLive } from "./live";
import { Live } from "./pages/Live";
import { Policy } from "./pages/Policy";
import { Search } from "./pages/Search";
import { Sessions } from "./pages/Sessions";
import { Tools } from "./pages/Tools";

interface Route {
  page: "live" | "sessions" | "search" | "tools" | "policy";
  id?: string;
  q?: string;
}

function parseHash(hash: string): Route {
  const [path, query] = hash.replace(/^#\/?/, "").split("?");
  const [page, id] = path.split("/");
  const q = new URLSearchParams(query ?? "").get("q") ?? "";
  switch (page) {
    case "sessions":
      return { page, id: id ? decodeURIComponent(id) : undefined };
    case "search":
      return { page, q };
    case "tools":
    case "policy":
      return { page };
    default:
      return { page: "live" };
  }
}

function useRoute(): Route {
  const [route, setRoute] = useState(() => parseHash(window.location.hash));
  useEffect(() => {
    const on = () => setRoute(parseHash(window.location.hash));
    window.addEventListener("hashchange", on);
    return () => window.removeEventListener("hashchange", on);
  }, []);
  return route;
}

export function App({ hasToken }: { hasToken: boolean }) {
  if (!hasToken) return <NoToken />;
  return (
    <LiveProvider>
      <Shell />
    </LiveProvider>
  );
}

function Shell() {
  const route = useRoute();
  const { pending, connection, stats } = useLive();
  const nav: { id: Route["page"]; label: string; icon: string; count?: number }[] = [
    { id: "live", label: "Live", icon: "◉", count: pending.length || undefined },
    { id: "sessions", label: "Sessions", icon: "≡" },
    { id: "search", label: "Search", icon: "⌕" },
    { id: "tools", label: "Tools", icon: "◇" },
    { id: "policy", label: "Policy", icon: "§" },
  ];

  useEffect(() => {
    document.title = pending.length ? `(${pending.length}) AgentGate` : "AgentGate";
  }, [pending.length]);

  return (
    <div className="shell">
      <nav className="sidebar" aria-label="Main">
        <a className="brand" href="#/live">
          <img src="/logo-mark.png" alt="" width={30} height={30} />
          <span>AgentGate</span>
        </a>
        <ul>
          {nav.map((n) => (
            <li key={n.id}>
              <a href={`#/${n.id}`} className={route.page === n.id ? "active" : ""} aria-current={route.page === n.id ? "page" : undefined}>
                <span className="nav-icon" aria-hidden>
                  {n.icon}
                </span>
                {n.label}
                {n.count ? <span className="nav-count">{n.count}</span> : null}
              </a>
            </li>
          ))}
        </ul>
        <div className="sidebar-foot">
          <div className={`conn conn-${connection}`}>
            <span className="dot" />
            {connection === "live"
              ? "Connected"
              : connection === "connecting"
                ? "Connecting…"
                : connection === "unauthorized"
                  ? "Wrong token"
                  : "Daemon offline"}
          </div>
          {stats && <div className="muted small">{stats.stats.sessions} sessions logged</div>}
          <div className="muted tiny">Runs locally · nothing leaves this machine</div>
        </div>
      </nav>
      <main className="main">
        {connection === "unauthorized" && (
          <div className="banner banner-deny">
            The token is wrong or expired. Run <code>agentgate ui --open</code> to get a fresh link.
          </div>
        )}
        {connection === "offline" && (
          <div className="banner banner-warn">
            Lost connection to the daemon. Is <code>agentgate serve</code> still running? Retrying…
          </div>
        )}
        {route.page === "live" && <Live />}
        {route.page === "sessions" && <Sessions id={route.id} />}
        {route.page === "search" && <Search initial={route.q ?? ""} />}
        {route.page === "tools" && <Tools />}
        {route.page === "policy" && <Policy />}
      </main>
    </div>
  );
}

function NoToken() {
  return (
    <div className="no-token">
      <img src="/logo-mark.png" alt="" width={64} height={64} />
      <h1>AgentGate</h1>
      <p>This dashboard needs the link printed by the daemon, which includes an access token.</p>
      <pre>agentgate ui --open</pre>
    </div>
  );
}
