//! Rustls-backed TLS configuration for the Rust transport.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::sync::{Arc, RwLock};

use rustls::ServerConfig as RustlsServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use tokio_rustls::TlsAcceptor;

/// A dynamically reloadable certificate resolver with SNI and wildcard support.
///
/// Certificates are parsed before the resolver lock is taken and swapped under
/// a write lock, so concurrent handshakes observe either the complete previous
/// certificate or the complete new certificate. `sni` keys may be exact DNS names
/// or a single-label wildcard such as `*.example.com`; exact matches win, then
/// the longest wildcard, then the default certificate. Without a default and
/// without a match, the handshake is rejected.
#[derive(Clone)]
pub struct CertificateReloader {
    state: Arc<RwLock<CertificateState>>,
}

struct CertificateState {
    default: Option<Arc<CertifiedKey>>,
    sni: BTreeMap<String, Arc<CertifiedKey>>,
}

impl std::fmt::Debug for CertificateReloader {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CertificateReloader")
            .field("state", &"RwLock<CertificateState>")
            .finish()
    }
}

impl Default for CertificateReloader {
    fn default() -> Self {
        Self::new()
    }
}

impl CertificateReloader {
    /// Create an empty reloader. It rejects handshakes until a certificate is
    /// configured or reloaded.
    pub fn new() -> Self {
        Self {
            state: Arc::new(RwLock::new(CertificateState {
                default: None,
                sni: BTreeMap::new(),
            })),
        }
    }

    /// Create a reloader with a default certificate loaded from PEM files.
    pub fn from_pem_files(
        cert_path: impl AsRef<Path>,
        key_path: impl AsRef<Path>,
    ) -> io::Result<Self> {
        let cert_pem = std::fs::read(cert_path)?;
        let key_pem = std::fs::read(key_path)?;
        Self::new().with_default_pem(cert_pem, key_pem)
    }

    /// Create a reloader with a default certificate loaded from PEM bytes.
    pub fn from_pem(cert_pem: impl AsRef<[u8]>, key_pem: impl AsRef<[u8]>) -> io::Result<Self> {
        Self::new().with_default_pem(cert_pem, key_pem)
    }

    /// Set the default certificate from PEM files and return the reloader.
    pub fn with_default_pem_files(
        self,
        cert_path: impl AsRef<Path>,
        key_path: impl AsRef<Path>,
    ) -> io::Result<Self> {
        let cert_pem = std::fs::read(cert_path)?;
        let key_pem = std::fs::read(key_path)?;
        self.with_default_pem(cert_pem, key_pem)
    }

    /// Set the default certificate from PEM bytes and return the reloader.
    pub fn with_default_pem(
        self,
        cert_pem: impl AsRef<[u8]>,
        key_pem: impl AsRef<[u8]>,
    ) -> io::Result<Self> {
        let key = parse_certified_key(cert_pem.as_ref(), key_pem.as_ref())?;
        self.set_default(key)?;
        Ok(self)
    }

    /// Add or replace an exact or wildcard SNI certificate from PEM files.
    pub fn with_sni_pem_files(
        self,
        name: impl Into<String>,
        cert_path: impl AsRef<Path>,
        key_path: impl AsRef<Path>,
    ) -> io::Result<Self> {
        let cert_pem = std::fs::read(cert_path)?;
        let key_pem = std::fs::read(key_path)?;
        self.with_sni_pem(name, cert_pem, key_pem)
    }

    /// Add or replace an exact or wildcard SNI certificate from PEM bytes.
    pub fn with_sni_pem(
        self,
        name: impl Into<String>,
        cert_pem: impl AsRef<[u8]>,
        key_pem: impl AsRef<[u8]>,
    ) -> io::Result<Self> {
        let name = normalize_sni_pattern(&name.into())?;
        let key = parse_certified_key(cert_pem.as_ref(), key_pem.as_ref())?;
        self.insert_sni(name, key)?;
        Ok(self)
    }

    /// Atomically replace the default certificate from PEM bytes.
    pub fn reload_default_pem(
        &self,
        cert_pem: impl AsRef<[u8]>,
        key_pem: impl AsRef<[u8]>,
    ) -> io::Result<()> {
        let key = parse_certified_key(cert_pem.as_ref(), key_pem.as_ref())?;
        self.set_default(key)
    }

    /// Reload the default certificate from PEM files.
    pub fn reload_default_pem_files(
        &self,
        cert_path: impl AsRef<Path>,
        key_path: impl AsRef<Path>,
    ) -> io::Result<()> {
        let cert_pem = std::fs::read(cert_path)?;
        let key_pem = std::fs::read(key_path)?;
        self.reload_default_pem(cert_pem, key_pem)
    }

