//! Passkey JSON routes backed by `keldstone-auth-session`.

use std::borrow::Cow;
use std::sync::Arc;

use keldstone::http::StatusCode;
use keldstone::sessions::Session;
use keldstone::{App, Ctx, Input, Json, ProblemDetails, RouteError};
use keldstone_auth_session::{AuthService, AuthStore, CurrentUser, UserResponse};
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize};
use webauthn_rs::prelude::{PublicKeyCredential, RegisterPublicKeyCredential};

use crate::PasskeyService;

#[derive(Debug, Deserialize, JsonSchema)]
struct EmailBody {
    email: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct RegisterCredentialBody {
    ceremony_id: String,
    credential: RegistrationCredential,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct LoginCredentialBody {
    ceremony_id: String,
    credential: AuthenticationCredential,
}

#[derive(Input)]
struct EmailInput {
    #[input(body)]
    body: EmailBody,
}

#[derive(Input)]
struct RegisterCredentialInput {
    #[input(body)]
    body: RegisterCredentialBody,
}

#[derive(Input)]
struct LoginCredentialInput {
    #[input(body)]
    body: LoginCredentialBody,
}

#[derive(Debug, Serialize, JsonSchema)]
struct OkResponse {
    ok: bool,
}

fn credential_protection_policy_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "string",
        "enum": [
            "userVerificationOptional",
            "userVerificationOptionalWithCredentialIDList",
            "userVerificationRequired"
        ]
    })
}

fn registration_extension_inputs_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "description": "WebAuthn registration extension inputs. `credProtect` is flattened into these fields by webauthn-rs.",
        "properties": {
            "credentialProtectionPolicy": credential_protection_policy_schema(),
            "enforceCredentialProtectionPolicy": { "type": "boolean" },
            "uvm": { "type": "boolean" },
            "credProps": { "type": "boolean" },
            "minPinLength": { "type": "boolean" },
            "hmacCreateSecret": { "type": "boolean" }
        }
    })
}

fn authentication_extension_inputs_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "description": "WebAuthn authentication extension inputs.",
        "properties": {
            "appid": { "type": "string" },
            "uvm": { "type": "boolean" },
            "hmacGetSecret": {
                "type": "object",
                "properties": {
                    "output1": { "type": "string" },
                    "output2": {
                        "anyOf": [
                            { "type": "string" },
                            { "type": "null" }
                        ]
                    }
                },
                "required": ["output1"]
            }
        }
    })
}

fn registration_extension_outputs_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "description": "Client extension results returned with a registration credential.",
        "properties": {
            "appid": { "type": "boolean" },
            "credProps": {
                "type": "object",
                "properties": {
                    "rk": {
                        "anyOf": [
                            { "type": "boolean" },
                            { "type": "null" }
                        ]
                    }
                }
            },
            "hmacSecret": { "type": "boolean" },
            "credProtect": credential_protection_policy_schema(),
            "minPinLength": { "type": "integer", "format": "uint32" }
        }
    })
}

fn authentication_extension_outputs_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "description": "Client extension results returned with an authentication credential.",
        "properties": {
            "appid": {
                "anyOf": [
                    { "type": "boolean" },
                    { "type": "null" }
                ]
            },
            "hmac_get_secret": {
                "anyOf": [
                    {
                        "type": "object",
                        "properties": {
                            "output1": { "type": "string" },
                            "output2": {
                                "anyOf": [
                                    { "type": "string" },
                                    { "type": "null" }
                                ]
                            }
                        },
                        "required": ["output1"]
                    },
                    { "type": "null" }
                ]
            }
        }
    })
}

/// A WebAuthn creation challenge, serialized exactly like the `webauthn-rs`
/// response while exposing a schema the client contract can lower.
#[derive(Debug, Serialize)]
#[serde(transparent)]
struct RegistrationChallenge(webauthn_rs::prelude::CreationChallengeResponse);

