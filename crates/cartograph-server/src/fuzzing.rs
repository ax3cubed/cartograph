//! Entry points for the fuzz targets `http_request` and `mcp_frame` (HD-07, SRV-31). Not a stable
//! API and not used by the server: each takes the bytes a client could send and runs them through
//! the real router (or the real `/mcp` handler) in-process, with no socket in between.
//!
//! The data folder is a private temp folder with no workspace in it, so a request that gets past
//! the checks reads nothing of the machine's own. Only GET and HEAD carry the session token: a
//! write with a valid token is the app's job, and the fuzzer can't guess the token itself.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderName, HeaderValue, Method, Request, Uri, header};
use hyper::service::Service;

use crate::mcp::Tools;
use crate::mcp::http::Http;
use crate::{ServerInfo, routes};

pub struct Harness {
    rt: tokio::runtime::Runtime,
    api: hyper_util::service::TowerToHyperService<axum::Router>,
    mcp: Http,
    dir: PathBuf,
    token: String,
    mcp_token: String,
    session: String,
    host: String,
}

impl Default for Harness {
    fn default() -> Self {
        Self::new()
    }
}

impl Harness {
    pub fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("cartograph-fuzz-{}", std::process::id()));
        let data = dir.join("data");
        std::fs::create_dir_all(&data).expect("a temp folder");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        let mut token = [0u8; 16];
        let _ = getrandom::fill(&mut token);
        let info = ServerInfo {
            pid: std::process::id(),
            host: std::net::Ipv4Addr::LOCALHOST.into(),
            port: 4000,
            token: token.iter().map(|b| format!("{b:02x}")).collect(),
            version: "fuzz".into(),
        };
        let app = Arc::new(routes::App::new(data.clone(), Some(dir.clone()), &info));
        let api = hyper_util::service::TowerToHyperService::new(routes::router(app));
        let mut tools = Tools::new(data.clone(), dir.clone());
        tools.ensure_fresh = false;
        let mcp = rt
            .block_on(crate::mcp::http::bind(tools, &data, None))
            .expect("the MCP listener");
        let mcp_token = crate::mcp::http::token(&data, false).expect("the MCP token");
        let init = Request::builder()
            .method(Method::POST)
            .uri("/mcp")
            .header(header::HOST, format!("127.0.0.1:{}", mcp.port()))
            .header(header::AUTHORIZATION, format!("Bearer {mcp_token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"fuzz","version":"0"}}}"#,
            ))
            .expect("a request");
        let session = rt
            .block_on(mcp.dispatch(init))
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        Self {
            rt,
            api,
            session,
            mcp,
            dir,
            token: info.token,
            mcp_token,
            host: format!("127.0.0.1:{}", info.port),
        }
    }

    /// The client's bytes as a request: `METHOD target` on the first line, `Name: value` lines,
    /// a blank line, the body. `flags` bit 0 adds the right Host, bit 1 the token, bit 2 the right
    /// Origin, each only when the input sets none, so the checks after the first one are reached; for
    /// `/mcp`, bit 3 adds the JSON content type and bit 4 an open session.
    /// `None` when the bytes aren't a request the HTTP types accept (hyper refuses those first).
    fn parse(
        &self,
        flags: u8,
        data: &[u8],
        (host, token, origin): (&str, &str, &str),
        writes: bool,
    ) -> Option<Request<Body>> {
        let (head, body) = match data.windows(4).position(|w| w == b"\r\n\r\n") {
            Some(i) => (&data[..i], &data[i + 4..]),
            None => (data, &[][..]),
        };
        let mut lines = head
            .split(|b| *b == b'\n')
            .map(|l| l.strip_suffix(b"\r").unwrap_or(l));
        let first = lines.next()?;
        let mut parts = first.splitn(2, |b| *b == b' ');
        let method = Method::from_bytes(parts.next()?).ok()?;
        let uri = Uri::try_from(parts.next()?).ok()?;
        let mut req = Request::builder().method(method.clone()).uri(uri);
        for line in lines {
            let i = line.iter().position(|b| *b == b':')?;
            let name = HeaderName::from_bytes(&line[..i]).ok()?;
            let value = HeaderValue::from_bytes(line[i + 1..].trim_ascii()).ok()?;
            req = req.header(name, value);
        }
        let mut req = req.body(Body::from(body.to_vec())).ok()?;
        let reads = writes || matches!(method, Method::GET | Method::HEAD);
        let h = req.headers_mut();
        if flags & 1 != 0 && !h.contains_key(header::HOST) {
            h.insert(header::HOST, HeaderValue::from_str(host).ok()?);
        }
        if flags & 2 != 0 && reads && !h.contains_key(header::AUTHORIZATION) {
            h.insert(
                header::AUTHORIZATION,
                HeaderValue::from_str(&format!("Bearer {token}")).ok()?,
            );
        }
        if flags & 4 != 0 && !h.contains_key(header::ORIGIN) {
            h.insert(header::ORIGIN, HeaderValue::from_str(origin).ok()?);
        }
        if writes {
            if flags & 8 != 0 && !h.contains_key(header::CONTENT_TYPE) {
                h.insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/json"),
                );
            }
            if flags & 16 != 0 && !h.contains_key("mcp-session-id") {
                h.insert("mcp-session-id", HeaderValue::from_str(&self.session).ok()?);
            }
        }
        Some(req)
    }

    /// Runs bytes through the app's router; the status of the reply (0 when they aren't a request).
    /// The body is not read: a stream such as `/events` would never end.
    pub fn api(&self, flags: u8, data: &[u8]) -> u16 {
        let origin = format!("http://{}", self.host);
        let Some(req) = self.parse(flags, data, (&self.host, &self.token, &origin), false) else {
            return 0;
        };
        let res = self
            .rt
            .block_on(async { self.api.call(req).await })
            .expect("the router never fails");
        res.status().as_u16()
    }

    /// Runs bytes through the `/mcp` handler, whose own port stands in for the app's.
    pub fn mcp(&self, flags: u8, data: &[u8]) -> u16 {
        let host = format!("127.0.0.1:{}", self.mcp.port());
        let origin = format!("http://{host}");
        let Some(req) = self.parse(flags, data, (&host, &self.mcp_token, &origin), true) else {
            return 0;
        };
        self.rt.block_on(self.mcp.dispatch(req)).status().as_u16()
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
