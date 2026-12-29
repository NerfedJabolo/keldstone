//! Configurable `Alt-Svc` response advertisement middleware.

use std::time::Duration;

use http::header::{HeaderName, HeaderValue, InvalidHeaderValue};

use crate::layer::{Middleware, NextHttp, RequestContext, ResponseFuture};

const ALT_SVC: HeaderName = HeaderName::from_static("alt-svc");

/// Adds an application-configured `Alt-Svc` response header.
///
/// This is deliberately passive: it does not discover the public hostname,
/// UDP port, or certificate coverage. Deployments behind a proxy or load
/// balancer must supply the public routing contract themselves.
#[derive(Debug, Clone)]
pub struct AltSvc {
    value: HeaderValue,
}

impl AltSvc {
    /// Create an advertisement from a complete `Alt-Svc` value.
    pub fn new(value: impl AsRef<str>) -> Result<Self, InvalidHeaderValue> {
        Ok(Self {
            value: HeaderValue::from_str(value.as_ref())?,
        })
    }

    /// Advertise an HTTP/3 service on `port` with the given `ma` lifetime.
    pub fn h3(port: u16, max_age: Duration) -> Result<Self, InvalidHeaderValue> {
        Self::new(format!("h3=\":{port}\"; ma={}", max_age.as_secs()))
    }
}

impl<S> Middleware<S> for AltSvc
where
    S: Send + Sync + 'static,
{
    fn call<'a>(&'a self, ctx: RequestContext<'a, S>, next: NextHttp<'a, S>) -> ResponseFuture<'a> {
        Box::pin(async move {
            let mut response = next.run(ctx).await;
            response.headers_mut().insert(ALT_SVC, self.value.clone());
            response
        })
    }
}
