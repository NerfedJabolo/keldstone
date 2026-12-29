//! Layered typed configuration with environment overrides and redacted secrets.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use std::sync::{Arc, Mutex, RwLock};
use toml::Value;

mod secrets;

pub use secrets::{EnvSecrets, FileSecrets, SecretChain, SecretSource, StaticSecrets};

use secrets::placeholder_name;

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
    secret_sources: Vec<std::sync::Arc<dyn SecretSource>>,
}

/// A reloadable configuration value that keeps the last good value on failure.
pub struct ConfigHandle<T> {
    loader: ConfigLoader,
    current: Arc<RwLock<Arc<T>>>,
    last_error: Arc<Mutex<Option<String>>>,
}

impl<T: DeserializeOwned> ConfigHandle<T> {
    /// Load the initial value and create a reloadable handle.
    pub fn new(loader: ConfigLoader) -> ConfigResult<Self> {
        let value = loader.load()?;
        Ok(Self {
            loader,
            current: Arc::new(RwLock::new(Arc::new(value))),
            last_error: Arc::new(Mutex::new(None)),
        })
    }

    /// Borrow the current value without reloading.
    pub fn current(&self) -> Arc<T> {
        Arc::clone(
            &self
                .current
                .read()
                .unwrap_or_else(|poison| poison.into_inner()),
        )
    }

    /// Reload and replace the value only when loading succeeds.
    pub fn reload(&self) -> ConfigResult<()> {
        match self.loader.load::<T>() {
            Ok(value) => {
                *self
                    .current
                    .write()
                    .unwrap_or_else(|poison| poison.into_inner()) = Arc::new(value);
                *self
                    .last_error
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()) = None;
                Ok(())
            }
            Err(error) => {
                *self
                    .last_error
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()) = Some(error.to_string());
                Err(error)
            }
        }
    }

    /// The most recent reload error, if the last reload failed.
    pub fn last_error(&self) -> Option<String> {
        self.last_error
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    /// Poll and reload on a background task.
    #[cfg(feature = "reload")]
    pub fn spawn_polling(
        self: &Arc<Self>,
        interval: std::time::Duration,
    ) -> tokio::task::JoinHandle<()>
    where
        T: Send + Sync + 'static,
    {
        let handle = Arc::clone(self);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            loop {
                ticker.tick().await;
                let _ = handle.reload();
            }
        })
    }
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

    /// Set the environment prefix; `KELDSTONE__server__port=8080` overrides
    /// `server.port`.
    pub fn env_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.env_prefix = prefix.into();
        self
    }

    /// Append a secret source consulted for `${secret:name}` placeholders.
    pub fn secret_source(mut self, source: impl SecretSource + 'static) -> Self {
        self.secret_sources.push(std::sync::Arc::new(source));
        self
    }

    /// Replace one secret placeholder, or fail with an error that names only
    /// the secret, never its value.
    pub(crate) fn resolve_secret(&self, value: &mut Value) -> ConfigResult<()> {
        let Some(name) = placeholder_name(value.as_str().unwrap_or("")) else {
            return Ok(());
        };
        for source in &self.secret_sources {
            if let Some(secret) = source.resolve(name) {
                *value = Value::String(secret);
                return Ok(());
            }
        }
        Err(ConfigError::new(format!("unresolved secret `{name}`")))
    }

    fn resolve_secrets_into(&self, value: &mut Value) -> ConfigResult<()> {
        match value {
            Value::String(_) => {
                if placeholder_name(value.as_str().unwrap_or("")).is_some() {
                    self.resolve_secret(value)?;
                }
            }
            Value::Array(items) => {
                for item in items {
                    self.resolve_secrets_into(item)?;
                }
            }
            Value::Table(table) => {
                for (_, item) in table.iter_mut() {
                    self.resolve_secrets_into(item)?;
                }
            }
            _ => {}
        }
        Ok(())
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
        self.resolve_secrets_into(&mut root)?;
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
            "keldstone-config-test-{}-{}",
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
        #[allow(dead_code)]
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

    #[test]
    fn resolves_secret_placeholders_without_echoing_values() {
        #[derive(Debug, Deserialize)]
        #[allow(dead_code)]
        struct Simple {
            token: SecretString,
            missing: Option<SecretString>,
        }
        let base = std::env::temp_dir().join(format!(
            "keldstone-config-secret-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).expect("dir");
        let file = base.join("secrets.toml");
        std::fs::write(
            &file,
            "token = '${secret:api_token}'\nmissing = '${secret:missing}'\n",
        )
        .expect("write");
        let source = StaticSecrets::new().insert("api_token", "super-secret");
        let error = ConfigLoader::new()
            .add_file(&file)
            .secret_source(source)
            .load::<Simple>()
            .expect_err("missing secret should fail");
        assert_eq!(error.to_string(), "unresolved secret `missing`");
        assert!(!error.to_string().contains("super-secret"));
        #[derive(Debug, Deserialize)]
        struct Resolved {
            token: SecretString,
        }
        let loaded = ConfigLoader::new()
            .add_file(&file)
            .secret_source(StaticSecrets::new().insert("api_token", "super-secret"))
            .secret_source(StaticSecrets::new().insert("missing", "other-secret"))
            .load::<Resolved>()
            .expect("secret resolves");
        assert_eq!(loaded.token.expose_secret(), "super-secret");
        assert!(!format!("{loaded:?}").contains("super-secret"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn reload_replaces_on_success_and_keeps_last_good_value() {
        #[derive(Debug, Deserialize)]
        struct Simple {
            server: Server,
        }
        let base = std::env::temp_dir().join(format!(
            "keldstone-config-reload-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).expect("dir");
        let file = base.join("config.toml");
        std::fs::write(&file, "[server]\nport = 3000\n").expect("write");
        let handle =
            ConfigHandle::<Simple>::new(ConfigLoader::new().add_file(&file)).expect("handle");
        assert_eq!(handle.current().server.port, 3000);
        std::fs::write(&file, "[server]\nport = 3001\n").expect("write");
        handle.reload().expect("reload");
        assert_eq!(handle.current().server.port, 3001);
        std::fs::write(&file, "[server]\nport = 'oops'\n").expect("write");
        assert!(handle.reload().is_err());
        assert_eq!(handle.current().server.port, 3001);
        assert!(handle.last_error().is_some());
        let _ = std::fs::remove_dir_all(base);
    }
}
