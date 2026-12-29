//! Client-origin metadata inserted by trusted-proxy middleware.

use std::net::IpAddr;

use keldstone_http::Scheme;

/// The client address selected by trusted-proxy processing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClientIp(pub IpAddr);

impl ClientIp {
    /// The selected client address.
    pub fn ip(self) -> IpAddr {
        self.0
    }
}

/// The effective scheme selected from trusted forwarded headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForwardedScheme(pub Scheme);

impl ForwardedScheme {
    /// The effective scheme.
    pub fn scheme(self) -> Scheme {
        self.0
    }
}
