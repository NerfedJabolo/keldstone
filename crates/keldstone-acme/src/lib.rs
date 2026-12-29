//! Optional HTTP-01 ACME certificate provisioning for Keldstone.
//!
//! This crate is an opt-in companion to the native TLS transport. It uses the
//! maintained `instant-acme` client to create an ACME account and order,
//! serves HTTP-01 key authorizations through a Keldstone raw handler, and installs
//! the issued certificate into a shared [`CertificateReloader`].
//!
//! Only HTTP-01 is implemented. TLS-ALPN-01 and DNS-01 are outside this
//! crate's scope, and applications remain responsible for account credentials,
//! renewal scheduling, rate limits, and serving port 80 for validation.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, RwLock};

use http::header::{CACHE_CONTROL, CONTENT_TYPE};
use http::{HeaderValue, StatusCode};
use instant_acme::{
    Account, AccountCredentials, AuthorizationStatus, ChallengeStatus, ChallengeType, Identifier,
    NewAccount, NewOrder, OrderStatus, RetryPolicy,
};
use keldstone::{CertificateReloader, IntoResponse, ProblemDetails, RawCtx, RawHandler, Response};

pub use instant_acme::{LetsEncrypt, RetryPolicy as AcmeRetryPolicy};
pub use keldstone::CertificateReloader as AcmeCertificateReloader;

/// The HTTP-01 challenge route pattern, registered with a raw handler.
pub const HTTP01_ROUTE: &str = "/.well-known/acme-challenge/{token}";

/// Configuration for an HTTP-01 ACME certificate order.
#[derive(Clone)]
pub struct AcmeConfig {
    directory_url: String,
    domains: Vec<String>,
    contacts: Vec<String>,
    terms_of_service_agreed: bool,
    account_credentials_json: Option<String>,
    root_certificate_file: Option<PathBuf>,
}

impl fmt::Debug for AcmeConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AcmeConfig")
            .field("directory_url", &self.directory_url)
            .field("domains", &self.domains)
            .field("contacts", &self.contacts)
            .field("terms_of_service_agreed", &self.terms_of_service_agreed)
            .field(
                "account_credentials_json",
                &self.account_credentials_json.as_ref().map(|_| "<redacted>"),
            )
            .field("root_certificate_file", &self.root_certificate_file)
            .finish()
    }
}

impl AcmeConfig {
    /// Create a configuration for an ACME directory and DNS domains.
    ///
    /// Terms of service agreement is opt-in; call
    /// [`AcmeConfig::terms_of_service_agreed`] after reviewing the ACME
    /// provider's terms before [`Acme::provision`] can run.
    pub fn new<I, D>(directory_url: impl Into<String>, domains: I) -> Self
    where
        I: IntoIterator<Item = D>,
        D: Into<String>,
    {
        Self {
            directory_url: directory_url.into(),
            domains: domains.into_iter().map(Into::into).collect(),
            contacts: Vec::new(),
            terms_of_service_agreed: false,
            account_credentials_json: None,
            root_certificate_file: None,
        }
    }

    /// Add an ACME contact URI such as `mailto:ops@example.com`.
    pub fn contact(mut self, uri: impl Into<String>) -> Self {
        self.contacts.push(uri.into());
        self
    }

    /// Add an email contact, prefixing `mailto:` when needed.
    pub fn email(mut self, email: impl Into<String>) -> Self {
        let email = email.into();
        if email.to_ascii_lowercase().starts_with("mailto:") {
            self.contacts.push(email);
        } else {
            self.contacts.push(format!("mailto:{email}"));
        }
        self
    }

    /// Record whether the application accepts the ACME provider's terms.
    pub fn terms_of_service_agreed(mut self, agreed: bool) -> Self {
        self.terms_of_service_agreed = agreed;
        self
    }

    /// Trust a custom ACME directory root certificate from a PEM file.
    ///
    /// This is useful for private ACME deployments and the Pebble test CA.
    /// Public ACME providers should use the platform trust store instead.
    pub fn root_certificate_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.root_certificate_file = Some(path.into());
        self
    }

    /// Reuse serialized account credentials from an earlier provisioning.
    ///
    /// The credentials are opaque JSON produced by `instant-acme`; store them
    /// in a secret manager or protected file. Without credentials a new account
    /// is created during provisioning.
    pub fn account_credentials_json(mut self, json: impl Into<String>) -> Self {
        self.account_credentials_json = Some(json.into());
        self
    }
}

