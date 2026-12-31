use std::sync::Arc;
use std::time::Duration;

use keldstone::cookies::CookieManager;
use keldstone::sessions::{Key, MemorySessionStore, Session, Sessions};
use keldstone::testing::TestClient;
use keldstone::{App, Ctx, Json, NoContent};
use keldstone_clock::ManualClock;
use serde_json::json;

use crate::{
    AuthConfig, AuthEmail, AuthError, AuthMailFuture, AuthMailer, AuthRouter, AuthService,
    LoginThrottleConfig, MemoryAuthStore, MemoryLoginLockoutStore, UserResponse,
};

fn service() -> AuthService<MemoryAuthStore> {
    AuthService::new(MemoryAuthStore::new()).with_config(AuthConfig {
        public_url: "http://example.test".to_owned(),
        secure_cookies: false,
        ..AuthConfig::default()
    })
}

fn cookie_pair(response: &keldstone::testing::TestResponse) -> String {
    response
        .header("set-cookie")
        .expect("set-cookie header")
        .to_str()
        .expect("ascii cookie")
        .split(';')
        .next()
        .expect("cookie pair")
        .to_owned()
}

fn throttled_service(
    clock: Arc<ManualClock>,
    config: LoginThrottleConfig,
) -> AuthService<MemoryAuthStore> {
    AuthService::new(MemoryAuthStore::new())
        .with_config(AuthConfig {
            public_url: "http://example.test".to_owned(),
            secure_cookies: false,
            ..AuthConfig::default()
        })
        .with_clock(clock)
        .with_login_throttle(MemoryLoginLockoutStore::new(), config)
}

fn auth_app(service: Arc<AuthService<MemoryAuthStore>>) -> App<()> {
    let router = AuthRouter::new(Arc::clone(&service));
    let sessions = Sessions::new(MemorySessionStore::new(), Key::from(&[9_u8; 64]))
        .secure(false)
        .ttl(Duration::from_secs(3600));
    let guard = service.step_up_guard();
    let mut app = App::new(())
        .layer(CookieManager::new())
        .layer(sessions)
        .layer(router.layer());
    router.mount(&mut app).expect("mount auth routes");
    app.get("/sensitive")
        .input::<()>()
        .guard(guard)
        .handle(|_ctx: Ctx<(), ()>| async move {
            Ok::<_, AuthError>(Json(SensitiveResponse { ok: true }))
        })
        .expect("sensitive route");
    app
}

fn auth_test_client(service: Arc<AuthService<MemoryAuthStore>>) -> TestClient<()> {
    TestClient::new(auth_app(service))
}

fn assert_sensitive_headers(response: &keldstone::testing::TestResponse) {
    assert_eq!(response.header_str("cache-control"), Some("no-store"));
    assert_eq!(response.header_str("pragma"), Some("no-cache"));
    assert_eq!(
        response.header_str("x-content-type-options"),
        Some("nosniff")
    );
}

#[tokio::test]
async fn auth_routes_send_sensitive_responses_with_no_store_headers() {
    let service = Arc::new(service());
    let client = auth_test_client(Arc::clone(&service));

    let response = client
        .post("/auth/register")
        .json(&json!({"email": "headers@example.com", "password": "password123"}))
        .expect("register json")
        .send()
        .await
        .expect("register");
    assert_eq!(response.status().as_u16(), 200);
    assert_eq!(
        response.header_str("content-type"),
        Some("application/json")
    );
    assert_sensitive_headers(&response);

    let response = client
        .post("/auth/register")
        .json(&json!({"email": "headers@example.com", "password": "password123"}))
        .expect("duplicate register json")
        .send()
        .await
        .expect("duplicate register");
    assert_eq!(response.status().as_u16(), 409);
    assert_sensitive_headers(&response);

    let response = client
        .post("/auth/login")
        .json(&json!({"email": "headers@example.com", "password": "password123"}))
        .expect("login json")
        .send()
        .await
        .expect("login");
    assert_eq!(response.status().as_u16(), 200);
    assert_eq!(
        response.header_str("content-type"),
        Some("application/json")
    );
    assert_sensitive_headers(&response);
    let session_cookie = cookie_pair(&response);

    let response = client
        .get("/auth/me")
        .header("Cookie", &session_cookie)
        .send()
        .await
        .expect("me");
    assert_eq!(response.status().as_u16(), 200);
    assert_eq!(
        response.header_str("content-type"),
        Some("application/json")
    );
    assert_sensitive_headers(&response);

    let response = client
        .get("/auth/me")
        .send()
        .await
        .expect("unauthenticated me");
    assert_eq!(response.status().as_u16(), 401);
    assert_sensitive_headers(&response);

    let response = client
        .post("/auth/logout")
        .header("Cookie", &session_cookie)
        .send()
        .await
        .expect("logout");
    assert_eq!(response.status().as_u16(), 204);
    assert_sensitive_headers(&response);
}

fn email_token(email: &AuthEmail) -> String {
    email
        .text
        .split("token=")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .expect("token in authentication email")
        .to_owned()
}

fn take_emails(emails: &Arc<std::sync::Mutex<Vec<AuthEmail>>>) -> Vec<AuthEmail> {
    std::mem::take(&mut *emails.lock().expect("mail lock"))
}

