#![cfg(feature = "authorization")]

use http::HeaderValue;
use keldstone::{
    App, Ctx, Middleware, NextHttp, NoContent, Principal, RequestContext, Require,
    RequireAuthenticated, RequireRole, RequireScope, ResponseFuture,
};

use support::{TestServer, send};

mod support;

struct TestAuth;

impl<S> Middleware<S> for TestAuth
where
    S: Send + Sync + 'static,
{
    fn call<'a>(
        &'a self,
        mut ctx: RequestContext<'a, S>,
        next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move {
            let user = ctx
                .headers()
                .get("x-test-user")
                .and_then(|value| std::str::from_utf8(value).ok())
                .map(str::to_owned);
            if let Some(user) = user {
                let roles = ctx
                    .headers()
                    .get("x-test-role")
                    .and_then(|value| std::str::from_utf8(value).ok())
                    .map(|value| value.split(',').map(str::to_owned).collect::<Vec<_>>())
                    .unwrap_or_default();
                let scopes = ctx
                    .headers()
                    .get("x-test-scope")
                    .and_then(|value| std::str::from_utf8(value).ok())
                    .map(|value| value.split(',').map(str::to_owned).collect::<Vec<_>>())
                    .unwrap_or_default();
                ctx.extensions_mut()
                    .insert(Principal::new(user).with_roles(roles).with_scopes(scopes));
            }
            next.run(ctx).await
        })
    }
}

async fn ok(_ctx: Ctx<(), ()>) -> NoContent {
    NoContent
}

fn app<A>(authorizer: A) -> App<()>
where
    A: keldstone::Authorizer,
{
    let mut app = App::new(()).layer(TestAuth).layer(Require::new(authorizer));
    app.get("/").input::<()>().handle(ok).unwrap();
    app
}

#[tokio::test]
async fn role_guards_require_auth_and_matching_role() {
    let server = TestServer::start(app(RequireRole::new("admin"))).await;
    let response = send(server.addr, "GET", "/", &[], b"").await;
    assert_eq!(response.status, 401);

    let response = send(
        server.addr,
        "GET",
        "/",
        &[("X-Test-User", "alice"), ("X-Test-Role", "user")],
        b"",
    )
    .await;
    assert_eq!(response.status, 403);

    let response = send(
        server.addr,
        "GET",
        "/",
        &[("X-Test-User", "alice"), ("X-Test-Role", "admin")],
        b"",
    )
    .await;
    assert_eq!(response.status, 204);
    server.stop().await;
}

#[tokio::test]
async fn scope_guards_and_authentication_challenges() {
    let server = TestServer::start(app(RequireScope::new("read"))).await;
    let response = send(
        server.addr,
        "GET",
        "/",
        &[("X-Test-User", "alice"), ("X-Test-Scope", "write")],
        b"",
    )
    .await;
    assert_eq!(response.status, 403);
    let response = send(
        server.addr,
        "GET",
        "/",
        &[("X-Test-User", "alice"), ("X-Test-Scope", "read,write")],
        b"",
    )
    .await;
    assert_eq!(response.status, 204);
    server.stop().await;

    let mut app = App::new(()).layer(TestAuth).layer(
        Require::new(RequireAuthenticated)
            .with_challenge(HeaderValue::from_static("Bearer realm=\"api\"")),
    );
    app.get("/").input::<()>().handle(ok).unwrap();
    let server = TestServer::start(app).await;
    let response = send(server.addr, "GET", "/", &[], b"").await;
    assert_eq!(response.status, 401);
    assert_eq!(
        response.header("www-authenticate"),
        Some("Bearer realm=\"api\"")
    );
    server.stop().await;
}