/// A certificate and account state returned by [`Acme::provision`].
pub struct AcmeCertificate {
    /// The issued PEM certificate chain.
    pub certificate_pem: String,
    /// The PEM private key generated for the certificate order.
    pub private_key_pem: String,
    /// Serialized ACME account credentials for persistence.
    pub account_credentials_json: String,
}

impl fmt::Debug for AcmeCertificate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AcmeCertificate")
            .field("certificate_pem_len", &self.certificate_pem.len())
            .field("private_key_pem", &"<redacted>")
            .field("account_credentials_json", &"<redacted>")
            .finish()
    }
}

/// An ACME provisioning error.
#[derive(Debug)]
pub enum AcmeError {
    /// The application did not accept the ACME terms of service.
    TermsNotAgreed,
    /// No DNS domains were configured.
    NoDomains,
    /// A configured domain is empty, contains whitespace, or is a wildcard.
    InvalidDomain(String),
    /// Saved account credentials were missing, malformed, or incompatible.
    Credentials(String),
    /// The ACME client operation failed.
    Client(instant_acme::Error),
    /// Serializing account credentials failed.
    CredentialsSerialization(serde_json::Error),
    /// An authorization had no HTTP-01 challenge.
    NoHttp01Challenge(String),
    /// An authorization challenge was not in a solvable state.
    ChallengeNotPending(String),
    /// The ACME order did not become ready.
    OrderNotReady,
    /// The challenge map lock was unavailable.
    ChallengeStoreUnavailable,
    /// Installing the issued certificate in the reloader failed.
    CertificateReload(std::io::Error),
}

impl fmt::Display for AcmeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TermsNotAgreed => formatter.write_str("ACME terms of service were not accepted"),
            Self::NoDomains => formatter.write_str("ACME order has no DNS domains"),
            Self::InvalidDomain(domain) => write!(formatter, "invalid ACME DNS domain `{domain}`"),
            Self::Credentials(error) => {
                write!(formatter, "invalid ACME account credentials: {error}")
            }
            Self::Client(error) => write!(formatter, "ACME operation failed: {error}"),
            Self::CredentialsSerialization(error) => {
                write!(formatter, "failed to serialize ACME credentials: {error}")
            }
            Self::NoHttp01Challenge(identifier) => {
                write!(
                    formatter,
                    "authorization `{identifier}` has no HTTP-01 challenge"
                )
            }
            Self::ChallengeNotPending(identifier) => {
                write!(
                    formatter,
                    "authorization `{identifier}` has no pending HTTP-01 challenge"
                )
            }
            Self::OrderNotReady => formatter.write_str("ACME order did not become ready"),
            Self::ChallengeStoreUnavailable => {
                formatter.write_str("HTTP-01 challenge store is unavailable")
            }
            Self::CertificateReload(error) => {
                write!(formatter, "failed to install ACME certificate: {error}")
            }
        }
    }
}

impl std::error::Error for AcmeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Client(error) => Some(error),
            Self::CredentialsSerialization(error) => Some(error),
            Self::CertificateReload(error) => Some(error),
            _ => None,
        }
    }
}

impl From<instant_acme::Error> for AcmeError {
    fn from(error: instant_acme::Error) -> Self {
        Self::Client(error)
    }
}

/// HTTP-01 ACME provisioning with a shared certificate reloader.
#[derive(Clone)]
pub struct Acme {
    config: AcmeConfig,
    challenges: Http01Challenges,
    reloader: CertificateReloader,
}

impl Acme {
    /// Create an ACME provisioner that updates `reloader` when a certificate is issued.
    pub fn new(config: AcmeConfig, reloader: CertificateReloader) -> Self {
        Self {
            config,
            challenges: Http01Challenges::default(),
            reloader,
        }
    }

    /// Borrow the shared certificate reloader.
    pub fn reloader(&self) -> &CertificateReloader {
        &self.reloader
    }

