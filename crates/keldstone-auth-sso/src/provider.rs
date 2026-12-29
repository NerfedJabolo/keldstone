//! OIDC protocol abstraction and the default discovery-based provider.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use openidconnect::core::{CoreAuthenticationFlow, CoreClient, CoreProviderMetadata};
use openidconnect::reqwest::Client;
use openidconnect::{
    AuthorizationCode, ClientId, ClientSecret, CsrfToken, IssuerUrl, Nonce, PkceCodeChallenge,
    PkceCodeVerifier, RedirectUrl, RequestTokenError, Scope, TokenResponse,
};

use crate::error::{SsoError, SsoResult};
use crate::model::SsoConnection;

/// A boxed OIDC-provider future.
pub type OidcFuture<'a, T> = Pin<Box<dyn Future<Output = SsoResult<T>> + Send + 'a>>;

/// Protocol operations the SSO service needs from an OIDC provider.
///
/// The service owns state, expiry, domain checks, and account provisioning.
/// A provider must perform real OIDC discovery and ID-token verification. The
/// default [`OpenIdConnectProvider`] does this with the `openidconnect` crate;
/// tests and specialized deployments can inject another implementation.
///
/// `authorization_request` must generate a fresh nonce and PKCE verifier and
/// include them in the returned authorization URL. `exchange_code` must
/// exchange the code with that PKCE verifier, verify the ID token signature,
/// issuer, audience, expiry, and the supplied nonce, and return the subject and
/// email/verified claims. Implementations must not return claims from an
/// unverified token.
pub trait OidcProvider: Send + Sync + 'static {
    /// Build an authorization-code + PKCE + nonce request for a connection.
    fn authorization_request<'a>(
        &'a self,
        connection: &'a SsoConnection,
        state: &'a str,
    ) -> OidcFuture<'a, OidcAuthorization>;

    /// Exchange a callback code and return verified ID-token identity claims.
    fn exchange_code<'a>(
        &'a self,
        connection: &'a SsoConnection,
        client_secret: Option<&'a str>,
        code: &'a str,
        pkce_verifier: &'a str,
        nonce: &'a str,
    ) -> OidcFuture<'a, OidcIdentity>;
}

/// The values a provider produces for one authorization request.
///
/// The authorization URL includes state and challenge material, so `Debug`
/// output is redacted. The service stores the nonce and PKCE verifier
/// encrypted and never returns them to callers.
#[derive(Clone, PartialEq, Eq)]
pub struct OidcAuthorization {
    /// Authorization URL to redirect the browser to.
    pub authorization_url: String,
    /// OIDC nonce included in the authorization request.
    pub nonce: String,
    /// PKCE code verifier whose SHA-256 challenge is in the request.
    pub pkce_verifier: String,
}

impl fmt::Debug for OidcAuthorization {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OidcAuthorization")
            .field("authorization_url", &"<redacted>")
            .field("nonce", &"<redacted>")
            .field("pkce_verifier", &"<redacted>")
            .finish()
    }
}

/// Verified identity claims returned by a provider exchange.
///
/// `email_verified` is false unless the verified ID token explicitly asserts
/// it. The SSO service rejects missing or unverified email addresses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcIdentity {
    /// Stable provider subject.
    pub subject: String,
    /// Email address from the verified ID token, when present.
    pub email: Option<String>,
    /// Whether the ID token marks the email as verified.
    pub email_verified: bool,
}

/// Default OIDC provider using discovery and the `openidconnect` crate.
///
/// Discovery and token requests use a 10-second timeout, do not follow HTTP
/// redirects, and are not cached. The provider verifies ID-token signatures,
/// issuer, audience, expiry, and nonce. Client secrets are supplied by the
/// service after decryption and are never persisted or logged here.
#[derive(Debug, Clone, Copy, Default)]
pub struct OpenIdConnectProvider;

