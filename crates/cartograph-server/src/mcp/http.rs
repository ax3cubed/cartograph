//! `cartograph mcp --http` (SRV-20): the registry over MCP's Streamable HTTP, on loopback only.
//!
//! One endpoint, `/mcp`. The listener binds `127.0.0.1` and nothing else: there is no host option
//! and no way to ask for another address. Every request passes the same Host and Origin checks as
//! the app's server (SRV-05) and needs `Authorization: Bearer <token>`, the token in `mcp.token`
//! in the data folder. Replies are plain JSON (`application/json`), which the transport allows;
//! `GET` answers 405 because the server starts no stream of its own. Sessions are issued on
//! `initialize` and sent back in `Mcp-Session-Id`; the server keeps 8 and drops the least recently
//! used one for a ninth. Every session shares one [`Tools`], so they share its caches too.
//!
//! The token is never logged and never put in `mcp.json`.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use cartograph_api::types::{ApiError, ErrorCode};
use serde_json::{Value, json};
use tokio::sync::Semaphore;

use super::{INSTRUCTIONS, Tools, registry, status_resource, stdio};
use crate::routes::error;

/// How many sessions the server keeps.
pub const MAX_SESSIONS: usize = 8;
/// The most requests in flight (as SRV-05).
const CONCURRENCY: usize = 64;
/// A tool may wait up to 50 s (`sync`), so the limit sits above that.
const TIMEOUT: Duration = Duration::from_secs(60);
const BODY_LIMIT: usize = 1 << 20;
/// What a refusal still reads of the body before it answers (see [`drain`]).
const DRAIN_LIMIT: usize = 64 << 10;
const DRAIN_TIME: Duration = Duration::from_secs(1);
const TOKEN_FILE: &str = "mcp.token";
const INFO_FILE: &str = "mcp.json";
const LATEST: &str = "2025-06-18";
const KNOWN: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// The token file in `data`.
pub fn token_path(data: &Path) -> PathBuf {
    data.join(TOKEN_FILE)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|x| format!("{x:02x}")).collect()
}

fn valid(t: &str) -> bool {
    t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The token in `mcp.token`; made (32 random bytes, hex, 0600) when the file is missing or isn't
/// one. `rotate` replaces it either way.
pub fn token(data: &Path, rotate: bool) -> std::io::Result<String> {
    if !rotate
        && let Ok(t) = std::fs::read_to_string(token_path(data))
        && valid(t.trim())
    {
        return Ok(t.trim().to_owned());
    }
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(std::io::Error::other)?;
    let t = hex(&b);
    crate::write_private(data, TOKEN_FILE, t.as_bytes())?;
    Ok(t)
}

/// `mcp.json` (0600), beside the token: where the server listens. It holds no secret.
fn write_info(data: &Path, port: u16) -> std::io::Result<()> {
    let info = json!({
        "pid": std::process::id(),
        "host": "127.0.0.1",
        "port": port,
        "url": format!("http://127.0.0.1:{port}/mcp"),
        "version": env!("CARGO_PKG_VERSION"),
    });
    crate::write_private(
        data,
        INFO_FILE,
        &serde_json::to_vec_pretty(&info).expect("plain data"),
    )
}

struct Shared {
    tools: Arc<Tools>,
    data: PathBuf,
    port: u16,
    /// Session id to the tick of its last use.
    sessions: Mutex<HashMap<String, u64>>,
    clock: AtomicU64,
    slots: Arc<Semaphore>,
}

/// A bound listener, not yet serving.
pub struct Http {
    listener: tokio::net::TcpListener,
    state: Arc<Shared>,
}

/// Binds `127.0.0.1:<port>` (any free port without one), makes the token if there is none, and
/// writes `mcp.json`.
pub async fn bind(tools: Tools, data: &Path, port: Option<u16>) -> std::io::Result<Http> {
    let listener =
        tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port.unwrap_or(0))))
            .await?;
    let port = listener.local_addr()?.port();
    token(data, false)?;
    write_info(data, port)?;
    Ok(Http {
        listener,
        state: Arc::new(Shared {
            tools: Arc::new(tools),
            data: data.to_owned(),
            port,
            sessions: Mutex::new(HashMap::new()),
            clock: AtomicU64::new(0),
            slots: Arc::new(Semaphore::new(CONCURRENCY)),
        }),
    })
}

