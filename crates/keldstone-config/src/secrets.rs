//! Secret providers resolved by the configuration loader.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// A synchronous secret lookup source.
pub trait SecretSource: fmt::Debug + Send + Sync {
    /// Resolve one secret name.
    fn resolve(&self, name: &str) -> Option<String>;
}

impl SecretSource for Arc<dyn SecretSource> {
    fn resolve(&self, name: &str) -> Option<String> {
        self.as_ref().resolve(name)
    }
}

/// Resolve secret names from environment variables.
#[derive(Debug, Clone, Default)]
pub struct EnvSecrets {
    prefix: String,
}

impl EnvSecrets {
    /// Read `name` directly from the process environment.
    pub fn new() -> Self {
        Self::default()
    }

    /// Read `PREFIX<name>` from the process environment.
    pub fn with_prefix(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }
}

impl SecretSource for EnvSecrets {
    fn resolve(&self, name: &str) -> Option<String> {
        std::env::var(format!("{}{name}", self.prefix)).ok()
    }
}

/// Resolve secret names from files beneath one root directory.
#[derive(Debug, Clone)]
pub struct FileSecrets {
    root: PathBuf,
}

impl FileSecrets {
    /// Create a file provider rooted at `root`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
}

impl SecretSource for FileSecrets {
    fn resolve(&self, name: &str) -> Option<String> {
        let path = Path::new(name);
        if path.is_absolute()
            || path
                .components()
                .any(|component| !matches!(component, Component::Normal(_)))
        {
            return None;
        }
        std::fs::read_to_string(self.root.join(path))
            .ok()
            .map(|value| value.trim_end_matches(['\r', '\n']).to_owned())
    }
}

/// In-memory secret source for tests and custom embedding.
#[derive(Debug, Clone, Default)]
pub struct StaticSecrets {
    values: BTreeMap<String, String>,
}

impl StaticSecrets {
    /// Create an empty static map.
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert one secret.
    pub fn insert(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.values.insert(name.into(), value.into());
        self
    }
}

impl SecretSource for StaticSecrets {
    fn resolve(&self, name: &str) -> Option<String> {
        self.values.get(name).cloned()
    }
}

/// Query several secret sources in order.
#[derive(Debug, Clone)]
pub struct SecretChain {
    sources: Vec<Arc<dyn SecretSource>>,
}

impl SecretChain {
    /// Create an empty chain.
    pub fn new() -> Self {
        Self {
            sources: Vec::new(),
        }
    }

    /// Append one source.
    pub fn with(mut self, source: impl SecretSource + 'static) -> Self {
        self.sources.push(Arc::new(source));
        self
    }
}

impl Default for SecretChain {
    fn default() -> Self {
        Self::new()
    }
}

impl SecretSource for SecretChain {
    fn resolve(&self, name: &str) -> Option<String> {
        self.sources.iter().find_map(|source| source.resolve(name))
    }
}

pub(crate) fn placeholder_name(value: &str) -> Option<&str> {
    value
        .strip_prefix("${secret:")
        .and_then(|value| value.strip_suffix('}'))
        .map(str::trim)
        .filter(|name| !name.is_empty() && !name.contains('}'))
}
