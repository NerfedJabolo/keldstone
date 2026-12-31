//! Representative applications for every schema-bearing router.
//!
//! Every builder uses in-memory stores and makes no network connection. The
//! applications are constructed only for route/contract inspection; handlers
//! are never required to serve a request.

use std::sync::Arc;
use std::time::Duration;

use keldstone::cookies::CookieManager;
use keldstone::sessions::{Key, MemorySessionStore, Sessions};
use keldstone::{
    App, Created, Ctx, Json, JsonSchema, MessagePackCodec, NoContent, WebSocketCodecSession,
    WebSocketOptions,
};
use keldstone_auth_api_key::{ApiKeyRouter, ApiKeyService, MemoryApiKeyStore};
use keldstone_auth_oauth::{OAuthClient, OAuthRouter, ProviderConfig};
use keldstone_auth_passkey::{MemoryPasskeyStore, PasskeyRouter, PasskeyService};
use keldstone_auth_saml::{MemorySamlStore, SamlAdminRouter, SamlRouter, SamlService};
use keldstone_auth_session::{AuthConfig, AuthRouter, AuthService, MemoryAuthStore};
use keldstone_auth_sso::{
    ClientSecretCipher, MemorySsoStore, SsoAdminRouter, SsoRouter, SsoService,
};
use keldstone_docs_examples::{adapters, client_workflow};
use keldstone_orgs::{MemoryOrgStore, OrgRouter, OrgService};
use keldstone_scim::{MemoryScimStore, ScimAdminRouter, ScimRouter, ScimService};
use serde::Serialize;

type BuildResult = Result<App<()>, String>;

fn auth_service() -> Arc<AuthService<MemoryAuthStore>> {
    Arc::new(
        AuthService::new(MemoryAuthStore::new()).with_config(AuthConfig {
            public_url: "http://example.test".to_owned(),
            secure_cookies: false,
            ..AuthConfig::default()
        }),
    )
}

fn sessions() -> Sessions {
    Sessions::new(MemorySessionStore::new(), Key::from(&[37_u8; 64]))
        .secure(false)
        .ttl(Duration::from_secs(3600))
}

/// Lay the cookie, session, and auth layers without mounting `AuthRouter`.
///
/// Routers that read `CurrentUser` or `Session` are constructed this way so
/// their route catalogs contain only the router under audit.
fn auth_layer_app(service: &Arc<AuthService<MemoryAuthStore>>) -> App<()> {
    let auth_router = AuthRouter::new(Arc::clone(service));
    App::new(())
        .layer(CookieManager::new())
        .layer(sessions())
        .layer(auth_router.layer())
}

/// Core buffered JSON typed routes.
pub fn core_items() -> BuildResult {
    client_workflow::items_app().map_err(|error| error.to_string())
}

/// Core typed WebSocket route with MessagePack codec metadata.
pub fn core_websocket() -> BuildResult {
    Ok(adapters::websocket_app())
}

/// Event payload for the core streaming-response route.
#[derive(Serialize, JsonSchema)]
struct StreamEvent {
    sequence: u32,
    message: String,
}

async fn stream_events(_ctx: Ctx<(), ()>) -> NoContent {
    NoContent
}

/// Core typed SSE response route (the declaration is what AsyncAPI inspects).
pub fn core_streaming() -> BuildResult {
    let mut app = App::new(());
    app.get("/events")
        .input::<()>()
        .operation_id("streamEvents")
        .summary("Stream events")
        .tag("events")
        .response_sse::<StreamEvent>()
        .handle(stream_events)
        .map_err(|error| error.to_string())?;
    Ok(app)
}

/// `keldstone-auth-session` routes.
pub fn auth_session() -> BuildResult {
    let service = auth_service();
    let router = AuthRouter::new(Arc::clone(&service));
    let mut app = auth_layer_app(&service);
    router.mount(&mut app).map_err(|error| error.to_string())?;
    Ok(app)
}

/// `keldstone-auth-api-key` routes.
pub fn auth_api_key() -> BuildResult {
    let auth = auth_service();
    let mut app = auth_layer_app(&auth);
    ApiKeyRouter::new(Arc::new(ApiKeyService::new(MemoryApiKeyStore::new())))
        .mount(&mut app)
        .map_err(|error| error.to_string())?;
    Ok(app)
}