#[tokio::test]
async fn login_lockout_threshold_lock_expiry_and_success_reset() {
    let clock = Arc::new(ManualClock::unix_epoch());
    let service = throttled_service(
        Arc::clone(&clock),
        LoginThrottleConfig::new(3, Duration::from_secs(60), Duration::from_secs(120)),
    );
    service
        .register("alice@example.com", "password123")
        .await
        .expect("register");

    for _ in 0..3 {
        let error = service
            .login("alice@example.com", "wrong-password")
            .await
            .expect_err("invalid credentials");
        assert_eq!(error.status().as_u16(), 401);
        assert!(error.retry_after().is_none());
    }
    let error = service
        .login("alice@example.com", "password123")
        .await
        .expect_err("locked");
    assert_eq!(error.status().as_u16(), 429);
    assert_eq!(error.retry_after(), Some(120));

    clock.advance(Duration::from_secs(119));
    let error = service
        .login("alice@example.com", "password123")
        .await
        .expect_err("still locked");
    assert_eq!(error.status().as_u16(), 429);
    assert_eq!(error.retry_after(), Some(1));

    clock.advance(Duration::from_secs(2));
    assert!(
        service
            .login("alice@example.com", "password123")
            .await
            .is_ok()
    );

    // A successful login clears the failures; the threshold needs three new
    // failures again.
    for _ in 0..3 {
        let error = service
            .login("alice@example.com", "wrong-password")
            .await
            .expect_err("invalid credentials after reset");
        assert_eq!(error.status().as_u16(), 401);
    }
    let error = service
        .login("alice@example.com", "password123")
        .await
        .expect_err("locked again");
    assert_eq!(error.status().as_u16(), 429);
}

#[tokio::test]
async fn login_lockout_observation_window_expires_old_failures() {
    let clock = Arc::new(ManualClock::unix_epoch());
    let service = throttled_service(
        Arc::clone(&clock),
        LoginThrottleConfig::new(3, Duration::from_secs(30), Duration::from_secs(120)),
    );
    service
        .register("alice@example.com", "password123")
        .await
        .expect("register");

    for _ in 0..2 {
        let error = service
            .login("alice@example.com", "wrong-password")
            .await
            .expect_err("invalid credentials");
        assert_eq!(error.status().as_u16(), 401);
    }
    clock.advance(Duration::from_secs(31));
    for _ in 0..3 {
        let error = service
            .login("alice@example.com", "wrong-password")
            .await
            .expect_err("failures in a fresh window");
        assert_eq!(error.status().as_u16(), 401);
    }
    let error = service
        .login("alice@example.com", "password123")
        .await
        .expect_err("locked after fresh-window failures");
    assert_eq!(error.status().as_u16(), 429);
}

#[tokio::test]
async fn login_lockout_is_indistinguishable_for_unknown_accounts() {
    let service = throttled_service(
        Arc::new(ManualClock::unix_epoch()),
        LoginThrottleConfig::new(2, Duration::from_secs(60), Duration::from_secs(120)),
    );
    service
        .register("alice@example.com", "password123")
        .await
        .expect("register");
    for _ in 0..2 {
        let _ = service.login("ghost@example.com", "wrong-password").await;
        let _ = service.login("alice@example.com", "wrong-password").await;
    }
    let ghost = service
        .login("ghost@example.com", "wrong-password")
        .await
        .expect_err("unknown account locked");
    let known = service
        .login("alice@example.com", "wrong-password")
        .await
        .expect_err("known account locked");
    assert_eq!(ghost, known);
    assert_eq!(ghost.status().as_u16(), 429);
}

#[cfg(feature = "audit")]
#[tokio::test]
async fn lockout_audit_events_contain_no_credentials() {
    use keldstone_audit::MemoryAuditSink;

    let sink = MemoryAuditSink::new(64);
    let service = throttled_service(
        Arc::new(ManualClock::unix_epoch()),
        LoginThrottleConfig::new(2, Duration::from_secs(60), Duration::from_secs(120)),
    )
    .with_audit(sink.clone());
    service
        .register("alice@example.com", "password123")
        .await
        .expect("register");
    for _ in 0..2 {
        let _ = service.login("alice@example.com", "wrong-password").await;
    }
    let _ = service.login("alice@example.com", "wrong-password").await;
    let events = sink.snapshot();
    assert!(
        events
            .iter()
            .any(|event| event.action == "auth.login.lockout")
    );
    assert!(
        events
            .iter()
            .any(|event| event.action == "auth.login.locked")
    );
    let encoded = serde_json::to_string(&events).expect("encode audit events");
    assert!(!encoded.contains("alice@example.com"));
    assert!(!encoded.contains("password123"));
    assert!(!encoded.contains("wrong-password"));
}

#[derive(serde::Serialize, schemars::JsonSchema)]
struct SensitiveResponse {
    ok: bool,
}

