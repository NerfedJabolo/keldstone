#![cfg(feature = "sse")]

use http::{HeaderMap, HeaderValue};
use keldstone::{SseEvent, SseEventLog, SseReplayError, last_event_id};

#[test]
fn assigns_ids_replays_after_cursor_and_reports_gaps() {
    let mut log = SseEventLog::new(2);
    assert!(log.since(None).unwrap().is_empty());
    let first = log.push(SseEvent::data("one"));
    assert_eq!(first.event_id(), Some("1"));
    let _second = log.push(SseEvent::data("two"));
    assert_eq!(log.since(Some("1")).unwrap().len(), 1);
    assert_eq!(log.since(Some("missing")), Err(SseReplayError::Gap));

    let third = log.push(SseEvent::data("three"));
    assert_eq!(third.event_id(), Some("3"));
    assert_eq!(log.len(), 2);
    assert_eq!(log.since(Some("1")), Err(SseReplayError::Gap));

    let mut with_id = SseEventLog::new(4);
    let explicit = with_id.push(SseEvent::data("typed").id("abc"));
    assert_eq!(explicit.event_id(), Some("abc"));
    let next = with_id.push(SseEvent::data("next"));
    assert_eq!(next.event_id(), Some("1"));
    assert_eq!(with_id.since(Some("abc")).unwrap()[0].event_id(), Some("1"));
}

#[test]
fn parses_last_event_id_header() {
    let mut headers = HeaderMap::new();
    assert_eq!(last_event_id(&headers), None);
    headers.insert("last-event-id", HeaderValue::from_static(" 42 "));
    assert_eq!(last_event_id(&headers), Some("42"));
    headers.insert("last-event-id", HeaderValue::from_static(""));
    assert_eq!(last_event_id(&headers), None);
}
