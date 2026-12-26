//! TCP server accept loop, connection limits, and graceful shutdown.

use std::io;
use std::sync::Arc;

use tokio::net::TcpListener;
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;
#[cfg(feature = "tls")]
use tokio::time::timeout;
use tokio::time::{Instant, timeout_at};

use crate::config::ServerConfig;
use crate::conn::serve_connection;
use crate::request::Scheme;
use crate::service::Service;
use crate::transport::TransportConfig;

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
/// handshake deadline and then runs the existing HTTP/1.1 connection engine
/// with `Scheme::Https`.
pub async fn serve_transport<S>(
    listener: TcpListener,
    service: Arc<S>,
    config: ServerConfig,
    transport: TransportConfig,
    mut shutdown: watch::Receiver<bool>,
) -> io::Result<()>
where
    S: Service + Send + Sync + 'static,
{
    #[cfg(feature = "tls")]
    let tls_acceptor = transport.tls_acceptor();
    #[cfg(feature = "tls")]
    let handshake_timeout = transport.handshake_timeout;
    #[cfg(not(feature = "tls"))]
    let _ = transport;

    let config = Arc::new(config);
    let semaphore = Arc::new(Semaphore::new(config.limits.max_connections));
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

        let _ = stream.set_nodelay(true);

        let service = Arc::clone(&service);
        let config = Arc::clone(&config);
        let connection_shutdown = shutdown.clone();
        #[cfg(feature = "tls")]
        let connection_tls = tls_acceptor.clone();

        connections.spawn(async move {
            let _permit = permit;
            #[cfg(feature = "tls")]
            if let Some(acceptor) = connection_tls {
                let mut handshake_shutdown = connection_shutdown.clone();
                let handshake = tokio::select! {
                    biased;
                    _ = wait_for_shutdown(&mut handshake_shutdown) => return,
                    result = timeout(handshake_timeout, acceptor.accept(stream)) => result,
                };
                let stream = match handshake {
                    Ok(Ok(stream)) => stream,
                    _ => return,
                };
                let _ = serve_connection(
                    stream,
                    service,
                    config,
                    connection_shutdown,
                    Some(peer_addr),
                    Scheme::Https,
                )
                .await;
                return;
            }
            let _ = serve_connection(
                stream,
                service,
                config,
                connection_shutdown,
                Some(peer_addr),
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

async fn wait_for_shutdown(shutdown: &mut watch::Receiver<bool>) {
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
