//! `keldstone add <battery>` for generated projects.
//!
//! The command reads the template and battery selection from
//! `[package.metadata.keldstone]`, updates `Cargo.toml` through `toml_edit`,
//! and refreshes only marked generated regions in source files.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::Path;

use crate::battery::{self, Battery};
use crate::{Template, render_template_file};

pub(crate) const USAGE: &str = "usage: keldstone add <battery>... [--dry-run]";

struct AddArgs {
    batteries: Vec<Battery>,
    dry_run: bool,
}

fn parse_args(args: &[String]) -> Result<AddArgs, String> {
    let mut batteries = Vec::new();
    let mut dry_run = false;
    let mut index = 0;
    while index < args.len() {
        let argument = args[index].as_str();
        match argument {
            "--dry-run" => dry_run = true,
            "-h" | "--help" => return Err(USAGE.to_owned()),
            option if option.starts_with('-') => {
                return Err(format!("unexpected `add` option `{option}`"));
            }
            value => {
                for name in value.split(',') {
                    let name = name.trim();
                    if name.is_empty() {
                        return Err(USAGE.to_owned());
                    }
                    batteries.push(Battery::parse(name)?);
                }
            }
        }
        index += 1;
    }
    if batteries.is_empty() {
        return Err(USAGE.to_owned());
    }
    batteries.sort_unstable();
    batteries.dedup();
    Ok(AddArgs { batteries, dry_run })
}

#[derive(Debug, Clone, Copy)]
struct Region {
    start: usize,
    end: usize,
}

fn marker_name(line: &str, suffix: &str) -> Option<String> {
    let trimmed = line.trim();
    let rest = trimmed.strip_prefix("// keldstone:")?;
    let name = rest.strip_suffix(suffix)?;
    if name.is_empty() || name.contains(':') {
        return None;
    }
    Some(name.to_owned())
}

fn regions(lines: &[&str]) -> Result<BTreeMap<String, Region>, String> {
    let mut found = BTreeMap::new();
    let mut open: Option<(String, usize)> = None;
    for (index, line) in lines.iter().enumerate() {
        if let Some(name) = marker_name(line, ":start") {
            if let Some((open_name, _)) = &open {
                return Err(format!(
                    "nested `// keldstone:{name}:start` marker inside `// keldstone:{open_name}:start`"
                ));
            }
            open = Some((name, index));
        } else if let Some(name) = marker_name(line, ":end") {
            let Some((open_name, start)) = open.take() else {
                return Err(format!(
                    "`// keldstone:{name}:end` marker has no matching start marker"
                ));
            };
            if open_name != name {
                return Err(format!(
                    "`// keldstone:{open_name}:end` marker does not match `// keldstone:{name}:end`"
                ));
            }
            found.insert(name, Region { start, end: index });
        }
    }
    if let Some((name, _)) = open {
        return Err(format!(
            "`// keldstone:{name}:start` marker has no matching end marker"
        ));
    }
    Ok(found)
}

fn has_regions(source: &str) -> bool {
    source
        .lines()
        .any(|line| marker_name(line, ":start").is_some())
}

fn replace_marker_regions(target: &str, canonical: &str, relative: &str) -> Result<String, String> {
    let canonical_lines: Vec<&str> = canonical.split('\n').collect();
    let canonical_regions = regions(&canonical_lines)
        .map_err(|error| format!("generated template `{relative}` has invalid markers: {error}"))?;
    if canonical_regions.is_empty() {
        return Ok(target.to_owned());
    }
    let target_lines: Vec<&str> = target.split('\n').collect();
    let target_regions = regions(&target_lines)
        .map_err(|error| format!("`{relative}` has invalid markers: {error}"))?;
    let mut splices = Vec::new();
    for (name, region) in &canonical_regions {
        let Some(target_region) = target_regions.get(name) else {
            return Err(format!(
                "`{relative}` is missing the generated marker region `// keldstone:{name}:start` ... `// keldstone:{name}:end`. `keldstone add` only edits marked generated regions and will not guess at user code. Restore the marker from the template or regenerate the project with `keldstone new`."
            ));
        };
        splices.push((
            target_region.start,
            target_region.end,
            canonical_lines[region.start + 1..region.end].to_vec(),
        ));
    }
    splices.sort_by_key(|(start, _, _)| *start);
    let mut output = Vec::new();
    let mut index = 0;
    let mut splice = 0;
    while index < target_lines.len() {
        if splice < splices.len() && index == splices[splice].0 {
            let (start, end, content) = &splices[splice];
            output.push(target_lines[*start]);
            output.extend(content.iter().copied());
            output.push(target_lines[*end]);
            index = *end + 1;
            splice += 1;
        } else {
            output.push(target_lines[index]);
            index += 1;
        }
    }
    Ok(output.join("\n"))
}

