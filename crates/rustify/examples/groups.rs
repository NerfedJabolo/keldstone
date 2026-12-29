//! Route groups, middleware, and typed header/cookie inputs.
//!
//! ```sh
//! cargo run -p rustify-framework --example groups
//! curl -H 'x-request-id: req-1' -H 'Cookie: session=abc' \
//!   'http://127.0.0.1:8080/api/users/42?view=short'
//! ```

use std::error::Error;

use http::{HeaderName, HeaderValue};
use rustify::{
    App, Ctx, Input, Middleware, NextHttp, RequestContext, ResponseFuture, ServerConfig, Text,
};

struct Marker {
    header: &'static str,
    value: &'static str,
}

impl Marker {
    fn new(header: &'static str, value: &'static str) -> Self {
        Self { header, value }
    }
}

impl<S> Middleware<S> for Marker
where
    S: Send + Sync + 'static,
{
    fn call<'a>(&'a self, ctx: RequestContext<'a, S>, next: NextHttp<'a, S>) -> ResponseFuture<'a> {
        Box::pin(async move {
            let mut response = next.run(ctx).await;
            response.headers_mut().append(
                HeaderName::from_static(self.header),
                HeaderValue::from_static(self.value),
            );
            response
        })
    }
}

#[derive(Input)]
struct UserInput {
    #[input(path, rename = "id")]
    user_id: u32,
    #[input(query, in = ["short", "full"])]
    view: Option<String>,
    #[input(header = "x-request-id")]
    request_id: Option<String>,
    #[input(cookie = "session")]
    session: Option<String>,
}

async fn user(ctx: Ctx<UserInput, ()>) -> Text<String> {
    Text(format!(
        "user={} view={} request_id={} session={}",
        ctx.user_id,
        ctx.view.as_deref().unwrap_or("full"),
        ctx.request_id.as_deref().unwrap_or("none"),
        ctx.session.as_deref().unwrap_or("none"),
    ))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let addr = std::env::var("RUSTIFY_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());

    let mut app = App::new(()).layer(Marker::new("x-app-middleware", "applied"));
    app.group("/api", |api| {
        api.layer(Marker::new("x-group-middleware", "applied"));
        api.get("/users/{id}")
            .name("get_user")
            .input::<UserInput>()
            .handle(user)?;
        Ok(())
    })?;

    let (server, handle) = app.bind(addr, ServerConfig::default()).await?;
    println!("listening on http://{}", handle.local_addr());
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            handle.shutdown();
        }
    });
    server.serve().await?;
    Ok(())
}
