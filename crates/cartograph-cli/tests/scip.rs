//! `cartograph scip export` and `scip import` (XS-27): an export is a file, importing it again
//! changes no fact (`verify` prints the same hash), and a file that isn't SCIP is refused.

use std::path::Path;
use std::process::{Command, Output};

use cartograph_git::fixture::Fixture;

fn cartograph(home: &Path, args: &[&std::ffi::OsStr]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cartograph"))
        .args(args)
        .env("CARTOGRAPH_HOME", home)
        .output()
        .unwrap()
}

fn hash(home: &Path, dir: &Path) -> String {
    let v = cartograph(
        home,
        &["verify".as_ref(), "--dir".as_ref(), dir.as_os_str()],
    );
    assert_eq!(v.status.code(), Some(0), "{v:?}");
    String::from_utf8_lossy(&v.stdout).trim().to_owned()
}

#[test]
fn export_then_import_leaves_the_fact_hash_alone() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let mut f = Fixture::init(&d.path().join("repo"));
    f.write(
        "a.ts",
        "import { b } from './b';\nexport function a() {\n  b();\n}\n",
    );
    f.write("b.ts", "export function b() {}\n");
    f.commit("one");
    let built = cartograph(&home, &["index".as_ref(), f.dir.as_os_str()]);
    assert_eq!(built.status.code(), Some(0), "{built:?}");
    let dir = f.dir.as_os_str();
    let before = hash(&home, &f.dir);

    let file = d.path().join("index.scip");
    let out = cartograph(
        &home,
        &[
            "scip".as_ref(),
            "export".as_ref(),
            "--repo".as_ref(),
            "repo".as_ref(),
            "-o".as_ref(),
            file.as_os_str(),
            "--dir".as_ref(),
            dir,
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let size = std::fs::metadata(&file).unwrap().len();
    assert!(size > 50, "an export has the metadata and two documents");
    assert!(!d.path().join("index.scip.partial").exists());

    let imp = cartograph(
        &home,
        &[
            "scip".as_ref(),
            "import".as_ref(),
            file.as_os_str(),
            "--repo".as_ref(),
            "repo".as_ref(),
            "--dir".as_ref(),
            dir,
        ],
    );
    assert_eq!(imp.status.code(), Some(0), "{imp:?}");
    let said = String::from_utf8_lossy(&imp.stdout);
    assert!(
        said.contains("imported 2 documents") && said.contains("0 held"),
        "{said}"
    );
    assert_eq!(hash(&home, &f.dir), before);
}

#[test]
fn a_file_that_is_not_scip_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let mut f = Fixture::init(&d.path().join("repo"));
    f.write("a.ts", "export function a() {}\n");
    f.commit("one");
    let built = cartograph(&home, &["index".as_ref(), f.dir.as_os_str()]);
    assert_eq!(built.status.code(), Some(0), "{built:?}");
    let before = hash(&home, &f.dir);
    let bad = d.path().join("bad.scip");
    std::fs::write(&bad, b"definitely not protobuf \xff\xff\xff").unwrap();
    for (file, repo) in [
        (bad.as_path(), "repo"),
        (d.path(), "repo"),
        (bad.as_path(), "nope"),
    ] {
        let r = cartograph(
            &home,
            &[
                "scip".as_ref(),
                "import".as_ref(),
                file.as_os_str(),
                "--repo".as_ref(),
                repo.as_ref(),
                "--dir".as_ref(),
                f.dir.as_os_str(),
            ],
        );
        assert_ne!(r.status.code(), Some(0), "{r:?}");
    }
    assert_eq!(hash(&home, &f.dir), before);
}
