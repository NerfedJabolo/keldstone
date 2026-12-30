//! Public and internal size limits for SAML state.

/// Maximum accepted IdP metadata XML size in UTF-8 bytes.
///
/// This matches samael's default bounded XML parse limit (4 MiB). Metadata is
/// parsed with [`samael::EntityDescriptor::from_xml`] and rejected before
/// parsing when it exceeds this limit.
pub const MAX_METADATA_BYTES: usize = samael::DEFAULT_MAX_XML_BYTES;

/// Maximum accepted SAML `Response` XML size in UTF-8 bytes.
///
/// This matches the default [`samael::SignaturePolicy`] `max_xml_bytes` limit
/// (4 MiB) enforced by samael during HTTP-POST response decoding.
pub const MAX_RESPONSE_XML_BYTES: usize = samael::DEFAULT_MAX_XML_BYTES;

/// Base64 length of a [`MAX_RESPONSE_XML_BYTES`] XML document without
/// whitespace.
///
/// Applications that raise Keldstone's request-body limit for SAML must leave
/// room for the HTTP-POST form encoding around `SAMLResponse`; form encoding
/// can percent-encode `+`, `/`, and `=` characters and therefore expand this
/// value further.
pub const MAX_RESPONSE_BASE64_BYTES: usize = MAX_RESPONSE_XML_BYTES.div_ceil(3) * 4;

/// Maximum accepted RelayState length in UTF-8 bytes.
///
/// SAML 2.0 Bindings §3.4.3 and §3.5.3 cap RelayState at 80 bytes. Keldstone
/// generated state is 43 ASCII bytes.
pub const MAX_RELAY_STATE_LEN: usize = 80;

/// Maximum accepted SAML `AuthnRequest` identifier length in bytes.
pub const MAX_REQUEST_ID_LEN: usize = 256;

/// Maximum accepted SAML `Assertion` identifier length in bytes.
pub const MAX_ASSERTION_ID_LEN: usize = 256;

pub(crate) const MAX_CONNECTION_ID_LEN: usize = 64;
pub(crate) const MAX_DISPLAY_NAME_LEN: usize = 128;
pub(crate) const MAX_URL_LEN: usize = 512;
pub(crate) const MAX_ENTITY_ID_LEN: usize = 1024;
pub(crate) const MAX_EMAIL_ATTRIBUTE_LEN: usize = 128;
pub(crate) const MAX_NAME_ID_FORMAT_LEN: usize = 256;
pub(crate) const MAX_SUBJECT_LEN: usize = 512;
pub(crate) const MAX_EMAIL_LEN: usize = 320;
pub(crate) const MAX_DOMAIN_LEN: usize = 253;
pub(crate) const MAX_ALLOWED_EMAIL_DOMAINS: usize = 100;