impl Http {
    pub fn port(&self) -> u16 {
        self.state.port
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.state.port)
    }

    /// One request through the handler, as the listener would pass it (the fuzz harness's way in).
    #[doc(hidden)]
    pub async fn dispatch(&self, req: Request) -> Response {
        handle(State(self.state.clone()), req).await
    }

    /// Serves until `shutdown` resolves, then removes `mcp.json`.
    pub async fn run(self, shutdown: impl Future<Output = ()> + Send + 'static) {
        let app = Router::new()
            .fallback(handle)
            .with_state(self.state.clone());
        let svc = hyper_util::service::TowerToHyperService::new(app);
        let mut http = hyper::server::conn::http1::Builder::new();
        http.timer(hyper_util::rt::TokioTimer::new())
            .header_read_timeout(Duration::from_secs(10));
        let graceful = hyper_util::server::graceful::GracefulShutdown::new();
        tokio::pin!(shutdown);
        loop {
            tokio::select! {
                accepted = self.listener.accept() => match accepted {
                    Ok((stream, _)) => {
                        let conn = http.serve_connection(hyper_util::rt::TokioIo::new(stream), svc.clone());
                        let conn = graceful.watch(conn);
                        tokio::spawn(async move { let _ = conn.await; });
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                },
                () = &mut shutdown => break,
            }
        }
        let _ = tokio::time::timeout(Duration::from_secs(1), graceful.shutdown()).await;
        let _ = std::fs::remove_file(self.state.data.join(INFO_FILE));
    }
}

/// `cartograph mcp --http`: binds, calls `ready` with the URL, serves until Ctrl-C.
pub fn serve(
    tools: Tools,
    data: &Path,
    port: Option<u16>,
    ready: impl FnOnce(&str),
) -> std::io::Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let server = bind(tools, data, port).await?;
        ready(&server.url());
        server
            .run(async {
                let _ = tokio::signal::ctrl_c().await;
            })
            .await;
        Ok::<(), std::io::Error>(())
    })?;
    rt.shutdown_timeout(Duration::from_secs(5));
    Ok(())
}

fn refuse(code: ErrorCode, what: &str, why: &str, action: &str) -> Response {
    error(&ApiError::new(code, what, why, action))
}

async fn handle(State(st): State<Arc<Shared>>, req: Request) -> Response {
    let mut res = checked(&st, req).await;
    let h = res.headers_mut();
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

/// Reads what is left of a request's body, up to 64 KB and 1 s, before a refusal is sent.
///
/// A client may send its body after its headers in a second write. A refusal that answers on the
/// headers alone would close the connection before the body arrives; the kernel then answers the
/// late body with a reset, and the client can lose the 401 it was sent and see "connection reset"
/// instead. Reading the body first lets the close be a clean one. Over the limits, the connection
/// closes as before.
async fn drain(body: Body) {
    let _ = tokio::time::timeout(DRAIN_TIME, to_bytes(body, DRAIN_LIMIT)).await;
}

async fn checked(st: &Shared, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    if let Some(refused) = refusal(st, &parts) {
        drain(body).await;
        return refused;
    }
    let Ok(_permit) = st.slots.clone().try_acquire_owned() else {
        drain(body).await;
        return refuse(
            ErrorCode::TooManyRequests,
            "too many requests at once",
            "the server answers 64 requests at a time",
            "retry in a moment",
        );
    };
    let req = Request::from_parts(parts, body);
    match tokio::time::timeout(TIMEOUT, route(st, req)).await {
        Ok(res) => res,
        Err(_) => refuse(
            ErrorCode::Timeout,
            "the request ran past 60 s",
            "each request has a time limit",
            "narrow the request and retry",
        ),
    }
}

/// The guard, on the head alone: Host, Origin, `Sec-Fetch-Site`, OPTIONS, the token, the path.
fn refusal(st: &Shared, req: &axum::http::request::Parts) -> Option<Response> {
    let headers = &req.headers;
    let port = st.port;
    // DNS rebinding: a page on evil.example that resolves to 127.0.0.1 still sends its own Host.
    let host_ok = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|h| {
            [
                format!("127.0.0.1:{port}"),
                format!("localhost:{port}"),
                format!("[::1]:{port}"),
            ]
            .iter()
            .any(|a| a == h)
        });
    if !host_ok {
        return Some(refuse(
            ErrorCode::ForbiddenHost,
            "this Host isn't served here",
            "the server answers only 127.0.0.1, localhost and [::1] on its own port",
            "use the url in mcp.json",
        ));
    }
    let origin = format!("http://127.0.0.1:{port}");
    if headers
        .get(header::ORIGIN)
        .is_some_and(|o| o.as_bytes() != origin.as_bytes())
    {
        return Some(refuse(
            ErrorCode::ForbiddenOrigin,
            "requests from other origins are refused",
            "a browser page on another origin may not call this server",
            "call it from an MCP client, which sends no Origin",
        ));
    }
    if headers
        .get("sec-fetch-site")
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"cross-site"))
    {
        return Some(refuse(
            ErrorCode::ForbiddenOrigin,
            "cross-site requests are refused",
            "the browser marked this request as coming from another site",
            "call it from an MCP client",
        ));
    }
    if req.method == Method::OPTIONS {
        return Some(refuse(
            ErrorCode::MethodNotAllowed,
            "OPTIONS isn't served",
            "there is no CORS",
            "call it from an MCP client",
        ));
    }
    if !authorized(headers, &st.data) {
        return Some(refuse(
            ErrorCode::Unauthorized,
            "the token is missing or wrong",
            "every request needs Authorization: Bearer with the token in mcp.token",
            "run cartograph mcp token and send its output as the bearer token",
        ));
    }
    if req.uri.path() != "/mcp" {
        return Some(refuse(
            ErrorCode::NotFound,
            "no such path",
            "the one endpoint is /mcp",
            "post to /mcp",
        ));
    }
    None
}

