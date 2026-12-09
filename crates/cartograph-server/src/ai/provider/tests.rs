//! The real client against an in-process server on loopback: no real network, no real key.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::wire::Protocol;
use super::*;
use crate::ai::client::{Message, Role, Step, ToolSpec, ToolUse};
use crate::ai::keys::MemVault;

const KEY: &str = "zq-secret-key-0123456789";

fn run<T>(f: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(f)
}

fn request() -> ModelRequest {
    ModelRequest {
        model: "m-1".into(),
        system: "be brief".into(),
        messages: vec![Message {
            role: Role::User,
            content: "hello".into(),
        }],
        tools: vec![ToolSpec {
            name: "find".into(),
            description: "finds".into(),
            schema: json!({"type": "object"}),
        }],
        effort: None,
        max_output_tokens: 256,
        steps: vec![],
    }
}

/// Reads one request: the head, and the body its content-length names.
async fn read_request(s: &mut TcpStream) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = s.read(&mut chunk).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..i]).to_lowercase();
            let want = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length: "))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if buf.len() >= i + 4 + want {
                break;
            }
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

type Seen = Arc<std::sync::Mutex<Vec<String>>>;

/// Accepts connections and hands each to `f` after reading its request.
async fn serve<F, Fut>(f: F) -> (SocketAddr, Seen)
where
    F: Fn(TcpStream) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let seen: Seen = Seen::default();
    let log = seen.clone();
    let f = Arc::new(f);
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let req = read_request(&mut s).await;
            log.lock().unwrap().push(req);
            tokio::spawn(f.clone()(s));
        }
    });
    (addr, seen)
}

fn head(status: &str, extra: &str) -> String {
    format!("HTTP/1.1 {status}\r\nconnection: close\r\n{extra}\r\n")
}

fn sse_head() -> String {
    head("200 OK", "content-type: text/event-stream\r\n")
}

async fn reply(mut s: TcpStream, text: String) {
    let _ = s.write_all(text.as_bytes()).await;
    let _ = s.shutdown().await;
}

fn client(proto: Protocol, addr: SocketAddr, limits: Limits) -> HttpClient {
    HttpClient::with(
        proto,
        &format!("http://{addr}"),
        false,
        Some(SecretString::from(KEY.to_owned())),
        Arc::new(OutboundPolicy::default),
        Arc::new(SystemResolver),
        Arc::default(),
        limits,
    )
}

async fn collect(c: &HttpClient) -> Vec<Result<ModelEvent, ModelError>> {
    c.stream(request()).collect().await
}

fn ok(v: Vec<Result<ModelEvent, ModelError>>) -> Vec<ModelEvent> {
    v.into_iter().map(|r| r.unwrap()).collect()
}

fn err(v: Vec<Result<ModelEvent, ModelError>>) -> String {
    v.into_iter().find_map(Result::err).expect("an error").0
}

#[test]
fn anthropic_text_a_tool_call_and_usage() {
    run(async {
        let body = [
            r#"event: message_start
data: {"type":"message_start","message":{"usage":{"input_tokens":10,"cache_read_input_tokens":5,"cache_creation_input_tokens":2,"output_tokens":1}}}"#,
            r#"event: ping
data: {"type":"ping"}"#,
            r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
            r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hel"}}"#,
            r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"lo"}}"#,
            r#"data: {"type":"content_block_stop","index":0}"#,
            r#"data: {"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"tu_1","name":"find","input":{}}}"#,
            r#"data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"q\":"}}"#,
            r#"data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"\"cart\"}"}}"#,
            r#"data: {"type":"content_block_stop","index":1}"#,
            r#"data: {"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":12}}"#,
            r#"data: {"type":"message_stop"}"#,
        ]
        .join("\n\n")
            + "\n\n";
        let page = format!("{}{body}", sse_head());
        let (addr, seen) = serve(move |s| reply(s, page.clone())).await;
        let c = client(Protocol::Anthropic, addr, Limits::default());
        let got = ok(collect(&c).await);
        assert_eq!(
            got,
            vec![
                ModelEvent::Text("Hel".into()),
                ModelEvent::Text("lo".into()),
                ModelEvent::ToolCall {
                    id: "tu_1".into(),
                    name: "find".into(),
                    args: json!({"q": "cart"}),
                    signature: None,
                },
                ModelEvent::Usage {
                    prompt: 17,
                    completion: 12,
                    cached: 5,
                    cache_write: 2,
                },
                ModelEvent::Done,
            ]
        );
        let sent = seen.lock().unwrap()[0].clone();
        let lower = sent.to_lowercase();
        assert!(sent.starts_with("POST /v1/messages HTTP/1.1"));
        assert!(lower.contains(&format!("x-api-key: {}", KEY.to_lowercase())));
        assert!(lower.contains("anthropic-version: 2023-06-01"));
        assert!(!lower.contains("authorization"));
        let json: Value = serde_json::from_str(sent.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(json["stream"], true);
        assert_eq!(json["model"], "m-1");
        assert_eq!(json["messages"][0]["content"][0]["text"], "hello");
        assert_eq!(json["tools"][0]["input_schema"], json!({"type": "object"}));
    });
}

