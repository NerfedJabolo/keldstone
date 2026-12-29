//! Migration reporting, startup readiness guards, verification, and explicit
//! rollback.
//!
//! [`migration_status`] and [`verify_migrations`] inspect SQLx's default
//! `_sqlx_migrations` table. `migration_status` creates that table when it is
//! missing so a fresh database can report its pending migrations.
//!
//! The startup guard APIs, [`migration_readiness`], [`verify_startup`], and
//! [`ensure_migrations_up_to_date`], are read-only. They never create the
//! migration table and never apply migrations. Use them at startup (or in a
//! readiness probe) to fail closed when migrations are pending, dirty, missing
//! from the source, checksum-mismatched, or declared twice. Applying migrations
//! remains an explicit application choice through [`crate::run_migrations`] or
//! deployment tooling.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::Path;

use keldstone::{IntoResponse, ProblemDetails, Response};
use sqlx::migrate::{AppliedMigration, Migrate, MigrateError, Migrator};
use sqlx::{Database as SqlxDatabase, Pool};

use crate::MigrationError;

/// Default migration table name used by `sqlx::migrate::Migrator`.
///
/// The crate's migration helpers use SQLx's default table. Applications that
/// customize SQLx's table name with
/// `Migrator::dangerous_set_table_name` must use SQLx's migrator directly;
/// these helpers inspect and roll back the default table only.
pub const MIGRATIONS_TABLE: &str = "_sqlx_migrations";

/// State of one migration source entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MigrationState {
    /// Applied and checksum-valid.
    Applied,
    /// Not yet applied.
    Pending,
    /// SQLx recorded a partially applied migration.
    Dirty,
    /// Previously applied but missing from the source directory.
    Missing,
    /// Applied but the source checksum changed.
    Mismatch,
}

/// One migration status row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationStatus {
    /// SQLx migration version.
    pub version: i64,
    /// Migration description.
    pub description: String,
    /// Current state.
    pub state: MigrationState,
    /// Whether a `.down.sql` migration exists for this version.
    pub down_available: bool,
    /// Checksum equality when the migration is applied.
    pub checksum_ok: Option<bool>,
}

/// Migration report for a directory and database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationReport {
    /// Ordered source/applied migrations.
    pub migrations: Vec<MigrationStatus>,
    /// Pending versions.
    pub pending: Vec<i64>,
    /// Dirty version, when SQLx detected one.
    pub dirty: Option<i64>,
    /// Whether checksums, missing versions, and dirty state are all clean.
    pub verified: bool,
}

impl MigrationReport {
    /// Whether all source migrations are applied.
    pub fn up_to_date(&self) -> bool {
        self.pending.is_empty() && self.verified
    }
}

/// Whether a database's migration state is safe to serve production traffic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MigrationReadiness {
    /// Every source migration is applied with a matching checksum.
    UpToDate,
    /// The migration source and the applied migration history are both empty.
    NoMigrations,
    /// One or more source migrations have not been applied yet.
    Pending,
    /// SQLx recorded a partially applied migration.
    Dirty,
    /// An applied migration is missing from the source directory.
    Missing,
    /// An applied migration's source checksum differs from the recorded checksum.
    Mismatch,
    /// Two or more source migrations declare the same version and direction.
    DuplicateVersions,
}

impl MigrationReadiness {
    /// Whether this state is safe to serve application traffic.
    ///
    /// [`Self::UpToDate`] and [`Self::NoMigrations`] are safe. Every other
    /// state fails closed.
    pub fn is_ready(self) -> bool {
        matches!(self, Self::UpToDate | Self::NoMigrations)
    }
}

impl fmt::Display for MigrationReadiness {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::UpToDate => "up to date",
            Self::NoMigrations => "no migrations",
            Self::Pending => "pending migrations",
            Self::Dirty => "dirty migration",
            Self::Missing => "missing migrations",
            Self::Mismatch => "checksum mismatch",
            Self::DuplicateVersions => "duplicate versions",
        })
    }
}

