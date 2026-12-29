//! HTTP/1.1 connection upgrade hooks.

use std::fmt;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// An I/O object that can be handed to an upgraded protocol handler.
pub trait UpgradedIo: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T> UpgradedIo for T where T: AsyncRead + AsyncWrite + Unpin + Send {}

/// The connection stream passed to an upgrade handler.
pub struct UpgradedStream {
    inner: Box<dyn UpgradedIo>,
    prefix: Vec<u8>,
    prefix_pos: usize,
}

impl fmt::Debug for UpgradedStream {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("UpgradedStream(..)")
    }
}

impl UpgradedStream {
    pub(crate) fn new(io: impl UpgradedIo + 'static, prefix: Vec<u8>) -> Self {
        Self {
            inner: Box::new(io),
            prefix,
            prefix_pos: 0,
        }
    }
}

impl AsyncRead for UpgradedStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.prefix_pos < self.prefix.len() {
            let remaining = &self.prefix[self.prefix_pos..];
            let take = remaining.len().min(buf.remaining());
            buf.put_slice(&remaining[..take]);
            self.prefix_pos += take;
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut *self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for UpgradedStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut *self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.inner).poll_shutdown(cx)
    }
}

type UpgradeFuture = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;
type UpgradeHandler = Box<dyn FnOnce(UpgradedStream) -> UpgradeFuture + Send + 'static>;

/// A handler that takes ownership of the connection after a `101` response.
pub struct Upgrade {
    handler: UpgradeHandler,
}

impl fmt::Debug for Upgrade {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Upgrade(..)")
    }
}

impl Upgrade {
    /// Build an upgrade handler that runs after the switching-protocols
    /// response has been written.
    pub fn new<F, Fut>(handler: F) -> Self
    where
        F: FnOnce(UpgradedStream) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        Self {
            handler: Box::new(move |stream| Box::pin(handler(stream))),
        }
    }

    pub(crate) fn run(self, stream: UpgradedStream) -> UpgradeFuture {
        (self.handler)(stream)
    }
}