#[test]
fn openai_text_a_tool_call_in_fragments_and_usage() {
    run(async {
        let body = [
            r#"data: {"choices":[{"index":0,"delta":{"role":"assistant","content":"Hi"}}]}"#,
            r#"data: {"choices":[{"index":0,"delta":{"content":" there"}}]}"#,
            r#"data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"find","arguments":""}}]}}]}"#,
            r#"data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"q\":\"a"}}]}}]}"#,
            r#"data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"b\"}"}}]}}]}"#,
            r#"data: {"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}"#,
            r#"data: {"choices":[],"usage":{"prompt_tokens":30,"completion_tokens":7,"prompt_tokens_details":{"cached_tokens":20}}}"#,
            "data: [DONE]",
        ]
        .join("\n\n")
            + "\n\n";
        let page = format!("{}{body}", sse_head());
        let (addr, seen) = serve(move |s| reply(s, page.clone())).await;
        let c = client(Protocol::OpenAi { native: false }, addr, Limits::default());
        let got = ok(collect(&c).await);
        assert_eq!(
            got,
            vec![
                ModelEvent::Text("Hi".into()),
                ModelEvent::Text(" there".into()),
                ModelEvent::ToolCall {
                    id: "call_1".into(),
                    name: "find".into(),
                    args: json!({"q": "ab"}),
                    signature: None,
                },
                ModelEvent::Usage {
                    prompt: 30,
                    completion: 7,
                    cached: 20,
                    cache_write: 0,
                },
                ModelEvent::Done,
            ]
        );
        let sent = seen.lock().unwrap()[0].clone();
        assert!(sent.starts_with("POST /v1/chat/completions HTTP/1.1"));
        assert!(
            sent.to_lowercase()
                .contains(&format!("authorization: bearer {}", KEY.to_lowercase()))
        );
        let json: Value = serde_json::from_str(sent.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(json["stream"], true);
        assert_eq!(json["messages"][0]["role"], "system");
        assert_eq!(json["max_tokens"], 256);
        assert_eq!(json["tools"][0]["function"]["name"], "find");
    });
}

#[test]
fn a_redirect_is_an_error_and_is_never_followed() {
    run(async {
        let (other, hits) = serve(|s| reply(s, head("200 OK", "") + "elsewhere")).await;
        let to = format!("http://{other}/steal");
        let (addr, _) = serve(move |s| {
            reply(
                s,
                head(
                    "302 Found",
                    &format!("location: {to}\r\ncontent-length: 0\r\n"),
                ),
            )
        })
        .await;
        let c = client(Protocol::Anthropic, addr, Limits::default());
        let e = err(collect(&c).await);
        assert!(e.contains("redirect"), "{e}");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(hits.lock().unwrap().is_empty(), "the location was visited");
    });
}

#[test]
fn an_oversized_body_is_refused() {
    run(async {
        let (addr, _) = serve(|mut s| async move {
            let _ = s.write_all(sse_head().as_bytes()).await;
            let line = format!("data: {}\n\n", "x".repeat(900));
            for _ in 0..50 {
                if s.write_all(line.as_bytes()).await.is_err() {
                    return;
                }
            }
            let _ = s.shutdown().await;
        })
        .await;
        let lim = Limits {
            max_body: 4000,
            ..Limits::default()
        };
        let c = client(Protocol::OpenAi { native: false }, addr, lim);
        let all = collect(&c).await;
        let e = err(all);
        assert!(e.contains("larger than 4000"), "{e}");
    });
}

#[test]
fn a_non_2xx_is_an_error_that_does_not_hold_the_key() {
    run(async {
        let (addr, _) = serve(|s| async move {
            let body = format!(r#"{{"error":{{"message":"bad key {KEY} for Bearer {KEY}"}}}}"#);
            reply(
                s,
                head(
                    "401 Unauthorized",
                    &format!("content-length: {}\r\n", body.len()),
                ) + &body,
            )
            .await;
        })
        .await;
        for proto in [
            Protocol::Anthropic,
            Protocol::OpenAi { native: true },
            Protocol::Google,
        ] {
            let c = client(proto, addr, Limits::default());
            let e = err(collect(&c).await);
            assert!(e.contains("401"), "{e}");
            assert!(e.contains("bad key"), "{e}");
            assert!(!e.contains(KEY), "{e}");
        }
    });
}

#[test]
fn a_quiet_server_times_out() {
    run(async {
        let (addr, _) = serve(|mut s| async move {
            let _ = s.write_all(sse_head().as_bytes()).await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        })
        .await;
        let lim = Limits {
            idle: Duration::from_millis(200),
            ..Limits::default()
        };
        let c = client(Protocol::Anthropic, addr, lim);
        assert!(err(collect(&c).await).contains("quiet"));
    });
}

#[test]
fn dropping_the_stream_closes_the_connection_within_a_second() {
    run(async {
        let (closed, mut gone) = tokio::sync::mpsc::unbounded_channel();
        let (addr, _) = serve(move |mut s| {
            let closed = closed.clone();
            async move {
                let first = r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"a"}}"#;
                let _ = s
                    .write_all(format!("{}{first}\n\n", sse_head()).as_bytes())
                    .await;
                // Holds the answer open until the client goes away.
                let mut b = [0u8; 64];
                while matches!(s.read(&mut b).await, Ok(n) if n > 0) {}
                let _ = closed.send(Instant::now());
            }
        })
        .await;
        let c = client(Protocol::Anthropic, addr, Limits::default());
        let mut s = c.stream(request());
        assert_eq!(
            s.next().await.unwrap().unwrap(),
            ModelEvent::Text("a".into())
        );
        let stop = Instant::now();
        drop(s);
        let at = tokio::time::timeout(Duration::from_secs(1), gone.recv())
            .await
            .expect("the server saw the close within a second")
            .unwrap();
        assert!(at.duration_since(stop) < Duration::from_secs(1));
    });
}

