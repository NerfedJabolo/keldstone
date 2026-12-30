//! Read-only migration status reporting for the panel.

use keldstone::http::StatusCode;
use keldstone::{RawRequest, Response};
use keldstone_sqlx::MigrationState;

use crate::{PanelState, error_response, json_response};

impl PanelState {
    pub(crate) async fn migrations_response(&self, _request: &RawRequest) -> Response {
        let Some(provider) = &self.migration_provider else {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_configured",
                "migration view is not configured",
            );
        };
        match provider().await {
            Ok(report) => {
                let migrations = report
                    .migrations
                    .iter()
                    .map(|status| {
                        serde_json::json!({
                            "version": status.version,
                            "description": status.description,
                            "state": state_name(status.state),
                            "downAvailable": status.down_available,
                            "checksumOk": status.checksum_ok,
                        })
                    })
                    .collect::<Vec<_>>();
                json_response(
                    StatusCode::OK,
                    serde_json::json!({
                        "enabled": true,
                        "migrations": migrations,
                        "pending": report.pending,
                        "dirty": report.dirty,
                        "verified": report.verified,
                        "upToDate": report.up_to_date(),
                    })
                    .to_string(),
                    None,
                )
            }
            Err(_) => error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "migration_provider_failed",
                "could not read migration status",
            ),
        }
    }
}

fn state_name(state: MigrationState) -> &'static str {
    match state {
        MigrationState::Applied => "applied",
        MigrationState::Pending => "pending",
        MigrationState::Dirty => "dirty",
        MigrationState::Missing => "missing",
        MigrationState::Mismatch => "mismatch",
    }
}