impl JsonSchema for RegistrationChallenge {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "PasskeyRegistrationChallenge".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::PasskeyRegistrationChallenge").into()
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "object",
            "description": "WebAuthn credential creation options for navigator.credentials.create().",
            "properties": {
                "publicKey": {
                    "type": "object",
                    "properties": {
                        "rp": {
                            "type": "object",
                            "properties": {
                                "name": { "type": "string" },
                                "id": { "type": "string" }
                            },
                            "required": ["name", "id"]
                        },
                        "user": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string" },
                                "name": { "type": "string" },
                                "displayName": { "type": "string" }
                            },
                            "required": ["id", "name", "displayName"]
                        },
                        "challenge": { "type": "string" },
                        "pubKeyCredParams": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "type": { "type": "string" },
                                    "alg": { "type": "integer", "format": "int32" }
                                },
                                "required": ["type", "alg"]
                            }
                        },
                        "timeout": { "type": "integer", "format": "uint32" },
                        "excludeCredentials": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "type": { "type": "string" },
                                    "id": { "type": "string" },
                                    "transports": {
                                        "type": "array",
                                        "items": { "type": "string" }
                                    }
                                },
                                "required": ["type", "id"]
                            }
                        },
                        "authenticatorSelection": {
                            "type": "object",
                            "properties": {
                                "authenticatorAttachment": { "type": "string" },
                                "residentKey": { "type": "string" },
                                "requireResidentKey": { "type": "boolean" },
                                "userVerification": { "type": "string" }
                            }
                        },
                        "attestation": { "type": "string" },
                        "hints": {
                            "type": "array",
                            "items": { "type": "string" }
                        },
                        "attestationFormats": {
                            "type": "array",
                            "items": { "type": "string" }
                        },
                        "extensions": registration_extension_inputs_schema()
                    },
                    "required": ["rp", "user", "challenge", "pubKeyCredParams"]
                }
            },
            "required": ["publicKey"]
        })
    }
}

/// A WebAuthn request challenge, serialized exactly like the `webauthn-rs`
/// response while exposing a schema the client contract can lower.
#[derive(Debug, Serialize)]
#[serde(transparent)]
struct AuthenticationChallenge(webauthn_rs::prelude::RequestChallengeResponse);

impl JsonSchema for AuthenticationChallenge {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "PasskeyAuthenticationChallenge".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::PasskeyAuthenticationChallenge").into()
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "object",
            "description": "WebAuthn credential request options for navigator.credentials.get().",
            "properties": {
                "publicKey": {
                    "type": "object",
                    "properties": {
                        "challenge": { "type": "string" },
                        "timeout": { "type": "integer", "format": "uint32" },
                        "rpId": { "type": "string" },
                        "allowCredentials": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "type": { "type": "string" },
                                    "id": { "type": "string" },
                                    "transports": {
                                        "type": "array",
                                        "items": { "type": "string" }
                                    }
                                },
                                "required": ["type", "id"]
                            }
                        },
                        "userVerification": { "type": "string" },
                        "hints": {
                            "type": "array",
                            "items": { "type": "string" }
                        },
                        "extensions": authentication_extension_inputs_schema()
                    },
                    "required": ["challenge", "rpId", "allowCredentials", "userVerification"]
                },
                "mediation": { "type": "string" }
            },
            "required": ["publicKey"]
        })
    }
}

/// A browser registration credential kept as raw JSON for exact `webauthn-rs`
/// deserialization.
#[derive(Debug, Deserialize)]
#[serde(transparent)]
struct RegistrationCredential(serde_json::Value);

impl JsonSchema for RegistrationCredential {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "PasskeyRegistrationCredential".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::PasskeyRegistrationCredential").into()
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "object",
            "description": "Registration credential produced by navigator.credentials.create().",
            "properties": {
                "id": { "type": "string" },
                "rawId": { "type": "string" },
                "type": { "type": "string" },
                "extensions": registration_extension_outputs_schema(),
                "clientExtensionResults": registration_extension_outputs_schema(),
                "response": {
                    "type": "object",
                    "properties": {
                        "attestationObject": { "type": "string" },
                        "clientDataJSON": { "type": "string" },
                        "transports": {
                            "anyOf": [
                                {
                                    "type": "array",
                                    "items": { "type": "string" }
                                },
                                { "type": "null" }
                            ]
                        }
                    },
                    "required": ["attestationObject", "clientDataJSON"]
                }
            },
            "required": ["id", "rawId", "type", "response"]
        })
    }
}

/// A browser authentication credential kept as raw JSON for exact
/// `webauthn-rs` deserialization.
#[derive(Debug, Deserialize)]
#[serde(transparent)]
struct AuthenticationCredential(serde_json::Value);

