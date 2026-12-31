use keldstone::{App, http::StatusCode};
use keldstone_auth_ui::{AuthUi, AuthUiMountError, RECOMMENDED_CSP};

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
async fn auth_ui_rejects_unsafe_prefixes() {
    for prefix in [
        "/auth\"><script>",
        "/auth'",
        "/auth\nlogin",
        "/auth?next=/",
        "/auth/../admin",
        "relative",
        "/",
    ] {
        let mut app = App::new(());
        let error = AuthUi::new()
            .prefix(prefix)
            .mount(&mut app)
            .expect_err("unsafe prefix must fail to mount");
        assert!(
            matches!(error, AuthUiMountError::InvalidPrefix(_)),
            "{prefix:?}: {error}"
        );
    }

    let mut app = App::new(());
    assert!(
        AuthUi::new()
            .oauth_prefix("javascript:alert(1)")
            .mount(&mut app)
            .is_err(),
        "OAuth links must not accept a script URL prefix"
    );
    let mut app = App::new(());
    assert!(
        AuthUi::new()
            .passkey_prefix("/auth\"><script>")
            .mount(&mut app)
            .is_err(),
        "passkey routes must not accept an injection prefix"
    );
}

#[tokio::test]
async fn auth_ui_responses_set_security_headers() {
    let mut app = App::new(());
    AuthUi::new().mount(&mut app).unwrap();
    let client = app.test_client();
    for path in ["/auth", "/auth/ui.css", "/auth/ui.js"] {
        let response = client.get(path).send().await.unwrap();
        response.assert_status(StatusCode::OK);
        assert_eq!(
            response.header_str("cache-control"),
            Some("no-store"),
            "{path}"
        );
        assert_eq!(response.header_str("pragma"), Some("no-cache"), "{path}");
        assert_eq!(
            response.header_str("x-content-type-options"),
            Some("nosniff"),
            "{path}"
        );
        assert_eq!(
            response.header_str("x-frame-options"),
            Some("DENY"),
            "{path}"
        );
        assert_eq!(
            response.header_str("referrer-policy"),
            Some("no-referrer"),
            "{path}"
        );
        assert_eq!(
            response.header_str("content-security-policy"),
            Some(RECOMMENDED_CSP),
            "{path}"
        );
    }
    assert!(RECOMMENDED_CSP.contains("script-src 'self' 'unsafe-inline'"));
    assert!(RECOMMENDED_CSP.contains("frame-ancestors 'none'"));
}

#[tokio::test]
async fn auth_ui_escapes_provider_configuration_in_inline_script() {
    let mut app = App::new(());
    AuthUi::new()
        .oauth_providers(["</script><script>alert(1)</script>", "line\nbreak"])
        .mount(&mut app)
        .unwrap();
    let client = app.test_client();
    let response = client.get("/auth/login").send().await.unwrap();
    response.assert_status(StatusCode::OK);
    let body = response.text().unwrap();
    assert!(
        !body.contains("</script><script>alert(1)</script>"),
        "{body}"
    );
    assert!(body.contains("\\u003c/script"), "{body}");
    assert!(!body.contains("line\nbreak"), "{body}");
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
