//! W3C Trace Context propagation helpers.

use std::fmt;

/// W3C `traceparent` header name.
pub const TRACEPARENT_HEADER: &str = "traceparent";
/// W3C `tracestate` header name.
pub const TRACESTATE_HEADER: &str = "tracestate";

const MAX_TRACESTATE_BYTES: usize = 512;

/// A validated W3C trace context carried across service and job boundaries.
#[derive(Clone, PartialEq, Eq)]
pub struct TraceContext {
    traceparent: String,
    tracestate: Option<String>,
}

impl fmt::Debug for TraceContext {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TraceContext")
            .field("traceparent", &self.traceparent)
            .field("tracestate", &self.tracestate)
            .finish()
    }
}

impl TraceContext {
    /// Parse headers, returning `None` for missing or malformed contexts.
    ///
    /// Versions other than `00` are ignored, as are all-zero trace/span ids and
    /// oversized or control-character `tracestate` values.
    pub fn from_header_values(traceparent: Option<&str>, tracestate: Option<&str>) -> Option<Self> {
        let traceparent = parse_traceparent(traceparent?.trim())?;
        let tracestate = tracestate.and_then(normalize_tracestate);
        Some(Self {
            traceparent,
            tracestate,
        })
    }

    /// Borrow the normalized `traceparent` value.
    pub fn traceparent(&self) -> &str {
        &self.traceparent
    }

    /// Borrow the optional normalized `tracestate` value.
    pub fn tracestate(&self) -> Option<&str> {
        self.tracestate.as_deref()
    }

    /// Return the headers that carry this context.
    pub fn header_pairs(&self) -> [(&'static str, &str); 2] {
        [
            (TRACEPARENT_HEADER, self.traceparent()),
            (TRACESTATE_HEADER, self.tracestate().unwrap_or_default()),
        ]
    }
}

fn parse_traceparent(value: &str) -> Option<String> {
    if value.len() != 55 || value.bytes().any(|byte| !byte.is_ascii()) {
        return None;
    }
    let mut parts = value.split('-');
    let version = parts.next()?;
    let trace_id = parts.next()?;
    let parent_id = parts.next()?;
    let flags = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if version != "00"
        || trace_id.len() != 32
        || parent_id.len() != 16
        || flags.len() != 2
        || !is_hex(version)
        || !is_hex(trace_id)
        || !is_hex(parent_id)
        || !is_hex(flags)
        || trace_id.bytes().all(|byte| byte == b'0')
        || parent_id.bytes().all(|byte| byte == b'0')
    {
        return None;
    }
    Some(format!(
        "{}-{}-{}-{}",
        version.to_ascii_lowercase(),
        trace_id.to_ascii_lowercase(),
        parent_id.to_ascii_lowercase(),
        flags.to_ascii_lowercase()
    ))
}

fn normalize_tracestate(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty()
        || value.len() > MAX_TRACESTATE_BYTES
        || value
            .bytes()
            .any(|byte| byte.is_ascii_control() || !byte.is_ascii())
    {
        return None;
    }
    Some(value.to_owned())
}

fn is_hex(value: &str) -> bool {
    value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(feature = "otel")]
impl TraceContext {
    /// Build an OpenTelemetry context with this context as a remote parent.
    pub fn to_otel_context(&self) -> Option<opentelemetry::Context> {
        use opentelemetry::trace::{SpanContext, TraceContextExt, TraceFlags, TraceId, TraceState};
        use opentelemetry::{Context, SpanId};
        use std::str::FromStr;

        let mut parts = self.traceparent.split('-');
        let _version = parts.next()?;
        let trace_id = TraceId::from_hex(parts.next()?).ok()?;
        let parent_id = SpanId::from_hex(parts.next()?).ok()?;
        let flags = u8::from_str_radix(parts.next()?, 16).ok()?;
        let trace_state = self
            .tracestate
            .as_deref()
            .and_then(|value| TraceState::from_str(value).ok())
            .unwrap_or(TraceState::NONE);
        let span_context = SpanContext::new(
            trace_id,
            parent_id,
            TraceFlags::new(flags),
            true,
            trace_state,
        );
        Some(Context::new().with_remote_span_context(span_context))
    }

    /// Capture the current OpenTelemetry span context, when valid.
    pub fn current() -> Option<Self> {
        use opentelemetry::trace::TraceContextExt;
        use tracing_opentelemetry::OpenTelemetrySpanExt;

        let context = tracing::Span::current().context();
        let span = context.span();
        if !span.span_context().is_valid() {
            return None;
        }
        let span_context = span.span_context();
        let traceparent = format!(
            "00-{}-{}-{:02x}",
            span_context.trace_id(),
            span_context.span_id(),
            span_context.trace_flags().to_u8()
        );
        let tracestate = span_context.trace_state().header();
        Self::from_header_values(
            Some(&traceparent),
            (!tracestate.is_empty()).then_some(tracestate.as_str()),
        )
    }

    /// Attach this context as the OpenTelemetry parent of a tracing span.
    pub fn set_parent(&self, span: &tracing::Span) -> bool {
        use tracing_opentelemetry::OpenTelemetrySpanExt;

        let Some(context) = self.to_otel_context() else {
            return false;
        };
        span.set_parent(context).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRACE_ID: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
    const PARENT_ID: &str = "00f067aa0ba902b7";

    #[test]
    fn parses_and_normalizes_w3c_headers() {
        let traceparent = format!("00-{TRACE_ID}-{PARENT_ID}-01");
        let context = TraceContext::from_header_values(
            Some(&traceparent.to_ascii_uppercase()),
            Some("rojo=00f067aa0ba902b7"),
        )
        .expect("valid trace context");
        assert_eq!(context.traceparent(), traceparent);
        assert_eq!(context.tracestate(), Some("rojo=00f067aa0ba902b7"));
        assert_eq!(context.header_pairs()[0].1, traceparent);
    }

    #[test]
    fn rejects_malformed_contexts() {
        let valid = format!("00-{TRACE_ID}-{PARENT_ID}-01");
        for invalid in [
            format!("01-{TRACE_ID}-{PARENT_ID}-01"),
            format!("00-{TRACE_ID}-{PARENT_ID}-01-extra"),
            format!("00-00000000000000000000000000000000-{PARENT_ID}-01"),
            format!("00-{TRACE_ID}-0000000000000000-01"),
            format!("00-{TRACE_ID}-{PARENT_ID}-0g"),
        ] {
            assert!(TraceContext::from_header_values(Some(&invalid), None).is_none());
        }
        assert!(TraceContext::from_header_values(Some(&valid), Some("bad\nstate")).is_some());
        let context = TraceContext::from_header_values(Some(&valid), Some("bad\nstate"))
            .expect("traceparent is still valid");
        assert!(context.tracestate().is_none());
        assert!(TraceContext::from_header_values(None, None).is_none());
    }
}
