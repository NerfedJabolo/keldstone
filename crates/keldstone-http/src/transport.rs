//! Transport selection and TLS handshake policy.

#[cfg(any(feature = "tls", feature = "http2"))]
use std::time::Duration;

#[cfg(feature = "http2")]
use crate::http2::Http2Config;
#[cfg(feature = "http3")]
use crate::http3::Http3Config;
#[cfg(feature = "tls")]
use tokio_rustls::TlsAcceptor;

#[cfg(feature = "tls")]
use crate::tls::TlsConfig;

#[cfg(any(feature = "tls", feature = "http2"))]
const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Listener transport configuration.
///
/// The default is plain HTTP/1.1. TLS is enabled with `TransportConfig::tls`
/// when the `tls` crate feature is enabled. HTTP/2 is enabled with
/// `TransportConfig::http2` when the `http2` crate feature is enabled. HTTP/3
/// over QUIC is enabled with `TransportConfig::http3` when the `http3` feature
/// is enabled; it requires TLS and serves UDP on the same address as the TCP
/// listener.
#[derive(Clone)]
pub struct TransportConfig {
    #[cfg(feature = "tls")]
    pub(crate) tls: Option<TlsConfig>,
    #[cfg(feature = "http2")]
    pub(crate) http2: Option<Http2Config>,
    #[cfg(feature = "http3")]
    pub(crate) http3: Option<Http3Config>,
    #[cfg(any(feature = "tls", feature = "http2"))]
    pub(crate) handshake_timeout: Duration,
}

impl TransportConfig {
    /// Create a plain HTTP/1.1 transport configuration.
    pub fn new() -> Self {
        Self {
            #[cfg(feature = "tls")]
            tls: None,
            #[cfg(feature = "http2")]
            http2: None,
            #[cfg(feature = "http3")]
            http3: None,
            #[cfg(any(feature = "tls", feature = "http2"))]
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

    /// Enable HTTP/2 on this transport.
    ///
    /// With TLS configured, the listener offers ALPN `h2`, then `http/1.1` as
    /// a fallback. Without TLS, the listener accepts prior-knowledge h2c
    /// connections instead of HTTP/1.1.
    #[cfg(feature = "http2")]
    #[must_use]
    pub fn http2(mut self, http2: Http2Config) -> Self {
        self.http2 = Some(http2);
        self
    }

    /// Enable HTTP/3 over QUIC on this transport.
    ///
    /// This requires a TLS configuration previously set with
    /// [`TransportConfig::tls`]. The listener binds UDP on the same address as
    /// the TCP listener. QUIC ALPN is fixed to `h3`; TCP ALPN remains governed
    /// by the TLS and HTTP/2 configuration.
    #[cfg(feature = "http3")]
    pub fn http3(mut self, http3: Http3Config) -> std::io::Result<Self> {
        if self.tls.is_none() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "HTTP/3 requires a TLS configuration",
            ));
        }
        self.http3 = Some(http3);
        Ok(self)
    }

    /// Set the TLS and HTTP/2 preface handshake deadline.
    ///
    /// The default is 10 seconds. A zero duration is an immediately expired
    /// deadline, matching the engine's timeout convention.
    #[cfg(any(feature = "tls", feature = "http2"))]
    #[must_use]
    pub fn handshake_timeout(mut self, timeout: Duration) -> Self {
        self.handshake_timeout = timeout;
        self
    }

    #[cfg(feature = "tls")]
    pub(crate) fn tls_acceptor(&self) -> Option<TlsAcceptor> {
        #[cfg(feature = "http2")]
        let protocols: Vec<&[u8]> = if self.http2.is_some() {
            vec![b"h2".as_slice(), b"http/1.1".as_slice()]
        } else {
            vec![b"http/1.1".as_slice()]
        };
        #[cfg(not(feature = "http2"))]
        let protocols: Vec<&[u8]> = vec![b"http/1.1".as_slice()];
        self.tls.as_ref().map(|tls| tls.acceptor(&protocols))
    }

    #[cfg(feature = "http3")]
    pub(crate) fn quic_server_config(
        &self,
        allow_early_data: bool,
    ) -> std::io::Result<quinn::ServerConfig> {
        let tls = self.tls.as_ref().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "HTTP/3 requires a TLS configuration",
            )
        })?;
        let crypto = tls.quic_server_config(allow_early_data)?;
        Ok(quinn::ServerConfig::with_crypto(std::sync::Arc::new(
            crypto,
        )))
    }
}

impl Default for TransportConfig {
    fn default() -> Self {
        Self::new()
    }
}
