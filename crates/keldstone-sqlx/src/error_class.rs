//! Safe, low-cardinality classification of SQLx errors.
//!
//! The class is derived only from the shape of a [`sqlx::Error`] and never
//! includes the error message, SQL text, bound values, or connection details.

use std::fmt;

/// Safe, low-cardinality class of a [`sqlx::Error`].
///
/// The class is intended for span fields, metrics labels, and log fields. It
/// deliberately omits database messages, SQLSTATE values, SQL text, bound
/// parameters, and connection strings, all of which can contain sensitive data.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SqlxErrorClass {
    /// The connection or pool configuration was invalid.
    Configuration,
    /// An argument passed to SQLx was invalid.
    InvalidArgument,
    /// The database returned an error; no message or SQLSTATE is included.
    Database,
    /// An I/O error occurred while communicating with the database.
    Io,
    /// TLS setup or negotiation failed.
    Tls,
    /// SQLx encountered an invalid or unexpected protocol response.
    Protocol,
    /// A query that expected at least one row returned none.
    RowNotFound,
    /// A database type was not found.
    TypeNotFound,
    /// A column was missing, out of bounds, or could not be decoded.
    Column,
    /// A bound value could not be encoded.
    Encode,
    /// A returned value could not be decoded.
    Decode,
    /// Acquiring a pooled connection timed out.
    PoolTimedOut,
    /// The pool was closed while a connection was being acquired.
    PoolClosed,
    /// A background worker crashed.
    WorkerCrashed,
    /// A migration failed.
    Migrate,
    /// Any other SQLx error.
    Other,
}

impl SqlxErrorClass {
    /// Classify a SQLx error without copying its message or SQL details.
    pub fn from_sqlx(error: &sqlx::Error) -> Self {
        match error {
            sqlx::Error::Configuration(_) => Self::Configuration,
            sqlx::Error::InvalidArgument(_) => Self::InvalidArgument,
            sqlx::Error::Database(_) => Self::Database,
            sqlx::Error::Io(_) => Self::Io,
            sqlx::Error::Tls(_) => Self::Tls,
            sqlx::Error::Protocol(_) => Self::Protocol,
            sqlx::Error::RowNotFound => Self::RowNotFound,
            sqlx::Error::TypeNotFound { .. } => Self::TypeNotFound,
            sqlx::Error::ColumnIndexOutOfBounds { .. }
            | sqlx::Error::ColumnNotFound(_)
            | sqlx::Error::ColumnDecode { .. } => Self::Column,
            sqlx::Error::Encode(_) => Self::Encode,
            sqlx::Error::Decode(_) => Self::Decode,
            sqlx::Error::PoolTimedOut => Self::PoolTimedOut,
            sqlx::Error::PoolClosed => Self::PoolClosed,
            sqlx::Error::WorkerCrashed => Self::WorkerCrashed,
            #[cfg(feature = "migrate")]
            sqlx::Error::Migrate(_) => Self::Migrate,
            _ => Self::Other,
        }
    }

    /// Stable, low-cardinality label for logs, metrics, and span fields.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Configuration => "configuration",
            Self::InvalidArgument => "invalid_argument",
            Self::Database => "database",
            Self::Io => "io",
            Self::Tls => "tls",
            Self::Protocol => "protocol",
            Self::RowNotFound => "row_not_found",
            Self::TypeNotFound => "type_not_found",
            Self::Column => "column",
            Self::Encode => "encode",
            Self::Decode => "decode",
            Self::PoolTimedOut => "pool_timed_out",
            Self::PoolClosed => "pool_closed",
            Self::WorkerCrashed => "worker_crashed",
            Self::Migrate => "migrate",
            Self::Other => "other",
        }
    }
}

impl fmt::Display for SqlxErrorClass {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_errors_without_copying_messages() {
        let cases = [
            (sqlx::Error::RowNotFound, SqlxErrorClass::RowNotFound),
            (sqlx::Error::PoolTimedOut, SqlxErrorClass::PoolTimedOut),
            (sqlx::Error::PoolClosed, SqlxErrorClass::PoolClosed),
            (sqlx::Error::WorkerCrashed, SqlxErrorClass::WorkerCrashed),
            (
                sqlx::Error::Protocol("sensitive protocol detail".to_owned()),
                SqlxErrorClass::Protocol,
            ),
            (
                sqlx::Error::InvalidArgument("sensitive argument detail".to_owned()),
                SqlxErrorClass::InvalidArgument,
            ),
        ];
        for (error, expected) in cases {
            let class = SqlxErrorClass::from_sqlx(&error);
            assert_eq!(class, expected);
            assert_eq!(class.as_str(), class.to_string());
            assert!(!format!("{class:?}").contains("sensitive"));
        }
    }
}
