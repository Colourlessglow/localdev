use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use config::{Config, Route};
use rustls::{ClientConfig, RootCertStore, pki_types::CertificateDer};
use sha1::{Digest, Sha1};
use std::{net::SocketAddr, path::Path, sync::Arc};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_rustls::{TlsConnector, client::TlsStream};

// On macOS a concurrent child process launch can briefly keep a closed
// socket bound. Isolate tests that rebind ports or spawn lsof or a shell.
#[cfg(target_os = "macos")]
pub(super) static PORT_REBIND: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn rule(domain: &str, addr: SocketAddr) -> Route {
    Route {
        domain: domain.into(),
        ip: addr.ip(),
        port: addr.port(),
        enabled: true,
    }
}
#[test]
fn local_network_guidance_does_not_diagnose_loopback_or_refused_connections() {
    use std::io::ErrorKind;
    use upstream_pool::local_network_hint;
    for addr in ["127.0.0.1", "::1", "::ffff:127.0.0.1"] {
        assert!(local_network_hint(addr.parse().unwrap(), ErrorKind::PermissionDenied).is_none());
    }
    for addr in ["192.168.1.20", "fd00::20"] {
        let ip = addr.parse().unwrap();
        assert!(local_network_hint(ip, ErrorKind::ConnectionRefused).is_none());
        for kind in [
            ErrorKind::PermissionDenied,
            ErrorKind::HostUnreachable,
            ErrorKind::TimedOut,
        ] {
            assert_eq!(
                local_network_hint(ip, kind).is_some(),
                cfg!(target_os = "macos")
            );
        }
    }
}

