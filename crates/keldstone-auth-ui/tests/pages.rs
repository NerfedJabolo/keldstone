use keldstone::{App, http::StatusCode};
use keldstone_auth_ui::AuthUi;

#[tokio::test]
async fn auth_ui_mounts_pages_and_assets() {
    let mut app = App::new(());
    AuthUi::new().mount(&mut app).unwrap();
    let client = app.test_client();
    for path in [
        "/auth",
        "/auth/",
        "/auth/login",
        "/auth/register",
        "/auth/account",
        "/auth/verify-email",
        "/auth/password/forgot",
        "/auth/password/reset",
        "/auth/magic-link",
    ] {
        let response = client.get(path).send().await.unwrap();
        response.assert_status(StatusCode::OK);
        assert!(
            response
                .text()
                .unwrap()
                .contains("window.__KELDSTONE_AUTH_BASE__")
        );
    }
    let response = client.get("/auth/ui.js").send().await.unwrap();
    response.assert_status(StatusCode::OK);
    assert!(response.text().unwrap().contains("/magic-link/consume"));
    let response = client.get("/auth/ui.css").send().await.unwrap();
    response.assert_status(StatusCode::OK);
}

#[tokio::test]
async fn auth_ui_embeds_provider_and_passkey_configuration() {
    let mut app = App::new(());
    AuthUi::new()
        .oauth_providers(["gitlab", "github"])
        .passkeys(true)
        .mount(&mut app)
        .unwrap();
    let client = app.test_client();
    let response = client.get("/auth/login").send().await.unwrap();
    response.assert_status(StatusCode::OK);
    let body = response.text().unwrap();
    assert!(
        body.contains("\"oauthProviders\":[\"github\",\"gitlab\"]"),
        "{body}"
    );
    assert!(body.contains("\"passkeys\":true"), "{body}");
    let js = client.get("/auth/ui.js").send().await.unwrap();
    assert!(js.text().unwrap().contains("passkeyLogin"));
    assert!(js.text().unwrap().contains("oauthProviders"));
    assert!(js.text().unwrap().contains("Continue with"));
}
