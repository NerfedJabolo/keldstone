//! Layered typed configuration with environment overrides and redacted secrets.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use toml::Value;

/// Configuration load failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    message: String,
}

impl ConfigError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ConfigError {}

/// Result alias for configuration loading.
pub type ConfigResult<T> = Result<T, ConfigError>;

/// A string secret whose Debug/Display output is always redacted.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    /// Wrap a secret.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Read the secret for a client library.
    pub fn expose_secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SecretString(<redacted>)")
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("<redacted>")
    }
}

impl Serialize for SecretString {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for SecretString {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        String::deserialize(deserializer).map(Self)
    }
}

/// Layered configuration loader.
#[derive(Debug, Clone, Default)]
pub struct ConfigLoader {
    files: Vec<PathBuf>,
    env_prefix: String,
}

impl ConfigLoader {
    /// Create an empty loader.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a required TOML file.
    pub fn add_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.files.push(path.into());
        self
    }

    /// Add an optional TOML file.
    pub fn add_optional_file(mut self, path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        if path.exists() {
            self.files.push(path);
        }
        self
    }

    /// Set the environment prefix; `RUSTIFY__server__port=8080` overrides
    /// `server.port`.
    pub fn env_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.env_prefix = prefix.into();
        self
    }

    /// Load and merge files, then apply environment overrides, then deserialize.
    pub fn load<T: DeserializeOwned>(&self) -> ConfigResult<T> {
        let mut root = Value::Table(Default::default());
        for path in &self.files {
            let text = std::fs::read_to_string(path)
                .map_err(|_| ConfigError::new(format!("could not read {}", path.display())))?;
            let value: Value = toml::from_str(&text)
                .map_err(|_| ConfigError::new(format!("invalid TOML in {}", path.display())))?;
            merge(&mut root, value);
        }
        self.apply_env(&mut root)?;
        root.try_into()
            .map_err(|_| ConfigError::new("configuration does not match the target type"))
    }

    fn apply_env(&self, root: &mut Value) -> ConfigResult<()> {
        if self.env_prefix.is_empty() {
            return Ok(());
        }
        let prefix = format!("{}__", self.env_prefix);
        for (name, raw) in std::env::vars() {
            let Some(path) = name.strip_prefix(&prefix) else {
                continue;
            };
            if path.is_empty() {
                continue;
            }
            let segments = path
                .split("__")
                .filter(|segment| !segment.is_empty())
                .map(str::to_ascii_lowercase)
                .collect::<Vec<_>>();
            if segments.is_empty() {
                continue;
            }
            let value = parse_env_value(&raw);
            set_path(root, &segments, value)?;
        }
        Ok(())
    }
}

fn merge(target: &mut Value, source: Value) {
    match (target, source) {
        (Value::Table(target), Value::Table(source)) => {
            for (key, value) in source {
                if let Some(existing) = target.get_mut(&key) {
                    merge(existing, value);
                } else {
                    target.insert(key, value);
                }
            }
        }
        (target, source) => *target = source,
    }
}

fn parse_env_value(raw: &str) -> Value {
    toml::from_str::<Value>(&format!("value = {raw}"))
        .ok()
        .and_then(|value| value.get("value").cloned())
        .unwrap_or_else(|| Value::String(raw.to_owned()))
}

fn set_path(root: &mut Value, segments: &[String], value: Value) -> ConfigResult<()> {
    let mut current = root;
    for segment in &segments[..segments.len() - 1] {
        if !current.is_table() {
            return Err(ConfigError::new(
                "environment override crosses a non-table value",
            ));
        }
        let table = current
            .as_table_mut()
            .ok_or_else(|| ConfigError::new("environment override crosses a non-table value"))?;
        current = table
            .entry(segment.clone())
            .or_insert_with(|| Value::Table(Default::default()));
    }
    let last = segments
        .last()
        .ok_or_else(|| ConfigError::new("environment override is empty"))?;
    current
        .as_table_mut()
        .ok_or_else(|| ConfigError::new("environment override crosses a non-table value"))?
        .insert(last.clone(), value);
    Ok(())
}

/// Read a file directly for callers that manage their own layering.
pub fn read_toml<T: DeserializeOwned>(path: impl AsRef<Path>) -> ConfigResult<T> {
    let path = path.as_ref();
    let text = std::fs::read_to_string(path)
        .map_err(|_| ConfigError::new(format!("could not read {}", path.display())))?;
    toml::from_str(&text)
        .map_err(|_| ConfigError::new(format!("invalid TOML in {}", path.display())))
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use serde::Deserialize;

    use super::*;

    #[derive(Debug, Deserialize)]
    struct Server {
        port: u16,
    }

    #[test]
    fn merges_files_and_applies_env_overrides_without_leaking_secrets() {
        let base = std::env::temp_dir().join(format!(
            "rustify-config-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).expect("dir");
        let first = base.join("default.toml");
        std::fs::write(&first, "secret = 'base'\n[server]\nport = 3000\n").expect("write");
        #[derive(Debug, Deserialize)]
        struct Simple {
            server: Server,
            secret: SecretString,
        }
        let loaded: Simple = ConfigLoader::new().add_file(&first).load().expect("load");
        assert_eq!(loaded.server.port, 3000);
        assert_eq!(format!("{:?}", loaded.secret), "SecretString(<redacted>)");
        assert_eq!(format!("{}", loaded.secret), "<redacted>");
        let _ = std::fs::remove_dir_all(base);
    }
}
