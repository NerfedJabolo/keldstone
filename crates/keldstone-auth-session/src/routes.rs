//! JSON account routes mounted on a Keldstone application.

use std::sync::Arc;

use keldstone::cookies::CookieJar;
use keldstone::sessions::Session;
use keldstone::{
    App, Ctx, Input, IntoResponse, Json, NoContent, Response, ResponseContract, RouteError,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::cookies::{clear_remember_cookie, read_remember, remember_cookie};
use crate::error::{AuthError, AuthResult};
use crate::headers::apply_sensitive_headers;
use crate::layer::AuthLayer;
use crate::service::AuthService;
use crate::store::AuthStore;
use crate::user::{CurrentUser, UserResponse};

#[derive(Debug, Deserialize, JsonSchema)]
struct Credentials {
    email: String,
    password: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct LoginRequest {
    email: String,
    password: String,
    #[serde(default)]
    remember: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct EmailRequest {
    email: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct TokenRequest {
    token: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ResetRequest {
    token: String,
    new_password: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct StepUpRequest {
    password: String,
}

#[derive(Debug, Serialize, JsonSchema)]
struct OkResponse {
    ok: bool,
}

#[derive(Input)]
struct RegisterInput {
    #[input(body)]
    body: Credentials,
}

#[derive(Input)]
struct LoginInput {
    #[input(body)]
    body: LoginRequest,
}

#[derive(Input)]
struct EmailInput {
    #[input(body)]
    body: EmailRequest,
}

#[derive(Input)]
struct TokenInput {
    #[input(body)]
    body: TokenRequest,
}

#[derive(Input)]
struct ResetInput {
    #[input(body)]
    body: ResetRequest,
}

#[derive(Input)]
struct StepUpInput {
    #[input(body)]
    body: StepUpRequest,
}

/// A sensitive auth response with no-store and nosniff headers.
///
/// The wrapper delegates the response contract so generated clients and
/// OpenAPI output keep the same schemas as the wrapped `Json`/`NoContent`
/// response.
struct Sensitive<T>(T);

impl<T: IntoResponse> IntoResponse for Sensitive<T> {
    fn into_response(self) -> Response {
        let mut response = self.0.into_response();
        apply_sensitive_headers(&mut response);
        response
    }

    fn contract() -> Option<ResponseContract> {
        T::contract()
    }
}

/// Mountable auth router.
pub struct AuthRouter<B: AuthStore> {
    service: Arc<AuthService<B>>,
    prefix: String,
}

impl<B: AuthStore> Clone for AuthRouter<B> {
    fn clone(&self) -> Self {
        Self {
            service: Arc::clone(&self.service),
            prefix: self.prefix.clone(),
        }
    }
}

impl<B: AuthStore> AuthRouter<B> {
    /// Create a router for a service using the default `/auth` prefix.
    pub fn new(service: Arc<AuthService<B>>) -> Self {
        Self {
            service,
            prefix: "/auth".to_owned(),
        }
    }

    /// Change the route prefix (no trailing slash).
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into().trim_end_matches('/').to_owned();
        self
    }

    /// Middleware that populates current-user extensions.
    pub fn layer(&self) -> AuthLayer<B> {
        AuthLayer::new(Arc::clone(&self.service))
    }

    /// Register routes on an application.
    pub fn mount<S>(&self, app: &mut App<S>) -> Result<(), RouteError>
    where
        S: Send + Sync + 'static,
    {
        let prefix = self.prefix.clone();
        let service = Arc::clone(&self.service);
        app.post(&format!("{prefix}/register"))
            .input::<RegisterInput>()
            .handle(move |ctx: Ctx<RegisterInput, S>| {
                let service = Arc::clone(&service);
                async move { register(service, ctx).await }
            })?;
        let service = Arc::clone(&self.service);
        app.post(&format!("{prefix}/login"))
            .input::<LoginInput>()
            .handle(move |ctx: Ctx<LoginInput, S>| {
                let service = Arc::clone(&service);
                async move { login(service, ctx).await }
            })?;
        let service = Arc::clone(&self.service);
        app.post(&format!("{prefix}/step-up"))
            .input::<StepUpInput>()
            .handle(move |ctx: Ctx<StepUpInput, S>| {
                let service = Arc::clone(&service);
                async move { step_up(service, ctx).await }
            })?;
        let service = Arc::clone(&self.service);
        app.post(&format!("{prefix}/step-up/magic-link"))
            .input::<()>()
            .handle(move |ctx: Ctx<(), S>| {
                let service = Arc::clone(&service);
                async move { step_up_magic_link(service, ctx).await }
            })?;
        let service = Arc::clone(&self.service);
        app.post(&format!("{prefix}/step-up/magic-link/consume"))
            .input::<TokenInput>()
            .handle(move |ctx: Ctx<TokenInput, S>| {
                let service = Arc::clone(&service);
                async move { consume_step_up_magic_link(service, ctx).await }
            })?;
        let service = Arc::clone(&self.service);
        app.post(&format!("{prefix}/logout"))
            .input::<()>()
            .handle(move |ctx: Ctx<(), S>| {
                let service = Arc::clone(&service);
                async move { logout(service, ctx).await }
            })?;
        let service = Arc::clone(&self.service);
        app.post(&format!("{prefix}/logout-everywhere"))
            .input::<()>()
            .handle(move |ctx: Ctx<(), S>| {
                let service = Arc::clone(&service);
                async move { logout_everywhere(service, ctx).await }
            })?;
        app.get(&format!("{prefix}/me"))
            .input::<()>()
            .handle(|ctx: Ctx<(), S>| async move { me(ctx).await })?;
        let service = Arc::clone(&self.service);
        app.post(&format!("{prefix}/verify-email"))
            .input::<TokenInput>()
            .handle(move |ctx: Ctx<TokenInput, S>| {
                let service = Arc::clone(&service);
                async move { verify_email(service, ctx).await }
            })?;
        let service = Arc::clone(&self.service);
        app.post(&format!("{prefix}/password/forgot"))
            .input::<EmailInput>()
            .handle(move |ctx: Ctx<EmailInput, S>| {
                let service = Arc::clone(&service);
                async move { forgot_password(service, ctx).await }
            })?;
        let service = Arc::clone(&self.service);
        app.post(&format!("{prefix}/password/reset"))
            .input::<ResetInput>()
            .handle(move |ctx: Ctx<ResetInput, S>| {
                let service = Arc::clone(&service);
                async move { reset_password(service, ctx).await }
            })?;
        let service = Arc::clone(&self.service);
        app.post(&format!("{prefix}/magic-link"))
            .input::<EmailInput>()
            .handle(move |ctx: Ctx<EmailInput, S>| {
                let service = Arc::clone(&service);
                async move { magic_link(service, ctx).await }
            })?;
        let service = Arc::clone(&self.service);
        app.post(&format!("{prefix}/magic-link/consume"))
            .input::<TokenInput>()
            .handle(move |ctx: Ctx<TokenInput, S>| {
                let service = Arc::clone(&service);
                async move { consume_magic_link(service, ctx).await }
            })?;
        Ok(())
    }
}

async fn register<S: Send + Sync + 'static, B: AuthStore>(
    service: Arc<AuthService<B>>,
    ctx: Ctx<RegisterInput, S>,
) -> AuthResult<Sensitive<Json<UserResponse>>> {
    let user = service
        .register(&ctx.input.body.email, &ctx.input.body.password)
        .await?;
    let _ = service
        .request_email_verification_with_locale(&user.email, request_locale(&ctx))
        .await;
    Ok(Sensitive(Json(UserResponse::from(user))))
}

async fn login<S: Send + Sync + 'static, B: AuthStore>(
    service: Arc<AuthService<B>>,
    ctx: Ctx<LoginInput, S>,
) -> AuthResult<Sensitive<Json<UserResponse>>> {
    let remember = ctx.input.body.remember;
    let user = service
        .login(&ctx.input.body.email, &ctx.input.body.password)
        .await?;
    let session = require_session(&ctx)?;
    service.sign_in_session(&session, &user).await?;
    if remember {
        let jar = ctx
            .extensions()
            .get::<CookieJar>()
            .cloned()
            .ok_or_else(|| AuthError::internal("cookie middleware is required for remember-me"))?;
        let token = service.issue_remember(&user.id).await?;
        jar.add(remember_cookie(service.config(), &token));
    }
    Ok(Sensitive(Json(UserResponse::from(user))))
}

async fn step_up<S: Send + Sync + 'static, B: AuthStore>(
    service: Arc<AuthService<B>>,
    ctx: Ctx<StepUpInput, S>,
) -> AuthResult<Sensitive<Json<OkResponse>>> {
    let session = require_session(&ctx)?;
    service.step_up(&session, &ctx.input.body.password).await?;
    Ok(Sensitive(Json(OkResponse { ok: true })))
}

async fn step_up_magic_link<S: Send + Sync + 'static, B: AuthStore>(
    service: Arc<AuthService<B>>,
    ctx: Ctx<(), S>,
) -> AuthResult<Sensitive<Json<OkResponse>>> {
    let session = require_session(&ctx)?;
    let _ = service
        .request_step_up_magic_link_with_locale(&session, request_locale(&ctx))
        .await?;
    Ok(Sensitive(Json(OkResponse { ok: true })))
}

async fn consume_step_up_magic_link<S: Send + Sync + 'static, B: AuthStore>(
    service: Arc<AuthService<B>>,
    ctx: Ctx<TokenInput, S>,
) -> AuthResult<Sensitive<Json<OkResponse>>> {
    let session = require_session(&ctx)?;
    service
        .consume_step_up_magic_link(&session, &ctx.input.body.token)
        .await?;
    Ok(Sensitive(Json(OkResponse { ok: true })))
}

