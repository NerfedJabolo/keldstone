//! Session authentication, localized auth mail, login lockout, and step-up.
//!
//! Backs `docs/cookbook.md#sessions-csrf-and-auth`,
//! `docs/integrations.md#session-accounts-and-email-flows`, and the lockout and
//! step-up sections of the `keldstone-auth-session` README.

use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use keldstone::cookies::CookieManager;
use keldstone::sessions::{Key, MemorySessionStore, Sessions};
use keldstone::testing::TestClient;
use keldstone::{App, Ctx, Json, JsonSchema};
use keldstone_auth_session::{
    AuthConfig, AuthError, AuthRouter, AuthService, LoginThrottleConfig, MailAuthMailer,
    MemoryAuthStore, MemoryLoginLockoutStore,
};
use keldstone_clock::ManualClock;
use keldstone_i18n::{Catalog, Locale, LocaleMiddleware};
use keldstone_mail::{Mailer, MemoryTransport};
use serde::Serialize;
use serde_json::json;

/// Shared pieces of the authentication demo.
pub struct AuthParts {
    /// The account service.
    pub service: Arc<AuthService<MemoryAuthStore>>,
    /// Capture transport used for authentication email.
    pub mail: MemoryTransport,
    /// Deterministic clock used for lockout and step-up expiry.
    pub clock: Arc<ManualClock>,
    /// Localization catalog for email copy and error details.
    pub catalog: Arc<Catalog>,
}

/// Captured state for an authentication application.
pub struct AuthFixture {
    /// Application with the auth router and a step-up protected route.
    pub app: App<()>,
    /// The account service shared by the router and guards.
    pub service: Arc<AuthService<MemoryAuthStore>>,
    /// Capture transport for authentication email.
    pub mail: MemoryTransport,
    /// Deterministic clock.
    pub clock: Arc<ManualClock>,
    /// Localization catalog.
    pub catalog: Arc<Catalog>,
}

/// Response body for the sensitive route.
#[derive(Serialize, JsonSchema)]
pub struct SensitiveResponse {
    /// Always true when the guard allows the request.
    pub ok: bool,
}

async fn sensitive(_ctx: Ctx<(), ()>) -> Result<Json<SensitiveResponse>, AuthError> {
    Ok(Json(SensitiveResponse { ok: true }))
}

/// Create the auth components with capture mail, lockout, and a locale catalog.
pub fn auth_parts() -> AuthParts {
    let clock = Arc::new(ManualClock::unix_epoch());
    let mail = MemoryTransport::new();
    let mailer = Mailer::new(mail.clone()).with_default_from("no-reply@example.test");

    let english = Locale::new("en").expect("valid locale");
    let french = Locale::new("fr").expect("valid locale");
    let catalog = Arc::new(
        Catalog::new(english.clone())
            .with_message(
                english.clone(),
                "auth.email.verify.subject",
                "Verify your email",
            )
            .with_message(
                english.clone(),
                "auth.email.verify.body",
                "Open {url} to verify this address.",
            )
            .with_message(
                french.clone(),
                "auth.email.verify.subject",
                "Vérifiez votre adresse e-mail",
            )
            .with_message(
                french,
                "auth.email.verify.body",
                "Ouvrez {url} pour vérifier cette adresse.",
            ),
    );

    let service = Arc::new(
        AuthService::new(MemoryAuthStore::new())
            .with_config(AuthConfig {
                public_url: "http://example.test".to_owned(),
                secure_cookies: false,
                step_up_ttl: Duration::from_secs(300),
                ..AuthConfig::default()
            })
            .with_clock(clock.clone())
            .with_login_throttle(
                MemoryLoginLockoutStore::new(),
                LoginThrottleConfig::new(3, Duration::from_secs(60), Duration::from_secs(120)),
            )
            .with_mailer(MailAuthMailer::new(mailer))
            .with_i18n(Arc::clone(&catalog)),
    );

    AuthParts {
        service,
        mail,
        clock,
        catalog,
    }
}

/// Build an authentication app without the extra step-up route.
pub fn auth_app(parts: &AuthParts) -> Result<App<()>, Box<dyn Error>> {
    let router = AuthRouter::new(Arc::clone(&parts.service));
    let sessions = Sessions::new(MemorySessionStore::new(), Key::from(&[31_u8; 64]))
        .secure(false)
        .ttl(Duration::from_secs(3600));
    let mut app = App::new(())
        .layer(LocaleMiddleware::from_catalog(parts.catalog.as_ref()))
        .layer(CookieManager::new())
        .layer(sessions)
        .layer(router.layer());
    router.mount(&mut app)?;
    Ok(app)
}

