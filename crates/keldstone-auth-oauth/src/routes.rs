//! JSON/redirect OAuth login routes backed by `keldstone-auth-session`.

use std::sync::Arc;

use keldstone::http::StatusCode;
use keldstone::sessions::Session;
use keldstone::{
    App, Ctx, Input, IntoResponse, Json, ProblemDetails, Redirect, Response, RouteError,
};
use keldstone_auth_session::{AuthService, AuthStore, UserResponse};

use crate::OAuthClient;

#[derive(Input)]
struct ProviderInput {
    #[input(path)]
    provider: String,
}

#[derive(Input)]
struct CallbackInput {
    #[input(path)]
    provider: String,
    #[input(query)]
    code: Option<String>,
    #[input(query)]
    state: Option<String>,
    #[input(query)]
    error: Option<String>,
}

/// Mountable OAuth callback router.
pub struct OAuthRouter<B: AuthStore> {
    client: Arc<OAuthClient>,
    auth: Arc<AuthService<B>>,
    success_redirect: Option<String>,
    prefix: String,
}

impl<B: AuthStore> Clone for OAuthRouter<B> {
    fn clone(&self) -> Self {
        Self {
            client: Arc::clone(&self.client),
            auth: Arc::clone(&self.auth),
            success_redirect: self.success_redirect.clone(),
            prefix: self.prefix.clone(),
        }
    }
}

impl<B: AuthStore> OAuthRouter<B> {
    /// Create a router for an OAuth client and auth service.
    pub fn new(client: Arc<OAuthClient>, auth: Arc<AuthService<B>>) -> Self {
        Self {
            client,
            auth,
            success_redirect: None,
            prefix: "/auth/oauth".to_owned(),
        }
    }

    /// Redirect here after successful callback sign-in instead of returning JSON.
    pub fn success_redirect(mut self, location: impl Into<String>) -> Self {
        self.success_redirect = Some(location.into());
        self
    }

    /// Change the route prefix.
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into().trim_end_matches('/').to_owned();
        self
    }

    /// Register the OAuth start/callback routes.
    pub fn mount<S>(&self, app: &mut App<S>) -> Result<(), RouteError>
    where
        S: Send + Sync + 'static,
    {
        let client = Arc::clone(&self.client);
        app.get(&format!("{}/{{provider}}/start", self.prefix))
            .input::<ProviderInput>()
            .handle(move |ctx: Ctx<ProviderInput, S>| {
                let client = Arc::clone(&client);
                async move {
                    let start = client.begin(&ctx.input.provider).await.map_err(|_| {
                        problem(
                            StatusCode::BAD_GATEWAY,
                            "Bad Gateway",
                            "could not start OAuth login",
                        )
                    })?;
                    Ok::<Response, ProblemDetails>(
                        Redirect::found(start.authorization_url).into_response(),
                    )
                }
            })?;
        let client = Arc::clone(&self.client);
        let auth = Arc::clone(&self.auth);
        let success_redirect = self.success_redirect.clone();
        app.get(&format!("{}/{{provider}}/callback", self.prefix))
            .input::<CallbackInput>()
            .handle(move |ctx: Ctx<CallbackInput, S>| {
                let client = Arc::clone(&client);
                let auth = Arc::clone(&auth);
                let success_redirect = success_redirect.clone();
                async move { callback(client, auth, success_redirect, ctx).await }
            })?;
        Ok(())
    }
}

async fn callback<S: Send + Sync + 'static, B: AuthStore>(
    client: Arc<OAuthClient>,
    auth: Arc<AuthService<B>>,
    success_redirect: Option<String>,
    ctx: Ctx<CallbackInput, S>,
) -> Result<Response, ProblemDetails> {
    if let Some(error) = ctx.input.error.as_deref() {
        return Err(problem(
            StatusCode::UNAUTHORIZED,
            "OAuth provider rejected the login",
            &error.chars().take(128).collect::<String>(),
        ));
    }
    let code = ctx
        .input
        .code
        .as_deref()
        .ok_or_else(|| problem(StatusCode::BAD_REQUEST, "Bad Request", "missing code"))?;
    let state = ctx
        .input
        .state
        .as_deref()
        .ok_or_else(|| problem(StatusCode::BAD_REQUEST, "Bad Request", "missing state"))?;
    let identity = client
        .complete(&ctx.input.provider, code, state)
        .await
        .map_err(|_| {
            problem(
                StatusCode::UNAUTHORIZED,
                "Unauthorized",
                "OAuth login failed",
            )
        })?;
    let user = auth
        .external_login(
            &identity.provider,
            &identity.subject,
            identity.email.as_deref(),
            identity.email_verified,
        )
        .await
        .map_err(|_| {
            problem(
                StatusCode::UNAUTHORIZED,
                "Unauthorized",
                "account is not linked",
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
    if let Some(location) = success_redirect {
        Ok(Redirect::found(location).into_response())
    } else {
        Ok(Json(UserResponse::from(user)).into_response())
    }
}

fn problem(status: StatusCode, title: &'static str, detail: &str) -> ProblemDetails {
    ProblemDetails::new(status, title).with_detail(detail)
}
