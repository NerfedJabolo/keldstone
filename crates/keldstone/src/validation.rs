//! Optional input-validation integrations.
//!
//! Enable the `validation` feature to use `pattern`, `format`, and
//! `#[input(body, validate)]`. The module re-exports `garde` so applications
//! can derive nested body validation without adding a second dependency.

pub use garde;
pub use regex::Regex;

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use keldstone_core::ValidationIssue;

/// Pattern validation for scalar request fields.
pub trait PatternConstraint {
    /// Whether the value matches the compiled pattern.
    fn check_pattern(&self, regex: &Regex) -> bool;
}

impl PatternConstraint for String {
    fn check_pattern(&self, regex: &Regex) -> bool {
        regex.is_match(self)
    }
}

impl<T: PatternConstraint> PatternConstraint for Option<T> {
    fn check_pattern(&self, regex: &Regex) -> bool {
        self.as_ref().is_none_or(|value| value.check_pattern(regex))
    }
}

impl<T: PatternConstraint> PatternConstraint for Vec<T> {
    fn check_pattern(&self, regex: &Regex) -> bool {
        self.iter().all(|value| value.check_pattern(regex))
    }
}

/// Named format validation for scalar request fields.
pub trait FormatConstraint {
    /// Whether the value satisfies the named format.
    fn check_format(&self, format: &str) -> bool;
}

impl FormatConstraint for String {
    fn check_format(&self, format: &str) -> bool {
        match format {
            "email" => garde::rules::email::apply(self, ()).is_ok(),
            "uuid" => uuid::Uuid::parse_str(self).is_ok(),
            "ip" => self.parse::<IpAddr>().is_ok(),
            "ipv4" => self.parse::<Ipv4Addr>().is_ok(),
            "ipv6" => self.parse::<Ipv6Addr>().is_ok(),
            _ => false,
        }
    }
}

impl<T: FormatConstraint> FormatConstraint for Option<T> {
    fn check_format(&self, format: &str) -> bool {
        self.as_ref().is_none_or(|value| value.check_format(format))
    }
}

impl<T: FormatConstraint> FormatConstraint for Vec<T> {
    fn check_format(&self, format: &str) -> bool {
        self.iter().all(|value| value.check_format(format))
    }
}

/// Validate a nested body type with `garde`.
///
/// Errors are mapped to JSON pointers below `#/body` with the stable code
/// `invalid`. The value's `garde` context must implement `Default`.
pub fn validate_body<T>(value: &T) -> Result<(), Vec<ValidationIssue>>
where
    T: garde::Validate,
    T::Context: Default,
{
    let report = match value.validate() {
        Ok(()) => return Ok(()),
        Err(report) => report,
    };

    let issues = report
        .into_inner()
        .into_iter()
        .map(|(path, error)| {
            let mut pointer = String::from("#/body");
            for (kind, component) in path.__iter().rev() {
                if matches!(kind, garde::error::Kind::None) {
                    continue;
                }
                pointer.push('/');
                match kind {
                    garde::error::Kind::Index => pointer.push_str(component),
                    garde::error::Kind::Key => push_escaped(&mut pointer, component),
                    garde::error::Kind::None => {}
                }
            }
            ValidationIssue::new(pointer, "invalid", error.message())
        })
        .collect();
    Err(issues)
}

fn push_escaped(pointer: &mut String, segment: &str) {
    for character in segment.chars() {
        match character {
            '~' => pointer.push_str("~0"),
            '/' => pointer.push_str("~1"),
            other => pointer.push(other),
        }
    }
}
