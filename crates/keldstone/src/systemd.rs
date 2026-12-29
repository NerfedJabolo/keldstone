//! Systemd socket activation.
//!
//! Enable the `systemd` feature to take TCP or Unix-domain stream listeners
//! from systemd-compatible activation. The safe `listenfd` wrapper lives in
//! `keldstone-http`; the framework adds multi-listener serving and graceful
//! shutdown through [`SystemdServer`].
//!
//! Activation owns the listening descriptors, not their filesystem paths. The
//! framework never unlinks activated Unix socket paths.

pub use crate::server::{SystemdAddress, SystemdServer, SystemdServerHandle};
pub use keldstone_http::systemd::{ActivatedListener, ListenFd};
