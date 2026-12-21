// Copyright 2026 Colourlessglow
// Portions derived from Vercel Labs Portless 0.19.0 (Copyright 2025 Vercel Inc.),
// licensed under the Apache License, Version 2.0; modified for Localdev.

//! HTTP/2 transport with independently cancellable response streams.
//!
//! Owning `SendStream` lets a stalled stream send RST_STREAM even while its
//! peer advertises a zero receive window. DATA frames remain flow controlled;
//! resetting one stream never shuts down the connection or its other streams.
use crate::upstream_pool::{BoxError, ProxyBody};
use bytes::{Buf, Bytes};
use h2::{Reason, RecvStream, SendStream, server::SendResponse};
use http_body_util::{BodyExt, Empty};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Body, Frame, SizeHint},
};
use std::{
    convert::Infallible,
    future::{Future, poll_fn},
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, ready},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::{oneshot, watch},
    task::JoinSet,
    time::{Instant, timeout},
};

const RESPONSE_WINDOW_TIMEOUT: Duration = Duration::from_secs(30);
const SEND_CHUNK_SIZE: usize = 64 * 1024;

/// Extended CONNECT upgrade, fulfilled only after successful response headers.
#[derive(Clone)]
pub(crate) struct H2Upgrade(Arc<Mutex<Option<oneshot::Receiver<H2Stream>>>>);
impl H2Upgrade {
    pub(crate) fn take(&self) -> Option<oneshot::Receiver<H2Stream>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

/// A single extended CONNECT stream, with independent HTTP/2 flow control.
pub(crate) struct H2Stream {
    receive: RecvStream,
    send: SendStream<Bytes>,
    buffered: Bytes,
    read_closed: bool,
    write_closed: bool,
}
impl AsyncRead for H2Stream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        output: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if output.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        loop {
            if !self.buffered.is_empty() {
                let count = output.remaining().min(self.buffered.len());
                output.put_slice(&self.buffered[..count]);
                self.buffered.advance(count);
                self.receive
                    .flow_control()
                    .release_capacity(count)
                    .map_err(io::Error::other)?;
                return Poll::Ready(Ok(()));
            }
            if self.read_closed {
                return Poll::Ready(Ok(()));
            }
            match ready!(self.receive.poll_data(cx)) {
                Some(Ok(bytes)) => self.buffered = bytes,
                Some(Err(error)) => return Poll::Ready(Err(io::Error::other(error))),
                None => self.read_closed = true,
            }
        }
    }
}
impl AsyncWrite for H2Stream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.write_closed {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if bytes.is_empty() {
            return Poll::Ready(Ok(0));
        }
        self.send.reserve_capacity(bytes.len().min(SEND_CHUNK_SIZE));
        loop {
            let capacity = self.send.capacity();
            if capacity > 0 {
                let count = capacity.min(bytes.len()).min(SEND_CHUNK_SIZE);
                self.send
                    .send_data(Bytes::copy_from_slice(&bytes[..count]), false)
                    .map_err(io::Error::other)?;
                return Poll::Ready(Ok(count));
            }
            match ready!(self.send.poll_capacity(cx)) {
                Some(Ok(_)) => {}
                Some(Err(error)) => return Poll::Ready(Err(io::Error::other(error))),
                None => return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into())),
            }
        }
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        if !self.write_closed {
            self.send
                .send_data(Bytes::new(), true)
                .map_err(io::Error::other)?;
            self.write_closed = true;
        }
        Poll::Ready(Ok(()))
    }
}

struct ReceiveBody {
    receive: RecvStream,
    data_done: bool,
    done: bool,
    remaining: Option<u64>,
}
impl Body for ReceiveBody {
    type Data = Bytes;
    type Error = BoxError;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BoxError>>> {
        if self.done {
            return Poll::Ready(None);
        }
        if !self.data_done {
            match ready!(self.receive.poll_data(cx)) {
                Some(Ok(bytes)) => {
                    if let Err(error) = self.receive.flow_control().release_capacity(bytes.len()) {
                        self.done = true;
                        return Poll::Ready(Some(Err(error.into())));
                    }
                    if let Some(remaining) = &mut self.remaining {
                        *remaining = remaining.saturating_sub(bytes.len() as u64);
                    }
                    return Poll::Ready(Some(Ok(Frame::data(bytes))));
                }
                Some(Err(error)) => {
                    self.done = true;
                    return Poll::Ready(Some(Err(error.into())));
                }
                None => self.data_done = true,
            }
        }
        let trailers = ready!(self.receive.poll_trailers(cx));
        self.done = true;
        Poll::Ready(match trailers {
            Ok(Some(trailers)) => Some(Ok(Frame::trailers(trailers))),
            Ok(None) => None,
            Err(error) => Some(Err(error.into())),
        })
    }
    fn is_end_stream(&self) -> bool {
        self.done || self.receive.is_end_stream()
    }
    fn size_hint(&self) -> SizeHint {
        self.remaining
            .map_or_else(SizeHint::default, SizeHint::with_exact)
    }
}

