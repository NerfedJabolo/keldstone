//! Official SQLx integration helpers.
//!
//! The integration is intentionally small: it wraps an application-owned
//! [`sqlx::Pool`] in a cloneable [`Database`] value with pool access,
//! connection, transaction, and ping helpers, and maps SQLx errors to a safe
//! 500 Problem Details response. Database drivers and migrations remain owned
//! by the application.

use std::fmt;
use std::ops::Deref;

use rustify::{IntoResponse, ProblemDetails, Response};
use sqlx::{Database as SqlxDatabase, Pool, Transaction};

#[cfg(feature = "sessions")]
mod sessions;
#[cfg(feature = "sessions")]
pub use sessions::{CREATE_SESSIONS_TABLE_SQL, SESSIONS_TABLE, SqlxSessionStore};

/// A SQLx error mapped for Rustify handlers.
#[derive(Debug)]
pub struct DbError(sqlx::Error);

impl DbError {
    /// Borrow the underlying SQLx error.
    pub fn as_sqlx(&self) -> &sqlx::Error {
        &self.0
    }

    /// Consume the wrapper and return the SQLx error.
    pub fn into_sqlx(self) -> sqlx::Error {
        self.0
    }
}

impl fmt::Display for DbError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl std::error::Error for DbError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

impl From<sqlx::Error> for DbError {
    fn from(error: sqlx::Error) -> Self {
        Self(error)
    }
}

impl IntoResponse for DbError {
    fn into_response(self) -> Response {
        // Do not reflect database errors to clients; SQL details belong in
        // server-side logs controlled by the application.
        ProblemDetails::new(
            http::StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
        )
        .with_detail("database operation failed")
        .into_response()
    }
}

/// A cloneable wrapper around an application-owned SQLx pool.
pub struct Database<DB>
where
    DB: SqlxDatabase,
{
    pool: Pool<DB>,
}

impl<DB> fmt::Debug for Database<DB>
where
    DB: SqlxDatabase,
{
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Database")
            .field("pool", &"Pool(..)")
            .finish()
    }
}

impl<DB> Clone for Database<DB>
where
    DB: SqlxDatabase,
{
    fn clone(&self) -> Self {
        Self {
            pool: self.pool.clone(),
        }
    }
}

impl<DB> Database<DB>
where
    DB: SqlxDatabase,
{
    /// Wrap an existing SQLx pool.
    pub fn new(pool: Pool<DB>) -> Self {
        Self { pool }
    }

    /// Borrow the underlying pool.
    pub fn pool(&self) -> &Pool<DB> {
        &self.pool
    }

    /// Consume the wrapper and return the pool.
    pub fn into_pool(self) -> Pool<DB> {
        self.pool
    }

    /// Close the pool.
    pub async fn close(&self) {
        self.pool.close().await;
    }

    /// Begin a transaction.
    pub async fn begin(&self) -> Result<Transaction<'_, DB>, DbError> {
        self.pool.begin().await.map_err(DbError)
    }

    /// Run a simple connectivity check.
    pub async fn ping(&self) -> Result<(), DbError>
    where
        for<'c> &'c mut <DB as SqlxDatabase>::Connection: sqlx::Executor<'c, Database = DB>,
        for<'q> <DB as SqlxDatabase>::Arguments<'q>: sqlx::IntoArguments<'q, DB>,
    {
        sqlx::query("SELECT 1")
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(DbError)
    }
}

impl<DB> Deref for Database<DB>
where
    DB: SqlxDatabase,
{
    type Target = Pool<DB>;

    fn deref(&self) -> &Self::Target {
        &self.pool
    }
}

impl<DB> From<Pool<DB>> for Database<DB>
where
    DB: SqlxDatabase,
{
    fn from(pool: Pool<DB>) -> Self {
        Self::new(pool)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    #[tokio::test]
    async fn wrapper_pings_and_exposes_the_pool() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let database = Database::new(pool);
        database.ping().await.unwrap();
        let value: i64 = sqlx::query_scalar("SELECT 1")
            .fetch_one(database.pool())
            .await
            .unwrap();
        assert_eq!(value, 1);
        let cloned = database.clone();
        assert_eq!(cloned.pool().size(), 1);
    }

    #[test]
    fn errors_map_to_a_safe_problem_response() {
        let error = DbError::from(sqlx::Error::RowNotFound);
        let response = error.into_response();
        assert_eq!(response.status(), http::StatusCode::INTERNAL_SERVER_ERROR);
        let rustify::ResponseBody::Full(body) = response.into_body() else {
            panic!("expected full body");
        };
        let text = std::str::from_utf8(body.as_ref()).unwrap();
        assert!(text.contains("database operation failed"));
        assert!(!text.contains("RowNotFound"));
    }
}