    /// Create a raw handler for [`HTTP01_ROUTE`].
    ///
    /// Register it with:
    /// `app.get(HTTP01_ROUTE)?.handle_raw(acme.challenge_handler())?;`
    pub fn challenge_handler(&self) -> Http01ChallengeHandler {
        Http01ChallengeHandler {
            challenges: self.challenges.clone(),
        }
    }

    /// Provision a certificate through an HTTP-01 ACME order.
    ///
    /// The order creates an account if no credentials were supplied, publishes
    /// each HTTP-01 key authorization in the shared challenge map, asks the CA
    /// to validate, finalizes the order, and atomically installs the issued
    /// certificate and key as the reloader's default certificate. Challenge
    /// entries are removed when the operation returns, including on failure.
    pub async fn provision(&self) -> Result<AcmeCertificate, AcmeError> {
        let result = self.provision_inner().await;
        self.challenges.clear();
        result
    }

    async fn provision_inner(&self) -> Result<AcmeCertificate, AcmeError> {
        if !self.config.terms_of_service_agreed {
            return Err(AcmeError::TermsNotAgreed);
        }
        let identifiers = self.identifiers()?;
        let (account, account_credentials_json) = self.account().await?;
        let mut order = account
            .new_order(&NewOrder::new(&identifiers))
            .await
            .map_err(AcmeError::Client)?;

        let mut authorizations = order.authorizations();
        while let Some(result) = authorizations.next().await {
            let mut authorization = result.map_err(AcmeError::Client)?;
            if authorization.status == AuthorizationStatus::Valid {
                continue;
            }
            let identifier = authorization.identifier().to_string();
            let Some(mut challenge) = authorization.challenge(ChallengeType::Http01) else {
                return Err(AcmeError::NoHttp01Challenge(identifier));
            };
            if challenge.status == ChallengeStatus::Valid {
                continue;
            }
            if challenge.status != ChallengeStatus::Pending {
                return Err(AcmeError::ChallengeNotPending(identifier));
            }
            let token = challenge.token.clone();
            let key_authorization = challenge.key_authorization().as_str().to_owned();
            self.challenges.insert(token, key_authorization)?;
            challenge.set_ready().await.map_err(AcmeError::Client)?;
        }

        let status = order
            .poll_ready(&RetryPolicy::new())
            .await
            .map_err(AcmeError::Client)?;
        if status != OrderStatus::Ready {
            return Err(AcmeError::OrderNotReady);
        }
        let private_key_pem = order.finalize().await.map_err(AcmeError::Client)?;
        let certificate_pem = order
            .poll_certificate(&RetryPolicy::new())
            .await
            .map_err(AcmeError::Client)?;
        self.reloader
            .reload_default_pem(certificate_pem.as_bytes(), private_key_pem.as_bytes())
            .map_err(AcmeError::CertificateReload)?;
        Ok(AcmeCertificate {
            certificate_pem,
            private_key_pem,
            account_credentials_json,
        })
    }

    fn identifiers(&self) -> Result<Vec<Identifier>, AcmeError> {
        if self.config.domains.is_empty() {
            return Err(AcmeError::NoDomains);
        }
        let mut identifiers = Vec::with_capacity(self.config.domains.len());
        for domain in &self.config.domains {
            let domain = domain.trim();
            if domain.is_empty() || domain.contains('*') || domain.chars().any(char::is_whitespace)
            {
                return Err(AcmeError::InvalidDomain(domain.to_owned()));
            }
            identifiers.push(Identifier::Dns(domain.to_owned()));
        }
        Ok(identifiers)
    }

    async fn account(&self) -> Result<(Account, String), AcmeError> {
        if let Some(json) = &self.config.account_credentials_json {
            let credentials: AccountCredentials = serde_json::from_str(json)
                .map_err(|error| AcmeError::Credentials(error.to_string()))?;
            let builder = match &self.config.root_certificate_file {
                Some(path) => Account::builder_with_root(path),
                None => Account::builder(),
            }
            .map_err(AcmeError::Client)?;
            let account = builder
                .from_credentials(credentials)
                .await
                .map_err(AcmeError::Client)?;
            return Ok((account, json.clone()));
        }
        let contacts = self
            .config
            .contacts
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        let new_account = NewAccount {
            contact: &contacts,
            terms_of_service_agreed: true,
            only_return_existing: false,
        };
        let builder = match &self.config.root_certificate_file {
            Some(path) => Account::builder_with_root(path),
            None => Account::builder(),
        }
        .map_err(AcmeError::Client)?;
        let (account, credentials) = builder
            .create(&new_account, self.config.directory_url.clone(), None)
            .await
            .map_err(AcmeError::Client)?;
        let json =
            serde_json::to_string(&credentials).map_err(AcmeError::CredentialsSerialization)?;
        Ok((account, json))
    }
}

