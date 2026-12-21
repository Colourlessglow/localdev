// Copyright 2026 Colourlessglow
// Portions derived from Vercel Labs Portless 0.19.0 (Copyright 2025 Vercel Inc.),
// licensed under the Apache License, Version 2.0; modified for Localdev.

//! Streaming HTTP/1 and HTTP/2 reverse proxy with WebSocket bridging.
use anyhow::{Context, Result};
use base64::{Engine, engine::general_purpose::STANDARD};
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{
    HeaderMap, Method, Request, Response, StatusCode,
    body::{Body, Frame, Incoming, SizeHint},
    header::HeaderValue,
    http::uri::Scheme,
};
use hyper_util::rt::TokioIo;
use sha1::{Digest, Sha1};
use std::{
    convert::Infallible,
    net::SocketAddr,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context as TaskContext, Poll, Waker},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpListener,
    sync::{Notify, watch},
    time::Instant,
};
fn full(data: impl Into<Bytes>) -> ProxyBody {
    Full::new(data.into())
        .map_err(|e: Infallible| match e {})
        .boxed_unsync()
}
fn plain(status: u16, text: impl Into<Bytes>) -> Response<ProxyBody> {
    Response::builder()
        .status(status)
        .header("content-type", "text/plain; charset=utf-8")
        .body(full(text))
        .unwrap()
}
fn header<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
}
// HTTP/1 requires one Host. HTTP/2 may use :authority alone. If both
// representations exist, they must identify the same domain and listener.
fn request_domain<B>(request: &Request<B>, scheme: Scheme, port: u16) -> Option<&str> {
    fn domain(raw: &str, default: u16, port: u16) -> Option<&str> {
        let (name, actual) = match raw.split_once(':') {
            Some((name, digits)) if digits.bytes().all(|b| b.is_ascii_digit()) => {
                (name, digits.parse::<u16>().ok()?)
            }
            Some(_) => return None,
            None => (raw, default),
        };
        // The caller also requires this to match a configured, normalized domain.
        (actual == port && !name.is_empty() && !name.contains('@')).then_some(name)
    }
    if request.uri().scheme().is_some_and(|s| s != &scheme) {
        return None;
    }
    let default = if scheme == Scheme::HTTPS { 443 } else { 80 };
    let mut hosts = request.headers().get_all("host").into_iter();
    let authority = request.uri().authority();
    let host = match hosts.next() {
        Some(h) => h.to_str().ok()?,
        None if request.version() == hyper::Version::HTTP_2 => authority?.as_str(),
        None => return None,
    };
    let name = domain(host, default, port)?;
    if hosts.next().is_some() {
        return None;
    }
    if let Some(auth) = authority
        && !domain(auth.as_str(), default, port)?.eq_ignore_ascii_case(name)
    {
        return None;
    }
    Some(name)
}
fn https_location(route: &Route, https_port: u16, location: &str) -> Option<HeaderValue> {
    let (scheme, rest) = location.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") {
        return None;
    }
    // Parse only the authority so encoded paths, queries and fragments survive verbatim.
    let (raw, suffix) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    if raw.contains('@') {
        return None;
    }
    let parsed = raw.parse::<hyper::http::uri::Authority>().ok()?;
    let host = parsed.host();
    let port = if raw == host { 80 } else { parsed.port_u16()? };
    let matches = if host.eq_ignore_ascii_case(&route.domain) {
        port == 80 || port == route.port || port == https_port
    } else {
        let ip = match host.strip_prefix('[') {
            Some(v6) => std::net::IpAddr::V6(v6.strip_suffix(']')?.parse().ok()?),
            None => std::net::IpAddr::V4(host.parse().ok()?),
        };
        ip == route.ip && port == route.port
    };
    if !matches {
        return None;
    }
    format!("https://{}{suffix}", authority(&route.domain, https_port))
        .parse()
        .ok()
}
fn strip_hop_by_hop(headers: &mut HeaderMap) {
    let names = header(headers, "connection")
        .split(',')
        .map(|n| n.trim().to_lowercase())
        .collect::<Vec<_>>();
    for name in names {
        if !matches!(name.as_str(), "content-length" | "host") {
            headers.remove(name);
        }
    }
    for name in [
        "connection",
        "keep-alive",
        "proxy-connection",
        "trailer",
        "upgrade",
        "transfer-encoding",
    ] {
        headers.remove(name);
    }
}
trait TunnelIo: AsyncRead + AsyncWrite {}
impl<T: AsyncRead + AsyncWrite> TunnelIo for T {}
enum ClientUpgrade {
    Hyper(hyper::upgrade::OnUpgrade),
    H2(tokio::sync::oneshot::Receiver<crate::h2_server::H2Stream>),
}
impl ClientUpgrade {
    async fn resolve(self) -> Result<Box<dyn TunnelIo + Unpin + Send>, BoxError> {
        match self {
            Self::Hyper(upgrade) => Ok(Box::new(TokioIo::new(upgrade.await?))),
            Self::H2(upgrade) => Ok(Box::new(upgrade.await?)),
        }
    }
}
async fn wait_for_shutdown(shutdown: &mut watch::Receiver<bool>) {
    while !*shutdown.borrow_and_update() {
        if shutdown.changed().await.is_err() {
            break;
        }
    }
}

