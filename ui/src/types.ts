export type Decision = "allow" | "ask" | "deny";
export type Source = "mcp" | "builtin";

export interface EventRow {
  id: number;
  session_id: string;
  ts: number;
  kind: string;
  source: Source | null;
  server_name: string | null;
  request_id: string | null;
  tool: string | null;
  decision: Decision | null;
  rule_ids: string[];
  duration_ms: number | null;
  is_error: boolean;
  payload: Record<string, unknown>;
}

export interface SessionRow {
  id: string;
  source: Source;
  server_name: string | null;
  agent: string | null;
  agent_session_id: string | null;
  cwd: string | null;
  command: string | null;
  started_at: number;
  ended_at: number | null;
  exit_code: number | null;
  event_count: number;
  tool_calls: number;
  denied: number;
  last_event_at: number | null;
}

export interface ApprovalRow {
  id: string;
  event_id: number | null;
  session_id: string | null;
  source: Source;
  server_name: string | null;
  tool: string;
  args: unknown;
  rule_ids: string[];
  reason: string | null;
  cwd: string | null;
  status: string;
  created_at: number;
  expires_at: number;
  decided_at: number | null;
  remembered: boolean;
}

export interface Stats {
  stats: {
    sessions: number;
    tool_calls_24h: number;
    denied_24h: number;
    asked_24h: number;
    redactions_24h: number;
  };
  pending: number;
}

export interface PinRow {
  server_name: string;
  tool: string;
  hash: string;
  definition: { name?: string; description?: string; inputSchema?: unknown };
  at: number;
}

export interface ServerPins {
  server: string;
  pinned: PinRow[];
  seen: PinRow[];
  diff: { added: string[]; removed: string[]; changed: string[] };
}

export interface PolicyRule {
  id: string;
  decision: Decision;
  reason: string | null;
  layer: "user" | "project" | "grants";
  match: Record<string, unknown>;
}

export interface PolicyView {
  error?: string;
  project_root?: string;
  files?: { layer: string; path: string; exists: boolean }[];
  settings?: Record<string, unknown>;
  ignored_settings?: string[];
  rules?: PolicyRule[];
  grants?: { id: string; match: Record<string, unknown> }[];
  projects: string[];
}

export type BusMsg =
  | { type: "events"; events: EventRow[] }
  | { type: "approval_added"; approval: ApprovalRow }
  | { type: "approval_resolved"; id: string; status: string; remembered: boolean }
  | { type: "pins_changed"; server: string };
