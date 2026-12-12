//! `cargo xtask large-repos` (HD-10, IDX-28): index one pinned row of `bench/large-repos.toml`
//! and check it against its budgets.
//!
//! For a `git` row it keeps a bare mirror (`--mirrors`, cached between nights), clones it locally,
//! checks out the pinned commit, and runs the indexer on that. A `generated` row builds its
//! repository from nothing. The indexer, and `verify` and `status` after it, run with an empty
//! environment (no credentials), and with `--isolate` (Linux, needs `sudo` and `unshare`) in a new
//! network namespace with no interface but loopback, as the invoking user: the repository is
//! hostile input and gets no network once it is cloned.
//!
//! Measured: wall time, peak resident memory (GNU `time -v`, or `time -l` on macOS), index size
//! per 1,000 commits, parse coverage (blobs parsed or cached over blobs met) and the fact hash. Written to `--out` as `<row>.json` and
//! `<row>.md`; the exit code is 1 when a row is more than `tolerance_pct` past a budget.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Instant;

use serde::Deserialize;
use serde_json::{Value, json};

const USAGE: &str = "usage: cargo xtask large-repos --row NAME [--bin PATH] [--isolate] \
                     [--mirrors DIR] [--work DIR] [--out DIR] [--manifest FILE]";

#[derive(Deserialize)]
struct Manifest {
    tolerance_pct: f64,
    row: Vec<Row>,
}

#[derive(Deserialize, Clone)]
struct Row {
    name: String,
    kind: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    sha: String,
    #[serde(default)]
    stresses: String,
    status: String,
    max_seconds: f64,
    max_rss_mb: f64,
    max_index_mb_per_1000: f64,
    min_parse_coverage_pct: f64,
    #[serde(default)]
    fact_hash: String,
}

#[derive(Clone, Debug, Default)]
struct Measured {
    seconds: f64,
    rss_mb: f64,
    index_mb_per_1000: f64,
    /// `None` when the index reports no coverage.
    coverage_pct: Option<f64>,
    fact_hash: String,
}

/// What is over budget, one sentence each; empty when the row passes. A ceiling is exceeded above
/// `budget * (1 + tolerance)`, a floor missed below `floor * (1 - tolerance)`.
fn violations(row: &Row, m: &Measured, tolerance_pct: f64) -> Vec<String> {
    let up = 1.0 + tolerance_pct / 100.0;
    let down = 1.0 - tolerance_pct / 100.0;
    let mut v = Vec::new();
    for (what, got, max, unit) in [
        ("wall time", m.seconds, row.max_seconds, "s"),
        ("peak memory", m.rss_mb, row.max_rss_mb, " MB"),
        (
            "index size per 1,000 commits",
            m.index_mb_per_1000,
            row.max_index_mb_per_1000,
            " MB",
        ),
    ] {
        if got > max * up {
            v.push(format!(
                "{what} {got:.1}{unit} is over the {max}{unit} budget by more than {tolerance_pct}%"
            ));
        }
    }
    if row.min_parse_coverage_pct > 0.0 {
        match m.coverage_pct {
            Some(c) if c >= row.min_parse_coverage_pct * down => {}
            Some(c) => v.push(format!(
                "parse coverage {c:.1}% is under the {}% floor by more than {tolerance_pct}%",
                row.min_parse_coverage_pct
            )),
            None => v.push("the index reported no parse coverage".into()),
        }
    }
    if !row.fact_hash.is_empty() && row.fact_hash != m.fact_hash {
        v.push(format!(
            "fact hash {} is not the pinned {}",
            m.fact_hash, row.fact_hash
        ));
    }
    v
}

