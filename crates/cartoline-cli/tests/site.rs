//! HD-15: the commands in `site/get-started.html` run against the binary, and what they print is
//! what the page says. A block `<pre><code class="cmd">` holds one or more `$ cartoline …` lines,
//! each followed by its expected output (stdout, then stderr). `[..]` in an expected line matches
//! any text, for what differs between runs: a hash, a time, a folder. The blocks run in page order
//! in one folder holding two small repositories, with an empty data folder, so a later block sees
//! what an earlier one did. Blocks without the `cmd` class are shown, not run: they install, change
//! the machine or depend on it.

use std::path::Path;
use std::process::{Command, Stdio};

use cartoline_git::fixture::Fixture;

const PAGE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../site/get-started.html");

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

/// The text of every `<pre><code class="cmd">` block, in page order.
fn blocks(html: &str) -> Vec<String> {
    const OPEN: &str = "<pre><code class=\"cmd\">";
    html.split(OPEN)
        .skip(1)
        .map(|rest| unescape(rest.split("</code></pre>").next().unwrap()))
        .collect()
}

/// Whether `line` matches `want`, where `[..]` stands for any text.
fn matches(want: &str, line: &str) -> bool {
    let mut parts = want.split("[..]");
    let first = parts.next().unwrap();
    let Some(mut rest) = line.strip_prefix(first) else {
        return false;
    };
    let tail: Vec<&str> = parts.collect();
    let Some((last, middle)) = tail.split_last() else {
        return rest.is_empty();
    };
    for m in middle {
        match rest.find(m) {
            Some(i) => rest = &rest[i + m.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

fn run(dir: &Path, home: &Path, cmd: &str) -> String {
    let mut words = cmd.split_whitespace();
    assert_eq!(
        words.next(),
        Some("cartoline"),
        "a command starts with cartoline: {cmd}"
    );
    let o = Command::new(env!("CARGO_BIN_EXE_cartoline"))
        .args(words)
        .current_dir(dir)
        .env("CARTOLINE_HOME", home)
        .env("HOME", home)
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(o.status.success(), "`{cmd}` failed:\n{text}");
    text
}

#[test]
fn get_started_commands_print_what_the_page_says() {
    let html = std::fs::read_to_string(PAGE).unwrap();
    let blocks = blocks(&html);
    assert!(
        !blocks.is_empty(),
        "get-started.html has no class=\"cmd\" blocks"
    );

    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let ws = root.join("work");
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    for name in ["shop", "web"] {
        let mut f = Fixture::init(&ws.join(name));
        f.write("a.ts", "import './b';");
        f.write("b.ts", "");
        f.commit("first");
    }

    let mut ran = 0;
    for block in &blocks {
        // Split into (command, expected lines).
        let mut cases: Vec<(String, Vec<&str>)> = Vec::new();
        for line in block.lines() {
            if let Some(cmd) = line.strip_prefix("$ ") {
                cases.push((cmd.to_owned(), Vec::new()));
            } else if let Some((_, want)) = cases.last_mut() {
                want.push(line);
            } else {
                panic!("a cmd block starts with `$ `: {line}");
            }
        }
        for (cmd, want) in cases {
            let got = run(&ws, &home, &cmd);
            // The page shows `/` between folders; Windows prints `\`.
            let got = if cfg!(windows) {
                got.replace('\\', "/")
            } else {
                got
            };
            let got: Vec<&str> = got.lines().map(str::trim_end).collect();
            let want: Vec<&str> = want.iter().map(|l| l.trim_end()).collect();
            let ok = got.len() == want.len() && want.iter().zip(&got).all(|(w, g)| matches(w, g));
            assert!(
                ok,
                "`{cmd}` printed something other than the page shows.\n--- page\n{}\n--- binary\n{}",
                want.join("\n"),
                got.join("\n")
            );
            ran += 1;
        }
    }
    assert!(
        ran >= 3,
        "only {ran} commands ran; the page should run its core path"
    );
}

#[test]
fn wildcard_matching() {
    assert!(matches("a [..] c", "a b c"));
    assert!(matches("[..] c", "x c"));
    assert!(matches("a [..]", "a b"));
    assert!(matches("a [..] b [..] c", "a 1 b 2 c"));
    assert!(!matches("a [..] c", "a b d"));
    assert!(!matches("a b", "a b c"));
    assert!(matches("a b", "a b"));
}