impl JsonSchema for AuthenticationCredential {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "PasskeyAuthenticationCredential".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::PasskeyAuthenticationCredential").into()
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "object",
            "description": "Authentication credential produced by navigator.credentials.get().",
            "properties": {
                "id": { "type": "string" },
                "rawId": { "type": "string" },
                "type": { "type": "string" },
                "extensions": authentication_extension_outputs_schema(),
                "clientExtensionResults": authentication_extension_outputs_schema(),
                "response": {
                    "type": "object",
                    "properties": {
                        "authenticatorData": { "type": "string" },
                        "clientDataJSON": { "type": "string" },
                        "signature": { "type": "string" },
                        "userHandle": {
                            "anyOf": [
                                { "type": "string" },
                                { "type": "null" }
                            ]
                        }
                    },
                    "required": ["authenticatorData", "clientDataJSON", "signature"]
                }
            },
            "required": ["id", "rawId", "type", "response"]
        })
    }
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct RegistrationStartResponse {
    ceremony_id: String,
    challenge: RegistrationChallenge,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct AuthenticationStartResponse {
    ceremony_id: String,
    challenge: AuthenticationChallenge,
}

/// Mountable passkey registration/authentication routes.
pub struct PasskeyRouter<B: AuthStore> {
    service: Arc<PasskeyService>,
    auth: Arc<AuthService<B>>,
    prefix: String,
}

impl<B: AuthStore> Clone for PasskeyRouter<B> {
    fn clone(&self) -> Self {
        Self {
            service: Arc::clone(&self.service),
            auth: Arc::clone(&self.auth),
            prefix: self.prefix.clone(),
        }
    }
}

impl<B: AuthStore> PasskeyRouter<B> {
    /// Create a passkey router.
    pub fn new(service: Arc<PasskeyService>, auth: Arc<AuthService<B>>) -> Self {
        Self {
            service,
            auth,
            prefix: "/auth/passkeys".to_owned(),
        }
    }

    /// Change the route prefix.
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into().trim_end_matches('/').to_owned();
        self
    }

    /// Register passkey routes.
    pub fn mount<S>(&self, app: &mut App<S>) -> Result<(), RouteError>
    where
        S: Send + Sync + 'static,
    {
        let service = Arc::clone(&self.service);
        app.post(&format!("{}/register/start", self.prefix))
            .input::<()>()
            .handle(move |ctx: Ctx<(), S>| {
                let service = Arc::clone(&service);
                async move { register_start(service, ctx).await }
            })?;
        let service = Arc::clone(&self.service);
        app.post(&format!("{}/register/finish", self.prefix))
            .input::<RegisterCredentialInput>()
            .handle(move |ctx: Ctx<RegisterCredentialInput, S>| {
                let service = Arc::clone(&service);
                async move { register_finish(service, ctx).await }
            })?;
        let service = Arc::clone(&self.service);
        let auth = Arc::clone(&self.auth);
        app.post(&format!("{}/login/start", self.prefix))
            .input::<EmailInput>()
            .handle(move |ctx: Ctx<EmailInput, S>| {
                let service = Arc::clone(&service);
                let auth = Arc::clone(&auth);
                async move { login_start(service, auth, ctx).await }
            })?;
        let service = Arc::clone(&self.service);
        let auth = Arc::clone(&self.auth);
        app.post(&format!("{}/login/finish", self.prefix))
            .input::<LoginCredentialInput>()
            .handle(move |ctx: Ctx<LoginCredentialInput, S>| {
                let service = Arc::clone(&service);
                let auth = Arc::clone(&auth);
                async move { login_finish(service, auth, ctx).await }
            })?;
        Ok(())
    }
}

async fn register_start<S: Send + Sync + 'static>(
    service: Arc<PasskeyService>,
    ctx: Ctx<(), S>,
) -> Result<Json<RegistrationStartResponse>, ProblemDetails> {
    let current = current_user(&ctx)?;
    let start = service
        .start_registration(&current.0.id, &current.0.email, &current.0.email)
        .await
        .map_err(|_| {
            problem(
                StatusCode::BAD_REQUEST,
                "Bad Request",
                "could not start passkey registration",
            )
        })?;
    Ok(Json(RegistrationStartResponse {
        ceremony_id: start.ceremony_id,
        challenge: RegistrationChallenge(start.challenge),
    }))
}

