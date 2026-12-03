//! `cargo xtask docs [--check]` (HD-15): writes `site/cli.html`, the command reference, from the
//! binary's own `--help` text. It starts at `cartograph --help`, reads the `Commands:` list and
//! follows each command down, so a new command, flag or description appears here without anyone
//! editing the page, and the page can only say what clap says.
//!
//! `--check` writes nothing and fails when the file on disk differs. CI instead regenerates and runs
//! `git diff --exit-code site/cli.html`, which shows the difference in the log.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const PAGE: &str = "site/cli.html";

pub fn run(args: Vec<String>) -> ExitCode {
    let check = match args.as_slice() {
        [] => false,
        [a] if a == "--check" => true,
        _ => {
            eprintln!("usage: cargo xtask docs [--check]");
            return ExitCode::from(2);
        }
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let html = match page(&root) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("xtask docs: {e}");
            return ExitCode::FAILURE;
        }
    };
    let file: PathBuf = root.join(PAGE);
    if check {
        if std::fs::read_to_string(&file).ok().as_deref() == Some(html.as_str()) {
            return ExitCode::SUCCESS;
        }
        eprintln!("{PAGE} is out of date; run `cargo xtask docs` and commit it");
        return ExitCode::FAILURE;
    }
    match std::fs::write(&file, html) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xtask docs: can't write {PAGE}: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `cartograph <path…> --help`, as a person sees it with no colour and no terminal.
fn help(root: &Path, path: &[String]) -> Result<String, String> {
    let out = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .current_dir(root)
        .args(["run", "--quiet", "--package", "cartograph-cli", "--"])
        .args(path)
        .arg("--help")
        .env("NO_COLOR", "1")
        .output()
        .map_err(|e| format!("can't run cargo: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "`cartograph {} --help` failed: {}",
            path.join(" "),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_owned())
}

/// The names under `Commands:`, without clap's own `help`.
fn subcommands(text: &str) -> Vec<String> {
    text.lines()
        .skip_while(|l| *l != "Commands:")
        .skip(1)
        .take_while(|l| !l.is_empty())
        .filter_map(|l| l.split_whitespace().next())
        .filter(|n| *n != "help")
        .map(str::to_owned)
        .collect()
}

fn walk(
    root: &Path,
    path: Vec<String>,
    out: &mut Vec<(Vec<String>, String)>,
) -> Result<(), String> {
    let text = help(root, &path)?;
    let subs = subcommands(&text);
    out.push((path.clone(), text));
    for s in subs {
        let mut p = path.clone();
        p.push(s);
        walk(root, p, out)?;
    }
    Ok(())
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn page(root: &Path) -> Result<String, String> {
    let mut all = Vec::new();
    walk(root, Vec::new(), &mut all)?;
    let name = |p: &[String]| {
        if p.is_empty() {
            "cartograph".to_owned()
        } else {
            format!("cartograph {}", p.join(" "))
        }
    };
    let id = |p: &[String]| {
        if p.is_empty() {
            "cartograph".to_owned()
        } else {
            format!("cartograph-{}", p.join("-"))
        }
    };
    let mut toc = String::new();
    let mut body = String::new();
    for (p, text) in &all {
        toc.push_str(&format!("<a href=\"#{}\">{}</a>\n", id(p), esc(&name(p))));
        body.push_str(&format!(
            "<section id=\"{}\">\n<h2><code>{}</code></h2>\n<pre><code>{}</code></pre>\n</section>\n\n",
            id(p),
            esc(&name(p)),
            esc(text)
        ));
    }
    Ok(format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
<meta name="description" content="Every cartograph command and option, as the program prints them.">
<link rel="icon" href="assets/favicon.svg">
<title>Cartograph command reference</title>
<link rel="stylesheet" href="assets/docs.css">
</head>
<body>
<main class="page">

<header>
  <div class="top">
    <a class="brand" href="index.html">Cartograph</a>
    <nav aria-label="Pages"><a href="get-started.html">Get started</a><a href="cli.html" aria-current="page">Command reference</a><a href="research.html">Research</a></nav>
  </div>
  <h1>Command reference</h1>
  <p class="lede">Every command and option, as <code>--help</code> prints them. This page is generated from the command definitions by <code>cargo xtask docs</code>, and CI fails if it differs from them. For a walk-through, start with <a href="get-started.html">Get started</a>.</p>
  <nav class="toc" aria-label="Commands">
{toc}  </nav>
</header>

{body}</main>
</body>
</html>
"#
    ))
}
