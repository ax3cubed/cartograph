#!/usr/bin/env node
// SRV-28: installs the packed npm packages from local tarballs only, with --ignore-scripts and
// --offline, and runs the launcher with --version. `overrides` points every platform package at its
// tarball, so npm never asks a registry; on this machine only the matching platform package installs
// (the rest are optional and fail their os/cpu/libc check).
// Usage: node scripts/npm-install-test.mjs <dir with the .tgz files>

import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { NAME, PLATFORMS, SCOPE } from "./npm-packages.mjs";

const dir = resolve(process.argv[2] ?? "");
const root = resolve(fileURLToPath(import.meta.url), "../..");
const want = JSON.parse(readFileSync(join(root, "package.json"), "utf8")).version;
const tarballs = readdirSync(dir).filter((f) => f.endsWith(".tgz"));
const tarball = (pkg) => {
  // npm names a tarball <scope>-<name>-<version>.tgz.
  const f = `${pkg.replace("@", "").replace("/", "-")}-${want}.tgz`;
  if (!tarballs.includes(f)) throw new Error(`no ${f} in ${dir}`);
  return `file:${join(dir, f)}`;
};

const overrides = Object.fromEntries(
  PLATFORMS.map((p) => [`${SCOPE}/${NAME}-${p.suffix}`, tarball(`${SCOPE}/${NAME}-${p.suffix}`)]),
);
const project = mkdtempSync(join(tmpdir(), "npm-install-"));
writeFileSync(
  join(project, "package.json"),
  JSON.stringify({
    name: "install-test",
    private: true,
    dependencies: { [`${SCOPE}/${NAME}`]: tarball(`${SCOPE}/${NAME}`) },
    overrides,
  }),
);

const win = process.platform === "win32";
execFileSync("npm", ["install", "--ignore-scripts", "--offline", "--no-audit", "--no-fund"], {
  cwd: project, stdio: "inherit", shell: win,
});
const out = execFileSync(
  process.execPath,
  [join(project, "node_modules", SCOPE, NAME, "bin", "cartograph.js"), "--version"],
  { encoding: "utf8" },
).trim();
if (out !== `cartograph ${want}`) throw new Error(`--version said '${out}', wanted 'cartograph ${want}'`);

// The same through the bin link npm made, which is what `npm i -g` puts on PATH.
const link = join(project, "node_modules", ".bin", win ? "cartograph.cmd" : "cartograph");
const viaLink = execFileSync(link, ["--version"], { encoding: "utf8", shell: win }).trim();
if (viaLink !== out) throw new Error(`the bin link said '${viaLink}'`);
console.log(`npm install ok: ${out}`);