struct Counting(AtomicUsize);

impl Resolver for Counting {
    fn resolve(&self, _: &str, _: u16) -> std::io::Result<Vec<std::net::IpAddr>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(vec!["93.184.216.34".parse().unwrap()])
    }
}

#[test]
fn local_only_refuses_a_remote_url_before_any_lookup_or_connect() {
    run(async {
        let dns = Arc::new(Counting(AtomicUsize::new(0)));
        for url in ["https://api.anthropic.com", "http://models.example.com"] {
            let c = HttpClient::with(
                Protocol::Anthropic,
                url,
                true,
                Some(SecretString::from(KEY.to_owned())),
                Arc::new(|| OutboundPolicy {
                    own_port: None,
                    local_only: true,
                    ..Default::default()
                }),
                dns.clone(),
                Arc::default(),
                Limits::default(),
            );
            let e = err(collect(&c).await);
            assert!(e.contains("local_only"), "{e}");
            assert!(!e.contains(KEY));
        }
        assert_eq!(dns.0.load(Ordering::SeqCst), 0, "a name was looked up");
    });
}

#[test]
fn the_policy_is_asked_on_every_call_and_plain_http_to_a_remote_is_refused() {
    run(async {
        let dns = Arc::new(Counting(AtomicUsize::new(0)));
        let c = HttpClient::with(
            Protocol::OpenAi { native: false },
            "http://models.example.com",
            false,
            None,
            Arc::new(OutboundPolicy::default),
            dns.clone(),
            Arc::default(),
            Limits::default(),
        );
        assert!(err(collect(&c).await).contains("allow_http"));
        // Link-local (cloud metadata) is refused whatever the settings.
        let c = HttpClient::with(
            Protocol::OpenAi { native: false },
            "http://169.254.169.254",
            true,
            None,
            Arc::new(OutboundPolicy::default),
            dns.clone(),
            Arc::default(),
            Limits::default(),
        );
        assert!(err(collect(&c).await).contains("never reachable"));
        assert_eq!(dns.0.load(Ordering::SeqCst), 0);
    });
}