#[tokio::test]
async fn step_up_guard_requires_recent_reauth_and_clears_on_sign_in() {
    let clock = Arc::new(ManualClock::unix_epoch());
    let clock_handle = Arc::clone(&clock);
    let service = AuthService::new(MemoryAuthStore::new())
        .with_config(AuthConfig {
            public_url: "http://example.test".to_owned(),
            secure_cookies: false,
            step_up_ttl: Duration::from_secs(300),
            ..AuthConfig::default()
        })
        .with_clock(clock);
    let router = AuthRouter::new(Arc::new(service.clone()));
    let sessions = Sessions::new(MemorySessionStore::new(), Key::from(&[11_u8; 64]))
        .secure(false)
        .ttl(Duration::from_secs(3600));
    let guard = service.step_up_guard();
    let mut app = App::new(())
        .layer(CookieManager::new())
        .layer(sessions)
        .layer(router.layer());
    router.mount(&mut app).expect("mount auth routes");
    app.get("/sensitive")
        .input::<()>()
        .guard(guard)
        .handle(|_ctx: Ctx<(), ()>| async move {
            Ok::<_, AuthError>(Json(SensitiveResponse { ok: true }))
        })
        .expect("sensitive route");
    app.get("/rotate")
        .input::<()>()
        .handle(|ctx: Ctx<(), ()>| async move {
            let session = ctx
                .extensions()
                .get::<Session>()
                .cloned()
                .ok_or_else(AuthError::unauthenticated)?;
            session.regenerate();
            Ok::<_, AuthError>(NoContent)
        })
        .expect("rotate route");
    let client = TestClient::new(app);

    let response = client
        .post("/auth/register")
        .json(&json!({"email":"alice@example.com","password":"password123"}))
        .expect("register json")
        .send()
        .await
        .expect("register");
    assert_eq!(response.status().as_u16(), 200);

    let response = client
        .post("/auth/login")
        .json(&json!({"email":"alice@example.com","password":"password123"}))
        .expect("login json")
        .send()
        .await
        .expect("login");
    assert_eq!(response.status().as_u16(), 200);
    let mut session_cookie = cookie_pair(&response);

    let response = client
        .get("/sensitive")
        .header("Cookie", &session_cookie)
        .send()
        .await
        .expect("sensitive without step-up");
    assert_eq!(response.status().as_u16(), 403);

    let response = client
        .post("/auth/step-up")
        .header("Cookie", &session_cookie)
        .json(&json!({"password":"wrong-password"}))
        .expect("step-up json")
        .send()
        .await
        .expect("wrong step-up");
    assert_eq!(response.status().as_u16(), 401);

    let response = client
        .post("/auth/step-up")
        .header("Cookie", &session_cookie)
        .json(&json!({"password":"password123"}))
        .expect("step-up json")
        .send()
        .await
        .expect("step-up");
    assert_eq!(response.status().as_u16(), 200);
    let response = client
        .get("/sensitive")
        .header("Cookie", &session_cookie)
        .send()
        .await
        .expect("sensitive after step-up");
    assert_eq!(response.status().as_u16(), 200);

    // An explicit session rotation preserves the step-up marker.
    let response = client
        .get("/rotate")
        .header("Cookie", &session_cookie)
        .send()
        .await
        .expect("rotate session");
    assert_eq!(response.status().as_u16(), 204);
    session_cookie = cookie_pair(&response);
    let response = client
        .get("/sensitive")
        .header("Cookie", &session_cookie)
        .send()
        .await
        .expect("sensitive after explicit rotation");
    assert_eq!(response.status().as_u16(), 200);

    clock_handle.advance(Duration::from_secs(301));
    let response = client
        .get("/sensitive")
        .header("Cookie", &session_cookie)
        .send()
        .await
        .expect("sensitive after step-up expiry");
    assert_eq!(response.status().as_u16(), 403);

    let response = client
        .post("/auth/step-up")
        .header("Cookie", &session_cookie)
        .json(&json!({"password":"password123"}))
        .expect("step-up json")
        .send()
        .await
        .expect("recent step-up");
    assert_eq!(response.status().as_u16(), 200);
    let response = client
        .get("/sensitive")
        .header("Cookie", &session_cookie)
        .send()
        .await
        .expect("sensitive after re-auth");
    assert_eq!(response.status().as_u16(), 200);

    // Signing in again rotates the session and deliberately clears the
    // step-up marker; it must not carry over to the new sign-in.
    let response = client
        .post("/auth/login")
        .header("Cookie", &session_cookie)
        .json(&json!({"email":"alice@example.com","password":"password123"}))
        .expect("login json")
        .send()
        .await
        .expect("login again");
    assert_eq!(response.status().as_u16(), 200);
    let new_cookie = cookie_pair(&response);
    assert_ne!(new_cookie, session_cookie);
    let response = client
        .get("/sensitive")
        .header("Cookie", &new_cookie)
        .send()
        .await
        .expect("sensitive after new sign-in");
    assert_eq!(response.status().as_u16(), 403);
}

