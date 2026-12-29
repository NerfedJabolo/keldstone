//! Passkey JSON routes backed by `keldstone-auth-session`.

use std::sync::Arc;

use keldstone::http::StatusCode;
use keldstone::sessions::Session;
use keldstone::{App, Ctx, Input, Json, ProblemDetails, RouteError};
use keldstone_auth_session::{AuthService, AuthStore, CurrentUser, UserResponse};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use webauthn_rs::prelude::{PublicKeyCredential, RegisterPublicKeyCredential};

use crate::PasskeyService;

#[derive(Debug, Deserialize, JsonSchema)]
struct EmailBody {
    email: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct CredentialBody {
    ceremony_id: String,
    credential: serde_json::Value,
}

#[derive(Input)]
struct EmailInput {
    #[input(body)]
    body: EmailBody,
}

#[derive(Input)]
struct CredentialInput {
    #[input(body)]
    body: CredentialBody,
}

#[derive(Debug, Serialize, JsonSchema)]
struct OkResponse {
    ok: bool,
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
            .input::<CredentialInput>()
            .handle(move |ctx: Ctx<CredentialInput, S>| {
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
            .input::<CredentialInput>()
            .handle(move |ctx: Ctx<CredentialInput, S>| {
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
) -> Result<Json<serde_json::Value>, ProblemDetails> {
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
    Ok(Json(serde_json::json!({
        "ceremonyId": start.ceremony_id,
        "challenge": start.challenge,
    })))
}

async fn register_finish<S: Send + Sync + 'static>(
    service: Arc<PasskeyService>,
    ctx: Ctx<CredentialInput, S>,
) -> Result<Json<OkResponse>, ProblemDetails> {
    let current = current_user(&ctx)?;
    let credential: RegisterPublicKeyCredential = serde_json::from_value(ctx.input.body.credential)
        .map_err(|_| {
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
) -> Result<Json<serde_json::Value>, ProblemDetails> {
    let email = ctx.input.body.email.trim().to_ascii_lowercase();
    let user = auth
        .store()
        .find_by_email(&email)
        .await
        .map_err(|_| {
            problem(
                StatusCode::UNAUTHORIZED,
                "Unauthorized",
                "passkey login failed",
            )
        })?
        .ok_or_else(|| {
            problem(
                StatusCode::UNAUTHORIZED,
                "Unauthorized",
                "passkey login failed",
            )
        })?;
    let start = service.start_authentication(&user.id).await.map_err(|_| {
        problem(
            StatusCode::BAD_REQUEST,
            "Bad Request",
            "could not start passkey login",
        )
    })?;
    Ok(Json(serde_json::json!({
        "ceremonyId": start.ceremony_id,
        "challenge": start.challenge,
    })))
}

async fn login_finish<S: Send + Sync + 'static, B: AuthStore>(
    service: Arc<PasskeyService>,
    auth: Arc<AuthService<B>>,
    ctx: Ctx<CredentialInput, S>,
) -> Result<Json<UserResponse>, ProblemDetails> {
    let credential: PublicKeyCredential = serde_json::from_value(ctx.input.body.credential.clone())
        .map_err(|_| {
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