#[test]
fn a_remote_name_that_resolves_to_the_metadata_address_is_refused() {
    struct Meta;
    impl Resolver for Meta {
        fn resolve(&self, _: &str, _: u16) -> std::io::Result<Vec<std::net::IpAddr>> {
            Ok(vec!["169.254.169.254".parse().unwrap()])
        }
    }
    run(async {
        let c = HttpClient::with(
            Protocol::Anthropic,
            "https://rebind.example.com",
            false,
            None,
            Arc::new(OutboundPolicy::default),
            Arc::new(Meta),
            Arc::default(),
            Limits::default(),
        );
        assert!(err(collect(&c).await).contains("never reachable"));
    });
}

// ---- the wire --------------------------------------------------------------------------------

fn with_steps() -> ModelRequest {
    let mut r = request();
    r.effort = Some("xhigh".into());
    r.steps = vec![Step {
        text: "looking".into(),
        calls: vec![ToolUse {
            id: "c1".into(),
            name: "find".into(),
            args: json!({"q": "x"}),
            signature: Some("sig-1".into()),
        }],
        results: vec![("c1".into(), "found".into())],
        then: Some("answer now".into()),
    }];
    r
}

#[test]
fn anthropic_steps_become_alternating_turns() {
    let b = Protocol::Anthropic.body(&with_steps());
    let m = b["messages"].as_array().unwrap();
    let roles: Vec<_> = m.iter().map(|x| x["role"].as_str().unwrap()).collect();
    assert_eq!(roles, ["user", "assistant", "user"]);
    assert_eq!(m[1]["content"][1]["type"], "tool_use");
    assert_eq!(m[2]["content"][0]["type"], "tool_result");
    assert_eq!(m[2]["content"][0]["tool_use_id"], "c1");
    assert_eq!(m[2]["content"][1]["text"], "answer now");
    assert_eq!(b["output_config"]["effort"], "xhigh");
    assert_eq!(b["max_tokens"], 256);
}