/// Summary counts for startup migration logs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MigrationCounts {
    /// Source migrations recorded as applied with matching checksums.
    pub applied: usize,
    /// Source migrations that have not been applied.
    pub pending: usize,
    /// Migrations SQLx recorded as partially applied. SQLx's dirty check
    /// reports the first such version only.
    pub dirty: usize,
    /// Applied migrations missing from the source directory.
    pub missing: usize,
    /// Applied migrations whose source checksum changed.
    pub mismatch: usize,
    /// Versions declared more than once with the same direction.
    pub duplicate_versions: usize,
}

/// Read-only migration readiness snapshot for startup checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationStartupReport {
    /// Per-migration status using the same state semantics as [`MigrationReport`].
    pub report: MigrationReport,
    /// Whether SQLx's migration table currently exists.
    ///
    /// Inspection does not create the table. When it is absent, applied
    /// history is empty and source migrations are reported as pending.
    pub table_exists: bool,
    /// Overall readiness classification.
    pub readiness: MigrationReadiness,
    /// Summary counts suitable for logs.
    pub counts: MigrationCounts,
    /// Versions with duplicate source definitions, sorted ascending.
    pub duplicate_versions: Vec<i64>,
}

impl MigrationStartupReport {
    /// Whether the database is safe to serve traffic.
    pub fn is_ready(&self) -> bool {
        self.readiness.is_ready()
    }

    fn version_list(&self, state: MigrationState, include_description: bool) -> String {
        self.report
            .migrations
            .iter()
            .filter(|status| status.state == state)
            .map(|status| {
                if include_description && !status.description.is_empty() {
                    format!("{} ({})", status.version, status.description)
                } else {
                    status.version.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    }
}

impl fmt::Display for MigrationStartupReport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} (applied={}, pending={}, dirty={}, missing={}, mismatch={}, duplicate_versions={})",
            self.readiness,
            self.counts.applied,
            self.counts.pending,
            self.counts.dirty,
            self.counts.missing,
            self.counts.mismatch,
            self.counts.duplicate_versions,
        )?;
        let pending = self.version_list(MigrationState::Pending, true);
        if !pending.is_empty() {
            write!(formatter, "; pending versions: {pending}")?;
        }
        if let Some(version) = self.report.dirty {
            write!(formatter, "; dirty version: {version}")?;
        }
        let missing = self.version_list(MigrationState::Missing, false);
        if !missing.is_empty() {
            write!(formatter, "; missing applied versions: {missing}")?;
        }
        let mismatch = self.version_list(MigrationState::Mismatch, true);
        if !mismatch.is_empty() {
            write!(formatter, "; modified applied versions: {mismatch}")?;
        }
        if !self.duplicate_versions.is_empty() {
            let duplicates = self
                .duplicate_versions
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            write!(formatter, "; duplicate versions: {duplicates}")?;
        }
        if !self.table_exists {
            write!(
                formatter,
                "; migration table `{MIGRATIONS_TABLE}` is not present"
            )?;
        }
        Ok(())
    }
}

/// A safe fail-closed startup migration error.
///
/// The display form contains only readiness counts, versions, and migration
/// descriptions. It never includes migration SQL bodies. This error is intended
/// for startup logs and readiness checks; HTTP rendering is a generic 503.
#[derive(Debug)]
pub enum MigrationStartupError {
    /// Migration inspection could not complete before a readiness decision.
    Check(MigrationError),
    /// The database is not ready. The report contains safe counts and details.
    NotReady(Box<MigrationStartupReport>),
}

impl MigrationStartupError {
    /// Readiness state when the check reached a decision.
    pub fn readiness(&self) -> Option<MigrationReadiness> {
        match self {
            Self::Check(_) => None,
            Self::NotReady(report) => Some(report.readiness),
        }
    }

