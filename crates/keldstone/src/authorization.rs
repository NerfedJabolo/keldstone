//! Request authorization guards and trusted-principal metadata.

use std::future::Future;
use std::pin::Pin;

use http::header::HeaderValue;
use http::{Method, StatusCode};
use keldstone_core::ProblemDetails;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::Extensions;
use crate::layer::{Middleware, NextHttp, RequestContext, ResponseFuture};

/// A verified principal inserted by trusted authentication middleware.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Principal {
    /// Stable subject identifier.
    pub subject: String,
    /// Optional token issuer.
    pub issuer: Option<String>,
    /// Roles granted to the principal.
    pub roles: Vec<String>,
    /// OAuth-style scopes granted to the principal.
    pub scopes: Vec<String>,
    /// Remaining verified claims.
    pub claims: Map<String, Value>,
}

impl Principal {
    /// Create a principal for a subject.
    pub fn new(subject: impl Into<String>) -> Self {
        Self {
            subject: subject.into(),
            ..Self::default()
        }
    }

    /// Add roles.
    pub fn with_roles<I, S>(mut self, roles: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.roles = roles.into_iter().map(Into::into).collect();
        self
    }

    /// Add scopes.
    pub fn with_scopes<I, S>(mut self, scopes: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.scopes = scopes.into_iter().map(Into::into).collect();
        self
    }

    /// Set the issuer.
    pub fn with_issuer(mut self, issuer: impl Into<String>) -> Self {
        self.issuer = Some(issuer.into());
        self
    }
}

/// Authorization inputs passed to an [`Authorizer`].
pub struct AuthorizationRequest<'a> {
    /// Request method.
    pub method: &'a Method,
    /// Raw request path.
    pub path: &'a [u8],
    /// Matched route template, when known.
    pub route_template: Option<&'a str>,
    /// Verified principal, when authentication succeeded.
    pub principal: Option<&'a Principal>,
    /// Request extensions.
    pub extensions: &'a Extensions,
}

/// An authorization denial.
#[derive(Debug, Clone)]
pub enum AuthorizationError {
    /// Authentication is missing or invalid.
    Unauthenticated {
        /// Optional safe Problem Details explanation.
        detail: Option<String>,
    },
    /// The principal is authenticated but not allowed.
    Forbidden {
        /// Optional safe Problem Details explanation.
        detail: Option<String>,
    },
}

impl AuthorizationError {
    /// Create an unauthenticated error with a safe generic detail.
    pub fn unauthenticated() -> Self {
        Self::Unauthenticated { detail: None }
    }

    /// Create a forbidden error with a safe generic detail.
    pub fn forbidden() -> Self {
        Self::Forbidden { detail: None }
    }
}

/// A policy check for a request.
pub trait Authorizer: Send + Sync + 'static {
    /// Decide whether the request is authorized.
    fn authorize<'a>(
        &'a self,
        request: AuthorizationRequest<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<(), AuthorizationError>> + Send + 'a>>;
}

/// Require any verified principal.
#[derive(Debug, Clone, Copy, Default)]
pub struct RequireAuthenticated;

impl Authorizer for RequireAuthenticated {
    fn authorize<'a>(
        &'a self,
        request: AuthorizationRequest<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<(), AuthorizationError>> + Send + 'a>> {
        Box::pin(async move {
            request
                .principal
                .map(|_| ())
                .ok_or_else(AuthorizationError::unauthenticated)
        })
    }
}

/// Require at least one matching role.
#[derive(Debug, Clone)]
pub struct RequireRole {
    roles: Vec<String>,
}

impl RequireRole {
    /// Require one role.
    pub fn new(role: impl Into<String>) -> Self {
        Self {
            roles: vec![role.into()],
        }
    }

    /// Require any of the listed roles.
    pub fn any_of<I, S>(roles: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            roles: roles.into_iter().map(Into::into).collect(),
        }
    }
}