use crate::{
    certs,
    config::{Config, Route, authority},
    upstream_pool::*,
};
use std::{collections::HashMap, path::Path, sync::RwLock};
use tokio::task::JoinSet;

pub type Sites = HashMap<String, Arc<Site>>;
pub struct Site {
    route: Route,
    https_port: u16,
    scope: String,
    tls: Arc<rustls::ServerConfig>,
    pool: Arc<UpstreamPool>,
    shutdown: watch::Sender<bool>,
}
#[derive(Default, Clone)]
pub struct Router(Arc<RwLock<Sites>>);
impl Router {
    pub fn prepare(&self, dir: &Path, cfg: &Config) -> Result<Sites> {
        // Check the entire active set before generating certificates or reusing live sites.
        if let Some(r) = cfg
            .routes
            .iter()
            .find(|r| r.enabled && !cfg.settings.allows(&r.domain))
        {
            anyhow::bail!(
                "域名 {} 不在可用范围内。请在「设置 → 域名与证书」中开启「允许自定义父域名」，添加对应的父域名并保存",
                r.domain
            );
        }
        let previous = self.0.read().unwrap().clone();
        let mut sites = Sites::new();
        for r in cfg.routes.iter().filter(|r| r.enabled) {
            let scope = cfg.settings.scope(&r.domain);
            let https_port = cfg.settings.https_port;
            let site = match previous.get(&r.domain) {
                Some(site)
                    if site.route == *r && site.https_port == https_port && site.scope == scope =>
                {
                    site.clone()
                }
                _ => Arc::new(Site {
                    route: r.clone(),
                    https_port,
                    scope: scope.to_owned(),
                    tls: certs::server(dir, r, scope)?,
                    pool: Arc::new(UpstreamPool::new(r.target())),
                    shutdown: watch::channel(false).0,
                }),
            };
            sites.insert(r.domain.clone(), site);
        }
        Ok(sites)
    }
    pub fn publish(&self, sites: Sites) {
        let mut active = self.0.write().unwrap();
        for (name, site) in active.iter() {
            if !sites.get(name).is_some_and(|new| Arc::ptr_eq(site, new)) {
                site.shutdown.send_replace(true);
            }
        }
        *active = sites;
    }
    pub async fn serve(&self, listener: TcpListener) {
        self.serve_listener(listener, false).await;
    }
    pub async fn serve_redirect(&self, listener: TcpListener) {
        self.serve_listener(listener, true).await;
    }
    async fn serve_listener(&self, listener: TcpListener, redirect: bool) {
        let mut tasks = JoinSet::new();
        loop {
            let incoming = tokio::select! {
                _ = tasks.join_next(), if !tasks.is_empty() => continue,
                incoming = listener.accept() => incoming,
            };
            let Ok((stream, peer)) = incoming else {
                tokio::time::sleep(Duration::from_millis(250)).await;
                continue;
            };
            let Ok(local) = stream.local_addr() else {
                continue;
            };
            if !peer.ip().is_loopback() || !local.ip().is_loopback() || tasks.len() >= 512 {
                continue;
            }
            let router = self.clone();
            tasks.spawn(async move {
                if redirect {
                    let service = hyper::service::service_fn(move |req: Request<Incoming>| {
                        std::future::ready(Ok::<_, Infallible>(router.redirect(&req, local.port())))
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .keep_alive(false)
                        .header_read_timeout(Duration::from_secs(15))
                        .timer(hyper_util::rt::TokioTimer::new())
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                } else {
                    router.connection(stream, peer).await;
                }
            });
        }
    }
    fn redirect<B>(&self, request: &Request<B>, port: u16) -> Response<ProxyBody> {
        if !matches!(
            *request.method(),
            Method::GET
                | Method::HEAD
                | Method::POST
                | Method::PUT
                | Method::PATCH
                | Method::DELETE
                | Method::OPTIONS
        ) || request.headers().contains_key("x-localdev-hop")
        {
            return plain(405, "Redirect disabled for this request");
        }
        let Some(domain) = request_domain(request, Scheme::HTTP, port) else {
            return plain(421, "Misdirected Request");
        };
        let Some(path) = request
            .uri()
            .path_and_query()
            .filter(|p| p.as_str().starts_with('/'))
        else {
            return plain(400, "Invalid request target");
        };
        let sites = self.0.read().unwrap();
        let Some(site) = sites.get(&domain.to_ascii_lowercase()) else {
            return plain(421, "Misdirected Request");
        };
        let target = authority(&site.route.domain, site.https_port);
        Response::builder()
            .status(StatusCode::TEMPORARY_REDIRECT)
            .header("location", format!("https://{target}{path}"))
            .header("cache-control", "no-store")
            .body(full(Bytes::new()))
            .unwrap_or_else(|_| plain(400, "Invalid request target"))
    }
    async fn connection(&self, stream: tokio::net::TcpStream, peer: SocketAddr) {
        let _ = stream.set_nodelay(true);
        let handshake = async {
            let hello = tokio_rustls::LazyConfigAcceptor::new(Default::default(), stream).await?;
            let name = hello
                .client_hello()
                .server_name()
                .context("缺少 SNI")?
                .to_ascii_lowercase();
            let site = self
                .0
                .read()
                .unwrap()
                .get(&name)
                .cloned()
                .context("未配置该域名")?;
            let stream = hello.into_stream(site.tls.clone()).await?;
            Ok::<_, anyhow::Error>((site, stream))
        };
        let Ok(Ok((site, stream))) = tokio::time::timeout(Duration::from_secs(10), handshake).await
        else {
            return;
        };
        let mut stop = site.shutdown.subscribe();
        if *stop.borrow() {
            return;
        }
        if stream.get_ref().1.alpn_protocol() == Some(b"h2") {
            let _ =
                crate::h2_server::serve(stream, move |req| site.clone().handle(req, peer), stop)
                    .await;
        } else {
            let service = hyper::service::service_fn(move |req: Request<Incoming>| {
                let site = site.clone();
                async move {
                    let req = req.map(|body| body.map_err(Into::into).boxed_unsync());
                    Ok::<_, Infallible>(site.handle(req, peer).await)
                }
            });
            let mut builder = hyper::server::conn::http1::Builder::new();
            builder
                .header_read_timeout(Duration::from_secs(15))
                .timer(hyper_util::rt::TokioTimer::new());
            let conn = builder
                .serve_connection(TokioIo::new(stream), service)
                .with_upgrades();
            tokio::pin!(conn);
            tokio::select! {
                _=&mut conn=>{},
                _=wait_for_shutdown(&mut stop)=>{
                    conn.as_mut().graceful_shutdown();
                    let _=tokio::time::timeout(Duration::from_secs(5),&mut conn).await;
                }
            }
        }
    }
}

impl Site {
    async fn handle(
        self: Arc<Self>,
        mut request: Request<ProxyBody>,
        peer: SocketAddr,
    ) -> Response<ProxyBody> {
        let h2_ws = request.method() == Method::CONNECT
            && request
                .extensions()
                .get::<hyper::ext::Protocol>()
                .is_some_and(|p| p.as_str() == "websocket");
        let websocket =
            h2_ws || header(request.headers(), "upgrade").eq_ignore_ascii_case("websocket");
        if *self.shutdown.borrow()
            || !request_domain(&request, Scheme::HTTPS, self.https_port)
                .is_some_and(|name| name.eq_ignore_ascii_case(&self.route.domain))
        {
            return plain(421, "Misdirected Request");
        }
        if request.method() == Method::CONNECT && !h2_ws {
            return plain(405, "CONNECT disabled");
        }
        if request.headers().contains_key("x-localdev-hop") {
            return plain(508, "Proxy loop");
        }
        let lease = if websocket {
            None
        } else {
            let Some(lease) = self.pool.acquire().await else {
                return plain(503, "Too many requests");
            };
            Some(lease)
        };
        let incoming_upgrade = if websocket {
            if let Some(upgrade) = request
                .extensions_mut()
                .remove::<crate::h2_server::H2Upgrade>()
            {
                upgrade.take().map(ClientUpgrade::H2)
            } else {
                Some(ClientUpgrade::Hyper(hyper::upgrade::on(&mut request)))
            }
        } else {
            None
        };
        let original_method = request.method().clone();
        let path = request
            .uri()
            .path_and_query()
            .map(|p| p.as_str())
            .unwrap_or("/")
            .to_string();
        let mut headers = request.headers().clone();
        let client_version = request.version();
        strip_hop_by_hop(&mut headers);
        headers.remove("forwarded");
        headers.remove("proxy-authorization");
        headers.insert("x-localdev-hop", HeaderValue::from_static("1"));
        headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        headers.insert("x-forwarded-port", HeaderValue::from(self.https_port));
        headers.insert("x-forwarded-for", peer.ip().to_string().parse().unwrap());
        let host = HeaderValue::from_str(&authority(&self.route.domain, self.https_port)).unwrap();
        headers.insert("host", host.clone());
        headers.insert("x-forwarded-host", host);
        if websocket {
            headers.insert("connection", HeaderValue::from_static("Upgrade"));
            headers.insert("upgrade", HeaderValue::from_static("websocket"));
        }
        let ws_key = if h2_ws {
            let key = STANDARD.encode(rand::random::<[u8; 16]>());
            headers.insert("sec-websocket-key", HeaderValue::from_str(&key).unwrap());
            headers
                .entry("sec-websocket-version")
                .or_insert(HeaderValue::from_static("13"));
            Some(key)
        } else {
            None
        };
        let bodyless = request.body().is_end_stream();
        let replayable = matches!(
            original_method,
            Method::GET | Method::HEAD | Method::OPTIONS
        ) && bodyless
            && !websocket;
        let progress = Arc::new(UploadProgress::new(bodyless || websocket));
        let body = if websocket {
            full(Bytes::new())
        } else {
            UploadBody {
                body: Box::pin(request.into_body()),
                progress: progress.clone(),
            }
            .boxed_unsync()
        };
        let mut body = Some(body);
        for attempt in 0..2 {
            let (mut sender, reused) = match self.pool.connection(websocket || attempt > 0).await {
                Ok(connection) => connection,
                Err(err) => {
                    if let Some(hint) = err
                        .downcast_ref::<std::io::Error>()
                        .and_then(|e| local_network_hint(self.route.ip, e.kind()))
                    {
                        return plain(502, format!("Localdev 无法连接后端。{hint}"));
                    }
                    return plain(502, "Localdev: HTTP backend unavailable");
                }
            };
            let mut upstream = Request::builder()
                .method(if h2_ws {
                    Method::GET
                } else {
                    original_method.clone()
                })
                .uri(&path)
                .version(hyper::Version::HTTP_11)
                .body(body.take().unwrap_or_else(|| full(Bytes::new())))
                .unwrap();
            *upstream.headers_mut() = headers.clone();
            progress.waiting(false, true);
            let send = sender.send_request(upstream);
            let mut response = tokio::select! {
                response=send=>match response {
                    Ok(r)=>r,
                    Err(e) if attempt==0 && reused && replayable && (e.is_closed() || e.is_canceled())=>continue,
                    Err(_)=>return plain(502,"Localdev: backend request failed"),
                },
                reason=progress.wait_for_timeout()=>return match reason{
                    UpstreamRejectReason::RequestTimeout=>plain(408,"Request timeout"),
                    UpstreamRejectReason::GatewayTimeout=>plain(504,"Gateway timeout"),
                }
            };
            if let Some(value) = https_location(
                &self.route,
                self.https_port,
                header(response.headers(), "location"),
            ) {
                response.headers_mut().insert("location", value);
            }
            // Any 2xx accepts an HTTP/2 CONNECT, but the HTTP/1 backend must switch protocols.
            if h2_ws && response.status().is_success() {
                return plain(
                    502,
                    "Bad Gateway: the target app did not upgrade to WebSocket.\n",
                );
            }
            if websocket && response.status() == StatusCode::SWITCHING_PROTOCOLS {
                if let Some(key) = &ws_key {
                    let expected = STANDARD.encode(Sha1::digest(format!(
                        "{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
                    )));
                    if header(response.headers(), "sec-websocket-accept") != expected {
                        return plain(
                            502,
                            "Bad Gateway: the target app sent an invalid response to the WebSocket handshake.\n",
                        );
                    }
                }
                let upstream_upgrade = hyper::upgrade::on(&mut response);
                let client_upgrade = incoming_upgrade.unwrap();
                let mut response = response.map(|_| full(Bytes::new()));
                if h2_ws {
                    *response.status_mut() = StatusCode::OK;
                    strip_hop_by_hop(response.headers_mut());
                    response.headers_mut().remove("sec-websocket-accept");
                }
                drop(lease);
                let mut shutdown = self.shutdown.subscribe();
                tokio::spawn(async move {
                    let _sender = sender;
                    if let (Ok(client), Ok(upstream)) =
                        tokio::join!(client_upgrade.resolve(), upstream_upgrade)
                    {
                        let mut client = client;
                        let mut upstream = TokioIo::new(upstream);
                        if h2_ws {
                            tokio::select! {
                                _ = tokio::io::copy_bidirectional(&mut client, &mut upstream) => {},
                                _ = wait_for_shutdown(&mut shutdown) => {},
                            }
                        } else {
                            // HTTP/1 Upgrade tears down both sockets on either EOF,
                            // matching the upstream socket `end` cleanup handler.
                            let (mut client_read, mut client_write) = tokio::io::split(client);
                            let (mut upstream_read, mut upstream_write) =
                                tokio::io::split(upstream);
                            tokio::select! {
                                _ = tokio::io::copy(&mut client_read, &mut upstream_write) => {},
                                _ = tokio::io::copy(&mut upstream_read, &mut client_write) => {},
                                _ = wait_for_shutdown(&mut shutdown) => {},
                            }
                        }
                    }
                });
                return response;
            }
            strip_hop_by_hop(response.headers_mut());
            if websocket && !h2_ws {
                response
                    .headers_mut()
                    .insert("connection", HeaderValue::from_static("close"));
            }
            let content_type = header(response.headers(), "content-type")
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let streaming = matches!(
                content_type.as_str(),
                "text/event-stream"
                    | "application/x-ndjson"
                    | "application/stream+json"
                    | "multipart/x-mixed-replace"
            );
            let (parts, body) = response.into_parts();
            let response_progress = ResponseProgress::new(
                if streaming {
                    drop(lease);
                    None
                } else {
                    lease
                },
                sender.abort.clone(),
            );
            if !streaming && !websocket {
                let monitor = response_progress.clone();
                tokio::spawn(async move {
                    monitor.watch().await;
                });
            } else {
                let monitor = response_progress.clone();
                let mut shutdown = self.shutdown.subscribe();
                tokio::spawn(async move {
                    loop {
                        let changed = monitor.changed.notified();
                        if monitor.activity.lock().unwrap().done {
                            return;
                        }
                        tokio::select! {
                            _ = changed => {},
                            _ = wait_for_shutdown(&mut shutdown) => {
                                let mut activity = monitor.activity.lock().unwrap();
                                activity.done = true;
                                activity.timed_out = true;
                                monitor.abort.abort();
                                if let Some(waker) = activity.waker.take() { waker.wake(); }
                                return;
                            }
                        }
                    }
                });
            }
            let response_body = ResponseBody {
                body: Box::pin(body),
                progress: response_progress,
                sender: Some(sender),
                pool: self.pool.clone(),
                complete: false,
                reusable: !websocket,
            };
            let mut response = Response::from_parts(parts, response_body.boxed_unsync());
            *response.version_mut() = client_version;
            return response;
        }
        plain(502, "Bad Gateway")
    }
}
struct UploadProgress {
    finished: AtomicBool,
    done: Notify,
    activity: Mutex<(Instant, bool)>,
}
impl UploadProgress {
    fn new(finished: bool) -> Self {
        Self {
            finished: AtomicBool::new(finished),
            done: Notify::new(),
            activity: Mutex::new((Instant::now(), false)),
        }
    }
    fn waiting(&self, client: bool, reset: bool) {
        let mut activity = self.activity.lock().unwrap();
        if activity.1 != client || reset {
            *activity = (Instant::now(), client);
            self.done.notify_waiters();
        }
    }
    fn finish(&self) {
        self.waiting(false, true);
        self.finished.store(true, Ordering::Release);
        self.done.notify_waiters();
    }
    async fn wait_for_timeout(&self) -> UpstreamRejectReason {
        loop {
            let notified = self.done.notified();
            let (last, client) = *self.activity.lock().unwrap();
            let finished = self.finished.load(Ordering::Acquire);
            let duration = if client && !finished {
                REQUEST_BODY_IDLE_TIMEOUT
            } else {
                UPSTREAM_FIRST_BYTE_TIMEOUT
            };
            if Instant::now() >= last + duration {
                return if client && !finished {
                    UpstreamRejectReason::RequestTimeout
                } else {
                    UpstreamRejectReason::GatewayTimeout
                };
            }
            tokio::select! { _ = notified => {}, _ = tokio::time::sleep_until(last + duration) => {} }
        }
    }
}
struct UploadBody {
    body: Pin<Box<ProxyBody>>,
    progress: Arc<UploadProgress>,
}
impl Body for UploadBody {
    type Data = Bytes;
    type Error = BoxError;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BoxError>>> {
        match self.body.as_mut().poll_frame(cx) {
            Poll::Ready(None) => {
                self.progress.finish();
                Poll::Ready(None)
            }
            Poll::Ready(Some(frame)) => {
                self.progress.waiting(false, true);
                if self.body.is_end_stream() {
                    self.progress.finish();
                }
                Poll::Ready(Some(frame))
            }
            Poll::Pending => {
                self.progress.waiting(true, false);
                Poll::Pending
            }
        }
    }
    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }
    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}
struct ResponseActivity {
    last: Instant,
    waiting_upstream: bool,
    done: bool,
    timed_out: bool,
    lease: Option<UpstreamLease>,
    waker: Option<Waker>,
}
struct ResponseProgress {
    activity: Mutex<ResponseActivity>,
    changed: Notify,
    abort: tokio::task::AbortHandle,
}
impl ResponseProgress {
    fn new(lease: Option<UpstreamLease>, abort: tokio::task::AbortHandle) -> Arc<Self> {
        Arc::new(Self {
            activity: Mutex::new(ResponseActivity {
                last: Instant::now(),
                waiting_upstream: true,
                done: false,
                timed_out: false,
                lease,
                waker: None,
            }),
            changed: Notify::new(),
            abort,
        })
    }
    fn poll_started(&self, waker: &Waker) -> bool {
        let mut activity = self.activity.lock().unwrap();
        activity.waker = Some(waker.clone());
        if !activity.waiting_upstream {
            activity.waiting_upstream = true;
            activity.last = Instant::now();
            self.changed.notify_waiters();
        }
        activity.timed_out
    }
    fn produced(&self) {
        let mut activity = self.activity.lock().unwrap();
        activity.waiting_upstream = false;
        activity.last = Instant::now();
        self.changed.notify_waiters();
    }
    fn finish(&self) {
        let mut activity = self.activity.lock().unwrap();
        activity.done = true;
        activity.lease.take();
        self.changed.notify_waiters();
    }
    fn timed_out(&self) -> bool {
        self.activity.lock().unwrap().timed_out
    }
    async fn watch(self: Arc<Self>) {
        loop {
            let changed = self.changed.notified();
            let deadline = {
                let mut activity = self.activity.lock().unwrap();
                if activity.done {
                    return;
                }
                let delay = if activity.waiting_upstream {
                    UPSTREAM_BODY_IDLE_TIMEOUT
                } else {
                    Duration::from_secs(30)
                };
                let deadline = activity.last + delay;
                if Instant::now() >= deadline {
                    activity.timed_out = true;
                    activity.done = true;
                    activity.lease.take();
                    self.abort.abort();
                    if let Some(waker) = activity.waker.take() {
                        waker.wake();
                    }
                    return;
                }
                deadline
            };
            tokio::select! { _=changed=>{}, _=tokio::time::sleep_until(deadline)=>{} }
        }
    }
}
struct ResponseBody {
    body: Pin<Box<Incoming>>,
    progress: Arc<ResponseProgress>,
    sender: Option<PooledConnection>,
    pool: Arc<UpstreamPool>,
    complete: bool,
    reusable: bool,
}
impl Body for ResponseBody {
    type Data = Bytes;
    type Error = BoxError;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BoxError>>> {
        if self.progress.poll_started(cx.waker()) {
            return Poll::Ready(Some(Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "upstream response timed out",
            )
            .into())));
        }
        match self.body.as_mut().poll_frame(cx) {
            Poll::Ready(None) => {
                self.complete = true;
                self.progress.finish();
                Poll::Ready(None)
            }
            Poll::Ready(Some(frame)) => {
                self.progress.produced();
                self.complete = frame.is_ok() && self.body.is_end_stream();
                Poll::Ready(Some(frame.map_err(Into::into)))
            }
            Poll::Pending => Poll::Pending,
        }
    }
    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }
    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}