async fn logout<S: Send + Sync + 'static, B: AuthStore>(
    service: Arc<AuthService<B>>,
    ctx: Ctx<(), S>,
) -> AuthResult<Sensitive<NoContent>> {
    let session = require_session(&ctx)?;
    let session_id = session.id();
    service.revoke_session(&session_id).await?;
    if let Some(jar) = ctx.extensions().get::<CookieJar>().cloned() {
        if let Some(token) = read_remember(&jar, service.config()) {
            let _ = service.revoke_remember(&token).await;
        }
        jar.add(clear_remember_cookie(service.config()));
    }
    session.destroy();
    Ok(Sensitive(NoContent))
}

async fn logout_everywhere<S: Send + Sync + 'static, B: AuthStore>(
    service: Arc<AuthService<B>>,
    ctx: Ctx<(), S>,
) -> AuthResult<Sensitive<NoContent>> {
    let Some(current) = ctx.extensions().get::<CurrentUser>().cloned() else {
        return Err(AuthError::unauthenticated());
    };
    service.revoke_all_sessions(&current.0.id).await?;
    if let Some(session) = ctx.extensions().get::<Session>() {
        session.destroy();
    }
    if let Some(jar) = ctx.extensions().get::<CookieJar>().cloned() {
        jar.add(clear_remember_cookie(service.config()));
    }
    Ok(Sensitive(NoContent))
}

