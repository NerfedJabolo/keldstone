//! Programmatic bind, serve, and graceful-shutdown handles.

#[cfg(feature = "systemd")]
use std::future::Future;
use std::io;
use std::net::SocketAddr;
#[cfg(all(feature = "uds", unix))]
use std::os::unix::fs::MetadataExt;
#[cfg(all(feature = "uds", unix))]
use std::os::unix::net::SocketAddr as UnixSocketAddr;
#[cfg(any(feature = "systemd", all(feature = "uds", unix)))]
use std::path::Path;
#[cfg(all(feature = "uds", unix))]
use std::path::PathBuf;
#[cfg(feature = "systemd")]
use std::pin::Pin;
use std::sync::Arc;

#[cfg(feature = "systemd")]
use keldstone_http::systemd::{ActivatedListener, ListenFd};
use keldstone_http::{ServerConfig, TransportConfig};
#[cfg(all(feature = "uds", unix))]
use tokio::net::UnixListener;
use tokio::net::{TcpListener, ToSocketAddrs};
use tokio::sync::watch;

use crate::App;

/// A bound application server that has not started accepting yet.
pub struct Server<S> {
    listener: TcpListener,
    app: App<S>,
    config: ServerConfig,
    transport: TransportConfig,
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
        Self::bind_transport(addr, app, config, TransportConfig::default()).await
    }

    /// Bind a listener and prepare to serve with an explicit transport.
    ///
    /// The default [`TransportConfig`] is plain HTTP/1.1. With the `tls`
    /// feature, a TLS transport serves HTTP/1.1 over TLS with `Scheme::Https`.
    /// The `http2` and `http3` features can add HTTP/2 and HTTP/3 on the same
    /// transport; HTTP/3 also binds UDP on the listener's port.
    pub async fn bind_transport<A: ToSocketAddrs>(
        addr: A,
        app: App<S>,
        config: ServerConfig,
        transport: TransportConfig,
    ) -> io::Result<(Self, ServerHandle)> {
        let listener = TcpListener::bind(addr).await?;
        Self::from_listener_transport(listener, app, config, transport)
    }

    /// Prepare a server for an already-bound TCP listener.
    ///
    /// This is the seam for listeners obtained outside `Server::bind`, such as
    /// systemd socket activation. The listener is not bound again and the
    /// server does not own any filesystem cleanup for it.
    pub fn from_listener(
        listener: TcpListener,
        app: App<S>,
        config: ServerConfig,
    ) -> io::Result<(Self, ServerHandle)> {
        Self::from_listener_transport(listener, app, config, TransportConfig::default())
    }

    /// Prepare a server for an already-bound TCP listener with an explicit
    /// transport.
    ///
    /// When HTTP/3 is enabled, the engine still binds its UDP endpoint on the
    /// listener's port.
    pub fn from_listener_transport(
        listener: TcpListener,
        app: App<S>,
        config: ServerConfig,
        transport: TransportConfig,
    ) -> io::Result<(Self, ServerHandle)> {
        let local_addr = listener.local_addr()?;
        let (shutdown, receiver) = watch::channel(false);

        Ok((
            Self {
                listener,
                app,
                config,
                transport,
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
    ///
    /// When HTTP/3 is enabled, the QUIC/UDP endpoint uses the same address
    /// and port.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Serve until the handle requests shutdown, then drain in-flight work.
    pub async fn serve(self) -> io::Result<()> {
        keldstone_http::serve_transport(
            self.listener,
            Arc::new(self.app),
            self.config,
            self.transport,
            self.shutdown,
        )
        .await
    }
}

impl ServerHandle {
    /// The bound address.
    ///
    /// This is the TCP address; HTTP/3 uses the same port over UDP.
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

/// Options for binding a Unix-domain server.
#[cfg(all(feature = "uds", unix))]
#[derive(Clone)]
pub struct UnixBindOptions {
    permissions: u32,
    cleanup: bool,
    transport: TransportConfig,
}

#[cfg(all(feature = "uds", unix))]
impl UnixBindOptions {
    /// Default options: mode `0660`, cleanup enabled, plain HTTP/1.1.
    pub fn new() -> Self {
        Self {
            permissions: keldstone_http::uds::DEFAULT_SOCKET_MODE,
            cleanup: true,
            transport: TransportConfig::default(),
        }
    }

    /// Set the socket file permission mode.
    ///
    /// Only the low nine permission bits are used. The mode is applied after
    /// binding, and the caller's umask is not applied. The default is `0660`.
    #[must_use]
    pub fn permissions(mut self, mode: u32) -> Self {
        self.permissions = mode & 0o777;
        self
    }

    /// Enable or disable removal of the socket path on drop and graceful
    /// shutdown.
    ///
    /// Cleanup is enabled by default and removes the path only when it still
    /// refers to the socket this server created. Disable it when another
    /// supervisor owns the path. Activated listeners never own filesystem
    /// cleanup.
    #[must_use]
    pub fn cleanup(mut self, cleanup: bool) -> Self {
        self.cleanup = cleanup;
        self
    }

    /// Use an explicit transport.
    ///
    /// Plain HTTP/1.1 is the default. TLS and HTTP/2 use the same stream engine
    /// when those features are enabled. HTTP/3 requires UDP and is rejected for
    /// Unix-domain listeners.
    #[must_use]
    pub fn transport(mut self, transport: TransportConfig) -> Self {
        self.transport = transport;
        self
    }
}

#[cfg(all(feature = "uds", unix))]
impl Default for UnixBindOptions {
    fn default() -> Self {
        Self::new()
    }
}

/// A bound Unix-domain application server that has not started accepting yet.
#[cfg(all(feature = "uds", unix))]
pub struct UnixServer<S> {
    listener: UnixListener,
    app: App<S>,
    config: ServerConfig,
    transport: TransportConfig,
    shutdown: watch::Receiver<bool>,
    local_addr: UnixSocketAddr,
    cleanup: Option<UnixSocketFile>,
}

/// A handle for Unix-domain readiness information and graceful shutdown.
#[cfg(all(feature = "uds", unix))]
pub struct UnixServerHandle {
    local_addr: UnixSocketAddr,
    shutdown: watch::Sender<bool>,
}

#[cfg(all(feature = "uds", unix))]
struct UnixSocketFile {
    path: PathBuf,
    device: u64,
    inode: u64,
}

#[cfg(all(feature = "uds", unix))]
impl UnixSocketFile {
    fn capture(path: &Path) -> io::Result<Self> {
        let metadata = std::fs::symlink_metadata(path)?;
        Ok(Self {
            path: path.to_path_buf(),
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }
}

#[cfg(all(feature = "uds", unix))]
impl Drop for UnixSocketFile {
    fn drop(&mut self) {
        let Ok(metadata) = std::fs::symlink_metadata(&self.path) else {
            return;
        };
        if metadata.dev() == self.device && metadata.ino() == self.inode {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(all(feature = "uds", unix))]
impl<S> UnixServer<S>
where
    S: Send + Sync + 'static,
{
    /// Bind a Unix-domain listener with the default options.
    ///
    /// The socket path must not already exist. The returned handle reports the
    /// bound Unix address and can request graceful shutdown. The socket file is
    /// removed on graceful shutdown or when the server is dropped while it
    /// still refers to the socket created here.
    pub async fn bind_uds(
        path: impl AsRef<Path>,
        app: App<S>,
        config: ServerConfig,
    ) -> io::Result<(Self, UnixServerHandle)> {
        Self::bind_uds_with(path, app, config, UnixBindOptions::default()).await
    }

    /// Bind a Unix-domain listener with explicit path permissions, cleanup,
    /// and transport options.
    pub async fn bind_uds_with(
        path: impl AsRef<Path>,
        app: App<S>,
        config: ServerConfig,
        options: UnixBindOptions,
    ) -> io::Result<(Self, UnixServerHandle)> {
        let path = path.as_ref().to_path_buf();
        keldstone_http::uds::validate_transport(&options.transport)?;
        let listener = keldstone_http::uds::bind_with_permissions(&path, options.permissions)?;
        let cleanup = if options.cleanup {
            match UnixSocketFile::capture(&path) {
                Ok(file) => Some(file),
                Err(error) => {
                    let _ = std::fs::remove_file(&path);
                    return Err(error);
                }
            }
        } else {
            None
        };
        let local_addr = match listener.local_addr() {
            Ok(local_addr) => UnixSocketAddr::from(local_addr),
            Err(error) => {
                drop(cleanup);
                return Err(error);
            }
        };
        let (shutdown, receiver) = watch::channel(false);

        Ok((
            Self {
                listener,
                app,
                config,
                transport: options.transport,
                shutdown: receiver,
                local_addr: local_addr.clone(),
                cleanup,
            },
            UnixServerHandle {
                local_addr,
                shutdown,
            },
        ))
    }

    /// The bound Unix address.
    pub fn local_addr(&self) -> &UnixSocketAddr {
        &self.local_addr
    }

    /// The bound filesystem path, when the address is pathname-based.
    pub fn path(&self) -> Option<&Path> {
        self.local_addr.as_pathname()
    }

    /// Serve until the handle requests shutdown, then drain in-flight work.
    pub async fn serve(self) -> io::Result<()> {
        let Self {
            listener,
            app,
            config,
            transport,
            shutdown,
            cleanup,
            local_addr: _,
        } = self;
        let result = keldstone_http::uds::serve_transport(
            listener,
            Arc::new(app),
            config,
            transport,
            shutdown,
        )
        .await;
        drop(cleanup);
        result
    }
}

#[cfg(all(feature = "uds", unix))]
impl UnixServerHandle {
    /// The bound Unix address.
    pub fn local_addr(&self) -> &UnixSocketAddr {
        &self.local_addr
    }

    /// The bound filesystem path, when the address is pathname-based.
    ///
    /// Socket-activated or abstract-namespace listeners report `None`.
    pub fn path(&self) -> Option<&Path> {
        self.local_addr.as_pathname()
    }

    /// Request graceful shutdown.
    ///
    /// `UnixServer::serve` resolves after in-flight responses finish or the
    /// engine's shutdown grace period expires.
    pub fn shutdown(&self) {
        let _ = self.shutdown.send(true);
    }
}

/// The address of a listener obtained from socket activation.
#[cfg(feature = "systemd")]
#[derive(Debug, Clone)]
pub enum SystemdAddress {
    /// A TCP listener address.
    Tcp(SocketAddr),
    /// A Unix-domain stream listener address.
    #[cfg(all(unix, feature = "uds"))]
    Unix(UnixSocketAddr),
}

#[cfg(feature = "systemd")]
impl SystemdAddress {
    /// The TCP address, if this is a TCP listener.
    pub fn tcp_addr(&self) -> Option<SocketAddr> {
        match self {
            Self::Tcp(addr) => Some(*addr),
            #[cfg(all(unix, feature = "uds"))]
            Self::Unix(_) => None,
        }
    }

    /// The filesystem path, if this is a pathname-addressed Unix listener.
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::Tcp(_) => None,
            #[cfg(all(unix, feature = "uds"))]
            Self::Unix(addr) => addr.as_pathname(),
        }
    }

    /// The Unix address, if this is a Unix-domain listener.
    #[cfg(unix)]
    pub fn unix_addr(&self) -> Option<&UnixSocketAddr> {
        match self {
            Self::Tcp(_) => None,
            Self::Unix(addr) => Some(addr),
        }
    }
}

/// A multi-listener server bound to descriptors passed by systemd.
#[cfg(feature = "systemd")]
pub struct SystemdServer<S> {
    listeners: Vec<ActivatedListener>,
    app: Arc<App<S>>,
    config: ServerConfig,
    transport: TransportConfig,
    shutdown: watch::Receiver<bool>,
}

/// A handle for socket-activated servers and graceful shutdown.
#[cfg(feature = "systemd")]
pub struct SystemdServerHandle {
    addresses: Vec<SystemdAddress>,
    shutdown: watch::Sender<bool>,
}

#[cfg(feature = "systemd")]
impl<S> SystemdServer<S>
where
    S: Send + Sync + 'static,
{
    /// Take every supported listener from `inherited` and prepare to serve.
    ///
    /// Returns `None` when the manager holds no descriptors. The app is
    /// consumed in either case; check [`ListenFd::is_empty`] before calling
    /// when a normal bind should be the fallback.
    pub async fn bind(
        app: App<S>,
        inherited: &mut ListenFd,
        config: ServerConfig,
    ) -> io::Result<Option<(Self, SystemdServerHandle)>> {
        Self::bind_transport(app, inherited, config, TransportConfig::default()).await
    }

    /// Like [`SystemdServer::bind`] with an explicit transport.
    ///
    /// HTTP/3 is rejected when any inherited descriptor is a Unix-domain
    /// listener. TCP descriptors continue to use the engine's transport
    /// behavior, including HTTP/3's UDP endpoint on the TCP port.
    pub async fn bind_transport(
        app: App<S>,
        inherited: &mut ListenFd,
        config: ServerConfig,
        transport: TransportConfig,
    ) -> io::Result<Option<(Self, SystemdServerHandle)>> {
        let mut listeners = Vec::new();
        let mut addresses = Vec::new();
        for index in 0..inherited.len() {
            let Some(listener) = inherited.take_listener(index)? else {
                continue;
            };
            match listener {
                ActivatedListener::Tcp(listener) => {
                    addresses.push(SystemdAddress::Tcp(listener.local_addr()?));
                    listeners.push(ActivatedListener::Tcp(listener));
                }
                #[cfg(all(unix, feature = "uds"))]
                ActivatedListener::Unix(listener) => {
                    keldstone_http::uds::validate_transport(&transport)?;
                    addresses.push(SystemdAddress::Unix(UnixSocketAddr::from(
                        listener.local_addr()?,
                    )));
                    listeners.push(ActivatedListener::Unix(listener));
                }
            }
        }
        if listeners.is_empty() {
            return Ok(None);
        }
        let (shutdown, receiver) = watch::channel(false);
        Ok(Some((
            Self {
                listeners,
                app: Arc::new(app),
                config,
                transport,
                shutdown: receiver,
            },
            SystemdServerHandle {
                addresses,
                shutdown,
            },
        )))
    }

    /// Serve every activated listener until the handle requests shutdown.
    pub async fn serve(self) -> io::Result<()> {
        let Self {
            listeners,
            app,
            config,
            transport,
            shutdown,
        } = self;
        let mut serving: Vec<Pin<Box<dyn Future<Output = io::Result<()>> + Send>>> =
            Vec::with_capacity(listeners.len());
        for listener in listeners {
            let app = Arc::clone(&app);
            let config = config.clone();
            let transport = transport.clone();
            let shutdown = shutdown.clone();
            match listener {
                ActivatedListener::Tcp(listener) => serving.push(Box::pin(async move {
                    keldstone_http::serve_transport(listener, app, config, transport, shutdown)
                        .await
                })),
                #[cfg(all(unix, feature = "uds"))]
                ActivatedListener::Unix(listener) => serving.push(Box::pin(async move {
                    keldstone_http::uds::serve_transport(listener, app, config, transport, shutdown)
                        .await
                })),
            }
        }
        futures_util::future::try_join_all(serving)
            .await
            .map(|_| ())
    }
}

#[cfg(feature = "systemd")]
impl SystemdServerHandle {
    /// The activated listener addresses, in descriptor order.
    pub fn addresses(&self) -> &[SystemdAddress] {
        &self.addresses
    }

    /// Request graceful shutdown.
    pub fn shutdown(&self) {
        let _ = self.shutdown.send(true);
    }
}
