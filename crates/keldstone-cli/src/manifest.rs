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

    let added = {
        let dependencies = document
            .get_mut("dependencies")
            .and_then(Item::as_table_mut)
            .ok_or_else(|| "Cargo.toml has no `[dependencies]` table".to_owned())?;
        let mut added = Vec::new();
        for spec in battery::dependency_specs(template, batteries) {
            if let Some(item) = dependencies.get_mut(spec.name) {
                merge_dependency_features(item, &spec)?;
            } else {
                added.push(spec);
            }
        }
        added
    };

    let preferred_eol = preferred_line_ending(manifest, DEPENDENCIES_END);
    let rendered = with_line_endings(&document.to_string(), preferred_eol);
    if added.is_empty() {
        return Ok(rendered);
    }
    let declared = render_dependencies(&added);
    add_dependencies_before_marker(&rendered, &declared, preferred_eol, &added)
}

fn merge_dependency_features(item: &mut Item, spec: &DependencySpec) -> Result<(), String> {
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

/// Render new dependency declarations with the same formatting `toml_edit`
/// would use if they were inserted into the manifest's dependency table.
fn render_dependencies(specs: &[DependencySpec]) -> Vec<String> {
    let mut document = DocumentMut::new();
    let mut dependencies = Table::new();
    for spec in specs {
        dependencies.insert(spec.name, new_dependency(spec));
    }
    document.insert("dependencies", Item::Table(dependencies));
    let text = document.to_string();
    text.lines().skip(1).map(str::to_owned).collect()
}

fn line_ending(line: &str) -> &str {
    if line.ends_with("\r\n") {
        "\r\n"
    } else if line.ends_with('\n') {
        "\n"
    } else {
        ""
    }
}

fn with_line_endings(text: &str, eol: &str) -> String {
    if eol == "\n" {
        return text.replace("\r\n", "\n");
    }
    text.replace("\r\n", "\n").replace('\n', eol)
}

fn table_header(line: &str) -> Option<(&str, bool)> {
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix("[[") {
        let end = rest.find("]]")?;
        return Some((rest[..end].trim(), true));
    }
    let rest = trimmed.strip_prefix('[')?;
    let end = rest.find(']')?;
    Some((rest[..end].trim(), false))
}

/// Pick the end marker line inside the direct `[dependencies]` table only.
fn marker_line_ending<'a>(manifest: &'a str, marker: &str) -> Option<&'a str> {
    let mut in_dependencies = false;
    for line in manifest.split_inclusive('\n') {
        if let Some((name, array)) = table_header(line) {
            in_dependencies = !array && name == "dependencies";
        } else if in_dependencies && line.trim() == marker {
            return Some(line_ending(line));
        }
    }
    None
}

fn preferred_line_ending(manifest: &str, marker: &str) -> &'static str {
    match marker_line_ending(manifest, marker) {
        Some("\r\n") => "\r\n",
        Some("\n") => "\n",
        _ if manifest.contains("\r\n") => "\r\n",
        _ => "\n",
    }
}