#[derive(Clone, Default)]
struct Http01Challenges {
    values: Arc<RwLock<HashMap<String, String>>>,
}

impl Http01Challenges {
    fn insert(&self, token: String, key_authorization: String) -> Result<(), AcmeError> {
        self.values
            .write()
            .map_err(|_| AcmeError::ChallengeStoreUnavailable)?
            .insert(token, key_authorization);
        Ok(())
    }

    fn get(&self, token: &str) -> Option<String> {
        self.values.read().ok()?.get(token).cloned()
    }

    fn clear(&self) {
        if let Ok(mut values) = self.values.write() {
            values.clear();
        }
    }
}

/// Raw handler that serves HTTP-01 key authorizations from the shared map.
#[derive(Clone)]
pub struct Http01ChallengeHandler {
    challenges: Http01Challenges,
}

impl fmt::Debug for Http01ChallengeHandler {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Http01ChallengeHandler")
            .finish_non_exhaustive()
    }
}

impl<S> RawHandler<S> for Http01ChallengeHandler
where
    S: Send + Sync + 'static,
{
    type Response = Response;
    type Future = Pin<Box<dyn Future<Output = Response> + Send + 'static>>;

    fn call(&self, ctx: RawCtx<S>) -> Self::Future {
        let challenges = self.challenges.clone();
        Box::pin(async move {
            let Some(token) = ctx.request.path_param("token") else {
                return ProblemDetails::new(StatusCode::NOT_FOUND, "Not Found").into_response();
            };
            let Some(key_authorization) = challenges.get(token) else {
                return ProblemDetails::new(StatusCode::NOT_FOUND, "Not Found").into_response();
            };
            Response::full(StatusCode::OK, key_authorization)
                .with_header(
                    CONTENT_TYPE,
                    HeaderValue::from_static("text/plain; charset=utf-8"),
                )
                .with_header(CACHE_CONTROL, HeaderValue::from_static("no-store"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keldstone::testing::TestClient;

    fn config() -> AcmeConfig {
        AcmeConfig::new(LetsEncrypt::Staging.url(), ["example.com"]).terms_of_service_agreed(true)
    }

    #[tokio::test]
    async fn terms_and_domains_are_validated_before_network_access() {
        let reloader = CertificateReloader::new();
        let acme = Acme::new(
            AcmeConfig::new(LetsEncrypt::Staging.url(), ["example.com"]),
            reloader.clone(),
        );
        assert!(matches!(
            acme.provision().await,
            Err(AcmeError::TermsNotAgreed)
        ));

        let acme = Acme::new(
            AcmeConfig::new(LetsEncrypt::Staging.url(), ["*.example.com"])
                .terms_of_service_agreed(true),
            reloader,
        );
        assert!(matches!(
            acme.provision().await,
            Err(AcmeError::InvalidDomain(_))
        ));
    }

    #[tokio::test]
    async fn challenge_handler_serves_only_present_tokens() {
        let acme = Acme::new(config(), CertificateReloader::new());
        acme.challenges
            .insert("token-1".to_owned(), "token-1.thumbprint".to_owned())
            .unwrap();
        let mut app = keldstone::App::new(());
        app.get(HTTP01_ROUTE)
            .handle_raw(acme.challenge_handler())
            .unwrap();
        let client = TestClient::new(app);

        let response = client
            .get("/.well-known/acme-challenge/token-1")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.text().unwrap(), "token-1.thumbprint");
        assert_eq!(
            response
                .header("content-type")
                .and_then(|value| value.to_str().ok()),
            Some("text/plain; charset=utf-8")
        );
        assert_eq!(
            response
                .header("cache-control")
                .and_then(|value| value.to_str().ok()),
            Some("no-store")
        );

        let response = client
            .get("/.well-known/acme-challenge/missing")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
}
