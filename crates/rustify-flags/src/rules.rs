//! Rule definitions and deterministic evaluation for runtime flags.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde_json::{Map, Value};

use crate::{FlagError, FlagSet};

/// Evaluation context for a flag decision.
///
/// `subject` identifies the user, API client, or other entity targeted by
/// allow/deny rules and percentage rollouts. `tenant` is optional and is used as
/// the rollout stickiness key when no subject is available; it is not matched
/// against allow/deny subject lists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EvaluationContext<'a> {
    subject: Option<&'a str>,
    tenant: Option<&'a str>,
}

impl<'a> EvaluationContext<'a> {
    /// Create an empty context with no subject and no tenant.
    pub const fn new() -> Self {
        Self {
            subject: None,
            tenant: None,
        }
    }

    /// Attach the subject used for targeting and rollout hashing.
    pub fn with_subject(mut self, subject: &'a str) -> Self {
        self.subject = Some(subject);
        self
    }

    /// Attach the tenant used as a rollout fallback when no subject is present.
    pub fn with_tenant(mut self, tenant: &'a str) -> Self {
        self.tenant = Some(tenant);
        self
    }

    /// The configured subject, if any.
    pub fn subject(&self) -> Option<&'a str> {
        self.subject
    }

    /// The configured tenant, if any.
    pub fn tenant(&self) -> Option<&'a str> {
        self.tenant
    }

    fn rollout_subject(&self) -> Option<&'a str> {
        self.subject.or(self.tenant)
    }
}

/// A boolean flag rule.
///
/// Evaluation uses the following precedence:
///
/// 1. A subject in the deny list is disabled, even if it is also allowed.
/// 2. A subject in the allow list is enabled.
/// 3. A rollout with a subject (or tenant fallback) uses the stable
///    [`rollout_bucket`] hash.
/// 4. Otherwise the configured default applies.
///
/// Allow and deny lists only match the subject. A rollout without either a
/// subject or a tenant falls through to the default because it has no stable
/// stickiness key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlagRule {
    default: bool,
    allow: BTreeSet<String>,
    deny: BTreeSet<String>,
    rollout: Option<u8>,
}

impl FlagRule {
    /// Create a rule with the given default outcome.
    pub fn new(default: bool) -> Self {
        Self {
            default,
            allow: BTreeSet::new(),
            deny: BTreeSet::new(),
            rollout: None,
        }
    }

    /// Create a rule that defaults to enabled.
    pub fn enabled() -> Self {
        Self::new(true)
    }

    /// Create a rule that defaults to disabled.
    pub fn disabled() -> Self {
        Self::new(false)
    }

    /// Allow one subject.
    pub fn allow(mut self, subject: impl Into<String>) -> Self {
        self.allow.insert(subject.into());
        self
    }

    /// Deny one subject.
    pub fn deny(mut self, subject: impl Into<String>) -> Self {
        self.deny.insert(subject.into());
        self
    }

    /// Set a percentage rollout from 0 to 100.
    ///
    /// Returns an error for percentages above 100 so invalid configuration can
    /// be rejected before it is installed.
    pub fn with_rollout(mut self, percentage: u8) -> Result<Self, FlagError> {
        if percentage > 100 {
            return Err(FlagError::new(format!(
                "rollout percentage must be between 0 and 100, got {percentage}"
            )));
        }
        self.rollout = Some(percentage);
        Ok(self)
    }

    /// The fallback used when no allow/deny/rollout rule matches.
    pub fn default_value(&self) -> bool {
        self.default
    }

    /// Subjects on the allow list, in deterministic order.
    pub fn allowed(&self) -> impl Iterator<Item = &str> {
        self.allow.iter().map(String::as_str)
    }

    /// Subjects on the deny list, in deterministic order.
    pub fn denied(&self) -> impl Iterator<Item = &str> {
        self.deny.iter().map(String::as_str)
    }

    /// The configured rollout percentage, if any.
    pub fn rollout_percentage(&self) -> Option<u8> {
        self.rollout
    }