    /// Readiness report when the check reached a decision.
    pub fn report(&self) -> Option<&MigrationStartupReport> {
        match self {
            Self::Check(_) => None,
            Self::NotReady(report) => Some(report.as_ref()),
        }
    }
}

impl From<MigrationError> for MigrationStartupError {
    fn from(error: MigrationError) -> Self {
        Self::Check(error)
    }
}

impl fmt::Display for MigrationStartupError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Check(error) => {
                write!(formatter, "could not inspect database migrations: {error}")
            }
            Self::NotReady(report) => {
                write!(formatter, "database migrations are not ready: {report}")
            }
        }
    }
}

impl std::error::Error for MigrationStartupError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Check(error) => Some(error),
            Self::NotReady(_) => None,
        }
    }
}

impl IntoResponse for MigrationStartupError {
    fn into_response(self) -> Response {
        ProblemDetails::new(http::StatusCode::SERVICE_UNAVAILABLE, "Service Unavailable")
            .with_detail("database migrations are not ready")
            .into_response()
    }
}

/// Inspect applied/pending migrations without applying them.
///
/// This follows SQLx's status convention and ensures the migration table
/// exists, so it may create `_sqlx_migrations` on a fresh database. Use
/// [`migration_readiness`] or [`verify_startup`] when startup inspection must
/// not mutate the schema.
pub async fn migration_status<DB>(
    pool: &Pool<DB>,
    directory: impl AsRef<Path>,
) -> Result<MigrationReport, MigrationError>
where
    DB: SqlxDatabase,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    <DB as SqlxDatabase>::Connection: Migrate,
{
    let migrator = Migrator::new(directory.as_ref())
        .await
        .map_err(MigrationError)?;
    let mut connection = pool
        .acquire()
        .await
        .map_err(|error| MigrationError(MigrateError::Execute(error)))?;
    let connection = &mut *connection;
    connection
        .ensure_migrations_table(MIGRATIONS_TABLE)
        .await
        .map_err(MigrationError)?;
    let dirty = connection
        .dirty_version(MIGRATIONS_TABLE)
        .await
        .map_err(MigrationError)?;
    let applied = connection
        .list_applied_migrations(MIGRATIONS_TABLE)
        .await
        .map_err(MigrationError)?;
    Ok(build_report(&migrator, &applied, dirty))
}

/// Verify migration checksums and missing/dirty state without applying changes.
///
/// Like [`migration_status`], this may create `_sqlx_migrations` on a fresh
/// database and does not reject pending migrations. Use [`verify_startup`] for
/// a read-only, fail-closed startup check.
pub async fn verify_migrations<DB>(
    pool: &Pool<DB>,
    directory: impl AsRef<Path>,
) -> Result<MigrationReport, MigrationError>
where
    DB: SqlxDatabase,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    <DB as SqlxDatabase>::Connection: Migrate,
{
    let report = migration_status(pool, directory).await?;
    if let Some(version) = report.dirty {
        return Err(MigrationError(MigrateError::Dirty(version)));
    }
    if let Some(status) = report
        .migrations
        .iter()
        .find(|status| status.state == MigrationState::Missing)
    {
        return Err(MigrationError(MigrateError::VersionMissing(status.version)));
    }
    if let Some(status) = report
        .migrations
        .iter()
        .find(|status| status.state == MigrationState::Mismatch)
    {
        return Err(MigrationError(MigrateError::VersionMismatch(
            status.version,
        )));
    }
    Ok(report)
}

