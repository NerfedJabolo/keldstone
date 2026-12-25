//! Programmatic bind, serve, and graceful-shutdown handles.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;

use rustify_http::ServerConfig;
use tokio::net::{TcpListener, ToSocketAddrs};
use tokio::sync::watch;

use crate::App;

/// A bound application server that has not started accepting yet.
pub struct Server<S> {
    listener: TcpListener,
    app: App<S>,
    config: ServerConfig,
    shutdown: watch::Receiver<bool>,
    local_addr: SocketAddr,
}

/// A handle for readiness information and graceful shutdown.
pub struct ServerHandle {
    local_addr: SocketAddr,
    shutdown: watch::Sender<bool>,
}

impl<S> Server<S>
where
    S: Send + Sync + 'static,
{
    /// Bind a listener and prepare to serve an application.
    ///
    /// The returned handle exposes the bound address and can request graceful
    /// shutdown. The server does not accept until [`Server::serve`] is polled.
    pub async fn bind<A: ToSocketAddrs>(
        addr: A,
        app: App<S>,
        config: ServerConfig,
    ) -> io::Result<(Self, ServerHandle)> {
        let listener = TcpListener::bind(addr).await?;
        let local_addr = listener.local_addr()?;
        let (shutdown, receiver) = watch::channel(false);

        Ok((
            Self {
                listener,
                app,
                config,
                shutdown: receiver,
                local_addr,
            },
            ServerHandle {
                local_addr,
                shutdown,
            },
        ))
    }

    /// The bound address.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Serve until the handle requests shutdown, then drain in-flight work.
    pub async fn serve(self) -> io::Result<()> {
        rustify_http::serve(
            self.listener,
            Arc::new(self.app),
            self.config,
            self.shutdown,
        )
        .await
    }
}

impl ServerHandle {
    /// The bound address.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Request graceful shutdown.
    ///
    /// `Server::serve` resolves after in-flight responses finish or the
    /// engine's shutdown grace period expires.
    pub fn shutdown(&self) {
        let _ = self.shutdown.send(true);
    }
}
