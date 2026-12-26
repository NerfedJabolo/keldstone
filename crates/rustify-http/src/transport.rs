//! Transport selection and TLS handshake policy.

#[cfg(feature = "tls")]
use std::time::Duration;

#[cfg(feature = "tls")]
use tokio_rustls::TlsAcceptor;

#[cfg(feature = "tls")]
use crate::tls::TlsConfig;

#[cfg(feature = "tls")]
const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Listener transport configuration.
///
/// The default is plain HTTP/1.1. TLS is enabled with `TransportConfig::tls`
/// when the `tls` crate feature is enabled. HTTP/2 transport configuration is
/// not exposed yet.
#[derive(Clone)]
pub struct TransportConfig {
    #[cfg(feature = "tls")]
    pub(crate) tls: Option<TlsConfig>,
    #[cfg(feature = "tls")]
    pub(crate) handshake_timeout: Duration,
}

impl TransportConfig {
    /// Create a plain HTTP/1.1 transport configuration.
    pub fn new() -> Self {
        Self {
            #[cfg(feature = "tls")]
            tls: None,
            #[cfg(feature = "tls")]
            handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
        }
    }

    /// Enable TLS with the supplied certificate configuration.
    ///
    /// This method is available with the `tls` feature. ALPN is owned by the
    /// transport: the HTTP/1.1 TLS transport advertises `http/1.1`.
    #[cfg(feature = "tls")]
    #[must_use]
    pub fn tls(mut self, tls: TlsConfig) -> Self {
        self.tls = Some(tls);
        self
    }

    /// Set the TLS handshake deadline.
    ///
    /// The default is 10 seconds. A zero duration is an immediately expired
    /// deadline, matching the engine's timeout convention.
    #[cfg(feature = "tls")]
    #[must_use]
    pub fn handshake_timeout(mut self, timeout: Duration) -> Self {
        self.handshake_timeout = timeout;
        self
    }

    #[cfg(feature = "tls")]
    pub(crate) fn tls_acceptor(&self) -> Option<TlsAcceptor> {
        self.tls
            .as_ref()
            .map(|tls| tls.acceptor(&[b"http/1.1".as_slice()]))
    }
}

impl Default for TransportConfig {
    fn default() -> Self {
        Self::new()
    }
}