async fn me<S: Send + Sync + 'static>(
    ctx: Ctx<(), S>,
) -> AuthResult<Sensitive<Json<UserResponse>>> {
    let current = ctx
        .extensions()
        .get::<CurrentUser>()
        .ok_or_else(AuthError::unauthenticated)?;
    Ok(Sensitive(Json(UserResponse::from(&current.0))))
}

async fn verify_email<S: Send + Sync + 'static, B: AuthStore>(
    service: Arc<AuthService<B>>,
    ctx: Ctx<TokenInput, S>,
) -> AuthResult<Sensitive<Json<OkResponse>>> {
    service.verify_email(&ctx.input.body.token).await?;
    Ok(Sensitive(Json(OkResponse { ok: true })))
}

async fn forgot_password<S: Send + Sync + 'static, B: AuthStore>(
    service: Arc<AuthService<B>>,
    ctx: Ctx<EmailInput, S>,
) -> AuthResult<Sensitive<Json<OkResponse>>> {
    let _ = service
        .request_password_reset_with_locale(&ctx.input.body.email, request_locale(&ctx))
        .await?;
    Ok(Sensitive(Json(OkResponse { ok: true })))
}

async fn reset_password<S: Send + Sync + 'static, B: AuthStore>(
    service: Arc<AuthService<B>>,
    ctx: Ctx<ResetInput, S>,
) -> AuthResult<Sensitive<Json<OkResponse>>> {
    service
        .reset_password(&ctx.input.body.token, &ctx.input.body.new_password)
        .await?;
    Ok(Sensitive(Json(OkResponse { ok: true })))
}

async fn magic_link<S: Send + Sync + 'static, B: AuthStore>(
    service: Arc<AuthService<B>>,
    ctx: Ctx<EmailInput, S>,
) -> AuthResult<Sensitive<Json<OkResponse>>> {
    let _ = service
        .request_magic_link_with_locale(&ctx.input.body.email, request_locale(&ctx))
        .await?;
    Ok(Sensitive(Json(OkResponse { ok: true })))
}

async fn consume_magic_link<S: Send + Sync + 'static, B: AuthStore>(
    service: Arc<AuthService<B>>,
    ctx: Ctx<TokenInput, S>,
) -> AuthResult<Sensitive<Json<UserResponse>>> {
    let user = service.consume_magic_link(&ctx.input.body.token).await?;
    let session = require_session(&ctx)?;
    service.sign_in_session(&session, &user).await?;
    Ok(Sensitive(Json(UserResponse::from(user))))
}

fn require_session<C, S>(ctx: &Ctx<C, S>) -> AuthResult<Session> {
    ctx.extensions()
        .get::<Session>()
        .cloned()
        .ok_or_else(|| AuthError::internal("session middleware is required"))
}

#[cfg(feature = "i18n")]
fn request_locale<C, S>(ctx: &Ctx<C, S>) -> Option<&str> {
    ctx.extensions()
        .get::<keldstone_i18n::Locale>()
        .map(keldstone_i18n::Locale::as_str)
}

#[cfg(not(feature = "i18n"))]
fn request_locale<C, S>(_ctx: &Ctx<C, S>) -> Option<&str> {
    None
}
