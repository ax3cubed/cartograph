//! Shared by the property tests and the performance gates: a history written with one
//! `git fast-import`, so a generated case costs one git process, not five per commit.

#![allow(dead_code)] // each test binary uses part of this

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

use cartograph_git::fixture::Fixture;

/// One commit: each path with its new content, or `None` to delete it.
pub type Commit = BTreeMap<String, Option<String>>;

/// Writes `commits` as the first-parent history of `main` in a new repository at `dir`.
pub fn import(dir: &Path, commits: &[Commit]) {
    let f = Fixture::init(dir);
    let mut s = String::new();
    for (i, c) in commits.iter().enumerate() {
        let t = 1_600_000_000 + i as i64 * 60;
        let msg = format!("c{i}\n");
        let _ = write!(
            s,
            "commit refs/heads/main\ncommitter Ada <ada@example.com> {t} +0000\ndata {}\n{msg}",
            msg.len()
        );
        for (path, body) in c {
            match body {
                Some(b) => {
                    let _ = write!(s, "M 100644 inline {path}\ndata {}\n{b}\n", b.len());
                }
                None => {
                    let _ = writeln!(s, "D {path}");
                }
            }
        }
        s.push('\n');
    }
    s.push_str("done\n");
    let mut child = Command::new("git")
        .arg("-C")
        .arg(&f.dir)
        .args(["fast-import", "--quiet", "--done"])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .stdin(Stdio::piped())
        .spawn()
        .expect("git fast-import runs");
    child.stdin.take().unwrap().write_all(s.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success(), "fast-import");
}