fn directory_is_missing_or_empty(path: &Path) -> bool {
    match fs::read_dir(path) {
        Ok(mut entries) => entries.next().is_none(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

fn read_file(path: &Path, relative: &str) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| {
        format!(
            "cannot read `{relative}`: {error}. `keldstone add` only updates complete generated projects; restore the file or regenerate with `keldstone new`."
        )
    })
}

pub(crate) fn run(args: &[String]) -> Result<(), String> {
    let args = parse_args(args)?;
    let root =
        env::current_dir().map_err(|error| format!("cannot resolve project directory: {error}"))?;
    let manifest_path = root.join("Cargo.toml");
    let manifest = fs::read_to_string(&manifest_path).map_err(|error| {
        format!(
            "cannot read {}: {error}. Run `keldstone add` from the root of a generated project.",
            manifest_path.display()
        )
    })?;
    let metadata = crate::manifest::read_metadata(&manifest)?;
    let template = Template::parse(&metadata.template).map_err(|error| {
        format!(
            "package metadata names an unknown template `{}`: {error}",
            metadata.template
        )
    })?;

    let mut combined = metadata.batteries.clone();
    combined.extend(args.batteries.iter().copied());
    let final_batteries = battery::expand(&combined);

    for battery in &args.batteries {
        if !battery::supports(template.name(), *battery) {
            return Err(format!(
                "battery `{}` is not supported by the `{}` template; supported batteries: {}",
                battery.as_str(),
                template.name(),
                battery::battery_list(&battery::supported_for(template.name()))
            ));
        }
    }
    for battery in &final_batteries {
        if !battery::supports(template.name(), *battery) {
            return Err(format!(
                "battery `{}` (required by this selection) is not supported by the `{}` template; supported batteries: {}",
                battery.as_str(),
                template.name(),
                battery::battery_list(&battery::supported_for(template.name()))
            ));
        }
    }

    let package = crate::manifest::package_name(&manifest)?;
    let crate_name = package.replace('-', "_");
    let updated_manifest =
        crate::manifest::update_manifest(&manifest, template.name(), &final_batteries, None)?;

    let mut changes: Vec<(std::path::PathBuf, String)> = Vec::new();
    if updated_manifest != manifest {
        changes.push((manifest_path.clone(), updated_manifest));
    }
    for (relative, source) in template.files() {
        if *relative == "Cargo.toml" {
            continue;
        }
        let canonical = render_template_file(
            relative,
            source,
            &package,
            &crate_name,
            template,
            &final_batteries,
        );
        if !has_regions(&canonical) {
            continue;
        }
        let path = root.join(relative);
        let current = read_file(&path, relative)?;
        let updated = replace_marker_regions(&current, &canonical, relative)?;
        if updated != current {
            changes.push((path, updated));
        }
    }
    if template == Template::Fullstack && battery::fullstack_uses_database(&final_batteries) {
        let database_binary = root.join("src/bin/db.rs");
        let relative = "src/bin/db.rs";
        let source = include_str!("../templates/shared/db.rs");
        let canonical = render_template_file(
            relative,
            source,
            &package,
            &crate_name,
            template,
            &final_batteries,
        );
        if database_binary.exists() {
            let current = read_file(&database_binary, relative)?;
            let updated = replace_marker_regions(&current, &canonical, relative)?;
            if updated != current {
                changes.push((database_binary, updated));
            }
        } else {
            changes.push((database_binary, canonical));
        }
        let migrations = root.join("migrations");
        let baseline = migrations.join("0001_init.sql");
        if !baseline.exists() && directory_is_missing_or_empty(&migrations) {
            let relative = "migrations/0001_init.sql";
            let source = include_str!("../templates/shared/0001_init.sql");
            changes.push((
                baseline,
                render_template_file(
                    relative,
                    source,
                    &package,
                    &crate_name,
                    template,
                    &final_batteries,
                ),
            ));
        }
    }

    let added: Vec<Battery> = final_batteries
        .iter()
        .filter(|battery| !metadata.batteries.contains(battery))
        .copied()
        .collect();
    let required: Vec<Battery> = added
        .iter()
        .filter(|battery| !args.batteries.contains(battery))
        .copied()
        .collect();

    if changes.is_empty() {
        if args.dry_run {
            println!("No changes: all requested batteries are already enabled.");
        } else {
            println!(
                "Battery{} already enabled; no files changed.",
                if args.batteries.len() == 1 {
                    ""
                } else {
                    "s are"
                }
            );
        }
        return Ok(());
    }

    if args.dry_run {
        if added.is_empty() {
            println!("Dry run: no battery list changes, but generated files are out of date.");
        } else {
            println!(
                "Dry run: would add {} (project batteries: {}).",
                battery::battery_list(&added),
                battery::battery_list(&final_batteries)
            );
        }
        if !required.is_empty() {
            println!(
                "Dry run: required batteries would also be added: {}.",
                battery::battery_list(&required)
            );
        }
        for (path, _) in &changes {
            let relative = path.strip_prefix(&root).unwrap_or(path);
            println!("Dry run: would update {}", relative.display());
        }
        print_schema_note(template.name(), &added);
        println!("Dry run: no files were changed.");
        return Ok(());
    }

    for (path, content) in &changes {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
        }
        fs::write(path, content)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    }

    if added.is_empty() {
        println!("Refreshed generated files for the current battery set.");
    } else {
        println!(
            "Added {} to the `{}` project.",
            battery::battery_list(&added),
            template.name()
        );
    }
    if !required.is_empty() {
        println!(
            "Required batteries added automatically: {}.",
            battery::battery_list(&required)
        );
    }
    println!("Batteries: {}.", battery::battery_list(&final_batteries));
    for (path, _) in &changes {
        let relative = path.strip_prefix(&root).unwrap_or(path);
        println!("Updated {}", relative.display());
    }
    print_schema_note(template.name(), &added);
    println!("Next: cargo check");
    Ok(())
}

fn print_schema_note(template: &str, added: &[Battery]) {
    let helpers = battery::schema_setup_helpers(template, added);
    if helpers.is_empty() {
        return;
    }
    println!(
        "Battery schema is created at startup by {}.",
        helpers.join(", ")
    );
    println!(
        "For production, move those tables into SQLx migrations (for example `keldstone generate migration <name>`) and run migrations explicitly instead of relying on startup setup."
    );
}
