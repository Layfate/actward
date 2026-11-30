import { describe as group, expect, it } from "vitest";
import { ago, duration, shortPath, summarizeArgs, truncate } from "./format";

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

  it("truncates", () => {
    expect(truncate("abcdef", 4)).toBe("abc…");
    expect(truncate("abc", 4)).toBe("abc");
  });
});
