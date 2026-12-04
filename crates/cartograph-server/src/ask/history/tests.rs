use super::*;

fn data() -> (tempfile::TempDir, std::path::PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let data = d.path().join("data");
    std::fs::create_dir_all(cartograph_core::paths::workspace_dir(&data, "w")).unwrap();
    (d, data)
}

fn done(calls: &[CallLog]) -> Finished<'_> {
    Finished {
        end: End::Done,
        plan: None,
        answer: &[],
        nodes: &[],
        links: &[],
        handles: json!([]),
        calls,
        model: None,
        fact_hash: "g1".into(),
        ms: 1,
    }
}

#[test]
fn scrub_hides_key_shaped_words_and_leaves_prose() {
    assert_eq!(scrub("use sk-abcdefghijklmnop1234 now"), "use [key] now");
    assert_eq!(scrub("Bearer abcdefgh12345678"), "Bearer [key]");
    assert_eq!(scrub("key AIzaSyA-123456789012345,"), "key [key]");
    let prose = "what breaks if I change schema.ts?";
    assert_eq!(scrub(prose), prose);
}

#[test]
fn a_missing_workspace_folder_writes_nothing() {
    let (_d, data) = data();
    begin(&data, "nope", "t", "u", "q", None).unwrap();
    assert!(list(&data, "nope", 0, 30).unwrap().0.is_empty());
    assert!(!cartograph_core::paths::workspace_dir(&data, "nope").exists());
}

#[test]
fn a_crash_mid_turn_leaves_a_running_stub_that_reads_as_an_empty_turn() {
    let (_d, data) = data();
    begin(&data, "w", "t", "t-1", "what is a?", Some("2026-01-01")).unwrap();
    // No finish: the process died. The thread and its turn are still there.
    let t = get(&data, "w", "t").unwrap().unwrap();
    assert_eq!(t.turns.len(), 1);
    assert_eq!(t.turns[0].question, "what is a?");
    assert!(t.turns[0].answer.is_empty());
    let c = crate::activity::open(&data, "w").unwrap().unwrap();
    let status: String = c
        .query_row("SELECT status FROM ask_turn", [], |r| r.get(0))
        .unwrap();
    assert_eq!(status, "running");
}

#[test]
fn the_file_is_ask_db_with_its_own_id_wal_and_private_mode() {
    let (_d, data) = data();
    begin(&data, "w", "t", "t-1", "q", None).unwrap();
    let path = cartograph_core::paths::workspace_dir(&data, "w").join("ask.db");
    let c = Connection::open(&path).unwrap();
    let id: i64 = c
        .query_row("PRAGMA application_id", [], |r| r.get(0))
        .unwrap();
    let mode: String = c
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    let v: i64 = c
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!((id, mode.as_str(), v), (0x4341_534b, "wal", 1));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let m = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(m & 0o777, 0o600);
    }
}

#[test]
fn forget_keeps_the_activity_rows() {
    let (_d, data) = data();
    begin(&data, "w", "t", "t-1", "q", None).unwrap();
    let c = crate::activity::open(&data, "w").unwrap().unwrap();
    c.execute(
        "INSERT INTO activity (at, kind, text, detail, href) VALUES (1, 'sync', 'x', 'y', 'z')",
        [],
    )
    .unwrap();
    drop(c);
    forget(&data, "w").unwrap();
    let c = crate::activity::open(&data, "w").unwrap().unwrap();
    let n: i64 = c
        .query_row("SELECT COUNT(*) FROM activity", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1, "--forget clears Ask tables only");
    assert!(list(&data, "w", 0, 30).unwrap().0.is_empty());
}

#[test]
fn many_writers_opening_and_writing_at_once_all_land() {
    let (_d, data) = data();
    let handles: Vec<_> = (0..8)
        .map(|i| {
            let data = data.clone();
            std::thread::spawn(move || {
                for j in 0..5 {
                    let turn = format!("t{i}-{j}");
                    begin(&data, "w", &format!("th{i}"), &turn, "q", None).unwrap();
                    finish(&data, "w", &turn, &done(&[])).unwrap();
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let (threads, _) = list(&data, "w", 0, 30).unwrap();
    assert_eq!(threads.len(), 8);
    assert!(threads.iter().all(|t| t.turns.len() == 5));
}

#[test]
fn tool_args_past_the_cap_keep_their_counts_not_their_args() {
    let (_d, data) = data();
    begin(&data, "w", "t", "t-1", "q", None).unwrap();
    let big = json!({"x": "a".repeat(MAX_TURN_BYTES)});
    let call = |id: &str| CallLog {
        call_id: id.into(),
        tool: "find".into(),
        args: big.clone(),
        rows: 7,
        handles: vec![],
        ms: 3,
    };
    let calls = [call("c1"), call("c2")];
    finish(&data, "w", "t-1", &done(&calls)).unwrap();
    let t = get(&data, "w", "t").unwrap().unwrap();
    let got = &t.turns[0].tool_calls;
    assert_eq!(got.len(), 2);
    assert!(
        got.iter()
            .all(|c| c.rows == 7 && c.ms == 3 && c.args == json!({}))
    );
}

#[test]
fn a_turn_stored_with_a_flagged_sentence_reads_without_it() {
    let (_d, data) = data();
    begin(&data, "w", "t", "t-1", "q", None).unwrap();
    finish(&data, "w", "t-1", &done(&[])).unwrap();
    // The shape a turn had before unsupported sentences were removed.
    let c = crate::activity::open(&data, "w").unwrap().unwrap();
    c.execute(
        "UPDATE ask_turn SET answer = ?1 WHERE id = 't-1'",
        [r#"[{"p":0,"text":"Kept.","cites":[],"supported":true},
             {"p":0,"text":"Flagged.","cites":[],"supported":false}]"#],
    )
    .unwrap();
    let t = get(&data, "w", "t").unwrap().unwrap();
    let said: Vec<_> = t.turns[0].answer.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(said, ["Kept."]);
}