    /// Reload the default certificate and attach a DER-encoded OCSP response.
    ///
    /// The caller obtains and refreshes the OCSP response; Keldstone does not
    /// fetch or validate it. A plain reload clears any previously attached OCSP
    /// response because it belongs to the replaced certificate.
    pub fn reload_default_pem_with_ocsp(
        &self,
        cert_pem: impl AsRef<[u8]>,
        key_pem: impl AsRef<[u8]>,
        ocsp_response: Vec<u8>,
    ) -> io::Result<()> {
        let key = parse_certified_key_with_ocsp(
            cert_pem.as_ref(),
            key_pem.as_ref(),
            Some(ocsp_response),
        )?;
        self.set_default(key)
    }

    /// Attach a DER-encoded OCSP response to the current default certificate.
    ///
    /// This updates the certificate resolver atomically for new handshakes. It
    /// does not fetch, validate, or schedule OCSP refreshes; deployment tooling
    /// remains responsible for supplying fresh responses. Returns an error when
    /// no default certificate is configured.
    pub fn set_default_ocsp(&self, ocsp_response: impl Into<Vec<u8>>) -> io::Result<()> {
        let mut state = self
            .state
            .write()
            .map_err(|_| invalid("certificate reloader lock poisoned"))?;
        let current = state
            .default
            .as_ref()
            .ok_or_else(|| invalid("no default certificate is configured"))?;
        state.default = Some(Arc::new(CertifiedKey {
            cert: current.cert.clone(),
            key: Arc::clone(&current.key),
            ocsp: Some(ocsp_response.into()),
        }));
        Ok(())
    }

    /// Remove the OCSP response attached to the current default certificate.
    pub fn clear_default_ocsp(&self) -> io::Result<()> {
        let mut state = self
            .state
            .write()
            .map_err(|_| invalid("certificate reloader lock poisoned"))?;
        let current = state
            .default
            .as_ref()
            .ok_or_else(|| invalid("no default certificate is configured"))?;
        state.default = Some(Arc::new(CertifiedKey {
            cert: current.cert.clone(),
            key: Arc::clone(&current.key),
            ocsp: None,
        }));
        Ok(())
    }

    /// Add or atomically replace an exact or wildcard SNI certificate from PEM
    /// bytes.
    pub fn reload_sni_pem(
        &self,
        name: impl Into<String>,
        cert_pem: impl AsRef<[u8]>,
        key_pem: impl AsRef<[u8]>,
    ) -> io::Result<()> {
        let name = normalize_sni_pattern(&name.into())?;
        let key = parse_certified_key(cert_pem.as_ref(), key_pem.as_ref())?;
        self.insert_sni(name, key)
    }

    /// Reload an exact or wildcard SNI certificate from PEM files.
    pub fn reload_sni_pem_files(
        &self,
        name: impl Into<String>,
        cert_path: impl AsRef<Path>,
        key_path: impl AsRef<Path>,
    ) -> io::Result<()> {
        let cert_pem = std::fs::read(cert_path)?;
        let key_pem = std::fs::read(key_path)?;
        self.reload_sni_pem(name, cert_pem, key_pem)
    }

    /// Remove an SNI mapping. The default certificate is not affected.
    pub fn remove_sni(&self, name: &str) -> io::Result<()> {
        let name = normalize_sni_pattern(name)?;
        let mut state = self
            .state
            .write()
            .map_err(|_| invalid("certificate reloader lock poisoned"))?;
        state.sni.remove(&name);
        Ok(())
    }

    fn set_default(&self, key: Arc<CertifiedKey>) -> io::Result<()> {
        let mut state = self
            .state
            .write()
            .map_err(|_| invalid("certificate reloader lock poisoned"))?;
        state.default = Some(key);
        Ok(())
    }

    fn insert_sni(&self, name: String, key: Arc<CertifiedKey>) -> io::Result<()> {
        let mut state = self
            .state
            .write()
            .map_err(|_| invalid("certificate reloader lock poisoned"))?;
        state.sni.insert(name, key);
        Ok(())
    }
}

impl ResolvesServerCert for CertificateReloader {
    fn resolve(&self, client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let state = self.state.read().ok()?;
        if let Some(server_name) = client_hello.server_name() {
            let server_name = server_name.trim_end_matches('.').to_ascii_lowercase();
            if let Some(key) = state.sni.get(&server_name) {
                return Some(Arc::clone(key));
            }
            let mut best: Option<(&str, &Arc<CertifiedKey>)> = None;
            for (pattern, key) in &state.sni {
                let Some(suffix) = pattern.strip_prefix("*.") else {
                    continue;
                };
                if wildcard_matches(&server_name, suffix)
                    && best.is_none_or(|(current, _)| suffix.len() > current.len())
                {
                    best = Some((suffix, key));
                }
            }
            if let Some((_, key)) = best {
                return Some(Arc::clone(key));
            }
        }
        state.default.clone()
    }
}

