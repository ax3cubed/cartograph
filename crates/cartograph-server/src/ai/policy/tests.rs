use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;

/// Answers from a table and counts the lookups: a refused URL must leave the count at zero.
#[derive(Default)]
struct Table {
    answers: Mutex<HashMap<String, Vec<Vec<IpAddr>>>>,
    lookups: AtomicUsize,
}

impl Table {
    fn with(host: &str, rounds: &[&[&str]]) -> Self {
        let t = Self::default();
        t.answers.lock().unwrap().insert(
            host.into(),
            rounds
                .iter()
                .map(|r| r.iter().map(|a| a.parse().unwrap()).collect())
                .collect(),
        );
        t
    }
}

impl Resolver for Table {
    fn resolve(&self, host: &str, _: u16) -> std::io::Result<Vec<IpAddr>> {
        self.lookups.fetch_add(1, Ordering::SeqCst);
        let mut m = self.answers.lock().unwrap();
        let rounds = m.get_mut(host).ok_or(std::io::ErrorKind::NotFound)?;
        Ok(if rounds.len() > 1 {
            rounds.remove(0)
        } else {
            rounds[0].clone()
        })
    }
}

fn pol() -> OutboundPolicy {
    OutboundPolicy {
        own_port: Some(4318),
        local_only: false,
        ..Default::default()
    }
}

fn run<T>(f: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(f)
}

#[test]
fn every_url_rule_has_a_row() {
    // (url, allow_http, expected refusal kind; None = allowed). Every row is decided from the
    // text of the URL alone: `check_url` takes no resolver, so no DNS can happen.
    let rows: &[(&str, bool, Option<&str>)] = &[
        ("https://api.anthropic.com", false, None),
        ("https://api.openai.com/v1", false, None),
        ("http://127.0.0.1:11434", false, None),
        ("http://localhost:11434", false, None),
        ("http://[::1]:11434", false, None),
        ("http://[::ffff:127.0.0.1]:11434", false, None),
        ("http://192.168.1.20:1234", true, None),
        ("https://10.0.0.5:8443", false, None),
        ("https://[fd12:3456::1]", false, None),
        // plain http to a LAN host needs allow_http
        ("http://192.168.1.20:1234", false, Some("PlainHttp")),
        ("http://models.example.com", false, Some("PlainHttp")),
        // userinfo, and other spellings a second parser reads differently
        ("https://user:pw@api.openai.com", false, Some("BadUrl")),
        (
            "https://api.openai.com@169.254.169.254",
            false,
            Some("BadUrl"),
        ),
        (
            "https://api.openai.com\\@169.254.169.254",
            false,
            Some("BadUrl"),
        ),
        ("https://example.com?x=1", false, Some("BadUrl")),
        ("https://example.com#x", false, Some("BadUrl")),
        ("https://exa mple.com", false, Some("BadUrl")),
        ("https://exämple.com", false, Some("BadUrl")),
        ("ftp://example.com", false, Some("BadUrl")),
        ("file:///etc/passwd", false, Some("BadUrl")),
        ("https://", false, Some("BadUrl")),
        ("https://example.com:0", false, Some("BadUrl")),
        ("https://example.com:99999", false, Some("BadUrl")),
        // legacy numeric spellings of 127.0.0.1 and 169.254.169.254
        ("http://2130706433/", true, Some("BadUrl")),
        ("http://0x7f.0.0.1/", true, Some("BadUrl")),
        ("http://017700000001/", true, Some("BadUrl")),
        ("http://127.1/", true, Some("BadUrl")),
        ("http://2852039166/", true, Some("BadUrl")),
        // link-local, multicast, unspecified, broadcast, whatever allow_http says
        (
            "http://169.254.169.254/latest/meta-data",
            true,
            Some("Forbidden"),
        ),
        ("https://169.254.0.1", false, Some("Forbidden")),
        ("http://[fe80::1]", true, Some("Forbidden")),
        ("http://[febf::1]", true, Some("Forbidden")),
        ("http://[::ffff:169.254.169.254]", true, Some("Forbidden")),
        ("http://[::169.254.169.254]", true, Some("Forbidden")),
        ("http://[64:ff9b::a9fe:a9fe]", true, Some("Forbidden")),
        ("http://[2002:a9fe:a9fe::1]", true, Some("Forbidden")),
        ("http://[fd00:ec2::254]", true, Some("Forbidden")),
        ("http://224.0.0.1", true, Some("Forbidden")),
        ("http://[ff02::1]", true, Some("Forbidden")),
        ("http://0.0.0.0:11434", true, Some("Forbidden")),
        ("http://[::]:11434", true, Some("Forbidden")),
        ("http://255.255.255.255", true, Some("Forbidden")),
        // our own port, by address and by name
        ("http://127.0.0.1:4318", false, Some("OwnPort")),
        ("http://localhost:4318", false, Some("OwnPort")),
        ("https://models.example.com:4318", false, Some("OwnPort")),
    ];
    for (url, allow_http, want) in rows {
        let got = pol().check_url(url, *allow_http);
        match (want, &got) {
            (None, Ok(_)) => {}
            (Some(w), Err(e)) => {
                assert!(
                    format!("{e:?}").starts_with(w),
                    "{url}: wanted {w}, got {e:?}"
                )
            }
            _ => panic!("{url}: wanted {want:?}, got {got:?}"),
        }
    }
}