#[test]
fn gemini_steps_become_model_and_user_parts_with_the_signature_sent_back() {
    let mut r = with_steps();
    // A call Gemini gave no id: its id is ours and stays here.
    r.steps[0].calls.push(ToolUse {
        id: "gemini-call-7".into(),
        name: "describe".into(),
        args: json!({}),
        signature: None,
    });
    r.steps[0]
        .results
        .push(("gemini-call-7".into(), "described".into()));
    let b = Protocol::Google.body(&r);
    let c = b["contents"].as_array().unwrap();
    let roles: Vec<_> = c.iter().map(|x| x["role"].as_str().unwrap()).collect();
    assert_eq!(roles, ["user", "model", "user"]);
    assert_eq!(c[1]["parts"][0]["text"], "looking");
    assert_eq!(
        c[1]["parts"][1],
        json!({"functionCall": {"id": "c1", "name": "find", "args": {"q": "x"}}, "thoughtSignature": "sig-1"})
    );
    assert_eq!(
        c[1]["parts"][2],
        json!({"functionCall": {"name": "describe", "args": {}}})
    );
    assert_eq!(
        c[2]["parts"][0],
        json!({"functionResponse": {"id": "c1", "name": "find", "response": {"result": "found"}}})
    );
    assert_eq!(
        c[2]["parts"][1],
        json!({"functionResponse": {"name": "describe", "response": {"result": "described"}}})
    );
    assert_eq!(c[2]["parts"][2]["text"], "answer now");
    assert_eq!(
        b["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "high"
    );
}

#[test]
fn openai_steps_become_tool_messages_and_effort_only_goes_to_openai() {
    let b = Protocol::OpenAi { native: true }.body(&with_steps());
    let roles: Vec<_> = b["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["system", "user", "assistant", "tool", "user"]);
    assert_eq!(
        b["messages"][2]["tool_calls"][0]["function"]["arguments"],
        r#"{"q":"x"}"#
    );
    assert_eq!(b["reasoning_effort"], "high");
    assert_eq!(b["max_completion_tokens"], 256);
    let c = Protocol::OpenAi { native: false }.body(&with_steps());
    assert!(c.get("reasoning_effort").is_none());
    assert_eq!(c["max_tokens"], 256);
}

#[test]
fn paths_follow_the_base_url() {
    let a = Protocol::Anthropic;
    let o = Protocol::OpenAi { native: false };
    assert_eq!(a.path("", "m").unwrap(), "/v1/messages");
    assert_eq!(a.path("/v1/", "m").unwrap(), "/v1/messages");
    assert_eq!(o.path("", "m").unwrap(), "/v1/chat/completions");
    assert_eq!(o.path("/api/v1", "m").unwrap(), "/api/v1/chat/completions");
    let g = Protocol::Google;
    assert_eq!(
        g.path("", "gemini-3.1-pro").unwrap(),
        "/v1beta/models/gemini-3.1-pro:streamGenerateContent?alt=sse"
    );
    assert_eq!(
        g.path("/v1beta/", "models/gemini-3.1-pro").unwrap(),
        "/v1beta/models/gemini-3.1-pro:streamGenerateContent?alt=sse"
    );
}

#[test]
fn a_gemini_model_name_can_never_change_the_path() {
    for bad in [
        "",
        "../files",
        "m/../../x",
        "m?key=1",
        "m:generateContent",
        "m#x",
        "m x",
        "m%2F",
        "models/",
    ] {
        assert!(Protocol::Google.path("", bad).is_err(), "{bad}");
    }
}

#[test]
fn gemini_text_parallel_tool_calls_a_signature_and_usage() {
    run(async {
        let body = [
            r#"data: {"candidates":[{"content":{"role":"model","parts":[{"text":"thinking it over","thought":true},{"text":"Hel"}]}}],"usageMetadata":{"promptTokenCount":9}}"#,
            r#"data: {"candidates":[{"content":{"role":"model","parts":[{"text":"lo"}]}}]}"#,
            r#"data: {"candidates":[{"content":{"role":"model","parts":[{"functionCall":{"id":"fc_1","name":"find","args":{"q":"cart"}},"thoughtSignature":"c2ln"},{"functionCall":{"name":"find","args":{"q":"pay"}}}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":40,"cachedContentTokenCount":30,"candidatesTokenCount":8,"thoughtsTokenCount":4,"totalTokenCount":52}}"#,
        ]
        .join("\r\n\r\n")
            + "\r\n\r\n";
        let page = format!("{}{body}", sse_head());
        let (addr, seen) = serve(move |s| reply(s, page.clone())).await;
        let c = client(Protocol::Google, addr, Limits::default());
        let got = ok(collect(&c).await);
        assert_eq!(got[0], ModelEvent::Text("Hel".into()));
        assert_eq!(got[1], ModelEvent::Text("lo".into()));
        assert_eq!(
            got[2],
            ModelEvent::ToolCall {
                id: "fc_1".into(),
                name: "find".into(),
                args: json!({"q": "cart"}),
                signature: Some("c2ln".into()),
            }
        );
        // A call the server gave no id gets one of ours.
        let ModelEvent::ToolCall {
            id,
            args,
            signature,
            ..
        } = &got[3]
        else {
            panic!("{:?}", got[3]);
        };
        assert!(id.starts_with("gemini-call-"), "{id}");
        assert_eq!((args, signature), (&json!({"q": "pay"}), &None));
        assert_eq!(
            got[4..],
            [
                ModelEvent::Usage {
                    prompt: 40,
                    completion: 12,
                    cached: 30,
                    cache_write: 0,
                },
                ModelEvent::Done,
            ]
        );
        let sent = seen.lock().unwrap()[0].clone();
        let lower = sent.to_lowercase();
        assert!(
            sent.starts_with("POST /v1beta/models/m-1:streamGenerateContent?alt=sse HTTP/1.1"),
            "{sent}"
        );
        assert!(lower.contains(&format!("x-goog-api-key: {}", KEY.to_lowercase())));
        assert!(!lower.contains("authorization"));
        assert!(!lower.contains("key="), "the key went into the URL");
        let json: Value = serde_json::from_str(sent.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(json["systemInstruction"]["parts"][0]["text"], "be brief");
        assert_eq!(json["contents"][0]["role"], "user");
        assert_eq!(json["contents"][0]["parts"][0]["text"], "hello");
        assert_eq!(json["generationConfig"]["maxOutputTokens"], 256);
        assert!(json["generationConfig"].get("thinkingConfig").is_none());
        let decl = &json["tools"][0]["functionDeclarations"][0];
        assert_eq!(decl["name"], "find");
        assert_eq!(decl["parametersJsonSchema"], json!({"type": "object"}));
    });
}

#[test]
fn a_gemini_safety_stop_a_blocked_prompt_and_an_error_event_are_errors() {
    for (data, want) in [
        (
            r#"{"candidates":[{"content":{"parts":[]},"finishReason":"SAFETY"}]}"#,
            "SAFETY",
        ),
        (
            r#"{"promptFeedback":{"blockReason":"PROHIBITED_CONTENT"}}"#,
            "PROHIBITED_CONTENT",
        ),
        (
            r#"{"error":{"code":429,"message":"Resource exhausted","status":"RESOURCE_EXHAUSTED"}}"#,
            "Resource exhausted",
        ),
        (
            r#"{"candidates":[{"content":{"parts":[{"functionCall":{"name":"find","args":"x"}}]}}]}"#,
            "arguments",
        ),
    ] {
        let mut d = Protocol::Google.decoder();
        let e = d
            .feed(&sse::SseEvent {
                event: String::new(),
                data: data.into(),
            })
            .unwrap_err();
        assert!(e.0.contains(want), "{e:?}");
    }
}

#[test]
fn a_provider_error_event_and_broken_json_are_errors() {
    let mut d = Protocol::Anthropic.decoder();
    let e = d
        .feed(&sse::SseEvent {
            event: "error".into(),
            data: r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#
                .into(),
        })
        .unwrap_err();
    assert!(e.0.contains("Overloaded"));
    assert!(
        d.feed(&sse::SseEvent {
            event: String::new(),
            data: "{nope".into()
        })
        .is_err()
    );
}

// ---- from the settings -----------------------------------------------------------------------

fn keys() -> KeyStore {
    KeyStore::new(Box::new(|_| None), None, Box::new(MemVault::default()))
}

fn select(dir: &std::path::Path, provider: &str, model: &str) {
    let sel =
        json!({"provider": provider, "model": model, "tier": 2, "ultra": false, "models": []});
    std::fs::write(dir.join("ai-selection.json"), sel.to_string()).unwrap();
}

#[test]
fn the_selection_builds_a_model_only_when_it_is_usable() {
    let dir = tempfile::tempdir().unwrap();
    let k = keys();
    // The default selection is Anthropic, with no key saved: nothing is ready.
    assert!(selected_model(dir.path(), &k).is_none());
    // A local provider needs no key.
    select(dir.path(), "ollama", "llama3");
    let m = selected_model(dir.path(), &k).expect("ollama is ready");
    assert!(m.local);
    assert_eq!((m.name.as_str(), m.tier), ("llama3", 2));
    assert_eq!(m.base_url, "http://127.0.0.1:11434");
    // A keyed provider is ready once its key is saved.
    select(dir.path(), "anthropic", "claude-sonnet-5-5");
    let p = crate::ai::routes::providers(dir.path(), &k)
        .unwrap()
        .into_iter()
        .find(|p| p.id == "anthropic")
        .unwrap();
    k.set(&p, &crate::ai::routes::origin(&p), KEY).unwrap();
    let m = selected_model(dir.path(), &k).expect("anthropic is ready");
    assert!(!m.local);
    // Gemini too, on its own protocol, and only to its own host.
    select(dir.path(), "google", "gemini-3.1-pro");
    assert!(
        selected_model(dir.path(), &k).is_none(),
        "no Gemini key yet"
    );
    let g = crate::ai::routes::providers(dir.path(), &k)
        .unwrap()
        .into_iter()
        .find(|p| p.id == "google")
        .unwrap();
    k.set(&g, &crate::ai::routes::origin(&g), KEY).unwrap();
    let m = selected_model(dir.path(), &k).expect("gemini is ready");
    assert!(!m.local);
    assert_eq!(m.base_url, "https://generativelanguage.googleapis.com");
    assert_eq!(protocol(Kind::Google), Some(Protocol::Google));
}

fn gated_client(url: &str, ack: &[&str], dns: Arc<Counting>) -> HttpClient {
    gated(Protocol::Anthropic, url, ack, dns)
}

fn gated(proto: Protocol, url: &str, ack: &[&str], dns: Arc<Counting>) -> HttpClient {
    let ack: Vec<String> = ack.iter().map(|s| s.to_string()).collect();
    HttpClient::with(
        proto,
        url,
        true,
        Some(SecretString::from(KEY.to_owned())),
        Arc::new(move || OutboundPolicy {
            acknowledged: Some(ack.clone()),
            ..Default::default()
        }),
        dns,
        Arc::default(),
        Limits::default(),
    )
}

#[test]
fn an_unacknowledged_remote_host_is_refused_before_any_lookup_or_connect() {
    run(async {
        let dns = Arc::new(Counting(AtomicUsize::new(0)));
        // Acknowledging one host doesn't cover another.
        for url in ["https://api.anthropic.com", "http://models.example.com"] {
            let c = gated_client(url, &["https://elsewhere.example.com:443"], dns.clone());
            let e = err(collect(&c).await);
            assert!(e.contains("acknowledged"), "{e}");
            assert!(!e.contains(KEY));
        }
        assert_eq!(dns.0.load(Ordering::SeqCst), 0, "a name was looked up");
    });
}

#[test]
fn a_loopback_provider_needs_no_acknowledgement() {
    run(async {
        let body = format!("{}data: {{\"type\":\"message_stop\"}}\n\n", sse_head());
        let (addr, seen) = serve(move |s| reply(s, body.clone())).await;
        let dns = Arc::new(Counting(AtomicUsize::new(0)));
        let c = gated_client(&format!("http://{addr}"), &[], dns);
        ok(collect(&c).await);
        assert_eq!(seen.lock().unwrap().len(), 1);
    });
}

#[test]
fn gemini_is_held_to_the_same_outbound_policy() {
    run(async {
        let dns = Arc::new(Counting(AtomicUsize::new(0)));
        let url = "https://generativelanguage.googleapis.com";
        // Not acknowledged: refused before any lookup.
        let c = gated(Protocol::Google, url, &[], dns.clone());
        let e = err(collect(&c).await);
        assert!(e.contains("acknowledged"), "{e}");
        assert!(!e.contains(KEY));
        // local_only: refused before any lookup.
        let c = HttpClient::with(
            Protocol::Google,
            url,
            false,
            Some(SecretString::from(KEY.to_owned())),
            Arc::new(|| OutboundPolicy {
                own_port: None,
                local_only: true,
                ..Default::default()
            }),
            dns.clone(),
            Arc::default(),
            Limits::default(),
        );
        let e = err(collect(&c).await);
        assert!(e.contains("local_only"), "{e}");
        assert_eq!(dns.0.load(Ordering::SeqCst), 0, "a name was looked up");
    });
}
