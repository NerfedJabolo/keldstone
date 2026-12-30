#![no_main]

use std::path::{Component, Path, PathBuf};

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Some(relative) = keldstone::fuzz::static_relative_path(data) {
        assert!(
            relative
                .components()
                .all(|component| matches!(component, Component::Normal(_))),
            "static path normalization emitted a non-normal component"
        );
        let root = Path::new("static-root");
        assert!(
            root.join(&relative).starts_with(root),
            "normalized static path escaped its root"
        );
    }

    let valid_key = keldstone_storage::fuzz::validate_key(data);
    let valid_prefix = keldstone_storage::fuzz::validate_prefix(data);
    if valid_key {
        let key = std::str::from_utf8(data).expect("a valid key must be UTF-8");
        let root = PathBuf::from("local-root");
        assert!(
            root.join(key).starts_with(&root),
            "validated storage key escaped its root"
        );
    }
    if valid_prefix {
        let prefix = std::str::from_utf8(data).expect("a valid prefix must be UTF-8");
        let root = PathBuf::from("local-root");
        assert!(
            root.join(prefix).starts_with(&root),
            "validated storage prefix escaped its root"
        );
    }
});