#[test]
fn local_only_refuses_a_remote_host_by_name_before_resolving() {
    let p = OutboundPolicy {
        own_port: None,
        local_only: true,
        ..Default::default()
    };
    let dns = Table::with("api.anthropic.com", &[&["203.0.113.9"]]);
    for url in [
        "https://api.anthropic.com",
        "http://192.168.1.20:1234",
        "https://10.0.0.5",
    ] {
        let e = p.pin(url, true, &dns).unwrap_err();
        assert!(matches!(e, Refusal::LocalOnly(_)), "{url}: {e:?}");
    }
    assert_eq!(
        dns.lookups.load(Ordering::SeqCst),
        0,
        "no lookup, so no socket"
    );
    assert!(p.pin("http://127.0.0.1:11434", false, &dns).is_ok());
    assert!(p.pin("http://localhost:11434", false, &dns).is_ok());
}

#[test]
fn a_hostname_that_resolves_to_link_local_is_refused() {
    let dns = Table::with("metadata.evil.example", &[&["169.254.169.254"]]);
    let e = pol()
        .pin("https://metadata.evil.example", false, &dns)
        .unwrap_err();
    assert_eq!(e, Refusal::Forbidden("169.254.169.254".parse().unwrap()));
    // One bad answer among good ones refuses the host.
    let dns = Table::with("mixed.example", &[&["203.0.113.9", "fe80::1"]]);
    assert!(matches!(
        pol().pin("https://mixed.example", false, &dns),
        Err(Refusal::Forbidden(_))
    ));
    // v4-mapped forms in an answer are judged as the v4 address.
    let dns = Table::with("mapped.example", &[&["::ffff:169.254.169.254"]]);
    assert!(matches!(
        pol().pin("https://mapped.example", false, &dns),
        Err(Refusal::Forbidden(_))
    ));
    let dns = Table::with("nothing.example", &[&[]]);
    assert_eq!(
        pol().pin("https://nothing.example", false, &dns),
        Err(Refusal::NoAddress)
    );
}

#[test]
fn private_and_loopback_answers_are_allowed() {
    for (ip, host) in [
        ("10.1.2.3", "team.example"),
        ("192.168.0.9", "lan.example"),
        ("127.0.0.1", "me.example"),
    ] {
        let dns = Table::with(host, &[&[ip]]);
        let p = pol().pin(&format!("https://{host}"), false, &dns).unwrap();
        assert_eq!(p.addr, SocketAddr::new(ip.parse().unwrap(), 443));
    }
}

#[test]
fn a_dns_answer_that_changes_after_validation_cannot_redirect_the_connection() {
    // The first answer is fine; every later one is the metadata address.
    let dns = Table::with("rebind.example", &[&["203.0.113.9"], &["169.254.169.254"]]);
    let pinned = pol().pin("https://rebind.example", false, &dns).unwrap();
    assert_eq!(pinned.addr.ip(), "203.0.113.9".parse::<IpAddr>().unwrap());
    // Connecting uses `pinned.addr` and never asks DNS again; the lookup count shows it.
    assert_eq!(dns.lookups.load(Ordering::SeqCst), 1);
    // A new check sees the changed answer and refuses it.
    assert!(matches!(
        pol().pin("https://rebind.example", false, &dns),
        Err(Refusal::Forbidden(_))
    ));
}

/// A server on 127.0.0.1 that answers every connection with `reply`.
async fn serve(reply: Vec<u8>) -> (u16, tokio::task::JoinHandle<()>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let h = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else {
                return;
            };
            let mut b = [0u8; 1024];
            let _ = s.read(&mut b).await;
            let _ = s.write_all(&reply).await;
        }
    });
    (port, h)
}

#[test]
fn a_redirect_to_the_metadata_address_is_not_followed() {
    run(async {
        let reply = "HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/latest/meta-data\r\nContent-Length: 0\r\n\r\n";
        let (port, h) = serve(reply.as_bytes().to_vec()).await;
        let p = OutboundPolicy::default()
            .pin(&format!("http://127.0.0.1:{port}"), false, &SystemResolver)
            .unwrap();
        assert_eq!(get_capped(&p, MODEL_LIST_CAP).await, Err(Refusal::Redirect));
        assert_eq!(OutboundPolicy::default().redirect(), Refusal::Redirect);
        h.abort();
    });
}

