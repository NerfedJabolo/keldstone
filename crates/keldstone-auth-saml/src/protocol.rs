//! samael-backed protocol helpers.
//!
//! This module is the only place that constructs samael service providers,
//! parses IdP metadata, generates SP metadata, or converts Keldstone clock
//! timestamps. It never calls samael's system-time convenience methods.

use std::time::Duration;

use samael::service_provider::{ServiceProvider, ServiceProviderBuilder};
use samael::{
    Binding, EntityDescriptor, SignaturePolicy, SignedDuration, Timestamp, ToXmlDocument,
};

use crate::error::{SamlError, SamlResult};
use crate::limits::{MAX_METADATA_BYTES, MAX_REQUEST_ID_LEN};
use crate::model::{SamlConnection, SamlConnectionRecord};
use crate::validation::validate_endpoint_url;

/// Default symmetric SAML clock-skew tolerance (180 seconds).
pub(crate) const DEFAULT_MAX_CLOCK_SKEW: Duration = Duration::from_secs(180);
/// Maximum configurable symmetric SAML clock-skew tolerance (600 seconds).
pub(crate) const MAX_MAX_CLOCK_SKEW: Duration = Duration::from_secs(600);

/// The IdP identity and SSO endpoint derived from validated IdP metadata.
pub(crate) struct MetadataInfo {
    pub(crate) idp_entity_id: String,
    pub(crate) idp_sso_url: String,
}

fn sp_builder(
    sp_entity_id: &str,
    acs_url: &str,
    name_id_format: Option<&str>,
    clock_skew: Duration,
    require_assertions_signed: bool,
) -> ServiceProviderBuilder {
    let skew_seconds = i64::try_from(clock_skew.as_secs()).unwrap_or(i64::MAX);
    let mut builder = ServiceProvider::builder(sp_entity_id, acs_url)
        .want_assertions_signed(true)
        .enforce_certificate_validity(true)
        .signature_policy(SignaturePolicy::default())
        .max_clock_skew(SignedDuration::from_secs(skew_seconds));
    if require_assertions_signed {
        builder = builder.require_assertions_signed(true);
    }
    if let Some(format) = name_id_format {
        builder = builder.authn_name_id_format(format);
    }
    builder
}

/// Parse and validate IdP metadata and derive the HTTP-Redirect SSO endpoint.
///
/// The metadata is parsed with samael's bounded `EntityDescriptor::from_xml`,
/// checked for signing certificates by samael, and inspected at `now` so
/// expired metadata and expired IdP role descriptors are rejected.
pub(crate) fn validate_idp_metadata(
    idp_metadata_xml: &str,
    sp_entity_id: &str,
    acs_url: &str,
    name_id_format: Option<&str>,
    clock_skew: Duration,
    require_assertions_signed: bool,
    now: Timestamp,
) -> SamlResult<MetadataInfo> {
    if idp_metadata_xml.len() > MAX_METADATA_BYTES {
        return Err(SamlError::invalid_input("IdP metadata is too large"));
    }
    let descriptor = EntityDescriptor::from_xml(idp_metadata_xml)
        .map_err(|_| SamlError::invalid_input("IdP metadata is invalid"))?;
    let service_provider = sp_builder(
        sp_entity_id,
        acs_url,
        name_id_format,
        clock_skew,
        require_assertions_signed,
    )
    .build_with_idp(descriptor)
    .map_err(|_| SamlError::invalid_input("IdP metadata is invalid"))?;
    let idp_entity_id = service_provider.idp_entity_id().to_owned();
    let Some(idp_sso_url) = service_provider.idp_sso_url_at(Binding::HttpRedirect, now) else {
        return Err(SamlError::invalid_input(
            "IdP metadata is expired or has no HTTP-Redirect SSO endpoint",
        ));
    };
    let idp_sso_url = validate_endpoint_url("IdP SingleSignOnService URL", idp_sso_url)?;
    Ok(MetadataInfo {
        idp_entity_id,
        idp_sso_url,
    })
}

/// Build a samael service provider for a stored connection.
///
/// The SP configuration always advertises `WantAssertionsSigned="true"`, enforces
/// IdP certificate validity, uses samael's default signature policy (no SHA-1;
/// minimum RSA 2048 bits), and does not configure signing credentials or
/// decryption keys. `require_assertions_signed` is an optional stricter runtime
/// policy; by default a valid signature on the outer Response or the Assertion
/// is accepted as samael's normal verification requires.
pub(crate) fn service_provider_for(
    record: &SamlConnectionRecord,
    clock_skew: Duration,
    require_assertions_signed: bool,
) -> SamlResult<ServiceProvider> {
    let connection = &record.connection;
    if record.idp_metadata_xml.len() > MAX_METADATA_BYTES {
        return Err(SamlError::bad_gateway(
            "SAML identity provider is unavailable",
        ));
    }
    let descriptor = EntityDescriptor::from_xml(&record.idp_metadata_xml)
        .map_err(|_| SamlError::bad_gateway("SAML identity provider is unavailable"))?;
    sp_builder(
        &connection.sp_entity_id,
        &connection.acs_url,
        connection.name_id_format.as_deref(),
        clock_skew,
        require_assertions_signed,
    )
    .build_with_idp(descriptor)
    .map_err(|_| SamlError::bad_gateway("SAML identity provider is unavailable"))
}

/// Generate the SP's own metadata XML at `now`.
///
/// The metadata is unsigned and advertises only the HTTP-POST Assertion
/// Consumer Service. It carries no SP signing or decryption keys because this
/// crate does not sign AuthnRequests or decrypt assertions.
pub(crate) fn metadata_xml_for(
    connection: &SamlConnection,
    clock_skew: Duration,
    require_assertions_signed: bool,
    now: Timestamp,
) -> SamlResult<String> {
    let config = sp_builder(
        &connection.sp_entity_id,
        &connection.acs_url,
        connection.name_id_format.as_deref(),
        clock_skew,
        require_assertions_signed,
    )
    .build_config()
    .map_err(|_| SamlError::internal("SAML metadata is unavailable"))?;
    let metadata = config
        .metadata_at(now)
        .map_err(|_| SamlError::internal("SAML metadata is unavailable"))?;
    metadata
        .to_xml_document()
        .map_err(|_| SamlError::internal("SAML metadata is unavailable"))
}

/// Convert Keldstone Unix seconds into a samael/jiff timestamp.
pub(crate) fn timestamp_from_unix(seconds: u64) -> SamlResult<Timestamp> {
    let seconds =
        i64::try_from(seconds).map_err(|_| SamlError::internal("SAML clock is out of range"))?;
    Timestamp::from_second(seconds).map_err(|_| SamlError::internal("SAML clock is out of range"))
}

/// Convert a samael/jiff timestamp to Unix seconds, rounding up.
///
/// Replay records must outlive the assertion until the strict expiry instant,
/// so a fractional replay deadline is rounded up rather than truncated early.
pub(crate) fn unix_seconds_ceil(timestamp: Timestamp) -> u64 {
    let millis = timestamp.as_millisecond();
    if millis <= 0 {
        return 0;
    }
    let millis = u64::try_from(millis).unwrap_or(u64::MAX);
    millis.saturating_add(999) / 1000
}

/// True when a request id is usable as `ExpectedRequest::One`.
pub(crate) fn is_valid_request_id(request_id: &str) -> bool {
    !request_id.is_empty()
        && request_id.len() <= MAX_REQUEST_ID_LEN
        && !request_id.chars().any(char::is_control)
}
