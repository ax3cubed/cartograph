//! HD-14 at the command line: an index written by a newer Cartoline that this one can't read
//! ends the command with exit code 1 and the upgrade line (E2); one it can read opens read-only.
//! The store crate's `tests/format_compat.rs` covers the open rules; this checks what the user
//! sees. The golden index is the store crate's.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use cartoline_facts::FactCache;
use cartoline_git::fixture::Fixture;

fn cartoline(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cartoline"))
        .args(args)
        .env("CARTOLINE_HOME", home)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// An indexed one-repo workspace; returns the repo folder and the workspace's index file.
fn indexed(root: &Path) -> (PathBuf, PathBuf) {
    let (repo, index, _) = indexed_with_manifest(root);
    (repo, index)
}

/// [`indexed`], and the folder that holds `cartoline.yaml` and the override file.
fn indexed_with_manifest(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let data = root.join("data");
    let mut f = Fixture::init(&root.join("repo"));
    f.write("a.ts", "export const a = 1;");
    f.commit("one");
    let plan = cartoline_discovery::setup::plan(&f.dir, None).unwrap();
    let applied = cartoline_discovery::setup::apply(&plan, &data).unwrap();
    let ws = cartoline_server::workspace(&data, &applied.workspace_id).unwrap();
    let mut cache = FactCache::open(&data.join("cache/facts.db")).unwrap();
    cartoline_index::sync::sync(&ws, &Default::default(), &mut cache).unwrap();
    let manifest_dir = plan.manifest_path.parent().unwrap().to_owned();
    (f.dir.clone(), ws.index_path(), manifest_dir)
}

fn set_versions(index: &Path, format: i64, min_reader: i64) {
    let ix = cartoline_store::Index::open_write(index).unwrap();
    ix.conn
        .execute_batch(&format!(
            "UPDATE meta SET value = {format} WHERE key = 'format_version';
             UPDATE meta SET value = {min_reader} WHERE key = 'min_reader_version';"
        ))
        .unwrap();
}

fn current() -> i64 {
    cartoline_store::FORMAT_VERSION
}

#[test]
fn a_newer_unreadable_index_exits_1_with_the_upgrade_line() {
    let d = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(d.path()).unwrap();
    let (repo, index) = indexed(&root);
    set_versions(&index, current() + 1, current() + 1);
    let o = cartoline(
        &root.join("data"),
        &["verify", "--dir", repo.to_str().unwrap()],
    );
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(1), "{err}");
    assert!(err.contains("needs a newer Cartoline"), "{err}");
    assert!(err.contains("upgrade Cartoline"), "{err}");
    assert!(index.exists(), "the file is left as it was");
}

#[test]
fn a_newer_readable_index_is_still_read() {
    let d = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(d.path()).unwrap();
    let (repo, index) = indexed(&root);
    set_versions(&index, current() + 1, current());
    let o = cartoline(
        &root.join("data"),
        &["verify", "--dir", repo.to_str().unwrap()],
    );
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(0), "{err}");
    assert!(!err.contains("needs a newer"), "{err}");
}

#[test]
fn a_newer_manifest_exits_1_with_the_upgrade_line() {
    let d = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(d.path()).unwrap();
    let (repo, _, dir) = indexed_with_manifest(&root);
    let file = dir.join("cartoline.yaml");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("version: 1"));
    std::fs::write(&file, text.replace("version: 1", "version: 2")).unwrap();
    let args = ["status", "--dir", repo.to_str().unwrap()];
    let o = cartoline(&root.join("data"), &args);
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(1), "{err}");
    assert!(err.contains("version 2"), "{err}");
    assert!(err.contains("upgrade cartoline"), "{err}");
}

#[test]
fn a_newer_override_file_exits_1_with_the_upgrade_line() {
    let d = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(d.path()).unwrap();
    let (repo, _, dir) = indexed_with_manifest(&root);
    let file = dir.join("cartoline.overrides.yaml");
    std::fs::write(file, "version: 2\ncorrections: []\n").unwrap();
    let args = ["check", "--dir", repo.to_str().unwrap()];
    let o = cartoline(&root.join("data"), &args);
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(1), "{err}");
    assert!(err.contains("version 2"), "{err}");
    assert!(err.contains("upgrade cartoline"), "{err}");
}