    /// Evaluate this rule for one flag name and context.
    pub fn evaluate(&self, flag: &str, context: &EvaluationContext<'_>) -> bool {
        if let Some(subject) = context.subject() {
            if self.deny.contains(subject) {
                return false;
            }
            if self.allow.contains(subject) {
                return true;
            }
        }
        if let Some(percentage) = self.rollout
            && let Some(subject) = context.rollout_subject()
        {
            return rollout_bucket(flag, subject) < percentage;
        }
        self.default
    }

    fn from_json_value(name: &str, value: Value) -> Result<Self, FlagError> {
        match value {
            Value::Bool(enabled) => Ok(Self::new(enabled)),
            Value::Object(object) => Self::from_json_object(name, object),
            _ => Err(FlagError::new(format!(
                "invalid flag `{name}`: expected a boolean or a rule object"
            ))),
        }
    }

    fn from_json_object(name: &str, object: Map<String, Value>) -> Result<Self, FlagError> {
        for key in object.keys() {
            if !matches!(key.as_str(), "default" | "allow" | "deny" | "rollout") {
                return Err(FlagError::new(format!(
                    "invalid flag `{name}`: unknown rule field `{key}`"
                )));
            }
        }

        let default = match object.get("default") {
            Some(Value::Bool(enabled)) => *enabled,
            Some(_) => {
                return Err(FlagError::new(format!(
                    "invalid flag `{name}`: `default` must be a boolean"
                )));
            }
            None => {
                return Err(FlagError::new(format!(
                    "invalid flag `{name}`: rule object requires `default`"
                )));
            }
        };
        let allow = parse_subject_list(name, "allow", object.get("allow"))?;
        let deny = parse_subject_list(name, "deny", object.get("deny"))?;
        let rollout = match object.get("rollout") {
            None => None,
            Some(Value::Number(number)) => {
                let percentage = number
                    .as_u64()
                    .and_then(|value| u8::try_from(value).ok())
                    .filter(|value| *value <= 100)
                    .ok_or_else(|| invalid_rollout(name))?;
                Some(percentage)
            }
            Some(_) => return Err(invalid_rollout(name)),
        };
        Ok(Self {
            default,
            allow,
            deny,
            rollout,
        })
    }
}

impl From<bool> for FlagRule {
    fn from(enabled: bool) -> Self {
        Self::new(enabled)
    }
}

fn invalid_rollout(flag: &str) -> FlagError {
    FlagError::new(format!(
        "invalid flag `{flag}`: `rollout` must be an integer from 0 to 100"
    ))
}

fn parse_subject_list(
    flag: &str,
    field: &str,
    value: Option<&Value>,
) -> Result<BTreeSet<String>, FlagError> {
    let Some(value) = value else {
        return Ok(BTreeSet::new());
    };
    let Value::Array(subjects) = value else {
        return Err(FlagError::new(format!(
            "invalid flag `{flag}`: `{field}` must be an array of subject strings"
        )));
    };
    let mut parsed = BTreeSet::new();
    for subject in subjects {
        let Value::String(subject) = subject else {
            return Err(FlagError::new(format!(
                "invalid flag `{flag}`: `{field}` must be an array of subject strings"
            )));
        };
        parsed.insert(subject.clone());
    }
    Ok(parsed)
}

/// A complete set of boolean flag rules.
///
/// Unknown flag names evaluate to `false`, matching [`FlagSet`]. Iteration is
/// ordered by flag name for deterministic snapshots and tests.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FlagRules {
    flags: BTreeMap<String, FlagRule>,
}

impl FlagRules {
    /// Create an empty rule set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert or replace one rule.
    pub fn insert(mut self, name: impl Into<String>, rule: impl Into<FlagRule>) -> Self {
        self.flags.insert(name.into(), rule.into());
        self
    }

    /// Read one rule.
    pub fn get(&self, name: &str) -> Option<&FlagRule> {
        self.flags.get(name)
    }