#[test]
fn validation_and_storage() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = Config {
        routes: vec![rule(" Web.Localhost ", "127.0.0.1:5173".parse().unwrap())],
        ..Default::default()
    };
    cfg.normalize().unwrap();
    assert_eq!(cfg.routes[0].domain, "web.localhost");
    cfg.save(tmp.path()).unwrap();
    assert_eq!(Config::read(tmp.path()).unwrap(), cfg);
    cfg.routes.push(cfg.routes[0].clone());
    assert!(cfg.normalize().is_err());
    cfg.routes.pop();
    for bad in [
        "a.localhost\n1.2.3.4 x",
        "*.localhost",
        "localhost",
        "-a.local",
        "a.local:443",
        "1.2.3.4",
        "https://a.localhost",
    ] {
        cfg.routes[0].domain = bad.into();
        assert!(cfg.normalize().is_err());
    }
    for addr in [
        "127.0.0.1:443",
        "[::1]:443",
        "[::ffff:127.0.0.1]:443",
        "0.0.0.0:80",
        "127.0.0.1:0",
    ] {
        cfg.routes[0] = rule("web.localhost", addr.parse().unwrap());
        assert!(cfg.normalize().is_err());
    }
}
async fn backend(address: &str, tag: &'static str) -> SocketAddr {
    let listener = TcpListener::bind(address).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                loop {
                    let mut buf = Vec::new();
                    while !buf.ends_with(b"\r\n\r\n") {
                        let Ok(byte) = socket.read_u8().await else {
                            return;
                        };
                        buf.push(byte);
                    }
                    let request = String::from_utf8_lossy(&buf);
                    if request.contains("upgrade: websocket") {
                        let status = match request.split_whitespace().nth(1) {
                            Some("/page") => Some("200 OK"),
                            Some("/empty") => Some("204 No Content"),
                            Some("/denied") => Some("403 Forbidden"),
                            _ => None,
                        };
                        if let Some(status) = status {
                            socket
                                .write_all(
                                    format!("HTTP/1.1 {status}\r\nConnection: close\r\n\r\n")
                                        .as_bytes(),
                                )
                                .await
                                .unwrap();
                            return;
                        }
                        let key = request
                            .lines()
                            .find_map(|line| line.strip_prefix("sec-websocket-key: "))
                            .unwrap();
                        let accept = STANDARD.encode(Sha1::digest(format!(
                            "{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
                        )));
                        socket.write_all(format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n").as_bytes()).await.unwrap();
                        let (mut reader, mut writer) = socket.split();
                        let _ = tokio::io::copy(&mut reader, &mut writer).await;
                        return;
                    }
                    let body = format!("{tag} {request}");
                    let status = if request.starts_with("GET /redirect ") {
                        format!("302 Found\r\nLocation: http://{addr}/login?from=web#tab")
                    } else {
                        "200 OK".to_owned()
                    };
                    let response = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    if socket.write_all(response.as_bytes()).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    addr
}
async fn tls(
    dir: &Path,
    addr: SocketAddr,
    name: &'static str,
    scope: &str,
    h2: bool,
) -> std::io::Result<TlsStream<TcpStream>> {
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from(std::fs::read(certs::ca_path(
            dir, scope,
        ))?))
        .unwrap();
    let mut config = ClientConfig::builder_with_provider(certs::crypto_provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    if h2 {
        config.alpn_protocols = vec![b"h2".to_vec()]
    }
    TlsConnector::from(Arc::new(config))
        .connect(name.try_into().unwrap(), TcpStream::connect(addr).await?)
        .await
}
async fn get(dir: &Path, addr: SocketAddr, name: &'static str, host: &str) -> String {
    let s = tls(dir, addr, name, "localhost", false).await.unwrap();
    http1(
        s,
        &format!("GET /path?x=1 HTTP/1.1\r\nHost: {host}\r\nx-forwarded-proto: http"),
    )
    .await
}
async fn http1(
    mut s: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    request: &str,
) -> String {
    s.write_all(format!("{request}\r\nConnection: close\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut result = String::new();
    let _ = s.read_to_string(&mut result).await;
    result
}
#[tokio::test]
async fn changing_the_certificate_parent_replaces_only_affected_sites() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let name = "app.dev.example.com";
    let backend = "127.0.0.1:5173".parse().unwrap();
    let mut cfg = Config {
        routes: vec![rule(name, backend), rule("api.localhost", backend)],
        ..Default::default()
    };
    cfg.settings.custom_domains = true;
    cfg.settings.parent_domains.push("example.com".into());
    let router = proxy::Router::default();
    let before = router.prepare(dir, &cfg).unwrap();
    router.publish(before.clone());
    cfg.settings.parent_domains.push("dev.example.com".into());
    let after = router.prepare(dir, &cfg).unwrap();
    assert!(!Arc::ptr_eq(&before[name], &after[name]));
    assert!(Arc::ptr_eq(
        &before["api.localhost"],
        &after["api.localhost"]
    ));
    router.publish(after);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { router.serve(listener).await });
    assert!(tls(dir, addr, name, "dev.example.com", false).await.is_ok());
    assert!(tls(dir, addr, name, "example.com", false).await.is_err());
    server.abort();
}

#[tokio::test]
async fn custom_https_port_checks_and_forwards_both_protocols() {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let name = "web.localhost";
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let host = format!("{name}:{}", addr.port());
        let mut cfg = Config {
            routes: vec![rule(name, backend("127.0.0.1:0", "web").await)],
            ..Default::default()
        };
        let router = proxy::Router::default();
        let original = router.prepare(dir, &cfg).unwrap();
        router.publish(original.clone());
        assert!(Arc::ptr_eq(
            &original[name],
            &router.prepare(dir, &cfg).unwrap()[name]
        ));
        cfg.settings.https_port = addr.port();
        let updated = router.prepare(dir, &cfg).unwrap();
        assert!(!Arc::ptr_eq(&original[name], &updated[name]));
        router.publish(updated);
        let server = tokio::spawn(async move { router.serve(listener).await });
        let check_forwarding = |body: &str| {
            for header in [
                format!("host: {host}"),
                format!("x-forwarded-host: {host}"),
                format!("x-forwarded-port: {}", addr.port()),
                "x-forwarded-proto: https".to_owned(),
            ] {
                assert!(
                    body.lines().any(|line| line == header),
                    "{body} missing {header}"
                );
            }
        };
        let expected = format!("https://{host}/login?from=web#tab");
        let stream = tls(dir, addr, name, "localhost", false).await.unwrap();
        let h1 = http1(
            stream,
            &format!("GET /redirect HTTP/1.1\r\nHost: {host}\r\nx-forwarded-port: 80"),
        )
        .await;
        let (headers, body) = h1.split_once("\r\n\r\n").unwrap();
        assert!(headers.starts_with("HTTP/1.1 302"));
        assert!(headers.contains(&format!("location: {expected}")));
        check_forwarding(body);
        for wrong in [
            name.into(),
            format!("{name}:443"),
            format!("{host}\r\nHost: {host}"),
        ] {
            let response = get(dir, addr, name, &wrong).await;
            assert!(
                response.starts_with("HTTP/1.1 421") || response.starts_with("HTTP/1.1 400"),
                "{response}"
            );
        }
        let stream = tls(dir, addr, name, "localhost", true).await.unwrap();
        let (mut client, conn) = h2::client::handshake(stream).await.unwrap();
        let driver = tokio::spawn(conn);
        let request = hyper::Request::get(format!("https://{host}/redirect"))
            .body(())
            .unwrap();
        let (response, _) = client.send_request(request, true).unwrap();
        let response = response.await.unwrap();
        assert_eq!(response.status(), 302);
        assert_eq!(response.headers()["location"], expected);
        let mut body = response.into_body();
        let mut data = Vec::new();
        while let Some(chunk) = body.data().await {
            data.extend_from_slice(&chunk.unwrap());
        }
        check_forwarding(std::str::from_utf8(&data).unwrap());
        let wrong = hyper::Request::get(format!("https://{name}/"))
            .body(())
            .unwrap();
        assert_eq!(
            client
                .send_request(wrong, true)
                .unwrap()
                .0
                .await
                .unwrap()
                .status(),
            421
        );
        driver.abort();
        server.abort();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn http_redirect_stays_on_enabled_local_domains() {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = Config {
            routes: vec![rule("web.localhost", "127.0.0.1:5173".parse().unwrap())],
            ..Default::default()
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let host = format!("WEB.localhost:{}", addr.port());
        cfg.settings.http_redirect = true;
        cfg.settings.http_port = addr.port();
        let router = proxy::Router::default();
        let serve = router.clone();
        let server = tokio::spawn(async move { serve.serve_redirect(listener).await });
        let send = |request: String| async move {
            http1(TcpStream::connect(addr).await.unwrap(), &request).await
        };
        let valid = format!("POST /a%2Fb?x=1&y=%2F HTTP/1.1\r\nHost: {host}");
        for (port, expected) in [(443, "web.localhost"), (8443, "web.localhost:8443")] {
            cfg.settings.https_port = port;
            router.publish(router.prepare(tmp.path(), &cfg).unwrap());
            let response = send(valid.clone()).await;
            assert!(response.starts_with("HTTP/1.1 307"), "{response}");
            assert!(response.contains("cache-control: no-store"));
            assert!(
                response.contains(&format!("location: https://{expected}/a%2Fb?x=1&y=%2F\r\n"))
            );
        }
        for invalid in [
            "GET / HTTP/1.1".into(),
            "GET / HTTP/1.1\r\nHost: web.localhost".into(),
            "GET / HTTP/1.1\r\nHost: web.localhost:80".into(),
            format!("GET / HTTP/1.1\r\nHost: unknown.localhost:{}", addr.port()),
            format!("GET / HTTP/1.1\r\nHost: user@{host}"),
            format!("GET / HTTP/1.1\r\nHost: {host}\r\nHost: {host}"),
            format!(
                "GET http://other.localhost:{}/ HTTP/1.1\r\nHost: {host}",
                addr.port()
            ),
            format!("GET https://{host}/ HTTP/1.1\r\nHost: {host}"),
            format!("CONNECT {host} HTTP/1.1\r\nHost: {host}"),
            format!("OPTIONS * HTTP/1.1\r\nHost: {host}"),
            format!("UNKNOWN / HTTP/1.1\r\nHost: {host}"),
        ] {
            let response = send(invalid.clone()).await;
            assert!(
                response.starts_with("HTTP/1.1 4"),
                "{invalid} gave {response}"
            );
            assert!(!response.contains("location:"));
        }
        cfg.routes[0].enabled = false;
        router.publish(router.prepare(tmp.path(), &cfg).unwrap());
        assert!(send(valid).await.starts_with("HTTP/1.1 421"));
        server.abort();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn http2_websocket_requires_an_http1_upgrade() {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = Config {
            routes: vec![rule("ws.localhost", backend("127.0.0.1:0", "ws").await)],
            ..Default::default()
        };
        let router = proxy::Router::default();
        router.publish(router.prepare(tmp.path(), &cfg).unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { router.serve(listener).await });
        let stream = tls(tmp.path(), addr, "ws.localhost", "localhost", true)
            .await
            .unwrap();
        let (mut client, conn) = h2::client::handshake(stream).await.unwrap();
        let driver = tokio::spawn(conn);
        while !client.is_extended_connect_protocol_enabled() {
            tokio::task::yield_now().await;
        }
        for (path, expected) in [
            ("page", 502),
            ("empty", 502),
            ("denied", 403),
            ("socket", 200),
        ] {
            let mut request = hyper::Request::builder()
                .method("CONNECT")
                .uri(format!("https://ws.localhost/{path}"))
                .body(())
                .unwrap();
            request
                .extensions_mut()
                .insert(h2::ext::Protocol::from_static("websocket"));
            let (response, mut upload) = client.send_request(request, false).unwrap();
            let response = response.await.unwrap();
            assert_eq!(response.status().as_u16(), expected, "{path}");
            if expected == 200 {
                assert!(!response.headers().contains_key("sec-websocket-accept"));
                upload
                    .send_data(bytes::Bytes::from_static(b"ping"), false)
                    .unwrap();
                assert_eq!(response.into_body().data().await.unwrap().unwrap(), "ping");
            }
        }
        driver.abort();
        server.abort();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn https_end_to_end() {
    tokio::time::timeout(std::time::Duration::from_secs(10), exercise_proxy())
        .await
        .unwrap();
}

async fn exercise_proxy() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let a = backend("127.0.0.1:0", "alpha").await;
    let b = backend(&format!("[::1]:{}", a.port()), "beta").await;
    let mut cfg = Config {
        routes: vec![
            rule("web.localhost", a),
            rule("api.dev.localhost", b),
            rule("custom.local", b),
        ],
        ..Default::default()
    };
    let router = proxy::Router::default();
    router.publish(router.prepare(dir, &cfg).unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = router.clone();
    let task = tokio::spawn(async move { server.serve(listener).await });
    for _ in 0..2 {
        let response = get(dir, addr, "web.localhost", "web.localhost").await;
        assert!(response.contains("alpha GET /path?x=1"), "{response}");
        assert!(response.contains("x-forwarded-proto: https"));
        assert!(
            get(dir, addr, "api.dev.localhost", "api.dev.localhost")
                .await
                .contains("beta GET")
        );
    }
    assert!(
        get(dir, addr, "web.localhost", "api.dev.localhost")
            .await
            .starts_with("HTTP/1.1 421")
    );
    assert!(
        tls(dir, addr, "bad.localhost", "localhost", false)
            .await
            .is_err()
    );
    assert!(
        tls(dir, addr, "custom.local", "localhost", true)
            .await
            .is_err()
    );
    assert!(
        tls(dir, addr, "web.localhost", "local", true)
            .await
            .is_err()
    );
    let h2stream = tls(dir, addr, "custom.local", "local", true).await.unwrap();
    let (mut client, conn) = h2::client::handshake(h2stream).await.unwrap();
    tokio::spawn(conn);
    let (response, _) = client
        .send_request(
            hyper::Request::get("https://custom.local/test")
                .body(())
                .unwrap(),
            true,
        )
        .unwrap();
    let mut body = response.await.unwrap().into_body();
    assert!(
        body.data()
            .await
            .unwrap()
            .unwrap()
            .starts_with(b"beta GET /test")
    );
    cfg.routes[0].ip = b.ip();
    router.publish(router.prepare(dir, &cfg).unwrap());
    assert!(
        get(dir, addr, "web.localhost", "web.localhost")
            .await
            .contains("beta GET")
    );
    let mut ws = tls(dir, addr, "web.localhost", "localhost", false)
        .await
        .unwrap();
    ws.write_all(b"GET / HTTP/1.1\r\nHost: web.localhost\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").await.unwrap();
    let mut out = Vec::new();
    while !out.ends_with(b"\r\n\r\n") {
        out.push(ws.read_u8().await.unwrap())
    }
    assert!(out.starts_with(b"HTTP/1.1 101"));
    ws.write_all(b"ping").await.unwrap();
    let mut echoed = [0; 4];
    ws.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"ping");
    cfg.routes[0].enabled = false;
    router.publish(router.prepare(dir, &cfg).unwrap());
    assert!(ws.read_u8().await.is_err());
    assert!(
        tls(dir, addr, "web.localhost", "localhost", false)
            .await
            .is_err()
    );
    task.abort();
}