#[test]
fn a_model_list_is_cut_at_the_cap_and_a_status_is_returned() {
    run(async {
        let mut reply = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n".to_vec();
        reply.extend(std::iter::repeat_n(b'x', 5000));
        let (port, h) = serve(reply).await;
        let p = OutboundPolicy::default()
            .pin(
                &format!("http://127.0.0.1:{port}/v1/models"),
                false,
                &SystemResolver,
            )
            .unwrap();
        let (status, body) = get_capped(&p, 1000).await.unwrap();
        assert_eq!((status, body.len()), (200, 1000));
        h.abort();
    });
}

#[test]
fn connect_goes_to_the_pinned_address_only() {
    run(async {
        let (port, h) = serve(b"HTTP/1.1 204 No Content\r\n\r\n".to_vec()).await;
        // The name resolves to a table address; the pin holds 127.0.0.1 and the connect uses it.
        let dns = Table::with("ollama.test", &[&["127.0.0.1"], &["169.254.169.254"]]);
        let p = OutboundPolicy::default()
            .pin(&format!("http://ollama.test:{port}"), true, &dns)
            .unwrap();
        assert_eq!(get_capped(&p, 10).await.unwrap().0, 204);
        assert_eq!(dns.lookups.load(Ordering::SeqCst), 1);
        h.abort();
    });
}

#[test]
fn the_own_port_is_refused_even_on_loopback() {
    run(async {
        let (port, h) = serve(b"HTTP/1.1 200 OK\r\n\r\n".to_vec()).await;
        let p = OutboundPolicy {
            own_port: Some(port),
            local_only: false,
            ..Default::default()
        };
        assert_eq!(
            p.pin(&format!("http://127.0.0.1:{port}"), false, &SystemResolver),
            Err(Refusal::OwnPort(port))
        );
        h.abort();
    });
}

#[test]
fn an_error_body_is_capped_at_300_characters() {
    let long = "é".repeat(1000);
    let c = cap_error_body(&long);
    assert_eq!(c.chars().count(), ERROR_BODY_CHARS + 1);
    assert_eq!(cap_error_body("short"), "short");
}

#[test]
fn the_origin_binds_scheme_host_and_port() {
    let o = |u: &str| parse(u).unwrap().origin();
    assert_eq!(
        o("https://API.Anthropic.com/v1"),
        "https://api.anthropic.com:443"
    );
    assert_ne!(o("https://a.example"), o("https://b.example"));
    assert_ne!(o("http://127.0.0.1:1"), o("http://127.0.0.1:2"));
    assert_eq!(o("http://[::1]:8080"), "http://[::1]:8080");
}

fn gated(ack: &[&str]) -> OutboundPolicy {
    OutboundPolicy {
        acknowledged: Some(ack.iter().map(|s| s.to_string()).collect()),
        ..Default::default()
    }
}

#[test]
fn an_unacknowledged_remote_host_is_refused_by_name_before_any_lookup() {
    let dns = Table::with("api.example.com", &[&["203.0.113.9"]]);
    let p = gated(&[]);
    for url in ["https://api.example.com", "https://203.0.113.9"] {
        assert!(
            matches!(p.pin(url, false, &dns), Err(Refusal::Unacknowledged(_))),
            "{url}"
        );
    }
    assert_eq!(dns.lookups.load(Ordering::SeqCst), 0);
}

#[test]
fn an_acknowledged_host_proceeds_and_a_new_host_needs_its_own_acknowledgement() {
    let dns = Table::with("api.example.com", &[&["203.0.113.9"]]);
    let dns2 = Table::with("other.example.com", &[&["203.0.113.10"]]);
    let p = gated(&["https://api.example.com:443"]);
    assert!(p.pin("https://api.example.com", false, &dns).is_ok());
    assert_eq!(dns.lookups.load(Ordering::SeqCst), 1);
    // Same name, other port: a different origin, so not acknowledged.
    assert!(p.check_url("https://api.example.com:8443", false).is_err());
    // A changed host is refused again, with no lookup.
    assert_eq!(
        p.pin("https://other.example.com", false, &dns2),
        Err(Refusal::Unacknowledged(
            "https://other.example.com:443".into()
        ))
    );
    assert_eq!(dns2.lookups.load(Ordering::SeqCst), 0);
}

#[test]
fn loopback_needs_no_acknowledgement() {
    let p = gated(&[]);
    for url in [
        "http://localhost:11434",
        "http://127.0.0.1:1234",
        "http://[::1]:8080",
    ] {
        assert!(p.check_url(url, false).is_ok(), "{url}");
    }
}