/// The bearer token, compared in constant time with the one in `mcp.token` (read each time, so a
/// `--rotate` takes effect at once). A missing or malformed file refuses everything.
fn authorized(headers: &HeaderMap, data: &Path) -> bool {
    let Some(given) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.as_bytes().strip_prefix(b"Bearer "))
    else {
        return false;
    };
    let Ok(want) = std::fs::read_to_string(token_path(data)) else {
        return false;
    };
    let want = want.trim();
    valid(want)
        && given.len() == want.len()
        && given
            .iter()
            .zip(want.as_bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

fn no_session() -> Response {
    refuse(
        ErrorCode::NotFound,
        "no such session",
        "it ended or never was",
        "initialize again",
    )
}

async fn route(st: &Shared, req: Request) -> Response {
    let session = req
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    match *req.method() {
        Method::POST => {}
        Method::DELETE => {
            drain(req.into_body()).await;
            let Some(id) = session else {
                return bad("a DELETE names its session in Mcp-Session-Id");
            };
            let gone = st.sessions.lock().expect("sessions").remove(&id).is_some();
            return if gone {
                status(StatusCode::NO_CONTENT)
            } else {
                no_session()
            };
        }
        _ => {
            drain(req.into_body()).await;
            let mut r = refuse(
                ErrorCode::MethodNotAllowed,
                "only POST and DELETE are served",
                "the server sends no stream of its own",
                "POST JSON-RPC to /mcp",
            );
            r.headers_mut()
                .insert(header::ALLOW, HeaderValue::from_static("POST, DELETE"));
            return r;
        }
    }
    let json_body = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"));
    if !json_body {
        drain(req.into_body()).await;
        return refuse(
            ErrorCode::UnsupportedMediaType,
            "the body must be JSON",
            "POST needs Content-Type: application/json",
            "send the JSON-RPC message with that header",
        );
    }
    let Ok(bytes) = to_bytes(req.into_body(), BODY_LIMIT).await else {
        return refuse(
            ErrorCode::PayloadTooLarge,
            "the body is over 1 MB",
            "a JSON-RPC message is small",
            "send less",
        );
    };
    let Ok(msg) = serde_json::from_slice::<Value>(&bytes) else {
        return rpc_error(Value::Null, -32700, "parse error");
    };
    let Some(obj) = msg.as_object() else {
        return rpc_error(
            Value::Null,
            -32600,
            "send one JSON-RPC message, not a batch",
        );
    };
    let id = obj.get("id").cloned();
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        // A response to a request: the server sends none, so there is nothing to match.
        return status(StatusCode::ACCEPTED);
    };
    let params = obj.get("params").cloned().unwrap_or(Value::Null);
    if method == "initialize" {
        let Some(id) = id else {
            return rpc_error(Value::Null, -32600, "initialize is a request");
        };
        return initialize(st, id, &params);
    }
    let Some(sid) = session else {
        return bad("send the Mcp-Session-Id that initialize returned");
    };
    {
        let mut s = st.sessions.lock().expect("sessions");
        match s.get_mut(&sid) {
            Some(t) => *t = st.clock.fetch_add(1, Ordering::Relaxed),
            None => return no_session(),
        }
    }
    let Some(id) = id else {
        // A notification (initialized, cancelled, ...).
        return status(StatusCode::ACCEPTED);
    };
    let result = match method {
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": stdio::tools()})),
        "tools/call" => call(st, &params).await,
        "resources/list" => Ok(json!({"resources": [{
            "uri": "cartograph://status",
            "name": "status",
            "description": "How current the index is, as the status tool says it.",
            "mimeType": "text/markdown",
        }]})),
        "resources/read" => read(st, &params).await,
        _ => Err((-32601, "method not found".to_owned())),
    };
    match result {
        Ok(r) => rpc(json!({"jsonrpc": "2.0", "id": id, "result": r}), None),
        Err((c, m)) => rpc_error(id, c, &m),
    }
}

