//! Unix-domain stream listeners.
//!
//! This module is available with the `uds` feature on Unix platforms. Binding
//! uses an explicit filesystem path and permission mode. Serving reuses the
//! same stream engine as TCP, so plain HTTP/1.1 is the default; TLS and HTTP/2
//! use the configured transport when their features are enabled. HTTP/3 needs a
//! UDP endpoint and is rejected on Unix-domain listeners.
//!
//! The listener path is owned by the caller. This module does not unlink it on
//! shutdown; the framework's `UnixServer` does that with an inode check for
//! sockets it bound itself.

use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;

use tokio::net::UnixListener;
use tokio::sync::watch;

use crate::ServerConfig;
use crate::service::Service;
use crate::transport::TransportConfig;

/// The default filesystem permission mode for newly bound Unix sockets.
///
/// The mode is applied with `chmod` after binding. Only the low nine permission
/// bits are used; the caller's umask is not applied.
pub const DEFAULT_SOCKET_MODE: u32 = 0o660;

/// Validate that a transport can serve a Unix-domain stream listener.
///
/// Plain HTTP/1.1, TLS, and HTTP/2 all operate on an accepted stream. HTTP/3
/// requires a QUIC UDP endpoint addressed by an IP socket, so it is rejected.
pub fn validate_transport(transport: &TransportConfig) -> io::Result<()> {
    #[cfg(feature = "http3")]
    if transport.http3.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "HTTP/3 is not supported on Unix-domain listeners",
        ));
    }
    let _ = transport;
    Ok(())
}

/// Bind a Unix-domain stream listener with the default socket permissions.
///
/// The socket is created at `path`; an existing path is left untouched and the
/// bind fails with `AddrInUse`. The default mode is [`DEFAULT_SOCKET_MODE`].
pub fn bind(path: impl AsRef<Path>) -> io::Result<UnixListener> {
    bind_with_permissions(path, DEFAULT_SOCKET_MODE)
}

/// Bind a Unix-domain stream listener and set explicit permissions.
///
/// The low nine permission bits of `mode` are applied after binding. If setting
/// the permissions fails, the newly created socket path is removed before the
/// error is returned. The caller owns the socket path afterwards.
pub fn bind_with_permissions(path: impl AsRef<Path>, mode: u32) -> io::Result<UnixListener> {
    let path = path.as_ref();
    let listener = UnixListener::bind(path)?;
    if let Err(error) = set_socket_permissions(path, mode) {
        let _ = std::fs::remove_file(path);
        return Err(error);
    }
    Ok(listener)
}

fn set_socket_permissions(path: &Path, mode: u32) -> io::Result<()> {
    let permissions = std::fs::Permissions::from_mode(mode & 0o777);
    std::fs::set_permissions(path, permissions)
}

/// Serve an application stream on a Unix-domain listener.
///
/// This is the plain HTTP/1.1 entry point. The caller owns the listener and the
/// socket path; see [`serve_transport`] for the transport-aware variant.
pub async fn serve<S>(
    listener: UnixListener,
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

/// Serve an application stream on a Unix-domain listener with an explicit
/// transport.
///
/// Plain HTTP/1.1, TLS, and HTTP/2 are supported by the shared stream engine.
/// HTTP/3 is rejected with `InvalidInput` because it requires a UDP endpoint.
pub async fn serve_transport<S>(
    listener: UnixListener,
    service: Arc<S>,
    config: ServerConfig,
    transport: TransportConfig,
    shutdown: watch::Receiver<bool>,
) -> io::Result<()>
where
    S: Service + Send + Sync + 'static,
{
    validate_transport(&transport)?;
    crate::server::serve_unix_transport(listener, service, config, transport, shutdown).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::TransportConfig;

    #[test]
    fn default_transport_is_allowed() {
        assert!(validate_transport(&TransportConfig::default()).is_ok());
    }

    #[cfg(feature = "http3")]
    #[test]
    fn http3_transport_is_rejected() {
        let mut transport = TransportConfig::new();
        transport.http3 = Some(crate::http3::Http3Config::new());
        let error = validate_transport(&transport).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(error.to_string().contains("HTTP/3"));
    }
}
