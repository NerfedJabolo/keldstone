//! Rustls-backed TLS configuration for the Rust transport.

use std::io;
use std::path::Path;
use std::sync::Arc;

use rustls::ServerConfig as RustlsServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::TlsAcceptor;

/// TLS certificate and key configuration.
///
/// The convenience constructors load one certificate chain and one private
/// key. The chain may contain intermediate certificates. The private key can
/// be PKCS#1, SEC1, or PKCS#8 PEM.
///
/// The transport owns ALPN negotiation and ignores any ALPN list already set
/// in the rustls configuration. An already-built rustls configuration can be
/// supplied with [`TlsConfig::from_rustls`] for advanced SNI/mTLS policy.
#[derive(Clone)]
pub struct TlsConfig {
    inner: Arc<RustlsServerConfig>,
}

impl TlsConfig {
    /// Use an already-built rustls server configuration.
    ///
    /// Rustify normalizes ALPN when the transport is created; certificate
    /// verification and other rustls policy remain the caller's
    /// responsibility.
    pub fn from_rustls(config: Arc<RustlsServerConfig>) -> Self {
        Self { inner: config }
    }

    /// Load a certificate chain and private key from PEM files.
    pub fn from_pem_files(
        cert_path: impl AsRef<Path>,
        key_path: impl AsRef<Path>,
    ) -> io::Result<Self> {
        let cert_pem = std::fs::read(cert_path)?;
        let key_pem = std::fs::read(key_path)?;
        Self::from_pem(cert_pem, key_pem)
    }

    /// Build a configuration from PEM-encoded certificate-chain and key bytes.
    ///
    /// The convenience path uses rustls's default AWS-LC-RS provider and
    /// protocol versions. It does not enable client authentication.
    pub fn from_pem(cert_pem: impl AsRef<[u8]>, key_pem: impl AsRef<[u8]>) -> io::Result<Self> {
        let certs = CertificateDer::pem_slice_iter(cert_pem.as_ref())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| invalid("invalid TLS certificate chain PEM"))?;
        if certs.is_empty() {
            return Err(invalid(
                "TLS certificate chain PEM contains no certificates",
            ));
        }
        let key: PrivateKeyDer<'static> = PrivateKeyDer::from_pem_slice(key_pem.as_ref())
            .map_err(|_| invalid("invalid TLS private key PEM"))?;

        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let builder = RustlsServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| invalid("unsupported TLS protocol configuration"))?;
        let config = builder
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .map_err(|_| invalid("invalid TLS certificate chain or private key"))?;

        Ok(Self {
            inner: Arc::new(config),
        })
    }

    pub(crate) fn acceptor(&self, alpn_protocols: &[&[u8]]) -> TlsAcceptor {
        let mut config = (*self.inner).clone();
        config.alpn_protocols = alpn_protocols
            .iter()
            .map(|protocol| protocol.to_vec())
            .collect();
        TlsAcceptor::from(Arc::new(config))
    }

    /// Build a QUIC-compatible server configuration with the `h3` ALPN.
    ///
    /// Early data is disabled; the supplied certificate and any client-auth
    /// policy are preserved. Advanced configurations supplied through
    /// [`TlsConfig::from_rustls`] must support TLS 1.3.
    #[cfg(feature = "http3")]
    pub(crate) fn quic_server_config(
        &self,
        allow_early_data: bool,
    ) -> io::Result<quinn::crypto::rustls::QuicServerConfig> {
        let mut config = (*self.inner).clone();
        config.alpn_protocols = vec![b"h3".to_vec()];
        config.max_early_data_size = if allow_early_data { u32::MAX } else { 0 };
        quinn::crypto::rustls::QuicServerConfig::try_from(config).map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("TLS configuration is not usable for QUIC: {error}"),
            )
        })
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
