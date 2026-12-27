#!/usr/bin/env node
"use strict";

const { spawnSync } = require("node:child_process");

const PLATFORMS = {
  "linux-x64": "twinpatch-linux-x64",
  "linux-arm64": "twinpatch-linux-arm64",
  "darwin-x64": "twinpatch-darwin-x64",
  "darwin-arm64": "twinpatch-darwin-arm64",
};

const key = `${process.platform}-${process.arch}`;
const pkg = PLATFORMS[key];

if (!pkg) {
  console.error(
    `twinpatch has no prebuilt binary for ${process.platform} (${process.arch}).\n` +
      "Supported systems: Linux and macOS (x64, arm64)."
  );
  process.exit(1);
}

let binary;
try {
  binary = require.resolve(`${pkg}/bin/twinpatch`);
} catch {
  console.error(
    `The binary package "${pkg}" is not installed.\n` +
      "Install twinpatch without --no-optional, or build from source with Cargo."
  );
  process.exit(1);
}

const result = spawnSync(binary, process.argv.slice(2), { stdio: "inherit" });

if (result.error) {
  console.error(`Cannot start twinpatch (${binary}): ${result.error.message}`);
  process.exit(1);
}

if (result.signal) {
  process.kill(process.pid, result.signal);
}

process.exit(result.status ?? 1);
