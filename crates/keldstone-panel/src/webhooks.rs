//! Read-only webhook inspection and opt-in redelivery for the panel.

use std::time::{SystemTime, UNIX_EPOCH};

use keldstone::http::StatusCode;
use keldstone::{Extensions, RawRequest, Response};
use keldstone_webhooks::{
    DeliveryFilter, DeliveryId, DeliveryStatus, EndpointFilter, EndpointId, WebhookDelivery,
    WebhookEndpoint, WebhookError,
};

use crate::params;
use crate::{MAX_MUTATION_BODY_BYTES, PanelState, error_response, json_response};

const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 200;
const MAX_OFFSET: usize = 10_000;
const MAX_LIST: usize = 10_000;
const MAX_FILTER_BYTES: usize = 200;

impl PanelState {
    pub(crate) async fn webhooks_endpoints_response(&self, request: &RawRequest) -> Response {
        let Some(dispatcher) = &self.webhooks else {
            return not_configured();
        };
        let pairs = match params::parse_query(request) {
            Ok(pairs) => pairs,
            Err(_) => return invalid_query(),
        };
        let (limit, offset) = match page_bounds(&pairs) {
            Ok(bounds) => bounds,
            Err(response) => return response,
        };
        let owner = match bounded_filter(&pairs, "owner") {
            Ok(value) => value,
            Err(response) => return response,
        };
        let topic = match bounded_filter(&pairs, "topic") {
            Ok(value) => value,
            Err(response) => return response,
        };

        let mut filter = EndpointFilter::default().limit(fetch_limit(offset, limit));
        if let Some(owner) = owner {
            filter.owner_id = Some(owner.to_owned());
        }
        if let Some(topic) = topic {
            filter = filter.topic(topic);
        }
        let endpoints = match dispatcher.endpoints(filter).await {
            Ok(endpoints) => endpoints,
            Err(_) => {
                return error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "webhook_store_failed",
                    "could not list webhook endpoints",
                );
            }
        };
        let has_more = endpoints.len() > offset.saturating_add(limit);
        let page = endpoints
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|endpoint| endpoint_json(&endpoint))
            .collect::<Vec<_>>();
        json_response(
            StatusCode::OK,
            serde_json::json!({
                "enabled": true,
                "pagination": {
                    "limit": limit,
                    "offset": offset,
                    "hasMore": has_more,
                },
                "endpoints": page,
            })
            .to_string(),
            None,
        )
    }

    pub(crate) async fn webhooks_deliveries_response(&self, request: &RawRequest) -> Response {
        let Some(dispatcher) = &self.webhooks else {
            return not_configured();
        };
        let pairs = match params::parse_query(request) {
            Ok(pairs) => pairs,
            Err(_) => return invalid_query(),
        };
        let (limit, offset) = match page_bounds(&pairs) {
            Ok(bounds) => bounds,
            Err(response) => return response,
        };
        let endpoint = match bounded_filter(&pairs, "endpoint") {
            Ok(value) => value,
            Err(response) => return response,
        };
        let status = match params::non_empty(&pairs, "status") {
            None => None,
            Some("queued") => Some(DeliveryStatus::Queued),
            Some("failed") => Some(DeliveryStatus::Failed),
            Some("succeeded") => Some(DeliveryStatus::Succeeded),
            Some("dead_lettered") => Some(DeliveryStatus::DeadLettered),
            Some(_) => {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_status",
                    "status must be queued, failed, succeeded, or dead_lettered",
                );
            }
        };

        let mut filter = DeliveryFilter::default().limit(fetch_limit(offset, limit));
        if let Some(endpoint) = endpoint {
            filter = filter.endpoint(EndpointId::from(endpoint));
        }
        if let Some(status) = status {
            filter = filter.status(status);
        }
        let deliveries = match dispatcher.deliveries(filter).await {
            Ok(deliveries) => deliveries,
            Err(_) => {
                return error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "webhook_store_failed",
                    "could not list webhook deliveries",
                );
            }
        };
        let has_more = deliveries.len() > offset.saturating_add(limit);
        let page = deliveries
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|delivery| delivery_json(&delivery))
            .collect::<Vec<_>>();
        json_response(
            StatusCode::OK,
            serde_json::json!({
                "enabled": true,
                "pagination": {
                    "limit": limit,
                    "offset": offset,
                    "hasMore": has_more,
                },
                "deliveries": page,
            })
            .to_string(),
            None,
        )
    }

    pub(crate) async fn webhooks_redeliver_response(
        &self,
        request: &RawRequest,
        extensions: &Extensions,
    ) -> Response {
        if let Err(response) = self.mutation_gate(request, extensions) {
            return response;
        }
        let Some(dispatcher) = &self.webhooks else {
            return not_configured();
        };
        if request.body.len() > MAX_MUTATION_BODY_BYTES {
            return error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "mutation body is too large",
            );
        }
        let Some(id) = request.path_param("id") else {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                "webhook delivery not found",
            );
        };
        if id.is_empty() || id.len() > MAX_FILTER_BYTES {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_delivery_id",
                "webhook delivery id is invalid",
            );
        }
        let delivery_id = DeliveryId::from(id);
        match dispatcher.redeliver_delivery(&delivery_id).await {
            Ok(delivery) => json_response(
                StatusCode::OK,
                serde_json::json!({
                    "redelivered": true,
                    "originalDeliveryId": id,
                    "delivery": delivery_json(&delivery),
                })
                .to_string(),
                None,
            ),
            Err(error) => webhook_error_response(error),
        }
    }
}