#[tokio::test]
async fn email_verification_reset_and_remember_tokens_round_trip() {
    let service = service();
    let user = service
        .register("Alice@Example.com", "password123")
        .await
        .expect("register");
    assert_eq!(user.email, "alice@example.com");
    assert!(!user.email_verified);
    assert!(
        service
            .register("alice@example.com", "password123")
            .await
            .is_err()
    );
    assert!(
        service
            .login("alice@example.com", "password123")
            .await
            .is_ok()
    );
    assert!(service.login("alice@example.com", "wrong").await.is_err());

    let verify = service
        .request_email_verification("alice@example.com")
        .await
        .expect("request verification")
        .expect("token");
    let verified = service.verify_email(&verify).await.expect("verify");
    assert!(verified.email_verified);
    assert!(service.verify_email(&verify).await.is_err());

    let remember = service
        .issue_remember(&verified.id)
        .await
        .expect("remember");
    let remembered = service
        .consume_remember(&remember)
        .await
        .expect("consume remember")
        .expect("remembered user");
    assert_eq!(remembered.id, verified.id);
    assert!(
        service
            .consume_remember(&remember)
            .await
            .expect("second consume")
            .is_none()
    );

    let reset = service
        .request_password_reset("alice@example.com")
        .await
        .expect("request reset")
        .expect("reset token");
    service
        .reset_password(&reset, "new-password-456")
        .await
        .expect("reset password");
    assert!(
        service
            .login("alice@example.com", "password123")
            .await
            .is_err()
    );
    assert!(
        service
            .login("alice@example.com", "new-password-456")
            .await
            .is_ok()
    );
    assert!(
        service
            .consume_remember(&remember)
            .await
            .expect("remember after reset")
            .is_none()
    );
}

#[tokio::test]
async fn external_identities_create_link_and_do_not_silently_link_existing_email() {
    let service = service();
    let created = service
        .external_login("oidc", "subject-1", Some("bob@example.com"), true)
        .await
        .expect("create external user");
    assert!(created.email_verified);
    let same = service
        .external_login("oidc", "subject-1", Some("bob@example.com"), true)
        .await
        .expect("existing identity");
    assert_eq!(same.id, created.id);

    let password_user = service
        .register("carol@example.com", "password123")
        .await
        .expect("register");
    assert!(
        service
            .external_login("oidc", "subject-2", Some("carol@example.com"), true)
            .await
            .is_err()
    );

    let linking = service.with_config(AuthConfig {
        auto_link_verified_email: true,
        ..AuthConfig::default()
    });
    let linked = linking
        .external_login("oidc", "subject-2", Some("carol@example.com"), true)
        .await
        .expect("explicit auto-link configuration");
    assert_eq!(linked.id, password_user.id);
    assert!(
        linking
            .external_login("oidc", "subject-3", Some("dave@example.com"), false)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn auth_routes_login_me_and_remember_cookie() {
    let store = MemoryAuthStore::new();
    let service = AuthService::new(store.clone()).with_config(AuthConfig {
        public_url: "http://example.test".to_owned(),
        secure_cookies: false,
        remember_ttl: Duration::from_secs(600),
        ..AuthConfig::default()
    });
    let router = AuthRouter::new(Arc::new(service));
    let sessions = Sessions::new(MemorySessionStore::new(), Key::from(&[9_u8; 64]))
        .secure(false)
        .ttl(Duration::from_secs(600));
    let mut app = App::new(())
        .layer(CookieManager::new())
        .layer(sessions)
        .layer(router.layer());
    router.mount(&mut app).expect("mount auth routes");
    let client = TestClient::new(app);

    let response = client
        .post("/auth/register")
        .json(&json!({"email":"alice@example.com","password":"password123"}))
        .expect("register json")
        .send()
        .await
        .expect("register");
    assert_eq!(response.status().as_u16(), 200);

    let response = client
        .post("/auth/login")
        .json(&json!({
            "email": "alice@example.com",
            "password": "password123",
            "remember": true
        }))
        .expect("login json")
        .send()
        .await
        .expect("login");
    assert_eq!(response.status().as_u16(), 200);
    let session_cookie = cookie_pair(&response);
    let cookies: Vec<String> = response
        .headers()
        .iter()
        .filter(|(name, _)| name.as_str() == "set-cookie")
        .map(|(_, value)| {
            value
                .to_str()
                .expect("cookie")
                .split(';')
                .next()
                .expect("pair")
                .to_owned()
        })
        .collect();
    let remember_cookie = cookies
        .into_iter()
        .find(|cookie| cookie.starts_with("keldstone_remember="))
        .expect("remember cookie");

    let response = client
        .get("/auth/me")
        .header("Cookie", &session_cookie)
        .send()
        .await
        .expect("me");
    assert_eq!(response.status().as_u16(), 200);
    let me: UserResponse = response.json().expect("me json");
    assert_eq!(me.email, "alice@example.com");

    let response = client
        .get("/auth/me")
        .header("Cookie", &remember_cookie)
        .send()
        .await
        .expect("remember me");
    assert_eq!(response.status().as_u16(), 200);
    let me: UserResponse = response.json().expect("me json");
    assert_eq!(me.email, "alice@example.com");

    let response = client
        .post("/auth/logout")
        .header("Cookie", &session_cookie)
        .send()
        .await
        .expect("logout");
    assert_eq!(response.status().as_u16(), 204);
    let response = client
        .get("/auth/me")
        .header("Cookie", &session_cookie)
        .send()
        .await
        .expect("me after logout");
    assert_eq!(response.status().as_u16(), 401);
}

struct CaptureMailer;

impl AuthMailer for CaptureMailer {
    fn send<'a>(&'a self, _email: AuthEmail) -> AuthMailFuture<'a> {
        Box::pin(async { Ok(()) })
    }
}

