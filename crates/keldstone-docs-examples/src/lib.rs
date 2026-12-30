//! Compile-tested, offline-runnable examples backing the Keldstone
//! documentation.
//!
//! Each module mirrors one documented capability path and exposes the app
//! builders or demo functions used by the `examples/` binaries and the
//! integration tests. See the crate README for the docs-to-example index and
//! the commands CI can run.

pub mod adapters;
pub mod auth;
pub mod billing;
pub mod cache_lease;
pub mod client_workflow;
pub mod database;
pub mod flags_i18n;
pub mod http;
pub mod jobs;
pub mod mail;
pub mod observability;
pub mod orgs;
pub mod webhooks;

/// The client generated from the checked-in manifest v6 fixture.
///
/// The build script runs `keldstone-client-gen` against
/// `contracts/items-manifest-v6.json` and this module includes the result, so
/// the documented export -> generate -> compile workflow is checked by the
/// normal crate build.
pub mod generated_client {
    #![allow(clippy::all)]
    include!(concat!(env!("OUT_DIR"), "/generated_client.rs"));
}