async fn register_finish<S: Send + Sync + 'static>(
    service: Arc<PasskeyService>,
    ctx: Ctx<RegisterCredentialInput, S>,
) -> Result<Json<OkResponse>, ProblemDetails> {
    let current = current_user(&ctx)?;
    let credential: RegisterPublicKeyCredential =
        serde_json::from_value(ctx.input.body.credential.0).map_err(|_| {
            problem(
                StatusCode::BAD_REQUEST,
                "Bad Request",
                "invalid passkey credential",
            )
        })?;
    service
        .finish_registration(&current.0.id, &ctx.input.body.ceremony_id, credential)
        .await
        .map_err(|_| {
            problem(
                StatusCode::BAD_REQUEST,
                "Bad Request",
                "passkey registration failed",
            )
        })?;
    Ok(Json(OkResponse { ok: true }))
}

async fn login_start<S: Send + Sync + 'static, B: AuthStore>(
    service: Arc<PasskeyService>,
    auth: Arc<AuthService<B>>,
    ctx: Ctx<EmailInput, S>,
) -> Result<Json<AuthenticationStartResponse>, ProblemDetails> {
    let email = ctx.input.body.email.trim().to_ascii_lowercase();
    // Unknown emails and accounts without a registered passkey share one
    // generic response. Only accounts that can actually complete a passkey
    // login receive ceremony state.
    let user = auth
        .store()
        .find_by_email(&email)
        .await
        .map_err(|_| passkey_login_failed())?
        .ok_or_else(passkey_login_failed)?;
    let start = service
        .start_authentication(&user.id)
        .await
        .map_err(|_| passkey_login_failed())?;
    Ok(Json(AuthenticationStartResponse {
        ceremony_id: start.ceremony_id,
        challenge: AuthenticationChallenge(start.challenge),
    }))
}

async fn login_finish<S: Send + Sync + 'static, B: AuthStore>(
    service: Arc<PasskeyService>,
    auth: Arc<AuthService<B>>,
    ctx: Ctx<LoginCredentialInput, S>,
) -> Result<Json<UserResponse>, ProblemDetails> {
    let credential: PublicKeyCredential =
        serde_json::from_value(ctx.input.body.credential.0.clone()).map_err(|_| {
            problem(
                StatusCode::BAD_REQUEST,
                "Bad Request",
                "invalid passkey credential",
            )
        })?;
    let success = service
        .finish_authentication_ceremony(&ctx.input.body.ceremony_id, credential)
        .await
        .map_err(|_| {
            problem(
                StatusCode::UNAUTHORIZED,
                "Unauthorized",
                "passkey login failed",
            )
        })?;
    let user = auth
        .load_user(&success.user_id)
        .await
        .map_err(|_| {
            problem(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                "user lookup failed",
            )
        })?
        .ok_or_else(|| {
            problem(
                StatusCode::UNAUTHORIZED,
                "Unauthorized",
                "passkey login failed",
            )
        })?;
    let session = ctx.extensions().get::<Session>().cloned().ok_or_else(|| {
        problem(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            "session middleware is required",
        )
    })?;
    auth.sign_in_session(&session, &user).await.map_err(|_| {
        problem(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            "could not create session",
        )
    })?;
    Ok(Json(UserResponse::from(user)))
}

fn current_user<C, S>(ctx: &Ctx<C, S>) -> Result<CurrentUser, ProblemDetails> {
    ctx.extensions()
        .get::<CurrentUser>()
        .cloned()
        .ok_or_else(|| {
            problem(
                StatusCode::UNAUTHORIZED,
                "Unauthorized",
                "authentication required",
            )
        })
}

fn problem(status: StatusCode, title: &'static str, detail: &str) -> ProblemDetails {
    ProblemDetails::new(status, title).with_detail(detail)
}