/// `keldstone-auth-oauth` routes with an offline provider registration.
pub fn auth_oauth() -> BuildResult {
    let auth = auth_service();
    let client = OAuthClient::new().with_provider(
        "example",
        ProviderConfig::github("client", "secret", "https://app.example.test/callback"),
    );
    let mut app = auth_layer_app(&auth);
    OAuthRouter::new(Arc::new(client), auth)
        .mount(&mut app)
        .map_err(|error| error.to_string())?;
    Ok(app)
}

/// `keldstone-auth-passkey` routes with a local WebAuthn configuration.
pub fn auth_passkey() -> BuildResult {
    let auth = auth_service();
    let passkey = Arc::new(
        PasskeyService::new("localhost", "https://localhost", MemoryPasskeyStore::new())
            .map_err(|error| error.to_string())?,
    );
    let mut app = auth_layer_app(&auth);
    PasskeyRouter::new(passkey, auth)
        .mount(&mut app)
        .map_err(|error| error.to_string())?;
    Ok(app)
}

fn sso_service() -> Arc<SsoService<MemoryAuthStore, MemoryOrgStore, MemorySsoStore>> {
    Arc::new(SsoService::new(
        MemorySsoStore::new(),
        auth_service(),
        Arc::new(OrgService::new(MemoryOrgStore::new())),
        ClientSecretCipher::new([9_u8; 32]),
    ))
}

/// `keldstone-auth-sso` login routes.
pub fn auth_sso() -> BuildResult {
    let service = sso_service();
    let mut app = auth_layer_app(service.auth());
    SsoRouter::new(service)
        .mount(&mut app)
        .map_err(|error| error.to_string())?;
    Ok(app)
}

/// `keldstone-auth-sso` administration routes.
pub fn auth_sso_admin() -> BuildResult {
    let service = sso_service();
    let mut app = auth_layer_app(service.auth());
    SsoAdminRouter::new(service)
        .mount(&mut app)
        .map_err(|error| error.to_string())?;
    Ok(app)
}

fn saml_service() -> Arc<SamlService<MemoryAuthStore, MemoryOrgStore, MemorySamlStore>> {
    Arc::new(SamlService::new(
        MemorySamlStore::new(),
        auth_service(),
        Arc::new(OrgService::new(MemoryOrgStore::new())),
    ))
}

/// `keldstone-auth-saml` login and SP metadata routes.
pub fn auth_saml() -> BuildResult {
    let service = saml_service();
    let mut app = auth_layer_app(service.auth());
    SamlRouter::new(service)
        .mount(&mut app)
        .map_err(|error| error.to_string())?;
    Ok(app)
}

/// `keldstone-auth-saml` administration routes.
pub fn auth_saml_admin() -> BuildResult {
    let service = saml_service();
    let mut app = auth_layer_app(service.auth());
    SamlAdminRouter::new(service)
        .mount(&mut app)
        .map_err(|error| error.to_string())?;
    Ok(app)
}

/// `keldstone-orgs` routes.
pub fn orgs() -> BuildResult {
    let auth = auth_service();
    let mut app = auth_layer_app(&auth);
    OrgRouter::new(Arc::new(OrgService::new(MemoryOrgStore::new())))
        .mount(&mut app)
        .map_err(|error| error.to_string())?;
    Ok(app)
}

fn scim_service() -> Arc<ScimService<MemoryAuthStore, MemoryOrgStore, MemoryScimStore>> {
    Arc::new(ScimService::new(
        MemoryScimStore::new(),
        auth_service(),
        Arc::new(OrgService::new(MemoryOrgStore::new())),
    ))
}

/// `keldstone-scim` raw SCIM 2.0 routes.
pub fn scim() -> BuildResult {
    let mut app = App::new(());
    ScimRouter::new(scim_service())
        .mount(&mut app)
        .map_err(|error| error.to_string())?;
    Ok(app)
}

/// `keldstone-scim` raw token-administration routes.
pub fn scim_admin() -> BuildResult {
    let service = scim_service();
    let mut app = auth_layer_app(service.auth());
    ScimAdminRouter::new(service)
        .mount(&mut app)
        .map_err(|error| error.to_string())?;
    Ok(app)
}

async fn combined_get_item(
    ctx: Ctx<client_workflow::GetItemInput, ()>,
) -> Result<Json<client_workflow::Item>, client_workflow::ItemError> {
    Ok(Json(client_workflow::Item {
        id: ctx.id.clone(),
        name: format!("item-{}", ctx.id),
    }))
}

