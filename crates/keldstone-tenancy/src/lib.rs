//! Optional tenant resolution middleware.

use keldstone::{
    Middleware, NextHttp, Principal, ProblemDetails, RequestContext, ResponseFuture,
    http::StatusCode,
};

/// A validated tenant identifier.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TenantId(String);

impl TenantId {
    /// Validate and wrap a tenant identifier.
    pub fn new(value: impl Into<String>) -> Result<Self, ProblemDetails> {
        let value = value.into();
        if value.is_empty()
            || value.len() > 128
            || !value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            return Err(
                ProblemDetails::new(StatusCode::BAD_REQUEST, "Invalid tenant")
                    .with_detail("tenant identifier is invalid"),
            );
        }
        Ok(Self(value))
    }

    /// Borrow the identifier.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Tenant extension inserted into typed request extensions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tenant(TenantId);

impl Tenant {
    /// Create a tenant extension.
    pub fn new(id: TenantId) -> Self {
        Self(id)
    }

    /// Borrow the tenant identifier.
    pub fn id(&self) -> &TenantId {
        &self.0
    }
}

/// Resolves a tenant from a request.
pub trait TenantResolver<S>: Send + Sync + 'static {
    /// Resolve the request tenant or return a Problem Details response.
    fn resolve(&self, ctx: &RequestContext<'_, S>) -> Result<TenantId, ProblemDetails>;
}

impl<S, F> TenantResolver<S> for F
where
    S: Send + Sync + 'static,
    F: Fn(&RequestContext<'_, S>) -> Result<TenantId, ProblemDetails> + Send + Sync + 'static,
{
    fn resolve(&self, ctx: &RequestContext<'_, S>) -> Result<TenantId, ProblemDetails> {
        self(ctx)
    }
}

/// Middleware that resolves and inserts a [`Tenant`] extension.
pub struct TenantLayer<R> {
    resolver: R,
}

/// Resolve a tenant from one request header.
pub struct HeaderTenant {
    header: String,
}

impl HeaderTenant {
    /// Create a resolver reading a header such as `x-tenant-id`.
    pub fn new(header: impl Into<String>) -> Self {
        Self {
            header: header.into().to_ascii_lowercase(),
        }
    }
}

impl<S: Send + Sync + 'static> TenantResolver<S> for HeaderTenant {
    fn resolve(&self, ctx: &RequestContext<'_, S>) -> Result<TenantId, ProblemDetails> {
        let value = ctx
            .headers()
            .get(self.header.as_str())
            .and_then(|value| std::str::from_utf8(value).ok())
            .ok_or_else(missing_tenant)?;
        TenantId::new(value)
    }
}

/// Resolve a tenant from the n-th non-empty raw path segment.
pub struct PathTenant {
    segment: usize,
}

impl PathTenant {
    /// Create a resolver for a zero-based path segment.
    pub fn new(segment: usize) -> Self {
        Self { segment }
    }
}

impl<S: Send + Sync + 'static> TenantResolver<S> for PathTenant {
    fn resolve(&self, ctx: &RequestContext<'_, S>) -> Result<TenantId, ProblemDetails> {
        let path = std::str::from_utf8(ctx.path()).map_err(|_| missing_tenant())?;
        let segment = path
            .split('/')
            .filter(|segment| !segment.is_empty())
            .nth(self.segment)
            .ok_or_else(missing_tenant)?;
        TenantId::new(segment)
    }
}

/// Resolve a tenant from one subdomain label beneath an explicit base domain.
pub struct SubdomainTenant {
    base_domain: String,
}

impl SubdomainTenant {
    /// Create a resolver for a single-label subdomain such as `acme.example.com`.
    pub fn new(base_domain: impl Into<String>) -> Self {
        Self {
            base_domain: base_domain.into().trim_matches('.').to_ascii_lowercase(),
        }
    }
}

impl<S: Send + Sync + 'static> TenantResolver<S> for SubdomainTenant {
    fn resolve(&self, ctx: &RequestContext<'_, S>) -> Result<TenantId, ProblemDetails> {
        let host = ctx
            .request()
            .authority()
            .and_then(|value| std::str::from_utf8(value).ok())
            .ok_or_else(missing_tenant)?;
        let host = host.split(':').next().unwrap_or(host).trim_end_matches('.');
        let host = host.to_ascii_lowercase();
        let suffix = format!(".{}", self.base_domain);
        let prefix = host.strip_suffix(&suffix).ok_or_else(missing_tenant)?;
        if prefix.is_empty() || prefix.contains('.') {
            return Err(missing_tenant());
        }
        TenantId::new(prefix)
    }
}

/// Resolve a tenant from a verified `Principal` claim.
pub struct ClaimTenant {
    claim: String,
}

impl ClaimTenant {
    /// Create a resolver for a claim such as `tenant_id`.
    pub fn new(claim: impl Into<String>) -> Self {
        Self {
            claim: claim.into(),
        }
    }
}

impl<S: Send + Sync + 'static> TenantResolver<S> for ClaimTenant {
    fn resolve(&self, ctx: &RequestContext<'_, S>) -> Result<TenantId, ProblemDetails> {
        let principal = ctx.extensions().get::<Principal>().ok_or_else(|| {
            ProblemDetails::new(StatusCode::UNAUTHORIZED, "Unauthorized")
                .with_detail("authenticated principal is required for tenant resolution")
        })?;
        let value = principal
            .claims
            .get(&self.claim)
            .and_then(|value| value.as_str())
            .ok_or_else(|| {
                ProblemDetails::new(StatusCode::FORBIDDEN, "Forbidden")
                    .with_detail("tenant claim is missing")
            })?;
        TenantId::new(value)
    }
}

fn missing_tenant() -> ProblemDetails {
    ProblemDetails::new(StatusCode::BAD_REQUEST, "Invalid tenant")
        .with_detail("tenant identifier is missing")
}

impl<R> TenantLayer<R> {
    /// Create a tenant layer from a resolver.
    pub fn new(resolver: R) -> Self {
        Self { resolver }
    }
}

impl<S, R> Middleware<S> for TenantLayer<R>
where
    S: Send + Sync + 'static,
    R: TenantResolver<S>,
{
    fn call<'a>(
        &'a self,
        mut ctx: RequestContext<'a, S>,
        next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        match self.resolver.resolve(&ctx) {
            Ok(id) => {
                ctx.extensions_mut().insert(Tenant::new(id));
                Box::pin(async move { next.run(ctx).await })
            }
            Err(problem) => {
                Box::pin(async move { keldstone::IntoResponse::into_response(problem) })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tenant_ids_are_validated() {
        assert_eq!(TenantId::new("acme").unwrap().as_str(), "acme");
        assert!(TenantId::new("").is_err());
        assert!(TenantId::new("acme/evil").is_err());
    }
}