pub fn run(args: Vec<String>) -> ExitCode {
    match try_run(args) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("large-repos: {e}\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

struct Opts {
    row: String,
    bin: PathBuf,
    isolate: bool,
    mirrors: PathBuf,
    work: PathBuf,
    out: PathBuf,
    manifest: PathBuf,
}

fn parse_opts(args: Vec<String>) -> Result<Opts, String> {
    let mut o = Opts {
        row: String::new(),
        bin: "target/perf/cartograph".into(),
        isolate: false,
        mirrors: "target/large-repos/mirrors".into(),
        work: "target/large-repos/work".into(),
        out: "target/large-repos/results".into(),
        manifest: "bench/large-repos.toml".into(),
    };
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let mut val = |name: &str| it.next().ok_or(format!("{name} needs a value"));
        match a.as_str() {
            "--row" => o.row = val("--row")?,
            "--bin" => o.bin = val("--bin")?.into(),
            "--mirrors" => o.mirrors = val("--mirrors")?.into(),
            "--work" => o.work = val("--work")?.into(),
            "--out" => o.out = val("--out")?.into(),
            "--manifest" => o.manifest = val("--manifest")?.into(),
            "--isolate" => o.isolate = true,
            other => return Err(format!("unknown argument {other}")),
        }
    }
    if o.row.is_empty() {
        return Err("--row is required".into());
    }
    Ok(o)
}

fn try_run(args: Vec<String>) -> Result<bool, String> {
    let o = parse_opts(args)?;
    let text =
        std::fs::read_to_string(&o.manifest).map_err(|e| format!("{:?}: {e}", o.manifest))?;
    let manifest: Manifest = toml::from_str(&text).map_err(|e| format!("{:?}: {e}", o.manifest))?;
    let row = manifest
        .row
        .iter()
        .find(|r| r.name == o.row)
        .ok_or(format!("no row named {}", o.row))?
        .clone();
    let abs = |p: &Path| std::path::absolute(p).map_err(|e| format!("{p:?}: {e}"));
    let (bin, mirrors, work, out) = (abs(&o.bin)?, abs(&o.mirrors)?, abs(&o.work)?, abs(&o.out)?);
    for d in [&mirrors, &work, &out] {
        std::fs::create_dir_all(d).map_err(|e| format!("{d:?}: {e}"))?;
    }
    if o.isolate {
        check_isolation()?;
    }
    let repo = work.join(&row.name);
    let _ = std::fs::remove_dir_all(&repo);
    match row.kind.as_str() {
        "git" => checkout(&row, &mirrors, &repo)?,
        "generated" => match row.name.as_str() {
            "odd-paths" => generate_odd_paths(&repo)?,
            "lfs-submodule" => generate_lfs_submodule(&work, &repo)?,
            n => return Err(format!("row {n}: no generator by that name")),
        },
        k => return Err(format!("row {}: unknown kind {k}", row.name)),
    }
    // From here on: no network, no credentials.
    let home = work.join(format!("{}-home", row.name));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).map_err(|e| format!("{home:?}: {e}"))?;
    let sandbox = Sandbox {
        isolate: o.isolate,
        home: &home,
    };
    let (m, commits) = measure(
        &sandbox,
        &bin,
        &repo,
        &out.join(format!("{}.time", row.name)),
    )?;
    let bad = violations(&row, &m, manifest.tolerance_pct);
    write_results(
        &out,
        &row,
        &m,
        commits,
        &bad,
        manifest.tolerance_pct,
        o.isolate,
    )?;
    for b in &bad {
        eprintln!("::error::{}: {b}", row.name);
    }
    Ok(bad.is_empty())
}