#[test]
fn mailer_trait_is_object_safe() {
    let mailer: Arc<dyn AuthMailer> = Arc::new(CaptureMailer);
    let _ = mailer;
}

struct RecordingMailer(Arc<std::sync::Mutex<Vec<AuthEmail>>>);

impl AuthMailer for RecordingMailer {
    fn send<'a>(&'a self, email: AuthEmail) -> AuthMailFuture<'a> {
        self.0.lock().expect("mail lock").push(email);
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn default_auth_emails_keep_english_copy_without_templates() {
    let emails = Arc::new(std::sync::Mutex::new(Vec::new()));
    let service = service().with_mailer(RecordingMailer(Arc::clone(&emails)));
    service
        .register("english@example.com", "password123")
        .await
        .expect("register");
    let token = service
        .request_password_reset("english@example.com")
        .await
        .expect("request reset")
        .expect("token");

    let emails = emails.lock().expect("mail lock");
    assert_eq!(emails.len(), 1);
    assert_eq!(emails[0].to, "english@example.com");
    assert_eq!(emails[0].subject, "Reset your password");
    assert_eq!(
        emails[0].text,
        format!(
            "Open http://example.test/auth/password/reset?token={token} to reset this password."
        )
    );
}

#[cfg(feature = "i18n")]
#[tokio::test]
async fn auth_routes_localize_emails_from_the_locale_extension() {
    use keldstone_i18n::{Catalog, Locale, LocaleMiddleware};

    let en = Locale::new("en").expect("locale");
    let fr = Locale::new("fr").expect("locale");
    let catalog = Arc::new(
        Catalog::new(en.clone())
            .with_message(
                en.clone(),
                "auth.email.reset.subject",
                "Reset your password",
            )
            .with_message(
                en.clone(),
                "auth.email.reset.body",
                "Open {url} to reset this password.",
            )
            .with_message(
                fr.clone(),
                "auth.email.reset.subject",
                "Réinitialisez votre mot de passe",
            )
            .with_message(
                fr.clone(),
                "auth.email.reset.body",
                "Ouvrez {url} pour réinitialiser ce mot de passe.",
            ),
    );
    let emails = Arc::new(std::sync::Mutex::new(Vec::new()));
    let service = Arc::new(
        service()
            .with_mailer(RecordingMailer(Arc::clone(&emails)))
            .with_i18n(Arc::clone(&catalog)),
    );
    service
        .register("locale@example.com", "password123")
        .await
        .expect("register");
    let mut app = App::new(()).layer(LocaleMiddleware::from_catalog(&catalog));
    AuthRouter::new(Arc::clone(&service))
        .mount(&mut app)
        .expect("mount auth routes");
    let client = TestClient::new(app);
    let response = client
        .post("/auth/password/forgot")
        .header("Accept-Language", "fr-CA;q=0.9, en;q=0.5")
        .json(&json!({"email": "locale@example.com"}))
        .expect("json request")
        .send()
        .await
        .expect("forgot response");
    assert_eq!(response.status().as_u16(), 200);

    let emails = emails.lock().expect("mail lock");
    assert_eq!(emails.len(), 1);
    assert_eq!(emails[0].subject, "Réinitialisez votre mot de passe");
    assert!(
        emails[0]
            .text
            .starts_with("Ouvrez http://example.test/auth/password/reset?token=")
    );
    assert!(
        emails[0]
            .text
            .ends_with(" pour réinitialiser ce mot de passe.")
    );
}

