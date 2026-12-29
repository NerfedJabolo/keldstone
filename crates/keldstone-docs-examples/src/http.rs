//! Core HTTP, typed routes, sessions, CSRF, and static files.
//!
//! Backs the quick start in `docs/framework.md` and the
//! `docs/cookbook.md#sessions-csrf-and-auth` recipe.

use std::error::Error;
use std::path::Path;
use std::time::Duration;

use keldstone::sessions::{Key, MemorySessionStore, Session, Sessions};
use keldstone::testing::TestClient;
use keldstone::{
    App, Csrf, CsrfToken, Ctx, Input, Json, JsonSchema, NoContent, RawCtx, StaticFiles, Text,
};
use serde::Serialize;

/// Application state used by the core HTTP gallery.
pub struct CoreState {
    /// Greeting returned by the typed user route.
    pub greeting: String,
}

/// Path input for the typed user route.
#[derive(Input)]
pub struct UserInput {
    /// Path parameter.
    #[input(path)]
    pub id: u32,
    /// Optional query flag.
    #[input(query)]
    pub verbose: Option<bool>,
}

/// Response body for the typed user route.
#[derive(Serialize, JsonSchema)]
pub struct UserView {
    /// User id.
    pub id: u32,
    /// Greeting from application state.
    pub greeting: String,
    /// Whether the query flag was set.
    pub verbose: bool,
}

async fn user(ctx: Ctx<UserInput, CoreState>) -> Json<UserView> {
    Json(UserView {
        id: ctx.id,
        greeting: ctx.state().greeting.clone(),
        verbose: ctx.verbose.unwrap_or(false),
    })
}

async fn session_login(ctx: Ctx<(), CoreState>) -> NoContent {
    let session = ctx
        .extensions()
        .get::<Session>()
        .expect("the sessions layer is registered");
    session
        .set("user", "alice")
        .expect("session values serialize");
    NoContent
}

async fn session_me(ctx: Ctx<(), CoreState>) -> Text<String> {
    let session = ctx
        .extensions()
        .get::<Session>()
        .expect("the sessions layer is registered");
    Text(
        session
            .get::<String>("user")
            .unwrap_or_else(|| "anonymous".to_owned()),
    )
}

async fn session_rotate(ctx: Ctx<(), CoreState>) -> Text<String> {
    let session = ctx
        .extensions()
        .get::<Session>()
        .expect("the sessions layer is registered");
    session.regenerate();
    Text(session.id().to_owned())
}

async fn csrf_token(ctx: Ctx<(), CoreState>) -> Text<String> {
    let token = ctx
        .extensions()
        .get::<CsrfToken>()
        .expect("the CSRF layer is registered");
    Text(token.as_str().to_owned())
}

async fn form_echo(ctx: RawCtx<CoreState>) -> Text<String> {
    Text(String::from_utf8_lossy(&ctx.request.body).into_owned())
}

/// Build the core gallery application.
///
/// Mounts a typed route, session handlers, a CSRF-protected form group, and a
/// static file mount. `static_root` must exist before the app is built; the
/// file contents are read per request.
pub fn build_core_app(static_root: &Path) -> Result<App<CoreState>, Box<dyn Error>> {
    let sessions = Sessions::new(MemorySessionStore::new(), Key::from(&[21_u8; 64]))
        .cookie_name("sid")
        .secure(false)
        .ttl(Duration::from_secs(3600));
    let mut app = App::new(CoreState {
        greeting: "Hello from Keldstone".to_owned(),
    })
    .layer(sessions);

    app.get("/api/users/{id}")
        .input::<UserInput>()
        .operation_id("getUser")
        .handle(user)?;
    app.post("/session/login")
        .input::<()>()
        .handle(session_login)?;
    app.get("/session/me").input::<()>().handle(session_me)?;
    app.post("/session/rotate")
        .input::<()>()
        .handle(session_rotate)?;

    // Sessions must wrap CSRF. Scoping CSRF to one group keeps the typed and
    // session routes usable without a form token.
    app.group("/forms", |forms| {
        forms.layer(Csrf::new().form_field("_csrf"));
        forms.get("/token").input::<()>().handle(csrf_token)?;
        forms.post("/echo").handle_raw(form_echo)?;
        Ok(())
    })?;

    app.serve_static("/assets", StaticFiles::new(static_root)?)?;
    Ok(app)
}

fn cookie_pair(response: &keldstone::testing::TestResponse) -> Option<String> {
    response
        .header("set-cookie")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(str::to_owned)
}

/// Run the core HTTP, session, CSRF, and static-file demo.
pub async fn run() -> Result<String, Box<dyn Error>> {
    let directory = keldstone_testkit::TempDir::new("docs-http").map_err(std::io::Error::other)?;
    std::fs::write(directory.path().join("index.html"), "<h1>docs</h1>")?;
    let client = TestClient::new(build_core_app(directory.path())?);

    let user = client.get("/api/users/42?verbose=true").send().await?;
    if user.status().as_u16() != 200 {
        return Err(format!("typed route returned {}", user.status()).into());
    }
    let body: serde_json::Value = user.json()?;
    if body["id"] != 42 || body["greeting"] != "Hello from Keldstone" || body["verbose"] != true {
        return Err(format!("unexpected typed response: {body}").into());
    }

    let login = client.post("/session/login").send().await?;
    if login.status().as_u16() != 204 {
        return Err(format!("session login returned {}", login.status()).into());
    }
    let cookie = cookie_pair(&login).ok_or("session login did not set a cookie")?;
    let me = client
        .get("/session/me")
        .header("cookie", &cookie)
        .send()
        .await?;
    if me.text()? != "alice" {
        return Err(format!("session did not persist: {}", me.text()?).into());
    }
    let anonymous = client.get("/session/me").send().await?;
    if anonymous.text()? != "anonymous" {
        return Err("session leaked across requests".into());
    }

    let token = client.get("/forms/token").send().await?;
    if token.status().as_u16() != 200 {
        return Err(format!("CSRF token route returned {}", token.status()).into());
    }
    let csrf_cookie = cookie_pair(&token).ok_or("CSRF token did not set a session cookie")?;
    let csrf = token.text()?.to_owned();
    let form = format!("_csrf={csrf}&value=hello");
    let echoed = client
        .post("/forms/echo")
        .header("cookie", &csrf_cookie)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form.clone().into_bytes())
        .send()
        .await?;
    if echoed.status().as_u16() != 200 || echoed.text()? != form {
        return Err("CSRF-protected form did not echo its body".into());
    }
    let rejected = client
        .post("/forms/echo")
        .header("cookie", &csrf_cookie)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(b"_csrf=wrong&value=hello".to_vec())
        .send()
        .await?;
    if rejected.status().as_u16() != 403 {
        return Err(format!("invalid CSRF token returned {}", rejected.status()).into());
    }

    let asset = client.get("/assets/index.html").send().await?;
    if asset.status().as_u16() != 200 || asset.text()? != "<h1>docs</h1>" {
        return Err(format!("static asset returned {}", asset.status()).into());
    }
    let missing = client.get("/assets/missing.txt").send().await?;
    if missing.status().as_u16() != 404 {
        return Err(format!("missing static asset returned {}", missing.status()).into());
    }

    Ok("typed route, sessions, CSRF form token, and static files verified".to_owned())
}