/// Inspect migration readiness without creating tables or applying migrations.
///
/// Unlike [`migration_status`], this helper is strictly read-only: it checks
/// whether SQLx's default `_sqlx_migrations` table exists before reading it.
/// The returned [`MigrationStartupReport`] classifies the database as ready
/// ([`MigrationReadiness::UpToDate`] or [`MigrationReadiness::NoMigrations`]) or
/// not ready (pending, dirty, missing, checksum-mismatched, or duplicate
/// versions). The default migration table is application-owned; this function
/// never creates it.
///
/// Inspection is a point-in-time read. If another process is applying
/// migrations concurrently, the guard may fail closed with a pending or
/// inconsistent snapshot rather than wait.
pub async fn migration_readiness<DB>(
    pool: &Pool<DB>,
    directory: impl AsRef<Path>,
) -> Result<MigrationStartupReport, MigrationError>
where
    DB: SqlxDatabase,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    <DB as SqlxDatabase>::Connection: Migrate,
{
    let migrator = Migrator::new(directory.as_ref())
        .await
        .map_err(MigrationError)?;
    let mut connection = pool
        .acquire()
        .await
        .map_err(|error| MigrationError(MigrateError::Execute(error)))?;
    let connection = &mut *connection;
    let table_exists = migrations_table_exists(connection).await?;
    let (applied, dirty) = if table_exists {
        let dirty = connection
            .dirty_version(MIGRATIONS_TABLE)
            .await
            .map_err(MigrationError)?;
        let applied = connection
            .list_applied_migrations(MIGRATIONS_TABLE)
            .await
            .map_err(MigrationError)?;
        (applied, dirty)
    } else {
        (Vec::new(), None)
    };
    let report = build_report(&migrator, &applied, dirty);
    Ok(build_startup_report(&migrator, report, table_exists))
}

/// Fail closed unless migrations are clean and fully applied.
///
/// This is the startup convenience wrapper around [`migration_readiness`]. It
/// never applies migrations and never creates the migration table. It returns
/// the safe [`MigrationStartupReport`] when the database is ready and a
/// [`MigrationStartupError::NotReady`] error otherwise. The error carries the
/// readiness classification, counts, and version/description details for logs
/// without migration SQL bodies.
///
/// A missing migration table with pending source migrations is reported as
/// [`MigrationReadiness::Pending`]. An empty source with no applied history is
/// the safe [`MigrationReadiness::NoMigrations`] state. An empty source with
/// applied history is rejected as [`MigrationReadiness::Missing`].
pub async fn verify_startup<DB>(
    pool: &Pool<DB>,
    directory: impl AsRef<Path>,
) -> Result<MigrationStartupReport, MigrationStartupError>
where
    DB: SqlxDatabase,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    <DB as SqlxDatabase>::Connection: Migrate,
{
    let report = migration_readiness(pool, directory)
        .await
        .map_err(MigrationStartupError::Check)?;
    if report.is_ready() {
        Ok(report)
    } else {
        Err(MigrationStartupError::NotReady(Box::new(report)))
    }
}

/// Fail closed unless migrations are clean and fully applied.
///
/// This is an alias for [`verify_startup`] with an explicit "ensure" name for
/// startup call sites. Despite the name, it does **not** apply migrations and
/// does not create SQLx's migration table; it only verifies readiness. To apply
/// migrations explicitly, call [`crate::run_migrations`] (for example from a
/// deploy job or an opt-in startup path) and then verify with this function.
pub async fn ensure_migrations_up_to_date<DB>(
    pool: &Pool<DB>,
    directory: impl AsRef<Path>,
) -> Result<MigrationStartupReport, MigrationStartupError>
where
    DB: SqlxDatabase,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    <DB as SqlxDatabase>::Connection: Migrate,
{
    verify_startup(pool, directory).await
}

/// Roll back reversible migrations above `target_version`.
///
/// Refuses to run when an applied migration has no `.down.sql` file or when a
/// dirty migration is present. Callers should require explicit confirmation.
pub async fn rollback_migrations<DB>(
    pool: &Pool<DB>,
    directory: impl AsRef<Path>,
    target_version: i64,
) -> Result<MigrationReport, MigrationError>
where
    DB: SqlxDatabase,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
    <DB as SqlxDatabase>::Connection: Migrate,
{
    let report = verify_migrations(pool, &directory).await?;
    if let Some(status) = report.migrations.iter().find(|status| {
        status.state == MigrationState::Applied
            && status.version > target_version
            && !status.down_available
    }) {
        return Err(MigrationError(MigrateError::VersionNotPresent(
            status.version,
        )));
    }
    let migrator = Migrator::new(directory.as_ref())
        .await
        .map_err(MigrationError)?;
    migrator
        .undo(pool, target_version)
        .await
        .map_err(MigrationError)?;
    migration_status(pool, directory).await
}

