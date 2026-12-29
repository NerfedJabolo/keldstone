//! Bounded streaming export of audit events as JSON Lines or CSV.
//!
//! # Formats
//!
//! JSON Lines writes one compact serialized [`crate::AuditEvent`] per line
//! followed by `\n`. The schema is the event's Serde schema: `id`, `timestamp`
//! (Unix seconds), `actor` (`{"kind": ..., "id": ...}` for identified actors),
//! `action`, `target`, `outcome`, `request_id`, and `metadata` (a JSON object
//! of string values).
//!
//! CSV writes the header
//! `id,timestamp,actor_kind,actor_id,action,target,outcome,request_id,metadata`
//! followed by one row per event. Fields are quoted with doubled quotes when
//! they contain a comma, quote, CR, or LF; embedded newlines remain inside the
//! quoted field. Missing target/request/actor ids are empty fields. Metadata
//! is a compact JSON object encoded as a CSV field.
//!
//! CSV export is machine-oriented. It does not prefix values that start with
//! spreadsheet formula characters (`=`, `+`, `-`, `@`), because doing so would
//! alter stored audit data. Import or inspect exports as raw text; do not open
//! untrusted exports directly in a spreadsheet application.

use std::fmt;
use std::io::Write;
use std::str::FromStr;

use crate::{AuditError, AuditEvent, AuditQuery, AuditResult, AuditSink};

/// Maximum number of events a single export may write.
pub const MAX_EXPORT_EVENTS: usize = 100_000;

/// CSV header written by [`AuditExportFormat::Csv`] exports.
pub const AUDIT_CSV_HEADER: &str =
    "id,timestamp,actor_kind,actor_id,action,target,outcome,request_id,metadata";

/// Export encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditExportFormat {
    /// One JSON object per line.
    JsonLines,
    /// Header plus comma-separated rows.
    Csv,
}

impl AuditExportFormat {
    /// Stable string representation (`jsonl` or `csv`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::JsonLines => "jsonl",
            Self::Csv => "csv",
        }
    }
}

impl fmt::Display for AuditExportFormat {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for AuditExportFormat {
    type Err = AuditError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "jsonl" | "json_lines" | "jsonlines" => Ok(Self::JsonLines),
            "csv" => Ok(Self::Csv),
            _ => Err(AuditError::new("unsupported audit export format")),
        }
    }
}

/// Bounded export options.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuditExportOptions {
    format: AuditExportFormat,
    max_events: usize,
}

impl AuditExportOptions {
    /// Create options for a format with the maximum allowed event budget.
    pub fn new(format: AuditExportFormat) -> Self {
        Self {
            format,
            max_events: MAX_EXPORT_EVENTS,
        }
    }

    /// JSON Lines options with the maximum allowed event budget.
    pub fn jsonl() -> Self {
        Self::new(AuditExportFormat::JsonLines)
    }

    /// CSV options with the maximum allowed event budget.
    pub fn csv() -> Self {
        Self::new(AuditExportFormat::Csv)
    }

    /// Selected format.
    pub fn format(&self) -> AuditExportFormat {
        self.format
    }

    /// Selected maximum event count.
    pub fn max_events(&self) -> usize {
        self.max_events
    }

    /// Replace the format.
    pub fn with_format(mut self, format: AuditExportFormat) -> Self {
        self.format = format;
        self
    }

    /// Set the maximum event count, clamped to `1..=MAX_EXPORT_EVENTS`.
    pub fn with_max_events(mut self, max_events: usize) -> Self {
        self.max_events = max_events.clamp(1, MAX_EXPORT_EVENTS);
        self
    }
}

/// Summary of a completed export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
pub struct AuditExportSummary {
    /// Number of event records written (excluding the CSV header).
    pub events: u64,
    /// Number of bytes written, including the CSV header when present.
    pub bytes: u64,
}