impl Drop for ResponseBody {
    fn drop(&mut self) {
        self.progress.finish();
        if self.reusable
            && (self.complete || self.body.is_end_stream())
            && !self.progress.timed_out()
            && let Some(sender) = self.sender.take()
        {
            self.pool.recycle(sender);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(ip: &str, port: u16) -> Route {
        Route {
            domain: "web.localhost".into(),
            ip: ip.parse().unwrap(),
            port,
            enabled: true,
        }
    }

    #[test]
    fn router_rejects_nonlocal_domains_without_an_enabled_matching_parent() {
        let tmp = tempfile::tempdir().unwrap();
        let router = Router::default();
        let upstream = route("127.0.0.1", 5173);
        let mut cfg = Config {
            routes: vec![upstream.clone(), upstream],
            ..Default::default()
        };
        // Deliberately skip Config::normalize to exercise the router's own check.
        for name in ["app.test", "app.example.com", "web.localhost.example.com"] {
            cfg.routes[1].domain = name.into();
            assert!(router.prepare(tmp.path(), &cfg).is_err(), "{name}");
        }
        assert!(tmp.path().read_dir().unwrap().next().is_none());
        cfg.routes[1].domain = "app.dev.example.com".into();
        cfg.settings.custom_domains = true;
        assert!(router.prepare(tmp.path(), &cfg).is_err());
        cfg.settings.parent_domains.push("dev.example.com".into());
        router.publish(router.prepare(tmp.path(), &cfg).unwrap());
        cfg.settings.custom_domains = false;
        assert!(router.prepare(tmp.path(), &cfg).is_err());
    }

    #[test]
    fn host_and_authority_allow_omitted_default_ports_only() {
        let http = Request::get("http://web.localhost:80/path")
            .header("host", "WEB.localhost")
            .body(())
            .unwrap();
        assert_eq!(
            request_domain(&http, Scheme::HTTP, 80),
            Some("WEB.localhost")
        );
        assert_eq!(request_domain(&http, Scheme::HTTP, 8888), None);
        let mut https = Request::get("https://web.localhost/")
            .version(hyper::Version::HTTP_2)
            .header("host", "web.localhost:443")
            .body(())
            .unwrap();
        assert_eq!(
            request_domain(&https, Scheme::HTTPS, 443),
            Some("web.localhost")
        );
        https
            .headers_mut()
            .insert("host", HeaderValue::from_static("other.localhost"));
        assert_eq!(request_domain(&https, Scheme::HTTPS, 443), None);
        assert_eq!(
            https_location(
                &route("127.0.0.1", 8080),
                8443,
                "http://web.localhost:8443/login"
            )
            .unwrap(),
            "https://web.localhost:8443/login"
        );
    }

    #[test]
    fn redirects_keep_https_and_the_original_suffix() {
        let v4 = route("192.168.1.20", 80);
        let v6 = route("2001:db8::1", 8080);
        for (site, location, suffix) in [
            (&v4, "http://192.168.1.20", ""),
            (&v4, "http://192.168.1.20:80?x=1#top", "?x=1#top"),
            (
                &v6,
                "HtTp://WEB.LocalHost:80/a%2Fb?x=@#frag",
                "/a%2Fb?x=@#frag",
            ),
            (&v6, "http://web.localhost#top", "#top"),
            (&v6, "http://web.localhost:8080/login", "/login"),
            (&v6, "http://[2001:DB8:0:0::1]:8080/a", "/a"),
            (&route("::1", 80), "http://[::1]/", "/"),
        ] {
            assert_eq!(
                https_location(site, 443, location).unwrap(),
                format!("https://web.localhost{suffix}"),
                "{location}"
            );
        }
    }

    #[test]
    fn redirects_leave_unrelated_or_ambiguous_locations_untouched() {
        let site = route("127.0.0.1", 8080);
        for location in [
            "/login",
            "//web.localhost/login",
            "https://127.0.0.1:8080/login",
            "http://web.localhost.example/",
            "http://user:pass@web.localhost/",
            "http://@127.0.0.1:8080/",
            "http://web.localhost@other.example/",
            "http://127.0.0.1/",
            "http://127.0.0.1:8081/",
            "http://127.0.0.2:8080/",
            "http://web.localhost:8081/",
            "http://web.localhost:invalid/",
        ] {
            assert_eq!(https_location(&site, 443, location), None, "{location}");
        }
    }
}