async fn migrations_table_exists<DB>(
    connection: &mut <DB as SqlxDatabase>::Connection,
) -> Result<bool, MigrationError>
where
    DB: SqlxDatabase,
    for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
    <DB as SqlxDatabase>::Arguments: sqlx::IntoArguments<DB>,
{
    let sql = match DB::NAME {
        "SQLite" => format!(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = '{MIGRATIONS_TABLE}' \
             LIMIT 1"
        ),
        "PostgreSQL" => format!(
            "SELECT 1 FROM information_schema.tables WHERE table_schema = current_schema() \
             AND table_type = 'BASE TABLE' AND table_name = '{MIGRATIONS_TABLE}' LIMIT 1"
        ),
        "MySQL" => format!(
            "SELECT 1 FROM information_schema.tables WHERE table_schema = DATABASE() \
             AND table_type = 'BASE TABLE' AND table_name = '{MIGRATIONS_TABLE}' LIMIT 1"
        ),
        other => {
            return Err(MigrationError(MigrateError::Source(Box::new(
                std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    format!(
                        "migration inspection is not supported for SQLx database driver {other}; \
                         supported drivers are SQLite, PostgreSQL, and MySQL"
                    ),
                ),
            ))));
        }
    };
    let row = sqlx::query::<DB>(sqlx::AssertSqlSafe(sql))
        .fetch_optional(connection)
        .await
        .map_err(|error| MigrationError(MigrateError::Execute(error)))?;
    Ok(row.is_some())
}

fn build_report(
    migrator: &Migrator,
    applied: &[AppliedMigration],
    dirty: Option<i64>,
) -> MigrationReport {
    let applied: HashMap<i64, &[u8]> = applied
        .iter()
        .map(|migration| (migration.version, migration.checksum.as_ref()))
        .collect();
    let mut down = HashSet::new();
    let mut up = HashSet::new();
    for migration in migrator.iter() {
        if migration.migration_type.is_down_migration() {
            down.insert(migration.version);
        } else {
            up.insert(migration.version);
        }
    }
    let mut statuses = Vec::new();
    let mut pending = Vec::new();
    for migration in migrator
        .iter()
        .filter(|migration| !migration.migration_type.is_down_migration())
    {
        let (state, checksum_ok) = match applied.get(&migration.version) {
            Some(checksum) => {
                let checksum_ok = *checksum == migration.checksum.as_ref();
                (
                    if checksum_ok {
                        MigrationState::Applied
                    } else {
                        MigrationState::Mismatch
                    },
                    Some(checksum_ok),
                )
            }
            None => {
                pending.push(migration.version);
                if dirty == Some(migration.version) {
                    (MigrationState::Dirty, None)
                } else {
                    (MigrationState::Pending, None)
                }
            }
        };
        statuses.push(MigrationStatus {
            version: migration.version,
            description: migration.description.to_string(),
            state,
            down_available: down.contains(&migration.version),
            checksum_ok,
        });
    }
    for version in applied.keys() {
        if up.contains(version) {
            continue;
        }
        statuses.push(MigrationStatus {
            version: *version,
            description: String::new(),
            state: MigrationState::Missing,
            down_available: false,
            checksum_ok: None,
        });
    }
    if let Some(version) = dirty
        && let Some(status) = statuses.iter_mut().find(|status| status.version == version)
    {
        status.state = MigrationState::Dirty;
    }
    statuses.sort_by_key(|status| status.version);
    let verified = dirty.is_none()
        && !statuses.iter().any(|status| {
            matches!(
                status.state,
                MigrationState::Dirty | MigrationState::Missing | MigrationState::Mismatch
            )
        });
    MigrationReport {
        migrations: statuses,
        pending,
        dirty,
        verified,
    }
}