/// A tree of `files` TypeScript files in one package, then `commits` commits that each rewrite one
/// file with two imports. Every commit's work is the same whatever `files` is, so replay time per
/// commit must not grow with the tree.
pub fn wide_history(files: usize, commits: usize) -> Vec<Commit> {
    let body = |i: usize, rev: usize| {
        format!(
            "import {{ v }} from './f{}';\nimport {{ w }} from './f{}';\nexport const v{i} = {rev};\n",
            (i * 7 + rev) % files,
            (i * 13 + rev + 1) % files
        )
    };
    let mut first = Commit::new();
    first.insert(
        "package.json".into(),
        Some(r#"{"name":"wide","private":true}"#.into()),
    );
    for i in 0..files {
        first.insert(format!("src/f{i}.ts"), Some(body(i, 0)));
    }
    let mut out = vec![first];
    for c in 1..=commits {
        let i = (c * 31) % files;
        out.push(Commit::from([(format!("src/f{i}.ts"), Some(body(i, c)))]));
    }
    out
}

/// remotion's size without a remotion clone: 9,000 TypeScript files in 90 packages behind a root
/// tsconfig with `paths`, five references each (relative, `.js` to `.ts`, a workspace package, a
/// `paths` alias, an npm package), so about 45k resolutions per tree. Then `commits` commits that
/// each rewrite two files.
pub fn monorepo_history(commits: usize) -> Vec<Commit> {
    const PACKAGES: usize = 90;
    const PER_PACKAGE: usize = 100;
    let body = |p: usize, i: usize, rev: usize| {
        let q = (p * 7 + rev + 1) % PACKAGES;
        format!(
            "import {{ a }} from './f{}';\nimport {{ b }} from '../src/f{}.js';\n\
             import {{ c }} from '@r/p{q}';\nimport {{ d }} from '~/p{q}/src/f{}';\n\
             import React from 'react';\nexport const v{i} = {rev};\n",
            (i * 7 + rev) % PER_PACKAGE,
            (i * 13 + rev + 1) % PER_PACKAGE,
            (i + rev) % PER_PACKAGE,
        )
    };
    let mut first = Commit::new();
    first.insert(
        "tsconfig.json".into(),
        Some(r#"{"compilerOptions":{"baseUrl":".","paths":{"~/*":["packages/*"]}}}"#.into()),
    );
    for p in 0..PACKAGES {
        first.insert(
            format!("packages/p{p}/package.json"),
            Some(format!(
                r#"{{"name":"@r/p{p}","exports":{{".":"./src/f0.ts"}}}}"#
            )),
        );
        for i in 0..PER_PACKAGE {
            first.insert(format!("packages/p{p}/src/f{i}.ts"), Some(body(p, i, 0)));
        }
    }
    let mut out = vec![first];
    for c in 1..=commits {
        let mut commit = Commit::new();
        for k in 0..2 {
            let (p, i) = ((c * 31 + k * 17) % PACKAGES, (c * 13 + k) % PER_PACKAGE);
            commit.insert(format!("packages/p{p}/src/f{i}.ts"), Some(body(p, i, c)));
        }
        out.push(commit);
    }
    out
}

/// A replay benchmark shaped like remotion's hot spots, without a remotion clone: 60 packages of
/// 150 TypeScript files in nested folders, each package with a tsconfig that extends the root's
/// `paths`, and seven references per file (relative, parent folder, `.js` to `.ts`, a folder
/// index, a workspace package, a `paths` alias, npm). Then `commits` commits: most rewrite a few
/// files, every 7th adds or deletes one, every 23rd edits a package tsconfig's `compilerOptions`
/// and every 41st a package.json's `exports`, which is what re-resolves whole packages.
pub fn tsconfig_monorepo_history(commits: usize) -> Vec<Commit> {
    const PACKAGES: usize = 60;
    const PER_PACKAGE: usize = 150;
    let dir = |i: usize| ["src", "src/a", "src/b", "src/a/c", "src/d"][i % 5];
    let body = |p: usize, i: usize, rev: usize| {
        let q = (p * 7 + rev + 1) % PACKAGES;
        let j = (i * 7 + rev) % PER_PACKAGE;
        format!(
            "import {{ a }} from './f{}';\nimport {{ b }} from '../f{}';\n\
             import {{ c }} from './f{}.js';\nimport {{ e }} from './';\n\
             import {{ c2 }} from '@r/p{q}';\nimport {{ d }} from '~/p{q}/{}/f{j}';\n\
             import React from 'react';\nexport const v{i} = {rev};\n",
            (i + 5 * (rev % 3 + 1)) % PER_PACKAGE,
            (i * 13 + rev + 1) % PER_PACKAGE,
            (i + 5) % PER_PACKAGE,
            dir(j),
        )
    };
    let path = |p: usize, i: usize| format!("packages/p{p}/{}/f{i}.ts", dir(i));
    let tsconfig = |out: usize| {
        format!(
            r#"{{"extends":"../../tsconfig.json","compilerOptions":{{"outDir":"dist{out}"}},"include":["src"]}}"#
        )
    };
    let manifest = |p: usize, entry: usize| {
        format!(r#"{{"name":"@r/p{p}","exports":{{".":"./src/f{entry}.ts"}}}}"#)
    };
    let mut first = Commit::new();
    first.insert(
        "tsconfig.json".into(),
        Some(r#"{"compilerOptions":{"baseUrl":".","paths":{"~/*":["packages/*"]}}}"#.into()),
    );
    for p in 0..PACKAGES {
        first.insert(format!("packages/p{p}/package.json"), Some(manifest(p, 0)));
        first.insert(format!("packages/p{p}/tsconfig.json"), Some(tsconfig(0)));
        for d in 0..5 {
            first.insert(
                format!("packages/p{p}/{}/index.ts", dir(d)),
                Some("export const e = 1;\n".into()),
            );
        }
        for i in 0..PER_PACKAGE {
            first.insert(path(p, i), Some(body(p, i, 0)));
        }
    }
    let mut out = vec![first];
    for c in 1..=commits {
        let mut commit = Commit::new();
        let p = (c * 31) % PACKAGES;
        if c % 23 == 0 {
            commit.insert(format!("packages/p{p}/tsconfig.json"), Some(tsconfig(c)));
        } else if c % 41 == 0 {
            commit.insert(
                format!("packages/p{p}/package.json"),
                Some(manifest(p, c % 5)),
            );
        } else if c % 7 == 0 {
            // A file toggled in and out of the tree: its folder's relative references change.
            let i = PER_PACKAGE + (c / 7) % 10;
            let gone = (c / 70) % 2 == 1;
            commit.insert(path(p, i), (!gone).then(|| body(p, i, c)));
        }
        for k in 0..3 {
            let (p, i) = ((c * 17 + k * 11) % PACKAGES, (c * 13 + k) % PER_PACKAGE);
            commit.insert(path(p, i), Some(body(p, i, c)));
        }
        out.push(commit);
    }
    out
}
