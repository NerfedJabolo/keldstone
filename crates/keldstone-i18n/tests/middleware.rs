use std::sync::Arc;

use keldstone::http::StatusCode;
use keldstone::testing::TestClient;
use keldstone::{App, Ctx, ProblemDetails, Text};
use keldstone_i18n::{Catalog, I18n, I18nMiddleware, Locale, LocaleMiddleware, ProblemDetailsI18n};

fn locale(tag: &str) -> Locale {
    Locale::new(tag).expect("valid test locale")
}

#[tokio::test]
async fn locale_middleware_inserts_the_negotiated_extension() {
    let mut app = App::new(());
    app.get("/locale")
        .input::<()>()
        .handle(|ctx: Ctx<(), ()>| async move {
            let locale = ctx
                .extensions()
                .get::<Locale>()
                .expect("locale extension")
                .clone();
            Text(locale.as_str().to_owned())
        })
        .unwrap();
    let app = app.layer(LocaleMiddleware::new(
        locale("en"),
        [locale("fr"), locale("de")],
    ));
    let client = TestClient::new(app);

    let response = client
        .get("/locale")
        .header("Accept-Language", "fr-CH;q=0.9, en;q=0.4")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().unwrap(), "fr");

    let response = client
        .get("/locale")
        .header("Accept-Language", "de;q=0.9, en;q=0.4")
        .send()
        .await
        .unwrap();
    assert_eq!(response.text().unwrap(), "de");

    // An unmatched range followed by a wildcard selects the first available
    // locale.
    let response = client
        .get("/locale")
        .header("Accept-Language", "es;q=0.9, *;q=0.4")
        .send()
        .await
        .unwrap();
    assert_eq!(response.text().unwrap(), "fr");

    // Malformed input and a missing header both fall back to the default.
    let response = client
        .get("/locale")
        .header("Accept-Language", "nonsense;q=2")
        .send()
        .await
        .unwrap();
    assert_eq!(response.text().unwrap(), "en");

    let response = client.get("/locale").send().await.unwrap();
    assert_eq!(response.text().unwrap(), "en");
}

#[tokio::test]
async fn i18n_middleware_inserts_locale_and_catalog_bundle() {
    let en = locale("en");
    let fr = locale("fr");
    let catalog = Arc::new(
        Catalog::new(en.clone())
            .with_message(en.clone(), "greeting", "Hello {name}")
            .with_message(fr.clone(), "greeting", "Bonjour {name}"),
    );
    let mut app = App::new(());
    app.get("/greeting")
        .input::<()>()
        .handle(|ctx: Ctx<(), ()>| async move {
            let i18n = ctx.extensions().get::<I18n>().expect("i18n extension");
            let locale = ctx.extensions().get::<Locale>().expect("locale extension");
            Text(format!(
                "{}: {}",
                locale,
                i18n.translate_with("greeting", &[("name", "Ada")])
            ))
        })
        .unwrap();
    let app = app.layer(I18nMiddleware::new(Arc::clone(&catalog)));
    let client = TestClient::new(app);

    let response = client
        .get("/greeting")
        .header("Accept-Language", "fr;q=0.9, en;q=0.5")
        .send()
        .await
        .unwrap();
    assert_eq!(response.text().unwrap(), "fr: Bonjour Ada");

    let response = client.get("/greeting").send().await.unwrap();
    assert_eq!(response.text().unwrap(), "en: Hello Ada");
}

#[test]
fn problem_details_helper_localizes_detail_and_title() {
    let en = locale("en");
    let fr = locale("fr");
    let catalog = Catalog::new(en.clone())
        .with_message(en.clone(), "problem.not_found.title", "Not Found")
        .with_message(
            en.clone(),
            "problem.not_found.detail",
            "Item {id} was not found.",
        )
        .with_message(fr.clone(), "problem.not_found.title", "Introuvable")
        .with_message(
            fr.clone(),
            "problem.not_found.detail",
            "L'élément {id} est introuvable.",
        );
    let problem = ProblemDetails::new(StatusCode::NOT_FOUND, "Not Found")
        .with_detail("fallback detail")
        .with_instance("/items/7");

    let localized =
        problem
            .clone()
            .localized_detail(&catalog, &fr, "problem.not_found.detail", &[("id", "7")]);
    assert_eq!(localized.status(), StatusCode::NOT_FOUND);
    assert_eq!(localized.title(), "Not Found");
    assert_eq!(localized.detail(), Some("L'élément 7 est introuvable."));
    assert_eq!(localized.instance(), Some("/items/7"));

    let localized_title = problem.localized_title(&catalog, &fr, "problem.not_found.title", &[]);
    assert_eq!(localized_title.title(), "Introuvable");
    assert_eq!(localized_title.detail(), Some("fallback detail"));
    assert_eq!(localized_title.instance(), Some("/items/7"));

    let missing = ProblemDetails::new(StatusCode::BAD_REQUEST, "Bad Request").localized_detail(
        &catalog,
        &fr,
        "missing.key",
        &[],
    );
    assert_eq!(missing.detail(), Some("missing.key"));
}
