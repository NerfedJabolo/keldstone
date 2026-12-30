//! Connection setting, URL, domain, and email validation.

use std::net::IpAddr;

use keldstone_orgs::Role;
use samael::ns::NAMEID_FORMAT_ENCRYPTED;
use samael::url::{is_valid_absolute_uri, validate_http_endpoint_url};

use crate::error::{SamlError, SamlResult};
use crate::limits::{
    MAX_ALLOWED_EMAIL_DOMAINS, MAX_CONNECTION_ID_LEN, MAX_DISPLAY_NAME_LEN, MAX_DOMAIN_LEN,
    MAX_EMAIL_ATTRIBUTE_LEN, MAX_EMAIL_LEN, MAX_ENTITY_ID_LEN, MAX_NAME_ID_FORMAT_LEN, MAX_URL_LEN,
};

/// Unvalidated connection fields merged from a create or update request.
pub(crate) struct RawConnectionFields {
    pub(crate) display_name: String,
    pub(crate) sp_entity_id: String,
    pub(crate) acs_url: String,
    pub(crate) allowed_email_domains: Vec<String>,
    pub(crate) auto_join: bool,
    pub(crate) default_role: Role,
    pub(crate) email_attribute: String,
    pub(crate) name_id_format: Option<String>,
}

/// Validated and normalized connection fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConnectionFields {
    pub(crate) display_name: String,
    pub(crate) sp_entity_id: String,
    pub(crate) acs_url: String,
    pub(crate) allowed_email_domains: Vec<String>,
    pub(crate) auto_join: bool,
    pub(crate) default_role: Role,
    pub(crate) email_attribute: String,
    pub(crate) name_id_format: Option<String>,
}

/// A validated email address and its normalized domain.
pub(crate) struct ValidEmail {
    pub(crate) normalized: String,
    pub(crate) domain: String,
}

pub(crate) fn validate_connection_fields(raw: RawConnectionFields) -> SamlResult<ConnectionFields> {
    let RawConnectionFields {
        display_name,
        sp_entity_id,
        acs_url,
        allowed_email_domains,
        auto_join,
        default_role,
        email_attribute,
        name_id_format,
    } = raw;
    if default_role == Role::Owner {
        return Err(SamlError::invalid_input(
            "SAML auto-join cannot grant the owner role",
        ));
    }
    let display_name = display_name.trim();
    if display_name.is_empty() {
        return Err(SamlError::invalid_input("display name is required"));
    }
    if display_name.len() > MAX_DISPLAY_NAME_LEN || display_name.chars().any(char::is_control) {
        return Err(SamlError::invalid_input("display name is invalid"));
    }
    let sp_entity_id = sp_entity_id.trim();
    if sp_entity_id.is_empty()
        || sp_entity_id.chars().count() > MAX_ENTITY_ID_LEN
        || sp_entity_id.chars().any(char::is_control)
        || !is_valid_absolute_uri(sp_entity_id)
    {
        return Err(SamlError::invalid_input("SP entity ID is invalid"));
    }
    let acs_url = validate_endpoint_url("ACS URL", &acs_url)?;
    let email_attribute = email_attribute.trim();
    if email_attribute.is_empty()
        || email_attribute.len() > MAX_EMAIL_ATTRIBUTE_LEN
        || email_attribute.chars().any(char::is_control)
    {
        return Err(SamlError::invalid_input(
            "SAML email attribute name is invalid",
        ));
    }
    let allowed_email_domains = validate_domains(allowed_email_domains)?;
    if auto_join && allowed_email_domains.is_empty() {
        return Err(SamlError::invalid_input(
            "auto_join requires at least one allowed email domain",
        ));
    }
    let name_id_format = validate_name_id_format(name_id_format)?;
    Ok(ConnectionFields {
        display_name: display_name.to_owned(),
        sp_entity_id: sp_entity_id.to_owned(),
        acs_url,
        allowed_email_domains,
        auto_join,
        default_role,
        email_attribute: email_attribute.to_owned(),
        name_id_format,
    })
}

