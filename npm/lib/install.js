"use strict";
// Finds, downloads and verifies the Actward binary for this machine.
//
// stdout is never written to: `actward run` speaks MCP over stdio, so any
// stray byte would corrupt the protocol. Progress goes to stderr.

const crypto = require("node:crypto");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

const REPO = "Layfate/actward";

/** Rust target triple for a Node platform/arch pair, or null if unsupported. */
function targetFor(platform, arch) {
  const table = {
    "win32-x64": "x86_64-pc-windows-msvc",
    "win32-arm64": "aarch64-pc-windows-msvc",
    "darwin-x64": "x86_64-apple-darwin",
    "darwin-arm64": "aarch64-apple-darwin",
    "linux-x64": "x86_64-unknown-linux-musl",
    "linux-arm64": "aarch64-unknown-linux-musl",
  };
  return table[`${platform}-${arch}`] || null;
}

/** Release asset name of the bare binary for a target. */
function assetName(target) {
  return target.includes("windows") ? `actward-${target}.exe` : `actward-${target}`;
}

/** Same directory the Rust binary uses for its data (honours ACTWARD_HOME). */
function actwardHome(env = process.env) {
  return env.ACTWARD_HOME || path.join(os.homedir(), ".actward");
}

/**
 * Where the binary for `version` is cached. A stable path outside the npx
 * cache, because `actward wrap` writes the binary's absolute path into the
 * agent's config.
 */
function binaryPath(version, platform = process.platform, env = process.env) {
  const exe = platform === "win32" ? "actward.exe" : "actward";
  return path.join(actwardHome(env), "bin", `v${version}`, exe);
}

/**
 * Expected SHA-256 of each release asset, written into the package by the
 * npm publish workflow from GitHub's own per-asset digests. Shipping them
 * inside the package means a tampered download is caught even if the
 * release itself were modified.
 */
function bundledChecksums() {
  try {
    return JSON.parse(fs.readFileSync(path.join(__dirname, "..", "checksums.json"), "utf8"));
  } catch {
    return null;
  }
}

async function fetchOk(url) {
  const res = await fetch(url, { redirect: "follow" });
  if (!res.ok) throw new Error(`GET ${url} failed: HTTP ${res.status}`);
  return res;
}

/** Download, verify against the bundled checksum, and atomically install. */
async function download(version, dest, { platform = process.platform, arch = process.arch, env = process.env, checksums = bundledChecksums() } = {}) {
  const target = targetFor(platform, arch);
  if (!target) {
    throw new Error(
      `no prebuilt Actward binary for ${platform}-${arch}. ` +
        `Build from source: cargo install --git https://github.com/${REPO} actward`
    );
  }
  const base = (env.ACTWARD_DOWNLOAD_BASE || `https://github.com/${REPO}/releases/download`).replace(/\/$/, "");
  const asset = assetName(target);
  process.stderr.write(`actward: downloading ${asset} (v${version})…\n`);

  if (!checksums || checksums.version !== version) {
    throw new Error(
      `this package has no checksums for v${version}, so it will not download a binary. ` +
        `Install the published npm package, or set ACTWARD_BINARY to a binary you trust.`
    );
  }
  const expected = (checksums.assets || {})[asset];
  if (!expected) throw new Error(`no checksum for ${asset} in this package`);

  const body = Buffer.from(await (await fetchOk(`${base}/v${version}/${asset}`)).arrayBuffer());
  const actual = crypto.createHash("sha256").update(body).digest("hex");
  if (actual !== expected) {
    throw new Error(`checksum mismatch for ${asset}: expected ${expected}, got ${actual}. Refusing to run it.`);
  }

  fs.mkdirSync(path.dirname(dest), { recursive: true });
  const tmp = `${dest}.${process.pid}.tmp`;
  fs.writeFileSync(tmp, body, { mode: 0o755 });
  try {
    fs.renameSync(tmp, dest);
  } catch (e) {
    // Another process may have installed it first (e.g. two MCP servers
    // starting at once); that copy was verified too.
    fs.rmSync(tmp, { force: true });
    if (!fs.existsSync(dest)) throw e;
  }
  return dest;
}

/** Path to a runnable binary, downloading it on first use. */
async function ensureBinary(version, env = process.env) {
  if (env.ACTWARD_BINARY) return env.ACTWARD_BINARY;
  const dest = binaryPath(version, process.platform, env);
  if (fs.existsSync(dest)) return dest;
  return download(version, dest, { env });
}

module.exports = { targetFor, assetName, binaryPath, bundledChecksums, ensureBinary, download, actwardHome };