async fn combined_create_item(
    ctx: Ctx<client_workflow::CreateItemInput, ()>,
) -> Result<Created<client_workflow::Item>, client_workflow::ItemError> {
    Ok(Created(client_workflow::Item {
        id: "item-1".to_owned(),
        name: ctx.draft.name.clone(),
    }))
}

async fn combined_chat(
    _session: WebSocketCodecSession<
        adapters::RoomInput,
        (),
        adapters::ClientMessage,
        adapters::ServerMessage,
        MessagePackCodec,
    >,
) {
}

/// Mount every representative public router that can coexist in one app.
///
/// This is the combined baseline for route catalogs, manifest v2-v6, OpenAPI,
/// AsyncAPI, and client generation. `PasskeyRouter` is mounted together with
/// the other companion routers; see `COMBINED_APP_INCLUDED` in the audit
/// registry for the participating fixtures.
pub fn combined_app() -> BuildResult {
    let auth = auth_service();
    let mut app = auth_layer_app(&auth);

    // Core typed JSON routes mirror `client_workflow::items_app`.
    app.get("/items/{id}")
        .input::<client_workflow::GetItemInput>()
        .operation_id("getItem")
        .summary("Get an item")
        .tag("items")
        .errors::<client_workflow::ItemError>()
        .handle(combined_get_item)
        .map_err(|error| error.to_string())?;
    app.post("/items")
        .input::<client_workflow::CreateItemInput>()
        .operation_id("createItem")
        .summary("Create an item")
        .tag("items")
        .errors::<client_workflow::ItemError>()
        .handle(combined_create_item)
        .map_err(|error| error.to_string())?;

    // Core typed SSE and WebSocket routes mirror the core streaming/WebSocket
    // fixtures so the combined app exercises every manifest transport.
    app.get("/events")
        .input::<()>()
        .operation_id("streamEvents")
        .summary("Stream events")
        .tag("events")
        .response_sse::<StreamEvent>()
        .handle(stream_events)
        .map_err(|error| error.to_string())?;
    app.websocket("/chat/{room}")
        .name("chat")
        .summary("Chat room")
        .tag("chat")
        .operation_id("chat")
        .input::<adapters::RoomInput>()
        .codec(MessagePackCodec::new().max_message_size(4096))
        .messages::<adapters::ClientMessage, adapters::ServerMessage>()
        .options(WebSocketOptions::new().protocols(["chat"]))
        .handle(combined_chat)
        .map_err(|error| error.to_string())?;

    AuthRouter::new(Arc::clone(&auth))
        .mount(&mut app)
        .map_err(|error| error.to_string())?;
    ApiKeyRouter::new(Arc::new(ApiKeyService::new(MemoryApiKeyStore::new())))
        .mount(&mut app)
        .map_err(|error| error.to_string())?;
    let oauth_client = OAuthClient::new().with_provider(
        "example",
        ProviderConfig::github("client", "secret", "https://app.example.test/callback"),
    );
    OAuthRouter::new(Arc::new(oauth_client), Arc::clone(&auth))
        .mount(&mut app)
        .map_err(|error| error.to_string())?;
    let passkey = Arc::new(
        PasskeyService::new("localhost", "https://localhost", MemoryPasskeyStore::new())
            .map_err(|error| error.to_string())?,
    );
    PasskeyRouter::new(passkey, Arc::clone(&auth))
        .mount(&mut app)
        .map_err(|error| error.to_string())?;

    let sso = sso_service();
    SsoRouter::new(Arc::clone(&sso))
        .mount(&mut app)
        .map_err(|error| error.to_string())?;
    SsoAdminRouter::new(sso)
        .mount(&mut app)
        .map_err(|error| error.to_string())?;

    let saml = saml_service();
    SamlRouter::new(Arc::clone(&saml))
        .mount(&mut app)
        .map_err(|error| error.to_string())?;
    SamlAdminRouter::new(saml)
        .mount(&mut app)
        .map_err(|error| error.to_string())?;

    OrgRouter::new(Arc::new(OrgService::new(MemoryOrgStore::new())))
        .mount(&mut app)
        .map_err(|error| error.to_string())?;

    let scim = scim_service();
    ScimRouter::new(Arc::clone(&scim))
        .mount(&mut app)
        .map_err(|error| error.to_string())?;
    ScimAdminRouter::new(scim)
        .mount(&mut app)
        .map_err(|error| error.to_string())?;

    Ok(app)
}