fn client_cert_verifier(
    client_ca_pem: &[u8],
) -> io::Result<Arc<dyn rustls::server::danger::ClientCertVerifier>> {
    let certs = CertificateDer::pem_slice_iter(client_ca_pem)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| invalid("invalid client CA certificate PEM"))?;
    if certs.is_empty() {
        return Err(invalid("client CA PEM contains no certificates"));
    }
    let mut roots = rustls::RootCertStore::empty();
    for cert in certs {
        roots
            .add(cert)
            .map_err(|_| invalid("invalid client CA certificate"))?;
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    rustls::server::WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider)
        .build()
        .map_err(|_| invalid("invalid client CA verification policy"))
}

fn parse_certified_key(cert_pem: &[u8], key_pem: &[u8]) -> io::Result<Arc<CertifiedKey>> {
    parse_certified_key_with_ocsp(cert_pem, key_pem, None)
}

fn parse_certified_key_with_ocsp(
    cert_pem: &[u8],
    key_pem: &[u8],
    ocsp: Option<Vec<u8>>,
) -> io::Result<Arc<CertifiedKey>> {
    let certs = CertificateDer::pem_slice_iter(cert_pem)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| invalid("invalid TLS certificate chain PEM"))?;
    if certs.is_empty() {
        return Err(invalid(
            "TLS certificate chain PEM contains no certificates",
        ));
    }
    let key: PrivateKeyDer<'static> = PrivateKeyDer::from_pem_slice(key_pem)
        .map_err(|_| invalid("invalid TLS private key PEM"))?;
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    let mut key = CertifiedKey::from_der(certs, key, &provider)
        .map_err(|_| invalid("invalid TLS certificate chain or private key"))?;
    key.ocsp = ocsp;
    Ok(Arc::new(key))
}

fn normalize_sni_pattern(name: &str) -> io::Result<String> {
    let name = name.trim().trim_end_matches('.').to_ascii_lowercase();
    if name.is_empty() {
        return Err(invalid("TLS SNI name must not be empty"));
    }
    if let Some(suffix) = name.strip_prefix("*.") {
        if suffix.is_empty() || suffix.contains('*') {
            return Err(invalid("invalid TLS SNI wildcard"));
        }
    } else if name.contains('*') {
        return Err(invalid("invalid TLS SNI wildcard"));
    }
    Ok(name)
}

fn wildcard_matches(server_name: &str, suffix: &str) -> bool {
    let Some(prefix) = server_name.strip_suffix(suffix) else {
        return false;
    };
    let Some(prefix) = prefix.strip_suffix('.') else {
        return false;
    };
    !prefix.is_empty() && !prefix.contains('.')
}

/// TLS certificate and key configuration.
///
/// The convenience constructors load one certificate chain and one private
/// key. The chain may contain intermediate certificates. The private key can
/// be PKCS#1, SEC1, or PKCS#8 PEM.
///
/// The transport owns ALPN negotiation and ignores any ALPN list already set
/// in the rustls configuration. Use [`TlsConfig::from_reloader`] for SNI and
/// certificate rotation, [`TlsConfig::from_pem_with_client_ca`] or
/// [`TlsConfig::from_reloader_with_client_ca`] for required client
/// authentication, or [`TlsConfig::from_rustls`] for other advanced policy.
#[derive(Clone)]
pub struct TlsConfig {
    inner: Arc<RustlsServerConfig>,
}

impl TlsConfig {
    /// Use an already-built rustls server configuration.
    ///
    /// Keldstone normalizes ALPN when the transport is created; certificate
    /// verification and other rustls policy remain the caller's
    /// responsibility.
    pub fn from_rustls(config: Arc<RustlsServerConfig>) -> Self {
        Self { inner: config }
    }

