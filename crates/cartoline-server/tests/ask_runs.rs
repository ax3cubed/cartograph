//! AI-04: the run API over a real listener. With no provider a question streams the engine's
//! answer; the endpoint is a write (token, Origin, JSON only, closed body, caps); Stop and
//! reattach are routes of their own.

mod common;

use common::*;
use proptest::prelude::*;
use serde_json::{Value, json};

/// The `(event, data)` pairs of an SSE body, chunk sizes and comments skipped.
fn events(body: &str) -> Vec<(String, Value)> {
    let (mut out, mut name) = (Vec::new(), String::new());
    for line in body.lines() {
        if let Some(e) = line.strip_prefix("event: ") {
            name = e.to_owned();
        } else if let Some(d) = line.strip_prefix("data: ") {
            out.push((name.clone(), serde_json::from_str(d).unwrap_or(Value::Null)));
        }
    }
    out
}

fn runs(r: &Running) -> String {
    format!("/api/v1/w/{}/ask/runs", r.ws)
}

fn ask(r: &Running, body: &Value) -> Reply {
    write(r, "POST", &runs(r), Some(&body.to_string()))
}

#[test]
fn with_no_provider_a_question_streams_the_engines_answer_and_can_be_reattached() {
    let r = start();
    let reply = ask(&r, &json!({"question": "What does a.ts do?"}));
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(reply.headers["content-type"], "text/event-stream");
    let ev = events(&reply.body);
    let names: Vec<&str> = ev.iter().map(|e| e.0.as_str()).collect();
    assert_eq!(names.first(), Some(&"run.started"));
    assert_eq!(names[1], "plan");
    assert!(names.contains(&"tool.call") && names.contains(&"tool.result"));
    assert_eq!(&names[names.len() - 2..], ["answer", "done"]);
    assert_eq!(ev.last().unwrap().1["status"], "done");
    assert_eq!(ev.last().unwrap().1["stats"]["plan"], "describe");
    let sentences = ev[names.len() - 2].1["sentences"].as_array().unwrap().len();
    assert!(sentences > 0);

    // The run outlives its connection (N8): a late reader gets the rest, from after=…
    let id = ev[0].1["run_id"].as_str().unwrap();
    let path = format!("{}/{id}/events", runs(&r));
    let again = get(&r, &path);
    assert_eq!(again.status, 200);
    assert_eq!(events(&again.body).len(), ev.len());
    let tail = get(&r, &format!("{path}?after={}", ev.len() - 1));
    assert_eq!(
        events(&tail.body)
            .iter()
            .map(|e| e.0.as_str())
            .collect::<Vec<_>>(),
        ["done"]
    );
    // Stopping a finished run is allowed and changes nothing; an unknown one is a 404.
    let stop = write(&r, "DELETE", &format!("{}/{id}", runs(&r)), None);
    assert_eq!(stop.status, 204);
    let none = write(&r, "DELETE", &format!("{}/nope", runs(&r)), None);
    assert_eq!((none.status, none.code().as_str()), (404, "not_found"));
    assert_eq!(get(&r, &format!("{}/nope/events", runs(&r))).status, 404);
}

#[test]
fn a_slash_command_and_a_mention_force_the_plan() {
    let r = start();
    let reply = ask(&r, &json!({"question": "/changes since June"}));
    let ev = events(&reply.body);
    assert_eq!(ev.last().unwrap().1["stats"]["plan"], "history");
    let reply = ask(&r, &json!({"question": "/path @one"}));
    assert_eq!(
        events(&reply.body).last().unwrap().1["stats"]["title"],
        "Pick two nodes"
    );
    let cmds = get(&r, &format!("/api/v1/w/{}/ask/commands", r.ws)).json();
    assert_eq!(cmds["data"].as_array().unwrap().len(), 4);
}

