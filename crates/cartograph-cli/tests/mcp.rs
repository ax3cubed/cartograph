//! SRV-15 and SRV-17 end to end: `cartograph mcp` over stdio speaks MCP (initialize, tools/list,
//! tools/call, resources/read), stdout carries frames only, and `cartograph tool` prints the same
//! JSON the server returns for the same call.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

fn cartograph(home: &Path, dir: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_cartograph"));
    c.env("CARTOGRAPH_HOME", home).current_dir(dir);
    c
}

#[test]
fn the_stdio_server_lists_eight_tools_and_tool_prints_what_it_returns() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let repo = cartograph_fixtures::northwind();
    let ok = cartograph(&home, &repo)
        .args(["index", "-q"])
        .arg(&repo)
        .output()
        .unwrap();
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );

    let mut child = cartograph(&home, &repo)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut send = |v: Value| writeln!(stdin, "{v}").unwrap();
    let mut recv = |id: u64| -> Value {
        loop {
            let line = lines.next().expect("a frame").unwrap();
            let v: Value = serde_json::from_str(&line).expect("stdout holds JSON-RPC frames only");
            if v["id"] == id {
                return v;
            }
        }
    };
    send(
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": {"name": "test", "version": "0"}}}),
    );
    let init = recv(1);
    let instructions = init["result"]["instructions"].as_str().unwrap();
    assert!(instructions.len() < 4096);
    send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    send(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
    let list = recv(2);
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 8, "{names:?}");
    let args = json!({"query": "invoice"});
    send(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
        "params": {"name": "find", "arguments": args}}));
    let call = recv(3);
    assert_eq!(call["result"]["isError"], false, "{call}");
    let structured = call["result"]["structuredContent"].clone();
    assert!(
        call["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("_Index: ")
    );
    send(
        json!({"jsonrpc": "2.0", "id": 4, "method": "resources/read",
        "params": {"uri": "cartograph://status"}}),
    );
    let res = recv(4);
    assert!(
        res["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Workspace")
    );
    send(json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call",
        "params": {"name": "find", "arguments": {"query": "x", "nope": true}}}));
    assert_eq!(recv(5)["result"]["isError"], true);
    drop(stdin);
    child.wait().unwrap();

    let tool = cartograph(&home, &repo)
        .args(["tool", "find", &args.to_string()])
        .output()
        .unwrap();
    assert!(
        tool.status.success(),
        "{}",
        String::from_utf8_lossy(&tool.stderr)
    );
    let printed: Value = serde_json::from_slice(&tool.stdout).unwrap();
    assert_eq!(
        printed, structured,
        "cartograph tool prints what the server returns"
    );

    // Arguments on stdin, Markdown out; and the registry from mcp --list.
    let mut md = cartograph(&home, &repo)
        .args(["tool", "describe", "--format", "md"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    md.stdin
        .take()
        .unwrap()
        .write_all(br#"{"node":"billing-service"}"#)
        .unwrap();
    let out = md.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("_Index: "));
    let listed = cartograph(&home, &repo)
        .args(["--json", "mcp", "--list"])
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(v["tools"].as_array().unwrap().len(), 8);
}

#[test]
fn mcp_token_is_stable_rotates_and_http_serves_only_with_it() {
    use std::io::Read;
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let run = |args: &[&str]| {
        let o = cartograph(&home, d.path()).args(args).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap().trim().to_owned()
    };
    let t = run(&["mcp", "token"]);
    assert_eq!(t.len(), 64);
    assert_eq!(run(&["mcp", "token"]), t);
    let new = run(&["mcp", "token", "--rotate"]);
    assert_ne!(new, t);
    assert_eq!(run(&["mcp", "token"]), new);

    let mut child = cartograph(&home, d.path())
        .args(["mcp", "--http"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut first = String::new();
    // The reader is dropped after one line, closing stdout while the server may still print its
    // second: kept so, as the case `mcp_http_serves_when_nobody_reads_its_stdout` pins down.
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut first)
        .unwrap();
    assert!(!first.contains(&new), "the token is never printed on start");
    let url = first.trim().strip_prefix("MCP on ").unwrap().to_owned();
    let port: u16 = url
        .trim_start_matches("http://127.0.0.1:")
        .trim_end_matches("/mcp")
        .parse()
        .unwrap();
    let ask = |auth: &str| {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let body = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
        write!(
            s,
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\n{auth}Connection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    };
    assert!(ask("").starts_with("HTTP/1.1 401"));
    // ping needs a session; a valid token gets past the guard and is told so.
    assert!(ask(&format!("Authorization: Bearer {new}\r\n")).starts_with("HTTP/1.1 400"));
    let info = std::fs::read_to_string(home.join("mcp.json")).unwrap();
    assert!(info.contains(&port.to_string()) && !info.contains(&new));
    child.kill().unwrap();
    child.wait().unwrap();
}

/// The cause of the `ConnectionReset` flake above: the test drops its stdout reader after the first
/// line, and the server's second `println!` then panicked on the broken pipe, killing the process
/// with the test's request queued on its socket, which the kernel reset. Here nobody reads stdout
/// at all, so the race is gone: the server must still serve.
#[test]
fn mcp_http_serves_when_nobody_reads_its_stdout() {
    use std::io::Read;
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let mut child = cartograph(&home, d.path())
        .args(["mcp", "--http"])
        .stdout(writer)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // mcp.json is written once the listener is bound, before the URL is printed.
    let info = home.join("mcp.json");
    let start = std::time::Instant::now();
    let port = loop {
        if let Some(port) = std::fs::read(&info)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| v["port"].as_u64())
        {
            break port;
        }
        assert!(start.elapsed().as_secs() < 30, "no mcp.json");
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port as u16)).unwrap();
    write!(
        s,
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut out = String::new();
    let read = s.read_to_string(&mut out);
    let alive = child.try_wait().unwrap().is_none();
    let _ = child.kill();
    let done = child.wait_with_output().unwrap();
    assert!(
        alive && read.is_ok(),
        "{read:?}; the server: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    assert!(out.starts_with("HTTP/1.1 401"), "{out}");
}
