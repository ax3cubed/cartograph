//! `cartograph report` (SRV-25): a forced extractor failure gives a report with none of the
//! fixture's file names, code, commit messages or remote address, asserted by search.

use std::path::Path;
use std::process::{Command, Output};

use cartograph_git::fixture::Fixture;

const FILE: &str = "src/payments/stripe_webhook.ts";
const CODE: &str = "const hunter2Secret = loadVault();";
const MESSAGE: &str = "fix the payroll leak";
const REMOTE: &str = "https://deploy-user:tok3n@git.acme-ledger.example/acme/ledger-core.git";

fn cartograph(home: &Path, args: &[&Path], first: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cartograph"))
        .arg(first)
        .args(args)
        .env("CARTOGRAPH_HOME", home)
        .output()
        .unwrap()
}

#[test]
fn a_forced_extractor_failure_gives_a_report_with_none_of_the_fixture() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let mut f = Fixture::init(&d.path().join("acme-ledger-checkout"));
    f.git(&["remote", "add", "origin", REMOTE]);
    f.write(FILE, &format!("import './util';\n{CODE}\n"));
    f.write("src/payments/util.ts", "export {};");
    f.commit(MESSAGE);

    // Force the failure: the blob an extractor is about to read is damaged on disk.
    let oid = f
        .git(&["rev-parse", &format!("HEAD:{FILE}")])
        .trim()
        .to_owned();
    let obj = f.dir.join(".git/objects").join(&oid[..2]).join(&oid[2..]);
    assert!(obj.exists(), "a loose object");
    let mut perm = std::fs::metadata(&obj).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perm.set_readonly(false);
    std::fs::set_permissions(&obj, perm).unwrap();
    std::fs::write(&obj, b"not a zlib stream").unwrap();

    let failed = cartograph(&home, &[&f.dir], "index");
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");

    let report = cartograph(&home, &[], "report");
    assert_eq!(report.status.code(), Some(0), "{report:?}");
    let said = String::from_utf8_lossy(&report.stdout);
    assert!(said.contains("/issues/new"), "{said}");
    let path = said
        .lines()
        .next()
        .and_then(|l| l.strip_prefix("wrote "))
        .unwrap_or_else(|| panic!("{said}"));
    let text = std::fs::read_to_string(path).unwrap();

    assert!(text.contains("failing step: extract"), "{text}");
    assert!(text.contains("extractor: ts-imports"), "{text}");
    assert!(text.contains("blobs: 2"), "{text}");
    assert!(
        text.contains(&format!("os: {}", std::env::consts::OS)),
        "{text}"
    );
    // The report and the record both: nothing of the fixture in either.
    let logs = std::fs::read_to_string(home.join("logs/failures.jsonl")).unwrap();
    for (what, hay) in [("report", &text), ("record", &logs)] {
        for secret in [
            "stripe_webhook",
            "payments",
            "util.ts",
            "hunter2",
            "loadVault",
            "payroll",
            "acme",
            "ledger",
            "tok3n",
            "deploy-user",
            "example",
            "checkout",
            &oid,
            &oid[..12],
            d.path().to_str().unwrap(),
        ] {
            assert!(!hay.contains(secret), "{secret} is in the {what}:\n{hay}");
        }
    }
}

#[test]
fn no_failure_means_no_report() {
    let d = tempfile::tempdir().unwrap();
    let out = cartograph(d.path(), &[], "report");
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stdout).contains("nothing to report"));
    assert!(!d.path().join("reports").exists());
}
