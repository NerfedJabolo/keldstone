//! Allowlisted sort and filter helpers for SQLx list queries.
//!
//! These helpers keep dynamic `ORDER BY` and `WHERE` fragments safe by
//! resolving every field through an application-owned allowlist. Field names
//! and operators are never interpolated from request input: only allowlisted
//! column names are written as SQL, while filter values are always bound.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sqlx::{Database as SqlxDatabase, QueryBuilder};

/// Query parameters for a simple allowlisted sort.
///
/// `sort` accepts comma-separated field names, optionally prefixed with `-` or
/// `+` to choose a direction for that field. `order` provides the default
/// direction (`asc` or `desc`) for fields without an explicit prefix.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema, keldstone::Input)]
#[serde(default)]
pub struct SortParams {
    /// Comma-separated sort fields, for example `-created_at,name`.
    #[input(query)]
    pub sort: Option<String>,
    /// Default direction for unprefixed fields: `asc` or `desc`.
    #[input(query)]
    pub order: Option<String>,
}

/// Direction for one allowlisted sort field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDirection {
    /// Ascending order.
    Asc,
    /// Descending order.
    Desc,
}

/// One query-visible sort field and its trusted SQL column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortField {
    /// Name accepted from the query string.
    pub name: &'static str,
    /// SQL column or trusted expression to emit.
    pub column: &'static str,
}

impl SortField {
    /// Create a sort field mapping.
    pub const fn new(name: &'static str, column: &'static str) -> Self {
        Self { name, column }
    }
}

/// An allowlist of sortable fields.
#[derive(Debug, Clone, Default)]
pub struct SortPolicy {
    fields: Vec<SortField>,
}

impl SortPolicy {
    /// Build a policy from static field mappings.
    pub fn new(fields: impl IntoIterator<Item = SortField>) -> Self {
        Self {
            fields: fields.into_iter().collect(),
        }
    }

    /// Add one allowed field.
    pub fn with_field(mut self, name: &'static str, column: &'static str) -> Self {
        self.fields.push(SortField::new(name, column));
        self
    }

    /// Parse the query parameters through this allowlist.
    pub fn parse(&self, params: &SortParams) -> Result<Sort, QueryError> {
        self.parse_raw(params.sort.as_deref(), params.order.as_deref())
    }

    /// Parse raw `sort` and `order` values through this allowlist.
    pub fn parse_raw(&self, sort: Option<&str>, order: Option<&str>) -> Result<Sort, QueryError> {
        let default_direction = match order.map(str::trim) {
            None | Some("") => SortDirection::Asc,
            Some(value) if value.eq_ignore_ascii_case("asc") => SortDirection::Asc,
            Some(value) if value.eq_ignore_ascii_case("desc") => SortDirection::Desc,
            Some(_) => return Err(QueryError::new("sort order must be `asc` or `desc`")),
        };
        let Some(sort) = sort.map(str::trim).filter(|sort| !sort.is_empty()) else {
            return Ok(Sort::default());
        };
        if sort.len() > 512 {
            return Err(QueryError::new("sort query is too long"));
        }

        let mut clauses = Vec::new();
        for token in sort.split(',').take(9) {
            if clauses.len() == 8 {
                return Err(QueryError::new("too many sort fields"));
            }
            let token = token.trim();
            if token.is_empty() {
                return Err(QueryError::new("sort contains an empty field"));
            }
            let (direction, name) = match token.as_bytes()[0] {
                b'-' => (SortDirection::Desc, &token[1..]),
                b'+' => (SortDirection::Asc, &token[1..]),
                _ => (default_direction, token),
            };
            let Some(field) = self.fields.iter().find(|field| field.name == name) else {
                return Err(QueryError::new("sort field is not allowed"));
            };
            clauses.push(SortClause {
                column: field.column,
                direction,
            });
        }
        Ok(Sort { clauses })
    }
}

/// A parsed, allowlisted `ORDER BY` fragment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sort {
    clauses: Vec<SortClause>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SortClause {
    column: &'static str,
    direction: SortDirection,
}

impl Sort {
    /// Whether no ordering was requested.
    pub fn is_empty(&self) -> bool {
        self.clauses.is_empty()
    }

    /// Append `ORDER BY` to a query builder when ordering was requested.
    pub fn apply<DB: SqlxDatabase>(&self, builder: &mut QueryBuilder<DB>) {
        if self.clauses.is_empty() {
            return;
        }
        builder.push(" ORDER BY ");
        for (index, clause) in self.clauses.iter().enumerate() {
            if index > 0 {
                builder.push(", ");
            }
            builder.push(clause.column);
            builder.push(match clause.direction {
                SortDirection::Asc => " ASC",
                SortDirection::Desc => " DESC",
            });
        }
    }
}