fn git(dir: Option<&Path>, args: &[&str]) -> Result<String, String> {
    let mut c = Command::new("git");
    if let Some(d) = dir {
        c.arg("-C").arg(d);
    }
    // No hooks from anywhere, no user config: the clone is of someone else's repository.
    c.args(["-c", "core.hooksPath=/dev/null"]).args(args);
    c.env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    let o = c.output().map_err(|e| format!("git {args:?}: {e}"))?;
    if !o.status.success() {
        return Err(format!(
            "git {args:?}: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_owned())
}

/// The mirror holds `sha` (fetching only when it doesn't, so a warm cache needs no network), then
/// a local clone with the commit checked out.
fn checkout(row: &Row, mirrors: &Path, repo: &Path) -> Result<(), String> {
    if row.sha.len() != 40 || !row.sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("row {}: sha must be 40 hex digits", row.name));
    }
    let mirror = mirrors.join(format!("{}.git", row.name));
    let has = |m: &Path| {
        git(
            Some(m),
            &["cat-file", "-e", &format!("{}^{{commit}}", row.sha)],
        )
        .is_ok()
    };
    if !mirror.exists() {
        git(
            None,
            &[
                "clone",
                "--mirror",
                "--quiet",
                &row.url,
                &mirror.to_string_lossy(),
            ],
        )?;
    } else if !has(&mirror) {
        git(Some(&mirror), &["remote", "update", "--prune"])?;
    }
    if !has(&mirror) {
        return Err(format!(
            "row {}: {} is not in {}",
            row.name, row.sha, row.url
        ));
    }
    git(
        None,
        &[
            "clone",
            "--quiet",
            "--no-checkout",
            &mirror.to_string_lossy(),
            &repo.to_string_lossy(),
        ],
    )?;
    git(Some(repo), &["checkout", "--quiet", "--detach", &row.sha])?;
    Ok(())
}

/// A history with non-UTF-8 names (Unix file systems that allow them; others skip those files),
/// case-only renames and a file over 2 MB.
fn generate_odd_paths(repo: &Path) -> Result<(), String> {
    use std::fs;
    fs::create_dir_all(repo).map_err(|e| e.to_string())?;
    git(Some(repo), &["init", "--quiet"])?;
    let commit = |msg: &str| -> Result<(), String> {
        git(Some(repo), &["add", "-A"])?;
        git(
            Some(repo),
            &[
                "-c",
                "user.name=bench",
                "-c",
                "user.email=bench@example.invalid",
                "commit",
                "--quiet",
                "--allow-empty",
                "-m",
                msg,
            ],
        )
        .map(drop)
    };
    for i in 0..40 {
        fs::write(
            repo.join(format!("m{i}.ts")),
            format!("import './m{}';\nexport const v{i} = {i};\n", i + 1),
        )
        .map_err(|e| e.to_string())?;
        commit(&format!("add m{i}"))?;
    }
    fs::write(
        repo.join("big.ts"),
        format!("// {}\nexport {{}};\n", "x".repeat(3 << 20)),
    )
    .map_err(|e| e.to_string())?;
    commit("a 3 MB file")?;
    for (from, to) in [("m1.ts", "M1.ts"), ("m2.ts", "M2.TS")] {
        git(Some(repo), &["mv", from, to])?;
        commit(&format!("rename {from} to {to} (case only)"))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let name = std::ffi::OsStr::from_bytes(b"latin1-\xe9\xff.ts");
        if fs::write(repo.join(name), "export const x = 1;\n").is_ok() {
            commit("a file name that is not UTF-8")?;
        }
    }
    Ok(())
}

/// A superproject with LFS pointer files and a submodule, read through a clone that is both
/// shallow and partial (C2, and B7's fallback to the git command for what gix can't read).
///
/// No LFS server is needed: a repository that uses LFS stores the pointer text as the blob, and the
/// indexer reads blobs, never runs the smudge filter, and must skip a pointer as LFS. No filter
/// server either: `file://` with `uploadpack.allowFilter` serves a `--filter=blob:none` clone, and
/// the blobs it left out are fetched lazily from that local path, so the indexer still needs no
/// network. The sources are built under `work`, beside the row's own folder.
fn generate_lfs_submodule(work: &Path, repo: &Path) -> Result<(), String> {
    use std::fs;
    let src = work.join("lfs-submodule-src");
    let lib = work.join("lfs-submodule-lib");
    for d in [&src, &lib] {
        let _ = fs::remove_dir_all(d);
        fs::create_dir_all(d).map_err(|e| format!("{d:?}: {e}"))?;
        git(Some(d), &["init", "--quiet", "--initial-branch=main"])?;
    }
    let commit = |dir: &Path, msg: &str| -> Result<(), String> {
        git(Some(dir), &["add", "-A"])?;
        git(
            Some(dir),
            &[
                "-c",
                "user.name=bench",
                "-c",
                "user.email=bench@example.invalid",
                "commit",
                "--quiet",
                "--allow-empty",
                "-m",
                msg,
            ],
        )
        .map(drop)
    };
    let write = |p: PathBuf, text: String| fs::write(&p, text).map_err(|e| format!("{p:?}: {e}"));
    // The submodule: a small library with a history of its own.
    for i in 0..10 {
        write(
            lib.join(format!("l{i}.ts")),
            format!("export const l{i} = {i};\n"),
        )?;
        commit(&lib, &format!("lib {i}"))?;
    }
    // The superproject: code, then LFS, then the submodule, then more code over all of it.
    fs::create_dir_all(src.join("assets")).map_err(|e| e.to_string())?;
    for i in 0..30 {
        write(
            src.join(format!("m{i}.ts")),
            format!(
                "import {{ m{n} }} from './m{n}';\nexport const m{i} = {i};\n",
                n = i + 1
            ),
        )?;
        commit(&src, &format!("add m{i}"))?;
    }
    write(
        src.join(".gitattributes"),
        "*.bin filter=lfs diff=lfs merge=lfs -text\nassets/*.ts filter=lfs diff=lfs merge=lfs -text\n"
            .into(),
    )?;
    for i in 0..5u64 {
        // The pointer format of the LFS spec; the oid names content nobody has here.
        let oid = format!("{:064x}", 0x00c0_ffee_u64 + i);
        let pointer = format!(
            "version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize {}\n",
            1_000_000 + i
        );
        write(src.join(format!("assets/blob{i}.bin")), pointer.clone())?;
        // A pointer at a path an extractor would otherwise read.
        write(src.join(format!("assets/gen{i}.ts")), pointer)?;
        commit(&src, &format!("lfs {i}"))?;
    }
    let lib_url = format!("file://{}", lib.to_string_lossy());
    git(
        Some(&src),
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "--quiet",
            &lib_url,
            "vendor/lib",
        ],
    )?;
    commit(&src, "add the submodule")?;
    for i in 30..60 {
        write(
            src.join(format!("m{i}.ts")),
            format!(
                "import {{ m{p} }} from './m{p}';\nexport const m{i} = {i};\n",
                p = i - 1
            ),
        )?;
        commit(&src, &format!("add m{i}"))?;
    }
    git(Some(&src), &["config", "uploadpack.allowFilter", "true"])?;
    git(
        Some(&src),
        &["config", "uploadpack.allowAnySHA1InWant", "true"],
    )?;
    let src_url = format!("file://{}", src.to_string_lossy());
    git(
        None,
        &[
            "-c",
            "protocol.file.allow=always",
            "clone",
            "--quiet",
            "--depth",
            "40",
            "--filter=blob:none",
            "--no-recurse-submodules",
            &src_url,
            &repo.to_string_lossy(),
        ],
    )?;
    // The clone must be what the row says it is, or the row measures something else.
    if git(Some(repo), &["rev-parse", "--is-shallow-repository"])? != "true" {
        return Err("lfs-submodule: the clone is not shallow".into());
    }
    if git(Some(repo), &["config", "--get", "remote.origin.promisor"])? != "true" {
        return Err("lfs-submodule: the clone is not partial".into());
    }
    if !git(Some(repo), &["ls-files", "--stage", "vendor/lib"])?.starts_with("160000") {
        return Err("lfs-submodule: vendor/lib is not a submodule".into());
    }
    Ok(())
}

