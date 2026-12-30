//! Source scanning, route-catalog normalization, and CLI AsyncAPI wiring.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use keldstone::{App, ResponseKind, RouteDescriptor, RouteKind};
use serde_json::Value;

/// A public struct found by the source scan.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct FoundRouter {
    /// Crate directory name.
    pub crate_name: String,
    /// Struct name.
    pub router: String,
    /// Source file, relative to the workspace root when possible.
    pub file: String,
}

/// A normalized schema-bearing route (raw routes are handled separately).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteLine {
    /// `typed` or `websocket`.
    pub kind: &'static str,
    /// Uppercase HTTP method.
    pub method: String,
    /// Route pattern.
    pub path: String,
    /// Declared operation id.
    pub operation_id: Option<String>,
    /// Declared success response kind, when a contract exists.
    pub response_kind: Option<&'static str>,
    /// Whether the route declares a streaming request body.
    pub request_streaming: bool,
    /// `ok`, `missing`, or the contract lowering error.
    pub contract: String,
}

impl RouteLine {
    /// Render the checked-in inventory line.
    pub fn render(&self) -> String {
        format!(
            "{} {} {} op={} response={} streaming={} contract={}",
            self.kind,
            self.method,
            self.path,
            self.operation_id.as_deref().unwrap_or("-"),
            self.response_kind.unwrap_or("-"),
            self.request_streaming,
            one_line(&self.contract)
        )
    }

    /// Whether this route is exported as an AsyncAPI channel.
    pub fn is_async(&self) -> bool {
        self.kind == "websocket"
            || self.request_streaming
            || matches!(self.response_kind, Some("sse" | "ndjson"))
    }
}

/// Find the workspace root from this crate's manifest directory.
pub fn workspace_root() -> Result<PathBuf, String> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .ok_or_else(|| "cannot derive the workspace root from CARGO_MANIFEST_DIR".to_owned())
}

/// Discover every public struct whose name ends in `Router`.
///
/// The scan covers every workspace member plus immediate children of `crates/`
/// and `benchmarks/`, so a newly added companion crate is noticed even if its
/// workspace membership is still being wired up.
pub fn discover_public_routers(root: &Path) -> Result<Vec<FoundRouter>, String> {
    let mut routes = BTreeMap::new();
    for crate_dir in candidate_crate_dirs(root)? {
        let src = crate_dir.join("src");
        if !src.is_dir() {
            continue;
        }
        let crate_name = crate_dir
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("<unknown>")
            .to_owned();
        let mut files = Vec::new();
        collect_rs_files(&src, &mut files)?;
        for file in files {
            let source = fs::read_to_string(&file)
                .map_err(|error| format!("cannot read {}: {error}", file.display()))?;
            for router in public_router_names(&source) {
                routes
                    .entry((crate_name.clone(), router))
                    .or_insert_with(|| file_display(root, &file));
            }
        }
    }
    Ok(routes
        .into_iter()
        .map(|((crate_name, router), file)| FoundRouter {
            crate_name,
            router,
            file,
        })
        .collect())
}

/// Extract public `*Router` struct names from one source file.
///
/// Comments, string literals, raw strings, and private/crate-visible structs
/// are ignored. `pub struct` split across lines is still recognized.
pub fn public_router_names(source: &str) -> Vec<String> {
    let tokens = tokenize(source);
    let mut names = Vec::new();
    let mut index = 0;
    while index + 2 < tokens.len() {
        if tokens[index] == Token::Ident("pub".to_owned())
            && tokens[index + 1] == Token::Ident("struct".to_owned())
            && let Token::Ident(name) = &tokens[index + 2]
            && name.ends_with("Router")
        {
            names.push(name.clone());
            index += 3;
            continue;
        }
        index += 1;
    }
    names
}

/// Normalize the non-raw routes of an app into sorted inventory lines.
pub fn schema_route_lines(app: &App<()>) -> Vec<RouteLine> {
    let catalog = app.route_catalog();
    let mut lines: Vec<RouteLine> = catalog
        .routes()
        .iter()
        .filter(|route| route.kind != RouteKind::Raw)
        .map(route_line)
        .collect();
    lines.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.method.cmp(&right.method))
            .then_with(|| left.kind.cmp(right.kind))
    });
    lines
}

