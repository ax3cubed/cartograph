//! `micro gate [BUDGETS] [CRITERION_DIR]` (SRV-31): reads criterion's results and fails when a
//! benchmark's mean is more than `tolerance_pct` over its ceiling in `budgets.toml`, or when a
//! budgeted benchmark has no result (renamed or deleted without its budget). A result with no budget
//! is reported, not failed, so adding a benchmark doesn't need a budget in the same change.
//!
//! Defaults: `bench/micro/budgets.toml` and `bench/target/criterion`, from the repository root.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde::Deserialize;

#[derive(Deserialize)]
struct Budgets {
    tolerance_pct: f64,
    /// Benchmark id (`group/name`) to its ceiling in microseconds.
    ceiling_us: BTreeMap<String, f64>,
}

/// Benchmark id to mean time in microseconds, from `<dir>/<group>/<name>/new/estimates.json`.
fn results(dir: &Path) -> Result<BTreeMap<String, f64>, String> {
    let mut out = BTreeMap::new();
    let groups =
        std::fs::read_dir(dir).map_err(|e| format!("can't read {}: {e}", dir.display()))?;
    for g in groups.flatten() {
        let Ok(benches) = std::fs::read_dir(g.path()) else {
            continue;
        };
        for b in benches.flatten() {
            let file = b.path().join("new").join("estimates.json");
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            let v: serde_json::Value =
                serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?;
            let ns = v["mean"]["point_estimate"]
                .as_f64()
                .ok_or_else(|| format!("{}: no mean.point_estimate", file.display()))?;
            let id = format!(
                "{}/{}",
                g.file_name().to_string_lossy(),
                b.file_name().to_string_lossy()
            );
            out.insert(id, ns / 1000.0);
        }
    }
    Ok(out)
}

/// One line per budget and per unbudgeted result; `false` when any budget failed.
fn check(b: &Budgets, got: &BTreeMap<String, f64>) -> (bool, Vec<String>) {
    let mut ok = true;
    let mut lines = Vec::new();
    for (id, ceiling) in &b.ceiling_us {
        let limit = ceiling * (1.0 + b.tolerance_pct / 100.0);
        match got.get(id) {
            None => {
                ok = false;
                lines.push(format!(
                    "FAIL {id}: no result (the benchmark was renamed or removed?)"
                ));
            }
            Some(&us) if us > limit => {
                ok = false;
                lines.push(format!(
                    "FAIL {id}: {us:.1} us, over the {ceiling:.1} us ceiling by more than {}%",
                    b.tolerance_pct
                ));
            }
            Some(&us) => lines.push(format!(
                "ok   {id}: {us:.1} us ({:.0}% of the {ceiling:.1} us ceiling)",
                100.0 * us / ceiling
            )),
        }
    }
    for (id, us) in got {
        if !b.ceiling_us.contains_key(id) {
            lines.push(format!("note {id}: {us:.1} us, no budget"));
        }
    }
    (ok, lines)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) != Some("gate") || args.len() > 3 {
        eprintln!("usage: micro gate [BUDGETS] [CRITERION_DIR]");
        return ExitCode::from(2);
    }
    let budgets = PathBuf::from(
        args.get(1)
            .map_or("bench/micro/budgets.toml", String::as_str),
    );
    let dir = PathBuf::from(args.get(2).map_or("bench/target/criterion", String::as_str));
    let b: Budgets = match std::fs::read_to_string(&budgets)
        .map_err(|e| e.to_string())
        .and_then(|t| toml::from_str(&t).map_err(|e| e.to_string()))
    {
        Ok(b) => b,
        Err(e) => {
            eprintln!("micro gate: {}: {e}", budgets.display());
            return ExitCode::FAILURE;
        }
    };
    let got = match results(&dir) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("micro gate: {e}");
            return ExitCode::FAILURE;
        }
    };
    let (ok, lines) = check(&b, &got);
    for l in &lines {
        println!("{l}");
    }
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn budgets(pairs: &[(&str, f64)]) -> Budgets {
        Budgets {
            tolerance_pct: 10.0,
            ceiling_us: pairs.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect(),
        }
    }

    #[test]
    fn within_the_tolerance_passes_past_it_fails_and_a_missing_result_fails() {
        let got: BTreeMap<String, f64> = [
            ("a/x".to_owned(), 109.0),
            ("a/y".to_owned(), 111.0),
            ("a/z".to_owned(), 1.0),
        ]
        .into();
        assert!(check(&budgets(&[("a/x", 100.0)]), &got).0);
        assert!(!check(&budgets(&[("a/y", 100.0)]), &got).0);
        assert!(!check(&budgets(&[("a/gone", 100.0)]), &got).0);
        let (_, lines) = check(&budgets(&[("a/x", 100.0)]), &got);
        assert!(lines.iter().any(|l| l.starts_with("note a/z")));
    }

    #[test]
    fn reads_criterion_estimates() {
        let d = tempfile::tempdir().unwrap();
        let new = d.path().join("g").join("b").join("new");
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(
            new.join("estimates.json"),
            r#"{"mean":{"point_estimate":2500.0}}"#,
        )
        .unwrap();
        // criterion's own report folder has no estimates and is skipped.
        std::fs::create_dir_all(d.path().join("report")).unwrap();
        let r = results(d.path()).unwrap();
        assert_eq!(r.get("g/b"), Some(&2.5));
        assert_eq!(r.len(), 1);
    }
}