/// Build the authentication gallery app.
///
/// The app exposes the standard `/auth` routes plus `POST /sensitive`, which
/// requires a recent step-up re-authentication.
pub fn auth_fixture() -> Result<AuthFixture, Box<dyn Error>> {
    let parts = auth_parts();
    let mut app = auth_app(&parts)?;
    app.post("/sensitive")
        .input::<()>()
        .guard(parts.service.step_up_guard())
        .handle(sensitive)?;
    Ok(AuthFixture {
        app,
        service: parts.service,
        mail: parts.mail,
        clock: parts.clock,
        catalog: parts.catalog,
    })
}

fn cookie_pair(response: &keldstone::testing::TestResponse) -> Option<String> {
    response
        .header("set-cookie")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(str::to_owned)
}

/// Run the complete offline authentication demo and return a summary.
pub async fn run() -> Result<String, Box<dyn Error>> {
    let fixture = auth_fixture()?;
    let client = TestClient::new(fixture.app);

    let response = client
        .post("/auth/register")
        .header("Accept-Language", "fr;q=0.9, en;q=0.4")
        .json(&json!({"email": "alice@example.com", "password": "password123"}))?
        .send()
        .await?;
    if response.status().as_u16() != 200 {
        return Err(format!(
            "register failed: {}",
            String::from_utf8_lossy(response.body())
        )
        .into());
    }

    let sent = fixture.mail.sent();
    if sent.len() != 1 {
        return Err(format!("expected one captured auth email, got {}", sent.len()).into());
    }
    if sent[0].subject != "Vérifiez votre adresse e-mail" {
        return Err(format!("unexpected localized subject: {}", sent[0].subject).into());
    }
    if !sent[0]
        .text
        .as_deref()
        .is_some_and(|body| body.contains("/auth/verify-email?token="))
    {
        return Err("verification email did not contain the action URL".into());
    }

    for _ in 0..3 {
        let response = client
            .post("/auth/login")
            .json(&json!({"email": "alice@example.com", "password": "wrong-password"}))?
            .send()
            .await?;
        if response.status().as_u16() != 401 {
            return Err(format!("expected failed login, got {}", response.status()).into());
        }
    }
    let response = client
        .post("/auth/login")
        .json(&json!({"email": "alice@example.com", "password": "password123"}))?
        .send()
        .await?;
    if response.status().as_u16() != 429 {
        return Err(format!("expected lockout, got {}", response.status()).into());
    }
    if response.header("retry-after").is_none() {
        return Err("lockout response was missing Retry-After".into());
    }

    fixture.clock.advance(Duration::from_secs(121));
    let response = client
        .post("/auth/login")
        .json(&json!({"email": "alice@example.com", "password": "password123"}))?
        .send()
        .await?;
    if response.status().as_u16() != 200 {
        return Err(format!("login after lockout failed: {}", response.status()).into());
    }
    let cookie = cookie_pair(&response).ok_or("login did not set a session cookie")?;

    let response = client
        .post("/sensitive")
        .header("cookie", &cookie)
        .send()
        .await?;
    if response.status().as_u16() != 403 {
        return Err(format!(
            "step-up guard allowed an unstepped-up session: {}",
            response.status()
        )
        .into());
    }
    let response = client
        .post("/auth/step-up")
        .header("cookie", &cookie)
        .json(&json!({"password": "wrong-password"}))?
        .send()
        .await?;
    if response.status().as_u16() != 401 {
        return Err(format!("wrong step-up password returned {}", response.status()).into());
    }
    let response = client
        .post("/auth/step-up")
        .header("cookie", &cookie)
        .json(&json!({"password": "password123"}))?
        .send()
        .await?;
    if response.status().as_u16() != 200 {
        return Err(format!(
            "step-up failed: {}",
            String::from_utf8_lossy(response.body())
        )
        .into());
    }
    let response = client
        .post("/sensitive")
        .header("cookie", &cookie)
        .send()
        .await?;
    if response.status().as_u16() != 200 {
        return Err(format!("step-up did not authorize the route: {}", response.status()).into());
    }

    Ok("auth router, localized capture mail, lockout, and step-up verified".to_owned())
}
