import { describe as group, expect, it } from "vitest";
import { ago, describe, duration, shortPath, summarizeArgs, truncate } from "./format";
import type { EventRow } from "./types";

function result(is_error: boolean, payload: Record<string, unknown>): EventRow {
  return {
    id: 1,
    session_id: "s",
    ts: 0,
    kind: "tool_result",
    source: "builtin",
    server_name: null,
    request_id: null,
    tool: "Bash",
    decision: null,
    rule_ids: [],
    duration_ms: null,
    is_error,
    payload,
  };
}

group("format", () => {
  it("summarizes the most useful argument", () => {
    expect(summarizeArgs({ description: "x", command: "git   push\n--force" })).toBe("git push --force");
    expect(summarizeArgs({ file_path: "/a/b.ts", content: "..." })).toBe("/a/b.ts");
    expect(summarizeArgs({})).toBe("");
    expect(summarizeArgs({ n: 1 })).toBe('{"n":1}');
  });

  it("shortens paths", () => {
    expect(shortPath("C:\\Users\\me\\code\\repo")).toBe("…/code/repo");
    expect(shortPath("/repo")).toBe("repo");
  });

  it("formats durations and ages", () => {
    expect(duration(42)).toBe("42 ms");
    expect(duration(1500)).toBe("1.5 s");
    expect(ago(1000, 3000)).toBe("just now");
    expect(ago(0, 90_000)).toBe("2m ago");
  });

  it("describes tool results", () => {
    expect(describe(result(false, { result: {}, redactions: 2 }))).toBe("returned · 2 secret(s) redacted");
    expect(describe(result(true, { error: { code: -32000 } }))).toBe("returned an error");
    expect(describe(result(true, { error: "Exit code 1\nError: Cannot find module", interrupted: false }))).toBe(
      "failed · Exit code 1",
    );
    expect(describe(result(true, { error: "aborted", interrupted: true }))).toBe("interrupted");
    expect(describe(result(false, { result: {}, truncated: 1 }))).toBe("returned · truncated in the log");
  });

  it("truncates", () => {
    expect(truncate("abcdef", 4)).toBe("abc…");
    expect(truncate("abc", 4)).toBe("abc");
  });
});