#[tokio::test]
async fn passwordless_step_up_magic_link_round_trip_and_binds_user_and_session() {
    let emails = Arc::new(std::sync::Mutex::new(Vec::new()));
    let service = Arc::new(
        service()
            .with_clock(Arc::new(ManualClock::unix_epoch()))
            .with_mailer(RecordingMailer(Arc::clone(&emails))),
    );
    let alice = service
        .external_login("passkey", "alice-subject", Some("alice@example.com"), true)
        .await
        .expect("create passwordless account");
    assert!(alice.password_hash.is_none());
    let client = auth_test_client(Arc::clone(&service));

    // Both step-up endpoints require an authenticated session.
    let response = client
        .post("/auth/step-up/magic-link")
        .send()
        .await
        .expect("unauthenticated request");
    assert_eq!(response.status().as_u16(), 401);
    let response = client
        .post("/auth/step-up/magic-link/consume")
        .json(&json!({"token": "stepup_not-a-token"}))
        .expect("consume json")
        .send()
        .await
        .expect("unauthenticated consume");
    assert_eq!(response.status().as_u16(), 401);

    // Sign the passwordless account in through the normal magic-link flow.
    let response = client
        .post("/auth/magic-link")
        .json(&json!({"email": "alice@example.com"}))
        .expect("magic-link json")
        .send()
        .await
        .expect("magic-link request");
    assert_eq!(response.status().as_u16(), 200);
    let login_emails = take_emails(&emails);
    assert_eq!(login_emails.len(), 1);
    let login_token = email_token(&login_emails[0]);
    assert!(!login_token.starts_with(crate::STEP_UP_MAGIC_LINK_TOKEN_PREFIX));
    let response = client
        .post("/auth/magic-link/consume")
        .json(&json!({"token": login_token}))
        .expect("consume magic-link json")
        .send()
        .await
        .expect("magic-link consume");
    assert_eq!(response.status().as_u16(), 200);
    let alice_cookie = cookie_pair(&response);

    // Password step-up remains unchanged and cannot help a passwordless user.
    let response = client
        .get("/sensitive")
        .header("Cookie", &alice_cookie)
        .send()
        .await
        .expect("sensitive before step-up");
    assert_eq!(response.status().as_u16(), 403);
    let response = client
        .post("/auth/step-up")
        .header("Cookie", &alice_cookie)
        .json(&json!({"password": "irrelevant"}))
        .expect("password step-up json")
        .send()
        .await
        .expect("password step-up");
    assert_eq!(response.status().as_u16(), 401);

    // The request route ignores any client-supplied email and uses the stored
    // address. The response never echoes the token.
    let response = client
        .post("/auth/step-up/magic-link")
        .header("Cookie", &alice_cookie)
        .json(&json!({"email": "mallory@example.com"}))
        .expect("step-up request json")
        .send()
        .await
        .expect("step-up request");
    assert_eq!(response.status().as_u16(), 200);
    let body = response.text().expect("step-up response body");
    assert!(!body.contains("token"));
    assert!(!body.contains("stepup_"));
    let step_up_emails = take_emails(&emails);
    assert_eq!(step_up_emails.len(), 1);
    assert_eq!(step_up_emails[0].to, "alice@example.com");
    assert_eq!(step_up_emails[0].subject, "Your sign-in link");
    assert!(
        step_up_emails[0]
            .text
            .contains("http://example.test/auth/step-up/magic-link?token=")
    );
    let step_token = email_token(&step_up_emails[0]);
    assert!(step_token.starts_with(crate::STEP_UP_MAGIC_LINK_TOKEN_PREFIX));

    // The ordinary magic-link consume route refuses a step-up token.
    let response = client
        .post("/auth/magic-link/consume")
        .header("Cookie", &alice_cookie)
        .json(&json!({"token": &step_token}))
        .expect("normal consume json")
        .send()
        .await
        .expect("normal consume of step-up token");
    assert_eq!(response.status().as_u16(), 400);

    // A different user cannot consume the token.
    service
        .external_login("passkey", "bob-subject", Some("bob@example.com"), true)
        .await
        .expect("create bob");
    let response = client
        .post("/auth/magic-link")
        .json(&json!({"email": "bob@example.com"}))
        .expect("bob magic-link json")
        .send()
        .await
        .expect("bob magic-link request");
    assert_eq!(response.status().as_u16(), 200);
    let bob_login = email_token(&take_emails(&emails)[0]);
    let response = client
        .post("/auth/magic-link/consume")
        .json(&json!({"token": bob_login}))
        .expect("bob consume json")
        .send()
        .await
        .expect("bob magic-link consume");
    assert_eq!(response.status().as_u16(), 200);
    let bob_cookie = cookie_pair(&response);
    let response = client
        .post("/auth/step-up/magic-link/consume")
        .header("Cookie", &bob_cookie)
        .json(&json!({"token": &step_token}))
        .expect("foreign consume json")
        .send()
        .await
        .expect("foreign step-up consume");
    assert_eq!(response.status().as_u16(), 400);

    // A second session for the same user is also refused: the pending token
    // hash is bound to the requesting session.
    let response = client
        .post("/auth/magic-link")
        .json(&json!({"email": "alice@example.com"}))
        .expect("second alice magic-link json")
        .send()
        .await
        .expect("second alice magic-link request");
    assert_eq!(response.status().as_u16(), 200);
    let second_login = email_token(&take_emails(&emails)[0]);
    let response = client
        .post("/auth/magic-link/consume")
        .json(&json!({"token": second_login}))
        .expect("second alice consume json")
        .send()
        .await
        .expect("second alice magic-link consume");
    assert_eq!(response.status().as_u16(), 200);
    let second_alice_cookie = cookie_pair(&response);
    let response = client
        .post("/auth/step-up/magic-link/consume")
        .header("Cookie", &second_alice_cookie)
        .json(&json!({"token": &step_token}))
        .expect("second-session consume json")
        .send()
        .await
        .expect("second-session step-up consume");
    assert_eq!(response.status().as_u16(), 400);

    // The original session still owns the token and completes step-up.
    let response = client
        .post("/auth/step-up/magic-link/consume")
        .header("Cookie", &alice_cookie)
        .json(&json!({"token": &step_token}))
        .expect("step-up consume json")
        .send()
        .await
        .expect("step-up consume");
    assert_eq!(response.status().as_u16(), 200);
    let response = client
        .get("/sensitive")
        .header("Cookie", &alice_cookie)
        .send()
        .await
        .expect("sensitive after step-up");
    assert_eq!(response.status().as_u16(), 200);
    let response = client
        .get("/sensitive")
        .header("Cookie", &second_alice_cookie)
        .send()
        .await
        .expect("other session stays unstepped-up");
    assert_eq!(response.status().as_u16(), 403);

    // Replaying the consumed token is rejected.
    let response = client
        .post("/auth/step-up/magic-link/consume")
        .header("Cookie", &alice_cookie)
        .json(&json!({"token": &step_token}))
        .expect("replay json")
        .send()
        .await
        .expect("replayed step-up token");
    assert_eq!(response.status().as_u16(), 400);
}

