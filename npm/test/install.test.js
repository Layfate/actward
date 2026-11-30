"use strict";
const test = require("node:test");
const assert = require("node:assert");
const crypto = require("node:crypto");
const fs = require("node:fs");
const http = require("node:http");
const os = require("node:os");
const path = require("node:path");
const { targetFor, assetName, binaryPath, parseSums, download } = require("../lib/install.js");

test("maps supported platforms to release targets", () => {
  assert.strictEqual(targetFor("win32", "x64"), "x86_64-pc-windows-msvc");
  assert.strictEqual(targetFor("darwin", "arm64"), "aarch64-apple-darwin");
  assert.strictEqual(targetFor("linux", "x64"), "x86_64-unknown-linux-musl");
  assert.strictEqual(targetFor("linux", "ia32"), null);
  assert.strictEqual(assetName("x86_64-pc-windows-msvc"), "agentgate-x86_64-pc-windows-msvc.exe");
  assert.strictEqual(assetName("aarch64-apple-darwin"), "agentgate-aarch64-apple-darwin");
});

test("caches under AGENTGATE_HOME, per version", () => {
  const p = binaryPath("1.2.3", "linux", { AGENTGATE_HOME: "/h" });
  assert.strictEqual(p, path.join("/h", "bin", "v1.2.3", "agentgate"));
  assert.ok(binaryPath("1.2.3", "win32", { AGENTGATE_HOME: "/h" }).endsWith("agentgate.exe"));
});

test("parses sha256sum output in text and binary mode", () => {
  const a = "a".repeat(64);
  const b = "B".repeat(64);
  const sums = parseSums(`${a}  agentgate-x\n${b} *agentgate-y.exe\r\nnot a line\n`);
  assert.deepStrictEqual(sums, { "agentgate-x": a, "agentgate-y.exe": b.toLowerCase() });
});

function serve(files) {
  return new Promise((resolve) => {
    const server = http.createServer((req, res) => {
      const body = files[req.url];
      if (body === undefined) {
        res.writeHead(404).end();
      } else {
        res.writeHead(200).end(body);
      }
    });
    server.listen(0, "127.0.0.1", () => resolve(server));
  });
}

test("downloads, verifies and installs; rejects a tampered binary", async (t) => {
  const asset = assetName(targetFor("linux", "x64"));
  const good = Buffer.from("#!/bin/sh\necho hi\n");
  const sum = crypto.createHash("sha256").update(good).digest("hex");
  const server = await serve({
    "/v9.9.9/SHA256SUMS": `${sum}  ${asset}\n`,
    [`/v9.9.9/${asset}`]: good,
    "/v9.9.8/SHA256SUMS": `${sum}  ${asset}\n`,
    [`/v9.9.8/${asset}`]: Buffer.from("tampered"),
  });
  t.after(() => server.close());
  const env = { AGENTGATE_DOWNLOAD_BASE: `http://127.0.0.1:${server.address().port}` };
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "agentgate-npm-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));

  // Keep the test's own stderr quiet.
  const write = process.stderr.write;
  process.stderr.write = () => true;
  t.after(() => (process.stderr.write = write));

  const dest = path.join(dir, "v9.9.9", "agentgate");
  await download("9.9.9", dest, { platform: "linux", arch: "x64", env });
  assert.deepStrictEqual(fs.readFileSync(dest), good);

  const bad = path.join(dir, "v9.9.8", "agentgate");
  await assert.rejects(download("9.9.8", bad, { platform: "linux", arch: "x64", env }), /checksum mismatch/);
  assert.strictEqual(fs.existsSync(bad), false);
});