struct Sandbox<'a> {
    isolate: bool,
    home: &'a Path,
}

impl Sandbox<'_> {
    /// `prog args` with an empty environment, and in a network namespace with `--isolate`.
    fn command(&self, prog: &Path, args: &[&str], time_file: Option<&Path>) -> Command {
        let mut argv: Vec<String> = Vec::new();
        if self.isolate {
            let id = |flag| {
                Command::new("id")
                    .arg(flag)
                    .output()
                    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
                    .unwrap_or_default()
            };
            argv.extend(
                [
                    "sudo",
                    "-n",
                    "unshare",
                    "--net",
                    "setpriv",
                    "--reuid",
                    &id("-u"),
                    "--regid",
                    &id("-g"),
                    "--clear-groups",
                ]
                .map(String::from),
            );
        }
        argv.extend(["env", "-i"].map(String::from));
        for (k, v) in [
            ("PATH", "/usr/local/bin:/usr/bin:/bin".to_owned()),
            ("HOME", self.home.to_string_lossy().into_owned()),
            ("CARTOGRAPH_HOME", self.home.to_string_lossy().into_owned()),
            ("GIT_CONFIG_GLOBAL", "/dev/null".into()),
        ] {
            argv.push(format!("{k}={v}"));
        }
        if let Some(t) = time_file {
            let flag = if cfg!(target_os = "macos") {
                "-l"
            } else {
                "-v"
            };
            argv.extend([
                "/usr/bin/time".into(),
                flag.into(),
                "-o".into(),
                t.to_string_lossy().into_owned(),
            ]);
        }
        argv.push(prog.to_string_lossy().into_owned());
        argv.extend(args.iter().map(|a| (*a).to_owned()));
        let mut c = Command::new(&argv[0]);
        c.args(&argv[1..]).stdin(Stdio::null());
        c
    }
}