/// Serve one already-selected HTTP/2 transport, preserving multiplexing on stalls.
pub(crate) async fn serve<I, F, Fut>(
    io: I,
    handler: F,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(), h2::Error>
where
    I: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    F: Fn(Request<ProxyBody>) -> Fut + Clone + Send + 'static,
    Fut: Future<Output = Response<ProxyBody>> + Send + 'static,
{
    let mut builder = h2::server::Builder::new();
    builder.enable_connect_protocol();
    if *shutdown.borrow() {
        return Ok(());
    }
    let mut connection = tokio::select! {
        result = timeout(Duration::from_secs(15), builder.handshake(io)) => result.map_err(|_| h2::Error::from(Reason::SETTINGS_TIMEOUT))??,
        _ = shutdown.changed() => return Ok(()),
    };
    let mut tasks = JoinSet::new();
    let mut closing = false;
    let mut deadline = Instant::now();
    loop {
        tokio::select! {
            accepted = connection.accept() => match accepted {
                Some(Ok((request, response))) => {
                    let handler = handler.clone();
                    let shutdown = shutdown.clone();
                    tasks.spawn(async move { respond(request, response, handler, shutdown).await; });
                },
                Some(Err(error)) if (closing || *shutdown.borrow()) && error.get_io().is_some_and(|error| matches!(error.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset | io::ErrorKind::UnexpectedEof)) => break,
                Some(Err(error)) => return Err(error),
                None => break,
            },
            _ = tasks.join_next(), if !tasks.is_empty() => {},
            _ = shutdown.changed(), if !closing => {
                if *shutdown.borrow() || shutdown.has_changed().is_err() {
                    connection.graceful_shutdown();
                    closing = true;
                    deadline = Instant::now() + Duration::from_secs(5);
                }
            },
            _ = tokio::time::sleep_until(deadline), if closing => break,
        }
    }
    tasks.abort_all();
    Ok(())
}

async fn respond<F, Fut>(
    request: Request<RecvStream>,
    mut response: SendResponse<Bytes>,
    handler: F,
    mut shutdown: watch::Receiver<bool>,
) where
    F: FnOnce(Request<ProxyBody>) -> Fut,
    Fut: Future<Output = Response<ProxyBody>>,
{
    let (mut parts, incoming) = request.into_parts();
    let head = parts.method == Method::HEAD;
    let websocket = parts.method == Method::CONNECT
        && parts
            .extensions
            .get::<h2::ext::Protocol>()
            .is_some_and(|p| p.as_str() == "websocket");
    if let Some(protocol) = parts.extensions.get::<h2::ext::Protocol>() {
        let protocol = hyper::ext::Protocol::from(protocol.as_str());
        parts.extensions.insert(protocol);
    }
    let mut websocket_receive = None;
    let mut upgrade_sender = None;
    let body = if websocket {
        let (sender, receiver) = oneshot::channel();
        parts
            .extensions
            .insert(H2Upgrade(Arc::new(Mutex::new(Some(receiver)))));
        websocket_receive = Some(incoming);
        upgrade_sender = Some(sender);
        Empty::<Bytes>::new()
            .map_err(|never: Infallible| match never {})
            .boxed_unsync()
    } else {
        let remaining = parts
            .headers
            .get(hyper::header::CONTENT_LENGTH)
            .and_then(|h| h.to_str().ok())
            .and_then(|h| h.parse().ok());
        ReceiveBody {
            receive: incoming,
            data_done: false,
            done: false,
            remaining,
        }
        .boxed_unsync()
    };
    let result = tokio::select! {
        result = handler(Request::from_parts(parts, body)) => result,
        _ = poll_fn(|cx| response.poll_reset(cx)) => return,
    };
    let upgraded = websocket
        && result.status() == StatusCode::OK
        && upgrade_sender.as_ref().is_some_and(|s| !s.is_closed());
    let (mut parts, body) = result.into_parts();
    let streaming = parts
        .headers
        .get(hyper::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            matches!(
                v.split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase()
                    .as_str(),
                "text/event-stream"
                    | "application/x-ndjson"
                    | "application/stream+json"
                    | "multipart/x-mixed-replace"
            )
        });
    for header in [
        "connection",
        "keep-alive",
        "proxy-connection",
        "transfer-encoding",
        "upgrade",
    ] {
        parts.headers.remove(header);
    }
    if upgraded {
        parts.headers.remove(hyper::header::CONTENT_LENGTH);
    }
    let no_body = !upgraded
        && (head
            || body.is_end_stream()
            || parts.status == StatusCode::NO_CONTENT
            || parts.status == StatusCode::NOT_MODIFIED);
    let Ok(mut send) = response.send_response(Response::from_parts(parts, ()), no_body) else {
        return;
    };
    if upgraded {
        let stream = H2Stream {
            receive: websocket_receive.unwrap(),
            send,
            buffered: Bytes::new(),
            read_closed: false,
            write_closed: false,
        };
        let _ = upgrade_sender.unwrap().send(stream);
        return;
    }
    if no_body {
        return;
    }
    let result = if streaming {
        if *shutdown.borrow() {
            Err(Reason::CANCEL)
        } else {
            tokio::select! {
                result = send_body(&mut send, body, false) => result,
                _ = async {
                    while !*shutdown.borrow_and_update() {
                        if shutdown.changed().await.is_err() { break; }
                    }
                } => Err(Reason::CANCEL),
            }
        }
    } else {
        send_body(&mut send, body, true).await
    };
    if let Err(reason) = result {
        send.send_reset(reason);
    }
}

