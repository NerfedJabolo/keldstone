//! TOML-preserving edits to generated `Cargo.toml` manifests.

use toml_edit::{Array, DocumentMut, InlineTable, Item, Table, Value};

use crate::battery::{self, Battery, DependencySpec};

const MANAGED_MARKER: &str = "# keldstone:managed";
const DEPENDENCIES_START: &str = "# keldstone:battery-dependencies:start";
const DEPENDENCIES_END: &str = "# keldstone:battery-dependencies:end";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectMetadata {
    pub template: String,
    pub batteries: Vec<Battery>,
    pub version: String,
}

pub(crate) fn package_name(manifest: &str) -> Result<String, String> {
    let document = manifest
        .parse::<DocumentMut>()
        .map_err(|error| format!("Cargo.toml is not valid TOML: {error}"))?;
    document
        .get("package")
        .and_then(Item::as_table)
        .and_then(|package| package.get("name"))
        .and_then(Item::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "Cargo.toml has no `[package] name`".to_owned())
}

pub(crate) fn read_metadata(manifest: &str) -> Result<ProjectMetadata, String> {
    let document = manifest
        .parse::<DocumentMut>()
        .map_err(|error| format!("Cargo.toml is not valid TOML: {error}"))?;
    let metadata = metadata_table(&document)?;
    let template = metadata
        .get("template")
        .and_then(Item::as_str)
        .ok_or_else(|| {
            "Cargo.toml is missing `package.metadata.keldstone.template`; `keldstone add` only edits projects created by `keldstone new`".to_owned()
        })?
        .to_owned();
    let version = metadata
        .get("version")
        .and_then(Item::as_str)
        .ok_or_else(|| {
            "Cargo.toml is missing `package.metadata.keldstone.version`; regenerate the starter or add the metadata by hand".to_owned()
        })?
        .to_owned();
    let batteries = metadata
        .get("batteries")
        .and_then(Item::as_array)
        .ok_or_else(|| {
            "Cargo.toml is missing `package.metadata.keldstone.batteries` as an array; `keldstone add` will not guess which batteries are enabled".to_owned()
        })?;
    let mut parsed = Vec::new();
    for value in batteries.iter() {
        let name = value.as_str().ok_or_else(|| {
            "`package.metadata.keldstone.batteries` must contain only strings".to_owned()
        })?;
        parsed.push(
            Battery::parse(name)
                .map_err(|error| format!("invalid battery in package metadata: {error}"))?,
        );
    }
    parsed.sort_unstable();
    parsed.dedup();
    Ok(ProjectMetadata {
        template,
        batteries: parsed,
        version,
    })
}

fn metadata_table(document: &DocumentMut) -> Result<&Table, String> {
    document
        .get("package")
        .and_then(Item::as_table)
        .and_then(|package| package.get("metadata"))
        .and_then(Item::as_table)
        .and_then(|metadata| metadata.get("keldstone"))
        .and_then(Item::as_table)
        .ok_or_else(|| {
            "Cargo.toml is missing the `[package.metadata.keldstone]` table; `keldstone add` only edits generated projects with `template`, `batteries`, and `version` metadata".to_owned()
        })
}

fn metadata_table_mut(document: &mut DocumentMut) -> Result<&mut Table, String> {
    document
        .get_mut("package")
        .and_then(Item::as_table_mut)
        .and_then(|package| package.get_mut("metadata"))
        .and_then(Item::as_table_mut)
        .and_then(|metadata| metadata.get_mut("keldstone"))
        .and_then(Item::as_table_mut)
        .ok_or_else(|| {
            "Cargo.toml is missing the `[package.metadata.keldstone]` table; `keldstone add` only edits generated projects with `template`, `batteries`, and `version` metadata".to_owned()
        })
}

fn check_markers(manifest: &str) -> Result<(), String> {
    for marker in [MANAGED_MARKER, DEPENDENCIES_START, DEPENDENCIES_END] {
        if !manifest.contains(marker) {
            return Err(format!(
                "Cargo.toml is missing the `{marker}` marker. `keldstone add` only edits generated projects; restore the marker from the matching template or regenerate with `keldstone new` (it will not guess at user manifests)."
            ));
        }
    }
    Ok(())
}

