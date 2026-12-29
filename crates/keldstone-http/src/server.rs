//! Stream listener accept loops, connection limits, and graceful shutdown.

use std::future::Future;
use std::io;
use std::sync::Arc;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
#[cfg(all(feature = "uds", unix))]
use tokio::net::UnixListener;
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout_at};

use crate::config::ServerConfig;
use crate::conn::serve_connection;
#[cfg(feature = "http2")]
use crate::http2::serve_http2_connection;
use crate::request::Scheme;
use crate::service::Service;
use crate::transport::TransportConfig;

/// A stream listener accepted by the shared HTTP/1.1/TLS/HTTP2 loop.
///
/// TCP listeners provide a peer address. Unix-domain stream listeners do not
/// have an IP peer address, so they report `None`; application code that needs
/// a client address must not assume one exists.
trait Listener: Send + 'static {
    type Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static;

    // The explicit `Send` bound is part of the private abstraction so served
    // connection tasks can be spawned. `async fn` in a trait would not expose
    // that bound at this generic boundary.
    #[allow(clippy::manual_async_fn)]
    fn accept(
        &self,
    ) -> impl Future<Output = io::Result<(Self::Stream, Option<std::net::SocketAddr>)>> + Send;
}

impl Listener for TcpListener {
    type Stream = tokio::net::TcpStream;

    #[allow(clippy::manual_async_fn)]
    fn accept(
        &self,
    ) -> impl Future<Output = io::Result<(Self::Stream, Option<std::net::SocketAddr>)>> + Send {
        async move {
            let (stream, peer_addr) = TcpListener::accept(self).await?;
            let _ = stream.set_nodelay(true);
            Ok((stream, Some(peer_addr)))
        }
    }
}

#[cfg(all(feature = "uds", unix))]
impl Listener for UnixListener {
    type Stream = tokio::net::UnixStream;

    #[allow(clippy::manual_async_fn)]
    fn accept(
        &self,
    ) -> impl Future<Output = io::Result<(Self::Stream, Option<std::net::SocketAddr>)>> + Send {
        async move {
            let (stream, _peer_addr) = UnixListener::accept(self).await?;
            // Unix-domain peers do not have an IP socket address.
            Ok((stream, None))
        }
    }
}

/// Serve HTTP/1.1 on `listener` until `shutdown` becomes `true`.
///
/// The caller owns the listener and binds it before calling. The returned
/// future resolves after accepting has stopped and either every connection has
/// finished or the configured `shutdown_grace` has elapsed. Connections are
/// signalled to close through the same watch channel; an in-flight response is
/// allowed to finish, bounded by the grace period.
///
/// This is the low-level engine entry point. Higher-level application and
/// listener lifecycle APIs wrap it in the framework crate.
pub async fn serve<S>(
    listener: TcpListener,
    service: Arc<S>,
    config: ServerConfig,
    shutdown: watch::Receiver<bool>,
) -> io::Result<()>
where
    S: Service + Send + Sync + 'static,
{
    serve_transport(
        listener,
        service,
        config,
        TransportConfig::default(),
        shutdown,
    )
    .await
}

/// Serve an application protocol on `listener` with an explicit transport.
///
/// This is the transport-aware counterpart of [`serve`]. The default
/// [`TransportConfig`] preserves plain HTTP/1.1 behavior. With the `tls`
/// feature, a TLS configuration performs the handshake under the transport
/// handshake deadline. With the `http2` feature, HTTP/2 is selected by ALPN
/// when TLS is configured, or by prior knowledge when TLS is not configured;
/// a TLS listener without an ALPN selection falls back to HTTP/1.1. With the
/// `http3` feature and a `TransportConfig::http3` configuration, the same
/// transport also serves HTTP/3 over QUIC on a UDP socket bound to the TCP
/// listener's address.
pub async fn serve_transport<S>(
    listener: TcpListener,
    service: Arc<S>,
    config: ServerConfig,
    transport: TransportConfig,
    shutdown: watch::Receiver<bool>,
) -> io::Result<()>
where
    S: Service + Send + Sync + 'static,
{
    let config = Arc::new(config);
    let connections = Arc::new(Semaphore::new(config.limits.max_connections));

    #[cfg(feature = "http3")]
    if let Some(http3) = transport.http3.clone() {
        let local_addr = listener.local_addr()?;
        let tcp_service = Arc::clone(&service);
        let tcp_config = Arc::clone(&config);
        let tcp_connections = Arc::clone(&connections);
        let tcp_transport = transport.clone();
        let tcp_shutdown = shutdown.clone();
        let tcp = serve_listener_loop(
            listener,
            tcp_service,
            tcp_config,
            tcp_transport,
            tcp_connections,
            tcp_shutdown,
        );
        let udp = crate::http3::serve_http3_transport(
            local_addr,
            service,
            config,
            transport,
            http3,
            connections,
            shutdown,
        );
        return tokio::try_join!(tcp, udp).map(|_| ());
    }

    serve_listener_loop(listener, service, config, transport, connections, shutdown).await
}

#[cfg(all(feature = "uds", unix))]
pub(crate) async fn serve_unix_transport<S>(
    listener: UnixListener,
    service: Arc<S>,
    config: ServerConfig,
    transport: TransportConfig,
    shutdown: watch::Receiver<bool>,
) -> io::Result<()>
where
    S: Service + Send + Sync + 'static,
{
    let config = Arc::new(config);
    let connections = Arc::new(Semaphore::new(config.limits.max_connections));
    serve_listener_loop(listener, service, config, transport, connections, shutdown).await
}