async fn send_body(
    send: &mut SendStream<Bytes>,
    mut body: ProxyBody,
    window_timeout: bool,
) -> Result<(), Reason> {
    loop {
        let frame = tokio::select! {
            frame = body.frame() => frame,
            reset = poll_fn(|cx| send.poll_reset(cx)) => return Err(reset.unwrap_or(Reason::CANCEL)),
        };
        let Some(frame) = frame else {
            return send
                .send_data(Bytes::new(), true)
                .map_err(|_| Reason::CANCEL);
        };
        let frame = frame.map_err(|_| Reason::INTERNAL_ERROR)?;
        match frame.into_data() {
            Ok(bytes) => send_bytes(send, bytes, window_timeout).await?,
            Err(frame) => {
                if let Ok(trailers) = frame.into_trailers() {
                    return send.send_trailers(trailers).map_err(|_| Reason::CANCEL);
                }
            }
        }
    }
}

async fn send_bytes(
    send: &mut SendStream<Bytes>,
    mut bytes: Bytes,
    window_timeout: bool,
) -> Result<(), Reason> {
    while !bytes.is_empty() {
        send.reserve_capacity(bytes.len().min(SEND_CHUNK_SIZE));
        let available = poll_fn(|cx| {
            if send.capacity() > 0 {
                return Poll::Ready(Ok(send.capacity()));
            }
            loop {
                match ready!(send.poll_capacity(cx)) {
                    Some(Ok(capacity)) if capacity > 0 => return Poll::Ready(Ok(capacity)),
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None => return Poll::Ready(Err(Reason::CANCEL)),
                }
            }
        });
        let capacity = if window_timeout {
            timeout(RESPONSE_WINDOW_TIMEOUT, available)
                .await
                .map_err(|_| Reason::INTERNAL_ERROR)??
        } else {
            available.await?
        };
        let count = capacity.min(bytes.len()).min(SEND_CHUNK_SIZE);
        send.send_data(bytes.split_to(count), false)
            .map_err(|_| Reason::CANCEL)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::Full;
    use std::{
        collections::VecDeque,
        sync::atomic::{AtomicBool, Ordering},
    };
    use tokio::io::AsyncWriteExt;

    fn full(bytes: impl Into<Bytes>) -> ProxyBody {
        Full::new(bytes.into())
            .map_err(|never: Infallible| match never {})
            .boxed_unsync()
    }

    struct Frames {
        frames: VecDeque<Frame<Bytes>>,
        dropped: Arc<AtomicBool>,
    }
    impl Body for Frames {
        type Data = Bytes;
        type Error = BoxError;
        fn poll_frame(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, BoxError>>> {
            Poll::Ready(self.frames.pop_front().map(Ok))
        }
        fn is_end_stream(&self) -> bool {
            self.frames.is_empty()
        }
    }
    impl Drop for Frames {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::SeqCst);
        }
    }

    type Driver = tokio::task::JoinHandle<Result<(), h2::Error>>;
    async fn connect<F, Fut>(
        window: u32,
        handler: F,
    ) -> (
        h2::client::SendRequest<Bytes>,
        watch::Sender<bool>,
        Driver,
        Driver,
    )
    where
        F: Fn(Request<ProxyBody>) -> Fut + Clone + Send + 'static,
        Fut: Future<Output = Response<ProxyBody>> + Send + 'static,
    {
        let (client, server) = tokio::io::duplex(128 * 1024);
        let (stop, receive) = watch::channel(false);
        let server = tokio::spawn(serve(server, handler, receive));
        let (client, connection) = h2::client::Builder::new()
            .initial_window_size(window)
            .initial_connection_window_size(1024 * 1024)
            .handshake(client)
            .await
            .unwrap();
        let driver = tokio::spawn(connection);
        (client, stop, server, driver)
    }

    #[tokio::test(start_paused = true)]
    async fn zero_window_resets_at_thirty_seconds_and_keeps_sibling_streams() {
        let dropped = Arc::new(AtomicBool::new(false));
        let observed = dropped.clone();
        let (mut client, stop, server, driver) = connect(0, move |request| {
            let dropped = observed.clone();
            async move {
                if request.uri().path() == "/stall" {
                    Response::new(
                        Frames {
                            frames: [Frame::data(Bytes::from(vec![1; 80 * 1024]))].into(),
                            dropped,
                        }
                        .boxed_unsync(),
                    )
                } else {
                    Response::builder()
                        .status(204)
                        .body(full(Bytes::new()))
                        .unwrap()
                }
            }
        })
        .await;
        let (response, _) = client
            .send_request(
                Request::builder()
                    .uri("https://app.localhost/stall")
                    .body(())
                    .unwrap(),
                true,
            )
            .unwrap();
        let mut stalled = response.await.unwrap().into_body();
        tokio::time::advance(Duration::from_secs(29)).await;
        assert!(!dropped.load(Ordering::SeqCst));
        let (response, _) = client
            .send_request(
                Request::builder()
                    .uri("https://app.localhost/other")
                    .body(())
                    .unwrap(),
                true,
            )
            .unwrap();
        assert_eq!(response.await.unwrap().status(), StatusCode::NO_CONTENT);
        tokio::time::advance(Duration::from_secs(2)).await;
        let reset = timeout(Duration::from_secs(1), stalled.data())
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(reset.reason(), Some(Reason::INTERNAL_ERROR));
        assert!(dropped.load(Ordering::SeqCst));
        let (response, _) = client
            .send_request(
                Request::builder()
                    .uri("https://app.localhost/still-open")
                    .body(())
                    .unwrap(),
                true,
            )
            .unwrap();
        assert_eq!(response.await.unwrap().status(), StatusCode::NO_CONTENT);
        stop.send(true).unwrap();
        server.await.unwrap().unwrap();
        drop(client);
        driver.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn streaming_types_have_no_window_idle_deadline_and_close_immediately() {
        for content_type in [
            " Text/Event-Stream ; charset=utf-8",
            "application/x-ndjson",
            "application/stream+json",
            "multipart/x-mixed-replace; boundary=part",
        ] {
            let dropped = Arc::new(AtomicBool::new(false));
            let observed = dropped.clone();
            let (mut client, stop, server, driver) = connect(0, move |_| {
                let dropped = observed.clone();
                async move {
                    Response::builder()
                        .header("content-type", content_type)
                        .body(
                            Frames {
                                frames: [Frame::data(Bytes::from_static(b"event"))].into(),
                                dropped,
                            }
                            .boxed_unsync(),
                        )
                        .unwrap()
                }
            })
            .await;
            let (response, _) = client
                .send_request(
                    Request::builder()
                        .uri("https://app.localhost/events")
                        .body(())
                        .unwrap(),
                    true,
                )
                .unwrap();
            let mut body = response.await.unwrap().into_body();
            tokio::time::advance(Duration::from_secs(121)).await;
            tokio::task::yield_now().await;
            assert!(
                !dropped.load(Ordering::SeqCst),
                "{content_type} unexpectedly timed out"
            );
            stop.send(true).unwrap();
            let reset = timeout(Duration::from_millis(1), body.data())
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            assert_eq!(reset.reason(), Some(Reason::CANCEL));
            assert!(dropped.load(Ordering::SeqCst));
            server.await.unwrap().unwrap();
            drop(client);
            driver.abort();
        }
    }

    #[tokio::test]
    async fn upload_and_response_trailers_survive_and_head_has_no_data() {
        let (mut client, stop, server, driver) = connect(65535, |request| async move {
            let head = request.method() == Method::HEAD;
            let body = request.into_body().collect().await.unwrap();
            if !head {
                assert_eq!(body.trailers().unwrap()["checksum"], "upload");
            }
            let data = if head {
                Bytes::from_static(b"hidden")
            } else {
                body.to_bytes()
            };
            let mut trailers = hyper::HeaderMap::new();
            trailers.insert("checksum", "response".parse().unwrap());
            Response::builder()
                .header("content-length", data.len())
                .body(
                    Frames {
                        frames: [Frame::data(data), Frame::trailers(trailers)].into(),
                        dropped: Arc::new(AtomicBool::new(false)),
                    }
                    .boxed_unsync(),
                )
                .unwrap()
        })
        .await;
        let (response, mut upload) = client
            .send_request(
                Request::builder()
                    .method("POST")
                    .uri("https://app.localhost/")
                    .header("content-length", 7)
                    .body(())
                    .unwrap(),
                false,
            )
            .unwrap();
        upload
            .send_data(Bytes::from_static(b"request"), false)
            .unwrap();
        let mut trailers = hyper::HeaderMap::new();
        trailers.insert("checksum", "upload".parse().unwrap());
        upload.send_trailers(trailers).unwrap();
        let mut body = response.await.unwrap().into_body();
        let data = body.data().await.unwrap().unwrap();
        body.flow_control().release_capacity(data.len()).unwrap();
        assert_eq!(data, "request");
        assert!(body.data().await.is_none());
        assert_eq!(
            body.trailers().await.unwrap().unwrap()["checksum"],
            "response"
        );
        let (response, _) = client
            .send_request(
                Request::builder()
                    .method("HEAD")
                    .uri("https://app.localhost/")
                    .body(())
                    .unwrap(),
                true,
            )
            .unwrap();
        let response = response.await.unwrap();
        assert_eq!(response.headers()["content-length"], "6");
        assert!(response.into_body().data().await.is_none());
        stop.send(true).unwrap();
        server.await.unwrap().unwrap();
        drop(client);
        driver.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn extended_connect_exchanges_data_and_shutdown_closes_the_stream() {
        let (mut client, stop, server, driver) = connect(65535, |request| async move {
            assert_eq!(
                request
                    .extensions()
                    .get::<hyper::ext::Protocol>()
                    .unwrap()
                    .as_str(),
                "websocket"
            );
            let receiver = request
                .extensions()
                .get::<H2Upgrade>()
                .unwrap()
                .take()
                .unwrap();
            tokio::spawn(async move {
                let stream = receiver.await.unwrap();
                let (mut read, mut write) = tokio::io::split(stream);
                let _ = tokio::io::copy(&mut read, &mut write).await;
                let _ = write.shutdown().await;
            });
            Response::new(full(Bytes::new()))
        })
        .await;
        while !client.is_extended_connect_protocol_enabled() {
            tokio::task::yield_now().await;
        }
        let mut request = Request::builder()
            .method("CONNECT")
            .uri("https://app.localhost/socket")
            .body(())
            .unwrap();
        request
            .extensions_mut()
            .insert(h2::ext::Protocol::from_static("websocket"));
        let (response, mut upload) = client.send_request(request, false).unwrap();
        let response = response.await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let mut body = response.into_body();
        upload
            .send_data(Bytes::from_static(b"ping"), false)
            .unwrap();
        assert_eq!(body.data().await.unwrap().unwrap(), "ping");
        body.flow_control().release_capacity(4).unwrap();
        stop.send(true).unwrap();
        timeout(Duration::from_secs(6), server)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(body.data().await.is_none_or(|result| result.is_err()));
        driver.abort();
    }
}