fn passkey_login_failed() -> ProblemDetails {
    problem(
        StatusCode::UNAUTHORIZED,
        "Unauthorized",
        "passkey login failed",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemoryPasskeyStore;
    use keldstone_auth_session::MemoryAuthStore;
    use webauthn_authenticator_rs::prelude::{Url, WebauthnAuthenticator};
    use webauthn_authenticator_rs::softpasskey::SoftPasskey;

    fn schema_json<T: JsonSchema>() -> serde_json::Value {
        serde_json::to_value(schemars::schema_for!(T)).expect("schema JSON")
    }

    /// Every object field present in a real webauthn-rs payload must be named
    /// in the hand-written contract schema at the same location. Optional
    /// fields may be absent from the payload, but fields the library emits
    /// must not be omitted from the schema.
    fn assert_payload_fields_are_declared(
        payload: &serde_json::Value,
        schema: &serde_json::Value,
        path: &str,
    ) {
        match payload {
            serde_json::Value::Object(fields) => {
                let Some(properties) = schema
                    .get("properties")
                    .and_then(serde_json::Value::as_object)
                else {
                    return;
                };
                for (name, value) in fields {
                    let child = properties.get(name).unwrap_or_else(|| {
                        panic!("payload field `{path}.{name}` is not declared by the schema")
                    });
                    assert_payload_fields_are_declared(value, child, &format!("{path}.{name}"));
                }
            }
            serde_json::Value::Array(items) => {
                let Some(item_schema) = schema.get("items") else {
                    return;
                };
                for (index, item) in items.iter().enumerate() {
                    assert_payload_fields_are_declared(
                        item,
                        item_schema,
                        &format!("{path}[{index}]"),
                    );
                }
            }
            _ => {}
        }
    }

    #[test]
    fn serialized_webauthn_payloads_are_covered_by_the_contract_schema() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let service =
                PasskeyService::new("localhost", "https://localhost", MemoryPasskeyStore::new())
                    .expect("service");
            let mut authenticator = SoftPasskey::new(true);
            let origin = Url::parse("https://localhost").expect("origin");

            let registration = service
                .start_registration("user-1", "alice@example.com", "Alice")
                .await
                .expect("registration start");
            let registration_challenge =
                serde_json::to_value(RegistrationChallenge(registration.challenge.clone()))
                    .expect("registration challenge JSON");
            let registration_schema = schema_json::<RegistrationChallenge>();
            assert_payload_fields_are_declared(
                &registration_challenge,
                &registration_schema,
                "registrationChallenge",
            );
            let extensions = registration_challenge["publicKey"]["extensions"]
                .as_object()
                .expect("webauthn-rs populates registration extensions");
            assert!(extensions.contains_key("credentialProtectionPolicy"));
            assert!(extensions.contains_key("enforceCredentialProtectionPolicy"));
            assert!(extensions.contains_key("uvm"));
            assert!(extensions.contains_key("credProps"));

            let credential = authenticator
                .do_registration(origin.clone(), registration.challenge)
                .expect("authenticator registration");
            let credential_json = serde_json::to_value(&credential).expect("credential JSON");
            let credential_schema = schema_json::<RegistrationCredential>();
            assert_payload_fields_are_declared(
                &credential_json,
                &credential_schema,
                "registrationCredential",
            );
            let mut browser_credential = credential_json.clone();
            let extensions = browser_credential
                .as_object_mut()
                .expect("credential object")
                .remove("extensions")
                .expect("webauthn-rs serializes the extensions field");
            browser_credential
                .as_object_mut()
                .expect("credential object")
                .insert("clientExtensionResults".to_owned(), extensions);
            assert_payload_fields_are_declared(
                &browser_credential,
                &credential_schema,
                "registrationCredential(clientExtensionResults)",
            );
            assert_eq!(
                credential_schema["properties"]["extensions"],
                credential_schema["properties"]["clientExtensionResults"]
            );
            let _: RegisterPublicKeyCredential =
                serde_json::from_value(credential_json).expect("extensions alias parses");
            let _: RegisterPublicKeyCredential =
                serde_json::from_value(browser_credential).expect("clientExtensionResults parses");
            service
                .finish_registration("user-1", &registration.ceremony_id, credential)
                .await
                .expect("registration finish");

            let authentication = service
                .start_authentication("user-1")
                .await
                .expect("authentication start");
            let authentication_challenge =
                serde_json::to_value(AuthenticationChallenge(authentication.challenge.clone()))
                    .expect("authentication challenge JSON");
            let authentication_schema = schema_json::<AuthenticationChallenge>();
            assert_payload_fields_are_declared(
                &authentication_challenge,
                &authentication_schema,
                "authenticationChallenge",
            );
            assert!(
                authentication_schema["properties"]["publicKey"]["properties"]["extensions"]
                    .is_object(),
                "authentication challenge schema must expose optional extensions"
            );

            let assertion = authenticator
                .do_authentication(origin, authentication.challenge)
                .expect("authenticator authentication");
            let assertion_json = serde_json::to_value(&assertion).expect("assertion JSON");
            let assertion_schema = schema_json::<AuthenticationCredential>();
            assert_payload_fields_are_declared(
                &assertion_json,
                &assertion_schema,
                "authenticationCredential",
            );
            let mut browser_assertion = assertion_json.clone();
            let extensions = browser_assertion
                .as_object_mut()
                .expect("assertion object")
                .remove("extensions")
                .expect("webauthn-rs serializes the extensions field");
            browser_assertion
                .as_object_mut()
                .expect("assertion object")
                .insert("clientExtensionResults".to_owned(), extensions);
            assert_payload_fields_are_declared(
                &browser_assertion,
                &assertion_schema,
                "authenticationCredential(clientExtensionResults)",
            );
            assert_eq!(
                assertion_schema["properties"]["extensions"],
                assertion_schema["properties"]["clientExtensionResults"]
            );
            let _: PublicKeyCredential =
                serde_json::from_value(assertion_json).expect("extensions alias parses");
            let _: PublicKeyCredential =
                serde_json::from_value(browser_assertion).expect("clientExtensionResults parses");
            service
                .finish_authentication_ceremony(&authentication.ceremony_id, assertion)
                .await
                .expect("authentication finish");
        });
    }

    #[test]
    fn login_start_hides_unknown_and_passkeyless_accounts() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let auth = Arc::new(AuthService::new(MemoryAuthStore::new()));
            auth.store()
                .create_user("exists@example.com", None)
                .await
                .expect("create account without passkeys");
            let passkey_user = auth
                .store()
                .create_user("passkey@example.com", None)
                .await
                .expect("create account with a passkey");
            let service = Arc::new(
                PasskeyService::new("localhost", "https://localhost", MemoryPasskeyStore::new())
                    .expect("service"),
            );
            let mut authenticator = SoftPasskey::new(true);
            let origin = Url::parse("https://localhost").expect("origin");
            let registration = service
                .start_registration(&passkey_user.id, "passkey@example.com", "Passkey User")
                .await
                .expect("registration start");
            let credential = authenticator
                .do_registration(origin, registration.challenge)
                .expect("authenticator registration");
            service
                .finish_registration(&passkey_user.id, &registration.ceremony_id, credential)
                .await
                .expect("registration finish");

            let mut app = App::new(());
            PasskeyRouter::new(service, auth)
                .mount(&mut app)
                .expect("mount routes");
            let client = app.test_client();

            let unknown = client
                .post("/auth/passkeys/login/start")
                .json(&serde_json::json!({ "email": "nobody@example.com" }))
                .expect("JSON body")
                .send()
                .await
                .expect("unknown email request");
            let passkeyless = client
                .post("/auth/passkeys/login/start")
                .json(&serde_json::json!({ "email": "exists@example.com" }))
                .expect("JSON body")
                .send()
                .await
                .expect("passkeyless account request");
            assert_eq!(unknown.status(), StatusCode::UNAUTHORIZED);
            assert_eq!(passkeyless.status(), unknown.status());
            assert_eq!(
                unknown.json::<serde_json::Value>().expect("unknown JSON"),
                passkeyless
                    .json::<serde_json::Value>()
                    .expect("passkeyless JSON")
            );

            let with_passkey = client
                .post("/auth/passkeys/login/start")
                .json(&serde_json::json!({ "email": "passkey@example.com" }))
                .expect("JSON body")
                .send()
                .await
                .expect("passkey account request");
            assert_eq!(with_passkey.status(), StatusCode::OK);
            let body = with_passkey
                .json::<serde_json::Value>()
                .expect("start response JSON");
            assert!(body["ceremonyId"].is_string());
            assert!(body["challenge"]["publicKey"].is_object());
        });
    }
}