/// `toml_edit` has no insert-before-key API, and marker comments live in the
/// decoration of the first key after the region. Insert the rendered
/// declarations immediately before the end marker so newly added batteries
/// land inside the managed region without reordering existing dependencies.
fn add_dependencies_before_marker(
    manifest: &str,
    declared: &[String],
    fallback_eol: &str,
    specs: &[DependencySpec],
) -> Result<String, String> {
    let mut output = String::with_capacity(manifest.len() + declared.len() * 64);
    let mut in_dependencies = false;
    let mut inserted = false;
    for line in manifest.split_inclusive('\n') {
        if let Some((name, array)) = table_header(line) {
            in_dependencies = !array && name == "dependencies";
        } else if !inserted && in_dependencies && line.trim() == DEPENDENCIES_END {
            let eol = match line_ending(line) {
                "" => fallback_eol,
                ending => ending,
            };
            for declaration in declared {
                output.push_str(declaration);
                output.push_str(eol);
            }
            inserted = true;
        }
        output.push_str(line);
    }
    if !inserted {
        return Err(format!(
            "Cargo.toml marker `{DEPENDENCIES_END}` must stand on its own line inside `[dependencies]`; restore the generated manifest or regenerate the starter"
        ));
    }
    let document = output.parse::<DocumentMut>().map_err(|error| {
        format!("Cargo.toml is not valid TOML after adding dependencies: {error}")
    })?;
    let dependencies = document
        .get("dependencies")
        .and_then(Item::as_table)
        .ok_or_else(|| "Cargo.toml has no `[dependencies]` table".to_owned())?;
    for spec in specs {
        if !dependencies.contains_key(spec.name) {
            return Err(format!(
                "cannot place dependency `{}` inside the battery marker region: the marker must be inside `[dependencies]`",
                spec.name
            ));
        }
    }
    Ok(output)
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
version = "1.5.2"

[dependencies]
keldstone = { version = "1.5.2", features = ["batteries"] }
# keldstone:battery-dependencies:start
# keldstone:battery-dependencies:end
keldstone-auth-session = { path = "../keldstone-auth-session" }
"#;

    fn parse(manifest: &str) -> DocumentMut {
        manifest.parse::<DocumentMut>().unwrap()
    }

    fn dependency<'a>(document: &'a DocumentMut, name: &str) -> &'a Item {
        document
            .get("dependencies")
            .and_then(Item::as_table)
            .and_then(|dependencies| dependencies.get(name))
            .unwrap_or_else(|| panic!("missing dependency `{name}` in:\n{document}"))
    }

    fn features(item: &Item) -> Vec<String> {
        item.as_inline_table()
            .and_then(|table| table.get("features"))
            .and_then(Value::as_array)
            .map(|array| {
                array
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn dependencies_inside_markers(manifest: &str) -> Vec<String> {
        let document = parse(manifest);
        let dependencies = document
            .get("dependencies")
            .and_then(Item::as_table)
            .expect("dependencies table");
        let mut inside = false;
        let mut names = Vec::new();
        for (name, _) in dependencies.iter() {
            let (key, _) = dependencies
                .get_key_value(name)
                .expect("iterated dependency must exist");
            let prefix = key
                .leaf_decor()
                .prefix()
                .and_then(toml_edit::RawString::as_str)
                .unwrap_or_default();
            for line in prefix.lines() {
                match line.trim() {
                    DEPENDENCIES_START => inside = true,
                    DEPENDENCIES_END => inside = false,
                    _ => {}
                }
            }
            if inside {
                names.push(name.to_owned());
            }
        }
        names
    }

    #[test]
    fn preserves_existing_dependency_shape_and_merges_features() {
        let updated = update_manifest(MANIFEST, "full", &[Battery::Audit], None).unwrap();
        let document = parse(&updated);
        let metadata = document
            .get("package")
            .and_then(Item::as_table)
            .and_then(|package| package.get("metadata"))
            .and_then(Item::as_table)
            .and_then(|metadata| metadata.get("keldstone"))
            .and_then(Item::as_table)
            .unwrap();
        let batteries = metadata.get("batteries").and_then(Item::as_array).unwrap();
        assert_eq!(
            batteries
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>(),
            vec!["audit"]
        );
        let session = dependency(&document, "keldstone-auth-session");
        assert_eq!(
            session
                .as_inline_table()
                .and_then(|table| table.get("path"))
                .and_then(Value::as_str),
            Some("../keldstone-auth-session")
        );
        assert_eq!(features(session), vec!["audit"]);
        assert!(dependency(&document, "keldstone-audit").is_value());
        let again = update_manifest(&updated, "full", &[Battery::Audit], None).unwrap();
        assert_eq!(again, updated);
    }

    #[test]
    fn new_dependencies_are_added_inside_the_marker_region() {
        let updated = update_manifest(MANIFEST, "full", &[Battery::Audit], None).unwrap();
        let document = parse(&updated);
        let audit = dependency(&document, "keldstone-audit");
        assert_eq!(
            audit
                .as_inline_table()
                .and_then(|table| table.get("version"))
                .and_then(Value::as_str),
            Some("1.5.2")
        );
        assert_eq!(features(audit), vec!["sqlite"]);
        assert_eq!(
            dependencies_inside_markers(&updated),
            vec!["keldstone-audit"]
        );
        let session = dependency(&document, "keldstone-auth-session");
        assert_eq!(
            session
                .as_inline_table()
                .and_then(|table| table.get("path"))
                .and_then(Value::as_str),
            Some("../keldstone-auth-session")
        );
        assert_eq!(features(session), vec!["audit"]);
    }

    #[test]
    fn repeated_adds_keep_new_dependencies_in_the_region_without_duplicates() {
        let first = update_manifest(MANIFEST, "full", &[Battery::Audit], None).unwrap();
        let second = update_manifest(
            &first,
            "full",
            &[Battery::Audit, Battery::Panel, Battery::AuthSqlx],
            None,
        )
        .unwrap();
        let document = parse(&second);
        let dependencies = document
            .get("dependencies")
            .and_then(Item::as_table)
            .unwrap();
        for name in ["keldstone-audit", "keldstone-panel", "keldstone-auth-sqlx"] {
            assert_eq!(
                dependencies.iter().filter(|(key, _)| *key == name).count(),
                1,
                "{name} was duplicated:\n{second}"
            );
        }
        assert_eq!(
            dependencies_inside_markers(&second),
            vec!["keldstone-audit", "keldstone-panel", "keldstone-auth-sqlx"]
        );

        let again = update_manifest(
            &second,
            "full",
            &[Battery::Audit, Battery::Panel, Battery::AuthSqlx],
            None,
        )
        .unwrap();
        assert_eq!(again, second);
    }

    #[test]
    fn markers_at_the_end_of_dependencies_are_still_supported() {
        let manifest = r#"[package]
name = "demo"
version = "0.1.0"

# keldstone:managed
[package.metadata.keldstone]
template = "api"
batteries = []
version = "1.5.2"

[dependencies]
keldstone = { version = "1.5.2", features = ["batteries"] }
# keldstone:battery-dependencies:start
# keldstone:battery-dependencies:end

[dev-dependencies]
serde = "1"
"#;
        let updated = update_manifest(manifest, "api", &[Battery::Panel], None).unwrap();
        let document = parse(&updated);
        assert!(
            document
                .get("dependencies")
                .and_then(Item::as_table)
                .unwrap()
                .contains_key("keldstone-panel")
        );
        assert!(
            document
                .get("dev-dependencies")
                .and_then(Item::as_table)
                .unwrap()
                .contains_key("serde")
        );
        assert_eq!(
            dependencies_inside_markers(&updated),
            vec!["keldstone-panel"]
        );
        let dev_prefix = document
            .get("dev-dependencies")
            .and_then(Item::as_table)
            .unwrap()
            .decor()
            .prefix()
            .and_then(toml_edit::RawString::as_str)
            .unwrap_or_default();
        assert!(
            dev_prefix
                .lines()
                .any(|line| line.trim() == DEPENDENCIES_END),
            "end marker did not stay after the added dependency:\n{updated}"
        );
        let again = update_manifest(&updated, "api", &[Battery::Panel], None).unwrap();
        assert_eq!(again, updated);
    }

    #[test]
    fn marker_like_comments_outside_dependencies_are_ignored() {
        let manifest = r#"[package]
name = "demo"
version = "0.1.0"

# keldstone:managed
# keldstone:battery-dependencies:start
# keldstone:battery-dependencies:end
[package.metadata.keldstone]
template = "api"
batteries = []
version = "1.5.2"

[dependencies]
keldstone = { version = "1.5.2", features = ["batteries"] }
# keldstone:battery-dependencies:start
# keldstone:battery-dependencies:end
schemars = "1"
"#;
        let updated = update_manifest(manifest, "api", &[Battery::Panel], None).unwrap();
        let document = parse(&updated);
        let metadata = document
            .get("package")
            .and_then(Item::as_table)
            .and_then(|package| package.get("metadata"))
            .and_then(Item::as_table)
            .and_then(|metadata| metadata.get("keldstone"))
            .and_then(Item::as_table)
            .unwrap();
        assert!(
            metadata.get("keldstone-panel").is_none(),
            "dependency was inserted outside [dependencies]:\n{updated}"
        );
        assert!(
            document
                .get("dependencies")
                .and_then(Item::as_table)
                .unwrap()
                .contains_key("keldstone-panel")
        );
        assert_eq!(
            dependencies_inside_markers(&updated),
            vec!["keldstone-panel"]
        );
    }

    #[test]
    fn markers_outside_dependencies_are_not_used() {
        let manifest = r#"[package]
name = "demo"
version = "0.1.0"

# keldstone:managed
[package.metadata.keldstone]
template = "api"
batteries = []
version = "1.5.2"

[dependencies]
keldstone = { version = "1.5.2", features = ["batteries"] }

[dev-dependencies]
# keldstone:battery-dependencies:start
# keldstone:battery-dependencies:end
schemars = "1"
"#;
        let error = update_manifest(manifest, "api", &[Battery::Panel], None).unwrap_err();
        assert!(
            error.contains("must stand on its own line inside `[dependencies]`"),
            "{error}"
        );
    }

    #[test]
    fn crlf_marker_line_endings_are_preserved() {
        let manifest = MANIFEST.replace('\n', "\r\n");
        let updated = update_manifest(&manifest, "full", &[Battery::Audit], None).unwrap();
        assert!(
            !updated.replace("\r\n", "").contains('\n'),
            "inserted lines introduced mixed line endings:\n{updated}"
        );
        for prefix in [
            "# keldstone:battery-dependencies:start",
            "keldstone-audit =",
            "# keldstone:battery-dependencies:end",
        ] {
            let line = updated
                .split_inclusive('\n')
                .find(|line| line.starts_with(prefix))
                .unwrap_or_else(|| panic!("missing `{prefix}` in:\n{updated}"));
            assert!(
                line.ends_with("\r\n"),
                "{prefix} lost its CRLF ending: {line:?}"
            );
        }
        let document = parse(&updated);
        assert!(dependency(&document, "keldstone-audit").is_value());
        assert_eq!(
            dependencies_inside_markers(&updated),
            vec!["keldstone-audit"]
        );
    }

    #[test]
    fn missing_markers_are_rejected() {
        let missing = MANIFEST.replace("# keldstone:managed", "# replaced");
        let error = update_manifest(&missing, "full", &[Battery::Audit], None).unwrap_err();
        assert!(error.contains("marker"), "{error}");
    }
}