fn not_configured() -> Response {
    error_response(
        StatusCode::NOT_FOUND,
        "not_configured",
        "webhook view is not configured",
    )
}

fn invalid_query() -> Response {
    error_response(
        StatusCode::BAD_REQUEST,
        "invalid_query",
        "query string is too large or has too many parameters",
    )
}

#[allow(clippy::result_large_err)]
fn page_bounds(pairs: &[(String, String)]) -> Result<(usize, usize), Response> {
    let limit = match params::non_empty(pairs, "limit") {
        None => DEFAULT_LIMIT,
        Some(value) => value
            .parse::<usize>()
            .map_err(|_| invalid_number("limit"))?,
    }
    .clamp(1, MAX_LIMIT);
    let offset = match params::non_empty(pairs, "offset") {
        None => 0,
        Some(value) => value
            .parse::<usize>()
            .map_err(|_| invalid_number("offset"))?,
    }
    .min(MAX_OFFSET);
    Ok((limit, offset))
}

fn invalid_number(name: &'static str) -> Response {
    error_response(
        StatusCode::BAD_REQUEST,
        "invalid_query",
        match name {
            "limit" => "limit must be a non-negative integer",
            _ => "offset must be a non-negative integer",
        },
    )
}

#[allow(clippy::result_large_err)]
fn bounded_filter<'a>(
    pairs: &'a [(String, String)],
    name: &str,
) -> Result<Option<&'a str>, Response> {
    match params::non_empty(pairs, name) {
        None => Ok(None),
        Some(value) if value.len() > MAX_FILTER_BYTES => Err(error_response(
            StatusCode::BAD_REQUEST,
            "invalid_filter",
            "filter value is too long",
        )),
        Some(value) => Ok(Some(value)),
    }
}

fn fetch_limit(offset: usize, limit: usize) -> usize {
    offset.saturating_add(limit).saturating_add(1).min(MAX_LIST)
}

fn endpoint_json(endpoint: &WebhookEndpoint) -> serde_json::Value {
    serde_json::json!({
        "id": endpoint.id.as_str(),
        "ownerId": endpoint.owner_id,
        "subscribedTopics": endpoint.subscribed_topics,
        "active": endpoint.active,
        "enabled": endpoint.is_enabled(),
        "secretKeyCount": endpoint.secret_keys.len(),
        "consecutiveFailures": endpoint.consecutive_failures,
        "disabledAt": endpoint.disabled_at.map(unix_seconds),
        "disabledReason": endpoint.disabled_reason,
        "createdAt": unix_seconds(endpoint.created_at),
        "updatedAt": unix_seconds(endpoint.updated_at),
    })
}

fn delivery_json(delivery: &WebhookDelivery) -> serde_json::Value {
    serde_json::json!({
        "id": delivery.id.as_str(),
        "endpointId": delivery.endpoint_id.as_str(),
        "eventId": delivery.event_id,
        "topic": delivery.topic,
        "status": delivery.status.as_str(),
        "attempts": delivery.attempts,
        "lastStatusCode": delivery.last_status_code,
        "lastError": delivery.last_error,
        "jobId": delivery.job_id.as_ref().map(ToString::to_string),
        "createdAt": unix_seconds(delivery.created_at),
        "updatedAt": unix_seconds(delivery.updated_at),
        "completedAt": delivery.completed_at.map(unix_seconds),
    })
}

fn unix_seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn webhook_error_response(error: WebhookError) -> Response {
    match error {
        WebhookError::NotFound => error_response(
            StatusCode::NOT_FOUND,
            "not_found",
            "webhook delivery not found",
        ),
        WebhookError::Conflict(message) if message.contains("disabled") => error_response(
            StatusCode::CONFLICT,
            "webhook_endpoint_disabled",
            "webhook endpoint is disabled",
        ),
        WebhookError::Conflict(_) => error_response(
            StatusCode::CONFLICT,
            "webhook_in_flight",
            "webhook delivery is still in flight",
        ),
        WebhookError::Invalid(message) if message.contains("dead-lettered") => error_response(
            StatusCode::BAD_REQUEST,
            "webhook_not_redeliverable",
            "only dead-lettered webhook deliveries can be redelivered",
        ),
        WebhookError::Invalid(_) => error_response(
            StatusCode::BAD_REQUEST,
            "webhook_endpoint_invalid",
            "webhook endpoint is not eligible for redelivery",
        ),
        WebhookError::PayloadTooLarge { .. } => error_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "webhook payload is too large",
        ),
        WebhookError::Store(_) | WebhookError::Jobs(_) | WebhookError::DeliveryFailed(_) => {
            error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "webhook_backend_failed",
                "webhook operation failed",
            )
        }
    }
}
