//! TCP server accept loop, connection limits, and graceful shutdown.

use std::io;
use std::sync::Arc;

use tokio::net::TcpListener;
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout_at};

use crate::config::ServerConfig;
use crate::conn::serve_connection;
use crate::request::Scheme;
use crate::service::Service;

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
    mut shutdown: watch::Receiver<bool>,
) -> io::Result<()>
where
    S: Service + Send + Sync + 'static,
{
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

        connections.spawn(async move {
            let _permit = permit;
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