async fn serve_listener_loop<L, S>(
    listener: L,
    service: Arc<S>,
    config: Arc<ServerConfig>,
    transport: TransportConfig,
    semaphore: Arc<Semaphore>,
    mut shutdown: watch::Receiver<bool>,
) -> io::Result<()>
where
    L: Listener,
    S: Service + Send + Sync + 'static,
{
    #[cfg(feature = "tls")]
    let tls_acceptor = transport.tls_acceptor();
    #[cfg(any(feature = "tls", feature = "http2"))]
    let handshake_timeout = transport.handshake_timeout;
    #[cfg(feature = "http2")]
    let h2_config = transport.http2.clone();
    #[cfg(feature = "http2")]
    let h2_in_flight = h2_config
        .as_ref()
        .map(|config| Arc::new(Semaphore::new(config.max_in_flight_requests)));
    #[cfg(all(not(feature = "tls"), not(feature = "http2")))]
    let _ = transport;

    let mut connections: JoinSet<()> = JoinSet::new();

    loop {
        // Reap finished tasks so a long-lived server does not retain completed
        // connection futures until shutdown.
        while connections.try_join_next().is_some() {}

        let permit = tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut shutdown) => break,
            permit = semaphore.clone().acquire_owned() => match permit {
                Ok(permit) => permit,
                Err(_) => break,
            },
        };

        let accepted = tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut shutdown) => {
                drop(permit);
                break;
            }
            accepted = listener.accept() => accepted,
        };

        let (stream, peer_addr) = match accepted {
            Ok(accepted) => accepted,
            Err(error) => {
                drop(permit);
                // A server-level accept failure is not normal shutdown.
                // Dropping the JoinSet aborts remaining connection tasks.
                return Err(error);
            }
        };

        if *shutdown.borrow() {
            drop(stream);
            drop(permit);
            break;
        }

        let service = Arc::clone(&service);
        let config = Arc::clone(&config);
        let connection_shutdown = shutdown.clone();
        #[cfg(feature = "tls")]
        let connection_tls = tls_acceptor.clone();
        #[cfg(feature = "http2")]
        let connection_h2 = h2_config.clone();
        #[cfg(feature = "http2")]
        let connection_h2_in_flight = h2_in_flight.clone();

        connections.spawn(async move {
            let _permit = permit;
            #[cfg(any(feature = "tls", feature = "http2"))]
            let handshake_deadline = Instant::now() + handshake_timeout;
            #[cfg(feature = "tls")]
            if let Some(acceptor) = connection_tls {
                let mut handshake_shutdown = connection_shutdown.clone();
                let handshake = tokio::select! {
                    biased;
                    _ = wait_for_shutdown(&mut handshake_shutdown) => return,
                    result = timeout_at(handshake_deadline, acceptor.accept(stream)) => result,
                };
                let stream = match handshake {
                    Ok(Ok(stream)) => stream,
                    _ => return,
                };
                #[cfg(feature = "http2")]
                if stream.get_ref().1.alpn_protocol() == Some(b"h2".as_slice()) {
                    if let (Some(http2_config), Some(http2_in_flight)) =
                        (connection_h2, connection_h2_in_flight)
                    {
                        let _ = serve_http2_connection(
                            stream,
                            service,
                            config,
                            http2_config,
                            http2_in_flight,
                            connection_shutdown,
                            peer_addr,
                            Scheme::Https,
                            handshake_deadline,
                        )
                        .await;
                    }
                    return;
                }
                let _ = serve_connection(
                    stream,
                    service,
                    config,
                    connection_shutdown,
                    peer_addr,
                    Scheme::Https,
                )
                .await;
                return;
            }
            #[cfg(feature = "http2")]
            if let (Some(http2_config), Some(http2_in_flight)) =
                (connection_h2, connection_h2_in_flight)
            {
                let _ = serve_http2_connection(
                    stream,
                    service,
                    config,
                    http2_config,
                    http2_in_flight,
                    connection_shutdown,
                    peer_addr,
                    Scheme::Http,
                    handshake_deadline,
                )
                .await;
                return;
            }
            let _ = serve_connection(
                stream,
                service,
                config,
                connection_shutdown,
                peer_addr,
                Scheme::Http,
            )
            .await;
        });
    }

    // Shutdown has been observed. Every connection receiver can now see the
    // signal (the caller must set the watch value to true, not just drop the
    // sender). Drain in-flight work within the grace budget.
    let deadline = Instant::now() + config.timeouts.shutdown_grace;
    loop {
        if connections.is_empty() {
            break;
        }
        match timeout_at(deadline, connections.join_next()).await {
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => {
                connections.abort_all();
                while connections.join_next().await.is_some() {}
                break;
            }
        }
    }

    Ok(())
}

pub(crate) async fn wait_for_shutdown(shutdown: &mut watch::Receiver<bool>) {
    loop {
        if *shutdown.borrow() {
            return;
        }
        if shutdown.changed().await.is_err() {
            // The sender disappeared without signalling shutdown. Wait forever
            // instead of treating the dropped control channel as a signal.
            std::future::pending::<()>().await;
        }
    }
}
