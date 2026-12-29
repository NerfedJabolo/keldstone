//! Optional SeaORM adapter for Keldstone applications.

use std::fmt;

use keldstone::{IntoResponse, ProblemDetails, Response};
use sea_orm::{ConnectionTrait, Database, DatabaseConnection, DbErr, Statement};

/// Safe SeaORM error mapped for Keldstone handlers.
#[derive(Debug)]
pub struct SeaOrmError(DbErr);

impl SeaOrmError {
    /// Borrow the underlying SeaORM error.
    pub fn as_sea_orm(&self) -> &DbErr {
        &self.0
    }

    /// Consume the wrapper and return the SeaORM error.
    pub fn into_sea_orm(self) -> DbErr {
        self.0
    }
}

impl fmt::Display for SeaOrmError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl std::error::Error for SeaOrmError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

impl From<DbErr> for SeaOrmError {
    fn from(error: DbErr) -> Self {
        Self(error)
    }
}

impl IntoResponse for SeaOrmError {
    fn into_response(self) -> Response {
        ProblemDetails::new(
            http::StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
        )
        .with_detail("database operation failed")
        .into_response()
    }
}

/// Cloneable wrapper around a SeaORM connection.
#[derive(Clone)]
pub struct SeaOrmDatabase {
    connection: DatabaseConnection,
}

impl fmt::Debug for SeaOrmDatabase {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SeaOrmDatabase")
            .field("connection", &"DatabaseConnection(..)")
            .finish()
    }
}

impl SeaOrmDatabase {
    /// Wrap an existing SeaORM connection.
    pub fn new(connection: DatabaseConnection) -> Self {
        Self { connection }
    }

    /// Alias for [`SeaOrmDatabase::new`].
    pub fn from_connection(connection: DatabaseConnection) -> Self {
        Self::new(connection)
    }

    /// Connect using a SeaORM connection URL. The driver features must be
    /// enabled for the selected database.
    pub async fn connect(url: &str) -> Result<Self, SeaOrmError> {
        Database::connect(url)
            .await
            .map(Self::new)
            .map_err(SeaOrmError)
    }

    /// Borrow the SeaORM connection.
    pub fn connection(&self) -> &DatabaseConnection {
        &self.connection
    }

    /// Consume the wrapper and return the SeaORM connection.
    pub fn into_connection(self) -> DatabaseConnection {
        self.connection
    }

    /// Run a connectivity check.
    pub async fn ping(&self) -> Result<(), SeaOrmError> {
        self.connection
            .execute_raw(Statement::from_string(
                self.connection.get_database_backend(),
                "SELECT 1",
            ))
            .await
            .map(|_| ())
            .map_err(SeaOrmError)
    }

    /// Close the underlying connection.
    pub async fn close(self) -> Result<(), SeaOrmError> {
        self.connection.close().await.map_err(SeaOrmError)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn adapter_pings_sqlite() {
        let database = SeaOrmDatabase::connect("sqlite::memory:").await.unwrap();
        database.ping().await.unwrap();
        assert!(database.connection().get_database_backend() == sea_orm::DbBackend::Sqlite);
    }
}
