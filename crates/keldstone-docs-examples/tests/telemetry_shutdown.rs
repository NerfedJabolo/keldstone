//! Telemetry initialization runs in its own test binary because the tracing
//! subscriber is process-global.

use keldstone_docs_examples::observability;
use keldstone_telemetry::Telemetry;

#[tokio::test]
async fn telemetry_guard_participates_in_ordered_shutdown() {
    let guard = Telemetry::builder("keldstone-docs-examples-test")
        .service_version(env!("CARGO_PKG_VERSION"))
        .init()
        .expect("test process has no other global tracing subscriber");
    let summary = observability::shutdown_demo(Some(guard))
        .await
        .expect("ordered shutdown");
    assert!(summary.contains("verified"), "{summary}");
}