impl Authorizer for RequireRole {
    fn authorize<'a>(
        &'a self,
        request: AuthorizationRequest<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<(), AuthorizationError>> + Send + 'a>> {
        Box::pin(async move {
            let Some(principal) = request.principal else {
                return Err(AuthorizationError::unauthenticated());
            };
            if self
                .roles
                .iter()
                .any(|required| principal.roles.iter().any(|role| role == required))
            {
                Ok(())
            } else {
                Err(AuthorizationError::forbidden())
            }
        })
    }
}

/// Require at least one matching scope.
#[derive(Debug, Clone)]
pub struct RequireScope {
    scopes: Vec<String>,
}

impl RequireScope {
    /// Require one scope.
    pub fn new(scope: impl Into<String>) -> Self {
        Self {
            scopes: vec![scope.into()],
        }
    }

    /// Require any of the listed scopes.
    pub fn any_of<I, S>(scopes: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            scopes: scopes.into_iter().map(Into::into).collect(),
        }
    }
}

impl Authorizer for RequireScope {
    fn authorize<'a>(
        &'a self,
        request: AuthorizationRequest<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<(), AuthorizationError>> + Send + 'a>> {
        Box::pin(async move {
            let Some(principal) = request.principal else {
                return Err(AuthorizationError::unauthenticated());
            };
            if self
                .scopes
                .iter()
                .any(|required| principal.scopes.iter().any(|scope| scope == required))
            {
                Ok(())
            } else {
                Err(AuthorizationError::forbidden())
            }
        })
    }
}

/// Middleware that enforces an [`Authorizer`].
pub struct Require<A> {
    authorizer: A,
    challenge: Option<HeaderValue>,
}

impl<A> Require<A> {
    /// Create authorization middleware for a policy.
    pub fn new(authorizer: A) -> Self {
        Self {
            authorizer,
            challenge: None,
        }
    }

    /// Add a `WWW-Authenticate` challenge to 401 responses.
    pub fn with_challenge(mut self, challenge: HeaderValue) -> Self {
        self.challenge = Some(challenge);
        self
    }
}

impl<S, A> Middleware<S> for Require<A>
where
    S: Send + Sync + 'static,
    A: Authorizer,
{
    fn call<'a>(&'a self, ctx: RequestContext<'a, S>, next: NextHttp<'a, S>) -> ResponseFuture<'a> {
        Box::pin(async move {
            let method = ctx.method().clone();
            let route_template = ctx.route().map(|route| route.template()).unwrap_or("");
            let result = {
                let principal = ctx.extensions().get::<Principal>();
                self.authorizer
                    .authorize(AuthorizationRequest {
                        method: &method,
                        path: ctx.path(),
                        route_template: (!route_template.is_empty()).then_some(route_template),
                        principal,
                        extensions: ctx.extensions(),
                    })
                    .await
            };
            match result {
                Ok(()) => next.run(ctx).await,
                Err(error) => authorization_error_response(error, self.challenge.as_ref()),
            }
        })
    }
}

fn authorization_error_response(
    error: AuthorizationError,
    challenge: Option<&HeaderValue>,
) -> crate::Response {
    let (status, title, detail) = match error {
        AuthorizationError::Unauthenticated { detail } => (
            StatusCode::UNAUTHORIZED,
            "Unauthorized",
            detail.unwrap_or_else(|| "authentication is required".to_owned()),
        ),
        AuthorizationError::Forbidden { detail } => (
            StatusCode::FORBIDDEN,
            "Forbidden",
            detail.unwrap_or_else(|| "authorization denied".to_owned()),
        ),
    };
    let mut response =
        crate::response::problem_response(&ProblemDetails::new(status, title).with_detail(detail));
    if status == StatusCode::UNAUTHORIZED
        && let Some(challenge) = challenge
    {
        response
            .headers_mut()
            .append(http::header::WWW_AUTHENTICATE, challenge.clone());
    }
    response
}
