//! `cargo xtask chaos` (HD-08): crash and fault injection against the real binary.
//!
//! It runs two test binaries, so a failure names a test and, for the kill loops, a seed:
//! - `cartograph-cli`'s `chaos` test, built with the `failpoints` feature: SIGKILL at random points
//!   of a sync (`--kills N`, 1,000 for the gate), SIGINT and cancel, a failed write at every write
//!   site (disk full, read-only, failed fsync), truncated and bit-flipped index files, and two
//!   syncs at once;
//! - `cartograph-index`'s `writer` test: SIGKILL at random points of a full rebuild.
//!
//! Signals: on Unix the kill is SIGKILL and SIGINT is a real `kill -INT`. Windows has no signal the
//! standard library can send, so the kill there is `TerminateProcess` (what `Child::kill` does) and
//! the SIGINT test is skipped; cancel (the cancel file) is tested on every platform.
//!
//! `cargo xtask large-repos` (HD-10, IDX-28) is in `large_repos.rs`.
//!
//! Usage: `cargo xtask chaos [--kills N] [--seed N] [--profile NAME] [--faults-only | --kills-only]`
//!
//! `cargo xtask docs [--check]` (HD-15) writes the reference pages: `site/cli.html`, `config.html`,
//! `mcp.html` and `adapters.html`.

mod docs;
mod large_repos;

use std::process::{Command, ExitCode};

const USAGE: &str = "usage: cargo xtask chaos [--kills N] [--seed N] [--profile NAME] \
                     [--faults-only | --kills-only]\n       cargo xtask large-repos --row NAME [--bin PATH] [--isolate] [--mirrors DIR] \
                     [--work DIR] [--out DIR] [--manifest FILE]\n       cargo xtask docs [--check]";

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("chaos") => chaos(args.collect()),
        Some("large-repos") => large_repos::run(args.collect()),
        Some("docs") => docs::run(args.collect()),
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn chaos(args: Vec<String>) -> ExitCode {
    let mut kills = "1000".to_owned();
    let (mut seed, mut profile) = (None, None);
    let (mut do_kills, mut do_faults) = (true, true);
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--kills" => kills = it.next().unwrap_or_default(),
            "--seed" => seed = it.next(),
            "--profile" => profile = it.next(),
            "--faults-only" => do_kills = false,
            "--kills-only" => do_faults = false,
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    if kills.parse::<u32>().is_err() {
        eprintln!("--kills takes a number\n{USAGE}");
        return ExitCode::from(2);
    }
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    // One test at a time: each test times and kills child processes, and a sibling's load would
    // move the kill points.
    let run = |cargo_args: &[&str], harness: &[&str], envs: &[(&str, &str)]| {
        let mut c = Command::new(&cargo);
        c.args(["test", "--locked"]);
        if let Some(p) = &profile {
            c.args(["--profile", p]);
        }
        c.args(cargo_args)
            .args(["--", "--nocapture", "--test-threads=1"])
            .args(harness)
            .envs(envs.iter().copied());
        if let Some(s) = &seed {
            c.env("CARTOGRAPH_KILL_SEED", s);
        }
        c.status().is_ok_and(|s| s.success())
    };
    let cli = [
        "-p",
        "cartograph-cli",
        "--features",
        "failpoints",
        "--test",
        "chaos",
    ];
    let envs = [("CARTOGRAPH_CHAOS_KILLS", kills.as_str())];
    let mut ok = true;
    if do_kills {
        ok &= run(&cli, &["kill_loop"], &envs);
        ok &= run(
            &[
                "-p",
                "cartograph-index",
                "--test",
                "writer",
                "sigkill_at_random_points_never_damages_the_index",
            ],
            &[],
            &[("CARTOGRAPH_KILLS", kills.as_str())],
        );
    }
    if do_faults {
        ok &= run(&cli, &["--skip", "kill_loop"], &envs);
    }
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