pub(crate) fn validate_connection_id(raw: &str) -> SamlResult<String> {
    let id = raw.trim();
    if id.is_empty()
        || id.len() > MAX_CONNECTION_ID_LEN
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(SamlError::invalid_input("SAML connection id is invalid"));
    }
    Ok(id.to_owned())
}

pub(crate) fn validate_endpoint_url(field: &str, raw: &str) -> SamlResult<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > MAX_URL_LEN {
        return Err(SamlError::invalid_input(format!("{field} is invalid")));
    }
    validate_http_endpoint_url(raw)
        .map_err(|_| SamlError::invalid_input(format!("{field} is invalid")))?;
    if !uses_https(raw) {
        let Some(host) = http_host(raw) else {
            return Err(SamlError::invalid_input(format!("{field} is invalid")));
        };
        if !is_loopback_host(host) {
            return Err(SamlError::invalid_input(format!(
                "{field} must use https (plain http is allowed only for loopback hosts)"
            )));
        }
    }
    Ok(raw.to_owned())
}

fn validate_name_id_format(raw: Option<String>) -> SamlResult<Option<String>> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let format = raw.trim();
    if format.is_empty()
        || format.len() > MAX_NAME_ID_FORMAT_LEN
        || format.chars().any(char::is_control)
        || !is_valid_absolute_uri(format)
    {
        return Err(SamlError::invalid_input("SAML NameID format is invalid"));
    }
    if format == NAMEID_FORMAT_ENCRYPTED {
        return Err(SamlError::invalid_input(
            "encrypted NameID format is not supported",
        ));
    }
    Ok(Some(format.to_owned()))
}

fn validate_domains(domains: Vec<String>) -> SamlResult<Vec<String>> {
    if domains.len() > MAX_ALLOWED_EMAIL_DOMAINS {
        return Err(SamlError::invalid_input(
            "too many allowed email domains for a SAML connection",
        ));
    }
    let mut normalized = Vec::new();
    for raw in domains {
        let domain = validate_domain(&raw)?;
        if !normalized.iter().any(|existing| existing == &domain) {
            normalized.push(domain);
        }
    }
    normalized.sort();
    Ok(normalized)
}

fn validate_domain(raw: &str) -> SamlResult<String> {
    let domain = raw
        .trim()
        .trim_start_matches('@')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if domain.is_empty() || domain.len() > MAX_DOMAIN_LEN {
        return Err(SamlError::invalid_input("email domain is invalid"));
    }
    for label in domain.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(SamlError::invalid_input("email domain is invalid"));
        }
        let bytes = label.as_bytes();
        if !bytes.first().is_some_and(u8::is_ascii_alphanumeric)
            || !bytes.last().is_some_and(u8::is_ascii_alphanumeric)
            || !bytes
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
        {
            return Err(SamlError::invalid_input("email domain is invalid"));
        }
    }
    Ok(domain)
}

pub(crate) fn validate_email(raw: &str) -> Option<ValidEmail> {
    let email = raw.trim();
    if email.is_empty()
        || email.len() > MAX_EMAIL_LEN
        || email
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
    {
        return None;
    }
    let (local, domain) = email.split_once('@')?;
    if local.is_empty() || domain.contains('@') {
        return None;
    }
    let domain = validate_domain(domain).ok()?;
    Some(ValidEmail {
        normalized: email.to_ascii_lowercase(),
        domain,
    })
}

fn uses_https(raw: &str) -> bool {
    raw.len() >= 8 && raw[..8].eq_ignore_ascii_case("https://")
}

fn http_host(raw: &str) -> Option<&str> {
    let rest = if raw.len() >= 8 && raw[..8].eq_ignore_ascii_case("https://") {
        &raw[8..]
    } else if raw.len() >= 7 && raw[..7].eq_ignore_ascii_case("http://") {
        &raw[7..]
    } else {
        return None;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    if let Some(inner) = authority.strip_prefix('[') {
        return inner.split(']').next();
    }
    Some(authority.split(':').next().unwrap_or(authority))
}

fn is_loopback_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>()
        .is_ok_and(|address| address.is_loopback())
}