#[tokio::test]
async fn step_up_magic_link_tokens_expire_and_normal_links_are_rejected() {
    let clock = Arc::new(ManualClock::unix_epoch());
    let clock_handle = Arc::clone(&clock);
    let emails = Arc::new(std::sync::Mutex::new(Vec::new()));
    let service = Arc::new(
        service()
            .with_config(AuthConfig {
                public_url: "http://example.test".to_owned(),
                secure_cookies: false,
                magic_token_ttl: Duration::from_secs(60),
                ..AuthConfig::default()
            })
            .with_clock(clock)
            .with_mailer(RecordingMailer(Arc::clone(&emails))),
    );
    let client = auth_test_client(Arc::clone(&service));
    let response = client
        .post("/auth/register")
        .json(&json!({"email": "carol@example.com", "password": "password123"}))
        .expect("register json")
        .send()
        .await
        .expect("register");
    assert_eq!(response.status().as_u16(), 200);
    let _ = take_emails(&emails);
    let response = client
        .post("/auth/login")
        .json(&json!({"email": "carol@example.com", "password": "password123"}))
        .expect("login json")
        .send()
        .await
        .expect("login");
    assert_eq!(response.status().as_u16(), 200);
    let carol_cookie = cookie_pair(&response);

    let response = client
        .post("/auth/step-up/magic-link")
        .header("Cookie", &carol_cookie)
        .send()
        .await
        .expect("step-up request");
    assert_eq!(response.status().as_u16(), 200);
    let step_token = email_token(&take_emails(&emails)[0]);

    // A normal magic-link token cannot be used for step-up.
    let response = client
        .post("/auth/magic-link")
        .json(&json!({"email": "carol@example.com"}))
        .expect("normal magic-link json")
        .send()
        .await
        .expect("normal magic-link request");
    assert_eq!(response.status().as_u16(), 200);
    let normal_token = email_token(&take_emails(&emails)[0]);
    assert!(!normal_token.starts_with(crate::STEP_UP_MAGIC_LINK_TOKEN_PREFIX));
    let response = client
        .post("/auth/step-up/magic-link/consume")
        .header("Cookie", &carol_cookie)
        .json(&json!({"token": &normal_token}))
        .expect("normal token step-up json")
        .send()
        .await
        .expect("normal token step-up consume");
    assert_eq!(response.status().as_u16(), 400);
    // The normal token still works for its own sign-in flow.
    let response = client
        .post("/auth/magic-link/consume")
        .json(&json!({"token": normal_token}))
        .expect("normal consume json")
        .send()
        .await
        .expect("normal magic-link consume");
    assert_eq!(response.status().as_u16(), 200);

    // The step-up token expires with the magic-link TTL.
    clock_handle.advance(Duration::from_secs(61));
    let response = client
        .post("/auth/step-up/magic-link/consume")
        .header("Cookie", &carol_cookie)
        .json(&json!({"token": &step_token}))
        .expect("expired token json")
        .send()
        .await
        .expect("expired step-up token");
    assert_eq!(response.status().as_u16(), 400);
    let response = client
        .get("/sensitive")
        .header("Cookie", &carol_cookie)
        .send()
        .await
        .expect("sensitive after expired token");
    assert_eq!(response.status().as_u16(), 403);

    // A freshly requested token succeeds and cannot be replayed.
    let response = client
        .post("/auth/step-up/magic-link")
        .header("Cookie", &carol_cookie)
        .send()
        .await
        .expect("fresh step-up request");
    assert_eq!(response.status().as_u16(), 200);
    let fresh_token = email_token(&take_emails(&emails)[0]);
    let response = client
        .post("/auth/step-up/magic-link/consume")
        .header("Cookie", &carol_cookie)
        .json(&json!({"token": &fresh_token}))
        .expect("fresh consume json")
        .send()
        .await
        .expect("fresh step-up consume");
    assert_eq!(response.status().as_u16(), 200);
    let response = client
        .post("/auth/step-up/magic-link/consume")
        .header("Cookie", &carol_cookie)
        .json(&json!({"token": &fresh_token}))
        .expect("fresh replay json")
        .send()
        .await
        .expect("replayed fresh token");
    assert_eq!(response.status().as_u16(), 400);
}

#[tokio::test]
async fn step_up_magic_link_route_is_safe_without_a_mailer() {
    let service = Arc::new(service());
    let client = auth_test_client(Arc::clone(&service));
    let response = client
        .post("/auth/register")
        .json(&json!({"email": "disabled@example.com", "password": "password123"}))
        .expect("register json")
        .send()
        .await
        .expect("register");
    assert_eq!(response.status().as_u16(), 200);
    let response = client
        .post("/auth/login")
        .json(&json!({"email": "disabled@example.com", "password": "password123"}))
        .expect("login json")
        .send()
        .await
        .expect("login");
    assert_eq!(response.status().as_u16(), 200);
    let cookie = cookie_pair(&response);

    let response = client
        .post("/auth/step-up/magic-link")
        .header("Cookie", &cookie)
        .send()
        .await
        .expect("step-up request without mailer");
    assert_eq!(response.status().as_u16(), 200);
    let body = response.text().expect("response body");
    assert!(!body.contains("token"));
    assert!(!body.contains("stepup_"));
}

