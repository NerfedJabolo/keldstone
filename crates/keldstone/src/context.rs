//! The typed request context passed to handlers.

use std::{net::SocketAddr, ops::Deref, sync::Arc};

use http::{Method, StatusCode};
use keldstone_http::Version;

use crate::{Extensions, ProblemDetails, RawRequest};

/// A handler invocation context.
///
/// The decoded contract input is available as [`Ctx::input`] and through
/// `Deref`, so `ctx.id` reads a field named `id` on the input contract.
pub struct Ctx<C, S> {
    /// The decoded input contract.
    pub input: C,
    state: Arc<S>,
    method: Method,
    version: Version,
    peer_addr: Option<SocketAddr>,
    extensions: Extensions,
    raw_request: Option<RawRequest>,
}

/// The owned parts of a [`Ctx`], returned by [`Ctx::into_parts`].
///
/// Every field is owned, so handlers can destructure the parts and move
/// `input`, share or clone `state`, and take `extensions` or `raw_request`
/// without partial-move or borrow errors.
pub struct CtxParts<C, S> {
    /// The decoded input contract.
    pub input: C,
    /// Shared application state.
    pub state: Arc<S>,
    /// The request method.
    pub method: Method,
    /// The HTTP version of the request.
    pub version: Version,
    /// The peer address, when the transport exposes one.
    pub peer_addr: Option<SocketAddr>,
    /// Typed request extensions.
    pub extensions: Extensions,
    /// The owned raw request when the route enabled raw access.
    pub raw_request: Option<RawRequest>,
}

impl<C, S> Ctx<C, S> {
    pub(crate) fn new(
        input: C,
        state: Arc<S>,
        method: Method,
        version: Version,
        peer_addr: Option<SocketAddr>,
        extensions: Extensions,
        raw_request: Option<RawRequest>,
    ) -> Self {
        Self {
            input,
            state,
            method,
            version,
            peer_addr,
            extensions,
            raw_request,
        }
    }

    /// Borrow the decoded input.
    pub fn input(&self) -> &C {
        &self.input
    }

    /// Take the decoded input out of the context.
    pub fn into_input(self) -> C {
        self.input
    }

    /// Split the context into owned parts.
    ///
    /// This avoids partial-move and borrow conflicts when a handler needs
    /// several context fields at once:
    ///
    /// ```ignore
    /// let CtxParts {
    ///     input,
    ///     state,
    ///     extensions,
    ///     ..
    /// } = ctx.into_parts();
    /// ```
    pub fn into_parts(self) -> CtxParts<C, S> {
        let Self {
            input,
            state,
            method,
            version,
            peer_addr,
            extensions,
            raw_request,
        } = self;
        CtxParts {
            input,
            state,
            method,
            version,
            peer_addr,
            extensions,
            raw_request,
        }
    }

    /// Borrow application state.
    pub fn state(&self) -> &S {
        &self.state
    }

    /// The request method.
    pub fn method(&self) -> &Method {
        &self.method
    }

    /// The HTTP version of the request.
    pub fn version(&self) -> Version {
        self.version
    }

    /// The peer address, when the transport exposes one.
    pub fn peer_addr(&self) -> Option<SocketAddr> {
        self.peer_addr
    }

    /// Borrow typed request extensions.
    pub fn extensions(&self) -> &Extensions {
        &self.extensions
    }

    /// Mutably access typed request extensions.
    pub fn extensions_mut(&mut self) -> &mut Extensions {
        &mut self.extensions
    }

    /// Borrow a typed request extension.
    ///
    /// Returns `None` when no value of type `T` was inserted. Prefer
    /// [`Ctx::require_ext`] or [`Ctx::require_ext_or`] when a missing
    /// extension should become a Problem Details response.
    pub fn extension<T>(&self) -> Option<&T>
    where
        T: Send + Sync + 'static,
    {
        self.extensions.get::<T>()
    }

    /// Borrow a required typed request extension, or return a safe 500.
    ///
    /// A missing extension usually means a guard, layer, or middleware did not
    /// run, so this returns `500 Internal Server Error` with a generic detail
    /// that does not disclose extension values or internal type names. When
    /// the absence is a client error (for example a missing authentication
    /// extension), use [`Ctx::require_ext_or`] with the appropriate status.
    pub fn require_ext<T>(&self) -> Result<&T, ProblemDetails>
    where
        T: Send + Sync + 'static,
    {
        self.extension::<T>()
            .ok_or_else(|| ProblemDetails::internal("a required request extension is missing"))
    }

