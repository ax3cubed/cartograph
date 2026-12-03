//! AI-09: the one outbound request policy. Every model call and model-list call asks it for a
//! target before any socket opens; a client holds only a [`Pinned`] address, so DNS cannot change
//! between the check and the connect.
//!
//! Rules: the base URL comes from the registry or the environment, never a request body; `https`
//! always, `http` only to loopback or a host the TOML marks `allow_http`; no userinfo; no redirect
//! is ever followed; resolve, validate every answer, connect to the validated address. Refused
//! whatever the setting: link-local (`169.254.0.0/16`, `fe80::/10`, which covers cloud metadata),
//! multicast, unspecified and Cartograph's own port. Loopback and private ranges are allowed, since
//! Ollama, LM Studio and a team endpoint on a LAN are the normal case. With `local_only` on, only
//! loopback is reachable, and a remote host is refused from its name, before anything resolves. A remote host also needs its
//! privacy notice acknowledged (`acknowledged`), refused the same way until it is.
//!
//! The URL parser is deliberately strict and small instead of a general one: a general parser
//! accepts forms (`http://2130706433/`, `http://0x7f.1/`, `http://a@b/`, backslashes) that a second
//! parser reads differently, which is how an SSRF filter is bypassed. Anything outside
//! `scheme://host[:port][/path]` with an ASCII name, a dotted-quad or a bracketed IPv6 is refused.
//!
//! `ai::provider` is the client: it takes a [`Pinned`] from here and connects to that address only;
//! [`get_capped`] is the small plain-`http` GET used for model lists and by the redirect tests.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// A model list is read up to this many bytes.
pub const MODEL_LIST_CAP: usize = 1024 * 1024;
/// An error body is shown up to this many characters, after redaction.
pub const ERROR_BODY_CHARS: usize = 300;
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("the base URL isn't a plain scheme://host[:port] address: {0}")]
    BadUrl(&'static str),
    #[error("http is only allowed to this machine or a host marked allow_http")]
    PlainHttp,
    #[error("{0} is a link-local, multicast or unspecified address, which is never reachable")]
    Forbidden(IpAddr),
    #[error("port {0} is Cartograph's own, which a model endpoint can't point at")]
    OwnPort(u16),
    #[error("local_only is on: {0} is not on this machine")]
    LocalOnly(String),
    #[error(
        "{0} is a remote host whose privacy notice hasn't been acknowledged; acknowledge it in Settings, under privacy"
    )]
    Unacknowledged(String),
    #[error("the host didn't resolve")]
    NoAddress,
    #[error("the endpoint answered with a redirect, which is never followed")]
    Redirect,
    #[error("the connection failed: {0}")]
    Connect(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Host {
    Ip(IpAddr),
    Name(String),
}

/// A base URL that passed the syntax rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    pub https: bool,
    pub host: Host,
    pub port: u16,
    /// Starts with `/`; `/` when the URL had none.
    pub path: String,
}

impl Url {
    /// `scheme://host:port`, the thing a saved key is bound to: changing it clears the key.
    pub fn origin(&self) -> String {
        let h = match &self.host {
            Host::Ip(IpAddr::V6(a)) => format!("[{a}]"),
            Host::Ip(a) => a.to_string(),
            Host::Name(n) => n.clone(),
        };
        format!(
            "{}://{h}:{}",
            if self.https { "https" } else { "http" },
            self.port
        )
    }
}

/// An address the policy validated. The only thing a client may connect to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pinned {
    pub addr: SocketAddr,
    pub url: Url,
}

/// DNS, injectable so tests answer from a table and never touch a network.
pub trait Resolver: Send + Sync {
    fn resolve(&self, host: &str, port: u16) -> std::io::Result<Vec<IpAddr>>;
}

pub struct SystemResolver;

impl Resolver for SystemResolver {
    fn resolve(&self, host: &str, port: u16) -> std::io::Result<Vec<IpAddr>> {
        Ok((host, port).to_socket_addrs()?.map(|a| a.ip()).collect())
    }
}

#[derive(Debug, Clone, Default)]
pub struct OutboundPolicy {
    /// The port Cartograph itself listens on.
    pub own_port: Option<u16>,
    pub local_only: bool,
    /// The origins (`scheme://host:port`) whose privacy notice was acknowledged. `Some` gates:
    /// a remote (non-loopback) host outside the list is refused by name, before any lookup.
    /// `None` is the ungated policy of pure URL checks; the server always builds `Some`
    /// (`ai::routes::outbound_policy`), and every real connection takes its policy from there.
    pub acknowledged: Option<Vec<String>>,
}

