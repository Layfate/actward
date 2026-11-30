import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import type { ReactNode } from "react";
import { api, streamUrl } from "./api";
import type { ApprovalRow, BusMsg, EventRow, Stats } from "./types";

const MAX_EVENTS = 1000;

type Connection = "connecting" | "live" | "offline" | "unauthorized";

interface LiveState {
  events: EventRow[]; // newest first
  pending: ApprovalRow[]; // oldest first
  stats: Stats | null;
  connection: Connection;
  pinsVersion: number;
  decide: (id: string, approve: boolean, remember?: boolean) => Promise<void>;
  refresh: () => void;
}

const LiveContext = createContext<LiveState | null>(null);

export function useLive(): LiveState {
  const ctx = useContext(LiveContext);
  if (!ctx) throw new Error("useLive outside LiveProvider");
  return ctx;
}

function notify(a: ApprovalRow) {
  if (!document.hidden || typeof Notification === "undefined" || Notification.permission !== "granted") return;
  const n = new Notification(`AgentGate: approve ${a.tool}?`, {
    body: `${a.server_name ?? "Claude Code"} wants to run ${a.tool}`,
    tag: a.id,
    icon: "/favicon.png",
  });
  n.onclick = () => {
    window.focus();
    n.close();
  };
}

export function LiveProvider({ children }: { children: ReactNode }) {
  const [events, setEvents] = useState<EventRow[]>([]);
  const [pending, setPending] = useState<ApprovalRow[]>([]);
  const [stats, setStats] = useState<Stats | null>(null);
  const [connection, setConnection] = useState<Connection>("connecting");
  const [pinsVersion, setPinsVersion] = useState(0);
  const statsTimer = useRef<number | undefined>(undefined);

  const loadStats = useCallback(() => {
    api<Stats>("/stats").then(setStats).catch(() => {});
  }, []);

  // Coalesce stats refreshes while events stream in.
  const scheduleStats = useCallback(() => {
    if (statsTimer.current !== undefined) return;
    statsTimer.current = window.setTimeout(() => {
      statsTimer.current = undefined;
      loadStats();
    }, 1000);
  }, [loadStats]);

  const refresh = useCallback(() => {
    api<EventRow[]>("/events?limit=300")
      .then(setEvents)
      .catch(() => {});
    api<ApprovalRow[]>("/approvals?status=pending")
      .then(setPending)
      .catch(() => {});
    loadStats();
  }, [loadStats]);

  useEffect(() => {
    let es: EventSource | null = null;
    let retry: number | undefined;
    let closed = false;

    const connect = () => {
      setConnection("connecting");
      es = new EventSource(streamUrl());
      es.addEventListener("hello", () => {
        setConnection("live");
        refresh();
      });
      es.onmessage = (m) => {
        const msg = JSON.parse(m.data) as BusMsg;
        switch (msg.type) {
          case "events":
            setEvents((prev) => {
              const known = new Set(prev.map((e) => e.id));
              const fresh = msg.events.filter((e) => !known.has(e.id)).reverse();
              return [...fresh, ...prev].slice(0, MAX_EVENTS);
            });
            if (msg.events.some((e) => e.kind.startsWith("tools_"))) setPinsVersion((v) => v + 1);
            scheduleStats();
            break;
          case "approval_added":
            setPending((prev) => (prev.some((p) => p.id === msg.approval.id) ? prev : [...prev, msg.approval]));
            notify(msg.approval);
            break;
          case "approval_resolved":
            setPending((prev) => prev.filter((p) => p.id !== msg.id));
            break;
          case "pins_changed":
            setPinsVersion((v) => v + 1);
            break;
        }
      };
      es.onerror = () => {
        es?.close();
        if (closed) return;
        // Distinguish a wrong token from a stopped daemon.
        api("/stats")
          .then(() => setConnection("offline"))
          .catch((err) => setConnection(err?.status === 401 ? "unauthorized" : "offline"));
        retry = window.setTimeout(connect, 2000);
      };
    };
    connect();
    return () => {
      closed = true;
      es?.close();
      window.clearTimeout(retry);
    };
  }, [refresh, scheduleStats]);

  const decide = useCallback(async (id: string, approve: boolean, remember = false) => {
    setPending((prev) => prev.filter((p) => p.id !== id));
    try {
      await api(`/approvals/${id}`, { method: "POST", body: { approve, remember } });
    } catch {
      // Already decided or timed out: refresh to show the truth.
      api<ApprovalRow[]>("/approvals?status=pending").then(setPending).catch(() => {});
    }
  }, []);

  const value = useMemo(
    () => ({ events, pending, stats, connection, pinsVersion, decide, refresh }),
    [events, pending, stats, connection, pinsVersion, decide, refresh],
  );
  return <LiveContext.Provider value={value}>{children}</LiveContext.Provider>;
}
