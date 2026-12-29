//! Authorization-header extractors.
//!
//! Enable the `auth` feature. The types implement [`Input`](keldstone_core::Input)
//! values for header fields such as `#[input(header = "authorization")]`.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use keldstone_core::{FromInput, InputError, Scalar};

/// A parsed `Authorization: Bearer <token>` value.
#[derive(Clone, PartialEq, Eq, schemars::JsonSchema)]
pub struct BearerToken(String);

impl BearerToken {
    /// Construct a bearer token.
    pub fn new(token: impl Into<String>) -> Self {
        Self(token.into())
    }

    /// Borrow the token.
    pub fn token(&self) -> &str {
        &self.0
    }

    /// Consume and return the token.
    pub fn into_token(self) -> String {
        self.0
    }
}

impl std::fmt::Debug for BearerToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("BearerToken([redacted])")
    }
}

impl Scalar for BearerToken {
    fn parse_scalar(value: &str) -> Result<Self, InputError> {
        let mut parts = value.split_whitespace();
        let Some(scheme) = parts.next() else {
            return Err(invalid("expected `Bearer <token>`"));
        };
        let Some(token) = parts.next() else {
            return Err(invalid("expected `Bearer <token>`"));
        };
        if !scheme.eq_ignore_ascii_case("bearer") || token.is_empty() || parts.next().is_some() {
            return Err(invalid("expected `Bearer <token>`"));
        }
        Ok(Self(token.to_owned()))
    }
}

impl FromInput for BearerToken {
    fn from_values<'a>(values: impl IntoIterator<Item = &'a str>) -> Result<Self, InputError> {
        Self::parse_scalar(single_value(values)?)
    }
}

/// Parsed HTTP Basic credentials.
#[derive(Clone, PartialEq, Eq, schemars::JsonSchema)]
pub struct BasicCredentials {
    username: String,
    password: String,
}

impl BasicCredentials {
    /// Construct credentials.
    pub fn new(username: impl Into<String>, password: impl Into<String>) -> Self {
        Self {
            username: username.into(),
            password: password.into(),
        }
    }

    /// The decoded username.
    pub fn username(&self) -> &str {
        &self.username
    }

    /// The decoded password.
    pub fn password(&self) -> &str {
        &self.password
    }

    /// Consume the credentials.
    pub fn into_parts(self) -> (String, String) {
        (self.username, self.password)
    }
}

impl std::fmt::Debug for BasicCredentials {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BasicCredentials")
            .field("username", &self.username)
            .field("password", &"[redacted]")
            .finish()
    }
}

impl Scalar for BasicCredentials {
    fn parse_scalar(value: &str) -> Result<Self, InputError> {
        let mut parts = value.split_whitespace();
        let Some(scheme) = parts.next() else {
            return Err(invalid("expected `Basic <base64>`"));
        };
        let Some(encoded) = parts.next() else {
            return Err(invalid("expected `Basic <base64>`"));
        };
        if !scheme.eq_ignore_ascii_case("basic") || parts.next().is_some() {
            return Err(invalid("expected `Basic <base64>`"));
        }
        let decoded = STANDARD
            .decode(encoded.as_bytes())
            .map_err(|_| invalid("invalid base64 Basic credentials"))?;
        let decoded = String::from_utf8(decoded)
            .map_err(|_| invalid("Basic credentials are not valid UTF-8"))?;
        let Some((username, password)) = decoded.split_once(':') else {
            return Err(invalid(
                "Basic credentials must contain `username:password`",
            ));
        };
        Ok(Self::new(username, password))
    }
}

impl FromInput for BasicCredentials {
    fn from_values<'a>(values: impl IntoIterator<Item = &'a str>) -> Result<Self, InputError> {
        Self::parse_scalar(single_value(values)?)
    }
}

/// A non-empty API key extracted from a configured header or query field.
#[derive(Clone, PartialEq, Eq, schemars::JsonSchema)]
pub struct ApiKey(String);

impl ApiKey {
    /// Construct an API key.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Borrow the key.
    pub fn value(&self) -> &str {
        &self.0
    }

    /// Consume and return the key.
    pub fn into_value(self) -> String {
        self.0
    }
}

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ApiKey([redacted])")
    }
}

impl Scalar for ApiKey {
    fn parse_scalar(value: &str) -> Result<Self, InputError> {
        if value.is_empty() {
            return Err(invalid("API key must not be empty"));
        }
        Ok(Self(value.to_owned()))
    }
}

impl FromInput for ApiKey {
    fn from_values<'a>(values: impl IntoIterator<Item = &'a str>) -> Result<Self, InputError> {
        Self::parse_scalar(single_value(values)?)
    }
}

fn single_value<'a>(values: impl IntoIterator<Item = &'a str>) -> Result<&'a str, InputError> {
    let mut values = values.into_iter();
    match (values.next(), values.next()) {
        (None, _) => Err(InputError::new("missing", "required value is missing")),
        (Some(value), None) => Ok(value),
        (Some(_), Some(_)) => Err(InputError::new("duplicate", "value appears more than once")),
    }
}

fn invalid(message: &'static str) -> InputError {
    InputError::new("invalid", message)
}