#[test]
fn it_is_a_write_with_every_guard_a_write_has() {
    let r = start();
    let body = json!({"question": "hello"}).to_string();
    let p = r.info.port;
    let head = |extra: &str| {
        format!(
            "POST {} HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nOrigin: {}\r\nAuthorization: Bearer {}{extra}",
            runs(&r),
            r.info.origin(),
            r.info.token
        )
    };
    // No JSON content type: refused (no simple-request CSRF).
    let plain = send(p, &head("\r\nContent-Type: text/plain"), Some(&body));
    assert_eq!(
        (plain.status, plain.code().as_str()),
        (415, "unsupported_media_type")
    );
    let none = send(p, &head(""), Some(&body));
    assert_eq!(none.status, 415);
    // No Origin, no token, a foreign Origin.
    let no_origin = format!(
        "POST {} HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json",
        runs(&r),
        r.info.token
    );
    assert_eq!(send(p, &no_origin, Some(&body)).status, 403);
    let no_token = format!(
        "POST {} HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nOrigin: {}\r\nContent-Type: application/json",
        runs(&r),
        r.info.origin()
    );
    assert_eq!(send(p, &no_token, Some(&body)).status, 401);
    let foreign =
        head("\r\nContent-Type: application/json").replace(&r.info.origin(), "http://evil.example");
    assert_eq!(send(p, &foreign, Some(&body)).status, 403);
}

#[test]
fn the_request_is_a_closed_body_with_a_question_cap_and_a_body_cap() {
    let r = start();
    let bad = |v: Value| {
        let o = ask(&r, &v);
        assert_eq!(
            (o.status, o.code().as_str()),
            (400, "bad_request"),
            "{v}: {}",
            o.body
        );
    };
    // No base URL and no key, ever: the schema has no such field.
    bad(json!({"question": "x", "base_url": "http://169.254.169.254"}));
    bad(json!({"question": "x", "key": "sk-canary"}));
    bad(json!({"question": ""}));
    bad(json!({"question": "   "}));
    bad(json!({"question": "x".repeat(4_001)}));
    bad(json!({"question": "x", "at": "yesterday"}));
    bad(json!({"question": "x", "thread_id": "../../etc"}));
    bad(json!({"mentions": []}));
    // 4,000 characters is the most allowed (and characters, not bytes).
    let ok = ask(&r, &json!({"question": "é".repeat(4_000)}));
    assert_eq!(ok.status, 200);
    // 64 KB of body is the most read.
    let big = ask(
        &r,
        &json!({"question": "x", "thread_id": "a".repeat(70_000)}),
    );
    assert_eq!(big.status, 413, "{}", big.body);
    // An unknown workspace.
    let o = write(
        &r,
        "POST",
        "/api/v1/w/00000000/ask/runs",
        Some(r#"{"question":"x"}"#),
    );
    assert_eq!((o.status, o.code().as_str()), (404, "not_found"));
}

proptest! {
    /// Whatever the body, the answer is a stream or a JSON error, never a server error.
    #[test]
    fn fuzzed_bodies_never_reach_a_5xx(
        raw in proptest::collection::vec(any::<u8>(), 0..200),
        q in ".{0,60}",
        extra in proptest::option::of("[a-z_]{1,12}"),
        mentions in proptest::collection::vec("[a-z0-9]{1,8}", 0..4),
    ) {
        static R: std::sync::OnceLock<std::sync::Mutex<Running>> = std::sync::OnceLock::new();
        let r = R.get_or_init(|| std::sync::Mutex::new(start())).lock().unwrap_or_else(|p| p.into_inner());
        let mut v = json!({"question": q, "mentions": mentions});
        if let Some(k) = extra {
            v[k] = json!(1);
        }
        for body in [String::from_utf8_lossy(&raw).into_owned(), v.to_string()] {
            let o = write(&r, "POST", &runs(&r), Some(&body));
            prop_assert!(
                matches!(o.status, 200 | 400 | 404 | 413 | 415 | 422 | 429),
                "{body:?} -> {} {}", o.status, o.body
            );
            if o.status != 200 {
                prop_assert!(o.body.contains("\"error\"") || o.status == 413, "{}", o.body);
            }
        }
    }
}
