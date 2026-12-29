//! Test helpers for Keldstone applications.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use keldstone_stack::AppContext;

#[cfg(feature = "http")]
pub mod http;
#[cfg(feature = "http")]
pub use http::{MockResponse, MockUpstream, RecordedRequest};

static NEXT: AtomicU64 = AtomicU64::new(0);

/// A temporary directory removed on drop.
#[derive(Debug)]
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    /// Create an empty temporary directory.
    pub fn new(prefix: &str) -> Result<Self, String> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "keldstone-test-{prefix}-{}-{stamp}-{sequence}",
            std::process::id()
        ));
        fs::create_dir_all(&path)
            .map_err(|error| format!("cannot create {}: {error}", path.display()))?;
        Ok(Self { path })
    }

    /// Borrow the temporary directory path.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// A small test context with a temporary directory and replaceable services.
pub struct Testkit {
    directory: TempDir,
    context: AppContext<()>,
}

impl Testkit {
    /// Create a test context backed by an empty temporary directory.
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            directory: TempDir::new("kit")?,
            context: AppContext::new(()),
        })
    }

    /// Add or replace one typed service.
    pub fn with_service<T: Send + Sync + 'static>(self, service: T) -> Self {
        Self {
            directory: self.directory,
            context: self.context.with_service(service),
        }
    }

    /// Borrow the temporary directory.
    pub fn directory(&self) -> &Path {
        self.directory.path()
    }

    /// Borrow the application context.
    pub fn context(&self) -> &AppContext<()> {
        &self.context
    }

    /// Consume the kit and return the application context.
    pub fn into_context(self) -> AppContext<()> {
        self.context
    }

    /// Add a memory job client as a service.
    #[cfg(feature = "jobs")]
    pub fn with_memory_jobs(self) -> Self {
        self.with_service(keldstone_jobs::JobClient::memory())
    }

    /// Add a memory storage backend as a service.
    #[cfg(feature = "storage")]
    pub fn with_memory_storage(self) -> Self {
        self.with_service(keldstone_storage::Storage::memory())
    }

    /// Add a mailer backed by a capture transport.
    ///
    /// The transport is also stored as a [`CapturedMail`] service for
    /// assertions (`kit.context().service::<CapturedMail>()`).
    #[cfg(feature = "mail")]
    pub fn with_memory_mail(self) -> Self {
        let transport = keldstone_mail::MemoryTransport::new();
        let mailer = keldstone_mail::Mailer::new(transport.clone());
        self.with_service(mailer)
            .with_service(CapturedMail(transport))
    }

    /// Borrow messages captured by [`Self::with_memory_mail`].
    #[cfg(feature = "mail")]
    pub fn captured_mail(&self) -> Option<&keldstone_mail::MemoryTransport> {
        self.context.service::<CapturedMail>().map(|mail| &mail.0)
    }

    /// Create an in-memory SQLite database and store it as a service.
    #[cfg(feature = "sqlite")]
    pub async fn with_sqlite_memory(self) -> Result<Self, String> {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .map_err(|error| format!("cannot create test SQLite database: {error}"))?;
        Ok(self.with_service(keldstone_sqlx::Database::new(pool)))
    }

    /// Create an in-memory SQLite database, run migrations, and store it.
    #[cfg(feature = "sqlite")]
    pub async fn with_sqlite_migrations(
        self,
        directory: impl AsRef<std::path::Path>,
    ) -> Result<Self, String> {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .map_err(|error| format!("cannot create test SQLite database: {error}"))?;
        keldstone_sqlx::run_migrations(&pool, directory)
            .await
            .map_err(|error| format!("migration failed: {error}"))?;
        Ok(self.with_service(keldstone_sqlx::Database::new(pool)))
    }
}

/// Captured mail transport service for tests.
#[cfg(feature = "mail")]
#[derive(Clone)]
pub struct CapturedMail(pub keldstone_mail::MemoryTransport);

/// Common regular-expression filters for insta-style snapshot redaction.
///
/// These are data only so this crate does not force a snapshot library on
/// applications that use a different harness.
pub fn redactions() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}",
            "<UUID>",
        ),
        (
            "[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(?:\\.[0-9]+)?(?:Z|[+-][0-9]{2}:[0-9]{2})?",
            "<TIMESTAMP>",
        ),
        (
            "\\$2[aby]\\$[0-9]{2}\\$[./A-Za-z0-9]{53}",
            "<PASSWORD_HASH>",
        ),
        (
            "eyJ[A-Za-z0-9_-]+\\.[A-Za-z0-9_-]+\\.[A-Za-z0-9_-]+",
            "<JWT>",
        ),
        (r"(?m)(\bid\s*[:=]\s*)\d+", "$1<ID>"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn testkit_cleans_up_and_overrides_services() {
        let kit = Testkit::new().unwrap().with_service(42_u32);
        assert_eq!(kit.context().service::<u32>(), Some(&42));
        let path = kit.directory().to_path_buf();
        assert!(path.exists());
        drop(kit);
        assert!(!path.exists());
    }

    #[test]
    fn redactions_are_available_without_a_snapshot_dependency() {
        assert!(redactions().len() >= 4);
    }

    #[cfg(feature = "mail")]
    #[tokio::test]
    async fn capture_mail_uses_the_same_transport_as_the_mailer() {
        let kit = Testkit::new().unwrap().with_memory_mail();
        let mailer = kit
            .context()
            .service::<keldstone_mail::Mailer>()
            .expect("mailer service")
            .clone();
        let message = keldstone_mail::Message::new()
            .from("from@example.com")
            .to("to@example.com")
            .subject("test")
            .text("body");
        mailer.send_now(&message).await.unwrap();
        assert_eq!(kit.captured_mail().expect("capture").len(), 1);
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn sqlite_memory_is_registered_as_a_service() {
        let kit = Testkit::new().unwrap().with_sqlite_memory().await.unwrap();
        assert!(
            kit.context()
                .service::<keldstone_sqlx::Database<sqlx::Sqlite>>()
                .is_some()
        );
    }
}
