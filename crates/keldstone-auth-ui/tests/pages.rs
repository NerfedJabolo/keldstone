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

#[tokio::test]
async fn auth_ui_reuses_status_elements_for_repeated_errors() {
    let mut app = App::new(());
    AuthUi::new().mount(&mut app).unwrap();
    let client = app.test_client();
    let response = client.get("/auth/ui.js").send().await.unwrap();
    let js = response.text().unwrap();
    assert!(js.contains("const setStatus = (node, message, ok = false) => {"));
    assert!(js.contains("const submit = async (button, status, action) => {"));
    assert!(js.contains("setStatus(status, \"\");"));
    assert!(js.contains("setStatus(status, failure.message || String(failure));"));
    assert!(
        !js.contains("form.replaceChildren(...form.children"),
        "failed submits must update their status element instead of appending duplicate error nodes"
    );
    assert!(
        !js.contains("submit(button, form,"),
        "form submits must pass their on-page status element"
    );
}

#[tokio::test]
async fn auth_ui_mounts_logout_and_passkey_status_on_page() {
    let mut app = App::new(());
    AuthUi::new().passkeys(true).mount(&mut app).unwrap();
    let client = app.test_client();
    let response = client.get("/auth/ui.js").send().await.unwrap();
    let js = response.text().unwrap();
    assert!(
        !js.contains("submit(logout, el(\"div\")"),
        "logout errors must not be written to a detached element"
    );
    assert!(js.contains("const logoutStatus = show(\"\");"));
    assert!(js.contains("submit(logout, logoutStatus, async () => {"));
    assert!(
        js.contains("logout,\n        logoutStatus,"),
        "logout status must be mounted on the account page"
    );
    assert!(js.contains("return el(\"div\", {}, button, status);"));
    assert!(js.contains("setStatus(status, \"Passkey registered.\", true);"));
}
