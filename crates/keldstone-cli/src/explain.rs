use std::fs;

use serde_json::Value;

pub(crate) const USAGE: &str =
    "usage: keldstone explain <METHOD> <PATH> [--json] [--catalog <file>]";

pub(crate) fn run(args: &[String]) -> Result<(), String> {
    let mut method = None;
    let mut path = None;
    let mut json = false;
    let mut catalog_path = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--json" => json = true,
            "--catalog" => {
                index += 1;
                catalog_path = Some(
                    args.get(index)
                        .ok_or_else(|| "`--catalog` needs a value".to_owned())?
                        .clone(),
                );
            }
            "-h" | "--help" => return Err(USAGE.to_owned()),
            value if value.starts_with('-') => {
                return Err(format!("unexpected explain option `{value}`"));
            }
            value => {
                if method.is_none() {
                    method = Some(value.to_ascii_uppercase());
                } else if path.is_none() {
                    path = Some(value.to_owned());
                } else {
                    return Err(USAGE.to_owned());
                }
            }
        }
        index += 1;
    }
    let method = method.ok_or_else(|| USAGE.to_owned())?;
    let path = path.ok_or_else(|| USAGE.to_owned())?;
    let bytes = match catalog_path {
        Some(path) => fs::read(&path).map_err(|error| format!("cannot read {path}: {error}"))?,
        None => crate::load_default("--catalog")?,
    };
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|error| format!("invalid JSON: {error}"))?;
    let routes = value
        .get("routes")
        .and_then(Value::as_array)
        .ok_or_else(|| "input has no `routes` array; pass a route catalog".to_owned())?;
    let route = routes.iter().find(|route| {
        route.get("method").and_then(Value::as_str) == Some(method.as_str())
            && route.get("path").and_then(Value::as_str) == Some(path.as_str())
    });
    if let Some(route) = route {
        if json {
            println!(
                "{}",
                serde_json::to_string_pretty(route)
                    .map_err(|error| format!("cannot format route: {error}"))?
            );
            return Ok(());
        }
        print_route(route);
        return Ok(());
    }

    eprintln!("no route matches {method} {path}");
    let mut candidates = routes
        .iter()
        .filter(|route| {
            route.get("method").and_then(Value::as_str) == Some(method.as_str())
                || route.get("path").and_then(Value::as_str) == Some(path.as_str())
        })
        .take(12)
        .collect::<Vec<_>>();
    if candidates.is_empty() {
        candidates = routes.iter().take(12).collect();
    }
    if !candidates.is_empty() {
        eprintln!("Did you mean:");
        for route in candidates {
            let route_method = route.get("method").and_then(Value::as_str).unwrap_or("?");
            let route_path = route.get("path").and_then(Value::as_str).unwrap_or("?");
            eprintln!("  {route_method} {route_path}");
        }
    }
    Err(format!("route not found: {method} {path}"))
}

fn print_route(route: &Value) {
    let method = route.get("method").and_then(Value::as_str).unwrap_or("?");
    let path = route.get("path").and_then(Value::as_str).unwrap_or("?");
    println!("{method} {path}");
    if let Some(kind) = route.get("kind").and_then(Value::as_str) {
        println!("kind: {kind}");
    }
    for (field, label) in [
        ("name", "name"),
        ("operationId", "operation"),
        ("summary", "summary"),
        ("description", "description"),
    ] {
        if let Some(value) = route.get(field).and_then(Value::as_str) {
            println!("{label}: {value}");
        }
    }
    if let Some(tags) = route.get("tags").and_then(Value::as_array)
        && !tags.is_empty()
    {
        let tags = tags
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        println!("tags: {tags}");
    }
    if route.get("requestStreaming").and_then(Value::as_bool) == Some(true) {
        println!("request body: streaming");
    }
    if let Some(error) = route.get("contractError").and_then(Value::as_str) {
        println!("contract error: {error}");
    }
    if let Some(source) = route.get("source").and_then(Value::as_str) {
        println!("registered at: {source}");
    }
    if let Some(errors) = route.get("errors").and_then(Value::as_array) {
        for error in errors {
            let status = error.get("status").and_then(Value::as_u64).unwrap_or(0);
            let title = error.get("title").and_then(Value::as_str).unwrap_or("");
            let type_uri = error.get("type").and_then(Value::as_str).unwrap_or("");
            println!("error: {status} {title} [{type_uri}]");
        }
    }
    for (field, label) in [
        ("guards", "guards"),
        ("layers", "layers"),
        ("middleware", "middleware"),
    ] {
        if let Some(items) = route.get(field).and_then(Value::as_array)
            && !items.is_empty()
        {
            let items = items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            println!("{label}: {items}");
        }
    }
    if route.get("deprecated").and_then(Value::as_bool) == Some(true) {
        println!("deprecated: true");
    }
    if let Some(sunset) = route.get("sunset").and_then(Value::as_str) {
        println!("sunset: {sunset}");
    }
}