impl OidcProvider for OpenIdConnectProvider {
    fn authorization_request<'a>(
        &'a self,
        connection: &'a SsoConnection,
        state: &'a str,
    ) -> OidcFuture<'a, OidcAuthorization> {
        Box::pin(async move {
            let metadata = discover(connection).await?;
            let redirect = RedirectUrl::new(connection.redirect_uri.clone())
                .map_err(|_| SsoError::internal("SSO connection redirect URI is invalid"))?;
            let client = CoreClient::from_provider_metadata(
                metadata,
                ClientId::new(connection.client_id.clone()),
                None,
            )
            .set_redirect_uri(redirect);
            let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
            let state = state.to_owned();
            let (url, returned_state, nonce) = client
                .authorize_url(
                    CoreAuthenticationFlow::AuthorizationCode,
                    move || CsrfToken::new(state),
                    Nonce::new_random,
                )
                .set_pkce_challenge(challenge)
                .add_scopes(connection.scopes.iter().cloned().map(Scope::new))
                .url();
            if returned_state.secret().is_empty() || nonce.secret().is_empty() {
                return Err(SsoError::internal(
                    "SSO provider produced an invalid request",
                ));
            }
            Ok(OidcAuthorization {
                authorization_url: url.to_string(),
                nonce: nonce.secret().to_owned(),
                pkce_verifier: verifier.secret().to_owned(),
            })
        })
    }

    fn exchange_code<'a>(
        &'a self,
        connection: &'a SsoConnection,
        client_secret: Option<&'a str>,
        code: &'a str,
        pkce_verifier: &'a str,
        nonce: &'a str,
    ) -> OidcFuture<'a, OidcIdentity> {
        Box::pin(async move {
            let http = http_client()?;
            let metadata = discover(connection).await?;
            let redirect = RedirectUrl::new(connection.redirect_uri.clone())
                .map_err(|_| SsoError::internal("SSO connection redirect URI is invalid"))?;
            let client = CoreClient::from_provider_metadata(
                metadata,
                ClientId::new(connection.client_id.clone()),
                client_secret.map(|secret| ClientSecret::new(secret.to_owned())),
            )
            .set_redirect_uri(redirect);
            let token_response = client
                .exchange_code(AuthorizationCode::new(code.to_owned()))
                .map_err(|_| SsoError::bad_gateway("SSO provider is unavailable"))?
                .set_pkce_verifier(PkceCodeVerifier::new(pkce_verifier.to_owned()))
                .request_async(&http)
                .await
                .map_err(|error| match error {
                    RequestTokenError::Request(_) => {
                        SsoError::bad_gateway("SSO provider is unavailable")
                    }
                    _ => SsoError::unauthorized("SSO provider rejected the login"),
                })?;
            let id_token = token_response
                .id_token()
                .ok_or_else(|| SsoError::unauthorized("SSO provider returned no ID token"))?;
            let verifier = client.id_token_verifier();
            let claims = id_token
                .claims(&verifier, &Nonce::new(nonce.to_owned()))
                .map_err(|_| SsoError::unauthorized("SSO ID token verification failed"))?;
            Ok(OidcIdentity {
                subject: claims.subject().to_string(),
                email: claims.email().map(|email| email.to_string()),
                email_verified: claims.email_verified().unwrap_or(false),
            })
        })
    }
}

async fn discover(connection: &SsoConnection) -> SsoResult<CoreProviderMetadata> {
    let issuer = IssuerUrl::new(connection.issuer_url.clone())
        .map_err(|_| SsoError::internal("SSO connection issuer is invalid"))?;
    let http = http_client()?;
    CoreProviderMetadata::discover_async(issuer, &http)
        .await
        .map_err(|_| SsoError::bad_gateway("SSO provider discovery failed"))
}

fn http_client() -> SsoResult<Client> {
    Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(openidconnect::reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| SsoError::internal("SSO HTTP client unavailable"))
}
