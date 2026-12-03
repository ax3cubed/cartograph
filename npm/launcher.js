#!/usr/bin/env node
// Runs the prebuilt binary from the platform package npm installed next to this one. There is no
// install script and no download: if the platform package is missing, say so and stop.
"use strict";
const { spawnSync } = require("node:child_process");
const { chmodSync } = require("node:fs");

// The scope is a placeholder until the product name is decided (scripts/npm-packages.mjs).
const SCOPE = "@cartograph";

function suffix() {
  const { platform, arch } = process;
  if (platform === "linux") {
    const glibc = process.report && process.report.getReport().header.glibcVersionRuntime;
    return `linux-${arch}-${glibc ? "gnu" : "musl"}`;
  }
  return `${platform}-${arch}`;
}

const exe = process.platform === "win32" ? "cartograph.exe" : "cartograph";
let bin;
try {
  bin = require.resolve(`${SCOPE}/cartograph-${suffix()}/bin/${exe}`);
} catch {
  console.error(
    `cartograph has no binary for ${suffix()}. Install it again without --omit=optional, ` +
      "or use Homebrew or `cargo install`.",
  );
  process.exit(1);
}
if (process.platform !== "win32") {
  try {
    chmodSync(bin, 0o755);
  } catch {
    // A read-only install is probably executable already.
  }
}
const r = spawnSync(bin, process.argv.slice(2), { stdio: "inherit" });
if (r.error) {
  console.error(`cartograph: ${r.error.message}`);
  process.exit(1);
}
if (r.signal) process.kill(process.pid, r.signal);
process.exit(r.status ?? 1);
