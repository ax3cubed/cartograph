//! `cartograph ask` (AI-18) through the binary: one in-process run, its stored turn, `--history`
//! and `--forget`.

use std::path::Path;
use std::process::{Command, Output, Stdio};

use cartograph_facts::FactCache;
use cartograph_git::fixture::Fixture;
use serde_json::Value;

fn cartograph(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cartograph"))
        .args(args)
        .env("CARTOGRAPH_HOME", home)
        .env("CARTOGRAPH_KEYSTORE", "file")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn init(data: &Path, dir: &Path) {
    let plan = cartograph_discovery::setup::plan(dir, None).unwrap();
    let applied = cartograph_discovery::setup::apply(&plan, data).unwrap();
    let ws = cartograph_server::workspace(data, &applied.workspace_id).unwrap();
    let mut cache = FactCache::open(&data.join("cache/facts.db")).unwrap();
    cartograph_index::sync::sync(&ws, &Default::default(), &mut cache).unwrap();
}

#[test]
fn ask_answers_stores_the_turn_and_forgets_it() {
    let d = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(d.path()).unwrap();
    let data = root.join("data");
    let mut f = Fixture::init(&root.join("repo"));
    f.write("a.ts", "import './b';");
    f.write("b.ts", "");
    f.commit("one");
    init(&data, &f.dir);
    let dir = f.dir.to_str().unwrap();

    let o = cartograph(&data, &["ask", "what imports b.ts?", "--json", dir]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["schema"], 1);
    assert_eq!(v["status"], "done");
    assert!(!v["answer"].as_array().unwrap().is_empty());
    let thread = v["thread_id"].as_str().unwrap().to_owned();

    let o = cartograph(&data, &["ask", "what imports b.ts?", "--no-model", dir]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(String::from_utf8_lossy(&o.stdout).contains("\nthread "));

    let o = cartograph(&data, &["ask", "--history", "--json", "--dir", dir]);
    let h: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert!(
        h["threads"].as_array().unwrap().iter().any(
            |t| t["id"] == thread.as_str() && t["turns"][0]["question"] == "what imports b.ts?"
        )
    );

    // Off a terminal, forgetting needs --yes.
    let o = cartograph(&data, &["ask", "--forget", "--dir", dir]);
    assert_eq!(o.status.code(), Some(2));
    let o = cartograph(&data, &["ask", "--forget", "--yes", "--dir", dir]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let o = cartograph(&data, &["ask", "--history", "--json", "--dir", dir]);
    let h: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert!(h["threads"].as_array().unwrap().is_empty());
}

/// AI-21: `summarize` does nothing until the setting is on, and then says no model is ready (none
/// is built in yet). The job's behaviour is tested in the server crate against a fake model.
#[test]
fn summarize_is_off_by_default_and_needs_a_model() {
    let d = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(d.path()).unwrap();
    let data = root.join("data");
    let mut f = Fixture::init(&root.join("repo"));
    f.write("a.ts", "import './b';");
    f.write("b.ts", "");
    f.commit("one");
    init(&data, &f.dir);
    let dir = f.dir.to_str().unwrap();

    let o = cartograph(&data, &["summarize", dir]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("summaries are off"));

    std::fs::write(data.join("ai-privacy.json"), r#"{"summaries": true}"#).unwrap();
    let o = cartograph(&data, &["summarize", dir]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("no model is ready"));
}
