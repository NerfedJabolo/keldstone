/** One completed HTTP request trace event. */
export interface RequestTraceEvent {
  method: string;
  /** Request path without the query string. */
  path: string;
  /** Final response status after status handlers and response shaping. */
  status: number;
  latencyMs: number;
  requestId?: string;
}

/** Request-completion callback used for tracing and request logging. */
export type RequestTracer = (
  event: RequestTraceEvent,
) => void | Promise<void>;

/** A compact human-readable request log line. */
export function formatRequestTrace(event: RequestTraceEvent): string {
  const requestId =
    event.requestId === undefined ? "" : ` request_id=${event.requestId}`;
  return `${event.method} ${event.path} ${event.status} ${event.latencyMs.toFixed(2)}ms${requestId}`;
}