/// Normalize one catalog route.
pub fn route_line(route: &RouteDescriptor) -> RouteLine {
    let contract = match (&route.contract_error, &route.contract) {
        (Some(error), _) => format!("error: {error}"),
        (None, Some(_)) => "ok".to_owned(),
        (None, None) => "missing".to_owned(),
    };
    RouteLine {
        kind: match route.kind {
            RouteKind::Typed => "typed",
            RouteKind::Raw => "raw",
            RouteKind::WebSocket => "websocket",
        },
        method: route.method.as_str().to_owned(),
        path: route.path.clone(),
        operation_id: route.operation_id.clone(),
        response_kind: route
            .contract
            .as_ref()
            .and_then(|contract| contract.response_kind)
            .map(response_kind_name),
        request_streaming: route.request_streaming,
        contract,
    }
}

fn response_kind_name(kind: ResponseKind) -> &'static str {
    match kind {
        ResponseKind::Json => "json",
        ResponseKind::Sse => "sse",
        ResponseKind::Ndjson => "ndjson",
        ResponseKind::Bytes => "bytes",
    }
}

/// `METHOD /path` keys for catalog routes matching a predicate.
pub fn route_keys(app: &App<()>, filter: impl Fn(&RouteDescriptor) -> bool) -> BTreeSet<String> {
    app.route_catalog()
        .routes()
        .iter()
        .filter(|route| filter(route))
        .map(|route| format!("{} {}", route.method, route.path))
        .collect()
}

/// Build the AsyncAPI document using the CLI's own exporter module.
pub fn asyncapi_document(app: &App<()>) -> Result<Value, String> {
    let catalog = app
        .route_catalog_json()
        .map_err(|error| format!("route catalog serialization failed: {error}"))?;
    let directory = keldstone_testkit::TempDir::new("contract-safety-asyncapi")
        .map_err(|error| format!("cannot create temporary directory: {error}"))?;
    let input = directory.path().join("route-catalog.json");
    let output = directory.path().join("asyncapi.json");
    fs::write(&input, catalog)
        .map_err(|error| format!("cannot write {}: {error}", input.display()))?;
    crate::cli_asyncapi::run(&[
        input.display().to_string(),
        "--out".to_owned(),
        output.display().to_string(),
    ])?;
    let bytes =
        fs::read(&output).map_err(|error| format!("cannot read {}: {error}", output.display()))?;
    serde_json::from_slice(&bytes).map_err(|error| format!("invalid AsyncAPI JSON: {error}"))
}

/// Count operations in an OpenAPI 3.1 document.
pub fn openapi_operation_count(document: &Value) -> usize {
    let paths = document
        .get("paths")
        .and_then(Value::as_object)
        .map(|paths| paths.values())
        .into_iter()
        .flatten();
    paths
        .filter_map(Value::as_object)
        .map(|path_item| {
            path_item
                .keys()
                .filter(|key| {
                    matches!(
                        key.as_str(),
                        "get" | "put" | "post" | "delete" | "patch" | "options" | "head"
                    )
                })
                .count()
        })
        .sum()
}

fn candidate_crate_dirs(root: &Path) -> Result<BTreeSet<PathBuf>, String> {
    let manifest_path = root.join("Cargo.toml");
    let manifest = fs::read_to_string(&manifest_path)
        .map_err(|error| format!("cannot read {}: {error}", manifest_path.display()))?;
    let mut directories = BTreeSet::new();

    let mut in_members = false;
    for raw_line in manifest.lines() {
        let line = raw_line.split('#').next().unwrap_or("");
        if in_members {
            push_quoted_strings(line, &mut directories, root);
            if line.contains(']') {
                in_members = false;
            }
            continue;
        }
        let Some(position) = line.find("members") else {
            continue;
        };
        let rest = line[position + "members".len()..].trim_start();
        let Some(after_equals) = rest.strip_prefix('=') else {
            continue;
        };
        in_members = true;
        push_quoted_strings(after_equals, &mut directories, root);
        if after_equals.contains(']') {
            in_members = false;
        }
    }

    for parent in ["crates", "benchmarks"] {
        let parent = root.join(parent);
        let Ok(entries) = fs::read_dir(&parent) else {
            continue;
        };
        for entry in entries {
            let entry =
                entry.map_err(|error| format!("cannot read {}: {error}", parent.display()))?;
            if entry.path().is_dir() {
                directories.insert(entry.path());
            }
        }
    }

    if directories.is_empty() {
        return Err("no workspace crate directories were discovered".to_owned());
    }
    Ok(directories)
}

fn push_quoted_strings(text: &str, directories: &mut BTreeSet<PathBuf>, root: &Path) {
    for (index, part) in text.split('"').enumerate() {
        if index % 2 == 1 && !part.is_empty() {
            directories.insert(root.join(part));
        }
    }
}