    /// Borrow a required typed request extension, or return a problem with
    /// the supplied status and safe detail text.
    ///
    /// The Problem Details title is taken from the canonical reason for
    /// `status`. Use this for missing extensions that represent a client error,
    /// such as `401 Unauthorized` when a guard did not install an
    /// authentication extension.
    pub fn require_ext_or<T>(
        &self,
        status: StatusCode,
        detail: impl Into<String>,
    ) -> Result<&T, ProblemDetails>
    where
        T: Send + Sync + 'static,
    {
        self.extension::<T>().ok_or_else(|| {
            ProblemDetails::new(status, status.canonical_reason().unwrap_or("Error"))
                .with_detail(detail)
        })
    }

    /// Clone a required typed request extension, or return a safe 500.
    ///
    /// Like [`Ctx::require_ext`], a missing extension is treated as a server
    /// wiring error and returns `500 Internal Server Error` with a generic
    /// detail. Use this when the extension value must outlive the borrow of
    /// the context.
    pub fn require_ext_cloned<T>(&self) -> Result<T, ProblemDetails>
    where
        T: Clone + Send + Sync + 'static,
    {
        self.require_ext::<T>().cloned()
    }

    /// Borrow the owned raw request when the route enabled raw access.
    pub fn raw_request(&self) -> Option<&RawRequest> {
        self.raw_request.as_ref()
    }

    /// Mutably access the owned raw request when the route enabled raw access.
    pub fn raw_request_mut(&mut self) -> Option<&mut RawRequest> {
        self.raw_request.as_mut()
    }

    /// Take the owned raw request when the route enabled raw access.
    pub fn into_raw_request(self) -> Option<RawRequest> {
        self.raw_request
    }
}

impl<C, S> Deref for Ctx<C, S> {
    type Target = C;

    fn deref(&self) -> &Self::Target {
        &self.input
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use http::{Method, StatusCode};
    use keldstone_http::Version;

    use super::Ctx;
    use crate::{Extensions, RawRequest};

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct Marker(u32);

    fn context(extensions: Extensions) -> Ctx<u32, u32> {
        Ctx::new(
            7,
            Arc::new(11),
            Method::POST,
            Version::Http11,
            None,
            extensions,
            None,
        )
    }

    #[test]
    fn extension_helpers_return_borrowed_and_cloned_values() {
        let mut extensions = Extensions::new();
        extensions.insert(Marker(1));
        let ctx = context(extensions);

        assert_eq!(ctx.extension::<Marker>(), Some(&Marker(1)));
        assert_eq!(ctx.require_ext::<Marker>().unwrap(), &Marker(1));
        assert_eq!(ctx.require_ext_cloned::<Marker>().unwrap(), Marker(1));
    }

    #[test]
    fn missing_extension_defaults_to_a_safe_500_problem() {
        let ctx = context(Extensions::new());
        let problem = ctx.require_ext::<Marker>().unwrap_err();
        assert_eq!(problem.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(problem.title(), "Internal Server Error");
        assert_eq!(
            problem.detail(),
            Some("a required request extension is missing")
        );
        assert!(problem.errors().is_empty());

        let problem = ctx.require_ext_cloned::<Marker>().unwrap_err();
        assert_eq!(problem.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[test]
    fn require_ext_or_uses_the_supplied_status_and_detail() {
        let ctx = context(Extensions::new());
        let problem = ctx
            .require_ext_or::<Marker>(StatusCode::UNAUTHORIZED, "sign in required")
            .unwrap_err();
        assert_eq!(problem.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(problem.title(), "Unauthorized");
        assert_eq!(problem.detail(), Some("sign in required"));
    }

    #[test]
    fn into_parts_exposes_every_owned_field() {
        let mut extensions = Extensions::new();
        extensions.insert(Marker(2));
        let raw_request = RawRequest {
            method: Method::GET,
            version: Version::Http11,
            scheme: keldstone_http::Scheme::Http,
            target: "/users/7".to_owned(),
            path: "/users/7".to_owned(),
            query: None,
            headers: http::HeaderMap::new(),
            trailers: http::HeaderMap::new(),
            protocol: None,
            body: Vec::new(),
            body_stream: None,
            peer_addr: None,
            path_params: vec![("id".to_owned(), "7".to_owned())],
        };
        let ctx = Ctx::new(
            7,
            Arc::new(11),
            Method::GET,
            Version::Http11,
            None,
            extensions,
            Some(raw_request),
        );
        let parts = ctx.into_parts();
        assert_eq!(parts.input, 7);
        assert_eq!(*parts.state, 11);
        assert_eq!(parts.method, Method::GET);
        assert_eq!(parts.version, Version::Http11);
        assert_eq!(parts.peer_addr, None);
        assert_eq!(parts.extensions.get::<Marker>(), Some(&Marker(2)));
        assert_eq!(
            parts
                .raw_request
                .as_ref()
                .and_then(|request| request.path_params.first()),
            Some(&("id".to_owned(), "7".to_owned()))
        );
    }
}