/// Strips an IPv6 address down to the IPv4 address it carries (v4-mapped, v4-compatible, NAT64
/// `64:ff9b::/96`, 6to4 `2002::/16`), so `::ffff:169.254.169.254` is judged as what it is.
fn embedded_v4(a: Ipv6Addr) -> Option<Ipv4Addr> {
    let o = a.octets();
    let seg = a.segments();
    if let Some(v4) = a.to_ipv4_mapped() {
        return Some(v4);
    }
    // ::a.b.c.d (deprecated), but not :: or ::1.
    if seg[..6] == [0; 6] && (seg[6] != 0 || seg[7] > 1) {
        return Some(Ipv4Addr::new(o[12], o[13], o[14], o[15]));
    }
    if o[..12] == [0, 0x64, 0xff, 0x9b, 0, 0, 0, 0, 0, 0, 0, 0] {
        return Some(Ipv4Addr::new(o[12], o[13], o[14], o[15]));
    }
    if o[0] == 0x20 && o[1] == 0x02 {
        return Some(Ipv4Addr::new(o[2], o[3], o[4], o[5]));
    }
    None
}

fn forbidden_v4(a: Ipv4Addr) -> bool {
    a.is_link_local()
        || a.is_multicast()
        || a.is_unspecified()
        || a.is_broadcast()
        || a.octets()[0] == 0
}

fn forbidden(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => forbidden_v4(a),
        IpAddr::V6(a) => {
            a.is_multicast()
                || a.is_unspecified()
                || a.segments()[0] & 0xffc0 == 0xfe80
                // AWS's IPv6 metadata address.
                || a == Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254)
                || embedded_v4(a).is_some_and(forbidden_v4)
        }
    }
}

fn loopback(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => a.is_loopback(),
        IpAddr::V6(a) => a.is_loopback() || embedded_v4(a).is_some_and(|v| v.is_loopback()),
    }
}

/// Parses a base URL under the rules above.
pub fn parse(s: &str) -> Result<Url, Refusal> {
    let bad = Refusal::BadUrl;
    if s.bytes()
        .any(|b| b <= b' ' || b == 0x7f || b == b'\\' || b == b'%' || !b.is_ascii())
    {
        return Err(bad(
            "it has a space, control, backslash, percent or non-ASCII character",
        ));
    }
    let (https, rest) = if let Some(r) = s.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = s.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(bad("the scheme must be http or https"));
    };
    let (auth, path) = match rest.find(['/', '?', '#']) {
        Some(i) if rest.as_bytes()[i] == b'/' => (&rest[..i], &rest[i..]),
        Some(_) => return Err(bad("a query or fragment isn't part of a base URL")),
        None => (rest, "/"),
    };
    if auth.contains('@') {
        return Err(bad("it carries userinfo"));
    }
    let (host_s, port_s) = if let Some(r) = auth.strip_prefix('[') {
        let (h, tail) = r.split_once(']').ok_or(bad("an unclosed IPv6 bracket"))?;
        (h, tail.strip_prefix(':'))
    } else {
        match auth.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (auth, None),
        }
    };
    let port = match port_s {
        None => {
            if https {
                443
            } else {
                80
            }
        }
        Some(p) if !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit()) => p
            .parse::<u16>()
            .ok()
            .filter(|p| *p != 0)
            .ok_or(bad("the port is out of range"))?,
        Some(_) => return Err(bad("the port isn't a number")),
    };
    let host = if auth.starts_with('[') {
        Host::Ip(IpAddr::V6(
            host_s.parse().map_err(|_| bad("not an IPv6 address"))?,
        ))
    } else if let Ok(a) = host_s.parse::<Ipv4Addr>() {
        Host::Ip(IpAddr::V4(a))
    } else {
        let name = host_s.to_ascii_lowercase();
        let ok = !name.is_empty()
            && name.len() <= 253
            && !name.starts_with(['.', '-'])
            && !name.ends_with('-')
            && !name.contains("..")
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.');
        if !ok {
            return Err(bad(
                "the host isn't an ASCII name, a dotted IPv4 or a bracketed IPv6",
            ));
        }
        // 2130706433, 0x7f.1, 017700000001, 127.1: legacy IPv4 spellings other parsers expand.
        let last = name.rsplit('.').next().unwrap_or("");
        if last.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad("a numeric host must be a dotted four-part IPv4"));
        }
        Host::Name(name)
    };
    Ok(Url {
        https,
        host,
        port,
        path: path.to_owned(),
    })
}

impl OutboundPolicy {
    fn check_ip(&self, ip: IpAddr, port: u16) -> Result<(), Refusal> {
        if forbidden(ip) {
            return Err(Refusal::Forbidden(ip));
        }
        if self.own_port == Some(port) {
            return Err(Refusal::OwnPort(port));
        }
        if self.local_only && !loopback(ip) {
            return Err(Refusal::LocalOnly(ip.to_string()));
        }
        Ok(())
    }