/// Operators available to an allowlisted filter field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterOperator {
    /// Equality (`=`).
    Eq,
    /// Inequality (`<>`).
    NotEq,
    /// Greater than (`>`).
    Gt,
    /// Greater than or equal (`>=`).
    Gte,
    /// Less than (`<`).
    Lt,
    /// Less than or equal (`<=`).
    Lte,
}

impl FilterOperator {
    /// Stable query-key suffix, for example `gte` in `created_at[gte]`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Eq => "eq",
            Self::NotEq => "ne",
            Self::Gt => "gt",
            Self::Gte => "gte",
            Self::Lt => "lt",
            Self::Lte => "lte",
        }
    }

    const fn sql(self) -> &'static str {
        match self {
            Self::Eq => " = ",
            Self::NotEq => " <> ",
            Self::Gt => " > ",
            Self::Gte => " >= ",
            Self::Lt => " < ",
            Self::Lte => " <= ",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "eq" => Some(Self::Eq),
            "ne" => Some(Self::NotEq),
            "gt" => Some(Self::Gt),
            "gte" => Some(Self::Gte),
            "lt" => Some(Self::Lt),
            "lte" => Some(Self::Lte),
            _ => None,
        }
    }
}

/// One query-visible filter field, its trusted SQL column, and allowed operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilterField {
    /// Name accepted from the query string.
    pub name: &'static str,
    /// SQL column or trusted expression to emit.
    pub column: &'static str,
    /// Operators allowed for this field.
    pub operators: &'static [FilterOperator],
}

impl FilterField {
    /// Allow equality only for this field.
    pub const fn new(name: &'static str, column: &'static str) -> Self {
        Self {
            name,
            column,
            operators: &[FilterOperator::Eq],
        }
    }

    /// Allow an explicit operator set for this field.
    ///
    /// This is an associated constructor, not a builder method on
    /// [`FilterField::new`]: call it as
    /// `FilterField::with_operators(name, column, operators)`.
    pub const fn with_operators(
        name: &'static str,
        column: &'static str,
        operators: &'static [FilterOperator],
    ) -> Self {
        Self {
            name,
            column,
            operators,
        }
    }
}

/// An allowlist of filterable fields.
#[derive(Debug, Clone, Default)]
pub struct FilterPolicy {
    fields: Vec<FilterField>,
}

impl FilterPolicy {
    /// Build a policy from static field mappings.
    pub fn new(fields: impl IntoIterator<Item = FilterField>) -> Self {
        Self {
            fields: fields.into_iter().collect(),
        }
    }

    /// Add one allowed field.
    pub fn with_field(mut self, field: FilterField) -> Self {
        self.fields.push(field);
        self
    }

    /// Parse `field`/`field[operator]` query pairs through this allowlist.
    ///
    /// The query key selects the field and optional operator; for example
    /// `status=active` and `created_at[gte]=2026-01-01`. Values are retained
    /// as bound parameters, never interpolated.
    pub fn parse<'a>(
        &self,
        pairs: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Result<Filter, QueryError> {
        let mut clauses = Vec::new();
        for (key, value) in pairs {
            if clauses.len() == 16 {
                return Err(QueryError::new("too many filter fields"));
            }
            if value.len() > 4096 {
                return Err(QueryError::new("filter value is too long"));
            }
            let key = key.trim();
            let (name, operator) = parse_filter_key(key)?;
            let Some(field) = self.fields.iter().find(|field| field.name == name) else {
                return Err(QueryError::new("filter field is not allowed"));
            };
            if !field.operators.contains(&operator) {
                return Err(QueryError::new("filter operator is not allowed"));
            }
            clauses.push(FilterClause {
                column: field.column,
                operator,
                value: value.to_owned(),
            });
        }
        Ok(Filter { clauses })
    }
}

fn parse_filter_key(key: &str) -> Result<(&str, FilterOperator), QueryError> {
    if let Some(open) = key.find('[') {
        if !key.ends_with(']') || open == 0 || key[open + 1..key.len() - 1].contains('[') {
            return Err(QueryError::new("filter key is malformed"));
        }
        let operator = FilterOperator::parse(&key[open + 1..key.len() - 1])
            .ok_or_else(|| QueryError::new("filter operator is not allowed"))?;
        Ok((&key[..open], operator))
    } else if key.is_empty() || key.contains(['[', ']']) {
        Err(QueryError::new("filter key is malformed"))
    } else {
        Ok((key, FilterOperator::Eq))
    }
}

/// A parsed, allowlisted `WHERE` fragment with bound values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    clauses: Vec<FilterClause>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FilterClause {
    column: &'static str,
    operator: FilterOperator,
    value: String,
}