/// Export matching events from `sink` to `writer`.
///
/// The function reads bounded pages using keyset cursors and writes each event
/// as it is produced, so it does not buffer the full result set. It requires
/// the sink to implement [`crate::AuditSink::query`]; the default implementation
/// of that method returns a safe unsupported error.
///
/// The export stops with an error when the number of matching events would
/// exceed [`AuditExportOptions::max_events`] (at most
/// [`MAX_EXPORT_EVENTS`]). Because output is written incrementally, a failed
/// export may leave partial output in `writer`; callers must treat the output
/// as valid only when this function returns `Ok`.
pub async fn export_audit<W: Write>(
    sink: &dyn AuditSink,
    mut query: AuditQuery,
    options: AuditExportOptions,
    writer: &mut W,
) -> AuditResult<AuditExportSummary> {
    query.validate()?;
    let format = options.format();
    let max_events = options.max_events();
    let mut summary = AuditExportSummary::default();

    if format == AuditExportFormat::Csv {
        let mut header = String::with_capacity(AUDIT_CSV_HEADER.len() + 1);
        header.push_str(AUDIT_CSV_HEADER);
        header.push('\n');
        write_record(writer, &header, &mut summary.bytes)?;
    }

    loop {
        let page = sink.query(query.clone()).await?;
        if page.events.is_empty() {
            break;
        }
        let total = summary
            .events
            .checked_add(page.events.len() as u64)
            .ok_or_else(|| AuditError::new("audit export is too large"))?;
        if total > max_events as u64 {
            return Err(AuditError::new(
                "audit export exceeds the maximum event count",
            ));
        }
        for event in &page.events {
            let record = encode_event(format, event)?;
            write_record(writer, &record, &mut summary.bytes)?;
            summary.events += 1;
        }
        match page.next_cursor {
            Some(cursor) => query = query.with_cursor(cursor),
            None => break,
        }
    }

    Ok(summary)
}

fn write_record<W: Write>(writer: &mut W, record: &str, bytes: &mut u64) -> AuditResult<()> {
    writer
        .write_all(record.as_bytes())
        .map_err(|_| AuditError::new("audit export could not be written"))?;
    *bytes = bytes.saturating_add(record.len() as u64);
    Ok(())
}

fn encode_event(format: AuditExportFormat, event: &AuditEvent) -> AuditResult<String> {
    match format {
        AuditExportFormat::JsonLines => {
            let mut line = serde_json::to_string(event)
                .map_err(|_| AuditError::new("audit event could not be encoded"))?;
            line.push('\n');
            Ok(line)
        }
        AuditExportFormat::Csv => csv_event(event),
    }
}

fn csv_event(event: &AuditEvent) -> AuditResult<String> {
    let mut line = String::new();
    push_csv_field(&mut line, &event.id);
    line.push(',');
    line.push_str(&event.timestamp.to_string());
    line.push(',');
    push_csv_field(&mut line, event.actor.kind().as_str());
    line.push(',');
    if let Some(actor_id) = event.actor.id() {
        push_csv_field(&mut line, actor_id);
    }
    line.push(',');
    push_csv_field(&mut line, &event.action);
    line.push(',');
    if let Some(target) = &event.target {
        push_csv_field(&mut line, target);
    }
    line.push(',');
    push_csv_field(&mut line, event.outcome.as_str());
    line.push(',');
    if let Some(request_id) = &event.request_id {
        push_csv_field(&mut line, request_id);
    }
    line.push(',');
    let metadata = serde_json::to_string(&event.metadata)
        .map_err(|_| AuditError::new("audit metadata could not be encoded"))?;
    push_csv_field(&mut line, &metadata);
    line.push('\n');
    Ok(line)
}

fn push_csv_field(output: &mut String, value: &str) {
    if !value
        .bytes()
        .any(|byte| matches!(byte, b',' | b'"' | b'\n' | b'\r'))
    {
        output.push_str(value);
        return;
    }
    output.push('"');
    for character in value.chars() {
        if character == '"' {
            output.push('"');
        }
        output.push(character);
    }
    output.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_fields_escape_commas_quotes_and_newlines() {
        let mut output = String::new();
        push_csv_field(&mut output, "plain");
        assert_eq!(output, "plain");

        output.clear();
        push_csv_field(&mut output, "a,b");
        assert_eq!(output, "\"a,b\"");

        output.clear();
        push_csv_field(&mut output, "say \"hi\"");
        assert_eq!(output, "\"say \"\"hi\"\"\"");

        output.clear();
        push_csv_field(&mut output, "line1\nline2");
        assert_eq!(output, "\"line1\nline2\"");

        output.clear();
        push_csv_field(&mut output, "line1\r\nline2");
        assert_eq!(output, "\"line1\r\nline2\"");
    }

    #[test]
    fn export_format_parses_stable_names() {
        assert_eq!(
            "jsonl".parse::<AuditExportFormat>().unwrap(),
            AuditExportFormat::JsonLines
        );
        assert_eq!(
            "csv".parse::<AuditExportFormat>().unwrap(),
            AuditExportFormat::Csv
        );
        assert!("parquet".parse::<AuditExportFormat>().is_err());
    }

    #[test]
    fn export_options_clamp_the_event_budget() {
        assert_eq!(AuditExportOptions::csv().with_max_events(0).max_events(), 1);
        assert_eq!(
            AuditExportOptions::csv()
                .with_max_events(usize::MAX)
                .max_events(),
            MAX_EXPORT_EVENTS
        );
    }
}