/// Proves the namespace has no network: every route it has goes through loopback. Reads the
/// route tables under `/proc/net`, which follow the reader's network namespace; `/sys/class/net`
/// is the host's sysfs mount and still lists the host's interfaces after `unshare --net`, and a new
/// namespace may hold the kernel's tunnel devices (`sit0`, `tunl0`), down and without routes.
fn check_isolation() -> Result<(), String> {
    if !cfg!(target_os = "linux") {
        return Err("--isolate needs Linux (unshare)".into());
    }
    let s = Sandbox {
        isolate: true,
        home: Path::new("/tmp"),
    };
    let read = |f: &str| {
        let o = s
            .command(Path::new("/bin/cat"), &[f], None)
            .output()
            .map_err(|e| format!("isolation check: {e}"))?;
        if !o.status.success() {
            return Err(format!(
                "isolation check: {f}: {}",
                String::from_utf8_lossy(&o.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&o.stdout).into_owned())
    };
    let devs = route_devices(&read("/proc/net/route")?, &read("/proc/net/ipv6_route")?);
    if devs.iter().any(|d| d != "lo") {
        return Err(format!(
            "isolation check: routes through {devs:?}, expected only `lo`"
        ));
    }
    Ok(())
}

/// The device of each route: first column of `/proc/net/route` (after its header line), last
/// column of `/proc/net/ipv6_route` (no header).
fn route_devices(v4: &str, v6: &str) -> Vec<String> {
    let v4 = v4
        .lines()
        .skip(1)
        .filter_map(|l| l.split_whitespace().next());
    let v6 = v6.lines().filter_map(|l| l.split_whitespace().last());
    v4.chain(v6).map(str::to_owned).collect()
}

fn peak_rss_mb(time_output: &str) -> Option<f64> {
    for line in time_output.lines() {
        let line = line.trim();
        // GNU: "Maximum resident set size (kbytes): 12345"; macOS: "12345  maximum resident set size" (bytes).
        if let Some(v) = line.strip_prefix("Maximum resident set size (kbytes):") {
            return Some(v.trim().parse::<f64>().ok()? / 1024.0);
        }
        if let Some(v) = line.strip_suffix("maximum resident set size") {
            return Some(v.trim().parse::<f64>().ok()? / (1024.0 * 1024.0));
        }
    }
    None
}

fn json_of(c: &mut Command, what: &str) -> Result<Value, String> {
    let o = c.output().map_err(|e| format!("{what}: {e}"))?;
    if !o.status.success() {
        return Err(format!(
            "{what}: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        ));
    }
    serde_json::from_slice(&o.stdout).map_err(|e| format!("{what}: not JSON: {e}"))
}

fn measure(
    sb: &Sandbox,
    bin: &Path,
    repo: &Path,
    time_file: &Path,
) -> Result<(Measured, u64), String> {
    let repo_s = repo.to_string_lossy().into_owned();
    let t = Instant::now();
    let index = json_of(
        &mut sb.command(bin, &["--json", "index", &repo_s], Some(time_file)),
        "cartograph index",
    );
    let seconds = t.elapsed().as_secs_f64();
    let index = index?;
    let rss_mb = peak_rss_mb(&std::fs::read_to_string(time_file).unwrap_or_default())
        .ok_or("no peak memory in the `time` output")?;
    let commits = index["commits"]
        .as_u64()
        .ok_or("index printed no commit count")?;
    let path = index["index"].as_str().ok_or("index printed no path")?;
    let size_mb = std::fs::metadata(path)
        .map_err(|e| format!("{path}: {e}"))?
        .len() as f64
        / 1e6;
    let hash = json_of(
        &mut sb.command(bin, &["--json", "verify", "--dir", &repo_s], None),
        "cartograph verify",
    )?;
    // The single-repo index has no workspace, so `status` has no coverage to give: use the
    // blobs the extractors parsed (or took from the cache) over every blob the walk met.
    let b = &index["blobs"];
    let coverage_pct = match (
        b["total"].as_f64(),
        b["parsed"].as_f64(),
        b["from_cache"].as_f64(),
    ) {
        (Some(t), Some(p), Some(c)) => Some(if t == 0.0 { 100.0 } else { (p + c) * 100.0 / t }),
        _ => None,
    };
    let m = Measured {
        seconds,
        rss_mb,
        index_mb_per_1000: size_mb * 1000.0 / commits.max(1) as f64,
        coverage_pct,
        fact_hash: hash["ours"].as_str().unwrap_or_default().to_owned(),
    };
    Ok((m, commits))
}

fn write_results(
    out: &Path,
    row: &Row,
    m: &Measured,
    commits: u64,
    bad: &[String],
    tolerance: f64,
    isolated: bool,
) -> Result<(), String> {
    let cov = m
        .coverage_pct
        .map_or("n/a".to_owned(), |c| format!("{c:.1}%"));
    let j = json!({
        "row": row.name, "kind": row.kind, "stresses": row.stresses, "sha": row.sha, "budgets": row.status,
        "commits": commits, "isolated_network": isolated,
        "seconds": m.seconds, "rss_mb": m.rss_mb, "index_mb_per_1000_commits": m.index_mb_per_1000,
        "parse_coverage_pct": m.coverage_pct, "fact_hash": m.fact_hash,
        "budget": { "max_seconds": row.max_seconds, "max_rss_mb": row.max_rss_mb,
                    "max_index_mb_per_1000": row.max_index_mb_per_1000,
                    "min_parse_coverage_pct": row.min_parse_coverage_pct,
                    "tolerance_pct": tolerance },
        "violations": bad, "pass": bad.is_empty(),
    });
    let md = format!(
        "| row | commits | time (budget) | peak memory (budget) | index MB / 1,000 commits (budget) \
         | parse coverage (floor) | fact hash | budgets | result |\n\
         |---|---|---|---|---|---|---|---|---|\n\
         | {} | {commits} | {:.1} s ({}) | {:.0} MB ({}) | {:.1} ({}) | {cov} ({}%) | `{}` | {} | {} |\n",
        row.name,
        m.seconds,
        row.max_seconds,
        m.rss_mb,
        row.max_rss_mb,
        m.index_mb_per_1000,
        row.max_index_mb_per_1000,
        row.min_parse_coverage_pct,
        m.fact_hash.get(..16).unwrap_or(&m.fact_hash),
        row.status,
        if bad.is_empty() {
            "pass".to_owned()
        } else {
            format!("FAIL: {}", bad.join("; "))
        },
    );
    let w = |ext: &str, s: String| {
        let p = out.join(format!("{}.{ext}", row.name));
        std::fs::write(&p, s).map_err(|e| format!("{p:?}: {e}"))
    };
    w(
        "json",
        serde_json::to_string_pretty(&j).unwrap_or_default() + "\n",
    )?;
    w("md", md)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_devices_reads_both_tables() {
        let v4 = "Iface\tDestination\tGateway\neth0\t00000000\t010011AC\n";
        let v6 = "00000000000000000000000000000000 00 0 00 0 ffffffff 00000001 00000000 00200200       lo\n";
        assert_eq!(route_devices(v4, v6), ["eth0", "lo"]);
        assert!(
            route_devices("Iface\tDestination\n", v6)
                .iter()
                .all(|d| d == "lo")
        );
    }

    fn row() -> Row {
        Row {
            name: "r".into(),
            kind: "git".into(),
            url: String::new(),
            sha: String::new(),
            stresses: String::new(),
            status: "proposed".into(),
            max_seconds: 100.0,
            max_rss_mb: 1000.0,
            max_index_mb_per_1000: 10.0,
            min_parse_coverage_pct: 80.0,
            fact_hash: String::new(),
        }
    }

    fn ok() -> Measured {
        Measured {
            seconds: 90.0,
            rss_mb: 900.0,
            index_mb_per_1000: 9.0,
            coverage_pct: Some(85.0),
            fact_hash: "abc".into(),
        }
    }

    #[test]
    fn within_budget_passes() {
        assert!(violations(&row(), &ok(), 15.0).is_empty());
    }

    #[test]
    fn a_regression_of_more_than_the_tolerance_fails_and_up_to_it_passes() {
        let at = Measured {
            seconds: 114.9,
            ..ok()
        };
        assert!(
            violations(&row(), &at, 15.0).is_empty(),
            "just under 15% over is allowed"
        );
        let over = Measured {
            seconds: 115.1,
            ..ok()
        };
        assert_eq!(violations(&row(), &over, 15.0).len(), 1);
        let mem = Measured {
            rss_mb: 1200.0,
            ..ok()
        };
        assert!(violations(&row(), &mem, 15.0)[0].contains("peak memory"));
        let size = Measured {
            index_mb_per_1000: 12.0,
            ..ok()
        };
        assert!(violations(&row(), &size, 15.0)[0].contains("index size"));
    }

    #[test]
    fn coverage_floor_and_missing_coverage_fail() {
        let low = Measured {
            coverage_pct: Some(60.0),
            ..ok()
        };
        assert!(violations(&row(), &low, 15.0)[0].contains("coverage"));
        let none = Measured {
            coverage_pct: None,
            ..ok()
        };
        assert_eq!(violations(&row(), &none, 15.0).len(), 1);
        let no_floor = Row {
            min_parse_coverage_pct: 0.0,
            ..row()
        };
        assert!(violations(&no_floor, &none, 15.0).is_empty());
    }

    #[test]
    fn a_pinned_fact_hash_must_match() {
        let pinned = Row {
            fact_hash: "def".into(),
            ..row()
        };
        assert!(violations(&pinned, &ok(), 15.0)[0].contains("fact hash"));
    }

    #[test]
    fn reads_peak_memory_from_gnu_and_bsd_time() {
        assert_eq!(
            peak_rss_mb("\tMaximum resident set size (kbytes): 2048\n"),
            Some(2.0)
        );
        assert_eq!(
            peak_rss_mb("  3145728  maximum resident set size\n"),
            Some(3.0)
        );
        assert_eq!(peak_rss_mb("nothing"), None);
    }

    /// The committed manifest parses, every git row is pinned to a full SHA, names are unique.
    #[test]
    fn the_manifest_is_pinned() {
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../bench/large-repos.toml"
        ))
        .unwrap();
        let m: Manifest = toml::from_str(&text).unwrap();
        assert!(m.tolerance_pct > 0.0 && !m.row.is_empty());
        let mut names: Vec<_> = m.row.iter().map(|r| r.name.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), m.row.len());
        for r in m.row.iter().filter(|r| r.kind == "generated") {
            assert!(
                ["odd-paths", "lfs-submodule"].contains(&r.name.as_str()),
                "{} has no generator",
                r.name
            );
        }
        for r in m.row.iter().filter(|r| r.kind == "git") {
            assert!(
                r.url.starts_with("https://") && r.sha.len() == 40,
                "{} is not pinned",
                r.name
            );
        }
    }
}
