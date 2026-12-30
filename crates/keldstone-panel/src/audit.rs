//! Bounded, read-only audit event browsing for the panel.

use std::str::FromStr;

use keldstone::http::StatusCode;
use keldstone::{RawRequest, Response};
use keldstone_audit::{
    AuditActorKind, AuditCursor, AuditEvent, AuditOrder, AuditOutcome, AuditQuery,
};

use crate::params;
use crate::{PanelState, error_response, json_response};

const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 200;

impl PanelState {
    pub(crate) async fn audit_response(&self, request: &RawRequest) -> Response {
        let Some(log) = &self.audit else {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_configured",
                "audit view is not configured",
            );
        };
        let pairs = match params::parse_query(request) {
            Ok(pairs) => pairs,
            Err(_) => {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_query",
                    "query string is too large or has too many parameters",
                );
            }
        };

        let limit = match params::non_empty(&pairs, "limit") {
            None => DEFAULT_LIMIT,
            Some(value) => match value.parse::<usize>() {
                Ok(value) => value.clamp(1, MAX_LIMIT),
                Err(_) => {
                    return error_response(
                        StatusCode::BAD_REQUEST,
                        "invalid_query",
                        "limit must be a non-negative integer",
                    );
                }
            },
        };
        let order = match params::non_empty(&pairs, "order") {
            None | Some("newest_first") => AuditOrder::NewestFirst,
            Some("oldest_first") => AuditOrder::OldestFirst,
            Some(_) => {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_order",
                    "order must be newest_first or oldest_first",
                );
            }
        };

        let mut query = AuditQuery::new().with_order(order).with_limit(limit);
        if let Some(value) = params::non_empty(&pairs, "actorKind") {
            match AuditActorKind::from_str(value) {
                Ok(kind) => query = query.with_actor_kind(kind),
                Err(_) => {
                    return error_response(
                        StatusCode::BAD_REQUEST,
                        "invalid_filter",
                        "actorKind is not a valid audit actor kind",
                    );
                }
            }
        }
        if let Some(value) = params::non_empty(&pairs, "outcome") {
            match AuditOutcome::from_str(value) {
                Ok(outcome) => query = query.with_outcome(outcome),
                Err(_) => {
                    return error_response(
                        StatusCode::BAD_REQUEST,
                        "invalid_filter",
                        "outcome is not a valid audit outcome",
                    );
                }
            }
        }
        for (name, maximum, apply) in [
            ("actorId", 128_usize, 0_u8),
            ("action", 128, 1),
            ("target", 255, 2),
            ("requestId", 128, 3),
        ] {
            let Some(value) = params::non_empty(&pairs, name) else {
                continue;
            };
            if value.len() > maximum {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_filter",
                    "audit filter value is too long",
                );
            }
            query = match apply {
                0 => query.with_actor_id(value),
                1 => query.with_action(value),
                2 => query.with_target(value),
                _ => query.with_request_id(value),
            };
        }
        let from = match timestamp_param(&pairs, "from") {
            Ok(value) => value,
            Err(response) => return response,
        };
        let to = match timestamp_param(&pairs, "to") {
            Ok(value) => value,
            Err(response) => return response,
        };
        if let (Some(from), Some(to)) = (from, to)
            && from > to
        {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_time_range",
                "from must not be later than to",
            );
        }
        if let Some(from) = from {
            query = query.with_from_timestamp(from);
        }
        if let Some(to) = to {
            query = query.with_to_timestamp(to);
        }
        match (
            params::non_empty(&pairs, "afterTimestamp"),
            params::non_empty(&pairs, "afterId"),
        ) {
            (None, None) => {}
            (Some(timestamp), Some(id)) => {
                let Ok(timestamp) = timestamp.parse::<u64>() else {
                    return error_response(
                        StatusCode::BAD_REQUEST,
                        "invalid_cursor",
                        "afterTimestamp must be a non-negative integer",
                    );
                };
                if id.is_empty() || id.len() > 128 {
                    return error_response(
                        StatusCode::BAD_REQUEST,
                        "invalid_cursor",
                        "afterId is invalid",
                    );
                }
                query = query.with_cursor(AuditCursor::new(timestamp, id, order));
            }
            _ => {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_cursor",
                    "afterTimestamp and afterId must be supplied together",
                );
            }
        }

        match log.query(query).await {
            Ok(page) => {
                let next_cursor = page.next_cursor.as_ref().map(|cursor| {
                    serde_json::json!({
                        "timestamp": cursor.timestamp(),
                        "id": cursor.id(),
                        "order": cursor.order().as_str(),
                    })
                });
                json_response(
                    StatusCode::OK,
                    serde_json::json!({
                        "enabled": true,
                        "events": page.events.iter().map(audit_event_json).collect::<Vec<_>>(),
                        "nextCursor": next_cursor,
                        "limit": limit,
                        "order": order.as_str(),
                    })
                    .to_string(),
                    None,
                )
            }
            Err(_) => error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "audit_query_failed",
                "could not query audit events",
            ),
        }
    }
}

#[allow(clippy::result_large_err)]
fn timestamp_param(
    pairs: &[(String, String)],
    name: &'static str,
) -> Result<Option<u64>, Response> {
    let Some(value) = params::non_empty(pairs, name) else {
        return Ok(None);
    };
    value.parse::<u64>().map(Some).map_err(|_| {
        error_response(
            StatusCode::BAD_REQUEST,
            "invalid_time_range",
            match name {
                "from" => "from must be a non-negative Unix timestamp",
                _ => "to must be a non-negative Unix timestamp",
            },
        )
    })
}

fn audit_event_json(event: &AuditEvent) -> serde_json::Value {
    serde_json::json!({
        "id": event.id,
        "timestamp": event.timestamp,
        "actor": {
            "kind": event.actor.kind().as_str(),
            "id": event.actor.id(),
        },
        "action": event.action,
        "target": event.target,
        "outcome": event.outcome.as_str(),
        "requestId": event.request_id,
        "metadata": event.metadata,
    })
}
