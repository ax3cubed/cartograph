//! SRV-20's done-when, against a real listener with raw requests: no token, a wrong token, a wrong
//! Host and a foreign Origin are refused (the SRV-05 suite), the token file is private, and
//! clients share one server (8 sessions).

mod common;

use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::time::Duration;

use cartograph_server::mcp::Tools;
use cartograph_server::mcp::http::{MAX_SESSIONS, bind, token};
use common::*;
use serde_json::{Value, json};

struct Mcp {
    port: u16,
    data: PathBuf,
    token: String,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    done: Option<tokio::task::JoinHandle<()>>,
    rt: tokio::runtime::Runtime,
    _dir: tempfile::TempDir,
}

impl Drop for Mcp {
    fn drop(&mut self) {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
        if let Some(d) = self.done.take() {
            let _ = self.rt.block_on(d);
        }
    }
}

fn start() -> Mcp {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let rt = runtime();
    let mut tools = Tools::new(data.clone(), dir.path().to_owned());
    tools.ensure_fresh = false;
    let server = rt.block_on(bind(tools, &data, None)).unwrap();
    let port = server.port();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let done = rt.spawn(server.run(async {
        let _ = rx.await;
    }));
    Mcp {
        port,
        token: token(&data, false).unwrap(),
        data,
        stop: Some(tx),
        done: Some(done),
        rt,
        _dir: dir,
    }
}

impl Mcp {
    /// A POST as an MCP client sends it: the right Host, the token, JSON.
    fn post(&self, session: Option<&str>, body: &Value) -> Reply {
        let p = self.port;
        let s = session
            .map(|s| format!("\r\nMcp-Session-Id: {s}"))
            .unwrap_or_default();
        send(
            p,
            &format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json{s}",
                self.token
            ),
            Some(&body.to_string()),
        )
    }

    fn init(&self) -> String {
        let r = self.post(
            None,
            &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                "protocolVersion":"2025-06-18","capabilities":{},
                "clientInfo":{"name":"t","version":"1"}}}),
        );
        assert_eq!(r.status, 200, "{}", r.body);
        assert_eq!(r.json()["result"]["serverInfo"]["name"], "cartograph");
        r.headers["mcp-session-id"].clone()
    }

    fn list(&self, sid: &str) -> Reply {
        self.post(
            Some(sid),
            &json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        )
    }
}

#[test]
fn a_request_without_the_token_or_with_a_wrong_one_is_401() {
    let m = start();
    let p = m.port;
    let body = json!({"jsonrpc":"2.0","id":1,"method":"ping"}).to_string();
    let wrong = "0".repeat(64);
    for auth in [
        String::new(),
        "\r\nAuthorization: Bearer ".into(),
        format!("\r\nAuthorization: Bearer {wrong}"),
        format!("\r\nAuthorization: Basic {}", m.token),
        format!("\r\nAuthorization: {}", m.token),
        format!("\r\nAuthorization: Bearer {}x", m.token),
    ] {
        let r = send(
            p,
            &format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nContent-Type: application/json{auth}"
            ),
            Some(&body),
        );
        assert_eq!(r.status, 401, "{auth}: {}", r.body);
        assert_eq!(r.code(), "unauthorized");
        assert!(!r.body.contains(&m.token));
    }
}

/// A client that writes the head and the body separately: a 401 answered on the head alone would
/// close the connection, and the body landing on the closed socket would draw a reset that can
/// reach the client before it reads the 401. Here the body is held back until the server has shown
/// it waits for it. (This was first blamed for the `ConnectionReset` flake in `cartograph-cli`'s
/// MCP test; that one was the server dying on a closed stdout, see
/// `mcp_http_serves_when_nobody_reads_its_stdout`.)
#[test]
fn a_refusal_waits_for_a_body_sent_after_the_head_so_the_client_reads_its_401() {
    use std::io::{ErrorKind, Read, Write};
    let m = start();
    let p = m.port;
    let body = json!({"jsonrpc":"2.0","id":1,"method":"ping"}).to_string();
    let mut s = TcpStream::connect(("127.0.0.1", p)).unwrap();
    write!(
        s,
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .unwrap();
    s.flush().unwrap();
    // No answer while the body is outstanding: an answer now would be followed by a close.
    s.set_read_timeout(Some(Duration::from_millis(300)))
        .unwrap();
    let early = s.read(&mut [0u8; 1]);
    assert!(
        matches!(&early, Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)),
        "the server answered before the body arrived: {early:?}"
    );
    s.write_all(body.as_bytes()).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    assert!(out.starts_with("HTTP/1.1 401"), "{out}");
}

#[test]
fn a_foreign_host_or_origin_is_403_even_with_the_token() {
    let m = start();
    let p = m.port;
    for host in [
        format!("evil.example:{p}"),
        "evil.example".into(),
        format!("127.0.0.1:{}", p.wrapping_add(1)),
        format!("127.0.0.1.evil.example:{p}"),
        format!("192.168.1.5:{p}"),
        "127.0.0.1".into(),
    ] {
        let r = send(
            p,
            &format!(
                "POST /mcp HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json",
                m.token
            ),
            Some("{}"),
        );
        assert_eq!(r.status, 403, "{host}");
        assert_eq!(r.code(), "forbidden_host");
    }
    for origin in [
        "http://evil.example".to_owned(),
        format!("http://localhost:{p}"),
        format!("http://127.0.0.1:{}", p.wrapping_add(1)),
        "null".into(),
    ] {
        let r = send(
            p,
            &format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nOrigin: {origin}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json",
                m.token
            ),
            Some("{}"),
        );
        assert_eq!(r.status, 403, "{origin}");
        assert_eq!(r.code(), "forbidden_origin");
    }
    let r = send(
        p,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nSec-Fetch-Site: cross-site\r\nAuthorization: Bearer {}\r\nContent-Type: application/json",
            m.token
        ),
        Some("{}"),
    );
    assert_eq!(r.status, 403);
}

