//! AI-17: the retrieval inspector over a real listener. A finished run's context is read back by
//! turn id, as a golden; an unknown turn and an unknown workspace are 404s; and the thread
//! listing never carries it.

mod common;

use common::*;
use serde_json::{Value, json};

fn path(r: &Running, tail: &str) -> String {
    format!("/api/v1/w/{}/ask/{tail}", r.ws)
}

#[test]
fn a_finished_turn_serves_its_context_and_listings_never_carry_it() {
    let r = start();
    let a = write(
        &r,
        "POST",
        &path(&r, "runs"),
        Some(&json!({"question": "What does a.ts do?", "thread_id": "t-ctx"}).to_string()),
    );
    assert_eq!(a.status, 200, "{}", a.body);
    let thread = get(&r, &path(&r, "threads/t-ctx")).json();
    let turn = thread["data"]["turns"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let c = get(&r, &path(&r, &format!("turns/{turn}/context")));
    assert_eq!(c.status, 200, "{}", c.body);
    assert!(c.headers["content-type"].starts_with("application/json"));
    let v: Value = c.json();
    insta::assert_snapshot!(
        "context_engine_only",
        serde_json::to_string_pretty(&v).unwrap()
    );

    // One turn's context is for the inspector alone: threads and listings stay small.
    for listing in [
        get(&r, &path(&r, "threads")).body,
        get(&r, &path(&r, "threads/t-ctx")).body,
    ] {
        assert!(!listing.contains("\"blocks\"") && !listing.contains("\"system\""));
    }

    assert_eq!(
        get(&r, &path(&r, "turns/nope/context")).status,
        404,
        "an unknown turn"
    );
    assert_eq!(get(&r, "/api/v1/w/nowhere/ask/turns/x/context").status, 404);
    // Forgetting the thread takes the context with it.
    assert_eq!(
        write(&r, "DELETE", &path(&r, "threads/t-ctx"), None).status,
        204
    );
    assert_eq!(
        get(&r, &path(&r, &format!("turns/{turn}/context"))).status,
        404
    );
}
