// Pure helpers for the read-only webhook endpoints/deliveries view.

/**
 * Build the deliveries query string from bounded filter values.
 */
export function buildWebhookDeliveriesQuery({ status = "", endpoint = "", limit, offset } = {}) {
  const params = new URLSearchParams();
  if (status) params.set("status", status);
  if (endpoint) params.set("endpoint", endpoint);
  if (limit !== undefined && limit !== null && limit !== "") params.set("limit", String(limit));
  if (offset !== undefined && offset !== null && offset !== "" && Number(offset) !== 0) {
    params.set("offset", String(offset));
  }
  return params.toString();
}

/**
 * Map a delivery status to a badge tone.
 */
export function webhookStatusTone(status) {
  switch (String(status)) {
    case "succeeded":
      return "ok";
    case "failed":
    case "queued":
      return "warn";
    case "dead_lettered":
      return "error";
    default:
      return "";
  }
}

/**
 * Only dead-lettered deliveries can be redelivered by the dispatcher.
 */
export function webhookDeliveryCanRedeliver(delivery) {
  return delivery?.status === "dead_lettered";
}
