// Copyright 2026 Colourlessglow
// Portions derived from Vercel Labs Portless 0.19.0 (Copyright 2025 Vercel Inc.),
// licensed under the Apache License, Version 2.0; modified for Localdev.

//! Bounded per-backend admission and reusable HTTP/1 upstream connections.
use bytes::Bytes;
use http_body_util::combinators::UnsyncBoxBody;
use hyper::client::conn::http1::SendRequest;
use hyper_util::rt::TokioIo;
use std::{
    io::ErrorKind,
    net::IpAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
pub type BoxError = Box<dyn std::error::Error + Send + Sync>;
pub type ProxyBody = UnsyncBoxBody<Bytes, BoxError>;
pub const MAX_REQUEST_SOCKETS: usize = 48;
pub const MAX_PENDING_DIALS: usize = 8;
pub const QUEUE_WAIT_TIMEOUT: Duration = Duration::from_secs(30);
pub const UPSTREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub const UPSTREAM_FIRST_BYTE_TIMEOUT: Duration = Duration::from_secs(120);
pub const REQUEST_BODY_IDLE_TIMEOUT: Duration = Duration::from_secs(15);
pub const UPSTREAM_BODY_IDLE_TIMEOUT: Duration = Duration::from_secs(120);

// A socket error alone cannot tell whether macOS denied local network access.
// The OS uses the route, so a private address range alone is not a reliable test.
pub fn local_network_hint(ip: IpAddr, kind: ErrorKind) -> Option<&'static str> {
    if cfg!(target_os = "macos")
        && !ip.to_canonical().is_loopback()
        && matches!(
            kind,
            ErrorKind::PermissionDenied
                | ErrorKind::HostUnreachable
                | ErrorKind::NetworkUnreachable
                | ErrorKind::NetworkDown
                | ErrorKind::TimedOut
        )
    {
        Some(
            "若目标在局域网，请检查「系统设置 → 隐私与安全 → 本地网络」中的 Localdev 权限后重试（macOS 15 及以上）。",
        )
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpstreamRejectReason {
    GatewayTimeout,
    RequestTimeout,
}
pub struct PooledConnection {
    sender: SendRequest<ProxyBody>,
    pub abort: tokio::task::AbortHandle,
}
impl std::ops::Deref for PooledConnection {
    type Target = SendRequest<ProxyBody>;
    fn deref(&self) -> &Self::Target {
        &self.sender
    }
}
impl std::ops::DerefMut for PooledConnection {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.sender
    }
}
impl Drop for PooledConnection {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

// Each active domain + SocketAddr owns its pool. Replacing a target never
// recycles the old connection into a different endpoint.
pub type UpstreamLease = OwnedSemaphorePermit;
pub struct UpstreamPool {
    target: std::net::SocketAddr,
    admission: Arc<Semaphore>,
    dials: Semaphore,
    idle: Mutex<Vec<PooledConnection>>,
}
impl UpstreamPool {
    pub fn new(target: std::net::SocketAddr) -> Self {
        Self {
            target,
            admission: Arc::new(Semaphore::new(MAX_REQUEST_SOCKETS)),
            dials: Semaphore::new(MAX_PENDING_DIALS),
            idle: Mutex::default(),
        }
    }
    pub async fn acquire(&self) -> Option<UpstreamLease> {
        tokio::time::timeout(QUEUE_WAIT_TIMEOUT, self.admission.clone().acquire_owned())
            .await
            .ok()?
            .ok()
    }
    pub fn recycle(&self, sender: PooledConnection) {
        let mut idle = self.idle.lock().unwrap();
        if !sender.is_closed() && idle.len() < MAX_REQUEST_SOCKETS {
            idle.push(sender)
        }
    }
    pub async fn connection(&self, fresh: bool) -> Result<(PooledConnection, bool), BoxError> {
        if !fresh {
            loop {
                let sender = self.idle.lock().unwrap().pop();
                let Some(mut sender) = sender else { break };
                if sender.ready().await.is_ok() {
                    return Ok((sender, true));
                }
            }
        }
        let _permit = self.dials.acquire().await?;
        let tcp = tokio::time::timeout(
            UPSTREAM_CONNECT_TIMEOUT,
            tokio::net::TcpStream::connect(self.target),
        )
        .await
        .map_err(std::io::Error::from)??;
        tcp.set_nodelay(true)?;
        let (sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(tcp)).await?;
        let task = tokio::spawn(async move {
            let _ = connection.with_upgrades().await;
        });
        Ok((
            PooledConnection {
                sender,
                abort: task.abort_handle(),
            },
            false,
        ))
    }
}
