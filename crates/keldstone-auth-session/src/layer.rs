//! Request middleware that loads the session user and remember-me cookies.

use std::sync::Arc;

use keldstone::authorization::Principal;
use keldstone::cookies::CookieJar;
use keldstone::sessions::Session;
use keldstone::{IntoResponse, Middleware, NextHttp, RequestContext, ResponseFuture};

use crate::cookies::{SESSION_USER_KEY, read_remember, remember_cookie};
use crate::error::AuthError;
use crate::service::AuthService;
use crate::store::AuthStore;
use crate::user::CurrentUser;

/// Middleware that populates `CurrentUser` and `Principal` extensions.
pub struct AuthLayer<B: AuthStore> {
    service: Arc<AuthService<B>>,
}

impl<B: AuthStore> Clone for AuthLayer<B> {
    fn clone(&self) -> Self {
        Self {
            service: Arc::clone(&self.service),
        }
    }
}

impl<B: AuthStore> AuthLayer<B> {
    /// Create middleware from a shared auth service.
    pub fn new(service: Arc<AuthService<B>>) -> Self {
        Self { service }
    }
}

impl<B, S> Middleware<S> for AuthLayer<B>
where
    B: AuthStore,
    S: Send + Sync + 'static,
{
    fn call<'a>(
        &'a self,
        mut ctx: RequestContext<'a, S>,
        next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move {
            let Some(session) = ctx.extensions().get::<Session>().cloned() else {
                return AuthError::internal("session middleware is required").into_response();
            };
            let mut user_id = session.get::<String>(SESSION_USER_KEY);
            let mut pending_remember = None;

            if user_id.is_none() {
                let remembered = ctx
                    .extensions()
                    .get::<CookieJar>()
                    .and_then(|jar| read_remember(jar, self.service.config()));
                if let Some(token) = remembered {
                    match self.service.consume_remember(&token).await {
                        Ok(Some(user)) => {
                            session.regenerate();
                            self.service.clear_step_up(&session);
                            if session.set(SESSION_USER_KEY, &user.id).is_err() {
                                return AuthError::internal("session write failed").into_response();
                            }
                            let session_id = session.id();
                            if let Err(error) =
                                self.service.record_session(&user.id, &session_id).await
                            {
                                tracing::warn!(%error, "could not record remember-me session");
                            }
                            if let Ok(token) = self.service.issue_remember(&user.id).await {
                                pending_remember = Some(token);
                            }
                            user_id = Some(user.id);
                        }
                        Ok(None) => {}
                        Err(_) => {
                            return AuthError::internal("remember-me lookup failed")
                                .into_response();
                        }
                    }
                }
            }

            if let Some(user_id) = user_id {
                match self.service.load_user(&user_id).await {
                    Ok(Some(user)) => {
                        let mut claims = serde_json::Map::new();
                        claims.insert(
                            "email".to_owned(),
                            serde_json::Value::String(user.email.clone()),
                        );
                        let mut principal =
                            Principal::new(user.id.clone()).with_roles(user.roles.clone());
                        principal.claims = claims;
                        ctx.extensions_mut().insert(CurrentUser(user));
                        ctx.extensions_mut().insert(principal);
                    }
                    Ok(None) => {
                        session.remove(SESSION_USER_KEY);
                        self.service.clear_step_up(&session);
                    }
                    Err(_) => {
                        return AuthError::internal("user lookup failed").into_response();
                    }
                }
            }

            if let Some(token) = pending_remember
                && let Some(jar) = ctx.extensions().get::<CookieJar>().cloned()
            {
                jar.add(remember_cookie(self.service.config(), &token));
            }

            next.run(ctx).await
        })
    }
}