    /// The URL rules that need no DNS: syntax, scheme, `local_only` by name. Nothing here opens
    /// a socket, so a refusal is final before the network is touched.
    pub fn check_url(&self, base_url: &str, allow_http: bool) -> Result<Url, Refusal> {
        let url = parse(base_url)?;
        match &url.host {
            Host::Ip(ip) => self.check_ip(*ip, url.port)?,
            Host::Name(n) => {
                if self.local_only && n != "localhost" {
                    return Err(Refusal::LocalOnly(n.clone()));
                }
                if self.own_port == Some(url.port) {
                    return Err(Refusal::OwnPort(url.port));
                }
            }
        }
        let to_loopback = match &url.host {
            Host::Ip(ip) => loopback(*ip),
            Host::Name(n) => n == "localhost",
        };
        if !url.https && !to_loopback && !allow_http {
            return Err(Refusal::PlainHttp);
        }
        if let Some(ack) = &self.acknowledged
            && !to_loopback
            && !ack.contains(&url.origin())
        {
            return Err(Refusal::Unacknowledged(url.origin()));
        }
        Ok(url)
    }

    /// [`check_url`](Self::check_url), then resolve and validate every answer: one forbidden
    /// address among the answers refuses the host (a rebinding answer set is not trusted in
    /// part). The first answer is the pinned one.
    pub fn pin(
        &self,
        base_url: &str,
        allow_http: bool,
        dns: &dyn Resolver,
    ) -> Result<Pinned, Refusal> {
        let url = self.check_url(base_url, allow_http)?;
        let ips = match &url.host {
            Host::Ip(ip) => vec![*ip],
            Host::Name(n) if n == "localhost" => vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
            Host::Name(n) => dns
                .resolve(n, url.port)
                .map_err(|e| Refusal::Connect(e.kind().to_string()))?,
        };
        if ips.is_empty() {
            return Err(Refusal::NoAddress);
        }
        for ip in &ips {
            self.check_ip(*ip, url.port)?;
        }
        Ok(Pinned {
            addr: SocketAddr::new(ips[0], url.port),
            url,
        })
    }

    /// What a client does with a 3xx: nothing. The location isn't looked at, so it can't be
    /// trusted by accident.
    pub fn redirect(&self) -> Refusal {
        Refusal::Redirect
    }
}

/// Connects to the pinned address and nowhere else, within [`CONNECT_TIMEOUT`].
pub async fn connect(p: &Pinned) -> Result<TcpStream, Refusal> {
    match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(p.addr)).await {
        Ok(Ok(s)) => Ok(s),
        Ok(Err(e)) => Err(Refusal::Connect(e.kind().to_string())),
        Err(_) => Err(Refusal::Connect("timed out".into())),
    }
}

/// `GET` over plain HTTP to a pinned address: the status and at most `cap` body bytes (the rest
/// is dropped, not read), with [`IDLE_TIMEOUT`] between reads. A 3xx is [`Refusal::Redirect`].
pub async fn get_capped(p: &Pinned, cap: usize) -> Result<(u16, Vec<u8>), Refusal> {
    if p.url.https {
        return Err(Refusal::BadUrl("get_capped speaks plain http only"));
    }
    let mut s = connect(p).await?;
    let host = match &p.url.host {
        Host::Name(n) => n.clone(),
        Host::Ip(_) => p.addr.to_string(),
    };
    let req = format!(
        "GET {} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nAccept: application/json\r\n\r\n",
        p.url.path
    );
    let io = |e: std::io::Error| Refusal::Connect(e.kind().to_string());
    s.write_all(req.as_bytes()).await.map_err(io)?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    // Head plus body, never more than cap plus a head's worth.
    while buf.len() < cap + 16 * 1024 {
        let n = match tokio::time::timeout(IDLE_TIMEOUT, s.read(&mut chunk)).await {
            Ok(r) => r.map_err(io)?,
            Err(_) => return Err(Refusal::Connect("idle".into())),
        };
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let end = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| i + 4)
        .unwrap_or(buf.len());
    let status = std::str::from_utf8(&buf[..end.min(32)])
        .ok()
        .and_then(|h| h.split(' ').nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or(Refusal::Connect("not an http answer".into()))?;
    if (300..400).contains(&status) {
        return Err(Refusal::Redirect);
    }
    let mut body = buf.split_off(end.min(buf.len()));
    body.truncate(cap);
    Ok((status, body))
}

/// An error body as the user may see it: at most [`ERROR_BODY_CHARS`] characters. Redact first
/// (AI-08), then cap, so a key cut by the cap can't survive as a prefix.
pub fn cap_error_body(redacted: &str) -> String {
    let mut s: String = redacted.chars().take(ERROR_BODY_CHARS).collect();
    if redacted.chars().count() > ERROR_BODY_CHARS {
        s.push('…');
    }
    s
}

#[cfg(test)]
mod tests;
