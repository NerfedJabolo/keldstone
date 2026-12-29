//! Vite manifest and development-server asset helpers.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// A generated asset bundle for one Vite entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ViteAssetTags {
    /// Primary script URL.
    pub script: Option<String>,
    /// Stylesheet URLs.
    pub styles: Vec<String>,
    /// Module-preload URLs for imported chunks.
    pub preloads: Vec<String>,
    /// Rendered `<script>` tags.
    pub script_tags: String,
    /// Rendered `<link rel="stylesheet">` tags.
    pub style_tags: String,
    /// Rendered module-preload tags.
    pub preload_tags: String,
}

/// A Vite asset lookup failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetError(String);

impl fmt::Display for AssetError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for AssetError {}

impl AssetError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

#[derive(Debug, Clone, Deserialize)]
struct ViteEntry {
    file: String,
    #[serde(default)]
    css: Vec<String>,
    #[serde(default)]
    imports: Vec<String>,
}

/// A parsed Vite production manifest.
#[derive(Debug, Clone)]
pub struct ViteManifest {
    entries: BTreeMap<String, ViteEntry>,
}

impl ViteManifest {
    /// Parse a Vite manifest JSON document.
    pub fn from_json(json: &str) -> Result<Self, AssetError> {
        let entries: BTreeMap<String, ViteEntry> = serde_json::from_str(json)
            .map_err(|error| AssetError::new(format!("invalid Vite manifest: {error}")))?;
        Ok(Self { entries })
    }

    /// Read and parse a Vite manifest file.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, AssetError> {
        let path = path.as_ref();
        let json = fs::read_to_string(path)
            .map_err(|error| AssetError::new(format!("cannot read {}: {error}", path.display())))?;
        Self::from_json(&json)
    }

    /// Resolve one source entry (for example `src/main.tsx`).
    pub fn resolve(&self, entry: &str, base: &str) -> Result<ViteAssetTags, AssetError> {
        let Some(primary) = self.entries.get(entry) else {
            let mut available = self.entries.keys().take(8).cloned().collect::<Vec<_>>();
            available.sort();
            return Err(AssetError::new(format!(
                "Vite entry `{entry}` not found; available entries: {}",
                available.join(", ")
            )));
        };
        let mut visited = BTreeSet::new();
        let mut scripts = Vec::new();
        let mut styles = Vec::new();
        self.collect(entry, &mut visited, &mut scripts, &mut styles);
        scripts.retain(|script| script != &primary.file);
        let script = Some(url(base, &primary.file));
        let scripts = scripts
            .into_iter()
            .map(|file| url(base, &file))
            .collect::<Vec<_>>();
        let styles = styles
            .into_iter()
            .map(|file| url(base, &file))
            .collect::<Vec<_>>();
        let script_tags = script
            .as_ref()
            .map(|src| {
                format!(
                    "<script type=\"module\" crossorigin src=\"{}\"></script>",
                    escape(src)
                )
            })
            .unwrap_or_default();
        let style_tags = styles
            .iter()
            .map(|href| {
                format!(
                    "<link rel=\"stylesheet\" crossorigin href=\"{}\">",
                    escape(href)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let preload_tags = scripts
            .iter()
            .map(|href| {
                format!(
                    "<link rel=\"modulepreload\" crossorigin href=\"{}\">",
                    escape(href)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        Ok(ViteAssetTags {
            script,
            styles,
            preloads: scripts,
            script_tags,
            style_tags,
            preload_tags,
        })
    }

    fn collect(
        &self,
        key: &str,
        visited: &mut BTreeSet<String>,
        scripts: &mut Vec<String>,
        styles: &mut Vec<String>,
    ) {
        if !visited.insert(key.to_owned()) {
            return;
        }
        let Some(entry) = self.entries.get(key) else {
            return;
        };
        if !scripts.contains(&entry.file) {
            scripts.push(entry.file.clone());
        }
        for stylesheet in &entry.css {
            if !styles.contains(stylesheet) {
                styles.push(stylesheet.clone());
            }
        }
        for import in &entry.imports {
            self.collect(import, visited, scripts, styles);
        }
    }
}

/// Development-server tags for a Vite frontend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ViteDevTags {
    /// HMR client URL.
    pub client: String,
    /// Entry module URL.
    pub entry: String,
    /// Rendered script tags.
    pub script_tags: String,
}

impl ViteDevTags {
    /// Build development tags for a Vite dev server origin and entry path.
    pub fn new(origin: &str, entry: &str) -> Self {
        let origin = origin.trim_end_matches('/');
        let entry = if entry.starts_with('/') {
            format!("{origin}{entry}")
        } else {
            format!("{origin}/{entry}")
        };
        let client = format!("{origin}/@vite/client");
        let script_tags = format!(
            "<script type=\"module\" src=\"{}\"></script>\n<script type=\"module\" src=\"{}\"></script>",
            escape(&client),
            escape(&entry)
        );
        Self {
            client,
            entry,
            script_tags,
        }
    }
}

fn url(base: &str, file: &str) -> String {
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        file.trim_start_matches('/')
    )
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
