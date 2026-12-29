//! In-process typed feature flags for Keldstone applications.
//!
//! The crate has two layers:
//!
//! - [`FlagSet`] is the original immutable loader for boolean flags from
//!   environment variables, JSON files, or memory.
//! - [`FlagStore`] and [`FlagHandle`] add a process-local runtime rule set with
//!   allow/deny subject lists, deterministic percentage rollouts, atomic
//!   replacement/reload, and last-known-good behavior on failures.
//!
//! This is deliberately an in-process facility, not a hosted flag-management
//! service: there is no network control plane, background poller, or
//! cross-process synchronization. Each process loads or replaces its own flags.
//!
//! # Deterministic rules
//!
//! ```
//! use keldstone_flags::{EvaluationContext, FlagRule, FlagRules};
//!
//! let rules = FlagRules::new().insert(
//!     "checkout_v2",
//!     FlagRule::disabled().allow("user-123").with_rollout(25).unwrap(),
//! );
//! let context = EvaluationContext::new().with_subject("user-123");
//! assert!(rules.evaluate("checkout_v2", &context));
//! assert!(!rules.evaluate("missing", &context));
//! ```
//!
//! Rollout hashing is stable across processes and releases; see
//! [`rollout_bucket`] for the exact contract.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::Path;

mod rules;
mod runtime;

pub use rules::{EvaluationContext, FlagRule, FlagRules, rollout_bucket};
pub use runtime::{FlagHandle, FlagStore};

/// A flag loading failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlagError(String);

impl fmt::Display for FlagError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for FlagError {}

impl FlagError {
    /// Create a flag error with a caller-provided message.
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// A set of boolean feature flags.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FlagSet {
    flags: BTreeMap<String, bool>,
}

impl FlagSet {
    /// Create an empty flag set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert or replace one flag.
    pub fn insert(mut self, name: impl Into<String>, enabled: bool) -> Self {
        self.flags.insert(name.into(), enabled);
        self
    }

    /// Read one flag; unknown flags are disabled.
    pub fn is_enabled(&self, name: &str) -> bool {
        self.flags.get(name).copied().unwrap_or(false)
    }

    /// Require a known flag, returning a useful startup error if absent.
    pub fn require(&self, name: &str) -> Result<bool, FlagError> {
        self.flags
            .get(name)
            .copied()
            .ok_or_else(|| FlagError::new(format!("unknown feature flag `{name}`")))
    }

    /// All known flags.
    pub fn iter(&self) -> impl Iterator<Item = (&str, bool)> {
        self.flags
            .iter()
            .map(|(name, enabled)| (name.as_str(), *enabled))
    }

    /// Read a JSON object of boolean flags from a file.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, FlagError> {
        let path = path.as_ref();
        let source = fs::read_to_string(path)
            .map_err(|error| FlagError::new(format!("cannot read {}: {error}", path.display())))?;
        Self::from_json(&source)
    }

    /// Parse a JSON object of boolean flags.
    pub fn from_json(source: &str) -> Result<Self, FlagError> {
        let flags: BTreeMap<String, bool> = serde_json::from_str(source)
            .map_err(|error| FlagError::new(format!("invalid flag JSON: {error}")))?;
        Ok(Self { flags })
    }

    /// Load flags from environment variables with an optional prefix.
    pub fn from_env(prefix: &str) -> Result<Self, FlagError> {
        let mut flags = BTreeMap::new();
        for (name, value) in std::env::vars() {
            let Some(flag) = name.strip_prefix(prefix) else {
                continue;
            };
            if flag.is_empty() {
                continue;
            }
            let enabled = match value.trim().to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" | "on" => true,
                "0" | "false" | "no" | "off" => false,
                _ => {
                    return Err(FlagError::new(format!(
                        "flag `{name}` must be true/false (or 1/0, yes/no, on/off)"
                    )));
                }
            };
            flags.insert(flag.to_ascii_lowercase(), enabled);
        }
        Ok(Self { flags })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_json_and_defaults() {
        let flags = FlagSet::from_json(r#"{"checkout":true,"search":false}"#).unwrap();
        assert!(flags.is_enabled("checkout"));
        assert!(!flags.is_enabled("search"));
        assert!(!flags.is_enabled("missing"));
        assert!(flags.require("missing").is_err());
    }

    #[test]
    fn explicit_flags_override_defaults() {
        let flags = FlagSet::new().insert("checkout", true);
        assert!(flags.is_enabled("checkout"));
    }
}
