use std::sync::Arc;
use std::time::Duration;

use rustify::App;
use rustify::cookies::CookieManager;
use rustify::sessions::{Key, MemorySessionStore, Sessions};
use rustify::testing::TestClient;
use serde_json::json;

use crate::{
    AuthConfig, AuthEmail, AuthMailFuture, AuthMailer, AuthRouter, AuthService, MemoryAuthStore,
    UserResponse,
};

fn service() -> AuthService<MemoryAuthStore> {
    AuthService::new(MemoryAuthStore::new()).with_config(AuthConfig {
        public_url: "http://example.test".to_owned(),
        secure_cookies: false,
        ..AuthConfig::default()
    })
}

fn cookie_pair(response: &rustify::testing::TestResponse) -> String {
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
        .find(|cookie| cookie.starts_with("rustify_remember="))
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
