//! The typed request context passed to handlers.

use std::{net::SocketAddr, ops::Deref, sync::Arc};

use http::Method;
use keldstone_http::Version;

use crate::{Extensions, RawRequest};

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
