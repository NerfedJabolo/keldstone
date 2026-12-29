//! Request-scoped service layer.

use keldstone::{
    IntoResponse, Middleware, NextHttp, ProblemDetails, RequestContext, ResponseFuture,
};

use crate::{MissingService, ServiceMap};

/// Services created for one request and dropped when its response completes.
#[derive(Clone, Default)]
pub struct RequestScope {
    services: ServiceMap,
}

impl RequestScope {
    /// Create an empty request scope.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add or replace one request-scoped service.
    pub fn with<T: Send + Sync + 'static>(&mut self, service: T) {
        self.services = self.services.with(service);
    }

    /// Borrow one request-scoped service.
    pub fn get<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.services.get()
    }

    /// Require one request-scoped service.
    pub fn require<T: Send + Sync + 'static>(&self) -> Result<&T, MissingService> {
        self.services.require()
    }
}

/// Middleware that creates a [`RequestScope`] and inserts it into extensions.
pub struct ScopeLayer<F> {
    init: F,
}

impl<F> ScopeLayer<F> {
    /// Create a scope layer from a per-request initializer.
    pub fn new(init: F) -> Self {
        Self { init }
    }
}

impl<S, F> Middleware<S> for ScopeLayer<F>
where
    S: Send + Sync + 'static,
    F: Fn(&RequestContext<'_, S>, &mut RequestScope) -> Result<(), ProblemDetails>
        + Send
        + Sync
        + 'static,
{
    fn call<'a>(
        &'a self,
        mut ctx: RequestContext<'a, S>,
        next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        let mut scope = RequestScope::new();
        if let Err(problem) = (self.init)(&ctx, &mut scope) {
            return Box::pin(async move { IntoResponse::into_response(problem) });
        }
        ctx.extensions_mut().insert(scope);
        Box::pin(async move { next.run(ctx).await })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AppContext;
    use keldstone::{App, Ctx, Json, JsonSchema, ProblemDetails};
    use serde::Serialize;

    #[derive(Serialize, JsonSchema)]
    struct Seen {
        tenant: String,
    }

    async fn seen(ctx: Ctx<(), AppContext<()>>) -> Json<Seen> {
        let tenant = ctx
            .extensions()
            .get::<RequestScope>()
            .and_then(|scope| scope.get::<String>())
            .cloned()
            .unwrap_or_else(|| "missing".to_owned());
        Json(Seen { tenant })
    }

    #[tokio::test]
    async fn request_scope_is_isolated_and_rejects_cleanly() {
        let mut app = App::new(AppContext::new(()));
        app = app.layer(ScopeLayer::new(
            |ctx: &keldstone::RequestContext<'_, AppContext<()>>, scope: &mut RequestScope| {
                let Some(tenant) = ctx.headers().get("x-tenant") else {
                    return Err(ProblemDetails::new(
                        keldstone::http::StatusCode::BAD_REQUEST,
                        "Bad Request",
                    ));
                };
                scope.with(String::from_utf8_lossy(tenant).into_owned());
                Ok(())
            },
        ));
        app.get("/seen").input::<()>().handle(seen).unwrap();
        let client = app.test_client();
        let first = client
            .get("/seen")
            .header("x-tenant", "acme")
            .send()
            .await
            .unwrap();
        assert!(first.text().unwrap().contains("acme"));
        let second = client
            .get("/seen")
            .header("x-tenant", "beta")
            .send()
            .await
            .unwrap();
        assert!(second.text().unwrap().contains("beta"));
        let missing = client.get("/seen").send().await.unwrap();
        assert_eq!(missing.status(), keldstone::http::StatusCode::BAD_REQUEST);
    }
}
