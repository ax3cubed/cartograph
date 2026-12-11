#!/usr/bin/env node
// SRV-28: builds the npm packages from the cargo-dist archives, in the Biome layout: one main
// package with a small JS launcher, and one package per platform holding the prebuilt binary,
// named in the main package's optionalDependencies. No install scripts and no download at install
// time, so `npm i -g --ignore-scripts` works offline. It only writes folders and tarballs;
// publishing is a separate, disabled job (see .github/workflows/release.yml).
//
// Usage: node scripts/npm-packages.mjs --archives <dir> --out <dir> [--version X.Y.Z] [--pack]
//   <dir> holds cartograph-cli-<target>.tar.gz, as `dist build` writes them.

import { execFileSync } from "node:child_process";
import {
  chmodSync, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync,
  statSync, writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

// The product name is "cartograph" (ruling N1, E4). The unscoped npm name is taken, so the
// packages are scoped. npm/launcher.js repeats the scope.
export const SCOPE = "@cartograph";
export const NAME = "cartograph";
const BIN = "cartograph"; // the [[bin]] name of cartograph-cli

// target -> npm os / cpu / libc and the suffix of the platform package.
export const PLATFORMS = [
  { target: "aarch64-apple-darwin", suffix: "darwin-arm64", os: "darwin", cpu: "arm64" },
  { target: "x86_64-apple-darwin", suffix: "darwin-x64", os: "darwin", cpu: "x64" },
  { target: "x86_64-unknown-linux-gnu", suffix: "linux-x64-gnu", os: "linux", cpu: "x64", libc: "glibc" },
  { target: "aarch64-unknown-linux-gnu", suffix: "linux-arm64-gnu", os: "linux", cpu: "arm64", libc: "glibc" },
  { target: "x86_64-unknown-linux-musl", suffix: "linux-x64-musl", os: "linux", cpu: "x64", libc: "musl" },
  { target: "x86_64-pc-windows-msvc", suffix: "win32-x64", os: "win32", cpu: "x64" },
];

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const common = (version) => ({
  version,
  license: "MIT",
  repository: { type: "git", url: "git+https://github.com/ax3cubed/cartograph.git" },
  publishConfig: { access: "public", provenance: true },
});

function find(dir, name) {
  for (const e of readdirSync(dir)) {
    const p = join(dir, e);
    if (statSync(p).isDirectory()) {
      const hit = find(p, name);
      if (hit) return hit;
    } else if (e === name) return p;
  }
  return null;
}

export function build({ archives, out, version, pack }) {
  mkdirSync(out, { recursive: true });
  const optional = {};
  for (const p of PLATFORMS) {
    const archive = join(archives, `cartograph-cli-${p.target}.tar.gz`);
    if (!existsSync(archive)) throw new Error(`missing archive ${archive}`);
    const scratch = mkdtempSync(join(tmpdir(), "npm-pkg-"));
    execFileSync("tar", ["-xzf", archive, "-C", scratch]);
    const exe = p.os === "win32" ? `${BIN}.exe` : BIN;
    const bin = find(scratch, exe);
    if (!bin) throw new Error(`${archive} has no ${exe}`);

    const name = `${SCOPE}/${NAME}-${p.suffix}`;
    const dir = join(out, `${NAME}-${p.suffix}`);
    rmSync(dir, { recursive: true, force: true });
    mkdirSync(join(dir, "bin"), { recursive: true });
    cpSync(bin, join(dir, "bin", exe));
    if (p.os !== "win32") chmodSync(join(dir, "bin", exe), 0o755);
    cpSync(join(root, "LICENSE"), join(dir, "LICENSE"));
    rmSync(scratch, { recursive: true, force: true });
    const pkg = {
      name,
      ...common(version),
      description: `The ${p.suffix} binary of cartograph. Install ${SCOPE}/${NAME} instead.`,
      os: [p.os],
      cpu: [p.cpu],
      ...(p.libc ? { libc: [p.libc] } : {}),
      files: ["bin/", "LICENSE"],
    };
    writeFileSync(join(dir, "package.json"), JSON.stringify(pkg, null, 2) + "\n");
    optional[name] = version;
  }

  const dir = join(out, NAME);
  rmSync(dir, { recursive: true, force: true });
  mkdirSync(join(dir, "bin"), { recursive: true });
  cpSync(join(root, "npm", "launcher.js"), join(dir, "bin", "cartograph.js"));
  cpSync(join(root, "LICENSE"), join(dir, "LICENSE"));
  const main = {
    name: `${SCOPE}/${NAME}`,
    ...common(version),
    description: "Cartograph: a map of your code, on your machine.",
    bin: { [BIN]: "bin/cartograph.js" },
    files: ["bin/", "LICENSE"],
    engines: { node: ">=18" },
    // No "scripts": nothing runs at install time.
    optionalDependencies: optional,
  };
  writeFileSync(join(dir, "package.json"), JSON.stringify(main, null, 2) + "\n");

  const dirs = [...PLATFORMS.map((p) => join(out, `${NAME}-${p.suffix}`)), dir];
  if (pack) {
    for (const d of dirs) {
      execFileSync("npm", ["pack", "--ignore-scripts", "--pack-destination", out], {
        cwd: d, stdio: "inherit", shell: process.platform === "win32",
      });
    }
  }
  return dirs;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const a = process.argv.slice(2);
  const get = (k) => (a.includes(k) ? a[a.indexOf(k) + 1] : undefined);
  const archives = get("--archives");
  const out = get("--out");
  if (!archives || !out) {
    console.error("usage: npm-packages.mjs --archives <dir> --out <dir> [--version X] [--pack]");
    process.exit(2);
  }
  const version = get("--version") ?? JSON.parse(readFileSync(join(root, "package.json"), "utf8")).version;
  build({ archives: resolve(archives), out: resolve(out), version, pack: a.includes("--pack") });
}