fn duplicate_versions(migrator: &Migrator) -> Vec<i64> {
    let mut seen = HashSet::new();
    let mut duplicates = HashSet::new();
    for migration in migrator.iter() {
        let key = (
            migration.version,
            migration.migration_type.is_down_migration(),
        );
        if !seen.insert(key) {
            duplicates.insert(migration.version);
        }
    }
    let mut versions: Vec<i64> = duplicates.into_iter().collect();
    versions.sort_unstable();
    versions
}

fn build_startup_report(
    migrator: &Migrator,
    report: MigrationReport,
    table_exists: bool,
) -> MigrationStartupReport {
    let mut counts = MigrationCounts::default();
    for status in &report.migrations {
        match status.state {
            MigrationState::Applied => counts.applied += 1,
            MigrationState::Pending => counts.pending += 1,
            MigrationState::Dirty => counts.dirty += 1,
            MigrationState::Missing => counts.missing += 1,
            MigrationState::Mismatch => counts.mismatch += 1,
        }
    }
    let duplicate_versions = duplicate_versions(migrator);
    counts.duplicate_versions = duplicate_versions.len();
    let readiness = if !duplicate_versions.is_empty() {
        MigrationReadiness::DuplicateVersions
    } else if counts.dirty > 0 {
        MigrationReadiness::Dirty
    } else if counts.missing > 0 {
        MigrationReadiness::Missing
    } else if counts.mismatch > 0 {
        MigrationReadiness::Mismatch
    } else if counts.pending > 0 {
        MigrationReadiness::Pending
    } else if report.migrations.is_empty() {
        MigrationReadiness::NoMigrations
    } else {
        MigrationReadiness::UpToDate
    };
    MigrationStartupReport {
        report,
        table_exists,
        readiness,
        counts,
        duplicate_versions,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_migrations(name: &str) -> std::path::PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "keldstone-migrations-{name}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[tokio::test]
    async fn reports_applies_and_rolls_back_reversible_migrations() {
        let directory = temp_migrations("rollback");
        std::fs::write(
            directory.join("0001_create.up.sql"),
            "CREATE TABLE sample (id INTEGER PRIMARY KEY);",
        )
        .unwrap();
        std::fs::write(directory.join("0001_create.down.sql"), "DROP TABLE sample;").unwrap();
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let initial = migration_status(&pool, &directory).await.unwrap();
        assert_eq!(initial.pending, [1]);
        assert!(initial.migrations[0].down_available);
        crate::run_migrations(&pool, &directory).await.unwrap();
        let applied = verify_migrations(&pool, &directory).await.unwrap();
        assert!(applied.up_to_date());
        assert_eq!(applied.migrations[0].state, MigrationState::Applied);
        let rolled_back = rollback_migrations(&pool, &directory, 0).await.unwrap();
        assert_eq!(rolled_back.pending, [1]);
        let _ = std::fs::remove_dir_all(directory);
    }

    #[tokio::test]
    async fn verifies_checksum_changes() {
        let directory = temp_migrations("checksum");
        std::fs::write(
            directory.join("0001_create.sql"),
            "CREATE TABLE sample (id INTEGER PRIMARY KEY);",
        )
        .unwrap();
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        crate::run_migrations(&pool, &directory).await.unwrap();
        std::fs::write(
            directory.join("0001_create.sql"),
            "CREATE TABLE sample (id INTEGER PRIMARY KEY, name TEXT);",
        )
        .unwrap();
        assert!(verify_migrations(&pool, &directory).await.is_err());
        let _ = std::fs::remove_dir_all(directory);
    }
}