    /// Build a configuration backed by a reloadable SNI certificate resolver.
    ///
    /// Existing connections keep the certificate selected at handshake time;
    /// new TCP/TLS, HTTP/2, and HTTP/3 connections resolve the reloader's
    /// current certificate set. ALPN remains owned by the transport, matching
    /// [`TlsConfig::from_rustls`].
    pub fn from_reloader(reloader: CertificateReloader) -> io::Result<Self> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let builder = RustlsServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| invalid("unsupported TLS protocol configuration"))?;
        let config = builder
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(reloader));
        Ok(Self {
            inner: Arc::new(config),
        })
    }

    /// Build a reloadable SNI resolver that also requires client certificates.
    ///
    /// This combines certificate rotation with the same client-CA verification
    /// policy as [`TlsConfig::from_pem_with_client_ca`].
    pub fn from_reloader_with_client_ca(
        reloader: CertificateReloader,
        client_ca_pem: impl AsRef<[u8]>,
    ) -> io::Result<Self> {
        let verifier = client_cert_verifier(client_ca_pem.as_ref())?;
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let builder = RustlsServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| invalid("unsupported TLS protocol configuration"))?;
        let config = builder
            .with_client_cert_verifier(verifier)
            .with_cert_resolver(Arc::new(reloader));
        Ok(Self {
            inner: Arc::new(config),
        })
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

    /// Load a server certificate and require client certificates signed by a CA.
    ///
    /// This is the convenience path for mutual TLS. The client CA bundle may
    /// contain one or more PEM certificates. Advanced verification policies
    /// remain available through [`TlsConfig::from_rustls`].
    pub fn from_pem_with_client_ca(
        cert_pem: impl AsRef<[u8]>,
        key_pem: impl AsRef<[u8]>,
        client_ca_pem: impl AsRef<[u8]>,
    ) -> io::Result<Self> {
        let verifier = client_cert_verifier(client_ca_pem.as_ref())?;
        Self::from_pem_with_verifier(cert_pem.as_ref(), key_pem.as_ref(), verifier)
    }

    /// Load a server certificate and client CA bundle from PEM files.
    pub fn from_pem_files_with_client_ca(
        cert_path: impl AsRef<Path>,
        key_path: impl AsRef<Path>,
        client_ca_path: impl AsRef<Path>,
    ) -> io::Result<Self> {
        let cert_pem = std::fs::read(cert_path)?;
        let key_pem = std::fs::read(key_path)?;
        let client_ca_pem = std::fs::read(client_ca_path)?;
        Self::from_pem_with_client_ca(cert_pem, key_pem, client_ca_pem)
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

    fn from_pem_with_verifier(
        cert_pem: &[u8],
        key_pem: &[u8],
        verifier: Arc<dyn rustls::server::danger::ClientCertVerifier>,
    ) -> io::Result<Self> {
        let certs = CertificateDer::pem_slice_iter(cert_pem)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| invalid("invalid TLS certificate chain PEM"))?;
        if certs.is_empty() {
            return Err(invalid(
                "TLS certificate chain PEM contains no certificates",
            ));
        }
        let key: PrivateKeyDer<'static> = PrivateKeyDer::from_pem_slice(key_pem)
            .map_err(|_| invalid("invalid TLS private key PEM"))?;
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let builder = RustlsServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| invalid("unsupported TLS protocol configuration"))?;
        let config = builder
            .with_client_cert_verifier(verifier)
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

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::generate_simple_self_signed;

    #[test]
    fn ocsp_response_can_be_attached_and_cleared_on_the_default_certificate() {
        let certified = generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
        let reloader = CertificateReloader::from_pem(
            certified.cert.pem().as_bytes(),
            certified.signing_key.serialize_pem().as_bytes(),
        )
        .unwrap();
        reloader.set_default_ocsp(vec![1, 2, 3]).unwrap();
        assert_eq!(
            reloader
                .state
                .read()
                .unwrap()
                .default
                .as_ref()
                .unwrap()
                .ocsp
                .as_deref(),
            Some(&[1, 2, 3][..])
        );
        reloader.clear_default_ocsp().unwrap();
        assert!(
            reloader
                .state
                .read()
                .unwrap()
                .default
                .as_ref()
                .unwrap()
                .ocsp
                .is_none()
        );

        reloader
            .reload_default_pem_with_ocsp(
                certified.cert.pem().as_bytes(),
                certified.signing_key.serialize_pem().as_bytes(),
                vec![4, 5],
            )
            .unwrap();
        assert_eq!(
            reloader
                .state
                .read()
                .unwrap()
                .default
                .as_ref()
                .unwrap()
                .ocsp
                .as_deref(),
            Some(&[4, 5][..])
        );

        reloader
            .reload_default_pem(
                certified.cert.pem().as_bytes(),
                certified.signing_key.serialize_pem().as_bytes(),
            )
            .unwrap();
        assert!(
            reloader
                .state
                .read()
                .unwrap()
                .default
                .as_ref()
                .unwrap()
                .ocsp
                .is_none()
        );
    }
}