fn initialize(st: &Shared, id: Value, params: &Value) -> Response {
    let asked = params["protocolVersion"].as_str().unwrap_or(LATEST);
    let version = KNOWN
        .iter()
        .find(|v| **v == asked)
        .copied()
        .unwrap_or(LATEST);
    let mut raw = [0u8; 16];
    if getrandom::fill(&mut raw).is_err() {
        return refuse(
            ErrorCode::Internal,
            "no session id",
            "the OS random source failed",
            "retry",
        );
    }
    let sid = hex(&raw);
    {
        let mut s = st.sessions.lock().expect("sessions");
        if s.len() >= MAX_SESSIONS
            && let Some(old) = s.iter().min_by_key(|(_, t)| **t).map(|(k, _)| k.clone())
        {
            s.remove(&old);
        }
        s.insert(sid.clone(), st.clock.fetch_add(1, Ordering::Relaxed));
    }
    let body = json!({"jsonrpc": "2.0", "id": id, "result": {
        "protocolVersion": version,
        "capabilities": {"tools": {}, "resources": {}},
        "serverInfo": {"name": "cartograph", "version": env!("CARGO_PKG_VERSION")},
        "instructions": INSTRUCTIONS,
    }});
    rpc(body, Some(&sid))
}

type Rpc = Result<Value, (i32, String)>;

async fn call(st: &Shared, params: &Value) -> Rpc {
    let name = params["name"].as_str().unwrap_or_default().to_owned();
    if !registry().iter().any(|t| t.wire_name() == name) {
        return Err((-32602, "no such tool".into()));
    }
    let args = params.get("arguments").cloned().unwrap_or(Value::Null);
    let tools = st.tools.clone();
    let out = tokio::task::spawn_blocking(move || tools.call(&name, args, None))
        .await
        .map_err(|_| (-32603, "the tool stopped on an internal error".to_owned()))?;
    let mut r =
        json!({"content": [{"type": "text", "text": out.content}], "isError": out.is_error});
    if let (Some(v), false) = (out.structured, out.is_error) {
        r["structuredContent"] = v;
    }
    Ok(r)
}

async fn read(st: &Shared, params: &Value) -> Rpc {
    if params["uri"].as_str() != Some("cartograph://status") {
        return Err((-32002, "no such resource".into()));
    }
    let tools = st.tools.clone();
    let text = tokio::task::spawn_blocking(move || status_resource(&tools))
        .await
        .map_err(|_| (-32603, "status failed".to_owned()))?;
    Ok(json!({"contents": [{
        "uri": "cartograph://status", "mimeType": "text/markdown", "text": text,
    }]}))
}

fn status(code: StatusCode) -> Response {
    let mut r = Response::new(Body::empty());
    *r.status_mut() = code;
    r
}

fn bad(why: &str) -> Response {
    refuse(
        ErrorCode::BadRequest,
        "the request can't be served",
        why,
        "fix the request and retry",
    )
}

fn rpc(body: Value, session: Option<&str>) -> Response {
    let mut r = Response::new(Body::from(body.to_string()));
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    if let Some(s) = session
        && let Ok(v) = HeaderValue::from_str(s)
    {
        r.headers_mut().insert("mcp-session-id", v);
    }
    r
}

fn rpc_error(id: Value, code: i32, message: &str) -> Response {
    rpc(
        json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}),
        None,
    )
}
