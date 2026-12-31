//! Delivery job definition, worker registration, and one-attempt execution.

use std::time::{SystemTime, UNIX_EPOCH};

use keldstone_http_client::{HttpClientError, RequestBuilder};
use keldstone_jobs::{Job, Worker};
use serde::{Deserialize, Serialize};

use crate::dispatcher::WebhookDispatcher;
use crate::error::{WebhookError, WebhookResult, safe_message};
use crate::model::{
    DeliveryId, DeliveryStatus, SecretKeyId, WebhookDelivery, WebhookEndpoint, WebhookSecret,
};
use crate::signing::{
    KEY_ID_HEADER, PREVIOUS_KEY_ID_HEADER, PREVIOUS_SIGNATURE_HEADER, SIGNATURE_HEADER,
    TIMESTAMP_HEADER, signature_header,
};

/// Stable job name used for queued webhook delivery attempts.
pub const WEBHOOK_DELIVERY_JOB_NAME: &str = "keldstone_webhook_delivery";

/// Jobs payload for one webhook delivery. It intentionally contains only the
/// delivery id, never the event payload or secret.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebhookDeliveryJob {
    /// Delivery record to attempt.
    pub delivery_id: DeliveryId,
}

impl Job for WebhookDeliveryJob {
    const NAME: &'static str = WEBHOOK_DELIVERY_JOB_NAME;
}

enum AttemptOutcome {
    Success {
        status_code: u16,
    },
    Failure {
        status_code: Option<u16>,
        error: String,
    },
}

#[derive(Serialize)]
struct DeliveryEnvelope<'a> {
    id: &'a str,
    topic: &'a str,
    created_at: u64,
    data: &'a serde_json::Value,
}

impl WebhookDispatcher {
    /// Register the delivery handler and webhook queue on an existing worker.
    ///
    /// The worker's queue list is replaced with the dispatcher's configured
    /// queue. Use [`WebhookDispatcher::worker`] to also create the worker from
    /// this dispatcher's [`keldstone_jobs::JobClient`].
    pub fn register_worker<S>(&self, worker: Worker<S>) -> Worker<S>
    where
        S: Send + Sync + 'static,
    {
        let dispatcher = self.clone();
        let queue = self.config.queue.clone();
        worker
            .queues([queue])
            .register::<WebhookDeliveryJob, _, _>(move |context, job| {
                let dispatcher = dispatcher.clone();
                let attempt = context.attempt();
                let max_attempts = context.max_attempts();
                async move {
                    dispatcher
                        .deliver_once(&job.delivery_id, attempt, max_attempts)
                        .await
                        .map_err(|error| -> keldstone_jobs::BoxError { Box::new(error) })
                }
            })
    }

    /// Create a worker sharing this dispatcher's job client and queue, with
    /// the webhook delivery handler already registered.
    pub fn worker<S>(&self, state: S) -> Worker<S>
    where
        S: Send + Sync + 'static,
    {
        self.register_worker(Worker::new(self.jobs.clone(), state))
    }

    pub(crate) async fn deliver_once(
        &self,
        id: &DeliveryId,
        attempt: u32,
        max_attempts: u32,
    ) -> WebhookResult<()> {
        let Some(mut delivery) = self.store.get_delivery(id).await? else {
            return Ok(());
        };
        if delivery.status.is_terminal() {
            return Ok(());
        }
        let Some(endpoint) = self.store.get_endpoint(&delivery.endpoint_id).await? else {
            self.dead_letter(
                &mut delivery,
                attempt,
                "webhook endpoint no longer exists",
                None,
            )
            .await?;
            return Ok(());
        };
        if !endpoint.is_enabled() {
            self.dead_letter(&mut delivery, attempt, "webhook endpoint is disabled", None)
                .await?;
            return Ok(());
        }
        // Creation and updates validate the URL, but a custom store or a row
        // written before the HTTPS policy existed must not be able to send a
        // plaintext request to a public destination. Re-check at send time
        // instead of consuming delivery attempts that would only repeat the
        // same policy failure.
        if let Err(error) = crate::dispatcher::validate_url(&endpoint.url, self.allow_insecure_http)
        {
            self.dead_letter(&mut delivery, attempt, &error.to_string(), None)
                .await?;
            return Ok(());
        }

        let outcome = self.attempt(&delivery, &endpoint).await?;
        match outcome {
            AttemptOutcome::Success { status_code } => {
                let now = self.clock.now();
                self.store
                    .record_endpoint_success(&endpoint.id, now)
                    .await?;
                delivery.attempts = delivery.attempts.max(attempt);
                delivery.status = DeliveryStatus::Succeeded;
                delivery.last_status_code = Some(status_code);
                delivery.last_error = None;
                delivery.updated_at = now;
                delivery.completed_at = Some(now);
                self.store.update_delivery(delivery).await?;
                Ok(())
            }
            AttemptOutcome::Failure { status_code, error } => {
                let now = self.clock.now();
                let error = safe_message(error);
                let failure = self
                    .store
                    .record_endpoint_failure(
                        &endpoint.id,
                        self.config.max_consecutive_failures,
                        crate::AUTO_DISABLED_REASON,
                        now,
                    )
                    .await?;
                let exhausted = attempt >= max_attempts;
                let stopped = failure.auto_disabled || !failure.endpoint.is_enabled();
                let dead = exhausted || stopped;
                delivery.attempts = delivery.attempts.max(attempt);
                delivery.last_status_code = status_code;
                delivery.last_error = Some(error.clone());
                delivery.status = if dead {
                    DeliveryStatus::DeadLettered
                } else {
                    DeliveryStatus::Failed
                };
                delivery.updated_at = now;
                if dead {
                    delivery.completed_at = Some(now);
                }
                self.store.update_delivery(delivery).await?;
                if dead && !exhausted {
                    // The endpoint was disabled by this failure (or while the
                    // request was in flight); stop consuming job attempts.
                    Ok(())
                } else {
                    // Job exhaustion or a retryable failure: let the jobs
                    // backend retry or mark its job failed.
                    Err(WebhookError::delivery(error))
                }
            }
        }
    }

