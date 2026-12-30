#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MANIFEST_FIXTURE: &str = include_str!("../fixtures/manifest-v6.json");
pub const OPENAPI_FIXTURE: &str = include_str!("../fixtures/openapi-3.1.json");
pub const MIXED_MANIFEST_FIXTURE: &str = include_str!("../fixtures/mixed-manifest-v6.json");
pub const MIXED_OPENAPI_FIXTURE: &str = include_str!("../fixtures/mixed-openapi-3.1.json");
pub const RUNTIME_TEST: &str = include_str!("../fixtures/runtime_test.rs");
pub const PYTHON_RUNTIME_TEST: &str = include_str!("../fixtures/python_runtime_test.py");

static NEXT: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(prefix: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "keldstone-client-gen-{prefix}-{}-{stamp}-{sequence}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn join(&self, relative: &str) -> PathBuf {
        self.path.join(relative)
    }

    pub fn write(&self, relative: &str, contents: &str) {
        let path = self.path.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, contents).unwrap();
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub fn workspace_crate(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(name)
        .canonicalize()
        .unwrap_or_else(|error| panic!("cannot find workspace crate {name}: {error}"))
}

pub fn shared_cargo_target() -> PathBuf {
    let target = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("target")
        .join("client-gen-tests");
    fs::create_dir_all(&target).unwrap();
    target.canonicalize().unwrap()
}
