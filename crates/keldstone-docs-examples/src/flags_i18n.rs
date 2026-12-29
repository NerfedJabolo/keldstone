//! Runtime feature flags and locale negotiation with JSON catalogs.
//!
//! Backs `docs/recipes.md#runtime-flags-and-localization`, the
//! `keldstone-flags` README, and the `keldstone-i18n` README.

use std::error::Error;
use std::sync::Arc;

use keldstone::http::StatusCode;
use keldstone::testing::TestClient;
use keldstone::{App, Ctx, ProblemDetails, Text};
use keldstone_flags::{EvaluationContext, FlagStore};
use keldstone_i18n::{Catalog, I18n, I18nMiddleware, Locale, ProblemDetailsI18n};
use serde_json::Value;

const FLAGS_JSON: &str = r#"{
  "checkout": {
    "default": false,
    "allow": ["alice"],
    "deny": ["mallory"],
    "rollout": 50
  },
  "search": true
}"#;

const CATALOG_JSON: &str = r#"{
  "default_locale": "en",
  "messages": {
    "en": {
      "greeting": "Hello {name}",
      "problem.not_found.detail": "Item {id} was not found."
    },
    "fr": {
      "greeting": "Bonjour {name}",
      "problem.not_found.detail": "L'élément {id} est introuvable."
    }
  }
}"#;

async fn greeting(ctx: Ctx<(), ()>) -> Text<String> {
    let i18n = ctx
        .extensions()
        .get::<I18n>()
        .expect("the i18n middleware is registered");
    Text(i18n.translate_with("greeting", &[("name", "Ada")]))
}

/// Build an app that inserts a negotiated `I18n` bundle.
pub fn i18n_app() -> Result<App<()>, Box<dyn Error>> {
    let catalog = Arc::new(Catalog::from_json(CATALOG_JSON)?);
    let mut app = App::new(());
    app.get("/greeting").input::<()>().handle(greeting)?;
    Ok(app.layer(I18nMiddleware::new(catalog)))
}

/// Run the feature flag demo and return a summary.
pub fn flags_demo() -> Result<(), Box<dyn Error>> {
    let store = FlagStore::from_json(FLAGS_JSON)?;
    let handle = store.handle();
    let alice = EvaluationContext::new().with_subject("alice");
    let mallory = EvaluationContext::new().with_subject("mallory");
    if !handle.evaluate("checkout", &alice) {
        return Err("allow-listed subject did not enable the flag".into());
    }
    if handle.evaluate("checkout", &mallory) {
        return Err("denied subject still saw the flag".into());
    }
    if !handle.evaluate("search", &EvaluationContext::new()) {
        return Err("boolean shorthand flag did not evaluate".into());
    }

    // A failed replacement leaves the last-known-good snapshot installed.
    if handle
        .replace_json(r#"{"checkout": {"rollout": 200}}"#)
        .is_ok()
    {
        return Err("invalid rollout was accepted".into());
    }
    if handle.last_error().is_none() {
        return Err("reload failure did not record last_error".into());
    }
    if !handle.evaluate("checkout", &alice) {
        return Err("failed replacement changed the active rule set".into());
    }
    if handle.reload().is_ok() {
        return Err("reload without a loader source succeeded".into());
    }
    Ok(())
}

/// Run the i18n middleware and Problem Details demo.
pub async fn i18n_demo() -> Result<(), Box<dyn Error>> {
    let catalog = Arc::new(Catalog::from_json(CATALOG_JSON)?);
    let client = TestClient::new(i18n_app()?);

    let french = client
        .get("/greeting")
        .header("Accept-Language", "fr-CA;q=0.9, en;q=0.4")
        .send()
        .await?;
    if french.text()? != "Bonjour Ada" {
        return Err(format!("unexpected French greeting: {}", french.text()?).into());
    }
    let english = client.get("/greeting").send().await?;
    if english.text()? != "Hello Ada" {
        return Err(format!("unexpected default greeting: {}", english.text()?).into());
    }

    let locale = Locale::new("fr")?;
    let problem = ProblemDetails::new(StatusCode::NOT_FOUND, "Not Found").localized_detail(
        &catalog,
        &locale,
        "problem.not_found.detail",
        &[("id", "7")],
    );
    if problem.detail() != Some("L'élément 7 est introuvable.") {
        return Err("localized Problem Details detail was not applied".into());
    }

    // Keep the response shape check honest: the localized detail is also
    // representable as JSON.
    let rendered: Value = serde_json::to_value(problem)?;
    if rendered["detail"].as_str() != Some("L'élément 7 est introuvable.") {
        return Err("localized Problem Details did not serialize".into());
    }
    Ok(())
}

/// Run both demos and return a summary.
pub async fn run() -> Result<String, Box<dyn Error>> {
    flags_demo()?;
    i18n_demo().await?;
    Ok("runtime flags with last-known-good reload and locale catalogs verified".to_owned())
}
