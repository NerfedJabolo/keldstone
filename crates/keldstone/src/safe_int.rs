//! JavaScript-safe 53-bit integer wrappers.
//!
//! JavaScript numbers represent integers exactly only up to
//! `2^53 - 1` (9,007,199,254,740,991). These wrappers preserve the normal
//! JSON-number wire shape while rejecting values outside that range, and emit
//! the `uint53`/`int53` contract formats consumed by Keldstone's manifest and
//! client generators.

use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The largest integer exactly representable by a JavaScript number.
pub const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
/// The smallest integer exactly representable by a JavaScript number.
pub const MIN_SAFE_INTEGER: i64 = -9_007_199_254_740_991;

/// A `u64` whose value fits in the JavaScript safe integer range.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct SafeU53(u64);

impl SafeU53 {
    /// The largest value a `SafeU53` may hold.
    pub const MAX: Self = Self(MAX_SAFE_INTEGER);
    /// The value zero.
    pub const ZERO: Self = Self(0);

    /// Construct a safe unsigned integer, returning `None` when out of range.
    pub const fn new(value: u64) -> Option<Self> {
        if value <= MAX_SAFE_INTEGER {
            Some(Self(value))
        } else {
            None
        }
    }

    /// Return the underlying integer.
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl From<SafeU53> for u64 {
    fn from(value: SafeU53) -> Self {
        value.0
    }
}

impl TryFrom<u64> for SafeU53 {
    type Error = SafeIntegerError;

    fn try_from(value: u64) -> Result<Self, Self::Error> {
        Self::new(value).ok_or(SafeIntegerError::OutOfRange)
    }
}

impl FromStr for SafeU53 {
    type Err = SafeIntegerError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        value
            .parse::<u64>()
            .map_err(|_| SafeIntegerError::Malformed)?
            .try_into()
    }
}

impl fmt::Display for SafeU53 {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl Serialize for SafeU53 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(self.0)
    }
}

impl<'de> Deserialize<'de> for SafeU53 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = u64::deserialize(deserializer)?;
        Self::new(value)
            .ok_or_else(|| D::Error::custom("unsigned integer exceeds JavaScript safe range"))
    }
}

impl JsonSchema for SafeU53 {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "SafeU53".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::SafeU53").into()
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "integer",
            "format": "uint53"
        })
    }
}

/// An `i64` whose value fits in the JavaScript safe integer range.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct SafeI53(i64);

impl SafeI53 {
    /// The largest value a `SafeI53` may hold.
    pub const MAX: Self = Self(MAX_SAFE_INTEGER as i64);
    /// The smallest value a `SafeI53` may hold.
    pub const MIN: Self = Self(MIN_SAFE_INTEGER);
    /// The value zero.
    pub const ZERO: Self = Self(0);

    /// Construct a safe signed integer, returning `None` when out of range.
    pub const fn new(value: i64) -> Option<Self> {
        if value >= MIN_SAFE_INTEGER && value <= MAX_SAFE_INTEGER as i64 {
            Some(Self(value))
        } else {
            None
        }
    }

    /// Return the underlying integer.
    pub const fn get(self) -> i64 {
        self.0
    }
}

impl From<SafeI53> for i64 {
    fn from(value: SafeI53) -> Self {
        value.0
    }
}

impl TryFrom<i64> for SafeI53 {
    type Error = SafeIntegerError;

    fn try_from(value: i64) -> Result<Self, Self::Error> {
        Self::new(value).ok_or(SafeIntegerError::OutOfRange)
    }
}

impl FromStr for SafeI53 {
    type Err = SafeIntegerError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        value
            .parse::<i64>()
            .map_err(|_| SafeIntegerError::Malformed)?
            .try_into()
    }
}

impl fmt::Display for SafeI53 {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl Serialize for SafeI53 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_i64(self.0)
    }
}

impl<'de> Deserialize<'de> for SafeI53 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = i64::deserialize(deserializer)?;
        Self::new(value)
            .ok_or_else(|| D::Error::custom("signed integer exceeds JavaScript safe range"))
    }
}

impl JsonSchema for SafeI53 {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "SafeI53".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::SafeI53").into()
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "integer",
            "format": "int53"
        })
    }
}

/// An error converting or parsing a safe 53-bit integer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SafeIntegerError {
    /// The value is outside the JavaScript safe integer range.
    OutOfRange,
    /// The input was not an integer in the expected range.
    Malformed,
}

impl fmt::Display for SafeIntegerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::OutOfRange => "integer is outside the JavaScript safe range",
            Self::Malformed => "value is not a valid safe integer",
        })
    }
}

impl std::error::Error for SafeIntegerError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_unsigned_bounds_are_exact() {
        assert_eq!(SafeU53::MAX.get(), MAX_SAFE_INTEGER);
        assert_eq!(SafeU53::new(MAX_SAFE_INTEGER), Some(SafeU53::MAX));
        assert_eq!(SafeU53::new(MAX_SAFE_INTEGER + 1), None);
        assert_eq!(
            serde_json::from_str::<SafeU53>("9007199254740992")
                .unwrap_err()
                .to_string(),
            "unsigned integer exceeds JavaScript safe range"
        );
        assert_eq!(
            serde_json::to_string(&SafeU53::MAX).unwrap(),
            "9007199254740991"
        );
    }

    #[test]
    fn safe_signed_bounds_are_exact() {
        assert_eq!(SafeI53::MIN.get(), MIN_SAFE_INTEGER);
        assert_eq!(SafeI53::MAX.get(), MAX_SAFE_INTEGER as i64);
        assert!(SafeI53::new(MIN_SAFE_INTEGER).is_some());
        assert!(SafeI53::new(MIN_SAFE_INTEGER - 1).is_none());
        assert!(SafeI53::new(MAX_SAFE_INTEGER as i64 + 1).is_none());
    }

    #[test]
    fn schema_uses_custom_formats() {
        assert_eq!(
            document_for::<SafeU53>().as_value()["format"],
            serde_json::json!("uint53")
        );
        assert_eq!(
            document_for::<SafeI53>().as_value()["format"],
            serde_json::json!("int53")
        );
    }

    use crate::schema::document_for;
}