fn collect_rs_files(directory: &Path, files: &mut Vec<PathBuf>) -> Result<(), String> {
    let mut entries = fs::read_dir(directory)
        .map_err(|error| format!("cannot read {}: {error}", directory.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("cannot read {}: {error}", directory.display()))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|error| format!("cannot inspect {}: {error}", path.display()))?;
        if file_type.is_dir() {
            if path.file_name().and_then(|name| name.to_str()) == Some("target") {
                continue;
            }
            collect_rs_files(&path, files)?;
        } else if path.extension().and_then(|extension| extension.to_str()) == Some("rs") {
            files.push(path);
        }
    }
    Ok(())
}

fn file_display(root: &Path, file: &Path) -> String {
    file.strip_prefix(root)
        .unwrap_or(file)
        .display()
        .to_string()
}

fn one_line(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Ident(String),
    Punct(char),
}

fn tokenize(source: &str) -> Vec<Token> {
    let bytes = source.as_bytes();
    let length = bytes.len();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < length {
        let byte = bytes[index];
        if byte.is_ascii_whitespace() {
            index += 1;
            continue;
        }
        if byte == b'/' && index + 1 < length {
            match bytes[index + 1] {
                b'/' => {
                    index += 2;
                    while index < length && bytes[index] != b'\n' {
                        index += 1;
                    }
                    continue;
                }
                b'*' => {
                    index += 2;
                    let mut depth = 1_u32;
                    while index < length && depth > 0 {
                        if index + 1 < length && bytes[index] == b'/' && bytes[index + 1] == b'*' {
                            depth += 1;
                            index += 2;
                        } else if index + 1 < length
                            && bytes[index] == b'*'
                            && bytes[index + 1] == b'/'
                        {
                            depth -= 1;
                            index += 2;
                        } else {
                            index += 1;
                        }
                    }
                    continue;
                }
                _ => {}
            }
        }
        if let Some(next) = raw_string_end(bytes, index) {
            index = next;
            continue;
        }
        if byte == b'"' {
            index = skip_quoted(bytes, index + 1, b'"');
            continue;
        }
        if byte == b'\'' {
            index = skip_char_or_lifetime(bytes, index);
            continue;
        }
        if byte.is_ascii_alphabetic() || byte == b'_' {
            let start = index;
            index += 1;
            while index < length && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_') {
                index += 1;
            }
            tokens.push(Token::Ident(source[start..index].to_owned()));
            continue;
        }
        if byte.is_ascii() {
            tokens.push(Token::Punct(byte as char));
            index += 1;
        } else {
            index += source[index..]
                .chars()
                .next()
                .map(char::len_utf8)
                .unwrap_or(1);
        }
    }
    tokens
}

fn raw_string_end(bytes: &[u8], start: usize) -> Option<usize> {
    let length = bytes.len();
    let r_position = if bytes.get(start) == Some(&b'r') {
        start
    } else if matches!(bytes.get(start), Some(byte) if *byte == b'b' || *byte == b'c')
        && bytes.get(start + 1) == Some(&b'r')
    {
        start + 1
    } else {
        return None;
    };
    let mut index = r_position + 1;
    let mut hashes = 0;
    while index < length && bytes[index] == b'#' {
        hashes += 1;
        index += 1;
    }
    if bytes.get(index) != Some(&b'"') {
        return None;
    }
    index += 1;
    while index < length {
        if bytes[index] == b'"' {
            let mut closing = index + 1;
            let mut matched = 0;
            while matched < hashes && bytes.get(closing) == Some(&b'#') {
                matched += 1;
                closing += 1;
            }
            if matched == hashes {
                return Some(closing);
            }
        }
        index += 1;
    }
    Some(length)
}

fn skip_quoted(bytes: &[u8], mut index: usize, quote: u8) -> usize {
    while index < bytes.len() {
        if bytes[index] == b'\\' {
            index = (index + 2).min(bytes.len());
            continue;
        }
        if bytes[index] == quote {
            return index + 1;
        }
        index += 1;
    }
    bytes.len()
}

fn skip_char_or_lifetime(bytes: &[u8], start: usize) -> usize {
    let length = bytes.len();
    let next = start + 1;
    if next < length && bytes[next] == b'\\' {
        let mut index = next + 1;
        while index < length {
            match bytes[index] {
                b'\\' => index = (index + 2).min(length),
                b'\'' => return index + 1,
                _ => index += 1,
            }
        }
        return length;
    }
    if next + 1 < length && bytes[next + 1] == b'\'' {
        return next + 2;
    }
    // A lifetime such as `'a`; no token inside can form `pub struct`.
    start + 1
}