    async fn dead_letter(
        &self,
        delivery: &mut WebhookDelivery,
        attempt: u32,
        error: &str,
        status_code: Option<u16>,
    ) -> WebhookResult<()> {
        let now = self.clock.now();
        delivery.attempts = delivery.attempts.max(attempt);
        delivery.status = DeliveryStatus::DeadLettered;
        delivery.last_status_code = status_code.or(delivery.last_status_code);
        delivery.last_error = Some(safe_message(error.to_owned()));
        delivery.updated_at = now;
        delivery.completed_at = Some(now);
        self.store.update_delivery(delivery.clone()).await
    }

    async fn attempt(
        &self,
        delivery: &WebhookDelivery,
        endpoint: &WebhookEndpoint,
    ) -> WebhookResult<AttemptOutcome> {
        let now = self.clock.now();
        let Some(current) = self
            .usable_secret(endpoint.current_secret_id(), now)
            .await?
        else {
            return Ok(AttemptOutcome::Failure {
                status_code: None,
                error: "webhook endpoint has no usable signing secret".to_owned(),
            });
        };
        let previous = self
            .usable_secret(endpoint.previous_secret_id(), now)
            .await?;
        let body = match encode_delivery(delivery) {
            Ok(body) => body,
            Err(error) => {
                return Ok(AttemptOutcome::Failure {
                    status_code: None,
                    error,
                });
            }
        };
        let timestamp = now
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            .to_string();
        let request =
            match self.build_request(endpoint, &timestamp, &current, previous.as_ref(), &body) {
                Ok(request) => request,
                Err(error) => {
                    return Ok(AttemptOutcome::Failure {
                        status_code: None,
                        error,
                    });
                }
            };
        match request.send().await {
            Ok(response) if response.status().is_success() => Ok(AttemptOutcome::Success {
                status_code: response.status().as_u16(),
            }),
            Ok(response) => {
                let status_code = response.status().as_u16();
                Ok(AttemptOutcome::Failure {
                    status_code: Some(status_code),
                    error: format!("webhook endpoint returned HTTP {status_code}"),
                })
            }
            Err(error) => {
                let status_code = match &error {
                    HttpClientError::Status(status) => Some(status.as_u16()),
                    _ => None,
                };
                Ok(AttemptOutcome::Failure {
                    status_code,
                    error: error.to_string(),
                })
            }
        }
    }

    async fn usable_secret(
        &self,
        key_id: Option<&SecretKeyId>,
        now: SystemTime,
    ) -> WebhookResult<Option<WebhookSecret>> {
        let Some(key_id) = key_id else {
            return Ok(None);
        };
        Ok(self
            .store
            .get_secret(key_id)
            .await?
            .filter(|secret| secret.is_usable_at(now)))
    }

    fn build_request<'a>(
        &'a self,
        endpoint: &WebhookEndpoint,
        timestamp: &str,
        current: &WebhookSecret,
        previous: Option<&WebhookSecret>,
        body: &[u8],
    ) -> Result<RequestBuilder<'a>, String> {
        let mut request = self
            .http
            .post(endpoint.url.clone())
            .timeout(self.config.request_timeout)
            .header("content-type", "application/json")
            .map_err(|_| "webhook request headers are invalid".to_owned())?;
        request = request
            .header(TIMESTAMP_HEADER, timestamp)
            .map_err(|_| "webhook request headers are invalid".to_owned())?;
        request = request
            .header(
                SIGNATURE_HEADER,
                signature_header(current.secret_bytes(), timestamp, body),
            )
            .map_err(|_| "webhook request headers are invalid".to_owned())?;
        request = request
            .header(KEY_ID_HEADER, current.key_id.as_str())
            .map_err(|_| "webhook request headers are invalid".to_owned())?;
        if let Some(previous) = previous {
            request = request
                .header(
                    PREVIOUS_SIGNATURE_HEADER,
                    signature_header(previous.secret_bytes(), timestamp, body),
                )
                .map_err(|_| "webhook request headers are invalid".to_owned())?;
            request = request
                .header(PREVIOUS_KEY_ID_HEADER, previous.key_id.as_str())
                .map_err(|_| "webhook request headers are invalid".to_owned())?;
        }
        let body = String::from_utf8(body.to_vec())
            .map_err(|_| "webhook delivery body is not valid UTF-8".to_owned())?;
        Ok(request.text_body(body))
    }
}

fn encode_delivery(delivery: &WebhookDelivery) -> Result<Vec<u8>, String> {
    let envelope = DeliveryEnvelope {
        id: &delivery.event_id,
        topic: &delivery.topic,
        created_at: delivery
            .created_at
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
        data: &delivery.payload,
    };
    serde_json::to_vec(&envelope)
        .map_err(|_| "webhook delivery payload could not be serialized".to_owned())
}
