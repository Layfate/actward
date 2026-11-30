#!/usr/bin/env node
"use strict";
// npm entry point: run the native AgentGate binary with the same arguments,
// stdio and exit code.

const { spawn } = require("node:child_process");
const { ensureBinary } = require("../lib/install.js");
const { version } = require("../package.json");

async function main() {
  let bin;
  try {
    bin = await ensureBinary(version);
  } catch (e) {
    process.stderr.write(`agentgate: ${e.message}\n`);
    process.exit(1);
  }

  const child = spawn(bin, process.argv.slice(2), { stdio: "inherit", windowsHide: true });
  for (const sig of ["SIGINT", "SIGTERM", "SIGHUP"]) {
    process.on(sig, () => {
      if (!child.killed) child.kill(sig);
    });
  }
  child.on("error", (e) => {
    process.stderr.write(`agentgate: cannot start ${bin}: ${e.message}\n`);
    process.exit(1);
  });
  child.on("exit", (code, signal) => {
    if (signal) {
      process.removeAllListeners(signal);
      process.kill(process.pid, signal);
    } else {
      process.exit(code ?? 1);
    }
  });
}

main();
