#![cfg(feature = "assets")]

use keldstone_templates::assets::{ViteDevTags, ViteManifest};

#[test]
fn resolves_entry_imports_styles_and_dev_tags() {
    let manifest = ViteManifest::from_json(
        r#"{
            "src/main.tsx": {
                "file": "assets/main-abc.js",
                "isEntry": true,
                "imports": ["_vendor.js"],
                "css": ["assets/main-abc.css"]
            },
            "_vendor.js": {
                "file": "assets/vendor-def.js",
                "css": ["assets/vendor-def.css"]
            }
        }"#,
    )
    .unwrap();
    let tags = manifest.resolve("src/main.tsx", "/static").unwrap();
    assert_eq!(tags.script.as_deref(), Some("/static/assets/main-abc.js"));
    assert_eq!(
        tags.styles,
        vec![
            "/static/assets/main-abc.css",
            "/static/assets/vendor-def.css"
        ]
    );
    assert_eq!(tags.preloads, vec!["/static/assets/vendor-def.js"]);
    assert!(tags.script_tags.contains("<script type=\"module\""));
    assert!(tags.style_tags.contains("rel=\"stylesheet\""));

    let dev = ViteDevTags::new("http://127.0.0.1:5173/", "src/main.tsx");
    assert!(dev.script_tags.contains("@vite/client"));
    assert!(
        dev.script_tags
            .contains("http://127.0.0.1:5173/src/main.tsx")
    );
}
