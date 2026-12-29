#![cfg(feature = "openapi")]

use keldstone::{
    App, Ctx, Json, JsonSchema, OpenApiApiKeyLocation, OpenApiInfo, OpenApiSecurityRequirement,
    OpenApiSecurityScheme,
};
use serde::Serialize;

#[derive(Serialize, JsonSchema)]
struct Thing {
    id: u32,
}

async fn thing(_ctx: Ctx<(), ()>) -> Json<Thing> {
    Json(Thing { id: 1 })
}

#[test]
fn explicit_security_definitions_and_or_alternatives_are_exported() {
    let mut app = App::new(());
    app.get("/admin")
        .input::<()>()
        .security(OpenApiSecurityRequirement::new().scopes("oauth", ["read"]))
        .security(OpenApiSecurityRequirement::new().scheme("apiKey"))
        .handle(thing)
        .unwrap();
    let api = app
        .openapi_with(
            OpenApiInfo::new("Secure API", "1.0.0")
                .security_scheme(
                    "oauth",
                    OpenApiSecurityScheme::oauth2(serde_json::json!({
                        "authorizationCode": {
                            "authorizationUrl": "https://issuer.example/authorize",
                            "tokenUrl": "https://issuer.example/token",
                            "scopes": {"read": "Read"}
                        }
                    })),
                )
                .security_scheme(
                    "apiKey",
                    OpenApiSecurityScheme::api_key("x-api-key", OpenApiApiKeyLocation::Header),
                )
                .security_scheme("jwt", OpenApiSecurityScheme::bearer()),
        )
        .unwrap();
    let document = api.document();
    assert_eq!(
        document["paths"]["/admin"]["get"]["security"],
        serde_json::json!([{"oauth": ["read"]}, {"apiKey": []}])
    );
    assert_eq!(
        document["components"]["securitySchemes"]["apiKey"],
        serde_json::json!({"type": "apiKey", "in": "header", "name": "x-api-key"})
    );
    assert_eq!(
        document["components"]["securitySchemes"]["jwt"],
        serde_json::json!({"type": "http", "scheme": "bearer"})
    );
    assert_eq!(
        document["components"]["securitySchemes"]["oauth"]["type"],
        "oauth2"
    );
}

#[test]
fn unknown_and_duplicate_security_schemes_are_errors() {
    let mut app = App::new(());
    app.get("/admin")
        .input::<()>()
        .security(OpenApiSecurityRequirement::new().scheme("missing"))
        .handle(thing)
        .unwrap();
    assert!(
        app.openapi()
            .unwrap_err()
            .to_string()
            .contains("unknown security scheme")
    );

    let app = App::new(());
    assert!(
        app.openapi_with(
            OpenApiInfo::new("API", "1.0.0")
                .security_scheme("jwt", OpenApiSecurityScheme::bearer())
                .security_scheme("jwt", OpenApiSecurityScheme::bearer())
        )
        .unwrap_err()
        .to_string()
        .contains("duplicate OpenAPI security scheme")
    );
}

#[cfg(feature = "auth")]
#[test]
fn explicit_security_replaces_inferred_extractor_security() {
    use keldstone::Input;
    use keldstone::auth::BearerToken;

    #[derive(Input)]
    #[allow(dead_code)]
    struct AuthInput {
        #[input(header = "authorization")]
        bearer: BearerToken,
    }

    async fn secured(_ctx: Ctx<AuthInput, ()>) -> Json<Thing> {
        Json(Thing { id: 1 })
    }

    let mut app = App::new(());
    app.get("/secured")
        .input::<AuthInput>()
        .security(OpenApiSecurityRequirement::new().scheme("custom"))
        .handle(secured)
        .unwrap();
    let api = app
        .openapi_with(
            OpenApiInfo::new("API", "1.0.0")
                .security_scheme("custom", OpenApiSecurityScheme::bearer()),
        )
        .unwrap();
    assert_eq!(
        api.document()["paths"]["/secured"]["get"]["security"],
        serde_json::json!([{"custom": []}])
    );
}