    /// Number of known flags.
    pub fn len(&self) -> usize {
        self.flags.len()
    }

    /// Whether the rule set has no flags.
    pub fn is_empty(&self) -> bool {
        self.flags.is_empty()
    }

    /// Iterate over known flags in name order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &FlagRule)> {
        self.flags.iter().map(|(name, rule)| (name.as_str(), rule))
    }

    /// Evaluate one flag. Missing flags are disabled.
    pub fn evaluate(&self, name: &str, context: &EvaluationContext<'_>) -> bool {
        self.flags
            .get(name)
            .is_some_and(|rule| rule.evaluate(name, context))
    }

    /// Convert an immutable boolean flag set into simple default-only rules.
    pub fn from_flag_set(flags: FlagSet) -> Self {
        Self::from(flags)
    }

    /// Parse a JSON object of boolean or rule-object flags.
    ///
    /// A value may be a boolean shorthand or an object with a required boolean
    /// `default` and optional `allow`, `deny`, and `rollout` fields.
    pub fn from_json(source: &str) -> Result<Self, FlagError> {
        let value: Value = serde_json::from_str(source)
            .map_err(|error| FlagError::new(format!("invalid flag rules JSON: {error}")))?;
        let Value::Object(object) = value else {
            return Err(FlagError::new(
                "invalid flag rules JSON: expected an object keyed by flag name",
            ));
        };
        let mut rules = Self::new();
        for (name, value) in object {
            let rule = FlagRule::from_json_value(&name, value)?;
            rules.flags.insert(name, rule);
        }
        Ok(rules)
    }

    /// Read rules from a JSON file.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, FlagError> {
        let path = path.as_ref();
        let source = fs::read_to_string(path)
            .map_err(|error| FlagError::new(format!("cannot read {}: {error}", path.display())))?;
        Self::from_json(&source)
    }

    /// Load boolean flags from environment variables and convert them to rules.
    ///
    /// Environment variables have the same parsing rules and lowercase names as
    /// [`FlagSet::from_env`]. Environment reload is not predefined; construct a
    /// file or loader-backed [`crate::FlagStore`] for runtime refreshes.
    pub fn from_env(prefix: &str) -> Result<Self, FlagError> {
        FlagSet::from_env(prefix).map(Self::from_flag_set)
    }
}

impl From<&FlagSet> for FlagRules {
    fn from(flags: &FlagSet) -> Self {
        let mut rules = Self::new();
        for (name, enabled) in flags.iter() {
            rules.flags.insert(name.to_owned(), FlagRule::new(enabled));
        }
        rules
    }
}

impl From<FlagSet> for FlagRules {
    fn from(flags: FlagSet) -> Self {
        Self::from(&flags)
    }
}

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// The stable rollout bucket (`0..=99`) for a flag and rollout subject.
///
/// The bucket is derived from the flag name and the rollout subject (the
/// evaluation subject, or the tenant when no subject is present) using FNV-1a
/// with a fixed separator byte followed by a SplitMix64 finalizer.
/// A percentage rollout enables the flag when the bucket is below its
/// percentage, so `0` never enables and `100` always enables.
///
/// This algorithm is part of the crate's observable contract: the same inputs
/// produce the same bucket in every process and release. Changing the algorithm
/// would remap existing rollout assignments and is therefore a breaking change.
pub fn rollout_bucket(flag: &str, subject: &str) -> u8 {
    let mut hash = fnv_bytes(FNV_OFFSET_BASIS, flag.as_bytes());
    // 0xFF is not valid UTF-8, so it cannot occur inside either string input.
    hash = fnv_bytes(hash, &[0xff]);
    hash = fnv_bytes(hash, subject.as_bytes());
    (mix64(hash) % 100) as u8
}

fn fnv_bytes(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

fn mix64(mut value: u64) -> u64 {
    value ^= value >> 30;
    value = value.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value ^= value >> 27;
    value = value.wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^= value >> 31;
    value
}