#[test]
fn there_is_no_cors_and_only_mcp_with_post_and_delete() {
    let m = start();
    let p = m.port;
    let head = |method: &str, path: &str| {
        format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nAuthorization: Bearer {}",
            m.token
        )
    };
    let r = raw(p, &head("OPTIONS", "/mcp"));
    assert_eq!(r.status, 405);
    assert!(!r.headers.keys().any(|k| k.starts_with("access-control")));
    assert_eq!(raw(p, &head("GET", "/mcp")).status, 405);
    assert_eq!(raw(p, &head("GET", "/")).status, 404);
    assert_eq!(raw(p, &head("GET", "/api/v1/meta")).status, 404);
    let r = send(
        p,
        &format!("{}\r\nContent-Type: text/plain", head("POST", "/mcp")),
        Some("{}"),
    );
    assert_eq!(r.status, 415);
}

#[test]
fn the_listener_is_loopback_only() {
    let m = start();
    let lan = UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| s.connect("192.0.2.1:9").map(|_| s))
        .and_then(|s| s.local_addr())
        .map(|a| a.ip());
    match lan {
        Ok(ip) if !ip.is_loopback() && !ip.is_unspecified() => {
            let got =
                TcpStream::connect_timeout(&SocketAddr::new(ip, m.port), Duration::from_secs(2));
            assert!(got.is_err(), "the server answered on {ip}");
        }
        other => eprintln!("no LAN address here ({other:?})"),
    }
    let info: Value =
        serde_json::from_slice(&std::fs::read(m.data.join("mcp.json")).unwrap()).unwrap();
    assert_eq!(info["host"], "127.0.0.1");
    assert_eq!(info["port"], m.port);
    assert!(
        !info.to_string().contains(&m.token),
        "no secret in mcp.json"
    );
}

#[test]
fn the_token_is_32_random_bytes_in_hex_private_and_rotates() {
    let m = start();
    let t = token(&m.data, false).unwrap();
    assert_eq!(t.len(), 64);
    assert!(t.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(
        std::fs::read_to_string(m.data.join("mcp.token")).unwrap(),
        t
    );
    assert_eq!(token(&m.data, false).unwrap(), t, "kept across calls");
    #[cfg(unix)]
    for f in ["mcp.token", "mcp.json"] {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(m.data.join(f))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{f}");
    }
    let sid = m.init();
    assert_eq!(m.list(&sid).status, 200);
    let new = token(&m.data, true).unwrap();
    assert_ne!(new, t);
    // The old token is refused at once; the new one works.
    assert_eq!(m.list(&sid).status, 401);
    let r = send(
        m.port,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {new}\r\nContent-Type: application/json\r\nMcp-Session-Id: {sid}",
            m.port
        ),
        Some(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}).to_string()),
    );
    assert_eq!(r.status, 200);
}

#[test]
fn two_clients_share_one_server_and_the_registry_is_the_stdio_one() {
    let m = start();
    let (a, b) = (m.init(), m.init());
    assert_ne!(a, b);
    let la = m.list(&a).json();
    let lb = m.list(&b).json();
    assert_eq!(la, lb);
    let names: Vec<&str> = la["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 8, "{names:?}");
    let call = m.post(
        Some(&a),
        &json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"status","arguments":{}}}),
    );
    assert_eq!(call.status, 200, "{}", call.body);
    assert!(call.json()["result"]["content"][0]["text"].is_string());
    let bad = m.post(
        Some(&a),
        &json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"nope"}}),
    );
    assert_eq!(bad.json()["error"]["code"], -32602);
    // A notification is accepted without a body.
    let n = m.post(
        Some(&a),
        &json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
    );
    assert_eq!(n.status, 202);
    // A session is needed, and a made-up one is refused.
    let r = m.post(None, &json!({"jsonrpc":"2.0","id":5,"method":"tools/list"}));
    assert_eq!(r.status, 400);
    assert_eq!(m.list("0123").status, 404);
    // DELETE ends one session and leaves the other.
    let p = m.port;
    let del = raw(
        p,
        &format!(
            "DELETE /mcp HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nAuthorization: Bearer {}\r\nMcp-Session-Id: {a}",
            m.token
        ),
    );
    assert_eq!(del.status, 204);
    assert_eq!(m.list(&a).status, 404);
    assert_eq!(m.list(&b).status, 200);
}

#[test]
fn eight_sessions_run_at_once_and_a_ninth_replaces_the_least_recently_used() {
    let m = start();
    let ids: Vec<String> = (0..MAX_SESSIONS).map(|_| m.init()).collect();
    std::thread::scope(|s| {
        for id in &ids {
            let m = &m;
            s.spawn(move || {
                for _ in 0..5 {
                    assert_eq!(m.list(id).status, 200);
                }
            });
        }
    });
    // Touch all but the first, so it is the least recently used.
    for id in &ids[1..] {
        assert_eq!(m.list(id).status, 200);
    }
    let ninth = m.init();
    assert_eq!(m.list(&ninth).status, 200);
    assert_eq!(m.list(&ids[0]).status, 404, "the idle one made room");
    for id in &ids[1..] {
        assert_eq!(m.list(id).status, 200);
    }
}
