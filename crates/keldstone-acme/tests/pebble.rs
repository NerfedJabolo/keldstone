//! Optional Pebble integration test.
//!
//! Pebble validates HTTP-01 on port 5002 by default and its ACME directory is
//! served from a private test CA. Set the environment variables below after
//! starting Pebble and obtaining its root certificate:
//!
//! ```sh
//! export KELDSTONE_TEST_PEBBLE_DIRECTORY=https://localhost:14000/dir
//! export KELDSTONE_TEST_PEBBLE_ROOT=/path/to/pebble-root.pem
//! export KELDSTONE_TEST_ACME_DOMAIN=localhost
//! export KELDSTONE_TEST_ACME_BIND=0.0.0.0:5002
//! cargo test -p keldstone-acme --test pebble -- --nocapture
//! ```
//!
//! The test intentionally does nothing when the directory is unset so the
//! normal test suite does not require a running ACME server.

use std::time::Duration;

use keldstone::{App, ServerConfig};
use keldstone_acme::{Acme, AcmeConfig, HTTP01_ROUTE};

#[tokio::test]
async fn pebble_http01_provisioning() {
    let Ok(directory) = std::env::var("KELDSTONE_TEST_PEBBLE_DIRECTORY") else {
        eprintln!("skipping Pebble test: KELDSTONE_TEST_PEBBLE_DIRECTORY is not set");
        return;
    };
    let root = std::env::var("KELDSTONE_TEST_PEBBLE_ROOT")
        .expect("KELDSTONE_TEST_PEBBLE_ROOT must point at Pebble's root certificate PEM");
    let domain =
        std::env::var("KELDSTONE_TEST_ACME_DOMAIN").unwrap_or_else(|_| "localhost".to_owned());
    let bind =
        std::env::var("KELDSTONE_TEST_ACME_BIND").unwrap_or_else(|_| "0.0.0.0:5002".to_owned());

    let reloader = keldstone::CertificateReloader::new();
    let acme = Acme::new(
        AcmeConfig::new(directory, [domain])
            .terms_of_service_agreed(true)
            .root_certificate_file(root),
        reloader,
    );
    let mut app = App::new(());
    app.get(HTTP01_ROUTE)
        .handle_raw(acme.challenge_handler())
        .unwrap();
    let (server, handle) = app.bind(&bind, ServerConfig::default()).await.unwrap();
    let server_task = tokio::spawn(server.serve());
    let issued = tokio::time::timeout(Duration::from_secs(120), acme.provision())
        .await
        .expect("Pebble provisioning timed out")
        .expect("Pebble provisioning failed");
    assert!(!issued.certificate_pem.is_empty());
    assert!(!issued.private_key_pem.is_empty());
    handle.shutdown();
    let _ = server_task.await;
}