#[tokio::test]
async fn step_up_magic_link_service_methods_return_the_token_when_mail_is_disabled() {
    let service = Arc::new(service());
    service
        .register("service@example.com", "password123")
        .await
        .expect("register");
    let mut app = auth_app(Arc::clone(&service));
    let route_service = Arc::clone(&service);
    app.post("/test/step-up-request")
        .input::<()>()
        .handle(move |ctx: Ctx<(), ()>| {
            let service = Arc::clone(&route_service);
            async move {
                let session = ctx
                    .extensions()
                    .get::<Session>()
                    .cloned()
                    .ok_or_else(AuthError::unauthenticated)?;
                let token = service.request_step_up_magic_link(&session).await?;
                Ok::<_, AuthError>(Json(token))
            }
        })
        .expect("debug step-up request route");
    let client = TestClient::new(app);
    let response = client
        .post("/auth/login")
        .json(&json!({"email": "service@example.com", "password": "password123"}))
        .expect("login json")
        .send()
        .await
        .expect("login");
    assert_eq!(response.status().as_u16(), 200);
    let cookie = cookie_pair(&response);

    // Without a mailer the route cannot deliver the token, so obtain one from
    // the service API. The request method still returns `Some` for callers
    // that manage delivery themselves.
    let response = client
        .post("/test/step-up-request")
        .header("Cookie", &cookie)
        .send()
        .await
        .expect("service step-up request");
    assert_eq!(response.status().as_u16(), 200);
    let token: Option<String> = response.json().expect("token json");
    let token = token.expect("service returns the raw token for self-delivery");
    assert!(token.starts_with(crate::STEP_UP_MAGIC_LINK_TOKEN_PREFIX));

    // The token can still be consumed through the authenticated route.
    let response = client
        .post("/auth/step-up/magic-link/consume")
        .header("Cookie", &cookie)
        .json(&json!({"token": token}))
        .expect("consume json")
        .send()
        .await
        .expect("step-up consume");
    assert_eq!(response.status().as_u16(), 200);
    let response = client
        .get("/sensitive")
        .header("Cookie", &cookie)
        .send()
        .await
        .expect("sensitive after service-initiated step-up");
    assert_eq!(response.status().as_u16(), 200);
}

#[cfg(feature = "audit")]
#[tokio::test]
async fn step_up_magic_link_records_safe_audit_events() {
    use keldstone_audit::{AuditOutcome, MemoryAuditSink};

    let emails = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = MemoryAuditSink::new(64);
    let service = Arc::new(
        service()
            .with_mailer(RecordingMailer(Arc::clone(&emails)))
            .with_audit(sink.clone()),
    );
    service
        .external_login(
            "passkey",
            "audit-subject",
            Some("audited@example.com"),
            true,
        )
        .await
        .expect("create passwordless account");
    let client = auth_test_client(Arc::clone(&service));
    let response = client
        .post("/auth/magic-link")
        .json(&json!({"email": "audited@example.com"}))
        .expect("magic-link json")
        .send()
        .await
        .expect("magic-link request");
    assert_eq!(response.status().as_u16(), 200);
    let login_token = email_token(&take_emails(&emails)[0]);
    let response = client
        .post("/auth/magic-link/consume")
        .json(&json!({"token": login_token}))
        .expect("consume json")
        .send()
        .await
        .expect("magic-link consume");
    assert_eq!(response.status().as_u16(), 200);
    let cookie = cookie_pair(&response);

    let response = client
        .post("/auth/step-up/magic-link")
        .header("Cookie", &cookie)
        .send()
        .await
        .expect("step-up request");
    assert_eq!(response.status().as_u16(), 200);
    let token = email_token(&take_emails(&emails)[0]);
    let response = client
        .post("/auth/step-up/magic-link/consume")
        .header("Cookie", &cookie)
        .json(&json!({"token": "stepup_invalid"}))
        .expect("invalid consume json")
        .send()
        .await
        .expect("invalid step-up consume");
    assert_eq!(response.status().as_u16(), 400);
    let response = client
        .post("/auth/step-up/magic-link/consume")
        .header("Cookie", &cookie)
        .json(&json!({"token": &token}))
        .expect("valid consume json")
        .send()
        .await
        .expect("valid step-up consume");
    assert_eq!(response.status().as_u16(), 200);

    let events = sink.snapshot();
    assert!(events.iter().any(|event| {
        event.action == "auth.step_up.magic_link_request" && event.outcome == AuditOutcome::Success
    }));
    assert!(
        events.iter().any(|event| {
            event.action == "auth.step_up" && event.outcome == AuditOutcome::Success
        })
    );
    assert!(
        events.iter().any(|event| {
            event.action == "auth.step_up" && event.outcome == AuditOutcome::Denied
        })
    );
    let encoded = serde_json::to_string(&events).expect("encode audit events");
    assert!(!encoded.contains("audited@example.com"));
    assert!(!encoded.contains(&token));
}