/// Apply battery metadata and dependency requirements to a manifest.
///
/// When `version` is `Some`, the manifest is treated as freshly generated and
/// its metadata template/version are written too. When it is `None`, the
/// existing generated metadata is preserved.
pub(crate) fn update_manifest(
    manifest: &str,
    template: &str,
    batteries: &[Battery],
    version: Option<&str>,
) -> Result<String, String> {
    check_markers(manifest)?;
    let mut document = manifest
        .parse::<DocumentMut>()
        .map_err(|error| format!("Cargo.toml is not valid TOML: {error}"))?;

    let existing = read_metadata(manifest)?;
    if existing.template != template {
        return Err(format!(
            "project metadata names template `{}` but `{}` was requested; refusing to rewrite it",
            existing.template, template
        ));
    }

    {
        let metadata = metadata_table_mut(&mut document)?;
        if let Some(version) = version {
            if metadata.get("template").and_then(Item::as_str) != Some(template) {
                metadata.insert("template", toml_edit::value(template));
            }
            if metadata.get("version").and_then(Item::as_str) != Some(version) {
                metadata.insert("version", toml_edit::value(version));
            }
        }
        let current: Vec<String> = metadata
            .get("batteries")
            .and_then(Item::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        let wanted: Vec<String> = battery::battery_names(batteries)
            .into_iter()
            .map(str::to_owned)
            .collect();
        if current != wanted {
            let mut array = Array::new();
            for name in wanted {
                array.push(name);
            }
            metadata.insert("batteries", toml_edit::value(array));
        }
    }

    {
        let dependencies = document
            .get_mut("dependencies")
            .and_then(Item::as_table_mut)
            .ok_or_else(|| "Cargo.toml has no `[dependencies]` table".to_owned())?;
        for spec in battery::dependency_specs(template, batteries) {
            ensure_dependency(dependencies, &spec)?;
        }
    }

    Ok(document.to_string())
}

fn ensure_dependency(dependencies: &mut Table, spec: &DependencySpec) -> Result<(), String> {
    let Some(item) = dependencies.get_mut(spec.name) else {
        dependencies.insert(spec.name, new_dependency(spec));
        return Ok(());
    };
    if spec.features.is_empty() {
        return Ok(());
    }
    if let Some(version) = item.as_str() {
        let mut table = InlineTable::new();
        table.insert("version", Value::from(version));
        insert_features(&mut table, &spec.features);
        *item = Item::Value(Value::InlineTable(table));
        return Ok(());
    }
    if let Some(table) = item.as_inline_table_mut() {
        merge_inline_features(table, &spec.features);
        return Ok(());
    }
    if let Some(table) = item.as_table_mut() {
        merge_table_features(table, &spec.features);
        return Ok(());
    }
    Err(format!(
        "dependency `{}` in Cargo.toml has an unsupported shape; add features {:?} manually or restore the generated entry",
        spec.name, spec.features
    ))
}

fn new_dependency(spec: &DependencySpec) -> Item {
    if spec.features.is_empty() {
        return toml_edit::value(spec.version);
    }
    let mut table = InlineTable::new();
    table.insert("version", Value::from(spec.version));
    insert_features(&mut table, &spec.features);
    Item::Value(Value::InlineTable(table))
}

fn insert_features(table: &mut InlineTable, features: &[&str]) {
    let mut array = Array::new();
    for feature in features {
        array.push(*feature);
    }
    table.insert("features", Value::Array(array));
}

fn merge_inline_features(table: &mut InlineTable, features: &[&str]) {
    let Some(value) = table.get_mut("features") else {
        insert_features(table, features);
        return;
    };
    merge_features_value(value, features);
}

fn merge_table_features(table: &mut Table, features: &[&str]) {
    let Some(item) = table.get_mut("features") else {
        let mut array = Array::new();
        for feature in features {
            array.push(*feature);
        }
        table.insert("features", Item::Value(Value::Array(array)));
        return;
    };
    if let Some(array) = item.as_array_mut() {
        merge_array(array, features);
        return;
    }
    let mut array = Array::new();
    for feature in features {
        array.push(*feature);
    }
    *item = Item::Value(Value::Array(array));
}

fn merge_features_value(value: &mut Value, features: &[&str]) {
    if let Value::Array(array) = value {
        merge_array(array, features);
        return;
    }
    let mut array = Array::new();
    for feature in features {
        array.push(*feature);
    }
    *value = Value::Array(array);
}

fn merge_array(array: &mut Array, features: &[&str]) {
    for feature in features {
        if !array
            .iter()
            .filter_map(Value::as_str)
            .any(|existing| existing == *feature)
        {
            array.push(*feature);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battery::Battery;

    const MANIFEST: &str = r#"[package]
name = "demo"
version = "0.1.0"

# keldstone:managed
[package.metadata.keldstone]
template = "full"
batteries = []
version = "1.2.0"

[dependencies]
keldstone = { version = "1.2.0", features = ["batteries"] }
# keldstone:battery-dependencies:start
# keldstone:battery-dependencies:end
keldstone-auth-session = { path = "../keldstone-auth-session" }
"#;

    #[test]
    fn preserves_existing_dependency_shape_and_merges_features() {
        let updated = update_manifest(MANIFEST, "full", &[Battery::Audit], None).unwrap();
        assert!(updated.contains("batteries = [\"audit\"]"), "{updated}");
        assert!(
            updated.contains("features = [\"audit\"]"),
            "audit feature missing: {updated}"
        );
        assert!(
            updated.contains("path = \"../keldstone-auth-session\""),
            "path dependency was replaced: {updated}"
        );
        assert!(updated.contains("keldstone-audit"), "{updated}");
        let again = update_manifest(&updated, "full", &[Battery::Audit], None).unwrap();
        assert_eq!(again, updated);
    }

    #[test]
    fn missing_markers_are_rejected() {
        let missing = MANIFEST.replace("# keldstone:managed", "# replaced");
        let error = update_manifest(&missing, "full", &[Battery::Audit], None).unwrap_err();
        assert!(error.contains("marker"), "{error}");
    }
}