impl Filter {
    /// Whether no filters were requested.
    pub fn is_empty(&self) -> bool {
        self.clauses.is_empty()
    }

    /// Append `WHERE` plus all conditions to a query builder.
    ///
    /// Use this when the query has no existing `WHERE` clause. Use
    /// [`Filter::apply_and`] when a caller already wrote a base condition.
    pub fn apply<DB>(&self, builder: &mut QueryBuilder<DB>)
    where
        DB: SqlxDatabase,
        for<'q> String: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    {
        if self.clauses.is_empty() {
            return;
        }
        builder.push(" WHERE ");
        self.push_conditions(builder);
    }

    /// Append `AND` plus all conditions to a query that already has a `WHERE`.
    pub fn apply_and<DB>(&self, builder: &mut QueryBuilder<DB>)
    where
        DB: SqlxDatabase,
        for<'q> String: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    {
        if self.clauses.is_empty() {
            return;
        }
        builder.push(" AND ");
        self.push_conditions(builder);
    }

    fn push_conditions<DB>(&self, builder: &mut QueryBuilder<DB>)
    where
        DB: SqlxDatabase,
        for<'q> String: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    {
        for (index, clause) in self.clauses.iter().enumerate() {
            if index > 0 {
                builder.push(" AND ");
            }
            builder.push(clause.column);
            builder.push(clause.operator.sql());
            builder.push_bind(clause.value.clone());
        }
    }
}

/// A safe error from parsing an allowlisted sort or filter query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueryError {
    message: &'static str,
}

impl QueryError {
    const fn new(message: &'static str) -> Self {
        Self { message }
    }

    /// Static, safe error message suitable for a client response.
    pub const fn message(self) -> &'static str {
        self.message
    }
}

impl fmt::Display for QueryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message)
    }
}

impl std::error::Error for QueryError {}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::Sqlite;

    fn sort_policy() -> SortPolicy {
        SortPolicy::new([
            SortField::new("name", "name"),
            SortField::new("created_at", "created_at"),
        ])
    }

    fn filter_policy() -> FilterPolicy {
        FilterPolicy::new([
            FilterField::new("status", "status"),
            FilterField::with_operators(
                "created_at",
                "created_at",
                &[FilterOperator::Eq, FilterOperator::Gte, FilterOperator::Lte],
            ),
        ])
    }

    #[test]
    fn sort_parse_allows_only_known_fields_and_directions() {
        let policy = sort_policy();
        let params = SortParams {
            sort: Some("-created_at,name".to_owned()),
            order: None,
        };
        let sort = policy.parse(&params).unwrap();
        let mut builder = QueryBuilder::<Sqlite>::new("SELECT * FROM things");
        sort.apply(&mut builder);
        assert_eq!(
            builder.sql().as_str(),
            "SELECT * FROM things ORDER BY created_at DESC, name ASC"
        );

        assert_eq!(
            policy
                .parse(&SortParams {
                    sort: Some("name".to_owned()),
                    order: Some("desc".to_owned())
                })
                .unwrap()
                .clauses[0]
                .direction,
            SortDirection::Desc
        );
        assert!(
            policy
                .parse(&SortParams {
                    sort: Some("email".to_owned()),
                    order: None
                })
                .is_err()
        );
        assert!(
            policy
                .parse(&SortParams {
                    sort: Some("name".to_owned()),
                    order: Some("sideways".to_owned())
                })
                .is_err()
        );
    }

    #[test]
    fn filter_parse_and_apply_binds_values() {
        let policy = filter_policy();
        let filter = policy
            .parse([("status", "active"), ("created_at[gte]", "2026-01-01")])
            .unwrap();
        let mut builder = QueryBuilder::<Sqlite>::new("SELECT * FROM things WHERE tenant_id = ");
        builder.push_bind("tenant-1");
        filter.apply_and(&mut builder);
        assert_eq!(
            builder.sql().as_str(),
            "SELECT * FROM things WHERE tenant_id = ? AND status = ? AND created_at >= ?"
        );

        let mut builder = QueryBuilder::<Sqlite>::new("SELECT * FROM things");
        filter.apply(&mut builder);
        assert_eq!(
            builder.sql().as_str(),
            "SELECT * FROM things WHERE status = ? AND created_at >= ?"
        );
    }

    #[test]
    fn filter_parse_rejects_unknown_and_malformed_input() {
        let policy = filter_policy();
        assert!(policy.parse([("email", "a")]).is_err());
        assert!(policy.parse([("status[gte]", "a")]).is_err());
        assert!(policy.parse([("created_at[contains]", "a")]).is_err());
        assert!(policy.parse([("created_at[", "a")]).is_err());
        let too_long = "x".repeat(4097);
        assert!(policy.parse([("created_at", too_long.as_str())]).is_err());
    }
}
