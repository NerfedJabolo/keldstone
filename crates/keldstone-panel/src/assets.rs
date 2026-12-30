//! Embedded, allowlisted panel assets.

/// One immutable embedded browser asset.
pub(crate) struct Asset {
    pub content_type: &'static str,
    pub body: &'static str,
}

pub(crate) fn lookup(path: &str) -> Option<&'static Asset> {
    let assets: &[(&str, Asset)] = &[
        (
            "index.html",
            Asset {
                content_type: "text/html; charset=utf-8",
                body: include_str!("../assets/index.html"),
            },
        ),
        (
            "panel.css",
            Asset {
                content_type: "text/css; charset=utf-8",
                body: include_str!("../assets/panel.css"),
            },
        ),
        (
            "panel.js",
            Asset {
                content_type: "text/javascript; charset=utf-8",
                body: include_str!("../assets/panel.js"),
            },
        ),
        (
            "modules/catalog.js",
            Asset {
                content_type: "text/javascript; charset=utf-8",
                body: include_str!("../assets/modules/catalog.js"),
            },
        ),
        (
            "modules/request.js",
            Asset {
                content_type: "text/javascript; charset=utf-8",
                body: include_str!("../assets/modules/request.js"),
            },
        ),
        (
            "modules/schema.js",
            Asset {
                content_type: "text/javascript; charset=utf-8",
                body: include_str!("../assets/modules/schema.js"),
            },
        ),
        (
            "modules/snippets.js",
            Asset {
                content_type: "text/javascript; charset=utf-8",
                body: include_str!("../assets/modules/snippets.js"),
            },
        ),
        (
            "modules/streaming.js",
            Asset {
                content_type: "text/javascript; charset=utf-8",
                body: include_str!("../assets/modules/streaming.js"),
            },
        ),
        (
            "modules/history.js",
            Asset {
                content_type: "text/javascript; charset=utf-8",
                body: include_str!("../assets/modules/history.js"),
            },
        ),
        (
            "modules/saved.js",
            Asset {
                content_type: "text/javascript; charset=utf-8",
                body: include_str!("../assets/modules/saved.js"),
            },
        ),
        (
            "modules/environments.js",
            Asset {
                content_type: "text/javascript; charset=utf-8",
                body: include_str!("../assets/modules/environments.js"),
            },
        ),
        (
            "modules/observability.js",
            Asset {
                content_type: "text/javascript; charset=utf-8",
                body: include_str!("../assets/modules/observability.js"),
            },
        ),
        (
            "modules/workbench.js",
            Asset {
                content_type: "text/javascript; charset=utf-8",
                body: include_str!("../assets/modules/workbench.js"),
            },
        ),
        (
            "modules/webhooks.js",
            Asset {
                content_type: "text/javascript; charset=utf-8",
                body: include_str!("../assets/modules/webhooks.js"),
            },
        ),
        (
            "modules/audit.js",
            Asset {
                content_type: "text/javascript; charset=utf-8",
                body: include_str!("../assets/modules/audit.js"),
            },
        ),
        (
            "modules/flags.js",
            Asset {
                content_type: "text/javascript; charset=utf-8",
                body: include_str!("../assets/modules/flags.js"),
            },
        ),
        (
            "modules/migrations.js",
            Asset {
                content_type: "text/javascript; charset=utf-8",
                body: include_str!("../assets/modules/migrations.js"),
            },
        ),
    ];
    assets
        .iter()
        .find(|(name, _)| *name == path)
        .map(|(_, asset)| asset)
}
