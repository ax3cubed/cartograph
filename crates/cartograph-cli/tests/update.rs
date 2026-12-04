//! SRV-30: `cartograph update --check` against a loopback feed, and `cartograph schema`.
//! Every request here goes to 127.0.0.1 through `CARTOGRAPH_UPDATE_FEED`, so the suite stays clean
//! under `scripts/egress.sh`; no test ever reaches the real release feed.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Output};
use std::thread::JoinHandle;

use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_cartograph");
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Serves one answer, then returns the request it got.
fn feed(status: &str, body: &str) -> (String, JoinHandle<String>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/releases/latest", l.local_addr().unwrap());
    let reply = format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
         connection: close\r\n\r\n{body}",
        body.len()
    );
    let h = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let mut req = Vec::new();
        let mut b = [0u8; 1024];
        while !req.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = s.read(&mut b).unwrap();
            if n == 0 {
                break;
            }
            req.extend_from_slice(&b[..n]);
        }
        s.write_all(reply.as_bytes()).unwrap();
        String::from_utf8_lossy(&req).into_owned()
    });
    (url, h)
}

fn run(args: &[&str], feed_url: Option<&str>) -> Output {
    let d = tempfile::tempdir().unwrap();
    let mut c = Command::new(BIN);
    c.args(args)
        .current_dir(d.path())
        .env("HOME", d.path())
        .env("CARTOGRAPH_HOME", d.path().join("data"));
    if let Some(u) = feed_url {
        c.env("CARTOGRAPH_UPDATE_FEED", u);
    }
    c.output().unwrap()
}

fn json(o: &Output) -> Value {
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| panic!("{e}: {o:?}"))
}

#[test]
fn a_newer_release_prints_the_command_and_nothing_is_downloaded() {
    let (url, server) = feed("200 OK", r#"{"tag_name":"v999.0.0","name":"x"}"#);
    let o = run(&["update", "--check", "--json"], Some(&url));
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    let j = json(&o);
    assert_eq!(j["current"], VERSION);
    assert_eq!(j["latest"], "999.0.0");
    assert_eq!(j["update_available"], true);
    // The test binary sits under target/, so its install method is unknown and the command is a
    // page to read, never something this process runs.
    assert_eq!(j["install"], "unknown");
    assert!(j["command"].as_str().unwrap().contains("/releases/latest"));
    let req = server.join().unwrap();
    assert!(req.starts_with("GET /releases/latest HTTP/1.1"), "{req}");
    assert!(req.to_lowercase().contains("user-agent: cartograph"));
}

#[test]
fn the_human_line_names_both_versions() {
    let (url, server) = feed("200 OK", r#"{"tag_name":"999.1.2"}"#);
    let o = run(&["update", "--check"], Some(&url));
    server.join().unwrap();
    assert_eq!(o.status.code(), Some(0));
    let t = String::from_utf8(o.stdout).unwrap();
    assert!(
        t.contains(&format!("update available: {VERSION} -> 999.1.2")),
        "{t}"
    );
    assert!(t.contains("run: "), "{t}");
}

#[test]
fn the_same_version_is_up_to_date() {
    let (url, server) = feed("200 OK", &format!(r#"{{"tag_name":"v{VERSION}"}}"#));
    let o = run(&["update", "--check", "--json"], Some(&url));
    server.join().unwrap();
    assert_eq!(o.status.code(), Some(0));
    let j = json(&o);
    assert_eq!(j["update_available"], false);
    assert_eq!(j["command"], Value::Null);
}

#[test]
fn an_older_release_is_up_to_date_too() {
    let (url, server) = feed("200 OK", r#"{"tag_name":"v0.0.1"}"#);
    let o = run(&["update", "--check", "--json"], Some(&url));
    server.join().unwrap();
    assert_eq!(json(&o)["update_available"], false);
}

#[test]
fn a_malformed_feed_fails_and_names_the_releases_page() {
    for body in [
        "not json",
        r#"{"name":"no tag"}"#,
        r#"{"tag_name":"nightly"}"#,
        "[]",
    ] {
        let (url, server) = feed("200 OK", body);
        let o = run(&["update", "--check"], Some(&url));
        server.join().unwrap();
        assert_eq!(o.status.code(), Some(1), "{body}: {o:?}");
        assert!(o.stdout.is_empty());
        let e = String::from_utf8(o.stderr).unwrap();
        assert!(e.contains("isn't a release"), "{body}: {e}");
        assert!(e.contains("/releases/latest"), "{e}");
    }
}

#[test]
fn a_feed_error_status_and_a_redirect_fail() {
    for status in ["500 Internal Server Error", "404 Not Found", "302 Found"] {
        let (url, server) = feed(status, "{}");
        let o = run(&["update", "--check"], Some(&url));
        server.join().unwrap();
        assert_eq!(o.status.code(), Some(1), "{status}: {o:?}");
    }
}

#[test]
fn an_unreachable_feed_fails_without_a_panic() {
    // A port nothing listens on: bind, note it, drop.
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let o = run(
        &["update", "--check"],
        Some(&format!("http://127.0.0.1:{port}/")),
    );
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(
        String::from_utf8(o.stderr)
            .unwrap()
            .contains("couldn't reach")
    );
}

#[test]
fn update_without_check_is_a_usage_error_and_asks_nothing() {
    // No feed override and no --check: clap refuses before anything can open a socket.
    let o = run(&["update"], None);
    assert_eq!(o.status.code(), Some(2), "{o:?}");
}

#[test]
fn doctor_reports_version_and_install_method_with_no_feed_configured() {
    let d = tempfile::tempdir().unwrap();
    let o = Command::new(BIN)
        .args(["doctor", "--json"])
        .current_dir(d.path())
        .env("HOME", d.path())
        .env("CARTOGRAPH_HOME", d.path().join("data"))
        // Doctor must not read the feed: pointing it at a closed port would show as a failure.
        .env("CARTOGRAPH_UPDATE_FEED", "http://127.0.0.1:9/")
        .output()
        .unwrap();
    let j = json(&o);
    let v = j["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "version")
        .unwrap_or_else(|| panic!("{j}"));
    assert_eq!(v["status"], "pass");
    let why = v["why"].as_str().unwrap();
    assert!(
        why.contains(VERSION) && why.contains("installed with unknown"),
        "{why}"
    );
}

#[test]
fn schema_prints_the_manifest_schema_and_the_overrides_one() {
    let o = run(&["schema"], None);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    let s = String::from_utf8(o.stdout).unwrap();
    let v: Value = serde_json::from_str(&s).unwrap();
    assert_eq!(v["title"], "cartograph.yaml");
    insta::assert_snapshot!("schema_manifest", s);

    let o = run(&["schema", "overrides"], None);
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["title"], "cartograph.overrides.yaml");
}
